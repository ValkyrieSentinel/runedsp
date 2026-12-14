//! Parameters of the built-in RuneDSP synth, and presets.
//!
//! The list mirrors the plugin's parameters (same ids, ranges and defaults as
//! `src/lib.rs`), so a sound made in the DAW and one made in the plugin mean
//! the same thing.
//!
//! Values are stored as atomics: the control thread (commands, presets) and
//! the audio thread (MIDI CC) can both change them without locks. A
//! generation counter tells the synth node when something changed.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParamKind {
    Float,
    Int,
    Bool,
    Choice(&'static [&'static str]),
}

#[derive(Debug, Clone, Copy)]
pub struct ParamSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// Skew for knob/CC mapping, like nih-plug's `FloatRange::Skewed`:
    /// value = min + (max - min) * normalized^(1 / skew). 1.0 is linear.
    pub skew: f32,
    pub unit: &'static str,
    pub kind: ParamKind,
}

pub(crate) const fn float(id: &'static str, name: &'static str, min: f32, max: f32, default: f32, skew: f32, unit: &'static str) -> ParamSpec {
    ParamSpec { id, name, min, max, default, skew, unit, kind: ParamKind::Float }
}

const FILTER_TYPES: &[&str] = &["SVF", "Ladder (Moog)"];
const CURVES: &[&str] = &["Linear", "Exponential", "Logarithmic", "S-Curve"];
const VOICE_MODES: &[&str] = &["Poly", "Mono", "Legato"];
const LFO_SHAPES: &[&str] = &["Sine", "Triangle", "Square", "Saw", "Random"];
/// Same order as `LFO_SYNC_BEATS` in zig_dsp/src/poly.zig.
const LFO_SYNC: &[&str] = &["Free", "16th", "8th", "Beat", "2 beats", "Bar", "2 bars", "4 bars"];

const fn choice(id: &'static str, name: &'static str, names: &'static [&'static str]) -> ParamSpec {
    ParamSpec { id, name, min: 0.0, max: (names.len() - 1) as f32, default: 0.0, skew: 1.0, unit: "", kind: ParamKind::Choice(names) }
}

