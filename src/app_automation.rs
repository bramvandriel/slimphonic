//! Automation clip/instance lifecycle for both binding mechanisms
//! (track-bound clips and a MIDI clip's clip-bound lanes), plus resolving
//! both into the audio thread's flattened shapes every frame.

use crate::app_state::new_id;
use crate::automation::{ClipDomain, ClipMode};
use crate::editor_window::EditorWindow;
use crate::lane_owner::LaneOwner;
use crate::names::make_unique_name;
use crate::ui::automation_ui;
use crate::ui::tracks::{AutomationPointEdit, EraserHit, LaneAction};
use crate::{
    automation, midi_clip, AutomationClipInstance, ClipRef, DragPayload, SlimphonicApp, TrackKind,
};
#[cfg(test)]
use crate::{
    clap_host, ladspa, parameters, vst3_host, AnyPluginInfo, InstrumentKind, InstrumentSlot,
    RouteEdge, RouteTarget,
};
#[cfg(test)]
use eframe::egui;
#[cfg(test)]
use std::sync::Arc;

impl SlimphonicApp {
    /// Creates a new library automation clip (a flat line) and opens its
    /// editor; the primitive `add_automation_clip_at` and project-load use.
    pub(crate) fn create_automation_clip(&mut self, length_beats: f32) -> u64 {
        // Closed before the clip exists: closing an untouched new clip rewrites the undo history.
        self.close_editor();
        let id = self.push_library_automation_clip(Vec::new(), length_beats);
        self.open_editor(EditorWindow::Automation(id));
        id
    }

    /// "`prefix` 1", "`prefix` 2", ...: the first name no library automation clip has.
    fn free_library_name(&self, prefix: &str) -> String {
        (1u32..)
            .map(|n| format!("{prefix} {n}"))
            .find(|candidate| self.automation_library.iter().all(|c| &c.name != candidate))
            .expect("an unbounded counter always finds a free name")
    }

    /// A new library automation clip, editor closed. `points` must satisfy
    /// the library invariant (first at 0, last at `length_beats`); empty
    /// means the default flat line at 0%. Returns its id.
    pub(crate) fn push_library_automation_clip(
        &mut self,
        points: Vec<automation::AutomationPoint>,
        length_beats: f32,
    ) -> u64 {
        let id = new_id();
        let name = self.free_library_name("Automation");
        let mut clip = automation::AutomationLibraryClip::new(id, name, length_beats);
        if !points.is_empty() {
            clip.next_point_id = points.iter().map(|p| p.id).max().unwrap_or(0) + 1;
            clip.points = points;
        }
        self.automation_library.push(clip);
        id
    }

    /// A new library clip computed by `lfo`, named "LFO-macher 1", "LFO-macher 2",
    /// ... and not opened. Does not checkpoint: the caller wraps it with the
    /// placement in one undo step.
    pub(crate) fn create_generated_automation_clip(
        &mut self,
        lfo: automation::lfo::LfoGenerator,
    ) -> u64 {
        let id = new_id();
        let name = self.free_library_name("LFO-macher");
        let bar_beats = self.bar_beats();
        let mut clip = automation::AutomationLibraryClip::new_generated(id, name, lfo, bar_beats);
        // Drawn this frame already, before the next tempo pass.
        clip.set_render_tempo(self.tempo_bpm, bar_beats);
        self.automation_library.push(clip);
        id
    }

