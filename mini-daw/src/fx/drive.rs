//! Dirt: saturation and distortion (`drive`) and the bitcrusher (`crush`).

use super::{Biquad, Params, db_to_lin, ramp};
use crate::synth_params::{ParamKind, ParamSpec, float};

/// The drive's curves: `tape` rounds the peaks off softly, `tube` is softer
/// still and warmer, `hard` clips flat, `fold` folds loud peaks back down.
pub const DRIVE_MODES: &[&str] = &["tape", "tube", "hard", "fold"];

pub const DRIVE_PARAMS: &[ParamSpec] = &[
    ParamSpec { id: "mode", name: "Mode", min: 0.0, max: 3.0, default: 0.0, skew: 1.0, unit: "", kind: ParamKind::Choice(DRIVE_MODES) },
    float("drive", "Drive", 0.0, 48.0, 12.0, 1.0, " dB"),
    float("asym", "Asymmetry (even harmonics)", 0.0, 1.0, 0.0, 1.0, ""),
    float("lowcut", "Low Cut (before)", 10.0, 1000.0, 10.0, 0.3, " Hz"),
    float("tone", "Tone (high cut)", 1000.0, 20_000.0, 20_000.0, 0.3, " Hz"),
    float("output", "Output", -24.0, 12.0, 0.0, 1.0, " dB"),
    float("mix", "Mix", 0.0, 1.0, 1.0, 1.0, ""),
];

pub const CRUSH_PARAMS: &[ParamSpec] = &[
    float("bits", "Bits", 1.0, 16.0, 8.0, 1.0, ""),
    float("rate", "Sample Rate", 200.0, 48_000.0, 11_025.0, 0.3, " Hz"),
    float("mix", "Mix", 0.0, 1.0, 1.0, 1.0, ""),
];

/// `ln(cosh(x))` without overflowing for large x.
fn ln_cosh(x: f64) -> f64 {
    let a = x.abs();
    a + (-2.0 * a).exp().ln_1p() - std::f64::consts::LN_2
}

/// The curve of `mode` at x.
fn curve(mode: usize, x: f64) -> f64 {
    match mode {
        0 => x.tanh(),
        1 => x / (1.0 + x * x).sqrt(),
        2 => x.clamp(-1.0, 1.0),
        _ => x.sin(),
    }
}

/// An antiderivative of `curve(mode, _)`.
fn curve_integral(mode: usize, x: f64) -> f64 {
    match mode {
        0 => ln_cosh(x),
        1 => (1.0 + x * x).sqrt(),
        2 => {
            if x.abs() <= 1.0 {
                0.5 * x * x
            } else {
                x.abs() - 0.5
            }
        }
        _ => -x.cos(),
    }
}

/// Lowest frequency kept by the DC blocker after the curve.
const DC_HZ: f64 = 10.0;

/// Saturation and distortion. The curve is antialiased (first-order
/// antiderivative method), so high drive stays clean of the whistling
/// aliases a plain clipper adds. Asymmetry shifts the signal before the
/// curve for the even harmonics of a tube; a DC blocker takes the offset
/// back out afterwards.
pub(crate) struct Drive {
    /// Previous input to the curve, per side.
    prev: [f64; 2],
    dc_x: [f64; 2],
    dc_y: [f64; 2],
    lowcut: Biquad,
    tone: Biquad,
    /// The lowcut and tone they were set up for.
    filters: (f32, f32),
    gain: f32,
    out: f32,
    mix: f32,
}

impl Drive {
    pub fn new() -> Self {
        Self {
            prev: [0.0; 2],
            dc_x: [0.0; 2],
            dc_y: [0.0; 2],
            lowcut: Biquad::default(),
            tone: Biquad::default(),
            filters: (f32::NAN, f32::NAN),
            gain: 1.0,
            out: 1.0,
            mix: 1.0,
        }
    }

    fn targets(p: &Params) -> (f32, f32) {
        let gain = db_to_lin(p[1]);
        // keep the loudness roughly where it was as the drive goes up
        let out = db_to_lin(p[5]) / gain.sqrt();
        (gain, out)
    }

