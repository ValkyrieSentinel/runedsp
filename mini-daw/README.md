# mini-daw

A small DAW built around RuneDSP: tracks, a mixer, the synth built in, a
command line to drive it, and a light window with an arrange view, a piano
roll, a mixer and the synth's knobs (optional, see [The window](#the-window)).

What it does:

- **RuneDSP built in**: the DAW compiles the RuneDSP engine (the Zig DSP)
  straight into itself, so it plays without a `.clap` file. All 33 synth
  parameters are controlled from the DAW: typed commands, MIDI CC, and
  presets you can load and save.
- **Tracks**: each track has its own instrument (RuneDSP built in, a CLAP
  plugin or a test tone) and its MIDI clips along the song, each one looping
  for as long as it is stretched. A MIDI file opens as
  one track per part (per MIDI track, or per channel in a single-track file).
- **Mixer**: volume, pan, mute and solo on every track, a master fader, and
  peak meters. Changes ramp over a block, so nothing clicks.
- **Effects**: four insert slots on every track and on the master, with an
  EQ (low cut, low shelf, mid bell, high shelf), a compressor (soft knee,
  makeup, parallel mix) and a delay (in step with the song or in ms,
  ping-pong, filtered echoes), and one shared reverb fed by a post-fader
  send on each track. Settings glide and switching an effect
  on or off crossfades, so nothing clicks here either.
- **Projects**: a song is a plain text file (tracks, sounds, clips, mixer);
  `save-project` writes the current state, `--project` opens it.
- **Transport and clock**: play, stop, rewind, tempo. The song position is kept
  in beats, so changing the tempo does not make the position jump.
- **Sequencer**: plays each track's clips against the clock, sample-accurately,
  and loops the whole song. A song with one clip per track (as older
  projects have) loops each clip on its own, as before.
- **CLAP hosting**: instead of the built-in synth, loads a `.clap` file (any
  CLAP instrument), sends it notes and the transport, and runs it as a graph
  node.
- **Sound out**: through JACK (stereo out plus a MIDI input) or the
  system's own output (WASAPI on Windows, Core Audio on macOS, ALSA on
  Linux, build feature `system-audio`), which opens every MIDI keyboard it
  finds. The keyboard plays the selected track live on top of the clips.
- **Recording**: `rec` records what you play on the keyboard as a new clip
  on the selected track, from the bar you started in, optionally moved to a
  grid, and saves it as a MIDI file next to the project.
- **Export**: the song, or one track, to WAV (16, 24 or 32-bit float),
  FLAC, MP3 (320 kbit/s, optional build feature) or MIDI (one MIDI track per
  track, with names and tempo). The reverb and delay ring out at the end.
  Works from the command line without JACK, or while playing.
- **Window** (`--gui`, build feature `gui`): the same DAW drawn in a small
  window: clips to move, copy and stretch along the song, a piano roll for
  their notes, the mixer with its effects, the synth as knobs with a keyboard,
  a code page to write notes and a sound as text, and dialogs to open, save
  and export.

## Download

