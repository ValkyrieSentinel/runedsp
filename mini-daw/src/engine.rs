//! The engine: everything that runs on the audio thread, glued together.
//!
//! Per block it drains control commands, hands live MIDI to the selected
//! track and each clip's events to its track, runs the graph (tracks and
//! mixer) and advances the clock. The control side talks to it only through
//! a lock-free ring buffer (commands in) and atomics (status and mixer out),
//! so the audio thread never waits on a lock.
//!
//! The window's keyboard sends notes through a queue of its own; they join
//! the live MIDI at the start of the next block.
//!
//! Two more lock-free queues carry clips: recorded notes go out to the
//! control side while a take is running, and new clips come in (the old clip
//! goes back out, so it is freed off the audio thread).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::event::{EventBuffer, MidiEvent};
use crate::graph::{BlockInfo, Graph, NewTrack};
use crate::mixer::Mixer;
use crate::sequence::{SeqEvent, Sequence};
use crate::transport::Transport;

pub use crate::graph::EVENT_CAPACITY;
const COMMAND_CAPACITY: usize = 256;
/// Recorded events the control side has not collected yet.
const RECORD_CAPACITY: usize = 8192;
const CLIP_CAPACITY: usize = 16;
/// Tracks waiting to be added at once.
const NEW_TRACK_CAPACITY: usize = 4;
/// Notes from the window's keyboard waiting for the next block.
const NOTE_CAPACITY: usize = 256;

/// A new clip for a track, on its way to the audio thread (or the old clip
/// on its way back).
pub struct ClipSwap {
    pub track: usize,
    pub clip: Box<Sequence>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Play,
    Stop,
    /// Back to the start of the song.
    Rewind,
    /// To a song position, in beats (negative counts as 0).
    Locate(f64),
    SetTempo(f64),
    /// Start or stop sending live MIDI, with its song position, to the
    /// control side (see `EngineHandle::take_recorded`). Only what comes in
    /// while the transport plays is recorded.
    Record(bool),
    /// Stops processing for good. The engine releases notes and shuts its
    /// nodes down on the audio thread, then outputs silence.
    Shutdown,
}

/// Engine state the control side can read at any time.
#[derive(Default)]
pub struct EngineStatus {
    playing: AtomicBool,
    position_beats: AtomicU64,
    tempo: AtomicU64,
    steady_time: AtomicU64,
    dropped_events: AtomicU64,
    stopped: AtomicBool,
}

impl EngineStatus {
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }
    pub fn position_beats(&self) -> f64 {
        f64::from_bits(self.position_beats.load(Ordering::Relaxed))
    }
    pub fn tempo(&self) -> f64 {
        f64::from_bits(self.tempo.load(Ordering::Relaxed))
    }
    pub fn steady_time(&self) -> u64 {
        self.steady_time.load(Ordering::Relaxed)
    }
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events.load(Ordering::Relaxed)
    }
    /// True once the engine has handled `Command::Shutdown`.
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

/// The control side's end: send commands, read status.
pub struct EngineHandle {
    commands: rtrb::Producer<Command>,
    recorded: rtrb::Consumer<SeqEvent>,
    clips: rtrb::Producer<ClipSwap>,
    old_clips: rtrb::Consumer<ClipSwap>,
    notes: rtrb::Producer<[u8; 3]>,
    new_tracks: rtrb::Producer<NewTrack>,
    max_frames: usize,
    status: Arc<EngineStatus>,
    mixer: Arc<Mixer>,
}

impl EngineHandle {
    /// Queues a command for the next block. Fails only if the queue is full.
    pub fn send(&mut self, cmd: Command) -> Result<(), Command> {
        self.commands
            .push(cmd)
            .map_err(|rtrb::PushError::Full(c)| c)
    }

    /// Plays a MIDI message (a note on or off) as if it came in live, on the
    /// selected track, from the next block on. Recorded like live MIDI too.
    /// Fails only if the queue is full.
    pub fn send_midi(&mut self, data: [u8; 3]) -> Result<(), [u8; 3]> {
        self.notes.push(data).map_err(|rtrb::PushError::Full(d)| d)
    }

