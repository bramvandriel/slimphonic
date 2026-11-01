//! One Tracks-pane row: its background, its header (indentation gutter,
//! input knob, name button, mute/solo) and its lane, plus the whole-row
//! drop and reorder checks. Plain functions over a `RowCtx`, not
//! `SlimphonicApp` methods: the row loop holds `self.tracks.iter_mut()`,
//! so a row only gets the specific app fields it needs, borrowed
//! disjointly (`StyleGuideAndTips.md` section 16). Anything needing the
//! whole app goes through `row.actions`, applied after the loop.

use super::fade_handles::{
    bend_tension, covered_strip_at, drag_status, dragged_fade_secs, gain_delta_db, hit_fade,
    hit_gain, hit_stretch, set_manual_secs, FadeDrag, FadeEdit, FadeEditKind, FadeGrab,
    FadeHandles, FadeSide, GainEdit, GainEditKind,
};
use super::stretch_grips::{self, StretchDrag};
use super::*;
use crate::app_inputs::ActiveTake;
use crate::audio_input::{InputChannels, InputSource};
use crate::track_selection::{ClickMods, RowVisual};
use crate::ui::icons;
use crate::ui::widgets::{round_step_button, widget_state_scope, WidgetState};
use std::collections::HashMap;

/// A selecting click on row `i`, classified by the control scheme (the
/// selection modifier toggles, Shift adds the range).
fn selection_click(ui: &egui::Ui, i: usize, row: &mut RowCtx<'_>) {
    let mods = ui.input(|inp| crate::controls::current().click_mods(&inp.modifiers));
    row.actions.click_track_idx = Some((i, mods));
}

/// Starts the track reorder drag from row `i`, pressed on its background,
/// its name or a Bus's placeholder lane: a selected track carries the
/// whole selection, an unselected one becomes the selection and moves
/// alone. While dragging, an insertion line (or a Group header's
/// highlight) shows where the tracks would land; they move on release
/// (`SlimphonicApp::drop_tracks`), one undo step.
fn start_track_drag(i: usize, track_id: u64, row: &mut RowCtx<'_>) {
    *row.dragging = Some(DragPayload::TrackReorder { track_id });
    if !row.selection.contains(track_id) {
        row.actions.click_track_idx = Some((i, ClickMods::Plain));
    }
}

/// The name button also drags its track. Its own drag sense (rather than
/// leaving the drag to the row background below) makes the name the
/// dragged widget, so a drag is never read as a click (which could rename).
fn name_drag(
    i: usize,
    track_id: u64,
    response: egui::Response,
    row: &mut RowCtx<'_>,
) -> egui::Response {
    let response = response.interact(egui::Sense::drag());
    if response.drag_started_by(egui::PointerButton::Primary) {
        start_track_drag(i, track_id, row);
    }
    response
}

/// A Shift/Ctrl/Cmd click on a name button only changes the selection and
/// never opens anything; returns whether `response` was one.
fn modified_click(
    ui: &egui::Ui,
    i: usize,
    response: &egui::Response,
    row: &mut RowCtx<'_>,
) -> bool {
    if !response.clicked() {
        return false;
    }
    let mods = ui.input(|inp| crate::controls::current().click_mods(&inp.modifiers));
    if mods == ClickMods::Plain {
        return false;
    }
    row.actions.click_track_idx = Some((i, mods));
    true
}

/// What a track's name-button menu acts on: the selection when this track
/// is part of it, otherwise this track alone, which a right-click makes
/// the selection. Ids, for a group rename.
fn menu_targets(
    response: &egui::Response,
    i: usize,
    track: &Track,
    row: &mut RowCtx<'_>,
) -> Vec<u64> {
    if response.secondary_clicked() {
        row.actions.right_click_idx = Some(i);
    }
    if row.selection.contains(track.id) {
        row.selection.track_ids().to_vec()
    } else {
        vec![track.id]
    }
}

/// A Linked Automation Track's right-click menu: the selection line when
/// it acts on several tracks, then Delete only.
fn draw_linked_automation_menu(
    response: &egui::Response,
    target_count: usize,
    on_remove: impl FnOnce(),
) {
    response.context_menu(|ui| {
        if let Some((label, tooltip)) = selection_line(target_count) {
            ui.add(egui::Label::new(egui::RichText::new(label).weak()).selectable(false))
                .on_hover_text(tooltip);
            ui.separator();
        }
        // not a pill: menu entry
        if ui.button("Delete").clicked() {
            on_remove();
            ui.close_menu();
        }
    });
}

/// The Group / Ungroup entries of `track`'s menu: the selection's when
/// it belongs to it, else its own.
fn group_menu_for(track: &Track, row: &RowCtx<'_>) -> crate::app_grouping::GroupMenu {
    row.group_menus
        .for_track(track.id, row.selection.contains(track.id))
}

impl RowCtx<'_> {
    pub(super) fn visual(&self, id: u64) -> RowVisual {
        self.row_visuals.get(&id).copied().unwrap_or_default()
    }

    /// The lane's snap: the main grid plus the meter's bars, in song beats.
    pub(super) fn snap_grid(&self) -> crate::span_edit::SnapGrid {
        crate::span_edit::SnapGrid::new(self.grid_division, self.meter)
    }
}

/// Everything one row reads or writes outside its own `Track`.
pub(super) struct RowCtx<'a> {
    /// The tracks whose lane takes MIDI clips (`track_hierarchy::
    /// midi_lane_ids`): Instrument tracks and Groups holding one.
    pub midi_lanes: &'a std::collections::HashSet<u64>,
    pub view: TimelineView,
    pub visuals: &'a egui::Visuals,
    pub libs: &'a ClipLibraries<'a>,
    pub selection: &'a crate::Selection,
    /// How each row is drawn (`track_selection::row_visuals`); read this
    /// for looks, `selection` for behaviour.
    pub row_visuals: &'a std::collections::HashMap<u64, RowVisual>,
    pub effective_snap: bool,
    /// The song's loop range `(start, end)`, tinted across the lane.
    pub loop_range: Option<(f32, f32)>,
    /// A running Groovebox Play: its track and the song beat of its step 1.
    pub groovebox_play: Option<(u64, f32)>,
    pub grid_division: u32,
    pub meter: TimeSignature,
    pub total_bars: f32,
    pub beats_per_bar: f32,
    pub playhead_beats: f32,
    pub playing: bool,
    pub recording: bool,
    pub ui_time: f64,
    pub tempo_bpm: f32,
    /// What `clip_mix::resolve_clips` needs besides the clips: the engine's rate (or
    /// `clip_mix::FALLBACK_RATE` without a device) and the project's declick switch.
    pub mix_rate: u32,
    pub declick_clip_edges: bool,
    /// The sample instances not yet playing their full render (`ClipAudio::provisional`).
    pub provisional_clips: &'a std::collections::HashSet<u64>,
    /// The renders the sample clips play (`ClipAudio::cache`), drawn from when zoomed in.
    pub clip_renders:
        &'a crate::decoded_audio::DecodedAudioCache<crate::app_clip_audio::ClipAudioKey>,
    pub pointer_pos: Option<egui::Pos2>,
    pub pointer_released: bool,
    /// The x of the header/lane separator (every lane's left edge), for
    /// [`tracks_drop_zone`].
    pub header_split_x: f32,
    /// The dragged clip's length and grab offset, for the landing preview.
    pub dragging_clip_len: Option<f32>,
    pub dragging_grab_offset_beats: f32,
    /// Whether the drag moves an existing placement (nearest-line snap)
    /// rather than placing a new one (left-biased).
    pub dragging_is_move: bool,
    /// A drag of one placement of a selected set: the set, and the beats
    /// the pane worked out this frame that every member moves by.
    pub set_drag: Option<(&'a crate::app_clips::SetDragPlan, f32)>,
    pub next_midi_instance_id: u64,
    pub next_sample_instance_id: u64,
    pub next_automation_instance_id: u64,
    pub automation_target_params: &'a [parameters::Parameter],
    pub last_touched_target: Option<&'a (parameters::ParameterId, String)>,
    /// Recent touches, newest first, unfiltered (the picker narrows them).
    pub recent_touch_targets: &'a [(parameters::ParameterId, String)],
    pub input_sources: &'a [InputSource],
    /// The track knobs an Automation track targets, for their ring.
    pub automated_strip_knobs: &'a std::collections::HashSet<(u64, usize)>,
    pub bound_input_picks: &'a HashMap<(String, InputChannels), (u64, String)>,
    pub available_plugins: &'a [AnyPluginInfo],
    pub active_takes: &'a HashMap<u64, ActiveTake>,
    /// The running MIDI takes, by lane.
    pub midi_takes: &'a HashMap<u64, crate::midi_take::MidiTake>,
    /// The Instrument and Group lanes that will record MIDI, no take yet.
    pub will_record_midi: &'a std::collections::HashSet<u64>,
    pub dragging: &'a mut Option<DragPayload>,
    pub loaded_clip: &'a mut Option<crate::app_clips::LoadedClip>,
    pub selected_instance:
        &'a mut crate::selection::IdSelection<crate::app_clips::SelectedClipInstance>,
    pub track_rename: &'a mut InlineRename<u64>,
    pub track_rename_group: &'a mut Vec<u64>,
    pub group_menus: &'a crate::app_grouping::GroupMenus,
    /// Each Group's count of tracks its fold hides away
    /// (`track_layout::fold_member_count`).
    pub fold_members: &'a HashMap<u64, usize>,
    /// This frame's eraser stroke, and whether it is a click (its first
    /// frame, no drag yet): a click removes an automation placement, a
    /// sweep only its points (`app_eraser.rs`).
    pub eraser_stroke: Option<(egui::Pos2, egui::Pos2)>,
    pub eraser_click: bool,
    /// Whether this frame's stroke is the sweep's first: a press that starts on a handle
    /// resets it instead of erasing.
    pub eraser_first_frame: bool,
    /// The row being drawn's height, from the layout pass.
    pub row_height: f32,
    pub layout_config: crate::settings::TrackLayoutConfig,
    /// The pane's one rubber-band box, armed by a drag from empty lane.
    pub select_box: crate::ui::SelectBox,
    pub actions: &'a mut TracksPaneActions,
}

