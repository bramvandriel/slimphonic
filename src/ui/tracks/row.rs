//! One Tracks-pane row: its background, its header (reorder handle,
//! input knob, name button, mute/solo) and its lane, plus the whole-row
//! drop and reorder checks. Plain functions over a `RowCtx`, not
//! `SlimphonicApp` methods: the row loop holds `self.tracks.iter_mut()`,
//! so a row only gets the specific app fields it needs, borrowed
//! disjointly (`StyleGuideAndTips.md` section 16). Anything needing the
//! whole app goes through `row.actions`, applied after the loop.

use super::*;
use crate::app_inputs::ActiveTake;
use crate::audio_input::{InputChannels, InputSource};
use std::collections::HashMap;

/// Everything one row reads or writes outside its own `Track`.
pub(super) struct RowCtx<'a> {
    pub view: TimelineView,
    pub visuals: &'a egui::Visuals,
    pub libs: &'a ClipLibraries<'a>,
    pub selected: Option<usize>,
    pub effective_snap: bool,
    pub grid_division: u32,
    pub time_sig_num: u32,
    pub total_bars: f32,
    pub beats_per_bar: f32,
    pub playhead_beats: f32,
    pub playing: bool,
    pub recording: bool,
    pub ui_time: f64,
    pub tempo_bpm: f32,
    pub pointer_pos: Option<egui::Pos2>,
    pub pointer_released: bool,
    /// The dragged clip's length and grab offset, for the landing preview.
    pub dragging_clip_len: Option<f32>,
    pub dragging_grab_offset_beats: f32,
    pub next_midi_instance_id: u64,
    pub next_sample_instance_id: u64,
    pub next_automation_instance_id: u64,
    pub automation_target_params: &'a [parameters::Parameter],
    pub last_touched_target: Option<&'a (parameters::ParameterId, String)>,
    pub input_sources: &'a [InputSource],
    pub bound_input_picks: &'a HashMap<(String, InputChannels), (u64, String)>,
    pub available_plugins: &'a [AnyPluginInfo],
    pub active_takes: &'a HashMap<u64, ActiveTake>,
    pub dragging: &'a mut Option<DragPayload>,
    pub loaded_clip: &'a mut Option<ClipRef>,
    pub selected_instance: &'a mut Option<crate::app_clips::SelectedClipInstance>,
    pub renaming_track: &'a mut Option<usize>,
    pub rename_buffer: &'a mut String,
    pub rename_needs_focus: &'a mut bool,
    pub track_long_press: &'a mut Option<(usize, f64)>,
    pub actions: &'a mut TracksPaneActions,
}

/// The row's selection click target (registered before its content so
/// real widgets still win hit-testing) and its tint: selected, or pulsing
/// with the tempo while armed.
pub(super) fn draw_row_background(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    row: &mut RowCtx<'_>,
) {
    // The full row is always a click target for selecting the
    // track, registered before the row's content so the real
    // widgets still win hit-testing; this catches the gaps.
    let bg_rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(ui.available_width(), ROW_HEIGHT),
    );
    let bg_response = ui.interact(
        bg_rect,
        ui.id().with(("track_row_bg", i)),
        egui::Sense::click(),
    );
    if bg_response.clicked() {
        row.actions.select_track_idx = Some(i);
    }
    let armed_not_recording = track
        .audio_input
        .as_ref()
        .is_some_and(|b| b.arm != ArmState::Off)
        && !row.active_takes.contains_key(&track.id);
    // The row's regular resting tint (also what a
    // selected row shows, flat): a muted, panel-mixed
    // version of the track's own bright color, not the
    // bright color itself. The pulse below keeps this
    // exact color and varies its own *transparency*
    // instead, fading into the panel background rather
    // than to black.
    let regular_tint = blend_color(ui.visuals().panel_fill, track_color(track), 0.15);
    if armed_not_recording {
        // An armed-but-not-yet-recording track's row
        // pulses with the tempo -- the rate itself
        // tells you how close to actually recording it
        // is (`armed_pulse_period_beats`'s own doc
        // comment has the three tiers). Takes priority
        // over the plain "selected" tint below on
        // purpose: arming a track normally selects it
        // too (the input dialog only opens once
        // selected), so without this the pulse was
        // invisible on exactly the track a user had
        // just armed -- the one case they'd actually be
        // watching it on.
        let period_beats = armed_pulse_period_beats(row.recording, row.playing, row.beats_per_bar);
        let fraction = armed_pulse_fraction(
            row.playing,
            row.playhead_beats,
            row.ui_time,
            row.tempo_bpm,
            period_beats,
        );
        let alpha = (fraction.clamp(0.0, 1.0) * 255.0).round() as u8;
        let tint = egui::Color32::from_rgba_unmultiplied(
            regular_tint.r(),
            regular_tint.g(),
            regular_tint.b(),
            alpha,
        );
        ui.painter().rect_filled(bg_rect, 0.0, tint);
        ui.ctx().request_repaint();
    } else if row.selected == Some(i) {
        ui.painter().rect_filled(bg_rect, 0.0, regular_tint);
    }
}

/// Reorder handle, input knob (or its reserved space), the kind-specific
/// name button, and mute/solo.
pub(super) fn draw_row_header(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut Track,
    row: &mut RowCtx<'_>,
) {
    let (handle_rect, handle_response) = ui.allocate_exact_size(
        egui::vec2(REORDER_HANDLE_WIDTH, KNOB_SIZE),
        egui::Sense::click_and_drag(),
    );
    // Primary-scoped: `Response::dragged`/`drag_
    // started` are button-agnostic by default, so a
    // middle-mouse pan gesture starting on this
    // handle would otherwise also kick off a track
    // reorder (the same bug class already fixed for
    // the clip lane and the Effects chain elsewhere
    // this session).
    if handle_response.hovered() || handle_response.dragged_by(egui::PointerButton::Primary) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    ui.painter().text(
        handle_rect.center(),
        egui::Align2::CENTER_CENTER,
        "☰",
        egui::FontId::proportional(12.0),
        ui.visuals().weak_text_color(),
    );
    if handle_response.drag_started_by(egui::PointerButton::Primary) {
        // Applied after the row loop: the drag
        // moves tracks live but undoes as one step.
        row.actions.push_undo_for_reorder = true;
        *row.dragging = Some(DragPayload::TrackReorder { from_idx: i });
    }
    if handle_response.clicked() {
        row.actions.select_track_idx = Some(i);
    }

    if track_shows_input_knob(track) {
        // A bound Recording track shows a VU disc
        // behind the same knob so incoming signal
        // and clipping are visible at all times,
        // armed or not; a plain Instrument track keeps
        // its bare knob.
        let knob_response = match track.track.input_capture() {
            Some(capture) => {
                let peak = capture.peak();
                let held_db = track
                    .input_vu_peak_hold
                    .update(metering::dbfs_peak(&[peak]), ui.input(|inp| inp.stable_dt));
                let vu_t = metering::vu_fraction(
                    held_db,
                    metering::VU_DARK_AT_DBFS,
                    metering::VU_FULL_AT_DBFS,
                );
                let vu_fill = if held_db <= metering::VU_SILENT_AT_DBFS {
                    egui::Color32::BLACK
                } else {
                    name_color::scale_lightness(track_color(track), vu_t)
                };
                vu_knob_ui(
                    ui,
                    egui::Id::new(("track_vol", i)),
                    &mut track.input_volume,
                    0.0,
                    crate::VOLUME_MAX,
                    KnobSize::L,
                    crate::DEFAULT_VOLUME,
                    crate::ui::HOST_PERCENT_FORMAT,
                    Some(vu_fill),
                    held_db >= metering::VU_FULL_AT_DBFS,
                    None,
                )
            }
            None => knob_ui(
                ui,
                egui::Id::new(("track_vol", i)),
                &mut track.input_volume,
                0.0,
                crate::VOLUME_MAX,
                KnobSize::L,
                crate::DEFAULT_VOLUME,
                crate::ui::HOST_PERCENT_FORMAT,
                None,
                None,
            ),
        };
        if knob_response.clicked() {
            row.actions.select_track_idx = Some(i);
        }
    } else {
        // No input to trim on a Bus/Sample/Automation
        // track: reserve the width so columns line up.
        let (_, resp) =
            ui.allocate_exact_size(egui::vec2(KNOB_SIZE, KNOB_SIZE), egui::Sense::click());
        if resp.clicked() {
            row.actions.select_track_idx = Some(i);
        }
    }

    draw_name_button(ui, i, track, row);
    draw_mute_solo(ui, i, track, row);
}

