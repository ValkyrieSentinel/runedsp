//! The control side shared by the terminal and the window: typed commands,
//! recording takes and starting exports. Everything here runs on the control
//! thread and reaches the engine only through atomics and the engine's
//! lock-free queues, so the audio thread never waits on it.
//!
//! Commands write their answers to a [`Console`] instead of stdout, so the
//! terminal prints them and the window shows them.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::engine::{Command, EngineHandle, EngineStatus};
use crate::export::{self, Length, Settings};
use crate::fx::{self, FxChainControls, FxKind, REVERB_PARAMS};
use crate::midi_out::{self, MidiPart};
use crate::mixer::{MIN_VOLUME_DB, Mixer, gain_to_db};
use crate::project::{self, ClipSpec, InstrumentSpec, ItemSpec, Session, TrackSpec};
use crate::recovery::{self, Autosave};
use crate::rt;
use crate::sequence::{DEMO_CLIPS, SeqEvent, Sequence};
use crate::synth_params::{BUILTIN_PRESETS, PARAMS, ParamKind, SynthParams};

/// Where commands write their answers. Cheap to clone; clones share the same
/// lines, so an export running on another thread can report back.
#[derive(Clone, Default)]
pub struct Console {
    lines: Arc<Mutex<Vec<String>>>,
}

impl Console {
    pub fn say(&self, line: impl Into<String>) {
        if let Ok(mut lines) = self.lines.lock() {
            lines.push(line.into());
        }
    }

    /// Takes every line written since the last call, oldest first.
    pub fn drain(&self) -> Vec<String> {
        self.lines.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default()
    }
}

/// `say!(con, "...", args)`: like `println!`, into a [`Console`].
macro_rules! say {
    ($con:expr, $($arg:tt)*) => {
        $con.say(format!($($arg)*))
    };
}

/// Turns a path typed on the command line into an absolute one, so it still
/// points at the same file when written into a project somewhere else.
/// points at the same file when written into a project somewhere else.
pub fn absolute(p: impl Into<PathBuf>) -> PathBuf {
    let p = p.into();
    std::path::absolute(&p).unwrap_or(p)
}

pub fn print_params(con: &Console, params: Option<&SynthParams>) {
    for (i, p) in PARAMS.iter().enumerate() {
        let value = params.map(|s| s.get(i)).unwrap_or(p.default);
        let range = match p.kind {
            ParamKind::Choice(names) => names.join(" | "),
            ParamKind::Bool => "on | off".to_string(),
            _ => format!("{} .. {}{}", p.format(p.min), p.format(p.max), p.unit),
        };
        say!(con, "{:24} {:>14}   {:18} {}", p.id, p.format(value), p.name, range);
    }
}

pub fn db_text(db: f32) -> String {
    if db <= crate::mixer::MIN_VOLUME_DB {
        "-inf dB".into()
    } else {
        format!("{db:+.1} dB")
    }
}

pub fn pan_text(pan: f32) -> String {
    let pct = (pan * 100.0).round() as i32;
    match pct {
        0 => "C".into(),
        p if p < 0 => format!("L{}", -p),
        p => format!("R{p}"),
    }
}