/// The row's selection click target (registered before its content so
/// real widgets still win hit-testing) and its tint: selected, or pulsing
/// with the tempo while armed. `bg_rect` is the row's rect from the layout
/// pass, `click_rect` its click target (taller than a Collapsed line).
pub(super) fn draw_row_background(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    bg_rect: egui::Rect,
    click_rect: egui::Rect,
    row: &mut RowCtx<'_>,
) {
    // The full row is always a click target for selecting the
    // track, registered before the row's content so the real
    // widgets still win hit-testing; this catches the gaps.
    let bg_response = ui.interact(
        click_rect,
        ui.id().with(("track_row_bg", i)),
        egui::Sense::click_and_drag(),
    );
    if bg_response.clicked() {
        selection_click(ui, i, row);
    }
    // Dragging the background moves the track (there is no handle). It
    // also catches a drag that starts on a click-only widget above it,
    // which egui hands to the drag-sensing widget below.
    if bg_response.drag_started_by(egui::PointerButton::Primary) {
        start_track_drag(i, track.id, row);
    }
    if bg_response.hovered() && row.dragging.is_none() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    let will_record = row.will_record(track);
    // The row's regular resting tint (also what a
    // selected row shows, flat): a muted, panel-mixed
    // version of the track's own bright color, not the
    // bright color itself. The pulse below keeps this
    // exact color and varies its own *transparency*
    // instead, fading into the panel background rather
    // than to black.
    let regular_tint = selected_row_tint(ui, track);
    if will_record {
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
    } else if row.visual(track.id).tinted() {
        ui.painter().rect_filled(bg_rect, 0.0, regular_tint);
    }
}

/// The indentation gutter, input knob (or its reserved space), the
/// kind-specific name button, and mute/solo.
pub(super) fn draw_row_header(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut Track,
    row: &mut RowCtx<'_>,
) {
    // The strip left free for the hierarchy's indentation; a press here
    // is the row background's (select, or drag the track).
    let (gutter, _) = ui.allocate_exact_size(
        egui::vec2(HEADER_GUTTER_WIDTH, KNOB_SIZE),
        egui::Sense::hover(),
    );

    // The input knobs' column, the same width on every row so the names
    // line up; hover only, so a press beside the knobs is the row
    // background's.
    let (column, _) = ui.allocate_exact_size(
        egui::vec2(INPUT_KNOB_COL_WIDTH, KNOB_SIZE),
        egui::Sense::hover(),
    );
    if track.shows_input_knobs() {
        draw_input_knobs(ui, i, track, column, row);
    }
    if track.kind == crate::TrackKind::Group {
        // A Group is always top level and has no input knobs: the whole
        // strip left of its name is free.
        draw_fold_control(ui, track, gutter.left(), gutter.union(column), true, row);
    } else if track.kind.links_children() {
        // Its Linked Automation Tracks fold the same way. The triangle sits
        // at the Group's x, right of the one indentation bar such a track
        // has inside a Group; the knobs' column holds the folded count
        // only when it has no knobs.
        let left = gutter.left() + FOLD_TRIANGLE_X - FOLD_TRIANGLE_HALF - 1.0;
        let strip = egui::Rect::from_x_y_ranges(left..=gutter.right(), gutter.y_range());
        let area = if track.shows_input_knobs() {
            strip
        } else {
            strip.union(column)
        };
        let show_count = !track.shows_input_knobs();
        draw_fold_control(ui, track, gutter.left(), area, show_count, row);
    }

    draw_name_button(ui, i, track, row);
    draw_mute_solo(ui, i, track, row);
}

/// A header's disclosure triangle in `area`, the strip left of its name
/// (plan 2.1, default 7): a Group's, folding its members, or a track's
/// with Linked Automation Tracks, folding those. Pointing down while open,
/// right while folded with the count of tracks folded away beside it
/// (when `show_count`: not over a track's input knobs). A click folds or
/// unfolds (`SlimphonicApp::toggle_fold`); a drag from it is still the
/// row's. A track holding nothing shows nothing (the strip stays, so the
/// name doesn't move) and takes no click.
fn draw_fold_control(
    ui: &mut egui::Ui,
    track: &Track,
    header_left: f32,
    area: egui::Rect,
    show_count: bool,
    row: &mut RowCtx<'_>,
) {
    let members = row.fold_members.get(&track.id).copied().unwrap_or(0);
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(("fold_control_probe", track.id)),
            (area, members, track.folded),
        )
    });
    if !fold_control_shown(members) {
        return;
    }
    // The Group's x for every kind: `area` may start right of the header's edge.
    let centre = egui::pos2(header_left + FOLD_TRIANGLE_X, area.center().y);
    let response = ui
        .interact(
            area,
            egui::Id::new(("fold_control", track.id)),
            egui::Sense::click(),
        )
        .on_hover_text(
            match (track.folded, track.kind == crate::TrackKind::Group) {
                (true, true) => "Unfold: show the group's tracks",
                (false, true) => "Fold: collapse the group's tracks to lines",
                (true, false) => "Unfold: show the automation tracks",
                (false, false) => "Fold: collapse the automation tracks to lines",
            },
        );
    if response.clicked() {
        row.actions.toggle_fold = Some(track.id);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let colour = if response.hovered() {
        FOLD_GLYPH_HOVER
    } else {
        FOLD_GLYPH
    };
    let painter = ui.painter();
    painter.add(egui::Shape::convex_polygon(
        fold_triangle(centre, track.folded),
        colour,
        egui::Stroke::NONE,
    ));
    if track.folded && show_count {
        painter.text(
            centre + egui::vec2(FOLD_COUNT_GAP, 0.0),
            egui::Align2::LEFT_CENTER,
            members.to_string(),
            egui::FontId::proportional(crate::UI_FONT_SIZE),
            colour,
        );
    }
}

/// Only a Group that holds tracks has a disclosure triangle.
pub(crate) fn fold_control_shown(members: usize) -> bool {
    members > 0
}

/// A Standard or Expanded row's header and lane. The header keeps its
/// Standard place at the top of the row (plan 2.4/2.5: nothing in it
/// moves when the row expands); the lane spans the whole row, its clips
/// scaled to it. Returns the lane's rect.
pub(super) fn draw_row_content(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut Track,
    rect: egui::Rect,
    row: &mut RowCtx<'_>,
) -> egui::Rect {
    let band = egui::Rect::from_min_size(
        rect.min,
        egui::vec2(
            rect.width(),
            row.layout_config.standard_height.min(rect.height()),
        ),
    );
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(band), |ui| {
        row_frame(ui, band.height(), |ui| {
            draw_row_header(ui, i, track, row);
        });
    });
    // Every lane starts at the ruler's left edge, never where this row's
    // header happened to end: at a fractional scale (1.5) the header's
    // widgets round to the pixel grid differently per kind, which put an
    // Instrument or Automation lane a pixel right of a Samples lane.
    let lane_area = egui::Rect::from_x_y_ranges(row.header_split_x..=rect.right(), rect.y_range());
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(lane_area), |ui| {
        draw_track_lane(ui, i, track, row)
    })
    .inner
}

/// A Collapsed row's lane (the row itself is 3 px): painted exactly as a
/// lane is, its dark background, grid and clip boxes, but with no
/// gestures (its click band, [`collapsed_row_clicks`], takes every press)
/// and no header. A Bus or Group with no lane paints nothing. Returns the
/// lane's rect.
pub(super) fn draw_collapsed_lane(
    ui: &mut egui::Ui,
    track: &Track,
    rect: egui::Rect,
    row: &mut RowCtx<'_>,
) -> egui::Rect {
    let lane_rect = egui::Rect::from_x_y_ranges(row.header_split_x..=rect.right(), rect.y_range());
    let has_lane = !track.kind.is_bus_like() || row.midi_lanes.contains(&track.id);
    if has_lane {
        draw_lane_contents(ui, 0, track, lane_rect, None, row);
    }
    lane_rect
}

/// A Collapsed row's click band (plan 2.5), `click_rect`, taller than its
/// line and registered after every row so it wins over its neighbours'
/// edges: hovering names the track; a click selects it and nothing else
/// (no clip, no drag, no rename), and a plain click on it once selected,
/// which a double-click is too, sets it back to Standard.
pub(super) fn collapsed_row_clicks(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    click_rect: egui::Rect,
    row: &mut RowCtx<'_>,
) {
    // Drag-sensing too, and the drag ignored: otherwise a drag from the
    // band would go to a neighbour row's background under it.
    let response = ui
        .interact(
            click_rect,
            egui::Id::new(("collapsed_row", track.id)),
            egui::Sense::click_and_drag(),
        )
        .on_hover_text(track.name.as_str());
    if response.clicked() {
        let mods = ui.input(|inp| crate::controls::current().click_mods(&inp.modifiers));
        if mods == ClickMods::Plain && row.selection.contains(track.id) {
            row.actions.expand_collapsed = Some(track.id);
        } else {
            row.actions.click_track_idx = Some((i, mods));
        }
    }
}

/// The +/- height buttons on a selected Standard or Expanded row
/// (`HeightState::height_buttons`), at the lane's right edge on the
/// row's Standard band. Drawn after the lane, so a hovered button takes
/// the press (click and drag both) and the lane under it never sees it;
/// a press steps every selected track (`track_layout::height_press`).
pub(super) fn draw_height_buttons(
    ui: &mut egui::Ui,
    track: &Track,
    rect: egui::Rect,
    state: HeightState,
    row: &mut RowCtx<'_>,
) {
    let band_height = row.layout_config.standard_height.min(rect.height());
    let centre_y = rect.top() + band_height / 2.0;
    for &step in state.height_buttons() {
        let button = height_button_rect(rect.right(), centre_y, step);
        let glyph = if step == HeightStep::Larger {
            "+"
        } else {
            "\u{2212}"
        };
        let response = round_step_button(
            ui,
            button,
            ui.id().with(("height_button", track.id, step)),
            glyph,
            true,
        );
        #[cfg(test)]
        ui.ctx().data_mut(|d| {
            let galley = d.get_temp::<egui::Rect>(response.id.with("round_step_glyph"));
            d.insert_temp(
                egui::Id::new(("height_button_probe", track.id, step)),
                button,
            );
            if let Some(galley) = galley {
                d.insert_temp(
                    egui::Id::new(("height_glyph_probe", track.id, step)),
                    galley,
                );
            }
        });
        let response = response.on_hover_text(height_button_tooltip(step, state));
        if response.clicked() {
            row.actions.height_step = Some((track.id, step));
        }
    }
}