/// The name column: an inline rename field while renaming, otherwise the
/// kind's name button (Automation: target picker; Recording: input
/// dialog; Instrument/Bus/Samples: select-then-open) with its context
/// menu and long-press-to-rename.
fn draw_name_button(ui: &mut egui::Ui, i: usize, track: &mut Track, row: &mut RowCtx<'_>) {
    if *row.renaming_track == Some(i) {
        // `add_sized` centers only the TextEdit's box;
        // the text inside stays top-left unless told
        // otherwise, so the name would jump on rename.
        let response = ui.add_sized(
            [NAME_COL_WIDTH, KNOB_SIZE],
            egui::TextEdit::singleline(&mut *row.rename_buffer)
                .horizontal_align(egui::Align::Center)
                .vertical_align(egui::Align::Center),
        );
        if *row.rename_needs_focus {
            response.request_focus();
            *row.rename_needs_focus = false;
        }
        let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
        let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
        if response.lost_focus() && enter {
            let candidate = row.rename_buffer.trim().to_string();
            if crate::is_reasonable_name(&candidate) {
                row.actions.rename_commit = Some((i, candidate));
            }
            *row.renaming_track = None;
        } else if escape || (response.lost_focus() && !enter) {
            *row.renaming_track = None;
        }
    } else if track.kind == crate::TrackKind::Automation {
        // An Automation track's name is its button
        // (via `draw_track_name_button`); clicking it
        // opens the "connect" picker directly.
        // The name reads as the targets: one shown by
        // name, several as a count.
        let target_names: Vec<String> = track
            .automation_targets
            .iter()
            .map(|id| {
                row.automation_target_params
                    .iter()
                    .find(|p| p.id == *id)
                    .map(|p| p.display_name.clone())
                    .unwrap_or_else(|| "(missing)".to_string())
            })
            .collect();
        let popup_id = egui::Id::new(("automation_targets_popup", track.id));
        let highlight = track_color(track);
        let name_response = draw_track_name_button(
            ui,
            row.selected == Some(i),
            highlight,
            &truncate_label(&track.name, NAME_MAX_CHARS),
        );
        // Same select-then-open shape as every other
        // track kind's name button, via the shared
        // `select_or_open` helper -- a double-click
        // always lands the popup open (never toggles
        // it closed), a click-again-once-selected
        // toggles it, same as before.
        match select_or_open(&name_response, row.selected == Some(i)) {
            SelectOpen::Open => {
                row.actions.select_track_idx = Some(i);
                if name_response.double_clicked() {
                    ui.memory_mut(|m| m.open_popup(popup_id));
                } else {
                    ui.memory_mut(|m| m.toggle_popup(popup_id));
                }
            }
            SelectOpen::Select => row.actions.select_track_idx = Some(i),
            SelectOpen::None => {}
        }
        let action = crate::ui::automation_targets_ui::draw_automation_targets_popup(
            ui,
            popup_id,
            &name_response,
            track.id,
            row.automation_target_params,
            &track.automation_targets,
            row.last_touched_target,
        );
        match action {
            Some(crate::ui::automation_targets_ui::AutomationTargetsAction::Add(id)) => {
                if !track.automation_targets.contains(&id) {
                    track.automation_targets.push(id);
                }
            }
            Some(crate::ui::automation_targets_ui::AutomationTargetsAction::Remove(id)) => {
                track.automation_targets.retain(|t| *t != id);
            }
            None => {}
        }
        draw_track_context_menu(
            &name_response,
            track_color_menu(track),
            |pick| row.actions.set_track_color = Some((i, pick)),
            || {
                *row.renaming_track = Some(i);
                *row.rename_buffer = track.name.clone();
                *row.rename_needs_focus = true;
            },
            || row.actions.remove_track_idx = Some(i),
            // No extra options for Automation yet.
            |_ui| {},
        );
        name_response.on_hover_text(match target_names.as_slice() {
            [] => "Not connected — click to add automation targets".to_string(),
            names => format!("Automating:\n{}", names.join("\n")),
        });
    } else if track.kind == crate::TrackKind::Recording {
        // A Recording track's name button opens the
        // input dialog once selected -- the same
        // "select first, open once already selected"
        // rule as an Instrument track's own editor.
        // A plain Samples track (`TrackKind::Sample`)
        // never reaches this branch -- it falls
        // through to the generic Instrument/Bus
        // "else" below, whose "click just selects"
        // path is exactly what a Samples track needs.
        let highlight = track_color(track);
        let name_response = draw_track_name_button(
            ui,
            row.selected == Some(i),
            highlight,
            &truncate_label(&track.name, NAME_MAX_CHARS),
        );
        let input_popup_id = egui::Id::new(("input_dialog_popup", track.id));
        // Same select-then-open shape as every other
        // track kind's name button, via the shared
        // `select_or_open` helper.
        match select_or_open(&name_response, row.selected == Some(i)) {
            SelectOpen::Open => {
                row.actions.select_track_idx = Some(i);
                row.actions.refresh_sources_requested = true;
                if name_response.double_clicked() {
                    ui.memory_mut(|m| m.open_popup(input_popup_id));
                } else {
                    ui.memory_mut(|m| m.toggle_popup(input_popup_id));
                }
            }
            SelectOpen::Select => row.actions.select_track_idx = Some(i),
            SelectOpen::None => {}
        }
        let action = audio_input_ui::draw_input_dialog_popup(
            ui,
            input_popup_id,
            &name_response,
            row.input_sources,
            track.id,
            track.audio_input.as_ref(),
            row.bound_input_picks,
        );
        match action {
            Some(InputDialogAction::Connect {
                source,
                channel_label,
                channels,
            }) => {
                row.actions.connect_input_action = Some((i, source, channel_label, channels));
            }
            Some(InputDialogAction::Disconnect) => {
                row.actions.disconnect_input_for = Some(i);
            }
            Some(InputDialogAction::SetArm(arm)) => {
                row.actions.set_arm_action = Some((i, arm));
            }
            Some(InputDialogAction::RecordNow) => {
                row.actions.record_now_for = Some(i);
            }
            None => {}
        }
        draw_track_context_menu(
            &name_response,
            track_color_menu(track),
            |pick| row.actions.set_track_color = Some((i, pick)),
            || {
                *row.renaming_track = Some(i);
                *row.rename_buffer = track.name.clone();
                *row.rename_needs_focus = true;
            },
            || row.actions.remove_track_idx = Some(i),
            // Arm-mode/Record now moved to the left-click
            // input dialog's own "Arm for recording"
            // column -- no extra options here anymore.
            |_ui| {},
        );
        let name_response = name_response.on_hover_text(match &track.audio_input {
            Some(binding) => {
                let underruns = track
                    .track
                    .input_capture()
                    .map(|c| c.underruns())
                    .unwrap_or(0);
                if underruns > 0 {
                    format!(
                        "Input: {} ({underruns} underrun(s) since connecting)",
                        binding.display_name
                    )
                } else {
                    format!("Input: {}", binding.display_name)
                }
            }
            None => "Not connected — click to pick an input".to_string(),
        });
        // Long-press (without dragging) to rename, same
        // as every other track kind.
        // `is_pointer_button_down_on`/`dragged` are
        // both button-agnostic (egui's own
        // `PointerEvent::Pressed`/`Released` match
        // arms ignore which button entirely), so a
        // middle-click-and-hold here would otherwise
        // arm and eventually fire this rename timer
        // too -- the same class of bug already fixed
        // for the clip lane, the Effects chain and
        // the reorder handle elsewhere this session.
        // No `is_pointer_button_down_on_by` exists on
        // `Response`, so the primary button's own
        // global down-state stands in for it.
        if name_response.is_pointer_button_down_on()
            && ui.input(|inp| inp.pointer.button_down(egui::PointerButton::Primary))
            && !name_response.dragged_by(egui::PointerButton::Primary)
        {
            let now = ui.input(|inp| inp.time);
            match *row.track_long_press {
                Some((idx, start)) if idx == i => {
                    if now - start >= LONG_PRESS_SECONDS {
                        *row.renaming_track = Some(i);
                        *row.rename_buffer = track.name.clone();
                        *row.rename_needs_focus = true;
                        *row.track_long_press = None;
                    }
                }
                _ => *row.track_long_press = Some((i, now)),
            }
        } else if row.track_long_press.map(|(idx, _)| idx) == Some(i) {
            *row.track_long_press = None;
        }
    } else {
        // Instrument and Bus share the name button;
        // only an empty Instrument slot's highlight
        // falls back to neutral grey.
        let highlight = track_color(track);
        let name_response = draw_track_name_button(
            ui,
            row.selected == Some(i),
            highlight,
            &truncate_label(&track.name, NAME_MAX_CHARS),
        );
        // An empty Instrument track's name button picks a
        // plugin through a combo-box-style popup.
        let is_empty_instrument = track.kind == crate::TrackKind::Instrument
            && matches!(track.slot, InstrumentSlot::Empty);
        let instrument_popup_id = egui::Id::new(("pick_instrument_popup", track.id));
        let shift_clicked = name_response.clicked() && ui.input(|inp| inp.modifiers.shift);
        if shift_clicked {
            *row.renaming_track = Some(i);
            *row.rename_buffer = track.name.clone();
            *row.rename_needs_focus = true;
            row.actions.select_track_idx = Some(i);
        } else if is_empty_instrument {
            if name_response.clicked() || name_response.double_clicked() {
                row.actions.select_track_idx = Some(i);
                ui.memory_mut(|m| m.open_popup(instrument_popup_id));
            }
        } else if track.kind != crate::TrackKind::Instrument {
            // Bus has no user-facing editor: a
            // click just selects.
            if name_response.clicked() || name_response.double_clicked() {
                row.actions.select_track_idx = Some(i);
            }
        } else {
            // The reference select-then-open shape
            // every other track kind's name button
            // now also goes through.
            match select_or_open(&name_response, row.selected == Some(i)) {
                SelectOpen::Open => {
                    row.actions.select_track_idx = Some(i);
                    row.actions.open_and_focus = Some(i);
                }
                SelectOpen::Select => row.actions.select_track_idx = Some(i),
                SelectOpen::None => {}
            }
        }
        if is_empty_instrument {
            picker_popup(ui, instrument_popup_id, &name_response, 160.0, |ui| {
                instrument_picker_ui(ui, row.available_plugins, false, |slot| {
                    row.actions.change_instrument_action = Some((i, slot))
                });
            });
        }
        draw_track_context_menu(
            &name_response,
            track_color_menu(track),
            |pick| row.actions.set_track_color = Some((i, pick)),
            || {
                *row.renaming_track = Some(i);
                *row.rename_buffer = track.name.clone();
                *row.rename_needs_focus = true;
            },
            || row.actions.remove_track_idx = Some(i),
            |ui| match track.kind {
                crate::TrackKind::Instrument => {
                    ui.separator();
                    ui.menu_button("Change Instrument", |ui| {
                        instrument_picker_ui(ui, row.available_plugins, true, |slot| {
                            row.actions.change_instrument_action = Some((i, slot))
                        });
                    });
                }
                crate::TrackKind::Bus => {
                    ui.separator();
                    if ui
                        .button("Clear incoming connections")
                        .on_hover_text("Unbind every other track currently routed into this bus")
                        .clicked()
                    {
                        row.actions.clear_incoming_connections_for = Some(track.id);
                        ui.close_menu();
                    }
                }
                _ => {}
            },
        );
        // Long-press (without dragging) to rename.
        // `is_pointer_button_down_on`/`dragged` are
        // both button-agnostic (egui's own
        // `PointerEvent::Pressed`/`Released` match
        // arms ignore which button entirely), so a
        // middle-click-and-hold here would otherwise
        // arm and eventually fire this rename timer
        // too -- the same class of bug already fixed
        // for the clip lane, the Effects chain and
        // the reorder handle elsewhere this session.
        // No `is_pointer_button_down_on_by` exists on
        // `Response`, so the primary button's own
        // global down-state stands in for it.
        if name_response.is_pointer_button_down_on()
            && ui.input(|inp| inp.pointer.button_down(egui::PointerButton::Primary))
            && !name_response.dragged_by(egui::PointerButton::Primary)
        {
            let now = ui.input(|inp| inp.time);
            match *row.track_long_press {
                Some((idx, start)) if idx == i => {
                    if now - start >= LONG_PRESS_SECONDS {
                        *row.renaming_track = Some(i);
                        *row.rename_buffer = track.name.clone();
                        *row.rename_needs_focus = true;
                        *row.track_long_press = None;
                    }
                }
                _ => *row.track_long_press = Some((i, now)),
            }
        } else if row.track_long_press.map(|(idx, _)| idx) == Some(i) {
            *row.track_long_press = None;
        }
    }
}

