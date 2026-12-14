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
