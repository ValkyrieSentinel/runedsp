//! The low-frequency oscillator the moving effects share, and the clock it
//! keeps time with.

use crate::graph::BlockInfo;

/// LFO speeds in step with the song; `free` uses the rate in Hz. A bar is
/// four beats.
pub const LFO_SYNC: &[&str] = &["free", "1/16", "1/8", "1/4", "1/2", "1 bar", "2 bars", "4 bars"];
/// Each `LFO_SYNC` choice in beats (quarter notes); 0 for free.
const LFO_SYNC_BEATS: [f64; 8] = [0.0, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];

/// LFO wave shapes. Every one starts its cycle at the top, so a synced
/// tremolo is loudest and a synced filter most open on the beat.
pub const LFO_SHAPES: &[&str] = &["sine", "triangle", "saw up", "saw down", "square", "random"];

/// What the effects know about time for one block.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FxClock {
    pub fs: f64,
    /// Beats per minute.
    pub tempo: f64,
    /// Where the song is, in beats, while it plays. Synced LFOs line up with
    /// it; while stopped they run on by themselves.
    pub beat: Option<f64>,
}

impl FxClock {
    #[cfg(test)]
    pub fn free(fs: f64, tempo: f64) -> Self {
        Self { fs, tempo, beat: None }
    }
}

impl From<&BlockInfo> for FxClock {
    fn from(info: &BlockInfo) -> Self {
        Self {
            fs: info.sample_rate,
            tempo: info.tempo,
            beat: info.playing.then_some(info.song_pos_beats),
        }
    }
}

/// The value of `shape` at `phase` (0..1), from 0 to 1. `held` is the
/// current random step.
fn shape_at(shape: usize, phase: f64, held: f32) -> f32 {
    let p = phase as f32;
    match shape {
        0 => 0.5 + 0.5 * (2.0 * std::f32::consts::PI * p).cos(),
        1 => 1.0 - (2.0 * p).min(2.0 - 2.0 * p),
        2 => p,
        3 => 1.0 - p,
        4 => {
            if p < 0.5 {
                1.0
            } else {
                0.0
            }
        }
        _ => held,
    }
}

/// A free-running or song-locked LFO. The phase is kept in f64 so it never
/// drifts over a long song.
pub(crate) struct Lfo {
    phase: f64,
    /// Phase advance per sample, this block.
    step: f64,
    held: f32,
    rng: u32,
}

impl Lfo {
    pub fn new(seed: u32) -> Self {
        Self {
            phase: 0.0,
            step: 0.0,
            held: 0.5,
            rng: seed | 1,
        }
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
    }

    /// Sets up the block: the speed from `sync` (an `LFO_SYNC` index) and
    /// `rate_hz`, and, while the song plays and the LFO is synced, the phase
    /// from the song position, so it always lines up with the bar.
    pub fn start_block(&mut self, clock: &FxClock, sync: f32, rate_hz: f32) {
        let sync = (sync.max(0.0) as usize).min(LFO_SYNC_BEATS.len() - 1);
        let beats = LFO_SYNC_BEATS[sync];
        if sync == 0 || clock.tempo <= 0.0 {
            self.step = rate_hz.max(0.0) as f64 / clock.fs;
        } else {
            self.step = clock.tempo / 60.0 / beats / clock.fs;
            if let Some(b) = clock.beat {
                let p = (b / beats).rem_euclid(1.0);
                if p < self.phase && self.phase - p < 0.5 {
                    // the song jumped back a little (a loop, a seek): treat
                    // it like a new cycle so the random shape moves on
                    self.next_random();
                }
                self.phase = p;
            }
        }
    }

    fn next_random(&mut self) {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        self.held = (x >> 8) as f32 / (1u32 << 24) as f32;
    }

    /// The value now (0..1) for `shape`, `offset` cycles ahead.
    #[inline]
    pub fn peek(&self, shape: f32, offset: f64) -> f32 {
        shape_at(shape.max(0.0) as usize, (self.phase + offset).rem_euclid(1.0), self.held)
    }

    /// Moves on one sample.
    #[inline]
    pub fn advance(&mut self) {
        self.phase += self.step;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
            self.next_random();
        }
    }

    /// The value now for `shape` and `offset` cycles ahead (for the other
    /// stereo side), then moves on one sample.
    #[inline]
    pub fn tick(&mut self, shape: f32, offset: f64) -> (f32, f32) {
        let v = (self.peek(shape, 0.0), self.peek(shape, offset));
        self.advance();
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_start_at_the_top_and_stay_in_range() {
        for shape in 0..LFO_SHAPES.len() - 1 {
            if shape == 2 {
                assert_eq!(shape_at(shape, 0.0, 0.0), 0.0, "saw up rises from the bottom");
            } else {
                assert!((shape_at(shape, 0.0, 0.0) - 1.0).abs() < 1e-6, "shape {shape}");
            }
            for i in 0..100 {
                let v = shape_at(shape, i as f64 / 100.0, 0.0);
                assert!((0.0..=1.0).contains(&v), "shape {shape} at {i}: {v}");
            }
        }
        assert!((shape_at(1, 0.5, 0.0)).abs() < 1e-6, "triangle bottoms out half way");
    }

    #[test]
    fn synced_lfo_locks_to_the_song() {
        let mut lfo = Lfo::new(1);
        // a quarter-note LFO at 120 BPM: beat 2.25 is a quarter through a cycle
        let clock = FxClock { fs: 48_000.0, tempo: 120.0, beat: Some(2.25) };
        lfo.start_block(&clock, 3.0, 0.0);
        let (v, _) = lfo.tick(0.0, 0.0);
        assert!((v - 0.5).abs() < 1e-3, "{v}");
        // 1 bar at 120 BPM is 2 s: 96 000 samples per cycle
        lfo.start_block(&FxClock { beat: None, ..clock }, 5.0, 0.0);
        assert!((lfo.step - 1.0 / 96_000.0).abs() < 1e-12);
        // free: rate in Hz
        lfo.start_block(&clock, 0.0, 2.0);
        assert!((lfo.step - 2.0 / 48_000.0).abs() < 1e-12);
    }

    #[test]
    fn random_steps_change_each_cycle() {
        let mut lfo = Lfo::new(7);
        lfo.start_block(&FxClock::free(1000.0, 120.0), 0.0, 100.0);
        let mut seen = Vec::new();
        for _ in 0..100 {
            seen.push(lfo.tick(5.0, 0.0).0);
        }
        let mut distinct = seen.clone();
        distinct.dedup();
        assert!((9..=11).contains(&distinct.len()), "{} steps", distinct.len());
    }
}
