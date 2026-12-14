//! The mixer page: a column per track, then the reverb return and the master,
//! each with its insert effects, reverb send, pan, mute and solo, a fader and
//! a meter. A click on an effect opens its settings beside the strips.

use super::*;
use crate::fx::{FX_SLOTS, FxKind, REVERB_PARAMS, SlotControls, presets};
use crate::synth_params::{ParamKind, ParamSpec};

/// Whose settings the editor beside the strips shows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum FxTarget {
    /// A track's insert slot (track, slot), counted from 0.
    Track(usize, usize),
    Master(usize),
    Reverb,
}

/// Which column a strip is.
#[derive(Clone, Copy, PartialEq)]
enum Column {
    Track(usize),
    Reverb,
    Master,
}

const STRIP_W: f32 = 96.0;
const SLOT_H: f32 = 17.0;
const EDITOR_W: f32 = 290.0;

impl App {
    /// The strips side by side, and the open effect's settings on the right.
    pub(super) fn mixer(&mut self, ui: &mut egui::Ui) {
        if let Some(t) = self.fx_open {
            egui::Panel::right("fx_editor")
                .exact_size(EDITOR_W)
                .resizable(false)
                .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(12, 8)))
                .show(ui, |ui| self.fx_editor(ui, t));
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG)).show(ui, |ui| {
            // the strips fill the height; below about 300 px the faders give way
            let height = ui.available_height().max(150.0);
            egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for i in 0..self.session.tracks.len() {
                        self.strip(ui, Column::Track(i), height);
                    }
                    ui.add_space(8.0);
                    self.strip(ui, Column::Reverb, height);
                    ui.add_space(8.0);
                    self.strip(ui, Column::Master, height);
                    ui.add_space(8.0);
                    self.loudness_column(ui, height);
                });
            });
        });
    }

    fn strip(&mut self, ui: &mut egui::Ui, col: Column, height: f32) {
        let mixer = self.handle.mixer().clone();
        let n = self.session.tracks.len();
        let (s, meter_i, name, sub, colour) = match col {
            Column::Track(i) => {
                let t = &self.session.tracks[i];
                (&mixer.tracks()[i], i, t.spec.name.clone(), t.instrument_name.clone(), theme::track(i))
            }
            Column::Reverb => (mixer.reverb_return(), n, "reverb".into(), "return".into(), theme::DIM),
            Column::Master => (mixer.master(), n + 1, "master".into(), String::new(), theme::ACCENT),
        };
        let selected = matches!(col, Column::Track(i) if i == mixer.selected());
        let (rect, resp) = ui.allocate_exact_size(vec2(STRIP_W, height), Sense::click());
        if let (Column::Track(i), true) = (col, resp.clicked()) {
            mixer.select(i);
        }
        let p = ui.painter();
        // the selected track shows by its name, not a lighter column, so the
        // sliders' rails keep their contrast
        p.rect_filled(rect, 0.0, theme::ROW);
        p.line_segment([rect.right_top(), rect.right_bottom()], Stroke::new(1.0, theme::LINE));

        let inner = rect.shrink2(vec2(6.0, 6.0));
        let mut y = inner.top();
        let row = |y: &mut f32, h: f32| {
            let r = Rect::from_min_size(pos2(inner.left(), *y), vec2(inner.width(), h));
            *y += h + 3.0;
            r
        };

        // insert effects, or the reverb's own settings on its return
        match col {
            Column::Reverb => {
                let r = row(&mut y, SLOT_H);
                let open = self.fx_open == Some(FxTarget::Reverb);
                let mut c = ui.new_child(UiBuilder::new().max_rect(r));
                if slot_button(&mut c, "reverb", open, false, None).on_hover_text("The shared reverb's settings").clicked() {
                    self.fx_open = if open { None } else { Some(FxTarget::Reverb) };
                }
                for _ in 1..FX_SLOTS {
                    row(&mut y, SLOT_H);
                }
            }
            _ => {
                for k in 0..FX_SLOTS {
                    let r = row(&mut y, SLOT_H);
                    let target = match col {
                        Column::Track(i) => FxTarget::Track(i, k),
                        _ => FxTarget::Master(k),
                    };
                    let mut c = ui.new_child(UiBuilder::new().max_rect(r));
                    self.slot(&mut c, s.fx().slot(k).unwrap(), target);
                }
            }
        }
        y += 4.0;

        // reverb send, tracks only
        let r = row(&mut y, 18.0);
        if let Column::Track(_) = col {
            let mut c = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::left_to_right(Align::Center)));
            small_label(&mut c, "rev");
            send_slider(&mut c, s);
        }
        // pan
        let r = row(&mut y, 18.0);
        if col != Column::Master || s.pan() != 0.0 {
            let mut c = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::left_to_right(Align::Center)));
            c.spacing_mut().item_spacing.x = 4.0;
            small_label(&mut c, "pan");
            pan_knob_w(&mut c, s, 34.0);
        }
        // mute, solo and the level in dB
        let r = row(&mut y, 18.0);
        let mut c = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::left_to_right(Align::Center)));
        c.spacing_mut().item_spacing.x = 3.0;
        if toggle(&mut c, "M", s.is_muted(), theme::MUTE).on_hover_text("Mute").clicked() {
            s.set_mute(!s.is_muted());
        }
        if let Column::Track(_) = col
            && toggle(&mut c, "S", s.is_soloed(), theme::SOLO).on_hover_text("Solo").clicked()
        {
            s.set_solo(!s.is_soloed());
        }
        c.with_layout(Layout::right_to_left(Align::Center), |c| {
            c.label(egui::RichText::new(db_text(s.volume_db())).monospace().small().color(theme::DIM));
        });

        // fader and meter fill what is left above the name
        let name_h = 30.0;
        let fader_area = Rect::from_min_max(pos2(inner.left(), y + 2.0), pos2(inner.right(), inner.bottom() - name_h));
        if fader_area.height() > 30.0 {
            let fader_rect = Rect::from_min_size(fader_area.min + vec2(10.0, 0.0), vec2(22.0, fader_area.height()));
            let mut c = ui.new_child(UiBuilder::new().max_rect(fader_rect));
            vertical_fader(&mut c, s, fader_rect.height());
            let meter_rect = Rect::from_min_size(pos2(fader_area.left() + 44.0, fader_area.top() + 6.0), vec2(14.0, fader_area.height() - 12.0));
            vertical_meter(ui, meter_rect, &self.meters[meter_i]);
        }

        // the name, under a band of the track's colour
        let name_rect = Rect::from_min_max(pos2(rect.left(), inner.bottom() - name_h + 4.0), rect.max);
        let p = ui.painter();
        let band = if selected { 5.0 } else { 3.0 };
        p.rect_filled(Rect::from_min_size(name_rect.min, vec2(rect.width() - 1.0, band)), 0.0, colour);
        if selected {
            p.rect_filled(Rect::from_min_max(name_rect.min + vec2(0.0, band), name_rect.max - vec2(1.0, 0.0)), 0.0, colour.gamma_multiply(0.12));
        }
        let text = if selected { Color32::WHITE } else { theme::TEXT };
        p.with_clip_rect(name_rect).text(pos2(name_rect.left() + 6.0, name_rect.top() + 12.0), Align2::LEFT_CENTER, &name, FontId::proportional(12.5), text);
        if !sub.is_empty() {
            p.with_clip_rect(name_rect).text(pos2(name_rect.left() + 6.0, name_rect.top() + 25.0), Align2::LEFT_CENTER, &sub, FontId::proportional(10.0), theme::DIM);
        }
    }

    /// One insert slot: a click on an empty one picks an effect, on a full one
    /// opens its settings; a right click bypasses or removes it.
    fn slot(&mut self, ui: &mut egui::Ui, slot: &SlotControls, target: FxTarget) {
        let open = self.fx_open == Some(target);
        match slot.kind() {
            None => {
                let r = slot_button(ui, "", false, false, None).on_hover_text("Add an effect");
                egui::Popup::menu(&r).show(|ui| {
                    for &k in FxKind::ALL {
                        if ui.button(k.name()).clicked() {
                            slot.set_kind(Some(k));
                            self.fx_open = Some(target);
                        }
                    }
                });
            }
            Some(k) => {
                let gr = (k == FxKind::Compressor).then(|| slot.take_reduction());
                let r = slot_button(ui, k.name(), open, slot.is_bypassed(), gr)
                    .on_hover_text("Click for its settings; right click to bypass or remove");
                if r.clicked() {
                    self.fx_open = if open { None } else { Some(target) };
                }
                r.context_menu(|ui| {
                    if ui.button(if slot.is_bypassed() { "Turn on" } else { "Bypass" }).clicked() {
                        slot.set_bypass(!slot.is_bypassed());
                    }
                    if ui.button("Remove").clicked() {
                        slot.set_kind(None);
                        if open {
                            self.fx_open = None;
                        }
                    }
                });
            }
        }
    }

    /// The settings of the effect that is open.
    fn fx_editor(&mut self, ui: &mut egui::Ui, target: FxTarget) {
        let mixer = self.handle.mixer().clone();
        let (owner, slot) = match target {
            FxTarget::Track(i, k) => match (self.session.tracks.get(i), mixer.tracks().get(i)) {
                (Some(t), Some(s)) => (t.spec.name.clone(), Some((k, s.fx().slot(k).unwrap()))),
                _ => return self.fx_open = None,
            },
            FxTarget::Master(k) => ("master".to_string(), Some((k, mixer.master().fx().slot(k).unwrap()))),
            FxTarget::Reverb => ("shared".to_string(), None),
        };
        let close = ui
            .horizontal(|ui| {
                let title = match slot {
                    Some((k, s)) => format!("{owner} · {} {}", k + 1, s.kind().map_or("empty", FxKind::name)),
                    None => format!("{owner} · Reverb"),
                };
                ui.label(egui::RichText::new(title).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.small_button("close").on_hover_text("Close (or click the effect again)").clicked())
                    .inner
            })
            .inner;
        if close {
            self.fx_open = None;
            return;
        }
        ui.add_space(6.0);
        match slot {
            None => {
                let rev = mixer.reverb();
                for (i, spec) in REVERB_PARAMS.iter().enumerate() {
                    if let Some(v) = param_row(ui, spec, rev.get(i)) {
                        rev.set(i, v);
                    }
                }
            }
            Some((_, s)) => {
                let Some(kind) = s.kind() else {
                    self.fx_open = None;
                    return;
                };
                self.fx_presets_row(ui, s, kind);
                ui.add_space(6.0);
                for (i, spec) in kind.params().iter().enumerate() {
                    if let Some(v) = param_row(ui, spec, s.get(i)) {
                        s.set(i, v);
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let label = if s.is_bypassed() { "Turn on" } else { "Bypass" };
                    if ui.button(label).clicked() {
                        s.set_bypass(!s.is_bypassed());
                    }
                    if ui.button("Remove").clicked() {
                        s.set_kind(None);
                        self.fx_open = None;
                    }
                });
            }
        }
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Double-click a value for its default.").small().color(theme::DIM));
    }
}

