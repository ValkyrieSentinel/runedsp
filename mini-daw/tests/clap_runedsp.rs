//! End-to-end check with a real CLAP plugin: load it, play the demo sequence
//! offline and make sure sound comes out and nothing blows up.
//!
//! Needs a built plugin, so it only runs when RUNEDSP_CLAP points at one:
//!     cargo build --release -p runedsp
//!     RUNEDSP_CLAP=target/release/librunedsp.so cargo test -p mini-daw --test clap_runedsp

use std::path::PathBuf;

use mini_daw::clap_host::{ClapInstance, ClapLibrary};
use mini_daw::engine::{Command, Engine};
use mini_daw::graph::{Graph, TrackSetup};
use mini_daw::offline;
use mini_daw::sequence::Sequence;
use mini_daw::transport::Transport;

fn plugin_path() -> Option<PathBuf> {
    let p = std::env::var_os("RUNEDSP_CLAP")?;
    let mut path = PathBuf::from(p);
    if path.is_relative() {
        // cargo runs integration tests from the crate dir; accept paths
        // relative to the workspace root too
        let from_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(&path);
        if from_root.exists() {
            path = from_root;
        }
    }
    Some(path)
}

#[test]
fn hosts_runedsp_and_plays_the_demo() {
    let Some(path) = plugin_path() else {
        eprintln!("RUNEDSP_CLAP not set, skipping");
        return;
    };
    const SR: f64 = 48_000.0;
    const BLOCK: usize = 256;

    let lib = ClapLibrary::load(&path).expect("load plugin");
    let descriptors = lib.descriptors().unwrap();
    assert!(
        descriptors
            .iter()
            .any(|d| d.id == "com.valkyriesentinel.runedsp")
    );

    let mut inst = ClapInstance::new(&lib, None).expect("create plugin");
    assert_eq!(inst.output_ports(), &[2]);
    let proc = inst.activate(SR, BLOCK as u32).expect("activate");

    let mut graph = Graph::new(BLOCK);
    graph.add_track(TrackSetup::new("runedsp", Box::new(proc), Sequence::demo()));
    let (mut engine, mut handle) = Engine::new(graph, Transport::new(SR, 120.0));

    // stopped: silence
    let (l, _) = offline::render(&mut engine, 4800, BLOCK);
    assert!(l.iter().all(|x| x.abs() < 1e-6), "sound while stopped");

    handle.send(Command::Play).unwrap();
    let (l, r) = offline::render(&mut engine, (SR * 4.0) as usize, BLOCK);
    assert!(
        l.iter().chain(&r).all(|x| x.is_finite()),
        "NaN or inf in output"
    );
    let rms = (l.iter().map(|x| x * x).sum::<f32>() / l.len() as f32).sqrt();
    assert!(rms > 1e-3, "plugin is silent while playing (rms {rms})");

    // shutdown runs stop_processing on "the audio thread" (this one)
    handle.send(Command::Shutdown).unwrap();
    let _ = offline::render(&mut engine, 1, 1);
    assert!(handle.status().is_stopped());
    drop(engine);
    drop(inst); // deactivate + destroy
    drop(lib); // deinit + dlclose

    if let Ok(out) = std::env::var("MINI_DAW_TEST_WAV") {
        offline::write_wav(out.as_ref(), SR as u32, &l, &r, 24).unwrap();
    }
}

/// Two tracks hosting the same plugin file through a project: the library
/// is loaded once and each track gets its own instance.
#[test]
fn two_plugin_tracks_from_one_file() {
    use mini_daw::project::{self, ClipSpec, InstrumentSpec, ProjectSpec, TrackSpec};

    let Some(path) = plugin_path() else {
        eprintln!("RUNEDSP_CLAP not set, skipping");
        return;
    };
    let plugin = InstrumentSpec::Plugin { path, id: None };
    let spec = ProjectSpec {
        tracks: vec![
            TrackSpec::new("bass", plugin.clone(), ClipSpec::Demo("bass".into())),
            TrackSpec::new("arp", plugin, ClipSpec::Demo("arp".into())),
        ],
        ..ProjectSpec::default()
    };
    const SR: f64 = 48_000.0;
    let (graph, session) = project::build(&spec, SR, 256).expect("build");
    assert!(session.tracks.iter().all(|t| t.clap.is_some()));
    let (mut engine, mut handle) = Engine::new(graph, Transport::new(SR, session.tempo));
    handle.send(Command::Play).unwrap();
    let (l, r) = offline::render(&mut engine, (SR * 2.0) as usize, 256);
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    for (i, t) in session.tracks.iter().enumerate() {
        let (pl, _) = handle.mixer().track(i).unwrap().take_peaks();
        assert!(pl > 1e-3, "track {} is silent", t.spec.name);
    }
    handle.send(Command::Shutdown).unwrap();
    engine.process(&[], &mut [0.0], &mut [0.0]);
    assert!(handle.status().is_stopped());
    drop(engine);
    drop(session);
}

/// Hosts call the plugin with blocks of any length (not just multiples of the
/// engine's 8 frames). The sound must not depend on that: before, the plugin
/// threw away the rest of every 8-frame vector and the audio crackled.
#[test]
fn plugin_block_size_does_not_change_the_sound() {
    let Some(path) = plugin_path() else {
        eprintln!("RUNEDSP_CLAP not set, skipping");
        return;
    };
    const SR: f64 = 48_000.0;
    let lib = ClapLibrary::load(&path).expect("load plugin");
    let render = |block: usize| {
        let mut inst = ClapInstance::new(&lib, None).expect("create plugin");
        let proc = inst.activate(SR, block as u32).expect("activate");
        let mut graph = Graph::new(block);
        graph.add_track(TrackSetup::new("runedsp", Box::new(proc), Sequence::demo()));
        let (mut engine, mut handle) = Engine::new(graph, Transport::new(SR, 120.0));
        handle.send(Command::Play).unwrap();
        let (l, _) = offline::render(&mut engine, (SR * 2.0) as usize, block);
        handle.send(Command::Shutdown).unwrap();
        let _ = offline::render(&mut engine, 1, 1);
        drop(engine);
        drop(inst);
        l
    };
    let a = render(256);
    let b = render(37);
    let max_diff = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    assert!(max_diff < 1e-4, "outputs differ by {max_diff}");
}