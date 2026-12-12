//! Writes clips to a Standard MIDI File: one MIDI track per part, with the
//! part's name, plus a first track with the tempo and a 4/4 time signature.
//! `Sequence::from_smf` and `Sequence::smf_parts` read these files back.

use midly::num::{u4, u7, u15, u24, u28};
use midly::{Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind};

use crate::sequence::Sequence;

/// Ticks per quarter note in the files we write.
pub const PPQ: u16 = 960;

/// One part of the file: a name and the clip it plays.
pub struct MidiPart<'a> {
    pub name: &'a str,
    pub clip: &'a Sequence,
}

/// The parts as a type 1 MIDI file, `beats` long. Each clip loops until then,
/// as it does in the song; a note still on at the end is ended there. The end
/// of every track is put at `beats`, so the file reads back with that length.
pub fn write_smf(parts: &[MidiPart], tempo_bpm: f64, beats: f64) -> Vec<u8> {
    let beats = if beats.is_finite() && beats > 0.0 { beats } else { 4.0 };
    let end_tick = to_tick(beats);
    let tempo = tempo_bpm.clamp(1.0, 999.0);

    let mut tracks = Vec::with_capacity(parts.len() + 1);
    let us_per_beat = (60_000_000.0 / tempo).round() as u32;
    tracks.push(finish(
        vec![
            (0, TrackEventKind::Meta(MetaMessage::Tempo(u24::new(us_per_beat.min(0xFF_FFFF))))),
            (0, TrackEventKind::Meta(MetaMessage::TimeSignature(4, 2, 24, 8))),
        ],
        end_tick,
    ));

    for part in parts {
        let mut events: Vec<(u64, TrackEventKind)> = vec![(
            0,
            TrackEventKind::Meta(MetaMessage::TrackName(part.name.as_bytes())),
        )];
        let len = part.clip.length_beats();
        // key held per channel, to end what the cut leaves sounding
        let mut held = [0u128; 16];
        let mut pass = 0.0;
        'passes: while pass < beats && !part.clip.events().is_empty() {
            for e in part.clip.events() {
                let beat = pass + e.beat;
                if beat >= beats {
                    break 'passes;
                }
                let Some(kind) = midi_kind(e.data) else { continue };
                let ch = (e.data[0] & 0x0F) as usize;
                match e.data[0] & 0xF0 {
                    0x90 if e.data[2] > 0 => held[ch] |= 1u128 << (e.data[1] & 0x7F),
                    0x80 | 0x90 => held[ch] &= !(1u128 << (e.data[1] & 0x7F)),
                    _ => {}
                }
                events.push((to_tick(beat), kind));
            }
            pass += len;
        }
        for (ch, mask) in held.iter().enumerate() {
            let mut m = *mask;
            while m != 0 {
                let key = m.trailing_zeros() as u8;
                m &= m - 1;
                events.push((
                    end_tick,
                    TrackEventKind::Midi {
                        channel: u4::new(ch as u8),
                        message: MidiMessage::NoteOff { key: u7::new(key), vel: u7::new(0) },
                    },
                ));
            }
        }
        tracks.push(finish(events, end_tick));
    }

    let smf = Smf {
        header: Header::new(Format::Parallel, Timing::Metrical(u15::new(PPQ))),
        tracks,
    };
    let mut bytes = Vec::new();
    smf.write_std(&mut bytes).expect("writing to memory cannot fail");
    bytes
}

fn to_tick(beat: f64) -> u64 {
    (beat * PPQ as f64).round().max(0.0) as u64
}

/// Sorts (stably, so a note off stays before a note on at the same tick),
/// turns absolute ticks into deltas and ends the track at `end_tick`.
fn finish(mut events: Vec<(u64, TrackEventKind)>, end_tick: u64) -> Vec<TrackEvent> {
    events.sort_by_key(|(t, _)| *t);
    let mut out = Vec::with_capacity(events.len() + 1);
    let mut last = 0u64;
    for (tick, kind) in events {
        out.push(TrackEvent { delta: u28::new((tick - last).min(0x0FFF_FFFF) as u32), kind });
        last = tick;
    }
    out.push(TrackEvent {
        delta: u28::new(end_tick.saturating_sub(last).min(0x0FFF_FFFF) as u32),
        kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
    });
    out
}

