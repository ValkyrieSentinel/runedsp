//! mini-daw command line.
//!
//! The demo song (bass, arpeggio, pad on the built-in RuneDSP), live:
//!     mini-daw --connect --play
//! A MIDI file, one track per part:
//!     mini-daw --midi song.mid --connect --play
//! A saved project:
//!     mini-daw --project song.daw --play
//! Export to a file, no JACK needed (WAV, FLAC, MP3 or MIDI):
//!     mini-daw --render song.wav --render song.mid --loops 2

use std::path::{Path, PathBuf};

use mini_daw::clap_host::ClapLibrary;
use mini_daw::control::{self, Console, absolute, export_text};
use mini_daw::engine::{Engine, EngineHandle};
use mini_daw::export::{self, Length, Settings};
#[cfg(feature = "jack")]
use mini_daw::jack_backend;
use mini_daw::project::{self, ClipSpec, InstrumentSpec, ProjectSpec, Session, TrackSpec};
use mini_daw::synth_params::CC_MAP;
use mini_daw::transport::Transport;

const USAGE: &str = "\
mini-daw: a small DAW around RuneDSP. Tracks, each with an instrument (RuneDSP
built in, or a CLAP plugin) and a looped MIDI clip, go through a mixer to
JACK (or to a file). A MIDI keyboard plays the selected track live.

USAGE:
    mini-daw [OPTIONS]

WHAT TO PLAY (default: the demo song, bass + arpeggio + pad):
    --project FILE      A project file (see `save-project`)
    --midi FILE         A MIDI file, one track per part (track or channel)
    --no-sequence       One empty track, for playing live only
    --save-project FILE Write what would play to a project file and exit

SOUND (applies to every track):
    --preset NAME|FILE  Built-in RuneDSP preset (init, moog-bass, pluck, pad)
                        or a preset file saved with `save`
    --plugin PATH       Host a CLAP file instead of the built-in synth
    --plugin-id ID      Which plugin in the file (default: the first one)
    --test-tone         Use a plain sine tone instead of any synth
    --list-params       List the built-in synth's parameters and exit
    --list-plugins      List the plugins in --plugin and exit

RUNNING:
    --tempo BPM         Tempo (default: the project's or MIDI file's, else 120)
    --play              Start the transport right away
    --connect           Connect outputs to the system playback ports
    --gui               Open the window instead of typing commands
                        (needs a build with --features gui)

EXPORT (no JACK needed; give --render more than once for several files):
    --render FILE       Export the song: FILE.wav, .flac, .mp3 or .mid
                        (MP3 needs a build with --features mp3)
    --track N|NAME      Only this track (with its reverb send)
    --loops N           Length in passes of the song (default 1)
    --bars N            Length in 4/4 bars
    --seconds N         Exact length in seconds, no tail
    --no-tail           Stop at the end of the song; by default the reverb
                        and delay ring out until they are quiet
    --bits N            16, 24 (default) or 32 (float, WAV only)
    --dither KIND       At 16 bits: shaped (default; the hiss moved up out
                        of the ear's most sensitive range), tpdf (flat) or off
    --normalize LUFS    Bring the file to this loudness, -40 to -5 (-14 for
                        streaming, -23 for broadcast); the true peak stays
                        under the limiter's ceiling (-1 dBTP unless the
                        project sets limiter.ceiling)
    --sample-rate HZ    Sample rate (default 48000)
    -h, --help          This help

