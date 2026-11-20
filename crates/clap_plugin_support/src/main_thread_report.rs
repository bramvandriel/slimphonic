//! "Ask once, report on the main thread": a plugin value the host must hear about through a
//! `[main-thread]` `changed` call, noticed on any thread (`process` included). The notice is
//! wait-free: compare with what the host last heard, set a pending flag, `request_callback`
//! once; the plugin's `on_main_thread` then serves it. [`VoiceInfoHost`] is the voice-info
//! extension on top, [`NoteNameHost`] the note-name one.

use crate::{host_extension, request_callback};
use clap_abi::{
    ClapHost, ClapHostNoteName, ClapHostVoiceInfo, CLAP_EXT_NOTE_NAME, CLAP_EXT_VOICE_INFO,
};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

/// What the host last heard (one number: a count, a signature) and whether a callback is
/// already on its way.
pub struct MainThreadReport {
    /// A callback is requested, so `process` does not ask again every block until it runs.
    pending: AtomicBool,
    reported: AtomicU64,
}

impl MainThreadReport {
    /// A fresh instance has reported `reported` already.
    pub const fn new(reported: u64) -> Self {
        Self {
            pending: AtomicBool::new(false),
            reported: AtomicU64::new(reported),
        }
    }

    /// Any thread: when `current` differs from what the host heard, asks for `on_main_thread`
    /// (once until it runs). Wait-free.
    ///
    /// # Safety
    /// `host` is null or the plugin's host, which outlives the plugin.
    pub unsafe fn request_if(&self, current: u64, host: *const ClapHost) {
        self.request_when(current != self.reported.load(Ordering::Relaxed), host);
    }

    /// As [`Self::request_if`] for a caller that decides for itself whether the host is behind.
    ///
    /// # Safety
    /// As for [`Self::request_if`].
    pub unsafe fn request_when(&self, due: bool, host: *const ClapHost) {
        if due && !self.pending.swap(true, Ordering::AcqRel) {
            request_callback(host);
        }
    }

    /// Main thread, in `on_main_thread`: clears the pending flag, so a change from here on asks
    /// again.
    pub fn begin_serve(&self) {
        self.pending.store(false, Ordering::Release);
    }

    /// Main thread: [`Self::begin_serve`], then calls `tell` if `current` is not what the host
    /// heard (and now counts as heard).
    pub fn serve(&self, current: u64, tell: impl FnOnce()) {
        self.begin_serve();
        self.tell_if_changed(current, tell);
    }

    /// Main thread: calls `tell` if `current` is not what the host heard, which it now is.
    pub fn tell_if_changed(&self, current: u64, tell: impl FnOnce()) {
        if self.reported.swap(current, Ordering::Relaxed) != current {
            tell();
        }
    }

    /// The host was just given `current` another way (a `get`): a `changed` for it is noise.
    pub fn heard(&self, current: u64) {
        self.reported.store(current, Ordering::Relaxed);
    }
}

/// The host's `clap.voice-info` and the Polyphony or Voices count it was told.
pub struct VoiceInfoHost {
    report: MainThreadReport,
    /// Looked up in `init`; null if the host has none.
    ext: AtomicPtr<ClapHostVoiceInfo>,
}

impl VoiceInfoHost {
    pub const fn new(reported_count: u32) -> Self {
        Self {
            report: MainThreadReport::new(reported_count as u64),
            ext: AtomicPtr::new(std::ptr::null_mut()),
        }
    }

    /// Looks up the host's extension. Main thread, from `init`.
    ///
    /// # Safety
    /// `host` is null or the plugin's host, which outlives the plugin.
    pub unsafe fn init(&self, host: *const ClapHost) {
        let ext = host_extension::<ClapHostVoiceInfo>(host, CLAP_EXT_VOICE_INFO);
        self.ext.store(
            ext.map_or(std::ptr::null_mut(), |ext| {
                ext as *const ClapHostVoiceInfo as *mut ClapHostVoiceInfo
            }),
            Ordering::Relaxed,
        );
    }

