//! Export: the song, or one track of it, to a file. The format comes from
//! the file name: `.wav`, `.flac`, `.mp3` (with the `mp3` feature) or
//! `.mid`.
//!
//! Audio is rendered offline by a fresh engine built from a `ProjectSpec`, so
//! an export never touches the engine that is playing. After the song the
//! transport stops and rendering goes on until the reverb and delay have died
//! away (the tail), up to `MAX_TAIL_SECONDS`.
//!
//! The master limiter looks 1.5 ms ahead, so it delays the sound that
//! much; export renders that much longer and drops it from the start, so the
//! file begins on the beat.
//!
//! Every audio export is measured (EBU R128 loudness, loudness range, true
//! peak), and can be brought to a loudness target (`normalize`): the gain is
//! set from the measured integrated loudness, and if that would push the
//! true peak over the limiter's ceiling, the limiter runs again on the
//! result.
//!
//! 16-bit files are dithered (noise-shaped TPDF by default, see
//! `dsp::dither`).
//!
//! MIDI export writes what each track plays along the song as one
//! MIDI track (see `midi_out`).

use std::path::Path;

use crate::dsp::dither::Dither;
use crate::dsp::limiter::Limiter;
use crate::dsp::loudness::{self, Reading};
use crate::engine::{Command, Engine};
use crate::midi_out::{self, MidiPart};
use crate::offline;
use crate::project::{self, ProjectSpec};
use crate::sequence::Sequence;
use crate::transport::Transport;

/// The longest tail rendered after the song, in seconds.
pub const MAX_TAIL_SECONDS: f64 = 20.0;
/// The tail ends once the output has stayed 60 dB below the song's peak (and
/// at least below -100 dBFS) for `QUIET_SECONDS`; its last `FADE_SECONDS`
/// fade out, so it never stops with a step.
const QUIET_BELOW_PEAK: f32 = 1e-3;
const QUIET_FLOOR: f32 = 1e-5;
const QUIET_SECONDS: f64 = 0.25;
const FADE_SECONDS: f64 = 0.1;
const BLOCK: usize = 256;
const BEATS_PER_BAR: f64 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Wav,
    Flac,
    Mp3,
    Midi,
}

impl Format {
    /// The format a file name asks for.
    pub fn from_path(path: &Path) -> Result<Self, String> {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "wav" => Ok(Format::Wav),
            "flac" => Ok(Format::Flac),
            "mp3" => Ok(Format::Mp3),
            "mid" | "midi" => Ok(Format::Midi),
            _ => Err(format!(
                "{}: the file name should end in .wav, .flac, .mp3 or .mid",
                path.display()
            )),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Format::Wav => "WAV",
            Format::Flac => "FLAC",
            Format::Mp3 => "MP3",
            Format::Midi => "MIDI",
        }
    }
}

/// How long the song is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    /// Passes of the song.
    Loops(f64),
    /// 4/4 bars.
    Bars(f64),
    Seconds(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub sample_rate: u32,
    /// Bit depth for WAV (16, 24, or 32 for float) and FLAC (16 or 24).
    /// None: 24.
    pub bits: Option<u16>,
    pub length: Length,
    /// Render the reverb and delay tail after the song.
    pub tail: bool,
    /// Only this track (an index into the spec's tracks), with its reverb send.
    pub track: Option<usize>,
    /// How 16-bit files are dithered.
    pub dither: Dither,
    /// Bring the file to this integrated loudness, in LUFS (-14 for
    /// streaming, -23 for broadcast).
    pub normalize: Option<f32>,
}

/// Loudness targets can be set between these.
pub const MIN_TARGET_LUFS: f32 = -40.0;
pub const MAX_TARGET_LUFS: f32 = -5.0;

impl Default for Settings {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            bits: None,
            length: Length::Loops(1.0),
            tail: true,
            track: None,
            dither: Dither::default(),
            normalize: None,
        }
    }
}

