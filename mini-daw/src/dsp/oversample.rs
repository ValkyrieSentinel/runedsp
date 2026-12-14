//! 2x and 4x oversampling with linear-phase half-band filters.
//!
//! A saturator or distortion makes harmonics above the input; any that land
//! past half the sample rate fold back down as aliasing, inharmonic noise
//! that sounds like digital grit. Running the effect at 2x or 4x the rate
//! leaves room for those harmonics, and the down-sampling filter removes them
//! before they can fold.
//!
//! Each 2x stage is a Kaiser-windowed half-band FIR: every other tap is zero,
//! so up- and down-sampling cost about a quarter of a plain FIR. The first
//! stage is long and steep (flat to about 20 kHz at 44.1/48 kHz, about 70 dB
//! down above); the second stage of 4x only has to clear the images left by
//! the first, so it is short.
//!
//! Use `Oversampler` for a stereo block effect:
//!
//! ```ignore
//! let mut os = Oversampler::new(Factor::X4, max_frames);
//! os.process(l, r, |l, r| for (a, b) in l.iter_mut().zip(r) {
//!     *a = a.tanh();
//!     *b = b.tanh();
//! });
//! ```
//!
//! Nothing allocates after `new`.

use super::kaiser_lowpass;

/// The long first stage, run at twice the base rate.
const STAGE1_TAPS: usize = 63;
const STAGE1_BETA: f64 = 7.0;
/// The short second stage of 4x, run at four times the base rate.
const STAGE2_TAPS: usize = 23;
const STAGE2_BETA: f64 = 7.0;

/// The half-band coefficients that are not zero: those an even distance from
/// the ends (the centre tap is always 0.5 and handled apart).
#[derive(Debug, Clone)]
struct Halfband {
    /// h[0], h[2], h[4], ... h[taps - 1]
    even: Vec<f32>,
    /// Delay of the centre tap, in input samples of the stage.
    center_delay: usize,
}

impl Halfband {
    fn new(taps: usize, beta: f64) -> Self {
        assert!(taps % 4 == 3, "half-band filters here have 4k + 3 taps");
        let h = kaiser_lowpass(taps, 0.25, beta, 1.0);
        let even: Vec<f32> = h.iter().step_by(2).map(|&c| c as f32).collect();
        // The odd taps are zero but for the centre, which is 0.5 for a
        // half-band filter; the even taps then sum to 0.5 too.
        let s: f32 = even.iter().sum();
        let even = even.iter().map(|c| c * 0.5 / s).collect();
        Self {
            even,
            center_delay: (taps - 3) / 4,
        }
    }

    fn len(&self) -> usize {
        self.even.len()
    }
}

/// A history kept twice in a row, so the newest `len` samples are always one
/// slice with no wrap: `window()[j]` is the sample `j` steps back.
#[derive(Debug, Clone)]
struct History {
    buf: Vec<f32>,
    idx: usize,
}

impl History {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; 2 * len],
            idx: 0,
        }
    }

    #[inline]
    fn push(&mut self, x: f32) {
        let len = self.buf.len() / 2;
        self.idx = if self.idx == 0 { len - 1 } else { self.idx - 1 };
        self.buf[self.idx] = x;
        self.buf[self.idx + len] = x;
    }

    #[inline]
    fn window(&self) -> &[f32] {
        let len = self.buf.len() / 2;
        &self.buf[self.idx..self.idx + len]
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// One sample in, two out, at twice the rate.
#[derive(Debug, Clone)]
struct Up2 {
    f: Halfband,
    hist: History,
}

impl Up2 {
    fn new(f: Halfband) -> Self {
        let hist = History::new(f.len());
        Self { f, hist }
    }

    #[inline]
    fn process(&mut self, x: f32) -> (f32, f32) {
        self.hist.push(x);
        let w = self.hist.window();
        // the zero-stuffed input needs a gain of 2; the centre tap (0.5) of
        // the odd phase becomes a plain delay
        (2.0 * dot(&self.f.even, w), w[self.f.center_delay])
    }
}

/// Two samples in, one out, at half the rate.
#[derive(Debug, Clone)]
struct Down2 {
    f: Halfband,
    odd: History,
    even: History,
}

impl Down2 {
    fn new(f: Halfband) -> Self {
        let odd = History::new(f.len());
        let even = History::new(f.len());
        Self { f, odd, even }
    }

    #[inline]
    fn process(&mut self, a: f32, b: f32) -> f32 {
        self.even.push(a);
        self.odd.push(b);
        dot(&self.f.even, self.odd.window()) + 0.5 * self.even.window()[self.f.center_delay]
    }
}

/// How much faster the effect runs than the song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Factor {
    X1,
    X2,
    X4,
}

