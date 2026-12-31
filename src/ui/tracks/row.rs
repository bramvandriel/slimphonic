//! One Tracks-pane row: its background, its header (indentation gutter,
//! input knob, name button, mute/solo) and its lane, plus the whole-row
//! drop and reorder checks. Plain functions over a `RowCtx`, not
//! `SlimphonicApp` methods: the row loop holds `self.tracks.iter_mut()`,
//! so a row only gets the specific app fields it needs, borrowed
//! disjointly (`StyleGuideAndTips.md` section 16). Anything needing the
//! whole app goes through `row.actions`, applied after the loop.

use super::fade_handles::FadeHandles;
use super::header::RowId;
use super::*;
use crate::app_inputs::ActiveTake;
use crate::audio_input::{InputChannels, InputSource};
use crate::lane_owner::LaneOwner;
use crate::track_selection::{ClickMods, RowVisual};
use crate::ui::icons;
use std::collections::HashMap;

/// A selecting click on row `i`, classified by the control scheme (the
/// selection modifier toggles, Shift adds the range).
pub(super) fn selection_click(ui: &egui::Ui, i: usize, row: &mut RowCtx<'_>) {
    let mods = ui.input(|inp| crate::controls::current().click_mods(&inp.modifiers));
    row.actions.click_track_idx = Some((i, mods));
}

/// Starts the track reorder drag from row `i`, pressed on its background,
/// its name or a Bus's placeholder lane: a selected track carries the
/// whole selection, an unselected one becomes the selection and moves
/// alone. While dragging, an insertion line (or a Group header's
/// highlight) shows where the tracks would land; they move on release
/// (`SlimphonicApp::drop_tracks`), one undo step.
pub(super) fn start_track_drag(
    i: usize,
    track_id: u64,
    kind: crate::TrackKind,
    row: &mut RowCtx<'_>,
) {
    // A reference sits in its own strip and is never reordered: the press only selects it.
    if kind.is_outside_mix() {
        if !row.selection.contains(track_id) {
            row.actions.click_track_idx = Some((i, ClickMods::Plain));
        }
        return;
    }
    *row.dragging = Some(DragPayload::TrackReorder { track_id });
    if !row.selection.contains(track_id) {
        row.actions.click_track_idx = Some((i, ClickMods::Plain));
    }
}

