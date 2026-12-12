const std = @import("std");

const MAX_DELAY = 16384;

/// A dying tail turns into denormal numbers after a while of silence, and
/// those are many times slower for the CPU (heard as crackle). Anything this
/// small (below -300 dB) is set to exact zero.
inline fn flush(x: f32) f32 {
    return if (@abs(x) < 1.0e-15) 0.0 else x;
}

pub const StereoReverb = struct {
    delay_l: [MAX_DELAY]f32 = undefined,
    delay_r: [MAX_DELAY]f32 = undefined,
    idx_l: usize = 0,
    idx_r: usize = 0,

    mix: f32,
    feedback: f32, // 0.0 - 0.85
    damp: f32, // 0.0 - 1.0

    lp_state_l: f32 = 0.0,
    lp_state_r: f32 = 0.0,

    pub fn init() StereoReverb {
        var rev = StereoReverb{
            .mix = 0.3,
            .feedback = 0.6,
            .damp = 0.5,
            .delay_l = undefined,
            .delay_r = undefined,
            .idx_l = 0,
            .idx_r = 0,
            .lp_state_l = 0.0,
            .lp_state_r = 0.0,
        };

        @memset(&rev.delay_l, 0.0);
        @memset(&rev.delay_r, 0.0);
        return rev;
    }

    pub fn process(self: *StereoReverb, in_l: f32, in_r: f32) struct { f32, f32 } {
        const out_l = self.delay_l[self.idx_l];
        const out_r = self.delay_r[self.idx_r];

        self.lp_state_l = flush(out_l * self.damp + self.lp_state_l * (1.0 - self.damp));
        self.lp_state_r = flush(out_r * self.damp + self.lp_state_r * (1.0 - self.damp));

        self.delay_l[self.idx_l] = flush(in_l + self.lp_state_l * self.feedback);
        self.delay_r[self.idx_r] = flush(in_r + self.lp_state_r * self.feedback);

        self.idx_l = (self.idx_l + 1) % MAX_DELAY;
        self.idx_r = (self.idx_r + 1) % MAX_DELAY;

        const final_l = in_l * (1.0 - self.mix) + out_l * self.mix;
        const final_r = in_r * (1.0 - self.mix) + out_r * self.mix;

        return .{ final_l, final_r };
    }
};

test "tail goes to exact zero in silence (no denormals)" {
    var rev = StereoReverb.init();
    rev.feedback = 0.85;
    _ = rev.process(1.0, 1.0);
    for (0..48000 * 120) |_| _ = rev.process(0.0, 0.0);
    for (rev.delay_l) |v| try std.testing.expect(v == 0.0);
    try std.testing.expect(rev.lp_state_l == 0.0 and rev.lp_state_r == 0.0);
}
