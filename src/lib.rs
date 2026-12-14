use nih_plug::prelude::*;
use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;
use std::io::Write;

#[derive(Enum, Debug, Clone, Copy, PartialEq)]
pub enum CurveShape {
    #[name = "Linear"]
    Linear,
    #[name = "Exponential"]
    Exponential,
    #[name = "Logarithmic"]
    Logarithmic,
    #[name = "S-Curve"]
    SCurve,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq)]
pub enum FilterType {
    #[name = "SVF"]
    Svf,
    #[name = "Ladder (Moog)"]
    Ladder,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq)]
pub enum VoiceMode {
    #[name = "Poly"]
    Poly,
    #[name = "Mono"]
    Mono,
    #[name = "Legato"]
    Legato,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq)]
pub enum LfoShape {
    #[name = "Sine"]
    Sine,
    #[name = "Triangle"]
    Triangle,
    #[name = "Square"]
    Square,
    #[name = "Saw"]
    Saw,
    #[name = "Random"]
    Random,
}

/// Same order as `LFO_SYNC_BEATS` in zig_dsp/src/poly.zig.
#[derive(Enum, Debug, Clone, Copy, PartialEq)]
pub enum LfoSync {
    #[name = "Free"]
    Free,
    #[name = "16th"]
    Sixteenth,
    #[name = "8th"]
    Eighth,
    #[name = "Beat"]
    Beat,
    #[name = "2 beats"]
    TwoBeats,
    #[name = "Bar"]
    Bar,
    #[name = "2 bars"]
    TwoBars,
    #[name = "4 bars"]
    FourBars,
}

