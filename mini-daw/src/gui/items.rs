//! The clips along each lane of the arrange page: drawn with their notes,
//! moved, copied (Ctrl), cut at either edge or looped longer by dragging,
//! and opened in the piano roll with a double-click. A double-click on an
//! empty part of a lane puts an empty one-bar clip there.

use super::*;
use crate::project::{ClipSpec, ItemSpec, to_ticks};
use eframe::egui::{CursorIcon, PointerButton};

/// How near an edge, in pixels, a drag changes the length instead.
const EDGE: f32 = 6.0;

/// One clip on a lane, as drawn.
pub(super) struct ItemView {
    name: String,
    /// The clip's own length; the item loops it.
    len: f64,
    notes: Vec<Note>,
    /// The key range shown, at least an octave, centred on the notes.
    low: f32,
    high: f32,
}

impl ItemView {
    fn new(spec: &ClipSpec, clip: &Sequence) -> Self {
        let notes = notes_of(clip);
        let lo = notes.iter().map(|n| n.key).min().unwrap_or(60) as f32;
        let hi = notes.iter().map(|n| n.key).max().unwrap_or(60) as f32;
        let mid = (lo + hi) / 2.0;
        let half = ((hi - lo) / 2.0).max(6.0) + 1.0;
        let name = match spec {
            ClipSpec::None => "empty".to_string(),
            _ => {
                let text = control::clip_text(spec, clip.length_beats());
                text.split(" (").next().unwrap_or(&text).to_string()
            }
        };
        ItemView { name, len: clip.length_beats(), notes, low: mid - half, high: mid + half }
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum DragKind {
    Move,
    Copy,
    Left,
    Right,
}

/// A clip being dragged, and where it would land.
pub(super) struct ItemDrag {
    track: usize,
    index: usize,
    kind: DragKind,
    /// The beat under the pointer when the drag started.
    grab: f64,
    orig: (f64, f64, f64),
    clip_len: f64,
    /// Where it would land: track, start, length, offset.
    to: (usize, f64, f64, f64),
}

/// What a click on a clip asks for, done once the lanes are drawn.
pub(super) enum ItemAction {
    Select(usize, usize),
    Open(usize, usize),
    Duplicate(usize, usize),
    Delete(usize, usize),
    New(usize, f64),
}

impl App {
    /// Draws the views again after a change to the clips along the song.
    pub(super) fn sync_items(&mut self) {
        if self.items_version == Some(self.session.version) && self.items.len() == self.session.tracks.len() {
            return;
        }
        self.items = self
            .session
            .tracks
            .iter()
            .map(|t| t.spec.items.iter().zip(&t.clips).map(|(i, c)| ItemView::new(&i.clip, c)).collect())
            .collect();
        self.items_version = Some(self.session.version);
        if let Some((t, i)) = self.item_sel
            && self.session.tracks.get(t).is_none_or(|t| i >= t.spec.items.len())
        {
            self.item_sel = None;
        }
    }

    /// The step clips snap to: the grid's, made coarser until it is at least
    /// 16 pixels wide. None with the grid off.
    pub(super) fn item_snap(&self) -> Option<f64> {
        let mut step = grid_step(self.grid)?;
        while (step as f32) * self.view.ppb < 16.0 {
            step *= 2.0;
        }
        Some(step)
    }

    /// Paints a track's clips along its lane, and the one being dragged.
    pub(super) fn paint_items(&self, p: &egui::Painter, lane: Rect, track: usize, colour: Color32) {
        let song = self.session.song_beats();
        let t = &self.session.tracks[track];
        let views = self.items.get(track);
        for (k, item) in t.spec.items.iter().enumerate() {
            let Some(v) = views.and_then(|v| v.get(k)) else { continue };
            let dragged = self.item_drag.as_ref().filter(|d| d.track == track && d.index == k);
            if dragged.is_some_and(|d| d.kind != DragKind::Copy) {
                continue;
            }
            let sel = self.item_sel == Some((track, k));
            paint_item(p, lane, &self.view, v, (item.start, item.beats(song), item.offset), colour, sel, false);
        }
        if let Some(d) = &self.item_drag
            && d.to.0 == track
            && let Some(v) = self.items.get(d.track).and_then(|v| v.get(d.index))
        {
            paint_item(p, lane, &self.view, v, (d.to.1, d.to.2, d.to.3), colour, true, true);
        }
    }

    /// Hit areas for a track's clips: returns their responses.
    pub(super) fn item_hits(&self, ui: &mut egui::Ui, lane: Rect, track: usize) -> Vec<(usize, Rect, egui::Response)> {
        let song = self.session.song_beats();
        let mut out = Vec::new();
        for (k, item) in self.session.tracks[track].spec.items.iter().enumerate() {
            let x0 = self.view.x(lane.left(), item.start);
            let x1 = self.view.x(lane.left(), item.end(song)).max(x0 + 3.0);
            let r = Rect::from_min_max(pos2(x0, lane.top() + 3.0), pos2(x1, lane.bottom() - 3.0));
            let hit = r.intersect(lane);
            if hit.width() <= 0.0 {
                continue;
            }
            let resp = ui.interact(hit, ui.scope_id().with(("item", track, k)), Sense::click_and_drag());
            out.push((k, r, resp));
        }
        out
    }

    /// Acts on the clips' responses: selection, the start of a drag, the menu.
    pub(super) fn item_input(
        &mut self,
        ui: &egui::Ui,
        track: usize,
        hits: Vec<(usize, Rect, egui::Response)>,
        left: f32,
        actions: &mut Vec<ItemAction>,
    ) {
        let song = self.session.song_beats();
        for (k, r, resp) in hits {
            let near = |x: f32| {
                if r.width() < EDGE * 4.0 {
                    None
                } else if x >= r.right() - EDGE {
                    Some(DragKind::Right)
                } else if x <= r.left() + EDGE {
                    Some(DragKind::Left)
                } else {
                    None
                }
            };
            if let Some(h) = resp.hover_pos()
                && self.item_drag.is_none()
            {
                if near(h.x).is_some() {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                } else {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                }
            }
            if resp.clicked() || resp.secondary_clicked() {
                actions.push(ItemAction::Select(track, k));
            }
            if resp.double_clicked() {
                actions.push(ItemAction::Open(track, k));
            }
            // from where the button went down: the drag starts a few pixels on
            if resp.drag_started_by(PointerButton::Primary)
                && let Some(p) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos())
            {
                let item = &self.session.tracks[track].spec.items[k];
                let copy = ui.input(|i| i.modifiers.command);
                let kind = near(p.x).unwrap_or(if copy { DragKind::Copy } else { DragKind::Move });
                let orig = (item.start, item.beats(song), item.offset);
                self.item_drag = Some(ItemDrag {
                    track,
                    index: k,
                    kind,
                    grab: self.view.beat(left, p.x),
                    orig,
                    clip_len: self.session.tracks[track].clips[k].length_beats(),
                    to: (track, orig.0, orig.1, orig.2),
                });
                actions.push(ItemAction::Select(track, k));
            }
            resp.context_menu(|ui| {
                if ui.button("Edit notes").clicked() {
                    actions.push(ItemAction::Open(track, k));
                }
                if ui.button("Duplicate (Ctrl+D)").clicked() {
                    actions.push(ItemAction::Duplicate(track, k));
                }
                if ui.button("Delete (Del)").clicked() {
                    actions.push(ItemAction::Delete(track, k));
                }
            });
        }
    }

    /// Follows the pointer while a clip is dragged and puts it down when the
    /// button is let go. `lanes` are the tracks' lanes as drawn.
    pub(super) fn item_drag_update(&mut self, ui: &egui::Ui, lanes: &[(usize, Rect)], left: f32) {
        let Some(d) = &self.item_drag else { return };
        let (down, pos, free) = ui.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos(), i.modifiers.shift));
        let snap = if free { None } else { self.item_snap() };
        let snap = |b: f64| match snap {
            Some(s) => (b / s).round() * s,
            None => to_ticks(b),
        };
        let min = self.item_snap().unwrap_or(0.25);
        let mut to = d.to;
        if let Some(p) = pos {
            let delta = self.view.beat(left, p.x) - d.grab;
            let (start, len, offset) = d.orig;
            match d.kind {
                DragKind::Move | DragKind::Copy => {
                    let track = lanes
                        .iter()
                        .find(|(_, r)| p.y >= r.top() && p.y < r.bottom())
                        .map(|(t, _)| *t)
                        .or_else(|| {
                            // above the first lane or below the last
                            let first = lanes.first()?;
                            let last = lanes.last()?;
                            Some(if p.y < first.1.top() { first.0 } else { last.0 })
                        })
                        .unwrap_or(d.track);
                    to = (track, snap(start + delta).max(0.0), len, offset);
                }
                DragKind::Right => {
                    let end = snap(start + len + delta).max(start + min);
                    to = (d.track, start, end - start, offset);
                }
                DragKind::Left => {
                    let s = snap(start + delta).max(0.0).min(start + len - min);
                    let off = (offset + (s - start)).rem_euclid(d.clip_len.max(1e-9));
                    to = (d.track, s, start + len - s, off);
                }
            }
        }
        if down {
            if let Some(d) = &mut self.item_drag {
                d.to = to;
            }
            return;
        }
        let d = self.item_drag.take().expect("checked above");
        let (track, start, len, offset) = d.to;
        let same = track == d.track && (start, len, offset) == d.orig;
        if same {
            return;
        }
        match d.kind {
            DragKind::Copy => {
                let item = self.session.tracks[d.track].spec.items[d.index].clone();
                let clip = self.session.tracks[d.track].clips[d.index].clone();
                let at = self.session.add_item(track, ItemSpec { start, length: Some(len), offset, ..item }, clip);
                self.item_sel = Some((track, at));
            }
            DragKind::Move if track != d.track => {
                let (item, clip) = self.session.remove_item(d.track, d.index);
                let at = self.session.add_item(track, ItemSpec { start, length: Some(len), offset, ..item }, clip);
                self.item_sel = Some((track, at));
                self.handle.mixer().select(track);
            }
            _ => self.session.place_item(track, d.index, start, len, offset),
        }
    }

    pub(super) fn item_actions(&mut self, actions: Vec<ItemAction>) {
        for a in actions {
            match a {
                ItemAction::Select(t, k) => {
                    self.item_sel = Some((t, k));
                    self.handle.mixer().select(t);
                }
                ItemAction::Open(t, k) => self.open_roll(t, k),
                ItemAction::Duplicate(t, k) => self.duplicate_item(t, k),
                ItemAction::Delete(t, k) => self.delete_item(t, k),
                ItemAction::New(t, beat) => {
                    let bar = (beat / 4.0).floor().max(0.0) * 4.0;
                    let at = self.session.add_item(
                        t,
                        ItemSpec::at(ClipSpec::None, bar, 4.0),
                        Sequence::new(Vec::new(), 4.0),
                    );
                    self.item_sel = Some((t, at));
                    self.open_roll(t, at);
                }
            }
        }
    }

    /// Puts a copy of a clip right after it.
    pub(super) fn duplicate_item(&mut self, t: usize, k: usize) {
        let song = self.session.song_beats();
        let (Some(item), Some(clip)) = (
            self.session.tracks.get(t).and_then(|tr| tr.spec.items.get(k)).cloned(),
            self.session.tracks.get(t).and_then(|tr| tr.clips.get(k)).cloned(),
        ) else {
            return;
        };
        let len = item.beats(song);
        let start = item.end(song);
        // the copy replaces whatever was under it, so duplicating twice
        // doesn't stack two copies on the same beats
        self.session.clear_range(t, start, start + len);
        let at = self.session.add_item(t, ItemSpec { start, length: Some(len), ..item }, clip);
        self.item_sel = Some((t, at));
    }

    pub(super) fn delete_item(&mut self, t: usize, k: usize) {
        if self.session.tracks.get(t).is_some_and(|tr| k < tr.spec.items.len()) {
            self.session.remove_item(t, k);
            self.item_sel = None;
            if self.roll.as_ref().is_some_and(|r| r.track == t) {
                self.roll = None;
            }
        }
    }
}