/// Input pan beside Input gain (Mixer order), two small knobs in `column`. A
/// bound Recording track's gain knob carries a VU disc, so incoming
/// signal and clipping show at all times, armed or not.
fn draw_input_knobs(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut Track,
    column: egui::Rect,
    row: &mut RowCtx<'_>,
) {
    let (pan_rect, gain_rect) = input_knob_rects(column);
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(("input_knob_rects", track.id)),
            (pan_rect, gain_rect),
        )
    });
    let gain_vu = track.track.input_capture().map(|capture| {
        let held_db = track.view.input_vu_peak_hold.update(
            metering::dbfs_peak(&[capture.peak()]),
            ui.input(|inp| inp.stable_dt),
        );
        let (fill, clipping, _) = crate::ui::mixer::vu_fill_and_clip(held_db, track_color(track));
        (fill, clipping)
    });
    let knobs = [
        (
            pan_rect,
            "track_input_pan",
            parameters::track_input_pan(track),
            &track.track.input_pan_control,
            None,
        ),
        (
            gain_rect,
            "track_input_gain",
            parameters::track_input_gain(track),
            &track.track.input_gain_control,
            gain_vu,
        ),
    ];
    for (rect, salt, param, control, vu) in knobs {
        let automated = match param.id {
            parameters::ParameterId::PluginParam(
                parameters::ParameterOwner::TrackStrip(id),
                index,
            ) => row.automated_strip_knobs.contains(&(id, index)),
            _ => false,
        };
        let mut knob_area = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        // A frozen track's input stage is baked into its file.
        let knob = widget_state_scope(
            &mut knob_area,
            WidgetState::active_if(!track.is_frozen()),
            |ui| {
                crate::ui::mixer::strip_param_knob(
                    ui,
                    egui::Id::new((salt, track.id)),
                    &param,
                    control,
                    INPUT_KNOB_SIZE,
                    vu,
                    automated,
                )
            },
        );
        let target = if salt == "track_input_pan" {
            crate::app_undo::KnobTarget::InputPan(track.id)
        } else {
            crate::app_undo::KnobTarget::InputGain(track.id)
        };
        row.actions.knob_steps.extend(knob.step(target));
        let response = knob.response.on_hover_text(format!(
            "{}: {}",
            param.name,
            param.format.display(param.get())
        ));
        if response.clicked() {
            selection_click(ui, i, row);
        }
    }
}

/// The Input pan (left) and Input gain (right) knob rects: side by side
/// `INPUT_KNOB_GAP` apart, centered on `column`'s middle, right-aligned to
/// its right edge.
pub(super) fn input_knob_rects(column: egui::Rect) -> (egui::Rect, egui::Rect) {
    let size = INPUT_KNOB_SIZE.px();
    let top = column.center().y - size / 2.0;
    let gain_left = column.right() - size;
    let gain = egui::Rect::from_min_size(egui::pos2(gain_left, top), egui::vec2(size, size));
    let pan = gain.translate(egui::vec2(-(size + INPUT_KNOB_GAP), 0.0));
    (pan, gain)
}

/// The warning glyph at the right end of an Automation track's name
/// button while it has `lost_targets`; true when clicked (the caller opens
/// the target dialog). Drawn over the button, so it takes no row space.
fn draw_lost_targets_glyph(ui: &mut egui::Ui, track: &Track, name: &egui::Response) -> bool {
    if track.lost_targets.is_empty() {
        return false;
    }
    let size = KNOB_SIZE.min(name.rect.height());
    let rect = egui::Rect::from_min_size(
        egui::pos2(name.rect.right() - size, name.rect.center().y - size / 2.0),
        egui::vec2(size, size),
    );
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(("lost_targets_glyph_probe", track.id)), rect));
    let response = ui.interact(
        rect,
        ui.id().with(("lost_targets", track.id)),
        egui::Sense::click(),
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        icons::WARNING,
        egui::FontId::proportional(size * 0.8),
        theme::palette().status_error,
    );
    let hovered = response.hovered();
    let clicked = response.clicked();
    response.on_hover_text(format!(
        "Lost target(s):\n{}\nPick a new target.",
        track.lost_targets.join("\n")
    ));
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    clicked
}

