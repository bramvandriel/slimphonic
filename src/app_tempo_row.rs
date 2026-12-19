//! The tempo row in the session: the song's tempo map (the row compiled, or flat), what the
//! row's placements mean to the evaluator, the placement rule that keeps knob clips off the
//! row and tempo clips off every track lane, and what the row's gestures do (`ui/tracks/tempo_row.rs`
//! draws it and returns them).

use crate::app_clips::SelectedClipInstance;
use crate::automation::tempo::{self, PlacedTempoRow};
use crate::automation::{AutomationPoint, ClipDomain, ClipMode, PlacedAutomationClip};
use crate::editor_window::EditorWindow;
use crate::lane_owner::LaneOwner;
use crate::project::pieces::PieceName;
use crate::tempo_map::TempoMap;
use crate::track_layout::{HeightState, HeightStep, TrackHeight};
use crate::ui::tracks::{LaneAction, TempoRowOutput};
use crate::{ClipKind, ClipRef, DragPayload, SlimphonicApp};
use std::hash::{Hash, Hasher};

/// What the Status bar says when something that is not a tempo clip is offered to the row.
pub(crate) const REFUSED_ON_THE_ROW: &str =
    "The tempo row takes tempo clips and adjustment clips only.";

/// A clip to make on the tempo row: a line from `line[0]` to `line[1]`, each a (value, tension)
/// on the clip's axis.
pub(crate) struct RowClip {
    pub domain: ClipDomain,
    pub mode: ClipMode,
    pub name: &'static str,
    pub start_beat: f32,
    pub length_beats: f32,
    pub line: [(f32, f32); 2],
    /// Closing its first editor untouched takes it away again.
    pub discard_if_untouched: bool,
}

impl SlimphonicApp {
    /// The project's own tempo map: the tempo row compiled around the start tempo, flat when
    /// the row is empty. What is saved, exported, frozen and hashed, whatever tempo is being
    /// played; the compile is kept until its inputs change, so the many readers of one frame
    /// share one cut.
    pub(crate) fn project_map(&self) -> TempoMap {
        self.compiled_project_map().0
    }

    /// The map the engine plays and the playhead follows: the project's map, or while the
    /// tempo comes from outside the flat outside tempo with the phase lock's trim. An export
    /// or a Freeze render holds the engine, so it reads the project map for its length.
    pub(crate) fn played_map(&self) -> TempoMap {
        self.played_map_at_trim(self.tempo_row.follow_trim)
    }

    /// [`Self::played_map`] without the phase lock's trim: the tempo project time runs at,
    /// which a take recorded under the trim is stretched to (`take_drift::TrimTrack`).
    pub(crate) fn untrimmed_played_map(&self) -> TempoMap {
        self.played_map_at_trim(0.0)
    }

    fn played_map_at_trim(&self, trim: f64) -> TempoMap {
        if !self.tempo_row.from_outside || self.plays_locally() {
            return self.project_map();
        }
        // The phase lock's trim steers the played tempo, never the BPM the field shows.
        let trimmed = (f64::from(self.played_bpm().max(1.0)) * (1.0 + trim)) as f32;
        tempo::compile(
            &PlacedTempoRow::default(),
            self.tempo_bpm.max(1.0),
            Some(trimmed),
        )
        .map
    }

    /// Runs `begin` (a render's `begin_render` or `begin_track_render`) with the project map
    /// the engine's published one: a render takes its tempo from there. While it runs,
    /// `played_map` is the project map, so the per-frame publish keeps it; the frame after it
    /// ends the played map goes out again. `None` without an engine.
    pub(crate) fn begin_render_on_project_map<R>(
        &mut self,
        begin: impl FnOnce(&mut crate::audio::AudioEngine) -> R,
    ) -> Option<R> {
        let map = self.project_map();
        let audio = self.audio.as_mut()?;
        audio.publish_map(map);
        Some(begin(audio))
    }

    /// [`Self::project_map`], and whether the cut had to widen its tolerance for the segment
    /// limit.
    fn compiled_project_map(&self) -> (TempoMap, bool) {
        let start = self.tempo_bpm.max(1.0);
        if self.tempo_row.instances.is_empty() {
            return (
                tempo::compile(&PlacedTempoRow::default(), start, None).map,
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
            // A generated clip renders at the start tempo, never against the map it is part
            // of: the map would depend on its own render.
            let placed = PlacedAutomationClip::placed(
                inst.start_beat,
                inst.trim_start,
                length,
                lib.points_at(length, self.tempo_bpm.max(1.0)),
            );
            if lib.is_adjustment() {
                adjustments.push(placed);
            } else if lib.is_tempo() {
                tempo_clips.push(placed);
            }
        }
        PlacedTempoRow::new(tempo_clips, adjustments)
    }

    /// What `compiled_project_map` depends on, as one hash: the start tempo, every placement and
    /// the curve and length of each clip it names.
    fn tempo_row_key(&self, start: f32) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        start.to_bits().hash(&mut h);
        self.bar_beats().to_bits().hash(&mut h);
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
                (lib.domain as u8, lib.mode as u8, lib.length_beats.to_bits()).hash(&mut h);
                // A generated clip's stored points are a stub; its settings are what play.
                // Hashing its render would make this key render the LFO every frame.
                if let Some(lfo) = lib.generator() {
                    lfo.hash_params(&mut h);
                } else {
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
        }
        h.finish()
    }

