//! With the `lan-only` feature the node stays on the local network: only loopback, private and
//! link-local addresses are dialed, answered or remembered.

use std::io::{self, IoSliceMut};
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};

pub fn is_local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// Whether the node may talk to `ip`.
pub fn allowed(ip: IpAddr) -> bool {
    !cfg!(feature = "lan-only") || is_local(ip)
}

/// Drops datagrams to and from addresses that are not [`allowed`], also those of a connection that
/// migrates.
#[derive(Debug)]
pub(crate) struct LanSocket(pub(crate) Arc<dyn AsyncUdpSocket>);

impl AsyncUdpSocket for LanSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.0.clone().create_io_poller()
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        if allowed(transmit.destination.ip()) {
            self.0.try_send(transmit)
        } else {
            Ok(())
        }
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let received = self.0.poll_recv(cx, bufs, meta);
        if let Poll::Ready(Ok(count)) = &received {
            for m in &mut meta[..*count] {
                if !allowed(m.addr.ip()) {
                    m.len = 0;
                }
            }
        }
        received
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.0.max_transmit_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.0.max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.0.may_fragment()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug)]
    struct Fake {
        from: SocketAddr,
        sent: Mutex<Vec<SocketAddr>>,
    }

    impl AsyncUdpSocket for Fake {
        fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
            unreachable!()
        }

        fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
            self.sent.lock().unwrap().push(transmit.destination);
            Ok(())
        }

        fn poll_recv(
            &self,
            _: &mut Context<'_>,
            _: &mut [IoSliceMut<'_>],
            meta: &mut [RecvMeta],
        ) -> Poll<io::Result<usize>> {
            meta[0].addr = self.from;
            meta[0].len = 5;
            Poll::Ready(Ok(1))
        }

        fn local_addr(&self) -> io::Result<SocketAddr> {
            Ok(self.from)
        }
    }

    const LOCAL: [&str; 9] = [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.0.116",
        "169.254.1.1",
        "::1",
        "fd20::1",
        "fe80::1",
        "::ffff:192.168.0.116",
    ];
    const ELSEWHERE: [&str; 9] = [
        "8.8.8.8",
        "100.64.0.1",
        "172.32.0.1",
        "192.169.0.1",
        "0.0.0.0",
        "224.0.0.251",
        "2606:4700::1111",
        "::",
        "::ffff:8.8.8.8",
    ];

    fn guarded(ip: &str) -> (Arc<Fake>, LanSocket) {
        let fake = Arc::new(Fake {
            from: SocketAddr::new(ip.parse().unwrap(), 47800),
            sent: Mutex::default(),
        });
        (fake.clone(), LanSocket(fake))
    }

    fn received(ip: &str) -> usize {
        let (_, socket) = guarded(ip);
        let mut data = [0; 8];
        let mut meta = [RecvMeta::default()];
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let polled = socket.poll_recv(&mut cx, &mut [IoSliceMut::new(&mut data)], &mut meta);
        assert!(matches!(polled, Poll::Ready(Ok(1))));
        meta[0].len
    }

    fn sent(ip: &str) -> usize {
        let (fake, socket) = guarded(ip);
        socket
            .try_send(&Transmit {
                destination: fake.from,
                ecn: None,
                contents: b"hello",
                segment_size: None,
                src_ip: None,
            })
            .unwrap();
        fake.sent.lock().unwrap().len()
    }

    #[test]
    fn local_addresses_pass() {
        for ip in LOCAL {
            assert!(is_local(ip.parse().unwrap()), "{ip}");
            assert_eq!((received(ip), sent(ip)), (5, 1), "{ip}");
        }
    }

    #[test]
    fn other_addresses_are_dropped_only_when_asked() {
        let passes = if cfg!(feature = "lan-only") {
            (0, 0)
        } else {
            (5, 1)
        };
        for ip in ELSEWHERE {
            assert!(!is_local(ip.parse().unwrap()), "{ip}");
            assert_eq!((received(ip), sent(ip)), passes, "{ip}");
        }
    }
}
