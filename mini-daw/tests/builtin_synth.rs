//! The built-in RuneDSP synth, end to end through the engine.
#![cfg(feature = "builtin-synth")]

use std::sync::Arc;

use mini_daw::builtin_synth::RuneSynth;
use mini_daw::engine::{Command, Engine, EngineHandle};
use mini_daw::event::MidiEvent;
use mini_daw::graph::Graph;
use mini_daw::offline;
use mini_daw::sequence::Sequence;
use mini_daw::synth_params::{SynthParams, builtin_preset};
use mini_daw::transport::Transport;

const SR: f64 = 48_000.0;

fn engine(max_frames: usize, params: Arc<SynthParams>) -> (Engine, EngineHandle) {
    let mut g = Graph::new(max_frames);
    g.add_node(Box::new(RuneSynth::new(SR, params).unwrap()), 1.0);
    Engine::new(g, Transport::new(SR, 120.0), Sequence::demo())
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
    let ratio = rms(&quiet) / rms(&loud);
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
