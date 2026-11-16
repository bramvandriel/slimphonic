//! Names and places for downloaded files. A file name comes from a web page
//! (`suggested_filename`), so it is cleaned before it touches the disk, and a path the web
//! child reports is believed only inside the folder it was given.

use std::path::Path;

use crate::file_kind::FileKind;
use crate::web_catalog::manifest::Archive;

/// Longest file name written, in bytes (most filesystems allow 255).
pub(crate) const MAX_NAME_BYTES: usize = 200;
/// The name used when nothing usable is left of a suggestion.
const FALLBACK_NAME: &str = "download";

/// Names Windows reserves as devices, with or without an extension.
const RESERVED_STEMS: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// A site's suggested file name, made safe to write: its last path component; control and
/// Unicode format characters (U+202E, which can make "evil\u{202E}vaw.exe" read as a
/// .wav, and kin) removed; leading dots and spaces removed, so no hidden file; empty, `.`
/// and `..` become "download"; at most `MAX_NAME_BYTES`, cut on a character boundary with
/// the extension kept. One rule on every OS, so a folder moves between machines: characters
/// Windows refuses (`< > : " | ? *`) become `_`, trailing dots and spaces go, and a Windows
/// device name (`CON`, `nul.txt`, `COM1`) gets a `_` prefix.
pub(crate) fn clean_file_name(suggested: &str) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or("");
    let kept: String = last
        .chars()
        .filter(|c| !c.is_control() && !is_format_char(*c))
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let trimmed = kept
        .trim()
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' '])
        .to_string();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return FALLBACK_NAME.to_string();
    }
    let stem = trimmed.split('.').next().unwrap_or("");
    let reserved = RESERVED_STEMS
        .iter()
        .any(|r| r.eq_ignore_ascii_case(stem.trim_end()));
    let named = if reserved {
        format!("_{trimmed}")
    } else {
        trimmed
    };
    shorten(&named, MAX_NAME_BYTES)
}

/// The folder a library called `name` downloads into: the same rule as a file name, so
/// `Con` or `A:B` works on every OS (the display name stays as typed).
pub(crate) fn folder_name(name: &str) -> String {
    clean_file_name(name)
}

/// Unicode's format characters (category Cf) that matter in a file name: the bidi
/// controls and the invisible joiners and marks.
fn is_format_char(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}')
}

/// `name` cut to at most `max` bytes on a character boundary, the extension kept whole
/// when it is short enough to keep.
fn shorten(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let (stem, ext) = split_extension(name);
    let ext = if ext.len() + 1 < max / 2 { ext } else { "" };
    let room = max - if ext.is_empty() { 0 } else { ext.len() + 1 };
    let mut end = room.min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    if ext.is_empty() {
        stem[..end].to_string()
    } else {
        format!("{}.{ext}", &stem[..end])
    }
}

/// (stem, extension) of a file name; a two-part archive extension (`.tar.gz`) counts as
/// one, so "pack.tar.gz" becomes "pack (2).tar.gz", not "pack.tar (2).gz".
fn split_extension(name: &str) -> (&str, &str) {
    let lower = name.to_ascii_lowercase();
    for double in [".tar.gz", ".tar.xz"] {
        if lower.ends_with(double) && name.len() > double.len() {
            let cut = name.len() - double.len();
            return (&name[..cut], &name[cut + 1..]);
        }
    }
    match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot + 1..]),
        _ => (name, ""),
    }
}

/// `name`, or "stem (2).ext", "stem (3).ext", ... : the first one `taken` says is free.
pub(crate) fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = split_extension(name);
    (2..)
        .map(|n| {
            let suffix = format!(" ({n})");
            let stem = shorten(
                stem,
                MAX_NAME_BYTES.saturating_sub(suffix.len() + ext.len() + 1),
            );
            if ext.is_empty() {
                format!("{stem}{suffix}")
            } else {
                format!("{stem}{suffix}.{ext}")
            }
        })
        .find(|candidate| !taken(candidate))
        .expect("an unbounded range always finds a free name")
}

/// What a downloaded file is to the Samples tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DownloadKind {
    /// A sound the app can play.
    Sound,
    /// A pack to unpack.
    Archive(Archive),
    /// Anything else: kept, and the Status bar says it is not a sound.
    Other,
}

/// What `name` is, by its extension.
pub(crate) fn download_kind(name: &str) -> DownloadKind {
    if FileKind::Audio.is(Path::new(name)) {
        return DownloadKind::Sound;
    }
    archive_kind(name).map_or(DownloadKind::Other, DownloadKind::Archive)
}

/// The archive kinds a downloaded pack may be, by extension (`Deb` is a plugin
/// installer's format, never a sound pack's).
pub(crate) fn archive_kind(name: &str) -> Option<Archive> {
    let lower = name.to_ascii_lowercase();
    [
        (".zip", Archive::Zip),
        (".7z", Archive::SevenZ),
        (".tar.gz", Archive::TarGz),
        (".tgz", Archive::Tgz),
        (".tar.xz", Archive::TarXz),
    ]
    .into_iter()
    .find(|(ext, _)| lower.ends_with(ext))
    .map(|(_, kind)| kind)
}

/// The folder an unpacked archive goes into: its name without the archive extension.
pub(crate) fn archive_stem(name: &str) -> String {
    let (stem, _) = split_extension(name);
    clean_file_name(stem)
}

/// Whether an archive member is macOS litter that would list as a broken sample:
/// anything under `__MACOSX/`, an AppleDouble `._name`, a `.DS_Store`.
pub(crate) fn is_mac_junk(member: &str) -> bool {
    member
        .split('/')
        .any(|part| part == "__MACOSX" || part == ".DS_Store" || part.starts_with("._"))
}

/// Whether `path` is an existing file inside `folder` once both are resolved (links,
/// `..`). What the web child reports is believed only when this holds.
pub(crate) fn path_is_inside(path: &Path, folder: &Path) -> bool {
    match (path.canonicalize(), folder.canonicalize()) {
        (Ok(path), Ok(folder)) => path.is_file() && path.starts_with(folder),
        _ => false,
    }
}
