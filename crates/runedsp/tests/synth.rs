//! The synth through the library API: the C interface version, latency for
//! PDC, and sound for a note.

use std::sync::Arc;

use runedsp::params::SynthParams;
use runedsp::{ABI_VERSION, Processor, Synth, SynthEvent};

const SR: f64 = 48_000.0;

fn render(synth: &mut Synth, events: &[(usize, SynthEvent)], frames: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
    synth.process(events, |e| e.0, |e| Some(e.1), &mut l, &mut r);
    (l, r)
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

#[test]
fn engine_speaks_the_expected_interface() {
    assert_eq!(unsafe { runedsp::sys::runedsp_abi_version() }, ABI_VERSION);
    let synth = Synth::new(SR, Arc::new(SynthParams::new())).unwrap();
    assert_eq!(synth.latency_samples(), 0);
}

#[test]
fn a_note_sounds_and_reset_stops_it() {
    let mut synth = Synth::new(SR, Arc::new(SynthParams::new())).unwrap();
    let (l, r) = render(&mut synth, &[], 512);
    assert_eq!(peak(&l) + peak(&r), 0.0, "silent before any note");

    // odd block lengths, note in the middle of a block
    let on = [(100, SynthEvent::NoteOn { key: 60, velocity: 0.8 })];
    let (l, r) = render(&mut synth, &on, 333);
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    let (l, _) = render(&mut synth, &[], 4801);
    let playing = peak(&l);
    assert!(playing > 0.01, "note is audible: {playing}");

    synth.reset();
    // the default release and reverb ring out for a few seconds
    let _ = render(&mut synth, &[], (SR * 6.0) as usize);
    let (l, r) = render(&mut synth, &[], 512);
    let after = peak(&l).max(peak(&r));
    assert!(after < playing * 0.01, "fades after reset: {after} vs {playing}");
}

fn side_and_mid(l: &[f32], r: &[f32]) -> (f32, f32) {
    let side = l.iter().zip(r).map(|(a, b)| ((a - b) / 2.0).powi(2)).sum::<f32>().sqrt();
    let mid = l.iter().zip(r).map(|(a, b)| ((a + b) / 2.0).powi(2)).sum::<f32>().sqrt();
    (side, mid)
}

#[test]
fn unison_spreads_the_voice_across_the_stereo_field() {
    let dry = |p: &SynthParams| {
        p.set_text("reverb_mix", "0").unwrap();
        p.set_text("chorus_enabled", "off").unwrap();
        p.set_text("env_sustain", "1").unwrap();
    };
    let one = Arc::new(SynthParams::new());
    dry(&one);
    let mut synth = Synth::new(SR, one).unwrap();
    let on = [(0, SynthEvent::NoteOn { key: 48, velocity: 1.0 })];
    let (l, r) = render(&mut synth, &on, 9600);
    let (side, mid) = side_and_mid(&l, &r);
    assert!(side < mid * 0.01, "one copy is mono: {side} / {mid}");

    let wide = Arc::new(SynthParams::new());
    dry(&wide);
    wide.set_text("unison", "7").unwrap();
    wide.set_text("unison_spread", "1").unwrap();
    let mut synth = Synth::new(SR, wide).unwrap();
    let (l, r) = render(&mut synth, &on, 9600);
    let (side, mid) = side_and_mid(&l, &r);
    assert!(side > mid * 0.2, "seven copies are wide: {side} / {mid}");
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
}

/// Turning unison down while notes play (as when a part's code is applied
/// again with fewer copies) once wrote past the oscillator's arrays.
#[test]
fn unison_turned_up_and_down_while_playing_stays_finite() {
    let p = Arc::new(SynthParams::new());
    let mut synth = Synth::new(SR, p.clone()).unwrap();
    let chord: Vec<_> = [45u8, 52, 57, 60].iter().map(|&k| (0, SynthEvent::NoteOn { key: k, velocity: 0.8 })).collect();
    render(&mut synth, &chord, 4800);
    for n in ["5", "2", "7", "1", "3", "7", "2", "5", "1"] {
        p.set_text("unison", n).unwrap();
        let (l, r) = render(&mut synth, &[], 2400);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()), "unison {n}");
    }
}

#[test]
fn every_new_knob_at_its_extremes_stays_finite() {
    let p = Arc::new(SynthParams::new());
    for (id, v) in [
        ("voice_mode", "legato"),
        ("glide", "2"),
        ("unison", "7"),
        ("unison_detune", "100"),
        ("noise", "1"),
        ("lfo_shape", "random"),
        ("lfo_sync", "16th"),
        ("lfo_fade", "0"),
        ("lfo_to_cutoff", "4"),
        ("lfo_to_pitch", "-12"),
        ("lfo_to_morph", "15"),
    ] {
        p.set_text(id, v).unwrap();
    }
    let mut synth = Synth::new(SR, p).unwrap();
    synth.set_transport(174.0, Some(0.0));
    let notes = [
        (0, SynthEvent::NoteOn { key: 36, velocity: 1.0 }),
        (1000, SynthEvent::NoteOn { key: 48, velocity: 1.0 }),
        (2000, SynthEvent::NoteOff { key: 48 }),
    ];
    let (l, r) = render(&mut synth, &notes, 24_000);
    assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() <= 1.0));
    assert!(peak(&l) > 0.01);
}