pub const PARAMS: &[ParamSpec] = &[
    float("gain", "Master Gain", -60.0, 0.0, -6.0, 1.0, " dB"),
    float("cutoff", "Filter Cutoff", 20.0, 20_000.0, 1500.0, 0.25, " Hz"),
    float("resonance", "Filter Resonance", 0.1, 14.9, 1.0, 1.0, ""),
    float("filter_drive", "Filter Drive", 1.0, 10.0, 1.0, 1.0, ""),
    ParamSpec { id: "filter_type", name: "Filter Type", min: 0.0, max: 1.0, default: 0.0, skew: 1.0, unit: "", kind: ParamKind::Choice(FILTER_TYPES) },
    float("ladder_resonance", "Ladder Resonance", 0.0, 4.0, 1.0, 1.0, ""),
    float("ladder_drive", "Ladder Drive", 1.0, 8.0, 1.0, 1.0, ""),
    float("shaper_drive", "Shaper Drive", 1.0, 20.0, 2.0, 1.0, ""),
    float("shaper_asym", "Shaper Asymmetry", -0.5, 0.5, 0.15, 1.0, ""),
    float("morph", "Wavetable Morph", 0.0, 15.0, 0.0, 1.0, ""),
    float("lfo_rate", "LFO Rate", 0.05, 20.0, 1.0, 0.4, " Hz"),
    choice("lfo_shape", "LFO Shape", LFO_SHAPES),
    choice("lfo_sync", "LFO Sync", LFO_SYNC),
    float("lfo_fade", "LFO Fade In", 0.0, 5.0, 0.0, 0.4, " s"),
    float("lfo_to_cutoff", "LFO -> Cutoff", -4.0, 4.0, 0.0, 1.0, " oct"),
    float("lfo_to_pitch", "LFO -> Pitch", -12.0, 12.0, 0.0, 1.0, " st"),
    float("lfo_to_morph", "LFO -> Morph", -15.0, 15.0, 0.0, 1.0, ""),
    float("master_saturation", "Master Dirt", 1.0, 4.0, 1.0, 1.0, ""),
    float("env_attack", "Env Attack", 0.001, 5.0, 0.01, 0.3, " s"),
    float("env_hold", "Env Hold", 0.0, 2.0, 0.0, 0.3, " s"),
    float("env_decay", "Env Decay", 0.001, 5.0, 0.3, 0.3, " s"),
    float("env_sustain", "Env Sustain", 0.0, 1.0, 0.0, 1.0, ""),
    float("env_release", "Env Release", 0.001, 5.0, 3.0, 0.3, " s"),
    float("env_amount", "Env Amount", 0.0, 10_000.0, 0.0, 1.0, ""),
    ParamSpec { id: "env_attack_shape", name: "Env Attack Shape", min: 0.0, max: 3.0, default: 1.0, skew: 1.0, unit: "", kind: ParamKind::Choice(CURVES) },
    float("env_velocity_to_attack", "Vel -> Attack", -1.0, 1.0, 0.0, 1.0, ""),
    ParamSpec { id: "env_loop", name: "Env Loop", min: 0.0, max: 1.0, default: 0.0, skew: 1.0, unit: "", kind: ParamKind::Bool },
    float("kick_punch_hz", "Kick Punch Hz", 0.0, 1200.0, 0.0, 1.0, " Hz"),
    float("kick_punch_ms", "Kick Punch Time", 1.0, 50.0, 12.0, 1.0, " ms"),
    float("kick_body_hz", "Kick Body Hz", 0.0, 300.0, 0.0, 1.0, " Hz"),
    float("kick_body_ms", "Kick Body Time", 10.0, 250.0, 85.0, 1.0, " ms"),
    float("kick_click", "Kick Click", 0.0, 1.0, 0.0, 1.0, ""),
    ParamSpec { id: "chorus_enabled", name: "Chorus Enable", min: 0.0, max: 1.0, default: 1.0, skew: 1.0, unit: "", kind: ParamKind::Bool },
    float("chorus_rate", "Chorus Rate", 0.05, 3.0, 0.3, 0.4, " Hz"),
    float("chorus_depth", "Chorus Depth", 5.0, 25.0, 12.0, 1.0, " ms"),
    float("chorus_feedback", "Chorus Feedback", 0.0, 0.6, 0.35, 1.0, ""),
    float("chorus_mix", "Chorus Mix", 0.0, 1.0, 0.5, 1.0, ""),
    float("chorus_filter", "Chorus Filter", 500.0, 8000.0, 3000.0, 0.3, " Hz"),
    ParamSpec { id: "unison", name: "Unison Voices", min: 1.0, max: 7.0, default: 1.0, skew: 1.0, unit: "", kind: ParamKind::Int },
    float("unison_detune", "Unison Detune", 0.0, 100.0, 25.0, 1.0, " ct"),
    float("unison_spread", "Unison Width", 0.0, 1.0, 0.8, 1.0, ""),
    choice("voice_mode", "Voice Mode", VOICE_MODES),
    float("glide", "Glide", 0.0, 2.0, 0.0, 0.4, " s"),
    float("noise", "Noise", 0.0, 1.0, 0.0, 1.0, ""),
    float("sub_level", "Sub Level", 0.0, 1.0, 0.0, 1.0, ""),
    ParamSpec { id: "sub_octave", name: "Sub Octave", min: 1.0, max: 2.0, default: 1.0, skew: 1.0, unit: "", kind: ParamKind::Int },
    ParamSpec { id: "sub_waveform", name: "Sub Wave", min: 0.0, max: 2.0, default: 0.0, skew: 1.0, unit: "", kind: ParamKind::Int },
    float("reverb_mix", "Reverb Mix", 0.0, 1.0, 0.5, 1.0, ""),
    float("reverb_feedback", "Reverb Tail", 0.1, 0.85, 0.7, 1.0, ""),
    float("reverb_damp", "Reverb Dark", 0.1, 0.9, 0.6, 1.0, ""),
];