/// The grid step in beats, None when the grid is off.
pub(super) fn grid_step(grid: usize) -> Option<f64> {
    match GRIDS.get(grid) {
        Some(&"1/16") => Some(0.25),
        Some(&"1/8") => Some(0.5),
        Some(&"1/4") => Some(1.0),
        _ => None,
    }
}

/// A clip from `start` for `len` beats, looping its notes from `offset`.
/// `ghost` is the one being dragged.
#[allow(clippy::too_many_arguments)]
fn paint_item(
    p: &egui::Painter,
    lane: Rect,
    view: &View,
    v: &ItemView,
    (start, len, offset): (f64, f64, f64),
    colour: Color32,
    selected: bool,
    ghost: bool,
) {
    let left = lane.left();
    let x0 = view.x(left, start);
    let x1 = view.x(left, start + len);
    if x1 < lane.left() || x0 > lane.right() {
        return;
    }
    let block = Rect::from_min_max(pos2(x0 + 0.5, lane.top() + 3.0), pos2(x1 - 0.5, lane.bottom() - 3.0));
    if block.width() < 2.0 {
        p.rect_filled(block.expand2(vec2(0.5, 0.0)), 0.0, colour.gamma_multiply(0.4));
        return;
    }
    let fill = if ghost {
        0.3
    } else if selected {
        0.28
    } else {
        0.18
    };
    p.rect_filled(block, 2.0, colour.gamma_multiply(fill));
    let edge = if selected { Stroke::new(1.0, theme::TEXT) } else { Stroke::new(1.0, colour.gamma_multiply(0.5)) };
    p.rect_stroke(block, 2.0, edge, StrokeKind::Inside);
    let inside = p.with_clip_rect(block.intersect(lane));
    let show_name = block.height() > 26.0 && block.width() > 30.0;
    if show_name {
        let galley = inside.layout_no_wrap(v.name.clone(), FontId::proportional(10.0), theme::TEXT);
        inside.galley(block.min + vec2(4.0, 1.0), galley, theme::TEXT);
    }
    if v.len <= 0.0 {
        return;
    }
    let area = Rect::from_min_max(
        pos2(block.left(), block.top() + if show_name { 13.0 } else { 3.0 }),
        pos2(block.right(), block.bottom() - 3.0),
    );
    let range = (v.high - v.low).max(1.0);
    let h = (area.height() / range).clamp(1.5, 4.0);
    let first = view.beat(left, lane.left()).max(start);
    let last = view.beat(left, lane.right()).min(start + len);
    let origin = start - offset.rem_euclid(v.len);
    let k0 = ((first - origin) / v.len).floor().max(0.0) as u64;
    let k1 = ((last - origin) / v.len).ceil().max(0.0) as u64;
    for k in k0..k1.min(k0 + 2000) {
        let pass = origin + k as f64 * v.len;
        if pass > start {
            // where the clip starts over
            let x = view.x(left, pass);
            inside.line_segment(
                [pos2(x, block.top()), pos2(x, block.bottom())],
                Stroke::new(1.0, colour.gamma_multiply(0.3)),
            );
        }
        for n in &v.notes {
            let (s, e) = ((pass + n.start).max(start), (pass + n.end).min(start + len));
            if e <= s {
                continue;
            }
            let nx0 = view.x(left, s);
            if nx0 > lane.right() {
                break;
            }
            let nx1 = view.x(left, e).max(nx0 + 1.5);
            if nx1 < lane.left() {
                continue;
            }
            let t = (n.key as f32 - v.low) / range;
            let y = area.bottom() - t * (area.height() - h) - h;
            let shade = 0.55 + 0.45 * n.velocity as f32 / 127.0;
            inside.rect_filled(Rect::from_min_max(pos2(nx0, y), pos2(nx1, y + h)), 0.5, colour.gamma_multiply(shade));
        }
    }
}
