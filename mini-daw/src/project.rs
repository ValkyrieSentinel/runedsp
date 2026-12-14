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
//! limiter.ceiling = -1          # the master limiter's ceiling, dBTP
//!
//! [track bass]
//! instrument = runedsp          # runedsp, plugin or test-tone
//! preset = moog-bass            # a built-in preset or a preset file
//! clip = demo:bass              # demo:NAME, song.mid, song.mid#2 or none
//!                               # (the clip loops for the whole song)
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
//!
//! [track lead]                  # clips placed along the song instead:
//! item = 0 16 lead.mid          # from beat 0, for 16 beats (looping)
//! item = 32 8 from 4 lead.mid   # from beat 32, 8 beats, from the clip's beat 4
//! item = 48 4 none              # an empty clip, to write notes into
//! ```
//!
//! `ProjectSpec` is the file; `build` turns it into a graph of running
//! instruments plus a `Session` that keeps the control side's handles, and
//! `Session::snapshot` turns the live state back into a file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::clap_host::{ClapInstance, ClapLibrary};
use crate::event::MidiEvent;
use crate::fx::{FX_SLOTS, FxChainControls, FxKind, REVERB_PARAMS};
use crate::engine::EngineHandle;
use crate::graph::{Graph, NewTrack, Node, Sidechain, TestTone, TrackSetup};
use crate::mixer::{MAX_TRACKS, MIN_VOLUME_DB, Mixer};
use crate::sequence::{DEMO_CLIPS, SeqEvent, Sequence};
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

/// A clip placed along a track. It plays from `start` for its length,
/// looping the clip from `offset` on.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemSpec {
    pub clip: ClipSpec,
    /// Where it starts in the song, in beats.
    pub start: f64,
    /// How long it plays, in beats. None: to the end of the song, the way an
    /// older project's `clip =` line plays.
    pub length: Option<f64>,
    /// Where in the clip it starts playing, in beats.
    pub offset: f64,
}

impl ItemSpec {
    /// A clip that loops from the start of the song to its end.
    pub fn whole_song(clip: ClipSpec) -> Self {
        Self { clip, start: 0.0, length: None, offset: 0.0 }
    }

    /// A clip that plays from `start` for `length` beats.
    pub fn at(clip: ClipSpec, start: f64, length: f64) -> Self {
        Self { clip, start, length: Some(length), offset: 0.0 }
    }

    /// How long it plays in a song `song` beats long.
    pub fn beats(&self, song: f64) -> f64 {
        self.length.unwrap_or(song - self.start).max(0.0)
    }

    /// Where it stops, in a song `song` beats long.
    pub fn end(&self, song: f64) -> f64 {
        self.start + self.beats(song)
    }
}

/// Rounds to the ticks of the MIDI files we write (960 a beat), so positions
/// survive a save.
pub fn to_ticks(beats: f64) -> f64 {
    (beats * 960.0).round() / 960.0
}

