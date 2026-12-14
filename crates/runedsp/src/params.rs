//! Parameters of the RuneDSP synth, and the preset text format.
//!
//! The list mirrors the plugin's parameters (same ids, ranges and defaults as
//! `plugin/src/lib.rs`), so a sound made in a host and one made in the plugin
//! mean the same thing.
//!
//! Values are stored as atomics: the control thread (commands, presets) and
//! the audio thread (MIDI CC in the host) can both change them without locks. A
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

pub const fn float(id: &'static str, name: &'static str, min: f32, max: f32, default: f32, skew: f32, unit: &'static str) -> ParamSpec {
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
}
