//! Effects that move in time with the song or drift like old gear: the
//! auto filter, the tremolo (and autopan) and the tape.

use super::lfo::{FxClock, LFO_SHAPES, LFO_SYNC, Lfo};
use super::{Biquad, MAX_RATE, Params, ramp};
use crate::synth_params::{ParamKind, ParamSpec, float};

pub const FILTER_TYPES: &[&str] = &["lowpass", "highpass", "bandpass"];

pub const AUTOFILTER_PARAMS: &[ParamSpec] = &[
    ParamSpec { id: "type", name: "Type", min: 0.0, max: 2.0, default: 0.0, skew: 1.0, unit: "", kind: ParamKind::Choice(FILTER_TYPES) },
    float("cutoff", "Cutoff (lowest)", 30.0, 18_000.0, 600.0, 0.3, " Hz"),
    float("resonance", "Resonance", 0.0, 1.0, 0.4, 1.0, ""),
    ParamSpec { id: "sync", name: "Sync", min: 0.0, max: 7.0, default: 3.0, skew: 1.0, unit: "", kind: ParamKind::Choice(LFO_SYNC) },
    float("rate", "Rate (when sync is free)", 0.05, 20.0, 1.0, 0.4, " Hz"),
    ParamSpec { id: "shape", name: "LFO Shape", min: 0.0, max: 5.0, default: 0.0, skew: 1.0, unit: "", kind: ParamKind::Choice(LFO_SHAPES) },
    float("depth", "LFO Sweep", 0.0, 6.0, 3.0, 1.0, " oct"),
    float("env", "Follow Level", -6.0, 6.0, 0.0, 1.0, " oct"),
    float("drive", "Drive", 0.0, 24.0, 0.0, 1.0, " dB"),
    float("mix", "Mix", 0.0, 1.0, 1.0, 1.0, ""),
];

pub const TREMOLO_PARAMS: &[ParamSpec] = &[
    ParamSpec { id: "sync", name: "Sync", min: 0.0, max: 7.0, default: 2.0, skew: 1.0, unit: "", kind: ParamKind::Choice(LFO_SYNC) },
    float("rate", "Rate (when sync is free)", 0.1, 20.0, 4.0, 0.4, " Hz"),
    ParamSpec { id: "shape", name: "Shape", min: 0.0, max: 5.0, default: 0.0, skew: 1.0, unit: "", kind: ParamKind::Choice(LFO_SHAPES) },
    float("depth", "Depth", 0.0, 1.0, 0.6, 1.0, ""),
    float("spread", "Autopan (left vs right)", 0.0, 1.0, 0.0, 1.0, ""),
];

pub const TAPE_PARAMS: &[ParamSpec] = &[
    float("wow", "Wow (slow pitch drift)", 0.0, 1.0, 0.3, 1.0, ""),
    float("wow_rate", "Wow Rate", 0.1, 3.0, 0.5, 0.5, " Hz"),
    float("flutter", "Flutter (fast wobble)", 0.0, 1.0, 0.2, 1.0, ""),
    float("saturation", "Saturation", 0.0, 1.0, 0.3, 1.0, ""),
    float("tone", "Tone (high cut)", 1000.0, 20_000.0, 9000.0, 0.3, " Hz"),
    float("hiss", "Hiss", 0.0, 1.0, 0.0, 1.0, ""),
    float("mix", "Mix", 0.0, 1.0, 1.0, 1.0, ""),
];

/// How long a step in the LFO's own shape (a square, a random step) takes
/// to land, so a hard edge thumps instead of clicking.
const EDGE_S: f32 = 0.0015;

fn coeff(seconds: f32, fs: f32) -> f32 {
    1.0 - (-1.0 / (seconds * fs)).exp()
}

/// A filter that sweeps up from the cutoff by up to "LFO sweep" octaves in
/// time with the song, and moves with the level ("follow level": positive
/// opens on loud notes, negative closes). A state-variable filter, solved
/// per sample (Simper's trapezoidal form), so it can move fast without
/// zipper noise or blowing up. Drive pushes the sound into it.
pub(crate) struct AutoFilter {
    lfo: Lfo,
    ic: [[f32; 2]; 2],
    /// Smoothed sweep, in octaves above the cutoff.
    octaves: f32,
    /// Level follower.
    env: f32,
    drive: f32,
    mix: f32,
}

impl AutoFilter {
    pub fn new() -> Self {
        Self {
            lfo: Lfo::new(0x5EED_F11E),
            ic: [[0.0; 2]; 2],
            octaves: f32::NAN,
            env: 0.0,
            drive: 1.0,
            mix: 1.0,
        }
    }