/// `beats` rounded up to whole 4/4 bars, at least one.
pub fn whole_bars(beats: f64) -> f64 {
    ((beats - 1e-9) / 4.0).ceil().max(1.0) * 4.0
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
    /// The clips along the song, in no particular order.
    pub items: Vec<ItemSpec>,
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
            items: match clip {
                ClipSpec::None => Vec::new(),
                c => vec![ItemSpec::whole_song(c)],
            },
            volume_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            send_db: MIN_VOLUME_DB,
            fx: Default::default(),
        }
    }

    /// Loads every item's clip, in the order of `items`. An empty item gets
    /// an empty clip as long as the item, in whole bars.
    pub fn load_clips(&self) -> Result<Vec<Sequence>, String> {
        self.items
            .iter()
            .map(|i| match i.clip {
                ClipSpec::None => Ok(Sequence::new(Vec::new(), whole_bars(i.length.unwrap_or(4.0)))),
                ref c => c.load(),
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSpec {
    /// None: take the first MIDI file's tempo, or 120.
    pub tempo: Option<f64>,
    pub master_db: f32,
    pub master_fx: FxSlots,
    /// The master limiter's ceiling in dBTP.
    pub limiter_ceiling_db: f32,
    pub reverb_return_db: f32,
    /// Reverb settings that differ from the defaults, as (id, value) text.
    pub reverb: Vec<(String, String)>,
    /// One track ducking another (`sidechain.from = kick`, ...).
    pub sidechain: Option<SidechainSpec>,
    pub tracks: Vec<TrackSpec>,
}

/// The sidechain route as saved: tracks by name.
#[derive(Debug, Clone, PartialEq)]
pub struct SidechainSpec {
    pub from: String,
    pub to: String,
    /// How deep it ducks, 0 to 1.
    pub amount: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
}

impl SidechainSpec {
    pub fn new(from: &str, to: &str) -> Self {
        Self { from: from.into(), to: to.into(), amount: 0.65, attack_ms: 2.0, release_ms: 90.0 }
    }
}

impl Default for ProjectSpec {
    fn default() -> Self {
        Self {
            tempo: None,
            master_db: 0.0,
            master_fx: Default::default(),
            limiter_ceiling_db: crate::dsp::limiter::DEFAULT_CEILING_DB,
            reverb_return_db: 0.0,
            reverb: Vec::new(),
            sidechain: None,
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
        // per track: whether it uses `clip =` or `item =` lines
        let mut clip_line: Vec<Option<&str>> = Vec::new();
        let mut sidechain: Option<SidechainSpec> = None;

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
                clip_line.push(None);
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
                    "limiter.ceiling" => {
                        use crate::dsp::limiter::{MAX_CEILING_DB, MIN_CEILING_DB};
                        let db = number(value).map_err(at)? as f32;
                        if !(MIN_CEILING_DB..=MAX_CEILING_DB).contains(&db) {
                            return Err(at(format!("limiter.ceiling is {MIN_CEILING_DB} to {MAX_CEILING_DB} dBTP")));
                        }
                        p.limiter_ceiling_db = db;
                    }
                    k if k.starts_with("sidechain.") => {
                        let sc = sidechain.get_or_insert_with(|| SidechainSpec::new("", ""));
                        match &k["sidechain.".len()..] {
                            "from" => sc.from = value.to_string(),
                            "to" => sc.to = value.to_string(),
                            "amount" => sc.amount = (number(value).map_err(at)? as f32).clamp(0.0, 1.0),
                            "attack" => sc.attack_ms = (number(value).map_err(at)? as f32).clamp(0.1, 500.0),
                            "release" => sc.release_ms = (number(value).map_err(at)? as f32).clamp(1.0, 2000.0),
                            other => warnings.push(at(format!("unknown sidechain setting {other:?}"))),
                        }
                    }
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
                    t.preset = Some(if builtin_preset(value).is_some() || saved_preset_name(base, value) {
                        value.to_string()
                    } else {
                        resolve(base, value).to_string_lossy().into_owned()
                    })
                }
                "clip" | "item" => {
                    if clip_line[i].is_some_and(|k| k != key) {
                        return Err(at("a track has either one `clip =` line or `item =` lines".into()));
                    }
                    clip_line[i] = Some(if key == "clip" { "clip" } else { "item" });
                    if key == "clip" {
                        t.items = match parse_clip(value, base).map_err(at)? {
                            ClipSpec::None => Vec::new(),
                            c => vec![ItemSpec::whole_song(c)],
                        };
                    } else {
                        t.items.push(parse_item(value, base).map_err(at)?);
                    }
                }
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
        if let Some(sc) = sidechain {
            if sc.from.is_empty() || sc.to.is_empty() {
                return Err("the sidechain needs both `sidechain.from` and `sidechain.to`".into());
            }
            p.sidechain = Some(sc);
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
        if self.limiter_ceiling_db != crate::dsp::limiter::DEFAULT_CEILING_DB {
            s.push_str(&format!("limiter.ceiling = {}\n", trim_num(self.limiter_ceiling_db as f64)));
        }
        for (id, value) in &self.reverb {
            s.push_str(&format!("reverb.{id} = {value}\n"));
        }
        if let Some(sc) = &self.sidechain {
            s.push_str(&format!("sidechain.from = {}\nsidechain.to = {}\n", sc.from, sc.to));
            s.push_str(&format!("sidechain.amount = {}\n", trim_num(sc.amount as f64)));
            s.push_str(&format!("sidechain.attack = {}\n", trim_num(sc.attack_ms as f64)));
            s.push_str(&format!("sidechain.release = {}\n", trim_num(sc.release_ms as f64)));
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
                let p = if builtin_preset(p).is_some() || !Path::new(p).is_absolute() {
                    p.clone()
                } else {
                    relative(base, Path::new(p))
                };
                s.push_str(&format!("preset = {p}\n"));
            }
            match t.items.as_slice() {
                [] => s.push_str("clip = none\n"),
                [i] if i.length.is_none() && i.start == 0.0 && i.offset == 0.0 => {
                    s.push_str(&format!("clip = {}\n", clip_value(base, &i.clip)));
                }
                items => {
                    let mut items: Vec<&ItemSpec> = items.iter().collect();
                    items.sort_by(|a, b| a.start.total_cmp(&b.start));
                    for i in items {
                        let from = if i.offset > 0.0 { format!(" from {}", beats_num(i.offset)) } else { String::new() };
                        s.push_str(&format!(
                            "item = {} {}{from} {}\n",
                            beats_num(i.start),
                            beats_num(i.length.unwrap_or(4.0)),
                            clip_value(base, &i.clip)
                        ));
                    }
                }
            }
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
        Ok(Self { tracks, ..Self::default() })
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

/// True for `preset = NAME` naming a saved sound rather than a file next to
/// the project.
fn saved_preset_name(base: &Path, value: &str) -> bool {
    !is_path(value) && !base.join(value).exists() && preset_path(&presets_dir(), value).exists()
}

fn resolve(base: &Path, p: &str) -> PathBuf {
    let p = if let Some(rest) = p.strip_prefix("~/") {
        home_dir().map_or_else(|| PathBuf::from(p), |h| h.join(rest))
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

/// A position or length in beats, as written in the file.
fn beats_num(x: f64) -> String {
    let s = format!("{:.6}", to_ticks(x));
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

fn clip_value(base: &Path, c: &ClipSpec) -> String {
    match c {
        ClipSpec::None => "none".to_string(),
        ClipSpec::Demo(name) => format!("demo:{name}"),
        ClipSpec::Midi { path, part: None } => relative(base, path),
        ClipSpec::Midi { path, part: Some(n) } => format!("{}#{n}", relative(base, path)),
    }
}

/// Reads `START LENGTH CLIP` or `START LENGTH from OFFSET CLIP`, in beats.
fn parse_item(v: &str, base: &Path) -> Result<ItemSpec, String> {
    let usage = || "an item looks like `item = START LENGTH CLIP`, in beats, or `item = START LENGTH from OFFSET CLIP`".to_string();
    fn word(s: &str) -> Option<(&str, &str)> {
        let s = s.trim_start();
        let end = s.find(char::is_whitespace).unwrap_or(s.len());
        (end > 0).then(|| (&s[..end], s[end..].trim_start()))
    }
    let beats = |w: &str| number(w).map(to_ticks);
    let (start, rest) = word(v).ok_or_else(usage)?;
    let (length, mut rest) = word(rest).ok_or_else(usage)?;
    let (start, length) = (beats(start)?, beats(length)?);
    if start < 0.0 {
        return Err("an item starts at beat 0 or later".into());
    }
    if length <= 0.0 {
        return Err("an item is longer than 0 beats".into());
    }
    let mut offset = 0.0;
    if let Some(("from", r)) = word(rest) {
        let (o, r) = word(r).ok_or_else(usage)?;
        offset = beats(o)?;
        if offset < 0.0 {
            return Err("an item plays its clip from beat 0 or later".into());
        }
        rest = r;
    }
    if rest.is_empty() {
        return Err(usage());
    }
    Ok(ItemSpec { clip: parse_clip(rest, base)?, start, length: Some(length), offset })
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
    load_preset_from(params, name, &presets_dir())
}

/// Loads a preset by name: a built-in one, one saved in `dir`, or a file.
pub fn load_preset_from(params: &SynthParams, name: &str, dir: &Path) -> Result<Vec<String>, String> {
    let name = name.trim();
    let text = match builtin_preset(name) {
        Some(t) => t.to_string(),
        None => {
            let saved = preset_path(dir, name);
            let file = if saved.exists() { saved } else { expand_home(name) };
            std::fs::read_to_string(&file).map_err(|e| {
                let names: Vec<&str> = BUILTIN_PRESETS.iter().map(|(n, _)| *n).collect();
                format!("no preset {name:?} ({e}); built in: {}", names.join(", "))
            })?
        }
    };
    Ok(params.load_preset(&text))
}

/// The user's home folder: `$HOME`, or `%USERPROFILE%` on Windows.
pub fn home_dir() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Where saved sounds go, so that every project can load them by name:
/// `~/.config/mini-daw/presets` (or under `$XDG_CONFIG_HOME`; on Windows
/// under `%APPDATA%`).
pub fn presets_dir() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                std::env::var_os("APPDATA").filter(|v| !v.is_empty()).map(PathBuf::from)
            } else {
                None
            }
        })
        .or_else(|| home_dir().map(|h| h.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    config.join("mini-daw").join("presets")
}

/// A preset's file: a plain name is `NAME.preset` in `dir`; a name with a
/// slash (or starting with `~`) is a path of its own.
pub fn preset_path(dir: &Path, name: &str) -> PathBuf {
    let name = name.trim();
    if is_path(name) {
        return expand_home(name);
    }
    if name.ends_with(".preset") { dir.join(name) } else { dir.join(format!("{name}.preset")) }
}

/// The sounds saved in `dir`, by name, in order.
pub fn saved_presets(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "preset") && p.is_file())
        .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// Saves the sound as `name` (see [`preset_path`]) and says where it went.
/// A built-in preset's name is refused: loading it would give the built-in.
pub fn save_preset(params: &SynthParams, dir: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("give the sound a name first".into());
    }
    let file = preset_path(dir, name);
    let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if stem.is_empty() || stem.starts_with('.') {
        return Err(format!("{name:?} is not a name a preset can have"));
    }
    if !is_path(name) && builtin_preset(&stem).is_some() {
        return Err(format!("{stem} is a built-in preset, pick another name"));
    }
    if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot make {}: {e}", parent.display()))?;
    }
    crate::recovery::write_atomic(&file, params.to_preset(&stem).as_bytes()).map_err(|e| format!("cannot save {}: {e}", file.display()))?;
    Ok(file)
}

fn is_path(name: &str) -> bool {
    name.contains('/') || name.contains('\\') || name.starts_with('~')
}

fn expand_home(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home_dir().map_or_else(|| PathBuf::from(p), |h| h.join(rest)),
        None => PathBuf::from(p),
    }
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
    /// Each item's clip, in the order of `spec.items`.
    pub clips: Vec<Sequence>,
}

/// The control side of a built project.
pub struct Session {
    pub tracks: Vec<SessionTrack>,
    pub tempo: f64,
    /// Things worth telling the user (preset warnings, fallbacks).
    pub warnings: Vec<String>,
    /// Goes up with every change to the clips along the song, so a view of
    /// them knows when to look again.
    pub version: u64,
    /// The tracks the engine does not have the latest clips of yet (see
    /// `control::send_song`), and the song length it has.
    pub unsent: Vec<bool>,
    pub sent_beats: f64,
}

/// The song's length in beats: up to the end of the last item, in whole bars.
/// An item that plays to the end of the song counts its clip's length, so an
/// older project is as long as its longest clip.
pub fn song_beats<'a>(tracks: impl IntoIterator<Item = (&'a [ItemSpec], &'a [Sequence])>) -> f64 {
    let mut end = 0.0f64;
    for (items, clips) in tracks {
        for (i, c) in items.iter().zip(clips) {
            end = end.max(i.start + i.length.unwrap_or(c.length_beats()));
        }
    }
    whole_bars(end)
}

/// A track's items laid out along a song `song` beats long, as one clip that
/// long. Each item loops its clip from its offset for as long as it plays;
/// a note cut by the item's start is left out, one cut by its end ends there.
pub fn lay_out(items: &[ItemSpec], clips: &[Sequence], song: f64) -> Sequence {
    let mut out = Vec::new();
    for (item, clip) in items.iter().zip(clips) {
        let len = clip.length_beats();
        let (from, to) = (item.start.max(0.0), item.end(song).min(song));
        if to <= from || len <= 0.0 || clip.events().is_empty() {
            continue;
        }
        // where the clip's first pass starts in the song
        let origin = item.start - item.offset.rem_euclid(len);
        let mut held: Vec<(u8, u8)> = Vec::new();
        let mut pass = 0.0;
        'passes: while origin + pass < to && pass < len * 100_000.0 {
            for e in clip.events() {
                let beat = origin + pass + e.beat;
                if beat >= to {
                    break 'passes;
                }
                let ch = e.data[0] & 0x0F;
                let ev = MidiEvent::new(0, e.data);
                if let Some((key, _)) = ev.as_note_on() {
                    if beat < from {
                        continue;
                    }
                    held.push((ch, key));
                } else if let Some(key) = ev.as_note_off() {
                    match held.iter().position(|&(c, k)| c == ch && k == key) {
                        Some(at) => {
                            held.swap_remove(at);
                        }
                        None => continue, // its note on was cut off
                    }
                } else if beat < from {
                    continue;
                }
                out.push(SeqEvent { beat, data: e.data });
            }
            pass += len;
        }
        for (ch, key) in held {
            out.push(SeqEvent { beat: to, data: [0x80 | ch, key, 0] });
        }
    }
    Sequence::new(out, song)
}

impl Session {
    /// Finds a track by number (from 1) or by name.
    pub fn find(&self, which: &str) -> Option<usize> {
        if let Ok(n) = which.parse::<usize>() {
            return (n >= 1 && n <= self.tracks.len()).then(|| n - 1);
        }
        self.tracks.iter().position(|t| t.spec.name == which)
    }

    /// The song's length in beats, see `song_beats`.
    pub fn song_beats(&self) -> f64 {
        song_beats(self.tracks.iter().map(|t| (t.spec.items.as_slice(), t.clips.as_slice())))
    }

    /// What a track plays along the song, see `lay_out`.
    pub fn laid_out(&self, track: usize) -> Sequence {
        let t = &self.tracks[track];
        lay_out(&t.spec.items, &t.clips, self.song_beats())
    }

    /// Gives every item that plays to the end of the song the length it has
    /// now, so it stays put while other items move.
    fn pin_lengths(&mut self) {
        let song = self.song_beats();
        for t in &mut self.tracks {
            for i in &mut t.spec.items {
                if i.length.is_none() {
                    i.length = Some(whole_bars(i.beats(song)));
                }
            }
        }
    }

    fn touched(&mut self, track: usize) {
        self.version += 1;
        if let Some(u) = self.unsent.get_mut(track) {
            *u = true;
        }
    }

    /// Adds an empty track to the running song: its instrument, a strip in
    /// the mixer and a track in the engine. Clips go on it with `add_item`.
    pub fn add_track(&mut self, spec: TrackSpec, sample_rate: f64, handle: &mut EngineHandle) -> Result<usize, String> {
        let mixer = handle.mixer().clone();
        if mixer.tracks().len() != self.tracks.len() {
            return Err("the mixer and the song disagree on the tracks; save and open the project again".into());
        }
        if self.tracks.len() >= MAX_TRACKS {
            return Err(format!("a song has at most {MAX_TRACKS} tracks"));
        }
        if !handle.can_add_track() {
            return Err("the engine is busy, try again".into());
        }
        let max_frames = handle.max_frames();
        let mut warnings = Vec::new();
        let inst = instrument(&spec, sample_rate, max_frames, &mut HashMap::new(), &mut warnings)?;
        let setup = TrackSetup {
            name: spec.name.clone(),
            node: inst.node,
            clip: Sequence::empty(),
            volume_db: spec.volume_db,
            pan: spec.pan,
            mute: spec.mute,
            solo: spec.solo,
        };
        let track = NewTrack::new(setup, max_frames);
        // the strip first, so the track has its fader from its first block
        let index = mixer
            .add_track(spec.volume_db, spec.pan, spec.mute, spec.solo)
            .ok_or_else(|| format!("a song has at most {MAX_TRACKS} tracks"))?;
        let strip = mixer.track(index).expect("just added");
        strip.set_send_db(spec.send_db);
        apply_fx(&spec.fx, strip.fx()).map_err(|e| format!("track {:?}: {e}", spec.name))?;
        if handle.add_track(track).is_err() {
            return Err("the engine is busy, try again".into());
        }
        self.warnings.extend(warnings);
        self.tracks.push(SessionTrack {
            spec,
            instrument_name: inst.name,
            params: inst.params,
            clap: inst.clap,
            clips: Vec::new(),
        });
        self.unsent.push(true);
        self.version += 1;
        Ok(index)
    }

    /// Writes each clip made in mini-daw that has no file yet (a clip only
    /// played or drawn here) as a MIDI file in `dir`, and points its item at
    /// it, so a saved song keeps it. Returns the files written.
    pub fn keep_clips(&mut self, dir: &Path, tempo: f64) -> Result<Vec<PathBuf>, String> {
        let mut written = Vec::new();
        for t in &mut self.tracks {
            for (item, clip) in t.spec.items.iter_mut().zip(&t.clips) {
                if item.clip != ClipSpec::None || clip.events().is_empty() {
                    continue;
                }
                let file = crate::control::clip_file(dir, &t.spec.name, "clip");
                let bytes = crate::midi_out::write_smf(
                    &[crate::midi_out::MidiPart { name: &t.spec.name, clip }],
                    tempo,
                    clip.length_beats(),
                );
                crate::recovery::write_atomic(&file, &bytes).map_err(|e| format!("cannot save {}: {e}", file.display()))?;
                item.clip = ClipSpec::Midi { path: file.clone(), part: None };
                written.push(file);
            }
        }
        if !written.is_empty() {
            self.version += 1;
        }
        Ok(written)
    }

    pub fn add_item(&mut self, track: usize, item: ItemSpec, clip: Sequence) -> usize {
        self.pin_lengths();
        let t = &mut self.tracks[track];
        t.spec.items.push(item);
        t.clips.push(clip);
        self.touched(track);
        self.tracks[track].clips.len() - 1
    }

    /// Moves or resizes an item (its clip stays).
    pub fn place_item(&mut self, track: usize, index: usize, start: f64, length: f64, offset: f64) {
        self.pin_lengths();
        let i = &mut self.tracks[track].spec.items[index];
        i.start = to_ticks(start.max(0.0));
        i.length = Some(to_ticks(length).max(1.0 / 960.0));
        i.offset = to_ticks(offset.max(0.0));
        self.touched(track);
    }

    /// Takes an item off its track.
    pub fn remove_item(&mut self, track: usize, index: usize) -> (ItemSpec, Sequence) {
        self.pin_lengths();
        let t = &mut self.tracks[track];
        let out = (t.spec.items.remove(index), t.clips.remove(index));
        self.touched(track);
        out
    }

    /// Gives an item a new clip (an edited or recorded one).
    pub fn set_item_clip(&mut self, track: usize, index: usize, spec: ClipSpec, clip: Sequence) {
        let t = &mut self.tracks[track];
        t.spec.items[index].clip = spec;
        t.clips[index] = clip;
        self.touched(track);
    }

    /// Clears `[from, to)` on a track: items there are cut short, split or
    /// taken off.
    pub fn clear_range(&mut self, track: usize, from: f64, to: f64) {
        self.pin_lengths();
        let song = self.song_beats();
        let t = &mut self.tracks[track];
        let mut k = 0;
        while k < t.spec.items.len() {
            let i = t.spec.items[k].clone();
            let (start, end) = (i.start, i.end(song));
            if end <= from || start >= to {
                k += 1;
                continue;
            }
            if start >= from && end <= to {
                t.spec.items.remove(k);
                t.clips.remove(k);
                continue;
            }
            if start < from {
                t.spec.items[k].length = Some(to_ticks(from - start));
                if end > to {
                    let tail = ItemSpec { start: to, length: Some(end - to), offset: to_ticks(i.offset + (to - start)), ..i };
                    t.spec.items.push(tail);
                    let clip = t.clips[k].clone();
                    t.clips.push(clip);
                }
            } else {
                t.spec.items[k] =
                    ItemSpec { start: to, length: Some(to_ticks(end - to)), offset: to_ticks(i.offset + (to - start)), ..i };
            }
            k += 1;
        }
        self.touched(track);
    }

    /// The project as it is now: the mixer's settings and every synth
    /// parameter that differs from its default.
    pub fn snapshot(&self, mixer: &Mixer, tempo: f64) -> ProjectSpec {
        let sc = mixer.sidechain();
        let name = |i: usize| self.tracks.get(i).map(|t| t.spec.name.clone());
        let sidechain = match (sc.is_enabled() && sc.amount() > 0.0, name(sc.src_track()), name(sc.dst_track())) {
            (true, Some(from), Some(to)) => Some(SidechainSpec {
                from,
                to,
                amount: sc.amount(),
                attack_ms: sc.attack_ms(),
                release_ms: sc.release_ms(),
            }),
            _ => None,
        };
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
            limiter_ceiling_db: mixer.master_bus().ceiling_db(),
            reverb_return_db: mixer.reverb_return().volume_db(),
            reverb: mixer.reverb().changed(),
            sidechain,
            tracks,
        }
    }
}

