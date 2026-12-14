//! True peak: the highest level of the wave a DAC rebuilds from the samples,
//! which can sit up to a few dB above the highest sample when two loud
//! samples straddle a crest. A file whose samples stop at 0 dBFS can still
//! clip in a converter or an MP3/AAC decoder; streaming services ask for
//! -1 dBTP for that reason.
//!
//! Measured as ITU-R BS.1770-4 (annex 2) says: interpolate 4x and take the
//! highest absolute value. The interpolator is a Kaiser-windowed sinc, 24
//! taps per phase, flat to about 19.5 kHz at 48 kHz.

use super::kaiser_lowpass;

/// Interpolation factor.
const L: usize = 4;
const TAPS_PER_PHASE: usize = 24;
const BETA: f64 = 7.0;

/// The interpolator's coefficients, phase by phase, newest sample first.
fn phases() -> [[f32; TAPS_PER_PHASE]; L] {
    let h = kaiser_lowpass(L * TAPS_PER_PHASE, 0.5 / L as f64, BETA, L as f64);
    let mut out = [[0.0f32; TAPS_PER_PHASE]; L];
    for (p, phase) in out.iter_mut().enumerate() {
        for (j, c) in phase.iter_mut().enumerate() {
            *c = h[p + L * j] as f32;
        }
    }
    out
}

/// A true-peak detector for one channel.
#[derive(Debug, Clone)]
pub struct TruePeak {
    coef: [[f32; TAPS_PER_PHASE]; L],
    hist: [f32; 2 * TAPS_PER_PHASE],
    idx: usize,
}

impl Default for TruePeak {
    fn default() -> Self {
        Self::new()
    }
}

impl TruePeak {
    pub fn new() -> Self {
        Self {
            coef: phases(),
            hist: [0.0; 2 * TAPS_PER_PHASE],
            idx: 0,
        }
    }

    /// How many samples the detector lags its input (rounded).
    pub const LATENCY: usize = (L * TAPS_PER_PHASE) / (2 * L);

    /// Takes the next sample and returns the highest absolute level of the
    /// reconstructed wave in the interval it ends, `LATENCY` samples back.
    #[inline]
    pub fn push(&mut self, x: f32) -> f32 {
        self.idx = if self.idx == 0 {
            TAPS_PER_PHASE - 1
        } else {
            self.idx - 1
        };
        self.hist[self.idx] = x;
        self.hist[self.idx + TAPS_PER_PHASE] = x;
        let w = &self.hist[self.idx..self.idx + TAPS_PER_PHASE];
        let mut peak = 0.0f32;
        for phase in &self.coef {
            let y: f32 = phase.iter().zip(w).map(|(c, s)| c * s).sum();
            peak = peak.max(y.abs());
        }
        peak
    }

    pub fn reset(&mut self) {
        self.hist = [0.0; 2 * TAPS_PER_PHASE];
    }
}

/// The true peak of a whole signal, as a linear level.
pub fn measure(x: &[f32]) -> f32 {
    let mut d = TruePeak::new();
    let mut peak = x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    for &s in x.iter().chain(std::iter::repeat_n(&0.0, TAPS_PER_PHASE)) {
        peak = peak.max(d.push(s));
    }
    peak
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn sine(freq: f64, sr: f64, n: usize, phase: f64) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * PI * freq * i as f64 / sr + phase).sin() as f32)
            .collect()
    }

    #[test]
    fn a_sine_at_a_quarter_of_the_rate_peaks_3_db_above_its_samples() {
        // the classic case: fs/4 at 45 degrees, every sample at 0.707
        let x = sine(12_000.0, 48_000.0, 4_800, PI / 4.0);
        let sample_peak = x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((sample_peak - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
        let tp = 20.0 * measure(&x).log10();
        assert!(tp.abs() < 0.2, "true peak {tp:.3} dB, should be 0");
    }

    #[test]
    fn true_peak_of_sines_across_the_band_is_close_to_their_amplitude() {
        // EBU Tech 3341 asks for +0.2/-0.4 dB on its true-peak test tones;
        // here sines of amplitude 1 at many frequencies and phases
        for freq in [100.0, 997.0, 5_000.0, 9_600.0, 12_000.0, 15_000.0, 19_000.0] {
            for k in 0..8 {
                // a long sine, read away from its ends (a sine that starts or
                // stops dead overshoots there, as any band-limited step does)
                let x = sine(freq, 48_000.0, 4_800, k as f64 * PI / 8.0);
                let mut d = TruePeak::new();
                let peak = x.iter().enumerate().fold(0.0f32, |m, (i, &s)| {
                    let p = d.push(s);
                    if (200..4_600).contains(&i) {
                        m.max(p)
                    } else {
                        m
                    }
                });
                let tp = 20.0 * (peak as f64).log10();
                assert!(
                    (-0.4..=0.2).contains(&tp),
                    "{freq} Hz, phase {k}/8: {tp:.3} dB"
                );
            }
        }
    }

    #[test]
    fn latency_is_where_an_impulse_peaks() {
        let mut d = TruePeak::new();
        let mut best = (0, 0.0f32);
        for i in 0..64 {
            let p = d.push(if i == 0 { 1.0 } else { 0.0 });
            if p > best.1 {
                best = (i, p);
            }
        }
        assert!(
            (best.0 as isize - TruePeak::LATENCY as isize).abs() <= 1,
            "{best:?}"
        );
    }
}
