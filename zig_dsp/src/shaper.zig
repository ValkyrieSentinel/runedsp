const std = @import("std");

pub const VECTOR_SIZE = 8;
pub const FloatVec = @Vector(VECTOR_SIZE, f32);

pub fn vtanh(x: FloatVec) FloatVec {
    const two_log2e: FloatVec = @splat(2.8853900817779268); // 2 * log2(e)
    const one: FloatVec = @splat(1.0);
    const two: FloatVec = @splat(2.0);
    const e = @exp2(x * two_log2e);
    return one - two / (e + one);
}

const DC_POLE: f32 = 0.999;

pub const AsymmetricShaper = struct {
    drive: f32,
    asymmetry: f32,
    mix: f32,
    // One-pole DC blocker state (previous input and output).
    dc_x1: f32,
    dc_y1: f32,

    pub fn init() AsymmetricShaper {
        return .{
            .drive = 2.0,
            .asymmetry = 0.15,
            .mix = 1.0,
            .dc_x1 = 0.0,
            .dc_y1 = 0.0,
        };
    }

    pub fn setDrive(self: *AsymmetricShaper, drive: f32) void {
        self.drive = std.math.clamp(drive, 1.0, 20.0);
    }

    pub fn setAsymmetry(self: *AsymmetricShaper, asymmetry: f32) void {
        self.asymmetry = std.math.clamp(asymmetry, -0.5, 0.5);
    }

    pub fn setMix(self: *AsymmetricShaper, mix: f32) void {
        self.mix = std.math.clamp(mix, 0.0, 1.0);
    }

    pub fn process_vector(self: *AsymmetricShaper, input: FloatVec) FloatVec {
        const drive_vec: FloatVec = @splat(self.drive);
        const asym_vec: FloatVec = @splat(self.asymmetry);
        const mix_vec: FloatVec = @splat(self.mix);
        const one: FloatVec = @splat(1.0);
        const zero: FloatVec = @splat(0.0);

        const biased = input + asym_vec;
        const driven = biased * drive_vec;

        const mask = driven >= zero;
        const pos_path = vtanh(driven);
        const neg_path = driven / (one + @abs(driven));
        const saturated = @select(f32, mask, pos_path, neg_path);

        // The bias alone (silence in) shapes to a fixed offset; take it off
        // so silence stays silent. Whatever DC the shaping itself adds goes
        // through a gentle one-pole blocker (~8 Hz at 48 kHz). The old code
        // subtracted the mean of each 8-sample vector, which cut the bass
        // and left steps every 8 samples.
        const bias = self.asymmetry * self.drive;
        const rest = if (bias >= 0.0) std.math.tanh(bias) else bias / (1.0 + @abs(bias));
        const centered = saturated - @as(FloatVec, @splat(rest));

        var blocked_arr: [VECTOR_SIZE]f32 = undefined;
        inline for (0..VECTOR_SIZE) |i| {
            const x = centered[i];
            const y = x - self.dc_x1 + DC_POLE * self.dc_y1;
            self.dc_x1 = x;
            self.dc_y1 = if (@abs(y) < 1e-15) 0.0 else y;
            blocked_arr[i] = y;
        }
        const dc_blocked = @as(FloatVec, blocked_arr);

        const makeup: f32 = 1.0 / @sqrt(self.drive);
        const makeup_vec: FloatVec = @splat(makeup);
        const compensated = dc_blocked * makeup_vec;

        return input * (one - mix_vec) + compensated * mix_vec;
    }
};

const testing = std.testing;

test "keeps the bass and stays quiet in silence" {
    var sh = AsymmetricShaper.init();
    const sr: f32 = 48000.0;
    var in_sq: f32 = 0.0;
    var out_sq: f32 = 0.0;
    var max_step: f32 = 0.0;
    var prev: f32 = 0.0;
    var n: usize = 0;
    while (n < 48000) : (n += VECTOR_SIZE) {
        var x: [VECTOR_SIZE]f32 = undefined;
        for (0..VECTOR_SIZE) |i| {
            const t = @as(f32, @floatFromInt(n + i)) / sr;
            x[i] = 0.8 * @sin(2.0 * std.math.pi * 110.0 * t);
        }
        const y = sh.process_vector(@as(FloatVec, x));
        for (0..VECTOR_SIZE) |i| {
            if (n > 4800) {
                in_sq += x[i] * x[i];
                out_sq += y[i] * y[i];
                max_step = @max(max_step, @abs(y[i] - prev));
            }
            prev = y[i];
        }
    }
    // A 110 Hz sine keeps most of its level (the old code left about 3%).
    try testing.expect(@sqrt(out_sq / in_sq) > 0.4);
    // and moves smoothly: no jumps every 8 samples.
    try testing.expect(max_step < 0.05);

    var quiet = AsymmetricShaper.init();
    const y = quiet.process_vector(@as(FloatVec, @splat(0.0)));
    for (0..VECTOR_SIZE) |i| try testing.expect(@abs(y[i]) < 1e-6);
}