/// Mute and Solo, stacked in one column; an Automation track reserves the
/// space and draws nothing.
fn draw_mute_solo(ui: &mut egui::Ui, i: usize, track: &mut Track, row: &mut RowCtx<'_>) {
    // Mute (top) and Solo (bottom) stacked into the footprint
    // the single Mute button used to have. Mute lights red
    // whenever the track is silent for either reason
    // (`Track::effective_muted`); Solo lights green only
    // while this track's own toggle is on.
    const MUTE_BTN_HEIGHT: f32 = 15.0; // ~45% shorter than KNOB_SIZE (28px)
    const SOLO_BTN_HEIGHT: f32 = KNOB_SIZE - MUTE_BTN_HEIGHT - 1.0;
    const MUTE_SOLO_FONT_SIZE: f32 = 8.0; // ~40% smaller than the default button text
                                          // `allocate_ui_with_layout`, not `ui.scope`: the row's
                                          // `horizontal_centered` can only center a child whose rect
                                          // it pre-computes; `ui.scope` handed the full row height
                                          // and painted top-anchored. An Automation track reserves
                                          // the space and draws nothing (not an early return: it
                                          // still has a lane).
    if !track_shows_mute_solo(track.kind) {
        ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE), egui::Sense::hover());
    } else {
        ui.allocate_ui_with_layout(
            egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                // A plain `Button` floors its size at `interact_size`
                // and pads by `button_padding`, so the stacked pair
                // grew past `KNOB_SIZE` and broke row alignment.
                // Zeroing both lets the requested sizes win.
                ui.spacing_mut().interact_size = egui::Vec2::ZERO;
                ui.spacing_mut().button_padding = egui::Vec2::ZERO;
                ui.vertical(|ui| {
                    if daw_toggle_button(
                        ui,
                        egui::vec2(MUTE_COL_WIDTH, MUTE_BTN_HEIGHT),
                        track.effective_muted(),
                        "M",
                        Some(MUTE_SOLO_FONT_SIZE),
                        theme::palette().mute_active,
                    )
                    .on_hover_text("Mute")
                    .clicked()
                    {
                        track.muted = !track.muted;
                        row.actions.select_track_idx = Some(i);
                    }
                    if daw_toggle_button(
                        ui,
                        egui::vec2(MUTE_COL_WIDTH, SOLO_BTN_HEIGHT),
                        track.solo,
                        "S",
                        Some(MUTE_SOLO_FONT_SIZE),
                        theme::palette().active_note,
                    )
                    .on_hover_text("Solo")
                    .clicked()
                    {
                        row.actions.solo_clicked_idx = Some(i);
                        row.actions.select_track_idx = Some(i);
                    }
                });
            },
        );
    }
}

