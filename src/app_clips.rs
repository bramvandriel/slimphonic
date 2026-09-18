//! The clip-placement operations every kind shares, generic over
//! `PlacedClip`: move (within or across tracks), remove, and finishing a
//! Ctrl+drag duplicate. `app_midi.rs`, `app_samples.rs` and
//! `app_automation.rs` keep their kind-named entry points as one-line
//! wrappers that pick the track's list, so callers and tests read as
//! before while the behaviour lives here once.

use crate::clip_placement::PlacedClip;
use crate::{snap_beat, SlimphonicApp, Track};

impl SlimphonicApp {
    /// Repositions a placed clip (snapped unless `snap` is false), moving
    /// it to another track if dropped there. `list` picks the kind's own
    /// instance list on a track.
    pub(crate) fn move_placed_clip<T: PlacedClip>(
        &mut self,
        list: fn(&mut Track) -> &mut Vec<T>,
        source_idx: usize,
        instance_id: u64,
        target_idx: usize,
        new_start_beat: f32,
        snap: bool,
    ) {
        self.push_app_undo();
        let new_start_beat = snap_beat(new_start_beat.max(0.0), self.grid_division, snap);
        if source_idx == target_idx {
            if let Some(track) = self.tracks.get_mut(source_idx) {
                if let Some(inst) = list(track).iter_mut().find(|c| c.id() == instance_id) {
                    inst.placement_mut().start_beat = new_start_beat;
                }
            }
            return;
        }
        let Some(source) = self.tracks.get_mut(source_idx) else {
            return;
        };
        let Some(pos) = list(source).iter().position(|c| c.id() == instance_id) else {
            return;
        };
        let mut inst = list(source).remove(pos);
        inst.placement_mut().start_beat = new_start_beat;
        if let Some(target) = self.tracks.get_mut(target_idx) {
            list(target).push(inst);
        } else if let Some(source) = self.tracks.get_mut(source_idx) {
            // Target vanished somehow (shouldn't happen) — put it back
            // rather than silently discarding it.
            list(source).push(inst);
        }
    }

    /// Removes one placement; the library entry and other placements are
    /// untouched.
    pub(crate) fn remove_placed_clip<T: PlacedClip>(
        &mut self,
        list: fn(&mut Track) -> &mut Vec<T>,
        track_idx: usize,
        instance_id: u64,
    ) {
        self.push_app_undo();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            list(track).retain(|inst| inst.id() != instance_id);
        }
    }

    /// Finishes a Ctrl+drag duplicate: `dup` is a clone whose `new_id`
    /// was predicted before the row loop borrowed `self.tracks`; this
    /// bumps `next_id` past it and inserts it.
    pub(crate) fn finish_duplicate_placed_clip<T: PlacedClip>(
        &mut self,
        list: fn(&mut Track) -> &mut Vec<T>,
        next_id: fn(&mut Self) -> &mut u64,
        track_idx: usize,
        new_id: u64,
        mut dup: T,
    ) {
        self.push_app_undo();
        dup.set_id(new_id);
        let counter = next_id(self);
        *counter = (*counter).max(new_id + 1);
        if let Some(track) = self.tracks.get_mut(track_idx) {
            list(track).push(dup);
        }
    }
}
