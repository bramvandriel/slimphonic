//! The Tracks pane's deferred actions. The row loop holds a live
//! `self.tracks.iter_mut()` borrow, so anything needing the whole `&mut
//! self` (undo, adding/removing tracks, opening editors) is recorded here
//! during the loop and applied once afterwards (`StyleGuideAndTips.md`
//! section 16).

use eframe::egui;

use super::{hit_test_body, AutomationPointEdit, ColorPick, NewTrackDrop, PickedInstrument};
use crate::app_clips::ClipInstanceCopy;
use crate::audio_input::{InputChannels, InputSource};
use crate::ui::TimelineView;
use crate::{
    snap_beat, AnyPluginInfo, ArmState, ClipKind, ClipRef, DragPayload, InstrumentKind,
    InstrumentSlot, SampleClipInstance, SlimphonicApp,
};

#[derive(Default)]
pub(super) struct TracksPaneActions {
    pub seek_to: Option<f32>,
    /// A drop released over a row: `(track_idx, lane rect)`.
    pub drop_target: Option<(usize, egui::Rect)>,
    pub new_track_slot: Option<PickedInstrument>,
    /// A drop released below the last track: the track it creates, and
    /// the (unsnapped) beat under the pointer.
    pub drop_below_tracks: Option<(NewTrackDrop, f32)>,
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
            drop_below_tracks,
            open_and_focus,
            select_track_idx,
            mut open_piano_roll_for,
            place_new_midi_at,
            place_loaded_at,
            place_new_automation_at,
            remove_instance,
            set_track_color,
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
            if let Some(payload) = self.dragging.take() {
                let beat = pointer_pos
                    .map(|p| view.x_to_beat(drop_lane_rect, p.x))
                    .unwrap_or(0.0);
                self.drop_on_track(idx, payload, beat, effective_snap);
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
        if let Some((drop, beat)) = drop_below_tracks {
            if let Some(payload) = self.dragging.take() {
                self.drop_below_tracks(drop, payload, beat, effective_snap);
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
                    focus_viewport = Some(c.editor_viewport_id());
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

impl SlimphonicApp {
    /// A drop released on track `idx`'s row; `beat` is the (unsnapped)
    /// song beat under the pointer, on the lane's timeline.
    pub(crate) fn drop_on_track(
        &mut self,
        idx: usize,
        payload: DragPayload,
        beat: f32,
        effective_snap: bool,
    ) {
        match payload {
            // A Sample track gets a new placed clip at the drop position,
            // or replaces an existing clip's content if dropped on one.
            DragPayload::Wav(path) => {
                if let Some(track) = self
                    .tracks
                    .get(idx)
                    .filter(|t| t.kind.supports_sample_clips())
                {
                    if let Some(instance_id) = hit_test_body(
                        &track.sample_instances,
                        beat,
                        |inst: &SampleClipInstance| inst.length_beats(&self.sample_library),
                    ) {
                        self.replace_sample_instance_content(idx, instance_id, &path);
                    } else {
                        let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                        // A dropped clip loads the cursor, same as clicking one.
                        if let Some(sample_id) = self.create_sample_instance(idx, &path, snapped) {
                            self.loaded_clip = Some(ClipRef::Sample(sample_id));
                        }
                    }
                } else {
                    self.load_wav_as_sampler(idx, &path);
                }
            }
            DragPayload::Instance {
                kind,
                source_track_idx,
                instance_id,
                grab_offset_beats,
            } => {
                let beat = beat - grab_offset_beats;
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
            DragPayload::MidiFromLibrary(midi_id) => {
                let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                self.create_midi_instance(idx, midi_id, snapped);
                // Same "loads the cursor" convenience as a fresh
                // sample drop above — see `loaded_clip`.
                self.loaded_clip = Some(ClipRef::Midi(midi_id));
            }
            DragPayload::AutomationFromLibrary(clip_id) => {
                let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                self.create_automation_instance(idx, clip_id, snapped);
                self.loaded_clip = Some(ClipRef::Automation(clip_id));
            }
            // An instrument plugin becomes the track's instrument; an
            // effect selects the track and appends to its chain.
            DragPayload::Plugin(plugin) => match &plugin {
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
            DragPayload::RouteConnection { .. } => {}
            // Applied separately, right after each row is drawn
            // (see `reorder_target`) — nothing left to do here.
            DragPayload::TrackReorder { .. } => {}
        }
    }

    /// A drop released below the last track: creates the track `drop`
    /// names, as one undo step, then lands `payload` on it exactly as a
    /// drop on that track's own lane would at `beat`. A sample that fails
    /// to load takes its new track away again.
    pub(crate) fn drop_below_tracks(
        &mut self,
        drop: NewTrackDrop,
        payload: DragPayload,
        beat: f32,
        effective_snap: bool,
    ) {
        let undo_depth = self.app_undo_stack.len();
        let placed = self.as_one_undo_step(|app| {
            let idx = match (drop, &payload) {
                (NewTrackDrop::Instrument, DragPayload::Plugin(AnyPluginInfo::Clap(info))) => {
                    app.add_track_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                    return true;
                }
                (NewTrackDrop::Instrument, DragPayload::Plugin(AnyPluginInfo::Vst3(info))) => {
                    app.add_track_with_vst3_plugin(&info.so_path, info.class_id, &info.name);
                    return true;
                }
                (NewTrackDrop::SamplerWithSample, DragPayload::Wav(path)) => {
                    app.add_instrument_track_with_sample(path);
                    return true;
                }
                (NewTrackDrop::SamplesTrackWithClip, DragPayload::Wav(_)) => {
                    app.add_track(InstrumentKind::Sample)
                }
                (NewTrackDrop::EmptyInstrumentWithClip, DragPayload::MidiFromLibrary(_)) => {
                    app.add_empty_instrument_track()
                }
                (NewTrackDrop::AutomationWithClip, DragPayload::AutomationFromLibrary(_)) => {
                    app.add_automation_track()
                }
                // `below_tracks_drop` never pairs anything else.
                _ => return false,
            };
            app.drop_on_track(idx, payload, beat, effective_snap);
            app.tracks.get(idx).is_some_and(|t| {
                !(t.sample_instances.is_empty()
                    && t.midi_instances.is_empty()
                    && t.automation_instances.is_empty())
            })
        });
        // Nothing placed: undo the new track too, keeping the reason.
        if !placed && self.app_undo_stack.len() > undo_depth {
            let status = self.status_message.take();
            self.undo();
            self.app_redo_stack.pop();
            self.status_message = status;
        }
    }
}

#[cfg(test)]
mod drop_below_tracks_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::{TrackKind, BUNDLED_TRIADIC_SYNTH_ID, BUNDLED_TRIADIC_SYNTH_PATH};

    fn app() -> SlimphonicApp {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.grid_division = 4;
        app
    }

    /// Drops `payload` below the tracks and checks it cost exactly one
    /// undo step. Returns the new track's index.
    fn drop_as_one_step(
        app: &mut SlimphonicApp,
        drop: NewTrackDrop,
        payload: DragPayload,
        beat: f32,
        snap: bool,
    ) -> usize {
        let tracks = app.tracks.len();
        let undo_depth = app.app_undo_stack.len();
        app.drop_below_tracks(drop, payload, beat, snap);
        assert_eq!(app.tracks.len(), tracks + 1, "one new track");
        assert_eq!(app.app_undo_stack.len(), undo_depth + 1, "one undo step");
        tracks
    }

    /// That one undo step takes the new track away again.
    fn undo_removes_it(app: &mut SlimphonicApp, tracks: usize) {
        app.undo();
        assert_eq!(app.tracks.len(), tracks);
    }

    #[test]
    fn a_sample_on_the_empty_lanes_makes_a_samples_track_with_it_at_the_snapped_beat() {
        let path = temp_wav("below_tracks_lanes", 44100, 4410);
        for (snap, expected) in [(true, 5.25), (false, 5.3)] {
            let mut app = app();
            let idx = drop_as_one_step(
                &mut app,
                NewTrackDrop::SamplesTrackWithClip,
                DragPayload::Wav(path.clone()),
                5.3,
                snap,
            );
            let track = &app.tracks[idx];
            assert_eq!(track.kind, TrackKind::Sample);
            assert_eq!(track.sample_instances.len(), 1);
            assert_eq!(track.sample_instances[0].start_beat, expected);
            undo_removes_it(&mut app, idx);
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_sample_on_the_add_button_makes_an_instrument_track_whose_sampler_holds_it() {
        let path = temp_wav("below_tracks_header", 44100, 4410);
        let mut app = app();
        let idx = drop_as_one_step(
            &mut app,
            NewTrackDrop::SamplerWithSample,
            DragPayload::Wav(path.clone()),
            0.0,
            true,
        );
        let track = &app.tracks[idx];
        assert_eq!(track.kind, TrackKind::Instrument);
        assert!(matches!(track.slot, InstrumentSlot::Clap(_)));
        assert!(track.sample_instances.is_empty(), "nothing on the lane");
        undo_removes_it(&mut app, idx);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_midi_clip_on_the_empty_lanes_makes_an_empty_instrument_track_with_it_placed() {
        let mut app = app();
        let midi_id = app.create_midi_clip(None);
        let idx = drop_as_one_step(
            &mut app,
            NewTrackDrop::EmptyInstrumentWithClip,
            DragPayload::MidiFromLibrary(midi_id),
            6.1,
            true,
        );
        let track = &app.tracks[idx];
        assert_eq!(track.kind, TrackKind::Instrument);
        assert!(
            matches!(track.slot, InstrumentSlot::Empty),
            "no instrument yet"
        );
        assert_eq!(track.midi_instances.len(), 1);
        assert_eq!(track.midi_instances[0].midi_id, midi_id);
        assert_eq!(track.midi_instances[0].start_beat, 6.0);
        undo_removes_it(&mut app, idx);
        assert!(
            app.midi_library.iter().any(|c| c.id == midi_id),
            "the library clip stays"
        );
    }

    #[test]
    fn an_automation_clip_on_the_empty_lanes_makes_an_automation_track_with_it_placed() {
        let mut app = app();
        let clip_id = app.create_automation_clip(4.0);
        let idx = drop_as_one_step(
            &mut app,
            NewTrackDrop::AutomationWithClip,
            DragPayload::AutomationFromLibrary(clip_id),
            2.4,
            true,
        );
        let track = &app.tracks[idx];
        assert_eq!(track.kind, TrackKind::Automation);
        assert!(track.automation_targets.is_empty(), "no target yet");
        assert_eq!(track.automation_instances.len(), 1);
        assert_eq!(track.automation_instances[0].clip_id, clip_id);
        assert_eq!(track.automation_instances[0].start_beat, 2.5);
        undo_removes_it(&mut app, idx);
    }

    #[test]
    fn an_instrument_plugin_makes_an_instrument_track_with_it() {
        let mut app = app();
        let info = crate::clap_host::ClapPluginInfo {
            path: BUNDLED_TRIADIC_SYNTH_PATH.into(),
            plugin_id: BUNDLED_TRIADIC_SYNTH_ID.into(),
            name: "Slim Triadic Synth".into(),
            vendor: String::new(),
            is_instrument: true,
        };
        let idx = drop_as_one_step(
            &mut app,
            NewTrackDrop::Instrument,
            DragPayload::Plugin(AnyPluginInfo::Clap(std::sync::Arc::new(info))),
            0.0,
            true,
        );
        let track = &app.tracks[idx];
        assert_eq!(track.kind, TrackKind::Instrument);
        assert!(matches!(track.slot, InstrumentSlot::Clap(_)));
        undo_removes_it(&mut app, idx);
    }

    /// A sample that can't be read leaves no empty track and no undo step
    /// behind, only the reason.
    #[test]
    fn an_unreadable_sample_on_the_empty_lanes_creates_nothing() {
        let mut app = app();
        let undo_depth = app.app_undo_stack.len();
        app.drop_below_tracks(
            NewTrackDrop::SamplesTrackWithClip,
            DragPayload::Wav("/nonexistent/slimphonic_missing.wav".into()),
            0.0,
            true,
        );
        assert!(app.tracks.is_empty());
        assert_eq!(app.app_undo_stack.len(), undo_depth);
        assert!(app.app_redo_stack.is_empty());
        assert!(app.status_message.is_some());
    }
}