Ready-made builds for Linux, Windows and macOS (Apple Silicon and Intel) are
on the [releases page](https://github.com/ValkyrieSentinel/runedsp/releases):
unpack and start `mini-daw`. They have the window, the system's sound output,
MP3 export and the RuneDSP plugin (`runedsp.clap`). Started with no options,
mini-daw opens the window with the demo song and plays through the system's
output (on Linux through JACK when its server runs). Each archive has a
README.txt with the first steps for its system.

The builds are not signed by a registered developer, so the system asks once:

- **Windows**: SmartScreen says the publisher is unknown: More info, then
  Run anyway.
- **macOS**: the first time it says the app cannot be checked. Open System
  Settings, Privacy & Security, and click Open Anyway next to mini-daw (on
  older macOS: right-click the app, Open, then Open).
- **Linux**: a desktop with OpenGL and the usual X11/Wayland libraries
  (`libxkbcommon-x11` among them); ALSA for sound, JACK if you use it.

A new release is built by pushing a tag that starts with `v`
(`git tag v0.2.0 && git push origin v0.2.0`): the `Release builds` workflow
builds the three systems and attaches the archives to the release. Every pull
request is built and tested on all three by the `CI` workflow.

## Build and run

Building needs Zig 0.14 (for the built-in synth, the same Zig the plugin
uses) and, for JACK, its dev files (e.g. `libjack-jackd2-dev`); for the
system output on Linux, the ALSA dev files (`libasound2-dev`). Set
`ZIG=/path/zig` if `zig` is not on your PATH. Builds on your own machine use
its CPU's newest instructions; set `ZIG_CPU=x86_64_v2` (or `baseline`) for a
build to hand to other people.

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

# export, no JACK needed: the format comes from the file name
./target/release/mini-daw --project song.daw --render song.wav --render song.mid --loops 2
./target/release/mini-daw --project song.daw --render bass.flac --track bass

# MP3 export needs LAME, compiled in with a feature (see below)
cargo build --release -p mini-daw --features mp3
./target/release/mini-daw --project song.daw --render song.mp3

# the window: built with a feature, see "The window" below
cargo build --release -p mini-daw --features gui
./target/release/mini-daw --project song.daw --gui

# without JACK: the system's sound output, as the downloads have it
# (on Windows and macOS: --no-default-features --features builtin-synth,system-audio,gui)
cargo build --release -p mini-daw --features gui,system-audio
./target/release/mini-daw --audio system --play
./target/release/mini-daw --list-devices
./target/release/mini-daw --device "USB" --gui

# host the plugin build instead of the built-in synth, on every track
cargo build --release -p runedsp
./target/release/mini-daw --plugin target/release/librunedsp.so --connect --play
```

Options: `--preset NAME|FILE` gives every track that sound (`init`,
`moog-bass`, `pluck`, `pad`, or a file saved with `save`), `--list-params`
lists every synth parameter, `--tempo 128` sets the tempo, `--no-sequence`
gives one empty track to play live, `--test-tone` uses a plain sine.
For export: `--loops N` (passes of the song, default 1), `--bars N`,
`--seconds N` (exact, no tail), `--no-tail`, `--bits 16|24|32` (default 24),
`--sample-rate HZ`, `--track N|NAME`. Sound: `--audio jack|system` picks
where it goes (by default JACK when its server runs, else the system
output), `--device NAME` the system output, `--list-devices` lists them.
A build with the window opens it when started with no options at all.
`--help` lists everything.

### The window

`--gui` opens a small window in place of the typed commands: the transport
(play, stop, rewind, record, tempo, the grid for recorded notes) and the
master on top, then the arrange view. Each track has a head on the left with
its mute, solo, volume, pan and level meter, and a lane on the right with its
clips along the song, notes drawn in, under a bar ruler; the take being
recorded shows in red. The reverb return comes last.

Drag a clip to move it (to another track too), Ctrl+drag to copy it, and drag
its right edge to make it loop longer or its left edge to cut its start; it
snaps to the grid (Shift: freely). Del deletes the picked clip, Ctrl+D puts a
copy after it, right-click offers both. Double-click a clip (or Enter) to edit
its notes, or an empty part of a lane to make an empty one-bar clip there.

The piano roll shows one clip: keys on the left, bars on top, how hard each
note is played along the bottom. Click to put a note down (drag to make it
longer), drag a note to move it, its right end to change its length, Ctrl+drag
to copy, and right-click or double-click to delete it; right-drag selects a
box of notes, Shift+click adds one. Drag a stem in the velocity lane to play
a note softer or harder (all the selected ones, if it is selected). Arrows move
the selected notes (Shift+Up/Down an octave), Del deletes them, Ctrl+A picks
all, Ctrl+D repeats them, Ctrl+Z and Ctrl+Y undo and redo. The bar count on
top sets the clip's length. Every change is heard at once and saved as
`TRACK-edit1.mid` (then `edit2`, ...) next to the project, so the file the clip
came from stays as it was; Ctrl+S keeps it in the song.

Tab (or the switch on top) goes from page to page: arrange, piano roll,
mixer, synth, code.

The mixer page has a column
per track, then the reverb return and the master, each with its four effect
slots, reverb send, pan, mute, solo, a fader and a meter. Click an empty slot
to add an EQ, compressor or delay; click a full one to set it up in the panel
on the right (double-click a value for its default), right-click it to bypass
or remove it. The reverb return's slot opens the shared reverb's settings. A
thin yellow line under a compressor shows how much it is turning down.

The synth page shows the selected track's built-in synth as knobs, grouped as
the sound flows: oscillator, filter, drive, envelope, LFO, chorus, reverb and
output. Drag a knob up or right to turn it (Shift for fine steps),
double-click it for its default; hover for the full name and value. On top
are the tracks to pick from, the presets (the built-in ones, then the ones
you saved), a box to save the sound under a name, and reset. A track that plays a CLAP plugin says so; its own
window is not supported yet.

Under the knobs is a keyboard that plays the selected track, like a MIDI
keyboard would: R records it too. Click a key, or drag across them; a key
plays harder towards its front edge. With `keys` on, the computer keyboard
plays it while the synth page is open: Z S X D C V G B H N J M is the lowest
octave shown, Q 2 W 3 E R 5 T 6 Y 7 U and I 9 O 0 P the next, and Left and
Right move the octaves. Those letters then play notes instead of their
shortcuts, so record with the button on top. `vel` sets how hard they play.

The code page takes notes and a sound written as text:

```text
track bass          # which track (else the picked one)
at 5                # the bar the clip starts at (else the playhead's bar)
preset moog-bass    # start from a preset (else from the sound as it is)
cutoff = 800        # any synth parameter, by its id
save preset my-bass # keep the sound under a name, as on the synth page

v100 c2/8 c2 eb2 r g2/2 | (c2/8 g1)x2 [c3 eb3 g3]/2 |
```

A note is its name and octave (`c4` is middle C, `eb2`, `f#3`) and its length
after a slash: `/1` a whole bar, `/4` a quarter, `/8` an eighth, `/12` an
eighth triplet, a dot for half as long again (`/4.`); with no length it is as
long as the note before. `r` is a rest, `[c3 eb3 g3]` a chord (its length
after the `]`), `( ... )x2` a repeat, `v80` how hard the next notes play (1 to
127), `|` a bar line (a warning says if a bar isn't 4 beats) and `#` a comment.
Mistakes are underlined, and listed under the text with their line.

Ctrl+Enter (or `apply`) puts the notes in a clip and the sound in the track's
synth. The clip replaces the clip picked on that track; with none picked, or
with an `at` line, it goes in at that bar, over whatever was there. The notes
are saved as `TRACK-code1.mid` next to the project, so the clip it replaced
stays as it was. `from clip` writes the picked clip and its track's sound as
code (one line of notes and chords at a time: a note still held when the next
starts is cut short there; the log says how many notes changed), and `back`
returns to the code from before.

The `file` menu on the left of the transport opens, saves and exports, in
dialogs drawn in the window: each shows a folder with its files (double-click
one, or type a name). Opening a project starts mini-daw again with it, after
saving the one playing if you like; a file that would not load says why and
leaves the window as it was. The export dialog picks the format (WAV, FLAC,
MP3 in a build with it, MIDI), the whole song or one track, the length in
loops or bars, the ring-out and the bit depth, and renders while playback
goes on. While a take records, a small box in the corner shows how far it
got, with the grid and keep or drop.

The command line at the bottom takes every command below, and F2
shows what they answered.

```bash
cargo build --release -p mini-daw --features gui
./target/release/mini-daw --gui --connect
./target/release/mini-daw --project song.daw --gui
```

It draws through OpenGL on X11 or Wayland and needs no GUI toolkit
installed. On Gentoo that is `media-libs/mesa` (OpenGL),
`x11-libs/libxkbcommon`, and for X11 `x11-libs/libX11`, `libXcursor`, `libXi`
and `libXrandr`, or for Wayland `dev-libs/wayland`; most desktops have them
already. The default build leaves the window out.

| key | what |
| --- | --- |
| Space | play / stop |
| Home | rewind (and scroll back to the start) |
| R | record on the selected track; R again keeps the take (on the grid), Esc drops it |
| Up / Down | select a track (the keyboard plays it); a click on its head or lane does too |
| M / S | mute / solo the selected track |
| + / - | zoom the song in / out (Ctrl+wheel zooms around the pointer, Shift+wheel scrolls) |
| F | follow the playhead or not |
| Tab | next page: arrange, piano roll (the picked clip), mixer, synth, code |
| Ctrl+Enter | on the code page: put the notes and the sound in |
| Del / Ctrl+D / Enter | on the arrange page: delete, copy or edit the picked clip |
| click the ruler | move there (to the beat; with Shift, exactly) |
| / | type a command |
| Ctrl+S | save the project (to its file; the first time, asks for a name) |
| Ctrl+Shift+S | save the project under another name |
| Ctrl+O | open a project |
| Ctrl+E | export the song |
| F2 | show or hide the log |
| Ctrl+Q | quit |

Double-click a fader for 0 dB, a pan slider for the centre.

While it plays without the window, type a command and press Enter:

| command | what |
| --- | --- |
| `p` / `s` / `r` | play, stop, rewind |
| `t 140` | tempo |
| `goto 5` | move to bar 5 (`5.5` is the middle of bar 5) |
| `i` | status |
| `tracks` | the mixer: every track's volume, pan, mute, solo and clip |
| `sel 2` | select a track (number or name): the keyboard and synth commands go there |
| `vol 2 -6` | track volume in dB, up to +6 (`vol -6`: the selected track) |
| `pan 2 -0.5` | pan from -1 (left) to 1 (right) |
| `mute 2` / `solo 2` | switch mute or solo |
| `master -3` | master volume |
| `send 2 -12` | track 2's send to the reverb in dB (`send 2 off`) |
| `reverb` / `reverb decay 3` | the reverb's settings / change one (`reverb return -2`: its return level) |
| `fx 2` | track 2's effects (`fx master` for the master's) |
| `fx 2 add eq` | put an effect in the first free slot (see the list below), or a preset: `fx 2 add warm tape` |
| `fx 2 1 low_gain 3` / `fx 2 1` | change / show a setting of the effect in slot 1 (a compressor also shows its gain reduction) |
| `fx 2 1 bypass` / `fx 2 1 remove` | switch the effect off and on / empty the slot |
| `fx 2 1 preset fuzz` / `fx 2 1 save my fuzz` | load an effect preset into slot 1 / save slot 1's effect as a preset |
| `fx presets` / `fx presets tape` | the effect presets: built-in ones and yours (`~/.config/mini-daw/fx-presets`) |
| `meter` | peak levels since the last look |
| `save-project song.daw` | save the song with the mixer and every sound |
| `rec` | record what you play into the selected track (starts playback if stopped) |
| `rec stop` / `rec stop 1/16` | keep the take as a clip on the track / with notes moved to a 1/16 grid (keeps their lengths) |
| `rec cancel` | drop the take |
| `export song.wav` | export the song as it is now: `.wav`, `.flac`, `.mp3` or `.mid`; playback goes on |
| `export bass.mid bass loops 4` | only one track, four passes; also `bars 8`, `bits 16`, `notail` |
| `set cutoff 800` | change a synth parameter on the selected track (`set filter_type ladder`) |
| `params` | the selected track's parameters |
| `preset pad` / `presets` | load a preset / list the built-in and saved ones |
| `save my-bass` | save the selected track's sound as a preset |
| `q` | quit |

A take keeps the notes where you played them in the song: it becomes a clip
of whole bars from the bar the take started in, in place of whatever the track
had there. It is saved as `TRACK-take1.mid` (then `take2`, ...) in the
project's folder (or the current folder for a song that has no project file
yet), and the clip points at it, so `save-project` keeps it.