/// The name column: an inline rename field while renaming, otherwise the
/// kind's name button (Automation: target picker; Recording: input
/// dialog; Instrument/Bus/Samples: select-then-open) with its context
/// menu and the rename click (`rename_click`).
fn draw_name_button(ui: &mut egui::Ui, i: usize, track: &mut Track, row: &mut RowCtx<'_>) {
    if row.track_rename.is(&track.id) {
        // `add_sized` centers only the TextEdit's box;
        // the text inside stays top-left unless told
        // otherwise, so the name would jump on rename.
        let event = row.track_rename.show(ui, |ui, edit| {
            ui.add_sized(
                [NAME_COL_WIDTH, KNOB_SIZE],
                edit.horizontal_align(egui::Align::Center)
                    .vertical_align(egui::Align::Center),
            )
        });
        if let RenameEvent::Confirmed(typed) = event {
            let candidate = typed.trim().to_string();
            if crate::is_reasonable_name(&candidate) {
                row.actions.rename_commit = Some((i, candidate));
            }
            row.track_rename.finish();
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
            row.visual(track.id) == RowVisual::Selected,
            highlight,
            &truncate_label(&track.name, NAME_MAX_CHARS),
            track
                .freeze_hover()
                .map(|hover| (hover, track.is_frozen_stale())),
            None,
        );
        let name_response = name_drag(i, track.id, name_response, row);
        // Same select-then-open shape as every other
        // track kind's name button, via the shared
        // `select_or_open` helper -- a double-click
        // always lands the popup open (never toggles
        // it closed), a click-again-once-selected
        // toggles it, same as before.
        let click = list_click(ui, egui::Id::new(("track_name", track.id)), &name_response);
        if rename_click(ui, click, &name_response) {
            row.track_rename.start(track.id, track.name.clone());
            row.track_rename_group.clear();
        } else if !modified_click(ui, i, &name_response, row) {
            match select_or_open(click, row.selection.is_sole(track.id)) {
                SelectOpen::Open => {
                    row.actions.focus_track_idx = Some(i);
                    if click.is_double() {
                        ui.memory_mut(|m| m.open_popup(popup_id));
                    } else {
                        ui.memory_mut(|m| m.toggle_popup(popup_id));
                    }
                }
                SelectOpen::Select => row.actions.click_track_idx = Some((i, ClickMods::Plain)),
                SelectOpen::None => {}
            }
        }
        let action = crate::ui::automation_targets_ui::draw_automation_targets_popup(
            ui,
            popup_id,
            &name_response,
            track.id,
            row.automation_target_params,
            &track.automation_targets,
            row.last_touched_target,
            row.recent_touch_targets,
            track.linked_to,
        );
        if let Some(action) = action {
            row.actions.automation_targets_edit = Some((track.id, action));
        }
        if draw_lost_targets_glyph(ui, track, &name_response) {
            row.actions.focus_track_idx = Some(i);
            ui.memory_mut(|m| m.open_popup(popup_id));
        }
        let targets = menu_targets(&name_response, i, track, row);
        let target_count = targets.len();
        if track.linked_to.is_some() {
            // A Linked Automation Track never moves, recolors or ungroups
            // on its own: Delete is all its menu offers (plan 1.8).
            draw_linked_automation_menu(&name_response, target_count, || {
                row.actions.remove_track_idx = Some(i)
            });
        } else {
            let grouping = group_menu_for(track, row);
            let group_targets = targets.clone();
            draw_track_context_menu(
                &name_response,
                || selection_line(target_count).into_iter().collect(),
                track_color_menu(track),
                |pick| row.actions.set_track_color = Some((i, pick)),
                || {
                    row.track_rename.start(track.id, track.name.clone());
                    *row.track_rename_group = targets;
                },
                || row.actions.remove_track_idx = Some(i),
                grouping,
                |action| row.actions.group_action = Some((action, group_targets)),
                None,
                |_| {},
                // No extra options for Automation yet.
                |_ui| {},
            );
        }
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
            row.visual(track.id) == RowVisual::Selected,
            highlight,
            &truncate_label(&track.name, NAME_MAX_CHARS),
            track
                .freeze_hover()
                .map(|hover| (hover, track.is_frozen_stale())),
            None,
        );
        let name_response = name_drag(i, track.id, name_response, row);
        let input_popup_id = egui::Id::new(("input_dialog_popup", track.id));
        // Same select-then-open shape as every other
        // track kind's name button, via the shared
        // `select_or_open` helper.
        let click = list_click(ui, egui::Id::new(("track_name", track.id)), &name_response);
        if rename_click(ui, click, &name_response) {
            row.track_rename.start(track.id, track.name.clone());
            row.track_rename_group.clear();
        } else if !modified_click(ui, i, &name_response, row) {
            match select_or_open(click, row.selection.is_sole(track.id)) {
                SelectOpen::Open => {
                    row.actions.focus_track_idx = Some(i);
                    row.actions.refresh_sources_requested = true;
                    if click.is_double() {
                        ui.memory_mut(|m| m.open_popup(input_popup_id));
                    } else {
                        ui.memory_mut(|m| m.toggle_popup(input_popup_id));
                    }
                }
                SelectOpen::Select => row.actions.click_track_idx = Some((i, ClickMods::Plain)),
                SelectOpen::None => {}
            }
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
        let targets = menu_targets(&name_response, i, track, row);
        let target_count = targets.len();
        let grouping = group_menu_for(track, row);
        let group_targets = targets.clone();
        let freeze_targets = targets.clone();
        draw_track_context_menu(
            &name_response,
            || selection_line(target_count).into_iter().collect(),
            track_color_menu(track),
            |pick| row.actions.set_track_color = Some((i, pick)),
            || {
                row.track_rename.start(track.id, track.name.clone());
                *row.track_rename_group = targets;
            },
            || row.actions.remove_track_idx = Some(i),
            grouping,
            |action| row.actions.group_action = Some((action, group_targets)),
            freeze_menu_for(track),
            |action| row.actions.freeze_action = Some((freeze_targets, action)),
            // Arm-mode/Record now moved to the left-click
            // input dialog's own "Arm for recording"
            // column -- no extra options here anymore.
            |_ui| {},
        );
        name_response.on_hover_text(match &track.audio_input {
            Some(binding) => {
                let losses = track
                    .track
                    .input_capture()
                    .and_then(|c| c.losses().describe(c.sample_rate()));
                match losses {
                    Some(losses) => format!(
                        "Input: {}\nSince connecting: {losses}",
                        binding.display_name
                    ),
                    None => format!("Input: {}", binding.display_name),
                }
            }
            None => "Not connected — click to pick an input".to_string(),
        });
    } else {
        // Instrument and Bus share the name button;
        // only an empty Instrument slot's highlight
        // falls back to neutral grey.
        let highlight = track_color(track);
        let name_response = draw_track_name_button(
            ui,
            row.visual(track.id) == RowVisual::Selected,
            highlight,
            &truncate_label(&track.name, NAME_MAX_CHARS),
            track
                .freeze_hover()
                .map(|hover| (hover, track.is_frozen_stale())),
            track
                .slot
                .missing()
                .map(|m| format!("{} is missing: {}", m.display_name, m.reason.describe())),
        );
        let name_response = name_drag(i, track.id, name_response, row);
        // An empty Instrument track's name button picks a
        // plugin through a combo-box-style popup.
        let is_empty_instrument = track.kind == crate::TrackKind::Instrument
            && matches!(track.slot, InstrumentSlot::Empty);
        let instrument_popup_id = egui::Id::new(("pick_instrument_popup", track.id));
        let click = list_click(ui, egui::Id::new(("track_name", track.id)), &name_response);
        if rename_click(ui, click, &name_response) {
            row.track_rename.start(track.id, track.name.clone());
            row.track_rename_group.clear();
        } else if modified_click(ui, i, &name_response, row) {
            // A selection modifier only changes the selection.
        } else if is_empty_instrument {
            if name_response.clicked() {
                row.actions.click_track_idx = Some((i, ClickMods::Plain));
                ui.memory_mut(|m| m.open_popup(instrument_popup_id));
            }
        } else if track.kind != crate::TrackKind::Instrument {
            // Bus has no user-facing editor: a
            // click just selects.
            if name_response.clicked() {
                row.actions.click_track_idx = Some((i, ClickMods::Plain));
            }
        } else {
            // The reference select-then-open shape
            // every other track kind's name button
            // now also goes through.
            match select_or_open(click, row.selection.is_sole(track.id)) {
                SelectOpen::Open => {
                    row.actions.focus_track_idx = Some(i);
                    row.actions.open_and_focus = Some(i);
                }
                SelectOpen::Select => row.actions.click_track_idx = Some((i, ClickMods::Plain)),
                SelectOpen::None => {}
            }
        }
        if is_empty_instrument {
            picker_popup(ui, instrument_popup_id, &name_response, 160.0, |ui| {
                instrument_picker_ui(ui, row.available_plugins, |slot| {
                    row.actions.change_instrument_action = Some((i, slot))
                });
            });
        }
        let targets = menu_targets(&name_response, i, track, row);
        let target_count = targets.len();
        let grouping = group_menu_for(track, row);
        let group_targets = targets.clone();
        let freeze_targets = targets.clone();
        draw_track_context_menu(
            &name_response,
            || {
                selection_line(target_count)
                    .into_iter()
                    .chain(track_voices_line(track))
                    .collect()
            },
            track_color_menu(track),
            |pick| row.actions.set_track_color = Some((i, pick)),
            || {
                row.track_rename.start(track.id, track.name.clone());
                *row.track_rename_group = targets;
            },
            || row.actions.remove_track_idx = Some(i),
            grouping,
            |action| row.actions.group_action = Some((action, group_targets)),
            freeze_menu_for(track),
            |action| row.actions.freeze_action = Some((freeze_targets, action)),
            |ui| {
                if matches!(
                    track.kind,
                    crate::TrackKind::Instrument | crate::TrackKind::Group
                ) {
                    ui.separator();
                    if ui
                        // not a pill: menu entry
                        .button("Record now")
                        .on_hover_text("Start the transport and record MIDI played into this track")
                        .clicked()
                    {
                        row.actions.record_midi_now_for = Some(track.id);
                        ui.close_menu();
                    }
                }
                match track.kind {
                    crate::TrackKind::Instrument => {
                        ui.separator();
                        ui.menu_button("Change Instrument", |ui| {
                            instrument_picker_ui(ui, row.available_plugins, |slot| {
                                row.actions.change_instrument_action = Some((i, slot))
                            });
                        });
                    }
                    kind if kind.is_bus_like() => {
                        ui.separator();
                        if ui
                            // not a pill: menu entry
                            .button("Clear incoming connections")
                            .on_hover_text(
                                "Unbind every other track currently routed into this bus",
                            )
                            .clicked()
                        {
                            row.actions.clear_incoming_connections_for = Some(track.id);
                            ui.close_menu();
                        }
                    }
                    _ => {}
                }
                if let Some(hover) = crate::app_grouping::add_automation_hover(track.kind) {
                    ui.separator();
                    // not a pill: menu entry
                    if ui.button("Add Automation").on_hover_text(hover).clicked() {
                        row.actions.add_automation_for = Some(track.id);
                        ui.close_menu();
                    }
                }
            },
        );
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
                // Swallows a drag that starts on Mute/Solo (click-only
                // buttons), which would otherwise fall through to the row
                // background and move the track.
                ui.interact(
                    ui.max_rect(),
                    egui::Id::new(("mute_solo_drag_guard", track.id)),
                    egui::Sense::drag(),
                );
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
                        if track.muted {
                            theme::palette().mute_active
                        } else {
                            theme::palette().mute_by_solo
                        },
                    )
                    .on_hover_text("Mute")
                    .clicked()
                    {
                        row.actions.toggle_mute = Some(track.id);
                        row.actions.focus_track_idx = Some(i);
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
                        row.actions.focus_track_idx = Some(i);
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
    if track.kind.is_bus_like() && !row.midi_lanes.contains(&track.id) {
        // A Bus, or a Group with no instrument below, has no lane: a plain
        // clickable placeholder.
        let lane_size = egui::vec2(ui.available_width(), row.row_height);
        let (lane_rect, lane_response) =
            ui.allocate_exact_size(lane_size, egui::Sense::click_and_drag());
        // Nothing is painted: the row's own background shows across it.
        if lane_response.clicked() {
            selection_click(ui, i, row);
        }
        // A Bus's placeholder lane is header-side: a drag moves the track.
        if lane_response.drag_started_by(egui::PointerButton::Primary) {
            start_track_drag(i, track.id, row);
        }
        return lane_rect;
    }

    // The row's full height: a filled rectangle a few px
    // short leaves a visible seam between rows.
    let lane_size = egui::vec2(ui.available_width(), row.row_height);
    let (lane_rect, lane_response) =
        ui.allocate_exact_size(lane_size, egui::Sense::click_and_drag());
    if track.is_frozen() {
        // The one gate for every gesture on a frozen lane: nothing is
        // grabbed, trimmed, erased or opened; the Status bar says why.
        if lane_response.clicked() {
            selection_click(ui, i, row);
        }
        if lane_response.clicked()
            || lane_response.double_clicked()
            || lane_response.secondary_clicked()
            || lane_response.drag_started_by(egui::PointerButton::Primary)
        {
            row.actions.frozen_refused = Some(i);
        }
        draw_lane_contents(ui, i, track, lane_rect, None, row);
        return lane_rect;
    }
    let ids = LaneIds::new(&lane_response);
    lane_hover_cursor(ui, track, lane_rect, &lane_response, &ids, row);
    lane_clicks(ui, i, track, lane_rect, &lane_response, row);
    lane_eraser(i, track, lane_rect, row);
    lane_drag_start(ui, i, track, lane_rect, &lane_response, &ids, row);
    lane_drag_continue(ui, track, lane_rect, &lane_response, &ids, row);
    let gain_active = ui
        .memory(|m| m.data.get_temp::<Option<u64>>(ids.gain_drag))
        .flatten()
        .filter(|_| lane_response.dragged_by(egui::PointerButton::Primary));
    draw_lane_contents(ui, i, track, lane_rect, gain_active, row);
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
    /// A fade handle press: the `FadeDrag` in progress.
    fade_drag: egui::Id,
    /// A gain semicircle press: the clip whose gain is being dragged.
    gain_drag: egui::Id,
    /// A stretch grip press: the `StretchDrag` in progress.
    stretch_drag: egui::Id,
}

impl LaneIds {
    fn new(lane_response: &egui::Response) -> Self {
        Self {
            resize: lane_response.id.with("instance_resize"),
            point_drag: lane_response.id.with("automation_point_drag"),
            segment_drag: lane_response.id.with("automation_segment_drag"),
            fade_drag: lane_response.id.with("clip_fade_drag"),
            gain_drag: lane_response.id.with("clip_gain_drag"),
            stretch_drag: lane_response.id.with("clip_stretch_drag"),
        }
    }
}

/// The fade handles of `track`'s sample clips that show with the pointer at `pointer`.
/// One builder for the press, the clicks, the cursor and the painting, so they agree.
fn track_fade_handles(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pointer: Option<egui::Pos2>,
) -> (FadeHandles, Vec<crate::clip_mix::ResolvedClip>) {
    if track.lane_clip_kind() != ClipKind::Sample {
        return (FadeHandles::default(), Vec::new());
    }
    let resolved = crate::clip_mix::resolve_track(
        &track.sample_instances,
        row.libs.sample,
        row.libs.tempo_bpm,
        row.mix_rate,
        row.declick_clip_edges,
    );
    let selected: Vec<(ClipKind, u64)> = row
        .selected_instance
        .iter()
        .filter(|sel| sel.track_id == track.id)
        .map(|sel| (sel.kind, sel.instance_id))
        .collect();
    let handles = FadeHandles::build(
        row.view,
        lane_rect,
        &resolved,
        &selected,
        pointer,
        crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config)
            && !track.is_frozen(),
    );
    (handles, resolved)
}

