use std::cell::UnsafeCell;

/// The crash record's file layout, shared by the handlers (below, and `signals/win.rs`) and
/// `crash_record.rs`'s reader: a `RecordHeader`, then `stack_words` 8-byte words copied from the
/// stack pointer up, then the text of `/proc/self/maps` (on Windows the loaded modules in the
/// same form) to the end of the file. Native byte order: the file is read back
/// by the same build on the same machine.
pub(crate) const RECORD_MAGIC: u64 = u64::from_ne_bytes(*b"SLIMCRSH");
pub(crate) const RECORD_VERSION: u32 = 1;
/// The most stack words a record holds.
pub(crate) const MAX_STACK_WORDS: usize = 2048;
pub(crate) const THREAD_NAME_BYTES: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RecordHeader {
    pub magic: u64,
    pub version: u32,
    /// The signal, `EXIT_RECORD_SIGNAL` for an `exit` call or `EXCEPTION_RECORD_SIGNAL`.
    pub signal: i32,
    /// `si_code`: above 0 when the kernel raised it (a fault), 0 or below for `kill`/`raise`;
    /// the exit status in an exit record, the exception code in a Windows one.
    pub code: i32,
    pub stack_words: u32,
    pub fault_address: u64,
    pub instruction: u64,
    pub stack_pointer: u64,
    /// `/proc/thread-self/comm`: NUL padded, with its trailing newline when it fits.
    pub thread: [u8; THREAD_NAME_BYTES],
}

pub(crate) const HEADER_BYTES: usize = std::mem::size_of::<RecordHeader>();

impl RecordHeader {
    /// The header at the start of `bytes`, when it has the right magic and version.
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        let at = |from: usize, len: usize| bytes.get(from..from + len);
        let u32_at = |from| Some(u32::from_ne_bytes(at(from, 4)?.try_into().ok()?));
        let u64_at = |from| Some(u64::from_ne_bytes(at(from, 8)?.try_into().ok()?));
        let header = RecordHeader {
            magic: u64_at(0)?,
            version: u32_at(8)?,
            signal: u32_at(12)? as i32,
            code: u32_at(16)? as i32,
            stack_words: u32_at(20)?,
            fault_address: u64_at(24)?,
            instruction: u64_at(32)?,
            stack_pointer: u64_at(40)?,
            thread: at(48, THREAD_NAME_BYTES)?.try_into().ok()?,
        };
        (header.magic == RECORD_MAGIC && header.version == RECORD_VERSION).then_some(header)
    }
}

/// Records where the process died: installs handlers for SIGSEGV, SIGBUS, SIGILL, SIGFPE and
/// SIGABRT that write one record to `file` (the layout above) and then hand the signal on to
/// the action that was there before (std's stack-overflow handler, or the default), so the
/// process dies exactly as it would have, core dump included. Call it after `main` starts, so
/// std's own handlers are the "before". Installed once; a second call does nothing. The
/// folder of `file` is made here; the handler only opens the file.
#[cfg(target_os = "linux")]
pub(crate) fn install_crash_recorder(file: &std::path::Path) {
    use std::sync::Once;
    static INSTALLED: Once = Once::new();

    INSTALLED.call_once(|| {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if !recorder::store_path(file) {
            return;
        }
        for (index, signal) in recorder::SIGNALS.into_iter().enumerate() {
            // SAFETY: a zeroed `sigaction` with the handler, SA_SIGINFO | SA_ONSTACK and an
            // empty mask; the old action goes into the static slot the handler restores from,
            // written here before any fault can read it.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = recorder::handler
                    as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void)
                    as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, recorder::old_action(index));
            }
        }
    });
}

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub(crate) use win::install_crash_recorder;

/// Crashes go unrecorded on this system yet.
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn install_crash_recorder(_file: &std::path::Path) {}

/// Static storage a crash handler writes without a lock: one crashing thread is let in, and
/// what is set at install time is written before any handler is installed.
struct Slot<T>(UnsafeCell<T>);
// SAFETY: see above; no two threads touch one slot at once.
unsafe impl<T> Sync for Slot<T> {}

