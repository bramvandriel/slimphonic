//! The Tracks pane's deferred actions. The row loop holds a live
//! `self.tracks.iter_mut()` borrow, so anything needing the whole `&mut
//! self` (undo, adding/removing tracks, opening editors) is recorded here
//! during the loop and applied once afterwards (`StyleGuideAndTips.md`
//! section 16).

use eframe::egui;

use super::{hit_test_body, AutomationPointEdit, ColorPick, PickedInstrument};
use crate::app_clips::ClipInstanceCopy;
use crate::audio_input::{InputChannels, InputSource};
use crate::ui::TimelineView;
use crate::{
    instrument_viewport_id, snap_beat, AnyPluginInfo, ArmState, ClipKind, ClipRef, DragPayload,
    InstrumentKind, InstrumentSlot, SampleClipInstance, SlimphonicApp,
};

#[derive(Default)]
pub(super) struct TracksPaneActions {
    pub seek_to: Option<f32>,
    /// A drop released over a row: `(track_idx, lane rect)`.
    pub drop_target: Option<(usize, egui::Rect)>,
    pub new_track_slot: Option<PickedInstrument>,
    pub drop_on_add_slot: bool,
    pub open_and_focus: Option<usize>,
    pub select_track_idx: Option<usize>,
    pub open_piano_roll_for: Option<u64>,
    pub place_new_midi_at: Option<(usize, f32)>,
    /// A click on empty lane space with a clip loaded into the cursor
    /// stamps another instance there.
    pub place_loaded_at: Option<(usize, f32, ClipRef)>,
    pub place_new_automation_at: Option<(usize, f32)>,
    pub remove_instance: Option<(usize, ClipKind, u64)>,
    /// "Change color" on a track's name button.
    pub set_track_color: Option<(usize, ColorPick)>,
    /// "Change color" on a placed clip: its library entry changes.
    pub set_clip_color: Option<(ClipRef, ColorPick)>,
    pub open_automation_editor_for: Option<u64>,
    /// A lane edit to a library automation clip's points; applying it
    /// needs `push_app_undo`.
    pub automation_point_edit: Option<AutomationPointEdit>,
    /// A placed sample clip was double-clicked: `(track_idx, sample_id)`.
    pub open_sampler_for: Option<(usize, u64)>,
    /// Shift-click a placed instance: rename its library entry.
    pub start_rename_clip: Option<(ClipRef, String)>,
    /// Ctrl+drag off an instance: the copy's id is predicted during the
    /// loop so `self.dragging` can reference it the same frame.
    pub duplicate_to_create: Option<(usize, u64, ClipInstanceCopy)>,
    pub change_instrument_action: Option<(usize, PickedInstrument)>,
    pub remove_track_idx: Option<usize>,
    /// Uniquifying a committed rename needs every other track's name.
    pub rename_commit: Option<(usize, String)>,
    /// A Bus's "Clear incoming connections" touches every other track.
    pub clear_incoming_connections_for: Option<u64>,
    pub connect_input_action: Option<(usize, InputSource, String, InputChannels)>,
    pub disconnect_input_for: Option<usize>,
    pub set_arm_action: Option<(usize, ArmState)>,
    pub record_now_for: Option<usize>,
    pub refresh_sources_requested: bool,
    pub reorder_target: Option<(usize, usize)>,
    /// A reorder drag moves tracks live but undoes as one step.
    pub push_undo_for_reorder: bool,
    /// Exclusive solo needs every other track's state.
    pub solo_clicked_idx: Option<usize>,
}

