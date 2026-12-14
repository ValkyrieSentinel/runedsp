//! The system's own sound output, through cpal: WASAPI on Windows, Core Audio
//! on macOS, ALSA on Linux (which also reaches PipeWire and PulseAudio). No
//! JACK server needed. MIDI keyboards come in through midir: every MIDI input
//! found at start is opened and plays the selected track.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::engine::{EVENT_CAPACITY, Engine, flush_denormals_to_zero};
use crate::event::{EventBuffer, MidiEvent};

/// Frames per block asked of the device when it lets us choose: about 5 ms at
/// 48 kHz, short enough for playing a keyboard.
const WANTED_BLOCK: u32 = 256;
/// The largest block the engine is set up for. Devices that hand out bigger
/// blocks are filled in pieces of this size.
pub const MAX_BLOCK: usize = 4096;
/// MIDI messages waiting between a keyboard and the audio thread.
const MIDI_QUEUE: usize = 1024;

/// The output device, opened but not playing yet.
pub struct Output {
    device: cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    name: String,
}

impl Output {
    /// Opens the default output device, or the first one whose name contains
    /// `wanted` (any case).
    pub fn open(wanted: Option<&str>) -> Result<Output, String> {
        let host = cpal::default_host();
        let device = match wanted {
            None => host
                .default_output_device()
                .ok_or("no sound output found on this computer")?,
            Some(w) => {
                let w = w.to_lowercase();
                let devices = host
                    .output_devices()
                    .map_err(|e| format!("cannot list sound outputs: {e}"))?;
                devices
                    .into_iter()
                    .find(|d| device_name(d).to_lowercase().contains(&w))
                    .ok_or_else(|| format!("no sound output named like {w:?} (see --list-devices)"))?
            }
        };
        let supported = device
            .default_output_config()
            .map_err(|e| format!("the sound output has no usable setting: {e}"))?;
        let mut config = supported.config();
        if let SupportedBufferSize::Range { min, max } = supported.buffer_size() {
            config.buffer_size = BufferSize::Fixed(WANTED_BLOCK.clamp(*min, (*max).max(*min)));
        }
        Ok(Output {
            name: device_name(&device),
            format: supported.sample_format(),
            device,
            config,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Frames per block, when the device says so.
    pub fn block(&self) -> Option<u32> {
        match self.config.buffer_size {
            BufferSize::Fixed(n) => Some(n),
            BufferSize::Default => None,
        }
    }
}

fn device_name(d: &cpal::Device) -> String {
    d.description()
        .map(|desc| desc.name().to_string())
        .unwrap_or_else(|_| "unknown output".into())
}

/// The names of the sound outputs, for `--list-devices`.
pub fn list_outputs() -> Result<Vec<String>, String> {
    let host = cpal::default_host();
    let devices = host
        .output_devices()
        .map_err(|e| format!("cannot list sound outputs: {e}"))?;
    Ok(devices.into_iter().map(|d| device_name(&d)).collect())
}

/// The sound output while it plays, with the MIDI inputs feeding it.
pub struct Running {
    stream: cpal::Stream,
    midi: Vec<midir::MidiInputConnection<()>>,
    midi_names: Vec<String>,
}

impl Running {
    /// The MIDI inputs that were opened.
    pub fn midi_inputs(&self) -> &[String] {
        &self.midi_names
    }

    /// Stops the sound. The engine is dropped with the stream.
    pub fn stop(self) -> Result<(), String> {
        let _ = self.stream.pause();
        drop(self.midi);
        drop(self.stream);
        Ok(())
    }
}

/// Starts the device with the engine in its callback, and opens every MIDI
/// input there is.
pub fn start(out: Output, engine: Engine) -> Result<Running, String> {
    let (tx, rx) = RingBuffer::<[u8; 3]>::new(MIDI_QUEUE);
    let channels = out.config.channels as usize;
    let stream = match out.format {
        SampleFormat::F32 => build::<f32>(&out, engine, rx, channels),
        SampleFormat::I16 => build::<i16>(&out, engine, rx, channels),
        SampleFormat::I32 => build::<i32>(&out, engine, rx, channels),
        SampleFormat::U16 => build::<u16>(&out, engine, rx, channels),
        SampleFormat::F64 => build::<f64>(&out, engine, rx, channels),
        other => return Err(format!("the sound output wants {other} samples, which mini-daw cannot make")),
    }?;
    stream
        .play()
        .map_err(|e| format!("cannot start the sound output: {e}"))?;
    let (midi, midi_names) = open_midi_inputs(tx);
    Ok(Running {
        stream,
        midi,
        midi_names,
    })
}

/// What the audio callback owns: the engine and its scratch buffers, all
/// allocated before the stream starts.
struct Callback {
    engine: Engine,
    midi: Consumer<[u8; 3]>,
    live: EventBuffer,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Callback {
    fn fill<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T], channels: usize) {
        flush_denormals_to_zero();
        let frames = data.len() / channels.max(1);
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(MAX_BLOCK);
            self.live.clear();
            // keyboard notes go at the start of the first piece
            while let Ok(bytes) = self.midi.pop() {
                if let Some(ev) = MidiEvent::from_bytes(0, &bytes) {
                    self.live.push(ev);
                }
            }
            let (l, r) = (&mut self.left[..n], &mut self.right[..n]);
            l.fill(0.0);
            r.fill(0.0);
            self.engine.process(self.live.as_slice(), l, r);
            let block = &mut data[done * channels..(done + n) * channels];
            for (i, frame) in block.chunks_mut(channels).enumerate() {
                match frame {
                    [] => {}
                    [mono] => *mono = T::from_sample(0.5 * (l[i] + r[i])),
                    [a, b, rest @ ..] => {
                        *a = T::from_sample(l[i]);
                        *b = T::from_sample(r[i]);
                        for s in rest {
                            *s = T::from_sample(0.0f32);
                        }
                    }
                }
            }
            done += n;
        }
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    out: &Output,
    engine: Engine,
    midi: Consumer<[u8; 3]>,
    channels: usize,
) -> Result<cpal::Stream, String> {
    let cb = Callback {
        engine,
        midi,
        live: EventBuffer::with_capacity(EVENT_CAPACITY),
        left: vec![0.0; MAX_BLOCK],
        right: vec![0.0; MAX_BLOCK],
    };
    // The engine is handed to the callback only once the stream exists, so a
    // device that refuses the short block can be asked again with its own.
    let try_build = |config: StreamConfig| {
        let (tx, mut rx) = RingBuffer::<Callback>::new(1);
        let mut state: Option<Callback> = None;
        out.device
            .build_output_stream(
                config,
                move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                    if state.is_none() {
                        state = rx.pop().ok();
                    }
                    match &mut state {
                        Some(cb) => cb.fill(data, channels),
                        None => data.fill(T::EQUILIBRIUM),
                    }
                },
                |e| eprintln!("sound output: {e}"),
                None,
            )
            .map(|s| (s, tx))
    };
    let (stream, mut tx) = match try_build(out.config) {
        Ok(ok) => ok,
        Err(first) if out.config.buffer_size != BufferSize::Default => {
            let config = StreamConfig {
                buffer_size: BufferSize::Default,
                ..out.config
            };
            try_build(config).map_err(|_| format!("cannot open the sound output: {first}"))?
        }
        Err(e) => return Err(format!("cannot open the sound output: {e}")),
    };
    if tx.push(cb).is_err() {
        return Err("cannot hand the engine to the sound output".into());
    }
    Ok(stream)
}

/// Opens every MIDI input. Each message goes to the audio thread through `tx`.
fn open_midi_inputs(tx: Producer<[u8; 3]>) -> (Vec<midir::MidiInputConnection<()>>, Vec<String>) {
    let mut conns = Vec::new();
    let mut names = Vec::new();
    let probe = match midir::MidiInput::new("mini-daw") {
        Ok(m) => m,
        Err(e) => {
            eprintln!("no MIDI inputs: {e}");
            return (conns, names);
        }
    };
    let ports = probe.ports();
    // one producer, shared by the inputs' callbacks, each on its own thread
    let tx = std::sync::Arc::new(std::sync::Mutex::new(tx));
    for port in &ports {
        let name = probe.port_name(port).unwrap_or_else(|_| "MIDI input".into());
        // our own ports and the system's loopback are not keyboards
        if name.starts_with("mini-daw") || name.contains("Midi Through") {
            continue;
        }
        let input = match midir::MidiInput::new("mini-daw") {
            Ok(m) => m,
            Err(_) => continue,
        };
        let tx = tx.clone();
        let cb = move |_stamp: u64, bytes: &[u8], _: &mut ()| {
            if MidiEvent::from_bytes(0, bytes).is_none() {
                return;
            }
            let mut msg = [0u8; 3];
            let n = bytes.len().min(3);
            msg[..n].copy_from_slice(&bytes[..n]);
            if let Ok(mut tx) = tx.lock() {
                let _ = tx.push(msg);
            }
        };
        match input.connect(port, "mini-daw-in", cb, ()) {
            Ok(c) => {
                conns.push(c);
                names.push(name);
            }
            Err(e) => eprintln!("could not open MIDI input {name}: {e}"),
        }
    }
    (conns, names)
}
