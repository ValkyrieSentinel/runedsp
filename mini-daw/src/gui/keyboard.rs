//! The keyboard under the synth page: click or drag on it to play the selected
//! track, or turn on `keys` and play it from the computer keyboard.
//!
//! Notes go to the engine like live MIDI, so they sound on the selected track
//! and are recorded with R. The bottom row of letters (Z S X D C V G B H N J M)
//! is the lowest octave shown, the row above it (Q 2 W 3 E R 5 T 6 Y 7 U, then
//! I 9 O 0 P) the next; Left and Right move the octaves.

use super::*;
use eframe::egui::{CursorIcon, Pos2};

/// How tall the keys are drawn.
const KEYS_H: f32 = 58.0;
/// The narrowest white key; the window decides how many octaves fit.
const WHITE_MIN_W: f32 = 16.0;
/// The black keys' share of a white key's width and height.
const BLACK_W: f32 = 0.62;
const BLACK_H: f32 = 0.6;
/// The lowest and highest C the keyboard starts on (C0 and C8).
const LOWEST: u8 = 12;
const HIGHEST: u8 = 108;

/// The computer keys and their steps above the lowest C shown.
const LETTERS: [(Key, u8); 29] = [
    (Key::Z, 0),
    (Key::S, 1),
    (Key::X, 2),
    (Key::D, 3),
    (Key::C, 4),
    (Key::V, 5),
    (Key::G, 6),
    (Key::B, 7),
    (Key::H, 8),
    (Key::N, 9),
    (Key::J, 10),
    (Key::M, 11),
    (Key::Q, 12),
    (Key::Num2, 13),
    (Key::W, 14),
    (Key::Num3, 15),
    (Key::E, 16),
    (Key::R, 17),
    (Key::Num5, 18),
    (Key::T, 19),
    (Key::Num6, 20),
    (Key::Y, 21),
    (Key::Num7, 22),
    (Key::U, 23),
    (Key::I, 24),
    (Key::Num9, 25),
    (Key::O, 26),
    (Key::Num0, 27),
    (Key::P, 28),
];

fn step_of(key: Key) -> Option<u8> {
    LETTERS.iter().find(|(k, _)| *k == key).map(|(_, s)| *s)
}

/// What the keyboard is playing.
pub(super) struct Piano {
    /// The lowest C shown; the Z key plays it.
    low: u8,
    /// The computer keyboard plays notes (on the synth page only).
    keys: bool,
    /// How hard the computer keys play.
    velocity: u8,
    /// The note the mouse holds.
    mouse: Option<u8>,
    /// The note each computer key started, so moving the octave while a key
    /// is down still releases the right one.
    by_key: Vec<(Key, u8)>,
    /// How many hands (mouse, keys) hold each note.
    held: [u8; 128],
    /// The track the held notes play on.
    track: usize,
    /// Note offs the full queue did not take yet.
    unsent: Vec<u8>,
}

impl Default for Piano {
    fn default() -> Self {
        Piano {
            low: 48,
            keys: false,
            velocity: 100,
            mouse: None,
            by_key: Vec::new(),
            held: [0; 128],
            track: 0,
            unsent: Vec::new(),
        }
    }
}

/// "C4" for note 60.
pub(super) fn note_name(n: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", NAMES[n as usize % 12], n as i32 / 12 - 1)
}

fn is_black(n: u8) -> bool {
    matches!(n % 12, 1 | 3 | 6 | 8 | 10)
}

/// A key on screen.
#[derive(Clone, Copy, Debug)]
struct PianoKey {
    note: u8,
    rect: Rect,
    black: bool,
}

/// The keys of `octaves` octaves from `low` across `rect`: white keys first,
/// then black ones, which are drawn over them.
fn layout(rect: Rect, low: u8, octaves: u8) -> Vec<PianoKey> {
    let whites = octaves as usize * 7;
    let w = rect.width() / whites as f32;
    let mut keys = Vec::with_capacity(octaves as usize * 12);
    let mut blacks = Vec::new();
    let mut i = 0usize;
    for note in low..(low + octaves * 12).min(128) {
        if is_black(note) {
            // centred on the line between this white key and the one before
            let x = rect.left() + i as f32 * w;
            let r = Rect::from_min_size(
                pos2(x - w * BLACK_W / 2.0, rect.top()),
                vec2(w * BLACK_W, rect.height() * BLACK_H),
            );
            blacks.push(PianoKey { note, rect: r, black: true });
        } else {
            let r = Rect::from_min_size(pos2(rect.left() + i as f32 * w, rect.top()), vec2(w, rect.height()));
            keys.push(PianoKey { note, rect: r, black: false });
            i += 1;
        }
    }
    keys.extend(blacks);
    keys
}

