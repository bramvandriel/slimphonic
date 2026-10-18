//! Where a live MIDI event goes. By default every device is in the pool,
//! which reaches the focus track; a track may claim a device half
//! ("<Device> - keys") and then always hears it, while that half leaves
//! the pool. The GUI builds a [`LiveRoutes`] once per frame with the
//! Group fan-out and the recording lanes already resolved; the MIDI thread
//! only filters it with [`route`].

use std::sync::Arc;

use super::devices::DeviceId;
use crate::audio::TrackHandle;
use crate::live_events::LiveSource;

/// Which MIDI channels of a device a claim covers. "Pads" is channel 10
/// (wire index 9), where the pad banks of the common controllers sit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Half {
    All,
    Keys,
    Pads,
}

/// The wire index of MIDI channel 10.
const PADS_CHANNEL: u8 = 9;

impl Half {
    /// The half a message on `channel0` (0-based) belongs to: `Pads` or `Keys`.
    pub(crate) fn of(channel0: u8) -> Half {
        if channel0 == PADS_CHANNEL {
            Half::Pads
        } else {
            Half::Keys
        }
    }

    pub(crate) fn covers(self, channel0: u8) -> bool {
        self == Half::All || self == Half::of(channel0)
    }

    /// The word the project file and the picker use.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Half::All => "all",
            Half::Keys => "keys",
            Half::Pads => "pads",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<Half> {
        match id {
            "all" => Some(Half::All),
            "keys" => Some(Half::Keys),
            "pads" => Some(Half::Pads),
            _ => None,
        }
    }
}

/// One device half an Instrument track always hears.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MidiClaim {
    pub device: DeviceId,
    pub half: Half,
}

/// A claim checked or unchecked in a track's "Claim MIDI" list, applied after
/// the frame as one undo step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimAction {
    pub track_id: u64,
    pub device: DeviceId,
    pub half: Half,
    pub on: bool,
}

/// Adds or removes one claim; true when the list changed.
pub(crate) fn set_claim(
    claims: &mut Vec<MidiClaim>,
    device: &DeviceId,
    half: Half,
    on: bool,
) -> bool {
    let at = claims
        .iter()
        .position(|c| &c.device == device && c.half == half);
    match (on, at) {
        (true, None) => {
            claims.push(MidiClaim {
                device: device.clone(),
                half,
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
        if !out
            .iter()
            .any(|c| c.device == device && c.half == claim.half)
        {
            out.push(MidiClaim {
                device,
                half: claim.half,
            });
        }
    }
    *claims = out;
    true
}

/// The closed picker's text: "Focus" with no claim, the one claim as
/// "KeyStep (keys)", else a count.
pub(crate) fn claim_summary(claims: &[MidiClaim]) -> String {
    match claims {
        [] => "Focus".to_string(),
        [one] => format!("{} ({})", one.device.short_label(), one.half.id()),
        many => format!("{} claims", many.len()),
    }
}

/// A track a live event reaches, with the tag its events carry. A `source`
/// device of 0 means "not recordable" and stays 0; any other value is
/// replaced by the event's device when it is routed.
#[derive(Clone)]
pub(crate) struct Destination {
    pub handle: Arc<TrackHandle>,
    pub source: LiveSource,
}

/// Any non-zero device: "the router fills in the real one".
const RECORDABLE: u16 = u16::MAX;

impl Destination {
    /// Recordable on `record_lane` (a Group's id), or on the track's own lane.
    pub(crate) fn recordable(handle: Arc<TrackHandle>, record_lane: Option<u64>) -> Self {
        Self {
            handle,
            source: LiveSource {
                device: RECORDABLE,
                channel: 0,
                record_lane,
            },
        }
    }

    /// Plays but never records (a Group's other copies).
    pub(crate) fn unrecorded(handle: Arc<TrackHandle>) -> Self {
        Self {
            handle,
            source: LiveSource::NONE,
        }
    }
}

impl PartialEq for Destination {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.handle, &other.handle) && self.source == other.source
    }
}

/// The one table the MIDI thread reads. `claims` holds the device's
/// registry index.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct LiveRoutes {
    pub pool: Vec<Destination>,
    pub claims: Vec<(u16, Half, Destination)>,
    /// `(device index, wire channel, cc)` of every CC a controller link
    /// takes: diverted to the GUI before any track hears it.
    pub links: Vec<(u16, u8, u8)>,
}

impl LiveRoutes {
    /// Whether a controller link takes this CC.
    pub(crate) fn is_linked(&self, device: u16, channel: u8, cc: u8) -> bool {
        self.links.contains(&(device, channel, cc))
    }

    /// Whether some track claims the part of `device` that `channel0` is in.
    pub(crate) fn is_claimed(&self, device: u16, channel0: u8) -> bool {
        self.claims
            .iter()
            .any(|(d, half, _)| *d == device && half.covers(channel0))
    }

    /// The pool's tracks, for telling whether a retarget really happened.
    pub(crate) fn pool_handles_differ(&self, other: &LiveRoutes) -> bool {
        self.pool.len() != other.pool.len()
            || self
                .pool
                .iter()
                .zip(&other.pool)
                .any(|(a, b)| !Arc::ptr_eq(&a.handle, &b.handle))
    }
}

