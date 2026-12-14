//! Building blocks for clean, measured sound, shared by the mixer, the
//! effects and export.
//!
//! - `oversample`: 2x and 4x oversampling (half-band filters), so effects
//!   that bend the wave (saturation, distortion) can run without folding
//!   their new harmonics back down as aliasing
//! - `truepeak`: the level between samples, as a DAC will reconstruct it
//!   (ITU-R BS.1770-4, annex 2: 4x interpolation)
//! - `limiter`: the master's look-ahead true-peak limiter
//! - `loudness`: an EBU R128 loudness meter (momentary, short-term,
//!   integrated, loudness range, true peak)
//! - `dither`: TPDF dither with optional noise shaping for 16-bit files
//! - `denormal`: makes the CPU flush denormal floats to zero on a thread
//!
//! Everything that runs on the audio thread allocates only when built.

pub mod denormal;
pub mod dither;
pub mod limiter;
pub mod loudness;
pub mod oversample;
pub mod truepeak;

/// The zeroth-order modified Bessel function of the first kind, for Kaiser
/// windows.
pub(crate) fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let half = x / 2.0;
    for k in 1..64 {
        term *= half / k as f64;
        let t = term * term;
        sum += t;
        if t < sum * 1e-17 {
            break;
        }
    }
    sum
}

/// A Kaiser-windowed sinc low-pass of `taps` coefficients with its cutoff at
/// `cutoff` (a fraction of the sample rate, below 0.5), scaled to `gain` at
/// DC.
pub(crate) fn kaiser_lowpass(taps: usize, cutoff: f64, beta: f64, gain: f64) -> Vec<f64> {
    let m = (taps - 1) as f64 / 2.0;
    let i0b = bessel_i0(beta);
    let mut h: Vec<f64> = (0..taps)
        .map(|n| {
            let t = n as f64 - m;
            let sinc = if t == 0.0 {
                2.0 * cutoff
            } else {
                (2.0 * std::f64::consts::PI * cutoff * t).sin() / (std::f64::consts::PI * t)
            };
            let r = t / m;
            let w = bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / i0b;
            sinc * w
        })
        .collect();
    let sum: f64 = h.iter().sum();
    for c in &mut h {
        *c *= gain / sum;
    }
    h
}

/// dB to a linear gain.
#[inline]
pub fn db_to_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// A linear level to dB; silence reads as `-inf`.
#[inline]
pub fn gain_to_db(g: f64) -> f64 {
    if g > 0.0 {
        20.0 * g.log10()
    } else {
        f64::NEG_INFINITY
    }
}