impl RowCtx<'_> {
    pub(super) fn visual(&self, id: u64) -> RowVisual {
        self.row_visuals.get(&id).copied().unwrap_or_default()
    }

    /// Where a press is the lane's: its clip area `lane_rect` and the note strip under it.
    pub(super) fn press_area(&self, lane_rect: egui::Rect) -> egui::Rect {
        lane_rect.with_max_y(lane_rect.bottom() + self.strip_height)
    }

    /// Whether another installation holds this track's Lane.
    pub(super) fn lane_held(&self, track_id: u64) -> bool {
        self.save
            .locks
            .refuses(crate::project::pieces::PieceName::Lane(track_id))
    }

    /// Why this track's Sound cannot be edited here: the holder's text.
    pub(super) fn sound_held(&self, track_id: u64) -> Option<String> {
        self.save
            .locks
            .edit_refusal(crate::project::pieces::PieceName::Sound(track_id))
    }

    /// The selected placements on this track, of every kind.
    pub(super) fn selected_on(&self, track_id: u64) -> Vec<(ClipKind, u64)> {
        self.selected_instance
            .iter()
            .filter(|sel| sel.track_id() == Some(track_id))
            .map(|sel| (sel.kind, sel.instance_id))
            .collect()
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
    pub note_names: super::note_strips::NoteNames<'a>,
    pub selection: &'a crate::Selection,
    /// The Reference heard instead of the song, whose A/B button is lit.
    pub ab_listened: Option<u64>,
    /// How each row is drawn (`track_selection::row_visuals`); read this
    /// for looks, `selection` for behaviour.
    pub row_visuals: &'a std::collections::HashMap<u64, RowVisual>,
    pub effective_snap: bool,
    /// The loop range and the sections, tinted across the lane.
    pub overlays: Overlays<'a>,
    /// A running Groovebox Play: its track and the song beat of its step 1.
    pub groovebox_play: Option<(u64, f32)>,
    /// The tracks whose lanes' placed MIDI clips the running pattern silences.
    pub pattern_silenced: &'a [u64],
    /// What another installation holds (`save.locks`): a held Lane is gated as a frozen one is,
    /// and still plays; a held Sound greys the header's knobs and Mute. Its holders' name tags
    /// are `save.holder_tag`.
    pub save: &'a crate::app_state::SaveState,
    /// The Groovebox tracks that play their pattern through the song (`app_groovebox_song`).
    pub song_patterns: &'a [(u64, crate::app_groovebox_song::SongPattern)],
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
    /// What the sample clips play (`SampleClips::audio`).
    pub clip_audio: &'a crate::app_clip_audio::ClipAudio,
    pub pointer_pos: Option<egui::Pos2>,
    pub pointer_released: bool,
    /// The x of the header/lane separator (every lane's left edge), for
    /// [`tracks_drop_zone`].
    pub header_split_x: f32,
    /// The dragged clip's length and grab offset, for the landing preview.
    pub dragging_clip_len: Option<f32>,
    /// The dragged placement itself, drawn where it will land.
    pub dragging_copy: Option<&'a crate::app_clips::ClipInstanceCopy>,
    pub dragging_grab_offset_beats: f32,
    /// Whether the drag moves an existing placement (nearest-line snap)
    /// rather than placing a new one (left-biased).
    pub dragging_is_move: bool,
    /// A drag of one placement of a selected set: the set, and the beats
    /// the pane worked out this frame that every member moves by.
    pub set_drag: Option<(&'a crate::app_clips::SetDragPlan, f32)>,
    pub automation_target_params: &'a [parameters::Parameter],
    /// Why each automation target not in effect is not (lane track, place in the lane, reason).
    pub target_whys: &'a [(u64, usize, String)],
    /// The SoundFonts a save copies whatever their size; `None` while the song keeps
    /// references.
    pub collect_anyway: Option<&'a std::collections::BTreeSet<String>>,
    pub last_touched_target: Option<&'a (parameters::ParameterId, String)>,
    /// Recent touches, newest first, unfiltered (the picker narrows them).
    pub recent_touch_targets: &'a [(parameters::ParameterId, String)],
    pub input_sources: &'a [InputSource],
    /// The system input gain last read per source id (`app_inputs`).
    pub input_gains: &'a HashMap<String, Result<crate::audio_input::SourceGain, String>>,
    /// The Recording dialog's Level row.
    pub input_level: &'a mut crate::app_state::LevelRow,
    pub bound_input_picks: &'a HashMap<(String, InputChannels), (u64, String)>,
    /// The input dialog's track offers, for the Recording tracks whose dialog is open.
    pub input_offers: &'a HashMap<u64, crate::app_inputs::TrackInputOffers>,
    /// The visible plugins whose kind is Instrument, for the instrument picker.
    pub instrument_plugins: &'a [AnyPluginInfo],
    /// The dragged plugin's kind as the user sees it (`drop_zones::dragged_plugin_kind`).
    pub dragged_plugin_kind: Option<crate::HostedKind>,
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
    /// Each Group's or linking track's count of tracks its fold hides away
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
    /// The bottom part of `row_height` that is the note strip (`RowLayout::strip_height`).
    pub strip_height: f32,
    /// Which of the track's sample clips the lane part being drawn and handled shows and finds.
    pub lane_clips: super::lane_gestures::LaneClips,
    /// Dropped clips on their way to a layer row: not found there, drawn once on their way.
    pub in_flight: Option<&'a crate::app_state::ClipsInFlight>,
    pub layout_config: crate::settings::TrackLayoutConfig,
    /// The pane's one rubber-band box, armed by a drag from empty lane.
    pub select_box: crate::ui::SelectBox,
    /// The Tracks view's tool: what a press on empty lane space does.
    pub tool: crate::ui::widgets::EditTool,
    pub actions: &'a mut TracksPaneActions,
}

/// A double-click on a Group's or Bus's row (its name, header or placeholder lane) does what
/// its fold triangle does; a row without one, and the Cut and Listen tools: nothing. `click`
/// is counted per row (`list_click`).
pub(super) fn fold_on_double_click(click: ListClick, track: &Track, row: &mut RowCtx<'_>) {
    use crate::ui::widgets::EditTool;
    let members = row.fold_members.get(&track.id).copied().unwrap_or(0);
    if click.is_double()
        && track.kind.is_bus_like()
        && matches!(row.tool, EditTool::Edit | EditTool::Paint)
        && super::header::fold_control_shown(members)
    {
        row.actions.toggle_fold = Some(track.id);
    }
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
    let click = list_click(ui, egui::Id::new(("track_name", track.id)), &bg_response);
    fold_on_double_click(click, track, row);
    // Dragging the background moves the track (there is no handle). It
    // also catches a drag that starts on a click-only widget above it,
    // which egui hands to the drag-sensing widget below.
    if bg_response.drag_started_by(egui::PointerButton::Primary) {
        start_track_drag(i, track.id, track.kind, row);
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
        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Motion);
    } else if row.visual(track.id).tinted() {
        ui.painter().rect_filled(bg_rect, 0.0, regular_tint);
    }
}

