//! A windowed-sinc interpolator with a variable ratio (D49 point 6): a table
//! of filter phases, linear interpolation between neighbouring phases. The
//! listener converts 48 kHz to the output's rate times the drift correction,
//! the source its capture's rate to 48 kHz.

use std::sync::{Arc, Mutex};

/// Zero crossings of the sinc on each side: 64 taps per output sample.
// ponytail: fixed length, so the transition band widens with the ratio when
// a device runs above 48 kHz (96 kHz capture lets 24 to 28 kHz alias weakly);
// scale the taps with the ratio if such devices show up.
const HALF: usize = 32;
const TAPS: usize = 2 * HALF;
/// Filter phases between two input samples.
const PHASES: usize = 256;
/// The cutoff as a share of the lower of the two Nyquist frequencies.
const ROLLOFF: f64 = 0.9;
/// Kaiser window shape: about 90 dB of stopband attenuation.
const BETA: f64 = 9.0;
/// Input is clipped here: full scale with room for the decoder's overshoot.
pub const MAX_INPUT: f32 = 2.0;
/// Tables kept for rate pairs, each 128 KiB.
const MAX_TABLES: usize = 8;

/// A table and the rates it converts between.
type Table = ((u32, u32), Arc<[f32]>);

/// The tables built so far.
static TABLES: Mutex<Vec<Table>> = Mutex::new(Vec::new());

pub struct Resampler {
    /// Input samples per output sample without correction.
    nominal: f64,
    step: f64,
    /// `PHASES` rows of `TAPS` coefficients, each followed by the
    /// differences to the next phase's row.
    table: Arc<[f32]>,
    /// The coefficients of the output sample being computed.
    coefficients: [f32; TAPS],
    /// Input not yet passed, per channel.
    input: Vec<Vec<f32>>,
    /// Position of the next output sample in `input`, in samples.
    pos: f64,
}

/// The modified Bessel function of the first kind, order 0.
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..50 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

/// The filter table from `from_rate` to `to_rate`, built once per pair: a
/// build takes milliseconds, so call this before a callback needs it and
/// outside any lock the callback shares.
pub fn table(from_rate: u32, to_rate: u32) -> Arc<[f32]> {
    let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    let key = (from_rate, to_rate);
    if let Some((_, table)) = tables.iter().find(|(k, _)| *k == key) {
        return table.clone();
    }
    let table: Arc<[f32]> = build(f64::from(from_rate) / f64::from(to_rate)).into();
    if tables.len() == MAX_TABLES {
        tables.remove(0);
    }
    tables.push((key, table.clone()));
    table
}

fn build(nominal: f64) -> Vec<f32> {
    let cutoff = ROLLOFF * nominal.recip().min(1.0);
    let norm = bessel_i0(BETA);
    let row = |phase: usize| -> Vec<f64> {
        let fraction = phase as f64 / PHASES as f64;
        let row: Vec<f64> = (0..TAPS)
            .map(|k| {
                let t = fraction + HALF as f64 - 1.0 - k as f64;
                let x = std::f64::consts::PI * cutoff * t;
                let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
                let edge = (1.0 - (t / HALF as f64).powi(2)).max(0.0);
                sinc * bessel_i0(BETA * edge.sqrt()) / norm
            })
            .collect();
        // Each phase passes a constant unchanged.
        let sum: f64 = row.iter().sum();
        row.iter().map(|c| c / sum).collect()
    };
    let mut table = Vec::with_capacity(PHASES * 2 * TAPS);
    let mut this = row(0);
    for phase in 0..PHASES {
        let next = row(phase + 1);
        table.extend(this.iter().map(|c| *c as f32));
        table.extend(this.iter().zip(&next).map(|(c, n)| (n - c) as f32));
        this = next;
    }
    table
}

impl Resampler {
    /// Takes its table from [`table`].
    pub fn new(channels: usize, from_rate: u32, to_rate: u32) -> Resampler {
        let nominal = f64::from(from_rate) / f64::from(to_rate);
        Resampler {
            nominal,
            step: nominal,
            table: table(from_rate, to_rate),
            coefficients: [0.0; TAPS],
            // The first output sample is the first input sample.
            input: vec![vec![0.0; HALF - 1]; channels],
            pos: (HALF - 1) as f64,
        }
    }

    /// Consumes input `1 + correction` times as fast as the rates say.
    pub fn set_correction(&mut self, correction: f64) {
        self.step = self.nominal * (1.0 + correction);
    }

