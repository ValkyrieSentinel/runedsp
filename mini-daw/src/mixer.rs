//! The mixer's controls and meters, shared between the control thread and
//! the audio thread.
//!
//! Every track has a channel strip (volume, pan, mute, solo, a send to the
//! reverb, insert effects, a peak meter), and so do the master bus and the
//! reverb's return. The control side writes the controls and
//! reads the meters through atomics; the audio thread reads the controls
//! once per block and ramps its gains across the block, so a fader move or a
//! mute never clicks. Nothing here locks or allocates after setup.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use crate::fx::{FxChainControls, ReverbControls};

/// Faders go from silence up to this.
pub const MAX_VOLUME_DB: f32 = 6.0;
/// At or below this a fader is fully off.
pub const MIN_VOLUME_DB: f32 = -90.0;

/// A level in dB to a linear gain. `MIN_VOLUME_DB` and below is silence.
pub fn db_to_gain(db: f32) -> f32 {
    if db <= MIN_VOLUME_DB {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

/// A linear level to dB, for meters. Silence reads as `-inf`.
pub fn gain_to_db(gain: f32) -> f32 {
    if gain <= 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * gain.log10()
    }
}

/// Left and right gains for a pan position (-1 left .. 0 centre .. 1 right).
///
/// The instruments are stereo, so pan works as a balance: the centre leaves
/// both sides at full level, and moving right turns the left side down along
/// a quarter cosine (and the other way round).
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    let quarter = std::f32::consts::FRAC_PI_2;
    let left = (p.max(0.0) * quarter).cos();
    let right = ((-p).max(0.0) * quarter).cos();
    (left, right)
}

/// Lock-free sidechain parameters shared between control/GUI and audio threads.
pub struct SidechainControls {
    enabled: AtomicBool,
    src_track: AtomicUsize,
    dst_track: AtomicUsize,
    amount: AtomicU32,
    attack_ms: AtomicU32,
    release_ms: AtomicU32,
}

impl Default for SidechainControls {
    fn default() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            src_track: AtomicUsize::new(0),
            dst_track: AtomicUsize::new(0),
            amount: AtomicU32::new(0.65f32.to_bits()),
            attack_ms: AtomicU32::new(2.0f32.to_bits()),
            release_ms: AtomicU32::new(90.0f32.to_bits()),
        }
    }
}

