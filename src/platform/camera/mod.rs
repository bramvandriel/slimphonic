//! A webcam's latest picture, the same on every system. One thread of its own lists, opens,
//! reads, decodes and closes; the caller only leaves requests and takes what is there, and
//! never joins that thread (a driver may hang), so no camera can hold up a frame or the exit.

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(any(windows, target_os = "macos"), path = "native.rs")]
#[cfg_attr(
    not(any(target_os = "linux", windows, target_os = "macos")),
    path = "stub.rs"
)]
mod backend;
#[cfg(any(target_os = "linux", test))]
mod decode;
#[cfg(test)]
pub(crate) mod test_source;
#[cfg(test)]
mod tests;

use crate::lock::LockIgnorePoison;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::Duration;

/// The size asked for, at this many pictures a second; a camera without it gives its nearest.
const WIDTH: u32 = 640;
const HEIGHT: u32 = 480;
const RATE: u32 = 30;
/// The longest one read waits, so a dropped camera is closed soon.
const READ_WAIT: Duration = Duration::from_millis(200);

#[allow(dead_code)] // until the Tutorial mode dialog lists them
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

impl Picture {
    fn new(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            rgba,
            number: 0,
        }
    }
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

/// Held while a device is open: a camera reopened at once would otherwise find itself busy,
/// as the dropped one's thread needs up to `READ_WAIT` to let go. A driver that hangs keeps later
/// cameras in Starting until a restart: accepted, since a time limit would also fail them while
/// the Mac's permission question is open.
static IN_USE: Mutex<()> = Mutex::new(());

/// A source with its hold on `IN_USE`, let go of after it.
impl<S: Source> Source for (S, MutexGuard<'static, ()>) {
    fn read(&mut self) -> Result<Option<Picture>, Failure> {
        self.0.read()
    }
}

/// An open camera. Dropping it closes the device soon.
pub(crate) struct Camera {
    shared: Arc<Shared>,
}

/// The cameras there are, listed on a thread of their own and received when done.
#[allow(dead_code)] // until the Tutorial mode dialog lists them
pub(crate) fn cameras(
    wake: impl Fn() + Send + 'static,
) -> mpsc::Receiver<Result<Vec<CameraInfo>, Failure>> {
    let (tx, rx) = mpsc::channel();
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
        Self::exclusive(move || backend::open(&id), wake)
    }

    /// `start`, once no other camera holds a device.
    fn exclusive<S: Source>(
        open: impl FnOnce() -> Result<S, Failure> + Send + 'static,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let waiting = move |stop: &AtomicBool| {
            while !stop.load(Ordering::Relaxed) {
                if let Ok(hold) = IN_USE.try_lock_ignore_poison() {
                    return Ok((open()?, hold));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            // Dropped while waiting: nobody is left to read this.
            Err(Failure::Busy)
        };
        Self::start(waiting, wake)
    }

    fn start<S: Source>(
        open: impl FnOnce(&AtomicBool) -> Result<S, Failure> + Send + 'static,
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
                    // A camera dropped while waiting for the device has nothing to report.
                    if !theirs.stop.load(Ordering::Relaxed) {
                        eprintln!("Camera: {why:?}");
                    }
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
    open: impl FnOnce(&AtomicBool) -> Result<S, Failure>,
    shared: &Shared,
    wake: &impl Fn(),
) -> Result<(), Failure> {
    let mut source = open(&shared.stop)?;
    let mut number = 0;
    while !shared.stop.load(Ordering::Relaxed) {
        if let Some(mut picture) = source.read()? {
            number += 1;
            picture.number = number;
            *shared.latest.lock_ignore_poison() = Some(Arc::new(picture));
            *shared.state.lock_ignore_poison() = State::Running;
            wake();
        }
    }
    Ok(())
}
