//! Keeping the system from suspending while the app plays, records or exports. The desktop's
//! idle timer counts only the keyboard and mouse, so without a lock a long take or render is
//! cut off by a suspend. The screen may still blank: only suspend is held off.
//!
//! The bus calls run on a small worker thread the owner starts on first use: a slow or hung
//! bus never stalls a GUI frame, and the GUI only sends when the wanted state changes.

use std::sync::mpsc;
use std::time::Duration;

/// One way of holding the system awake.
pub(crate) trait SuspendLock: Send {
    /// What the log calls it.
    fn name(&self) -> &'static str;
    /// Takes the lock with `reason` shown to the user by the desktop; held until `release`.
    fn take(&mut self, reason: &str) -> Result<(), String>;
    fn release(&mut self);
}

/// Several locks, tried in order; the first that takes it holds it.
pub(crate) struct FirstThatWorks {
    locks: Vec<Box<dyn SuspendLock>>,
    held: Option<usize>,
}

impl FirstThatWorks {
    pub(crate) fn new(locks: Vec<Box<dyn SuspendLock>>) -> Self {
        Self { locks, held: None }
    }
}

impl SuspendLock for FirstThatWorks {
    fn name(&self) -> &'static str {
        self.held
            .map_or("no suspend lock", |i| self.locks[i].name())
    }

    fn take(&mut self, reason: &str) -> Result<(), String> {
        if self.held.is_some() {
            return Ok(());
        }
        let mut why = Vec::new();
        for (i, lock) in self.locks.iter_mut().enumerate() {
            match lock.take(reason) {
                Ok(()) => {
                    self.held = Some(i);
                    return Ok(());
                }
                Err(e) => why.push(format!("{}: {e}", lock.name())),
            }
        }
        Err(if why.is_empty() {
            "nothing to ask on this system".to_string()
        } else {
            why.join("; ")
        })
    }

    fn release(&mut self) {
        if let Some(i) = self.held.take() {
            self.locks[i].release();
        }
    }
}

/// This system's lock: on Linux the desktop session's inhibitor first (what the desktop's own
/// idle suspend honours), logind's sleep lock when that service is absent or refuses.
pub(crate) fn system_lock() -> Box<dyn SuspendLock> {
    Box::new(FirstThatWorks::new(system_locks()))
}

#[cfg(target_os = "linux")]
fn system_locks() -> Vec<Box<dyn SuspendLock>> {
    vec![
        Box::new(linux::SessionManager::default()),
        Box::new(linux::Logind::default()),
    ]
}

#[cfg(windows)]
fn system_locks() -> Vec<Box<dyn SuspendLock>> {
    vec![Box::new(windows::ExecutionState)]
}

#[cfg(not(any(target_os = "linux", windows)))]
fn system_locks() -> Vec<Box<dyn SuspendLock>> {
    Vec::new()
}

enum Msg {
    /// `Some(reason)`: hold the system awake; `None`: let go.
    Want(Option<String>),
    /// Answers with the failure lines logged so far, once everything sent before it is done.
    #[cfg(test)]
    Settle(mpsc::Sender<u32>),
}

struct Worker {
    tx: mpsc::Sender<Msg>,
    done: mpsc::Receiver<()>,
}

/// Holds the system awake while `set(true, ..)` says so. Dropping it lets go.
pub(crate) struct SuspendInhibitor {
    /// The lock, until the worker starts and takes it.
    lock: Option<Box<dyn SuspendLock>>,
    worker: Option<Worker>,
    wanted: bool,
}

impl SuspendInhibitor {
    pub(crate) fn new(lock: Box<dyn SuspendLock>) -> Self {
        Self {
            lock: Some(lock),
            worker: None,
            wanted: false,
        }
    }

    /// One that never asks anything.
    pub(crate) fn disabled() -> Self {
        Self {
            lock: None,
            worker: None,
            wanted: false,
        }
    }

    /// `lock` when `on` (`SLIMPHONIC_INHIBIT`'s value), else one that asks nothing.
    pub(crate) fn when_on(on: bool, lock: Box<dyn SuspendLock>) -> Self {
        if on {
            Self::new(lock)
        } else {
            Self::disabled()
        }
    }

