//! The synth page: the selected track's built-in RuneDSP synth as rows of
//! knobs, grouped the way the sound flows, with its presets.
//!
//! Knobs write the synth's parameter atomics, as `set` does in the terminal;
//! a MIDI controller turning the same parameter moves the knob too.

use super::mixer_page::{normalized, short_value};
use super::*;
use crate::project;
use crate::synth_params::{AbBank, AbSlot, BUILTIN_PRESETS, PARAMS, ParamKind, ParamSpec, SynthParams, index_of};

/// The knobs, in sections. Every parameter of the synth is in exactly one.
const SECTIONS: &[(&str, &[&str])] = &[
    ("oscillator", &["morph", "sub_level", "sub_octave", "sub_waveform", "noise"]),
    ("voice", &["voice_mode", "glide", "unison", "unison_detune", "unison_spread"]),
    ("kick", &["kick_punch_hz", "kick_punch_ms", "kick_body_hz", "kick_body_ms", "kick_click"]),
    ("filter", &["filter_type", "cutoff", "resonance", "filter_drive", "ladder_resonance", "ladder_drive"]),
    ("drive", &["shaper_drive", "shaper_asym", "master_saturation"]),
    (
        "envelope",
        &[
            "env_attack",
            "env_hold",
            "env_decay",
            "env_sustain",
            "env_release",
            "env_amount",
            "env_attack_shape",
            "env_velocity_to_attack",
            "env_loop",
        ],
    ),
    ("lfo", &["lfo_rate", "lfo_sync", "lfo_shape", "lfo_fade", "lfo_to_cutoff", "lfo_to_pitch", "lfo_to_morph"]),
    ("chorus", &["chorus_enabled", "chorus_rate", "chorus_depth", "chorus_feedback", "chorus_mix", "chorus_filter"]),
    ("reverb", &["reverb_mix", "reverb_feedback", "reverb_damp"]),
    ("output", &["gain"]),
];

/// Short labels for the knobs; the full name shows on hover.
fn label(id: &str) -> &str {
    match id {
        "morph" => "morph",
        "sub_level" => "sub",
        "sub_octave" => "sub oct",
        "sub_waveform" => "sub wave",
        "kick_punch_hz" => "punch hz",
        "kick_punch_ms" => "punch ms",
        "kick_body_hz" => "body hz",
        "kick_body_ms" => "body ms",
        "kick_click" => "click",
        "filter_type" => "type",
        "cutoff" => "cutoff",
        "resonance" => "reso",
        "filter_drive" => "drive",
        "ladder_resonance" => "ladder res",
        "ladder_drive" => "ladder drv",
        "shaper_drive" => "shaper",
        "shaper_asym" => "asym",
        "master_saturation" => "dirt",
        "env_attack" => "attack",
        "env_hold" => "hold",
        "env_decay" => "decay",
        "env_sustain" => "sustain",
        "env_release" => "release",
        "env_amount" => "to cutoff",
        "env_attack_shape" => "curve",
        "env_velocity_to_attack" => "vel>att",
        "env_loop" => "loop",
        "noise" => "noise",
        "voice_mode" => "mode",
        "glide" => "glide",
        "unison" => "unison",
        "unison_detune" => "detune",
        "unison_spread" => "width",
        "lfo_rate" => "rate",
        "lfo_sync" => "sync",
        "lfo_shape" => "shape",
        "lfo_fade" => "fade in",
        "lfo_to_cutoff" => "> cutoff",
        "lfo_to_pitch" => "> pitch",
        "lfo_to_morph" => "> morph",
        "chorus_enabled" => "on",
        "chorus_rate" => "rate",
        "chorus_depth" => "depth",
        "chorus_feedback" => "feedback",
        "chorus_mix" => "mix",
        "chorus_filter" => "tone",
        "reverb_mix" => "mix",
        "reverb_feedback" => "tail",
        "reverb_damp" => "dark",
        "gain" => "gain",
        other => other,
    }
}

const KNOB: f32 = 30.0;
const CELL_W: f32 = 58.0;

