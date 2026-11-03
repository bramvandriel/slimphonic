//! The tempo row in the session: the song's tempo map (the row compiled, or flat), what the
//! row's placements mean to the evaluator, and the placement rule that keeps knob clips off the
//! row and tempo clips off every track lane. Model only: the row is drawn and edited by B2.

use crate::automation::tempo::{self, PlacedTempoRow};
use crate::automation::{AutomationClipKind, PlacedAutomationClip};
use crate::clip_placement::Placement;
use crate::lane_owner::LaneOwner;
use crate::tempo_map::TempoMap;
use crate::{AutomationClipInstance, ClipRef, SlimphonicApp};
use std::hash::{Hash, Hasher};

impl SlimphonicApp {
    /// The song's tempo map as the GUI reads and publishes it: the tempo row compiled around
    /// the start tempo, a flat map at the clock's tempo while a MIDI clock drives it, and flat
    /// when the row is empty. The compile is kept until its inputs change, so the many readers
    /// of one frame share one cut.
    pub(crate) fn song_map(&self) -> TempoMap {
        self.compiled_song_map().0
    }

    /// [`Self::song_map`], and whether the cut had to widen its tolerance for the segment limit.
    fn compiled_song_map(&self) -> (TempoMap, bool) {
        let start = self.tempo_bpm.max(1.0);
        let follow = self.tempo_row.clock_follow.then_some(start);
        if follow.is_some() || self.tempo_row.instances.is_empty() {
            return (
                tempo::compile(&PlacedTempoRow::default(), start, follow).map,
                false,
            );
        }
        let key = self.tempo_row_key(start);
        let mut cache = self.tempo_row.compiled.borrow_mut();
        if cache.as_ref().is_none_or(|(k, _)| *k != key) {
            *cache = Some((key, tempo::compile(&self.placed_tempo_row(), start, None)));
        }
        cache
            .as_ref()
            .map(|(_, c)| (c.map.clone(), c.widened))
            .unwrap_or_else(|| (TempoMap::flat(f64::from(start)), false))
    }

    /// The row's placements at song beats, for the evaluator: tempo clips and adjustments
    /// apart. A placement whose clip is gone, or is not a tempo kind, is left out.
    pub(crate) fn placed_tempo_row(&self) -> PlacedTempoRow {
        let (mut tempo_clips, mut adjustments) = (Vec::new(), Vec::new());
        for inst in &self.tempo_row.instances {
            let Some(lib) = self
                .automation_library
                .iter()
                .find(|c| c.id == inst.clip_id)
            else {
                continue;
            };
            let length = inst.placement.effective_length(lib.length_beats);
            let placed = PlacedAutomationClip::placed(
                inst.start_beat,
                inst.trim_start,
                length,
                lib.points_for(length),
            );
            match lib.kind {
                AutomationClipKind::Tempo => tempo_clips.push(placed),
                AutomationClipKind::Adjustment => adjustments.push(placed),
                AutomationClipKind::Knob => {}
            }
        }
        PlacedTempoRow::new(tempo_clips, adjustments)
    }

    /// What `compiled_song_map` depends on, as one hash: the start tempo, every placement and
    /// the curve and length of each clip it names.
    fn tempo_row_key(&self, start: f32) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        start.to_bits().hash(&mut h);
        for inst in &self.tempo_row.instances {
            let p = &inst.placement;
            (inst.clip_id, p.start_beat.to_bits(), p.trim_start.to_bits()).hash(&mut h);
            match p.length {
                crate::clip_placement::PlacementLength::FollowsClip => 0u8.hash(&mut h),
                crate::clip_placement::PlacementLength::Pinned(v) => {
                    (1u8, v.to_bits()).hash(&mut h)
                }
            }
            if let Some(lib) = self
                .automation_library
                .iter()
                .find(|c| c.id == inst.clip_id)
            {
                (lib.kind as u8, lib.length_beats.to_bits()).hash(&mut h);
                for pt in &lib.points {
                    (
                        pt.time_beats.to_bits(),
                        pt.value.to_bits(),
                        pt.tension.to_bits(),
                    )
                        .hash(&mut h);
                }
            }
        }
        h.finish()
    }

    /// Once a frame, before the map is published: whether a MIDI clock drives the tempo (the
    /// row is then not played), and a Status line the first time the cut had to widen.
    pub(crate) fn refresh_tempo_row(&mut self) {
        self.tempo_row.clock_follow = !crate::midi_sync::bpm_field_view(
            self.midi_sync.settings(),
            self.midi_sync.is_connected(),
            self.midi_clock_receiving(),
        )
        .editable;
        let widened = self.compiled_song_map().1;
        if widened && !self.tempo_row.widening_reported {
            self.status_message = Some(
                "The tempo row has too many changes: the tempo curve is played coarser."
                    .to_string(),
            );
        }
        self.tempo_row.widening_reported = widened;
    }

    /// Whether library clip `clip` may be placed on `owner`; if not, the Status bar says why.
    /// Only automation clips have a kind; every other clip fits anywhere it is offered.
    pub(crate) fn clip_fits(&mut self, clip: ClipRef, owner: &LaneOwner) -> bool {
        let ClipRef::Automation(id) = clip else {
            return true;
        };
        let kind = self
            .automation_library
            .iter()
            .find(|c| c.id == id)
            .map_or(AutomationClipKind::Knob, |c| c.kind);
        if kind.fits(owner) {
            return true;
        }
        self.status_message = Some(
            match owner {
                LaneOwner::TempoRow => "The tempo row takes tempo clips and adjustment clips only.",
                _ => "A tempo clip goes on the tempo row, not on a track.",
            }
            .to_string(),
        );
        false
    }

    /// Places automation clip `clip_id` on `owner`'s lane at `start_beat`; refused (and said in
    /// the Status bar) if its kind does not fit there. Returns whether it was placed.
    pub(crate) fn place_automation_instance(
        &mut self,
        owner: &LaneOwner,
        clip_id: u64,
        start_beat: f32,
    ) -> bool {
        if !self.clip_fits(ClipRef::Automation(clip_id), owner) {
            return false;
        }
        let id = self.ids.fresh_automation_instance();
        let Some(list) = self.instances_mut(owner) else {
            return false;
        };
        list.push(AutomationClipInstance {
            id,
            clip_id,
            placement: Placement::at(start_beat),
        });
        true
    }
}

#[cfg(test)]
mod tests;
