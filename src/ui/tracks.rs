//! The central panel: the track list (knob/name/mute/lane rows) and its
//! ruler, the zoomable/scrollable timeline view those rows share with the
//! piano roll, drag/resize handling for placed MIDI instances, and the
//! piano-roll pop-out windows.

use eframe::egui;

mod actions;
mod automation_lane;
mod automation_lane_gestures;
mod drop_zones;
pub(crate) mod fade_handles;
mod header;
mod hit_test;
mod indent;
mod lane_draw;
mod lane_gestures;
mod lane_selection;
mod os_drop;
pub(in crate::ui) mod piano_roll_windows;
mod reorder;
mod row;
#[cfg(test)]
mod ruler_tests;
pub(crate) mod sections_lane;
mod segment_rows;
pub(crate) mod stretch_grips;
mod take_row_header;
mod tempo_row;
mod track_menus;

use super::audio_input_ui::{self, InputDialogAction};
use super::generator_ui;
use super::list_click::{list_click, rename_click, rename_shift_click, ListClick};
use super::timeline::{
    apply_timeline_pan, apply_timeline_zoom, draw_beat_grid, draw_horizontal_scrollbar,
    draw_playhead, draw_ruler, draw_section_lines, RulerCtx, SectionSpan, TimelineView,
    OVERSCROLL_BARS,
};
use super::widgets::{daw_toggle_button, picker_popup, InlineRename, RenameEvent};
use super::window_placement::EditorWindow;
use crate::app_clips::{ClipColor, ClipLibraries, SelectionOwner};
use crate::app_freeze::FreezeAction;
use crate::app_midi::tracks_placing;
use crate::clip_placement::{InstanceDragKind, InstanceDragState, PlacedClip};
use crate::texts;
use crate::time_signature::TimeSignature;
use crate::track_layout::{HeightState, HeightStep};
use crate::{
    automation, blend_color, instance_notes, name_color, parameters, piano_roll,
    piano_roll_viewport_id, row_frame, row_prefix_spacer, take_writer, theme, truncate_label,
    AnyPluginInfo, ArmState, AutomationClipInstance, ClipKind, ClipRef, DragPayload,
    InstrumentSlot, MidiClipInstance, SampleClipInstance, SampleLibraryClip, SlimphonicApp, Track,
    HEADER_GUTTER_WIDTH, INPUT_KNOB_COL_WIDTH, INPUT_KNOB_GAP, INPUT_KNOB_SIZE, KNOB_SIZE,
    MUTE_COL_WIDTH, NAME_COL_WIDTH, NAME_MAX_CHARS, RULER_HEIGHT,
};
use actions::TracksPaneActions;

/// The "+ Add" popup's fixed id, so Ctrl+T can open it from outside the pane.
fn add_track_popup_id() -> egui::Id {
    egui::Id::new("add_track_popup")
}

/// Ctrl+T: opens the "+ Add" popup with its first row highlighted (Up / Down, Enter and Esc
/// then act on it) and scrolls its row into view.
pub(crate) fn open_add_track_popup(ctx: &egui::Context) {
    let id = add_track_popup_id();
    egui::Popup::open_id(ctx, id);
    ctx.data_mut(|d| d.insert_temp(id.with("highlight"), (0usize, true)));
}

/// Whether the "+ Add" popup is open: it answers Up / Down and Esc before the Tracks keys.
pub(crate) fn add_track_popup_open(ctx: &egui::Context) -> bool {
    egui::Popup::is_id_open(ctx, add_track_popup_id())
}
pub(crate) use actions::{ClipMenu, LaneMenu};
pub(crate) use automation_lane::{
    automation_instance_at, automation_instance_rect, automation_point_snap,
    classify_automation_double_click, draw_automation_instances, AutomationDoubleClickOutcome,
    AutomationLaneMap, AutomationPointEdit,
};
pub(crate) use automation_lane_gestures::{
    automation_lane_gestures, on_curve, point_grab, EraserHit, EraserStroke, LaneAction,
    LaneGeometry,
};
pub(crate) use fade_handles::{FadeEdit, GainEdit};
pub(crate) use header::track_color;
pub(crate) use hit_test::{
    classify_press, edge_grab_inside, hit_test_body, hit_test_edges, lane_click, select_or_open,
    track_holds_clip_kind, EdgeGrab, InstanceHit, PressAction, SelectOpen,
};
use row::RowCtx;
pub(crate) use sections_lane::SectionAction;
use sections_lane::{draw_sections_lane, SectionsView};
pub(crate) use tempo_row::{draw_tempo_row, StartTempoDrag, TempoRowOutput, TempoRowView};
pub(crate) use track_menus::{change_color_menu, ColorMenu, ColorPick, RESET_TO_NAME_COLOR};

use automation_lane::*;
use drop_zones::*;
use header::*;
use hit_test::*;
use lane_draw::*;
use lane_gestures::*;
use lane_selection::*;
use track_menus::*;

/// Bars the Tracks pane always lets you scroll past the song's last
/// content, so there is room to place the next clip.
const SCROLL_PAST_SONG_BARS: f32 = 9.0;

/// The shortest stretch of song the Tracks pane zooms in to, in seconds (Bram, 2026-10-30:
/// sample edits at the 20 ms scale, which then spans close to half the lane). Not shorter:
/// the view's beats are `f32`, a pixel at this zoom is about one ulp a few hundred bars in.
pub(crate) const TRACKS_MIN_VISIBLE_SECS: f32 = 0.05;

/// [`TRACKS_MIN_VISIBLE_SECS`] in bars at `tempo_bpm`, the Tracks pane's closest zoom.
pub(crate) fn tracks_min_visible_bars(tempo_bpm: f32, bar_beats: f32) -> f32 {
    crate::time::beat_at_seconds_f32(TRACKS_MIN_VISIBLE_SECS, tempo_bpm.max(1.0))
        / bar_beats.max(0.01)
}

/// The Tracks pane's whole scrollable span in bars: at least
/// [`SCROLL_PAST_SONG_BARS`] past what the song reaches (`loop_bars`:
/// `SlimphonicApp::timeline_reach_bars`), and
/// never less than the fixed minimum span (`song_bars`) plus the usual
/// overscroll.
pub(crate) fn tracks_timeline_bars(loop_bars: f32, song_bars: f32) -> f32 {
    (loop_bars + SCROLL_PAST_SONG_BARS).max(song_bars + OVERSCROLL_BARS)
}

