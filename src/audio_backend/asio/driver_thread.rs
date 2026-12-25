//! The one thread a driver is created, called and released on: every driver is registered for
//! an apartment-threaded caller, and fails or crashes from any other thread. It sleeps on
//! window messages and commands together. A command has a time limit, because the caller is
//! the GUI thread: a driver that does not answer in time is barred for this run and its thread
//! abandoned, which cleans up after itself if the driver ever returns.

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{
    channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::core::{w, GUID};
use windows_sys::Win32::System::Com::{
    CLSIDFromString, CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, INFINITE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW,
    TranslateMessage, MSG, PM_REMOVE, QS_ALLINPUT, WS_OVERLAPPED,
};

use super::api::{Driver, DriverError, Instance};
use crate::audio_backend::driver_stopped_responding;
use crate::lock::LockIgnorePoison;

/// How long a caller waits for the driver.
#[derive(Clone, Copy)]
pub struct Limits {
    /// Creating and initialising it (ASIO4ALL takes 0.9 s).
    pub init: Duration,
    /// Every other command.
    pub command: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            init: Duration::from_secs(5),
            command: Duration::from_secs(2),
        }
    }
}

/// The names of the drivers that stopped answering in this run.
#[derive(Clone, Default)]
pub struct Barred(Arc<Mutex<Vec<String>>>);

impl Barred {
    pub fn contains(&self, name: &str) -> bool {
        self.0.lock_ignore_poison().iter().any(|n| n == name)
    }
}

/// An auto-reset event: a set before the wait is not lost.
fn wake_event() -> std::io::Result<Arc<OwnedHandle>> {
    let handle = unsafe { CreateEventW(null(), 0, 0, null()) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a fresh handle nobody else closes.
    Ok(Arc::new(unsafe { OwnedHandle::from_raw_handle(handle) }))
}

type Command = Box<dyn FnOnce(&mut Driver) + Send>;

pub struct DriverThread {
    name: String,
    /// `None` once closed or barred; the thread ends when it is gone.
    commands: Option<Sender<Command>>,
    wake: Arc<OwnedHandle>,
    /// Disconnects when the thread has released the driver.
    ended: Receiver<()>,
    pub limit: Duration,
    barred: Barred,
}

impl DriverThread {
    /// Starts the thread and initialises the driver `create` makes on it.
    pub fn open(
        name: &str,
        create: impl FnOnce() -> Result<Instance, DriverError> + Send + 'static,
        limits: Limits,
        barred: Barred,
    ) -> Result<Self, String> {
        if barred.contains(name) {
            return Err(driver_stopped_responding(name));
        }
        let os_error =
            |e: std::io::Error| DriverError::Code(e.raw_os_error().unwrap_or(0)).text(name);
        let wake = wake_event().map_err(os_error)?;
        let (commands, queue) = channel::<Command>();
        let (ended_tx, ended) = sync_channel(0);
        let (ready_tx, ready) = sync_channel(1);
        let thread_wake = wake.clone();
        // no settings on this thread: it only calls the driver
        std::thread::Builder::new()
            .name("audio driver".to_string())
            .spawn(move || {
                // Held to the end: its drop says the driver is gone.
                let _ended: SyncSender<()> = ended_tx;
                let entered = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
                match create().and_then(Driver::init) {
                    Ok(mut driver) => {
                        let _ = ready_tx.send(Ok(()));
                        serve(&mut driver, &queue, &thread_wake);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
                if entered >= 0 {
                    unsafe { CoUninitialize() };
                }
            })
            .map_err(os_error)?;
        let mut thread = Self {
            name: name.to_string(),
            commands: Some(commands),
            wake,
            ended,
            limit: limits.command,
            barred,
        };
        match ready.recv_timeout(limits.init) {
            Ok(Ok(())) => Ok(thread),
            Ok(Err(e)) => Err(e.text(name)),
            Err(_) => Err(thread.bar()),
        }
    }

    fn wake(&self) {
        unsafe { SetEvent(self.wake.as_raw_handle()) };
    }

    /// Runs `f` on the driver's thread. A driver that does not answer in time is barred.
    pub fn call<R: Send + 'static>(
        &mut self,
        f: impl FnOnce(&mut Driver) -> Result<R, DriverError> + Send + 'static,
    ) -> Result<R, String> {
        let commands = self
            .commands
            .as_ref()
            .ok_or_else(|| driver_stopped_responding(&self.name))?;
        let (tx, rx) = sync_channel(1);
        let _ = commands.send(Box::new(move |driver| {
            let _ = tx.send(f(driver));
        }));
        self.wake();
        match rx.recv_timeout(self.limit) {
            Ok(answer) => answer.map_err(|e| e.text(&self.name)),
            Err(_) => Err(self.bar()),
        }
    }

    /// Gives the driver up for this run; the text says why.
    pub fn bar(&mut self) -> String {
        self.commands = None;
        self.wake();
        if !self.barred.contains(&self.name) {
            self.barred.0.lock_ignore_poison().push(self.name.clone());
        }
        driver_stopped_responding(&self.name)
    }

    /// Stops and releases the driver. `false`: it hangs, and may still touch what it was given.
    pub fn close(&mut self) -> bool {
        let Some(commands) = self.commands.take() else {
            return !self.barred.contains(&self.name);
        };
        drop(commands);
        self.wake();
        let hangs = self.ended.recv_timeout(self.limit) == Err(RecvTimeoutError::Timeout);
        if hangs {
            self.bar();
        }
        !hangs
    }
}

impl Drop for DriverThread {
    fn drop(&mut self) {
        self.close();
    }
}

/// Runs commands and window messages until the other side drops its sender.
fn serve(driver: &mut Driver, queue: &Receiver<Command>, wake: &OwnedHandle) {
    loop {
        loop {
            match queue.try_recv() {
                Ok(command) => command(driver),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        // SAFETY: a plain message loop on this thread's own queue and a live event handle.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            MsgWaitForMultipleObjects(1, &wake.as_raw_handle(), 0, INFINITE, QS_ALLINPUT);
        }
    }
}

/// The never-shown window a driver's `init` is given: its own thread's, so a driver that hangs
/// cannot block the main window. Null in tests.
pub struct HiddenWindow(pub *mut c_void);

impl Drop for HiddenWindow {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { DestroyWindow(self.0) };
        }
    }
}

/// Creates the driver registered as `class_id`; on its thread.
pub fn create(class_id: &str) -> Result<Instance, DriverError> {
    let text: Vec<u16> = class_id.encode_utf16().chain([0]).collect();
    let mut class = GUID::from_u128(0);
    // SAFETY: NUL-terminated text and valid out-pointers.
    let result = unsafe { CLSIDFromString(text.as_ptr(), &mut class) };
    if result < 0 {
        return Err(DriverError::Code(result));
    }
    let mut ptr = null_mut();
    // The interface asked for is the class id itself: that is how these drivers are made, and
    // asking for `IUnknown` crashes one of them.
    let result =
        unsafe { CoCreateInstance(&class, null_mut(), CLSCTX_INPROC_SERVER, &class, &mut ptr) };
    if result < 0 || ptr.is_null() {
        return Err(DriverError::Code(result));
    }
    let window = HiddenWindow(unsafe {
        CreateWindowExW(
            0,
            w!("STATIC"),
            w!("Slimphonic audio driver"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    });
    Ok(Instance { ptr, window })
}
