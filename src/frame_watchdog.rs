//! A deadline that does not depend on a GUI frame. A window that gets no frames (occluded,
//! on another workspace; Wayland sends no frame callback) never runs `update`, so anything
//! that advances only there (the smoke run's clock, the terminate request) can wait forever.

use std::time::Duration;

/// After `delay`, runs `on_stuck` on a thread of its own unless `is_done` says the frame-driven
/// work finished by then.
pub(crate) fn after_unless(
    delay: Duration,
    is_done: impl Fn() -> bool + Send + 'static,
    on_stuck: impl FnOnce() + Send + 'static,
) {
    // no settings on this thread: sleeps, then calls its callback
    let spawned = std::thread::Builder::new()
        .name("frame-watchdog".to_string())
        .spawn(move || {
            std::thread::sleep(delay);
            if !is_done() {
                on_stuck();
            }
        });
    if let Err(e) = spawned {
        eprintln!("The frame watchdog did not start: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn the_watchdog_fires_only_when_the_work_is_not_done() {
        let fired = Arc::new(AtomicBool::new(false));
        let skipped = Arc::new(AtomicBool::new(false));
        let (f, s) = (fired.clone(), skipped.clone());
        after_unless(
            Duration::from_millis(10),
            || false,
            move || f.store(true, Ordering::SeqCst),
        );
        after_unless(
            Duration::from_millis(10),
            || true,
            move || s.store(true, Ordering::SeqCst),
        );
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !fired.load(Ordering::SeqCst) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert!(fired.load(Ordering::SeqCst));
        assert!(!skipped.load(Ordering::SeqCst));
    }
}