impl Factor {
    pub fn times(self) -> usize {
        match self {
            Factor::X1 => 1,
            Factor::X2 => 2,
            Factor::X4 => 4,
        }
    }

    /// `1`, `2` or `4`.
    pub fn from_times(n: usize) -> Option<Self> {
        match n {
            1 => Some(Factor::X1),
            2 => Some(Factor::X2),
            4 => Some(Factor::X4),
            _ => None,
        }
    }
}

/// One channel's up- and down-sampling chain.
#[derive(Debug, Clone)]
struct Channel {
    up1: Up2,
    up2: Up2,
    down2: Down2,
    down1: Down2,
}

impl Channel {
    fn new() -> Self {
        let s1 = Halfband::new(STAGE1_TAPS, STAGE1_BETA);
        let s2 = Halfband::new(STAGE2_TAPS, STAGE2_BETA);
        Self {
            up1: Up2::new(s1.clone()),
            up2: Up2::new(s2.clone()),
            down2: Down2::new(s2),
            down1: Down2::new(s1),
        }
    }

    fn up(&mut self, factor: Factor, x: &[f32], out: &mut [f32]) {
        match factor {
            Factor::X1 => out[..x.len()].copy_from_slice(x),
            Factor::X2 => {
                for (i, &s) in x.iter().enumerate() {
                    let (a, b) = self.up1.process(s);
                    out[2 * i] = a;
                    out[2 * i + 1] = b;
                }
            }
            Factor::X4 => {
                for (i, &s) in x.iter().enumerate() {
                    let (a, b) = self.up1.process(s);
                    let (a0, a1) = self.up2.process(a);
                    let (b0, b1) = self.up2.process(b);
                    out[4 * i..4 * i + 4].copy_from_slice(&[a0, a1, b0, b1]);
                }
            }
        }
    }

    fn down(&mut self, factor: Factor, inp: &[f32], x: &mut [f32]) {
        match factor {
            Factor::X1 => x.copy_from_slice(&inp[..x.len()]),
            Factor::X2 => {
                for (i, s) in x.iter_mut().enumerate() {
                    *s = self.down1.process(inp[2 * i], inp[2 * i + 1]);
                }
            }
            Factor::X4 => {
                for (i, s) in x.iter_mut().enumerate() {
                    let q = &inp[4 * i..4 * i + 4];
                    let a = self.down2.process(q[0], q[1]);
                    let b = self.down2.process(q[2], q[3]);
                    *s = self.down1.process(a, b);
                }
            }
        }
    }

    fn reset(&mut self) {
        for h in [
            &mut self.up1.hist,
            &mut self.up2.hist,
            &mut self.down2.odd,
            &mut self.down2.even,
            &mut self.down1.odd,
            &mut self.down1.even,
        ] {
            h.clear();
        }
    }
}

/// Runs a stereo effect at 1x, 2x or 4x the sample rate.
#[derive(Debug, Clone)]
pub struct Oversampler {
    factor: Factor,
    l: Channel,
    r: Channel,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    max_frames: usize,
}

impl Oversampler {
    /// Ready for blocks of up to `max_frames` at any factor.
    pub fn new(factor: Factor, max_frames: usize) -> Self {
        let max_frames = max_frames.max(1);
        Self {
            factor,
            l: Channel::new(),
            r: Channel::new(),
            buf_l: vec![0.0; max_frames * 4],
            buf_r: vec![0.0; max_frames * 4],
            max_frames,
        }
    }

    pub fn factor(&self) -> Factor {
        self.factor
    }

    /// Changes the factor; the filters start from silence, so change it
    /// between notes or with the effect faded out.
    pub fn set_factor(&mut self, factor: Factor) {
        if factor != self.factor {
            self.factor = factor;
            self.reset();
        }
    }

    pub fn reset(&mut self) {
        self.l.reset();
        self.r.reset();
    }

    /// How far the output lags the input, in samples at the base rate.
    pub fn latency(&self) -> f32 {
        latency(self.factor)
    }

    /// Up-samples `l` and `r`, runs `effect` on the faster signal, and
    /// down-samples it back in place. Blocks longer than `max_frames` are
    /// done in pieces.
    pub fn process(
        &mut self,
        l: &mut [f32],
        r: &mut [f32],
        mut effect: impl FnMut(&mut [f32], &mut [f32]),
    ) {
        let n = l.len().min(r.len());
        let k = self.factor.times();
        let mut done = 0;
        while done < n {
            let m = (n - done).min(self.max_frames);
            let (cl, cr) = (&mut l[done..done + m], &mut r[done..done + m]);
            self.l.up(self.factor, cl, &mut self.buf_l);
            self.r.up(self.factor, cr, &mut self.buf_r);
            effect(&mut self.buf_l[..m * k], &mut self.buf_r[..m * k]);
            self.l.down(self.factor, &self.buf_l[..m * k], cl);
            self.r.down(self.factor, &self.buf_r[..m * k], cr);
            done += m;
        }
    }
}