KEYS (JACK mode, type and press Enter):
    p  play      s  stop      r  rewind      t 128  set tempo
    goto 5  jump to bar 5
    i  status    q  quit
  tracks and mixer (a track is its number or name; without one, the
  selected track):
    tracks             the mixer: every track's level, pan, mute, solo
    sel 2              select a track: the keyboard and synth commands go there
    vol 2 -6           track volume in dB (vol -6: the selected track)
    pan 2 -0.5         pan from -1 (left) to 1 (right)
    mute 2  solo 2     switch mute or solo on and off
    master -3          master volume in dB
    send 2 -12         track 2's send to the shared reverb in dB (send 2 off)
    reverb             the reverb's settings; reverb decay 3, reverb return -2
  effects (a track is its number, its name or master; slots 1 to 4):
    fx 2               track 2's effects
    fx 2 add eq        put an effect in the first free slot: eq, comp, delay,
                       drive, crush, chorus, flanger, phaser, autofilter,
                       tremolo, tape (or a preset: fx 2 add warm tape)
    fx 2 1 low_gain 3  change a setting of the effect in slot 1
                       (fx 2 2 sync 1/8. : a delay in step with the song)
    fx 2 1             show that effect's settings
    fx 2 1 bypass      switch slot 1 off and on
    fx 2 1 remove      empty slot 1
    fx 2 1 preset fuzz load an effect preset into slot 1
    fx 2 1 save my fx  save slot 1's effect as a preset
    fx presets         the effect presets (fx presets phaser: only those)
    meter              peak levels since the last look
    save-project F     save the song with the mixer and every sound
  recording and export:
    rec                record what you play into the selected track's clip
                       (starts playback if it is stopped)
    rec stop           keep the take: it becomes the clip, whole bars from
                       the bar it started in, saved as a MIDI file next to
                       the project (rec stop 1/16: notes moved to the grid)
    rec cancel         drop the take
    export F           export the song now: F.wav, .flac, .mp3 or .mid
                       (export F 2: track 2 only; export F loops 4,
                       export F bars 8, export F bits 16, export F notail,
                       export F normalize -14, export F dither tpdf)
    loudness           the master's loudness (EBU R128): momentary,
                       short-term, integrated, range and true peak
    loudness reset     start the integrated measurement over
    limiter -1         the master limiter's ceiling in dBTP (-12 to 0)
  built-in synth on the selected track:
    set cutoff 800     change a parameter (`params` lists them all)
    params             show every parameter and its value
    preset pad         load a built-in preset, a saved one or a preset file
    presets            list the built-in and saved presets
    save my-bass       save the current sound as a preset (in
                       ~/.config/mini-daw/presets, so every project has it)

MIDI CC (built-in synth): 1 morph, 7 gain, 71 resonance, 72 release,
    73 attack, 74 cutoff, 91 reverb, 93 chorus
";

#[derive(Debug)]
struct Options {
    project: Option<PathBuf>,
    save_project: Option<PathBuf>,
    plugin: Option<PathBuf>,
    preset: Option<String>,
    list_params: bool,
    test_tone: bool,
    plugin_id: Option<String>,
    list_plugins: bool,
    midi: Option<PathBuf>,
    no_sequence: bool,
    tempo: Option<f64>,
    play: bool,
    connect: bool,
    render: Vec<PathBuf>,
    seconds: Option<f64>,
    loops: Option<f64>,
    bars: Option<f64>,
    bits: Option<u16>,
    dither: mini_daw::dsp::dither::Dither,
    normalize: Option<f32>,
    track: Option<String>,
    no_tail: bool,
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    gui: bool,
    sample_rate: u32,
}

fn number(v: String, name: &str) -> Result<f64, String> {
    v.parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && *x > 0.0)
        .ok_or_else(|| format!("{name} needs a number above 0"))
}

