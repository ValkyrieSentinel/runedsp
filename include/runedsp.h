/* RuneDSP engine C interface. Generated from zig_dsp/src/lib.zig. */
#ifndef RUNEDSP_H
#define RUNEDSP_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RUNEDSP_ABI_VERSION 1u

typedef void *RunedspHandle;

uint32_t runedsp_abi_version(void);
uint32_t runedsp_latency_samples(RunedspHandle handle);
RunedspHandle runedsp_init(float sample_rate);
void runedsp_free(RunedspHandle handle);
void runedsp_note_on(RunedspHandle handle, uint8_t note, float velocity);
void runedsp_note_off(RunedspHandle handle, uint8_t note);
void runedsp_set_cutoff(RunedspHandle handle, float cutoff);
void runedsp_set_resonance(RunedspHandle handle, float res);
void runedsp_set_filter_drive(RunedspHandle handle, float drive);
void runedsp_set_filter_type(RunedspHandle handle, uint8_t filter_type);
void runedsp_set_ladder_resonance(RunedspHandle handle, float res);
void runedsp_set_ladder_drive(RunedspHandle handle, float drive);
void runedsp_set_shaper_drive(RunedspHandle handle, float drive);
void runedsp_set_shaper_asymmetry(RunedspHandle handle, float asym);
void runedsp_set_morph(RunedspHandle handle, float morph);
void runedsp_set_lfo_rate(RunedspHandle handle, float rate);
void runedsp_set_env_amount(RunedspHandle handle, float amount);
void runedsp_set_kick_punch_hz(RunedspHandle handle, float hz);
void runedsp_set_kick_punch_ms(RunedspHandle handle, float ms);
void runedsp_set_kick_body_hz(RunedspHandle handle, float hz);
void runedsp_set_kick_body_ms(RunedspHandle handle, float ms);
void runedsp_set_kick_click(RunedspHandle handle, float amount);
void runedsp_set_master_saturation(RunedspHandle handle, float drive);
void runedsp_set_master_makeup_gain(RunedspHandle handle, float gain);
void runedsp_set_env_attack_time(RunedspHandle handle, float time);
void runedsp_set_env_hold_time(RunedspHandle handle, float time);
void runedsp_set_env_decay_time(RunedspHandle handle, float time);
void runedsp_set_env_sustain_level(RunedspHandle handle, float level);
void runedsp_set_env_release_time(RunedspHandle handle, float time);
void runedsp_set_env_attack_shape(RunedspHandle handle, uint8_t shape);
void runedsp_set_env_velocity_to_attack(RunedspHandle handle, float amount);
void runedsp_set_env_loop(RunedspHandle handle, bool enabled);
void runedsp_set_chorus_rate(RunedspHandle handle, float rate);
void runedsp_set_chorus_depth(RunedspHandle handle, float depth);
void runedsp_set_chorus_feedback(RunedspHandle handle, float feedback);
void runedsp_set_chorus_mix(RunedspHandle handle, float mix);
void runedsp_set_chorus_filter_cutoff(RunedspHandle handle, float cutoff);
void runedsp_set_chorus_enabled(RunedspHandle handle, bool enabled);
void runedsp_set_sub_level(RunedspHandle handle, float level);
void runedsp_set_sub_octave(RunedspHandle handle, uint8_t octave);
void runedsp_set_sub_waveform(RunedspHandle handle, uint8_t wf);
void runedsp_set_reverb_mix(RunedspHandle handle, float mix);
void runedsp_set_reverb_feedback(RunedspHandle handle, float fb);
void runedsp_set_reverb_damp(RunedspHandle handle, float damp);
void runedsp_set_lfo_shape(RunedspHandle handle, uint8_t shape);
void runedsp_set_lfo_sync(RunedspHandle handle, uint8_t choice);
void runedsp_set_lfo_fade(RunedspHandle handle, float seconds);
void runedsp_set_lfo_to_cutoff(RunedspHandle handle, float octaves);
void runedsp_set_lfo_to_pitch(RunedspHandle handle, float semitones);
void runedsp_set_lfo_to_morph(RunedspHandle handle, float steps);
void runedsp_set_unison(RunedspHandle handle, uint8_t count);
void runedsp_set_unison_detune(RunedspHandle handle, float cents);
void runedsp_set_unison_spread(RunedspHandle handle, float spread);
void runedsp_set_voice_mode(RunedspHandle handle, uint8_t mode);
void runedsp_set_glide(RunedspHandle handle, float seconds);
void runedsp_set_noise(RunedspHandle handle, float level);
void runedsp_set_clock(RunedspHandle handle, double bpm, double beat);
void runedsp_process(RunedspHandle handle, float * output_ptr, size_t num_floats);

#ifdef __cplusplus
}
#endif

#endif