On JACK, connect a MIDI keyboard to `mini-daw:midi_in` in qjackctl to play
along. On the system output, every MIDI keyboard plugged in before mini-daw
starts is opened by itself.
Knobs on the keyboard move the synth through MIDI CC: 1 morph, 7 gain,
71 resonance, 72 release, 73 attack, 74 cutoff, 91 reverb, 93 chorus.

A project file is plain text too:

```
# mini-daw project
tempo = 120
master = -3
reverb.return = -2            # the shared reverb's return level
reverb.decay = 2.5            # decay, predelay, damp, lowcut, width
master.fx1 = eq               # insert effects on the master, fx1 to fx4

[track bass]
instrument = runedsp          # runedsp, plugin or test-tone
preset = moog-bass            # a built-in preset or a preset file
clip = demo:bass              # demo:bass|arp|pad, song.mid, song.mid#2 or none
volume = -2
pan = -0.2
mute = off
solo = off
synth.cutoff = 600            # any synth parameter, after the preset
send.reverb = -12             # post-fader send to the reverb, dB or off
fx1 = eq                      # insert effects, fx1 to fx4, run in order
fx1.lowcut = 40               # lowcut, low_freq, low_gain, mid_freq,
fx1.mid_gain = -3             # mid_gain, mid_q, high_freq, high_gain
fx1.bypass = off
fx2 = comp                    # threshold, ratio, attack, release, knee,
fx2.threshold = -20           # makeup, mix
fx3 = delay                   # sync (free, 1/16, 1/8t, 1/8, 1/8., 1/4t,
fx3.sync = 1/8.               # 1/4, 1/4., 1/2), time (ms, when free),
fx3.feedback = 0.3            # feedback, mix, pingpong, tone, lowcut
fx4 = autofilter              # see "Effects" below for every effect
fx4.sync = 1/8

[track keys]
instrument = plugin
plugin = /usr/lib/clap/some.clap
clip = song.mid#2

[track lead]                  # clips along the song instead of one clip:
item = 0 16 lead.mid          # from beat 0, for 16 beats (it loops inside)
item = 32 8 from 4 lead.mid   # from beat 32 for 8 beats, from the clip's beat 4
item = 48 4 none              # an empty clip, to write notes into
```