/// How far a round trip at `factor` delays the signal, in base-rate samples.
pub fn latency(factor: Factor) -> f32 {
    let s1 = (STAGE1_TAPS - 1) as f32; // up + down, half each, at 2x
    let s2 = (STAGE2_TAPS - 1) as f32; // up + down at 4x
    match factor {
        Factor::X1 => 0.0,
        Factor::X2 => s1 / 2.0,
        Factor::X4 => s1 / 2.0 + s2 / 4.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn sine(freq: f64, sr: f64, n: usize, amp: f64) -> Vec<f32> {
        (0..n)
            .map(|i| (amp * (2.0 * PI * freq * i as f64 / sr).sin()) as f32)
            .collect()
    }

    /// The level of `freq` in `x` (a single-bin DFT with a Hann window).
    fn level_at(x: &[f32], freq: f64, sr: f64) -> f64 {
        let n = x.len();
        let (mut re, mut im, mut wsum) = (0.0, 0.0, 0.0);
        for (i, &s) in x.iter().enumerate() {
            let w = 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos();
            let ph = 2.0 * PI * freq * i as f64 / sr;
            re += s as f64 * w * ph.cos();
            im -= s as f64 * w * ph.sin();
            wsum += w;
        }
        2.0 * (re * re + im * im).sqrt() / wsum
    }

    #[test]
    fn a_round_trip_keeps_the_audio_band_and_only_delays_it() {
        let sr = 48_000.0;
        for factor in [Factor::X2, Factor::X4] {
            for freq in [100.0, 1_000.0, 10_000.0, 18_000.0] {
                let x = sine(freq, sr, 9_600, 0.5);
                let (mut l, mut r) = (x.clone(), x.clone());
                let mut os = Oversampler::new(factor, 256);
                os.process(&mut l, &mut r, |_, _| {});
                let level = level_at(&l[2_000..], freq, sr);
                let db = 20.0 * (level / 0.5).log10();
                assert!(db.abs() < 0.1, "{factor:?} {freq} Hz: {db:.3} dB");
                assert_eq!(l, r);
            }
        }
        assert_eq!(latency(Factor::X2), 31.0);
        assert_eq!(latency(Factor::X4), 36.5);
    }

    #[test]
    fn the_delay_matches_latency() {
        // an impulse comes out centred `latency` samples later
        let mut os = Oversampler::new(Factor::X2, 64);
        let mut l = vec![0.0f32; 128];
        l[10] = 1.0;
        let mut r = l.clone();
        os.process(&mut l, &mut r, |_, _| {});
        let peak = l
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        assert_eq!(peak, 10 + 31);
    }

    /// Drives a 7 kHz sine hard into tanh at 48 kHz. Its 5th, 7th, ...
    /// harmonics (35, 49 kHz) fold back to 13 and 1 kHz without
    /// oversampling; with it they are filtered away.
    #[test]
    fn oversampling_removes_the_aliasing_of_a_saturator() {
        let sr = 48_000.0;
        let x = sine(7_000.0, sr, 19_200, 0.9);
        let alias = |factor: Factor| {
            let (mut l, mut r) = (x.clone(), x.clone());
            let mut os = Oversampler::new(factor, 512);
            os.process(&mut l, &mut r, |l, r| {
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    *a = (*a * 8.0).tanh();
                    *b = (*b * 8.0).tanh();
                }
            });
            let s = &l[4_000..];
            // 5th harmonic folds to 48 - 35 = 13 kHz, 7th to 49 - 48 = 1 kHz
            let worst = level_at(s, 13_000.0, sr).max(level_at(s, 1_000.0, sr));
            20.0 * worst.log10()
        };
        let plain = alias(Factor::X1);
        let x2 = alias(Factor::X2);
        let x4 = alias(Factor::X4);
        assert!(plain > -25.0, "plain: {plain:.1} dB");
        assert!(x2 < plain - 25.0, "2x: {x2:.1} dB vs {plain:.1}");
        assert!(x4 < -60.0, "4x: {x4:.1} dB");
    }

    #[test]
    fn long_blocks_are_done_in_pieces() {
        let x = sine(440.0, 48_000.0, 1_000, 0.5);
        let (mut a, mut b) = (x.clone(), x.clone());
        Oversampler::new(Factor::X4, 64).process(&mut a, &mut b, |_, _| {});
        let (mut c, mut d) = (x.clone(), x);
        Oversampler::new(Factor::X4, 1_000).process(&mut c, &mut d, |_, _| {});
        assert_eq!(a, c);
    }
}
