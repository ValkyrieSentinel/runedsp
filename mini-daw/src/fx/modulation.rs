//! Movement from short moving delays and allpass filters: chorus, flanger
//! and phaser.

use super::lfo::{FxClock, LFO_SYNC, Lfo};
use super::{MAX_RATE, Params, ramp};
use crate::synth_params::{ParamKind, ParamSpec, float};

pub const CHORUS_PARAMS: &[ParamSpec] = &[
    float("rate", "Rate", 0.05, 5.0, 0.6, 0.4, " Hz"),
    float("depth", "Depth", 0.0, 8.0, 3.0, 1.0, " ms"),
    float("delay", "Delay (shortest)", 3.0, 30.0, 8.0, 1.0, " ms"),
    ParamSpec { id: "voices", name: "Voices", min: 1.0, max: 3.0, default: 2.0, skew: 1.0, unit: "", kind: ParamKind::Int },
    float("feedback", "Feedback", 0.0, 0.7, 0.0, 1.0, ""),
    float("width", "Stereo Width", 0.0, 1.0, 1.0, 1.0, ""),
    float("mix", "Mix", 0.0, 1.0, 0.5, 1.0, ""),
];

pub const FLANGER_PARAMS: &[ParamSpec] = &[
    ParamSpec { id: "sync", name: "Sync", min: 0.0, max: 7.0, default: 0.0, skew: 1.0, unit: "", kind: ParamKind::Choice(LFO_SYNC) },
    float("rate", "Rate (when sync is free)", 0.02, 5.0, 0.25, 0.4, " Hz"),
    float("depth", "Depth", 0.0, 5.0, 2.0, 1.0, " ms"),
    float("delay", "Delay (shortest)", 0.1, 10.0, 0.5, 0.5, " ms"),
    float("feedback", "Feedback", -0.95, 0.95, 0.6, 1.0, ""),
    float("width", "Stereo Width", 0.0, 1.0, 0.25, 1.0, ""),
    float("mix", "Mix", 0.0, 1.0, 0.5, 1.0, ""),
];

pub const PHASER_PARAMS: &[ParamSpec] = &[
    ParamSpec { id: "sync", name: "Sync", min: 0.0, max: 7.0, default: 0.0, skew: 1.0, unit: "", kind: ParamKind::Choice(LFO_SYNC) },
    float("rate", "Rate (when sync is free)", 0.02, 10.0, 0.3, 0.4, " Hz"),
    ParamSpec { id: "stages", name: "Stages", min: 2.0, max: 12.0, default: 6.0, skew: 1.0, unit: "", kind: ParamKind::Int },
    float("freq", "Lowest Freq", 50.0, 5000.0, 300.0, 0.3, " Hz"),
    float("depth", "Sweep", 0.0, 7.0, 4.0, 1.0, " oct"),
    float("feedback", "Feedback", -0.9, 0.9, 0.4, 1.0, ""),
    float("width", "Stereo Width", 0.0, 1.0, 0.5, 1.0, ""),
    float("mix", "Mix", 0.0, 1.0, 0.5, 1.0, ""),
];

/// Longest delay the chorus and flanger reach, in seconds.
const MAX_MOD_DELAY_S: f64 = 0.045;
/// Knob changes to delay and depth glide over about this long, so they bend
/// the pitch a little instead of clicking.
const GLIDE_S: f32 = 0.05;

/// The chorus and the flanger: up to three taps per side reading a delay
/// line at times an LFO moves. The flanger is one tap with feedback, timed
/// short enough to comb the sound. "Delay" is the shortest time; the LFO
/// moves each tap up to "depth" further.
pub(crate) struct ModDelay {
    buf: [Vec<f32>; 2],
    pos: usize,
    lfo: Lfo,
    /// Delay and depth in samples, gliding.
    delay: f32,
    depth: f32,
    /// The first tap of each side, fed back.
    last: [f32; 2],
    mix: f32,
}

/// One effect's settings, spelled out (the chorus has no sync).
struct ModSettings {
    sync: f32,
    rate: f32,
    depth_ms: f32,
    delay_ms: f32,
    voices: usize,
    feedback: f32,
    width: f32,
    mix: f32,
    /// LFO shape: sine for the chorus, triangle for the flanger.
    shape: f32,
}