/// Last frame's measured Tracks-pane layout, for tests only.
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TracksLayoutProbe {
    pub split_x: f32,
    pub separator: egui::Rect,
    pub ruler: egui::Rect,
    /// `(row_rect, lane_rect)` per track.
    pub rows: Vec<(egui::Rect, egui::Rect)>,
    /// The same for the pinned strip's rows.
    pub reference_rows: Vec<(egui::Rect, egui::Rect)>,
    /// The tempo row's rect, while it shows.
    pub tempo_row: Option<egui::Rect>,
    /// The sections row's rect, while the song has a section.
    pub sections_row: Option<egui::Rect>,
    pub add_slot: egui::Rect,
    pub footer: egui::Rect,
    /// The Reference drop line, while it shows.
    pub drop_line: Option<egui::Rect>,
}

#[cfg(test)]
impl Default for TracksLayoutProbe {
    fn default() -> Self {
        Self {
            split_x: 0.0,
            separator: egui::Rect::NOTHING,
            ruler: egui::Rect::NOTHING,
            rows: Vec::new(),
            reference_rows: Vec::new(),
            tempo_row: None,
            sections_row: None,
            add_slot: egui::Rect::NOTHING,
            footer: egui::Rect::NOTHING,
            drop_line: None,
        }
    }
}

#[cfg(test)]
impl TracksLayoutProbe {
    const ID: &'static str = "tracks_layout_probe";
    pub(crate) fn last(ctx: &egui::Context) -> Self {
        ctx.data(|d| d.get_temp(egui::Id::new(Self::ID)))
            .expect("the Tracks pane was drawn")
    }
}

impl SlimphonicApp {
    /// The Tracks pane.
    pub(crate) fn draw_central_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        self.ensure_track_layout();
        let config = self.tracks_view.track_layout_config;
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        // An editor window covering the cursor takes a sample drop itself.
        let pointer_pos = if self.wav_drop_claimed_by_editor(ctx) {
            None
        } else {
            ctx.input(|i| i.pointer.interact_pos())
        };
        let os_drag = self.take_os_file_drop(ctx);

