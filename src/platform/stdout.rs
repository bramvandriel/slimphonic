//! The process's stdout or stderr moved onto a pipe the app reads, and the local calendar
//! time: what `app_log.rs` needs from the OS.

use std::time::SystemTime;

/// A moment on the local clock, to the second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl LocalTime {
    /// "2026-11-08".
    pub(crate) fn date_string(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// Which of the process's output streams to move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    Stdout,
    Stderr,
}

/// A stream moved onto a pipe: `pipe` is the read end, `original` what the stream pointed at
/// before (the terminal), for a reader that passes the bytes on.
pub(crate) struct Redirected {
    pub pipe: std::fs::File,
    pub original: std::fs::File,
}

/// Points the stream's fd (1 or 2) at a new pipe. Everything written to it from then on, by
/// the app, a plugin's C code or a child process inheriting it, arrives on `pipe`. Both
/// returned files are closed in child processes.
#[cfg(target_os = "linux")]
pub(crate) fn stream_into_pipe(stream: Stream) -> std::io::Result<Redirected> {
    use std::os::fd::FromRawFd;
    let target = match stream {
        Stream::Stdout => libc::STDOUT_FILENO,
        Stream::Stderr => libc::STDERR_FILENO,
    };
    // SAFETY: duplicates a descriptor of ours; the copy is owned by the File below.
    let saved = unsafe { libc::fcntl(target, libc::F_DUPFD_CLOEXEC, 3) };
    if saved < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `saved` was just opened and nothing else owns it.
    let original = unsafe { std::fs::File::from_raw_fd(saved) };
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` is two ints, as pipe2 writes.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let [read, write] = fds;
    // SAFETY: both fds were just opened and are ours; dup2 gives the stream its own copy of
    // the write end (without CLOEXEC, so children inherit it), after which ours is closed.
    unsafe {
        if libc::dup2(write, target) < 0 {
            let error = std::io::Error::last_os_error();
            libc::close(read);
            libc::close(write);
            return Err(error);
        }
        libc::close(write);
        Ok(Redirected {
            pipe: std::fs::File::from_raw_fd(read),
            original,
        })
    }
}

/// Windows has two of each stream: the process's standard handle, which Rust's `stdout` and
/// a plugin with its own C runtime read when they write or load, and the shared C runtime's
/// fd (1 or 2), which a plugin built against it writes through. Both are pointed at the
/// pipe's write end; the read end is not inherited by child processes.
#[cfg(windows)]
pub(crate) fn stream_into_pipe(stream: Stream) -> std::io::Result<Redirected> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{
        CloseHandle, DuplicateHandle, SetHandleInformation, DUPLICATE_SAME_ACCESS, HANDLE,
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::System::Console::{
        GetStdHandle, SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // The C runtime's own calls (the UCRT every MSVC build links).
    extern "C" {
        fn _open_osfhandle(osfhandle: isize, flags: i32) -> i32;
        fn _dup2(fd1: i32, fd2: i32) -> i32;
    }
    const O_WRONLY: i32 = 0x0001;
    const O_BINARY: i32 = 0x8000;
    let (std_handle, fd) = match stream {
        Stream::Stdout => (STD_OUTPUT_HANDLE, 1),
        Stream::Stderr => (STD_ERROR_HANDLE, 2),
    };

    // A private copy of what the stream points at now, kept for the reader.
    // SAFETY: the standard handle is read, then duplicated within this process into a live
    // local; a missing handle is an error, not a pointer.
    let original = unsafe {
        let current = GetStdHandle(std_handle);
        if current.is_null() || current == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::other("the stream has no handle"));
        }
        let mut copy: HANDLE = std::ptr::null_mut();
        let process = GetCurrentProcess();
        if DuplicateHandle(
            process,
            current,
            process,
            &mut copy,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        std::fs::File::from_raw_handle(copy)
    };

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
    // handle stays valid as the standard handle for the rest of the run. `_dup2` gives the
    // stream's fd its own duplicate.
    unsafe {
        let pipe_fd = _open_osfhandle(write as isize, O_WRONLY | O_BINARY);
        if pipe_fd < 0 {
            return fail(std::io::Error::other("_open_osfhandle failed"));
        }
        if _dup2(pipe_fd, fd) != 0 {
            return Err(std::io::Error::other("_dup2 onto the stream's fd failed"));
        }
        if SetStdHandle(std_handle, write) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Redirected {
            pipe: std::fs::File::from_raw_handle(read),
            original,
        })
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn stream_into_pipe(_stream: Stream) -> std::io::Result<Redirected> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// `time` on the local clock (a time before 1970 reads as 1970). The OS call failing cannot
/// happen for a real clock; the all-zero time stands in.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn local_time(time: SystemTime) -> LocalTime {
    let secs = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let secs = libc::time_t::try_from(secs).unwrap_or_default();
    // SAFETY: an all-zero `tm` is valid; localtime_r only writes it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to live locals.
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return LocalTime::default();
    }
    let field = |v: libc::c_int| u32::try_from(v).unwrap_or_default();
    LocalTime {
        year: tm.tm_year + 1900,
        month: field(tm.tm_mon + 1),
        day: field(tm.tm_mday),
        hour: field(tm.tm_hour),
        minute: field(tm.tm_min),
        // tm_sec reaches 60 on a leap second.
        second: field(tm.tm_sec),
    }
}

/// `time` on the local clock: UTC as a `FILETIME` (100 ns ticks since 1601), converted to
/// the current time zone with its daylight-saving rule for that date.
#[cfg(windows)]
pub(crate) fn local_time(time: SystemTime) -> LocalTime {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    const UNIX_EPOCH_AS_FILETIME: u64 = 116_444_736_000_000_000;
    let since_unix = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let ticks = UNIX_EPOCH_AS_FILETIME
        .saturating_add(u64::try_from(since_unix.as_nanos() / 100).unwrap_or_default());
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
            // Cannot happen for a real clock.
            return LocalTime::default();
        }
    }
    LocalTime {
        year: i32::from(local.wYear),
        month: u32::from(local.wMonth),
        day: u32::from(local.wDay),
        hour: u32::from(local.wHour),
        minute: u32::from(local.wMinute),
        second: u32::from(local.wSecond),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_time_of_now_is_a_real_date() {
        let now = local_time(SystemTime::now());
        assert!(now.year >= 2026);
        assert!((1..=12).contains(&now.month) && (1..=31).contains(&now.day));
        assert!(now.hour < 24 && now.minute < 60 && now.second < 61);
    }
}
