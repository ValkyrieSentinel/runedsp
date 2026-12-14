//! The window: transport on top, then one of five pages, and a command line
//! that takes the same commands as the terminal. The arrange page has each
//! track's head with its strip, and its clips along a lane under a bar ruler,
//! to move, copy and stretch; the piano roll edits one clip's notes; the mixer
//! page has a column per track with its effects, reverb send, fader and meter;
//! the synth page has the selected track's synth as knobs, with a keyboard
//! under them; the code page takes notes and a sound written as text. Tab
//! goes from page to page. The file menu opens the dialogs for
//! opening, saving and exporting.
//!
//! It runs on the main thread in place of the terminal loop and touches the
//! engine exactly as the terminal does: faders, mutes and meters through the
//! mixer's atomics, transport through the engine's lock-free command queue,
//! everything else through [`control::command`]. The audio thread never waits
//! on it.
//!
//! It is cheap when nothing moves: it redraws on input, about 30 times a
//! second while sound plays or a take records, and otherwise twice
//! a second to pick up news (an export finishing, Ctrl-C, a keyboard note).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Modifiers, Rect, Sense, Stroke, StrokeKind,
    UiBuilder, Vec2, pos2, vec2,
};

use crate::control::{self, Outcome, Studio, db_text, pan_text};
use crate::engine::{Command, EngineHandle};
use crate::mixer::{MAX_VOLUME_DB, Strip, gain_to_db};
use crate::project::Session;
use crate::sequence::Sequence;

mod code_page;
mod dialogs;
mod items;
mod keyboard;
mod mixer_page;
mod roll;
mod synth_page;
use mixer_page::FxTarget;

/// What the window needs. `stop_audio` stops the audio backend; it runs after
/// the engine has shut down and before the session (and its plugins) is
/// dropped.
pub struct Parts {
    pub title: String,
    /// The project file, if one was opened: Ctrl+S saves to it.
    pub project: Option<PathBuf>,
    pub session: Session,
    pub handle: EngineHandle,
    pub studio: Studio,
    /// Set from outside (Ctrl-C in the terminal) to close the window.
    pub quit: Arc<AtomicBool>,
    pub stop_audio: Box<dyn FnOnce()>,
}

/// Opens the window and returns when it is closed: with a project file when
/// one was picked to open, which the caller starts mini-daw again with.
pub fn run(parts: Parts) -> Result<Option<PathBuf>, String> {
    let reopen = Arc::new(Mutex::new(None));
    let for_app = reopen.clone();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(&parts.title)
            .with_app_id("mini-daw")
            .with_inner_size([1200.0, 520.0])
            .with_min_inner_size([640.0, 260.0]),
        ..Default::default()
    };
    eframe::run_native(
        "mini-daw",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            // + and - zoom the song, not the whole window
            cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
            Ok(Box::new(App::new(parts, for_app)))
        }),
    )
    .map_err(|e| format!("cannot open the window: {e}"))?;
    Ok(reopen.lock().unwrap().take())
}

/// The palette. Dark, flat, one warm accent.
mod theme {
    use super::*;

    pub const BG: Color32 = Color32::from_rgb(0x16, 0x17, 0x1a);
    pub const PANEL: Color32 = Color32::from_rgb(0x1c, 0x1d, 0x21);
    pub const ROW: Color32 = Color32::from_rgb(0x1f, 0x21, 0x25);
    pub const ROW_ALT: Color32 = Color32::from_rgb(0x1b, 0x1d, 0x21);
    pub const ROW_SEL: Color32 = Color32::from_rgb(0x29, 0x2b, 0x31);
    /// The selected track's lane, a shade lighter than the background.
    pub const LANE_SEL: Color32 = Color32::from_rgb(0x1b, 0x1c, 0x20);
    /// Beat lines in the lanes; bar lines use LINE.
    pub const GRID: Color32 = Color32::from_rgb(0x20, 0x22, 0x27);
    pub const LINE: Color32 = Color32::from_rgb(0x2b, 0x2e, 0x35);
    pub const TEXT: Color32 = Color32::from_rgb(0xc9, 0xcb, 0xd1);
    pub const DIM: Color32 = Color32::from_rgb(0x7b, 0x7f, 0x8a);
    pub const ACCENT: Color32 = Color32::from_rgb(0xe3, 0x9b, 0x4b);
    pub const PLAY: Color32 = Color32::from_rgb(0x7c, 0xc4, 0x7a);
    pub const REC: Color32 = Color32::from_rgb(0xe0, 0x52, 0x4f);
    pub const MUTE: Color32 = Color32::from_rgb(0xd7, 0x6b, 0x5e);
    pub const SOLO: Color32 = Color32::from_rgb(0xd9, 0xc1, 0x4a);

    /// One colour per track, repeating.
    pub const TRACKS: [Color32; 6] = [
        Color32::from_rgb(0xe3, 0x9b, 0x4b),
        Color32::from_rgb(0x4f, 0xb3, 0xa6),
        Color32::from_rgb(0x9a, 0x86, 0xd8),
        Color32::from_rgb(0x5b, 0x9b, 0xd5),
        Color32::from_rgb(0xd6, 0x70, 0x8a),
        Color32::from_rgb(0xa7, 0xb9, 0x56),
    ];

    pub fn track(i: usize) -> Color32 {
        TRACKS[i % TRACKS.len()]
    }

    pub fn apply(ctx: &egui::Context) {
        ctx.set_theme(egui::Theme::Dark);
        ctx.all_styles_mut(|s| {
            s.spacing.item_spacing = vec2(4.0, 3.0);
            s.spacing.button_padding = vec2(5.0, 1.0);
            s.spacing.interact_size = vec2(20.0, 18.0);
            s.spacing.slider_rail_height = 3.0;
            s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(12.5));
            s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(12.5));
            s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(10.5));
            s.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(12.0));
            let v = &mut s.visuals;
            v.dark_mode = true;
            v.override_text_color = Some(TEXT);
            v.panel_fill = PANEL;
            v.window_fill = PANEL;
            v.extreme_bg_color = BG;
            v.faint_bg_color = ROW_ALT;
            v.window_stroke = Stroke::new(1.0, LINE);
            v.selection.bg_fill = ACCENT.gamma_multiply(0.45);
            v.selection.stroke = Stroke::new(1.0, ACCENT);
            v.slider_trailing_fill = true;
            v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
            let r = CornerRadius::same(2);
            for w in [
                &mut v.widgets.noninteractive,
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
                &mut v.widgets.open,
            ] {
                w.corner_radius = r;
                w.expansion = 0.0;
            }
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
            v.widgets.inactive.bg_fill = Color32::from_rgb(0x2a, 0x2c, 0x33);
            v.widgets.inactive.weak_bg_fill = Color32::from_rgb(0x25, 0x27, 0x2d);
            v.widgets.hovered.bg_fill = Color32::from_rgb(0x34, 0x37, 0x3f);
            v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x30, 0x33, 0x3a);
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x44, 0x48, 0x52));
            v.widgets.active.bg_fill = ACCENT.gamma_multiply(0.8);
            v.widgets.active.weak_bg_fill = ACCENT.gamma_multiply(0.6);
        });
    }
}