    /// A new LFO-macher with the default settings, placed on Automation track
    /// `track_idx` at `start_beat`, its editor closed (a double-click opens it),
    /// as one undo step. The Browser template's drop and the lane menu's "New
    /// LFO-macher" both come here; any other kind of track refuses with a line
    /// in the Status bar. Returns the clip's id.
    pub(crate) fn add_lfo_macher_at(&mut self, track_idx: usize, start_beat: f32) -> Option<u64> {
        if self.tracks.get(track_idx).map(|t| t.kind) != Some(TrackKind::Automation) {
            self.status
                .warn("An LFO-macher goes on an Automation track.");
            return None;
        }
        let clip_id = self.as_one_undo_step(|app| {
            let id = app.create_generated_automation_clip(automation::lfo::LfoGenerator::default());
            app.create_automation_instance(track_idx, id, start_beat);
            id
        });
        self.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Automation(
            clip_id,
        )));
        Some(clip_id)
    }

    /// Places `clip_id` on `track_idx`'s automation lane at `start_beat`
    /// — mirrors `create_midi_instance`.
    pub(crate) fn create_automation_instance(
        &mut self,
        track_idx: usize,
        clip_id: u64,
        start_beat: f32,
    ) {
        self.place_automation_instance(&LaneOwner::Track(track_idx), clip_id, start_beat);
    }

    /// Whether library clip `clip_id` is an LFO-macher's, whose points
    /// nothing may edit by hand.
    pub(crate) fn automation_clip_is_generated(&self, clip_id: u64) -> bool {
        self.automation_library
            .iter()
            .any(|c| c.id == clip_id && c.is_generated())
    }

    /// Tells every generated clip the tempo and bar length to render at,
    /// ahead of the resolvers and the lane drawing; a clip renders a length
    /// the first time it is asked for it (`points_for`). Two compares per
    /// clip while nothing changed.
    pub(crate) fn refresh_generated_automation(&mut self) {
        let (bpm, bar_beats) = (self.tempo_bpm, self.bar_beats());
        for clip in &mut self.automation_library {
            if clip.is_generated() {
                clip.set_render_tempo(bpm, bar_beats);
            }
        }
    }

    /// Applies the edits an LFO editor collected while its clip was borrowed:
    /// `Instant` and `Begin` checkpoint the app undo and the clip's generator
    /// history; `Continue` folds into the checkpoint a `Begin` made. Each edit
    /// then sets the clip's natural length at this meter and grows any
    /// placement its fades no longer fit, inside the same undo step (the
    /// editor's own undo restores the generator alone; the app's restores the
    /// grown lengths too).
    pub(crate) fn apply_lfo_edits(&mut self, edits: Vec<crate::ui::lfo_macher_ui::LfoEdit>) {
        for edit in edits {
            let Some(index) = self
                .automation_library
                .iter()
                .position(|c| c.id == edit.clip_id && c.is_generated())
            else {
                continue;
            };
            let clip_id = edit.clip_id;
            let checkpoint = |app: &mut Self| {
                app.push_app_undo();
                app.automation_library[index].push_history();
            };
            self.gesture_step(edit.gesture, checkpoint, |app| {
                let bar_beats = app.bar_beats();
                app.automation_library[index].set_generator(edit.lfo, bar_beats);
                app.grow_instances_to_minimum(clip_id);
            });
        }
    }

    /// Applies a generator the editor's own undo or redo yielded: sets it with an
    /// app checkpoint but leaves the clip's history alone (`EditHistory::undo`
    /// and `redo` already did its bookkeeping).
    pub(crate) fn set_lfo(
        &mut self,
        clip_id: u64,
        lfo: automation::lfo::LfoGenerator,
        mode: ClipMode,
    ) {
        let offers = self.automation_clip_mode_offers(clip_id);
        let Some(index) = self
            .automation_library
            .iter()
            .position(|c| c.id == clip_id && c.is_generated())
        else {
            return;
        };
        self.push_app_undo();
        let bar_beats = self.bar_beats();
        let clip = &mut self.automation_library[index];
        clip.set_generator(lfo, bar_beats);
        // A mode the clip's placement no longer offers stays as it is; the generator still
        // comes back.
        if offers.modes.contains(&mode) {
            clip.mode = mode;
        }
        self.grow_instances_to_minimum(clip_id);
    }

    /// Applies one frame of an LFO editor window.
    pub(crate) fn apply_lfo_window_output(
        &mut self,
        clip_id: u64,
        output: crate::ui::lfo_macher_ui::WindowOutput,
    ) {
        self.apply_lfo_edits(output.edits);
        if let Some((lfo, mode)) = output.from_history {
            self.set_lfo(clip_id, lfo, mode);
        }
        if let Some(name) = output.renamed {
            self.commit_editor_name(EditorWindow::Automation(clip_id), &name);
        }
        if let Some(mode) = output.mode {
            self.set_automation_clip_mode(clip_id, mode);
        }
    }

    /// A generated clip's placements start their cycles at their own start,
    /// so none carries a trim; a file (or a recording that cut one) may have
    /// left one.
    pub(crate) fn pin_generated_instance_trims(&mut self) {
        let generated: Vec<u64> = self
            .automation_library
            .iter()
            .filter(|c| c.is_generated())
            .map(|c| c.id)
            .collect();
        let pin = |inst: &mut AutomationClipInstance| {
            if generated.contains(&inst.clip_id) {
                inst.placement.trim_start = 0.0;
            }
        };
        for track in &mut self.tracks {
            track.automation_instances.iter_mut().for_each(pin);
        }
        for clip in &mut self.midi_library {
            for lane in &mut clip.automation_lanes {
                lane.instances.iter_mut().for_each(pin);
            }
        }
    }

    /// Lifts every placement of generated clip `clip_id` that is shorter than
    /// its fades need (`LfoGenerator::minimal_length_beats`) to that minimum;
    /// the others, and neighbours the growth now overlaps, stay: an overlap
    /// is allowed and blended. A placement following the clip needs nothing
    /// (the clip's natural length is never below the minimum).
    pub(crate) fn grow_instances_to_minimum(&mut self, clip_id: u64) {
        use crate::clip_placement::PlacementLength;
        let bar_beats = self.bar_beats();
        let Some((lfo, natural)) = self
            .automation_library
            .iter()
            .find(|c| c.id == clip_id)
            .and_then(|c| Some((c.generator()?, c.length_beats)))
        else {
            return;
        };
        let minimum = lfo.minimal_length_beats(bar_beats);
        let grow = |inst: &mut AutomationClipInstance| {
            if inst.clip_id == clip_id && inst.placement.effective_length(natural) < minimum {
                inst.placement.length = PlacementLength::Pinned(minimum);
            }
        };
        for track in &mut self.tracks {
            track.automation_instances.iter_mut().for_each(grow);
        }
        for clip in &mut self.midi_library {
            for lane in &mut clip.automation_lanes {
                lane.instances.iter_mut().for_each(grow);
            }
        }
    }

    /// Double-clicking empty automation-lane space: a one-bar clip, placed
    /// there and opened, as one undo step. Closing that first editor without
    /// touching the curve or the name takes it away again
    /// (`close_automation_editor`).
    pub(crate) fn add_automation_clip_at(&mut self, track_idx: usize, start_beat: f32) {
        // Before this step's checkpoint: closing an untouched new clip rewrites the history.
        self.close_editor();
        self.push_app_undo();
        let length_beats = self.bar_beats();
        let clip_id = self.create_automation_clip(length_beats);
        // A flat line at the track's first target's current value, so
        // placing the clip changes nothing until the curve is edited.
        let percent = self.first_target_percent(track_idx);
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            if let Some(percent) = percent {
                for p in &mut clip.points {
                    p.value = percent;
                }
            }
            clip.discard_if_closed_untouched = Some(automation::UntouchedClip::of(clip));
        }
        self.create_automation_instance(track_idx, clip_id, start_beat);
    }

    /// The current value of `track_idx`'s first automation target, as the
    /// 0..100 % knob position an automation curve speaks in; `None`
    /// without a target.
    fn first_target_percent(&self, track_idx: usize) -> Option<f32> {
        let target = self.tracks.get(track_idx)?.live_targets().next()?;
        let params = crate::parameters::list_parameters(
            &self.tracks,
            self.audio.as_ref().map(|a| a.master_effects.as_ref()),
        );
        let p = params.iter().find(|p| p.id == target)?;
        let span = (p.max - p.min).abs();
        if span <= f32::EPSILON {
            return None;
        }
        Some(p.position_percent().clamp(0.0, 100.0))
    }

    /// `add_automation_clip_at` for a clip-bound lane: creates a library
    /// clip and places it clip-relative on `midi_id`'s `target`
    /// lane (created on first use). Called with one bar from a click, or the
    /// whole clip's length from `ensure_default_midi_clip_automation`.
    pub(crate) fn add_midi_clip_automation_at(
        &mut self,
        midi_id: u64,
        target: midi_clip::MidiAutomationTarget,
        start_beat: f32,
        length_beats: f32,
    ) {
        self.push_app_undo();
        self.add_midi_clip_automation_unrecorded(midi_id, target, start_beat, length_beats);
    }

    /// `add_midi_clip_automation_at` without an undo step.
    fn add_midi_clip_automation_unrecorded(
        &mut self,
        midi_id: u64,
        target: midi_clip::MidiAutomationTarget,
        start_beat: f32,
        length_beats: f32,
    ) {
        // No editor opens: it would close the piano roll this lane lives in.
        let clip_id = self.push_library_automation_clip(Vec::new(), length_beats);
        let instance_id = new_id();
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            let lane = clip.lane_mut_or_insert(target);
            lane.instances.push(AutomationClipInstance {
                id: instance_id,
                clip_id,
                placement: crate::clip_placement::Placement::at(start_beat),
            });
        }
    }

    /// Defaults a clip-bound lane the first time its target is selected: one
    /// instance from `0.0` spanning the clip (rounded up to bars), so the
    /// lane is ready to edit. No-op if the target already has one.
    pub(crate) fn ensure_default_midi_clip_automation(
        &mut self,
        midi_id: u64,
        target: midi_clip::MidiAutomationTarget,
    ) {
        let beats_per_bar = self.bar_beats();
        let Some(clip) = self.midi_library.iter().find(|c| c.id == midi_id) else {
            return;
        };
        if clip
            .automation_lanes
            .iter()
            .any(|l| l.target == target && !l.instances.is_empty())
        {
            return;
        }
        let length_beats = clip.length_beats(beats_per_bar);
        // Selecting a target is not an edit; the first point drawn is one.
        self.add_midi_clip_automation_unrecorded(midi_id, target, 0.0, length_beats);
    }

    /// Applies one point-level edit the lane gestures returned, on the Tracks pane or in a
    /// piano roll's clip-bound lane alike (every variant names a library clip).
    pub(crate) fn apply_automation_point_edit(&mut self, edit: AutomationPointEdit) {
        match edit {
            AutomationPointEdit::Insert {
                clip_id,
                time_beats,
                value,
            } => self.insert_automation_point(clip_id, time_beats, value),
            AutomationPointEdit::Move {
                clip_id,
                point_id,
                time_beats,
                value,
                first_frame,
            } => self.move_automation_point(clip_id, point_id, time_beats, value, first_frame),
            AutomationPointEdit::MoveValueOnly {
                clip_id,
                point_id,
                value,
                first_frame,
            } => self.move_automation_point_value_only(clip_id, point_id, value, first_frame),
            AutomationPointEdit::SetValue {
                clip_id,
                point_id,
                value,
            } => self.set_automation_point_value(clip_id, point_id, value),
            AutomationPointEdit::Delete { clip_id, point_id } => {
                self.delete_automation_point(clip_id, point_id)
            }
            AutomationPointEdit::Bend {
                clip_id,
                left_point_id,
                delta_y_px,
                height_px,
                first_frame,
            } => self.bend_automation_segment(
                clip_id,
                left_point_id,
                delta_y_px,
                height_px,
                first_frame,
            ),
        }
    }

    /// Applies what the shared lane gestures returned for a lane that is not a Tracks row: a
    /// piano roll's clip-bound automation lane (after the window loop, which borrows the MIDI
    /// library) or the tempo row.
    pub(crate) fn apply_lane_actions(&mut self, actions: Vec<LaneAction>) {
        for action in actions {
            match action {
                // A click on empty lane starts a clip there.
                LaneAction::Click {
                    owner:
                        LaneOwner::MidiLane {
                            midi_clip_id,
                            target,
                        },
                    click,
                    instance_id: None,
                    beat,
                } if click.is_single() => {
                    self.add_midi_clip_automation_at(midi_clip_id, target, beat, self.bar_beats());
                }
                LaneAction::OpenEditor { clip_id } => {
                    self.open_editor(EditorWindow::Automation(clip_id))
                }
                LaneAction::Point(edit) => self.apply_automation_point_edit(edit),
                LaneAction::Erase(EraserHit::Point { clip_id, point_id }) => {
                    self.erase_automation_point(clip_id, point_id)
                }
                LaneAction::Erase(EraserHit::Instance {
                    owner,
                    kind,
                    instance_id,
                }) => self.erase_instance(&owner, kind, instance_id),
                LaneAction::Body {
                    owner,
                    instance_id,
                    start_beat,
                    first_frame,
                    copy,
                    ..
                } => self.drag_lane_instance(&owner, instance_id, start_beat, first_frame, copy),
                LaneAction::Trim {
                    owner,
                    state,
                    delta_beats,
                    grid,
                    snap,
                    first_frame,
                } => {
                    if first_frame {
                        self.push_app_undo();
                    } else if let Some(list) = self.instances_mut(&owner) {
                        crate::clip_placement::apply_resize(list, &state, delta_beats, grid, snap);
                    }
                }
                _ => {}
            }
        }
    }

    /// One frame of a body drag inside its lane. The first frame opens the one undo step;
    /// with the copy modifier it leaves a copy at the old place and the original moves on.
    fn drag_lane_instance(
        &mut self,
        owner: &LaneOwner,
        instance_id: u64,
        start_beat: f32,
        first_frame: bool,
        copy: bool,
    ) {
        if first_frame {
            let dup = copy
                .then(|| {
                    self.automation_instances_of(owner)?
                        .iter()
                        .find(|c| c.id == instance_id)
                        .cloned()
                })
                .flatten();
            match dup {
                Some(dup) => {
                    let new_id = new_id();
                    self.finish_duplicate_automation_instance(owner, new_id, dup);
                }
                None => self.push_app_undo(),
            }
        }
        if let Some(inst) = self
            .instances_mut(owner)
            .and_then(|l| l.iter_mut().find(|c| c.id == instance_id))
        {
            inst.start_beat = start_beat;
        }
    }

    /// The Clips browser's "Delete": removes the library clip and every
    /// placement of it, on Automation tracks and in MIDI clips' own lanes,
    /// as one undo step (like `delete_midi_clip`, no confirmation).
    pub(crate) fn delete_automation_clip(&mut self, clip_id: u64) {
        self.push_app_undo();
        self.remove_automation_clip_everywhere(clip_id);
    }

    /// Removes the library clip, every placement of it and every reference
    /// to it; no undo entry.
    fn remove_automation_clip_everywhere(&mut self, clip_id: u64) {
        // A name still typed in its editor goes with the clip, uncommitted.
        self.renames
            .typed_names
            .take(EditorWindow::Automation(clip_id));
        self.automation_library.retain(|c| c.id != clip_id);
        let owners: Vec<LaneOwner> = self
            .all_automation_instances()
            .filter(|(_, inst)| inst.clip_id == clip_id)
            .map(|(owner, _)| owner)
            .collect();
        for owner in owners {
            if let Some(list) = self.instances_mut(&owner) {
                list.retain(|inst| inst.clip_id != clip_id);
            }
        }
        if self.loaded_clip.as_ref().map(|l| l.clip) == Some(ClipRef::Automation(clip_id)) {
            self.loaded_clip = None;
        }
        self.renames.automation_rename.finish_if(&clip_id);
        if self.browser_selection.automation_clip == Some(clip_id) {
            self.browser_selection.automation_clip = None;
        }
    }

    /// Closes a library automation clip's editor. A clip made by
    /// double-clicking a lane whose first editor closes with the curve and
    /// name untouched, still placed just that once, is discarded with its
    /// placement and the undo step that made it (`forget_discarded_clip`),
    /// like an empty new MIDI clip; any later close keeps it.
    pub(crate) fn close_automation_editor(&mut self, clip_id: u64) {
        self.commit_typed_name(EditorWindow::Automation(clip_id));
        let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) else {
            return;
        };
        clip.show_editor = false;
        let untouched = clip
            .discard_if_closed_untouched
            .take()
            .is_some_and(|made| made.matches(clip));
        if !untouched || self.automation_placement_count(clip_id) > 1 {
            return;
        }
        self.remove_automation_clip_everywhere(clip_id);
        self.forget_discarded_clip(crate::ClipRef::Automation(clip_id));
    }

    /// How many times `clip_id` is placed, on Automation tracks and in MIDI
    /// clips' own lanes.
    fn automation_placement_count(&self, clip_id: u64) -> usize {
        self.all_automation_instances()
            .filter(|(_, inst)| inst.clip_id == clip_id)
            .count()
    }

    /// States, on every control, which kinds of lane cover it (`HeardSlot::set_lanes`):
    /// what the host-side rules for a plugin's own edits and state loads need to know
    /// before any block has stamped a heard value. Also states the colour each automated
    /// control's knob glows in (`HeardSlot::set_glow`): its first Automation track's.
    pub(crate) fn mark_lane_coverage(&self, lanes: &[automation::PlacedAutomationTrack]) {
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        crate::parameters::for_each_control(&self.tracks, master, |c| {
            c.heard.set_lanes(0);
            c.heard.set_glow(None);
        });
        for track in self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Automation)
        {
            let color = track
                .display_color()
                .unwrap_or(crate::theme::palette().selection_stroke);
            for target in track.live_targets() {
                if let Some(control) = crate::parameters::control_of(&self.tracks, master, target) {
                    if control.heard.glow().is_none() {
                        control
                            .heard
                            .set_glow(Some([color.r(), color.g(), color.b()]));
                    }
                }
            }
        }
        for lane in lanes {
            let Some(target) = lane.target else { continue };
            if let Some(control) = crate::parameters::control_of(&self.tracks, master, target) {
                let bit = match lane.mode {
                    automation::ClipMode::Absolute => crate::atomic_value::LANE_ABSOLUTE,
                    automation::ClipMode::Add | automation::ClipMode::Multiply => {
                        crate::atomic_value::LANE_ADJUST
                    }
                };
                control.heard.set_lanes(control.heard.lanes() | bit);
            }
        }
    }

    /// Flattens every automation track's placements into
    /// `PlacedAutomationTrack`s at absolute time, rebuilt every frame.
    pub(crate) fn resolve_automation_tracks(&self) -> Vec<automation::PlacedAutomationTrack> {
        self.resolve_automation_tracks_on(&self.played_map())
    }

    /// [`Self::resolve_automation_tracks`] on `map`: a generated clip renders at the tempo
    /// where its placement starts.
    pub(crate) fn resolve_automation_tracks_on(
        &self,
        map: &crate::tempo_map::TempoMap,
    ) -> Vec<automation::PlacedAutomationTrack> {
        self.tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Automation)
            .flat_map(|track| {
                // One bucket per mode: the clips of a mode crossfade (Absolute) or
                // combine (Add, Multiply) among themselves only.
                let modes = [
                    automation::ClipMode::Absolute,
                    automation::ClipMode::Add,
                    automation::ClipMode::Multiply,
                ];
                let mut by_mode: [Vec<automation::PlacedAutomationClip>; 3] = Default::default();
                for inst in &track.automation_instances {
                    let Some(lib) = self
                        .automation_library
                        .iter()
                        .find(|c| c.id == inst.clip_id)
                    else {
                        continue;
                    };
                    // The placement's window: the clip's own points,
                    // shared, shifted by the trim (a trimmed-away start
                    // lands before `start_beats`, which the curve
                    // evaluation handles), ending at the effective length.
                    let length = inst.placement.effective_length(lib.length_beats);
                    let slot = modes.iter().position(|m| *m == lib.mode).unwrap_or(0);
                    by_mode[slot].push(automation::PlacedAutomationClip::placed(
                        inst.start_beat,
                        inst.trim_start,
                        length,
                        lib.points_at(length, map.bpm_at(f64::from(inst.start_beat)) as f32),
                    ));
                }
                // One placed track per target and mode: the audio thread's own
                // shape is one target per entry, so a multi-target lane
                // fans out here, sharing the overlap ramps worked out once.
                // A target's modes sit side by side, in the lane's order.
                let lanes: Vec<automation::PlacedAutomationTrack> = modes
                    .into_iter()
                    .zip(by_mode)
                    .filter(|(_, clips)| !clips.is_empty())
                    .map(|(mode, clips)| {
                        automation::PlacedAutomationTrack::new(None, clips).with_mode(mode)
                    })
                    .collect();
                track
                    .live_targets()
                    .flat_map(|target| lanes.iter().map(move |lane| lane.with_target(Some(target))))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// `resolve_automation_tracks` for clip-bound automation: every MIDI
    /// instance's lanes flattened to absolute time and grouped by
    /// `(track_id, target)`, several instances folding into one entry.
    pub(crate) fn resolve_midi_automation(&self) -> Vec<automation::PlacedMidiAutomation> {
        // Several instances fold into one entry per (recipient, target); the
        // overlap ramps are worked out once the entry is complete.
        let map = self.played_map();
        let mut grouped: Vec<(
            u64,
            midi_clip::MidiAutomationTarget,
            Vec<automation::PlacedAutomationClip>,
        )> = Vec::new();
        for track in &self.tracks {
            // A clip's lanes go where its notes go: the track's MIDI
            // destination (every instrument below a Group).
            let recipients = crate::track_hierarchy::midi_destination(&self.tracks, track.id);
            if recipients.is_empty() {
                continue;
            }
            for instance in &track.midi_instances {
                let Some(clip) = self.midi_library.iter().find(|c| c.id == instance.midi_id) else {
                    continue;
                };
                for lane in &clip.automation_lanes {
                    let placed_clips: Vec<automation::PlacedAutomationClip> = lane
                        .instances
                        .iter()
                        .filter_map(|inst| {
                            let lib = self
                                .automation_library
                                .iter()
                                .find(|c| c.id == inst.clip_id)?;
                            let start_beats = instance.start_beat + inst.start_beat;
                            let length = inst.placement.effective_length(lib.length_beats);
                            Some(automation::PlacedAutomationClip::placed(
                                start_beats,
                                inst.trim_start,
                                length,
                                lib.points_at(length, map.bpm_at(f64::from(start_beats)) as f32),
                            ))
                        })
                        .collect();
                    if placed_clips.is_empty() {
                        continue;
                    }
                    for &recipient in &recipients {
                        match grouped
                            .iter_mut()
                            .find(|(id, target, _)| *id == recipient && *target == lane.target)
                        {
                            Some((_, _, clips)) => clips.extend(placed_clips.clone()),
                            None => grouped.push((recipient, lane.target, placed_clips.clone())),
                        }
                    }
                }
            }
        }
        grouped
            .into_iter()
            .map(
                |(track_id, target, clips)| automation::PlacedMidiAutomation {
                    track_id,
                    target,
                    track: automation::PlacedAutomationTrack::new(None, clips),
                },
            )
            .collect()
    }

    /// Same idea as `dragged_sample_name`, for a placed
    /// `AutomationClipInstance`.
    pub(crate) fn dragged_automation_name(&self, payload: &DragPayload) -> String {
        let clip_id = match payload {
            DragPayload::Instance {
                kind: crate::ClipKind::Automation,
                source,
                instance_id,
                ..
            } => self
                .automation_instances_of(source)
                .and_then(|list| list.iter().find(|inst| inst.id == *instance_id))
                .map(|inst| inst.clip_id),
            DragPayload::AutomationFromLibrary(id) => Some(*id),
            DragPayload::NewLfoMacher => return "LFO-macher".to_string(),
            _ => None,
        };
        clip_id
            .and_then(|id| self.automation_library.iter().find(|c| c.id == id))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "automation clip".to_string())
    }

    /// The modes `clip_id`'s dropdown offers: what fits every owner it is placed on.
    pub(crate) fn automation_clip_mode_offers(&self, clip_id: u64) -> automation::ModeOffers {
        let Some(clip) = self.automation_library.iter().find(|c| c.id == clip_id) else {
            return automation::mode_offers(ClipDomain::Knob, false, &[]);
        };
        let mut owners: Vec<crate::lane_owner::LaneOwner> = Vec::new();
        for (owner, inst) in self.all_automation_instances() {
            if inst.clip_id == clip_id && !owners.contains(&owner) {
                owners.push(owner);
            }
        }
        automation::mode_offers(clip.domain, clip.is_generated(), &owners)
    }

    /// Switches `clip_id` to `mode`: the stored points stay, only their reading changes. A
    /// curve still as made moves to the neutral line when the mode adds or multiplies. One
    /// app undo step and one step of the clip's own editor history. Refused (false) for a
    /// mode the clip's placement does not offer.
    pub(crate) fn set_automation_clip_mode(&mut self, clip_id: u64, mode: ClipMode) -> bool {
        let offers = self.automation_clip_mode_offers(clip_id);
        let current = self
            .automation_library
            .iter()
            .find(|c| c.id == clip_id)
            .map(|c| c.mode);
        if current.is_none_or(|m| m == mode) || offers.locked.is_some() {
            return false;
        }
        if !offers.modes.contains(&mode) {
            return false;
        }
        self.push_app_undo();
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            let untouched = clip.is_untouched();
            let generator_untouched = clip.generator_is_untouched();
            clip.push_history();
            clip.mode = mode;
            if untouched && mode != ClipMode::Absolute {
                for point in &mut clip.points {
                    point.value = crate::automation::modes::NEUTRAL_PERCENT;
                }
            }
            // An LFO's Centre is the neutral line of Add and Multiply; a generator still as
            // made starts there.
            if generator_untouched && mode != ClipMode::Absolute {
                let bar_beats = self.bar_beats();
                if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
                    if let Some(mut lfo) = clip.generator().cloned() {
                        lfo.centre = crate::automation::modes::NEUTRAL_PERCENT;
                        clip.set_generator(lfo, bar_beats);
                    }
                }
            }
        }
        true
    }

    /// Same shape as `set_sample_clip_name`, for the automation library.
    pub(crate) fn set_automation_clip_name(
        &mut self,
        clip_id: u64,
        desired: &str,
    ) -> Result<(), ()> {
        let desired = desired.trim();
        let desired = if desired.is_empty() {
            match self.automation_library.iter().find(|c| c.id == clip_id) {
                Some(clip) => clip.name.clone(),
                None => return Err(()),
            }
        } else {
            desired.to_string()
        };
        if !crate::is_reasonable_name(&desired) {
            return Err(());
        }
        let unique = make_unique_name(&desired, |n| {
            self.automation_library
                .iter()
                .any(|c| c.id != clip_id && c.name == n)
        })
        .ok_or(())?;
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            clip.name = unique;
        }
        Ok(())
    }

    /// Renames a library automation clip as one undo-able action — see
    /// `rename_midi_clip`'s own doc comment for the shape this mirrors.
    pub(crate) fn rename_automation_clip(&mut self, clip_id: u64, desired: &str) -> Result<(), ()> {
        self.push_app_undo();
        let result = self.set_automation_clip_name(clip_id, desired);
        if result.is_err() {
            self.cancel_pending_undo();
        }
        result
    }

    /// Same shape as `move_sample_instance`, for a placed
    /// `AutomationClipInstance`.
    /// `move_placed_clip` for an automation instance.
    pub(crate) fn move_automation_instance(
        &mut self,
        source: &LaneOwner,
        instance_id: u64,
        target: &LaneOwner,
        new_start_beat: f32,
        snap: bool,
    ) {
        self.move_placed_clip(
            Self::instances_mut,
            crate::ClipKind::Automation,
            source,
            instance_id,
            target,
            new_start_beat,
            snap,
        );
    }

    /// Finishes a Ctrl+drag duplicate of an automation instance.
    pub(crate) fn finish_duplicate_automation_instance(
        &mut self,
        owner: &LaneOwner,
        new_id: u64,
        dup: AutomationClipInstance,
    ) {
        self.finish_duplicate_placed_clip(Self::instances_mut, owner, new_id, dup);
    }

    /// Removes one placement; the library clip is untouched.
    pub(crate) fn remove_automation_instance(&mut self, owner: &LaneOwner, instance_id: u64) {
        self.remove_placed_clip(Self::instances_mut, owner, instance_id);
    }

    /// Adds a point to `clip_id`'s curve from a Tracks-pane lane
    /// double-click (`ui/tracks.rs`'s `AutomationPointEdit::Insert`) --
    /// the app-level undo stack push this needs `&mut self` for, plus one
    /// entry on the clip's own editor history so an open editor undoes the
    /// lane edit in order too (`plans/20260919.
    /// WaveformLodAndInlineAutomation.md` Part B), then straight through
    /// to the same `insert_point` the editor's own double-click uses.
    pub(crate) fn insert_automation_point(&mut self, clip_id: u64, time_beats: f32, value: f32) {
        if self.automation_clip_is_generated(clip_id) {
            return;
        }
        self.push_app_undo();
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            clip.push_history();
            automation_ui::insert_point(clip, time_beats, value);
        }
    }

    /// Moves point `point_id` on `clip_id`'s curve from a lane drag.
    /// `first_frame` (the drag's first frame, `lane_response.drag_
    /// started()`) is the only frame that pushes undo/history, mirroring
    /// the editor's own "push once at drag start" convention -- every
    /// later frame of the same drag calls straight through to `move_
    /// point` with no snapshot.
    pub(crate) fn move_automation_point(
        &mut self,
        clip_id: u64,
        point_id: u64,
        time_beats: f32,
        value: f32,
        first_frame: bool,
    ) {
        if self.automation_clip_is_generated(clip_id) {
            return;
        }
        if first_frame {
            self.push_app_undo();
        }
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            if first_frame {
                clip.push_history();
            }
            automation_ui::move_point(clip, point_id, time_beats, value);
        }
    }

    /// Sets `point_id`'s value to a typed one, as one undo step.
    pub(crate) fn set_automation_point_value(&mut self, clip_id: u64, point_id: u64, value: f32) {
        if self.automation_clip_is_generated(clip_id) {
            return;
        }
        self.push_app_undo();
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            clip.push_history();
            automation_ui::move_point_value_only(&mut clip.points, point_id, value);
        }
    }

    /// Moves `point_id`'s value only from a lane drag on the clip's own
    /// first or last point (`ui/tracks.rs`'s `AutomationPointEdit::
    /// MoveValueOnly`), straight through to `automation_ui::move_point_
    /// value_only` rather than `move_point` -- see that function's own
    /// doc comment for why the two end points are kept off `move_point`'s
    /// time-drag entirely. Same undo/history shape as `move_automation_
    /// point`.
    pub(crate) fn move_automation_point_value_only(
        &mut self,
        clip_id: u64,
        point_id: u64,
        value: f32,
        first_frame: bool,
    ) {
        if self.automation_clip_is_generated(clip_id) {
            return;
        }
        if first_frame {
            self.push_app_undo();
        }
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            if first_frame {
                clip.push_history();
            }
            automation_ui::move_point_value_only(&mut clip.points, point_id, value);
        }
    }

    /// Bends segment `left_point_id`'s tension on `clip_id`'s curve from a
    /// lane drag on the curve itself (`ui/tracks.rs`'s `AutomationPointEdit
    /// ::Bend`), straight through to the editor's own `bend_segment` so the
    /// mouse-follows-slope direction rule (`ui/automation_ui.rs`) holds
    /// here too. `first_frame` mirrors `move_automation_point` exactly:
    /// only the drag's first frame pushes undo/history.
    pub(crate) fn bend_automation_segment(
        &mut self,
        clip_id: u64,
        left_point_id: u64,
        delta_y_px: f32,
        height_px: f32,
        first_frame: bool,
    ) {
        if self.automation_clip_is_generated(clip_id) {
            return;
        }
        if first_frame {
            self.push_app_undo();
        }
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            if first_frame {
                clip.push_history();
            }
            automation_ui::bend_segment(&mut clip.points, left_point_id, delta_y_px, height_px);
        }
    }

    /// Deletes point `point_id` from `clip_id`'s curve from a lane
    /// right-click, straight through to the shared `delete_point`
    /// mutation (which itself refuses the first and last point). Pushes
    /// undo first, like every app-undo-guarded action here, and pops it
    /// back off if `delete_point` turned out to be a no-op (mirrors
    /// `rename_automation_clip`'s own push-then-pop-on-failure shape).
    pub(crate) fn delete_automation_point(&mut self, clip_id: u64, point_id: u64) {
        if self.automation_clip_is_generated(clip_id) {
            return;
        }
        self.push_app_undo();
        let deleted = match self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            Some(clip) => {
                let before = clip.points.clone();
                let deleted = automation_ui::delete_point(&mut clip.points, point_id);
                if deleted {
                    clip.history.push((before, clip.mode));
                }
                deleted
            }
            None => false,
        };
        if !deleted {
            self.cancel_pending_undo();
        }
    }

    /// `target` by identity and with the name it is shown by while it waits, or `None` when it
    /// has no identity (its track or slot is gone).
    pub(crate) fn saved_target(
        &self,
        target: crate::parameters::ParameterId,
    ) -> Option<crate::project::SavedTarget> {
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        let name = crate::parameters::list_parameters(&self.tracks, master)
            .into_iter()
            .find(|p| p.id == target)?
            .display_name;
        Some(crate::project::SavedTarget {
            target: self.target_to_data(target)?,
            name,
        })
    }

    /// Adds `target` to lane `lane`'s targets unless it is there already or the track may not
    /// have it (a Linked Automation Track automates only its parent's parameters,
    /// `track_hierarchy::target_allowed`). Every target add goes through this; it names the
    /// target, so the lane keeps it when its plugin goes. Returns whether it was added.
    pub(crate) fn add_automation_target(
        &mut self,
        lane: usize,
        target: crate::parameters::ParameterId,
    ) -> bool {
        let track = &self.tracks[lane];
        if track.drives(target) || !crate::track_hierarchy::target_allowed(track.linked_to, target)
        {
            return false;
        }
        let Some(saved) = self.saved_target(target) else {
            return false;
        };
        self.tracks[lane]
            .automation_targets
            .push(crate::AutomationTarget {
                saved,
                id: Some(target),
            });
        true
    }

    /// Re-finds every lane target and controller link by its identity: the one place indices
    /// are matched again, run when a plugin or an instrument came, went or changed (never per
    /// frame, the placed shape reads the result). One that does not resolve (or is no longer
    /// allowed on its lane) stays, drives nothing and shows as lost; a link then goes inactive.
    /// Says on the status line how many stopped resolving.
    pub(crate) fn resolve_targets(&mut self) {
        let mut lost = 0;
        for lane in 0..self.tracks.len() {
            let linked_to = self.tracks[lane].linked_to;
            let ids: Vec<_> = self.tracks[lane]
                .automation_targets
                .iter()
                .map(|t| {
                    self.resolve_target(&t.saved.target)
                        .filter(|&id| crate::track_hierarchy::target_allowed(linked_to, id))
                })
                .collect();
            for (target, id) in self.tracks[lane].automation_targets.iter_mut().zip(ids) {
                lost += usize::from(target.id.is_some() && id.is_none());
                target.id = id;
            }
        }
        for k in 0..self.links.len() {
            let id = self.resolve_target(&self.links[k].saved.target);
            let link = &mut self.links[k];
            lost += usize::from(link.active && id.is_none());
            link.active = id.is_some();
            link.target = id.unwrap_or(link.target);
        }
        if lost > 0 {
            self.status.warn(format!(
                "{lost} automation targets or controller links lost their plugin and wait for it."
            ));
        }
        // The pending pair and the recent touches go with a parameter that is gone.
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        let exists = |id: Option<crate::parameters::ParameterId>| {
            id.is_none_or(|id| crate::parameters::control_of(&self.tracks, master, id).is_some())
        };
        if !exists(self.last_touched_parameter.as_ref().and_then(|t| t.id)) {
            self.last_touched_parameter = None;
        }
        let tracks = &self.tracks;
        self.recent_touches.retain(|t| {
            t.id.is_none_or(|id| crate::parameters::control_of(tracks, master, id).is_some())
        });
        self.links_dirty = true;
    }

    /// A deliberate removal (an effect removed or moved away, a track deleted, a wet Bake): the
    /// lane targets and controller links whose saved owner `goes`, waiting or not, are dropped,
    /// so none is left waiting for what the user took away. Undo brings them back from its
    /// snapshot. Returns how many went.
    pub(crate) fn drop_targets_aimed_at(
        &mut self,
        goes: impl Fn(crate::parameters::ParameterOwner) -> bool,
    ) -> usize {
        let mut dropped = 0;
        for track in &mut self.tracks {
            let before = track.automation_targets.len();
            track
                .automation_targets
                .retain(|t| !goes(t.saved.target.owner()));
            dropped += before - track.automation_targets.len();
        }
        let before = self.links.len();
        self.links.retain(|l| !goes(l.saved.target.owner()));
        dropped += before - self.links.len();
        self.links_dirty = true;
        dropped
    }

    /// A plugin cleared these parameters' automation (`clap_host_params.clear`): their targets
    /// and active links go outright (a link waiting for another plugin stays), the plugin itself
    /// stays.
    pub(crate) fn drop_cleared_targets(
        &mut self,
        cleared: &[(crate::parameters::ParameterOwner, usize)],
    ) {
        let gone = |id: crate::parameters::ParameterId| {
            let crate::parameters::ParameterId::PluginParam(o, i) = id;
            cleared.contains(&(o, i))
        };
        for track in &mut self.tracks {
            track.automation_targets.retain(|t| !t.id.is_some_and(gone));
        }
        self.links.retain(|l| !(l.active && gone(l.target)));
        self.links_dirty = true;
        self.resolve_targets();
    }

    /// After track `idx`'s instrument was replaced ("Change Instrument"),
    /// maybe with its kind: automation targets on the old instrument wait
    /// (`resolve_targets`), and when the new kind holds no automation
    /// tracks (a Recording track), its Linked Automation Tracks become
    /// free ones where they are, in its own parent (a Group) or at the top
    /// level, keeping their other targets. Part of the caller's undo step.
    pub(crate) fn instrument_changed(&mut self, idx: usize) {
        let Some(track) = self.tracks.get(idx) else {
            return;
        };
        let (id, kind, outer) = (track.id, track.kind, track.parent_id);
        let name = track.name.clone();
        self.resolve_targets();
        if kind.accepts_child(TrackKind::Automation) {
            return;
        }
        let mut freed = 0;
        for child in self.tracks.iter_mut().filter(|t| t.parent_id == Some(id)) {
            child.parent_id = outer;
            child.linked_to = None;
            freed += 1;
        }
        if freed > 0 {
            self.status.warn(format!(
                "'{name}' can't hold automation tracks: {} now free.",
                if freed == 1 {
                    "its linked automation track is".to_string()
                } else {
                    format!("its {freed} linked automation tracks are")
                }
            ));
        }
        self.debug_check_hierarchy();
    }
}