unsafe extern "C" {
    fn runedsp_init(sample_rate: f32) -> *mut c_void;
    fn runedsp_free(handle: *mut c_void);
    
    fn runedsp_note_on(handle: *mut c_void, note: u8, velocity: f32);
    fn runedsp_note_off(handle: *mut c_void, note: u8);
    
    fn runedsp_process(handle: *mut c_void, output_ptr: *mut f32, num_floats: usize);
    
    fn runedsp_set_cutoff(handle: *mut c_void, cutoff: f32);
    fn runedsp_set_resonance(handle: *mut c_void, res: f32);
    fn runedsp_set_filter_drive(handle: *mut c_void, drive: f32);
    fn runedsp_set_filter_type(handle: *mut c_void, filter_type: u8);
    fn runedsp_set_ladder_resonance(handle: *mut c_void, res: f32);
    fn runedsp_set_ladder_drive(handle: *mut c_void, drive: f32);
    fn runedsp_set_shaper_drive(handle: *mut c_void, drive: f32);
    fn runedsp_set_shaper_asymmetry(handle: *mut c_void, asym: f32);
    fn runedsp_set_morph(handle: *mut c_void, morph: f32);
    fn runedsp_set_lfo_rate(handle: *mut c_void, rate: f32);
    fn runedsp_set_master_saturation(handle: *mut c_void, drive: f32);
    fn runedsp_set_master_makeup_gain(handle: *mut c_void, gain: f32);
    
    fn runedsp_set_env_attack_time(handle: *mut c_void, time: f32);
    fn runedsp_set_env_hold_time(handle: *mut c_void, time: f32);
    fn runedsp_set_env_decay_time(handle: *mut c_void, time: f32);
    fn runedsp_set_env_sustain_level(handle: *mut c_void, level: f32);
    fn runedsp_set_env_release_time(handle: *mut c_void, time: f32);
    fn runedsp_set_env_attack_shape(handle: *mut c_void, shape: u8);
    fn runedsp_set_env_velocity_to_attack(handle: *mut c_void, amount: f32);
    fn runedsp_set_env_loop(handle: *mut c_void, enabled: bool);
    fn runedsp_set_env_amount(handle: *mut c_void, amount: f32);

    fn runedsp_set_kick_punch_hz(handle: *mut c_void, hz: f32);
    fn runedsp_set_kick_punch_ms(handle: *mut c_void, ms: f32);
    fn runedsp_set_kick_body_hz(handle: *mut c_void, hz: f32);
    fn runedsp_set_kick_body_ms(handle: *mut c_void, ms: f32);
    fn runedsp_set_kick_click(handle: *mut c_void, amount: f32);
    
    fn runedsp_set_chorus_rate(handle: *mut c_void, rate: f32);
    fn runedsp_set_chorus_depth(handle: *mut c_void, depth: f32);
    fn runedsp_set_chorus_feedback(handle: *mut c_void, feedback: f32);
    fn runedsp_set_chorus_mix(handle: *mut c_void, mix: f32);
    fn runedsp_set_chorus_filter_cutoff(handle: *mut c_void, cutoff: f32);
    fn runedsp_set_chorus_enabled(handle: *mut c_void, enabled: bool);
    
    fn runedsp_set_sub_level(handle: *mut c_void, level: f32);
    fn runedsp_set_sub_octave(handle: *mut c_void, octave: u8);
    fn runedsp_set_sub_waveform(handle: *mut c_void, wf: u8);
 
    fn runedsp_set_reverb_mix(handle: *mut c_void, mix: f32);
    fn runedsp_set_reverb_feedback(handle: *mut c_void, fb: f32);
    fn runedsp_set_reverb_damp(handle: *mut c_void, damp: f32);

    fn runedsp_set_lfo_shape(handle: *mut c_void, shape: u8);
    fn runedsp_set_lfo_sync(handle: *mut c_void, choice: u8);
    fn runedsp_set_lfo_fade(handle: *mut c_void, seconds: f32);
    fn runedsp_set_lfo_to_cutoff(handle: *mut c_void, octaves: f32);
    fn runedsp_set_lfo_to_pitch(handle: *mut c_void, semitones: f32);
    fn runedsp_set_lfo_to_morph(handle: *mut c_void, steps: f32);
    fn runedsp_set_unison(handle: *mut c_void, count: u8);
    fn runedsp_set_unison_detune(handle: *mut c_void, cents: f32);
    fn runedsp_set_unison_spread(handle: *mut c_void, spread: f32);
    fn runedsp_set_voice_mode(handle: *mut c_void, mode: u8);
    fn runedsp_set_glide(handle: *mut c_void, seconds: f32);
    fn runedsp_set_noise(handle: *mut c_void, level: f32);
    fn runedsp_set_clock(handle: *mut c_void, bpm: f64, beat: f64);
}

fn log_rust(msg: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/runedsp_rust.log")
    {
        let _ = writeln!(file, "[Rust] {}", msg);
    }
}

/// The Zig engine renders in vectors of this many frames.
const VECTOR: usize = 8;

struct RuneDsp {
    params: Arc<RuneParams>,
    synth_handle: *mut c_void,
    sample_rate: f32,
    /// One rendered vector, interleaved, and how much of it is still unread.
    /// Hosts may hand us blocks of any length (nih_plug also splits blocks at
    /// every automation point); the unread rest carries over to the next
    /// block, so no audio is lost when a block is not a multiple of 8.
    vector: [f32; VECTOR * 2],
    vector_pos: usize,
}

unsafe impl Send for RuneDsp {}
unsafe impl Sync for RuneDsp {}

impl Drop for RuneDsp {
    fn drop(&mut self) {
        log_rust("Drop викликано");
        if !self.synth_handle.is_null() {
            unsafe {
                runedsp_free(self.synth_handle);
            }
        }
    }
}

