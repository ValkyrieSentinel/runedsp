//! MIDI sequence (a looped clip) and the sequencer that plays it against the
//! transport clock.
//!
//! `Sequence` is built off the audio thread (from a MIDI file or the built-in
//! demo). `Sequencer` owns it on the audio thread and, for each block, emits
//! the events that fall inside the block's beat range with their sample
//! offsets. Lookup is a binary search into a sorted list, so a block costs
//! O(log n + events in block) and never allocates.

use crate::event::{EventBuffer, MidiEvent};

/// An event on the timeline, at a position in beats (quarter notes).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeqEvent {
    pub beat: f64,
    pub data: [u8; 3],
}

impl SeqEvent {
    fn is_note_off(&self) -> bool {
        MidiEvent::new(0, self.data).as_note_off().is_some()
    }
}

#[derive(Debug, Clone)]
pub struct Sequence {
    events: Vec<SeqEvent>,
    length_beats: f64,
    /// Tempo found in the source MIDI file, if any.
    file_tempo: Option<f64>,
}

impl Sequence {
    /// Builds a loop of `length_beats`. Events are sorted (note offs before
    /// other events at the same beat, so a retriggered note works). Note offs
    /// at or past the loop end are pulled just inside it so no note hangs over
    /// the loop point; other events past the end are dropped.
    pub fn new(mut events: Vec<SeqEvent>, length_beats: f64) -> Self {
        let length_beats = if length_beats.is_finite() && length_beats > 0.0 {
            length_beats
        } else {
            4.0
        };
        let eps = 1e-9 * length_beats.max(1.0);
        events.retain_mut(|e| {
            if !e.beat.is_finite() || e.beat < 0.0 {
                return false;
            }
            if e.beat >= length_beats {
                if e.is_note_off() {
                    e.beat = length_beats - eps;
                } else {
                    return false;
                }
            }
            true
        });
        events.sort_by(|a, b| {
            a.beat
                .partial_cmp(&b.beat)
                .unwrap()
                .then((!a.is_note_off()).cmp(&!b.is_note_off()))
        });
        Self {
            events,
            length_beats,
            file_tempo: None,
        }
    }

    pub fn empty() -> Self {
        Self::new(Vec::new(), 4.0)
    }

    /// Two bars of a sixteenth-note bass arpeggio, A minor then F major.
    pub fn demo() -> Self {
        let bars: [[u8; 4]; 2] = [[45, 48, 52, 57], [41, 45, 48, 53]];
        let mut events = Vec::new();
        for (bar, notes) in bars.iter().enumerate() {
            for step in 0..16 {
                let beat = bar as f64 * 4.0 + step as f64 * 0.25;
                let key = notes[step % 4] + if step >= 8 { 12 } else { 0 };
                let vel = if step % 4 == 0 { 110 } else { 80 };
                events.push(SeqEvent {
                    beat,
                    data: [0x90, key, vel],
                });
                events.push(SeqEvent {
                    beat: beat + 0.2,
                    data: [0x80, key, 0],
                });
            }
        }
        Self::new(events, 8.0)
    }

    /// Reads a Standard MIDI File (all tracks merged). The loop length is the
    /// last event rounded up to whole 4/4 bars. Files with SMPTE timing are not
    /// supported yet.
    pub fn from_smf(bytes: &[u8]) -> Result<Self, String> {
        use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};

        let smf = Smf::parse(bytes).map_err(|e| format!("not a valid MIDI file: {e}"))?;
        let ppq = match smf.header.timing {
            Timing::Metrical(t) => t.as_int() as f64,
            Timing::Timecode(..) => return Err("SMPTE-timed MIDI files are not supported".into()),
        };
        if ppq <= 0.0 {
            return Err("MIDI file has zero ticks per beat".into());
        }

