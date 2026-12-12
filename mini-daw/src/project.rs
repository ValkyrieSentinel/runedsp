//! A song as a plain text file: tempo, master level, and tracks, each with
//! its instrument, sound, clip and mixer settings.
//!
//! ```text
//! # mini-daw project
//! tempo = 120
//! master = -3
//!
//! [track bass]
//! instrument = runedsp          # runedsp, plugin or test-tone
//! preset = moog-bass            # a built-in preset or a preset file
//! clip = demo:bass              # demo:NAME, song.mid, song.mid#2 or none
//! volume = -2
//! pan = -0.2
//! mute = off
//! solo = off
//! synth.cutoff = 600            # any synth parameter, after the preset
//!
//! [track keys]
//! instrument = plugin
//! plugin = /usr/lib/clap/some.clap
//! plugin_id = com.example.keys  # optional
//! clip = song.mid#2
//! ```
//!
//! `ProjectSpec` is the file; `build` turns it into a graph of running
//! instruments plus a `Session` that keeps the control side's handles, and
//! `Session::snapshot` turns the live state back into a file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::clap_host::{ClapInstance, ClapLibrary};
use crate::graph::{Graph, Node, TestTone, TrackSetup};
use crate::mixer::Mixer;
use crate::sequence::{DEMO_CLIPS, Sequence};
use crate::synth_params::{BUILTIN_PRESETS, PARAMS, SynthParams, builtin_preset};

