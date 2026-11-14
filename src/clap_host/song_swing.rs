//! `com.slimphonic.swing`, host side: the song's swing for a bundled note effect, so the
//! steps it plays swing as the song's clips do. The GUI publishes the swing every frame
//! (`publish_song_swing`, from `SlimphonicApp::publish_midi_notes`) into atomics a plugin
//! reads from `process`; straight until the first publish. A sandbox child withholds the
//! extension (`withhold_song_swing`, first thing in `plugin_sandbox::child::run`): it has no
//! song, so a plugin hosted there finds the extension absent and plays straight.

use clap_abi::{ClapHost, ClapHostSwing, ClapSwing};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// The published swing. Amount and feel are separate atomics: a plugin may read a new
/// amount with the old feel for one block, which plays as a swing between the two.
struct SongSwing {
    withheld: AtomicBool,
    amount: AtomicU32,
    feel_ms: AtomicU32,
}

impl SongSwing {
    const fn new() -> Self {
        Self {
            withheld: AtomicBool::new(false),
            amount: AtomicU32::new(ClapSwing::STRAIGHT.amount.to_bits()),
            feel_ms: AtomicU32::new(ClapSwing::STRAIGHT.feel_ms.to_bits()),
        }
    }

    fn read(&self) -> ClapSwing {
        ClapSwing {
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

/// Hands the song's swing to every in-process plugin that reads the extension. GUI thread,
/// once per frame: two relaxed stores.
pub(crate) fn publish_song_swing(swing: ::swing::Swing) {
    with_song_swing(|s| {
        s.amount.store(swing.amount.to_bits(), Ordering::Relaxed);
        s.feel_ms.store(swing.feel_ms.to_bits(), Ordering::Relaxed);
    });
}

/// From now on this process offers no swing extension: a sandbox child, which has no song.
pub(crate) fn withhold_song_swing() {
    with_song_swing(|s| s.withheld.store(true, Ordering::Relaxed));
}

/// This test thread's swing as a new process has it (libtest may run tests one after another
/// on one thread).
#[cfg(test)]
pub(super) fn reset_song_swing_for_test() {
    with_song_swing(|s| {
        let fresh = SongSwing::new();
        s.withheld
            .store(fresh.withheld.into_inner(), Ordering::Relaxed);
        s.amount.store(fresh.amount.into_inner(), Ordering::Relaxed);
        s.feel_ms
            .store(fresh.feel_ms.into_inner(), Ordering::Relaxed);
    });
}

unsafe extern "C" fn host_swing_get(_host: *const ClapHost, out: *mut ClapSwing) -> bool {
    #[cfg(test)]
    crate::lock::test_counters::note_plugin_code();
    clap_abi::ffi_guard(false, || {
        if out.is_null() {
            return false;
        }
        *out = with_song_swing(SongSwing::read);
        true
    })
}

static HOST_SWING: ClapHostSwing = ClapHostSwing {
    get: host_swing_get,
};

/// The extension for `get_extension`; null where it is withheld.
pub(super) fn extension() -> *const c_void {
    if with_song_swing(|s| s.withheld.load(Ordering::Relaxed)) {
        std::ptr::null()
    } else {
        &HOST_SWING as *const ClapHostSwing as *const c_void
    }
}
