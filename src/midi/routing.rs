//! Where a live MIDI event goes. By default every device is in the pool,
//! which reaches the focus track; a track may claim a device and then
//! always hears it, while that device leaves the pool. The GUI builds a [`LiveRoutes`] once per frame with the
//! Group fan-out and the recording lanes already resolved; the MIDI thread
//! only filters it with [`route`].

use std::sync::Arc;

use super::devices::DeviceId;
use crate::audio::TrackHandle;
use crate::live_events::{LiveEvent, LiveEventQueue, LiveSource};

/// One device an Instrument track always hears.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MidiClaim {
    pub device: DeviceId,
}

/// A claim checked or unchecked in a track's "Claim MIDI" list, applied after
/// the frame as one undo step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimAction {
    pub track_id: u64,
    pub device: DeviceId,
    pub on: bool,
}

/// Adds or removes one claim; true when the list changed.
pub(crate) fn set_claim(claims: &mut Vec<MidiClaim>, device: &DeviceId, on: bool) -> bool {
    let at = claims.iter().position(|c| &c.device == device);
    match (on, at) {
        (true, None) => {
            claims.push(MidiClaim {
                device: device.clone(),
            });
            true
        }
        (false, Some(i)) => {
            claims.remove(i);
            true
        }
        _ => false,
    }
}

/// Points every claim on `from` at `to` (a replaced controller), leaving no
/// duplicate; true when something changed.
pub(crate) fn rewrite_device(claims: &mut Vec<MidiClaim>, from: &DeviceId, to: &DeviceId) -> bool {
    if !claims.iter().any(|c| &c.device == from) {
        return false;
    }
    let mut out: Vec<MidiClaim> = Vec::with_capacity(claims.len());
    for claim in claims.drain(..) {
        let device = if &claim.device == from {
            to.clone()
        } else {
            claim.device
        };
        if !out.iter().any(|c| c.device == device) {
            out.push(MidiClaim { device });
        }
    }
    *claims = out;
    true
}

/// The closed picker's text: "Focus" with no claim, the one claim by its
/// device name, else a count.
pub(crate) fn claim_summary(claims: &[MidiClaim]) -> String {
    match claims {
        [] => "Focus".to_string(),
        [one] => one.device.short_label().to_string(),
        many => format!("{} claims", many.len()),
    }
}

/// What a live event is pushed to: a track's instruments, or the note input of an audio effect
/// whose editor window is open while the transport is stopped (`EffectSlot::live_queue`).
#[derive(Clone)]
pub(crate) enum LiveTarget {
    Track(Arc<TrackHandle>),
    Slot(Arc<LiveEventQueue>),
}

impl LiveTarget {
    /// Queues `event` for the audio thread, tagged with `source`.
    pub(crate) fn push_live(&self, event: LiveEvent, source: LiveSource) {
        match self {
            Self::Track(track) => track.push_live(event, source),
            Self::Slot(queue) => queue.push_from(event, source),
        }
    }

    /// The track, for a track target.
    pub(crate) fn track(&self) -> Option<&Arc<TrackHandle>> {
        match self {
            Self::Track(track) => Some(track),
            Self::Slot(_) => None,
        }
    }

    /// Whether this is `track`'s own instrument input.
    pub(crate) fn is_track(&self, track: &Arc<TrackHandle>) -> bool {
        self.track().is_some_and(|t| Arc::ptr_eq(t, track))
    }
}