/// Loads the clips of every track's items.
pub fn load_clips(spec: &ProjectSpec) -> Result<Vec<Vec<Sequence>>, String> {
    spec.tracks
        .iter()
        .map(|t| t.load_clips().map_err(|e| format!("track {:?}: {e}", t.name)))
        .collect()
}

/// Every track's items laid out along the song, and the song's length.
pub fn arrangement(spec: &ProjectSpec) -> Result<(Vec<Sequence>, f64, Option<f64>), String> {
    let loaded = load_clips(spec)?;
    let tempo = loaded.iter().flatten().find_map(Sequence::file_tempo);
    let song = song_beats(spec.tracks.iter().zip(&loaded).map(|(t, c)| (t.items.as_slice(), c.as_slice())));
    let clips = spec.tracks.iter().zip(&loaded).map(|(t, c)| lay_out(&t.items, c, song)).collect();
    Ok((clips, song, tempo))
}

/// Builds every track's instrument and clip into a graph. Call before the
/// engine starts, on the main thread (plugins are created here).
pub fn build(spec: &ProjectSpec, sample_rate: f64, max_frames: usize) -> Result<(Graph, Session), String> {
    if spec.tracks.is_empty() {
        return Err("the project has no tracks".into());
    }
    let mut graph = Graph::new(max_frames);
    graph.set_master_volume_db(spec.master_db);
    graph.set_limiter_ceiling_db(spec.limiter_ceiling_db);
    apply_fx(&spec.master_fx, graph.master_strip().fx()).map_err(|e| format!("master: {e}"))?;
    graph.reverb_return_strip().set_volume_db(spec.reverb_return_db);
    for (id, value) in &spec.reverb {
        graph.reverb_controls().set_text(id, value).map_err(|e| format!("reverb: {e}"))?;
    }
    let mut libs: HashMap<PathBuf, Arc<ClapLibrary>> = HashMap::new();
    let mut warnings = Vec::new();
    let mut tracks = Vec::new();

    let loaded = load_clips(spec)?;
    let file_tempo = loaded.iter().flatten().find_map(Sequence::file_tempo);
    let song = song_beats(spec.tracks.iter().zip(&loaded).map(|(t, c)| (t.items.as_slice(), c.as_slice())));

    for (t, clips) in spec.tracks.iter().zip(loaded) {
        let clip = lay_out(&t.items, &clips, song);

        let Instrument { node, name: instrument_name, params, clap } =
            instrument(t, sample_rate, max_frames, &mut libs, &mut warnings)?;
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
            clips,
        });
    }

    if let Some(sc) = &spec.sidechain {
        let find = |name: &str| spec.tracks.iter().position(|t| t.name == name);
        match (find(&sc.from), find(&sc.to)) {
            (Some(from), Some(to)) => graph.set_sidechain(Some(
                Sidechain::new(from, vec![to]).with_params(sc.amount, sc.attack_ms, sc.release_ms),
            )),
            _ => warnings.push(format!("sidechain: no track {:?} or {:?}, left off", sc.from, sc.to)),
        }
    }

    let tempo = spec.tempo.or(file_tempo).unwrap_or(120.0);
    Ok((
        graph,
        Session {
            unsent: vec![false; tracks.len()],
            tracks,
            tempo,
            warnings,
            version: 0,
            sent_beats: song,
        },
    ))
}