/// Index of a parameter in `PARAMS`, by id. Ids are stable, so this is also
/// how the synth node finds the values it needs.
pub fn index_of(id: &str) -> Option<usize> {
    PARAMS.iter().position(|p| p.id == id)
}

impl ParamSpec {
    /// Clamps, and rounds for whole-number kinds.
    pub fn sanitize(&self, v: f32) -> f32 {
        let v = if v.is_finite() { v } else { self.default };
        let v = v.clamp(self.min, self.max);
        match self.kind {
            ParamKind::Float => v,
            _ => v.round(),
        }
    }

    /// Maps 0..1 (a knob, a MIDI CC) to a value.
    pub fn from_normalized(&self, n: f32) -> f32 {
        let n = n.clamp(0.0, 1.0);
        let shaped = if self.skew == 1.0 { n } else { n.powf(1.0 / self.skew) };
        self.sanitize(self.min + (self.max - self.min) * shaped)
    }

    /// Reads a value as typed by a person: a number, on/off for switches, or
    /// a choice by name (case-insensitive) or number.
    pub fn parse(&self, text: &str) -> Result<f32, String> {
        let t = text.trim();
        match self.kind {
            ParamKind::Bool => match t.to_ascii_lowercase().as_str() {
                "on" | "true" | "yes" | "1" => return Ok(1.0),
                "off" | "false" | "no" | "0" => return Ok(0.0),
                _ => return Err(format!("{} is on or off", self.id)),
            },
            ParamKind::Choice(names) => {
                if let Some(i) = names.iter().position(|n| n.eq_ignore_ascii_case(t)) {
                    return Ok(i as f32);
                }
                // also accept a prefix, e.g. "ladder"
                let lower = t.to_ascii_lowercase();
                if !lower.is_empty()
                    && let Some(i) = names.iter().position(|n| n.to_ascii_lowercase().starts_with(&lower))
                {
                    return Ok(i as f32);
                }
            }
            _ => {}
        }
        let v: f32 = t
            .parse()
            .map_err(|_| format!("{} needs a number from {} to {}", self.id, self.min, self.max))?;
        if !v.is_finite() {
            return Err(format!("{} needs a finite number", self.id));
        }
        Ok(self.sanitize(v))
    }

    /// The value as a person would type it back.
    pub fn format(&self, v: f32) -> String {
        match self.kind {
            ParamKind::Bool => if v >= 0.5 { "on" } else { "off" }.to_string(),
            ParamKind::Choice(names) => names.get(v as usize).copied().unwrap_or("?").to_string(),
            ParamKind::Int => format!("{}", v as i32),
            ParamKind::Float => {
                let s = format!("{v:.4}");
                let s = s.trim_end_matches('0').trim_end_matches('.');
                s.to_string()
            }
        }
    }
}

pub struct SynthParams {
    values: Vec<AtomicU32>,
    generation: AtomicU64,
}

impl Default for SynthParams {
    fn default() -> Self {
        Self::new()
    }
}

impl SynthParams {
    pub fn new() -> Self {
        Self {
            values: PARAMS.iter().map(|p| AtomicU32::new(p.default.to_bits())).collect(),
            generation: AtomicU64::new(1),
        }
    }

    pub fn get(&self, index: usize) -> f32 {
        f32::from_bits(self.values[index].load(Ordering::Relaxed))
    }

    pub fn get_by_id(&self, id: &str) -> Option<f32> {
        index_of(id).map(|i| self.get(i))
    }