/// The fade edit a right-click at `pos` makes, if it lands on a handle: the curve or
/// circle returns to the automatic curve, a triangle to the automatic length; a
/// double-click (`toggle`) makes none (one curve covers every shape).
fn fade_click_edit(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pos: egui::Pos2,
    toggle: bool,
) -> Option<(u64, FadeEdit)> {
    let (handles, _) = track_fade_handles(track, lane_rect, row, Some(pos));
    let (instance_id, side, grab) = hit_fade(&handles.hit(pos)?)?;
    let kind = match (grab, toggle) {
        (_, true) => return None,
        (FadeGrab::Tension, false) => FadeEditKind::ResetCurve,
        (FadeGrab::Length, false) => FadeEditKind::ResetToAuto,
    };
    Some((
        track.id,
        FadeEdit {
            instance_id,
            side,
            kind,
        },
    ))
}

/// The covered clip whose strip lies under `pos`, as a hit the click and the press take
/// before the beat-only body test (the clip above it owns every other pixel).
fn covered_strip_hit(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pos: egui::Pos2,
) -> Option<u64> {
    if track.lane_clip_kind() != ClipKind::Sample
        || track.is_frozen()
        || !crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config)
    {
        return None;
    }
    let (_, resolved) = track_fade_handles(track, lane_rect, row, Some(pos));
    covered_strip_at(row.view, lane_rect, &resolved, pos)
}

/// Right-click reset of the handle under `pos`, if any: a fade triangle returns to auto,
/// its curve or circle to S-curve and no tension, the semicircle to 0 dB. The edit goes
/// to the actions; `true` when `pos` lies on a handle, whatever the edit would change.
fn handle_reset(
    track: &Track,
    lane_rect: egui::Rect,
    row: &mut RowCtx<'_>,
    pos: egui::Pos2,
) -> bool {
    if track.lane_clip_kind() != ClipKind::Sample {
        return false;
    }
    let (handles, _) = track_fade_handles(track, lane_rect, row, Some(pos));
    let Some(hit) = handles.hit(pos) else {
        return false;
    };
    if let Some(id) = hit_gain(&hit) {
        row.actions.gain_edit = Some((
            track.id,
            GainEdit {
                instance_id: id,
                kind: GainEditKind::Reset,
            },
        ));
    } else {
        row.actions.fade_edit = fade_click_edit(track, lane_rect, row, pos, false);
    }
    true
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
                        |inst| inst.length_beats(row.libs.sample, row.libs.tempo_bpm),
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
    // On a sample lane the handles decide: a fade-length handle keeps the normal pointer
    // even on the clip's edge, so the resize cursor means trim and nothing else.
    let handle_hit = if is_sample_track {
        lane_response.hover_pos().and_then(|pos| {
            track_fade_handles(track, lane_rect, row, Some(pos))
                .0
                .hit(pos)
        })
    } else {
        None
    };
    if let Some(icon) = super::fade_handles::lane_cursor(near_edge, handle_hit.as_ref()) {
        ui.ctx().set_cursor_icon(icon);
    }
    let stretching = ui
        .memory(|m| m.data.get_temp::<Option<StretchDrag>>(ids.stretch_drag))
        .flatten()
        .is_some()
        && lane_response.dragged_by(egui::PointerButton::Primary);
    if stretching {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
    } else if handle_hit.as_ref().and_then(hit_stretch).is_some() {
        lane_response
            .clone()
            .on_hover_text(stretch_grips::HOVER_TEXT);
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
                    clip.editable_points(),
                    &beat_to_x,
                    &value_to_y,
                    pos,
                    crate::ui::automation_ui::LANE_POINT_HIT_RADIUS,
                )
                .is_some()
                    || crate::ui::automation_ui::end_point_near(
                        clip.editable_points(),
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(pos),
                    )
                    .is_some();
                let near_curve = !near_point
                    && crate::ui::automation_ui::curve_distance(
                        clip.editable_points(),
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

/// Where placement `instance_id` is drawn on screen: its span on the
/// lane, cut to the lane's visible part.
fn placement_screen_rect(
    row: &RowCtx<'_>,
    track: &Track,
    kind: ClipKind,
    instance_id: u64,
    lane_rect: egui::Rect,
) -> Option<egui::Rect> {
    let (start, len) = row.libs.span(track, kind, instance_id)?;
    let x0 = row.view.beat_to_x(lane_rect, start).max(lane_rect.left());
    let x1 = row
        .view
        .beat_to_x(lane_rect, start + len)
        .min(lane_rect.right());
    (x1 > x0).then(|| egui::Rect::from_x_y_ranges(x0..=x1, lane_rect.top()..=lane_rect.bottom()))
}

/// Double-click, click, the rename click and right-click on the lane.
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
    // A MIDI clip on a track with no instrument could never sound, so
    // nothing is placed there. A Group's lane only exists while it holds
    // an instrument (`midi_lanes`), and its own slot is always empty.
    let can_place_here = lane_kind != ClipKind::Midi
        || row.midi_lanes.contains(&track.id) && track.kind.is_bus_like()
        || !matches!(track.slot, InstrumentSlot::Empty);
    let click = lane_click(
        ui,
        ("tracks_lane", track.id),
        lane_response,
        row.view,
        lane_rect,
        row.grid_division,
        |beat| row.libs.hit(track, lane_kind, beat).map(|(id, _)| id),
    );
    if click.is_double() {
        if let Some(pos) = lane_response.interact_pointer_pos() {
            let beat = row.view.x_to_beat(lane_rect, pos.x);
            match lane_kind {
                // A sample clip has no editor to open; on its fade curve the
                // double-click toggles S-curve / single.
                ClipKind::Sample => {
                    row.actions.fade_edit = fade_click_edit(track, lane_rect, row, pos, true);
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
                        let snap = automation_point_snap(row.snap_grid(), row.effective_snap, inst);
                        match classify_automation_double_click(clip, &map, pos, snap) {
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
                    row.actions.focus_track_idx = Some(i);
                }
                ClipKind::Midi => match row.libs.hit(track, lane_kind, beat) {
                    Some((instance_id, clip)) => {
                        if let ClipRef::Midi(midi_id) = clip {
                            row.actions.open_piano_roll_for =
                                Some((midi_id, Some((track.id, instance_id))));
                        }
                        row.actions.focus_track_idx = Some(i);
                    }
                    None if can_place_here => {
                        row.actions.place_new_midi_at = Some((i, beat));
                        row.actions.focus_track_idx = Some(i);
                    }
                    None => {}
                },
            }
        }
    } else if click.is_single() {
        // Click one: select and load it onto the cursor (the selection
        // modifiers extend or toggle the set; the rename click selects it
        // and renames, below). A press never changed the selection, so a
        // drag of a selected clip can carry the set. Click empty space: select, and stamp the loaded
        // clip there if it's this lane's kind -- the one deliberate
        // exception to "a single click never creates content" (a new
        // clip is double-click's job).
        let beat = lane_response
            .interact_pointer_pos()
            .map(|pos| row.view.x_to_beat(lane_rect, pos.x));
        // A covered clip's strip is clickable though a clip above owns its beats.
        let strip = lane_response
            .interact_pointer_pos()
            .and_then(|pos| covered_strip_hit(track, lane_rect, row, pos))
            .and_then(|id| {
                let inst = track.sample_instances.iter().find(|c| c.id == id)?;
                Some((id, ClipRef::Sample(inst.sample_id)))
            });
        match strip.or_else(|| beat.and_then(|beat| row.libs.hit(track, lane_kind, beat))) {
            Some((instance_id, clip)) => {
                *row.loaded_clip = Some(crate::app_clips::LoadedClip {
                    clip,
                    copy: track.clip_instance_copy(lane_kind, instance_id),
                });
                let mods = ui.input(|inp| crate::controls::current().click_mods(&inp.modifiers));
                row.actions.clip_click = Some((
                    crate::app_clips::SelectedClipInstance {
                        track_id: track.id,
                        kind: lane_kind,
                        instance_id,
                    },
                    mods,
                ));
                row.actions.focus_track_idx = Some(i);
            }
            None => {
                row.selected_instance.clear();
                if let (Some(loaded), Some(beat)) = (row.loaded_clip.clone(), beat) {
                    if loaded.clip.kind() == lane_kind && can_place_here {
                        row.actions.place_loaded_at = Some((i, beat, loaded));
                    }
                }
                if ui.input(|inp| inp.modifiers.is_none()) {
                    row.actions.browser_tab = Some(crate::ui::LeftTab::Clips);
                }
                selection_click(ui, i, row);
            }
        }
    }
    // The rename click on a placement renames its library clip, the popup
    // just above this placement. A double-click opens the editor, so only
    // the Shift+click form applies here (F2, Ctrl+R and the menu always
    // rename).
    if rename_shift_click(ui, lane_response) {
        let hit = lane_response.interact_pointer_pos().and_then(|pos| {
            row.libs
                .hit(track, lane_kind, row.view.x_to_beat(lane_rect, pos.x))
        });
        if let Some((instance_id, clip)) = hit {
            if let Some(rect) = placement_screen_rect(row, track, lane_kind, instance_id, lane_rect)
            {
                row.actions.start_rename_clip =
                    Some((clip, row.libs.name(clip).unwrap_or_default(), rect));
            }
        }
    }
    // A right-button press where right-click erases clears the clip selection, whether
    // or not it hits a clip (the piano roll does the same for notes).
    let erasing_press = ui.input(|inp| {
        inp.pointer.button_pressed(egui::PointerButton::Secondary)
            && crate::controls::current().eraser(true, &inp.modifiers)
    });
    // A press on a handle resets it and leaves the selection alone.
    if erasing_press && lane_response.hovered() {
        let on_handle = lane_response.hover_pos().is_some_and(|pos| {
            lane_kind == ClipKind::Sample
                && track_fade_handles(track, lane_rect, row, Some(pos))
                    .0
                    .hit(pos)
                    .is_some()
        });
        row.actions.clear_clip_selection = !on_handle;
    }
    // Right-click a placement where right-click means the menu: its menu
    // (Open, Rename, Remove). Where it means delete, the eraser took the
    // press (`lane_eraser`): a click is a stroke of length zero.
    if lane_response.secondary_clicked() {
        let menu = ui.input(|inp| {
            crate::controls::current().rmb_on_item(&inp.modifiers)
                == crate::controls::RmbAction::Menu
        });
        if let Some(pos) = lane_response.interact_pointer_pos().filter(|_| menu) {
            if handle_reset(track, lane_rect, row, pos) {
                // The handle took the click.
            } else if let Some((instance_id, clip)) =
                row.libs
                    .hit(track, lane_kind, row.view.x_to_beat(lane_rect, pos.x))
            {
                let rect = placement_screen_rect(row, track, lane_kind, instance_id, lane_rect)
                    .unwrap_or(egui::Rect::from_center_size(pos, egui::Vec2::ZERO));
                row.actions.clip_menu = Some(ClipMenu {
                    track_idx: i,
                    kind: lane_kind,
                    instance_id,
                    clip,
                    pos,
                    rect,
                });
            } else if lane_kind == ClipKind::Automation {
                // Empty space on an Automation lane: the menu that starts a new LFO-macher.
                row.actions.lane_menu = Some(crate::ui::tracks::LaneMenu {
                    track_idx: i,
                    beat: row.view.x_to_beat(lane_rect, pos.x).max(0.0),
                    pos,
                });
            }
        }
    }
}

/// The eraser stroke over this lane: every placement it crosses goes. On
/// an automation lane an interior point under the stroke goes instead,
/// and the placement itself only on a click that hits no point, so a
/// sweep through a curve thins it without taking the clip.
fn lane_eraser(i: usize, track: &Track, lane_rect: egui::Rect, row: &mut RowCtx<'_>) {
    let Some((a, b)) = row.eraser_stroke else {
        return;
    };
    let lane_kind = track.lane_clip_kind();
    // A press that starts on a handle resets it and erases nothing, this sweep through.
    if row.eraser_first_frame && lane_rect.contains(b) && handle_reset(track, lane_rect, row, b) {
        row.actions.eraser_suppressed = true;
        return;
    }
    for pos in crate::app_eraser::stroke_samples(a, b) {
        if !lane_rect.contains(pos) {
            continue;
        }
        if lane_kind == ClipKind::Automation {
            let point_hit = automation_instance_at(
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
                    clip.editable_points(),
                    &beat_to_x,
                    &value_to_y,
                    pos,
                    crate::ui::automation_ui::LANE_POINT_HIT_RADIUS,
                )
                .map(|point_id| (inst.clip_id, point_id))
            });
            if let Some((clip_id, point_id)) = point_hit {
                row.actions
                    .eraser_hits
                    .push(EraserHit::Point { clip_id, point_id });
                continue;
            }
            if !row.eraser_click {
                continue;
            }
        }
        if let Some((instance_id, _)) =
            row.libs
                .hit(track, lane_kind, row.view.x_to_beat(lane_rect, pos.x))
        {
            row.actions.eraser_hits.push(EraserHit::Instance {
                track_idx: i,
                kind: lane_kind,
                instance_id,
            });
        }
    }
}

