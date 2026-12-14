//! The code page: notes and a synth sound written as text (see
//! [`crate::notation`] for the language).
//!
//! Ctrl+Enter (or `apply`) puts the notes in a clip and the sound in the
//! track's synth. The clip replaces the clip picked on that track, or, with
//! none picked or an `at` line, goes in at the bar given (else the
//! playhead's bar). Like the piano roll's edits, the notes are saved as a
//! MIDI file of their own next to the song, so the clip it replaces stays
//! as it was. `from clip` writes the picked clip (and the track's sound)
//! back as code.

use std::sync::Arc;

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{FontId, Galley, Stroke, TextBuffer};

use super::*;
use crate::midi_out::{self, MidiPart};
use crate::notation::{self, Problem, Script};
use crate::project::{self, ClipSpec, ItemSpec};

const STARTER: &str = "\
# notes and a sound as code; Ctrl+Enter puts them in
# track bass         which track (else the one picked)
# at 5               the bar it starts at (else the playhead's bar)
# preset moog-bass   start from a preset, then turn knobs:
# cutoff = 800
# save preset my-bass

v100 c3/8 c3 eb3 r g3/2 | (c3/8 g2)x2 [c4 eb4 g4]/2 |
";

const HELP: &str = "c4 middle C, eb2 f#3 · /4 quarter, /8 eighth, /4. dotted, /12 triplet · r rest · \
                    [c3 e3 g3] chord · ( … )x2 repeat · v90 how hard · | bar line · # comment";

pub(super) struct CodeState {
    pub(super) text: String,
    problems: Vec<Problem>,
    /// The text the problems were found in.
    checked: Option<String>,
    /// The text before `from clip` replaced it, to go back to.
    previous: Option<String>,
}

impl Default for CodeState {
    fn default() -> Self {
        CodeState { text: STARTER.to_string(), problems: Vec::new(), checked: None, previous: None }
    }
}

/// What applying would do, in a few words for the bar over the editor.
enum Target {
    Replace { track: usize, item: usize },
    New { track: usize, bar: u32 },
    SoundOnly { track: usize },
    Nothing,
}

impl App {
    pub(super) fn code_page(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.code.checked.as_deref() != Some(self.code.text.as_str()) {
            self.code.problems = notation::parse(&self.code.text).1;
            self.code.checked = Some(self.code.text.clone());
        }
        let errors = notation::has_errors(&self.code.problems);
        let mut apply = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        let mut from_clip = false;
        let mut back = false;
        let mut open_roll = false;

        ui.horizontal(|ui| {
            let hint = "Ctrl+Enter: the notes into a clip, the sound into the track's synth";
            apply |= ui
                .add_enabled(!errors, egui::Button::new("apply"))
                .on_hover_text(hint)
                .on_disabled_hover_text("Fix the lines marked in red first")
                .clicked();
            from_clip = ui.button("from clip").on_hover_text("Write the picked clip and its track's sound as code").clicked();
            if self.code.previous.is_some() {
                back = ui.button("back").on_hover_text("The code as it was before `from clip`").clicked();
            }
            open_roll = ui.button("piano roll").on_hover_text("Show the picked clip in the piano roll").clicked();
            ui.add_space(12.0);
            let target = self.code_target();
            ui.label(egui::RichText::new(self.target_text(&target)).color(theme::DIM));
        });
        ui.label(egui::RichText::new(HELP).color(theme::DIM).small());
        ui.add_space(4.0);

        let problems_h = if self.code.problems.is_empty() {
            0.0
        } else {
            (self.code.problems.len().min(6) as f32) * 18.0 + 8.0
        };
        let editor_h = (ui.available_height() - problems_h).max(80.0);
        let problems = self.code.problems.clone();
        let mut layouter = |ui: &egui::Ui, text: &dyn TextBuffer, wrap: f32| -> Arc<Galley> {
            let mut job = highlight(text.as_str(), &problems);
            job.wrap.max_width = wrap;
            ui.painter().layout_job(job)
        };
        let mut clip_action = None;
        egui::ScrollArea::vertical().id_salt("code").max_height(editor_h).auto_shrink([false, false]).show(ui, |ui| {
            let r = ui.add_sized(
                [ui.available_width(), editor_h],
                egui::TextEdit::multiline(&mut self.code.text)
                    .id_salt("code-editor")
                    .code_editor()
                    .lock_focus(true)
                    .desired_width(f32::INFINITY)
                    .layouter(&mut layouter),
            );
            r.context_menu(|ui| {
                for (label, action) in [
                    ("Cut", ClipAction::Cut),
                    ("Copy", ClipAction::Copy),
                    ("Paste", ClipAction::Paste),
                    ("Select all", ClipAction::SelectAll),
                ] {
                    if ui.button(label).clicked() {
                        clip_action = Some((r.id, action));
                        ui.close();
                    }
                }
            });
        });
        if let Some((id, action)) = clip_action {
            editor_clipboard(&ctx, id, action, self.code.text.chars().count());
        }
        if !self.code.problems.is_empty() {
            ui.add_space(4.0);
            egui::ScrollArea::vertical().id_salt("code-problems").max_height(problems_h).show(ui, |ui| {
                for p in &self.code.problems {
                    let color = if p.warning { theme::SOLO } else { theme::REC };
                    ui.label(egui::RichText::new(format!("line {}: {}", p.line, p.message)).color(color).monospace());
                }
            });
        }

        if back && let Some(prev) = self.code.previous.take() {
            self.code.text = prev;
        }
        if from_clip {
            self.code_from_clip();
        }
        if apply && errors {
            self.say("the code has mistakes (marked in red); fix them, then apply");
        } else if apply {
            self.apply_code();
        }
        if open_roll {
            self.open_roll_for_selection();
        }
    }