/// The row's lane: hover cursors, click/drag gestures, the drawn clips, a
/// live take and the drop preview. Returns the lane's rect, which the
/// whole-row drop check needs to tell the lane from the header.
pub(super) fn draw_track_lane(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut Track,
    row: &mut RowCtx<'_>,
) -> egui::Rect {
    if track.kind == crate::TrackKind::Bus {
        // A Bus has no lane: a plain clickable placeholder.
        let lane_size = egui::vec2(ui.available_width(), ROW_HEIGHT);
        let (lane_rect, lane_response) = ui.allocate_exact_size(lane_size, egui::Sense::click());
        ui.painter()
            .rect_filled(lane_rect, 2.0, row.visuals.extreme_bg_color);
        if lane_response.clicked() {
            row.actions.select_track_idx = Some(i);
        }
        return lane_rect;
    }

    // The full `ROW_HEIGHT`: a filled rectangle a few px
    // short leaves a visible seam between rows.
    let lane_size = egui::vec2(ui.available_width(), ROW_HEIGHT);
    let (lane_rect, lane_response) =
        ui.allocate_exact_size(lane_size, egui::Sense::click_and_drag());
    let ids = LaneIds::new(&lane_response);
    lane_hover_cursor(ui, track, lane_rect, &lane_response, &ids, row);
    lane_clicks(ui, i, track, lane_rect, &lane_response, row);
    lane_drag_start(ui, i, track, lane_rect, &lane_response, &ids, row);
    lane_drag_continue(ui, track, lane_rect, &lane_response, &ids, row);
    draw_lane_contents(ui, i, track, lane_rect, row);
    lane_rect
}

/// The `ui.memory()` keys a lane's gestures remember a press under, so a
/// drag keeps acting on what the press grabbed.
struct LaneIds {
    /// An edge press: the instance being trimmed/extended.
    resize: egui::Id,
    /// An automation point press: `(instance_id, point_id, value_only)`.
    point_drag: egui::Id,
    /// An automation curve press: `(instance_id, left_point_id)`.
    segment_drag: egui::Id,
}

impl LaneIds {
    fn new(lane_response: &egui::Response) -> Self {
        Self {
            resize: lane_response.id.with("instance_resize"),
            point_drag: lane_response.id.with("automation_point_drag"),
            segment_drag: lane_response.id.with("automation_segment_drag"),
        }
    }
}

/// Hover cursors: resize near an instance's edge (or mid-resize), a
/// pointing hand over an automation point or curve.
fn lane_hover_cursor(
    ui: &mut egui::Ui,
    track: &Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    ids: &LaneIds,
    row: &mut RowCtx<'_>,
) {
    let resize_id = ids.resize;
    // Resize cursor near an instance's edge, hovering or
    // mid-resize. True for a Sample or Recording
    // track alike -- both place and interact with
    // sample clips on their lane identically.
    let is_sample_track = track.kind.supports_sample_clips();
    // An Automation instance has no edge-resize gesture yet:
    // body-drag only.
    let is_automation_track = track.kind == crate::TrackKind::Automation;
    let resizing_now = !is_automation_track
        && lane_response.dragged_by(egui::PointerButton::Primary)
        && ui
            .memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id))
            .flatten()
            .is_some();
    let near_edge = resizing_now
        || (lane_response
            .hover_pos()
            .map(|pos| {
                let hit = if is_automation_track {
                    hit_test_edges(
                        &track.automation_instances,
                        |inst| inst.effective_length(row.libs.automation),
                        row.view,
                        lane_rect,
                        pos,
                    )
                } else if is_sample_track {
                    hit_test_edges(
                        &track.sample_instances,
                        |inst| inst.length_beats(row.libs.sample),
                        row.view,
                        lane_rect,
                        pos,
                    )
                } else {
                    hit_test_edges(
                        &track.midi_instances,
                        |inst| inst.effective_length(row.libs.midi, row.beats_per_bar),
                        row.view,
                        lane_rect,
                        pos,
                    )
                };
                matches!(
                    hit,
                    Some(InstanceHit::LeftEdge(_)) | Some(InstanceHit::RightEdge(_))
                )
            })
            .unwrap_or(false));
    if near_edge {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }

    // Automation-only hover cursor, same priority as the
    // press/click gestures below: an interior or end
    // point wins (overriding the edge cursor just set
    // above, exactly like an interior point already
    // does -- an end point coincides with the edge in
    // the common untrimmed case, so it must win the
    // same way to be grabbable at all), the curve
    // itself hints the double-click-to-add gesture
    // otherwise. Same hit tests a press would use, so
    // what lights up is what a click would grab.
    if is_automation_track {
        if let Some(pos) = lane_response.hover_pos() {
            if let Some((_, clip, map)) = automation_instance_at(
                row.view,
                lane_rect,
                &track.automation_instances,
                row.libs.automation,
                pos,
            ) {
                let beat_to_x = |t: f32| map.beat_to_x(t);
                let value_to_y = |v: f32| map.value_to_y(v);
                let near_point = crate::ui::automation_ui::interior_point_near(
                    &clip.points,
                    &beat_to_x,
                    &value_to_y,
                    pos,
                    crate::ui::automation_ui::LANE_POINT_HIT_RADIUS,
                )
                .is_some()
                    || crate::ui::automation_ui::end_point_near(
                        &clip.points,
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(pos),
                    )
                    .is_some();
                let near_curve = !near_point
                    && crate::ui::automation_ui::curve_distance(
                        &clip.points,
                        &beat_to_x,
                        &value_to_y,
                        pos,
                    ) <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE;
                if near_point || (near_curve && !near_edge) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
        }
    }
}