impl SlimphonicApp {
    /// Applies what the row loop recorded. Returns the instrument viewport
    /// to focus this frame, if any.
    pub(super) fn apply_tracks_pane_actions(
        &mut self,
        actions: TracksPaneActions,
        ctx: &egui::Context,
        view: TimelineView,
        pointer_pos: Option<egui::Pos2>,
        effective_snap: bool,
    ) -> Option<egui::ViewportId> {
        let TracksPaneActions {
            seek_to,
            drop_target,
            new_track_slot,
            drop_on_add_slot,
            open_and_focus,
            select_track_idx,
            mut open_piano_roll_for,
            place_new_midi_at,
            place_loaded_at,
            place_new_automation_at,
            remove_instance,
            set_track_color,
            set_clip_color,
            open_automation_editor_for,
            automation_point_edit,
            open_sampler_for,
            start_rename_clip,
            duplicate_to_create,
            change_instrument_action,
            remove_track_idx,
            rename_commit,
            clear_incoming_connections_for,
            connect_input_action,
            disconnect_input_for,
            set_arm_action,
            record_now_for,
            refresh_sources_requested,
            reorder_target,
            push_undo_for_reorder,
            solo_clicked_idx,
        } = actions;
        let mut focus_viewport = None;
        if let Some(beats) = seek_to {
            self.playhead_beats = beats;
            if let Some(audio) = &self.audio {
                audio.seek(beats);
            }
        }
        if let Some((idx, drop_lane_rect)) = drop_target {
            match self.dragging.take() {
                // A Sample track gets a new placed clip at the drop position,
                // or replaces an existing clip's content if dropped on one.
                Some(DragPayload::Wav(path)) => {
                    if let Some(track) = self
                        .tracks
                        .get(idx)
                        .filter(|t| t.kind.supports_sample_clips())
                    {
                        let beat = pointer_pos
                            .map(|p| view.x_to_beat(drop_lane_rect, p.x))
                            .unwrap_or(0.0);
                        if let Some(instance_id) = hit_test_body(
                            &track.sample_instances,
                            beat,
                            |inst: &SampleClipInstance| inst.length_beats(&self.sample_library),
                        ) {
                            self.replace_sample_instance_content(idx, instance_id, &path);
                        } else {
                            let snapped =
                                snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                            // A dropped clip loads the cursor, same as clicking one.
                            if let Some(sample_id) =
                                self.create_sample_instance(idx, &path, snapped)
                            {
                                self.loaded_clip = Some(ClipRef::Sample(sample_id));
                            }
                        }
                    } else {
                        self.load_wav_as_sampler(idx, &path);
                    }
                }
                Some(DragPayload::Instance {
                    kind,
                    source_track_idx,
                    instance_id,
                    grab_offset_beats,
                }) => {
                    let beat = pointer_pos
                        .map(|p| view.x_to_beat(drop_lane_rect, p.x) - grab_offset_beats)
                        .unwrap_or(0.0);
                    match kind {
                        ClipKind::Midi => self.move_midi_instance(
                            source_track_idx,
                            instance_id,
                            idx,
                            beat,
                            effective_snap,
                        ),
                        ClipKind::Sample => self.move_sample_instance(
                            source_track_idx,
                            instance_id,
                            idx,
                            beat,
                            effective_snap,
                        ),
                        ClipKind::Automation => self.move_automation_instance(
                            source_track_idx,
                            instance_id,
                            idx,
                            beat,
                            effective_snap,
                        ),
                    }
                }
                Some(DragPayload::MidiFromLibrary(midi_id)) => {
                    let beat = pointer_pos
                        .map(|p| view.x_to_beat(drop_lane_rect, p.x))
                        .unwrap_or(0.0);
                    let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                    self.create_midi_instance(idx, midi_id, snapped);
                    // Same "loads the cursor" convenience as a fresh
                    // sample drop above — see `loaded_clip`.
                    self.loaded_clip = Some(ClipRef::Midi(midi_id));
                }
                Some(DragPayload::AutomationFromLibrary(clip_id)) => {
                    let beat = pointer_pos
                        .map(|p| view.x_to_beat(drop_lane_rect, p.x))
                        .unwrap_or(0.0);
                    let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                    self.create_automation_instance(idx, clip_id, snapped);
                    self.loaded_clip = Some(ClipRef::Automation(clip_id));
                }
                // An instrument plugin becomes the track's instrument; an
                // effect selects the track and appends to its chain.
                Some(DragPayload::Plugin(plugin)) => match &plugin {
                    AnyPluginInfo::Clap(info) if info.is_instrument => {
                        self.change_instrument_to_clap_plugin(
                            idx,
                            &info.path,
                            &info.plugin_id,
                            &info.name,
                        );
                    }
                    AnyPluginInfo::Vst3(info) if info.is_instrument => {
                        self.change_instrument_to_vst3_plugin(
                            idx,
                            &info.so_path,
                            info.class_id,
                            &info.name,
                        );
                    }
                    _ => {
                        self.select_track(idx);
                        if let Some(track) = self.tracks.get(idx).map(|c| c.track.clone()) {
                            self.add_effect_to_chain(&track.effects, &plugin, None);
                        }
                    }
                },
                // A routing connection only means anything on a mixer dot.
                Some(DragPayload::RouteConnection { .. }) => {}
                // Applied separately, right after each row is drawn
                // (see `reorder_target`) — nothing left to do here.
                Some(DragPayload::TrackReorder { .. }) => {}
                None => {}
            }
        }
        if let Some(slot) = new_track_slot {
            match slot {
                PickedInstrument::Bus => {
                    self.add_track(InstrumentKind::Bus);
                }
                PickedInstrument::Sample => {
                    self.add_track(InstrumentKind::Sample);
                }
                PickedInstrument::Recording => {
                    self.add_track(InstrumentKind::Recording);
                }
                PickedInstrument::EmptyInstrument => {
                    self.add_empty_instrument_track();
                }
                PickedInstrument::Automation => {
                    self.add_automation_track();
                }
                PickedInstrument::Clap {
                    path,
                    plugin_id,
                    name,
                } => {
                    self.add_track_with_clap_plugin(&path, &plugin_id, &name);
                }
                PickedInstrument::Vst3 {
                    so_path,
                    class_id,
                    name,
                } => {
                    self.add_track_with_vst3_plugin(&so_path, class_id, &name);
                }
            }
        }
        if drop_on_add_slot {
            match self.dragging.take() {
                Some(DragPayload::Wav(path)) => {
                    let idx = self.add_track(InstrumentKind::Sampler);
                    self.load_wav_as_sampler(idx, &path);
                }
                // No track here yet to receive a clip.
                Some(DragPayload::Instance { .. }) => {}
                Some(DragPayload::MidiFromLibrary(_)) => {}
                Some(DragPayload::AutomationFromLibrary(_)) => {}
                // An instrument plugin creates a new track.
                Some(DragPayload::Plugin(AnyPluginInfo::Clap(info))) if info.is_instrument => {
                    self.add_track_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                }
                Some(DragPayload::Plugin(AnyPluginInfo::Vst3(info))) if info.is_instrument => {
                    self.add_track_with_vst3_plugin(&info.so_path, info.class_id, &info.name);
                }
                Some(DragPayload::Plugin(_)) => {}
                Some(DragPayload::RouteConnection { .. }) => {}
                Some(DragPayload::TrackReorder { .. }) => {}
                None => {}
            }
        }
        if let Some((idx, slot)) = change_instrument_action {
            match slot {
                PickedInstrument::Bus => {
                    self.change_instrument(idx, InstrumentKind::Bus);
                }
                PickedInstrument::Sample => {
                    self.change_instrument(idx, InstrumentKind::Sample);
                }
                PickedInstrument::Recording => {
                    self.change_instrument(idx, InstrumentKind::Recording);
                }
                // Never produced by `instrument_picker_ui`; a no-op rather than
                // `unreachable!()` so a future mis-wiring can't crash the app.
                PickedInstrument::EmptyInstrument | PickedInstrument::Automation => {}
                PickedInstrument::Clap {
                    path,
                    plugin_id,
                    name,
                } => {
                    self.change_instrument_to_clap_plugin(idx, &path, &plugin_id, &name);
                }
                PickedInstrument::Vst3 {
                    so_path,
                    class_id,
                    name,
                } => {
                    self.change_instrument_to_vst3_plugin(idx, &so_path, class_id, &name);
                }
            }
        }
        if let Some(idx) = remove_track_idx {
            self.remove_track(idx);
        }
        if let Some((idx, candidate)) = rename_commit {
            // Never assigned directly: two rows reading the same name after
            // a rename looked exactly like "an extra track got created".
            let unique = self.unique_name_excluding(&candidate, Some(idx));
            if let Some(track) = self.tracks.get_mut(idx) {
                track.name = unique;
            }
        }
        if let Some(track_id) = clear_incoming_connections_for {
            self.clear_incoming_connections(track_id);
        }
        if let Some((idx, source, channel_label, channels)) = connect_input_action {
            self.connect_track_input(idx, &source, &channel_label, channels);
        }
        if let Some(idx) = disconnect_input_for {
            self.disconnect_track_input(idx);
        }
        if let Some((idx, arm)) = set_arm_action {
            self.set_track_arm(idx, arm);
        }
        if let Some(idx) = record_now_for {
            self.record_now(idx);
        }
        if refresh_sources_requested {
            self.refresh_input_sources();
        }
        if push_undo_for_reorder {
            self.push_app_undo();
        }
        if let Some(idx) = solo_clicked_idx {
            self.toggle_solo_exclusive(idx);
        }
        if let Some((from, to)) = reorder_target {
            self.move_track(from, to);
            // Track the dragged row from its new spot.
            self.dragging = Some(DragPayload::TrackReorder { from_idx: to });
            ctx.request_repaint();
        }
        if let Some((idx, sample_id)) = open_sampler_for {
            self.set_sample_editor_target(idx, sample_id);
        }
        if let Some(idx) = open_and_focus {
            // Opening a synth leaves the Tracks pane: drop the clip cursor.
            self.loaded_clip = None;
            self.select_track(idx);
            let now = self.ui_time;
            for (j, c) in self.tracks.iter_mut().enumerate() {
                let want_open = j == idx && !matches!(c.slot, InstrumentSlot::Empty);
                if want_open {
                    c.show_editor = true;
                } else if c.show_editor {
                    // Only one instrument editor at a time; a hide, not a
                    // destroy, since switching back is ordinary.
                    c.hide_editor(now);
                }
            }
            if let Some(c) = self.tracks.get(idx) {
                if !matches!(c.slot, InstrumentSlot::Empty) {
                    focus_viewport = Some(instrument_viewport_id(c.id));
                }
            }
        }
        if let Some(idx) = select_track_idx {
            self.select_track(idx);
        }
        if let Some((idx, beat)) = place_new_midi_at {
            let new_id = self.create_midi_clip(Some(idx));
            let bar_start = self.floor_to_bar(beat.max(0.0));
            self.create_midi_instance(idx, new_id, bar_start);
            open_piano_roll_for = Some(new_id);
        }
        // Stamp another instance of the loaded clip, snapped; the clip
        // stays loaded.
        if let Some((idx, beat, clip)) = place_loaded_at {
            self.place_clip(idx, clip, beat, effective_snap);
        }
        // A new automation clip, placed and opened (bar-floored, like
        // `place_new_midi_at`).
        if let Some((idx, beat)) = place_new_automation_at {
            let bar_start = self.floor_to_bar(beat);
            self.add_automation_clip_at(idx, bar_start);
        }
        if let Some(midi_id) = open_piano_roll_for {
            // Opening a piano roll leaves the Tracks pane.
            self.loaded_clip = None;
            self.hide_all_instrument_editors();
            // Only one piano roll at a time; a never-touched empty clip is
            // discarded on close.
            let to_close: Vec<u64> = self
                .midi_library
                .iter()
                .filter(|c| c.show_piano_roll && c.id != midi_id)
                .map(|c| c.id)
                .collect();
            for close_id in to_close {
                self.close_piano_roll(close_id);
            }
            if let Some(c) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
                c.show_piano_roll = true;
                c.needs_scroll_reset = true;
                c.name_edit = c.name.clone();
                c.focus_until = Some(self.ui_time + crate::VIEWPORT_FOCUS_RETRY_SECS);
            }
        }
        if let Some((track_idx, kind, instance_id)) = remove_instance {
            self.remove_clip_instance(track_idx, kind, instance_id);
        }
        if let Some((track_idx, pick)) = set_track_color {
            self.set_track_color(track_idx, pick.as_override());
        }
        if let Some((clip, pick)) = set_clip_color {
            self.set_clip_color(clip, pick.as_override());
        }
        if let Some(edit) = automation_point_edit {
            match edit {
                AutomationPointEdit::Insert {
                    clip_id,
                    time_beats,
                    value,
                } => {
                    self.insert_automation_point(clip_id, time_beats, value);
                }
                AutomationPointEdit::Move {
                    clip_id,
                    point_id,
                    time_beats,
                    value,
                    first_frame,
                } => {
                    self.move_automation_point(clip_id, point_id, time_beats, value, first_frame);
                }
                AutomationPointEdit::MoveValueOnly {
                    clip_id,
                    point_id,
                    value,
                    first_frame,
                } => {
                    self.move_automation_point_value_only(clip_id, point_id, value, first_frame);
                }
                AutomationPointEdit::Delete { clip_id, point_id } => {
                    self.delete_automation_point(clip_id, point_id);
                }
                AutomationPointEdit::Bend {
                    clip_id,
                    left_point_id,
                    delta_y_px,
                    height_px,
                    first_frame,
                } => {
                    self.bend_automation_segment(
                        clip_id,
                        left_point_id,
                        delta_y_px,
                        height_px,
                        first_frame,
                    );
                }
            }
        }
        if let Some((track_idx, new_id, copy)) = duplicate_to_create {
            self.finish_duplicate_clip_instance(track_idx, new_id, copy);
        }
        if let Some(clip_id) = open_automation_editor_for {
            // Only one auto-focused editor at a time; other editors are left
            // as they were.
            self.loaded_clip = None;
            self.hide_all_instrument_editors();
            if let Some(c) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
                c.open_editor(self.ui_time);
            }
        }
        if let Some((clip_ref, name)) = start_rename_clip {
            self.renaming_clip = Some(clip_ref);
            self.clip_rename_buffer = name;
            self.clip_rename_needs_focus = true;
        }
        focus_viewport
    }
}