fn parse_args() -> Result<Options, String> {
    let mut o = Options {
        project: None,
        save_project: None,
        plugin: None,
        preset: None,
        list_params: false,
        test_tone: false,
        plugin_id: None,
        list_plugins: false,
        midi: None,
        no_sequence: false,
        tempo: None,
        play: false,
        connect: false,
        render: Vec::new(),
        seconds: None,
        loops: None,
        bars: None,
        bits: None,
        dither: Default::default(),
        normalize: None,
        track: None,
        no_tail: false,
        gui: false,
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
            "--project" => o.project = Some(absolute(value("--project")?)),
            "--save-project" => o.save_project = Some(absolute(value("--save-project")?)),
            "--plugin" => o.plugin = Some(absolute(value("--plugin")?)),
            "--preset" => {
                let p = value("--preset")?;
                use mini_daw::project::{preset_path, presets_dir};
                let saved = !p.contains('/') && !Path::new(&p).exists() && preset_path(&presets_dir(), &p).exists();
                o.preset = Some(if mini_daw::synth_params::builtin_preset(&p).is_some() || saved {
                    p
                } else {
                    absolute(p).to_string_lossy().into_owned()
                });
            }
            "--list-params" => o.list_params = true,
            "--test-tone" => o.test_tone = true,
            "--plugin-id" => o.plugin_id = Some(value("--plugin-id")?),
            "--list-plugins" => o.list_plugins = true,
            "--midi" => o.midi = Some(absolute(value("--midi")?)),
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
            "--render" | "--export" => o.render.push(absolute(value("--render")?)),
            "--seconds" => o.seconds = Some(number(value("--seconds")?, "--seconds")?),
            "--loops" => o.loops = Some(number(value("--loops")?, "--loops")?),
            "--bars" => o.bars = Some(number(value("--bars")?, "--bars")?),
            "--bits" => o.bits = Some(number(value("--bits")?, "--bits")? as u16),
            "--dither" => {
                let v = value("--dither")?;
                o.dither = mini_daw::dsp::dither::Dither::parse(&v)
                    .ok_or_else(|| format!("--dither is shaped, tpdf or off, not {v:?}"))?;
            }
            "--normalize" => {
                let v = value("--normalize")?;
                o.normalize = Some(
                    v.parse::<f32>()
                        .ok()
                        .filter(|x| x.is_finite())
                        .ok_or("--normalize needs a loudness in LUFS, such as -14")?,
                );
            }
            "--track" => o.track = Some(value("--track")?),
            "--no-tail" => o.no_tail = true,
            "--gui" => {
                if !cfg!(feature = "gui") {
                    return Err("built without the window, rebuild with --features gui".into());
                }
                o.gui = true;
            }
            "--sample-rate" => {
                o.sample_rate = value("--sample-rate")?
                    .parse()
                    .map_err(|_| "--sample-rate needs a number")?
            }
            other => return Err(format!("unknown option {other:?}, see --help")),
        }
    }
    let sources = [o.project.is_some(), o.midi.is_some(), o.no_sequence];
    if sources.iter().filter(|&&x| x).count() > 1 {
        return Err("pick one of --project, --midi and --no-sequence".into());
    }
    if o.plugin.is_some() && o.test_tone {
        return Err("pick one of --plugin and --test-tone".into());
    }
    Ok(o)
}

/// The song the options describe.
fn project_spec(o: &Options) -> Result<ProjectSpec, String> {
    let instrument = if let Some(path) = &o.plugin {
        Some(InstrumentSpec::Plugin {
            path: path.clone(),
            id: o.plugin_id.clone(),
        })
    } else if o.test_tone {
        Some(InstrumentSpec::TestTone)
    } else {
        None
    };

    let mut spec = if let Some(path) = &o.project {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let base = path.parent().unwrap_or(Path::new("."));
        let (spec, warnings) = ProjectSpec::parse(&text, base).map_err(|e| format!("{}: {e}", path.display()))?;
        for w in warnings {
            println!("{}: {w}", path.display());
        }
        spec
    } else if let Some(path) = &o.midi {
        ProjectSpec::from_midi(path, InstrumentSpec::RuneDsp, None)?
    } else if o.no_sequence {
        ProjectSpec {
            tracks: vec![TrackSpec::new("live", InstrumentSpec::RuneDsp, ClipSpec::None)],
            ..ProjectSpec::default()
        }
    } else {
        ProjectSpec::demo()
    };

    for t in &mut spec.tracks {
        if let Some(i) = &instrument {
            t.instrument = i.clone();
        }
        if let Some(p) = &o.preset {
            t.preset = Some(p.clone());
            t.synth.clear();
        }
    }
    if o.tempo.is_some() {
        spec.tempo = o.tempo;
    }
    if o.midi.is_some() && o.preset.is_none() && instrument.is_none() {
        // one sound for every part of a MIDI file sounds better than init
        for t in &mut spec.tracks {
            t.preset = Some("pluck".into());
        }
    }
    Ok(spec)
}