/// A Standard or Expanded row's header and lane. The header keeps its
/// Standard place at the top of the row (plan 2.4/2.5: nothing in it
/// moves when the row expands); the lane spans the whole row but its note
/// strip, its clips scaled to it. Returns the lane's rect.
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
    ui.scope_builder(egui::UiBuilder::new().max_rect(band), |ui| {
        row_frame(ui, band.height(), |ui| {
            draw_row_header(ui, i, track, row);
        });
    });
    // Every lane starts at the ruler's left edge, never where this row's
    // header happened to end: at a fractional scale (1.5) the header's
    // widgets round to the pixel grid differently per kind, which put an
    // Instrument or Automation lane a pixel right of a Samples lane.
    let lane_area = egui::Rect::from_x_y_ranges(row.header_split_x..=rect.right(), rect.y_range());
    ui.scope_builder(egui::UiBuilder::new().max_rect(lane_area), |ui| {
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

/// Layer row `k` of a track under its lane part: `height` tall, the row spacing above each.
fn layer_row_rect(row: &RowCtx<'_>, lane_part: egui::Rect, k: usize, height: f32) -> egui::Rect {
    let spacing = row.layout_config.track_spacing;
    let top = lane_part.bottom() + spacing + k as f32 * (height + spacing);
    egui::Rect::from_x_y_ranges(row.header_split_x..=lane_part.right(), top..=top + height)
}

/// The unfolded layer rows of a track under its lane part: `(k, rect)`, none while folded.
pub(super) fn open_layer_rows(
    track: &Track,
    lane_part: egui::Rect,
    row: &RowCtx<'_>,
) -> Vec<(usize, egui::Rect)> {
    let rows = track.view.layer_rows.iter().map(|&(_, k)| k + 1).max();
    (0..rows.unwrap_or(0))
        .filter(|_| track.view.layers_open)
        .map(|k| {
            let height = row.layout_config.standard_height;
            (k, layer_row_rect(row, lane_part, k, height))
        })
        .collect()
}

/// The signal line of an unfolded track (rule 10): one thin line through what is heard, along
/// the middle of each heard clip's row and across over a handover, and while the transport
/// plays a dot on it at the playhead. Painted over the rows, handles included (accepted).
fn draw_signal_line(ui: &egui::Ui, track: &Track, lane_part: egui::Rect, row: &RowCtx<'_>) {
    let rows = open_layer_rows(track, lane_part, row);
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return;
    };
    let area = first.1.union(last.1);
    if !ui.is_rect_visible(area) {
        return;
    }
    let resolved = resolved_clips(track, row);
    let row_mid = |id: u64| {
        let &(_, k) = track.view.layer_rows.iter().find(|&&(c, _)| c == id)?;
        rows.iter().find(|r| r.0 == k).map(|r| r.1.center().y)
    };
    let y_at = |beat: f32| clip_shape::signal_y(&resolved, row_mid, f64::from(beat));
    let colour = theme::palette().playhead;
    let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
    let mut runs: Vec<Vec<egui::Pos2>> = Vec::new();
    let mut joined = false;
    for column in 0..area.width().ceil() as usize {
        let x = area.left() + column as f32 + 0.5;
        let Some(y) = y_at(row.view.x_to_beat(area, x)) else {
            joined = false;
            continue;
        };
        match runs.last_mut().filter(|_| joined) {
            Some(run) => run.push(egui::pos2(x, y)),
            None => runs.push(vec![egui::pos2(x, y)]),
        }
        joined = true;
    }
    for run in runs.into_iter().filter(|run| run.len() >= 2) {
        // line, not a border: the signal line
        painter.add(egui::Shape::line(run, egui::Stroke::new(2.0_f32, colour)));
    }
    if let (true, Some(y)) = (row.playing, y_at(row.playhead_beats)) {
        let at = egui::pos2(row.view.beat_to_x(area, row.playhead_beats), y);
        painter.circle_filled(at, 7.0, colour.gamma_multiply(0.3));
        painter.circle_filled(at, 4.0, colour);
    }
}

/// Under a track's lane part, one row per layer. Unfolded, each is the lane's own drawing and
/// gestures over that row's clips (`LaneClips::Layer`), its own widget so a press there never
/// reaches the track row behind. Folded, a thin line, painter only: that row's clips as plain
/// boxes, dark, and lit where each is heard; a press there is the track row's (accepted).
pub(super) fn draw_layer_rows(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut Track,
    lane_part: egui::Rect,
    row: &mut RowCtx<'_>,
) {
    if track.view.layer_rows.is_empty() {
        return;
    }
    // The ui is clipped to the track's row (`draw_segment_rows`) while the height eases.
    // Folding with unfolded rows showing switches to the thin lines at once (accepted: the
    // area is mostly empty while the height eases down).
    if track.view.layers_open {
        let (mode, height) = (row.lane_clips, row.row_height);
        for (k, rect) in open_layer_rows(track, lane_part, row) {
            (row.lane_clips, row.row_height) = (LaneClips::Layer(k), rect.height());
            let builder = egui::UiBuilder::new()
                .id_salt(("layer_row", k))
                .max_rect(rect);
            ui.scope_builder(builder, |ui| draw_track_lane(ui, i, track, row));
        }
        // Still a row's mode: `resolved_clips` resolves the whole track only for a row.
        draw_signal_line(ui, track, lane_part, row);
        (row.lane_clips, row.row_height) = (mode, height);
        return;
    }
    if !track.view.layer_lines {
        return;
    }
    let resolved = crate::clip_mix::resolve_track(
        &track.sample_instances,
        row.libs.sample,
        &row.libs.map,
        row.mix_rate,
        row.declick_clip_edges,
    );
    let height = row.layout_config.collapsed_height;
    let selected = row.selected_on(track.id);
    // Right of the header, inside the track's row.
    let clip = ui.clip_rect().with_min_x(row.header_split_x);
    let painter = ui.painter().with_clip_rect(clip);
    for &(id, k) in &track.view.layer_rows {
        let line = layer_row_rect(row, lane_part, k, height);
        let Some(inst) = track.sample_instances.iter().find(|c| c.id == id) else {
            continue;
        };
        if !row.libs.sample.iter().any(|c| c.id == inst.sample_id) {
            continue;
        }
        let clip_rect =
            clip_shape::instance_box(inst, row.libs.sample, &row.libs.map, row.view, line);
        let fill = track_color(track);
        let draw = |rect: egui::Rect, fill: egui::Color32| {
            painter.rect_filled(rect, 2.0, fill);
        };
        draw(clip_rect, super::lane_draw::dark(fill));
        // A clip the resolver left out is silent: it stays dark.
        if resolved.iter().any(|r| r.id == id) {
            match clip_shape::region(&resolved, id, row.view, line, clip_rect) {
                None => draw(clip_rect, fill),
                Some(region) => {
                    for (x, run) in region.runs() {
                        let lit = egui::Rect::from_x_y_ranges(
                            x..=x + run.len() as f32,
                            clip_rect.y_range(),
                        );
                        draw(lit, fill);
                    }
                }
            }
        }
        // The selection of a clip the lane may not show (covered): on its strip, over the lit.
        if selected.contains(&(ClipKind::Sample, id)) {
            painter.rect_stroke(
                clip_rect,
                2.0,
                egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().selection_stroke),
                egui::StrokeKind::Inside,
            );
        }
    }
}

