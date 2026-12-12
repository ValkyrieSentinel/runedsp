//! mini-daw command line.
//!
//! Live through JACK:
//!     mini-daw --plugin ~/.clap/runedsp.clap --connect --play
//! Render to a file, no JACK needed:
//!     mini-daw --plugin ~/.clap/runedsp.clap --render out.wav --seconds 8

use std::path::{Path, PathBuf};

use mini_daw::clap_host::{ClapInstance, ClapLibrary};
use mini_daw::engine::{Command, Engine};
use mini_daw::graph::{Graph, TestTone};
#[cfg(feature = "jack")]
use mini_daw::jack_backend;
use mini_daw::offline;
use mini_daw::sequence::Sequence;
use mini_daw::transport::Transport;

const USAGE: &str = "\
mini-daw: hosts a CLAP instrument, plays a looped MIDI sequence and live MIDI,
outputs through JACK (or renders to a WAV file).

USAGE:
    mini-daw [OPTIONS]

OPTIONS:
    --plugin PATH       CLAP file to host (e.g. ~/.clap/runedsp.clap).
                        Without it a built-in sine tone is used.
    --plugin-id ID      Which plugin in the file (default: the first one)
    --list-plugins      List the plugins in --plugin and exit
    --midi FILE         Standard MIDI file to loop (default: built-in demo)
    --no-sequence       Play live MIDI only
    --tempo BPM         Tempo (default: the MIDI file's, else 120)
    --play              Start the transport right away
    --connect           Connect outputs to the system playback ports
    --render FILE.wav   Render offline instead of running on JACK
    --seconds N         Length of the offline render (default 8)
    --sample-rate HZ    Sample rate of the offline render (default 48000)
    -h, --help          This help

KEYS (JACK mode, type and press Enter):
    p  play      s  stop      r  rewind      t 128  set tempo
    i  status    q  quit
";

#[derive(Debug)]
struct Options {
    plugin: Option<PathBuf>,
    plugin_id: Option<String>,
    list_plugins: bool,
    midi: Option<PathBuf>,
    no_sequence: bool,
    tempo: Option<f64>,
    play: bool,
    connect: bool,
    render: Option<PathBuf>,
    seconds: f64,
    sample_rate: u32,
}

fn parse_args() -> Result<Options, String> {
    let mut o = Options {
        plugin: None,
        plugin_id: None,
        list_plugins: false,
        midi: None,
        no_sequence: false,
        tempo: None,
        play: false,
        connect: false,
        render: None,
        seconds: 8.0,
        sample_rate: 48_000,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--plugin" => o.plugin = Some(value("--plugin")?.into()),
            "--plugin-id" => o.plugin_id = Some(value("--plugin-id")?),
            "--list-plugins" => o.list_plugins = true,
            "--midi" => o.midi = Some(value("--midi")?.into()),
            "--no-sequence" => o.no_sequence = true,
            "--tempo" => {
                o.tempo = Some(
                    value("--tempo")?
                        .parse()
                        .map_err(|_| "--tempo needs a number")?,
                )
            }
            "--play" => o.play = true,
            "--connect" => o.connect = true,
            "--render" => o.render = Some(value("--render")?.into()),
            "--seconds" => {
                o.seconds = value("--seconds")?
                    .parse()
                    .map_err(|_| "--seconds needs a number")?
            }
            "--sample-rate" => {
                o.sample_rate = value("--sample-rate")?
                    .parse()
                    .map_err(|_| "--sample-rate needs a number")?
            }
            other => return Err(format!("unknown option {other:?}, see --help")),
        }
    }
    Ok(o)
}

fn load_sequence(o: &Options) -> Result<Sequence, String> {
    if o.no_sequence {
        return Ok(Sequence::empty());
    }
    match &o.midi {
        Some(path) => {
            let bytes =
                std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            Sequence::from_smf(&bytes)
        }
        None => Ok(Sequence::demo()),
    }
}

/// Builds the graph. The returned instance (if any) owns the plugin and must
/// outlive the engine's use of it.
fn build_graph(
    o: &Options,
    sample_rate: f64,
    max_frames: usize,
) -> Result<(Graph, Option<ClapInstance>), String> {
    let mut graph = Graph::new(max_frames);
    let instance = match &o.plugin {
        Some(path) => {
            let lib = ClapLibrary::load(path)?;
            let mut inst = ClapInstance::new(&lib, o.plugin_id.as_deref())?;
            let d = inst.descriptor();
            println!(
                "plugin: {} {} by {} ({})",
                d.name, d.version, d.vendor, d.id
            );
            let proc = inst.activate(sample_rate, max_frames as u32)?;
            graph.add_node(Box::new(proc), 1.0);
            Some(inst)
        }
        None => {
            println!("no --plugin given, using the built-in test tone");
            graph.add_node(Box::new(TestTone::new(sample_rate)), 1.0);
            None
        }
    };
    Ok((graph, instance))
}

fn list_plugins(o: &Options) -> Result<(), String> {
    let path = o.plugin.as_ref().ok_or("--list-plugins needs --plugin")?;
    let lib = ClapLibrary::load(path)?;
    for d in lib.descriptors()? {
        println!(
            "{}\t{} {} by {}\t[{}]",
            d.id,
            d.name,
            d.version,
            d.vendor,
            d.features.join(", ")
        );
    }
    Ok(())
}

