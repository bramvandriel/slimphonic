//! The file-system calls the web catalogue's installs need that differ per OS: mode bits, free
//! space, an atomic swap of two paths and the passwd home. Linux arms hold the code that used
//! to sit in `web_catalog`; the stubs are proven by `scripts/ritual.sh --windows-check` only.

use std::io;
use std::path::{Path, PathBuf};

/// Whether a listed entry is hidden: a name starting with `.` on every system, plus the hidden
/// attribute on Windows. For lists shown to the user; scans of the app's own dot folders
/// (`.cleaned`, `.incoming`) read the names directly.
pub(crate) fn is_hidden(entry: &std::fs::DirEntry) -> bool {
    if entry.file_name().to_string_lossy().starts_with('.') {
        return true;
    }
    // WINDOWS: FILE_ATTRIBUTE_HIDDEN.
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if entry
            .metadata()
            .is_ok_and(|m| m.file_attributes() & 0x2 != 0)
        {
            return true;
        }
    }
    false
}

/// Marks a placed file runnable (`rwxr-xr-x`).
#[cfg(target_os = "linux")]
pub(crate) fn set_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// There are no mode bits on Windows.
// WINDOWS: nothing to do; a file runs by its extension.
#[cfg(not(target_os = "linux"))]
pub(crate) fn set_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// A regular file with an execute bit set.
#[cfg(target_os = "linux")]
pub(crate) fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Any regular file.
// WINDOWS: PATHEXT decides, see `candidate_names` in `web_catalog/tools.rs`.
#[cfg(not(target_os = "linux"))]
pub(crate) fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Free bytes for an unprivileged user on the file system holding `path` (or its nearest
/// existing parent); `u64::MAX` when it cannot be asked, so a failed query never blocks.
#[cfg(target_os = "linux")]
pub(crate) fn free_bytes(path: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let Some(existing) = path.ancestors().find(|p| p.exists()) else {
        return u64::MAX;
    };
    let Ok(c_path) = std::ffi::CString::new(existing.as_os_str().as_bytes()) else {
        return u64::MAX;
    };
    // SAFETY: `c_path` is a valid C string and `stat` a valid out-pointer.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return u64::MAX;
    }
    (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64)
}

/// Never blocks an install.
// WINDOWS: `GetDiskFreeSpaceExW` (the caller's available bytes).
#[cfg(not(target_os = "linux"))]
pub(crate) fn free_bytes(_path: &Path) -> u64 {
    u64::MAX
}

/// Atomically swaps two paths.
#[cfg(target_os = "linux")]
pub(crate) fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(io::Error::other);
    let (a, b) = (c(a)?, c(b)?);
    // SAFETY: both are valid NUL-terminated paths.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The caller falls back to two renames (`web_catalog::install::swap_in`).
// WINDOWS: `ReplaceFileW` or a `MoveFileExW` pair through a scratch name.
#[cfg(not(target_os = "linux"))]
pub(crate) fn exchange(_a: &Path, _b: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// This user's home directory from the passwd entry (`getpwuid_r`), not `$HOME`.
#[cfg(target_os = "linux")]
pub(crate) fn passwd_home() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; 4096];
    loop {
        // SAFETY: `passwd` is plain data the call fills; `buf` outlives every pointer into it.
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let rc = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut pwd,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE && buf.len() < 1 << 20 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
            return None;
        }
        // SAFETY: on success `pw_dir` points at a NUL-terminated string inside `buf`.
        let dir = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) }.to_bytes();
        return (!dir.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(dir)));
    }
}

/// No passwd entry.
// WINDOWS: none; `dirs::home_dir` already serves.
#[cfg(not(target_os = "linux"))]
pub(crate) fn passwd_home() -> Option<PathBuf> {
    None
}

/// The C library's version string (`"2.39"`), the question a build's `min_glibc` asks.
#[cfg(target_os = "linux")]
pub(crate) fn libc_version() -> Option<String> {
    // SAFETY: returns a static NUL-terminated string.
    let v = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
    Some(v.to_string_lossy().into_owned())
}

/// Not glibc.
#[cfg(not(target_os = "linux"))]
pub(crate) fn libc_version() -> Option<String> {
    None
}

