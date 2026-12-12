//! A song as a plain text file: tempo, master level, and tracks, each with
//! its instrument, sound, clip and mixer settings.
//!
//! ```text
//! # mini-daw project
//! tempo = 120
//! master = -3
//! reverb.return = -2            # the shared reverb's return level
//! reverb.decay = 2.5            # any reverb setting
//! master.fx1 = eq               # insert effects on the master, fx1 to fx4
//! master.fx1.high_gain = 1.5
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
//! send.reverb = -12             # post-fader send to the reverb, dB or off
//! fx1 = eq                      # insert effects, fx1 to fx4, in order
//! fx1.lowcut = 40
//! fx1.bypass = off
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
use crate::fx::{FX_SLOTS, FxChainControls, FxKind, REVERB_PARAMS};
use crate::graph::{Graph, Node, TestTone, TrackSetup};
use crate::mixer::{MIN_VOLUME_DB, Mixer};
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

/// An effect in an insert slot.
#[derive(Debug, Clone, PartialEq)]
pub struct FxSpec {
    pub kind: FxKind,
    pub bypass: bool,
    /// Settings that differ from the defaults, as (id, value) text.
    pub params: Vec<(String, String)>,
}

/// The insert slots of a track or the master, in order. `None` is empty.
pub type FxSlots = [Option<FxSpec>; FX_SLOTS];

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
    /// Send to the reverb in dB; `MIN_VOLUME_DB` is off.
    pub send_db: f32,
    pub fx: FxSlots,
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
            send_db: MIN_VOLUME_DB,
            fx: Default::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSpec {
    /// None: take the first MIDI file's tempo, or 120.
    pub tempo: Option<f64>,
    pub master_db: f32,
    pub master_fx: FxSlots,
    pub reverb_return_db: f32,
    /// Reverb settings that differ from the defaults, as (id, value) text.
    pub reverb: Vec<(String, String)>,
    pub tracks: Vec<TrackSpec>,
}

impl Default for ProjectSpec {
    fn default() -> Self {
        Self {
            tempo: None,
            master_db: 0.0,
            master_fx: Default::default(),
            reverb_return_db: 0.0,
            reverb: Vec::new(),
            tracks: Vec::new(),
        }
    }
}

impl ProjectSpec {
    /// The demo song: bass, arpeggio and pad on the built-in synth.
    /// With an EQ on every track, a compressor on the bass, a delay on the
    /// arpeggio, and the arpeggio and pad in the reverb.
    pub fn demo() -> Self {
        // adds an effect in the second slot
        let with = |mut t: TrackSpec, kind: FxKind, params: &[(&str, &str)]| {
            t.fx[1] = Some(FxSpec {
                kind,
                bypass: false,
                params: params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            });
            t
        };
        let track = |name: &str, preset: &str, volume_db: f32, pan: f32, send_db: f32, eq: &[(&str, &str)]| TrackSpec {
            preset: Some(preset.to_string()),
            volume_db,
            pan,
            send_db,
            fx: [
                Some(FxSpec {
                    kind: FxKind::Eq,
                    bypass: false,
                    params: eq.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                }),
                None,
                None,
                None,
            ],
            ..TrackSpec::new(name, InstrumentSpec::RuneDsp, ClipSpec::Demo(name.to_string()))
        };
        Self {
            tempo: Some(120.0),
            tracks: vec![
                with(
                    track("bass", "moog-bass", 4.0, 0.0, MIN_VOLUME_DB, &[
                        ("lowcut", "30"),
                        ("mid_freq", "350"),
                        ("mid_gain", "-3"),
                    ]),
                    FxKind::Compressor,
                    &[("threshold", "-18"), ("ratio", "4"), ("attack", "8"), ("release", "150"), ("makeup", "4")],
                ),
                with(
                    track("arp", "pluck", -4.0, 0.35, -5.0, &[
                        ("lowcut", "150"),
                        ("high_gain", "2"),
                    ]),
                    FxKind::Delay,
                    &[("sync", "1/8."), ("feedback", "0.35"), ("mix", "0.35"), ("tone", "4000")],
                ),
                track("pad", "pad", -6.0, -0.3, -3.0, &[
                    ("lowcut", "200"),
                    ("mid_freq", "500"),
                    ("mid_gain", "-2"),
                ]),
            ],
            ..Self::default()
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
                    "reverb.return" => p.reverb_return_db = number(value).map_err(at)? as f32,
                    k if k.starts_with("reverb.") => {
                        let id = &k["reverb.".len()..];
                        match REVERB_PARAMS.iter().find(|s| s.id == id) {
                            Some(spec) => {
                                spec.parse(value).map_err(at)?;
                                p.reverb.push((id.to_string(), value.to_string()));
                            }
                            None => warnings.push(at(format!("unknown reverb setting {id:?}"))),
                        }
                    }
                    k if k.starts_with("master.") && parse_fx(&k["master.".len()..], value, &mut p.master_fx).map_err(at)? => {}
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
                "send.reverb" => {
                    t.send_db = if value.eq_ignore_ascii_case("off") {
                        MIN_VOLUME_DB
                    } else {
                        (number(value).map_err(at)? as f32).max(MIN_VOLUME_DB)
                    }
                }
                k if parse_fx(k, value, &mut t.fx).map_err(at)? => {}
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
        if self.reverb_return_db != 0.0 {
            s.push_str(&format!("reverb.return = {}\n", trim_num(self.reverb_return_db as f64)));
        }
        for (id, value) in &self.reverb {
            s.push_str(&format!("reverb.{id} = {value}\n"));
        }
        fx_text(&mut s, "master.", &self.master_fx);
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
            if t.send_db > MIN_VOLUME_DB {
                s.push_str(&format!("send.reverb = {}\n", trim_num(t.send_db as f64)));
            }
            fx_text(&mut s, "", &t.fx);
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
            tracks,
            ..Self::default()
        })
    }
}