    /// The app's own: the system lock unless `SLIMPHONIC_INHIBIT=0`. Test builds never
    /// talk to the bus (a test gives its own lock through `new`).
    pub(crate) fn for_this_run() -> Self {
        if cfg!(test) {
            return Self::disabled();
        }
        Self::when_on(crate::env_switch::read("SLIMPHONIC_INHIBIT"), system_lock())
    }

    /// Holds the system awake (`wanted`) or lets go. Sends to the worker only on a change; the
    /// reason is the one given when the lock is taken.
    pub(crate) fn set(&mut self, wanted: bool, reason: &str) {
        if wanted == self.wanted {
            return;
        }
        let Some(tx) = self.worker_tx() else { return };
        let _ = tx.send(Msg::Want(wanted.then(|| reason.to_string())));
        self.wanted = wanted;
    }

    /// The worker's sender, starting it on first use; `None` when disabled or it could not start.
    fn worker_tx(&mut self) -> Option<&mpsc::Sender<Msg>> {
        if self.worker.is_none() {
            let lock = self.lock.take()?;
            let (tx, rx) = mpsc::channel();
            let (done_tx, done) = mpsc::channel();
            // no settings on this thread: holds the suspend inhibitor
            let spawned = std::thread::Builder::new()
                .name("suspend-inhibit".to_string())
                .spawn(move || run_worker(lock, rx, done_tx));
            if let Err(e) = spawned {
                eprintln!("Suspend inhibitor: couldn't start its thread ({e}); not used");
                return None;
            }
            self.worker = Some(Worker { tx, done });
        }
        self.worker.as_ref().map(|w| &w.tx)
    }

    /// Waits until the worker has handled everything sent so far; the failure lines it logged.
    #[cfg(test)]
    pub(crate) fn settle(&self) -> u32 {
        let Some(worker) = &self.worker else { return 0 };
        let (tx, rx) = mpsc::channel();
        worker.tx.send(Msg::Settle(tx)).unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap()
    }
}

impl Drop for SuspendInhibitor {
    /// Lets go: the worker releases a held lock when its channel closes. A hung bus delays an
    /// app's exit by at most a second (the process's exit releases the lock anyway).
    fn drop(&mut self) {
        if let Some(Worker { tx, done }) = self.worker.take() {
            drop(tx);
            let _ = done.recv_timeout(Duration::from_secs(1));
        }
    }
}

fn run_worker(mut lock: Box<dyn SuspendLock>, rx: mpsc::Receiver<Msg>, done: mpsc::Sender<()>) {
    let mut held = false;
    let mut logged = false;
    for msg in rx {
        match msg {
            Msg::Want(Some(reason)) if !held => match lock.take(&reason) {
                Ok(()) => held = true,
                Err(e) => {
                    // Once per run: playing works without it, and a missing service stays
                    // missing.
                    if !logged {
                        eprintln!(
                            "Suspend inhibitor: couldn't keep the system awake ({e}); \
                             it may suspend during long playback"
                        );
                        logged = true;
                    }
                }
            },
            Msg::Want(None) if held => {
                lock.release();
                held = false;
            }
            Msg::Want(_) => {}
            #[cfg(test)]
            Msg::Settle(answer) => {
                let _ = answer.send(u32::from(logged));
            }
        }
    }
    if held {
        lock.release();
    }
    let _ = done.send(());
}

#[cfg(target_os = "linux")]
mod linux {
    use super::SuspendLock;
    use std::time::Duration;

    /// How long one bus call may take before it counts as a failure.
    const CALL_TIMEOUT: Duration = Duration::from_secs(5);

    /// GNOME's (and Cinnamon's) session manager: `Inhibit` with flag 4, suspend only. The
    /// session manager drops an inhibitor when its caller leaves the bus, so the connection
    /// stays open while held.
    #[derive(Default)]
    pub(super) struct SessionManager {
        conn: Option<zbus::Connection>,
        cookie: Option<u32>,
    }

    const SM_NAME: &str = "org.gnome.SessionManager";
    const SM_PATH: &str = "/org/gnome/SessionManager";
    const INHIBIT_SUSPEND: u32 = 4;

    fn connect(builder: zbus::connection::Builder<'_>) -> zbus::Result<zbus::Connection> {
        zbus::block_on(builder.method_timeout(CALL_TIMEOUT).build())
    }

