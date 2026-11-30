//! Test fixtures for lanes and links aimed at parameters: they go through the same naming a
//! user's add does, so a test never builds a target the app could not.

use crate::midi_links::{ControllerLink, LinkMode};
use crate::parameters::ParameterId;
use crate::{AutomationTarget, SlimphonicApp};

impl PartialEq<ParameterId> for AutomationTarget {
    fn eq(&self, other: &ParameterId) -> bool {
        self.id == Some(*other)
    }
}

impl SlimphonicApp {
    /// Lane `lane`'s targets become exactly `ids`, each added as the targets dialog adds it.
    pub(crate) fn aim_lane(&mut self, lane: usize, ids: impl IntoIterator<Item = ParameterId>) {
        self.tracks[lane].automation_targets.clear();
        for id in ids {
            assert!(self.add_automation_target(lane, id), "{id:?} can be added");
        }
    }

    /// An active absolute link of CC `cc` on `device` to `target`, named as the app names a
    /// link it adds.
    pub(crate) fn link_on(&self, device: &str, target: ParameterId, cc: u8) -> ControllerLink {
        ControllerLink {
            device: crate::midi::DeviceId::new(device.to_string()),
            channel: 0,
            cc,
            target,
            saved: self
                .saved_target(target)
                .expect("the target has an identity"),
            mode: LinkMode::Absolute,
            mode_overridden: false,
            redetect_after_ns: None,
            active: true,
        }
    }
}