#[cfg(test)]
mod delete_automation_clip_tests {
    use super::*;

    #[test]
    fn deleting_a_clip_removes_every_placement_in_one_undo_step() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let a = app.add_automation_track();
        let b = app.add_automation_track();
        let gone = app.create_automation_clip(4.0);
        let kept = app.create_automation_clip(4.0);
        app.create_automation_instance(a, gone, 0.0);
        app.create_automation_instance(b, gone, 8.0);
        app.create_automation_instance(b, kept, 16.0);
        let midi_id = app.create_midi_clip(None);
        let target = crate::midi_clip::MidiAutomationTarget::ModWheel;
        app.add_midi_clip_automation_at(midi_id, target, 0.0, 4.0);
        let lane_clip = app.midi_library[0].automation_lanes[0].instances[0].clip_id;
        app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Automation(
            lane_clip,
        )));

        let count = |app: &SlimphonicApp, id: u64| {
            app.all_automation_instances()
                .filter(|(_, i)| i.clip_id == id)
                .count()
        };
        let library_len = app.automation_library.len();

        app.delete_automation_clip(gone);
        assert!(!app.automation_library.iter().any(|c| c.id == gone));
        assert_eq!(count(&app, gone), 0, "every track placement goes");
        assert_eq!(count(&app, kept), 1, "another clip's placement stays");

        app.delete_automation_clip(lane_clip);
        assert_eq!(
            count(&app, lane_clip),
            0,
            "a MIDI clip's lane placement goes"
        );
        assert!(app.loaded_clip.is_none(), "the cursor no longer stamps it");

        app.undo();
        app.undo();
        assert_eq!(app.automation_library.len(), library_len);
        assert_eq!(count(&app, gone), 2, "one undo per delete restores it");
        assert_eq!(count(&app, lane_clip), 1);
    }
}

