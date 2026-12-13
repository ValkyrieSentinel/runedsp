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

/// Single step inside a 16-step pattern.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StepCell {
    pub active: bool,
    pub note: u8,
    pub velocity: u8,
    pub gate_beats: f64,
}

impl StepCell {
    pub const fn off(note: u8) -> Self {
        Self {
            active: false,
            note,
            velocity: 100,
            gate_beats: 0.2,
        }
    }
}

/// 16-step pattern with quick rhythmic fill helpers.
#[derive(Debug, Clone)]
pub struct Pattern16 {
    pub steps: [StepCell; 16],
    pub step_beats: f64,
}

impl Pattern16 {
    pub fn new(default_note: u8, step_beats: f64) -> Self {
        let step_beats = if step_beats.is_finite() && step_beats > 0.0 {
            step_beats
        } else {
            0.25
        };
        Self {
            steps: [StepCell::off(default_note); 16],
            step_beats,
        }
    }

    pub fn clear(&mut self) {
        for s in &mut self.steps {
            s.active = false;
        }
    }

    /// Four-on-the-floor on quarter steps (0, 4, 8, 12).
    pub fn four_on_the_floor(&mut self, note: u8, velocity: u8) {
        self.clear();
        for i in (0..16).step_by(4) {
            self.steps[i] = StepCell {
                active: true,
                note,
                velocity: velocity.clamp(1, 127),
                gate_beats: (self.step_beats * 0.75).max(0.02),
            };
        }
    }

    /// Danger-kick pattern: 4/4 + double punch at steps 14 and 15.
    pub fn danger_kick(&mut self, note: u8) {
        self.four_on_the_floor(note, 112);
        self.steps[0].velocity = 127;
        self.steps[14] = StepCell {
            active: true,
            note,
            velocity: 96,
            gate_beats: (self.step_beats * 0.55).max(0.02),
        };
        self.steps[15] = StepCell {
            active: true,
            note,
            velocity: 120,
            gate_beats: (self.step_beats * 0.55).max(0.02),
        };
    }

    /// Fills a tail roll starting at `start_step` (0..16) with rising velocity.
    pub fn tail_roll(&mut self, start_step: usize, note: u8) {
        let start = start_step.min(16);
        let span = (16 - start).max(1) as f32;
        for (offset, i) in (start..16).enumerate() {
            let vel = (85.0 + 42.0 * (offset as f32 / span)).round().clamp(1.0, 127.0) as u8;
            self.steps[i] = StepCell {
                active: true,
                note,
                velocity: vel,
                gate_beats: (self.step_beats * 0.5).max(0.02),
            };
        }
    }

