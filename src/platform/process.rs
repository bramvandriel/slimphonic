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

/// An empty card reader or a dead drive answers with an error, never with the system's own
/// "There is no disk in the drive" box, which blocks the thread that asked.
pub(crate) fn no_system_error_boxes() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug as debug;
        // SAFETY: both take and return plain flags of this process.
        unsafe { debug::SetErrorMode(debug::GetErrorMode() | debug::SEM_FAILCRITICALERRORS) };
    }
}

/// What a command-line tool printed, as text. Windows' own tools write the system code page
/// (`tar` lists `é` as one byte), so there bytes that are not UTF-8 are read as that.
pub(crate) fn tool_text(bytes: &[u8]) -> String {
    #[cfg(windows)]
    if let (Err(_), Ok(len)) = (std::str::from_utf8(bytes), i32::try_from(bytes.len())) {
        use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_ACP};
        // No code page makes more UTF-16 units than it has bytes.
        let mut wide = vec![0u16; bytes.len()];
        // SAFETY: both buffers are live and `len` long.
        let n =
            unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), len) };
        return String::from_utf16_lossy(&wide[..n.max(0) as usize]);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Whether a process with this id exists (a lock owner, an install's leftovers).
#[cfg(target_os = "linux")]
pub(crate) fn is_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// A process we may not open (another user's) exists, so access denied counts as alive.
#[cfg(windows)]
pub(crate) fn is_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED};
    match windows::open(pid) {
        Some(handle) => windows::running(&handle),
        // SAFETY: no preconditions.
        None => (unsafe { GetLastError() }) == ERROR_ACCESS_DENIED,
    }
}

/// Never "dead", so a live concurrent install is never swept.
#[cfg(not(any(target_os = "linux", windows)))]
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

/// An exited process keeps its creation time while any handle to it is open, so the exit code
/// is asked too.
#[cfg(windows)]
pub(crate) fn is_alive_since(pid: u32, start: u64) -> bool {
    windows::open(pid).is_some_and(|h| windows::running(&h) && windows::created(&h) == Some(start))
}

/// A marker holding a start time is never trusted on a system that cannot read one.
#[cfg(not(any(target_os = "linux", windows)))]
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

/// The creation time, in `FILETIME` units (100 ns since 1601).
#[cfg(windows)]
pub(crate) fn start_time(pid: u32) -> Option<u64> {
    windows::created(&windows::open(pid)?)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn start_time(_pid: u32) -> Option<u64> {
    None
}

/// The process-handle calls behind `is_alive`, `is_alive_since` and `start_time`.
#[cfg(windows)]
mod windows {
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, TerminateProcess,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    /// `GetExitCodeProcess`'s answer while the process runs.
    const STILL_ACTIVE: u32 = 259;

    pub(super) struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle came from `OpenProcess` and is closed once, here.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub(super) fn open(pid: u32) -> Option<Handle> {
        // SAFETY: a plain call; a null handle is checked.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        // Lazy: dropping a null `Handle` would overwrite the error `is_alive` reads.
        (!handle.is_null()).then(|| Handle(handle))
    }

    /// A process that exited with code 259 itself reads as running: the API's own caveat, and
    /// `is_alive_since` still needs the creation time to match.
    pub(super) fn running(handle: &Handle) -> bool {
        let mut code = 0u32;
        // SAFETY: a valid process handle and a live out pointer.
        let ok = unsafe { GetExitCodeProcess(handle.0, &mut code) };
        ok != 0 && code == STILL_ACTIVE
    }

    pub(super) fn created(handle: &Handle) -> Option<u64> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: a valid process handle and four live out pointers.
        let ok =
            unsafe { GetProcessTimes(handle.0, &mut created, &mut exited, &mut kernel, &mut user) };
        (ok != 0)
            .then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }

    pub(crate) fn kill(pid: u32) {
        // SAFETY: a null handle (a process that is gone, or not ours) makes the second call
        // fail; the handle is closed once.
        unsafe {
            let handle = Handle(OpenProcess(PROCESS_TERMINATE, 0, pid));
            TerminateProcess(handle.0, 1);
        }
    }

    /// Puts `process` in the job that ends with this one: its only handle is never closed, so
    /// the system closes it, and ends the job's processes, when the app is gone however it
    /// went. What a member starts itself is left out (a browser, a licence manager).
    pub(super) fn join_job(process: HANDLE) -> std::io::Result<()> {
        static JOB: OnceLock<usize> = OnceLock::new();
        let job = *JOB.get_or_init(|| {
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
            // SAFETY: an unnamed job that no child inherits, and a live struct of the size
            // given. A job that could not be made is null, and joining it fails.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                let set = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    size_of_val(&limits) as u32,
                );
                if set == 0 {
                    let error = std::io::Error::last_os_error();
                    eprintln!("sandbox: a plugin's process may outlive the app: {error}");
                }
                job as usize
            }
        });
        // SAFETY: the job's handle is never closed; the process handle is the caller's.
        match unsafe { AssignProcessToJobObject(job as HANDLE, process) } {
            0 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        }
    }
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

/// Ends the process `pid` at once (SIGKILL): a plugin host child that stopped answering. A
/// process that is gone, or not ours, is ignored.
#[cfg(target_os = "linux")]
pub(crate) fn kill(pid: u32) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    // SAFETY: `kill` with a valid signal number; a stale pid just fails with ESRCH.
    unsafe { libc::kill(pid, libc::SIGKILL) };
}

#[cfg(windows)]
pub(crate) use windows::kill;

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn kill(_pid: u32) {}

/// The spawner's half of `die_with_parent`, before the child is sent anything: on Windows it
/// joins the job that ends with this process. Linux needs none.
pub(crate) fn end_with_this_process(_child: &std::process::Child) -> std::io::Result<()> {
    #[cfg(windows)]
    windows::join_job(std::os::windows::io::AsRawHandle::as_raw_handle(_child))?;
    Ok(())
}

/// Asks the kernel to SIGKILL this process when the thread that spawned it ends, and reports
/// whether `parent` (the spawner's pid, which the spawner passes along) is still its parent:
/// a parent that died before the request has already been replaced, so the signal would never
/// come. A host child that gets `false` exits at once.
#[cfg(target_os = "linux")]
pub(crate) fn die_with_parent(parent: u32) -> bool {
    // SAFETY: `prctl` with a valid option and signal number; `getppid` has no preconditions.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong);
        libc::getppid() as u32 == parent
    }
}

/// The parent has seen to it (`end_with_this_process`). The child makes its own crash end it at
/// once: held alive by Windows Error Reporting it would read as "stopped responding".
#[cfg(not(target_os = "linux"))]
pub(crate) fn die_with_parent(_parent: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug as debug;
        // SAFETY: both take and return plain flags of this process.
        unsafe { debug::SetErrorMode(debug::GetErrorMode() | debug::SEM_NOGPFAULTERRORBOX) };
    }
    true
}

#[cfg(all(test, any(target_os = "linux", windows)))]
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

    /// Pid 4 is the kernel's own process on every Windows.
    #[cfg(windows)]
    #[test]
    fn a_process_that_refuses_us_is_alive() {
        assert!(is_alive(4));
    }

    #[cfg(target_os = "linux")]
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
}