    pub fn reset(&mut self, p: &Params) {
        self.lfo.reset();
        self.ic = [[0.0; 2]; 2];
        self.octaves = f32::NAN;
        self.env = 0.0;
        self.drive = super::db_to_lin(p[8]);
        self.mix = p[9];
    }

    pub fn process(&mut self, clock: &FxClock, p: &Params, l: &mut [f32], r: &mut [f32]) {
        let fs = clock.fs as f32;
        let mode = p[0].max(0.0) as usize;
        let cutoff = p[1];
        let k = 2.0 - 1.96 * p[2].clamp(0.0, 1.0);
        let (shape, depth, env_oct) = (p[5], p[6], p[7]);
        let drive_to = super::db_to_lin(p[8]);
        let driven = p[8] > 0.01 || self.drive > 1.0001;
        self.lfo.start_block(clock, p[3], p[4]);
        let edge = coeff(EDGE_S, fs);
        let (attack, release) = (coeff(0.003, fs), coeff(0.12, fs));
        let top = (0.45 * fs).min(20_000.0);
        let n = l.len().min(r.len());
        let gains = ramp(self.drive, drive_to, n).zip(ramp(self.mix, p[9], n));
        for ((x, y), (g, m)) in l.iter_mut().zip(r.iter_mut()).zip(gains) {
            let peak = x.abs().max(y.abs());
            self.env += (peak - self.env) * if peak > self.env { attack } else { release };
            let (u, _) = self.lfo.tick(shape, 0.0);
            let want = depth * u + env_oct * self.env.min(1.0);
            if self.octaves.is_nan() {
                self.octaves = want;
            }
            self.octaves += (want - self.octaves) * edge;
            let f = (cutoff * 2f32.powf(self.octaves)).clamp(20.0, top);
            let g_f = (std::f32::consts::PI * f / fs).tan();
            let a1 = 1.0 / (1.0 + g_f * (g_f + k));
            let a2 = g_f * a1;
            let a3 = g_f * a2;
            for (ch, s) in [x, y].into_iter().enumerate() {
                let dry = *s;
                // drive: into a soft curve, and back down by half as much
                let v0 = if driven { (dry * g).tanh() / g.sqrt() } else { dry };
                let [ic1, ic2] = &mut self.ic[ch];
                let v3 = v0 - *ic2;
                let v1 = a1 * *ic1 + a2 * v3;
                let v2 = *ic2 + a2 * *ic1 + a3 * v3;
                *ic1 = 2.0 * v1 - *ic1;
                *ic2 = 2.0 * v2 - *ic2;
                let wet = match mode {
                    0 => v2,
                    1 => v0 - k * v1 - v2,
                    _ => v1 * k,
                };
                *s = dry + (wet - dry) * m;
            }
        }
        for v in self.ic.iter_mut().flatten() {
            if v.abs() < 1e-20 {
                *v = 0.0;
            }
        }
        if self.env < 1e-20 {
            self.env = 0.0;
        }
        self.drive = drive_to;
        self.mix = p[9];
    }
}

/// Volume pulsing in time with the song. With "autopan" up the right side
/// pulses against the left, so the sound swings across.
pub(crate) struct Tremolo {
    lfo: Lfo,
    gain: [f32; 2],
}

impl Tremolo {
    pub fn new() -> Self {
        Self { lfo: Lfo::new(0x7E3E_0101), gain: [1.0; 2] }
    }

    pub fn reset(&mut self) {
        self.lfo.reset();
        self.gain = [f32::NAN; 2];
    }

    pub fn process(&mut self, clock: &FxClock, p: &Params, l: &mut [f32], r: &mut [f32]) {
        let edge = coeff(EDGE_S, clock.fs as f32);
        self.lfo.start_block(clock, p[0], p[1]);
        let (shape, depth) = (p[2], p[3].clamp(0.0, 1.0));
        let offset = 0.5 * p[4].clamp(0.0, 1.0) as f64;
        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            let (ul, ur) = self.lfo.tick(shape, offset);
            for ((s, u), g) in [(x, ul), (y, ur)].into_iter().zip(&mut self.gain) {
                let want = 1.0 - depth + depth * u;
                if g.is_nan() {
                    *g = want;
                }
                *g += (want - *g) * edge;
                *s *= *g;
            }
        }
    }
}

/// Longest the tape's moving delay reaches, in seconds.
const TAPE_MAX_S: f64 = 0.01;
/// The tape's resting delay: the wow swings either side of it.
const TAPE_BASE_S: f32 = 0.0045;
/// Delay swing at full wow and full flutter, in seconds.
const WOW_S: f32 = 0.003;
const FLUTTER_S: f32 = 0.00012;
/// Flutter speeds: a main wobble and a faster, quieter one.
const FLUTTER_HZ: [f32; 2] = [7.1, 12.9];
/// Hiss level at full, about -45 dB RMS.
const HISS: f32 = 0.01;

