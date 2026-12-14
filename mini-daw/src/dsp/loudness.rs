//! An EBU R128 loudness meter (ITU-R BS.1770-4, EBU Tech 3341 and 3342).
//!
//! Loudness is measured in LUFS: the signal is K-weighted (a high shelf
//! near 1.7 kHz and a high-pass near 38 Hz, roughly how loud we hear each
//! frequency), squared, and averaged:
//!
//! - momentary: over the last 400 ms
//! - short-term: over the last 3 s
//! - integrated: over the whole programme, gated so silence and quiet
//!   passages do not pull it down (absolute gate -70 LUFS, relative gate
//!   10 LU under the ungated level)
//! - loudness range (LRA, in LU): how far the short-term loudness moves,
//!   10th to 95th percentile of the gated short-term values
//! - true peak, in dBTP (see `truepeak`)
//!
//! Streaming services play songs at about -14 LUFS integrated, broadcast at
//! -23 (EBU) or -24 (ATSC); all ask for peaks under -1 dBTP.
//!
//! The integrated level and LRA keep histograms (0.1 LU steps), not every
//! block, so the meter runs for hours on the audio thread with no
//! allocation after `new`. The gating is then exact to within 0.1 LU.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::truepeak::TruePeak;

/// The lowest loudness the histograms hold, also the absolute gate.
const ABS_GATE: f64 = -70.0;
const HIST_TOP: f64 = 30.0;
const BIN: f64 = 0.1;
const BINS: usize = ((HIST_TOP - ABS_GATE) / BIN) as usize;
/// 100 ms steps: momentary is 4 of them, short-term 30.
const STEPS_MOMENTARY: usize = 4;
const STEPS_SHORT: usize = 30;

/// A biquad, run in f64 (the weighting filters sit very low relative to the
/// sample rate, where f32 loses precision).
#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    #[inline]
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// The two K-weighting stages for any sample rate (the analogue prototype
/// of BS.1770, as libebur128 derives it; at 48 kHz it matches the
/// coefficients printed in the standard).
fn k_weighting(sr: f64) -> [Biquad; 2] {
    use std::f64::consts::PI;
    // stage 1: high shelf, +4 dB above ~1.7 kHz
    let f0 = 1681.974450955533;
    let g = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = (PI * f0 / sr).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad {
        b0: (vh + vb * k / q + k * k) / a0,
        b1: 2.0 * (k * k - vh) / a0,
        b2: (vh - vb * k / q + k * k) / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
        ..Biquad::default()
    };
    // stage 2: high-pass at ~38 Hz
    let f0 = 38.13547087602444;
    let q = 0.5003270373238773;
    let k = (PI * f0 / sr).tan();
    let a0 = 1.0 + k / q + k * k;
    let hp = Biquad {
        b0: 1.0,
        b1: -2.0,
        b2: 1.0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
        ..Biquad::default()
    };
    [shelf, hp]
}

/// Mean square (summed over channels) to LUFS.
#[inline]
fn to_lufs(power: f64) -> f64 {
    if power > 0.0 {
        -0.691 + 10.0 * power.log10()
    } else {
        f64::NEG_INFINITY
    }
}

#[cfg(test)]
fn to_power(lufs: f64) -> f64 {
    10f64.powf((lufs + 0.691) / 10.0)
}

/// Blocks of loudness, counted in 0.1 LU bins with their summed power, for
/// gating without keeping every block.
#[derive(Debug, Clone)]
struct Histogram {
    count: Box<[u64; BINS]>,
    power: Box<[f64; BINS]>,
    total: u64,
}

impl Histogram {
    fn new() -> Self {
        Self {
            count: Box::new([0; BINS]),
            power: Box::new([0.0; BINS]),
            total: 0,
        }
    }

    fn clear(&mut self) {
        self.count.fill(0);
        self.power.fill(0.0);
        self.total = 0;
    }

    fn bin(lufs: f64) -> Option<usize> {
        if lufs.is_nan() || lufs < ABS_GATE {
            return None;
        }
        Some((((lufs - ABS_GATE) / BIN) as usize).min(BINS - 1))
    }

    fn add(&mut self, power: f64) {
        if let Some(b) = Self::bin(to_lufs(power)) {
            self.count[b] += 1;
            self.power[b] += power;
            self.total += 1;
        }
    }

    /// The mean power of the blocks at or above `from_bin`.
    fn mean_power_from(&self, from_bin: usize) -> Option<f64> {
        let (mut n, mut p) = (0u64, 0.0);
        for b in from_bin..BINS {
            n += self.count[b];
            p += self.power[b];
        }
        (n > 0).then(|| p / n as f64)
    }

