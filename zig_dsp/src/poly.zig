const std = @import("std");
const engine = @import("engine.zig");
const Reverb = @import("reverb.zig").StereoReverb;

pub const MAX_VOICES = 8;
/// Level of each voice going into the mix (about -10 dB).
const VOICE_GAIN: f32 = 0.3;
pub const VECTOR_SIZE = engine.VECTOR_SIZE;

pub const PolyEngine = struct {
    voices: [MAX_VOICES]VoiceSlot,
    sample_rate: f32,
    age_counter: u64,
    master_saturation: f32,
    master_makeup_gain: f32,
    reverb: Reverb,

    const VoiceSlot = struct {
        voice: engine.Voice,
        note: u8,
        active: bool,
        age: u64,
    };

    pub fn initInto(self: *PolyEngine, sample_rate: f32) void {
        self.sample_rate = sample_rate;
        self.age_counter = 0;
        self.master_saturation = 1.0;
        self.master_makeup_gain = 0.85;
        self.reverb = Reverb.init();

        for (&self.voices) |*slot| {
            slot.voice.initInto(sample_rate);
            slot.note = 0;
            slot.active = false;
            slot.age = 0;
        }
    }

    pub fn setCutoff(self: *PolyEngine, cutoff: f32) void {
        for (&self.voices) |*slot| slot.voice.setCutoff(cutoff);
    }
    pub fn setResonance(self: *PolyEngine, res: f32) void {
        for (&self.voices) |*slot| slot.voice.setResonance(res);
    }
    pub fn setFilterDrive(self: *PolyEngine, drive: f32) void {
        for (&self.voices) |*slot| slot.voice.setFilterDrive(drive);
    }
    pub fn setFilterType(self: *PolyEngine, filter_type: engine.FilterType) void {
        for (&self.voices) |*slot| slot.voice.setFilterType(filter_type);
    }
    pub fn setLadderResonance(self: *PolyEngine, res: f32) void {
        for (&self.voices) |*slot| slot.voice.setLadderResonance(res);
    }
    pub fn setLadderDrive(self: *PolyEngine, drive: f32) void {
        for (&self.voices) |*slot| slot.voice.setLadderDrive(drive);
    }
    pub fn setShaperDrive(self: *PolyEngine, drive: f32) void {
        for (&self.voices) |*slot| slot.voice.setShaperDrive(drive);
    }
    pub fn setShaperAsymmetry(self: *PolyEngine, asym: f32) void {
        for (&self.voices) |*slot| slot.voice.setShaperAsymmetry(asym);
    }
    pub fn setMorph(self: *PolyEngine, pos: f32) void {
        for (&self.voices) |*slot| slot.voice.setMorph(pos);
    }
    pub fn setLfoRate(self: *PolyEngine, freq: f32) void {
        for (&self.voices) |*slot| slot.voice.setLfoRate(freq);
    }
    pub fn setEnvAmount(self: *PolyEngine, amount: f32) void {
        for (&self.voices) |*slot| slot.voice.setEnvAmount(amount);
    }
    pub fn setMasterSaturation(self: *PolyEngine, drive: f32) void {
        self.master_saturation = std.math.clamp(drive, 1.0, 4.0);
    }
    pub fn setMasterMakeupGain(self: *PolyEngine, gain: f32) void {
        self.master_makeup_gain = std.math.clamp(gain, 0.1, 1.0);
    }

    pub fn setReverbMix(self: *PolyEngine, mix: f32) void {
        self.reverb.mix = std.math.clamp(mix, 0.0, 1.0);
    }
    pub fn setReverbFeedback(self: *PolyEngine, fb: f32) void {
        self.reverb.feedback = std.math.clamp(fb, 0.1, 0.85);
    }
    pub fn setReverbDamp(self: *PolyEngine, damp: f32) void {
        self.reverb.damp = std.math.clamp(damp, 0.1, 0.9);
    }

    pub fn noteOn(self: *PolyEngine, note: u8, velocity: f32) void {
        for (&self.voices) |*slot| {
            if (slot.active and slot.note == note) {
                slot.voice.noteOn(velocity);
                slot.age = self.age_counter;
                self.age_counter += 1;
                return;
            }
        }

        for (&self.voices) |*slot| {
            if (!slot.active) {
                slot.note = note;
                slot.active = true;
                slot.age = self.age_counter;
                self.age_counter += 1;
                slot.voice.startNote(midiToFreq(note), velocity);
                return;
            }
        }

        // All voices busy: take the oldest one that is already fading out
        // (released), and only if none is, the oldest held note. The stolen
        // voice fades out over a few ms before the new note starts.
        var best_idx: usize = 0;
        var best_released = false;
        var best_age: u64 = std.math.maxInt(u64);
        for (&self.voices, 0..) |*slot, i| {
            const released = slot.voice.env.state == .release;
            if ((released and !best_released) or (released == best_released and slot.age < best_age)) {
                best_idx = i;
                best_released = released;
                best_age = slot.age;
            }
        }

        const steal_slot = &self.voices[best_idx];
        steal_slot.note = note;
        steal_slot.active = true;
        steal_slot.age = self.age_counter;
        self.age_counter += 1;
        steal_slot.voice.startNote(midiToFreq(note), velocity);
    }

    pub fn noteOff(self: *PolyEngine, note: u8) void {
        for (&self.voices) |*slot| {
            if (slot.active and slot.note == note) {
                slot.voice.noteOff();
            }
        }
    }

    pub fn processBlock(self: *PolyEngine, out_interleaved: []f32) void {
        var mono_sum: [VECTOR_SIZE]f32 = undefined;
        @memset(&mono_sum, 0.0);

        var temp_buffer: [VECTOR_SIZE]f32 = undefined;

        for (&self.voices) |*slot| {
            if (!slot.active) continue;

            slot.voice.processBlock(&temp_buffer);

            if (slot.voice.isIdle()) {
                slot.active = false;
                continue;
            }

            inline for (0..VECTOR_SIZE) |i| {
                mono_sum[i] += temp_buffer[i];
            }
        }

        // Headroom: one voice now plays at full level (before the oscillator
        // and shaper fixes it came out ~30 dB quieter), so scale voices down
        // before they are summed and saturated.
        // The echo/reverb runs before the master saturation, so its tail is
        // bounded by the same tanh and the output never passes
        // +/- master_makeup_gain.
        inline for (0..VECTOR_SIZE) |i| {
            const mono_in = mono_sum[i] * VOICE_GAIN;
            const stereo = self.reverb.process(mono_in, mono_in);
            out_interleaved[i * 2] = std.math.tanh(stereo[0] * self.master_saturation) * self.master_makeup_gain;
            out_interleaved[i * 2 + 1] = std.math.tanh(stereo[1] * self.master_saturation) * self.master_makeup_gain;
        }
    }

    fn midiToFreq(note: u8) f32 {
        const midi_float = @as(f32, @floatFromInt(note));
        return 440.0 * std.math.exp2((midi_float - 69.0) / 12.0);
    }
};