/// Q5: a clip made by double-clicking an Automation track's lane goes
/// away again if its editor is closed untouched.
#[cfg(test)]
mod untouched_new_clip_tests {
    use super::*;

    /// An app with one Automation track and a clip just double-clicked
    /// onto its lane: `(app, track_idx, clip_id, undo depth before)`.
    fn with_new_clip() -> (SlimphonicApp, usize, u64, usize) {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_automation_track();
        let undo_depth = app.undo.undo_stack.len();
        app.add_automation_clip_at(idx, 4.0);
        let clip_id = app.tracks[idx].automation_instances[0].clip_id;
        assert!(
            app.automation_library
                .iter()
                .any(|c| c.id == clip_id && c.show_editor),
            "the new clip's editor opens"
        );
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
        (app, idx, clip_id, undo_depth)
    }

    fn clip(app: &mut SlimphonicApp, clip_id: u64) -> &mut automation::AutomationLibraryClip {
        app.automation_library
            .iter_mut()
            .find(|c| c.id == clip_id)
            .expect("the clip is still there")
    }

    #[test]
    fn closing_it_untouched_removes_the_clip_and_its_undo_step_but_keeps_the_track() {
        let (mut app, idx, clip_id, undo_depth) = with_new_clip();
        app.close_automation_editor(clip_id);
        assert!(app.automation_library.iter().all(|c| c.id != clip_id));
        assert!(app.tracks[idx].automation_instances.is_empty());
        assert_eq!(
            app.tracks[idx].kind,
            TrackKind::Automation,
            "the track stays"
        );
        assert_eq!(app.undo.undo_stack.len(), undo_depth, "no undo step left");
    }

