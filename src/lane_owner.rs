//! Who owns a lane of clip instances: a track, one clip-bound automation lane of a MIDI clip,
//! or the tempo row.

use crate::midi_clip::{MidiAutomationTarget, MidiClip};
use crate::{AutomationClipInstance, SlimphonicApp, Track};

/// The owner of one lane of placed clips. MIDI and Sample instances always sit on a `Track`;
/// automation instances sit on an Automation track, in a MIDI clip's own lane, or on the tempo
/// row (`app_state::TempoRowState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaneOwner {
    Track(usize),
    MidiLane {
        midi_clip_id: u64,
        target: MidiAutomationTarget,
    },
    TempoRow,
}

impl SlimphonicApp {
    /// `all_automation_instances`, to change them.
    pub(crate) fn all_automation_instances_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut AutomationClipInstance> {
        let on_tracks = (self.tracks.iter_mut()).flat_map(|t| t.automation_instances.iter_mut());
        let in_clips = (self.midi_library.iter_mut())
            .flat_map(|c| c.automation_lanes.iter_mut())
            .flat_map(|lane| lane.instances.iter_mut());
        on_tracks
            .chain(in_clips)
            .chain(self.tempo_row.instances.iter_mut())
    }
}

impl LaneOwner {
    pub(crate) fn track_idx(&self) -> Option<usize> {
        match self {
            LaneOwner::Track(i) => Some(*i),
            LaneOwner::MidiLane { .. } | LaneOwner::TempoRow => None,
        }
    }

    /// The one rule for drags: a placed clip may move between owners of the same kind
    /// (track to track) but never between a track and a MIDI clip's lane, nor between two
    /// MIDI-clip lanes (their beats are clip-relative to different clips); the tempo row
    /// only moves within itself.
    pub(crate) fn drag_may_cross_to(&self, other: &LaneOwner) -> bool {
        match (self, other) {
            (LaneOwner::Track(_), LaneOwner::Track(_)) => true,
            (a, b) => a == b,
        }
    }
}

/// Every automation instance with its owner: all tracks' lanes, each MIDI clip's lanes, then the
/// tempo row's.
pub(crate) fn all_automation_instances<'a>(
    tracks: &'a [Track],
    midi_library: &'a [MidiClip],
    tempo_row: &'a [AutomationClipInstance],
) -> impl Iterator<Item = (LaneOwner, &'a AutomationClipInstance)> {
    let on_tracks = tracks.iter().enumerate().flat_map(|(i, t)| {
        t.automation_instances
            .iter()
            .map(move |inst| (LaneOwner::Track(i), inst))
    });
    let in_clips = midi_library.iter().flat_map(|c| {
        c.automation_lanes.iter().flat_map(move |lane| {
            let owner = LaneOwner::MidiLane {
                midi_clip_id: c.id,
                target: lane.target,
            };
            lane.instances.iter().map(move |inst| (owner, inst))
        })
    });
    let on_row = tempo_row.iter().map(|inst| (LaneOwner::TempoRow, inst));
    on_tracks.chain(in_clips).chain(on_row)
}

impl SlimphonicApp {
    pub(crate) fn all_automation_instances(
        &self,
    ) -> impl Iterator<Item = (LaneOwner, &AutomationClipInstance)> {
        all_automation_instances(&self.tracks, &self.midi_library, &self.tempo_row.instances)
    }

    /// The automation instances `owner` holds; `None` if the track or lane is gone.
    pub(crate) fn automation_instances_of(
        &self,
        owner: &LaneOwner,
    ) -> Option<&Vec<AutomationClipInstance>> {
        match owner {
            LaneOwner::Track(i) => self.tracks.get(*i).map(|t| &t.automation_instances),
            LaneOwner::TempoRow => Some(&self.tempo_row.instances),
            LaneOwner::MidiLane {
                midi_clip_id,
                target,
            } => self
                .midi_library
                .iter()
                .find(|c| c.id == *midi_clip_id)?
                .automation_lanes
                .iter()
                .find(|l| l.target == *target)
                .map(|l| &l.instances),
        }
    }

    pub(crate) fn instances_mut(
        &mut self,
        owner: &LaneOwner,
    ) -> Option<&mut Vec<AutomationClipInstance>> {
        match owner {
            LaneOwner::Track(i) => self.tracks.get_mut(*i).map(|t| &mut t.automation_instances),
            LaneOwner::TempoRow => Some(&mut self.tempo_row.instances),
            LaneOwner::MidiLane {
                midi_clip_id,
                target,
            } => self
                .midi_library
                .iter_mut()
                .find(|c| c.id == *midi_clip_id)?
                .automation_lanes
                .iter_mut()
                .find(|l| l.target == *target)
                .map(|l| &mut l.instances),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_never_crosses_lane_owner_kinds() {
        let lane = |id| LaneOwner::MidiLane {
            midi_clip_id: id,
            target: MidiAutomationTarget::ModWheel,
        };
        assert!(LaneOwner::Track(0).drag_may_cross_to(&LaneOwner::Track(3)));
        assert!(!LaneOwner::Track(0).drag_may_cross_to(&lane(1)));
        assert!(!lane(1).drag_may_cross_to(&LaneOwner::Track(0)));
        assert!(lane(1).drag_may_cross_to(&lane(1)));
        assert!(!lane(1).drag_may_cross_to(&lane(2)));
    }

    #[test]
    fn all_automation_instances_visits_tracks_and_midi_lanes() {
        let mut app = SlimphonicApp::for_test();
        let track = app.add_automation_track();
        let clip = app.create_automation_clip(4.0);
        app.create_automation_instance(track, clip, 2.0);
        let midi_id = app.create_midi_clip(None);
        app.add_midi_clip_automation_at(midi_id, MidiAutomationTarget::ModWheel, 0.0, 4.0);
        let seen: Vec<LaneOwner> = app.all_automation_instances().map(|(o, _)| o).collect();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0], LaneOwner::Track(track));
        assert_eq!(
            seen[1],
            LaneOwner::MidiLane {
                midi_clip_id: midi_id,
                target: MidiAutomationTarget::ModWheel
            }
        );
        let owner = seen[1];
        assert_eq!(app.instances_mut(&owner).map(|v| v.len()), Some(1));
        assert!(app.instances_mut(&LaneOwner::Track(99)).is_none());
    }
}
