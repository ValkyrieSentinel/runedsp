//! Notes and a synth sound written as text, for the code page.
//!
//! ```text
//! # bass for the verse
//! track bass          # which track (else the selected one)
//! at 5                # the bar the clip starts at (else the playhead's bar)
//! preset moog-bass    # start from a preset (else from the sound as it is)
//! cutoff = 800        # any synth parameter, as on the synth page
//! save preset my-bass # keep the sound under a name
//!
//! v100 c2/8 c2 eb2 r g2/2 | (c2/8 g1)x2 [c3 eb3 g3]/2
//! ```
//!
//! A note is its name and octave (`c4` is middle C, `eb2`, `f#3`), then its
//! length after a slash: `/1` a whole bar, `/4` a quarter, `/8` an eighth,
//! `/12` an eighth triplet; a dot makes it half as long again (`/4.`). With
//! no length a note is as long as the one before it (a quarter at first).
//! `r` is a rest, `[c3 eb3 g3]` a chord, `( ... )x2` plays what is inside
//! twice, `v80` sets how hard the notes after it are played (1 to 127, 100
//! at first), and `|` is a bar line: nothing changes, but if a bar there is
//! not 4 beats a warning says so. `#` starts a comment (a `#` inside a word,
//! as in `f#3`, is a sharp).
//!
//! [`parse`] reads the text; the window then makes a clip with
//! [`to_sequence`] and sets the sound with [`apply_sound`]. [`from_clip`]
//! goes back the other way.

use std::collections::HashSet;
use std::path::Path;

use crate::project::{self, whole_bars};
use crate::sequence::{SeqEvent, Sequence};
use crate::synth_params::{PARAMS, SynthParams, builtin_preset, index_of};

/// Beats in a bar (the DAW is 4/4).
pub const BAR: f64 = 4.0;
const DEFAULT_LEN: f64 = 1.0;
const DEFAULT_VELOCITY: u8 = 100;

/// Something wrong (or worth a look) at a place in the text.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    /// Line, from 1.
    pub line: usize,
    /// Column in characters, from 0, and how many characters.
    pub col: usize,
    pub len: usize,
    pub message: String,
    /// A warning still lets the code be applied; an error doesn't.
    pub warning: bool,
}

impl Problem {
    fn error(at: Pos, message: impl Into<String>) -> Self {
        Self { line: at.line, col: at.col, len: at.len.max(1), message: message.into(), warning: false }
    }

    fn warning(at: Pos, message: impl Into<String>) -> Self {
        Self { warning: true, ..Self::error(at, message) }
    }

    /// An error about a whole line (from 1).
    pub fn on_line(line: usize, message: impl Into<String>) -> Self {
        Self::error(Pos::line(line), message)
    }
}

/// A note, in beats from the start of the clip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CodeNote {
    pub start: f64,
    pub len: f64,
    pub key: u8,
    pub velocity: u8,
}

/// What a piece of code asks for. Line numbers (from 1) are kept so the
/// window can point at the line a later check refuses.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Script {
    pub track: Option<(String, usize)>,
    /// The bar the clip starts at, from 1.
    pub at_bar: Option<(u32, usize)>,
    pub preset: Option<(String, usize)>,
    /// (parameter index, value, line).
    pub params: Vec<(usize, f32, usize)>,
    pub saves: Vec<(String, usize)>,
    /// True when there are notes or rests: then the code makes a clip.
    pub has_notes: bool,
    pub notes: Vec<CodeNote>,
    /// The clip's length: the notes rounded up to whole bars.
    pub length: f64,
}

impl Script {
    /// True when the code changes the synth's sound.
    pub fn has_sound(&self) -> bool {
        self.preset.is_some() || !self.params.is_empty()
    }

    /// True when the code sets or saves the synth's sound.
    pub fn uses_synth(&self) -> bool {
        self.has_sound() || !self.saves.is_empty()
    }