fn run_offline(o: &Options, out: &Path, sequence: Sequence, tempo: f64) -> Result<(), String> {
    const BLOCK: usize = 256;
    let sr = o.sample_rate;
    let (graph, instance) = build_graph(o, sr as f64, BLOCK)?;
    let (mut engine, mut handle) = Engine::new(graph, Transport::new(sr as f64, tempo), sequence);
    handle
        .send(Command::Play)
        .map_err(|_| "command queue full")?;

    let frames = (o.seconds.max(0.0) * sr as f64) as usize;
    let (l, r) = offline::render(&mut engine, frames, BLOCK);

    // this thread is the audio thread here, so it runs the shutdown block too
    handle
        .send(Command::Shutdown)
        .map_err(|_| "command queue full")?;
    let (mut sl, mut sr_) = ([0.0f32; 1], [0.0f32; 1]);
    engine.process(&[], &mut sl, &mut sr_);
    drop(engine);
    drop(instance);

    offline::write_wav(out, sr, &l, &r)?;
    let peak = l.iter().chain(&r).fold(0.0f32, |m, x| m.max(x.abs()));
    println!(
        "wrote {} ({:.1} s, peak {:.3})",
        out.display(),
        o.seconds,
        peak
    );
    Ok(())
}

#[cfg(feature = "jack")]
fn print_status(handle: &mini_daw::engine::EngineHandle, sequence_beats: f64) {
    let s = handle.status();
    let beats = s.position_beats();
    let bar = (beats / 4.0).floor() as u64 + 1;
    let beat = (beats % 4.0).floor() as u64 + 1;
    println!(
        "{}  {:.1} bpm  bar {bar} beat {beat}  (loop {sequence_beats} beats){}",
        if s.is_playing() { "playing" } else { "stopped" },
        s.tempo(),
        match s.dropped_events() {
            0 => String::new(),
            n => format!("  dropped events: {n}"),
        }
    );
}

#[cfg(feature = "jack")]
fn run_jack(o: &Options, sequence: Sequence, tempo: f64) -> Result<(), String> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    let (client, sr, buffer_size) = jack_backend::open()?;
    println!("JACK: {sr} Hz, {buffer_size} frames per block");
    let (graph, instance) = build_graph(o, sr as f64, buffer_size.max(1))?;
    let loop_beats = sequence.length_beats();
    let (engine, mut handle) = Engine::new(graph, Transport::new(sr as f64, tempo), sequence);
    let running = jack_backend::start(client, engine, o.connect)?;
    println!(
        "running as JACK client \"{}\". Connect MIDI to midi_in.",
        running.client().name()
    );
    print!("{}", &USAGE[USAGE.find("KEYS").unwrap()..]);
    if o.play {
        let _ = handle.send(Command::Play);
    }

    let quit = Arc::new(AtomicBool::new(false));
    {
        let quit = quit.clone();
        ctrlc::set_handler(move || quit.store(true, Ordering::SeqCst))
            .map_err(|e| e.to_string())?;
    }
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut line = String::new();
        while std::io::stdin()
            .read_line(&mut line)
            .map(|n| n > 0)
            .unwrap_or(false)
        {
            if tx.send(line.trim().to_string()).is_err() {
                break;
            }
            line.clear();
        }
    });

    while !quit.load(Ordering::SeqCst) {
        if let Some(inst) = &instance
            && inst.poll_main_thread()
        {
            println!("the plugin asked for a restart, not supported yet");
        }
        match rx.recv_timeout(Duration::from_millis(15)) {
            Ok(line) => {
                let mut words = line.split_whitespace();
                let cmd = match words.next() {
                    Some("p" | "play") => Some(Command::Play),
                    Some("s" | "stop") => Some(Command::Stop),
                    Some("r" | "rewind") => Some(Command::Rewind),
                    Some("t" | "tempo") => match words.next().and_then(|w| w.parse::<f64>().ok()) {
                        Some(bpm) => Some(Command::SetTempo(bpm)),
                        None => {
                            println!("usage: t 128");
                            None
                        }
                    },
                    Some("q" | "quit") => break,
                    Some("i" | "info") | None => None,
                    Some(other) => {
                        println!("unknown key {other:?}");
                        None
                    }
                };
                if let Some(cmd) = cmd {
                    if handle.send(cmd).is_err() {
                        println!("engine busy, try again");
                    }
                    std::thread::sleep(Duration::from_millis(30));
                }
                print_status(&handle, loop_beats);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // stdin closed (running in the background): keep playing until Ctrl-C
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(15))
            }
        }
    }

    println!("stopping");
    if !handle.shutdown(Duration::from_secs(2)) {
        eprintln!("audio thread did not confirm shutdown in time");
    }
    running.stop()?;
    drop(instance);
    Ok(())
}

fn main() {
    let result = (|| -> Result<(), String> {
        let o = parse_args()?;
        if o.list_plugins {
            return list_plugins(&o);
        }
        let sequence = load_sequence(&o)?;
        let tempo = o.tempo.or(sequence.file_tempo()).unwrap_or(120.0);
        match &o.render {
            Some(out) => run_offline(&o, out, sequence, tempo),
            #[cfg(feature = "jack")]
            None => run_jack(&o, sequence, tempo),
            #[cfg(not(feature = "jack"))]
            None => Err("built without JACK support, use --render FILE.wav".into()),
        }
    })();
    if let Err(e) = result {
        eprintln!("mini-daw: {e}");
        std::process::exit(1);
    }
}
