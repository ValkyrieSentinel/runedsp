//! Effect presets: one slot's effect and its settings under a name. Some
//! come built in; your own are saved as text files next to the synth's
//! presets (`~/.config/mini-daw/fx-presets/NAME.fx`), so every project can
//! load them.
//!
//! A preset file is the effect's id and then its settings:
//!
//! ```text
//! fx = phaser
//! sync = 1 bar
//! feedback = 0.5
//! ```

use std::path::{Path, PathBuf};

use super::{FxKind, SlotControls};

/// Starting points for dark, driven, moving sounds, one effect each.
pub const BUILTIN_FX_PRESETS: &[(&str, &str)] = &[
    ("tube warmth", "fx = drive\nmode = tube\ndrive = 8\nasym = 0.4\ntone = 12000"),
    ("dirty bass", "fx = drive\nmode = tape\ndrive = 18\nlowcut = 40\ntone = 6000"),
    ("fuzz", "fx = drive\nmode = hard\ndrive = 30\nasym = 0.2\ntone = 5000\noutput = -3"),
    ("wavefolder", "fx = drive\nmode = fold\ndrive = 14\ntone = 9000"),
    ("8-bit", "fx = crush\nbits = 6\nrate = 8000"),
    ("lofi crunch", "fx = crush\nbits = 10\nrate = 22050\nmix = 0.5"),
    ("80s chorus", "fx = chorus\nrate = 0.4\ndepth = 4\ndelay = 7\nvoices = 2\nmix = 0.5"),
    ("wide chorus", "fx = chorus\nrate = 0.8\ndepth = 5\ndelay = 12\nvoices = 3\nwidth = 1\nmix = 0.6"),
    ("jet flanger", "fx = flanger\nsync = 2 bars\ndepth = 3\ndelay = 0.3\nfeedback = 0.75\nmix = 0.5"),
    ("slow phaser", "fx = phaser\nsync = 1 bar\nstages = 6\nfeedback = 0.5\nmix = 0.5"),
    ("pumping filter", "fx = autofilter\ncutoff = 250\nresonance = 0.55\nsync = 1/2\nshape = saw down\ndepth = 3.5\nenv = 1.5"),
    ("wobble 1/8", "fx = autofilter\ncutoff = 300\nresonance = 0.6\nsync = 1/8\ndepth = 3"),
    ("gate 1/16", "fx = tremolo\nsync = 1/16\nshape = square\ndepth = 1"),
    ("autopan 1/4", "fx = tremolo\nsync = 1/4\ndepth = 0.8\nspread = 1"),
    ("warm tape", "fx = tape\nwow = 0.2\nflutter = 0.1\nsaturation = 0.4\ntone = 12000"),
    ("worn cassette", "fx = tape\nwow = 0.6\nflutter = 0.5\nsaturation = 0.5\ntone = 6000\nhiss = 0.3"),
];

const EXTENSION: &str = "fx";

/// Where your own effect presets go: next to the synth's, in
/// `~/.config/mini-daw/fx-presets` (or under `$XDG_CONFIG_HOME`).
pub fn fx_presets_dir() -> PathBuf {
    let synth = crate::project::presets_dir();
    synth.parent().map_or_else(|| PathBuf::from("fx-presets"), |p| p.join("fx-presets"))
}

/// The effect in a preset's text.
pub fn preset_kind(text: &str) -> Result<FxKind, String> {
    for line in lines(text) {
        if let Some(("fx", v)) = line {
            return FxKind::from_id(v);
        }
    }
    Err("the preset does not say which effect it is (fx = ...)".into())
}

/// The `key = value` lines, without blanks and comments.
fn lines(text: &str) -> impl Iterator<Item = Option<(&str, &str)>> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.split_once('=').map(|(k, v)| (k.trim(), v.trim())))
}

/// Puts the preset's effect in the slot with its settings (everything it
/// leaves out at the default). Returns warnings for lines it could not use.
pub fn apply(slot: &SlotControls, text: &str) -> Result<Vec<String>, String> {
    let kind = preset_kind(text)?;
    slot.set_kind(Some(kind));
    let mut warnings = Vec::new();
    for line in lines(text) {
        match line {
            Some(("fx", _)) => {}
            Some((id, value)) => {
                if let Err(e) = slot.set_text(id, value) {
                    warnings.push(format!("{id}: {e}"));
                }
            }
            None => warnings.push("a line without `=`".into()),
        }
    }
    Ok(warnings)
}

/// The slot's effect and settings as preset text, or None for an empty slot.
pub fn to_text(slot: &SlotControls) -> Option<String> {
    let kind = slot.kind()?;
    let mut s = format!("fx = {}\n", kind.id());
    for (id, v) in slot.changed() {
        s.push_str(&format!("{id} = {v}\n"));
    }
    Some(s)
}

