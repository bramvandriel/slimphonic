//! The Tracks pane's deferred actions. The row loop holds a live
//! `self.tracks.iter_mut()` borrow, so anything needing the whole `&mut
//! self` (undo, adding/removing tracks, opening editors) is recorded here
//! during the loop and applied once afterwards (`StyleGuideAndTips.md`
//! section 16).

use crate::lane_owner::LaneOwner;
use eframe::egui;

use super::{
    hit_test_body, AutomationPointEdit, ColorPick, EraserHit, NewTrackDrop, PickedInstrument,
};
use crate::app_clips::ClipInstanceCopy;
use crate::audio_input::{InputChannels, InputSource};
use crate::ui::widgets::menu_dismissed;
use crate::ui::TimelineView;
use crate::{
    ArmState, ClipKind, ClipRef, DragPayload, InstrumentKind, InstrumentSlot, SampleClipInstance,
    SlimphonicApp,
};

/// A placed clip's right-click menu (where right-click means the menu):
/// which placement, where it opened, and the placement's rect for the
/// rename popup.
#[derive(Clone, Debug)]
pub(crate) struct ClipMenu {
    /// The track holding the placement, or the tempo row.
    pub owner: LaneOwner,
    pub kind: ClipKind,
    pub instance_id: u64,
    pub clip: ClipRef,
    pub pos: egui::Pos2,
    pub rect: egui::Rect,
}

/// The menu of a right-click on an Automation lane's empty space (where
/// right-click means the menu): which lane and the beat under the pointer.
#[derive(Clone, Debug)]
pub(crate) struct LaneMenu {
    pub track_idx: usize,
    pub beat: f32,
    pub pos: egui::Pos2,
}

/// A finished box on the lanes.
pub(super) struct BoxSelection {
    pub track_ids: Vec<u64>,
    /// The box reached the tempo row.
    pub with_row: bool,
    pub beats: (f32, f32),
    /// The selection modifier is held: add to the selection instead of replacing it.
    pub adds: bool,
}

#[derive(Default)]
pub(super) struct TracksPaneActions {
    /// A right-button press in eraser mode landed on a lane: the clip selection ends.
    pub clear_clip_selection: bool,
    /// The eraser's hits this frame, in stroke order.
    pub eraser_hits: Vec<EraserHit>,
    /// A right-click on a placement opened its menu.
    pub clip_menu: Option<ClipMenu>,
    /// A right-click opened an automation point's menu: no placement menu on the same click.
    pub point_menu_opened: bool,
    /// A right-click on an Automation lane's empty space opened its menu.
    pub lane_menu: Option<LaneMenu>,
    /// The ruler's click, loop range gesture or range removal.
    pub ruler: crate::ui::timeline::RulerOutput,
    /// A drop released over a row: `(track_idx, lane rect)`.
    pub drop_target: Option<(usize, egui::Rect)>,
    /// A `.mid` file released over a row that takes no MIDI clips.
    pub refused_midi_file_drop: Option<usize>,
    pub new_track_slot: Option<PickedInstrument>,
    /// A drop released below the last track: the track it creates, and
    /// the (unsnapped) beat under the pointer.
    pub drop_below_tracks: Option<(NewTrackDrop, f32)>,
    pub open_and_focus: Option<usize>,
    /// A side effect of working on a track (a clip click, mute, an
    /// editor): it becomes the focus, keeping a selection it belongs to.
    pub focus_track_idx: Option<usize>,
    /// A selecting click on a track, with its Shift/Ctrl/Cmd.
    pub click_track_idx: Option<(usize, crate::track_selection::ClickMods)>,
    /// A click on a placed clip, with the selection modifiers.
    pub clip_click: Option<(
        crate::app_clips::SelectedClipInstance,
        crate::track_selection::ClickMods,
    )>,
    /// A finished box on the lanes: the tracks it spans, whether it reached the tempo row,
    /// its beat range, and whether it adds to the selection (the selection modifier) or
    /// replaces it.
    pub box_select: Option<BoxSelection>,
    /// A right-click on a track's name button (`Selection::right_click`).
    pub right_click_idx: Option<usize>,
    /// The clip to open and the placement (track id, instance id) it was
    /// opened from, if any.
    pub open_piano_roll_for: Option<(u64, Option<(u64, u64)>)>,
    pub place_new_midi_at: Option<(usize, f32)>,
    /// A click on empty lane space with a clip loaded into the cursor
    /// stamps another instance there.
    pub place_loaded_at: Option<(usize, f32, crate::app_clips::LoadedClip)>,
    /// An unmodified click on empty space steers the Browser: an empty
    /// lane to Clips, the empty header area below the last track to
    /// Instruments.
    pub browser_tab: Option<crate::ui::LeftTab>,
    pub place_new_automation_at: Option<(usize, f32)>,
    /// What the tempo row's drawing returned.
    pub tempo: super::tempo_row::TempoRowOutput,
    pub remove_instance: Option<(usize, ClipKind, u64)>,
    /// "Change color" on a track's name button (the menu's targets).
    pub set_track_color: Option<(usize, ColorPick)>,
    pub open_automation_editor_for: Option<u64>,
    /// A lane edit to a library automation clip's points; applying it
    /// needs `push_app_undo`.
    pub automation_point_edit: Option<AutomationPointEdit>,
    /// A clip edge drag began: one undo checkpoint for the whole trim.
    pub clip_resize_begun: bool,
    /// A click-type fade gesture (double-click toggle, right-click reset) on the track
    /// with this id; applying it pushes its own undo step.
    pub fade_edit: Option<(u64, super::fade_handles::FadeEdit)>,
    /// The Status bar line of a fade being dragged ("Fade-in 120 ms").
    pub fade_status: Option<String>,
    /// A gain drag frame or right-click reset on the track with this id.
    pub gain_edit: Option<(u64, super::fade_handles::GainEdit)>,
    /// The eraser's press began on a handle: this sweep erases nothing.
    pub eraser_suppressed: bool,
    /// Long-press a placed instance: rename its library entry, the popup
    /// placed by the instance's screen rect.
    pub start_rename_clip: Option<(ClipRef, String, egui::Rect)>,
    /// The selected placement's screen rect this frame, for F2 / Ctrl+R.
    pub selected_clip_rect: Option<egui::Rect>,
    /// Ctrl+drag off an instance: the copy's id is predicted during the
    /// loop so `self.dragging` can reference it the same frame.
    pub duplicate_to_create: Option<(usize, u64, ClipInstanceCopy)>,
    /// Ctrl+drag off one of several selected placements: the row sees only
    /// its own track, so the copies of the whole set are made when the
    /// actions apply.
    pub duplicate_set_to_create: Option<crate::app_clips::SelectedClipInstance>,
    pub change_instrument_action: Option<(usize, PickedInstrument)>,
    pub remove_track_idx: Option<usize>,
    /// Uniquifying a committed rename needs every other track's name.
    pub rename_commit: Option<(usize, String)>,
    /// A Bus's "Clear incoming connections" touches every other track.
    pub clear_incoming_connections_for: Option<u64>,
    pub connect_input_action: Option<(usize, InputSource, String, InputChannels)>,
    /// A track already roped in, taken as the input: `(row, source track id, pick)`.
    pub connect_track_input_action: Option<(usize, u64, InputChannels)>,
    /// A track picked under "Connect a track:": `(row, source track id)`.
    pub connect_new_rope_action: Option<(usize, u64)>,
    pub disconnect_input_for: Option<usize>,
    pub set_arm_action: Option<(usize, ArmState)>,
    /// The input dialog's Gain knob settled: the Recording track and the dB.
    pub set_input_gain: Option<(usize, f32)>,
    pub record_now_for: Option<usize>,
    /// "Record now" on an Instrument or Group track: its id.
    pub record_midi_now_for: Option<u64>,
    pub refresh_sources_requested: bool,
    /// A track drag released: `(dragged track id, where it lands)`.
    pub track_drop: Option<(u64, crate::track_hierarchy::DropSlot)>,
    /// A track menu's Group / Ungroup entry, on the menu's targets.
    pub group_action: Option<(crate::app_grouping::GroupAction, Vec<u64>)>,
    /// "Add Automation" on this track id.
    pub add_automation_for: Option<u64>,
    /// A track menu's Freeze, Freeze with effects or Unfreeze, on the menu's targets.
    pub freeze_action: Option<(Vec<u64>, crate::app_freeze::FreezeAction)>,
    /// A press on a frozen track's lane: the track index, for the Status bar.
    pub frozen_refused: Option<usize>,
    /// Exclusive solo needs every other track's state.
    pub solo_clicked_idx: Option<usize>,
    /// A +/- height button pressed on this track id: every selected
    /// track steps (`track_layout::height_press`), one undo step.
    pub height_step: Option<(u64, crate::track_layout::HeightStep)>,
    /// A second click on this selected Collapsed track: back to Standard.
    pub expand_collapsed: Option<u64>,
    /// A header's fold triangle clicked (a Group, or a track with Linked
    /// Automation Tracks): fold or unfold it.
    pub toggle_fold: Option<u64>,
    /// Mute clicked on this track id: one undo step, then the flip.
    pub toggle_mute: Option<u64>,
    /// Input pan / Input gain knob gestures this frame, one undo step per gesture.
    pub knob_steps: Vec<crate::app_undo::KnobStep>,
    /// An Automation track's target popup added or removed a target.
    pub automation_targets_edit: Option<(
        u64,
        crate::ui::automation_targets_ui::AutomationTargetsAction,
    )>,
}

