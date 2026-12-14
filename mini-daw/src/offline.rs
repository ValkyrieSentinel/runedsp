//! Offline rendering: run the engine faster than real time into memory and
//! write a WAV file. Handy for checking a plugin and a sequence without JACK,
//! and used by the tests.

use std::path::Path;

use crate::dsp::dither::{Dither, quantize};
use crate::engine::Engine;

/// Renders `frames` samples in blocks of `block` frames. The calling thread
/// acts as the audio thread.
pub fn render(engine: &mut Engine, frames: usize, block: usize) -> (Vec<f32>, Vec<f32>) {
    crate::dsp::denormal::flush_to_zero();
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

/// Writes a stereo WAV with `bits` (`16`, `24`, or `32` for float), with
/// the default dither at 16 bits.
pub fn write_wav(
    path: &Path,
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
    bits: u16,
) -> Result<(), String> {
    write_wav_dithered(path, sample_rate, left, right, bits, Dither::default())
}

/// Writes a stereo WAV with `bits`, dithered as `dither` says at 16 bits.
pub fn write_wav_dithered(
    path: &Path,
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
    bits: u16,
    dither: Dither,
) -> Result<(), String> {
    if left.len() != right.len() {
        return Err(format!(
            "channel length mismatch: left={}, right={}",
            left.len(),
            right.len()
        ));
    }
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(format!("sample rate {sample_rate} is out of range"));
    }
    if ![16, 24, 32].contains(&bits) {
        return Err(format!("bits should be 16, 24 or 32, not {bits}"));
    }

    let err = |e: hound::Error| format!("cannot write {}: {e}", path.display());
    if bits == 32 {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut w = hound::WavWriter::create(path, spec).map_err(err)?;
        for (&l, &r) in left.iter().zip(right) {
            let l = if l.is_finite() { l } else { 0.0 };
            let r = if r.is_finite() { r } else { 0.0 };
            w.write_sample(l).map_err(err)?;
            w.write_sample(r).map_err(err)?;
        }
        return w.finalize().map_err(err);
    }

    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: bits,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).map_err(err)?;
    let (l, r) = (quantize(left, bits, dither, 1), quantize(right, bits, dither, 2));
    for (&a, &b) in l.iter().zip(&r) {
        if bits == 16 {
            w.write_sample(a as i16).map_err(err)?;
            w.write_sample(b as i16).map_err(err)?;
        } else {
            w.write_sample(a).map_err(err)?;
            w.write_sample(b).map_err(err)?;
        }
    }
    w.finalize().map_err(err)
}

/// Writes a stereo 24-bit integer PCM WAV.
pub fn write_wav_24(
    path: &Path,
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
) -> Result<(), String> {
    write_wav(path, sample_rate, left, right, 24)
}