/// A level meter's displayed state: falls back slowly, holds its peak.
#[derive(Clone, Copy)]
struct Meter {
    db: [f32; 2],
    hold: f32,
    hold_until: Option<Instant>,
}

impl Default for Meter {
    fn default() -> Self {
        Meter { db: [FLOOR_DB; 2], hold: FLOOR_DB, hold_until: None }
    }
}

const FLOOR_DB: f32 = -60.0;
const TOP_DB: f32 = 6.0;
/// How fast a meter falls, in dB per second.
const FALL_DB: f32 = 26.0;

impl Meter {
    fn update(&mut self, strip: &Strip, dt: f32, now: Instant) {
        let (l, r) = strip.take_peaks();
        for (shown, peak) in self.db.iter_mut().zip([l, r]) {
            let db = gain_to_db(peak).max(FLOOR_DB);
            *shown = db.max(*shown - FALL_DB * dt).max(FLOOR_DB);
        }
        let top = self.db[0].max(self.db[1]);
        if top >= self.hold || self.hold_until.is_none_or(|t| now > t) {
            self.hold = top;
            self.hold_until = Some(now + Duration::from_millis(1500));
        }
    }

    fn active(&self) -> bool {
        self.db[0] > FLOOR_DB || self.db[1] > FLOOR_DB || self.hold > FLOOR_DB
    }
}

/// Where on a meter a level sits, from 0 (floor) to 1 (top).
fn meter_pos(db: f32) -> f32 {
    ((db - FLOOR_DB) / (TOP_DB - FLOOR_DB)).clamp(0.0, 1.0)
}

const GRIDS: [&str; 4] = ["off", "1/16", "1/8", "1/4"];

#[derive(Clone)]
struct SidechainUiState {
    enabled: bool,
    source_track: usize,
    amount: f32,
    attack_ms: f32,
    release_ms: f32,
}

impl Default for SidechainUiState {
    fn default() -> Self {
        Self {
            enabled: false,
            source_track: 0,
            amount: 0.65,
            attack_ms: 2.0,
            release_ms: 90.0,
        }
    }
}

struct App {
    project: Option<PathBuf>,
    session: Session,
    handle: EngineHandle,
    studio: Studio,
    quit: Arc<AtomicBool>,
    stop_audio: Option<Box<dyn FnOnce()>>,
    /// The audio thread's load as the transport bar shows it.
    health: HealthView,
    /// A bug was caught in a frame: when, so the window says it once.
    last_bug: Option<Instant>,
    /// Track meters, then the reverb return, then the master.
    meters: Vec<Meter>,
    last_frame: Instant,
    log: VecDeque<String>,
    show_log: bool,
    line: String,
    focus_line: bool,
    grid: usize,
    tempo: f64,
    /// The tempo box is being dragged or typed in: do not overwrite it.
    tempo_editing: bool,
    /// What each track's clip looks like in its lane.
    /// The clips along each track as the lanes draw them, and the version
    /// of the session they were drawn from.
    sc: SidechainUiState,
    items: Vec<Vec<items::ItemView>>,
    items_version: Option<u64>,
    /// The clip picked on the arrange page (track, index), and one being dragged.
    item_sel: Option<(usize, usize)>,
    item_drag: Option<items::ItemDrag>,
    /// The clip open in the piano roll.
    roll: Option<roll::Roll>,
    view: View,
    page: Page,
    /// The effect whose settings the mixer page shows.
    fx_open: Option<FxTarget>,
    /// The preset each track last loaded, as shown on the synth page.
    presets: Vec<Option<String>>,
    /// The name the synth page saves the next preset under.
    preset_file: String,
    /// The name typed to save an effect preset under.
    fx_preset_name: String,
    /// Each track's A/B pair of sounds, made the first time it is used.
    ab: Vec<Option<crate::synth_params::AbBank>>,
    /// The keyboard under the synth page.
    piano: keyboard::Piano,
    /// The master limiter's gain reduction as shown: jumps down, falls
    /// back slowly (dB, 0 or below).
    limiting: f32,
    /// The open dialog, if any.
    dialog: Option<dialogs::Dialog>,
    /// The code page's text and what is wrong in it.
    code: code_page::CodeState,
    /// The project to start again with once the window closes.
    reopen: Arc<Mutex<Option<PathBuf>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Arrange,
    Roll,
    Mixer,
    Synth,
    Code,
}

const LOG_LINES: usize = 300;
/// The keyboard strip under the synth page.
const KEYBOARD_H: f32 = 96.0;

impl App {
    fn new(p: Parts, reopen: Arc<Mutex<Option<PathBuf>>>) -> Self {
        let tempo = p.handle.status().tempo();
        let meters = vec![Meter::default(); p.session.tracks.len() + 2];
        let mut app = App {
            project: p.project,
            session: p.session,
            handle: p.handle,
            studio: p.studio,
            quit: p.quit,
            stop_audio: Some(p.stop_audio),
            meters,
            last_frame: Instant::now(),
            health: HealthView::default(),
            last_bug: None,
            log: VecDeque::new(),
            show_log: false,
            line: String::new(),
            focus_line: false,
            grid: 1,
            tempo,
            tempo_editing: false,
            sc: SidechainUiState::default(),
            items: Vec::new(),
            items_version: None,
            item_sel: None,
            item_drag: None,
            roll: None,
            view: View { start: 0.0, ppb: 24.0, follow: true },
            page: Page::Arrange,
            fx_open: None,
            presets: Vec::new(),
            ab: Vec::new(),
            preset_file: String::new(),
            fx_preset_name: String::new(),
            piano: keyboard::Piano::default(),
            limiting: 0.0,
            dialog: None,
            code: code_page::CodeState::default(),
            reopen,
        };
        app.presets = app
            .session
            .tracks
            .iter()
            .map(|t| {
                let p = t.spec.preset.as_deref().filter(|_| t.params.is_some())?;
                Some(std::path::Path::new(p).file_name().map_or(p.to_string(), |f| f.to_string_lossy().into()))
            })
            .collect();
        app.sync_items();
        for w in std::mem::take(&mut app.session.warnings) {
            app.say(w);
        }
        app.say(
            "Space play/stop, Home rewind, R record, Up/Down pick a track, M mute, S solo, + - zoom, F follow, \
             Tab next page, / command line, F2 log; double-click a clip for its notes",
        );
        app
    }

    fn say(&mut self, line: impl Into<String>) {
        for l in line.into().lines() {
            self.log.push_back(l.to_string());
        }
        while self.log.len() > LOG_LINES {
            self.log.pop_front();
        }
    }

    fn drain_console(&mut self) {
        for line in self.studio.console.drain() {
            self.say(line);
        }
    }

    fn send(&mut self, cmd: Command) {
        if self.handle.send(cmd).is_err() {
            self.say("engine busy, try again");
        }
    }