pub fn clip_text(c: &ClipSpec, beats: f64) -> String {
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

/// What a track plays along the song, in a few words.
pub fn items_text(t: &crate::project::SessionTrack) -> String {
    match (t.spec.items.as_slice(), t.clips.as_slice()) {
        ([], _) => "no clip".into(),
        ([i], [c]) if i.length.is_none() => clip_text(&i.clip, c.length_beats()),
        (items, _) => format!("{} clips", items.len()),
    }
}

pub fn trim(x: f64) -> String {
    let s = format!("{x:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn print_tracks(con: &Console, session: &Session, mixer: &Mixer) {
    let selected = mixer.selected();
    say!(con, "    #  {:14} {:16} {:>10} {:>5}  M S {:>10}  {:12} clip", "track", "instrument", "volume", "pan", "send", "fx");
    for (i, t) in session.tracks.iter().enumerate() {
        let s = &mixer.tracks()[i];
        say!(
            con,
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
            items_text(t),
        );
    }
    say!(
        con,
        "       {:14} {:16} {:>10} {:>5}      {:>10}  -",
        "reverb return", "", db_text(mixer.reverb_return().volume_db()), "", ""
    );
    say!(
        con,
        "       {:14} {:16} {:>10} {:>5}      {:>10}  {}",
        "master", "", db_text(mixer.master().volume_db()), "", "", fx_summary(mixer.master().fx())
    );
}

/// `M -14.2  S -14.8  I -15.1 LUFS  LRA 6.3 LU  TP -1.2 dBTP`.
pub fn loudness_text(r: &crate::dsp::loudness::Reading) -> String {
    let v = |x: Option<f64>| x.map_or("-".to_string(), |x| format!("{x:.1}"));
    format!(
        "M {}  S {}  I {} LUFS  LRA {} LU  TP {} dBTP",
        v(r.momentary),
        v(r.short_term),
        v(r.integrated),
        v(r.range),
        v(r.true_peak_db)
    )
}

pub fn meter_text(peaks: (f32, f32)) -> String {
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

pub fn print_meters(con: &Console, session: &Session, mixer: &Mixer) {
    for (i, t) in session.tracks.iter().enumerate() {
        say!(con, "  {:2} {:14} {}", i + 1, t.spec.name, meter_text(mixer.tracks()[i].take_peaks()));
    }
    say!(con, "     {:14} {}", "reverb", meter_text(mixer.reverb_return().take_peaks()));
    say!(con, "     {:14} {}", "master", meter_text(mixer.master().take_peaks()));
}

pub fn print_status(con: &Console, handle: &EngineHandle, session: &Session) {
    let st = handle.status();
    let pos_beats = st.position_beats();
    let bar = (pos_beats / 4.0).floor() as u64 + 1;
    let beat_in_bar = (pos_beats.rem_euclid(4.0)) + 1.0;
    let state = if st.is_playing() { "playing" } else { "stopped" };
    say!(
        con,
        "{state}  bar {bar} beat {beat_in_bar:.2}  tempo {:.1} BPM  tracks {}  song {} bars",
        st.tempo(),
        session.tracks.len(),
        trim(session.song_beats() / 4.0),
    );
    if let Some(warning) = health_warning(st) {
        say!(con, "{warning}");
    }
}

/// One line on how the audio thread is doing (`rt` command, window).
pub fn health_text(st: &EngineStatus) -> String {
    let sched = match st.scheduling() {
        Some(s) if s.is_realtime() => format!("real-time ({} {})", s.policy_name(), s.priority),
        Some(s) => format!("NOT real-time ({})", s.policy_name()),
        None => "scheduling not known yet".into(),
    };
    format!(
        "audio thread: {sched}, load now {:.0}% (most {:.0}%), xruns {}, late blocks {}, allocations {}",
        st.take_peak_load() * 100.0,
        st.max_load() * 100.0,
        st.xruns(),
        st.late_blocks(),
        rt::audio_allocations(),
    )
}

/// A line worth showing unasked when something is wrong with the audio
/// thread: not real-time, failed, or allocating.
pub fn health_warning(st: &EngineStatus) -> Option<String> {
    if st.audio_failed() {
        return Some("the audio engine stopped after a bug and plays silence: save the song and start mini-daw again".into());
    }
    if let Some(s) = st.scheduling()
        && !s.is_realtime()
    {
        return Some(format!(
            "the audio thread is not real-time ({}): expect clicks under load. Start JACK with -R and see \"Real-time setup\" in the README",
            s.policy_name()
        ));
    }
    let allocs = rt::audio_allocations();
    if allocs > 0 {
        return Some(format!(
            "the audio thread allocated memory {allocs} times (a plugin, or a bug): this can click. `rt` shows more"
        ));
    }
    None
}

/// Saves the song to `file` and returns the text written. The file is
/// replaced in one step, so a crash while saving leaves the old one whole.
pub fn save_project_text(session: &mut Session, mixer: &Mixer, tempo: f64, file: &Path) -> Result<String, String> {
    let file = absolute(file);
    let base = file.parent().unwrap_or(Path::new("."));
    // clips made here (recorded, drawn, built-in kick...) have no file yet:
    // write each next to the project so the project can point at it
    session.keep_clips(base, tempo)?;
    let text = session.snapshot(mixer, tempo).to_text(base);
    recovery::write_atomic(&file, text.as_bytes()).map_err(|e| format!("cannot save {}: {e}", file.display()))?;
    Ok(text)
}

pub fn save_project(session: &mut Session, mixer: &Mixer, tempo: f64, file: &Path) -> Result<(), String> {
    save_project_text(session, mixer, tempo, file).map(|_| ())
}

/// What a typed command did.
pub enum Outcome {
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
pub fn command(line: &str, session: &mut Session, handle: &mut EngineHandle, studio: &mut Studio) -> Outcome {
    let con = studio.console.clone();
    let words: Vec<&str> = line.split_whitespace().collect();
    let Some((&cmd, args)) = words.split_first() else {
        return Outcome::Status;
    };
    match cmd {
        "rec" | "record" => return rec_command(args, session, handle, studio),
        "export" => {
            export_command(args, session, handle, studio);
            return Outcome::Done;
        }
        _ => {}
    }
    let mixer_arc = Arc::clone(handle.mixer());
    let mixer: &Mixer = &mixer_arc;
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
        "g" | "goto" => match args.first().and_then(|w| w.parse::<f64>().ok()).filter(|b| *b >= 1.0) {
            Some(bar) => Outcome::Send(Command::Locate((bar - 1.0) * 4.0)),
            None => {
                say!(con, "usage: goto 5  (a bar, from 1; 5.5 is the middle of bar 5)");
                Outcome::Done
            }
        },
        "t" | "tempo" => match args.first().and_then(|w| w.parse::<f64>().ok()) {
            Some(bpm) => Outcome::Send(Command::SetTempo(bpm)),
            None => {
                say!(con, "usage: t 128");
                Outcome::Done
            }
        },
        "q" | "quit" => Outcome::Quit,
        "i" | "info" => Outcome::Status,
        "rt" => {
            say!(con, "{}", health_text(handle.status()));
            Outcome::Done
        }
        "tracks" | "mix" | "mixer" => {
            print_tracks(&con, session, mixer);
            Outcome::Done
        }
        "meter" | "meters" => {
            print_meters(&con, session, mixer);
            Outcome::Done
        }
        "sel" | "select" => {
            match args.first().map(|a| session.find(a)) {
                Some(Some(i)) => {
                    mixer.select(i);
                    let t = &session.tracks[i];
                    say!(con, "selected {} {} ({})", i + 1, t.spec.name, t.instrument_name);
                }
                Some(None) => say!(con, "no track {:?}, see `tracks`", args[0]),
                None => say!(con, "usage: sel 2  (or a track name)"),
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
                            say!(con, "{name}: pan {}", pan_text(s.set_pan(v)));
                        } else {
                            say!(con, "{name}: {}", db_text(s.set_volume_db(v)));
                        }
                    }
                    None if cmd == "pan" => say!(con, "usage: pan 2 -0.5  (-1 left .. 1 right)"),
                    None => say!(con, "usage: vol 2 -6  (dB, up to +6)"),
                },
                Err(e) => say!(con, "{e}"),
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
                        say!(con, "{name}: mute {}", if s.is_muted() { "on" } else { "off" });
                    } else {
                        s.set_solo(!s.is_soloed());
                        say!(con, "{name}: solo {}", if s.is_soloed() { "on" } else { "off" });
                    }
                }
                Err(e) => say!(con, "{e}"),
            }
            Outcome::Done
        }
        "loudness" | "lufs" => {
            let bus = mixer.master_bus();
            if args.first() == Some(&"reset") {
                bus.loudness().request_reset();
                say!(con, "loudness: measuring from now");
            } else {
                say!(con, "{}", loudness_text(&bus.loudness().reading()));
            }
            Outcome::Done
        }
        "limiter" => {
            let bus = mixer.master_bus();
            match args.first().map(|v| v.parse::<f32>()) {
                Some(Ok(v)) => {
                    bus.set_ceiling_db(v);
                    say!(con, "limiter: ceiling {:.1} dBTP", bus.ceiling_db());
                }
                Some(Err(_)) => say!(con, "usage: limiter -1  (the ceiling in dBTP, -12 to 0)"),
                None => say!(
                    con,
                    "limiter: ceiling {:.1} dBTP, {}",
                    bus.ceiling_db(),
                    match bus.take_gain_reduction_db() {
                        g if g < -0.05 => format!("reducing up to {:.1} dB since the last look", -g),
                        _ => "idle since the last look".to_string(),
                    }
                ),
            }
            Outcome::Done
        }
        "master" => {
            match args.first().and_then(|v| v.parse::<f32>().ok()) {
                Some(v) => say!(con, "master: {}", db_text(mixer.master().set_volume_db(v))),
                None => say!(con, "usage: master -3"),
            }
            Outcome::Done
        }
        "save-project" => {
            match args {
                [file] => match save_project_text(session, mixer, tempo, Path::new(file)) {
                    Ok(text) => {
                        studio.autosave.saved(&absolute(file), text);
                        say!(con, "saved {file}")
                    }
                    Err(e) => say!(con, "{e}"),
                },
                _ => say!(con, "usage: save-project my-song.daw"),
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
                                say!(con, "{}: reverb send {}", session.tracks[i].spec.name, db_text(db));
                            }
                            None => say!(con, "usage: send 2 -12  (dB, or off)"),
                        }
                    }
                    None => say!(con, "no track {which:?}, see `tracks`"),
                },
                _ => say!(con, "usage: send 2 -12  (dB, or off)"),
            }
            Outcome::Done
        }
        "reverb" => {
            reverb_command(&con, mixer, args);
            Outcome::Done
        }
        "fx" => {
            fx_command(&con, session, mixer, args);
            Outcome::Done
        }
        "set" | "params" | "preset" | "presets" | "save" => {
            synth_command(&con, session, mixer.selected(), cmd, args);
            Outcome::Done
        }
        "add-track" => {
            // `add-track NAME [CLIP]`: an empty track, or one with a built-in
            // clip (see `clip`) and the sound that suits it
            let Some(&name) = args.first() else {
                say!(con, "usage: add-track NAME [CLIP]  (CLIP: {} or none)", DEMO_CLIPS.join(", "));
                return Outcome::Done;
            };
            let kind = args.get(1).copied().unwrap_or("none");
            let clip = match kind {
                "none" => None,
                k => match Sequence::demo_clip(k) {
                    Some(c) => Some(c),
                    None => {
                        say!(con, "no built-in clip {k:?}: {} or none", DEMO_CLIPS.join(", "));
                        return Outcome::Done;
                    }
                },
            };
            let mut spec = TrackSpec::new(name, InstrumentSpec::RuneDsp, ClipSpec::None);
            spec.preset = match kind {
                "kick" => Some("danger-kick".into()),
                "bass" | "danger-bass" => Some("moog-bass".into()),
                "arp" | "danger-lead" => Some("pluck".into()),
                "pad" => Some("pad".into()),
                _ => None,
            };
            let index = match session.add_track(spec, studio.sample_rate as f64, handle) {
                Ok(i) => i,
                Err(e) => {
                    say!(con, "{e}");
                    return Outcome::Done;
                }
            };
            if let Some(c) = clip {
                let len = c.length_beats();
                session.add_item(index, ItemSpec::at(ClipSpec::Demo(kind.into()), 0.0, len), c);
            }
            mixer.select(index);
            let _ = send_song(session, handle);
            say!(con, "added track {}: {name}", index + 1);
            Outcome::Done
        }
        "clip" => {
            // `clip NAME`: a built-in clip at the start of the selected track
            let selected = mixer.selected();
            if selected >= session.tracks.len() {
                say!(con, "no track selected, use `sel 1`");
                return Outcome::Done;
            }
            let track_name = session.tracks[selected].spec.name.clone();
            match args.first().copied() {
                Some(name) => match Sequence::demo_clip(name) {
                    Some(seq) => {
                        let len = seq.length_beats();
                        session.clear_range(selected, 0.0, len);
                        session.add_item(selected, ItemSpec::at(ClipSpec::Demo(name.into()), 0.0, len), seq);
                        let _ = send_song(session, handle);
                        say!(con, "{track_name}: clip demo:{name}");
                    }
                    None => say!(con, "no built-in clip {name:?}: {}", DEMO_CLIPS.join(", ")),
                },
                None => say!(con, "usage: clip NAME  ({})", DEMO_CLIPS.join(", ")),
            }
            Outcome::Done
        }
        "sc" => {
            let sc = mixer.sidechain();
            match args {
                ["off"] => {
                    sc.set_enabled(false);
                    say!(con, "sidechain: off");
                }
                [src, dst, amt, atk, rel] => {
                    let Some(src_idx) = session.find(src) else {
                        say!(con, "no source track {src:?}, see `tracks`");
                        return Outcome::Done;
                    };
                    let Some(dst_idx) = session.find(dst) else {
                        say!(con, "no target track {dst:?}, see `tracks`");
                        return Outcome::Done;
                    };
                    let (Ok(amt), Ok(atk), Ok(rel)) =
                        (amt.parse::<f32>(), atk.parse::<f32>(), rel.parse::<f32>())
                    else {
                        say!(con, "usage: sc SRC DST AMT ATK_MS REL_MS  |  sc off");
                        return Outcome::Done;
                    };
                    if !amt.is_finite() || !atk.is_finite() || !rel.is_finite() {
                        say!(con, "sidechain params must be finite numbers");
                        return Outcome::Done;
                    }
                    let amt: f32 = amt.clamp(0.0, 1.0);
                    let atk: f32 = atk.clamp(0.1, 500.0);
                    let rel: f32 = rel.clamp(1.0, 2000.0);
                    sc.set_route(src_idx, dst_idx, amt, atk, rel);
                    say!(
                        con,
                        "sidechain: {} -> {} amt={amt:.2} atk={atk:.1}ms rel={rel:.1}ms",
                        session.tracks[src_idx].spec.name,
                        session.tracks[dst_idx].spec.name
                    );
                }
                _ => say!(con, "usage: sc SRC DST AMT ATK_MS REL_MS  |  sc off"),
            }
            Outcome::Done
        }
        other => {
            say!(con, "unknown command {other:?}, see --help");
            Outcome::Done
        }
    }
}