/// Old tape: the pitch drifts slowly (wow, a sine with a random drift) and
/// wobbles fast (flutter); loud peaks round off; the top end dulls; hiss
/// underneath if asked. It runs a few milliseconds late, like a tape head.
pub(crate) struct Tape {
    buf: [Vec<f32>; 2],
    pos: usize,
    wow_phase: f32,
    flutter_phase: [f32; 2],
    drift: f32,
    drift_to: f32,
    /// Smoothed amounts.
    wow: f32,
    flutter: f32,
    tone: Biquad,
    tone_hz: f32,
    rng: u32,
    mix: f32,
}

impl Tape {
    pub fn new() -> Self {
        let len = (TAPE_MAX_S * MAX_RATE) as usize + 4;
        Self {
            buf: [vec![0.0; len], vec![0.0; len]],
            pos: 0,
            wow_phase: 0.0,
            flutter_phase: [0.0; 2],
            drift: 0.0,
            drift_to: 0.0,
            wow: 0.0,
            flutter: 0.0,
            tone: Biquad::default(),
            tone_hz: f32::NAN,
            rng: 0x7A9E_0001,
            mix: 1.0,
        }
    }

    pub fn reset(&mut self, p: &Params) {
        for b in &mut self.buf {
            b.fill(0.0);
        }
        self.pos = 0;
        self.wow_phase = 0.0;
        self.flutter_phase = [0.0; 2];
        self.drift = 0.0;
        self.drift_to = 0.0;
        self.wow = p[0];
        self.flutter = p[2];
        self.tone.clear();
        self.tone_hz = f32::NAN;
        self.mix = p[6];
    }

    fn noise(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }

    pub fn process(&mut self, clock: &FxClock, p: &Params, l: &mut [f32], r: &mut [f32]) {
        let fs = clock.fs as f32;
        let tau = std::f32::consts::TAU;
        if p[4] != self.tone_hz {
            self.tone_hz = p[4];
            self.tone.lowpass(clock.fs, p[4] as f64, std::f64::consts::FRAC_1_SQRT_2);
        }
        let use_tone = p[4] < 19_500.0 && p[4] < 0.45 * fs;
        let len = self.buf[0].len();
        let glide = coeff(0.05, fs);
        let wow_rate = p[1].max(0.01);
        let drift_glide = coeff(1.0 / wow_rate, fs);
        let sat = 1.0 + 4.0 * p[3].clamp(0.0, 1.0);
        let saturate = p[3] > 0.001;
        let hiss = p[5].clamp(0.0, 1.0) * HISS;
        let n = l.len().min(r.len());
        for ((x, y), m) in l.iter_mut().zip(r.iter_mut()).zip(ramp(self.mix, p[6], n)) {
            self.wow += (p[0] - self.wow) * glide;
            self.flutter += (p[2] - self.flutter) * glide;
            self.wow_phase += wow_rate / fs;
            if self.wow_phase >= 1.0 {
                self.wow_phase -= 1.0;
                self.drift_to = self.noise();
            }
            self.drift += (self.drift_to - self.drift) * drift_glide;
            let wow = 0.7 * (tau * self.wow_phase).sin() + 0.3 * self.drift;
            let mut flutter = 0.0;
            for (ph, hz) in self.flutter_phase.iter_mut().zip(FLUTTER_HZ) {
                *ph += hz / fs;
                if *ph >= 1.0 {
                    *ph -= 1.0;
                }
            }
            flutter += (tau * self.flutter_phase[0]).sin() + 0.35 * (tau * self.flutter_phase[1]).sin();
            flutter /= 1.35;
            let d = ((TAPE_BASE_S + WOW_S * self.wow * wow + FLUTTER_S * self.flutter * flutter) * fs).clamp(1.0, (len - 3) as f32);
            let input = [*x, *y];
            let mut out = [0.0f32; 2];
            for ch in 0..2 {
                let v = input[ch];
                // rounds loud peaks off; quiet sound passes at the same level
                let v = if saturate { (v * sat).tanh() / sat } else { v };
                self.buf[ch][self.pos] = v;
                let di = d as usize;
                let frac = d - di as f32;
                let a = self.buf[ch][(self.pos + len - di) % len];
                let b = self.buf[ch][(self.pos + len - di - 1) % len];
                let mut w = a + (b - a) * frac;
                if hiss > 0.0 {
                    w += self.noise() * hiss;
                }
                if use_tone {
                    w = self.tone.tick(ch, w as f64) as f32;
                }
                out[ch] = w;
            }
            self.pos = (self.pos + 1) % len;
            *x += (out[0] - *x) * m;
            *y += (out[1] - *y) * m;
        }
        self.mix = p[6];
        self.tone.flush();
    }
}
