//! The master's look-ahead true-peak limiter.
//!
//! It looks 1.5 ms ahead: the audio is delayed that long while a true-peak
//! detector (4x interpolation, see `truepeak`) watches what is coming. When a
//! peak would pass the ceiling, the gain glides down over the look-ahead so
//! it is exactly low enough when the peak arrives, holds there, and comes
//! back up over the release. No sample or interpolated peak passes the
//! ceiling, and the gain never jumps, so a hot mix gets quieter instead of
//! distorted.
//!
//! How the gain is made, per sample: the gain the detected peak needs, with
//! an exponential release (`env`); then the lowest `env` over the look-ahead
//! window (`hold`); then the average of `hold` over the look-ahead (a box
//! filter), which turns the step into a smooth ramp that ends at the peak.
//!
//! Everything is sized for 192 kHz up front; `process` never allocates.

use super::truepeak::TruePeak;

/// Look-ahead, in seconds.
pub const LOOKAHEAD_SECONDS: f64 = 0.0015;
/// Release back to unity gain (time constant), in seconds.
pub const RELEASE_SECONDS: f64 = 0.08;
/// The default ceiling: what streaming services ask for.
pub const DEFAULT_CEILING_DB: f32 = -1.0;
/// The ceiling can be set between these.
pub const MIN_CEILING_DB: f32 = -12.0;
pub const MAX_CEILING_DB: f32 = 0.0;

/// Ring sizes, a power of two above the longest look-ahead (192 kHz).
const CAP: usize = 512;
const MASK: usize = CAP - 1;

/// Samples of look-ahead at `sample_rate`.
pub fn lookahead_frames(sample_rate: f64) -> usize {
    ((LOOKAHEAD_SECONDS * sample_rate).round() as usize).clamp(1, CAP - TruePeak::LATENCY - 8)
}

/// How many samples the limiter delays the audio at `sample_rate`.
pub fn latency_frames(sample_rate: f64) -> usize {
    lookahead_frames(sample_rate) + TruePeak::LATENCY
}

/// A stereo-linked look-ahead true-peak limiter.
#[derive(Debug, Clone)]
pub struct Limiter {
    rate: f64,
    window: usize,
    delay: usize,
    ceiling: f32,
    release: f32,
    tp_l: TruePeak,
    tp_r: TruePeak,
    /// Delay lines for the audio.
    dl: Box<[f32; CAP]>,
    dr: Box<[f32; CAP]>,
    pos: usize,
    env: f32,
    /// Sliding minimum of `env`: (sample number, value), increasing values.
    minq: Box<[(u64, f32); CAP]>,
    q_head: usize,
    q_len: usize,
    /// The last `window` hold values and their sum (box filter).
    boxbuf: Box<[f32; CAP]>,
    box_sum: f64,
    n: u64,
    /// Lowest gain since the meter last looked.
    min_gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

impl Limiter {
    pub fn new() -> Self {
        let mut l = Self {
            rate: 0.0,
            window: 1,
            delay: 1,
            ceiling: db_gain(DEFAULT_CEILING_DB),
            release: 0.0,
            tp_l: TruePeak::new(),
            tp_r: TruePeak::new(),
            dl: Box::new([0.0; CAP]),
            dr: Box::new([0.0; CAP]),
            pos: 0,
            env: 1.0,
            minq: Box::new([(0, 1.0); CAP]),
            q_head: 0,
            q_len: 0,
            boxbuf: Box::new([1.0; CAP]),
            box_sum: 0.0,
            n: 0,
            min_gain: 1.0,
        };
        l.prepare(48_000.0);
        l
    }

    /// Sets the sample rate and starts from silence. Called by `process`
    /// when the rate changes; does not allocate.
    pub fn prepare(&mut self, sample_rate: f64) {
        self.rate = sample_rate;
        self.window = lookahead_frames(sample_rate);
        self.delay = latency_frames(sample_rate);
        self.release = 1.0 - (-1.0 / (RELEASE_SECONDS * sample_rate) as f32).exp();
        self.reset();
    }

