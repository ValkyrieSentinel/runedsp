//! The real-time rule, checked: nothing the audio thread runs may allocate
//! or free memory (the allocator can take a lock and stall the block, which
//! is heard as a click). The whole engine runs here with every kind of
//! effect, sends, the reverb, sidechain, clips along the song, live MIDI,
//! the window's keyboard, recording, clip swaps, new tracks, transport
//! moves, parameter changes and odd block sizes, and every allocation made
//! inside an audio block is counted.
//!
//! One test on purpose: the counter is global, so engines running side by
//! side in other tests of this binary would count each other.
#![cfg(feature = "builtin-synth")]

use std::sync::Arc;

use mini_daw::engine::{Command, Engine, EngineHandle};
use mini_daw::event::MidiEvent;
use mini_daw::fx::FxKind;
use mini_daw::mixer::Mixer;
use mini_daw::project::{self, ClipSpec, InstrumentSpec, ProjectSpec, Session, TrackSpec};
use mini_daw::rt;
use mini_daw::sequence::{SeqEvent, Sequence};
use mini_daw::transport::Transport;

#[global_allocator]
static ALLOC: rt::CountingAlloc = rt::CountingAlloc;

const SR: f64 = 48_000.0;
const MAX_FRAMES: usize = 256;

const PROJECT: &str = "\
tempo = 124
master = -1
reverb.return = -2
reverb.decay = 3
master.fx1 = eq
master.fx2 = comp
master.fx3 = delay
master.fx4 = phaser
sidechain.from = kick
sidechain.to = bass
sidechain.amount = 0.8

[track kick]
instrument = runedsp
preset = moog-bass
clip = demo:kick
fx1 = comp
fx2 = drive
fx3 = crush
fx4 = tape

[track bass]
instrument = runedsp
preset = moog-bass
item = 0 8 demo:bass
item = 8 4 from 2 demo:danger-bass
send.reverb = -10
fx1 = eq
fx1.lowcut = 40
fx2 = comp
fx3 = delay
fx3.sync = 1/8.

[track arp]
instrument = runedsp
preset = pluck
clip = demo:arp
send.reverb = -6
fx1 = delay
fx2 = eq
fx3 = chorus
fx4 = flanger

[track pad]
instrument = runedsp
preset = pad
clip = demo:pad
send.reverb = -3
fx1 = eq
fx2 = comp
fx3 = delay
fx4 = eq
";

struct Rig {
    engine: Engine,
    handle: EngineHandle,
    session: Session,
    l: Vec<f32>,
    r: Vec<f32>,
    failures: Vec<String>,
}

impl Rig {
    fn new() -> Self {
        let (spec, warnings) = ProjectSpec::parse(PROJECT, std::path::Path::new(".")).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let (graph, session) = project::build(&spec, SR, MAX_FRAMES).unwrap();
        let (engine, handle) = Engine::new(graph, Transport::new(SR, session.tempo));
        Rig {
            engine,
            handle,
            session,
            l: vec![0.0; 4096],
            r: vec![0.0; 4096],
            failures: Vec::new(),
        }
    }

    fn block(&mut self, frames: usize, live: &[MidiEvent]) {
        let (l, r) = (&mut self.l[..frames], &mut self.r[..frames]);
        self.engine.process(live, l, r);
        assert!(
            l.iter().chain(r.iter()).all(|x| x.is_finite()),
            "the engine made a NaN or infinity"
        );
    }

    fn seconds(&mut self, s: f64, frames: usize) {
        for _ in 0..((s * SR) as usize / frames) {
            self.block(frames, &[]);
        }
    }

    /// Runs `what`, then checks that the audio blocks in it allocated and
    /// freed nothing.
    fn step(&mut self, name: &str, what: impl FnOnce(&mut Self)) {
        let (a0, f0, b0) = (
            rt::audio_allocations(),
            rt::audio_frees(),
            rt::audio_allocated_bytes(),
        );
        what(self);
        let (a, f, b) = (
            rt::audio_allocations() - a0,
            rt::audio_frees() - f0,
            rt::audio_allocated_bytes() - b0,
        );
        if a > 0 || f > 0 {
            self.failures.push(format!(
                "{name}: {a} allocations ({b} bytes), {f} frees on the audio thread"
            ));
        }
    }

    fn mixer(&self) -> Arc<Mixer> {
        self.handle.mixer().clone()
    }
}