/// A Collapsed row's click band (plan 2.5), `click_rect`, taller than its
/// line and registered after every row so it wins over its neighbours'
/// edges: hovering names the track; a click selects it and nothing else
/// (no clip, no drag, no rename), and a plain click on it once selected,
/// which a double-click is too, sets it back to Standard.
pub(super) fn collapsed_row_clicks(
    ui: &mut egui::Ui,
    id: RowId,
    name: &str,
    click_rect: egui::Rect,
    selected: bool,
) -> Option<CollapsedClick> {
    // Drag-sensing too, and the drag ignored: otherwise a drag from the
    // band would go to a neighbour row's background under it.
    let response = ui
        .interact(
            click_rect,
            egui::Id::new(("collapsed_row", id)),
            egui::Sense::click_and_drag(),
        )
        .on_hover_text(name);
    if !response.clicked() {
        return None;
    }
    let mods = ui.input(|inp| crate::controls::current().click_mods(&inp.modifiers));
    Some(if mods == ClickMods::Plain && selected {
        CollapsedClick::Expand
    } else {
        CollapsedClick::Select(mods)
    })
}

/// What a click on a Collapsed row's band asks for; the caller applies it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CollapsedClick {
    /// A plain click on the selected row: back to Standard.
    Expand,
    Select(ClickMods),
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
        // Nothing but a held Sound's tag is painted: the row's own background shows across it.
        draw_lane_tags(
            &ui.painter().with_clip_rect(lane_rect),
            track.id,
            lane_rect,
            row,
        );
        if !row.tool.edits() {
            super::lane_gestures::lane_listen(ui, i, track, lane_rect, &lane_response, row);
            return lane_rect;
        }
        if lane_response.clicked() {
            selection_click(ui, i, row);
        }
        let click = list_click(ui, egui::Id::new(("track_name", track.id)), &lane_response);
        fold_on_double_click(click, track, row);
        // A Bus's placeholder lane is header-side: a drag moves the track.
        if lane_response.drag_started_by(egui::PointerButton::Primary) {
            start_track_drag(i, track.id, track.kind, row);
        }
        return lane_rect;
    }

    // The row's full height: a filled rectangle a few px
    // short leaves a visible seam between rows.
    let lane_size = egui::vec2(ui.available_width(), row.row_height);
    let (press_area, lane_response) =
        ui.allocate_exact_size(lane_size, egui::Sense::click_and_drag());
    // The clips keep above the note strip; a press in the strip is still the lane's, and finds
    // the clip above it as a press just below a clip's box does.
    let lane_rect = press_area.with_max_y(press_area.bottom() - row.strip_height);
    if track.is_frozen() || row.lane_held(track.id) {
        // The one gate for every gesture on a frozen or held lane: nothing is
        // grabbed, trimmed, erased or opened; the Status bar says why.
        let edits = row.tool.edits();
        if edits && lane_response.clicked() {
            selection_click(ui, i, row);
        }
        if (edits
            && (lane_response.clicked()
                || lane_response.double_clicked()
                || lane_response.drag_started_by(egui::PointerButton::Primary)))
            || lane_response.secondary_clicked()
        {
            row.actions.frozen_refused = Some(i);
        }
        draw_lane_contents(ui, i, track, lane_rect, None, row);
        super::lane_gestures::lane_listen(ui, i, track, lane_rect, &lane_response, row);
        return lane_rect;
    }
    let ids = LaneIds::new(&lane_response);
    // Under Listen only the secondary button acts: the primary gestures below are skipped, a
    // press is reported instead (`lane_listen`).
    let edits = row.tool.edits();
    let hovered_edge = edits
        .then(|| lane_hover_cursor(ui, track, lane_rect, &lane_response, &ids, row))
        .flatten();
    let automation_click = (track.lane_clip_kind() == ClipKind::Automation)
        .then(|| automation_lane(ui, i, track, lane_rect, &lane_response, row));
    lane_clicks(
        ui,
        i,
        track,
        lane_rect,
        &lane_response,
        automation_click,
        row,
    );
    lane_eraser(i, track, lane_rect, row);
    if edits {
        lane_drag_start(ui, i, track, lane_rect, &lane_response, &ids, row);
        lane_drag_continue(ui, i, track, lane_rect, &lane_response, &ids, row);
    }
    let active = super::lane_gestures::dragged_handle(ui, &ids, &lane_response);
    draw_lane_contents(ui, i, track, lane_rect, active, row);
    if edits {
        paint_lit_edge(ui, track, lane_rect, &lane_response, hovered_edge, row);
        super::lane_gestures::lane_add_button(ui, i, track, lane_rect, row);
    } else {
        super::lane_gestures::lane_listen(ui, i, track, lane_rect, &lane_response, row);
    }
    lane_rect
}

