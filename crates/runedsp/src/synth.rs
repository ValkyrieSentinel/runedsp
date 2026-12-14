//! The RuneDSP synth as a Rust value: the Zig engine behind a handle, fed
//! from `SynthParams`, rendering any block length.
//!
//! It calls the same C functions the plugin uses (`zig_dsp/src/lib.zig`), so
//! it sounds the same. Parameters come from `SynthParams`, which a host's
//! control thread changes with commands and presets, and its audio thread
//! changes with MIDI CC.

use std::ffi::c_void;
use std::sync::Arc;

use runedsp_sys::*;

use crate::Processor;
use crate::params::{SynthParams, index_of};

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

pub struct Synth {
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
    sample_rate: f64,
    /// The host's tempo, and the song position in beats at the start of the
    /// next block (None while stopped), for an LFO synced to the song.
    tempo: f64,
    song_beat: Option<f64>,
}

// The handle is only used by whoever owns the node: built on the main thread,
// then moved to and used on the audio thread.
unsafe impl Send for Synth {}

impl Synth {
    /// Creates the engine (allocates, so call before audio starts) and
    /// applies the current parameters.
    pub fn new(sample_rate: f64, params: Arc<SynthParams>) -> Result<Self, String> {
        let handle = unsafe { runedsp_init(sample_rate as f32) };
        if handle.is_null() {
            return Err("runedsp_init failed".into());
        }
        let abi = unsafe { runedsp_abi_version() };
        if abi != ABI_VERSION {
            unsafe { runedsp_free(handle) };
            return Err(format!("engine C interface is version {abi}, this crate expects {ABI_VERSION}"));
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
            sample_rate,
            tempo: 120.0,
            song_beat: None,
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

    /// The tempo and where the song is at the start of the next `process`
    /// call, in beats (`None` while stopped). Call it before each block; an
    /// LFO synced to the song (`lfo_sync`) follows it, and runs free at the
    /// tempo while the song is stopped.
    pub fn set_transport(&mut self, tempo: f64, song_beat: Option<f64>) {
        if tempo.is_finite() && tempo > 0.0 {
            self.tempo = tempo;
        }
        self.song_beat = song_beat.filter(|b| b.is_finite());
    }

    /// Applies one event to the engine now.
    pub fn apply_event(&mut self, ev: SynthEvent) {
        unsafe {
            match ev {
                SynthEvent::NoteOn { key, velocity } => runedsp_note_on(self.handle, key, velocity),
                SynthEvent::NoteOff { key } => runedsp_note_off(self.handle, key),
                SynthEvent::AllNotesOff => {
                    for key in 0..128u8 {
                        runedsp_note_off(self.handle, key);
                    }
                }
            }
        }
    }

    /// Renders `out_l.len()` frames (both outputs the same length).
    ///
    /// `events` are the host's events for this block, sorted by frame.
    /// `offset` gives an event's frame. `land` is called once per event at
    /// the moment it lands, on the audio thread, and returns what the engine
    /// should play, if anything; a host can also react there (a MIDI CC
    /// changing a parameter, for one). Events are applied at the start of
    /// each 8-frame vector the engine renders, so they can land up to 7
    /// samples late. No allocation, no locks.
    pub fn process<E>(
        &mut self,
        events: &[E],
        offset: impl Fn(&E) -> usize,
        mut land: impl FnMut(&E) -> Option<SynthEvent>,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let n = out_l.len().min(out_r.len());
        self.apply_params();
        let beats_per_frame = self.tempo / 60.0 / self.sample_rate;
        let mut next = 0;
        for i in 0..n {
            if self.vector_pos == VECTOR {
                while next < events.len() && offset(&events[next]) <= i {
                    if let Some(ev) = land(&events[next]) {
                        self.apply_event(ev);
                    }
                    next += 1;
                }
                self.apply_params();
                let beat = self.song_beat.map_or(-1.0, |b| b + i as f64 * beats_per_frame);
                unsafe { runedsp_set_clock(self.handle, self.tempo, beat) };
                unsafe { runedsp_process(self.handle, self.vector.as_mut_ptr(), VECTOR * 2) };
                self.vector_pos = 0;
            }
            self.gain_now += (self.gain - self.gain_now) * self.gain_coeff;
            out_l[i] = self.vector[self.vector_pos * 2] * self.gain_now;
            out_r[i] = self.vector[self.vector_pos * 2 + 1] * self.gain_now;
            self.vector_pos += 1;
        }
        // where the next block starts, if the host doesn't say
        if let Some(b) = &mut self.song_beat {
            *b += n as f64 * beats_per_frame;
        }
        // anything left over still takes effect, for the next block
        for e in &events[next..] {
            if let Some(ev) = land(e) {
                self.apply_event(ev);
            }
        }
    }
}

/// What the engine plays. Velocity is 0..1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SynthEvent {
    NoteOn { key: u8, velocity: f32 },
    NoteOff { key: u8 },
    AllNotesOff,
}

impl Processor for Synth {
    fn latency_samples(&self) -> u32 {
        unsafe { runedsp_latency_samples(self.handle) }
    }

    /// Stops every note and drops the rest of the vector already rendered.
    fn reset(&mut self) {
        self.apply_event(SynthEvent::AllNotesOff);
        self.vector = [0.0; VECTOR * 2];
        self.vector_pos = VECTOR;
    }
}

impl Drop for Synth {
    fn drop(&mut self) {
        unsafe { runedsp_free(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::PARAMS;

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