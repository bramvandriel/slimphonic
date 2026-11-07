//! Which ports a JACK stream links to, and what it restores after a rebuild. Pure rules: the
//! server calls that feed them live in `api.rs` and `stream.rs`. Names are raw bytes (a port
//! name need not be UTF-8); lossy text is for display only.
//!
//! pipewire-jack resolves `system:playback_1` to the default device's port by name, while
//! listing returns description names (J0 finding 2), so the system names come first.

use std::ffi::c_ulong;

use super::api::{PORT_CAN_MONITOR, PORT_IS_INPUT, PORT_IS_PHYSICAL};

/// A port as the server lists it: its name and flags.
pub type ListedPort = (Vec<u8>, c_ulong);

/// The two ports our outputs link to: `system:playback_1` and `_2` when both resolve, else the
/// first two physical audio input ports of the listing (never a monitor or an output).
pub fn playback_targets(by_name: &dyn Fn(&str) -> bool, listed: &[ListedPort]) -> Vec<Vec<u8>> {
    if by_name("system:playback_1") && by_name("system:playback_2") {
        return vec![b"system:playback_1".to_vec(), b"system:playback_2".to_vec()];
    }
    listed
        .iter()
        .filter(|(_, flags)| {
            flags & PORT_IS_INPUT != 0
                && flags & PORT_IS_PHYSICAL != 0
                && flags & PORT_CAN_MONITOR == 0
        })
        .take(2)
        .map(|(name, _)| name.clone())
        .collect()
}

/// Every link one stream held on its own ports: (our port index, the other port's name).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkSnapshot(pub Vec<(usize, Vec<u8>)>);

/// The links to make after activating: the snapshot as it was (an empty one too: a user who
/// disconnected everything stays disconnected), else our port `i` to `default[i]`.
pub fn links_to_restore(
    snapshot: Option<&LinkSnapshot>,
    default: &[Vec<u8>],
) -> Vec<(usize, Vec<u8>)> {
    match snapshot {
        Some(s) => s.0.clone(),
        None => default.iter().cloned().enumerate().collect(),
    }
}
