//! Process questions the web catalogue and the probe ask: is a pid alive, how a child died,
//! which binary to re-execute. Linux arms are the code that sat in `web_catalog`.

use std::path::PathBuf;
use std::process::ExitStatus;

/// For a child process a test crashes on purpose: the kernel hands no core to
/// systemd-coredump (which wrote one per crash, about 0.9 MB each) when the process is not
/// dumpable. `RLIMIT_CORE` 0 is not enough: with a piped `core_pattern` the kernel ignores
/// that limit. The process still dies by its signal. Tests call it in their child entry;
/// production never does, so a real crash keeps its dump.
#[cfg(all(target_os = "linux", test))]
pub(crate) fn no_core_dumps() {
    // SAFETY: PR_SET_DUMPABLE takes a plain integer and only affects this process.
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0) };
}

/// Elsewhere there is no systemd-coredump to keep quiet: nothing to do.
#[cfg(all(not(target_os = "linux"), test))]
pub(crate) fn no_core_dumps() {}

/// Whether this process may be dumped, for the test that proves `no_core_dumps`.
#[cfg(all(target_os = "linux", test))]
pub(crate) fn is_dumpable() -> bool {
    // SAFETY: PR_GET_DUMPABLE takes no argument.
    unsafe { libc::prctl(libc::PR_GET_DUMPABLE) == 1 }
}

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

/// Whether the process `pid` is the one that started at `start` (`own_start_time`'s unit): a
/// recycled pid has another start time. The name is `is_alive_since` because `is_alive`
/// above answers for callers that hold no start time.
#[cfg(target_os = "linux")]
pub(crate) fn is_alive_since(pid: u32, start: u64) -> bool {
    start_time(pid) == Some(start)
}

/// A marker holding a start time is never trusted on a system that cannot read one.
// WINDOWS: `GetProcessTimes` creation time.
#[cfg(not(target_os = "linux"))]
pub(crate) fn is_alive_since(_pid: u32, _start: u64) -> bool {
    false
}

/// This process's start time, in the unit `is_alive_since` compares.
pub(crate) fn own_start_time() -> u64 {
    start_time(std::process::id()).unwrap_or(0)
}