impl App {
    /// Loading an effect preset (built-in or saved) into the open slot, and
    /// saving the slot's effect under a name.
    fn fx_presets_row(&mut self, ui: &mut egui::Ui, slot: &SlotControls, kind: FxKind) {
        let dir = presets::fx_presets_dir();
        let mut load = None;
        let mut save = None;
        ui.horizontal(|ui| {
            // fit the panel: the menu, the name box and the button share its width
            let gap = ui.spacing().item_spacing.x;
            let room = ui.available_width() - 44.0 - 2.0 * gap;
            egui::ComboBox::from_id_salt("fx preset")
                .width(room * 0.5 - 24.0)
                .selected_text("preset…")
                .show_ui(ui, |ui| {
                    let mut builtin = true;
                    for (name, _, is_builtin) in presets::list(Some(kind), &dir) {
                        if builtin && !is_builtin {
                            ui.separator();
                            builtin = false;
                        }
                        if ui.selectable_label(false, &name).clicked() {
                            load = Some(name);
                        }
                    }
                })
                .response
                .on_hover_text("Built-in starting points for this effect, then the ones you saved");
            let edit = ui.add(egui::TextEdit::singleline(&mut self.fx_preset_name).desired_width(room * 0.5).hint_text("save as…"));
            let name = self.fx_preset_name.trim().to_string();
            let ok = !name.is_empty();
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let hint = if ok { "Save this effect and its settings under that name" } else { "Type a name first" };
            if ui.add_enabled(ok, egui::Button::new("save")).on_hover_text(hint).on_disabled_hover_text(hint).clicked() || (ok && enter) {
                save = Some(name);
            }
        });
        if let Some(name) = load {
            match presets::load(slot, &name, &dir) {
                Ok(w) if w.is_empty() => self.say(format!("effect preset {name}")),
                Ok(w) => self.say(format!("effect preset {name}: {}", w.join("; "))),
                Err(e) => self.say(e),
            }
        }
        if let Some(name) = save {
            match presets::save(slot, &dir, &name) {
                Ok(file) => {
                    self.say(format!("saved the {} as {name} ({})", kind.name(), file.display()));
                    self.fx_preset_name.clear();
                }
                Err(e) => self.say(e),
            }
        }
    }
}