/// A primary-button drag starting on the lane: classify the press once
/// (automation point, then edge resize, then curve bend, then body drag
/// or Ctrl+drag duplicate; an empty lane starts nothing) and remember
/// it for `lane_drag_continue`.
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
        // A fade handle wins over everything under it: remember the gesture, one undo
        // step opened here, and leave the trim and move machinery untouched.
        let handle_hit = press_pos
            .filter(|_| lane_kind == ClipKind::Sample)
            .and_then(|pos| {
                let (handles, resolved) = track_fade_handles(track, lane_rect, row, Some(pos));
                Some((handles.hit(pos)?, resolved))
            });
        let gain_grab = handle_hit.as_ref().and_then(|(hit, _)| hit_gain(hit));
        let fade_grab = handle_hit.as_ref().and_then(|(hit, resolved)| {
            let (id, side, grab) = hit_fade(hit)?;
            let r = resolved.iter().find(|r| r.id == id)?;
            Some(FadeDrag {
                instance_id: id,
                side,
                grab,
                start_len_beats: match side {
                    FadeSide::In => r.fade_in_beats,
                    FadeSide::Out => r.fade_out_beats,
                },
                clip_start_beat: r.start_beat,
                clip_end_beat: r.end_beat,
                start_tension: match side {
                    FadeSide::In => r.fade_in_tension,
                    FadeSide::Out => r.fade_out_tension,
                },
            })
        });
        let stretch_grab = handle_hit.as_ref().and_then(|(hit, _)| {
            let (id, side) = hit_stretch(hit)?;
            let inst = track.sample_instances.iter().find(|c| c.id == id)?;
            let lib = row.libs.sample.iter().find(|c| c.id == inst.sample_id)?;
            Some(StretchDrag::begin(inst, lib, row.libs.tempo_bpm, side))
        });
        ui.memory_mut(|m| {
            m.data.insert_temp(ids.fade_drag, fade_grab);
            m.data.insert_temp(ids.gain_drag, gain_grab);
            m.data.insert_temp(ids.stretch_drag, stretch_grab);
        });
        if fade_grab.is_some() || gain_grab.is_some() || stretch_grab.is_some() {
            row.actions.clip_resize_begun = true;
            ui.memory_mut(|m| {
                m.data.insert_temp(resize_id, None::<InstanceDragState>);
                m.data.insert_temp(point_drag_id, None::<(u64, u64, bool)>);
                m.data.insert_temp(segment_drag_id, None::<(u64, u64)>);
            });
            return;
        }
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
                        clip.editable_points(),
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(*pos),
                    ) {
                        return Some((inst.id, hit.point_id, false));
                    }
                    crate::ui::automation_ui::end_point_near(
                        clip.editable_points(),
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
                ClipKind::Automation => {
                    let action = classify_press(
                        &track.automation_instances,
                        |inst| inst.effective_length(row.libs.automation),
                        |inst| inst.minimal_length(row.libs.automation, row.beats_per_bar),
                        row.view,
                        lane_rect,
                        press_pos,
                    );
                    // A generated clip has nothing behind its edges: the left
                    // one moves the placement, it never trims.
                    match action {
                        Some(PressAction::Resize(state))
                            if track
                                .automation_instances
                                .iter()
                                .find(|i| i.id == state.instance_id)
                                .is_some_and(|i| i.is_generated(row.libs.automation)) =>
                        {
                            Some(PressAction::Resize(state.without_content_bounds()))
                        }
                        other => other,
                    }
                }
                ClipKind::Sample => press_pos
                    .and_then(|pos| {
                        // A covered clip's strip moves that clip, not the one above.
                        let id = covered_strip_hit(track, lane_rect, row, pos)?;
                        let inst = track.sample_instances.iter().find(|c| c.id == id)?;
                        Some(PressAction::Body {
                            id,
                            grab_offset_beats: row.view.x_to_beat(lane_rect, pos.x)
                                - inst.placement().start_beat,
                        })
                    })
                    .or_else(|| {
                        classify_press(
                            &track.sample_instances,
                            |inst| inst.length_beats(row.libs.sample, row.libs.tempo_bpm),
                            |_| None,
                            row.view,
                            lane_rect,
                            press_pos,
                        )
                    }),
                ClipKind::Midi => classify_press(
                    &track.midi_instances,
                    |inst| inst.effective_length(row.libs.midi, row.beats_per_bar),
                    |_| None,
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
                                clip.editable_points(),
                                &beat_to_x,
                                &value_to_y,
                                *pos,
                            ) <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE;
                            near_curve
                                .then(|| {
                                    crate::ui::automation_ui::segment_at(
                                        clip.editable_points(),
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
                        if ui.input(|inp| crate::controls::current().copy_drag(&inp.modifiers)) {
                            // The copy modifier: leave the original and drag a
                            // fresh copy whose id is predicted here
                            // (a direct field read; the loop's borrow
                            // of `self.tracks` rules out a method on the app).
                            let pressed = crate::app_clips::SelectedClipInstance {
                                track_id: track.id,
                                kind: lane_kind,
                                instance_id: id,
                            };
                            let predicted = match lane_kind {
                                ClipKind::Midi => row.next_midi_instance_id,
                                ClipKind::Sample => row.next_sample_instance_id,
                                ClipKind::Automation => row.next_automation_instance_id,
                            };
                            if row.selected_instance.len() >= 2
                                && row.selected_instance.contains(&pressed)
                            {
                                // Every selected clip is copied once the
                                // actions apply; the pressed clip's copy
                                // gets the first id.
                                instance_id = predicted;
                                row.actions.duplicate_set_to_create = Some(pressed);
                            } else if let Some(copy) = track.clip_instance_copy(lane_kind, id) {
                                instance_id = predicted;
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
                    // Empty lane: the box selection starts here. The track
                    // reorder grab lives on the header side only.
                    None => {
                        if let Some(press) = press_pos {
                            row.select_box.press(ui.ctx(), press);
                        }
                        None
                    }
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

/// One frame of a fade handle drag: the length follows the pointer's sideways travel
/// since the press, the tension its vertical travel since the last frame.
fn fade_drag_continue(
    ui: &egui::Ui,
    track: &mut Track,
    lane_rect: egui::Rect,
    drag: FadeDrag,
    row: &mut RowCtx<'_>,
) {
    let Some(inst) = track
        .sample_instances
        .iter_mut()
        .find(|c| c.id == drag.instance_id)
    else {
        return;
    };
    let fade = match drag.side {
        FadeSide::In => &mut inst.fade_in,
        FadeSide::Out => &mut inst.fade_out,
    };
    match drag.grab {
        FadeGrab::Length => {
            let (Some(press), Some(cur)) = (
                ui.input(|inp| inp.pointer.press_origin()),
                ui.input(|inp| inp.pointer.interact_pos()),
            ) else {
                return;
            };
            let delta_beats =
                f64::from((cur.x - press.x) / lane_rect.width() * row.view.visible_beats());
            let secs = dragged_fade_secs(
                drag.side,
                drag.clip_start_beat,
                drag.clip_end_beat,
                drag.start_len_beats,
                delta_beats,
                row.libs.tempo_bpm,
                row.snap_grid(),
                row.effective_snap,
            );
            set_manual_secs(fade, secs);
            row.actions.fade_status = Some(drag_status(
                drag.side,
                drag.grab,
                fade,
                drag.start_tension,
                secs,
            ));
        }
        FadeGrab::Tension => {
            bend_tension(
                fade,
                drag.start_tension,
                ui.input(|inp| inp.pointer.delta().y),
            );
            row.actions.fade_status = Some(drag_status(
                drag.side,
                drag.grab,
                fade,
                drag.start_tension,
                0.0,
            ));
        }
    }
}

/// One frame of a stretch drag: the grabbed corner follows the pointer's sideways travel
/// since the press, the clip is rewritten from the press state, and the readout rides
/// beside the pointer.
fn stretch_drag_continue(
    ui: &egui::Ui,
    track: &mut Track,
    lane_rect: egui::Rect,
    drag: StretchDrag,
    row: &mut RowCtx<'_>,
) {
    let (Some(press), Some(cur)) = (
        ui.input(|inp| inp.pointer.press_origin()),
        ui.input(|inp| inp.pointer.interact_pos()),
    ) else {
        return;
    };
    let Some(inst) = track
        .sample_instances
        .iter_mut()
        .find(|c| c.id == drag.instance_id)
    else {
        return;
    };
    let delta_beats = (cur.x - press.x) / lane_rect.width() * row.view.visible_beats();
    let snap = row.effective_snap;
    let result = stretch_grips::stretched(&drag, delta_beats, row.snap_grid(), snap);
    stretch_grips::apply(inst, &drag, &result);
    let text = stretch_grips::readout(
        result.ratio,
        drag.sample_bpm,
        result.length,
        row.libs.tempo_bpm,
        row.beats_per_bar,
    );
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("stretch_readout"),
    ));
    let galley =
        painter.layout_no_wrap(text, egui::FontId::proportional(11.0), egui::Color32::WHITE);
    let at = cur + egui::vec2(14.0, -galley.size().y - 8.0);
    painter.rect_filled(
        egui::Rect::from_min_size(at, galley.size()).expand(3.0),
        2.0,
        egui::Color32::from_black_alpha(200),
    );
    painter.galley(at, galley, egui::Color32::WHITE);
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
        if let Some(Some(instance_id)) =
            ui.memory(|m| m.data.get_temp::<Option<u64>>(ids.gain_drag))
        {
            // The press opened the undo step; each later frame shifts the gain.
            if !lane_response.drag_started_by(egui::PointerButton::Primary) {
                let dy = ui.input(|inp| inp.pointer.delta().y);
                let fine = ui.input(|inp| crate::controls::current().fine(&inp.modifiers));
                row.actions.gain_edit = Some((
                    track.id,
                    GainEdit {
                        instance_id,
                        kind: GainEditKind::Shift(gain_delta_db(dy, fine)),
                    },
                ));
            }
        } else if let Some(Some(drag)) =
            ui.memory(|m| m.data.get_temp::<Option<StretchDrag>>(ids.stretch_drag))
        {
            // The press opened the undo step; each frame restretches from the press.
            if !lane_response.drag_started_by(egui::PointerButton::Primary) {
                stretch_drag_continue(ui, track, lane_rect, drag, row);
            }
        } else if let Some(Some(drag)) =
            ui.memory(|m| m.data.get_temp::<Option<FadeDrag>>(ids.fade_drag))
        {
            // The press chose the gesture and opened its undo step; this frame's change.
            if !lane_response.drag_started_by(egui::PointerButton::Primary) {
                fade_drag_continue(ui, track, lane_rect, drag, row);
            }
        } else if let Some(Some((instance_id, point_id, value_only))) =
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
                        let snap = automation_point_snap(row.snap_grid(), row.effective_snap, inst);
                        let value = crate::ui::automation_ui::snap_value(
                            map.y_to_value(pos.y),
                            snap.is_some(),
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
                            let time_beats =
                                crate::ui::automation_ui::snap_time(map.x_to_beat(pos.x), snap);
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
            if lane_response.drag_started_by(egui::PointerButton::Primary) {
                // The checkpoint is taken before the first change; the delta
                // is measured from the press, so skipping this frame loses none.
                row.actions.clip_resize_begun = true;
            } else if let (Some(press), Some(cur)) = (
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
                        row.snap_grid(),
                        row.effective_snap,
                    );
                } else if is_sample_track {
                    apply_resize(
                        &mut track.sample_instances,
                        &state,
                        delta_beats,
                        row.snap_grid(),
                        row.effective_snap,
                    );
                } else {
                    apply_resize(
                        &mut track.midi_instances,
                        &state,
                        delta_beats,
                        row.snap_grid(),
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
    gain_active: Option<u64>,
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
    // A dragged set hides every member here; the shadows are drawn below.
    let set_members: Vec<(ClipKind, u64)> = match row.set_drag {
        Some((plan, _)) => plan
            .members
            .iter()
            .filter(|(_, sel, _)| sel.track_id == track.id)
            .map(|(_, sel, _)| (sel.kind, sel.instance_id))
            .collect(),
        None => Vec::new(),
    };
    let hidden = |kind: ClipKind, id: u64| set_members.contains(&(kind, id));
    let lane_instances: std::borrow::Cow<[MidiClipInstance]> = match dragging_this_instance {
        Some(hide_id) => std::borrow::Cow::Owned(
            track
                .midi_instances
                .iter()
                .filter(|inst| inst.id != hide_id && !hidden(ClipKind::Midi, inst.id))
                .cloned()
                .collect(),
        ),
        None if !set_members.is_empty() => std::borrow::Cow::Owned(
            track
                .midi_instances
                .iter()
                .filter(|inst| !hidden(ClipKind::Midi, inst.id))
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
                .filter(|inst| inst.id != hide_id && !hidden(ClipKind::Sample, inst.id))
                .cloned()
                .collect(),
        ),
        None if !set_members.is_empty() => std::borrow::Cow::Owned(
            track
                .sample_instances
                .iter()
                .filter(|inst| !hidden(ClipKind::Sample, inst.id))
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
                    .filter(|inst| inst.id != hide_id && !hidden(ClipKind::Automation, inst.id))
                    .cloned()
                    .collect(),
            ),
            None if !set_members.is_empty() => std::borrow::Cow::Owned(
                track
                    .automation_instances
                    .iter()
                    .filter(|inst| !hidden(ClipKind::Automation, inst.id))
                    .cloned()
                    .collect(),
            ),
            None => std::borrow::Cow::Borrowed(&track.automation_instances),
        };
    let selected_here: Vec<(ClipKind, u64)> = row
        .selected_instance
        .iter()
        .filter(|sel| sel.track_id == track.id)
        .map(|sel| (sel.kind, sel.instance_id))
        .collect();
    let resolved_clips = crate::clip_mix::resolve_track(
        &lane_sample_instances,
        row.libs.sample,
        row.libs.tempo_bpm,
        row.mix_rate,
        row.declick_clip_edges,
    );
    let mut fade_handles = FadeHandles::build(
        row.view,
        lane_rect,
        &resolved_clips,
        &selected_here,
        row.pointer_pos,
        crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config)
            && !track.is_frozen(),
    );
    fade_handles.gain_active = gain_active;
    // A running Groovebox Play on this track silences its placed clips (on a Group's lane
    // too, the instruments below are what the pattern takes over, but only this track's own
    // lane is marked).
    let pattern_wins = row
        .groovebox_play
        .is_some_and(|(id, _)| id == track.id && track.groovebox.is_some());
    if pattern_wins {
        let bar_beats = row.beats_per_bar;
        for inst in lane_instances.iter() {
            let len = inst.effective_length(row.libs.midi, bar_beats);
            let rect = egui::Rect::from_x_y_ranges(
                row.view.beat_to_x(lane_rect, inst.start_beat)
                    ..=row.view.beat_to_x(lane_rect, inst.start_beat + len),
                lane_rect.y_range(),
            );
            let id = ui.id().with(("pattern_wins_hover", track.id, inst.id));
            ui.interact(rect, id, egui::Sense::hover())
                .on_hover_text("Silent while Groovebox Play runs");
        }
    }
    draw_lane(
        ui.painter(),
        lane_rect,
        row.meter,
        row.total_bars.ceil() as u32,
        row.grid_division,
        row.view,
        row.loop_range,
        row.playhead_beats,
        row.playing,
        &lane_instances,
        row.libs.midi,
        &lane_sample_instances,
        row.libs.sample,
        row.libs.tempo_bpm,
        &resolved_clips,
        &fade_handles,
        &lane_automation_instances,
        row.libs.automation,
        track_color(track),
        row.visual(track.id).tinted(),
        row.visuals,
        row.pointer_pos,
        &selected_here,
        crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config),
        track.is_frozen() || pattern_wins,
        row.provisional_clips,
        row.clip_renders,
        row.mix_rate,
    );
    // A Groovebox whose window is shown has its temporary MIDI where it plays: the bar
    // under the playhead, or where its Play began.
    if let Some(groovebox) = track.groovebox.as_ref().filter(|_| track.view.show_editor) {
        let anchor = row
            .groovebox_play
            .filter(|&(id, _)| id == track.id)
            .map(|(_, anchor)| anchor)
            .unwrap_or_else(|| {
                (row.playhead_beats / row.beats_per_bar).floor() * row.beats_per_bar
            });
        let len = crate::app_groovebox_play::pattern_beats(groovebox);
        draw_groovebox_ghost(ui, row.view, lane_rect, anchor, len, track_color(track));
    }
    if let Some((_, delta)) = row.set_drag {
        for (kind, id) in &set_members {
            if let Some((start, len)) = row.libs.span(track, *kind, *id) {
                draw_landing_preview(ui, row.view, lane_rect, start + delta, len);
            }
        }
    }
    // Where F2 / Ctrl+R's clip rename popup goes for the selected
    // placement.
    if let Some(sel) = row
        .selected_instance
        .focus()
        .filter(|sel| sel.track_id == track.id)
    {
        row.actions.selected_clip_rect =
            placement_screen_rect(row, track, sel.kind, sel.instance_id, lane_rect);
    }

    // A live take in progress: a growing placeholder
    // (no real library sample exists until it's
    // stopped) with its own live waveform, folded
    // by the take writer as it writes (`plans/
    // 20260919.WaveformLodAndInlineAutomation.md`
    // Part A) -- the same column drawing a placed
    // sample clip's stored overview uses.
    if let Some(take) = row.active_takes.get(&track.id) {
        let frames = take.writer.frames_written();
        let length_beats =
            take_writer::frames_to_beats(frames, take.sample_rate, row.tempo_bpm).max(0.02);
        let rect = take_box_rect(
            row.view,
            lane_rect,
            take.start_beat,
            take.start_beat + length_beats,
        );
        let painter = ui.painter().with_clip_rect(lane_rect);
        let channels = if take.writer.channels() <= 1 { 1 } else { 2 };
        draw_take_box(
            &painter,
            rect,
            &format!("{} REC", icons::RECORD),
            |painter| {
                if crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config) {
                    take.writer.with_buckets_so_far(|buckets| {
                        draw_clip_waveform(
                            painter,
                            row.view,
                            lane_rect,
                            rect,
                            take.start_beat,
                            0.0,
                            0.0,
                            length_beats,
                            60.0 / row.tempo_bpm.max(1.0),
                            buckets,
                            take.writer.buckets_per_second(),
                            channels,
                            egui::Color32::WHITE.gamma_multiply(0.8),
                            1.0,
                            None,
                        )
                    });
                }
            },
        );
        ui.ctx().request_repaint();
    }
    if let Some(take) = row.midi_takes.get(&track.id) {
        let end = midi_take_end_beat(take, row.playhead_beats);
        let rect = take_box_rect(row.view, lane_rect, take.start_bar_beat, end);
        let painter = ui.painter().with_clip_rect(lane_rect);
        let notes: Vec<crate::audio::PlacedMidiNote> = take
            .closed_notes()
            .map(|n| crate::audio::PlacedMidiNote {
                note: n.note,
                start_beat: take.start_bar_beat + n.start_beat,
                length_beats: n.length_beats.max(1.0 / 960.0),
                velocity: n.velocity,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Default::default(),
            })
            .collect();
        draw_take_box(
            &painter,
            rect,
            &format!("{} REC", icons::RECORD),
            |painter| {
                if crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config)
                    && rect.width() > 10.0
                {
                    if let Some(range) = pitch_range(notes.iter().map(|n| n.note)) {
                        draw_note_silhouette(painter, row.view, lane_rect, rect, &notes, range);
                    }
                }
            },
        );
        ui.ctx().request_repaint();
    }
}

/// The growing box of a running take on its lane: from `start_beat` to
/// `end_beat`, at least one pixel wide.
pub(super) fn take_box_rect(
    view: TimelineView,
    lane_rect: egui::Rect,
    start_beat: f32,
    end_beat: f32,
) -> egui::Rect {
    let x0 = view.beat_to_x(lane_rect, start_beat);
    let x1 = view.beat_to_x(lane_rect, end_beat);
    egui::Rect::from_min_max(
        egui::pos2(x0, lane_rect.top() + 2.0),
        egui::pos2(x1.max(x0 + 1.0), lane_rect.bottom() - 1.0),
    )
}

/// Where a running MIDI take's box ends: the playhead, or the loop range's
/// end once the take wrapped.
pub(super) fn midi_take_end_beat(take: &crate::midi_take::MidiTake, playhead_beats: f32) -> f32 {
    let end = match take.range {
        Some((_, range_end)) if take.wrapped => range_end,
        _ => playhead_beats,
    };
    end.max(take.start_bar_beat + 0.02)
}

/// One take's box, audio or MIDI: the record-coloured fill, the kind's own
/// `content` (waveform or note silhouette) and the label.
fn draw_take_box(
    painter: &egui::Painter,
    rect: egui::Rect,
    label: &str,
    content: impl FnOnce(&egui::Painter),
) {
    painter.rect_filled(
        rect,
        2.0,
        theme::palette().record_active.gamma_multiply(0.55),
    );
    content(painter);
    painter.text(
        rect.left_top() + egui::vec2(3.0, 1.0),
        egui::Align2::LEFT_TOP,
        label,
        egui::FontId::proportional(10.0),
        egui::Color32::WHITE,
    );
}

/// An armed audio input without a take running.
pub(super) fn audio_will_record(track: &Track, active_takes: &HashMap<u64, ActiveTake>) -> bool {
    track
        .audio_input
        .as_ref()
        .is_some_and(|b| b.arm != ArmState::Off)
        && !active_takes.contains_key(&track.id)
}

impl RowCtx<'_> {
    /// Whether this track will record but has no take yet: the one
    /// predicate the armed pulse reads, for both media.
    pub fn will_record(&self, track: &Track) -> bool {
        audio_will_record(track, self.active_takes) || self.will_record_midi.contains(&track.id)
    }
}

/// The shadow of a clip about to land at `start`, `len` beats long.
/// The Groovebox's temporary MIDI on its lane: an outline in the track's colour over a
/// faint fill, so it reads as not a clip.
fn draw_groovebox_ghost(
    ui: &egui::Ui,
    view: TimelineView,
    lane_rect: egui::Rect,
    start: f32,
    len: f32,
    color: egui::Color32,
) {
    let rect = egui::Rect::from_min_max(
        egui::pos2(view.beat_to_x(lane_rect, start), lane_rect.top() + 2.0),
        egui::pos2(
            view.beat_to_x(lane_rect, start + len),
            lane_rect.bottom() - 1.0,
        ),
    );
    let painter = ui.painter().with_clip_rect(lane_rect);
    painter.rect_filled(rect, 2.0, color.gamma_multiply(0.15));
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, color.gamma_multiply(0.8)),
    );
}