/// `/proc/<pid>/stat` field 22: clock ticks after boot. The command name (field 2) may hold
/// spaces and parentheses, so the fields are counted after its last `)`.
#[cfg(target_os = "linux")]
pub(crate) fn start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_name = &stat[stat.rfind(')')? + 1..];
    // After the name: field 3 is the first token, so field 22 is the 20th.
    after_name.split_whitespace().nth(19)?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn start_time(_pid: u32) -> Option<u64> {
    None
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

/// The binary to re-execute: the real path of `/proc/self/exe`, so the child's process name
/// is `slimphonic` and not `exe` (the kernel names a process after the path it was started
/// with; `pkill -x slimphonic` must find both). After a rebuild has replaced the file on disk
/// the link reads "<path> (deleted)" and the spawn would fail with ENOENT (seen live while
/// the app ran from a checkout being rebuilt), so the link itself is the fallback then.
#[cfg(target_os = "linux")]
pub(crate) fn own_executable() -> std::io::Result<PathBuf> {
    let proc_exe = std::path::Path::new("/proc/self/exe");
    match std::fs::read_link(proc_exe) {
        Ok(real) if real.is_file() && !real.to_string_lossy().ends_with(" (deleted)") => Ok(real),
        Ok(_) => Ok(proc_exe.to_path_buf()),
        Err(_) => std::env::current_exe(),
    }
}

/// A running executable file cannot be replaced on Windows, so `current_exe` stays valid.
#[cfg(not(target_os = "linux"))]
pub(crate) fn own_executable() -> std::io::Result<PathBuf> {
    std::env::current_exe()
}

/// Puts the child in a process group of its own, so a terminal's Ctrl-C reaches only the
/// supervisor, which forwards it.
// WINDOWS: `CREATE_NEW_PROCESS_GROUP` creation flag.
#[cfg(target_os = "linux")]
pub(crate) fn in_own_process_group(command: &mut std::process::Command) {
    std::os::unix::process::CommandExt::process_group(command, 0);
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn in_own_process_group(_command: &mut std::process::Command) {}

/// Asks the process `pid` to end (SIGTERM). A process we do not own, or one that is gone,
/// is ignored.
// WINDOWS: no signals; the supervisor never runs there, so nothing calls this.
#[cfg(target_os = "linux")]
pub(crate) fn terminate(pid: u32) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    // SAFETY: `kill` with a valid signal number; a stale pid just fails with ESRCH.
    unsafe { libc::kill(pid, libc::SIGTERM) };
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn terminate(_pid: u32) {}

/// Ends the process `pid` at once (SIGKILL): a plugin host child that stopped answering. A
/// process that is gone, or not ours, is ignored.
// WINDOWS: `TerminateProcess` on the child's handle.
#[cfg(target_os = "linux")]
#[cfg_attr(not(test), allow(dead_code))] // the watchdog kills a hung host (sandbox unit U3a)
pub(crate) fn kill(pid: u32) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    // SAFETY: `kill` with a valid signal number; a stale pid just fails with ESRCH.
    unsafe { libc::kill(pid, libc::SIGKILL) };
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn kill(_pid: u32) {}

/// Asks the kernel to SIGKILL this process when the thread that spawned it ends, and reports
/// whether `parent` (the spawner's pid, which the spawner passes along) is still its parent:
/// a parent that died before the request has already been replaced, so the signal would never
/// come. A host child that gets `false` exits at once.
// WINDOWS: the parent puts the child in a Job object with `KILL_ON_JOB_CLOSE`; this returns true.
#[cfg(target_os = "linux")]
pub(crate) fn die_with_parent(parent: u32) -> bool {
    // SAFETY: `prctl` with a valid option and signal number; `getppid` has no preconditions.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong);
        libc::getppid() as u32 == parent
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn die_with_parent(_parent: u32) -> bool {
    true
}

/// Whether a signal that ended a child was someone asking for it (terminate, hang-up,
/// interrupt, kill) rather than a crash.
#[cfg(target_os = "linux")]
pub(crate) fn is_deliberate_signal(signal: i32) -> bool {
    [libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGKILL].contains(&signal)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn is_deliberate_signal(_signal: i32) -> bool {
    true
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
    fn own_executable_is_the_real_path_not_the_proc_link() {
        let exe = own_executable().unwrap();
        assert_ne!(exe, std::path::Path::new("/proc/self/exe"));
        assert!(exe.is_file());
        assert_eq!(exe, std::env::current_exe().unwrap());
    }

    #[test]
    fn is_alive_needs_the_start_time() {
        let start = own_start_time();
        assert!(start > 0);
        assert!(is_alive_since(std::process::id(), start));
        assert!(!is_alive_since(std::process::id(), start + 1));
        assert!(!is_alive_since(u32::MAX - 1, start));
    }

    #[test]
    fn a_deliberate_signal_is_not_a_crash() {
        for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGKILL] {
            assert!(is_deliberate_signal(signal));
        }
        for signal in [
            libc::SIGSEGV,
            libc::SIGABRT,
            libc::SIGBUS,
            libc::SIGILL,
            libc::SIGFPE,
        ] {
            assert!(!is_deliberate_signal(signal));
        }
    }

    #[test]
    fn terminate_ends_a_child_with_sigterm_and_a_gone_pid_is_ignored() {
        let mut child = crate::web_catalog::tools::spawn_inheriting(
            std::path::Path::new("sleep"),
            &["30".into()],
        )
        .unwrap();
        let pid = child.id();
        terminate(pid);
        let status = child.wait().unwrap();
        assert_eq!(exit_signal(&status), Some(libc::SIGTERM));
        terminate(u32::MAX - 1);
    }

    #[test]
    fn a_spawned_child_leads_a_process_group_of_its_own() {
        let mut child = crate::web_catalog::tools::spawn_inheriting(
            std::path::Path::new("sleep"),
            &["30".into()],
        )
        .unwrap();
        let pid = child.id() as libc::pid_t;
        // SAFETY: `getpgid` of our own child.
        let group = unsafe { libc::getpgid(pid) };
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(group, pid);
    }
}