/// A parameter as a labelled control; returns a new value when it changed.
fn param_row(ui: &mut egui::Ui, spec: &ParamSpec, value: f32) -> Option<f32> {
    let mut out = None;
    ui.horizontal(|ui| {
        let (r, label) = ui.allocate_exact_size(vec2(96.0, 18.0), Sense::hover());
        ui.painter().with_clip_rect(r).text(r.left_center(), Align2::LEFT_CENTER, spec.name, FontId::proportional(11.0), theme::DIM);
        label.on_hover_text(format!("{} ({})", spec.name, spec.id));
        match spec.kind {
            ParamKind::Bool => {
                let on = value >= 0.5;
                if toggle_text(ui, if on { "on" } else { "off" }, on).clicked() {
                    out = Some(if on { 0.0 } else { 1.0 });
                }
            }
            ParamKind::Choice(names) => {
                let mut i = value as usize;
                egui::ComboBox::from_id_salt(spec.id)
                    .width(110.0)
                    .selected_text(names.get(i).copied().unwrap_or("?"))
                    .show_ui(ui, |ui| {
                        for (k, n) in names.iter().enumerate() {
                            ui.selectable_value(&mut i, k, *n);
                        }
                    });
                if i != value as usize {
                    out = Some(i as f32);
                }
            }
            ParamKind::Float | ParamKind::Int => {
                let mut n = normalized(spec, value);
                ui.spacing_mut().slider_width = 100.0;
                let r = ui.add(egui::Slider::new(&mut n, 0.0..=1.0).show_value(false));
                if r.double_clicked() {
                    out = Some(spec.default);
                } else if r.changed() {
                    out = Some(spec.from_normalized(n));
                }
                let shown = out.unwrap_or(value);
                ui.label(egui::RichText::new(format!("{}{}", short_value(spec, shown), spec.unit)).monospace().small());
            }
        }
    });
    out
}

