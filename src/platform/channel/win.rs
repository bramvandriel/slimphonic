//! The channel on Windows: one duplex named pipe with overlapped I/O, the child's end becoming
//! its standard input. A handle travels as its value in the child, after `DuplicateHandle`.
//!
//! No end is inheritable, so no other program the app or a plugin starts holds the pipe open;
//! std hands the child an inheritable copy for the length of the spawn only.

use super::super::shm::MemoryHandle;
use std::cell::{Cell, RefCell};
use std::hash::{BuildHasher, Hasher};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::{Child, Stdio};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Console::{GetStdHandle, SetStdHandle, STD_INPUT_HANDLE};
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE, QS_ALLINPUT,
};

/// What the pipe holds each way before a write waits for the other end to read.
const PIPE_BYTES: u32 = 64 * 1024;

/// How long the app waits for the child to take the message before this one.
const WRITE_LIMIT: Duration = Duration::from_secs(2);

/// One overlapped call at a time, which may outlive the function that started it. Dropped
/// before the pipe it runs on.
struct Transfer {
    pipe: HANDLE,
    /// Boxed: the system writes to it until the call is over, wherever the `Transfer` moves.
    overlapped: Box<OVERLAPPED>,
    done: OwnedHandle,
    pending: bool,
}

impl Transfer {
    fn new(pipe: &OwnedHandle) -> Result<Self> {
        // SAFETY: a new unnamed manual-reset event nobody else closes.
        let done = unsafe { owned(CreateEventW(null(), 1, 0, null()))? };
        Ok(Self {
            pipe: pipe.as_raw_handle(),
            overlapped: Box::new(OVERLAPPED {
                hEvent: done.as_raw_handle(),
                ..Default::default()
            }),
            done,
            pending: false,
        })
    }

    /// Makes `call` (a `ReadFile` or `WriteFile` on the pipe), which may stay pending.
    fn start(&mut self, call: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32) -> Result<()> {
        if call(self.pipe, &mut *self.overlapped) == 0 {
            let error = Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
        }
        self.pending = true;
        Ok(())
    }

    /// The bytes the started call moved, or `None` when it is still pending after `timeout`.
    fn finish(&mut self, timeout: Option<Duration>) -> Result<Option<usize>> {
        let until = timeout.map(|t| Instant::now() + t);
        loop {
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            let ms = left.map_or(INFINITE, |left| {
                let rounded_up = left.as_nanos().div_ceil(1_000_000);
                rounded_up.min(INFINITE as u128 - 1) as u32
            });
            // SAFETY: a live event.
            match unsafe { WaitForSingleObject(self.done.as_raw_handle(), ms) } {
                WAIT_OBJECT_0 => break,
                // Windows may end a wait up to a timer tick early.
                WAIT_TIMEOUT if ms > 0 => {}
                WAIT_TIMEOUT => return Ok(None),
                _ => return Err(Error::last_os_error()),
            }
        }
        self.pending = false;
        let mut moved = 0;
        // SAFETY: the call `start` made on this pipe with this block, which is over.
        match unsafe { GetOverlappedResult(self.pipe, &*self.overlapped, &mut moved, 0) } {
            0 => Err(Error::last_os_error()),
            _ => Ok(Some(moved as usize)),
        }
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        if self.pending {
            let mut moved = 0;
            // SAFETY: the pipe is still open; the wait ends the system's use of the block and
            // of the buffer before either is freed.
            unsafe {
                CancelIoEx(self.pipe, &*self.overlapped);
                GetOverlappedResult(self.pipe, &*self.overlapped, &mut moved, 1);
            }
        }
    }
}

pub(crate) struct Channel {
    /// A read of no bytes, which completes when there is something to read and stays pending
    /// across timeouts; then the read itself.
    read: RefCell<Transfer>,
    write: RefCell<Transfer>,
    /// The message `write` is sending. After `write`, so it is freed later.
    outgoing: RefCell<Vec<u8>>,
    read_timeout: Cell<Option<Duration>>,
    write_limit: Option<Duration>,
    pipe: OwnedHandle,
}

// SAFETY: the raw pointers are to handles and a heap block any thread may use. A thread that
// exits takes its pending I/O with it, though: a long write it started would be cut short.
unsafe impl Send for Channel {}