impl SidechainControls {
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_route(&self, src: usize, dst: usize, amount: f32, attack_ms: f32, release_ms: f32) {
        self.src_track.store(src, Ordering::Relaxed);
        self.dst_track.store(dst, Ordering::Relaxed);
        if amount.is_finite() {
            self.amount
                .store(amount.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
        if attack_ms.is_finite() {
            self.attack_ms
                .store(attack_ms.clamp(0.1, 500.0).to_bits(), Ordering::Relaxed);
        }
        if release_ms.is_finite() {
            self.release_ms
                .store(release_ms.clamp(1.0, 2000.0).to_bits(), Ordering::Relaxed);
        }
        self.enabled.store(true, Ordering::Relaxed);
    }

    pub fn src_track(&self) -> usize {
        self.src_track.load(Ordering::Relaxed)
    }

    pub fn dst_track(&self) -> usize {
        self.dst_track.load(Ordering::Relaxed)
    }

    pub fn amount(&self) -> f32 {
        f32::from_bits(self.amount.load(Ordering::Relaxed))
    }

    pub fn attack_ms(&self) -> f32 {
        f32::from_bits(self.attack_ms.load(Ordering::Relaxed))
    }

    pub fn release_ms(&self) -> f32 {
        f32::from_bits(self.release_ms.load(Ordering::Relaxed))
    }
}

/// One channel strip.
pub struct Strip {
    volume_db: AtomicU32,
    pan: AtomicU32,
    mute: AtomicBool,
    solo: AtomicBool,
    peak_l: AtomicU32,
    peak_r: AtomicU32,
    send_db: AtomicU32,
    fx: FxChainControls,
}

impl Strip {
    pub fn new(volume_db: f32, pan: f32) -> Self {
        let s = Self {
            volume_db: AtomicU32::new(0f32.to_bits()),
            pan: AtomicU32::new(0f32.to_bits()),
            mute: AtomicBool::new(false),
            solo: AtomicBool::new(false),
            peak_l: AtomicU32::new(0),
            peak_r: AtomicU32::new(0),
            send_db: AtomicU32::new(MIN_VOLUME_DB.to_bits()),
            fx: FxChainControls::default(),
        };
        s.set_volume_db(volume_db);
        s.set_pan(pan);
        s
    }

    /// Sets the fader, clamped to `MIN_VOLUME_DB ..= MAX_VOLUME_DB`. NaN is
    /// ignored. Returns the value that was set.
    pub fn set_volume_db(&self, db: f32) -> f32 {
        if db.is_nan() {
            return self.volume_db();
        }
        let db = db.clamp(MIN_VOLUME_DB, MAX_VOLUME_DB);
        self.volume_db.store(db.to_bits(), Ordering::Relaxed);
        db
    }

    pub fn volume_db(&self) -> f32 {
        f32::from_bits(self.volume_db.load(Ordering::Relaxed))
    }

    /// Sets the pan, clamped to -1 ..= 1. NaN is ignored.
    pub fn set_pan(&self, pan: f32) -> f32 {
        if pan.is_nan() {
            return self.pan();
        }
        let pan = pan.clamp(-1.0, 1.0);
        self.pan.store(pan.to_bits(), Ordering::Relaxed);
        pan
    }

    pub fn pan(&self) -> f32 {
        f32::from_bits(self.pan.load(Ordering::Relaxed))
    }

    /// Sets the post-fader send to the reverb, in dB like a fader.
    /// `MIN_VOLUME_DB` and below is off. NaN is ignored.
    pub fn set_send_db(&self, db: f32) -> f32 {
        if db.is_nan() {
            return self.send_db();
        }
        let db = db.clamp(MIN_VOLUME_DB, MAX_VOLUME_DB);
        self.send_db.store(db.to_bits(), Ordering::Relaxed);
        db
    }

    pub fn send_db(&self) -> f32 {
        f32::from_bits(self.send_db.load(Ordering::Relaxed))
    }

    /// The strip's insert effects.
    pub fn fx(&self) -> &FxChainControls {
        &self.fx
    }

    pub fn set_mute(&self, on: bool) {
        self.mute.store(on, Ordering::Relaxed);
    }

    pub fn is_muted(&self) -> bool {
        self.mute.load(Ordering::Relaxed)
    }

    pub fn set_solo(&self, on: bool) {
        self.solo.store(on, Ordering::Relaxed);
    }

    pub fn is_soloed(&self) -> bool {
        self.solo.load(Ordering::Relaxed)
    }

    /// The highest left and right sample levels since the last call, and
    /// resets them. For the control side.
    pub fn take_peaks(&self) -> (f32, f32) {
        (
            f32::from_bits(self.peak_l.swap(0, Ordering::Relaxed)),
            f32::from_bits(self.peak_r.swap(0, Ordering::Relaxed)),
        )
    }

    /// Records levels from the audio thread. Peaks are non-negative floats,
    /// whose bit patterns sort like the numbers, so an integer max works.
    pub(crate) fn note_peaks(&self, l: f32, r: f32) {
        if l.is_finite() {
            self.peak_l.fetch_max(l.abs().to_bits(), Ordering::Relaxed);
        }
        if r.is_finite() {
            self.peak_r.fetch_max(r.abs().to_bits(), Ordering::Relaxed);
        }
    }

    /// The gains this strip asks for right now, before smoothing.
    pub(crate) fn target_gains(&self, silenced: bool) -> (f32, f32) {
        if silenced || self.is_muted() {
            return (0.0, 0.0);
        }
        let g = db_to_gain(self.volume_db());
        let (l, r) = pan_gains(self.pan());
        (g * l, g * r)
    }
}

/// The master bus's own controls and readouts beyond its strip: the
/// limiter's ceiling and how hard it works, and the loudness meter.
pub struct MasterBus {
    ceiling_db: AtomicU32,
    /// Lowest limiter gain since the last look, as f32 bits.
    gain_reduction: AtomicU32,
    loudness: crate::dsp::loudness::Shared,
}

impl Default for MasterBus {
    fn default() -> Self {
        Self {
            ceiling_db: AtomicU32::new(crate::dsp::limiter::DEFAULT_CEILING_DB.to_bits()),
            gain_reduction: AtomicU32::new(0f32.to_bits()),
            loudness: Default::default(),
        }
    }
}

impl MasterBus {
    /// The limiter's ceiling in dBTP.
    pub fn ceiling_db(&self) -> f32 {
        f32::from_bits(self.ceiling_db.load(Ordering::Relaxed))
    }

    /// Sets the ceiling, clamped to what the limiter allows.
    pub fn set_ceiling_db(&self, db: f32) {
        use crate::dsp::limiter::{DEFAULT_CEILING_DB, MAX_CEILING_DB, MIN_CEILING_DB};
        let db = if db.is_finite() { db.clamp(MIN_CEILING_DB, MAX_CEILING_DB) } else { DEFAULT_CEILING_DB };
        self.ceiling_db.store(db.to_bits(), Ordering::Relaxed);
    }

    /// The deepest limiting since the last look, in dB (0 when idle).
    pub fn take_gain_reduction_db(&self) -> f32 {
        f32::from_bits(self.gain_reduction.swap(0f32.to_bits(), Ordering::Relaxed))
    }

    pub(crate) fn note_gain_reduction_db(&self, db: f32) {
        // all values are 0 or below: keep the lowest
        let _ = self.gain_reduction.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
            (db < f32::from_bits(old)).then_some(db.to_bits())
        });
    }