    /// Any thread: asks for `on_main_thread` when `count` is not what the host heard.
    ///
    /// # Safety
    /// As for [`Self::init`].
    pub unsafe fn request(&self, count: u32, host: *const ClapHost) {
        self.report.request_if(count as u64, host);
    }

    /// Main thread, in `on_main_thread`: calls the host's `changed` if `count` moved since the
    /// host last heard.
    ///
    /// # Safety
    /// As for [`Self::init`].
    pub unsafe fn serve(&self, count: u32, host: *const ClapHost) {
        self.report.serve(count as u64, || {
            let ext = self.ext.load(Ordering::Relaxed);
            if !ext.is_null() {
                // SAFETY: from the host's `get_extension`, alive as long as the host; main thread.
                ((*ext).changed)(host);
            }
        });
    }

    /// `get` just answered `count`.
    pub fn answered(&self, count: u32) {
        self.report.heard(count as u64);
    }
}

/// The host's `clap.note-name`, looked up once, and what its `changed` last told.
pub struct NoteNameHost {
    report: MainThreadReport,
    /// Looked up in `init`; null if the host has none.
    ext: AtomicPtr<ClapHostNoteName>,
}

impl NoteNameHost {
    /// A fresh instance has reported the names `reported` stands for (a signature the plugin
    /// chooses; 0 for none).
    pub const fn new(reported: u64) -> Self {
        Self {
            report: MainThreadReport::new(reported),
            ext: AtomicPtr::new(std::ptr::null_mut()),
        }
    }

    /// Looks up the host's extension. Main thread, from `init`.
    ///
    /// # Safety
    /// `host` is null or the plugin's host, which outlives the plugin.
    pub unsafe fn init(&self, host: *const ClapHost) {
        let ext = host_extension::<ClapHostNoteName>(host, CLAP_EXT_NOTE_NAME);
        self.ext.store(
            ext.map_or(std::ptr::null_mut(), |ext| {
                ext as *const ClapHostNoteName as *mut ClapHostNoteName
            }),
            Ordering::Relaxed,
        );
    }

    /// Tells the host the names changed. Main thread, with no lock held: the host may read the
    /// names back at once.
    ///
    /// # Safety
    /// As for [`Self::init`].
    pub unsafe fn changed(&self, host: *const ClapHost) {
        let ext = self.ext.load(Ordering::Relaxed);
        if !ext.is_null() {
            // SAFETY: from the host's `get_extension`, alive as long as the host; main thread.
            ((*ext).changed)(host);
        }
    }

    /// As [`Self::changed`], once per change of `signature`: the same names again call nothing.
    ///
    /// # Safety
    /// As for [`Self::init`].
    pub unsafe fn changed_if(&self, signature: u64, host: *const ClapHost) {
        self.report
            .tell_if_changed(signature, || self.changed(host));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_report_tells_the_host_once_per_change_and_nothing_for_a_count_it_heard() {
        let report = MainThreadReport::new(4);
        let told = Cell::new(0);
        report.serve(4, || told.set(told.get() + 1));
        assert_eq!(told.get(), 0, "same count, no call");
        report.serve(5, || told.set(told.get() + 1));
        report.serve(5, || told.set(told.get() + 1));
        assert_eq!(told.get(), 1, "a change is told once");
        report.heard(7);
        report.serve(7, || told.set(told.get() + 1));
        assert_eq!(told.get(), 1, "a count `get` answered is noise");
    }

    #[test]
    fn a_request_without_a_host_sets_pending_once_and_serving_clears_it() {
        let report = MainThreadReport::new(0);
        // SAFETY: a null host is allowed by `request_callback`.
        unsafe {
            report.request_if(0, std::ptr::null());
            assert!(!report.pending.load(Ordering::Relaxed), "nothing to report");
            report.request_if(1, std::ptr::null());
        }
        assert!(report.pending.load(Ordering::Relaxed));
        report.begin_serve();
        assert!(!report.pending.load(Ordering::Relaxed));
    }
}