    pub fn status(&self) -> &Arc<EngineStatus> {
        &self.status
    }

    /// Moves what was recorded since the last call into `out`, in order.
    /// Beats are song positions.
    pub fn take_recorded(&mut self, out: &mut Vec<SeqEvent>) {
        while let Ok(e) = self.recorded.pop() {
            out.push(e);
        }
    }

    /// Gives a track a new clip from the next block on. Fails (handing the
    /// clip back) only if the queue is full. Frees old clips that came back.
    pub fn set_clip(&mut self, track: usize, clip: Sequence) -> Result<(), Sequence> {
        self.free_old_clips();
        self.clips
            .push(ClipSwap { track, clip: Box::new(clip) })
            .map_err(|rtrb::PushError::Full(c)| *c.clip)
    }

    /// The engine's largest block, for building a `NewTrack`.
    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// True if `add_track` has room right now.
    pub fn can_add_track(&self) -> bool {
        self.new_tracks.slots() > 0
    }

    /// Adds a track to the running engine from the next block on. Its strip
    /// must already be in the mixer (`Mixer::add_track`), at the index the
    /// track will get. Fails only if the queue is full.
    // handed back whole on purpose: boxing it would free the box on the
    // audio thread, which must not free memory
    #[allow(clippy::result_large_err)]
    pub fn add_track(&mut self, t: NewTrack) -> Result<(), NewTrack> {
        self.new_tracks.push(t).map_err(|rtrb::PushError::Full(t)| t)
    }

    /// Drops the clips the audio thread has finished with.
    pub fn free_old_clips(&mut self) {
        while self.old_clips.pop().is_ok() {}
    }

    /// Faders, pans, mutes, solos, meters and which track the keyboard plays.
    pub fn mixer(&self) -> &Arc<Mixer> {
        &self.mixer
    }