A `clip` line loops its clip for the whole song, the way every older project
plays; once clips move, a track has `item` lines instead, in beats.

Paths are relative to the project file. `save-project` writes every synth
parameter that differs from its default, so a saved song sounds the same
when opened again.

A saved preset goes to `~/.config/mini-daw/presets/NAME.preset` (under
`$XDG_CONFIG_HOME` if that is set), so every project can load it by name;
a name with a `/` is a file of its own. A preset file is plain text, one
`parameter = value` per line, and anything left out stays at its default:

```
# runedsp preset: my bass
cutoff = 600
filter_type = ladder
ladder_resonance = 2.2
```

### Effects

Every track and the master have four insert slots; the reverb is shared
through the sends. In a project file each slot is `fxN = ID` and its
settings `fxN.SETTING = VALUE`; `fx 2 1` in the terminal shows them all.

| id | what it does | settings |
| --- | --- | --- |
| `eq` | low cut, low and high shelf, mid bell | lowcut, low_freq, low_gain, mid_freq, mid_gain, mid_q, high_freq, high_gain |
| `comp` | compressor | threshold, ratio, attack, release, knee, makeup, mix |
| `delay` | echoes in time with the song, ping-pong | sync, time, feedback, mix, pingpong, tone, lowcut |
| `drive` | saturation and distortion: `tape`, `tube`, `hard` clip or `fold` (wavefolder), antialiased | mode, drive, asym, lowcut, tone, output, mix |
| `crush` | bitcrusher: fewer bits, lower sample rate | bits, rate, mix |
| `chorus` | one to three moving copies, wide | rate, depth, delay, voices, feedback, width, mix |
| `flanger` | short moving echo with feedback, the jet sweep | sync, rate, depth, delay, feedback, width, mix |
| `phaser` | moving notches from 2 to 12 allpass stages | sync, rate, stages, freq, depth, feedback, width, mix |
| `autofilter` | lowpass, highpass or bandpass that sweeps with an LFO and follows the level | type, cutoff, resonance, sync, rate, shape, depth, env, drive, mix |
| `tremolo` | volume pulsing in time; `spread` 1 makes it an autopan | sync, rate, shape, depth, spread |
| `tape` | wow, flutter, soft saturation, dull top, hiss (runs 4.5 ms late) | wow, wow_rate, flutter, saturation, tone, hiss, mix |

