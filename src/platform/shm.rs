//! Memory two processes share without a file name: an anonymous `memfd` the parent creates and
//! hands to the child over a socket (`channel.rs`), and the child maps by `from_fd`.
//!
//! Every page is populated and touched, then locked, before anyone relies on it, so the audio
//! thread never takes a page fault on the block. A refused `mlock` (the memlock limit) is
//! logged and the block still works.

use super::fd::RawFd;

/// A shared mapping that unmaps itself and closes its fd on drop. Reads and writes through
/// `as_ptr` follow whatever protocol the two sides agree on; this type only owns the pages.
pub(crate) struct SharedMemory {
    base: *mut u8,
    len: usize,
    fd: RawFd,
}

// SAFETY: the mapping is plain memory; who reads or writes it when is the users' protocol.
unsafe impl Send for SharedMemory {}
unsafe impl Sync for SharedMemory {}

impl SharedMemory {
    pub(crate) fn as_ptr(&self) -> *mut u8 {
        self.base
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// The fd to pass to the other process.
    #[cfg_attr(not(test), allow(dead_code))] // the parent sends it (sandbox unit U2a)
    pub(crate) fn fd(&self) -> RawFd {
        self.fd
    }
}

#[cfg(target_os = "linux")]
impl SharedMemory {
    /// A new zero-filled block of `len` bytes, close-on-exec.
    #[cfg_attr(not(test), allow(dead_code))] // the parent creates it (sandbox unit U2a)
    pub(crate) fn create(len: usize) -> std::io::Result<Self> {
        // SAFETY: a NUL-terminated name and valid flags.
        let fd = unsafe { libc::memfd_create(c"slimphonic-sandbox".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `fd` is the memfd just created.
        if unsafe { libc::ftruncate(fd, len as libc::off_t) } != 0 {
            let error = std::io::Error::last_os_error();
            // SAFETY: closing the fd this function owns.
            unsafe { libc::close(fd) };
            return Err(error);
        }
        Self::map(fd, len)
    }

    /// Maps a block another process created, taking over `fd` (received by `Channel::recv_fd`).
    pub(crate) fn from_fd(fd: RawFd, len: usize) -> std::io::Result<Self> {
        Self::map(fd, len)
    }

    fn map(fd: RawFd, len: usize) -> std::io::Result<Self> {
        // SAFETY: a fresh shared mapping of an fd we own; the result is checked.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_POPULATE,
                fd,
                0,
            )
        };
        if base == libc::MAP_FAILED {
            let error = std::io::Error::last_os_error();
            // SAFETY: closing the fd this function owns.
            unsafe { libc::close(fd) };
            return Err(error);
        }
        let base = base.cast::<u8>();
        // SAFETY: the sysconf query has no preconditions.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as usize;
        for offset in (0..len).step_by(page) {
            // An atomic read-modify-write faults the page in writable and cannot undo a
            // store the other process makes meanwhile.
            // SAFETY: `offset < len`, inside the mapping; a byte is always aligned.
            unsafe {
                (*base.add(offset).cast::<std::sync::atomic::AtomicU8>())
                    .fetch_or(0, std::sync::atomic::Ordering::Relaxed)
            };
        }
        // SAFETY: locking the mapping just made.
        if unsafe { libc::mlock(base.cast(), len) } != 0 {
            eprintln!(
                "sandbox: could not lock {len} bytes of shared memory: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(Self { base, len, fd })
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        // SAFETY: the mapping and the fd are this value's own and used nowhere after this.
        unsafe {
            libc::munmap(self.base.cast(), self.len);
            libc::close(self.fd);
        }
    }
}

/// No shared memory yet: a load that needs it reports why.
// WINDOWS: `CreateFileMappingW` and `MapViewOfFile`; the fd becomes an inherited handle
// (`DuplicateHandle` into the child), `from_fd` takes that handle.
#[cfg(not(target_os = "linux"))]
impl SharedMemory {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn create(_len: usize) -> std::io::Result<Self> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn from_fd(_fd: RawFd, _len: usize) -> std::io::Result<Self> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}