/// Reads `fx1 = eq`, `fx1 = none`, `fx1.bypass = on` or `fx1.low_gain = 3`.
/// Returns false for keys that are not about effects.
fn parse_fx(key: &str, value: &str, slots: &mut FxSlots) -> Result<bool, String> {
    let Some(rest) = key.strip_prefix("fx") else {
        return Ok(false);
    };
    let (num, param) = match rest.split_once('.') {
        Some((n, p)) => (n, Some(p)),
        None => (rest, None),
    };
    let Ok(n) = num.parse::<usize>() else {
        return Ok(false);
    };
    if !(1..=FX_SLOTS).contains(&n) {
        return Err(format!("effect slots are fx1 to fx{FX_SLOTS}"));
    }
    let slot = &mut slots[n - 1];
    match param {
        None if value.eq_ignore_ascii_case("none") => *slot = None,
        None => {
            *slot = Some(FxSpec {
                kind: FxKind::from_id(value)?,
                bypass: false,
                params: Vec::new(),
            })
        }
        Some(p) => {
            let fx = slot
                .as_mut()
                .ok_or_else(|| format!("put an effect in the slot (fx{n} = eq) before {key}"))?;
            if p == "bypass" {
                fx.bypass = switch(value)?;
            } else {
                let spec = fx
                    .kind
                    .params()
                    .iter()
                    .find(|s| s.id == p)
                    .ok_or_else(|| format!("{} has no setting {p:?}", fx.kind.id()))?;
                spec.parse(value)?;
                fx.params.push((p.to_string(), value.to_string()));
            }
        }
    }
    Ok(true)
}

fn fx_text(s: &mut String, prefix: &str, slots: &FxSlots) {
    for (i, slot) in slots.iter().enumerate() {
        let Some(fx) = slot else { continue };
        let n = i + 1;
        s.push_str(&format!("{prefix}fx{n} = {}\n", fx.kind.id()));
        if fx.bypass {
            s.push_str(&format!("{prefix}fx{n}.bypass = on\n"));
        }
        for (id, value) in &fx.params {
            s.push_str(&format!("{prefix}fx{n}.{id} = {value}\n"));
        }
    }
}

/// Puts a spec's effects into a strip's slots.
fn apply_fx(slots: &FxSlots, controls: &FxChainControls) -> Result<(), String> {
    for (slot, ctl) in slots.iter().zip(controls.slots()) {
        ctl.set_kind(slot.as_ref().map(|f| f.kind));
        if let Some(fx) = slot {
            ctl.set_bypass(fx.bypass);
            for (id, value) in &fx.params {
                ctl.set_text(id, value)?;
            }
        }
    }
    Ok(())
}

