//! The piano roll: one clip's notes, keys up the left, a bar ruler on top
//! and the notes' velocities along the bottom.
//!
//! Click an empty place to put a note there (drag to make it longer), drag a
//! note to move it, its right end to change its length, Ctrl+drag to copy;
//! right-click or double-click deletes one, right-drag selects a box of them.
//! Drag a bar in the velocity lane to set how hard a note is played. Keys:
//! Delete, arrows (Shift: an octave), Ctrl+A, Ctrl+D, Ctrl+Z and Ctrl+Y.
//!
//! Each change is saved at once as a MIDI file next to the song
//! (`bass-edit1.mid`, ...), so the clip it came from stays as it was, and the
//! track plays the new notes from the next block on.

use super::items::grid_step;
use super::*;
use crate::midi_out::{self, MidiPart};
use crate::project::to_ticks;
use crate::sequence::SeqEvent;
use eframe::egui::{CursorIcon, PointerButton, Pos2};
use crate::project::ClipSpec;

const KEYS_W: f32 = 44.0;
const VEL_H: f32 = 56.0;
const TOP_H: f32 = 28.0;
/// How near the right end of a note, in pixels, a drag changes its length.
const EDGE: f32 = 5.0;
const UNDO_STEPS: usize = 100;

/// The clip open in the piano roll.
pub(super) struct Roll {
    pub(super) track: usize,
    pub(super) item: usize,
    notes: Vec<Note>,
    selected: Vec<bool>,
    /// Events that are not notes (controllers, pitch bend), kept as they are.
    others: Vec<SeqEvent>,
    channel: u8,
    /// The clip's length in beats, whole bars.
    len: f64,
    undo: Vec<(Vec<Note>, f64)>,
    redo: Vec<(Vec<Note>, f64)>,
    /// The beat at the left edge, pixels per beat, the key at the top and
    /// a key's height.
    start: f64,
    ppb: f32,
    top: f32,
    key_h: f32,
    fitted: bool,
    drag: Option<NoteDrag>,
    /// The file this roll saves to, once it has saved.
    file: Option<PathBuf>,
    /// The session's version after this roll's last change: anything else
    /// changing the clips reloads it.
    version: u64,
    /// The length and velocity of the last note put down or changed.
    last_len: f64,
    last_vel: u8,
    /// The key sounding while a note is clicked, so it can be let go.
    sounding: Option<u8>,
    /// The note the last click put down, and when: a double-click on it
    /// does not take it away again.
    made: Option<(usize, f64)>,
}

#[derive(Clone, Copy, PartialEq)]
enum DragKind {
    Move,
    Length,
    Velocity,
    Box,
}

struct NoteDrag {
    kind: DragKind,
    /// The note grabbed, and the beat and key under the pointer then.
    note: usize,
    beat: f64,
    key: f32,
    y: f32,
    /// The notes as they were, to move from.
    before: Vec<Note>,
    selected_before: Vec<bool>,
    len_before: f64,
}

impl Roll {
    fn new(track: usize, item: usize, clip: &Sequence, version: u64) -> Self {
        let notes = notes_of(clip);
        let others = clip.events().iter().filter(|e| !matches!(e.data[0] & 0xF0, 0x80 | 0x90)).copied().collect();
        let channel = clip.events().iter().find(|e| e.data[0] & 0xF0 == 0x90).map_or(0, |e| e.data[0] & 0x0F);
        let hi = notes.iter().map(|n| n.key).max().unwrap_or(72) as f32;
        let lo = notes.iter().map(|n| n.key).min().unwrap_or(60) as f32;
        let key_h = 12.0;
        let top = ((hi + lo) / 2.0 + 14.0).min(127.0);
        Roll {
            track,
            item,
            selected: vec![false; notes.len()],
            notes,
            others,
            channel,
            len: crate::project::whole_bars(clip.length_beats()),
            undo: Vec::new(),
            redo: Vec::new(),
            start: 0.0,
            ppb: 48.0,
            top,
            key_h,
            fitted: false,
            drag: None,
            file: None,
            version,
            last_len: 0.5,
            last_vel: 100,
            sounding: None,
            made: None,
        }
    }

    fn x(&self, left: f32, beat: f64) -> f32 {
        left + ((beat - self.start) as f32) * self.ppb
    }

    fn beat(&self, left: f32, x: f32) -> f64 {
        self.start + ((x - left) / self.ppb) as f64
    }

    fn y(&self, top: f32, key: f32) -> f32 {
        top + (self.top - key) * self.key_h
    }

    /// The key under `y`, as a fraction (the whole part is the key).
    fn key_at(&self, top: f32, y: f32) -> f32 {
        self.top + 1.0 - (y - top) / self.key_h
    }