        let mut events = Vec::new();
        let mut file_tempo = None;
        let mut last_beat: f64 = 0.0;
        for track in &smf.tracks {
            let mut tick: u64 = 0;
            for ev in track {
                tick += ev.delta.as_int() as u64;
                let beat = tick as f64 / ppq;
                match ev.kind {
                    TrackEventKind::Midi { channel, message } => {
                        let ch = channel.as_int();
                        let data = match message {
                            MidiMessage::NoteOn { key, vel } => {
                                [0x90 | ch, key.as_int(), vel.as_int()]
                            }
                            MidiMessage::NoteOff { key, .. } => [0x80 | ch, key.as_int(), 0],
                            MidiMessage::Aftertouch { key, vel } => {
                                [0xA0 | ch, key.as_int(), vel.as_int()]
                            }
                            MidiMessage::Controller { controller, value } => {
                                [0xB0 | ch, controller.as_int(), value.as_int()]
                            }
                            MidiMessage::ProgramChange { program } => {
                                [0xC0 | ch, program.as_int(), 0]
                            }
                            MidiMessage::ChannelAftertouch { vel } => [0xD0 | ch, vel.as_int(), 0],
                            MidiMessage::PitchBend { bend } => {
                                let v = bend.0.as_int();
                                [0xE0 | ch, (v & 0x7F) as u8, (v >> 7) as u8]
                            }
                        };
                        last_beat = last_beat.max(beat);
                        events.push(SeqEvent { beat, data });
                    }
                    TrackEventKind::Meta(MetaMessage::Tempo(us_per_beat))
                        if file_tempo.is_none() && us_per_beat.as_int() > 0 =>
                    {
                        file_tempo = Some(60_000_000.0 / us_per_beat.as_int() as f64);
                    }
                    _ => {}
                }
            }
        }

        let bars = (last_beat / 4.0).ceil().max(1.0);
        // a note off exactly on a bar line still belongs to this bar
        let length = if last_beat > 0.0 && (last_beat / 4.0).fract() == 0.0 {
            last_beat
        } else {
            bars * 4.0
        };
        let mut seq = Self::new(events, length);
        seq.file_tempo = file_tempo;
        Ok(seq)
    }

    pub fn length_beats(&self) -> f64 {
        self.length_beats
    }

    pub fn file_tempo(&self) -> Option<f64> {
        self.file_tempo
    }

    pub fn events(&self) -> &[SeqEvent] {
        &self.events
    }

    /// Events with `start <= beat < end`, within one pass of the loop.
    pub fn events_between(&self, start: f64, end: f64) -> &[SeqEvent] {
        let lo = self.events.partition_point(|e| e.beat < start);
        let hi = self.events.partition_point(|e| e.beat < end);
        &self.events[lo..hi.max(lo)]
    }
}

/// Plays a `Sequence` on the audio thread and remembers which notes it left
/// sounding, so stop and locate can release them.
pub struct Sequencer {
    sequence: Sequence,
    /// One bit per key, per MIDI channel.
    active: [u128; 16],
}

impl Sequencer {
    pub fn new(sequence: Sequence) -> Self {
        Self {
            sequence,
            active: [0; 16],
        }
    }

    pub fn sequence(&self) -> &Sequence {
        &self.sequence
    }

    pub fn has_active_notes(&self) -> bool {
        self.active.iter().any(|&m| m != 0)
    }

    /// Emits the events in the beat range `[b0, b1)` of a block, looping the
    /// sequence, with offsets in samples from the block start.
    pub fn render(
        &mut self,
        b0: f64,
        b1: f64,
        samples_per_beat: f64,
        frames: usize,
        out: &mut EventBuffer,
    ) {
        let len = self.sequence.length_beats;
        if frames == 0
            || b1.partial_cmp(&b0) != Some(std::cmp::Ordering::Greater)
            || self.sequence.events.is_empty()
        {
            return;
        }
        let max_offset = (frames - 1) as f64;
        let mut start = b0;
        // walk the block one loop pass at a time
        while start < b1 {
            let loop_pos = start.rem_euclid(len);
            let seg_end = (start + (len - loop_pos)).min(b1);
            if seg_end <= start {
                break;
            }
            let loop_end = loop_pos + (seg_end - start);
            let base = start - b0;
            for e in self.sequence.events_between(loop_pos, loop_end) {
                let offset = ((base + (e.beat - loop_pos)) * samples_per_beat)
                    .round()
                    .clamp(0.0, max_offset);
                let ev = MidiEvent::new(offset as u32, e.data);
                if out.push(ev) {
                    track(&mut self.active, &ev);
                }
            }
            start = seg_end;
        }
    }

    /// Sends a note off for every note the sequencer left on, at `offset`.
    pub fn release_all(&mut self, offset: u32, out: &mut EventBuffer) {
        for ch in 0..16u8 {
            let mut mask = self.active[ch as usize];
            while mask != 0 {
                let key = mask.trailing_zeros() as u8;
                mask &= mask - 1;
                if out.push(MidiEvent::note_off(offset, ch, key)) {
                    self.active[ch as usize] &= !(1u128 << key);
                }
            }
        }
    }
}

