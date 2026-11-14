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

/// What linking our ports should do: the links whose target is there now, and the targets that
/// are gone (named in the log, never retried).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkPlan {
    pub links: Vec<(usize, Vec<u8>)>,
    pub gone: Vec<Vec<u8>>,
}

/// The links to make: a non-empty snapshot as it was (the user's own routing), else our port
/// `i` to `default[i]`. An empty snapshot means the links were lost (a suspend, a device
/// switch), not chosen, so it restores the defaults too; so does a snapshot none of whose
/// targets is still there (`present`).
pub fn links_to_restore(
    snapshot: Option<&LinkSnapshot>,
    default: &[Vec<u8>],
    present: &dyn Fn(&[u8]) -> bool,
) -> LinkPlan {
    let split = |wanted: Vec<(usize, Vec<u8>)>| {
        let (links, gone): (Vec<_>, Vec<_>) = wanted.into_iter().partition(|(_, t)| present(t));
        LinkPlan {
            links,
            gone: gone.into_iter().map(|(_, t)| t).collect(),
        }
    };
    let defaults = || default.iter().cloned().enumerate().collect::<Vec<_>>();
    let custom = snapshot.filter(|s| !s.0.is_empty());
    let mut plan = split(custom.map_or_else(defaults, |s| s.0.clone()));
    if plan.links.is_empty() && custom.is_some() {
        let fallback = split(defaults());
        plan.links = fallback.links;
        plan.gone.extend(fallback.gone);
    }
    plan
}

/// What the backend remembers after a stream: the links found on its ports, or the previous
/// memory when there were none (lost links are no routing to restore).
pub fn remembered(previous: Option<LinkSnapshot>, found: LinkSnapshot) -> Option<LinkSnapshot> {
    match found.0.is_empty() {
        true => previous,
        false => Some(found),
    }
}

/// The main outputs count as disconnected only when no port has any link: a mono or custom
/// routing that leaves one port unlinked is the user's and is left alone.
pub fn outputs_lost(links_per_port: &[usize]) -> bool {
    links_per_port.iter().all(|&n| n == 0)
}