        let central = egui::CentralPanel::default().show_inside(ui, |ui| {
            // The pills start at the lanes' left edge, which the ruler below fixes: last
            // frame's value (the title's end on the very first frame).
            let tool = &mut self.tracks_view.tool;
            let mut pills = |ui: &mut egui::Ui| {
                // The shared tool pills' hover texts, in `widgets::EditTool` order.
                let hovers = [
                    texts::text("tracks.tool_select"),
                    texts::text("tracks.tool_repeat"),
                    texts::text("tracks.tool_cut"),
                    texts::text("tracks.tool_listen"),
                ];
                super::widgets::tool_pills(ui, tool, hovers);
            };
            let trailing = Some((
                self.tracks_view.lanes_left.unwrap_or(0.0),
                &mut pills as &mut dyn FnMut(&mut egui::Ui),
            ));
            super::widgets::main_pane_header(ui, "Tracks", trailing);

            // The precision modifier (`controls`, Shift by default) bypasses
            // grid snapping, read every frame so it toggles live mid-drag.
            let snap_bypass_held =
                ui.input(|inp| !crate::controls::current().snap(true, &inp.modifiers));
            // A modal dialog answers the keys: none of the Tracks keys below fire behind it.
            let keys_free = !super::window_placement::modal_dialog_showing(ctx);
            // Main window only: a piano roll or automation editor window
            // gets its own key events (`grid_snap_controls`).
            if keys_free {
                super::timeline::apply_snap_shortcut(ctx, &mut self.snap_enabled);
            }
            // Delete/Backspace removes the selected placement, the same as
            // a right-click on it. Main window only (a piano roll's
            // own Delete acts on its notes), never while typing or dragging.
            let main_keys = keys_free
                && !ctx.egui_wants_keyboard_input()
                && self.dragging.is_none()
                && ctx.input(|i| i.focused);
            if main_keys && crate::actions::pressed(ctx, crate::actions::Action::DeleteClips)
            {
                // A selected section goes alone; clicking a clip or a track deselects it.
                match self.sections.selected {
                    Some(id) => self.remove_section(id),
                    None => {
                        self.delete_selected_clips();
                    }
                }
            }
            // Ctrl+D duplicates the selected placement right after itself
            // (a piano roll's own Ctrl+D acts on its notes in its window).
            if main_keys && crate::actions::pressed(ctx, crate::actions::Action::Duplicate)
            {
                self.duplicate_selected_clip();
            }
            if main_keys && crate::actions::pressed(ctx, crate::actions::Action::Join) {
                self.join_selected_clips();
            }
            // Ctrl+C / X / V: the clip clipboard, main window only (a piano
            // roll's own Ctrl+C/V act on its notes in its window).
            let (copy, cut, paste) = ctx.input(|i| {
                if i.focused {
                    super::clipboard_events(i)
                } else {
                    (false, false, false)
                }
            });
            if (copy || cut || paste) && main_keys {
                if copy || cut {
                    let count = if copy {
                        self.copy_selected_clips()
                    } else {
                        self.cut_selected_clips()
                    };
                    // egui-winit sends Paste only when the OS clipboard holds text.
                    if count > 0 {
                        ctx.copy_text("Slimphonic clips".to_owned());
                    }
                } else {
                    let (pasted, skipped) = self.paste_clips_at_playhead();
                    if skipped > 0 {
                        self.status.warn(format!(
                            "Pasted {pasted} clips, {skipped} skipped: no track of that kind at that row"
                        ));
                    }
                }
            }
            let effective_snap = self.snap_enabled && !snap_bypass_held;
            let snap_grid = self.snap_grid();

            // Ctrl+scroll zooms around the cursor, middle-drag pans; both
            // only while hovering this panel.
            let timeline_area = ui.available_rect_before_wrap();
            let beats_per_bar = self.bar_beats();
            let total_bars =
                tracks_timeline_bars(self.timeline_reach_bars(), self.song_length_bars());
            apply_timeline_zoom(
                ctx,
                timeline_area,
                total_bars,
                beats_per_bar,
                tracks_min_visible_bars(self.tempo_bpm, beats_per_bar),
                &mut self.tracks_view.tracks_visible_bars,
                &mut self.tracks_view.tracks_scroll_beats,
            );
            apply_timeline_pan(
                ctx,
                timeline_area,
                total_bars,
                beats_per_bar,
                self.tracks_view.tracks_visible_bars,
                &mut self.tracks_view.tracks_scroll_beats,
            );
            let total_beats_val = total_bars * beats_per_bar;
            let visible_beats_val = self.tracks_view.tracks_visible_bars * beats_per_bar;
            self.tracks_view.tracks_scroll_beats = self
                .tracks_view.tracks_scroll_beats
                .clamp(0.0, (total_beats_val - visible_beats_val).max(0.0));
            let view = TimelineView::new(
                self.tracks_view.tracks_visible_bars,
                self.tracks_view.tracks_scroll_beats,
                beats_per_bar,
            );

            let mut actions = TracksPaneActions::default();
            let group_menus = self.group_menus();
            let fold_members: std::collections::HashMap<u64, usize> = self
                .tracks
                .iter()
                // A Group's members, a track's Linked Automation Tracks and take rows.
                .map(|t| {
                    (
                        t.id,
                        crate::track_layout::fold_member_count(&self.tracks, t.id),
                    )
                })
                .collect();
            let beats_per_bar_val = self.bar_beats();
            let meter = self.time_sig();
            let will_record_midi = self.will_record_midi_lanes();
            let song_patterns: Vec<(u64, crate::app_groovebox_song::SongPattern)> = self
                .tracks
                .iter()
                .filter_map(|t| Some((t.id, self.song_pattern(t.id)?)))
                .collect();
            let pattern_silenced: Vec<u64> = self
                .tracks
                .iter()
                .map(|t| t.id)
                .filter(|&id| self.pattern_silences_lane(id))
                .collect();
                // Only a Recording track whose dialog is open needs its offers.
                let input_offers: std::collections::HashMap<
                    u64,
                    crate::app_inputs::TrackInputOffers,
                > = self
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| {
                        t.kind == crate::TrackKind::Recording
                            && egui::Popup::is_id_open(
                                ui.ctx(),
                                egui::Id::new(("input_dialog_popup", t.id)),
                            )
                    })
                    .map(|(i, t)| (t.id, self.track_input_offers(i)))
                    .collect();
            // Field borrows (not `self.clip_libraries()`), so it can live
            // through the `self.tracks.iter_mut()` row loop below.
            let tool = self.tracks_view.tool;
            let cutting = tool == super::widgets::EditTool::Cut;
            let eraser_stroke = self.eraser_stroke.filter(|_| !cutting);
            let eraser_click = self.eraser_stroke_is_click();
            let eraser_first_frame = self.eraser_stroke_is_first();
            let (waiting, target_whys) = {
                let routing = self.routing_view();
                (routing.waiting_clips(), routing.target_whys())
            };
            let libs = ClipLibraries {
                midi: &self.midi_library,
                sample: &self.sample_library,
                automation: &self.automation_library,
                beats_per_bar: beats_per_bar_val,
                map: self.played_map(),
                waiting: &waiting,
            };

            // A drag of one placement of a selected set, for the rows' shadows.
            let set_drag_plan = match &self.dragging {
                Some(DragPayload::Instance {
                    kind,
                    source,
                    instance_id,
                    grab_offset_beats,
                }) => self.dragged_clip_set(*kind, source, *instance_id, *grab_offset_beats),
                _ => None,
            };
            // The dragged instance's length, looked up before the row loop so
            // every row can draw an accurate landing preview.
            let dragging_clip_len: Option<f32> = match &self.dragging {
                // The set's shadows replace the single landing preview.
                _ if set_drag_plan.is_some() => None,
                Some(DragPayload::Instance {
                    kind: ClipKind::Midi,
                    source,
                    instance_id,
                    ..
                }) => source
                    .track_idx()
                    .and_then(|i| self.tracks.get(i))
                    .and_then(|c| c.midi_instances.iter().find(|inst| inst.id == *instance_id))
                    .map(|inst| inst.effective_length(&self.midi_library, beats_per_bar_val)),
                Some(DragPayload::MidiFromLibrary(midi_id)) => self
                    .midi_library
                    .iter()
                    .find(|c| c.id == *midi_id)
                    .map(|c| c.length_beats(beats_per_bar_val)),
                Some(DragPayload::NewGenerator(kind)) => Some(
                    crate::midi_clip::template_length_beats(*kind, self.time_sig()),
                ),
                Some(DragPayload::Instance {
                    kind: ClipKind::Sample,
                    source,
                    instance_id,
                    ..
                }) => source
                    .track_idx()
                    .and_then(|i| self.tracks.get(i))
                    .and_then(|c| {
                        c.sample_instances
                            .iter()
                            .find(|inst| inst.id == *instance_id)
                    })
                    .map(|inst| inst.length_beats(&self.sample_library, &self.played_map())),
                Some(DragPayload::Instance {
                    kind: ClipKind::Automation,
                    source,
                    instance_id,
                    ..
                }) => self
                    .automation_instances_of(source)
                    .and_then(|list| list.iter().find(|inst| inst.id == *instance_id))
                    .map(|inst| inst.effective_length(&self.automation_library)),
                Some(DragPayload::AutomationFromLibrary(clip_id)) => self
                    .automation_library
                    .iter()
                    .find(|c| c.id == *clip_id)
                    .map(|c| c.length_beats),
                Some(DragPayload::NewLfoMacher) => Some(
                    crate::automation::lfo::LfoGenerator::default()
                        .natural_length_beats(beats_per_bar_val),
                ),
                _ => None,
            };
            // Where inside the instance it was grabbed, so the preview keeps
            // that point under the cursor.
            let dragging_grab_offset_beats: f32 = match &self.dragging {
                Some(DragPayload::Instance {
                    grab_offset_beats, ..
                }) => *grab_offset_beats,
                _ => 0.0,
            };
            let dragging_is_move = matches!(&self.dragging, Some(DragPayload::Instance { .. }));
            let drop_line = drop_zones::reference_drop_line_shown(self.dragging.as_ref(), &self.tracks);
            let dragging_strip_side = match &self.dragging {
                Some(DragPayload::Instance { source, .. }) => source.in_reference_strip(&self.tracks),
                _ => None,
            };
            // Every automatable parameter for an automation track's "connect"
            // picker, computed before the row loop borrows `self.tracks`.
            // `master_effects` is `None` only without an audio engine.
            let prefs = &self.web_catalog.prefs;
            let instrument_plugins = header::instrument_plugins(prefs, &self.available_plugins);
            let dragged_plugin_kind =
                drop_zones::dragged_plugin_kind(prefs, self.dragging.as_ref());
            let automation_target_params: Vec<parameters::Parameter> = parameters::list_parameters(
                &self.tracks,
                self.audio.as_ref().map(|a| a.master_effects.as_ref()),
            );
            // The last knob the user moved anywhere, for the dialog's "Add
            // last tweaked" shortcut; cloned out before the row loop borrows
            // `self.tracks`.
            let last_touched_target: Option<(parameters::ParameterId, String)> = self
                .last_touched_parameter
                .as_ref()
                .and_then(|t| t.id.map(|id| (id, t.display_name.clone())));
            // The recently tweaked parameters (newest first), for a linked
            // track's picker; each popup narrows them to its parent's.
            let recent_touch_targets: Vec<(parameters::ParameterId, String)> = self
                .recent_touches
                .iter()
                .filter_map(|t| t.id.map(|id| (id, t.display_name.clone())))
                .collect();

            // The rows' context is built once, for the pinned strip and the scrolling rows alike.
            // The lanes' left edge is last frame's (the ruler fixes it, further down).
            let visuals = ui.visuals().clone();
            let secondary_band = self.open_play_range_band();
            let tempo_height = self.tempo_row_height();
            let sections_height = self.sections_row_height();
            let section_spans = sections_lane::visible_spans(&self.sections.list, view);
            let tempo_state = self.tempo_row_state();
            let tempo_disabled = self.tempo_from_outside();
            let select_box = crate::ui::SelectBox::new(ui.id().with("tracks_select_box"));
            let lanes_left = self.tracks_view.lanes_left.unwrap_or(0.0);
            let lane_axis =
                egui::Rect::from_x_y_ranges(lanes_left..=ui.max_rect().right(), 0.0..=1.0);
            let bound_input_picks = super::input_source_ui::bound_picks(&self.tracks);
            // What each row draws as, from the selection and the
            // hierarchy; drawing never reads the selection itself.
            let row_visuals =
                crate::track_selection::row_visuals(&self.tracks, &self.selection);
            let midi_lanes = crate::track_hierarchy::midi_lane_ids(&self.tracks);
            let mut row = RowCtx {
                take_row: None,
                midi_lanes: &midi_lanes,
                will_record_midi: &will_record_midi,
                midi_takes: &self.takes.midi_takes,
                view,
                visuals: &visuals,
                libs: &libs,
                selection: &self.selection,
                ab_listened: self.tracks_view.ab.listened,
                row_visuals: &row_visuals,
                effective_snap,
                overlays: Overlays {
                    loop_range: self.song_loop.active().map(|r| (r.start(), r.end())),
                    sections: &section_spans,
                },
                pattern_silenced: &pattern_silenced,
                song_patterns: &song_patterns,
                groovebox_play: self
                    .groovebox_play
                    .as_ref()
                    .map(|p| (p.track_id, p.anchor)),
                grid_division: self.grid_division,
                meter,
                total_bars,
                beats_per_bar: beats_per_bar_val,
                playhead_beats: self.playhead_beats,
                playing: self.playing,
                recording: self.recording,
                ui_time: self.ui_time,
                tempo_bpm: self.tempo_bpm,
                pointer_pos,
                pointer_released,
                header_split_x: lanes_left,
                dragging_clip_len,
                dragging_grab_offset_beats,
                dragging_is_move,
                take_range: self.tracks_view.take_range,
                heard_take: self.tracks_view.heard_take.as_ref(),
                row_left: 0.0,
                dragging_strip_side,
                set_drag: set_drag_plan.as_ref().map(|plan| {
                    let cursor_beat = pointer_pos
                        .map(|p| view.x_to_beat(lane_axis, p.x))
                        .unwrap_or(0.0);
                    (plan, plan.delta(cursor_beat, snap_grid, effective_snap))
                }),
                mix_rate: self
                    .audio
                    .as_ref()
                    .map_or(crate::clip_mix::FALLBACK_RATE, |a| a.sample_rate),
                declick_clip_edges: self.declick_clip_edges,
                provisional_clips: &self.clip_audio.provisional,
                clip_renders: &self.clip_audio.cache,
                automation_target_params: &automation_target_params,
                target_whys: &target_whys,
                last_touched_target: last_touched_target.as_ref(),
                recent_touch_targets: &recent_touch_targets,
                input_sources: &self.input_sources,
                input_gains: &self.input_state.gains,
                input_level: &mut self.input_state.level,
                bound_input_picks: &bound_input_picks,
                input_offers: &input_offers,
                instrument_plugins: &instrument_plugins,
                dragged_plugin_kind,
                active_takes: &self.takes.active_takes,
                dragging: &mut self.dragging,
                loaded_clip: &mut self.loaded_clip,
                selected_instance: &mut self.clip_selection,
                track_rename: &mut self.renames.track_rename,
                track_rename_group: &mut self.renames.track_rename_group,
                group_menus: &group_menus,
                fold_members: &fold_members,
                eraser_stroke,
                eraser_click,
                eraser_first_frame,
                row_height: config.standard_height,
                layout_config: config,
                select_box,
                tool,
                actions: &mut actions,
            };

            // The Reference tracks' strip, pinned at the pane's floor below the footer: the same
            // rows, scroll and zoom as the list above it. Added first, so it sits lowest.
            // Its floor is padded by what Master's pane sticks out above the effects pane, so
            // the Mixer's strip (directly above Master) and this one are level row for row.
            let strip_height = self.tracks_view.track_layout.reference_height();
            let strip_panel_height = strip_height + super::mixer::MASTER_PANE_LINE_OFFSET;
            let mut strip_rows = segment_rows::SegmentRows::default();
            let mut strip_rect = egui::Rect::NOTHING;
            #[cfg(test)]
            let mut drop_line_rect = None;
            if strip_height > 0.0 {
                strip_rect = egui::Panel::bottom("tracks_reference_strip")
                    .exact_size(strip_panel_height)
                    .frame(egui::Frame::new())
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        ui.painter().hline(
                            ui.max_rect().x_range(),
                            ui.max_rect().top(),
                            egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()),
                        );
                        let area = ui.max_rect();
                        strip_rows = segment_rows::draw_segment_rows(
                            ui,
                            &mut self.tracks,
                            &self.tracks_view.track_layout,
                            crate::track_layout::Segment::Reference,
                            area.min,
                            area.width(),
                            &mut row,
                        );
                        segment_rows::collapsed_band_clicks(
                            ui,
                            &self.tracks,
                            std::mem::take(&mut strip_rows.collapsed_bands),
                            &mut row,
                        );
                    })
                    .response
                    .rect;
            }

            // No Reference yet and an audio file in the air: the drop line holds the strip's place.
            if drop_line {
                let line = egui::Panel::bottom("tracks_reference_drop_line")
                    .exact_size(drop_zones::REFERENCE_DROP_LINE_HEIGHT)
                    .frame(egui::Frame::new())
                    .show_separator_line(false)
                    .show_inside(ui, |ui| ui.max_rect())
                    .inner;
                drop_zones::draw_reference_drop_line(
                    ui,
                    line,
                    pointer_pos,
                    pointer_released,
                    row.actions,
                );
                #[cfg(test)]
                {
                    drop_line_rect = Some(line);
                }
            }

            // A draggable indicator of where the view sits in the song.
            // Reserved as a bottom panel before the scroll area so it's pinned
            // to the pane's floor rather than sitting under the last row.
            const TRACKS_SCROLLBAR_HEIGHT: f32 = 10.0;
            const TRACKS_SCROLLBAR_PADDING: f32 = 3.0;
            let footer_rect = egui::Panel::bottom("tracks_scrollbar_panel")
                .exact_size(TRACKS_SCROLLBAR_HEIGHT + TRACKS_SCROLLBAR_PADDING * 2.0)
                .frame(egui::Frame::new())
                .show_separator_line(false)
                .show_inside(ui, |ui| {
                    // A filled, bordered footer strip so it reads as a fixed
                    // sub-pane the list scrolls under.
                    let footer_rect = ui.max_rect();
                    ui.painter()
                        .rect_filled(footer_rect, 0.0, ui.visuals().faint_bg_color);
                    ui.painter().hline(
                        footer_rect.x_range(),
                        footer_rect.top(),
                        egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()),
                    );
                    ui.add_space(TRACKS_SCROLLBAR_PADDING);
                    row_frame(ui, TRACKS_SCROLLBAR_HEIGHT, |ui| {
                        row_prefix_spacer(ui, TRACKS_SCROLLBAR_HEIGHT);
                        let (scrollbar_rect, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), TRACKS_SCROLLBAR_HEIGHT),
                            egui::Sense::hover(),
                        );
                        draw_horizontal_scrollbar(
                            ui,
                            scrollbar_rect,
                            total_bars,
                            beats_per_bar,
                            self.tracks_view.tracks_visible_bars,
                            &mut self.tracks_view.tracks_scroll_beats,
                        );
                    });
                })
                .response
                .rect;

            // The lanes' left edge, measured from the ruler (laid out with
            // the same `row_prefix_spacer` columns as every row's header),
            // so the separator and drop zones follow any column or width
            // change. Unscrolled, it is exactly beat 0.
            let mut header_split_x: Option<f32> = None;
            // The add row and ruler, for the below-the-tracks drop zones,
            // which reach past the scroll area's content.
            let mut add_row_rect: Option<egui::Rect> = None;
            let mut ruler_rect = egui::Rect::NOTHING;
            // Every drawn row, for the box to find the tracks it spans.
            let mut box_rows: Vec<(u64, egui::Rect)> = Vec::new();
            let mut box_tempo_row: Option<egui::Rect> = None;
            #[cfg(test)]
            let mut layout_probe = TracksLayoutProbe::default();
            let scroll_output =
                egui::ScrollArea::vertical()
                    .id_salt("tracks_scroll")
                    .show(ui, |ui| {
                        // The rows' own spacing, identical to the Mixer's, so
                        // the ruler and the add row sit where they always have.
                        ui.spacing_mut().item_spacing.y = config.track_spacing;

                        // Ruler: reserves the same knob/name/mute width as the
                        // rows below so its timeline starts at the same x.
                        let mut ruler = egui::Rect::NOTHING;
                        row_frame(ui, RULER_HEIGHT, |ui| {
                            row_prefix_spacer(ui, RULER_HEIGHT);
                            let (ruler_rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), RULER_HEIGHT),
                                egui::Sense::hover(),
                            );
                            row.actions.ruler = draw_ruler(
                                ui,
                                ruler_rect,
                                RulerCtx {
                                    meter,
                                    total_bars: total_bars.ceil() as u32,
                                    view,
                                    playhead_beats: self.playhead_beats,
                                    playing: self.playing,
                                    visuals: &visuals,
                                    loop_range: self.song_loop.active(),
                                    grid: snap_grid,
                                    snap: effective_snap,
                                    greyed: &[],
                                    beat_ticks: false,
                                    max_beat: None,
                                    secondary_band,
                                    sections: &section_spans,
                                },
                            );
                            ruler = ruler_rect;
                        });
                        // The sections row sits under the ruler while the song has a section.
                        let sections_rect = sections_height.map(|h| {
                            ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), h),
                                egui::Sense::hover(),
                            )
                            .0
                        });
                        // The tempo row sits under it; its height is the Mixer's too
                        // (`timeline_header_height`). Drawn after the rows so its "+" on a
                        // collapsed line wins the press over its neighbours.
                        let tempo_rect = tempo_height.map(|h| {
                            ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), h),
                                egui::Sense::hover(),
                            )
                            .0
                        });
                        #[cfg(test)]
                        {
                            layout_probe.tempo_row = tempo_rect;
                        }
                        let split_x = ruler.left();
                        let sections_lane = sections_rect.map(|rect| {
                            egui::Rect::from_x_y_ranges(split_x..=rect.right(), rect.y_range())
                        });
                        if let Some(lane) = sections_lane {
                            let sections_view = SectionsView {
                                lane,
                                view,
                                sections: &self.sections.list,
                                selected: self.sections.selected,
                                bar_beats: beats_per_bar,
                                grid: snap_grid,
                                snap: self.snap_enabled,
                                precision: snap_bypass_held,
                            };
                            row.actions.sections = draw_sections_lane(ui, &sections_view);
                            self.tracks_view.selected_section_rect = self
                                .sections
                                .list
                                .iter()
                                .find(|s| Some(s.id) == self.sections.selected)
                                .map(|s| sections_view.bar(&s.placement));
                        }
                        #[cfg(test)]
                        {
                            layout_probe.sections_row = sections_rect;
                        }
                        row.header_split_x = split_x;
                        header_split_x = Some(split_x);
                        self.tracks_view.lanes_left = Some(split_x);
                        #[cfg(test)]
                        {
                            layout_probe.ruler = ruler;
                        }

                        // Every row's place comes from the one layout pass the
                        // Mixer reads too (`track_layout`), stacked from just
                        // below the ruler; only rows on screen are drawn. The
                        // Reference tracks' rows are the pinned strip's.
                        let rows_origin = ui.cursor().min;
                        let rows_width = ui.available_width();
                        let on_screen = ui.clip_rect();
                        let drawn = segment_rows::draw_segment_rows(
                            ui,
                            &mut self.tracks,
                            &self.tracks_view.track_layout,
                            crate::track_layout::Segment::Main,
                            rows_origin,
                            rows_width,
                            &mut row,
                        );
                        let row_rects = drawn.row_rects;
                        let lane_rects = drawn.lane_rects;
                        if let Some(id) = self.tracks_view.scroll_to_track.take() {
                            let layout = &self.tracks_view.track_layout;
                            let row = self.tracks.iter().position(|t| t.id == id).and_then(|i| layout.row(i));
                            // A Reference row sits in the pinned strip, which never scrolls.
                            if let Some(row) = row.filter(|r| r.segment == crate::track_layout::Segment::Main) {
                                ui.scroll_to_rect(row.rect(rows_origin, rows_width), None);
                            }
                        }
                        #[cfg(test)]
                        {
                            layout_probe.rows = drawn.drawn;
                            layout_probe.reference_rows = strip_rows.drawn;
                        }
                        box_tempo_row = tempo_rect;
                        if let Some(rect) = tempo_rect {
                            let view_state = TempoRowView {
                                rect,
                                split_x,
                                view,
                                state: tempo_state,
                                row_selected: row.selection.is_tempo_row(),
                                layout: &config,
                                instances: &self.tempo_row.instances,
                                library: row.libs.automation,
                                waiting: row.libs.waiting,
                                map: &row.libs.map,
                                start_bpm: row.tempo_bpm,
                                meter,
                                total_bars: total_bars.ceil() as u32,
                                grid_division: row.grid_division,
                                grid: snap_grid,
                                snap: effective_snap,
                                overlays: row.overlays,
                                playhead_beats: row.playhead_beats,
                                playing: row.playing,
                                pointer_pos,
                                pointer_released,
                                dragging: row.dragging.as_ref(),
                                selected: row
                                    .selected_instance
                                    .iter()
                                    .filter(|sel| sel.owner == SelectionOwner::TempoRow)
                                    .map(|sel| sel.instance_id)
                                    .collect(),
                                select_box,
                                eraser: eraser_stroke.map(|stroke| EraserStroke {
                                    stroke,
                                    click: eraser_click,
                                }),
                                set_drag: row.set_drag,
                                disabled: tempo_disabled,
                            };
                            let out = draw_tempo_row(ui, &view_state);
                            row.actions.tempo = out;
                        }
                        // What follows the rows starts where the stack ends,
                        // however many of them were drawn.
                        let rows_end = rows_origin.y + self.tracks_view.track_layout.content_height();
                        ui.add_space((rows_end - ui.cursor().min.y).max(0.0));
                        segment_rows::collapsed_band_clicks(
                            ui,
                            &self.tracks,
                            drawn.collapsed_bands,
                            &mut row,
                        );
                        // After the loop, which holds the tracks mutably;
                        // the gutter has nothing else in it to cover.
                        for (id, row_rect) in &row_rects {
                            if on_screen.intersects(*row_rect) {
                                indent::draw_indent_bars(
                                    ui,
                                    &self.tracks,
                                    *id,
                                    &row_visuals,
                                    *row_rect,
                                    &config,
                                );
                            }
                        }
                        reorder::draw_track_drop_indicator(
                            ui,
                            &self.tracks,
                            &self.selection,
                            row.dragging.as_ref(),
                            &row_rects,
                            (pointer_pos, pointer_released),
                            &config,
                            row.actions,
                        );

                        // The "add track" slot sits right after the last track: no
                        // border, no lane, just the button aligned with a real row's
                        // name column.
                        let add_rect = row_frame(ui, config.standard_height, |ui| {
                            ui.allocate_exact_size(
                                egui::vec2(HEADER_GUTTER_WIDTH, KNOB_SIZE),
                                egui::Sense::hover(),
                            );
                            ui.allocate_exact_size(
                                egui::vec2(INPUT_KNOB_COL_WIDTH, KNOB_SIZE),
                                egui::Sense::hover(),
                            );

                            // The name pill's height and left edge, as wide as its label, in
                            // the DAW chrome's colours.
                            let response = super::widgets::pill_sized(
                                ui,
                                ADD_TRACK_LABEL,
                                egui::vec2(super::widgets::pill_width(ui, ADD_TRACK_LABEL), KNOB_SIZE),
                                false,
                                crate::theme::palette().daw_accent,
                                true,
                            );
                            let popup_id = add_track_popup_id();
                            if response.clicked() {
                                egui::Popup::toggle_id(ui.ctx(), popup_id);
                            }
                            let highlight_id = popup_id.with("highlight");
                            let shown = picker_popup(popup_id, &response, 160.0, |ui| {
                                // A bare "+ Instrument track"; picking a plugin is the
                                // empty track's name button's job.
                                let kinds = [
                                    ("+ Instrument track", PickedInstrument::EmptyInstrument, ""),
                                    ("+ Samples track", PickedInstrument::Sample, ""),
                                    ("+ Recording track", PickedInstrument::Recording, ""),
                                    ("+ Automation track", PickedInstrument::Automation, ""),
                                    ("+ Bus", PickedInstrument::Bus, ""),
                                    ("+ Group", PickedInstrument::Group, "tracks.add_group"),
                                    (
                                        "+ Reference track",
                                        PickedInstrument::Reference,
                                        "tracks.add_reference",
                                    ),
                                ];
                                let rows = kinds.len();
                                // (row, scroll the add row into view): set by Ctrl+T.
                                let mut key_row: Option<(usize, bool)> =
                                    ui.data(|d| d.get_temp(highlight_id));
                                let (down, up, enter) = ui.input_mut(|i| {
                                    let none = egui::Modifiers::NONE;
                                    (
                                        i.consume_key(none, egui::Key::ArrowDown),
                                        i.consume_key(none, egui::Key::ArrowUp),
                                        i.consume_key(none, egui::Key::Enter),
                                    )
                                });
                                if let Some((at, scroll)) = &mut key_row {
                                    *at = (*at + usize::from(down) + rows - usize::from(up)) % rows;
                                    if std::mem::take(scroll) {
                                        response.scroll_to_me(None);
                                    }
                                    let state = (*at, *scroll);
                                    ui.data_mut(|d| d.insert_temp(highlight_id, state));
                                }
                                for (i, (label, kind, hover)) in kinds.into_iter().enumerate() {
                                    let marked = key_row.is_some_and(|(at, _)| at == i);
                                    // not a pill: menu entry
                                    let mut item = ui.add(egui::Button::new(label).selected(marked));
                                    if !hover.is_empty() {
                                        item = item.on_hover_text(texts::text(hover));
                                    }
                                    if item.clicked() || (enter && marked) {
                                        row.actions.new_track_slot = Some(kind);
                                        egui::Popup::close_id(ui.ctx(), popup_id);
                                    }
                                }
                            });
                            if shown.is_none() {
                                ui.data_mut(|d| d.remove_temp::<(usize, bool)>(highlight_id));
                            }
                        });

                        #[cfg(test)]
                        {
                            layout_probe.add_slot = add_rect;
                        }
                        add_row_rect = Some(add_rect);
                        ruler_rect = ruler;
                        // Last, after the rows (and before the scrollbar the area adds), so the
                        // Cut tool's overlay takes the press from them and not from the bar.
                        finish_cut(
                            ui,
                            CutOverlay {
                                cutting,
                                lanes_area: egui::Rect::from_x_y_ranges(
                                    split_x..=ruler.right(),
                                    on_screen.y_range(),
                                )
                                .intersect(on_screen),
                                rows: &lane_rects,
                                view,
                                snap: self.snap_enabled,
                                grid: snap_grid,
                            },
                            row.actions,
                        );
                        box_rows = lane_rects;
                    });
            self.tracks_view.tracks_scroll_y = scroll_output.state.offset.y;
            // The strip's own Cut overlay: a cut line never spans both segments.
            if let Some(split_x) = header_split_x.filter(|_| strip_rect.is_positive()) {
                finish_cut(
                    ui,
                    CutOverlay {
                        cutting,
                        lanes_area: egui::Rect::from_x_y_ranges(
                            split_x..=ruler_rect.right(),
                            strip_rect.y_range(),
                        )
                        .intersect(ui.clip_rect()),
                        rows: &strip_rows.lane_rects,
                        view,
                        snap: self.snap_enabled,
                        grid: snap_grid,
                    },
                    &mut actions,
                );
            }
            // After the rows, so no lane's own hover cursor overrides it.
            if matches!(self.dragging, Some(DragPayload::TrackReorder { .. })) {
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if let (Some(split_x), Some(add_rect)) = (header_split_x, add_row_rect) {
                draw_below_tracks_drop_zones(
                    ui,
                    self.dragging.as_ref().map(|d| (d, dragged_plugin_kind)),
                    &mut actions,
                    BelowTracksLayout {
                        add_row: add_rect,
                        visible: egui::Rect::from_min_max(
                            scroll_output.inner_rect.min,
                            egui::pos2(scroll_output.inner_rect.right(), footer_rect.top()),
                        ),
                        split_x,
                        ruler: ruler_rect,
                        select_box,
                    },
                    view,
                    pointer_pos,
                    pointer_released,
                );
            }
            if let (true, Some(split_x), Some(add_rect)) =
                (os_drag.hovering, header_split_x, add_row_rect)
            {
                self.paint_os_drop_target(
                    ui,
                    os_drag.hovered,
                    split_x,
                    &box_rows,
                    egui::Rect::from_min_max(
                        egui::pos2(split_x, add_rect.top()),
                        egui::pos2(ruler_rect.right(), footer_rect.top()),
                    ),
                );
            }
            if let Some(split_x) = header_split_x {
                let lanes_area = egui::Rect::from_min_max(
                    egui::pos2(split_x, scroll_output.inner_rect.top()),
                    egui::pos2(ruler_rect.right(), footer_rect.top()),
                );
                finish_box_select(
                    ctx,
                    select_box,
                    lanes_area,
                    &box_rows,
                    box_tempo_row,
                    view,
                    &mut actions,
                );
            }
            // Editor windows open halfway between the click and this area.
            if let Some(split_x) = header_split_x {
                self.window_placements
                    .set_lane_area(egui::Rect::from_min_max(
                        egui::pos2(split_x, scroll_output.inner_rect.top()),
                        egui::pos2(scroll_output.inner_rect.right(), footer_rect.bottom()),
                    ));
            }

            // The dark header/lane separator, from the ruler down to the
            // top of the footer (it stops short of the scrollbar strip). Painted after the rows, on
            // the panel's own layer: above row tints and lanes, below every
            // popup and window. Paint only, so it never takes input.
            if let Some(split_x) = header_split_x {
                let separator = tracks_separator_rect(
                    split_x,
                    egui::Rangef::new(scroll_output.inner_rect.top(), footer_rect.top()),
                    TRACKS_SEPARATOR_WIDTH,
                    ctx.pixels_per_point(),
                );
                ui.painter()
                    .rect_filled(separator, 0.0, theme::palette().tracks_separator);
                if strip_rect.is_positive() {
                    let strip_separator = tracks_separator_rect(
                        split_x,
                        strip_rect.y_range(),
                        TRACKS_SEPARATOR_WIDTH,
                        ctx.pixels_per_point(),
                    );
                    ui.painter()
                        .rect_filled(strip_separator, 0.0, theme::palette().tracks_separator);
                }
                #[cfg(test)]
                {
                    layout_probe.split_x = split_x;
                    layout_probe.separator = separator;
                    layout_probe.footer = footer_rect;
                    layout_probe.drop_line = drop_line_rect;
                    ctx.data_mut(|d| {
                        d.insert_temp(egui::Id::new(TracksLayoutProbe::ID), layout_probe)
                    });
                }
            }

            self.apply_tracks_pane_actions(actions, ctx, view, pointer_pos, effective_snap);
        });
        if !self.browser_active {
            super::widgets::keyboard_frame(ui, central.response.rect);
        }

        self.draw_clip_rename_popup(ctx);
        self.draw_section_name_popup(ctx);
        self.draw_feedback_confirm(ctx);
        self.draw_delete_confirm(ctx);
    }

    /// The main window's F2 / Ctrl+R: [`Self::rename_selection`]. Main
    /// window only (a Drum Kit window renames its own pad; other windows
    /// have nothing to), never while a text field has focus.
    pub(crate) fn handle_rename_shortcut(&mut self, ctx: &egui::Context) {
        if super::widgets::rename_shortcut_pressed(ctx) {
            self.rename_selection();
        }
    }

    /// F2 / Ctrl+R in the main window renames what is selected there: the
    /// Browser's selected row while the Browser is active, otherwise the
    /// selected placement (its library clip), otherwise every selected
    /// track, otherwise the loop area (named into a section). A selected section comes right
    /// after the Browser. Returns whether a rename opened.
    pub(crate) fn rename_selection(&mut self) -> bool {
        if self.browser_active {
            return self.rename_browser_selection();
        }
        if let Some(id) = self.sections.selected {
            let anchor = self.tracks_view.selected_section_rect;
            self.start_section_name(
                crate::app_state::SectionName::Section(id),
                anchor,
                "Rename Section",
            );
            return true;
        }
        // A tempo clip selected while the row is inert is not renamed by key either.
        let row_locked = self.tempo_from_outside()
            && self
                .clip_selection
                .focus()
                .is_some_and(|sel| sel.owner == crate::app_clips::SelectionOwner::TempoRow);
        if row_locked {
            return false;
        }
        if let Some(clip) = self.selected_placed_clip() {
            let name = self.clip_libraries().name(clip).unwrap_or_default();
            self.start_clip_rename(clip, name, self.tracks_view.selected_clip_rect);
            return true;
        }
        let ids = self.selection.track_ids().to_vec();
        // The field opens on the focus track, the one last clicked.
        let Some(field_on) = self
            .selection
            .focus()
            .filter(|id| ids.contains(id))
            .or_else(|| ids.first().copied())
        else {
            // Nothing else to rename: the loop area, as a new section.
            return self.start_loop_area_name(self.tracks_view.loop_band);
        };
        let Some(track) = self.tracks.iter().find(|t| t.id == field_on) else {
            return false;
        };
        self.renames
            .track_rename
            .start(track.id, track.name.clone());
        self.renames.track_rename_group = ids;
        true
    }

    /// Opens the clip rename popup for `clip`, just above `anchor` (the
    /// placement it was opened on) when given.
    pub(crate) fn start_clip_rename(
        &mut self,
        clip: ClipRef,
        name: String,
        anchor: Option<egui::Rect>,
    ) {
        if !self.clip_is_there(clip) {
            return;
        }
        self.renames.clip_rename.start_selecting_all(clip, name);
        self.renames.clip_rename_anchor = anchor;
    }

    /// The floating rename dialog for `clip_rename` (a placed instance's
    /// rename click or F2 / Ctrl+R, or a Browser sample clip's Rename). A
    /// floating window because neither has a fixed on-screen slot to edit
    /// in and the rename is a library-level operation; for a placement it
    /// sits just above it.
    fn draw_clip_rename_popup(&mut self, ctx: &egui::Context) {
        let Some(&clip_ref) = self.renames.clip_rename.target() else {
            return;
        };
        let anchor = self.renames.clip_rename_anchor;
        let popup = self
            .renames
            .clip_rename
            .popup(ctx, "clip_rename_popup", "Rename Clip", anchor);
        if let Some(desired) = popup {
            let _ = match clip_ref {
                ClipRef::Midi(id) => self.rename_midi_clip(id, &desired),
                ClipRef::Sample(id) => self.rename_sample_clip(id, &desired),
                ClipRef::Automation(id) => self.rename_automation_clip(id, &desired),
            };
        }
    }
}