    /// The first line about the sound, to point at.
    pub fn sound_line(&self) -> usize {
        let p = self.preset.as_ref().map(|p| p.1);
        let q = self.params.first().map(|p| p.2);
        let r = self.saves.first().map(|s| s.1);
        p.into_iter().chain(q).chain(r).min().unwrap_or(1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pos {
    line: usize,
    col: usize,
    len: usize,
}

impl Pos {
    fn line(line: usize) -> Self {
        Pos { line, col: 0, len: 1 }
    }
}

/// Reads the code. Returns what it asks for and the problems found; with
/// any error among them nothing should be applied.
pub fn parse(text: &str) -> (Script, Vec<Problem>) {
    let mut script = Script::default();
    let mut problems = Vec::new();
    let mut tokens = Vec::new();

    for (n, raw) in text.lines().enumerate() {
        let line_no = n + 1;
        let chars: Vec<char> = strip_comment(raw).chars().collect();
        let start = chars.iter().position(|c| !c.is_whitespace());
        let Some(start) = start else { continue };
        let body: String = chars[start..].iter().collect();
        let body = body.trim_end();
        let word_end = body.find(char::is_whitespace).unwrap_or(body.len());
        let first = body[..word_end].to_ascii_lowercase();
        let rest = body[word_end..].trim();
        let whole = Pos { line: line_no, col: start, len: body.chars().count() };
        let first_pos = Pos { line: line_no, col: start, len: word_end.max(1) };

        match first.as_str() {
            "track" => {
                if rest.is_empty() {
                    problems.push(Problem::error(first_pos, "write the track's name or number: track bass"));
                } else {
                    script.track = Some((rest.to_string(), line_no));
                }
            }
            "at" => match rest.parse::<u32>() {
                Ok(b) if b >= 1 => script.at_bar = Some((b, line_no)),
                _ => problems.push(Problem::error(whole, "write the bar the clip starts at, from 1: at 5")),
            },
            "preset" => {
                if rest.is_empty() {
                    problems.push(Problem::error(first_pos, "write the preset's name: preset moog-bass"));
                } else {
                    script.preset = Some((rest.to_string(), line_no));
                }
            }
            "save" => {
                let name = rest
                    .strip_prefix("preset")
                    .filter(|r| r.is_empty() || r.starts_with(char::is_whitespace))
                    .map(str::trim);
                match name {
                    Some(n) if !n.is_empty() => script.saves.push((n.to_string(), line_no)),
                    _ => problems.push(Problem::error(whole, "write the name to save the sound as: save preset my-bass")),
                }
            }
            _ if body.contains('=') => {
                let (id, value) = body.split_once('=').unwrap();
                let id = id.trim();
                let id_pos = Pos { line: line_no, col: start, len: id.chars().count().max(1) };
                match index_of(id) {
                    None => problems.push(Problem::error(id_pos, unknown_param(id))),
                    Some(i) => match PARAMS[i].parse(value) {
                        Ok(v) => {
                            let raw: Option<f32> = value.trim().parse().ok();
                            if raw.is_some_and(|r| r != v) {
                                problems.push(Problem::warning(
                                    whole,
                                    format!("{id} goes from {} to {}, so it is {}", PARAMS[i].min, PARAMS[i].max, PARAMS[i].format(v)),
                                ));
                            }
                            script.params.retain(|p| p.0 != i);
                            script.params.push((i, v, line_no));
                        }
                        Err(e) => problems.push(Problem::error(whole, e)),
                    },
                }
            }
            _ => tokenize(&chars, line_no, &mut tokens),
        }
    }

    if !tokens.is_empty() {
        script.has_notes = true;
        let mut at = 0;
        let items = parse_seq(&tokens, &mut at, None, &mut problems);
        let mut play = Player {
            beat: 0.0,
            len: DEFAULT_LEN,
            velocity: DEFAULT_VELOCITY,
            notes: Vec::new(),
            last_bar: 0.0,
            warned: HashSet::new(),
        };
        play.run(&items, &mut problems);
        script.length = whole_bars(play.beat);
        script.notes = play.notes;
    }
    problems.sort_by_key(|p| (p.line, p.col));
    (script, problems)
}

/// True when any problem is an error.
pub fn has_errors(problems: &[Problem]) -> bool {
    problems.iter().any(|p| !p.warning)
}

/// A comment starts at a `#` that begins a word.
fn strip_comment(line: &str) -> &str {
    let mut prev_space = true;
    for (i, c) in line.char_indices() {
        if c == '#' && prev_space {
            return &line[..i];
        }
        prev_space = c.is_whitespace();
    }
    line
}

fn unknown_param(id: &str) -> String {
    let lower = id.to_ascii_lowercase();
    let near: Vec<&str> = PARAMS
        .iter()
        .map(|p| p.id)
        .filter(|p| !lower.is_empty() && (p.contains(lower.as_str()) || lower.contains(p)))
        .take(4)
        .collect();
    if near.is_empty() {
        format!("no synth parameter {id:?}; the synth page's knobs show their names when you point at them")
    } else {
        format!("no synth parameter {id:?}; did you mean {}?", near.join(", "))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Open,
    /// `)` and how many times, if written right after it (`)x2`).
    Close(Option<u32>),
    ChordOpen,
    /// `]` and the length written after it (`]/2`), if any.
    ChordClose(Option<String>),
    Bar,
    Word(String),
}

fn special(c: char) -> bool {
    matches!(c, '(' | ')' | '[' | ']' | '|')
}

fn tokenize(chars: &[char], line: usize, out: &mut Vec<(Tok, Pos)>) {
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        let tok = match c {
            '(' => {
                i += 1;
                Tok::Open
            }
            '[' => {
                i += 1;
                Tok::ChordOpen
            }
            '|' => {
                i += 1;
                Tok::Bar
            }
            ')' => {
                i += 1;
                if i < chars.len() && matches!(chars[i], 'x' | 'X' | '*') {
                    let mut j = i + 1;
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j > i + 1 {
                        let n: String = chars[i + 1..j].iter().collect();
                        i = j;
                        Tok::Close(n.parse().ok().or(Some(0)))
                    } else {
                        Tok::Close(None)
                    }
                } else {
                    Tok::Close(None)
                }
            }
            ']' => {
                i += 1;
                if i < chars.len() && chars[i] == '/' {
                    let s = i;
                    while i < chars.len() && !chars[i].is_whitespace() && !special(chars[i]) {
                        i += 1;
                    }
                    Tok::ChordClose(Some(chars[s..i].iter().collect()))
                } else {
                    Tok::ChordClose(None)
                }
            }
            _ => {
                while i < chars.len() && !chars[i].is_whitespace() && !special(chars[i]) {
                    i += 1;
                }
                Tok::Word(chars[start..i].iter().collect())
            }
        };
        out.push((tok, Pos { line, col: start, len: i - start }));
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Item {
    Note { key: u8, len: Option<f64> },
    Rest { len: Option<f64> },
    Velocity(u8),
    Chord { keys: Vec<u8>, len: Option<f64> },
    Repeat { body: Vec<Item>, times: u32 },
    Bar(Pos),
}

/// Reads items up to the end, or up to the `)` that closes the `(` at
/// `open` (if any).
fn parse_seq(tokens: &[(Tok, Pos)], at: &mut usize, open: Option<Pos>, problems: &mut Vec<Problem>) -> Vec<Item> {
    let mut items = Vec::new();
    while *at < tokens.len() {
        let (tok, pos) = &tokens[*at];
        *at += 1;
        match tok {
            Tok::Open => {
                let body = parse_seq(tokens, at, Some(*pos), problems);
                // the closing token sits just before `at` (if there was one)
                let times = match tokens.get(*at - 1) {
                    Some((Tok::Close(t), close)) => match t {
                        Some(n) if *n >= 1 => *n,
                        Some(_) => {
                            problems.push(Problem::error(*close, "repeat it at least once: )x2"));
                            1
                        }
                        None => match tokens.get(*at) {
                            Some((Tok::Word(w), wp)) if is_times(w) => {
                                *at += 1;
                                times_of(w).unwrap_or_else(|| {
                                    problems.push(Problem::error(*wp, "repeat it at least once: )x2"));
                                    1
                                })
                            }
                            _ => {
                                problems.push(Problem::error(*close, "write how many times after the bracket: )x2"));
                                1
                            }
                        },
                    },
                    _ => 1, // unclosed; already reported
                };
                items.push(Item::Repeat { body, times });
            }
            Tok::Close(_) => {
                if open.is_some() {
                    return items;
                }
                problems.push(Problem::error(*pos, "this ) has no ( before it"));
            }
            Tok::ChordOpen => {
                let mut keys = Vec::new();
                let mut len = None;
                let mut closed = false;
                while *at < tokens.len() {
                    let (t, p) = &tokens[*at];
                    *at += 1;
                    match t {
                        Tok::ChordClose(l) => {
                            if let Some(l) = l {
                                len = length(l, *p, problems);
                            }
                            closed = true;
                            break;
                        }
                        Tok::Word(w) => match note(w) {
                            Ok((key, None)) => keys.push(key),
                            Ok((_, Some(_))) => {
                                problems.push(Problem::error(*p, "in a chord the length goes after ]: [c3 e3 g3]/2"))
                            }
                            Err(e) => problems.push(Problem::error(*p, e)),
                        },
                        _ => problems.push(Problem::error(*p, "a chord holds only notes: [c3 e3 g3]")),
                    }
                }
                if !closed {
                    problems.push(Problem::error(*pos, "this [ is not closed with ]"));
                }
                if keys.is_empty() && closed {
                    problems.push(Problem::error(*pos, "an empty chord: put notes in it, [c3 e3 g3]"));
                }
                items.push(Item::Chord { keys, len });
            }
            Tok::ChordClose(_) => problems.push(Problem::error(*pos, "this ] has no [ before it")),
            Tok::Bar => items.push(Item::Bar(*pos)),
            Tok::Word(w) => {
                if let Some(item) = word(w, *pos, problems) {
                    items.push(item);
                }
            }
        }
    }
    if let Some(open) = open {
        problems.push(Problem::error(open, "this ( is not closed: ( c2 g1 )x2"));
    }
    items
}

fn is_times(w: &str) -> bool {
    let mut c = w.chars();
    matches!(c.next(), Some('x' | 'X' | '*')) && w.len() > 1 && w[1..].chars().all(|c| c.is_ascii_digit())
}

fn times_of(w: &str) -> Option<u32> {
    w[1..].parse().ok().filter(|n| *n >= 1)
}

fn word(w: &str, pos: Pos, problems: &mut Vec<Problem>) -> Option<Item> {
    let lower = w.to_ascii_lowercase();
    if let Some(v) = lower.strip_prefix('v')
        && !v.is_empty()
        && v.chars().all(|c| c.is_ascii_digit())
    {
        return match v.parse::<u8>() {
            Ok(n @ 1..=127) => Some(Item::Velocity(n)),
            _ => {
                problems.push(Problem::error(pos, "how hard goes from v1 to v127"));
                None
            }
        };
    }
    if lower == "r" || lower.starts_with("r/") {
        let len = match lower.strip_prefix('r').filter(|s| !s.is_empty()) {
            Some(d) => length(d, pos, problems),
            None => None,
        };
        return Some(Item::Rest { len });
    }
    if is_times(w) {
        problems.push(Problem::error(pos, "a repeat needs brackets: (c2 g1)x2"));
        return None;
    }
    match note(w) {
        Ok((key, len)) => {
            let len = match len {
                Some(d) => length(&d, pos, problems),
                None => None,
            };
            Some(Item::Note { key, len })
        }
        Err(e) => {
            problems.push(Problem::error(pos, e));
            None
        }
    }
}

/// A note name with its octave, and the length text after it if any.
/// `c4` is 60, middle C.
fn note(w: &str) -> Result<(u8, Option<String>), String> {
    let (name, len) = match w.find('/') {
        Some(i) => (&w[..i], Some(w[i..].to_string())),
        None => (w, None),
    };
    let lower = name.to_ascii_lowercase();
    let mut chars = lower.chars().peekable();
    let pc: i32 = match chars.next() {
        Some('c') => 0,
        Some('d') => 2,
        Some('e') => 4,
        Some('f') => 5,
        Some('g') => 7,
        Some('a') => 9,
        Some('b') => 11,
        _ => {
            return Err(format!(
                "{w:?} isn't a note: write c3, eb2 or f#4, r for a rest, v90 for how hard"
            ));
        }
    };
    let mut shift = 0;
    while let Some(&c) = chars.peek() {
        match c {
            '#' => shift += 1,
            'b' => shift -= 1,
            _ => break,
        }
        chars.next();
    }
    let octave: String = chars.collect();
    if octave.is_empty() {
        return Err(format!("write the octave after the note: {}3", name));
    }
    let octave: i32 = octave
        .parse()
        .map_err(|_| format!("{w:?} isn't a note: write c3, eb2 or f#4"))?;
    let key = (octave + 1) * 12 + pc + shift;
    if !(0..=127).contains(&key) {
        return Err(format!("{name} is out of range: notes go from c-1 to g9"));
    }
    Ok((key as u8, len))
}

/// A length such as `/8` or `/4.`, in beats.
fn length(text: &str, pos: Pos, problems: &mut Vec<Problem>) -> Option<f64> {
    let bad = |problems: &mut Vec<Problem>| {
        problems.push(Problem::error(pos, "a length is / and a number: /4 a quarter, /8 an eighth, /4. a dotted quarter"));
        None
    };
    let Some(rest) = text.strip_prefix('/') else { return bad(problems) };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let dots = &rest[digits.len()..];
    if digits.is_empty() || !dots.chars().all(|c| c == '.') || dots.len() > 3 {
        return bad(problems);
    }
    let n: u32 = match digits.parse() {
        Ok(n @ 1..=128) => n,
        _ => {
            problems.push(Problem::error(pos, "the number after / goes from 1 (a whole bar) to 128"));
            return None;
        }
    };
    let base = BAR / n as f64;
    let mut len = base;
    let mut add = base;
    for _ in 0..dots.len() {
        add /= 2.0;
        len += add;
    }
    Some(len)
}

struct Player {
    beat: f64,
    len: f64,
    velocity: u8,
    notes: Vec<CodeNote>,
    /// Where the last bar line was.
    last_bar: f64,
    /// Bar lines already warned about (a repeat plays them again).
    warned: HashSet<(usize, usize)>,
}

impl Player {
    fn run(&mut self, items: &[Item], problems: &mut Vec<Problem>) {
        for item in items {
            match item {
                Item::Note { key, len } => {
                    let len = self.take(*len);
                    self.notes.push(CodeNote { start: self.beat, len, key: *key, velocity: self.velocity });
                    self.beat += len;
                }
                Item::Rest { len } => self.beat += self.take(*len),
                Item::Velocity(v) => self.velocity = *v,
                Item::Chord { keys, len } => {
                    let len = self.take(*len);
                    for k in keys {
                        self.notes.push(CodeNote { start: self.beat, len, key: *k, velocity: self.velocity });
                    }
                    self.beat += len;
                }
                Item::Repeat { body, times } => {
                    for _ in 0..*times {
                        self.run(body, problems);
                    }
                }
                Item::Bar(pos) => {
                    let span = self.beat - self.last_bar;
                    let into = span.rem_euclid(BAR);
                    if into.min(BAR - into) > 1e-6 && self.warned.insert((pos.line, pos.col)) {
                        problems.push(Problem::warning(
                            *pos,
                            format!("the bar before this line is {} beats; a bar is 4", trim(span)),
                        ));
                    }
                    self.last_bar = self.beat;
                }
            }
        }
    }

    fn take(&mut self, len: Option<f64>) -> f64 {
        if let Some(l) = len {
            self.len = l;
        }
        self.len
    }
}

fn trim(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The notes as a clip on `channel`.
pub fn to_sequence(notes: &[CodeNote], length: f64, channel: u8) -> Sequence {
    let ch = channel & 0x0F;
    let mut events = Vec::with_capacity(notes.len() * 2);
    for n in notes {
        events.push(SeqEvent { beat: n.start, data: [0x90 | ch, n.key, n.velocity.max(1)] });
        events.push(SeqEvent { beat: n.start + n.len, data: [0x80 | ch, n.key, 0] });
    }
    Sequence::new(events, length)
}

/// Checks that the preset the code starts from exists, so nothing is
/// changed before an error is found. Returns its text.
pub fn preset_base(script: &Script, dir: &Path) -> Result<Option<String>, Problem> {
    let Some((name, line)) = &script.preset else { return Ok(None) };
    if let Some(t) = builtin_preset(name) {
        return Ok(Some(t.to_string()));
    }
    let file = project::preset_path(dir, name);
    std::fs::read_to_string(&file).map(Some).map_err(|_| {
        let mut known: Vec<String> = crate::synth_params::BUILTIN_PRESETS.iter().map(|(n, _)| n.to_string()).collect();
        known.extend(project::saved_presets(dir));
        Problem::error(Pos::line(*line), format!("no preset {name:?}; there are {}", known.join(", ")))
    })
}

/// Sets the sound the code asks for: the preset (if any) and then its
/// parameters. Saves it under each `save preset` name. Returns what to tell
/// the user, and the problems (a name that can't be saved).
pub fn apply_sound(script: &Script, params: &SynthParams, dir: &Path) -> Result<(Vec<String>, Vec<Problem>), Problem> {
    let base = preset_base(script, dir)?;
    let mut said = Vec::new();
    let mut problems = Vec::new();
    match base {
        Some(base) => {
            // the preset, then the lines: everything else back to the preset's values
            let mut text = base;
            for (i, v, _) in &script.params {
                text.push_str(&format!("\n{} = {}", PARAMS[*i].id, PARAMS[*i].format(*v)));
            }
            for w in params.load_preset(&text) {
                said.push(format!("preset {}: {w}", script.preset.as_ref().map_or("", |p| p.0.as_str())));
            }
        }
        None => {
            for (i, v, _) in &script.params {
                params.set(*i, *v);
            }
        }
    }
    for (name, line) in &script.saves {
        match project::save_preset(params, dir, name) {
            Ok(file) => said.push(format!("saved the sound as {} ({})", file.file_stem().map_or(name.clone(), |s| s.to_string_lossy().into_owned()), file.display())),
            Err(e) => problems.push(Problem::error(Pos::line(*line), e)),
        }
    }
    Ok((said, problems))
}

/// A note in a clip, read back for [`from_clip`].
#[derive(Debug, Clone, Copy, PartialEq)]
struct Held {
    start: f64,
    end: f64,
    key: u8,
    velocity: u8,
}

fn notes_of(clip: &Sequence) -> Vec<Held> {
    let mut open: Vec<(u8, f64, u8)> = Vec::new();
    let mut out = Vec::new();
    for e in clip.events() {
        let status = e.data[0] & 0xF0;
        let (key, vel) = (e.data[1], e.data[2]);
        if status == 0x90 && vel > 0 {
            open.push((key, e.beat, vel));
        } else if (status == 0x80 || (status == 0x90 && vel == 0))
            && let Some(i) = open.iter().position(|o| o.0 == key)
        {
            let (k, s, v) = open.remove(i);
            out.push(Held { start: s, end: e.beat, key: k, velocity: v });
        }
    }
    for (k, s, v) in open {
        out.push(Held { start: s, end: clip.length_beats(), key: k, velocity: v });
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.key.cmp(&b.key)));
    out
}

/// Time in [`from_clip`] is counted in 1/24 of a beat: that holds 32nds,
/// and eighth and sixteenth triplets.
const UNITS: i64 = 24;
const WHOLE: i64 = UNITS * 4;

/// The lengths that can be written, longest first: (units, text).
fn lengths() -> Vec<(i64, String)> {
    let mut v: Vec<(i64, String)> = Vec::new();
    for n in [1i64, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 96] {
        if WHOLE % n == 0 {
            v.push((WHOLE / n, format!("/{n}")));
        }
        if (WHOLE * 3) % (n * 2) == 0 && n > 1 {
            let u = WHOLE * 3 / (n * 2);
            if !v.iter().any(|(x, _)| *x == u) {
                v.push((u, format!("/{n}.")));
            }
        }
    }
    v.sort_by_key(|x| std::cmp::Reverse(x.0));
    v
}

/// What [`from_clip`] wrote, and how many notes it had to change to fit
/// the notation (moved to the grid, or cut short where they overlap the
/// next notes).
pub struct Written {
    pub code: String,
    pub changed: usize,
}

/// Writes a clip's notes as code, one bar a line. The code only holds one
/// line of notes and chords at a time, so a note still sounding when the
/// next starts is cut short there.
pub fn from_clip(clip: &Sequence, length: f64) -> Written {
    let table = lengths();
    let held = notes_of(clip);
    let q = |b: f64| (b * UNITS as f64).round() as i64;
    let end = q(whole_bars(length));
    let mut changed = 0;

    // notes starting together make a chord
    let mut groups: Vec<(i64, Vec<Held>)> = Vec::new();
    for n in held {
        let s = q(n.start);
        if (s as f64 - n.start * UNITS as f64).abs() > 0.01 {
            changed += 1;
        }
        if s >= end {
            continue;
        }
        match groups.last_mut() {
            Some((gs, g)) if *gs == s => g.push(n),
            _ => groups.push((s, vec![n])),
        }
    }

    let mut out = String::new();
    let mut line: Vec<String> = Vec::new();
    let mut cursor = 0i64;
    let mut cur_len = UNITS; // a quarter, as the parser starts
    let mut cur_vel = DEFAULT_VELOCITY;

    let push = |tok: String, line: &mut Vec<String>| line.push(tok);
    let with_len = |name: String, u: i64, cur_len: &mut i64| -> String {
        if u == *cur_len {
            name
        } else {
            *cur_len = u;
            let text = table.iter().find(|(x, _)| *x == u).map_or("/4".to_string(), |t| t.1.clone());
            format!("{name}{text}")
        }
    };

    // rests from `cursor` to `to`, with a bar line wherever a bar ends
    let rests = |cursor: &mut i64, to: i64, line: &mut Vec<String>, out: &mut String, cur_len: &mut i64| {
        while *cursor < to {
            let bar_end = (*cursor / WHOLE + 1) * WHOLE;
            let stop = to.min(bar_end);
            while *cursor < stop {
                let gap = stop - *cursor;
                let u = table.iter().find(|(x, _)| *x <= gap).map_or(1, |t| t.0);
                let tok = with_len("r".into(), u, cur_len);
                line.push(tok);
                *cursor += u;
            }
            if *cursor == bar_end {
                line.push("|".into());
                out.push_str(&line.join(" "));
                out.push('\n');
                line.clear();
            }
        }
    };

    for gi in 0..groups.len() {
        let (start, notes) = &groups[gi];
        let start = *start;
        rests(&mut cursor, start, &mut line, &mut out, &mut cur_len);
        let next = groups.get(gi + 1).map_or(end, |g| g.0);
        let gap = next - start;
        let want = notes.iter().map(|n| q(n.end) - start).max().unwrap_or(1).max(1);
        let fit = want.min(gap);
        // a short gap after a note (a played-short step, as in an arpeggio)
        // reads better as a note held to the next one
        let fit = if gap - fit < (fit + 1) / 2 && table.iter().any(|(x, _)| *x == gap) { gap } else { fit };
        // the nearest length that can be written and fits before the next notes
        let u = table
            .iter()
            .filter(|(x, _)| *x <= fit)
            .min_by_key(|(x, _)| (fit - x).abs())
            .map_or(1, |t| t.0);
        for n in notes {
            if ((n.end - n.start) * UNITS as f64 - u as f64).abs() > 0.01 {
                changed += 1;
            }
        }
        let vel = notes.iter().map(|n| n.velocity).max().unwrap_or(DEFAULT_VELOCITY);
        if vel != cur_vel {
            push(format!("v{vel}"), &mut line);
            cur_vel = vel;
        }
        let tok = if notes.len() == 1 {
            with_len(key_name(notes[0].key), u, &mut cur_len)
        } else {
            let names: Vec<String> = notes.iter().map(|n| key_name(n.key)).collect();
            with_len(format!("[{}]", names.join(" ")), u, &mut cur_len)
        };
        push(tok, &mut line);
        cursor = start + u;
        if cursor % WHOLE == 0 {
            line.push("|".into());
            out.push_str(&line.join(" "));
            out.push('\n');
            line.clear();
        }
    }
    rests(&mut cursor, end, &mut line, &mut out, &mut cur_len);
    if !line.is_empty() {
        out.push_str(&line.join(" "));
        out.push('\n');
    }
    Written { code: out, changed }
}

/// The sound as code: `preset init` and every knob that isn't at its
/// default, so applying it gives this sound back.
pub fn sound_code(params: &SynthParams) -> String {
    let mut s = String::from("preset init\n");
    for (i, p) in PARAMS.iter().enumerate() {
        let v = params.get(i);
        if v != p.default {
            s.push_str(&format!("{} = {}\n", p.id, p.format(v)));
        }
    }
    s
}

/// A note's name as the code writes it: `c4` is middle C, sharps with `#`.
pub fn key_name(key: u8) -> String {
    const NAMES: [&str; 12] = ["c", "c#", "d", "d#", "e", "f", "f#", "g", "g#", "a", "a#", "b"];
    format!("{}{}", NAMES[key as usize % 12], key as i32 / 12 - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> Script {
        let (s, p) = parse(text);
        assert!(!has_errors(&p), "{p:?}");
        s
    }

    fn keys(s: &Script) -> Vec<(f64, f64, u8)> {
        s.notes.iter().map(|n| (n.start, n.len, n.key)).collect()
    }

    #[test]
    fn notes_and_lengths() {
        let s = ok("c4 d4/8 e4 r/2 f#3/4. bb2/16");
        assert_eq!(
            keys(&s),
            vec![(0.0, 1.0, 60), (1.0, 0.5, 62), (1.5, 0.5, 64), (4.0, 1.5, 54), (5.5, 0.25, 46)]
        );
        assert_eq!(s.length, 8.0);
        assert!(s.has_notes);
    }

    #[test]
    fn the_example_from_the_plan() {
        let (s, p) = parse(
            "# bass for the verse\ntrack bass\nat 5\npreset moog-bass\ncutoff = 800\nenv_release = 0.4\nsave preset my bass\n\n\
             v100 c2/8 c2 eb2 r g2/2 | (c2/8 g1)x2 [c3 eb3 g3]/2\n",
        );
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(s.track, Some(("bass".into(), 2)));
        assert_eq!(s.at_bar, Some((5, 3)));
        assert_eq!(s.preset, Some(("moog-bass".into(), 4)));
        assert_eq!(s.params.len(), 2);
        assert_eq!(s.saves, vec![("my bass".into(), 7)]);
        assert_eq!(s.length, 8.0);
        let k = keys(&s);
        assert_eq!(k[0], (0.0, 0.5, 36));
        assert_eq!(k[2], (1.0, 0.5, 39));
        assert_eq!(k[3], (2.0, 2.0, 43));
        assert_eq!(&k[4..8], &[(4.0, 0.5, 36), (4.5, 0.5, 31), (5.0, 0.5, 36), (5.5, 0.5, 31)]);
        assert_eq!(&k[8..], &[(6.0, 2.0, 48), (6.0, 2.0, 51), (6.0, 2.0, 55)]);
    }

    #[test]
    fn velocity_repeats_nest_and_triplets() {
        let s = ok("v60 ((c4/12)x3 d4/4)x2 v127 e4");
        assert_eq!(s.notes.len(), 9);
        assert!(s.notes[..8].iter().all(|n| n.velocity == 60));
        assert_eq!(s.notes[8].velocity, 127);
        assert!((s.notes[3].start - 1.0).abs() < 1e-9);
        assert!((s.notes[4].start - 2.0).abs() < 1e-9);
        assert!((s.notes[8].start - 4.0).abs() < 1e-9);
        // `) x2` with a space works too
        assert_eq!(ok("(c4 d4) x3").notes.len(), 6);
    }

    #[test]
    fn errors_point_at_the_word() {
        let (_, p) = parse("c4 d4\nc4 h4 c\n");
        let errs: Vec<_> = p.iter().filter(|p| !p.warning).collect();
        assert_eq!(errs.len(), 2);
        assert_eq!((errs[0].line, errs[0].col, errs[0].len), (2, 3, 2));
        assert_eq!((errs[1].line, errs[1].col), (2, 6));
        assert!(errs[1].message.contains("octave"));

        let (_, p) = parse("(c4 d4");
        assert!(has_errors(&p));
        let (_, p) = parse("(c4 d4)");
        assert!(p[0].message.contains(")x2"));
        let (_, p) = parse("[c4 e4/8]");
        assert!(p[0].message.contains("after ]"));
        let (_, p) = parse("c4/5x v200 c10 r/0");
        assert_eq!(p.iter().filter(|p| !p.warning).count(), 4, "{p:?}");
    }

    #[test]
    fn bar_lines_warn_when_a_bar_is_short() {
        let (s, p) = parse("c4 d4 e4 | f4 g4 a4 b4 |");
        assert!(!has_errors(&p));
        assert_eq!(p.len(), 1);
        assert!(p[0].warning);
        assert_eq!((p[0].line, p[0].col), (1, 9));
        assert_eq!(s.notes.len(), 7);
        // a repeat plays the bar line again; one warning is enough
        let (_, p) = parse("(c4 d4 e4 |)x3");
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn sharps_are_not_comments() {
        let s = ok("c#4 f#4 # and this is a comment\n#whole line\n");
        assert_eq!(keys(&s), vec![(0.0, 1.0, 61), (1.0, 1.0, 66)]);
    }

    #[test]
    fn parameters_are_checked() {
        let (s, p) = parse("cutoff = 800\nfilter_type = ladder\ncutof = 3\nresonance = loud\ngain = 9\n");
        assert_eq!(s.params.len(), 3);
        let errs: Vec<_> = p.iter().filter(|p| !p.warning).collect();
        assert_eq!(errs.len(), 2);
        assert!(errs[0].message.contains("cutoff"), "{}", errs[0].message);
        // out of range is set to the nearest value, with a warning
        assert!(p.iter().any(|p| p.warning && p.line == 5));
        assert!(!s.has_notes);
        assert!(s.has_sound());
    }

    #[test]
    fn the_clip_is_what_the_code_says() {
        let s = ok("v90 c4/8 [e4 g4]/2");
        let seq = to_sequence(&s.notes, s.length, 2);
        assert_eq!(seq.length_beats(), 4.0);
        let ons: Vec<_> = seq.events().iter().filter(|e| e.data[0] == 0x92).map(|e| (e.beat, e.data[1], e.data[2])).collect();
        assert_eq!(ons, vec![(0.0, 60, 90), (0.5, 64, 90), (0.5, 67, 90)]);
    }

    #[test]
    fn every_built_in_sound_reads_back_from_its_code() {
        // choices with spaces, like `lfo_sync = 2 beats`, survive the trip
        let dir = std::env::temp_dir();
        for (name, text) in crate::synth_params::BUILTIN_PRESETS {
            let a = SynthParams::new();
            a.load_preset(text);
            let b = SynthParams::new();
            apply_sound(&ok(&sound_code(&a)), &b, &dir).unwrap();
            for (i, p) in PARAMS.iter().enumerate() {
                assert_eq!(a.get(i), b.get(i), "{name}: {}", p.id);
            }
        }
        let a = SynthParams::new();
        a.set_text("lfo_sync", "2 beats").unwrap();
        let b = SynthParams::new();
        apply_sound(&ok(&sound_code(&a)), &b, &dir).unwrap();
        assert_eq!(b.get_by_id("lfo_sync"), Some(4.0));
    }

    #[test]
    fn sound_from_code_and_saved() {
        let dir = std::env::temp_dir().join(format!("mini-daw-notation-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let params = SynthParams::new();
        let cutoff = index_of("cutoff").unwrap();
        let res = index_of("ladder_resonance").unwrap();

        // no preset: only the lines change
        params.set(index_of("chorus_mix").unwrap(), 0.9);
        let s = ok("cutoff = 800");
        apply_sound(&s, &params, &dir).unwrap();
        assert_eq!(params.get(cutoff), 800.0);
        assert_eq!(params.get(index_of("chorus_mix").unwrap()), 0.9);

        // a preset first, then the lines; saved under a name
        let s = ok("preset moog-bass\ncutoff = 900\nsave preset dark bass");
        let (said, problems) = apply_sound(&s, &params, &dir).unwrap();
        assert!(problems.is_empty());
        assert!(said.iter().any(|l| l.contains("dark bass")));
        assert_eq!(params.get(cutoff), 900.0);
        assert_eq!(params.get(res), 2.2);
        assert_eq!(params.get(index_of("chorus_mix").unwrap()), 0.5);
        assert!(dir.join("dark bass.preset").exists());

        // the saved one loads by name
        let other = SynthParams::new();
        apply_sound(&ok("preset dark bass"), &other, &dir).unwrap();
        assert_eq!(other.get(cutoff), 900.0);

        // an unknown preset changes nothing
        params.set(cutoff, 123.0);
        let err = apply_sound(&ok("preset nope\ncutoff = 5000"), &params, &dir).unwrap_err();
        assert_eq!(err.line, 1);
        assert_eq!(params.get(cutoff), 123.0);

        // a built-in name can't be saved over
        let (_, problems) = apply_sound(&ok("save preset moog-bass"), &params, &dir).unwrap();
        assert_eq!(problems.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clip_to_code_and_back() {
        let text = "v100 c2/8 c2 eb2 r g2/2 |\n(c2/8 g1)x2 v80 [c3 eb3 g3]/2 |\nr/1 |\n";
        let s = ok(text);
        let seq = to_sequence(&s.notes, s.length, 0);
        let w = from_clip(&seq, s.length);
        assert_eq!(w.changed, 0);
        let back = ok(&w.code);
        assert_eq!(keys(&back), keys(&s));
        assert_eq!(back.length, s.length);
        assert_eq!(
            back.notes.iter().map(|n| n.velocity).collect::<Vec<_>>(),
            s.notes.iter().map(|n| n.velocity).collect::<Vec<_>>()
        );
        assert_eq!(w.code.lines().count(), 3, "{}", w.code);
    }

    #[test]
    fn overlapping_notes_are_cut_and_counted() {
        // a held note under two short ones
        let events = vec![
            SeqEvent { beat: 0.0, data: [0x90, 48, 100] },
            SeqEvent { beat: 4.0, data: [0x80, 48, 0] },
            SeqEvent { beat: 1.0, data: [0x90, 60, 100] },
            SeqEvent { beat: 1.5, data: [0x80, 60, 0] },
            SeqEvent { beat: 2.01, data: [0x90, 62, 100] },
            SeqEvent { beat: 2.5, data: [0x80, 62, 0] },
        ];
        let seq = Sequence::new(events, 4.0);
        let w = from_clip(&seq, 4.0);
        assert!(w.changed >= 2, "{}", w.changed);
        let back = ok(&w.code);
        assert_eq!(keys(&back)[0], (0.0, 1.0, 48));
        assert_eq!(back.length, 4.0);
    }

    #[test]
    fn short_steps_are_written_as_whole_steps() {
        // sixteenths played 0.2 beats long, as the demo arpeggio does
        let mut events = Vec::new();
        for i in 0..16 {
            let b = i as f64 * 0.25;
            events.push(SeqEvent { beat: b, data: [0x90, 57 + (i % 4) as u8 * 3, 100] });
            events.push(SeqEvent { beat: b + 0.2, data: [0x80, 57 + (i % 4) as u8 * 3, 0] });
        }
        let w = from_clip(&Sequence::new(events, 4.0), 4.0);
        assert!(!w.code.contains('r'), "{}", w.code);
        assert!(w.code.starts_with("a3/16 c4 d#4 f#4"), "{}", w.code);
        assert_eq!(w.changed, 16);
        assert_eq!(ok(&w.code).notes.len(), 16);
    }

    #[test]
    fn sound_code_gives_the_same_sound() {
        let a = SynthParams::new();
        a.set(index_of("cutoff").unwrap(), 640.0);
        a.set(index_of("filter_type").unwrap(), 1.0);
        let b = SynthParams::new();
        b.set(index_of("reverb_mix").unwrap(), 0.1);
        let dir = std::env::temp_dir();
        apply_sound(&ok(&sound_code(&a)), &b, &dir).unwrap();
        for (i, p) in PARAMS.iter().enumerate() {
            assert_eq!(a.get(i), b.get(i), "{}", p.id);
        }
    }
}
