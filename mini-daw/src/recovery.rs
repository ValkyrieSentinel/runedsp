//! Not losing work: safe saving, autosave with recovery, and a crash log.
//!
//! - [`write_atomic`] writes a file through a temporary file and a rename,
//!   so a crash or a full disk in the middle of saving leaves the old file
//!   whole instead of half a project.
//! - [`Autosave`] writes the song every couple of minutes, and when mini-daw
//!   quits, to `NAME.daw.autosave` next to the project (or to
//!   `~/.local/state/mini-daw/untitled.daw.autosave`). It holds everything a
//!   saved project holds: tracks, clips, mixer, effects and every synth
//!   sound. A clip made here that has no file yet is written next to it, in
//!   `NAME.daw.autosave-clips/`. Saving the project removes the autosave.
//! - [`pending`] finds an autosave newer than its project when mini-daw
//!   starts, so the user can open it (`--recover`).
//! - [`install_panic_hook`] writes every panic, with a backtrace, to
//!   `~/.local/state/mini-daw/crash.log`.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::mixer::Mixer;
use crate::project::{ClipSpec, Session};

/// How often the song is autosaved.
pub const AUTOSAVE_EVERY: Duration = Duration::from_secs(120);

/// Writes `bytes` to `path` so that `path` is always either the old file or
/// the whole new one: a temporary file in the same folder, flushed to disk,
/// then renamed over it.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        // make the rename itself survive a power cut; not every filesystem
        // lets a folder be synced, so this one may fail quietly
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Where mini-daw keeps its own state: `$XDG_STATE_HOME/mini-daw`, else
/// `~/.local/state/mini-daw`.
pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| std::env::temp_dir());
    base.join("mini-daw")
}

/// The autosave of `project`, or of a song that has no file yet.
pub fn autosave_path(project: Option<&Path>) -> PathBuf {
    match project.and_then(|p| p.file_name().map(|n| (p, n))) {
        Some((p, name)) => p.with_file_name(format!("{}.autosave", name.to_string_lossy())),
        None => state_dir().join("untitled.daw.autosave"),
    }
}

fn clips_dir(autosave: &Path) -> PathBuf {
    let name = autosave
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    autosave.with_file_name(format!("{name}-clips"))
}

fn modified(p: &Path) -> Option<SystemTime> {
    fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// An autosave worth offering when mini-daw starts: one newer than its
/// project (or one for a song that was never saved).
pub fn pending(project: Option<&Path>) -> Option<PathBuf> {
    let auto = autosave_path(project);
    let auto_time = modified(&auto)?;
    match project.and_then(modified) {
        Some(project_time) if project_time >= auto_time => None,
        _ => Some(auto),
    }
}

/// "5 minutes ago" for an autosave's age.
pub fn age_text(p: &Path) -> String {
    let secs = modified(p)
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map_or(0, |d| d.as_secs());
    match secs {
        0..=89 => "just now".into(),
        90..=5399 => format!("{} minutes ago", (secs + 30) / 60),
        5400..=129_599 => format!("{} hours ago", (secs + 1800) / 3600),
        _ => format!("{} days ago", (secs + 43_200) / 86_400),
    }
}

/// Saves the song on its own every [`AUTOSAVE_EVERY`] while it differs from
/// what was last saved. Lives on the control thread.
pub struct Autosave {
    project: Option<PathBuf>,
    every: Duration,
    last_try: Instant,
    /// The project file's text as last saved or loaded, if known.
    saved_text: Option<String>,
    /// The autosave's text as last written.
    written_text: Option<String>,
}

impl Autosave {
    pub fn new(project: Option<PathBuf>) -> Self {
        Self::with_interval(project, AUTOSAVE_EVERY)
    }

    pub fn with_interval(project: Option<PathBuf>, every: Duration) -> Self {
        Autosave {
            project,
            every,
            last_try: Instant::now(),
            saved_text: None,
            written_text: None,
        }
    }

    /// Where the autosave goes.
    pub fn path(&self) -> PathBuf {
        autosave_path(self.project.as_deref())
    }

    /// Autosave to the file of `project` from now on (the window opened or
    /// saved as another file).
    pub fn set_project(&mut self, project: Option<PathBuf>) {
        self.project = project;
    }

    /// Saves when it is time. `Some` when it tried: the file written, or
    /// why it could not.
    pub fn tick(
        &mut self,
        session: &Session,
        mixer: &Mixer,
        tempo: f64,
    ) -> Option<Result<PathBuf, String>> {
        if self.last_try.elapsed() < self.every {
            return None;
        }
        self.save_now(session, mixer, tempo).transpose()
    }

    /// Saves now (after a bug, or when quitting). `Ok(None)` when nothing
    /// changed since the last save; then the autosave this session wrote,
    /// if any, is removed.
    pub fn save_now(
        &mut self,
        session: &Session,
        mixer: &Mixer,
        tempo: f64,
    ) -> Result<Option<PathBuf>, String> {
        self.last_try = Instant::now();
        let path = self.path();
        let text = self.text(session, mixer, tempo, true)?;
        if self.saved_text.as_deref() == Some(text.as_str()) {
            // the project file already holds all of it: the autosave this
            // session wrote is not needed. One left from an earlier session
            // (a crash) stays until the song is saved or recovered.
            if self.written_text.take().is_some() {
                self.remove_files();
            }
            return Ok(None);
        }
        if self.written_text.as_deref() == Some(text.as_str()) && path.exists() {
            return Ok(None);
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)
                .map_err(|e| format!("cannot autosave into {}: {e}", dir.display()))?;
        }
        write_atomic(&path, text.as_bytes())
            .map_err(|e| format!("cannot autosave {}: {e}", path.display()))?;
        self.written_text = Some(text);
        Ok(Some(path))
    }

    /// Takes the song as it is now as the saved state (just after loading
    /// it), so nothing is autosaved until something changes.
    pub fn baseline(&mut self, session: &Session, mixer: &Mixer, tempo: f64) {
        self.saved_text = self.text(session, mixer, tempo, false).ok();
    }

    /// The song as autosave text; with `write`, clips that have no file yet
    /// are written next to it.
    fn text(
        &self,
        session: &Session,
        mixer: &Mixer,
        tempo: f64,
        write: bool,
    ) -> Result<String, String> {
        let path = self.path();
        let base = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| ".".into());
        let mut spec = session.snapshot(mixer, tempo);

        // clips made here that have no file yet go next to the autosave
        let clips = clips_dir(&path);
        for (ti, t) in session.tracks.iter().enumerate() {
            for (ii, (item, clip)) in t.spec.items.iter().zip(&t.clips).enumerate() {
                if item.clip != ClipSpec::None || clip.events().is_empty() {
                    continue;
                }
                let file = clips.join(format!("track{}-item{}.mid", ti + 1, ii + 1));
                if write {
                    fs::create_dir_all(&clips)
                        .map_err(|e| format!("cannot autosave into {}: {e}", clips.display()))?;
                    let bytes = crate::midi_out::write_smf(
                        &[crate::midi_out::MidiPart {
                            name: &t.spec.name,
                            clip,
                        }],
                        tempo,
                        clip.length_beats(),
                    );
                    write_atomic(&file, &bytes)
                        .map_err(|e| format!("cannot autosave {}: {e}", file.display()))?;
                }
                if let Some(it) = spec.tracks.get_mut(ti).and_then(|t| t.items.get_mut(ii)) {
                    it.clip = ClipSpec::Midi {
                        path: file,
                        part: None,
                    };
                }
            }
        }

        Ok(spec.to_text(&base))
    }

    /// The song was saved to `project` with this text: from now on that is
    /// the project, and its autosave (and the old one) is gone.
    pub fn saved(&mut self, project: &Path, text: String) {
        self.remove_files();
        self.project = Some(project.to_path_buf());
        self.remove_files();
        self.saved_text = Some(text);
        self.written_text = None;
        self.last_try = Instant::now();
    }

    fn remove_files(&self) {
        let path = self.path();
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir_all(clips_dir(&path));
    }
}

