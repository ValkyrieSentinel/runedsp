//! Transport (play/stop/locate) and the musical clock.
//!
//! The song position is kept in beats (quarter notes), not samples, so that a
//! tempo change keeps the musical position where it is instead of jumping.
//! The transport lives on the audio thread and is only changed there, from
//! commands sent by the control side.

pub const MIN_TEMPO: f64 = 20.0;
pub const MAX_TEMPO: f64 = 999.0;

#[derive(Debug, Clone)]
pub struct Transport {
    sample_rate: f64,
    tempo_bpm: f64,
    playing: bool,
    position_beats: f64,
    /// Time signature numerator, beats per bar (denominator fixed at 4 for now).
    beats_per_bar: u16,
}

impl Transport {
    pub fn new(sample_rate: f64, tempo_bpm: f64) -> Self {
        Self {
            sample_rate,
            tempo_bpm: tempo_bpm.clamp(MIN_TEMPO, MAX_TEMPO),
            playing: false,
            position_beats: 0.0,
            beats_per_bar: 4,
        }
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn tempo(&self) -> f64 {
        self.tempo_bpm
    }

    pub fn set_tempo(&mut self, bpm: f64) {
        if bpm.is_finite() {
            self.tempo_bpm = bpm.clamp(MIN_TEMPO, MAX_TEMPO);
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn play(&mut self) {
        self.playing = true;
    }

    pub fn stop(&mut self) {
        self.playing = false;
    }

    pub fn position_beats(&self) -> f64 {
        self.position_beats
    }

    pub fn locate(&mut self, beats: f64) {
        if beats.is_finite() {
            self.position_beats = beats.max(0.0);
        }
    }

    pub fn beats_per_bar(&self) -> u16 {
        self.beats_per_bar
    }

    pub fn samples_per_beat(&self) -> f64 {
        self.sample_rate * 60.0 / self.tempo_bpm
    }

    pub fn beats_per_sample(&self) -> f64 {
        self.tempo_bpm / (60.0 * self.sample_rate)
    }

    /// Song position in seconds at the current tempo.
    pub fn position_seconds(&self) -> f64 {
        self.position_beats * 60.0 / self.tempo_bpm
    }

    /// The beat range `[start, end)` covered by the next `frames` samples.
    pub fn block_range(&self, frames: usize) -> (f64, f64) {
        let start = self.position_beats;
        (start, start + frames as f64 * self.beats_per_sample())
    }

    /// Moves the clock forward by one processed block, if playing.
    pub fn advance(&mut self, frames: usize) {
        if self.playing {
            self.position_beats += frames as f64 * self.beats_per_sample();
        }
    }

    /// `(bar, beat)` both starting at 1, for display.
    pub fn bar_beat(&self) -> (u64, u64) {
        let bpb = self.beats_per_bar as f64;
        let bar = (self.position_beats / bpb).floor();
        let beat = (self.position_beats - bar * bpb).floor();
        (bar as u64 + 1, beat as u64 + 1)
    }

    /// Start of the current bar in beats.
    pub fn bar_start_beats(&self) -> f64 {
        let bpb = self.beats_per_bar as f64;
        (self.position_beats / bpb).floor() * bpb
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_math() {
        let mut t = Transport::new(48_000.0, 120.0);
        assert_eq!(t.samples_per_beat(), 24_000.0);
        // stopped: the clock does not move
        t.advance(48_000);
        assert_eq!(t.position_beats(), 0.0);

        t.play();
        t.advance(48_000); // one second at 120 bpm = 2 beats
        assert!((t.position_beats() - 2.0).abs() < 1e-12);
        assert!((t.position_seconds() - 1.0).abs() < 1e-12);

        let (a, b) = t.block_range(24_000);
        assert!((a - 2.0).abs() < 1e-12 && (b - 3.0).abs() < 1e-12);
    }

    #[test]
    fn tempo_change_keeps_musical_position() {
        let mut t = Transport::new(44_100.0, 120.0);
        t.play();
        t.advance(44_100);
        let before = t.position_beats();
        t.set_tempo(60.0);
        assert_eq!(t.position_beats(), before);
        t.advance(44_100); // one second at 60 bpm = 1 beat
        assert!((t.position_beats() - (before + 1.0)).abs() < 1e-9);
    }

    #[test]
    fn tempo_is_clamped_and_nan_ignored() {
        let mut t = Transport::new(48_000.0, 5.0);
        assert_eq!(t.tempo(), MIN_TEMPO);
        t.set_tempo(f64::NAN);
        assert_eq!(t.tempo(), MIN_TEMPO);
        t.set_tempo(5000.0);
        assert_eq!(t.tempo(), MAX_TEMPO);
    }

    #[test]
    fn bar_beat_display() {
        let mut t = Transport::new(48_000.0, 120.0);
        assert_eq!(t.bar_beat(), (1, 1));
        t.locate(5.5);
        assert_eq!(t.bar_beat(), (2, 2));
        assert_eq!(t.bar_start_beats(), 4.0);
    }
}