#[test]
fn the_audio_thread_never_allocates() {
    let mut rig = Rig::new();

    rig.step("first blocks, stopped", |r| r.seconds(0.2, MAX_FRAMES));

    rig.step("play the song with every effect", |r| {
        r.handle.send(Command::Play).unwrap();
        r.seconds(6.0, MAX_FRAMES);
    });

    rig.step("live MIDI: notes, CC, pitch bend, sustain", |r| {
        let live = [
            MidiEvent::new(0, [0x90, 60, 100]),
            MidiEvent::new(3, [0x90, 64, 90]),
            MidiEvent::new(10, [0xB0, 74, 20]),
            MidiEvent::new(11, [0xB0, 1, 90]),
            MidiEvent::new(20, [0xE0, 0, 80]),
            MidiEvent::new(30, [0xB0, 64, 127]),
            MidiEvent::new(200, [0x80, 60, 0]),
        ];
        for _ in 0..50 {
            r.block(MAX_FRAMES, &live);
        }
        let all_off: Vec<MidiEvent> = (0..128)
            .map(|k| MidiEvent::new(k as u32, [0x80, k, 0]))
            .collect();
        r.block(MAX_FRAMES, &all_off);
    });

    rig.step("the window's keyboard", |r| {
        for k in 48..72 {
            let _ = r.handle.send_midi([0x90, k, 100]);
        }
        r.block(MAX_FRAMES, &[]);
        for k in 48..72 {
            let _ = r.handle.send_midi([0x80, k, 0]);
        }
        r.seconds(0.5, MAX_FRAMES);
    });

    rig.step("transport: stop, locate, rewind, tempo", |r| {
        for cmd in [
            Command::Stop,
            Command::Locate(7.5),
            Command::Play,
            Command::SetTempo(97.0),
            Command::Rewind,
            Command::SetTempo(140.0),
            Command::Locate(1000.0),
            Command::Locate(-4.0),
        ] {
            r.handle.send(cmd).unwrap();
            r.seconds(0.1, MAX_FRAMES);
        }
    });

    rig.step("recording a take", |r| {
        r.handle.send(Command::Record(true)).unwrap();
        for i in 0..100u32 {
            let k = 50 + (i % 20) as u8;
            r.block(
                MAX_FRAMES,
                &[
                    MidiEvent::new(5, [0x90, k, 100]),
                    MidiEvent::new(120, [0x80, k, 0]),
                ],
            );
        }
        r.handle.send(Command::Record(false)).unwrap();
        r.block(MAX_FRAMES, &[]);
    });
    let mut recorded: Vec<SeqEvent> = Vec::new();
    rig.handle.take_recorded(&mut recorded);
    assert!(!recorded.is_empty(), "the take recorded nothing");

    rig.step("new clips while playing", |r| {
        for name in ["danger-lead", "arp", "bass"] {
            r.handle
                .set_clip(2, Sequence::demo_clip(name).unwrap())
                .unwrap();
            r.seconds(0.3, MAX_FRAMES);
        }
    });
    rig.handle.free_old_clips();

    rig.step("a track added while playing", |r| {
        let mut spec = TrackSpec::new(
            "lead",
            InstrumentSpec::RuneDsp,
            ClipSpec::Demo("danger-lead".into()),
        );
        spec.preset = Some("pluck".into());
        r.session.add_track(spec, SR, &mut r.handle).unwrap();
        let strip_fx = r.mixer();
        let fx = strip_fx.tracks()[4].fx();
        fx.slot(0).unwrap().set_kind(Some(FxKind::Delay));
        fx.slot(1).unwrap().set_kind(Some(FxKind::Compressor));
        fx.slot(2).unwrap().set_kind(Some(FxKind::AutoFilter));
        fx.slot(3).unwrap().set_kind(Some(FxKind::Tremolo));
        r.seconds(1.0, MAX_FRAMES);
    });

    rig.step("every effect put into every slot while playing", |r| {
        let m = r.mixer();
        for &kind in FxKind::ALL {
            for strip in m.tracks().iter().chain(std::iter::once(m.master())) {
                for slot in 0..mini_daw::fx::FX_SLOTS {
                    strip.fx().slot(slot).unwrap().set_kind(Some(kind));
                }
            }
            r.seconds(0.1, MAX_FRAMES);
        }
    });

    rig.step("mixer, effects and synth changes while playing", |r| {
        let m = r.mixer();
        for (i, s) in m.tracks().iter().enumerate() {
            s.set_volume_db(-3.0 - i as f32);
            s.set_pan(if i % 2 == 0 { -0.7 } else { 0.7 });
            s.set_send_db(-12.0);
        }
        m.tracks()[0].set_solo(true);
        r.seconds(0.2, MAX_FRAMES);
        m.tracks()[0].set_solo(false);
        m.tracks()[1].set_mute(true);
        let fx = m.tracks()[1].fx();
        fx.slot(0).unwrap().set_bypass(true);
        fx.slot(2).unwrap().set_kind(Some(FxKind::Eq));
        fx.slot(3).unwrap().set_kind(Some(FxKind::Delay));
        m.master().fx().slot(1).unwrap().set_kind(None);
        m.reverb().set_text("decay", "6").unwrap();
        m.sidechain().set_enabled(false);
        for t in &r.session.tracks {
            if let Some(p) = &t.params {
                p.set_text("cutoff", "300").unwrap();
                p.set_text("env_release", "2").unwrap();
            }
        }
        r.seconds(1.0, MAX_FRAMES);
        m.tracks()[1].set_mute(false);
        m.sidechain().set_enabled(true);
        r.seconds(0.5, MAX_FRAMES);
    });

    rig.step("odd block sizes (JACK can change them)", |r| {
        for frames in [1, 2, 37, 64, 255, 256, 257, 1000, 4096, 7] {
            for _ in 0..20 {
                r.block(frames, &[MidiEvent::new(0, [0x90, 60, 80])]);
            }
        }
    });

    rig.step("stop, and long silence (reverb and delay tails)", |r| {
        r.handle.send(Command::Stop).unwrap();
        r.seconds(10.0, MAX_FRAMES);
    });

    rig.step("shutdown", |r| {
        r.handle.send(Command::Shutdown).unwrap();
        r.seconds(0.1, MAX_FRAMES);
    });
    assert!(rig.handle.status().is_stopped());

    assert!(
        rig.failures.is_empty(),
        "the audio thread allocated:\n  {}",
        rig.failures.join("\n  ")
    );
    // and the counter does count: an allocation inside a scope shows up
    let before = rt::audio_allocations();
    {
        let _s = rt::AudioScope::enter();
        std::hint::black_box(vec![1u8; 16]);
    }
    assert_eq!(rt::audio_allocations(), before + 1);
}
