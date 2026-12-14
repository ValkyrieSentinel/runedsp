const std = @import("std");
const blep = @import("blep.zig");

pub const SubOsc = struct {
    phase: f32,
    freq_ratio: f32,
    level: f32,
    waveform: u8, // 0 = Sine, 1 = Triangle, 2 = Square
    /// Scales the triangle's bend correction. Exposed for the test that
    /// shows what the correction is worth; always 1 in the synth.
    blamp_scale: f32 = 1.0,
    blep_scale: f32 = 1.0,

    pub fn init() SubOsc {
        return .{
            .phase = 0.0,
            .freq_ratio = 0.5,
            .level = 0.8,
            .waveform = 0,
        };
    }

    pub fn reset(self: *SubOsc) void {
        self.phase = 0.0;
    }

    pub fn process(self: *SubOsc, main_phase_step: f32) f32 {
        const dt = main_phase_step * self.freq_ratio;
        self.phase += dt;
        if (self.phase >= 1.0) {
            self.phase -= 1.0;
        }
        const t = self.phase;

        // The square and triangle get their corners smoothed (PolyBLEP and
        // PolyBLAMP): the naive ones folded back above Nyquist as a whistle
        // 22 to 34 dB under the note, worst on high notes.
        const raw: f32 = switch (self.waveform) {
            0 => @sin(t * std.math.tau),
            1 => tri: {
                // From -1 at phase 0 up to +1 at 0.5 and back: the slope
                // turns by 8 per cycle at each corner, 8 * dt per sample,
                // and blamp is scaled by half of that.
                const naive = 2.0 * @abs(2.0 * (t - @floor(t + 0.5))) - 1.0;
                const bend = 4.0 * dt * self.blamp_scale;
                break :tri naive + bend * (blep.blamp(t, dt) - blep.blamp(blep.wrap(t + 0.5), dt));
            },
            2 => sq: {
                const naive: f32 = if (t < 0.5) 1.0 else -1.0;
                break :sq naive + self.blep_scale * (blep.blep(t, dt) - blep.blep(blep.wrap(t + 0.5), dt));
            },
            else => 0.0,
        };

        return raw * self.level;
    }
};

const testing = std.testing;

/// The aliasing of one second of the sub oscillator alone: the energy of
/// the harmonics above Nyquist that fold back below `limit` Hz, against
/// the whole signal, in dB. (What lands up near Nyquist is left out: it
/// is barely audible and the filter takes it off.)
fn aliasDb(osc: *SubOsc, main_freq: f32, limit: f64) f64 {
    const sr = 48000.0;
    var buf: [48000]f32 = undefined;
    const step = main_freq / @as(f32, sr);
    for (0..2400) |_| _ = osc.process(step); // settle
    var total: f64 = 0.0;
    for (&buf) |*v| {
        v.* = osc.process(step);
        total += @as(f64, v.*) * v.*;
    }
    const f = @as(f64, main_freq) * osc.freq_ratio;
    var alias: f64 = 0.0;
    var k: f64 = @ceil(sr / 2.0 / f);
    while (k * f < 40.0 * sr) : (k += 1.0) {
        const folded = @abs(k * f - @round(k * f / sr) * sr);
        if (folded > limit or folded < 20.0) continue;
        var re: f64 = 0.0;
        var im: f64 = 0.0;
        const w = 2.0 * std.math.pi * folded / sr;
        for (buf, 0..) |v, i| {
            const a = w * @as(f64, @floatFromInt(i));
            re += v * @cos(a);
            im += v * @sin(a);
        }
        alias += 2.0 * (re * re + im * im) / buf.len;
    }
    return 10.0 * std.math.log10(@max(alias, 1e-30) / total);
}

test "square and triangle subs do not fold back into the audible range" {
    // A high sub (1061 Hz under a 2122 Hz note): the hard case. The note
    // fills whole cycles in one second, so every folded harmonic sits on
    // its own frequency and the DFT finds it exactly.
    const main_freq: f32 = 2122.0;
    inline for (.{ 2, 1 }) |wf| {
        var clean = SubOsc.init();
        clean.waveform = wf;
        var naive = SubOsc.init();
        naive.waveform = wf;
        naive.blep_scale = 0.0;
        naive.blamp_scale = 0.0;
        const c = aliasDb(&clean, main_freq, 10000.0);
        const n = aliasDb(&naive, main_freq, 10000.0);
        try testing.expect(c < n - 20.0);
        try testing.expect(c < -55.0);
    }
}
