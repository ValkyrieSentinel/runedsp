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
    env: envelope.AdsrEnvelope,
    synth_lfo: lfo.Lfo,
    sub_osc: sub.SubOsc,
    kick_env: KickEnv,

    base_freq: f32,
    base_cutoff: f32,
    env_amount: f32,
    base_morph: f32,
    lfo_morph_amount: f32,

    // Smoothed values that follow the knobs (cutoff per sample, morph and
    // shaper drive per 8-sample vector).
    cutoff_now: f32,
    morph_now: f32,
    drive_target: f32,
    drive_now: f32,
    smooth_sample: f32,
    smooth_vector: f32,

    // Voice stealing: the old note fades out, then the new one starts.
    steal_pending: bool,
    steal_gain: f32,
    steal_step: f32,
    steal_freq: f32,
    steal_velocity: f32,
    steal_note_off: bool,

    pub fn initInto(self: *Voice, sample_rate: f32) void {
        self.osc.initInto(55.0, sample_rate);
        self.flt = filter.SvfFilter.init(sample_rate);
        self.ladder_flt = ladder.LadderFilter.init(sample_rate);
        self.filter_type = .svf;
        self.dst = shaper.AsymmetricShaper.init();
        self.env = envelope.AdsrEnvelope.init(sample_rate);
        self.synth_lfo = lfo.Lfo.init(sample_rate);
        self.sub_osc = sub.SubOsc.init();
        self.kick_env = KickEnv.init(sample_rate);

        self.base_freq = 55.0;
        self.base_cutoff = 120.0;
        self.env_amount = 0.0;
        self.base_morph = 0.0;
        self.lfo_morph_amount = 0.5;

        self.cutoff_now = self.base_cutoff;
        self.morph_now = 0.0;
        self.drive_target = self.dst.drive;
        self.drive_now = self.dst.drive;
        self.smooth_sample = 1.0 - @exp(-1.0 / (SMOOTH_SECONDS * sample_rate));
        self.smooth_vector = 1.0 - @exp(-@as(f32, VECTOR_SIZE) / (SMOOTH_SECONDS * sample_rate));

        self.steal_pending = false;
        self.steal_gain = 1.0;
        self.steal_step = 1.0 / (STEAL_FADE_SECONDS * sample_rate);
        self.steal_freq = 0.0;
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
    }

    pub fn setFrequency(self: *Voice, freq: f32) void {
        if (!std.math.isFinite(freq)) return;
        self.base_freq = freq;
        self.osc.setFrequency(freq);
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
            .ladder => self.ladder_flt.reset(),
        }
        self.filter_type = filter_type;
    }
    pub fn setLadderResonance(self: *Voice, res: f32) void {
        self.ladder_flt.setResonance(res);
    }
    pub fn setLadderDrive(self: *Voice, drive: f32) void {
        self.ladder_flt.setDrive(drive);
    }
    pub fn setShaperDrive(self: *Voice, drive: f32) void {
        if (!std.math.isFinite(drive)) return;
        self.drive_target = std.math.clamp(drive, 1.0, 20.0);
        if (self.isIdle()) {
            self.drive_now = self.drive_target;
            self.dst.setDrive(self.drive_now);
        }
    }
    pub fn setShaperAsymmetry(self: *Voice, asym: f32) void {
        self.dst.setAsymmetry(asym);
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
            self.snapSmoothing();
        }
        if (self.kick_env.isEnabled()) {
            self.osc.phase = @splat(0.0);
            self.kick_env.trigger();
        }
        self.env.triggerOn(velocity);
    }

    /// Starts a new note on this voice. A voice that is still sounding fades
    /// out over a few milliseconds first, so a 9th note or a fast run never
    /// cuts the old note off mid-wave.
    pub fn startNote(self: *Voice, freq: f32, velocity: f32) void {
        if (self.isIdle()) {
            self.setFrequency(freq);
            self.noteOn(velocity);
            return;
        }
        self.steal_pending = true;
        self.steal_freq = freq;
        self.steal_velocity = velocity;
        self.steal_note_off = false;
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
        self.env.reset();
        self.setFrequency(self.steal_freq);
        self.noteOn(self.steal_velocity);
        if (self.steal_note_off) self.env.triggerOff();
        self.steal_note_off = false;
    }

    pub fn processBlock(self: *Voice, out_buffer: []f32) void {
        // Glide morph and shaper drive towards the knobs, once per vector.
        self.morph_now += (self.base_morph - self.morph_now) * self.smooth_vector;
        self.osc.setMorphPosition(self.morph_now);
        self.drive_now += (self.drive_target - self.drive_now) * self.smooth_vector;
        self.dst.setDrive(self.drive_now);

        var clicks: [VECTOR_SIZE]f32 = [_]f32{0.0} ** VECTOR_SIZE;
        if (self.kick_env.isEnabled()) {
            const k = self.kick_env.stepVector(self.base_freq);
            self.osc.setFrequency(k.freq);
            clicks = k.clicks;
        } else {
            self.osc.setFrequency(self.base_freq);
        }

        var osc_out_arr: [VECTOR_SIZE]f32 = undefined;
        self.osc.process_block(&osc_out_arr);
        const raw_vector = @as(FloatVec, osc_out_arr);

        var lfo_vec: [VECTOR_SIZE]f32 = undefined;
        var env_vec: [VECTOR_SIZE]f32 = undefined;

        inline for (0..VECTOR_SIZE) |i| {
            lfo_vec[i] = self.synth_lfo.process();
            env_vec[i] = self.env.process();
        }

        var filtered_arr: [VECTOR_SIZE]f32 = undefined;
        inline for (0..VECTOR_SIZE) |i| {
            self.cutoff_now += (self.base_cutoff - self.cutoff_now) * self.smooth_sample;
            const modulated_cutoff = std.math.clamp(self.cutoff_now + (env_vec[i] * self.env_amount), 20.0, 20000.0);

            const sub_sample = self.sub_osc.process(self.osc.phase_step[i]);
            const mixed_sample = raw_vector[i] + sub_sample + clicks[i];

            switch (self.filter_type) {
                .svf => {
                    self.flt.setCutoff(modulated_cutoff);
                    const single_sample: FloatVec = @splat(mixed_sample);
                    const filtered_sample = self.flt.process_vector(single_sample);
                    filtered_arr[i] = filtered_sample[0];
                },
                .ladder => {
                    self.ladder_flt.setCutoff(modulated_cutoff);
                    filtered_arr[i] = self.ladder_flt.process(mixed_sample);
                },
            }
        }
        const filtered_vector = @as(FloatVec, filtered_arr);

        const shaped_vector = self.dst.process_vector(filtered_vector);
        const env_vector = @as(FloatVec, env_vec);
        const final_vector = shaped_vector * env_vector;

        inline for (0..VECTOR_SIZE) |i| {
            out_buffer[i] = final_vector[i];
        }

        if (self.steal_pending) {
            for (0..VECTOR_SIZE) |i| {
                self.steal_gain = @max(self.steal_gain - self.steal_step, 0.0);
                out_buffer[i] *= self.steal_gain;
            }
            if (self.steal_gain <= 0.0) self.finishSteal();
        }
    }

    pub fn isIdle(self: *Voice) bool {
        return self.env.state == .idle and !self.steal_pending;
    }
};

test "knob changes glide on a sounding voice and jump on a silent one" {
    const v = try std.testing.allocator.create(Voice);
    defer std.testing.allocator.destroy(v);
    v.initInto(48000.0);
    var buf: [VECTOR_SIZE]f32 = undefined;

    // silent voice: takes the value at once
    v.setCutoff(800.0);
    v.setMorph(4.0);
    try std.testing.expectEqual(@as(f32, 800.0), v.cutoff_now);
    try std.testing.expectEqual(@as(f32, 4.0), v.morph_now);

    v.setFrequency(110.0);
    v.noteOn(1.0);
    for (0..10) |_| v.processBlock(&buf);
    v.setCutoff(8000.0);
    v.setMorph(12.0);
    v.processBlock(&buf);
    // one vector later: moved, but only a little
    try std.testing.expect(v.cutoff_now > 800.0 and v.cutoff_now < 2000.0);
    try std.testing.expect(v.morph_now > 4.0 and v.morph_now < 6.0);
    for (0..1200) |_| v.processBlock(&buf); // 200 ms
    try std.testing.expect(@abs(v.cutoff_now - 8000.0) < 10.0);
    try std.testing.expect(@abs(v.morph_now - 12.0) < 0.01);
}
