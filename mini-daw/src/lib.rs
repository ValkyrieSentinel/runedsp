//! mini-daw: the stage 1 core of a small DAW.
//!
//! - `graph`: audio graph (source nodes summed into a master bus)
//! - `transport`: play/stop/locate and the musical clock
//! - `sequence`: a looped MIDI clip and the sequencer that plays it
//! - `builtin_synth` / `synth_params`: RuneDSP linked in as a native
//!   instrument, with its parameters, MIDI CC mapping and presets
//! - `clap_host`: loads a CLAP plugin (such as runedsp) and runs it as a node
//! - `engine`: the audio-thread loop tying these together, controlled through
//!   a lock-free command queue
//! - `jack_backend` / `offline`: where the audio goes, JACK or a WAV file
//!
//! Real-time rule for everything called from `Engine::process`: no
//! allocation, no locks, no I/O. Buffers are sized up front.

#[cfg(feature = "builtin-synth")]
pub mod builtin_synth;
pub mod clap_host;
pub mod engine;
pub mod event;
pub mod graph;
#[cfg(feature = "jack")]
pub mod jack_backend;
pub mod offline;
pub mod sequence;
pub mod synth_params;
pub mod transport;