    /// The bin a relative gate `gate_lu` under the absolutely gated mean
    /// starts at.
    fn relative_gate_bin(&self, gate_lu: f64) -> Option<usize> {
        let mean = self.mean_power_from(0)?;
        let gate = to_lufs(mean) + gate_lu;
        Some(Self::bin(gate).unwrap_or(0))
    }

    fn integrated(&self) -> Option<f64> {
        let from = self.relative_gate_bin(-10.0)?;
        self.mean_power_from(from).map(to_lufs)
    }

    /// Loudness range: 10th to 95th percentile above the relative gate.
    fn range(&self) -> Option<f64> {
        let from = self.relative_gate_bin(-20.0)?;
        let n: u64 = self.count[from..].iter().sum();
        if n == 0 {
            return None;
        }
        let at = |pct: f64| {
            let want = ((n - 1) as f64 * pct).round() as u64;
            let mut seen = 0;
            for b in from..BINS {
                seen += self.count[b];
                if seen > want {
                    return ABS_GATE + (b as f64 + 0.5) * BIN;
                }
            }
            HIST_TOP
        };
        Some((at(0.95) - at(0.10)).max(0.0))
    }
}

/// Readings, all in LUFS (or LU, dBTP). `None` until there is enough audio
/// (or all of it was under the gate).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Reading {
    pub momentary: Option<f64>,
    pub short_term: Option<f64>,
    pub integrated: Option<f64>,
    pub range: Option<f64>,
    pub true_peak_db: Option<f64>,
    /// The loudest momentary and short-term values so far.
    pub max_momentary: Option<f64>,
    pub max_short_term: Option<f64>,
}

/// A stereo loudness meter.
#[derive(Debug, Clone)]
pub struct Meter {
    rate: f64,
    filters: [[Biquad; 2]; 2],
    tp: [TruePeak; 2],
    true_peak: f32,
    /// Samples per 100 ms step, and how far into the current step we are.
    step_len: usize,
    step_pos: usize,
    step_power: f64,
    /// The last 30 steps' mean power, newest at `ring_pos - 1`.
    ring: [f64; STEPS_SHORT],
    ring_pos: usize,
    steps: u64,
    blocks: Histogram,
    shorts: Histogram,
    max_momentary: f64,
    max_short: f64,
}

impl Meter {
    pub fn new(sample_rate: f64) -> Self {
        let mut m = Self {
            rate: 0.0,
            filters: [k_weighting(48_000.0); 2],
            tp: [TruePeak::new(), TruePeak::new()],
            true_peak: 0.0,
            step_len: 4_800,
            step_pos: 0,
            step_power: 0.0,
            ring: [0.0; STEPS_SHORT],
            ring_pos: 0,
            steps: 0,
            blocks: Histogram::new(),
            shorts: Histogram::new(),
            max_momentary: f64::NEG_INFINITY,
            max_short: f64::NEG_INFINITY,
        };
        m.prepare(sample_rate);
        m
    }

    /// Sets the sample rate and starts over.
    pub fn prepare(&mut self, sample_rate: f64) {
        self.rate = sample_rate;
        self.filters = [k_weighting(sample_rate); 2];
        self.step_len = ((sample_rate * 0.1).round() as usize).max(1);
        self.reset();
    }

    /// Starts the measurement over (integrated, range and maxima too).
    pub fn reset(&mut self) {
        for f in self.filters.iter_mut().flatten() {
            f.z1 = 0.0;
            f.z2 = 0.0;
        }
        for t in &mut self.tp {
            t.reset();
        }
        self.true_peak = 0.0;
        self.step_pos = 0;
        self.step_power = 0.0;
        self.ring = [0.0; STEPS_SHORT];
        self.ring_pos = 0;
        self.steps = 0;
        self.blocks.clear();
        self.shorts.clear();
        self.max_momentary = f64::NEG_INFINITY;
        self.max_short = f64::NEG_INFINITY;
    }

    pub fn sample_rate(&self) -> f64 {
        self.rate
    }

    /// How many 100 ms steps have been measured; the readings change only
    /// when this does.
    pub fn steps(&self) -> u64 {
        self.steps
    }

    /// Feeds a stereo block.
    pub fn process(&mut self, l: &[f32], r: &[f32]) {
        for (&a, &b) in l.iter().zip(r) {
            let (a, b) = (finite(a), finite(b));
            self.true_peak = self
                .true_peak
                .max(self.tp[0].push(a))
                .max(self.tp[1].push(b));
            let [[sa, ha], [sb, hb]] = &mut self.filters;
            let wa = ha.run(sa.run(a as f64));
            let wb = hb.run(sb.run(b as f64));
            self.step_power += wa * wa + wb * wb;
            self.step_pos += 1;
            if self.step_pos == self.step_len {
                self.end_step();
            }
        }
    }