    fn note_rect(&self, n: &Note, grid: Rect) -> Rect {
        let y = self.y(grid.top(), n.key as f32);
        Rect::from_min_max(
            pos2(self.x(grid.left(), n.start), y),
            pos2(self.x(grid.left(), n.end).max(self.x(grid.left(), n.start) + 3.0), y + self.key_h),
        )
    }

    fn hit(&self, grid: Rect, p: Pos2) -> Option<usize> {
        (0..self.notes.len()).rev().find(|&i| self.note_rect(&self.notes[i], grid).expand2(vec2(1.0, 0.0)).contains(p))
    }

    fn remember(&mut self) {
        self.undo.push((self.notes.clone(), self.len));
        if self.undo.len() > UNDO_STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn select_only(&mut self, i: usize) {
        self.selected.iter_mut().for_each(|s| *s = false);
        if let Some(s) = self.selected.get_mut(i) {
            *s = true;
        }
    }

    fn sequence(&self) -> Sequence {
        let mut events = self.others.clone();
        for n in &self.notes {
            let ch = self.channel;
            events.push(SeqEvent { beat: n.start, data: [0x90 | ch, n.key, n.velocity.max(1)] });
            events.push(SeqEvent { beat: n.end, data: [0x80 | ch, n.key, 0] });
        }
        Sequence::new(events, self.len)
    }

    fn sort(&mut self) {
        let mut pairs: Vec<(Note, bool)> = self.notes.iter().copied().zip(self.selected.iter().copied()).collect();
        pairs.sort_by(|a, b| a.0.start.total_cmp(&b.0.start).then(a.0.key.cmp(&b.0.key)));
        (self.notes, self.selected) = pairs.into_iter().unzip();
    }
}

/// A note name: C4 is middle C (60).
fn key_name(key: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", NAMES[key as usize % 12], key as i32 / 12 - 1)
}

fn black(key: u8) -> bool {
    matches!(key % 12, 1 | 3 | 6 | 8 | 10)
}

impl App {
    /// Opens a clip in the piano roll.
    pub(super) fn open_roll(&mut self, track: usize, item: usize) {
        if self.session.tracks.get(track).and_then(|t| t.clips.get(item)).is_none() {
            return;
        }
        self.release_roll_note();
        let clip = &self.session.tracks[track].clips[item];
        let mut roll = Roll::new(track, item, clip, self.session.version);
        // an edit saved earlier is saved over; anything else stays as it is
        if let ClipSpec::Midi { path, part: None } = &self.session.tracks[track].spec.items[item].clip
            && path.parent() == Some(self.studio.dir())
            && path.file_stem().is_some_and(|s| s.to_string_lossy().contains("-edit"))
        {
            roll.file = Some(path.clone());
        }
        self.roll = Some(roll);
        self.item_sel = Some((track, item));
        self.handle.mixer().select(track);
        self.page = Page::Roll;
    }

    /// Opens the selected clip, or the selected track's first, unless it is
    /// open already.
    pub(super) fn open_roll_for_selection(&mut self) {
        let track = self.handle.mixer().selected();
        let item = match self.item_sel {
            Some((t, i)) if t == track => Some(i),
            _ => self.session.tracks.get(track).and_then(|t| (!t.spec.items.is_empty()).then_some(0)),
        };
        match (item, &self.roll) {
            (Some(i), Some(r)) if r.track == track && r.item == i => {}
            (Some(i), _) => {
                self.open_roll(track, i);
                return;
            }
            (None, _) => self.roll = None,
        }
        self.page = Page::Roll;
    }

    /// Lets go of a note the roll is sounding, once the page is left.
    pub(super) fn roll_away(&mut self) {
        self.release_roll_note();
    }

    fn release_roll_note(&mut self) {
        if let Some(r) = &mut self.roll
            && let Some(key) = r.sounding.take()
        {
            let _ = self.handle.send_midi([0x80 | r.channel, key, 0]);
        }
    }

    fn sound(&mut self, key: u8, velocity: u8) {
        self.release_roll_note();
        if let Some(r) = &mut self.roll
            && self.handle.send_midi([0x90 | r.channel, key, velocity.max(1)]).is_ok()
        {
            r.sounding = Some(key);
        }
    }

