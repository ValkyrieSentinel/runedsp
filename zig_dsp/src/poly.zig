const std = @import("std");
const engine = @import("engine.zig");
const Reverb = @import("reverb.zig").StereoReverb;
const DcBlocker = @import("dc_blocker.zig").DcBlocker;

/// Where the synth's DC blocker sits: far below any note (the lowest piano
/// key is 27.5 Hz), high enough to settle in a fraction of a second.
const DC_CUTOFF_HZ: f32 = 5.0;

pub const MAX_VOICES = 8;
/// Level of each voice going into the mix (about -10 dB).
const VOICE_GAIN: f32 = 0.3;
pub const VECTOR_SIZE = engine.VECTOR_SIZE;
/// Keys a mono voice remembers, to fall back to when the top one is let go.
const MAX_HELD = 32;
/// LFO sync choices in beats per cycle; 0 runs free at the LFO rate.
pub const LFO_SYNC_BEATS = [_]f64{ 0.0, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0 };

pub const VoiceMode = enum(u8) {
    poly,
    /// One voice; every new key starts a new attack.
    mono,
    /// One voice; a key played while another is held only moves the pitch
    /// (and glides there), like a slide.
    legato,
};

pub const PolyEngine = struct {
    voices: [MAX_VOICES]VoiceSlot,
    sample_rate: f32,
    age_counter: u64,
    master_saturation: f32,
    master_makeup_gain: f32,
    reverb: Reverb,
    /// Takes any offset off the summed voices before the echo and the master
    /// saturation (an asymmetric shaper leaves some on every note's start and
    /// end; under a hard drive it was a thump and a lopsided saturation).
    dc_l: DcBlocker,
    dc_r: DcBlocker,

    voice_mode: VoiceMode,
    glide_time: f32,
    /// The pitch of the last note played, for glide to start from (0: none).
    last_freq: f32,
    held: [MAX_HELD]u8,
    held_count: usize,

    lfo_rate: f32,
    lfo_sync_beats: f64,
    /// Tempo, and the song position in beats at the start of the next vector
    /// (negative while the song is stopped).
    bpm: f64,
    beat: f64,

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
        self.dc_l = DcBlocker.init(DC_CUTOFF_HZ, sample_rate);
        self.dc_r = DcBlocker.init(DC_CUTOFF_HZ, sample_rate);
        self.voice_mode = .poly;
        self.glide_time = 0.0;
        self.last_freq = 0.0;
        self.held = [_]u8{0} ** MAX_HELD;
        self.held_count = 0;
        self.lfo_rate = 1.0;
        self.lfo_sync_beats = 0.0;
        self.bpm = 120.0;
        self.beat = -1.0;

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
        if (!std.math.isFinite(freq)) return;
        self.lfo_rate = freq;
        self.updateLfoRate();
    }
    pub fn setLfoShape(self: *PolyEngine, shape: u8) void {
        const sh: @import("lfo.zig").LfoShape = switch (shape) {
            1 => .triangle,
            2 => .square,
            3 => .saw,
            4 => .random,
            else => .sine,
        };
        for (&self.voices) |*slot| slot.voice.setLfoShape(sh);
    }
    /// 0 runs free; 1.. pick a note length from `LFO_SYNC_BEATS`.
    pub fn setLfoSync(self: *PolyEngine, choice: u8) void {
        self.lfo_sync_beats = LFO_SYNC_BEATS[@min(choice, LFO_SYNC_BEATS.len - 1)];
        self.updateLfoRate();
    }
    /// The tempo and where the song is, in beats (negative when stopped).
    pub fn setClock(self: *PolyEngine, bpm: f64, beat: f64) void {
        if (std.math.isFinite(bpm) and bpm > 0.0) self.bpm = std.math.clamp(bpm, 20.0, 999.0);
        self.beat = if (std.math.isFinite(beat)) beat else -1.0;
        self.updateLfoRate();
    }
    fn updateLfoRate(self: *PolyEngine) void {
        const hz: f32 = if (self.lfo_sync_beats > 0.0)
            @floatCast(self.bpm / 60.0 / self.lfo_sync_beats)
        else
            self.lfo_rate;
        for (&self.voices) |*slot| slot.voice.setLfoRate(hz);
    }
    pub fn setLfoFade(self: *PolyEngine, seconds: f32) void {
        for (&self.voices) |*slot| slot.voice.setLfoFade(seconds);
    }
    pub fn setLfoToCutoff(self: *PolyEngine, octaves: f32) void {
        for (&self.voices) |*slot| slot.voice.setLfoToCutoff(octaves);
    }
    pub fn setLfoToPitch(self: *PolyEngine, semitones: f32) void {
        for (&self.voices) |*slot| slot.voice.setLfoToPitch(semitones);
    }
    pub fn setLfoToMorph(self: *PolyEngine, steps: f32) void {
        for (&self.voices) |*slot| slot.voice.setLfoToMorph(steps);
    }
    pub fn setUnison(self: *PolyEngine, count: u8) void {
        for (&self.voices) |*slot| slot.voice.setUnison(count);
    }
    pub fn setUnisonDetune(self: *PolyEngine, cents: f32) void {
        for (&self.voices) |*slot| slot.voice.setUnisonDetune(cents);
    }
    pub fn setUnisonSpread(self: *PolyEngine, spread: f32) void {
        for (&self.voices) |*slot| slot.voice.setUnisonSpread(spread);
    }
    pub fn setNoise(self: *PolyEngine, level: f32) void {
        for (&self.voices) |*slot| slot.voice.setNoise(level);
    }
    pub fn setGlide(self: *PolyEngine, seconds: f32) void {
        if (!std.math.isFinite(seconds)) return;
        self.glide_time = std.math.clamp(seconds, 0.0, 5.0);
        for (&self.voices) |*slot| slot.voice.setGlide(self.glide_time);
    }
    /// Switching between poly and mono lets every sounding note go, so no
    /// voice is left hanging with no key to end it.
    pub fn setVoiceMode(self: *PolyEngine, mode: u8) void {
        const m: VoiceMode = switch (mode) {
            1 => .mono,
            2 => .legato,
            else => .poly,
        };
        if (m == self.voice_mode) return;
        const was_poly = self.voice_mode == .poly;
        self.voice_mode = m;
        if (was_poly or m == .poly) {
            for (&self.voices) |*slot| {
                if (slot.active) slot.voice.noteOff();
            }
            self.held_count = 0;
        }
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

    /// Where a new note's pitch starts: the last note's pitch when glide is
    /// on, else the note itself.
    fn glideFrom(self: *PolyEngine, freq: f32) f32 {
        return if (self.glide_time > 0.0 and self.last_freq > 0.0) self.last_freq else freq;
    }

    pub fn noteOn(self: *PolyEngine, note: u8, velocity: f32) void {
        if (self.voice_mode != .poly) return self.monoNoteOn(note, velocity);
        const freq = midiToFreq(note);
        const from = self.glideFrom(freq);
        self.last_freq = freq;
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
                slot.voice.startNote(from, freq, velocity);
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
        steal_slot.voice.startNote(from, freq, velocity);
    }

    fn monoNoteOn(self: *PolyEngine, note: u8, velocity: f32) void {
        // newest key on top of the stack
        self.removeHeld(note);
        if (self.held_count == MAX_HELD) {
            std.mem.copyForwards(u8, self.held[0 .. MAX_HELD - 1], self.held[1..MAX_HELD]);
            self.held_count -= 1;
        }
        self.held[self.held_count] = note;
        self.held_count += 1;

        const freq = midiToFreq(note);
        const slot = &self.voices[0];
        const v = &slot.voice;
        const overlap = self.held_count > 1;
        if (!slot.active or v.isIdle()) {
            // From silence: mono glides from the last note, legato never
            // does (a slide needs a held note to slide from).
            const from = if (self.voice_mode == .mono) self.glideFrom(freq) else freq;
            v.startNote(from, freq, velocity);
        } else if (self.voice_mode == .legato and overlap) {
            v.legatoTo(freq);
        } else {
            v.retrigger(freq, velocity, self.voice_mode == .mono or overlap);
        }
        slot.active = true;
        slot.note = note;
        slot.age = self.age_counter;
        self.age_counter += 1;
        self.last_freq = freq;
    }

    fn monoNoteOff(self: *PolyEngine, note: u8) void {
        self.removeHeld(note);
        const slot = &self.voices[0];
        if (!slot.active or slot.note != note) return;
        if (self.held_count > 0) {
            // back to the key still held, without a new attack
            const top = self.held[self.held_count - 1];
            slot.note = top;
            const freq = midiToFreq(top);
            slot.voice.legatoTo(freq);
            self.last_freq = freq;
        } else {
            slot.voice.noteOff();
        }
    }

    fn removeHeld(self: *PolyEngine, note: u8) void {
        var j: usize = 0;
        for (self.held[0..self.held_count]) |n| {
            if (n != note) {
                self.held[j] = n;
                j += 1;
            }
        }
        self.held_count = j;
    }

    pub fn noteOff(self: *PolyEngine, note: u8) void {
        if (self.voice_mode != .poly) return self.monoNoteOff(note);
        for (&self.voices) |*slot| {
            if (slot.active and slot.note == note) {
                slot.voice.noteOff();
            }
        }
    }

    pub fn processBlock(self: *PolyEngine, out_interleaved: []f32) void {
        var sum_l: [VECTOR_SIZE]f32 = [_]f32{0.0} ** VECTOR_SIZE;
        var sum_r: [VECTOR_SIZE]f32 = [_]f32{0.0} ** VECTOR_SIZE;
        var temp_l: [VECTOR_SIZE]f32 = undefined;
        var temp_r: [VECTOR_SIZE]f32 = undefined;

        // A synced LFO follows the song while it plays: every voice sits at
        // the same point of the cycle, so the movement lands on the beat.
        const synced = self.lfo_sync_beats > 0.0 and self.beat >= 0.0;
        const lfo_phase = if (synced) self.beat / self.lfo_sync_beats else 0.0;

        for (&self.voices) |*slot| {
            if (!slot.active) continue;
            if (synced) slot.voice.synth_lfo.setPhase(lfo_phase);

            slot.voice.processBlock(&temp_l, &temp_r);

            if (slot.voice.isIdle()) {
                slot.active = false;
                continue;
            }

            inline for (0..VECTOR_SIZE) |i| {
                sum_l[i] += temp_l[i];
                sum_r[i] += temp_r[i];
            }
        }
        if (self.beat >= 0.0) {
            self.beat += self.bpm / 60.0 * @as(f64, VECTOR_SIZE) / @as(f64, self.sample_rate);
        }

        // Headroom: one voice now plays at full level (before the oscillator
        // and shaper fixes it came out ~30 dB quieter), so scale voices down
        // before they are summed and saturated.
        // The echo/reverb runs before the master saturation, so its tail is
        // bounded by the same tanh and the output never passes
        // +/- master_makeup_gain.
        inline for (0..VECTOR_SIZE) |i| {
            const l = self.dc_l.process(sum_l[i] * VOICE_GAIN);
            const r = self.dc_r.process(sum_r[i] * VOICE_GAIN);
            const stereo = self.reverb.process(l, r);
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

fn newTestEngine() !*PolyEngine {
    const synth = try testing.allocator.create(PolyEngine);
    synth.initInto(48000.0);
    synth.setReverbMix(0.0);
    for (&synth.voices) |*slot| {
        slot.voice.env.setAttack(0.005);
        slot.voice.env.setDecay(0.01);
        slot.voice.env.setSustain(0.8);
        slot.voice.env.setRelease(0.2);
    }
    return synth;
}

fn run(synth: *PolyEngine, seconds: f32) void {
    var buf: [VECTOR_SIZE * 2]f32 = undefined;
    const vectors: usize = @intFromFloat(seconds * synth.sample_rate / @as(f32, VECTOR_SIZE));
    for (0..vectors) |_| synth.processBlock(&buf);
}

fn noteOf(freq: f32) f32 {
    return 69.0 + 12.0 * std.math.log2(freq / 440.0);
}

test "legato glides to the new key without a new attack" {
    const synth = try newTestEngine();
    defer testing.allocator.destroy(synth);
    synth.setVoiceMode(2);
    synth.setGlide(0.1);
    synth.noteOn(48, 1.0);
    run(synth, 0.1);
    const v = &synth.voices[0].voice;
    try testing.expectEqual(.sustain, v.env.state);
    synth.noteOn(60, 1.0);
    run(synth, 0.05);
    // halfway through the glide, and the envelope never restarted
    const mid = noteOf(v.base_freq);
    try testing.expect(mid > 52.0 and mid < 56.0);
    try testing.expectEqual(.sustain, v.env.state);
    run(synth, 0.06);
    try testing.expectApproxEqAbs(@as(f32, 60.0), noteOf(v.base_freq), 0.01);
    // only one voice ever plays
    for (synth.voices[1..]) |slot| try testing.expect(!slot.active);
}

test "mono starts a new attack for every key" {
    const synth = try newTestEngine();
    defer testing.allocator.destroy(synth);
    synth.setVoiceMode(1);
    synth.noteOn(48, 1.0);
    run(synth, 0.1);
    const v = &synth.voices[0].voice;
    try testing.expectEqual(.sustain, v.env.state);
    synth.noteOn(60, 1.0);
    try testing.expectEqual(.attack, v.env.state);
    // no glide set: the pitch jumps
    run(synth, 0.001);
    try testing.expectApproxEqAbs(@as(f32, 60.0), noteOf(v.base_freq), 0.01);
}

test "letting go of the top key goes back to the one still held" {
    const synth = try newTestEngine();
    defer testing.allocator.destroy(synth);
    synth.setVoiceMode(2);
    synth.noteOn(48, 1.0);
    synth.noteOn(55, 1.0);
    synth.noteOn(60, 1.0);
    run(synth, 0.05);
    const v = &synth.voices[0].voice;
    synth.noteOff(60);
    run(synth, 0.01);
    try testing.expectApproxEqAbs(@as(f32, 55.0), noteOf(v.base_freq), 0.01);
    try testing.expectEqual(.sustain, v.env.state);
    // a key that is not sounding changes nothing
    synth.noteOff(48);
    run(synth, 0.01);
    try testing.expectEqual(.sustain, v.env.state);
    synth.noteOff(55);
    try testing.expectEqual(.release, v.env.state);
}

test "a synced LFO follows the song position" {
    const synth = try newTestEngine();
    defer testing.allocator.destroy(synth);
    synth.setLfoSync(4); // one cycle every 2 beats
    synth.setClock(120.0, 1.0); // half a cycle in
    synth.noteOn(60, 1.0);
    var buf: [VECTOR_SIZE * 2]f32 = undefined;
    synth.processBlock(&buf);
    const lfo = &synth.voices[0].voice.synth_lfo;
    // 1 Hz at 120 bpm; the phase was set to 0.5, then moved one vector on
    try testing.expectApproxEqAbs(@as(f64, 0.5 + 8.0 / 48000.0), lfo.phase, 1e-6);
    // one second later the song is at beat 3: half a cycle again
    run(synth, 1.0);
    synth.processBlock(&buf);
    try testing.expectApproxEqAbs(@as(f64, 0.5), lfo.phase, 1e-3);
}

test "unison, noise and LFO on everything stay finite and click-free" {
    const synth = try newTestEngine();
    defer testing.allocator.destroy(synth);
    synth.setCutoff(900.0);
    synth.setUnison(7);
    synth.setUnisonDetune(40.0);
    synth.setNoise(0.2);
    synth.setLfoRate(5.0);
    synth.setLfoToCutoff(2.0);
    synth.setLfoToPitch(0.5);
    synth.setLfoToMorph(4.0);
    var buf: [VECTOR_SIZE * 2]f32 = undefined;
    var peak: f32 = 0.0;
    var side: f32 = 0.0;
    for (0..4) |k| synth.noteOn(@intCast(45 + 7 * k), 1.0);
    for (0..6000) |_| {
        synth.processBlock(&buf);
        var i: usize = 0;
        while (i < buf.len) : (i += 2) {
            try testing.expect(std.math.isFinite(buf[i]) and std.math.isFinite(buf[i + 1]));
            peak = @max(peak, @max(@abs(buf[i]), @abs(buf[i + 1])));
            side = @max(side, @abs(buf[i] - buf[i + 1]));
        }
    }
    try testing.expect(peak > 0.05 and peak <= 0.85);
    // seven copies spread across the stereo field
    try testing.expect(side > 0.01);
}

test "no offset at the output, even under a hard asymmetric drive" {
    const synth = try newTestEngine();
    defer testing.allocator.destroy(synth);
    synth.setShaperDrive(12.0);
    synth.setShaperAsymmetry(0.5);
    synth.setCutoff(900.0);
    synth.setMorph(8.0);
    var buf: [VECTOR_SIZE * 2]f32 = undefined;
    var sum: f64 = 0.0;
    var count: usize = 0;
    // Two seconds of bass notes, each held a beat; measure the second.
    for (0..8) |k| {
        synth.noteOn(@intCast(33 + (k % 4) * 5), 1.0);
        for (0..1500) |b| {
            if (b == 1200) synth.noteOff(@intCast(33 + (k % 4) * 5));
            synth.processBlock(&buf);
            if (k >= 4) {
                var i: usize = 0;
                while (i < buf.len) : (i += 2) sum += buf[i];
                count += VECTOR_SIZE;
            }
        }
    }
    const mean = sum / @as(f64, @floatFromInt(count));
    // (Without the blocker this came to about 1.2e-4.)
    try testing.expect(@abs(mean) < 6e-5);
}
