//! Clock drift compensation (D49 point 5): a PI controller turns the error of
//! the buffer delay into a correction of the playback rate, so the listener
//! plays the source's samples as fast as the source makes them.

/// Correction per second of smoothed error: 0.6 per second, so 5 ms too much
/// delay plays 3000 ppm faster.
pub const KP: f64 = 0.6;
/// Integral gain per second squared. With [`KP`] a critically damped loop
/// with a natural frequency of 0.3 rad/s: about 15 s to settle.
pub const KI: f64 = 0.09;
/// Time constant of the smoothing of the error, in seconds.
pub const SMOOTHING: f64 = 0.5;
/// Largest correction either way: ±0.5 % (±5000 ppm).
pub const MAX_CORRECTION: f64 = 0.005;
/// Longer steps between updates count as this long.
const MAX_STEP: f64 = 0.1;

/// Positive corrections play faster, which shrinks the buffer.
#[derive(Debug, Default, Clone)]
pub struct DriftController {
    last: Option<f64>,
    smoothed: f64,
    integral: f64,
    correction: f64,
}

impl DriftController {
    /// Takes the buffer delay minus its target at `now` (both in seconds) and
    /// returns the correction to apply until the next update.
    pub fn update(&mut self, now: f64, error: f64) -> f64 {
        let Some(last) = self.last.replace(now) else {
            self.smoothed = error;
            return self.correction;
        };
        let dt = (now - last).clamp(0.0, MAX_STEP);
        self.smoothed += (error - self.smoothed) * (1.0 - (-dt / SMOOTHING).exp());
        let integral = self.integral + KI * self.smoothed * dt;
        self.integral = integral.clamp(-MAX_CORRECTION, MAX_CORRECTION);
        self.correction =
            (KP * self.smoothed + self.integral).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        self.correction
    }

    pub fn correction(&self) -> f64 {
        self.correction
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A buffer that grows at the drift and shrinks at the correction, from
    /// 20 ms below its target: the correction settles at the drift and the
    /// error at zero, without ringing past the clamp.
    fn run(drift: f64, error: f64, seconds: f64) -> (f64, f64, f64) {
        let mut controller = DriftController::default();
        let (mut error, dt) = (error, 0.01);
        let mut worst_late = 0.0f64;
        for step in 0..(seconds / dt) as usize {
            let correction = controller.update(step as f64 * dt, error);
            error += (drift - correction) * dt;
            if step as f64 * dt > 20.0 {
                worst_late = worst_late.max(error.abs());
            }
        }
        (controller.correction(), error, worst_late)
    }

    #[test]
    fn the_correction_converges_to_the_drift() {
        for drift in [200e-6, -200e-6, 1000e-6, 0.0] {
            let (correction, error, worst) = run(drift, -0.02, 60.0);
            assert!((correction - drift).abs() < 2e-6, "{drift}: {correction}");
            assert!(error.abs() < 1e-4, "{drift}: {error}");
            assert!(worst < 1e-3, "{drift}: {worst}");
        }
        // Beyond the clamp the error grows: the correction stays at the bound.
        let (correction, error, _) = run(0.01, 0.0, 10.0);
        assert_eq!(correction, MAX_CORRECTION);
        assert!(error > 0.04, "{error}");
    }
}
