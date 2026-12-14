//! The audio graph: tracks summed through the mixer into the master bus.
//!
//! Each track has an instrument (a `Node`), its own looped MIDI clip, a
//! preallocated event list and stereo buffer, and a channel strip in the
//! mixer. Per block the graph collects each track's events (its clip, plus
//! live MIDI if the track is selected), runs the instrument, applies the
//! track's insert effects, the strip's volume, pan, mute and solo, and sums
//! into the master. Each track's post-fader send feeds one shared reverb,
//! whose return (a strip of its own) joins the master too. The master runs
//! its own insert effects, then its fader, a look-ahead true-peak limiter
//! and the loudness meter. Tracks, sends and the master sum in 64-bit
//! floats, so many tracks add up with no rounding build-up.
//!
//! Tracks are added before the engine starts. On the audio thread the graph
//! never allocates.

use std::sync::Arc;

use crate::dsp::limiter::Limiter;
use crate::dsp::loudness;
use crate::event::{EventBuffer, MidiEvent};
use crate::fx::{FxChain, FxClock, Reverb, ReverbControls};
use crate::mixer::{MAX_TRACKS, Mixer, Ramp, Strip, db_to_gain};
use crate::sequence::{Sequence, Sequencer, note_bits};

/// Max events per track per block (live MIDI plus the clip). Anything past
/// it is dropped and counted rather than allocated for.
pub const EVENT_CAPACITY: usize = 1024;

/// Envelope-based sidechain ducking detector.
#[derive(Debug, Clone)]
pub struct SidechainDetector {
    /// Ducking depth in `0.0..=1.0` (`0.0` = off, `1.0` = full duck).
    pub amount: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    env: f32,
    /// The attack and release coefficients, and the times and sample rate
    /// they were worked out for, so `exp` runs only when those change.
    coeffs: (f32, f32),
    coeffs_for: (f32, f32, f64),
}

impl SidechainDetector {
    pub fn new(amount: f32, attack_ms: f32, release_ms: f32) -> Self {
        Self {
            amount: if amount.is_finite() {
                amount.clamp(0.0, 1.0)
            } else {
                0.0
            },
            attack_ms: if attack_ms.is_finite() {
                attack_ms.max(0.1)
            } else {
                2.0
            },
            release_ms: if release_ms.is_finite() {
                release_ms.max(1.0)
            } else {
                90.0
            },
            env: 0.0,
            coeffs: (1.0, 1.0),
            coeffs_for: (f32::NAN, f32::NAN, f64::NAN),
        }
    }

    #[inline]
    pub fn next_gain(&mut self, det_l: f32, det_r: f32, sample_rate: f64) -> f32 {
        let amt = if self.amount.is_finite() {
            self.amount.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if amt <= 0.0 {
            return 1.0;
        }
        if self.coeffs_for != (self.attack_ms, self.release_ms, sample_rate) {
            let sr = sample_rate.max(1.0) as f32;
            let atk = 1.0 - (-1.0 / (self.attack_ms.max(0.1) * 0.001 * sr)).exp();
            let rel = 1.0 - (-1.0 / (self.release_ms.max(1.0) * 0.001 * sr)).exp();
            self.coeffs = (atk, rel);
            self.coeffs_for = (self.attack_ms, self.release_ms, sample_rate);
        }
        let (atk, rel) = self.coeffs;

        let det = det_l.abs().max(det_r.abs()).min(1.0);
        let coeff = if det > self.env { atk } else { rel };
        self.env += (det - self.env) * coeff;
        if !self.env.is_finite() {
            self.env = 0.0;
        }
        (1.0 - amt * self.env).clamp(0.05, 1.0)
    }
}

/// Routes ducking from `source_track` onto `target_tracks`.
#[derive(Debug, Clone)]
pub struct Sidechain {
    pub source_track: usize,
    pub target_tracks: Vec<usize>,
    pub detector: SidechainDetector,
}

impl Sidechain {
    pub fn new(source_track: usize, target_tracks: Vec<usize>) -> Self {
        Self {
            source_track,
            target_tracks,
            detector: SidechainDetector::new(0.65, 2.0, 90.0),
        }
    }

    pub fn with_params(mut self, amount: f32, attack_ms: f32, release_ms: f32) -> Self {
        self.detector = SidechainDetector::new(amount, attack_ms, release_ms);
        self
    }
}

fn apply_sidechain(
    sidechain: Option<&mut Sidechain>,
    tracks: &mut [Track],
    n: usize,
    sample_rate: f64,
) {
    let Some(sc) = sidechain else {
        return;
    };
    if sc.source_track >= tracks.len() || sc.target_tracks.is_empty() {
        return;
    }
    let src_idx = sc.source_track;
    for i in 0..n {
        let det_l = tracks[src_idx].left[i];
        let det_r = tracks[src_idx].right[i];
        let gain = sc.detector.next_gain(det_l, det_r, sample_rate);
        if (gain - 1.0).abs() > 1e-6 {
            for &target_idx in &sc.target_tracks {
                if target_idx != src_idx
                    && let Some(dst) = tracks.get_mut(target_idx)
                {
                    dst.left[i] *= gain;
                    dst.right[i] *= gain;
                }
            }
        }
    }
}

/// What a node knows about the block it is rendering.
#[derive(Debug, Clone, Copy)]
pub struct BlockInfo {
    pub frames: usize,
    pub sample_rate: f64,
    /// Samples processed since the engine started, never jumps.
    pub steady_time: u64,
    pub playing: bool,
    pub tempo: f64,
    pub song_pos_beats: f64,
    pub song_pos_seconds: f64,
    pub bar_start_beats: f64,
    pub bar_number: i32,
    pub beats_per_bar: u16,
    pub loop_end_beats: f64,
}

/// Something in the graph that makes sound from MIDI.
pub trait Node: Send {
    fn name(&self) -> &str;

