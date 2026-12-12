//! Offline rendering: run the engine faster than real time into memory and
//! write a WAV file. Handy for checking a plugin and a sequence without JACK,
//! and used by the tests.

use std::path::Path;

use crate::engine::Engine;

/// Renders `frames` samples in blocks of `block` frames. The calling thread
/// acts as the audio thread.
pub fn render(engine: &mut Engine, frames: usize, block: usize) -> (Vec<f32>, Vec<f32>) {
    let block = block.max(1);
    let mut left = vec![0.0f32; frames];
    let mut right = vec![0.0f32; frames];
    let mut done = 0;
    while done < frames {
        let n = block.min(frames - done);
        engine.process(&[], &mut left[done..done + n], &mut right[done..done + n]);
        done += n;
    }
    (left, right)
}

/// Writes a stereo 32-bit float WAV.
pub fn write_wav(path: &Path, sample_rate: u32, left: &[f32], right: &[f32]) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    for (l, r) in left.iter().zip(right) {
        w.write_sample(*l).map_err(|e| e.to_string())?;
        w.write_sample(*r).map_err(|e| e.to_string())?;
    }
    w.finalize().map_err(|e| e.to_string())
}