    /// Saves the roll's notes as the clip's new file and gives the track
    /// the new notes.
    fn commit_roll(&mut self) {
        let Some(r) = &mut self.roll else { return };
        r.sort();
        let clip = r.sequence();
        let (track, item) = (r.track, r.item);
        let Some(t) = self.session.tracks.get(track) else { return };
        // a file of its own: a copy of this clip elsewhere keeps the old notes
        let shared = |f: &PathBuf| {
            self.session.tracks.iter().enumerate().any(|(ti, tr)| {
                tr.spec.items.iter().enumerate().any(|(ii, it)| {
                    (ti, ii) != (track, item) && matches!(&it.clip, ClipSpec::Midi { path, .. } if path == f)
                })
            })
        };
        let file = match r.file.clone() {
            Some(f) if !shared(&f) => f,
            _ => control::edit_file(self.studio.dir(), &t.spec.name),
        };
        let name = t.spec.name.clone();
        let bytes = midi_out::write_smf(&[MidiPart { name: &name, clip: &clip }], self.handle.status().tempo(), r.len);
        if let Err(e) = crate::recovery::write_atomic(&file, &bytes) {
            self.say(format!("cannot save the notes to {}: {e}", file.display()));
            return;
        }
        r.file = Some(file.clone());
        self.session.set_item_clip(track, item, ClipSpec::Midi { path: file, part: None }, clip);
        if let Some(r) = &mut self.roll {
            r.version = self.session.version;
        }
    }

    /// Keys for the piano roll; they come before the page's other keys.
    pub(super) fn roll_keys(&mut self, ctx: &egui::Context) {
        let Some(r) = &mut self.roll else { return };
        let pressed = |key: Key, m: Modifiers| ctx.input_mut(|i| i.consume_key(m, key));
        let step = grid_step(self.grid).unwrap_or(0.25);
        let any = r.selected.iter().any(|s| *s);
        let mut changed = false;
        if pressed(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT) || pressed(Key::Y, Modifiers::COMMAND) {
            if let Some(state) = r.redo.pop() {
                r.undo.push((std::mem::replace(&mut r.notes, state.0), r.len));
                r.len = state.1;
                r.selected = vec![false; r.notes.len()];
                changed = true;
            }
        } else if pressed(Key::Z, Modifiers::COMMAND)
            && let Some(state) = r.undo.pop()
        {
            r.redo.push((std::mem::replace(&mut r.notes, state.0), r.len));
            r.len = state.1;
            r.selected = vec![false; r.notes.len()];
            changed = true;
        }
        if pressed(Key::A, Modifiers::COMMAND) {
            r.selected.iter_mut().for_each(|s| *s = true);
        }
        if pressed(Key::Escape, Modifiers::NONE) {
            r.selected.iter_mut().for_each(|s| *s = false);
        }
        if any && (pressed(Key::Delete, Modifiers::NONE) || pressed(Key::Backspace, Modifiers::NONE)) {
            r.remember();
            let keep: Vec<bool> = r.selected.iter().map(|s| !s).collect();
            let mut k = keep.iter();
            r.notes.retain(|_| *k.next().unwrap());
            r.selected = vec![false; r.notes.len()];
            changed = true;
        }
        if any && pressed(Key::D, Modifiers::COMMAND) {
            r.remember();
            let first =
                (0..r.notes.len()).filter(|&i| r.selected[i]).map(|i| r.notes[i].start).fold(f64::MAX, f64::min);
            let last = (0..r.notes.len()).filter(|&i| r.selected[i]).map(|i| r.notes[i].end).fold(0.0, f64::max);
            let shift = ((last - first) / step).ceil().max(1.0) * step;
            let copies: Vec<Note> = (0..r.notes.len())
                .filter(|&i| r.selected[i])
                .map(|i| Note { start: r.notes[i].start + shift, end: r.notes[i].end + shift, ..r.notes[i] })
                .collect();
            r.selected.iter_mut().for_each(|s| *s = false);
            r.selected.extend(std::iter::repeat_n(true, copies.len()));
            r.notes.extend(copies);
            changed = true;
        }
        // Shift first: a plain arrow would take Shift+arrow too. The arrows
        // stay here even with nothing selected, so they do not pick tracks.
        let moves = [
            (Key::ArrowUp, Modifiers::SHIFT, 0.0, 12),
            (Key::ArrowDown, Modifiers::SHIFT, 0.0, -12),
            (Key::ArrowLeft, Modifiers::NONE, -step, 0i32),
            (Key::ArrowRight, Modifiers::NONE, step, 0),
            (Key::ArrowUp, Modifiers::NONE, 0.0, 1),
            (Key::ArrowDown, Modifiers::NONE, 0.0, -1),
        ];
        for (key, m, db, dk) in moves {
            if pressed(key, m) && any {
                r.remember();
                for i in 0..r.notes.len() {
                    if r.selected[i] {
                        let n = &mut r.notes[i];
                        let d = db.max(-n.start);
                        n.start = to_ticks(n.start + d);
                        n.end = to_ticks(n.end + d);
                        n.key = (n.key as i32 + dk).clamp(0, 127) as u8;
                    }
                }
                changed = true;
            }
        }
        if changed {
            self.commit_roll();
        }
    }