    #[test]
    fn a_changed_curve_keeps_it() {
        let (mut app, idx, clip_id, _) = with_new_clip();
        clip(&mut app, clip_id).points[1].value = 75.0;
        app.close_automation_editor(clip_id);
        assert!(app.automation_library.iter().any(|c| c.id == clip_id));
        assert_eq!(app.tracks[idx].automation_instances.len(), 1);
    }

    #[test]
    fn a_new_name_keeps_it() {
        let (mut app, idx, clip_id, _) = with_new_clip();
        clip(&mut app, clip_id).name = "Filter sweep".into();
        app.close_automation_editor(clip_id);
        assert!(app.automation_library.iter().any(|c| c.id == clip_id));
        assert_eq!(app.tracks[idx].automation_instances.len(), 1);
    }

    /// A lane edit while the editor is open changes the curve too, and its
    /// own undo step stays.
    #[test]
    fn a_point_added_on_the_lane_keeps_it() {
        let (mut app, _, clip_id, undo_depth) = with_new_clip();
        app.insert_automation_point(clip_id, 2.0, 80.0);
        app.close_automation_editor(clip_id);
        assert!(app.automation_library.iter().any(|c| c.id == clip_id));
        assert!(app.undo.undo_stack.len() > undo_depth);
    }

    /// Only the first editor counts: a kept clip reopened and closed
    /// untouched stays.
    #[test]
    fn a_later_close_never_discards_it() {
        let (mut app, _, clip_id, _) = with_new_clip();
        clip(&mut app, clip_id).name = "Kept".into();
        app.close_automation_editor(clip_id);
        clip(&mut app, clip_id).name = "Automation 1".into();
        clip(&mut app, clip_id).open_editor();
        app.close_automation_editor(clip_id);
        assert!(app.automation_library.iter().any(|c| c.id == clip_id));
    }