fn file_for(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{}.{EXTENSION}", name.trim()))
}

/// Loads a built-in preset, or one saved in `dir`, into the slot.
pub fn load(slot: &SlotControls, name: &str, dir: &Path) -> Result<Vec<String>, String> {
    let name = name.trim();
    if let Some((_, text)) = BUILTIN_FX_PRESETS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        return apply(slot, text);
    }
    let text = std::fs::read_to_string(file_for(dir, name)).map_err(|_| {
        format!("no effect preset {name:?}; see `fx presets`")
    })?;
    apply(slot, &text)
}

/// Saves the slot's effect as `name` in `dir`; returns the file.
pub fn save(slot: &SlotControls, dir: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    let text = to_text(slot).ok_or("the slot is empty, there is nothing to save")?;
    if name.is_empty() {
        return Err("give the preset a name first".into());
    }
    if name.contains(['/', '\\']) || name.starts_with('.') {
        return Err(format!("{name:?} is not a name a preset can have"));
    }
    if BUILTIN_FX_PRESETS.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
        return Err(format!("{name} is a built-in preset, pick another name"));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    let file = file_for(dir, name);
    std::fs::write(&file, text).map_err(|e| format!("cannot save {}: {e}", file.display()))?;
    Ok(file)
}

/// Every preset for `kind` (or for any effect), built-in ones first, then
/// the ones saved in `dir`, by name.
pub fn list(kind: Option<FxKind>, dir: &Path) -> Vec<(String, FxKind, bool)> {
    let fits = |k: FxKind| kind.is_none_or(|want| want == k);
    let mut out: Vec<(String, FxKind, bool)> = BUILTIN_FX_PRESETS
        .iter()
        .filter_map(|(n, t)| preset_kind(t).ok().filter(|k| fits(*k)).map(|k| (n.to_string(), k, true)))
        .collect();
    let mut saved: Vec<(String, FxKind, bool)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == EXTENSION) && p.is_file())
        .filter_map(|p| {
            let name = p.file_stem()?.to_string_lossy().into_owned();
            let k = preset_kind(&std::fs::read_to_string(&p).ok()?).ok()?;
            fits(k).then_some((name, k, false))
        })
        .collect();
    saved.sort_by_key(|(n, _, _)| n.to_lowercase());
    out.extend(saved);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_presets_load_cleanly() {
        for (name, text) in BUILTIN_FX_PRESETS {
            let slot = SlotControls::default();
            let warnings = apply(&slot, text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(warnings.is_empty(), "{name}: {warnings:?}");
            assert!(!slot.changed().is_empty(), "{name} changes nothing");
        }
        assert!(BUILTIN_FX_PRESETS.iter().all(|(n, _)| n.to_lowercase() == *n));
    }

    #[test]
    fn saves_lists_and_loads_back() {
        let dir = std::env::temp_dir().join(format!("mini-daw-fx-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let slot = SlotControls::default();
        assert!(save(&slot, &dir, "empty").is_err(), "nothing to save");
        load(&slot, "slow phaser", &dir).unwrap();
        slot.set_text("feedback", "-0.3").unwrap();
        assert!(save(&slot, &dir, "slow phaser").is_err(), "built-in names are taken");
        assert!(save(&slot, &dir, "../out").is_err());
        let file = save(&slot, &dir, "my dark phaser").unwrap();
        assert!(file.ends_with("my dark phaser.fx"));

        let other = SlotControls::default();
        other.set_kind(Some(FxKind::Eq));
        assert!(load(&other, "my dark phaser", &dir).unwrap().is_empty());
        assert_eq!(other.kind(), Some(FxKind::Phaser));
        assert_eq!(other.changed(), slot.changed());

        let phasers = list(Some(FxKind::Phaser), &dir);
        assert_eq!(phasers.iter().map(|(n, _, b)| (n.as_str(), *b)).collect::<Vec<_>>(), [("slow phaser", true), ("my dark phaser", false)]);
        assert!(list(Some(FxKind::Tape), &dir).iter().all(|(_, k, b)| *k == FxKind::Tape && *b));
        assert_eq!(list(None, &dir).len(), BUILTIN_FX_PRESETS.len() + 1);
        assert!(load(&other, "nope", &dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bad_lines_become_warnings_but_a_missing_effect_is_an_error() {
        let slot = SlotControls::default();
        assert!(apply(&slot, "drive = 3").is_err());
        assert!(apply(&slot, "fx = wobbler").is_err());
        let w = apply(&slot, "fx = drive\n# comment\ndrive = 6\ncolour = red\nhalf a line").unwrap();
        assert_eq!(w.len(), 2, "{w:?}");
        assert_eq!(slot.get(1), 6.0);
    }
}
