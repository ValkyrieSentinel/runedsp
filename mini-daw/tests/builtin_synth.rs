//! The built-in RuneDSP synth, end to end through the engine.
#![cfg(feature = "builtin-synth")]

use std::sync::Arc;

use mini_daw::builtin_synth::RuneSynth;
use mini_daw::engine::{Command, Engine, EngineHandle};
use mini_daw::event::MidiEvent;
use mini_daw::graph::{Graph, TrackSetup};
use mini_daw::offline;
use mini_daw::sequence::Sequence;
use mini_daw::synth_params::{SynthParams, builtin_preset};
use mini_daw::transport::Transport;

const SR: f64 = 48_000.0;

fn engine(max_frames: usize, params: Arc<SynthParams>) -> (Engine, EngineHandle) {
    let mut g = Graph::new(max_frames);
    g.add_track(TrackSetup::new(
        "synth",
        Box::new(RuneSynth::new(SR, params).unwrap()),
        Sequence::demo(),
    ));
    Engine::new(g, Transport::new(SR, 120.0))
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// Renders `seconds` of the playing demo in blocks of `block` frames.
fn play(block: usize, params: Arc<SynthParams>, seconds: f64) -> (Vec<f32>, Vec<f32>) {
    let (mut e, mut h) = engine(block, params);
    h.send(Command::Play).unwrap();
    offline::render(&mut e, (SR * seconds) as usize, block)
}

#[test]
fn plays_the_demo() {
    let params = Arc::new(SynthParams::new());
    params.load_preset(builtin_preset("moog-bass").unwrap());
    let (l, r) = play(256, params, 3.0);
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    assert!(rms(&l) > 0.005, "rms {}", rms(&l));
}

#[test]
fn block_size_does_not_change_the_sound() {
    let p = || {
        let p = Arc::new(SynthParams::new());
        p.load_preset(builtin_preset("pluck").unwrap());
        p
    };
    let (a, _) = play(256, p(), 2.0);
    let (b, _) = play(37, p(), 2.0); // not a multiple of the engine's 8
    let max_diff = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    assert!(max_diff < 1e-6, "outputs differ by {max_diff}");
}

#[test]
fn parameter_changes_reach_the_engine() {
    let params = Arc::new(SynthParams::new());
    params.load_preset(builtin_preset("moog-bass").unwrap());
    let (mut e, mut h) = engine(256, params.clone());
    h.send(Command::Play).unwrap();
    let (loud, _) = offline::render(&mut e, 48_000, 256);

    params.set_text("gain", "-40").unwrap();
    let (quiet, _) = offline::render(&mut e, 48_000, 256);
    // The volume glides over ~15 ms instead of jumping, so skip the start.
    let ratio = rms(&quiet[4800..]) / rms(&loud);
    assert!(ratio < 0.05, "gain change had no effect (ratio {ratio})");
}

#[test]
fn midi_cc_moves_the_filter() {
    let params = Arc::new(SynthParams::new());
    let (mut e, _h) = engine(256, params.clone());
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    e.process(&[MidiEvent::new(0, [0xB0, 74, 0])], &mut l, &mut r);
    assert_eq!(params.get_by_id("cutoff"), Some(20.0));
    e.process(&[MidiEvent::new(0, [0xB0, 74, 127])], &mut l, &mut r);
    assert_eq!(params.get_by_id("cutoff"), Some(20_000.0));
}

/// The demo song: three RuneDSP tracks through the mixer.
#[test]
fn demo_song_mixes_three_tracks() {
    use mini_daw::project::{self, ProjectSpec};

    let (graph, session) = project::build(&ProjectSpec::demo(), SR, 256).unwrap();
    assert_eq!(session.tracks.len(), 3);
    let (mut e, mut h) = Engine::new(graph, Transport::new(SR, session.tempo));
    h.send(Command::Play).unwrap();
    let (l, r) = offline::render(&mut e, (SR * 4.0) as usize, 256);
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    let peak = l.iter().chain(&r).fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak < 1.0, "the demo clips (peak {peak})");
    let mixer = h.mixer().clone();
    for (i, t) in session.tracks.iter().enumerate() {
        let (pl, pr) = mixer.track(i).unwrap().take_peaks();
        assert!(pl.max(pr) > 0.01, "{} is silent", t.spec.name);
    }

    // solo the bass: only it is heard, so the master equals its level (the
    // reverb return stays up under solo, like in most mixers, so it is muted
    // here to keep the other tracks' tails out)
    mixer.track(0).unwrap().set_solo(true);
    mixer.reverb_return().set_mute(true);
    offline::render(&mut e, 4800, 256); // let the others ramp out
    for s in mixer.tracks() {
        s.take_peaks();
    }
    mixer.master().take_peaks();
    offline::render(&mut e, 48_000, 256);
    let (bass, _) = mixer.track(0).unwrap().take_peaks();
    let (master, _) = mixer.master().take_peaks();
    assert!((bass - master).abs() < 1e-4, "bass {bass} master {master}");
}