fn draw_landing_preview(
    ui: &egui::Ui,
    view: TimelineView,
    lane_rect: egui::Rect,
    start: f32,
    len: f32,
) {
    let x0 = view.beat_to_x(lane_rect, start);
    let x1 = view.beat_to_x(lane_rect, start + len);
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

/// Every drop onto one track row, resolved through [`tracks_drop_zone`]
/// and [`row_drop_target`]. A track reorder is resolved over all rows
/// at once (`draw_track_drop_indicator`).
pub(super) fn draw_row_drop_targets(
    ui: &mut egui::Ui,
    i: usize,
    track_kind: crate::TrackKind,
    track_id: u64,
    row_rect: egui::Rect,
    lane_rect: egui::Rect,
    row: &mut RowCtx<'_>,
) {
    let Some(pos) = row.pointer_pos else {
        return;
    };
    let zone = tracks_drop_zone(
        pos,
        TracksRow::Track(i),
        row_rect,
        row.header_split_x,
        row.view,
        lane_rect,
    );
    let Some(zone) = zone else {
        return;
    };

    // One rule for both sides (`row_drop_target`): a clip or sample
    // lights the lane and lands at the pointer's beat; an effect or
    // instrument lights the whole row; an Automation track takes neither.
    let (on_lane, lane_beat) = match zone {
        TracksDropZone::Lane { beat, .. } => (true, beat),
        _ => (false, 0.0),
    };
    // A carried effect: its own chain's row is not a target (the reorder in
    // the pane is that), an Automation row refuses it.
    let carried_effect = match row.dragging.as_ref() {
        Some(DragPayload::EffectSlot { from, .. }) => {
            Some(*from == crate::EffectChainId::Track(track_id))
        }
        _ => None,
    };
    let target = row.dragging.as_ref().and_then(|payload| {
        if carried_effect == Some(true) {
            return None;
        }
        // A set moves in time only, so any lane takes it.
        if row.set_drag.is_some() && on_lane {
            return Some(RowDropTarget::Lane);
        }
        row_drop_target(
            track_kind,
            row.midi_lanes.contains(&track_id),
            payload,
            on_lane,
        )
    });
    match target {
        Some(RowDropTarget::Lane) => {
            ui.painter().rect_stroke(
                lane_rect,
                2.0,
                egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight),
            );
            // The dragged clip's exact landing spot, computed
            // as `app_clips::move_placed_clip` will on release.
            if let Some(len) = row.dragging_clip_len {
                // Keep the grab point under the cursor.
                let raw_beat = lane_beat - row.dragging_grab_offset_beats;
                let snapped = if row.dragging_is_move {
                    crate::clip_placement::snapped_move(
                        raw_beat,
                        len,
                        row.snap_grid(),
                        row.effective_snap,
                    )
                } else {
                    crate::clip_placement::snapped_place(
                        raw_beat,
                        row.snap_grid(),
                        row.effective_snap,
                    )
                };
                draw_landing_preview(ui, row.view, lane_rect, snapped, len);
            }
        }
        Some(RowDropTarget::WholeRow) => {
            ui.painter().rect_stroke(
                row_rect,
                2.0,
                egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight),
            );
        }
        None => {}
    }
    let refused_effect = carried_effect == Some(false) && target.is_none();
    if refused_effect {
        ui.ctx().set_cursor_icon(egui::CursorIcon::NoDrop);
    }
    // The refused drop still goes through, for the status line that says why.
    if (target.is_some() || refused_effect) && row.pointer_released {
        row.actions.drop_target = Some((i, lane_rect));
    }
    // A MIDI file let go over a row that takes no MIDI clips says why
    // (other refused clips just don't land).
    if target.is_none()
        && row.pointer_released
        && matches!(row.dragging, Some(DragPayload::MidiFile(_)))
    {
        row.actions.refused_midi_file_drop = Some(i);
    }
}
