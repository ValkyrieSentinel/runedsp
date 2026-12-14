//! Effects: insert slots on every track and on the master (EQ, compressor,
//! delay, and the colour and movement effects in `drive`, `modulation` and
//! `motion`), and one shared reverb that the tracks feed through their sends.
//!
//! Like the mixer, every effect has a control side (atomics the control
//! thread writes and the audio thread reads once per block) and an audio
//! side (filter state and delay lines, allocated up front). Nothing here
//! allocates or locks on the audio thread.
//!
//! A track's signal path: instrument -> insert slots 1..4 -> fader and pan
//! -> master, plus a post-fader send to the reverb, whose return also goes
//! to the master. The master runs its own slots before its fader and the
//! safety limiter.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::params::ParamKind;

use crate::params::{ParamSpec, float};

mod drive;
#[cfg(test)]
mod effect_tests;
mod lfo;
mod modulation;
mod motion;

pub use lfo::FxClock;
pub use drive::DRIVE_MODES;
pub use lfo::{LFO_SHAPES, LFO_SYNC};

/// Insert slots per track and on the master.
pub const FX_SLOTS: usize = 4;
/// Most parameters any effect has.
pub const MAX_FX_PARAMS: usize = 12;

/// One effect's settings as the audio thread reads them, by parameter index.
pub type Params = [f32; MAX_FX_PARAMS];

/// The kinds of insert effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxKind {
    /// Low cut, low shelf, mid bell and high shelf.
    Eq,
    /// Evens out the level: turns down whatever goes over the threshold.
    Compressor,
    /// Echoes, in time with the song or in milliseconds, optionally
    /// bouncing between left and right.
    Delay,
    /// Saturation and distortion: tape, tube, hard clip or wavefolder.
    Drive,
    /// Bitcrusher: fewer bits and a lower sample rate.
    Crush,
    /// A few slowly moving copies of the sound, for width and shimmer.
    Chorus,
    /// A very short moving echo with feedback: the jet sweep.
    Flanger,
    /// Moving notches from a chain of allpass filters.
    Phaser,
    /// A filter that sweeps in time with the song, or follows the level.
    AutoFilter,
    /// Volume, or left-right position, pulsing in time with the song.
    Tremolo,
    /// Old tape: slow wow, fast flutter, soft saturation, dull top, hiss.
    Tape,
}

impl FxKind {
    pub const ALL: &'static [FxKind] = &[
        FxKind::Eq,
        FxKind::Compressor,
        FxKind::Delay,
        FxKind::Drive,
        FxKind::Crush,
        FxKind::Chorus,
        FxKind::Flanger,
        FxKind::Phaser,
        FxKind::AutoFilter,
        FxKind::Tremolo,
        FxKind::Tape,
    ];

    pub fn id(self) -> &'static str {
        match self {
            FxKind::Eq => "eq",
            FxKind::Compressor => "comp",
            FxKind::Delay => "delay",
            FxKind::Drive => "drive",
            FxKind::Crush => "crush",
            FxKind::Chorus => "chorus",
            FxKind::Flanger => "flanger",
            FxKind::Phaser => "phaser",
            FxKind::AutoFilter => "autofilter",
            FxKind::Tremolo => "tremolo",
            FxKind::Tape => "tape",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            FxKind::Eq => "EQ",
            FxKind::Compressor => "Compressor",
            FxKind::Delay => "Delay",
            FxKind::Drive => "Drive",
            FxKind::Crush => "Bitcrusher",
            FxKind::Chorus => "Chorus",
            FxKind::Flanger => "Flanger",
            FxKind::Phaser => "Phaser",
            FxKind::AutoFilter => "Auto Filter",
            FxKind::Tremolo => "Tremolo",
            FxKind::Tape => "Tape",
        }
    }

    pub fn params(self) -> &'static [ParamSpec] {
        match self {
            FxKind::Eq => EQ_PARAMS,
            FxKind::Compressor => COMP_PARAMS,
            FxKind::Delay => DELAY_PARAMS,
            FxKind::Drive => drive::DRIVE_PARAMS,
            FxKind::Crush => drive::CRUSH_PARAMS,
            FxKind::Chorus => modulation::CHORUS_PARAMS,
            FxKind::Flanger => modulation::FLANGER_PARAMS,
            FxKind::Phaser => modulation::PHASER_PARAMS,
            FxKind::AutoFilter => motion::AUTOFILTER_PARAMS,
            FxKind::Tremolo => motion::TREMOLO_PARAMS,
            FxKind::Tape => motion::TAPE_PARAMS,
        }
    }

    /// By id, case-insensitive. A few other names work too: `compressor`,
    /// `saturation`, `distortion`, `bitcrusher`, `filter`, `autopan`.
    pub fn from_id(id: &str) -> Result<FxKind, String> {
        const OTHER_NAMES: &[(&str, FxKind)] = &[
            ("compressor", FxKind::Compressor),
            ("saturation", FxKind::Drive),
            ("distortion", FxKind::Drive),
            ("bitcrusher", FxKind::Crush),
            ("filter", FxKind::AutoFilter),
            ("auto-filter", FxKind::AutoFilter),
            ("autopan", FxKind::Tremolo),
        ];
        if let Some((_, k)) = OTHER_NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(id)) {
            return Ok(*k);
        }
        Self::ALL
            .iter()
            .copied()
            .find(|k| k.id().eq_ignore_ascii_case(id))
            .ok_or_else(|| {
                let ids: Vec<&str> = Self::ALL.iter().map(|k| k.id()).collect();
                format!("no effect {id:?} ({})", ids.join(", "))
            })
    }

    fn code(self) -> u32 {
        Self::ALL.iter().position(|k| *k == self).map_or(0, |i| i as u32 + 1)
    }

    fn from_code(code: u32) -> Option<FxKind> {
        Self::ALL.get((code as usize).checked_sub(1)?).copied()
    }
}

pub const EQ_PARAMS: &[ParamSpec] = &[
    float("lowcut", "Low Cut", 10.0, 1000.0, 10.0, 0.3, " Hz"),
    float("low_freq", "Low Shelf Freq", 30.0, 1000.0, 120.0, 0.3, " Hz"),
    float("low_gain", "Low Shelf Gain", -18.0, 18.0, 0.0, 1.0, " dB"),
    float("mid_freq", "Mid Freq", 100.0, 10_000.0, 1000.0, 0.25, " Hz"),
    float("mid_gain", "Mid Gain", -18.0, 18.0, 0.0, 1.0, " dB"),
    float("mid_q", "Mid Width (Q)", 0.3, 8.0, 0.9, 0.5, ""),
    float("high_freq", "High Shelf Freq", 1000.0, 18_000.0, 6000.0, 0.3, " Hz"),
    float("high_gain", "High Shelf Gain", -18.0, 18.0, 0.0, 1.0, " dB"),
];

