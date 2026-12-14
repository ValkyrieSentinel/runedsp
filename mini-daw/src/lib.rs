//! mini-daw: the stage 1 core of a small DAW.
//!
//! - `graph`: tracks (instrument, clip, channel strip) summed into the master
//! - `mixer`: volume, pan, mute, solo, sends and meters, shared lock-free
//! - `fx`: insert effects (EQ, compressor, delay) on tracks and the master, and the shared reverb
//! - `transport`: play/stop/locate and the musical clock
//! - `sequence`: looped MIDI clips (demo or MIDI file) and their sequencer
//! - `project`: a song as text: tracks, instruments, clips, mixer settings
//! - `builtin_synth` / `synth_params`: RuneDSP linked in as a native
//!   instrument, with its parameters, MIDI CC mapping and presets
//! - `clap_host`: loads a CLAP plugin (such as runedsp) and runs it as a node
//! - `engine`: the audio-thread loop tying these together, controlled through
//!   a lock-free command queue
//! - `jack_backend` / `system_audio` / `offline`: where the audio goes, JACK,
//!   the system's own output, or a file
//! - `control`: the typed commands, recording and export, shared by the
//!   terminal and the window
//! - `gui` (feature `gui`): the window
//! - `export`: the song (or one track) to WAV, FLAC, MP3 or MIDI
//! - `midi_out`: clips to a MIDI file
//! - `rt`: checks of the real-time rule (allocation counter, trace points)
//! - `recovery`: safe saving, autosave and recovery, the crash log
//!
//! Real-time rule for everything called from `Engine::process`: no
//! allocation, no locks, no I/O. Buffers are sized up front.

#[cfg(feature = "builtin-synth")]
pub mod builtin_synth;
pub mod clap_host;
pub mod control;
pub mod engine;
pub mod event;
pub mod export;
pub mod fx;
pub mod graph;
#[cfg(feature = "gui")]
pub mod gui;
#[cfg(feature = "jack")]
pub mod jack_backend;
pub mod midi_out;
pub mod mixer;
pub mod notation;
pub mod offline;
pub mod project;
pub mod recovery;
pub mod rt;
pub mod sequence;
#[cfg(feature = "system-audio")]
pub mod system_audio;
pub mod synth_params;
pub mod transport;