`sync` takes `free` (then `rate` in Hz counts), `1/16`, `1/8`, `1/4`, `1/2`,
`1 bar`, `2 bars` or `4 bars` (a bar is four beats). While the song plays a
synced LFO lines up with the bar, so a tremolo is loudest and a filter most
open on the beat. LFO shapes: `sine`, `triangle`, `saw up`, `saw down`,
`square`, `random`. In the autofilter `depth` and `env` are in octaves above
the cutoff; a negative `env` closes the filter on loud notes.

Effect presets keep one slot's effect and settings. Built in: tube warmth,
dirty bass, fuzz, wavefolder, 8-bit, lofi crunch, 80s chorus, wide chorus,
jet flanger, slow phaser, pumping filter, wobble 1/8, gate 1/16, autopan 1/4,
warm tape, worn cassette. In the window, the open effect's panel has a
preset menu (built-in ones first, then yours) and a box to save it under a
name. Yours go to `~/.config/mini-daw/fx-presets/NAME.fx`:

```
fx = phaser
sync = 1 bar
feedback = 0.5
```

Builds without parts:
`--no-default-features --features jack` (no Zig needed, plugin or test tone
only), `--no-default-features --features builtin-synth` (offline rendering
only, no JACK), `--no-default-features --features builtin-synth,system-audio`
(no JACK at all, as on Windows and macOS). `--features mp3` adds MP3 export through LAME
(`mp3lame-encoder`); it compiles LAME's C code, so it needs a C compiler.
LAME is LGPL-3.0: fine to use, but if you hand out a binary built with it,
the LGPL asks you to let people relink it with their own LAME (the release
builds include it; their source, this repository, makes that possible). FLAC uses
`flacenc` (pure Rust, Apache-2.0).