    pub fn reset(&mut self, p: &Params) {
        self.prev = [0.0; 2];
        self.dc_x = [0.0; 2];
        self.dc_y = [0.0; 2];
        self.lowcut.clear();
        self.tone.clear();
        self.filters = (f32::NAN, f32::NAN);
        (self.gain, self.out) = Self::targets(p);
        self.mix = p[6];
    }

    pub fn process(&mut self, fs: f64, p: &Params, l: &mut [f32], r: &mut [f32]) {
        let mode = (p[0].max(0.0) as usize).min(DRIVE_MODES.len() - 1);
        let bias = p[2] as f64 * 0.8;
        let bias_out = curve(mode, bias);
        if (p[3], p[4]) != self.filters {
            self.filters = (p[3], p[4]);
            self.lowcut.highpass(fs, p[3] as f64, std::f64::consts::FRAC_1_SQRT_2);
            self.tone.lowpass(fs, p[4] as f64, std::f64::consts::FRAC_1_SQRT_2);
        }
        let use_lowcut = p[3] > 10.5;
        let use_tone = p[4] < 19_500.0 && (p[4] as f64) < 0.45 * fs;
        let dc_pole = 1.0 - 2.0 * std::f64::consts::PI * DC_HZ / fs;
        let (gain, out) = Self::targets(p);
        let n = l.len().min(r.len());
        let gains = ramp(self.gain, gain, n).zip(ramp(self.out, out, n)).zip(ramp(self.mix, p[6], n));
        for ((x, y), ((g, o), m)) in l.iter_mut().zip(r.iter_mut()).zip(gains) {
            for (ch, s) in [x, y].into_iter().enumerate() {
                let dry = *s;
                let mut v = dry as f64;
                if use_lowcut {
                    v = self.lowcut.tick(ch, v);
                }
                let u = v * g as f64 + bias;
                let u1 = self.prev[ch];
                self.prev[ch] = u;
                let d = u - u1;
                let shaped = if d.abs() > 1e-6 {
                    (curve_integral(mode, u) - curve_integral(mode, u1)) / d
                } else {
                    curve(mode, 0.5 * (u + u1))
                } - bias_out;
                // DC blocker
                let dc = shaped - self.dc_x[ch] + dc_pole * self.dc_y[ch];
                self.dc_x[ch] = shaped;
                self.dc_y[ch] = dc;
                let mut w = dc;
                if use_tone {
                    w = self.tone.tick(ch, w);
                }
                let wet = w as f32 * o;
                *s = dry + (wet - dry) * m;
            }
        }
        (self.gain, self.out, self.mix) = (gain, out, p[6]);
        for v in self.dc_x.iter_mut().chain(&mut self.dc_y) {
            if v.abs() < 1e-30 {
                *v = 0.0;
            }
        }
        self.lowcut.flush();
        self.tone.flush();
    }
}

/// The bitcrusher: rounds each sample to fewer levels and holds it for a
/// while, as a cheap old sampler would. Rough edges are the point, so
/// nothing is filtered.
pub(crate) struct Crush {
    /// Time until the next new sample, counted in output samples.
    phase: f64,
    held: [f32; 2],
    mix: f32,
}

impl Crush {
    pub fn new() -> Self {
        Self { phase: 0.0, held: [0.0; 2], mix: 1.0 }
    }

    pub fn reset(&mut self, p: &Params) {
        self.phase = 1.0;
        self.held = [0.0; 2];
        self.mix = p[2];
    }

    pub fn process(&mut self, fs: f64, p: &Params, l: &mut [f32], r: &mut [f32]) {
        let levels = 2f32.powf(p[0].clamp(1.0, 16.0) - 1.0);
        let step = (p[1] as f64 / fs).min(1.0);
        let n = l.len().min(r.len());
        for ((x, y), m) in l.iter_mut().zip(r.iter_mut()).zip(ramp(self.mix, p[2], n)) {
            self.phase += step;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
                for (h, v) in self.held.iter_mut().zip([*x, *y]) {
                    *h = ((v * levels).round() / levels).clamp(-1.0, 1.0);
                }
            }
            // written so that full mix gives exactly the held value
            *x = self.held[0] + (*x - self.held[0]) * (1.0 - m);
            *y = self.held[1] + (*y - self.held[1]) * (1.0 - m);
        }
        self.mix = p[2];
    }
}