/// The control side of recording and export while JACK runs.
pub struct Studio {
    sample_rate: u32,
    /// Where takes are saved: the project's folder, or the current one.
    dir: PathBuf,
    take: Option<Take>,
    incoming: Vec<SeqEvent>,
    /// Where every command writes its answers.
    pub console: Console,
    /// Saves the song every few minutes (see `guard`).
    pub autosave: Autosave,
    /// The audio failure has been handled (saved and said).
    audio_failure_seen: bool,
}

/// A recording in progress.
struct Take {
    track: usize,
    /// Song position when it started, in beats.
    start: f64,
    events: Vec<SeqEvent>,
}

impl Studio {
    /// `dir` is where takes are saved.
    pub fn new(sample_rate: u32, dir: PathBuf) -> Self {
        Studio {
            sample_rate,
            dir,
            take: None,
            incoming: Vec::with_capacity(4096),
            console: Console::default(),
            autosave: Autosave::new(None),
            audio_failure_seen: false,
        }
    }

    /// Keeps the work safe; call as often as `poll`. Autosaves when it is
    /// time, and right away if the audio thread failed.
    pub fn guard(&mut self, session: &Session, handle: &EngineHandle) {
        let st = handle.status();
        let tempo = st.tempo();
        if st.audio_failed() && !self.audio_failure_seen {
            self.audio_failure_seen = true;
            let saved = match self.autosave.save_now(session, handle.mixer(), tempo) {
                Ok(Some(p)) => format!(" The song is autosaved in {}.", p.display()),
                Ok(None) => " The song was already saved.".into(),
                Err(e) => format!(" Autosave failed too: {e}."),
            };
            self.console.say(format!(
                "the audio engine stopped after a bug and plays silence.{saved} Start mini-daw again; details in {}",
                recovery::crash_log().display()
            ));
            return;
        }
        if let Some(Err(e)) = self.autosave.tick(session, handle.mixer(), tempo) {
            self.console.say(e);
        }
    }

