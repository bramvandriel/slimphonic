//! Names and places for downloaded files. A file name comes from a web page
//! (`suggested_filename`), so it is cleaned before it touches the disk, and a path the web
//! child reports is believed only inside the folder it was given.

use std::path::Path;

use crate::file_kind::FileKind;
use crate::names::{safe_file_name, split_extension, MAX_NAME_BYTES};
use crate::web_catalog::manifest::Archive;

/// The name used when nothing usable is left of a suggestion.
const FALLBACK_NAME: &str = "download";

/// A site's suggested file name, made safe to write: its last path component, since a
/// suggestion may be a URL path or a sender's own path, then `names::safe_file_name`'s rule.
pub(crate) fn clean_file_name(suggested: &str) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or("");
    safe_file_name(last, FALLBACK_NAME, MAX_NAME_BYTES)
}

/// The folder a library called `name` downloads into: a display name made a file stem, so
/// `Con`, `A:B` or `AC/DC` works on every OS (the display name stays as typed).
pub(crate) fn folder_name(name: &str) -> String {
    crate::names::file_stem(name)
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
    match (
        crate::platform::fs::canonicalize(path),
        crate::platform::fs::canonicalize(folder),
    ) {
        (Ok(path), Ok(folder)) => path.is_file() && path.starts_with(folder),
        _ => false,
    }
}