/// Whether a write waits for the disk before it counts as done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Durability {
    /// `sync_all` before the rename: the bytes survive a power cut.
    Synced,
    /// Left to the OS cache: a crash of the app loses nothing, a power cut may.
    Unsynced,
}

/// Runs `write` on a temp path beside `path`, syncs it if asked and renames it over `path`, so
/// a reader (or a crash) sees the old file or the new one, never half of one. On any error the
/// temp file is removed and `path` is untouched. Windows renames through `MoveFileEx` with
/// replace.
pub(crate) fn write_atomic_with<T>(
    path: &Path,
    durability: Durability,
    write: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<T> {
    let unique = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{unique}.tmp"));
    let tmp = path.with_file_name(name);
    let done = (|| {
        let value = write(&tmp)?;
        if durability == Durability::Synced {
            sync_file(&tmp)?;
        }
        rename_when_free(&tmp, path)?;
        if durability == Durability::Synced {
            sync_parent(path);
        }
        Ok(value)
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// Syncs the folder holding `path`, so a rename into it survives a power cut. Best effort: the
/// rename has happened, and a folder that cannot be opened for syncing is no failure of the write.
#[cfg(unix)]
pub(crate) fn sync_parent(path: &Path) {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Ok(dir) = std::fs::File::open(parent.unwrap_or(Path::new("."))) {
        let _ = dir.sync_all();
    }
}

/// A rename is journaled by the file systems Windows runs on.
// WINDOWS: `MOVEFILE_WRITE_THROUGH` on the `MoveFileEx` call would be the equivalent.
#[cfg(not(unix))]
pub(crate) fn sync_parent(_path: &Path) {}

/// A whole buffer through `write_atomic_with`.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], durability: Durability) -> io::Result<()> {
    write_atomic_with(path, durability, |tmp| std::fs::write(tmp, bytes))
}

/// A copy that never leaves a truncated `to`: it appears whole or not at all.
pub(crate) fn copy_atomic(from: &Path, to: &Path, durability: Durability) -> io::Result<u64> {
    write_atomic_with(to, durability, |tmp| std::fs::copy(from, tmp))
}

/// `std::fs::rename`, tried again for about 3 s while Windows refuses it because a virus scanner
/// or the search indexer has the path (error 32), or a file inside it (error 5), open. Elsewhere
/// a refusal is permanent and returns at once. May sleep those 3 s on Windows: never on the audio
/// thread. The GUI thread meets it in every atomic write, accepted because the alternative is a
/// failed save.
pub(crate) fn rename_when_free(from: &Path, to: &Path) -> io::Result<()> {
    for _ in 0..15 {
        match std::fs::rename(from, to) {
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32)) => {}
            done => return done,
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    std::fs::rename(from, to)
}

/// Moves a file or folder, to another disk too. `to` must not exist.
pub(crate) fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    match rename_when_free(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => copy_then_delete(from, to),
        done => done,
    }
}

/// A move where no rename reaches: copies, checks every file's size, and only then removes
/// `from`. A failed copy leaves `from` alone and takes its own half away.
pub(crate) fn copy_then_delete(from: &Path, to: &Path) -> io::Result<()> {
    fn copy(from: &Path, to: &Path) -> io::Result<()> {
        if !from.is_dir() {
            if std::fs::copy(from, to)? != from.metadata()?.len() {
                return Err(io::Error::other("the copy is not the size of the original"));
            }
            return Ok(());
        }
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    }
    fn remove(path: &Path) -> io::Result<()> {
        if path.symlink_metadata()?.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    }
    // Checked first, so the clean-up below never takes something that was there before.
    if to.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    if let Err(e) = copy(from, to) {
        remove(to).ok();
        return Err(e);
    }
    remove(from)
}

/// Flushes a finished file to disk. Linux syncs through a read-only open, so a copy that kept
/// a read-only source's mode still syncs.
#[cfg(not(windows))]
pub(crate) fn sync_file(path: &Path) -> io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

/// Windows flushes only a handle that may write. A read-only file (a copy keeps its source's
/// attribute) cannot be opened so; its bytes reach the disk with the cache's own write-back.
#[cfg(windows)]
pub(crate) fn sync_file(path: &Path) -> io::Result<()> {
    match std::fs::File::options().write(true).open(path) {
        Ok(file) => file.sync_all(),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(()),
        Err(e) => Err(e),
    }
}

/// The roots of the system's drives (`C:\`); empty where there is one tree. Asks nothing of a
/// drive itself: a sleeping network drive or an empty card reader would stall the caller.
#[cfg(windows)]
pub(crate) fn drives() -> Vec<PathBuf> {
    // SAFETY: takes no arguments; a failure is an empty mask.
    let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    (0..26u8)
        .filter(|bit| mask >> bit & 1 == 1)
        .map(|bit| PathBuf::from(format!("{}:\\", char::from(b'A' + bit))))
        .collect()
}

#[cfg(not(windows))]
pub(crate) fn drives() -> Vec<PathBuf> {
    Vec::new()
}

/// `std::fs::canonicalize`, but on Windows without the `\\?\` prefix whenever the plain form
/// names the same file (a drive path, or `\\?\UNC\` as `\\`): a verbatim path never equals the
/// path a user picked or typed, and the Recent list and every message would show it. A path
/// with a part the plain form would read as a device (`NUL`, `COM1`, a trailing dot) keeps its
/// prefix. A long path is stripped too: std adds the prefix back itself when it opens one, and
/// a length rule would give a folder and its deep child different forms. Every canonical path
/// in `src/` comes from here, so two of them compare alike.
pub(crate) fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let real = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        Ok(without_verbatim_prefix(real))
    }
    #[cfg(not(windows))]
    {
        Ok(real)
    }
}