/// The effects in a strip's slots, as a spec.
fn read_fx(controls: &FxChainControls) -> FxSlots {
    std::array::from_fn(|i| {
        let ctl = &controls.slots()[i];
        ctl.kind().map(|kind| FxSpec {
            kind,
            bypass: ctl.is_bypassed(),
            params: ctl.changed(),
        })
    })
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
                    spec.send_db = s.send_db();
                    spec.fx = read_fx(s.fx());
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
            master_fx: read_fx(mixer.master().fx()),
            reverb_return_db: mixer.reverb_return().volume_db(),
            reverb: mixer.reverb().changed(),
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
    apply_fx(&spec.master_fx, graph.master_strip().fx()).map_err(|e| format!("master: {e}"))?;
    graph.reverb_return_strip().set_volume_db(spec.reverb_return_db);
    for (id, value) in &spec.reverb {
        graph.reverb_controls().set_text(id, value).map_err(|e| format!("reverb: {e}"))?;
    }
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
        let index = graph.add_track(TrackSetup {
            name: t.name.clone(),
            node,
            clip,
            volume_db: t.volume_db,
            pan: t.pan,
            mute: t.mute,
            solo: t.solo,
        });
        let strip = graph.track_strip(index).expect("just added");
        strip.set_send_db(t.send_db);
        apply_fx(&t.fx, strip.fx()).map_err(|e| format!("track {:?}: {e}", t.name))?;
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

    const FX_TEXT: &str = "\
reverb.return = -2
reverb.decay = 3.5
master.fx1 = eq
master.fx1.high_gain = 1.5

[track keys]
instrument = test-tone
send.reverb = -12
fx1 = eq
fx1.lowcut = 80
fx1.bypass = on
fx3 = eq
fx3.mid_gain = -4
fx4 = delay
fx4.sync = 1/4
fx4.pingpong = off
fx2 = comp
fx2.ratio = 6

[track dry]
instrument = test-tone
send.reverb = off
";

    #[test]
    fn effects_sends_and_reverb_round_trip() {
        let base = Path::new("/");
        let (p, warnings) = ProjectSpec::parse(FX_TEXT, base).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(p.reverb_return_db, -2.0);
        assert_eq!(p.reverb, vec![("decay".to_string(), "3.5".to_string())]);
        assert_eq!(p.master_fx[0].as_ref().unwrap().kind, FxKind::Eq);
        let keys = &p.tracks[0];
        assert_eq!(keys.send_db, -12.0);
        let fx1 = keys.fx[0].as_ref().unwrap();
        assert!(fx1.bypass);
        assert_eq!(fx1.params, vec![("lowcut".to_string(), "80".to_string())]);
        assert_eq!(keys.fx[1].as_ref().unwrap().kind, FxKind::Compressor);
        assert_eq!(keys.fx[3].as_ref().unwrap().params[0], ("sync".to_string(), "1/4".to_string()));
        assert_eq!(p.tracks[1].send_db, MIN_VOLUME_DB);
        assert_eq!(ProjectSpec::parse(&p.to_text(base), base).unwrap().0, p);
    }

    #[test]
    fn rejects_bad_effects() {
        let base = Path::new("/");
        for bad in [
            "[track a]\nfx5 = eq",              // only four slots
            "[track a]\nfx1 = flanger",         // no such effect
            "[track a]\nfx1.lowcut = 40",       // no effect in the slot yet
            "[track a]\nfx1 = eq\nfx1.colour = 2", // no such setting
            "[track a]\nfx1 = eq\nfx1.low_gain = x",
            "[track a]\nfx1 = delay\nfx1.sync = 1/3",   // not a note value
            "[track a]\nsend.reverb = loud",
            "reverb.decay = long",
            "master.fx1.lowcut = 40",
        ] {
            assert!(ProjectSpec::parse(bad, base).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn builds_effects_and_snapshots_them() {
        let base = Path::new("/");
        let (spec, _) = ProjectSpec::parse(FX_TEXT, base).unwrap();
        let (graph, session) = build(&spec, 48_000.0, 256).unwrap();
        let (_engine, handle) =
            crate::engine::Engine::new(graph, crate::transport::Transport::new(48_000.0, 120.0));
        let mixer = handle.mixer();
        let fx = mixer.track(0).unwrap().fx();
        assert_eq!(fx.slots()[0].kind(), Some(FxKind::Eq));
        assert!(fx.slots()[0].is_bypassed());
        assert_eq!(fx.slots()[0].get(0), 80.0);
        assert_eq!(mixer.reverb().get(0), 3.5);
        assert_eq!(mixer.reverb_return().volume_db(), -2.0);

        // the snapshot is the file again, then follows changes
        assert_eq!(session.snapshot(mixer, 120.0).tracks, spec.tracks);
        fx.slots()[2].set_kind(None);
        mixer.track(1).unwrap().set_send_db(-20.0);
        mixer.reverb().set_text("damp", "4000").unwrap();
        let snap = session.snapshot(mixer, 120.0);
        assert!(snap.tracks[0].fx[2].is_none());
        assert_eq!(snap.tracks[1].send_db, -20.0);
        assert!(snap.reverb.contains(&("damp".to_string(), "4000".to_string())));
        assert_eq!(snap.master_fx, spec.master_fx);
    }

    #[test]
    fn comments_keep_midi_parts() {
        assert_eq!(strip_comment("clip = a.mid#2 # note"), "clip = a.mid#2 ");
        assert_eq!(strip_comment("# all"), "");
    }
}