impl PartialEq for LiveTarget {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Track(a), Self::Track(b)) => Arc::ptr_eq(a, b),
            (Self::Slot(a), Self::Slot(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// A target a live event reaches, with the tag its events carry. A `source`
/// device of 0 means "not recordable" and stays 0; any other value is
/// replaced by the event's device when it is routed.
#[derive(Clone)]
pub(crate) struct Destination {
    pub target: LiveTarget,
    pub source: LiveSource,
}

/// Any non-zero device: "the router fills in the real one".
const RECORDABLE: u16 = u16::MAX;

impl Destination {
    /// Recordable on `record_lane` (a Group's id), or on the track's own lane.
    pub(crate) fn recordable(handle: Arc<TrackHandle>, record_lane: Option<u64>) -> Self {
        Self {
            target: LiveTarget::Track(handle),
            source: LiveSource {
                device: RECORDABLE,
                channel: 0,
                record_lane,
                bypass_midi_effects: false,
                latch_release: false,
            },
        }
    }

    /// Plays but never records (a Group's other copies).
    pub(crate) fn unrecorded(handle: Arc<TrackHandle>) -> Self {
        Self {
            target: LiveTarget::Track(handle),
            source: LiveSource::NONE,
        }
    }

    /// An effect slot's note input: plays, never records.
    pub(crate) fn slot(queue: Arc<LiveEventQueue>) -> Self {
        Self {
            target: LiveTarget::Slot(queue),
            source: LiveSource::NONE,
        }
    }
}

impl PartialEq for Destination {
    fn eq(&self, other: &Self) -> bool {
        self.target == other.target && self.source == other.source
    }
}

/// The one table the MIDI thread reads. `claims` holds the device's
/// registry index.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct LiveRoutes {
    pub pool: Vec<Destination>,
    pub claims: Vec<(u16, Destination)>,
    /// `(device index, wire channel, cc)` of every CC a controller link
    /// takes: diverted to the GUI before any track hears it.
    pub links: Vec<(u16, u8, u8)>,
    /// Registry indices of the devices whose MPE switch is on.
    pub mpe_devices: Vec<u16>,
}

impl LiveRoutes {
    /// Whether a controller link takes this CC.
    pub(crate) fn is_linked(&self, device: u16, channel: u8, cc: u8) -> bool {
        self.links.contains(&(device, channel, cc))
    }

    /// Whether some track claims `device`.
    pub(crate) fn is_claimed(&self, device: u16) -> bool {
        self.claims.iter().any(|(d, _)| *d == device)
    }

    /// The pool's targets (tracks or an open effect's note input), for telling whether a
    /// retarget really happened.
    pub(crate) fn pool_handles_differ(&self, other: &LiveRoutes) -> bool {
        self.pool.len() != other.pool.len()
            || self
                .pool
                .iter()
                .zip(&other.pool)
                .any(|(a, b)| a.target != b.target)
    }
}

/// Every target an event on `channel0` of `device` goes to: each claim on the
/// device, plus the pool when no claim does.
pub(crate) fn route(
    routes: &LiveRoutes,
    device: u16,
    channel0: u8,
) -> impl Iterator<Item = (LiveTarget, LiveSource)> + '_ {
    let claimed = routes.is_claimed(device);
    let tagged = move |dest: &Destination| {
        let source = LiveSource {
            device: if dest.source.device == 0 { 0 } else { device },
            channel: channel0,
            record_lane: dest.source.record_lane,
            bypass_midi_effects: false,
            latch_release: false,
        };
        (dest.target.clone(), source)
    };
    let from_claims = routes
        .claims
        .iter()
        .filter(move |(d, _)| *d == device)
        .map(move |(_, dest)| tagged(dest));
    let from_pool = routes.pool.iter().filter(move |_| !claimed).map(tagged);
    from_claims.chain(from_pool)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::devices::KEYBOARD_INDEX;

    const PAD: u16 = 2;
    const KEYS: u16 = 3;

    fn handle() -> Arc<TrackHandle> {
        TrackHandle::new(1)
    }

    fn reached(routes: &LiveRoutes, device: u16, channel0: u8) -> Vec<Arc<TrackHandle>> {
        route(routes, device, channel0)
            .filter_map(|(h, _)| h.track().cloned())
            .collect()
    }

    fn claim(device: u16, handle: &Arc<TrackHandle>) -> (u16, Destination) {
        (device, Destination::recordable(handle.clone(), None))
    }

    #[test]
    fn unclaimed_device_reaches_the_pool() {
        let (focus, other) = (handle(), handle());
        let routes = LiveRoutes {
            pool: vec![Destination::recordable(focus.clone(), None)],
            claims: vec![claim(KEYS, &other)],
            links: Vec::new(),
            mpe_devices: Vec::new(),
        };
        let got = reached(&routes, PAD, 0);
        assert_eq!(got.len(), 1);
        assert!(Arc::ptr_eq(&got[0], &focus));
        let (_, source) = route(&routes, PAD, 4).next().unwrap();
        assert_eq!((source.device, source.channel), (PAD, 4), "tagged");
    }

    #[test]
    fn a_claimed_device_leaves_the_pool_on_every_channel() {
        let (focus, drums) = (handle(), handle());
        let routes = LiveRoutes {
            pool: vec![Destination::recordable(focus.clone(), None)],
            claims: vec![claim(PAD, &drums)],
            links: Vec::new(),
            mpe_devices: Vec::new(),
        };
        for channel in [0, 9] {
            let got = reached(&routes, PAD, channel);
            assert_eq!(got.len(), 1);
            assert!(Arc::ptr_eq(&got[0], &drums), "only the claimant hears it");
        }
        let other = reached(&routes, KEYS, 9);
        assert!(
            Arc::ptr_eq(&other[0], &focus),
            "another device follows the focus"
        );
    }

    #[test]
    fn two_tracks_can_claim_one_device() {
        let (a, b, focus) = (handle(), handle(), handle());
        let routes = LiveRoutes {
            pool: vec![Destination::recordable(focus, None)],
            claims: vec![claim(PAD, &a), claim(PAD, &b)],
            links: Vec::new(),
            mpe_devices: Vec::new(),
        };
        let got = reached(&routes, PAD, 0);
        assert_eq!(got.len(), 2);
        assert!(Arc::ptr_eq(&got[0], &a) && Arc::ptr_eq(&got[1], &b));
    }

    #[test]
    fn computer_keyboard_is_routed_like_a_device() {
        let (focus, claimant) = (handle(), handle());
        let mut routes = LiveRoutes {
            pool: vec![Destination::recordable(focus.clone(), None)],
            claims: Vec::new(),
            links: Vec::new(),
            mpe_devices: Vec::new(),
        };
        assert!(Arc::ptr_eq(&reached(&routes, KEYBOARD_INDEX, 0)[0], &focus));
        routes.claims.push(claim(KEYBOARD_INDEX, &claimant));
        let got = reached(&routes, KEYBOARD_INDEX, 0);
        assert_eq!(got.len(), 1);
        assert!(Arc::ptr_eq(&got[0], &claimant));
    }

    #[test]
    fn claim_list_edits_and_summary() {
        let dev = DeviceId::new("KeyStep:KeyStep MIDI 1");
        let new = DeviceId::new("Other:Other MIDI 1");
        let mut claims = Vec::new();
        assert_eq!(claim_summary(&claims), "Focus");
        assert!(set_claim(&mut claims, &dev, true));
        assert!(!set_claim(&mut claims, &dev, true), "once");
        assert_eq!(claim_summary(&claims), "KeyStep MIDI 1");
        set_claim(&mut claims, &new, true);
        assert_eq!(claim_summary(&claims), "2 claims");
        assert!(rewrite_device(&mut claims, &dev, &new));
        assert_eq!(claims.len(), 1, "the duplicate claim merged");
        assert!(claims.iter().all(|c| c.device == new));
        assert!(set_claim(&mut claims, &new, false));
        assert!(!set_claim(&mut claims, &new, false));
    }

    #[test]
    fn an_unrecorded_copy_keeps_device_zero_and_a_lane_survives() {
        let (a, b) = (handle(), handle());
        let routes = LiveRoutes {
            pool: vec![
                Destination::recordable(a, Some(7)),
                Destination::unrecorded(b),
            ],
            claims: Vec::new(),
            links: Vec::new(),
            mpe_devices: Vec::new(),
        };
        let sources: Vec<_> = route(&routes, PAD, 2).map(|(_, s)| s).collect();
        assert_eq!(sources[0].device, PAD);
        assert_eq!(sources[0].record_lane, Some(7));
        assert_eq!(sources[1].device, 0);
    }
}
