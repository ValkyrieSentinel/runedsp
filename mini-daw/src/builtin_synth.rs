//! RuneDSP built into the DAW: the Zig DSP engine linked straight into
//! mini-daw and run as a graph node, no CLAP file needed.
//!
//! It talks to the same C functions the plugin uses (`zig_dsp/src/lib.zig`),
//! so it sounds the same. Parameters come from `SynthParams`, which the
//! control thread changes with commands and presets, and the audio thread
//! changes with MIDI CC.

use std::ffi::c_void;
use std::sync::Arc;

use crate::event::MidiEvent;
use crate::graph::{BlockInfo, Node};
use crate::synth_params::{SynthParams, index_of};

unsafe extern "C" {
    fn runedsp_init(sample_rate: f32) -> *mut c_void;
    fn runedsp_free(handle: *mut c_void);
    fn runedsp_note_on(handle: *mut c_void, note: u8, velocity: f32);
    fn runedsp_note_off(handle: *mut c_void, note: u8);
    fn runedsp_process(handle: *mut c_void, output_ptr: *mut f32, num_floats: usize);

    fn runedsp_set_cutoff(handle: *mut c_void, v: f32);
    fn runedsp_set_resonance(handle: *mut c_void, v: f32);
    fn runedsp_set_filter_drive(handle: *mut c_void, v: f32);
    fn runedsp_set_filter_type(handle: *mut c_void, v: u8);
    fn runedsp_set_ladder_resonance(handle: *mut c_void, v: f32);
    fn runedsp_set_ladder_drive(handle: *mut c_void, v: f32);
    fn runedsp_set_shaper_drive(handle: *mut c_void, v: f32);
    fn runedsp_set_shaper_asymmetry(handle: *mut c_void, v: f32);
    fn runedsp_set_morph(handle: *mut c_void, v: f32);
    fn runedsp_set_lfo_rate(handle: *mut c_void, v: f32);
    fn runedsp_set_master_saturation(handle: *mut c_void, v: f32);
    fn runedsp_set_master_makeup_gain(handle: *mut c_void, v: f32);
    fn runedsp_set_env_attack_time(handle: *mut c_void, v: f32);
    fn runedsp_set_env_hold_time(handle: *mut c_void, v: f32);
    fn runedsp_set_env_decay_time(handle: *mut c_void, v: f32);
    fn runedsp_set_env_sustain_level(handle: *mut c_void, v: f32);
    fn runedsp_set_env_release_time(handle: *mut c_void, v: f32);
    fn runedsp_set_env_attack_shape(handle: *mut c_void, v: u8);
    fn runedsp_set_env_velocity_to_attack(handle: *mut c_void, v: f32);
    fn runedsp_set_env_loop(handle: *mut c_void, v: bool);
    fn runedsp_set_env_amount(handle: *mut c_void, v: f32);
    fn runedsp_set_kick_punch_hz(handle: *mut c_void, v: f32);
    fn runedsp_set_kick_punch_ms(handle: *mut c_void, v: f32);
    fn runedsp_set_kick_body_hz(handle: *mut c_void, v: f32);
    fn runedsp_set_kick_body_ms(handle: *mut c_void, v: f32);
    fn runedsp_set_kick_click(handle: *mut c_void, v: f32);
    fn runedsp_set_chorus_rate(handle: *mut c_void, v: f32);
    fn runedsp_set_chorus_depth(handle: *mut c_void, v: f32);
    fn runedsp_set_chorus_feedback(handle: *mut c_void, v: f32);
    fn runedsp_set_chorus_mix(handle: *mut c_void, v: f32);
    fn runedsp_set_chorus_filter_cutoff(handle: *mut c_void, v: f32);
    fn runedsp_set_chorus_enabled(handle: *mut c_void, v: bool);
    fn runedsp_set_sub_level(handle: *mut c_void, v: f32);
    fn runedsp_set_sub_octave(handle: *mut c_void, v: u8);
    fn runedsp_set_sub_waveform(handle: *mut c_void, v: u8);
    fn runedsp_set_reverb_mix(handle: *mut c_void, v: f32);
    fn runedsp_set_reverb_feedback(handle: *mut c_void, v: f32);
    fn runedsp_set_reverb_damp(handle: *mut c_void, v: f32);
    fn runedsp_set_lfo_shape(handle: *mut c_void, v: u8);
    fn runedsp_set_lfo_sync(handle: *mut c_void, v: u8);
    fn runedsp_set_lfo_fade(handle: *mut c_void, v: f32);
    fn runedsp_set_lfo_to_cutoff(handle: *mut c_void, v: f32);
    fn runedsp_set_lfo_to_pitch(handle: *mut c_void, v: f32);
    fn runedsp_set_lfo_to_morph(handle: *mut c_void, v: f32);
    fn runedsp_set_unison(handle: *mut c_void, v: u8);
    fn runedsp_set_unison_detune(handle: *mut c_void, v: f32);
    fn runedsp_set_unison_spread(handle: *mut c_void, v: f32);
    fn runedsp_set_voice_mode(handle: *mut c_void, v: u8);
    fn runedsp_set_glide(handle: *mut c_void, v: f32);
    fn runedsp_set_noise(handle: *mut c_void, v: f32);
    fn runedsp_set_clock(handle: *mut c_void, bpm: f64, beat: f64);
}

