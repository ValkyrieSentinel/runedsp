# mini-daw

The stage 1 core of a small DAW, built around RuneDSP. No tracks, mixer or UI
yet: just the engine that everything else will sit on.

What it does:

- **RuneDSP built in**: the DAW compiles the RuneDSP engine (the Zig DSP)
  straight into itself, so it plays without a `.clap` file. All 33 synth
  parameters are controlled from the DAW: typed commands, MIDI CC, and
  presets you can load and save.
- **Audio graph**: source nodes (instruments) render into their own buffers and
  are summed into a master bus.
- **Transport and clock**: play, stop, rewind, tempo. The song position is kept
  in beats, so changing the tempo does not make the position jump.
- **Sequencer**: loops a MIDI clip (a Standard MIDI File, or a built-in demo
  arpeggio) against the clock, sample-accurately.
- **CLAP hosting**: instead of the built-in synth, loads a `.clap` file (any
  CLAP instrument), sends it notes and the transport, and runs it as a graph
  node.
- **JACK output**: stereo out plus a MIDI input, so a keyboard plays the plugin
  live on top of the sequence.
- **Offline render**: the same engine renders to a WAV file without JACK.

## Build and run

Building needs Zig 0.13 (for the built-in synth, the same Zig the plugin
uses) and the JACK dev files (e.g. `libjack-jackd2-dev`). Set `ZIG=/path/zig`
if `zig` is not on your PATH.

```bash
cargo build --release -p mini-daw

# live through JACK: start JACK first (qjackctl or jackd)
./target/release/mini-daw --preset moog-bass --connect --play

# or render to a file, no JACK needed
./target/release/mini-daw --preset pluck --render demo.wav --seconds 8

# or host the plugin build instead of the built-in synth
cargo build --release -p runedsp
./target/release/mini-daw --plugin target/release/librunedsp.so --connect --play
```

Options: `--preset NAME|FILE` picks the sound (`init`, `moog-bass`, `pluck`,
`pad`, or a file saved with `save`), `--list-params` lists every parameter,
`--midi song.mid` loops your own MIDI file, `--tempo 128` sets the tempo,
`--no-sequence` plays live MIDI only, `--test-tone` uses a plain sine.
`--help` lists everything.

While it runs on JACK, type a command and press Enter:

| command | what |
| --- | --- |
| `p` / `s` / `r` | play, stop, rewind |
| `t 140` | tempo |
| `i` | status |
| `set cutoff 800` | change a synth parameter (`set filter_type ladder`, `set env_loop on`) |
| `params` | every parameter and its current value |
| `preset pad` / `presets` | load a preset / list the built-in ones |
| `save my.preset` | save the current sound |
| `q` | quit |

Connect a MIDI keyboard to `mini-daw:midi_in` in qjackctl to play along.
Knobs on the keyboard move the synth through MIDI CC: 1 morph, 7 gain,
71 resonance, 72 release, 73 attack, 74 cutoff, 91 reverb, 93 chorus.

A preset file is plain text, one `parameter = value` per line, and anything
left out stays at its default:

```
# runedsp preset: my bass
cutoff = 600
filter_type = ladder
ladder_resonance = 2.2
```

Builds without parts:
`--no-default-features --features jack` (no Zig needed, plugin or test tone
only), `--no-default-features --features builtin-synth` (offline rendering
only, no JACK).

## Layout

| file | what |
| --- | --- |
| `src/engine.rs` | audio-thread loop: commands in, events, graph, clock |
| `src/graph.rs` | `Node` trait, graph, built-in test tone |
| `src/builtin_synth.rs` | RuneDSP as a graph node, through the Zig engine's C API |
| `src/synth_params.rs` | parameter table, lock-free parameter values, presets, MIDI CC map |
| `build.rs` | compiles `zig_dsp` into a static library for the built-in synth |
| `src/transport.rs` | transport state and clock math |
| `src/sequence.rs` | MIDI clip, MIDI file import, sequencer |
| `src/clap_host.rs` | CLAP library, plugin instance, audio-thread processor |
| `src/jack_backend.rs` | JACK client and process callback |
| `src/offline.rs` | render to memory and WAV |
| `src/main.rs` | command line |

## Real-time rules

Everything reached from `Engine::process` runs on the audio thread and must
not allocate, lock or do I/O. Buffers and event lists are sized before audio
starts. The control thread talks to the engine through a lock-free queue
(`rtrb`) and reads its state from atomics. Event lists that fill up drop and
count instead of growing.

CLAP calls follow the spec's threads: load, create, activate and destroy on
the main thread; start, process and stop on the audio thread. On quit the
engine releases held notes and stops the plugin on the audio thread before
JACK is deactivated and the plugin destroyed.

Synth parameters live in atomics with a change counter. The control thread
writes them; the audio thread checks the counter once per block and pushes
the values into the engine only when something changed. The Zig engine
renders in 8-frame vectors, so a note lands at the start of the next vector
(at most 7 samples, under 0.2 ms, late), whatever the block size.

## Tests

```bash
cargo test -p mini-daw                # includes the built-in synth tests
# end to end with the real synth:
RUNEDSP_CLAP=target/release/librunedsp.so cargo test -p mini-daw --test clap_runedsp
```

## Not yet

Tracks and a mixer, more than one instrument routed separately, audio clips,
parameters and state for hosted CLAP plugins, plugin GUIs, the plugin asking for a
restart, MIDI output, and a UI. A real-time safety layer (guarding the
output against bad samples and audio-thread stalls) comes as its own step.