## Layout

| file | what |
| --- | --- |
| `src/engine.rs` | audio-thread loop: commands in, events, graph, clock |
| `src/graph.rs` | `Node` trait, tracks, mixing into the master, test tone |
| `src/mixer.rs` | channel strips shared lock-free: volume, pan, mute, solo, sends, meters |
| `src/fx/mod.rs` | insert slots, the EQ, compressor and delay, the shared reverb, and their lock-free settings |
| `src/fx/drive.rs`, `modulation.rs`, `motion.rs` | drive and bitcrusher; chorus, flanger and phaser; auto filter, tremolo and tape |
| `src/fx/lfo.rs`, `presets.rs` | the LFO and song clock the moving effects share; effect presets |
| `src/project.rs` | project files, the demo song, building tracks from a project |
| `src/builtin_synth.rs` | RuneDSP as a graph node, through the Zig engine's C API |
| `src/synth_params.rs` | parameter table, lock-free parameter values, presets, MIDI CC map |
| `build.rs` | compiles `zig_dsp` into a static library for the built-in synth |
| `src/transport.rs` | transport state and clock math |
| `src/sequence.rs` | MIDI clips, demo clips, MIDI file import and splitting, sequencer |
| `src/clap_host.rs` | CLAP library, plugin instance, audio-thread processor |
| `src/jack_backend.rs` | JACK client and process callback |
| `src/rt.rs` | audio-thread allocation counter and the trace points eBPF hooks into |
| `src/recovery.rs` | atomic saves, autosave, the crash log |
| `tools/rt-trace.sh` | finds what made an audio block late, with bpftrace |
| `src/offline.rs` | render to memory and WAV |
| `src/export.rs` | export to WAV, FLAC, MP3 and MIDI, with the tail |
| `src/midi_out.rs` | clips to a MIDI file |
| `src/notation.rs` | notes and a synth sound as text: reading it, clips back to text |
| `src/control.rs` | the typed commands, recording and export, shared by the terminal and the window |
| `src/gui.rs` | the window (feature `gui`): transport, arrange view, command line |
| `src/gui/mixer_page.rs` | the window's mixer page and effect settings |
| `src/gui/synth_page.rs` | the window's synth page |
| `src/gui/items.rs` | the clips along the arrange page's lanes |
| `src/gui/roll.rs` | the window's piano roll |
| `src/gui/code_page.rs` | the window's code page |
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
instruments are stereo. Effects follow the same pattern: their settings are
atomics read once per block, the EQ glides its filters toward new settings,
and the reverb's delay lines are allocated up front for rates up to 192 kHz.
Every slot keeps a 2-second delay line (at 48 kHz; shorter echoes at higher
rates), so putting a delay in a slot never allocates. A delay's time glides
when the knob or the tempo moves, so it bends rather than clicks.
The reverb's return stays up when a track is soloed, as in most mixers, so a
soloed track keeps its space. When the keyboard moves to another track, notes
still held on the old one are released.

Synth parameters live in atomics with a change counter. The control thread
writes them; the audio thread checks the counter once per block and pushes
the values into the engine only when something changed. The Zig engine
renders in 8-frame vectors, so a note lands at the start of the next vector
(at most 7 samples, under 0.2 ms, late), whatever the block size.

### Checked, not just promised

`tests/rt_audit.rs` plays a project with every effect, sends and a
sidechain through the engine, with live MIDI, transport moves, recording,
clip swaps, a track added while playing, parameter moves and odd block sizes,
and fails if the audio thread allocates or frees even once. A counting
allocator is built into the program too, so the `rt` command and the window
show the same count while it runs: anything but 0 is a bug.

If the engine panics anyway, the callback catches it and plays silence
instead of taking JACK down; the window and `rt` say so, and the song is
autosaved at once.

## Real-time setup