#[cfg(windows)]
fn without_verbatim_prefix(real: PathBuf) -> PathBuf {
    let Some(text) = real.to_str() else {
        return real;
    };
    let plain = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        let drive = rest.as_bytes();
        if drive.len() < 3 || !drive[0].is_ascii_alphabetic() || &drive[1..3] != b":\\" {
            return real;
        }
        rest.to_string()
    } else {
        return real;
    };
    const RESERVED: [&str; 24] = [
        "CONIN$", "CONOUT$", "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5",
        "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7",
        "LPT8", "LPT9",
    ];
    let reserved = plain.split('\\').any(|part| {
        let stem = part.split('.').next().unwrap_or("").trim_end();
        RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) || part.ends_with(['.', ' '])
    });
    if reserved {
        real
    } else {
        PathBuf::from(plain)
    }
}

/// Stamps a file's or a folder's modification time. Windows opens a folder only with
/// `FILE_FLAG_BACKUP_SEMANTICS` and sets a time only through a handle holding
/// `FILE_WRITE_ATTRIBUTES`; elsewhere a read-only open suffices.
#[cfg(test)]
pub(crate) fn set_modified(path: &Path, when: std::time::SystemTime) -> io::Result<()> {
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        std::fs::File::options()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?
    };
    #[cfg(not(windows))]
    let file = std::fs::File::open(path)?;
    file.set_modified(when)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let p = std::env::temp_dir().join(format!("slim_fs_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn set_executable_sets_the_bits() {
        let d = Dir::new("setexec");
        let f = d.0.join("f");
        std::fs::write(&f, "x").unwrap();
        set_executable(&f).unwrap();
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn is_executable_needs_a_mode_bit() {
        let d = Dir::new("isexec");
        let f = d.0.join("f");
        std::fs::write(&f, "x").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_executable(&f));
        set_executable(&f).unwrap();
        assert!(is_executable(&f));
        assert!(!is_executable(&d.0), "a folder is not an executable");
        assert!(!is_executable(&d.0.join("missing")));
    }

    #[test]
    fn exchange_swaps_two_files() {
        let d = Dir::new("exchange");
        let (a, b) = (d.0.join("a"), d.0.join("b"));
        std::fs::write(&a, "one").unwrap();
        std::fs::write(&b, "two").unwrap();
        exchange(&a, &b).unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "two");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "one");
    }

    #[test]
    fn free_bytes_of_the_temp_dir_is_positive() {
        assert!(free_bytes(&std::env::temp_dir()) > 0);
        assert!(free_bytes(&std::env::temp_dir().join("not/yet/there")) > 0);
    }

    #[test]
    fn the_libc_version_is_numeric() {
        let v = libc_version().unwrap();
        assert!(v.starts_with(|c: char| c.is_ascii_digit()), "{v}");
    }

    #[test]
    fn write_atomic_replaces_the_target_or_leaves_it_untouched() {
        let d = Dir::new("atomic");
        let f = d.0.join("f.json");
        write_atomic(&f, b"old", Durability::Synced).unwrap();
        write_atomic(&f, b"new", Durability::Unsynced).unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"new");
        std::fs::set_permissions(&d.0, std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = write_atomic(&f, b"newer", Durability::Synced);
        std::fs::set_permissions(&d.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        if refused.is_ok() {
            // Running as root: the permission bits do not bind.
            return;
        }
        assert_eq!(std::fs::read(&f).unwrap(), b"new");
        let leftovers: Vec<_> = std::fs::read_dir(&d.0).unwrap().flatten().collect();
        assert_eq!(leftovers.len(), 1, "no .tmp is left behind");
    }

    #[test]
    fn write_atomic_with_leaves_no_temp_and_no_target_when_the_writer_fails() {
        let d = Dir::new("with_fail");
        let f = d.0.join("f.bin");
        let r: io::Result<()> = write_atomic_with(&f, Durability::Synced, |tmp| {
            std::fs::write(tmp, b"half")?;
            Err(io::Error::other("disk full"))
        });
        assert!(r.is_err());
        assert!(!f.exists());
        assert_eq!(
            std::fs::read_dir(&d.0).unwrap().count(),
            0,
            "no .tmp is left"
        );
    }
}