    /// The track the code is for: its `track` line, else the picked one.
    fn code_track(&self, script: &Script) -> Result<usize, Problem> {
        match &script.track {
            Some((name, line)) => self.session.find(name).ok_or_else(|| {
                let names: Vec<&str> = self.session.tracks.iter().map(|t| t.spec.name.as_str()).collect();
                Problem::on_line(*line, format!("no track {name:?}; there are {}", names.join(", ")))
            }),
            None => Ok(self.handle.mixer().selected().min(self.session.tracks.len().saturating_sub(1))),
        }
    }

    fn code_target(&self) -> Target {
        let (script, problems) = notation::parse(&self.code.text);
        if notation::has_errors(&problems) || self.session.tracks.is_empty() {
            return Target::Nothing;
        }
        let Ok(track) = self.code_track(&script) else { return Target::Nothing };
        if !script.has_notes {
            return if script.uses_synth() { Target::SoundOnly { track } } else { Target::Nothing };
        }
        match (script.at_bar, self.item_sel) {
            (None, Some((t, i))) if t == track && i < self.session.tracks[t].spec.items.len() => {
                Target::Replace { track, item: i }
            }
            (Some((bar, _)), _) => Target::New { track, bar },
            _ => Target::New { track, bar: self.playhead_bar() },
        }
    }

    fn target_text(&self, target: &Target) -> String {
        let name = |t: usize| self.session.tracks.get(t).map_or("?", |t| t.spec.name.as_str()).to_string();
        let bar_of = |beat: f64| (beat / notation::BAR).floor() as u64 + 1;
        match target {
            Target::Replace { track, item } => {
                let start = self.session.tracks[*track].spec.items[*item].start;
                format!("on {}: replaces the clip at bar {}", name(*track), bar_of(start))
            }
            Target::New { track, bar } if self.item_sel.is_none() => format!(
                "on {}: a new clip at bar {bar} (pick a clip on arrange to replace it instead)",
                name(*track)
            ),
            Target::New { track, bar } => format!("on {}: a new clip at bar {bar}", name(*track)),
            Target::SoundOnly { track } => format!("on {}: the sound only", name(*track)),
            Target::Nothing => String::new(),
        }
    }

    fn playhead_bar(&self) -> u32 {
        (self.handle.status().position_beats() / notation::BAR).floor().max(0.0) as u32 + 1
    }

    /// Puts the code in: the notes as a clip, then the sound. Nothing is
    /// changed when a line is wrong.
    fn apply_code(&mut self) {
        let text = self.code.text.clone();
        let (script, mut problems) = notation::parse(&text);
        self.code.checked = Some(text);
        let fail = |app: &mut App, mut problems: Vec<Problem>, p: Problem| {
            problems.push(p);
            problems.sort_by_key(|p| (p.line, p.col));
            app.code.problems = problems;
        };
        if notation::has_errors(&problems) {
            self.code.problems = problems;
            return;
        }
        if self.session.tracks.is_empty() {
            self.say("there are no tracks to put the notes on");
            return;
        }
        let track = match self.code_track(&script) {
            Ok(t) => t,
            Err(p) => return fail(self, problems, p),
        };
        let dir = project::presets_dir();
        let params = self.session.tracks[track].params.clone();
        if script.uses_synth() {
            if params.is_none() {
                let t = &self.session.tracks[track];
                let p = Problem::on_line(
                    script.sound_line(),
                    format!("{} plays {}, which has no synth sound to set", t.spec.name, t.instrument_name),
                );
                return fail(self, problems, p);
            }
            if let Err(p) = notation::preset_base(&script, &dir) {
                return fail(self, problems, p);
            }
        }
        if script.has_notes && !self.place_code_clip(track, &script) {
            self.code.problems = problems;
            return;
        }
        if let Some(params) = params.filter(|_| script.uses_synth()) {
            match notation::apply_sound(&script, &params, &dir) {
                Ok((said, more)) => {
                    for line in said {
                        self.say(line);
                    }
                    let shown = script.saves.last().map(|s| s.0.clone()).or_else(|| script.preset.as_ref().map(|p| p.0.clone()));
                    if let (Some(name), Some(slot)) = (shown, self.presets.get_mut(track)) {
                        *slot = Some(name);
                    }
                    problems.extend(more);
                }
                Err(p) => problems.push(p),
            }
            let name = self.session.tracks[track].spec.name.clone();
            self.say(format!("{name}: sound set from the code"));
        }
        problems.sort_by_key(|p| (p.line, p.col));
        self.code.problems = problems;
    }

