//! The song's swing as the GUI last published it: the one store every reader outside the GUI
//! thread takes it from. The GUI publishes it every frame (`publish_song_swing`, from
//! `SlimphonicApp::publish_midi_notes`); the audio callback reads it once per block for Grid
//! assist (`render_tracks`), and the host's `com.slimphonic.swing` extension
//! (`clap_host::host_ext`) hands it to a bundled note effect from its `process`. Straight
//! until the first publish. A sandbox child withholds the extension (`withhold_song_swing`,
//! first thing in `plugin_sandbox::child::run`): it has no song, so a plugin hosted there finds
//! the extension absent and plays straight.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// The published swing. Amount and feel are separate atomics: a reader may get a new amount
/// with the old feel for one block, which plays as a swing between the two.
struct SongSwing {
    withheld: AtomicBool,
    amount: AtomicU32,
    feel_ms: AtomicU32,
}

impl SongSwing {
    const fn new() -> Self {
        Self {
            withheld: AtomicBool::new(false),
            amount: AtomicU32::new(::swing::Swing::STRAIGHT.amount.to_bits()),
            feel_ms: AtomicU32::new(::swing::Swing::STRAIGHT.feel_ms.to_bits()),
        }
    }

    fn read(&self) -> ::swing::Swing {
        ::swing::Swing {
            amount: f32::from_bits(self.amount.load(Ordering::Relaxed)),
            feel_ms: f32::from_bits(self.feel_ms.load(Ordering::Relaxed)),
        }
    }
}

#[cfg(not(test))]
static SONG_SWING: SongSwing = SongSwing::new();

#[cfg(test)]
thread_local! {
    /// Tests run in parallel, each app publishing its own swing: each test thread gets its
    /// own, as each process does.
    static SONG_SWING: SongSwing = const { SongSwing::new() };
}

fn with_song_swing<R>(f: impl FnOnce(&SongSwing) -> R) -> R {
    #[cfg(not(test))]
    return f(&SONG_SWING);
    #[cfg(test)]
    SONG_SWING.with(f)
}

/// Hands the song's swing to every reader. GUI thread, once per frame: two relaxed stores.
pub(crate) fn publish_song_swing(swing: ::swing::Swing) {
    with_song_swing(|s| {
        s.amount.store(swing.amount.to_bits(), Ordering::Relaxed);
        s.feel_ms.store(swing.feel_ms.to_bits(), Ordering::Relaxed);
    });
}

/// The swing last published: two relaxed loads, nothing allocated, so the audio thread and a
/// plugin's `process` may call it.
pub(crate) fn current() -> ::swing::Swing {
    with_song_swing(SongSwing::read)
}

/// From now on this process offers no swing extension: a sandbox child, which has no song.
pub(crate) fn withhold_song_swing() {
    with_song_swing(|s| s.withheld.store(true, Ordering::Relaxed));
}

/// Whether this process withholds the swing extension (`withhold_song_swing`).
pub(crate) fn withheld() -> bool {
    with_song_swing(|s| s.withheld.load(Ordering::Relaxed))
}

/// This test thread's swing as a new process has it (libtest may run tests one after another
/// on one thread).
#[cfg(test)]
pub(crate) fn reset_song_swing_for_test() {
    with_song_swing(|s| {
        let fresh = SongSwing::new();
        s.withheld
            .store(fresh.withheld.into_inner(), Ordering::Relaxed);
        s.amount.store(fresh.amount.into_inner(), Ordering::Relaxed);
        s.feel_ms
            .store(fresh.feel_ms.into_inner(), Ordering::Relaxed);
    });
}
