//! `com.slimphonic.key-range` written once: the keys an instrument plays as a 128-bit mask, for
//! the host's keyboard to grey the others.

use crate::Instance;
use clap_abi::{ffi_guard, ClapPlugin, ClapPluginKeyRange};

/// The range of an instrument that sounds no key (a set that failed to load).
pub const NO_KEYS: (u8, u8) = (255, 0);

/// Shared state that knows its playable keys, for [`Instance::key_range_ext`].
pub trait PluginKeyRange {
    /// The lowest and highest key played now ([`NO_KEYS`] for none). Main thread; read atomics only.
    fn key_range(&self) -> (u8, u8);
}

/// The keys `lowest..=highest` as the extension's two words (none when `lowest > highest`).
pub fn key_mask(lowest: u8, highest: u8) -> [u64; 2] {
    let keys = (lowest..=highest.min(127)).fold(0u128, |mask, key| mask | 1 << key);
    [keys as u64, (keys >> 64) as u64]
}

impl<S: PluginKeyRange, A> Instance<S, A> {
    /// A whole `com.slimphonic.key-range` answering from the shared state.
    pub const fn key_range_ext() -> ClapPluginKeyRange {
        ClapPluginKeyRange {
            get: Self::key_range_get,
        }
    }

    unsafe extern "C" fn key_range_get(plugin: *const ClapPlugin, out: *mut [u64; 2]) {
        ffi_guard((), || {
            let (lowest, highest) = Self::shared_of(plugin).key_range();
            *out = key_mask(lowest, highest);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_mask_spans_both_words_and_is_empty_for_no_range() {
        assert_eq!(key_mask(60, 70), [0xF << 60, 0x7F]);
        assert_eq!(key_mask(127, 127), [0, 1 << 63]);
        assert_eq!(key_mask(NO_KEYS.0, NO_KEYS.1), [0, 0]);
    }
}