#[derive(Debug, Clone, PartialEq)]
pub enum InstrumentSpec {
    /// RuneDSP, built into the DAW.
    RuneDsp,
    /// A CLAP plugin file, and which plugin in it (the first if none).
    Plugin { path: PathBuf, id: Option<String> },
    /// A plain sine tone.
    TestTone,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClipSpec {
    /// No clip: the track plays only live MIDI.
    None,
    /// A built-in demo clip, see `DEMO_CLIPS`.
    Demo(String),
    /// A MIDI file, all of it or one part (counted from 1, see
    /// `Sequence::smf_parts`).
    Midi { path: PathBuf, part: Option<usize> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackSpec {
    pub name: String,
    pub instrument: InstrumentSpec,
    /// A built-in preset name or a preset file, loaded before `synth`.
    pub preset: Option<String>,
    /// Synth parameters set after the preset, as (id, value) text.
    pub synth: Vec<(String, String)>,
    pub clip: ClipSpec,
    pub volume_db: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
}

impl TrackSpec {
    pub fn new(name: impl Into<String>, instrument: InstrumentSpec, clip: ClipSpec) -> Self {
        Self {
            name: name.into(),
            instrument,
            preset: None,
            synth: Vec::new(),
            clip,
            volume_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSpec {
    /// None: take the first MIDI file's tempo, or 120.
    pub tempo: Option<f64>,
    pub master_db: f32,
    pub tracks: Vec<TrackSpec>,
}

impl Default for ProjectSpec {
    fn default() -> Self {
        Self {
            tempo: None,
            master_db: 0.0,
            tracks: Vec::new(),
        }
    }
}

impl ProjectSpec {
    /// The demo song: bass, arpeggio and pad on the built-in synth.
    pub fn demo() -> Self {
        let track = |name: &str, preset: &str, volume_db: f32, pan: f32| TrackSpec {
            preset: Some(preset.to_string()),
            volume_db,
            pan,
            ..TrackSpec::new(name, InstrumentSpec::RuneDsp, ClipSpec::Demo(name.to_string()))
        };
        Self {
            tempo: Some(120.0),
            master_db: 0.0,
            tracks: vec![
                track("bass", "moog-bass", 5.0, 0.0),
                track("arp", "pluck", -4.0, 0.35),
                track("pad", "pad", -6.0, -0.3),
            ],
        }
    }

    /// Reads a project file. `base` is the folder that relative paths in the
    /// file are relative to (the file's own folder). Unknown keys come back
    /// as warnings; anything that would build the wrong song is an error.
    pub fn parse(text: &str, base: &Path) -> Result<(Self, Vec<String>), String> {
        let mut p = ProjectSpec::default();
        let mut warnings = Vec::new();
        let mut plugin_path: Vec<Option<PathBuf>> = Vec::new();
        let mut plugin_id: Vec<Option<String>> = Vec::new();
        let mut instrument: Vec<Option<String>> = Vec::new();

        for (n, raw) in text.lines().enumerate() {
            let at = |msg: String| format!("line {}: {msg}", n + 1);
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(head) = line.strip_prefix('[') {
                let head = head
                    .strip_suffix(']')
                    .ok_or_else(|| at("a section looks like [track NAME]".into()))?;
                let name = head
                    .strip_prefix("track")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| at("a section looks like [track NAME]".into()))?;
                p.tracks.push(TrackSpec::new(name, InstrumentSpec::RuneDsp, ClipSpec::None));
                plugin_path.push(None);
                plugin_id.push(None);
                instrument.push(None);
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| at("expected `key = value`".into()))?;
            let (key, value) = (key.trim(), value.trim());

            let i = p.tracks.len().wrapping_sub(1);
            let Some(t) = p.tracks.last_mut() else {
                match key {
                    "tempo" => {
                        let bpm = number(value).map_err(at)?;
                        if !(20.0..=999.0).contains(&bpm) {
                            return Err(at("tempo is 20 to 999".into()));
                        }
                        p.tempo = Some(bpm);
                    }
                    "master" => p.master_db = number(value).map_err(at)? as f32,
                    _ => warnings.push(at(format!("unknown setting {key:?}"))),
                }
                continue;
            };
            match key {
                "instrument" => instrument[i] = Some(value.to_string()),
                "plugin" => plugin_path[i] = Some(resolve(base, value)),
                "plugin_id" => plugin_id[i] = Some(value.to_string()),
                "preset" => {
                    t.preset = Some(if builtin_preset(value).is_some() {
                        value.to_string()
                    } else {
                        resolve(base, value).to_string_lossy().into_owned()
                    })
                }
                "clip" => t.clip = parse_clip(value, base).map_err(at)?,
                "volume" => t.volume_db = number(value).map_err(at)? as f32,
                "pan" => t.pan = number(value).map_err(at)? as f32,
                "mute" => t.mute = switch(value).map_err(at)?,
                "solo" => t.solo = switch(value).map_err(at)?,
                k if k.starts_with("synth.") => {
                    let id = &k["synth.".len()..];
                    match crate::synth_params::index_of(id) {
                        Some(ix) => {
                            PARAMS[ix].parse(value).map_err(at)?;
                            t.synth.push((id.to_string(), value.to_string()));
                        }
                        None => warnings.push(at(format!("unknown synth parameter {id:?}"))),
                    }
                }
                _ => warnings.push(at(format!("unknown track setting {key:?}"))),
            }
        }

        for (i, t) in p.tracks.iter_mut().enumerate() {
            t.instrument = match instrument[i].as_deref() {
                None | Some("runedsp") => InstrumentSpec::RuneDsp,
                Some("test-tone") => InstrumentSpec::TestTone,
                Some("plugin") => InstrumentSpec::Plugin {
                    path: plugin_path[i]
                        .take()
                        .ok_or_else(|| format!("track {:?}: `instrument = plugin` needs `plugin = PATH`", t.name))?,
                    id: plugin_id[i].take(),
                },
                Some(other) => {
                    return Err(format!(
                        "track {:?}: unknown instrument {other:?} (runedsp, plugin or test-tone)",
                        t.name
                    ));
                }
            };
        }
        Ok((p, warnings))
    }

    /// Writes the project as text. Paths under `base` are written relative
    /// to it, so a project folder can be moved as a whole.
    pub fn to_text(&self, base: &Path) -> String {
        let mut s = String::from("# mini-daw project\n");
        if let Some(t) = self.tempo {
            s.push_str(&format!("tempo = {}\n", trim_num(t)));
        }
        s.push_str(&format!("master = {}\n", trim_num(self.master_db as f64)));
        for t in &self.tracks {
            s.push_str(&format!("\n[track {}]\n", t.name));
            match &t.instrument {
                InstrumentSpec::RuneDsp => s.push_str("instrument = runedsp\n"),
                InstrumentSpec::TestTone => s.push_str("instrument = test-tone\n"),
                InstrumentSpec::Plugin { path, id } => {
                    s.push_str("instrument = plugin\n");
                    s.push_str(&format!("plugin = {}\n", relative(base, path)));
                    if let Some(id) = id {
                        s.push_str(&format!("plugin_id = {id}\n"));
                    }
                }
            }
            if let Some(p) = &t.preset {
                let p = if builtin_preset(p).is_some() {
                    p.clone()
                } else {
                    relative(base, Path::new(p))
                };
                s.push_str(&format!("preset = {p}\n"));
            }
            let clip = match &t.clip {
                ClipSpec::None => "none".to_string(),
                ClipSpec::Demo(name) => format!("demo:{name}"),
                ClipSpec::Midi { path, part: None } => relative(base, path),
                ClipSpec::Midi {
                    path,
                    part: Some(n),
                } => format!("{}#{n}", relative(base, path)),
            };
            s.push_str(&format!("clip = {clip}\n"));
            s.push_str(&format!("volume = {}\n", trim_num(t.volume_db as f64)));
            s.push_str(&format!("pan = {}\n", trim_num(t.pan as f64)));
            s.push_str(&format!("mute = {}\n", if t.mute { "on" } else { "off" }));
            s.push_str(&format!("solo = {}\n", if t.solo { "on" } else { "off" }));
            for (id, value) in &t.synth {
                s.push_str(&format!("synth.{id} = {value}\n"));
            }
        }
        s
    }

    /// One track per part of a MIDI file (see `Sequence::smf_parts`), all
    /// with the same instrument and preset.
    pub fn from_midi(path: &Path, instrument: InstrumentSpec, preset: Option<&str>) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let parts = Sequence::smf_parts(&bytes)?;
        let mut used: HashMap<String, usize> = HashMap::new();
        let tracks = parts
            .iter()
            .enumerate()
            .map(|(i, part)| {
                let mut name = part.name.replace(['[', ']', '#'], "");
                let n = used.entry(name.clone()).or_insert(0);
                *n += 1;
                if *n > 1 {
                    name = format!("{name} {n}");
                }
                let clip = ClipSpec::Midi {
                    path: path.to_path_buf(),
                    part: (parts.len() > 1).then_some(i + 1),
                };
                TrackSpec {
                    preset: preset.map(str::to_string),
                    ..TrackSpec::new(name, instrument.clone(), clip)
                }
            })
            .collect();
        Ok(Self {
            tempo: None,
            master_db: 0.0,
            tracks,
        })
    }
}

fn strip_comment(line: &str) -> &str {
    // `#` starts a comment, except in `file.mid#2` (no space before it)
    let mut prev = ' ';
    for (i, c) in line.char_indices() {
        if c == '#' && prev.is_whitespace() {
            return &line[..i];
        }
        prev = c;
    }
    line
}

fn number(v: &str) -> Result<f64, String> {
    v.parse::<f64>()
        .ok()
        .filter(|x| x.is_finite())
        .ok_or_else(|| format!("{v:?} is not a number"))
}

fn switch(v: &str) -> Result<bool, String> {
    match v.to_ascii_lowercase().as_str() {
        "on" | "yes" | "true" | "1" => Ok(true),
        "off" | "no" | "false" | "0" => Ok(false),
        _ => Err(format!("{v:?} should be on or off")),
    }
}

fn trim_num(x: f64) -> String {
    let s = format!("{x:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

fn resolve(base: &Path, p: &str) -> PathBuf {
    let p = if let Some(rest) = p.strip_prefix("~/") {
        std::env::var_os("HOME").map_or_else(|| PathBuf::from(p), |h| PathBuf::from(h).join(rest))
    } else {
        PathBuf::from(p)
    };
    if p.is_absolute() { p } else { base.join(p) }
}

fn relative(base: &Path, p: &Path) -> String {
    p.strip_prefix(base)
        .ok()
        .filter(|r| !r.as_os_str().is_empty())
        .unwrap_or(p)
        .to_string_lossy()
        .into_owned()
}

fn parse_clip(v: &str, base: &Path) -> Result<ClipSpec, String> {
    if v == "none" {
        return Ok(ClipSpec::None);
    }
    if let Some(name) = v.strip_prefix("demo:") {
        if !DEMO_CLIPS.contains(&name) {
            return Err(format!("no demo clip {name:?} ({})", DEMO_CLIPS.join(", ")));
        }
        return Ok(ClipSpec::Demo(name.to_string()));
    }
    if let Some((file, part)) = v.rsplit_once('#')
        && let Ok(n) = part.parse::<usize>()
    {
        if n == 0 {
            return Err("MIDI parts are counted from 1".into());
        }
        return Ok(ClipSpec::Midi {
            path: resolve(base, file),
            part: Some(n),
        });
    }
    Ok(ClipSpec::Midi {
        path: resolve(base, v),
        part: None,
    })
}

impl ClipSpec {
    /// Loads the clip, and the tempo its MIDI file asks for, if any.
    pub fn load(&self) -> Result<Sequence, String> {
        match self {
            ClipSpec::None => Ok(Sequence::empty()),
            ClipSpec::Demo(name) => {
                Sequence::demo_clip(name).ok_or_else(|| format!("no demo clip {name:?}"))
            }
            ClipSpec::Midi { path, part } => {
                let bytes =
                    std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
                match part {
                    None => Sequence::from_smf(&bytes),
                    Some(n) => {
                        let mut parts = Sequence::smf_parts(&bytes)?;
                        if *n == 0 || *n > parts.len() {
                            return Err(format!(
                                "{} has {} part(s), not {n}",
                                path.display(),
                                parts.len()
                            ));
                        }
                        Ok(parts.swap_remove(n - 1).sequence)
                    }
                }
            }
        }
    }
}

/// Loads a preset into `params`: a built-in name or a preset file. Returns
/// the preset's warnings.
pub fn load_preset(params: &SynthParams, name: &str) -> Result<Vec<String>, String> {
    let text = match builtin_preset(name) {
        Some(t) => t.to_string(),
        None => std::fs::read_to_string(name).map_err(|e| {
            let names: Vec<&str> = BUILTIN_PRESETS.iter().map(|(n, _)| *n).collect();
            format!("no preset {name:?} ({e}); built in: {}", names.join(", "))
        })?,
    };
    Ok(params.load_preset(&text))
}

/// A track as it runs, from the control side.
pub struct SessionTrack {
    pub spec: TrackSpec,
    /// What plays it, for display ("RuneDSP", the plugin's name, ...).
    pub instrument_name: String,
    /// The built-in synth's parameters, if that is the instrument.
    pub params: Option<Arc<SynthParams>>,
    /// The hosted plugin, if that is the instrument. Must outlive the engine.
    pub clap: Option<ClapInstance>,
    pub clip_beats: f64,
}

/// The control side of a built project.
pub struct Session {
    pub tracks: Vec<SessionTrack>,
    pub tempo: f64,
    /// Things worth telling the user (preset warnings, fallbacks).
    pub warnings: Vec<String>,
}

impl Session {
    /// Finds a track by number (from 1) or by name.
    pub fn find(&self, which: &str) -> Option<usize> {
        if let Ok(n) = which.parse::<usize>() {
            return (n >= 1 && n <= self.tracks.len()).then(|| n - 1);
        }
        self.tracks.iter().position(|t| t.spec.name == which)
    }

    /// The project as it is now: the mixer's settings and every synth
    /// parameter that differs from its default.
    pub fn snapshot(&self, mixer: &Mixer, tempo: f64) -> ProjectSpec {
        let tracks = self
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut spec = t.spec.clone();
                if let Some(s) = mixer.track(i) {
                    spec.volume_db = s.volume_db();
                    spec.pan = s.pan();
                    spec.mute = s.is_muted();
                    spec.solo = s.is_soloed();
                }
                if let Some(params) = &t.params {
                    spec.preset = None;
                    spec.synth = PARAMS
                        .iter()
                        .enumerate()
                        .filter(|(ix, p)| params.get(*ix) != p.default)
                        .map(|(ix, p)| (p.id.to_string(), p.format(params.get(ix))))
                        .collect();
                }
                spec
            })
            .collect();
        ProjectSpec {
            tempo: Some(tempo),
            master_db: mixer.master().volume_db(),
            tracks,
        }
    }
}

/// Builds every track's instrument and clip into a graph. Call before the
/// engine starts, on the main thread (plugins are created here).
pub fn build(spec: &ProjectSpec, sample_rate: f64, max_frames: usize) -> Result<(Graph, Session), String> {
    if spec.tracks.is_empty() {
        return Err("the project has no tracks".into());
    }
    let mut graph = Graph::new(max_frames);
    graph.set_master_volume_db(spec.master_db);
    let mut libs: HashMap<PathBuf, Arc<ClapLibrary>> = HashMap::new();
    let mut warnings = Vec::new();
    let mut file_tempo = None;
    let mut tracks = Vec::new();

    for t in &spec.tracks {
        let clip = t
            .clip
            .load()
            .map_err(|e| format!("track {:?}: {e}", t.name))?;
        file_tempo = file_tempo.or(clip.file_tempo());
        let clip_beats = clip.length_beats();

        let mut params = None;
        let mut clap = None;
        let (node, instrument_name): (Box<dyn Node>, String) = match &t.instrument {
            InstrumentSpec::Plugin { path, id } => {
                let lib = match libs.get(path) {
                    Some(l) => l.clone(),
                    None => {
                        let l = ClapLibrary::load(path).map_err(|e| format!("track {:?}: {e}", t.name))?;
                        libs.insert(path.clone(), l.clone());
                        l
                    }
                };
                let mut inst =
                    ClapInstance::new(&lib, id.as_deref()).map_err(|e| format!("track {:?}: {e}", t.name))?;
                let name = format!("{} {}", inst.descriptor().name, inst.descriptor().version);
                let proc = inst
                    .activate(sample_rate, max_frames as u32)
                    .map_err(|e| format!("track {:?}: {e}", t.name))?;
                clap = Some(inst);
                (Box::new(proc), name)
            }
            InstrumentSpec::TestTone => (Box::new(TestTone::new(sample_rate)), "test tone".into()),
            InstrumentSpec::RuneDsp => {
                let p = Arc::new(SynthParams::new());
                if let Some(preset) = &t.preset {
                    let w = load_preset(&p, preset).map_err(|e| format!("track {:?}: {e}", t.name))?;
                    warnings.extend(w.into_iter().map(|w| format!("track {:?}, preset {preset}: {w}", t.name)));
                }
                for (id, value) in &t.synth {
                    p.set_text(id, value)
                        .map_err(|e| format!("track {:?}: {e}", t.name))?;
                }
                builtin_node(sample_rate, p.clone(), &t.name, &mut warnings, &mut params)?
            }
        };
        graph.add_track(TrackSetup {
            name: t.name.clone(),
            node,
            clip,
            volume_db: t.volume_db,
            pan: t.pan,
            mute: t.mute,
            solo: t.solo,
        });
        tracks.push(SessionTrack {
            spec: t.clone(),
            instrument_name,
            params,
            clap,
            clip_beats,
        });
    }

    let tempo = spec.tempo.or(file_tempo).unwrap_or(120.0);
    Ok((
        graph,
        Session {
            tracks,
            tempo,
            warnings,
        },
    ))
}

#[cfg(feature = "builtin-synth")]
fn builtin_node(
    sample_rate: f64,
    p: Arc<SynthParams>,
    _track: &str,
    _warnings: &mut Vec<String>,
    params: &mut Option<Arc<SynthParams>>,
) -> Result<(Box<dyn Node>, String), String> {
    let synth = crate::builtin_synth::RuneSynth::new(sample_rate, p.clone())?;
    *params = Some(p);
    Ok((Box::new(synth), "RuneDSP".into()))
}

#[cfg(not(feature = "builtin-synth"))]
fn builtin_node(
    sample_rate: f64,
    _p: Arc<SynthParams>,
    track: &str,
    warnings: &mut Vec<String>,
    _params: &mut Option<Arc<SynthParams>>,
) -> Result<(Box<dyn Node>, String), String> {
    warnings.push(format!(
        "track {track:?}: built without the built-in synth, playing a test tone"
    ));
    Ok((Box::new(TestTone::new(sample_rate)), "test tone".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "\
# a song
tempo = 128
master = -3

[track bass]
preset = moog-bass
clip = demo:bass   # the built-in one
volume = -2.5
pan = -0.25
mute = on
synth.cutoff = 600
colour = red

[track keys]
instrument = plugin
plugin = plugins/keys.clap
clip = midi/song.mid#2

[track tone]
instrument = test-tone
clip = none
solo = yes
";

    #[test]
    fn parses_a_project() {
        let base = Path::new("/songs");
        let (p, warnings) = ProjectSpec::parse(TEXT, base).unwrap();
        assert_eq!(p.tempo, Some(128.0));
        assert_eq!(p.master_db, -3.0);
        assert_eq!(p.tracks.len(), 3);
        let bass = &p.tracks[0];
        assert_eq!(bass.instrument, InstrumentSpec::RuneDsp);
        assert_eq!(bass.preset.as_deref(), Some("moog-bass"));
        assert_eq!(bass.clip, ClipSpec::Demo("bass".into()));
        assert_eq!((bass.volume_db, bass.pan, bass.mute, bass.solo), (-2.5, -0.25, true, false));
        assert_eq!(bass.synth, vec![("cutoff".to_string(), "600".to_string())]);
        assert_eq!(
            p.tracks[1].instrument,
            InstrumentSpec::Plugin {
                path: "/songs/plugins/keys.clap".into(),
                id: None
            }
        );
        assert_eq!(
            p.tracks[1].clip,
            ClipSpec::Midi {
                path: "/songs/midi/song.mid".into(),
                part: Some(2)
            }
        );
        assert_eq!(p.tracks[2].instrument, InstrumentSpec::TestTone);
        assert!(p.tracks[2].solo);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("colour"), "{warnings:?}");
    }

    #[test]
    fn text_round_trips() {
        let base = Path::new("/songs");
        let (p, _) = ProjectSpec::parse(TEXT, base).unwrap();
        let again = ProjectSpec::parse(&p.to_text(base), base).unwrap().0;
        assert_eq!(p, again);
        assert!(p.to_text(base).contains("plugin = plugins/keys.clap"));
        let demo = ProjectSpec::demo();
        assert_eq!(ProjectSpec::parse(&demo.to_text(base), base).unwrap().0, demo);
    }

    #[test]
    fn rejects_what_would_build_the_wrong_song() {
        let base = Path::new("/");
        for bad in [
            "volume = 3",                                // no track yet: just unknown
            "[track a]\nvolume = loud",                  // not a number
            "[track a]\ninstrument = plugin",            // no plugin path
            "[track a]\ninstrument = piano",             // unknown instrument
            "[track a]\nclip = demo:drums",              // no such demo
            "[track a]\nsynth.cutoff = abc",             // bad synth value
            "[track a]\nmute = maybe",                   // not on/off
            "[a]",                                       // bad section
            "tempo = 5",                                 // out of range
        ] {
            let r = ProjectSpec::parse(bad, base);
            if bad == "volume = 3" {
                assert_eq!(r.unwrap().1.len(), 1);
            } else {
                assert!(r.is_err(), "{bad:?} should fail");
            }
        }
    }

    #[test]
    fn builds_tracks_and_snapshots_the_mixer() {
        let mut spec = ProjectSpec::demo();
        for t in &mut spec.tracks {
            t.instrument = InstrumentSpec::TestTone;
        }
        spec.tracks.push(TrackSpec::new("live", InstrumentSpec::TestTone, ClipSpec::None));
        let (graph, session) = build(&spec, 48_000.0, 256).unwrap();
        assert_eq!(graph.len(), 4);
        assert_eq!(session.find("2"), Some(1));
        assert_eq!(session.find("pad"), Some(2));
        assert_eq!(session.find("9"), None);

        let (_engine, handle) =
            crate::engine::Engine::new(graph, crate::transport::Transport::new(48_000.0, 120.0));
        handle.mixer().track(0).unwrap().set_volume_db(-12.0);
        handle.mixer().track(3).unwrap().set_solo(true);
        handle.mixer().master().set_volume_db(-1.0);
        let snap = session.snapshot(handle.mixer(), 100.0);
        assert_eq!(snap.tempo, Some(100.0));
        assert_eq!(snap.master_db, -1.0);
        assert_eq!(snap.tracks[0].volume_db, -12.0);
        assert!(snap.tracks[3].solo);
        assert_eq!(snap.tracks[1].pan, 0.35);
        assert_eq!(snap.tracks[2].volume_db, -6.0);
    }

    #[test]
    fn comments_keep_midi_parts() {
        assert_eq!(strip_comment("clip = a.mid#2 # note"), "clip = a.mid#2 ");
        assert_eq!(strip_comment("# all"), "");
    }
}
