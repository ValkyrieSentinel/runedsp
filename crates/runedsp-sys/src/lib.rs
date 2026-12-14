//! Raw C functions of the RuneDSP engine (`zig_dsp/src/lib.zig`).
//! Matches `include/runedsp.h`; both are written from lib.zig, so keep the three in step.
//! The functions that take a handle (from `runedsp_init`) do nothing when it is null.

use std::ffi::c_void;

/// The C interface version this crate was written against (`runedsp_abi_version`).
pub const ABI_VERSION: u32 = 1;

unsafe extern "C" {
    pub fn runedsp_abi_version() -> u32;
    pub fn runedsp_latency_samples(handle: *mut c_void) -> u32;
    pub fn runedsp_init(sample_rate: f32) -> *mut c_void;
    pub fn runedsp_free(handle: *mut c_void);
    pub fn runedsp_note_on(handle: *mut c_void, note: u8, velocity: f32);
    pub fn runedsp_note_off(handle: *mut c_void, note: u8);
    pub fn runedsp_set_cutoff(handle: *mut c_void, cutoff: f32);
    pub fn runedsp_set_resonance(handle: *mut c_void, res: f32);
    pub fn runedsp_set_filter_drive(handle: *mut c_void, drive: f32);
    pub fn runedsp_set_filter_type(handle: *mut c_void, filter_type: u8);
    pub fn runedsp_set_ladder_resonance(handle: *mut c_void, res: f32);
    pub fn runedsp_set_ladder_drive(handle: *mut c_void, drive: f32);
    pub fn runedsp_set_shaper_drive(handle: *mut c_void, drive: f32);
    pub fn runedsp_set_shaper_asymmetry(handle: *mut c_void, asym: f32);
    pub fn runedsp_set_morph(handle: *mut c_void, morph: f32);
    pub fn runedsp_set_lfo_rate(handle: *mut c_void, rate: f32);
    pub fn runedsp_set_env_amount(handle: *mut c_void, amount: f32);
    pub fn runedsp_set_kick_punch_hz(handle: *mut c_void, hz: f32);
    pub fn runedsp_set_kick_punch_ms(handle: *mut c_void, ms: f32);
    pub fn runedsp_set_kick_body_hz(handle: *mut c_void, hz: f32);
    pub fn runedsp_set_kick_body_ms(handle: *mut c_void, ms: f32);
    pub fn runedsp_set_kick_click(handle: *mut c_void, amount: f32);
    pub fn runedsp_set_master_saturation(handle: *mut c_void, drive: f32);
    pub fn runedsp_set_master_makeup_gain(handle: *mut c_void, gain: f32);
    pub fn runedsp_set_env_attack_time(handle: *mut c_void, time: f32);
    pub fn runedsp_set_env_hold_time(handle: *mut c_void, time: f32);
    pub fn runedsp_set_env_decay_time(handle: *mut c_void, time: f32);
    pub fn runedsp_set_env_sustain_level(handle: *mut c_void, level: f32);
    pub fn runedsp_set_env_release_time(handle: *mut c_void, time: f32);
    pub fn runedsp_set_env_attack_shape(handle: *mut c_void, shape: u8);
    pub fn runedsp_set_env_velocity_to_attack(handle: *mut c_void, amount: f32);
    pub fn runedsp_set_env_loop(handle: *mut c_void, enabled: bool);
    pub fn runedsp_set_chorus_rate(handle: *mut c_void, rate: f32);
    pub fn runedsp_set_chorus_depth(handle: *mut c_void, depth: f32);
    pub fn runedsp_set_chorus_feedback(handle: *mut c_void, feedback: f32);
    pub fn runedsp_set_chorus_mix(handle: *mut c_void, mix: f32);
    pub fn runedsp_set_chorus_filter_cutoff(handle: *mut c_void, cutoff: f32);
    pub fn runedsp_set_chorus_enabled(handle: *mut c_void, enabled: bool);
    pub fn runedsp_set_sub_level(handle: *mut c_void, level: f32);
    pub fn runedsp_set_sub_octave(handle: *mut c_void, octave: u8);
    pub fn runedsp_set_sub_waveform(handle: *mut c_void, wf: u8);
    pub fn runedsp_set_reverb_mix(handle: *mut c_void, mix: f32);
    pub fn runedsp_set_reverb_feedback(handle: *mut c_void, fb: f32);
    pub fn runedsp_set_reverb_damp(handle: *mut c_void, damp: f32);
    pub fn runedsp_set_lfo_shape(handle: *mut c_void, shape: u8);
    pub fn runedsp_set_lfo_sync(handle: *mut c_void, choice: u8);
    pub fn runedsp_set_lfo_fade(handle: *mut c_void, seconds: f32);
    pub fn runedsp_set_lfo_to_cutoff(handle: *mut c_void, octaves: f32);
    pub fn runedsp_set_lfo_to_pitch(handle: *mut c_void, semitones: f32);
    pub fn runedsp_set_lfo_to_morph(handle: *mut c_void, steps: f32);
    pub fn runedsp_set_unison(handle: *mut c_void, count: u8);
    pub fn runedsp_set_unison_detune(handle: *mut c_void, cents: f32);
    pub fn runedsp_set_unison_spread(handle: *mut c_void, spread: f32);
    pub fn runedsp_set_voice_mode(handle: *mut c_void, mode: u8);
    pub fn runedsp_set_glide(handle: *mut c_void, seconds: f32);
    pub fn runedsp_set_noise(handle: *mut c_void, level: f32);
    pub fn runedsp_set_clock(handle: *mut c_void, bpm: f64, beat: f64);
    pub fn runedsp_process(handle: *mut c_void, output_ptr: *mut f32, num_floats: usize);
}
