//! Autosave and recovery with a real song: what changed gets autosaved
//! (mixer, effects, synth sound, clips made here), the autosave opens as a
//! project, and saving the project removes it.

use std::fs;
use std::path::{Path, PathBuf};

use mini_daw::control::save_project_text;
use mini_daw::engine::{Engine, EngineHandle};
use mini_daw::fx::FxKind;
use mini_daw::project::{self, ClipSpec, InstrumentSpec, ItemSpec, ProjectSpec, Session};
use mini_daw::recovery::{self, Autosave};
use mini_daw::sequence::Sequence;
use mini_daw::transport::Transport;

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "mini-daw-recovery-it-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn song(instrument: InstrumentSpec) -> (Engine, EngineHandle, Session) {
    let mut spec = ProjectSpec::demo();
    for t in &mut spec.tracks {
        t.instrument = instrument.clone();
    }
    let (graph, session) = project::build(&spec, 48_000.0, 256).unwrap();
    let (engine, handle) = Engine::new(graph, Transport::new(48_000.0, session.tempo));
    (engine, handle, session)
}

fn open(path: &Path) -> ProjectSpec {
    let text = fs::read_to_string(path).unwrap();
    ProjectSpec::parse(&text, path.parent().unwrap()).unwrap().0
}

#[test]
fn autosave_keeps_changes_and_saving_removes_it() {
    let dir = temp_dir("song");
    let file = dir.join("song.daw");
    let (_engine, handle, mut session) = song(InstrumentSpec::TestTone);
    let mixer = handle.mixer().clone();

    let text = save_project_text(&mut session, &mixer, 120.0, &file).unwrap();
    let mut auto = Autosave::new(Some(file.clone()));
    auto.saved(&file, text);
    assert_eq!(
        auto.save_now(&session, &mixer, 120.0).unwrap(),
        None,
        "nothing changed yet"
    );
    assert_eq!(recovery::pending(Some(&file)), None);

    // change the mixer and an effect, and make a clip that has no file
    mixer.tracks()[1].set_volume_db(-7.5);
    mixer.tracks()[0]
        .fx()
        .slot(0)
        .unwrap()
        .set_kind(Some(FxKind::Delay));
    let take = Sequence::demo_clip("danger-lead").unwrap();
    session.add_item(2, ItemSpec::at(ClipSpec::None, 16.0, 8.0), take.clone());

    let written = auto
        .save_now(&session, &mixer, 120.0)
        .unwrap()
        .expect("autosaved");
    assert_eq!(written, dir.join("song.daw.autosave"));
    assert_eq!(
        recovery::pending(Some(&file)),
        Some(written.clone()),
        "offered at the next start"
    );

    let back = open(&written);
    assert_eq!(back.tracks[1].volume_db, -7.5);
    assert_eq!(
        back.tracks[0].fx[0].as_ref().map(|f| f.kind),
        Some(FxKind::Delay)
    );
    let ClipSpec::Midi { path, .. } = &back.tracks[2].items.last().unwrap().clip else {
        panic!(
            "the new clip is not in the autosave: {:?}",
            back.tracks[2].items
        )
    };
    assert!(
        path.starts_with(dir.join("song.daw.autosave-clips")),
        "{}",
        path.display()
    );
    // the autosave opens as a song, clips and all
    let clips = project::load_clips(&back).unwrap();
    assert_eq!(clips[2].last().unwrap().events().len(), take.events().len());
    // the project file itself is untouched
    assert!(open(&file).tracks[1].volume_db != -7.5);

    // the same again writes nothing new
    assert_eq!(auto.save_now(&session, &mixer, 120.0).unwrap(), None);

    // saving the project makes the autosave go away
    let text = save_project_text(&mut session, &mixer, 120.0, &file).unwrap();
    auto.saved(&file, text);
    assert!(!written.exists());
    assert!(!dir.join("song.daw.autosave-clips").exists());
    assert_eq!(recovery::pending(Some(&file)), None);
    assert_eq!(open(&file).tracks[1].volume_db, -7.5);
}

#[test]
fn autosave_follows_the_baseline_of_a_loaded_song() {
    let dir = temp_dir("baseline");
    let file = dir.join("demo.daw");
    let (_engine, handle, session) = song(InstrumentSpec::TestTone);
    let mixer = handle.mixer().clone();
    let mut auto = Autosave::new(Some(file.clone()));
    auto.baseline(&session, &mixer, 120.0);
    assert_eq!(
        auto.save_now(&session, &mixer, 120.0).unwrap(),
        None,
        "a song just opened needs no autosave"
    );
    mixer.master().set_volume_db(-4.0);
    assert!(auto.save_now(&session, &mixer, 120.0).unwrap().is_some());
    // undoing the change by hand brings it back to the saved state: the
    // autosave is no longer needed
    mixer.master().set_volume_db(0.0);
    assert_eq!(auto.save_now(&session, &mixer, 120.0).unwrap(), None);
    assert!(!dir.join("demo.daw.autosave").exists());
}

/// Her synth sounds are part of the autosave, not only the mixer.
#[cfg(feature = "builtin-synth")]
#[test]
fn autosave_keeps_the_synth_sound() {
    let dir = temp_dir("synth");
    let file = dir.join("song.daw");
    let (_engine, handle, session) = song(InstrumentSpec::RuneDsp);
    let mixer = handle.mixer().clone();
    let mut auto = Autosave::new(Some(file.clone()));
    auto.baseline(&session, &mixer, 120.0);
    let params = session.tracks[0].params.as_ref().unwrap();
    params.set_text("cutoff", "333").unwrap();
    params.set_text("env_release", "1.5").unwrap();
    let written = auto.save_now(&session, &mixer, 120.0).unwrap().unwrap();
    let back = open(&written);
    let synth: std::collections::HashMap<_, _> = back.tracks[0].synth.iter().cloned().collect();
    assert_eq!(
        synth.get("cutoff").map(String::as_str),
        Some("333"),
        "{synth:?}"
    );
    assert!(synth.contains_key("env_release"), "{synth:?}");
}

#[test]
fn saved_presets_are_written_whole() {
    let dir = temp_dir("preset");
    let params = mini_daw::synth_params::SynthParams::new();
    params.set_text("cutoff", "777").unwrap();
    let file = project::save_preset(&params, &dir, "my-bass").unwrap();
    let names: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        names.len(),
        1,
        "a temporary file was left behind: {names:?}"
    );
    let again = mini_daw::synth_params::SynthParams::new();
    project::load_preset_from(&again, "my-bass", &dir).unwrap();
    assert_eq!(
        again.get(mini_daw::synth_params::index_of("cutoff").unwrap()),
        params.get(mini_daw::synth_params::index_of("cutoff").unwrap())
    );
    assert!(file.exists());
}

/// An autosave left by a crash must survive opening the song and quitting
/// without changes: it is only gone once the song is saved.
#[test]
fn an_old_autosave_survives_a_session_without_changes() {
    let dir = temp_dir("old");
    let file = dir.join("song.daw");
    let left = dir.join("song.daw.autosave");
    fs::write(&left, "tempo = 99\n").unwrap();
    let (_engine, handle, mut session) = song(InstrumentSpec::TestTone);
    let mixer = handle.mixer().clone();
    let mut auto = Autosave::new(Some(file.clone()));
    auto.baseline(&session, &mixer, 120.0);
    assert_eq!(auto.save_now(&session, &mixer, 120.0).unwrap(), None);
    assert!(left.exists(), "the autosave from the crash was removed");
    let text = save_project_text(&mut session, &mixer, 120.0, &file).unwrap();
    auto.saved(&file, text);
    assert!(!left.exists());
}