#[cfg_attr(not(feature = "jack"), allow(dead_code))]
fn build(spec: &ProjectSpec, sample_rate: f64, max_frames: usize) -> Result<(Engine, EngineHandle, Session), String> {
    let (graph, session) = project::build(spec, sample_rate, max_frames)?;
    for w in &session.warnings {
        println!("{w}");
    }
    let (engine, handle) = Engine::new(graph, Transport::new(sample_rate, session.tempo));
    Ok((engine, handle, session))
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


fn run_offline(o: &Options, spec: &ProjectSpec) -> Result<(), String> {
    let track = match &o.track {
        Some(which) => Some(find_track(spec, which).ok_or_else(|| format!("no track {which:?}"))?),
        None => None,
    };
    let length = match (o.seconds, o.bars, o.loops) {
        (Some(s), _, _) => Length::Seconds(s),
        (None, Some(b), _) => Length::Bars(b),
        (None, None, Some(l)) => Length::Loops(l),
        _ => Length::Loops(1.0),
    };
    let settings = Settings {
        sample_rate: o.sample_rate,
        bits: o.bits,
        length,
        tail: !o.no_tail && o.seconds.is_none(),
        track,
        dither: o.dither,
        normalize: o.normalize,
    };
    for file in &o.render {
        let report = export::export(spec, file, &settings)?;
        println!("{}", export_text(file, &report, &settings));
    }
    Ok(())
}

/// A track of a spec by number (from 1) or name.
fn find_track(spec: &ProjectSpec, which: &str) -> Option<usize> {
    if let Ok(n) = which.parse::<usize>() {
        return (n >= 1 && n <= spec.tracks.len()).then(|| n - 1);
    }
    spec.tracks.iter().position(|t| t.name == which)
}



/// Prints what commands wrote, in the terminal.
fn print_console(con: &Console) {
    for line in con.drain() {
        println!("{line}");
    }
}

#[cfg(feature = "jack")]
fn run_jack(o: &Options, spec: &ProjectSpec) -> Result<(), String> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let (client, sr, buffer_size) = jack_backend::open()?;
    println!("JACK: {sr} Hz, {buffer_size} frames per block");
    let (engine, handle, session) = build(spec, sr as f64, buffer_size.max(1))?;
    let dir = match &o.project {
        Some(p) => p.parent().map(Path::to_path_buf).unwrap_or_else(|| ".".into()),
        None => std::env::current_dir().unwrap_or_else(|_| ".".into()),
    };
    let studio = control::Studio::new(sr, dir);
    let running = jack_backend::start(client, engine, o.connect)?;
    println!(
        "running as JACK client \"{}\". Connect MIDI to midi_in.",
        running.client().name()
    );

    let quit = Arc::new(AtomicBool::new(false));
    {
        let quit = quit.clone();
        ctrlc::set_handler(move || quit.store(true, Ordering::SeqCst))
            .map_err(|e| e.to_string())?;
    }

    #[cfg(feature = "gui")]
    if o.gui {
        let mut handle = handle;
        if o.play {
            let _ = handle.send(mini_daw::engine::Command::Play);
        }
        let title = match &o.project {
            Some(p) => format!("mini-daw - {}", p.file_name().map_or_else(|| p.display().to_string(), |f| f.to_string_lossy().into())),
            None => "mini-daw".to_string(),
        };
        let stop_audio = Box::new(move || {
            if let Err(e) = running.stop() {
                eprintln!("{e}");
            }
        });
        let connect = o.connect;
        let open = mini_daw::gui::run(mini_daw::gui::Parts {
            title,
            project: o.project.clone(),
            session,
            handle,
            studio,
            quit,
            stop_audio,
        })?;
        return match open {
            Some(project) => start_again(&project, connect),
            None => Ok(()),
        };
    }

    let session = run_terminal(o, session, handle, studio, quit);
    running.stop()?;
    // plugins (in the session) must outlive the engine, which JACK held
    drop(session);
    Ok(())
}