/// The inverse of `ParamSpec::from_normalized`.
pub(super) fn normalized(spec: &ParamSpec, v: f32) -> f32 {
    let n = ((v - spec.min) / (spec.max - spec.min)).clamp(0.0, 1.0);
    if spec.skew == 1.0 { n } else { n.powf(spec.skew) }
}

/// A value rounded for the eye: three significant figures or so.
pub(super) fn short_value(spec: &ParamSpec, v: f32) -> String {
    match spec.kind {
        ParamKind::Float => {
            let a = v.abs();
            if a >= 100.0 {
                format!("{v:.0}")
            } else if a >= 10.0 {
                format!("{v:.1}")
            } else {
                format!("{v:.2}")
            }
        }
        _ => spec.format(v),
    }
}

/// Loudness for streaming, the usual target.
const STREAMING_LUFS: f64 = -14.0;
const LOUDNESS_W: f32 = 150.0;

impl App {
    /// The master's loudness (EBU R128), the limiter's work and ceiling.
    fn loudness_column(&mut self, ui: &mut egui::Ui, height: f32) {
        let mixer = self.handle.mixer().clone();
        let bus = mixer.master_bus();
        let r = bus.loudness().reading();
        let (rect, _) = ui.allocate_exact_size(vec2(LOUDNESS_W, height), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, theme::ROW);
        let mut c = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(10.0, 8.0))).layout(Layout::top_down(Align::LEFT)));
        c.spacing_mut().item_spacing.y = 2.0;
        c.label(egui::RichText::new("loudness").color(theme::ACCENT));
        c.add_space(4.0);

        let value = |x: Option<f64>| x.map_or("-".to_string(), |x| format!("{x:.1}"));
        // the big number: short-term, coloured by how far it is from -14
        let colour = match r.short_term {
            Some(x) if x > STREAMING_LUFS + 1.0 => theme::REC,
            Some(x) if x >= STREAMING_LUFS - 1.0 => theme::PLAY,
            _ => theme::TEXT,
        };
        c.label(egui::RichText::new(value(r.short_term)).size(26.0).monospace().color(colour))
            .on_hover_text("Short-term loudness: the last 3 seconds, in LUFS. Streaming services play songs at about -14.");
        small_caption(&mut c, "short-term LUFS");
        c.add_space(6.0);

        let line = |c: &mut egui::Ui, name: &str, v: String, unit: &str, tip: &str| {
            c.horizontal(|c| {
                c.label(egui::RichText::new(name).size(11.0).color(theme::DIM));
                c.with_layout(Layout::right_to_left(Align::Center), |c| {
                    c.label(egui::RichText::new(format!("{v} {unit}")).size(12.0).monospace().color(theme::TEXT));
                });
            })
            .response
            .on_hover_text(tip);
        };
        line(&mut c, "integrated", value(r.integrated), "LUFS", "The whole song so far, with quiet parts gated out: the number streaming services go by.");
        line(&mut c, "momentary", value(r.momentary), "LUFS", "The last 400 ms.");
        line(&mut c, "range", value(r.range), "LU", "Loudness range (LRA): how far the loudness moves between quiet and loud parts.");
        let tp_over = r.true_peak_db.is_some_and(|x| x > bus.ceiling_db() as f64 + 0.05);
        c.horizontal(|c| {
            c.label(egui::RichText::new("true peak").size(11.0).color(theme::DIM));
            c.with_layout(Layout::right_to_left(Align::Center), |c| {
                c.label(
                    egui::RichText::new(format!("{} dBTP", value(r.true_peak_db)))
                        .size(12.0)
                        .monospace()
                        .color(if tp_over { theme::REC } else { theme::TEXT }),
                );
            });
        })
        .response
        .on_hover_text("The highest level between samples since the reset, as a DAC or MP3 decoder rebuilds the wave.");
        c.add_space(4.0);
        if c.button("reset").on_hover_text("Measure from now (integrated, range, true peak)").clicked() {
            bus.loudness().request_reset();
        }

        c.add_space(12.0);
        c.label(egui::RichText::new("limiter").color(theme::ACCENT));
        // gain reduction as a bar growing down from the top, 0 to 12 dB
        let (bar, _) = c.allocate_exact_size(vec2(LOUDNESS_W - 20.0, 8.0), Sense::hover());
        c.painter().rect_filled(bar, 1.0, theme::BG);
        let depth = (-self.limiting / 12.0).clamp(0.0, 1.0);
        if depth > 0.0 {
            let w = bar.width() * depth;
            c.painter().rect_filled(Rect::from_min_size(bar.min, vec2(w, bar.height())), 1.0, theme::SOLO);
        }
        small_caption(&mut c, &format!("reducing {:.1} dB", -self.limiting));
        c.add_space(4.0);
        c.horizontal(|c| {
            c.label(egui::RichText::new("ceiling").size(11.0).color(theme::DIM));
            let mut db = bus.ceiling_db();
            let resp = c.add(
                egui::DragValue::new(&mut db)
                    .range(crate::dsp::limiter::MIN_CEILING_DB..=crate::dsp::limiter::MAX_CEILING_DB)
                    .speed(0.05)
                    .fixed_decimals(1)
                    .suffix(" dBTP"),
            );
            if resp.changed() {
                bus.set_ceiling_db(db);
            }
            resp.on_hover_text("No peak, between samples too, passes this. -1 dBTP is what streaming services ask for.");
        });
    }
}