    /// Runs a line as typed in the terminal.
    fn run(&mut self, ctx: &egui::Context, line: &str) {
        let outcome = control::command(line, &mut self.session, &mut self.handle, &mut self.studio);
        match outcome {
            Outcome::Done => {}
            Outcome::Status => control::print_status(&self.studio.console, &self.handle, &self.session),
            Outcome::Send(cmd) => self.send(cmd),
            Outcome::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
        self.drain_console();
    }

    fn apply_darkwave_clip(&mut self, ctx: &egui::Context, clip_name: &str, set_124_bpm: bool) {
        if set_124_bpm {
            self.tempo = 124.0;
            self.run(ctx, "tempo 124");
        }
        self.run(ctx, &format!("clip {clip_name}"));
    }

    fn add_track_ui(&mut self, ctx: &egui::Context) {
        let next = self.session.tracks.len() + 1;
        self.run(ctx, &format!("add-track track{next} none"));
        while self.meters.len() < self.session.tracks.len() + 2 {
            self.meters.push(Meter::default());
        }
        while self.presets.len() < self.session.tracks.len() {
            self.presets.push(None);
        }
    }

    fn toggle_play(&mut self) {
        let cmd = if self.handle.status().is_playing() { Command::Stop } else { Command::Play };
        self.send(cmd);
    }

    fn toggle_record(&mut self, ctx: &egui::Context) {
        if self.studio.recording().is_some() {
            let line = match GRIDS[self.grid] {
                "off" => "rec stop".to_string(),
                g => format!("rec stop {g}"),
            };
            self.run(ctx, &line);
        } else {
            self.run(ctx, "rec");
        }
    }

    fn select(&mut self, i: usize) {
        if i < self.session.tracks.len() {
            self.handle.mixer().select(i);
        }
    }

    fn save(&mut self, ctx: &egui::Context) {
        match self.project.clone() {
            Some(p) => {
                self.save_to(ctx, &p);
            }
            None => self.save_as_dialog(),
        }
    }

    /// Keys that work while the command line is not being typed in.
    fn keys(&mut self, ctx: &egui::Context) {
        // Only a text box keeps the keys to itself. A fader or knob that took
        // focus when clicked gives it back, so Space and the rest still work.
        let typing = ctx.text_edit_focused() || self.tempo_editing;
        if !typing && let Some(id) = ctx.memory(|m| m.focused()) {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
        let pressed = |key: Key, m: Modifiers| ctx.input_mut(|i| i.consume_key(m, key));
        if pressed(Key::S, Modifiers::COMMAND | Modifiers::SHIFT) {
            self.save_as_dialog();
        }
        if pressed(Key::S, Modifiers::COMMAND) {
            self.save(ctx);
        }
        if pressed(Key::O, Modifiers::COMMAND) {
            self.open_dialog();
        }
        if pressed(Key::E, Modifiers::COMMAND) {
            self.export_dialog();
        }
        if pressed(Key::Q, Modifiers::COMMAND) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if pressed(Key::F2, Modifiers::NONE) {
            self.show_log = !self.show_log;
        }
        if typing {
            insert_clipboard_keys(ctx);
        }
        if typing || self.dialog.is_some() {
            return;
        }
        // on the synth page with `keys` on, the letters play notes instead
        self.computer_keys(ctx);
        match self.page {
            Page::Roll => self.roll_keys(ctx),
            Page::Arrange => {
                if let Some((t, k)) = self.item_sel {
                    if pressed(Key::Delete, Modifiers::NONE) || pressed(Key::Backspace, Modifiers::NONE) {
                        self.delete_item(t, k);
                    }
                    if pressed(Key::D, Modifiers::COMMAND) {
                        self.duplicate_item(t, k);
                    }
                    if pressed(Key::Enter, Modifiers::NONE) {
                        self.open_roll(t, k);
                    }
                }
            }
            _ => {}
        }
        let none = Modifiers::NONE;
        if pressed(Key::Space, none) {
            self.toggle_play();
        }
        if pressed(Key::Home, none) {
            self.send(Command::Rewind);
            self.view.start = 0.0;
        }
        if pressed(Key::R, none) {
            self.toggle_record(ctx);
        }
        if pressed(Key::Escape, none) && self.studio.recording().is_some() {
            self.run(ctx, "rec cancel");
        }
        let selected = self.handle.mixer().selected();
        if pressed(Key::ArrowUp, none) && selected > 0 {
            self.select(selected - 1);
        }
        if pressed(Key::ArrowDown, none) {
            self.select(selected + 1);
        }
        if pressed(Key::M, none) {
            self.run(ctx, "mute");
        }
        if pressed(Key::S, none) {
            self.run(ctx, "solo");
        }
        if pressed(Key::Slash, none) {
            self.focus_line = true;
        }
        if pressed(Key::Tab, none) {
            match self.page {
                Page::Arrange => self.open_roll_for_selection(),
                Page::Roll => self.page = Page::Mixer,
                Page::Mixer => self.page = Page::Synth,
                Page::Synth => self.page = Page::Code,
                Page::Code => self.page = Page::Arrange,
            }
        }
        if pressed(Key::F, none) {
            self.view.follow = !self.view.follow;
        }
        // zoom around the playhead if it is in view, else around the left edge
        let zoom_in = pressed(Key::Plus, none) || pressed(Key::Equals, none) || pressed(Key::Plus, Modifiers::SHIFT);
        let zoom_out = pressed(Key::Minus, none);
        if zoom_in || zoom_out {
            let factor = if zoom_in { 1.5 } else { 1.0 / 1.5 };
            let pos = self.handle.status().position_beats();
            let anchor = if pos >= self.view.start { ((pos - self.view.start) as f32) * self.view.ppb } else { 0.0 };
            self.view.zoom(factor, 0.0, anchor);
        }
    }

    fn update_meters(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.25);
        self.last_frame = now;
        let mixer = self.handle.mixer().clone();
        let n = self.session.tracks.len();
        while self.meters.len() < n + 2 {
            self.meters.push(Meter::default());
        }
        let track_strips = mixer.tracks();
        for (i, s) in track_strips.iter().enumerate().take(n) {
            self.meters[i].update(s, dt, now);
        }
        self.meters[n].update(mixer.reverb_return(), dt, now);
        self.meters[n + 1].update(mixer.master(), dt, now);
        let gr = mixer.master_bus().take_gain_reduction_db();
        self.limiting = gr.min((self.limiting + 20.0 * dt).min(0.0));
    }

    fn transport(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let status = self.handle.status().clone();
        let playing = status.is_playing();
        let recording = self.studio.recording().is_some();
        ui.horizontal_centered(|ui| {
            ui.menu_button("file", |ui| {
                let item = |ui: &mut egui::Ui, text: &str, keys: &str| {
                    ui.add(egui::Button::new(text).shortcut_text(egui::RichText::new(keys).color(theme::DIM)))
                        .clicked()
                };
                if item(ui, "open...", "Ctrl+O") {
                    self.open_dialog();
                }
                if item(ui, "save", "Ctrl+S") {
                    self.save(&ctx);
                }
                if item(ui, "save as...", "Ctrl+Shift+S") {
                    self.save_as_dialog();
                }
                ui.separator();
                if item(ui, "export...", "Ctrl+E") {
                    self.export_dialog();
                }
                ui.separator();
                if item(ui, "quit", "Ctrl+Q") {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.add_space(6.0);
            if icon_button(ui, Icon::Rewind, false, theme::TEXT).on_hover_text("Rewind (Home)").clicked() {
                self.send(Command::Rewind);
            }
            let (icon, tip) = if playing { (Icon::Stop, "Stop (Space)") } else { (Icon::Play, "Play (Space)") };
            if icon_button(ui, icon, playing, theme::PLAY).on_hover_text(tip).clicked() {
                self.toggle_play();
            }
            let tip = if recording {
                "Stop recording and keep the take (R), Esc drops it"
            } else {
                "Record the keyboard on the selected track (R)"
            };
            if icon_button(ui, Icon::Record, recording, theme::REC).on_hover_text(tip).clicked() {
                self.toggle_record(&ctx);
            }
            ui.add_space(10.0);

            let beats = status.position_beats();
            let bar = (beats / 4.0).floor() as u64 + 1;
            let beat = (beats % 4.0).floor() as u64 + 1;
            let step = ((beats.fract()) * 4.0).floor() as u64 + 1;
            let secs = beats * 60.0 / status.tempo().max(1.0);
            ui.label(
                egui::RichText::new(format!("{bar:>3}.{beat}.{step}"))
                    .font(FontId::monospace(17.0))
                    .color(if playing { theme::TEXT } else { theme::DIM }),
            );
            ui.label(
                egui::RichText::new(format!("{}:{:04.1}", (secs / 60.0).floor() as u64, secs % 60.0))
                    .font(FontId::monospace(12.0))
                    .color(theme::DIM),
            );
            ui.add_space(10.0);

            if !self.tempo_editing {
                self.tempo = status.tempo();
            }
            let r = ui.add(
                egui::DragValue::new(&mut self.tempo)
                    .range(20.0..=400.0)
                    .speed(0.2)
                    .fixed_decimals(1)
                    .suffix(" bpm"),
            );
            self.tempo_editing = r.dragged() || r.has_focus();
            if r.changed() {
                let t = self.tempo;
                self.send(Command::SetTempo(t));
            }
            r.on_hover_text("Tempo: drag, or double-click and type");

            ui.add_space(6.0);
            ui.label(egui::RichText::new("grid").color(theme::DIM));
            egui::ComboBox::from_id_salt("grid")
                .width(54.0)
                .selected_text(GRIDS[self.grid])
                .show_ui(ui, |ui| {
                    for (i, g) in GRIDS.iter().enumerate() {
                        ui.selectable_value(&mut self.grid, i, *g);
                    }
                })
                .response
                .on_hover_text("Grid for recorded notes");

            ui.add_space(6.0);
            if toggle_text(ui, "+ track", false)
                .on_hover_text("Add a new track")
                .clicked()
            {
                self.add_track_ui(&ctx);
            }
            if toggle_text(ui, "+ kick (124)", false)
                .on_hover_text("Load D-minor danger kick on selected track at 124 BPM")
                .clicked()
            {
                self.apply_darkwave_clip(&ctx, "kick", true);
            }
            if toggle_text(ui, "sc", self.sc.enabled)
                .on_hover_text("Sidechain ducking settings")
                .clicked()
            {
                self.sc.enabled = !self.sc.enabled;
                if self.sc.enabled {
                    let target = self.handle.mixer().selected();
                    self.run(
                        &ctx,
                        &format!(
                            "sc {} {} {:.2} {:.1} {:.1}",
                            self.sc.source_track + 1,
                            target + 1,
                            self.sc.amount,
                            self.sc.attack_ms,
                            self.sc.release_ms
                        ),
                    );
                } else {
                    self.run(&ctx, "sc off");
                }
            }

            ui.add_space(8.0);
            let pages = [(Page::Arrange, "arrange"), (Page::Roll, "piano roll"), (Page::Mixer, "mixer"), (Page::Synth, "synth"), (Page::Code, "code")];
            for (page, name) in pages {
                if toggle_text(ui, name, self.page == page).on_hover_text("Switch pages (Tab)").clicked() {
                    if page == Page::Roll {
                        self.open_roll_for_selection();
                    } else {
                        self.page = page;
                    }
                }
            }

            if let Some(t) = self.studio.recording() {
                let name = &self.session.tracks[t].spec.name;
                ui.label(egui::RichText::new(format!("recording {name}")).color(theme::REC));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let n = self.session.tracks.len();
                meter(ui, &self.meters[n + 1], vec2(120.0, 12.0));
                let master = self.handle.mixer().master();
                fader(ui, master, 90.0, "Master volume, double-click for 0 dB");
                ui.label(egui::RichText::new("master").color(theme::DIM));
                ui.add_space(8.0);
                self.health(ui);
            });
        });
    }

    /// Track heads on the left, their clips along the song on the right,
    /// a bar ruler on top.
    fn arrange(&mut self, ui: &mut egui::Ui) {
        let mixer = self.handle.mixer().clone();
        let status = self.handle.status().clone();
        let pos = status.position_beats();
        let playing = status.is_playing();
        let selected = mixer.selected();
        let full = ui.available_rect_before_wrap();
        let width = full.width();

        // the ruler: click or drag to move the song position
        let (ruler_row, _) = ui.allocate_exact_size(vec2(width, RULER_H), Sense::hover());
        let ruler = Rect::from_min_max(pos2(ruler_row.left() + HEAD_W, ruler_row.top()), ruler_row.max);
        let lanes_w = ruler.width().max(1.0);
        if self.view.follow && playing {
            let x = self.view.x(ruler.left(), pos);
            if x > ruler.right() - lanes_w * 0.08 || x < ruler.left() {
                self.view.start = (pos - (lanes_w * 0.1 / self.view.ppb) as f64).max(0.0);
            }
        }
        let corner = Rect::from_min_max(ruler_row.min, pos2(ruler.left(), ruler_row.bottom()));
        ui.painter().rect_filled(ruler_row, 0.0, theme::PANEL);
        let mut c = ui.new_child(
            UiBuilder::new()
                .max_rect(corner.shrink2(vec2(8.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        let follow = self.view.follow;
        if toggle_text(&mut c, "follow", follow).on_hover_text("Keep the playhead in view (F)").clicked() {
            self.view.follow = !follow;
        }
        c.label(egui::RichText::new(zoom_text(self.view.ppb)).small().color(theme::DIM))
            .on_hover_text("Zoom: Ctrl+wheel or + and -; scroll with Shift+wheel");
        let r = ui.interact(ruler, ui.scope_id().with("ruler"), Sense::click_and_drag());
        if (r.clicked() || r.dragged())
            && let Some(p) = r.interact_pointer_pos()
        {
            let beat = self.view.beat(ruler.left(), p.x).max(0.0);
            let beat = if ui.input(|i| i.modifiers.shift) { beat } else { beat.round() };
            self.send(Command::Locate(beat));
        }
        paint_ruler(ui.painter(), ruler, &self.view);

        // the wheel over the lanes: Ctrl zooms, sideways (or Shift) scrolls
        let lanes_col = Rect::from_min_max(pos2(ruler.left(), ruler.top()), full.max);
        if ui.rect_contains_pointer(lanes_col) {
            let (zoom, dx, pointer) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta.x, i.pointer.hover_pos()));
            if zoom != 1.0 {
                let anchor = pointer.map_or(ruler.left(), |p| p.x);
                self.view.zoom(zoom, ruler.left(), anchor);
            }
            if dx != 0.0 {
                self.view.start = (self.view.start - (dx / self.view.ppb) as f64).max(0.0);
                self.view.follow = false;
            }
        }

        let take = self.studio.recording().zip(self.studio.recording_start());
        let mut clicked = None;
        let mut lanes: Vec<(usize, Rect)> = Vec::new();
        let mut actions: Vec<items::ItemAction> = Vec::new();
        let mut hits = Vec::new();
        let this = &*self;
        let (session, meters, view) = (&self.session, &self.meters, &self.view);
        let dummy_strip = Strip::new(0.0, 0.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, t) in session.tracks.iter().enumerate() {
                let s = mixer.tracks().get(i).unwrap_or(&dummy_strip);
                let (row, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
                if resp.clicked() {
                    clicked = Some(i);
                }
                let head = Rect::from_min_max(row.min, pos2(row.left() + HEAD_W, row.bottom()));
                let lane = Rect::from_min_max(pos2(head.right(), row.top()), row.max);
                let colour = theme::track(i);
                let sel = i == selected;
                let p = ui.painter();
                p.rect_filled(head, 0.0, if sel { theme::ROW_SEL } else { theme::ROW });
                p.rect_filled(Rect::from_min_size(head.min, vec2(3.0, ROW_H)), 0.0, colour);
                p.rect_filled(lane, 0.0, if sel { theme::LANE_SEL } else { theme::BG });
                p.line_segment([row.left_bottom(), row.right_bottom()], Stroke::new(1.0, theme::LINE));
                p.line_segment([head.right_top(), head.right_bottom()], Stroke::new(1.0, theme::LINE));

                let rec = match take {
                    Some((track, start)) if track == i => Some(start),
                    _ => None,
                };
                let lp = ui.painter_at(lane);
                paint_lane(&lp, lane, view, None);
                this.paint_items(&lp, lane, i, colour);
                if let Some(s) = rec {
                    paint_lane(&lp, lane, view, Some((s, pos)));
                }
                if resp.double_clicked()
                    && let Some(p) = resp.interact_pointer_pos()
                    && lane.contains(p)
                {
                    actions.push(items::ItemAction::New(i, view.beat(lane.left(), p.x)));
                }
                let visible = lane.intersect(ui.clip_rect());
                if visible.height() > 0.0 {
                    hits.push((i, this.item_hits(ui, visible, i)));
                }
                lanes.push((i, lane));
                track_head(ui, head, i, t, s, &meters[i], sel, rec.is_some());
            }

            // the shared reverb's return, under the tracks
            let n = session.tracks.len();
            let (row, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
            let head = Rect::from_min_max(row.min, pos2(row.left() + HEAD_W, row.bottom()));
            let p = ui.painter();
            p.rect_filled(head, 0.0, theme::ROW_ALT);
            p.line_segment([head.right_top(), head.right_bottom()], Stroke::new(1.0, theme::LINE));
            p.line_segment([row.left_bottom(), row.right_bottom()], Stroke::new(1.0, theme::LINE));
            let mut h = ui.new_child(
                UiBuilder::new()
                    .max_rect(head.shrink2(vec2(10.0, 0.0)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let ret = mixer.reverb_return();
            h.label(egui::RichText::new("reverb return").color(theme::DIM));
            h.add_space(8.0);
            if toggle(&mut h, "M", ret.is_muted(), theme::MUTE).clicked() {
                ret.set_mute(!ret.is_muted());
            }
            fader(&mut h, ret, 70.0, "Reverb return, double-click for 0 dB");
            h.with_layout(Layout::right_to_left(Align::Center), |h| meter(h, &meters[n], vec2(54.0, 8.0)));
        });
        if let Some(i) = clicked {
            mixer.select(i);
            self.item_sel = None;
        }
        for (track, h) in hits {
            self.item_input(ui, track, h, ruler.left(), &mut actions);
        }
        self.item_drag_update(ui, &lanes, ruler.left());
        self.item_actions(actions);

        // the playhead, over the ruler and every lane
        let x = self.view.x(ruler.left(), pos);
        if x >= ruler.left() && x <= ruler.right() {
            let p = ui.painter_at(lanes_col);
            let c = if take.is_some() { theme::REC } else if playing { theme::TEXT } else { theme::ACCENT };
            p.line_segment([pos2(x, ruler.top()), pos2(x, full.bottom())], Stroke::new(1.0, c));
            p.add(egui::Shape::convex_polygon(
                vec![pos2(x - 5.0, ruler.top()), pos2(x + 5.0, ruler.top()), pos2(x, ruler.top() + 6.0)],
                c,
                Stroke::NONE,
            ));
        }
    }

    fn sidechain_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let track_count = self.session.tracks.len();
        let target = self.handle.mixer().selected();
        ui.horizontal_centered(|ui| {
            ui.label(egui::RichText::new("sidechain").color(theme::ACCENT));
            let mut src_label = if track_count == 0 {
                "none".to_string()
            } else {
                let idx = self.sc.source_track.min(track_count - 1);
                format!("{}: {}", idx + 1, self.session.tracks[idx].spec.name)
            };
            let _ = egui::ComboBox::from_id_salt("sc_src")
                .width(120.0)
                .selected_text(&src_label)
                .show_ui(ui, |ui| {
                    for (i, t) in self.session.tracks.iter().enumerate() {
                        let label = format!("{}: {}", i + 1, t.spec.name);
                        if ui.selectable_value(&mut self.sc.source_track, i, label).clicked() {
                            src_label = format!("{}: {}", i + 1, t.spec.name);
                        }
                    }
                });
            ui.label(egui::RichText::new(format!("-> t{}", target + 1)).color(theme::DIM));
            let r_amt = ui.add(egui::Slider::new(&mut self.sc.amount, 0.0..=1.0).text("amt").fixed_decimals(2));
            let r_atk = ui.add(egui::Slider::new(&mut self.sc.attack_ms, 0.2..=50.0).text("atk ms").fixed_decimals(1));
            let r_rel = ui.add(egui::Slider::new(&mut self.sc.release_ms, 10.0..=400.0).text("rel ms").fixed_decimals(0));
            if self.sc.enabled && (r_amt.changed() || r_atk.changed() || r_rel.changed()) {
                self.run(
                    &ctx,
                    &format!(
                        "sc {} {} {:.2} {:.1} {:.1}",
                        self.sc.source_track + 1,
                        target + 1,
                        self.sc.amount,
                        self.sc.attack_ms,
                        self.sc.release_ms
                    ),
                );
            }
            if toggle_text(ui, "off", false).clicked() {
                self.sc.enabled = false;
                self.run(&ctx, "sc off");
            }
        });
    }

    fn command_line(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal_centered(|ui| {
            ui.label(egui::RichText::new(">").monospace().color(theme::ACCENT));
            let edit = egui::TextEdit::singleline(&mut self.line)
                .desired_width(300.0)
                .font(egui::TextStyle::Monospace)
                .hint_text("command, as in the terminal (/)");
            let r = ui.add(edit);
            if self.focus_line {
                r.request_focus();
                self.focus_line = false;
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let line = std::mem::take(&mut self.line);
                if !line.trim().is_empty() {
                    self.say(format!("> {line}"));
                    self.run(&ctx, &line);
                }
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                r.surrender_focus();
            }
            ui.add_space(8.0);
            let last = self.log.back().cloned().unwrap_or_default();
            let r = ui.add(egui::Label::new(egui::RichText::new(last).color(theme::DIM)).truncate().sense(Sense::click()));
            if r.on_hover_text("Click or F2 for the log").clicked() {
                self.show_log = !self.show_log;
            }
        });
    }

    fn log_panel(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            for l in &self.log {
                ui.label(egui::RichText::new(l).monospace().color(theme::DIM));
            }
        });
    }
}

/// What the transport bar shows about the audio thread, read twice a second.
#[derive(Default)]
struct HealthView {
    load: f32,
    read: Option<Instant>,
}

impl App {
    /// The audio thread's health at the right of the transport bar: its
    /// load, and in colour when something is wrong (not real-time, xruns,
    /// allocations, a failure). Hover for the whole story.
    fn health(&mut self, ui: &mut egui::Ui) {
        let st = self.handle.status().clone();
        if self.health.read.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
            self.health.load = st.take_peak_load();
            self.health.read = Some(Instant::now());
        }
        let xruns = st.xruns();
        let allocs = crate::rt::audio_allocations();
        let realtime = st.scheduling().map(|s| s.is_realtime());
        let (text, color) = if st.audio_failed() {
            ("audio stopped".to_string(), theme::REC)
        } else {
            let mut t = format!("dsp {:.0}%", self.health.load * 100.0);
            if xruns > 0 {
                t += &format!("  xrun {xruns}");
            }
            if realtime == Some(false) {
                t += "  not rt";
            }
            let bad = xruns > 0 || allocs > 0 || realtime == Some(false) || self.health.load > 0.8;
            (t, if bad { theme::ACCENT } else { theme::DIM })
        };
        let sched = match st.scheduling() {
            Some(s) if s.is_realtime() => format!("real-time ({} {})", s.policy_name(), s.priority),
            Some(s) => format!("NOT real-time ({}): start JACK with -R, see the README", s.policy_name()),
            None => "scheduling not known yet".into(),
        };
        let tip = format!(
            "Audio thread: {sched}\nLoad: {:.0}% now, {:.0}% at most\nXruns: {xruns}\nLate blocks: {}\nAllocations on the audio thread: {allocs}",
            self.health.load * 100.0,
            st.max_load() * 100.0,
            st.late_blocks(),
        );
        ui.label(egui::RichText::new(text).monospace().color(color)).on_hover_text(tip);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // a bug in one frame must not take the song with it: catch it, keep
        // the work in the autosave and carry on with the next frame
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.frame(ui, frame)));
        if caught.is_err() {
            let first = self.last_bug.is_none_or(|t| t.elapsed() > Duration::from_secs(60));
            self.last_bug = Some(Instant::now());
            if first {
                self.say(format!("the window hit a bug (details in {})", crate::recovery::crash_log().display()));
                self.studio.save_for_safety(&self.session, &self.handle);
                self.drain_console();
                self.show_log = true;
            }
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.exit(gl);
    }
}

impl App {
    fn frame(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.quit.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.studio.poll(&mut self.handle);
        self.studio.guard(&self.session, &self.handle);
        for t in &self.session.tracks {
            if let Some(inst) = &t.clap
                && inst.poll_main_thread()
            {
                self.studio
                    .console
                    .say(format!("{}: the plugin asked for a restart, not supported yet", t.spec.name));
            }
        }
        self.drain_console();
        if self.session.unsent.iter().any(|u| *u) {
            control::send_song(&mut self.session, &mut self.handle);
        }
        self.sync_items();
        if self.page != Page::Roll {
            self.roll_away();
        }
        self.update_meters();
        self.piano_housekeeping(&ctx);
        self.keys(&ctx);

        let bar = |fill| egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(8, 4));
        egui::Panel::top("transport").exact_size(38.0).frame(bar(theme::PANEL)).show(ui, |ui| self.transport(ui));
        if self.sc.enabled {
            egui::Panel::top("sidechain")
                .exact_size(28.0)
                .frame(bar(theme::PANEL))
                .show(ui, |ui| self.sidechain_panel(ui));
        }
        egui::Panel::bottom("command").exact_size(26.0).frame(bar(theme::PANEL)).show(ui, |ui| self.command_line(ui));
        if self.show_log {
            egui::Panel::bottom("log")
                .resizable(true)
                .default_size(140.0)
                .frame(bar(theme::BG))
                .show(ui, |ui| self.log_panel(ui));
        }
        if self.page == Page::Synth {
            egui::Panel::bottom("piano")
                .exact_size(KEYBOARD_H)
                .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(10, 6)))
                .show(ui, |ui| self.piano(ui));
        }
        match self.page {
            Page::Arrange => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(theme::BG))
                    .show(ui, |ui| self.arrange(ui));
            }
            Page::Roll => {
                egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG)).show(ui, |ui| self.roll_page(ui));
            }
            Page::Mixer => self.mixer(ui),
            Page::Synth => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::symmetric(10, 8)))
                    .show(ui, |ui| self.synth(ui));
            }
            Page::Code => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::symmetric(10, 8)))
                    .show(ui, |ui| self.code_page(ui));
            }
        }

        self.dialogs(&ctx);

        // redraw often only while something moves
        let busy = self.handle.status().is_playing()
            || self.studio.recording().is_some()
            || self.meters.iter().any(Meter::active);
        ctx.request_repaint_after(Duration::from_millis(if busy { 33 } else { 500 }));
    }

    fn exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // unsaved changes go to the autosave, offered at the next start
        self.studio.save_for_safety(&self.session, &self.handle);
        for line in self.studio.console.drain() {
            println!("{line}");
        }
        if !self.handle.shutdown(Duration::from_secs(2)) {
            eprintln!("audio thread did not confirm shutdown in time");
        }
        if let Some(stop) = self.stop_audio.take() {
            stop();
        }
    }
}

