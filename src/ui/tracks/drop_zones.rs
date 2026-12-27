//! Where a drag dropped on the Tracks pane lands: row drop targets, the header/lane zones and the drop areas below the last track.

use super::*;

/// What a drag over one track row lights up, and where its drop lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowDropTarget {
    /// The lane alone: a clip (or sample) placed at the pointer's beat.
    Lane,
    /// The whole row: something that loads onto the track itself.
    WholeRow,
}

/// The kind a dragged plugin is dropped as: the catalogue's, then the scan's
/// (`PluginPrefs::kind_of`); `None` when the drag is no plugin. Resolved once per frame, so the
/// row checks need no prefs.
pub(crate) fn dragged_plugin_kind(
    prefs: &crate::plugin_prefs::PluginPrefs,
    dragging: Option<&DragPayload>,
) -> Option<crate::HostedKind> {
    match dragging {
        Some(DragPayload::Plugin(plugin)) => Some(prefs.kind_of(plugin)),
        _ => None,
    }
}

/// The one rule for dropping `payload` on a `track_kind` row, on its lane
/// side (`on_lane`) or its header side; `None` means the row neither lights
/// up nor accepts it. An Automation track takes only automation clips: it
/// has no instrument and no effect chain. An effect lands anywhere on a row whose chain
/// takes it (`TrackKind::chain_takes`: a MIDI track has no audio chain, a MIDI effect needs a
/// Group with `accepts_midi` or an Instrument), and an Instrument row an instrument plugin (a
/// Group gets a new Instrument track inside it for one,
/// `add_instrument_into_group`; a track's kind never changes, so no other row takes one); a Bus has no lane, so a
/// sample never lands there, and a Group's lane takes MIDI clips only
/// while `accepts_midi`. A reorder or routing cable is handled elsewhere.
/// `plugin_kind` is the dragged plugin's kind (`dragged_plugin_kind`).
pub(crate) fn row_drop_target(
    track_kind: crate::TrackKind,
    accepts_midi: bool,
    payload: &DragPayload,
    plugin_kind: Option<crate::HostedKind>,
    on_lane: bool,
) -> Option<RowDropTarget> {
    if let Some(accepted) = track_accepts_clip(track_kind, accepts_midi, payload) {
        return (on_lane && accepted).then_some(RowDropTarget::Lane);
    }
    match payload {
        // A MIDI effect, plugin or carried slot, lands on a track that plays notes.
        DragPayload::Plugin(_) => match plugin_kind {
            Some(crate::HostedKind::Instrument) => matches!(
                track_kind,
                crate::TrackKind::Instrument | crate::TrackKind::Group
            ),
            Some(kind) => crate::app_effect_move::effect_role_of(kind)
                .is_some_and(|role| track_kind.chain_takes(accepts_midi, role)),
            None => false,
        }
        .then_some(RowDropTarget::WholeRow),
        DragPayload::EffectSlot { from, .. } => track_kind
            .chain_takes(accepts_midi, from.role())
            .then_some(RowDropTarget::WholeRow),
        // A Browser sample lands only on a Samples or Recording track's
        // lane (Bram 2026-10-10): never on an Instrument, Automation, Bus or
        // Group row, where it used to load into the track's Sampler.
        DragPayload::Wav(_) => {
            (on_lane && track_kind.supports_sample_clips()).then_some(RowDropTarget::Lane)
        }
        _ => None,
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
    /// A Reference track with the sample as its clip at beat 0 (the drop line, which shows
    /// while no Reference exists).
    ReferenceWithClip,
}

/// What dropping `payload` on one of the two zones below the last track
/// does; `None` means the zone neither lights up nor accepts it. Only
/// what comes from the Browser makes a track: the empty headers take what
/// loads onto a new track (an instrument, a sample for a Sampler), the
/// empty lanes also a library clip, placed on a new track of its kind. A
/// clip already placed on a track never makes one, so a drag that
/// overshoots the last track ends where it started. An effect needs an
/// existing track's chain and a reorder only moves tracks around, so
/// neither creates a track either.
pub(crate) fn below_tracks_drop(
    zone: TracksDropZone,
    payload: &DragPayload,
    plugin_kind: Option<crate::HostedKind>,
) -> Option<NewTrackDrop> {
    let lanes = match zone {
        TracksDropZone::EmptyHeaders => false,
        TracksDropZone::EmptyLanes { .. } => true,
        TracksDropZone::Header { .. } | TracksDropZone::Lane { .. } => return None,
    };
    match payload {
        DragPayload::Plugin(_) if plugin_kind == Some(crate::HostedKind::Instrument) => {
            Some(NewTrackDrop::Instrument)
        }
        DragPayload::Wav(_) if lanes => Some(NewTrackDrop::SamplesTrackWithClip),
        DragPayload::Wav(_) => Some(NewTrackDrop::SamplerWithSample),
        DragPayload::MidiFromLibrary(_)
        | DragPayload::MidiFile(_)
        | DragPayload::NewGenerator(_)
            if lanes =>
        {
            Some(NewTrackDrop::EmptyInstrumentWithClip)
        }
        DragPayload::AutomationFromLibrary(_) | DragPayload::NewLfoMacher if lanes => {
            Some(NewTrackDrop::AutomationWithClip)
        }
        _ => None,
    }
}

/// Where the two drop zones below the last track sit this frame.
#[derive(Clone, Copy)]
pub(super) struct BelowTracksLayout {
    /// The "+ Add" row, in screen space (it may be scrolled out).
    pub(super) add_row: egui::Rect,
    /// The scroll area's visible part down to the footer: nothing outside
    /// it is a drop zone.
    pub(super) visible: egui::Rect,
    pub(super) split_x: f32,
    /// For the beat under the pointer.
    pub(super) ruler: egui::Rect,
    /// The pane's box, armed by a drag from these lanes.
    pub(super) select_box: crate::ui::SelectBox,
}

/// The label of the add-track pill under the last track.
pub(super) const ADD_TRACK_LABEL: &str = "+ Add";

/// Space kept around a drop hint inside its zone.
pub(super) const DROP_HINT_MARGIN: f32 = 8.0;

/// A drop hint's rect, centred in `zone`, when it fits there with some
/// margin; `None` when there is no room for it.
pub(super) fn drop_hint_rect(zone: egui::Rect, text_size: egui::Vec2) -> Option<egui::Rect> {
    let fits = zone.width() >= text_size.x + 2.0 * DROP_HINT_MARGIN
        && zone.height() >= text_size.y + DROP_HINT_MARGIN;
    fits.then(|| egui::Rect::from_center_size(zone.center(), text_size))
}

/// The empty headers' hint rect: centred in the part of `zone` below the
/// add row, so it never covers the "+ Add" button.
pub(super) fn empty_headers_hint_rect(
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

/// The empty lanes' hint rect: centred across `zone`, its line level with the first line of
/// the headers' hint; centred in height too where that one has no room.
pub(super) fn empty_lanes_hint_rect(
    zone: egui::Rect,
    headers_hint: Option<egui::Rect>,
    text_size: egui::Vec2,
) -> Option<egui::Rect> {
    let mut rect = drop_hint_rect(zone, text_size)?;
    if let Some(headers) = headers_hint {
        rect = rect.translate(egui::vec2(0.0, headers.top() - rect.top()));
    }
    Some(rect)
}

/// A drop hint's text: lines centred, wrapped at `wrap_width`.
pub(super) fn drop_hint_job(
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
/// `wrap_width`, wherever `place` puts its rect, which it returns.
fn draw_drop_hint(
    ui: &egui::Ui,
    wrap_width: f32,
    text: &str,
    place: impl FnOnce(egui::Vec2) -> Option<egui::Rect>,
) -> Option<egui::Rect> {
    let color = ui.visuals().weak_text_color();
    let job = drop_hint_job(
        text,
        egui::TextStyle::Body.resolve(ui.style()),
        color,
        wrap_width,
    );
    let galley = ui.painter().layout_job(job);
    let rect = place(galley.size())?;
    // A centred galley's rect does not start at its origin.
    let origin = rect.min - galley.rect.min.to_vec2();
    ui.painter().galley(origin, galley, color);
    Some(rect)
}

/// The empty headers and the empty lanes below the last track: each
/// side's hint text (always, when it fits), the highlight of whichever
/// zone a droppable payload hovers, and the drop itself.
pub(super) fn draw_below_tracks_drop_zones(
    ui: &egui::Ui,
    // The drag, with its plugin's kind (`dragged_plugin_kind`).
    dragging: Option<(&DragPayload, Option<crate::HostedKind>)>,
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

    let mut headers_hint = None;
    if header.is_positive() {
        // The header column is narrow: wrap to it, inside the margins.
        let wrap_width = (header.width() - 2.0 * DROP_HINT_MARGIN).max(0.0);
        headers_hint = draw_drop_hint(
            ui,
            wrap_width,
            texts::text("tracks.empty_headers_hint"),
            |size| empty_headers_hint_rect(header, add_row, size),
        );
    }
    if lanes.is_positive() {
        // The lanes are wide: one line, or none.
        draw_drop_hint(
            ui,
            f32::INFINITY,
            texts::text("tracks.empty_lanes_hint"),
            |size| empty_lanes_hint_rect(lanes, headers_hint, size),
        );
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

    let (Some((payload, dragged_plugin_kind)), Some(pos)) = (dragging, pointer_pos) else {
        return;
    };
    if !visible.contains(pos) {
        return;
    }
    let row = TracksRow::BelowTracks { lanes_bottom };
    let Some(zone) = tracks_drop_zone(pos, row, add_row, split_x, view, ruler) else {
        return;
    };
    let Some(drop) = below_tracks_drop(zone, payload, dragged_plugin_kind) else {
        return;
    };
    let (highlight, beat) = match zone {
        TracksDropZone::EmptyLanes { beat } => (lanes, beat),
        _ => (header, 0.0),
    };
    ui.painter().rect_stroke(
        highlight.shrink(3.0),
        4.0,
        egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().drag_drop_highlight),
        egui::StrokeKind::Inside,
    );
    if pointer_released {
        actions.drop_below_tracks = Some((drop, beat));
    }
}

/// How tall the drop line is, where the pinned strip would sit.
pub(super) const REFERENCE_DROP_LINE_HEIGHT: f32 = 18.0;

/// Whether the drop line shows: an audio file is dragged and the song has no Reference yet.
pub(super) fn reference_drop_line_shown(
    dragging: Option<&DragPayload>,
    tracks: &[crate::Track],
) -> bool {
    matches!(dragging, Some(DragPayload::Wav(_))) && !tracks.iter().any(|t| t.kind.is_outside_mix())
}

/// Paints the drop line over `rect` and queues the drop that makes a Reference track with the
/// dragged file at beat 0.
pub(super) fn draw_reference_drop_line(
    ui: &egui::Ui,
    rect: egui::Rect,
    pointer_pos: Option<egui::Pos2>,
    pointer_released: bool,
    actions: &mut TracksPaneActions,
) {
    let hovered = pointer_pos.is_some_and(|p| rect.contains(p));
    let palette = theme::palette();
    let color = if hovered {
        palette.drag_drop_highlight
    } else {
        ui.visuals().weak_text_color()
    };
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(theme::BORDER_WIDTH, color),
    );
    draw_drop_hint(
        ui,
        f32::INFINITY,
        texts::text("tracks.reference_drop_hint"),
        |size| drop_hint_rect(rect, size),
    );
    if hovered && pointer_released {
        actions.drop_below_tracks = Some((NewTrackDrop::ReferenceWithClip, 0.0));
    }
}