    /// Renders `info.frames` samples into `out_l` / `out_r` (already zeroed,
    /// exactly `info.frames` long). Called on the audio thread: no allocation,
    /// no locks, no I/O.
    fn process(
        &mut self,
        info: &BlockInfo,
        events: &[MidiEvent],
        out_l: &mut [f32],
        out_r: &mut [f32],
    );

    /// Called once on the audio thread when the engine shuts down, before the
    /// node is dropped. A hosted plugin uses it to stop processing on the
    /// thread that started it.
    fn shutdown(&mut self) {}
}

/// Everything needed to add a track.
pub struct TrackSetup {
    pub name: String,
    pub node: Box<dyn Node>,
    pub clip: Sequence,
    pub volume_db: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
}

impl TrackSetup {
    /// A track at 0 dB, centred, not muted or soloed.
    pub fn new(name: impl Into<String>, node: Box<dyn Node>, clip: Sequence) -> Self {
        Self {
            name: name.into(),
            node,
            clip,
            volume_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
        }
    }
}

struct Track {
    name: String,
    node: Box<dyn Node>,
    sequencer: Sequencer,
    events: EventBuffer,
    left: Vec<f32>,
    right: Vec<f32>,
    ramp: Ramp,
    fx: FxChain,
    /// The send level reached at the end of the last block.
    send_gain: f32,
    /// Live notes this track is holding, so they can be released when the
    /// keyboard moves to another track.
    live_notes: [u128; 16],
}

/// A track built off the audio thread, to add to a running engine with
/// `EngineHandle::add_track`.
pub struct NewTrack(Track);

impl NewTrack {
    /// Allocates everything the track needs. `max_frames` is the engine's
    /// (`EngineHandle::max_frames`).
    pub fn new(t: TrackSetup, max_frames: usize) -> Self {
        Self(Track {
            name: t.name,
            node: t.node,
            sequencer: Sequencer::new(t.clip),
            events: EventBuffer::with_capacity(EVENT_CAPACITY),
            left: vec![0.0; max_frames],
            right: vec![0.0; max_frames],
            ramp: Ramp::default(),
            fx: FxChain::new(max_frames),
            send_gain: 0.0,
            live_notes: [0; 16],
        })
    }
}

pub struct Graph {
    tracks: Vec<Track>,
    strips: Vec<Strip>,
    /// The master and reverb controls until `freeze` hands them to the mixer.
    pending: Option<(Strip, Strip, ReverbControls)>,
    mixer: Option<Arc<Mixer>>,
    sidechain: Option<Sidechain>,
    master_ramp: Ramp,
    master_fx: FxChain,
    reverb: Box<Reverb>,
    reverb_ramp: Ramp,
    send_l: Vec<f32>,
    send_r: Vec<f32>,
    wet_l: Vec<f32>,
    wet_r: Vec<f32>,
    /// The 64-bit sums of the master and of the reverb send.
    sum_l: Vec<f64>,
    sum_r: Vec<f64>,
    sum_send_l: Vec<f64>,
    sum_send_r: Vec<f64>,
    limiter: Box<Limiter>,
    loudness: Box<loudness::Meter>,
    loudness_steps: u64,
    /// The limiter's ceiling until `freeze` hands it to the mixer.
    pending_ceiling_db: f32,
    #[cfg(test)]
    limiter_bypass: bool,
    /// The track live MIDI went to last block.
    live_track: usize,
    max_frames: usize,
    longest_clip: f64,
}

impl Graph {
    pub fn new(max_frames: usize) -> Self {
        let max_frames = max_frames.max(1);
        Self {
            tracks: Vec::new(),
            strips: Vec::new(),
            pending: Some((
                Strip::new(0.0, 0.0),
                Strip::new(0.0, 0.0),
                ReverbControls::default(),
            )),
            mixer: None,
            sidechain: None,
            master_ramp: Ramp::default(),
            master_fx: FxChain::new(max_frames),
            reverb: Box::new(Reverb::new()),
            reverb_ramp: Ramp::default(),
            send_l: vec![0.0; max_frames],
            send_r: vec![0.0; max_frames],
            wet_l: vec![0.0; max_frames],
            wet_r: vec![0.0; max_frames],
            sum_l: vec![0.0; max_frames],
            sum_r: vec![0.0; max_frames],
            sum_send_l: vec![0.0; max_frames],
            sum_send_r: vec![0.0; max_frames],
            limiter: Box::new(Limiter::new()),
            loudness: Box::new(loudness::Meter::new(48_000.0)),
            loudness_steps: 0,
            pending_ceiling_db: crate::dsp::limiter::DEFAULT_CEILING_DB,
            #[cfg(test)]
            limiter_bypass: false,
            live_track: 0,
            max_frames,
            longest_clip: 4.0,
        }
    }