// --- the arrange view ---------------------------------------------------------

const HEAD_W: f32 = 330.0;
const RULER_H: f32 = 22.0;
const ROW_H: f32 = 48.0;
const PPB_MIN: f32 = 1.5;
const PPB_MAX: f32 = 320.0;

/// Which part of the song the lanes show.
struct View {
    /// The beat at the lanes' left edge.
    start: f64,
    /// Pixels per beat.
    ppb: f32,
    /// Scroll along with the playhead while playing.
    follow: bool,
}

impl View {
    fn x(&self, left: f32, beat: f64) -> f32 {
        left + ((beat - self.start) as f32) * self.ppb
    }

    fn beat(&self, left: f32, x: f32) -> f64 {
        self.start + ((x - left) / self.ppb) as f64
    }

    /// Zooms by `factor`, keeping the beat under `anchor` (an x) in place.
    fn zoom(&mut self, factor: f32, left: f32, anchor: f32) {
        let at = self.beat(left, anchor);
        self.ppb = (self.ppb * factor).clamp(PPB_MIN, PPB_MAX);
        self.start = (at - ((anchor - left) / self.ppb) as f64).max(0.0);
    }
}

fn zoom_text(ppb: f32) -> String {
    let bars = 400.0 / (ppb * 4.0);
    if bars >= 1.5 { format!("{bars:.0} bars / 400 px") } else { format!("{:.1} beats / 100 px", 100.0 / ppb) }
}