    pub fn reset(&mut self) {
        self.tp_l.reset();
        self.tp_r.reset();
        self.dl.fill(0.0);
        self.dr.fill(0.0);
        self.pos = 0;
        self.env = 1.0;
        self.q_head = 0;
        self.q_len = 0;
        self.boxbuf.fill(1.0);
        self.box_sum = self.window as f64;
        self.n = 0;
        self.min_gain = 1.0;
    }

    /// Sets the ceiling in dBTP, clamped to `MIN_CEILING_DB..=MAX_CEILING_DB`.
    pub fn set_ceiling_db(&mut self, db: f32) {
        let db = if db.is_finite() {
            db.clamp(MIN_CEILING_DB, MAX_CEILING_DB)
        } else {
            DEFAULT_CEILING_DB
        };
        self.ceiling = db_gain(db);
    }

    pub fn ceiling_db(&self) -> f32 {
        20.0 * self.ceiling.log10()
    }

    /// The delay the limiter adds, in samples.
    pub fn latency(&self) -> usize {
        self.delay
    }

    /// The deepest gain reduction since the last call, in dB (0 or less).
    pub fn take_gain_reduction_db(&mut self) -> f32 {
        let g = std::mem::replace(&mut self.min_gain, 1.0);
        20.0 * g.max(1e-6).log10()
    }

    /// Limits a stereo block in place.
    pub fn process(&mut self, sample_rate: f64, l: &mut [f32], r: &mut [f32]) {
        if sample_rate != self.rate {
            self.prepare(sample_rate);
        }
        let ceiling = self.ceiling;
        let w = self.window;
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let (xa, xb) = (finite(*a), finite(*b));

            // what is coming: the true peak of the newest samples
            let peak = self.tp_l.push(xa).max(self.tp_r.push(xb));
            let need = if peak > ceiling { ceiling / peak } else { 1.0 };
            self.env = need.min(self.env + (1.0 - self.env) * self.release);

            // the lowest env over the last w + 2 samples (a sliding minimum)
            let n = self.n;
            while self.q_len > 0 && self.minq[(self.q_head + self.q_len - 1) & MASK].1 >= self.env {
                self.q_len -= 1;
            }
            self.minq[(self.q_head + self.q_len) & MASK] = (n, self.env);
            self.q_len += 1;
            while self.minq[self.q_head].0 + (w as u64 + 2) <= n {
                self.q_head = (self.q_head + 1) & MASK;
                self.q_len -= 1;
            }
            let hold = self.minq[self.q_head].1;

            // averaged over w samples: a ramp that reaches `hold` in time
            let slot = (n as usize) & MASK;
            let old_slot = (n as usize).wrapping_sub(w) & MASK;
            self.box_sum += hold as f64 - self.boxbuf[old_slot] as f64;
            self.boxbuf[slot] = hold;
            let gain = ((self.box_sum / w as f64) as f32).clamp(0.0, 1.0);
            self.min_gain = self.min_gain.min(gain);

            // the audio, `delay` samples late
            self.dl[self.pos] = xa;
            self.dr[self.pos] = xb;
            let read = (self.pos + CAP - self.delay) & MASK;
            self.pos = (self.pos + 1) & MASK;
            // the clamp is a last guard; the gain already keeps the peaks
            // under the ceiling
            *a = (self.dl[read] * gain).clamp(-ceiling, ceiling);
            *b = (self.dr[read] * gain).clamp(-ceiling, ceiling);
            self.n += 1;
            // keep the running sum from drifting over hours
            if self.n.is_multiple_of(1 << 20) {
                self.box_sum = (0..w)
                    .map(|k| self.boxbuf[(self.n as usize).wrapping_sub(1 + k) & MASK] as f64)
                    .sum();
            }
        }
    }
}