#[derive(Params)]
struct RuneParams {
    #[id = "gain"] pub gain: FloatParam,
    #[id = "cutoff"] pub cutoff: FloatParam,
    #[id = "resonance"] pub resonance: FloatParam,
    #[id = "filter_drive"] pub filter_drive: FloatParam,
    #[id = "filter_type"] pub filter_type: EnumParam<FilterType>,
    #[id = "ladder_resonance"] pub ladder_resonance: FloatParam,
    #[id = "ladder_drive"] pub ladder_drive: FloatParam,
    #[id = "shaper_drive"] pub shaper_drive: FloatParam,
    #[id = "shaper_asym"] pub shaper_asym: FloatParam,
    #[id = "morph"] pub morph: FloatParam,
    #[id = "lfo_rate"] pub lfo_rate: FloatParam,
    #[id = "lfo_shape"] pub lfo_shape: EnumParam<LfoShape>,
    #[id = "lfo_sync"] pub lfo_sync: EnumParam<LfoSync>,
    #[id = "lfo_fade"] pub lfo_fade: FloatParam,
    #[id = "lfo_to_cutoff"] pub lfo_to_cutoff: FloatParam,
    #[id = "lfo_to_pitch"] pub lfo_to_pitch: FloatParam,
    #[id = "lfo_to_morph"] pub lfo_to_morph: FloatParam,
    #[id = "master_saturation"] pub master_saturation: FloatParam,
    
    #[id = "env_attack"] pub env_attack: FloatParam,
    #[id = "env_hold"] pub env_hold: FloatParam,
    #[id = "env_decay"] pub env_decay: FloatParam,
    #[id = "env_sustain"] pub env_sustain: FloatParam,
    #[id = "env_release"] pub env_release: FloatParam,
    
    #[id = "env_attack_shape"] pub env_attack_shape: EnumParam<CurveShape>,
    #[id = "env_velocity_to_attack"] pub env_velocity_to_attack: FloatParam,
    #[id = "env_loop"] pub env_loop: BoolParam,
    #[id = "env_amount"] pub env_amount: FloatParam,

    #[id = "kick_punch_hz"] pub kick_punch_hz: FloatParam,
    #[id = "kick_punch_ms"] pub kick_punch_ms: FloatParam,
    #[id = "kick_body_hz"] pub kick_body_hz: FloatParam,
    #[id = "kick_body_ms"] pub kick_body_ms: FloatParam,
    #[id = "kick_click"] pub kick_click: FloatParam,
    
    #[id = "chorus_enabled"] pub chorus_enabled: BoolParam,
    #[id = "chorus_rate"] pub chorus_rate: FloatParam,
    #[id = "chorus_depth"] pub chorus_depth: FloatParam,
    #[id = "chorus_feedback"] pub chorus_feedback: FloatParam,
    #[id = "chorus_mix"] pub chorus_mix: FloatParam,
    #[id = "chorus_filter"] pub chorus_filter: FloatParam,
    
    #[id = "unison"] pub unison: IntParam,
    #[id = "unison_detune"] pub unison_detune: FloatParam,
    #[id = "unison_spread"] pub unison_spread: FloatParam,
    #[id = "voice_mode"] pub voice_mode: EnumParam<VoiceMode>,
    #[id = "glide"] pub glide: FloatParam,
    #[id = "noise"] pub noise: FloatParam,

    #[id = "sub_level"] pub sub_level: FloatParam,
    #[id = "sub_octave"] pub sub_octave: IntParam,
    #[id = "sub_waveform"] pub sub_waveform: IntParam,

    #[id = "reverb_mix"] pub reverb_mix: FloatParam,
    #[id = "reverb_feedback"] pub reverb_feedback: FloatParam,
    #[id = "reverb_damp"] pub reverb_damp: FloatParam,
}

