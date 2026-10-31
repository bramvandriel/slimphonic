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

/// The shortest stretch of song the Tracks pane zooms in to, in seconds (Bram, 2026-10-30:
/// sample edits at the 20 ms scale, which then spans close to half the lane). Not shorter:
/// the view's beats are `f32`, a pixel at this zoom is about one ulp a few hundred bars in.
pub(crate) const TRACKS_MIN_VISIBLE_SECS: f32 = 0.05;

/// [`TRACKS_MIN_VISIBLE_SECS`] in bars at `tempo_bpm`, the Tracks pane's closest zoom.
pub(crate) fn tracks_min_visible_bars(tempo_bpm: f32, bar_beats: f32) -> f32 {
    TRACKS_MIN_VISIBLE_SECS * tempo_bpm.max(1.0) / 60.0 / bar_beats.max(0.01)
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
/// placed on a new track of its kind, and a MIDI or automation clip
/// already placed on a track, moved (or, Ctrl-dragged, copied) onto one;
/// a placed sample clip stays on its track (Bram, 2026-10-30: only a new
/// sample from the Browser makes a Samples track there). An effect needs an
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
        DragPayload::Instance { kind, .. } if lanes => match kind {
            ClipKind::Midi => Some(NewTrackDrop::EmptyInstrumentWithClip),
            ClipKind::Sample => None,
            ClipKind::Automation => Some(NewTrackDrop::AutomationWithClip),
        },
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
    // The renders the clips play, at `mix_rate`: a clip zoomed in past its overview draws
    // from its frames.
    clip_renders: &crate::decoded_audio::DecodedAudioCache<crate::app_clip_audio::ClipAudioKey>,
    mix_rate: u32,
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
                        let ratio = inst.stretch.ratio(lib_clip.tempo_bpm, tempo_bpm);
                        let secs_per_beat = stretch_grips::source_secs_per_beat(tempo_bpm, ratio);
                        let render = crate::app_clip_audio::ClipAudioKey::of(inst.sample_id, ratio);
                        let frames = clip_renders
                            .get(&render, mix_rate)
                            .map(|buffer| ClipFrames {
                                buffer,
                                rate: mix_rate as f32,
                                song_secs_per_beat: 60.0 / tempo_bpm.max(1.0),
                            });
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
                            frames,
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
                top.fade_in_tension,
                top.fade_in_crosses,
                true,
            ),
            (
                top.end_beat - top.fade_out_beats,
                top.fade_out_beats,
                top.fade_out_tension,
                top.fade_out_crosses,
                false,
            ),
        ];
        for (from, beats, tension, crosses, rising) in edges {
            if !crosses || beats <= 0.0 {
                continue;
            }
            // The engine's own mirror of the top fade's level, so what is drawn plays.
            let points: Vec<(f64, f32)> = (0..=STEPS)
                .map(|k| {
                    let t = k as f32 / STEPS as f32;
                    let g = curve::sine_fade(if rising { t } else { 1.0 - t }, tension);
                    (
                        from + beats * f64::from(t),
                        curve::sine_fade_mirror(g, tension),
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
    let line = |from_beat: f64, beats: f64, tension: f32, rising: bool| {
        if beats <= 0.0 {
            return;
        }
        let points = crate::ui::widgets::envelope_polyline(24, |t| {
            let gain = curve::sine_fade(if rising { t } else { 1.0 - t }, tension);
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
        resolved.fade_in_tension,
        true,
    );
    line(
        resolved.end_beat - resolved.fade_out_beats,
        resolved.fade_out_beats,
        resolved.fade_out_tension,
        false,
    );
}

/// The audio a sample clip plays, for drawing it closer than its overview resolves: the
/// clip's render at the engine's rate (stretched as it plays, before the clip gain).
#[derive(Clone, Copy)]
pub(crate) struct ClipFrames<'a> {
    pub buffer: &'a crate::audio::AudioBuffer,
    pub rate: f32,
    /// Seconds per beat of the song: the render plays one frame per `1 / rate` of these.
    pub song_secs_per_beat: f32,
}

/// The overview resolves a column while it has at least this many buckets in it; closer,
/// a clip with its render in hand is drawn from its frames.
const OVERVIEW_BUCKETS_PER_COLUMN: f32 = 0.5;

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
/// `frames`, when given, is drawn from instead once the overview is too coarse.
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
    frames: Option<ClipFrames<'_>>,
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
    // Only where the content plays: a box cropped past the sample's end stays bare
    // there, the waveform at its true playtime instead of spread over the box.
    let content_x = |beat: f32| view.beat_to_x(lane_rect, start_beat + beat - trim_start);
    let wave_rect = egui::Rect::from_min_max(
        egui::pos2(content_x(first_beat).max(vis_left), clip_rect.top() + 2.0),
        egui::pos2(
            content_x(last_beat).min(vis_right),
            clip_rect.bottom() - 2.0,
        ),
    );
    if wave_rect.width() < 1.0 {
        return;
    }
    let columns = wave_rect.width().round().max(1.0) as usize;
    let source_secs = (last_beat - first_beat) * seconds_per_beat;
    let overview_too_coarse =
        source_secs * buckets_per_second / (columns as f32) < OVERVIEW_BUCKETS_PER_COLUMN;
    // Zoomed in past the overview: the frames the clip plays, exact at any zoom (Bram,
    // 2026-10-30: edits at the 20 ms scale need the real waveform, not 4 ms blocks).
    let cols = match frames.filter(|_| overview_too_coarse) {
        Some(f) => {
            let frame_at =
                |beat: f32| f64::from(beat) * f64::from(f.song_secs_per_beat) * f64::from(f.rate);
            let len = (f.buffer.samples.len() / 2).min(f.buffer.frames);
            crate::waveform_overview::columns_from_frames(
                &f.buffer.samples[..len * 2],
                frame_at(first_beat),
                frame_at(last_beat),
                columns,
            )
        }
        None => crate::waveform_overview::columns_for(
            buckets,
            buckets_per_second,
            first_beat * seconds_per_beat,
            last_beat * seconds_per_beat,
            columns,
        ),
    };
    paint_waveform_columns(painter, wave_rect, &cols, channels, color, gain);
}

/// Paints one pixel column per entry of `cols` from `rect`'s left: stereo shares a centre
/// line, the left channel rectified upward in the upper half, the right channel rectified
/// downward in the lower half; mono is one envelope, full height.
fn paint_waveform_columns(
    painter: &egui::Painter,
    rect: egui::Rect,
    cols: &[[f32; 4]],
    channels: u8,
    color: egui::Color32,
    gain: f32,
) {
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
        let note_key = self.computer_keys.keyboard.note_key();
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
                        self.computer_keys.keyboard.low_octave,
                        self.computer_keys.keyboard.note_key(),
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
        let config = self.tracks_view.track_layout_config;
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
                            midi_takes: &self.takes.midi_takes,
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
                            clip_renders: &self.clip_audio.cache,
                            next_midi_instance_id: self.ids.next_midi_instance_id,
                            next_sample_instance_id: self.ids.next_sample_instance_id,
                            next_automation_instance_id: self.ids.next_automation_instance_id,
                            automation_target_params: &automation_target_params,
                            last_touched_target: last_touched_target.as_ref(),
                            recent_touch_targets: &recent_touch_targets,
                            input_sources: &self.input_sources,
                            automated_strip_knobs: &automated_strip_knobs,
                            bound_input_picks: &bound_input_picks,
                            available_plugins: &listed_plugins,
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
                            let Some(layout) = self.tracks_view.track_layout.row(i).copied() else {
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
                        let rows_end = rows_origin.y + self.tracks_view.track_layout.content_height();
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
            self.tracks_view.tracks_scroll_y = scroll_output.state.offset.y;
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
            return false;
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
        let popup_id = egui::Id::new("clip_rename_popup");
        // Last frame's measured size; a close estimate on the first.
        let size = egui::AreaState::load(ctx, popup_id)
            .and_then(|state| state.size)
            .unwrap_or(egui::vec2(224.0, 64.0));
        let popup_pos = self
            .renames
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
                .renames
                .clip_rename
                .show(ui, |ui, edit| ui.add_sized([200.0, 20.0], edit));
            if let RenameEvent::Confirmed(desired) = event {
                let _ = match clip_ref {
                    ClipRef::Midi(id) => self.rename_midi_clip(id, &desired),
                    ClipRef::Sample(id) => self.rename_sample_clip(id, &desired),
                    ClipRef::Automation(id) => self.rename_automation_clip(id, &desired),
                };
                self.renames.clip_rename.finish();
            }
        });
        if !still_open {
            self.renames.clip_rename.finish();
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
mod name_pill_tests;