/// The Zig engine renders in vectors of this many frames.
const VECTOR: usize = 8;
/// Same fixed makeup gain the plugin uses.
const MAKEUP_GAIN: f32 = 0.85;

type FloatSetter = unsafe extern "C" fn(*mut c_void, f32);
type ByteSetter = unsafe extern "C" fn(*mut c_void, u8);
type BoolSetter = unsafe extern "C" fn(*mut c_void, bool);

enum Setter {
    Float(FloatSetter),
    /// Takes the value divided by 1000 (ms -> s).
    Millis(FloatSetter),
    Byte(ByteSetter),
    Bool(BoolSetter),
}

/// Parameter id -> engine setter. `gain` is applied here in Rust.
const SETTERS: &[(&str, Setter)] = &[
    ("cutoff", Setter::Float(runedsp_set_cutoff)),
    ("resonance", Setter::Float(runedsp_set_resonance)),
    ("filter_drive", Setter::Float(runedsp_set_filter_drive)),
    ("filter_type", Setter::Byte(runedsp_set_filter_type)),
    ("ladder_resonance", Setter::Float(runedsp_set_ladder_resonance)),
    ("ladder_drive", Setter::Float(runedsp_set_ladder_drive)),
    ("shaper_drive", Setter::Float(runedsp_set_shaper_drive)),
    ("shaper_asym", Setter::Float(runedsp_set_shaper_asymmetry)),
    ("morph", Setter::Float(runedsp_set_morph)),
    ("lfo_rate", Setter::Float(runedsp_set_lfo_rate)),
    ("lfo_shape", Setter::Byte(runedsp_set_lfo_shape)),
    ("lfo_sync", Setter::Byte(runedsp_set_lfo_sync)),
    ("lfo_fade", Setter::Float(runedsp_set_lfo_fade)),
    ("lfo_to_cutoff", Setter::Float(runedsp_set_lfo_to_cutoff)),
    ("lfo_to_pitch", Setter::Float(runedsp_set_lfo_to_pitch)),
    ("lfo_to_morph", Setter::Float(runedsp_set_lfo_to_morph)),
    ("unison", Setter::Byte(runedsp_set_unison)),
    ("unison_detune", Setter::Float(runedsp_set_unison_detune)),
    ("unison_spread", Setter::Float(runedsp_set_unison_spread)),
    ("voice_mode", Setter::Byte(runedsp_set_voice_mode)),
    ("glide", Setter::Float(runedsp_set_glide)),
    ("noise", Setter::Float(runedsp_set_noise)),
    ("master_saturation", Setter::Float(runedsp_set_master_saturation)),
    ("env_attack", Setter::Float(runedsp_set_env_attack_time)),
    ("env_hold", Setter::Float(runedsp_set_env_hold_time)),
    ("env_decay", Setter::Float(runedsp_set_env_decay_time)),
    ("env_sustain", Setter::Float(runedsp_set_env_sustain_level)),
    ("env_release", Setter::Float(runedsp_set_env_release_time)),
    ("env_amount", Setter::Float(runedsp_set_env_amount)),
    ("env_attack_shape", Setter::Byte(runedsp_set_env_attack_shape)),
    ("env_velocity_to_attack", Setter::Float(runedsp_set_env_velocity_to_attack)),
    ("env_loop", Setter::Bool(runedsp_set_env_loop)),
    ("kick_punch_hz", Setter::Float(runedsp_set_kick_punch_hz)),
    ("kick_punch_ms", Setter::Float(runedsp_set_kick_punch_ms)),
    ("kick_body_hz", Setter::Float(runedsp_set_kick_body_hz)),
    ("kick_body_ms", Setter::Float(runedsp_set_kick_body_ms)),
    ("kick_click", Setter::Float(runedsp_set_kick_click)),
    ("chorus_enabled", Setter::Bool(runedsp_set_chorus_enabled)),
    ("chorus_rate", Setter::Float(runedsp_set_chorus_rate)),
    ("chorus_depth", Setter::Millis(runedsp_set_chorus_depth)),
    ("chorus_feedback", Setter::Float(runedsp_set_chorus_feedback)),
    ("chorus_mix", Setter::Float(runedsp_set_chorus_mix)),
    ("chorus_filter", Setter::Float(runedsp_set_chorus_filter_cutoff)),
    ("sub_level", Setter::Float(runedsp_set_sub_level)),
    ("sub_octave", Setter::Byte(runedsp_set_sub_octave)),
    ("sub_waveform", Setter::Byte(runedsp_set_sub_waveform)),
    ("reverb_mix", Setter::Float(runedsp_set_reverb_mix)),
    ("reverb_feedback", Setter::Float(runedsp_set_reverb_feedback)),
    ("reverb_damp", Setter::Float(runedsp_set_reverb_damp)),
];

