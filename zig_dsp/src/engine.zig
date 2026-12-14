const std = @import("std");
const wavetable = @import("wavetable.zig");
const filter = @import("filter.zig");
const ladder = @import("ladder.zig");
const shaper = @import("shaper.zig");
const envelope = @import("envelope.zig");
const lfo = @import("lfo.zig");
const sub = @import("sub.zig");

pub const VECTOR_SIZE = wavetable.VECTOR_SIZE;
pub const FloatVec = wavetable.FloatVec;

/// Knob changes glide over about this long instead of jumping (zipper noise).
const SMOOTH_SECONDS: f32 = 0.015;
/// A stolen voice fades out over this long before it starts the new note.
const STEAL_FADE_SECONDS: f32 = 0.003;
/// The voice's level follows the envelope through two one-pole smoothers of
/// this time constant: every start, stop or jump of the level is rounded off
/// over about a millisecond (de-click), and an envelope of a few ms or
/// longer passes as it is.
const DECLICK_SECONDS: f32 = 0.0003;
/// Below this the smoothed level counts as silent.
const DECLICK_SILENT: f32 = 1.0e-5;
/// White noise at full level is far louder than a wave; this brings the
/// Noise knob's top to about a wave's level.
const NOISE_GAIN: f32 = 0.5;

pub const FilterType = enum {
    svf,
    ladder,
};

/// Two-stage pitch sweep (punch + body) plus a short transient click/noise
/// burst for punchy distorted kicks.
pub const KickEnv = struct {
    sample_rate: f32,
    punch_level: f32 = 0.0,
    body_level: f32 = 0.0,
    click_level: f32 = 0.0,

    punch_hz: f32 = 0.0,
    punch_ms: f32 = 12.0,
    body_hz: f32 = 0.0,
    body_ms: f32 = 85.0,
    click_amount: f32 = 0.0,
    click_ms: f32 = 6.0,

    punch_decay: f32 = 0.0,
    body_decay: f32 = 0.0,
    click_decay: f32 = 0.0,
    rng: u32 = 0x9E37_79B9,

    pub fn init(sample_rate: f32) KickEnv {
        var self = KickEnv{ .sample_rate = sample_rate };
        self.recalc();
        return self;
    }

    pub fn recalc(self: *KickEnv) void {
        const p_samples = @max(1.0, (self.punch_ms * 0.001) * self.sample_rate);
        const b_samples = @max(1.0, (self.body_ms * 0.001) * self.sample_rate);
        const c_samples = @max(1.0, (self.click_ms * 0.001) * self.sample_rate);

        self.punch_decay = @exp(-1.0 / p_samples);
        self.body_decay = @exp(-1.0 / b_samples);
        self.click_decay = @exp(-1.0 / c_samples);
    }

    pub fn trigger(self: *KickEnv) void {
        self.punch_level = 1.0;
        self.body_level = 1.0;
        self.click_level = 1.0;
    }

    pub fn isEnabled(self: *const KickEnv) bool {
        return self.punch_hz > 0.0 or self.body_hz > 0.0 or self.click_amount > 0.0;
    }

    /// Advances one vector: the pitch for it, and the click's noise for each
    /// of its samples (kept per sample, so the burst stays bright and as loud
    /// as `click_amount` says, instead of averaged into one dull value).
    pub fn stepVector(self: *KickEnv, base_freq: f32) struct { freq: f32, clicks: [VECTOR_SIZE]f32 } {
        const freq = base_freq +
            self.punch_hz * self.punch_level +
            self.body_hz * self.body_level;

        var clicks: [VECTOR_SIZE]f32 = undefined;
        inline for (0..VECTOR_SIZE) |i| {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 17;
            self.rng ^= self.rng << 5;
            const noise = (@as(f32, @floatFromInt(self.rng >> 8)) / 8388608.0) - 1.0;
            clicks[i] = noise * self.click_level * self.click_amount;

            self.punch_level *= self.punch_decay;
            self.body_level *= self.body_decay;
            self.click_level *= self.click_decay;
        }

        return .{
            .freq = std.math.clamp(freq, 20.0, 18_000.0),
            .clicks = clicks,
        };
    }
};

