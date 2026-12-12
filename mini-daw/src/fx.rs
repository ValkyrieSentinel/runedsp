//! Effects: insert slots on every track and on the master, and one shared
//! reverb that the tracks feed through their sends.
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

use crate::synth_params::{ParamSpec, float};

/// Insert slots per track and on the master.
pub const FX_SLOTS: usize = 4;
/// Most parameters any effect has.
pub const MAX_FX_PARAMS: usize = 8;

/// The kinds of insert effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxKind {
    /// Low cut, low shelf, mid bell and high shelf.
    Eq,
}

impl FxKind {
    pub const ALL: &'static [FxKind] = &[FxKind::Eq];

    pub fn id(self) -> &'static str {
        match self {
            FxKind::Eq => "eq",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            FxKind::Eq => "EQ",
        }
    }

    pub fn params(self) -> &'static [ParamSpec] {
        match self {
            FxKind::Eq => EQ_PARAMS,
        }
    }

    /// By id, case-insensitive.
    pub fn from_id(id: &str) -> Result<FxKind, String> {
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
        match self {
            FxKind::Eq => 1,
        }
    }

    fn from_code(code: u32) -> Option<FxKind> {
        match code {
            1 => Some(FxKind::Eq),
            _ => None,
        }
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
}

impl Default for SlotControls {
    fn default() -> Self {
        Self {
            kind: AtomicU32::new(0),
            bypass: AtomicBool::new(false),
            params: ParamBank::new(&[]),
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

    /// Sets a parameter of the effect in the slot from text.
    pub fn set_text(&self, id: &str, text: &str) -> Result<f32, String> {
        let kind = self.kind().ok_or("the slot is empty")?;
        self.params.set_text(kind.params(), id, text).map(|(_, v)| v)
    }

    /// The parameters that differ from the defaults, as (id, text).
    pub fn changed(&self) -> Vec<(String, String)> {
        self.kind().map_or_else(Vec::new, |k| self.params.changed(k.params()))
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

/// The four-band EQ.
#[derive(Clone, Copy, Default)]
struct Eq {
    cur: [f32; 8],
    settled: bool,
    bands: [Biquad; 4],
}

impl Eq {
    fn reset(&mut self, fs: f64, target: &[f32; 8]) {
        self.cur = *target;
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

    fn process(&mut self, fs: f64, target: &[f32; 8], l: &mut [f32], r: &mut [f32]) {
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

#[derive(Clone, Copy, Default)]
struct SlotDsp {
    /// The effect running now (it may be fading out while another waits).
    kind: Option<FxKind>,
    /// How much of the effect is heard: 0 dry .. 1 fully on.
    mix: f32,
    eq: Eq,
}

/// One track's or the master's insert slots, on the audio thread.
pub(crate) struct FxChain {
    slots: [SlotDsp; FX_SLOTS],
    dry_l: Vec<f32>,
    dry_r: Vec<f32>,
}

impl FxChain {
    pub fn new(max_frames: usize) -> Self {
        Self {
            slots: [SlotDsp::default(); FX_SLOTS],
            dry_l: vec![0.0; max_frames],
            dry_r: vec![0.0; max_frames],
        }
    }

    /// Runs the slots in order over the block, in place. Switching an effect
    /// on, off or to another kind crossfades across the block, so it never
    /// clicks.
    pub fn process(&mut self, controls: &FxChainControls, fs: f64, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len()).min(self.dry_l.len());
        let (l, r) = (&mut l[..n], &mut r[..n]);
        for (dsp, ctl) in self.slots.iter_mut().zip(&controls.slots) {
            let wanted = ctl.kind();
            if dsp.kind != wanted && dsp.mix == 0.0 {
                dsp.kind = wanted;
                if let Some(FxKind::Eq) = wanted {
                    dsp.eq.reset(fs, &ctl.params.read());
                }
            }
            let Some(kind) = dsp.kind else { continue };
            let on = dsp.kind == wanted && !ctl.is_bypassed();
            let target = if on { 1.0 } else { 0.0 };
            if dsp.mix == 0.0 && target == 0.0 {
                continue;
            }
            let fading = dsp.mix != target;
            if fading {
                self.dry_l[..n].copy_from_slice(l);
                self.dry_r[..n].copy_from_slice(r);
            }
            // an effect fading out after its slot changed keeps its own
            // settings: the slot's now belong to the next effect
            let current = dsp.kind == wanted;
            match kind {
                FxKind::Eq => {
                    let p = if current { ctl.params.read() } else { dsp.eq.cur };
                    dsp.eq.process(fs, &p, l, r)
                }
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
pub(crate) struct Reverb {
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
            chain.process(controls, FS, cl, cr);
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
        assert!(FxKind::from_id("chorus").is_err());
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
            chain.process(&c, FS, cl, cr);
        }
        // a 200 Hz sine at +18 dB moves at most ~0.1 per sample; a click
        // would jump by far more
        let worst = max_step(&l);
        assert!(worst < 0.15, "jump of {worst}");
        assert!(l.iter().all(|v| v.is_finite()));
        // after removing it and putting a fresh one in, the sound is dry again
        assert!((rms(&l[40_000..]) - rms(&input[40_000..])).abs() < 0.01);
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
}
