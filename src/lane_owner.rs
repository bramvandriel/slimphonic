//! Who owns a lane of clip instances: a track or the tempo row.

use crate::{AutomationClipInstance, SlimphonicApp, Track};

/// The owner of one lane of placed clips. MIDI and Sample instances always sit on a `Track`;
/// automation instances sit on an Automation track or on the tempo row
/// (`app_state::TempoRowState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaneOwner {
    Track(usize),
    TempoRow,
}

impl SlimphonicApp {
    /// `all_automation_instances`, to change them.
    pub(crate) fn all_automation_instances_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut AutomationClipInstance> {
        (self.tracks.iter_mut())
            .flat_map(|t| t.automation_instances.iter_mut())
            .chain(self.tempo_row.instances.iter_mut())
    }
}

impl LaneOwner {
    pub(crate) fn track_idx(&self) -> Option<usize> {
        match self {
            LaneOwner::Track(i) => Some(*i),
            LaneOwner::TempoRow => None,
        }
    }

    /// The one rule for drags: a placed clip may move between owners of the same kind
    /// (track to track) but never between a track and the tempo row.
    pub(crate) fn drag_may_cross_to(&self, other: &LaneOwner) -> bool {
        match (self, other) {
            (LaneOwner::Track(_), LaneOwner::Track(_)) => true,
            (a, b) => a == b,
        }
    }
}

/// Every automation instance with its owner: all tracks' lanes, then the tempo row's.
pub(crate) fn all_automation_instances<'a>(
    tracks: &'a [Track],
    tempo_row: &'a [AutomationClipInstance],
) -> impl Iterator<Item = (LaneOwner, &'a AutomationClipInstance)> {
    let on_tracks = tracks.iter().enumerate().flat_map(|(i, t)| {
        t.automation_instances
            .iter()
            .map(move |inst| (LaneOwner::Track(i), inst))
    });
    let on_row = tempo_row.iter().map(|inst| (LaneOwner::TempoRow, inst));
    on_tracks.chain(on_row)
}

impl SlimphonicApp {
    pub(crate) fn all_automation_instances(
        &self,
    ) -> impl Iterator<Item = (LaneOwner, &AutomationClipInstance)> {
        all_automation_instances(&self.tracks, &self.tempo_row.instances)
    }

    /// The automation instances `owner` holds; `None` if the track is gone.
    pub(crate) fn automation_instances_of(
        &self,
        owner: &LaneOwner,
    ) -> Option<&Vec<AutomationClipInstance>> {
        match owner {
            LaneOwner::Track(i) => self.tracks.get(*i).map(|t| &t.automation_instances),
            LaneOwner::TempoRow => Some(&self.tempo_row.instances),
        }
    }

    pub(crate) fn instances_mut(
        &mut self,
        owner: &LaneOwner,
    ) -> Option<&mut Vec<AutomationClipInstance>> {
        match owner {
            LaneOwner::Track(i) => self.tracks.get_mut(*i).map(|t| &mut t.automation_instances),
            LaneOwner::TempoRow => Some(&mut self.tempo_row.instances),
        }
    }
}