    /// Appends interleaved input. Samples beyond ±[`MAX_INPUT`] are clipped
    /// and non-finite ones become 0, so the output is always finite.
    pub fn push(&mut self, input: &[f32]) {
        let channels = self.input.len();
        for (c, samples) in self.input.iter_mut().enumerate() {
            let channel = input.iter().skip(c).step_by(channels);
            samples.extend(channel.map(|x| match x.is_finite() {
                true => x.clamp(-MAX_INPUT, MAX_INPUT),
                false => 0.0,
            }));
        }
    }

    /// Input samples per channel not yet passed by the output, the filter's
    /// look-ahead included.
    pub fn pending(&self) -> f64 {
        self.input[0].len() as f64 - self.pos
    }

    /// Input samples per channel that `frames` more output samples need
    /// beyond the pending ones; negative while the pending ones suffice.
    pub fn shortfall(&self, frames: usize) -> f64 {
        frames.saturating_sub(1) as f64 * self.step + HALF as f64 + 1.0 - self.pending()
    }

    /// Fills `out` (interleaved) as far as the input allows and returns the
    /// samples per channel written.
    pub fn pull(&mut self, out: &mut [f32]) -> usize {
        let available = self.input[0].len();
        let mut written = 0;
        for frame in out.chunks_exact_mut(self.input.len()) {
            let i = self.pos as usize;
            if i + HALF >= available {
                break;
            }
            let phase = (self.pos - i as f64) * PHASES as f64;
            let row = (phase as usize).min(PHASES - 1);
            let weight = (phase - row as f64) as f32;
            let rows = &self.table[row * 2 * TAPS..][..2 * TAPS];
            let (base, step) = rows.split_at(TAPS);
            for k in 0..TAPS {
                self.coefficients[k] = base[k] + weight * step[k];
            }
            let first = i + 1 - HALF;
            for (out, input) in frame.iter_mut().zip(&self.input) {
                let window = &input[first..first + TAPS];
                let mut sum = 0.0;
                for k in 0..TAPS {
                    sum += self.coefficients[k] * window[k];
                }
                *out = sum;
            }
            self.pos += self.step;
            written += 1;
        }
        // Keep what the next output sample needs.
        let keep_from = (self.pos as usize + 1).saturating_sub(HALF).min(available);
        for input in &mut self.input {
            input.drain(..keep_from);
        }
        self.pos -= keep_from as f64;
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::sine_fit;

    /// Resamples `seconds` of a sine of `hz` in chunks of 480 and returns the
    /// output after the first tenth of a second.
    fn sine_through(hz: f64, from: u32, to: u32, correction: f64, seconds: f64) -> Vec<f32> {
        let mut resampler = Resampler::new(1, from, to);
        resampler.set_correction(correction);
        let w = std::f64::consts::TAU * hz / f64::from(from);
        let n = (seconds * f64::from(from)) as usize;
        let input: Vec<f32> = (0..n)
            .map(|i| (0.9 * (w * i as f64).sin()) as f32)
            .collect();
        let mut output = Vec::new();
        let mut chunk = vec![0.0; 1024];
        for block in input.chunks(480) {
            resampler.push(block);
            loop {
                let written = resampler.pull(&mut chunk);
                output.extend_from_slice(&chunk[..written]);
                if written < chunk.len() {
                    break;
                }
            }
        }
        output.split_off(to as usize / 10)
    }

    /// The amplitude (of 0.9 in) and SNR in dB of the sine that comes out
    /// for one of `hz` in: the same frequency at the output rate, slowed by
    /// the correction.
    fn through(hz: f64, from: u32, to: u32, correction: f64) -> (f64, f64) {
        let out = sine_through(hz, from, to, correction, 1.0);
        sine_fit(&out, hz * (1.0 + correction) / f64::from(to))
    }

    /// Measured on 2026-12-20: 103 to 109 dB, amplitudes within 0.0002 dB.
    #[test]
    fn a_sine_keeps_its_quality() {
        let cases = [
            // 48 kHz to 44.1 kHz, to 48 kHz played 200 ppm fast and 0.5 %
            // slow, to 96 kHz; the capture side's 44.1 kHz to 48 kHz.
            (1000.0, 48_000, 44_100, 0.0),
            (1000.0, 48_000, 48_000, 200e-6),
            (1000.0, 48_000, 48_000, -0.005),
            (15_000.0, 48_000, 44_100, 0.0),
            (15_000.0, 48_000, 48_000, 200e-6),
            (1000.0, 48_000, 96_000, 0.0),
            (1000.0, 44_100, 48_000, 0.0),
        ];
        // One table per rate pair, built once.
        assert!(Arc::ptr_eq(&table(48_000, 44_100), &table(48_000, 44_100)));
        for (hz, from, to, correction) in cases {
            let (amplitude, snr) = through(hz, from, to, correction);
            let what = format!("{hz} Hz from {from} to {to} ({correction})");
            assert!(snr > 95.0, "{what}: {snr:.1} dB");
            let gain_db = 20.0 * (amplitude / 0.9).log10();
            assert!(gain_db.abs() < 0.01, "{what}: {gain_db} dB");
        }
    }

    /// What the output cannot hold does not alias into it. Measured on
    /// 2026-12-20 from 48 to 44.1 kHz: 91 dB down at 22 kHz, 95 dB at 23.5 kHz;
    /// flat to 18 kHz.
    #[test]
    fn what_the_output_cannot_hold_is_filtered() {
        for hz in [22_500.0, 23_500.0] {
            let out = sine_through(hz, 48_000, 44_100, 0.0, 1.0);
            let power = out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32;
            let db = 10.0 * f64::from(power / (0.9 * 0.9 / 2.0)).log10();
            assert!(db < -85.0, "{hz} Hz: {db:.1} dB");
        }
    }

    #[test]
    fn the_output_rate_follows_the_ratio() {
        let out = sine_through(1000.0, 48_000, 44_100, 0.0, 1.0);
        assert!(
            (out.len() as i64 - 39_690).abs() <= HALF as i64,
            "{}",
            out.len()
        );
        // 48 000 input samples consumed 0.5 % faster, less the first 4800.
        let fast = sine_through(1000.0, 48_000, 48_000, 0.005, 1.0);
        assert!(
            (fast.len() as i64 - 42_961).abs() <= HALF as i64,
            "{}",
            fast.len()
        );
    }

    /// The ratio jumps between its bounds every 10 ms: the waveform stays
    /// smooth, no step larger than the sine's own slope allows.
    #[test]
    fn changing_the_ratio_makes_no_click() {
        let mut resampler = Resampler::new(2, 48_000, 48_000);
        // Not a whole number of periods per block: every phase meets a change.
        let w = std::f64::consts::TAU * 997.0 / 48_000.0;
        let mut output = Vec::new();
        let mut chunk = vec![0.0; 2 * 480];
        for block in 0..300 {
            let input: Vec<f32> = (0..480)
                .flat_map(|i| {
                    let s = (0.9 * (w * (block * 480 + i) as f64).sin()) as f32;
                    [s, -s]
                })
                .collect();
            resampler.push(&input);
            resampler.set_correction(if block % 2 == 0 { 0.005 } else { -0.005 });
            let written = resampler.pull(&mut chunk);
            output.extend_from_slice(&chunk[..2 * written]);
        }
        // The steepest step of that sine of 0.9 at 48 kHz, plus 1 %.
        let slope = 0.9 * w * 1.01;
        let left: Vec<f32> = output.iter().step_by(2).copied().skip(100).collect();
        let worst = left
            .windows(2)
            .map(|p| (p[1] - p[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(f64::from(worst) <= slope, "{worst} > {slope}");
        assert!(output.chunks(2).all(|f| (f[0] + f[1]).abs() < 1e-6));
    }

    #[test]
    fn any_input_gives_finite_output() {
        let mut resampler = Resampler::new(1, 44_100, 48_000);
        resampler.set_correction(-0.005);
        let mut random = 1u64;
        let input: Vec<f32> = (0..48_000)
            .map(|_| {
                random = crate::video::mix(random);
                match random % 6 {
                    0 => f32::MAX,
                    1 => f32::MIN,
                    2 => f32::NAN,
                    3 => f32::INFINITY,
                    _ => (random as f32 / u64::MAX as f32) * 4.0 - 2.0,
                }
            })
            .collect();
        resampler.push(&input);
        let mut out = vec![0.0; 60_000];
        let written = resampler.pull(&mut out);
        assert!(written > 50_000);
        assert!(out[..written].iter().all(|s| s.is_finite()), "overflow");
    }
}