    pub fn set_sidechain(&mut self, sc: Option<Sidechain>) {
        self.sidechain = sc;
    }

    pub fn sidechain_mut(&mut self) -> Option<&mut Sidechain> {
        self.sidechain.as_mut()
    }

    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// Adds a track and returns its index. Not for the audio thread, and only
    /// before the engine is built (see `NewTrack` for later).
    pub fn add_track(&mut self, t: TrackSetup) -> usize {
        assert!(self.mixer.is_none(), "tracks are added before the engine starts");
        let strip = Strip::new(t.volume_db, t.pan);
        strip.set_mute(t.mute);
        strip.set_solo(t.solo);
        self.strips.push(strip);
        let len = t.clip.length_beats();
        if self.tracks.is_empty() || len > self.longest_clip {
            self.longest_clip = len;
        }
        self.tracks.push(NewTrack::new(t, self.max_frames).0);
        self.tracks.len() - 1
    }

    /// Puts a track built on the control side in place, on the audio thread.
    /// Its strip must already be in the mixer. Hands it back if there is no
    /// room (`freeze` made room for `MAX_TRACKS` without allocating here).
    // handed back whole on purpose: boxing it would free the box on the
    // audio thread, which must not free memory
    #[allow(clippy::result_large_err)]
    pub(crate) fn push_track(&mut self, t: NewTrack) -> Result<(), NewTrack> {
        let mut t = t.0;
        if self.tracks.len() == self.tracks.capacity() || t.left.len() < self.max_frames {
            return Err(NewTrack(t));
        }
        if let Some(m) = &self.mixer
            && let Some(s) = m.track(self.tracks.len())
        {
            let any_solo = m.any_solo();
            let (l, r) = s.target_gains(any_solo && !s.is_soloed());
            t.ramp = Ramp { l, r };
            t.send_gain = send_gain(s, any_solo);
        }
        self.longest_clip = self.longest_clip.max(t.sequencer.sequence().length_beats());
        self.tracks.push(t);
        Ok(())
    }

    /// Sets the master fader's starting level.
    pub fn set_master_volume_db(&mut self, db: f32) {
        self.master_strip().set_volume_db(db);
    }

    /// Sets the master limiter's ceiling in dBTP (before or after the
    /// engine is built).
    pub fn set_limiter_ceiling_db(&mut self, db: f32) {
        match &self.mixer {
            Some(m) => m.master_bus().set_ceiling_db(db),
            None => self.pending_ceiling_db = db,
        }
    }

    /// Takes the master limiter out, and its delay with it, so tests of the
    /// routing see each block's sum at once.
    #[cfg(test)]
    pub(crate) fn bypass_limiter(&mut self) {
        self.limiter_bypass = true;
    }

    /// How many samples the master chain delays the sound (the limiter's
    /// look-ahead) at `sample_rate`.
    pub fn latency_frames(sample_rate: f64) -> usize {
        crate::dsp::limiter::latency_frames(sample_rate)
    }

    /// A track's strip: its controls before the engine starts, the mixer's
    /// after (they are the same).
    pub fn track_strip(&self, index: usize) -> Option<&Strip> {
        match &self.mixer {
            Some(m) => m.track(index),
            None => self.strips.get(index),
        }
    }

    pub fn master_strip(&self) -> &Strip {
        match (&self.mixer, &self.pending) {
            (Some(m), _) => m.master(),
            (None, Some(p)) => &p.0,
            (None, None) => unreachable!("frozen graphs have a mixer"),
        }
    }

    pub fn reverb_return_strip(&self) -> &Strip {
        match (&self.mixer, &self.pending) {
            (Some(m), _) => m.reverb_return(),
            (None, Some(p)) => &p.1,
            (None, None) => unreachable!("frozen graphs have a mixer"),
        }
    }

    pub fn reverb_controls(&self) -> &ReverbControls {
        match (&self.mixer, &self.pending) {
            (Some(m), _) => m.reverb(),
            (None, Some(p)) => &p.2,
            (None, None) => unreachable!("frozen graphs have a mixer"),
        }
    }

