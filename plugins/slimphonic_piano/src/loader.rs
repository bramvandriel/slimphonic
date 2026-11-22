//! Where the plugin gets its sound set. P1's seam: no set is found outside the tests (the
//! plugin plays silence); the real loader, which reads the set beside the `.clap`
//! (`clap_plugin_support::plugin_path`), replaces `load_set`'s body.

use piano_core::SoundSet;
use std::sync::Arc;

/// The set a new instance plays, or `None` for silence.
pub(crate) fn load_set() -> Option<Arc<SoundSet>> {
    #[cfg(test)]
    {
        crate::test_set::shared_set()
    }
    #[cfg(not(test))]
    {
        None
    }
}