/// Regression coverage for lane instance interactions (position/grow/
/// shrink via drag), added alongside the bugs they caught.
#[cfg(test)]
mod row_drop_target_tests;

#[cfg(test)]
mod crossfade_drawing_tests;

#[cfg(test)]
mod waveform_law_tests;

#[cfg(test)]
mod groovebox_pattern_wins_tests;

#[cfg(test)]
mod timeline_span_tests;

#[cfg(test)]
mod midi_instance_drag_tests;

#[cfg(test)]
mod mute_solo_vertical_centering_tests;

#[cfg(test)]
mod track_color_coding_tests;

#[cfg(test)]
mod armed_pulse_tests;

#[cfg(test)]
mod midi_take_visual_tests;

#[cfg(test)]
mod row_background_tests;

/// Coverage for the lane's own automation-editing plumbing (`plans/
/// 20260919.WaveformLodAndInlineAutomation.md` Part B): coordinate
/// round-trips for `AutomationLaneMap`, and the priority-ordering/
/// routing decisions that are this file's own responsibility rather than
/// `ui/automation_ui.rs`'s domain rules (already covered by that module's
/// own tests for `classify_automation_press`, `interior_point_near`,
/// `delete_point` and `should_add_point_on_double_click`).
#[cfg(test)]
mod automation_lane_tests;

#[cfg(test)]
mod central_panel_smoke_tests;

#[cfg(test)]
mod voice_info_readout_tests;

#[cfg(test)]
mod tracks_drop_zone_tests;

#[cfg(test)]
mod lane_click_tests;

#[cfg(test)]
mod sections_lane_tests;

#[cfg(test)]
mod name_pill_tests;

#[cfg(test)]
mod automation_lane_gestures_tests;

#[cfg(test)]
mod tempo_row_tests;

#[cfg(test)]
mod cut_tool_tests;

#[cfg(test)]
mod listen_tool_tests;
#[cfg(test)]
mod paint_tool_tests;
#[cfg(test)]
mod tracks_tool_tests;
