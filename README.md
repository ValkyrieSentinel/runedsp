# RuneDSP

> ⚠️ **STATUS: ACTIVE DEVELOPMENT**  
> This project is under active development. Things work, things break, I'm learning. Expect rough edges.

A polyphonic synthesizer engine I'm building in Rust + Zig. It runs as a CLAP/VST3 plugin inside DAWs like Reaper.

---

## What it does

You send it MIDI notes, it gives you sound. Under the hood it's doing SIMD-vectorized DSP (8 samples at a time), polyphonic voice management, filtering, shaping, chorus, sub-oscillator, and a basic stereo reverb.

I started this because I wanted to understand how synthesizers actually work — not just turn knobs in Serum, but write the math myself. Then it got out of hand and now it's a real plugin.

This repository is the sound only: the Zig engine, the effects, a Rust library around them and the plugin. The small DAW that uses it, mini-daw, lives in its own repository, [ValkyrieSentinel/mini-daw](https://github.com/ValkyrieSentinel/mini-daw).

---

## What works right now

- **8-voice polyphony** with voice stealing
- **Wavetable oscillator** with morph between 16 waveforms, band-limited per octave up to the top of the hearing range
- **TPT state-variable filter** (lowpass/bandpass/highpass)
- **Moog-style 4-pole ladder filter** (ZDF, input saturation, self-oscillates at max resonance)
- **Asymmetric waveshaper** for distortion, anti-aliased (first-order ADAA)
- **ADSR envelope** with multiple curve shapes
- **Unison**: 1 to 7 detuned copies per voice, spread across the stereo field
- **Voice modes**: poly, mono and legato, with glide between notes
- **LFO** with five shapes and fade-in, to cutoff, pitch and wavetable morph, free or synced to the song
- **Noise** in the voice before the filter
- **Stereo chorus** with filter and feedback
- **Sub-oscillator** (-1 or -2 octaves), square and triangle anti-aliased with PolyBLEP / PolyBLAMP
- **De-click**: every note's start and end is rounded off over about a millisecond, and a DC blocker keeps the output centred
- **Stereo reverb** with damping
- **Rust ↔ Zig FFI** via nih-plug
- **Effects** as a library: EQ, compressor, delay, drive, crush, chorus, flanger, phaser, auto-filter, tremolo, tape, reverb
- **Clean-sound building blocks**: oversampling, true-peak look-ahead limiter, EBU R128 loudness, dither, denormals flushed to zero
- **Stable C interface** (`include/runedsp.h`) with a version number and the latency a host needs for delay compensation

---

## What's still broken

- The filters' own drive (SVF and ladder) still shapes one sample at a time, so a hard filter drive on bright high notes can alias a little
- Reverb is naive (single delay line)
- No modulation matrix
- No GUI for the plugin itself yet
- JACK sometimes hangs
- Probably memory leaks

---

## Why Rust + Zig

Rust handles plugin lifecycle and MIDI. Zig handles the hot DSP loop with SIMD. FFI is plain C functions.

---

## How to build

Needs Rust and Zig 0.14 (`zig` on PATH, or set `ZIG` to its path).

```bash
git clone https://github.com/ValkyrieSentinel/runedsp.git
cd runedsp
cargo build --release -p runedsp-plugin
cp target/release/librunedsp.so ~/.clap/runedsp.clap
chmod +x ~/.clap/runedsp.clap
cargo test --workspace
```

---

## Layout

- `zig_dsp/`: the engine in Zig (voices, oscillators, filters, envelopes, chorus, sub, reverb)
- `include/runedsp.h`: its C interface, for hosts in any language
- `crates/runedsp-sys`: builds `zig_dsp` and declares the same C functions for Rust
- `crates/runedsp`: the library a Rust host uses: `Synth`, `params` (parameters and presets), `fx` (effects), `dsp` (limiter, loudness, oversampling, dither, FTZ/DAZ), the `Processor` trait with `latency_samples()` and `reset()`
- `plugin/`: the CLAP/VST3 plugin (nih-plug)

A host depends on the library by git tag:

```toml
runedsp = { git = "https://github.com/ValkyrieSentinel/runedsp", tag = "v0.2.0" }
```

`runedsp_abi_version()` goes up when a C function changes or is removed (adding one keeps it); `Synth::new` refuses an engine of another version. The crate version goes up with any change a host has to follow. Without its default feature `synth` the crate is pure Rust (parameters, effects, dsp) and needs no Zig.

---

## Architecture

```text
Reaper → Rust (nih-plug) → Zig (lib.zig) → Zig (poly.zig) → Zig (engine.zig) → Speakers
Rust host (mini-daw) → runedsp crate → Zig (lib.zig) → Speakers
```

---

## What's next

1. FDN reverb
2. Modulation matrix
3. egui GUI for the plugin

---

## License

MIT.

---