/// What a clip box needs to carry a name tag under its name line: height and width.
const CLIP_TAG_ROOM: egui::Vec2 = egui::vec2(60.0, 28.0);

const TAG_INSET: f32 = 2.0;

/// One placed clip for a name tag: its piece id, start beat and length, and for a sample clip
/// the placement itself, whose tag stays hidden while another clip covers its corner.
type TagClip<'a> = (u64, f32, f32, Option<&'a SampleClipInstance>);

/// The name tags of the clips on a lane: at the bottom right of the visible part of each clip
/// box that has room, the clip's holder; a clip on several lanes shows the tag on each. Painted
/// before `draw_lane_tags`, whose tag is the one that shows where they meet.
fn draw_clip_tags<'a>(
    painter: &egui::Painter,
    lane_rect: egui::Rect,
    clips: impl Iterator<Item = TagClip<'a>>,
    samples: &super::lane_draw::SampleClips,
    row: &RowCtx<'_>,
) {
    use crate::project::pieces::PieceName;
    for (id, start, len, sample) in clips {
        let x = |beat| row.view.beat_to_x(lane_rect, beat);
        let clip_rect = super::automation_lane::clip_box(lane_rect, x(start), x(start + len));
        let seen = clip_rect.intersect(lane_rect);
        if seen.width() < CLIP_TAG_ROOM.x || seen.height() < CLIP_TAG_ROOM.y {
            continue;
        }
        let Some(tag) = row.save.holder_tag(PieceName::Clip(id)) else {
            continue;
        };
        let mut corner = seen.right_bottom() - egui::vec2(TAG_INSET, TAG_INSET);
        // A partly covered sample clip: its tag ends the seen bottom edge, if one fits.
        let region = sample
            .filter(|_| !samples.on_row)
            .and_then(|inst| super::lane_draw::lane_region(samples, inst, row.view, lane_rect));
        if let Some(region) = region {
            match region.bottom_span() {
                Some((from, to)) if to - from >= CLIP_TAG_ROOM.x => {
                    corner.x = to.min(seen.right()) - TAG_INSET;
                }
                _ => continue,
            }
        }
        let align = egui::Align2::RIGHT_BOTTOM;
        crate::ui::widgets::paint_name_tag(painter, corner, align, &tag, "");
    }
}

/// The name tags of a track's Sound and Lane at the left edge of its lane (or of the empty
/// area a lane-less Bus has): one tag for one holder, " S" and " L" marked for two or for one
/// held; never on a Collapsed row or a layer row.
fn draw_lane_tags(painter: &egui::Painter, track_id: u64, lane_rect: egui::Rect, row: &RowCtx<'_>) {
    use crate::project::pieces::PieceName;
    use crate::ui::widgets;
    if lane_rect.height() < CLIP_TAG_ROOM.y || !matches!(row.lane_clips, LaneClips::Heard) {
        return;
    }
    let sound = row.save.holder_tag(PieceName::Sound(track_id));
    let lane = row.save.holder_tag(PieceName::Lane(track_id));
    let same = sound.is_some() && sound == lane;
    let marks = if same { ["", ""] } else { [" S", " L"] };
    let mut corner = lane_rect.left_bottom() + egui::vec2(TAG_INSET, -TAG_INSET);
    for (tag, mark) in [sound, lane.filter(|_| !same)].into_iter().zip(marks) {
        let Some(tag) = tag else { continue };
        let align = egui::Align2::LEFT_BOTTOM;
        corner.x = widgets::paint_name_tag(painter, corner, align, &tag, mark).right() + TAG_INSET;
    }
}

