//! What kind of file a path names, by its extension: the one answer for the Browser, the
//! pickers, OS file drops and downloads, and the one list of each kind's extensions. A file
//! name is foreign text, so only the extension is read: never the file, never an allocation.
//! A project is told by its name (`song.json`) or, for a dropped folder
//! (`FileKind::of_dropped`), by that file being in it: the one place that reads the disk.

use std::path::Path;

/// The kinds of file the app tells apart before opening one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FileKind {
    /// A sound `audio_decode` decodes.
    Audio,
    /// A Standard MIDI File (`midi_file`).
    Midi,
    /// A Drum Kit kit: an `.sfz` (samples) or an `.idf` (pad names).
    Kit,
    /// A Slimphonic project: its `song.json`, or a folder holding one.
    Project,
    Other,
}

const MIDI_EXTENSIONS: &[&str] = &["mid", "midi"];
const KIT_EXTENSIONS: &[&str] = &["sfz", "idf"];

impl FileKind {
    /// Every kind that has extensions, in the order `of` tries them.
    const LISTED: [FileKind; 3] = [FileKind::Audio, FileKind::Midi, FileKind::Kit];

    pub(crate) fn of(path: &Path) -> FileKind {
        if path
            .file_name()
            .is_some_and(|n| n == crate::project::pieces::SONG_FILE)
        {
            return FileKind::Project;
        }
        Self::LISTED
            .into_iter()
            .find(|kind| has_extension(path, kind.extensions()))
            .unwrap_or(FileKind::Other)
    }

    /// `of`, and a folder that holds a `song.json` or a `*.slimphonic` file is a project as well:
    /// for what the file manager drops. Looks only at whether that one file exists.
    pub(crate) fn of_dropped(path: &Path) -> FileKind {
        if crate::project::pieces::is_openable(path) {
            return FileKind::Project;
        }
        Self::of(path)
    }

    /// What opening a `Project` path means: the folder itself or a package file itself, else
    /// the folder holding its `song.json`.
    pub(crate) fn project_folder(path: &Path) -> Option<&Path> {
        if path.is_dir() || crate::project::pieces::is_package_file(path) {
            Some(path)
        } else {
            path.parent()
        }
    }

    /// Whether `path` is of this kind; as a predicate for a picker's filter.
    pub(crate) fn is(self, path: &Path) -> bool {
        Self::of(path) == self
    }

    /// The extensions of this kind, lower case, without the dot (none for `Project` and `Other`).
    pub(crate) fn extensions(self) -> &'static [&'static str] {
        match self {
            FileKind::Audio => audio_decode::AUDIO_EXTENSIONS,
            FileKind::Midi => MIDI_EXTENSIONS,
            FileKind::Kit => KIT_EXTENSIONS,
            FileKind::Project | FileKind::Other => &[],
        }
    }

    /// The kind named with its extensions, for a sentence: "a kit file (.sfz, .idf)";
    /// `None` for `Other`, which has no name worth giving.
    pub(crate) fn described(self) -> Option<String> {
        let name = match self {
            FileKind::Audio => "an audio file",
            FileKind::Midi => "a MIDI file",
            FileKind::Kit => "a kit file",
            FileKind::Project => return Some("a project (song.json)".to_string()),
            FileKind::Other => return None,
        };
        let dotted: Vec<String> = self.extensions().iter().map(|e| format!(".{e}")).collect();
        Some(format!("{name} ({})", dotted.join(", ")))
    }
}

/// Whether `path` is a SoundFont: an `.sfz`, an `.sf2`, or one preset of an `.sf2`.
pub(crate) fn is_sound_font(path: &Path) -> bool {
    has_extension(path, &["sfz", "sf2"]) || sf2_preset(path).is_some()
}

/// One preset of an `.sf2` is the path `<file>.sf2/<name>.<bank>-<program>`, so the picker,
/// its arrows, a drag, the preset bar, undo and a song carry it as they carry a file, and its
/// name is the file stem as everywhere.
pub(crate) fn preset_path(file: &Path, name: &str, number: u32) -> std::path::PathBuf {
    let name = name.replace(['/', '\\', ':', '\0'], " ");
    let name = if name.is_empty() { "Preset" } else { &name };
    file.join(format!("{name}.{}-{}", number >> 16, number & 0xffff))
}

/// The `.sf2` and the preset's number that [`preset_path`] put together.
pub(crate) fn sf2_preset(path: &Path) -> Option<(&Path, u32)> {
    let file = path.parent()?;
    if !has_extension(file, &["sf2"]) {
        return None;
    }
    let (bank, program) = path.extension()?.to_str()?.split_once('-')?;
    let (bank, program): (u16, u16) = (bank.parse().ok()?, program.parse().ok()?);
    Some((file, u32::from(bank) << 16 | u32::from(program)))
}

/// What a SoundFont is called in a row or a sentence: the preset's name, else the file's.
pub(crate) fn sound_font_name(path: &Path) -> String {
    let name = match sf2_preset(path) {
        Some(_) => path.file_stem(),
        None => path.file_name(),
    };
    name.unwrap_or_default().to_string_lossy().into_owned()
}

/// The file on disk behind `path`, which may name a preset inside it.
pub(crate) fn sound_font_file(path: &Path) -> &Path {
    sf2_preset(path).map_or(path, |(file, _)| file)
}

/// Whether `path`'s extension is one of `extensions` (lower case), in any case: the one
/// matching rule for every extension test, a plugin's preset extension included.
pub(crate) fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| extensions.iter().any(|x| ext.eq_ignore_ascii_case(x)))
}

#[cfg(test)]
mod tests;
