//! The central panel: the track list (knob/name/mute/lane rows) and its
//! ruler, the zoomable/scrollable timeline view those rows share with the
//! piano roll, drag/resize handling for placed MIDI instances, and the
//! piano-roll pop-out windows.

use eframe::egui;

mod actions;
pub(crate) mod fade_handles;
mod indent;
mod reorder;
mod row;
#[cfg(test)]
mod ruler_tests;
pub(crate) mod stretch_grips;

use super::audio_input_ui::{self, InputDialogAction};
use super::generator_ui;
use super::list_click::{list_click, rename_click, rename_shift_click, ListClick};
use super::timeline::{
    apply_timeline_pan, apply_timeline_zoom, draw_beat_grid, draw_horizontal_scrollbar,
    draw_playhead, draw_ruler, RulerCtx, TimelineView, OVERSCROLL_BARS,
};
use super::widgets::{daw_toggle_button, picker_popup, InlineRename, RenameEvent};
use super::window_placement::EditorWindow;
use crate::app_clips::{ClipColor, ClipLibraries};
use crate::app_freeze::FreezeAction;
use crate::app_midi::tracks_placing;
use crate::clip_placement::{apply_resize, InstanceDragKind, InstanceDragState, PlacedClip};
use crate::time_signature::TimeSignature;
use crate::track_layout::{HeightState, HeightStep};
use crate::{
    automation, blend_color, instance_notes, metering, name_color, parameters, piano_roll,
    piano_roll_viewport_id, row_frame, row_prefix_spacer, take_writer, theme, truncate_label,
    AnyPluginInfo, ArmState, AutomationClipInstance, ClipKind, ClipRef, DragPayload,
    InstrumentSlot, MidiClipInstance, SampleClipInstance, SampleLibraryClip, SlimphonicApp, Track,
    HEADER_GUTTER_WIDTH, INPUT_KNOB_COL_WIDTH, INPUT_KNOB_GAP, INPUT_KNOB_SIZE, KNOB_SIZE,
    MUTE_COL_WIDTH, NAME_COL_WIDTH, NAME_MAX_CHARS, RULER_HEIGHT,
};
pub(crate) use actions::{ClipMenu, LaneMenu};
use actions::{EraserHit, TracksPaneActions};
pub(crate) use fade_handles::{FadeEdit, GainEdit};
use row::RowCtx;

/// Which instance (if any) on this lane `beat` falls within, for any
/// placed-clip kind; `natural_length` is an instance's library clip's
/// own length (what an unpinned placement follows).
pub(crate) fn hit_test_body<T: PlacedClip>(
    instances: &[T],
    beat: f32,
    natural_length: impl Fn(&T) -> f32,
) -> Option<u64> {
    // Last match wins: instances are drawn in list order, so on an
    // overlap the one drawn on top is the one the pointer sees.
    instances
        .iter()
        .rev()
        .find(|c| c.placement().contains(beat, natural_length(c)))
        .map(|c| c.id())
}

/// What a lane click landed on, for `lane_click`'s same-target check.
#[derive(Hash)]
enum LaneClickTarget {
    /// A placed clip, by instance id.
    Clip(u64),
    /// Empty lane space, by grid cell.
    EmptyCell(i64),
}

/// Classifies `response`'s primary click on a clip lane. Like
/// [`list_click`], a double-click counts only when both clicks hit the
/// same target: the same placed clip (`hit` names the instance under a
/// beat), or the same grid cell of empty space. egui's own
/// `double_clicked` is pointer-global, so a click on one clip then a
/// quick click elsewhere opened an editor or created a clip there. `lane`
/// names the lane, unique across lanes.
pub(crate) fn lane_click(
    ui: &egui::Ui,
    lane: impl std::hash::Hash,
    response: &egui::Response,
    view: TimelineView,
    lane_rect: egui::Rect,
    grid_division: u32,
    hit: impl Fn(f32) -> Option<u64>,
) -> ListClick {
    let Some(pos) = response
        .interact_pointer_pos()
        .filter(|_| response.clicked())
    else {
        return ListClick::None;
    };
    let beat = view.x_to_beat(lane_rect, pos.x);
    let target = match hit(beat) {
        Some(instance_id) => LaneClickTarget::Clip(instance_id),
        None => LaneClickTarget::EmptyCell((beat * grid_division.max(1) as f32).floor() as i64),
    };
    list_click(ui, egui::Id::new((lane, target)), response)
}

#[cfg(test)]
pub(crate) fn track_accepts_clip_for_test(
    track_kind: crate::TrackKind,
    accepts_midi: bool,
    payload: &DragPayload,
) -> Option<bool> {
    track_accepts_clip(track_kind, accepts_midi, payload)
}

/// Whether a track of `track_kind` accepts a lane-drop of clip `payload`:
/// Sample clips on Sample or Recording tracks, MIDI clips where
/// `accepts_midi` (`track_hierarchy::accepts_midi_clips`), Automation clips
/// on Automation tracks. `None` for a payload that isn't a clip.
fn track_accepts_clip(
    track_kind: crate::TrackKind,
    accepts_midi: bool,
    payload: &DragPayload,
) -> Option<bool> {
    Some(match payload {
        DragPayload::Instance {
            kind: ClipKind::Midi,
            ..
        }
        | DragPayload::MidiFromLibrary(_)
        | DragPayload::MidiFile(_)
        | DragPayload::NewGenerator(_) => accepts_midi,
        DragPayload::Instance {
            kind: ClipKind::Sample,
            ..
        } => track_kind.supports_sample_clips(),
        DragPayload::Instance {
            kind: ClipKind::Automation,
            ..
        }
        | DragPayload::AutomationFromLibrary(_)
        | DragPayload::NewLfoMacher => track_kind == crate::TrackKind::Automation,
        _ => return None,
    })
}

/// Whether a track of `track_kind` can hold a placement of `kind`: the
/// drop rule, reused by the clip paste.
pub(crate) fn track_holds_clip_kind(
    track_kind: crate::TrackKind,
    accepts_midi: bool,
    kind: ClipKind,
) -> bool {
    let payload = DragPayload::Instance {
        kind,
        source_track_idx: 0,
        instance_id: 0,
        grab_offset_beats: 0.0,
    };
    track_accepts_clip(track_kind, accepts_midi, &payload).unwrap_or(false)
}

/// What a drag over one track row lights up, and where its drop lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowDropTarget {
    /// The lane alone: a clip (or sample) placed at the pointer's beat.
    Lane,
    /// The whole row: something that loads onto the track itself.
    WholeRow,
}

/// The one rule for dropping `payload` on a `track_kind` row, on its lane
/// side (`on_lane`) or its header side; `None` means the row neither lights
/// up nor accepts it. An Automation track takes only automation clips: it
/// has no instrument and no effect chain. Every other kind takes an effect
/// anywhere on the row, and every kind but a Bus an instrument plugin (a
/// Group gets a new Instrument track inside it for one,
/// `add_instrument_into_group`); a Bus has no lane, so a
/// sample never lands there, and a Group's lane takes MIDI clips only
/// while `accepts_midi`. A reorder or routing cable is handled elsewhere.
pub(crate) fn row_drop_target(
    track_kind: crate::TrackKind,
    accepts_midi: bool,
    payload: &DragPayload,
    on_lane: bool,
) -> Option<RowDropTarget> {
    let automation = track_kind == crate::TrackKind::Automation;
    if let Some(accepted) = track_accepts_clip(track_kind, accepts_midi, payload) {
        return (on_lane && accepted).then_some(RowDropTarget::Lane);
    }
    match payload {
        DragPayload::Plugin(plugin) => (!automation
            && !(plugin.is_instrument() && track_kind == crate::TrackKind::Bus))
            .then_some(RowDropTarget::WholeRow),
        DragPayload::EffectSlot { .. } => (!automation).then_some(RowDropTarget::WholeRow),
        // A Browser sample lands only on a Samples or Recording track's
        // lane (Bram 2026-10-10): never on an Instrument, Automation, Bus or
        // Group row, where it used to load into the track's Sampler.
        DragPayload::Wav(_) => {
            (on_lane && track_kind.supports_sample_clips()).then_some(RowDropTarget::Lane)
        }
        _ => None,
    }
}

/// Width of the dark line between the Tracks pane's headers and its
/// lanes. Drawn just left of the split, so it never covers beat 0 of a lane.
const TRACKS_SEPARATOR_WIDTH: f32 = 1.0;

/// The separator's rect: `width` px ending exactly at `split_x` (rounded
/// to a physical pixel so both edges are crisp), spanning `y`.
fn tracks_separator_rect(
    split_x: f32,
    y: egui::Rangef,
    width: f32,
    pixels_per_point: f32,
) -> egui::Rect {
    let right = (split_x * pixels_per_point).round() / pixels_per_point;
    egui::Rect::from_x_y_ranges(right - width..=right, y)
}

/// The +/- height buttons on a selected row: two small circles stacked at
/// the lane's right edge (plus above minus), centred on the row's Standard
/// band so they stay put when it expands.
const HEIGHT_BUTTON_DIAMETER: f32 = crate::ui::widgets::KnobSize::S.px();
/// Between the two circles, and from them to the lane's edge.
const HEIGHT_BUTTON_GAP: f32 = 2.0;
const HEIGHT_BUTTON_MARGIN: f32 = 4.0;

/// The rect of `step`'s button for a row whose lane ends at `right` and
/// whose Standard band is centred on `centre_y`. Each step has its own
/// slot, so minus stays put when plus is gone (Expanded).
fn height_button_rect(right: f32, centre_y: f32, step: HeightStep) -> egui::Rect {
    let d = HEIGHT_BUTTON_DIAMETER;
    let offset = (d + HEIGHT_BUTTON_GAP) / 2.0;
    let dy = match step {
        HeightStep::Larger => -offset,
        HeightStep::Smaller => offset,
    };
    egui::Rect::from_center_size(
        egui::pos2(right - HEIGHT_BUTTON_MARGIN - d / 2.0, centre_y + dy),
        egui::vec2(d, d),
    )
}

/// A height button's hover text.
fn height_button_tooltip(step: HeightStep, state: HeightState) -> &'static str {
    match (step, state) {
        (HeightStep::Larger, _) => "Expand",
        (HeightStep::Smaller, HeightState::Expanded) => "Back to standard",
        (HeightStep::Smaller, _) => "Collapse",
    }
}

/// A header's fold triangle (plan 2.1, default 7; a Group's, or a track's
/// with Linked Automation Tracks), in the free space left of its name (or
/// of its input knobs): its centre's offset from the row's left edge, and
/// half its size (it points right folded, down open).
const FOLD_TRIANGLE_X: f32 = 10.0;
const FOLD_TRIANGLE_HALF: f32 = 4.0;
/// The folded count's left edge, from the triangle's centre.
const FOLD_COUNT_GAP: f32 = 7.0;
const FOLD_GLYPH: egui::Color32 = egui::Color32::from_gray(165);
const FOLD_GLYPH_HOVER: egui::Color32 = egui::Color32::from_gray(225);

/// The fold triangle's points around `centre`: pointing right when
/// `folded`, down when open.
fn fold_triangle(centre: egui::Pos2, folded: bool) -> Vec<egui::Pos2> {
    let h = FOLD_TRIANGLE_HALF;
    if folded {
        vec![
            centre + egui::vec2(-h * 0.7, -h),
            centre + egui::vec2(h * 0.9, 0.0),
            centre + egui::vec2(-h * 0.7, h),
        ]
    } else {
        vec![
            centre + egui::vec2(-h, -h * 0.7),
            centre + egui::vec2(h, -h * 0.7),
            centre + egui::vec2(0.0, h * 0.9),
        ]
    }
}

/// Bars the Tracks pane always lets you scroll past the song's last
/// content, so there is room to place the next clip.
const SCROLL_PAST_SONG_BARS: f32 = 9.0;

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
    pub add_slot: egui::Rect,
    pub footer: egui::Rect,
}

#[cfg(test)]
impl Default for TracksLayoutProbe {
    fn default() -> Self {
        Self {
            split_x: 0.0,
            separator: egui::Rect::NOTHING,
            ruler: egui::Rect::NOTHING,
            rows: Vec::new(),
            add_slot: egui::Rect::NOTHING,
            footer: egui::Rect::NOTHING,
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

/// Which Tracks-pane row a `row_rect` given to [`tracks_drop_zone`] is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TracksRow {
    Track(usize),
    /// The "+ Add" row right after the last track. Both its sides
    /// reach on down to `lanes_bottom`, the top of the pane's footer, so
    /// the empty space below the tracks is one drop zone on each side.
    BelowTracks {
        lanes_bottom: f32,
    },
}

/// Where a drag over the Tracks pane would land: which row, and which
/// side of the dark separator (`header_split_x`, the lanes' left edge).
/// On a track row both sides take the same drops ([`row_drop_target`]);
/// below the tracks the two sides create different tracks
/// ([`below_tracks_drop`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TracksDropZone {
    /// Left of the separator: reorder handle, knob, name, mute/solo.
    Header { track_idx: usize },
    /// Right of it: the track's lane, at `beat` on the song timeline.
    Lane { track_idx: usize, beat: f32 },
    /// The empty headers below the last track: the "+ Add" row's
    /// header side and everything under it.
    EmptyHeaders,
    /// The empty lanes below the last track (the add row's lane side and
    /// everything under it), at `beat` on the song timeline.
    EmptyLanes { beat: f32 },
}

/// Classifies `pos` against one Tracks-pane row. `None` when `pos` is
/// outside `row_rect` (rects are inclusive on both ends, like
/// `Rect::contains`); the split itself counts as the lane side, as the
/// lane rect's own left edge does. `timeline` is any rect with the lanes'
/// x-range (a lane or the ruler), for the beat under the pointer. Below
/// the tracks, `row_rect` is the add row, whose sides are
/// [`below_tracks_headers_rect`] and [`below_tracks_lanes_rect`].
pub(crate) fn tracks_drop_zone(
    pos: egui::Pos2,
    row: TracksRow,
    row_rect: egui::Rect,
    header_split_x: f32,
    view: TimelineView,
    timeline: egui::Rect,
) -> Option<TracksDropZone> {
    let lane_side = pos.x >= header_split_x;
    let hit_rect = match row {
        TracksRow::Track(_) => row_rect,
        TracksRow::BelowTracks { lanes_bottom } if lane_side => {
            below_tracks_lanes_rect(row_rect, header_split_x, timeline.right(), lanes_bottom)
        }
        TracksRow::BelowTracks { lanes_bottom } => {
            below_tracks_headers_rect(row_rect, header_split_x, lanes_bottom)
        }
    };
    if !hit_rect.contains(pos) {
        return None;
    }
    let beat = || view.x_to_beat(timeline, pos.x);
    Some(match (row, lane_side) {
        (TracksRow::Track(track_idx), false) => TracksDropZone::Header { track_idx },
        (TracksRow::Track(track_idx), true) => TracksDropZone::Lane {
            track_idx,
            beat: beat(),
        },
        (TracksRow::BelowTracks { .. }, false) => TracksDropZone::EmptyHeaders,
        (TracksRow::BelowTracks { .. }, true) => TracksDropZone::EmptyLanes { beat: beat() },
    })
}

/// The empty-lanes drop zone: from the split to the lanes' right edge,
/// and from the add row's top down to `lanes_bottom` (never shorter than
/// the add row itself).
pub(crate) fn below_tracks_lanes_rect(
    add_row: egui::Rect,
    header_split_x: f32,
    lanes_right: f32,
    lanes_bottom: f32,
) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(header_split_x, add_row.top()),
        egui::pos2(lanes_right, lanes_bottom.max(add_row.bottom())),
    )
}

/// The empty-headers drop zone, the empty lanes' mirror image: from the
/// add row's left edge to the split, same vertical extent.
pub(crate) fn below_tracks_headers_rect(
    add_row: egui::Rect,
    header_split_x: f32,
    lanes_bottom: f32,
) -> egui::Rect {
    egui::Rect::from_min_max(
        add_row.left_top(),
        egui::pos2(header_split_x, lanes_bottom.max(add_row.bottom())),
    )
}

/// The track a drop below the last track creates (see
/// [`below_tracks_drop`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NewTrackDrop {
    /// An Instrument track with the dropped instrument plugin loaded.
    Instrument,
    /// An Instrument track whose Sampler plays the dropped sample.
    SamplerWithSample,
    /// A Samples track with the sample placed at the drop beat.
    SamplesTrackWithClip,
    /// An Instrument track with no instrument yet, the MIDI clip placed
    /// at the drop beat.
    EmptyInstrumentWithClip,
    /// An Automation track with no target yet, the clip placed at the
    /// drop beat.
    AutomationWithClip,
}

/// What dropping `payload` on one of the two zones below the last track
/// does; `None` means the zone neither lights up nor accepts it. The
/// empty headers take only what loads onto a new track (an instrument,
/// a sample for a Sampler); the empty lanes also take a library clip,
/// placed on a new track of its kind, and a clip already placed on a
/// track, moved (or, Ctrl-dragged, copied) onto one. An effect needs an
/// existing track's chain and a reorder only moves tracks around, so
/// neither creates a track.
pub(crate) fn below_tracks_drop(
    zone: TracksDropZone,
    payload: &DragPayload,
) -> Option<NewTrackDrop> {
    let lanes = match zone {
        TracksDropZone::EmptyHeaders => false,
        TracksDropZone::EmptyLanes { .. } => true,
        TracksDropZone::Header { .. } | TracksDropZone::Lane { .. } => return None,
    };
    match payload {
        DragPayload::Plugin(plugin) if plugin.is_instrument() => Some(NewTrackDrop::Instrument),
        DragPayload::Wav(_) if lanes => Some(NewTrackDrop::SamplesTrackWithClip),
        DragPayload::Wav(_) => Some(NewTrackDrop::SamplerWithSample),
        DragPayload::MidiFromLibrary(_) | DragPayload::NewGenerator(_) if lanes => {
            Some(NewTrackDrop::EmptyInstrumentWithClip)
        }
        DragPayload::AutomationFromLibrary(_) | DragPayload::NewLfoMacher if lanes => {
            Some(NewTrackDrop::AutomationWithClip)
        }
        DragPayload::Instance { kind, .. } if lanes => Some(match kind {
            ClipKind::Midi => NewTrackDrop::EmptyInstrumentWithClip,
            ClipKind::Sample => NewTrackDrop::SamplesTrackWithClip,
            ClipKind::Automation => NewTrackDrop::AutomationWithClip,
        }),
        _ => None,
    }
}

/// Where the two drop zones below the last track sit this frame.
#[derive(Clone, Copy)]
struct BelowTracksLayout {
    /// The "+ Add" row, in screen space (it may be scrolled out).
    add_row: egui::Rect,
    /// The scroll area's visible part down to the footer: nothing outside
    /// it is a drop zone.
    visible: egui::Rect,
    split_x: f32,
    /// For the beat under the pointer.
    ruler: egui::Rect,
    /// The pane's box, armed by a drag from these lanes.
    select_box: crate::ui::SelectBox,
}

/// The hint drawn in the empty lanes below the last track.
const EMPTY_LANES_HINT: &str = "Drop instruments, samples or clips here";
/// The label of the add-track pill under the last track.
const ADD_TRACK_LABEL: &str = "+ Add";

/// The hint drawn in the empty headers below the "+ Add" button
/// (see [`below_tracks_drop`] for why it lists less).
const EMPTY_HEADERS_HINT: &str = "Drop instruments or samples here";

/// Space kept around a drop hint inside its zone.
const DROP_HINT_MARGIN: f32 = 8.0;

/// A drop hint's rect, centred in `zone`, when it fits there with some
/// margin; `None` when there is no room for it.
fn drop_hint_rect(zone: egui::Rect, text_size: egui::Vec2) -> Option<egui::Rect> {
    let fits = zone.width() >= text_size.x + 2.0 * DROP_HINT_MARGIN
        && zone.height() >= text_size.y + DROP_HINT_MARGIN;
    fits.then(|| egui::Rect::from_center_size(zone.center(), text_size))
}

/// The empty headers' hint rect: centred in the part of `zone` below the
/// add row, so it never covers the "+ Add" button.
fn empty_headers_hint_rect(
    zone: egui::Rect,
    add_row: egui::Rect,
    text_size: egui::Vec2,
) -> Option<egui::Rect> {
    let below_button = egui::Rect::from_x_y_ranges(
        zone.x_range(),
        zone.top().max(add_row.bottom())..=zone.bottom(),
    );
    drop_hint_rect(below_button, text_size)
}

/// A drop hint's text: lines centred, wrapped at `wrap_width`.
fn drop_hint_job(
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    wrap_width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple(text.to_string(), font, color, wrap_width);
    job.halign = egui::Align::Center;
    job
}

/// Paints `text` as a dim drop hint, its lines centred and wrapped at
/// `wrap_width`, wherever `place` puts its rect.
fn draw_drop_hint(
    ui: &egui::Ui,
    wrap_width: f32,
    text: &str,
    place: impl FnOnce(egui::Vec2) -> Option<egui::Rect>,
) {
    let color = ui.visuals().weak_text_color();
    let job = drop_hint_job(
        text,
        egui::TextStyle::Body.resolve(ui.style()),
        color,
        wrap_width,
    );
    let galley = ui.painter().layout_job(job);
    if let Some(rect) = place(galley.size()) {
        // A centred galley's rect does not start at its origin.
        let origin = rect.min - galley.rect.min.to_vec2();
        ui.painter().galley(origin, galley, color);
    }
}

/// The empty headers and the empty lanes below the last track: each
/// side's hint text (always, when it fits), the highlight of whichever
/// zone a droppable payload hovers, and the drop itself.
fn draw_below_tracks_drop_zones(
    ui: &egui::Ui,
    dragging: Option<&DragPayload>,
    actions: &mut TracksPaneActions,
    layout: BelowTracksLayout,
    view: TimelineView,
    pointer_pos: Option<egui::Pos2>,
    pointer_released: bool,
) {
    let BelowTracksLayout {
        add_row,
        visible,
        split_x,
        ruler,
        select_box,
    } = layout;
    let lanes_bottom = visible.bottom();
    let lanes =
        below_tracks_lanes_rect(add_row, split_x, ruler.right(), lanes_bottom).intersect(visible);
    let header = below_tracks_headers_rect(add_row, split_x, lanes_bottom).intersect(visible);

    if lanes.is_positive() {
        // The lanes are wide: one line, or none.
        draw_drop_hint(ui, f32::INFINITY, EMPTY_LANES_HINT, |size| {
            drop_hint_rect(lanes, size)
        });
    }
    if header.is_positive() {
        // The header column is narrow: wrap to it, inside the margins.
        let wrap_width = (header.width() - 2.0 * DROP_HINT_MARGIN).max(0.0);
        draw_drop_hint(ui, wrap_width, EMPTY_HEADERS_HINT, |size| {
            empty_headers_hint_rect(header, add_row, size)
        });
    }

    // A drag from the empty lanes below the last track starts the pane's box.
    if lanes.is_positive() {
        let response = ui.interact(
            lanes,
            ui.id().with("below_tracks_lanes_drag"),
            egui::Sense::click_and_drag(),
        );
        if response.drag_started_by(egui::PointerButton::Primary) {
            if let Some(press) = ui
                .input(|i| i.pointer.press_origin())
                .or_else(|| response.interact_pointer_pos())
            {
                select_box.press(ui.ctx(), press);
            }
        }
    }

    // Below the add row only: its button keeps its own click.
    let bare_header = egui::Rect::from_min_max(
        egui::pos2(header.left(), header.top().max(add_row.bottom())),
        header.right_bottom(),
    );
    if bare_header.is_positive() {
        let click = ui.interact(
            bare_header,
            ui.id().with("below_tracks_headers_click"),
            egui::Sense::click(),
        );
        if click.clicked_by(egui::PointerButton::Primary) && ui.input(|i| i.modifiers.is_none()) {
            actions.browser_tab = Some(crate::ui::LeftTab::Instruments);
        }
    }

    let (Some(payload), Some(pos)) = (dragging, pointer_pos) else {
        return;
    };
    if !visible.contains(pos) {
        return;
    }
    let row = TracksRow::BelowTracks { lanes_bottom };
    let Some(zone) = tracks_drop_zone(pos, row, add_row, split_x, view, ruler) else {
        return;
    };
    let Some(drop) = below_tracks_drop(zone, payload) else {
        return;
    };
    let (highlight, beat) = match zone {
        TracksDropZone::EmptyLanes { beat } => (lanes, beat),
        _ => (header, 0.0),
    };
    ui.painter().rect_stroke(
        highlight.shrink(3.0),
        4.0,
        egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight),
    );
    if pointer_released {
        actions.drop_below_tracks = Some((drop, beat));
    }
}

/// Paints the pane's box while it is being dragged (clipped to the lanes)
/// and, on the primary release, queues the tracks and beats it spans. The
/// box never touches the track selection.
fn finish_box_select(
    ctx: &egui::Context,
    select_box: crate::ui::SelectBox,
    lanes_area: egui::Rect,
    rows: &[(u64, egui::Rect)],
    view: TimelineView,
    actions: &mut TracksPaneActions,
) {
    if select_box.anchor(ctx).is_none() {
        return;
    }
    let Some(cur) = ctx.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    if ctx.input(|i| i.pointer.primary_released()) {
        let adds = ctx.input(|i| crate::controls::current().box_adds(&i.modifiers));
        if let Some(rect) = select_box.release(ctx, cur) {
            let rect = rect.intersect(lanes_area);
            let lane_x = egui::Rect::from_x_y_ranges(lanes_area.x_range(), 0.0..=1.0);
            let ids = rows
                .iter()
                .filter(|(_, r)| r.top() < rect.bottom() && r.bottom() > rect.top())
                .map(|(id, _)| *id)
                .collect();
            actions.box_select = Some((
                ids,
                (
                    view.x_to_beat(lane_x, rect.left()),
                    view.x_to_beat(lane_x, rect.right()),
                ),
                adds,
            ));
        }
    } else if ctx.input(|i| !i.pointer.primary_down()) {
        select_box.cancel(ctx);
    } else if let Some(rect) = select_box.drag_rect(ctx, cur) {
        let painter = ctx
            .layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("tracks_select_box_layer"),
            ))
            .with_clip_rect(lanes_area);
        crate::ui::SelectBox::paint(&painter, rect);
    }
}

/// What part of an instance the pointer landed on — decides whether a
/// drag moves the whole instance or trims one of its edges.
#[derive(Debug)]
pub(crate) enum InstanceHit {
    Body(u64),
    LeftEdge(u64),
    RightEdge(u64),
    /// A sample clip's fade handles (`fade_handles::FadeHandles::hit`, tested before any
    /// of the above): the triangle in a top corner, the curve and its circle.
    FadeIn(u64),
    FadeOut(u64),
    FadeInTension(u64),
    FadeOutTension(u64),
    /// The gain semicircle on the clip's lower edge (also from `FadeHandles::hit`).
    Gain(u64),
    /// A sample clip's stretch grips in the lower corners (also from `FadeHandles::hit`).
    StretchLeft(u64),
    StretchRight(u64),
}

/// Which part of an item spanning `[left_x, right_x]` on screen a press
/// grabs. Shared by the Tracks lanes and the piano roll's notes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EdgeGrab {
    Left,
    Right,
    Body,
}

/// Widest an edge's grab zone inside an item gets, in pixels.
const EDGE_GRAB_MAX_PX: f32 = 4.0;
/// An edge zone's share of the item's width, so a short item stays
/// mostly body: moving is the common gesture, trimming the rare one.
const EDGE_GRAB_FRACTION: f32 = 0.2;
/// Below this width an item only has a right edge (the length handle),
/// so the few pixels it has are still mostly grabbable as a whole.
const EDGE_GRAB_NARROW_PX: f32 = 12.0;
/// How far outside an item its edge can still be grabbed; small, so it
/// never reaches far into a neighbour's body.
pub(crate) const EDGE_GRAB_OUTSIDE_PX: f32 = 2.0;

/// Classifies a press at `x` on an item spanning `[left_x, right_x]`:
/// `None` outside it, else its left or right edge zone (at most
/// `EDGE_GRAB_MAX_PX`, at most `EDGE_GRAB_FRACTION` of the width, no left
/// zone below `EDGE_GRAB_NARROW_PX`), else its body.
pub(crate) fn edge_grab_inside(left_x: f32, right_x: f32, x: f32) -> Option<EdgeGrab> {
    if x < left_x || x > right_x {
        return None;
    }
    let width = right_x - left_x;
    let zone = EDGE_GRAB_MAX_PX.min(width * EDGE_GRAB_FRACTION);
    if right_x - x <= zone {
        Some(EdgeGrab::Right)
    } else if width >= EDGE_GRAB_NARROW_PX && x - left_x <= zone {
        Some(EdgeGrab::Left)
    } else {
        Some(EdgeGrab::Body)
    }
}

/// An edge grabbed from just outside the item (within
/// `EDGE_GRAB_OUTSIDE_PX`), so a trim can start on a hairline-thin item
/// or right at the end of one. Left edges only from `EDGE_GRAB_NARROW_PX`
/// up, matching `edge_grab_inside`.
pub(crate) fn edge_grab_outside(left_x: f32, right_x: f32, x: f32) -> Option<EdgeGrab> {
    if x > right_x && x - right_x <= EDGE_GRAB_OUTSIDE_PX {
        Some(EdgeGrab::Right)
    } else if x < left_x
        && left_x - x <= EDGE_GRAB_OUTSIDE_PX
        && right_x - left_x >= EDGE_GRAB_NARROW_PX
    {
        Some(EdgeGrab::Left)
    } else {
        None
    }
}

/// Hit-tests `pos` against `instances` of any kind: the topmost instance
/// under the pointer decides (edge zone or body, `edge_grab_inside`);
/// off every instance, an edge just outside one (`edge_grab_outside`).
/// Generic over any placed span: the lanes' clips and the ruler's loop
/// range alike.
pub(crate) fn hit_test_edges<T: PlacedClip>(
    instances: &[T],
    natural_length: impl Fn(&T) -> f32,
    view: TimelineView,
    rect: egui::Rect,
    pos: egui::Pos2,
) -> Option<InstanceHit> {
    // Reversed for the same reason as `hit_test_body`: the instance drawn
    // on top (last in the list) wins an overlap.
    let items: Vec<(u64, f32, f32)> = instances
        .iter()
        .rev()
        .map(|inst| {
            let p = inst.placement();
            let start = p.start_beat;
            let end = start + p.effective_length(natural_length(inst));
            (
                inst.id(),
                view.beat_to_x(rect, start),
                view.beat_to_x(rect, end),
            )
        })
        .collect();
    let to_hit = |id: u64, grab: EdgeGrab| match grab {
        EdgeGrab::Left => InstanceHit::LeftEdge(id),
        EdgeGrab::Right => InstanceHit::RightEdge(id),
        EdgeGrab::Body => InstanceHit::Body(id),
    };
    items
        .iter()
        .find_map(|&(id, l, r)| edge_grab_inside(l, r, pos.x).map(|g| to_hit(id, g)))
        .or_else(|| {
            items
                .iter()
                .find_map(|&(id, l, r)| edge_grab_outside(l, r, pos.x).map(|g| to_hit(id, g)))
        })
}

/// What a press on a lane starts: a body drag (with where inside the
/// instance it was grabbed, so that point stays under the cursor) or an
/// edge resize captured as `InstanceDragState`. Shared by every kind.
#[derive(Debug)]
pub(crate) enum PressAction {
    Body { id: u64, grab_offset_beats: f32 },
    Resize(InstanceDragState),
}

pub(crate) fn classify_press<T: PlacedClip>(
    instances: &[T],
    natural_length: impl Fn(&T) -> f32,
    min_length: impl Fn(&T) -> Option<f32>,
    view: TimelineView,
    rect: egui::Rect,
    press_pos: Option<egui::Pos2>,
) -> Option<PressAction> {
    let pos = press_pos?;
    let hit = hit_test_edges(instances, &natural_length, view, rect, pos)?;
    let (id, kind) = match hit {
        InstanceHit::Body(id) => {
            let inst = instances.iter().find(|c| c.id() == id)?;
            let grab_offset_beats = view.x_to_beat(rect, pos.x) - inst.placement().start_beat;
            return Some(PressAction::Body {
                id,
                grab_offset_beats,
            });
        }
        InstanceHit::LeftEdge(id) => (id, InstanceDragKind::ResizeLeft),
        InstanceHit::RightEdge(id) => (id, InstanceDragKind::ResizeRight),
        // Never produced by `hit_test_edges`: the lane tests the handles first.
        InstanceHit::FadeIn(_)
        | InstanceHit::FadeOut(_)
        | InstanceHit::FadeInTension(_)
        | InstanceHit::FadeOutTension(_)
        | InstanceHit::Gain(_)
        | InstanceHit::StretchLeft(_)
        | InstanceHit::StretchRight(_) => return None,
    };
    let inst = instances.iter().find(|c| c.id() == id)?;
    Some(PressAction::Resize(InstanceDragState::begin(
        inst,
        kind,
        natural_length(inst),
        min_length(inst),
    )))
}

/// What `instrument_picker_ui` handed back.
enum PickedInstrument {
    Bus,
    /// An empty Group track (the usual way is grouping a selection).
    Group,
    Sample,
    Recording,
    Automation,
    /// A bare Instrument track named "(empty)"; the user picks a plugin
    /// from its name button afterwards.
    EmptyInstrument,
    /// A discovered instrument plugin.
    Plugin {
        source: crate::plugin_source::PluginSource,
        name: String,
    },
}

/// The one instrument-picker menu: every discovered instrument plugin in
/// the Insts tab's order (both read `available_plugins` directly).
/// Shared by a track's "Change Instrument" submenu and an empty
/// Instrument track's name button.
fn instrument_picker_ui(
    ui: &mut egui::Ui,
    available_plugins: &[AnyPluginInfo],
    mut on_pick: impl FnMut(PickedInstrument),
) {
    ui.set_min_width(160.0);
    for plugin in available_plugins.iter().filter(|p| p.is_instrument()) {
        // not a pill: menu entry
        if ui.button(plugin.name()).clicked() {
            on_pick(PickedInstrument::Plugin {
                source: plugin.source(),
                name: plugin.name().to_string(),
            });
            ui.close_menu();
        }
    }
}

/// The neutral track color for anything without an instrument to be
/// colored by (Bus, Sample, Automation, an empty Instrument track) and no
/// "Change color" pick; matches egui's dark-theme `widgets.inactive.bg_fill`.
const NEUTRAL_TRACK_COLOR: egui::Color32 = egui::Color32::from_gray(60);

/// The track's color as drawn: `Track::color`, else
/// `NEUTRAL_TRACK_COLOR`. Independent of which clips are placed on it.
/// A selected track's row tint, in the Tracks pane and the Mixer alike: a
/// muted, panel-mixed version of the track's own colour.
pub(crate) fn selected_row_tint(ui: &egui::Ui, track: &Track) -> egui::Color32 {
    selected_row_color(ui.visuals(), track)
}

fn selected_row_color(visuals: &egui::Visuals, track: &Track) -> egui::Color32 {
    blend_color(visuals.panel_fill, track_color(track), 0.15)
}

pub(crate) fn track_color(track: &Track) -> egui::Color32 {
    track.display_color().unwrap_or(NEUTRAL_TRACK_COLOR)
}

/// What a track's "Change color" entry shows. Every kind offers it; a
/// track without a pick keeps its usual colour (name-derived or neutral).
fn track_color_menu(track: &Track) -> ColorMenu {
    ColorMenu {
        current: track_color(track),
        overridden: track.color_override.is_some(),
        reset_label: if track.parent_id.is_some() || track.linked_to.is_some() {
            RESET_TO_PARENT_COLOR
        } else if track.has_own_color() {
            RESET_TO_NAME_COLOR
        } else {
            "Reset to default color"
        },
    }
}

/// An armed track's row pulse period, in beats -- three tiers, each
/// building on the last: once per bar while merely armed (the original
/// shape -- at any real tempo, a busier pulse reads as too flashy for
/// something meant to sit quietly in the background until it actually
/// matters); twice per bar once the DAW's own Record button is also on
/// (`daw_recording`, the top bar's toggle -- a track about to record
/// imminently deserves a more urgent pulse); and exactly once per beat,
/// perfectly aligned to the time signature, once the transport is
/// actually playing too (`playing`) -- at that point the track really is
/// recording (or about to, for an "Arm with DAW" track), so the pulse
/// becomes a literal beat indicator.
fn armed_pulse_period_beats(daw_recording: bool, playing: bool, beats_per_bar: f32) -> f32 {
    if daw_recording && playing {
        1.0
    } else if daw_recording {
        (beats_per_bar / 2.0).max(0.25)
    } else {
        beats_per_bar.max(0.25)
    }
}

/// An armed track's row pulse: `1.0` (full tint) at the start of the
/// current period, fading linearly to `0.0` by its end -- the playhead's
/// own beat while playing, UI time times tempo while stopped, so an
/// armed track visibly waits either way. `period_beats` is
/// `armed_pulse_period_beats`'s own result; the caller applies this
/// fraction to the tint's *transparency* (see the call site), not to a
/// color blend, so it fades into whatever's actually behind the row
/// rather than to black.
fn armed_pulse_fraction(
    playing: bool,
    playhead_beats: f32,
    ui_time: f64,
    tempo_bpm: f32,
    period_beats: f32,
) -> f32 {
    let beat_pos = if playing {
        playhead_beats as f64
    } else {
        ui_time * (tempo_bpm as f64 / 60.0)
    };
    let cycle_pos = beat_pos / period_beats.max(0.001) as f64;
    1.0 - cycle_pos.rem_euclid(1.0) as f32
}

/// Whether this kind's row draws Mute/Solo or reserves the width;
/// Automation makes no sound of its own.
fn track_shows_mute_solo(kind: crate::TrackKind) -> bool {
    kind != crate::TrackKind::Automation
}

/// The shared track-row name button every `TrackKind` renders through: a
/// `[NAME_COL_WIDTH, KNOB_SIZE]` pill in `PillStyle::TRACK` (bare while unselected, so the
/// row's tint shows; filled with `highlight` while `selected`). What a click does is the
/// caller's concern.
fn draw_track_name_button(
    ui: &mut egui::Ui,
    selected: bool,
    highlight: egui::Color32,
    label: &str,
    // The ❄'s hover text when the track is frozen (`Track::freeze_hover`),
    // and whether it is out of date (the ❄ then wears the warning colour).
    frozen: Option<(String, bool)>,
    // The reason the track's instrument is missing (the hover); the name then
    // wears a ⚠ in the warning colour.
    missing: Option<String>,
) -> egui::Response {
    use super::widgets::{pill_core, PillLit, PillStyle};
    let warn = ui.visuals().warn_fg_color;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let pad = ui.spacing().button_padding.x;
    // Leading glyphs, each with its own colour (`None`: the label's).
    let mut prefix: Vec<(&str, Option<egui::Color32>)> = Vec::new();
    if missing.is_some() {
        prefix.push((crate::ui::icons::WARNING, Some(warn)));
    }
    if let Some((_, stale)) = &frozen {
        prefix.push((crate::ui::icons::SNOWFLAKE, stale.then_some(warn)));
    }
    let lit = if selected {
        PillLit::Selected
    } else {
        PillLit::Off
    };
    let size = egui::vec2(NAME_COL_WIDTH, KNOB_SIZE);
    // Where the centred text starts, for the ❄'s hover zone.
    let text_left = std::cell::Cell::new(None);
    let response = pill_core(
        ui,
        size,
        PillStyle::TRACK,
        lit,
        highlight,
        true,
        |painter, rect, color| {
            let mut job = egui::text::LayoutJob::default();
            for (glyph, glyph_color) in &prefix {
                job.append(
                    &format!("{glyph} "),
                    0.0,
                    egui::TextFormat::simple(font.clone(), glyph_color.unwrap_or(color)),
                );
            }
            job.append(label, 0.0, egui::TextFormat::simple(font.clone(), color));
            job.wrap =
                egui::text::TextWrapping::truncate_at_width((rect.width() - 2.0 * pad).max(0.0));
            let galley = painter.layout_job(job);
            let at = egui::Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
            text_left.set(Some(at.min.x));
            painter.galley(at.min, galley, color);
        },
    );
    if let Some(reason) = missing {
        return response.on_hover_text(reason);
    }
    if let Some((hover, _)) = frozen {
        // Hover only, so the press still reaches the name button.
        let left = text_left.get().unwrap_or(response.rect.min.x);
        let glyph = egui::Rect::from_min_size(
            egui::pos2(left, response.rect.min.y),
            egui::vec2(KNOB_SIZE, KNOB_SIZE),
        );
        ui.interact(
            glyph,
            response.id.with("frozen_glyph"),
            egui::Sense::hover(),
        )
        .on_hover_text(hover);
    }
    response
}

/// The outcome of a "select, or select-then-open, or double-click-to-
/// open-directly" gesture: a click on an unselected object selects it;
/// a click on an already-selected object opens it; a double-click opens
/// it directly regardless of prior selection (a double-click on that
/// one object, per [`list_click`](super::list_click::list_click), so a
/// quick click on A then B never opens B). Shared by every track-
/// name button and an effect slot (`plans/done/20260923.
/// SelectThenOpenPattern.md`) -- previously four independent copies of
/// the same `if/else` across the four track kinds.
pub(crate) enum SelectOpen {
    None,
    Select,
    Open,
}

pub(crate) fn select_or_open(click: ListClick, already_selected: bool) -> SelectOpen {
    match click {
        ListClick::Double => SelectOpen::Open,
        ListClick::Single if already_selected => SelectOpen::Open,
        ListClick::Single => SelectOpen::Select,
        ListClick::None => SelectOpen::None,
    }
}

/// What the "Change color" swatch grid picked.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum ColorPick {
    Set(egui::Color32),
    /// Back to the colour derived from the name.
    Reset,
}

impl ColorPick {
    /// As stored: `None` means "from the name".
    pub(crate) fn as_override(self) -> Option<egui::Color32> {
        match self {
            ColorPick::Set(color) => Some(color),
            ColorPick::Reset => None,
        }
    }
}

/// Side of one swatch in the "Change color" grid, in points.
const SWATCH_SIZE: f32 = 18.0;

/// The reset entry's label where the colour otherwise comes from the name.
pub(crate) const RESET_TO_NAME_COLOR: &str = "Reset to name color";

/// The reset entry's label on a Group member or a linked automation track.
const RESET_TO_PARENT_COLOR: &str = "Reset to parent colour";

/// What the "Change color" entry shows for one item.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ColorMenu {
    /// Ringed in the grid.
    pub current: egui::Color32,
    /// Whether the user picked it (enables the reset entry).
    pub overridden: bool,
    /// The reset entry's label: where the colour goes back to.
    pub reset_label: &'static str,
}

/// The "Change color" context-menu entry every coloured item shares (a
/// track, a sample or automation clip in the Browser): a submenu holding
/// the `name_color::swatch_color` grid, the current colour ringed, and a
/// reset entry while overridden.
pub(crate) fn change_color_menu(ui: &mut egui::Ui, menu: ColorMenu) -> Option<ColorPick> {
    let mut pick = None;
    ui.menu_button("Change color", |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
        for row in 0..name_color::SWATCH_ROWS {
            ui.horizontal(|ui| {
                for column in 0..name_color::SWATCH_COLUMNS {
                    let color = name_color::swatch_color(row, column);
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(SWATCH_SIZE, SWATCH_SIZE),
                        egui::Sense::click(),
                    );
                    ui.painter().rect_filled(rect, 2.0, color);
                    if color == menu.current || response.hovered() {
                        ui.painter().rect_stroke(
                            rect.shrink(0.5),
                            2.0,
                            egui::Stroke::new(2.0_f32, theme::palette().clip_text),
                        );
                    }
                    if response.clicked() {
                        pick = Some(ColorPick::Set(color));
                        ui.close_menu();
                    }
                }
            });
        }
        ui.add_space(4.0);
        if ui
            // not a pill: menu entry
            .add_enabled(menu.overridden, egui::Button::new(menu.reset_label))
            .clicked()
        {
            pick = Some(ColorPick::Reset);
            ui.close_menu();
        }
    });
    pick
}

/// The polyphony line an Instrument track's name-button menu opens with,
/// `(label, tooltip)`, for a plugin's `clap.voice-info`. That extension reports the
/// patch's voice count (how many it can use; 1 = mono) and the allocated
/// capacity, never how many voices are sounding now, so the readout is a
/// static "voices N/M", or "N voices" when the two agree. A count outside
/// the spec's `1..=capacity` shows the capacity alone.
fn voice_info_readout(info: &clap_abi::ClapVoiceInfo) -> Option<(String, String)> {
    let (count, capacity) = (info.voice_count, info.voice_capacity);
    let plural = |n: u32| if n == 1 { "voice" } else { "voices" };
    let live_note = "Reported by the plugin (clap.voice-info); not a live count of sounding notes.";
    if (1..=capacity).contains(&count) {
        let label = if count == capacity {
            format!("{count} {}", plural(count))
        } else {
            format!("voices {count}/{capacity}")
        };
        let tooltip = format!(
            "Polyphony: the patch uses up to {count} of {capacity} allocated {}.\n{live_note}",
            plural(capacity)
        );
        Some((label, tooltip))
    } else if capacity > 0 {
        Some((
            format!("{capacity} {}", plural(capacity)),
            format!(
                "Polyphony: {capacity} allocated {}.\n{live_note}",
                plural(capacity)
            ),
        ))
    } else {
        None
    }
}

/// The voices line an Instrument track's name-button menu opens with:
/// its plugin's `clap.voice-info`, `None` for a plugin without it (or any
/// other kind of track). Asks the plugin's main-thread half, never the
/// audio lock.
fn track_voices_line(track: &Track) -> Option<(String, String)> {
    if track.kind != crate::TrackKind::Instrument {
        return None;
    }
    track
        .track
        .with_clap_main_thread(|main| main.voice_info())
        .flatten()
        .and_then(|info| voice_info_readout(&info))
}

/// The dimmed line a track menu opens with when it acts on several
/// tracks, `(label, tooltip)`.
fn selection_line(target_count: usize) -> Option<(String, String)> {
    (target_count > 1).then(|| {
        (
            format!("{target_count} tracks selected"),
            "Change color, Rename, Delete, Group and Ungroup act on every selected track."
                .to_string(),
        )
    })
}

/// The shared right-click menu on a track's name button: dimmed info lines
/// (`info_lines`, asked only while the menu is open: `selection_line`, a
/// voices line) and a separator, then "Change color", Rename and Delete,
/// plus whatever `extra` adds (drawing its own leading separator).
#[allow(clippy::too_many_arguments)]
fn draw_track_context_menu(
    response: &egui::Response,
    info_lines: impl FnOnce() -> Vec<(String, String)>,
    color: ColorMenu,
    on_color: impl FnOnce(ColorPick),
    on_rename: impl FnOnce(),
    on_remove: impl FnOnce(),
    grouping: crate::app_grouping::GroupMenu,
    on_group: impl FnOnce(crate::app_grouping::GroupAction),
    freeze: Option<FreezeMenu>,
    on_freeze: impl FnOnce(FreezeAction),
    extra: impl FnOnce(&mut egui::Ui),
) {
    response.context_menu(|ui| {
        let lines = info_lines();
        for (label, tooltip) in &lines {
            ui.add(egui::Label::new(egui::RichText::new(label).weak()).selectable(false))
                .on_hover_text(tooltip);
        }
        if !lines.is_empty() {
            ui.separator();
        }
        if let Some(pick) = change_color_menu(ui, color) {
            on_color(pick);
        }
        ui.separator();
        // not a pill: menu entry
        if ui.button("Rename").clicked() {
            on_rename();
            ui.close_menu();
        }
        // not a pill: menu entry
        if ui.button("Delete").clicked() {
            on_remove();
            ui.close_menu();
        }
        if let Some(action) = group_menu_entries(ui, grouping) {
            on_group(action);
            ui.close_menu();
        }
        if let Some(action) = freeze_menu_entries(ui, freeze) {
            on_freeze(action);
            ui.close_menu();
        }
        extra(ui);
    });
}

/// What a track's menu offers about freezing and baking; `None` where the
/// track cannot be frozen.
#[derive(Clone, Copy)]
struct FreezeMenu {
    frozen: bool,
    stale: bool,
    /// An Instrument track: its bake may keep the effects.
    instrument: bool,
}

fn freeze_menu_for(track: &crate::Track) -> Option<FreezeMenu> {
    crate::app_freeze::can_freeze(track.kind).then(|| FreezeMenu {
        frozen: track.is_frozen(),
        stale: track.is_frozen_stale(),
        instrument: track.kind == crate::TrackKind::Instrument,
    })
}

/// Freeze and Freeze with effects, or Unfreeze on a frozen track; then the
/// bake entries.
fn freeze_menu_entries(ui: &mut egui::Ui, menu: Option<FreezeMenu>) -> Option<FreezeAction> {
    let menu = menu?;
    ui.separator();
    let freeze = freeze_entries(ui, menu);
    let bake = bake_entries(ui, menu);
    freeze.or(bake)
}

fn freeze_entries(ui: &mut egui::Ui, menu: FreezeMenu) -> Option<FreezeAction> {
    if menu.frozen {
        if menu.stale
            && ui
                // not a pill: menu entry
                .button("Refreeze")
                .on_hover_text("Render again: a source changed since this track was frozen")
                .clicked()
        {
            return Some(FreezeAction::Refreeze);
        }
        return ui
            // not a pill: menu entry
            .button("Unfreeze")
            .on_hover_text("Play the track's plugins again")
            .clicked()
            .then_some(FreezeAction::Unfreeze);
    }
    if ui
        // not a pill: menu entry
        .button("Freeze")
        .on_hover_text("Renders the instrument to a file; its effects stay live.")
        .clicked()
    {
        return Some(FreezeAction::Freeze);
    }
    // not a pill: menu entry
    ui.button("Freeze with effects")
        .on_hover_text(
            "Renders the instrument and its effects; a sidechain or MIDI input into the effects is baked in.",
        )
        .clicked()
        .then_some(FreezeAction::FreezeWithEffects)
}

/// Bake audio (Instrument tracks only: the effects stay) and Bake audio +
/// effects (the chain is removed).
fn bake_entries(ui: &mut egui::Ui, menu: FreezeMenu) -> Option<FreezeAction> {
    ui.separator();
    if menu.instrument
        && ui
            // not a pill: menu entry
            .button("Bake audio")
            .on_hover_text(
                "Turns the instrument's sound into a sample clip for good; the track becomes a Sample track and its effects stay.",
            )
            .clicked()
    {
        return Some(FreezeAction::Bake);
    }
    // not a pill: menu entry
    ui.button("Bake audio + effects")
        .on_hover_text(
            "Turns the track's sound, effects included, into a sample clip for good; the effects are removed.",
        )
        .clicked()
        .then_some(FreezeAction::BakeWithEffects)
}

/// A track menu's Group / Ungroup entries (plan 1.6, 1.7): Group when
/// every target can be grouped; the two Ungroup choices on a grouped
/// track; Ungroup on a Group dissolves it. Returns the one clicked.
fn group_menu_entries(
    ui: &mut egui::Ui,
    menu: crate::app_grouping::GroupMenu,
) -> Option<crate::app_grouping::GroupAction> {
    use crate::app_grouping::GroupAction;
    if !(menu.can_group || menu.has_members || menu.has_groups) {
        return None;
    }
    let shortcut = |keys: &str| {
        if cfg!(target_os = "macos") {
            keys.replace("Ctrl", "Cmd")
        } else {
            keys.to_string()
        }
    };
    ui.separator();
    let mut picked = None;
    if menu.can_group
        && ui
            // not a pill: menu entry
            .add(egui::Button::new("Group").shortcut_text(shortcut("Ctrl+G")))
            .on_hover_text("Put the selected tracks in a new Group")
            .clicked()
    {
        picked = Some(GroupAction::Group);
    }
    if menu.has_members || menu.has_groups {
        let label = if menu.has_members {
            "Ungroup and reroute"
        } else {
            "Ungroup (dissolve group)"
        };
        if ui
            // not a pill: menu entry
            .add(egui::Button::new(label).shortcut_text(shortcut("Ctrl+Shift+G")))
            .on_hover_text(
                "Out of the group; what went to the group goes to the group's own output",
            )
            .clicked()
        {
            picked = Some(GroupAction::UngroupReroute);
        }
    }
    if menu.has_members
        && ui
            .button("Ungroup and break connections")
            .on_hover_text("Out of the group; its connection to the group is removed")
            .clicked()
    {
        picked = Some(GroupAction::UngroupBreak);
    }
    picked
}

/// How a placed automation clip's points snap, `None` while not snapping:
/// `grid` (the lane's own frame: song beats on the Tracks pane, clip
/// content beats in the piano roll) seen from where the clip's content
/// time 0 sits, so a point lands on the lane's grid and bars rather than
/// on lines counted from the clip's own start.
pub(crate) fn automation_point_snap(
    grid: crate::span_edit::SnapGrid,
    enabled: bool,
    inst: &crate::AutomationClipInstance,
) -> Option<crate::span_edit::SnapGrid> {
    enabled.then(|| grid.with_offset(inst.start_beat - inst.trim_start))
}

/// A placed automation instance's clip-local coordinate mapping: clip-
/// relative time from `trim_start` over the effective length across the
/// instance's own on-screen box, value 0..100 from the box's bottom to
/// top -- exactly what the lane's curve preview (`draw_lane`, below) has
/// always drawn with, now shared with hit-testing (`ui/automation_ui.rs`'s
/// `classify_automation_press`/`interior_point_near`/`curve_distance`/
/// `should_add_point_on_double_click`, all closure-mapped for this) so a
/// lane press lines up with exactly what's drawn (`plans/20260919.
/// WaveformLodAndInlineAutomation.md` Part B).
#[derive(Clone, Copy)]
/// Purely `egui::Rect`-driven -- every method reads only `clip_rect`
/// (plus `trim_start`/`window_length`), never a fixed row height, so
/// this maps just as correctly onto a tall rect (the
/// piano roll's own clip-bound automation lane, `piano_roll.rs`) as it
/// does onto a Tracks-pane row -- confirmed by `lane_map_scales_to_a_
/// much_taller_rect_than_a_tracks_pane_row` below rather than assumed.
pub(crate) struct AutomationLaneMap {
    clip_rect: egui::Rect,
    trim_start: f32,
    window_length: f32,
}

impl AutomationLaneMap {
    pub(crate) fn new(clip_rect: egui::Rect, trim_start: f32, window_length: f32) -> Self {
        Self {
            clip_rect,
            trim_start,
            window_length: window_length.max(0.0001),
        }
    }

    pub(crate) fn beat_to_x(&self, t: f32) -> f32 {
        self.clip_rect.left()
            + ((t - self.trim_start) / self.window_length) * self.clip_rect.width()
    }

    pub(crate) fn x_to_beat(&self, x: f32) -> f32 {
        self.trim_start
            + (x - self.clip_rect.left()) / self.clip_rect.width().max(1.0) * self.window_length
    }

    /// The vertical span the value axis (0..100 %) actually maps over,
    /// inset by the same 2px top/bottom margin `value_to_y`/`y_to_value`
    /// use -- shared so a segment-bend drag's sensitivity (`bend_segment`'s
    /// `height_px`) matches what the value axis itself visually spans,
    /// not the instance box's raw height.
    pub(crate) fn usable_height(&self) -> f32 {
        (self.clip_rect.height() - 4.0).max(1.0)
    }

    pub(crate) fn value_to_y(&self, v: f32) -> f32 {
        self.clip_rect.bottom() - 2.0 - (v / 100.0).clamp(0.0, 1.0) * self.usable_height()
    }

    pub(crate) fn y_to_value(&self, y: f32) -> f32 {
        ((self.clip_rect.bottom() - 2.0 - y) / self.usable_height() * 100.0).clamp(0.0, 100.0)
    }

    /// The placement's own clip-relative reach: a point outside it is
    /// unreachable from the lane by design (Part B's "Reach" review
    /// addition).
    pub(crate) fn window(&self) -> (f32, f32) {
        (self.trim_start, self.trim_start + self.window_length)
    }
}

/// A placed clip's box on a lane spanning `x0..x1`: inset from the lane's
/// top and bottom edges, except on a lane too short to spare them (a
/// Collapsed row, 3 px), where the box fills it.
pub(crate) fn clip_box(lane: egui::Rect, x0: f32, x1: f32) -> egui::Rect {
    let (top, bottom) = if lane.height() < CLIP_INSET_MIN_LANE_HEIGHT {
        (0.0, 0.0)
    } else {
        (2.0, 1.0)
    };
    egui::Rect::from_min_max(
        egui::pos2(x0, lane.top() + top),
        egui::pos2(x1, lane.bottom() - bottom),
    )
}

/// Below this lane height a clip box is not inset (see [`clip_box`]).
const CLIP_INSET_MIN_LANE_HEIGHT: f32 = 12.0;

/// A placed automation instance's on-screen box within `lane_rect`, or
/// `None` if it's scrolled entirely out of view -- shared by `draw_lane`'s
/// own drawing and every automation gesture below so all of them agree on
/// exactly the same rectangle a press/hover is tested against.
pub(crate) fn automation_instance_rect(
    view: TimelineView,
    lane_rect: egui::Rect,
    inst: &AutomationClipInstance,
    automation_library: &[automation::AutomationLibraryClip],
) -> Option<egui::Rect> {
    let x0 = view.beat_to_x(lane_rect, inst.start_beat);
    let x1 = view.beat_to_x(
        lane_rect,
        inst.start_beat + inst.effective_length(automation_library),
    );
    if x1 <= lane_rect.left() || x0 >= lane_rect.right() {
        return None;
    }
    Some(clip_box(lane_rect, x0, x1))
}

/// The topmost automation instance (last-drawn-wins, like every other
/// lane hit test here) whose own box contains `pos`, with its library
/// clip and clip-local mapping already resolved -- the one shared lookup
/// every automation-specific gesture below (hover cursor, double-click,
/// right-click, drag-start point check) goes through instead of each
/// re-deriving its own per-instance geometry.
pub(crate) fn automation_instance_at<'a>(
    view: TimelineView,
    lane_rect: egui::Rect,
    instances: &'a [AutomationClipInstance],
    automation_library: &'a [automation::AutomationLibraryClip],
    pos: egui::Pos2,
) -> Option<(
    &'a AutomationClipInstance,
    &'a automation::AutomationLibraryClip,
    AutomationLaneMap,
)> {
    instances.iter().rev().find_map(|inst| {
        let clip = automation_library.iter().find(|c| c.id == inst.clip_id)?;
        let clip_rect = automation_instance_rect(view, lane_rect, inst, automation_library)?;
        if !clip_rect.contains(pos) {
            return None;
        }
        let map = AutomationLaneMap::new(
            clip_rect,
            inst.trim_start,
            inst.effective_length(automation_library),
        );
        Some((inst, clip, map))
    })
}

/// What a lane double-click on a placed automation instance should do.
pub(crate) enum AutomationDoubleClickOutcome {
    AddPoint { time_beats: f32, value: f32 },
    OpenEditor,
}

/// Priority for a lane double-click: add a point on the curve if the
/// press is near it and off every point (snapped to the DAW's own grid,
/// like every other lane edit); otherwise the double-click keeps its
/// existing meaning, opening the full editor -- including a double-click
/// that lands directly on a point, the deliberate escape hatch Part B
/// decided on rather than making the lane's tight hit-zones themselves
/// more forgiving.
pub(crate) fn classify_automation_double_click(
    clip: &automation::AutomationLibraryClip,
    map: &AutomationLaneMap,
    pos: egui::Pos2,
    snap: Option<crate::span_edit::SnapGrid>,
) -> AutomationDoubleClickOutcome {
    let beat_to_x = |t: f32| map.beat_to_x(t);
    let value_to_y = |v: f32| map.value_to_y(v);
    if super::automation_ui::should_add_point_on_double_click(
        clip.editable_points(),
        &beat_to_x,
        &value_to_y,
        pos,
    ) {
        let time_beats = super::automation_ui::snap_time(map.x_to_beat(pos.x), snap);
        let value = super::automation_ui::snap_value(map.y_to_value(pos.y), snap.is_some());
        AutomationDoubleClickOutcome::AddPoint { time_beats, value }
    } else {
        AutomationDoubleClickOutcome::OpenEditor
    }
}

/// One in-place edit to an automation library clip's own point list,
/// collected during the row loop (which holds `&mut self.tracks`) and
/// applied after it through a thin `SlimphonicApp` method
/// (`app_automation.rs`) -- the same deferred-action shape every other
/// lane mutation in this file already uses (`StyleGuideAndTips.md`
/// section 16). `Move`'s `first_frame` marks a drag's first frame, the
/// only one that pushes undo/history (`lane_response.drag_started()`).
/// `pub(crate)`: `piano_roll.rs`'s clip-bound automation lane collects
/// the exact same variants and hands them back to `ui/tracks.rs`'s own
/// per-frame loop to apply, through the identical `SlimphonicApp`
/// methods -- a lane edit means the same thing regardless of whether
/// the lane belongs to a track or a MIDI clip, since every variant here
/// only ever names a library `clip_id`, never a track or placement.
pub(crate) enum AutomationPointEdit {
    Insert {
        clip_id: u64,
        time_beats: f32,
        value: f32,
    },
    Move {
        clip_id: u64,
        point_id: u64,
        time_beats: f32,
        value: f32,
        first_frame: bool,
    },
    /// The lane's grab on the clip's own first/last point: value only,
    /// never time -- `move_point`'s own last-point time-drag resizes the
    /// library clip's `length_beats`, a content-level change that would
    /// conflict with the lane's separate, placement-level edge-drag on
    /// the same pixels (`plans/20260919.WaveformLodAndInlineAutomation.md`
    /// Part C).
    MoveValueOnly {
        clip_id: u64,
        point_id: u64,
        value: f32,
        first_frame: bool,
    },
    Delete {
        clip_id: u64,
        point_id: u64,
    },
    /// A segment-bend drag on the curve itself, priority 3 of 4 (`plans/
    /// 20260919.WaveformLodAndInlineAutomation.md` Part C). `first_frame`
    /// is the same "push undo/history once" marker as `Move`'s.
    Bend {
        clip_id: u64,
        left_point_id: u64,
        delta_y_px: f32,
        height_px: f32,
        first_frame: bool,
    },
}

/// What a placed clip's content (a MIDI clip's notes, an automation
/// clip's curve) is drawn in on a Tracks-pane lane: near-white, so it reads
/// on any clip colour.
pub(crate) fn clip_content_color() -> egui::Color32 {
    egui::Color32::from_white_alpha(190)
}

/// Draws every placed automation instance in `automation_instances` into
/// `rect`: the dashed "held value" carry-over line between clips (see
/// `automation::evaluate_track`), then each instance's own dimmed,
/// name-colored box, precise curve (`automation_ui::segment_screen_
/// points`, not an approximation) and hover-only point dots. Shared
/// verbatim between a Tracks-pane row's own lane (`draw_lane`, below)
/// and the piano roll's clip-bound automation lane (`piano_roll.rs`'s
/// `draw_panel`) -- both call this with their own `rect`/`view`, which is
/// all the geometry this needs (`AutomationLaneMap`'s own doc comment
/// explains why that's enough to make it height-agnostic). `curve_color`
/// draws the curve and its dots: [`clip_content_color`] on a Tracks-pane
/// lane, the accent in the piano roll's own lane. Without `show_curves`
/// (a row too short for content, `track_layout::shows_clip_content`) each
/// clip is its box alone.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_automation_instances(
    painter: &egui::Painter,
    view: TimelineView,
    rect: egui::Rect,
    automation_instances: &[AutomationClipInstance],
    automation_library: &[automation::AutomationLibraryClip],
    pointer_pos: Option<egui::Pos2>,
    curve_color: egui::Color32,
    show_curves: bool,
) {
    // Between clips, and after the last one, an Automation track holds
    // the value the preceding clip ended on (see
    // `automation::evaluate_track`): shown as a thin dotted line in that
    // clip's color from its end to the next clip's start (or the lane's
    // right edge), at the held value's height. Clipped to the lane, so it
    // stays visible with the clip itself scrolled out of view.
    if show_curves {
        let mut spans: Vec<(f32, f32, f32, egui::Color32)> = automation_instances
            .iter()
            .filter_map(|inst| {
                let clip = automation_library.iter().find(|c| c.id == inst.clip_id)?;
                let length = inst.effective_length(automation_library);
                let held =
                    automation::evaluate_curve(&clip.points_for(length), inst.trim_start + length)?;
                Some((
                    inst.start_beat,
                    inst.start_beat + length,
                    held,
                    clip.color(),
                ))
            })
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let lane_top = rect.top() + 2.0;
        let lane_bottom = rect.bottom() - 1.0;
        for (i, &(_, end_beat, held, color)) in spans.iter().enumerate() {
            let x0 = view.beat_to_x(rect, end_beat).max(rect.left());
            let x1 = spans
                .get(i + 1)
                .map(|next| view.beat_to_x(rect, next.0))
                .unwrap_or(rect.right())
                .min(rect.right());
            if x0 >= x1 {
                continue;
            }
            let y = lane_bottom - (held / 100.0).clamp(0.0, 1.0) * (lane_bottom - lane_top);
            painter.add(egui::Shape::dashed_line(
                &[egui::pos2(x0, y), egui::pos2(x1, y)],
                egui::Stroke::new(1.0_f32, color),
                2.0,
                3.0,
            ));
        }
    }

    // Placed automation clips: a dimmed, name-colored box (translucent
    // like a placed sample clip's own background, so the beat grid still
    // shows through) with a solid-color border, and a mini-preview of the
    // curve.
    for inst in automation_instances {
        let Some(clip) = automation_library.iter().find(|c| c.id == inst.clip_id) else {
            continue;
        };
        let Some(clip_rect) = automation_instance_rect(view, rect, inst, automation_library) else {
            continue;
        };
        let fill = clip.color();
        // Same treatment as a placed sample clip's own background
        // (`sample_instances` above): the *fill* dimmed/translucent, the
        // border stroke left at full strength for contrast.
        painter.rect_filled(clip_rect, 2.0, fill.gamma_multiply(0.35));
        painter.rect_stroke(clip_rect, 2.0, egui::Stroke::new(1.5_f32, fill));
        if show_curves && clip_rect.width() > 6.0 {
            // The exact curve, not an approximation: the placement's own
            // window (trimmed from `trim_start`, holding its last value
            // past the curve's end) mapped through `segment_screen_
            // points` -- the same segment math the automation editor
            // itself draws and hit-tests with -- instead of a fixed
            // sample count spread evenly across the box. That fixed-
            // count resampling is what made the preview's shape visibly
            // shift as a clip was stretched or trimmed: the same 16
            // samples landed at different points along the curve every
            // time the window length changed, rather than showing the
            // real points/segments cropped to whatever's visible.
            // Clipped to the box since, unlike the editor's own full
            // grid, a segment can run off either edge once trimmed.
            let length = inst.effective_length(automation_library);
            let map = AutomationLaneMap::new(clip_rect, inst.trim_start, length);
            let beat_to_x = |t: f32| map.beat_to_x(t);
            let value_to_y = |v: f32| map.value_to_y(v);
            let preview_color = curve_color;
            let clipped = painter.with_clip_rect(clip_rect);
            // A generated clip plays its render; its hand-editable points are
            // none, so it has no dots to grab or show.
            let shown = clip.points_for(length);
            let editable = clip.editable_points();
            let in_view = clipped.clip_rect();
            let line = super::automation_ui::curve_polyline(
                &shown,
                (
                    map.x_to_beat(in_view.left()),
                    map.x_to_beat(in_view.right()),
                ),
                &beat_to_x,
                &value_to_y,
            );
            clipped.add(egui::Shape::line(
                line,
                egui::Stroke::new(1.0_f32, preview_color),
            ));
            // Interior dots only while the pointer is over this clip's own
            // box (Part B's hover affordance): at rest, a zoomed-out lane
            // full of tiny dots reads as noise, and the tight 3px hit
            // zones need this to be discoverable at all. The first/last
            // points stay visible always -- they're landmarks -- and, now
            // that they're grabbable too (Part C, value-only), enlarge on
            // hover exactly like an interior dot does. The hovered dot is
            // found with the exact same hit tests a press would use
            // (`interior_point_near`/`end_point_near`), so what lights up
            // is what a press would grab.
            let hover_pos = pointer_pos.filter(|p| clip_rect.contains(*p));
            let hovering = hover_pos.is_some();
            let hovered_point_id = hover_pos.and_then(|p| {
                super::automation_ui::interior_point_near(
                    editable,
                    &beat_to_x,
                    &value_to_y,
                    p,
                    super::automation_ui::LANE_POINT_HIT_RADIUS,
                )
                .or_else(|| {
                    super::automation_ui::end_point_near(
                        editable,
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(p),
                    )
                })
            });
            for (idx, point) in editable.iter().enumerate() {
                let is_interior = idx != 0 && idx + 1 != editable.len();
                if is_interior && !hovering {
                    continue;
                }
                let center = egui::pos2(beat_to_x(point.time_beats), value_to_y(point.value));
                crate::ui::widgets::paint_handle_dot(
                    &clipped,
                    center,
                    hovered_point_id == Some(point.id),
                    preview_color,
                );
            }
        }
        if clip_rect.width() > 24.0 && clip_rect.height() > 9.0 {
            let label = if clip.is_generated() {
                format!("{} {}", crate::ui::icons::GENERATED, clip.name)
            } else {
                clip.name.clone()
            };
            painter.text(
                clip_rect.left_top() + egui::vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                &label,
                egui::FontId::proportional(9.0),
                theme::palette().clip_text,
            );
        }
    }
}

/// The lowest and highest pitch among `notes`, if any.
fn pitch_range(notes: impl Iterator<Item = u8> + Clone) -> Option<(u8, u8)> {
    Some((notes.clone().min()?, notes.max()?))
}

/// The pitch range a placed clip's silhouette maps over: the whole library
/// clip's notes (not the placed window), at least an octave tall, so a trim
/// or loop never moves a note's y and a few close notes stay in a band.
fn library_silhouette_range(clip: &crate::midi_clip::MidiClip) -> Option<(u8, u8)> {
    let (min, max) = pitch_range(clip.notes.iter().map(|n| n.note))?;
    Some((min, max.max(min.saturating_add(12))))
}

/// The rectangles of a miniature piano-roll silhouette: pitch mapped over
/// `range` (min, max) so the contour reads, clipped to `clip_rect`.
/// `rect` is the lane rect the beats map onto. Shared by a placed clip and
/// a running take.
fn note_silhouette_rects(
    view: TimelineView,
    rect: egui::Rect,
    clip_rect: egui::Rect,
    notes: &[crate::audio::PlacedMidiNote],
    range: (u8, u8),
) -> Vec<egui::Rect> {
    let (min_note, max_note) = range;
    let note_span = (max_note as i32 - min_note as i32).max(1) as f32;
    let pad = 3.0_f32;
    let top = clip_rect.top() + pad;
    let bottom = clip_rect.bottom() - pad;
    let usable_height = (bottom - top).max(1.0);
    let mut out = Vec::new();
    for note in notes {
        let nx0 = view.beat_to_x(rect, note.start_beat).max(clip_rect.left());
        let nx1 = view
            .beat_to_x(rect, note.start_beat + note.length_beats)
            .min(clip_rect.right());
        if nx1 <= clip_rect.left() || nx0 >= clip_rect.right() {
            continue;
        }
        let t = (note.note as i32 - min_note as i32) as f32 / note_span;
        let y = bottom - t * usable_height;
        out.push(egui::Rect::from_min_max(
            egui::pos2(nx0, y - 0.8),
            egui::pos2(nx1.max(nx0 + 1.0), y + 0.8),
        ));
    }
    out
}

fn draw_note_silhouette(
    painter: &egui::Painter,
    view: TimelineView,
    rect: egui::Rect,
    clip_rect: egui::Rect,
    notes: &[crate::audio::PlacedMidiNote],
    range: (u8, u8),
) {
    let note_color = clip_content_color();
    for note_rect in note_silhouette_rects(view, rect, clip_rect, notes, range) {
        painter.rect_filled(note_rect, 0.5, note_color);
    }
}

/// The waveform of a clip whose full render is still coming, as a share of its colour.
const PROVISIONAL_WAVE_ALPHA: f32 = 0.45;

/// A track row's timeline lane: beat/bar grid, placed MIDI, sample and
/// automation instances, and the playhead.
#[allow(clippy::too_many_arguments)]
fn draw_lane(
    painter: &egui::Painter,
    rect: egui::Rect,
    meter: TimeSignature,
    total_bars: u32,
    grid_division: u32,
    view: TimelineView,
    // The song's loop range `(start, end)`: a faint tint over the grid.
    loop_range: Option<(f32, f32)>,
    playhead_beats: f32,
    playing: bool,
    midi_instances: &[MidiClipInstance],
    midi_library: &[crate::midi_clip::MidiClip],
    sample_instances: &[SampleClipInstance],
    sample_library: &[SampleLibraryClip],
    tempo_bpm: f32,
    // The track's sample clips as `clip_mix::resolve_clips` decided them this frame
    // (resolved fades, what a clip above covers); drawn read-only.
    resolved_clips: &[crate::clip_mix::ResolvedClip],
    // The fade handles showing this frame (hover or selection, tall enough lane).
    fade_handles: &fade_handles::FadeHandles,
    automation_instances: &[AutomationClipInstance],
    automation_library: &[automation::AutomationLibraryClip],
    // The track's own color (`track_color`): a placed MIDI clip's fill
    // (a MIDI clip carries no color of its own -- the Browser's Clips
    // tab shows it in its track's color too), and, dimmed, a placed
    // sample clip's background so the border can carry the sample-name
    // color.
    track_bg_color: egui::Color32,
    // The selected row leaves its lane background transparent so the
    // row's own selection tint (painted behind the row) shows through
    // the grid; every other row's lane is solid. By selection only,
    // never by track kind.
    lane_background_transparent: bool,
    visuals: &egui::Visuals,
    // Current pointer position, screen space, so an automation instance's
    // interior dots can show only while actually hovered (Part B's hover
    // affordance) without this read-only rendering function needing an
    // interactive `egui::Response` of its own.
    pointer_pos: Option<egui::Pos2>,
    // The placements selected on this lane (what Delete removes), each
    // outlined so it's clear which ones those are.
    selected_instances: &[(ClipKind, u64)],
    // Whether the row is tall enough for clip content (notes, waveforms,
    // automation curves); below that each clip is its coloured bar alone
    // (`track_layout::shows_clip_content`).
    show_content: bool,
    // A frozen track's clips are locked: drawn in the inactive look.
    frozen: bool,
    // Sample instances whose full render has not landed: their waveform draws dimmed.
    provisional_clips: &std::collections::HashSet<u64>,
) {
    let painter = painter.with_clip_rect(rect);
    let bar_beats = meter.bar_beats();
    if !lane_background_transparent {
        painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    }
    draw_beat_grid(
        &painter,
        rect,
        &view,
        total_bars,
        meter,
        grid_division,
        visuals,
    );
    // After the grid, before the clips: the range lives in the ruler, the
    // lanes only show where it is.
    if let Some((start, end)) = loop_range {
        let span = view.beat_to_x(rect, start)..=view.beat_to_x(rect, end);
        painter.rect_filled(
            egui::Rect::from_x_y_ranges(span, rect.y_range()),
            0.0,
            theme::loop_range_colors().tint,
        );
    }

    for inst in midi_instances {
        let x0 = view.beat_to_x(rect, inst.start_beat);
        let x1 = view.beat_to_x(
            rect,
            inst.start_beat + inst.effective_length(midi_library, bar_beats),
        );
        if x1 <= rect.left() || x0 >= rect.right() {
            continue;
        }
        let source_clip = midi_library.iter().find(|c| c.id == inst.midi_id);
        let name = source_clip.map(|c| c.name.as_str()).unwrap_or("?");
        let label = if source_clip.is_some_and(|c| c.generator.is_some()) {
            format!("{} {name}", crate::ui::icons::GENERATED)
        } else {
            name.to_string()
        };
        let fill = track_bg_color;
        let clip_rect = clip_box(rect, x0, x1);
        painter.rect_filled(clip_rect, 2.0, fill);
        // The loop markers where this window actually reaches them
        // (`midi_clip::loop_marker_offsets`, the mapping playback uses),
        // so a left crop never moves them: the loop start darker, each
        // wrap back to it (a loop end) in full.
        if let Some(clip) = source_clip {
            let window_len = inst.effective_length(midi_library, bar_beats);
            let markers = crate::midi_clip::loop_marker_offsets(
                inst.trim_start,
                window_len,
                clip.loop_region(),
            );
            let loop_color = theme::palette().loop_point;
            let start_mark = markers
                .loop_start
                .map(|o| (o, crate::piano_roll::loop_start_color(loop_color)));
            let wrap_marks = markers.wraps.iter().map(|&o| (o, loop_color));
            for (offset, color) in start_mark.into_iter().chain(wrap_marks) {
                let x = view.beat_to_x(rect, inst.start_beat + offset);
                if x > x0 && x < x1 {
                    painter.line_segment(
                        [
                            egui::pos2(x, clip_rect.top()),
                            egui::pos2(x, clip_rect.bottom()),
                        ],
                        egui::Stroke::new(1.0_f32, color),
                    );
                }
            }
        }
        // A miniature piano-roll silhouette: the notes actually playing
        // in this window (loop-tiling included), pitch mapped to this
        // clip's whole range so the contour reads and trimming leaves each
        // note's y. Skipped on slivers.
        if show_content && clip_rect.width() > 10.0 {
            let range = source_clip.and_then(library_silhouette_range);
            if let Some(range) = range {
                let notes = instance_notes(inst, midi_library, bar_beats);
                draw_note_silhouette(&painter, view, rect, clip_rect, &notes, range);
            }
        }

        if clip_rect.width() > 24.0 && clip_rect.height() > 9.0 {
            painter.text(
                clip_rect.left_top() + egui::vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                label,
                egui::FontId::proportional(9.0),
                theme::palette().clip_text,
            );
        }
    }

    // Placed sample clips: track-hued background, sample-name border,
    // and that color lightened as the overview waveform.
    let mut covered_strips: Vec<(f32, f32, egui::Color32)> = Vec::new();
    // The clips drawn whole, whose fade curves are drawn after all of them: a clip drawn
    // later would otherwise paint its fill over the curves of one below.
    let mut curve_clips: Vec<(egui::Rect, &crate::clip_mix::ResolvedClip)> = Vec::new();
    for inst in sample_instances {
        let x0 = view.beat_to_x(rect, inst.start_beat);
        let x1 = view.beat_to_x(
            rect,
            inst.start_beat + inst.length_beats(sample_library, tempo_bpm),
        );
        if x1 <= rect.left() || x0 >= rect.right() {
            continue;
        }
        let lib_clip = sample_library.iter().find(|c| c.id == inst.sample_id);
        let name = lib_clip.map(|c| c.name.as_str()).unwrap_or("?");
        let border = lib_clip
            .map(|c| c.color())
            .unwrap_or_else(|| name_color::color_for_name(name));
        let clip_rect = clip_box(rect, x0, x1);
        let resolved = resolved_clips.iter().find(|r| r.id == inst.id);
        // A clip a clip above plays over entirely is a thin strip at the lane's bottom
        // edge, drawn after the rest; selected, it draws whole (its handles show).
        let selected_here = selected_instances.contains(&(ClipKind::Sample, inst.id));
        if resolved.is_some_and(|r| r.fully_covered) && !selected_here && show_content {
            covered_strips.push((x0, x1, border));
            continue;
        }
        painter.rect_filled(clip_rect, 2.0, track_bg_color.gamma_multiply(0.35));

        // The portion of the overview this instance's trim window plays,
        // cropped at the sample's natural length so a stretch past the
        // content stays visibly bare. `None` until the background worker
        // (`waveform_overview.rs`) has an answer -- the clip still draws
        // its box, border and name meanwhile.
        if let Some(lib_clip) = lib_clip.filter(|_| show_content) {
            if let Some(overview) = &lib_clip.overview {
                if !overview.buckets.is_empty() && lib_clip.natural_length_secs > 0.0 {
                    let content_end_beats = lib_clip
                        .natural_length_beats(
                            inst.stretch.ratio(lib_clip.tempo_bpm, tempo_bpm),
                            tempo_bpm,
                        )
                        .min(inst.trim_start + inst.length_beats(sample_library, tempo_bpm));
                    if content_end_beats > inst.trim_start {
                        let mut wave_color = name_color::lighten_toward_white(border, 0.55);
                        if provisional_clips.contains(&inst.id) {
                            wave_color = wave_color.gamma_multiply(PROVISIONAL_WAVE_ALPHA);
                        }
                        // The overview is the original audio; a beat of the stretched clip
                        // shows less (or more) of it, so the drawn length is the resolved one.
                        let secs_per_beat = stretch_grips::source_secs_per_beat(
                            tempo_bpm,
                            inst.stretch.ratio(lib_clip.tempo_bpm, tempo_bpm),
                        );
                        draw_clip_waveform(
                            &painter,
                            view,
                            rect,
                            clip_rect,
                            inst.start_beat,
                            inst.trim_start,
                            inst.trim_start,
                            content_end_beats,
                            secs_per_beat,
                            &overview.buckets,
                            overview.buckets_per_second,
                            overview.channels,
                            wave_color,
                            resolved.map_or(1.0, |r| r.gain),
                        );
                    }
                }
            }
        }

        if let Some(resolved) = resolved {
            draw_resolved_clip(&painter, view, rect, clip_rect, resolved);
            curve_clips.push((clip_rect, resolved));
        }

        painter.rect_stroke(clip_rect, 2.0, egui::Stroke::new(1.5_f32, border));
        if clip_rect.width() > 24.0 && clip_rect.height() > 9.0 {
            painter.text(
                clip_rect.left_top() + egui::vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                name,
                egui::FontId::proportional(9.0),
                theme::palette().clip_text,
            );
        }
    }

    for (clip_rect, resolved) in curve_clips.iter().copied() {
        draw_fade_curves(
            &painter,
            view,
            rect,
            clip_rect,
            resolved,
            resolved_clips,
            show_content,
        );
    }
    // The handles go over the curves, a covered clip's over its cover.
    let hovered = pointer_pos.and_then(|p| fade_handles.hit(p));
    for handles in &fade_handles.clips {
        if resolved_clips
            .iter()
            .any(|r| r.id == handles.id && r.fully_covered)
        {
            continue;
        }
        handles.paint(
            &painter,
            hovered.as_ref(),
            fade_handles.gain_active == Some(handles.id),
        );
    }

    for (x0, x1, color) in covered_strips {
        let strip = egui::Rect::from_x_y_ranges(
            x0..=x1,
            (rect.bottom() - fade_handles::STRIP_HEIGHT)..=rect.bottom(),
        );
        painter.rect_filled(strip, 1.0, color.gamma_multiply(0.8));
    }
    for handles in &fade_handles.clips {
        if resolved_clips
            .iter()
            .any(|r| r.id == handles.id && r.fully_covered)
        {
            handles.paint(
                &painter,
                hovered.as_ref(),
                fade_handles.gain_active == Some(handles.id),
            );
        }
    }

    draw_automation_instances(
        &painter,
        view,
        rect,
        automation_instances,
        automation_library,
        pointer_pos,
        clip_content_color(),
        show_content,
    );

    if frozen {
        // The pane's own fill over the clips, the way a bypassed slot greys.
        let pane = crate::ui::widgets::inactive_look(visuals).pill;
        painter.rect_filled(rect, 2.0, pane.gamma_multiply(0.6));
    }

    // The selected placements: outlined in the piano roll's "selected"
    // colour, on top of whatever their own kind drew.
    for &(kind, id) in selected_instances {
        let selected_span = match kind {
            ClipKind::Midi => midi_instances.iter().find(|c| c.id == id).map(|c| {
                let len = c.effective_length(midi_library, bar_beats);
                (c.start_beat, len)
            }),
            ClipKind::Sample => sample_instances
                .iter()
                .find(|c| c.id == id)
                .map(|c| (c.start_beat, c.length_beats(sample_library, tempo_bpm))),
            ClipKind::Automation => automation_instances
                .iter()
                .find(|c| c.id == id)
                .map(|c| (c.start_beat, c.effective_length(automation_library))),
        };
        if let Some((start, len)) = selected_span {
            let sel_rect = clip_box(
                rect,
                view.beat_to_x(rect, start),
                view.beat_to_x(rect, start + len),
            );
            painter.rect_stroke(
                sel_rect,
                2.0,
                egui::Stroke::new(1.0_f32, theme::palette().selection_stroke),
            );
        }
    }

    draw_playhead(&painter, rect, playhead_beats, view, playing);
}

/// The lower clip's complement curves in the crossfades of the clips above it, as
/// `(beat, level)` points: one per fade-in or fade-out of a clip above that lies over
/// `lower`, only the part inside `lower`'s span.
fn crossfade_complements(
    lower: &crate::clip_mix::ResolvedClip,
    all: &[crate::clip_mix::ResolvedClip],
) -> Vec<Vec<(f64, f32)>> {
    const STEPS: usize = 24;
    let mut curves = Vec::new();
    for overlap in &lower.above {
        let Some(top) = all.get(overlap.index) else {
            continue;
        };
        let edges = [
            (
                top.start_beat,
                top.fade_in_beats,
                top.fade_in_shape,
                top.fade_in_tension,
                top.fade_in_law,
                true,
            ),
            (
                top.end_beat - top.fade_out_beats,
                top.fade_out_beats,
                top.fade_out_shape,
                top.fade_out_tension,
                top.fade_out_law,
                false,
            ),
        ];
        for (from, beats, shape, tension, law, rising) in edges {
            let Some(law) = law.filter(|_| beats > 0.0) else {
                continue;
            };
            let points: Vec<(f64, f32)> = (0..=STEPS)
                .map(|k| {
                    let t = k as f32 / STEPS as f32;
                    let g = curve::fade_gain(if rising { t } else { 1.0 - t }, shape, tension);
                    (
                        from + beats * f64::from(t),
                        crate::clip_mix::complement_gain(law, g),
                    )
                })
                .filter(|&(beat, _)| {
                    beat >= lower.start_beat.max(overlap.start_beat)
                        && beat <= lower.end_beat.min(overlap.end_beat)
                })
                .collect();
            if points.len() >= 2 {
                curves.push(points);
            }
        }
    }
    curves
}

/// What `clip_mix` resolved for a sample clip, read-only: the part a clip above covers,
/// dimmed.
fn draw_resolved_clip(
    painter: &egui::Painter,
    view: TimelineView,
    lane_rect: egui::Rect,
    clip_rect: egui::Rect,
    resolved: &crate::clip_mix::ResolvedClip,
) {
    for &(from, to) in &resolved.covered_beats {
        let covered = egui::Rect::from_x_y_ranges(
            view.beat_to_x(lane_rect, from as f32)..=view.beat_to_x(lane_rect, to as f32),
            clip_rect.y_range(),
        )
        .intersect(clip_rect);
        if covered.is_positive() {
            painter.rect_filled(covered, 0.0, egui::Color32::from_black_alpha(120));
        }
    }
}

/// The stroke of every fade curve on a sample lane, a clip's own and the complement of the
/// clip below alike: the automation curve's, thin and the same strength.
pub(crate) fn fade_curve_stroke() -> egui::Stroke {
    egui::Stroke::new(1.0_f32, clip_content_color())
}

/// A sample clip's fade-in and fade-out curves as lines from the clip's bottom edge up to
/// full level, and, where a clip above fades over it, the complement curves of those
/// fades in the crossfade's law, all in one stroke.
fn draw_fade_curves(
    painter: &egui::Painter,
    view: TimelineView,
    lane_rect: egui::Rect,
    clip_rect: egui::Rect,
    resolved: &crate::clip_mix::ResolvedClip,
    all: &[crate::clip_mix::ResolvedClip],
    show_content: bool,
) {
    if !show_content {
        return;
    }
    let stroke = fade_curve_stroke();
    let line = |from_beat: f64, beats: f64, shape, tension: f32, rising: bool| {
        if beats <= 0.0 {
            return;
        }
        let points = crate::ui::widgets::envelope_polyline(24, |t| {
            let gain = curve::fade_gain(if rising { t } else { 1.0 - t }, shape, tension);
            let beat = from_beat + beats * f64::from(t);
            egui::pos2(
                view.beat_to_x(lane_rect, beat as f32),
                clip_rect.bottom() - gain * clip_rect.height(),
            )
        });
        painter.add(egui::Shape::line(points, stroke));
    };
    for points in crossfade_complements(resolved, all) {
        let points: Vec<egui::Pos2> = points
            .into_iter()
            .map(|(beat, gain)| {
                egui::pos2(
                    view.beat_to_x(lane_rect, beat as f32),
                    clip_rect.bottom() - gain * clip_rect.height(),
                )
            })
            .collect();
        painter.add(egui::Shape::line(points, stroke));
    }
    line(
        resolved.start_beat,
        resolved.fade_in_beats,
        resolved.fade_in_shape,
        resolved.fade_in_tension,
        true,
    );
    line(
        resolved.end_beat - resolved.fade_out_beats,
        resolved.fade_out_beats,
        resolved.fade_out_shape,
        resolved.fade_out_tension,
        false,
    );
}

/// Draws a placed sample clip's waveform (a library overview, or a
/// growing take's own live buckets -- both share this) into `clip_rect`,
/// clipped to `lane_rect`'s own visible columns
/// (`plans/20260919.WaveformLodAndInlineAutomation.md` Part A). `start_
/// beat`/`trim_start` place the clip on the timeline the same way an
/// instance's own placement does; `content_start_beat`/`content_end_
/// beat` bound the clip-relative window actually being played (already
/// cropped at the sample's natural length, or the take's own length);
/// `seconds_per_beat` is the caller's own beat-to-content-seconds ratio
/// -- a stored overview derives it from its own measured duration versus
/// the library clip's beats (tempo-independent once both are captured),
/// a live take derives it directly from the current tempo instead (see
/// each call site).
#[allow(clippy::too_many_arguments)]
fn draw_clip_waveform(
    painter: &egui::Painter,
    view: TimelineView,
    lane_rect: egui::Rect,
    clip_rect: egui::Rect,
    start_beat: f32,
    trim_start: f32,
    content_start_beat: f32,
    content_end_beat: f32,
    seconds_per_beat: f32,
    buckets: &[[f32; 4]],
    buckets_per_second: f32,
    channels: u8,
    color: egui::Color32,
    gain: f32,
) {
    let vis_left = clip_rect.left().max(lane_rect.left());
    let vis_right = clip_rect.right().min(lane_rect.right());
    if vis_right <= vis_left || buckets.is_empty() {
        return;
    }
    let clip_beat_at = |x: f32| {
        (view.x_to_beat(lane_rect, x) - start_beat + trim_start)
            .clamp(content_start_beat, content_end_beat)
    };
    let first_beat = clip_beat_at(vis_left);
    let last_beat = clip_beat_at(vis_right);
    if last_beat <= first_beat {
        return;
    }
    let wave_rect = egui::Rect::from_min_max(
        egui::pos2(vis_left, clip_rect.top() + 2.0),
        egui::pos2(vis_right, clip_rect.bottom() - 2.0),
    );
    draw_waveform_columns(
        painter,
        wave_rect,
        buckets,
        buckets_per_second,
        channels,
        first_beat * seconds_per_beat,
        last_beat * seconds_per_beat,
        color,
        gain,
    );
}

/// Reduces `buckets`' own `[first_second, last_second)` range to one
/// pixel column per unit of `rect`'s width (`waveform_overview::
/// columns_for` -- min/max merged when zoomed out, each bucket repeated
/// across its own span when zoomed in past the overview's own
/// resolution) and paints them: stereo shares a centre line, the left
/// channel rectified upward in the upper half, the right channel
/// rectified downward in the lower half; mono is one symmetric envelope,
/// full height. Never assumes the waveform fills `rect`.
#[allow(clippy::too_many_arguments)]
fn draw_waveform_columns(
    painter: &egui::Painter,
    rect: egui::Rect,
    buckets: &[[f32; 4]],
    buckets_per_second: f32,
    channels: u8,
    first_second: f32,
    last_second: f32,
    color: egui::Color32,
    gain: f32,
) {
    if buckets.is_empty() || rect.width() < 1.0 {
        return;
    }
    let columns = rect.width().round().max(1.0) as usize;
    let cols = crate::waveform_overview::columns_for(
        buckets,
        buckets_per_second,
        first_second,
        last_second,
        columns,
    );
    let mid_y = rect.center().y;
    let half_h = (rect.height() * 0.5 - 1.0).max(0.0);
    for (i, bucket) in cols.iter().enumerate() {
        let x0 = rect.left() + i as f32;
        let x1 = (x0 + 1.0).min(rect.right());
        if channels <= 1 {
            let y_top = mid_y - (bucket[1] * gain).clamp(-1.0, 1.0) * half_h;
            let y_bot = mid_y - (bucket[0] * gain).clamp(-1.0, 1.0) * half_h;
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x0, y_top.min(y_bot)),
                    egui::pos2(x1, y_top.max(y_bot).max(y_top.min(y_bot) + 0.5)),
                ),
                0.0,
                color,
            );
        } else {
            let l = (bucket[1].max(bucket[0].abs()) * gain).clamp(0.0, 1.0);
            let r = (bucket[3].max(bucket[2].abs()) * gain).clamp(0.0, 1.0);
            painter.rect_filled(
                egui::Rect::from_min_max(egui::pos2(x0, mid_y - l * half_h), egui::pos2(x1, mid_y)),
                0.0,
                color,
            );
            painter.rect_filled(
                egui::Rect::from_min_max(egui::pos2(x0, mid_y), egui::pos2(x1, mid_y + r * half_h)),
                0.0,
                color,
            );
        }
    }
}

impl SlimphonicApp {
    /// For every open piano roll, the ghost notes of the clips playing in
    /// parallel with it. See `app_midi::ghost_clips_for`.
    fn compute_ghost_clips(&self) -> std::collections::HashMap<u64, Vec<piano_roll::GhostClip>> {
        let beats_per_bar = self.bar_beats();
        self.midi_library
            .iter()
            .filter(|clip| clip.show_piano_roll)
            .map(|clip| {
                let ghosts = crate::app_midi::ghost_clips_for(
                    &self.tracks,
                    &self.midi_library,
                    clip.id,
                    beats_per_bar,
                );
                (clip.id, ghosts)
            })
            .filter(|(_, ghosts)| !ghosts.is_empty())
            .collect()
    }

    /// Every clip with `show_piano_roll` gets its own OS window this
    /// frame. A note lights up if any track placing this clip has it
    /// sounding.
    pub(crate) fn draw_piano_roll_windows(&mut self, ctx: &egui::Context) {
        let meter = self.time_sig();
        // A clip's first open takes the main window's grid (see
        // `MidiClip::seed_grid_on_first_open`).
        let daw_grid = self.grid_division;
        for clip in self.midi_library.iter_mut().filter(|c| c.show_piano_roll) {
            clip.seed_grid_on_first_open(daw_grid);
        }
        let tracks = &self.tracks;
        let automation_library = &self.automation_library;
        let ghost_map = self.compute_ghost_clips();
        // Precomputed per open clip (the loop below holds
        // `self.midi_library.iter_mut()`): which track's instrument its
        // preview resolves to, and every track that places it.
        let resolved_map: std::collections::HashMap<u64, Option<u64>> = self
            .midi_library
            .iter()
            .filter(|c| c.show_piano_roll)
            .map(|c| (c.id, self.resolved_preview_track_id(c.id)))
            .collect();
        let placements_map: std::collections::HashMap<u64, Vec<(u64, String)>> = self
            .midi_library
            .iter()
            .filter(|c| c.show_piano_roll)
            .map(|c| (c.id, tracks_placing(tracks, c.id)))
            // Only lanes that sound: a Group with no instrument can't audition.
            .map(|(id, placing)| {
                let audible = placing
                    .into_iter()
                    .filter(|(tid, _)| crate::track_hierarchy::accepts_midi_clips(tracks, *tid))
                    .map(|(tid, name)| {
                        let label =
                            crate::app_clip_preview::preview_target_label(tracks, tid, &name);
                        (tid, label)
                    })
                    .collect();
                (id, audible)
            })
            .collect();

        // What each open editor's ruler needs: the part of the clip its
        // placement plays, and whether anything is playing.
        let transport_playing =
            self.playing || self.clip_preview.is_some() || self.clip_play.is_some();
        let editor_time_map: std::collections::HashMap<u64, piano_roll::EditorTime> = self
            .midi_library
            .iter()
            .filter(|c| c.show_piano_roll)
            .map(|c| {
                let time = crate::clip_time::ClipTime::resolve(
                    tracks,
                    &self.midi_library,
                    c.id,
                    c.editor_instance,
                    meter.bar_beats(),
                );
                (
                    c.id,
                    piano_roll::EditorTime {
                        audible: time.audible(),
                        ruler_length: time.placement.map(|_| time.natural_length),
                        transport_playing,
                    },
                )
            })
            .collect();

        // Which clip the standalone preview is playing, for its playhead.
        let preview_beat_for = self
            .clip_preview
            .as_ref()
            .map(|p| (p.clip_id, p.cursor_beat))
            .or_else(|| self.clip_play_cursor());
        // Where the playing song is in each open clip's content, through a
        // placement on its resolved track first (`song_to_content_beat`).
        let song_beat_for: std::collections::HashMap<u64, f32> = if self.playing {
            self.midi_library
                .iter()
                .filter(|c| c.show_piano_roll)
                .filter_map(|c| {
                    crate::app_midi::song_to_content_beat(
                        tracks,
                        &self.midi_library,
                        c.id,
                        self.playhead_beats,
                        meter.bar_beats(),
                        resolved_map.get(&c.id).copied().flatten(),
                    )
                    .map(|beat| (c.id, beat))
                })
                .collect()
        } else {
            std::collections::HashMap::new()
        };
        // A generator editor's context, worked out here because the loop below holds the
        // library: the colour of the track placing it and where the song is in its content.
        let note_key = self.keyboard.note_key();
        let generator_ctxs: std::collections::HashMap<u64, generator_ui::GeneratorPanelCtx> = self
            .midi_library
            .iter()
            .filter(|c| c.show_piano_roll && c.generator.is_some())
            .map(|c| {
                let accent = tracks
                    .iter()
                    .find(|t| t.midi_instances.iter().any(|i| i.midi_id == c.id))
                    .map(track_color)
                    .unwrap_or_else(|| ctx.style().visuals.selection.bg_fill);
                // Clip play's cursor is placement-relative for a repeating clip, so
                // while the song drives, the in-cycle song beat is the marker.
                let song_beat = song_beat_for.get(&c.id).copied();
                let preview_beat = preview_beat_for
                    .filter(|(id, _)| *id == c.id && song_beat.is_none())
                    .map(|(_, beat)| beat);
                (
                    c.id,
                    generator_ui::GeneratorPanelCtx {
                        song_beat,
                        preview_beat,
                        meter,
                        accent,
                        note_key,
                    },
                )
            })
            .collect();

        let now = ctx.input(|i| i.time);
        let mut closed_ids: Vec<u64> = Vec::new();
        let mut space_pressed_for: Option<u64> = None;
        let mut ctrl_space_pressed_for: Option<u64> = None;
        let mut renames: Vec<(u64, String)> = Vec::new();
        let mut finalized_renames: Vec<(u64, String)> = Vec::new();
        // Clip-bound automation's deferred actions: `piano_roll::draw_panel`
        // borrows one `MidiClip`, so anything needing id counters or other
        // fields is collected and applied after the loop.
        let mut place_new_midi_clip_automation: Vec<(
            u64,
            crate::midi_clip::MidiAutomationTarget,
            f32,
        )> = Vec::new();
        // A generator editor's output, for the same reason: applied after the loop.
        let mut generator_outputs: Vec<(u64, generator_ui::WindowOutput)> = Vec::new();
        let mut open_midi_automation_editor_for: Vec<u64> = Vec::new();
        let mut remove_midi_automation_instance: Vec<(u64, u64)> = Vec::new();
        let mut ensure_default_midi_clip_automation: Vec<(
            u64,
            crate::midi_clip::MidiAutomationTarget,
        )> = Vec::new();
        // Clips still in their focus-retry window; the focus command is
        // sent after the loop, once each viewport exists this frame. See
        // `MidiClip::focus_until`.
        let mut focus_retries: Vec<egui::ViewportId> = Vec::new();
        let snap_enabled = &mut self.snap_enabled;
        let piano_keys_held = &mut self.piano_keys_held;
        let window_placements = &mut self.window_placements;
        let mut drawn_ids: Vec<u64> = Vec::new();
        for clip in self.midi_library.iter_mut() {
            if !clip.show_piano_roll {
                continue;
            }
            let midi_id = clip.id;
            drawn_ids.push(midi_id);
            let viewport_id = piano_roll_viewport_id(clip.id);
            if let Some(deadline) = clip.focus_until {
                if now < deadline {
                    focus_retries.push(viewport_id);
                } else {
                    clip.focus_until = None;
                }
            }
            // `with_active(true)`: without it a fresh piano roll window
            // didn't reliably get keyboard focus on Linux, so a Ctrl+scroll
            // right after opening read as a plain scroll.
            // A generator clip gets its generator's editor, never the piano roll.
            let (title, size) = match &clip.generator {
                Some(g) => (
                    format!("{} — {}", g.kind().label(), clip.name),
                    generator_ui::measured_window_size(g.kind()),
                ),
                None => (
                    format!("MIDI — {}", clip.name),
                    crate::piano_roll::WINDOW_SIZE,
                ),
            };
            let builder = egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size(size)
                .with_active(true);
            let placement_key = EditorWindow::PianoRoll(midi_id);
            let builder = window_placements.place(builder, placement_key, viewport_id, size);

            let mut close_requested = false;
            let ghosts = ghost_map.get(&midi_id).cloned().unwrap_or_default();
            let placements = placements_map.get(&midi_id).cloned().unwrap_or_default();
            let resolved_id = resolved_map.get(&midi_id).copied().flatten();
            // What this editor plays through: the resolved track's MIDI
            // destination (every instrument below a Group).
            let preview_tracks: Vec<std::sync::Arc<crate::audio::TrackHandle>> = resolved_id
                .map(|id| crate::app_midi::destination_handles(tracks, id))
                .unwrap_or_default();
            // Whose sounding notes light the keys: every placing track's
            // destination, so a Group's clip lights from its instruments.
            let lit = crate::app_midi::lit_handles_for_clip(tracks, midi_id);
            // The clip audition's cursor wins over the song's playhead.
            let playhead_beat = preview_beat_for
                .filter(|(id, _)| *id == midi_id)
                .map(|(_, beat)| beat)
                .or_else(|| song_beat_for.get(&midi_id).copied());

            ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
                window_placements.observe(
                    placement_key,
                    ctx.input(|i| i.viewport().outer_rect).map(|r| r.min),
                );
                // Keep redrawing while open so notes lighting up from
                // live playback/MIDI input show up promptly.
                ctx.request_repaint();
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(panel_ctx) = generator_ctxs.get(&midi_id) {
                        generator_outputs
                            .push((midi_id, generator_ui::window_body(ui, clip, panel_ctx)));
                        return;
                    }
                    // Which track's instrument this editor plays through; only
                    // once the clip is placed somewhere.
                    if !placements.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label("Instrument:");
                            let current_label = resolved_id
                                .and_then(|id| placements.iter().find(|(pid, _)| *pid == id))
                                .map(|(_, name)| name.clone())
                                .unwrap_or_else(|| "—".to_string());
                            crate::ui::widgets::dropdown(
                                ui,
                                ("piano_roll_instrument_picker", midi_id),
                                crate::ui::widgets::DropdownOpts::new(current_label),
                                |ui| {
                                    if ui
                                        .selectable_label(
                                            clip.preview_track_id.is_none(),
                                            "Auto (first placement)",
                                        )
                                        .clicked()
                                    {
                                        clip.preview_track_id = None;
                                    }
                                    for (id, name) in &placements {
                                        if ui
                                            .selectable_label(
                                                clip.preview_track_id == Some(*id),
                                                name,
                                            )
                                            .clicked()
                                        {
                                            clip.preview_track_id = Some(*id);
                                        }
                                    }
                                },
                            );
                        });
                        ui.separator();
                    }
                    let preview_tracks_on = preview_tracks.clone();
                    let preview_tracks_off = preview_tracks.clone();
                    // `clap.note-name` labels (a drum kit's "Kick"/"Snare"),
                    // from whichever track this clip previews through; empty
                    // means the default pitch labels.
                    let note_name_overrides = preview_tracks
                        .first()
                        .map(|t| t.note_names_cached())
                        .unwrap_or_default();
                    let panel_result = piano_roll::draw_panel(
                        ui,
                        clip,
                        meter,
                        &ghosts,
                        playhead_beat,
                        editor_time_map.get(&midi_id).copied().unwrap_or_default(),
                        automation_library,
                        &note_name_overrides,
                        self.keyboard.low_octave,
                        self.keyboard.note_key(),
                        snap_enabled,
                        |note| lit.iter().any(|h| h.is_note_active(note)),
                        move |pitch, vel| {
                            for t in &preview_tracks_on {
                                t.note_on(pitch, vel);
                            }
                        },
                        move |pitch| {
                            for t in &preview_tracks_off {
                                t.note_off(pitch);
                            }
                        },
                    );
                    // A key-column press plays through the same instrument
                    // as the edit previews.
                    let velocity = clip.default_velocity;
                    let mut held = piano_keys_held.remove(&midi_id);
                    crate::app_clip_preview::step_held_piano_key(
                        &mut held,
                        panel_result
                            .held_piano_key
                            .filter(|_| !preview_tracks.is_empty())
                            .map(|pitch| (preview_tracks.clone(), pitch)),
                        |a, b| {
                            a.len() == b.len()
                                && a.iter().zip(b).all(|(x, y)| std::sync::Arc::ptr_eq(x, y))
                        },
                        |ts, pitch| ts.iter().for_each(|t| t.note_on(pitch, velocity)),
                        |ts, pitch| ts.iter().for_each(|t| t.note_off(pitch)),
                    );
                    if let Some(held) = held {
                        piano_keys_held.insert(midi_id, held);
                    }
                    if let Some(name) = panel_result.name_committed {
                        renames.push((midi_id, name));
                    }
                    if let Some(name) = panel_result.name_finalized {
                        finalized_renames.push((midi_id, name));
                    }
                    if let Some(beat) = panel_result.place_new_automation_at {
                        if let crate::midi_clip::LowerLane::Automation(target) = clip.lower_lane {
                            place_new_midi_clip_automation.push((midi_id, target, beat));
                        }
                    }
                    if let Some(id) = panel_result.open_automation_editor_for {
                        open_midi_automation_editor_for.push(id);
                    }
                    if let Some(id) = panel_result.remove_automation_instance {
                        remove_midi_automation_instance.push((midi_id, id));
                    }
                    if let Some(target) = panel_result.newly_selected_automation_target {
                        ensure_default_midi_clip_automation.push((midi_id, target));
                    }
                });
                if ctx.input(|i| i.viewport().close_requested()) {
                    close_requested = true;
                }
                // Its own OS window, so the main window's Space check never
                // sees this. Space stops the song, or plays it from the loop
                // range's start, else from this clip's placement
                // (`toggle_clip_play`); Ctrl+Space previews the clip alone.
                if !ctx.wants_keyboard_input() {
                    ctx.input(|i| {
                        if i.key_pressed(egui::Key::Space) {
                            if i.modifiers.command {
                                ctrl_space_pressed_for = Some(midi_id);
                            } else {
                                space_pressed_for = Some(midi_id);
                            }
                        }
                    });
                }
                // Last, so a widget that wants Escape (a note-name field) took it first.
                crate::app_tracks::EditorEscape::report_if_pressed(ctx);
            });

            if close_requested {
                closed_ids.push(midi_id);
            }
        }
        // A key held in a window that closed, or whose clip is gone, would
        // otherwise ring forever.
        self.piano_keys_held.retain(|id, (tracks, pitch)| {
            let keep = drawn_ids.contains(id) && !closed_ids.contains(id);
            if !keep {
                tracks.iter().for_each(|t| t.note_off(*pitch));
            }
            keep
        });
        // Applied after the loop, via the no-undo-entry path.
        for (id, name) in renames {
            self.live_rename_midi_clip(id, &name);
        }
        for (id, name) in finalized_renames {
            self.finalize_midi_clip_rename(id, &name);
        }
        for (clip_id, output) in generator_outputs {
            // The same viewport now draws the piano roll, at its size.
            if output.edits.iter().any(|e| e.bake) {
                ctx.send_viewport_cmd_to(
                    piano_roll_viewport_id(clip_id),
                    egui::ViewportCommand::InnerSize(crate::piano_roll::WINDOW_SIZE),
                );
            }
            self.apply_generator_window_output(clip_id, output);
        }
        for (midi_id, target, beat) in place_new_midi_clip_automation {
            self.add_midi_clip_automation_at(midi_id, target, beat, self.bar_beats());
        }
        for (midi_id, target) in ensure_default_midi_clip_automation {
            self.ensure_default_midi_clip_automation(midi_id, target);
        }
        for id in open_midi_automation_editor_for {
            self.open_editor(crate::editor_window::EditorWindow::Automation(id));
        }
        for (midi_id, instance_id) in remove_midi_automation_instance {
            self.remove_midi_clip_automation_instance(midi_id, instance_id);
        }
        for id in closed_ids {
            self.close_piano_roll(id);
        }
        if let Some(id) = ctrl_space_pressed_for {
            self.toggle_clip_preview(id);
        } else if let Some(id) = space_pressed_for {
            self.toggle_clip_play(id);
        }
        for id in focus_retries {
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        }
    }

    /// The Tracks pane. Returns the instrument viewport to focus this
    /// frame, if any; the caller sends that after the window exists. A
    /// piano roll's focus is handled by `MidiClip::focus_until` instead.
    pub(crate) fn draw_central_panel(&mut self, ctx: &egui::Context) -> Option<egui::ViewportId> {
        self.ensure_track_layout();
        let config = self.track_layout_config;
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        // An editor window covering the cursor takes a sample drop itself.
        let pointer_pos = if self.wav_drop_claimed_by_editor(ctx) {
            None
        } else {
            ctx.input(|i| i.pointer.interact_pos())
        };
        let mut focus_viewport: Option<egui::ViewportId> = None;

        egui::CentralPanel::default().show(ctx, |ui| {
            super::widgets::main_pane_header(ui, "Tracks");

            // The precision modifier (`controls`, Shift by default) bypasses
            // grid snapping, read every frame so it toggles live mid-drag.
            let snap_bypass_held =
                ui.input(|inp| !crate::controls::current().snap(true, &inp.modifiers));
            // Main window only: a piano roll or automation editor window
            // gets its own key events (`grid_snap_controls`).
            super::timeline::apply_snap_shortcut(ctx, &mut self.snap_enabled);
            // Delete/Backspace removes the selected placement, the same as
            // a right-click on it. Main window only (a piano roll's
            // own Delete acts on its notes), never while typing or dragging.
            let delete_pressed = ctx.input(|i| {
                i.focused
                    && (i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
            });
            if delete_pressed && !ctx.wants_keyboard_input() && self.dragging.is_none() {
                self.delete_selected_clips();
            }
            // Ctrl+D duplicates the selected placement right after itself
            // (a piano roll's own Ctrl+D acts on its notes in its window).
            let duplicate_pressed =
                ctx.input(|i| i.focused && i.modifiers.command && i.key_pressed(egui::Key::D));
            if duplicate_pressed && !ctx.wants_keyboard_input() && self.dragging.is_none() {
                self.duplicate_selected_clip();
            }
            // Ctrl+C / X / V: the clip clipboard, main window only (a piano
            // roll's own Ctrl+C/V act on its notes in its window).
            let clipboard_key = |key| {
                ctx.input(|i| i.focused && i.modifiers.command && i.key_pressed(key))
            };
            let (copy, cut, paste) = (
                clipboard_key(egui::Key::C),
                clipboard_key(egui::Key::X),
                clipboard_key(egui::Key::V),
            );
            if (copy || cut || paste) && !ctx.wants_keyboard_input() && self.dragging.is_none() {
                if copy {
                    self.copy_selected_clips();
                } else if cut {
                    self.cut_selected_clips();
                } else {
                    let (pasted, skipped) = self.paste_clips_at_playhead();
                    if skipped > 0 {
                        self.status_message = Some(format!(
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
                0.5,
                &mut self.tracks_visible_bars,
                &mut self.tracks_scroll_beats,
            );
            apply_timeline_pan(
                ctx,
                timeline_area,
                total_bars,
                beats_per_bar,
                self.tracks_visible_bars,
                &mut self.tracks_scroll_beats,
            );
            let total_beats_val = total_bars * beats_per_bar;
            let visible_beats_val = self.tracks_visible_bars * beats_per_bar;
            self.tracks_scroll_beats = self
                .tracks_scroll_beats
                .clamp(0.0, (total_beats_val - visible_beats_val).max(0.0));
            let view = TimelineView::new(
                self.tracks_visible_bars,
                self.tracks_scroll_beats,
                beats_per_bar,
            );

            let mut actions = TracksPaneActions::default();
            let group_menus = self.group_menus();
            let fold_members: std::collections::HashMap<u64, usize> = self
                .tracks
                .iter()
                // A Group's members, another track's Linked Automation Tracks.
                .filter(|t| t.kind == crate::TrackKind::Group || t.kind.links_children())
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
            // Field borrows (not `self.clip_libraries()`), so it can live
            // through the `self.tracks.iter_mut()` row loop below.
            let eraser_stroke = self.eraser_stroke;
            let eraser_click = self.eraser_stroke_is_click();
            let eraser_first_frame = self.eraser_stroke_is_first();
            let libs = ClipLibraries {
                midi: &self.midi_library,
                sample: &self.sample_library,
                automation: &self.automation_library,
                beats_per_bar: beats_per_bar_val,
                tempo_bpm: self.tempo_bpm,
            };

            // A drag of one placement of a selected set, for the rows' shadows.
            let set_drag_plan = match &self.dragging {
                Some(DragPayload::Instance {
                    kind,
                    source_track_idx,
                    instance_id,
                    grab_offset_beats,
                }) => self.dragged_clip_set(
                    *kind,
                    *source_track_idx,
                    *instance_id,
                    *grab_offset_beats,
                ),
                _ => None,
            };
            // The dragged instance's length, looked up before the row loop so
            // every row can draw an accurate landing preview.
            let dragging_clip_len: Option<f32> = match &self.dragging {
                // The set's shadows replace the single landing preview.
                _ if set_drag_plan.is_some() => None,
                Some(DragPayload::Instance {
                    kind: ClipKind::Midi,
                    source_track_idx,
                    instance_id,
                    ..
                }) => self
                    .tracks
                    .get(*source_track_idx)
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
                    source_track_idx,
                    instance_id,
                    ..
                }) => self
                    .tracks
                    .get(*source_track_idx)
                    .and_then(|c| {
                        c.sample_instances
                            .iter()
                            .find(|inst| inst.id == *instance_id)
                    })
                    .map(|inst| inst.length_beats(&self.sample_library, self.tempo_bpm)),
                Some(DragPayload::Instance {
                    kind: ClipKind::Automation,
                    source_track_idx,
                    instance_id,
                    ..
                }) => self
                    .tracks
                    .get(*source_track_idx)
                    .and_then(|c| {
                        c.automation_instances
                            .iter()
                            .find(|inst| inst.id == *instance_id)
                    })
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
            // Every automatable parameter for an automation track's "connect"
            // picker, computed before the row loop borrows `self.tracks`.
            // `master_effects` is `None` only without an audio engine.
            let listed_plugins = self
                .web_catalog
                .prefs
                .visible_plugins(&self.available_plugins);
            let automation_target_params: Vec<parameters::Parameter> = parameters::list_parameters(
                &self.tracks,
                self.audio.as_ref().map(|a| a.master_effects.as_ref()),
            );
            self.automation_target_names = self
                .tracks
                .iter()
                .filter(|t| t.kind == crate::TrackKind::Automation)
                .flat_map(|t| t.automation_targets.iter())
                .filter_map(|id| {
                    let p = automation_target_params.iter().find(|p| p.id == *id)?;
                    Some((*id, p.display_name.clone()))
                })
                .collect();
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

            // A draggable indicator of where the view sits in the song.
            // Reserved as a bottom panel before the scroll area so it's pinned
            // to the pane's floor rather than sitting under the last row.
            const TRACKS_SCROLLBAR_HEIGHT: f32 = 10.0;
            const TRACKS_SCROLLBAR_PADDING: f32 = 3.0;
            let footer_rect = egui::TopBottomPanel::bottom("tracks_scrollbar_panel")
                .exact_height(TRACKS_SCROLLBAR_HEIGHT + TRACKS_SCROLLBAR_PADDING * 2.0)
                .frame(egui::Frame::none())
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
                            self.tracks_visible_bars,
                            &mut self.tracks_scroll_beats,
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
            let select_box = crate::ui::SelectBox::new(ui.id().with("tracks_select_box"));
            // Every drawn row, for the box to find the tracks it spans.
            let mut box_rows: Vec<(u64, egui::Rect)> = Vec::new();
            #[cfg(test)]
            let mut layout_probe = TracksLayoutProbe::default();
            let secondary_band = self.open_play_range_band();
            let scroll_output =
                egui::ScrollArea::vertical()
                    .id_salt("tracks_scroll")
                    .show(ui, |ui| {
                        let visuals = ui.visuals().clone();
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
                            actions.ruler = draw_ruler(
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
                                },
                            );
                            ruler = ruler_rect;
                        });
                        let split_x = ruler.left();
                        header_split_x = Some(split_x);
                        #[cfg(test)]
                        {
                            layout_probe.ruler = ruler;
                        }

                        let bound_input_picks = audio_input_ui::bound_picks(&self.tracks);
                        let automated_strip_knobs = parameters::automated_strip_knobs(&self.tracks);
                        // What each row draws as, from the selection and the
                        // hierarchy; drawing never reads the selection itself.
                        let row_visuals =
                            crate::track_selection::row_visuals(&self.tracks, &self.selection);
                        let midi_lanes = crate::track_hierarchy::midi_lane_ids(&self.tracks);
                        let mut row = RowCtx {
                            midi_lanes: &midi_lanes,
                            will_record_midi: &will_record_midi,
                            midi_takes: &self.midi_takes,
                            view,
                            visuals: &visuals,
                            libs: &libs,
                            selection: &self.selection,
                            row_visuals: &row_visuals,
                            effective_snap,
                            loop_range: self.song_loop.active().map(|r| (r.start(), r.end())),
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
                            header_split_x: split_x,
                            dragging_clip_len,
                            dragging_grab_offset_beats,
                            dragging_is_move,
                            set_drag: set_drag_plan.as_ref().map(|plan| {
                                let cursor_beat = pointer_pos
                                    .map(|p| view.x_to_beat(ruler, p.x))
                                    .unwrap_or(0.0);
                                (plan, plan.delta(cursor_beat, snap_grid, effective_snap))
                            }),
                            mix_rate: self
                                .audio
                                .as_ref()
                                .map_or(crate::clip_mix::FALLBACK_RATE, |a| a.sample_rate),
                            declick_clip_edges: self.declick_clip_edges,
                            provisional_clips: &self.clip_audio.provisional,
                            next_midi_instance_id: self.next_midi_instance_id,
                            next_sample_instance_id: self.next_sample_instance_id,
                            next_automation_instance_id: self.next_automation_instance_id,
                            automation_target_params: &automation_target_params,
                            last_touched_target: last_touched_target.as_ref(),
                            recent_touch_targets: &recent_touch_targets,
                            input_sources: &self.input_sources,
                            automated_strip_knobs: &automated_strip_knobs,
                            bound_input_picks: &bound_input_picks,
                            available_plugins: &listed_plugins,
                            active_takes: &self.active_takes,
                            dragging: &mut self.dragging,
                            loaded_clip: &mut self.loaded_clip,
                            selected_instance: &mut self.clip_selection,
                            track_rename: &mut self.track_rename,
                            track_rename_group: &mut self.track_rename_group,
                            group_menus: &group_menus,
                            fold_members: &fold_members,
                            eraser_stroke,
                            eraser_click,
                            eraser_first_frame,
                            row_height: config.standard_height,
                            layout_config: config,
                            select_box,
                            actions: &mut actions,
                        };
                        // Every row's place comes from the one layout pass the
                        // Mixer reads too (`track_layout`), stacked from just
                        // below the ruler; only rows on screen are drawn.
                        let rows_origin = ui.cursor().min;
                        let rows_width = ui.available_width();
                        let on_screen = ui.clip_rect();
                        // Every drawn-state row, on screen or not: the drop
                        // indicator finds its slots among them.
                        let mut row_rects: Vec<(u64, egui::Rect)> =
                            Vec::with_capacity(self.tracks.len());
                        // Collapsed rows' click bands, `(index, band)`.
                        let mut collapsed_bands: Vec<(usize, egui::Rect)> = Vec::new();
                        for (i, track) in self.tracks.iter_mut().enumerate() {
                            let Some(layout) = self.track_layout.row(i).copied() else {
                                continue;
                            };
                            if !layout.visible() {
                                continue;
                            }
                            let rect = layout.rect(rows_origin, rows_width);
                            row_rects.push((track.id, rect));
                            // A row being renamed stays drawn, so its text
                            // field keeps the focus while scrolled away.
                            if !on_screen.intersects(rect) && !row.track_rename.is(&track.id) {
                                continue;
                            }
                            row.row_height = rect.height();
                            let builder = egui::UiBuilder::new()
                                .id_salt(("track_row", track.id))
                                .max_rect(rect);
                            ui.allocate_new_ui(builder, |ui| {
                                let click = layout.click_rect(rows_origin, rows_width);
                                if layout.state == HeightState::Collapsed {
                                    // The ordinary row at 3 px: no header, and
                                    // a lane that only paints. A click on it
                                    // selects, a second one expands.
                                    row::draw_row_background(ui, i, track, rect, rect, &mut row);
                                    let _lane_rect =
                                        row::draw_collapsed_lane(ui, track, rect, &mut row);
                                    collapsed_bands.push((i, click));
                                    #[cfg(test)]
                                    layout_probe.rows.push((rect, _lane_rect));
                                } else {
                                    row::draw_row_background(ui, i, track, rect, click, &mut row);
                                    let lane_rect =
                                        row::draw_row_content(ui, i, track, rect, &mut row);
                                    #[cfg(test)]
                                    layout_probe.rows.push((rect, lane_rect));
                                    row::draw_row_drop_targets(
                                        ui, i, track.kind, track.id, rect, lane_rect, &mut row,
                                    );
                                    // Last, over the lane and its clips, so
                                    // a hovered button wins its gestures.
                                    if row.selection.contains(track.id) {
                                        row::draw_height_buttons(
                                            ui,
                                            track,
                                            rect,
                                            layout.state,
                                            &mut row,
                                        );
                                    }
                                }
                            });
                        }
                        // What follows the rows starts where the stack ends,
                        // however many of them were drawn.
                        let rows_end = rows_origin.y + self.track_layout.content_height();
                        ui.add_space((rows_end - ui.cursor().min.y).max(0.0));
                        for (i, band) in collapsed_bands {
                            if let Some(track) = self.tracks.get(i) {
                                row::collapsed_row_clicks(ui, i, track, band, &mut row);
                            }
                        }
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
                            self.dragging.as_ref(),
                            &row_rects,
                            (pointer_pos, pointer_released),
                            &config,
                            &mut actions,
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
                            let popup_id = ui.make_persistent_id("add_track_popup");
                            if response.clicked() {
                                ui.memory_mut(|m| m.toggle_popup(popup_id));
                            }
                            picker_popup(ui, popup_id, &response, 160.0, |ui| {
                                // A bare "+ Instrument track"; picking a plugin is the
                                // empty track's name button's job.
                                // not a pill: menu entry
                                if ui.button("+ Instrument track").clicked() {
                                    actions.new_track_slot =
                                        Some(PickedInstrument::EmptyInstrument);
                                }
                                // not a pill: menu entry
                                if ui.button("+ Samples track").clicked() {
                                    actions.new_track_slot = Some(PickedInstrument::Sample);
                                }
                                // not a pill: menu entry
                                if ui.button("+ Recording track").clicked() {
                                    actions.new_track_slot = Some(PickedInstrument::Recording);
                                }
                                // not a pill: menu entry
                                if ui.button("+ Automation track").clicked() {
                                    actions.new_track_slot = Some(PickedInstrument::Automation);
                                }
                                // not a pill: menu entry
                                if ui.button("+ Bus").clicked() {
                                    actions.new_track_slot = Some(PickedInstrument::Bus);
                                }
                                if ui
                                    // not a pill: menu entry
                                    .button("+ Group")
                                    .on_hover_text(
                                        "An empty group; or select tracks and press Ctrl+G",
                                    )
                                    .clicked()
                                {
                                    actions.new_track_slot = Some(PickedInstrument::Group);
                                }
                            });
                        });

                        #[cfg(test)]
                        {
                            layout_probe.add_slot = add_rect;
                        }
                        add_row_rect = Some(add_rect);
                        ruler_rect = ruler;
                        box_rows = row_rects;
                    });
            self.tracks_scroll_y = scroll_output.state.offset.y;
            // After the rows, so no lane's own hover cursor overrides it.
            if matches!(self.dragging, Some(DragPayload::TrackReorder { .. })) {
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if let (Some(split_x), Some(add_rect)) = (header_split_x, add_row_rect) {
                draw_below_tracks_drop_zones(
                    ui,
                    self.dragging.as_ref(),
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
            if let Some(split_x) = header_split_x {
                let lanes_area = egui::Rect::from_min_max(
                    egui::pos2(split_x, scroll_output.inner_rect.top()),
                    egui::pos2(ruler_rect.right(), footer_rect.top()),
                );
                finish_box_select(ctx, select_box, lanes_area, &box_rows, view, &mut actions);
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
                #[cfg(test)]
                {
                    layout_probe.split_x = split_x;
                    layout_probe.separator = separator;
                    layout_probe.footer = footer_rect;
                    ctx.data_mut(|d| {
                        d.insert_temp(egui::Id::new(TracksLayoutProbe::ID), layout_probe)
                    });
                }
            }

            focus_viewport =
                self.apply_tracks_pane_actions(actions, ctx, view, pointer_pos, effective_snap);
        });

        self.draw_clip_rename_popup(ctx);
        self.draw_feedback_confirm(ctx);
        self.draw_delete_confirm(ctx);

        focus_viewport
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
    /// track. Returns whether a rename opened.
    pub(crate) fn rename_selection(&mut self) -> bool {
        if self.browser_active {
            return self.rename_browser_selection();
        }
        if let Some((idx, sel)) = self.selected_clip_instance() {
            let Some(clip) = self.tracks[idx].placed_clip(sel.kind, sel.instance_id) else {
                return false;
            };
            let name = self.clip_libraries().name(clip).unwrap_or_default();
            self.start_clip_rename(clip, name, self.selected_clip_rect);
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
            return false;
        };
        let Some(track) = self.tracks.iter().find(|t| t.id == field_on) else {
            return false;
        };
        self.track_rename.start(track.id, track.name.clone());
        self.track_rename_group = ids;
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
        self.clip_rename.start_selecting_all(clip, name);
        self.clip_rename_anchor = anchor;
    }

    /// The floating rename dialog for `clip_rename` (a placed instance's
    /// rename click or F2 / Ctrl+R, or a Browser sample clip's Rename). A
    /// floating window because neither has a fixed on-screen slot to edit
    /// in and the rename is a library-level operation; for a placement it
    /// sits just above it.
    fn draw_clip_rename_popup(&mut self, ctx: &egui::Context) {
        let Some(&clip_ref) = self.clip_rename.target() else {
            return;
        };
        let popup_id = egui::Id::new("clip_rename_popup");
        // Last frame's measured size; a close estimate on the first.
        let size = egui::AreaState::load(ctx, popup_id)
            .and_then(|state| state.size)
            .unwrap_or(egui::vec2(224.0, 64.0));
        let popup_pos = self
            .clip_rename_anchor
            .map(|anchor| super::widgets::rename_popup_rect(anchor, size, ctx.screen_rect()).min);
        let mut still_open = true;
        let mut window = egui::Window::new("Rename Clip")
            .id(popup_id)
            .collapsible(false)
            .resizable(false)
            .open(&mut still_open);
        if let Some(pos) = popup_pos {
            window = window.fixed_pos(pos);
        }
        window.show(ctx, |ui| {
            let event = self
                .clip_rename
                .show(ui, |ui, edit| ui.add_sized([200.0, 20.0], edit));
            if let RenameEvent::Confirmed(desired) = event {
                let _ = match clip_ref {
                    ClipRef::Midi(id) => self.rename_midi_clip(id, &desired),
                    ClipRef::Sample(id) => self.rename_sample_clip(id, &desired),
                    ClipRef::Automation(id) => self.rename_automation_clip(id, &desired),
                };
                self.clip_rename.finish();
            }
        });
        if !still_open {
            self.clip_rename.finish();
        }
    }
}

/// Regression coverage for lane instance interactions (position/grow/
/// shrink via drag), added alongside the bugs they caught.
#[cfg(test)]
mod row_drop_target_tests {
    use super::*;
    use crate::TrackKind;

    const EVERY_KIND: [TrackKind; 5] = [
        TrackKind::Instrument,
        TrackKind::Bus,
        TrackKind::Sample,
        TrackKind::Recording,
        TrackKind::Automation,
    ];

    fn effect() -> DragPayload {
        DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(
            crate::clap_host::ClapPluginInfo {
                path: "x.clap".into(),
                plugin_id: "x".into(),
                name: "X".into(),
                vendor: String::new(),
                features: vec!["audio-effect".into()],
                ..Default::default()
            },
        )))
    }

    #[test]
    fn the_instrument_picker_lists_only_the_instrument_plugins() {
        let plugin = |name: &str, feature: &str| {
            crate::AnyPluginInfo::from_arc(std::sync::Arc::new(crate::clap_host::ClapPluginInfo {
                path: format!("{name}.clap").into(),
                plugin_id: name.into(),
                name: name.into(),
                vendor: String::new(),
                features: vec![feature.into()],
                ..Default::default()
            }))
        };
        let plugins = vec![
            plugin("Synth A", "instrument"),
            plugin("Reverb", "audio-effect"),
        ];
        let ctx = crate::fonts::context();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                instrument_picker_ui(ui, &plugins, |_| {});
            });
        });
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                texts.push(t.galley.text().to_string());
            }
        }
        assert_eq!(texts, vec!["Synth A".to_string()]);
    }

    /// An instrument plugin loads onto a track's instrument slot, which a
    /// Bus doesn't have; a Group takes it as a new member playing it.
    #[test]
    fn an_instrument_lights_a_group_but_never_a_bus() {
        let instrument = DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(
            crate::clap_host::ClapPluginInfo {
                path: "x.clap".into(),
                plugin_id: "x".into(),
                name: "X".into(),
                vendor: String::new(),
                features: vec!["instrument".into()],
                ..Default::default()
            },
        )));
        for on_lane in [false, true] {
            for kind in [TrackKind::Bus, TrackKind::Automation] {
                assert_eq!(
                    row_drop_target(kind, false, &instrument, on_lane),
                    None,
                    "{kind:?}"
                );
            }
            for kind in [TrackKind::Instrument, TrackKind::Group] {
                assert_eq!(
                    row_drop_target(kind, false, &instrument, on_lane),
                    Some(RowDropTarget::WholeRow),
                    "{kind:?}"
                );
            }
            assert_eq!(
                row_drop_target(TrackKind::Group, false, &effect(), on_lane),
                Some(RowDropTarget::WholeRow),
                "an effect still lands on a Group"
            );
        }
    }

    #[test]
    fn an_effect_lights_every_track_but_automation_on_both_sides() {
        for kind in EVERY_KIND {
            for on_lane in [false, true] {
                let expected = (kind != TrackKind::Automation).then_some(RowDropTarget::WholeRow);
                assert_eq!(
                    row_drop_target(kind, false, &effect(), on_lane),
                    expected,
                    "{kind:?}, lane side {on_lane}"
                );
            }
        }
    }

    #[test]
    fn a_new_generator_is_accepted_exactly_where_a_library_midi_clip_is() {
        let template =
            DragPayload::NewGenerator(crate::midi_generator::GeneratorKind::Schrittmacher);
        let midi = DragPayload::MidiFromLibrary(1);
        let kinds = EVERY_KIND.into_iter().chain([TrackKind::Group]);
        for kind in kinds {
            for accepts_midi in [false, true] {
                for on_lane in [false, true] {
                    assert_eq!(
                        row_drop_target(kind, accepts_midi, &template, on_lane),
                        row_drop_target(kind, accepts_midi, &midi, on_lane),
                        "{kind:?}, midi {accepts_midi}, lane side {on_lane}"
                    );
                }
            }
        }
        for zone in [
            TracksDropZone::EmptyHeaders,
            TracksDropZone::EmptyLanes { beat: 0.0 },
        ] {
            assert_eq!(
                below_tracks_drop(zone, &template),
                below_tracks_drop(zone, &midi)
            );
        }
    }

    #[test]
    fn an_automation_track_takes_only_automation_clips() {
        let a = TrackKind::Automation;
        assert_eq!(
            row_drop_target(a, false, &DragPayload::AutomationFromLibrary(1), true),
            Some(RowDropTarget::Lane)
        );
        assert_eq!(
            row_drop_target(a, false, &DragPayload::AutomationFromLibrary(1), false),
            None
        );
        for on_lane in [false, true] {
            assert_eq!(
                row_drop_target(a, false, &DragPayload::Wav("a.wav".into()), on_lane),
                None
            );
            assert_eq!(
                row_drop_target(a, false, &DragPayload::MidiFromLibrary(1), on_lane),
                None
            );
        }
    }

    #[test]
    fn clips_land_on_their_own_kind_of_lane_only() {
        let midi = DragPayload::MidiFromLibrary(1);
        assert_eq!(
            row_drop_target(TrackKind::Instrument, true, &midi, true),
            Some(RowDropTarget::Lane)
        );
        assert_eq!(
            row_drop_target(TrackKind::Instrument, true, &midi, false),
            None
        );
        assert_eq!(row_drop_target(TrackKind::Sample, false, &midi, true), None);
        let sample = DragPayload::Instance {
            kind: ClipKind::Sample,
            source_track_idx: 0,
            instance_id: 1,
            grab_offset_beats: 0.0,
        };
        assert_eq!(
            row_drop_target(TrackKind::Recording, false, &sample, true),
            Some(RowDropTarget::Lane)
        );
        assert_eq!(row_drop_target(TrackKind::Bus, false, &sample, true), None);
    }

    #[test]
    fn a_group_takes_a_midi_clip_only_while_it_holds_an_instrument() {
        let midi = DragPayload::MidiFromLibrary(1);
        assert_eq!(
            row_drop_target(TrackKind::Group, true, &midi, true),
            Some(RowDropTarget::Lane)
        );
        assert_eq!(row_drop_target(TrackKind::Group, true, &midi, false), None);
        assert_eq!(row_drop_target(TrackKind::Group, false, &midi, true), None);
        assert_eq!(row_drop_target(TrackKind::Bus, false, &midi, true), None);
    }

    #[test]
    fn a_browser_sample_lands_only_on_a_samples_or_recording_lane() {
        let wav = DragPayload::Wav("a.wav".into());
        for kind in [TrackKind::Sample, TrackKind::Recording] {
            assert_eq!(
                row_drop_target(kind, false, &wav, true),
                Some(RowDropTarget::Lane)
            );
            assert_eq!(row_drop_target(kind, false, &wav, false), None);
        }
        for kind in [
            TrackKind::Instrument,
            TrackKind::Automation,
            TrackKind::Bus,
            TrackKind::Group,
        ] {
            for on_lane in [false, true] {
                assert_eq!(row_drop_target(kind, true, &wav, on_lane), None, "{kind:?}");
            }
        }
    }
}

#[cfg(test)]
mod crossfade_drawing_tests {
    use super::*;
    use crate::clip_mix::{resolve_clips, ClipFade, ClipInput, CrossfadeLaw, MixSettings};

    fn pair(top_start: f64) -> Vec<crate::clip_mix::ResolvedClip> {
        let input = |id, start_beat, length_beats| ClipInput {
            id,
            start_beat,
            length_beats,
            trim_beats: 0.0,
            source_secs: 100.0,
            fade_in: ClipFade::default(),
            fade_out: ClipFade::default(),
            gain_db: 0.0,
        };
        resolve_clips(
            &[input(1, 0.0, 8.0), input(2, top_start, 8.0)],
            &MixSettings {
                tempo_bpm: 120.0,
                rate: 44_100,
                declick: true,
            },
        )
    }

    #[test]
    fn a_partial_overlap_draws_the_lower_clips_complement_over_the_top_clips_fade_in() {
        let r = pair(4.0);
        let curves = crossfade_complements(&r[0], &r);
        assert_eq!(curves.len(), 1, "one crossfade: {curves:?}");
        let curve = &curves[0];
        assert_eq!(r[1].fade_in_law, Some(CrossfadeLaw::EqualPower));
        // From full level where the clip above starts to silence where it has settled.
        assert!((curve[0].0 - 4.0).abs() < 1e-6 && (curve[0].1 - 1.0).abs() < 1e-4);
        let last = curve.last().unwrap();
        assert!((last.0 - 8.0).abs() < 1e-6 && last.1 < 1e-3, "{last:?}");
        assert!(curve.windows(2).all(|w| w[1].1 <= w[0].1 + 1e-6), "falls");
        // The clip above has nothing below its fade-out edge.
        assert!(crossfade_complements(&r[1], &r).is_empty());
    }

    #[test]
    fn clips_that_do_not_overlap_draw_no_complement() {
        let r = pair(9.0);
        assert!(crossfade_complements(&r[0], &r).is_empty());
    }
}

#[cfg(test)]
mod timeline_span_tests {
    use super::*;

    #[test]
    fn the_tracks_pane_scrolls_nine_bars_past_the_song() {
        // An empty song keeps the fixed span plus overscroll.
        assert_eq!(tracks_timeline_bars(1.0, 8.0), 12.0);
        // A 6-bar song inside the fixed span still gets 9 bars past it.
        assert_eq!(tracks_timeline_bars(6.0, 8.0), 15.0);
        // A long song: 9 bars past its end.
        assert_eq!(tracks_timeline_bars(40.0, 40.0), 49.0);
    }
}

#[cfg(test)]
mod midi_instance_drag_tests {
    use super::*;
    use crate::clip_placement::PlacementLength;
    use crate::MidiClipInstance;

    fn test_view_and_rect() -> (TimelineView, egui::Rect) {
        // 100 beats across 1000px: 1 beat == 10px, scrolled to 0.
        (
            TimelineView::new(100.0, 0.0, 1.0),
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0)),
        )
    }

    fn instance_at(
        id: u64,
        midi_id: u64,
        start_beat: f32,
        length: Option<f32>,
    ) -> MidiClipInstance {
        MidiClipInstance {
            id,
            midi_id,
            placement: crate::clip_placement::Placement {
                start_beat,
                trim_start: 0.0,
                length: match length {
                    Some(v) => PlacementLength::Pinned(v),
                    None => PlacementLength::FollowsClip,
                },
            },
        }
    }

    // hit_test_instance_edges: an exclusive `beat < end` pre-filter once
    // made the exact right edge unreachable.

    #[test]
    fn hit_test_finds_right_edge_exactly_at_the_boundary_pixel() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        // Instance spans beats [2, 6) -> pixels [20, 60).
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_edges(
            &instances,
            |inst| inst.effective_length(&midi_library, 4.0),
            view,
            rect,
            egui::pos2(60.0, 20.0),
        );
        assert!(
            matches!(hit, Some(InstanceHit::RightEdge(1))),
            "expected RightEdge exactly at the boundary pixel, got {:?}",
            hit.is_some()
        );
    }

    #[test]
    fn hit_test_finds_left_edge_exactly_at_the_boundary_pixel() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_edges(
            &instances,
            |inst| inst.effective_length(&midi_library, 4.0),
            view,
            rect,
            egui::pos2(20.0, 20.0),
        );
        assert!(matches!(hit, Some(InstanceHit::LeftEdge(1))));
    }

    #[test]
    fn hit_test_finds_body_between_the_edges() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_edges(
            &instances,
            |inst| inst.effective_length(&midi_library, 4.0),
            view,
            rect,
            egui::pos2(40.0, 20.0),
        );
        assert!(matches!(hit, Some(InstanceHit::Body(1))));
    }

    #[test]
    fn edge_zones_are_capped_and_proportional() {
        // A wide item: 4px zones at each end, the rest is body.
        assert_eq!(edge_grab_inside(0.0, 100.0, 96.5), Some(EdgeGrab::Right));
        assert_eq!(edge_grab_inside(0.0, 100.0, 95.0), Some(EdgeGrab::Body));
        assert_eq!(edge_grab_inside(0.0, 100.0, 3.5), Some(EdgeGrab::Left));
        assert_eq!(edge_grab_inside(0.0, 100.0, 5.0), Some(EdgeGrab::Body));
        // 15px: zones shrink to 20 % (3px), leaving 9px of body.
        assert_eq!(edge_grab_inside(0.0, 15.0, 11.5), Some(EdgeGrab::Body));
        assert_eq!(edge_grab_inside(0.0, 15.0, 12.5), Some(EdgeGrab::Right));
        assert_eq!(edge_grab_inside(0.0, 15.0, 2.5), Some(EdgeGrab::Left));
        assert_eq!(edge_grab_inside(0.0, 15.0, 7.5), Some(EdgeGrab::Body));
        // Outside the item: not the inside classifier's business.
        assert_eq!(edge_grab_inside(0.0, 15.0, 15.5), None);
        assert_eq!(edge_grab_inside(0.0, 15.0, -0.5), None);
    }

    #[test]
    fn a_narrow_item_is_body_except_its_last_pixels() {
        // 8px: no left zone at all, a 1.6px right zone.
        assert_eq!(edge_grab_inside(0.0, 8.0, 0.0), Some(EdgeGrab::Body));
        assert_eq!(edge_grab_inside(0.0, 8.0, 6.0), Some(EdgeGrab::Body));
        assert_eq!(edge_grab_inside(0.0, 8.0, 7.0), Some(EdgeGrab::Right));
        // Grabbable from just outside its end, never from before its start.
        assert_eq!(edge_grab_outside(0.0, 8.0, 9.5), Some(EdgeGrab::Right));
        assert_eq!(edge_grab_outside(0.0, 8.0, -1.0), None);
        assert_eq!(edge_grab_outside(0.0, 8.0, 10.5), None);
        // A normal item's left edge is reachable from just outside too.
        assert_eq!(edge_grab_outside(20.0, 60.0, 18.5), Some(EdgeGrab::Left));
    }

    #[test]
    fn a_short_clip_is_mostly_grabbable_as_a_whole() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        // Beats [2, 3) -> pixels [20, 30): only 10px wide.
        let instances = vec![instance_at(1, 100, 2.0, Some(1.0))];
        let natural = |inst: &MidiClipInstance| inst.effective_length(&midi_library, 4.0);
        let body = (20..=27)
            .filter(|x| {
                matches!(
                    hit_test_edges(&instances, natural, view, rect, egui::pos2(*x as f32, 20.0)),
                    Some(InstanceHit::Body(1))
                )
            })
            .count();
        assert_eq!(body, 8, "every pixel but the last two moves the clip");
        assert!(matches!(
            hit_test_edges(&instances, natural, view, rect, egui::pos2(29.0, 20.0)),
            Some(InstanceHit::RightEdge(1))
        ));
    }

    /// A press on the neighbour's body just past a clip's end moves the
    /// neighbour: the outside margin never beats a real body.
    #[test]
    fn a_body_under_the_pointer_beats_a_neighbours_outside_edge_margin() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        // [0, 40) and [40, 80) abut at pixel 40; the later one is on top.
        let instances = vec![
            instance_at(1, 100, 0.0, Some(4.0)),
            instance_at(2, 100, 4.0, Some(4.0)),
        ];
        let natural = |inst: &MidiClipInstance| inst.effective_length(&midi_library, 4.0);
        let hit = hit_test_edges(&instances, natural, view, rect, egui::pos2(45.0, 20.0));
        assert!(matches!(hit, Some(InstanceHit::Body(2))), "{hit:?}");
        let hit = hit_test_edges(&instances, natural, view, rect, egui::pos2(37.0, 20.0));
        assert!(matches!(hit, Some(InstanceHit::RightEdge(1))), "{hit:?}");
    }

    #[test]
    fn hit_test_finds_nothing_in_the_gap_between_instances() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        let instances = vec![
            instance_at(1, 100, 0.0, Some(2.0)),
            instance_at(2, 100, 5.0, Some(2.0)),
        ];
        // Gap is beats [2, 5) -> pixels [20, 50); well clear of both
        // instances' own edge tolerance.
        let hit = hit_test_edges(
            &instances,
            |inst| inst.effective_length(&midi_library, 4.0),
            view,
            rect,
            egui::pos2(35.0, 20.0),
        );
        assert!(hit.is_none());
    }

    /// Two overlapping instances: the one drawn on top (later in the
    /// list) is the one a click or edge grab lands on, so a clip placed
    /// over another's extended tail still opens and trims itself.
    #[test]
    fn overlapping_instances_resolve_to_the_one_drawn_on_top() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        // First spans [0, 8), second [4, 8) on top of its tail.
        let instances = vec![
            instance_at(1, 100, 0.0, Some(8.0)),
            instance_at(2, 100, 4.0, Some(4.0)),
        ];
        let natural = |inst: &MidiClipInstance| inst.effective_length(&midi_library, 4.0);
        assert_eq!(hit_test_body(&instances, 6.0, natural), Some(2));
        assert_eq!(hit_test_body(&instances, 2.0, natural), Some(1));
        let hit = hit_test_edges(&instances, natural, view, rect, egui::pos2(60.0, 20.0));
        assert!(matches!(hit, Some(InstanceHit::Body(2))), "{hit:?}");
        let hit = hit_test_edges(&instances, natural, view, rect, egui::pos2(40.0, 20.0));
        assert!(matches!(hit, Some(InstanceHit::LeftEdge(2))), "{hit:?}");
    }

    // effective_length: grow while adding notes, stop the instant the
    // user shortens it.

    #[test]
    fn unpinned_instance_tracks_the_clips_current_length() {
        let mut clip = crate::midi_clip::MidiClip::new(100, "Test".to_string());
        let midi_library = vec![clip.clone()];
        let inst = instance_at(1, 100, 0.0, None);
        assert_eq!(
            inst.effective_length(&midi_library, 4.0),
            4.0,
            "empty clip should report one bar"
        );

        clip.notes.push(crate::midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 9.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        let midi_library = vec![clip];
        assert_eq!(
            inst.effective_length(&midi_library, 4.0),
            12.0,
            "an unpinned instance should grow to the clip's new content length"
        );
    }

    #[test]
    fn pinned_instance_ignores_further_clip_growth() {
        let mut clip = crate::midi_clip::MidiClip::new(100, "Test".to_string());
        clip.notes.push(crate::midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 2.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        let inst = instance_at(1, 100, 0.0, Some(3.0));
        let midi_library = vec![clip.clone()];
        assert_eq!(
            inst.effective_length(&midi_library, 4.0),
            3.0,
            "a pinned instance should report exactly the pinned length"
        );

        clip.notes.push(crate::midi_clip::MidiNote {
            id: 2,
            note: 60,
            start_beat: 0.0,
            length_beats: 20.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        let midi_library = vec![clip];
        assert_eq!(
            inst.effective_length(&midi_library, 4.0),
            3.0,
            "growing the clip's own content must not move a pinned instance's length"
        );
    }
}

#[cfg(test)]
mod mute_solo_vertical_centering_tests {
    use super::*;

    const ROW_HEIGHT: f32 = crate::settings::TrackLayoutConfig::DEFAULT.standard_height;

    /// The Mute/Solo block used to sit in `ui.scope`, which paints
    /// top-anchored in the full row height; this checks it ends up
    /// centered in a 38px row.
    #[test]
    fn mute_solo_block_is_vertically_centered_in_its_row() {
        const MUTE_BTN_HEIGHT: f32 = 15.0;
        const SOLO_BTN_HEIGHT: f32 = KNOB_SIZE - MUTE_BTN_HEIGHT - 1.0;

        let ctx = crate::fonts::context();
        let mut row_top = 0.0_f32;
        let mut block_top = 0.0_f32;
        let mut block_bottom = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(200.0);
                let row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                    // A stand-in "knob" the same height as everything
                    // else in the row, to prove the row itself is 38px.
                    ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());

                    ui.allocate_ui_with_layout(
                        egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.spacing_mut().interact_size = egui::Vec2::ZERO;
                            ui.spacing_mut().button_padding = egui::Vec2::ZERO;
                            ui.vertical(|ui| {
                                let r1 = ui.add_sized(
                                    [MUTE_COL_WIDTH, MUTE_BTN_HEIGHT],
                                    egui::Button::new("M"),
                                );
                                let r2 = ui.add_sized(
                                    [MUTE_COL_WIDTH, SOLO_BTN_HEIGHT],
                                    egui::Button::new("S"),
                                );
                                block_top = r1.rect.top();
                                block_bottom = r2.rect.bottom();
                            });
                        },
                    );
                });
                row_top = row_rect.top();
            });
        });
        let top_gap = block_top - row_top;
        let bottom_gap = (row_top + ROW_HEIGHT) - block_bottom;
        // A couple of px of rounding is fine; the bug was top_gap == 0.
        assert!((top_gap - bottom_gap).abs() <= 3.0, "expected the Mute/Solo block roughly centered in the row, got top_gap={top_gap} bottom_gap={bottom_gap}");
        assert!(top_gap > 1.0, "expected some slack above the block in a 38px row for a ~28-30px block, got top_gap={top_gap} (block flush against the row's top edge — the original bug)");
    }
}

#[cfg(test)]
mod track_color_coding_tests {
    use super::*;
    use crate::InstrumentKind;

    /// Only an Instrument track with an instrument loaded gets a
    /// name-derived hue; everything else is neutral grey.
    #[test]
    fn only_a_loaded_instrument_track_gets_its_own_color() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx, None, None);

        let loaded_idx = app.add_track(InstrumentKind::TriadicSynth);
        let empty_idx = app.add_empty_instrument_track();
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let sample_idx = app.add_track(InstrumentKind::Sample);
        let automation_idx = app.add_automation_track();

        assert!(app.tracks[loaded_idx].has_own_color());
        assert_ne!(track_color(&app.tracks[loaded_idx]), NEUTRAL_TRACK_COLOR);

        for idx in [empty_idx, bus_idx, sample_idx, automation_idx] {
            assert!(
                !app.tracks[idx].has_own_color(),
                "track {idx} (kind {:?}) should not have its own color",
                app.tracks[idx].kind
            );
            assert_eq!(
                track_color(&app.tracks[idx]),
                NEUTRAL_TRACK_COLOR,
                "track {idx} (kind {:?}) should be the neutral grey",
                app.tracks[idx].kind
            );
        }
    }

    /// Two loaded Instrument tracks sharing a name share a color.
    #[test]
    fn two_loaded_instrument_tracks_with_the_same_name_share_a_color() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::TriadicSynth);
        let b = app.add_track(InstrumentKind::TriadicSynth);
        app.tracks[a].name = "Vital".to_string();
        app.tracks[b].name = "Vital".to_string();
        assert_eq!(track_color(&app.tracks[a]), track_color(&app.tracks[b]));
    }
}

#[cfg(test)]
mod armed_pulse_tests {
    use super::*;

    /// The three arm/record/play tiers: once per bar while merely armed,
    /// twice per bar once the DAW's Record button is also on, and once
    /// per beat (whatever the time signature) once the transport is
    /// actually playing too.
    #[test]
    fn armed_pulse_period_reflects_all_three_tiers() {
        assert_eq!(armed_pulse_period_beats(false, false, 4.0), 4.0);
        // Playing alone, with the DAW record button off, is still just
        // "armed" for pulse-rate purposes -- the literal three-tier rule
        // gates the fast/aligned tiers on the record button, not on
        // `playing` by itself.
        assert_eq!(armed_pulse_period_beats(false, true, 4.0), 4.0);
        assert_eq!(armed_pulse_period_beats(true, false, 4.0), 2.0);
        assert_eq!(armed_pulse_period_beats(true, true, 4.0), 1.0);
        // Beat-aligned means exactly one beat regardless of the time
        // signature's own beat count.
        assert_eq!(armed_pulse_period_beats(true, true, 3.0), 1.0);
    }

    /// Full tint at the start of every bar, fading to black by its end,
    /// then snapping bright again at the next bar -- the sawtooth math
    /// itself, independent of playing/stopped or whether it actually gets
    /// drawn (see `row_background_tests` for that part). Once per bar,
    /// not once per beat: a per-beat pulse read as too busy at any real
    /// tempo.
    #[test]
    fn pulses_once_per_bar_while_playing() {
        // 4/4: a bar is 4 beats.
        assert_eq!(armed_pulse_fraction(true, 0.0, 0.0, 120.0, 4.0), 1.0);
        assert!((armed_pulse_fraction(true, 2.0, 0.0, 120.0, 4.0) - 0.5).abs() < 1e-6);
        assert!(
            armed_pulse_fraction(true, 3.99, 0.0, 120.0, 4.0) < 0.01,
            "expected the fade to be nearly black just before the next bar"
        );
        // Wrapping to a new bar snaps back to full tint, same as beat 0.
        assert_eq!(
            armed_pulse_fraction(true, 12.0, 0.0, 120.0, 4.0),
            armed_pulse_fraction(true, 0.0, 0.0, 120.0, 4.0)
        );
        // Partway through the *second* bar (not a fresh reset at beat 4).
        assert!((armed_pulse_fraction(true, 4.0, 0.0, 120.0, 4.0) - 1.0).abs() < 1e-6);
        assert!((armed_pulse_fraction(true, 5.0, 0.0, 120.0, 4.0) - 0.75).abs() < 1e-6);
    }

    /// A 3/4 bar is 3 beats, not 4 -- the pulse must follow the actual
    /// time signature, not a hardcoded bar length.
    #[test]
    fn pulse_period_follows_the_real_time_signature() {
        assert!((armed_pulse_fraction(true, 1.5, 0.0, 120.0, 3.0) - 0.5).abs() < 1e-6);
        assert_eq!(
            armed_pulse_fraction(true, 3.0, 0.0, 120.0, 3.0),
            armed_pulse_fraction(true, 0.0, 0.0, 120.0, 3.0)
        );
    }

    /// While stopped, the pulse still runs off wall-clock UI time scaled
    /// by tempo, so an armed track visibly waits instead of freezing.
    #[test]
    fn pulses_from_ui_time_while_stopped() {
        // At 120 BPM, one beat is 0.5s, so a 4-beat bar is 2s; 1s in is
        // exactly half a bar.
        assert!((armed_pulse_fraction(false, 0.0, 1.0, 120.0, 4.0) - 0.5).abs() < 1e-6);
    }
}

#[cfg(test)]
mod midi_take_visual_tests {
    use super::*;
    use crate::midi_take::MidiTake;
    use crate::InstrumentKind;

    fn app_with_instrument() -> (SlimphonicApp, usize) {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        app.select_track(idx);
        (app, idx)
    }

    #[test]
    fn pulse_shows_for_a_track_that_will_record_midi_stopped_or_playing() {
        let (mut app, idx) = app_with_instrument();
        let id = app.tracks[idx].id;
        let other = app.add_track(InstrumentKind::Sampler);
        app.select_track(idx);
        let other_id = app.tracks[other].id;
        assert!(app.will_record_midi_lanes().is_empty(), "Record is off");
        app.recording = true;
        for playing in [false, true] {
            app.playing = playing;
            let lanes = app.will_record_midi_lanes();
            assert!(lanes.contains(&id));
            assert!(!lanes.contains(&other_id), "an unfocused track stays still");
        }
        app.midi_takes
            .insert(id, MidiTake::start(id, 0.0, 0.0, std::iter::empty()));
        assert!(!app.will_record_midi_lanes().contains(&id), "a take runs");
        app.midi_takes.clear();
        app.recording = false;
        app.midi_record_now.insert(other_id);
        let lanes = app.will_record_midi_lanes();
        assert!(lanes.contains(&other_id) && !lanes.contains(&id));
    }

    #[test]
    fn growing_box_is_drawn_for_a_midi_take() {
        let view = TimelineView::new(16.0, 0.0, 4.0);
        let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 40.0));
        let mut take = MidiTake::start(1, 8.0, 8.0, std::iter::empty());
        let end = row::midi_take_end_beat(&take, 11.0);
        let rect = row::take_box_rect(view, lane, take.start_bar_beat, end);
        assert!((rect.left() - view.beat_to_x(lane, 8.0)).abs() < 1e-3);
        assert!((rect.right() - view.beat_to_x(lane, 11.0)).abs() < 1e-3);
        take.wrapped = true;
        take.range = Some((8.0, 12.0));
        assert_eq!(row::midi_take_end_beat(&take, 9.0), 12.0);
    }

    #[test]
    fn note_silhouette_is_shared_by_clip_and_take() {
        let view = TimelineView::new(16.0, 0.0, 4.0);
        let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 40.0));
        let note = |n, s| crate::audio::PlacedMidiNote {
            note: n,
            start_beat: s,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        };
        let notes = [note(60, 0.0), note(72, 1.0)];
        let rects = note_silhouette_rects(view, lane, lane, &notes, (60, 72));
        assert_eq!(rects.len(), 2);
        assert!(
            rects[1].center().y < rects[0].center().y,
            "higher pitch sits higher"
        );
        assert!(note_silhouette_rects(view, lane, lane, &[], (60, 72)).is_empty());
    }

    #[test]
    fn a_notes_silhouette_y_is_the_same_for_the_full_clip_and_a_trimmed_window() {
        let view = TimelineView::new(16.0, 0.0, 4.0);
        let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 40.0));
        let note = |n, s| crate::audio::PlacedMidiNote {
            note: n,
            start_beat: s,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        };
        let range = (48, 72);
        let full = note_silhouette_rects(view, lane, lane, &[note(48, 0.0), note(72, 1.0)], range);
        let top_half = note_silhouette_rects(view, lane, lane, &[note(72, 1.0)], range);
        assert_eq!(top_half.len(), 1);
        assert_eq!(top_half[0].center().y, full[1].center().y);
    }

    #[test]
    fn a_clip_spanning_three_semitones_draws_in_the_lower_quarter_of_the_silhouette() {
        let mut clip = crate::midi_clip::MidiClip::new(1, "Test".to_string());
        for (i, n) in [60u8, 62, 63].into_iter().enumerate() {
            clip.notes.push(crate::midi_clip::MidiNote {
                id: i as u64 + 1,
                note: n,
                start_beat: i as f32,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            });
        }
        let range = library_silhouette_range(&clip).unwrap();
        assert_eq!(range, (60, 72));
        let view = TimelineView::new(16.0, 0.0, 4.0);
        let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 40.0));
        let notes: Vec<_> = clip
            .notes
            .iter()
            .map(|n| crate::audio::PlacedMidiNote {
                note: n.note,
                start_beat: n.start_beat,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: 64,
                expressions: Default::default(),
            })
            .collect();
        let rects = note_silhouette_rects(view, lane, lane, &notes, range);
        // The drawable band is the lane less 3 px of padding top and bottom.
        let quarter_line = lane.bottom() - 3.0 - (lane.height() - 6.0) / 4.0;
        assert!(rects.iter().all(|r| r.center().y >= quarter_line - 0.01));
    }
}

#[cfg(test)]
mod row_background_tests {
    use super::*;
    use crate::{ArmState, AudioInputBinding, InstrumentKind};

    /// The bug: arming a track normally also selects it (the input
    /// dialog only opens once selected), so a row-paint that let
    /// "selected" override "armed and pulsing" made the pulse invisible
    /// on exactly the track a user just armed. `armed_not_recording`
    /// (the condition `update`'s row loop gates the pulse on) must stay
    /// true regardless of selection.
    #[test]
    fn armed_audio_track_still_pulses() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Recording);
        app.tracks[idx].audio_input = Some(AudioInputBinding {
            source_id: "s".to_string(),
            source_channels: 2,
            channels: crate::audio_input::InputChannels::Stereo(0, 1),
            display_name: "Test".to_string(),
            arm: ArmState::ArmedForPlay,
        });
        app.select_track(idx);

        let track = &app.tracks[idx];
        let armed_not_recording = row::audio_will_record(track, &app.active_takes);
        assert!(app.focus_track_idx() == Some(idx));
        assert!(
            armed_not_recording,
            "an armed, non-recording track must still pulse even while selected"
        );
    }
}

/// Coverage for the lane's own automation-editing plumbing (`plans/
/// 20260919.WaveformLodAndInlineAutomation.md` Part B): coordinate
/// round-trips for `AutomationLaneMap`, and the priority-ordering/
/// routing decisions that are this file's own responsibility rather than
/// `ui/automation_ui.rs`'s domain rules (already covered by that module's
/// own tests for `classify_automation_press`, `interior_point_near`,
/// `delete_point` and `should_add_point_on_double_click`).
#[cfg(test)]
mod automation_lane_tests {
    use super::*;
    use crate::automation::{AutomationLibraryClip, AutomationPoint};

    fn map() -> AutomationLaneMap {
        AutomationLaneMap::new(
            egui::Rect::from_min_size(egui::pos2(100.0, 10.0), egui::vec2(200.0, 40.0)),
            2.0,
            8.0,
        )
    }

    #[test]
    fn beat_to_x_and_x_to_beat_round_trip() {
        let map = map();
        for t in [2.0, 4.0, 6.0, 10.0] {
            let x = map.beat_to_x(t);
            assert!(
                (map.x_to_beat(x) - t).abs() < 1e-3,
                "time {t} round-tripped to x {x}"
            );
        }
    }

    #[test]
    fn value_to_y_and_y_to_value_round_trip() {
        let map = map();
        for v in [0.0, 25.0, 50.0, 100.0] {
            let y = map.value_to_y(v);
            assert!(
                (map.y_to_value(y) - v).abs() < 1e-3,
                "value {v} round-tripped to y {y}"
            );
        }
    }

    #[test]
    fn window_is_the_trim_start_through_the_effective_length() {
        assert_eq!(map().window(), (2.0, 10.0));
    }

    /// `map()` above uses a 40px-tall rect, matching a Standard Tracks-pane
    /// row (38 px). The piano roll's own clip-bound automation
    /// lane (`piano_roll.rs`) hands this same map a much taller rect
    /// (`AUTOMATION_LANE_HEIGHT` = 200.0) -- confirming the round-trips
    /// still hold there, not just at row height, is the concrete proof
    /// that `AutomationLaneMap` is genuinely height-agnostic rather than
    /// merely reviewed-and-assumed to be.
    fn tall_map() -> AutomationLaneMap {
        AutomationLaneMap::new(
            egui::Rect::from_min_size(egui::pos2(100.0, 10.0), egui::vec2(200.0, 200.0)),
            2.0,
            8.0,
        )
    }

    #[test]
    fn beat_to_x_and_x_to_beat_round_trip_at_piano_roll_lane_height() {
        let map = tall_map();
        for t in [2.0, 4.0, 6.0, 10.0] {
            let x = map.beat_to_x(t);
            assert!(
                (map.x_to_beat(x) - t).abs() < 1e-3,
                "time {t} round-tripped to x {x}"
            );
        }
    }

    #[test]
    fn value_to_y_and_y_to_value_round_trip_at_piano_roll_lane_height() {
        let map = tall_map();
        for v in [0.0, 25.0, 50.0, 100.0] {
            let y = map.value_to_y(v);
            assert!(
                (map.y_to_value(y) - v).abs() < 1e-3,
                "value {v} round-tripped to y {y}"
            );
        }
        // The whole point of the taller rect: two distinct values must
        // land on two distinct, well-separated pixels rather than
        // collapsing toward each other the way a fixed-offset mapping
        // (one not actually driven by `clip_rect.height()`) would.
        let y_low = map.value_to_y(10.0);
        let y_high = map.value_to_y(90.0);
        assert!(
            (y_high - y_low).abs() > 100.0,
            "a 200px-tall lane should resolve values far more precisely \
             than a 40px row: got y_low={y_low}, y_high={y_high}"
        );
    }

    #[test]
    fn usable_height_scales_with_the_rect_not_a_fixed_row_constant() {
        assert!((map().usable_height() - 36.0).abs() < 1e-3);
        assert!((tall_map().usable_height() - 196.0).abs() < 1e-3);
    }

    fn point(id: u64, time_beats: f32, value: f32) -> AutomationPoint {
        AutomationPoint {
            id,
            time_beats,
            value,
            tension: 0.0,
        }
    }

    /// An interior point mapped just outside `LANE_POINT_HIT_RADIUS` but
    /// still within the clip's right edge zone: the point check
    /// (priority 1) must miss it, leaving the edge (priority 2) to win
    /// (`LANE_POINT_HIT_RADIUS` = 3.0 is narrower than `EDGE_GRAB_MAX_PX`
    /// = 4.0).
    #[test]
    fn an_interior_dot_just_shy_of_its_own_radius_loses_to_the_edge_zone() {
        let view = TimelineView::new(100.0, 0.0, 1.0);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
        // Instance spans beats [0, 10) -> pixels [0, 100); its own library
        // clip has an interior point 4 beats (40px) from the start, so the
        // right edge sits 60px away from it -- irrelevant here, what
        // matters is the *press*, placed 3.5px from the right edge (inside
        // the edge zone) and, by construction, more than
        // LANE_POINT_HIT_RADIUS from every point.
        let clip = {
            let mut c = AutomationLibraryClip::new(1, "Test", 10.0);
            c.points = vec![
                point(1, 0.0, 0.0),
                point(2, 5.0, 50.0),
                point(3, 10.0, 100.0),
            ];
            c
        };
        let inst = AutomationClipInstance {
            id: 1,
            clip_id: 1,
            placement: crate::clip_placement::Placement::at(0.0),
        };
        let library = vec![clip.clone()];
        let clip_rect = automation_instance_rect(view, rect, &inst, &library).unwrap();
        let lane_map = AutomationLaneMap::new(clip_rect, inst.trim_start, 10.0);
        let beat_to_x = |t: f32| lane_map.beat_to_x(t);
        let value_to_y = |v: f32| lane_map.value_to_y(v);
        let press = egui::pos2(96.5, 20.0); // 3.5px from the right edge at x=100

        let point_hit = crate::ui::automation_ui::classify_automation_press(
            &clip.points,
            lane_map.window(),
            &beat_to_x,
            &value_to_y,
            Some(press),
        );
        assert!(
            point_hit.is_none(),
            "no point sits within LANE_POINT_HIT_RADIUS of this press"
        );

        let edge_hit = hit_test_edges(
            std::slice::from_ref(&inst),
            |inst: &AutomationClipInstance| inst.effective_length(&library),
            view,
            rect,
            press,
        );
        assert!(
            matches!(edge_hit, Some(InstanceHit::RightEdge(1))),
            "the edge zone should win this press instead, got {edge_hit:?}"
        );
    }

    /// `classify_automation_double_click`'s own plumbing: on the curve
    /// and off every point snaps and returns `AddPoint`; landing on a
    /// point (interior or not) returns `OpenEditor`, the deliberate
    /// escape hatch Part B decided on rather than the lane's own hit-zone
    /// being made more forgiving.
    #[test]
    fn classify_automation_double_click_snaps_an_add_and_routes_a_point_hit_to_the_editor() {
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        clip.points = vec![point(1, 0.0, 0.0), point(2, 8.0, 100.0)];
        let clip_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 40.0));
        let lane_map = AutomationLaneMap::new(clip_rect, 0.0, 8.0);

        // Midway along the curve, snapped to a whole beat on a 4/4 grid of 1.
        let whole_beats = Some(crate::span_edit::SnapGrid::new(
            1,
            crate::time_signature::TimeSignature::COMMON,
        ));
        let mid = egui::pos2(lane_map.beat_to_x(4.1), lane_map.value_to_y(50.0));
        match classify_automation_double_click(&clip, &lane_map, mid, whole_beats) {
            AutomationDoubleClickOutcome::AddPoint { time_beats, .. } => {
                assert!(
                    (time_beats - 4.0).abs() < 1e-3,
                    "expected the add to snap to a whole beat, got {time_beats}"
                );
            }
            AutomationDoubleClickOutcome::OpenEditor => panic!("expected an add on the open curve"),
        }

        let on_first_point = egui::pos2(lane_map.beat_to_x(0.0), lane_map.value_to_y(0.0));
        assert!(matches!(
            classify_automation_double_click(&clip, &lane_map, on_first_point, whole_beats),
            AutomationDoubleClickOutcome::OpenEditor
        ));
    }

    /// A placed automation clip's points snap in song time: content time
    /// `t` sits at song beat `start - trim + t`, so a clip placed off the
    /// grid (Alt) still puts its points on the song's beats and bars.
    #[test]
    fn lane_points_snap_in_song_time_for_a_clip_starting_off_bar() {
        use crate::span_edit::SnapGrid;
        use crate::time_signature::TimeSignature;
        let mut placement = crate::clip_placement::Placement::at(1.25);
        placement.trim_start = 0.5;
        let inst = AutomationClipInstance {
            id: 1,
            clip_id: 1,
            placement,
        };
        // Content 0 is song 0.75. Content 2.3 = song 3.05 -> 3.0 = content 2.25.
        let four = automation_point_snap(SnapGrid::new(1, TimeSignature::COMMON), true, &inst);
        let t = crate::ui::automation_ui::snap_time(2.3, four);
        assert!((t - 2.25).abs() < 1e-6, "{t}");
        // In 7/8 the song's bar line at 3.5 is content 2.75.
        let seven = automation_point_snap(SnapGrid::new(1, TimeSignature::new(7, 8)), true, &inst);
        let t = crate::ui::automation_ui::snap_time(2.7, seven);
        assert!((t - 2.75).abs() < 1e-6, "{t}");
        // Snap off (or Alt): the time is left alone.
        let off = automation_point_snap(SnapGrid::new(1, TimeSignature::COMMON), false, &inst);
        assert_eq!(crate::ui::automation_ui::snap_time(2.3, off), 2.3);
    }

    /// An edge press carries the clip's minimum length into the drag state, so
    /// the resize math can hold it; a clip without one carries none.
    #[test]
    fn an_edge_press_carries_the_clips_minimum_length() {
        let view = TimelineView::new(100.0, 0.0, 1.0);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
        let library = vec![AutomationLibraryClip::new(1, "Test", 10.0)];
        let inst = AutomationClipInstance {
            id: 1,
            clip_id: 1,
            placement: crate::clip_placement::Placement::at(0.0),
        };
        let press = |min: Option<f32>| match classify_press(
            std::slice::from_ref(&inst),
            |inst: &AutomationClipInstance| inst.effective_length(&library),
            |_| min,
            view,
            rect,
            Some(egui::pos2(98.0, 20.0)),
        ) {
            Some(PressAction::Resize(state)) => state.min_length,
            other => panic!("a right-edge press should resize, got {other:?}"),
        };
        assert_eq!(press(Some(8.0)), 8.0);
        assert_eq!(press(None), 0.0);
    }

    /// Segment-bend gesture priority (`plans/20260919.
    /// WaveformLodAndInlineAutomation.md` Part C): priority 2 (an edge)
    /// beats priority 3 (the curve) even when a press happens to sit on
    /// both -- `classify_press` (which tests edges before body
    /// containment) is what the row loop gates the curve/segment check
    /// behind, so a press this close to an edge must resolve to a
    /// `Resize`, never fall through to a segment grab.
    #[test]
    fn a_press_in_the_edge_zone_wins_over_the_curve_underneath_it() {
        let view = TimelineView::new(100.0, 0.0, 1.0);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
        let clip = {
            let mut c = AutomationLibraryClip::new(1, "Test", 10.0);
            c.points = vec![
                point(1, 0.0, 0.0),
                point(2, 5.0, 50.0),
                point(3, 10.0, 100.0),
            ];
            c
        };
        let inst = AutomationClipInstance {
            id: 1,
            clip_id: 1,
            placement: crate::clip_placement::Placement::at(0.0),
        };
        let library = vec![clip.clone()];
        let clip_rect = automation_instance_rect(view, rect, &inst, &library).unwrap();
        let lane_map = AutomationLaneMap::new(clip_rect, inst.trim_start, 10.0);
        let beat_to_x = |t: f32| lane_map.beat_to_x(t);
        let value_to_y = |v: f32| lane_map.value_to_y(v);
        // 3.5px from the right edge (inside its 4px zone), sitting right
        // on the curve itself (its value at beat 9.65 on the 5..10 segment).
        let beat = 9.65;
        let value = crate::automation::evaluate_curve(&clip.points, beat).unwrap();
        let press = egui::pos2(lane_map.beat_to_x(beat), lane_map.value_to_y(value));

        assert!(
            crate::ui::automation_ui::classify_automation_press(
                &clip.points,
                lane_map.window(),
                &beat_to_x,
                &value_to_y,
                Some(press),
            )
            .is_none(),
            "no point sits within LANE_POINT_HIT_RADIUS of this press"
        );
        assert!(
            crate::ui::automation_ui::curve_distance(&clip.points, &beat_to_x, &value_to_y, press)
                <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE,
            "the press must genuinely sit on the curve for this to be a real priority conflict"
        );
        let action = classify_press(
            std::slice::from_ref(&inst),
            |inst: &AutomationClipInstance| inst.effective_length(&library),
            |_| None,
            view,
            rect,
            Some(press),
        );
        assert!(
            matches!(action, Some(PressAction::Resize(_))),
            "the edge must win this press over the curve underneath it, got {action:?}"
        );
    }

    /// The other half of the same priority story: a press on the curve,
    /// away from every point and edge, must resolve to a segment grab --
    /// `classify_press` returning `Body` (not `Resize`) and `segment_at`
    /// finding the segment it landed on.
    #[test]
    fn a_press_on_the_curve_away_from_edges_and_points_resolves_to_a_segment_grab() {
        let view = TimelineView::new(100.0, 0.0, 1.0);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
        let clip = {
            let mut c = AutomationLibraryClip::new(1, "Test", 10.0);
            c.points = vec![
                point(1, 0.0, 0.0),
                point(2, 5.0, 50.0),
                point(3, 10.0, 100.0),
            ];
            c
        };
        let inst = AutomationClipInstance {
            id: 1,
            clip_id: 1,
            placement: crate::clip_placement::Placement::at(0.0),
        };
        let library = vec![clip.clone()];
        let clip_rect = automation_instance_rect(view, rect, &inst, &library).unwrap();
        let lane_map = AutomationLaneMap::new(clip_rect, inst.trim_start, 10.0);
        let beat_to_x = |t: f32| lane_map.beat_to_x(t);
        let value_to_y = |v: f32| lane_map.value_to_y(v);
        // Mid-segment on [5, 10]: 25px from the right edge (past its zone)
        // and 25px from the interior point at beat 5 (past LANE_POINT_
        // HIT_RADIUS).
        let beat = 7.5;
        let value = crate::automation::evaluate_curve(&clip.points, beat).unwrap();
        let press = egui::pos2(lane_map.beat_to_x(beat), lane_map.value_to_y(value));

        assert!(
            crate::ui::automation_ui::classify_automation_press(
                &clip.points,
                lane_map.window(),
                &beat_to_x,
                &value_to_y,
                Some(press),
            )
            .is_none(),
            "no point sits within LANE_POINT_HIT_RADIUS of this press"
        );
        let action = classify_press(
            std::slice::from_ref(&inst),
            |inst: &AutomationClipInstance| inst.effective_length(&library),
            |_| None,
            view,
            rect,
            Some(press),
        );
        assert!(
            matches!(action, Some(PressAction::Body { .. })),
            "away from any edge this press must classify as a body hit, got {action:?}"
        );
        assert!(
            crate::ui::automation_ui::curve_distance(&clip.points, &beat_to_x, &value_to_y, press)
                <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE,
            "the press must sit on the curve for the segment check to even apply"
        );
        assert_eq!(
            crate::ui::automation_ui::segment_at(
                &clip.points,
                lane_map.window(),
                lane_map.x_to_beat(press.x)
            ),
            Some(2),
            "expected the [5, 10] segment, whose left point is id 2"
        );
    }

    /// End-point gesture priority (Part C, the mirror image of `an_
    /// interior_dot_just_shy_of_its_own_radius_loses_to_the_edge_zone`): an end point coincides with the placement's own edge in
    /// the common untrimmed case, so it must win exactly the way an
    /// interior point already does -- inside its own `LANE_POINT_HIT_
    /// RADIUS`, the point wins even though the edge zone also covers that
    /// pixel; just outside that radius (still within the wider edge
    /// zone), the edge wins as it always did.
    #[test]
    fn an_end_point_within_its_own_radius_wins_over_the_coincident_edge() {
        let view = TimelineView::new(100.0, 0.0, 1.0);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
        let clip = {
            let mut c = AutomationLibraryClip::new(1, "Test", 10.0);
            c.points = vec![
                point(1, 0.0, 0.0),
                point(2, 5.0, 50.0),
                point(3, 10.0, 100.0),
            ];
            c
        };
        let inst = AutomationClipInstance {
            id: 1,
            clip_id: 1,
            placement: crate::clip_placement::Placement::at(0.0),
        };
        let library = vec![clip.clone()];
        let clip_rect = automation_instance_rect(view, rect, &inst, &library).unwrap();
        let lane_map = AutomationLaneMap::new(clip_rect, inst.trim_start, 10.0);
        let beat_to_x = |t: f32| lane_map.beat_to_x(t);
        let value_to_y = |v: f32| lane_map.value_to_y(v);
        let last_point = egui::pos2(beat_to_x(10.0), value_to_y(100.0)); // = the right edge, x = 100

        // 2px from the dot (within LANE_POINT_HIT_RADIUS = 3, and also
        // within the 4px edge zone): the point must win.
        let inside_radius = last_point + egui::vec2(-2.0, 0.0);
        assert_eq!(
            crate::ui::automation_ui::end_point_near(
                &clip.points,
                lane_map.window(),
                &beat_to_x,
                &value_to_y,
                Some(inside_radius),
            ),
            Some(3),
            "a press this close to the dot must grab it"
        );

        // 3.5px from the dot (outside LANE_POINT_HIT_RADIUS, still inside
        // the edge zone): the point must decline, leaving the edge to win.
        let outside_radius = last_point + egui::vec2(-3.5, 0.0);
        assert_eq!(
            crate::ui::automation_ui::end_point_near(
                &clip.points,
                lane_map.window(),
                &beat_to_x,
                &value_to_y,
                Some(outside_radius),
            ),
            None,
            "3.5px is past the point's own radius"
        );
        let edge_hit = hit_test_edges(
            std::slice::from_ref(&inst),
            |inst: &AutomationClipInstance| inst.effective_length(&library),
            view,
            rect,
            outside_radius,
        );
        assert!(
            matches!(edge_hit, Some(InstanceHit::RightEdge(1))),
            "the edge must still win once the point check has declined, got {edge_hit:?}"
        );
    }

    /// Regression: neither right-click nor double-click near an end point
    /// changed meaning -- both go through `interior_point_near`/
    /// `should_add_point_on_double_click`, neither of which this change
    /// touches, so a point right at the first/last position is still
    /// "not an interior point to delete" and "not an empty add-a-point
    /// spot" respectively.
    #[test]
    fn right_click_and_double_click_near_an_end_point_keep_their_existing_meaning() {
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        clip.points = vec![
            point(1, 0.0, 0.0),
            point(2, 4.0, 50.0),
            point(3, 8.0, 100.0),
        ];
        let clip_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 40.0));
        let lane_map = AutomationLaneMap::new(clip_rect, 0.0, 8.0);
        let beat_to_x = |t: f32| lane_map.beat_to_x(t);
        let value_to_y = |v: f32| lane_map.value_to_y(v);
        let last_pos = egui::pos2(beat_to_x(8.0), value_to_y(100.0));

        // Right-click: `interior_point_near` still refuses the last point,
        // so the lane's existing "remove the whole placement" path is
        // still what runs, not a point delete.
        assert_eq!(
            crate::ui::automation_ui::interior_point_near(
                &clip.points,
                &beat_to_x,
                &value_to_y,
                last_pos,
                crate::ui::automation_ui::LANE_POINT_HIT_RADIUS,
            ),
            None,
            "the last point must never be offered to the delete hit test"
        );

        // Double-click: still routes to the full editor, not an add,
        // because a point (any point) sits right there.
        assert!(matches!(
            classify_automation_double_click(&clip, &lane_map, last_pos, None),
            AutomationDoubleClickOutcome::OpenEditor
        ));
    }
}

#[cfg(test)]
mod central_panel_smoke_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::InstrumentKind;

    /// One track of every kind, each lane holding a clip of its own kind.
    fn populated_app() -> (SlimphonicApp, std::path::PathBuf) {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let midi_id = app.create_kept_midi_clip(Some(synth));
        app.create_midi_instance(synth, midi_id, 0.0);
        app.add_empty_instrument_track();
        let samples = app.add_track(InstrumentKind::Sample);
        // One file per call: tests run in parallel and each deletes its own.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = temp_wav(&format!("central_panel_smoke_{n}"), 44100, 44100);
        app.create_sample_instance(samples, &path, 1.0);
        let recording = app.add_track(InstrumentKind::Recording);
        app.create_sample_instance(recording, &path, 2.0);
        let automation = app.add_automation_track();
        let clip_id = app.create_automation_clip(4.0);
        app.create_automation_instance(automation, clip_id, 0.0);
        app.add_track(InstrumentKind::Bus);
        (app, path)
    }

    fn frame(app: &mut SlimphonicApp, ctx: &egui::Context, events: Vec<egui::Event>) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            app.update_eraser(ctx);
            app.draw_central_panel(ctx);
        });
    }

    fn click(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(app, ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
        frame(app, ctx, vec![press(false)]);
    }

    fn key(key: egui::Key) -> Vec<egui::Event> {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        vec![event(true), event(false)]
    }

    fn placement_count(app: &SlimphonicApp) -> usize {
        app.tracks
            .iter()
            .map(|t| {
                t.midi_instances.len() + t.sample_instances.len() + t.automation_instances.len()
            })
            .sum()
    }

    /// Every placed clip's `(left x, right x, lane centre y)` on screen,
    /// from the real layout, in track order.
    fn placement_spans(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<(f32, f32, f32)> {
        let probe = layout_at(app, ctx, 1200.0);
        let view = view_of(app);
        let beats_per_bar = app.bar_beats();
        let mut spans = Vec::new();
        for (track, (_, lane)) in app.tracks.iter().zip(&probe.rows) {
            let midi = track.midi_instances.iter().map(|c| {
                let length = c.effective_length(&app.midi_library, beats_per_bar);
                (c.start_beat, length)
            });
            let samples = track.sample_instances.iter().map(|c| {
                (
                    c.start_beat,
                    c.length_beats(&app.sample_library, app.tempo_bpm),
                )
            });
            let automation = track
                .automation_instances
                .iter()
                .map(|c| (c.start_beat, c.effective_length(&app.automation_library)));
            for (start, length) in midi.chain(samples).chain(automation) {
                spans.push((
                    view.beat_to_x(*lane, start),
                    view.beat_to_x(*lane, start + length),
                    lane.center().y,
                ));
            }
        }
        spans
    }

    /// Every placed clip's body centre on screen, in track order.
    fn placement_centres(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<egui::Pos2> {
        placement_spans(app, ctx)
            .into_iter()
            .map(|(left, right, y)| egui::pos2((left + right) / 2.0, y))
            .collect()
    }

    /// A point inside each end of every placed clip, in its edge-grab zone.
    fn placement_edge_points(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<egui::Pos2> {
        placement_spans(app, ctx)
            .into_iter()
            .flat_map(|(left, right, y)| [egui::pos2(left + 1.5, y), egui::pos2(right - 1.5, y)])
            .collect()
    }

    fn lost_glyph_rect(ctx: &egui::Context, id: u64) -> Option<egui::Rect> {
        ctx.data(|d| d.get_temp(egui::Id::new(("lost_targets_glyph_probe", id))))
    }

    #[test]
    fn the_lost_targets_glyph_shows_only_on_a_standard_row_with_lost_targets() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let auto = app
            .tracks
            .iter()
            .position(|t| t.kind == crate::TrackKind::Automation)
            .unwrap();
        let id = app.tracks[auto].id;
        frame(&mut app, &ctx, vec![]);
        assert!(
            lost_glyph_rect(&ctx, id).is_none(),
            "nothing lost, no glyph"
        );

        app.tracks[auto].lost_targets = vec!["Bus — Delay — Time".to_string()];
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert!(lost_glyph_rect(&ctx, id).is_some(), "lost targets show it");

        let ctx = crate::fonts::context();
        app.tracks[auto].height.state = crate::track_layout::HeightState::Collapsed;
        app.refresh_track_layout();
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        assert!(
            lost_glyph_rect(&ctx, id).is_none(),
            "a Collapsed row has no header"
        );
        std::fs::remove_file(path).ok();
    }

    /// Clicks the first placed clip's body, selecting it.
    fn select_some_placement(app: &mut SlimphonicApp, ctx: &egui::Context) {
        let centre = placement_centres(app, ctx)[0];
        click(app, ctx, centre);
        assert!(
            app.selected_clip_instance().is_some(),
            "the click selected a placement"
        );
    }

    /// Both panes' rows for every track, from one frame drawing both:
    /// the Tracks pane's probe, and the Mixer's `(track id, rect)`s.
    fn both_panes(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
    ) -> (TracksLayoutProbe, Vec<(u64, egui::Rect)>) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        // Twice: the first frame of a fresh context has no layout memory yet.
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.draw_mixer(ctx);
                app.draw_central_panel(ctx);
            });
        }
        let mixer = ctx
            .data(|d| {
                d.get_temp::<Vec<(u64, egui::Rect)>>(egui::Id::new(crate::ui::mixer::ROWS_PROBE_ID))
            })
            .expect("the Mixer was drawn");
        (TracksLayoutProbe::last(ctx), mixer)
    }

    /// Clicks the centre of each listed track's drawn row and returns the
    /// tracks (by index) each click selected.
    fn selected_by_clicking_rows(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        indices: &[usize],
    ) -> Vec<Vec<u64>> {
        let (probe, _) = both_panes(app, ctx);
        let centres: Vec<egui::Pos2> = indices.iter().map(|&i| probe.rows[i].0.center()).collect();
        centres
            .into_iter()
            .map(|pos| {
                click(app, ctx, pos);
                app.tracks
                    .iter()
                    .filter(|t| app.selection.contains(t.id))
                    .map(|t| t.id)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_click_on_a_collapsed_line_selects_it_not_the_collapsed_line_below() {
        use crate::track_layout::HeightState;
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        app.tracks[3].height.state = HeightState::Collapsed;
        app.tracks[4].height.state = HeightState::Collapsed;
        app.refresh_track_layout();
        let picked = selected_by_clicking_rows(&mut app, &ctx, &[3, 4]);
        assert_eq!(picked[0], vec![app.tracks[3].id]);
        assert_eq!(picked[1], vec![app.tracks[4].id]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_click_on_a_folded_groups_member_lines_selects_that_member() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let ids = [app.tracks[1].id, app.tracks[2].id];
        let group = app.group_tracks(&ids).expect("two top-level tracks group");
        let group_at = app.tracks.iter().position(|t| t.id == group).unwrap();
        app.tracks[group_at].folded = true;
        app.refresh_track_layout();
        let picked = selected_by_clicking_rows(&mut app, &ctx, &[group_at + 1, group_at + 2]);
        assert_eq!(picked[0], vec![app.tracks[group_at + 1].id]);
        assert_eq!(picked[1], vec![app.tracks[group_at + 2].id]);
        let _ = std::fs::remove_file(path);
    }
    /// With every track at Standard, rows sit at today's fixed pitch
    /// (38 px rows, 1.5 px apart, the first just below the ruler), and
    /// each track's Mixer strip has exactly its Tracks-pane row's y range.
    #[test]
    fn tracks_and_mixer_rows_line_up_at_the_standard_pitch() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let (probe, mixer) = both_panes(&mut app, &ctx);
        assert_eq!(probe.rows.len(), app.tracks.len());
        assert_eq!(mixer.len(), app.tracks.len());
        let first = probe.rows[0].0.top();
        assert_eq!(
            first,
            probe.ruler.bottom() + 1.5,
            "the first row below the ruler"
        );
        for (i, ((row, lane), (id, strip))) in probe.rows.iter().zip(&mixer).enumerate() {
            assert_eq!(*id, app.tracks[i].id);
            assert_eq!(row.top(), first + i as f32 * (38.0 + 1.5), "row {i}'s top");
            assert_eq!(row.height(), 38.0, "row {i}'s height");
            assert_eq!(lane.y_range(), row.y_range(), "row {i}'s lane");
            assert_eq!(strip.y_range(), row.y_range(), "row {i}'s Mixer strip");
        }
        let last = probe.rows.last().unwrap().0;
        assert_eq!(
            probe.add_slot.top(),
            last.bottom() + 1.5,
            "the add row follows"
        );
        let _ = std::fs::remove_file(path);
    }

    /// With mixed heights (an Expanded track, a Collapsed one, a Hidden
    /// one), each track's
    /// Tracks-pane row and Mixer strip both sit exactly on its row from the
    /// layout pass, and a Hidden track is drawn in neither pane.
    #[test]
    fn mixed_heights_keep_both_panes_on_the_layouts_rows() {
        use crate::track_layout::HeightState;
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        app.tracks[0].height.state = HeightState::Expanded;
        app.tracks[2].height.state = HeightState::Hidden;
        app.tracks[3].height.state = HeightState::Collapsed;
        app.refresh_track_layout();
        let (probe, mixer) = both_panes(&mut app, &ctx);
        let shown: Vec<usize> = (0..app.tracks.len()).filter(|&i| i != 2).collect();
        assert_eq!(probe.rows.len(), shown.len());
        assert_eq!(mixer.len(), shown.len());
        let first = probe.rows[0].0;
        assert_eq!(first.height(), 2.0 * 38.0, "Expanded: twice Standard");
        for (k, &i) in shown.iter().enumerate() {
            let expected = app
                .track_layout
                .row(i)
                .unwrap()
                .rect(first.min, first.width());
            assert_eq!(probe.rows[k].0, expected, "track {i}'s row");
            assert_eq!(mixer[k].0, app.tracks[i].id);
            assert_eq!(
                mixer[k].1.y_range(),
                expected.y_range(),
                "track {i}'s strip"
            );
        }
        assert_eq!(
            probe.add_slot.top(),
            first.top() + app.track_layout.content_height(),
            "the add row follows the stack"
        );
        let _ = std::fs::remove_file(path);
    }

    /// Only rows on screen are drawn; the stack keeps its full height, so
    /// the add row and the scroll range are where they would be with every
    /// row drawn.
    #[test]
    fn only_rows_on_screen_are_drawn() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        for _ in 0..40 {
            app.add_empty_instrument_track();
        }
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        assert!(
            probe.rows.len() < 20,
            "{} of 40 rows drawn in a 700 px window",
            probe.rows.len()
        );
        let first = probe.rows[0].0;
        assert_eq!(first.top(), probe.ruler.bottom() + 1.5);
        assert_eq!(app.track_layout.content_height(), 40.0 * (38.0 + 1.5));
        assert_eq!(
            probe.add_slot.top(),
            first.top() + app.track_layout.content_height()
        );
    }

    /// Delete and Backspace each remove just the clicked placement (its
    /// library clip stays), as one undo step.
    #[test]
    fn delete_and_backspace_remove_the_selected_placement() {
        for k in [egui::Key::Delete, egui::Key::Backspace] {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            select_some_placement(&mut app, &ctx);
            let (_, sel) = app.selected_clip_instance().unwrap();
            let before = placement_count(&app);
            let libraries = (
                app.midi_library.len(),
                app.sample_library.len(),
                app.automation_library.len(),
            );
            let undo_depth = app.app_undo_stack.len();
            frame(&mut app, &ctx, key(k));
            assert_eq!(
                placement_count(&app),
                before - 1,
                "{k:?} removes one placement"
            );
            assert!(app.selected_clip_instance().is_none());
            let track = app.tracks.iter().find(|t| t.id == sel.track_id).unwrap();
            assert!(
                !track.midi_instances.iter().any(|c| c.id == sel.instance_id)
                    && !track
                        .sample_instances
                        .iter()
                        .any(|c| c.id == sel.instance_id)
                    && !track
                        .automation_instances
                        .iter()
                        .any(|c| c.id == sel.instance_id),
                "{k:?} removes the selected one"
            );
            assert_eq!(
                libraries,
                (
                    app.midi_library.len(),
                    app.sample_library.len(),
                    app.automation_library.len()
                ),
                "the library clips stay"
            );
            assert_eq!(app.app_undo_stack.len(), undo_depth + 1, "one undo step");
            // Nothing selected any more: a second press is a no-op.
            frame(&mut app, &ctx, key(k));
            assert_eq!(placement_count(&app), before - 1);
            assert_eq!(app.app_undo_stack.len(), undo_depth + 1);
            let _ = std::fs::remove_file(path);
        }
    }

    /// A right-click on a placement removes just it, one undo step each;
    /// the library clips stay (their menu lives in the Browser).
    #[test]
    fn right_clicking_a_placement_removes_just_it() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        frame(&mut app, &ctx, Vec::new());
        let libraries = |app: &SlimphonicApp| {
            (
                app.midi_library.len(),
                app.sample_library.len(),
                app.automation_library.len(),
            )
        };
        let before_libraries = libraries(&app);
        let centres = placement_centres(&mut app, &ctx);
        assert_eq!(centres.len(), 4, "one placement of every kind");

        // Presses that hit no placement body remove nothing: empty lane
        // far from any clip, and just outside each end of
        // the first (MIDI) placement, past its edge-grab zone.
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        let lane = probe.rows[0].1;
        let clip = &app.tracks[0].midi_instances[0];
        let length = clip.effective_length(&app.midi_library, app.bar_beats());
        let (left, right) = (
            view.beat_to_x(lane, clip.start_beat),
            view.beat_to_x(lane, clip.start_beat + length),
        );
        let y = lane.center().y;
        let misses = [
            egui::pos2(lane.right() - 10.0, y),
            egui::pos2(left - 6.0, y),
            egui::pos2(right + 6.0, y),
        ];
        for pos in misses {
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let (count, depth) = (placement_count(&app), app.app_undo_stack.len());
            frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(pos), press(true)],
            );
            frame(&mut app, &ctx, vec![press(false)]);
            frame(&mut app, &ctx, Vec::new());
            assert_eq!(placement_count(&app), count, "nothing removed at {pos:?}");
            assert_eq!(app.app_undo_stack.len(), depth, "no undo step at {pos:?}");
        }
        for pos in centres {
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let (count, depth) = (placement_count(&app), app.app_undo_stack.len());
            frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(pos), press(true)],
            );
            frame(&mut app, &ctx, vec![press(false)]);
            frame(&mut app, &ctx, Vec::new());
            assert_eq!(
                placement_count(&app),
                count - 1,
                "one at a time, at {pos:?}"
            );
            assert_eq!(app.app_undo_stack.len(), depth + 1, "one undo step");
        }
        assert_eq!(placement_count(&app), 0);
        assert_eq!(libraries(&app), before_libraries, "the library clips stay");
        let _ = std::fs::remove_file(path);
    }

    /// A right-button drag is the eraser: every placement it crosses goes,
    /// one undo step for the whole sweep, the count in the Status bar.
    #[test]
    fn a_right_drag_sweeps_placements_away_as_one_undo_step() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        frame(&mut app, &ctx, Vec::new());
        let centres = placement_centres(&mut app, &ctx);
        assert_eq!(centres.len(), 4);
        let (before, depth) = (placement_count(&app), app.app_undo_stack.len());
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // Press on the MIDI placement, sweep down over the two sample
        // placements, release there.
        frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(centres[0]),
                press(centres[0], true),
            ],
        );
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(centres[1])]);
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(centres[2])]);
        frame(&mut app, &ctx, vec![press(centres[2], false)]);
        frame(&mut app, &ctx, Vec::new());
        assert_eq!(placement_count(&app), before - 3, "three placements swept");
        assert_eq!(app.app_undo_stack.len(), depth + 1, "one undo step");
        assert_eq!(
            app.status_message.as_deref(),
            Some("3 clips removed (Ctrl+Z undoes)")
        );
        app.undo();
        assert_eq!(
            placement_count(&app),
            before,
            "one undo brings them all back"
        );
        let _ = std::fs::remove_file(path);
    }

    /// Shift turns a right-click into the other action: with the default
    /// scheme (right-click deletes) Shift+right-click opens the placement's
    /// menu instead, whose Remove takes the placement and Escape closes.
    #[test]
    fn shift_right_click_opens_the_placement_menu_instead_of_deleting() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        frame(&mut app, &ctx, Vec::new());
        let centres = placement_centres(&mut app, &ctx);
        let before = placement_count(&app);
        let press = |pos, button, pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::SHIFT,
        };
        let shift_frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                modifiers: egui::Modifiers::SHIFT,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.update_eraser(ctx);
                app.draw_central_panel(ctx);
            });
        };
        let secondary = egui::PointerButton::Secondary;
        shift_frame(
            &mut app,
            vec![
                egui::Event::PointerMoved(centres[0]),
                press(centres[0], secondary, true),
            ],
        );
        shift_frame(&mut app, vec![press(centres[0], secondary, false)]);
        shift_frame(&mut app, Vec::new());
        assert_eq!(placement_count(&app), before, "nothing erased");
        let menu = app.clip_menu.clone().expect("the menu opened");
        assert_eq!(menu.clip, ClipRef::Midi(app.midi_library[0].id));

        // Escape closes it.
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(app.clip_menu.is_none(), "Escape closed the menu");
        // The frame after: egui hit-tests a press against last frame's
        // widgets, and the menu was still drawn on the Escape frame.
        frame(&mut app, &ctx, Vec::new());

        // Again, then its Remove entry (the third, under the menu's top).
        shift_frame(
            &mut app,
            vec![
                egui::Event::PointerMoved(centres[0]),
                press(centres[0], secondary, true),
            ],
        );
        shift_frame(&mut app, vec![press(centres[0], secondary, false)]);
        shift_frame(&mut app, Vec::new());
        assert!(app.clip_menu.is_some());
        let menu_rect = ctx
            .memory(|m| m.area_rect(egui::Id::new("placed_clip_menu")))
            .expect("the menu was drawn");
        let remove = egui::pos2(
            menu_rect.left() + 12.0,
            menu_rect.top() + menu_rect.height() * 5.0 / 6.0,
        );
        let primary = egui::PointerButton::Primary;
        let plain = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(remove), plain(remove, true)],
        );
        frame(&mut app, &ctx, vec![plain(remove, false)]);
        frame(&mut app, &ctx, Vec::new());
        assert_eq!(
            placement_count(&app),
            before - 1,
            "Remove took the placement"
        );
        assert!(app.clip_menu.is_none());
        let _ = std::fs::remove_file(path);
    }

    /// Shift+right-click on an Automation lane's empty space opens the lane menu
    /// (with the default scheme, plain right-click erases); its "New LFO-macher"
    /// places a default LFO-macher there as one undo step, Escape closes it.
    #[test]
    fn the_automation_lanes_menu_starts_a_new_lfo_macher() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        frame(&mut app, &ctx, Vec::new());
        let clip = *placement_centres(&mut app, &ctx)
            .last()
            .expect("the automation clip");
        let empty = clip + egui::vec2(350.0, 0.0);
        let automation = app
            .tracks
            .iter()
            .position(|t| t.kind == crate::TrackKind::Automation)
            .unwrap();
        let secondary = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::SHIFT,
        };
        let shift_frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                events,
                modifiers: egui::Modifiers::SHIFT,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.update_eraser(ctx);
                app.draw_central_panel(ctx);
            });
        };
        let open = |app: &mut SlimphonicApp| {
            shift_frame(
                app,
                vec![egui::Event::PointerMoved(empty), secondary(empty, true)],
            );
            shift_frame(app, vec![secondary(empty, false)]);
            shift_frame(app, Vec::new());
        };
        open(&mut app);
        assert!(app.lane_menu.is_some(), "the menu opened");
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(app.lane_menu.is_none(), "Escape closed it");
        frame(&mut app, &ctx, Vec::new());

        open(&mut app);
        let rect = ctx
            .memory(|m| m.area_rect(egui::Id::new("automation_lane_menu")))
            .expect("the menu was drawn");
        let entry = rect.center();
        let depth = app.app_undo_stack.len();
        let plain = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(entry), plain(entry, true)],
        );
        frame(&mut app, &ctx, vec![plain(entry, false)]);
        frame(&mut app, &ctx, Vec::new());
        assert!(app.lane_menu.is_none());
        let instances = &app.tracks[automation].automation_instances;
        assert_eq!(instances.len(), 2);
        let made = app
            .automation_library
            .iter()
            .find(|c| c.id == instances[1].clip_id)
            .unwrap();
        assert!(
            made.is_generated() && !made.show_editor,
            "closed, a double-click opens it"
        );
        assert_eq!(app.app_undo_stack.len(), depth + 1, "one undo step");
        let _ = std::fs::remove_file(path);
    }

    /// Every piece of text one frame paints, in paint order, with where.
    fn painted_texts(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Pos2)> {
        fn collect(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(text) => out.push((text.galley.text().to_string(), text.pos)),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            app.draw_central_panel(ctx);
        });
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut texts);
        }
        texts
    }

    /// What the name-button menu of the track named `name` paints first:
    /// right-clicks the name, then returns the texts from the menu's
    /// first line up to and including "Change color".
    fn name_menu_head(app: &mut SlimphonicApp, name: &str) -> Vec<String> {
        let ctx = crate::fonts::context();
        let texts = painted_texts(app, &ctx, Vec::new());
        let pos = texts
            .iter()
            .find(|(text, _)| text == name)
            .map(|(_, pos)| *pos + egui::vec2(4.0, 4.0))
            .unwrap_or_else(|| panic!("{name}'s name button is drawn"));
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        painted_texts(app, &ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
        painted_texts(app, &ctx, vec![press(false)]);
        let texts: Vec<String> = painted_texts(app, &ctx, Vec::new())
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        let change_color = texts
            .iter()
            .position(|text| text == "Change color")
            .expect("the name-button menu is open");
        // The menu is the top layer, painted last: its first line is the
        // voices line if there is one, else "Change color" itself.
        let first = change_color.saturating_sub(1);
        if texts[first].contains("voice") {
            texts[first..=change_color].to_vec()
        } else {
            texts[change_color..=change_color].to_vec()
        }
    }

    /// An Instrument track whose plugin implements `clap.voice-info` opens
    /// its name-button menu with the voices line (the Sampler: Polyphony
    /// 64 of 128 allocated; the Triadic Synth: Voices 8 of 16); a track
    /// with no plugin (a Bus) doesn't.
    #[test]
    fn instrument_menu_opens_with_the_voices_line_only_with_voice_info() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let sampler = app.add_track(InstrumentKind::Sampler);
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let bus = app.add_track(InstrumentKind::Bus);
        if app.tracks[sampler]
            .track
            .with_clap_main_thread(|_| ())
            .is_none()
        {
            eprintln!("skipping: bundled Sampler not loaded");
            return;
        }
        assert_eq!(
            track_voices_line(&app.tracks[sampler]).map(|(label, _)| label),
            Some("voices 64/128".to_string())
        );
        assert_eq!(
            track_voices_line(&app.tracks[synth]).map(|(label, _)| label),
            Some("voices 8/16".to_string())
        );
        assert_eq!(track_voices_line(&app.tracks[bus]), None);

        let sampler_name = truncate_label(&app.tracks[sampler].name, NAME_MAX_CHARS);
        assert_eq!(
            name_menu_head(&mut app, &sampler_name),
            ["voices 64/128", "Change color"]
        );
        let synth_name = truncate_label(&app.tracks[synth].name, NAME_MAX_CHARS);
        assert_eq!(
            name_menu_head(&mut app, &synth_name),
            ["voices 8/16", "Change color"]
        );
        let bus_name = truncate_label(&app.tracks[bus].name, NAME_MAX_CHARS);
        assert_eq!(name_menu_head(&mut app, &bus_name), ["Change color"]);
    }

    /// Every track kind offers "Change color"; a track whose colour isn't
    /// from its name resets to the neutral default instead.
    #[test]
    fn every_track_kind_offers_change_color() {
        let (app, path) = populated_app();
        for track in &app.tracks {
            let menu = track_color_menu(track);
            assert_eq!(menu.current, track_color(track), "{}", track.name);
            assert!(!menu.overridden, "{}", track.name);
            assert_eq!(
                menu.reset_label == RESET_TO_NAME_COLOR,
                track.has_own_color(),
                "{}",
                track.name
            );
        }
        let _ = std::fs::remove_file(path);
    }

    /// A key typed into a text field (here a track rename) never deletes
    /// the selected placement.
    #[test]
    fn delete_while_renaming_a_track_leaves_the_placement_alone() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        select_some_placement(&mut app, &ctx);
        let before = placement_count(&app);
        let renamed = app.tracks[0].id;
        app.track_rename.start(renamed, app.tracks[0].name.clone());
        frame(&mut app, &ctx, Vec::new());
        frame(&mut app, &ctx, key(egui::Key::Backspace));
        frame(&mut app, &ctx, key(egui::Key::Delete));
        assert_eq!(
            app.track_rename.target(),
            Some(&renamed),
            "the rename field kept the keys"
        );
        assert_eq!(placement_count(&app), before);
        let _ = std::fs::remove_file(path);
    }

    /// One frame with Ctrl held and D pressed (egui reads `modifiers` from the
    /// frame's input, not from the key event).
    fn frame_ctrl_d(app: &mut SlimphonicApp, ctx: &egui::Context) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            modifiers: egui::Modifiers::COMMAND,
            events: ctrl_d(),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            app.draw_central_panel(ctx);
        });
    }

    fn ctrl_d() -> Vec<egui::Event> {
        let event = |pressed| egui::Event::Key {
            key: egui::Key::D,
            physical_key: Some(egui::Key::D),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        vec![event(true), event(false)]
    }

    /// The first MIDI placement, trimmed and pinned like an edge-dragged
    /// one, selected by a click on it.
    fn select_trimmed_midi_placement(app: &mut SlimphonicApp, ctx: &egui::Context) {
        app.tracks[0].midi_instances[0].placement = crate::clip_placement::Placement {
            start_beat: 0.0,
            trim_start: 0.5,
            length: crate::clip_placement::PlacementLength::Pinned(2.0),
        };
        let centre = placement_centres(app, ctx)[0];
        click(app, ctx, centre);
        let (_, sel) = app.selected_clip_instance().expect("selected");
        assert_eq!(sel.kind, ClipKind::Midi);
    }

    #[test]
    fn a_click_on_a_trimmed_placement_then_an_empty_lane_stamps_its_exact_form() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        select_trimmed_midi_placement(&mut app, &ctx);
        assert!(app.loaded_clip.as_ref().is_some_and(|l| l.copy.is_some()));
        // An empty stretch of the same lane, well right of the original.
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        let lane = probe.rows[0].1;
        let pos = egui::pos2(view.beat_to_x(lane, 8.0), lane.center().y);
        click(&mut app, &ctx, pos);
        let list = &app.tracks[0].midi_instances;
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].placement.trim_start, 0.5);
        assert_eq!(
            list[1].placement.length,
            crate::clip_placement::PlacementLength::Pinned(2.0)
        );
        let snapped = crate::clip_placement::snapped_place(
            view.x_to_beat(lane, pos.x),
            app.snap_grid(),
            true,
        );
        assert_eq!(list[1].placement.start_beat, snapped);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn stamping_the_loaded_clip_at_sixty_percent_of_a_cell_lands_on_the_left_line() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let midi_id = app.tracks[0].midi_instances[0].midi_id;
        app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(midi_id)));
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        let lane = probe.rows[0].1;
        let step = app.snap_grid().step();
        click(
            &mut app,
            &ctx,
            egui::pos2(view.beat_to_x(lane, 12.0 + 0.6 * step), lane.center().y),
        );
        assert_eq!(app.tracks[0].midi_instances[1].placement.start_beat, 12.0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_clip_loaded_from_the_browser_still_stamps_its_natural_form() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let midi_id = app.tracks[0].midi_instances[0].midi_id;
        app.tracks[0].midi_instances[0].placement.trim_start = 0.5;
        app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(midi_id)));
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        let lane = probe.rows[0].1;
        click(
            &mut app,
            &ctx,
            egui::pos2(view.beat_to_x(lane, 12.0), lane.center().y),
        );
        let list = &app.tracks[0].midi_instances;
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].placement.trim_start, 0.0);
        assert_eq!(
            list[1].placement.length,
            crate::clip_placement::PlacementLength::FollowsClip
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn ctrl_d_duplicates_the_selected_clip_right_after_it() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        select_trimmed_midi_placement(&mut app, &ctx);
        frame_ctrl_d(&mut app, &ctx);
        let list = &app.tracks[0].midi_instances;
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].midi_id, list[0].midi_id);
        assert_eq!(list[1].placement.start_beat, 2.0, "start plus length");
        assert_eq!(list[1].placement.trim_start, 0.5);
        assert_eq!(
            list[1].placement.length,
            crate::clip_placement::PlacementLength::Pinned(2.0)
        );
        assert_eq!(list[0].placement.start_beat, 0.0, "the original stays");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn ctrl_d_selects_the_copy_and_is_one_undo_step() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        select_trimmed_midi_placement(&mut app, &ctx);
        let undo_depth = app.app_undo_stack.len();
        frame_ctrl_d(&mut app, &ctx);
        assert_eq!(app.app_undo_stack.len(), undo_depth + 1);
        let (_, sel) = app.selected_clip_instance().expect("still selected");
        assert_eq!(sel.instance_id, app.tracks[0].midi_instances[1].id);
        app.undo();
        assert_eq!(app.tracks[0].midi_instances.len(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn ctrl_d_duplicates_sample_and_automation_placements_too() {
        for kind in [ClipKind::Sample, ClipKind::Automation] {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let before = placement_count(&app);
            let centres = placement_centres(&mut app, &ctx);
            let selected = centres.iter().any(|&c| {
                click(&mut app, &ctx, c);
                app.selected_clip_instance()
                    .is_some_and(|(_, s)| s.kind == kind)
            });
            assert!(selected, "{kind:?}");
            frame_ctrl_d(&mut app, &ctx);
            assert_eq!(placement_count(&app), before + 1, "{kind:?}");
            let (idx, sel) = app.selected_clip_instance().unwrap();
            let p = match kind {
                ClipKind::Sample => {
                    app.tracks[idx]
                        .sample_instances
                        .iter()
                        .find(|c| c.id == sel.instance_id)
                        .unwrap()
                        .placement
                }
                _ => {
                    app.tracks[idx]
                        .automation_instances
                        .iter()
                        .find(|c| c.id == sel.instance_id)
                        .unwrap()
                        .placement
                }
            };
            assert!(p.start_beat > 1.0, "{kind:?}: after the original");
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn ctrl_d_ignored_in_a_text_field() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        select_trimmed_midi_placement(&mut app, &ctx);
        let renamed = app.tracks[0].id;
        app.track_rename.start(renamed, app.tracks[0].name.clone());
        frame(&mut app, &ctx, Vec::new());
        let before = placement_count(&app);
        frame_ctrl_d(&mut app, &ctx);
        assert_eq!(placement_count(&app), before);
        let _ = std::fs::remove_file(path);
    }

    /// The Tracks pane's safety net for refactoring `draw_central_panel`:
    /// hovering and clicking across every row and column of a project
    /// with every track kind must never panic or drop a track.
    #[test]
    fn every_track_kind_survives_a_hover_and_click_sweep() {
        let (mut app, path) = populated_app();
        let track_count = app.tracks.len();
        let ctx = crate::fonts::context();
        // Every row's centre line (the ruler, each track, the add row):
        // every header control, the lane every 80 px, and every placed
        // clip's body, plus each clip's two edge-grab zones.
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let mut points = Vec::new();
        let rows = std::iter::once(probe.ruler)
            .chain(probe.rows.iter().map(|(row, _)| *row))
            .chain(std::iter::once(probe.add_slot));
        for row in rows {
            let y = row.center().y;
            let header = (row.left() as i32 + 5..probe.split_x as i32).step_by(20);
            let lane = (probe.split_x as i32 + 10..row.right() as i32).step_by(80);
            points.extend(header.chain(lane).map(|x| egui::pos2(x as f32, y)));
        }
        points.extend(placement_centres(&mut app, &ctx));
        points.extend(placement_edge_points(&mut app, &ctx));
        for &pos in &points {
            frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        }
        let press = |pressed, pos| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // Half a second per click, so neighbouring clicks on one clip or
        // grid cell stay single clicks rather than pairing into doubles.
        let mut time = 0.0;
        let mut timed_frame = |app: &mut SlimphonicApp, events| {
            time += 0.25;
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.draw_central_panel(ctx);
            });
        };
        for &pos in &points {
            timed_frame(
                &mut app,
                vec![egui::Event::PointerMoved(pos), press(true, pos)],
            );
            timed_frame(&mut app, vec![press(false, pos)]);
        }
        assert_eq!(app.tracks.len(), track_count);
        // Proves the sweep reached real rows and a placed clip's body.
        assert!(app.focus_track_idx().is_some(), "no click selected a track");
        assert!(app.loaded_clip.is_some(), "no click landed on a clip");
        let _ = std::fs::remove_file(path);
    }

    /// Draws the pane at `width` and returns its measured layout.
    fn layout_at(app: &mut SlimphonicApp, ctx: &egui::Context, width: f32) -> TracksLayoutProbe {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 700.0));
        // Twice: the first frame of a fresh context has no layout memory yet.
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.draw_central_panel(ctx);
            });
        }
        TracksLayoutProbe::last(ctx)
    }

    fn view_of(app: &SlimphonicApp) -> TimelineView {
        TimelineView::new(
            app.tracks_visible_bars,
            app.tracks_scroll_beats,
            app.bar_beats(),
        )
    }

    /// Unscrolled, the separator's right edge is beat 0 of every lane and
    /// of the ruler, at any pane width and zoom, and it spans the pane
    /// from the ruler past the add-track row.
    #[test]
    fn the_separator_ends_exactly_at_beat_zero_of_every_lane() {
        let (mut app, path) = populated_app();
        for width in [800.0, 1200.0, 1920.0] {
            for visible_bars in [2.0, 8.0, 32.0] {
                app.tracks_visible_bars = visible_bars;
                app.tracks_scroll_beats = 0.0;
                let ctx = crate::fonts::context();
                let probe = layout_at(&mut app, &ctx, width);
                let view = view_of(&app);
                assert_eq!(probe.rows.len(), app.tracks.len());
                assert_eq!(probe.split_x, probe.split_x.round(), "on a pixel boundary");
                assert_eq!(probe.separator.right(), probe.split_x);
                assert_eq!(probe.separator.width(), TRACKS_SEPARATOR_WIDTH);
                assert_eq!(view.beat_to_x(probe.ruler, 0.0), probe.split_x);
                assert!(probe.separator.top() <= probe.ruler.top());
                assert!(probe.separator.bottom() > probe.add_slot.bottom());
                assert_eq!(
                    probe.separator.bottom(),
                    probe.footer.top(),
                    "stops at the scrollbar strip"
                );
                for (row_rect, lane_rect) in &probe.rows {
                    assert_eq!(view.beat_to_x(*lane_rect, 0.0), probe.split_x);
                    assert!(row_rect.x_range().contains(probe.split_x));
                    // The lane fills the row right of the split, so the
                    // lane zone is exactly the old lane-rect hit test.
                    assert_eq!(lane_rect.y_range(), row_rect.y_range());
                    assert_eq!(lane_rect.right(), row_rect.right());
                }
            }
        }
        let _ = std::fs::remove_file(path);
    }

    /// Scrolled right, beat 0 leaves the view but the separator stays on
    /// the lanes' left edge: it marks the header/lane boundary.
    #[test]
    fn scrolled_the_separator_stays_on_the_lane_edge() {
        let (mut app, path) = populated_app();
        app.tracks_visible_bars = 2.0;
        app.tracks_scroll_beats = 4.0;
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        assert_eq!(
            app.tracks_scroll_beats, 4.0,
            "the scroll was not clamped away"
        );
        let view = view_of(&app);
        for (_, lane_rect) in &probe.rows {
            assert_eq!(lane_rect.left(), probe.split_x);
            assert!(view.beat_to_x(*lane_rect, 0.0) < probe.split_x);
            assert_eq!(view.beat_to_x(*lane_rect, 4.0), probe.split_x);
        }
        assert_eq!(probe.separator.right(), probe.split_x);
        let _ = std::fs::remove_file(path);
    }

    /// On the real layout, the lane side of each zone is the lane rect,
    /// the header side the rest of the row, nothing between rows, and
    /// below the tracks both sides reach from the add row's top down to
    /// the footer.
    #[test]
    fn the_zones_match_the_row_and_lane_rects() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        let mut sides = (0, 0);
        for y in (0..700).step_by(3) {
            for x in (0..1200).step_by(7) {
                let pos = egui::pos2(x as f32, y as f32);
                for (i, (row_rect, lane_rect)) in probe.rows.iter().enumerate() {
                    let zone = tracks_drop_zone(
                        pos,
                        TracksRow::Track(i),
                        *row_rect,
                        probe.split_x,
                        view,
                        *lane_rect,
                    );
                    match zone {
                        Some(TracksDropZone::Lane { track_idx, beat }) => {
                            assert_eq!(track_idx, i);
                            assert!(lane_rect.contains(pos));
                            assert_eq!(beat, view.x_to_beat(*lane_rect, pos.x));
                            sides.1 += 1;
                        }
                        Some(TracksDropZone::Header { track_idx }) => {
                            assert_eq!(track_idx, i);
                            assert!(row_rect.contains(pos) && !lane_rect.contains(pos));
                            sides.0 += 1;
                        }
                        None => assert!(!row_rect.contains(pos)),
                        Some(other) => panic!("a track row gave {other:?}"),
                    }
                }
                let below = tracks_drop_zone(
                    pos,
                    TracksRow::BelowTracks {
                        lanes_bottom: probe.footer.top(),
                    },
                    probe.add_slot,
                    probe.split_x,
                    view,
                    probe.ruler,
                );
                // From the add row's left edge to the ruler's (the lanes')
                // right edge, split at the separator.
                let area = egui::Rect::from_x_y_ranges(
                    probe.add_slot.left()..=probe.ruler.right(),
                    probe.add_slot.top()..=probe.footer.top(),
                );
                assert_eq!(below.is_some(), area.contains(pos), "{pos:?}");
                match below {
                    Some(TracksDropZone::EmptyHeaders) => assert!(pos.x < probe.split_x),
                    Some(TracksDropZone::EmptyLanes { .. }) => assert!(pos.x >= probe.split_x),
                    Some(other) => panic!("below the tracks gave {other:?}"),
                    None => {}
                }
            }
        }
        assert!(sides.0 > 0 && sides.1 > 0, "both sides were hit: {sides:?}");
        let _ = std::fs::remove_file(path);
    }

    /// Releases `payload` at `pos` through the real Tracks pane.
    fn release_drag_at(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        payload: DragPayload,
        pos: egui::Pos2,
    ) {
        app.dragging = Some(payload);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(app, ctx, vec![egui::Event::PointerMoved(pos)]);
        frame(app, ctx, vec![button(true)]);
        frame(app, ctx, vec![button(false)]);
    }

    /// A `.mid` file released from the Browser on an Instrument lane lands
    /// there; on a Samples lane (or any row taking no MIDI clips) it is
    /// refused with a status-bar line and nothing changes.
    #[test]
    fn a_midi_file_drop_lands_on_an_instrument_lane_and_a_samples_lane_refuses_it() {
        let path = super::actions::drop_below_tracks_tests::temp_midi_file("lane_drop");
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let inst = app.add_empty_instrument_track();
        let sample = app.add_track(crate::InstrumentKind::Sample);
        app.selection = crate::Selection::None;
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let on_lane = |row: usize| probe.rows[row].1.center();

        let undo_depth = app.app_undo_stack.len();
        release_drag_at(
            &mut app,
            &ctx,
            DragPayload::MidiFile(path.clone()),
            on_lane(sample),
        );
        let msg = app.status_message.clone().unwrap_or_default();
        assert!(msg.contains("takes no MIDI clips"), "{msg}");
        assert!(app.midi_library.is_empty());
        assert_eq!(app.app_undo_stack.len(), undo_depth);
        assert!(app.dragging.is_none());

        app.status_message = None;
        release_drag_at(
            &mut app,
            &ctx,
            DragPayload::MidiFile(path.clone()),
            on_lane(inst),
        );
        assert_eq!(app.midi_library.len(), 1);
        assert_eq!(app.tracks[inst].midi_instances.len(), 1);
        assert_eq!(app.app_undo_stack.len(), undo_depth + 1);
        assert_eq!(app.status_message, None);
        std::fs::remove_file(&path).ok();
    }

    /// `release_drag_at`, with the ROOT window's content rect known (as on a real display)
    /// and the instrument editor of `editor_track` open over `editor_rect`.
    fn release_wav_with_editor(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        path: std::path::PathBuf,
        pos: egui::Pos2,
        editor_track: usize,
        editor_rect: egui::Rect,
    ) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let viewport = |rect| egui::ViewportInfo {
            inner_rect: Some(rect),
            ..Default::default()
        };
        // What the editor's own viewport pass records each frame.
        let editor_id = app.tracks[editor_track].editor_viewport_id();
        ctx.memory_mut(|m| {
            m.data.insert_temp(
                egui::Id::new("editor_inner_rect").with(editor_id),
                editor_rect,
            )
        });
        app.tracks[editor_track].show_editor = true;
        app.dragging = Some(DragPayload::Wav(path));
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        for events in [
            vec![egui::Event::PointerMoved(pos)],
            vec![button(true)],
            vec![button(false)],
        ] {
            let mut viewports = egui::viewport::ViewportIdMap::default();
            viewports.insert(egui::ViewportId::ROOT, viewport(screen));
            let _ = ctx.run(
                egui::RawInput {
                    viewports,
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.draw_central_panel(ctx);
                },
            );
        }
    }

    /// An open editor window over the release point takes the sample drop alone: the lane
    /// below it (X11 routes the release to the ROOT window) creates nothing; with no editor
    /// there, or just outside its rect, the drop lands as before.
    #[test]
    fn a_sample_released_over_an_open_editor_is_not_also_dropped_on_the_tracks_pane() {
        let ctx = crate::fonts::context();
        let setup = || {
            let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
            app.add_empty_instrument_track();
            app.add_track(crate::InstrumentKind::Sample);
            let probe = layout_at(&mut app, &ctx, 1200.0);
            (app, probe)
        };
        let (mut app, probe) = setup();
        let sample_row = app.tracks.len() - 1;
        let lane_pos = egui::pos2(probe.ruler.center().x, probe.add_slot.top() - 10.0);
        let path = temp_wav("editor_claims_drop", 44100, 4410);
        let covering = egui::Rect::from_center_size(lane_pos, egui::vec2(100.0, 100.0));
        let below = egui::pos2(probe.ruler.center().x, probe.add_slot.bottom() + 150.0);
        let tracks_before = app.tracks.len();
        let clips_before = app.tracks[sample_row].sample_instances.len();

        // (2) over the editor: nothing on the lane.
        release_wav_with_editor(&mut app, &ctx, path.clone(), lane_pos, 0, covering);
        assert_eq!(app.tracks.len(), tracks_before);
        assert_eq!(app.tracks[sample_row].sample_instances.len(), clips_before);
        // (3) the new-track zone obeys the same rule.
        let zone = egui::Rect::from_center_size(below, egui::vec2(100.0, 100.0));
        release_wav_with_editor(&mut app, &ctx, path.clone(), below, 0, zone);
        assert_eq!(app.tracks.len(), tracks_before);

        // (1) no editor open: the same release creates a clip.
        let (mut app, _) = setup();
        app.dragging = None;
        release_drag_at(&mut app, &ctx, DragPayload::Wav(path.clone()), lane_pos);
        assert_eq!(
            app.tracks[sample_row].sample_instances.len(),
            clips_before + 1
        );
        // (4) an editor ending just short of the release point does not claim it.
        let (mut app, _) = setup();
        let beside = egui::Rect::from_min_max(
            covering.min - egui::vec2(200.0, 0.0),
            egui::pos2(lane_pos.x - 1.0, covering.max.y),
        );
        release_wav_with_editor(&mut app, &ctx, path.clone(), lane_pos, 0, beside);
        assert_eq!(
            app.tracks[sample_row].sample_instances.len(),
            clips_before + 1
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn drop_claim_follows_the_editor_rects() {
        let rect = egui::Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(50.0, 50.0));
        let claimed = |c| super::super::effects_ui::drop_claimed_by_viewport(c, [rect]);
        assert!(claimed(Some(egui::pos2(20.0, 20.0))));
        assert!(!claimed(Some(egui::pos2(60.0, 20.0))));
        assert!(!claimed(None));
    }

    /// Through the real layout: an automation clip released well below the
    /// add row, right of the separator, lands on a new Automation track at
    /// the snapped beat under the pointer; an effect released there, or a
    /// clip on the "+ Add" side, creates nothing.
    #[test]
    fn a_clip_released_in_the_empty_lanes_lands_on_a_new_track() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.add_empty_instrument_track();
        app.grid_division = 1;
        app.snap_enabled = true;
        let clip_id = app.create_automation_clip(4.0);
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        let x = view.beat_to_x(probe.ruler, 4.3);
        let below = egui::pos2(x, probe.add_slot.bottom() + 100.0);

        let effect = DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(
            crate::clap_host::ClapPluginInfo {
                path: "x.clap".into(),
                plugin_id: "x".into(),
                name: "X".into(),
                vendor: String::new(),
                features: vec!["audio-effect".into()],
                ..Default::default()
            },
        )));
        release_drag_at(&mut app, &ctx, effect.clone(), below);
        let header = egui::pos2(probe.add_slot.left() + 5.0, probe.add_slot.center().y);
        let below_header = egui::pos2(probe.add_slot.left() + 5.0, below.y);
        for pos in [header, below_header] {
            let clip = DragPayload::AutomationFromLibrary(clip_id);
            release_drag_at(&mut app, &ctx, clip, pos);
            release_drag_at(&mut app, &ctx, effect.clone(), pos);
        }
        assert_eq!(app.tracks.len(), 1, "no drop created a track");

        release_drag_at(
            &mut app,
            &ctx,
            DragPayload::AutomationFromLibrary(clip_id),
            below,
        );
        assert_eq!(app.tracks.len(), 2);
        let track = &app.tracks[1];
        assert_eq!(track.kind, crate::TrackKind::Automation);
        assert_eq!(track.automation_instances.len(), 1);
        assert_eq!(track.automation_instances[0].start_beat, 4.0);
    }

    /// On the real layout, with room below the last track, the empty
    /// headers' hint shows, inside its zone, clear of the "+ Add"
    /// row.
    #[test]
    fn the_headers_hint_shows_under_the_add_button_on_the_real_layout() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.add_empty_instrument_track();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let zone = below_tracks_headers_rect(probe.add_slot, probe.split_x, probe.footer.top());
        let font = egui::TextStyle::Body.resolve(&ctx.style());
        let wrap = zone.width() - 2.0 * DROP_HINT_MARGIN;
        let job = drop_hint_job(EMPTY_HEADERS_HINT, font, egui::Color32::GRAY, wrap);
        let size = ctx.fonts(|f| f.layout_job(job)).size();
        let rect = empty_headers_hint_rect(zone, probe.add_slot, size).expect("it fits");
        assert!(zone.contains_rect(rect));
        assert!(rect.top() >= probe.add_slot.bottom());
        assert!(rect.right() <= probe.split_x - DROP_HINT_MARGIN);
    }

    /// Through the real layout: a sample released well below the "+ Add
    /// track" button, left of the separator, makes a new Instrument track
    /// whose Sampler holds it.
    #[test]
    fn a_sample_released_below_the_add_button_makes_a_sampler_track() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.add_empty_instrument_track();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let pos = egui::pos2(
            (probe.add_slot.left() + probe.split_x) / 2.0,
            probe.add_slot.bottom() + 150.0,
        );
        assert!(pos.y < probe.footer.top());
        let path = temp_wav("below_add_button", 44100, 4410);
        release_drag_at(&mut app, &ctx, DragPayload::Wav(path.clone()), pos);
        assert_eq!(app.tracks.len(), 2);
        let track = &app.tracks[1];
        assert_eq!(track.kind, crate::TrackKind::Instrument);
        assert!(matches!(track.slot, crate::InstrumentSlot::Plugin(_)));
        assert!(track.sample_instances.is_empty(), "nothing on the lane");
        let _ = std::fs::remove_file(path);
    }

    /// Through the real layout: a placed MIDI clip released on the "+ Add
    /// track" side (on its row or below it) stays where it was; released in the empty lanes it
    /// moves to a new, empty Instrument track at the snapped beat, as one
    /// undo step.
    #[test]
    fn a_placed_clip_released_in_the_empty_lanes_moves_to_a_new_track() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let source = app.add_empty_instrument_track();
        app.grid_division = 1;
        app.snap_enabled = true;
        let midi_id = app.create_midi_clip(Some(source));
        app.create_midi_instance(source, midi_id, 0.0);
        let instance_id = app.tracks[source].midi_instances[0].id;
        let payload = DragPayload::Instance {
            kind: ClipKind::Midi,
            source_track_idx: source,
            instance_id,
            grab_offset_beats: 0.0,
        };
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        let undo_depth = app.app_undo_stack.len();

        let header = egui::pos2(probe.add_slot.left() + 5.0, probe.add_slot.center().y);
        let below_header = egui::pos2(header.x, probe.add_slot.bottom() + 100.0);
        for pos in [header, below_header] {
            release_drag_at(&mut app, &ctx, payload.clone(), pos);
        }
        assert_eq!(app.tracks.len(), 1, "the header side takes no clip");
        assert_eq!(app.tracks[source].midi_instances.len(), 1);
        assert_eq!(app.app_undo_stack.len(), undo_depth);

        let x = view.beat_to_x(probe.ruler, 4.3);
        let below = egui::pos2(x, probe.add_slot.bottom() + 100.0);
        release_drag_at(&mut app, &ctx, payload, below);
        assert_eq!(app.tracks.len(), 2);
        assert!(app.tracks[source].midi_instances.is_empty());
        let track = &app.tracks[1];
        assert_eq!(track.kind, crate::TrackKind::Instrument);
        assert!(matches!(track.slot, crate::InstrumentSlot::Empty));
        assert_eq!(track.midi_instances.len(), 1);
        assert_eq!(track.midi_instances[0].id, instance_id);
        assert_eq!(track.midi_instances[0].start_beat, 4.0);
        assert_eq!(app.app_undo_stack.len(), undo_depth + 1, "one undo step");
    }

    /// `n` Bus tracks, laid out, nothing selected.
    fn buses(n: usize) -> (SlimphonicApp, egui::Context, TracksLayoutProbe) {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        for _ in 0..n {
            app.add_track(InstrumentKind::Bus);
        }
        app.selection = crate::Selection::None;
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        (app, ctx, probe)
    }

    /// A press and release of `button` at `pos` with `modifiers` held, set
    /// on the frame's own input as `ui.input` reads them.
    fn click_with(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        pos: egui::Pos2,
        button: egui::PointerButton,
        modifiers: egui::Modifiers,
    ) {
        let run = |app: &mut SlimphonicApp, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                modifiers,
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.draw_central_panel(ctx);
            });
        };
        let event = |pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        };
        run(app, vec![egui::Event::PointerMoved(pos), event(true)]);
        run(app, vec![event(false)]);
        run(app, Vec::new());
    }

    /// The middle of row `i`'s name button.
    /// egui's default horizontal item spacing, between a row's columns.
    const ITEM_SPACING: f32 = 8.0;

    /// The middle of row `i`'s name button.
    fn name_pos(probe: &TracksLayoutProbe, i: usize) -> egui::Pos2 {
        let row = probe.rows[i].0;
        let left = HEADER_GUTTER_WIDTH + INPUT_KNOB_COL_WIDTH + 2.0 * ITEM_SPACING;
        egui::pos2(row.left() + left + NAME_COL_WIDTH / 2.0, row.center().y)
    }

    /// The two input knobs sit side by side inside the row, Pan first then
    /// Gain (the Mixer's order), right-aligned in their column; rows
    /// without them keep the same columns.
    #[test]
    fn the_input_knobs_sit_side_by_side_pan_first_inside_the_row() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        assert_eq!(ctx.style().spacing.item_spacing.x, ITEM_SPACING);
        let mut with_knobs = 0;
        for (i, track) in app.tracks.iter().enumerate() {
            let rects: Option<(egui::Rect, egui::Rect)> =
                ctx.data(|d| d.get_temp(egui::Id::new(("input_knob_rects", track.id))));
            assert_eq!(rects.is_some(), track.shows_input_knobs(), "{}", track.name);
            let Some((pan, gain)) = rects else {
                continue;
            };
            with_knobs += 1;
            let row = probe.rows[i].0;
            let size = INPUT_KNOB_SIZE.px();
            assert_eq!((gain.width(), gain.height()), (size, size));
            assert_eq!((pan.width(), pan.height()), (size, size));
            assert_eq!(gain.left() - pan.right(), INPUT_KNOB_GAP, "side by side");
            assert_eq!(pan.top(), gain.top());
            assert!(
                gain.top() >= row.top() && gain.bottom() <= row.bottom(),
                "inside the row"
            );
            let column_right =
                row.left() + HEADER_GUTTER_WIDTH + ITEM_SPACING + INPUT_KNOB_COL_WIDTH;
            assert_eq!(gain.right(), column_right);
            assert_eq!(pan.left(), column_right - INPUT_KNOB_COL_WIDTH);
            assert!(
                (gain.top() - row.top() - (row.bottom() - gain.bottom())).abs() < 0.5,
                "centered in the row"
            );
        }
        assert!(with_knobs >= 2, "the Instrument tracks show them");
        let _ = std::fs::remove_file(path);
    }

    fn selected_rows(app: &SlimphonicApp) -> Vec<usize> {
        (0..app.tracks.len())
            .filter(|&i| app.selection.contains(app.tracks[i].id))
            .collect()
    }

    #[test]
    fn ctrl_and_shift_clicks_on_rows_build_a_multi_selection() {
        let (mut app, ctx, probe) = buses(5);
        let lane = |i: usize| probe.rows[i].1.center();
        let primary = egui::PointerButton::Primary;
        click_with(&mut app, &ctx, lane(0), primary, egui::Modifiers::NONE);
        assert_eq!(selected_rows(&app), vec![0]);
        click_with(
            &mut app,
            &ctx,
            name_pos(&probe, 2),
            primary,
            egui::Modifiers::COMMAND,
        );
        assert_eq!(selected_rows(&app), vec![0, 2], "Ctrl/Cmd adds");
        // Shift alone is the rename click in the default scheme: Ctrl+Shift ranges.
        click_with(
            &mut app,
            &ctx,
            lane(4),
            primary,
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        );
        assert_eq!(
            selected_rows(&app),
            vec![2, 3, 4],
            "Ctrl+Shift ranges from the anchor"
        );
        assert_eq!(app.focus_track_idx(), Some(4));
        click_with(
            &mut app,
            &ctx,
            name_pos(&probe, 3),
            primary,
            egui::Modifiers::COMMAND,
        );
        assert_eq!(selected_rows(&app), vec![2, 4], "Ctrl/Cmd removes");
        // A plain click on a selected track selects just it.
        click_with(
            &mut app,
            &ctx,
            name_pos(&probe, 4),
            primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_rows(&app), vec![4]);
    }

    #[test]
    fn a_right_click_keeps_a_selection_it_lands_in_and_replaces_one_it_misses() {
        let (mut app, ctx, probe) = buses(4);
        app.click_track(0, crate::track_selection::ClickMods::Plain);
        app.click_track(2, crate::track_selection::ClickMods::Toggle);
        let secondary = egui::PointerButton::Secondary;
        click_with(
            &mut app,
            &ctx,
            name_pos(&probe, 1),
            secondary,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_rows(&app), vec![1]);
        app.click_track(0, crate::track_selection::ClickMods::Plain);
        app.click_track(2, crate::track_selection::ClickMods::Toggle);
        click_with(
            &mut app,
            &ctx,
            name_pos(&probe, 0),
            secondary,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_rows(&app), vec![0, 2]);
    }

    /// One frame at `time` seconds, so a held press can outlast the
    /// long-press-to-rename delay.
    fn frame_at(app: &mut SlimphonicApp, ctx: &egui::Context, time: f64, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            app.draw_central_panel(ctx);
        });
    }

    /// A primary-button drag from `start` to `end`, a few pixels a frame so
    /// egui registers it, over `seconds` of input time.
    fn drag(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        start: egui::Pos2,
        end: egui::Pos2,
        seconds: f64,
    ) {
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let t0 = 100.0;
        frame_at(
            app,
            ctx,
            t0,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        const STEPS: usize = 20;
        for step in 1..=STEPS {
            let f = step as f32 / STEPS as f32;
            let time = t0 + seconds * f as f64;
            let pos = start + (end - start) * f;
            frame_at(app, ctx, time, vec![egui::Event::PointerMoved(pos)]);
        }
        frame_at(app, ctx, t0 + seconds + 0.01, vec![button(end, false)]);
        frame_at(app, ctx, t0 + seconds + 0.02, Vec::new());
    }

    /// `n` empty Instrument tracks (an empty lane each), laid out, nothing
    /// selected.
    fn empty_instruments(n: usize) -> (SlimphonicApp, egui::Context, TracksLayoutProbe) {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        for _ in 0..n {
            app.add_empty_instrument_track();
        }
        app.selection = crate::Selection::None;
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        (app, ctx, probe)
    }

    /// Where a track drag can start: the name, the header background (the
    /// indentation gutter at the row's left edge) and an empty lane spot.
    #[derive(Clone, Copy, Debug)]
    enum Grip {
        Name,
        Background,
    }

    // An empty lane is no grip: it starts no reorder.
    const GRIPS: [Grip; 2] = [Grip::Name, Grip::Background];

    fn grip_pos(probe: &TracksLayoutProbe, i: usize, grip: Grip) -> egui::Pos2 {
        let row = probe.rows[i].0;
        match grip {
            Grip::Name => name_pos(probe, i),
            Grip::Background => egui::pos2(row.left() + HEADER_GUTTER_WIDTH / 2.0, row.center().y),
        }
    }

    /// `grip`'s x on row `i`, in the row's upper fifth: a drop there lands
    /// above the row.
    fn upper_part(probe: &TracksLayoutProbe, i: usize, grip: Grip) -> egui::Pos2 {
        let row = probe.rows[i].0;
        egui::pos2(grip_pos(probe, i, grip).x, row.top() + row.height() * 0.2)
    }

    #[test]
    fn dragging_a_selected_track_by_any_grip_moves_the_whole_selection() {
        for grip in GRIPS {
            for (mut app, ctx, probe) in [buses(5), empty_instruments(5)] {
                let ids = app.track_order();
                app.click_track(1, crate::track_selection::ClickMods::Plain);
                app.click_track(3, crate::track_selection::ClickMods::Toggle);
                app.app_undo_stack.clear();
                // Grab track 3 and drop it on the upper part of row 0.
                let (start, end) = (grip_pos(&probe, 3, grip), upper_part(&probe, 0, grip));
                drag(&mut app, &ctx, start, end, 0.2);
                assert_eq!(
                    app.track_order(),
                    vec![ids[1], ids[3], ids[0], ids[2], ids[4]],
                    "{grip:?}: the two selected tracks gather above row 0"
                );
                assert_eq!(selected_rows(&app), vec![0, 1], "{grip:?}");
                assert_eq!(app.app_undo_stack.len(), 1, "{grip:?}: one undo step");
                app.undo();
                assert_eq!(app.track_order(), ids, "{grip:?}");
                assert_eq!(selected_rows(&app), vec![1, 3], "{grip:?}");
            }
        }
    }

    #[test]
    fn dragging_an_unselected_track_moves_it_alone_and_selects_it() {
        for grip in GRIPS {
            for (mut app, ctx, probe) in [buses(5), empty_instruments(5)] {
                let ids = app.track_order();
                app.click_track(1, crate::track_selection::ClickMods::Plain);
                app.app_undo_stack.clear();
                let (start, end) = (grip_pos(&probe, 3, grip), upper_part(&probe, 0, grip));
                drag(&mut app, &ctx, start, end, 0.2);
                assert_eq!(
                    app.track_order(),
                    vec![ids[3], ids[0], ids[1], ids[2], ids[4]],
                    "{grip:?}: only the grabbed track moves"
                );
                assert_eq!(
                    selected_rows(&app),
                    vec![0],
                    "{grip:?}: it is the selection"
                );
                assert_eq!(app.app_undo_stack.len(), 1, "{grip:?}: one undo step");
            }
        }
    }

    /// A real drag onto a Group's header puts the track in the group (its
    /// Master route to the Group); dragged below the group's last child it
    /// leaves again, rerouted to the Group's output. Nothing moves until
    /// release.
    #[test]
    fn a_track_dragged_into_and_out_of_a_group() {
        let (mut app, ctx, _) = buses(4);
        let ids = app.track_order();
        let g = app.group_tracks(&[ids[0], ids[1]]).unwrap();
        app.selection = crate::Selection::None;
        app.app_undo_stack.clear();
        // Rows: g, 0, 1, 2, 3.
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let at = |i: usize, f: f32| {
            let row = probe.rows[i].0;
            egui::pos2(probe.rows[i].1.center().x, row.top() + row.height() * f)
        };
        drag(&mut app, &ctx, at(4, 0.5), at(0, 0.5), 0.2);
        assert_eq!(app.track_order(), vec![g, ids[0], ids[1], ids[3], ids[2]]);
        let track = |id: u64| app.tracks.iter().find(|t| t.id == id).unwrap();
        assert_eq!(track(ids[3]).parent_id, Some(g));
        assert_eq!(
            track(ids[3]).route_targets,
            vec![crate::RouteEdge {
                target: crate::RouteTarget::Track(g),
                gain: 100.0
            }]
        );
        assert_eq!(app.app_undo_stack.len(), 1);

        // Out: below the group's last child (row 3, now ids[3]).
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let at = |i: usize, f: f32| {
            let row = probe.rows[i].0;
            egui::pos2(probe.rows[i].1.center().x, row.top() + row.height() * f)
        };
        drag(&mut app, &ctx, at(1, 0.5), at(3, 0.9), 0.2);
        let track = |id: u64| app.tracks.iter().find(|t| t.id == id).unwrap();
        assert_eq!(track(ids[0]).parent_id, None);
        assert_eq!(app.track_order(), vec![g, ids[1], ids[3], ids[0], ids[2]]);
        assert_eq!(
            track(ids[0]).route_targets,
            vec![crate::RouteEdge {
                target: crate::RouteTarget::Master,
                gain: 100.0
            }],
            "to the Group's own output"
        );
    }

    /// A drag that starts on a clip still moves the clip, never the track.
    #[test]
    fn a_drag_starting_on_a_clip_moves_the_clip_not_the_track() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let view = view_of(&app);
        let ids = app.track_order();
        let lane = probe.rows[0].1;
        let y = lane.center().y;
        let start = egui::pos2(view.beat_to_x(lane, 0.5), y);
        let end = egui::pos2(view.beat_to_x(lane, 8.5), y);
        assert_eq!(app.tracks[0].midi_instances[0].start_beat, 0.0);
        drag(&mut app, &ctx, start, end, 0.2);
        assert_eq!(app.track_order(), ids, "no track moved");
        assert_eq!(app.tracks[0].midi_instances.len(), 1);
        assert_eq!(
            app.tracks[0].midi_instances[0].start_beat, 8.0,
            "the clip moved"
        );
        let _ = std::fs::remove_file(path);
    }

    /// A drag on Mute neither moves the track nor toggles it.
    #[test]
    fn a_drag_starting_on_mute_does_not_move_the_track() {
        let (mut app, ctx, probe) = buses(3);
        let ids = app.track_order();
        let mute = |i: usize| {
            let row = probe.rows[i].0;
            let x = probe.split_x - MUTE_COL_WIDTH / 2.0 - 4.0;
            egui::pos2(x, row.center().y - 5.0)
        };
        drag(&mut app, &ctx, mute(2), mute(0), 0.2);
        assert_eq!(app.track_order(), ids);
        assert!(app.tracks.iter().all(|t| !t.muted));
        assert!(app.dragging.is_none());
    }

    /// Mute is an undo step, taken before the flip, and undo restores it.
    #[test]
    fn mute_is_one_step() {
        let (mut app, ctx, probe) = buses(2);
        app.project_dir = Some(std::env::temp_dir());
        app.app_undo_stack.clear();
        app.mark_saved();
        let row = probe.rows[1].0;
        let at = egui::pos2(
            probe.split_x - MUTE_COL_WIDTH / 2.0 - 4.0,
            row.center().y - 5.0,
        );
        click(&mut app, &ctx, at);
        assert!(app.tracks[1].muted);
        assert_eq!(app.app_undo_stack.len(), 1);
        assert!(app.has_unsaved_work());
        app.undo();
        assert!(!app.tracks[1].muted);
        app.redo();
        assert!(app.tracks[1].muted);
    }

    /// A plain click on the name still selects, and on a selected
    /// instrument track opens its editor; neither starts a drag.
    #[test]
    fn a_click_on_the_name_still_selects_then_opens() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        app.selection = crate::Selection::None;
        let ids = app.track_order();
        let undo_depth = app.app_undo_stack.len();
        click(&mut app, &ctx, name_pos(&probe, 0));
        assert_eq!(selected_rows(&app), vec![0]);
        assert!(!app.tracks[0].show_editor, "the first click only selects");
        frame(&mut app, &ctx, Vec::new());
        click(&mut app, &ctx, name_pos(&probe, 0));
        assert!(
            app.tracks[0].show_editor,
            "a click on the selected name opens it"
        );
        assert!(app.dragging.is_none());
        assert_eq!(app.track_order(), ids);
        assert_eq!(app.app_undo_stack.len(), undo_depth);
        let _ = std::fs::remove_file(path);
    }

    /// A slow drag by the name moves the track without opening the editor
    /// or starting a rename.
    #[test]
    fn a_slow_name_drag_never_opens_or_renames() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        // Selected, so a click would open the editor.
        app.click_track(0, crate::track_selection::ClickMods::Plain);
        let synth = app.tracks[0].id;
        drag(
            &mut app,
            &ctx,
            name_pos(&probe, 0),
            name_pos(&probe, 2),
            2.0,
        );
        assert_eq!(app.tracks[2].id, synth, "the track moved");
        assert!(!app.tracks[2].show_editor, "no editor");
        assert!(!app.track_rename.is(&synth), "no rename");
        let _ = std::fs::remove_file(path);
    }

    /// Where the empty lane of row `i` can be clicked: right of any clip.
    fn empty_lane_pos(probe: &TracksLayoutProbe, i: usize) -> egui::Pos2 {
        let lane = probe.rows[i].1;
        egui::pos2(lane.right() - 40.0, lane.center().y)
    }

    #[test]
    fn a_plain_click_on_an_empty_lane_switches_the_browser_to_clips() {
        let (mut app, ctx, probe) = empty_instruments(2);
        app.left_tab = crate::ui::LeftTab::Samples;
        click(&mut app, &ctx, empty_lane_pos(&probe, 1));
        assert_eq!(app.left_tab, crate::ui::LeftTab::Clips);
    }

    #[test]
    fn a_click_on_a_clip_leaves_the_browser_tab_alone() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        frame(&mut app, &ctx, Vec::new());
        let centres = placement_centres(&mut app, &ctx);
        app.left_tab = crate::ui::LeftTab::Samples;
        click(&mut app, &ctx, centres[0]);
        assert_eq!(app.left_tab, crate::ui::LeftTab::Samples);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_modified_click_on_an_empty_lane_leaves_the_browser_tab_alone() {
        for modifiers in [egui::Modifiers::CTRL, egui::Modifiers::SHIFT] {
            let (mut app, ctx, probe) = empty_instruments(2);
            app.left_tab = crate::ui::LeftTab::Samples;
            click_with(
                &mut app,
                &ctx,
                empty_lane_pos(&probe, 1),
                egui::PointerButton::Primary,
                modifiers,
            );
            assert_eq!(app.left_tab, crate::ui::LeftTab::Samples);
        }
    }

    #[test]
    fn a_click_below_the_last_track_switches_the_browser_to_instruments() {
        let (mut app, ctx, probe) = empty_instruments(2);
        app.left_tab = crate::ui::LeftTab::Samples;
        let pos = egui::pos2(probe.add_slot.left() + 5.0, probe.add_slot.bottom() + 100.0);
        click(&mut app, &ctx, pos);
        assert_eq!(app.left_tab, crate::ui::LeftTab::Instruments);
    }

    #[test]
    fn a_header_background_click_selects_without_touching_the_browser_tab() {
        let (mut app, ctx, probe) = empty_instruments(2);
        app.left_tab = crate::ui::LeftTab::Samples;
        let row = probe.rows[1].0;
        click(&mut app, &ctx, egui::pos2(row.left() + 3.0, row.center().y));
        assert_eq!(app.left_tab, crate::ui::LeftTab::Samples);
        assert!(app.focus_track_idx().is_some(), "the click selected");
    }

    #[test]
    fn the_add_track_button_opens_its_picker_without_touching_the_browser_tab() {
        let (mut app, ctx, probe) = empty_instruments(1);
        app.left_tab = crate::ui::LeftTab::Samples;
        click(&mut app, &ctx, probe.add_slot.center());
        assert_eq!(app.left_tab, crate::ui::LeftTab::Samples);
        assert!(ctx.memory(|m| m.any_popup_open()), "the picker opened");
        assert_eq!(app.tracks.len(), 1);
    }

    #[test]
    fn a_primary_drag_from_an_empty_lane_reorders_nothing() {
        let (mut app, ctx, probe) = empty_instruments(3);
        let ids = app.track_order();
        let start = empty_lane_pos(&probe, 0);
        let end = empty_lane_pos(&probe, 2);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame_at(
            &mut app,
            &ctx,
            100.0,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        for step in 1..=10 {
            let pos = start + (end - start) * (step as f32 / 10.0);
            frame_at(
                &mut app,
                &ctx,
                100.0 + step as f64 * 0.05,
                vec![egui::Event::PointerMoved(pos)],
            );
            assert!(
                !matches!(app.dragging, Some(DragPayload::TrackReorder { .. })),
                "no reorder drag"
            );
        }
        frame_at(&mut app, &ctx, 101.0, vec![button(end, false)]);
        assert_eq!(app.track_order(), ids);
    }

    #[test]
    fn a_name_drag_still_reorders_and_a_right_drag_from_an_empty_lane_still_erases() {
        let (mut app, ctx, probe) = empty_instruments(3);
        let first = app.tracks[0].id;
        drag(
            &mut app,
            &ctx,
            name_pos(&probe, 0),
            name_pos(&probe, 2),
            1.0,
        );
        assert_eq!(app.tracks[2].id, first, "the name drag moved the track");

        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        frame(&mut app, &ctx, Vec::new());
        let centres = placement_centres(&mut app, &ctx);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let before = placement_count(&app);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let from = empty_lane_pos(&probe, 0);
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(from), press(from, true)],
        );
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(centres[0])]);
        frame(&mut app, &ctx, vec![press(centres[0], false)]);
        frame(&mut app, &ctx, Vec::new());
        assert_eq!(placement_count(&app), before - 1, "the clip was erased");
        let _ = std::fs::remove_file(path);
    }

    /// The reorder handle is gone: no row paints its glyph.
    #[test]
    fn no_row_draws_a_reorder_handle() {
        fn has_text(shape: &egui::Shape, needle: &str) -> bool {
            match shape {
                egui::Shape::Text(text) => text.galley.text().contains(needle),
                egui::Shape::Vec(shapes) => shapes.iter().any(|s| has_text(s, needle)),
                _ => false,
            }
        }
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let _ = layout_at(&mut app, &ctx, 1200.0);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                ..Default::default()
            },
            |ctx| {
                app.draw_central_panel(ctx);
            },
        );
        assert!(
            output
                .shapes
                .iter()
                .any(|s| has_text(&s.shape, ADD_TRACK_LABEL)),
            "the probe sees the rows' text"
        );
        assert!(!output.shapes.iter().any(|s| has_text(&s.shape, "\u{2630}")));
        let _ = std::fs::remove_file(path);
    }

    /// Every shape of `shapes`, nested `Vec`s flattened.
    fn flat_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Shape> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                other => out.push(other.clone()),
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|s| walk(&s.shape, &mut out));
        out
    }

    /// Mute lights `mute_active` for a user mute, the dimmer `mute_by_solo`
    /// for a track only silenced by someone else's Solo.
    #[test]
    fn mute_shows_a_dimmer_red_when_only_another_tracks_solo_silences_it() {
        let ctx = crate::fonts::context();
        let frame_fills = |app: &mut SlimphonicApp| {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 700.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    app.draw_central_panel(ctx);
                },
            );
            let fills: Vec<_> = flat_shapes(&output.shapes)
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Rect(r) => Some(r.fill),
                    _ => None,
                })
                .collect();
            (
                fills.contains(&theme::palette().mute_active),
                fills.contains(&theme::palette().mute_by_solo),
            )
        };
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let a = app.add_empty_instrument_track();
        let b = app.add_empty_instrument_track();
        assert_eq!(frame_fills(&mut app), (false, false), "neither");
        app.tracks[a].muted = true;
        assert_eq!(frame_fills(&mut app), (true, false), "user-muted");
        app.tracks[a].muted = false;
        app.tracks[b].solo = true;
        app.recompute_daw_mutes();
        assert_eq!(frame_fills(&mut app), (false, true), "solo-muted");
    }

    /// Select an Instrument inside a Group: the Group's row paints the dimmed
    /// background but its name pill stays unlit; the Instrument's pill
    /// lights; the Group's bar on the Instrument is lit.
    #[test]
    fn a_highlighted_group_row_paints_the_dim_background_and_an_unlit_pill() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let first = app.add_empty_instrument_track();
        let inst = app.tracks[first].id;
        let group = app.group_tracks(&[inst]).expect("grouped");
        assert_eq!(app.track_order()[..2], [group, inst]);
        app.click_track(1, crate::track_selection::ClickMods::Plain);
        assert!(app.selection.contains(inst) && !app.selection.contains(group));

        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                ..Default::default()
            },
            |ctx| {
                app.draw_central_panel(ctx);
            },
        );
        let shapes = flat_shapes(&output.shapes);
        let visuals = theme::daw_visuals();
        let fills_in = |area: egui::Rect, fill: egui::Color32| {
            shapes.iter().any(|s| match s {
                egui::Shape::Rect(r) => r.fill == fill && area.contains_rect(r.rect),
                _ => false,
            })
        };
        let group_bg = selected_row_color(&visuals, &app.tracks[0]);
        let inst_bg = selected_row_color(&visuals, &app.tracks[1]);
        let pill = |i: usize| {
            egui::Rect::from_center_size(name_pos(&probe, i), egui::vec2(NAME_COL_WIDTH, KNOB_SIZE))
                .expand(2.0)
        };
        // Dim background on both rows.
        assert!(fills_in(probe.rows[0].0.expand(1.0), group_bg));
        assert!(fills_in(probe.rows[1].0.expand(1.0), inst_bg));
        // The pill: lit only on the selected Instrument.
        assert!(!fills_in(pill(0), track_color(&app.tracks[0])));
        assert!(fills_in(pill(1), track_color(&app.tracks[1])));
        // The Instrument's bar is the Group's dimmed colour.
        let gutter = egui::Rect::from_min_size(
            probe.rows[1].0.min,
            egui::vec2(HEADER_GUTTER_WIDTH, probe.rows[1].0.height()),
        );
        assert!(fills_in(gutter, group_bg));
    }

    /// Plan 1.9 on a real frame: a Group > Instrument > Linked Automation
    /// chain, the Group selected. The linked track's gutter holds two
    /// bars (the Group's lit, the Instrument's plain), the Instrument's one
    /// (lit), the Group's none; names and lanes keep the x of top-level
    /// tracks of the same kind and name.
    #[test]
    /// Every kind's lane starts at the ruler's left edge at every scale:
    /// at 1.5 an Instrument's and an Automation track's header used to end
    /// a pixel later than a Samples track's, and their lanes followed it.
    fn every_kinds_lane_starts_at_the_ruler() {
        use crate::InstrumentKind;
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        for kind in [
            InstrumentKind::TriadicSynth,
            InstrumentKind::Sample,
            InstrumentKind::Recording,
            InstrumentKind::Bus,
            InstrumentKind::Sampler,
        ] {
            let i = app.add_track(kind);
            if kind == InstrumentKind::Sample {
                let path = crate::app_samples::sample_clip_instance_tests::temp_wav(
                    "lane_align",
                    44100,
                    4410,
                );
                app.create_sample_instance(i, &path, 0.0);
                std::fs::remove_file(&path).ok();
            }
        }
        app.add_automation_track();
        app.add_group_track();
        for ppp in [1.0, 1.25, 1.5, 2.0] {
            let ctx = crate::fonts::context_at(ppp);
            let probe = layout_at(&mut app, &ctx, 1200.0);
            let lefts: Vec<(crate::TrackKind, f32)> = app
                .tracks
                .iter()
                .zip(&probe.rows)
                .map(|(t, (_, lane))| (t.kind, lane.left()))
                .collect();
            assert!(
                lefts.iter().all(|(_, x)| *x == probe.ruler.left()),
                "at {ppp}x the ruler starts at {} but the lanes at {lefts:?}",
                probe.ruler.left()
            );
        }
    }

    #[test]
    fn a_depth_two_row_paints_two_bars_and_nothing_moves() {
        use super::indent::{bar_fill, BarRole};
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let first = app.add_empty_instrument_track();
        let inst = app.tracks[first].id;
        app.add_empty_instrument_track();
        app.add_automation_track();
        let group = app.group_tracks(&[inst]).expect("grouped");
        let linked = app.add_automation_for(inst, true).expect("linked");
        let ids = app.track_order();
        let (top_inst, free_auto) = (ids[3], ids[4]);
        assert_eq!(ids[..3], [group, inst, linked]);
        for (id, name) in [
            (inst, "Same"),
            (top_inst, "Same"),
            (linked, "Auto"),
            (free_auto, "Auto"),
        ] {
            app.tracks.iter_mut().find(|t| t.id == id).unwrap().name = name.into();
        }
        app.click_track(0, crate::track_selection::ClickMods::Plain);
        assert!(app.selection.contains(group) && !app.selection.contains(inst));

        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                ..Default::default()
            },
            |ctx| {
                app.draw_central_panel(ctx);
            },
        );
        let shapes = flat_shapes(&output.shapes);
        let visuals = theme::daw_visuals();
        // The bar and the selected Group's row background are one colour.
        let group_bg = selected_row_color(&visuals, &app.tracks[0]);
        let lit = bar_fill(&visuals, BarRole::ParentLit, group_bg);
        let plain = bar_fill(&visuals, BarRole::Plain, egui::Color32::TRANSPARENT);
        // Filled rects inside row `i`'s gutter, left to right.
        let gutter_rects = |i: usize| {
            let row = probe.rows[i].0;
            let gutter =
                egui::Rect::from_min_size(row.min, egui::vec2(HEADER_GUTTER_WIDTH, row.height()));
            let mut rects: Vec<(egui::Rect, egui::Color32)> = shapes
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Rect(r)
                        if gutter.contains_rect(r.rect) && r.rect.width() < HEADER_GUTTER_WIDTH =>
                    {
                        Some((r.rect, r.fill))
                    }
                    _ => None,
                })
                .collect();
            rects.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
            rects
        };
        assert!(gutter_rects(0).is_empty(), "the Group is level 0");
        let one = gutter_rects(1);
        assert_eq!(one.iter().map(|r| r.1).collect::<Vec<_>>(), vec![lit]);
        let two = gutter_rects(2);
        assert_eq!(
            two.iter().map(|r| r.1).collect::<Vec<_>>(),
            vec![lit, plain]
        );
        assert_eq!(two[0].0.left(), probe.rows[2].0.left());
        assert_eq!(two[0].0.x_range(), one[0].0.x_range(), "level 1 lines up");
        assert!(two[0].0.right() < two[1].0.left(), "side by side, apart");
        assert!(gutter_rects(3).is_empty() && gutter_rects(4).is_empty());

        // Lanes and names keep their x.
        let lane_left = probe.rows[0].1.left();
        assert!(probe.rows.iter().all(|(_, lane)| lane.left() == lane_left));
        let name_x = |i: usize, name: &str| {
            let row = probe.rows[i].0;
            shapes
                .iter()
                .find_map(|s| match s {
                    egui::Shape::Text(t)
                        if t.galley.text() == name && row.y_range().contains(t.pos.y) =>
                    {
                        Some(t.pos.x)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("row {i} draws {name}"))
        };
        assert_eq!(name_x(1, "Same"), name_x(3, "Same"));
        assert_eq!(name_x(2, "Auto"), name_x(4, "Auto"));

        // Dissolving the Group moves its members up a level, and their
        // bars follow: the Instrument has none, its linked track one.
        assert!(app.ungroup_tracks(&[group], crate::routing_graph::LeaveMode::Reroute));
        let bars = |id: u64| {
            super::indent::indent_bars(
                &app.tracks,
                id,
                |_| false,
                egui::Rect::ZERO,
                HEADER_GUTTER_WIDTH,
                app.track_layout_config.indent_bar_width,
            )
            .len()
        };
        assert_eq!((bars(inst), bars(linked)), (0, 1));
    }

    /// One frame with `key` pressed under `modifiers`, through the main
    /// window's rename shortcut as `update` runs it, the Browser inactive
    /// (as after a click outside it).
    fn key_frame(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        app.browser_active = false;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            modifiers,
            events: vec![egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            app.handle_rename_shortcut(ctx);
            app.draw_central_panel(ctx);
        });
    }

    /// F2 and Ctrl/Cmd+R, the two rename shortcuts.
    const RENAME_KEYS: [(egui::Key, egui::Modifiers); 2] = [
        (egui::Key::F2, egui::Modifiers::NONE),
        (egui::Key::R, egui::Modifiers::COMMAND),
    ];

    /// A position on some placed clip's body, found by clicking across
    /// the lanes; that placement is left selected. The click is forgotten,
    /// so the next one there is a single click, not a double.
    fn a_placement_pos(app: &mut SlimphonicApp, ctx: &egui::Context) -> egui::Pos2 {
        frame(app, ctx, Vec::new());
        for y in (40..400).step_by(15) {
            for x in (150..1190).step_by(20) {
                let pos = egui::pos2(x as f32, y as f32);
                click(app, ctx, pos);
                if app.selected_clip_instance().is_some() {
                    ctx.data_mut(|d| {
                        d.remove::<crate::ui::list_click::ClickTracker>(egui::Id::new(
                            "slimphonic_list_click",
                        ))
                    });
                    frame(app, ctx, Vec::new());
                    return pos;
                }
            }
        }
        panic!("no click selected a placement");
    }

    /// The library clip the selected placement places.
    fn selected_clip(app: &SlimphonicApp) -> ClipRef {
        let (idx, sel) = app
            .selected_clip_instance()
            .expect("a placement is selected");
        app.tracks[idx]
            .placed_clip(sel.kind, sel.instance_id)
            .unwrap()
    }

    /// Holds the primary button at `pos` past the long-press delay.
    /// A Shift+click at `pos`, press and release on separate frames with
    /// Shift held throughout, then a plain frame.
    fn shift_click(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
        let shift = egui::Modifiers::SHIFT;
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: shift,
        };
        let t0 = ctx.input(|i| i.time) + 1.0;
        let run = |app: &mut SlimphonicApp, time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                time: Some(time),
                modifiers: shift,
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.draw_central_panel(ctx);
            });
        };
        run(app, t0, vec![egui::Event::PointerMoved(pos)]);
        run(app, t0 + 0.05, vec![button(true)]);
        run(app, t0 + 0.1, vec![button(false)]);
        frame_at(app, ctx, t0 + 0.5, Vec::new());
    }

    /// A Ctrl+click on each of `spots`' placements after a plain click on
    /// the first: the selection, as the ids it holds.
    fn select_placements(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        spots: &[egui::Pos2],
        mods: egui::Modifiers,
    ) {
        click(app, ctx, spots[0]);
        for pos in &spots[1..] {
            click_with(app, ctx, *pos, egui::PointerButton::Primary, mods);
        }
    }

    /// A right-button click at `pos` with `mods` held, through the eraser's own per-frame pass.
    fn right_click_with(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        pos: egui::Pos2,
        mods: egui::Modifiers,
    ) {
        let secondary = egui::PointerButton::Secondary;
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: secondary,
            pressed,
            modifiers: mods,
        };
        let run = |app: &mut SlimphonicApp, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                modifiers: mods,
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.update_eraser(ctx);
                app.draw_central_panel(ctx);
            });
        };
        run(app, vec![egui::Event::PointerMoved(pos), press(true)]);
        run(app, vec![press(false)]);
        run(app, Vec::new());
    }

    #[test]
    fn a_right_button_eraser_press_clears_the_clip_selection_hit_or_miss() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let spots = placement_centres(&mut app, &ctx);
            select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
            assert_eq!(app.clip_selection.len(), 2);
            let probe = layout_at(&mut app, &ctx, 1200.0);
            right_click_with(
                &mut app,
                &ctx,
                empty_lane_pos(&probe, 2),
                egui::Modifiers::NONE,
            );
            assert!(app.clip_selection.is_empty(), "a miss clears it");

            select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
            let before = placement_count(&app);
            right_click_with(&mut app, &ctx, spots[2], egui::Modifiers::NONE);
            assert_eq!(placement_count(&app), before - 1, "the hit clip is erased");
            assert!(app.clip_selection.is_empty(), "and the selection ends");
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_shift_right_click_that_opens_the_menu_keeps_the_clip_selection() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let spots = placement_centres(&mut app, &ctx);
            select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
            let probe = layout_at(&mut app, &ctx, 1200.0);
            right_click_with(
                &mut app,
                &ctx,
                empty_lane_pos(&probe, 2),
                egui::Modifiers::SHIFT,
            );
            assert_eq!(app.clip_selection.len(), 2);
            let _ = std::fs::remove_file(path);
        });
    }

    /// The populated app's Sample track lane and the screen span of its clip at beat 1.
    fn sample_clip_box(app: &mut SlimphonicApp, ctx: &egui::Context) -> (egui::Rect, f32, f32) {
        let probe = layout_at(app, ctx, 1200.0);
        let lane = probe.rows[2].1;
        let view = view_of(app);
        let inst = &app.tracks[2].sample_instances[0];
        let len = inst.length_beats(&app.sample_library, app.tempo_bpm);
        (
            lane,
            view.beat_to_x(lane, inst.start_beat),
            view.beat_to_x(lane, inst.start_beat + len),
        )
    }

    #[test]
    fn a_right_press_on_a_fade_handle_resets_it_and_erases_nothing() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            assert_eq!(
                crate::controls::current().rmb_on_item(&egui::Modifiers::NONE),
                crate::controls::RmbAction::Delete,
                "an eraser scheme"
            );
            app.tracks[2].sample_instances[0].fade_in.manual_secs = Some(0.5);
            app.tracks[2].sample_instances[0].gain_db = -6.0;
            let (lane, x0, x1) = sample_clip_box(&mut app, &ctx);
            assert!(x1 - x0 > 60.0, "wide enough for the semicircle");
            let foot = view_of(&app).beat_to_x(lane, 1.0 + 0.5 * app.tempo_bpm / 60.0);
            let triangle = egui::pos2(foot + 2.0, lane.top() + 5.0);
            let semicircle = egui::pos2((x0 + x1) / 2.0, lane.bottom() - 4.0);
            let before = placement_count(&app);

            right_click_with(&mut app, &ctx, triangle, egui::Modifiers::NONE);
            assert_eq!(placement_count(&app), before, "the clip stays");
            assert_eq!(app.tracks[2].sample_instances[0].fade_in.manual_secs, None);

            right_click_with(&mut app, &ctx, semicircle, egui::Modifiers::NONE);
            assert_eq!(placement_count(&app), before, "the clip stays");
            assert_eq!(app.tracks[2].sample_instances[0].gain_db, 0.0);

            // Off the handles the same press still erases.
            right_click_with(
                &mut app,
                &ctx,
                egui::pos2((x0 + x1) / 2.0, lane.center().y),
                egui::Modifiers::NONE,
            );
            assert_eq!(placement_count(&app), before - 1);
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_pointer_drag_on_a_fade_triangle_changes_the_fade() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            app.tracks[2].sample_instances[0].fade_in.manual_secs = Some(0.5);
            let (lane, _, _) = sample_clip_box(&mut app, &ctx);
            let foot = view_of(&app).beat_to_x(lane, 1.0 + 0.5 * app.tempo_bpm / 60.0);
            let start = egui::pos2(foot + 2.0, lane.top() + 5.0);
            drag_with(
                &mut app,
                &ctx,
                start,
                start + egui::vec2(30.0, 0.0),
                egui::Modifiers::NONE,
            );
            let secs = app.tracks[2].sample_instances[0]
                .fade_in
                .manual_secs
                .expect("manual");
            assert!(secs > 0.5, "dragged longer: {secs}");
            assert_eq!(
                app.tracks[2].sample_instances[0].start_beat, 1.0,
                "not moved"
            );
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_pointer_drag_on_the_semicircle_changes_the_gain_in_one_undo_step() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let (lane, x0, x1) = sample_clip_box(&mut app, &ctx);
            let start = egui::pos2((x0 + x1) / 2.0, lane.bottom() - 4.0);
            let steps = app.app_undo_stack.len();
            drag_with(
                &mut app,
                &ctx,
                start,
                start + egui::vec2(0.0, -16.0),
                egui::Modifiers::NONE,
            );
            let gain = app.tracks[2].sample_instances[0].gain_db;
            assert!(gain > 1.0, "dragged up raises it: {gain}");
            assert_eq!(
                app.tracks[2].sample_instances[0].start_beat, 1.0,
                "not moved"
            );
            assert_eq!(app.app_undo_stack.len(), steps + 1, "one step");
            app.undo();
            assert_eq!(app.tracks[2].sample_instances[0].gain_db, 0.0);
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn dragging_the_lower_right_grip_stretches_and_is_one_undo_step() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let (lane, _, x1) = sample_clip_box(&mut app, &ctx);
            let before = app.tracks[2].sample_instances[0].length_beats(&app.sample_library, 120.0);
            let start = egui::pos2(x1 - 4.0, lane.bottom() - 4.0);
            let steps = app.app_undo_stack.len();
            drag_with(
                &mut app,
                &ctx,
                start,
                start + egui::vec2(40.0, 0.0),
                egui::Modifiers::NONE,
            );
            let inst = &app.tracks[2].sample_instances[0];
            let crate::clip_mix::ClipStretch::Ratio(ratio) = inst.stretch else {
                panic!("stretched: {:?}", inst.stretch);
            };
            assert!(ratio > 1.0, "dragged out lengthens: {ratio}");
            assert_eq!(inst.start_beat, 1.0, "the start stays");
            let after = inst.length_beats(&app.sample_library, app.tempo_bpm);
            assert!(after > before, "{after} vs {before}");
            assert_eq!(app.app_undo_stack.len(), steps + 1, "one step");
            app.undo();
            let inst = &app.tracks[2].sample_instances[0];
            assert_eq!(inst.stretch, crate::clip_mix::ClipStretch::Off);
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn dragging_the_edge_still_crops() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let (lane, _, x1) = sample_clip_box(&mut app, &ctx);
            let before = app.tracks[2].sample_instances[0].length_beats(&app.sample_library, 120.0);
            let start = egui::pos2(x1 - 2.0, lane.center().y);
            drag_with(
                &mut app,
                &ctx,
                start,
                start - egui::vec2(30.0, 0.0),
                egui::Modifiers::NONE,
            );
            let inst = &app.tracks[2].sample_instances[0];
            assert_eq!(inst.stretch, crate::clip_mix::ClipStretch::Off);
            assert!(inst.length_beats(&app.sample_library, 120.0) < before);
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn the_grip_needs_a_wide_enough_clip() {
        let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 60.0));
        let clip = |w: f32| egui::Rect::from_min_size(egui::pos2(50.0, 5.0), egui::vec2(w, 50.0));
        let min = fade_handles::MIN_GAIN_CLIP_PX;
        assert_eq!(
            stretch_grips::grip_rects(clip(min - 1.0), lane, min),
            [None, None]
        );
        let [left, right] = stretch_grips::grip_rects(clip(min), lane, min);
        assert!(left.is_some() && right.is_some());
        // A clip running off the lane's edge has no grip there.
        let off = egui::Rect::from_min_size(egui::pos2(-20.0, 5.0), egui::vec2(60.0, 50.0));
        let [left, right] = stretch_grips::grip_rects(off, lane, min);
        assert!(left.is_none() && right.is_some());
    }

    #[test]
    fn the_eraser_skips_the_grip() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let (lane, _, x1) = sample_clip_box(&mut app, &ctx);
            let before = placement_count(&app);
            let grip = egui::pos2(x1 - 4.0, lane.bottom() - 4.0);
            right_click_with(&mut app, &ctx, grip, egui::Modifiers::NONE);
            assert_eq!(placement_count(&app), before, "the clip stays");
            assert_eq!(
                app.tracks[2].sample_instances[0].stretch,
                crate::clip_mix::ClipStretch::Off
            );
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn clicking_the_strip_of_a_covered_clip_selects_it_and_moving_it_brings_it_to_the_top() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let lower = app.tracks[2].sample_instances[0].id;
            app.create_sample_instance(2, &path, 1.0);
            let upper = app.tracks[2].sample_instances[1].id;
            let (lane, x0, _) = sample_clip_box(&mut app, &ctx);
            // Off the middle: once selected, the semicircle sits there.
            let strip = egui::pos2(x0 + 12.0, lane.bottom() - 2.0);
            click(&mut app, &ctx, strip);
            let (_, sel) = app.selected_clip_instance().expect("selected");
            assert_eq!(
                sel.instance_id, lower,
                "the covered clip, not the one above"
            );
            // Moving it puts it on top.
            drag(&mut app, &ctx, strip, strip + egui::vec2(60.0, 0.0), 0.2);
            let order: Vec<u64> = app.tracks[2]
                .sample_instances
                .iter()
                .map(|c| c.id)
                .collect();
            let starts: Vec<f32> = app.tracks[2]
                .sample_instances
                .iter()
                .map(|c| c.start_beat)
                .collect();
            assert_eq!(order, vec![upper, lower], "{starts:?}");
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_ctrl_click_on_a_second_clip_selects_both() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let spots = placement_centres(&mut app, &ctx);
            select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
            assert_eq!(app.clip_selection.len(), 2);
            assert_eq!(app.clip_selection_resolved().len(), 2);
            assert!(app.clip_rename.target().is_none(), "no rename");
            let _ = std::fs::remove_file(path);
        });
    }

    /// A primary drag from `start` to `end` with `mods` held throughout.
    fn drag_with(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        start: egui::Pos2,
        end: egui::Pos2,
        mods: egui::Modifiers,
    ) {
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: mods,
        };
        let run = |app: &mut SlimphonicApp, time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                time: Some(time),
                modifiers: mods,
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.draw_central_panel(ctx);
            });
        };
        let t0 = ctx.input(|i| i.time) + 1.0;
        run(
            app,
            t0,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        for step in 1..=20 {
            let pos = start + (end - start) * (step as f32 / 20.0);
            run(
                app,
                t0 + step as f64 * 0.05,
                vec![egui::Event::PointerMoved(pos)],
            );
        }
        run(app, t0 + 1.1, vec![button(end, false)]);
        run(app, t0 + 1.2, Vec::new());
    }

    /// The box that spans rows 2 and 3 of the populated app, from the empty
    /// right of row 2 to the left edge of the Sampler clip in row 3.
    fn box_over_rows_two_and_three(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
    ) -> (egui::Pos2, egui::Pos2) {
        let spots = placement_centres(app, ctx);
        let probe = layout_at(app, ctx, 1200.0);
        let start = empty_lane_pos(&probe, 2);
        // spots[1] is the Sampler clip (beats 1-3, track 2), spots[2] the
        // Recording clip (beats 2-4, track 3): both reach right of the
        // Sampler clip's centre.
        (start, egui::pos2(spots[1].x, spots[2].y))
    }

    #[test]
    fn a_box_from_an_empty_lane_selects_the_clips_it_overlaps_on_every_row() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let (start, end) = box_over_rows_two_and_three(&mut app, &ctx);
            let tracks_before = app.selection.track_ids().to_vec();
            drag_with(&mut app, &ctx, start, end, egui::Modifiers::NONE);
            let mut rows: Vec<usize> = app
                .clip_selection_resolved()
                .iter()
                .map(|(idx, _, _)| *idx)
                .collect();
            rows.sort();
            assert_eq!(
                rows,
                vec![2, 3],
                "the MIDI and automation clips are outside"
            );
            assert_eq!(
                app.selection.track_ids(),
                &tracks_before[..],
                "tracks untouched"
            );
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_box_with_the_selection_modifier_adds_to_the_selection() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let spots = placement_centres(&mut app, &ctx);
            click(&mut app, &ctx, spots[0]);
            assert_eq!(app.clip_selection.len(), 1);
            let (start, end) = box_over_rows_two_and_three(&mut app, &ctx);
            drag_with(&mut app, &ctx, start, end, egui::Modifiers::COMMAND);
            let mut rows: Vec<usize> = app
                .clip_selection_resolved()
                .iter()
                .map(|(idx, _, _)| *idx)
                .collect();
            rows.sort();
            assert_eq!(rows, vec![0, 2, 3]);
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_click_on_an_empty_lane_clears_the_clip_selection_and_steers_the_browser() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let spots = placement_centres(&mut app, &ctx);
            click(&mut app, &ctx, spots[0]);
            assert_eq!(app.clip_selection.len(), 1);
            let probe = layout_at(&mut app, &ctx, 1200.0);
            app.left_tab = crate::ui::LeftTab::Samples;
            click(&mut app, &ctx, empty_lane_pos(&probe, 2));
            assert!(app.clip_selection.is_empty());
            assert_eq!(app.left_tab, crate::ui::LeftTab::Clips);
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_box_starting_below_the_last_track_reaches_up_into_its_clip() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
            let samples = app.add_track(InstrumentKind::Sample);
            let path = temp_wav("box_below_last_track", 44100, 44100);
            app.create_sample_instance(samples, &path, 1.0);
            app.selection = crate::Selection::None;
            let ctx = crate::fonts::context();
            let spots = placement_centres(&mut app, &ctx);
            let probe = layout_at(&mut app, &ctx, 1200.0);
            let start = egui::pos2(
                probe.rows[0].1.right() - 40.0,
                probe.add_slot.bottom() + 100.0,
            );
            drag_with(&mut app, &ctx, start, spots[0], egui::Modifiers::NONE);
            assert_eq!(app.clip_selection.len(), 1);
            assert!(
                !matches!(app.dragging, Some(DragPayload::TrackReorder { .. })),
                "no reorder drag"
            );
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_box_drag_starts_no_track_reorder() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let order = app.track_order();
            let (start, end) = box_over_rows_two_and_three(&mut app, &ctx);
            drag_with(&mut app, &ctx, start, end, egui::Modifiers::NONE);
            assert!(app.dragging.is_none());
            assert_eq!(app.track_order(), order);
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_ctrl_shift_click_selects_every_clip_in_the_box_between_two_clips() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let spots = placement_centres(&mut app, &ctx);
            // spots: the MIDI clip (track 0), the Sampler clip (track 2, beats
            // 1-3), the Recording clip (track 3, beats 2-4), the automation
            // clip (track 4, beats 0-4).
            click(&mut app, &ctx, spots[0]);
            click_with(
                &mut app,
                &ctx,
                spots[2],
                egui::PointerButton::Primary,
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            );
            let tracks: Vec<usize> = app
                .clip_selection_resolved()
                .iter()
                .map(|(idx, _, _)| *idx)
                .collect();
            assert_eq!(tracks.len(), 3, "{tracks:?}");
            assert!(tracks.contains(&0) && tracks.contains(&2) && tracks.contains(&3));
            assert!(
                !tracks.contains(&4),
                "the automation track is outside the box"
            );
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_plain_click_on_another_clip_reduces_the_selection_to_it() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let spots = placement_centres(&mut app, &ctx);
            select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
            assert_eq!(app.clip_selection.len(), 2);
            click(&mut app, &ctx, spots[2]);
            assert_eq!(app.clip_selection.len(), 1);
            assert_eq!(app.selected_clip_instance().map(|(idx, _)| idx), Some(3));
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn delete_removes_every_selected_clip_as_one_undo_step() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let spots = placement_centres(&mut app, &ctx);
            select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
            let before = placement_count(&app);
            let depth = app.app_undo_stack.len();
            frame(&mut app, &ctx, key(egui::Key::Delete));
            assert_eq!(placement_count(&app), before - 2);
            assert!(app.clip_selection.is_empty());
            assert_eq!(app.app_undo_stack.len(), depth + 1, "one undo step");
            app.undo();
            assert_eq!(placement_count(&app), before);
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn a_box_select_with_nothing_loaded_selects_and_delete_removes_the_clips() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            app.loaded_clip = None;
            app.clip_selection.clear();
            let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
            app.box_select_clips(&ids, 0.0, 16.0, false);
            let n = app.clip_selection.len();
            assert!(n >= 2, "the box caught clips");
            assert!(app.loaded_clip.is_none());
            assert_eq!(app.clip_selection_resolved().len(), n);
            assert!(app.selected_clip_instance().is_some(), "focus is live");
            let before = placement_count(&app);
            frame(&mut app, &ctx, key(egui::Key::Delete));
            assert_eq!(placement_count(&app), before - n);
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn select_all_without_a_loaded_clip_is_deletable() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            app.loaded_clip = None;
            app.select_all_clips();
            assert!(app.loaded_clip.is_none());
            assert!(app.selected_clip_instance().is_some());
            frame(&mut app, &ctx, key(egui::Key::Delete));
            assert_eq!(placement_count(&app), 0);
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn dragging_a_clip_edge_is_one_undo_step_that_restores_the_length() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let before = placement_spans(&mut app, &ctx);
            let right_edge = placement_edge_points(&mut app, &ctx)[3];
            let depth = app.app_undo_stack.len();
            drag(
                &mut app,
                &ctx,
                right_edge,
                right_edge + egui::vec2(60.0, 0.0),
                0.2,
            );
            let after = placement_spans(&mut app, &ctx);
            assert!(after[1].1 > before[1].1 + 10.0, "the right edge moved out");
            assert_eq!(app.app_undo_stack.len(), depth + 1, "one undo step");
            app.undo();
            let restored = placement_spans(&mut app, &ctx);
            assert_eq!(restored, before, "undo restores the length, others stay");
            let _ = std::fs::remove_file(path);
        });
    }

    #[test]
    fn the_clip_menus_remove_deletes_only_the_clicked_member() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let spots = placement_centres(&mut app, &ctx);
            select_placements(&mut app, &ctx, &spots[..2], egui::Modifiers::COMMAND);
            let before = placement_count(&app);
            let members = app.clip_selection_resolved();
            let (idx, sel, _) = members[0];
            let (_, kept, _) = members[1];
            app.remove_clip_instance(idx, sel.kind, sel.instance_id);
            app.prune_clip_selection();
            assert_eq!(placement_count(&app), before - 1);
            assert!(!app.clip_selection.contains(&sel), "the removed clip left");
            assert!(
                app.clip_selection.contains(&kept),
                "the other stays selected"
            );
            let _ = std::fs::remove_file(path);
        });
    }

    /// A Ctrl+click (the selection modifier) on a placement, on an empty selection
    /// selects it, and never renames.
    #[test]
    fn a_ctrl_click_on_a_placement_selects_it_without_renaming() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let pos = a_placement_pos(&mut app, &ctx);
        app.clip_selection.clear();
        click_with(
            &mut app,
            &ctx,
            pos,
            egui::PointerButton::Primary,
            egui::Modifiers::COMMAND,
        );
        assert!(app.selected_clip_instance().is_some(), "selected");
        assert!(app.clip_rename.target().is_none(), "no rename");
        let _ = std::fs::remove_file(path);
    }

    /// The rename click (Shift+click by default) on a placement renames its
    /// library clip, the popup just above the placement.
    #[test]
    fn a_shift_click_on_a_placement_opens_the_clip_rename_just_above_it() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let pos = a_placement_pos(&mut app, &ctx);
        let clip = selected_clip(&app);
        app.clip_selection.clear();
        shift_click(&mut app, &ctx, pos);
        assert_eq!(app.clip_rename.target(), Some(&clip));
        let anchor = app.clip_rename_anchor.expect("anchored to the placement");
        assert!(anchor.contains(pos), "{anchor:?} holds {pos:?}");
        let popup = ctx
            .memory(|m| m.area_rect(egui::Id::new("clip_rename_popup")))
            .expect("the popup drew");
        assert!(
            popup.bottom() <= anchor.top() || popup.top() >= anchor.bottom(),
            "{popup:?} beside {anchor:?}, not over it"
        );
        assert!(
            (popup.center().x - anchor.center().x).abs() < 1.0
                || popup.left() <= 0.5
                || popup.right() >= 1199.5,
            "centered on the clip unless at a screen edge: {popup:?} {anchor:?}"
        );
        let _ = std::fs::remove_file(path);
    }

    /// F2 and Ctrl+R rename the selected placement's library clip (the
    /// same popup, above the placement); Enter commits it.
    #[test]
    fn the_rename_shortcut_renames_the_selected_placements_clip() {
        for (k, modifiers) in RENAME_KEYS {
            let (mut app, path) = populated_app();
            let ctx = crate::fonts::context();
            let pos = a_placement_pos(&mut app, &ctx);
            let clip = selected_clip(&app);
            key_frame(&mut app, &ctx, k, modifiers);
            assert_eq!(app.clip_rename.target(), Some(&clip), "{k:?}");
            let anchor = app.clip_rename_anchor.expect("anchored");
            assert!(anchor.contains(pos), "{k:?}: {anchor:?} holds {pos:?}");
            *app.clip_rename.buffer_mut() = "Renamed".to_string();
            frame(&mut app, &ctx, key(egui::Key::Enter));
            assert!(app.clip_rename.target().is_none(), "{k:?}: committed");
            let name = app.clip_libraries().name(clip).unwrap();
            assert!(name.starts_with("Renamed"), "{k:?}: {name}");
            let _ = std::fs::remove_file(path);
        }
    }

    /// F2 and Ctrl+R rename every selected track, the field on the focus
    /// track, unique names, one undo step.
    #[test]
    fn the_rename_shortcut_renames_every_selected_track_as_one_undo_step() {
        for (k, modifiers) in RENAME_KEYS {
            let (mut app, ctx, _) = buses(4);
            app.click_track(0, crate::track_selection::ClickMods::Plain);
            app.click_track(2, crate::track_selection::ClickMods::Toggle);
            let (first, focus) = (app.tracks[0].id, app.tracks[2].id);
            let untouched = (app.tracks[1].name.clone(), app.tracks[3].name.clone());
            key_frame(&mut app, &ctx, k, modifiers);
            assert!(
                app.track_rename.is(&focus),
                "{k:?}: the field is on the focus track"
            );
            assert_eq!(app.track_rename_group, vec![first, focus]);
            let undo_depth = app.app_undo_stack.len();
            *app.track_rename.buffer_mut() = "Drums".to_string();
            frame(&mut app, &ctx, key(egui::Key::Enter));
            let (a, b) = (app.tracks[0].name.clone(), app.tracks[2].name.clone());
            assert!(a.starts_with("Drums") && b.starts_with("Drums"), "{a}, {b}");
            assert_ne!(a, b, "unique");
            assert_eq!(
                (app.tracks[1].name.clone(), app.tracks[3].name.clone()),
                untouched
            );
            assert_eq!(app.app_undo_stack.len(), undo_depth + 1, "one undo step");
        }
    }

    /// A track click after a placement click makes the tracks what the
    /// shortcut renames.
    #[test]
    fn after_a_track_click_the_shortcut_renames_the_track_not_the_placement() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        a_placement_pos(&mut app, &ctx);
        assert!(app.selected_clip_instance().is_some());
        app.click_track(1, crate::track_selection::ClickMods::Plain);
        key_frame(&mut app, &ctx, egui::Key::F2, egui::Modifiers::NONE);
        assert!(app.clip_rename.target().is_none());
        assert!(app.track_rename.is(&app.tracks[1].id));
        let _ = std::fs::remove_file(path);
    }

    /// Not while a text field has focus: there F2 and Ctrl+R are the
    /// field's.
    #[test]
    fn the_rename_shortcut_waits_while_a_text_field_has_focus() {
        let (mut app, ctx, _) = buses(2);
        app.click_track(0, crate::track_selection::ClickMods::Plain);
        let mut text = String::new();
        for events in [Vec::new(), key(egui::Key::F2)] {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::Window::new("field").show(ctx, |ui| {
                    ui.text_edit_singleline(&mut text).request_focus();
                });
                app.handle_rename_shortcut(ctx);
                app.draw_central_panel(ctx);
            });
        }
        assert!(app.track_rename.target().is_none());
    }

    /// The rename click (Shift+click by default) on any track kind's name
    /// renames that track, selected or not.
    #[test]
    fn a_shift_click_on_every_track_kinds_name_renames_it() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        for i in 0..app.tracks.len() {
            let id = app.tracks[i].id;
            shift_click(&mut app, &ctx, name_pos(&probe, i));
            assert!(
                app.track_rename.is(&id),
                "{:?} track {i}",
                app.tracks[i].kind
            );
            app.track_rename.finish();
            frame(&mut app, &ctx, Vec::new());
        }
        let _ = std::fs::remove_file(path);
    }

    /// A real drag of a free Automation track onto an Instrument's header
    /// links it there; one automating another track is refused: nothing
    /// moves and the status bar says why.
    #[test]
    fn a_free_automation_track_dragged_onto_an_instrument_links_or_snaps_back() {
        let (mut app, ctx, _) = empty_instruments(2);
        let ids = app.track_order();
        let fits = app.add_automation_track();
        let fits = app.tracks[fits].id;
        let foreign = app.add_automation_track();
        app.tracks[foreign].automation_targets = vec![parameters::ParameterId::PluginParam(
            parameters::ParameterOwner::TrackStrip(ids[1]),
            parameters::strip::VOLUME,
        )];
        let foreign = app.tracks[foreign].id;
        app.selection = crate::Selection::None;
        app.app_undo_stack.clear();
        // Rows: ids[0], ids[1], fits, foreign.
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let at = |i: usize, f: f32| {
            let row = probe.rows[i].0;
            egui::pos2(probe.rows[i].1.center().x, row.top() + row.height() * f)
        };
        let order = app.track_order();
        drag(&mut app, &ctx, name_pos(&probe, 3), at(0, 0.5), 0.2);
        assert_eq!(app.track_order(), order, "snapped back");
        assert!(app.app_undo_stack.is_empty());
        let message = app.status_message.clone().unwrap_or_default();
        assert!(message.starts_with("Can't link"), "{message}");

        drag(&mut app, &ctx, name_pos(&probe, 2), at(0, 0.5), 0.2);
        assert_eq!(app.track_order(), vec![ids[0], fits, ids[1], foreign]);
        let linked = app.tracks.iter().find(|t| t.id == fits).unwrap();
        assert_eq!(linked.parent_id, Some(ids[0]));
        assert_eq!(linked.linked_to, Some(ids[0]));
        assert_eq!(app.app_undo_stack.len(), 1);
    }

    /// Right-clicks `pos` and returns what the next frame paints (the menu
    /// last, on top).
    fn right_click_texts(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        pos: egui::Pos2,
    ) -> Vec<(String, egui::Pos2)> {
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        painted_texts(app, ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
        painted_texts(app, ctx, vec![press(false)]);
        painted_texts(app, ctx, Vec::new())
    }

    /// A primary click on the text `label` in `texts`.
    fn click_text(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        texts: &[(String, egui::Pos2)],
        label: &str,
    ) {
        let pos = texts
            .iter()
            .rev()
            .find(|(t, _)| t == label)
            .unwrap_or_else(|| panic!("{label} is painted"))
            .1
            + egui::vec2(4.0, 4.0);
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        painted_texts(app, ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
        painted_texts(app, ctx, vec![press(false)]);
        painted_texts(app, ctx, Vec::new());
    }

    /// "Add Automation" in an Instrument track's menu makes a Linked
    /// Automation Track below it, whose own menu offers Delete only.
    #[test]
    fn add_automation_from_the_menu_and_a_linked_tracks_delete_only_menu() {
        let (mut app, ctx, _) = empty_instruments(2);
        let ids = app.track_order();
        app.app_undo_stack.clear();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let texts = right_click_texts(&mut app, &ctx, name_pos(&probe, 0));
        click_text(&mut app, &ctx, &texts, "Add Automation");
        assert_eq!(app.tracks.len(), 3);
        let linked = &app.tracks[1];
        assert_eq!(linked.kind, crate::TrackKind::Automation);
        assert_eq!(linked.linked_to, Some(ids[0]));
        let linked_id = linked.id;
        assert_eq!(app.app_undo_stack.len(), 1, "one undo step");

        let probe = layout_at(&mut app, &ctx, 1200.0);
        let texts: Vec<(String, egui::Pos2)> =
            right_click_texts(&mut app, &ctx, name_pos(&probe, 1));
        let has = |label: &str| texts.iter().any(|(t, _)| t == label);
        assert!(has("Delete"), "{texts:?}");
        for absent in ["Rename", "Change color", "Add Automation", "Group"] {
            assert!(!has(absent), "{absent} offered on a linked track");
        }
        click_text(&mut app, &ctx, &texts, "Delete");
        assert_eq!(app.track_order(), ids);
        assert!(app.tracks.iter().all(|t| t.id != linked_id));
    }

    /// Freeze and Freeze with effects are in the menu of Instrument, Sample and
    /// Recording tracks, Unfreeze instead on a frozen one, and none of them on
    /// a Bus, Group or Automation track.
    #[test]
    fn the_freeze_entries_are_offered_on_the_kinds_that_can_be_frozen() {
        use crate::TrackKind::*;
        let kinds = [Instrument, Sample, Recording, Bus, Group, Automation];
        let (mut app, ctx, _) = empty_instruments(kinds.len());
        for (track, kind) in app.tracks.iter_mut().zip(kinds) {
            track.kind = kind;
        }
        app.selection = crate::Selection::None;
        for (i, kind) in kinds.into_iter().enumerate() {
            let probe = layout_at(&mut app, &ctx, 1200.0);
            let texts = right_click_texts(&mut app, &ctx, name_pos(&probe, i));
            let has = |label: &str| texts.iter().any(|(t, _)| t == label);
            assert!(has("Delete"), "{kind:?}: the menu is open: {texts:?}");
            let freezable = crate::app_freeze::can_freeze(kind);
            assert_eq!(has("Freeze"), freezable, "{kind:?}");
            assert_eq!(has("Freeze with effects"), freezable, "{kind:?}");
            assert!(!has("Unfreeze"), "{kind:?}");
            // Closed again for the next row.
            click_with(
                &mut app,
                &ctx,
                egui::pos2(1190.0, 690.0),
                egui::PointerButton::Primary,
                egui::Modifiers::NONE,
            );
        }
    }

    /// A frozen track's menu offers Unfreeze in place of the two Freeze
    /// entries, and Freeze on an empty song says there is nothing to freeze.
    #[test]
    fn a_frozen_tracks_menu_offers_unfreeze_and_freeze_checks_the_song() {
        let (mut app, ctx, _) = empty_instruments(1);
        app.selection = crate::Selection::None;
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let texts = right_click_texts(&mut app, &ctx, name_pos(&probe, 0));
        click_text(&mut app, &ctx, &texts, "Freeze");
        assert_eq!(
            app.status_message.as_deref(),
            Some("Nothing to freeze: the song is empty.")
        );
        app.tracks[0].frozen = Some(crate::Frozen {
            render: 1,
            tap: crate::audio::TapPoint::Dry,
            start_beat: 0.0,
            frames: 1,
            sample_rate: 48_000,
            tempo: 120.0,
            meter_denominator: 4,
            song_end_beats: 4.0,
            stale: false,
            stale_why: String::new(),
            baseline: None,
        });
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let texts = right_click_texts(&mut app, &ctx, name_pos(&probe, 0));
        let has = |label: &str| texts.iter().any(|(t, _)| t == label);
        assert!(has("Unfreeze"), "{texts:?}");
        assert!(!has("Freeze") && !has("Freeze with effects"));
    }

    fn frozen_at(tap: crate::audio::TapPoint) -> crate::Frozen {
        crate::Frozen {
            render: 1,
            tap,
            start_beat: 0.0,
            frames: 1,
            sample_rate: 48_000,
            tempo: 120.0,
            meter_denominator: 4,
            song_end_beats: 4.0,
            stale: false,
            stale_why: String::new(),
            baseline: None,
        }
    }

    fn midi_lengths(
        app: &SlimphonicApp,
        row: usize,
    ) -> Vec<crate::clip_placement::PlacementLength> {
        app.tracks[row]
            .midi_instances
            .iter()
            .map(|i| i.placement.length)
            .collect()
    }

    /// A drag, a trim and Delete on a frozen track's clip change nothing and the
    /// Status bar says to unfreeze; once unfrozen the same gestures work.
    #[test]
    fn a_drag_a_trim_and_delete_on_a_frozen_tracks_clip_change_nothing() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (1, 4.0)]);
            let name = app.tracks[0].name.clone();
            let message = format!("Unfreeze {name} to edit it");
            app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Dry));
            let lengths = midi_lengths(&app, 0);

            drag_clip(&mut app, &ctx, (0, 4.0), (0, 8.0), egui::Modifiers::NONE);
            assert_eq!(midi_starts(&app, 0), vec![4.0], "no move");
            assert_eq!(app.status_message.as_deref(), Some(message.as_str()));

            app.status_message = None;
            let probe = layout_at(&mut app, &ctx, 1200.0);
            let view = view_of(&app);
            let edge = lane_point(&view, &probe, 0, 5.99);
            let beyond = lane_point(&view, &probe, 0, 9.0);
            drag_with(&mut app, &ctx, edge, beyond, egui::Modifiers::NONE);
            assert_eq!(midi_lengths(&app, 0), lengths, "no trim");
            assert_eq!(midi_starts(&app, 0), vec![4.0]);
            assert_eq!(app.status_message.as_deref(), Some(message.as_str()));

            app.status_message = None;
            app.clip_selection.extend([sels[0]]);
            app.delete_selected_clips();
            assert_eq!(app.tracks[0].midi_instances.len(), 1, "no delete");
            assert_eq!(app.status_message.as_deref(), Some(message.as_str()));

            // The unfrozen neighbour still edits, by the same gestures.
            let neighbour = midi_lengths(&app, 1);
            let probe = layout_at(&mut app, &ctx, 1200.0);
            let edge = lane_point(&view, &probe, 1, 5.99);
            let beyond = lane_point(&view, &probe, 1, 9.0);
            drag_with(&mut app, &ctx, edge, beyond, egui::Modifiers::NONE);
            assert_ne!(midi_lengths(&app, 1), neighbour, "the trim works elsewhere");
            drag_clip(&mut app, &ctx, (1, 4.0), (1, 2.0), egui::Modifiers::NONE);
            assert_eq!(midi_starts(&app, 1), vec![1.0]);

            // Unfreezing lifts the lock.
            app.tracks[0].frozen = None;
            drag_clip(&mut app, &ctx, (0, 4.0), (0, 8.0), egui::Modifiers::NONE);
            assert_eq!(midi_starts(&app, 0), vec![7.0]);
            app.clip_selection.replace(vec![sels[0]]);
            app.delete_selected_clips();
            assert!(app.tracks[0].midi_instances.is_empty());
        });
    }

    #[test]
    fn nothing_dropped_or_pasted_lands_on_a_frozen_lane() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, _ctx, sels) = clips_on_three_tracks(&[(1, 4.0)]);
            let clip = app.midi_library[0].id;
            app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Wet));
            app.drop_on_track(0, DragPayload::MidiFromLibrary(clip), 8.0, true);
            assert!(
                app.tracks[0].midi_instances.is_empty(),
                "the drop was refused"
            );
            assert!(app
                .status_message
                .as_deref()
                .is_some_and(|m| m.starts_with("Unfreeze ")));

            app.status_message = None;
            app.clip_selection.replace(vec![sels[0]]);
            app.copy_selected_clips();
            app.selection = crate::Selection::None;
            app.click_track(0, crate::track_selection::ClickMods::Plain);
            app.paste_clips_at_playhead();
            assert!(
                app.tracks[0].midi_instances.is_empty(),
                "the paste was refused"
            );
            assert!(app
                .status_message
                .as_deref()
                .is_some_and(|m| m.starts_with("Unfreeze ")));

            app.tracks[0].frozen = None;
            app.drop_on_track(0, DragPayload::MidiFromLibrary(clip), 8.0, true);
            assert_eq!(app.tracks[0].midi_instances.len(), 1);
        });
    }

    #[test]
    fn a_set_move_with_a_frozen_member_is_refused() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, _ctx, sels) = clips_on_three_tracks(&[(1, 4.0), (2, 4.0)]);
            app.tracks[2].frozen = Some(frozen_at(crate::audio::TapPoint::Wet));
            app.clip_selection.replace(sels.clone());
            let source = sels[0];
            app.drop_on_track(
                1,
                DragPayload::Instance {
                    kind: source.kind,
                    source_track_idx: 1,
                    instance_id: source.instance_id,
                    grab_offset_beats: 0.0,
                },
                8.0,
                true,
            );
            assert_eq!(midi_starts(&app, 1), vec![4.0]);
            assert_eq!(midi_starts(&app, 2), vec![4.0]);
            assert!(app
                .status_message
                .as_deref()
                .is_some_and(|m| m.starts_with("Unfreeze ")));
        });
    }

    #[test]
    fn a_time_only_set_move_over_a_frozen_row_goes_through() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, _ctx, sels) = clips_on_three_tracks(&[(1, 4.0), (2, 4.0)]);
            app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Wet));
            app.clip_selection.replace(sels.clone());
            app.drop_on_track(
                0,
                DragPayload::Instance {
                    kind: sels[0].kind,
                    source_track_idx: 1,
                    instance_id: sels[0].instance_id,
                    grab_offset_beats: 0.0,
                },
                8.0,
                true,
            );
            assert_eq!(midi_starts(&app, 1), vec![8.0]);
            assert_eq!(midi_starts(&app, 2), vec![8.0]);
        });
    }

    #[test]
    fn an_input_gain_drag_on_a_tracks_row_is_one_step() {
        let (mut app, ctx, _) = empty_instruments(1);
        app.selection = crate::Selection::None;
        let id = app.tracks[0].id;
        let gain = |app: &SlimphonicApp| parameters::track_input_gain(&app.tracks[0]).get();
        let _ = layout_at(&mut app, &ctx, 1200.0);
        let (_, gain_rect): (egui::Rect, egui::Rect) = ctx
            .data(|d| d.get_temp(egui::Id::new(("input_knob_rects", id))))
            .expect("the knobs are drawn");
        app.project_dir = Some(std::env::temp_dir());
        app.app_undo_stack.clear();
        app.mark_saved();
        let start = gain(&app);
        let at = gain_rect.center();
        drag_with(
            &mut app,
            &ctx,
            at,
            at - egui::vec2(0.0, 40.0),
            egui::Modifiers::NONE,
        );
        let moved = gain(&app);
        assert_ne!(moved, start);
        assert_eq!(app.app_undo_stack.len(), 1);
        assert!(app.has_unsaved_work());
        app.undo();
        assert_eq!(gain(&app), start);
        app.redo();
        assert_eq!(gain(&app), moved);
    }

    #[test]
    fn a_frozen_tracks_input_knobs_are_inactive_and_a_drag_does_not_move_them() {
        let (mut app, ctx, _) = empty_instruments(1);
        app.selection = crate::Selection::None;
        let gain = |app: &SlimphonicApp| parameters::track_input_gain(&app.tracks[0]).get();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let id = app.tracks[0].id;
        let (_, gain_rect): (egui::Rect, egui::Rect) = ctx
            .data(|d| d.get_temp(egui::Id::new(("input_knob_rects", id))))
            .expect("the knobs are drawn");
        let _ = probe;
        let start = gain_rect.center();
        let end = start - egui::vec2(0.0, 40.0);
        let before = gain(&app);
        app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Dry));
        // One frame so the cover is in the hit-test of the press.
        let _ = layout_at(&mut app, &ctx, 1200.0);
        drag_with(&mut app, &ctx, start, end, egui::Modifiers::NONE);
        assert_eq!(gain(&app), before, "frozen: the knob stays put");
        app.tracks[0].frozen = None;
        let _ = layout_at(&mut app, &ctx, 1200.0);
        drag_with(&mut app, &ctx, start, end, egui::Modifiers::NONE);
        assert_ne!(gain(&app), before, "unfrozen: the same drag turns it");
    }

    #[test]
    fn a_frozen_track_shows_a_snowflake_before_its_name_and_names_the_tap() {
        let (mut app, ctx, _) = empty_instruments(1);
        app.selection = crate::Selection::None;
        let name = app.tracks[0].name.clone();
        let has_flake = |texts: &[(String, egui::Pos2)]| {
            texts
                .iter()
                .any(|(t, _)| *t == format!("{} {name}", crate::ui::icons::SNOWFLAKE))
        };
        assert!(!has_flake(&painted_texts(&mut app, &ctx, Vec::new())));
        app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Dry));
        assert!(has_flake(&painted_texts(&mut app, &ctx, Vec::new())));
        assert_eq!(
            app.tracks[0].freeze_hover().as_deref(),
            Some("Frozen (instrument)")
        );
        app.tracks[0].frozen = Some(frozen_at(crate::audio::TapPoint::Wet));
        assert_eq!(
            app.tracks[0].freeze_hover().as_deref(),
            Some("Frozen with effects")
        );
        app.tracks[0].frozen = None;
        assert!(!has_flake(&painted_texts(&mut app, &ctx, Vec::new())));
    }

    /// A Linked Automation Track's targets dialog lists only its parent
    /// and has no "Add last tweaked"; a free one's lists every track.
    #[test]
    fn a_linked_tracks_targets_dialog_lists_only_its_parent() {
        let (mut app, ctx, _) = empty_instruments(1);
        let ins = app.tracks[0].id;
        let bus = app.add_track(InstrumentKind::Bus);
        app.tracks[bus].name = "Other bus".to_string();
        let linked = app.add_automation_for(ins, true).unwrap();
        let free = app.add_automation_track();
        let free = app.tracks[free].id;
        let row_of = |app: &SlimphonicApp, id: u64| app.tracks.iter().position(|t| t.id == id);
        let dialog_texts = |app: &mut SlimphonicApp, id: u64| {
            app.selection = crate::Selection::single(id);
            let probe = layout_at(app, &ctx, 1200.0);
            let pos = name_pos(&probe, row_of(app, id).unwrap());
            click_with(
                app,
                &ctx,
                pos,
                egui::PointerButton::Primary,
                egui::Modifiers::NONE,
            );
            let texts: Vec<String> = painted_texts(app, &ctx, Vec::new())
                .into_iter()
                .map(|(t, _)| t)
                .collect();
            // Closed again by a click elsewhere, for the next one.
            click_with(
                app,
                &ctx,
                egui::pos2(1190.0, 690.0),
                egui::PointerButton::Primary,
                egui::Modifiers::NONE,
            );
            texts
        };
        let texts = dialog_texts(&mut app, linked);
        let has = |texts: &[String], s: &str| texts.iter().any(|t| t.contains(s));
        assert!(has(&texts, "Automation targets:"), "the dialog is open");
        assert!(has(&texts, "Linked automation"), "{texts:?}");
        assert!(!has(&texts, "Add last tweaked"));
        assert!(
            has(
                &texts,
                &format!("{} (empty)", crate::ui::icons::FOLD_CLOSED)
            ),
            "its parent: {texts:?}"
        );
        assert!(
            !has(
                &texts,
                &format!("{} Other bus", crate::ui::icons::FOLD_CLOSED)
            ),
            "no other track"
        );

        let texts = dialog_texts(&mut app, free);
        assert!(has(&texts, "Add last tweaked"), "{texts:?}");
        assert!(has(
            &texts,
            &format!("{} Other bus", crate::ui::icons::FOLD_CLOSED)
        ));
        assert!(has(
            &texts,
            &format!("{} (empty)", crate::ui::icons::FOLD_CLOSED)
        ));
    }

    /// One frame of the Tracks pane at the test screen size, its shapes.
    fn shapes_of(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<egui::Shape> {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                ..Default::default()
            },
            |ctx| {
                app.draw_central_panel(ctx);
            },
        );
        flat_shapes(&output.shapes)
    }

    /// The filled rects painted exactly on `row`'s height, `(rect, fill)`.
    fn rects_on_row(shapes: &[egui::Shape], row: egui::Rect) -> Vec<(egui::Rect, egui::Color32)> {
        shapes
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r) if r.rect.y_range() == row.y_range() => Some((r.rect, r.fill)),
                _ => None,
            })
            .collect()
    }

    /// A Collapsed Instrument row is the ordinary row at 3 px: the lane's
    /// dark background, and its MIDI clip a 3 px box in the track's
    /// colour, over the clip's span; no name, no knobs, no buttons.
    #[test]
    fn a_collapsed_instrument_row_is_its_lane_at_three_pixels() {
        let (mut app, path) = populated_app();
        app.selection = crate::Selection::None;
        app.tracks[0].height.state = HeightState::Collapsed;
        app.refresh_track_layout();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let shapes = shapes_of(&mut app, &ctx);
        let track = &app.tracks[0];
        let (row, lane) = probe.rows[0];
        assert_eq!(row.height(), 3.0);
        let on_row = rects_on_row(&shapes, row);
        assert!(
            on_row.contains(&(lane, ctx.style().visuals.extreme_bg_color)),
            "the lane's dark background, 3 px high"
        );
        let clip = &track.midi_instances[0];
        let len = clip.effective_length(&app.midi_library, app.bar_beats());
        let view = view_of(&app);
        let (x0, x1) = (
            view.beat_to_x(lane, clip.start_beat),
            view.beat_to_x(lane, clip.start_beat + len),
        );
        let boxes: Vec<_> = on_row
            .iter()
            .filter(|(r, fill)| *fill == track_color(track) && r.height() == 3.0)
            .collect();
        assert_eq!(boxes.len(), 1, "one 3 px box in the clip colour");
        assert!((boxes[0].0.left() - x0).abs() < 0.01 && (boxes[0].0.right() - x1).abs() < 0.01);
        let band = row.expand2(egui::vec2(0.0, 3.0));
        assert!(
            !shapes
                .iter()
                .any(|s| matches!(s, egui::Shape::Text(t) if band.contains(t.pos))),
            "no name, mute/solo or height buttons"
        );
        let knobs: Option<(egui::Rect, egui::Rect)> =
            ctx.data(|d| d.get_temp(egui::Id::new(("input_knob_rects", track.id))));
        assert!(knobs.is_none(), "no input knobs");
        let _ = std::fs::remove_file(path);
    }

    /// A Collapsed Bus has no lane: only its row's tint is painted.
    #[test]
    fn a_collapsed_bus_paints_only_its_tint() {
        let (mut app, path) = populated_app();
        let bus = app.tracks.len() - 1;
        app.tracks[bus].height.state = HeightState::Collapsed;
        app.click_track(bus, crate::track_selection::ClickMods::Plain);
        app.refresh_track_layout();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let shapes = shapes_of(&mut app, &ctx);
        let (row, _) = probe.rows[bus];
        assert_eq!(row.height(), 3.0);
        let tint = blend_color(
            ctx.style().visuals.panel_fill,
            track_color(&app.tracks[bus]),
            0.15,
        );
        assert_eq!(rects_on_row(&shapes, row), vec![(row, tint)]);
        let _ = std::fs::remove_file(path);
    }

    /// Plan 2.5: a click anywhere on a Collapsed track's band (here on its
    /// clip, off the 3 px row) selects it and nothing else; a second
    /// click sets it back to Standard as one undo step.
    #[test]
    fn a_collapsed_line_selects_on_a_click_and_expands_on_the_second() {
        let (mut app, path) = populated_app();
        app.tracks[0].height.state = HeightState::Collapsed;
        app.click_track(1, crate::track_selection::ClickMods::Plain);
        app.refresh_track_layout();
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let (row, lane) = probe.rows[0];
        let clip = &app.tracks[0].midi_instances[0];
        let length = clip.effective_length(&app.midi_library, app.bar_beats());
        let x = view_of(&app).beat_to_x(lane, clip.start_beat + length / 2.0);
        // Off the line, inside the taller click band (and over the gap
        // into the next row's edge, which the band wins).
        let pos = egui::pos2(x, row.center().y + 3.0);
        let undo_depth = app.app_undo_stack.len();
        let primary = egui::PointerButton::Primary;
        click_with(&mut app, &ctx, pos, primary, egui::Modifiers::NONE);
        assert_eq!(selected_rows(&app), vec![0], "the click selects the track");
        assert_eq!(app.tracks[0].height.state, HeightState::Collapsed);
        assert!(app.selected_clip_instance().is_none(), "no clip selected");
        assert!(app.dragging.is_none() && !app.track_rename.is(&app.tracks[0].id));
        assert_eq!(app.app_undo_stack.len(), undo_depth);
        click_with(&mut app, &ctx, pos, primary, egui::Modifiers::NONE);
        assert_eq!(app.tracks[0].height.state, HeightState::Standard);
        assert_eq!(app.app_undo_stack.len(), undo_depth + 1, "one undo step");
        assert_eq!(layout_at(&mut app, &ctx, 1200.0).rows[0].0.height(), 38.0);
        app.undo();
        assert_eq!(app.tracks[0].height.state, HeightState::Collapsed);
        let _ = std::fs::remove_file(path);
    }

    /// Plan 2.1 state 3 and 2.4: an Expanded row's lane is the multiple of
    /// its Standard one, while its header (input knobs, name) and its
    /// Mixer strip (knobs, routing endpoint) stay exactly where they were
    /// at Standard.
    #[test]
    fn an_expanded_row_scales_its_lane_and_keeps_header_and_strip_in_place() {
        let (mut app, path) = populated_app();
        let ctx = crate::fonts::context();
        let id = app.tracks[0].id;
        let measure = |app: &mut SlimphonicApp| {
            let (probe, _) = both_panes(app, &ctx);
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 700.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    app.draw_mixer(ctx);
                    app.draw_central_panel(ctx);
                },
            );
            // Every text in the row's header: the name, M and S.
            let (row, lane) = probe.rows[0];
            let header_texts: Vec<(String, egui::Pos2)> = flat_shapes(&output.shapes)
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Text(t) if t.pos.x < lane.left() && row.contains(t.pos) => {
                        Some((t.galley.text().to_string(), t.pos))
                    }
                    _ => None,
                })
                .collect();
            assert!(header_texts.len() >= 3, "{header_texts:?}");
            let knobs: (egui::Rect, egui::Rect) = ctx
                .data(|d| d.get_temp(egui::Id::new(("input_knob_rects", id))))
                .expect("input knobs drawn");
            let strip: Vec<egui::Rect> = ["mixer_pan", "mixer_vol"]
                .iter()
                .map(|salt| {
                    ctx.read_response(egui::Id::new((*salt, 0_usize)))
                        .expect("strip knob drawn")
                        .rect
                })
                .collect();
            let endpoint = ctx
                .data(|d| {
                    d.get_temp::<std::collections::HashMap<u64, egui::Pos2>>(egui::Id::new(
                        crate::ui::mixer::ENDPOINT_PROBE_ID,
                    ))
                })
                .and_then(|m| m.get(&id).copied())
                .expect("endpoint drawn");
            (probe.rows[0], header_texts, knobs, strip, endpoint)
        };
        let standard = measure(&mut app);
        app.tracks[0].height.state = HeightState::Expanded;
        app.refresh_track_layout();
        let expanded = measure(&mut app);
        let ((row_s, lane_s), (row_e, lane_e)) = (standard.0, expanded.0);
        assert_eq!(row_e.top(), row_s.top());
        assert_eq!(row_e.height(), 2.0 * row_s.height());
        assert_eq!(lane_e.x_range(), lane_s.x_range());
        assert_eq!(lane_e.y_range(), row_e.y_range(), "the lane spans the row");
        assert_eq!(lane_e.height(), 2.0 * lane_s.height());
        assert_eq!(expanded.1, standard.1, "the name, M and S stay put");
        assert_eq!(expanded.2, standard.2, "the input knobs stay put");
        assert_eq!(expanded.3, standard.3, "the strip's knobs stay put");
        assert_eq!(expanded.4, standard.4, "the routing endpoint stays put");
        let _ = std::fs::remove_file(path);
    }

    /// A height button's rect on track `id`, if the last frame drew it.
    fn height_button(ctx: &egui::Context, id: u64, step: HeightStep) -> Option<egui::Rect> {
        ctx.data(|d| d.get_temp(egui::Id::new(("height_button_probe", id, step))))
    }

    /// Plan 2.5: the +/- buttons show on selected rows only (minus and
    /// plus at Standard, minus alone at Expanded); a press moves every
    /// selected track to the pressed track's next state, one undo step
    /// each, and never reaches the lane under it.
    #[test]
    fn height_buttons_show_on_selected_rows_and_step_the_whole_selection() {
        use HeightStep::{Larger, Smaller};
        let (mut app, _, _) = empty_instruments(4);
        let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
        app.click_track(0, crate::track_selection::ClickMods::Plain);
        app.click_track(2, crate::track_selection::ClickMods::Toggle);
        app.tracks[2].height.state = HeightState::Expanded;
        app.refresh_track_layout();
        let fresh = crate::fonts::context();
        let probe = layout_at(&mut app, &fresh, 1200.0);
        assert!(height_button(&fresh, ids[0], Smaller).is_some());
        assert!(height_button(&fresh, ids[0], Larger).is_some());
        assert!(height_button(&fresh, ids[2], Smaller).is_some());
        assert!(
            height_button(&fresh, ids[2], Larger).is_none(),
            "nothing above Expanded"
        );
        for i in [1, 3] {
            assert!(
                height_button(&fresh, ids[i], Smaller).is_none(),
                "row {i} unselected"
            );
            assert!(
                height_button(&fresh, ids[i], Larger).is_none(),
                "row {i} unselected"
            );
        }
        // At the lane's right edge, on the Standard band: same place on
        // the Standard row and the Expanded one.
        let minus = |i: usize| height_button(&fresh, ids[i], Smaller).unwrap();
        let (row0, lane0) = probe.rows[0];
        assert!(lane0.contains_rect(minus(0)) && minus(0).right() < lane0.right());
        assert!(row0.contains_rect(minus(0)));
        assert_eq!(
            minus(2).center().y - probe.rows[2].0.top(),
            minus(0).center().y - row0.top()
        );
        // Round, stacked, plus above minus with the gap between.
        let plus0 = height_button(&fresh, ids[0], Larger).unwrap();
        let d = HEIGHT_BUTTON_DIAMETER;
        for r in [plus0, minus(0)] {
            assert_eq!((r.width(), r.height()), (d, d));
        }
        assert!(d >= 14.0);
        assert_eq!(plus0.center().x, minus(0).center().x);
        assert_eq!(minus(0).top() - plus0.bottom(), HEIGHT_BUTTON_GAP);
        // The stack fits the Standard band.
        assert!(minus(0).bottom() - plus0.top() <= app.track_layout_config.standard_height);
        // Each glyph is centred on its circle.
        for (step, r) in [(Larger, plus0), (Smaller, minus(0))] {
            let galley: Option<egui::Rect> =
                fresh.data(|dt| dt.get_temp(egui::Id::new(("height_glyph_probe", ids[0], step))));
            let galley = galley.expect("glyph probe");
            assert!((galley.center() - r.center()).length() < 0.5);
        }

        // Minus on the Standard row: both selected tracks collapse.
        let depth = app.app_undo_stack.len();
        let primary = egui::PointerButton::Primary;
        click_with(
            &mut app,
            &fresh,
            minus(0).center(),
            primary,
            egui::Modifiers::NONE,
        );
        let states = |app: &SlimphonicApp| -> Vec<HeightState> {
            app.tracks.iter().map(|t| t.height.state).collect()
        };
        use HeightState::*;
        assert_eq!(states(&app), vec![Collapsed, Standard, Collapsed, Standard]);
        assert_eq!(app.app_undo_stack.len(), depth + 1, "one undo step");
        assert_eq!(selected_rows(&app), vec![0, 2], "the selection is kept");
        app.undo();
        assert_eq!(states(&app), vec![Standard, Standard, Expanded, Standard]);
        // The app lays out every frame; a lone pane doesn't.
        app.refresh_track_layout();

        // Plus on the Standard row: both expand.
        // egui hit-tests against last frame's widgets: let the restored
        // rows be drawn once, as they would be before anyone clicks.
        layout_at(&mut app, &fresh, 1200.0);
        let plus = height_button(&fresh, ids[0], Larger).unwrap();
        click_with(
            &mut app,
            &fresh,
            plus.center(),
            primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(states(&app), vec![Expanded, Standard, Expanded, Standard]);
        assert_eq!(app.app_undo_stack.len(), depth + 1);
        // Minus on an Expanded row: both back to Standard.
        let probe = layout_at(&mut app, &fresh, 1200.0);
        assert_eq!(probe.rows[0].0.height(), 76.0);
        click_with(
            &mut app,
            &fresh,
            minus(2).center(),
            primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(states(&app), vec![Standard; 4]);
        assert_eq!(app.app_undo_stack.len(), depth + 2);

        // A click on the lane beside the buttons is still the lane's.
        let beside = minus(0).center() - egui::vec2(60.0, 0.0);
        click_with(&mut app, &fresh, beside, primary, egui::Modifiers::NONE);
        assert_eq!(selected_rows(&app), vec![0]);
        assert_eq!(app.app_undo_stack.len(), depth + 2);
    }

    /// A drawn waveform scales with its clip: the same audio fills a clip
    /// twice as tall to twice the height (the lane's LOD code is driven by
    /// the clip rect alone, so an Expanded row needs nothing of its own).
    #[test]
    fn a_waveform_fills_a_taller_clip() {
        let buckets = vec![[-1.0, 1.0, -1.0, 1.0]; 64];
        let view = TimelineView::new(1.0, 0.0, 4.0);
        let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 200.0));
        let span = |height: f32| {
            let ctx = crate::fonts::context();
            let clip = egui::Rect::from_min_size(egui::pos2(10.0, 0.0), egui::vec2(200.0, height));
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                let painter = ctx.layer_painter(egui::LayerId::background());
                draw_clip_waveform(
                    &painter,
                    view,
                    lane,
                    clip,
                    0.0,
                    0.0,
                    0.0,
                    4.0,
                    0.25,
                    &buckets,
                    64.0,
                    2,
                    egui::Color32::WHITE,
                    1.0,
                );
            });
            let rects: Vec<egui::Rect> = flat_shapes(&output.shapes)
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Rect(r) => Some(r.rect),
                    _ => None,
                })
                .collect();
            assert!(!rects.is_empty());
            let top = rects.iter().map(|r| r.top()).fold(f32::INFINITY, f32::min);
            let bottom = rects
                .iter()
                .map(|r| r.bottom())
                .fold(f32::NEG_INFINITY, f32::max);
            bottom - top
        };
        let (standard, expanded) = (span(35.0), span(73.0));
        assert!(
            (expanded - (standard + 38.0)).abs() < 0.01,
            "{standard} -> {expanded}: the waveform grows with its clip"
        );
    }

    /// The waveform is drawn at true playtime: an untrimmed sample clip
    /// is 2 s of audio, so its box is 4 beats wide at 120 bpm and 2 beats
    /// at 60, and the waveform fills the whole box both times.
    #[test]
    fn a_waveform_fills_its_untrimmed_clip_at_any_tempo() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let track = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("waveform_fills_untrimmed", 44100, 88200);
        app.create_sample_instance(track, &path, 0.0);
        let _ = std::fs::remove_file(&path);
        app.sample_library[0].natural_length_secs = 2.0;
        app.sample_library[0].overview = Some(crate::waveform_overview::WaveformOverview {
            channels: 2,
            buckets_per_second: 100.0,
            buckets: vec![[-1.0, 1.0, -1.0, 1.0]; 200],
        });
        let border = crate::app_clips::ClipColor::color(&app.sample_library[0]);
        let wave = crate::name_color::lighten_toward_white(border, 0.55);
        let ctx = crate::fonts::context();
        for (tempo, beats) in [(120.0, 4.0), (60.0, 2.0)] {
            app.tempo_bpm = tempo;
            let (left, right, _) = placement_spans(&mut app, &ctx)[0];
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    app.draw_central_panel(ctx);
                },
            );
            assert!(
                (app.tracks[track].sample_instances[0].length_beats(&app.sample_library, tempo)
                    - beats)
                    .abs()
                    < 0.01
            );
            let xs: Vec<(f32, f32)> = flat_shapes(&output.shapes)
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Rect(r) if r.fill == wave => Some((r.rect.left(), r.rect.right())),
                    _ => None,
                })
                .collect();
            assert!(!xs.is_empty(), "a waveform is drawn at {tempo} bpm");
            let first = xs.iter().map(|x| x.0).fold(f32::INFINITY, f32::min);
            let last = xs.iter().map(|x| x.1).fold(f32::NEG_INFINITY, f32::max);
            assert!(
                (first - left).abs() < 3.0 && (last - right).abs() < 3.0,
                "{tempo} bpm: waveform {first}..{last} vs box {left}..{right}"
            );
        }
    }

    /// The fold control the last frame drew on track `id`: its area, the
    /// member count and whether the Group was folded.
    fn fold_control(ctx: &egui::Context, id: u64) -> Option<(egui::Rect, usize, bool)> {
        ctx.data(|d| d.get_temp(egui::Id::new(("fold_control_probe", id))))
    }

    /// The texts a frame painted inside `area`.
    fn texts_in(app: &mut SlimphonicApp, ctx: &egui::Context, area: egui::Rect) -> Vec<String> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            app.draw_central_panel(ctx);
        });
        flat_shapes(&output.shapes)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Text(t) if area.contains(t.visual_bounding_rect().center()) => {
                    Some(t.galley.text().to_string())
                }
                _ => None,
            })
            .collect()
    }

    /// An empty Group has no triangle and no click; one that holds tracks
    /// does.
    #[test]
    fn only_a_group_holding_tracks_shows_the_triangle() {
        assert!(!row::fold_control_shown(0));
        assert!(row::fold_control_shown(1));
        let (mut app, _, _) = empty_instruments(2);
        let empty = app.add_group_track();
        let empty_id = app.tracks[empty].id;
        app.selection = crate::Selection::None;
        app.refresh_track_layout();
        let ctx = crate::fonts::context();
        layout_at(&mut app, &ctx, 1200.0);
        let (area, members, _) = fold_control(&ctx, empty_id).expect("a Group header");
        assert_eq!(members, 0);
        click_with(
            &mut app,
            &ctx,
            area.center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert!(!app.tracks[empty].folded, "the click folds nothing");
    }

    /// A Group follows the colour convention: name-derived (never grey),
    /// following a rename, and the user's pick wins. Colours are derived,
    /// so a project opened with a Group (which saves no colour of its own)
    /// gets it the same way.
    #[test]
    fn a_group_is_coloured_by_its_name_and_the_pick_wins() {
        let (mut app, _, _) = empty_instruments(2);
        let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
        let g = app.group_tracks(&ids).unwrap();
        let idx = app.tracks.iter().position(|t| t.id == g).unwrap();
        assert_eq!(
            track_color(&app.tracks[idx]),
            name_color::color_for_name(&app.tracks[idx].name)
        );
        app.tracks[idx].name = "Drums".into();
        assert_eq!(
            track_color(&app.tracks[idx]),
            name_color::color_for_name("Drums")
        );
        let pick = egui::Color32::from_rgb(1, 2, 3);
        app.tracks[idx].color_override = Some(pick);
        assert_eq!(track_color(&app.tracks[idx]), pick);
    }

    /// A selected Bus row's lane area paints nothing of its own: the row's
    /// background shows through.
    #[test]
    fn a_bus_rows_lane_area_paints_no_placeholder() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        app.click_track(idx, crate::track_selection::ClickMods::Plain);
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                ..Default::default()
            },
            |ctx| {
                app.draw_central_panel(ctx);
            },
        );
        let row = probe.rows[0].0;
        let lane = egui::Rect::from_min_max(egui::pos2(row.right() - 300.0, row.top()), row.max);
        let extreme = theme::daw_visuals().extreme_bg_color;
        let filled: Vec<_> = flat_shapes(&output.shapes)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r)
                    if lane.contains_rect(r.rect) && r.fill != egui::Color32::TRANSPARENT =>
                {
                    Some(r.fill)
                }
                _ => None,
            })
            .collect();
        assert!(!filled.contains(&extreme), "no dark block: {filled:?}");
    }

    /// Plan 2.1, default 7, on a real frame: only a Group header has the
    /// fold triangle, left of its name; a click folds the Group (its
    /// members drawn as lines, its header unchanged, the count of folded
    /// tracks beside the triangle) and another unfolds it, one undo step
    /// each.
    #[test]
    fn the_fold_triangle_folds_and_unfolds_a_group() {
        let (mut app, _, _) = empty_instruments(3);
        let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
        let g = app.group_tracks(&[ids[0], ids[1]]).unwrap();
        app.selection = crate::Selection::None;
        app.app_undo_stack.clear();
        app.refresh_track_layout();
        let ctx = crate::fonts::context();
        let open = layout_at(&mut app, &ctx, 1200.0);
        for &id in &ids {
            assert!(
                fold_control(&ctx, id).is_none_or(|(_, members, _)| members == 0),
                "track {id}: no triangle"
            );
        }
        let (area, members, folded) = fold_control(&ctx, g).expect("on the Group header");
        assert_eq!((members, folded), (2, false));
        let header = open.rows[0].0;
        assert!(header.contains_rect(area));
        assert!(
            area.right() <= name_pos(&open, 0).x - NAME_COL_WIDTH / 2.0,
            "left of the name, which doesn't move"
        );
        assert!(texts_in(&mut app, &ctx, area).is_empty(), "no count open");

        click_with(
            &mut app,
            &ctx,
            area.center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert!(app.tracks[0].folded);
        assert_eq!(app.app_undo_stack.len(), 1, "one undo step");
        app.refresh_track_layout();
        let folded_probe = layout_at(&mut app, &ctx, 1200.0);
        let collapsed = crate::settings::TrackLayoutConfig::DEFAULT.collapsed_height;
        assert_eq!(folded_probe.rows[0].0, header, "the header is unchanged");
        assert_eq!(folded_probe.rows[1].0.height(), collapsed);
        assert_eq!(folded_probe.rows[2].0.height(), collapsed);
        assert_eq!(folded_probe.rows[3].0.height(), 38.0, "outside the Group");
        assert_eq!(fold_control(&ctx, g).map(|c| (c.1, c.2)), Some((2, true)));
        assert_eq!(texts_in(&mut app, &ctx, area), vec!["2".to_string()]);
        assert_eq!(
            selected_rows(&app),
            Vec::<usize>::new(),
            "no selecting click"
        );

        click_with(
            &mut app,
            &ctx,
            area.center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert!(!app.tracks[0].folded);
        assert_eq!(app.app_undo_stack.len(), 2);
        app.refresh_track_layout();
        let reopened = layout_at(&mut app, &ctx, 1200.0);
        assert_eq!(reopened.rows, open.rows);
        assert!(texts_in(&mut app, &ctx, area).is_empty());
    }

    /// A track with Linked Automation Tracks has the Group's fold triangle,
    /// left of its input knobs: a click folds them to lines (the track's own
    /// row unchanged) and another unfolds them, one undo step each. A track
    /// without any shows none and its gutter folds nothing.
    #[test]
    fn the_fold_triangle_folds_a_tracks_linked_automation() {
        let (mut app, _, _) = empty_instruments(2);
        let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
        let auto = app.add_automation_for(ids[0], true).unwrap();
        let auto_row = app.tracks.iter().position(|t| t.id == auto).unwrap();
        let plain_row = app.tracks.iter().position(|t| t.id == ids[1]).unwrap();
        app.selection = crate::Selection::None;
        app.app_undo_stack.clear();
        app.refresh_track_layout();
        let ctx = crate::fonts::context();
        let open = layout_at(&mut app, &ctx, 1200.0);

        let (plain_area, members, _) = fold_control(&ctx, ids[1]).expect("probed");
        assert!(
            !row::fold_control_shown(members),
            "no linked track: no triangle"
        );
        click_with(
            &mut app,
            &ctx,
            plain_area.center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert!(!app.tracks[plain_row].folded, "the click folds nothing");

        let (area, members, folded) = fold_control(&ctx, ids[0]).expect("the triangle");
        assert_eq!((members, folded), (1, false));
        let header = open.rows[0].0;
        assert!(header.contains_rect(area));
        let knobs: Option<(egui::Rect, egui::Rect)> =
            ctx.data(|d| d.get_temp(egui::Id::new(("input_knob_rects", ids[0]))));
        let (pan, _) = knobs.expect("an Instrument has input knobs");
        assert!(area.right() <= pan.left(), "left of the input knobs");

        app.app_undo_stack.clear();
        click_with(
            &mut app,
            &ctx,
            area.center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert!(app.tracks[0].folded);
        assert_eq!(app.app_undo_stack.len(), 1, "one undo step");
        app.refresh_track_layout();
        let collapsed = crate::settings::TrackLayoutConfig::DEFAULT.collapsed_height;
        let folded_probe = layout_at(&mut app, &ctx, 1200.0);
        assert_eq!(
            folded_probe.rows[0].0, header,
            "the track's own row is unchanged"
        );
        assert_eq!(folded_probe.rows[auto_row].0.height(), collapsed);
        // The Mixer places its rows from the same layout.
        assert_eq!(
            app.track_layout.row(auto_row).unwrap().state,
            crate::track_layout::HeightState::Collapsed
        );
        assert_eq!(
            fold_control(&ctx, ids[0]).map(|c| (c.1, c.2)),
            Some((1, true))
        );

        click_with(
            &mut app,
            &ctx,
            area.center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert!(!app.tracks[0].folded);
        assert_eq!(app.app_undo_stack.len(), 2);
        app.refresh_track_layout();
        assert_eq!(layout_at(&mut app, &ctx, 1200.0).rows, open.rows);
    }

    /// An Instrument track holding a synth (row 0) above a Group of two
    /// instrument tracks (row 1); `(app, ctx, probe)`.
    fn instrument_above_group() -> (SlimphonicApp, egui::Context, TracksLayoutProbe) {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.add_track(InstrumentKind::TriadicSynth);
        let a = app.add_empty_instrument_track();
        let b = app.add_empty_instrument_track();
        let ids = [app.tracks[a].id, app.tracks[b].id];
        app.group_tracks(&ids).expect("grouped");
        app.selection = crate::Selection::None;
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        (app, ctx, probe)
    }

    /// A point on row `row`'s lane at `beat`.
    fn lane_point(
        view: &TimelineView,
        probe: &TracksLayoutProbe,
        row: usize,
        beat: f32,
    ) -> egui::Pos2 {
        let lane = probe.rows[row].1;
        egui::pos2(view.beat_to_x(lane, beat), lane.center().y)
    }

    fn double_click(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
        click(app, ctx, pos);
        click(app, ctx, pos);
    }

    fn open_piano_rolls(app: &SlimphonicApp) -> Vec<u64> {
        app.midi_library
            .iter()
            .filter(|c| c.show_piano_roll)
            .map(|c| c.id)
            .collect()
    }

    /// A clip with a note, placed at beat 0 on track `idx`, its piano roll
    /// closed and nothing loaded on the cursor.
    fn place_closed_clip(app: &mut SlimphonicApp, idx: usize) -> u64 {
        let clip = app.create_midi_clip(Some(idx));
        let entry = app.midi_library.iter_mut().find(|c| c.id == clip).unwrap();
        entry.show_piano_roll = false;
        entry.discard_if_closed_empty = false;
        app.create_midi_instance(idx, clip, 0.0);
        app.loaded_clip = None;
        clip
    }

    /// Rows 0 (a synth Instrument track) and 1 (a Group holding an
    /// instrument) take the same lane gestures: a double-click on empty
    /// lane makes a clip and opens its piano roll, one on the clip opens
    /// it again.
    #[test]
    fn double_clicks_on_an_instrument_lane_and_a_groups_lane_behave_alike() {
        for row in [0, 1] {
            let (mut app, ctx, probe) = instrument_above_group();
            let empty = lane_point(&view_of(&app), &probe, row, 9.0);
            double_click(&mut app, &ctx, empty);
            assert_eq!(app.tracks[row].midi_instances.len(), 1, "row {row}");
            let clip = app.tracks[row].midi_instances[0].midi_id;
            assert_eq!(open_piano_rolls(&app), vec![clip], "row {row}");

            let entry = app.midi_library.iter_mut().find(|c| c.id == clip).unwrap();
            entry.show_piano_roll = false;
            entry.discard_if_closed_empty = false;
            let on_clip = placement_centres(&mut app, &ctx)[0];
            double_click(&mut app, &ctx, on_clip);
            assert_eq!(open_piano_rolls(&app), vec![clip], "row {row}");
            assert_eq!(app.tracks[row].midi_instances.len(), 1, "no second clip");
        }
    }

    /// A double-click on a placed LFO-macher opens its editor (no point is added
    /// to the stub curve); on empty space of the same lane it still starts a
    /// drawn points clip.
    #[test]
    fn a_double_click_on_a_placed_lfo_macher_opens_its_editor() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let lane = app.add_automation_track();
        let clip = app.create_generated_automation_clip(Default::default());
        app.create_automation_instance(lane, clip, 0.0);
        let ctx = crate::fonts::context();
        frame(&mut app, &ctx, Vec::new());
        let on_clip = placement_centres(&mut app, &ctx)[0];
        let stub = app.automation_library[0].points.clone();
        double_click(&mut app, &ctx, on_clip);
        assert!(app.automation_library[0].show_editor, "the editor opened");
        assert_eq!(app.automation_library[0].points, stub, "no point was added");
        assert_eq!(app.automation_library.len(), 1);
        let empty = on_clip + egui::vec2(500.0, 0.0);
        double_click(&mut app, &ctx, empty);
        assert_eq!(
            app.automation_library.len(),
            2,
            "empty space made a drawn clip"
        );
        assert!(!app.automation_library[1].is_generated());
    }

    #[test]
    fn delete_removes_a_groups_selected_clip() {
        let (mut app, ctx, _) = instrument_above_group();
        let group_id = app.tracks[1].id;
        let clip = place_closed_clip(&mut app, 1);
        let centre = placement_centres(&mut app, &ctx)[0];
        click(&mut app, &ctx, centre);
        let (idx, _) = app.selected_clip_instance().expect("the click selected it");
        assert_eq!(app.tracks[idx].id, group_id);
        frame(&mut app, &ctx, key(egui::Key::Delete));
        assert!(app.tracks[1].midi_instances.is_empty());
        assert!(
            app.midi_library.iter().any(|c| c.id == clip),
            "the library clip stays"
        );
    }

    /// A drag from an Instrument lane to the Group's lane moves the
    /// placement, and back again.
    #[test]
    fn a_clip_drags_between_an_instrument_lane_and_a_groups_lane() {
        let (mut app, ctx, probe) = instrument_above_group();
        place_closed_clip(&mut app, 0);
        let instance = app.tracks[0].midi_instances[0].id;
        let (top, group) = (
            lane_point(&view_of(&app), &probe, 0, 1.0),
            lane_point(&view_of(&app), &probe, 1, 1.0),
        );
        drag(&mut app, &ctx, top, group, 0.2);
        assert!(app.tracks[0].midi_instances.is_empty());
        assert_eq!(app.tracks[1].midi_instances.len(), 1);
        assert_eq!(app.tracks[1].midi_instances[0].id, instance);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let (group, top) = (
            lane_point(&view_of(&app), &probe, 1, 1.0),
            lane_point(&view_of(&app), &probe, 0, 1.0),
        );
        drag(&mut app, &ctx, group, top, 0.2);
        assert_eq!(app.tracks[0].midi_instances.len(), 1);
        assert!(app.tracks[1].midi_instances.is_empty());
    }

    /// Three empty Instrument tracks with one 2-beat clip placed at each
    /// `(track, start)`; the clips are returned as selection entries,
    /// unselected, with a clip on the cursor.
    fn clips_on_three_tracks(
        placements: &[(usize, f32)],
    ) -> (
        SlimphonicApp,
        egui::Context,
        Vec<crate::app_clips::SelectedClipInstance>,
    ) {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.grid_division = 4;
        for _ in 0..3 {
            app.add_empty_instrument_track();
        }
        let clip = place_closed_clip(&mut app, 0);
        app.tracks[0].midi_instances.clear();
        let mut sels = Vec::new();
        for &(row, start) in placements {
            app.create_midi_instance(row, clip, start);
            let track_id = app.tracks[row].id;
            let inst = app.tracks[row].midi_instances.last_mut().unwrap();
            inst.placement.length = crate::clip_placement::PlacementLength::Pinned(2.0);
            sels.push(crate::app_clips::SelectedClipInstance {
                track_id,
                kind: ClipKind::Midi,
                instance_id: inst.id,
            });
        }
        app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(clip)));
        app.selection = crate::Selection::None;
        app.snap_enabled = true;
        (app, crate::fonts::context(), sels)
    }

    fn midi_starts(app: &SlimphonicApp, row: usize) -> Vec<f32> {
        app.tracks[row]
            .midi_instances
            .iter()
            .map(|i| i.placement.start_beat)
            .collect()
    }

    /// Presses at the middle of the clip starting at `from` on `row` and
    /// drops with the cursor at beat `to` on `to_row`.
    fn drag_clip(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        (row, from): (usize, f32),
        (to_row, to): (usize, f32),
        mods: egui::Modifiers,
    ) {
        let probe = layout_at(app, ctx, 1200.0);
        let view = view_of(app);
        let start = lane_point(&view, &probe, row, from + 1.0);
        let end = lane_point(&view, &probe, to_row, to);
        drag_with(app, ctx, start, end, mods);
    }

    #[test]
    fn dragging_one_of_three_selected_clips_moves_all_three_in_one_undo_step() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (0, 12.0), (1, 8.0)]);
            app.clip_selection.extend(sels);
            let undo_depth = app.app_undo_stack.len();
            drag_clip(&mut app, &ctx, (0, 4.0), (0, 7.0), egui::Modifiers::NONE);
            assert_eq!(midi_starts(&app, 0), vec![6.0, 14.0]);
            assert_eq!(midi_starts(&app, 1), vec![10.0]);
            assert_eq!(app.clip_selection_resolved().len(), 3, "still selected");
            assert_eq!(app.app_undo_stack.len(), undo_depth + 1);
            app.undo();
            assert_eq!(midi_starts(&app, 0), vec![4.0, 12.0]);
            assert_eq!(midi_starts(&app, 1), vec![8.0]);
        });
    }

    #[test]
    fn a_set_dropped_on_another_tracks_row_moves_in_time_only() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (0, 12.0), (1, 8.0)]);
            app.clip_selection.extend(sels);
            drag_clip(&mut app, &ctx, (0, 4.0), (2, 7.0), egui::Modifiers::NONE);
            assert_eq!(midi_starts(&app, 0), vec![6.0, 14.0]);
            assert_eq!(midi_starts(&app, 1), vec![10.0]);
            assert!(app.tracks[2].midi_instances.is_empty());
        });
    }

    #[test]
    fn a_set_dragged_before_the_song_start_stops_with_its_earliest_clip_at_zero() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 1.0), (0, 8.0), (1, 4.0)]);
            app.clip_selection.extend(sels);
            // The clip at 8 is grabbed in its middle (cursor 9) and dragged to 1.
            drag_clip(&mut app, &ctx, (0, 8.0), (0, 1.0), egui::Modifiers::NONE);
            assert_eq!(midi_starts(&app, 0), vec![0.0, 7.0]);
            assert_eq!(midi_starts(&app, 1), vec![3.0]);
        });
    }

    #[test]
    fn a_copy_drag_of_a_selected_set_moves_three_copies_and_selects_them() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (0, 12.0), (1, 8.0)]);
            app.clip_selection.extend(sels.clone());
            let undo_depth = app.app_undo_stack.len();
            drag_clip(&mut app, &ctx, (0, 4.0), (0, 7.0), egui::Modifiers::COMMAND);
            let mut row0 = midi_starts(&app, 0);
            row0.sort_by(f32::total_cmp);
            assert_eq!(row0, vec![4.0, 6.0, 12.0, 14.0], "originals stay");
            let mut row1 = midi_starts(&app, 1);
            row1.sort_by(f32::total_cmp);
            assert_eq!(row1, vec![8.0, 10.0]);
            let selected: Vec<_> = app.clip_selection.iter().copied().collect();
            assert_eq!(selected.len(), 3);
            assert!(selected.iter().all(|s| !sels.contains(s)), "the copies");
            assert_eq!(app.app_undo_stack.len(), undo_depth + 1);
            app.undo();
            assert_eq!(midi_starts(&app, 0), vec![4.0, 12.0]);
            assert_eq!(midi_starts(&app, 1), vec![8.0]);
        });
    }

    /// One frame with Ctrl held and `key` pressed.
    fn frame_ctrl_key(app: &mut SlimphonicApp, ctx: &egui::Context, key: egui::Key) {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            modifiers: egui::Modifiers::COMMAND,
            events: vec![event(true), event(false)],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            app.draw_central_panel(ctx);
        });
    }

    /// Four Instrument tracks, clips at 2 (row 0) and 3 (row 1) selected.
    fn two_clips_for_the_clipboard() -> (SlimphonicApp, egui::Context) {
        let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 2.0), (1, 3.0)]);
        app.add_empty_instrument_track();
        app.clip_selection.extend(sels);
        (app, ctx)
    }

    #[test]
    fn ctrl_v_pastes_the_copied_block_at_the_playhead_on_the_selected_track_in_one_undo_step() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx) = two_clips_for_the_clipboard();
            frame_ctrl_key(&mut app, &ctx, egui::Key::C);
            app.playhead_beats = 8.0;
            app.selection = crate::Selection::single(app.tracks[2].id);
            let undo_depth = app.app_undo_stack.len();
            frame_ctrl_key(&mut app, &ctx, egui::Key::V);
            assert_eq!(midi_starts(&app, 2), vec![8.0]);
            assert_eq!(midi_starts(&app, 3), vec![9.0]);
            assert_eq!(midi_starts(&app, 0), vec![2.0], "the originals stay");
            let selected: Vec<_> = app.clip_selection.iter().copied().collect();
            assert_eq!(selected.len(), 2);
            assert!(selected
                .iter()
                .all(|s| app.tracks[2].id == s.track_id || app.tracks[3].id == s.track_id));
            assert_eq!(app.clip_selection_resolved().len(), 2, "live selection");
            assert_eq!(app.app_undo_stack.len(), undo_depth + 1);
            app.undo();
            assert!(app.tracks[2].midi_instances.is_empty());
            assert!(app.tracks[3].midi_instances.is_empty());
        });
    }

    #[test]
    fn a_paste_row_that_cannot_hold_the_clip_is_skipped_and_reported() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx) = two_clips_for_the_clipboard();
            app.tracks[3].kind = crate::TrackKind::Sample;
            frame_ctrl_key(&mut app, &ctx, egui::Key::C);
            app.playhead_beats = 8.0;
            app.selection = crate::Selection::single(app.tracks[2].id);
            frame_ctrl_key(&mut app, &ctx, egui::Key::V);
            assert_eq!(midi_starts(&app, 2), vec![8.0]);
            assert!(app.tracks[3].midi_instances.is_empty());
            let message = app.status_message.clone().unwrap_or_default();
            assert!(message.contains("1 skipped"), "{message}");
        });
    }

    #[test]
    fn ctrl_x_removes_the_originals_in_one_undo_step_and_the_paste_still_works() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx) = two_clips_for_the_clipboard();
            let undo_depth = app.app_undo_stack.len();
            frame_ctrl_key(&mut app, &ctx, egui::Key::X);
            assert!(app.tracks[0].midi_instances.is_empty());
            assert!(app.tracks[1].midi_instances.is_empty());
            assert_eq!(app.app_undo_stack.len(), undo_depth + 1);
            app.undo();
            assert_eq!(midi_starts(&app, 0), vec![2.0]);
            assert_eq!(midi_starts(&app, 1), vec![3.0]);
            app.playhead_beats = 6.0;
            app.selection = crate::Selection::None;
            frame_ctrl_key(&mut app, &ctx, egui::Key::V);
            assert_eq!(midi_starts(&app, 0), vec![2.0, 6.0]);
            assert_eq!(midi_starts(&app, 1), vec![3.0, 7.0]);
        });
    }

    #[test]
    fn pasting_after_a_cut_with_no_track_selected_lands_on_the_source_rows() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx) = two_clips_for_the_clipboard();
            frame_ctrl_key(&mut app, &ctx, egui::Key::X);
            app.playhead_beats = 8.0;
            app.selection = crate::Selection::None;
            frame_ctrl_key(&mut app, &ctx, egui::Key::V);
            assert_eq!(midi_starts(&app, 0), vec![8.0]);
            assert_eq!(midi_starts(&app, 1), vec![9.0]);
        });
    }

    #[test]
    fn pasting_an_empty_clipboard_changes_nothing_and_takes_no_undo_step() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx) = two_clips_for_the_clipboard();
            app.clip_selection.clear();
            app.selection = crate::Selection::single(app.tracks[2].id);
            let undo_depth = app.app_undo_stack.len();
            frame_ctrl_key(&mut app, &ctx, egui::Key::V);
            assert_eq!(app.app_undo_stack.len(), undo_depth);
            assert!(app.tracks[2].midi_instances.is_empty());
        });
    }

    #[test]
    fn ctrl_d_on_two_selected_clips_copies_the_block_after_itself() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 0.0), (1, 1.0)]);
            app.clip_selection.extend(sels.clone());
            let undo_depth = app.app_undo_stack.len();
            frame_ctrl_d(&mut app, &ctx);
            assert_eq!(midi_starts(&app, 0), vec![0.0, 3.0]);
            assert_eq!(midi_starts(&app, 1), vec![1.0, 4.0]);
            let selected: Vec<_> = app.clip_selection.iter().copied().collect();
            assert_eq!(selected.len(), 2);
            assert!(selected.iter().all(|s| !sels.contains(s)), "the copies");
            assert_eq!(app.app_undo_stack.len(), undo_depth + 1);
        });
    }

    #[test]
    fn dragging_an_unselected_clip_moves_only_it_and_selects_only_it() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, ctx, sels) = clips_on_three_tracks(&[(0, 4.0), (0, 12.0), (1, 8.0)]);
            app.clip_selection.extend(sels[..2].iter().copied());
            drag_clip(&mut app, &ctx, (1, 8.0), (1, 11.0), egui::Modifiers::NONE);
            assert_eq!(midi_starts(&app, 0), vec![4.0, 12.0]);
            assert_eq!(midi_starts(&app, 1), vec![10.0]);
            let selected: Vec<_> = app.clip_selection.iter().copied().collect();
            assert_eq!(selected, vec![sels[2]]);
        });
    }

    /// The Group's name button keeps the Group's own behaviour: a click
    /// selects it and a right-click opens no instrument picker, and no
    /// editor opens or closes.
    #[test]
    fn a_groups_name_button_opens_no_instrument_picker() {
        let (mut app, ctx, probe) = instrument_above_group();
        let name = name_pos(&probe, 1);
        let picker = egui::Id::new(("pick_instrument_popup", app.tracks[1].id));
        let editors: Vec<bool> = app.tracks.iter().map(|t| t.show_editor).collect();
        click(&mut app, &ctx, name);
        assert!(!ctx.memory(|m| m.is_popup_open(picker)));
        let after: Vec<bool> = app.tracks.iter().map(|t| t.show_editor).collect();
        assert_eq!(after, editors, "no editor opened or closed");
        click_with(
            &mut app,
            &ctx,
            name,
            egui::PointerButton::Secondary,
            egui::Modifiers::NONE,
        );
        assert!(!ctx.memory(|m| m.is_popup_open(picker)));
    }

    /// A Group with no instrument below has no timeline: the placeholder
    /// lane takes none of the gestures.
    #[test]
    fn a_group_without_an_instrument_has_no_lane_gestures() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let a = app.add_track(InstrumentKind::Bus);
        let b = app.add_track(InstrumentKind::Bus);
        let ids = [app.tracks[a].id, app.tracks[b].id];
        app.group_tracks(&ids).expect("grouped");
        app.selection = crate::Selection::None;
        let ctx = crate::fonts::context();
        let probe = layout_at(&mut app, &ctx, 1200.0);
        let group = app
            .tracks
            .iter()
            .position(|t| t.kind == crate::TrackKind::Group)
            .unwrap();
        let empty = lane_point(&view_of(&app), &probe, group, 9.0);
        double_click(&mut app, &ctx, empty);
        assert!(app.tracks[group].midi_instances.is_empty());
        assert!(app.midi_library.is_empty());
        assert!(open_piano_rolls(&app).is_empty());
    }
}

#[cfg(test)]
mod voice_info_readout_tests {
    use super::*;

    fn readout(count: u32, capacity: u32) -> Option<String> {
        voice_info_readout(&clap_abi::ClapVoiceInfo {
            voice_count: count,
            voice_capacity: capacity,
            flags: 0,
        })
        .map(|(label, _)| label)
    }

    #[test]
    fn shows_the_patch_voices_of_the_capacity() {
        assert_eq!(readout(4, 8).as_deref(), Some("voices 4/8"));
        assert_eq!(readout(16, 16).as_deref(), Some("16 voices"));
        assert_eq!(readout(1, 1).as_deref(), Some("1 voice"));
        assert_eq!(readout(1, 64).as_deref(), Some("voices 1/64"));
    }

    #[test]
    fn a_count_outside_the_spec_shows_the_capacity_alone() {
        // A plugin breaking the spec's `1 <= count <= capacity`.
        assert_eq!(readout(0, 16).as_deref(), Some("16 voices"));
        assert_eq!(readout(9, 8).as_deref(), Some("8 voices"));
        assert_eq!(readout(0, 0), None);
    }
}

#[cfg(test)]
mod tracks_drop_zone_tests {
    use super::*;

    const ROW_HEIGHT: f32 = crate::settings::TrackLayoutConfig::DEFAULT.standard_height;
    const ROW_GAP: f32 = crate::settings::TrackLayoutConfig::DEFAULT.track_spacing;

    const SPLIT: f32 = 200.0;

    /// Where the empty lanes end in these tests: well below the add slot.
    const LANES_BOTTOM: f32 = 600.0;

    /// Three stacked rows (with a gap) and the add slot below them.
    fn rows() -> (Vec<egui::Rect>, egui::Rect) {
        let row = |top: f32| {
            egui::Rect::from_min_size(egui::pos2(10.0, top), egui::vec2(900.0, ROW_HEIGHT))
        };
        let rows: Vec<_> = (0..3)
            .map(|i| row(30.0 + i as f32 * (ROW_HEIGHT + ROW_GAP)))
            .collect();
        let add = row(30.0 + 3.0 * (ROW_HEIGHT + ROW_GAP));
        (rows, add)
    }

    fn lane_of(row: egui::Rect) -> egui::Rect {
        egui::Rect::from_x_y_ranges(SPLIT..=row.right(), row.y_range())
    }

    fn view() -> TimelineView {
        TimelineView::new(4.0, 0.0, 4.0)
    }

    /// Which zone, if any, `pos` lands in over every row plus the add slot.
    fn classify(pos: egui::Pos2) -> Vec<TracksDropZone> {
        let (rows, add) = rows();
        let mut zones: Vec<_> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                tracks_drop_zone(pos, TracksRow::Track(i), *r, SPLIT, view(), lane_of(*r))
            })
            .collect();
        zones.extend(tracks_drop_zone(
            pos,
            TracksRow::BelowTracks {
                lanes_bottom: LANES_BOTTOM,
            },
            add,
            SPLIT,
            view(),
            lane_of(add),
        ));
        zones
    }

    #[test]
    fn each_row_splits_into_header_and_lane_at_the_separator() {
        let (rows, _) = rows();
        for (i, r) in rows.iter().enumerate() {
            let y = r.center().y;
            assert_eq!(
                classify(egui::pos2(SPLIT - 0.5, y)),
                [TracksDropZone::Header { track_idx: i }]
            );
            assert_eq!(
                classify(egui::pos2(20.0, y)),
                [TracksDropZone::Header { track_idx: i }]
            );
            // The split itself is the lane's first pixel: beat 0.
            assert_eq!(
                classify(egui::pos2(SPLIT, y)),
                [TracksDropZone::Lane {
                    track_idx: i,
                    beat: 0.0
                }]
            );
            let lane = lane_of(*r);
            let x = view().beat_to_x(lane, 6.0);
            assert_eq!(
                classify(egui::pos2(x, y)),
                [TracksDropZone::Lane {
                    track_idx: i,
                    beat: view().x_to_beat(lane, x)
                }]
            );
        }
    }

    #[test]
    fn below_the_last_track_the_empty_headers_and_lanes_split_at_the_separator() {
        let (_, add) = rows();
        let y = add.center().y;
        assert_eq!(
            classify(egui::pos2(50.0, y)),
            [TracksDropZone::EmptyHeaders]
        );
        assert_eq!(
            classify(egui::pos2(SPLIT - 0.5, y)),
            [TracksDropZone::EmptyHeaders]
        );
        assert_eq!(
            classify(egui::pos2(SPLIT, y)),
            [TracksDropZone::EmptyLanes { beat: 0.0 }]
        );
        // Both sides reach on down to the footer.
        let below = add.bottom() + 20.0;
        let x = view().beat_to_x(lane_of(add), 6.0);
        let beat = view().x_to_beat(lane_of(add), x);
        assert_eq!(
            classify(egui::pos2(x, below)),
            [TracksDropZone::EmptyLanes { beat }]
        );
        assert_eq!(
            classify(egui::pos2(x, LANES_BOTTOM)),
            [TracksDropZone::EmptyLanes { beat }]
        );
        assert!(classify(egui::pos2(x, LANES_BOTTOM + 1.0)).is_empty());
        for pos in [
            egui::pos2(50.0, below),
            egui::pos2(add.left(), LANES_BOTTOM),
            egui::pos2(SPLIT - 0.5, LANES_BOTTOM),
        ] {
            assert_eq!(classify(pos), [TracksDropZone::EmptyHeaders], "{pos:?}");
        }
        assert!(classify(egui::pos2(50.0, LANES_BOTTOM + 1.0)).is_empty());
        assert!(classify(egui::pos2(add.left() - 1.0, below)).is_empty());
        // Past the pane's right edge, and in the gap between two rows:
        // nothing.
        assert!(classify(egui::pos2(add.right() + 1.0, below)).is_empty());
        let (rows, _) = rows();
        let gap_y = (rows[0].bottom() + rows[1].top()) / 2.0;
        assert!(classify(egui::pos2(500.0, gap_y)).is_empty());
        // Outside the pane horizontally.
        assert!(classify(egui::pos2(5.0, rows[0].center().y)).is_empty());
    }

    /// With the pane full of tracks the footer sits right under the add
    /// row: the empty lanes are just its lane side, never shorter.
    #[test]
    fn the_empty_zones_are_never_shorter_than_the_add_row() {
        let (_, add) = rows();
        let lanes = below_tracks_lanes_rect(add, SPLIT, add.right(), add.top() + 2.0);
        assert_eq!(lanes, lane_of(add));
        let headers = below_tracks_headers_rect(add, SPLIT, add.top() + 2.0);
        assert_eq!(
            headers,
            egui::Rect::from_x_y_ranges(add.left()..=SPLIT, add.y_range())
        );
    }

    /// The two zones mirror each other across the split.
    #[test]
    fn the_empty_headers_mirror_the_empty_lanes() {
        let (_, add) = rows();
        let lanes = below_tracks_lanes_rect(add, SPLIT, add.right(), LANES_BOTTOM);
        let headers = below_tracks_headers_rect(add, SPLIT, LANES_BOTTOM);
        assert_eq!(headers.y_range(), lanes.y_range());
        assert_eq!((headers.left(), headers.right()), (add.left(), SPLIT));
        assert_eq!(lanes.left(), SPLIT);
    }

    #[test]
    fn the_hint_shows_centred_only_where_it_fits() {
        let zone = egui::Rect::from_min_size(egui::pos2(200.0, 100.0), egui::vec2(400.0, 200.0));
        let text = egui::vec2(250.0, 14.0);
        let rect = drop_hint_rect(zone, text).expect("room enough");
        assert_eq!(rect.center(), zone.center());
        assert_eq!(rect.size(), text);
        // Too narrow, or too short: no hint.
        let narrow = egui::Rect::from_min_size(zone.min, egui::vec2(255.0, 200.0));
        assert_eq!(drop_hint_rect(narrow, text), None);
        let short = egui::Rect::from_min_size(zone.min, egui::vec2(400.0, 15.0));
        assert_eq!(drop_hint_rect(short, text), None);
    }

    /// The empty headers' hint sits centred under the "+ Add"
    /// button, never on it, and only where it fits.
    #[test]
    fn the_headers_hint_sits_centred_below_the_add_button() {
        let (_, add) = rows();
        let zone = below_tracks_headers_rect(add, SPLIT, LANES_BOTTOM);
        let text = egui::vec2(150.0, 34.0);
        let rect = empty_headers_hint_rect(zone, add, text).expect("room enough");
        assert!(rect.top() >= add.bottom(), "clear of the button");
        assert_eq!(rect.center().x, zone.center().x);
        assert_eq!(rect.center().y, (add.bottom() + zone.bottom()) / 2.0);
        assert_eq!(rect.size(), text);
        // Only the add row's height below it: no room.
        let full = below_tracks_headers_rect(add, SPLIT, add.bottom() + 20.0);
        assert_eq!(empty_headers_hint_rect(full, add, text), None);
        // Wider than the column less its margins: no hint.
        let wide = egui::vec2(zone.width() - 2.0 * DROP_HINT_MARGIN + 1.0, 14.0);
        assert_eq!(empty_headers_hint_rect(zone, add, wide), None);
        // The add row scrolled out above the zone: centred in all of it.
        let scrolled = egui::Rect::from_x_y_ranges(zone.x_range(), 300.0..=LANES_BOTTOM);
        let rect = empty_headers_hint_rect(scrolled, add, text).expect("room enough");
        assert_eq!(rect.center(), scrolled.center());
    }

    /// The real text wraps to fit the real header column (no word wider
    /// than it), and its lines are centred.
    #[test]
    fn the_headers_hint_wraps_to_the_header_column() {
        let ctx = crate::fonts::context();
        let _ = ctx.run(Default::default(), |_| {});
        let font = egui::TextStyle::Body.resolve(&ctx.style());
        let wrap = SPLIT - 10.0 - 2.0 * DROP_HINT_MARGIN;
        let job = drop_hint_job(EMPTY_HEADERS_HINT, font, egui::Color32::GRAY, wrap);
        let galley = ctx.fonts(|f| f.layout_job(job));
        assert!(galley.size().x <= wrap, "{:?}", galley.size());
        let zone = below_tracks_headers_rect(rows().1, SPLIT, LANES_BOTTOM);
        assert!(drop_hint_rect(zone, galley.size()).is_some());
    }

    fn plugin(is_instrument: bool) -> DragPayload {
        DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(
            crate::clap_host::ClapPluginInfo {
                path: "x.clap".into(),
                plugin_id: "x".into(),
                name: "X".into(),
                vendor: String::new(),
                features: if is_instrument {
                    vec!["instrument".into()]
                } else {
                    Vec::new()
                },
                ..Default::default()
            },
        )))
    }

    /// Every payload on each side below the last track (Q2/Q3).
    #[test]
    fn each_payload_creates_its_track_on_each_side_below_the_tracks() {
        use NewTrackDrop as N;
        let header = TracksDropZone::EmptyHeaders;
        let lanes = TracksDropZone::EmptyLanes { beat: 3.0 };
        let wav = DragPayload::Wav("a.wav".into());
        let midi = DragPayload::MidiFromLibrary(1);
        let automation = DragPayload::AutomationFromLibrary(1);
        let placed = |kind| DragPayload::Instance {
            kind,
            source_track_idx: 0,
            instance_id: 1,
            grab_offset_beats: 0.0,
        };
        let cases: [(&DragPayload, Option<N>, Option<N>); 8] = [
            (&plugin(true), Some(N::Instrument), Some(N::Instrument)),
            (&plugin(false), None, None),
            (
                &wav,
                Some(N::SamplerWithSample),
                Some(N::SamplesTrackWithClip),
            ),
            (&midi, None, Some(N::EmptyInstrumentWithClip)),
            (&automation, None, Some(N::AutomationWithClip)),
            // A placed clip only lands on the empty lanes.
            (
                &placed(ClipKind::Midi),
                None,
                Some(N::EmptyInstrumentWithClip),
            ),
            (
                &placed(ClipKind::Sample),
                None,
                Some(N::SamplesTrackWithClip),
            ),
            (
                &placed(ClipKind::Automation),
                None,
                Some(N::AutomationWithClip),
            ),
        ];
        for (i, (payload, on_header, on_lanes)) in cases.into_iter().enumerate() {
            assert_eq!(below_tracks_drop(header, payload), on_header, "case {i}");
            assert_eq!(below_tracks_drop(lanes, payload), on_lanes, "case {i}");
        }
        // A reorder never creates a track.
        let reorder = DragPayload::TrackReorder { track_id: 0 };
        assert_eq!(below_tracks_drop(header, &reorder), None);
        assert_eq!(below_tracks_drop(lanes, &reorder), None);
        // A track row's own zones are never "below the tracks".
        let row = TracksDropZone::Lane {
            track_idx: 0,
            beat: 0.0,
        };
        assert_eq!(below_tracks_drop(row, &plugin(true)), None);
    }

    #[test]
    fn the_separator_rect_is_pixel_aligned_and_ends_at_the_split() {
        let y = egui::Rangef::new(0.0, 100.0);
        let r = tracks_separator_rect(200.0, y, 2.0, 1.0);
        assert_eq!((r.left(), r.right()), (198.0, 200.0));
        assert_eq!(r.y_range(), y);
        // A fractional split rounds to the nearest physical pixel.
        let r = tracks_separator_rect(200.3, y, 2.0, 1.0);
        assert_eq!(r.right(), 200.0);
        let r = tracks_separator_rect(200.3, y, 2.0, 2.0);
        assert_eq!(r.right(), 200.5);
    }
}

#[cfg(test)]
mod lane_click_tests {
    use super::*;

    /// Clicks at `x` positions on a 100-px, 4-beat lane holding one clip
    /// over beats 0..1; returns each click's classification.
    fn clicks(xs: &[f32]) -> Vec<ListClick> {
        let ctx = crate::fonts::context();
        let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 20.0));
        let view = TimelineView::new(1.0, 0.0, 4.0);
        let hit = |beat: f32| (beat < 1.0).then_some(7);
        let mut time = 0.0;
        let mut out = Vec::new();
        for &x in xs {
            let pos = egui::pos2(x, 10.0);
            for button in [None, Some(true), Some(false)] {
                time += 0.02;
                let mut events = vec![egui::Event::PointerMoved(pos)];
                if let Some(pressed) = button {
                    events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let input = egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(200.0, 200.0),
                    )),
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let response =
                            ui.interact(lane, egui::Id::new("lane"), egui::Sense::click());
                        let click = lane_click(ui, "lane", &response, view, lane, 4, hit);
                        if button == Some(false) {
                            out.push(click);
                        }
                    });
                });
            }
        }
        out
    }

    /// A click on the clip then a quick click on empty space is two single
    /// clicks, not a double-click that would create a clip there.
    #[test]
    fn a_clip_then_empty_space_is_no_double_click() {
        assert_eq!(
            clicks(&[10.0, 60.0]),
            [ListClick::Single, ListClick::Single]
        );
    }

    #[test]
    fn two_clicks_on_one_target_are_a_double_click() {
        use ListClick::{Double, Single};
        // On the clip, anywhere on it.
        assert_eq!(clicks(&[5.0, 20.0]), [Single, Double]);
        // Empty space within one grid cell (1/4 beat = 6.25 px).
        assert_eq!(clicks(&[60.0, 61.0]), [Single, Double]);
        // Empty space a cell apart.
        assert_eq!(clicks(&[60.0, 70.0]), [Single, Single]);
    }
}

#[cfg(test)]
mod name_pill_tests {
    use super::*;

    fn fill_of(ctx: &egui::Context, r: &egui::Response) -> Option<egui::Color32> {
        ctx.data(|d| d.get_temp(r.id.with("toggle_fill")))
    }

    /// The name pill is a `PillStyle::TRACK` pill: bare while unselected, the track's
    /// colour while selected; the add-track pill is as tall, in the DAW colours.
    #[test]
    fn the_name_pill_and_the_add_pill_share_one_height() {
        let ctx = crate::fonts::context();
        let highlight = egui::Color32::from_rgb(200, 90, 40);
        let mut rects = Vec::new();
        let mut fills = Vec::new();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for selected in [false, true] {
                    let r = draw_track_name_button(ui, selected, highlight, "Bass", None, None);
                    fills.push(fill_of(ctx, &r));
                    rects.push(r.rect);
                }
                let add_width = super::super::widgets::pill_width(ui, ADD_TRACK_LABEL);
                let add = super::super::widgets::pill_sized(
                    ui,
                    ADD_TRACK_LABEL,
                    egui::vec2(add_width, KNOB_SIZE),
                    false,
                    crate::theme::palette().daw_accent,
                    true,
                );
                fills.push(fill_of(ctx, &add));
                rects.push(add.rect);
            });
        });
        for r in &rects[..2] {
            assert_eq!(r.size(), egui::vec2(NAME_COL_WIDTH, KNOB_SIZE));
        }
        assert_eq!(rects[2].height(), KNOB_SIZE);
        assert!(rects[2].width() < NAME_COL_WIDTH, "{:?}", rects[2]);
        assert_eq!(fills[0], Some(egui::Color32::TRANSPARENT));
        assert_eq!(fills[1], Some(highlight));
        let daw_base = ctx.style().visuals.widgets.inactive.bg_fill;
        assert_eq!(fills[2], Some(daw_base));
    }
}
