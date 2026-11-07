//! Process questions the web catalogue and the probe ask: is a pid alive, how a child died,
//! which binary to re-execute. Linux arms are the code that sat in `web_catalog`.

use std::path::PathBuf;
use std::process::ExitStatus;

/// Whether a process with this id exists (a lock owner, an install's leftovers).
#[cfg(target_os = "linux")]
pub(crate) fn is_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// Never "dead", so a live concurrent install is never swept.
// WINDOWS: `OpenProcess` + `GetExitCodeProcess` (STILL_ACTIVE).
#[cfg(not(target_os = "linux"))]
pub(crate) fn is_alive(_pid: u32) -> bool {
    true
}

/// The signal that killed a child, when one did.
#[cfg(target_os = "linux")]
pub(crate) fn exit_signal(status: &ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(status)
}

/// Windows has exit codes only.
#[cfg(not(target_os = "linux"))]
pub(crate) fn exit_signal(_status: &ExitStatus) -> Option<i32> {
    None
}

/// The binary to re-execute. `/proc/self/exe` stays runnable after a rebuild has replaced
/// the file on disk (`current_exe()` then names "<path> (deleted)", and the spawn fails
/// with ENOENT: seen live while the app ran from a checkout being rebuilt).
#[cfg(target_os = "linux")]
pub(crate) fn own_executable() -> std::io::Result<PathBuf> {
    let proc_exe = std::path::Path::new("/proc/self/exe");
    if proc_exe.exists() {
        return Ok(proc_exe.to_path_buf());
    }
    std::env::current_exe()
}

/// A running executable file cannot be replaced on Windows, so `current_exe` stays valid.
#[cfg(not(target_os = "linux"))]
pub(crate) fn own_executable() -> std::io::Result<PathBuf> {
    std::env::current_exe()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_alive() {
        assert!(is_alive(std::process::id()));
    }

    #[test]
    fn a_pid_that_was_never_used_is_not_alive() {
        // Only `web_catalog::tools` may spawn a child, so no finished child here.
        assert!(!is_alive(u32::MAX - 1));
    }

    #[test]
    fn own_executable_exists() {
        let exe = own_executable().unwrap();
        assert_eq!(exe, std::path::Path::new("/proc/self/exe"));
        assert!(std::fs::metadata(&exe).is_ok());
    }
}