/// The lane's painted content: its clips (a dragged one hidden in its old
/// spot), a live take in progress, and the drop highlight/landing preview.
fn draw_lane_contents(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    active: Option<InstanceHit>,
    row: &mut RowCtx<'_>,
) {
    // Hide a dragged instance in its old spot; the landing
    // preview under the cursor is the one shadow.
    let dragging_this_instance = match row.dragging.as_ref() {
        Some(DragPayload::Instance {
            kind: ClipKind::Midi,
            source,
            instance_id,
            ..
        }) if *source == LaneOwner::Track(i) => Some(*instance_id),
        _ => None,
    };
    // A dragged set hides every member here; the shadows are drawn below.
    let set_members: Vec<(ClipKind, u64)> = match row.set_drag {
        Some((plan, _)) => plan
            .members
            .iter()
            .filter(|(_, sel, _)| sel.track_id() == Some(track.id))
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
            source,
            instance_id,
            ..
        }) if *source == LaneOwner::Track(i) => Some(*instance_id),
        _ => None,
    };
    // This lane part's own clips (a dragged one hidden in its old spot).
    let mut lane_sample_instances = lane_sample_clips(track, row);
    lane_sample_instances
        .retain(|inst| Some(inst.id) != dragging_this_sample && !hidden(ClipKind::Sample, inst.id));
    let on_row = row.lane_clips.on_row();
    let dragging_this_automation = match row.dragging.as_ref() {
        Some(DragPayload::Instance {
            kind: ClipKind::Automation,
            source,
            instance_id,
            ..
        }) if *source == LaneOwner::Track(i) => Some(*instance_id),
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
    let selected_here = row.selected_on(track.id);
    // A row resolves the whole track (a row's subset would lose the handover fades).
    let resolved_clips = if on_row {
        resolved_clips(track, row)
    } else {
        crate::clip_mix::resolve_track(
            &lane_sample_instances,
            row.libs.sample,
            &row.libs.map,
            row.mix_rate,
            row.declick_clip_edges,
        )
    };
    let handled = handled_clips(track, row, resolved_clips.clone());
    let silent: Vec<_> = (handled.iter())
        .filter(|h| !resolved_clips.iter().any(|r| r.id == h.id))
        .cloned()
        .collect();
    // A dragged gain or grip keeps its clip's handles, though the pointer left it.
    let dragged_clip = active.map(|h| h.id());
    let handle_clips: Vec<_> = (selected_here.iter().copied())
        .chain(dragged_clip.map(|id| (ClipKind::Sample, id)))
        .collect();
    let mut fade_handles = FadeHandles::build(
        row.view,
        lane_rect,
        &handled,
        &handle_clips,
        row.pointer_pos,
        crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config)
            && !track.is_frozen()
            && !row.lane_held(track.id),
        super::fade_handles::HandlePlace::Lane { borders: !on_row },
    );
    fade_handles.active = active;
    // A running Groovebox Play silences the placed clips of every lane whose whole MIDI
    // destination it has taken over (`pattern_silences_lane`).
    let pattern_wins = row.pattern_silenced.contains(&track.id);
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
                .on_hover_text(crate::texts::text("tracks.pattern_wins"));
        }
    }
    let sample_clips = super::lane_draw::SampleClips {
        instances: &lane_sample_instances,
        library: row.libs.sample,
        map: &row.libs.map,
        resolved: &resolved_clips,
        silent: &silent,
        fade_handles: &fade_handles,
        selected: &selected_here,
        track_bg_color: track_color(track),
        show_content: crate::track_layout::shows_clip_content(
            lane_rect.height(),
            &row.layout_config,
        ),
        audio: row.clip_audio,
        mix_rate: row.mix_rate,
        waiting: row.libs.waiting,
        pointer_pos: row.pointer_pos,
        on_row,
    };
    draw_lane(
        ui.painter(),
        lane_rect,
        row.press_area(lane_rect),
        row.note_names,
        row.meter,
        row.total_bars.ceil() as u32,
        row.grid_division,
        row.view,
        row.overlays,
        &lane_instances,
        row.libs.midi,
        &sample_clips,
        &lane_automation_instances,
        row.libs.automation,
        row.visual(track.id).tinted(),
        row.visuals,
        track.is_frozen() || pattern_wins,
    );
    if row.save.others_here() {
        let bar_beats = row.beats_per_bar;
        let spans = (lane_instances.iter())
            .map(|c| {
                let len = c.effective_length(row.libs.midi, bar_beats);
                (c.midi_id, c.start_beat, len, None)
            })
            .chain(lane_sample_instances.iter().map(|c| {
                let len = c.length_beats(row.libs.sample, &row.libs.map);
                (c.sample_id, c.start_beat, len, Some(c))
            }))
            .chain(lane_automation_instances.iter().map(|c| {
                let len = c.effective_length(row.libs.automation);
                (c.clip_id, c.start_beat, len, None)
            }));
        let painter = ui.painter().with_clip_rect(lane_rect);
        draw_clip_tags(&painter, lane_rect, spans, &sample_clips, row);
        draw_lane_tags(&painter, track.id, lane_rect, row);
    }
    // A dropped clip on its way to this row (rule 16): the row's own clip drawing, once, on a
    // rect lifted toward the lane.
    if let (LaneClips::Layer(k), Some(flight)) = (row.lane_clips, row.in_flight) {
        let flying: Vec<_> = (track.sample_instances.iter())
            .filter(|c| in_flight(track, row, c.id) && track.view.layer_rows.contains(&(c.id, k)))
            .cloned()
            .collect();
        let remaining = flight.remaining(track.view.layers_changed_at, row.ui_time);
        let lift = (flight.lane_y.min - lane_rect.top()) * remaining;
        let flying_clips = super::lane_draw::SampleClips {
            instances: &flying,
            fade_handles: &FadeHandles::default(),
            ..sample_clips
        };
        let moved = lane_rect.translate(egui::vec2(0.0, lift));
        // Never over the header: a lane's clips are clipped to the lane's width.
        let lanes = ui.clip_rect().with_min_x(lane_rect.left());
        let painter = ui.painter().with_clip_rect(lanes);
        super::lane_draw::draw_sample_clips(&painter, moved, row.view, &flying_clips);
    }
    // A Groovebox with no MIDI plays its pattern through the song: drawn as a faint clip,
    // loop points at each pass; not in the model, so nothing to click.
    if let Some((_, pattern)) = row.song_patterns.iter().find(|(id, _)| *id == track.id) {
        super::lane_draw::draw_midi_instance(
            &ui.painter().with_clip_rect(lane_rect),
            row.view,
            lane_rect,
            &pattern.instance,
            std::slice::from_ref(&pattern.clip),
            row.beats_per_bar,
            track_color(track).gamma_multiply(0.35),
            crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config),
        );
    }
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
    // The shadows and the take are the lane's, not a row's.
    if let Some((_, delta)) = row.set_drag.filter(|_| !on_row) {
        for (kind, id) in &set_members {
            if let Some(copy) = track.clip_instance_copy(*kind, *id) {
                draw_landed_copy(ui, row, track, lane_rect, &copy, copy.start_beat() + delta);
            }
        }
    }
    // Where F2 / Ctrl+R's clip rename popup goes for the selected
    // placement.
    // On an unfolded track that is the selected clip's row.
    if let Some(sel) = row.selected_instance.focus().filter(|sel| {
        sel.track_id() == Some(track.id) && row.lane_clips.holds(track, sel.instance_id)
    }) {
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
    if let Some(take) = row.active_takes.get(&track.id).filter(|_| !on_row) {
        // A looped take shows the pass being recorded; the waveform skips the passes before it.
        let (start_beat, pass_frame, frames) = take.box_span(take.writer.frames_written());
        let start = f64::from(start_beat);
        let local =
            take_writer::frames_to_local_beats(frames, take.sample_rate, start, &row.libs.map);
        let length_beats = (row.libs.map.drawn_len_beats(start, f64::from(local)) as f32).max(0.02);
        let rect = take_box_rect(row.view, lane_rect, start_beat, start_beat + length_beats);
        let secs_per_beat =
            crate::time::seconds_at_beat_f32(1.0, row.libs.map.bpm_at(start) as f32);
        let skipped_beats = pass_frame as f32 / take.sample_rate as f32 / secs_per_beat;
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
                            &row.libs.map,
                            lane_rect,
                            rect,
                            start_beat,
                            skipped_beats,
                            skipped_beats,
                            skipped_beats + local,
                            None,
                            false,
                            // Clip beats are beats at the tempo of the pass's start; the map bends them.
                            secs_per_beat,
                            buckets,
                            take.writer.buckets_per_second(),
                            channels,
                            egui::Color32::WHITE.gamma_multiply(0.8),
                            1.0,
                            1.0,
                            None,
                            None,
                        )
                    });
                }
            },
        );
        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Motion);
    }
    if let Some(take) = row.midi_takes.get(&track.id).filter(|_| !on_row) {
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
                bypass: false,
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
        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Motion);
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
        egui::StrokeKind::Inside,
    );
}

