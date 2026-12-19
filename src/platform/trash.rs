//! The system wastebasket (freedesktop.org Trash specification, by hand): a file moved into
//! `files/` with its `info/<name>.trashinfo` beside it, so the file manager can restore it.

use std::path::{Path, PathBuf};

/// Moves the file `path` into the wastebasket of `home` (the user's, `$XDG_DATA_HOME/Trash`) or,
/// when `path` is on another volume, into that volume's `.Trash-<uid>`; the file's new place.
/// Never copies and never deletes: on any failure the file stays where it is.
#[cfg(target_os = "linux")]
pub(crate) fn put(path: &Path, home: &Path) -> Result<PathBuf, String> {
    let name = path.file_name().ok_or("not a file")?;
    let path = path
        .parent()
        .ok_or("not a file")?
        .canonicalize()
        .map_err(|e| e.to_string())?
        .join(name);
    match put_in(home, &path) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            volume_trash(&path).and_then(|trash| put_in(&trash, &path))
        }
        moved => moved,
    }
    .map_err(|e| e.to_string())
}

/// `file` was just moved from `from` to `to`: a move into a wastebasket writes the file's info
/// file (what undoing a delete takes away and redoing it needs again), a move out removes it.
#[cfg(target_os = "linux")]
pub(crate) fn follow(from: &Path, to: &Path) {
    if let Some(info) = info_file(from) {
        std::fs::remove_file(info).ok();
    }
    if let Some(info) = info_file(to) {
        write_info(&info, from, false).ok();
    }
}

/// Whether `file` lies in a wastebasket's `files/`.
#[cfg(target_os = "linux")]
pub(crate) fn is_in_wastebasket(file: &Path) -> bool {
    info_file(file).is_some()
}

#[cfg(target_os = "linux")]
fn put_in(trash: &Path, path: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let (files, infos) = (trash.join("files"), trash.join("info"));
    for dir in [&files, &infos] {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    for n in 1.. {
        let taken = if n == 1 {
            name.to_string()
        } else {
            format!("{name}.{n}")
        };
        let target = files.join(&taken);
        if target.symlink_metadata().is_ok() {
            continue;
        }
        let info = infos.join(format!("{taken}.trashinfo"));
        match write_info(&info, path, true) {
            Ok(()) => {
                return std::fs::rename(path, &target)
                    .map(|()| target)
                    .inspect_err(|_| {
                        std::fs::remove_file(&info).ok();
                    });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// The `.Trash-<uid>` of the volume holding `path`, made when missing; refused when it is a
/// link or another user's.
#[cfg(target_os = "linux")]
fn volume_trash(path: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let dev = path.metadata()?.dev();
    let top = path
        .ancestors()
        .skip(1)
        .find(|a| {
            a.parent()
                .is_none_or(|p| p.metadata().is_ok_and(|m| m.dev() != dev))
        })
        .unwrap_or(Path::new("/"));
    // SAFETY: `getuid` has no arguments and cannot fail.
    let uid = unsafe { libc::getuid() };
    let trash = top.join(format!(".Trash-{uid}"));
    match trash.symlink_metadata() {
        Ok(m) if m.is_dir() && m.uid() == uid => Ok(trash),
        Ok(_) => Err(std::io::Error::other(format!(
            "{} is not this user's folder",
            trash.display()
        ))),
        Err(_) => Ok(trash),
    }
}

/// The info file of `file` when it sits in a wastebasket's `files/`.
#[cfg(target_os = "linux")]
fn info_file(file: &Path) -> Option<PathBuf> {
    let trash = file.parent()?.parent()?;
    let is_trash = file.parent()?.file_name()? == "files"
        && trash
            .file_name()?
            .to_str()
            .is_some_and(|n| n == "Trash" || n.starts_with(".Trash-"));
    let info = trash.join("info");
    let name = file.file_name()?.to_str()?;
    (is_trash && info.is_dir()).then(|| info.join(format!("{name}.trashinfo")))
}

/// Writes `info` for a file that came from `original`: exclusively when `exclusive`, else over
/// what is there. A volume's wastebasket records the path relative to the volume's top folder.
#[cfg(target_os = "linux")]
fn write_info(info: &Path, original: &Path, exclusive: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    let trash = info.parent().and_then(Path::parent).unwrap_or(info);
    let recorded = match trash.parent() {
        Some(top)
            if trash
                .file_name()
                .is_some_and(|n| n.as_encoded_bytes().starts_with(b".Trash-")) =>
        {
            original.strip_prefix(top).unwrap_or(original)
        }
        _ => original,
    };
    let mut encoded = String::new();
    for &b in recorded.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    let t = super::stdout::local_time(std::time::SystemTime::now());
    let text = format!(
        "[Trash Info]\nPath={encoded}\nDeletionDate={:04}-{:02}-{:02}T{:02}:{:02}:{:02}\n",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    );
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if exclusive {
        options.create_new(true);
    } else {
        options.create(true).truncate(true);
    }
    options.open(info)?.write_all(text.as_bytes())
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

/// The wastebasket is the Linux desktop's.
// WINDOWS: `SHFileOperationW` / `IFileOperation` with `FOF_ALLOWUNDO`; the info files are then
// the shell's, and `follow` does nothing.
#[cfg(not(target_os = "linux"))]
pub(crate) fn put(_path: &Path, _home: &Path) -> Result<PathBuf, String> {
    Err("The wastebasket is not supported on this system".to_string())
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn follow(_from: &Path, _to: &Path) {}

#[cfg(not(target_os = "linux"))]
pub(crate) fn is_in_wastebasket(_file: &Path) -> bool {
    false
}