    /// Saves the song to the autosave now, for when something went wrong on
    /// the control side or mini-daw is quitting. Says where.
    pub fn save_for_safety(&mut self, session: &Session, handle: &EngineHandle) {
        match self.autosave.save_now(session, handle.mixer(), handle.status().tempo()) {
            Ok(Some(p)) => self.console.say(format!("unsaved changes kept in {}", p.display())),
            Ok(None) => {}
            Err(e) => self.console.say(e),
        }
    }

    /// Collects what the engine recorded and frees clips it is done with.
    /// Call often: the engine's queue is finite.
    pub fn poll(&mut self, handle: &mut EngineHandle) {
        self.incoming.clear();
        handle.take_recorded(&mut self.incoming);
        if let Some(t) = &mut self.take {
            t.events.append(&mut self.incoming);
        }
        handle.free_old_clips();
    }

    /// The track a take is being recorded on, if one is.
    /// The folder takes are saved in: the project's, or the current one.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn recording(&self) -> Option<usize> {
        self.take.as_ref().map(|t| t.track)
    }

    /// Where the take being recorded started, in beats.
    pub fn recording_start(&self) -> Option<f64> {
        self.take.as_ref().map(|t| t.start)
    }
}

/// `1/16` as a length in beats (0.25).
pub fn parse_grid(text: &str) -> Option<f64> {
    let (n, d) = text.split_once('/')?;
    let (n, d) = (n.parse::<f64>().ok()?, d.parse::<f64>().ok()?);
    (n > 0.0 && d > 0.0).then(|| 4.0 * n / d)
}

