//! RuneDSP: the synth and the effects, as a library a host links.
//!
//! - `synth`: the Zig engine (`zig_dsp`) behind `Synth`, fed from `params`
//! - `params`: the synth's parameters, stored as atomics, and the preset text
//! - `fx`: insert effects (EQ, compressor, delay, drive, crush, chorus,
//!   flanger, phaser, auto-filter, tremolo, tape) and the reverb, each with a
//!   lock-free control side and an audio side
//! - `dsp`: building blocks for clean, measured sound: oversampling, true
//!   peak, the look-ahead limiter, EBU R128 loudness, dither, and flushing
//!   denormals to zero (FTZ/DAZ)
//! - `sys` (crate `runedsp-sys`): the raw C functions, also in
//!   `include/runedsp.h` for hosts in other languages
//!
//! Feature `synth` (on by default) builds the Zig engine; without it the
//! crate is pure Rust (parameters and effects).
//!
//! Real-time rule for everything called per block: no allocation, no locks,
//! no I/O. Buffers are sized up front.

pub mod dsp;
pub mod fx;
pub mod params;
#[cfg(feature = "synth")]
pub mod synth;

#[cfg(feature = "synth")]
pub use runedsp_sys as sys;
#[cfg(feature = "synth")]
pub use synth::{Synth, SynthEvent};

/// Version of the engine's C interface this crate was built against.
#[cfg(feature = "synth")]
pub const ABI_VERSION: u32 = runedsp_sys::ABI_VERSION;

/// What every processor in the library tells its host.
pub trait Processor {
    /// Samples of delay the processor adds, for the host's plugin delay
    /// compensation (PDC). 0 for everything today.
    fn latency_samples(&self) -> u32 {
        0
    }

    /// Clears the sound state (voices, filters, delay lines) without
    /// allocating, as after a stop or a jump in the song.
    fn reset(&mut self);
}