/// Every track an event on `channel0` of `device` goes to: each claim that
/// covers it, plus the pool when no claim anywhere does.
pub(crate) fn route(
    routes: &LiveRoutes,
    device: u16,
    channel0: u8,
) -> impl Iterator<Item = (Arc<TrackHandle>, LiveSource)> + '_ {
    let claimed = routes.is_claimed(device, channel0);
    let tagged = move |dest: &Destination| {
        let source = LiveSource {
            device: if dest.source.device == 0 { 0 } else { device },
            channel: channel0,
            record_lane: dest.source.record_lane,
        };
        (dest.handle.clone(), source)
    };
    let from_claims = routes
        .claims
        .iter()
        .filter(move |(d, half, _)| *d == device && half.covers(channel0))
        .map(move |(_, _, dest)| tagged(dest));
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
        route(routes, device, channel0).map(|(h, _)| h).collect()
    }

    fn claim(device: u16, half: Half, handle: &Arc<TrackHandle>) -> (u16, Half, Destination) {
        (device, half, Destination::recordable(handle.clone(), None))
    }

    #[test]
    fn half_of_channel_ten_is_pads() {
        assert_eq!(Half::of(9), Half::Pads);
        assert_eq!(Half::of(0), Half::Keys);
        assert_eq!(Half::of(15), Half::Keys);
        assert!(Half::Pads.covers(9) && !Half::Pads.covers(0));
        assert!(Half::Keys.covers(0) && !Half::Keys.covers(9));
        assert!(Half::All.covers(0) && Half::All.covers(9));
        assert_eq!(Half::from_id(Half::Pads.id()), Some(Half::Pads));
        assert_eq!(Half::from_id("nope"), None);
    }

    #[test]
    fn unclaimed_device_reaches_the_pool() {
        let (focus, other) = (handle(), handle());
        let routes = LiveRoutes {
            pool: vec![Destination::recordable(focus.clone(), None)],
            claims: vec![claim(KEYS, Half::All, &other)],
            links: Vec::new(),
        };
        let got = reached(&routes, PAD, 0);
        assert_eq!(got.len(), 1);
        assert!(Arc::ptr_eq(&got[0], &focus));
        let (_, source) = route(&routes, PAD, 4).next().unwrap();
        assert_eq!((source.device, source.channel), (PAD, 4), "tagged");
    }

    #[test]
    fn claimed_half_leaves_the_pool() {
        let (focus, drums) = (handle(), handle());
        let routes = LiveRoutes {
            pool: vec![Destination::recordable(focus.clone(), None)],
            claims: vec![claim(PAD, Half::Pads, &drums)],
            links: Vec::new(),
        };
        let pads = reached(&routes, PAD, 9);
        assert_eq!(pads.len(), 1);
        assert!(Arc::ptr_eq(&pads[0], &drums), "pads only to the claimant");
        let keys = reached(&routes, PAD, 0);
        assert_eq!(keys.len(), 1);
        assert!(Arc::ptr_eq(&keys[0], &focus), "keys still follow the focus");
    }

    #[test]
    fn two_tracks_can_claim_one_half() {
        let (a, b, focus) = (handle(), handle(), handle());
        let routes = LiveRoutes {
            pool: vec![Destination::recordable(focus, None)],
            claims: vec![claim(PAD, Half::Keys, &a), claim(PAD, Half::Keys, &b)],
            links: Vec::new(),
        };
        let got = reached(&routes, PAD, 0);
        assert_eq!(got.len(), 2);
        assert!(Arc::ptr_eq(&got[0], &a) && Arc::ptr_eq(&got[1], &b));
    }

    #[test]
    fn all_claims_both_halves() {
        let (a, focus) = (handle(), handle());
        let routes = LiveRoutes {
            pool: vec![Destination::recordable(focus, None)],
            claims: vec![claim(PAD, Half::All, &a)],
            links: Vec::new(),
        };
        for channel in [0, 9] {
            let got = reached(&routes, PAD, channel);
            assert_eq!(got.len(), 1);
            assert!(Arc::ptr_eq(&got[0], &a));
        }
    }

    #[test]
    fn computer_keyboard_is_routed_like_a_device() {
        let (focus, claimant) = (handle(), handle());
        let mut routes = LiveRoutes {
            pool: vec![Destination::recordable(focus.clone(), None)],
            claims: Vec::new(),
            links: Vec::new(),
        };
        assert!(Arc::ptr_eq(&reached(&routes, KEYBOARD_INDEX, 0)[0], &focus));
        routes
            .claims
            .push(claim(KEYBOARD_INDEX, Half::All, &claimant));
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
        assert!(set_claim(&mut claims, &dev, Half::Keys, true));
        assert!(!set_claim(&mut claims, &dev, Half::Keys, true), "once");
        assert_eq!(claim_summary(&claims), "KeyStep MIDI 1 (keys)");
        set_claim(&mut claims, &dev, Half::Pads, true);
        assert_eq!(claim_summary(&claims), "2 claims");
        set_claim(&mut claims, &new, Half::Keys, true);
        assert!(rewrite_device(&mut claims, &dev, &new));
        assert_eq!(claims.len(), 2, "the duplicate keys claim merged");
        assert!(claims.iter().all(|c| c.device == new));
        assert!(set_claim(&mut claims, &new, Half::Keys, false));
        assert!(!set_claim(&mut claims, &new, Half::Keys, false));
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
        };
        let sources: Vec<_> = route(&routes, PAD, 2).map(|(_, s)| s).collect();
        assert_eq!(sources[0].device, PAD);
        assert_eq!(sources[0].record_lane, Some(7));
        assert_eq!(sources[1].device, 0);
    }
}