    /// The loudness of the master output (EBU R128).
    pub fn loudness(&self) -> &crate::dsp::loudness::Shared {
        &self.loudness
    }
}

/// The most tracks a song can have; tracks added while it plays count too.
pub const MAX_TRACKS: usize = 64;

/// All the strips of one engine. Room for `MAX_TRACKS` strips is made when
/// the engine is built, so tracks can be added while it plays without
/// moving the strips the audio thread reads.
pub struct Mixer {
    tracks: Vec<Strip>,
    /// How many of `tracks` are in use.
    count: AtomicUsize,
    master: Strip,
    reverb_return: Strip,
    reverb: ReverbControls,
    sidechain: SidechainControls,
    selected: AtomicUsize,
    master_bus: MasterBus,
}

impl Mixer {
    pub fn new(
        tracks: Vec<Strip>,
        master: Strip,
        reverb_return: Strip,
        reverb: ReverbControls,
    ) -> Self {
        let count = tracks.len();
        let mut tracks = tracks;
        tracks.resize_with(MAX_TRACKS.max(count), || Strip::new(0.0, 0.0));
        Self {
            tracks,
            count: AtomicUsize::new(count),
            master,
            reverb_return,
            reverb,
            sidechain: SidechainControls::default(),
            selected: AtomicUsize::new(0),
            master_bus: MasterBus::default(),
        }
    }

    /// The reverb's return channel: its level, pan, mute and meter.
    pub fn reverb_return(&self) -> &Strip {
        &self.reverb_return
    }

    /// The reverb's own settings.
    pub fn reverb(&self) -> &ReverbControls {
        &self.reverb
    }

    /// Live sidechain controls shared with the audio graph.
    pub fn sidechain(&self) -> &SidechainControls {
        &self.sidechain
    }

    pub fn track(&self, index: usize) -> Option<&Strip> {
        self.tracks().get(index)
    }

    pub fn tracks(&self) -> &[Strip] {
        &self.tracks[..self.count.load(Ordering::Acquire)]
    }

    /// Sets up the next free strip and puts it in use. Only the control
    /// thread adds tracks. None when there is no room for another.
    pub fn add_track(&self, volume_db: f32, pan: f32, mute: bool, solo: bool) -> Option<usize> {
        let index = self.count.load(Ordering::Acquire);
        let strip = self.tracks.get(index)?;
        strip.set_volume_db(volume_db);
        strip.set_pan(pan);
        strip.set_mute(mute);
        strip.set_solo(solo);
        self.count.store(index + 1, Ordering::Release);
        Some(index)
    }

