# mini-daw

The stage 1 core of a small DAW, built around RuneDSP. No tracks, mixer or UI
yet: just the engine that everything else will sit on.

What it does:

- **Audio graph**: source nodes (instruments) render into their own buffers and
  are summed into a master bus.
- **Transport and clock**: play, stop, rewind, tempo. The song position is kept
  in beats, so changing the tempo does not make the position jump.
- **Sequencer**: loops a MIDI clip (a Standard MIDI File, or a built-in demo
  arpeggio) against the clock, sample-accurately.
- **CLAP hosting**: loads a `.clap` file (RuneDSP or any CLAP instrument),
  sends it notes and the transport, and runs it as a graph node.
- **JACK output**: stereo out plus a MIDI input, so a keyboard plays the plugin
  live on top of the sequence.
- **Offline render**: the same engine renders to a WAV file without JACK.

## Build and run

```bash
cargo build --release -p runedsp      # the synth
cargo build --release -p mini-daw     # the host (needs JACK dev files, e.g. libjack-jackd2-dev)

# live through JACK: start JACK first (qjackctl or jackd)
./target/release/mini-daw --plugin target/release/librunedsp.so --connect --play

# or render to a file, no JACK needed
./target/release/mini-daw --plugin target/release/librunedsp.so --render demo.wav --seconds 8
```

Options: `--midi song.mid` loops your own MIDI file, `--tempo 128` sets the
tempo, `--no-sequence` plays live MIDI only. Without `--plugin` a built-in
sine tone stands in for the synth. `--help` lists everything.

While it runs on JACK, type a key and press Enter: `p` play, `s` stop,
`r` rewind, `t 140` tempo, `i` status, `q` quit. Connect a MIDI keyboard to
`mini-daw:midi_in` in qjackctl to play along.

To build without JACK (offline rendering only):
`cargo build --release -p mini-daw --no-default-features`.

## Layout

| file | what |
| --- | --- |
| `src/engine.rs` | audio-thread loop: commands in, events, graph, clock |
| `src/graph.rs` | `Node` trait, graph, built-in test tone |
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

## Tests

```bash
cargo test -p mini-daw
# end to end with the real synth:
RUNEDSP_CLAP=target/release/librunedsp.so cargo test -p mini-daw --test clap_runedsp
```

## Not yet

Tracks and a mixer, more than one instrument routed separately, audio clips,
plugin parameters and state (save/load), plugin GUIs, the plugin asking for a
restart, MIDI output, and a UI. A real-time safety layer (guarding the
output against bad samples and audio-thread stalls) comes as its own step.