    fn end_step(&mut self) {
        self.ring[self.ring_pos] = self.step_power / self.step_len as f64;
        self.ring_pos = (self.ring_pos + 1) % STEPS_SHORT;
        self.steps += 1;
        self.step_pos = 0;
        self.step_power = 0.0;
        if let Some(p) = self.mean_of_last(STEPS_MOMENTARY) {
            // a 400 ms gating block, every 100 ms (75% overlap)
            self.blocks.add(p);
            self.max_momentary = self.max_momentary.max(to_lufs(p));
        }
        if let Some(p) = self.mean_of_last(STEPS_SHORT) {
            self.shorts.add(p);
            self.max_short = self.max_short.max(to_lufs(p));
        }
    }

    fn mean_of_last(&self, n: usize) -> Option<f64> {
        if self.steps < n as u64 {
            return None;
        }
        let sum: f64 = (1..=n)
            .map(|k| self.ring[(self.ring_pos + STEPS_SHORT - k) % STEPS_SHORT])
            .sum();
        Some(sum / n as f64)
    }

    pub fn reading(&self) -> Reading {
        // under -100 LUFS reads as nothing (a meter's "-inf")
        let finite = |x: f64| (x > -100.0).then_some(x);
        Reading {
            momentary: self
                .mean_of_last(STEPS_MOMENTARY)
                .map(to_lufs)
                .and_then(finite),
            short_term: self.mean_of_last(STEPS_SHORT).map(to_lufs).and_then(finite),
            integrated: self.blocks.integrated(),
            range: self.shorts.range(),
            true_peak_db: (self.true_peak > 0.0).then(|| 20.0 * (self.true_peak as f64).log10()),
            max_momentary: finite(self.max_momentary),
            max_short_term: finite(self.max_short),
        }
    }
}