    /// Stamped elsewhere with the clip cursor before closing: it is in use.
    #[test]
    fn a_clip_placed_again_is_kept() {
        let (mut app, idx, clip_id, _) = with_new_clip();
        app.create_automation_instance(idx, clip_id, 12.0);
        app.close_automation_editor(clip_id);
        assert_eq!(app.tracks[idx].automation_instances.len(), 2);
    }
}

#[cfg(test)]
mod automation_persistence_tests {
    use super::*;

    pub(crate) fn temp_project_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_automation_persist_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An automation target on an instrument slot survives save and
    /// reload, resolved by two levels of position.
    #[test]
    pub(crate) fn plugin_param_automation_target_survives_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonicApp::new(ctx, None, None);
            let synth_idx = app.add_track(InstrumentKind::TriadicSynth);
            let synth_id = app.tracks[synth_idx].id;
            let InstrumentSlot::Plugin(handle) = &app.tracks[synth_idx].slot else {
                panic!("TriadicSynth should load as a CLAP instrument")
            };
            assert!(
                !handle.controls.is_empty(),
                "TriadicSynth should expose at least one real CLAP param to target"
            );
            let param_name = handle.controls[0].name().to_string();

            let auto_idx = app.add_automation_track();
            app.aim_lane(
                auto_idx,
                vec![parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::Instrument(synth_id),
                    0,
                )],
            );

            let dir = temp_project_dir("plugin_param");
            app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save should succeed");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded
                .open_project(dir.clone())
                .expect("reload should succeed");

            let reloaded_auto = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Automation)
                .expect("automation track should survive reload");
            let reloaded_synth = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Instrument)
                .expect("instrument track should survive reload");
            let InstrumentSlot::Plugin(reloaded_handle) = &reloaded_synth.slot else {
                panic!("TriadicSynth should reload as a CLAP instrument")
            };
            assert_eq!(
                &*reloaded_handle.controls[0].name(),
                param_name,
                "reloading should rebuild the exact same param list, same order"
            );
            assert_eq!(
                reloaded_auto.automation_targets,
                vec![parameters::ParameterId::PluginParam(parameters::ParameterOwner::Instrument(reloaded_synth.id), 0)],
                "the target should resolve to the *reloaded* track's own freshly-assigned id, not the old (now-meaningless) one"
            );

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// A MIDI clip with no notes yet must survive save and reload.
    #[test]
    pub(crate) fn freshly_created_note_less_midi_clip_survives_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonicApp::new(ctx, None, None);
            let idx = app.add_track(InstrumentKind::Sampler);
            let midi_id = app.create_midi_clip(Some(idx));
            app.create_midi_instance(idx, midi_id, 0.0);

            let dir = temp_project_dir("midiclip_note_less");
            app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save should succeed");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded
                .open_project(dir.clone())
                .expect("reload should succeed");
            assert_eq!(
                reloaded.midi_library.len(),
                1,
                "expected the created midi clip to survive save+reload, got {} clips",
                reloaded.midi_library.len()
            );

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    pub(crate) fn write_test_wav(path: &std::path::Path, sample_rate: u32, frames: u32) {
        let data_size = frames * 2;
        let mut bytes = Vec::with_capacity(44 + data_size as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        bytes.extend(std::iter::repeat_n(0u8, data_size as usize));
        std::fs::write(path, bytes).unwrap();
    }
    pub(crate) fn temp_wav(name: &str, sample_rate: u32, frames: u32) -> std::path::PathBuf {
        // One file per call: tests sharing a name run in parallel, and one removing its file
        // under another's decode made that one's clip vanish (a flaky tempo-menu test).
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "slimphonic_test_{name}_{}_{n}.wav",
            std::process::id()
        ));
        write_test_wav(&path, sample_rate, frames);
        path
    }

    /// The installed VST3 plugins the demo song may host, best first: simple, deterministic
    /// ones whose state round-trips byte for byte, never whatever sorts first on the machine
    /// (a complex or nonlinear plugin's need not; docs/windows-port.md has the cases seen).
    /// Not Vital: it restores, but writes its built-in sample buffer back shifted.
    const KNOWN_VST3_INSTRUMENTS: &[&str] = &["Surge XT"];
    const KNOWN_VST3_EFFECTS: &[&str] = &["ValhallaSupermassive", "Surge XT Effects"];

    /// The first of `names` installed here as an instrument (or an effect), if any.
    fn known_vst3(names: &[&str], instrument: bool) -> Option<vst3_host::Vst3PluginInfo> {
        let installed = vst3_host::scan_plugins();
        let found = names.iter().find_map(|name| {
            installed
                .iter()
                .find(|p| p.name == *name && p.is_instrument == instrument)
                .cloned()
        });
        if let Some(info) = &found {
            eprintln!("hosting the VST3 {:?} in the demo song", info.name);
        }
        found
    }

    /// One project exercising as much state as possible without an audio
    /// device: every track kind, both bundled instruments, notes plus a
    /// clip-bound lane, a sample clip, a track-bound clip, a non-default
    /// route and an effect chain. Effect chains and routing weren't
    /// persisted at all before this.
    #[test]
    pub(crate) fn full_demo_song_survives_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonicApp::new(ctx, None, None);

            // --- Instrument track 1: TriadicSynth, MIDI clip + clip-bound automation ---
            let synth_idx = app.add_track(InstrumentKind::TriadicSynth);
            let midi_id = app.create_midi_clip(Some(synth_idx));
            if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
                clip.notes.push(midi_clip::MidiNote {
                    id: 1,
                    note: 60,
                    start_beat: 0.0,
                    length_beats: 1.0,
                    velocity: 100,
                    release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                    expressions: Vec::new(),
                });
                clip.next_note_id = 2;
            }
            app.create_midi_instance(synth_idx, midi_id, 0.0);
            app.ensure_default_midi_clip_automation(
                midi_id,
                midi_clip::MidiAutomationTarget::ModWheel,
            );
            let clip_automation_id = app.automation_library.last().unwrap().id;
            if let Some(clip) = app
                .automation_library
                .iter_mut()
                .find(|c| c.id == clip_automation_id)
            {
                clip.points[0].value = 77.0;
                clip.points[0].tension = 0.5;
            }

            // --- Instrument track 2: Sampler, real decoded WAV + custom ADSR ---
            let sampler_idx = app.add_track(InstrumentKind::Sampler);
            let sampler_id = app.tracks[sampler_idx].id;
            let instrument_wav = temp_wav("full_demo_instrument", 44100, 4410);
            app.load_wav_as_sampler(sampler_idx, &instrument_wav);
            if let InstrumentSlot::Plugin(handle) = &app.tracks[sampler_idx].slot {
                handle
                    .controls
                    .iter()
                    .find(|c| c.has_name("Attack"))
                    .expect("Attack param")
                    .value
                    .set(0.123);
            } else {
                panic!("expected the Sampler to load into a Clap slot");
            }

            // --- Bus track, and a non-default route into it ---
            let bus_idx = app.add_track(InstrumentKind::Bus);
            let bus_id = app.tracks[bus_idx].id;
            app.tracks[synth_idx].route_targets = vec![RouteEdge {
                target: RouteTarget::Track(bus_id),
                gain: 42.0,
            }];

            // --- Instrument track 3 (conditional): a known installed VST3 instrument ---
            let vst3_instrument_info = known_vst3(KNOWN_VST3_INSTRUMENTS, true);
            let vst3_instrument_available = vst3_instrument_info.is_some();
            let vst3_instrument_idx = if let Some(info) = &vst3_instrument_info {
                app.add_track_with_plugin(
                    &AnyPluginInfo::from_arc(Arc::new(info.clone())).source(),
                    &info.name,
                );
                Some(app.tracks.len() - 1)
            } else {
                eprintln!("skipping VST3 instrument coverage: no instrument-capable VST3 plugin found on this system");
                None
            };

            // --- Sample track + sample clip ---
            let sample_idx = app.add_track(InstrumentKind::Sample);
            let sample_wav = temp_wav("full_demo_sample_clip", 44100, 44100);
            let sample_id = app
                .create_sample_instance(sample_idx, &sample_wav, 2.0)
                .expect("dropping a wav on a Sample track should create a library entry");

            // --- Automation track targeting the Sampler's own Volume ---
            let auto_idx = app.add_automation_track();
            app.aim_lane(
                auto_idx,
                vec![parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::TrackStrip(sampler_id),
                    0,
                )],
            );
            app.add_automation_clip_at(auto_idx, 4.0);

            // --- Effect chain: bundled Parametric EQ on the TriadicSynth track ---
            let eq_info = clap_host::scan_plugins()
                .into_iter()
                .find(|p| p.name == "Slim Parametric EQ");
            let synth_handle = app.tracks[synth_idx].track.clone();
            let eq_available = eq_info.is_some();
            if let Some(info) = eq_info {
                app.add_effect_to_chain(
                    &synth_handle.effects,
                    &AnyPluginInfo::from_arc(Arc::new(info)),
                );
                let slots = synth_handle.effects.snapshot();
                let slot = slots.first().expect("EQ should have loaded into a slot");
                slot.controls
                    .iter()
                    .find(|c| c.has_name("Output Gain"))
                    .expect("Output Gain param")
                    .value
                    .set(3.0);
                slot.set_bypassed(true);
            } else {
                eprintln!("skipping EQ effect coverage: parametric_eq.clap not built");
            }
            // --- Effect chain: any installed LADSPA plugin on the Bus track ---
            let ladspa_info = ladspa::scan_plugins().into_iter().next();
            let bus_handle = app.tracks[bus_idx].track.clone();
            if let Some(info) = ladspa_info.clone() {
                app.add_effect_to_chain(
                    &bus_handle.effects,
                    &AnyPluginInfo::from_arc(Arc::new(info)),
                );
            } else {
                eprintln!(
                    "skipping LADSPA effect coverage: no LADSPA plugins found on this system"
                );
            }
            // --- Effect chain: a known VST3 effect on the Sample track ---
            let vst3_info = known_vst3(KNOWN_VST3_EFFECTS, false);
            let sample_handle = app.tracks[sample_idx].track.clone();
            if let Some(info) = vst3_info.clone() {
                app.add_effect_to_chain(
                    &sample_handle.effects,
                    &AnyPluginInfo::from_arc(Arc::new(info)),
                );
            } else {
                eprintln!("skipping VST3 effect coverage: no VST3 plugins found on this system");
            }

            // Snapshots of each live instance's own `getState` blob, taken
            // right before save -- compared byte-for-byte against a fresh
            // `getState` pull after reload below, so this test exercises
            // the real save -> write -> read -> restore round trip, not
            // just that a `state_path` field made it into `project.json`.
            let pre_save_vst3_instrument_state = vst3_instrument_idx
                .and_then(|idx| {
                    app.tracks[idx].track.with_native_gui_mut(|gui| {
                        gui.as_vst3_gui_mut().and_then(|g| g.get_component_state())
                    })
                })
                .flatten();
            let pre_save_vst3_effect_state = if vst3_info.is_some() {
                let slots = sample_handle.effects.snapshot();
                slots
                    .first()
                    .and_then(|slot| {
                        slot.with_native_gui_mut(|gui| {
                            gui.as_vst3_gui_mut().and_then(|g| g.get_component_state())
                        })
                    })
                    .flatten()
            } else {
                None
            };

            // --- Save, then reload into a *fresh* app (simulates close+reopen) ---
            let dir = temp_project_dir("full_demo_song");
            app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save should succeed");

            let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
            reloaded
                .open_project(dir.clone())
                .expect("reload should succeed");

            assert_eq!(
                reloaded.tracks.len(),
                5 + usize::from(vst3_instrument_available),
                "every track should survive reload"
            );
            let r_synth = reloaded.tracks.iter().find(|t| t.kind == TrackKind::Instrument && matches!(&t.slot, InstrumentSlot::Plugin(h) if h.plugin_id().contains("triadic"))).expect("Triadic Synth track should survive reload");
            let r_sampler =
                reloaded.tracks.iter().find(|t| matches!(&t.slot, InstrumentSlot::Plugin(h) if h.plugin_id().contains("sampler"))).expect("Sampler track should survive reload");
            let r_bus = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Bus)
                .expect("Bus track should survive reload");
            let r_sample_track = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Sample)
                .expect("Sample track should survive reload");
            let r_auto = reloaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Automation)
                .expect("Automation track should survive reload");

            // MIDI clip + notes + clip-bound automation.
            assert_eq!(
                r_synth.midi_instances.len(),
                1,
                "the placed MIDI clip instance should survive reload"
            );
            let r_midi_clip = reloaded
                .midi_library
                .iter()
                .find(|c| c.id == r_synth.midi_instances[0].midi_id)
                .expect("MIDI library clip should survive reload");
            assert_eq!(
                r_midi_clip.notes.len(),
                1,
                "the MIDI clip's own note should survive reload"
            );
            assert_eq!(r_midi_clip.notes[0].note, 60);
            let r_lane = r_midi_clip
                .automation_lanes
                .iter()
                .find(|l| l.target == midi_clip::MidiAutomationTarget::ModWheel)
                .expect("the clip-bound Mod Wheel lane should survive reload");
            assert_eq!(r_lane.instances.len(), 1);
            let r_clip_auto = reloaded
                .automation_library
                .iter()
                .find(|c| c.id == r_lane.instances[0].clip_id)
                .expect("the clip-bound automation library entry should survive reload");
            assert_eq!(
                r_clip_auto.points[0].value, 77.0,
                "the edited automation point's own value should survive reload"
            );
            assert_eq!(r_clip_auto.points[0].tension, 0.5);

            // Sampler + ADSR param.
            if let InstrumentSlot::Plugin(handle) = &r_sampler.slot {
                let attack = handle
                    .controls
                    .iter()
                    .find(|c| c.has_name("Attack"))
                    .expect("Attack param should exist after reload");
                assert!(
                    (attack.value.get() - 0.123).abs() < 1e-4,
                    "the custom Attack value should survive reload, got {}",
                    attack.value.get()
                );
            } else {
                panic!("expected the reloaded Sampler track to still be a Clap slot");
            }

            // Routing: the TriadicSynth track should still point at the Bus, not
            // silently revert to Master, with its own custom gain intact.
            assert_eq!(
                r_synth.route_targets,
                vec![RouteEdge {
                    target: RouteTarget::Track(r_bus.id),
                    gain: 42.0
                }],
                "custom routing to a Bus (instead of the default Master) should survive reload"
            );

            // Sample track + clip.
            assert_eq!(
                r_sample_track.sample_instances.len(),
                1,
                "the placed sample clip instance should survive reload"
            );
            let r_sample_lib = reloaded
                .sample_library
                .iter()
                .find(|c| c.id == sample_id)
                .expect("sample library entry should survive reload (by the same id)");
            assert_eq!(r_sample_lib.id, sample_id);

            // Track-bound automation.
            assert_eq!(
                r_auto.automation_targets,
                vec![parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::TrackStrip(r_sampler.id),
                    0
                )],
                "the automation target should resolve to the reloaded Sampler track"
            );
            assert_eq!(r_auto.automation_instances.len(), 1);
            assert_eq!(r_auto.automation_instances[0].start_beat, 4.0);
            assert!(
                reloaded
                    .automation_library
                    .iter()
                    .any(|c| c.id == r_auto.automation_instances[0].clip_id),
                "its library clip should survive reload"
            );

            // Effect chains.
            if eq_available {
                let r_synth_slots = r_synth.track.effects.snapshot();
                assert_eq!(
                    r_synth_slots.len(),
                    1,
                    "the Parametric EQ effect slot on the TriadicSynth track should survive reload"
                );
                let slot = r_synth_slots.first().expect("checked len == 1 above");
                let gain = slot
                    .controls
                    .iter()
                    .find(|c| c.has_name("Output Gain"))
                    .expect("Output Gain param should exist after reload");
                assert!(
                    (gain.value.get() - 3.0).abs() < 1e-4,
                    "the custom Output Gain value should survive reload, got {}",
                    gain.value.get()
                );
                assert!(
                    slot.is_bypassed(),
                    "the bypassed flag should survive reload"
                );
            }
            if ladspa_info.is_some() {
                let r_bus_slots = r_bus.track.effects.snapshot();
                assert_eq!(
                    r_bus_slots.len(),
                    1,
                    "the LADSPA effect slot on the Bus track should survive reload"
                );
            }
            if vst3_info.is_some() {
                let r_sample_slots = r_sample_track.track.effects.snapshot();
                assert_eq!(
                    r_sample_slots.len(),
                    1,
                    "the VST3 effect slot on the Sample track should survive reload"
                );
                if let Some(pre) = &pre_save_vst3_effect_state {
                    let slot = r_sample_slots.first().expect("checked len == 1 above");
                    let post = slot
                        .with_native_gui_mut(|gui| {
                            gui.as_vst3_gui_mut().and_then(|g| g.get_component_state())
                        })
                        .flatten();
                    assert_eq!(
                        post.as_ref(),
                        Some(pre),
                        "the VST3 effect's own getState blob should round-trip byte-for-byte through save/reload"
                    );
                }
            }
            if vst3_instrument_available {
                let r_vst3_instrument = reloaded
                    .tracks
                    .iter()
                    .find(|t| {
                        t.slot.handle().is_some_and(|h| {
                            matches!(h.source, crate::plugin_source::PluginSource::Vst3 { .. })
                        })
                    })
                    .expect("the VST3 instrument track should survive reload");
                assert_eq!(
                    r_vst3_instrument.kind,
                    TrackKind::Instrument,
                    "a reloaded VST3 instrument track should still be TrackKind::Instrument"
                );
                if let Some(pre) = &pre_save_vst3_instrument_state {
                    let post = r_vst3_instrument
                        .track
                        .with_native_gui_mut(|gui| {
                            gui.as_vst3_gui_mut().and_then(|g| g.get_component_state())
                        })
                        .flatten();
                    assert_eq!(
                        post.as_ref(),
                        Some(pre),
                        "the VST3 instrument's own getState blob should round-trip byte-for-byte through save/reload"
                    );
                }
            }

            std::fs::remove_file(&instrument_wav).ok();
            std::fs::remove_file(&sample_wav).ok();
            std::fs::remove_dir_all(&dir).ok();
        });
    }
}