pub const Voice = struct {
    osc: wavetable.WavetableOsc,
    flt: filter.SvfFilter,
    ladder_flt: ladder.LadderFilter,
    filter_type: FilterType,
    dst: shaper.AsymmetricShaper,
    // The right side's own filter and shaper state, used once unison makes
    // the voice stereo. (The SVF keeps both sides in lanes of one vector.)
    ladder_r: ladder.LadderFilter,
    dst_r: shaper.AsymmetricShaper,
    env: envelope.AdsrEnvelope,
    synth_lfo: lfo.Lfo,
    sub_osc: sub.SubOsc,
    kick_env: KickEnv,

    base_freq: f32,
    base_cutoff: f32,
    env_amount: f32,
    base_morph: f32,

    // Where the LFO goes: octaves of cutoff, semitones of pitch, steps of
    // the wavetable. It fades in over `lfo_fade` seconds from each note.
    lfo_to_cutoff: f32,
    lfo_to_pitch: f32,
    lfo_to_morph: f32,
    lfo_fade_step: f32,
    lfo_fade_level: f32,

    // Glide: the pitch moves in a straight line in octaves, from where it is
    // to the new note, in `glide_time` seconds.
    glide_time: f32,
    log_now: f32,
    log_target: f32,
    glide_step: f32,

    noise_level: f32,
    noise_rng: u32,
    sample_rate: f32,

    // Smoothed values that follow the knobs (cutoff per sample, morph and
    // shaper drive per 8-sample vector).
    cutoff_now: f32,
    morph_now: f32,
    drive_target: f32,
    drive_now: f32,
    smooth_sample: f32,
    smooth_vector: f32,

    // De-click: the level actually applied, following the envelope through
    // two one-pole smoothers (two, so the slope is smooth too, not only the
    // level).
    gain_a: f32,
    gain_b: f32,
    declick_coef: f32,

    // Voice stealing: the old note fades out, then the new one starts.
    steal_pending: bool,
    steal_gain: f32,
    steal_step: f32,
    steal_freq: f32,
    steal_from: f32,
    steal_velocity: f32,
    steal_note_off: bool,

    pub fn initInto(self: *Voice, sample_rate: f32) void {
        self.osc.initInto(55.0, sample_rate);
        self.flt = filter.SvfFilter.init(sample_rate);
        self.ladder_flt = ladder.LadderFilter.init(sample_rate);
        self.filter_type = .svf;
        self.dst = shaper.AsymmetricShaper.init();
        self.ladder_r = self.ladder_flt;
        self.dst_r = self.dst;
        self.env = envelope.AdsrEnvelope.init(sample_rate);
        self.synth_lfo = lfo.Lfo.init(sample_rate);
        self.sub_osc = sub.SubOsc.init();
        self.kick_env = KickEnv.init(sample_rate);

        self.base_freq = 55.0;
        self.base_cutoff = 120.0;
        self.env_amount = 0.0;
        self.base_morph = 0.0;

        self.lfo_to_cutoff = 0.0;
        self.lfo_to_pitch = 0.0;
        self.lfo_to_morph = 0.0;
        self.lfo_fade_step = 1.0;
        self.lfo_fade_level = 1.0;

        self.glide_time = 0.0;
        self.log_now = std.math.log2(@as(f32, 55.0));
        self.log_target = self.log_now;
        self.glide_step = 0.0;

        self.noise_level = 0.0;
        self.noise_rng = 0x1234_5679;
        self.sample_rate = sample_rate;

        self.cutoff_now = self.base_cutoff;
        self.morph_now = 0.0;
        self.drive_target = self.dst.drive;
        self.drive_now = self.dst.drive;
        self.smooth_sample = 1.0 - @exp(-1.0 / (SMOOTH_SECONDS * sample_rate));
        self.smooth_vector = 1.0 - @exp(-@as(f32, VECTOR_SIZE) / (SMOOTH_SECONDS * sample_rate));

        self.gain_a = 0.0;
        self.gain_b = 0.0;
        self.declick_coef = 1.0 - @exp(-1.0 / (DECLICK_SECONDS * sample_rate));

        self.steal_pending = false;
        self.steal_gain = 1.0;
        self.steal_step = 1.0 / (STEAL_FADE_SECONDS * sample_rate);
        self.steal_freq = 0.0;
        self.steal_from = 0.0;
        self.steal_velocity = 0.0;
        self.steal_note_off = false;
    }

    /// A silent voice takes new knob values at once; a sounding one glides.
    fn snapSmoothing(self: *Voice) void {
        self.cutoff_now = self.base_cutoff;
        self.morph_now = self.base_morph;
        self.osc.setMorphPosition(self.morph_now);
        self.drive_now = self.drive_target;
        self.dst.setDrive(self.drive_now);
        self.dst_r.setDrive(self.drive_now);
    }

    /// Jumps to a pitch (and ends any glide).
    pub fn setFrequency(self: *Voice, freq: f32) void {
        if (!std.math.isFinite(freq) or freq <= 0.0) return;
        self.base_freq = freq;
        self.log_now = std.math.log2(freq);
        self.log_target = self.log_now;
        self.osc.setFrequency(freq);
    }

    /// Moves to a pitch over the glide time, or at once when glide is off.
    pub fn glideTo(self: *Voice, freq: f32) void {
        if (!std.math.isFinite(freq) or freq <= 0.0) return;
        if (self.glide_time <= 0.0) return self.setFrequency(freq);
        self.log_target = std.math.log2(freq);
        const vectors = @max(1.0, self.glide_time * self.sample_rate / @as(f32, VECTOR_SIZE));
        self.glide_step = @abs(self.log_target - self.log_now) / vectors;
    }

    pub fn setGlide(self: *Voice, seconds: f32) void {
        if (!std.math.isFinite(seconds)) return;
        self.glide_time = std.math.clamp(seconds, 0.0, 5.0);
    }

    pub fn setUnison(self: *Voice, count: usize) void {
        if (count > 1 and !self.osc.isStereo()) {
            // Going stereo: the right side starts from the left side's state.
            self.ladder_r = self.ladder_flt;
            self.dst_r = self.dst;
        }
        self.osc.setUnison(count);
    }
    pub fn setUnisonDetune(self: *Voice, cents: f32) void {
        self.osc.setDetune(cents);
    }
    pub fn setUnisonSpread(self: *Voice, spread: f32) void {
        self.osc.setSpread(spread);
    }

    pub fn setLfoToCutoff(self: *Voice, octaves: f32) void {
        if (!std.math.isFinite(octaves)) return;
        self.lfo_to_cutoff = std.math.clamp(octaves, -6.0, 6.0);
    }
    pub fn setLfoToPitch(self: *Voice, semitones: f32) void {
        if (!std.math.isFinite(semitones)) return;
        self.lfo_to_pitch = std.math.clamp(semitones, -24.0, 24.0);
    }
    pub fn setLfoToMorph(self: *Voice, steps: f32) void {
        if (!std.math.isFinite(steps)) return;
        self.lfo_to_morph = std.math.clamp(steps, -15.0, 15.0);
    }
    pub fn setLfoFade(self: *Voice, seconds: f32) void {
        if (!std.math.isFinite(seconds)) return;
        const s = std.math.clamp(seconds, 0.0, 10.0);
        self.lfo_fade_step = if (s <= 0.0) 1.0 else @as(f32, VECTOR_SIZE) / (s * self.sample_rate);
    }
    pub fn setNoise(self: *Voice, level: f32) void {
        if (!std.math.isFinite(level)) return;
        self.noise_level = std.math.clamp(level, 0.0, 1.0) * NOISE_GAIN;
    }
    pub fn setMorph(self: *Voice, pos: f32) void {
        self.base_morph = std.math.clamp(pos, 0.0, 15.0);
        if (self.isIdle()) {
            self.morph_now = self.base_morph;
            self.osc.setMorphPosition(self.morph_now);
        }
    }
    pub fn setCutoff(self: *Voice, cutoff: f32) void {
        if (!std.math.isFinite(cutoff)) return;
        self.base_cutoff = cutoff;
        if (self.isIdle()) self.cutoff_now = cutoff;
    }
    pub fn setResonance(self: *Voice, res: f32) void {
        self.flt.setResonance(res);
    }
    pub fn setFilterDrive(self: *Voice, drive: f32) void {
        self.flt.setDrive(drive);
    }
    pub fn setFilterMode(self: *Voice, mode: filter.FilterMode) void {
        self.flt.setMode(mode);
    }
    pub fn setFilterType(self: *Voice, filter_type: FilterType) void {
        if (filter_type == self.filter_type) return;
        // The filter we switch to has stale state from whenever it last ran.
        // Start it clean so the switch doesn't burst out an old resonance.
        switch (filter_type) {
            .svf => {
                self.flt.ic1eq = @splat(0.0);
                self.flt.ic2eq = @splat(0.0);
            },
            .ladder => {
                self.ladder_flt.reset();
                self.ladder_r.reset();
            },
        }
        self.filter_type = filter_type;
    }
    pub fn setLadderResonance(self: *Voice, res: f32) void {
        self.ladder_flt.setResonance(res);
        self.ladder_r.setResonance(res);
    }
    pub fn setLadderDrive(self: *Voice, drive: f32) void {
        self.ladder_flt.setDrive(drive);
        self.ladder_r.setDrive(drive);
    }
    pub fn setShaperDrive(self: *Voice, drive: f32) void {
        if (!std.math.isFinite(drive)) return;
        self.drive_target = std.math.clamp(drive, 1.0, 20.0);
        if (self.isIdle()) {
            self.drive_now = self.drive_target;
            self.dst.setDrive(self.drive_now);
            self.dst_r.setDrive(self.drive_now);
        }
    }
    pub fn setShaperAsymmetry(self: *Voice, asym: f32) void {
        self.dst.setAsymmetry(asym);
        self.dst_r.setAsymmetry(asym);
    }
    pub fn setLfoRate(self: *Voice, freq: f32) void {
        self.synth_lfo.setFrequency(freq);
    }
    pub fn setLfoShape(self: *Voice, shape: lfo.LfoShape) void {
        self.synth_lfo.setShape(shape);
    }
    pub fn setEnvAmount(self: *Voice, amount: f32) void {
        self.env_amount = amount;
    }

    pub fn setKickPunchHz(self: *Voice, hz: f32) void {
        if (!std.math.isFinite(hz)) return;
        self.kick_env.punch_hz = std.math.clamp(hz, 0.0, 2000.0);
    }
    pub fn setKickPunchMs(self: *Voice, ms: f32) void {
        if (!std.math.isFinite(ms)) return;
        self.kick_env.punch_ms = std.math.clamp(ms, 1.0, 80.0);
        self.kick_env.recalc();
    }
    pub fn setKickBodyHz(self: *Voice, hz: f32) void {
        if (!std.math.isFinite(hz)) return;
        self.kick_env.body_hz = std.math.clamp(hz, 0.0, 500.0);
    }
    pub fn setKickBodyMs(self: *Voice, ms: f32) void {
        if (!std.math.isFinite(ms)) return;
        self.kick_env.body_ms = std.math.clamp(ms, 5.0, 400.0);
        self.kick_env.recalc();
    }
    pub fn setKickClick(self: *Voice, amount: f32) void {
        if (!std.math.isFinite(amount)) return;
        self.kick_env.click_amount = std.math.clamp(amount, 0.0, 1.0);
    }

    pub fn setChorusRate(self: *Voice, rate: f32) void {
        self.osc.setChorusRate(rate);
    }
    pub fn setChorusDepth(self: *Voice, depth: f32) void {
        self.osc.setChorusDepth(depth);
    }
    pub fn setChorusFeedback(self: *Voice, feedback: f32) void {
        self.osc.setChorusFeedback(feedback);
    }
    pub fn setChorusMix(self: *Voice, mix: f32) void {
        self.osc.setChorusMix(mix);
    }
    pub fn setChorusFilterCutoff(self: *Voice, cutoff: f32) void {
        self.osc.setChorusFilterCutoff(cutoff);
    }
    pub fn setChorusEnabled(self: *Voice, enabled: bool) void {
        self.osc.enableChorus(enabled);
    }

    pub fn noteOn(self: *Voice, velocity: f32) void {
        if (self.steal_pending) {
            // Same note again while the stolen voice is still fading.
            self.steal_velocity = velocity;
            self.steal_note_off = false;
            return;
        }
        // Restart the LFO and the sub oscillator only from silence: resetting
        // the sub's phase on a sounding voice was a jump in the waveform.
        if (self.env.isIdle()) {
            self.synth_lfo.reset();
            self.sub_osc.reset();
            self.osc.scatterPhases();
            self.snapSmoothing();
        }
        // The LFO fades in again from each new attack.
        self.lfo_fade_level = @min(1.0, self.lfo_fade_step);
        if (self.kick_env.isEnabled()) {
            self.osc.restartPhases();
            self.kick_env.trigger();
        }
        self.env.triggerOn(velocity);
    }

    /// Starts a new note on this voice. A voice that is still sounding fades
    /// out over a few milliseconds first, so a 9th note or a fast run never
    /// cuts the old note off mid-wave.
    /// `from` is where the pitch starts when glide is on (the note played
    /// before); with glide off, or `from` equal to `freq`, it starts in tune.
    pub fn startNote(self: *Voice, from: f32, freq: f32, velocity: f32) void {
        if (self.isIdle()) {
            self.setFrequency(from);
            self.glideTo(freq);
            self.noteOn(velocity);
            return;
        }
        self.steal_pending = true;
        self.steal_from = from;
        self.steal_freq = freq;
        self.steal_velocity = velocity;
        self.steal_note_off = false;
    }

    /// A new note on a sounding voice without a new attack (legato): only the
    /// pitch moves, gliding when glide is on.
    pub fn legatoTo(self: *Voice, freq: f32) void {
        if (self.steal_pending) {
            self.steal_freq = freq;
            return;
        }
        self.glideTo(freq);
    }

    /// A new note on a sounding voice with a new attack from where the
    /// envelope is now (mono mode).
    pub fn retrigger(self: *Voice, freq: f32, velocity: f32, glide: bool) void {
        if (self.steal_pending) {
            self.steal_freq = freq;
            self.steal_velocity = velocity;
            self.steal_note_off = false;
            return;
        }
        if (glide) self.glideTo(freq) else self.setFrequency(freq);
        self.noteOn(velocity);
    }

    pub fn noteOff(self: *Voice) void {
        if (self.steal_pending) {
            self.steal_note_off = true;
            return;
        }
        self.env.triggerOff();
    }

    fn finishSteal(self: *Voice) void {
        self.steal_pending = false;
        self.steal_gain = 1.0;
        // The output is already silent here, so a hard reset is inaudible.
        // The de-click level starts from silence with the new note too
        // (left where the old note was, it would jump back in at once).
        self.env.reset();
        self.gain_a = 0.0;
        self.gain_b = 0.0;
        self.setFrequency(self.steal_from);
        self.glideTo(self.steal_freq);
        self.noteOn(self.steal_velocity);
        if (self.steal_note_off) self.env.triggerOff();
        self.steal_note_off = false;
    }

    fn nextNoise(self: *Voice) f32 {
        self.noise_rng ^= self.noise_rng << 13;
        self.noise_rng ^= self.noise_rng >> 17;
        self.noise_rng ^= self.noise_rng << 5;
        return (@as(f32, @floatFromInt(self.noise_rng >> 8)) / 8388608.0) - 1.0;
    }

    /// One vector of this voice. A voice with one unison copy is mono and
    /// writes the same samples to both sides.
    pub fn processBlock(self: *Voice, out_l: []f32, out_r: []f32) void {
        // Glide, once per vector, in a straight line in octaves.
        if (self.log_now != self.log_target) {
            if (@abs(self.log_target - self.log_now) <= self.glide_step) {
                self.log_now = self.log_target;
            } else if (self.log_target > self.log_now) {
                self.log_now += self.glide_step;
            } else {
                self.log_now -= self.glide_step;
            }
            self.base_freq = std.math.exp2(self.log_now);
        }

        // The LFO at control rate, faded in from the note's start.
        const lfo_val = self.synth_lfo.value() * self.lfo_fade_level;
        self.synth_lfo.advance(@as(f32, VECTOR_SIZE));
        self.lfo_fade_level = @min(1.0, self.lfo_fade_level + self.lfo_fade_step);
        const pitch_mult = if (self.lfo_to_pitch != 0.0) std.math.exp2(lfo_val * self.lfo_to_pitch / 12.0) else 1.0;
        const cutoff_mult = if (self.lfo_to_cutoff != 0.0) std.math.exp2(lfo_val * self.lfo_to_cutoff) else 1.0;

        // Glide morph and shaper drive towards the knobs, once per vector.
        self.morph_now += (self.base_morph - self.morph_now) * self.smooth_vector;
        self.osc.setMorphPosition(std.math.clamp(self.morph_now + lfo_val * self.lfo_to_morph, 0.0, 15.0));
        self.drive_now += (self.drive_target - self.drive_now) * self.smooth_vector;
        self.dst.setDrive(self.drive_now);
        self.dst_r.setDrive(self.drive_now);

        const freq = self.base_freq * pitch_mult;
        var clicks: [VECTOR_SIZE]f32 = [_]f32{0.0} ** VECTOR_SIZE;
        if (self.kick_env.isEnabled()) {
            const k = self.kick_env.stepVector(freq);
            self.osc.setFrequency(k.freq);
            clicks = k.clicks;
        } else {
            self.osc.setFrequency(std.math.clamp(freq, 1.0, 20_000.0));
        }

        var osc_l: [VECTOR_SIZE]f32 = undefined;
        var osc_r: [VECTOR_SIZE]f32 = undefined;
        self.osc.process_block_stereo(&osc_l, &osc_r);
        const stereo = self.osc.isStereo();

        var env_vec: [VECTOR_SIZE]f32 = undefined;
        inline for (0..VECTOR_SIZE) |i| {
            env_vec[i] = self.env.process();
        }

        var filt_l: [VECTOR_SIZE]f32 = undefined;
        var filt_r: [VECTOR_SIZE]f32 = undefined;
        inline for (0..VECTOR_SIZE) |i| {
            self.cutoff_now += (self.base_cutoff - self.cutoff_now) * self.smooth_sample;
            const modulated_cutoff = std.math.clamp((self.cutoff_now + (env_vec[i] * self.env_amount)) * cutoff_mult, 20.0, 20000.0);

            const sub_sample = self.sub_osc.process(self.osc.phase_step[i]);
            const noise = if (self.noise_level > 0.0) self.nextNoise() * self.noise_level else 0.0;
            const common = sub_sample + clicks[i] + noise;
            const in_l = osc_l[i] + common;
            const in_r = osc_r[i] + common;

            switch (self.filter_type) {
                .svf => {
                    self.flt.setCutoff(modulated_cutoff);
                    // lane 0 is the left side, lane 1 the right; in mono
                    // every lane carries the same sample, as before.
                    var v: FloatVec = @splat(in_l);
                    if (stereo) v[1] = in_r;
                    const y = self.flt.process_vector(v);
                    filt_l[i] = y[0];
                    filt_r[i] = if (stereo) y[1] else y[0];
                },
                .ladder => {
                    self.ladder_flt.setCutoff(modulated_cutoff);
                    filt_l[i] = self.ladder_flt.process(in_l);
                    if (stereo) {
                        self.ladder_r.setCutoff(modulated_cutoff);
                        filt_r[i] = self.ladder_r.process(in_r);
                    } else {
                        filt_r[i] = filt_l[i];
                    }
                },
            }
        }

        // The level applied to the sound: the envelope, rounded off so a
        // snappy attack or release, a zero-length stage or a jump never
        // turns into a step in the wave.
        var gain_vec: [VECTOR_SIZE]f32 = undefined;
        inline for (0..VECTOR_SIZE) |i| {
            self.gain_a += (env_vec[i] - self.gain_a) * self.declick_coef;
            self.gain_b += (self.gain_a - self.gain_b) * self.declick_coef;
            gain_vec[i] = self.gain_b;
        }
        if (self.env.state == .idle and self.gain_b < DECLICK_SILENT) {
            self.gain_a = 0.0;
            self.gain_b = 0.0;
        }

        const env_vector = @as(FloatVec, gain_vec);
        const shaped_l = self.dst.process_vector(@as(FloatVec, filt_l)) * env_vector;
        const shaped_r = if (stereo) self.dst_r.process_vector(@as(FloatVec, filt_r)) * env_vector else shaped_l;

        inline for (0..VECTOR_SIZE) |i| {
            out_l[i] = shaped_l[i];
            out_r[i] = shaped_r[i];
        }

        if (self.steal_pending) {
            for (0..VECTOR_SIZE) |i| {
                self.steal_gain = @max(self.steal_gain - self.steal_step, 0.0);
                out_l[i] *= self.steal_gain;
                out_r[i] *= self.steal_gain;
            }
            if (self.steal_gain <= 0.0) self.finishSteal();
        }
    }

    /// Silent: the envelope has ended and the de-click level has died away.
    pub fn isIdle(self: *Voice) bool {
        return self.env.state == .idle and !self.steal_pending and self.gain_b == 0.0;
    }
};