/// The key under `pos`, black keys first, and how hard it is struck: softer at
/// the top of a key, harder towards its front edge.
fn hit(keys: &[PianoKey], pos: Pos2) -> Option<(u8, u8)> {
    let k = keys.iter().rev().find(|k| k.rect.contains(pos))?;
    let t = ((pos.y - k.rect.top()) / k.rect.height()).clamp(0.0, 1.0);
    Some((k.note, (40.0 + t * 87.0).round() as u8))
}

impl App {
    fn note_on(&mut self, note: u8, velocity: u8) {
        let held = &mut self.piano.held[note as usize];
        *held = held.saturating_add(1);
        if *held == 1 && self.handle.send_midi([0x90, note, velocity.clamp(1, 127)]).is_err() {
            self.say("the keyboard is playing faster than the audio takes notes");
        }
    }

    fn note_off(&mut self, note: u8) {
        let held = &mut self.piano.held[note as usize];
        if *held == 0 {
            return;
        }
        *held -= 1;
        if *held == 0 && self.handle.send_midi([0x80, note, 0]).is_err() {
            // a full queue would leave the note on: try again next frame
            self.piano.unsent.push(note);
        }
    }

    /// Lets go of every note the window holds.
    pub(super) fn release_piano(&mut self) {
        if let Some(n) = self.piano.mouse.take() {
            self.note_off(n);
        }
        for (_, n) in std::mem::take(&mut self.piano.by_key) {
            self.note_off(n);
        }
    }

    /// Called every frame: notes stop when the page, the track or the
    /// window's focus changes, since their key-up would be lost.
    pub(super) fn piano_housekeeping(&mut self, ctx: &egui::Context) {
        while let Some(&n) = self.piano.unsent.last() {
            if self.handle.send_midi([0x80, n, 0]).is_err() {
                break;
            }
            self.piano.unsent.pop();
        }
        let track = self.handle.mixer().selected();
        let away = self.page != Page::Synth || !ctx.input(|i| i.focused) || track != self.piano.track;
        if away {
            self.release_piano();
        }
        self.piano.track = track;
    }