    /// Sets a value (clamped). Safe from any thread, no allocation.
    pub fn set(&self, index: usize, v: f32) {
        let v = PARAMS[index].sanitize(v);
        self.values[index].store(v.to_bits(), Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// Sets a parameter from typed text, e.g. `("cutoff", "800")`.
    pub fn set_text(&self, id: &str, value: &str) -> Result<f32, String> {
        let i = index_of(id).ok_or_else(|| format!("no parameter {id:?}, try `params`"))?;
        let v = PARAMS[i].parse(value)?;
        self.set(i, v);
        Ok(v)
    }

    /// Bumped on every change. The synth compares it with the last value it
    /// applied.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn reset(&self) {
        for (i, p) in PARAMS.iter().enumerate() {
            self.values[i].store(p.default.to_bits(), Ordering::Relaxed);
        }
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// Writes all values as a preset text.
    pub fn to_preset(&self, name: &str) -> String {
        let mut s = format!("# runedsp preset: {name}\n");
        for (i, p) in PARAMS.iter().enumerate() {
            s.push_str(&format!("{} = {}\n", p.id, p.format(self.get(i))));
        }
        s
    }

    /// Loads a preset: everything back to defaults first, then the lines of
    /// the preset. Unknown ids and bad values are skipped and reported, so an
    /// old preset still loads after parameters change.
    pub fn load_preset(&self, text: &str) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut values: Vec<f32> = PARAMS.iter().map(|p| p.default).collect();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((id, value)) = line.split_once('=') else {
                warnings.push(format!("line {}: expected `id = value`", n + 1));
                continue;
            };
            let id = id.trim();
            match index_of(id) {
                None => warnings.push(format!("line {}: unknown parameter {id:?}", n + 1)),
                Some(i) => match PARAMS[i].parse(value) {
                    Ok(v) => values[i] = v,
                    Err(e) => warnings.push(format!("line {}: {e}", n + 1)),
                },
            }
        }
        for (i, v) in values.into_iter().enumerate() {
            self.values[i].store(v.to_bits(), Ordering::Relaxed);
        }
        self.generation.fetch_add(1, Ordering::Release);
        warnings
    }

