# RuneDSP

> ⚠️ **STATUS: ACTIVE DEVELOPMENT**  
> This project is under active development. Things work, things break, I'm learning. Expect rough edges.

A polyphonic synthesizer engine I'm building in Rust + Zig. It runs as a CLAP/VST3 plugin inside DAWs like Reaper.

---

## What it does

You send it MIDI notes, it gives you sound. Under the hood it's doing SIMD-vectorized DSP (8 samples at a time), polyphonic voice management, filtering, shaping, chorus, sub-oscillator, and a basic stereo reverb.

I started this because I wanted to understand how synthesizers actually work — not just turn knobs in Serum, but write the math myself. Then it got out of hand and now it's a real plugin.

It also has a small DAW of its own, [mini-daw](mini-daw/README.md), with the synth built in and a light window to make songs in.

---

## What works right now

- **8-voice polyphony** with voice stealing
- **Wavetable oscillator** with morph between 16 waveforms
- **TPT state-variable filter** (lowpass/bandpass/highpass)
- **Moog-style 4-pole ladder filter** (ZDF, input saturation, self-oscillates at max resonance)
- **Asymmetric waveshaper** for distortion
- **ADSR envelope** with multiple curve shapes
- **LFO** modulating wavetable morph
- **Stereo chorus** with filter and feedback
- **Sub-oscillator** (-1 or -2 octaves)
- **Stereo reverb** with damping
- **Rust ↔ Zig FFI** via nih-plug
- **mini-daw**: a small DAW with the synth built in, JACK output, effects, projects and export, and a light window (egui): arrange view with clips, piano roll, mixer, synth knobs, an on-screen keyboard and a page to write notes and sounds as code

---

## What's still broken

- No anti-aliasing (high notes alias)
- Reverb is naive (single delay line)
- No unison/detune
- No modulation matrix
- No GUI for the plugin itself yet (mini-daw has its own window)
- JACK sometimes hangs
- Probably memory leaks

---

## Why Rust + Zig

Rust handles plugin lifecycle and MIDI. Zig handles the hot DSP loop with SIMD. FFI is plain C functions.

---

## How to build

```bash
git clone https://github.com/ValkyrieSentinel/runedsp.git
cd runedsp
cargo build --release
cp target/release/librunedsp.so ~/.clap/runedsp.clap
chmod +x ~/.clap/runedsp.clap
```

mini-daw, with its window (needs Zig 0.13 and the JACK dev files; start JACK first):

```bash
cargo build --release -p mini-daw --features gui
./target/release/mini-daw --gui --connect
```

Everything else about it (the terminal commands, the window's pages and keys, export, what it needs on Linux) is in [mini-daw/README.md](mini-daw/README.md).

---

## Architecture

```text
Reaper → Rust (nih-plug) → Zig (lib.zig) → Zig (poly.zig) → Zig (engine.zig) → Speakers
mini-daw (window or terminal) → engine thread (JACK) → Zig engine built in, or a CLAP plugin → Speakers
```

---

## What's next

1. BLEP oscillator
2. FDN reverb
3. Unison mode
4. Modulation matrix
5. egui GUI for the plugin

---

## License

MIT.

---


