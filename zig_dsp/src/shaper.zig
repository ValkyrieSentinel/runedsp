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
/// Below this distance between two samples the shaper's slope is used
/// directly (the difference quotient would divide by almost nothing).
const ADAA_EPS: f64 = 1.0e-5;

/// The shaping curve: tanh above zero, the softer x / (1 + |x|) below.
inline fn curve(x: f64) f64 {
    return if (x >= 0.0) std.math.tanh(x) else x / (1.0 - x);
}

/// Its antiderivative (zero at zero, so the two halves meet): log(cosh x)
/// above zero, written so it never overflows, and -x - log(1 - x) below.
inline fn curveIntegral(x: f64) f64 {
    if (x >= 0.0) return x + std.math.log1p(@exp(-2.0 * x)) - std.math.ln2;
    return -x - std.math.log1p(-x);
}

pub const AsymmetricShaper = struct {
    drive: f32,
    asymmetry: f32,
    mix: f32,
    // One-pole DC blocker state (previous input and output).
    dc_x1: f32,
    dc_y1: f32,
    // The previous driven sample and its antiderivative, for the
    // anti-aliased shaping.
    adaa_x1: f64,
    adaa_f1: f64,
    /// False until the first sample, which then starts from itself (not
    /// from zero: with a bias even silence sits off zero).
    adaa_primed: bool,

    pub fn init() AsymmetricShaper {
        return .{
            .drive = 2.0,
            .asymmetry = 0.15,
            .mix = 1.0,
            .dc_x1 = 0.0,
            .dc_y1 = 0.0,
            .adaa_x1 = 0.0,
            .adaa_f1 = 0.0,
            .adaa_primed = false,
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

        const biased = input + asym_vec;
        const driven = biased * drive_vec;

        // Anti-aliased shaping (first-order ADAA, Parker, Zavalishin, Le
        // Bivic 2016): each output is the curve's average between the last
        // sample and this one, the difference of its antiderivative over the
        // distance. Shaping sample by sample made harmonics far above
        // Nyquist that folded back as fizz (a driven saw at C7 had its
        // non-harmonic energy 25 dB under the note); the average takes most
        // of them out at the cost of half a sample of delay. In f64, so the
        // difference of two large antiderivatives stays exact.
        var sat_arr: [VECTOR_SIZE]f32 = undefined;
        if (!self.adaa_primed) {
            self.adaa_x1 = driven[0];
            self.adaa_f1 = curveIntegral(self.adaa_x1);
            self.adaa_primed = true;
        }
        inline for (0..VECTOR_SIZE) |i| {
            const x: f64 = driven[i];
            const fx = curveIntegral(x);
            const dx = x - self.adaa_x1;
            const y = if (@abs(dx) > ADAA_EPS)
                (fx - self.adaa_f1) / dx
            else
                curve(0.5 * (x + self.adaa_x1));
            self.adaa_x1 = x;
            self.adaa_f1 = fx;
            sat_arr[i] = @floatCast(y);
        }
        const saturated = @as(FloatVec, sat_arr);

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

/// Energy of the harmonics of `freq` that folded back from above Nyquist,
/// against the whole signal, in dB (`freq` prime, so none lands on a real
/// harmonic).
fn foldedDb(buf: []const f32, freq: f64, limit: f64) f64 {
    const sr = 48000.0;
    var total: f64 = 0.0;
    for (buf) |v| total += @as(f64, v) * v;
    var alias: f64 = 0.0;
    var k: f64 = @floor(sr / 2.0 / freq) + 1.0;
    while (k <= 200.0) : (k += 1.0) {
        const folded = @abs(k * freq - @round(k * freq / sr) * sr);
        if (folded < 20.0 or folded > limit) continue;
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

test "a hard drive does not fold harmonics back" {
    const sr: f32 = 48000.0;
    const freq: f32 = 3001.0;
    // A tenth of a second to settle, then exactly one second, so every
    // harmonic fills whole cycles and none leaks into the folded ones.
    const settle = 4800;
    const n = settle + 48000;
    const shaped = try testing.allocator.alloc(f32, n);
    defer testing.allocator.free(shaped);
    const naive = try testing.allocator.alloc(f32, n);
    defer testing.allocator.free(naive);
    var sh = AsymmetricShaper.init();
    sh.setDrive(8.0);
    sh.setAsymmetry(0.0);
    var i: usize = 0;
    while (i < n) : (i += VECTOR_SIZE) {
        var x: [VECTOR_SIZE]f32 = undefined;
        for (0..VECTOR_SIZE) |j| {
            const t = @as(f64, @floatFromInt(i + j)) / sr;
            x[j] = @floatCast(0.8 * @sin(2.0 * std.math.pi * freq * t));
            // the same curve, one sample at a time (how it was shaped before)
            naive[i + j] = @floatCast(curve(8.0 * @as(f64, x[j])));
        }
        const y = sh.process_vector(@as(FloatVec, x));
        for (0..VECTOR_SIZE) |j| shaped[i + j] = y[j];
    }
    const before = foldedDb(naive[settle..], freq, 12000.0);
    const after = foldedDb(shaped[settle..], freq, 12000.0);
    // Folded below 12 kHz: about -31 dB shaped one sample at a time, -45
    // with the averaging.
    try testing.expect(after < before - 10.0);
}