fn track(active: &mut [u128; 16], ev: &MidiEvent) {
    let ch = ev.channel() as usize;
    if let Some((key, _)) = ev.as_note_on() {
        active[ch] |= 1u128 << (key & 0x7F);
    } else if let Some(key) = ev.as_note_off() {
        active[ch] &= !(1u128 << (key & 0x7F));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(beat: f64, data: [u8; 3]) -> SeqEvent {
        SeqEvent { beat, data }
    }

    #[test]
    fn sorting_and_clamping() {
        let seq = Sequence::new(
            vec![
                ev(1.0, [0x90, 60, 100]),
                ev(1.0, [0x80, 60, 0]),
                ev(0.0, [0x90, 62, 100]),
                ev(4.0, [0x80, 62, 0]),   // off at the loop end: pulled inside
                ev(5.0, [0x90, 70, 100]), // on past the end: dropped
            ],
            4.0,
        );
        let e = seq.events();
        assert_eq!(e.len(), 4);
        assert_eq!(e[0].data, [0x90, 62, 100]);
        assert_eq!(e[1].data, [0x80, 60, 0]); // off before on at the same beat
        assert_eq!(e[2].data, [0x90, 60, 100]);
        assert!(e[3].beat < 4.0);
    }

    #[test]
    fn render_offsets_and_loop_wrap() {
        let seq = Sequence::new(vec![ev(0.0, [0x90, 60, 100]), ev(3.5, [0x80, 60, 0])], 4.0);
        let mut s = Sequencer::new(seq);
        let mut out = EventBuffer::with_capacity(16);
        let spb = 100.0; // 100 samples per beat

        // block covering beats 3.0..4.5 (150 samples): the off at 3.5 and the
        // next loop's on at 4.0
        s.render(3.0, 4.5, spb, 150, &mut out);
        let got: Vec<(u32, [u8; 3])> = out.as_slice().iter().map(|e| (e.offset, e.data)).collect();
        assert_eq!(got, vec![(50, [0x80, 60, 0]), (100, [0x90, 60, 100])]);
        assert!(s.has_active_notes());

        out.clear();
        s.release_all(0, &mut out);
        assert_eq!(out.as_slice(), &[MidiEvent::note_off(0, 0, 60)]);
        assert!(!s.has_active_notes());
    }

    #[test]
    fn consecutive_blocks_emit_each_event_once() {
        let mut s = Sequencer::new(Sequence::demo());
        let total_events = s.sequence().events().len();
        let spb = 24_000.0; // 120 bpm at 48 kHz
        let block = 128usize;
        let frames_total = (8.0 * spb) as usize; // exactly one loop
        let mut pos = 0.0;
        let mut done = 0;
        let mut in_first_loop = 0;
        let mut out = EventBuffer::with_capacity(64);
        while done < frames_total {
            let n = block.min(frames_total - done);
            let next = pos + n as f64 / spb;
            out.clear();
            s.render(pos, next, spb, n, &mut out);
            // the clock is a float sum, so the next loop's first event may
            // land on the very last sample; count only the first loop
            in_first_loop += out
                .as_slice()
                .iter()
                .filter(|e| done + (e.offset as usize) < frames_total - 1)
                .count();
            pos = next;
            done += n;
        }
        assert_eq!(in_first_loop, total_events);
        assert_eq!(out.dropped(), 0);
    }

    #[test]
    fn smf_round_trip() {
        use midly::num::{u4, u7, u15, u24, u28};
        use midly::{
            Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind,
        };

        let ch = u4::new(0);
        let track = vec![
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::Tempo(u24::new(500_000))),
            },
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Midi {
                    channel: ch,
                    message: MidiMessage::NoteOn {
                        key: u7::new(60),
                        vel: u7::new(100),
                    },
                },
            },
            TrackEvent {
                delta: u28::new(480),
                kind: TrackEventKind::Midi {
                    channel: ch,
                    message: MidiMessage::NoteOff {
                        key: u7::new(60),
                        vel: u7::new(0),
                    },
                },
            },
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            },
        ];
        let smf = Smf {
            header: Header::new(Format::SingleTrack, Timing::Metrical(u15::new(480))),
            tracks: vec![track],
        };
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();

        let seq = Sequence::from_smf(&bytes).unwrap();
        assert_eq!(seq.file_tempo(), Some(120.0));
        assert_eq!(seq.length_beats(), 4.0);
        assert_eq!(
            seq.events(),
            &[ev(0.0, [0x90, 60, 100]), ev(1.0, [0x80, 60, 0])]
        );

        assert!(Sequence::from_smf(b"not midi").is_err());
    }
}