    /// Once a frame, before the map is published: whether a MIDI clock or Ableton Link drives
    /// the tempo (the row is then not played), and a Status line the first time the cut had to
    /// widen. The BPM field's editability is its own question (`bpm_field_view`): Link keeps it.
    pub(crate) fn refresh_tempo_row(&mut self) {
        self.tempo_row.from_outside = self.link.on
            || !crate::midi_sync::bpm_field_view(
                self.midi_sync.settings(),
                self.midi_sync.is_connected(),
                self.midi_clock_receiving(),
            )
            .editable;
        let widened = self.compiled_project_map().1;
        if widened && !self.tempo_row.widening_reported {
            self.status.warn(
                "The tempo row has too many changes: the tempo curve is played coarser or cut short."
                    .to_string(),
            );
        }
        self.tempo_row.widening_reported = widened;
    }

    /// The tempo being played right now, before the phase lock's trim: the followed clock's
    /// measured tempo while following (the project's own until the first measurement), the
    /// project's `tempo_bpm` otherwise. Every reader that means "the tempo heard now" (the
    /// BPM field while following, readouts, what panels are told) asks this, never
    /// `tempo_bpm`, which is the project's and a sync never writes.
    pub(crate) fn played_bpm(&self) -> f32 {
        match self.tempo_row.external_bpm {
            Some(external) if self.tempo_row.from_outside => external,
            _ => self.tempo_bpm,
        }
    }

    /// Whether the tempo comes from outside the project, so the tempo row is not played and
    /// takes no edits: following a MIDI clock or Ableton Link on. Refreshed once a frame
    /// by `refresh_tempo_row`; Send keeps the row working.
    pub(crate) fn tempo_from_outside(&self) -> bool {
        self.tempo_row.from_outside
    }

    /// Whether the Tracks pane and the Mixer make room for the tempo row this frame: only
    /// "Show tempo row" does it, whatever the row holds.
    pub(crate) fn tempo_row_shown(&self) -> bool {
        self.tempo_row.shown
    }

    /// "Show tempo row": hiding takes the row's clips out of the selection; they still play.
    /// Not an undo step.
    pub(crate) fn set_tempo_row_shown(&mut self, shown: bool) {
        self.tempo_row.shown = shown;
        self.prune_clip_selection();
    }

    /// How the row is drawn: Collapsed or Standard, never hidden or taller.
    pub(crate) fn tempo_row_state(&self) -> HeightState {
        match self.tempo_row.height.state {
            HeightState::Collapsed => HeightState::Collapsed,
            _ => HeightState::Standard,
        }
    }

    /// The row's height in pixels, `None` while it is not shown: the one number the Tracks
    /// pane's scrolling list and the Mixer's stand-in allocation both start with.
    pub(crate) fn tempo_row_height(&self) -> Option<f32> {
        self.tempo_row_shown().then(|| {
            crate::track_layout::height_px(
                self.tempo_row_state(),
                None,
                &self.tracks_view.track_layout_config,
            )
        })
    }

    /// The height buttons and the collapsed line's click: Standard to Collapsed and back, one undo step.
    fn step_tempo_row_height(&mut self, step: HeightStep) {
        let next = match (self.tempo_row_state(), step) {
            (HeightState::Standard, HeightStep::Smaller) => HeightState::Collapsed,
            (HeightState::Collapsed, HeightStep::Larger) => HeightState::Standard,
            _ => return,
        };
        self.push_app_undo();
        self.tempo_row.height = TrackHeight {
            state: next,
            expanded_multiple: None,
        };
    }

    /// Double-clicking empty space on the tempo row: a one-bar tempo clip at the tempo the
    /// tempo clips give there (the start tempo before the first; adjustments left out, so
    /// placing it changes nothing), placed and opened, as one undo step. Closing that first
    /// editor untouched takes it away again (`close_automation_editor`).
    pub(crate) fn add_tempo_clip_at(&mut self, start_beat: f32) {
        let percent = self.tempo_clip_percent_at(start_beat);
        let length = self.bar_beats();
        self.add_row_clip(RowClip {
            domain: ClipDomain::Tempo,
            mode: ClipMode::Absolute,
            name: "Tempo",
            start_beat,
            length_beats: length,
            line: [(percent, 0.0), (percent, 0.0)],
            discard_if_untouched: true,
        });
    }

