const std = @import("std");

pub const VECTOR_SIZE = 8;
pub const FloatVec = @Vector(VECTOR_SIZE, f32);
pub const IntVec = @Vector(VECTOR_SIZE, i32);

pub const TABLE_SIZE = 2048;
pub const TABLE_MASK = TABLE_SIZE - 1;
pub const NUM_TABLES = 16;
pub const MIP_LEVELS = 10;

pub const CHORUS_DELAY_SIZE = 2048;
/// Most detuned copies of the wave one voice plays at once.
pub const MAX_UNISON = 7;

// Each table holds the harmonics that stay under Nyquist for the highest
// note it plays. The last two (up to C9 and C10) are for notes above C8,
// which glide, a pitch LFO, a kick's sweep or unison detune reach: before
// them a note above C8 read the C8 table with 5 harmonics, and the top ones
// folded back down (a 8.4 kHz note whistled at 6.1 kHz, 12 dB under it).
const MIP_FREQS = [MIP_LEVELS]f32{
    32.70, 65.41, 130.81, 261.63, 523.25, 1046.50, 2093.00, 4186.01, 8372.02, 16744.04,
};

pub const WavetableOsc = struct {
    sample_rate: f32,
    phase: FloatVec,
    phase_step: FloatVec,
    morph_pos: f32,
    current_mip: usize,
    tables: [MIP_LEVELS][NUM_TABLES][TABLE_SIZE]f32,

    chorus_enabled: bool,
    chorus_rate: f32,
    chorus_depth: f32,
    chorus_feedback: f32,
    chorus_mix: f32,
    chorus_filter_cutoff: f32,
    chorus_lfo_phase: [4]f32,
    chorus_lfo_increment: f32,
    chorus_delay_buffer: [4][CHORUS_DELAY_SIZE]f32,
    chorus_delay_write_pos: [4]usize,
    chorus_feedback_filter_state: [4]f32,

    // Unison: several copies of the wave, each detuned and panned. With one
    // copy the oscillator runs exactly as before, from `phase`, in mono.
    base_freq: f32,
    unison: usize,
    detune_cents: f32,
    spread: f32,
    uni_phase: [MAX_UNISON]f32,
    uni_ratio: [MAX_UNISON]f32,
    uni_gain_l: [MAX_UNISON]f32,
    uni_gain_r: [MAX_UNISON]f32,
    uni_rng: u32,

    pub fn initInto(self: *WavetableOsc, base_freq: f32, sample_rate: f32) void {
        self.sample_rate = sample_rate;
        self.phase = @splat(0.0);
        self.phase_step = @splat(0.0);
        self.morph_pos = 0.0;
        self.current_mip = 0;
        self.tables = undefined;

        self.chorus_enabled = true;
        self.chorus_rate = 0.3;
        self.chorus_depth = 0.012;
        self.chorus_feedback = 0.35;
        self.chorus_mix = 0.5;
        self.chorus_filter_cutoff = 3000.0;
        self.chorus_lfo_phase = [_]f32{ 0.0, 0.25, 0.5, 0.75 };
        self.chorus_lfo_increment = 0.0;
        self.chorus_delay_write_pos = [_]usize{ 0, 0, 0, 0 };
        self.chorus_feedback_filter_state = [_]f32{ 0.0, 0.0, 0.0, 0.0 };

        for (&self.chorus_delay_buffer) |*buf| {
            @memset(buf, 0.0);
        }

        self.base_freq = base_freq;
        self.unison = 1;
        self.detune_cents = 25.0;
        self.spread = 0.8;
        self.uni_phase = [_]f32{0.0} ** MAX_UNISON;
        self.uni_ratio = [_]f32{1.0} ** MAX_UNISON;
        self.uni_gain_l = [_]f32{1.0} ** MAX_UNISON;
        self.uni_gain_r = [_]f32{1.0} ** MAX_UNISON;
        self.uni_rng = 0x6C07_8965;
        self.updateUnison();

        self.buildWavetables();
        self.setFrequency(base_freq);
    }

    /// How many copies of the wave play (1..7).
    pub fn setUnison(self: *WavetableOsc, count: usize) void {
        const n = std.math.clamp(count, 1, MAX_UNISON);
        if (n == self.unison) return;
        // New copies join where the first one is, so the wave doesn't jump.
        // Fewer copies keep their places (a range from more down to fewer
        // would run past the end of the arrays).
        if (n > self.unison) {
            for (self.unison..n) |k| self.uni_phase[k] = self.uni_phase[0];
        }
        if (self.unison == 1) {
            for (0..n) |k| self.uni_phase[k] = self.phase[0];
        }
        self.unison = n;
        self.updateUnison();
        self.setFrequency(self.base_freq);
    }

    /// How far apart the outermost copies are, in cents either way (0..100).
    pub fn setDetune(self: *WavetableOsc, cents: f32) void {
        if (!std.math.isFinite(cents)) return;
        self.detune_cents = std.math.clamp(cents, 0.0, 100.0);
        self.updateUnison();
        self.setFrequency(self.base_freq);
    }

    /// How far the copies are spread across the stereo field (0..1).
    pub fn setSpread(self: *WavetableOsc, spread: f32) void {
        if (!std.math.isFinite(spread)) return;
        self.spread = std.math.clamp(spread, 0.0, 1.0);
        self.updateUnison();
    }

    /// Starts each copy at its own random point in the wave, so a chord of
    /// unison notes doesn't start with every copy in step (a loud, hollow
    /// flam). Only for a voice that starts from silence.
    pub fn scatterPhases(self: *WavetableOsc) void {
        if (self.unison == 1) return;
        for (0..self.unison) |k| {
            self.uni_rng ^= self.uni_rng << 13;
            self.uni_rng ^= self.uni_rng >> 17;
            self.uni_rng ^= self.uni_rng << 5;
            self.uni_phase[k] = @as(f32, @floatFromInt(self.uni_rng >> 8)) / 16777216.0;
        }
    }

    /// Restarts every copy at the start of the wave (a kick's attack).
    pub fn restartPhases(self: *WavetableOsc) void {
        self.phase = @splat(0.0);
        self.uni_phase = [_]f32{0.0} ** MAX_UNISON;
    }

    pub fn isStereo(self: *const WavetableOsc) bool {
        return self.unison > 1;
    }

    fn updateUnison(self: *WavetableOsc) void {
        const n = self.unison;
        // Equal power for copies that don't line up: the sum keeps about the
        // level of one copy.
        const level = 1.0 / @sqrt(@as(f32, @floatFromInt(n)));
        for (0..n) |k| {
            // Spread evenly from -1 to 1; with an odd count one copy stays
            // in tune in the middle.
            const x: f32 = if (n == 1) 0.0 else -1.0 + 2.0 * @as(f32, @floatFromInt(k)) / @as(f32, @floatFromInt(n - 1));
            self.uni_ratio[k] = std.math.exp2(x * self.detune_cents / 1200.0);
            // Alternate sides so the copies that beat against each other sit
            // on both sides, not low ones left and high ones right.
            const side: f32 = if (k % 2 == 0) 1.0 else -1.0;
            const pan = std.math.clamp(x * side * self.spread, -1.0, 1.0);
            self.uni_gain_l[k] = level * @min(1.0, 1.0 - pan);
            self.uni_gain_r[k] = level * @min(1.0, 1.0 + pan);
        }
    }

    fn buildWavetables(self: *WavetableOsc) void {
        for (&self.tables, 0..) |*mip_tables, mip_idx| {
            const base_freq = MIP_FREQS[mip_idx];
            const nyquist = self.sample_rate / 2.0;
            const max_harmonics = @as(usize, @intFromFloat(@floor(nyquist / base_freq)));
            // At least the fundamental, even at a low sample rate.
            const clamped_harmonics = std.math.clamp(max_harmonics, 1, 64);

            for (mip_tables, 0..) |*table, t_idx| {
                const morph_factor = @as(f32, @floatFromInt(t_idx)) / @as(f32, NUM_TABLES - 1);

                for (table, 0..) |*v, i| {
                    const phase_val = @as(f32, @floatFromInt(i)) / @as(f32, TABLE_SIZE) * std.math.tau;
                    var sample: f32 = 0.0;

                    var h: usize = 1;
                    while (h <= clamped_harmonics) : (h += 1) {
                        const h_f = @as(f32, @floatFromInt(h));
                        const saw_amp = 1.0 / h_f;
                        const active_amp = if (h == 1) 1.0 else saw_amp * morph_factor;
                        sample += active_amp * @sin(phase_val * h_f);
                    }
                    v.* = sample;
                }

                var max_val: f32 = 0.0;
                for (table) |v| {
                    max_val = @max(max_val, @abs(v));
                }
                if (max_val > 0.0) {
                    const norm_factor = 1.0 / max_val;
                    for (table) |*v| {
                        v.* *= norm_factor;
                    }
                }
            }
        }
    }

    fn getMipLevel(freq: f32) usize {
        for (MIP_FREQS, 0..) |mip_freq, level| {
            if (freq <= mip_freq) return level;
        }
        return MIP_LEVELS - 1;
    }

    pub fn setFrequency(self: *WavetableOsc, base_freq: f32) void {
        self.base_freq = base_freq;
        // The highest copy picks the table, so it never folds back above
        // Nyquist.
        const top = if (self.unison > 1) std.math.exp2(self.detune_cents / 1200.0) else 1.0;
        self.current_mip = getMipLevel(base_freq * top);

        // Every lane holds the same per-sample step: the lanes are 8
        // consecutive samples of one oscillator, not 8 detuned copies.
        // (Reading a different detuned lane on each sample played the note
        // 3 octaves low and buzzed at sample_rate / 8.)
        self.phase_step = @splat(base_freq / self.sample_rate);
    }

    pub fn setMorphPosition(self: *WavetableOsc, pos: f32) void {
        self.morph_pos = std.math.clamp(pos, 0.0, @as(f32, NUM_TABLES - 1.001));
    }

    pub fn setChorusRate(self: *WavetableOsc, rate: f32) void {
        self.chorus_rate = std.math.clamp(rate, 0.05, 3.0);
        self.updateChorusLfoIncrement();
    }

    pub fn setChorusDepth(self: *WavetableOsc, depth_ms: f32) void {
        self.chorus_depth = std.math.clamp(depth_ms, 0.005, 0.025);
    }

    pub fn setChorusFeedback(self: *WavetableOsc, feedback: f32) void {
        self.chorus_feedback = std.math.clamp(feedback, 0.0, 0.6);
    }

    pub fn setChorusMix(self: *WavetableOsc, mix: f32) void {
        self.chorus_mix = std.math.clamp(mix, 0.0, 1.0);
    }

    pub fn setChorusFilterCutoff(self: *WavetableOsc, cutoff: f32) void {
        self.chorus_filter_cutoff = std.math.clamp(cutoff, 500.0, 8000.0);
    }

    pub fn enableChorus(self: *WavetableOsc, enabled: bool) void {
        self.chorus_enabled = enabled;
    }

    fn updateChorusLfoIncrement(self: *WavetableOsc) void {
        self.chorus_lfo_increment = self.chorus_rate / self.sample_rate;
    }

    fn cubicInterpolate(y0: f32, y1: f32, y2: f32, y3: f32, frac: f32) f32 {
        const c0 = y1;
        const c1 = 0.5 * (y2 - y0);
        const c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        const c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        return ((c3 * frac + c2) * frac + c1) * frac + c0;
    }

    fn readChorusDelay(self: *WavetableOsc, voice: usize, delay_samples: f32) f32 {
        const buf = &self.chorus_delay_buffer[voice];
        const write_pos = self.chorus_delay_write_pos[voice];

        var read_pos_f = @as(f32, @floatFromInt(write_pos)) - delay_samples;
        if (read_pos_f < 0.0) {
            read_pos_f += @as(f32, @floatFromInt(CHORUS_DELAY_SIZE));
        }

        const read_pos_int = @as(usize, @intFromFloat(read_pos_f));
        const frac = read_pos_f - @as(f32, @floatFromInt(read_pos_int));

        const idx0 = (read_pos_int + CHORUS_DELAY_SIZE - 1) % CHORUS_DELAY_SIZE;
        const idx1 = read_pos_int % CHORUS_DELAY_SIZE;
        const idx2 = (read_pos_int + 1) % CHORUS_DELAY_SIZE;
        const idx3 = (read_pos_int + 2) % CHORUS_DELAY_SIZE;

        return cubicInterpolate(buf[idx0], buf[idx1], buf[idx2], buf[idx3], frac);
    }

    fn applyChorusFeedbackFilter(self: *WavetableOsc, voice: usize, input: f32) f32 {
        const a = 1.0 - @exp(-2.0 * std.math.pi * self.chorus_filter_cutoff / self.sample_rate);
        self.chorus_feedback_filter_state[voice] += a * (input - self.chorus_feedback_filter_state[voice]);
        return self.chorus_feedback_filter_state[voice];
    }

    fn getChorusLfoValue(self: *WavetableOsc, voice: usize) f32 {
        const phase = self.chorus_lfo_phase[voice];
        const val = @sin(phase * 2.0 * std.math.pi);

        self.chorus_lfo_phase[voice] += self.chorus_lfo_increment;
        if (self.chorus_lfo_phase[voice] >= 1.0) {
            self.chorus_lfo_phase[voice] -= 1.0;
        }

        return val;
    }

    fn readWavetable(self: *WavetableOsc, mip: usize, morph: f32, phase_val: f32) f32 {
        const table_idx = phase_val * @as(f32, TABLE_SIZE);
        const idx0 = @as(usize, @intFromFloat(table_idx)) & TABLE_MASK;
        const idx1 = (idx0 + 1) & TABLE_MASK;
        const frac = table_idx - @as(f32, @floatFromInt(idx0));

        const t_idx0 = @as(usize, @intFromFloat(morph));
        const t_idx1 = @min(t_idx0 + 1, NUM_TABLES - 1);
        const frac_morph = morph - @as(f32, @floatFromInt(t_idx0));

        const table_a = &self.tables[mip][t_idx0];
        const table_b = &self.tables[mip][t_idx1];

        const s0_a = table_a[idx0];
        const s1_a = table_a[idx1];
        const val_a = s0_a + (s1_a - s0_a) * frac;

        const s0_b = table_b[idx0];
        const s1_b = table_b[idx1];
        const val_b = s0_b + (s1_b - s0_b) * frac;

        return val_a + (val_b - val_a) * frac_morph;
    }

    fn processOscSample(self: *WavetableOsc, phase_val: f32) f32 {
        return self.readWavetable(self.current_mip, self.morph_pos, phase_val);
    }

    fn processChorusSample(self: *WavetableOsc, input: f32) f32 {
        if (!self.chorus_enabled) return input;
        const wet = self.chorusWet(input);
        return input * (1.0 - self.chorus_mix) + wet * self.chorus_mix;
    }

    /// The chorus's delayed copies of `input`, without the dry signal.
    fn chorusWet(self: *WavetableOsc, input: f32) f32 {
        var wet_sum: f32 = 0.0;
        const base_delay: f32 = 0.015 * self.sample_rate;
        const depth_samples: f32 = self.chorus_depth * self.sample_rate;

        for (0..4) |voice| {
            const lfo_val = self.getChorusLfoValue(voice);
            const modulated_delay = base_delay + lfo_val * depth_samples;

            const delayed = self.readChorusDelay(voice, modulated_delay);
            const feedback_signal = self.applyChorusFeedbackFilter(voice, delayed);

            const write_signal = input + feedback_signal * self.chorus_feedback;
            self.chorus_delay_buffer[voice][self.chorus_delay_write_pos[voice]] = write_signal;

            wet_sum += delayed;
        }

        for (0..4) |voice| {
            self.chorus_delay_write_pos[voice] = (self.chorus_delay_write_pos[voice] + 1) % CHORUS_DELAY_SIZE;
        }

        return wet_sum / 4.0;
    }

    pub fn process_block(self: *WavetableOsc, out_buffer: []f32) void {
        var samples_arr: [VECTOR_SIZE]f32 = undefined;

        // One phase advanced once per output sample.
        var p = self.phase[0];
        const step = self.phase_step[0];

        inline for (0..VECTOR_SIZE) |i| {
            const osc_sample = self.processOscSample(p);
            const final_sample = self.processChorusSample(osc_sample);
            samples_arr[i] = final_sample;
            p += step;
            p -= @floor(p);
        }

        self.phase = @splat(p);

        inline for (0..VECTOR_SIZE) |i| {
            out_buffer[i] = samples_arr[i];
        }
    }

    /// One vector in stereo. With one copy it is `process_block` copied to
    /// both sides; with more, each copy is read at its own pitch and panned,
    /// and the chorus runs on the middle and adds to both sides.
    pub fn process_block_stereo(self: *WavetableOsc, out_l: []f32, out_r: []f32) void {
        if (self.unison == 1) {
            self.process_block(out_l);
            @memcpy(out_r[0..VECTOR_SIZE], out_l[0..VECTOR_SIZE]);
            return;
        }
        const step = self.phase_step[0];
        const n = self.unison;
        const mix = if (self.chorus_enabled) self.chorus_mix else 0.0;
        for (0..VECTOR_SIZE) |i| {
            var l: f32 = 0.0;
            var r: f32 = 0.0;
            for (0..n) |k| {
                const s = self.readWavetable(self.current_mip, self.morph_pos, self.uni_phase[k]);
                l += s * self.uni_gain_l[k];
                r += s * self.uni_gain_r[k];
                var p = self.uni_phase[k] + step * self.uni_ratio[k];
                p -= @floor(p);
                self.uni_phase[k] = p;
            }
            if (self.chorus_enabled) {
                const wet = self.chorusWet(0.5 * (l + r));
                l = l * (1.0 - mix) + wet * mix;
                r = r * (1.0 - mix) + wet * mix;
            }
            out_l[i] = l;
            out_r[i] = r;
        }
        // The in-tune copy drives the sub oscillator's sense of phase.
        self.phase = @splat(self.uni_phase[n / 2]);
    }
};