fn small_caption(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(10.0).color(theme::DIM));
}

fn small_label(ui: &mut egui::Ui, text: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(22.0, 14.0), Sense::hover());
    ui.painter().text(r.left_center(), Align2::LEFT_CENTER, text, FontId::proportional(10.0), theme::DIM);
}

/// An insert slot's face: the effect's name, dim when bypassed, with the
/// compressor's gain reduction as a thin bar.
fn slot_button(ui: &mut egui::Ui, name: &str, open: bool, bypassed: bool, reduction: Option<f32>) -> egui::Response {
    let rect = ui.max_rect();
    let resp = ui.allocate_rect(rect, Sense::click());
    let p = ui.painter();
    let empty = name.is_empty();
    let bg = if open {
        theme::ACCENT.gamma_multiply(0.25)
    } else if resp.hovered() {
        Color32::from_rgb(0x34, 0x37, 0x3f)
    } else if empty {
        theme::BG
    } else {
        Color32::from_rgb(0x2a, 0x2c, 0x33)
    };
    p.rect_filled(rect, 2.0, bg);
    if empty {
        if resp.hovered() {
            p.text(rect.center(), Align2::CENTER_CENTER, "+", FontId::proportional(11.0), theme::DIM);
        }
        return resp;
    }
    let colour = if bypassed { theme::DIM } else if open { theme::ACCENT } else { theme::TEXT };
    let dot = pos2(rect.left() + 6.0, rect.center().y);
    p.circle_filled(dot, 2.5, if bypassed { theme::LINE } else { theme::PLAY });
    p.with_clip_rect(rect).text(pos2(rect.left() + 12.0, rect.center().y), Align2::LEFT_CENTER, name, FontId::proportional(10.5), colour);
    if let Some(db) = reduction.filter(|db| *db > 0.1) {
        let w = (db / 20.0).min(1.0) * (rect.width() - 4.0);
        p.rect_filled(Rect::from_min_size(pos2(rect.right() - 2.0 - w, rect.bottom() - 2.0), vec2(w, 1.5)), 0.0, theme::SOLO);
    }
    resp
}