impl SlimphonicApp {
    /// One undo step for a target added or removed; an add already present
    /// (or not allowed) or a remove of an absent target makes none.
    pub(crate) fn apply_automation_targets_edit(
        &mut self,
        track_id: u64,
        action: crate::ui::automation_targets_ui::AutomationTargetsAction,
    ) {
        use crate::ui::automation_targets_ui::AutomationTargetsAction as A;
        let Some(track) = self.tracks.iter().find(|t| t.id == track_id) else {
            return;
        };
        let changes = match action {
            A::Add(id) => {
                !track.automation_targets.contains(&id)
                    && crate::track_hierarchy::target_allowed(track.linked_to, id)
            }
            A::Remove(id) => track.automation_targets.contains(&id),
        };
        if !changes {
            return;
        }
        self.push_app_undo();
        if let Some(track) = self.tracks.iter_mut().find(|t| t.id == track_id) {
            match action {
                A::Add(id) => {
                    track.add_automation_target(id);
                }
                A::Remove(id) => track.automation_targets.retain(|t| *t != id),
            }
        }
    }

    /// Applies the ruler's frame: a range gesture's checkpoint, range and
    /// end in that order, then a click (also a create drag that ended under
    /// the minimum, its range reverted first) snapped like any gesture
    /// (Snap on, Alt free), then a removal.
    fn apply_ruler_output(
        &mut self,
        ruler: crate::ui::timeline::RulerOutput,
        effective_snap: bool,
    ) {
        if let Some(gesture) = ruler.range {
            if gesture.begin {
                self.begin_loop_range_edit();
            }
            // Only a change moves the start position: a grab that hasn't
            // moved the range yet leaves it where a click put it.
            match gesture.range {
                Some(range) if self.song_loop.range != Some(range) => {
                    self.apply_loop_range_edit(range)
                }
                Some(_) => {}
                None => self.revert_loop_range_edit(),
            }
            if gesture.end {
                self.end_loop_range_edit();
            }
        }
        if let Some(beat) = ruler.click_at {
            let beat = crate::span_edit::snap(beat, self.snap_grid(), effective_snap).max(0.0);
            self.click_ruler_at(beat);
        }
        if ruler.remove_range {
            self.remove_loop_range();
        }
    }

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
            clear_clip_selection,
            eraser_hits,
            clip_menu,
            point_menu_opened: _,
            lane_menu,
            ruler,
            drop_target,
            refused_midi_file_drop,
            new_track_slot,
            drop_below_tracks,
            open_and_focus,
            focus_track_idx,
            click_track_idx,
            clip_click,
            box_select,
            right_click_idx,
            mut open_piano_roll_for,
            place_new_midi_at,
            place_loaded_at,
            browser_tab,
            place_new_automation_at,
            tempo,
            remove_instance,
            set_track_color,
            open_automation_editor_for,
            automation_point_edit,
            clip_resize_begun,
            fade_edit,
            fade_status,
            gain_edit,
            eraser_suppressed,
            start_rename_clip,
            selected_clip_rect,
            duplicate_to_create,
            duplicate_set_to_create,
            change_instrument_action,
            remove_track_idx,
            rename_commit,
            clear_incoming_connections_for,
            connect_input_action,
            connect_track_input_action,
            connect_new_rope_action,
            disconnect_input_for,
            set_arm_action,
            set_input_gain,
            record_now_for,
            record_midi_now_for,
            refresh_sources_requested,
            track_drop,
            group_action,
            add_automation_for,
            freeze_action,
            frozen_refused,
            solo_clicked_idx,
            height_step,
            expand_collapsed,
            toggle_fold,
            toggle_mute,
            knob_steps,
            automation_targets_edit,
        } = actions;
        let mut focus_viewport = None;
        if let Some((pressed, step)) = height_step {
            let selected = self.selection.track_ids().to_vec();
            self.step_track_heights(&selected, pressed, step);
        }
        if let Some(id) = expand_collapsed {
            self.step_track_heights(&[id], id, crate::track_layout::HeightStep::Larger);
        }
        if let Some(id) = toggle_fold {
            self.toggle_fold(id);
        }
        if let Some(id) = toggle_mute {
            if self.tracks.iter().any(|t| t.id == id) {
                self.push_app_undo();
                if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) {
                    t.muted = !t.muted;
                }
            }
        }
        if let Some((id, action)) = automation_targets_edit {
            self.apply_automation_targets_edit(id, action);
        }
        for step in knob_steps {
            self.push_knob_step(step);
        }
        self.apply_ruler_output(ruler, effective_snap);
        if let Some((idx, drop_lane_rect)) = drop_target {
            if matches!(self.dragging, Some(DragPayload::EffectSlot { .. })) {
                if let Some(id) = self.tracks.get(idx).map(|t| t.id) {
                    self.drop_effect_slot(ctx, crate::EffectChainId::Track(id));
                }
            } else if let Some(payload) = self.dragging.take() {
                let beat = pointer_pos
                    .map(|p| view.x_to_beat(drop_lane_rect, p.x))
                    .unwrap_or(0.0);
                self.drop_on_track(idx, payload, beat, effective_snap);
            }
        }
        if let Some(idx) = refused_midi_file_drop {
            if matches!(self.dragging.take(), Some(DragPayload::MidiFile(_))) {
                self.refuse_midi_file_drop(idx);
            }
        }
        if let Some(slot) = new_track_slot {
            match slot {
                PickedInstrument::Bus => {
                    self.add_track(InstrumentKind::Bus);
                }
                PickedInstrument::Group => {
                    self.add_group_track();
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
                PickedInstrument::Plugin { source, name } => {
                    self.add_track_with_plugin(&source, &name);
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
                // Never produced by `instrument_picker_ui`; a no-op rather than
                // `unreachable!()` so a future mis-wiring can't crash the app.
                PickedInstrument::Bus
                | PickedInstrument::Sample
                | PickedInstrument::Recording
                | PickedInstrument::EmptyInstrument
                | PickedInstrument::Automation
                | PickedInstrument::Group => {}
                PickedInstrument::Plugin { source, name } => {
                    self.change_instrument_to_plugin(idx, &source, &name);
                }
            }
        }
        // A right-click selects before its menu acts, the same frame or
        // later.
        if let Some(idx) = right_click_idx {
            self.right_click_track(idx);
        }
        if let Some(idx) = remove_track_idx {
            let targets = self.menu_targets(idx);
            self.request_delete_tracks(&targets);
        }
        if let Some((idx, candidate)) = rename_commit {
            // A menu Rename renames the selection it was opened on; a
            // the rename click or inline rename just this track. Never assigned
            // directly: two rows reading the same name after a rename
            // looked exactly like "an extra track got created".
            let group = std::mem::take(&mut self.renames.track_rename_group);
            let renamed_id = self.tracks.get(idx).map(|t| t.id);
            let targets: Vec<usize> = if renamed_id.is_some_and(|id| group.contains(&id)) {
                self.tracks
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| group.contains(&t.id))
                    .map(|(i, _)| i)
                    .collect()
            } else {
                vec![idx]
            };
            self.rename_tracks(&targets, &candidate);
        }
        if let Some(track_id) = clear_incoming_connections_for {
            // Every selected Bus the menu acts on.
            let bus_ids: Vec<u64> = self
                .tracks
                .iter()
                .position(|t| t.id == track_id)
                .map(|idx| self.menu_targets(idx))
                .unwrap_or_default()
                .into_iter()
                .filter(|&i| self.tracks[i].kind.is_bus_like())
                .map(|i| self.tracks[i].id)
                .collect();
            self.as_one_undo_step(|app| {
                for id in bus_ids {
                    app.clear_incoming_connections(id);
                }
            });
        }
        if let Some((idx, source, channel_label, channels)) = connect_input_action {
            self.connect_track_input(idx, &source, &channel_label, channels);
        }
        if let Some((idx, source, channels)) = connect_track_input_action {
            self.connect_track_source(idx, source, channels);
        }
        if let Some((idx, source)) = connect_new_rope_action {
            self.connect_track_via_new_rope(idx, source);
        }
        if let Some(idx) = disconnect_input_for {
            self.disconnect_track_input(idx);
        }
        if let Some((idx, arm)) = set_arm_action {
            self.set_track_arm(idx, arm);
        }
        if let Some((idx, db)) = set_input_gain {
            self.set_input_gain(idx, db);
        }
        if let Some(idx) = record_now_for {
            self.record_now(idx);
        }
        if let Some(id) = record_midi_now_for {
            self.record_midi_now(id);
        }
        if refresh_sources_requested {
            self.refresh_input_sources();
        }
        if let Some(idx) = solo_clicked_idx {
            self.toggle_solo_exclusive(idx);
        }
        if let Some((dragged_id, slot)) = track_drop {
            if self.drop_tracks(dragged_id, slot) {
                ctx.request_repaint();
            }
        }
        if let Some((action, ids)) = group_action {
            self.apply_group_action(action, &ids);
        }
        if let Some(parent) = add_automation_for {
            self.add_automation_for(parent, true);
        }
        if let Some(idx) = frozen_refused {
            self.refuse_if_frozen(idx);
        }
        if let Some((ids, action)) = freeze_action {
            self.apply_freeze_action(&ids, action);
        }
        if let Some(idx) = open_and_focus {
            // Opening a synth leaves the Tracks pane: drop the clip cursor.
            self.loaded_clip = None;
            self.focus_track(idx);
            if let Some(c) = self
                .tracks
                .get(idx)
                .filter(|c| c.kind == crate::TrackKind::Bus)
            {
                self.open_editor(crate::editor_window::EditorWindow::Bus(c.id));
            } else if let Some(c) = self.tracks.get(idx) {
                if !matches!(c.slot, InstrumentSlot::Empty) {
                    self.open_editor(crate::editor_window::EditorWindow::Instrument(c.id));
                }
            }
            if let Some(c) = self.tracks.get(idx) {
                if !matches!(c.slot, InstrumentSlot::Empty) {
                    focus_viewport = Some(c.editor_viewport_id());
                }
            }
        }
        if let Some(tab) = browser_tab {
            self.left_tab = tab;
        }
        if let Some((sel, mods)) = clip_click {
            self.click_clip(sel, mods);
        }
        if let Some(b) = box_select {
            self.box_select_clips(&b.track_ids, b.with_row, b.beats.0, b.beats.1, b.adds);
        }
        if let Some((idx, mods)) = click_track_idx {
            self.click_track(idx, mods);
        } else if let Some(idx) = focus_track_idx {
            self.focus_track(idx);
        }
        if let Some((idx, beat)) = place_new_midi_at {
            open_piano_roll_for = Some((self.add_midi_clip_at(idx, beat), None));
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
        self.apply_tempo_row_output(tempo, effective_snap);
        if let Some((midi_id, from)) = open_piano_roll_for {
            self.open_midi_clip_piano_roll(midi_id, from);
        }
        if let Some((track_idx, kind, instance_id)) = remove_instance {
            self.remove_clip_instance(&LaneOwner::Track(track_idx), kind, instance_id);
        }
        if clear_clip_selection {
            self.clip_selection.clear();
        }
        if eraser_suppressed {
            self.suppress_eraser();
        }
        for hit in eraser_hits {
            match hit {
                EraserHit::Instance {
                    owner,
                    kind,
                    instance_id,
                } => {
                    self.erase_instance(&owner, kind, instance_id);
                }
                EraserHit::Point { clip_id, point_id } => {
                    self.erase_automation_point(clip_id, point_id)
                }
            }
        }
        if clip_menu.is_some() {
            self.dialogs.clip_menu = clip_menu;
        }
        if lane_menu.is_some() {
            self.dialogs.lane_menu = lane_menu;
        }
        self.draw_clip_menu(ctx);
        self.draw_lane_menu(ctx, effective_snap);
        if let Some((track_idx, pick)) = set_track_color {
            let color = pick.as_override();
            let targets: Vec<usize> = self
                .menu_targets(track_idx)
                .into_iter()
                .filter(|&i| self.tracks[i].color_override != color)
                .collect();
            if !targets.is_empty() {
                self.as_one_undo_step(|app| {
                    for idx in targets {
                        app.set_track_color(idx, color);
                    }
                });
            }
        }
        if clip_resize_begun {
            self.push_app_undo();
        }
        if let Some((track_id, edit)) = fade_edit {
            self.apply_sample_fade_edit(track_id, edit);
        }
        if let Some((track_id, edit)) = gain_edit {
            self.apply_sample_gain_edit(track_id, edit);
        }
        if fade_status.is_some() {
            self.status_message = fade_status;
        }
        if let Some(edit) = automation_point_edit {
            self.apply_automation_point_edit(edit);
        }
        if let Some((track_idx, new_id, copy)) = duplicate_to_create {
            self.finish_duplicate_clip_instance(&LaneOwner::Track(track_idx), new_id, copy);
        }
        if let Some(pressed) = duplicate_set_to_create {
            // A refused copy (a frozen member) leaves the drag on the pressed clip itself, so
            // the drop is the refused set move.
            let carried = self
                .duplicate_selection_for_drag(pressed)
                .unwrap_or(pressed.instance_id);
            if let Some(DragPayload::Instance { instance_id, .. }) = &mut self.dragging {
                *instance_id = carried;
            }
        }
        if let Some(clip_id) = open_automation_editor_for {
            // Only one auto-focused editor at a time; other editors are left
            // as they were.
            self.open_editor(crate::editor_window::EditorWindow::Automation(clip_id));
        }
        self.tracks_view.selected_clip_rect = selected_clip_rect;
        if let Some((clip_ref, name, anchor)) = start_rename_clip {
            self.start_clip_rename(clip_ref, name, Some(anchor));
        }
        focus_viewport
    }
}