impl App {
    pub(super) fn synth(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mixer = self.handle.mixer().clone();
        let selected = mixer.selected().min(self.session.tracks.len().saturating_sub(1));

        // the tracks, to pick whose synth to show
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (i, t) in self.session.tracks.iter().enumerate() {
                let text = format!("{} {}", i + 1, t.spec.name);
                let r = toggle_text(ui, &text, i == selected).on_hover_text(&t.instrument_name);
                if r.clicked() {
                    mixer.select(i);
                }
            }
        });
        ui.add_space(6.0);

        let Some(track) = self.session.tracks.get(selected) else {
            return;
        };
        let Some(params) = track.params.clone() else {
            let why = if track.clap.is_some() {
                format!(
                    "{} plays the plugin {}. Its own window isn't supported yet.",
                    track.spec.name, track.instrument_name
                )
            } else {
                format!("{} plays {}, which has nothing to set.", track.spec.name, track.instrument_name)
            };
            ui.label(egui::RichText::new(why).color(theme::DIM));
            return;
        };

        let track_name = track.spec.name.clone();
        // presets: the built-in ones, the ones saved here, or a file
        let mut load = None;
        let mut save = None;
        let mut ab_pick = None;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("preset").color(theme::DIM));
            let current = self.presets.get(selected).cloned().flatten().unwrap_or_else(|| "—".into());
            egui::ComboBox::from_id_salt(("preset", selected))
                .width(140.0)
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (name, _) in BUILTIN_PRESETS {
                        if ui.selectable_label(false, *name).clicked() {
                            load = Some(name.to_string());
                        }
                    }
                    let saved = project::saved_presets(&project::presets_dir());
                    if !saved.is_empty() {
                        ui.separator();
                    }
                    for name in saved {
                        if ui.selectable_label(false, &name).clicked() {
                            load = Some(name);
                        }
                    }
                })
                .response
                .on_hover_text("Built-in sounds, then the ones you saved; loading one replaces every knob");
            ui.add_space(12.0);
            ui.label(egui::RichText::new("save as").color(theme::DIM));
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.preset_file).desired_width(160.0).hint_text("type a name"),
            );
            let name = self.preset_file.trim().to_string();
            let ok = !name.is_empty();
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let hint = if ok { "Save this sound under that name" } else { "Type a name for the sound first" };
            if ui.add_enabled(ok, egui::Button::new("save")).on_hover_text(hint).on_disabled_hover_text(hint).clicked()
                || (ok && enter)
            {
                save = Some(name);
            }
            ui.add_space(12.0);
            if ui.button("reset").on_hover_text("Every knob back to its default (the init sound)").clicked() {
                load = Some("init".into());
            }
            ui.add_space(12.0);
            let active = self.ab.get(selected).and_then(Option::as_ref).map_or(AbSlot::A, |b| b.active_slot());
            for (slot, label) in [(AbSlot::A, "A"), (AbSlot::B, "B")] {
                let hint = "Two versions of this sound to compare; each keeps what you change in it";
                if toggle_text(ui, label, active == slot).on_hover_text(hint).clicked() {
                    ab_pick = Some(slot);
                }
            }
        });
        if let Some(slot) = ab_pick {
            while self.ab.len() <= selected {
                self.ab.push(None);
            }
            self.ab[selected].get_or_insert_with(|| AbBank::new(&params)).select(slot, &params);
        }
        if let Some(name) = load {
            self.run(&ctx, &format!("preset {name}"));
            if let Some(p) = self.presets.get_mut(selected) {
                *p = Some(name);
            }
        }
        if let Some(name) = save {
            match project::save_preset(&params, &project::presets_dir(), &name) {
                Ok(file) => {
                    let shown = file.file_stem().map_or(name.clone(), |s| s.to_string_lossy().into_owned());
                    self.say(format!("saved {}'s sound as {shown} ({})", track_name, file.display()));
                    if let Some(p) = self.presets.get_mut(selected) {
                        *p = Some(shown);
                    }
                    self.preset_file.clear();
                }
                Err(e) => self.say(e),
            }
        }
        ui.add_space(8.0);

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for row in rows(ui.available_width()) {
                ui.horizontal(|ui| {
                    for (title, ids) in row {
                        section(ui, title, ids, &params);
                    }
                });
            }
        });
    }
}

/// A section's width on screen: its knobs and the frame's margins.
fn section_width(ids: &[&str]) -> f32 {
    ids.len() as f32 * CELL_W + 16.0
}

/// The sections in rows that fit `width` (a section wider than that gets a
/// row of its own).
fn rows(width: f32) -> Vec<Vec<(&'static str, &'static [&'static str])>> {
    let mut rows: Vec<Vec<_>> = vec![Vec::new()];
    let mut used = 0.0;
    for &(title, ids) in SECTIONS {
        let w = section_width(ids) + 8.0;
        if used + w > width && !rows.last().unwrap().is_empty() {
            rows.push(Vec::new());
            used = 0.0;
        }
        rows.last_mut().unwrap().push((title, ids));
        used += w;
    }
    rows
}

fn section(ui: &mut egui::Ui, title: &str, ids: &[&str], params: &SynthParams) {
    egui::Frame::new()
        .fill(theme::PANEL)
        .corner_radius(CornerRadius::same(3))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(egui::RichText::new(title).small().color(theme::ACCENT));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for id in ids {
                        let Some(i) = index_of(id) else { continue };
                        if let Some(v) = knob(ui, &PARAMS[i], label(id), params.get(i)) {
                            params.set(i, v);
                        }
                    }
                });
            });
        });
}