#[cfg(test)]
mod copy_tests {
    use super::*;

    #[test]
    fn copy_atomic_takes_a_read_only_source_and_never_leaves_a_partial_target() {
        let d = test_tmp::TestDir::new("copy_atomic");
        let (from, to) = (d.join("from.wav"), d.join("to.wav"));
        assert!(copy_atomic(&from, &to, Durability::Synced).is_err());
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
        std::fs::write(&from, b"abc").unwrap();
        let mut mode = std::fs::metadata(&from).unwrap().permissions();
        mode.set_readonly(true);
        std::fs::set_permissions(&from, mode).unwrap();
        assert_eq!(copy_atomic(&from, &to, Durability::Synced).unwrap(), 3);
        assert_eq!(std::fs::read(&to).unwrap(), b"abc");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn an_open_file_or_its_folder_is_renamed_once_the_file_closes() {
        use std::os::windows::fs::OpenOptionsExt;
        // Windows names the two refusals differently.
        for (moved, code) in [("pack/kick.wav", 32), ("pack", 5)] {
            let dir = test_tmp::TestDir::new("rename_open");
            std::fs::create_dir(dir.join("pack")).unwrap();
            let file = dir.file("pack/kick.wav", b"x");
            let (from, to) = (dir.join(moved), dir.join("to"));
            let mut open = std::fs::File::options();
            let held = open.read(true).share_mode(0).open(file).unwrap();
            let refused = std::fs::rename(&from, &to).unwrap_err();
            assert_eq!(refused.raw_os_error(), Some(code), "{refused}");
            let scanner = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                drop(held);
            });
            rename_when_free(&from, &to).unwrap();
            scanner.join().unwrap();
            assert!(to.exists() && !from.exists());
        }
    }

    #[test]
    fn the_verbatim_prefix_goes_unless_the_plain_path_would_name_a_device() {
        let long = format!(r"C:\{}\song", "x".repeat(300));
        for (verbatim, plain) in [
            (r"\\?\C:\Users\me\Songs", r"C:\Users\me\Songs".to_string()),
            (
                r"\\?\UNC\server\share\kit",
                r"\\server\share\kit".to_string(),
            ),
            (&format!(r"\\?\{long}"), long.clone()),
            (r"\\?\C:\songs\nul.wav", r"\\?\C:\songs\nul.wav".to_string()),
            (r"\\?\C:\songs\take.", r"\\?\C:\songs\take.".to_string()),
            (r"\\?\Volume{1234}\x", r"\\?\Volume{1234}\x".to_string()),
        ] {
            assert_eq!(
                without_verbatim_prefix(PathBuf::from(verbatim)),
                PathBuf::from(plain)
            );
        }
        let here = canonicalize(".").unwrap();
        assert!(!here.to_string_lossy().starts_with(r"\\?\"), "{here:?}");
    }
}