/// A dragged placement drawn as a placed clip, moved to `start`, in the colour and height rule
/// of the lane it lands on (the caches a placed clip draws from, nothing decoded here).
fn draw_landed_copy(
    ui: &egui::Ui,
    row: &RowCtx<'_>,
    track: &Track,
    lane_rect: egui::Rect,
    copy: &crate::app_clips::ClipInstanceCopy,
    start: f32,
) {
    use crate::app_clips::ClipInstanceCopy as C;
    let mut moved = copy.clone();
    moved.set_start(start, &row.libs.map);
    let painter = ui.painter().with_clip_rect(lane_rect);
    let color = track_color(track);
    let show_content =
        crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config);
    match &moved {
        C::Midi(inst) => super::lane_draw::draw_midi_instance(
            &painter,
            row.view,
            lane_rect,
            inst,
            row.libs.midi,
            row.beats_per_bar,
            color,
            show_content,
        ),
        C::Sample(inst) => {
            let one = std::slice::from_ref(inst);
            let resolved = crate::clip_mix::resolve_track(
                one,
                row.libs.sample,
                &row.libs.map,
                row.mix_rate,
                row.declick_clip_edges,
            );
            let clips = super::lane_draw::SampleClips {
                instances: one,
                library: row.libs.sample,
                map: &row.libs.map,
                resolved: &resolved,
                silent: &[],
                fade_handles: &FadeHandles::default(),
                selected: &[],
                track_bg_color: color,
                show_content,
                audio: row.clip_audio,
                mix_rate: row.mix_rate,
                waiting: &[],
                pointer_pos: None,
                // A silent clip is drawn dark, as on its layer row; a plain lane hides it.
                on_row: !inst.plays,
            };
            super::lane_draw::draw_sample_clips(&painter, lane_rect, row.view, &clips);
        }
        C::Automation(inst) => {
            // Its box alone: the lines that hold its value belong to the lane's placed clips.
            let shown = automation_instance_rect(row.view, lane_rect, inst, row.libs.automation);
            draw_automation_instances(
                &painter.with_clip_rect(shown.unwrap_or(egui::Rect::NOTHING)),
                row.view,
                lane_rect,
                std::slice::from_ref(inst),
                row.libs.automation,
                None,
                color,
                clip_content_color(),
                show_content,
                Some(&row.libs.map),
            )
        }
    }
}

/// The box of something not placed yet (a Browser clip, a new generator).
pub(super) fn draw_landing_preview(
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
        egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().midi_clip_fill),
        egui::StrokeKind::Inside,
    );
}

