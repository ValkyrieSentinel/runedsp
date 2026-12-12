//! The audio graph.
//!
//! Stage 1 keeps it as small as it can be and still be a graph: a list of
//! source nodes (instruments), each rendering into its own preallocated
//! stereo buffer, summed into the master bus. Tracks, a mixer and routing
//! between nodes come later on top of the same `Node` trait.
//!
//! Nodes are added before the engine starts. On the audio thread the graph
//! only calls `process` and never allocates.

use crate::event::MidiEvent;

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

struct Slot {
    node: Box<dyn Node>,
    left: Vec<f32>,
    right: Vec<f32>,
    gain: f32,
}

pub struct Graph {
    slots: Vec<Slot>,
    max_frames: usize,
}

impl Graph {
    pub fn new(max_frames: usize) -> Self {
        Self {
            slots: Vec::new(),
            max_frames: max_frames.max(1),
        }
    }

    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// Adds a source node. Not for the audio thread.
    pub fn add_node(&mut self, node: Box<dyn Node>, gain: f32) {
        self.slots.push(Slot {
            node,
            left: vec![0.0; self.max_frames],
            right: vec![0.0; self.max_frames],
            gain,
        });
    }

    pub fn node_names(&self) -> impl Iterator<Item = &str> {
        self.slots.iter().map(|s| s.node.name())
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Renders one block (at most `max_frames`) into the master outputs.
    pub fn process(
        &mut self,
        info: &BlockInfo,
        events: &[MidiEvent],
        master_l: &mut [f32],
        master_r: &mut [f32],
    ) {
        let n = info
            .frames
            .min(self.max_frames)
            .min(master_l.len())
            .min(master_r.len());
        master_l[..n].fill(0.0);
        master_r[..n].fill(0.0);
        for slot in &mut self.slots {
            let l = &mut slot.left[..n];
            let r = &mut slot.right[..n];
            l.fill(0.0);
            r.fill(0.0);
            slot.node.process(info, events, l, r);
            for i in 0..n {
                master_l[i] += l[i] * slot.gain;
                master_r[i] += r[i] * slot.gain;
            }
        }
    }

    pub fn shutdown(&mut self) {
        for slot in &mut self.slots {
            slot.node.shutdown();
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

    #[test]
    fn nodes_are_summed_with_gain() {
        let mut g = Graph::new(64);
        g.add_node(Box::new(Const(0.5)), 1.0);
        g.add_node(Box::new(Const(0.25)), 2.0);
        let (mut l, mut r) = (vec![9.0; 64], vec![9.0; 64]);
        g.process(&info(32), &[], &mut l, &mut r);
        assert!(l[..32].iter().all(|&x| x == 1.0));
        assert!(r[..32].iter().all(|&x| x == -1.0));
        assert_eq!(l[32], 9.0); // untouched past the block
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
}