/// A note in a clip, in beats from the clip's start.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Note {
    start: f64,
    end: f64,
    key: u8,
    velocity: u8,
}

/// A clip's notes: each note on ends at the next note off of the same key on
/// the same channel; one still on ends with the clip.
fn notes_of(seq: &Sequence) -> Vec<Note> {
    let mut open: Vec<(u8, u8, f64, u8)> = Vec::new();
    let mut notes = Vec::new();
    for e in seq.events() {
        let (kind, ch, key, vel) = (e.data[0] & 0xF0, e.data[0] & 0x0F, e.data[1], e.data[2]);
        if kind == 0x90 && vel > 0 {
            open.push((ch, key, e.beat, vel));
        } else if (kind == 0x80 || kind == 0x90)
            && let Some(at) = open.iter().position(|o| o.0 == ch && o.1 == key)
        {
            let (_, key, start, velocity) = open.remove(at);
            notes.push(Note { start, end: e.beat.max(start), key, velocity });
        }
    }
    let end = seq.length_beats();
    notes.extend(open.into_iter().map(|(_, key, start, velocity)| Note { start, end, key, velocity }));
    notes.sort_by(|a, b| a.start.total_cmp(&b.start));
    notes
}

fn bar_step(ppb: f32) -> f64 {
    // label every bar if a bar is wide enough, else every 2, 4, 8, ... bars
    let mut step = 1.0;
    while (step * 4.0) as f32 * ppb < 34.0 {
        step *= 2.0;
    }
    step
}