    /// Sends `Shutdown` and waits (sleeping, on the control thread) until the
    /// audio thread has handled it. Returns false on timeout, for example if
    /// the audio backend is no longer calling the engine.
    pub fn shutdown(&mut self, timeout: std::time::Duration) -> bool {
        let start = std::time::Instant::now();
        while self.send(Command::Shutdown).is_err() {
            if start.elapsed() > timeout {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        while !self.status.is_stopped() {
            if start.elapsed() > timeout {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        true
    }
}

pub struct Engine {
    graph: Graph,
    transport: Transport,

    commands: rtrb::Consumer<Command>,
    recorded: rtrb::Producer<SeqEvent>,
    recording: bool,
    clips: rtrb::Consumer<ClipSwap>,
    old_clips: rtrb::Producer<ClipSwap>,
    notes: rtrb::Consumer<[u8; 3]>,
    new_tracks: rtrb::Consumer<NewTrack>,
    /// Live MIDI with the window's notes merged in; reserved up front.
    merged: EventBuffer,
    status: Arc<EngineStatus>,
    steady_time: u64,
    shut_down: bool,
}

impl Engine {
    /// Builds the engine and its control handle. Call before audio starts.
    pub fn new(mut graph: Graph, transport: Transport) -> (Engine, EngineHandle) {
        let (producer, consumer) = rtrb::RingBuffer::new(COMMAND_CAPACITY);
        let (rec_tx, rec_rx) = rtrb::RingBuffer::new(RECORD_CAPACITY);
        let (clip_tx, clip_rx) = rtrb::RingBuffer::new(CLIP_CAPACITY);
        let (old_tx, old_rx) = rtrb::RingBuffer::new(CLIP_CAPACITY);
        let (note_tx, note_rx) = rtrb::RingBuffer::new(NOTE_CAPACITY);
        let (track_tx, track_rx) = rtrb::RingBuffer::new(NEW_TRACK_CAPACITY);
        let max_frames = graph.max_frames();
        let status = Arc::new(EngineStatus::default());
        let mixer = graph.freeze();
        let engine = Engine {
            graph,
            transport,
            commands: consumer,
            recorded: rec_tx,
            recording: false,
            clips: clip_rx,
            old_clips: old_tx,
            notes: note_rx,
            new_tracks: track_rx,
            merged: EventBuffer::with_capacity(EVENT_CAPACITY + NOTE_CAPACITY),
            status: status.clone(),
            steady_time: 0,
            shut_down: false,
        };
        engine.publish();
        (
            engine,
            EngineHandle {
                commands: producer,
                recorded: rec_rx,
                clips: clip_tx,
                old_clips: old_rx,
                notes: note_tx,
                new_tracks: track_tx,
                max_frames,
                status,
                mixer,
            },
        )
    }

    pub fn max_frames(&self) -> usize {
        self.graph.max_frames()
    }

    pub fn transport(&self) -> &Transport {
        &self.transport
    }

    /// Renders one backend block of any length. `live` holds incoming MIDI
    /// with offsets relative to this block, sorted by offset. Blocks longer
    /// than the graph's `max_frames` are split.
    pub fn process(&mut self, live: &[MidiEvent], out_l: &mut [f32], out_r: &mut [f32]) {
        if self.notes.is_empty() {
            self.process_live(live, out_l, out_r);
            return;
        }
        // the window's notes go first, at the start of the block
        let mut merged = std::mem::replace(&mut self.merged, EventBuffer::with_capacity(0));
        merged.clear();
        while let Ok(data) = self.notes.pop() {
            merged.push(MidiEvent::new(0, data));
        }
        for ev in live {
            merged.push(*ev);
        }
        merged.sort_by_offset();
        self.process_live(merged.as_slice(), out_l, out_r);
        self.merged = merged;
    }

    fn process_live(&mut self, live: &[MidiEvent], out_l: &mut [f32], out_r: &mut [f32]) {
        let total = out_l.len().min(out_r.len());
        let chunk = self.graph.max_frames();
        let mut done = 0;
        let mut live_idx = 0;
        while done < total {
            let n = chunk.min(total - done);
            let end = (done + n) as u32;
            let live_start = live_idx;
            while live_idx < live.len() && live[live_idx].offset < end {
                live_idx += 1;
            }
            self.process_chunk(
                &live[live_start..live_idx],
                done as u32,
                &mut out_l[done..done + n],
                &mut out_r[done..done + n],
            );
            done += n;
        }
    }

    /// Puts the tracks the control side added in place.
    fn take_new_tracks(&mut self) {
        while let Ok(t) = self.new_tracks.pop() {
            if let Err(t) = self.graph.push_track(t) {
                // no room: the control side checks first, so this does not
                // happen; leak it rather than free it on the audio thread
                std::mem::forget(t);
            }
        }
    }

    fn process_chunk(
        &mut self,
        live: &[MidiEvent],
        live_base: u32,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let frames = out_l.len();
        self.graph.begin_block();

        while let Ok(cmd) = self.commands.pop() {
            self.apply(cmd);
        }
        if self.shut_down {
            out_l.fill(0.0);
            out_r.fill(0.0);
            return;
        }

        self.take_new_tracks();
        while let Ok(mut swap) = self.clips.pop() {
            if swap.track >= self.graph.len() {
                // the clip for a track added just now can be seen before the
                // track itself: the track is in its queue by now
                self.take_new_tracks();
            }
            self.graph.swap_clip(swap.track, &mut swap.clip);
            if let Err(rtrb::PushError::Full(old)) = self.old_clips.push(swap) {
                // nobody is collecting: leak it rather than free it here
                std::mem::forget(old);
            }
        }

        self.graph.route_live(live, live_base, frames);

        if self.recording && self.transport.is_playing() {
            let pos = self.transport.position_beats();
            let bps = self.transport.beats_per_sample();
            for ev in live {
                let beat = pos + ev.offset.saturating_sub(live_base) as f64 * bps;
                // a full queue drops the event; the control side drains often
                let _ = self.recorded.push(SeqEvent { beat, data: ev.data });
            }
        }

        if self.transport.is_playing() {
            let (b0, b1) = self.transport.block_range(frames);
            let spb = self.transport.samples_per_beat();
            self.graph.render_clips(b0, b1, spb, frames);
        }

        let info = self.block_info(frames);
        self.graph.process(&info, out_l, out_r);

        self.transport.advance(frames);
        self.steady_time += frames as u64;
        self.publish();
    }

    fn apply(&mut self, cmd: Command) {
        match cmd {
            Command::Play => self.transport.play(),
            Command::Stop => {
                self.transport.stop();
                self.graph.release_clips();
            }
            Command::Rewind => {
                self.graph.release_clips();
                self.transport.locate(0.0);
            }
            Command::Locate(beats) => {
                self.graph.release_clips();
                self.transport.locate(beats);
            }
            Command::SetTempo(bpm) => self.transport.set_tempo(bpm),
            Command::Record(on) => self.recording = on,
            Command::Shutdown => {
                if !self.shut_down {
                    self.transport.stop();
                    // let the nodes hear the note offs before they stop
                    self.graph.release_all();
                    let info = self.block_info(1);
                    let (mut l, mut r) = ([0.0f32; 1], [0.0f32; 1]);
                    self.graph.process(&info, &mut l, &mut r);
                    self.graph.begin_block();
                    self.graph.shutdown();
                    self.shut_down = true;
                    self.publish();
                    self.status.stopped.store(true, Ordering::Release);
                }
            }
        }
    }

    fn block_info(&self, frames: usize) -> BlockInfo {
        let t = &self.transport;
        BlockInfo {
            frames,
            sample_rate: t.sample_rate(),
            steady_time: self.steady_time,
            playing: t.is_playing(),
            tempo: t.tempo(),
            song_pos_beats: t.position_beats(),
            song_pos_seconds: t.position_seconds(),
            bar_start_beats: t.bar_start_beats(),
            bar_number: (t.bar_beat().0 - 1) as i32,
            beats_per_bar: t.beats_per_bar(),
            loop_end_beats: self.graph.longest_clip_beats(),
        }
    }

    fn publish(&self) {
        let s = &self.status;
        s.playing
            .store(self.transport.is_playing(), Ordering::Relaxed);
        s.position_beats
            .store(self.transport.position_beats().to_bits(), Ordering::Relaxed);
        s.tempo
            .store(self.transport.tempo().to_bits(), Ordering::Relaxed);
        s.steady_time.store(self.steady_time, Ordering::Relaxed);
        s.dropped_events
            .store(self.graph.dropped_events(), Ordering::Relaxed);
    }
}

/// Makes the CPU treat denormal floats (tiny values left in filter and echo
/// tails after a long silence) as zero on this thread. Without it those
/// values make the math many times slower and the audio crackles. Cheap, so
/// it is simply set at the start of every callback.
#[inline]
pub fn flush_denormals_to_zero() {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        // MXCSR: FTZ (bit 15) and DAZ (bit 6)
        let mut csr: u32 = 0;
        std::arch::asm!("stmxcsr [{}]", in(reg) &mut csr, options(nostack));
        let want = csr | 0x8040;
        if want != csr {
            std::arch::asm!("ldmxcsr [{}]", in(reg) &want, options(nostack));
        }
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        // FPCR.FZ (bit 24)
        let fpcr: u64;
        std::arch::asm!("mrs {}, fpcr", out(reg) fpcr, options(nomem, nostack));
        if fpcr & (1 << 24) == 0 {
            std::arch::asm!("msr fpcr, {}", in(reg) fpcr | (1 << 24), options(nomem, nostack));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Node, TestTone, TrackSetup};
    use crate::sequence::Sequence;
    use std::sync::Mutex;

    fn engine_with(node: Box<dyn Node>, seq: Sequence) -> (Engine, EngineHandle) {
        let mut g = Graph::new(256);
        g.add_track(TrackSetup::new("test", node, seq));
        Engine::new(g, Transport::new(48_000.0, 120.0))
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn silent_until_play_then_sound_then_silent_after_stop() {
        let (mut e, mut h) = engine_with(Box::new(TestTone::new(48_000.0)), Sequence::demo());
        let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);

        e.process(&[], &mut l, &mut r);
        assert_eq!(rms(&l), 0.0);
        assert_eq!(h.status().position_beats(), 0.0);

        h.send(Command::Play).unwrap();
        e.process(&[], &mut l, &mut r);
        assert!(rms(&l) > 0.01);
        assert!(h.status().is_playing());
        assert!((h.status().position_beats() - 0.2).abs() < 1e-9); // 0.1 s at 120 bpm

        h.send(Command::Stop).unwrap();
        e.process(&[], &mut l, &mut r); // note offs + release tail
        e.process(&[], &mut l, &mut r);
        assert_eq!(rms(&l), 0.0);
        assert!(!h.status().is_playing());
        assert!(!e.graph.has_active_clip_notes());
    }

    #[test]
    fn locate_moves_the_song_position() {
        let (mut e, mut h) = engine_with(Box::new(TestTone::new(48_000.0)), Sequence::demo());
        let (mut l, mut r) = (vec![0.0; 480], vec![0.0; 480]);
        h.send(Command::Locate(8.0)).unwrap();
        e.process(&[], &mut l, &mut r);
        assert_eq!(h.status().position_beats(), 8.0); // stopped: stays there
        h.send(Command::Locate(-3.0)).unwrap();
        e.process(&[], &mut l, &mut r);
        assert_eq!(h.status().position_beats(), 0.0);
    }

    #[test]
    fn notes_from_the_window_play_like_live_midi() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let down = Arc::new(AtomicBool::new(false));
        let (mut e, mut h) = engine_with(Box::new(Recorder(log.clone(), down)), Sequence::empty());
        let (mut l, mut r) = (vec![0.0; 128], vec![0.0; 128]);
        h.send_midi([0x90, 64, 90]).unwrap();
        e.process(&[MidiEvent::note_on(10, 0, 60, 100)], &mut l, &mut r);
        h.send_midi([0x80, 64, 0]).unwrap();
        e.process(&[], &mut l, &mut r);
        let log = log.lock().unwrap();
        let got: Vec<(u64, [u8; 3])> = log.iter().map(|(t, ev)| (*t, ev.data)).collect();
        assert_eq!(got, vec![(0, [0x90, 64, 90]), (10, [0x90, 60, 100]), (128, [0x80, 64, 0])]);
    }

    #[test]
    fn live_midi_plays_while_stopped_and_large_blocks_are_split() {
        let (mut e, _h) = engine_with(Box::new(TestTone::new(48_000.0)), Sequence::empty());
        // 1000-frame backend block, graph max is 256: four chunks
        let (mut l, mut r) = (vec![0.0; 1000], vec![0.0; 1000]);
        e.process(&[MidiEvent::note_on(600, 0, 69, 127)], &mut l, &mut r);
        assert!(l[..600].iter().all(|&x| x == 0.0));
        assert!(l[601..].iter().any(|&x| x != 0.0));
    }

    /// A node that records what it was given.
    struct Recorder(Arc<Mutex<Vec<(u64, MidiEvent)>>>, Arc<AtomicBool>);
    impl Node for Recorder {
        fn name(&self) -> &str {
            "recorder"
        }
        fn process(
            &mut self,
            info: &BlockInfo,
            events: &[MidiEvent],
            _: &mut [f32],
            _: &mut [f32],
        ) {
            let mut log = self.0.lock().unwrap();
            for e in events {
                log.push((info.steady_time + e.offset as u64, *e));
            }
        }
        fn shutdown(&mut self) {
            self.1.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn sequencer_events_land_on_the_right_samples_and_shutdown_releases() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let down = Arc::new(AtomicBool::new(false));
        let seq = Sequence::new(
            vec![
                crate::sequence::SeqEvent {
                    beat: 1.0,
                    data: [0x90, 60, 100],
                },
                crate::sequence::SeqEvent {
                    beat: 3.0,
                    data: [0x80, 60, 0],
                },
            ],
            4.0,
        );
        let (mut e, mut h) = engine_with(Box::new(Recorder(log.clone(), down.clone())), seq);
        h.send(Command::Play).unwrap();
        let (mut l, mut r) = (vec![0.0; 128], vec![0.0; 128]);
        // 2 beats at 120 bpm / 48 kHz = 48000 samples; stop at 2.5 beats
        for _ in 0..(60_000 / 128) {
            e.process(&[], &mut l, &mut r);
        }
        assert!(h.shutdown_now_for_test(&mut e));
        let log = log.lock().unwrap();
        // beat 1 at 120 bpm / 48 kHz is sample 24000
        assert_eq!(log[0].0, 24_000);
        assert_eq!(log[0].1.as_note_on(), Some((60, 100)));
        // the note was still on when we shut down, so a note off was sent
        assert_eq!(log.last().unwrap().1.as_note_off(), Some(60));
        assert!(down.load(Ordering::SeqCst));
        assert!(h.status().is_stopped());
    }

    #[test]
    fn records_live_notes_with_song_positions_then_plays_the_take() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let down = Arc::new(AtomicBool::new(false));
        let (mut e, mut h) = engine_with(Box::new(Recorder(log.clone(), down.clone())), Sequence::empty());
        let (mut l, mut r) = (vec![0.0; 1000], vec![0.0; 1000]);

        // not playing yet: heard, but not recorded
        h.send(Command::Record(true)).unwrap();
        e.process(&[MidiEvent::note_on(10, 0, 50, 90)], &mut l, &mut r);
        let mut got = Vec::new();
        h.take_recorded(&mut got);
        assert!(got.is_empty());

        h.send(Command::Play).unwrap();
        e.process(&[], &mut l, &mut r); // beats 0 .. 1000 samples
        e.process(&[MidiEvent::note_on(500, 0, 60, 100), MidiEvent::note_off(900, 0, 60)], &mut l, &mut r);
        h.send(Command::Record(false)).unwrap();
        e.process(&[MidiEvent::note_on(0, 0, 62, 100)], &mut l, &mut r);
        h.take_recorded(&mut got);
        assert_eq!(got.len(), 2);
        assert!((got[0].beat - 1500.0 / 24_000.0).abs() < 1e-9);
        assert_eq!(got[0].data, [0x90, 60, 100]);
        assert!((got[1].beat - 1900.0 / 24_000.0).abs() < 1e-9);

        // the take becomes the track's clip and plays from the next block
        let clip = Sequence::from_take(&got, 0.0, 1.0, 4.0, Some(0.25));
        h.set_clip(0, clip).unwrap();
        h.send(Command::Rewind).unwrap();
        log.lock().unwrap().clear();
        e.process(&[], &mut l, &mut r);
        let first = log.lock().unwrap().iter().find(|(_, ev)| ev.as_note_on().is_some()).copied();
        assert_eq!(first.map(|(_, ev)| ev.data), Some([0x90, 60, 100])); // quantized to beat 0
        assert_eq!(e.graph.longest_clip_beats(), 4.0);
        h.free_old_clips();
    }

    impl EngineHandle {
        /// Shutdown helper for tests where the "audio thread" is this thread.
        fn shutdown_now_for_test(&mut self, e: &mut Engine) -> bool {
            self.send(Command::Shutdown).unwrap();
            let (mut l, mut r) = (vec![0.0; 16], vec![0.0; 16]);
            e.process(&[], &mut l, &mut r);
            self.status.is_stopped()
        }
    }
}