/// A channel message as midly wants it; anything else is skipped.
fn midi_kind(d: [u8; 3]) -> Option<TrackEventKind<'static>> {
    let channel = u4::new(d[0] & 0x0F);
    let (a, b) = (u7::new(d[1] & 0x7F), u7::new(d[2] & 0x7F));
    let message = match d[0] & 0xF0 {
        0x80 => MidiMessage::NoteOff { key: a, vel: b },
        0x90 => MidiMessage::NoteOn { key: a, vel: b },
        0xA0 => MidiMessage::Aftertouch { key: a, vel: b },
        0xB0 => MidiMessage::Controller { controller: a, value: b },
        0xC0 => MidiMessage::ProgramChange { program: a },
        0xD0 => MidiMessage::ChannelAftertouch { vel: a },
        0xE0 => MidiMessage::PitchBend {
            bend: midly::PitchBend(midly::num::u14::new(((d[2] as u16 & 0x7F) << 7) | (d[1] as u16 & 0x7F))),
        },
        _ => return None,
    };
    Some(TrackEventKind::Midi { channel, message })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sequence::SeqEvent;

    fn ev(beat: f64, data: [u8; 3]) -> SeqEvent {
        SeqEvent { beat, data }
    }

    #[test]
    fn parts_round_trip_with_names_tempo_and_length() {
        let bass = Sequence::demo_clip("bass").unwrap();
        let pad = Sequence::demo_clip("pad").unwrap();
        let bytes = write_smf(
            &[MidiPart { name: "bass", clip: &bass }, MidiPart { name: "pad", clip: &pad }],
            96.0,
            8.0,
        );
        let parts = Sequence::smf_parts(&bytes).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].name, "bass");
        assert_eq!(parts[1].name, "pad");
        assert!((parts[0].sequence.file_tempo().unwrap() - 96.0).abs() < 0.01);
        assert_eq!(parts[0].sequence.length_beats(), 8.0);
        assert_eq!(parts[0].sequence.events(), bass.events());
        assert_eq!(parts[1].sequence.events(), pad.events());
    }

    #[test]
    fn clips_loop_to_the_length_and_notes_are_ended() {
        // a two-beat clip, written four beats long, then cut at three
        let clip = Sequence::new(vec![ev(0.0, [0x90, 60, 100]), ev(1.5, [0x80, 60, 0])], 2.0);
        let twice = Sequence::from_smf(&write_smf(&[MidiPart { name: "a", clip: &clip }], 120.0, 4.0)).unwrap();
        assert_eq!(twice.length_beats(), 4.0);
        assert_eq!(twice.events().len(), 4);
        assert_eq!(twice.events()[2], ev(2.0, [0x90, 60, 100]));

        let cut = Sequence::from_smf(&write_smf(&[MidiPart { name: "a", clip: &clip }], 120.0, 3.0)).unwrap();
        let last = cut.events().last().unwrap();
        assert_eq!(last.data, [0x80, 60, 0]);
        assert!((last.beat - 3.0).abs() < 1e-3);
    }

    #[test]
    fn silence_at_the_end_keeps_the_clip_length() {
        // one short note in an eight-beat clip still reads back as eight beats
        let clip = Sequence::new(vec![ev(0.0, [0x90, 60, 100]), ev(0.5, [0x80, 60, 0])], 8.0);
        let back = Sequence::from_smf(&write_smf(&[MidiPart { name: "a", clip: &clip }], 120.0, 8.0)).unwrap();
        assert_eq!(back.length_beats(), 8.0);
    }

    #[test]
    fn other_messages_survive() {
        let clip = Sequence::new(
            vec![ev(0.0, [0xB1, 74, 30]), ev(0.5, [0xE1, 0x00, 0x50]), ev(1.0, [0xC1, 5, 0])],
            4.0,
        );
        let back = Sequence::from_smf(&write_smf(&[MidiPart { name: "a", clip: &clip }], 120.0, 4.0)).unwrap();
        assert_eq!(back.events(), clip.events());
    }
}