/// The line where a dragged SoundFont's new track comes: under `below` and, for a group, all
/// that is in it.
pub(super) fn draw_sound_font_gap(
    ui: &egui::Ui,
    tracks: &[Track],
    below: Option<u64>,
    rows: &[(u64, egui::Rect)],
) {
    let Some(block) = below.map(|id| crate::track_hierarchy::subtree(tracks, id)) else {
        return;
    };
    let rects = rows.iter().filter(|(id, _)| block.contains(id));
    let Some(rect) = rects.map(|(_, r)| *r).reduce(egui::Rect::union) else {
        return;
    };
    let stroke = egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().drag_drop_highlight);
    // line, not a border: where the new track comes
    ui.painter().hline(rect.x_range(), rect.bottom(), stroke);
}

/// Every drop onto one track row, resolved through [`tracks_drop_zone`]
/// and [`row_drop_target`]. A track reorder is resolved over all rows
/// at once (`draw_track_drop_indicator`).
pub(super) fn draw_row_drop_targets(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    row_rect: egui::Rect,
    lane_rect: egui::Rect,
    row: &mut RowCtx<'_>,
) {
    let (track_kind, track_id) = (track.kind, track.id);
    // A row is drawn past what its panel shows: one cut off by the list's floor reaches down
    // behind the pinned strip and would take its drops.
    let Some(pos) = row.pointer_pos.filter(|p| ui.clip_rect().contains(*p)) else {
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
    // A carried effect: its own track's row is not a target (the reorder in
    // the pane is that), an Automation row refuses it.
    let carried_effect = match row.dragging.as_ref() {
        Some(DragPayload::EffectSlot { from, .. }) => Some(from.track_id() == Some(track_id)),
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
            row.dragged_plugin_kind,
            on_lane,
        )
    });
    match target {
        Some(RowDropTarget::Lane) => {
            ui.painter().rect_stroke(
                lane_rect,
                2.0,
                egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().drag_drop_highlight),
                egui::StrokeKind::Inside,
            );
            // The dragged clip's exact landing spot, computed
            // as `app_clips::move_placed_clip` will on release.
            if let Some(len) = row.dragging_clip_len {
                // Keep the grab point under the cursor.
                let raw_beat = lane_beat - row.dragging_grab_offset_beats;
                let snapped = if row.dragging_is_move {
                    // As `move_placed_clip` snaps it (a sample clip's length changes with the
                    // tempo where it lands).
                    match row.dragging_copy {
                        Some(copy) => copy.snapped_move(
                            raw_beat,
                            row.snap_grid(),
                            row.effective_snap,
                            row.libs,
                        ),
                        None => crate::clip_placement::snapped_move(
                            raw_beat,
                            len,
                            row.snap_grid(),
                            row.effective_snap,
                        ),
                    }
                } else {
                    crate::clip_placement::snapped_place(
                        raw_beat,
                        row.snap_grid(),
                        row.effective_snap,
                    )
                };
                match row.dragging_copy {
                    Some(copy) => draw_landed_copy(ui, row, track, lane_rect, copy, snapped),
                    None => draw_landing_preview(ui, row.view, lane_rect, snapped, len),
                }
            }
        }
        Some(RowDropTarget::WholeRow) => {
            // A SoundFont the row does not load makes a track below it: the gap lights
            // (`draw_sound_font_gap`).
            if matches!(row.dragging, Some(DragPayload::SoundFont(path))
                if !crate::soundfont::lands_here(track, crate::ui::is_drum(path)))
            {
                row.actions.sound_gap = Some(track_id);
            } else {
                ui.painter().rect_stroke(
                    row_rect,
                    2.0,
                    egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().drag_drop_highlight),
                    egui::StrokeKind::Inside,
                );
            }
        }
        None => {}
    }
    let refused_effect = carried_effect == Some(false) && target.is_none();
    if refused_effect {
        ui.ctx().set_cursor_icon(egui::CursorIcon::NoDrop);
    }
    // The refused drop still goes through, for the status line that says why.
    if (target.is_some() || refused_effect) && row.pointer_released {
        // The whole row takes the drop; only a point on the lane or on a layer row is "onto a
        // clip", the one drawn on the row under the pointer.
        let own = (row.lane_clips, lane_rect);
        let (mode, part) = open_layer_rows(track, lane_rect, row)
            .into_iter()
            .find(|(_, rect)| rect.contains(pos))
            .map_or(own, |(k, rect)| (LaneClips::Layer(k), rect));
        row.lane_clips = mode;
        let over = (track.kind.supports_sample_clips() && row.press_area(part).contains(pos))
            .then(|| super::lane_gestures::lane_hit(track, row, part, pos))
            .flatten()
            .map(|(id, _)| id);
        row.lane_clips = own.0;
        row.actions.drop_target = Some((i, lane_rect, over));
    }
    // A file let go over a row that takes it nowhere is still a drop on that lane: landing it
    // says why it is refused (other refused clips just don't land).
    if target.is_none()
        && row.pointer_released
        && matches!(
            row.dragging,
            Some(DragPayload::Wav(_) | DragPayload::MidiFile(_))
        )
    {
        row.actions.drop_target = Some((i, lane_rect, None));
    }
}
