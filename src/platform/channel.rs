//! The pipe between the app and a plugin host child: a connected pair of local sockets, the
//! child's end becoming its fd 0, over which bytes and open file descriptors (the shared
//! memory, `shm.rs`) travel. On Windows a named pipe (`channel/win.rs`).

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub(crate) use win::Channel;

#[cfg(not(windows))]
use super::fd::RawFd;
#[cfg(not(windows))]
use std::io::{Read, Write};
#[cfg(not(windows))]
use std::process::{Child, Stdio};

#[cfg(target_os = "linux")]
pub(crate) struct Channel(std::os::unix::net::UnixStream);

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) struct Channel;

#[cfg(target_os = "linux")]
impl Channel {
    /// Two connected ends, close-on-exec (the child's end is duplicated onto its fd 0 by the
    /// spawn, which clears the flag on the copy only).
    pub(crate) fn pair() -> std::io::Result<(Channel, Channel)> {
        let (a, b) = std::os::unix::net::UnixStream::pair()?;
        Ok((Channel(a), Channel(b)))
    }

    /// The channel a parent made for this process: fd 0, which the child owns.
    pub(crate) fn from_stdin() -> Channel {
        // SAFETY: a plugin host child is started with its socket as fd 0 and nothing else
        // owns or closes it.
        Channel(unsafe { std::os::fd::FromRawFd::from_raw_fd(0) })
    }

    /// This end as a child's stdin, for the spawn.
    pub(crate) fn into_stdio(self) -> Stdio {
        Stdio::from(std::os::fd::OwnedFd::from(self.0))
    }

    pub(crate) fn set_read_timeout(
        &self,
        timeout: Option<std::time::Duration>,
    ) -> std::io::Result<()> {
        self.0.set_read_timeout(timeout)
    }

    /// Waits at most `timeout` for something to read (or the other end closing): whether there
    /// is, so a loop with other work between messages never blocks inside one.
    pub(crate) fn wait_readable(&self, timeout: std::time::Duration) -> std::io::Result<bool> {
        self.poll(libc::POLLIN, timeout)
    }

    /// Whether a short message would be taken now without waiting: the other end has read
    /// enough of what was sent (a stream socket counts each write's whole buffer, so a few
    /// hundred unread small messages fill it).
    pub(crate) fn writable(&self) -> std::io::Result<bool> {
        self.poll(libc::POLLOUT, std::time::Duration::ZERO)
    }

    fn poll(&self, events: libc::c_short, timeout: std::time::Duration) -> std::io::Result<bool> {
        let mut poll = libc::pollfd {
            fd: std::os::fd::AsRawFd::as_raw_fd(&self.0),
            events,
            revents: 0,
        };
        let ms = timeout.as_millis().min(libc::c_int::MAX as u128) as libc::c_int;
        // SAFETY: one valid pollfd for the call's duration.
        match unsafe { libc::poll(&mut poll, 1, ms) } {
            n if n < 0 => {
                let error = std::io::Error::last_os_error();
                match error.kind() {
                    std::io::ErrorKind::Interrupted => Ok(false),
                    _ => Err(error),
                }
            }
            n => Ok(n > 0),
        }
    }

    /// Sends one byte with `fd` attached (`SCM_RIGHTS`); the receiver gets its own descriptor.
    /// `_child` is the receiver, which Windows has to be told.
    // LINUX-CHECK: turn on Crash protection for a plugin: it loads and plays as before.
    pub(crate) fn send_fd(&self, byte: u8, fd: RawFd, _child: &Child) -> std::io::Result<()> {
        let mut data = [byte];
        let mut iov = libc::iovec {
            iov_base: data.as_mut_ptr().cast(),
            iov_len: 1,
        };
        // 8-byte aligned room for one control message carrying one int.
        let mut control = [0u64; 4];
        // SAFETY: CMSG_SPACE is arithmetic only.
        let space = unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as u32) } as usize;
        debug_assert!(space <= size_of_val(&control));
        // SAFETY: an all-zero msghdr is valid; the pointers set below outlive the call.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = space;
        // SAFETY: `control` holds `space` bytes, so the first header and its data are inside it.
        unsafe {
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as u32) as _;
            libc::CMSG_DATA(header).cast::<RawFd>().write_unaligned(fd);
        }
        // SAFETY: `message` is fully initialised above.
        let sent = unsafe {
            libc::sendmsg(
                std::os::fd::AsRawFd::as_raw_fd(&self.0),
                &message,
                libc::MSG_NOSIGNAL,
            )
        };
        if sent == 1 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    /// Receives one byte and the descriptor attached to it (close-on-exec); the caller owns it.
    pub(crate) fn recv_fd(&self) -> std::io::Result<(u8, RawFd)> {
        let mut data = [0u8];
        let mut iov = libc::iovec {
            iov_base: data.as_mut_ptr().cast(),
            iov_len: 1,
        };
        let mut control = [0u64; 4];
        // SAFETY: an all-zero msghdr is valid; the pointers set below outlive the call.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = size_of_val(&control);
        // SAFETY: `message` is fully initialised above.
        let got = unsafe {
            libc::recvmsg(
                std::os::fd::AsRawFd::as_raw_fd(&self.0),
                &mut message,
                libc::MSG_CMSG_CLOEXEC,
            )
        };
        if got < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let invalid = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why);
        if got == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        // SAFETY: the kernel filled the control buffer `message` points at.
        unsafe {
            let header = libc::CMSG_FIRSTHDR(&message);
            if header.is_null()
                || (*header).cmsg_level != libc::SOL_SOCKET
                || (*header).cmsg_type != libc::SCM_RIGHTS
            {
                return Err(invalid("no descriptor came with the message"));
            }
            Ok((
                data[0],
                libc::CMSG_DATA(header).cast::<RawFd>().read_unaligned(),
            ))
        }
    }
}

#[cfg(not(windows))]
impl Read for Channel {
    #[cfg(target_os = "linux")]
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }

    #[cfg(not(target_os = "linux"))]
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

#[cfg(not(windows))]
impl Write for Channel {
    #[cfg(target_os = "linux")]
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    #[cfg(not(target_os = "linux"))]
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// No channel yet: `pair` fails, so a sandboxed load reports why.
#[cfg(not(any(target_os = "linux", windows)))]
impl Channel {
    pub(crate) fn pair() -> std::io::Result<(Channel, Channel)> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn from_stdin() -> Channel {
        Channel
    }

    pub(crate) fn into_stdio(self) -> Stdio {
        Stdio::null()
    }

    pub(crate) fn set_read_timeout(
        &self,
        _timeout: Option<std::time::Duration>,
    ) -> std::io::Result<()> {
        Ok(())
    }

    pub(crate) fn wait_readable(&self, _timeout: std::time::Duration) -> std::io::Result<bool> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn writable(&self) -> std::io::Result<bool> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn send_fd(&self, _byte: u8, _fd: RawFd, _child: &Child) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn recv_fd(&self) -> std::io::Result<(u8, RawFd)> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}
