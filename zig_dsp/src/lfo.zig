const std = @import("std");

pub const LfoShape = enum(u8) {
    sine,
    triangle,
    square,
    saw,
    /// A new random level once per cycle (sample and hold).
    random,
};

/// A low-frequency oscillator read once per vector (control rate): the
/// synth only needs it for pitch, cutoff and morph, which all glide anyway.
///
/// It runs from a phase (0..1), so it can be restarted for each note or
/// locked to the song position when synced to the tempo.
pub const Lfo = struct {
    sample_rate: f32,
    frequency: f32,
    phase: f64,
    phase_increment: f64,
    shape: LfoShape,
    /// The level the random shape holds for the current cycle.
    held: f32,
    rng: u32,

    pub fn init(sample_rate: f32) Lfo {
        var lfo = Lfo{
            .sample_rate = sample_rate,
            .frequency = 1.0,
            .phase = 0.0,
            .phase_increment = 0.0,
            .shape = .sine,
            .held = 0.0,
            .rng = 0x2545_F491,
        };
        lfo.updateIncrement();
        return lfo;
    }

    pub fn setFrequency(self: *Lfo, freq: f32) void {
        if (!std.math.isFinite(freq)) return;
        self.frequency = std.math.clamp(freq, 0.01, 40.0);
        self.updateIncrement();
    }

    pub fn setShape(self: *Lfo, shape: LfoShape) void {
        self.shape = shape;
    }

    /// Starts a cycle from the top of the wave (phase 0).
    pub fn reset(self: *Lfo) void {
        self.phase = 0.0;
        self.held = self.nextRandom();
    }

    /// Jumps to a phase (0..1), as when following the song position. A jump
    /// into a new cycle draws a new random level.
    pub fn setPhase(self: *Lfo, phase: f64) void {
        if (!std.math.isFinite(phase)) return;
        const p = phase - @floor(phase);
        if (p < self.phase - 0.5) self.held = self.nextRandom();
        self.phase = p;
    }

    fn updateIncrement(self: *Lfo) void {
        self.phase_increment = @as(f64, self.frequency) / @as(f64, self.sample_rate);
    }

    fn nextRandom(self: *Lfo) f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        return (@as(f32, @floatFromInt(self.rng >> 8)) / 8388608.0) - 1.0;
    }

    /// The value at the current phase, -1..1. Sine, triangle and saw start
    /// their cycle at 0 and rise, and the square sits at +1, so a vibrato or
    /// a filter sweep starts from the note itself.
    pub fn value(self: *const Lfo) f32 {
        const p: f32 = @floatCast(self.phase);
        return switch (self.shape) {
            .sine => @sin(p * std.math.tau),
            .triangle => if (p < 0.25) 4.0 * p else if (p < 0.75) 2.0 - 4.0 * p else 4.0 * p - 4.0,
            .square => if (p < 0.5) 1.0 else -1.0,
            .saw => if (p < 0.5) 2.0 * p else 2.0 * p - 2.0,
            .random => self.held,
        };
    }

    /// Moves the phase on by `samples` samples.
    pub fn advance(self: *Lfo, samples: f32) void {
        self.phase += self.phase_increment * @as(f64, samples);
        if (self.phase >= 1.0) {
            self.phase -= @floor(self.phase);
            self.held = self.nextRandom();
        }
    }

    /// One sample's value, then a step on.
    pub fn process(self: *Lfo) f32 {
        const v = self.value();
        self.advance(1.0);
        return v;
    }
};

const testing = std.testing;

test "every shape stays in -1..1 and the sine, triangle and saw start from zero" {
    var l = Lfo.init(48000.0);
    l.setFrequency(5.0);
    for ([_]LfoShape{ .sine, .triangle, .square, .saw, .random }) |shape| {
        l.setShape(shape);
        l.reset();
        if (shape == .sine or shape == .triangle or shape == .saw) {
            try testing.expectApproxEqAbs(@as(f32, 0.0), l.value(), 1e-6);
        }
        for (0..48000) |_| {
            const v = l.process();
            try testing.expect(v >= -1.0 and v <= 1.0);
        }
    }
}

test "one cycle takes 1 / frequency seconds" {
    var l = Lfo.init(48000.0);
    l.setFrequency(4.0);
    l.reset();
    var wraps: usize = 0;
    var last = l.phase;
    for (0..48001) |_| {
        l.advance(1.0);
        if (l.phase < last) wraps += 1;
        last = l.phase;
    }
    try testing.expectEqual(@as(usize, 4), wraps);
}

test "the random shape holds one level per cycle and changes between cycles" {
    var l = Lfo.init(1000.0);
    l.setFrequency(10.0); // 100 samples a cycle
    l.setShape(.random);
    l.reset();
    var changes: usize = 0;
    var last = l.value();
    for (0..1001) |_| {
        l.advance(1.0);
        if (l.value() != last) changes += 1;
        last = l.value();
    }
    try testing.expectEqual(@as(usize, 10), changes);
}
