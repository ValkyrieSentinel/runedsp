//! The dialogs: open a project, save it under a name, export the song, and
//! the small window that shows a take while it records.
//!
//! They are drawn inside the window, so they look the same everywhere and need
//! nothing installed. Opening another project starts mini-daw again with it,
//! since the tracks are fixed once the audio runs.

use std::path::{Path, PathBuf};

use super::*;
use crate::control::{save_project_text, start_export};
use crate::export::{Length, Settings};

const PROJECT: &[&str] = &["daw"];
/// What the song can be exported to, with a word on each.
const FORMATS: [(&str, &str); 4] = [
    ("wav", "WAV, uncompressed"),
    ("flac", "FLAC, smaller and lossless"),
    ("mp3", "MP3"),
    ("mid", "MIDI file: the notes only"),
];
const EXPORTS: &[&str] = &["wav", "flac", "mp3", "mid"];
const LIST_H: f32 = 120.0;

pub(super) enum Dialog {
    Open(Browser),
    SaveAs(Browser),
    Export(Box<ExportForm>),
}

/// A folder with its files of one kind, and the name being typed.
pub(super) struct Browser {
    dir: PathBuf,
    name: String,
    entries: Vec<Entry>,
    error: Option<String>,
    /// The file exists and the next press replaces it.
    replace: bool,
    /// Open: save the song now playing to its file first.
    save_first: bool,
    /// Put the cursor in the name box (when the dialog opens).
    focus: bool,
    /// Why the chosen file can't be used.
    problem: Option<String>,
}

#[derive(Debug, PartialEq)]
struct Entry {
    name: String,
    dir: bool,
}

/// The folders, then the files ending in one of `exts`, each sorted; hidden
/// ones left out.
fn list(dir: &Path, exts: &[&str]) -> Result<Vec<Entry>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut out = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let dir = e.path().is_dir();
        if dir || has_ext(&name, exts) {
            out.push(Entry { name, dir });
        }
    }
    out.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(out)
}