const testing = std.testing;

test "plays the note at its own pitch, without a buzz at sample_rate / 8" {
    const sr: f32 = 48000.0;
    const osc = try testing.allocator.create(WavetableOsc);
    defer testing.allocator.destroy(osc);
    osc.initInto(220.0, sr);
    osc.enableChorus(false);

    var buf: [VECTOR_SIZE]f32 = undefined;
    var prev: f32 = 0.0;
    var rising: usize = 0;
    var max_step: f32 = 0.0;
    const blocks = 6000; // 1 second
    for (0..blocks) |b| {
        osc.process_block(&buf);
        for (buf) |x| {
            if (b > 0) {
                if (prev < 0.0 and x >= 0.0) rising += 1;
                max_step = @max(max_step, @abs(x - prev));
            }
            prev = x;
        }
    }
    // 220 Hz for one second: about 220 upward zero crossings.
    try testing.expect(rising >= 215 and rising <= 225);
    // A sine at 220 Hz moves at most 2*pi*220/48000 ~ 0.03 per sample.
    try testing.expect(max_step < 0.05);
}

/// Energy that folded back from above Nyquist, against the whole signal, in
/// dB, for one second of `osc` at `freq` (which fills whole cycles in one
/// second, so each folded harmonic lands on a frequency of its own).
fn foldedDb(osc: *WavetableOsc, freq: f32) f64 {
    const sr = 48000.0;
    const buf = testing.allocator.alloc(f32, 48000) catch unreachable;
    defer testing.allocator.free(buf);
    osc.setFrequency(freq);
    var i: usize = 0;
    while (i < buf.len) : (i += VECTOR_SIZE) osc.process_block(buf[i .. i + VECTOR_SIZE]);
    var total: f64 = 0.0;
    for (buf) |v| total += @as(f64, v) * v;
    var alias: f64 = 0.0;
    var k: f64 = @floor(sr / 2.0 / freq) + 1.0;
    while (k <= 64.0) : (k += 1.0) {
        const folded = @abs(k * freq - @round(k * freq / sr) * sr);
        if (folded < 20.0) continue;
        var re: f64 = 0.0;
        var im: f64 = 0.0;
        const w = 2.0 * std.math.pi * folded / sr;
        for (buf, 0..) |v, n| {
            const a = w * @as(f64, @floatFromInt(n));
            re += v * @cos(a);
            im += v * @sin(a);
        }
        alias += 2.0 * (re * re + im * im) / @as(f64, @floatFromInt(buf.len));
    }
    return 10.0 * std.math.log10(@max(alias, 1e-30) / total);
}