    /// Plays notes from the computer keyboard, taking those keys away from the
    /// shortcuts. Only on the synth page with `keys` on.
    pub(super) fn computer_keys(&mut self, ctx: &egui::Context) {
        if self.page != Page::Synth || !self.piano.keys {
            return;
        }
        let mut hits = Vec::new();
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::Key { key, pressed, repeat, modifiers, .. } => {
                    let plain = modifiers.is_none() || !pressed;
                    let ours = plain && (step_of(*key).is_some() || matches!(key, Key::ArrowLeft | Key::ArrowRight));
                    if ours && !repeat {
                        hits.push((*key, *pressed));
                    }
                    !ours
                }
                _ => true,
            });
        });
        for (key, pressed) in hits {
            match (key, pressed) {
                (Key::ArrowLeft, true) => self.piano.low = self.piano.low.saturating_sub(12).max(LOWEST),
                (Key::ArrowRight, true) => self.piano.low = (self.piano.low + 12).min(HIGHEST - 24),
                (Key::ArrowLeft | Key::ArrowRight, false) => {}
                (_, true) => {
                    let Some(step) = step_of(key) else { continue };
                    let note = self.piano.low + step;
                    if note < 128 && !self.piano.by_key.iter().any(|(k, _)| *k == key) {
                        self.piano.by_key.push((key, note));
                        self.note_on(note, self.piano.velocity);
                    }
                }
                (_, false) => {
                    if let Some(i) = self.piano.by_key.iter().position(|(k, _)| *k == key) {
                        let (_, note) = self.piano.by_key.remove(i);
                        self.note_off(note);
                    }
                }
            }
        }
    }

    /// The keyboard strip at the bottom of the synth page.
    pub(super) fn piano(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if toggle_text(ui, "keys", self.piano.keys)
                .on_hover_text(
                    "Play notes from the computer keyboard: Z S X D C… and Q 2 W 3 E…; Left/Right move the octave",
                )
                .clicked()
            {
                self.piano.keys = !self.piano.keys;
                if !self.piano.keys {
                    self.release_piano();
                }
            }
            ui.add_space(8.0);
            if ui.small_button("<").on_hover_text("An octave down (Left)").clicked() {
                self.piano.low = self.piano.low.saturating_sub(12).max(LOWEST);
            }
            ui.label(egui::RichText::new(note_name(self.piano.low)).monospace());
            if ui.small_button(">").on_hover_text("An octave up (Right)").clicked() {
                self.piano.low = (self.piano.low + 12).min(HIGHEST - 24);
            }
            ui.add_space(8.0);
            ui.label(egui::RichText::new("vel").color(theme::DIM));
            ui.add(egui::DragValue::new(&mut self.piano.velocity).range(1..=127).speed(0.5))
                .on_hover_text("How hard the computer keys play; the mouse plays harder towards a key's front edge");
            let playing: Vec<String> = (0..128u8).filter(|&n| self.piano.held[n as usize] > 0).map(note_name).collect();
            if !playing.is_empty() {
                ui.add_space(8.0);
                ui.label(egui::RichText::new(playing.join(" ")).color(theme::ACCENT).monospace());
            }
        });
        ui.add_space(3.0);

        let width = ui.available_width();
        let octaves = ((width / (WHITE_MIN_W * 7.0)) as u8).clamp(2, 7);
        // with more room than octaves, keep the keys a sensible size
        let w = (octaves as f32 * 7.0 * 26.0).min(width);
        let (rect, resp) = ui.allocate_exact_size(vec2(w, KEYS_H), Sense::click_and_drag());
        let low = self.piano.low.min(128 - octaves * 12);
        let keys = layout(rect, low, octaves);

        // the mouse: press to play, drag to glide, let go to stop
        let under = if resp.is_pointer_button_down_on() {
            ui.ctx().pointer_interact_pos().and_then(|p| hit(&keys, p))
        } else {
            None
        };
        if under.map(|(n, _)| n) != self.piano.mouse {
            if let Some(n) = self.piano.mouse.take() {
                self.note_off(n);
            }
            if let Some((n, v)) = under {
                self.piano.mouse = Some(n);
                self.note_on(n, v);
            }
        }

        let painter = ui.painter_at(rect);
        let lit = |n: u8| self.piano.held[n as usize] > 0;
        for k in &keys {
            let r = if k.black { k.rect } else { k.rect.shrink2(vec2(0.5, 0.0)) };
            let fill = match (k.black, lit(k.note)) {
                (_, true) => theme::ACCENT,
                (false, false) => Color32::from_rgb(0xc8, 0xca, 0xcf),
                (true, false) => Color32::from_rgb(0x26, 0x28, 0x2d),
            };
            painter.rect_filled(r, CornerRadius { nw: 0, ne: 0, sw: 2, se: 2 }, fill);
            if !k.black && k.note % 12 == 0 {
                painter.text(
                    pos2(r.center().x, r.bottom() - 3.0),
                    Align2::CENTER_BOTTOM,
                    note_name(k.note),
                    FontId::proportional(9.0),
                    Color32::from_rgb(0x55, 0x58, 0x60),
                );
            }
        }
        if self.piano.mouse.is_some() || resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_named_with_c4_as_middle_c() {
        assert_eq!(note_name(60), "C4");
        assert_eq!(note_name(61), "C#4");
        assert_eq!(note_name(48), "C3");
        assert_eq!(note_name(0), "C-1");
    }

    #[test]
    fn the_keys_cover_every_note_once_and_black_keys_win() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(14.0 * 20.0, 60.0));
        let keys = layout(rect, 48, 2);
        assert_eq!(keys.len(), 24);
        let mut notes: Vec<u8> = keys.iter().map(|k| k.note).collect();
        notes.sort();
        assert_eq!(notes, (48..72).collect::<Vec<_>>());
        // between C and D, high up: C#; low down: C or D
        let cs = keys.iter().find(|k| k.note == 49).unwrap();
        assert_eq!(hit(&keys, cs.rect.center()).unwrap().0, 49);
        let below = pos2(cs.rect.center().x - 2.0, 55.0);
        assert_eq!(hit(&keys, below).unwrap().0, 48);
        // harder towards the front edge
        let soft = hit(&keys, pos2(5.0, 1.0)).unwrap().1;
        let hard = hit(&keys, pos2(5.0, 59.0)).unwrap().1;
        assert!(soft < hard && hard <= 127 && soft >= 40);
        assert!(hit(&keys, pos2(500.0, 10.0)).is_none());
    }

    #[test]
    fn every_letter_plays_a_different_step() {
        let mut steps: Vec<u8> = LETTERS.iter().map(|(_, s)| *s).collect();
        steps.sort();
        assert_eq!(steps, (0..29).collect::<Vec<_>>());
        assert_eq!(step_of(Key::Q), Some(12));
        assert_eq!(step_of(Key::F), None);
    }
}
