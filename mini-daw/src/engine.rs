//! The engine: everything that runs on the audio thread, glued together.
//!
//! Per block it drains control commands, collects live MIDI and sequencer
//! events, runs the graph and advances the clock. The control side talks to
//! it only through a lock-free ring buffer (commands in) and atomics (status
//! out), so the audio thread never waits on a lock.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::event::{EventBuffer, MidiEvent};
use crate::graph::{BlockInfo, Graph};
use crate::sequence::{Sequence, Sequencer};
use crate::transport::Transport;

/// Max events per block (live MIDI plus sequencer). Anything past it is
/// dropped and counted rather than allocated for.
pub const EVENT_CAPACITY: usize = 1024;
const COMMAND_CAPACITY: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Play,
    Stop,
    /// Back to the start of the song.
    Rewind,
    SetTempo(f64),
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
    status: Arc<EngineStatus>,
}

impl EngineHandle {
    /// Queues a command for the next block. Fails only if the queue is full.
    pub fn send(&mut self, cmd: Command) -> Result<(), Command> {
        self.commands
            .push(cmd)
            .map_err(|rtrb::PushError::Full(c)| c)
    }

    pub fn status(&self) -> &Arc<EngineStatus> {
        &self.status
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
    sequencer: Sequencer,
    commands: rtrb::Consumer<Command>,
    status: Arc<EngineStatus>,
    events: EventBuffer,
    steady_time: u64,
    shut_down: bool,
}

impl Engine {
    /// Builds the engine and its control handle. Call before audio starts.
    pub fn new(graph: Graph, transport: Transport, sequence: Sequence) -> (Engine, EngineHandle) {
        let (producer, consumer) = rtrb::RingBuffer::new(COMMAND_CAPACITY);
        let status = Arc::new(EngineStatus::default());
        let engine = Engine {
            graph,
            transport,
            sequencer: Sequencer::new(sequence),
            commands: consumer,
            status: status.clone(),
            events: EventBuffer::with_capacity(EVENT_CAPACITY),
            steady_time: 0,
            shut_down: false,
        };
        engine.publish();
        (
            engine,
            EngineHandle {
                commands: producer,
                status,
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

    fn process_chunk(
        &mut self,
        live: &[MidiEvent],
        live_base: u32,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let frames = out_l.len();
        self.events.clear();

        while let Ok(cmd) = self.commands.pop() {
            self.apply(cmd);
        }
        if self.shut_down {
            out_l.fill(0.0);
            out_r.fill(0.0);
            return;
        }

        for ev in live {
            let offset = ev.offset.saturating_sub(live_base).min(frames as u32 - 1);
            self.events.push(MidiEvent::new(offset, ev.data));
        }

        if self.transport.is_playing() {
            let (b0, b1) = self.transport.block_range(frames);
            let spb = self.transport.samples_per_beat();
            self.sequencer.render(b0, b1, spb, frames, &mut self.events);
        }
        self.events.sort_by_offset();

        let info = self.block_info(frames);
        self.graph
            .process(&info, self.events.as_slice(), out_l, out_r);

        self.transport.advance(frames);
        self.steady_time += frames as u64;
        self.publish();
    }

    fn apply(&mut self, cmd: Command) {
        match cmd {
            Command::Play => self.transport.play(),
            Command::Stop => {
                self.transport.stop();
                self.sequencer.release_all(0, &mut self.events);
            }
            Command::Rewind => {
                self.sequencer.release_all(0, &mut self.events);
                self.transport.locate(0.0);
            }
            Command::SetTempo(bpm) => self.transport.set_tempo(bpm),
            Command::Shutdown => {
                if !self.shut_down {
                    self.transport.stop();
                    // let the nodes hear the note offs before they stop
                    self.sequencer.release_all(0, &mut self.events);
                    if !self.events.is_empty() {
                        let info = self.block_info(1);
                        let (mut l, mut r) = ([0.0f32; 1], [0.0f32; 1]);
                        self.graph
                            .process(&info, self.events.as_slice(), &mut l, &mut r);
                        self.events.clear();
                    }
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
            loop_end_beats: self.sequencer.sequence().length_beats(),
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
            .store(self.events.dropped(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Node, TestTone};
    use std::sync::Mutex;

    fn engine_with(node: Box<dyn Node>, seq: Sequence) -> (Engine, EngineHandle) {
        let mut g = Graph::new(256);
        g.add_node(node, 1.0);
        Engine::new(g, Transport::new(48_000.0, 120.0), seq)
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
        assert!(!e.sequencer.has_active_notes());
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
