//! Corrections that take the aliasing out of waves with corners.
//!
//! A square jumps and a triangle bends in zero time, so their harmonics go
//! on forever; at 48 kHz everything above 24 kHz folds back down as
//! inharmonic whistles and hiss. PolyBLEP smooths each jump over the two
//! samples around it, PolyBLAMP each bend, with a small polynomial that
//! stands in for the band-limited shape (Valimaki, Pekonen, Nam 2012;
//! Esqueda, Valimaki, Bilbao 2016).
//!
//! `t` is the wave's phase (0..1) right after the jump or bend at phase 0,
//! `dt` the phase step per sample.

/// The jump correction for a jump of +2 at phase 0, from -1 to +1 (scale
/// by half the jump).
pub inline fn blep(t: f32, dt: f32) f32 {
    if (t < dt) {
        const x = t / dt;
        return x + x - x * x - 1.0;
    }
    if (t > 1.0 - dt) {
        const x = (t - 1.0) / dt;
        return x * x + x + x + 1.0;
    }
    return 0.0;
}

/// The bend correction for a slope change of +2 per sample at phase 0
/// (scale by half the change in slope per sample, as `blep` is scaled by
/// half the jump).
pub inline fn blamp(t: f32, dt: f32) f32 {
    if (t < dt) {
        const x = t / dt - 1.0;
        return -x * x * x / 3.0;
    }
    if (t > 1.0 - dt) {
        const x = (t - 1.0) / dt + 1.0;
        return x * x * x / 3.0;
    }
    return 0.0;
}

/// Wraps a phase into 0..1.
pub inline fn wrap(p: f32) f32 {
    return p - @floor(p);
}

const std = @import("std");
const testing = std.testing;

test "corrections are zero away from the corner and continuous at it" {
    const dt: f32 = 0.01;
    try testing.expectEqual(@as(f32, 0.0), blep(0.5, dt));
    try testing.expectEqual(@as(f32, 0.0), blamp(0.5, dt));
    // at the edges of the correction window they fade to zero
    try testing.expectApproxEqAbs(@as(f32, 0.0), blep(dt * 0.9999, dt), 1e-3);
    try testing.expectApproxEqAbs(@as(f32, 0.0), blep(1.0 - dt * 0.9999, dt), 1e-3);
    try testing.expectApproxEqAbs(@as(f32, 0.0), blamp(dt * 0.9999, dt), 1e-3);
    try testing.expectApproxEqAbs(@as(f32, 0.0), blamp(1.0 - dt * 0.9999, dt), 1e-3);
    // right at the jump, half of the step is taken off either side
    try testing.expectApproxEqAbs(@as(f32, -1.0), blep(0.0, dt), 1e-6);
    try testing.expectApproxEqAbs(@as(f32, 1.0), blep(1.0, dt), 1e-6);
}