/// Double-click, click and right-click on the lane.
fn lane_clicks(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    row: &mut RowCtx<'_>,
) {
    // Double-click is kind-specific: open the clip's own
    // editor (Sampler, automation editor or piano roll),
    // or on empty space start a new clip where the kind
    // has one to start. Single click and right-click
    // below are the same for every kind.
    let lane_kind = track.lane_clip_kind();
    // A MIDI clip on a track with no instrument could
    // never sound, so nothing is placed there.
    let can_place_here =
        lane_kind != ClipKind::Midi || !matches!(track.slot, InstrumentSlot::Empty);
    if lane_response.double_clicked() {
        if let Some(pos) = lane_response.interact_pointer_pos() {
            let beat = row.view.x_to_beat(lane_rect, pos.x);
            match lane_kind {
                ClipKind::Sample => {
                    if let Some((_, ClipRef::Sample(sample_id))) =
                        row.libs.hit(track, lane_kind, beat)
                    {
                        row.actions.open_sampler_for = Some((i, sample_id));
                        row.actions.select_track_idx = Some(i);
                        row.actions.open_and_focus = Some(i);
                    }
                }
                // Near the curve and off every point adds a
                // point; anywhere else on a clip (a point
                // included) opens the editor.
                ClipKind::Automation => {
                    if let Some((inst, clip, map)) = automation_instance_at(
                        row.view,
                        lane_rect,
                        &track.automation_instances,
                        row.libs.automation,
                        pos,
                    ) {
                        let snap_step = row.effective_snap.then(|| row.grid_division.max(1));
                        match classify_automation_double_click(clip, &map, pos, snap_step) {
                            AutomationDoubleClickOutcome::AddPoint { time_beats, value } => {
                                row.actions.automation_point_edit =
                                    Some(AutomationPointEdit::Insert {
                                        clip_id: inst.clip_id,
                                        time_beats,
                                        value,
                                    });
                            }
                            AutomationDoubleClickOutcome::OpenEditor => {
                                row.actions.open_automation_editor_for = Some(inst.clip_id);
                            }
                        }
                    } else {
                        row.actions.place_new_automation_at = Some((i, beat.max(0.0)));
                    }
                    row.actions.select_track_idx = Some(i);
                }
                ClipKind::Midi => match row.libs.hit(track, lane_kind, beat) {
                    Some((_, clip)) => {
                        if let ClipRef::Midi(midi_id) = clip {
                            row.actions.open_piano_roll_for = Some(midi_id);
                        }
                        row.actions.select_track_idx = Some(i);
                    }
                    None if can_place_here => {
                        row.actions.place_new_midi_at = Some((i, beat));
                        row.actions.select_track_idx = Some(i);
                    }
                    None => {}
                },
            }
        }
    } else if lane_response.clicked() {
        // Shift-click a placement: rename its library clip.
        // Click one: select and load it onto the cursor.
        // Click empty space: select, and stamp the loaded
        // clip there if it's this lane's kind -- the one
        // deliberate exception to "a single click never
        // creates content" (a new clip is double-click's
        // job).
        let shift_clicked = ui.input(|inp| inp.modifiers.shift);
        let beat = lane_response
            .interact_pointer_pos()
            .map(|pos| row.view.x_to_beat(lane_rect, pos.x));
        let hit = beat.and_then(|beat| row.libs.hit(track, lane_kind, beat));
        match (shift_clicked, hit) {
            (true, Some((_, clip))) => {
                row.actions.start_rename_clip =
                    Some((clip, row.libs.name(clip).unwrap_or_default()));
            }
            (false, Some((instance_id, clip))) => {
                *row.loaded_clip = Some(clip);
                *row.selected_instance = Some(crate::app_clips::SelectedClipInstance {
                    track_id: track.id,
                    kind: lane_kind,
                    instance_id,
                });
                row.actions.select_track_idx = Some(i);
            }
            (false, None) => {
                *row.selected_instance = None;
                if let (Some(loaded), Some(beat)) = (*row.loaded_clip, beat) {
                    if loaded.kind() == lane_kind && can_place_here {
                        row.actions.place_loaded_at = Some((i, beat, loaded));
                    }
                }
                row.actions.select_track_idx = Some(i);
            }
            (true, None) => row.actions.select_track_idx = Some(i),
        }
    }
    // Right-click a placement: its context menu ("Change color" where
    // the kind has its own colour, Rename, Remove). On an automation lane
    // an interior point under the click wins, deleting only that point.
    // The menu's target is remembered from the click, so the menu keeps
    // acting on that placement while it stays open.
    let menu_target_id = lane_response.id.with("clip_context_menu");
    if lane_response.secondary_clicked() {
        let mut menu_target: Option<(u64, ClipRef)> = None;
        if let Some(pos) = lane_response.interact_pointer_pos() {
            let point_hit = if lane_kind == ClipKind::Automation {
                automation_instance_at(
                    row.view,
                    lane_rect,
                    &track.automation_instances,
                    row.libs.automation,
                    pos,
                )
                .and_then(|(inst, clip, map)| {
                    let beat_to_x = |t: f32| map.beat_to_x(t);
                    let value_to_y = |v: f32| map.value_to_y(v);
                    crate::ui::automation_ui::interior_point_near(
                        &clip.points,
                        &beat_to_x,
                        &value_to_y,
                        pos,
                        crate::ui::automation_ui::LANE_POINT_HIT_RADIUS,
                    )
                    .map(|point_id| (inst.clip_id, point_id))
                })
            } else {
                None
            };
            if let Some((clip_id, point_id)) = point_hit {
                row.actions.automation_point_edit =
                    Some(AutomationPointEdit::Delete { clip_id, point_id });
            } else {
                menu_target = row
                    .libs
                    .hit(track, lane_kind, row.view.x_to_beat(lane_rect, pos.x));
            }
        }
        ui.memory_mut(|m| m.data.insert_temp(menu_target_id, menu_target));
    }
    // Only drawn while a placement was right-clicked, so a right-click on
    // empty lane space or on a point never flashes an empty menu.
    let menu_target: Option<(u64, ClipRef)> =
        ui.memory(|m| m.data.get_temp(menu_target_id)).flatten();
    if let Some((instance_id, clip)) = menu_target {
        let own_color = row.libs.own_color(clip);
        let shown = lane_response.context_menu(|ui| {
            ui.set_min_width(140.0);
            if let Some((current, overridden)) = own_color {
                if let Some(pick) = change_color_menu(ui, current, overridden) {
                    row.actions.set_clip_color = Some((clip, pick));
                }
                ui.separator();
            }
            if ui.button("Rename").clicked() {
                row.actions.start_rename_clip =
                    Some((clip, row.libs.name(clip).unwrap_or_default()));
                ui.close_menu();
            }
            if ui.button("Remove").clicked() {
                row.actions.remove_instance = Some((i, lane_kind, instance_id));
                ui.close_menu();
            }
        });
        if shown.is_none() {
            ui.memory_mut(|m| m.data.insert_temp(menu_target_id, None::<(u64, ClipRef)>));
        }
    }
}