/// Replaces this process with mini-daw's window on `project`: the window's
/// open dialog ends up here once JACK has stopped.
#[cfg(feature = "gui")]
fn start_again(project: &std::path::Path, connect: bool) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| format!("cannot find mini-daw to start again: {e}"))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--gui").arg("--project").arg(project);
    if connect {
        cmd.arg("--connect");
    }
    Err(format!("cannot start mini-daw again: {}", cmd.exec()))
}

/// The typed-command loop: reads stdin until `q` or Ctrl-C. Hands the
/// session back so the caller drops it only after JACK has stopped.
#[cfg(feature = "jack")]
fn run_terminal(
    o: &Options,
    mut session: Session,
    mut handle: EngineHandle,
    mut studio: control::Studio,
    quit: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Session {
    use mini_daw::control::Outcome;
    use mini_daw::engine::Command;
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;
    use std::time::Duration;

    let con = studio.console.clone();
    control::print_lineup(&con, &session);
    print_console(&con);
    print!("{}", &USAGE[USAGE.find("KEYS").unwrap()..]);
    control::print_tracks(&con, &session, handle.mixer());
    print_console(&con);
    if o.play {
        let _ = handle.send(Command::Play);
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
        studio.poll(&mut handle);
        for t in &session.tracks {
            if let Some(inst) = &t.clap
                && inst.poll_main_thread()
            {
                println!("{}: the plugin asked for a restart, not supported yet", t.spec.name);
            }
        }
        // exports report back from their own thread
        print_console(&con);
        match rx.recv_timeout(Duration::from_millis(15)) {
            Ok(line) => {
                let outcome = control::command(&line, &mut session, &mut handle, &mut studio);
                print_console(&con);
                match outcome {
                    Outcome::Quit => break,
                    Outcome::Done => {}
                    Outcome::Status => control::print_status(&con, &handle, &session),
                    Outcome::Send(cmd) => {
                        if handle.send(cmd).is_err() {
                            println!("engine busy, try again");
                        }
                        std::thread::sleep(Duration::from_millis(30));
                        control::print_status(&con, &handle, &session);
                    }
                }
                print_console(&con);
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
    session
}

fn main() {
    let result = (|| -> Result<(), String> {
        let o = parse_args()?;
        if o.list_plugins {
            return list_plugins(&o);
        }
        if o.list_params {
            let con = Console::default();
            control::print_params(&con, None);
            print_console(&con);
            println!("\nMIDI CC:");
            for (cc, id) in CC_MAP {
                println!("  CC{cc:<3} {id}");
            }
            return Ok(());
        }
        let spec = project_spec(&o)?;
        if let Some(file) = &o.save_project {
            let base = file.parent().unwrap_or(Path::new("."));
            std::fs::write(file, spec.to_text(base))
                .map_err(|e| format!("cannot save {}: {e}", file.display()))?;
            println!("saved {} ({} tracks)", file.display(), spec.tracks.len());
            return Ok(());
        }
        if !o.render.is_empty() {
            return run_offline(&o, &spec);
        }
        #[cfg(feature = "jack")]
        return run_jack(&o, &spec);
        #[cfg(not(feature = "jack"))]
        Err("built without JACK support, use --render FILE.wav".into())
    })();
    if let Err(e) = result {
        eprintln!("mini-daw: {e}");
        std::process::exit(1);
    }
}