/// The post-fader send to the shared reverb, from off to +6 dB.
fn send_slider(ui: &mut egui::Ui, s: &Strip) {
    let mut db = s.send_db().max(FLOOR_DB);
    ui.spacing_mut().slider_width = 56.0;
    let r = ui.add(egui::Slider::new(&mut db, FLOOR_DB..=MAX_VOLUME_DB).show_value(false));
    if r.double_clicked() {
        s.set_send_db(crate::mixer::MIN_VOLUME_DB);
    } else if r.changed() {
        s.set_send_db(if db <= FLOOR_DB { crate::mixer::MIN_VOLUME_DB } else { db });
    }
    r.on_hover_text(format!("Reverb send {}, double-click for off", db_text(s.send_db())));
}

fn pan_knob_w(ui: &mut egui::Ui, s: &Strip, width: f32) {
    let mut pan = s.pan();
    ui.spacing_mut().slider_width = width;
    let r = ui.add(egui::Slider::new(&mut pan, -1.0..=1.0).show_value(false).trailing_fill(false));
    if r.double_clicked() {
        s.set_pan(0.0);
    } else if r.changed() {
        s.set_pan(pan);
    }
    r.on_hover_text("Pan, double-click for centre");
    ui.label(egui::RichText::new(pan_text(s.pan())).monospace().small().color(theme::DIM));
}

/// A tall volume fader, -60 to +6 dB, double-click for 0 dB.
fn vertical_fader(ui: &mut egui::Ui, s: &Strip, height: f32) {
    let mut db = s.volume_db().max(FLOOR_DB);
    ui.spacing_mut().slider_width = height;
    let r = ui.add(egui::Slider::new(&mut db, FLOOR_DB..=MAX_VOLUME_DB).vertical().show_value(false));
    if r.double_clicked() {
        s.set_volume_db(0.0);
    } else if r.changed() {
        s.set_volume_db(if db <= FLOOR_DB { crate::mixer::MIN_VOLUME_DB } else { db });
    }
    r.on_hover_text("Volume, double-click for 0 dB");
}

/// A stereo meter standing up, with marks at 0, -12 and -24 dB.
fn vertical_meter(ui: &egui::Ui, rect: Rect, m: &Meter) {
    let p = ui.painter();
    p.rect_filled(rect, 1.0, theme::BG);
    let w = (rect.width() - 1.0) / 2.0;
    let y_of = |db: f32| rect.bottom() - rect.height() * meter_pos(db);
    for (ch, db) in m.db.iter().enumerate() {
        let x = rect.left() + ch as f32 * (w + 1.0);
        let colour = if *db > 0.0 {
            theme::REC
        } else if *db > -6.0 {
            theme::SOLO
        } else {
            theme::PLAY
        };
        p.rect_filled(Rect::from_min_max(pos2(x, y_of(*db)), pos2(x + w, rect.bottom())), 0.0, colour.gamma_multiply(0.85));
    }
    for mark in [0.0, -12.0, -24.0, -48.0] {
        let y = y_of(mark);
        p.line_segment([pos2(rect.right() + 2.0, y), pos2(rect.right() + 5.0, y)], Stroke::new(1.0, theme::LINE));
        p.text(pos2(rect.right() + 7.0, y), Align2::LEFT_CENTER, format!("{}", -mark as i32), FontId::proportional(8.5), theme::DIM);
    }
    if m.hold > FLOOR_DB {
        let y = y_of(m.hold);
        let c = if m.hold > 0.0 { theme::REC } else { theme::TEXT };
        p.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], Stroke::new(1.0, c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::COMP_PARAMS;

    #[test]
    fn normalized_inverts_the_knob_mapping() {
        for spec in COMP_PARAMS.iter().chain(REVERB_PARAMS) {
            for v in [spec.min, spec.default, spec.max] {
                let back = spec.from_normalized(normalized(spec, v));
                assert!((back - v).abs() <= (spec.max - spec.min) * 1e-4, "{} {v} -> {back}", spec.id);
            }
        }
    }
}