fn paint_ruler(p: &egui::Painter, ruler: Rect, view: &View) {
    let p = p.with_clip_rect(ruler);
    p.line_segment([ruler.left_bottom(), ruler.right_bottom()], Stroke::new(1.0, theme::LINE));
    let step = bar_step(view.ppb);
    let first = (view.start / 4.0 / step).floor() * step;
    let mut bar = first;
    while view.x(ruler.left(), bar * 4.0) < ruler.right() {
        let x = view.x(ruler.left(), bar * 4.0);
        p.line_segment([pos2(x, ruler.bottom() - 7.0), pos2(x, ruler.bottom())], Stroke::new(1.0, theme::DIM));
        p.text(pos2(x + 3.0, ruler.center().y - 2.0), Align2::LEFT_CENTER, format!("{}", bar as u64 + 1), FontId::proportional(10.5), theme::DIM);
        if view.ppb >= 12.0 && step == 1.0 {
            for b in 1..4 {
                let x = view.x(ruler.left(), bar * 4.0 + b as f64);
                p.line_segment([pos2(x, ruler.bottom() - 3.0), pos2(x, ruler.bottom())], Stroke::new(1.0, theme::LINE));
            }
        }
        bar += step;
    }
}

/// One lane's grid, or with `rec` (from, to) the take being recorded over it.
fn paint_lane(p: &egui::Painter, lane: Rect, view: &View, rec: Option<(f64, f64)>) {
    let left = lane.left();
    if let Some((from, to)) = rec {
        let r = Rect::from_min_max(
            pos2(view.x(left, from), lane.top() + 2.0),
            pos2(view.x(left, to), lane.bottom() - 2.0),
        );
        p.rect_filled(r, 2.0, theme::REC.gamma_multiply(0.18));
        p.rect_stroke(r, 2.0, Stroke::new(1.0, theme::REC.gamma_multiply(0.7)), StrokeKind::Inside);
        return;
    }
    let first = view.beat(left, lane.left()).max(0.0);
    let last = view.beat(left, lane.right());
    // bars, and beats when there is room
    let step = bar_step(view.ppb) * 4.0;
    let mut b = (first / step).floor() * step;
    while b <= last {
        let x = view.x(left, b);
        p.line_segment([pos2(x, lane.top()), pos2(x, lane.bottom())], Stroke::new(1.0, theme::LINE));
        if view.ppb >= 12.0 && step == 4.0 {
            for k in 1..4 {
                let x = view.x(left, b + k as f64);
                p.line_segment([pos2(x, lane.top()), pos2(x, lane.bottom())], Stroke::new(1.0, theme::GRID));
            }
        }
        b += step;
    }
}