/// A primary-button drag starting on the lane: classify the press once
/// (automation point, then edge resize, then curve bend, then body drag
/// or Ctrl+drag duplicate) and remember it for `lane_drag_continue`.
fn lane_drag_start(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    ids: &LaneIds,
    row: &mut RowCtx<'_>,
) {
    let resize_id = ids.resize;
    let is_automation_track = track.kind == crate::TrackKind::Automation;
    let lane_kind = track.lane_clip_kind();
    // Drag off an instance's body: cross-track move via
    // `row.dragging`. Drag off an edge: trim in place, tracked
    // in `ui.memory()` and applied live. On an Automation
    // lane, an interior point under the press wins first
    // (gesture priority 1 of 3, `plans/20260919.
    // WaveformLodAndInlineAutomation.md` Part B), tracked
    // the same way as the resize state below.
    let point_drag_id = ids.point_drag;
    let segment_drag_id = ids.segment_drag;
    // Middle-mouse over a clip/lane must pan the view
    // (`apply_timeline_pan`, above), never pick up or
    // resize anything underneath the cursor --
    // `Response::dragged`/`drag_started` are button-
    // agnostic by default (reported live; same class
    // of bug already fixed in `effects_ui.rs`'s own
    // reorder-drag), so every site below is scoped
    // to `PointerButton::Primary` explicitly.
    if lane_response.drag_started_by(egui::PointerButton::Primary) {
        // Classify the drag from the press point, not
        // `interact_pointer_pos()`: by the time `drag_started`
        // fires the pointer has moved past the drag threshold,
        // enough to push an edge grab outside its zone.
        let press_pos = ui
            .input(|inp| inp.pointer.press_origin())
            .or_else(|| lane_response.interact_pointer_pos());
        // Resolved once, shared by the point check below and
        // the curve/segment check further down, so both agree
        // on exactly the same instance/clip/mapping a press
        // landed on.
        let automation_press_hit = press_pos.filter(|_| is_automation_track).and_then(|pos| {
            automation_instance_at(
                row.view,
                lane_rect,
                &track.automation_instances,
                row.libs.automation,
                pos,
            )
            .map(|(inst, clip, map)| (pos, inst, clip, map))
        });
        // `(instance_id, point_id, value_only)`: an interior
        // grab moves both time and value; a first/last grab
        // (`end_point_near`) is value-only, `move_point`'s own
        // last-point time-drag being a library-wide
        // `length_beats` resize that would collide with the
        // lane's separate, placement-level edge-drag on the
        // same pixels (`plans/20260919.
        // WaveformLodAndInlineAutomation.md` Part C).
        let point_press: Option<(u64, u64, bool)> =
            automation_press_hit
                .as_ref()
                .and_then(|(pos, inst, clip, map)| {
                    let beat_to_x = |t: f32| map.beat_to_x(t);
                    let value_to_y = |v: f32| map.value_to_y(v);
                    if let Some(hit) = crate::ui::automation_ui::classify_automation_press(
                        &clip.points,
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(*pos),
                    ) {
                        return Some((inst.id, hit.point_id, false));
                    }
                    crate::ui::automation_ui::end_point_near(
                        &clip.points,
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(*pos),
                    )
                    .map(|point_id| (inst.id, point_id, true))
                });
        // Always written, `None` included, so a later body/
        // resize drag on the same response id can't inherit
        // a stale point grab.
        ui.memory_mut(|m| m.data.insert_temp(point_drag_id, point_press));
        if point_press.is_none() {
            // One classifier for every kind (`classify_press`):
            // a body press starts a cross-track drag (Ctrl:
            // of a fresh copy), an edge press a resize. Only
            // reached when priority 1 (a point grab) above
            // didn't already win this press.
            let action = match lane_kind {
                ClipKind::Automation => classify_press(
                    &track.automation_instances,
                    |inst| inst.effective_length(row.libs.automation),
                    row.view,
                    lane_rect,
                    press_pos,
                ),
                ClipKind::Sample => classify_press(
                    &track.sample_instances,
                    |inst| inst.length_beats(row.libs.sample),
                    row.view,
                    lane_rect,
                    press_pos,
                ),
                ClipKind::Midi => classify_press(
                    &track.midi_instances,
                    |inst| inst.effective_length(row.libs.midi, row.beats_per_bar),
                    row.view,
                    lane_rect,
                    press_pos,
                ),
            };
            // Priority 3: a `Body` classification the generic
            // classifier returned might actually land on the
            // curve itself. This always loses to an edge --
            // `classify_press` already tests edges before body
            // containment (`hit_test_edges`) -- so it only ever
            // overrides a `Body` outcome, never a `Resize`.
            let segment_press: Option<(u64, u64)> = match &action {
                Some(PressAction::Body { .. }) => {
                    automation_press_hit
                        .as_ref()
                        .and_then(|(pos, inst, clip, map)| {
                            let beat_to_x = |t: f32| map.beat_to_x(t);
                            let value_to_y = |v: f32| map.value_to_y(v);
                            let near_curve = crate::ui::automation_ui::curve_distance(
                                &clip.points,
                                &beat_to_x,
                                &value_to_y,
                                *pos,
                            ) <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE;
                            near_curve
                                .then(|| {
                                    crate::ui::automation_ui::segment_at(
                                        &clip.points,
                                        map.window(),
                                        map.x_to_beat(pos.x),
                                    )
                                })
                                .flatten()
                                .map(|left_point_id| (inst.id, left_point_id))
                        })
                }
                _ => None,
            };
            // Always written, `None` included, same reasoning
            // as `point_drag_id` above.
            ui.memory_mut(|m| m.data.insert_temp(segment_drag_id, segment_press));
            if segment_press.is_some() {
                // Priority 3 already won this press: no edge/
                // body gesture to remember for it.
                ui.memory_mut(|m| m.data.insert_temp(resize_id, None::<InstanceDragState>));
            } else {
                let resize_state = match action {
                    Some(PressAction::Body {
                        id,
                        grab_offset_beats,
                    }) => {
                        let mut instance_id = id;
                        if ui.input(|inp| inp.modifiers.command) {
                            // Ctrl+drag: leave the original and drag a
                            // fresh copy whose id is predicted here
                            // (a direct field read; the loop's borrow
                            // of `self.tracks` rules out a method on the app).
                            if let Some(copy) = track.clip_instance_copy(lane_kind, id) {
                                instance_id = match lane_kind {
                                    ClipKind::Midi => row.next_midi_instance_id,
                                    ClipKind::Sample => row.next_sample_instance_id,
                                    ClipKind::Automation => row.next_automation_instance_id,
                                };
                                row.actions.duplicate_to_create = Some((i, instance_id, copy));
                            }
                        }
                        *row.dragging = Some(DragPayload::Instance {
                            kind: lane_kind,
                            source_track_idx: i,
                            instance_id,
                            grab_offset_beats,
                        });
                        None
                    }
                    Some(PressAction::Resize(state)) => Some(state),
                    None => None,
                };
                // Always written, `None` included, so a body drag
                // can't inherit stale resize state.
                ui.memory_mut(|m| m.data.insert_temp(resize_id, resize_state));
            }
        } else {
            // Priority 1 already won this press: no edge/body/
            // segment gesture to remember for it.
            ui.memory_mut(|m| m.data.insert_temp(resize_id, None::<InstanceDragState>));
            ui.memory_mut(|m| m.data.insert_temp(segment_drag_id, None::<(u64, u64)>));
        }
    }
}