/// A record's `signal` when it holds a Windows exception; its `code` is then the exception code.
pub(crate) const EXCEPTION_RECORD_SIGNAL: i32 = -1;

/// A record's `signal` when it records an `exit` call rather than a signal (no signal is 0);
/// its `code` is then the exit status.
pub(crate) const EXIT_RECORD_SIGNAL: i32 = 0;

/// What a process ends with after an `exit` the app did not make (EX_SOFTWARE): nonzero, so
/// it is a crash, not a quit.
pub(crate) const EXIT_BEHIND_OUR_BACK: i32 = 70;

/// Where the GUI run is, for the exit hook: `Running` from the hook's install, `Closing` once
/// the app shuts down on purpose, `Ended` once the window loop has returned (or before any
/// install, so a process without the hook never reads it as running).
mod run_state {
    pub(super) const ENDED: u8 = 0;
    pub(super) const RUNNING: u8 = 1;
    pub(super) const CLOSING: u8 = 2;
}
static RUN_STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(run_state::ENDED);

/// The app's own shutdown has begun: an `exit` from here on is a plugin quitting during the
/// user's quit, recorded, not reported as a crash.
pub(crate) fn mark_run_closing() {
    use std::sync::atomic::Ordering;
    let _ = RUN_STATE.compare_exchange(
        run_state::RUNNING,
        run_state::CLOSING,
        Ordering::SeqCst,
        Ordering::SeqCst,
    );
}

/// The run is over on purpose: the coming `exit` is the app's own, and on Windows a record can
/// only be of a fault that was handled, so it goes.
pub(crate) fn mark_run_ended() {
    RUN_STATE.store(run_state::ENDED, std::sync::atomic::Ordering::SeqCst);
    #[cfg(windows)]
    win::forget_record();
}

/// Held in `main`: a panic unwinding out of it ends through `exit(101)`, which is a panic, not
/// an exit behind the app's back, so it is left to end as before. Not `mark_run_ended`: a panic
/// is no good end, so a record stays.
pub(crate) struct RunEndsOnUnwind;