pub struct RuneSynth {
    handle: *mut c_void,
    params: Arc<SynthParams>,
    /// `SETTERS` resolved to parameter indexes once, so the audio thread
    /// never searches by name.
    setter_index: Vec<usize>,
    gain_index: usize,
    applied_generation: u64,
    /// Volume knob as linear gain, and the value that glides towards it per
    /// sample (a jump from one block to the next is heard as zipper noise).
    gain: f32,
    gain_now: f32,
    /// Per-sample glide coefficient (about 15 ms).
    gain_coeff: f32,
    /// One rendered vector, interleaved, and how much of it is still unread.
    /// Lets blocks of any length (not just multiples of 8) come out seamless.
    vector: [f32; VECTOR * 2],
    vector_pos: usize,
}

// The handle is only used by whoever owns the node: built on the main thread,
// then moved to and used on the audio thread.
unsafe impl Send for RuneSynth {}

impl RuneSynth {
    /// Creates the engine (allocates, so call before audio starts) and
    /// applies the current parameters.
    pub fn new(sample_rate: f64, params: Arc<SynthParams>) -> Result<Self, String> {
        let handle = unsafe { runedsp_init(sample_rate as f32) };
        if handle.is_null() {
            return Err("runedsp_init failed".into());
        }
        let setter_index = SETTERS
            .iter()
            .map(|(id, _)| index_of(id).unwrap_or_else(|| panic!("no parameter {id}")))
            .collect();
        let mut synth = Self {
            handle,
            params,
            setter_index,
            gain_index: index_of("gain").expect("gain parameter"),
            applied_generation: 0,
            gain: 1.0,
            gain_now: 1.0,
            gain_coeff: 1.0 - (-1.0 / (0.015 * sample_rate as f32)).exp(),
            vector: [0.0; VECTOR * 2],
            vector_pos: VECTOR,
        };
        unsafe { runedsp_set_master_makeup_gain(handle, MAKEUP_GAIN) };
        synth.apply_params();
        synth.gain_now = synth.gain;
        Ok(synth)
    }