pub const COMP_PARAMS: &[ParamSpec] = &[
    float("threshold", "Threshold", -60.0, 0.0, -18.0, 1.0, " dB"),
    float("ratio", "Ratio", 1.0, 20.0, 3.0, 0.5, ":1"),
    float("attack", "Attack", 0.1, 100.0, 10.0, 0.4, " ms"),
    float("release", "Release", 10.0, 1000.0, 120.0, 0.4, " ms"),
    float("knee", "Knee", 0.0, 12.0, 6.0, 1.0, " dB"),
    float("makeup", "Makeup Gain", -12.0, 24.0, 0.0, 1.0, " dB"),
    float("mix", "Mix (parallel)", 0.0, 1.0, 1.0, 1.0, ""),
];

/// Delay times in step with the song; `free` uses `time` in milliseconds.
pub const DELAY_SYNC: &[&str] = &["free", "1/16", "1/8t", "1/8", "1/8.", "1/4t", "1/4", "1/4.", "1/2"];
/// Each `DELAY_SYNC` choice in beats (quarter notes); 0 for free.
const SYNC_BEATS: [f64; 9] = [0.0, 0.25, 1.0 / 3.0, 0.5, 0.75, 2.0 / 3.0, 1.0, 1.5, 2.0];
/// Longest echo, in seconds.
pub const MAX_DELAY_S: f64 = 2.0;

pub const DELAY_PARAMS: &[ParamSpec] = &[
    ParamSpec { id: "sync", name: "Sync", min: 0.0, max: 8.0, default: 4.0, skew: 1.0, unit: "", kind: ParamKind::Choice(DELAY_SYNC) },
    float("time", "Time (when sync is free)", 1.0, 2000.0, 375.0, 0.4, " ms"),
    float("feedback", "Feedback", 0.0, 0.95, 0.35, 1.0, ""),
    float("mix", "Echo Level", 0.0, 1.0, 0.25, 1.0, ""),
    ParamSpec { id: "pingpong", name: "Ping-Pong", min: 0.0, max: 1.0, default: 1.0, skew: 1.0, unit: "", kind: ParamKind::Bool },
    float("tone", "Echo Tone (high cut)", 500.0, 18_000.0, 5000.0, 0.3, " Hz"),
    float("lowcut", "Echo Low Cut", 20.0, 1000.0, 120.0, 0.3, " Hz"),
];

pub const REVERB_PARAMS: &[ParamSpec] = &[
    float("decay", "Decay (RT60)", 0.3, 15.0, 2.2, 0.4, " s"),
    float("predelay", "Pre-delay", 0.0, 250.0, 20.0, 1.0, " ms"),
    float("damp", "Damping", 1000.0, 18_000.0, 6000.0, 0.3, " Hz"),
    float("lowcut", "Low Cut", 20.0, 1000.0, 200.0, 0.3, " Hz"),
    float("width", "Width", 0.0, 1.0, 1.0, 1.0, ""),
];

fn param_index(specs: &[ParamSpec], id: &str) -> Result<usize, String> {
    specs.iter().position(|p| p.id == id).ok_or_else(|| {
        let ids: Vec<&str> = specs.iter().map(|p| p.id).collect();
        format!("no parameter {id:?} ({})", ids.join(", "))
    })
}

/// Parameter values shared between the threads.
pub struct ParamBank {
    values: [AtomicU32; MAX_FX_PARAMS],
}

impl ParamBank {
    fn new(specs: &[ParamSpec]) -> Self {
        let b = Self {
            values: std::array::from_fn(|_| AtomicU32::new(0)),
        };
        b.reset(specs);
        b
    }