    /// Saves the code's notes as a MIDI file and puts them on the track.
    fn place_code_clip(&mut self, track: usize, script: &Script) -> bool {
        let len = script.length;
        let name = self.session.tracks[track].spec.name.clone();
        let replace = match (script.at_bar, self.item_sel) {
            (None, Some((t, i))) if t == track && i < self.session.tracks[t].spec.items.len() => Some(i),
            _ => None,
        };
        let channel = replace
            .and_then(|i| self.session.tracks[track].clips[i].events().iter().find(|e| e.data[0] & 0xF0 == 0x90))
            .map_or(0, |e| e.data[0] & 0x0F);
        let clip = notation::to_sequence(&script.notes, len, channel);
        let file = control::clip_file(self.studio.dir(), &name, "code");
        let bytes = midi_out::write_smf(&[MidiPart { name: &name, clip: &clip }], self.handle.status().tempo(), len);
        if let Err(e) = std::fs::write(&file, bytes) {
            self.say(format!("cannot save the notes to {}: {e}", file.display()));
            return false;
        }
        let start = match (replace, script.at_bar) {
            (Some(i), _) => {
                let start = self.session.tracks[track].spec.items[i].start;
                self.session.remove_item(track, i);
                start
            }
            (None, Some((bar, _))) => (bar - 1) as f64 * notation::BAR,
            (None, None) => (self.playhead_bar() - 1) as f64 * notation::BAR,
        };
        // the new clip takes the place of whatever was under it
        self.session.clear_range(track, start, start + len);
        let spec = ClipSpec::Midi { path: file.clone(), part: None };
        let at = self.session.add_item(track, ItemSpec::at(spec, start, len), clip);
        if self.roll.as_ref().is_some_and(|r| r.track == track) {
            self.roll = None;
        }
        self.item_sel = Some((track, at));
        self.handle.mixer().select(track);
        let bars = (len / notation::BAR).round() as u64;
        let what = if replace.is_some() { "replaced the clip" } else { "a new clip" };
        self.say(format!(
            "{name}: {what} at bar {}, {} notes over {bars} bar{} ({})",
            (start / notation::BAR).round() as u64 + 1,
            script.notes.len(),
            if bars == 1 { "" } else { "s" },
            file.file_name().map_or(String::new(), |f| f.to_string_lossy().into_owned()),
        ));
        true
    }

    /// Writes the picked clip, and the track's sound, as code.
    fn code_from_clip(&mut self) {
        let Some((t, i)) = self.item_sel.filter(|(t, i)| self.session.tracks.get(*t).is_some_and(|tr| *i < tr.clips.len()))
        else {
            self.say("pick a clip on the arrange page first");
            return;
        };
        let track = &self.session.tracks[t];
        let clip = &track.clips[i];
        let written = notation::from_clip(clip, clip.length_beats());
        let start = track.spec.items[i].start;
        let mut code = format!(
            "# {}: the clip at bar {}\ntrack {}\n",
            track.spec.name,
            (start / notation::BAR).floor() as u64 + 1,
            track.spec.name
        );
        if let Some(params) = &track.params {
            code.push_str(&notation::sound_code(params));
        }
        code.push('\n');
        code.push_str(&written.code);
        let changed = written.changed;
        if self.code.text != code {
            self.code.previous = Some(std::mem::replace(&mut self.code.text, code));
        }
        if changed > 0 {
            self.say(format!(
                "{changed} note{} moved to the nearest 1/24 beat or cut short where the next notes start; \
                 the code holds one line of notes and chords at a time",
                if changed == 1 { " was" } else { "s were" }
            ));
        }
    }
}