impl Default for RuneParams {
    fn default() -> Self {
        Self {
            gain: FloatParam::new("Master Gain", -6.0, FloatRange::Linear { min: -60.0, max: 0.0 })
                .with_unit(" dB")
                .with_smoother(SmoothingStyle::Linear(20.0)),
            cutoff: FloatParam::new("Filter Cutoff", 1500.0, FloatRange::Skewed { min: 20.0, max: 20000.0, factor: 0.25 }).with_unit(" Hz"),
            resonance: FloatParam::new("Filter Resonance", 1.0, FloatRange::Linear { min: 0.1, max: 14.9 }),
            filter_drive: FloatParam::new("Filter Drive", 1.0, FloatRange::Linear { min: 1.0, max: 10.0 }),
            filter_type: EnumParam::new("Filter Type", FilterType::Svf),
            ladder_resonance: FloatParam::new("Ladder Resonance", 1.0, FloatRange::Linear { min: 0.0, max: 4.0 }),
            ladder_drive: FloatParam::new("Ladder Drive", 1.0, FloatRange::Linear { min: 1.0, max: 8.0 }),
            shaper_drive: FloatParam::new("Shaper Drive", 2.0, FloatRange::Linear { min: 1.0, max: 20.0 }),
            shaper_asym: FloatParam::new("Shaper Asymmetry", 0.15, FloatRange::Linear { min: -0.5, max: 0.5 }),
            morph: FloatParam::new("Wavetable Morph", 0.0, FloatRange::Linear { min: 0.0, max: 15.0 }),
            lfo_rate: FloatParam::new("LFO Rate", 1.0, FloatRange::Skewed { min: 0.05, max: 20.0, factor: 0.4 }).with_unit(" Hz"),
            lfo_shape: EnumParam::new("LFO Shape", LfoShape::Sine),
            lfo_sync: EnumParam::new("LFO Sync", LfoSync::Free),
            lfo_fade: FloatParam::new("LFO Fade In", 0.0, FloatRange::Skewed { min: 0.0, max: 5.0, factor: 0.4 }).with_unit(" s"),
            lfo_to_cutoff: FloatParam::new("LFO → Cutoff", 0.0, FloatRange::Linear { min: -4.0, max: 4.0 }).with_unit(" oct"),
            lfo_to_pitch: FloatParam::new("LFO → Pitch", 0.0, FloatRange::Linear { min: -12.0, max: 12.0 }).with_unit(" st"),
            lfo_to_morph: FloatParam::new("LFO → Morph", 0.0, FloatRange::Linear { min: -15.0, max: 15.0 }),
            master_saturation: FloatParam::new("Master Dirt", 1.0, FloatRange::Linear { min: 1.0, max: 4.0 }),
            
            env_attack: FloatParam::new("Env Attack", 0.01, FloatRange::Skewed { min: 0.001, max: 5.0, factor: 0.3 }).with_unit(" s"),
            env_hold: FloatParam::new("Env Hold", 0.0, FloatRange::Skewed { min: 0.0, max: 2.0, factor: 0.3 }).with_unit(" s"),
            env_decay: FloatParam::new("Env Decay", 0.3, FloatRange::Skewed { min: 0.001, max: 5.0, factor: 0.3 }).with_unit(" s"),
            env_sustain: FloatParam::new("Env Sustain", 0.0, FloatRange::Linear { min: 0.0, max: 1.0 }),
            env_release: FloatParam::new("Env Release", 3.0, FloatRange::Skewed { min: 0.001, max: 5.0, factor: 0.3 }).with_unit(" s"),
            env_amount: FloatParam::new("Env Amount", 0.0, FloatRange::Linear { min: 0.0, max: 10000.0 }),
            
            env_attack_shape: EnumParam::new("Env Attack Shape", CurveShape::Exponential),
            env_velocity_to_attack: FloatParam::new("Vel → Attack", 0.0, FloatRange::Linear { min: -1.0, max: 1.0 }),
            env_loop: BoolParam::new("Env Loop", false),

            kick_punch_hz: FloatParam::new("Kick Punch Hz", 0.0, FloatRange::Linear { min: 0.0, max: 1200.0 }).with_unit(" Hz"),
            kick_punch_ms: FloatParam::new("Kick Punch Time", 12.0, FloatRange::Linear { min: 1.0, max: 50.0 }).with_unit(" ms"),
            kick_body_hz: FloatParam::new("Kick Body Hz", 0.0, FloatRange::Linear { min: 0.0, max: 300.0 }).with_unit(" Hz"),
            kick_body_ms: FloatParam::new("Kick Body Time", 85.0, FloatRange::Linear { min: 10.0, max: 250.0 }).with_unit(" ms"),
            kick_click: FloatParam::new("Kick Click", 0.0, FloatRange::Linear { min: 0.0, max: 1.0 }),
            
            chorus_enabled: BoolParam::new("Chorus Enable", true),
            chorus_rate: FloatParam::new("Chorus Rate", 0.3, FloatRange::Skewed { min: 0.05, max: 3.0, factor: 0.4 }).with_unit(" Hz"),
            chorus_depth: FloatParam::new("Chorus Depth", 12.0, FloatRange::Linear { min: 5.0, max: 25.0 }).with_unit(" ms"),
            chorus_feedback: FloatParam::new("Chorus Feedback", 0.35, FloatRange::Linear { min: 0.0, max: 0.6 }),
            chorus_mix: FloatParam::new("Chorus Mix", 0.5, FloatRange::Linear { min: 0.0, max: 1.0 }),
            chorus_filter: FloatParam::new("Chorus Filter", 3000.0, FloatRange::Skewed { min: 500.0, max: 8000.0, factor: 0.3 }).with_unit(" Hz"),
            
            unison: IntParam::new("Unison Voices", 1, IntRange::Linear { min: 1, max: 7 }),
            unison_detune: FloatParam::new("Unison Detune", 25.0, FloatRange::Linear { min: 0.0, max: 100.0 }).with_unit(" ct"),
            unison_spread: FloatParam::new("Unison Width", 0.8, FloatRange::Linear { min: 0.0, max: 1.0 }),
            voice_mode: EnumParam::new("Voice Mode", VoiceMode::Poly),
            glide: FloatParam::new("Glide", 0.0, FloatRange::Skewed { min: 0.0, max: 2.0, factor: 0.4 }).with_unit(" s"),
            noise: FloatParam::new("Noise", 0.0, FloatRange::Linear { min: 0.0, max: 1.0 }),

            sub_level: FloatParam::new("Sub Level", 0.0, FloatRange::Linear { min: 0.0, max: 1.0 }),
            sub_octave: IntParam::new("Sub Octave", 1, IntRange::Linear { min: 1, max: 2 }),
            sub_waveform: IntParam::new("Sub Wave", 0, IntRange::Linear { min: 0, max: 2 }),

            reverb_mix: FloatParam::new("Reverb Mix", 0.5, FloatRange::Linear { min: 0.0, max: 1.0 }),
            reverb_feedback: FloatParam::new("Reverb Tail", 0.7, FloatRange::Linear { min: 0.1, max: 0.85 }),
            reverb_damp: FloatParam::new("Reverb Dark", 0.6, FloatRange::Linear { min: 0.1, max: 0.9 }),
        }
    }
}

