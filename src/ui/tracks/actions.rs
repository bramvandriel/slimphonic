//! The Tracks pane's deferred actions. The row loop holds a live
//! `self.tracks.iter_mut()` borrow, so anything needing the whole `&mut
//! self` (undo, adding/removing tracks, opening editors) is recorded here
//! during the loop and applied once afterwards (`StyleGuideAndTips.md`
//! section 16).

use crate::lane_owner::LaneOwner;
use eframe::egui;

use super::segment_rows::CutRow;
use super::{AutomationPointEdit, ColorPick, EraserHit, NewTrackDrop, PickedInstrument};
use crate::app_clips::ClipInstanceCopy;
use crate::audio_input::{InputChannels, InputSource};
use crate::ui::widgets::menu_dismissed;
use crate::ui::TimelineView;
use crate::{
    ArmState, ClipKind, ClipRef, DragPayload, HostedKind, InstrumentKind, InstrumentSlot,
    SlimphonicApp,
};

/// The id of a double-clicked clip and the visible part of its placement, main-window local.
type SeenClip = (u64, Option<egui::Rect>);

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

/// A finished Cut-tool gesture on the lanes.
pub(super) struct CutAction {
    /// The rows the line spans (a click: the one it landed on).
    pub rows: Vec<CutRow>,
    /// Where the cut falls, snapped when the snap rules say so.
    pub beat: f32,
    /// The right button: each cut clip loses its shorter part.
    pub drop_shorter: bool,
    /// The cut-repeat modifier: cut on every grid line after the beat too.
    pub repeat: bool,
}

/// Copies of the loaded clip to stamp on one lane: a click is one start, a Paint drag adds the
/// slots each frame reached.
pub(super) struct StampAction {
    pub track_idx: usize,
    pub loaded: crate::app_clips::LoadedClip,
    /// Exact starts (`clip_placement::stamped_start`, then the drag's slots).
    pub starts: Vec<f32>,
    /// A click is `Instant`; a Paint drag is `Begin` at its press, `Continue` after: one undo step.
    pub edge: crate::edit_history::GestureEdge,
}

#[derive(Default)]
pub(super) struct TracksPaneActions {
    /// A finished Cut-tool line.
    pub cut: Option<CutAction>,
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
    /// The sections lane's gestures.
    pub sections: Vec<super::SectionAction>,
    /// A drop released over a row: `(track_idx, lane rect, the clip drawn under the pointer)`.
    pub drop_target: Option<(usize, egui::Rect, Option<u64>)>,
    /// The track a hovering SoundFont would make its new track under.
    pub sound_gap: Option<u64>,
    pub new_track_slot: Option<PickedInstrument>,
    /// "Add Track below" on the track with this id: the new track lands right under it.
    pub add_track_below: Option<(u64, PickedInstrument)>,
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
    /// The clip to open and the placement (track id, instance) it was
    /// opened from, if any.
    pub open_piano_roll_for: Option<(u64, Option<(u64, SeenClip)>)>,
    /// The placed sample clip whose editor to open.
    pub open_sample_editor_for: Option<SeenClip>,
    pub place_new_midi_at: Option<(usize, f32)>,
    /// A click on empty lane space with a clip loaded into the cursor, or a frame of a Paint
    /// drag, stamps copies of it.
    pub stamp: Option<StampAction>,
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
    pub open_automation_editor_for: Option<SeenClip>,
    /// A lane edit to a library automation clip's points; applying it
    /// needs `push_app_undo`.
    pub automation_point_edit: Option<AutomationPointEdit>,
    /// A fade, gain or stretch drag began: one undo checkpoint for the whole drag.
    pub clip_resize_begun: bool,
    /// A frame of a clip edge trim: applied to the whole selection the clip belongs to.
    pub clip_trim: Option<crate::app_clips::ClipTrim>,
    /// A click-type fade gesture (double-click toggle, right-click reset) on the track
    /// with this id; applying it pushes its own undo step.
    pub fade_edit: Option<(u64, super::fade_handles::FadeEdit)>,
    /// The Status bar line of a fade being dragged ("Fade-in 120 ms").
    pub fade_status: Option<String>,
    /// A gain drag frame or right-click reset on the track with this id.
    pub gain_edit: Option<(u64, super::fade_handles::GainEdit)>,
    /// The eraser's press began on a handle or a heard clip on a layer: this sweep erases nothing.
    pub eraser_suppressed: bool,
    /// A click lit, or a right press darkened, a clip on a layer row: (track id, instance id,
    /// heard).
    pub clip_heard: Option<(u64, u64, bool)>,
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
    pub disconnect_input_for: Option<usize>,
    pub set_arm_action: Option<(usize, ArmState)>,
    /// The input dialog's Gain knob settled: the Recording track and the dB.
    pub set_input_gain: Option<(usize, f32)>,
    pub record_now_for: Option<usize>,
    /// The input dialog's "Stop recording": the main window's Stop.
    pub stop_recording_requested: bool,
    pub refresh_sources_requested: bool,
    /// A track drag released: `(dragged track id, where it lands)`.
    pub track_drop: Option<(u64, crate::track_hierarchy::DropSlot)>,
    /// A track menu's Group / Ungroup entry, on the menu's targets.
    pub group_action: Option<(crate::app_grouping::GroupAction, Vec<u64>)>,
    /// "Add Automation" on this track id.
    pub add_automation_for: Option<u64>,
    /// A SoundFont entry of a track's menu, on this track id.
    pub sound_font: Option<(u64, crate::soundfont::TrackEntry)>,
    /// A track menu's Freeze, Bake or Unfreeze entry (any of its variants), on the menu's targets.
    pub freeze_action: Option<(Vec<u64>, crate::app_freeze::FreezeAction)>,
    /// The Listen tool's primary press is down on a lane: the grid line it started from
    /// (`lane_listen`), reported every frame the button stays down.
    pub listen_press: Option<crate::app_listen::ListenPress>,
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
    /// The same triangle, for a track's layers (no undo step).
    pub toggle_layers: Option<u64>,
    /// Mute clicked on this track id: one undo step, then the flip.
    pub toggle_mute: Option<u64>,
    /// A Reference row's A/B button clicked: hear it, or the song when it was the lit one.
    pub toggle_ab: Option<u64>,
    /// Input pan / Input gain knob gestures this frame, one undo step per gesture.
    pub knob_steps: Vec<crate::app_undo::KnobStep>,
    /// Each drawn Automation track's name button, for its picker and hover text.
    pub target_names: Vec<(u64, egui::Response)>,
    /// An Automation track's target popup added or removed a target.
    pub automation_targets_edit: Option<(
        u64,
        crate::ui::automation_targets_ui::AutomationTargetsAction,
    )>,
}

