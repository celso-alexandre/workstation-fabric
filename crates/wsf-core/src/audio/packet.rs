//! Datagrams of an audio stream's media connection. See PROTOCOL.md, "Audio
//! datagrams".

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::MAX_PACKET;

/// Largest audio datagram read or written: two packets and the header.
pub const MAX_DATAGRAM: usize = 2 * MAX_PACKET + 16;
/// The listener reports this often.
pub const FEEDBACK_INTERVAL: Duration = Duration::from_millis(100);

/// `postcard` encoded; the variant index is the 1-byte tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioDatagram<'a> {
    /// Source to listener: the Opus packet of frame `seq` and, when it
    /// exists and fits, the one of frame `seq - 1`. Frame `seq` starts at
    /// sample `seq * 480` of the source's clock.
    Frames {
        seq: u32,
        current: &'a [u8],
        #[serde(borrow)]
        previous: Option<&'a [u8]>,
    },
    /// Listener to source.
    Feedback(AudioFeedback),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioFeedback {
    /// The newest frame received.
    pub highest: Option<u32>,
    /// Frames concealed since the stream started.
    pub concealed: u32,
    /// The buffer delay, see [`JitterBuffer::delay`](super::JitterBuffer::delay).
    pub delay_us: u32,
}

impl<'a> AudioDatagram<'a> {
    pub fn encode(&self) -> Vec<u8> {
        postcard::to_stdvec(self).unwrap_or_default()
    }

    /// Reads a datagram from a peer: at most [`MAX_DATAGRAM`] bytes, nothing
    /// after the message, packets of 1 to [`MAX_PACKET`] bytes. Whether a
    /// packet is one the decoder takes is checked before decoding.
    pub fn parse(bytes: &'a [u8]) -> Result<AudioDatagram<'a>, String> {
        if bytes.len() > MAX_DATAGRAM {
            return Err(format!("datagram of {} bytes", bytes.len()));
        }
        let (datagram, rest) = postcard::take_from_bytes::<AudioDatagram>(bytes)
            .map_err(|e| format!("undecodable datagram: {e}"))?;
        if !rest.is_empty() {
            return Err(format!("{} bytes after the datagram", rest.len()));
        }
        if let AudioDatagram::Frames {
            current, previous, ..
        } = &datagram
        {
            let packets = std::iter::once(current).chain(previous);
            if packets
                .into_iter()
                .any(|p| !(1..=MAX_PACKET).contains(&p.len()))
            {
                return Err("a packet of no or too many bytes".into());
            }
        }
        Ok(datagram)
    }
}

/// What a listener lets through of a stream's datagrams before it takes the
/// mixer's lock: about twice the rate a source sends (one datagram per 10 ms
/// frame), and a second of them at once after a stall. A peer that floods
/// loses the rest, and the other streams keep the mixer. On the source,
/// [`ArrivalLimit::feedback`] does the same for reports before the encoder's
/// lock.
#[derive(Debug, Clone)]
pub struct ArrivalLimit {
    tokens: f64,
    last: Option<Duration>,
    /// Datagrams a second, and at most at once.
    rate: f64,
    burst: f64,
}

impl ArrivalLimit {
    /// The source's limit for reports, which come every 100 ms: one per
    /// 50 ms, none saved up.
    pub fn feedback() -> ArrivalLimit {
        ArrivalLimit {
            tokens: 1.0,
            last: None,
            rate: 20.0,
            burst: 1.0,
        }
    }

    /// Whether a datagram that arrived at `now` may go on.
    pub fn allow(&mut self, now: Duration) -> bool {
        let since = self
            .last
            .map_or(Duration::ZERO, |last| now.saturating_sub(last));
        self.last = Some(now);
        self.tokens = (self.tokens + since.as_secs_f64() * self.rate).min(self.burst);
        let allowed = self.tokens >= 1.0;
        if allowed {
            self.tokens -= 1.0;
        }
        allowed
    }
}

impl Default for ArrivalLimit {
    fn default() -> ArrivalLimit {
        ArrivalLimit {
            tokens: 100.0,
            last: None,
            rate: 200.0,
            burst: 100.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datagrams_roundtrip_and_are_bounded() {
        let frames = AudioDatagram::Frames {
            seq: u32::MAX,
            current: &[0xf0; 160],
            previous: Some(&[0xf0; 161]),
        };
        let bytes = frames.encode();
        assert_eq!(bytes[0], 0);
        assert_eq!(AudioDatagram::parse(&bytes).unwrap(), frames);
        let feedback = AudioDatagram::Feedback(AudioFeedback {
            highest: Some(9),
            concealed: 3,
            delay_us: 31_000,
        });
        assert_eq!(AudioDatagram::parse(&feedback.encode()).unwrap(), feedback);
        // The largest legal datagram fits the limit.
        let largest = AudioDatagram::Frames {
            seq: u32::MAX,
            current: &[0; MAX_PACKET],
            previous: Some(&[0; MAX_PACKET]),
        };
        assert!(largest.encode().len() <= MAX_DATAGRAM);
        assert!(AudioDatagram::parse(&largest.encode()).is_ok());

        let bad = [
            // Empty and oversized packets.
            AudioDatagram::Frames {
                seq: 1,
                current: &[],
                previous: None,
            }
            .encode(),
            AudioDatagram::Frames {
                seq: 1,
                current: &[0; MAX_PACKET + 1],
                previous: None,
            }
            .encode(),
            AudioDatagram::Frames {
                seq: 1,
                current: &[1],
                previous: Some(&[]),
            }
            .encode(),
            // Unknown tag, truncation, trailing bytes, too long.
            vec![2, 0],
            bytes[..bytes.len() - 1].to_vec(),
            [bytes.as_slice(), &[0]].concat(),
            vec![0; MAX_DATAGRAM + 1],
        ];
        for datagram in bad {
            assert!(AudioDatagram::parse(&datagram).is_err(), "{datagram:?}");
        }
        // A length that claims more than the datagram holds allocates nothing.
        let mut claims = vec![0, 1];
        claims.extend([0xff, 0xff, 0xff, 0xff, 0x0f]);
        assert!(AudioDatagram::parse(&claims).is_err());
    }

    #[test]
    fn a_flood_is_cut_to_twice_the_rate() {
        let ms = |n: u64| Duration::from_millis(n);
        let mut limit = ArrivalLimit::default();
        // A source at its rate, with a 500 ms stall and the burst after it,
        // loses nothing.
        let mut allowed = 0;
        for n in 0..1000 {
            let at = if (300..350).contains(&n) {
                3500
            } else {
                n * 10
            };
            allowed += usize::from(limit.allow(ms(at)));
        }
        assert_eq!(allowed, 1000);
        // 10000 at once: a second's worth.
        let flood = (0..10_000).filter(|_| limit.allow(ms(10_000))).count();
        assert_eq!(flood, 100);
        // One every millisecond for 10 s: about 200 a second.
        let flood = (1..=10_000).filter(|n| limit.allow(ms(10_000 + n))).count();
        assert!((1999..=2001).contains(&flood), "{flood}");
        // Reports at the source: every 100 ms all pass; a flood gets one per
        // 50 ms.
        let mut reports = ArrivalLimit::feedback();
        assert!((0..100).all(|n| reports.allow(ms(n * 100))));
        let flood = (0..10_000).filter(|_| reports.allow(ms(20_000))).count();
        assert_eq!(flood, 1);
        let flood = (1..=10_000)
            .filter(|n| reports.allow(ms(20_000 + n)))
            .count();
        assert!((199..=201).contains(&flood), "{flood}");
    }
}