/// A free name for a take: `bass-take1.mid`, `bass-take2.mid`, ...
pub fn take_file(dir: &Path, track: &str) -> PathBuf {
    clip_file(dir, track, "take")
}

/// A free file name for a track's edited clip: `bass-edit1.mid`, ...
pub fn edit_file(dir: &Path, track: &str) -> PathBuf {
    clip_file(dir, track, "edit")
}

pub(crate) fn clip_file(dir: &Path, track: &str, kind: &str) -> PathBuf {
    let name: String = track
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let name = if name.is_empty() { "track".to_string() } else { name };
    (1..)
        .map(|n| dir.join(format!("{name}-{kind}{n}.mid")))
        .find(|p| !p.exists())
        .expect("some name is free")
}

/// Sends the engine what every changed track plays along the song (every
/// track when the song's length changed). False if the engine had no room
/// for all of them; call again later for the rest.
pub fn send_song(session: &mut Session, handle: &mut EngineHandle) -> bool {
    let song = session.song_beats();
    if song != session.sent_beats {
        session.unsent.iter_mut().for_each(|u| *u = true);
        session.sent_beats = song;
    }
    for i in 0..session.tracks.len() {
        if session.unsent[i] {
            if handle.set_clip(i, session.laid_out(i)).is_err() {
                return false;
            }
            session.unsent[i] = false;
        }
    }
    true
}

/// `rec`, `rec stop [1/16]`, `rec cancel`.
pub fn rec_command(args: &[&str], session: &mut Session, handle: &mut EngineHandle, studio: &mut Studio) -> Outcome {
    use std::time::Duration;
    let con = studio.console.clone();
    match args {
        [] => {
            if studio.take.is_some() {
                say!(con, "already recording: `rec stop` keeps the take, `rec cancel` drops it");
                return Outcome::Done;
            }
            let track = handle.mixer().selected();
            let Some(t) = session.tracks.get(track) else {
                say!(con, "no track selected, use `sel 1`");
                return Outcome::Done;
            };
            let name = t.spec.name.clone();
            studio.poll(handle);
            if handle.send(Command::Record(true)).is_err() {
                say!(con, "engine busy, try again");
                return Outcome::Done;
            }
            let start = handle.status().position_beats();
            if !handle.status().is_playing() {
                let _ = handle.send(Command::Play);
            }
            studio.take = Some(Take { track, start, events: Vec::new() });
            say!(
                con,
                "recording {name} from bar {}: play now. `rec stop` keeps it, `rec cancel` drops it",
                (start / 4.0).floor() as u64 + 1
            );
            Outcome::Done
        }
        ["stop", rest @ ..] => {
            let grid = match rest {
                [] => None,
                [g] => match parse_grid(g) {
                    Some(g) => Some(g),
                    None => {
                        say!(con, "usage: rec stop 1/16  (or 1/8, 1/4; nothing for no grid)");
                        return Outcome::Done;
                    }
                },
                _ => {
                    say!(con, "usage: rec stop 1/16");
                    return Outcome::Done;
                }
            };
            studio.poll(handle);
            let Some(mut take) = studio.take.take() else {
                say!(con, "not recording, `rec` starts");
                return Outcome::Done;
            };
            while handle.send(Command::Record(false)).is_err() {
                std::thread::sleep(Duration::from_millis(5));
            }
            // let the engine finish the block that may still be recording
            std::thread::sleep(Duration::from_millis(50));
            handle.take_recorded(&mut take.events);
            let end = handle.status().position_beats();
            let notes = take.events.iter().filter(|e| e.data[0] & 0xF0 == 0x90 && e.data[2] > 0).count();
            if notes == 0 {
                say!(con, "nothing was played, the clip stays as it was");
                return Outcome::Done;
            }
            // the take starts at the bar recording started in, as it was
            // heard: the song loops, the song position goes on counting
            let song = session.song_beats();
            let clip = Sequence::from_take(&take.events, take.start, end, 4.0, grid);
            let at = ((take.start / 4.0).floor().max(0.0) * 4.0).rem_euclid(song);
            let name = session.tracks[take.track].spec.name.clone();
            let file = take_file(&studio.dir, &name);
            let beats = clip.length_beats();
            let bytes = midi_out::write_smf(&[MidiPart { name: &name, clip: &clip }], handle.status().tempo(), beats);
            if let Err(e) = recovery::write_atomic(&file, &bytes) {
                say!(con, "cannot save the take to {}: {e}", file.display());
                return Outcome::Done;
            }
            session.clear_range(take.track, at, at + beats);
            let item = ItemSpec::at(ClipSpec::Midi { path: file.clone(), part: None }, at, beats);
            session.add_item(take.track, item, clip);
            let sent = send_song(session, handle);
            say!(
                con,
                "{name}: the take is on the track from bar {} ({} bars, {notes} notes{}), saved as {}. \
                 `save-project` keeps it in the song{}",
                (at / 4.0) as u64 + 1,
                trim(beats / 4.0),
                if grid.is_some() { ", on the grid" } else { "" },
                file.display(),
                if sent { "" } else { " (engine busy, it plays once there is room)" }
            );
            Outcome::Done
        }
        ["cancel"] => {
            if studio.take.take().is_none() {
                say!(con, "not recording");
            } else {
                let _ = handle.send(Command::Record(false));
                say!(con, "take dropped, the clip stays as it was");
            }
            Outcome::Done
        }
        _ => {
            say!(con, "usage: rec, rec stop, rec stop 1/16, rec cancel");
            Outcome::Done
        }
    }
}