impl ModSettings {
    fn chorus(p: &Params) -> Self {
        Self {
            sync: 0.0,
            rate: p[0],
            depth_ms: p[1],
            delay_ms: p[2],
            voices: (p[3].round() as usize).clamp(1, 3),
            feedback: p[4].clamp(0.0, 0.7),
            width: p[5],
            mix: p[6],
            shape: 0.0,
        }
    }

    fn flanger(p: &Params) -> Self {
        Self {
            sync: p[0],
            rate: p[1],
            depth_ms: p[2],
            delay_ms: p[3],
            voices: 1,
            feedback: p[4].clamp(-0.95, 0.95),
            width: p[5],
            mix: p[6],
            shape: 1.0,
        }
    }
}

impl ModDelay {
    pub fn new() -> Self {
        let len = (MAX_MOD_DELAY_S * MAX_RATE) as usize + 4;
        Self {
            buf: [vec![0.0; len], vec![0.0; len]],
            pos: 0,
            lfo: Lfo::new(0x1234_5677),
            delay: 0.0,
            depth: 0.0,
            last: [0.0; 2],
            mix: 0.0,
        }
    }

    fn reset_with(&mut self, fs: f64, s: &ModSettings) {
        for b in &mut self.buf {
            b.fill(0.0);
        }
        self.pos = 0;
        self.lfo.reset();
        self.delay = s.delay_ms * 0.001 * fs as f32;
        self.depth = s.depth_ms * 0.001 * fs as f32;
        self.last = [0.0; 2];
        self.mix = s.mix;
    }

    pub fn reset_chorus(&mut self, fs: f64, p: &Params) {
        self.reset_with(fs, &ModSettings::chorus(p));
    }

    pub fn reset_flanger(&mut self, fs: f64, p: &Params) {
        self.reset_with(fs, &ModSettings::flanger(p));
    }

    pub fn process_chorus(&mut self, clock: &FxClock, p: &Params, l: &mut [f32], r: &mut [f32]) {
        self.run(clock, &ModSettings::chorus(p), l, r);
    }

    pub fn process_flanger(&mut self, clock: &FxClock, p: &Params, l: &mut [f32], r: &mut [f32]) {
        self.run(clock, &ModSettings::flanger(p), l, r);
    }

    fn run(&mut self, clock: &FxClock, s: &ModSettings, l: &mut [f32], r: &mut [f32]) {
        let fs = clock.fs as f32;
        let len = self.buf[0].len();
        let longest = (len - 3) as f32;
        let delay_to = (s.delay_ms * 0.001 * fs).clamp(1.0, longest);
        let depth_to = (s.depth_ms * 0.001 * fs).clamp(0.0, longest - delay_to);
        let glide = 1.0 - (-1.0 / (GLIDE_S * fs)).exp();
        self.lfo.start_block(clock, s.sync, s.rate);
        // the right side's LFO runs up to a quarter cycle ahead
        let offset = 0.25 * s.width as f64;
        let voice_gain = 1.0 / s.voices as f32;
        let n = l.len().min(r.len());
        for ((x, y), m) in l.iter_mut().zip(r.iter_mut()).zip(ramp(self.mix, s.mix, n)) {
            self.delay += (delay_to - self.delay) * glide;
            self.depth += (depth_to - self.depth) * glide;
            // voice k's LFO is k/voices of a cycle on
            let mut wet = [0.0f32; 2];
            for k in 0..s.voices {
                let shift = k as f64 * voice_gain as f64;
                let u = [self.lfo.peek(s.shape, shift), self.lfo.peek(s.shape, shift + offset)];
                for (ch, u) in u.into_iter().enumerate() {
                    let d = (self.delay + self.depth * u).min(longest);
                    let tap = read(&self.buf[ch], self.pos, d);
                    if k == 0 {
                        self.last[ch] = tap;
                    }
                    wet[ch] += tap * voice_gain;
                }
            }
            self.lfo.advance();
            for ((buf, input), last) in self.buf.iter_mut().zip([*x, *y]).zip(self.last) {
                let w = input + s.feedback * last;
                buf[self.pos] = if w.abs() < 1e-20 { 0.0 } else { w };
            }
            self.pos = (self.pos + 1) % len;
            let (d, w) = equal_power(m);
            *x = *x * d + wet[0] * w;
            *y = *y * d + wet[1] * w;
        }
        self.mix = s.mix;
    }
}