/// A sample clip has no editor, so its menu offers no Open.
fn clip_menu_has_open(kind: ClipKind) -> bool {
    kind != ClipKind::Sample
}

/// What the placed clip's menu was asked.
enum ClipMenuPick {
    Open,
    Rename,
    BringToFront,
    ToggleStretch,
    HalveTempo,
    DoubleTempo,
    DetectTempo,
    Remove,
}

impl SlimphonicApp {
    /// The placed clip's menu while `clip_menu` is set: Open (the clip's
    /// own editor), Rename (the library clip, every placement follows)
    /// and Remove (this placement). A press outside it or Escape closes
    /// it; so does its placement going away.
    fn draw_clip_menu(&mut self, ctx: &egui::Context) {
        let Some(menu) = self.dialogs.clip_menu.clone() else {
            return;
        };
        let track_idx = menu.owner.track_idx();
        let still_there =
            match menu.owner {
                LaneOwner::Track(idx) => self
                    .tracks
                    .get(idx)
                    .is_some_and(|t| t.placed_clip(menu.kind, menu.instance_id) == Some(menu.clip)),
                LaneOwner::TempoRow => self.tempo_row.instances.iter().any(|c| {
                    c.id == menu.instance_id && ClipRef::Automation(c.clip_id) == menu.clip
                }),
                LaneOwner::MidiLane { .. } => false,
            };
        if !still_there {
            self.dialogs.clip_menu = None;
            return;
        }
        let mut pick = None;
        // A sample clip's stretch: its state and its sample's tempo.
        let stretch_state = match menu.clip {
            ClipRef::Sample(sample_id) => track_idx
                .and_then(|idx| self.tracks.get(idx))
                .and_then(|t| t.sample_instances.iter().find(|i| i.id == menu.instance_id))
                .zip(self.sample_library.iter().find(|c| c.id == sample_id))
                .map(|(inst, lib)| {
                    let on = inst.stretch == crate::clip_mix::ClipStretch::ToTempo;
                    let bars = lib.tempo_bpm.map(|bpm| {
                        crate::tempo_estimate::bars_at(
                            f64::from(lib.natural_length_secs),
                            f64::from(bpm),
                            f64::from(self.bar_beats()),
                        )
                    });
                    (on, lib.tempo_bpm, bars)
                }),
            _ => None,
        };
        let area = egui::Area::new(egui::Id::new("placed_clip_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(menu.pos)
            .show(ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    crate::ui::widgets::apply_menu_style(ui.style_mut());
                    ui.set_min_width(110.0);
                    // not a pill: menu entry
                    if clip_menu_has_open(menu.kind) && ui.button("Open").clicked() {
                        pick = Some(ClipMenuPick::Open);
                    }
                    // not a pill: menu entry
                    if ui.button("Rename\u{2026}").clicked() {
                        pick = Some(ClipMenuPick::Rename);
                    }
                    // Only a sample clip has a stacking order that sounds.
                    // not a pill: menu entry
                    if menu.kind == ClipKind::Sample && ui.button("Bring to front").clicked() {
                        pick = Some(ClipMenuPick::BringToFront);
                    }
                    if let Some((on, tempo, bars)) = stretch_state {
                        ui.separator();
                        let toggle = ui
                            .add_enabled(
                                tempo.is_some() || on,
                                // not a pill: menu entry
                                egui::Button::new("Stretch to song tempo").selected(on),
                            )
                            .on_disabled_hover_text("No tempo known for this sample");
                        if toggle.clicked() {
                            pick = Some(ClipMenuPick::ToggleStretch);
                        }
                        ui.label(match (tempo, bars) {
                            (Some(bpm), Some(bars)) => {
                                format!("Sample tempo: {bpm:.1} BPM \u{b7} {bars:.3} bars")
                            }
                            _ => "Sample tempo: unknown".to_string(),
                        });
                        // not a pill: menu entry
                        if ui
                            .add_enabled(tempo.is_some(), egui::Button::new("Halve tempo"))
                            .clicked()
                        {
                            pick = Some(ClipMenuPick::HalveTempo);
                        }
                        // not a pill: menu entry
                        if ui
                            .add_enabled(tempo.is_some(), egui::Button::new("Double tempo"))
                            .clicked()
                        {
                            pick = Some(ClipMenuPick::DoubleTempo);
                        }
                        // not a pill: menu entry
                        if ui.button("Detect tempo").clicked() {
                            pick = Some(ClipMenuPick::DetectTempo);
                        }
                        ui.separator();
                    }
                    // not a pill: menu entry
                    if ui.button("Remove").clicked() {
                        pick = Some(ClipMenuPick::Remove);
                    }
                });
            });
        if pick.is_some() || menu_dismissed(ctx, area.response.rect) {
            self.dialogs.clip_menu = None;
        }
        match pick {
            Some(ClipMenuPick::Open) => match menu.clip {
                ClipRef::Midi(id) => {
                    let from = track_idx
                        .and_then(|idx| self.tracks.get(idx))
                        .map(|t| (t.id, menu.instance_id));
                    self.open_midi_clip_piano_roll(id, from)
                }
                // The menu never offers Open on a sample clip.
                ClipRef::Sample(_) => {}
                ClipRef::Automation(id) => {
                    self.open_editor(crate::editor_window::EditorWindow::Automation(id));
                }
            },
            Some(ClipMenuPick::Rename) => {
                let name = self.clip_libraries().name(menu.clip).unwrap_or_default();
                self.start_clip_rename(menu.clip, name, Some(menu.rect));
            }
            Some(ClipMenuPick::BringToFront) => {
                if let Some(idx) = track_idx {
                    self.bring_sample_instance_to_front(idx, menu.instance_id);
                }
            }
            Some(ClipMenuPick::ToggleStretch) => {
                if let Some(idx) = track_idx {
                    self.toggle_stretch_to_tempo(idx, menu.instance_id);
                }
            }
            Some(pick @ (ClipMenuPick::HalveTempo | ClipMenuPick::DoubleTempo)) => {
                if let ClipRef::Sample(id) = menu.clip {
                    let factor = if matches!(pick, ClipMenuPick::HalveTempo) {
                        0.5
                    } else {
                        2.0
                    };
                    self.scale_sample_tempo(id, factor);
                }
            }
            Some(ClipMenuPick::DetectTempo) => {
                if let ClipRef::Sample(id) = menu.clip {
                    self.detect_sample_tempo(id);
                }
            }
            Some(ClipMenuPick::Remove) => {
                self.remove_clip_instance(&menu.owner, menu.kind, menu.instance_id);
                self.prune_clip_selection();
            }
            None => {}
        }
    }

    /// The Automation lane's menu while `lane_menu` is set: "New LFO-macher"
    /// places a default one where the lane was clicked (snapped like a drop).
    fn draw_lane_menu(&mut self, ctx: &egui::Context, effective_snap: bool) {
        let Some(menu) = self.dialogs.lane_menu.clone() else {
            return;
        };
        if self.tracks.get(menu.track_idx).map(|t| t.kind) != Some(crate::TrackKind::Automation) {
            self.dialogs.lane_menu = None;
            return;
        }
        let mut picked = false;
        let area = egui::Area::new(egui::Id::new("automation_lane_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(menu.pos)
            .show(ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    crate::ui::widgets::apply_menu_style(ui.style_mut());
                    ui.set_min_width(110.0);
                    // not a pill: menu entry
                    picked = ui.button("New LFO-macher").clicked();
                });
            });
        if picked || menu_dismissed(ctx, area.response.rect) {
            self.dialogs.lane_menu = None;
        }
        if picked {
            let snapped =
                crate::clip_placement::snapped_place(menu.beat, self.snap_grid(), effective_snap);
            self.add_lfo_macher_at(menu.track_idx, snapped);
        }
    }

    /// A dragged placement of a selected set let go over any lane (a track's or the tempo row's)
    /// at `beat`: the whole set moves in time, on its own lanes, as one undo step (joining the
    /// copy a Ctrl+drag made at the press). Returns whether it was one.
    pub(crate) fn drop_clip_set(
        &mut self,
        kind: ClipKind,
        source: &LaneOwner,
        instance_id: u64,
        grab_offset_beats: f32,
        beat: f32,
        effective_snap: bool,
    ) -> bool {
        let Some(plan) = self.dragged_clip_set(kind, source, instance_id, grab_offset_beats) else {
            return false;
        };
        let delta = plan.delta(beat, self.snap_grid(), effective_snap);
        let move_set = |app: &mut Self| app.move_clip_set(&plan, delta);
        if self.duplicating_instance.take() == Some((kind, instance_id)) {
            self.within_last_undo_step(move_set);
        } else {
            move_set(self);
        }
        true
    }

    /// A drop released on track `idx`'s row; `beat` is the (unsnapped)
    /// song beat under the pointer, on the lane's timeline.
    pub(crate) fn drop_on_track(
        &mut self,
        idx: usize,
        payload: DragPayload,
        beat: f32,
        effective_snap: bool,
    ) {
        // A set move is judged by its own members (`move_clip_set`), not the drop row.
        let is_set_move = match &payload {
            DragPayload::Instance {
                kind,
                source,
                instance_id,
                grab_offset_beats,
            } => self
                .dragged_clip_set(*kind, source, *instance_id, *grab_offset_beats)
                .is_some(),
            _ => false,
        };
        if !is_set_move && self.refuse_if_frozen(idx) {
            return;
        }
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
                        |inst: &SampleClipInstance| {
                            inst.length_beats(&self.sample_library, &self.song_map())
                        },
                    ) {
                        self.replace_sample_instance_content(idx, instance_id, &path);
                    } else {
                        let snapped = crate::clip_placement::snapped_place(
                            beat,
                            self.snap_grid(),
                            effective_snap,
                        );
                        // A dropped clip loads the cursor, same as clicking one.
                        if let Some(sample_id) = self.create_sample_instance(idx, &path, snapped) {
                            self.loaded_clip = Some(crate::app_clips::LoadedClip::new(
                                ClipRef::Sample(sample_id),
                            ));
                        }
                    }
                } else if let Some(track) = self.tracks.get(idx) {
                    // `row_drop_target` never offers this; a sample belongs
                    // on a Samples or Recording track.
                    self.status_message = Some(format!(
                        "{} isn't a Samples track: drop samples on a Samples track's lane.",
                        track.name
                    ));
                }
            }
            DragPayload::Instance {
                kind,
                source,
                instance_id,
                grab_offset_beats,
            } => {
                // A placement of a selected set moves the whole set in time.
                if self.drop_clip_set(
                    kind,
                    &source,
                    instance_id,
                    grab_offset_beats,
                    beat,
                    effective_snap,
                ) {
                    return;
                }
                // A drag never crosses owners of different kinds; every row is a track.
                if !source.drag_may_cross_to(&LaneOwner::Track(idx)) {
                    return;
                }
                let Some(source_track_idx) = source.track_idx() else {
                    return;
                };
                let dragged_sel = self.tracks.get(source_track_idx).map(|t| {
                    crate::app_clips::SelectedClipInstance::on_track(t.id, kind, instance_id)
                });
                let beat = beat - grab_offset_beats;
                let move_it = |app: &mut Self| match kind {
                    ClipKind::Midi => app.move_midi_instance(
                        source_track_idx,
                        instance_id,
                        idx,
                        beat,
                        effective_snap,
                    ),
                    ClipKind::Sample => app.move_sample_instance(
                        source_track_idx,
                        instance_id,
                        idx,
                        beat,
                        effective_snap,
                    ),
                    ClipKind::Automation => app.move_automation_instance(
                        &source,
                        instance_id,
                        &LaneOwner::Track(idx),
                        beat,
                        effective_snap,
                    ),
                };
                // A Ctrl+drag's copy checkpointed at the press: one step.
                if self.duplicating_instance.take() == Some((kind, instance_id)) {
                    self.within_last_undo_step(move_it);
                } else {
                    move_it(self);
                }
                // Dragging a clip outside the selection makes it the selection.
                if let (Some(sel), Some(track)) = (dragged_sel, self.tracks.get(idx)) {
                    if !self.clip_selection.is_empty() && !self.clip_selection.contains(&sel) {
                        self.clip_selection
                            .single(crate::app_clips::SelectedClipInstance {
                                owner: crate::app_clips::SelectionOwner::Track(track.id),
                                ..sel
                            });
                    }
                }
            }
            DragPayload::MidiFromLibrary(midi_id) => {
                let snapped =
                    crate::clip_placement::snapped_place(beat, self.snap_grid(), effective_snap);
                self.create_midi_instance(idx, midi_id, snapped);
                // Same "loads the cursor" convenience as a fresh
                // sample drop above — see `loaded_clip`.
                self.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(midi_id)));
            }
            // Imported and placed, one undo step; its piano roll stays closed.
            DragPayload::MidiFile(path) => {
                let takes_midi = self.tracks.get(idx).is_some_and(|t| {
                    crate::track_hierarchy::accepts_midi_clips(&self.tracks, t.id)
                });
                if !takes_midi {
                    self.refuse_midi_file_drop(idx);
                    return;
                }
                let snapped =
                    crate::clip_placement::snapped_place(beat, self.snap_grid(), effective_snap);
                match self.drop_midi_file(idx, &path, snapped) {
                    Ok(midi_id) => {
                        self.loaded_clip =
                            Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(midi_id)))
                    }
                    Err(e) => self.status_message = Some(e),
                }
            }
            // The editor stays closed: a drop only places, a double-click opens.
            DragPayload::NewGenerator(kind) => {
                let snapped =
                    crate::clip_placement::snapped_place(beat, self.snap_grid(), effective_snap);
                let midi_id = self.as_one_undo_step(|app| {
                    let id = app.create_generator_clip(kind, app.generator_init());
                    app.create_midi_instance(idx, id, snapped);
                    id
                });
                self.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(midi_id)));
            }
            // The editor stays closed here too.
            DragPayload::NewLfoMacher => {
                let snapped =
                    crate::clip_placement::snapped_place(beat, self.snap_grid(), effective_snap);
                self.add_lfo_macher_at(idx, snapped);
            }
            DragPayload::AutomationFromLibrary(clip_id) => {
                if !self.clip_fits(ClipRef::Automation(clip_id), &LaneOwner::Track(idx)) {
                    return;
                }
                let snapped =
                    crate::clip_placement::snapped_place(beat, self.snap_grid(), effective_snap);
                self.push_app_undo();
                self.create_automation_instance(idx, clip_id, snapped);
                self.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Automation(
                    clip_id,
                )));
            }
            // An instrument plugin becomes the track's instrument; an
            // effect selects the track and appends to its chain.
            DragPayload::Plugin(plugin) => match &plugin {
                // On a Group: a new Instrument track inside it plays it.
                plugin
                    if plugin.is_instrument()
                        && self.tracks.get(idx).map(|t| t.kind)
                            == Some(crate::TrackKind::Group) =>
                {
                    let group = self.tracks[idx].id;
                    self.add_instrument_into_group(group, &plugin.source(), plugin.name());
                }
                plugin if plugin.is_instrument() => {
                    self.change_instrument_to_plugin(idx, &plugin.source(), plugin.name());
                }
                _ => {
                    self.select_track(idx);
                    if let Some(track) = self.tracks.get(idx).map(|c| c.track.clone()) {
                        self.add_effect_to_chain(&track.effects, &plugin);
                    }
                }
            },
            // Needs the live modifiers: `apply_tracks_pane_actions` resolves it.
            DragPayload::EffectSlot { .. } => {}
            // A routing connection only means anything on a mixer dot.
            DragPayload::RouteConnection { .. } => {}
            // Resolved over all rows at once (`track_drop`).
            DragPayload::TrackReorder { .. } => {}
        }
    }

    /// A `.mid` file released on track `idx`, which takes no MIDI clips:
    /// nothing changes, the status bar says why.
    pub(crate) fn refuse_midi_file_drop(&mut self, idx: usize) {
        if let Some(track) = self.tracks.get(idx) {
            self.status_message = Some(format!(
                "{} takes no MIDI clips: drop a MIDI file on an Instrument or Group track's lane.",
                track.name
            ));
        }
    }

    /// A drop released below the last track: creates the track `drop`
    /// names, as one undo step, then lands `payload` on it exactly as a
    /// drop on that track's own lane would at `beat` (a clip already
    /// placed moves there; a Ctrl+drag's copy joins its press's undo
    /// step). A sample that fails to load takes its new track away again.
    pub(crate) fn drop_below_tracks(
        &mut self,
        drop: NewTrackDrop,
        payload: DragPayload,
        beat: f32,
        effective_snap: bool,
    ) {
        // A tempo clip never makes an Automation track.
        if let DragPayload::AutomationFromLibrary(id) = &payload {
            if !self.clip_fits(ClipRef::Automation(*id), &LaneOwner::Track(0)) {
                return;
            }
        }
        let mut continues_duplicate = false;
        if let DragPayload::Instance {
            kind,
            source,
            instance_id,
            ..
        } = payload
        {
            let Some(source_track_idx) = source.track_idx() else {
                return;
            };
            // Never a new track without a clip to move onto it.
            let exists = self
                .tracks
                .get(source_track_idx)
                .and_then(|t| t.clip_instance_copy(kind, instance_id))
                .is_some();
            if !exists {
                return;
            }
            // A set moves in time only: a drop below the tracks cancels it.
            if self
                .dragged_clip_set(kind, &source, instance_id, 0.0)
                .is_some()
            {
                return;
            }
            continues_duplicate = self.duplicating_instance == Some((kind, instance_id));
        }
        let undo_depth = self.app_undo_stack.len();
        let create_and_drop = |app: &mut Self| {
            let idx = match (drop, &payload) {
                (NewTrackDrop::Instrument, DragPayload::Plugin(plugin))
                    if plugin.is_instrument() =>
                {
                    app.add_track_with_plugin(&plugin.source(), plugin.name());
                    return true;
                }
                (NewTrackDrop::SamplerWithSample, DragPayload::Wav(path)) => {
                    app.add_instrument_track_with_sample(path);
                    return true;
                }
                (
                    NewTrackDrop::SamplesTrackWithClip,
                    DragPayload::Wav(_)
                    | DragPayload::Instance {
                        kind: ClipKind::Sample,
                        ..
                    },
                ) => app.add_track(InstrumentKind::Sample),
                (
                    NewTrackDrop::EmptyInstrumentWithClip,
                    DragPayload::MidiFromLibrary(_)
                    | DragPayload::MidiFile(_)
                    | DragPayload::NewGenerator(_)
                    | DragPayload::Instance {
                        kind: ClipKind::Midi,
                        ..
                    },
                ) => app.add_empty_instrument_track(),
                (
                    NewTrackDrop::AutomationWithClip,
                    DragPayload::AutomationFromLibrary(_)
                    | DragPayload::NewLfoMacher
                    | DragPayload::Instance {
                        kind: ClipKind::Automation,
                        ..
                    },
                ) => app.add_automation_track(),
                // `below_tracks_drop` never pairs anything else.
                _ => return false,
            };
            app.drop_on_track(idx, payload, beat, effective_snap);
            app.tracks.get(idx).is_some_and(|t| {
                !(t.sample_instances.is_empty()
                    && t.midi_instances.is_empty()
                    && t.automation_instances.is_empty())
            })
        };
        let placed = if continues_duplicate {
            self.within_last_undo_step(create_and_drop)
        } else {
            self.as_one_undo_step(create_and_drop)
        };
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
mod clip_menu_tests {
    use super::*;

    #[test]
    fn the_clip_menu_has_no_open_for_a_sample_clip() {
        assert!(!clip_menu_has_open(ClipKind::Sample));
        assert!(clip_menu_has_open(ClipKind::Midi));
        assert!(clip_menu_has_open(ClipKind::Automation));
    }
}

#[cfg(test)]
pub(super) mod drop_below_tracks_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::clip_placement::{Placement, PlacementLength};
    use crate::{bundled_triadic_synth_path, TrackKind, BUNDLED_TRIADIC_SYNTH_ID};

    fn app() -> SlimphonicApp {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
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
    fn a_sample_on_the_empty_headers_makes_an_instrument_track_whose_sampler_holds_it() {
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
        assert!(matches!(track.slot, InstrumentSlot::Plugin(_)));
        assert!(track.sample_instances.is_empty(), "nothing on the lane");
        undo_removes_it(&mut app, idx);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_dropped_template_places_a_new_generator_clip_as_one_closed_undo_step() {
        let kind = crate::midi_generator::GeneratorKind::Schrittmacher;
        let mut app = app();
        // D with the Minor (Aeolian) scale: the Z key plays D4, the bottom row's note.
        app.computer_keys.keyboard.root = 2;
        app.computer_keys.keyboard.scale = crate::computer_keyboard::KeyboardScale::NaturalMinor;
        let idx = app.add_empty_instrument_track();
        let undo_depth = app.app_undo_stack.len();
        app.drop_on_track(idx, DragPayload::NewGenerator(kind), 6.1, true);
        assert_eq!(app.app_undo_stack.len(), undo_depth + 1, "one undo step");
        assert_eq!(app.midi_library.len(), 1);
        let clip = &app.midi_library[0];
        let Some(crate::midi_generator::Generator::Schrittmacher(sm)) = &clip.generator else {
            panic!("a generator clip");
        };
        let notes: Vec<u8> = sm.rows.iter().rev().map(|r| r.note).collect();
        assert_eq!(
            notes,
            [62, 64, 65, 67, 69, 70, 72, 74],
            "the DAW's root and scale"
        );
        assert_eq!(clip.name, "Schrittmacher 1");
        assert!(!clip.show_piano_roll, "a drop places, it does not open");
        let track = &app.tracks[idx];
        assert_eq!(track.midi_instances.len(), 1);
        assert_eq!(track.midi_instances[0].midi_id, clip.id);
        assert_eq!(track.midi_instances[0].start_beat, 6.0);
        assert_eq!(
            app.loaded_clip.as_ref().map(|l| l.clip),
            Some(ClipRef::Midi(clip.id))
        );
        assert_eq!(
            app.dragged_midi_name(&DragPayload::NewGenerator(kind)),
            "Schrittmacher"
        );
        app.undo();
        assert!(app.midi_library.is_empty(), "the clip goes with the undo");
        assert!(app.tracks[idx].midi_instances.is_empty());
    }

    /// A two-note `.mid` file in the temp dir.
    pub(in crate::ui::tracks) fn temp_midi_file(name: &str) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("slimphonic_test_{name}_{}.mid", std::process::id()));
        let note = |note, start_beat| crate::midi_file::SmfNote {
            note,
            start_beat,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Vec::new(),
        };
        crate::midi_file::write_smf(
            &path,
            &[note(60, 0.0), note(64, 1.0)],
            120.0,
            crate::time_signature::TimeSignature::COMMON,
            None,
        )
        .expect("writes");
        path
    }

    /// A `.mid` file dropped on an Instrument lane, or a Group's holding an
    /// instrument, becomes a library clip named after the file and an
    /// instance at the snapped beat, its piano roll closed, as one undo
    /// step; one undo takes both away.
    #[test]
    fn a_dropped_midi_file_is_imported_and_placed_as_one_undo_step() {
        let path = temp_midi_file("dropped");
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        let mut app = app();
        let idx = app.add_empty_instrument_track();
        let member = app.add_empty_instrument_track();
        let group = app.group_tracks(&[app.tracks[member].id]).unwrap();
        let group_idx = app.tracks.iter().position(|t| t.id == group).unwrap();
        for (idx, beat, expected) in [(idx, 6.1, 6.0), (group_idx, 2.9, 2.75)] {
            let undo_depth = app.app_undo_stack.len();
            let clips = app.midi_library.len();
            app.drop_on_track(idx, DragPayload::MidiFile(path.clone()), beat, true);
            assert_eq!(app.app_undo_stack.len(), undo_depth + 1, "one undo step");
            assert_eq!(app.midi_library.len(), clips + 1);
            let clip = app.midi_library.last().unwrap();
            assert!(clip.name.starts_with(&stem), "{}", clip.name);
            assert_eq!(clip.notes.len(), 2);
            assert!(!clip.show_piano_roll, "a drop places, it does not open");
            let track = &app.tracks[idx];
            assert_eq!(track.midi_instances.len(), 1);
            assert_eq!(track.midi_instances[0].midi_id, clip.id);
            assert_eq!(track.midi_instances[0].start_beat, expected);
            assert_eq!(
                app.loaded_clip.as_ref().map(|l| l.clip),
                Some(ClipRef::Midi(clip.id))
            );
            app.undo();
            assert_eq!(app.midi_library.len(), clips, "the clip goes with the undo");
            assert!(app.tracks[idx].midi_instances.is_empty());
        }
        std::fs::remove_file(&path).ok();
    }

    /// A file that isn't a MIDI file: reported, nothing made, no undo step.
    #[test]
    fn a_dropped_unreadable_midi_file_reports_and_changes_nothing() {
        let path = std::env::temp_dir().join(format!(
            "slimphonic_test_not_midi_{}.mid",
            std::process::id()
        ));
        std::fs::write(&path, b"not a MIDI file at all").unwrap();
        let mut app = app();
        let idx = app.add_empty_instrument_track();
        let undo_depth = app.app_undo_stack.len();
        app.drop_on_track(idx, DragPayload::MidiFile(path.clone()), 4.0, true);
        let msg = app.status_message.clone().unwrap_or_default();
        assert!(msg.starts_with("Failed to load"), "{msg}");
        assert!(app.midi_library.is_empty());
        assert!(app.tracks[idx].midi_instances.is_empty());
        assert_eq!(app.app_undo_stack.len(), undo_depth);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_template_on_the_empty_lanes_makes_an_instrument_track_with_a_generator_clip() {
        let mut app = app();
        let idx = drop_as_one_step(
            &mut app,
            NewTrackDrop::EmptyInstrumentWithClip,
            DragPayload::NewGenerator(crate::midi_generator::GeneratorKind::Schrittmacher),
            2.0,
            true,
        );
        assert_eq!(app.tracks[idx].midi_instances.len(), 1);
        assert!(app.midi_library[0].generator.is_some());
        undo_removes_it(&mut app, idx);
        assert!(app.midi_library.is_empty());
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
        assert_eq!(track.automation_instances[0].start_beat, 2.25);
        undo_removes_it(&mut app, idx);
    }

    #[test]
    fn a_tempo_clip_on_the_empty_lanes_makes_no_track() {
        let mut app = app();
        let clip_id = app.create_automation_clip(4.0);
        app.automation_library[0].domain = crate::automation::ClipDomain::Tempo;
        let tracks = app.tracks.len();
        app.drop_below_tracks(
            NewTrackDrop::AutomationWithClip,
            DragPayload::AutomationFromLibrary(clip_id),
            2.4,
            true,
        );
        assert_eq!(app.tracks.len(), tracks);
        assert!(app.status_message.unwrap().contains("tempo row"));
    }

    #[test]
    fn the_lfo_macher_template_on_the_empty_lanes_makes_an_automation_track_with_one_placed() {
        let mut app = app();
        let idx = drop_as_one_step(
            &mut app,
            NewTrackDrop::AutomationWithClip,
            DragPayload::NewLfoMacher,
            2.4,
            true,
        );
        let track = &app.tracks[idx];
        assert_eq!(track.kind, TrackKind::Automation);
        assert_eq!(track.automation_instances.len(), 1);
        assert_eq!(track.automation_instances[0].start_beat, 2.25);
        let clip = &app.automation_library[0];
        assert!(clip.is_generated() && !clip.show_editor);
        undo_removes_it(&mut app, idx);
    }

    #[test]
    fn a_dropped_lfo_macher_template_places_a_generated_clip_as_one_closed_undo_step() {
        let mut app = app();
        let idx = app.add_automation_track();
        let undo_depth = app.app_undo_stack.len();
        app.drop_on_track(idx, DragPayload::NewLfoMacher, 6.1, true);
        assert_eq!(app.app_undo_stack.len(), undo_depth + 1, "one undo step");
        assert_eq!(app.automation_library.len(), 1);
        let clip = &app.automation_library[0];
        assert_eq!(clip.name, "LFO-macher 1");
        assert_eq!(clip.generator(), Some(&Default::default()));
        assert!(!clip.show_editor, "a drop places, it does not open");
        assert_eq!(app.tracks[idx].automation_instances[0].start_beat, 6.0);
        assert_eq!(
            app.loaded_clip.as_ref().map(|l| l.clip),
            Some(ClipRef::Automation(clip.id))
        );
        app.undo();
        assert!(app.automation_library.is_empty());
        assert!(app.tracks[idx].automation_instances.is_empty());
    }

    #[test]
    fn a_browser_automation_drop_on_a_track_is_one_undo_step() {
        let mut app = app();
        let idx = app.add_automation_track();
        let clip = app.create_automation_clip(4.0);
        let depth = app.app_undo_stack.len();
        app.drop_on_track(idx, DragPayload::AutomationFromLibrary(clip), 2.0, true);
        assert_eq!(app.tracks[idx].automation_instances.len(), 1);
        assert_eq!(app.app_undo_stack.len(), depth + 1, "one undo step");
        app.undo();
        assert!(app.tracks[idx].automation_instances.is_empty());
    }

    #[test]
    fn click_placing_a_loaded_automation_clip_is_one_undo_step() {
        let mut app = app();
        let idx = app.add_automation_track();
        let clip = app.create_automation_clip(4.0);
        let depth = app.app_undo_stack.len();
        let loaded = crate::app_clips::LoadedClip::new(ClipRef::Automation(clip));
        app.place_clip(idx, loaded, 2.0, true);
        assert_eq!(app.tracks[idx].automation_instances.len(), 1);
        assert_eq!(app.app_undo_stack.len(), depth + 1, "one undo step");
        app.undo();
        assert!(app.tracks[idx].automation_instances.is_empty());
    }

    #[test]
    fn a_refused_drop_makes_no_undo_step() {
        let mut app = app();
        let idx = app.add_automation_track();
        let clip = app.create_automation_clip(4.0);
        app.automation_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap()
            .domain = crate::automation::ClipDomain::Tempo;
        let depth = app.app_undo_stack.len();
        app.drop_on_track(idx, DragPayload::AutomationFromLibrary(clip), 2.0, true);
        let loaded = crate::app_clips::LoadedClip::new(ClipRef::Automation(clip));
        app.place_clip(idx, loaded, 2.0, true);
        assert!(app.tracks[idx].automation_instances.is_empty());
        assert_eq!(app.app_undo_stack.len(), depth, "no undo step");
    }

    #[test]
    fn the_lfo_macher_template_is_refused_on_any_other_kind_of_track() {
        let mut app = app();
        let idx = app.add_empty_instrument_track();
        app.drop_on_track(idx, DragPayload::NewLfoMacher, 0.0, true);
        assert!(app.automation_library.is_empty());
        assert!(app
            .status_message
            .as_deref()
            .unwrap()
            .contains("Automation track"));
        // And a track that is not an Automation track never lights up for it.
        for kind in [TrackKind::Instrument, TrackKind::Sample, TrackKind::Bus] {
            assert_eq!(
                super::super::track_accepts_clip_for_test(kind, true, &DragPayload::NewLfoMacher),
                Some(false),
                "{kind:?}"
            );
        }
        assert_eq!(
            super::super::track_accepts_clip_for_test(
                TrackKind::Automation,
                false,
                &DragPayload::NewLfoMacher
            ),
            Some(true)
        );
    }

    #[test]
    fn an_instrument_plugin_makes_an_instrument_track_with_it() {
        let mut app = app();
        let info = crate::clap_host::ClapPluginInfo {
            path: bundled_triadic_synth_path(),
            plugin_id: BUNDLED_TRIADIC_SYNTH_ID.into(),
            name: "Slim Triadic Synth".into(),
            vendor: String::new(),
            features: vec!["instrument".into()],
            ..Default::default()
        };
        let idx = drop_as_one_step(
            &mut app,
            NewTrackDrop::Instrument,
            DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info))),
            0.0,
            true,
        );
        let track = &app.tracks[idx];
        assert_eq!(track.kind, TrackKind::Instrument);
        assert!(matches!(track.slot, InstrumentSlot::Plugin(_)));
        undo_removes_it(&mut app, idx);
    }

    /// A clip of `kind` placed on a track of its own at beat 1, trimmed and
    /// pinned like an edge-dragged one: `(its track, the instance id)`.
    fn placed_clip(app: &mut SlimphonicApp, kind: ClipKind, name: &str) -> (usize, u64) {
        let (idx, id) = match kind {
            ClipKind::Midi => {
                let idx = app.add_empty_instrument_track();
                let midi_id = app.create_midi_clip(Some(idx));
                app.create_midi_instance(idx, midi_id, 1.0);
                (idx, app.tracks[idx].midi_instances[0].id)
            }
            ClipKind::Sample => {
                let idx = app.add_track(InstrumentKind::Sample);
                let path = temp_wav(name, 44100, 44100);
                app.create_sample_instance(idx, &path, 1.0);
                std::fs::remove_file(&path).ok();
                (idx, app.tracks[idx].sample_instances[0].id)
            }
            ClipKind::Automation => {
                let idx = app.add_automation_track();
                let clip_id = app.create_automation_clip(4.0);
                app.create_automation_instance(idx, clip_id, 1.0);
                (idx, app.tracks[idx].automation_instances[0].id)
            }
        };
        let placement = placement_of(app, idx, kind, id).expect("placed");
        let trimmed = Placement {
            trim_start: 0.5,
            length: PlacementLength::Pinned(1.5),
            ..placement
        };
        set_placement(app, idx, kind, id, trimmed);
        (idx, id)
    }

    fn placement_of(app: &SlimphonicApp, idx: usize, kind: ClipKind, id: u64) -> Option<Placement> {
        let track = app.tracks.get(idx)?;
        match kind {
            ClipKind::Midi => track
                .midi_instances
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.placement),
            ClipKind::Sample => track
                .sample_instances
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.placement),
            ClipKind::Automation => track
                .automation_instances
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.placement),
        }
    }

    fn set_placement(app: &mut SlimphonicApp, idx: usize, kind: ClipKind, id: u64, p: Placement) {
        let track = &mut app.tracks[idx];
        let slot = match kind {
            ClipKind::Midi => {
                &mut track
                    .midi_instances
                    .iter_mut()
                    .find(|c| c.id == id)
                    .unwrap()
                    .placement
            }
            ClipKind::Sample => {
                &mut track
                    .sample_instances
                    .iter_mut()
                    .find(|c| c.id == id)
                    .unwrap()
                    .placement
            }
            ClipKind::Automation => {
                &mut track
                    .automation_instances
                    .iter_mut()
                    .find(|c| c.id == id)
                    .unwrap()
                    .placement
            }
        };
        *slot = p;
    }

    /// Every placement on track `idx`, of any kind.
    fn instance_count(app: &SlimphonicApp, idx: usize) -> usize {
        let t = &app.tracks[idx];
        t.midi_instances.len() + t.sample_instances.len() + t.automation_instances.len()
    }

    const KINDS: [(ClipKind, TrackKind, NewTrackDrop); 3] = [
        (
            ClipKind::Midi,
            TrackKind::Instrument,
            NewTrackDrop::EmptyInstrumentWithClip,
        ),
        (
            ClipKind::Sample,
            TrackKind::Sample,
            NewTrackDrop::SamplesTrackWithClip,
        ),
        (
            ClipKind::Automation,
            TrackKind::Automation,
            NewTrackDrop::AutomationWithClip,
        ),
    ];

    /// A placed clip dragged onto the empty lanes moves to a new track of
    /// its kind at the snapped beat (grab offset kept), trim and length
    /// unchanged, as one undo step that puts it back.
    #[test]
    fn a_placed_clip_on_the_empty_lanes_moves_to_a_new_track_of_its_kind() {
        for (kind, track_kind, drop) in KINDS {
            let mut app = app();
            let (source, id) = placed_clip(&mut app, kind, "below_tracks_move");
            let before = placement_of(&app, source, kind, id).unwrap();
            let payload = DragPayload::Instance {
                kind,
                source: LaneOwner::Track(source),
                instance_id: id,
                grab_offset_beats: 0.5,
            };
            let idx = drop_as_one_step(&mut app, drop, payload, 6.8, true);
            assert_eq!(app.tracks[idx].kind, track_kind, "{kind:?}");
            if kind == ClipKind::Midi {
                assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
            }
            if kind == ClipKind::Automation {
                assert!(app.tracks[idx].automation_targets.is_empty());
            }
            assert_eq!(instance_count(&app, source), 0, "{kind:?}: moved away");
            assert_eq!(instance_count(&app, idx), 1, "{kind:?}");
            let moved = placement_of(&app, idx, kind, id).expect("same instance");
            // 6.8 - 0.5 = 6.3, snapped to the quarter grid.
            assert_eq!(moved.start_beat, 6.25, "{kind:?}");
            assert_eq!(moved.trim_start, before.trim_start, "{kind:?}");
            assert_eq!(moved.length, before.length, "{kind:?}");

            undo_removes_it(&mut app, idx);
            assert_eq!(
                placement_of(&app, source, kind, id),
                Some(before),
                "{kind:?}"
            );
        }
    }

    /// Alt (snap off) lands it on the exact beat.
    #[test]
    fn a_placed_clip_on_the_empty_lanes_unsnapped_keeps_the_exact_beat() {
        let mut app = app();
        let (source, id) = placed_clip(&mut app, ClipKind::Midi, "below_tracks_alt");
        let payload = DragPayload::Instance {
            kind: ClipKind::Midi,
            source: LaneOwner::Track(source),
            instance_id: id,
            grab_offset_beats: 0.5,
        };
        let idx = drop_as_one_step(
            &mut app,
            NewTrackDrop::EmptyInstrumentWithClip,
            payload,
            6.8,
            false,
        );
        let moved = placement_of(&app, idx, ClipKind::Midi, id).unwrap();
        assert!((moved.start_beat - 6.3).abs() < 1e-5);
    }

    /// Ctrl+drag: the copy made at the press goes to the new track, the
    /// original stays, and press plus drop are one undo step.
    #[test]
    fn a_ctrl_dragged_copy_on_the_empty_lanes_leaves_the_original_in_one_undo_step() {
        for (kind, track_kind, drop) in KINDS {
            let mut app = app();
            let (source, id) = placed_clip(&mut app, kind, "below_tracks_dup");
            let original = placement_of(&app, source, kind, id).unwrap();
            let tracks = app.tracks.len();
            let undo_depth = app.app_undo_stack.len();
            let copy_id = match kind {
                ClipKind::Midi => app.ids.next_midi_instance_id,
                ClipKind::Sample => app.ids.next_sample_instance_id,
                ClipKind::Automation => app.ids.next_automation_instance_id,
            };
            let copy = app.tracks[source].clip_instance_copy(kind, id).unwrap();
            app.finish_duplicate_clip_instance(&LaneOwner::Track(source), copy_id, copy);
            app.drop_below_tracks(
                drop,
                DragPayload::Instance {
                    kind,
                    source: LaneOwner::Track(source),
                    instance_id: copy_id,
                    grab_offset_beats: 0.0,
                },
                8.1,
                true,
            );
            assert_eq!(app.tracks.len(), tracks + 1, "{kind:?}");
            assert_eq!(
                app.app_undo_stack.len(),
                undo_depth + 1,
                "{kind:?}: one step"
            );
            let idx = tracks;
            assert_eq!(app.tracks[idx].kind, track_kind);
            assert_eq!(placement_of(&app, source, kind, id), Some(original));
            assert_eq!(instance_count(&app, source), 1, "{kind:?}: original stays");
            let moved = placement_of(&app, idx, kind, copy_id).expect("the copy moved");
            assert_eq!(moved.start_beat, 8.0);
            assert_eq!(moved.length, original.length);

            app.undo();
            assert_eq!(app.tracks.len(), tracks, "{kind:?}");
            assert_eq!(instance_count(&app, source), 1, "{kind:?}: no copy left");
        }
    }

    /// The same press-then-drop on an existing lane is one step too; a
    /// later plain move of the copy is its own step again.
    #[test]
    fn a_ctrl_dragged_copy_onto_a_lane_is_one_undo_step() {
        let mut app = app();
        let (source, id) = placed_clip(&mut app, ClipKind::Midi, "lane_dup");
        let undo_depth = app.app_undo_stack.len();
        let copy_id = app.ids.next_midi_instance_id;
        let copy = app.tracks[source]
            .clip_instance_copy(ClipKind::Midi, id)
            .unwrap();
        app.finish_duplicate_clip_instance(&LaneOwner::Track(source), copy_id, copy);
        let payload = DragPayload::Instance {
            kind: ClipKind::Midi,
            source: LaneOwner::Track(source),
            instance_id: copy_id,
            grab_offset_beats: 0.0,
        };
        app.drop_on_track(source, payload.clone(), 9.0, true);
        assert_eq!(app.app_undo_stack.len(), undo_depth + 1);
        assert_eq!(instance_count(&app, source), 2);
        app.drop_on_track(source, payload, 12.0, true);
        assert_eq!(app.app_undo_stack.len(), undo_depth + 2);
    }

    /// A placed clip that no longer exists creates no track.
    #[test]
    fn a_missing_placed_clip_creates_nothing() {
        let mut app = app();
        let undo_depth = app.app_undo_stack.len();
        app.drop_below_tracks(
            NewTrackDrop::EmptyInstrumentWithClip,
            DragPayload::Instance {
                kind: ClipKind::Midi,
                source: LaneOwner::Track(0),
                instance_id: 42,
                grab_offset_beats: 0.0,
            },
            0.0,
            true,
        );
        assert!(app.tracks.is_empty());
        assert_eq!(app.app_undo_stack.len(), undo_depth);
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

    /// The Ctrl+drag press (`clip_instance_copy` then
    /// `finish_duplicate_clip_instance`) followed by `drop`: returns the
    /// copy's id.
    fn press_ctrl_drag(app: &mut SlimphonicApp, source: usize, kind: ClipKind, id: u64) -> u64 {
        let copy_id = match kind {
            ClipKind::Midi => app.ids.next_midi_instance_id,
            ClipKind::Sample => app.ids.next_sample_instance_id,
            ClipKind::Automation => app.ids.next_automation_instance_id,
        };
        let copy = app.tracks[source].clip_instance_copy(kind, id).unwrap();
        app.finish_duplicate_clip_instance(&LaneOwner::Track(source), copy_id, copy);
        copy_id
    }

    fn instance_payload(source: usize, kind: ClipKind, id: u64) -> DragPayload {
        DragPayload::Instance {
            kind,
            source: LaneOwner::Track(source),
            instance_id: id,
            grab_offset_beats: 0.0,
        }
    }

    /// A clip of `kind`, trimmed and pinned (`placed_clip`), with a second
    /// track of its kind to drop on. `name` is the test's own temp wav name:
    /// tests run in parallel and a shared name races (one test's delete
    /// landed mid-decode in another, an empty instance list, seen once).
    fn trimmed_with_second_track(
        kind: ClipKind,
        name: &str,
    ) -> (SlimphonicApp, usize, u64, Placement, usize) {
        let mut app = app();
        let (source, id) = placed_clip(&mut app, kind, name);
        let original = placement_of(&app, source, kind, id).unwrap();
        assert_eq!(original.trim_start, 0.5);
        let other = match kind {
            ClipKind::Midi => app.add_empty_instrument_track(),
            ClipKind::Sample => app.add_track(InstrumentKind::Sample),
            ClipKind::Automation => app.add_automation_track(),
        };
        (app, source, id, original, other)
    }

    fn assert_exact_copy(
        app: &SlimphonicApp,
        kind: ClipKind,
        (source, id, original): (usize, u64, Placement),
        (target, copy_id, start): (usize, u64, f32),
    ) {
        assert_eq!(
            placement_of(app, source, kind, id),
            Some(original),
            "{kind:?}"
        );
        let copy = placement_of(app, target, kind, copy_id).expect("the copy");
        assert_eq!(copy.start_beat, start, "{kind:?}");
        assert_eq!(copy.trim_start, original.trim_start, "{kind:?}");
        assert_eq!(copy.length, original.length, "{kind:?}");
    }

    #[test]
    fn ctrl_drag_copy_keeps_trim_and_pinned_length_on_the_same_track() {
        for kind in [ClipKind::Midi, ClipKind::Sample, ClipKind::Automation] {
            let (mut app, source, id, original, _) =
                trimmed_with_second_track(kind, "ctrl_drag_exact_same_track");
            let copy_id = press_ctrl_drag(&mut app, source, kind, id);
            app.drop_on_track(source, instance_payload(source, kind, copy_id), 9.0, true);
            assert_exact_copy(&app, kind, (source, id, original), (source, copy_id, 9.0));
        }
    }

    #[test]
    fn ctrl_drag_copy_keeps_trim_and_pinned_length_on_another_track() {
        for kind in [ClipKind::Midi, ClipKind::Sample, ClipKind::Automation] {
            let (mut app, source, id, original, other) =
                trimmed_with_second_track(kind, "ctrl_drag_exact_other_track");
            let copy_id = press_ctrl_drag(&mut app, source, kind, id);
            app.drop_on_track(other, instance_payload(source, kind, copy_id), 9.0, true);
            assert_exact_copy(&app, kind, (source, id, original), (other, copy_id, 9.0));
        }
    }

    #[test]
    fn ctrl_drag_copy_keeps_trim_and_pinned_length_dropped_below_the_tracks() {
        for (kind, _, drop) in KINDS {
            let (mut app, source, id, original, _) =
                trimmed_with_second_track(kind, "ctrl_drag_exact_below");
            let tracks = app.tracks.len();
            let copy_id = press_ctrl_drag(&mut app, source, kind, id);
            app.drop_below_tracks(drop, instance_payload(source, kind, copy_id), 9.0, true);
            assert_eq!(app.tracks.len(), tracks + 1);
            assert_exact_copy(&app, kind, (source, id, original), (tracks, copy_id, 9.0));
        }
    }
}
