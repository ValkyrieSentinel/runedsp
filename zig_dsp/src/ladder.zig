const std = @import("std");

// 4-pole Moog-style transistor ladder lowpass (24 dB/oct).
//
// Topology-preserving transform (zero-delay feedback) after Zavalishin,
// "The Art of VA Filter Design", ch. 5. Every sample the global feedback
// loop is solved implicitly instead of with a one-sample delay, so the
// cutoff tracks correctly up to Nyquist and resonance stays put when the
// cutoff moves.
//
// Nonlinearity: the input differential pair of the real ladder saturates.
// We model it with a tanh on the feedback-summed input (u), pushed by
// `drive`. That is where the fat, dirty Minimoog grit comes from, and it
// also bounds self-oscillation at resonance = 4 instead of letting it blow up.
//
// Everything is scalar and per-sample: the feedback path makes the filter
// inherently serial, so there is nothing honest to vectorise within a voice.

pub const MIN_RESONANCE: f32 = 0.0;
pub const MAX_RESONANCE: f32 = 4.0; // self-oscillation threshold of a 4-pole ladder
pub const MIN_DRIVE: f32 = 1.0;
pub const MAX_DRIVE: f32 = 8.0;

// Partial passband-loss compensation. A real Minimoog loses bass as the
// resonance comes up; we give some of it back (0 = none, 1 = full) so the
// filter does not go thin, but keep part of that classic hollowing.
const RES_GAIN_COMP: f32 = 0.5;

// With the tanh slope at most 1, a loop gain of exactly 4 only rings forever
// in theory. Scaling the knob a touch above 4 internally makes the top of the
// range really sing (a sine at the cutoff), with tanh holding the level.
const RES_TO_K: f32 = 1.05;

// Parameter smoothing time. Resonance and drive arrive once per host block;
// slewing them over a few ms keeps a fast knob turn or automation jump from
// clicking.
const SMOOTH_TIME_S: f32 = 0.005;

const DENORMAL_THRESHOLD: f32 = 1e-15;

pub const LadderFilter = struct {
    sample_rate: f32,
    cutoff: f32,

    // Targets set from outside.
    resonance: f32,
    drive: f32,

    // Smoothed values actually used in the audio loop.
    k_smooth: f32,
    drive_smooth: f32,
    smooth_coef: f32,

    // Cached cutoff coefficient G = g / (1 + g), g = tan(pi * fc / fs).
    last_cutoff: f32,
    big_g: f32,
    inv_one_plus_g: f32,

    // TPT one-pole integrator states.
    s: [4]f32,

    pub fn init(sample_rate: f32) LadderFilter {
        const sr = if (sample_rate > 0.0 and std.math.isFinite(sample_rate)) sample_rate else 44100.0;
        var f = LadderFilter{
            .sample_rate = sr,
            .cutoff = 1200.0,
            .resonance = 1.0,
            .drive = 1.0,
            .k_smooth = 1.0,
            .drive_smooth = 1.0,
            .smooth_coef = 1.0 - @exp(-1.0 / (SMOOTH_TIME_S * sr)),
            .last_cutoff = -1.0,
            .big_g = 0.0,
            .inv_one_plus_g = 1.0,
            .s = .{ 0.0, 0.0, 0.0, 0.0 },
        };
        f.updateCoefficients();
        return f;
    }

    pub fn reset(self: *LadderFilter) void {
        self.s = .{ 0.0, 0.0, 0.0, 0.0 };
        self.k_smooth = self.resonance;
        self.drive_smooth = self.drive;
    }

    pub fn setCutoff(self: *LadderFilter, cutoff: f32) void {
        if (!std.math.isFinite(cutoff)) return;
        self.cutoff = std.math.clamp(cutoff, 20.0, self.sample_rate * 0.49);
    }

    pub fn setResonance(self: *LadderFilter, res: f32) void {
        if (!std.math.isFinite(res)) return;
        self.resonance = std.math.clamp(res, MIN_RESONANCE, MAX_RESONANCE);
    }

    pub fn setDrive(self: *LadderFilter, drive: f32) void {
        if (!std.math.isFinite(drive)) return;
        self.drive = std.math.clamp(drive, MIN_DRIVE, MAX_DRIVE);
    }

    fn updateCoefficients(self: *LadderFilter) void {
        const g = @tan(std.math.pi * self.cutoff / self.sample_rate);
        self.inv_one_plus_g = 1.0 / (1.0 + g);
        self.big_g = g * self.inv_one_plus_g;
        self.last_cutoff = self.cutoff;
    }

    pub fn process(self: *LadderFilter, input: f32) f32 {
        if (self.cutoff != self.last_cutoff) self.updateCoefficients();

        self.k_smooth += (self.resonance - self.k_smooth) * self.smooth_coef;
        self.drive_smooth += (self.drive - self.drive_smooth) * self.smooth_coef;

        const k = self.k_smooth * RES_TO_K;
        const drive = self.drive_smooth;
        const G = self.big_g;
        const G2 = G * G;
        const G3 = G2 * G;
        const G4 = G2 * G2;
        const b = self.inv_one_plus_g;

        // Contribution of the stored states to the 4th stage output:
        // y4 = G^4 * u + S
        const S = G3 * self.s[0] * b + G2 * self.s[1] * b + G * self.s[2] * b + self.s[3] * b;

        const x = if (std.math.isFinite(input)) input else 0.0;
        const x_in = x * drive * (1.0 + RES_GAIN_COMP * k);

        // Zero-delay feedback solve of u = x - k * y4, then the input pair saturates.
        const u_lin = (x_in - k * S) / (1.0 + k * G4);
        const u = std.math.tanh(u_lin);

        // Four cascaded TPT one-pole lowpasses.
        var y = u;
        inline for (0..4) |i| {
            const v = (y - self.s[i]) * G;
            const lp = v + self.s[i];
            self.s[i] = lp + v;
            y = lp;
        }

        // Keep the level steady as drive goes up (same makeup law as the shaper).
        const out = y / @sqrt(drive);

        // Flush denormals so long release tails don't stall the CPU.
        inline for (0..4) |i| {
            if (@abs(self.s[i]) < DENORMAL_THRESHOLD) self.s[i] = 0.0;
        }

        // Last line of defence: never let a NaN/Inf escape into the mix.
        if (!std.math.isFinite(out)) {
            self.s = .{ 0.0, 0.0, 0.0, 0.0 };
            return 0.0;
        }
        return out;
    }
};

