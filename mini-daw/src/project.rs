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
use crate::graph::{Graph, Node, TestTone, TrackSetup};
use crate::mixer::{MIN_VOLUME_DB, Mixer};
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

    pub fn parse(text: &str, base: &Path) -> Result<(Self, Vec<String>), String> {
        let mut p = ProjectSpec::default();
        let mut warnings = Vec::new();
        let mut plugin_path: Vec<Option<PathBuf>> = Vec::new();
        let mut plugin_id: Vec<Option<String>> = Vec::new();
        let mut instrument: Vec<Option<String>> = Vec::new();
        let mut clip_line: Vec<Option<&str>> = Vec::new();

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
        Ok((p, warnings))
    }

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

pub struct SessionTrack {
    pub spec: TrackSpec,
    pub instrument_name: String,
    pub params: Option<Arc<SynthParams>>,
    pub clap: Option<ClapInstance>,
    pub clips: Vec<Sequence>,
}

pub struct Session {
    pub tracks: Vec<SessionTrack>,
    pub tempo: f64,
    pub warnings: Vec<String>,
    pub version: u64,
    pub unsent: Vec<bool>,
    pub sent_beats: f64,
}

pub fn song_beats<'a>(tracks: impl IntoIterator<Item = (&'a [ItemSpec], &'a [Sequence])>) -> f64 {
    let mut end = 0.0f64;
    for (items, clips) in tracks {
        for (i, c) in items.iter().zip(clips) {
            end = end.max(i.start + i.length.unwrap_or(c.length_beats()));
        }
    }
    whole_bars(end)
}

pub fn lay_out(items: &[ItemSpec], clips: &[Sequence], song: f64) -> Sequence {
    let mut out = Vec::new();
    for (item, clip) in items.iter().zip(clips) {
        let len = clip.length_beats();
        let (from, to) = (item.start.max(0.0), item.end(song).min(song));
        if to <= from || len <= 0.0 || clip.events().is_empty() {
            continue;
        }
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
                        None => continue,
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
    pub fn find(&self, which: &str) -> Option<usize> {
        if let Ok(n) = which.parse::<usize>() {
            return (n >= 1 && n <= self.tracks.len()).then(|| n - 1);
        }
        self.tracks.iter().position(|t| t.spec.name == which)
    }

    pub fn song_beats(&self) -> f64 {
        song_beats(self.tracks.iter().map(|t| (t.spec.items.as_slice(), t.clips.as_slice())))
    }

    pub fn laid_out(&self, track: usize) -> Sequence {
        let t = &self.tracks[track];
        lay_out(&t.spec.items, &t.clips, self.song_beats())
    }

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

    pub fn append_track(
        &mut self,
        mut spec: TrackSpec,
        instrument_name: impl Into<String>,
        params: Option<Arc<SynthParams>>,
        clip: Sequence,
    ) -> usize {
        if !clip.events().is_empty() || clip.length_beats() > 0.0 {
            spec.items.push(ItemSpec::at(ClipSpec::None, 0.0, clip.length_beats().max(4.0)));
        }
        let idx = self.tracks.len();
        self.tracks.push(SessionTrack {
            spec,
            instrument_name: instrument_name.into(),
            params,
            clap: None,
            clips: if clip.length_beats() > 0.0 { vec![clip] } else { Vec::new() },
        });
        self.unsent.push(true);
        self.version += 1;
        idx
    }

    pub fn add_item(&mut self, track: usize, item: ItemSpec, clip: Sequence) -> usize {
        self.pin_lengths();
        let t = &mut self.tracks[track];
        t.spec.items.push(item);
        t.clips.push(clip);
        self.touched(track);
        self.tracks[track].clips.len() - 1
    }

    pub fn place_item(&mut self, track: usize, index: usize, start: f64, length: f64, offset: f64) {
        self.pin_lengths();
        let i = &mut self.tracks[track].spec.items[index];
        i.start = to_ticks(start.max(0.0));
        i.length = Some(to_ticks(length).max(1.0 / 960.0));
        i.offset = to_ticks(offset.max(0.0));
        self.touched(track);
    }

    pub fn remove_item(&mut self, track: usize, index: usize) -> (ItemSpec, Sequence) {
        self.pin_lengths();
        let t = &mut self.tracks[track];
        let out = (t.spec.items.remove(index), t.clips.remove(index));
        self.touched(track);
        out
    }

    pub fn set_item_clip(&mut self, track: usize, index: usize, spec: ClipSpec, clip: Sequence) {
        let t = &mut self.tracks[track];
        t.spec.items[index].clip = spec;
        t.clips[index] = clip;
        self.touched(track);
    }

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

pub fn load_clips(spec: &ProjectSpec) -> Result<Vec<Vec<Sequence>>, String> {
    spec.tracks
        .iter()
        .map(|t| t.load_clips().map_err(|e| format!("track {:?}: {e}", t.name)))
        .collect()
}

pub fn arrangement(spec: &ProjectSpec) -> Result<(Vec<Sequence>, f64, Option<f64>), String> {
    let loaded = load_clips(spec)?;
    let tempo = loaded.iter().flatten().find_map(Sequence::file_tempo);
    let song = song_beats(spec.tracks.iter().zip(&loaded).map(|(t, c)| (t.items.as_slice(), c.as_slice())));
    let clips = spec.tracks.iter().zip(&loaded).map(|(t, c)| lay_out(&t.items, c, song)).collect();
    Ok((clips, song, tempo))
}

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
    let mut tracks = Vec::new();

    let loaded = load_clips(spec)?;
    let file_tempo = loaded.iter().flatten().find_map(Sequence::file_tempo);
    let song = song_beats(spec.tracks.iter().zip(&loaded).map(|(t, c)| (t.items.as_slice(), c.as_slice())));

    for (t, clips) in spec.tracks.iter().zip(loaded) {
        let clip = lay_out(&t.items, &clips, song);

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
            clips,
        });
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