#[cfg(test)]
mod aiming_tests;
#[cfg(test)]
mod generated_tests;
#[cfg(test)]
mod identity_tests;
#[cfg(test)]
mod mode_tests;

#[cfg(test)]
mod clip_bound_automation_tests {
    use super::*;

    /// A clip-bound instance lands at the MIDI instance's placement plus
    /// its own placement within the clip.
    #[test]
    pub(crate) fn placement_is_midi_instance_start_plus_automation_instance_start() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let track_idx = app.add_track(InstrumentKind::Sampler);
        let track_id = app.tracks[track_idx].id;

        let midi_id = app.create_kept_midi_clip(Some(track_idx));
        app.create_midi_instance(track_idx, midi_id, 8.0);

        let lib_id = app.create_automation_clip(4.0);
        if let Some(lib) = app.automation_library.iter_mut().find(|c| c.id == lib_id) {
            lib.points[0].value = 60.0;
        }
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.automation_lanes.push(midi_clip::MidiAutomationLane {
                target: midi_clip::MidiAutomationTarget::Cc(74),
                instances: vec![AutomationClipInstance {
                    id: 1,
                    clip_id: lib_id,
                    placement: crate::clip_placement::Placement::at(2.0),
                }],
            });
        }

        let resolved = app.resolve_midi_automation();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].track_id, track_id);
        assert_eq!(resolved[0].target, midi_clip::MidiAutomationTarget::Cc(74));
        // 8.0 + 2.0 + 0.0 = 10.0.
        assert_eq!(
            automation::evaluate_track(&resolved[0].track, 10.0),
            Some(60.0)
        );
        // Well before the clip starts (session time), nothing has
        // happened yet.
        assert_eq!(automation::evaluate_track(&resolved[0].track, 5.0), None);
    }

    /// Two instances overlapping on a lane crossfade; clip-bound lanes merging
    /// several instances do the same.
    #[test]
    pub(crate) fn overlapping_instances_resolve_to_a_crossfade() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let level = |app: &mut SlimphonicApp, value: f32| {
            let id = app.create_automation_clip(4.0);
            let lib = app
                .automation_library
                .iter_mut()
                .find(|c| c.id == id)
                .unwrap();
            lib.points.iter_mut().for_each(|p| p.value = value);
            id
        };
        let low = level(&mut app, 0.0);
        let high = level(&mut app, 100.0);

        let lane = app.add_automation_track();
        app.create_automation_instance(lane, low, 0.0);
        app.create_automation_instance(lane, high, 2.0);
        let target = crate::parameters::ParameterId::PluginParam(
            crate::parameters::ParameterOwner::TrackStrip(app.tracks[lane].id),
            0,
        );
        app.aim_lane(lane, vec![target]);
        let resolved = app.resolve_automation_tracks();
        assert_eq!(automation::evaluate_track(&resolved[0], 3.0), Some(50.0));

        let track_idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_kept_midi_clip(Some(track_idx));
        app.create_midi_instance(track_idx, midi_id, 0.0);
        let instance = |id, clip_id, start| AutomationClipInstance {
            id,
            clip_id,
            placement: crate::clip_placement::Placement::at(start),
        };
        let clip = app
            .midi_library
            .iter_mut()
            .find(|c| c.id == midi_id)
            .unwrap();
        clip.automation_lanes.push(midi_clip::MidiAutomationLane {
            target: midi_clip::MidiAutomationTarget::Cc(74),
            instances: vec![instance(1, low, 0.0), instance(2, high, 2.0)],
        });
        let merged = app.resolve_midi_automation();
        assert_eq!(
            automation::evaluate_track(&merged[0].track, 3.0),
            Some(50.0)
        );
    }
}