fn db_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[inline]
fn finite(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::super::truepeak;
    use super::*;
    use std::f64::consts::PI;

    const SR: f64 = 48_000.0;

    fn run(lim: &mut Limiter, l: &mut [f32], r: &mut [f32]) {
        for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            lim.process(SR, a, b);
        }
    }

    fn db(x: f32) -> f32 {
        20.0 * x.log10()
    }

    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed | 1;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as f32 / u32::MAX as f32 * 2.0 - 1.0
            })
            .collect()
    }

    #[test]
    fn quiet_audio_passes_unchanged_but_delayed() {
        let x: Vec<f32> = (0..4_800)
            .map(|i| 0.5 * (2.0 * PI * 440.0 * i as f64 / SR).sin() as f32)
            .collect();
        let (mut l, mut r) = (x.clone(), x.clone());
        let mut lim = Limiter::new();
        run(&mut lim, &mut l, &mut r);
        let d = latency_frames(SR);
        assert_eq!(d, 72 + TruePeak::LATENCY);
        for i in d..x.len() {
            assert!((l[i] - x[i - d]).abs() < 1e-6);
        }
        assert_eq!(lim.take_gain_reduction_db(), 0.0);
    }

    #[test]
    fn hot_audio_never_passes_the_ceiling_even_between_samples() {
        for (name, gain, x) in [
            (
                "sine fs/4",
                4.0,
                (0..48_000)
                    .map(|i| (PI / 2.0 * i as f64 + PI / 4.0).sin() as f32)
                    .collect::<Vec<_>>(),
            ),
            ("noise", 3.0, noise(48_000, 7)),
            (
                "bursts",
                8.0,
                (0..48_000)
                    .map(
                        |i| if (i / 2_400) % 2 == 0 { 0.05 } else { 1.0 } * (i as f32 * 0.31).sin(),
                    )
                    .collect(),
            ),
        ] {
            // with silence after, so the limiter's delayed output comes out
            let mut l: Vec<f32> = x
                .iter()
                .map(|s| s * gain)
                .chain(std::iter::repeat_n(0.0, 4_800))
                .collect();
            let mut r = l.clone();
            let mut lim = Limiter::new();
            run(&mut lim, &mut l, &mut r);
            let tp = db(truepeak::measure(&l));
            assert!(tp <= DEFAULT_CEILING_DB + 0.05, "{name}: {tp:.3} dBTP");
            assert!(lim.take_gain_reduction_db() < -3.0, "{name}");
        }
    }

    #[test]
    fn the_gain_moves_smoothly_with_no_steps() {
        // a sudden loud sine after silence: the limiter must not click
        let mut l: Vec<f32> = (0..9_600)
            .map(|i| {
                if i < 4_800 {
                    0.0
                } else {
                    3.0 * (2.0 * PI * 100.0 * i as f64 / SR).sin() as f32
                }
            })
            .collect();
        let x = l.clone();
        let mut r = l.clone();
        let mut lim = Limiter::new();
        run(&mut lim, &mut l, &mut r);
        let d = latency_frames(SR);
        // the gain the limiter applied, where the input is not near zero
        let mut prev: Option<f32> = None;
        for i in 4_800 + d..9_600 {
            let input = x[i - d];
            if input.abs() > 0.5 {
                let g = l[i] / input;
                if let Some(p) = prev {
                    assert!((g - p).abs() < 0.02, "gain jumped from {p} to {g} at {i}");
                }
                prev = Some(g);
            } else {
                prev = None;
            }
        }
    }

    #[test]
    fn the_ceiling_can_be_set_and_is_clamped() {
        let mut lim = Limiter::new();
        lim.set_ceiling_db(-0.3);
        assert!((lim.ceiling_db() + 0.3).abs() < 1e-4);
        lim.set_ceiling_db(3.0);
        assert!(lim.ceiling_db().abs() < 1e-4);
        lim.set_ceiling_db(f32::NAN);
        assert!((lim.ceiling_db() - DEFAULT_CEILING_DB).abs() < 1e-4);
    }

    #[test]
    fn nan_and_inf_do_not_stick() {
        let mut l = vec![0.5f32; 1_000];
        l[100] = f32::NAN;
        l[200] = f32::INFINITY;
        let mut r = l.clone();
        let mut lim = Limiter::new();
        run(&mut lim, &mut l, &mut r);
        assert!(l.iter().all(|x| x.is_finite()));
        assert!((l[900] - 0.5).abs() < 1e-3);
    }
}