/// A primary-button drag in progress on the lane: move an automation
/// point, bend a segment, or apply an edge resize, per what the press
/// grabbed (a body drag is carried by `row.dragging` instead).
fn lane_drag_continue(
    ui: &mut egui::Ui,
    track: &mut Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    ids: &LaneIds,
    row: &mut RowCtx<'_>,
) {
    let resize_id = ids.resize;
    let point_drag_id = ids.point_drag;
    let segment_drag_id = ids.segment_drag;
    let is_sample_track = track.kind.supports_sample_clips();
    let is_automation_track = track.kind == crate::TrackKind::Automation;
    if lane_response.dragged_by(egui::PointerButton::Primary) {
        if let Some(Some((instance_id, point_id, value_only))) =
            ui.memory(|m| m.data.get_temp::<Option<(u64, u64, bool)>>(point_drag_id))
        {
            // Priority 1: an interior or end point drag in
            // progress. Recomputed fresh each frame from the
            // grabbed instance's *current* geometry rather
            // than memoized at press time -- stable
            // throughout the drag, since a lane point-drag
            // never touches the placement itself (an interior
            // point moves in time and value but never changes
            // the clip's own length; an end point moves in
            // value only, `value_only`, and never in time at
            // all).
            if let Some(pos) = ui.input(|inp| inp.pointer.interact_pos()) {
                if let Some(inst) = track
                    .automation_instances
                    .iter()
                    .find(|c| c.id == instance_id)
                {
                    if let Some(clip_rect) =
                        automation_instance_rect(row.view, lane_rect, inst, row.libs.automation)
                    {
                        let map = AutomationLaneMap::new(
                            clip_rect,
                            inst.trim_start,
                            inst.effective_length(row.libs.automation),
                        );
                        let snap_step = row.effective_snap.then(|| row.grid_division.max(1));
                        let value = crate::ui::automation_ui::snap_value(
                            map.y_to_value(pos.y),
                            snap_step.is_some(),
                        );
                        row.actions.automation_point_edit = Some(if value_only {
                            AutomationPointEdit::MoveValueOnly {
                                clip_id: inst.clip_id,
                                point_id,
                                value,
                                first_frame: lane_response
                                    .drag_started_by(egui::PointerButton::Primary),
                            }
                        } else {
                            let time_beats = crate::ui::automation_ui::snap_time(
                                map.x_to_beat(pos.x),
                                snap_step,
                            );
                            AutomationPointEdit::Move {
                                clip_id: inst.clip_id,
                                point_id,
                                time_beats,
                                value,
                                first_frame: lane_response
                                    .drag_started_by(egui::PointerButton::Primary),
                            }
                        });
                    }
                }
            }
        } else if let Some(Some((instance_id, left_point_id))) =
            ui.memory(|m| m.data.get_temp::<Option<(u64, u64)>>(segment_drag_id))
        {
            // Priority 3: bending a segment's tension by
            // dragging the curve itself -- reuses the
            // editor's own `bend_segment` (`ui/automation_
            // ui.rs`) so the mouse-follows-slope direction
            // rule holds here too, by construction.
            if let Some(inst) = track
                .automation_instances
                .iter()
                .find(|c| c.id == instance_id)
            {
                if let Some(clip_rect) =
                    automation_instance_rect(row.view, lane_rect, inst, row.libs.automation)
                {
                    let map = AutomationLaneMap::new(
                        clip_rect,
                        inst.trim_start,
                        inst.effective_length(row.libs.automation),
                    );
                    let delta_y_px = ui.input(|inp| inp.pointer.delta().y);
                    row.actions.automation_point_edit = Some(AutomationPointEdit::Bend {
                        clip_id: inst.clip_id,
                        left_point_id,
                        delta_y_px,
                        height_px: map.usable_height(),
                        first_frame: lane_response.drag_started_by(egui::PointerButton::Primary),
                    });
                }
            }
        } else if let Some(state) = ui
            .memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id))
            .flatten()
        {
            if let (Some(press), Some(cur)) = (
                ui.input(|inp| inp.pointer.press_origin()),
                ui.input(|inp| inp.pointer.interact_pos()),
            ) {
                let delta_beats = (cur.x - press.x) / lane_rect.width() * row.view.visible_beats();
                // The same trim/extend for every kind; both pin
                // the length, and either may stretch past the
                // content (silence / the last value follows).
                if is_automation_track {
                    apply_resize(
                        &mut track.automation_instances,
                        &state,
                        delta_beats,
                        row.grid_division,
                        row.effective_snap,
                    );
                } else if is_sample_track {
                    apply_resize(
                        &mut track.sample_instances,
                        &state,
                        delta_beats,
                        row.grid_division,
                        row.effective_snap,
                    );
                } else {
                    apply_resize(
                        &mut track.midi_instances,
                        &state,
                        delta_beats,
                        row.grid_division,
                        row.effective_snap,
                    );
                }
            }
        }
    }
}

