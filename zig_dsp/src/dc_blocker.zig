const std = @import("std");

/// Below this a value is set to exact zero, so a dying tail never turns
/// into denormal numbers (many times slower for the CPU).
const FLUSH: f32 = 1.0e-15;

/// A one-pole high-pass at a few hertz: takes off any steady offset (DC) and
/// slow drift below hearing, and leaves everything audible alone.
///
/// An offset is not heard by itself, but it eats headroom, makes the master
/// saturation lopsided, and a note that starts or stops with an offset under
/// it thumps.
pub const DcBlocker = struct {
    pole: f32,
    x1: f32 = 0.0,
    y1: f32 = 0.0,

    /// `cutoff` in Hz: where the blocker is 3 dB down.
    pub fn init(cutoff: f32, sample_rate: f32) DcBlocker {
        return .{ .pole = @exp(-2.0 * std.math.pi * cutoff / sample_rate) };
    }

    pub inline fn process(self: *DcBlocker, x: f32) f32 {
        const y = x - self.x1 + self.pole * self.y1;
        self.x1 = x;
        self.y1 = if (@abs(y) < FLUSH) 0.0 else y;
        return self.y1;
    }

    pub fn reset(self: *DcBlocker) void {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
};

const testing = std.testing;

test "takes the offset off and keeps the bass" {
    const sr: f32 = 48000.0;
    var dc = DcBlocker.init(10.0, sr);
    var sum: f64 = 0.0;
    var in_sq: f64 = 0.0;
    var out_sq: f64 = 0.0;
    const n: usize = 48000 * 2;
    for (0..n) |i| {
        const t = @as(f32, @floatFromInt(i)) / sr;
        // a 41 Hz bass note sitting on an offset of 0.3
        const s = 0.5 * @sin(2.0 * std.math.pi * 41.0 * t);
        const y = dc.process(s + 0.3);
        if (i >= n / 2) {
            sum += y;
            in_sq += s * s;
            out_sq += y * y;
        }
    }
    const mean = sum / @as(f64, @floatFromInt(n / 2));
    try testing.expect(@abs(mean) < 1e-4);
    // 41 Hz comes through within 0.3 dB
    try testing.expect(out_sq / in_sq > 0.93);
}

test "silence after a tail is exact zero" {
    var dc = DcBlocker.init(10.0, 48000.0);
    _ = dc.process(1.0);
    for (0..48000 * 5) |_| _ = dc.process(0.0);
    try testing.expectEqual(@as(f32, 0.0), dc.y1);
}