impl Channel {
    /// Two connected ends: the app's, whose writes give up after `WRITE_LIMIT`, and the child's.
    pub(crate) fn pair() -> Result<(Channel, Channel)> {
        let random = std::hash::RandomState::new().build_hasher().finish();
        let name = format!(r"\\.\pipe\slimphonic-sandbox-{random:x}");
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: a NUL-terminated name; each new handle is checked and has one owner. The
        // client connects at once, so there is nothing to wait for with `ConnectNamedPipe`.
        unsafe {
            let ours = owned(CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                PIPE_BYTES,
                PIPE_BYTES,
                0,
                null(),
            ))?;
            let theirs = owned(CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            ))?;
            let ours = Channel::over(ours, Some(WRITE_LIMIT))?;
            Ok((ours, Channel::over(theirs, None)?))
        }
    }

    fn over(pipe: OwnedHandle, write_limit: Option<Duration>) -> Result<Self> {
        Ok(Self {
            read: RefCell::new(Transfer::new(&pipe)?),
            write: RefCell::new(Transfer::new(&pipe)?),
            outgoing: RefCell::default(),
            read_timeout: Cell::new(None),
            write_limit,
            pipe,
        })
    }

    /// The channel a parent made for this process: its standard input, taken away from it so
    /// that no program a plugin starts gets it.
    pub(crate) fn from_stdin() -> Channel {
        // SAFETY: a plugin host child is started with its pipe as standard input and nothing
        // else owns or closes it.
        let pipe = unsafe {
            let pipe = GetStdHandle(STD_INPUT_HANDLE);
            SetHandleInformation(pipe, HANDLE_FLAG_INHERIT, 0);
            SetStdHandle(STD_INPUT_HANDLE, null_mut());
            OwnedHandle::from_raw_handle(pipe)
        };
        Channel::over(pipe, None).expect("a new process can create two events")
    }

    /// This end as a child's stdin, for the spawn.
    pub(crate) fn into_stdio(self) -> Stdio {
        Stdio::from(self.pipe)
    }

    pub(crate) fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<()> {
        self.read_timeout.set(timeout);
        Ok(())
    }

    /// Waits at most `timeout` for something to read, or the other end closing. A message for
    /// one of the calling thread's windows ends the wait early, for the child's loop to handle.
    pub(crate) fn wait_readable(&self, timeout: Duration) -> Result<bool> {
        if self.readable(Some(Duration::ZERO))? {
            return Ok(true);
        }
        let done = self.read.borrow().done.as_raw_handle();
        let (ms, any) = (timeout.as_millis() as u32, QS_ALLINPUT);
        // SAFETY: a live event.
        unsafe { MsgWaitForMultipleObjectsEx(1, &done, ms, any, MWMO_INPUTAVAILABLE) };
        self.readable(Some(Duration::ZERO))
    }

    fn readable(&self, timeout: Option<Duration>) -> Result<bool> {
        let mut read = self.read.borrow_mut();
        let started = match read.pending {
            true => Ok(()),
            // SAFETY: a live pipe and overlapped block; no byte is written.
            false => read.start(|pipe, overlapped| unsafe {
                ReadFile(pipe, null_mut(), 0, null_mut(), overlapped)
            }),
        };
        match started.and_then(|()| read.finish(timeout)) {
            Err(error) if !closed(&error) => Err(error),
            Ok(None) => Ok(false),
            _ => Ok(true),
        }
    }

    fn receive(&self, buf: &mut [u8]) -> Result<usize> {
        if !self.readable(self.read_timeout.get())? {
            return Err(ErrorKind::TimedOut.into());
        }
        let mut read = self.read.borrow_mut();
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: `buf` outlives the call, which is over before this returns.
        let started = read.start(|pipe, overlapped| unsafe {
            ReadFile(pipe, buf.as_mut_ptr(), len, null_mut(), overlapped)
        });
        // Ends at once: `readable` just said yes, and this end is the only reader.
        match started.and_then(|()| read.finish(None)) {
            Err(error) if closed(&error) => Ok(0),
            got => got.map(Option::unwrap_or_default),
        }
    }

    /// Whether a message would be taken now without waiting: the one before it has left.
    pub(crate) fn writable(&self) -> Result<bool> {
        self.sent(Some(Duration::ZERO))
    }

    fn sent(&self, timeout: Option<Duration>) -> Result<bool> {
        let mut write = self.write.borrow_mut();
        Ok(!write.pending || write.finish(timeout)?.is_some())
    }

    /// Takes the whole of `buf` and leaves it to the system to send. Only a message before it
    /// that the other end has not read makes this wait, and after the limit fail with none of
    /// `buf` sent. The earlier one stays pending: cancelled, it would leave half a message.
    fn post(&self, buf: &[u8]) -> Result<usize> {
        if !self.sent(self.write_limit)? {
            return Err(ErrorKind::TimedOut.into());
        }
        let mut outgoing = self.outgoing.borrow_mut();
        outgoing.clear();
        outgoing.extend_from_slice(&buf[..buf.len().min(u32::MAX as usize)]);
        let (bytes, len) = (outgoing.as_ptr(), outgoing.len() as u32);
        // SAFETY: `outgoing` is neither changed nor freed while the write is pending.
        self.write.borrow_mut().start(|pipe, overlapped| unsafe {
            WriteFile(pipe, bytes, len, null_mut(), overlapped)
        })?;
        Ok(len as usize)
    }

    /// Sends one byte and the value of a copy of `handle` made in `child`, which owns it.
    pub(crate) fn send_fd(&self, byte: u8, handle: MemoryHandle, child: &Child) -> Result<()> {
        let mut copy = null_mut();
        // SAFETY: two live process handles, a live handle of ours and a live out pointer.
        let copied = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                handle,
                child.as_raw_handle(),
                &mut copy,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if copied == 0 {
            return Err(Error::last_os_error());
        }
        let mut message = [byte; 9];
        message[1..].copy_from_slice(&(copy as u64).to_le_bytes());
        self.post(&message).map(drop)
    }

    /// Receives one byte and the handle sent with it; the caller owns it.
    pub(crate) fn recv_fd(&self) -> Result<(u8, MemoryHandle)> {
        let mut message = [0; 9];
        // Sent in one write the pipe's buffer has room for, so it arrives in one read.
        if self.receive(&mut message)? != message.len() {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let [byte, handle @ ..] = message;
        Ok((byte, u64::from_le_bytes(handle) as MemoryHandle))
    }
}