/// The lane's painted content: its clips (a dragged one hidden in its old
/// spot), a live take in progress, and the drop highlight/landing preview.
fn draw_lane_contents(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    row: &mut RowCtx<'_>,
) {
    // Hide a dragged instance in its old spot; the landing
    // preview under the cursor is the one shadow.
    let dragging_this_instance = match row.dragging.as_ref() {
        Some(DragPayload::Instance {
            kind: ClipKind::Midi,
            source_track_idx,
            instance_id,
            ..
        }) if *source_track_idx == i => Some(*instance_id),
        _ => None,
    };
    let lane_instances: std::borrow::Cow<[MidiClipInstance]> = match dragging_this_instance {
        Some(hide_id) => std::borrow::Cow::Owned(
            track
                .midi_instances
                .iter()
                .filter(|inst| inst.id != hide_id)
                .cloned()
                .collect(),
        ),
        None => std::borrow::Cow::Borrowed(&track.midi_instances),
    };
    let dragging_this_sample = match row.dragging.as_ref() {
        Some(DragPayload::Instance {
            kind: ClipKind::Sample,
            source_track_idx,
            instance_id,
            ..
        }) if *source_track_idx == i => Some(*instance_id),
        _ => None,
    };
    let lane_sample_instances: std::borrow::Cow<[SampleClipInstance]> = match dragging_this_sample {
        Some(hide_id) => std::borrow::Cow::Owned(
            track
                .sample_instances
                .iter()
                .filter(|inst| inst.id != hide_id)
                .cloned()
                .collect(),
        ),
        None => std::borrow::Cow::Borrowed(&track.sample_instances),
    };
    let dragging_this_automation = match row.dragging.as_ref() {
        Some(DragPayload::Instance {
            kind: ClipKind::Automation,
            source_track_idx,
            instance_id,
            ..
        }) if *source_track_idx == i => Some(*instance_id),
        _ => None,
    };
    let lane_automation_instances: std::borrow::Cow<[AutomationClipInstance]> =
        match dragging_this_automation {
            Some(hide_id) => std::borrow::Cow::Owned(
                track
                    .automation_instances
                    .iter()
                    .filter(|inst| inst.id != hide_id)
                    .cloned()
                    .collect(),
            ),
            None => std::borrow::Cow::Borrowed(&track.automation_instances),
        };
    draw_lane(
        ui.painter(),
        lane_rect,
        row.time_sig_num,
        row.total_bars.ceil() as u32,
        row.grid_division,
        row.view,
        row.playhead_beats,
        row.playing,
        &lane_instances,
        row.libs.midi,
        &lane_sample_instances,
        row.libs.sample,
        &lane_automation_instances,
        row.libs.automation,
        track_color(track),
        row.selected == Some(i),
        row.visuals,
        row.pointer_pos,
        row.selected_instance
            .filter(|sel| sel.track_id == track.id && row.loaded_clip.is_some())
            .map(|sel| (sel.kind, sel.instance_id)),
    );

    // A live take in progress: a growing placeholder
    // (no real library sample exists until it's
    // stopped) with its own live waveform, folded
    // by the take writer as it writes (`plans/
    // 20260919.WaveformLodAndInlineAutomation.md`
    // Part A) -- the same column drawing a placed
    // sample clip's stored overview uses.
    if let Some(take) = row.active_takes.get(&track.id) {
        let frames = take.writer.frames_written();
        let length_beats = (take_writer::frames_to_beats(frames, take.sample_rate, row.tempo_bpm)
            - take.trim_start_beats)
            .max(0.02);
        let x0 = row.view.beat_to_x(lane_rect, take.start_beat);
        let x1 = row
            .view
            .beat_to_x(lane_rect, take.start_beat + length_beats);
        let rect = egui::Rect::from_min_max(
            egui::pos2(x0, lane_rect.top() + 2.0),
            egui::pos2(x1.max(x0 + 1.0), lane_rect.bottom() - 1.0),
        );
        let painter = ui.painter().with_clip_rect(lane_rect);
        painter.rect_filled(
            rect,
            2.0,
            theme::palette().record_active.gamma_multiply(0.55),
        );
        let channels = if take.writer.channels() <= 1 { 1 } else { 2 };
        take.writer.with_buckets_so_far(|buckets| {
            draw_clip_waveform(
                &painter,
                row.view,
                lane_rect,
                rect,
                take.start_beat,
                take.trim_start_beats,
                take.trim_start_beats,
                take.trim_start_beats + length_beats,
                60.0 / row.tempo_bpm.max(1.0),
                buckets,
                take.writer.buckets_per_second(),
                channels,
                egui::Color32::WHITE.gamma_multiply(0.8),
            )
        });
        painter.text(
            rect.left_top() + egui::vec2(3.0, 1.0),
            egui::Align2::LEFT_TOP,
            "⏺ REC",
            egui::FontId::proportional(10.0),
            egui::Color32::WHITE,
        );
        ui.ctx().request_repaint();
    }

    let dragging_accepted_here = row
        .dragging
        .as_ref()
        .is_some_and(|payload| track_accepts_clip_drop(track.kind, payload));
    if dragging_accepted_here {
        if let Some(pos) = row.pointer_pos {
            if lane_rect.contains(pos) {
                ui.painter().rect_stroke(
                    lane_rect,
                    2.0,
                    egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight),
                );
                // The dragged clip's exact landing spot, computed
                // as `move_midi_clip` will on release.
                if let Some(len) = row.dragging_clip_len {
                    // Keep the grab point under the cursor.
                    let raw_beat =
                        row.view.x_to_beat(lane_rect, pos.x) - row.dragging_grab_offset_beats;
                    let snapped =
                        snap_beat(raw_beat.max(0.0), row.grid_division, row.effective_snap);
                    let x0 = row.view.beat_to_x(lane_rect, snapped);
                    let x1 = row.view.beat_to_x(lane_rect, snapped + len);
                    let preview_rect = egui::Rect::from_min_max(
                        egui::pos2(x0, lane_rect.top() + 2.0),
                        egui::pos2(x1, lane_rect.bottom() - 1.0),
                    );
                    let preview_painter = ui.painter().with_clip_rect(lane_rect);
                    preview_painter.rect_filled(
                        preview_rect,
                        2.0,
                        theme::palette().midi_clip_fill.gamma_multiply(0.55),
                    );
                    preview_painter.rect_stroke(
                        preview_rect,
                        2.0,
                        egui::Stroke::new(1.5_f32, theme::palette().midi_clip_fill),
                    );
                }
                if row.pointer_released {
                    row.actions.drop_target = Some((i, lane_rect));
                }
            }
        }
    }
}

/// A sample/instrument/effect drop lands anywhere on the row, not just
/// the lane (handled in `draw_track_lane`); a track reorder applies live
/// as the drag crosses rows.
pub(super) fn draw_row_drop_targets(
    ui: &mut egui::Ui,
    i: usize,
    row_rect: egui::Rect,
    lane_rect_for_row: Option<egui::Rect>,
    row: &mut RowCtx<'_>,
) {
    // A sample/instrument/effect drop lands anywhere on the row,
    // not just the lane; the lane itself is handled above.
    if let Some(payload) = row.dragging.as_ref() {
        let wants_whole_row = matches!(payload, DragPayload::Wav(_) | DragPayload::Plugin(_));
        if wants_whole_row {
            if let Some(pos) = row.pointer_pos {
                let in_lane = lane_rect_for_row.is_some_and(|r| r.contains(pos));
                if row_rect.contains(pos) && !in_lane {
                    ui.painter().rect_stroke(
                        row_rect,
                        2.0,
                        egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight),
                    );
                    if row.pointer_released {
                        row.actions.drop_target = Some((i, lane_rect_for_row.unwrap_or(row_rect)));
                    }
                }
            }
        }
    }

    // Track reordering applies live as the drag crosses rows.
    if let Some(DragPayload::TrackReorder { from_idx }) = row.dragging.as_ref() {
        if let Some(pos) = row.pointer_pos {
            if row_rect.contains(pos) {
                ui.painter().rect_stroke(
                    row_rect,
                    2.0,
                    egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight),
                );
                if *from_idx != i {
                    row.actions.reorder_target = Some((*from_idx, i));
                }
            }
        }
    }
}
