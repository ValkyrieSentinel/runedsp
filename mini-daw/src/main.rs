//! mini-daw command line.
//!
//! The demo song (bass, arpeggio, pad on the built-in RuneDSP), live:
//!     mini-daw --connect --play
//! A MIDI file, one track per part:
//!     mini-daw --midi song.mid --connect --play
//! A saved project:
//!     mini-daw --project song.daw --play
//! Render to a file, no JACK needed:
//!     mini-daw --render out.wav --seconds 8

use std::path::{Path, PathBuf};

use mini_daw::clap_host::ClapLibrary;
use mini_daw::engine::{Command, Engine, EngineHandle};
#[cfg(feature = "jack")]
use mini_daw::jack_backend;
use mini_daw::fx::{FxChainControls, FxKind, REVERB_PARAMS};
use mini_daw::mixer::{MIN_VOLUME_DB, Mixer, gain_to_db};
use mini_daw::offline;
use mini_daw::project::{self, ClipSpec, InstrumentSpec, ProjectSpec, Session, TrackSpec};
use mini_daw::synth_params::{BUILTIN_PRESETS, CC_MAP, PARAMS, ParamKind, SynthParams};
use mini_daw::transport::Transport;

const USAGE: &str = "\
mini-daw: a small DAW around RuneDSP. Tracks, each with an instrument (RuneDSP
built in, or a CLAP plugin) and a looped MIDI clip, go through a mixer to
JACK (or to a WAV file). A MIDI keyboard plays the selected track live.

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
    --render FILE.wav   Render offline instead of running on JACK
    --seconds N         Length of the offline render (default 8)
    --sample-rate HZ    Sample rate of the offline render (default 48000)
    -h, --help          This help

KEYS (JACK mode, type and press Enter):
    p  play      s  stop      r  rewind      t 128  set tempo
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
    fx 2 add eq        put an effect in the first free slot: eq, comp, delay
    fx 2 1 low_gain 3  change a setting of the effect in slot 1
                       (fx 2 2 sync 1/8. : a delay in step with the song)
    fx 2 1             show that effect's settings
    fx 2 1 bypass      switch slot 1 off and on
    fx 2 1 remove      empty slot 1
    meter              peak levels since the last look
    save-project F     save the song with the mixer and every sound
  built-in synth on the selected track:
    set cutoff 800     change a parameter (`params` lists them all)
    params             show every parameter and its value
    preset pad         load a built-in preset or a preset file
    presets            list the built-in presets
    save my.preset     save the current sound to a file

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
    render: Option<PathBuf>,
    seconds: f64,
    sample_rate: u32,
}

