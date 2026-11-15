//! The Slicer's slice table as the plugin owns it: the settings (`sample_asset::SliceTable`,
//! saved in `clap.state`) and `com.slimphonic.sampler.slices`, through which the panel reads
//! and writes them. Owns no playback.

use crate::derive::lock;
use crate::{Plugin, Shared};
use clap_abi::*;
use sample_asset::SliceTable;

/// Main-thread slice state, behind `Shared::slices`.
#[derive(Default)]
pub(crate) struct SliceMain {
    /// What the user set, plus the base key the plugin picks once per sample.
    pub(crate) table: SliceTable,
}

impl Shared {
    /// The table's settings as `SliceTable::to_bytes` writes them. Main thread.
    pub(crate) fn slice_settings(&self) -> Vec<u8> {
        lock(&self.slices).table.to_bytes()
    }

    /// Replaces the settings from `bytes`; `false`, nothing changed, unless every value
    /// reads as valid. Main thread.
    pub(crate) fn set_slice_settings(&self, bytes: &[u8]) -> bool {
        let (table, dropped) = SliceTable::from_bytes(bytes);
        if dropped > 0 {
            return false;
        }
        lock(&self.slices).table = table;
        true
    }
}

// com.slimphonic.sampler.slices

unsafe extern "C" fn slices_get_settings(
    plugin: *const ClapPlugin,
    out: *mut u8,
    capacity: u32,
) -> u32 {
    clap_abi::ffi_guard(0, || {
        let bytes = Plugin::shared_of(plugin).slice_settings();
        if !out.is_null() {
            let n = bytes.len().min(capacity as usize);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n);
        }
        bytes.len() as u32
    })
}

unsafe extern "C" fn slices_set_settings(
    plugin: *const ClapPlugin,
    bytes: *const u8,
    len: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if bytes.is_null() {
            return false;
        }
        let bytes = std::slice::from_raw_parts(bytes, len as usize);
        Plugin::shared_of(plugin).set_slice_settings(bytes)
    })
}

unsafe extern "C" fn slices_get_slices(
    _plugin: *const ClapPlugin,
    info: *mut ClapSamplerSlicesInfo,
    _out: *mut ClapSamplerSlice,
    _capacity: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() {
            return false;
        }
        *info = ClapSamplerSlicesInfo::default();
        true
    })
}

unsafe extern "C" fn slices_get_onsets(
    _plugin: *const ClapPlugin,
    _out: *mut ClapSamplerOnset,
    _capacity: u32,
) -> i32 {
    clap_abi::ffi_guard(0, || 0)
}

pub(crate) static SAMPLER_SLICES_EXT: ClapPluginSamplerSlices = ClapPluginSamplerSlices {
    get_settings: slices_get_settings,
    set_settings: slices_set_settings,
    get_slices: slices_get_slices,
    get_onsets: slices_get_onsets,
};