/// A track's head: number, name, instrument, mute, solo on top; volume, pan
/// and the level below.
#[allow(clippy::too_many_arguments)]
fn track_head(
    ui: &mut egui::Ui,
    head: Rect,
    i: usize,
    t: &crate::project::SessionTrack,
    s: &Strip,
    m: &Meter,
    selected: bool,
    recording: bool,
) {
    let inner = head.shrink2(vec2(10.0, 3.0));
    let (top, bottom) = inner.split_top_bottom_at_fraction(0.5);
    let mut u = ui.new_child(UiBuilder::new().max_rect(top).layout(Layout::left_to_right(Align::Center)));
    u.label(egui::RichText::new(format!("{:>2}", i + 1)).monospace().color(theme::DIM));
    if recording {
        let (r, _) = u.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
        u.painter().circle_filled(r.center(), 4.0, theme::REC);
    }
    let name = egui::RichText::new(&t.spec.name);
    u.label(if selected { name.strong().color(Color32::WHITE) } else { name });
    u.label(egui::RichText::new(&t.instrument_name).small().color(theme::DIM));
    u.with_layout(Layout::right_to_left(Align::Center), |u| {
        if toggle(u, "S", s.is_soloed(), theme::SOLO).on_hover_text("Solo (S)").clicked() {
            s.set_solo(!s.is_soloed());
        }
        if toggle(u, "M", s.is_muted(), theme::MUTE).on_hover_text("Mute (M)").clicked() {
            s.set_mute(!s.is_muted());
        }
    });
    let mut u = ui.new_child(UiBuilder::new().max_rect(bottom).layout(Layout::left_to_right(Align::Center)));
    u.add_space(22.0);
    fader(&mut u, s, 70.0, "Volume, double-click for 0 dB");
    u.add_space(4.0);
    pan_knob(&mut u, s);
    u.with_layout(Layout::right_to_left(Align::Center), |u| meter(u, m, vec2(54.0, 8.0)));
}

// --- small custom widgets -----------------------------------------------------

#[derive(Clone, Copy)]
enum Icon {
    Rewind,
    Play,
    Stop,
    Record,
}

fn icon_button(ui: &mut egui::Ui, icon: Icon, on: bool, colour: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 24.0), Sense::click());
    let p = ui.painter();
    let bg = if on {
        colour.gamma_multiply(0.22)
    } else if resp.hovered() {
        Color32::from_rgb(0x2c, 0x2e, 0x35)
    } else {
        Color32::TRANSPARENT
    };
    p.rect_filled(rect, 2.0, bg);
    if on {
        p.rect_stroke(rect, 2.0, Stroke::new(1.0, colour.gamma_multiply(0.7)), StrokeKind::Inside);
    }
    let c = rect.center();
    let fg = if on || resp.hovered() { colour } else { colour.gamma_multiply(0.8) };
    let tri = |pts: Vec<egui::Pos2>| egui::Shape::convex_polygon(pts, fg, Stroke::NONE);
    match icon {
        Icon::Play => {
            p.add(tri(vec![c + vec2(-4.0, -6.0), c + vec2(6.0, 0.0), c + vec2(-4.0, 6.0)]));
        }
        Icon::Stop => {
            p.rect_filled(Rect::from_center_size(c, vec2(10.0, 10.0)), 1.0, fg);
        }
        Icon::Record => {
            p.circle_filled(c, 5.5, fg);
        }
        Icon::Rewind => {
            p.rect_filled(Rect::from_min_size(c + vec2(-6.0, -5.5), vec2(2.0, 11.0)), 0.0, fg);
            p.add(tri(vec![c + vec2(-3.0, 0.0), c + vec2(6.0, -5.5), c + vec2(6.0, 5.5)]));
        }
    }
    resp
}