    /// Converts the pattern into a looping `Sequence` of `length_beats`.
    pub fn to_sequence(&self, channel: u8, length_beats: f64) -> Sequence {
        let ch = channel & 0x0F;
        let len = if length_beats.is_finite() && length_beats > 0.0 {
            length_beats
        } else {
            4.0
        };
        let mut events = Vec::new();
        for (i, step) in self.steps.iter().enumerate() {
            if !step.active {
                continue;
            }
            let beat = i as f64 * self.step_beats;
            if beat >= len {
                break;
            }
            let key = step.note & 0x7F;
            let vel = step.velocity.clamp(1, 127);
            events.push(SeqEvent {
                beat,
                data: [0x90 | ch, key, vel],
            });
            let gate = if step.gate_beats.is_finite() && step.gate_beats > 0.0 {
                step.gate_beats
            } else {
                self.step_beats * 0.5
            };
            let off_beat = (beat + gate).min(len - 1e-6).max(beat + 1e-6);
            events.push(SeqEvent {
                beat: off_beat,
                data: [0x80 | ch, key, 0],
            });
        }
        Sequence::new(events, len)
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

    /// One-bar D-minor darkwave + danger sketch (124 BPM).
    pub fn darkwave_danger_clip(part: &str) -> Option<Self> {
        let mut pat = Pattern16::new(38, 0.25);
        match part {
            "kick" => {
                pat.danger_kick(36);
            }
            "bass" => {
                // D2 (38), Bb1 (34), G1 (31), A1 (33)
                let notes: &[(usize, u8, u8, f64)] = &[
                    (0, 38, 122, 0.35),
                    (2, 38, 95, 0.20),
                    (4, 34, 120, 0.35),
                    (6, 34, 92, 0.20),
                    (8, 31, 120, 0.35),
                    (10, 31, 95, 0.20),
                    (12, 33, 116, 0.30),
                    (14, 33, 104, 0.18),
                    (15, 33, 115, 0.18),
                ];
                for &(idx, note, velocity, gate_beats) in notes {
                    pat.steps[idx] = StepCell {
                        active: true,
                        note,
                        velocity,
                        gate_beats,
                    };
                }
            }
            "lead" => {
                // Cold D-minor line with tense Ab4 (68) on step 14
                let notes: &[(usize, u8, u8, f64)] = &[
                    (0, 62, 108, 0.22), // D4
                    (1, 69, 82, 0.18),  // A4
                    (2, 65, 90, 0.25),  // F4
                    (4, 70, 102, 0.22), // Bb4
                    (5, 69, 78, 0.18),  // A4
                    (6, 67, 88, 0.25),  // G4
                    (8, 67, 102, 0.22), // G4
                    (9, 62, 82, 0.18),  // D4
                    (10, 64, 90, 0.25), // E4
                    (12, 69, 108, 0.22), // A4
                    (13, 70, 96, 0.18), // Bb4
                    (14, 68, 110, 0.28), // Ab4
                ];
                for &(idx, note, velocity, gate_beats) in notes {
                    pat.steps[idx] = StepCell {
                        active: true,
                        note,
                        velocity,
                        gate_beats,
                    };
                }
            }
            _ => return None,
        }
        let mut seq = pat.to_sequence(0, 4.0);
        seq.file_tempo = Some(124.0);
        Some(seq)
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

    /// A built-in demo clip by name (see `DEMO_CLIPS`): two bars in A minor
    /// then F major, made to be played together.
    pub fn demo_clip(name: &str) -> Option<Self> {
        let chords: [[u8; 3]; 2] = [[57, 60, 64], [53, 57, 60]];
        let roots = [33u8, 29];
        let mut events = Vec::new();
        let mut note = |beat: f64, len: f64, key: u8, vel: u8| {
            events.push(SeqEvent {
                beat,
                data: [0x90, key, vel],
            });
            events.push(SeqEvent {
                beat: beat + len,
                data: [0x80, key, 0],
            });
        };
        match name {
            "arp" => return Some(Self::demo()),
            "bass" => {
                for (bar, root) in roots.iter().enumerate() {
                    for step in 0..8 {
                        let beat = bar as f64 * 4.0 + step as f64 * 0.5;
                        let key = root + if step % 4 == 3 { 12 } else { 0 };
                        note(beat, 0.4, key, if step % 2 == 0 { 115 } else { 90 });
                    }
                }
            }
            "pad" => {
                for (bar, chord) in chords.iter().enumerate() {
                    for key in chord {
                        note(bar as f64 * 4.0, 3.9, *key, 80);
                    }
                }
            }
            "kick" => return Self::darkwave_danger_clip("kick"),
            "danger-bass" => return Self::darkwave_danger_clip("bass"),
            "danger-lead" => return Self::darkwave_danger_clip("lead"),
            _ => return None,
        }
        Some(Self::new(events, 8.0))
    }

    /// Reads a Standard MIDI File (all tracks merged). The loop length is the
    /// last event rounded up to whole 4/4 bars. Files with SMPTE timing are not
    /// supported yet.
    pub fn from_smf(bytes: &[u8]) -> Result<Self, String> {
        let smf = SmfData::parse(bytes)?;
        let events = smf.events.iter().map(|(_, e)| *e).collect();
        let mut seq = Self::new(events, smf.length);
        seq.file_tempo = smf.tempo;
        Ok(seq)
    }

    /// Reads a Standard MIDI File as separate parts, one per track that holds
    /// notes or other channel messages. A single-track file that uses several
    /// MIDI channels is split by channel instead. All parts share the same
    /// loop length so they stay in step.
    pub fn smf_parts(bytes: &[u8]) -> Result<Vec<MidiPart>, String> {
        let smf = SmfData::parse(bytes)?;
        let mut tracks: Vec<usize> = smf.events.iter().map(|(t, _)| *t).collect();
        tracks.sort_unstable();
        tracks.dedup();
        let mut channels: Vec<u8> = smf.events.iter().map(|(_, e)| e.data[0] & 0x0F).collect();
        channels.sort_unstable();
        channels.dedup();

        let mut parts = Vec::new();
        let mut add = |name: String, pick: &dyn Fn(usize, &SeqEvent) -> bool| {
            let events: Vec<SeqEvent> = smf
                .events
                .iter()
                .filter(|(t, e)| pick(*t, e))
                .map(|(_, e)| *e)
                .collect();
            let mut sequence = Self::new(events, smf.length);
            sequence.file_tempo = smf.tempo;
            parts.push(MidiPart { name, sequence });
        };
        if tracks.len() > 1 {
            for t in tracks {
                let name = smf.names.get(t).cloned().flatten();
                let name = name.unwrap_or_else(|| format!("track {}", t + 1));
                add(name, &|tr, _| tr == t);
            }
        } else if channels.len() > 1 {
            for c in channels {
                add(format!("channel {}", c + 1), &|_, e| e.data[0] & 0x0F == c);
            }
        } else {
            let name = tracks
                .first()
                .and_then(|t| smf.names.get(*t).cloned().flatten())
                .unwrap_or_else(|| "midi".to_string());
            add(name, &|_, _| true);
        }
        Ok(parts)
    }

    /// Turns what was played live into a clip. `events` are (song beat,
    /// message) as they came in between `start` and `end`. The clip is made
    /// of whole `unit`s (pass the song's loop length, so the take stays in
    /// step with the other clips when it loops, or 4 for bars): it starts at
    /// the unit where the take started and runs to the end of the unit `end`
    /// falls in (at least one). Notes still held at the end are ended there. With
    /// `grid` (in beats, 0.25 for sixteenths) each note's start is moved to
    /// the nearest grid line and its end moves with it, so lengths are kept.
    pub fn from_take(events: &[SeqEvent], start: f64, end: f64, unit: f64, grid: Option<f64>) -> Self {
        let unit = if unit.is_finite() && unit > 0.0 { unit } else { 4.0 };
        let origin = (start / unit).floor().max(0.0) * unit;
        let length = (((end - origin) / unit).ceil() * unit).max(unit);
        let mut out: Vec<SeqEvent> = Vec::with_capacity(events.len());
        // per channel and key: index of the open note on in `out`, and how far
        // its start moved
        let mut open: Vec<(u8, u8, f64)> = Vec::new();
        for e in events {
            let mut beat = e.beat - origin;
            if !beat.is_finite() || beat < 0.0 || beat >= length {
                continue;
            }
            let ch = e.data[0] & 0x0F;
            let ev = MidiEvent::new(0, e.data);
            if let Some((key, _)) = ev.as_note_on() {
                let mut shift = 0.0;
                if let Some(g) = grid.filter(|g| *g > 0.0) {
                    let snapped = ((beat / g).round() * g).min(length - g);
                    shift = snapped - beat;
                    beat = snapped.max(0.0);
                }
                open.retain(|(c, k, _)| !(*c == ch && *k == key));
                open.push((ch, key, shift));
            } else if let Some(key) = ev.as_note_off() {
                if let Some(i) = open.iter().position(|(c, k, _)| *c == ch && *k == key) {
                    let (_, _, shift) = open.swap_remove(i);
                    beat = (beat + shift).clamp(0.0, length);
                } else {
                    continue; // its note on came before the take
                }
            }
            out.push(SeqEvent { beat, data: e.data });
        }
        for (ch, key, _) in open {
            out.push(SeqEvent {
                beat: length,
                data: [0x80 | ch, key, 0],
            });
        }
        Self::new(out, length)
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

/// The names `Sequence::demo_clip` knows.
pub const DEMO_CLIPS: &[&str] = &["bass", "arp", "pad", "kick", "danger-bass", "danger-lead"];

/// One part of a MIDI file, see `Sequence::smf_parts`.
#[derive(Debug, Clone)]
pub struct MidiPart {
    pub name: String,
    pub sequence: Sequence,
}

/// A MIDI file read into beats, before it is split or merged.
struct SmfData {
    /// (track index, event)
    events: Vec<(usize, SeqEvent)>,
    names: Vec<Option<String>>,
    tempo: Option<f64>,
    length: f64,
}

impl SmfData {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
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
        let mut names = Vec::new();
        let mut tempo = None;
        let mut last_beat: f64 = 0.0;
        for (index, track) in smf.tracks.iter().enumerate() {
            let mut name = None;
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
                        events.push((index, SeqEvent { beat, data }));
                    }
                    TrackEventKind::Meta(MetaMessage::Tempo(us_per_beat))
                        if tempo.is_none() && us_per_beat.as_int() > 0 =>
                    {
                        tempo = Some(60_000_000.0 / us_per_beat.as_int() as f64);
                    }
                    // a file we wrote ends its tracks at the clip's end, so
                    // silence at the end of a clip is kept
                    TrackEventKind::Meta(MetaMessage::EndOfTrack) => {
                        last_beat = last_beat.max(beat);
                    }
                    TrackEventKind::Meta(MetaMessage::TrackName(raw)) if name.is_none() => {
                        let n = String::from_utf8_lossy(raw).trim().to_string();
                        if !n.is_empty() {
                            name = Some(n);
                        }
                    }
                    _ => {}
                }
            }
            names.push(name);
        }

        let bars = (last_beat / 4.0).ceil().max(1.0);
        // a note off exactly on a bar line still belongs to this bar
        let length = if last_beat > 0.0 && (last_beat / 4.0).fract() == 0.0 {
            last_beat
        } else {
            bars * 4.0
        };
        Ok(Self {
            events,
            names,
            tempo,
            length,
        })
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

    /// Puts `other` in place of the clip and hands back the old one in
    /// `other`, without allocating. Release the notes first.
    pub fn swap_sequence(&mut self, other: &mut Sequence) {
        std::mem::swap(&mut self.sequence, other);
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
                    note_bits(&mut self.active, &ev);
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

/// Keeps one bit per held key per channel up to date.
pub(crate) fn note_bits(active: &mut [u128; 16], ev: &MidiEvent) {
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
    fn pattern16_fills_and_darkwave_clips() {
        let mut pat = Pattern16::new(36, 0.25);
        pat.danger_kick(36);
        assert!(pat.steps[0].active);
        assert!(pat.steps[14].active);
        assert!(pat.steps[15].active);
        let seq = pat.to_sequence(0, 4.0);
        assert_eq!(seq.length_beats(), 4.0);
        assert_eq!(seq.events().len(), 12); // 6 hits * (on + off)

        let kick = Sequence::darkwave_danger_clip("kick").unwrap();
        assert_eq!(kick.file_tempo(), Some(124.0));
        assert!(Sequence::darkwave_danger_clip("bass").is_some());
        assert!(Sequence::darkwave_danger_clip("lead").is_some());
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

    fn note_track(name: Option<&'static str>, ch: u8, key: u8, at: u32) -> Vec<midly::TrackEvent<'static>> {
        use midly::num::{u4, u7, u28};
        use midly::{MetaMessage, MidiMessage, TrackEvent, TrackEventKind};
        let mut t = Vec::new();
        if let Some(n) = name {
            t.push(TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::TrackName(n.as_bytes())),
            });
        }
        let midi = |delta: u32, message| TrackEvent {
            delta: u28::new(delta),
            kind: TrackEventKind::Midi {
                channel: u4::new(ch),
                message,
            },
        };
        t.push(midi(at, MidiMessage::NoteOn { key: u7::new(key), vel: u7::new(100) }));
        t.push(midi(480, MidiMessage::NoteOff { key: u7::new(key), vel: u7::new(0) }));
        t.push(TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });
        t
    }

    fn write(format: midly::Format, tracks: Vec<Vec<midly::TrackEvent<'static>>>) -> Vec<u8> {
        use midly::num::u15;
        let smf = midly::Smf {
            header: midly::Header::new(format, midly::Timing::Metrical(u15::new(480))),
            tracks,
        };
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn smf_parts_split_by_track_and_share_the_length() {
        let bytes = write(
            midly::Format::Parallel,
            vec![
                vec![], // a tempo-only conductor track has no notes: no part
                note_track(Some("Bass"), 0, 36, 0),
                note_track(None, 1, 60, 480 * 6), // second bar
            ],
        );
        let parts = Sequence::smf_parts(&bytes).unwrap();
        let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Bass", "track 3"]);
        assert!(parts.iter().all(|p| p.sequence.length_beats() == 8.0));
        assert_eq!(parts[0].sequence.events()[0].data, [0x90, 36, 100]);
        assert_eq!(parts[1].sequence.events()[0].beat, 6.0);
    }

    #[test]
    fn smf_parts_split_a_single_track_by_channel() {
        let mut t = note_track(Some("All"), 0, 36, 0);
        let end = t.pop().unwrap();
        t.extend(note_track(None, 9, 38, 0).into_iter().take(2));
        t.push(end);
        let parts = Sequence::smf_parts(&write(midly::Format::SingleTrack, vec![t])).unwrap();
        let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["channel 1", "channel 10"]);

        let one = Sequence::smf_parts(&write(midly::Format::SingleTrack, vec![note_track(Some("Lead"), 0, 60, 0)]))
            .unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].name, "Lead");
    }

