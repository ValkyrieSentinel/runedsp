# mini-daw

A small DAW built around RuneDSP: tracks, a mixer, the synth built in, and a
command line to drive it. No graphical UI yet.

What it does:

- **RuneDSP built in**: the DAW compiles the RuneDSP engine (the Zig DSP)
  straight into itself, so it plays without a `.clap` file. All 33 synth
  parameters are controlled from the DAW: typed commands, MIDI CC, and
  presets you can load and save.
- **Tracks**: each track has its own instrument (RuneDSP built in, a CLAP
  plugin or a test tone) and its own looped MIDI clip. A MIDI file opens as
  one track per part (per MIDI track, or per channel in a single-track file).
- **Mixer**: volume, pan, mute and solo on every track, a master fader, and
  peak meters. Changes ramp over a block, so nothing clicks.
- **Projects**: a song is a plain text file (tracks, sounds, clips, mixer);
  `save-project` writes the current state, `--project` opens it.
- **Transport and clock**: play, stop, rewind, tempo. The song position is kept
  in beats, so changing the tempo does not make the position jump.
- **Sequencer**: loops each track's clip against the clock, sample-accurately.
  Clips of different lengths loop independently.
- **CLAP hosting**: instead of the built-in synth, loads a `.clap` file (any
  CLAP instrument), sends it notes and the transport, and runs it as a graph
  node.
- **JACK output**: stereo out plus a MIDI input. The keyboard plays the
  selected track live on top of the clips.
- **Offline render**: the same engine renders to a WAV file without JACK.

## Build and run

Building needs Zig 0.13 (for the built-in synth, the same Zig the plugin
uses) and the JACK dev files (e.g. `libjack-jackd2-dev`). Set `ZIG=/path/zig`
if `zig` is not on your PATH.

```bash
cargo build --release -p mini-daw

# the demo song (bass, arpeggio, pad) live through JACK:
# start JACK first (qjackctl or jackd)
./target/release/mini-daw --connect --play

# your MIDI file, one track per part
./target/release/mini-daw --midi song.mid --connect --play

# turn it into a project file to edit, then open that
./target/release/mini-daw --midi song.mid --save-project song.daw
./target/release/mini-daw --project song.daw --connect --play

# render to a file, no JACK needed
./target/release/mini-daw --project song.daw --render song.wav --seconds 16

# host the plugin build instead of the built-in synth, on every track
cargo build --release -p runedsp
./target/release/mini-daw --plugin target/release/librunedsp.so --connect --play
```

Options: `--preset NAME|FILE` gives every track that sound (`init`,
`moog-bass`, `pluck`, `pad`, or a file saved with `save`), `--list-params`
lists every synth parameter, `--tempo 128` sets the tempo, `--no-sequence`
gives one empty track to play live, `--test-tone` uses a plain sine.
`--help` lists everything.

While it runs on JACK, type a command and press Enter:

| command | what |
| --- | --- |
| `p` / `s` / `r` | play, stop, rewind |
| `t 140` | tempo |
| `i` | status |
| `tracks` | the mixer: every track's volume, pan, mute, solo and clip |
| `sel 2` | select a track (number or name): the keyboard and synth commands go there |
| `vol 2 -6` | track volume in dB, up to +6 (`vol -6`: the selected track) |
| `pan 2 -0.5` | pan from -1 (left) to 1 (right) |
| `mute 2` / `solo 2` | switch mute or solo |
| `master -3` | master volume |
| `meter` | peak levels since the last look |
| `save-project song.daw` | save the song with the mixer and every sound |
| `set cutoff 800` | change a synth parameter on the selected track (`set filter_type ladder`) |
| `params` | the selected track's parameters |
| `preset pad` / `presets` | load a preset / list the built-in ones |
| `save my.preset` | save the selected track's sound |
| `q` | quit |

Connect a MIDI keyboard to `mini-daw:midi_in` in qjackctl to play along.
Knobs on the keyboard move the synth through MIDI CC: 1 morph, 7 gain,
71 resonance, 72 release, 73 attack, 74 cutoff, 91 reverb, 93 chorus.

A project file is plain text too:

```
# mini-daw project
tempo = 120
master = -3

[track bass]
instrument = runedsp          # runedsp, plugin or test-tone
preset = moog-bass            # a built-in preset or a preset file
clip = demo:bass              # demo:bass|arp|pad, song.mid, song.mid#2 or none
volume = -2
pan = -0.2
mute = off
solo = off
synth.cutoff = 600            # any synth parameter, after the preset

[track keys]
instrument = plugin
plugin = /usr/lib/clap/some.clap
clip = song.mid#2
```

Paths are relative to the project file. `save-project` writes every synth
parameter that differs from its default, so a saved song sounds the same
when opened again.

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
| `src/graph.rs` | `Node` trait, tracks, mixing into the master, test tone |
| `src/mixer.rs` | channel strips shared lock-free: volume, pan, mute, solo, meters |
| `src/project.rs` | project files, the demo song, building tracks from a project |
| `src/builtin_synth.rs` | RuneDSP as a graph node, through the Zig engine's C API |
| `src/synth_params.rs` | parameter table, lock-free parameter values, presets, MIDI CC map |
| `build.rs` | compiles `zig_dsp` into a static library for the built-in synth |
| `src/transport.rs` | transport state and clock math |
| `src/sequence.rs` | MIDI clips, demo clips, MIDI file import and splitting, sequencer |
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

The mixer works the same way: each strip's volume, pan, mute and solo are
atomics the control thread writes and the audio thread reads once per block,
ramping its gains across the block. Meters go the other way: the audio
thread keeps the highest peak, the control side reads and resets it. Pan
is a balance (the centre leaves both sides at full level), because the
instruments are stereo. When the keyboard moves to another track, notes
still held on the old one are released.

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

Audio clips and recording, effects and sends on tracks, editing clips,
parameters and state for hosted CLAP plugins, plugin GUIs, the plugin asking for a
restart, MIDI output, and a UI. A real-time safety layer (guarding the
output against bad samples and audio-thread stalls) comes as its own step.