/// `export song.wav`, `export bass.mid 1`, `export song.mp3 loops 4 bits 16`.
/// The song is exported as it is now, by a second engine on another thread,
/// so playback goes on.
pub fn export_command(args: &[&str], session: &Session, handle: &EngineHandle, studio: &Studio) {
    let con = studio.console.clone();
    const USAGE: &str = "usage: export song.wav  (or .flac .mp3 .mid; then optionally a track, \
                         loops N, bars N, bits 16|24|32, notail, normalize -14, \
                         dither shaped|tpdf|off)";
    let Some((file, rest)) = args.split_first() else {
        say!(con, "{USAGE}");
        return;
    };
    let mut settings = Settings { sample_rate: studio.sample_rate, ..Settings::default() };
    let mut i = 0;
    while i < rest.len() {
        let value = rest.get(i + 1).and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0);
        if rest[i] == "normalize" || rest[i] == "dither" {
            let arg = rest.get(i + 1).copied().unwrap_or("");
            if rest[i] == "normalize" {
                match arg.parse::<f32>() {
                    Ok(v) if v.is_finite() => settings.normalize = Some(v),
                    _ => {
                        say!(con, "usage: export song.wav normalize -14  (LUFS)");
                        return;
                    }
                }
            } else {
                match crate::dsp::dither::Dither::parse(arg) {
                    Some(d) => settings.dither = d,
                    None => {
                        say!(con, "usage: export song.wav bits 16 dither shaped  (or tpdf, off)");
                        return;
                    }
                }
            }
            i += 2;
            continue;
        }
        match (rest[i], value) {
            ("loops", Some(v)) => settings.length = Length::Loops(v),
            ("bars", Some(v)) => settings.length = Length::Bars(v),
            ("bits", Some(v)) => settings.bits = Some(v as u16),
            ("notail", _) => {
                settings.tail = false;
                i += 1;
                continue;
            }
            (which, _) if settings.track.is_none() => match session.find(which) {
                Some(t) => {
                    settings.track = Some(t);
                    i += 1;
                    continue;
                }
                None => {
                    say!(con, "no track {which:?}; {USAGE}");
                    return;
                }
            },
            _ => {
                say!(con, "{USAGE}");
                return;
            }
        }
        i += 2;
    }
    start_export(&absolute(file), settings, session, handle, studio);
}

/// Exports the song as it is now to `file` on a thread of its own; what came
/// of it goes to the console. False if the file name asks for no format.
pub fn start_export(file: &Path, settings: Settings, session: &Session, handle: &EngineHandle, studio: &Studio) -> bool {
    let con = studio.console.clone();
    if let Err(e) = export::Format::from_path(file) {
        say!(con, "{e}");
        return false;
    }
    let settings = Settings { sample_rate: studio.sample_rate, ..settings };
    let file = file.to_path_buf();
    let spec = session.snapshot(handle.mixer(), handle.status().tempo());
    say!(con, "exporting {}...", file.display());
    std::thread::spawn(move || match export::export(&spec, &file, &settings) {
        Ok(report) => say!(con, "{}", export_text(&file, &report, &settings)),
        Err(e) => say!(con, "export failed: {e}"),
    });
    true
}

/// `reverb`, `reverb decay 3`, `reverb return -2`.
pub fn reverb_command(con: &Console, mixer: &Mixer, args: &[&str]) {
    let rev = mixer.reverb();
    match args {
        [] => {
            say!(con, "  {:10} {}", "return", db_text(mixer.reverb_return().volume_db()));
            for (i, p) in REVERB_PARAMS.iter().enumerate() {
                say!(con, "  {:10} {}{}   {}", p.id, p.format(rev.get(i)), p.unit, p.name);
            }
        }
        ["return", value] => match value.parse::<f32>() {
            Ok(v) => say!(con, "reverb return: {}", db_text(mixer.reverb_return().set_volume_db(v))),
            Err(_) => say!(con, "usage: reverb return -2"),
        },
        [id, value] => match rev.set_text(id, value) {
            Ok(v) => {
                let p = REVERB_PARAMS.iter().find(|p| p.id == *id).unwrap();
                say!(con, "reverb {id} = {}{}", p.format(v), p.unit);
            }
            Err(e) => say!(con, "{e}"),
        },
        _ => say!(con, "usage: reverb decay 3  (or just `reverb` to see them all)"),
    }
}

pub fn fx_summary(chain: &FxChainControls) -> String {
    let names: Vec<String> = chain
        .slots()
        .iter()
        .filter_map(|s| s.kind().map(|k| if s.is_bypassed() { format!("({})", k.id()) } else { k.id().to_string() }))
        .collect();
    if names.is_empty() { "-".into() } else { names.join(" ") }
}