const testing = std.testing;

fn maxJump(buf: []const f32, prev: *f32) f32 {
    var m: f32 = 0.0;
    var i: usize = 0;
    while (i < buf.len) : (i += 2) {
        m = @max(m, @abs(buf[i] - prev.*));
        prev.* = buf[i];
    }
    return m;
}

test "a 9th note and fast repeats do not cut a voice off mid-wave" {
    const synth = try testing.allocator.create(PolyEngine);
    defer testing.allocator.destroy(synth);
    synth.initInto(48000.0);
    synth.setReverbMix(0.0);
    synth.setCutoff(400.0);
    for (&synth.voices) |*slot| {
        slot.voice.env.setSustain(1.0);
        slot.voice.env.setRelease(2.0);
    }
    var buf: [VECTOR_SIZE * 2]f32 = undefined;
    var prev: f32 = 0.0;
    // Low notes through a 400 Hz filter: a smooth wave, so any big step
    // between two samples can only come from a voice being cut.
    for (0..8) |k| synth.noteOn(@intCast(36 + k), 1.0);
    var steady: f32 = 0.0;
    for (0..1200) |_| {
        synth.processBlock(&buf);
        steady = @max(steady, maxJump(&buf, &prev));
    }
    var after: f32 = 0.0;
    for (0..12) |k| {
        synth.noteOn(@intCast(48 + k), 1.0); // steals
        synth.noteOn(@intCast(36 + (k % 8)), 1.0); // retrigger
        for (0..60) |_| {
            synth.processBlock(&buf);
            after = @max(after, maxJump(&buf, &prev));
        }
    }
    try testing.expect(after < steady * 1.5 + 0.01);
}