    pub fn track_names(&self) -> impl Iterator<Item = &str> {
        self.tracks.iter().map(|t| t.name.as_str())
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// The longest clip, in beats.
    pub fn longest_clip_beats(&self) -> f64 {
        self.longest_clip
    }

    /// Fixes the track list and hands out the shared mixer controls. Called
    /// by the engine when it is built; later calls return the same mixer.
    pub fn freeze(&mut self) -> Arc<Mixer> {
        if let Some(m) = &self.mixer {
            return m.clone();
        }
        let strips = std::mem::take(&mut self.strips);
        // room for tracks added while playing, so pushing one never allocates
        self.tracks.reserve(MAX_TRACKS.saturating_sub(self.tracks.len()));
        // a route for the mixer's sidechain controls to steer, off until used
        if !matches!(&self.sidechain, Some(sc) if sc.target_tracks.len() == 1) {
            self.sidechain = Some(Sidechain::new(0, vec![0]).with_params(0.0, 2.0, 90.0));
        }
        let (master, reverb_return, reverb) = self.pending.take().expect("not frozen yet");
        let mixer = Arc::new(Mixer::new(strips, master, reverb_return, reverb));
        mixer.master_bus().set_ceiling_db(self.pending_ceiling_db);
        // a route set before the engine started (a project's sidechain)
        // becomes the controls' route, which from now on steer it
        if let Some(sc) = &self.sidechain
            && let [target] = sc.target_tracks.as_slice()
            && sc.detector.amount > 0.0
        {
            let d = &sc.detector;
            mixer.sidechain().set_route(sc.source_track, *target, d.amount, d.attack_ms, d.release_ms);
        }
        // start at the faders' levels instead of fading in from silence
        let any_solo = mixer.any_solo();
        for (t, s) in self.tracks.iter_mut().zip(mixer.tracks()) {
            let (l, r) = s.target_gains(any_solo && !s.is_soloed());
            t.ramp = Ramp { l, r };
            t.send_gain = send_gain(s, any_solo);
        }
        let (l, r) = mixer.master().target_gains(false);
        self.master_ramp = Ramp { l, r };
        let (l, r) = mixer.reverb_return().target_gains(false);
        self.reverb_ramp = Ramp { l, r };
        self.mixer = Some(mixer.clone());
        mixer
    }

    /// Starts a block: empties every track's event list.
    pub(crate) fn begin_block(&mut self) {
        for t in &mut self.tracks {
            t.events.clear();
        }
    }

    /// Note offs for every note the clips and the keyboard left on.
    pub(crate) fn release_all(&mut self) {
        for t in &mut self.tracks {
            t.sequencer.release_all(0, &mut t.events);
            release_bits(&mut t.live_notes, &mut t.events);
        }
    }

    /// Note offs for the clips only (stop and rewind leave the keyboard alone).
    pub(crate) fn release_clips(&mut self) {
        for t in &mut self.tracks {
            t.sequencer.release_all(0, &mut t.events);
        }
    }

    /// Sends live MIDI to the selected track, with offsets already relative
    /// to this block. When the selection moved, the notes still held on the
    /// old track are released first.
    pub(crate) fn route_live(&mut self, live: &[MidiEvent], base: u32, frames: usize) {
        let selected = self.mixer.as_ref().map_or(0, |m| m.selected());
        if selected != self.live_track {
            if let Some(old) = self.tracks.get_mut(self.live_track) {
                release_bits(&mut old.live_notes, &mut old.events);
            }
            self.live_track = selected;
        }
        let Some(t) = self.tracks.get_mut(selected) else {
            return;
        };
        let last = frames.saturating_sub(1) as u32;
        for ev in live {
            let ev = MidiEvent::new(ev.offset.saturating_sub(base).min(last), ev.data);
            if t.events.push(ev) {
                note_bits(&mut t.live_notes, &ev);
            }
        }
    }

    /// Adds each clip's events for the beat range `[b0, b1)`.
    pub(crate) fn render_clips(&mut self, b0: f64, b1: f64, samples_per_beat: f64, frames: usize) {
        for t in &mut self.tracks {
            t.sequencer.render(b0, b1, samples_per_beat, frames, &mut t.events);
        }
    }

    /// Gives a track a new clip, on the audio thread: the notes the old clip
    /// left on are released and `clip` gets the old clip back, so it can be
    /// freed off the audio thread. False if there is no such track.
    pub(crate) fn swap_clip(&mut self, track: usize, clip: &mut Sequence) -> bool {
        let Some(t) = self.tracks.get_mut(track) else {
            return false;
        };
        t.sequencer.release_all(0, &mut t.events);
        t.sequencer.swap_sequence(clip);
        self.longest_clip = self
            .tracks
            .iter()
            .map(|t| t.sequencer.sequence().length_beats())
            .fold(0.0, f64::max);
        true
    }

    /// Events dropped so far because a track's list was full.
    pub fn dropped_events(&self) -> u64 {
        self.tracks.iter().map(|t| t.events.dropped()).sum()
    }

    /// True if any clip still holds a note on.
    pub fn has_active_clip_notes(&self) -> bool {
        self.tracks.iter().any(|t| t.sequencer.has_active_notes())
    }

    fn sync_sidechain_from_mixer(sidechain: &mut Option<Sidechain>, mixer: &Mixer) {
        let ctl = mixer.sidechain();
        if ctl.is_enabled() {
            let src = ctl.src_track();
            let dst = ctl.dst_track();
            // `freeze` made a one-target route, so this changes it in place
            // instead of allocating a new one on the audio thread
            if let Some(sc) = sidechain.as_mut()
                && let [target] = sc.target_tracks.as_mut_slice()
            {
                sc.source_track = src;
                *target = dst;
            }
            if let Some(sc) = sidechain.as_mut() {
                sc.detector.amount = ctl.amount();
                sc.detector.attack_ms = ctl.attack_ms();
                sc.detector.release_ms = ctl.release_ms();
            }
        } else if let Some(sc) = sidechain.as_mut() {
            sc.detector.amount = 0.0;
        }
    }

    /// Runs every track and mixes into the master outputs. Renders at most
    /// `max_frames`.
    pub(crate) fn process(&mut self, info: &BlockInfo, master_l: &mut [f32], master_r: &mut [f32]) {
        let n = info
            .frames
            .min(self.max_frames)
            .min(master_l.len())
            .min(master_r.len());
        let master_l = &mut master_l[..n];
        let master_r = &mut master_r[..n];
        let mixer = self.mixer.as_deref();
        let any_solo = mixer.is_some_and(|m| m.any_solo());

        for (i, t) in self.tracks.iter_mut().enumerate() {
            t.events.sort_by_offset();
            let l = &mut t.left[..n];
            let r = &mut t.right[..n];
            l.fill(0.0);
            r.fill(0.0);
            t.node.process(info, t.events.as_slice(), l, r);
            let strip = mixer.and_then(|m| m.track(i));
            if let Some(s) = strip {
                t.fx.process_at(s.fx(), &FxClock::from(info), l, r);
            }
            let target = match strip {
                Some(s) => s.target_gains(any_solo && !s.is_soloed()),
                None => (1.0, 1.0),
            };
            let (pl, pr) = t.ramp.apply(target, l, r);
            if let Some(s) = strip {
                s.note_peaks(pl, pr);
            }
        }

        let Graph {
            tracks,
            sidechain,
            master_ramp,
            master_fx,
            reverb,
            reverb_ramp,
            send_l,
            send_r,
            wet_l,
            wet_r,
            sum_l,
            sum_r,
            sum_send_l,
            sum_send_r,
            limiter,
            loudness,
            loudness_steps,
            ..
        } = self;
        #[cfg(test)]
        let bypass = self.limiter_bypass;
        #[cfg(not(test))]
        let bypass = false;

        if let Some(m) = mixer {
            Self::sync_sidechain_from_mixer(sidechain, m);
        }
        apply_sidechain(sidechain.as_mut(), tracks.as_mut_slice(), n, info.sample_rate);

        // the tracks and the send add up in 64 bits
        let (sum_l, sum_r) = (&mut sum_l[..n], &mut sum_r[..n]);
        let (sum_send_l, sum_send_r) = (&mut sum_send_l[..n], &mut sum_send_r[..n]);
        sum_l.fill(0.0);
        sum_r.fill(0.0);
        sum_send_l.fill(0.0);
        sum_send_r.fill(0.0);
        for (i, t) in tracks.iter_mut().enumerate() {
            let l = &t.left[..n];
            let r = &t.right[..n];
            for j in 0..n {
                sum_l[j] += l[j] as f64;
                sum_r[j] += r[j] as f64;
            }
            // post-fader send: follows the fader, mute and solo
            let strip = mixer.and_then(|m| m.track(i));
            let to = strip.map_or(0.0, |s| send_gain(s, any_solo));
            if to != 0.0 || t.send_gain != 0.0 {
                let step = (to - t.send_gain) as f64 / n.max(1) as f64;
                let mut g = t.send_gain as f64;
                for j in 0..n {
                    g += step;
                    sum_send_l[j] += l[j] as f64 * g;
                    sum_send_r[j] += r[j] as f64 * g;
                }
            }
            t.send_gain = to;
        }

        if let Some(m) = mixer {
            let send_l = &mut send_l[..n];
            let send_r = &mut send_r[..n];
            for j in 0..n {
                send_l[j] = sum_send_l[j] as f32;
                send_r[j] = sum_send_r[j] as f32;
            }
            let wet_l = &mut wet_l[..n];
            let wet_r = &mut wet_r[..n];
            reverb.process(m.reverb(), info.sample_rate, send_l, send_r, wet_l, wet_r);
            let ret = m.reverb_return();
            let (pl, pr) = reverb_ramp.apply(ret.target_gains(false), wet_l, wet_r);
            ret.note_peaks(pl, pr);
            for j in 0..n {
                sum_l[j] += wet_l[j] as f64;
                sum_r[j] += wet_r[j] as f64;
            }
        }
        for j in 0..n {
            master_l[j] = sum_l[j] as f32;
            master_r[j] = sum_r[j] as f32;
        }
        if let Some(m) = mixer {
            master_fx.process_at(m.master().fx(), &FxClock::from(info), master_l, master_r);
        }
        let (target, master) = match mixer {
            Some(m) => (m.master().target_gains(false), Some(m.master())),
            None => ((1.0, 1.0), None),
        };
        let (pl, pr) = master_ramp.apply(target, master_l, master_r);
        // Meters show the level going into the limiter, so a hot mix still
        // shows as hot.
        if let Some(m) = master {
            m.note_peaks(pl, pr);
        }
        if let Some(m) = mixer {
            limiter.set_ceiling_db(m.master_bus().ceiling_db());
        }
        if !bypass {
            limiter.process(info.sample_rate, master_l, master_r);
        }

        // what leaves the master, measured as the listener gets it
        if let Some(m) = mixer {
            let bus = m.master_bus();
            bus.note_gain_reduction_db(limiter.take_gain_reduction_db());
            if loudness.sample_rate() != info.sample_rate {
                loudness.prepare(info.sample_rate);
                *loudness_steps = 0;
            }
            if bus.loudness().take_reset() {
                loudness.reset();
                *loudness_steps = 0;
                bus.loudness().publish(&loudness::Reading::default());
            }
            loudness.process(master_l, master_r);
            if loudness.steps() != *loudness_steps {
                *loudness_steps = loudness.steps();
                bus.loudness().publish(&loudness.reading());
            }
        }
    }

    pub(crate) fn shutdown(&mut self) {
        for t in &mut self.tracks {
            t.node.shutdown();
        }
    }
}

/// The master limiter's default ceiling, in dBTP.
pub use crate::dsp::limiter::DEFAULT_CEILING_DB as LIMITER_CEILING_DB;

/// A track's send gain right now: off when the track is muted or silenced
/// by another track's solo, since the send is taken after the fader.
fn send_gain(s: &Strip, any_solo: bool) -> f32 {
    if s.is_muted() || (any_solo && !s.is_soloed()) {
        0.0
    } else {
        db_to_gain(s.send_db())
    }
}

fn release_bits(bits: &mut [u128; 16], out: &mut EventBuffer) {
    for ch in 0..16u8 {
        let mut mask = bits[ch as usize];
        while mask != 0 {
            let key = mask.trailing_zeros() as u8;
            mask &= mask - 1;
            if out.push(MidiEvent::note_off(0, ch, key)) {
                bits[ch as usize] &= !(1u128 << key);
            }
        }
    }
}

/// A tiny built-in sine synth. Lets the engine make sound without any plugin,
/// and gives the tests something deterministic to listen to.
pub struct TestTone {
    sample_rate: f64,
    voices: [Voice; 8],
}

#[derive(Clone, Copy, Default)]
struct Voice {
    key: Option<u8>,
    phase: f64,
    step: f64,
    amp: f32,
    level: f32,
    releasing: bool,
}

impl TestTone {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            sample_rate,
            voices: [Voice::default(); 8],
        }
    }