impl Default for RuneDsp {
    fn default() -> Self {
        Self {
            params: Arc::new(RuneParams::default()),
            synth_handle: ptr::null_mut(),
            sample_rate: 44100.0,
            vector: [0.0; VECTOR * 2],
            vector_pos: VECTOR,
        }
    }
}

impl Plugin for RuneDsp {
    const NAME: &'static str = "RuneDSP";
    const VENDOR: &'static str = "ValkyrieSentinel";
    const URL: &'static str = "https://github.com/ValkyrieSentinel/runedsp";
    const EMAIL: &'static str = "valkyriesentinel@gmail.com";
    const VERSION: &'static str = "0.1.0";

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        aux_input_ports: &[],
        aux_output_ports: &[],
        names: PortNames::const_default(),
    }];

    const MIDI_INPUT: MidiConfig = MidiConfig::Basic;
    const SAMPLE_ACCURATE_AUTOMATION: bool = true;
    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn initialize(
        &mut self,
        _audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        _context: &mut impl InitContext<Self>,
    ) -> bool {
        log_rust(&format!("1. Початок initialize, sample_rate = {}", buffer_config.sample_rate));
        self.sample_rate = buffer_config.sample_rate;
        
        unsafe {
            self.synth_handle = runedsp_init(self.sample_rate);
        }
        
        log_rust(&format!("2. runedsp_init повернув: {:?}", self.synth_handle));
        self.vector_pos = VECTOR;
        !self.synth_handle.is_null()
    }

    fn reset(&mut self) {
        // Drop the unread rest of the last vector (it belongs to audio before
        // the reset).
        self.vector_pos = VECTOR;
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let handle = self.synth_handle;
        if handle.is_null() {
            return ProcessStatus::KeepAlive;
        }

        let p = &self.params;

        unsafe {
            runedsp_set_cutoff(handle, p.cutoff.value());
            runedsp_set_resonance(handle, p.resonance.value());
            runedsp_set_filter_drive(handle, p.filter_drive.value());
            let filter_type_u8 = match p.filter_type.value() {
                FilterType::Svf => 0,
                FilterType::Ladder => 1,
            };
            runedsp_set_filter_type(handle, filter_type_u8);
            runedsp_set_ladder_resonance(handle, p.ladder_resonance.value());
            runedsp_set_ladder_drive(handle, p.ladder_drive.value());
            runedsp_set_shaper_drive(handle, p.shaper_drive.value());
            runedsp_set_shaper_asymmetry(handle, p.shaper_asym.value());
            runedsp_set_morph(handle, p.morph.value());
            runedsp_set_lfo_rate(handle, p.lfo_rate.value());
            runedsp_set_master_saturation(handle, p.master_saturation.value());
            runedsp_set_master_makeup_gain(handle, 0.85);
            
            runedsp_set_env_attack_time(handle, p.env_attack.value());
            runedsp_set_env_amount(handle, p.env_amount.value());
            runedsp_set_env_hold_time(handle, p.env_hold.value());
            runedsp_set_env_decay_time(handle, p.env_decay.value());
            runedsp_set_env_sustain_level(handle, p.env_sustain.value());
            runedsp_set_env_release_time(handle, p.env_release.value());
            
            let shape_u8 = match p.env_attack_shape.value() {
                CurveShape::Linear => 0,
                CurveShape::Exponential => 1,
                CurveShape::Logarithmic => 2,
                CurveShape::SCurve => 3,
            };
            runedsp_set_env_attack_shape(handle, shape_u8);
            runedsp_set_env_velocity_to_attack(handle, p.env_velocity_to_attack.value());
            runedsp_set_env_loop(handle, p.env_loop.value());

            runedsp_set_kick_punch_hz(handle, p.kick_punch_hz.value());
            runedsp_set_kick_punch_ms(handle, p.kick_punch_ms.value());
            runedsp_set_kick_body_hz(handle, p.kick_body_hz.value());
            runedsp_set_kick_body_ms(handle, p.kick_body_ms.value());
            runedsp_set_kick_click(handle, p.kick_click.value());
            
            runedsp_set_chorus_enabled(handle, p.chorus_enabled.value());
            runedsp_set_chorus_rate(handle, p.chorus_rate.value());
            runedsp_set_chorus_depth(handle, p.chorus_depth.value() / 1000.0);
            runedsp_set_chorus_feedback(handle, p.chorus_feedback.value());
            runedsp_set_chorus_mix(handle, p.chorus_mix.value());
            runedsp_set_chorus_filter_cutoff(handle, p.chorus_filter.value());
            
            runedsp_set_sub_level(handle, p.sub_level.value());
            runedsp_set_sub_octave(handle, p.sub_octave.value() as u8);
            runedsp_set_sub_waveform(handle, p.sub_waveform.value() as u8);

            runedsp_set_reverb_mix(handle, p.reverb_mix.value());
            runedsp_set_reverb_feedback(handle, p.reverb_feedback.value());
            runedsp_set_reverb_damp(handle, p.reverb_damp.value());

            runedsp_set_lfo_shape(handle, p.lfo_shape.value() as u8);
            runedsp_set_lfo_sync(handle, p.lfo_sync.value() as u8);
            runedsp_set_lfo_fade(handle, p.lfo_fade.value());
            runedsp_set_lfo_to_cutoff(handle, p.lfo_to_cutoff.value());
            runedsp_set_lfo_to_pitch(handle, p.lfo_to_pitch.value());
            runedsp_set_lfo_to_morph(handle, p.lfo_to_morph.value());
            runedsp_set_unison(handle, p.unison.value() as u8);
            runedsp_set_unison_detune(handle, p.unison_detune.value());
            runedsp_set_unison_spread(handle, p.unison_spread.value());
            runedsp_set_voice_mode(handle, p.voice_mode.value() as u8);
            runedsp_set_glide(handle, p.glide.value());
            runedsp_set_noise(handle, p.noise.value());
        }

        // The host's tempo and song position, for an LFO synced to the beat.
        let transport = context.transport();
        let tempo = transport.tempo.unwrap_or(120.0);
        let song_beat = if transport.playing { transport.pos_beats() } else { None };
        let beats_per_frame = tempo / 60.0 / self.sample_rate as f64;

        let num_frames = buffer.samples();
        let out_channels = buffer.as_slice();
        let mut next_event = context.next_event();

        for i in 0..num_frames {
            if self.vector_pos == VECTOR {
                // Notes are applied at the start of the 8-frame vector they
                // fall in (up to 7 samples late), not all at block start.
                while let Some(event) = next_event {
                    if event.timing() as usize > i {
                        break;
                    }
                    handle_note(handle, event);
                    next_event = context.next_event();
                }
                let beat = song_beat.map_or(-1.0, |b| b + i as f64 * beats_per_frame);
                unsafe {
                    runedsp_set_clock(handle, tempo, beat);
                    runedsp_process(handle, self.vector.as_mut_ptr(), VECTOR * 2);
                }
                self.vector_pos = 0;
            }

            // Smoothed per sample, so turning Master Gain doesn't zipper.
            let gain = util::db_to_gain(p.gain.smoothed.next());
            let l_sample = self.vector[self.vector_pos * 2] * gain;
            let r_sample = self.vector[self.vector_pos * 2 + 1] * gain;
            self.vector_pos += 1;

            if out_channels.len() >= 2 {
                out_channels[0][i] = l_sample;
                out_channels[1][i] = r_sample;
            } else if out_channels.len() == 1 {
                out_channels[0][i] = (l_sample + r_sample) * 0.5;
            }
        }

        // Anything left (timed past the end of the block) still takes effect.
        while let Some(event) = next_event {
            handle_note(handle, event);
            next_event = context.next_event();
        }

        ProcessStatus::KeepAlive
    }
}


fn handle_note(handle: *mut c_void, event: NoteEvent<()>) {
    match event {
        NoteEvent::NoteOn { note, velocity, .. } => {
            if velocity > 0.0 {
                unsafe { runedsp_note_on(handle, note, velocity); }
            } else {
                unsafe { runedsp_note_off(handle, note); }
            }
        }
        NoteEvent::NoteOff { note, .. } => {
            unsafe { runedsp_note_off(handle, note); }
        }
        _ => {}
    }
}

impl ClapPlugin for RuneDsp {
    const CLAP_ID: &'static str = "com.valkyriesentinel.runedsp";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Next-Gen Kernel-Guarded Synth Engine");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::Synthesizer,
        ClapFeature::Stereo,
        ClapFeature::Instrument,
    ];
}

impl Vst3Plugin for RuneDsp {
    const VST3_CLASS_ID: [u8; 16] = *b"RuneDSPEngine010";
   
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[
        Vst3SubCategory::Instrument,
    ];
}

nih_export_clap!(RuneDsp);
nih_export_vst3!(RuneDsp);