    pub fn params(&self) -> &Arc<SynthParams> {
        &self.params
    }

    /// Pushes all parameters to the engine if anything changed since last
    /// time. Cheap when nothing did: one atomic load.
    fn apply_params(&mut self) {
        let generation = self.params.generation();
        if generation == self.applied_generation {
            return;
        }
        self.applied_generation = generation;
        for ((_, setter), &i) in SETTERS.iter().zip(&self.setter_index) {
            let v = self.params.get(i);
            unsafe {
                match setter {
                    Setter::Float(f) => f(self.handle, v),
                    Setter::Millis(f) => f(self.handle, v / 1000.0),
                    Setter::Byte(f) => f(self.handle, v as u8),
                    Setter::Bool(f) => f(self.handle, v >= 0.5),
                }
            }
        }
        let db = self.params.get(self.gain_index);
        self.gain = 10f32.powf(db / 20.0);
    }

    fn handle_event(&mut self, ev: &MidiEvent) {
        if let Some((key, vel)) = ev.as_note_on() {
            unsafe { runedsp_note_on(self.handle, key, vel as f32 / 127.0) };
        } else if let Some(key) = ev.as_note_off() {
            unsafe { runedsp_note_off(self.handle, key) };
        } else if ev.data[0] & 0xF0 == 0xB0 {
            match ev.data[1] {
                // all notes off / all sound off
                120 | 123 => {
                    for key in 0..128u8 {
                        unsafe { runedsp_note_off(self.handle, key) };
                    }
                }
                cc => {
                    self.params.apply_cc(cc, ev.data[2]);
                }
            }
        }
    }
}

impl Node for RuneSynth {
    fn name(&self) -> &str {
        "RuneDSP (built in)"
    }

    fn process(&mut self, info: &BlockInfo, events: &[MidiEvent], out_l: &mut [f32], out_r: &mut [f32]) {
        let n = info.frames.min(out_l.len()).min(out_r.len());
        self.apply_params();
        // Song position in beats per frame, for an LFO synced to the tempo.
        let beats_per_frame = if info.sample_rate > 0.0 { info.tempo / 60.0 / info.sample_rate } else { 0.0 };
        let mut next = 0;
        for i in 0..n {
            if self.vector_pos == VECTOR {
                // Events are applied at the start of each 8-frame vector the
                // engine renders, so they can land up to 7 samples late.
                while next < events.len() && (events[next].offset as usize) <= i {
                    let ev = events[next];
                    self.handle_event(&ev);
                    next += 1;
                }
                self.apply_params();
                let beat = if info.playing { info.song_pos_beats + i as f64 * beats_per_frame } else { -1.0 };
                unsafe { runedsp_set_clock(self.handle, info.tempo, beat) };
                unsafe { runedsp_process(self.handle, self.vector.as_mut_ptr(), VECTOR * 2) };
                self.vector_pos = 0;
            }
            self.gain_now += (self.gain - self.gain_now) * self.gain_coeff;
            out_l[i] = self.vector[self.vector_pos * 2] * self.gain_now;
            out_r[i] = self.vector[self.vector_pos * 2 + 1] * self.gain_now;
            self.vector_pos += 1;
        }
        // anything left over still takes effect, for the next block
        for ev in &events[next..] {
            self.handle_event(ev);
        }
    }
}

impl Drop for RuneSynth {
    fn drop(&mut self) {
        unsafe { runedsp_free(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth_params::PARAMS;

    #[test]
    fn every_parameter_reaches_the_engine() {
        for p in PARAMS {
            if p.id == "gain" {
                continue;
            }
            assert!(SETTERS.iter().any(|(id, _)| *id == p.id), "{} has no setter", p.id);
        }
        for (id, _) in SETTERS {
            assert!(index_of(id).is_some(), "setter for unknown {id}");
        }
    }
}