fn has_ext(name: &str, exts: &[&str]) -> bool {
    Path::new(name).extension().is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// `name` ending in `.ext`, in place of any of the `known` endings.
fn with_ext(name: &str, ext: &str, known: &[&str]) -> String {
    let n = name.trim();
    let stem = match n.rfind('.') {
        Some(i) if has_ext(n, known) => &n[..i],
        _ => n,
    };
    format!("{stem}.{ext}")
}

/// Whether `path` reads as a project with tracks, before starting again with it.
fn check_project(path: &Path) -> Result<(), String> {
    let name = path.file_name().map_or(String::new(), |f| f.to_string_lossy().into_owned());
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {name}: {e}"))?;
    let (spec, _) = crate::project::ProjectSpec::parse(&text, path.parent().unwrap_or(Path::new(".")))
        .map_err(|e| format!("{name}: {e}"))?;
    if spec.tracks.is_empty() {
        return Err(format!("{name} has no tracks"));
    }
    Ok(())
}

impl Browser {
    fn new(dir: PathBuf, name: String, exts: &[&str]) -> Self {
        let mut b = Browser {
            dir,
            name,
            entries: Vec::new(),
            error: None,
            replace: false,
            save_first: true,
            focus: true,
            problem: None,
        };
        b.refresh(exts);
        b
    }

    fn refresh(&mut self, exts: &[&str]) {
        match list(&self.dir, exts) {
            Ok(e) => {
                self.entries = e;
                self.error = None;
            }
            Err(e) => {
                self.entries.clear();
                self.error = Some(e);
            }
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.join(self.name.trim())
    }

    /// The folder, its files and the name box. True when a file was
    /// double-clicked or Enter pressed in the name box.
    fn show(&mut self, ui: &mut egui::Ui, exts: &[&str]) -> bool {
        let mut chosen = false;
        let mut enter = None;
        ui.horizontal(|ui| {
            let up = self.dir.parent().map(Path::to_path_buf);
            if ui.add_enabled(up.is_some(), egui::Button::new("up")).on_hover_text("The folder above").clicked() {
                enter = up;
            }
            ui.add(
                egui::Label::new(egui::RichText::new(self.dir.display().to_string()).monospace().color(theme::DIM))
                    .truncate(),
            );
        });
        egui::Frame::new()
            .fill(theme::BG)
            .corner_radius(CornerRadius::same(3))
            .inner_margin(egui::Margin::same(4))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .min_scrolled_height(LIST_H)
                    .max_height(LIST_H)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        if let Some(e) = &self.error {
                            ui.label(egui::RichText::new(e).color(theme::REC));
                        } else if self.entries.is_empty() {
                            let kinds: Vec<String> = exts.iter().map(|e| format!(".{e}")).collect();
                            ui.label(
                                egui::RichText::new(format!("no {} files here", kinds.join(" "))).color(theme::DIM),
                            );
                        }
                        for e in &self.entries {
                            let text = if e.dir { format!("{}/", e.name) } else { e.name.clone() };
                            let sel = !e.dir && e.name == self.name.trim();
                            let r = ui.add(
                                egui::Button::selectable(sel, text)
                                    .right_text("")
                                    .frame_when_inactive(false)
                                    .min_size(vec2(ui.available_width(), 18.0)),
                            );
                            if r.clicked() {
                                if e.dir {
                                    enter = Some(self.dir.join(&e.name));
                                } else {
                                    self.name = e.name.clone();
                                    self.replace = false;
                                    self.problem = None;
                                }
                            }
                            if r.double_clicked() && !e.dir {
                                chosen = true;
                            }
                        }
                    });
            });
        if let Some(d) = enter {
            self.dir = d;
            self.refresh(exts);
        }
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("name").color(theme::DIM));
            let r = ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(ui.available_width()));
            if std::mem::take(&mut self.focus) {
                r.request_focus();
            }
            if r.changed() {
                self.replace = false;
                self.problem = None;
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                chosen = true;
            }
        });
        chosen
    }
}

/// What to export and how.
pub(super) struct ExportForm {
    files: Browser,
    /// Into FORMATS.
    format: usize,
    track: Option<usize>,
    /// The length counts bars; else passes of the longest clip.
    bars: bool,
    amount: f64,
    bits: u16,
    tail: bool,
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).strong().color(Color32::WHITE));
    ui.add_space(6.0);
}

/// Cancel on the left, the dialog's action on the right. Some(true) for the
/// action, Some(false) for cancel.
fn buttons(ui: &mut egui::Ui, action: &str, enabled: bool) -> Option<bool> {
    let mut out = None;
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("cancel").on_hover_text("Esc").clicked() {
            out = Some(false);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let b = egui::Button::new(egui::RichText::new(action).color(Color32::WHITE)).fill(theme::ROW_SEL);
            if ui.add_enabled(enabled, b).clicked() {
                out = Some(true);
            }
        });
    });
    out
}

impl App {
    /// Where the dialogs start: the project's folder, or where takes go.
    fn start_dir(&self) -> PathBuf {
        self.project
            .as_deref()
            .and_then(Path::parent)
            .map_or_else(|| self.studio.dir().to_path_buf(), Path::to_path_buf)
    }

    fn song_name(&self) -> String {
        self.project
            .as_deref()
            .and_then(Path::file_stem)
            .map_or_else(|| "song".to_string(), |s| s.to_string_lossy().into_owned())
    }

    pub(super) fn open_dialog(&mut self) {
        self.dialog = Some(Dialog::Open(Browser::new(self.start_dir(), String::new(), PROJECT)));
    }

    pub(super) fn save_as_dialog(&mut self) {
        let name = format!("{}.daw", self.song_name());
        self.dialog = Some(Dialog::SaveAs(Browser::new(self.start_dir(), name, PROJECT)));
    }