/// What an export wrote.
#[derive(Debug, Clone)]
pub struct Report {
    pub format: Format,
    /// Length of the song part, without the tail.
    pub seconds: f64,
    pub tail_seconds: f64,
    /// Highest sample level in dBFS (audio formats only).
    pub peak_db: Option<f32>,
    /// The file's loudness, loudness range and true peak (audio formats).
    pub loudness: Option<Reading>,
    /// The gain `normalize` applied, in dB, and whether the limiter had to
    /// run again to keep the true peak under the ceiling.
    pub normalized: Option<(f32, bool)>,
    /// The tracks in the file.
    pub tracks: Vec<String>,
    pub warnings: Vec<String>,
}

/// Exports `spec` to `path`. Runs on the calling thread, which also creates
/// and destroys any plugins (so call it from one thread per export).
pub fn export(spec: &ProjectSpec, path: &Path, settings: &Settings) -> Result<Report, String> {
    let format = Format::from_path(path)?;
    if format == Format::Mp3 && !cfg!(feature = "mp3") {
        return Err("this build has no MP3 support; build with `--features mp3`".into());
    }
    if let Some(b) = settings.bits
        && ![16, 24, 32].contains(&b)
    {
        return Err(format!("bits should be 16, 24 or 32, not {b}"));
    }
    if !(8_000..=192_000).contains(&settings.sample_rate) {
        return Err(format!("sample rate {} is out of range", settings.sample_rate));
    }
    if let Some(t) = settings.normalize
        && !(MIN_TARGET_LUFS..=MAX_TARGET_LUFS).contains(&t)
    {
        return Err(format!("the loudness target should be {MIN_TARGET_LUFS} to {MAX_TARGET_LUFS} LUFS, not {t}"));
    }
    let spec = audible(spec, settings.track)?;

    // what each track plays along the song, for its length and the MIDI file
    let (clips, _, file_tempo) = crate::project::arrangement(&spec)?;
    let tempo = spec.tempo.or(file_tempo).unwrap_or(120.0);
    let beats = song_beats(&clips, settings.length, tempo)?;
    let seconds = beats * 60.0 / tempo;

    if format == Format::Midi {
        let parts: Vec<MidiPart> = spec
            .tracks
            .iter()
            .zip(&clips)
            .filter(|(t, _)| !t.mute)
            .map(|(t, c)| MidiPart { name: &t.name, clip: c })
            .collect();
        let names = parts.iter().map(|p| p.name.to_string()).collect();
        let bytes = midi_out::write_smf(&parts, tempo, beats);
        std::fs::write(path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        return Ok(Report {
            format,
            seconds,
            tail_seconds: 0.0,
            peak_db: None,
            loudness: None,
            normalized: None,
            tracks: names,
            warnings: Vec::new(),
        });
    }

    let mut audio = render(&spec, settings.sample_rate, seconds, settings.tail)?;
    let sr = settings.sample_rate as f64;
    let normalized = match settings.normalize {
        Some(target) => normalize(&mut audio.left, &mut audio.right, sr, target, spec.limiter_ceiling_db),
        None => None,
    };
    let reading = loudness::measure(&audio.left, &audio.right, sr);
    let bits = settings.bits.unwrap_or(24);
    let d = settings.dither;
    match format {
        Format::Wav => offline::write_wav_dithered(path, settings.sample_rate, &audio.left, &audio.right, bits, d)?,
        Format::Flac => write_flac(path, settings.sample_rate, &audio.left, &audio.right, bits.min(24), d)?,
        Format::Mp3 => write_mp3(path, settings.sample_rate, &audio.left, &audio.right)?,
        Format::Midi => unreachable!(),
    }
    let peak = audio
        .left
        .iter()
        .chain(&audio.right)
        .fold(0.0f32, |m, x| m.max(x.abs()));
    Ok(Report {
        format,
        seconds,
        tail_seconds: audio.tail_seconds,
        peak_db: Some(20.0 * peak.max(1e-10).log10()),
        loudness: Some(reading),
        normalized,
        tracks: spec.tracks.iter().filter(|t| !t.mute).map(|t| t.name.clone()).collect(),
        warnings: audio.warnings,
    })
}

/// The spec with mute and solo settled: the tracks that would not be heard
/// are muted and nothing is soloed. With `track`, only that one is heard.
fn audible(spec: &ProjectSpec, track: Option<usize>) -> Result<ProjectSpec, String> {
    let mut spec = spec.clone();
    if spec.tracks.is_empty() {
        return Err("the project has no tracks".into());
    }
    let any_solo = spec.tracks.iter().any(|t| t.solo);
    if let Some(i) = track
        && i >= spec.tracks.len()
    {
        return Err(format!("no track {}", i + 1));
    }
    for (i, t) in spec.tracks.iter_mut().enumerate() {
        t.mute = match track {
            Some(only) => i != only,
            None => t.mute || (any_solo && !t.solo),
        };
        t.solo = false;
    }
    if spec.tracks.iter().all(|t| t.mute) {
        return Err("every track is muted, nothing to export".into());
    }
    Ok(spec)
}

fn song_beats(clips: &[Sequence], length: Length, tempo: f64) -> Result<f64, String> {
    let longest = clips.iter().map(|c| c.length_beats()).fold(BEATS_PER_BAR, f64::max);
    let beats = match length {
        Length::Loops(n) => n * longest,
        Length::Bars(n) => n * BEATS_PER_BAR,
        Length::Seconds(s) => s * tempo / 60.0,
    };
    // an hour at most, so a typo does not fill the disk
    if !(beats.is_finite() && beats > 0.0 && beats * 60.0 / tempo <= 3600.0) {
        return Err("the length should be more than 0 and at most an hour".into());
    }
    Ok(beats)
}

struct Audio {
    left: Vec<f32>,
    right: Vec<f32>,
    tail_seconds: f64,
    warnings: Vec<String>,
}

/// Plays the song from the start for `seconds`, then the tail if asked.
fn render(spec: &ProjectSpec, sr: u32, seconds: f64, tail: bool) -> Result<Audio, String> {
    // this thread runs the audio, so it gets the audio thread's float mode
    crate::dsp::denormal::flush_to_zero();
    let (graph, session) = project::build(spec, sr as f64, BLOCK)?;
    let (mut engine, mut handle) = Engine::new(graph, Transport::new(sr as f64, session.tempo));
    handle.send(Command::Play).map_err(|_| "command queue full")?;
    // the master limiter's look-ahead delays everything this much
    let latency = crate::graph::Graph::latency_frames(sr as f64);
    let frames = (seconds * sr as f64).round() as usize + latency;
    let (mut left, mut right) = offline::render(&mut engine, frames, BLOCK);

    let mut tail_frames = 0usize;
    if tail {
        handle.send(Command::Stop).map_err(|_| "command queue full")?;
        let max = (MAX_TAIL_SECONDS * sr as f64) as usize;
        let quiet_needed = (QUIET_SECONDS * sr as f64) as usize;
        let song_peak = left.iter().chain(&right).fold(0.0f32, |m, x| m.max(x.abs()));
        let quiet_level = (song_peak * QUIET_BELOW_PEAK).max(QUIET_FLOOR);
        let mut quiet = 0usize;
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        while tail_frames < max && quiet < quiet_needed {
            engine.process(&[], &mut l, &mut r);
            let peak = l.iter().chain(&r).fold(0.0f32, |m, x| m.max(x.abs()));
            quiet = if peak < quiet_level { quiet + BLOCK } else { 0 };
            left.extend_from_slice(&l);
            right.extend_from_slice(&r);
            tail_frames += BLOCK;
        }
        // drop the quiet stretch at the very end
        let keep = left.len() - quiet.min(tail_frames);
        left.truncate(keep);
        right.truncate(keep);
        tail_frames -= quiet.min(tail_frames);
        let fade = ((FADE_SECONDS * sr as f64) as usize).min(tail_frames);
        let n = left.len();
        for i in 0..fade {
            let g = (fade - 1 - i) as f32 / fade as f32;
            left[n - fade + i] *= g;
            right[n - fade + i] *= g;
        }
    }

    // the file starts where the song starts
    left.drain(..latency.min(left.len()));
    right.drain(..latency.min(right.len()));

    // this thread is the audio thread here, so it runs the shutdown block too
    handle.send(Command::Shutdown).map_err(|_| "command queue full")?;
    let (mut sl, mut sr_) = ([0.0f32; 1], [0.0f32; 1]);
    engine.process(&[], &mut sl, &mut sr_);
    drop(engine);
    let warnings = session.warnings.clone();
    drop(session);
    Ok(Audio {
        left,
        right,
        tail_seconds: tail_frames as f64 / sr as f64,
        warnings,
    })
}

/// Turns float samples into integers of `bits`, with the default dither
/// at 16 bits (see `dsp::dither`).
pub fn quantize(samples: &[f32], bits: u16, seed: u32) -> Vec<i32> {
    crate::dsp::dither::quantize(samples, bits, Dither::default(), seed)
}

/// Brings `left` and `right` to `target` LUFS integrated. If the gain
/// would put the true peak over `ceiling_db`, a fresh limiter at that
/// ceiling runs over the result. Returns the gain in dB and whether the
/// limiter ran; None for silence.
pub fn normalize(left: &mut [f32], right: &mut [f32], sr: f64, target: f32, ceiling_db: f32) -> Option<(f32, bool)> {
    let before = loudness::measure(left, right, sr);
    let integrated = before.integrated?;
    let gain_db = (target as f64 - integrated) as f32;
    let g = 10f32.powf(gain_db / 20.0);
    for x in left.iter_mut().chain(right.iter_mut()) {
        *x *= g;
    }
    let peak = before.true_peak_db.map_or(f32::NEG_INFINITY, |p| p as f32 + gain_db);
    let limited = peak > ceiling_db;
    if limited {
        let mut lim = Limiter::new();
        lim.prepare(sr);
        lim.set_ceiling_db(ceiling_db);
        let latency = lim.latency();
        let n = left.len();
        let mut l: Vec<f32> = left.iter().copied().chain(std::iter::repeat_n(0.0, latency)).collect();
        let mut r: Vec<f32> = right.iter().copied().chain(std::iter::repeat_n(0.0, latency)).collect();
        for (a, b) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)) {
            lim.process(sr, a, b);
        }
        left.copy_from_slice(&l[latency..latency + n]);
        right.copy_from_slice(&r[latency..latency + n]);
    }
    Some((gain_db, limited))
}

