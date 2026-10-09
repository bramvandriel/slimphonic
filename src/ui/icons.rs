//! The app's icon glyphs, named once. Every one must draw under the app's own fonts
//! (`fonts::font_definitions`); the tests below check that, and that no other file spells
//! one as a literal.

/// A sample: Browser sample rows, drag ghosts, the Drum Kit's sample line.
pub(crate) const SAMPLE: &str = "∿";
/// An instrument: Browser rows, drag ghosts, the top bar's keyboard-as-MIDI toggle.
pub(crate) const INSTRUMENT: &str = "🎹";
/// An effect: Browser rows and drag ghosts.
pub(crate) const EFFECT: &str = "⚙";
/// Undo: the top bar and the editors' toolbars.
pub(crate) const UNDO: &str = "⟲";
/// Redo: the top bar and the editors' toolbars.
pub(crate) const REDO: &str = "⟳";
/// The piano roll's computer-keyboard button and the plugin wrapper's "keys to DAW" toggle.
pub(crate) const KEYBOARD: &str = "⌨";
/// The piano roll's ghost-notes toggle.
pub(crate) const GHOST_NOTES: &str = "👻";
/// An effect slot's Bypass button while the effect is bypassed.
pub(crate) const BYPASSED: &str = "◌";
/// An effect slot's Bypass button while the effect is active.
pub(crate) const ACTIVE: &str = "◉";
/// The top bar's metronome toggle.
pub(crate) const METRONOME: &str = "⏱";
/// The top bar's Play button.
pub(crate) const PLAY: &str = "▶";
/// The top bar's Stop button.
pub(crate) const STOP: &str = "⏹";
/// The Record button and the "recording" labels.
pub(crate) const RECORD: &str = "⏺";
/// A folded-open entry in the automation targets dialog.
pub(crate) const FOLD_OPEN: &str = "▾";
/// A folded-closed entry in the automation targets dialog and Browser folders.
pub(crate) const FOLD_CLOSED: &str = "▸";
/// Warnings: the top bar, a track's missing-source mark, the sidechain notice, the Web tab.
pub(crate) const WARNING: &str = "⚠";
/// Installed / done in the Web tab.
pub(crate) const DONE: &str = "✔";
/// An update is available in the Web tab.
pub(crate) const UPDATE: &str = "⬆";
/// A download in progress in the Web tab.
pub(crate) const DOWNLOAD: &str = "⬇";
/// The Browser pickers' "up one directory" button.
pub(crate) const UP_DIR: &str = "⬆";
/// A drum kit: the Drum Kit's kit picker.
pub(crate) const DRUM_KIT: &str = "▣";
/// The Web tab's editor's pick.
pub(crate) const STAR: &str = "★";
/// A truncated or pending text.
pub(crate) const ELLIPSIS: &str = "…";

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [&str; 23] = [
        SAMPLE,
        INSTRUMENT,
        EFFECT,
        UNDO,
        REDO,
        KEYBOARD,
        GHOST_NOTES,
        BYPASSED,
        ACTIVE,
        METRONOME,
        PLAY,
        STOP,
        RECORD,
        FOLD_OPEN,
        FOLD_CLOSED,
        WARNING,
        DONE,
        UPDATE,
        DOWNLOAD,
        UP_DIR,
        DRUM_KIT,
        STAR,
        ELLIPSIS,
    ];

    #[test]
    fn every_icon_renders_with_the_apps_fonts() {
        let chars: Vec<char> = ALL.iter().flat_map(|s| s.chars()).collect();
        let missing = crate::fonts::missing_glyphs(crate::fonts::font_definitions(), &chars);
        assert!(missing.is_empty(), "{missing:?} would draw as boxes");
    }

    /// Characters that live in `icons.rs` only. A scan of string literals, not a parse: comment
    /// lines and everything from a top-level `#[cfg(test)] mod` on are skipped.
    #[test]
    fn no_glyph_literal_outside_icons_rs() {
        let glyphs: Vec<char> = "🎵🎹🎛🥁🔊🔇↶↷⌨👻♩▶⏹⏺▼▲◀⚠✔⬆⬇⟲⟳★⏱◌◉▣⚙▾▸∿".chars().collect();
        let mut offenders = Vec::new();
        let mut stack = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                if !name.ends_with(".rs") || name.ends_with("_tests.rs") || name == "icons.rs" {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let mut lines = text.lines().peekable();
                while let Some(line) = lines.next() {
                    if line.starts_with("#[cfg(test)]")
                        && lines.peek().is_some_and(|n| n.starts_with("mod "))
                    {
                        break;
                    }
                    let code = line.trim_start();
                    if code.starts_with("//") {
                        continue;
                    }
                    if code.chars().any(|c| glyphs.contains(&c)) {
                        offenders.push(format!("{}: {code}", path.display()));
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "use ui::icons instead:\n{}",
            offenders.join("\n")
        );
    }
}
