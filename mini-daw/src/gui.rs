//! The window: transport, the track list with the mixer's faders and meters,
//! and a command line that takes the same commands as the terminal.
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
use std::sync::Arc;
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

/// Opens the window and returns when it is closed.
pub fn run(parts: Parts) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(&parts.title)
            .with_app_id("mini-daw")
            .with_inner_size([980.0, 420.0])
            .with_min_inner_size([640.0, 260.0]),
        ..Default::default()
    };
    eframe::run_native(
        "mini-daw",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(App::new(parts)))
        }),
    )
    .map_err(|e| format!("cannot open the window: {e}"))
}

/// The palette. Dark, flat, one warm accent.
mod theme {
    use super::*;

    pub const BG: Color32 = Color32::from_rgb(0x16, 0x17, 0x1a);
    pub const PANEL: Color32 = Color32::from_rgb(0x1c, 0x1d, 0x21);
    pub const ROW: Color32 = Color32::from_rgb(0x1f, 0x21, 0x25);
    pub const ROW_ALT: Color32 = Color32::from_rgb(0x1b, 0x1d, 0x21);
    pub const ROW_SEL: Color32 = Color32::from_rgb(0x29, 0x2b, 0x31);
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

struct App {
    project: Option<PathBuf>,
    session: Session,
    handle: EngineHandle,
    studio: Studio,
    quit: Arc<AtomicBool>,
    stop_audio: Option<Box<dyn FnOnce()>>,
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
}

const LOG_LINES: usize = 300;

impl App {
    fn new(p: Parts) -> Self {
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
            log: VecDeque::new(),
            show_log: false,
            line: String::new(),
            focus_line: false,
            grid: 1,
            tempo,
            tempo_editing: false,
        };
        for w in std::mem::take(&mut app.session.warnings) {
            app.say(w);
        }
        app.say("Space play/stop, Home rewind, R record, Up/Down pick a track, M mute, S solo, / command line, F2 log");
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
            Some(p) => self.run(ctx, &format!("save-project {}", p.display())),
            None => {
                self.say("no project file yet: type save-project NAME.daw");
                self.line = "save-project ".into();
                self.focus_line = true;
            }
        }
    }

    /// Keys that work while the command line is not being typed in.
    fn keys(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();
        let pressed = |key: Key, m: Modifiers| ctx.input_mut(|i| i.consume_key(m, key));
        if pressed(Key::S, Modifiers::COMMAND) {
            self.save(ctx);
        }
        if pressed(Key::Q, Modifiers::COMMAND) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if pressed(Key::F2, Modifiers::NONE) {
            self.show_log = !self.show_log;
        }
        if typing {
            return;
        }
        let none = Modifiers::NONE;
        if pressed(Key::Space, none) {
            self.toggle_play();
        }
        if pressed(Key::Home, none) {
            self.send(Command::Rewind);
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
    }

    fn update_meters(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.25);
        self.last_frame = now;
        let mixer = self.handle.mixer().clone();
        let n = self.session.tracks.len();
        for (i, s) in mixer.tracks().iter().enumerate() {
            self.meters[i].update(s, dt, now);
        }
        self.meters[n].update(mixer.reverb_return(), dt, now);
        self.meters[n + 1].update(mixer.master(), dt, now);
    }

    fn transport(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let status = self.handle.status().clone();
        let playing = status.is_playing();
        let recording = self.studio.recording().is_some();
        ui.horizontal_centered(|ui| {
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
            });
        });
    }

    fn track_list(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mixer = self.handle.mixer().clone();
        let selected = mixer.selected();
        let status = self.handle.status().clone();
        let pos = status.position_beats();
        let recording = self.studio.recording();
        let width = ui.available_width();
        const ROW_H: f32 = 30.0;

        header(ui, width);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (i, t) in self.session.tracks.iter().enumerate() {
                let s = &mixer.tracks()[i];
                let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
                let fill = if i == selected {
                    theme::ROW_SEL
                } else if i % 2 == 0 {
                    theme::ROW
                } else {
                    theme::ROW_ALT
                };
                let p = ui.painter();
                p.rect_filled(rect, 0.0, fill);
                let colour = theme::track(i);
                p.rect_filled(Rect::from_min_size(rect.min, vec2(3.0, ROW_H)), 0.0, colour);
                if i == selected {
                    p.line_segment(
                        [rect.left_bottom() + vec2(3.0, -0.5), rect.right_bottom() + vec2(0.0, -0.5)],
                        Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.5)),
                    );
                }
                if resp.clicked() {
                    mixer.select(i);
                }

                let mut row = ui.new_child(
                    UiBuilder::new()
                        .max_rect(rect.shrink2(vec2(8.0, 0.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let ui = &mut row;
                cell(ui, COL_NUM, |ui| {
                    ui.label(egui::RichText::new(format!("{}", i + 1)).color(theme::DIM).monospace());
                });
                cell(ui, COL_NAME, |ui| {
                    if recording == Some(i) {
                        let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.0, theme::REC);
                    }
                    let name = egui::RichText::new(&t.spec.name);
                    ui.label(if i == selected { name.strong().color(Color32::WHITE) } else { name });
                    ui.label(egui::RichText::new(&t.instrument_name).small().color(theme::DIM));
                });
                cell(ui, COL_CLIP, |ui| {
                    clip_box(ui, &control::clip_text(&t.spec.clip, t.clip_beats), t.clip_beats, pos, colour);
                });
                cell(ui, COL_MS, |ui| {
                    if toggle(ui, "M", s.is_muted(), theme::MUTE).on_hover_text("Mute (M)").clicked() {
                        s.set_mute(!s.is_muted());
                    }
                    if toggle(ui, "S", s.is_soloed(), theme::SOLO).on_hover_text("Solo (S)").clicked() {
                        s.set_solo(!s.is_soloed());
                    }
                });
                cell(ui, COL_VOL, |ui| fader(ui, s, 92.0, "Volume, double-click for 0 dB"));
                cell(ui, COL_PAN, |ui| pan_knob(ui, s));
                meter(ui, &self.meters[i], vec2(ui.available_width().clamp(60.0, 160.0), 12.0));
            }

            // the shared reverb's return, under the tracks
            let n = self.session.tracks.len();
            let (rect, _) = ui.allocate_exact_size(vec2(width, ROW_H - 6.0), Sense::hover());
            ui.painter().rect_filled(rect, 0.0, theme::BG);
            let mut row = ui.new_child(
                UiBuilder::new()
                    .max_rect(rect.shrink2(vec2(8.0, 0.0)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let ui = &mut row;
            cell(ui, COL_NUM, |_| {});
            cell(ui, COL_NAME, |ui| {
                ui.label(egui::RichText::new("reverb return").color(theme::DIM));
            });
            cell(ui, COL_CLIP, |_| {});
            cell(ui, COL_MS, |ui| {
                let s = mixer.reverb_return();
                if toggle(ui, "M", s.is_muted(), theme::MUTE).clicked() {
                    s.set_mute(!s.is_muted());
                }
            });
            cell(ui, COL_VOL, |ui| fader(ui, mixer.reverb_return(), 92.0, "Reverb return, double-click for 0 dB"));
            cell(ui, COL_PAN, |_| {});
            meter(ui, &self.meters[n], vec2(ui.available_width().clamp(60.0, 160.0), 12.0));
        });
        let _ = ctx;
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

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.quit.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.studio.poll(&mut self.handle);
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
        self.update_meters();
        self.keys(&ctx);

        let bar = |fill| egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(8, 4));
        egui::Panel::top("transport").exact_size(38.0).frame(bar(theme::PANEL)).show(ui, |ui| self.transport(ui));
        egui::Panel::bottom("command").exact_size(26.0).frame(bar(theme::PANEL)).show(ui, |ui| self.command_line(ui));
        if self.show_log {
            egui::Panel::bottom("log")
                .resizable(true)
                .default_size(140.0)
                .frame(bar(theme::BG))
                .show(ui, |ui| self.log_panel(ui));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG))
            .show(ui, |ui| self.track_list(ui));

        // redraw often only while something moves
        let busy = self.handle.status().is_playing()
            || self.studio.recording().is_some()
            || self.meters.iter().any(Meter::active);
        ctx.request_repaint_after(Duration::from_millis(if busy { 33 } else { 500 }));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.handle.shutdown(Duration::from_secs(2)) {
            eprintln!("audio thread did not confirm shutdown in time");
        }
        if let Some(stop) = self.stop_audio.take() {
            stop();
        }
    }
}

