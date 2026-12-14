//! JACK backend: two audio outputs and one MIDI input, with the engine running
//! inside JACK's process callback.

use jack::{
    AudioOut, Client, ClientOptions, Control, MidiIn, Port, PortFlags, ProcessHandler, ProcessScope,
};

use crate::engine::{EVENT_CAPACITY, Engine, flush_denormals_to_zero};
use crate::event::{EventBuffer, MidiEvent};

pub const CLIENT_NAME: &str = "mini-daw";

/// Opens a JACK client without starting a server. Returns it with its sample
/// rate and current buffer size, which the engine and plugins are set up for
/// before `start`.
pub fn open() -> Result<(Client, u32, usize), String> {
    let (client, _status) = Client::new(CLIENT_NAME, ClientOptions::NO_START_SERVER)
        .map_err(|e| format!("cannot connect to JACK ({e}). Is the JACK server running?"))?;
    let sr = client.sample_rate();
    let bs = client.buffer_size() as usize;
    Ok((client, sr, bs))
}

struct Process {
    engine: Engine,
    out_l: Port<AudioOut>,
    out_r: Port<AudioOut>,
    midi_in: Port<MidiIn>,
    live: EventBuffer,
}

impl ProcessHandler for Process {
    fn process(&mut self, _: &Client, ps: &ProcessScope) -> Control {
        flush_denormals_to_zero();
        self.live.clear();
        for raw in self.midi_in.iter(ps) {
            if let Some(ev) = MidiEvent::from_bytes(raw.time, raw.bytes) {
                self.live.push(ev);
            }
        }
        // JACK delivers MIDI in time order already; sort anyway, it is cheap
        self.live.sort_by_offset();
        let l = self.out_l.as_mut_slice(ps);
        let r = self.out_r.as_mut_slice(ps);
        self.engine.process(self.live.as_slice(), l, r);
        Control::Continue
    }
}

pub struct RunningJack {
    active: jack::AsyncClient<(), Process>,
}

impl RunningJack {
    pub fn client(&self) -> &Client {
        self.active.as_client()
    }

    /// Deactivates the client. After this the engine is no longer called.
    pub fn stop(self) -> Result<(), String> {
        self.active
            .deactivate()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// Registers the ports, activates the client with the engine as its process
/// callback and, if `connect` is set, wires the outputs to the first two
/// physical playback ports.
pub fn start(client: Client, engine: Engine, connect: bool) -> Result<RunningJack, String> {
    let reg = |e: jack::Error| format!("cannot register JACK port: {e}");
    let out_l = client
        .register_port("out_l", AudioOut::default())
        .map_err(reg)?;
    let out_r = client
        .register_port("out_r", AudioOut::default())
        .map_err(reg)?;
    let midi_in = client
        .register_port("midi_in", MidiIn::default())
        .map_err(reg)?;
    let (name_l, name_r) = (
        out_l.name().map_err(|e| e.to_string())?,
        out_r.name().map_err(|e| e.to_string())?,
    );

    let process = Process {
        engine,
        out_l,
        out_r,
        midi_in,
        live: EventBuffer::with_capacity(EVENT_CAPACITY),
    };
    let active = client
        .activate_async((), process)
        .map_err(|e| format!("cannot activate JACK client: {e}"))?;

    if connect {
        let c = active.as_client();
        let playback = c.ports(
            None,
            Some("audio"),
            PortFlags::IS_INPUT | PortFlags::IS_PHYSICAL,
        );
        for (src, dst) in [name_l, name_r].iter().zip(playback.iter()) {
            if let Err(e) = c.connect_ports_by_name(src, dst) {
                eprintln!("could not connect {src} -> {dst}: {e}");
            }
        }
    }
    Ok(RunningJack { active })
}