impl Read for Channel {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.receive(buf)
    }
}

impl Write for Channel {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        self.post(buf)
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Whether the other end is gone: the end of the stream for a reader.
fn closed(error: &Error) -> bool {
    let code = error.raw_os_error().map(|code| code as u32);
    matches!(code, Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED))
}

/// The handle the last call made, which nothing else owns, or why it made none.
unsafe fn owned(handle: HANDLE) -> Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(Error::last_os_error());
    }
    // SAFETY: a valid handle of the caller's.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::shm::SharedMemory;

    fn read(from: &mut Channel, len: usize) -> Vec<u8> {
        let _ = from.set_read_timeout(Some(Duration::from_secs(5)));
        let mut got = vec![0; len];
        from.read_exact(&mut got).unwrap();
        got
    }

    #[test]
    fn a_read_times_out_and_the_message_after_it_arrives() {
        let (mut ours, mut theirs) = Channel::pair().unwrap();
        let _ = ours.set_read_timeout(Some(Duration::from_millis(30)));
        let early = ours.read(&mut [0]).unwrap_err();
        assert_eq!(early.kind(), ErrorKind::TimedOut);
        assert!(!ours.wait_readable(Duration::ZERO).unwrap());
        theirs.write_all(b"R").unwrap();
        assert_eq!(read(&mut ours, 1), b"R");
    }

    #[test]
    fn a_write_the_app_gives_up_leaves_the_stream_whole_and_the_child_never_gives_up() {
        let (mut ours, mut theirs) = Channel::pair().unwrap();
        let long: Vec<u8> = (0..PIPE_BYTES * 2 + 3).map(|i| (i % 251) as u8).collect();
        ours.write_all(&long).unwrap();
        theirs.write_all(&long).unwrap();
        assert!(!ours.writable().unwrap());
        let (child_end, sent) = (&mut theirs, &long);
        // `ours` moves in: a failed assert drops it, which ends the child's wait.
        let mut ours = std::thread::scope(move |scope| {
            let child = scope.spawn(|| child_end.write_all(b"pong"));
            let late = ours.write_all(b"never sent").unwrap_err();
            assert_eq!(late.kind(), ErrorKind::TimedOut);
            std::thread::sleep(Duration::from_millis(300));
            assert!(read(&mut ours, sent.len()) == *sent);
            child.join().unwrap().unwrap();
            ours
        });
        assert!(read(&mut theirs, long.len()) == long);
        ours.write_all(b"ping").unwrap();
        assert_eq!(read(&mut theirs, 4), b"ping");
        assert_eq!(read(&mut ours, 4), b"pong");
        ours.write_all(&long).unwrap();
        drop(theirs);
        assert!(ours.writable().is_err(), "the pending write's failure");
    }

    #[test]
    fn no_mapping_bell_event_or_pipe_end_is_inherited_by_other_children() {
        let memory = SharedMemory::create(4096).unwrap();
        let sleeper = crate::platform::doorbell::Sleeper::new().unwrap();
        let (ours, theirs) = Channel::pair().unwrap();
        for handle in [
            memory.fd(),
            sleeper.0.as_raw_handle(),
            ours.read.borrow().pipe,
            theirs.read.borrow().pipe,
        ] {
            let mut flags = 0;
            // SAFETY: a live handle and a live out pointer.
            assert_ne!(unsafe { GetHandleInformation(handle, &mut flags) }, 0);
            assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
        }
    }
}