// --- the track list's columns -------------------------------------------------

const COL_NUM: f32 = 20.0;
const COL_NAME: f32 = 170.0;
const COL_CLIP: f32 = 210.0;
const COL_MS: f32 = 48.0;
const COL_VOL: f32 = 150.0;
const COL_PAN: f32 = 76.0;

fn cell(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(vec2(width, ui.available_height()), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(width);
        ui.set_max_width(width);
        add(ui);
    });
}

fn header(ui: &mut egui::Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, theme::PANEL);
    p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, theme::LINE));
    let gap = ui.spacing().item_spacing.x;
    let mut x = rect.left() + 8.0;
    for (w, label) in [
        (COL_NUM, "#"),
        (COL_NAME, "track"),
        (COL_CLIP, "clip"),
        (COL_MS, ""),
        (COL_VOL, "volume"),
        (COL_PAN, "pan"),
        (0.0, "level"),
    ] {
        p.text(pos2(x, rect.center().y), Align2::LEFT_CENTER, label, FontId::proportional(10.5), theme::DIM);
        x += w + gap;
    }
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

/// The clip as a coloured box with a line where the loop is now.
fn clip_box(ui: &mut egui::Ui, text: &str, clip_beats: f64, pos: f64, colour: Color32) {
    let size = vec2(ui.available_width() - 6.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    if clip_beats <= 0.0 {
        p.rect_stroke(rect, 2.0, Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
        p.text(rect.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, "no clip", FontId::proportional(11.0), theme::DIM);
        return;
    }
    p.rect_filled(rect, 2.0, colour.gamma_multiply(0.18));
    p.rect_stroke(rect, 2.0, Stroke::new(1.0, colour.gamma_multiply(0.5)), StrokeKind::Inside);
    // bar lines
    let bars = (clip_beats / 4.0).ceil().max(1.0) as usize;
    if bars > 1 && bars <= 64 {
        for b in 1..bars {
            let x = rect.left() + rect.width() * (b as f32 * 4.0 / clip_beats as f32);
            p.line_segment([pos2(x, rect.top() + 3.0), pos2(x, rect.bottom() - 3.0)], Stroke::new(1.0, colour.gamma_multiply(0.25)));
        }
    }
    let galley = p.layout_no_wrap(text.to_string(), FontId::proportional(11.0), theme::TEXT);
    let clip = Rect::from_min_max(rect.min, rect.max - vec2(4.0, 0.0));
    p.with_clip_rect(clip).galley(rect.left_center() + vec2(6.0, -galley.size().y / 2.0), galley, theme::TEXT);
    let frac = (pos.rem_euclid(clip_beats) / clip_beats) as f32;
    let x = rect.left() + rect.width() * frac;
    p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.5, colour));
    resp.on_hover_text(text);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_scale() {
        assert_eq!(meter_pos(FLOOR_DB), 0.0);
        assert_eq!(meter_pos(TOP_DB), 1.0);
        assert_eq!(meter_pos(-100.0), 0.0);
        assert!((meter_pos(0.0) - 60.0 / 66.0).abs() < 1e-6);
    }
}