impl Drop for RunEndsOnUnwind {
    fn drop(&mut self) {
        if std::thread::panicking() {
            RUN_STATE.store(run_state::ENDED, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// Records an `exit` called while the app runs (a plugin quitting the process): a hook that
/// libc runs inside `exit` writes a record to the crash recorder's file (`signal` =
/// `EXIT_RECORD_SIGNAL`, the stack from the hook up, the maps) and ends the process with
/// `_exit`, so no further exit handler or destructor runs while other threads still work.
/// Running, it ends with `EXIT_BEHIND_OUR_BACK`; Closing, it also removes `marker` (this
/// process's session marker) and ends with 0, so the user's quit stays a quit; Ended, it does
/// nothing. Call after `install_crash_recorder`, whose file it writes. Installed once.
#[cfg(target_os = "linux")]
pub(crate) fn install_exit_recorder(marker: Option<&std::path::Path>) {
    use std::sync::atomic::Ordering;
    use std::sync::Once;
    static INSTALLED: Once = Once::new();

    INSTALLED.call_once(|| {
        if let Some(marker) = marker {
            recorder::store_marker(marker);
        }
        if recorder::register_exit_hook() {
            RUN_STATE.store(run_state::RUNNING, Ordering::SeqCst);
        }
    });
}

/// Exits go unrecorded on this system yet.
// WINDOWS: no exit hook sees `ExitProcess`; `DLL_PROCESS_DETACH` with a non-null reserved
// argument in a DLL of our own is the nearest seam.
#[cfg(not(target_os = "linux"))]
pub(crate) fn install_exit_recorder(_marker: Option<&std::path::Path>) {}

/// The handler, the exit hook and the statics they work in. Everything they touch is allocated
/// before the first signal: a fault may have struck inside `malloc`, and an `exit` may come
/// while another thread holds any lock, so neither allocates, takes a lock or formats, and they
/// call only `open`, `read`, `write`, `close`, `unlink`, `process_vm_readv`, `getpid`,
/// `sigaction`, `raise`, `nanosleep` and `_exit` (all async-signal-safe).
#[cfg(target_os = "linux")]
pub(crate) mod recorder {
    use super::*;
    use std::ffi::{c_int, c_void};
    use std::mem::MaybeUninit;
    use std::sync::atomic::{AtomicBool, Ordering};

    pub(super) const SIGNALS: [c_int; 5] = [
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGILL,
        libc::SIGFPE,
        libc::SIGABRT,
    ];
    const PATH_BYTES: usize = 512;
    const COPY_BYTES: usize = 16 * 1024;

    static PATH: Slot<[u8; PATH_BYTES]> = Slot(UnsafeCell::new([0; PATH_BYTES]));
    /// This process's session marker, which the exit hook removes in the Closing state.
    static MARKER: Slot<[u8; PATH_BYTES]> = Slot(UnsafeCell::new([0; PATH_BYTES]));
    static OLD_ACTIONS: Slot<[MaybeUninit<libc::sigaction>; 5]> =
        Slot(UnsafeCell::new([MaybeUninit::zeroed(); 5]));
    static STACK: Slot<[u64; MAX_STACK_WORDS]> = Slot(UnsafeCell::new([0; MAX_STACK_WORDS]));
    static COPY: Slot<[u8; COPY_BYTES]> = Slot(UnsafeCell::new([0; COPY_BYTES]));
    /// The first thread to crash writes the record; any other waits for it (`WRITTEN`, at most
    /// `WAIT_FOR_RECORD_MS`) before it chains, so its own death does not cut the record short.
    static CLAIMED: AtomicBool = AtomicBool::new(false);
    static WRITTEN: AtomicBool = AtomicBool::new(false);
    /// Bounded: a second fault on the writing thread itself waits for a record nobody finishes.
    const WAIT_FOR_RECORD_MS: u32 = 2000;

    /// Copies `file` NUL-terminated into the handler's buffer; false when it does not fit.
    pub(super) fn store_path(file: &std::path::Path) -> bool {
        // SAFETY: only `install_crash_recorder` (once, before the handlers) and a test write it.
        store_into(unsafe { &mut *PATH.0.get() }, file)
    }

    /// Copies `file` NUL-terminated into the exit hook's marker buffer.
    pub(super) fn store_marker(file: &std::path::Path) -> bool {
        // SAFETY: only `install_exit_recorder` writes it, once, before the hook is registered.
        store_into(unsafe { &mut *MARKER.0.get() }, file)
    }

    fn store_into(buffer: &mut [u8; PATH_BYTES], file: &std::path::Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let bytes = file.as_os_str().as_bytes();
        if bytes.len() >= PATH_BYTES || bytes.contains(&0) {
            return false;
        }
        buffer[..bytes.len()].copy_from_slice(bytes);
        buffer[bytes.len()] = 0;
        true
    }

    // glibc's `on_exit`, which hands the hook the exit status; the libc crate does not bind it.
    #[cfg(target_env = "gnu")]
    extern "C" {
        fn on_exit(function: extern "C" fn(c_int, *mut c_void), arg: *mut c_void) -> c_int;
    }

    /// Registers `exit_hook` with libc; false when it refused.
    pub(super) fn register_exit_hook() -> bool {
        // SAFETY: registers a plain `extern "C"` function with no argument to keep alive.
        #[cfg(target_env = "gnu")]
        unsafe {
            on_exit(exit_hook, std::ptr::null_mut()) == 0
        }
        // Without `on_exit` the status is unknown and recorded as 0.
        #[cfg(not(target_env = "gnu"))]
        {
            extern "C" fn without_status() {
                exit_hook(0, std::ptr::null_mut());
            }
            // SAFETY: as above.
            unsafe { libc::atexit(without_status) == 0 }
        }
    }

    /// Runs inside `exit` on the thread that called it (see `install_exit_recorder`).
    extern "C" fn exit_hook(status: c_int, _arg: *mut c_void) {
        let state = RUN_STATE.load(Ordering::SeqCst);
        if state == run_state::ENDED {
            return;
        }
        // SAFETY: the record's own discipline (one writer through `CLAIMED`, static buffers);
        // `MARKER` is NUL-terminated (empty when never stored, so the unlink fails harmlessly).
        unsafe {
            if !CLAIMED.swap(true, Ordering::AcqRel) {
                write_exit_record(status);
                WRITTEN.store(true, Ordering::Release);
            } else {
                wait_for_record();
            }
            if state == run_state::CLOSING {
                libc::unlink((*MARKER.0.get()).as_ptr().cast());
                libc::_exit(0);
            }
            libc::_exit(EXIT_BEHIND_OUR_BACK);
        }
    }

    /// The exit record: the stack from this frame up (the hook, libc's exit path, its caller).
    ///
    /// # Safety
    /// As `write_parts`.
    #[inline(never)]
    unsafe fn write_exit_record(status: c_int) {
        let here = 0u64;
        let stack_pointer = std::ptr::from_ref(std::hint::black_box(&here)) as u64;
        write_parts(EXIT_RECORD_SIGNAL, status, 0, 0, stack_pointer);
    }

    /// Waits, at most `WAIT_FOR_RECORD_MS`, for the thread that claimed the record to finish it.
    unsafe fn wait_for_record() {
        let millisecond = libc::timespec {
            tv_sec: 0,
            tv_nsec: 1_000_000,
        };
        for _ in 0..WAIT_FOR_RECORD_MS {
            if WRITTEN.load(Ordering::Acquire) {
                break;
            }
            libc::nanosleep(&millisecond, std::ptr::null_mut());
        }
    }

    pub(super) fn old_action(index: usize) -> *mut libc::sigaction {
        // SAFETY: `index` is below 5; `MaybeUninit<T>` has `T`'s layout.
        unsafe { (*OLD_ACTIONS.0.get())[index].as_mut_ptr() }
    }

    pub(super) extern "C" fn handler(
        signal: c_int,
        info: *mut libc::siginfo_t,
        context: *mut c_void,
    ) {
        // SAFETY: the kernel passes a valid `siginfo_t`; errno is restored for the code the
        // signal interrupted.
        unsafe {
            let errno = *libc::__errno_location();
            if !CLAIMED.swap(true, Ordering::AcqRel) {
                write_record(signal, info, context);
                WRITTEN.store(true, Ordering::Release);
            } else {
                wait_for_record();
            }
            if let Some(index) = SIGNALS.iter().position(|s| *s == signal) {
                libc::sigaction(signal, old_action(index), std::ptr::null_mut());
                // A fault (code above 0) returns, so the instruction runs again under the old
                // action; a `kill`, `raise` or `abort` would not fault again, so it is re-sent.
                if (*info).si_code <= 0 {
                    libc::raise(signal);
                }
            }
            *libc::__errno_location() = errno;
        }
    }

    /// Writes the record to the stored path; any failure just ends it early.
    ///
    /// # Safety
    /// Called in a signal handler with the kernel's `info` and `context` (or, in a test,
    /// valid stand-ins) by at most one thread.
    pub(super) unsafe fn write_record(
        signal: c_int,
        info: *const libc::siginfo_t,
        context: *const c_void,
    ) {
        let (instruction, stack_pointer) = registers(context);
        write_parts(
            signal,
            (*info).si_code,
            (*info).si_addr() as u64,
            instruction,
            stack_pointer,
        );
    }

    /// Writes one record from its header fields, the stack from `stack_pointer` up and the maps.
    ///
    /// # Safety
    /// At most one thread at a time (`CLAIMED`), after `store_path`.
    unsafe fn write_parts(
        signal: c_int,
        code: c_int,
        fault_address: u64,
        instruction: u64,
        stack_pointer: u64,
    ) {
        let fd = libc::open(
            (*PATH.0.get()).as_ptr().cast(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        );
        if fd < 0 {
            return;
        }
        let stack = &mut *STACK.0.get();
        let words = copy_stack(stack_pointer, stack);
        let mut header = RecordHeader {
            magic: RECORD_MAGIC,
            version: RECORD_VERSION,
            signal,
            code,
            stack_words: words as u32,
            fault_address,
            instruction,
            stack_pointer,
            thread: [0; THREAD_NAME_BYTES],
        };
        let comm = libc::open(
            c"/proc/thread-self/comm".as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC,
        );
        if comm >= 0 {
            libc::read(comm, header.thread.as_mut_ptr().cast(), THREAD_NAME_BYTES);
            libc::close(comm);
        }
        let ok = write_all(fd, std::ptr::from_ref(&header).cast(), HEADER_BYTES)
            && write_all(fd, stack.as_ptr().cast(), words * 8);
        if ok {
            copy_file(c"/proc/self/maps", fd);
        }
        libc::close(fd);
    }

    /// The instruction and stack pointers the fault interrupted.
    #[cfg(target_arch = "x86_64")]
    unsafe fn registers(context: *const c_void) -> (u64, u64) {
        if context.is_null() {
            return (0, 0);
        }
        let registers = &(*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs;
        (
            registers[libc::REG_RIP as usize] as u64,
            registers[libc::REG_RSP as usize] as u64,
        )
    }

    /// Other CPUs record no registers yet.
    #[cfg(not(target_arch = "x86_64"))]
    unsafe fn registers(_context: *const c_void) -> (u64, u64) {
        (0, 0)
    }

    /// Copies the words from `stack_pointer` up into `into`; an unmapped page ends the copy
    /// (`process_vm_readv` reports the bytes read so far) instead of faulting again.
    unsafe fn copy_stack(stack_pointer: u64, into: &mut [u64; MAX_STACK_WORDS]) -> usize {
        if stack_pointer == 0 {
            return 0;
        }
        let bytes = MAX_STACK_WORDS * 8;
        let local = libc::iovec {
            iov_base: into.as_mut_ptr().cast(),
            iov_len: bytes,
        };
        let remote = libc::iovec {
            iov_base: stack_pointer as *mut c_void,
            iov_len: bytes,
        };
        let read = libc::process_vm_readv(libc::getpid(), &local, 1, &remote, 1, 0);
        usize::try_from(read).map_or(0, |n| n / 8)
    }

    unsafe fn write_all(fd: c_int, mut from: *const c_void, mut len: usize) -> bool {
        while len > 0 {
            let wrote = libc::write(fd, from, len);
            if wrote < 0 && *libc::__errno_location() == libc::EINTR {
                continue;
            }
            if wrote <= 0 {
                return false;
            }
            from = from.cast::<u8>().add(wrote as usize).cast();
            len -= wrote as usize;
        }
        true
    }

    /// Appends the file at `path` to `fd`, through the static buffer.
    unsafe fn copy_file(path: &std::ffi::CStr, fd: c_int) {
        let source = libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
        if source < 0 {
            return;
        }
        let buffer = &mut *COPY.0.get();
        loop {
            let read = libc::read(source, buffer.as_mut_ptr().cast(), COPY_BYTES);
            if read < 0 && *libc::__errno_location() == libc::EINTR {
                continue;
            }
            if read <= 0 || !write_all(fd, buffer.as_ptr().cast(), read as usize) {
                break;
            }
        }
        libc::close(source);
    }

    /// For a test: the record of a stand-in fault on the calling thread, no signal sent.
    #[cfg(test)]
    pub(crate) fn write_test_record() {
        // SAFETY: an all-zero `siginfo_t` is valid; no context means no registers.
        unsafe {
            let info: libc::siginfo_t = std::mem::zeroed();
            write_record(libc::SIGSEGV, &info, std::ptr::null());
        }
    }

    /// For a test: the exit hook's record with `status`, no claim taken and no `_exit`.
    #[cfg(test)]
    pub(crate) fn write_test_exit_record(status: c_int) {
        // SAFETY: the caller's test holds the record path alone.
        unsafe { write_exit_record(status) }
    }
}

/// For a test: points the handler's file at `file` without installing any handler.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn store_test_record_path(file: &std::path::Path) {
    assert!(recorder::store_path(file));
}