test "knob changes glide on a sounding voice and jump on a silent one" {
    const v = try std.testing.allocator.create(Voice);
    defer std.testing.allocator.destroy(v);
    v.initInto(48000.0);
    var buf: [VECTOR_SIZE]f32 = undefined;
    var buf_r: [VECTOR_SIZE]f32 = undefined;

    // silent voice: takes the value at once
    v.setCutoff(800.0);
    v.setMorph(4.0);
    try std.testing.expectEqual(@as(f32, 800.0), v.cutoff_now);
    try std.testing.expectEqual(@as(f32, 4.0), v.morph_now);

    v.setFrequency(110.0);
    v.noteOn(1.0);
    for (0..10) |_| v.processBlock(&buf, &buf_r);
    v.setCutoff(8000.0);
    v.setMorph(12.0);
    v.processBlock(&buf, &buf_r);
    // one vector later: moved, but only a little
    try std.testing.expect(v.cutoff_now > 800.0 and v.cutoff_now < 2000.0);
    try std.testing.expect(v.morph_now > 4.0 and v.morph_now < 6.0);
    for (0..1200) |_| v.processBlock(&buf, &buf_r); // 200 ms
    try std.testing.expect(@abs(v.cutoff_now - 8000.0) < 10.0);
    try std.testing.expect(@abs(v.morph_now - 12.0) < 0.01);
}