    pub fn master(&self) -> &Strip {
        &self.master
    }

    /// The master's limiter and loudness meter.
    pub fn master_bus(&self) -> &MasterBus {
        &self.master_bus
    }

    /// The track that the live MIDI input plays. Out of range means none.
    pub fn selected(&self) -> usize {
        self.selected.load(Ordering::Relaxed)
    }

    pub fn select(&self, index: usize) {
        self.selected.store(index, Ordering::Relaxed);
    }

    /// True if any track is soloed: then only soloed tracks are heard.
    pub fn any_solo(&self) -> bool {
        self.tracks().iter().any(Strip::is_soloed)
    }
}

/// Gain that moves smoothly from block to block.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Ramp {
    pub l: f32,
    pub r: f32,
}

impl Ramp {
    /// Multiplies `l`/`r` by gains moving linearly from the current ones to
    /// `target` across the block, and returns the block's output peaks.
    pub fn apply(&mut self, target: (f32, f32), l: &mut [f32], r: &mut [f32]) -> (f32, f32) {
        let n = l.len().min(r.len());
        let (mut peak_l, mut peak_r) = (0.0f32, 0.0f32);
        if n == 0 {
            return (0.0, 0.0);
        }
        let step_l = (target.0 - self.l) / n as f32;
        let step_r = (target.1 - self.r) / n as f32;
        let (mut gl, mut gr) = (self.l, self.r);
        for i in 0..n {
            gl += step_l;
            gr += step_r;
            l[i] *= gl;
            r[i] *= gr;
            peak_l = peak_l.max(l[i].abs());
            peak_r = peak_r.max(r[i].abs());
        }
        self.l = target.0;
        self.r = target.1;
        (peak_l, peak_r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_and_pan_laws() {
        assert_eq!(db_to_gain(0.0), 1.0);
        assert!((db_to_gain(-6.0) - 0.501).abs() < 1e-3);
        assert_eq!(db_to_gain(MIN_VOLUME_DB), 0.0);
        assert_eq!(gain_to_db(0.0), f32::NEG_INFINITY);
        assert!((gain_to_db(0.5) + 6.02).abs() < 0.01);

        assert_eq!(pan_gains(0.0), (1.0, 1.0));
        let (l, r) = pan_gains(1.0);
        assert!(l.abs() < 1e-6 && r == 1.0);
        let (l, r) = pan_gains(-0.5);
        assert!(l == 1.0 && (r - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    }

    #[test]
    fn strip_clamps_and_ignores_nan() {
        let s = Strip::new(0.0, 0.0);
        assert_eq!(s.set_volume_db(20.0), MAX_VOLUME_DB);
        assert_eq!(s.set_volume_db(f32::NAN), MAX_VOLUME_DB);
        assert_eq!(s.set_pan(-3.0), -1.0);
        s.set_mute(true);
        assert_eq!(s.target_gains(false), (0.0, 0.0));
        s.set_mute(false);
        assert_eq!(s.target_gains(true), (0.0, 0.0));
    }

    #[test]
    fn peaks_hold_the_maximum_until_read() {
        let s = Strip::new(0.0, 0.0);
        s.note_peaks(0.25, -0.5);
        s.note_peaks(0.75, 0.1);
        s.note_peaks(f32::NAN, 0.2);
        assert_eq!(s.take_peaks(), (0.75, 0.5));
        assert_eq!(s.take_peaks(), (0.0, 0.0));
    }

    #[test]
    fn ramp_moves_smoothly_to_the_target() {
        let mut ramp = Ramp { l: 1.0, r: 1.0 };
        let (mut l, mut r) = (vec![1.0f32; 4], vec![1.0f32; 4]);
        ramp.apply((0.0, 1.0), &mut l, &mut r);
        assert_eq!(l, vec![0.75, 0.5, 0.25, 0.0]);
        assert_eq!(r, vec![1.0; 4]);
        // next block starts where this one ended
        let (mut l, mut r) = (vec![1.0f32; 4], vec![1.0f32; 4]);
        ramp.apply((0.0, 1.0), &mut l, &mut r);
        assert_eq!(l, vec![0.0; 4]);
    }
}