    /// The piano roll page.
    pub(super) fn roll_page(&mut self, ui: &mut egui::Ui) {
        // something else changed the clips (a take, a delete): look again
        if let Some(r) = &self.roll
            && r.version != self.session.version
            && r.drag.is_none()
        {
            let (t, i) = (r.track, r.item);
            let file = r.file.clone();
            match self.session.tracks.get(t).and_then(|tr| tr.clips.get(i)) {
                Some(clip) => {
                    let mut fresh = Roll::new(t, i, clip, self.session.version);
                    let old = self.roll.take().expect("checked above");
                    (fresh.start, fresh.ppb, fresh.top, fresh.key_h, fresh.fitted) =
                        (old.start, old.ppb, old.top, old.key_h, true);
                    (fresh.undo, fresh.file) = (old.undo, file);
                    self.roll = Some(fresh);
                }
                None => self.roll = None,
            }
        }
        let Some(r) = &self.roll else {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new("No clip open.").color(theme::TEXT));
                ui.label(
                    egui::RichText::new(
                        "Double-click a clip on the arrange page to edit its notes, or an empty part of a lane to make one.",
                    )
                    .color(theme::DIM),
                );
            });
            return;
        };
        let (track, item) = (r.track, r.item);
        let colour = theme::track(track);
        let full = ui.available_rect_before_wrap();

        // the bar on top: what is open, its length, a way back
        let bar = Rect::from_min_size(full.min, vec2(full.width(), TOP_H));
        ui.painter().rect_filled(bar, 0.0, theme::PANEL);
        let mut b = ui.new_child(
            UiBuilder::new().max_rect(bar.shrink2(vec2(8.0, 0.0))).layout(Layout::left_to_right(Align::Center)),
        );
        if b.small_button("< arrange").on_hover_text("Back to the arrange page").clicked() {
            self.page = Page::Arrange;
        }
        b.add_space(8.0);
        let t = &self.session.tracks[track];
        let name = self.items.get(track).and_then(|v| v.get(item)).map_or(String::new(), |v| v.name().to_string());
        b.label(egui::RichText::new(&t.spec.name).strong().color(colour));
        b.label(egui::RichText::new(name).color(theme::DIM));
        b.add_space(12.0);
        let mut bars = (r.len / 4.0).round() as u32;
        let resp = b.add(
            egui::DragValue::new(&mut bars)
                .range(1..=256)
                .speed(0.05)
                .custom_formatter(|n, _| if n == 1.0 { "1 bar".into() } else { format!("{n} bars") })
                .custom_parser(|s| s.split_whitespace().next()?.parse().ok()),
        );
        resp.on_hover_text("How long the clip is before it starts over");
        let new_len = bars as f64 * 4.0;
        b.add_space(12.0);
        let count = r.notes.len();
        let sel = r.selected.iter().filter(|s| **s).count();
        let text = if sel > 0 { format!("{count} notes, {sel} selected") } else { format!("{count} notes") };
        b.label(egui::RichText::new(text).color(theme::DIM));
        b.with_layout(Layout::right_to_left(Align::Center), |b| {
            b.label(
                egui::RichText::new("click: note  drag: move  end: length  right-click: delete  Ctrl+Z: undo")
                    .small()
                    .color(theme::DIM),
            );
        });
        if new_len != r.len
            && let Some(r) = &mut self.roll
        {
            r.remember();
            r.len = new_len;
            self.commit_roll();
        }

        // the ruler, the notes and the velocity lane
        let body = Rect::from_min_max(pos2(full.left(), bar.bottom()), full.max);
        let ruler =
            Rect::from_min_max(pos2(body.left() + KEYS_W, body.top()), pos2(body.right(), body.top() + RULER_H));
        let vel = Rect::from_min_max(pos2(body.left() + KEYS_W, body.bottom() - VEL_H), body.max);
        let grid = Rect::from_min_max(pos2(ruler.left(), ruler.bottom()), pos2(body.right(), vel.top() - 1.0));
        let keys = Rect::from_min_max(pos2(body.left(), grid.top()), pos2(grid.left(), grid.bottom()));
        if grid.width() < 20.0 || grid.height() < 20.0 {
            return;
        }
        let r = self.roll.as_mut().expect("checked above");
        if !r.fitted {
            // the whole clip across the page, the notes in the middle
            r.ppb = ((grid.width() - 16.0) / r.len as f32).clamp(6.0, 240.0);
            let rows = grid.height() / r.key_h;
            let mid = if r.notes.is_empty() {
                66.0
            } else {
                let lo = r.notes.iter().map(|n| n.key).min().unwrap() as f32;
                let hi = r.notes.iter().map(|n| n.key).max().unwrap() as f32;
                (lo + hi) / 2.0
            };
            r.top = (mid + rows / 2.0).clamp(rows - 1.0, 127.0);
            r.fitted = true;
        }

        // the wheel: up and down the keys, Shift (or sideways) along, Ctrl zooms
        let pointer = ui.input(|i| i.pointer.hover_pos());
        if pointer.is_some_and(|p| body.contains(p)) {
            let (zoom, d) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta));
            if zoom != 1.0 {
                let anchor = pointer.map_or(grid.left(), |p| p.x.max(grid.left()));
                let at = r.beat(grid.left(), anchor);
                r.ppb = (r.ppb * zoom).clamp(6.0, 480.0);
                r.start = (at - ((anchor - grid.left()) / r.ppb) as f64).max(0.0);
            } else {
                if d.x != 0.0 {
                    r.start = (r.start - (d.x / r.ppb) as f64).max(0.0);
                }
                if d.y != 0.0 {
                    let rows = grid.height() / r.key_h;
                    r.top = (r.top + d.y / r.key_h).clamp(rows - 1.0, 127.0);
                }
            }
        }

        let p = ui.painter();
        // ruler
        p.rect_filled(Rect::from_min_max(body.min, pos2(body.right(), ruler.bottom())), 0.0, theme::PANEL);
        let rp = p.with_clip_rect(ruler);
        let first_bar = (r.start / 4.0).floor();
        let mut bar_n = first_bar;
        while r.x(ruler.left(), bar_n * 4.0) < ruler.right() {
            let x = r.x(ruler.left(), bar_n * 4.0);
            rp.line_segment([pos2(x, ruler.bottom() - 7.0), pos2(x, ruler.bottom())], Stroke::new(1.0, theme::DIM));
            rp.text(
                pos2(x + 3.0, ruler.center().y - 2.0),
                Align2::LEFT_CENTER,
                format!("{}", bar_n as u64 + 1),
                FontId::proportional(10.5),
                theme::DIM,
            );
            bar_n += if r.ppb * 4.0 < 30.0 { 4.0 } else { 1.0 };
        }
        let end_x = r.x(ruler.left(), r.len);
        if end_x < ruler.right() {
            rp.line_segment(
                [pos2(end_x, ruler.top() + 3.0), pos2(end_x, ruler.bottom())],
                Stroke::new(2.0, theme::ACCENT),
            );
        }

        // key rows
        let gp = p.with_clip_rect(grid);
        let kp = p.with_clip_rect(keys);
        let bottom_key = r.key_at(grid.top(), grid.bottom()).floor().max(0.0) as i32;
        for key in bottom_key..=(r.top.ceil() as i32).min(127) {
            let k = key as u8;
            let y = r.y(grid.top(), k as f32);
            let row = Rect::from_min_max(pos2(grid.left(), y), pos2(grid.right(), y + r.key_h));
            gp.rect_filled(row, 0.0, if black(k) { theme::BG } else { theme::ROW_ALT });
            if k.is_multiple_of(12) {
                gp.line_segment([row.left_bottom(), row.right_bottom()], Stroke::new(1.0, theme::LINE));
            }
            let kr = Rect::from_min_max(pos2(keys.left(), y), pos2(keys.right(), y + r.key_h));
            let (fill, ink) = if black(k) {
                (Color32::from_rgb(0x26, 0x28, 0x2e), theme::DIM)
            } else {
                (Color32::from_rgb(0xb8, 0xba, 0xc0), Color32::from_rgb(0x30, 0x32, 0x38))
            };
            let kr2 =
                if black(k) { Rect::from_min_max(kr.min, pos2(kr.left() + KEYS_W * 0.62, kr.bottom())) } else { kr };
            kp.rect_filled(kr2.shrink2(vec2(0.0, 0.5)), 0.0, fill);
            if k.is_multiple_of(12) && r.key_h >= 9.0 {
                kp.text(
                    pos2(kr.right() - 3.0, kr.center().y),
                    Align2::RIGHT_CENTER,
                    key_name(k),
                    FontId::proportional(9.0),
                    ink,
                );
            }
        }
        // beat and grid lines; past the clip's end is shaded
        let step = grid_step(self.grid).unwrap_or(1.0);
        let mut fine = step;
        while (fine as f32) * r.ppb < 6.0 {
            fine *= 2.0;
        }
        let last = r.beat(grid.left(), grid.right());
        let mut b = (r.start / fine).floor() * fine;
        while b <= last {
            let x = r.x(grid.left(), b);
            let c = if (b / 4.0).fract() == 0.0 {
                theme::DIM.gamma_multiply(0.5)
            } else if b.fract() == 0.0 {
                theme::LINE
            } else {
                theme::GRID
            };
            gp.line_segment([pos2(x, grid.top()), pos2(x, grid.bottom())], Stroke::new(1.0, c));
            b += fine;
        }
        if end_x < grid.right() {
            let past = Rect::from_min_max(pos2(end_x.max(grid.left()), grid.top()), grid.max);
            gp.rect_filled(past, 0.0, Color32::from_black_alpha(110));
            gp.line_segment(
                [pos2(end_x, grid.top()), pos2(end_x, grid.bottom())],
                Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.6)),
            );
        }

        // the notes
        for (i, n) in r.notes.iter().enumerate() {
            let nr = r.note_rect(n, grid);
            if nr.right() < grid.left() || nr.left() > grid.right() {
                continue;
            }
            let past = n.start >= r.len;
            let shade = 0.45 + 0.55 * n.velocity as f32 / 127.0;
            let fill = if past { theme::DIM.gamma_multiply(0.4) } else { colour.gamma_multiply(shade) };
            gp.rect_filled(nr.shrink2(vec2(0.0, 0.5)), 1.5, fill);
            let edge = if r.selected[i] {
                Stroke::new(1.5, Color32::WHITE)
            } else {
                Stroke::new(1.0, Color32::from_black_alpha(140))
            };
            gp.rect_stroke(nr.shrink2(vec2(0.0, 0.5)), 1.5, edge, StrokeKind::Inside);
            if nr.width() > 34.0 && r.key_h >= 10.0 {
                gp.text(
                    pos2(nr.left() + 3.0, nr.center().y),
                    Align2::LEFT_CENTER,
                    key_name(n.key),
                    FontId::proportional(9.0),
                    Color32::from_black_alpha(200),
                );
            }
        }

        // the velocity lane
        p.rect_filled(Rect::from_min_max(pos2(body.left(), vel.top() - 1.0), body.max), 0.0, theme::PANEL);
        p.text(
            pos2(body.left() + 6.0, vel.center().y),
            Align2::LEFT_CENTER,
            "vel",
            FontId::proportional(10.0),
            theme::DIM,
        );
        let vp = p.with_clip_rect(vel);
        for (i, n) in r.notes.iter().enumerate() {
            let x = r.x(vel.left(), n.start);
            if x < vel.left() - 4.0 || x > vel.right() {
                continue;
            }
            let h = (vel.height() - 6.0) * n.velocity as f32 / 127.0;
            let c = if r.selected[i] { Color32::WHITE } else { colour };
            vp.line_segment(
                [pos2(x + 1.0, vel.bottom() - 2.0), pos2(x + 1.0, vel.bottom() - 2.0 - h)],
                Stroke::new(2.0, c),
            );
            vp.circle_filled(pos2(x + 1.0, vel.bottom() - 2.0 - h), 2.5, c);
        }

        // where the song is in this clip, if the clip is playing there
        let song = self.session.song_beats();
        let pos = self.handle.status().position_beats().rem_euclid(song.max(1e-9));
        if let Some(it) = self.session.tracks[track].spec.items.get(item)
            && pos >= it.start
            && pos < it.end(song)
        {
            let at = (pos - it.start + it.offset).rem_euclid(r.len.max(1e-9));
            let x = r.x(grid.left(), at);
            if x >= grid.left() && x <= grid.right() {
                p.line_segment([pos2(x, ruler.top()), pos2(x, vel.bottom())], Stroke::new(1.0, theme::TEXT));
            }
        }

        // a box being dragged out
        if let Some(d) = &r.drag
            && d.kind == DragKind::Box
            && let Some(now) = ui.input(|i| i.pointer.latest_pos())
        {
            let from = pos2(r.x(grid.left(), d.beat), d.y);
            gp.rect_filled(Rect::from_two_pos(from, now), 0.0, theme::ACCENT.gamma_multiply(0.12));
            gp.rect_stroke(Rect::from_two_pos(from, now), 0.0, Stroke::new(1.0, theme::ACCENT), StrokeKind::Inside);
        }

        let gresp = ui.interact(grid, ui.scope_id().with("roll-grid"), Sense::click_and_drag());
        let vresp = ui.interact(vel, ui.scope_id().with("roll-vel"), Sense::click_and_drag());
        let kresp = ui.interact(keys, ui.scope_id().with("roll-keys"), Sense::click_and_drag());
        self.roll_input(ui, grid, vel, keys, gresp, vresp, kresp);
    }

    #[allow(clippy::too_many_arguments)]
    fn roll_input(
        &mut self,
        ui: &egui::Ui,
        grid: Rect,
        vel: Rect,
        keys: Rect,
        gresp: egui::Response,
        vresp: egui::Response,
        kresp: egui::Response,
    ) {
        let (shift, ctrl, now) = ui.input(|i| (i.modifiers.shift, i.modifiers.command, i.time));
        let step = grid_step(self.grid);
        let snap_step = if shift { None } else { step };
        let snap = |b: f64| match snap_step {
            Some(s) => (b / s).round() * s,
            None => to_ticks(b),
        };
        let floor = |b: f64| match snap_step {
            Some(s) => (b / s).floor() * s,
            None => to_ticks(b),
        };
        let min_len = step.unwrap_or(1.0 / 32.0);

        // the keys on the left play their note
        if kresp.is_pointer_button_down_on()
            && let Some(p) = kresp.interact_pointer_pos()
            && let Some(r) = &self.roll
        {
            let key = r.key_at(keys.top(), p.y).floor().clamp(0.0, 127.0) as u8;
            if r.sounding != Some(key) {
                self.sound(key, 100);
            }
        }

        // hover: the cursor says what a drag would do
        if let Some(h) = gresp.hover_pos()
            && let Some(r) = &self.roll
            && r.drag.is_none()
        {
            match r.hit(grid, h) {
                Some(i) if h.x >= r.note_rect(&r.notes[i], grid).right() - EDGE => {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal)
                }
                Some(_) => ui.ctx().set_cursor_icon(CursorIcon::Grab),
                None => {}
            }
        }

        // right-click deletes a note
        if gresp.secondary_clicked()
            && let Some(p) = gresp.interact_pointer_pos()
            && let Some(r) = &mut self.roll
            && let Some(i) = r.hit(grid, p)
        {
            r.remember();
            r.notes.remove(i);
            r.selected.remove(i);
            self.commit_roll();
            return;
        }
        // double-click deletes one, unless the first click put it there
        if gresp.double_clicked()
            && let Some(p) = gresp.interact_pointer_pos()
            && let Some(r) = &mut self.roll
            && let Some(i) = r.hit(grid, p)
        {
            let fresh = r.made.is_some_and(|(m, t)| m == i && now - t < 0.6);
            if !fresh {
                r.remember();
                r.notes.remove(i);
                r.selected.remove(i);
                r.made = None;
                self.commit_roll();
                return;
            }
        }

        // where the button went down this frame, if it did: a quick click
        // can go down and up again within one frame
        let pressed_at = ui.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, .. } => Some(*pos),
                _ => None,
            })
        });

        // a press on the grid: grab a note, or put one down
        if let Some(p) = pressed_at.filter(|p| grid.contains(*p) && gresp.hovered())
            && let Some(r) = &mut self.roll
            && r.drag.is_none()
        {
            let before = r.notes.clone();
            let selected_before = r.selected.clone();
            let key_f = r.key_at(grid.top(), p.y);
            let beat = r.beat(grid.left(), p.x);
            let (note, kind) = match r.hit(grid, p) {
                Some(i) => {
                    let edge = p.x >= r.note_rect(&r.notes[i], grid).right() - EDGE;
                    if shift {
                        r.selected[i] = !r.selected[i];
                    } else if !r.selected[i] {
                        r.select_only(i);
                    }
                    if ctrl && !edge {
                        // the copies stay, the selection moves
                        let copies: Vec<Note> =
                            (0..r.notes.len()).filter(|&k| r.selected[k]).map(|k| r.notes[k]).collect();
                        r.selected.extend(std::iter::repeat_n(false, copies.len()));
                        r.notes.extend(copies);
                    }
                    (i, if edge { DragKind::Length } else { DragKind::Move })
                }
                None => {
                    let key = key_f.floor().clamp(0.0, 127.0) as u8;
                    let start = floor(beat).max(0.0);
                    r.notes.push(Note { start, end: start + r.last_len, key, velocity: r.last_vel });
                    r.selected.push(true);
                    let i = r.notes.len() - 1;
                    r.select_only(i);
                    r.made = Some((i, now));
                    (i, DragKind::Length)
                }
            };
            // the drag starts from the notes as they are now (with any new one)
            r.drag = Some(NoteDrag {
                kind,
                note,
                beat,
                key: key_f,
                y: p.y,
                before: r.notes.clone(),
                selected_before,
                len_before: r.len,
            });
            let (key, v) = (r.notes[note].key, r.notes[note].velocity);
            r.undo.push((before, r.len));
            r.redo.clear();
            self.sound(key, v);
        }

        // a box: right-drag selects the notes in it
        if gresp.drag_started_by(PointerButton::Secondary)
            && let Some(p) = gresp.interact_pointer_pos()
            && let Some(r) = &mut self.roll
        {
            let beat = r.beat(grid.left(), p.x);
            r.drag = Some(NoteDrag {
                kind: DragKind::Box,
                note: 0,
                beat,
                key: 0.0,
                y: p.y,
                before: Vec::new(),
                selected_before: r.selected.clone(),
                len_before: r.len,
            });
        }

        // a press in the velocity lane grabs the nearest note's bar
        if let Some(p) = pressed_at.filter(|p| vel.contains(*p) && vresp.hovered())
            && let Some(r) = &mut self.roll
            && r.drag.is_none()
        {
            let near = (0..r.notes.len())
                .map(|i| (i, (r.x(vel.left(), r.notes[i].start) - p.x).abs(), r.selected[i]))
                .filter(|(_, d, _)| *d <= 6.0)
                .min_by(|a, b| (!a.2).cmp(&!b.2).then(a.1.total_cmp(&b.1)));
            if let Some((i, _, _)) = near {
                r.undo.push((r.notes.clone(), r.len));
                r.redo.clear();
                r.drag = Some(NoteDrag {
                    kind: DragKind::Velocity,
                    note: i,
                    beat: 0.0,
                    key: 0.0,
                    y: p.y,
                    before: r.notes.clone(),
                    selected_before: r.selected.clone(),
                    len_before: r.len,
                });
            }
        }

        // follow the pointer
        let (down, pos) = ui.input(|i| (i.pointer.any_down(), i.pointer.latest_pos()));
        let Some(r) = &mut self.roll else { return };
        let Some(d) = &r.drag else {
            if !down {
                self.release_roll_note();
            }
            return;
        };
        let mut resound = None;
        if let Some(p) = pos {
            match d.kind {
                DragKind::Move => {
                    let grabbed = d.before[d.note];
                    let shift_beats = snap(grabbed.start + (r.beat(grid.left(), p.x) - d.beat)) - grabbed.start;
                    let dk = (r.key_at(grid.top(), p.y).floor() - d.key.floor()) as i32;
                    let lowest = d
                        .before
                        .iter()
                        .zip(&r.selected)
                        .filter(|(_, s)| **s)
                        .map(|(n, _)| n.start)
                        .fold(f64::MAX, f64::min);
                    let shift_beats = shift_beats.max(-lowest);
                    for i in 0..r.notes.len().min(d.before.len()) {
                        if r.selected[i] {
                            let b = d.before[i];
                            r.notes[i] = Note {
                                start: to_ticks(b.start + shift_beats),
                                end: to_ticks(b.end + shift_beats),
                                key: (b.key as i32 + dk).clamp(0, 127) as u8,
                                ..b
                            };
                        }
                    }
                    let key = r.notes[d.note].key;
                    if r.sounding.is_some_and(|k| k != key) {
                        resound = Some((key, r.notes[d.note].velocity));
                    }
                }
                DragKind::Length => {
                    let grabbed = d.before[d.note];
                    let end = snap(grabbed.end + (r.beat(grid.left(), p.x) - d.beat));
                    let delta = end - grabbed.end;
                    for i in 0..r.notes.len().min(d.before.len()) {
                        if r.selected[i] {
                            let b = d.before[i];
                            r.notes[i].end = to_ticks((b.end + delta).max(b.start + min_len));
                        }
                    }
                }
                DragKind::Velocity => {
                    let v = ((vel.bottom() - 2.0 - p.y) / (vel.height() - 6.0) * 127.0).round().clamp(1.0, 127.0) as u8;
                    let all = r.selected[d.note];
                    for i in 0..r.notes.len() {
                        if i == d.note || (all && r.selected[i]) {
                            r.notes[i].velocity = v;
                        }
                    }
                }
                DragKind::Box => {
                    let (b0, b1) = (d.beat.min(r.beat(grid.left(), p.x)), d.beat.max(r.beat(grid.left(), p.x)));
                    let (k0, k1) = (r.key_at(grid.top(), d.y.max(p.y)), r.key_at(grid.top(), d.y.min(p.y)));
                    for i in 0..r.notes.len() {
                        let n = r.notes[i];
                        let inside = n.end > b0 && n.start < b1 && (n.key as f32 + 1.0) > k0 && (n.key as f32) < k1;
                        r.selected[i] = inside || (shift && d.selected_before.get(i).copied().unwrap_or(false));
                    }
                }
            }
        }
        if let Some((key, v)) = resound {
            self.sound(key, v);
        }
        if down {
            return;
        }
        // let go: keep the change, or forget the undo step if nothing changed
        let Some(r) = &mut self.roll else { return };
        let d = r.drag.take().expect("checked above");
        if d.kind == DragKind::Box {
            return;
        }
        if d.kind == DragKind::Velocity {
            r.last_vel = r.notes[d.note].velocity;
        } else if let Some(n) = r.notes.get(d.note) {
            r.last_len = (n.end - n.start).max(min_len);
            r.last_vel = n.velocity;
        }
        let changed = r.notes != r.undo.last().map(|u| u.0.clone()).unwrap_or_default() || r.len != d.len_before;
        if changed {
            self.release_roll_note();
            self.commit_roll();
        } else {
            r.undo.pop();
            self.release_roll_note();
        }
    }
}