/// `fx TRACK [SLOT [PARAM VALUE | bypass | remove] | add KIND]`.
pub fn fx_command(con: &Console, session: &Session, mixer: &Mixer, args: &[&str]) {
    const USAGE: &str = "usage: fx 2 | fx 2 add eq | fx 2 1 low_gain 3 | fx 2 1 bypass | fx 2 1 remove \
                         | fx 2 1 preset warm tape | fx 2 1 save my tape | fx presets";
    let Some((&which, rest)) = args.split_first() else {
        say!(con, "{USAGE}");
        return;
    };
    let fx_dir = fx::presets::fx_presets_dir();
    if which == "presets" {
        let kind = match rest.first().map(|k| FxKind::from_id(k)) {
            Some(Err(e)) => return say!(con, "{e}"),
            Some(Ok(k)) => Some(k),
            None => None,
        };
        for (name, k, builtin) in fx::presets::list(kind, &fx_dir) {
            say!(con, "  {name:20} {}{}", k.name(), if builtin { "" } else { "  (yours)" });
        }
        say!(con, "yours are saved in {}", fx_dir.display());
        return;
    }
    let (name, chain) = if which == "master" {
        ("master".to_string(), mixer.master().fx())
    } else {
        match session.find(which) {
            Some(i) => (session.tracks[i].spec.name.clone(), mixer.tracks()[i].fx()),
            None => {
                say!(con, "no track {which:?}, see `tracks`");
                return;
            }
        }
    };
    let show_slot = |n: usize| {
        let s = &chain.slots()[n];
        match s.kind() {
            None => say!(con, "{name} fx{}: empty", n + 1),
            Some(k) => {
                say!(con, "{name} fx{}: {}{}", n + 1, k.name(), if s.is_bypassed() { " (bypassed)" } else { "" });
                for (i, p) in k.params().iter().enumerate() {
                    say!(con, "    {:10} {}{}   {}", p.id, p.format(s.get(i)), p.unit, p.name);
                }
                if k == FxKind::Compressor {
                    say!(con, "    most gain reduction since the last look: {:.1} dB", s.take_reduction());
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
        ["add", what @ ..] if !what.is_empty() => {
            let Some(n) = chain.first_free() else {
                return say!(con, "{name}: all {} slots are taken, remove one first", chain.slots().len());
            };
            let slot = &chain.slots()[n];
            // an effect by id, or else a preset by name
            let what = what.join(" ");
            match FxKind::from_id(&what) {
                Ok(k) => {
                    slot.set_kind(Some(k));
                    say!(con, "{name} fx{}: {}", n + 1, k.name());
                }
                Err(e) => match fx::presets::load(slot, &what, &fx_dir) {
                    Ok(warnings) => {
                        for w in warnings {
                            say!(con, "preset {what}: {w}");
                        }
                        say!(con, "{name} fx{}: {} ({what})", n + 1, slot.kind().map_or("", FxKind::name));
                    }
                    Err(_) => say!(con, "{e}, and no effect preset by that name either"),
                },
            }
        }
        [slot, more @ ..] => {
            let Some(n) = slot.parse::<usize>().ok().filter(|n| (1..=chain.slots().len()).contains(n)).map(|n| n - 1) else {
                say!(con, "{USAGE}");
                return;
            };
            let s = &chain.slots()[n];
            match more {
                [] => show_slot(n),
                ["remove"] => {
                    s.set_kind(None);
                    say!(con, "{name} fx{}: empty", n + 1);
                }
                ["bypass"] if s.kind().is_some() => {
                    s.set_bypass(!s.is_bypassed());
                    say!(con, "{name} fx{}: {}", n + 1, if s.is_bypassed() { "bypassed" } else { "on" });
                }
                ["preset", preset @ ..] if !preset.is_empty() => {
                    let preset = preset.join(" ");
                    match fx::presets::load(s, &preset, &fx_dir) {
                        Ok(warnings) => {
                            for w in warnings {
                                say!(con, "preset {preset}: {w}");
                            }
                            say!(con, "{name} fx{}: {} ({preset})", n + 1, s.kind().map_or("", FxKind::name));
                        }
                        Err(e) => say!(con, "{e}"),
                    }
                }
                ["save", preset @ ..] if !preset.is_empty() => match fx::presets::save(s, &fx_dir, &preset.join(" ")) {
                    Ok(file) => say!(con, "{name} fx{}: saved as {}", n + 1, file.display()),
                    Err(e) => say!(con, "{e}"),
                },
                [id, value] => match s.set_text(id, value) {
                    Ok(v) => {
                        let p = s.kind().unwrap().params().iter().find(|p| p.id == *id).unwrap();
                        say!(con, "{name} fx{}: {id} = {}{}", n + 1, p.format(v), p.unit);
                    }
                    Err(e) => say!(con, "{name} fx{}: {e}", n + 1),
                },
                _ => say!(con, "{USAGE}"),
            }
        }
    }
}

/// The built-in synth's commands, on the selected track.
pub fn synth_command(con: &Console, session: &Session, selected: usize, cmd: &str, args: &[&str]) {
    if cmd == "presets" {
        let names: Vec<&str> = BUILTIN_PRESETS.iter().map(|(n, _)| *n).collect();
        say!(con, "built in: {}", names.join(", "));
        let saved = project::saved_presets(&project::presets_dir());
        if saved.is_empty() {
            say!(con, "saved: none yet (save my-bass)");
        } else {
            say!(con, "saved: {}", saved.join(", "));
        }
        return;
    }
    let Some(track) = session.tracks.get(selected) else {
        say!(con, "no track selected, use `sel 1`");
        return;
    };
    let Some(params) = track.params.as_deref() else {
        say!(
            con,
            "track {} plays {}, `{cmd}` works only with the built-in synth",
            track.spec.name,
            track.instrument_name
        );
        return;
    };
    let name = &track.spec.name;
    match (cmd, args) {
        ("set", [id, value @ ..]) if !value.is_empty() => match params.set_text(id, &value.join(" ")) {
            Ok(v) => {
                let i = crate::synth_params::index_of(id).unwrap();
                say!(con, "{name}: {id} = {}{}", PARAMS[i].format(v), PARAMS[i].unit);
            }
            Err(e) => say!(con, "{e}"),
        },
        ("set", _) => say!(con, "usage: set cutoff 800"),
        ("params", _) => {
            say!(con, "track {name}:");
            print_params(con, Some(params));
        }
        ("preset", [_, ..]) => {
            let preset = args.join(" ");
            match project::load_preset(params, &preset) {
                Ok(warnings) => {
                    for w in warnings {
                        say!(con, "preset {preset}: {w}");
                    }
                    say!(con, "{name}: preset {preset}");
                }
                Err(e) => say!(con, "{e}"),
            }
        }
        ("preset", _) => say!(con, "usage: preset moog-bass"),
        ("save", [_, ..]) => match project::save_preset(params, &project::presets_dir(), &args.join(" ")) {
            Ok(file) => say!(con, "saved {name}'s sound to {}", file.display()),
            Err(e) => say!(con, "{e}"),
        },
        ("save", _) => say!(con, "usage: save my-bass"),
        _ => {}
    }
}

pub fn export_text(file: &Path, report: &export::Report, settings: &Settings) -> String {
    let peak = match report.peak_db {
        Some(db) => db_text(db),
        None => "silent".to_string(),
    };
    let mut out = format!(
        "exported {} ({:.1} s, peak {peak})",
        file.display(),
        report.seconds
    );
    if report.peak_db.is_some_and(|db| db > 0.0) {
        out.push_str(" [clipped]");
    }
    if let Some(bits) = settings.bits {
        out.push_str(&format!(" {bits}-bit"));
        if bits == 16 && settings.dither != crate::dsp::dither::Dither::default() {
            out.push_str(&format!(", dither {}", settings.dither.name()));
        }
    }
    if let Some((gain, limited)) = report.normalized {
        out.push_str(&format!("\n  normalized by {gain:+.1} dB"));
        if limited {
            out.push_str(", the limiter held the true peak down");
        }
    }
    if let Some(r) = &report.loudness {
        out.push_str(&format!(
            "\n  loudness: I {} LUFS, LRA {} LU, true peak {} dBTP",
            r.integrated.map_or("-".into(), |x| format!("{x:.1}")),
            r.range.map_or("-".into(), |x| format!("{x:.1}")),
            r.true_peak_db.map_or("-".into(), |x| format!("{x:.1}")),
        ));
        if report.format == export::Format::Mp3 {
            out.push_str(" (before MP3 encoding)");
        }
    }
    out
}

pub fn print_lineup(con: &Console, session: &Session) {
    for (i, t) in session.tracks.iter().enumerate() {
        let sound = match (&t.params, &t.spec.preset) {
            (Some(_), Some(p)) => format!(
                ", {}",
                Path::new(p)
                    .file_name()
                    .map_or(p.clone(), |f| f.to_string_lossy().into())
            ),
            _ => String::new(),
        };
        say!(con, "  {:2} {:14} ({}{sound})", i + 1, t.spec.name, t.instrument_name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grids_and_take_names() {
        assert_eq!(parse_grid("1/16"), Some(0.25));
        assert_eq!(parse_grid("1/8"), Some(0.5));
        assert_eq!(parse_grid("3/16"), Some(0.75));
        assert_eq!(parse_grid("16"), None);
        assert_eq!(parse_grid("0/4"), None);

        let dir = std::env::temp_dir().join(format!("mini-daw-takes-{}", std::process::id()));
        // a folder left by an earlier run with the same process id
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = take_file(&dir, "lead synth");
        assert_eq!(first.file_name().unwrap(), "lead-synth-take1.mid");
        std::fs::write(&first, b"").unwrap();
        assert_eq!(take_file(&dir, "lead synth").file_name().unwrap(), "lead-synth-take2.mid");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(feature = "builtin-synth")]
    #[test]
    fn commands_reach_the_mixer_and_answer_in_the_console() {
        use crate::engine::Engine;
        use crate::project::ProjectSpec;
        use crate::transport::Transport;

        let spec = ProjectSpec::demo();
        let (graph, mut session) = project::build(&spec, 48_000.0, 256).unwrap();
        let (_engine, mut handle) = Engine::new(graph, Transport::new(48_000.0, session.tempo));
        let mut studio = Studio::new(48_000, std::env::temp_dir());
        let con = studio.console.clone();
        let mixer = Arc::clone(handle.mixer());
        let mut run = |line: &str| command(line, &mut session, &mut handle, &mut studio);

        assert!(matches!(run("t 128"), Outcome::Send(Command::SetTempo(t)) if t == 128.0));
        assert!(matches!(run("p"), Outcome::Send(Command::Play)));
        assert!(matches!(run("goto 3"), Outcome::Send(Command::Locate(b)) if b == 8.0));
        assert!(matches!(run("q"), Outcome::Quit));
        con.drain();

        run("vol 2 -6");
        run("mute bass");
        run("fx 1 add eq");
        run("nonsense");
        let lines = con.drain();
        assert!(lines.iter().any(|l| l.contains("-6.0 dB")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("mute on")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("unknown command")), "{lines:?}");
        assert!(con.drain().is_empty());

        assert_eq!(mixer.tracks()[1].volume_db(), -6.0);
        assert!(mixer.tracks()[0].is_muted());
        assert_eq!(mixer.tracks()[0].fx().slots()[0].kind(), Some(FxKind::Eq));

        run("limiter -0.5");
        run("limiter");
        run("loudness");
        run("loudness reset");
        let lines = con.drain();
        assert!(lines.iter().any(|l| l.contains("ceiling -0.5 dBTP")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("idle since the last look")), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("M - ") && l.contains("LUFS")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("measuring from now")), "{lines:?}");
        assert_eq!(mixer.master_bus().ceiling_db(), -0.5);
        assert!(mixer.master_bus().loudness().take_reset());
    }
}