/// What plays a track, built from its spec.
struct Instrument {
    node: Box<dyn Node>,
    /// For display ("RuneDSP", the plugin's name, ...).
    name: String,
    params: Option<Arc<SynthParams>>,
    clap: Option<ClapInstance>,
}

/// Builds a track's instrument: the built-in synth with its preset and
/// settings, a plugin (from `libs`, or loaded into it), or a test tone.
fn instrument(
    t: &TrackSpec,
    sample_rate: f64,
    max_frames: usize,
    libs: &mut HashMap<PathBuf, Arc<ClapLibrary>>,
    warnings: &mut Vec<String>,
) -> Result<Instrument, String> {
    let mut params = None;
    let mut clap = None;
    let (node, name): (Box<dyn Node>, String) = match &t.instrument {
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
            builtin_node(sample_rate, p.clone(), &t.name, warnings, &mut params)?
        }
    };
    Ok(Instrument { node, name, params, clap })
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
        assert_eq!(bass.items, vec![ItemSpec::whole_song(ClipSpec::Demo("bass".into()))]);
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
            p.tracks[1].items[0].clip,
            ClipSpec::Midi {
                path: "/songs/midi/song.mid".into(),
                part: Some(2)
            }
        );
        assert!(p.tracks[2].items.is_empty());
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
    fn the_limiter_ceiling_is_saved_and_checked() {
        let base = Path::new("/songs");
        let text = "limiter.ceiling = -0.5\n[track a]\ninstrument = test-tone\nclip = none\n";
        let (p, _) = ProjectSpec::parse(text, base).unwrap();
        assert_eq!(p.limiter_ceiling_db, -0.5);
        assert!(p.to_text(base).contains("limiter.ceiling = -0.5"));
        assert_eq!(ProjectSpec::parse(&p.to_text(base), base).unwrap().0, p);
        // the default is not written
        assert!(!ProjectSpec::demo().to_text(base).contains("limiter"));
        assert!(ProjectSpec::parse("limiter.ceiling = 2\n", base).is_err());
        let (graph, _) = build(&p, 48_000.0, 64).unwrap();
        let mut graph = graph;
        assert_eq!(graph.freeze().master_bus().ceiling_db(), -0.5);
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
            "[track a]\nitem = 0 4",                     // no clip
            "[track a]\nitem = 0 0 none",                // no length
            "[track a]\nitem = -4 4 none",               // before the song
            "[track a]\nitem = 0 4 from -1 none",        // before the clip
            "[track a]\nitem = x 4 none",                // not a number
            "[track a]\nclip = none\nitem = 0 4 none",   // both kinds
            "[track a]\nitem = 0 4 none\nclip = none",
        ] {
            let r = ProjectSpec::parse(bad, base);
            if bad == "volume = 3" {
                assert_eq!(r.unwrap().1.len(), 1);
            } else {
                assert!(r.is_err(), "{bad:?} should fail");
            }
        }
    }

    const ITEMS: &str = "\
[track lead]
item = 16 8 from 1.25 demo:arp
item = 0 16 demo:bass
item = 32 4 none
item = 40 4 my song.mid
";

    #[test]
    fn items_parse_and_round_trip() {
        let base = Path::new("/songs");
        let (p, w) = ProjectSpec::parse(ITEMS, base).unwrap();
        assert!(w.is_empty(), "{w:?}");
        let items = &p.tracks[0].items;
        assert_eq!(items.len(), 4);
        assert_eq!(items[0], ItemSpec { clip: ClipSpec::Demo("arp".into()), start: 16.0, length: Some(8.0), offset: 1.25 });
        assert_eq!(items[1], ItemSpec::at(ClipSpec::Demo("bass".into()), 0.0, 16.0));
        assert_eq!(items[2].clip, ClipSpec::None);
        assert_eq!(items[3].clip, ClipSpec::Midi { path: "/songs/my song.mid".into(), part: None });
        let text = p.to_text(base);
        assert!(text.contains("item = 0 16 demo:bass\nitem = 16 8 from 1.25 demo:arp"), "{text}");
        let mut again = ProjectSpec::parse(&text, base).unwrap().0;
        again.tracks[0].items.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut sorted = p.clone();
        sorted.tracks[0].items.sort_by(|a, b| a.start.total_cmp(&b.start));
        assert_eq!(again, sorted);
        // an older project's one clip is written as before
        let (old, _) = ProjectSpec::parse(TEXT, base).unwrap();
        assert!(old.to_text(base).contains("clip = demo:bass\n"));
        // positions are kept to the tick
        assert_eq!(beats_num(0.0625), "0.0625");
        assert_eq!(beats_num(1.0 / 3.0), "0.333333");
    }

    fn ev(beat: f64, data: [u8; 3]) -> SeqEvent {
        SeqEvent { beat, data }
    }

    #[test]
    fn items_lay_out_along_the_song() {
        // a bar: C at beat 0 for a beat, E from beat 3 over the loop point
        let clip = Sequence::new(
            vec![ev(0.0, [0x90, 60, 100]), ev(1.0, [0x80, 60, 0]), ev(3.0, [0x90, 64, 90]), ev(3.9, [0x80, 64, 0])],
            4.0,
        );
        // from beat 8 for 6 beats, from the clip's second beat
        let item = ItemSpec { clip: ClipSpec::None, start: 8.0, length: Some(6.0), offset: 1.0 };
        let song = song_beats([(std::slice::from_ref(&item), std::slice::from_ref(&clip))]);
        assert_eq!(song, 16.0); // up to beat 14, in whole bars
        let laid = lay_out(&[item], std::slice::from_ref(&clip), song);
        assert_eq!(laid.length_beats(), 16.0);
        let got: Vec<(f64, u8, u8)> =
            laid.events().iter().map(|e| ((e.beat * 100.0).round() / 100.0, e.data[0], e.data[1])).collect();
        assert_eq!(
            got,
            vec![
                (10.0, 0x90, 64), // the clip's beat 3
                (10.9, 0x80, 64),
                (11.0, 0x90, 60), // its second pass
                (12.0, 0x80, 60), // the item ends at 14, before the next E
            ]
        );

        // an older project: one clip for the whole song loops as it did
        let whole = ItemSpec::whole_song(ClipSpec::None);
        let long = Sequence::new(Vec::new(), 8.0);
        let song = song_beats([
            (std::slice::from_ref(&whole), std::slice::from_ref(&clip)),
            (std::slice::from_ref(&whole), std::slice::from_ref(&long)),
        ]);
        assert_eq!(song, 8.0);
        let laid = lay_out(&[whole], &[clip], song);
        let ons: Vec<f64> = laid.events().iter().filter(|e| e.data[0] == 0x90).map(|e| e.beat).collect();
        assert_eq!(ons, vec![0.0, 3.0, 4.0, 7.0]);
    }

    #[test]
    fn a_note_cut_by_the_end_of_an_item_ends_there() {
        let clip = Sequence::new(vec![ev(0.0, [0x91, 50, 100]), ev(3.0, [0x81, 50, 0])], 4.0);
        let laid = lay_out(&[ItemSpec::at(ClipSpec::None, 4.0, 2.0)], &[clip], 8.0);
        let got: Vec<(f64, [u8; 3])> = laid.events().iter().map(|e| (e.beat, e.data)).collect();
        assert_eq!(got, vec![(4.0, [0x91, 50, 100]), (6.0, [0x81, 50, 0])]);
    }

    #[test]
    fn session_items_move_split_and_reach_the_engine() {
        let mut spec = ProjectSpec::default();
        let mut a = TrackSpec::new("a", InstrumentSpec::TestTone, ClipSpec::Demo("bass".into()));
        a.items[0] = ItemSpec::at(ClipSpec::Demo("bass".into()), 0.0, 16.0);
        spec.tracks.push(a);
        spec.tracks.push(TrackSpec::new("b", InstrumentSpec::TestTone, ClipSpec::Demo("pad".into())));
        let (graph, mut session) = build(&spec, 48_000.0, 256).unwrap();
        let pad = session.tracks[1].clips[0].length_beats();
        assert_eq!(session.song_beats(), 16.0f64.max(pad));
        let (_engine, mut handle) =
            crate::engine::Engine::new(graph, crate::transport::Transport::new(48_000.0, 120.0));

        // a take over beats 4 to 8 splits the clip in two
        session.clear_range(0, 4.0, 8.0);
        let items = &session.tracks[0].spec.items;
        assert_eq!(items.len(), 2);
        assert_eq!((items[0].start, items[0].length), (0.0, Some(4.0)));
        assert_eq!((items[1].start, items[1].length, items[1].offset), (8.0, Some(8.0), 8.0));
        assert_eq!(session.tracks[0].clips.len(), 2);
        // the track that played to the song's end got that length
        assert_eq!(session.tracks[1].spec.items[0].length, Some(16.0f64.max(pad)));

        // moving a clip past the end makes the song longer, for every track
        session.place_item(0, 1, 30.0, 8.0, 0.0);
        assert_eq!(session.song_beats(), 40.0);
        assert!(crate::control::send_song(&mut session, &mut handle));
        assert_eq!(session.sent_beats, 40.0);
        assert!(session.unsent.iter().all(|u| !u));
        assert_eq!(session.laid_out(1).length_beats(), 40.0);
        let v = session.version;
        let (item, clip) = session.remove_item(0, 0);
        assert_eq!(item.start, 0.0);
        session.add_item(1, item, clip);
        assert!(session.version > v);
        assert!(session.unsent[0] && session.unsent[1]);
        // a fresh snapshot keeps the clips where they are
        let snap = session.snapshot(handle.mixer(), 120.0);
        assert_eq!(snap.tracks[1].items.len(), 2);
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
            "[track a]\nfx1 = wobbler",         // no such effect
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

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mini-daw-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_track_added_while_playing_is_heard_and_mixed() {
        let mut spec = ProjectSpec::demo();
        for t in &mut spec.tracks {
            t.instrument = InstrumentSpec::TestTone;
        }
        let (graph, mut session) = build(&spec, 48_000.0, 256).unwrap();
        let (mut engine, mut handle) =
            crate::engine::Engine::new(graph, crate::transport::Transport::new(48_000.0, 120.0));
        handle.send(crate::engine::Command::Play).unwrap();
        let (mut l, mut r) = (vec![0.0; 512], vec![0.0; 512]);
        engine.process(&[], &mut l, &mut r);

        let new = TrackSpec::new("kick", InstrumentSpec::TestTone, ClipSpec::None);
        let index = session.add_track(new, 48_000.0, &mut handle).unwrap();
        assert_eq!(index, 3);
        assert_eq!(handle.mixer().tracks().len(), 4);
        let kick = Sequence::demo_clip("kick").unwrap();
        session.add_item(index, ItemSpec::at(ClipSpec::Demo("kick".into()), 0.0, 4.0), kick);
        assert!(crate::control::send_song(&mut session, &mut handle));
        // only the new track: if it never reached the engine, this is silence
        handle.mixer().track(index).unwrap().set_solo(true);
        handle.send(crate::engine::Command::Locate(0.0)).unwrap();
        let mut heard = 0.0f32;
        for _ in 0..40 {
            engine.process(&[], &mut l, &mut r);
            heard = heard.max(l.iter().fold(0.0, |m, x| m.max(x.abs())));
        }
        assert!(heard > 0.01, "the new track stayed silent");
        let snap = session.snapshot(handle.mixer(), 120.0);
        assert_eq!(snap.tracks.len(), 4);
        assert!(snap.tracks[3].solo);
    }

    #[test]
    fn clips_made_here_are_written_when_the_project_is_saved() {
        let dir = scratch("keep");
        let mut spec = ProjectSpec::demo();
        for t in &mut spec.tracks {
            t.instrument = InstrumentSpec::TestTone;
        }
        let (_graph, mut session) = build(&spec, 48_000.0, 256).unwrap();
        let drawn = Sequence::demo_clip("kick").unwrap();
        session.add_item(0, ItemSpec::at(ClipSpec::None, 8.0, 4.0), drawn.clone());
        let written = session.keep_clips(&dir, 124.0).unwrap();
        assert_eq!(written.len(), 1);
        let item = session.tracks[0].spec.items.last().unwrap();
        let ClipSpec::Midi { path, .. } = &item.clip else { panic!("still {:?}", item.clip) };
        assert!(path.exists());
        let tracks = session.tracks.iter().map(|t| t.spec.clone()).collect();
        let text = ProjectSpec { tracks, ..ProjectSpec::demo() }.to_text(&dir);
        assert!(!text.contains("item = 8 4 none"), "{text}");
        // the clip read back has the same notes
        let back = ProjectSpec::parse(&text, &dir).unwrap();
        let (_g, again) = build(&back.0, 48_000.0, 256).unwrap();
        let notes = |s: &Sequence| s.events().iter().filter(|e| e.data[0] & 0xf0 == 0x90 && e.data[2] > 0).count();
        assert_eq!(notes(again.tracks[0].clips.last().unwrap()), notes(&drawn));
        // nothing new to write the second time
        assert!(session.keep_clips(&dir, 124.0).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn presets_are_saved_by_name_and_load_back() {
        let dir = scratch("presets");
        let p = SynthParams::new();
        p.set_text("cutoff", "777").unwrap();
        let file = save_preset(&p, &dir, "dark kick").unwrap();
        assert_eq!(file, dir.join("dark kick.preset"));
        assert_eq!(saved_presets(&dir), vec!["dark kick".to_string()]);
        assert!(save_preset(&p, &dir, "  ").is_err());
        assert!(save_preset(&p, &dir, "Pad").is_err(), "a built-in name would never load");

        let q = SynthParams::new();
        assert!(load_preset_from(&q, "dark kick", &dir).unwrap().is_empty());
        assert_eq!(q.get(crate::synth_params::index_of("cutoff").unwrap()), 777.0);
        assert!(load_preset_from(&q, "dark kick.preset", &dir).is_ok());
        assert!(load_preset_from(&q, "pad", &dir).is_ok());
        assert!(load_preset_from(&q, "nothing-here", &dir).is_err());
        // a name with a slash is a file of its own
        let elsewhere = dir.join("sub").join("x.preset");
        assert_eq!(save_preset(&p, &dir, elsewhere.to_str().unwrap()).unwrap(), elsewhere);
        assert!(load_preset_from(&q, elsewhere.to_str().unwrap(), Path::new("/nonexistent")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sidechain_is_saved_and_comes_back() {
        let text = "[track kick]\ninstrument = test-tone\nclip = demo:kick\n\n\
                    [track bass]\ninstrument = test-tone\nclip = demo:bass\n";
        let (mut spec, _) = ProjectSpec::parse(text, Path::new(".")).unwrap();
        assert_eq!(spec.sidechain, None);
        let (graph, session) = build(&spec, 48_000.0, 256).unwrap();
        let (_engine, handle) = crate::engine::Engine::new(graph, crate::transport::Transport::new(48_000.0, 124.0));
        assert_eq!(session.snapshot(handle.mixer(), 124.0).sidechain, None);
        handle.mixer().sidechain().set_route(0, 1, 0.8, 3.0, 120.0);
        spec = session.snapshot(handle.mixer(), 124.0);
        let saved = spec.to_text(Path::new("."));
        assert!(saved.contains("sidechain.from = kick\nsidechain.to = bass\n"), "{saved}");

        let (back, warnings) = ProjectSpec::parse(&saved, Path::new(".")).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let sc = back.sidechain.clone().unwrap();
        assert_eq!((sc.from.as_str(), sc.to.as_str()), ("kick", "bass"));
        assert_eq!((sc.amount, sc.attack_ms, sc.release_ms), (0.8, 3.0, 120.0));
        // and it is on again once the song is opened
        let (graph, session) = build(&back, 48_000.0, 256).unwrap();
        let (_engine, handle) = crate::engine::Engine::new(graph, crate::transport::Transport::new(48_000.0, 124.0));
        let ctl = handle.mixer().sidechain();
        assert!(ctl.is_enabled());
        assert_eq!((ctl.src_track(), ctl.dst_track(), ctl.amount()), (0, 1, 0.8));
        assert_eq!(session.snapshot(handle.mixer(), 124.0).sidechain, back.sidechain);

        assert!(ProjectSpec::parse("sidechain.from = kick\n[track kick]\nclip = none\n", Path::new(".")).is_err());
    }
}