/// Dry and wet levels for a mix of `m` (0..1) that keeps the loudness even:
/// the moved copy is often out of step with the dry sound, and a plain
/// half-and-half blend loses about 3 dB.
#[inline]
fn equal_power(m: f32) -> (f32, f32) {
    let a = m.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
    (a.cos(), a.sin())
}

/// The delay line `d` samples (fractional) behind `pos`.
#[inline]
fn read(buf: &[f32], pos: usize, d: f32) -> f32 {
    let len = buf.len();
    let di = d as usize;
    let frac = d - di as f32;
    let a = buf[(pos + len - di) % len];
    let b = buf[(pos + 2 * len - di - 1) % len];
    a + (b - a) * frac
}

/// Most allpass stages.
const MAX_STAGES: usize = 12;

/// The phaser: a chain of first-order allpass filters whose corner sweeps
/// up from "lowest freq" by "sweep" octaves; mixed with the dry sound, every
/// two stages make a moving notch. Feedback sharpens the notches.
pub(crate) struct Phaser {
    lfo: Lfo,
    /// Allpass states, per side.
    state: [[f32; MAX_STAGES]; 2],
    last: [f32; 2],
    stages: usize,
    mix: f32,
}

impl Phaser {
    pub fn new() -> Self {
        Self {
            lfo: Lfo::new(0x0BAD_5EED),
            state: [[0.0; MAX_STAGES]; 2],
            last: [0.0; 2],
            stages: 6,
            mix: 0.0,
        }
    }

    pub fn reset(&mut self, p: &Params) {
        self.lfo.reset();
        self.state = [[0.0; MAX_STAGES]; 2];
        self.last = [0.0; 2];
        self.stages = Self::stages_of(p);
        self.mix = p[7];
    }

    fn stages_of(p: &Params) -> usize {
        (p[2].round() as usize).clamp(2, MAX_STAGES)
    }

    pub fn process(&mut self, clock: &FxClock, p: &Params, l: &mut [f32], r: &mut [f32]) {
        let fs = clock.fs as f32;
        let stages = Self::stages_of(p);
        if stages > self.stages {
            // stages coming back in start from rest
            for side in &mut self.state {
                side[self.stages..stages].fill(0.0);
            }
        }
        self.stages = stages;
        let (low, sweep, feedback) = (p[3], p[4], p[5].clamp(-0.9, 0.9));
        let top = 0.45 * fs;
        self.lfo.start_block(clock, p[0], p[1]);
        let offset = 0.5 * p[6] as f64;
        let n = l.len().min(r.len());
        for ((x, y), m) in l.iter_mut().zip(r.iter_mut()).zip(ramp(self.mix, p[7], n)) {
            let (dry_gain, wet_gain) = equal_power(m);
            // triangle sweep
            let (ul, ur) = self.lfo.tick(1.0, offset);
            for (ch, (s, u)) in [(x, ul), (y, ur)].into_iter().enumerate() {
                let f = (low * 2f32.powf(sweep * u)).min(top);
                let g = (std::f32::consts::PI * f / fs).tan();
                let k = g / (1.0 + g);
                // fed back through a soft curve, so strong feedback rings but never runs away
                let mut v = *s + feedback * self.last[ch].tanh();
                for z in &mut self.state[ch][..stages] {
                    // first-order allpass, trapezoidal: stays smooth while
                    // its corner moves every sample
                    let t = (v - *z) * k;
                    let lp = t + *z;
                    *z = lp + t;
                    v = 2.0 * lp - v;
                }
                self.last[ch] = if v.abs() < 1e-20 { 0.0 } else { v };
                *s = *s * dry_gain + v * wet_gain;
            }
        }
        for z in self.state.iter_mut().flatten() {
            if z.abs() < 1e-20 {
                *z = 0.0;
            }
        }
        self.mix = p[7];
    }
}