    impl SessionManager {
        fn call<B>(&mut self, member: &str, body: &B) -> zbus::Result<zbus::Message>
        where
            B: serde::Serialize + zbus::zvariant::DynamicType,
        {
            if self.conn.is_none() {
                self.conn = Some(connect(zbus::connection::Builder::session())?);
            }
            let conn = self.conn.as_ref().expect("connected above");
            let reply = zbus::block_on(conn.call_method(
                Some(SM_NAME),
                SM_PATH,
                Some(SM_NAME),
                member,
                body,
            ));
            if reply.is_err() {
                // A broken connection is made again on the next call.
                self.conn = None;
            }
            reply
        }
    }

    impl SuspendLock for SessionManager {
        fn name(&self) -> &'static str {
            SM_NAME
        }

        fn take(&mut self, reason: &str) -> Result<(), String> {
            let reply = self
                .call("Inhibit", &("slimphonic", 0u32, reason, INHIBIT_SUSPEND))
                .map_err(|e| e.to_string())?;
            let cookie: u32 = reply.body().deserialize().map_err(|e| e.to_string())?;
            self.cookie = Some(cookie);
            Ok(())
        }

        fn release(&mut self) {
            if let Some(cookie) = self.cookie.take() {
                if let Err(e) = self.call("Uninhibit", &cookie) {
                    eprintln!("Suspend inhibitor: Uninhibit failed ({e}); dropping the connection");
                    // Leaving the bus ends the inhibitor too.
                    self.conn = None;
                }
            }
        }
    }

    /// logind's `sleep` lock on the system bus: held while the returned descriptor is open.
    #[derive(Default)]
    pub(super) struct Logind {
        fd: Option<zbus::OwnedFd>,
    }

    impl SuspendLock for Logind {
        fn name(&self) -> &'static str {
            "org.freedesktop.login1"
        }

        fn take(&mut self, reason: &str) -> Result<(), String> {
            let conn = connect(zbus::connection::Builder::system()).map_err(|e| e.to_string())?;
            let reply = zbus::block_on(conn.call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1",
                Some("org.freedesktop.login1.Manager"),
                "Inhibit",
                &("sleep", "Slimphonic", reason, "block"),
            ))
            .map_err(|e| e.to_string())?;
            let fd: zbus::OwnedFd = reply.body().deserialize().map_err(|e| e.to_string())?;
            self.fd = Some(fd);
            Ok(())
        }

        fn release(&mut self) {
            self.fd = None;
        }
    }

    /// The live test's view of the session manager: whether suspend is inhibited now, and how
    /// many inhibitors it lists.
    #[cfg(test)]
    pub(super) fn session_inhibited() -> zbus::Result<(bool, usize)> {
        let conn = connect(zbus::connection::Builder::session())?;
        let inhibited: bool = zbus::block_on(conn.call_method(
            Some(SM_NAME),
            SM_PATH,
            Some(SM_NAME),
            "IsInhibited",
            &INHIBIT_SUSPEND,
        ))?
        .body()
        .deserialize()?;
        let listed: Vec<zbus::OwnedObjectPath> = zbus::block_on(conn.call_method(
            Some(SM_NAME),
            SM_PATH,
            Some(SM_NAME),
            "GetInhibitors",
            &(),
        ))?
        .body()
        .deserialize()?;
        Ok((inhibited, listed.len()))
    }
}

#[cfg(windows)]
mod windows {
    use super::SuspendLock;
    use windows_sys::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
    };

    /// The calling thread's execution state. Windows keeps it per thread and drops it when the
    /// thread ends, so take and release must share one living thread: `run_worker` makes both
    /// calls and lives until the inhibitor is dropped.
    pub(super) struct ExecutionState;

    impl SuspendLock for ExecutionState {
        fn name(&self) -> &'static str {
            "SetThreadExecutionState"
        }

        fn take(&mut self, _reason: &str) -> Result<(), String> {
            // SAFETY: no preconditions. No ES_DISPLAY_REQUIRED: the screen may blank.
            match unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) } {
                0 => Err("refused".to_string()),
                _ => Ok(()),
            }
        }

        fn release(&mut self) {
            // SAFETY: as above.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