#[inline]
fn finite(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

/// Measures a whole stereo signal.
pub fn measure(l: &[f32], r: &[f32], sample_rate: f64) -> Reading {
    let mut m = Meter::new(sample_rate);
    m.process(l, r);
    // let the true-peak interpolator see the last samples
    for _ in 0..64 {
        m.true_peak = m.true_peak.max(m.tp[0].push(0.0)).max(m.tp[1].push(0.0));
    }
    m.reading()
}

/// The meter's readings, shared from the audio thread with the window and
/// the terminal through atomics. NaN means "no reading".
#[derive(Debug)]
pub struct Shared {
    momentary: AtomicU32,
    short_term: AtomicU32,
    integrated: AtomicU32,
    range: AtomicU32,
    true_peak: AtomicU32,
    reset: AtomicBool,
}

impl Default for Shared {
    fn default() -> Self {
        let nan = f32::NAN.to_bits();
        Self {
            momentary: AtomicU32::new(nan),
            short_term: AtomicU32::new(nan),
            integrated: AtomicU32::new(nan),
            range: AtomicU32::new(nan),
            true_peak: AtomicU32::new(nan),
            reset: AtomicBool::new(false),
        }
    }
}

impl Shared {
    /// Called by the audio thread after feeding the meter.
    pub fn publish(&self, r: &Reading) {
        let put = |a: &AtomicU32, v: Option<f64>| {
            a.store((v.unwrap_or(f64::NAN) as f32).to_bits(), Ordering::Relaxed)
        };
        put(&self.momentary, r.momentary);
        put(&self.short_term, r.short_term);
        put(&self.integrated, r.integrated);
        put(&self.range, r.range);
        put(&self.true_peak, r.true_peak_db);
    }

    pub fn reading(&self) -> Reading {
        let get = |a: &AtomicU32| {
            let v = f32::from_bits(a.load(Ordering::Relaxed));
            v.is_finite().then_some(v as f64)
        };
        Reading {
            momentary: get(&self.momentary),
            short_term: get(&self.short_term),
            integrated: get(&self.integrated),
            range: get(&self.range),
            true_peak_db: get(&self.true_peak),
            max_momentary: None,
            max_short_term: None,
        }
    }

    /// Asks the audio thread to start the measurement over.
    pub fn request_reset(&self) {
        self.reset.store(true, Ordering::Relaxed);
    }

    /// True once after `request_reset` (for the audio thread).
    pub fn take_reset(&self) -> bool {
        self.reset.swap(false, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn tone(freq: f64, dbfs: f64, seconds: f64, sr: f64) -> Vec<f32> {
        let a = 10f64.powf(dbfs / 20.0);
        (0..(seconds * sr) as usize)
            .map(|i| (a * (2.0 * PI * freq * i as f64 / sr).sin()) as f32)
            .collect()
    }

    fn near(a: Option<f64>, b: f64, tol: f64) -> bool {
        a.is_some_and(|a| (a - b).abs() <= tol)
    }

    /// EBU Tech 3341, test 1 and 2: a 1 kHz stereo sine at -23 dBFS reads
    /// -23 LUFS (and at -33 dBFS, -33), at any common rate.
    #[test]
    fn a_1khz_sine_at_minus_23_dbfs_reads_minus_23_lufs() {
        for sr in [44_100.0, 48_000.0, 96_000.0] {
            for level in [-23.0, -33.0] {
                let x = tone(1_000.0, level, 20.0, sr);
                let r = measure(&x, &x, sr);
                assert!(
                    near(r.integrated, level, 0.1),
                    "{sr} {level}: {:?}",
                    r.integrated
                );
                assert!(near(r.momentary, level, 0.1));
                assert!(near(r.short_term, level, 0.1));
            }
        }
    }

    /// Tech 3341 test 3 and 4 style: loud, then very quiet, then loud
    /// again. The quiet part is under the relative gate, so integrated
    /// stays at the loud level; silence is under the absolute gate.
    #[test]
    fn gating_leaves_out_quiet_parts_and_silence() {
        let sr = 48_000.0;
        let mut x = tone(1_000.0, -36.0, 10.0, sr);
        x.extend(tone(1_000.0, -72.0, 10.0, sr)); // below the absolute gate
        x.extend(tone(1_000.0, -26.0, 10.0, sr));
        x.extend(vec![0.0; 480_000]);
        let r = measure(&x, &x, sr);
        // -36 sits above the relative gate (10 LU under the ungated mean of
        // about -28.5), so both loud parts count, by mean power
        let expected = to_lufs((to_power(-36.0) + to_power(-26.0)) / 2.0);
        assert!(
            near(r.integrated, expected, 0.15),
            "{:?} vs {expected}",
            r.integrated
        );

        let mut y = tone(1_000.0, -20.0, 10.0, sr);
        y.extend(tone(1_000.0, -40.0, 10.0, sr)); // 20 LU down: gated out
        let r = measure(&y, &y, sr);
        assert!(near(r.integrated, -20.0, 0.15), "{:?}", r.integrated);
    }

    /// Tech 3342: a sine that steps between -20 and -30 dBFS (stereo) has a
    /// loudness range of 10 LU.
    #[test]
    fn loudness_range_of_a_10_lu_step_is_10() {
        let sr = 48_000.0;
        let mut x = tone(1_000.0, -20.0, 20.0, sr);
        x.extend(tone(1_000.0, -30.0, 20.0, sr));
        let r = measure(&x, &x, sr);
        assert!(near(r.range, 10.0, 0.2), "{:?}", r.range);
    }

    #[test]
    fn silence_has_no_reading_and_true_peak_is_reported() {
        let sr = 48_000.0;
        let z = vec![0.0f32; 96_000];
        let r = measure(&z, &z, sr);
        assert_eq!(r.integrated, None);
        assert_eq!(r.true_peak_db, None);

        // fs/4 at 45 degrees: samples at -3 dBFS, true peak 0 dBTP
        let x: Vec<f32> = (0..48_000)
            .map(|i| (PI / 2.0 * i as f64 + PI / 4.0).sin() as f32)
            .collect();
        let r = measure(&x, &x, sr);
        assert!(near(r.true_peak_db, 0.0, 0.2), "{:?}", r.true_peak_db);
    }

    #[test]
    fn low_frequencies_count_less_than_mid_and_highs_more() {
        // the K-weighting: far down at 20 Hz, 0 LU for 1 kHz (the -0.691
        // offset makes up for the filter's +0.69 dB there), and 10 kHz counts
        // about 3.3 dB more than 1 kHz
        let sr = 48_000.0;
        let at = |f: f64| {
            let x = tone(f, -23.0, 5.0, sr);
            measure(&x, &x, sr).integrated.unwrap() + 23.0
        };
        assert!(at(20.0) < -7.0);
        assert!((at(1_000.0)).abs() < 0.1);
        assert!((at(10_000.0) - at(1_000.0) - 3.34).abs() < 0.2);
    }

    #[test]
    fn the_shared_readout_carries_readings_and_resets() {
        let s = Shared::default();
        assert_eq!(s.reading().integrated, None);
        s.publish(&Reading {
            integrated: Some(-14.2),
            true_peak_db: Some(-1.1),
            ..Reading::default()
        });
        assert!(near(s.reading().integrated, -14.2, 1e-4));
        assert!(!s.take_reset());
        s.request_reset();
        assert!(s.take_reset());
        assert!(!s.take_reset());
    }
}