    pub(super) fn export_dialog(&mut self) {
        let files = Browser::new(self.start_dir(), format!("{}.wav", self.song_name()), EXPORTS);
        self.dialog = Some(Dialog::Export(Box::new(ExportForm {
            files,
            format: 0,
            track: None,
            bars: false,
            amount: 1.0,
            bits: 24,
            tail: true,
        })));
    }

    /// Saves the project to `path`, which from then on is its file. False if
    /// that failed (the log says why).
    pub(super) fn save_to(&mut self, ctx: &egui::Context, path: &Path) -> bool {
        let tempo = self.handle.status().tempo();
        match save_project_text(&mut self.session, self.handle.mixer(), tempo, path) {
            Ok(text) => {
                self.studio.autosave.saved(path, text);
                self.say(format!("saved {}", path.display()));
                if self.project.as_deref() != Some(path) {
                    self.project = Some(path.to_path_buf());
                    let name = path.file_name().map_or(String::new(), |f| f.to_string_lossy().into_owned());
                    ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("mini-daw - {name}")));
                }
                true
            }
            Err(e) => {
                self.say(e);
                false
            }
        }
    }

    /// The dialog that is open, if any, and the take window while recording.
    pub(super) fn dialogs(&mut self, ctx: &egui::Context) {
        self.take_window(ctx);
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let frame = egui::Frame::new()
            .fill(theme::PANEL)
            .stroke(Stroke::new(1.0, theme::LINE))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(egui::Margin::same(12));
        let mut done = false;
        let modal = egui::Modal::new(egui::Id::unique("dialog")).frame(frame).show(ctx, |ui| {
            ui.set_width(440.0);
            done = match &mut dialog {
                Dialog::Open(b) => self.open_ui(ui, b),
                Dialog::SaveAs(b) => self.save_as_ui(ui, b),
                Dialog::Export(f) => self.export_ui(ui, f),
            };
        });
        if !done && !modal.should_close() {
            self.dialog = Some(dialog);
        }
    }

    fn open_ui(&mut self, ui: &mut egui::Ui, b: &mut Browser) -> bool {
        heading(ui, "open a project");
        let chosen = b.show(ui, PROJECT);
        let path = b.path();
        let ok = has_ext(b.name.trim(), PROJECT) && path.is_file();
        if let Some(e) = &b.problem {
            ui.label(egui::RichText::new(e).color(theme::REC));
        }
        ui.add_space(4.0);
        match self.project.clone() {
            Some(p) => {
                let name = p.file_name().map_or(String::new(), |f| f.to_string_lossy().into_owned());
                ui.checkbox(&mut b.save_first, format!("save {name} first"));
            }
            None => {
                ui.label(
                    egui::RichText::new("The song playing now isn't in a project file; opening another drops it.")
                        .color(theme::DIM),
                );
            }
        }
        ui.label(egui::RichText::new("mini-daw starts again with the project you open.").color(theme::DIM));
        let go = match buttons(ui, "open", ok) {
            Some(go) => go,
            None if chosen && ok => true,
            None => return false,
        };
        if !go {
            return true;
        }
        // a file that would not start leaves no window to come back to
        if let Err(e) = check_project(&path) {
            b.problem = Some(e);
            return false;
        }
        if b.save_first
            && let Some(p) = self.project.clone()
            && !self.save_to(ui.ctx(), &p)
        {
            return false;
        }
        *self.reopen.lock().unwrap() = Some(path);
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        true
    }

    fn save_as_ui(&mut self, ui: &mut egui::Ui, b: &mut Browser) -> bool {
        heading(ui, "save the project as");
        let chosen = b.show(ui, PROJECT);
        let name = b.name.trim();
        let ok = !name.is_empty() && !name.contains('/');
        let path = b.dir.join(if has_ext(name, PROJECT) { name.to_string() } else { with_ext(name, "daw", PROJECT) });
        if b.replace {
            ui.label(egui::RichText::new("That file is there already: save again to replace it.").color(theme::SOLO));
        }
        let action = if b.replace { "replace" } else { "save" };
        let go = match buttons(ui, action, ok) {
            Some(go) => go,
            None if chosen && ok => true,
            None => return false,
        };
        if !go {
            return true;
        }
        if path.exists() && !b.replace {
            b.replace = true;
            return false;
        }
        self.save_to(ui.ctx(), &path)
    }

    fn export_ui(&mut self, ui: &mut egui::Ui, f: &mut ExportForm) -> bool {
        heading(ui, "export the song");
        let grid = |ui: &mut egui::Ui, label: &str| {
            ui.allocate_ui_with_layout(vec2(56.0, 18.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_min_width(56.0);
                ui.label(egui::RichText::new(label).color(theme::DIM));
            });
        };
        ui.horizontal(|ui| {
            grid(ui, "format");
            for (i, (ext, what)) in FORMATS.iter().enumerate() {
                let mp3_missing = *ext == "mp3" && !cfg!(feature = "mp3");
                let r = ui.add_enabled(!mp3_missing, egui::Button::selectable(f.format == i, *ext));
                let r = if mp3_missing {
                    r.on_disabled_hover_text("This build has no MP3: rebuild with --features mp3")
                } else {
                    r.on_hover_text(*what)
                };
                if r.clicked() && f.format != i {
                    f.format = i;
                    f.files.name = with_ext(&f.files.name, ext, EXPORTS);
                    f.files.replace = false;
                    f.bits = f.bits.min(24);
                }
            }
        });
        let ext = FORMATS[f.format].0;
        ui.horizontal(|ui| {
            grid(ui, "what");
            let text = match f.track.and_then(|t| self.session.tracks.get(t)) {
                Some(t) => format!("only {}", t.spec.name),
                None => "the whole song".to_string(),
            };
            egui::ComboBox::from_id_salt("export-what").width(160.0).selected_text(text).show_ui(ui, |ui| {
                ui.selectable_value(&mut f.track, None, "the whole song");
                for (i, t) in self.session.tracks.iter().enumerate() {
                    ui.selectable_value(&mut f.track, Some(i), format!("only {} {}", i + 1, t.spec.name));
                }
            });
        });
        ui.horizontal(|ui| {
            grid(ui, "length");
            ui.add(egui::DragValue::new(&mut f.amount).range(1.0..=999.0).speed(0.1).max_decimals(1));
            egui::ComboBox::from_id_salt("export-length")
                .width(120.0)
                .selected_text(if f.bars { "bars" } else { "times the loop" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut f.bars, false, "times the loop");
                    ui.selectable_value(&mut f.bars, true, "bars");
                })
                .response
                .on_hover_text("The loop is the longest clip");
        });
        if ext != "mid" {
            ui.horizontal(|ui| {
                grid(ui, "");
                ui.checkbox(&mut f.tail, "let the reverb and delay ring out");
            });
        }
        if ext == "wav" || ext == "flac" {
            ui.horizontal(|ui| {
                grid(ui, "bits");
                let depths: &[(u16, &str)] =
                    if ext == "wav" { &[(16, "16"), (24, "24"), (32, "32 float")] } else { &[(16, "16"), (24, "24")] };
                for &(b, text) in depths {
                    if ui.add(egui::Button::selectable(f.bits == b, text)).clicked() {
                        f.bits = b;
                    }
                }
            });
        }
        ui.add_space(6.0);
        let chosen = f.files.show(ui, EXPORTS);
        let name = f.files.name.trim();
        let ok = !name.is_empty() && !name.contains('/');
        let path =
            f.files.dir.join(if has_ext(name, EXPORTS) { name.to_string() } else { with_ext(name, ext, EXPORTS) });
        if f.files.replace {
            ui.label(egui::RichText::new("That file is there already: export again to replace it.").color(theme::SOLO));
        } else {
            ui.label(
                egui::RichText::new("It renders on its own, so playback goes on; the result shows below.")
                    .color(theme::DIM),
            );
        }
        let go = match buttons(ui, if f.files.replace { "replace" } else { "export" }, ok) {
            Some(go) => go,
            None if chosen && ok => true,
            None => return false,
        };
        if !go {
            return true;
        }
        if path.exists() && !f.files.replace {
            f.files.replace = true;
            return false;
        }
        let settings = Settings {
            bits: matches!(ext, "wav" | "flac").then_some(f.bits),
            length: if f.bars { Length::Bars(f.amount) } else { Length::Loops(f.amount) },
            tail: f.tail,
            track: f.track,
            ..Settings::default()
        };
        start_export(&path, settings, &self.session, &self.handle, &self.studio)
    }

    /// While a take records: which track, how far, and keep or drop.
    fn take_window(&mut self, ctx: &egui::Context) {
        let Some(track) = self.studio.recording() else {
            return;
        };
        let name = self.session.tracks.get(track).map_or(String::new(), |t| t.spec.name.clone());
        let start = self.studio.recording_start().unwrap_or(0.0);
        let bars = (self.handle.status().position_beats() - start).max(0.0) / 4.0;
        let frame = egui::Frame::new()
            .fill(theme::PANEL)
            .stroke(Stroke::new(1.0, theme::REC))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(egui::Margin::symmetric(10, 8));
        let mut action = None;
        egui::Window::new("take")
            .title_bar(false)
            .resizable(false)
            .collapsible(false)
            .frame(frame)
            .anchor(Align2::RIGHT_BOTTOM, vec2(-12.0, -36.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.5, theme::REC);
                    ui.label(egui::RichText::new(format!("recording {name}")).strong().color(Color32::WHITE));
                });
                ui.label(
                    egui::RichText::new(format!(
                        "from bar {}, {bars:.1} bars so far",
                        (start / 4.0).floor() as u64 + 1
                    ))
                    .color(theme::DIM),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("grid").color(theme::DIM));
                    egui::ComboBox::from_id_salt("take-grid").width(60.0).selected_text(GRIDS[self.grid]).show_ui(
                        ui,
                        |ui| {
                            for (i, g) in GRIDS.iter().enumerate() {
                                ui.selectable_value(&mut self.grid, i, *g);
                            }
                        },
                    );
                    if ui.button("keep").on_hover_text("Stop and keep the take as the clip (R)").clicked() {
                        action = Some(true);
                    }
                    if ui.button("drop").on_hover_text("Stop and leave the clip as it was (Esc)").clicked() {
                        action = Some(false);
                    }
                });
            });
        match action {
            Some(true) => self.toggle_record(ctx),
            Some(false) => self.run(ctx, "rec cancel"),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_come_first_and_only_the_right_files_show() {
        let dir = std::env::temp_dir().join(format!("mini-daw-list-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("songs")).unwrap();
        for f in ["b.daw", "A.DAW", "notes.txt", ".hidden.daw"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let got = list(&dir, PROJECT).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let names: Vec<(&str, bool)> = got.iter().map(|e| (e.name.as_str(), e.dir)).collect();
        assert_eq!(names, vec![("songs", true), ("A.DAW", false), ("b.daw", false)]);
        assert!(list(Path::new("/no/such/folder"), PROJECT).is_err());
    }

    #[test]
    fn a_project_is_checked_before_starting_again_with_it() {
        let dir = std::env::temp_dir().join(format!("mini-daw-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("empty.daw"), "").unwrap();
        let empty = check_project(&dir.join("empty.daw"));
        let missing = check_project(&dir.join("gone.daw"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(empty.unwrap_err().contains("no tracks"));
        assert!(missing.unwrap_err().starts_with("cannot read gone.daw"));
    }

    #[test]
    fn the_ending_follows_the_format() {
        assert_eq!(with_ext("song.wav", "flac", EXPORTS), "song.flac");
        assert_eq!(with_ext(" my song ", "wav", EXPORTS), "my song.wav");
        assert_eq!(with_ext("v1.2", "mid", EXPORTS), "v1.2.mid");
        assert_eq!(with_ext("take.MP3", "wav", EXPORTS), "take.wav");
    }
}