// ---------------------------------------------------------------- tests

const testing = std.testing;

test "stays finite and bounded at full resonance and drive" {
    var f = LadderFilter.init(48000.0);
    f.setCutoff(800.0);
    f.setResonance(MAX_RESONANCE);
    f.setDrive(MAX_DRIVE);
    f.reset();
    var peak: f32 = 0.0;
    var i: usize = 0;
    while (i < 48000 * 2) : (i += 1) {
        const in: f32 = if (i < 64) 1.0 else 0.0;
        const y = f.process(in);
        try testing.expect(std.math.isFinite(y));
        peak = @max(peak, @abs(y));
    }
    try testing.expect(peak < 4.0);
}

test "self-oscillates near resonance 4" {
    var f = LadderFilter.init(48000.0);
    f.setCutoff(1000.0);
    f.setResonance(MAX_RESONANCE);
    f.reset();
    _ = f.process(0.1);
    var tail_peak: f32 = 0.0;
    var i: usize = 0;
    while (i < 48000) : (i += 1) {
        const y = f.process(0.0);
        if (i > 47000) tail_peak = @max(tail_peak, @abs(y));
    }
    try testing.expect(tail_peak > 0.05);
}

test "unity-ish DC gain with no resonance and no drive" {
    var f = LadderFilter.init(48000.0);
    f.setCutoff(5000.0);
    f.setResonance(0.0);
    f.setDrive(1.0);
    f.reset();
    var y: f32 = 0.0;
    var i: usize = 0;
    while (i < 4800) : (i += 1) y = f.process(0.01);
    try testing.expectApproxEqAbs(@as(f32, 0.01), y, 0.001);
}

test "recovers from non-finite input and extreme cutoff" {
    var f = LadderFilter.init(44100.0);
    f.setCutoff(std.math.inf(f32));
    f.setCutoff(1e9);
    f.setResonance(std.math.nan(f32));
    try testing.expect(f.cutoff <= 44100.0 * 0.49);
    const y = f.process(std.math.nan(f32));
    try testing.expect(std.math.isFinite(y));
    var i: usize = 0;
    while (i < 1000) : (i += 1) {
        try testing.expect(std.math.isFinite(f.process(0.5)));
    }
}

test "attenuates well above cutoff" {
    var f = LadderFilter.init(48000.0);
    f.setCutoff(200.0);
    f.setResonance(0.0);
    f.reset();
    // 5 kHz sine, ~4.6 octaves above cutoff -> expect heavy (24 dB/oct) cut.
    var peak: f32 = 0.0;
    var i: usize = 0;
    while (i < 48000) : (i += 1) {
        const t = @as(f32, @floatFromInt(i)) / 48000.0;
        const y = f.process(0.5 * @sin(std.math.tau * 5000.0 * t));
        if (i > 24000) peak = @max(peak, @abs(y));
    }
    try testing.expect(peak < 0.001);
}