    fn handle(&mut self, ev: &MidiEvent) {
        if let Some((key, vel)) = ev.as_note_on() {
            let idx = self
                .voices
                .iter()
                .position(|v| v.key.is_none())
                .unwrap_or_else(|| {
                    // steal the quietest voice
                    let mut best = 0;
                    for (i, v) in self.voices.iter().enumerate() {
                        if v.level < self.voices[best].level {
                            best = i;
                        }
                    }
                    best
                });
            let freq = 440.0 * 2f64.powf((key as f64 - 69.0) / 12.0);
            self.voices[idx] = Voice {
                key: Some(key),
                phase: 0.0,
                step: freq / self.sample_rate,
                amp: vel as f32 / 127.0 * 0.2,
                level: 0.0,
                releasing: false,
            };
        } else if let Some(key) = ev.as_note_off() {
            for v in &mut self.voices {
                if v.key == Some(key) && !v.releasing {
                    v.releasing = true;
                }
            }
        }
    }
}

impl Node for TestTone {
    fn name(&self) -> &str {
        "test tone"
    }

    fn process(
        &mut self,
        info: &BlockInfo,
        events: &[MidiEvent],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let attack = (1.0 / (0.005 * self.sample_rate)) as f32;
        let release = (1.0 / (0.05 * self.sample_rate)) as f32;
        let mut next = 0;
        for i in 0..info.frames {
            while next < events.len() && events[next].offset as usize <= i {
                self.handle(&events[next]);
                next += 1;
            }
            let mut s = 0.0f32;
            for v in &mut self.voices {
                if v.key.is_none() {
                    continue;
                }
                if v.releasing {
                    v.level -= release;
                    if v.level <= 0.0 {
                        v.key = None;
                        v.level = 0.0;
                        continue;
                    }
                } else if v.level < 1.0 {
                    v.level = (v.level + attack).min(1.0);
                }
                s += (v.phase * std::f64::consts::TAU).sin() as f32 * v.amp * v.level;
                v.phase = (v.phase + v.step).fract();
            }
            out_l[i] = s;
            out_r[i] = s;
        }
        // events past the end of the block (should not happen) still apply
        for ev in &events[next..] {
            self.handle(ev);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn info(frames: usize) -> BlockInfo {
        BlockInfo {
            frames,
            sample_rate: 48_000.0,
            steady_time: 0,
            playing: true,
            tempo: 120.0,
            song_pos_beats: 0.0,
            song_pos_seconds: 0.0,
            bar_start_beats: 0.0,
            bar_number: 0,
            beats_per_bar: 4,
            loop_end_beats: 4.0,
        }
    }

    struct Const(f32);
    impl Node for Const {
        fn name(&self) -> &str {
            "const"
        }
        fn process(&mut self, _: &BlockInfo, _: &[MidiEvent], l: &mut [f32], r: &mut [f32]) {
            l.fill(self.0);
            r.fill(-self.0);
        }
    }

    /// A graph of constant tracks with the master limiter bypassed, so
    /// each block's sum comes out at once.
    fn graph(consts: &[f32]) -> (Graph, Arc<Mixer>) {
        let (mut g, m) = limited_graph(consts);
        g.bypass_limiter();
        (g, m)
    }

    /// The same with the limiter (and its look-ahead delay) in place.
    fn limited_graph(consts: &[f32]) -> (Graph, Arc<Mixer>) {
        let mut g = Graph::new(64);
        for (i, c) in consts.iter().enumerate() {
            g.add_track(TrackSetup::new(format!("t{i}"), Box::new(Const(*c)), Sequence::empty()));
        }
        let m = g.freeze();
        (g, m)
    }

    fn run(g: &mut Graph, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (vec![9.0; 64], vec![9.0; 64]);
        g.begin_block();
        g.process(&info(frames), &mut l, &mut r);
        (l, r)
    }

    /// One click on both sides in the fourth block (after the mixer's ramps
    /// have reached the settings), then silence.
    struct Click(u32);
    impl Node for Click {
        fn name(&self) -> &str {
            "click"
        }
        fn process(&mut self, _: &BlockInfo, _: &[MidiEvent], l: &mut [f32], r: &mut [f32]) {
            self.0 += 1;
            if self.0 == 4 {
                l[0] = 0.5;
                r[0] = 0.5;
            }
        }
    }

    /// Energy of the master after the click, over `blocks` blocks of 64.
    fn tail_energy(setup: impl Fn(&Mixer), blocks: usize) -> f32 {
        let mut g = Graph::new(64);
        g.add_track(TrackSetup::new("click", Box::new(Click(0)), Sequence::empty()));
        g.add_track(TrackSetup::new("other", Box::new(Const(0.0)), Sequence::empty()));
        let m = g.freeze();
        g.bypass_limiter();
        setup(&m);
        let mut energy = 0.0;
        for b in 0..blocks {
            let (l, r) = run(&mut g, 64);
            if b > 3 {
                energy += l.iter().chain(&r).map(|x| x * x).sum::<f32>();
            }
        }
        energy
    }

    #[test]
    fn sends_feed_the_reverb_after_the_fader() {
        let blocks = 48_000 / 64;
        assert_eq!(tail_energy(|_| {}, blocks), 0.0, "no send, no reverb");
        let wet = tail_energy(|m| { m.track(0).unwrap().set_send_db(0.0); }, blocks);
        assert!(wet > 1e-6, "{wet}");
        let quieter = tail_energy(|m| {
            m.track(0).unwrap().set_send_db(0.0);
            m.track(0).unwrap().set_volume_db(-20.0);
        }, blocks);
        assert!((quieter / wet - 0.01).abs() < 0.002, "follows the fader: {}", quieter / wet);
        let muted = tail_energy(|m| {
            m.track(0).unwrap().set_send_db(0.0);
            m.track(0).unwrap().set_mute(true);
        }, blocks);
        assert_eq!(muted, 0.0);
        let soloed_away = tail_energy(|m| {
            m.track(0).unwrap().set_send_db(0.0);
            m.track(1).unwrap().set_solo(true);
        }, blocks);
        assert_eq!(soloed_away, 0.0);
        let returned_off = tail_energy(|m| {
            m.track(0).unwrap().set_send_db(0.0);
            m.reverb_return().set_mute(true);
        }, blocks);
        assert_eq!(returned_off, 0.0);
    }

    #[test]
    fn track_and_master_inserts_run() {
        use crate::fx::FxKind;
        let (mut g, m) = graph(&[0.5]);
        let slot = &m.master().fx().slots()[0];
        slot.set_kind(Some(FxKind::Eq));
        slot.set_text("lowcut", "1000").unwrap();
        // a constant is pure DC: the master's low cut removes it
        let mut last = 1.0;
        for _ in 0..200 {
            last = run(&mut g, 64).0[63];
        }
        assert!(last.abs() < 1e-3, "{last}");
        assert_eq!(m.track(0).unwrap().fx().first_free(), Some(0));
    }

    #[test]
    fn tracks_are_summed_into_the_master() {
        let (mut g, m) = graph(&[0.5, 0.25]);
        let (l, r) = run(&mut g, 32);
        assert!(l[..32].iter().all(|&x| x == 0.75));
        assert!(r[..32].iter().all(|&x| x == -0.75));
        assert_eq!(l[32], 9.0); // untouched past the block
        assert_eq!(m.track(0).unwrap().take_peaks(), (0.5, 0.5));
        assert_eq!(m.master().take_peaks(), (0.75, 0.75));
    }

    #[test]
    fn mute_solo_volume_and_pan() {
        let (mut g, m) = graph(&[0.5, 0.25]);
        m.track(0).unwrap().set_mute(true);
        run(&mut g, 32); // ramp down
        let (l, _) = run(&mut g, 32);
        assert!(l[..32].iter().all(|&x| x == 0.25));

        m.track(0).unwrap().set_mute(false);
        m.track(0).unwrap().set_solo(true);
        run(&mut g, 32);
        let (l, _) = run(&mut g, 32);
        assert!(l[..32].iter().all(|&x| x == 0.5), "only the soloed track");

        m.track(0).unwrap().set_solo(false);
        m.track(1).unwrap().set_volume_db(crate::mixer::MIN_VOLUME_DB);
        m.track(0).unwrap().set_pan(1.0);
        m.master().set_volume_db(-6.0);
        run(&mut g, 32);
        let (l, r) = run(&mut g, 32);
        assert!(l[..32].iter().all(|&x| x.abs() < 1e-6), "panned hard right");
        let want = -0.5 * crate::mixer::db_to_gain(-6.0);
        assert!(r[..32].iter().all(|&x| (x - want).abs() < 1e-6));
    }

    #[test]
    fn live_midi_follows_the_selection_and_releases_held_notes() {
        let mut g = Graph::new(64);
        for name in ["a", "b"] {
            g.add_track(TrackSetup::new(name, Box::new(TestTone::new(48_000.0)), Sequence::empty()));
        }
        let m = g.freeze();
        g.begin_block();
        g.route_live(&[MidiEvent::note_on(5, 0, 60, 100)], 0, 64);
        assert_eq!(g.tracks[0].events.len(), 1);
        assert!(g.tracks[1].events.is_empty());

        m.select(1);
        g.begin_block();
        g.route_live(&[MidiEvent::note_on(0, 0, 64, 100)], 0, 64);
        assert_eq!(g.tracks[0].events.as_slice(), &[MidiEvent::note_off(0, 0, 60)]);
        assert_eq!(g.tracks[1].events.len(), 1);

        m.select(7); // no such track: the keyboard plays nothing
        g.begin_block();
        g.route_live(&[MidiEvent::note_on(0, 0, 65, 100)], 0, 64);
        assert_eq!(g.tracks[1].events.as_slice(), &[MidiEvent::note_off(0, 0, 64)]);
    }

    #[test]
    fn test_tone_plays_and_releases() {
        let mut t = TestTone::new(48_000.0);
        let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
        t.process(
            &info(4800),
            &[MidiEvent::note_on(100, 0, 69, 127)],
            &mut l,
            &mut r,
        );
        assert!(l[..100].iter().all(|&x| x == 0.0));
        assert!(l.iter().any(|&x| x.abs() > 0.1));

        t.process(
            &info(4800),
            &[MidiEvent::note_off(0, 0, 69)],
            &mut l,
            &mut r,
        );
        // 50 ms release at 48 kHz = 2400 samples, then silence
        assert!(l[3000..].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn master_limiter_keeps_the_output_below_0_dbfs() {
        // Two loud tracks, master fader at +6 dB: far over 0 dBFS unlimited.
        let (mut g, m) = limited_graph(&[0.9, 0.9]);
        m.master().set_volume_db(6.0);
        let mut l = vec![0.0; 64];
        let mut r = vec![0.0; 64];
        for _ in 0..200 {
            g.process(&info(64), &mut l, &mut r);
            let ceiling = 10f32.powf(LIMITER_CEILING_DB / 20.0);
            assert!(l.iter().chain(&r).all(|x| x.abs() <= ceiling + 1e-6));
        }
        assert!(m.master_bus().take_gain_reduction_db() < -6.0);
        // and it still passes a quiet signal untouched once it recovers
        let (mut g, _m) = limited_graph(&[0.1]);
        for _ in 0..10 {
            g.process(&info(64), &mut l, &mut r);
        }
        assert!(l.iter().all(|&x| (x - 0.1).abs() < 1e-3), "{:?}", &l[..4]);
    }

    #[test]
    fn the_limiter_ceiling_follows_the_mixer() {
        let (mut g, m) = limited_graph(&[0.9, 0.9]);
        m.master_bus().set_ceiling_db(-6.0);
        let mut l = vec![0.0; 64];
        let mut r = vec![0.0; 64];
        for _ in 0..50 {
            g.process(&info(64), &mut l, &mut r);
        }
        assert!(l.iter().all(|x| x.abs() <= 0.502), "{:?}", &l[..4]);
        m.master_bus().set_ceiling_db(20.0); // clamped to 0 dBTP
        assert_eq!(m.master_bus().ceiling_db(), 0.0);
    }

    #[test]
    fn many_quiet_tracks_sum_without_rounding_build_up() {
        // one loud track and 59 very quiet ones: in f32 each quiet one is
        // under half a step of the running sum and is lost; in f64 they add
        let levels: Vec<f32> = std::iter::once(0.5).chain(std::iter::repeat_n(1e-8, 59)).collect();
        let (mut g, m) = limited_graph(&levels);
        m.master_bus().set_ceiling_db(0.0);
        let mut l = vec![0.0; 64];
        let mut r = vec![0.0; 64];
        for _ in 0..20 {
            g.process(&info(64), &mut l, &mut r);
        }
        let exact = levels.iter().map(|&x| x as f64).sum::<f64>() as f32;
        let f32_sum = levels.iter().fold(0.0f32, |a, &x| a + x);
        assert_ne!(f32_sum, exact, "pick levels where f32 rounding shows");
        assert_eq!(l[63], exact);
    }

    #[test]
    fn the_loudness_meter_reads_the_master_output_and_resets() {
        let (mut g, m) = limited_graph(&[0.1]);
        let mut l = vec![0.0; 64];
        let mut r = vec![0.0; 64];
        for _ in 0..1_000 {
            g.process(&info(64), &mut l, &mut r);
        }
        // a constant 0.1 is DC, which the K-weighting's high-pass removes:
        // the meter sees only its start, far quieter than its peak says
        let reading = m.master_bus().loudness().reading();
        assert!(reading.integrated.is_some_and(|x| x < -30.0), "{reading:?}");
        // true peak: 0.1 is -20 dBFS; the step at its start rings a little
        // above that between samples, as any band-limited step does
        assert!(reading.true_peak_db.is_some_and(|x| (-20.05..-18.0).contains(&x)), "{reading:?}");
        m.master_bus().loudness().request_reset();
        g.process(&info(64), &mut l, &mut r);
        assert_eq!(m.master_bus().loudness().reading().true_peak_db, None);
    }
}
