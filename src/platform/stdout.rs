//! The process's stdout moved onto a pipe the app reads, and the local calendar time:
//! what `plugin_output.rs` needs from the OS.

use std::time::SystemTime;

/// A moment on the local clock, to the minute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

impl LocalTime {
    /// The calendar day alone, for comparing two moments.
    pub(crate) fn day(self) -> (i32, u32, u32) {
        (self.year, self.month, self.day)
    }
}

/// Points fd 1 at a new pipe and returns its read end. Everything written to stdout from
/// then on, by the app, a plugin's C code or a child process inheriting it, arrives there.
/// The read end is closed in child processes.
#[cfg(target_os = "linux")]
pub(crate) fn stdout_into_pipe() -> std::io::Result<std::fs::File> {
    use std::os::fd::FromRawFd;
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` is two ints, as pipe2 writes.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let [read, write] = fds;
    // SAFETY: both fds were just opened and are ours; dup2 gives fd 1 its own copy of the
    // write end (without CLOEXEC, so children inherit it), after which ours is closed.
    unsafe {
        if libc::dup2(write, libc::STDOUT_FILENO) < 0 {
            let error = std::io::Error::last_os_error();
            libc::close(read);
            libc::close(write);
            return Err(error);
        }
        libc::close(write);
        Ok(std::fs::File::from_raw_fd(read))
    }
}

/// Windows has two stdouts: the process's standard handle, which Rust's `stdout` and a
/// plugin with its own C runtime read when they write or load, and the shared C runtime's
/// fd 1, which a plugin built against it writes through. Both are pointed at the pipe's
/// write end; the read end is not inherited by child processes.
#[cfg(windows)]
pub(crate) fn stdout_into_pipe() -> std::io::Result<std::fs::File> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{
        CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::System::Console::{SetStdHandle, STD_OUTPUT_HANDLE};
    use windows_sys::Win32::System::Pipes::CreatePipe;

    // The C runtime's own calls (the UCRT every MSVC build links).
    extern "C" {
        fn _open_osfhandle(osfhandle: isize, flags: i32) -> i32;
        fn _dup2(fd1: i32, fd2: i32) -> i32;
    }
    const O_WRONLY: i32 = 0x0001;
    const O_BINARY: i32 = 0x8000;

    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let (mut read, mut write): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: both out-pointers are to live locals; the attributes outlive the call.
    if unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let fail = |error: std::io::Error| {
        // SAFETY: both handles were just created and are ours.
        unsafe {
            CloseHandle(read);
            CloseHandle(write);
        }
        Err(error)
    };
    // SAFETY: `read` is a live handle of ours.
    if unsafe { SetHandleInformation(read, HANDLE_FLAG_INHERIT, 0) } == 0 {
        return fail(std::io::Error::last_os_error());
    }
    // SAFETY: `write` is a live handle; the fd takes it over and is never closed, so the
    // handle stays valid as the standard handle for the rest of the run. `_dup2` gives fd 1
    // its own duplicate.
    unsafe {
        let fd = _open_osfhandle(write as isize, O_WRONLY | O_BINARY);
        if fd < 0 {
            return fail(std::io::Error::other("_open_osfhandle failed"));
        }
        if _dup2(fd, 1) != 0 {
            return Err(std::io::Error::other("_dup2 onto fd 1 failed"));
        }
        if SetStdHandle(STD_OUTPUT_HANDLE, write) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(std::fs::File::from_raw_handle(read))
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn stdout_into_pipe() -> std::io::Result<std::fs::File> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// `time` on the local clock, or `None` when the OS cannot say.
#[cfg(target_os = "linux")]
pub(crate) fn local_time(time: SystemTime) -> Option<LocalTime> {
    let secs = time.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs();
    let secs = libc::time_t::try_from(secs).ok()?;
    // SAFETY: an all-zero `tm` is valid; localtime_r only writes it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to live locals.
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return None;
    }
    Some(LocalTime {
        year: tm.tm_year + 1900,
        month: u32::try_from(tm.tm_mon + 1).ok()?,
        day: u32::try_from(tm.tm_mday).ok()?,
        hour: u32::try_from(tm.tm_hour).ok()?,
        minute: u32::try_from(tm.tm_min).ok()?,
    })
}

/// `time` on the local clock: UTC as a `FILETIME` (100 ns ticks since 1601), converted to
/// the current time zone with its daylight-saving rule for that date.
#[cfg(windows)]
pub(crate) fn local_time(time: SystemTime) -> Option<LocalTime> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    const UNIX_EPOCH_AS_FILETIME: u64 = 116_444_736_000_000_000;
    let since_unix = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let ticks =
        UNIX_EPOCH_AS_FILETIME.checked_add(u64::try_from(since_unix.as_nanos() / 100).ok()?)?;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: all-zero SYSTEMTIMEs are valid; each call reads and writes live locals only, and
    // a null zone means the current one.
    let (mut utc, mut local): (SYSTEMTIME, SYSTEMTIME) = unsafe { std::mem::zeroed() };
    unsafe {
        if FileTimeToSystemTime(&file_time, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return None;
        }
    }
    Some(LocalTime {
        year: i32::from(local.wYear),
        month: u32::from(local.wMonth),
        day: u32::from(local.wDay),
        hour: u32::from(local.wHour),
        minute: u32::from(local.wMinute),
    })
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn local_time(_time: SystemTime) -> Option<LocalTime> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_time_of_now_is_a_real_date() {
        let now = local_time(SystemTime::now()).expect("the OS knows the time");
        assert!(now.year >= 2026);
        assert!((1..=12).contains(&now.month) && (1..=31).contains(&now.day));
        assert!(now.hour < 24 && now.minute < 60);
    }
}