impl SlimphonicApp {
    /// One undo step for a target added or removed; an add already present
    /// (or not allowed) or a remove of an absent target makes none. A remove names the
    /// target's place in the lane, so a waiting target goes too.
    pub(crate) fn apply_automation_targets_edit(
        &mut self,
        track_id: u64,
        action: crate::ui::automation_targets_ui::AutomationTargetsAction,
    ) {
        use crate::ui::automation_targets_ui::AutomationTargetsAction as A;
        let Some(lane) = self.tracks.iter().position(|t| t.id == track_id) else {
            return;
        };
        if self.refuse_lane_edit(lane) {
            return;
        }
        let track = &self.tracks[lane];
        let changes = match action {
            A::Add(id) => {
                !track.drives(id) && crate::track_hierarchy::target_allowed(track.linked_to, id)
            }
            A::Remove(at) => at < track.automation_targets.len(),
        };
        if !changes {
            return;
        }
        self.push_app_undo();
        match action {
            A::Add(id) => {
                if !self.add_automation_target(lane, id) {
                    self.cancel_pending_undo();
                }
            }
            A::Remove(at) => {
                self.tracks[lane].automation_targets.remove(at);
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
        self.tracks_view.loop_band = ruler.band;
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
        if let Some(band) = ruler.name_range {
            self.start_loop_area_name(Some(band));
        }
    }

    /// The Cut tool's line: every clip the beat is inside on the spanned rows, an unfolded
    /// track's layer rows each their own. Frozen tracks are left alone, the first one named on
    /// the Status bar; `cut_clips` skips the Lanes another installation holds.
    fn cut_on_lanes(&mut self, cut: CutAction) {
        let track_ids: Vec<u64> = cut.rows.iter().map(|(id, ..)| *id).collect();
        let frozen = |t: &crate::Track| t.is_frozen() && track_ids.contains(&t.id);
        if let Some(idx) = self.tracks.iter().position(frozen) {
            self.refuse_lane_edit(idx);
        }
        let mut hit = self.clips_in_beats(&track_ids, false, cut.beat, cut.beat);
        let track = |id: u64| self.tracks.iter().find(|t| t.id == id);
        hit.retain(|sel| {
            cut.rows.iter().any(|&(id, lane, _)| {
                sel.track_id() == Some(id)
                    && track(id).is_some_and(|t| lane.holds(t, sel.instance_id))
            })
        });
        let (grid, libs) = (self.snap_grid(), self.clip_libraries());
        let targets: Vec<_> = hit
            .into_iter()
            .map(|sel| {
                let end = sel.track_id().and_then(|id| {
                    let (start, len) = libs.span(
                        self.tracks.iter().find(|t| t.id == id)?,
                        sel.kind,
                        sel.instance_id,
                    )?;
                    Some(start + len)
                });
                match end.filter(|_| cut.repeat) {
                    Some(end) => (sel, crate::span_edit::repeat_cut_beats(end, cut.beat, grid)),
                    None => (sel, vec![cut.beat]),
                }
            })
            .collect();
        drop(libs);
        self.cut_clips(&targets, cut.drop_shorter && !cut.repeat);
    }

    /// Applies what the row loop recorded.
    pub(super) fn apply_tracks_pane_actions(
        &mut self,
        mut actions: TracksPaneActions,
        ctx: &egui::Context,
        view: TimelineView,
        pointer_pos: Option<egui::Pos2>,
        effective_snap: bool,
        os_files: Vec<std::path::PathBuf>,
    ) {
        // Files, dragged in-app or released from the OS, land through the one path.
        let from_os = !os_files.is_empty();
        let files = match (&self.dragging, from_os) {
            (_, true) => os_files,
            (
                Some(DragPayload::Wav(p) | DragPayload::MidiFile(p) | DragPayload::SoundFont(p)),
                _,
            ) => vec![p.clone()],
            _ => vec![],
        };
        if !files.is_empty() {
            let mut target = actions.take_drop_target(pointer_pos, view);
            // The Mixer's empty space takes a SoundFont as a new track.
            let on_mixer = matches!(self.dragging, Some(DragPayload::SoundFont(_)))
                && ctx.input(|i| i.pointer.any_released())
                && (self.tracks_view.mixer_free.zip(pointer_pos))
                    .is_some_and(|(rect, pos)| rect.contains(pos));
            // Only OS files go to the Browser: an in-app sample dragged back is no new import.
            let over_browser = (self.browser_selection.rect.zip(pointer_pos))
                .is_some_and(|(rect, pos)| rect.contains(pos));
            if from_os && over_browser {
                target = Some(super::os_drop::DropTarget::Browser);
            }
            if from_os || target.is_some() || on_mixer {
                self.dragging = None;
                self.land_files(
                    ctx,
                    files,
                    target.unwrap_or(super::os_drop::DropTarget::Elsewhere),
                );
            }
        }
        let TracksPaneActions {
            clear_clip_selection,
            eraser_hits,
            clip_menu,
            point_menu_opened: _,
            lane_menu,
            ruler,
            sections,
            drop_target,
            sound_gap: _,
            new_track_slot,
            add_track_below,
            drop_below_tracks,
            open_and_focus,
            focus_track_idx,
            click_track_idx,
            clip_click,
            box_select,
            cut,
            right_click_idx,
            mut open_piano_roll_for,
            open_sample_editor_for,
            place_new_midi_at,
            stamp,
            browser_tab,
            place_new_automation_at,
            tempo,
            remove_instance,
            set_track_color,
            open_automation_editor_for,
            automation_point_edit,
            clip_resize_begun,
            clip_trim,
            fade_edit,
            fade_status,
            gain_edit,
            eraser_suppressed,
            clip_heard,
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
            disconnect_input_for,
            set_arm_action,
            set_input_gain,
            record_now_for,
            stop_recording_requested,
            refresh_sources_requested,
            track_drop,
            group_action,
            add_automation_for,
            sound_font,
            freeze_action,
            frozen_refused,
            listen_press,
            solo_clicked_idx,
            height_step,
            expand_collapsed,
            toggle_fold,
            toggle_layers,
            toggle_mute,
            toggle_ab,
            knob_steps,
            target_names: _,
            automation_targets_edit,
        } = actions;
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
        if let Some(id) = toggle_layers {
            self.toggle_layers(id);
        }
        if let Some(id) = toggle_mute {
            if self.tracks.iter().any(|t| t.id == id)
                && !self.refuse_if_held(crate::project::pieces::PieceName::Sound(id))
            {
                self.push_app_undo();
                if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) {
                    t.muted = !t.muted;
                }
            }
        }
        if let Some(id) = toggle_ab {
            self.toggle_ab_of(id);
        }
        if let Some((id, action)) = automation_targets_edit {
            self.apply_automation_targets_edit(id, action);
        }
        for step in knob_steps {
            self.push_knob_step(step);
        }
        self.apply_ruler_output(ruler, effective_snap);
        self.apply_section_actions(sections);
        if let Some((idx, drop_lane_rect, _)) = drop_target {
            if let Some(DragPayload::EffectSlot { from, .. }) = &self.dragging {
                // The same kind of chain on the row's track.
                let role = from.role();
                if let Some(id) = self.tracks.get(idx).map(|t| t.id) {
                    self.drop_effect_slot(ctx, crate::EffectChainId::track(id, role));
                }
            } else if let Some(payload) = self.dragging.take() {
                let beat = pointer_pos
                    .map(|p| view.x_to_beat(drop_lane_rect, p.x))
                    .unwrap_or(0.0);
                self.start_clip_flight(idx, &payload, drop_lane_rect);
                self.drop_on_track(idx, payload, beat, effective_snap);
            }
        }
        if let Some(slot) = new_track_slot {
            match slot {
                PickedInstrument::Plugin { source, name } => {
                    self.add_track_with_plugin_busy(source, name);
                }
                kind => {
                    self.add_track_of_kind(kind);
                }
            }
        }
        if let Some((below, kind)) = add_track_below {
            self.add_track_below(below, kind);
        }
        if let Some((drop, beat)) = drop_below_tracks {
            // (a dropped file went through `land_files` above)
            if let Some(payload) = self.dragging.take() {
                let loads_instrument = matches!(&payload, DragPayload::Plugin(p)
                    if self.web_catalog.prefs.kind_of(p) == HostedKind::Instrument);
                if loads_instrument {
                    self.run_busy(move |app, _| {
                        app.drop_below_tracks(drop, payload, beat, effective_snap)
                    });
                } else {
                    self.drop_below_tracks(drop, payload, beat, effective_snap);
                }
            }
        }
        if let Some((idx, slot)) = change_instrument_action {
            match slot {
                // Never produced by `instrument_picker_ui`; a no-op rather than
                // `unreachable!()` so a future mis-wiring can't crash the app.
                PickedInstrument::Bus
                | PickedInstrument::Sample
                | PickedInstrument::Recording
                | PickedInstrument::Reference
                | PickedInstrument::EmptyInstrument
                | PickedInstrument::Automation
                | PickedInstrument::Group => {}
                PickedInstrument::Plugin { source, name } => {
                    if let Some(id) = self.tracks.get(idx).map(|t| t.id) {
                        self.change_instrument_busy(id, source, name);
                    }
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
            self.clear_incoming_connections(&bus_ids);
        }
        if let Some((idx, source, channel_label, channels)) = connect_input_action {
            self.connect_track_input(idx, &source, &channel_label, channels);
        }
        if let Some((idx, source, channels)) = connect_track_input_action {
            self.connect_track_source(idx, source, channels);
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
        if stop_recording_requested {
            self.stop_all();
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
        if let Some((id, entry)) = sound_font {
            self.run_busy(move |app, _| match entry {
                crate::soundfont::TrackEntry::OpenIn => app.open_in_other(id),
                crate::soundfont::TrackEntry::CollectAnyway { fingerprint, name } => {
                    app.collect_anyway(fingerprint, &name)
                }
            });
        }
        if let Some(idx) = frozen_refused {
            self.refuse_lane_edit(idx);
        }
        // Only the press itself starts it: a held button that was refused stays refused.
        if let Some(press) = listen_press.filter(|_| ctx.input(|i| i.pointer.primary_pressed())) {
            self.start_listening(press);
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
        if let Some(cut) = cut {
            self.cut_on_lanes(cut);
        }
        if let Some((idx, mods)) = click_track_idx {
            self.click_track(idx, mods);
        } else if let Some(idx) = focus_track_idx {
            self.focus_track(idx);
        }
        if let Some((idx, beat)) = place_new_midi_at {
            open_piano_roll_for = Some((self.add_midi_clip_at(idx, beat), None));
        }
        // Stamp copies of the loaded clip; the clip stays loaded.
        if let Some(s) = stamp {
            self.stamp_clips(s.track_idx, &s.loaded, &s.starts, s.edge);
        }
        // A new automation clip, placed and opened (bar-floored, like
        // `place_new_midi_at`).
        if let Some((idx, beat)) = place_new_automation_at {
            let bar_start = self.floor_to_bar(beat);
            self.add_automation_clip_at(idx, bar_start);
        }
        self.apply_tempo_row_output(tempo, effective_snap);
        if let Some((midi_id, from)) = open_piano_roll_for {
            let window = crate::editor_window::EditorWindow::PianoRoll(midi_id);
            self.open_midi_clip_piano_roll(midi_id, from.map(|(track, (id, _))| (track, id)));
            let rect = from.and_then(|(_, (_, rect))| rect);
            self.window_placements.open_beside(window, rect);
        }
        if let Some((id, rect)) = open_sample_editor_for {
            let window = crate::editor_window::EditorWindow::Sample(id);
            self.open_editor(window);
            self.window_placements.open_beside(window, rect);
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
        if let Some((track_id, instance_id, heard)) = clip_heard {
            if let Some(idx) = self.tracks.iter().position(|t| t.id == track_id) {
                self.set_sample_heard(idx, instance_id, heard);
            }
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
            let targets = self.editable_tracks(targets);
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
        if let Some(trim) = clip_trim {
            self.trim_clips(trim);
        }
        if let Some((track_id, edit)) = fade_edit {
            self.apply_sample_fade_edit(track_id, edit);
        }
        if let Some((track_id, edit)) = gain_edit {
            self.apply_sample_gain_edit(track_id, edit);
        }
        if fade_status.is_some() {
            self.status
                .set(crate::app_state::Severity::Info, fade_status);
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
        if let Some((clip_id, rect)) = open_automation_editor_for {
            // Only one auto-focused editor at a time; other editors are left
            // as they were.
            if self.clip_is_there(ClipRef::Automation(clip_id)) {
                let window = crate::editor_window::EditorWindow::Automation(clip_id);
                self.open_editor(window);
                self.window_placements.open_beside(window, rect);
            }
        }
        self.tracks_view.selected_clip_rect = selected_clip_rect;
        if let Some((clip_ref, name, anchor)) = start_rename_clip {
            self.start_clip_rename(clip_ref, name, Some(anchor));
        }
    }
}

/// What the placed clip's menu was asked.
enum ClipMenuPick {
    Open,
    Clone,
    Rename,
    ToggleStretch,
    HalveTempo,
    DoubleTempo,
    DetectTempo,
    Consolidate,
    Remove,
}

impl SlimphonicApp {
    /// The track a "+ Add" menu entry makes, at the end; `Plugin` is not in that menu.
    fn add_track_of_kind(&mut self, kind: PickedInstrument) -> Option<usize> {
        Some(match kind {
            PickedInstrument::Bus => self.add_track(InstrumentKind::Bus),
            PickedInstrument::Group => self.add_group_track(),
            PickedInstrument::Sample => self.add_track(InstrumentKind::Sample),
            PickedInstrument::Recording => self.add_track(InstrumentKind::Recording),
            PickedInstrument::Reference => self.add_reference_track(),
            PickedInstrument::EmptyInstrument => self.add_empty_instrument_track(),
            PickedInstrument::Automation => self.add_automation_track(),
            PickedInstrument::Plugin { .. } => return None,
        })
    }

    /// A new `kind` track under `below`'s subtree, or under the subtree of the nearest ancestor
    /// whose parent accepts it (the top level last): one undo step.
    pub(super) fn add_track_below(&mut self, below: u64, kind: PickedInstrument) {
        self.as_one_undo_step(|app| {
            if let Some(idx) = app.add_track_of_kind(kind) {
                app.move_track_below(idx, below);
            }
        });
    }

    /// Moves the new track `idx` to its place under `below` (see [`Self::add_track_below`]);
    /// the caller holds the undo step.
    pub(crate) fn move_track_below(&mut self, idx: usize, below: u64) {
        use crate::track_hierarchy::{
            landing_refusal, parent_in, subtree, DropSlot, HierarchyNode,
        };
        let Some(id) = self.tracks.get(idx).map(|t| t.id) else {
            return;
        };
        let mut anchor = below;
        let parent = loop {
            let Some(track) = self.tracks.iter().find(|t| t.id == anchor) else {
                return;
            };
            let parent = parent_in(&self.tracks, track).map(|p| p.node_id());
            match parent {
                Some(p) if landing_refusal(&self.tracks, id, p).is_some() => anchor = p,
                _ => break parent,
            }
        };
        let block = subtree(&self.tracks, anchor);
        let after = self.tracks.iter().rposition(|t| block.contains(&t.id));
        let before = self.tracks.iter().skip(after.map_or(0, |at| at + 1));
        let before = before.map(|t| t.id).find(|t| *t != id);
        self.drop_tracks(id, DropSlot::At { parent, before });
    }

    /// The placed clip's menu while `clip_menu` is set: Open (the clip's
    /// own editor), Rename (the library clip, every placement follows), a
    /// sample's stretch entries, Consolidate on one of several selected clips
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
        // Offered on a clip that is one of several selected on its track (`consolidate_selected_clips`).
        let several = track_idx.and_then(|i| self.tracks.get(i)).is_some_and(|t| {
            let selected = self.clip_selection.iter();
            let here = selected.filter(|s| s.track_id() == Some(t.id) && s.kind == menu.kind);
            let ids: Vec<u64> = here.map(|s| s.instance_id).collect();
            menu.kind != ClipKind::Automation && ids.len() > 1 && ids.contains(&menu.instance_id)
        });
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
        let clone_refusal = self.clone_refusal(&menu.owner, menu.clip);
        let area = crate::ui::widgets::menu_at_point(
            ctx,
            egui::Id::new("placed_clip_menu"),
            menu.pos,
            110.0,
            |ui| {
                // not a pill: menu entry
                if ui.button("Open").clicked() {
                    pick = Some(ClipMenuPick::Open);
                }
                // not a pill: menu entry
                let mut clone = ui.add_enabled(clone_refusal.is_none(), egui::Button::new("Clone"));
                if let Some(reason) = &clone_refusal {
                    clone = clone.on_disabled_hover_text(reason);
                }
                if clone.clicked() {
                    pick = Some(ClipMenuPick::Clone);
                }
                // not a pill: menu entry
                if ui.button("Rename\u{2026}").clicked() {
                    pick = Some(ClipMenuPick::Rename);
                }
                if let Some((on, tempo, bars)) = stretch_state {
                    ui.separator();
                    let toggle = ui
                        .add_enabled(
                            tempo.is_some() || on,
                            // not a pill: menu entry
                            egui::Button::new("Stretch to song tempo").selected(on),
                        )
                        .on_disabled_hover_text(crate::texts::text("tracks.stretch_no_tempo"));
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
                let consolidate = egui::Button::new("Consolidate").shortcut_text(
                    crate::actions::chord_texts(ctx, crate::actions::Action::Consolidate).join(" "),
                );
                if several && ui.add(consolidate).clicked() {
                    pick = Some(ClipMenuPick::Consolidate);
                }
                // not a pill: menu entry
                if ui.button("Remove").clicked() {
                    pick = Some(ClipMenuPick::Remove);
                }
            },
        );
        if pick.is_some() || menu_dismissed(ctx, area.response.rect) {
            self.dialogs.clip_menu = None;
        }
        if matches!(pick, Some(ClipMenuPick::Remove)) && self.refuse_owner_edit(&menu.owner) {
            return;
        }
        match pick {
            Some(ClipMenuPick::Open) => match menu.clip {
                ClipRef::Midi(id) => {
                    let from = track_idx
                        .and_then(|idx| self.tracks.get(idx))
                        .map(|t| (t.id, menu.instance_id));
                    self.open_midi_clip_piano_roll(id, from)
                }
                ClipRef::Sample(_) => {
                    let window = crate::editor_window::EditorWindow::Sample(menu.instance_id);
                    self.open_editor(window);
                }
                ClipRef::Automation(id) if self.clip_is_there(menu.clip) => {
                    self.open_editor(crate::editor_window::EditorWindow::Automation(id));
                }
                ClipRef::Automation(_) => {}
            },
            Some(ClipMenuPick::Clone) => {
                self.clone_placed_clip(&menu.owner, menu.kind, menu.instance_id);
            }
            Some(ClipMenuPick::Rename) => {
                let name = self.clip_libraries().name(menu.clip).unwrap_or_default();
                self.start_clip_rename(menu.clip, name, Some(menu.rect));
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
            Some(ClipMenuPick::Consolidate) => {
                self.consolidate_selected_clips();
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
        let area = crate::ui::widgets::menu_at_point(
            ctx,
            egui::Id::new("automation_lane_menu"),
            menu.pos,
            110.0,
            |ui| {
                // not a pill: menu entry
                picked = ui.button("New LFO-macher").clicked();
            },
        );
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
        let Some(mut plan) = self.dragged_clip_set(kind, source, instance_id, grab_offset_beats)
        else {
            return false;
        };
        // The members that are skipped do not clamp the move of the rest.
        plan.members = self.editable(std::mem::take(&mut plan.members));
        if plan.members.is_empty() {
            return true;
        }
        let delta = plan.delta(
            beat,
            self.snap_grid(),
            effective_snap,
            &self.clip_libraries(),
        );
        let move_set = |app: &mut Self| app.move_clip_set(&plan, delta);
        if self.duplicating_instance.take().map(|d| d.copy) == Some((kind, instance_id)) {
            self.within_last_undo_step(move_set);
        } else {
            move_set(self);
        }
        true
    }

    /// Rule 16: sample clips dropped on track `idx` with its layers unfolded (a move, a set
    /// move, a Ctrl+drag copy) wait at `drop_lane` for the rows, then fly to them.
    fn start_clip_flight(&mut self, idx: usize, payload: &DragPayload, drop_lane: egui::Rect) {
        let DragPayload::Instance {
            kind: ClipKind::Sample,
            source,
            instance_id,
            grab_offset_beats,
        } = payload
        else {
            return;
        };
        let Some(track) = self.tracks.get(idx).filter(|t| t.view.layers_unfolded()) else {
            return;
        };
        let track_id = track.id;
        let set = self.dragged_clip_set(ClipKind::Sample, source, *instance_id, *grab_offset_beats);
        let ids = set.map_or(vec![*instance_id], |plan| {
            (plan.members.iter())
                .filter(|(_, sel, _)| sel.track_id() == Some(track_id))
                .map(|(_, sel, _)| sel.instance_id)
                .collect()
        });
        self.tracks_view.in_flight = Some(crate::app_state::ClipsInFlight {
            track_id,
            ids,
            lane_y: drop_lane.y_range(),
            started: self.ui_time,
        });
    }

    /// A sample file dropped on the clip `instance_id` of track `idx` (the one drawn under the
    /// pointer, `lane_hit`) replaces that clip's content.
    pub(super) fn drop_wav_on_clip(
        &mut self,
        idx: usize,
        instance_id: u64,
        path: &std::path::Path,
    ) {
        if !self.refuse_lane_edit(idx) {
            self.replace_sample_instance_content(idx, instance_id, path);
            self.focus_track(idx);
        }
    }

    /// A drop released on track `idx`'s row; `beat` is the (unsnapped)
    /// song beat under the pointer, on the lane's timeline. A clip that lands there focuses
    /// the track (`focus_track`: a multi-selection holding it stays); a refused drop selects
    /// nothing.
    pub(crate) fn drop_on_track(
        &mut self,
        idx: usize,
        payload: DragPayload,
        beat: f32,
        effective_snap: bool,
    ) {
        // A set move is judged by its own members (`drop_clip_set`), not the drop row.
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
        if !is_set_move && self.refuse_lane_edit(idx) {
            return;
        }
        match payload {
            // A Sample track gets a new placed clip at the drop position (a drop on a clip
            // is `drop_wav_on_clip`).
            DragPayload::Wav(path) => {
                if (self.tracks.get(idx)).is_some_and(|t| t.kind.supports_sample_clips()) {
                    let snapped = crate::clip_placement::snapped_place(
                        beat,
                        self.snap_grid(),
                        effective_snap,
                    );
                    // A dropped clip loads the cursor, same as clicking one.
                    if let Some(sample_id) = self.create_sample_instance(idx, &path, snapped) {
                        self.focus_track(idx);
                        self.loaded_clip = Some(crate::app_clips::LoadedClip::new(
                            ClipRef::Sample(sample_id),
                        ));
                    }
                } else if let Some(track) = self.tracks.get(idx) {
                    // `row_drop_target` never offers this; a sample belongs
                    // on a Samples or Recording track.
                    self.status.warn(format!(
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
                    self.focus_track(idx);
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
                if self.duplicating_instance.take().map(|d| d.copy) == Some((kind, instance_id)) {
                    self.within_last_undo_step(move_it);
                } else {
                    move_it(self);
                }
                self.focus_track(idx);
                // With a selection, the dropped clip is it: one dragged from outside it, or the one
                // selected clip, now on this track.
                if let (Some(sel), Some(track)) = (dragged_sel, self.tracks.get(idx)) {
                    if !self.clip_selection.is_empty() {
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
                self.focus_track(idx);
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
                        self.focus_track(idx);
                        self.loaded_clip =
                            Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(midi_id)))
                    }
                    Err(e) => self.status.error(e),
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
                self.focus_track(idx);
                self.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(midi_id)));
            }
            // The editor stays closed here too.
            DragPayload::NewLfoMacher => {
                let snapped =
                    crate::clip_placement::snapped_place(beat, self.snap_grid(), effective_snap);
                if self.add_lfo_macher_at(idx, snapped).is_some() {
                    self.focus_track(idx);
                }
            }
            DragPayload::AutomationFromLibrary(clip_id) => {
                if !self.clip_fits(ClipRef::Automation(clip_id), &LaneOwner::Track(idx)) {
                    return;
                }
                let snapped =
                    crate::clip_placement::snapped_place(beat, self.snap_grid(), effective_snap);
                self.push_app_undo();
                self.place_clip(
                    &LaneOwner::Track(idx),
                    ClipRef::Automation(clip_id),
                    snapped,
                );
                self.focus_track(idx);
                self.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Automation(
                    clip_id,
                )));
            }
            // An instrument plugin becomes the track's instrument; an
            // effect selects the track and appends to its chain of the effect's kind.
            DragPayload::Plugin(plugin) => match self.web_catalog.prefs.kind_of(&plugin) {
                // On a Group: a new Instrument track inside it plays it.
                HostedKind::Instrument
                    if self.tracks.get(idx).map(|t| t.kind) == Some(crate::TrackKind::Group) =>
                {
                    let group = self.tracks[idx].id;
                    self.run_busy(move |app, _| {
                        app.add_instrument_into_group(group, &plugin.source(), plugin.name());
                    });
                }
                HostedKind::Instrument => {
                    if let Some(id) = self.tracks.get(idx).map(|t| t.id) {
                        self.change_instrument_busy(id, plugin.source(), plugin.name().to_string());
                    }
                }
                kind @ (HostedKind::Effect | HostedKind::MidiEffect) => {
                    let Some(role) = crate::app_effect_move::effect_role_of(kind) else {
                        return;
                    };
                    self.select_track(idx);
                    if let Some(id) = self.tracks.get(idx).map(|c| c.id) {
                        let chain_id = crate::EffectChainId::track(id, role);
                        if !self.refuse_wrong_block(chain_id, role)
                            && !self.refuse_if_held(chain_id.piece())
                        {
                            self.run_busy(move |app, _| {
                                if let Some(chain) = app.effect_chain(chain_id) {
                                    app.add_effect_to_chain(&chain, &plugin);
                                }
                            });
                        }
                    }
                }
            },
            // Needs the live modifiers: `apply_tracks_pane_actions` resolves it.
            DragPayload::EffectSlot { .. } => {}
            // A routing connection only means anything on a mixer dot.
            DragPayload::RouteConnection { .. } => {}
            // Lands as a file (`land_files`), never on a lane.
            DragPayload::SoundFont(_) => {}
            // Only the Samples tab's folders take one.
            DragPayload::SampleFolder(_) => {}
            // Resolved over all rows at once (`track_drop`).
            DragPayload::TrackReorder { .. } => {}
        }
    }

    /// A `.mid` file released on track `idx`, which takes no MIDI clips:
    /// nothing changes, the status bar says why.
    pub(crate) fn refuse_midi_file_drop(&mut self, idx: usize) {
        if let Some(track) = self.tracks.get(idx) {
            self.status.warn(format!(
                "{} takes no MIDI clips: drop a MIDI file on an Instrument or Group track's lane.",
                track.name
            ));
        }
    }

    /// A drop released below the last track: creates the track `drop`
    /// names, as one undo step, then lands `payload` on it exactly as a
    /// drop on that track's own lane would at `beat`. Only Browser and OS
    /// payloads reach here ([`below_tracks_drop`]). A sample that fails to
    /// load takes its new track away again.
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
        let mark = self.undo_mark();
        let create_and_drop = |app: &mut Self| {
            let idx = match (drop, &payload) {
                (NewTrackDrop::Instrument, DragPayload::Plugin(plugin))
                    if app.web_catalog.prefs.kind_of(plugin) == HostedKind::Instrument =>
                {
                    app.add_track_with_plugin(&plugin.source(), plugin.name());
                    return true;
                }
                (NewTrackDrop::SamplerWithSample, DragPayload::Wav(path)) => {
                    return app.add_instrument_track_with_sample(path);
                }
                (NewTrackDrop::SamplesTrackWithClip, DragPayload::Wav(_)) => {
                    app.add_track(InstrumentKind::Sample)
                }
                (
                    NewTrackDrop::EmptyInstrumentWithClip,
                    DragPayload::MidiFromLibrary(_)
                    | DragPayload::MidiFile(_)
                    | DragPayload::NewGenerator(_),
                ) => app.add_empty_instrument_track(),
                (
                    NewTrackDrop::AutomationWithClip,
                    DragPayload::AutomationFromLibrary(_) | DragPayload::NewLfoMacher,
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
        let placed = self.as_one_undo_step(create_and_drop);
        // Nothing placed: the new track goes too, the reason stays on the Status bar.
        if !placed {
            self.retract_to(mark);
        }
    }
}

#[cfg(test)]
pub(super) mod drop_below_tracks_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::app_state::new_id;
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
        let undo_depth = app.undo.undo_stack.len();
        app.drop_below_tracks(drop, payload, beat, snap);
        assert_eq!(app.tracks.len(), tracks + 1, "one new track");
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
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
        // A new project is in D minor: the Z key plays D4, the bottom row's note.
        let idx = app.add_empty_instrument_track();
        let undo_depth = app.undo.undo_stack.len();
        app.drop_on_track(idx, DragPayload::NewGenerator(kind), 6.1, true);
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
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
        crate::midi_file::write_smf(&path, &[note(60, 0.0), note(64, 1.0)], None).expect("writes");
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
            let undo_depth = app.undo.undo_stack.len();
            let clips = app.midi_library.len();
            app.drop_on_track(idx, DragPayload::MidiFile(path.clone()), beat, true);
            assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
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
        let undo_depth = app.undo.undo_stack.len();
        app.drop_on_track(idx, DragPayload::MidiFile(path.clone()), 4.0, true);
        let msg = app.status.text().unwrap_or_default().to_string();
        assert!(msg.starts_with("Failed to load"), "{msg}");
        assert!(app.midi_library.is_empty());
        assert!(app.tracks[idx].midi_instances.is_empty());
        assert_eq!(app.undo.undo_stack.len(), undo_depth);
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
        assert!(app.status.text().unwrap().contains("tempo row"));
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
        let undo_depth = app.undo.undo_stack.len();
        app.drop_on_track(idx, DragPayload::NewLfoMacher, 6.1, true);
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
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
        let depth = app.undo.undo_stack.len();
        app.drop_on_track(idx, DragPayload::AutomationFromLibrary(clip), 2.0, true);
        assert_eq!(app.tracks[idx].automation_instances.len(), 1);
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
        app.undo();
        assert!(app.tracks[idx].automation_instances.is_empty());
    }

    #[test]
    fn click_placing_a_loaded_automation_clip_is_one_undo_step() {
        let mut app = app();
        let idx = app.add_automation_track();
        let clip = app.create_automation_clip(4.0);
        let depth = app.undo.undo_stack.len();
        let loaded = crate::app_clips::LoadedClip::new(ClipRef::Automation(clip));
        app.stamp_clips(
            idx,
            &loaded,
            &[2.0],
            crate::edit_history::GestureEdge::Instant,
        );
        assert_eq!(app.tracks[idx].automation_instances.len(), 1);
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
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
        let depth = app.undo.undo_stack.len();
        app.drop_on_track(idx, DragPayload::AutomationFromLibrary(clip), 2.0, true);
        let loaded = crate::app_clips::LoadedClip::new(ClipRef::Automation(clip));
        app.stamp_clips(
            idx,
            &loaded,
            &[2.0],
            crate::edit_history::GestureEdge::Instant,
        );
        assert!(app.tracks[idx].automation_instances.is_empty());
        assert_eq!(app.undo.undo_stack.len(), depth, "no undo step");
    }

    #[test]
    fn the_lfo_macher_template_is_refused_on_any_other_kind_of_track() {
        let mut app = app();
        let idx = app.add_empty_instrument_track();
        app.drop_on_track(idx, DragPayload::NewLfoMacher, 0.0, true);
        assert!(app.automation_library.is_empty());
        assert!(app.status.text().unwrap().contains("Automation track"));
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

    #[test]
    fn a_dragged_instrument_dropped_on_a_sample_recording_or_midi_track_changes_nothing() {
        let mut app = app();
        let (sample, _) = placed_clip(&mut app, ClipKind::Sample, "kept");
        let recording = app.add_track(InstrumentKind::Recording);
        app.tracks[recording].audio_input = Some(crate::AudioInputBinding {
            origin: crate::InputOrigin::Device {
                source_id: "s".to_string(),
                source_channels: 2,
                source_name: None,
            },
            channels: crate::audio_input::InputChannels::Stereo(0, 1),
            display_name: "Test".to_string(),
            arm: crate::ArmState::Off,
        });
        let midi = app.add_empty_instrument_track();
        app.tracks[midi].kind = TrackKind::Midi;
        let info = crate::clap_host::ClapPluginInfo {
            path: bundled_triadic_synth_path(),
            plugin_id: BUNDLED_TRIADIC_SYNTH_ID.into(),
            name: "Slim Triadic Synth".into(),
            vendor: String::new(),
            features: vec!["instrument".into()],
            ..Default::default()
        };
        let payload =
            DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info)));
        for (idx, kind) in [
            (sample, TrackKind::Sample),
            (recording, TrackKind::Recording),
            (midi, TrackKind::Midi),
        ] {
            let steps = app.undo.undo_stack.len();
            app.drop_on_track(idx, payload.clone(), 0.0, true);
            let track = &app.tracks[idx];
            assert_eq!(track.kind, kind);
            assert!(matches!(track.slot, InstrumentSlot::Empty), "{kind:?}");
            assert_eq!(app.undo.undo_stack.len(), steps, "{kind:?}: no undo step");
        }
        assert_eq!(app.tracks[sample].sample_instances.len(), 1);
        assert!(app.tracks[recording].audio_input.is_some());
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

    /// The same press-then-drop on an existing lane is one step too; a
    /// later plain move of the copy is its own step again.
    #[test]
    fn a_ctrl_dragged_copy_onto_a_lane_is_one_undo_step() {
        let mut app = app();
        let (source, id) = placed_clip(&mut app, ClipKind::Midi, "lane_dup");
        let undo_depth = app.undo.undo_stack.len();
        let copy_id = new_id();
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
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
        assert_eq!(instance_count(&app, source), 2);
        app.drop_on_track(source, payload, 12.0, true);
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 2);
    }

    /// A clip already placed on a track, of any kind, makes no track and
    /// no undo step even if handed here, and stays where it was.
    #[test]
    fn a_placed_clip_handed_to_the_below_tracks_drop_creates_nothing() {
        let drops = [
            NewTrackDrop::EmptyInstrumentWithClip,
            NewTrackDrop::SamplesTrackWithClip,
            NewTrackDrop::AutomationWithClip,
        ];
        for kind in [ClipKind::Midi, ClipKind::Sample, ClipKind::Automation] {
            for drop in drops {
                let mut app = app();
                let (source, id) = placed_clip(&mut app, kind, "below_tracks_placed");
                let before = placement_of(&app, source, kind, id);
                let tracks = app.tracks.len();
                let undo_depth = app.undo.undo_stack.len();
                app.drop_below_tracks(drop, instance_payload(source, kind, id), 6.0, true);
                assert_eq!(app.tracks.len(), tracks, "{kind:?} {drop:?}");
                assert_eq!(app.undo.undo_stack.len(), undo_depth, "{kind:?} {drop:?}");
                assert_eq!(placement_of(&app, source, kind, id), before, "{kind:?}");
            }
        }
    }

    /// A drop that places nothing takes its new track back whatever the history's length, and
    /// a saved project stays saved. At 50 steps the oldest fell off as the drop's step was
    /// made and stays lost.
    #[test]
    fn a_failed_drop_below_the_tracks_leaves_nothing_with_a_short_or_a_full_history() {
        for steps in [0, 50] {
            let mut app = app();
            app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
            for _ in 0..steps {
                app.push_app_undo();
            }
            app.mark_saved();
            let undo_depth = app.undo.undo_stack.len();
            app.drop_below_tracks(
                NewTrackDrop::SamplesTrackWithClip,
                DragPayload::Wav("/nonexistent/slimphonic_missing.wav".into()),
                0.0,
                true,
            );
            assert!(app.tracks.is_empty(), "{steps} steps");
            assert_eq!(
                app.undo.undo_stack.len(),
                undo_depth.min(49),
                "{steps} steps"
            );
            assert!(app.undo.redo_stack.is_empty(), "{steps} steps");
            assert!(!app.has_unsaved_work(), "{steps} steps: still saved");
        }
    }

    /// A sample that does not decode, dropped for a new Sampler, leaves no empty Sampler
    /// track and no step behind, only the reason.
    #[test]
    fn an_undecodable_sample_dropped_for_a_sampler_creates_nothing() {
        let mut app = app();
        let undo_depth = app.undo.undo_stack.len();
        app.drop_below_tracks(
            NewTrackDrop::SamplerWithSample,
            DragPayload::Wav("/nonexistent/slimphonic_missing.wav".into()),
            0.0,
            true,
        );
        assert!(app.tracks.is_empty());
        assert_eq!(app.undo.undo_stack.len(), undo_depth);
        assert!(app.undo.redo_stack.is_empty());
        assert!(app
            .status
            .text()
            .unwrap_or_default()
            .contains("slimphonic_missing"));
    }

    /// A sample that can't be read leaves no empty track and no undo step
    /// behind, only the reason.
    #[test]
    fn an_unreadable_sample_on_the_empty_lanes_creates_nothing() {
        let mut app = app();
        let undo_depth = app.undo.undo_stack.len();
        app.drop_below_tracks(
            NewTrackDrop::SamplesTrackWithClip,
            DragPayload::Wav("/nonexistent/slimphonic_missing.wav".into()),
            0.0,
            true,
        );
        assert!(app.tracks.is_empty());
        assert_eq!(app.undo.undo_stack.len(), undo_depth);
        assert!(app.undo.redo_stack.is_empty());
        let reason = app.status.text().unwrap_or_default();
        assert_ne!(
            reason, "Undo",
            "the reason is not hidden by the undo's own notice"
        );
    }

    /// The Ctrl+drag press (`clip_instance_copy` then
    /// `finish_duplicate_clip_instance`) followed by `drop`: returns the
    /// copy's id.
    fn press_ctrl_drag(app: &mut SlimphonicApp, source: usize, kind: ClipKind, id: u64) -> u64 {
        let copy_id = new_id();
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
}