    /// Applies a MIDI control change if it is mapped. Called on the audio
    /// thread. Returns true if it changed something.
    pub fn apply_cc(&self, controller: u8, value: u8) -> bool {
        let Some(id) = cc_target(controller) else {
            return false;
        };
        let i = index_of(id).expect("CC map points at a known parameter");
        self.set(i, PARAMS[i].from_normalized(value as f32 / 127.0));
        true
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParamSnapshot {
    values: Vec<f32>,
}

impl ParamSnapshot {
    pub fn capture(params: &SynthParams) -> Self {
        Self {
            values: (0..PARAMS.len()).map(|i| params.get(i)).collect(),
        }
    }

    pub fn apply_to(&self, params: &SynthParams) {
        for (i, &v) in self.values.iter().enumerate().take(PARAMS.len()) {
            let sanitized = PARAMS[i].sanitize(v);
            params.values[i].store(sanitized.to_bits(), Ordering::Relaxed);
        }
        params.generation.fetch_add(1, Ordering::Release);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbSlot {
    A,
    B,
}

pub struct AbBank {
    pub a: ParamSnapshot,
    pub b: ParamSnapshot,
    pub active: AbSlot,
}

impl AbBank {
    pub fn new(params: &SynthParams) -> Self {
        let snap = ParamSnapshot::capture(params);
        Self {
            a: snap.clone(),
            b: snap,
            active: AbSlot::A,
        }
    }

    pub fn active_slot(&self) -> AbSlot {
        self.active
    }

    pub fn store_current(&mut self, params: &SynthParams) {
        let snap = ParamSnapshot::capture(params);
        match self.active {
            AbSlot::A => self.a = snap,
            AbSlot::B => self.b = snap,
        }
    }

    pub fn copy_other_to_current(&mut self, params: &SynthParams) {
        match self.active {
            AbSlot::A => {
                self.a = self.b.clone();
                self.a.apply_to(params);
            }
            AbSlot::B => {
                self.b = self.a.clone();
                self.b.apply_to(params);
            }
        }
    }

    /// Switches to the other slot. What the knobs are at now is kept in the
    /// slot being left first, so going back finds it as it was.
    pub fn toggle(&mut self, params: &SynthParams) -> AbSlot {
        self.store_current(params);
        self.active = match self.active {
            AbSlot::A => {
                self.b.apply_to(params);
                AbSlot::B
            }
            AbSlot::B => {
                self.a.apply_to(params);
                AbSlot::A
            }
        };
        self.active
    }

    /// Switches to `slot`, keeping the knobs as they are now in the one left.
    pub fn select(&mut self, slot: AbSlot, params: &SynthParams) {
        if slot != self.active {
            self.store_current(params);
        }
        self.active = slot;
        match self.active {
            AbSlot::A => self.a.apply_to(params),
            AbSlot::B => self.b.apply_to(params),
        }
    }
}

/// Default MIDI CC mapping, the usual numbers on most keyboards.
pub const CC_MAP: &[(u8, &str)] = &[
    (1, "morph"),            // mod wheel
    (7, "gain"),             // volume
    (71, "resonance"),       // "timbre / harmonic content"
    (72, "env_release"),     // release time
    (73, "env_attack"),      // attack time
    (74, "cutoff"),          // "brightness"
    (91, "reverb_mix"),      // reverb send
    (93, "chorus_mix"),      // chorus send
];

fn cc_target(controller: u8) -> Option<&'static str> {
    CC_MAP.iter().find(|(cc, _)| *cc == controller).map(|(_, id)| *id)
}

/// Built-in presets, in the same text format as preset files.
pub const BUILTIN_PRESETS: &[(&str, &str)] = &[
    ("init", ""),
    (
        "moog-bass",
        "filter_type = Ladder (Moog)
cutoff = 600
ladder_resonance = 2.2
ladder_drive = 4
master_saturation = 2.5
env_amount = 2200
env_attack = 0.002
env_decay = 0.22
env_sustain = 0.35
env_release = 0.12
shaper_drive = 1.5
sub_level = 0.6
sub_octave = 1
chorus_enabled = off
reverb_mix = 0.05
gain = 0
",
    ),
    (
        "pluck",
        "cutoff = 900
resonance = 3
env_amount = 4500
env_attack = 0.001
env_decay = 0.18
env_sustain = 0
env_release = 0.25
morph = 3
chorus_mix = 0.3
reverb_mix = 0.25
gain = -2
",
    ),
    (
        "pad",
        "cutoff = 2400
resonance = 0.7
env_attack = 0.4
env_decay = 1.2
env_sustain = 0.8
env_release = 2.5
morph = 6
lfo_rate = 0.25
chorus_enabled = on
chorus_mix = 0.6
chorus_depth = 18
reverb_mix = 0.55
reverb_feedback = 0.8
master_saturation = 1.5
gain = 0
",
    ),
    (
        "danger-kick",
        "filter_type = Ladder (Moog)
cutoff = 2600
ladder_resonance = 1.4
ladder_drive = 4.5
shaper_drive = 5.5
shaper_asym = 0.2
master_saturation = 2.8
morph = 0.5
env_attack = 0.001
env_decay = 0.22
env_sustain = 0.0
env_release = 0.14
env_amount = 1400
kick_punch_hz = 450
kick_punch_ms = 12
kick_body_hz = 90
kick_body_ms = 85
kick_click = 0.35
sub_level = 0.0
chorus_enabled = off
reverb_mix = 0.0
gain = -2
",
    ),
    (
        "supersaw-lead",
        "morph = 15
unison = 7
unison_detune = 35
unison_spread = 0.9
cutoff = 3800
resonance = 1.2
env_amount = 2500
env_attack = 0.004
env_decay = 0.35
env_sustain = 0.7
env_release = 0.35
lfo_rate = 5.5
lfo_to_pitch = 0.15
lfo_fade = 0.6
shaper_drive = 2.5
chorus_enabled = off
reverb_mix = 0.3
gain = -4
",
    ),
    (
        "glide-bass",
        "voice_mode = Legato
glide = 0.09
filter_type = Ladder (Moog)
morph = 13
unison = 3
unison_detune = 10
unison_spread = 0
cutoff = 380
ladder_resonance = 2.4
ladder_drive = 3.5
env_amount = 1800
env_attack = 0.002
env_decay = 0.25
env_sustain = 0.4
env_release = 0.1
shaper_drive = 4
master_saturation = 2.2
sub_level = 0.5
chorus_enabled = off
reverb_mix = 0.0
gain = 0
",
    ),
    (
        "wobble-bass",
        "voice_mode = Mono
filter_type = Ladder (Moog)
morph = 15
unison = 2
unison_detune = 15
unison_spread = 0
cutoff = 260
ladder_resonance = 2.8
ladder_drive = 5
lfo_sync = 8th
lfo_shape = Triangle
lfo_to_cutoff = 3
env_attack = 0.002
env_decay = 0.3
env_sustain = 1
env_release = 0.08
shaper_drive = 6
shaper_asym = 0.25
master_saturation = 2.6
sub_level = 0.4
chorus_enabled = off
reverb_mix = 0.0
gain = -3
",
    ),
    (
        "dark-pad",
        "morph = 9
unison = 5
unison_detune = 18
unison_spread = 1
noise = 0.04
cutoff = 1500
resonance = 1.6
lfo_rate = 0.15
lfo_shape = Triangle
lfo_to_cutoff = 0.8
lfo_to_morph = 3
env_attack = 1.2
env_decay = 1.5
env_sustain = 0.8
env_release = 3
chorus_enabled = on
chorus_mix = 0.5
chorus_depth = 16
reverb_mix = 0.6
reverb_feedback = 0.8
reverb_damp = 0.75
gain = 0
",
    ),
    (
        "vibrato-lead",
        "voice_mode = Legato
glide = 0.06
morph = 11
cutoff = 2600
resonance = 2
env_amount = 1200
env_attack = 0.01
env_decay = 0.4
env_sustain = 0.75
env_release = 0.3
lfo_rate = 5.8
lfo_to_pitch = 0.35
lfo_fade = 0.5
shaper_drive = 3
chorus_mix = 0.35
reverb_mix = 0.35
gain = -3
",
    ),
];

pub fn builtin_preset(name: &str) -> Option<&'static str> {
    BUILTIN_PRESETS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, t)| *t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_defaults_in_range() {
        for (i, p) in PARAMS.iter().enumerate() {
            assert!(PARAMS[i + 1..].iter().all(|q| q.id != p.id), "duplicate id {}", p.id);
            assert!(p.min <= p.default && p.default <= p.max, "{} default out of range", p.id);
            assert_eq!(p.sanitize(p.default), p.default, "{} default not sanitized", p.id);
        }
        for (_, id) in CC_MAP {
            assert!(index_of(id).is_some(), "CC map points at unknown {id}");
        }
    }

    #[test]
    fn typed_values() {
        let s = SynthParams::new();
        assert_eq!(s.set_text("cutoff", "800").unwrap(), 800.0);
        assert_eq!(s.set_text("cutoff", "99999").unwrap(), 20_000.0); // clamped
        assert!(s.set_text("cutoff", "loud").is_err());
        assert!(s.set_text("cutoff", "NaN").is_err());
        assert_eq!(s.set_text("filter_type", "ladder").unwrap(), 1.0);
        assert_eq!(s.set_text("filter_type", "SVF").unwrap(), 0.0);
        assert_eq!(s.set_text("chorus_enabled", "off").unwrap(), 0.0);
        assert_eq!(s.set_text("sub_octave", "1.7").unwrap(), 2.0);
        assert!(s.set_text("nope", "1").is_err());
    }

    #[test]
    fn generation_moves_on_change() {
        let s = SynthParams::new();
        let g = s.generation();
        s.set(0, -10.0);
        assert!(s.generation() > g);
    }

    #[test]
    fn preset_round_trip() {
        let a = SynthParams::new();
        a.set_text("cutoff", "432.5").unwrap();
        a.set_text("filter_type", "ladder").unwrap();
        a.set_text("env_loop", "on").unwrap();
        let text = a.to_preset("test");

        let b = SynthParams::new();
        assert!(b.load_preset(&text).is_empty());
        for (i, p) in PARAMS.iter().enumerate() {
            assert!((a.get(i) - b.get(i)).abs() < 1e-3, "{} differs", p.id);
        }
    }

    #[test]
    fn preset_load_resets_and_reports() {
        let s = SynthParams::new();
        s.set_text("morph", "9").unwrap();
        let w = s.load_preset("cutoff = 500\nwobble = 3\nresonance = x\njunk\n");
        assert_eq!(w.len(), 3);
        assert_eq!(s.get_by_id("cutoff"), Some(500.0));
        assert_eq!(s.get_by_id("morph"), Some(0.0)); // back to default
    }

    #[test]
    fn builtin_presets_load_cleanly() {
        for (name, text) in BUILTIN_PRESETS {
            let s = SynthParams::new();
            assert!(s.load_preset(text).is_empty(), "preset {name} has bad lines");
        }
        assert!(builtin_preset("Moog-Bass").is_some());
        // the presets that use the voice and LFO knobs really set them
        let s = SynthParams::new();
        s.load_preset(builtin_preset("wobble-bass").unwrap());
        assert_eq!(s.get_by_id("voice_mode"), Some(1.0));
        assert_eq!(s.get_by_id("lfo_sync"), Some(2.0));
        assert_eq!(s.get_by_id("lfo_shape"), Some(1.0));
        s.load_preset(builtin_preset("glide-bass").unwrap());
        assert_eq!(s.get_by_id("voice_mode"), Some(2.0));
        assert_eq!(s.get_by_id("unison"), Some(3.0));
    }

    #[test]
    fn cc_mapping_uses_the_skew() {
        let s = SynthParams::new();
        assert!(s.apply_cc(74, 127));
        assert_eq!(s.get_by_id("cutoff"), Some(20_000.0));
        assert!(s.apply_cc(74, 0));
        assert_eq!(s.get_by_id("cutoff"), Some(20.0));
        s.apply_cc(74, 64);
        let mid = s.get_by_id("cutoff").unwrap();
        // skewed: the middle of the knob is far below the middle of the range
        assert!(mid > 500.0 && mid < 2500.0, "{mid}");
        assert!(!s.apply_cc(20, 64)); // unmapped
    }

    #[test]
    fn ab_bank_switches_and_stores_snapshots() {
        let s = SynthParams::new();
        s.set_text("cutoff", "600").unwrap();
        let mut ab = AbBank::new(&s);
        assert_eq!(ab.active_slot(), AbSlot::A);

        assert_eq!(ab.toggle(&s), AbSlot::B);
        s.set_text("cutoff", "4200").unwrap();
        ab.store_current(&s);
        assert_eq!(s.get_by_id("cutoff"), Some(4200.0));

        assert_eq!(ab.toggle(&s), AbSlot::A);
        assert_eq!(s.get_by_id("cutoff"), Some(600.0));

        ab.select(AbSlot::B, &s);
        assert_eq!(s.get_by_id("cutoff"), Some(4200.0));
    }

    #[test]
    fn ab_keeps_what_was_changed_in_each_slot() {
        let p = SynthParams::new();
        let cutoff = index_of("cutoff").unwrap();
        p.set_text("cutoff", "500").unwrap();
        let mut ab = AbBank::new(&p);
        p.set_text("cutoff", "900").unwrap(); // tweaked A
        assert_eq!(ab.toggle(&p), AbSlot::B);
        assert_eq!(p.get(cutoff), 500.0); // B is the sound from before
        p.set_text("cutoff", "1500").unwrap(); // tweaked B
        assert_eq!(ab.toggle(&p), AbSlot::A);
        assert_eq!(p.get(cutoff), 900.0);
        ab.select(AbSlot::B, &p);
        assert_eq!(p.get(cutoff), 1500.0);
        ab.select(AbSlot::B, &p);
        assert_eq!(p.get(cutoff), 1500.0);
    }
}