    /// The tempo the tempo clips give at `beat` (the start tempo before the first; adjustments
    /// left out), as a point on a tempo clip's axis.
    pub(crate) fn tempo_clip_percent_at(&self, beat: f32) -> f32 {
        crate::automation::evaluate_track(&self.placed_tempo_row().tempo, beat)
            .unwrap_or_else(|| tempo::percent_of_bpm(self.tempo_bpm))
            .clamp(0.0, 100.0)
    }

    /// A new library clip on the tempo row, placed and opened in the editor, as one undo step.
    pub(crate) fn add_row_clip(&mut self, new: RowClip) {
        if self.refuse_if_held(PieceName::Song) {
            return;
        }
        // Before this step's checkpoint: closing an untouched new clip rewrites the history.
        // A pinned plugin window stays open.
        self.close_editor();
        self.push_app_undo();
        let points = [(0.0, new.line[0]), (new.length_beats, new.line[1])]
            .iter()
            .enumerate()
            .map(|(i, &(time_beats, (value, tension)))| AutomationPoint {
                id: i as u64 + 1,
                time_beats,
                value,
                tension,
            })
            .collect();
        let clip_id = self.push_library_automation_clip(points, new.length_beats);
        let name = crate::names::make_unique_name(new.name, |n| {
            self.automation_library.iter().any(|c| c.name == n)
        })
        .unwrap_or_else(|| format!("{} {}", new.name, clip_id + 1));
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            clip.domain = new.domain;
            clip.mode = new.mode;
            clip.name = name;
            if new.discard_if_untouched {
                clip.discard_if_closed_untouched = Some(crate::automation::UntouchedClip::of(clip));
            }
        }
        self.place_clip(
            &LaneOwner::TempoRow,
            ClipRef::Automation(clip_id),
            new.start_beat,
        );
        self.open_editor(EditorWindow::Automation(clip_id));
    }

    /// Applies what the tempo row's drawing returned this frame.
    pub(crate) fn apply_tempo_row_output(&mut self, out: TempoRowOutput, effective_snap: bool) {
        if out.select {
            self.selection = crate::Selection::TempoRow;
        }
        if let Some(step) = out.height_step {
            self.step_tempo_row_height(step);
        }
        if out.expand {
            self.step_tempo_row_height(HeightStep::Larger);
        }
        if let Some((sel, mods)) = out.clip_click {
            self.click_clip(sel, mods);
        }
        if out.clear_selection {
            self.clip_selection.clear();
        }
        if out.clip_menu.is_some() {
            self.dialogs.clip_menu = out.clip_menu;
        }
        // Clicks and opening a clip's editor are views; every other action edits the Song.
        let edits = |a: &LaneAction| {
            !matches!(
                a,
                LaneAction::Click { .. }
                    | LaneAction::OpenEditor { .. }
                    | LaneAction::PointMenuOpened
                    | LaneAction::EmptyPress { .. }
            )
        };
        let (mut lane, mut drop_at) = (out.lane, out.drop_at);
        if (lane.iter().any(edits) || drop_at.is_some()) && self.refuse_if_held(PieceName::Song) {
            lane.retain(|a| !edits(a));
            drop_at = None;
        }
        let (place, lane): (Vec<_>, Vec<_>) = lane
            .into_iter()
            .partition(|a| matches!(a, LaneAction::PlaceNew { .. }));
        let lane = lane
            .into_iter()
            .filter(|action| !self.takes_row_set_drag(action))
            .collect();
        self.apply_lane_actions(lane);
        for action in place {
            if let LaneAction::PlaceNew { beat } = action {
                let bar_start = self.floor_to_bar(beat);
                self.add_tempo_clip_at(bar_start);
            }
        }
        self.apply_start_tempo_drag(out.start_tempo);
        if let Some(beat) = drop_at {
            if let Some(payload) = self.dragging.take() {
                self.drop_on_tempo_row(payload, beat, effective_snap);
            }
        }
    }

    /// A new LFO-macher on the tempo row at `start_beat`, locked to Multiply (a breathing
    /// tempo), as one undo step. Returns its library id.
    pub(crate) fn add_lfo_macher_on_row(&mut self, start_beat: f32) -> u64 {
        let clip_id = self.as_one_undo_step(|app| {
            let id = app
                .create_generated_automation_clip(crate::automation::lfo::LfoGenerator::default());
            if let Some(clip) = app.automation_library.iter_mut().find(|c| c.id == id) {
                clip.domain = ClipDomain::Tempo;
                clip.mode = ClipMode::Multiply;
            }
            app.place_clip(&LaneOwner::TempoRow, ClipRef::Automation(id), start_beat);
            id
        });
        self.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Automation(
            clip_id,
        )));
        clip_id
    }

    /// The press of a row clip's body drag when it sits in a selection of several: the set is
    /// carried as a track lane's is (`DragPayload::Instance`, dropped on any lane; with the copy
    /// modifier every member is copied in place and the copies are carried). Returns whether it
    /// took the drag; a lone clip's drag is left to `apply_lane_actions`, which moves it live.
    fn takes_row_set_drag(&mut self, action: &LaneAction) -> bool {
        let LaneAction::Body {
            owner: LaneOwner::TempoRow,
            instance_id,
            grab_offset_beats,
            first_frame,
            copy,
            ..
        } = action
        else {
            return false;
        };
        if *first_frame {
            let source = LaneOwner::TempoRow;
            let kind = ClipKind::Automation;
            if self
                .dragged_clip_set(kind, &source, *instance_id, *grab_offset_beats)
                .is_some()
            {
                let mut instance_id = *instance_id;
                if *copy {
                    let pressed = SelectedClipInstance::on_tempo_row(instance_id);
                    instance_id = self
                        .duplicate_selection_for_drag(pressed)
                        .unwrap_or(instance_id);
                }
                self.dragging = Some(DragPayload::Instance {
                    kind,
                    source,
                    instance_id,
                    grab_offset_beats: *grab_offset_beats,
                });
            }
        }
        matches!(
            self.dragging,
            Some(DragPayload::Instance {
                source: LaneOwner::TempoRow,
                ..
            })
        )
    }

    /// A Browser clip let go over the tempo row at `beat`: a tempo or adjustment clip is
    /// placed (one undo step), anything else is refused with a line in the Status bar.
    fn drop_on_tempo_row(&mut self, payload: DragPayload, beat: f32, effective_snap: bool) {
        match payload {
            DragPayload::AutomationFromLibrary(clip_id) => {
                if !self.clip_fits(ClipRef::Automation(clip_id), &LaneOwner::TempoRow) {
                    return;
                }
                let snapped =
                    crate::clip_placement::snapped_place(beat, self.snap_grid(), effective_snap);
                self.as_one_undo_step(|app| {
                    app.place_clip(&LaneOwner::TempoRow, ClipRef::Automation(clip_id), snapped);
                });
                self.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Automation(
                    clip_id,
                )));
            }
            // The editor stays closed, as on a track lane.
            DragPayload::NewLfoMacher => {
                let snapped =
                    crate::clip_placement::snapped_place(beat, self.snap_grid(), effective_snap);
                self.add_lfo_macher_on_row(snapped);
            }
            DragPayload::Instance {
                kind,
                source,
                instance_id,
                grab_offset_beats,
            } => {
                let moved_set = self.drop_clip_set(
                    kind,
                    &source,
                    instance_id,
                    grab_offset_beats,
                    beat,
                    effective_snap,
                );
                // A lone clip from a track never fits the row (a tempo kind cannot sit on a
                // track); a lone row clip moves live, not by a drop.
                if !moved_set && !source.drag_may_cross_to(&LaneOwner::TempoRow) {
                    self.status.warn(REFUSED_ON_THE_ROW.to_string());
                }
            }
            _ => {}
        }
    }

    /// Whether library clip `clip` may be placed on `owner`; if not, the Status bar says why.
    /// An automation clip fits by its domain and mode, a sample clip on a sample or recording
    /// track, a MIDI clip on any track (a track that plays no notes is the caller's gate,
    /// `can_place_new_clip`).
    pub(crate) fn clip_fits(&mut self, clip: ClipRef, owner: &LaneOwner) -> bool {
        let id = match clip {
            ClipRef::Midi(_) => return true,
            ClipRef::Sample(_) => return self.lane_takes_samples(owner),
            ClipRef::Automation(id) => id,
        };
        let (domain, mode) = self
            .automation_library
            .iter()
            .find(|c| c.id == id)
            .map_or((ClipDomain::Knob, ClipMode::Absolute), |c| {
                (c.domain, c.mode)
            });
        if crate::automation::clip_fits(domain, mode, owner) {
            return true;
        }
        self.status.warn(
            match owner {
                LaneOwner::TempoRow => REFUSED_ON_THE_ROW,
                _ => "A tempo clip goes on the tempo row, not on a track.",
            }
            .to_string(),
        );
        false
    }
}

#[cfg(test)]
mod tests;
