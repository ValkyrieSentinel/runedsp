//! Turning float samples into integers for 16- or 24-bit files.
//!
//! Plain rounding to 16 bits leaves an error that follows the music, which
//! is heard as grainy distortion in fades and reverb tails. Dither adds a
//! little random noise first, so the error becomes a steady, very quiet hiss
//! instead (TPDF: triangular noise, one step wide, the textbook choice).
//! Noise shaping then feeds the rounding error back through a filter, which
//! moves that hiss up towards 15-20 kHz, where the ear is least sensitive:
//! it measures louder in total but sounds quieter (the 3-tap filter by
//! Wannamaker, tuned for 44.1 and 48 kHz).
//!
//! At 24 bits the error is far below hearing and nothing is added.

/// What to do when reducing to 16 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dither {
    /// Round only.
    Off,
    /// Triangular dither, flat hiss.
    Tpdf,
    /// Triangular dither with the hiss shaped up out of the ear's most
    /// sensitive range. The default.
    #[default]
    Shaped,
}

impl Dither {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Dither::Off),
            "tpdf" | "flat" => Some(Dither::Tpdf),
            "shaped" | "ns" | "noise-shaped" => Some(Dither::Shaped),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Dither::Off => "off",
            Dither::Tpdf => "tpdf",
            Dither::Shaped => "shaped",
        }
    }
}

/// Error-feedback filter (applied to the last three rounding errors).
const SHAPE: [f64; 3] = [1.623, -0.982, 0.109];

/// Turns float samples into integers of `bits`. Dither applies at 16 bits
/// and below; `seed` picks the noise, so a render quantizes the same way
/// twice.
pub fn quantize(samples: &[f32], bits: u16, dither: Dither, seed: u32) -> Vec<i32> {
    let max = ((1i64 << (bits - 1)) - 1) as f64;
    let mut state = seed | 1;
    let mut rand = move || {
        // xorshift32, uniform in [0, 1)
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as f64 / 4_294_967_296.0
    };
    let dither = if bits <= 16 { dither } else { Dither::Off };
    let mut err = [0.0f64; 3];
    samples
        .iter()
        .map(|&x| {
            let x = if x.is_finite() { x as f64 * max } else { 0.0 };
            match dither {
                Dither::Off => x.round().clamp(-max - 1.0, max) as i32,
                Dither::Tpdf => (x + rand() - rand()).round().clamp(-max - 1.0, max) as i32,
                Dither::Shaped => {
                    let shaped = x - (SHAPE[0] * err[0] + SHAPE[1] * err[1] + SHAPE[2] * err[2]);
                    let q = (shaped + rand() - rand()).round().clamp(-max - 1.0, max);
                    // the error of the rounding alone (not the dither), kept
                    // within a few steps so clipping cannot make it run away
                    let e = (q - shaped).clamp(-4.0, 4.0);
                    err = [e, err[0], err[1]];
                    q as i32
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    /// Power of `x` in a band, by DFT of a Hann-windowed piece.
    fn band_power(x: &[f64], sr: f64, lo: f64, hi: f64) -> f64 {
        let n = x.len();
        let mut p = 0.0;
        let k0 = (lo / sr * n as f64) as usize;
        let k1 = (hi / sr * n as f64) as usize;
        for k in k0.max(1)..k1 {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, &s) in x.iter().enumerate() {
                let w = 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos();
                let ph = 2.0 * PI * k as f64 * i as f64 / n as f64;
                re += s * w * ph.cos();
                im -= s * w * ph.sin();
            }
            p += re * re + im * im;
        }
        p
    }

    fn error(dither: Dither) -> Vec<f64> {
        // a very quiet 1 kHz sine, about 6 steps high at 16 bits: a fade or
        // a reverb tail, where 16-bit rounding is heard
        let sr = 48_000.0;
        let x: Vec<f32> = (0..4_096)
            .map(|i| (0.0002 * (2.0 * PI * 1_000.0 * i as f64 / sr).sin()) as f32)
            .collect();
        let q = quantize(&x, 16, dither, 9);
        x.iter()
            .zip(&q)
            .map(|(&a, &b)| b as f64 / 32_767.0 - a as f64)
            .collect()
    }

    #[test]
    fn plain_rounding_leaves_distortion_that_dither_removes() {
        let sr = 48_000.0;
        // the 3rd harmonic of the sine (3 kHz) in the error
        let h3 =
            |e: &[f64]| band_power(e, sr, 2_950.0, 3_050.0) / band_power(e, sr, 100.0, 20_000.0);
        let off = h3(&error(Dither::Off));
        let tpdf = h3(&error(Dither::Tpdf));
        assert!(
            off > 10.0 * tpdf,
            "harmonic share: off {off:.4}, tpdf {tpdf:.4}"
        );
    }

    #[test]
    fn shaping_moves_the_noise_out_of_the_sensitive_range() {
        let sr = 48_000.0;
        // 1-5 kHz, where the ear is most sensitive
        let mid = |e: &[f64]| band_power(e, sr, 1_500.0, 5_000.0);
        let flat = mid(&error(Dither::Tpdf));
        let shaped = mid(&error(Dither::Shaped));
        let db = 10.0 * (shaped / flat).log10();
        assert!(
            db < -6.0,
            "shaped noise in 1.5-5 kHz is only {db:.1} dB under flat"
        );
    }

    #[test]
    fn values_round_and_clip_right() {
        let q = quantize(&[0.0, 1.0, -1.0, 2.0, f32::NAN, 0.5], 24, Dither::Shaped, 1);
        let max = (1 << 23) - 1;
        assert_eq!(
            q,
            vec![0, max, -max, max, 0, (max as f64 * 0.5).round() as i32]
        );
        // 16-bit dither stays within a step or two of the value
        let q = quantize(&[0.25; 1_000], 16, Dither::Shaped, 3);
        assert!(q.iter().all(|&v| (v - 8_192).abs() <= 6));
        let mean = q.iter().map(|&v| v as f64).sum::<f64>() / 1_000.0;
        assert!((mean - 8_191.75).abs() < 0.5);
        assert!(Dither::parse("TPDF") == Some(Dither::Tpdf) && Dither::parse("x").is_none());
    }
}