pub fn write_wav(path: &Path, sr: u32, left: &[f32], right: &[f32], bits: u16) -> Result<(), String> {
    offline::write_wav(path, sr, left, right, bits)
}

pub fn write_wav_24(path: &Path, sr: u32, left: &[f32], right: &[f32]) -> Result<(), String> {
    offline::write_wav_24(path, sr, left, right)
}

pub fn write_flac(path: &Path, sr: u32, left: &[f32], right: &[f32], bits: u16, dither: Dither) -> Result<(), String> {
    use crate::dsp::dither::quantize;
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;

    let (l, r) = (quantize(left, bits, dither, 1), quantize(right, bits, dither, 2));
    let interleaved: Vec<i32> = l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]).collect();
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, e)| format!("FLAC settings: {e:?}"))?;
    let source = flacenc::source::MemSource::from_samples(&interleaved, 2, bits as usize, sr as usize);
    let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|e| format!("FLAC encoding failed: {e:?}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream
        .write(&mut sink)
        .map_err(|e| format!("FLAC encoding failed: {e:?}"))?;
    std::fs::write(path, sink.as_slice()).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// MP3 at 320 kbit/s, constant rate, LAME's best quality setting.
#[cfg(feature = "mp3")]
pub fn write_mp3(path: &Path, sr: u32, left: &[f32], right: &[f32]) -> Result<(), String> {
    use mp3lame_encoder::{Bitrate, Builder, DualPcm, FlushNoGap, Quality};

    let fail = |what: &str| format!("MP3 encoding failed ({what})");
    let mut b = Builder::new().ok_or_else(|| fail("no encoder"))?;
    b.set_num_channels(2).map_err(|e| fail(&format!("{e:?}")))?;
    b.set_sample_rate(sr).map_err(|e| fail(&format!("{e:?}")))?;
    b.set_brate(Bitrate::Kbps320).map_err(|e| fail(&format!("{e:?}")))?;
    b.set_quality(Quality::Best).map_err(|e| fail(&format!("{e:?}")))?;
    let mut enc = b.build().map_err(|e| fail(&format!("{e:?}")))?;

    let mut out = Vec::new();
    const CHUNK: usize = 8192;
    for (l, r) in left.chunks(CHUNK).zip(right.chunks(CHUNK)) {
        out.reserve(mp3lame_encoder::max_required_buffer_size(l.len()));
        enc.encode_to_vec(DualPcm { left: l, right: r }, &mut out)
            .map_err(|e| fail(&format!("{e:?}")))?;
    }
    out.reserve(7200);
    enc.flush_to_vec::<FlushNoGap>(&mut out)
        .map_err(|e| fail(&format!("{e:?}")))?;
    // LAME leaves its first frame empty for the LAME tag, which tells players
    // how much padding the encoder added, so they play it without a gap
    let mut tag = Vec::with_capacity(enc.lame_tag_size());
    if enc.lame_tag_encode_to_vec(&mut tag).is_some() && tag.len() <= out.len() {
        out[..tag.len()].copy_from_slice(&tag);
    }
    std::fs::write(path, out).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(not(feature = "mp3"))]
pub fn write_mp3(_: &Path, _: u32, _: &[f32], _: &[f32]) -> Result<(), String> {
    Err("this build has no MP3 support; build with `--features mp3`".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{ClipSpec, InstrumentSpec, TrackSpec};

    fn dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("mini-daw-export-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Two test-tone tracks, so the tests do not need the built-in synth.
    fn song() -> ProjectSpec {
        let mut a = TrackSpec::new("bass", InstrumentSpec::TestTone, ClipSpec::Demo("bass".into()));
        a.volume_db = -6.0;
        let mut b = TrackSpec::new("pad", InstrumentSpec::TestTone, ClipSpec::Demo("pad".into()));
        b.volume_db = -6.0;
        b.send_db = -6.0; // some reverb, for a tail
        ProjectSpec {
            tempo: Some(120.0),
            tracks: vec![a, b],
            ..ProjectSpec::default()
        }
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn formats_come_from_the_file_name() {
        assert_eq!(Format::from_path(Path::new("a/song.WAV")).unwrap(), Format::Wav);
        assert_eq!(Format::from_path(Path::new("x.flac")).unwrap(), Format::Flac);
        assert_eq!(Format::from_path(Path::new("x.mp3")).unwrap(), Format::Mp3);
        assert_eq!(Format::from_path(Path::new("x.midi")).unwrap(), Format::Midi);
        assert!(Format::from_path(Path::new("x.ogg")).is_err());
        assert!(Format::from_path(Path::new("song")).is_err());
    }

    #[test]
    fn wav_has_the_song_and_a_tail_that_ends_quiet() {
        let path = dir().join("song.wav");
        let s = Settings::default();
        let rep = export(&song(), &path, &s).unwrap();
        assert_eq!(rep.seconds, 4.0); // 8 beats at 120 bpm
        assert!(rep.tail_seconds > 0.1 && rep.tail_seconds < MAX_TAIL_SECONDS);
        assert!(rep.peak_db.unwrap() < -0.99); // the limiter's ceiling, -1 dBTP

        let mut r = hound::WavReader::open(&path).unwrap();
        assert_eq!(r.spec().bits_per_sample, 24);
        assert_eq!(r.spec().sample_rate, 48_000);
        let x: Vec<f32> = r.samples::<i32>().map(|s| s.unwrap() as f32 / 8_388_607.0).collect();
        let frames = x.len() / 2;
        assert_eq!(frames, (48_000.0 * (rep.seconds + rep.tail_seconds)).round() as usize);
        assert!(rms(&x[..48_000 * 2]) > 0.01);
        // the last 10 ms are close to silence
        assert!(x[x.len() - 960..].iter().all(|v| v.abs() < 1e-3));
    }

    #[test]
    fn the_file_starts_on_the_beat_despite_the_limiter_look_ahead() {
        // without the latency taken off, the first ~1.75 ms would be silent
        let path = dir().join("onset.wav");
        let s = Settings { tail: false, length: Length::Bars(1.0), bits: Some(32), ..Settings::default() };
        export(&song(), &path, &s).unwrap();
        let mut r = hound::WavReader::open(&path).unwrap();
        let x: Vec<f32> = r.samples::<f32>().map(|s| s.unwrap()).collect();
        let first = x.iter().position(|v| v.abs() > 1e-5).unwrap() / 2;
        assert!(first < 24, "first sound at frame {first}");
    }

    #[test]
    fn exports_are_measured_and_can_be_normalized() {
        let s = Settings { length: Length::Bars(4.0), ..Settings::default() };
        let plain = export(&song(), &dir().join("plain.wav"), &s).unwrap();
        let l = plain.loudness.unwrap();
        let i = l.integrated.unwrap();
        assert!((-40.0..-3.0).contains(&i), "{l:?}");
        assert!(l.true_peak_db.unwrap() <= -1.0 + 0.05, "{l:?}");
        assert_eq!(plain.normalized, None);

        // quieter than it is: a plain gain, no limiting
        let s2 = Settings { normalize: Some(-30.0), ..s.clone() };
        let rep = export(&song(), &dir().join("n30.wav"), &s2).unwrap();
        let (gain, limited) = rep.normalized.unwrap();
        assert!(!limited);
        assert!((gain as f64 - (-30.0 - i)).abs() < 0.01);
        assert!((rep.loudness.unwrap().integrated.unwrap() + 30.0).abs() < 0.1);

        // far louder: the limiter holds the true peak under the ceiling
        let s3 = Settings { normalize: Some(-6.0), ..s.clone() };
        let rep = export(&song(), &dir().join("n6.wav"), &s3).unwrap();
        assert!(rep.normalized.unwrap().1);
        let l = rep.loudness.unwrap();
        assert!(l.true_peak_db.unwrap() <= -1.0 + 0.05, "{l:?}");
        assert!(l.integrated.unwrap() > i + 3.0, "{l:?}");

        assert!(export(&song(), &dir().join("x.wav"), &Settings { normalize: Some(3.0), ..s }).is_err());
    }

    #[test]
    fn sixteen_bit_and_float_wav_and_no_tail() {
        let mut s = Settings { bits: Some(16), tail: false, length: Length::Seconds(1.0), ..Settings::default() };
        let p16 = dir().join("a16.wav");
        let rep = export(&song(), &p16, &s).unwrap();
        assert_eq!(rep.tail_seconds, 0.0);
        let r = hound::WavReader::open(&p16).unwrap();
        assert_eq!((r.spec().bits_per_sample, r.duration()), (16, 48_000));

        s.bits = Some(32);
        let p32 = dir().join("a32.wav");
        export(&song(), &p32, &s).unwrap();
        let r = hound::WavReader::open(&p32).unwrap();
        assert_eq!(r.spec().sample_format, hound::SampleFormat::Float);

        s.bits = Some(12);
        assert!(export(&song(), &p32, &s).is_err());
    }

    #[test]
    fn dither_is_tiny_and_rounding_is_right() {
        use crate::dsp::dither::{Dither, quantize as q_with};
        // flat dither: a step either way at most
        let q = q_with(&[0.0; 1000], 16, Dither::Tpdf, 7);
        assert!(q.iter().all(|v| v.abs() <= 1));
        assert!(q.iter().any(|v| *v != 0)); // it is there
        // shaped (the default): a few steps, pushed up in frequency
        let q = quantize(&[0.0; 1000], 16, 7);
        assert!(q.iter().all(|v| v.abs() <= 4));
        assert_eq!(quantize(&[1.0, -1.0, 2.0, f32::NAN], 24, 1), vec![8_388_607, -8_388_607, 8_388_607, 0]);
    }

    #[test]
    fn flac_decodes_to_the_same_samples() {
        let s = Settings { bits: Some(16), length: Length::Bars(1.0), tail: false, ..Settings::default() };
        let flac = dir().join("song.flac");
        let wav = dir().join("song16.wav");
        export(&song(), &flac, &s).unwrap();
        export(&song(), &wav, &s).unwrap();
        let mut f = claxon::FlacReader::open(&flac).unwrap();
        assert_eq!(f.streaminfo().bits_per_sample, 16);
        let a: Vec<i32> = f.samples().map(|x| x.unwrap()).collect();
        let b: Vec<i32> = hound::WavReader::open(&wav)
            .unwrap()
            .samples::<i16>()
            .map(|x| x.unwrap() as i32)
            .collect();
        assert_eq!(a.len(), 48_000 * 2 * 2); // one bar, 2 s, stereo
        assert_eq!(a, b); // same render, same dither: lossless
    }

    #[test]
    fn one_track_alone() {
        let s = Settings { length: Length::Bars(1.0), tail: false, ..Settings::default() };
        let all = dir().join("all.wav");
        let bass = dir().join("bass.wav");
        let pad = dir().join("pad.wav");
        export(&song(), &all, &s).unwrap();
        let rep = export(&song(), &bass, &Settings { track: Some(0), ..s.clone() }).unwrap();
        assert_eq!(rep.tracks, vec!["bass".to_string()]);
        export(&song(), &pad, &Settings { track: Some(1), ..s.clone() }).unwrap();
        let read = |p: &Path| -> Vec<f32> {
            hound::WavReader::open(p).unwrap().samples::<i32>().map(|s| s.unwrap() as f32 / 8_388_607.0).collect()
        };
        let (all, bass_x, pad) = (read(&all), read(&bass), read(&pad));
        assert!(rms(&bass_x) > 0.01 && rms(&pad) > 0.01);
        // the parts add up to the whole (the limiter is idle at this level)
        let err = all.iter().zip(bass_x.iter().zip(&pad)).map(|(a, (b, p))| (a - b - p).abs()).fold(0.0, f32::max);
        assert!(err < 1e-3, "{err}");
        assert!(export(&song(), &bass, &Settings { track: Some(5), ..s }).is_err());
    }

    #[test]
    fn muted_and_unsoloed_tracks_stay_out() {
        let mut spec = song();
        spec.tracks[1].solo = true;
        let s = Settings { length: Length::Bars(1.0), tail: false, ..Settings::default() };
        let rep = export(&spec, &dir().join("solo.mid"), &s).unwrap();
        assert_eq!(rep.tracks, vec!["pad".to_string()]);
        spec.tracks[1].solo = false;
        spec.tracks[0].mute = true;
        spec.tracks[1].mute = true;
        assert!(export(&spec, &dir().join("none.wav"), &s).is_err());
    }

    #[test]
    fn midi_has_every_track_looped_to_the_length() {
        let path = dir().join("song.mid");
        let s = Settings { length: Length::Loops(2.0), ..Settings::default() };
        let rep = export(&song(), &path, &s).unwrap();
        assert_eq!(rep.seconds, 8.0);
        let parts = Sequence::smf_parts(&std::fs::read(&path).unwrap()).unwrap();
        let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["bass", "pad"]);
        let bass = Sequence::demo_clip("bass").unwrap();
        assert_eq!(parts[0].sequence.length_beats(), 16.0);
        assert_eq!(parts[0].sequence.events().len(), bass.events().len() * 2);
        assert_eq!(parts[0].sequence.file_tempo(), Some(120.0));
    }

    #[cfg(feature = "mp3")]
    #[test]
    fn mp3_is_written() {
        let path = dir().join("song.mp3");
        let s = Settings { length: Length::Bars(1.0), tail: false, ..Settings::default() };
        export(&song(), &path, &s).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        // 2 s at 320 kbit/s is about 80 kB
        assert!(bytes.len() > 60_000 && bytes.len() < 100_000, "{}", bytes.len());
        // starts with an MPEG audio frame (sync word)
        let start = if &bytes[..3] == b"ID3" { 10 + ((bytes[6] as usize) << 21 | (bytes[7] as usize) << 14 | (bytes[8] as usize) << 7 | bytes[9] as usize) } else { 0 };
        assert_eq!(bytes[start], 0xFF);
        assert_eq!(bytes[start + 1] & 0xE0, 0xE0);
        // the first frame carries the LAME tag (in a "Info" header: constant rate)
        assert!(bytes[start..start + 200].windows(4).any(|w| w == b"Info"));
        assert!(bytes[start..start + 200].windows(4).any(|w| w == b"LAME"));
    }

    #[cfg(not(feature = "mp3"))]
    #[test]
    fn mp3_without_the_feature_says_how_to_get_it() {
        let e = export(&song(), &dir().join("x.mp3"), &Settings::default()).unwrap_err();
        assert!(e.contains("--features mp3"));
    }
}