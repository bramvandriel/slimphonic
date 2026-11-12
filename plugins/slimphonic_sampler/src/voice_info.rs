//! `clap.voice-info`: the Polyphony setting reported against the pool's fixed capacity, and
//! the `changed` call to the host when it moves.

use crate::params::MAX_POLYPHONY;
use crate::{Plugin, Shared};
use clap_abi::*;
use clap_plugin_support::{host_extension, request_callback};
use std::sync::atomic::Ordering;

impl Shared {
    /// Looks up the host's `clap.voice-info`. Main thread, from `init`.
    pub(crate) fn query_host_voice_info(&self) {
        // SAFETY: the host outlives the plugin; `get_extension` may be
        // called from `init` on.
        let ext = unsafe {
            host_extension::<ClapHostVoiceInfo>(
                self.host.load(Ordering::Relaxed),
                CLAP_EXT_VOICE_INFO,
            )
        };
        self.host_voice_info.store(
            ext.map_or(std::ptr::null_mut(), |ext| {
                ext as *const ClapHostVoiceInfo as *mut ClapHostVoiceInfo
            }),
            Ordering::Relaxed,
        );
    }

    /// What `clap.voice-info.get` answers: the Polyphony setting out of a
    /// pool built for `MAX_POLYPHONY`. Voices are matched by key, not
    /// note id, so overlapping notes on one key aren't supported.
    pub(crate) fn voice_info(&self) -> ClapVoiceInfo {
        ClapVoiceInfo {
            voice_count: self.params.polyphony_limit() as u32,
            voice_capacity: MAX_POLYPHONY as u32,
            flags: 0,
        }
    }

    /// Any thread: if Polyphony no longer matches what the host was told,
    /// asks for `on_main_thread` (once) to tell it. `changed` itself is
    /// `[main-thread]`.
    pub(crate) fn request_voice_info_report(&self) {
        let count = self.params.polyphony_limit() as u32;
        if count != self.reported_voice_count.load(Ordering::Relaxed)
            && !self
                .voice_info_callback_pending
                .swap(true, Ordering::AcqRel)
        {
            // SAFETY: the host outlives the plugin; `[thread-safe]`.
            unsafe { request_callback(self.host.load(Ordering::Relaxed)) };
        }
    }

    /// Main thread: calls the host's `changed` if Polyphony moved since
    /// the host last heard.
    pub(crate) fn report_voice_info(&self) {
        self.voice_info_callback_pending
            .store(false, Ordering::Release);
        let count = self.params.polyphony_limit() as u32;
        if self.reported_voice_count.swap(count, Ordering::Relaxed) == count {
            return;
        }
        let ext = self.host_voice_info.load(Ordering::Relaxed);
        if !ext.is_null() {
            // SAFETY: from the host's `get_extension`, alive as long as
            // the host; this is the main thread.
            unsafe { ((*ext).changed)(self.host.load(Ordering::Relaxed)) };
        }
    }
}

// clap.voice-info

unsafe extern "C" fn voice_info_get(plugin: *const ClapPlugin, info: *mut ClapVoiceInfo) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() {
            return false;
        }
        let shared = Plugin::shared_of(plugin);
        let answer = shared.voice_info();
        // The host now knows this count; a `changed` for it would be noise.
        shared
            .reported_voice_count
            .store(answer.voice_count, Ordering::Relaxed);
        *info = answer;
        true
    })
}

pub(crate) static VOICE_INFO_EXT: ClapPluginVoiceInfo = ClapPluginVoiceInfo {
    get: voice_info_get,
};
