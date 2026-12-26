//! Memory two processes share without a file name: an anonymous `memfd` (on Windows a mapping
//! of the paging file) the parent creates and hands to the child over a socket (`channel.rs`),
//! and the child maps by `from_fd`.
//!
//! Every page is populated and touched, then locked, before anyone relies on it, so the audio
//! thread never takes a page fault on the block. A refused lock (the memlock limit, on Windows
//! the working set's) is logged and the block still works.

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::*;

/// What names the block within one process: an fd, on Windows a handle.
#[cfg(not(windows))]
pub(crate) type MemoryHandle = super::fd::RawFd;
#[cfg(windows)]
pub(crate) type MemoryHandle = std::os::windows::io::RawHandle;

/// A shared mapping that unmaps itself and closes its fd on drop. Reads and writes through
/// `as_ptr` follow whatever protocol the two sides agree on; this type only owns the pages.
pub(crate) struct SharedMemory {
    base: *mut u8,
    len: usize,
    fd: MemoryHandle,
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
    pub(crate) fn fd(&self) -> MemoryHandle {
        self.fd
    }
}

/// Faults in, writable, every page of the live mapping of `len` bytes at `base`.
#[cfg(any(target_os = "linux", windows))]
unsafe fn touch(base: *mut u8, len: usize, page: usize) {
    for offset in (0..len).step_by(page) {
        // An atomic read-modify-write faults the page in writable and cannot undo a
        // store the other process makes meanwhile.
        // SAFETY: `offset < len`, inside the mapping; a byte is always aligned.
        unsafe {
            (*base.add(offset).cast::<std::sync::atomic::AtomicU8>())
                .fetch_or(0, std::sync::atomic::Ordering::Relaxed)
        };
    }
}

#[cfg(target_os = "linux")]
impl SharedMemory {
    /// A new zero-filled block of `len` bytes, close-on-exec.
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
    pub(crate) fn from_fd(fd: MemoryHandle, len: usize) -> std::io::Result<Self> {
        Self::map(fd, len)
    }

    fn map(fd: MemoryHandle, len: usize) -> std::io::Result<Self> {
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
        // LINUX-CHECK: turn on Crash protection for a plugin: it plays without a dropout.
        // SAFETY: the mapping just made.
        unsafe { touch(base, len, page) };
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
        #[cfg(windows)]
        // SAFETY: as above.
        unsafe {
            let view = self.base.cast();
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view });
            CloseHandle(self.fd);
        }
    }
}

#[cfg(windows)]
impl SharedMemory {
    /// A new zero-filled block of `len` bytes, which no child process inherits.
    pub(crate) fn create(len: usize) -> std::io::Result<Self> {
        let (no_file, none) = (INVALID_HANDLE_VALUE, std::ptr::null());
        let (high, low) = ((len as u64 >> 32) as u32, len as u32);
        // SAFETY: no file, no attributes and no name; a null handle is checked.
        let handle =
            unsafe { CreateFileMappingW(no_file, none, PAGE_READWRITE, high, low, none.cast()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        Self::from_fd(handle, len)
    }

    /// Maps a block, taking over the handle `fd` (a new one, or `Channel::recv_fd`'s).
    pub(crate) fn from_fd(fd: MemoryHandle, len: usize) -> std::io::Result<Self> {
        // SAFETY: a fresh view of a handle we own; the result is checked.
        let view = unsafe { MapViewOfFile(fd, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, len) };
        let base = view.Value.cast::<u8>();
        // Its drop closes the handle when there is no view.
        let block = Self { base, len, fd };
        if base.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the mapping just made; 4096 is the page size of every Windows we build for.
        unsafe { touch(base, len, 4096) };
        // SAFETY: locking the mapping just made.
        if unsafe { VirtualLock(view.Value, len) } == 0 {
            eprintln!(
                "sandbox: could not lock {len} bytes of shared memory: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(block)
    }
}

/// No shared memory yet: a load that needs it reports why.
#[cfg(not(any(target_os = "linux", windows)))]
impl SharedMemory {
    pub(crate) fn create(_len: usize) -> std::io::Result<Self> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn from_fd(_fd: MemoryHandle, _len: usize) -> std::io::Result<Self> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}