#[derive(Clone, Copy)]
enum ClipAction {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// The editor's right-click menu. The click on the menu may take the focus,
/// so the editor gets it back first; cut, copy and paste then reach it as
/// clipboard events on the next frame, the same way the keys do.
fn editor_clipboard(ctx: &egui::Context, id: egui::Id, action: ClipAction, chars: usize) {
    ctx.memory_mut(|m| m.request_focus(id));
    let cmd = match action {
        ClipAction::Cut => egui::ViewportCommand::RequestCut,
        ClipAction::Copy => egui::ViewportCommand::RequestCopy,
        ClipAction::Paste => egui::ViewportCommand::RequestPaste,
        ClipAction::SelectAll => {
            use eframe::egui::text::{CCursor, CCursorRange};
            if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
                state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(chars))));
                state.store(ctx, id);
            }
            return;
        }
    };
    ctx.send_viewport_cmd(cmd);
}

/// Colours for the code: comments dim, the setting words and knob names in
/// the accent colour, and wrong places underlined.
fn highlight(text: &str, problems: &[Problem]) -> LayoutJob {
    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        Plain,
        Comment,
        Keyword,
        Mark,
    }
    let font = FontId::monospace(13.0);
    let mut job = LayoutJob::default();
    for (n, line) in text.split_inclusive('\n').enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let mut kinds = vec![Kind::Plain; chars.len()];
        // comments: a # that starts a word
        let mut prev_space = true;
        let mut comment_at = chars.len();
        for (i, c) in chars.iter().enumerate() {
            if *c == '#' && prev_space {
                comment_at = i;
                break;
            }
            prev_space = c.is_whitespace();
        }
        kinds[comment_at..].iter_mut().for_each(|k| *k = Kind::Comment);
        let code: String = chars[..comment_at].iter().collect();
        let lead = code.len() - code.trim_start().len();
        let first_len = code.trim_start().find(char::is_whitespace).unwrap_or(code.trim_start().len());
        let first = code.trim_start()[..first_len].to_ascii_lowercase();
        let lead_chars = code[..lead].chars().count();
        if matches!(first.as_str(), "track" | "at" | "preset" | "save") {
            let n = code.trim_start()[..first_len].chars().count();
            kinds[lead_chars..lead_chars + n].iter_mut().for_each(|k| *k = Kind::Keyword);
        } else if let Some(eq) = chars[..comment_at].iter().position(|c| *c == '=') {
            kinds[lead_chars..eq].iter_mut().for_each(|k| *k = Kind::Keyword);
        } else {
            for (i, c) in chars[..comment_at].iter().enumerate() {
                if matches!(c, '|' | '(' | ')' | '[' | ']') {
                    kinds[i] = Kind::Mark;
                }
            }
        }
        let marks: Vec<&Problem> = problems.iter().filter(|p| p.line == n + 1).collect();
        let underline = |i: usize| -> Option<bool> {
            marks.iter().find(|p| i >= p.col && i < p.col + p.len).map(|p| p.warning)
        };
        let mut i = 0;
        while i < chars.len() {
            let (k, u) = (kinds[i], underline(i));
            let mut j = i + 1;
            while j < chars.len() && kinds[j] == k && underline(j) == u {
                j += 1;
            }
            let color = match k {
                Kind::Plain => theme::TEXT,
                Kind::Comment => theme::DIM,
                Kind::Keyword => theme::ACCENT,
                Kind::Mark => theme::DIM,
            };
            let mut format = TextFormat::simple(font.clone(), color);
            if let Some(warning) = u {
                format.underline = Stroke::new(1.5, if warning { theme::SOLO } else { theme::REC });
            }
            let piece: String = chars[i..j].iter().collect();
            job.append(&piece, 0.0, format);
            i = j;
        }
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_starter_code_is_good() {
        let (s, p) = notation::parse(STARTER);
        assert!(p.is_empty(), "{p:?}");
        assert!(s.has_notes && !s.uses_synth() && s.track.is_none());
    }

    #[test]
    fn highlighting_keeps_the_text() {
        let text = "track bass # x\ncutoff = 800\nc#4 [c4 e4]/2 r/4 | h4\n";
        let (_, p) = notation::parse(text);
        let job = highlight(text, &p);
        assert_eq!(job.text, text);
        // the wrong note is underlined
        let under: Vec<String> = job
            .sections
            .iter()
            .filter(|s| s.format.underline.width > 0.0)
            .map(|s| job.text[s.byte_range.start.0..s.byte_range.end.0].to_string())
            .collect();
        assert_eq!(under, vec!["h4".to_string()]);
    }
}