/// A knob with its label above and its value below; drag up or right to
/// turn it (Shift for fine), double-click for the default. A switch is an
/// on/off pill in the same place. Returns a new value when it changed.
fn knob(ui: &mut egui::Ui, spec: &ParamSpec, label: &str, value: f32) -> Option<f32> {
    let (cell, _) = ui.allocate_exact_size(vec2(CELL_W, KNOB + 30.0), Sense::hover());
    let p = ui.painter().clone();
    p.text(pos2(cell.center().x, cell.top() + 6.0), Align2::CENTER_CENTER, label, FontId::proportional(10.0), theme::DIM);
    let face = Rect::from_center_size(pos2(cell.center().x, cell.top() + 14.0 + KNOB / 2.0), vec2(KNOB, KNOB));
    let tip = format!("{} ({}): {}{}", spec.name, spec.id, spec.format(value), spec.unit);

    if spec.kind == ParamKind::Bool {
        let on = value >= 0.5;
        let pill = Rect::from_center_size(face.center(), vec2(34.0, 16.0));
        let r = ui.interact(pill, ui.scope_id().with(spec.id), Sense::click()).on_hover_text(tip);
        let (bg, fg) = if on { (theme::ACCENT.gamma_multiply(0.3), theme::ACCENT) } else { (Color32::from_rgb(0x2a, 0x2c, 0x33), theme::DIM) };
        p.rect_filled(pill, 8.0, bg);
        p.text(pill.center(), Align2::CENTER_CENTER, if on { "on" } else { "off" }, FontId::proportional(10.0), fg);
        return r.clicked().then_some(if on { 0.0 } else { 1.0 });
    }

    let r = ui.interact(face, ui.scope_id().with(spec.id), Sense::click_and_drag()).on_hover_text(tip);
    let mut out = None;
    if r.double_clicked() {
        out = Some(spec.default);
    } else if r.dragged() {
        let d = r.drag_delta();
        let fine = ui.input(|i| i.modifiers.shift);
        let step = (d.x - d.y) / if fine { 800.0 } else { 160.0 };
        if step != 0.0 {
            out = Some(spec.from_normalized(normalized(spec, value) + step));
        }
    }
    if r.hovered() || r.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }

    let v = out.unwrap_or(value);
    let n = normalized(spec, v);
    let c = face.center();
    let radius = KNOB / 2.0 - 2.0;
    // a 270 degree arc, from lower left to lower right
    let (a0, a1) = (0.75 * std::f32::consts::PI, 2.25 * std::f32::consts::PI);
    let arc = |from: f32, to: f32| -> Vec<egui::Pos2> {
        let steps = 24;
        (0..=steps).map(|k| {
            let a = from + (to - from) * k as f32 / steps as f32;
            c + radius * vec2(a.cos(), a.sin())
        }).collect()
    };
    p.circle_filled(c, radius - 3.0, if r.hovered() || r.dragged() { Color32::from_rgb(0x34, 0x37, 0x3f) } else { Color32::from_rgb(0x2a, 0x2c, 0x33) });
    p.add(egui::Shape::line(arc(a0, a1), Stroke::new(2.5, theme::LINE)));
    // fill from the bottom, or from the middle for a range around zero
    let zero = if spec.min < 0.0 && spec.max > 0.0 { normalized(spec, 0.0) } else { 0.0 };
    let (from, to) = if n >= zero { (zero, n) } else { (n, zero) };
    if to - from > 0.001 {
        p.add(egui::Shape::line(arc(a0 + (a1 - a0) * from, a0 + (a1 - a0) * to), Stroke::new(2.5, theme::ACCENT)));
    }
    let a = a0 + (a1 - a0) * n;
    p.line_segment([c + (radius - 9.0) * vec2(a.cos(), a.sin()), c + (radius - 3.0) * vec2(a.cos(), a.sin())], Stroke::new(2.0, theme::TEXT));

    // a choice by its first word ("Ladder (Moog)" reads "Ladder")
    let (text, font) = match spec.kind {
        ParamKind::Choice(_) => {
            let t = spec.format(v);
            (t.split(" (").next().unwrap_or(&t).to_string(), FontId::proportional(10.0))
        }
        ParamKind::Int => (spec.format(v), FontId::monospace(9.5)),
        _ => (format!("{}{}", short_value(spec, v), spec.unit.trim_start()), FontId::monospace(9.5)),
    };
    let value_rect = Rect::from_min_max(pos2(cell.left(), face.bottom() + 1.0), cell.max);
    p.with_clip_rect(value_rect).text(
        pos2(cell.center().x, value_rect.top() + 7.0),
        Align2::CENTER_CENTER,
        text,
        font,
        if out.is_some() || r.dragged() { theme::TEXT } else { theme::DIM },
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_synth_parameter_has_one_knob() {
        let ids: Vec<&str> = SECTIONS.iter().flat_map(|(_, ids)| ids.iter().copied()).collect();
        for p in PARAMS {
            assert_eq!(ids.iter().filter(|id| **id == p.id).count(), 1, "{}", p.id);
        }
        assert_eq!(ids.len(), PARAMS.len());
    }

    #[test]
    fn sections_wrap_into_rows_that_fit() {
        for width in [300.0, 700.0, 1100.0, 4000.0] {
            let rows = rows(width);
            assert_eq!(rows.iter().map(Vec::len).sum::<usize>(), SECTIONS.len());
            for row in &rows {
                let w: f32 = row.iter().map(|(_, ids)| section_width(ids) + 8.0).sum();
                assert!(row.len() == 1 || w <= width, "{width}: {w}");
            }
        }
        assert_eq!(rows(4000.0).len(), 1);
    }
}