    #[test]
    fn a_take_becomes_whole_bars_from_where_it_started() {
        // started in bar 2 (beat 5.2), stopped at beat 10: bars 2 and 3
        let take = [
            ev(5.0, [0x80, 59, 0]),   // off of a note held before the take
            ev(5.3, [0x90, 60, 100]),
            ev(5.9, [0x80, 60, 0]),
            ev(9.6, [0x91, 64, 90]),  // still held when the take stops
        ];
        let clip = Sequence::from_take(&take, 5.2, 10.0, 4.0, None);
        assert_eq!(clip.length_beats(), 8.0);
        let e = clip.events();
        assert_eq!(e.len(), 4);
        assert!((e[0].beat - 1.3).abs() < 1e-9 && e[0].data == [0x90, 60, 100]);
        assert!((e[1].beat - 1.9).abs() < 1e-9);
        assert!((e[2].beat - 5.6).abs() < 1e-9 && e[2].data == [0x91, 64, 90]);
        assert_eq!(e[3].data, [0x81, 64, 0]); // ended at the clip's end
        assert!(e[3].beat < 8.0);
    }

    #[test]
    fn a_take_is_quantized_keeping_note_lengths() {
        let take = [
            ev(0.27, [0x90, 60, 100]),
            ev(0.57, [0x80, 60, 0]),
            ev(3.95, [0x90, 62, 100]), // rounds to the next bar: kept inside
            ev(3.99, [0x80, 62, 0]),
        ];
        let clip = Sequence::from_take(&take, 0.0, 2.0, 4.0, Some(0.25));
        assert_eq!(clip.length_beats(), 4.0);
        let e = clip.events();
        assert!((e[0].beat - 0.25).abs() < 1e-9);
        assert!((e[1].beat - 0.55).abs() < 1e-9);
        assert!((e[2].beat - 3.75).abs() < 1e-9);
        assert!((e[3].beat - 3.79).abs() < 1e-9);
        // an empty take is one empty bar
        assert_eq!(Sequence::from_take(&[], 3.0, 3.5, 4.0, None).length_beats(), 4.0);
        // in an eight-beat song, a take from beat 9 to 13 is beats 8 to 16
        let clip = Sequence::from_take(&[ev(9.0, [0x90, 60, 1]), ev(9.5, [0x80, 60, 0])], 9.0, 13.0, 8.0, None);
        assert_eq!(clip.length_beats(), 8.0);
        assert_eq!(clip.events()[0].beat, 1.0);
    }

    #[test]
    fn demo_clips_exist_and_line_up() {
        for name in DEMO_CLIPS {
            let clip = Sequence::demo_clip(name).unwrap();
            assert!(!clip.events().is_empty(), "{name}");
        }
        assert!(Sequence::demo_clip("nope").is_none());
    }
}