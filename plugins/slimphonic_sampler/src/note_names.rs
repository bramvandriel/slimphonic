//! `clap.note-name`: in Slicer mode every key that holds a slice is named "Slice 1" ..
//! "Slice N" by slice order (a slice switched off has no key, and the others keep their
//! numbers); Playback mode names none. The host's `changed` is called on the
//! main thread, once per change of the named keys (a resolve that names the same keys calls
//! nothing). Owns no slices (`slices` resolves them and calls `report_note_names`).

use crate::derive::lock;
use crate::{Plugin, Shared};
use clap_abi::*;
use clap_plugin_support::{host_extension, write_c_string};
use std::sync::atomic::Ordering;

/// What the named keys come to, as one number: 0 for none, so a fresh instance has reported
/// exactly that.
pub(crate) fn names_signature(slicer: bool, keys: impl Iterator<Item = i16>) -> u64 {
    if !slicer {
        return 0;
    }
    let mut named = false;
    let hash = keys.fold(0xcbf2_9ce4_8422_2325u64, |h, key| {
        named = true;
        (h ^ key as u16 as u64).wrapping_mul(0x0100_0000_01b3)
    });
    if named {
        hash | 1
    } else {
        0
    }
}

impl Shared {
    /// Looks up the host's `clap.note-name`. Main thread, from `init`.
    pub(crate) fn query_host_note_name(&self) {
        // SAFETY: the host outlives the plugin; `get_extension` may be called from `init` on.
        let ext = unsafe {
            host_extension::<ClapHostNoteName>(
                self.host.load(Ordering::Relaxed),
                CLAP_EXT_NOTE_NAME,
            )
        };
        self.host_note_name.store(
            ext.map_or(std::ptr::null_mut(), |ext| {
                ext as *const ClapHostNoteName as *mut ClapHostNoteName
            }),
            Ordering::Relaxed,
        );
    }

    /// Tells the host the names changed when `signature` differs from what it was last told.
    /// Main thread, with no lock held: the host may read the names back at once.
    pub(crate) fn report_note_names(&self, signature: u64) {
        if self.note_names_reported.swap(signature, Ordering::Relaxed) == signature {
            return;
        }
        let ext = self.host_note_name.load(Ordering::Relaxed);
        if !ext.is_null() {
            // SAFETY: looked up in `init`; the host outlives the plugin; main thread.
            unsafe { ((*ext).changed)(self.host.load(Ordering::Relaxed)) };
        }
    }

    /// The `index`-th named key and its slice's number from 1, if any.
    fn note_name(&self, index: usize) -> Option<(i16, usize)> {
        if !self.params.slicer_mode() {
            return None;
        }
        lock(&self.slices).named_keys().nth(index)
    }
}

unsafe extern "C" fn note_name_count(plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || {
        let shared = Plugin::shared_of(plugin);
        if !shared.params.slicer_mode() {
            return 0;
        }
        lock(&shared.slices).named_keys().count() as u32
    })
}

unsafe extern "C" fn note_name_get(
    plugin: *const ClapPlugin,
    index: u32,
    out: *mut ClapNoteName,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some((key, number)) = Plugin::shared_of(plugin).note_name(index as usize) else {
            return false;
        };
        if out.is_null() {
            return false;
        }
        let out = &mut *out;
        write_c_string(&mut out.name, &format!("Slice {number}"));
        out.port = -1;
        out.key = key;
        out.channel = -1;
        true
    })
}

pub(crate) static NOTE_NAME_EXT: ClapPluginNoteName = ClapPluginNoteName {
    count: note_name_count,
    get: note_name_get,
};