mini-daw asks JACK for a real-time thread; whether it gets one is up to the
system. At start it says so if the audio thread is not real-time, and `rt`
shows the thread's policy, the load (now and the most), xruns, blocks that
ran past their time and audio-thread allocations. The window shows the load
and xruns in the transport bar (hover for the rest).

On Gentoo, as root, once:

```bash
gpasswd -a "$USER" audio             # then log in again
cat > /etc/security/limits.d/90-audio.conf <<'LIMITS'
@audio - rtprio  95
@audio - memlock unlimited
LIMITS
```

Start JACK real-time (`jackd -R ...`, or Realtime in qjackctl's settings).
`--mlock` keeps mini-daw's memory in RAM so the audio thread never waits on a
page fault; with `memlock unlimited` it also locks what is mapped later,
otherwise only what is mapped at start. A low-latency or `PREEMPT` kernel
(`CONFIG_PREEMPT=y`, or `preempt=full` on a `PREEMPT_DYNAMIC` kernel) and the
`performance` CPU governor while recording help too. These are settings for
your machine; mini-daw never changes them itself.

## Finding clicks with eBPF

`tools/rt-trace.sh` watches a running mini-daw with
[bpftrace](https://github.com/bpftrace/bpftrace). It times every audio block
against its budget, and for each block that ran late it says why: the thread
was off the CPU (and which program took it), it slept, it page-faulted, it
made syscalls or waited on a lock (futex). It also shows how long the audio
thread waits to be woken, catches every xrun, and prints a summary on Ctrl-C.

It needs bpftrace and a kernel with BPF and uprobes:

```bash
emerge dev-debug/bpftrace
# kernel: CONFIG_BPF=y CONFIG_BPF_SYSCALL=y CONFIG_BPF_EVENTS=y
#         CONFIG_UPROBE_EVENTS=y CONFIG_FTRACE_SYSCALLS=y
#         CONFIG_DEBUG_INFO_BTF=y (bpftrace reads kernel types from it)
```

```bash
mini-daw --project song.daw --play        # in one terminal
sudo mini-daw/tools/rt-trace.sh           # in another; Ctrl-C to stop
sudo mini-daw/tools/rt-trace.sh -l 60     # call a block late at 60% of its time
sudo mini-daw/tools/rt-trace.sh -p PID    # with more than one mini-daw
```

Reading a late block:

| it says | what to do |
| --- | --- |
| preempted by another program | JACK's priority is below that program or an IRQ thread: raise `rtprio`, or lower the other one |
| page faults | run with `--mlock` |
| futex / sleeps | something on the audio thread waited for a lock: that is a bug, report it |
| syscalls | the same: the audio thread must not do I/O |
| nothing got in its way | the block's own work was too heavy: a bigger buffer, fewer effects, or a lighter patch |
| slow wakeups | the thread was ready but not run: IRQ threads or another real-time program first |

The release build keeps its symbols (`strip = "debuginfo"`) so the trace can
find the three trace points (`mini_daw_block_begin`, `mini_daw_block_end`,
`mini_daw_xrun`), and unwinds on panic (`panic = "unwind"`) so a bug can be
caught instead of killing the program. The plugin still aborts on a panic at
the CLAP boundary, as before.

## Saving and crashes

Saves (projects, presets, recorded takes, notes from the piano roll) write a
new file and rename it over the old one, so a crash mid-save leaves the old
file whole. Every 2 minutes unsaved changes, including synth sounds and
unsaved recorded takes, go to `song.daw.autosave` next to the project (for a
new song, to `~/.local/state/mini-daw/untitled.daw.autosave`); they are also
kept when you quit or the program hits a bug. Saving the song removes the
autosave. When one is left over, mini-daw says so at start:

```bash
mini-daw --project song.daw --recover     # open the autosave instead
```

Panics are written, with a backtrace, to `~/.local/state/mini-daw/crash.log`.

## Tests

```bash
cargo test -p mini-daw                # includes the built-in synth tests
# end to end with the real synth:
RUNEDSP_CLAP=target/release/librunedsp.so cargo test -p mini-daw --test clap_runedsp
```

## Not yet

Audio clips and recording, editing clips,
parameters and state for hosted CLAP plugins, plugin GUIs, the plugin asking for a
restart, MIDI output, and in the window splitting clips and editing controllers. A real-time safety layer (guarding the
output against bad samples and audio-thread stalls) comes as its own step.