/// Turns a path typed on the command line into an absolute one, so it still
/// points at the same file when written into a project somewhere else.
fn absolute(p: impl Into<PathBuf>) -> PathBuf {
    let p = p.into();
    std::path::absolute(&p).unwrap_or(p)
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
            "--project" => o.project = Some(absolute(value("--project")?)),
            "--save-project" => o.save_project = Some(absolute(value("--save-project")?)),
            "--plugin" => o.plugin = Some(absolute(value("--plugin")?)),
            "--preset" => {
                let p = value("--preset")?;
                o.preset = Some(if mini_daw::synth_params::builtin_preset(&p).is_some() {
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

fn build(spec: &ProjectSpec, sample_rate: f64, max_frames: usize) -> Result<(Engine, EngineHandle, Session), String> {
    let (graph, session) = project::build(spec, sample_rate, max_frames)?;
    for w in &session.warnings {
        println!("{w}");
    }
    let (engine, handle) = Engine::new(graph, Transport::new(sample_rate, session.tempo));
    Ok((engine, handle, session))
}

fn print_params(params: Option<&SynthParams>) {
    for (i, p) in PARAMS.iter().enumerate() {
        let value = params.map(|s| s.get(i)).unwrap_or(p.default);
        let range = match p.kind {
            ParamKind::Choice(names) => names.join(" | "),
            ParamKind::Bool => "on | off".to_string(),
            _ => format!("{} .. {}{}", p.format(p.min), p.format(p.max), p.unit),
        };
        println!("{:24} {:>14}   {:18} {}", p.id, p.format(value), p.name, range);
    }
}

fn db_text(db: f32) -> String {
    if db <= mini_daw::mixer::MIN_VOLUME_DB {
        "-inf dB".into()
    } else {
        format!("{db:+.1} dB")
    }
}

fn pan_text(pan: f32) -> String {
    let pct = (pan * 100.0).round() as i32;
    match pct {
        0 => "C".into(),
        p if p < 0 => format!("L{}", -p),
        p => format!("R{p}"),
    }
}

fn clip_text(c: &ClipSpec, beats: f64) -> String {
    let what = match c {
        ClipSpec::None => return "no clip".into(),
        ClipSpec::Demo(n) => format!("demo:{n}"),
        ClipSpec::Midi { path, part } => {
            let file = path.file_name().map_or_else(|| path.display().to_string(), |f| f.to_string_lossy().into());
            match part {
                Some(n) => format!("{file}#{n}"),
                None => file,
            }
        }
    };
    format!("{what} ({} bars)", trim(beats / 4.0))
}

fn trim(x: f64) -> String {
    let s = format!("{x:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn print_tracks(session: &Session, mixer: &Mixer) {
    let selected = mixer.selected();
    println!("    #  {:14} {:16} {:>10} {:>5}  M S {:>10}  {:12} clip", "track", "instrument", "volume", "pan", "send", "fx");
    for (i, t) in session.tracks.iter().enumerate() {
        let s = &mixer.tracks()[i];
        println!(
            "{} {:2}  {:14} {:16} {:>10} {:>5}  {} {} {:>10}  {:12} {}",
            if i == selected { ">" } else { " " },
            i + 1,
            t.spec.name,
            t.instrument_name,
            db_text(s.volume_db()),
            pan_text(s.pan()),
            if s.is_muted() { "M" } else { "." },
            if s.is_soloed() { "S" } else { "." },
            if s.send_db() <= MIN_VOLUME_DB { "off".to_string() } else { db_text(s.send_db()) },
            fx_summary(s.fx()),
            clip_text(&t.spec.clip, t.clip_beats),
        );
    }
    println!(
        "       {:14} {:16} {:>10} {:>5}      {:>10}  -",
        "reverb return", "", db_text(mixer.reverb_return().volume_db()), "", ""
    );
    println!(
        "       {:14} {:16} {:>10} {:>5}      {:>10}  {}",
        "master", "", db_text(mixer.master().volume_db()), "", "", fx_summary(mixer.master().fx())
    );
}

fn meter_text(peaks: (f32, f32)) -> String {
    let peak = peaks.0.max(peaks.1);
    let db = gain_to_db(peak);
    let bar_len = if db.is_finite() { ((db + 60.0) / 2.0).clamp(0.0, 30.0) as usize } else { 0 };
    format!(
        "{:>9}  {}{}",
        if db.is_finite() { format!("{db:.1} dB") } else { "silent".into() },
        "#".repeat(bar_len),
        if peak > 1.0 { "  CLIP" } else { "" }
    )
}

fn print_meters(session: &Session, mixer: &Mixer) {
    for (i, t) in session.tracks.iter().enumerate() {
        println!("  {:2} {:14} {}", i + 1, t.spec.name, meter_text(mixer.tracks()[i].take_peaks()));
    }
    println!("     {:14} {}", "reverb", meter_text(mixer.reverb_return().take_peaks()));
    println!("     {:14} {}", "master", meter_text(mixer.master().take_peaks()));
}

fn save_project(session: &Session, mixer: &Mixer, tempo: f64, file: &Path) -> Result<(), String> {
    let file = absolute(file);
    let base = file.parent().unwrap_or(Path::new("."));
    let text = session.snapshot(mixer, tempo).to_text(base);
    std::fs::write(&file, text).map_err(|e| format!("cannot save {}: {e}", file.display()))
}

/// What a typed command did.
#[cfg_attr(not(feature = "jack"), allow(dead_code))]
enum Outcome {
    /// Handled; print the status line afterwards.
    Status,
    /// Handled, nothing more to print.
    Done,
    /// Send this to the engine, then print the status line.
    Send(Command),
    Quit,
}

/// Handles one typed line. Everything here runs on the control thread and
/// reaches the engine only through atomics and the command queue.
#[cfg_attr(not(feature = "jack"), allow(dead_code))]
fn command(line: &str, session: &Session, handle: &EngineHandle) -> Outcome {
    let words: Vec<&str> = line.split_whitespace().collect();
    let Some((&cmd, args)) = words.split_first() else {
        return Outcome::Status;
    };
    let mixer = handle.mixer();
    let tempo = handle.status().tempo();

    // `vol 2 -6` or `vol -6`: an optional track, then the rest
    let target = |args: &[&str], with_value: bool| -> Result<(usize, Vec<String>), String> {
        let explicit = if with_value { args.len() >= 2 } else { !args.is_empty() };
        if explicit {
            let i = session
                .find(args[0])
                .ok_or_else(|| format!("no track {:?}, see `tracks`", args[0]))?;
            Ok((i, args[1..].iter().map(|s| s.to_string()).collect()))
        } else {
            let i = mixer.selected();
            if i >= session.tracks.len() {
                return Err("no track selected, use `sel 1`".into());
            }
            Ok((i, args.iter().map(|s| s.to_string()).collect()))
        }
    };

    match cmd {
        "p" | "play" => Outcome::Send(Command::Play),
        "s" | "stop" => Outcome::Send(Command::Stop),
        "r" | "rewind" => Outcome::Send(Command::Rewind),
        "t" | "tempo" => match args.first().and_then(|w| w.parse::<f64>().ok()) {
            Some(bpm) => Outcome::Send(Command::SetTempo(bpm)),
            None => {
                println!("usage: t 128");
                Outcome::Done
            }
        },
        "q" | "quit" => Outcome::Quit,
        "i" | "info" => Outcome::Status,
        "tracks" | "mix" | "mixer" => {
            print_tracks(session, mixer);
            Outcome::Done
        }
        "meter" | "meters" => {
            print_meters(session, mixer);
            Outcome::Done
        }
        "sel" | "select" => {
            match args.first().map(|a| session.find(a)) {
                Some(Some(i)) => {
                    mixer.select(i);
                    let t = &session.tracks[i];
                    println!("selected {} {} ({})", i + 1, t.spec.name, t.instrument_name);
                }
                Some(None) => println!("no track {:?}, see `tracks`", args[0]),
                None => println!("usage: sel 2  (or a track name)"),
            }
            Outcome::Done
        }
        "vol" | "volume" | "pan" => {
            match target(args, true) {
                Ok((i, rest)) => match rest.first().and_then(|v| v.parse::<f32>().ok()) {
                    Some(v) => {
                        let s = &mixer.tracks()[i];
                        let name = &session.tracks[i].spec.name;
                        if cmd == "pan" {
                            println!("{name}: pan {}", pan_text(s.set_pan(v)));
                        } else {
                            println!("{name}: {}", db_text(s.set_volume_db(v)));
                        }
                    }
                    None if cmd == "pan" => println!("usage: pan 2 -0.5  (-1 left .. 1 right)"),
                    None => println!("usage: vol 2 -6  (dB, up to +6)"),
                },
                Err(e) => println!("{e}"),
            }
            Outcome::Done
        }
        "mute" | "solo" => {
            match target(args, false) {
                Ok((i, _)) => {
                    let s = &mixer.tracks()[i];
                    let name = &session.tracks[i].spec.name;
                    if cmd == "mute" {
                        s.set_mute(!s.is_muted());
                        println!("{name}: mute {}", if s.is_muted() { "on" } else { "off" });
                    } else {
                        s.set_solo(!s.is_soloed());
                        println!("{name}: solo {}", if s.is_soloed() { "on" } else { "off" });
                    }
                }
                Err(e) => println!("{e}"),
            }
            Outcome::Done
        }
        "master" => {
            match args.first().and_then(|v| v.parse::<f32>().ok()) {
                Some(v) => println!("master: {}", db_text(mixer.master().set_volume_db(v))),
                None => println!("usage: master -3"),
            }
            Outcome::Done
        }
        "save-project" => {
            match args {
                [file] => match save_project(session, mixer, tempo, Path::new(file)) {
                    Ok(()) => println!("saved {file}"),
                    Err(e) => println!("{e}"),
                },
                _ => println!("usage: save-project my-song.daw"),
            }
            Outcome::Done
        }
        "send" => {
            match args {
                [which, value] => match session.find(which) {
                    Some(i) => {
                        let v = if value.eq_ignore_ascii_case("off") { Some(MIN_VOLUME_DB) } else { value.parse::<f32>().ok() };
                        match v {
                            Some(v) => {
                                let db = mixer.tracks()[i].set_send_db(v);
                                println!("{}: reverb send {}", session.tracks[i].spec.name, db_text(db));
                            }
                            None => println!("usage: send 2 -12  (dB, or off)"),
                        }
                    }
                    None => println!("no track {which:?}, see `tracks`"),
                },
                _ => println!("usage: send 2 -12  (dB, or off)"),
            }
            Outcome::Done
        }
        "reverb" => {
            reverb_command(mixer, args);
            Outcome::Done
        }
        "fx" => {
            fx_command(session, mixer, args);
            Outcome::Done
        }
        "set" | "params" | "preset" | "presets" | "save" => {
            synth_command(session, mixer.selected(), cmd, args);
            Outcome::Done
        }
        other => {
            println!("unknown command {other:?}, see --help");
            Outcome::Done
        }
    }
}

/// `reverb`, `reverb decay 3`, `reverb return -2`.
#[cfg_attr(not(feature = "jack"), allow(dead_code))]
fn reverb_command(mixer: &Mixer, args: &[&str]) {
    let rev = mixer.reverb();
    match args {
        [] => {
            println!("  {:10} {}", "return", db_text(mixer.reverb_return().volume_db()));
            for (i, p) in REVERB_PARAMS.iter().enumerate() {
                println!("  {:10} {}{}   {}", p.id, p.format(rev.get(i)), p.unit, p.name);
            }
        }
        ["return", value] => match value.parse::<f32>() {
            Ok(v) => println!("reverb return: {}", db_text(mixer.reverb_return().set_volume_db(v))),
            Err(_) => println!("usage: reverb return -2"),
        },
        [id, value] => match rev.set_text(id, value) {
            Ok(v) => {
                let p = REVERB_PARAMS.iter().find(|p| p.id == *id).unwrap();
                println!("reverb {id} = {}{}", p.format(v), p.unit);
            }
            Err(e) => println!("{e}"),
        },
        _ => println!("usage: reverb decay 3  (or just `reverb` to see them all)"),
    }
}

fn fx_summary(chain: &FxChainControls) -> String {
    let names: Vec<String> = chain
        .slots()
        .iter()
        .filter_map(|s| s.kind().map(|k| if s.is_bypassed() { format!("({})", k.id()) } else { k.id().to_string() }))
        .collect();
    if names.is_empty() { "-".into() } else { names.join(" ") }
}

/// `fx TRACK [SLOT [PARAM VALUE | bypass | remove] | add KIND]`.
#[cfg_attr(not(feature = "jack"), allow(dead_code))]
fn fx_command(session: &Session, mixer: &Mixer, args: &[&str]) {
    const USAGE: &str = "usage: fx 2 | fx 2 add eq | fx 2 1 low_gain 3 | fx 2 1 bypass | fx 2 1 remove";
    let Some((&which, rest)) = args.split_first() else {
        println!("{USAGE}");
        return;
    };
    let (name, chain) = if which == "master" {
        ("master".to_string(), mixer.master().fx())
    } else {
        match session.find(which) {
            Some(i) => (session.tracks[i].spec.name.clone(), mixer.tracks()[i].fx()),
            None => {
                println!("no track {which:?}, see `tracks`");
                return;
            }
        }
    };
    let show_slot = |n: usize| {
        let s = &chain.slots()[n];
        match s.kind() {
            None => println!("{name} fx{}: empty", n + 1),
            Some(k) => {
                println!("{name} fx{}: {}{}", n + 1, k.name(), if s.is_bypassed() { " (bypassed)" } else { "" });
                for (i, p) in k.params().iter().enumerate() {
                    println!("    {:10} {}{}   {}", p.id, p.format(s.get(i)), p.unit, p.name);
                }
                if k == FxKind::Compressor {
                    println!("    most gain reduction since the last look: {:.1} dB", s.take_reduction());
                }
            }
        }
    };
    match rest {
        [] => {
            for n in 0..chain.slots().len() {
                show_slot(n);
            }
        }
        ["add", kind] => match FxKind::from_id(kind) {
            Ok(k) => match chain.first_free() {
                Some(n) => {
                    chain.slots()[n].set_kind(Some(k));
                    println!("{name} fx{}: {}", n + 1, k.name());
                }
                None => println!("{name}: all {} slots are taken, remove one first", chain.slots().len()),
            },
            Err(e) => println!("{e}"),
        },
        [slot, more @ ..] => {
            let Some(n) = slot.parse::<usize>().ok().filter(|n| (1..=chain.slots().len()).contains(n)).map(|n| n - 1) else {
                println!("{USAGE}");
                return;
            };
            let s = &chain.slots()[n];
            match more {
                [] => show_slot(n),
                ["remove"] => {
                    s.set_kind(None);
                    println!("{name} fx{}: empty", n + 1);
                }
                ["bypass"] if s.kind().is_some() => {
                    s.set_bypass(!s.is_bypassed());
                    println!("{name} fx{}: {}", n + 1, if s.is_bypassed() { "bypassed" } else { "on" });
                }
                [id, value] => match s.set_text(id, value) {
                    Ok(v) => {
                        let p = s.kind().unwrap().params().iter().find(|p| p.id == *id).unwrap();
                        println!("{name} fx{}: {id} = {}{}", n + 1, p.format(v), p.unit);
                    }
                    Err(e) => println!("{name} fx{}: {e}", n + 1),
                },
                _ => println!("{USAGE}"),
            }
        }
    }
}

/// The built-in synth's commands, on the selected track.
#[cfg_attr(not(feature = "jack"), allow(dead_code))]
fn synth_command(session: &Session, selected: usize, cmd: &str, args: &[&str]) {
    if cmd == "presets" {
        let names: Vec<&str> = BUILTIN_PRESETS.iter().map(|(n, _)| *n).collect();
        println!("built in: {}  (or a file: preset my.preset)", names.join(", "));
        return;
    }
    let Some(track) = session.tracks.get(selected) else {
        println!("no track selected, use `sel 1`");
        return;
    };
    let Some(params) = track.params.as_deref() else {
        println!(
            "track {} plays {}, `{cmd}` works only with the built-in synth",
            track.spec.name, track.instrument_name
        );
        return;
    };
    let name = &track.spec.name;
    match (cmd, args) {
        ("set", [id, value @ ..]) if !value.is_empty() => match params.set_text(id, &value.join(" ")) {
            Ok(v) => {
                let i = mini_daw::synth_params::index_of(id).unwrap();
                println!("{name}: {id} = {}{}", PARAMS[i].format(v), PARAMS[i].unit);
            }
            Err(e) => println!("{e}"),
        },
        ("set", _) => println!("usage: set cutoff 800"),
        ("params", _) => {
            println!("track {name}:");
            print_params(Some(params));
        }
        ("preset", [preset]) => match project::load_preset(params, preset) {
            Ok(warnings) => {
                for w in warnings {
                    println!("preset {preset}: {w}");
                }
                println!("{name}: preset {preset}");
            }
            Err(e) => println!("{e}"),
        },
        ("preset", _) => println!("usage: preset moog-bass"),
        ("save", [file]) => {
            let stem = Path::new(file).file_stem().and_then(|s| s.to_str()).unwrap_or("preset");
            match std::fs::write(file, params.to_preset(stem)) {
                Ok(()) => println!("saved {name}'s sound to {file}"),
                Err(e) => println!("cannot save {file}: {e}"),
            }
        }
        ("save", _) => println!("usage: save my.preset"),
        _ => {}
    }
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

fn print_lineup(session: &Session) {
    for (i, t) in session.tracks.iter().enumerate() {
        let sound = match (&t.params, &t.spec.preset) {
            (Some(_), Some(p)) => format!(", {}", Path::new(p).file_name().map_or(p.clone(), |f| f.to_string_lossy().into())),
            _ => String::new(),
        };
        println!(
            "track {}: {} ({}{sound}), {}",
            i + 1,
            t.spec.name,
            t.instrument_name,
            clip_text(&t.spec.clip, t.clip_beats)
        );
    }
}

fn run_offline(o: &Options, out: &Path, spec: &ProjectSpec) -> Result<(), String> {
    const BLOCK: usize = 256;
    let sr = o.sample_rate;
    let (mut engine, mut handle, session) = build(spec, sr as f64, BLOCK)?;
    print_lineup(&session);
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

    offline::write_wav(out, sr, &l, &r)?;
    println!("wrote {} ({:.1} s), peaks:", out.display(), o.seconds);
    print_meters(&session, handle.mixer());
    drop(session);
    Ok(())
}

#[cfg(feature = "jack")]
fn print_status(handle: &EngineHandle, session: &Session) {
    let s = handle.status();
    let beats = s.position_beats();
    let bar = (beats / 4.0).floor() as u64 + 1;
    let beat = (beats % 4.0).floor() as u64 + 1;
    let selected = session
        .tracks
        .get(handle.mixer().selected())
        .map_or("none".to_string(), |t| t.spec.name.clone());
    println!(
        "{}  {:.1} bpm  bar {bar} beat {beat}  keyboard: {selected}{}",
        if s.is_playing() { "playing" } else { "stopped" },
        s.tempo(),
        match s.dropped_events() {
            0 => String::new(),
            n => format!("  dropped events: {n}"),
        }
    );
}

#[cfg(feature = "jack")]
fn run_jack(o: &Options, spec: &ProjectSpec) -> Result<(), String> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    let (client, sr, buffer_size) = jack_backend::open()?;
    println!("JACK: {sr} Hz, {buffer_size} frames per block");
    let (engine, mut handle, session) = build(spec, sr as f64, buffer_size.max(1))?;
    print_lineup(&session);
    let running = jack_backend::start(client, engine, o.connect)?;
    println!(
        "running as JACK client \"{}\". Connect MIDI to midi_in.",
        running.client().name()
    );
    print!("{}", &USAGE[USAGE.find("KEYS").unwrap()..]);
    print_tracks(&session, handle.mixer());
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
        for t in &session.tracks {
            if let Some(inst) = &t.clap
                && inst.poll_main_thread()
            {
                println!("{}: the plugin asked for a restart, not supported yet", t.spec.name);
            }
        }
        match rx.recv_timeout(Duration::from_millis(15)) {
            Ok(line) => match command(&line, &session, &handle) {
                Outcome::Quit => break,
                Outcome::Done => {}
                Outcome::Status => print_status(&handle, &session),
                Outcome::Send(cmd) => {
                    if handle.send(cmd).is_err() {
                        println!("engine busy, try again");
                    }
                    std::thread::sleep(Duration::from_millis(30));
                    print_status(&handle, &session);
                }
            },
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
    drop(session);
    Ok(())
}

fn main() {
    let result = (|| -> Result<(), String> {
        let o = parse_args()?;
        if o.list_plugins {
            return list_plugins(&o);
        }
        if o.list_params {
            print_params(None);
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
        match &o.render {
            Some(out) => run_offline(&o, out, &spec),
            #[cfg(feature = "jack")]
            None => run_jack(&o, &spec),
            #[cfg(not(feature = "jack"))]
            None => Err("built without JACK support, use --render FILE.wav".into()),
        }
    })();
    if let Err(e) = result {
        eprintln!("mini-daw: {e}");
        std::process::exit(1);
    }
}