/// The file panics are written to.
pub fn crash_log() -> PathBuf {
    state_dir().join("crash.log")
}

/// Keeps the default panic message and adds every panic, with where it
/// happened and a backtrace, to [`crash_log`].
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        let log = crash_log();
        let thread = std::thread::current();
        let when = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let entry = format!(
            "--- mini-daw {} panic, unix time {when}, thread {:?}\n{info}\n{}\n",
            env!("CARGO_PKG_VERSION"),
            thread.name().unwrap_or("unnamed"),
            std::backtrace::Backtrace::force_capture(),
        );
        let written = log
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|_| fs::OpenOptions::new().create(true).append(true).open(&log))
            .and_then(|mut f| f.write_all(entry.as_bytes()));
        if written.is_ok() {
            eprintln!("mini-daw: details are in {}", log.display());
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("mini-daw-recovery-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp_file() {
        let d = temp_dir("atomic");
        let f = d.join("song.daw");
        fs::write(&f, "old").unwrap();
        write_atomic(&f, b"new").unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "new");
        let names: Vec<_> = fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }

    #[test]
    fn failed_write_keeps_the_old_file() {
        let d = temp_dir("fail");
        let f = d.join("song.daw");
        fs::write(&f, "old").unwrap();
        // a folder where the temp file would go makes creating it fail
        fs::create_dir(d.join(format!(".song.daw.tmp-{}", std::process::id()))).unwrap();
        assert!(write_atomic(&f, b"new").is_err());
        assert_eq!(fs::read_to_string(&f).unwrap(), "old");
    }

    #[test]
    fn autosave_names() {
        assert_eq!(
            autosave_path(Some(Path::new("/m/song.daw"))),
            PathBuf::from("/m/song.daw.autosave")
        );
        assert!(autosave_path(None).ends_with("mini-daw/untitled.daw.autosave"));
        assert_eq!(
            clips_dir(Path::new("/m/song.daw.autosave")),
            PathBuf::from("/m/song.daw.autosave-clips")
        );
    }

    #[test]
    fn pending_only_when_newer_than_the_project() {
        let d = temp_dir("pending");
        let song = d.join("song.daw");
        let auto = autosave_path(Some(&song));
        fs::write(&auto, "a").unwrap();
        fs::write(&song, "p").unwrap();
        let old = SystemTime::now() - Duration::from_secs(600);
        File::options()
            .write(true)
            .open(&auto)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(pending(Some(&song)), None);
        File::options()
            .write(true)
            .open(&song)
            .unwrap()
            .set_modified(old - Duration::from_secs(60))
            .unwrap();
        assert_eq!(pending(Some(&song)), Some(auto.clone()));
        fs::remove_file(&song).unwrap();
        assert_eq!(pending(Some(&song)), Some(auto));
    }
}
