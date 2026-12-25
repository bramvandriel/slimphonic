//! The plugin run loop's one OS call: a zero-timeout readiness poll over the
//! fds a plugin registered (CLAP `posix_fd_support`, VST3 `IRunLoop`).

/// CLAP's `int fd`; on Linux the same type as `std::os::fd::RawFd`.
pub(crate) type RawFd = i32;

/// What an fd is watched for, and what happened to it: CLAP's
/// `clap_posix_fd_flags_t` bits, which the run loop uses for both formats.
pub(crate) const FD_READ: u32 = 1 << 0;
pub(crate) const FD_WRITE: u32 = 1 << 1;
pub(crate) const FD_ERROR: u32 = 1 << 2;

/// One fd's poll result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ready {
    /// `FD_*` bits that happened (errors and hang-ups count as `FD_ERROR`).
    pub flags: u32,
    /// The fd number names nothing (`POLLNVAL`).
    pub closed: bool,
}

/// Polls `fds` (number, `FD_READ`/`FD_WRITE` interest) without waiting and
/// fills `out[i]` for each input; a negative number is skipped and reports
/// nothing. Returns whether anything is ready.
#[cfg(target_os = "linux")]
pub(crate) fn poll_ready(fds: &[(RawFd, u32)], out: &mut [Ready]) -> bool {
    const CAP: usize = 64;
    let count = fds.len().min(out.len()).min(CAP);
    let mut polled = [libc::pollfd {
        fd: -1,
        events: 0,
        revents: 0,
    }; CAP];
    for (pfd, &(fd, interest)) in polled.iter_mut().zip(fds).take(count) {
        *pfd = libc::pollfd {
            fd,
            events: poll_events(interest),
            revents: 0,
        };
    }
    // SAFETY: `polled` holds `count` initialised entries.
    let ready = unsafe { libc::poll(polled.as_mut_ptr(), count as libc::nfds_t, 0) } > 0;
    for (slot, pfd) in out.iter_mut().zip(&polled[..count]) {
        *slot = Ready {
            flags: happened(pfd.revents),
            closed: pfd.revents & libc::POLLNVAL != 0,
        };
    }
    ready
}

#[cfg(target_os = "linux")]
fn poll_events(flags: u32) -> i16 {
    let mut events = 0;
    if flags & FD_READ != 0 {
        events |= libc::POLLIN;
    }
    if flags & FD_WRITE != 0 {
        events |= libc::POLLOUT;
    }
    events
}

/// `poll`'s `revents` as `FD_*` flags.
#[cfg(target_os = "linux")]
fn happened(revents: i16) -> u32 {
    let mut flags = 0;
    if revents & libc::POLLIN != 0 {
        flags |= FD_READ;
    }
    if revents & libc::POLLOUT != 0 {
        flags |= FD_WRITE;
    }
    if revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
        flags |= FD_ERROR;
    }
    flags
}

// WINDOWS: no fd support; CLAP posix_fd_support is not offered. VST3 IRunLoop is: its timers
// work, registerEventHandler returns OK and the handler never fires.
#[cfg(not(target_os = "linux"))]
pub(crate) fn poll_ready(_fds: &[(RawFd, u32)], out: &mut [Ready]) -> bool {
    out.fill(Ready::default());
    false
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn pipe() -> (RawFd, RawFd) {
        let mut ends = [0; 2];
        assert_eq!(
            unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) },
            0
        );
        (ends[0], ends[1])
    }

    fn close(fd: RawFd) {
        unsafe { libc::close(fd) };
    }

    #[test]
    fn a_readable_pipe_end_reports_fd_read() {
        let (read, write) = pipe();
        let mut out = [Ready::default(); 1];
        assert!(!poll_ready(&[(read, FD_READ)], &mut out));
        assert_eq!(out[0], Ready::default());
        assert_eq!(unsafe { libc::write(write, [1u8].as_ptr().cast(), 1) }, 1);
        assert!(poll_ready(&[(read, FD_READ)], &mut out));
        assert_eq!(
            out[0],
            Ready {
                flags: FD_READ,
                closed: false
            }
        );
        close(read);
        close(write);
    }

    #[test]
    fn a_negative_fd_is_skipped() {
        let mut out = [Ready {
            flags: 9,
            closed: true,
        }; 1];
        assert!(!poll_ready(&[(-1, FD_READ)], &mut out));
        assert_eq!(out[0], Ready::default());
    }

    #[test]
    fn a_closed_number_reports_closed() {
        // A number no open file holds: a just-closed pipe's number can be reused by another
        // test's open before the poll, which made this flaky under the parallel test run.
        let closed = 1 << 20;
        let mut out = [Ready::default(); 1];
        assert!(poll_ready(&[(closed, FD_READ)], &mut out));
        assert!(out[0].closed);
        assert_ne!(out[0].flags & FD_ERROR, 0);
    }

    #[test]
    fn raw_fd_matches_std() {
        let same: std::os::fd::RawFd = 0 as RawFd;
        assert_eq!(std::mem::size_of::<RawFd>(), std::mem::size_of_val(&same));
    }
}