/// A small square switch with a letter, lit in `colour` when on.
fn toggle(ui: &mut egui::Ui, letter: &str, on: bool, colour: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(18.0, 16.0), Sense::click());
    let p = ui.painter();
    let (bg, fg) = if on {
        (colour, theme::BG)
    } else if resp.hovered() {
        (Color32::from_rgb(0x34, 0x37, 0x3f), theme::TEXT)
    } else {
        (Color32::from_rgb(0x2a, 0x2c, 0x33), theme::DIM)
    };
    p.rect_filled(rect, 2.0, bg);
    p.text(rect.center(), Align2::CENTER_CENTER, letter, FontId::proportional(10.5), fg);
    resp
}

/// A small switch with a word on it, lit in the accent when on.
fn toggle_text(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(10.5), theme::TEXT);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 10.0, 16.0), Sense::click());
    let (bg, fg) = if on {
        (theme::ACCENT.gamma_multiply(0.25), theme::ACCENT)
    } else if resp.hovered() {
        (Color32::from_rgb(0x34, 0x37, 0x3f), theme::TEXT)
    } else {
        (Color32::from_rgb(0x2a, 0x2c, 0x33), theme::DIM)
    };
    let p = ui.painter();
    p.rect_filled(rect, 2.0, bg);
    p.text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(10.5), fg);
    resp
}

/// A volume fader for a strip, with its value beside it. The slider runs in
/// dB from -60; dragging to the far left mutes the strip's level entirely.
fn fader(ui: &mut egui::Ui, strip: &Strip, width: f32, tip: &str) {
    let mut db = strip.volume_db().max(FLOOR_DB);
    ui.spacing_mut().slider_width = width;
    let r = ui.add(egui::Slider::new(&mut db, FLOOR_DB..=MAX_VOLUME_DB).show_value(false));
    if r.double_clicked() {
        strip.set_volume_db(0.0);
    } else if r.changed() {
        strip.set_volume_db(if db <= FLOOR_DB { crate::mixer::MIN_VOLUME_DB } else { db });
    }
    r.on_hover_text(tip);
    ui.label(egui::RichText::new(db_text(strip.volume_db())).monospace().small().color(theme::DIM));
}

fn pan_knob(ui: &mut egui::Ui, strip: &Strip) {
    let mut pan = strip.pan();
    ui.spacing_mut().slider_width = 44.0;
    let r = ui.add(egui::Slider::new(&mut pan, -1.0..=1.0).show_value(false).trailing_fill(false));
    if r.double_clicked() {
        strip.set_pan(0.0);
    } else if r.changed() {
        strip.set_pan(pan);
    }
    r.on_hover_text("Pan, double-click for centre");
    ui.label(egui::RichText::new(pan_text(strip.pan())).monospace().small().color(theme::DIM));
}

/// A two-bar level meter, -60 to +6 dB, with a 0 dB mark and the held peak.
fn meter(ui: &mut egui::Ui, m: &Meter, size: Vec2) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 1.0, theme::BG);
    let h = (rect.height() - 1.0) / 2.0;
    for (ch, db) in m.db.iter().enumerate() {
        let y = rect.top() + ch as f32 * (h + 1.0);
        let w = rect.width() * meter_pos(*db);
        let colour = if *db > 0.0 {
            theme::REC
        } else if *db > -6.0 {
            theme::SOLO
        } else {
            theme::PLAY
        };
        p.rect_filled(Rect::from_min_size(pos2(rect.left(), y), vec2(w, h)), 0.0, colour.gamma_multiply(0.85));
    }
    let zero = rect.left() + rect.width() * meter_pos(0.0);
    p.line_segment([pos2(zero, rect.top()), pos2(zero, rect.bottom())], Stroke::new(1.0, theme::LINE));
    if m.hold > FLOOR_DB {
        let x = rect.left() + rect.width() * meter_pos(m.hold);
        let c = if m.hold > 0.0 { theme::REC } else { theme::TEXT };
        p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.0, c));
    }
    if resp.hovered() {
        let text = if m.hold > FLOOR_DB { format!("peak {:.1} dB", m.hold) } else { "silent".into() };
        resp.on_hover_text(text);
    }
}

/// Shift+Insert, Ctrl+Insert and Shift+Delete in a text box. egui-winit turns
/// them into paste, copy and cut on Windows only, so elsewhere they are asked
/// for here; the clipboard's text then reaches the focused text box as a
/// paste on the next frame.
fn insert_clipboard_keys(ctx: &egui::Context) {
    if cfg!(target_os = "windows") {
        return;
    }
    let pressed = |key: Key, m: Modifiers| ctx.input_mut(|i| i.consume_key(m, key));
    if pressed(Key::Insert, Modifiers::SHIFT) {
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }
    if pressed(Key::Insert, Modifiers::COMMAND) {
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestCopy);
    }
    if pressed(Key::Delete, Modifiers::SHIFT) {
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestCut);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(beat: f64, data: [u8; 3]) -> crate::sequence::SeqEvent {
        crate::sequence::SeqEvent { beat, data }
    }

    #[test]
    fn clip_notes_pair_ons_with_offs() {
        let seq = Sequence::new(
            vec![
                note(0.0, [0x90, 60, 100]),
                note(0.5, [0x91, 60, 90]), // same key, other channel
                note(1.0, [0x80, 60, 0]),
                note(1.0, [0x90, 64, 80]),
                note(1.5, [0x90, 64, 0]), // note on at velocity 0 ends it
                note(2.0, [0x90, 67, 70]), // never ended: lasts to the clip end
            ],
            4.0,
        );
        let n = notes_of(&seq);
        let spans: Vec<_> = n.iter().map(|n| (n.start, n.end, n.key)).collect();
        assert_eq!(spans, vec![(0.0, 1.0, 60), (0.5, 4.0, 60), (1.0, 1.5, 64), (2.0, 4.0, 67)]);
    }

    #[test]
    fn zoom_keeps_the_beat_under_the_pointer() {
        let mut v = View { start: 8.0, ppb: 20.0, follow: false };
        let at = v.beat(100.0, 300.0);
        v.zoom(2.0, 100.0, 300.0);
        assert_eq!(v.ppb, 40.0);
        assert!((v.beat(100.0, 300.0) - at).abs() < 1e-9);
        v.zoom(1e6, 100.0, 300.0);
        assert_eq!(v.ppb, PPB_MAX);
    }

    #[test]
    fn meter_scale() {
        assert_eq!(meter_pos(FLOOR_DB), 0.0);
        assert_eq!(meter_pos(TOP_DB), 1.0);
        assert_eq!(meter_pos(-100.0), 0.0);
        assert!((meter_pos(0.0) - 60.0 / 66.0).abs() < 1e-6);
    }
}
