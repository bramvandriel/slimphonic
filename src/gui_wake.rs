//! Wakes the GUI from any thread, the audio thread included. An idle app draws no frame, so
//! whatever happens off the GUI thread (a plugin's request, a lit meter, a finished job, a
//! backend asking for a rebuild) rings this bell instead of waiting for a poll.
//!
//! `wake()` is an atomic swap and, only when none is pending, one ring of a bell
//! (`platform::doorbell`, the same one the sandbox rings from the audio thread). The
//! `gui-wake` thread asks egui for one repaint and sleeps `MIN_GAP`, so a signal that lights
//! every block still costs at most 20 frames a second.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use crate::platform::doorbell::{Doorbell, Sleeper};

/// The shortest gap between two repaints the thread asks for.
const MIN_GAP: Duration = Duration::from_millis(50);

static BELL: Doorbell = Doorbell::new();
/// A ring is pending: set by `wake`, cleared by the thread before it repaints.
static PENDING: AtomicBool = AtomicBool::new(false);
/// What the thread sleeps on, set once by `start`.
static SLEEPER: OnceLock<Sleeper> = OnceLock::new();

/// Asks for one repaint. Wait-free, no allocation: safe on the audio thread and the workers.
/// Does nothing visible before `start`, and in tests that never start it.
pub(crate) fn wake() {
    // The load first: while one is pending, a lit track on every worker only reads the word.
    if !PENDING.load(Ordering::Relaxed) && arm(&PENDING) {
        // Before `start` nobody sleeps: the thread finds `PENDING` when it begins.
        // LINUX-CHECK: play a song, then stop it: the meters move, and once the app is idle
        // `top` shows it near 0 % CPU.
        if let Some(sleeper) = SLEEPER.get() {
            BELL.ring(sleeper);
        }
    }
}

/// Whether this call is the one that must ring: the first since the thread last cleared.
fn arm(pending: &AtomicBool) -> bool {
    !pending.swap(true, Ordering::AcqRel)
}

/// Starts the waker once, from the app's set-up.
pub(crate) fn start(ctx: eframe::egui::Context) {
    let mut first = false;
    let sleeper = SLEEPER.get_or_init(|| {
        first = true;
        Sleeper::new().expect("the system can create an event")
    });
    if !first {
        return;
    }
    // no settings on this thread: it only waits for the bell and repaints
    let spawned = std::thread::Builder::new()
        .name("gui-wake".into())
        .spawn(move || loop {
            let seen = BELL.value();
            if PENDING.swap(false, Ordering::AcqRel) {
                // The root by name (from this thread "the current viewport" is whichever one
                // is drawing), and not "now", which costs egui two frames.
                ctx.request_repaint_after_for(
                    Duration::from_nanos(1),
                    eframe::egui::ViewportId::ROOT,
                );
                std::thread::sleep(MIN_GAP);
            } else {
                BELL.wait(seen, Duration::from_secs(3600), sleeper);
            }
        });
    if let Err(e) = spawned {
        eprintln!("could not start the gui-wake thread: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_wakes_ring_once_until_the_thread_clears_the_flag() {
        let pending = AtomicBool::new(false);
        let rings = (0..100).filter(|_| arm(&pending)).count();
        assert_eq!(rings, 1);
        pending.store(false, Ordering::Release);
        assert!(arm(&pending));
    }
}