    fn reset(&self, specs: &[ParamSpec]) {
        for (i, v) in self.values.iter().enumerate() {
            let d = specs.get(i).map_or(0.0, |p| p.default);
            v.store(d.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn get(&self, index: usize) -> f32 {
        f32::from_bits(self.values[index].load(Ordering::Relaxed))
    }

    fn set(&self, index: usize, v: f32) {
        self.values[index].store(v.to_bits(), Ordering::Relaxed);
    }

    fn read<const N: usize>(&self) -> [f32; N] {
        std::array::from_fn(|i| self.get(i))
    }

    /// Sets a parameter from text; returns its index and the value set.
    fn set_text(&self, specs: &[ParamSpec], id: &str, text: &str) -> Result<(usize, f32), String> {
        let i = param_index(specs, id)?;
        let v = specs[i].parse(text)?;
        self.set(i, v);
        Ok((i, v))
    }

    /// Every parameter that differs from its default, as (id, text).
    fn changed(&self, specs: &[ParamSpec]) -> Vec<(String, String)> {
        specs
            .iter()
            .enumerate()
            .filter(|(i, p)| self.get(*i) != p.default)
            .map(|(i, p)| (p.id.to_string(), p.format(self.get(i))))
            .collect()
    }
}

/// One insert slot, from the control side.
pub struct SlotControls {
    kind: AtomicU32,
    bypass: AtomicBool,
    params: ParamBank,
    /// Most gain reduction since the last look, in dB (compressor).
    reduction: AtomicU32,
}

impl Default for SlotControls {
    fn default() -> Self {
        Self {
            kind: AtomicU32::new(0),
            bypass: AtomicBool::new(false),
            params: ParamBank::new(&[]),
            reduction: AtomicU32::new(0),
        }
    }
}

impl SlotControls {
    pub fn kind(&self) -> Option<FxKind> {
        FxKind::from_code(self.kind.load(Ordering::Relaxed))
    }

    /// Puts an effect in the slot (or empties it) with default settings and
    /// bypass off. The audio side fades the old effect out and the new one in.
    pub fn set_kind(&self, kind: Option<FxKind>) {
        self.params.reset(kind.map_or(&[][..], FxKind::params));
        self.bypass.store(false, Ordering::Relaxed);
        self.kind.store(kind.map_or(0, FxKind::code), Ordering::Relaxed);
    }

    pub fn is_bypassed(&self) -> bool {
        self.bypass.load(Ordering::Relaxed)
    }

    pub fn set_bypass(&self, on: bool) {
        self.bypass.store(on, Ordering::Relaxed);
    }

    pub fn get(&self, index: usize) -> f32 {
        self.params.get(index)
    }

    /// Sets parameter `index` of the effect in the slot (clamped to its
    /// range); returns the value set, or None for an empty slot or a wrong
    /// index.
    pub fn set(&self, index: usize, v: f32) -> Option<f32> {
        let spec = self.kind()?.params().get(index)?;
        let v = spec.sanitize(v);
        self.params.set(index, v);
        Some(v)
    }

    /// Sets a parameter of the effect in the slot from text.
    pub fn set_text(&self, id: &str, text: &str) -> Result<f32, String> {
        let kind = self.kind().ok_or("the slot is empty")?;
        self.params.set_text(kind.params(), id, text).map(|(_, v)| v)
    }

    /// The parameters that differ from the defaults, as (id, text).
    pub fn changed(&self) -> Vec<(String, String)> {
        self.kind().map_or_else(Vec::new, |k| self.params.changed(k.params()))
    }

    /// The most gain reduction (dB, positive) since the last call, and
    /// resets it. Only a compressor reports any.
    pub fn take_reduction(&self) -> f32 {
        f32::from_bits(self.reduction.swap(0, Ordering::Relaxed))
    }

    fn note_reduction(&self, db: f32) {
        if db.is_finite() && db > 0.0 {
            self.reduction.fetch_max(db.to_bits(), Ordering::Relaxed);
        }
    }
}

/// The insert slots of one track or the master.
#[derive(Default)]
pub struct FxChainControls {
    slots: [SlotControls; FX_SLOTS],
}

impl FxChainControls {
    /// Slot `n`, counted from 0.
    pub fn slot(&self, n: usize) -> Option<&SlotControls> {
        self.slots.get(n)
    }

    pub fn slots(&self) -> &[SlotControls] {
        &self.slots
    }

    /// The first empty slot, counted from 0.
    pub fn first_free(&self) -> Option<usize> {
        self.slots.iter().position(|s| s.kind().is_none())
    }
}

/// The shared reverb's settings. Its return level, pan and mute are a
/// channel strip of their own, kept in the mixer.
pub struct ReverbControls {
    params: ParamBank,
}

impl Default for ReverbControls {
    fn default() -> Self {
        Self {
            params: ParamBank::new(REVERB_PARAMS),
        }
    }
}

impl ReverbControls {
    pub fn get(&self, index: usize) -> f32 {
        self.params.get(index)
    }

    /// Sets parameter `index` (clamped to its range); None for a wrong index.
    pub fn set(&self, index: usize, v: f32) -> Option<f32> {
        let v = REVERB_PARAMS.get(index)?.sanitize(v);
        self.params.set(index, v);
        Some(v)
    }

    pub fn set_text(&self, id: &str, text: &str) -> Result<f32, String> {
        self.params.set_text(REVERB_PARAMS, id, text).map(|(_, v)| v)
    }

    pub fn changed(&self) -> Vec<(String, String)> {
        self.params.changed(REVERB_PARAMS)
    }
}

// ---------------------------------------------------------------- audio side

/// A stereo biquad (RBJ cookbook), transposed direct form II in f64 so low
/// frequencies stay accurate.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z: [[f64; 2]; 2],
}

impl Biquad {
    fn set(&mut self, b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) {
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    fn omega(fs: f64, f: f64) -> (f64, f64) {
        let w = 2.0 * std::f64::consts::PI * (f / fs).clamp(1e-5, 0.49);
        (w.cos(), w.sin())
    }

    fn highpass(&mut self, fs: f64, f: f64, q: f64) {
        let (c, s) = Self::omega(fs, f);
        let alpha = s / (2.0 * q);
        self.set((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha);
    }

    fn lowpass(&mut self, fs: f64, f: f64, q: f64) {
        let (c, s) = Self::omega(fs, f);
        let alpha = s / (2.0 * q);
        self.set((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha);
    }

    fn peak(&mut self, fs: f64, f: f64, db: f64, q: f64) {
        let a = 10f64.powf(db / 40.0);
        let (c, s) = Self::omega(fs, f);
        let alpha = s / (2.0 * q);
        self.set(1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a);
    }

    fn shelf(&mut self, fs: f64, f: f64, db: f64, high: bool) {
        let a = 10f64.powf(db / 40.0);
        let (c, s) = Self::omega(fs, f);
        let alpha = s / 2.0 * std::f64::consts::SQRT_2; // shelf slope 1
        let sq = 2.0 * a.sqrt() * alpha;
        if high {
            self.set(
                a * ((a + 1.0) + (a - 1.0) * c + sq),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
                a * ((a + 1.0) + (a - 1.0) * c - sq),
                (a + 1.0) - (a - 1.0) * c + sq,
                2.0 * ((a - 1.0) - (a + 1.0) * c),
                (a + 1.0) - (a - 1.0) * c - sq,
            );
        } else {
            self.set(
                a * ((a + 1.0) - (a - 1.0) * c + sq),
                2.0 * a * ((a - 1.0) - (a + 1.0) * c),
                a * ((a + 1.0) - (a - 1.0) * c - sq),
                (a + 1.0) + (a - 1.0) * c + sq,
                -2.0 * ((a - 1.0) + (a + 1.0) * c),
                (a + 1.0) + (a - 1.0) * c - sq,
            );
        }
    }

    #[inline]
    fn tick(&mut self, ch: usize, x: f64) -> f64 {
        let z = &mut self.z[ch];
        let y = self.b0 * x + z[0];
        z[0] = self.b1 * x - self.a1 * y + z[1];
        z[1] = self.b2 * x - self.a2 * y;
        y
    }

    fn clear(&mut self) {
        self.z = [[0.0; 2]; 2];
    }

    /// Zeroes state too small to hear, so it never turns denormal.
    fn flush(&mut self) {
        for z in self.z.iter_mut().flatten() {
            if z.abs() < 1e-30 {
                *z = 0.0;
            }
        }
    }
}

/// Parameter changes glide over about this long.
const SMOOTH_SECONDS: f32 = 0.03;
/// Filter coefficients are updated this often while a parameter glides.
const SUB_BLOCK: usize = 32;

/// The EQ's eight settings out of a slot's parameters.
fn eq_part(p: &Params) -> [f32; 8] {
    std::array::from_fn(|i| p[i])
}

/// The four-band EQ.
#[derive(Default)]
struct Eq {
    cur: [f32; 8],
    settled: bool,
    bands: [Biquad; 4],
}

impl Eq {
    fn reset(&mut self, fs: f64, target: &Params) {
        self.cur = eq_part(target);
        self.settled = true;
        for b in &mut self.bands {
            b.clear();
        }
        self.update(fs);
    }

    fn update(&mut self, fs: f64) {
        let p = self.cur.map(f64::from);
        self.bands[0].highpass(fs, p[0], std::f64::consts::FRAC_1_SQRT_2);
        self.bands[1].shelf(fs, p[1], p[2], false);
        self.bands[2].peak(fs, p[3], p[4], p[5]);
        self.bands[3].shelf(fs, p[6], p[7], true);
    }

    fn process(&mut self, fs: f64, target: &Params, l: &mut [f32], r: &mut [f32]) {
        let target = &eq_part(target);
        if self.cur != *target {
            self.settled = false;
        }
        let a = 1.0 - (-(SUB_BLOCK as f32) / (SMOOTH_SECONDS * fs as f32)).exp();
        for (cl, cr) in l.chunks_mut(SUB_BLOCK).zip(r.chunks_mut(SUB_BLOCK)) {
            if !self.settled {
                let mut done = true;
                for (i, (c, t)) in self.cur.iter_mut().zip(target).enumerate() {
                    // frequencies glide in octaves, everything else linearly
                    let freq = matches!(i, 0 | 1 | 3 | 6);
                    let close = if freq { (*t / *c - 1.0).abs() < 1e-3 } else { (*t - *c).abs() < 1e-3 };
                    if close {
                        *c = *t;
                    } else {
                        done = false;
                        *c = if freq { *c * (*t / *c).powf(a) } else { *c + (*t - *c) * a };
                    }
                }
                self.update(fs);
                self.settled = done;
            }
            for (x, y) in cl.iter_mut().zip(cr.iter_mut()) {
                let (mut a, mut b) = (*x as f64, *y as f64);
                for band in &mut self.bands {
                    a = band.tick(0, a);
                    b = band.tick(1, b);
                }
                *x = a as f32;
                *y = b as f32;
            }
        }
        for b in &mut self.bands {
            b.flush();
        }
    }
}

/// Smooths a per-block value across the block.
fn ramp(from: f32, to: f32, n: usize) -> impl Iterator<Item = f32> {
    let step = (to - from) / n.max(1) as f32;
    (1..=n).map(move |i| from + step * i as f32)
}

fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A stereo-linked compressor with a soft knee. The detector follows the
/// louder side, attack and release smooth the gain reduction in dB.
#[derive(Default)]
struct Compressor {
    /// Current gain reduction in dB (positive).
    reduction: f32,
    makeup: f32,
    mix: f32,
}

impl Compressor {
    fn reset(&mut self, p: &Params) {
        self.reduction = 0.0;
        self.makeup = db_to_lin(p[5]);
        self.mix = p[6];
    }

    /// Gain reduction asked for at `level_db`.
    fn curve(level_db: f32, threshold: f32, ratio: f32, knee: f32) -> f32 {
        let over = level_db - threshold;
        let slope = 1.0 - 1.0 / ratio;
        if knee > 0.0 && over.abs() <= knee / 2.0 {
            slope * (over + knee / 2.0).powi(2) / (2.0 * knee)
        } else if over > 0.0 {
            slope * over
        } else {
            0.0
        }
    }

    /// Returns the most gain reduction in the block, in dB.
    fn process(&mut self, fs: f64, p: &Params, l: &mut [f32], r: &mut [f32]) -> f32 {
        let fs = fs as f32;
        let (threshold, ratio, knee) = (p[0], p[1].max(1.0), p[4]);
        let attack = 1.0 - (-1.0 / (p[2].max(0.05) * 0.001 * fs)).exp();
        let release = 1.0 - (-1.0 / (p[3].max(1.0) * 0.001 * fs)).exp();
        let n = l.len().min(r.len());
        let makeup = db_to_lin(p[5]);
        let mut most = 0.0f32;
        for ((x, y), (g, m)) in l.iter_mut().zip(r.iter_mut()).zip(ramp(self.makeup, makeup, n).zip(ramp(self.mix, p[6], n))) {
            let peak = x.abs().max(y.abs());
            let level = if peak > 1e-9 { 20.0 * peak.log10() } else { -180.0 };
            let want = Self::curve(level, threshold, ratio, knee);
            let coeff = if want > self.reduction { attack } else { release };
            self.reduction += (want - self.reduction) * coeff;
            if self.reduction < 1e-6 {
                self.reduction = 0.0;
            }
            most = most.max(self.reduction);
            let gain = db_to_lin(-self.reduction) * g;
            // parallel: the compressed signal blended with the original
            let k = 1.0 - m + m * gain;
            *x *= k;
            *y *= k;
        }
        self.makeup = makeup;
        self.mix = p[6];
        most
    }
}

/// A stereo delay with filtered feedback. In ping-pong the input goes into
/// the left line and each echo crosses to the other side. The delay time
/// glides when it changes (from a knob or the tempo), so it never clicks.
struct Delay {
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    pos: usize,
    /// Delay in samples, gliding toward the target.
    time: f32,
    mix: f32,
    tone: [f32; 2],
    lowcut: [Biquad; 1],
    lowcut_hz: f32,
}

impl Delay {
    fn new() -> Self {
        // sized for 2 s at 48 kHz; at higher rates the longest echo is shorter
        let len = (MAX_DELAY_S * 48_000.0) as usize + 4;
        Self {
            buf_l: vec![0.0; len],
            buf_r: vec![0.0; len],
            pos: 0,
            time: 0.0,
            mix: 0.0,
            tone: [0.0; 2],
            lowcut: [Biquad::default()],
            lowcut_hz: 0.0,
        }
    }

    fn target_samples(p: &Params, fs: f64, tempo: f64) -> f32 {
        let sync = (p[0] as usize).min(SYNC_BEATS.len() - 1);
        let seconds = if sync == 0 || tempo <= 0.0 {
            p[1] as f64 * 0.001
        } else {
            SYNC_BEATS[sync] * 60.0 / tempo
        };
        (seconds * fs) as f32
    }

    fn reset(&mut self, fs: f64, tempo: f64, p: &Params) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.pos = 0;
        self.time = Self::target_samples(p, fs, tempo);
        self.mix = p[3];
        self.tone = [0.0; 2];
        self.lowcut[0].clear();
        self.lowcut_hz = 0.0;
    }

    fn process(&mut self, fs: f64, tempo: f64, p: &Params, l: &mut [f32], r: &mut [f32]) {
        let len = self.buf_l.len();
        let target = Self::target_samples(p, fs, tempo).clamp(1.0, (len - 3) as f32);
        let glide = 1.0 - (-1.0 / (0.05 * fs as f32)).exp();
        let feedback = p[2].clamp(0.0, 0.95);
        let pingpong = p[4] >= 0.5;
        let tone = 1.0 - (-2.0 * std::f32::consts::PI * p[5] / fs as f32).exp();
        if p[6] != self.lowcut_hz {
            self.lowcut_hz = p[6];
            self.lowcut[0].highpass(fs, p[6] as f64, std::f64::consts::FRAC_1_SQRT_2);
        }
        let n = l.len().min(r.len());
        for ((x, y), m) in l.iter_mut().zip(r.iter_mut()).zip(ramp(self.mix, p[3], n)) {
            self.time += (target - self.time) * glide;
            let d = self.time;
            let di = d as usize;
            let frac = d - di as f32;
            let at = |buf: &[f32]| {
                let a = buf[(self.pos + len - di) % len];
                let b = buf[(self.pos + len - di - 1) % len];
                a + (b - a) * frac
            };
            let (el, er) = (at(&self.buf_l), at(&self.buf_r));
            // darken and thin out what goes round again
            self.tone[0] += (el - self.tone[0]) * tone;
            self.tone[1] += (er - self.tone[1]) * tone;
            let fl = self.lowcut[0].tick(0, self.tone[0] as f64) as f32 * feedback;
            let fr = self.lowcut[0].tick(1, self.tone[1] as f64) as f32 * feedback;
            let (wl, wr) = if pingpong {
                (0.5 * (*x + *y) + fr, fl)
            } else {
                (*x + fl, *y + fr)
            };
            self.buf_l[self.pos] = wl;
            self.buf_r[self.pos] = wr;
            self.pos = (self.pos + 1) % len;
            *x += el * m;
            *y += er * m;
        }
        self.mix = p[3];
        for t in &mut self.tone {
            if t.abs() < 1e-20 {
                *t = 0.0;
            }
        }
        self.lowcut[0].flush();
    }
}

struct SlotDsp {
    /// The effect running now (it may be fading out while another waits).
    kind: Option<FxKind>,
    /// How much of the effect is heard: 0 dry .. 1 fully on.
    mix: f32,
    /// The settings used last block. An effect fading out after its slot
    /// changed keeps these: the slot's settings belong to the next effect.
    last: Params,
    eq: Eq,
    comp: Compressor,
    delay: Delay,
    drive: drive::Drive,
    crush: drive::Crush,
    /// The chorus or the flanger (one runs at a time).
    mod_delay: modulation::ModDelay,
    phaser: modulation::Phaser,
    filter: motion::AutoFilter,
    tremolo: motion::Tremolo,
    tape: motion::Tape,
}

/// One track's or the master's insert slots, on the audio thread. Every
/// slot keeps the state of each kind of effect, so changing the effect in a
/// slot never allocates.
pub struct FxChain {
    slots: [SlotDsp; FX_SLOTS],
    dry_l: Vec<f32>,
    dry_r: Vec<f32>,
}

impl crate::Processor for FxChain {
    /// Forgets every slot's filter and delay state; each effect starts fresh,
    /// from silence, on the next block.
    fn reset(&mut self) {
        for slot in &mut self.slots {
            slot.kind = None;
            slot.mix = 0.0;
        }
    }
}

impl FxChain {
    pub fn new(max_frames: usize) -> Self {
        Self {
            slots: std::array::from_fn(|_| SlotDsp {
                kind: None,
                mix: 0.0,
                last: [0.0; MAX_FX_PARAMS],
                eq: Eq::default(),
                comp: Compressor::default(),
                delay: Delay::new(),
                drive: drive::Drive::new(),
                crush: drive::Crush::new(),
                mod_delay: modulation::ModDelay::new(),
                phaser: modulation::Phaser::new(),
                filter: motion::AutoFilter::new(),
                tremolo: motion::Tremolo::new(),
                tape: motion::Tape::new(),
            }),
            dry_l: vec![0.0; max_frames],
            dry_r: vec![0.0; max_frames],
        }
    }

    /// Runs the slots over the block with the song stopped: `tempo` (BPM)
    /// times synced effects, which run on by themselves.
    pub fn process(&mut self, controls: &FxChainControls, fs: f64, tempo: f64, l: &mut [f32], r: &mut [f32]) {
        self.process_at(controls, &FxClock::free(fs, tempo), l, r);
    }

    /// Runs the slots in order over the block, in place. Switching an effect
    /// on, off or to another kind crossfades across the block, so it never
    /// clicks. The clock times a synced delay and lines synced LFOs up with
    /// the bar.
    pub fn process_at(&mut self, controls: &FxChainControls, clock: &FxClock, l: &mut [f32], r: &mut [f32]) {
        let (fs, tempo) = (clock.fs, clock.tempo);
        let n = l.len().min(r.len()).min(self.dry_l.len());
        let (l, r) = (&mut l[..n], &mut r[..n]);
        for (dsp, ctl) in self.slots.iter_mut().zip(&controls.slots) {
            let wanted = ctl.kind();
            if dsp.kind != wanted && dsp.mix == 0.0 {
                dsp.kind = wanted;
                let p = ctl.params.read();
                dsp.last = p;
                match wanted {
                    Some(FxKind::Eq) => dsp.eq.reset(fs, &p),
                    Some(FxKind::Compressor) => dsp.comp.reset(&p),
                    Some(FxKind::Delay) => dsp.delay.reset(fs, tempo, &p),
                    Some(FxKind::Drive) => dsp.drive.reset(&p),
                    Some(FxKind::Crush) => dsp.crush.reset(&p),
                    Some(FxKind::Chorus) => dsp.mod_delay.reset_chorus(fs, &p),
                    Some(FxKind::Flanger) => dsp.mod_delay.reset_flanger(fs, &p),
                    Some(FxKind::Phaser) => dsp.phaser.reset(&p),
                    Some(FxKind::AutoFilter) => dsp.filter.reset(&p),
                    Some(FxKind::Tremolo) => dsp.tremolo.reset(),
                    Some(FxKind::Tape) => dsp.tape.reset(&p),
                    None => {}
                }
            }
            let Some(kind) = dsp.kind else { continue };
            let current = dsp.kind == wanted;
            let on = current && !ctl.is_bypassed();
            let target = if on { 1.0 } else { 0.0 };
            if dsp.mix == 0.0 && target == 0.0 {
                continue;
            }
            let fading = dsp.mix != target;
            if fading {
                self.dry_l[..n].copy_from_slice(l);
                self.dry_r[..n].copy_from_slice(r);
            }
            if current {
                dsp.last = ctl.params.read();
            }
            let p = dsp.last;
            match kind {
                FxKind::Eq => dsp.eq.process(fs, &p, l, r),
                FxKind::Compressor => {
                    let most = dsp.comp.process(fs, &p, l, r);
                    if current {
                        ctl.note_reduction(most);
                    }
                }
                FxKind::Delay => dsp.delay.process(fs, tempo, &p, l, r),
                FxKind::Drive => dsp.drive.process(fs, &p, l, r),
                FxKind::Crush => dsp.crush.process(fs, &p, l, r),
                FxKind::Chorus => dsp.mod_delay.process_chorus(clock, &p, l, r),
                FxKind::Flanger => dsp.mod_delay.process_flanger(clock, &p, l, r),
                FxKind::Phaser => dsp.phaser.process(clock, &p, l, r),
                FxKind::AutoFilter => dsp.filter.process(clock, &p, l, r),
                FxKind::Tremolo => dsp.tremolo.process(clock, &p, l, r),
                FxKind::Tape => dsp.tape.process(clock, &p, l, r),
            }
            if fading {
                let step = (target - dsp.mix) / n.max(1) as f32;
                let mut m = dsp.mix;
                for i in 0..n {
                    m += step;
                    l[i] = self.dry_l[i] + (l[i] - self.dry_l[i]) * m;
                    r[i] = self.dry_r[i] + (r[i] - self.dry_r[i]) * m;
                }
                dsp.mix = target;
            }
        }
    }
}

/// Highest sample rate the reverb's delay lines are sized for.
const MAX_RATE: f64 = 192_000.0;
/// Delay line lengths at 48 kHz, mutually prime.
const LINE_LENGTHS: [usize; 8] = [1153, 1327, 1559, 1787, 2029, 2297, 2539, 2803];
const DIFFUSER_LENGTHS: [usize; 4] = [142, 107, 379, 277];
const DIFFUSION: f32 = 0.6;
const MAX_PREDELAY_S: f64 = 0.25;

struct Line {
    buf: Vec<f32>,
    len: usize,
    pos: usize,
}

impl Line {
    fn new(max: usize) -> Self {
        Self {
            buf: vec![0.0; max],
            len: max,
            pos: 0,
        }
    }

    #[inline]
    fn read(&self) -> f32 {
        self.buf[self.pos]
    }

    #[inline]
    fn write_advance(&mut self, v: f32) {
        self.buf[self.pos] = v;
        self.pos += 1;
        if self.pos >= self.len {
            self.pos = 0;
        }
    }
}

/// A feedback delay network reverb: low cut and pre-delay, four allpass
/// diffusers, then eight damped delay lines mixed through a Householder
/// matrix. Decay sets the time to fall 60 dB; damping darkens the tail.
pub struct Reverb {
    rate: f64,
    lowcut: Biquad,
    lowcut_hz: f32,
    pre: Vec<f32>,
    pre_pos: usize,
    pre_delay: f32,
    diffusers: [Line; 4],
    lines: [Line; 8],
    lp: [f32; 8],
    gains: [f32; 8],
    damp_coeff: f32,
    width: f32,
    params: [f32; 5],
}

impl Reverb {
    pub fn new() -> Self {
        let scale = MAX_RATE / 48_000.0;
        let max = |n: usize| (n as f64 * scale).ceil() as usize + 2;
        Self {
            rate: 0.0,
            lowcut: Biquad::default(),
            lowcut_hz: 0.0,
            pre: vec![0.0; (MAX_PREDELAY_S * MAX_RATE) as usize + 4],
            pre_pos: 0,
            pre_delay: 0.0,
            diffusers: DIFFUSER_LENGTHS.map(|n| Line::new(max(n))),
            lines: LINE_LENGTHS.map(|n| Line::new(max(n))),
            lp: [0.0; 8],
            gains: [0.0; 8],
            damp_coeff: 1.0,
            width: 1.0,
            params: [f32::NAN; 5],
        }
    }

    fn configure(&mut self, fs: f64, p: [f32; 5]) {
        if fs != self.rate {
            self.rate = fs;
            let scale = (fs / 48_000.0).clamp(0.1, MAX_RATE / 48_000.0);
            for (d, n) in self.diffusers.iter_mut().zip(DIFFUSER_LENGTHS) {
                d.len = ((n as f64 * scale) as usize).clamp(1, d.buf.len());
                d.pos = 0;
                d.buf.fill(0.0);
            }
            for (l, n) in self.lines.iter_mut().zip(LINE_LENGTHS) {
                l.len = ((n as f64 * scale) as usize).clamp(1, l.buf.len());
                l.pos = 0;
                l.buf.fill(0.0);
            }
            self.lp = [0.0; 8];
            self.pre.fill(0.0);
            self.lowcut.clear();
            self.pre_delay = p[1] * 0.001 * fs as f32;
            self.params = [f32::NAN; 5];
        }
        if p == self.params {
            return;
        }
        self.params = p;
        let fsf = fs as f32;
        for (g, l) in self.gains.iter_mut().zip(&self.lines) {
            *g = 10f32.powf(-3.0 * l.len as f32 / (p[0].max(0.05) * fsf));
        }
        self.damp_coeff = 1.0 - (-2.0 * std::f32::consts::PI * p[2] / fsf).exp();
        if p[3] != self.lowcut_hz {
            self.lowcut_hz = p[3];
            self.lowcut.highpass(fs, p[3] as f64, std::f64::consts::FRAC_1_SQRT_2);
        }
    }

    /// Reads the stereo send sum and writes the wet signal.
    pub fn process(
        &mut self,
        controls: &ReverbControls,
        fs: f64,
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        self.configure(fs, controls.params.read());
        let n = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        let pre_target = (self.params[1] * 0.001 * fs as f32).min((self.pre.len() - 3) as f32);
        // pre-delay glides rather than jumps, so turning it never clicks
        let pre_step = 1.0 - (-1.0 / (SMOOTH_SECONDS * fs as f32)).exp();
        let width_target = self.params[4];
        let width_step = (width_target - self.width) / n.max(1) as f32;
        let plen = self.pre.len();
        for i in 0..n {
            let x = 0.5 * (in_l[i] + in_r[i]);
            let x = self.lowcut.tick(0, x as f64) as f32;

            self.pre[self.pre_pos] = x;
            self.pre_delay += (pre_target - self.pre_delay) * pre_step;
            let d = self.pre_delay;
            let di = d as usize;
            let frac = d - di as f32;
            let a = self.pre[(self.pre_pos + plen - di) % plen];
            let b = self.pre[(self.pre_pos + plen - di - 1) % plen];
            let mut x = a + (b - a) * frac;
            self.pre_pos = (self.pre_pos + 1) % plen;

            for ap in &mut self.diffusers {
                let delayed = ap.read();
                let y = delayed - DIFFUSION * x;
                ap.write_advance(x + DIFFUSION * y);
                x = y;
            }

            let o: [f32; 8] = std::array::from_fn(|k| self.lines[k].read());
            let mix = o.iter().sum::<f32>() * (2.0 / 8.0);
            for (k, &ok) in o.iter().enumerate() {
                let fb = (ok - mix) * self.gains[k];
                let s = &mut self.lp[k];
                *s += (fb - *s) * self.damp_coeff;
                if s.abs() < 1e-20 {
                    *s = 0.0;
                }
                let sign = if k % 2 == 0 { 1.0 } else { -1.0 };
                self.lines[k].write_advance(*s + x * sign * 0.5);
            }

            let wl = 0.5 * (o[0] + o[2] - o[4] - o[6]);
            let wr = 0.5 * (o[1] + o[3] - o[5] - o[7]);
            self.width += width_step;
            let mid = 0.5 * (wl + wr);
            let side = 0.5 * (wl - wr) * self.width;
            out_l[i] = mid + side;
            out_r[i] = mid - side;
        }
        self.width = width_target;
        self.lowcut.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn sine(freq: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / FS).sin() as f32 * 0.5)
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// Gain in dB of a sine through the chain, measured after it settles.
    fn gain_db(controls: &FxChainControls, freq: f64) -> f32 {
        let mut chain = FxChain::new(256);
        let input = sine(freq, 48_000);
        let (mut l, mut r) = (input.clone(), input.clone());
        for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            chain.process(controls, FS, 120.0, cl, cr);
        }
        20.0 * (rms(&l[24_000..]) / rms(&input[24_000..])).log10()
    }

    fn eq_with(settings: &[(&str, &str)]) -> FxChainControls {
        let c = FxChainControls::default();
        let s = c.slot(0).unwrap();
        s.set_kind(Some(FxKind::Eq));
        for (id, v) in settings {
            s.set_text(id, v).unwrap();
        }
        c
    }

    #[test]
    fn flat_eq_leaves_the_sound_alone() {
        let c = eq_with(&[]);
        for f in [100.0, 1000.0, 10_000.0] {
            assert!(gain_db(&c, f).abs() < 0.05, "{f} Hz: {}", gain_db(&c, f));
        }
    }

    #[test]
    fn eq_bands_do_what_they_say() {
        let c = eq_with(&[("low_gain", "12"), ("low_freq", "150")]);
        assert!((gain_db(&c, 40.0) - 12.0).abs() < 1.0, "{}", gain_db(&c, 40.0));
        assert!(gain_db(&c, 5000.0).abs() < 0.5);

        let c = eq_with(&[("mid_gain", "-6"), ("mid_freq", "2000")]);
        assert!((gain_db(&c, 2000.0) + 6.0).abs() < 0.3, "{}", gain_db(&c, 2000.0));

        let c = eq_with(&[("high_gain", "6"), ("high_freq", "3000")]);
        assert!((gain_db(&c, 15_000.0) - 6.0).abs() < 0.7, "{}", gain_db(&c, 15_000.0));

        let c = eq_with(&[("lowcut", "300")]);
        assert!(gain_db(&c, 50.0) < -25.0, "{}", gain_db(&c, 50.0));
        assert!(gain_db(&c, 3000.0).abs() < 0.3);
    }

    #[test]
    fn rejects_unknown_effects_and_parameters() {
        assert!(FxKind::from_id("wobbler").is_err());
        assert_eq!(FxKind::from_id("distortion"), Ok(FxKind::Drive));
        assert_eq!(FxKind::from_id("AutoFilter"), Ok(FxKind::AutoFilter));
        assert_eq!(FxKind::from_id("compressor"), Ok(FxKind::Compressor));
        assert_eq!(FxKind::from_id("delay"), Ok(FxKind::Delay));
        assert_eq!(FxKind::from_id("EQ"), Ok(FxKind::Eq));
        let c = eq_with(&[]);
        let s = c.slot(0).unwrap();
        assert!(s.set_text("colour", "1").is_err());
        assert!(s.set_text("low_gain", "loud").is_err());
        assert_eq!(s.set_text("low_gain", "40").unwrap(), 18.0);
        assert!(c.slot(1).unwrap().set_text("low_gain", "1").is_err());
        assert_eq!(c.first_free(), Some(1));
        assert_eq!(s.changed(), vec![("low_gain".to_string(), "18".to_string())]);
    }

    /// Largest jump between neighbouring samples.
    fn max_step(x: &[f32]) -> f32 {
        x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn switching_and_turning_knobs_never_clicks() {
        let c = eq_with(&[("mid_gain", "18"), ("mid_freq", "200"), ("mid_q", "2")]);
        let s = c.slot(0).unwrap();
        let mut chain = FxChain::new(64);
        let input = sine(200.0, 48_000);
        let (mut l, mut r) = (input.clone(), input.clone());
        for (k, (cl, cr)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
            match k {
                100 => s.set_bypass(true),
                200 => s.set_bypass(false),
                300 => s.set_text("mid_gain", "-18").map(|_| ()).unwrap(),
                400 => s.set_kind(None),
                500 => s.set_kind(Some(FxKind::Eq)),
                _ => {}
            }
            chain.process(&c, FS, 120.0, cl, cr);
        }
        // a 200 Hz sine at +18 dB moves at most ~0.1 per sample; a click
        // would jump by far more
        let worst = max_step(&l);
        assert!(worst < 0.15, "jump of {worst}");
        assert!(l.iter().all(|v| v.is_finite()));
        // after removing it and putting a fresh one in, the sound is dry again
        assert!((rms(&l[40_000..]) - rms(&input[40_000..])).abs() < 0.01);
    }

    fn slot_with(kind: FxKind, settings: &[(&str, &str)]) -> FxChainControls {
        let c = FxChainControls::default();
        let s = c.slot(0).unwrap();
        s.set_kind(Some(kind));
        for (id, v) in settings {
            s.set_text(id, v).unwrap();
        }
        c
    }

    fn run_chain(c: &FxChainControls, tempo: f64, input: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut chain = FxChain::new(256);
        let (mut l, mut r) = (input.to_vec(), input.to_vec());
        for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            chain.process(c, FS, tempo, cl, cr);
        }
        (l, r)
    }

    #[test]
    fn compressor_turns_down_what_goes_over() {
        // a sine peaking at -6 dBFS, 12 dB over a -18 dB threshold at 4:1:
        // 9 dB of reduction
        let hard = [("threshold", "-18"), ("ratio", "4"), ("knee", "0"), ("attack", "1"), ("release", "500")];
        let c = slot_with(FxKind::Compressor, &hard);
        let input = sine(200.0, 48_000);
        let (l, _) = run_chain(&c, 120.0, &input);
        let db = 20.0 * (rms(&l[24_000..]) / rms(&input[24_000..])).log10();
        assert!((db + 9.0).abs() < 1.0, "{db} dB");
        let reduction = c.slot(0).unwrap().take_reduction();
        assert!((reduction - 9.0).abs() < 1.0, "meter {reduction}");
        assert_eq!(c.slot(0).unwrap().take_reduction(), 0.0);

        // makeup brings it back up; full parallel mix leaves it alone
        let c = slot_with(FxKind::Compressor, &[hard.as_slice(), &[("makeup", "9")]].concat());
        let (l, _) = run_chain(&c, 120.0, &input);
        assert!((20.0 * (rms(&l[24_000..]) / rms(&input[24_000..])).log10()).abs() < 1.0);
        let c = slot_with(FxKind::Compressor, &[hard.as_slice(), &[("mix", "0")]].concat());
        let (l, _) = run_chain(&c, 120.0, &input);
        assert!(l[24_000..].iter().zip(&input[24_000..]).all(|(a, b)| (a - b).abs() < 1e-5));

        // below the threshold nothing changes
        let quiet: Vec<f32> = input.iter().map(|x| x * 0.05).collect();
        let c = slot_with(FxKind::Compressor, &hard);
        let (l, _) = run_chain(&c, 120.0, &quiet);
        assert!(l.iter().zip(&quiet).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    /// Where the biggest echoes land, as sample positions after the impulse.
    fn echoes(x: &[f32], count: usize) -> Vec<usize> {
        let mut found: Vec<usize> = Vec::new();
        let mut idx: Vec<usize> = (1..x.len()).collect();
        idx.sort_by(|a, b| x[*b].abs().total_cmp(&x[*a].abs()));
        for i in idx {
            if found.iter().all(|f| f.abs_diff(i) > 100) {
                found.push(i);
            }
            if found.len() == count {
                break;
            }
        }
        found.sort();
        found
    }

    #[test]
    fn delay_follows_the_tempo_and_bounces() {
        let mut input = vec![0.0f32; 48_000 * 2];
        input[0] = 1.0;
        // a quarter note at 120 BPM is half a second
        let c = slot_with(FxKind::Delay, &[("sync", "1/4"), ("feedback", "0.5"), ("mix", "1"), ("tone", "18000"), ("lowcut", "20")]);
        let (l, r) = run_chain(&c, 120.0, &input);
        // ping-pong: first echo left, the next right, then left again
        let el = echoes(&l, 2);
        let er = echoes(&r, 1);
        assert!(el[0].abs_diff(24_000) < 4 && el[1].abs_diff(72_000) < 4, "{el:?}");
        assert!(er[0].abs_diff(48_000) < 4, "{er:?}");
        assert!(r[24_000].abs() < 1e-3);
        // each echo is quieter
        assert!(r[er[0]].abs() < l[el[0]].abs() && l[el[1]].abs() < r[er[0]].abs());

        // dotted eighth at 100 BPM, and free time in ms, without ping-pong
        let c = slot_with(FxKind::Delay, &[("sync", "1/8."), ("mix", "1"), ("feedback", "0")]);
        let (l, r) = run_chain(&c, 100.0, &input);
        assert!(echoes(&l, 1)[0].abs_diff(21_600) < 4);
        assert!(r[1000..].iter().all(|v| v.abs() < 1e-3), "only the left gets the first echo");
        let c = slot_with(FxKind::Delay, &[("sync", "free"), ("time", "100"), ("mix", "1"), ("pingpong", "off")]);
        let (l, r) = run_chain(&c, 120.0, &input);
        assert!(echoes(&l, 1)[0].abs_diff(4800) < 4 && echoes(&r, 1)[0].abs_diff(4800) < 4);
    }

    #[test]
    fn delay_and_compressor_change_without_clicks() {
        for kind in [FxKind::Delay, FxKind::Compressor] {
            let c = slot_with(kind, &[]);
            let s = c.slot(0).unwrap();
            let mut chain = FxChain::new(64);
            let input = sine(200.0, 48_000);
            let (mut l, mut r) = (input.clone(), input.clone());
            for (k, (cl, cr)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
                let tempo = if k < 300 { 120.0 } else { 90.0 };
                match (kind, k) {
                    (FxKind::Delay, 100) => s.set_text("time", "50").map(|_| ()).unwrap(),
                    (FxKind::Delay, 101) => s.set_text("sync", "free").map(|_| ()).unwrap(),
                    (FxKind::Compressor, 100) => s.set_text("makeup", "12").map(|_| ()).unwrap(),
                    (_, 200) => s.set_bypass(true),
                    (_, 250) => s.set_bypass(false),
                    (_, 500) => s.set_kind(None),
                    _ => {}
                }
                chain.process(&c, FS, tempo, cl, cr);
            }
            let worst = max_step(&l).max(max_step(&r));
            assert!(worst < 0.2, "{kind:?}: jump of {worst}");
            assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        }
    }

    #[test]
    fn delay_tail_goes_fully_silent() {
        let mut input = vec![0.0f32; 48_000 * 60];
        input[0] = 1.0;
        let c = slot_with(FxKind::Delay, &[("feedback", "0.9"), ("sync", "1/16")]);
        let (l, r) = run_chain(&c, 120.0, &input);
        let tail = 48_000 * 59;
        assert!(l[tail..].iter().chain(&r[tail..]).all(|v| *v == 0.0 || v.is_normal()));
    }

    fn reverb_impulse(decay: &str, seconds: f64) -> (Vec<f32>, Vec<f32>) {
        let controls = ReverbControls::default();
        controls.set_text("decay", decay).unwrap();
        controls.set_text("lowcut", "20").unwrap();
        let mut rev = Reverb::new();
        let frames = (seconds * FS) as usize;
        let mut input = vec![0.0f32; frames];
        input[0] = 1.0;
        let (mut out_l, mut out_r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        for start in (0..frames).step_by(512) {
            let end = (start + 512).min(frames);
            let (il, ol, or) = (&input[start..end], &mut out_l[start..end], &mut out_r[start..end]);
            rev.process(&controls, FS, il, il, ol, or);
        }
        (out_l, out_r)
    }

    #[test]
    fn reverb_tail_falls_60_db_in_the_decay_time() {
        let (l, r) = reverb_impulse("1", 2.0);
        let win = |t: f64| rms(&l[(t * FS) as usize..((t + 0.05) * FS) as usize]);
        let early = win(0.1);
        let at_decay = win(1.1);
        let drop = 20.0 * (at_decay / early).log10();
        assert!((-70.0..-50.0).contains(&drop), "fell {drop} dB in 1 s");
        // stereo: the two sides are different
        assert!(l.iter().zip(&r).any(|(a, b)| (a - b).abs() > 1e-4));
        assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 1.0));
    }

    #[test]
    fn reverb_goes_fully_silent_instead_of_denormal() {
        let (l, r) = reverb_impulse("0.5", 30.0);
        let tail = &l[(29.0 * FS) as usize..];
        assert!(tail.iter().chain(&r[(29.0 * FS) as usize..]).all(|v| *v == 0.0 || v.is_normal()));
        assert!(tail.iter().all(|v| v.abs() < 1e-12));
    }

    #[test]
    fn set_by_index_clamps_and_needs_an_effect() {
        let slot = SlotControls::default();
        assert_eq!(slot.set(0, 1.0), None);
        slot.set_kind(Some(FxKind::Compressor));
        assert_eq!(slot.set(1, 50.0), Some(20.0)); // ratio tops out at 20:1
        assert_eq!(slot.get(1), 20.0);
        assert_eq!(slot.set(99, 1.0), None);
        let rev = ReverbControls::default();
        assert_eq!(rev.set(0, 4.5), Some(4.5));
        assert_eq!(rev.set(0, -1.0), Some(0.3));
        assert_eq!(rev.set(REVERB_PARAMS.len(), 1.0), None);
    }
}
