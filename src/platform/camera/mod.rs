//! A webcam's latest picture, the same on every system. One thread of its own lists, opens,
//! reads, decodes and closes; the caller only leaves requests and takes what is there, and
//! never joins that thread (a driver may hang), so no camera can hold up a frame or the exit.
//!
//! One backend per system: `linux` (V4L2), `native` (Windows and Mac), `stub` elsewhere.

mod decode;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as backend;
#[cfg(any(windows, target_os = "macos"))]
mod native;
#[cfg(any(windows, target_os = "macos"))]
use native as backend;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod stub;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
use stub as backend;

#[cfg(test)]
pub(crate) mod test_source;
#[cfg(test)]
mod tests;

use crate::lock::LockIgnorePoison;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// The size asked for, at this many pictures a second; a camera without it gives its nearest.
const WIDTH: u32 = 640;
const HEIGHT: u32 = 480;
const RATE: u32 = 30;
/// The longest one read waits, so a dropped camera is closed soon.
const READ_WAIT: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CameraInfo {
    /// Stays the same after a restart as far as the system allows.
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Debug)]
pub(crate) struct Picture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
    /// 1 for the camera's first picture, rising: a new number is a new picture.
    pub(crate) number: u64,
}

/// Why a camera stopped. None of these is retried.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Failure {
    NoSuchCamera,
    /// Used by another program.
    Busy,
    /// Refused by the system.
    Refused,
    Unplugged,
    /// Anything else, with the system's words.
    Broken(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum State {
    Starting,
    Running,
    Failed(Failure),
}

/// An open camera as its thread sees it. It is made, read and dropped on that thread.
trait Source {
    /// Waits at most `READ_WAIT` for a picture; `None` for none yet, or a broken one. The
    /// thread numbers them.
    fn read(&mut self) -> Result<Option<Picture>, Failure>;
}

struct Shared {
    latest: Mutex<Option<Arc<Picture>>>,
    state: Mutex<State>,
    stop: AtomicBool,
}

/// An open camera. Dropping it closes the device soon.
pub(crate) struct Camera {
    shared: Arc<Shared>,
}

/// The cameras there are, listed on a thread of their own and received when done.
pub(crate) fn cameras(wake: impl Fn() + Send + 'static) -> mpsc::Receiver<Vec<CameraInfo>> {
    let (tx, rx) = mpsc::channel();
    // A failed spawn drops `tx`: the receiver is disconnected.
    // no settings on this thread: lists cameras
    let _ = std::thread::Builder::new()
        .name("camera-list".to_string())
        .spawn(move || {
            let _ = tx.send(backend::list());
            wake();
        });
    rx
}

impl Camera {
    /// Returns at once. `wake` is called on the camera's thread for each new picture and
    /// when the camera fails.
    pub(crate) fn open(id: &str, wake: impl Fn() + Send + 'static) -> Self {
        let id = id.to_string();
        Self::start(move || backend::open(&id), wake)
    }

    fn start<S: Source>(
        open: impl FnOnce() -> Result<S, Failure> + Send + 'static,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            latest: Mutex::new(None),
            state: Mutex::new(State::Starting),
            stop: AtomicBool::new(false),
        });
        let theirs = shared.clone();
        // no settings on this thread: reads a camera
        let spawned = std::thread::Builder::new()
            .name("camera".to_string())
            .spawn(move || {
                // A backend that panics must not leave the camera "running".
                let ran = catch_unwind(AssertUnwindSafe(|| run(open, &theirs, &wake)))
                    .unwrap_or_else(|_| Err(Failure::Broken("the camera code panicked".into())));
                if let Err(why) = ran {
                    eprintln!("Camera: {why:?}");
                    *theirs.latest.lock_ignore_poison() = None;
                    *theirs.state.lock_ignore_poison() = State::Failed(why);
                    wake();
                }
            });
        if let Err(e) = spawned {
            *shared.state.lock_ignore_poison() = State::Failed(Failure::Broken(e.to_string()));
        }
        Self { shared }
    }

    pub(crate) fn latest(&self) -> Option<Arc<Picture>> {
        self.shared.latest.lock_ignore_poison().clone()
    }

    pub(crate) fn state(&self) -> State {
        self.shared.state.lock_ignore_poison().clone()
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

fn run<S: Source>(
    open: impl FnOnce() -> Result<S, Failure>,
    shared: &Shared,
    wake: &impl Fn(),
) -> Result<(), Failure> {
    let mut source = open()?;
    let mut number = 0;
    while !shared.stop.load(Ordering::Relaxed) {
        if let Some(mut picture) = source.read()? {
            number += 1;
            picture.number = number;
            // Replaces one nobody took.
            *shared.latest.lock_ignore_poison() = Some(Arc::new(picture));
            *shared.state.lock_ignore_poison() = State::Running;
            wake();
        }
    }
    Ok(())
}
