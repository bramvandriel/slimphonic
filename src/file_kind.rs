//! What kind of file a path names, by its extension: the one answer for the Browser, the
//! pickers, OS file drops and downloads, and the one list of each kind's extensions. A file
//! name is foreign text, so only the extension is read: never the file, never an allocation.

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
    Other,
}

const MIDI_EXTENSIONS: &[&str] = &["mid", "midi"];
const KIT_EXTENSIONS: &[&str] = &["sfz", "idf"];

impl FileKind {
    /// Every kind that has extensions, in the order `of` tries them.
    const LISTED: [FileKind; 3] = [FileKind::Audio, FileKind::Midi, FileKind::Kit];

    pub(crate) fn of(path: &Path) -> FileKind {
        Self::LISTED
            .into_iter()
            .find(|kind| has_extension(path, kind.extensions()))
            .unwrap_or(FileKind::Other)
    }

    /// Whether `path` is of this kind; as a predicate for a picker's filter.
    pub(crate) fn is(self, path: &Path) -> bool {
        Self::of(path) == self
    }

    /// The extensions of this kind, lower case, without the dot (none for `Other`).
    pub(crate) fn extensions(self) -> &'static [&'static str] {
        match self {
            FileKind::Audio => audio_decode::AUDIO_EXTENSIONS,
            FileKind::Midi => MIDI_EXTENSIONS,
            FileKind::Kit => KIT_EXTENSIONS,
            FileKind::Other => &[],
        }
    }

    /// The kind named with its extensions, for a sentence: "a kit file (.sfz, .idf)";
    /// `None` for `Other`, which has no name worth giving.
    pub(crate) fn described(self) -> Option<String> {
        let name = match self {
            FileKind::Audio => "an audio file",
            FileKind::Midi => "a MIDI file",
            FileKind::Kit => "a kit file",
            FileKind::Other => return None,
        };
        let dotted: Vec<String> = self.extensions().iter().map(|e| format!(".{e}")).collect();
        Some(format!("{name} ({})", dotted.join(", ")))
    }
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
