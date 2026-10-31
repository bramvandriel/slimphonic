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

#[cfg(not(target_os = "linux"))]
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

#[cfg(not(target_os = "linux"))]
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