/// Biggest change from one sample to the next, and the biggest change seen
/// while the note just sounds (the wave's own steepest slope).
fn stepsOf(v: *Voice, vectors: usize, note_on_at: usize, note_off_at: usize) [2]f32 {
    var l: [VECTOR_SIZE]f32 = undefined;
    var r: [VECTOR_SIZE]f32 = undefined;
    var prev: f32 = 0.0;
    var edge: f32 = 0.0;
    var steady: f32 = 0.0;
    for (0..vectors) |b| {
        if (b == note_on_at) v.noteOn(0.1);
        if (b == note_off_at) v.noteOff();
        v.processBlock(&l, &r);
        for (l) |x| {
            const d = @abs(x - prev);
            prev = x;
            const near_edge = (b >= note_on_at and b < note_on_at + 12) or b >= note_off_at;
            if (near_edge) edge = @max(edge, d) else if (b > note_on_at) steady = @max(steady, d);
        }
    }
    return .{ edge, steady };
}

test "no step in the wave where a note starts or stops" {
    const v = try std.testing.allocator.create(Voice);
    defer std.testing.allocator.destroy(v);
    v.initInto(48000.0);
    v.osc.enableChorus(false);
    v.setMorph(15.0);
    v.setCutoff(300.0); // a low, smooth wave: any jump stands out
    v.sub_osc.waveform = 2;
    // Snappy: 1 ms attack and release, and the release made shorter still by
    // a soft note (velocity 0.1 with velocity-to-release at -1: zero length).
    v.env.setAttack(0.001);
    v.env.setDecay(0.001);
    v.env.setSustain(1.0);
    v.env.setRelease(0.001);
    v.env.setVelocityToAttack(-1.0);
    v.env.setVelocityToRelease(-1.0);
    v.setFrequency(55.0);
    // Run the oscillators for a while first, so the note starts mid-wave.
    v.osc.phase = @splat(0.3);
    v.sub_osc.phase = 0.6;
    const s = stepsOf(v, 600, 100, 400);
    // No sample moves further at the note's edges than the wave itself does
    // while it plays (before, the start and the stop were near-instant
    // steps, several times the wave's own steepest slope).
    try std.testing.expect(s[0] < 1.2 * s[1]);
    try std.testing.expect(v.isIdle());
}