test "notes above C8 do not fold back below Nyquist" {
    const osc = try testing.allocator.create(WavetableOsc);
    defer testing.allocator.destroy(osc);
    osc.initInto(440.0, 48000.0);
    osc.enableChorus(false);
    osc.setMorphPosition(15.0); // the brightest wave, a saw
    // Prime frequencies: no folded harmonic lands on a real one.
    for ([_]f32{ 2003.0, 5003.0, 8377.0, 12007.0 }) |f| {
        const d = foldedDb(osc, f);
        try testing.expect(d < -60.0);
    }
}

test "unison copies beat against each other, spread wide and stay level" {
    const sr: f32 = 48000.0;
    const osc = try testing.allocator.create(WavetableOsc);
    defer testing.allocator.destroy(osc);
    osc.initInto(110.0, sr);
    osc.enableChorus(false);
    osc.setMorphPosition(15.0);

    var l: [VECTOR_SIZE]f32 = undefined;
    var r: [VECTOR_SIZE]f32 = undefined;
    const Stats = struct { mono: f64, side: f64, diff: f64 };
    const measure = struct {
        fn run(o: *WavetableOsc, lb: *[VECTOR_SIZE]f32, rb: *[VECTOR_SIZE]f32) Stats {
            var mono: f64 = 0;
            var side: f64 = 0;
            var diff: f64 = 0;
            for (0..6000) |_| {
                o.process_block_stereo(lb, rb);
                for (0..VECTOR_SIZE) |i| {
                    const m = 0.5 * (lb[i] + rb[i]);
                    const sd = 0.5 * (lb[i] - rb[i]);
                    mono += m * m;
                    side += sd * sd;
                    diff += (lb[i] - rb[i]) * (lb[i] - rb[i]);
                }
            }
            return .{ .mono = mono, .side = side, .diff = diff };
        }
    }.run;

    const one = measure(osc, &l, &r);
    try testing.expectEqual(@as(f64, 0.0), one.diff); // one copy: mono

    osc.setUnison(7);
    osc.setDetune(30.0);
    osc.setSpread(1.0);
    osc.scatterPhases();
    const seven = measure(osc, &l, &r);
    // wide: a good part of the energy is in the sides
    try testing.expect(seven.side > 0.2 * seven.mono);
    // about as loud as one copy (within 4 dB)
    const ratio = (seven.mono + seven.side) / one.mono;
    try testing.expect(ratio > 0.4 and ratio < 2.5);

    osc.setSpread(0.0);
    const narrow = measure(osc, &l, &r);
    try testing.expect(narrow.side < 1e-6 * narrow.mono);
}

test "unison goes down as well as up, any number of times" {
    const osc = try testing.allocator.create(WavetableOsc);
    defer testing.allocator.destroy(osc);
    osc.initInto(110.0, 48000.0);
    var l: [VECTOR_SIZE]f32 = undefined;
    var r: [VECTOR_SIZE]f32 = undefined;
    const counts = [_]usize{ 5, 2, 7, 1, 3, 7, 2, 5, 1, 6, 4 };
    for (counts) |c| {
        osc.setUnison(c);
        try testing.expectEqual(c, osc.unison);
        osc.process_block_stereo(&l, &r);
        for (l, r) |a, b| try testing.expect(std.math.isFinite(a) and std.math.isFinite(b));
    }
}
