//! The central panel: the track list (knob/name/mute/lane rows) and its
//! ruler, the zoomable/scrollable timeline view those rows share with the
//! piano roll, drag/resize handling for placed MIDI instances, and the
//! piano-roll pop-out windows.

use eframe::egui;

use super::timeline::{
    apply_timeline_pan, apply_timeline_zoom, draw_horizontal_scrollbar, draw_playhead, draw_ruler,
    TimelineView, OVERSCROLL_BARS,
};
use super::widgets::knob_ui;
use crate::app_midi::{first_instance_of, tracks_placing};
use crate::ui::KnobSize;
use crate::{
    automation, blend_color, instance_notes, instrument_viewport_id, name_color, parameters,
    piano_roll, piano_roll_viewport_id, row_frame, row_prefix_spacer, snap_beat, theme,
    truncate_label, AnyPluginInfo, AutomationClipInstance, ClipRef, DragPayload, InstrumentKind,
    InstrumentSlot, MidiClipInstance, SampleClipInstance, SampleLibraryClip, SlimphonyApp, Track,
    KNOB_SIZE, LONG_PRESS_SECONDS, MUTE_COL_WIDTH, NAME_COL_WIDTH, NAME_MAX_CHARS,
    REORDER_HANDLE_WIDTH, ROW_GAP, ROW_HEIGHT, RULER_HEIGHT,
};

/// Which instance (if any) on this lane a beat position falls within.
fn hit_test_midi_instance(
    instances: &[MidiClipInstance],
    beat: f32,
    midi_library: &[piano_roll::MidiClip],
    beats_per_bar: f32,
) -> Option<u64> {
    instances
        .iter()
        .find(|c| {
            beat >= c.start_beat
                && beat < c.start_beat + c.effective_length(midi_library, beats_per_bar)
        })
        .map(|c| c.id)
}

/// Same idea as `hit_test_midi_instance`, for a Sample track's lane.
fn hit_test_sample_instance(instances: &[SampleClipInstance], beat: f32) -> Option<u64> {
    instances
        .iter()
        .find(|c| beat >= c.start_beat && beat < c.start_beat + c.length_beats)
        .map(|c| c.id)
}

/// Whether `track_kind` accepts a lane-drop of `payload` — a Sample
/// clip only ever lands on a Sample track, a MIDI clip (placed or fresh
/// from the library) only on an Instrument track, an Automation clip
/// only on an Automation track. A Bus never reaches this check at all
/// (it returns early with its own plain, lane-less row before this
/// point), so it already can't accept any clip. Anything that isn't one
/// of these three clip-drag kinds (a Wav/Plugin/RouteConnection/
/// TrackReorder drag) is outside what this check is about at all, so it
/// says yes and lets whatever *other* logic already governs that drag
/// kind decide.
fn track_accepts_clip_drop(track_kind: crate::TrackKind, payload: &DragPayload) -> bool {
    match payload {
        DragPayload::MidiInstance { .. } | DragPayload::MidiFromLibrary(_) => {
            track_kind == crate::TrackKind::Instrument
        }
        DragPayload::SampleInstance { .. } => track_kind == crate::TrackKind::Sample,
        DragPayload::AutomationInstance { .. } | DragPayload::AutomationFromLibrary(_) => {
            track_kind == crate::TrackKind::Automation
        }
        _ => true,
    }
}

/// Same idea again, for an Automation track's lane — `automation_library`
/// is needed (unlike `hit_test_sample_instance`) since an instance's own
/// on-lane length is always its referenced library clip's `length_beats`,
/// not something the instance carries directly.
pub(crate) fn hit_test_automation_instance(
    instances: &[AutomationClipInstance],
    beat: f32,
    automation_library: &[automation::AutomationLibraryClip],
) -> Option<u64> {
    instances
        .iter()
        .find(|c| {
            automation_library
                .iter()
                .find(|lib| lib.id == c.clip_id)
                .is_some_and(|lib| beat >= c.start_beat && beat < c.start_beat + lib.length_beats)
        })
        .map(|c| c.id)
}

/// Same idea as `hit_test_instance_edges`, for a Sample track's lane —
/// no library lookup needed since a `SampleClipInstance` already carries
/// its own current `length_beats` directly. Both funnel through
/// `hit_test_edges_generic`, which is the one place the actual
/// edge/body hit-testing math lives — a MIDI instance's "length" just
/// costs an extra library lookup (`effective_length`) to arrive at
/// before it gets there.
fn hit_test_sample_instance_edges(
    instances: &[SampleClipInstance],
    view: TimelineView,
    rect: egui::Rect,
    pos: egui::Pos2,
) -> Option<InstanceHit> {
    hit_test_edges_generic(
        instances
            .iter()
            .map(|inst| (inst.id, inst.start_beat, inst.length_beats)),
        view,
        rect,
        pos,
    )
}

/// The shared edge/body hit-test core behind both
/// `hit_test_instance_edges` (MIDI) and `hit_test_sample_instance_edges`
/// (Sample) — each just adapts its own instance list into plain
/// `(id, start_beat, length)` triples first, since that's genuinely all
/// this math needs regardless of which kind of clip it's testing.
fn hit_test_edges_generic(
    items: impl Iterator<Item = (u64, f32, f32)>,
    view: TimelineView,
    rect: egui::Rect,
    pos: egui::Pos2,
) -> Option<InstanceHit> {
    const EDGE_PX: f32 = 6.0;
    let items: Vec<(u64, f32, f32)> = items.collect();
    // Edges first, checked directly in pixel space across every instance
    // — the exact right edge is precisely where "is `beat` inside
    // `[start, start+length)`" (a half-open range) says *no*, so gating
    // edge detection behind that containment check the way the body-hit
    // fallback below does would make the edge itself the one place a
    // resize drag could never actually start from.
    for &(id, start, length) in &items {
        let left_x = view.beat_to_x(rect, start);
        let right_x = view.beat_to_x(rect, start + length);
        if (pos.x - right_x).abs() <= EDGE_PX {
            return Some(InstanceHit::RightEdge(id));
        }
        if (pos.x - left_x).abs() <= EDGE_PX {
            return Some(InstanceHit::LeftEdge(id));
        }
    }
    let beat = view.x_to_beat(rect, pos.x);
    items
        .into_iter()
        .find(|&(_, start, length)| beat >= start && beat < start + length)
        .map(|(id, _, _)| InstanceHit::Body(id))
}

/// What part of an instance the pointer landed on — decides whether a
/// drag moves the whole instance or trims one of its edges.
enum InstanceHit {
    Body(u64),
    LeftEdge(u64),
    RightEdge(u64),
}

/// Hit-tests `pos` against `instances`, including a small pixel tolerance
/// around each instance's edges so a resize drag is easy to grab —
/// mirrors the piano roll's own note-edge tolerance.
fn hit_test_instance_edges(
    instances: &[MidiClipInstance],
    view: TimelineView,
    rect: egui::Rect,
    pos: egui::Pos2,
    midi_library: &[piano_roll::MidiClip],
    beats_per_bar: f32,
) -> Option<InstanceHit> {
    hit_test_edges_generic(
        instances.iter().map(|inst| {
            (
                inst.id,
                inst.start_beat,
                inst.effective_length(midi_library, beats_per_bar),
            )
        }),
        view,
        rect,
        pos,
    )
}

#[derive(Clone, Copy, PartialEq)]
enum InstanceDragKind {
    ResizeLeft,
    ResizeRight,
}

/// Local (not `self.dragging`-based) drag state for trimming an
/// instance's edges, stored in `ui.memory()` keyed per-lane — a resize
/// never crosses tracks, so unlike a body-drag move it doesn't need the
/// app-wide pick-up/ghost/drop-zone machinery, just live mutation of the
/// instance for the duration of the drag.
#[derive(Clone, Copy)]
struct InstanceDragState {
    instance_id: u64,
    kind: InstanceDragKind,
    orig_start_beat: f32,
    orig_trim_start: f32,
    orig_length: f32,
}

/// Pure resize math for trimming an instance's left edge — the offset
/// into the clip and the start move together (clamped so the offset
/// can't go negative and the window can't shrink below the grid's
/// minimum), while the end stays put. Returns the new
/// `(start_beat, trim_start, length)`. Extracted out of the drag
/// handler specifically so it's unit-testable without a live egui
/// context/pointer — see `resize_tests` below.
fn resize_left_result(
    state: &InstanceDragState,
    delta_beats: f32,
    grid_division: u32,
    snap_enabled: bool,
) -> (f32, f32, f32) {
    // Capped at `orig_length`, not just floored at 0 — a clip shorter
    // than one grid division (a sample trimmed down elsewhere, say)
    // would otherwise make `orig_length - min_len` fall below
    // `-orig_trim_start` and hand `clamp` a min greater than its max,
    // which panics rather than clamping. Capping keeps the low/high
    // pair correctly ordered while still shrinking as far as the clip
    // actually allows.
    let min_len = (1.0 / grid_division.max(1) as f32).min(state.orig_length.max(0.0));
    let raw_start = state.orig_start_beat + delta_beats;
    let snapped_start = snap_beat(raw_start, grid_division, snap_enabled).max(0.0);
    let applied_delta = (snapped_start - state.orig_start_beat)
        .clamp(-state.orig_trim_start, state.orig_length - min_len);
    (
        state.orig_start_beat + applied_delta,
        state.orig_trim_start + applied_delta,
        state.orig_length - applied_delta,
    )
}

/// Pure resize math for trimming/extending an instance's right edge.
/// `max_length` is `f32::MAX` for a looped clip (or one whose backing
/// clip wasn't found), otherwise the clip's own note-content length
/// minus the trim offset — computing that is the caller's job since it
/// needs the MIDI library lookup; this function only does the
/// beat/snap/clamp arithmetic. Returns the new `length`.
fn resize_right_result(
    state: &InstanceDragState,
    delta_beats: f32,
    grid_division: u32,
    snap_enabled: bool,
    max_length: f32,
) -> f32 {
    // Capped at `max_length`, not just at 0 — a sample clip trimmed
    // deep enough from the left that its remaining natural content is
    // shorter than one grid division (`max_length < min_len`) would
    // otherwise hand `clamp` a min greater than its max and panic. This
    // pins the length to exactly `max_length` in that case rather than
    // padding the block out with silence just to hit the grid's minimum.
    let min_len = (1.0 / grid_division.max(1) as f32).min(max_length.max(0.0));
    let raw_end = state.orig_start_beat + state.orig_length + delta_beats;
    let snapped_end = snap_beat(raw_end, grid_division, snap_enabled);
    (snapped_end - state.orig_start_beat).clamp(min_len, max_length)
}

/// A track's name must be alphanumeric and at least 2 characters — the
/// auto-generated defaults (which use ". " and spaces) bypass this since
/// they're not user input, only a manual rename goes through it.
fn is_valid_track_name(s: &str) -> bool {
    s.chars().count() >= 2 && s.chars().all(|c| c.is_alphanumeric())
}

/// What `instrument_picker_ui` handed back — quick-add a Bus or a Sample
/// track (neither takes an instrument), or a specific discovered CLAP
/// instrument plugin (which the two bundled modules are just ordinary
/// entries of, same as Vital or anything else found on disk).
enum PickedInstrument {
    Bus,
    Sample,
    Automation,
    /// A bare Instrument track with no plugin loaded, named "(empty)" —
    /// the add-track slot's own way of adding an instrument now, instead
    /// of flattening every discovered plugin into that first menu. The
    /// user then picks a specific plugin from the empty track's own name
    /// button, which opens the same instrument list one level deeper
    /// (see the name-click handling in `draw_tracks_view`).
    EmptyInstrument,
    Clap {
        path: std::path::PathBuf,
        plugin_id: String,
        name: String,
    },
    Vst3 {
        so_path: std::path::PathBuf,
        class_id: [u8; 16],
        name: String,
    },
}

/// The one instrument-picker menu — Bus and Sample track quick-adds up
/// top when `show_bus_and_sample` is true, then every discovered
/// instrument plugin, in *exactly* the same order as the Insts tab's own
/// "Discovered" list (both read `available_plugins` directly rather than
/// keeping separate copies of what's addable, which is what keeps them
/// from drifting apart). Shared, not reimplemented, by both call sites
/// that need it: a track's right-click "Change Instrument" submenu
/// (`show_bus_and_sample: true` — repurposing a track wholesale is a
/// legitimate reason to reach for Bus/Sample from there) and an empty
/// Instrument track's own name button (`false` — an Instrument track
/// stays an Instrument track from that gesture; Bus/Sample tracks are
/// added and removed through other routes, per the add-track slot's own
/// "+ Add" menu below).
fn instrument_picker_ui(
    ui: &mut egui::Ui,
    available_plugins: &[AnyPluginInfo],
    show_bus_and_sample: bool,
    mut on_pick: impl FnMut(PickedInstrument),
) {
    ui.set_min_width(160.0);
    if show_bus_and_sample {
        if ui.button(InstrumentKind::Bus.label()).clicked() {
            on_pick(PickedInstrument::Bus);
            ui.close_menu();
        }
        if ui.button(InstrumentKind::Sample.label()).clicked() {
            on_pick(PickedInstrument::Sample);
            ui.close_menu();
        }
        ui.separator();
    }
    for plugin in available_plugins.iter().filter(|p| p.is_instrument()) {
        match plugin {
            AnyPluginInfo::Clap(info) => {
                if ui.button(&info.name).clicked() {
                    on_pick(PickedInstrument::Clap {
                        path: info.path.clone(),
                        plugin_id: info.plugin_id.clone(),
                        name: info.name.clone(),
                    });
                    ui.close_menu();
                }
            }
            AnyPluginInfo::Vst3(info) => {
                if ui.button(&info.name).clicked() {
                    on_pick(PickedInstrument::Vst3 {
                        so_path: info.so_path.clone(),
                        class_id: info.class_id,
                        name: info.name.clone(),
                    });
                    ui.close_menu();
                }
            }
            AnyPluginInfo::Ladspa(_) => {}
        }
    }
}

/// The neutral, hue-less track color for anything that doesn't hold its
/// own instrument to be colored by — a Bus, Samples, or Automation
/// track (none of which ever have an instrument the way an Instrument
/// track does), and an Instrument track that hasn't had one loaded into
/// it yet. Matches egui's own dark-theme `widgets.inactive.bg_fill`
/// exactly (`Color32::from_gray(60)`), so it reads as "not (yet) a real
/// colored thing" the same way an inactive button already does
/// elsewhere in the app.
const NEUTRAL_TRACK_COLOR: egui::Color32 = egui::Color32::from_gray(60);

/// Whether `track` has its own real, name-derived color (`track_color`)
/// rather than `NEUTRAL_TRACK_COLOR` — only ever true for an Instrument
/// track that actually has an instrument loaded. Per the user's own
/// color-coding spec: a Bus/Samples/Automation track never holds an
/// audio source or instrument of its own, and an empty Instrument slot
/// isn't "the active one" yet either — both read as grey until there's
/// a real instrument backing the color.
fn track_has_own_color(track: &Track) -> bool {
    track.kind == crate::TrackKind::Instrument && !matches!(track.slot, InstrumentSlot::Empty)
}

/// The track's own color — driven by its name (which, for an
/// instrument track, reads as the instrument's name) via the same
/// `color_for_name` hash a MIDI clip's color comes from, *only* once
/// `track_has_own_color` is true; every other track (Bus/Samples/
/// Automation, or an Instrument track still empty) gets
/// `NEUTRAL_TRACK_COLOR` instead. Deliberately independent of what
/// clips happen to be placed on the track: two instrument tracks both
/// named "Vital" (or a track and a clip named alike) converge on the
/// same color, but a track's color no longer drifts based on which
/// clip it happens to play most.
pub(crate) fn track_color(track: &Track) -> egui::Color32 {
    if track_has_own_color(track) {
        name_color::color_for_name(&track.name)
    } else {
        NEUTRAL_TRACK_COLOR
    }
}

/// Whether this kind's row draws a real input-gain knob (an Instrument
/// track's only — a Bus/Sample/Automation track has nothing of its own
/// to trim the input of, see the knob-or-spacer call site's own comment)
/// or just reserves the same width. One of the small, named
/// capability toggles a specific `TrackKind` opts into on top of the
/// shared row primitives below — see `draw_track_name_button`'s own doc
/// comment for the bigger piece of that same idea.
fn track_shows_input_knob(kind: crate::TrackKind) -> bool {
    kind == crate::TrackKind::Instrument
}

/// Whether this kind's row draws real Mute/Solo buttons or just reserves
/// the same width — every kind except Automation, which makes no sound
/// of its own to mute or solo.
fn track_shows_mute_solo(kind: crate::TrackKind) -> bool {
    kind != crate::TrackKind::Automation
}

/// The generic track-row "name" primitive every `TrackKind` renders
/// through, rather than each kind styling its own: a `[NAME_COL_WIDTH,
/// KNOB_SIZE]` button whose text *is* the track's name, filled with
/// `highlight` only while `selected`. Deliberately an
/// `egui::SelectableLabel`, not a plain `egui::Button` — a `Button`
/// always paints its own chrome regardless of selection state, which is
/// exactly what an early Automation-track implementation used on its
/// own and what made it stand out with a permanent grey box while every
/// other kind's name only lit up on selection. What clicking it *does*
/// (open an instrument editor, a connect picker, start a rename, ...)
/// is still each kind's own concern, decided by the caller from the
/// returned `Response` — this function only owns the shared look and
/// the highlight-when-selected behavior itself, same spirit as
/// `draw_lane` owning the shared timeline instead of each kind drawing
/// its own.
fn draw_track_name_button(
    ui: &mut egui::Ui,
    selected: bool,
    highlight: egui::Color32,
    label: &str,
) -> egui::Response {
    ui.scope(|ui| {
        ui.visuals_mut().selection.bg_fill = highlight;
        ui.visuals_mut().selection.stroke.color = theme::palette().clip_text;
        ui.add_sized(
            [NAME_COL_WIDTH, KNOB_SIZE],
            egui::SelectableLabel::new(selected, label),
        )
    })
    .inner
}

/// The generic right-click menu every `TrackKind` gets on its name
/// button — Rename and Remove Track are identical everywhere; a kind
/// with more to offer appends its own items via `extra` (which owns
/// drawing its own leading separator, so a kind with nothing to add —
/// Sample, Automation, today — contributes a plain no-op and the menu
/// ends cleanly after Remove Track, no stray empty separator). Same
/// spirit as `draw_track_name_button`: one shared primitive, instead of
/// each kind wiring its own copy of Rename/Remove.
fn draw_track_context_menu(
    response: &egui::Response,
    on_rename: impl FnOnce(),
    on_remove: impl FnOnce(),
    extra: impl FnOnce(&mut egui::Ui),
) {
    response.context_menu(|ui| {
        if ui.button("Rename").clicked() {
            on_rename();
            ui.close_menu();
        }
        if ui.button("Remove Track").clicked() {
            on_remove();
            ui.close_menu();
        }
        extra(ui);
    });
}

/// A track row's timeline lane: a beat/bar grid with finer snap-grid
/// subdivisions, placed MIDI instances (colored and labeled by their
/// referenced library clip's name), placed sample clips (a Sample track
/// only ever has these, never MIDI instances — see `SampleClipInstance`),
/// and the playhead.
#[allow(clippy::too_many_arguments)]
fn draw_lane(
    painter: &egui::Painter,
    rect: egui::Rect,
    time_sig_num: u32,
    total_bars: u32,
    grid_division: u32,
    view: TimelineView,
    playhead_beats: f32,
    playing: bool,
    midi_instances: &[MidiClipInstance],
    midi_library: &[piano_roll::MidiClip],
    sample_instances: &[SampleClipInstance],
    sample_library: &[SampleLibraryClip],
    automation_instances: &[AutomationClipInstance],
    automation_library: &[automation::AutomationLibraryClip],
    // The track's own hue (`track_color`) — used, dimmed, as a placed
    // sample clip's background instead of the sample-name-based `fill`
    // color a MIDI clip's box uses, so the box's *border* can carry that
    // name color instead (see the sample-instance loop below).
    track_bg_color: egui::Color32,
    // Whether this track currently has its own real color (`track_
    // has_own_color`) — an Instrument track with an instrument loaded.
    // Per the user's own color-coding spec: once that's true, the
    // lane's own background is left fully transparent instead of the
    // usual opaque `extreme_bg_color`, so the row's own background tint
    // (painted behind the whole row when selected — see the `track_
    // color`/`blend_color` call at this function's own call site) shows
    // through the grid instead of being covered by a flat black box.
    // Every other track (Bus/Samples/Automation, or an empty Instrument
    // slot) keeps the solid black background exactly as before.
    lane_background_transparent: bool,
    // `Some(prefix)` — the Instrument track's own name, trimmed to its
    // first two characters — when this lane belongs to an Instrument
    // track (loaded or not; per the user's own spec this is about the
    // *kind*, not whether it's currently loaded). A placed MIDI clip's
    // own fill color is then derived from `prefix` + the clip's own
    // name (via `name_color::color_for_name`) instead of the clip's
    // name alone, so it reads as "this instrument's own take on this
    // melody" rather than carrying an unrelated, clip-only hue. `None`
    // on every other track kind, where a MIDI clip (in practice only
    // ever placed there via drag, not a normal flow) keeps its own
    // plain name-derived color.
    midi_color_prefix: Option<&str>,
    visuals: &egui::Visuals,
) {
    let painter = painter.with_clip_rect(rect);
    let beats_per_bar = time_sig_num.max(1);
    if !lane_background_transparent {
        painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    }
    let total_lines = total_bars * beats_per_bar;

    // Fine snap-grid subdivisions, drawn first (and fainter) so the beat
    // and bar lines drawn on top of them stay the visually dominant ones.
    if grid_division > 1 {
        let sub_color = visuals
            .widgets
            .noninteractive
            .bg_stroke
            .color
            .gamma_multiply(0.5);
        for beat in 0..total_lines {
            for sub in 1..grid_division {
                let beat_frac = beat as f32 + sub as f32 / grid_division as f32;
                let x = view.beat_to_x(rect, beat_frac);
                painter.line_segment(
                    [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                    egui::Stroke::new(0.5_f32, sub_color),
                );
            }
        }
    }

    for beat in 0..=total_lines {
        let x = view.beat_to_x(rect, beat as f32);
        let is_bar = beat % beats_per_bar == 0;
        let (width, color) = if is_bar {
            (1.0_f32, visuals.weak_text_color())
        } else {
            (0.5_f32, visuals.widgets.noninteractive.bg_stroke.color)
        };
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(width, color),
        );
    }

    for inst in midi_instances {
        let x0 = view.beat_to_x(rect, inst.start_beat);
        let x1 = view.beat_to_x(
            rect,
            inst.start_beat + inst.effective_length(midi_library, beats_per_bar as f32),
        );
        if x1 <= rect.left() || x0 >= rect.right() {
            continue;
        }
        let source_clip = midi_library.iter().find(|c| c.id == inst.midi_id);
        let name = source_clip.map(|c| c.name.as_str()).unwrap_or("?");
        let fill = match midi_color_prefix {
            Some(prefix) => name_color::color_for_name(&format!("{prefix}{name}")),
            None => name_color::color_for_name(name),
        };
        let clip_rect = egui::Rect::from_min_max(
            egui::pos2(x0, rect.top() + 2.0),
            egui::pos2(x1, rect.bottom() - 1.0),
        );
        painter.rect_filled(clip_rect, 2.0, fill);
        // A looping clip stretched past one cycle: mark each repeat
        // boundary so it's visually obvious the block is a repeated
        // motif, not one long hand-drawn pattern.
        if let Some(clip) = source_clip {
            if clip.loop_point > 0.0 {
                let mut cycle_beat = inst.start_beat + clip.loop_point;
                while cycle_beat
                    < inst.start_beat + inst.effective_length(midi_library, beats_per_bar as f32)
                {
                    let x = view.beat_to_x(rect, cycle_beat);
                    if x > x0 && x < x1 {
                        painter.line_segment(
                            [
                                egui::pos2(x, clip_rect.top()),
                                egui::pos2(x, clip_rect.bottom()),
                            ],
                            egui::Stroke::new(1.0_f32, theme::palette().loop_point),
                        );
                    }
                    cycle_beat += clip.loop_point;
                }
            }
        }
        // A miniature piano-roll silhouette: every note actually playing
        // in this instance's window (already resolved to absolute song
        // beats, loop-tiling included, by the same `instance_notes` the
        // audio engine itself plays back), pitch mapped to *this clip's
        // own* lowest..highest range rather than the full MIDI range —
        // so the shape reads as "this melody's contour", not a speck near
        // the bottom of a 0..127 scale. Skipped on slivers too thin for
        // it to read as anything but noise.
        if clip_rect.width() > 10.0 {
            let notes = instance_notes(inst, midi_library, beats_per_bar as f32);
            if let (Some(min_note), Some(max_note)) = (
                notes.iter().map(|n| n.note).min(),
                notes.iter().map(|n| n.note).max(),
            ) {
                let note_span = (max_note as i32 - min_note as i32).max(1) as f32;
                let pad = 3.0_f32;
                let top = clip_rect.top() + pad;
                let bottom = clip_rect.bottom() - pad;
                let usable_height = (bottom - top).max(1.0);
                let note_color = egui::Color32::from_white_alpha(190);
                for note in &notes {
                    let nx0 = view.beat_to_x(rect, note.start_beat).max(clip_rect.left());
                    let nx1 = view
                        .beat_to_x(rect, note.start_beat + note.length_beats)
                        .min(clip_rect.right());
                    if nx1 <= clip_rect.left() || nx0 >= clip_rect.right() {
                        continue;
                    }
                    let t = (note.note as i32 - min_note as i32) as f32 / note_span;
                    let y = bottom - t * usable_height;
                    let note_rect = egui::Rect::from_min_max(
                        egui::pos2(nx0, y - 0.8),
                        egui::pos2(nx1.max(nx0 + 1.0), y + 0.8),
                    );
                    painter.rect_filled(note_rect, 0.5, note_color);
                }
            }
        }

        if clip_rect.width() > 24.0 {
            painter.text(
                clip_rect.left_top() + egui::vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                name,
                egui::FontId::proportional(9.0),
                theme::palette().clip_text,
            );
        }
    }

    // Placed sample clips: a transparent, track-hued background (unlike
    // a MIDI clip's opaque box) with the sample-name color moved to the
    // border instead, and that same color, lightened toward white, drawn
    // as the overview waveform on top — see `draw_lane`'s own
    // `track_bg_color` doc comment and `SampleLibraryClip::
    // waveform_peaks`'s.
    for inst in sample_instances {
        let x0 = view.beat_to_x(rect, inst.start_beat);
        let x1 = view.beat_to_x(rect, inst.start_beat + inst.length_beats);
        if x1 <= rect.left() || x0 >= rect.right() {
            continue;
        }
        let lib_clip = sample_library.iter().find(|c| c.id == inst.sample_id);
        let name = lib_clip.map(|c| c.name.as_str()).unwrap_or("?");
        let border = name_color::color_for_name(name);
        let clip_rect = egui::Rect::from_min_max(
            egui::pos2(x0, rect.top() + 2.0),
            egui::pos2(x1, rect.bottom() - 1.0),
        );
        painter.rect_filled(clip_rect, 2.0, track_bg_color.gamma_multiply(0.35));

        // The portion of the sample's own overview waveform this
        // instance's `[trim_start, trim_start + length_beats)` window
        // actually plays — cropped short of `natural_length_beats` if
        // the instance has been stretched past the sample's own content,
        // leaving that stretch visibly bare (just the dimmed background)
        // rather than implying there's real audio there.
        if let Some(lib_clip) = lib_clip {
            let n = lib_clip.waveform_peaks.len();
            if n > 0 && lib_clip.natural_length_beats > 0.0 {
                let content_end_beats = lib_clip
                    .natural_length_beats
                    .min(inst.trim_start + inst.length_beats);
                if content_end_beats > inst.trim_start {
                    // The border's own hue, lightened partway toward
                    // white — reads as "this clip's own color, brightened
                    // to draw on top of it", not a flat, unrelated grey
                    // or (too harsh) plain white.
                    let wave_color = name_color::lighten_toward_white(border, 0.55);
                    let mid_y = clip_rect.center().y;
                    let half_h = (clip_rect.height() * 0.5 - 2.0).max(1.0);
                    let start_idx = ((inst.trim_start / lib_clip.natural_length_beats) * n as f32)
                        .floor()
                        .max(0.0) as usize;
                    let end_idx = ((content_end_beats / lib_clip.natural_length_beats) * n as f32)
                        .ceil()
                        .min(n as f32) as usize;
                    for i in start_idx..end_idx.max(start_idx) {
                        let (lo, hi) = lib_clip.waveform_peaks[i];
                        let peak_beat = (i as f32 / n as f32) * lib_clip.natural_length_beats;
                        let x =
                            view.beat_to_x(rect, inst.start_beat + (peak_beat - inst.trim_start));
                        if x < clip_rect.left() || x > clip_rect.right() {
                            continue;
                        }
                        let y0 = mid_y - hi.clamp(-1.0, 1.0) * half_h;
                        let y1 = (mid_y - lo.clamp(-1.0, 1.0) * half_h).max(y0 + 0.5);
                        painter.line_segment(
                            [egui::pos2(x, y0), egui::pos2(x, y1)],
                            egui::Stroke::new(1.0_f32, wave_color),
                        );
                    }
                }
            }
        }

        painter.rect_stroke(clip_rect, 2.0, egui::Stroke::new(1.5_f32, border));
        if clip_rect.width() > 24.0 {
            painter.text(
                clip_rect.left_top() + egui::vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                name,
                egui::FontId::proportional(9.0),
                theme::palette().clip_text,
            );
        }
    }

    // Placed automation clips: same opaque, name-colored box a MIDI
    // instance uses (an automation clip is a named library item too, not
    // track-hued content the way a sample clip is), with a small
    // mini-preview of its own curve drawn on top instead of a piano-roll
    // silhouette or waveform.
    for inst in automation_instances {
        let Some(clip) = automation_library.iter().find(|c| c.id == inst.clip_id) else {
            continue;
        };
        let x0 = view.beat_to_x(rect, inst.start_beat);
        let x1 = view.beat_to_x(rect, inst.start_beat + clip.length_beats);
        if x1 <= rect.left() || x0 >= rect.right() {
            continue;
        }
        let fill = name_color::color_for_name(&clip.name);
        let clip_rect = egui::Rect::from_min_max(
            egui::pos2(x0, rect.top() + 2.0),
            egui::pos2(x1, rect.bottom() - 1.0),
        );
        painter.rect_filled(clip_rect, 2.0, fill);
        if clip_rect.width() > 6.0 {
            const PREVIEW_SAMPLES: usize = 16;
            let preview_pts: Vec<egui::Pos2> = (0..=PREVIEW_SAMPLES)
                .map(|i| {
                    let frac = i as f32 / PREVIEW_SAMPLES as f32;
                    let t = frac * clip.length_beats;
                    let v = automation::evaluate_curve(&clip.points, t).unwrap_or(0.0);
                    let x = clip_rect.left() + frac * clip_rect.width();
                    let y = clip_rect.bottom()
                        - 2.0
                        - (v / 100.0).clamp(0.0, 1.0) * (clip_rect.height() - 4.0).max(1.0);
                    egui::pos2(x, y)
                })
                .collect();
            painter.add(egui::Shape::line(
                preview_pts,
                egui::Stroke::new(1.0_f32, egui::Color32::WHITE),
            ));
        }
        if clip_rect.width() > 24.0 {
            painter.text(
                clip_rect.left_top() + egui::vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                &clip.name,
                egui::FontId::proportional(9.0),
                theme::palette().clip_text,
            );
        }
    }

    draw_playhead(&painter, rect, playhead_beats, view, playing);
}

impl SlimphonyApp {
    /// For every MIDI clip currently open in its own piano-roll window,
    /// works out which *other* clips play in parallel with it — per the
    /// user's own rule: find this clip's first instance scanning tracks
    /// top to bottom, find every other clip's first instance the same
    /// way, and keep the ones whose time window actually overlaps this
    /// clip's — and how far in time those other clips' notes need to
    /// shift to land in this clip's own local-beat coordinates. See
    /// `piano_roll::GhostClip`.
    fn compute_ghost_clips(&self) -> std::collections::HashMap<u64, Vec<piano_roll::GhostClip>> {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let mut result = std::collections::HashMap::new();
        for clip in &self.midi_library {
            if !clip.show_piano_roll {
                continue;
            }
            let Some(our) = first_instance_of(&self.tracks, clip.id) else {
                continue;
            };
            let our_anchor = our.start_beat - our.trim_start;
            let our_window = (
                our.start_beat,
                our.start_beat + our.effective_length(&self.midi_library, beats_per_bar),
            );

            let mut ghosts = Vec::new();
            for other in &self.midi_library {
                if other.id == clip.id {
                    continue;
                }
                let Some(other_inst) = first_instance_of(&self.tracks, other.id) else {
                    continue;
                };
                let other_window = (
                    other_inst.start_beat,
                    other_inst.start_beat
                        + other_inst.effective_length(&self.midi_library, beats_per_bar),
                );
                let overlaps = other_window.0 < our_window.1 && our_window.0 < other_window.1;
                if !overlaps {
                    continue;
                }
                let other_anchor = other_inst.start_beat - other_inst.trim_start;
                ghosts.push(piano_roll::GhostClip {
                    notes: other.notes.clone(),
                    transpose_beats: other_anchor - our_anchor,
                });
            }
            if !ghosts.is_empty() {
                result.insert(clip.id, ghosts);
            }
        }
        result
    }

    /// Same pattern as `draw_instrument_windows`: every track with
    /// `show_piano_roll` set gets its own OS window this frame. A clip
    /// isn't bound to any one track any more, so its "active note"
    /// highlighting lights up a note if *any* track currently placing
    /// an instance of this clip has that note sounding.
    pub(crate) fn draw_piano_roll_windows(&mut self, ctx: &egui::Context) {
        let time_sig_num = self.time_sig_num;
        let tracks = &self.tracks;
        let automation_library = &self.automation_library;
        let ghost_map = self.compute_ghost_clips();
        // Precomputed per open clip (can't call `self.resolved_preview_
        // track_id`/borrow `self.tracks` from inside the loop below,
        // once it's holding `self.midi_library.iter_mut()`) — which
        // track's instrument its note-entry "ring" and Space/Ctrl+Space
        // preview resolve to, and every track that places it at all
        // (for the dropdown).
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
            .collect();

        // Which clip (if any) the standalone Space-preview is currently
        // playing, and where — drives the moving playhead line below, the
        // same visual as the track lanes' own (`draw_playhead`).
        let preview_beat_for = self
            .clip_preview
            .as_ref()
            .map(|p| (p.clip_id, p.cursor_beat));

        let now = ctx.input(|i| i.time);
        let mut closed_ids: Vec<u64> = Vec::new();
        let mut space_pressed_for: Option<u64> = None;
        let mut ctrl_space_pressed_for: Option<u64> = None;
        let mut renames: Vec<(u64, String)> = Vec::new();
        // Clip-bound automation's own deferred actions (plans/
        // D.Automation.md section 4.2) — `piano_roll::draw_panel` only
        // ever borrows one `MidiClip`, never `self` as a whole, so
        // anything needing id counters or another field entirely (a
        // fresh library clip, opening/removing a placed instance) is
        // collected here and applied once this loop's `self.midi_
        // library.iter_mut()` borrow ends, same reasoning as `renames`.
        let mut place_new_midi_clip_automation: Vec<(u64, piano_roll::MidiAutomationTarget, f32)> =
            Vec::new();
        let mut open_midi_automation_editor_for: Vec<u64> = Vec::new();
        let mut remove_midi_automation_instance: Vec<(u64, u64)> = Vec::new();
        let mut ensure_default_midi_clip_automation: Vec<(u64, piano_roll::MidiAutomationTarget)> =
            Vec::new();
        // Every clip whose piano roll (re)opened recently enough to still
        // be in its focus-retry window — sent *after* the loop below, so
        // each one's own `show_viewport_immediate` call has already run
        // this frame (a `Focus` command sent before the viewport exists
        // this frame is exactly the kind of race `focus_until` exists to
        // route around). See `MidiClip::focus_until`'s own doc comment.
        let mut focus_retries: Vec<egui::ViewportId> = Vec::new();
        let snap_enabled = &mut self.snap_enabled;
        for clip in self.midi_library.iter_mut() {
            if !clip.show_piano_roll {
                continue;
            }
            let midi_id = clip.id;
            let viewport_id = piano_roll_viewport_id(clip.id);
            if let Some(deadline) = clip.focus_until {
                if now < deadline {
                    focus_retries.push(viewport_id);
                } else {
                    clip.focus_until = None;
                }
            }
            // `with_active(true)`: without it, a freshly opened piano
            // roll window doesn't reliably start with real OS-level
            // keyboard focus on Linux (mouse-wheel events reach it as
            // soon as it's under the pointer regardless, but the Ctrl
            // *key* state doesn't, since that's keyboard input) — so a
            // Ctrl+scroll right after opening was silently landing
            // without the Ctrl modifier attached, reading as a plain
            // scroll (panning the view) instead of a zoom, until some
            // other action (like placing a note, an ordinary click)
            // happened to grant the window focus.
            let builder = egui::ViewportBuilder::default()
                .with_title(format!("MIDI — {}", clip.name))
                .with_inner_size([700.0, 560.0])
                .with_active(true);

            let mut close_requested = false;
            let ghosts = ghost_map.get(&midi_id).cloned().unwrap_or_default();
            let placements = placements_map.get(&midi_id).cloned().unwrap_or_default();
            let resolved_id = resolved_map.get(&midi_id).copied().flatten();
            let preview_track = resolved_id
                .and_then(|id| tracks.iter().find(|c| c.id == id))
                .map(|c| c.track.clone());
            let playhead_beat = preview_beat_for
                .filter(|(id, _)| *id == midi_id)
                .map(|(_, beat)| beat);

            ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
                // Keep redrawing while open so notes lighting up from
                // live playback/MIDI input show up promptly.
                ctx.request_repaint();
                egui::CentralPanel::default().show(ctx, |ui| {
                    // Which track's instrument this clip's editor plays
                    // through — see `resolved_preview_track_id`. Only
                    // shown once the clip is actually placed somewhere;
                    // an unplaced, just-created clip has nothing to pick
                    // from yet.
                    if !placements.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label("Instrument:");
                            let current_label = resolved_id
                                .and_then(|id| placements.iter().find(|(pid, _)| *pid == id))
                                .map(|(_, name)| name.clone())
                                .unwrap_or_else(|| "—".to_string());
                            egui::ComboBox::from_id_salt(("piano_roll_instrument_picker", midi_id))
                                .selected_text(current_label)
                                .show_ui(ui, |ui| {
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
                                });
                        });
                        ui.separator();
                    }
                    let preview_track_on = preview_track.clone();
                    let preview_track_off = preview_track.clone();
                    // `clap.note-name` (a drum kit labeling its own keys,
                    // e.g. "Kick"/"Snare") — resolved fresh every frame
                    // from whichever track's instrument this clip
                    // previews through, same "cheap enough to just re-
                    // ask" reasoning `ClapInstrument::note_names` itself
                    // documents. Empty (the common case: no CLAP
                    // instrument here, or one with no note names) just
                    // means the piano roll's own default pitch labels
                    // (C4, D#3, ...) show unchanged.
                    let note_name_overrides = preview_track
                        .as_ref()
                        .map(|t| t.note_names_cached())
                        .unwrap_or_default();
                    let panel_result = piano_roll::draw_panel(
                        ui,
                        clip,
                        time_sig_num,
                        &ghosts,
                        playhead_beat,
                        automation_library,
                        &note_name_overrides,
                        snap_enabled,
                        |note| {
                            tracks.iter().any(|c| {
                                c.midi_instances.iter().any(|inst| inst.midi_id == midi_id)
                                    && c.track.is_note_active(note)
                            })
                        },
                        move |pitch, vel| {
                            if let Some(t) = &preview_track_on {
                                t.note_on(pitch, vel);
                            }
                        },
                        move |pitch| {
                            if let Some(t) = &preview_track_off {
                                t.note_off(pitch);
                            }
                        },
                    );
                    if let Some(name) = panel_result.name_committed {
                        renames.push((midi_id, name));
                    }
                    if let Some(beat) = panel_result.place_new_automation_at {
                        if let Some(target) = clip.active_automation_target {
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
                // Its own OS window — the main window's own Space-bar
                // check never sees a key press that landed here. Plain
                // Space previews just this clip alone (see
                // `SlimphonyApp::toggle_clip_preview`); Ctrl+Space seeks
                // the real song transport to this clip's own placement
                // instead (`ctrl_space_seek_to_clip`) — neither one is
                // the main transport's own Play/Stop toggle anymore, so a
                // piano roll's Space bar no longer starts/stops the whole
                // song.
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
            });

            if close_requested {
                closed_ids.push(midi_id);
            }
        }
        // Applied after the loop (can't borrow `self.midi_library` mutably
        // from inside the closure above, which already holds an iterator
        // over it) — one entry per frame a name field actually changed,
        // via the no-undo-entry path (see `live_rename_midi_clip`).
        for (id, name) in renames {
            self.live_rename_midi_clip(id, &name);
        }
        for (midi_id, target, beat) in place_new_midi_clip_automation {
            self.add_midi_clip_automation_at(
                midi_id,
                target,
                beat,
                self.time_sig_num.max(1) as f32,
            );
        }
        for (midi_id, target) in ensure_default_midi_clip_automation {
            self.ensure_default_midi_clip_automation(midi_id, target);
        }
        for id in open_midi_automation_editor_for {
            self.hide_all_instrument_editors();
            if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == id) {
                clip.show_editor = true;
            }
        }
        for (midi_id, instance_id) in remove_midi_automation_instance {
            self.remove_midi_clip_automation_instance(midi_id, instance_id);
        }
        for id in closed_ids {
            self.close_piano_roll(id);
        }
        if let Some(id) = ctrl_space_pressed_for {
            self.ctrl_space_seek_to_clip(id);
        } else if let Some(id) = space_pressed_for {
            self.toggle_clip_preview(id);
        }
        for id in focus_retries {
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        }
    }

    /// The central panel: the track list. Returns the instrument
    /// viewport (if any) that should be focused this frame — the caller
    /// sends that focus command after giving the window a chance to
    /// exist this frame (see `update`). A newly (re)opened piano roll
    /// window's own focus is handled separately and more robustly, via
    /// `MidiClip::focus_until` and `draw_piano_roll_windows`'s own
    /// multi-frame retry — see that field's doc comment for why.
    pub(crate) fn draw_central_panel(&mut self, ctx: &egui::Context) -> Option<egui::ViewportId> {
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
        let mut focus_viewport: Option<egui::ViewportId> = None;

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(4.0);
            ui.strong("Tracks");
            ui.separator();

            // Alt disables grid snapping for the duration of a move/resize
            // drag — read fresh every frame (not just once at drag-start)
            // so pressing/releasing Alt mid-drag toggles snapping live, per
            // the user's own spec. Deliberately *not* attempting to also
            // suppress the Linux window manager's own Alt+LMB-drag-the-
            // window gesture (GNOME/Mutter's `mouse-button-modifier`
            // setting, default `<Alt>`): that grab happens at the X server/
            // compositor level, before a normal client app's event loop
            // ever sees the click, so there's no supported, portable way
            // for this app to conditionally suppress it per-click. If it
            // conflicts in practice, the standard fix is changing that
            // desktop setting (e.g. `gsettings set
            // org.gnome.desktop.wm.preferences mouse-button-modifier
            // '<Super>'`), not something this app can do from userspace.
            let alt_held = ui.input(|inp| inp.modifiers.alt);
            let effective_snap = self.snap_enabled && !alt_held;

            // Ctrl+scroll zooms the timeline (in/out around the beat under
            // the cursor), middle-drag pans it — both scoped to hovering
            // this panel so they don't fire while the mouse is elsewhere.
            let timeline_area = ui.available_rect_before_wrap();
            let beats_per_bar = self.time_sig_num as f32;
            // No longer a fixed span: the song's own real content
            // (`song_length_bars`) plus a bit of overscroll room to
            // place something past its current end — see
            // `OVERSCROLL_BARS`'s own doc comment.
            let total_bars = self.song_length_bars() + OVERSCROLL_BARS;
            apply_timeline_zoom(
                ctx,
                timeline_area,
                total_bars,
                beats_per_bar,
                0.5,
                &mut self.tracks_visible_bars,
                &mut self.tracks_scroll_beats,
            );
            apply_timeline_pan(ctx, timeline_area, total_bars, beats_per_bar, self.tracks_visible_bars, &mut self.tracks_scroll_beats);
            let total_beats_val = total_bars * beats_per_bar;
            let visible_beats_val = self.tracks_visible_bars * beats_per_bar;
            self.tracks_scroll_beats = self.tracks_scroll_beats.clamp(0.0, (total_beats_val - visible_beats_val).max(0.0));
            let view = TimelineView::new(self.tracks_visible_bars, self.tracks_scroll_beats, beats_per_bar);

            let mut seek_to = None;
            let mut drop_target: Option<(usize, egui::Rect)> = None;
            let mut new_track_slot: Option<PickedInstrument> = None;
            let mut drop_on_add_slot = false;
            let mut open_and_focus: Option<usize> = None;
            let mut select_track_idx: Option<usize> = None;
            let mut open_piano_roll_for: Option<u64> = None;
            let mut place_new_midi_at: Option<(usize, f32)> = None;
            // A single click landed on *empty* lane space while a clip
            // was "loaded into the cursor" (`self.loaded_clip`) — stamp
            // another instance of it down here instead of either the old
            // create-a-brand-new-blank-clip fallback (MIDI) or a no-op
            // (Sample). `(track_idx, beat, library id)`; deferred like
            // `place_new_midi_at` since actually placing one needs
            // `&mut self` as a whole. Loaded-clip-aware, unlike the
            // Instance-hit branches right above these two: reading
            // `self.loaded_clip` itself is fine live in the loop (a
            // direct field read of a `Copy` value, not a method call),
            // only the eventual `create_midi_instance`/`create_sample_
            // instance` call has to wait.
            let mut place_loaded_midi_at: Option<(usize, f32, u64)> = None;
            let mut place_loaded_sample_at: Option<(usize, f32, u64)> = None;
            let mut place_loaded_automation_at: Option<(usize, f32, u64)> = None;
            let mut place_new_automation_at: Option<(usize, f32)> = None;
            let mut remove_midi_instance: Option<(usize, u64)> = None;
            let mut remove_sample_instance: Option<(usize, u64)> = None;
            let mut remove_automation_instance: Option<(usize, u64)> = None;
            let mut open_automation_editor_for: Option<u64> = None;
            // A placed sample clip was clicked (not shift-clicked — that's
            // `start_rename_clip` — and not a resize-edge drag): open that
            // track's Sampler editor with this specific clip's sample
            // forced current — see `SlimphonyApp::set_sample_editor_
            // target`. `(track_idx, sample_id)`.
            let mut open_sampler_for: Option<(usize, u64)> = None;
            // Shift-click a placed clip instance (MIDI or sample): start
            // renaming its *library* entry, same gesture as shift-
            // clicking a track's own name — see `SlimphonyApp::
            // renaming_clip`. `(ClipRef, current name)` so the rename
            // buffer can be seeded without a second lookup after the
            // loop, once `self.midi_library`/`self.sample_library`
            // aren't borrowed alongside `self.tracks` any more.
            let mut start_rename_clip: Option<(ClipRef, String)> = None;
            // Ctrl+drag off an instance's body: a duplicate is created
            // (right where the original sits) and *that* copy is what
            // actually gets dragged — the id is predicted here (a plain
            // read of `self.next_midi_instance_id`, disjoint from the
            // `self.tracks` borrow the row loop is already holding) so
            // `self.dragging` can reference it starting this same frame;
            // the instance itself is only actually inserted afterward,
            // once the loop's `&mut Track` borrows are done with.
            let mut duplicate_to_create: Option<(usize, u64, MidiClipInstance)> = None;
            let mut duplicate_sample_to_create: Option<(usize, u64, SampleClipInstance)> = None;
            let mut duplicate_automation_to_create: Option<(usize, u64, AutomationClipInstance)> = None;
            let mut change_instrument_action: Option<(usize, PickedInstrument)> = None;
            let mut remove_track_idx: Option<usize> = None;
            // A track rename was just committed (Enter) — deferred like
            // `remove_track_idx`: giving it a real, collision-free name
            // needs `self.unique_name_excluding` (`&self` as a whole),
            // which isn't available while this loop already holds a
            // `&mut Track` borrow of the very row being renamed.
            let mut rename_commit: Option<(usize, String)> = None;
            // A Bus's own "Clear incoming connections" context-menu item
            // — deferred like `remove_track_idx`, since it needs to walk
            // and mutate every *other* track's `route_targets` while
            // this loop already holds a `&mut Track` borrow of just the
            // one row.
            let mut clear_incoming_connections_for: Option<u64> = None;
            let mut reorder_target: Option<(usize, usize)> = None;
            // Set inside the row loop (which already holds a mutable
            // borrow of `self.tracks` via `iter_mut()`) and applied
            // after it closes, same reason `reorder_target` itself is
            // deferred — `push_app_undo` needs `&mut self` as a whole,
            // which isn't available while that borrow is live.
            let mut push_undo_for_reorder = false;
            // Same deferred-until-after-the-loop reason as `push_undo_
            // for_reorder` above: a Solo toggle changes *other* tracks'
            // `daw_muted` too (`SlimphonyApp::recompute_daw_mutes`),
            // which needs `&mut self` as a whole while this loop still
            // holds a `&mut Track` borrow of just the one row.
            let mut solo_toggled = false;
            let beats_per_bar_val = self.time_sig_num.max(1) as f32;

            // The dragged instance's (or library clip's, if fresh from the
            // MIDI tab) own length, looked up once before the per-row loop
            // below (which mutably borrows `self.tracks`) — needed so
            // every row can draw an accurate landing-position preview, not
            // just a generic highlight, while dragging.
            let dragging_clip_len: Option<f32> = match &self.dragging {
                Some(DragPayload::MidiInstance { source_track_idx, instance_id, .. }) => self
                    .tracks
                    .get(*source_track_idx)
                    .and_then(|c| c.midi_instances.iter().find(|inst| inst.id == *instance_id))
                    .map(|inst| inst.effective_length(&self.midi_library, beats_per_bar_val)),
                Some(DragPayload::MidiFromLibrary(midi_id)) => self.midi_library.iter().find(|c| c.id == *midi_id).map(|c| c.length_beats(beats_per_bar_val)),
                Some(DragPayload::SampleInstance { source_track_idx, instance_id, .. }) => {
                    self.tracks.get(*source_track_idx).and_then(|c| c.sample_instances.iter().find(|inst| inst.id == *instance_id)).map(|inst| inst.length_beats)
                }
                Some(DragPayload::AutomationInstance { source_track_idx, instance_id, .. }) => self
                    .tracks
                    .get(*source_track_idx)
                    .and_then(|c| c.automation_instances.iter().find(|inst| inst.id == *instance_id))
                    .and_then(|inst| self.automation_library.iter().find(|c| c.id == inst.clip_id))
                    .map(|c| c.length_beats),
                Some(DragPayload::AutomationFromLibrary(clip_id)) => self.automation_library.iter().find(|c| c.id == *clip_id).map(|c| c.length_beats),
                _ => None,
            };
            // How far into the instance it was originally grabbed, so the
            // landing preview below can keep that same point under the
            // cursor — zero for a fresh library clip, which has no
            // "inside" to have grabbed yet.
            let dragging_grab_offset_beats: f32 = match &self.dragging {
                Some(DragPayload::MidiInstance { grab_offset_beats, .. }) => *grab_offset_beats,
                Some(DragPayload::SampleInstance { grab_offset_beats, .. }) => *grab_offset_beats,
                Some(DragPayload::AutomationInstance { grab_offset_beats, .. }) => *grab_offset_beats,
                _ => 0.0,
            };
            // Every automatable parameter currently offered by an
            // automation track's own "connect" picker — built-in Volume/
            // Pan plus every hosted plugin's own parameters, instrument
            // and effect-chain alike — computed once here (needs
            // `&self.tracks`, which can't be borrowed once the per-row
            // loop below takes `self.tracks.iter_mut()`) and referenced
            // from inside it; a `Parameter`'s own accessor is independent
            // of `self.tracks`'s lifetime once built, so this is safe to
            // keep around past that point. `master_effects` is `None`
            // only if the audio engine itself never came up (see `list_
            // parameters`'s own doc comment) — Master's own effect
            // params just don't show up in that degraded case, same as
            // every other Master-dependent picker/panel in this app.
            let automation_target_params: Vec<parameters::Parameter> =
                parameters::list_parameters(&self.tracks, self.audio.as_ref().map(|a| a.master_effects.as_ref()));

            // A visible, draggable indicator of where the current view
            // sits within the song's own full length — before this,
            // horizontal scrolling here was entirely gesture-driven
            // (Ctrl+scroll to zoom, middle-drag to pan) with no visual
            // trace of scroll position or range at all. Reserved as its
            // own bottom panel *before* the track list's own scroll
            // area below, rather than being placed right after it —
            // placed after, it only ever sat immediately below the
            // last track row (shrinking to whatever the list's own
            // content height was), not at the pane's actual floor the
            // way the user wanted; reserving it first pins it there
            // and the scroll area then lays out into whatever's left.
            const TRACKS_SCROLLBAR_HEIGHT: f32 = 10.0;
            const TRACKS_SCROLLBAR_PADDING: f32 = 3.0;
            egui::TopBottomPanel::bottom("tracks_scrollbar_panel")
                .exact_height(TRACKS_SCROLLBAR_HEIGHT + TRACKS_SCROLLBAR_PADDING * 2.0)
                .frame(egui::Frame::none())
                .show_separator_line(false)
                .show_inside(ui, |ui| {
                    // A filled, bordered footer strip (not just bare
                    // space) so the scrollbar reads as its own fixed
                    // sub-pane that the track list scrolls up
                    // underneath, rather than looking like it's just
                    // another loose row.
                    let footer_rect = ui.max_rect();
                    ui.painter().rect_filled(footer_rect, 0.0, ui.visuals().faint_bg_color);
                    ui.painter().hline(footer_rect.x_range(), footer_rect.top(), egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()));
                    ui.add_space(TRACKS_SCROLLBAR_PADDING);
                    row_frame(ui, TRACKS_SCROLLBAR_HEIGHT, |ui| {
                        row_prefix_spacer(ui, TRACKS_SCROLLBAR_HEIGHT);
                        let (scrollbar_rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), TRACKS_SCROLLBAR_HEIGHT), egui::Sense::hover());
                        draw_horizontal_scrollbar(ui, scrollbar_rect, total_bars, beats_per_bar, self.tracks_visible_bars, &mut self.tracks_scroll_beats);
                    });
                });

            let scroll_output = egui::ScrollArea::vertical()
                .id_salt("tracks_scroll")
                .show(ui, |ui| {
                    let visuals = ui.visuals().clone();
                    // Explicit, tight, and identical to the Mixer's own
                    // — see `ROW_GAP`'s own doc comment.
                    ui.spacing_mut().item_spacing.y = ROW_GAP;

                    // Ruler: reserves the same knob/name/mute width as the
                    // rows below so its timeline starts at the same x.
                    row_frame(ui, RULER_HEIGHT, |ui| {
                        row_prefix_spacer(ui, RULER_HEIGHT);
                        let (ruler_rect, _) =
                            ui.allocate_exact_size(egui::vec2(ui.available_width(), RULER_HEIGHT), egui::Sense::hover());
                        seek_to = draw_ruler(ui, ruler_rect, self.time_sig_num, total_bars.ceil() as u32, view, self.playhead_beats, self.playing, &visuals);
                    });

                    let selected = self.selected_track;
                    for (i, track) in self.tracks.iter_mut().enumerate() {
                        // Captured from inside the closure below (either
                        // branch) so the whole-row drop check after it
                        // closes can tell the lane apart from the
                        // knob/name/mute prefix without redoing the
                        // layout math.
                        let mut lane_rect_for_row: Option<egui::Rect> = None;
                        // The same full-row rect that gets a faded wash of
                        // the track's own highlight color once selected
                        // (below) is *always* a click target for selecting
                        // it — registered before the row's real content, so
                        // knobs/name/mute/lane (drawn after, inside the
                        // closure below) still win hit-testing at their own
                        // more specific position; this only ever catches
                        // whatever's left over, e.g. the gaps between them,
                        // so it no longer matters if a click lands just
                        // outside the name button specifically.
                        let bg_rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), ROW_HEIGHT));
                        let bg_response = ui.interact(bg_rect, ui.id().with(("track_row_bg", i)), egui::Sense::click());
                        if bg_response.clicked() {
                            select_track_idx = Some(i);
                        }
                        if selected == Some(i) {
                            let tint = track_color(track);
                            let blended = blend_color(ui.visuals().panel_fill, tint, 0.15);
                            ui.painter().rect_filled(bg_rect, 0.0, blended);
                        }
                        let row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                            let (handle_rect, handle_response) =
                                ui.allocate_exact_size(egui::vec2(REORDER_HANDLE_WIDTH, KNOB_SIZE), egui::Sense::click_and_drag());
                            if handle_response.hovered() || handle_response.dragged() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                            }
                            ui.painter().text(
                                handle_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "☰",
                                egui::FontId::proportional(12.0),
                                ui.visuals().weak_text_color(),
                            );
                            if handle_response.drag_started() {
                                // Applied after the row loop closes (see
                                // `push_undo_for_reorder`) — the drag
                                // moves tracks live as rows are
                                // crossed, but the whole gesture should
                                // still undo as a single step back to
                                // wherever it started, so the snapshot
                                // has to be taken once, up front.
                                push_undo_for_reorder = true;
                                self.dragging = Some(DragPayload::TrackReorder { from_idx: i });
                            }
                            if handle_response.clicked() {
                                select_track_idx = Some(i);
                            }

                            if track_shows_input_knob(track.kind) {
                                let knob_response =
                                    knob_ui(ui, egui::Id::new(("track_vol", i)), &mut track.input_volume, 0.0, crate::VOLUME_MAX, KnobSize::L, crate::DEFAULT_VOLUME, crate::ui::HOST_PERCENT_FORMAT);
                                if knob_response.clicked() {
                                    select_track_idx = Some(i);
                                }
                            } else {
                                // Neither a Bus nor a Sample track has an
                                // instrument to trim the input of (a
                                // Sample track just plays its placed
                                // clips at their own recorded level), and
                                // an Automation track has no audio input
                                // at all — reserve the same width so the
                                // name/mute/lane columns still line up
                                // with every other row, but there's no
                                // knob to draw or interact with here.
                                let (_, resp) = ui.allocate_exact_size(egui::vec2(KNOB_SIZE, KNOB_SIZE), egui::Sense::click());
                                if resp.clicked() {
                                    select_track_idx = Some(i);
                                }
                            }

                            if self.renaming_track == Some(i) {
                                // `add_sized` alone only centers the
                                // TextEdit's own *box* within the name
                                // column — the text inside a TextEdit is
                                // still left/top-aligned by default (it
                                // has to justify to fill for cursor
                                // placement/selection to make sense), so
                                // without these the name visibly jumps
                                // from centered (`SelectableLabel`/
                                // `Label` below) to top-left the moment a
                                // rename starts.
                                let response = ui.add_sized(
                                    [NAME_COL_WIDTH, KNOB_SIZE],
                                    egui::TextEdit::singleline(&mut self.rename_buffer).horizontal_align(egui::Align::Center).vertical_align(egui::Align::Center),
                                );
                                if self.rename_needs_focus {
                                    response.request_focus();
                                    self.rename_needs_focus = false;
                                }
                                let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                                let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
                                if response.lost_focus() && enter {
                                    let candidate = self.rename_buffer.trim().to_string();
                                    if is_valid_track_name(&candidate) {
                                        rename_commit = Some((i, candidate));
                                    }
                                    self.renaming_track = None;
                                } else if escape || (response.lost_focus() && !enter) {
                                    self.renaming_track = None;
                                }
                            } else if track.kind == crate::TrackKind::Automation {
                                // An Automation track has no instrument
                                // name button at all — its own name *is*
                                // the button, drawn through the same
                                // generic `draw_track_name_button`
                                // primitive every other kind uses (see
                                // that function's own doc comment for why
                                // it's a `SelectableLabel`, not a plain
                                // `Button` — a `Button` always paints its
                                // own chrome, which is what used to leave
                                // this row's name in a permanent grey box
                                // whether it was selected or not, unlike
                                // every other kind). Clicking it opens the
                                // "connect" picker directly — no separate
                                // icon for now.
                                let target_label = match track.automation_target.and_then(|id| automation_target_params.iter().find(|p| p.id == id)) {
                                    Some(p) => p.display_name.clone(),
                                    None if track.automation_target.is_some() => "(missing)".to_string(),
                                    None => "Not connected".to_string(),
                                };
                                let popup_id = egui::Id::new(("automation_connect_popup", track.id));
                                let highlight = track_color(track);
                                let name_response = draw_track_name_button(ui, selected == Some(i), highlight, &truncate_label(&track.name, NAME_MAX_CHARS));
                                if name_response.clicked() {
                                    ui.memory_mut(|m| m.toggle_popup(popup_id));
                                    select_track_idx = Some(i);
                                }
                                egui::popup::popup_below_widget(ui, popup_id, &name_response, egui::popup::PopupCloseBehavior::CloseOnClick, |ui| {
                                    ui.set_min_width(180.0);
                                    ui.weak(&target_label);
                                    ui.separator();
                                    // Bounded, not `ui.button` per param
                                    // laid out straight into the popup —
                                    // once a hosted plugin's own dozens
                                    // of parameters are offered here too
                                    // (not just Volume/Pan, now that
                                    // `list_parameters` lists every
                                    // effect-chain/instrument control),
                                    // an unbounded popup on a heavily-
                                    // loaded track could otherwise run
                                    // off the bottom of the screen.
                                    egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                                        for param in &automation_target_params {
                                            if ui.button(format!("{} ({})", param.display_name, param.format.display(param.get()))).clicked() {
                                                track.automation_target = Some(param.id);
                                            }
                                        }
                                    });
                                    if track.automation_target.is_some() {
                                        ui.separator();
                                        if ui.button("Disconnect").clicked() {
                                            track.automation_target = None;
                                        }
                                    }
                                });
                                draw_track_context_menu(
                                    &name_response,
                                    || {
                                        self.renaming_track = Some(i);
                                        self.rename_buffer = track.name.clone();
                                        self.rename_needs_focus = true;
                                    },
                                    || remove_track_idx = Some(i),
                                    // No extra options for Automation yet.
                                    |_ui| {},
                                );
                                name_response.on_hover_text(format!("Connected to: {target_label}"));
                            } else {
                                // Instrument, Bus, and Sample all draw
                                // their name through the same generic
                                // `draw_track_name_button` primitive
                                // Automation uses above — only an
                                // Instrument track's highlight color ever
                                // falls back to neutral grey (an empty
                                // slot has no instrument yet to be "the
                                // active one lit up in its own color");
                                // Bus and Sample always get their real
                                // per-name hue, same as a loaded
                                // Instrument track, once selected.
                                let highlight = track_color(track);
                                let name_response = draw_track_name_button(ui, selected == Some(i), highlight, &truncate_label(&track.name, NAME_MAX_CHARS));
                                // An Instrument track with nothing loaded
                                // yet has no editor to open and nothing
                                // to rename meaningfully — its name
                                // button's whole job is picking a plugin,
                                // via the same popup pattern a combo box
                                // uses (`egui::popup::popup_below_widget`,
                                // opened/closed with `Memory::toggle_
                                // popup`/`open_popup`).
                                let is_empty_instrument = track.kind == crate::TrackKind::Instrument && matches!(track.slot, InstrumentSlot::Empty);
                                let instrument_popup_id = egui::Id::new(("pick_instrument_popup", track.id));
                                let shift_clicked = name_response.clicked() && ui.input(|inp| inp.modifiers.shift);
                                if shift_clicked {
                                    self.renaming_track = Some(i);
                                    self.rename_buffer = track.name.clone();
                                    self.rename_needs_focus = true;
                                    select_track_idx = Some(i);
                                } else if is_empty_instrument {
                                    if name_response.clicked() || name_response.double_clicked() {
                                        select_track_idx = Some(i);
                                        ui.memory_mut(|m| m.open_popup(instrument_popup_id));
                                    }
                                } else if track.kind != crate::TrackKind::Instrument {
                                    // Bus and Sample both draw through
                                    // this same generic name-button path,
                                    // but neither has a user-facing
                                    // instrument editor to open: a Bus
                                    // never has anything loaded, and a
                                    // Sample track's own Sampler is pure
                                    // internal plumbing that plays back
                                    // whatever sample clips get placed on
                                    // it (see `add_track`'s own Sample
                                    // branch) — not something the user
                                    // ever "loaded" and should be able to
                                    // pop open from here. Click (single or
                                    // double) just selects.
                                    if name_response.clicked() || name_response.double_clicked() {
                                        select_track_idx = Some(i);
                                    }
                                } else if name_response.double_clicked() {
                                    // Double-click is the shortcut to
                                    // activate-and-open regardless of
                                    // current selection.
                                    select_track_idx = Some(i);
                                    open_and_focus = Some(i);
                                } else if name_response.clicked() {
                                    // A single click only opens the
                                    // instrument editor when this track
                                    // is already the active (bright-color)
                                    // one; otherwise it just activates it,
                                    // matching every other click-to-select
                                    // path in the row.
                                    if selected == Some(i) {
                                        open_and_focus = Some(i);
                                    } else {
                                        select_track_idx = Some(i);
                                    }
                                }
                                if is_empty_instrument {
                                    egui::popup::popup_below_widget(ui, instrument_popup_id, &name_response, egui::popup::PopupCloseBehavior::CloseOnClick, |ui| {
                                        instrument_picker_ui(ui, &self.available_plugins, false, |slot| change_instrument_action = Some((i, slot)));
                                    });
                                }
                                draw_track_context_menu(
                                    &name_response,
                                    || {
                                        self.renaming_track = Some(i);
                                        self.rename_buffer = track.name.clone();
                                        self.rename_needs_focus = true;
                                    },
                                    || remove_track_idx = Some(i),
                                    |ui| match track.kind {
                                        // Bus and Sample can both be picked
                                        // from here too (`show_bus_and_
                                        // sample: true`) — repurposing an
                                        // Instrument track wholesale is a
                                        // legitimate reason to reach for
                                        // them, per `instrument_picker_ui`'s
                                        // own doc comment.
                                        crate::TrackKind::Instrument => {
                                            ui.separator();
                                            ui.menu_button("Change Instrument", |ui| {
                                                instrument_picker_ui(ui, &self.available_plugins, true, |slot| change_instrument_action = Some((i, slot)));
                                            });
                                        }
                                        crate::TrackKind::Bus => {
                                            ui.separator();
                                            if ui.button("Clear incoming connections").on_hover_text("Unbind every other track currently routed into this bus").clicked() {
                                                clear_incoming_connections_for = Some(track.id);
                                                ui.close_menu();
                                            }
                                        }
                                        // Sample has nothing extra for now.
                                        _ => {}
                                    },
                                );
                                // Long-press (without dragging) to rename
                                // — same pattern as the MIDI tab's own
                                // long-press.
                                if name_response.is_pointer_button_down_on() && !name_response.dragged() {
                                    let now = ui.input(|inp| inp.time);
                                    match self.track_long_press {
                                        Some((idx, start)) if idx == i => {
                                            if now - start >= LONG_PRESS_SECONDS {
                                                self.renaming_track = Some(i);
                                                self.rename_buffer = track.name.clone();
                                                self.rename_needs_focus = true;
                                                self.track_long_press = None;
                                            }
                                        }
                                        _ => self.track_long_press = Some((i, now)),
                                    }
                                } else if self.track_long_press.map(|(idx, _)| idx) == Some(i) {
                                    self.track_long_press = None;
                                }
                            }

                            // Mute (top) and Solo (bottom), stacked into the
                            // same [MUTE_COL_WIDTH, KNOB_SIZE] footprint the
                            // single Mute button used to have to itself —
                            // Mute shrunk ~45% in height (and its "M" ~40%
                            // smaller) to make room for Solo underneath at
                            // the same width/style. Mute lights dark red
                            // (`mute_active`) whenever this track is
                            // actually silent for *either* reason
                            // (`Track::effective_muted` — the user muted it
                            // directly, or some other track is soloed) so
                            // it stays an honest indicator of "you won't
                            // hear this" even when the user never touched
                            // it; Solo lights a clip-like green
                            // (`active_note`) only while this track's own
                            // toggle is on.
                            const MUTE_BTN_HEIGHT: f32 = 15.0; // ~45% shorter than KNOB_SIZE (28px)
                            const SOLO_BTN_HEIGHT: f32 = KNOB_SIZE - MUTE_BTN_HEIGHT - 1.0;
                            const MUTE_SOLO_FONT_SIZE: f32 = 8.0; // ~40% smaller than the default button text
                            // `allocate_ui_with_layout` (not `ui.scope`,
                            // which used to sit here): the row's own
                            // `horizontal_centered` can only vertically
                            // center a child it *pre-computes* a target
                            // rect for before that child paints anything
                            // (exactly what `add_sized`, below, relies on
                            // too) — `ui.scope` instead hands its content
                            // the row's *full* height up front and lets
                            // it paint top-anchored within that, so
                            // however little of it the two buttons
                            // actually used, there was nothing left to
                            // retroactively re-center afterward. Passing
                            // the exact `[MUTE_COL_WIDTH, KNOB_SIZE]`
                            // footprint here is what lets the row center
                            // it correctly, the same way it already
                            // centers every knob.
                            // An Automation track has nothing to mute or
                            // solo (it makes no sound of its own) — same
                            // "reserve the space, draw nothing interactive"
                            // treatment as its input-gain knob above. Note
                            // this is *not* an early return (unlike the
                            // Bus check just below): an Automation track
                            // still has a real lane to draw after this.
                            if !track_shows_mute_solo(track.kind) {
                                ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE), egui::Sense::hover());
                            } else {
                                ui.allocate_ui_with_layout(egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE), egui::Layout::top_down(egui::Align::Min), |ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    // A plain `Button` floors its own size at
                                    // `interact_size` and pads its text by
                                    // `button_padding` — both untouched by
                                    // `add_sized`'s explicit
                                    // `[MUTE_COL_WIDTH, height]` below, which
                                    // only sets the *requested* size, not a
                                    // ceiling. With the defaults (interact_
                                    // size.y = 18) each button silently grew
                                    // back to 18px regardless of the 15/12px
                                    // asked for, so the stacked pair (36px+)
                                    // no longer fit `KNOB_SIZE` (28px) and
                                    // threw the row out of alignment with the
                                    // timeline lane beside it. Zeroing both
                                    // lets the requested sizes actually win.
                                    ui.spacing_mut().interact_size = egui::Vec2::ZERO;
                                    ui.spacing_mut().button_padding = egui::Vec2::ZERO;
                                    ui.vertical(|ui| {
                                        if ui
                                            .add_sized(
                                                [MUTE_COL_WIDTH, MUTE_BTN_HEIGHT],
                                                egui::Button::new(egui::RichText::new("M").size(MUTE_SOLO_FONT_SIZE)).fill(if track.effective_muted() {
                                                    theme::palette().mute_active
                                                } else {
                                                    ui.visuals().widgets.inactive.bg_fill
                                                }),
                                            )
                                            .on_hover_text("Mute")
                                            .clicked()
                                        {
                                            track.muted = !track.muted;
                                            select_track_idx = Some(i);
                                        }
                                        if ui
                                            .add_sized(
                                                [MUTE_COL_WIDTH, SOLO_BTN_HEIGHT],
                                                egui::Button::new(egui::RichText::new("S").size(MUTE_SOLO_FONT_SIZE)).fill(if track.solo {
                                                    theme::palette().active_note
                                                } else {
                                                    ui.visuals().widgets.inactive.bg_fill
                                                }),
                                            )
                                            .on_hover_text("Solo")
                                            .clicked()
                                        {
                                            track.solo = !track.solo;
                                            solo_toggled = true;
                                            select_track_idx = Some(i);
                                        }
                                    });
                                });
                            }

                            if track.kind == crate::TrackKind::Bus {
                                // A bus has no instrument to place MIDI
                                // on — no grid, no drop target, just a
                                // plain clickable placeholder so the row
                                // still reads as "active" when clicked
                                // anywhere in it.
                                let lane_size = egui::vec2(ui.available_width(), ROW_HEIGHT);
                                let (lane_rect, lane_response) = ui.allocate_exact_size(lane_size, egui::Sense::click());
                                lane_rect_for_row = Some(lane_rect);
                                ui.painter().rect_filled(lane_rect, 2.0, visuals.extreme_bg_color);
                                if lane_response.clicked() {
                                    select_track_idx = Some(i);
                                }
                                return;
                            }

                            // The full `ROW_HEIGHT`, not `ROW_HEIGHT -
                            // 8.0` (its old, shorter height) — a knob or
                            // button sitting a few px short of the row's
                            // own height is invisible (empty space
                            // around a circle/pill), but a *filled
                            // rectangle* a few px short leaves a strip
                            // of the panel's own background exposed
                            // above and below it, which read as a
                            // visible seam between consecutive rows —
                            // the user's own "lines between the tracks"
                            // report, now that the Mixer's own per-row
                            // separator (a real drawn line, unlike this)
                            // is gone too.
                            let lane_size = egui::vec2(ui.available_width(), ROW_HEIGHT);
                            let (lane_rect, lane_response) = ui.allocate_exact_size(lane_size, egui::Sense::click_and_drag());
                            lane_rect_for_row = Some(lane_rect);
                            let resize_id = lane_response.id.with("instance_resize");

                            // Resize-arrow cursor whenever the pointer is
                            // near an instance's edge — while just
                            // hovering, or for the whole duration of an
                            // active resize drag — same convention as the
                            // piano roll's own note-edge cursor.
                            let is_sample_track = track.kind == crate::TrackKind::Sample;
                            // An Automation instance has no edge-resize
                            // gesture yet (see `AutomationClipInstance`'s
                            // own doc comment) — always body-drag-only, so
                            // it never claims the resize cursor/state
                            // below.
                            let is_automation_track = track.kind == crate::TrackKind::Automation;
                            let resizing_now = !is_automation_track && lane_response.dragged() && ui.memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id)).flatten().is_some();
                            let near_edge = resizing_now
                                || (!is_automation_track
                                    && lane_response
                                        .hover_pos()
                                        .map(|pos| {
                                            let hit = if is_sample_track {
                                                hit_test_sample_instance_edges(&track.sample_instances, view, lane_rect, pos)
                                            } else {
                                                hit_test_instance_edges(&track.midi_instances, view, lane_rect, pos, &self.midi_library, beats_per_bar_val)
                                            };
                                            matches!(hit, Some(InstanceHit::LeftEdge(_)) | Some(InstanceHit::RightEdge(_)))
                                        })
                                        .unwrap_or(false));
                            if near_edge {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                            }

                            // Double-click an instance: open its clip's
                            // editor (piano roll / Sampler) and select
                            // this track (but *not* its own instrument
                            // editor — that's a separate, explicit action
                            // via the track name). A single click on an
                            // instance instead just selects it and
                            // "loads" its clip into the mouse cursor
                            // (`self.loaded_clip`) without opening
                            // anything. Click empty lane space with a
                            // clip loaded: stamp another instance of it
                            // down right there — the loaded clip stays
                            // loaded, so repeated clicks keep placing
                            // more copies (e.g. one kick sample dropped
                            // once, then click-click-click to lay down a
                            // beat). Click empty lane space with *nothing*
                            // loaded, on a track that actually has an
                            // instrument: falls back to the older
                            // gesture — start a brand-new MIDI clip,
                            // place it right there, and open its piano
                            // roll. An empty (no-instrument) track has
                            // nothing to play a new or loaded clip with,
                            // so it just falls back to the same "no other
                            // action defined" rule as the Tracks box's
                            // own background: surface the MIDI tab, don't
                            // create anything.
                            // A Sample track never places/opens a MIDI
                            // clip — clicking it (empty space or an
                            // existing sample clip) just selects the
                            // track (plus the loaded-clip handling
                            // above); right-click removes a sample clip
                            // under the pointer, same one-gesture removal
                            // as a MIDI instance's own right-click below.
                            if track.kind == crate::TrackKind::Sample {
                                if lane_response.double_clicked() {
                                    if let Some(pos) = lane_response.interact_pointer_pos() {
                                        let beat = view.x_to_beat(lane_rect, pos.x);
                                        if let Some(instance_id) = hit_test_sample_instance(&track.sample_instances, beat) {
                                            // Opens this track's Sampler
                                            // editor, forced to show/play
                                            // the clip actually
                                            // double-clicked rather than
                                            // whatever the playhead-driven
                                            // auto-preload would otherwise
                                            // have picked.
                                            if let Some(sample_id) = track.sample_instances.iter().find(|c| c.id == instance_id).map(|c| c.sample_id) {
                                                open_sampler_for = Some((i, sample_id));
                                            }
                                            select_track_idx = Some(i);
                                            open_and_focus = Some(i);
                                        }
                                    }
                                } else if lane_response.clicked() {
                                    let shift_clicked = ui.input(|inp| inp.modifiers.shift);
                                    let hit = lane_response.interact_pointer_pos().and_then(|pos| hit_test_sample_instance(&track.sample_instances, view.x_to_beat(lane_rect, pos.x)));
                                    match (shift_clicked, hit) {
                                        (true, Some(instance_id)) => {
                                            if let Some(sample_id) = track.sample_instances.iter().find(|c| c.id == instance_id).map(|c| c.sample_id) {
                                                let name = self.sample_library.iter().find(|c| c.id == sample_id).map(|c| c.name.clone()).unwrap_or_default();
                                                start_rename_clip = Some((ClipRef::Sample(sample_id), name));
                                            }
                                        }
                                        (false, Some(instance_id)) => {
                                            // Select + "load the cursor"
                                            // rather than opening anything
                                            // — see this block's own doc
                                            // comment above.
                                            if let Some(sample_id) = track.sample_instances.iter().find(|c| c.id == instance_id).map(|c| c.sample_id) {
                                                self.loaded_clip = Some(ClipRef::Sample(sample_id));
                                            }
                                            select_track_idx = Some(i);
                                        }
                                        (false, None) => {
                                            if let (Some(ClipRef::Sample(sample_id)), Some(pos)) = (self.loaded_clip, lane_response.interact_pointer_pos()) {
                                                let beat = view.x_to_beat(lane_rect, pos.x);
                                                place_loaded_sample_at = Some((i, beat, sample_id));
                                            }
                                            select_track_idx = Some(i);
                                        }
                                        (true, None) => select_track_idx = Some(i),
                                    }
                                }
                                if lane_response.secondary_clicked() {
                                    if let Some(pos) = lane_response.interact_pointer_pos() {
                                        let beat = view.x_to_beat(lane_rect, pos.x);
                                        if let Some(instance_id) = hit_test_sample_instance(&track.sample_instances, beat) {
                                            remove_sample_instance = Some((i, instance_id));
                                        }
                                    }
                                }
                            } else if track.kind == crate::TrackKind::Automation {
                                // Same shape as the Sample branch above:
                                // double-click an instance opens its
                                // clip's editor; a plain click selects +
                                // "loads" it into the cursor (or stamps a
                                // loaded one down, or starts a brand-new
                                // clip on empty space); right-click
                                // removes just this placement.
                                if lane_response.double_clicked() {
                                    if let Some(pos) = lane_response.interact_pointer_pos() {
                                        let beat = view.x_to_beat(lane_rect, pos.x);
                                        if let Some(instance_id) = hit_test_automation_instance(&track.automation_instances, beat, &self.automation_library) {
                                            if let Some(clip_id) = track.automation_instances.iter().find(|c| c.id == instance_id).map(|c| c.clip_id) {
                                                open_automation_editor_for = Some(clip_id);
                                            }
                                            select_track_idx = Some(i);
                                        }
                                    }
                                } else if lane_response.clicked() {
                                    let shift_clicked = ui.input(|inp| inp.modifiers.shift);
                                    let hit = lane_response.interact_pointer_pos().and_then(|pos| hit_test_automation_instance(&track.automation_instances, view.x_to_beat(lane_rect, pos.x), &self.automation_library));
                                    match (shift_clicked, hit) {
                                        (true, Some(instance_id)) => {
                                            if let Some(clip_id) = track.automation_instances.iter().find(|c| c.id == instance_id).map(|c| c.clip_id) {
                                                let name = self.automation_library.iter().find(|c| c.id == clip_id).map(|c| c.name.clone()).unwrap_or_default();
                                                start_rename_clip = Some((ClipRef::Automation(clip_id), name));
                                            }
                                        }
                                        (false, Some(instance_id)) => {
                                            if let Some(clip_id) = track.automation_instances.iter().find(|c| c.id == instance_id).map(|c| c.clip_id) {
                                                self.loaded_clip = Some(ClipRef::Automation(clip_id));
                                            }
                                            select_track_idx = Some(i);
                                        }
                                        (false, None) => {
                                            if let (Some(ClipRef::Automation(clip_id)), Some(pos)) = (self.loaded_clip, lane_response.interact_pointer_pos()) {
                                                let beat = view.x_to_beat(lane_rect, pos.x);
                                                place_loaded_automation_at = Some((i, beat, clip_id));
                                            } else if let Some(pos) = lane_response.interact_pointer_pos() {
                                                let beat = view.x_to_beat(lane_rect, pos.x);
                                                place_new_automation_at = Some((i, beat.max(0.0)));
                                            }
                                            select_track_idx = Some(i);
                                        }
                                        (true, None) => select_track_idx = Some(i),
                                    }
                                }
                                if lane_response.secondary_clicked() {
                                    if let Some(pos) = lane_response.interact_pointer_pos() {
                                        let beat = view.x_to_beat(lane_rect, pos.x);
                                        if let Some(instance_id) = hit_test_automation_instance(&track.automation_instances, beat, &self.automation_library) {
                                            remove_automation_instance = Some((i, instance_id));
                                        }
                                    }
                                }
                            } else if lane_response.double_clicked() {
                                if let Some(pos) = lane_response.interact_pointer_pos() {
                                    let beat = view.x_to_beat(lane_rect, pos.x);
                                    if let Some(instance_id) = hit_test_midi_instance(&track.midi_instances, beat, &self.midi_library, beats_per_bar_val) {
                                        if let Some(inst) = track.midi_instances.iter().find(|c| c.id == instance_id) {
                                            open_piano_roll_for = Some(inst.midi_id);
                                        }
                                        select_track_idx = Some(i);
                                    }
                                }
                            } else if lane_response.clicked() {
                                if let Some(pos) = lane_response.interact_pointer_pos() {
                                    let beat = view.x_to_beat(lane_rect, pos.x);
                                    let shift_clicked = ui.input(|inp| inp.modifiers.shift);
                                    match hit_test_midi_instance(&track.midi_instances, beat, &self.midi_library, beats_per_bar_val) {
                                        Some(instance_id) if shift_clicked => {
                                            if let Some(midi_id) = track.midi_instances.iter().find(|c| c.id == instance_id).map(|c| c.midi_id) {
                                                let name = self.midi_library.iter().find(|c| c.id == midi_id).map(|c| c.name.clone()).unwrap_or_default();
                                                start_rename_clip = Some((ClipRef::Midi(midi_id), name));
                                            }
                                        }
                                        Some(instance_id) => {
                                            // Select + "load the cursor"
                                            // rather than opening anything
                                            // — see this block's own doc
                                            // comment above.
                                            if let Some(inst) = track.midi_instances.iter().find(|c| c.id == instance_id) {
                                                self.loaded_clip = Some(ClipRef::Midi(inst.midi_id));
                                            }
                                            select_track_idx = Some(i);
                                        }
                                        None if !matches!(track.slot, InstrumentSlot::Empty) => {
                                            if let Some(ClipRef::Midi(midi_id)) = self.loaded_clip {
                                                place_loaded_midi_at = Some((i, beat, midi_id));
                                            } else {
                                                place_new_midi_at = Some((i, beat));
                                            }
                                            select_track_idx = Some(i);
                                        }
                                        None => {
                                            select_track_idx = Some(i);
                                        }
                                    }
                                }
                            }
                            // Right-click an instance: remove just this
                            // *placement* from this track's lane — the
                            // library clip itself (and any other
                            // placement of it, here or on another
                            // track) is completely untouched. Adding a
                            // MIDI instance is a single click, so removing
                            // one should be too.
                            if track.kind != crate::TrackKind::Sample && track.kind != crate::TrackKind::Automation && lane_response.secondary_clicked() {
                                if let Some(pos) = lane_response.interact_pointer_pos() {
                                    let beat = view.x_to_beat(lane_rect, pos.x);
                                    if let Some(instance_id) = hit_test_midi_instance(&track.midi_instances, beat, &self.midi_library, beats_per_bar_val) {
                                        remove_midi_instance = Some((i, instance_id));
                                    }
                                }
                            }
                            // Drag off an instance's body: pick it up for
                            // a cross-track move (reuses the same
                            // `self.dragging` machinery as file/instrument
                            // drops). Drag off an edge: trim it in place —
                            // a purely local interaction (never crosses
                            // tracks), so it's tracked in `ui.memory()`
                            // rather than `self.dragging`, and applied
                            // live every frame rather than only on drop.
                            if lane_response.drag_started() {
                                // Classify the drag from where the pointer
                                // was *pressed*, not `interact_pointer_pos()`
                                // — by the frame `drag_started()` fires, the
                                // pointer has already moved past egui's drag
                                // threshold, so `interact_pointer_pos()` can
                                // sit several pixels away from the actual
                                // press point. That was enough to push an
                                // edge grab outside `EDGE_PX`'s tolerance,
                                // silently falling through to a body hit
                                // (a move) instead of a resize. `press_origin`
                                // is also what the resize-delta math below
                                // already anchors to, so this keeps both
                                // ends of the drag consistent with the same
                                // reference point.
                                let press_pos = ui.input(|inp| inp.pointer.press_origin()).or_else(|| lane_response.interact_pointer_pos());
                                let resize_state = if is_automation_track {
                                    // Body-only — no edge-resize for an
                                    // automation instance yet (see
                                    // `AutomationClipInstance`'s own doc
                                    // comment), so this never produces an
                                    // `InstanceDragState`.
                                    let hit = press_pos.and_then(|pos| hit_test_automation_instance(&track.automation_instances, view.x_to_beat(lane_rect, pos.x), &self.automation_library));
                                    if let Some(id) = hit {
                                        let grab_offset_beats = press_pos
                                            .map(|pos| view.x_to_beat(lane_rect, pos.x))
                                            .zip(track.automation_instances.iter().find(|c| c.id == id))
                                            .map(|(press_beat, inst)| press_beat - inst.start_beat)
                                            .unwrap_or(0.0);
                                        if ui.input(|inp| inp.modifiers.command) {
                                            if let Some(original) = track.automation_instances.iter().find(|c| c.id == id).cloned() {
                                                let new_id = self.next_automation_instance_id;
                                                duplicate_automation_to_create = Some((i, new_id, original));
                                                self.dragging = Some(DragPayload::AutomationInstance { source_track_idx: i, instance_id: new_id, grab_offset_beats });
                                            }
                                        } else {
                                            self.dragging = Some(DragPayload::AutomationInstance { source_track_idx: i, instance_id: id, grab_offset_beats });
                                        }
                                    }
                                    None
                                } else if is_sample_track {
                                    let hit = press_pos.and_then(|pos| hit_test_sample_instance_edges(&track.sample_instances, view, lane_rect, pos));
                                    match hit {
                                        Some(InstanceHit::Body(id)) => {
                                            let grab_offset_beats = press_pos
                                                .map(|pos| view.x_to_beat(lane_rect, pos.x))
                                                .zip(track.sample_instances.iter().find(|c| c.id == id))
                                                .map(|(press_beat, inst)| press_beat - inst.start_beat)
                                                .unwrap_or(0.0);
                                            // Ctrl+drag duplicate — same
                                            // idea as a MIDI instance's own,
                                            // see the comment in that arm
                                            // below.
                                            if ui.input(|inp| inp.modifiers.command) {
                                                if let Some(original) = track.sample_instances.iter().find(|c| c.id == id).cloned() {
                                                    let new_id = self.next_sample_instance_id;
                                                    duplicate_sample_to_create = Some((i, new_id, original));
                                                    self.dragging = Some(DragPayload::SampleInstance { source_track_idx: i, instance_id: new_id, grab_offset_beats });
                                                }
                                            } else {
                                                self.dragging = Some(DragPayload::SampleInstance { source_track_idx: i, instance_id: id, grab_offset_beats });
                                            }
                                            None
                                        }
                                        Some(InstanceHit::LeftEdge(id)) | Some(InstanceHit::RightEdge(id)) => track.sample_instances.iter().find(|c| c.id == id).map(|inst| InstanceDragState {
                                            instance_id: id,
                                            kind: if matches!(hit, Some(InstanceHit::LeftEdge(_))) { InstanceDragKind::ResizeLeft } else { InstanceDragKind::ResizeRight },
                                            orig_start_beat: inst.start_beat,
                                            orig_trim_start: inst.trim_start,
                                            orig_length: inst.length_beats,
                                        }),
                                        None => None,
                                    }
                                } else {
                                    let hit = press_pos.and_then(|pos| hit_test_instance_edges(&track.midi_instances, view, lane_rect, pos, &self.midi_library, beats_per_bar_val));
                                    match hit {
                                    Some(InstanceHit::Body(id)) => {
                                        // Where within the instance it was
                                        // actually grabbed, so the drag
                                        // preview and eventual drop can
                                        // keep that same point under the
                                        // cursor instead of always
                                        // snapping the instance's left
                                        // edge there.
                                        let grab_offset_beats = press_pos
                                            .map(|pos| view.x_to_beat(lane_rect, pos.x))
                                            .zip(track.midi_instances.iter().find(|c| c.id == id))
                                            .map(|(press_beat, inst)| press_beat - inst.start_beat)
                                            .unwrap_or(0.0);
                                        // Ctrl+drag: leave the original
                                        // exactly where it is and drag a
                                        // fresh copy of it instead — the
                                        // quick way to lay down several
                                        // repeats of the same clip in a
                                        // row. Same drag machinery either
                                        // way; only *which* instance id
                                        // ends up referenced differs.
                                        if ui.input(|inp| inp.modifiers.command) {
                                            if let Some(original) = track.midi_instances.iter().find(|c| c.id == id).cloned() {
                                                let new_id = self.next_midi_instance_id;
                                                duplicate_to_create = Some((i, new_id, original));
                                                self.dragging = Some(DragPayload::MidiInstance { source_track_idx: i, instance_id: new_id, grab_offset_beats });
                                            }
                                        } else {
                                            self.dragging = Some(DragPayload::MidiInstance { source_track_idx: i, instance_id: id, grab_offset_beats });
                                        }
                                        None
                                    }
                                    Some(InstanceHit::LeftEdge(id)) | Some(InstanceHit::RightEdge(id)) => track.midi_instances.iter().find(|c| c.id == id).map(|inst| InstanceDragState {
                                        instance_id: id,
                                        kind: if matches!(hit, Some(InstanceHit::LeftEdge(_))) { InstanceDragKind::ResizeLeft } else { InstanceDragKind::ResizeRight },
                                        orig_start_beat: inst.start_beat,
                                        orig_trim_start: inst.trim_start,
                                        orig_length: inst.effective_length(&self.midi_library, beats_per_bar_val),
                                    }),
                                    None => None,
                                    }
                                };
                                // Always write — `None` included — so a
                                // drag that starts on empty space (or on a
                                // body, which uses `self.dragging` instead)
                                // can never inherit stale resize state left
                                // behind by a previous resize on this same
                                // lane.
                                ui.memory_mut(|m| m.data.insert_temp(resize_id, resize_state));
                            }
                            if lane_response.dragged() {
                                if let Some(state) = ui.memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id)).flatten() {
                                    if let (Some(press), Some(cur)) = (ui.input(|inp| inp.pointer.press_origin()), ui.input(|inp| inp.pointer.interact_pos())) {
                                        let delta_beats = (cur.x - press.x) / lane_rect.width() * view.visible_beats();
                                        if is_sample_track {
                                            match state.kind {
                                                InstanceDragKind::ResizeLeft => {
                                                    let (new_start, new_trim_start, new_length) = resize_left_result(&state, delta_beats, self.grid_division, effective_snap);
                                                    if let Some(inst) = track.sample_instances.iter_mut().find(|c| c.id == state.instance_id) {
                                                        inst.start_beat = new_start;
                                                        inst.trim_start = new_trim_start;
                                                        inst.length_beats = new_length;
                                                    }
                                                }
                                                InstanceDragKind::ResizeRight => {
                                                    // Free to stretch past the sample's own
                                                    // recorded length, same as a MIDI
                                                    // instance stretching past its clip's
                                                    // note content — playback (see
                                                    // `audio::mix_callback`'s sample-note
                                                    // scan) just goes silent once it runs
                                                    // out of frames, same as the Sampler's
                                                    // own per-voice cutoff already does for
                                                    // an ordinary one-shot, so there's
                                                    // nothing left for this cap to protect.
                                                    let new_length = resize_right_result(&state, delta_beats, self.grid_division, effective_snap, f32::MAX);
                                                    if let Some(inst) = track.sample_instances.iter_mut().find(|c| c.id == state.instance_id) {
                                                        inst.length_beats = new_length;
                                                    }
                                                }
                                            }
                                        } else {
                                            match state.kind {
                                                InstanceDragKind::ResizeLeft => {
                                                    let (new_start, new_trim_start, new_length) = resize_left_result(&state, delta_beats, self.grid_division, effective_snap);
                                                    if let Some(inst) = track.midi_instances.iter_mut().find(|c| c.id == state.instance_id) {
                                                        inst.start_beat = new_start;
                                                        inst.trim_start = new_trim_start;
                                                        // Trimming an edge is the explicit
                                                        // resize that pins the length —
                                                        // it stops auto-growing with the
                                                        // clip's own notes from here on.
                                                        inst.length = Some(new_length);
                                                    }
                                                }
                                                InstanceDragKind::ResizeRight => {
                                                    // Always free to stretch further, loop
                                                    // point or not — a block extending past
                                                    // the clip's own note content just plays
                                                    // silence for the extra space, which is
                                                    // harmless, so capping it never actually
                                                    // protected anything.
                                                    let new_length = resize_right_result(&state, delta_beats, self.grid_division, effective_snap, f32::MAX);
                                                    if let Some(inst) = track.midi_instances.iter_mut().find(|c| c.id == state.instance_id) {
                                                        // Pins the length (see the ResizeLeft
                                                        // arm above) — dragging the right edge,
                                                        // even to extend it, is an explicit
                                                        // choice that overrides auto-growth.
                                                        inst.length = Some(new_length);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            // While an instance is being dragged (possibly
                            // to another track entirely), hide it in its
                            // old spot rather than leaving a stale copy
                            // visible there for the whole drag — the
                            // landing-position preview drawn below (over
                            // whichever lane is currently hovered) is the
                            // one "shadow" that should follow the cursor,
                            // matching how the piano roll moves a note
                            // live instead of leaving the original behind.
                            let dragging_this_instance = match &self.dragging {
                                Some(DragPayload::MidiInstance { source_track_idx, instance_id, .. }) if *source_track_idx == i => Some(*instance_id),
                                _ => None,
                            };
                            let lane_instances: std::borrow::Cow<[MidiClipInstance]> = match dragging_this_instance {
                                Some(hide_id) => std::borrow::Cow::Owned(track.midi_instances.iter().filter(|inst| inst.id != hide_id).cloned().collect()),
                                None => std::borrow::Cow::Borrowed(&track.midi_instances),
                            };
                            let dragging_this_sample = match &self.dragging {
                                Some(DragPayload::SampleInstance { source_track_idx, instance_id, .. }) if *source_track_idx == i => Some(*instance_id),
                                _ => None,
                            };
                            let lane_sample_instances: std::borrow::Cow<[SampleClipInstance]> = match dragging_this_sample {
                                Some(hide_id) => std::borrow::Cow::Owned(track.sample_instances.iter().filter(|inst| inst.id != hide_id).cloned().collect()),
                                None => std::borrow::Cow::Borrowed(&track.sample_instances),
                            };
                            let dragging_this_automation = match &self.dragging {
                                Some(DragPayload::AutomationInstance { source_track_idx, instance_id, .. }) if *source_track_idx == i => Some(*instance_id),
                                _ => None,
                            };
                            let lane_automation_instances: std::borrow::Cow<[AutomationClipInstance]> = match dragging_this_automation {
                                Some(hide_id) => std::borrow::Cow::Owned(track.automation_instances.iter().filter(|inst| inst.id != hide_id).cloned().collect()),
                                None => std::borrow::Cow::Borrowed(&track.automation_instances),
                            };
                            // Per the user's own color-coding spec: a
                            // MIDI clip placed on an Instrument track
                            // (loaded or not — this is about the track's
                            // *kind*) derives its own color from that
                            // track's own name instead of carrying its
                            // own plain name-derived hue.
                            let midi_color_prefix: Option<String> =
                                (track.kind == crate::TrackKind::Instrument).then(|| track.name.chars().take(2).collect());
                            draw_lane(
                                ui.painter(),
                                lane_rect,
                                self.time_sig_num,
                                total_bars.ceil() as u32,
                                self.grid_division,
                                view,
                                self.playhead_beats,
                                self.playing,
                                &lane_instances,
                                &self.midi_library,
                                &lane_sample_instances,
                                &self.sample_library,
                                &lane_automation_instances,
                                &self.automation_library,
                                track_color(track),
                                track_has_own_color(track),
                                midi_color_prefix.as_deref(),
                                &visuals,
                            );

                            let dragging_accepted_here = self.dragging.as_ref().is_some_and(|payload| track_accepts_clip_drop(track.kind, payload));
                            if dragging_accepted_here {
                                if let Some(pos) = pointer_pos {
                                    if lane_rect.contains(pos) {
                                        ui.painter().rect_stroke(lane_rect, 2.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                                        // A MIDI clip being dragged shows
                                        // exactly where it will land if
                                        // dropped here right now: snapped to
                                        // the grid and clamped to t=0, the
                                        // same computation `move_midi_clip`
                                        // will actually apply on release —
                                        // so the preview never lies.
                                        if let Some(len) = dragging_clip_len {
                                            // Offset back by however far into the
                                            // instance it was originally grabbed,
                                            // so that point stays under the
                                            // cursor instead of the instance's
                                            // left edge always snapping there.
                                            let raw_beat = view.x_to_beat(lane_rect, pos.x) - dragging_grab_offset_beats;
                                            let snapped = snap_beat(raw_beat.max(0.0), self.grid_division, effective_snap);
                                            let x0 = view.beat_to_x(lane_rect, snapped);
                                            let x1 = view.beat_to_x(lane_rect, snapped + len);
                                            let preview_rect =
                                                egui::Rect::from_min_max(egui::pos2(x0, lane_rect.top() + 2.0), egui::pos2(x1, lane_rect.bottom() - 1.0));
                                            let preview_painter = ui.painter().with_clip_rect(lane_rect);
                                            preview_painter.rect_filled(preview_rect, 2.0, theme::palette().midi_clip_fill.gamma_multiply(0.55));
                                            preview_painter.rect_stroke(preview_rect, 2.0, egui::Stroke::new(1.5_f32, theme::palette().midi_clip_fill));
                                        }
                                        if pointer_released {
                                            drop_target = Some((i, lane_rect));
                                        }
                                    }
                                }
                            }
                        });

                        // A sample, instrument, or effect drop doesn't
                        // need a beat position the way a MIDI drag does,
                        // so it lands anywhere on the row — not just the
                        // lane specifically, which is easy to miss when
                        // the natural target is the track's own name.
                        // Only the knob/name/mute prefix needs handling
                        // here; a drop already inside the lane itself is
                        // covered by the lane's own check above.
                        if let Some(payload) = &self.dragging {
                            let wants_whole_row = matches!(payload, DragPayload::Wav(_) | DragPayload::Plugin(_));
                            if wants_whole_row {
                                if let Some(pos) = pointer_pos {
                                    let in_lane = lane_rect_for_row.is_some_and(|r| r.contains(pos));
                                    if row_rect.contains(pos) && !in_lane {
                                        ui.painter().rect_stroke(row_rect, 2.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                                        if pointer_released {
                                            drop_target = Some((i, lane_rect_for_row.unwrap_or(row_rect)));
                                        }
                                    }
                                }
                            }
                        }

                        // Track reordering: applied live, the instant
                        // the drag crosses into another row, rather than
                        // only on release — so the list already shows
                        // exactly the order letting go right now would
                        // produce, the same way the rest of the app
                        // previews a drop before it happens.
                        if let Some(DragPayload::TrackReorder { from_idx }) = &self.dragging {
                            if let Some(pos) = pointer_pos {
                                if row_rect.contains(pos) {
                                    ui.painter().rect_stroke(row_rect, 2.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                                    if *from_idx != i {
                                        reorder_target = Some((*from_idx, i));
                                    }
                                }
                            }
                        }
                    }

                    // The "add track" slot always sits right after the
                    // last track, in the middle of where the next one
                    // will appear. No border, no filled lane behind it —
                    // reported directly as a "strange layout" — just the
                    // button itself, floating, sized and aligned exactly
                    // like a real track's own name button (`draw_track_
                    // name_button`'s `[NAME_COL_WIDTH, KNOB_SIZE]`): the
                    // same two invisible spacers a real row's reorder
                    // handle and knob occupy put its left edge in exactly
                    // the same column.
                    let add_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                        ui.allocate_exact_size(egui::vec2(REORDER_HANDLE_WIDTH, KNOB_SIZE), egui::Sense::hover());
                        ui.allocate_exact_size(egui::vec2(KNOB_SIZE, KNOB_SIZE), egui::Sense::hover());

                        let response = ui.add_sized([NAME_COL_WIDTH, KNOB_SIZE], egui::Button::new("+ Add track"));
                        let popup_id = ui.make_persistent_id("add_track_popup");
                        if response.clicked() {
                            ui.memory_mut(|m| m.toggle_popup(popup_id));
                        }
                        egui::popup_below_widget(ui, popup_id, &response, egui::PopupCloseBehavior::CloseOnClick, |ui| {
                            ui.set_min_width(160.0);
                            // A bare "+ Instrument track" here, not the
                            // full discovered-plugin list — picking a
                            // specific instrument is now the empty
                            // track's own name button's job (see
                            // `PickedInstrument::EmptyInstrument`'s doc
                            // comment), which keeps this first menu the
                            // same four-item shape regardless of how many
                            // plugins are installed.
                            if ui.button("+ Instrument track").clicked() {
                                new_track_slot = Some(PickedInstrument::EmptyInstrument);
                            }
                            if ui.button("+ Samples track").clicked() {
                                new_track_slot = Some(PickedInstrument::Sample);
                            }
                            if ui.button("+ Automation track").clicked() {
                                new_track_slot = Some(PickedInstrument::Automation);
                            }
                            if ui.button("+ Bus").clicked() {
                                new_track_slot = Some(PickedInstrument::Bus);
                            }
                        });
                    });

                    // Still a generous drop target for a dragged plugin/
                    // sample (the same full row-width area as before) —
                    // only the always-drawn static border was removed;
                    // this highlight is dynamic, functional feedback
                    // while a drag is actually in progress, not the
                    // decorative outline that was reported.
                    if self.dragging.is_some() {
                        if let Some(pos) = pointer_pos {
                            if add_rect.contains(pos) {
                                ui.painter().rect_stroke(add_rect.shrink(3.0), 4.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                                if pointer_released {
                                    drop_on_add_slot = true;
                                }
                            }
                        }
                    }
                });
            self.tracks_scroll_y = scroll_output.state.offset.y;

            if let Some(beats) = seek_to {
                self.playhead_beats = beats;
                if let Some(audio) = &self.audio {
                    audio.seek(beats);
                }
            }
            if let Some((idx, drop_lane_rect)) = drop_target {
                match self.dragging.take() {
                    // A Sample track gets a new placed clip at the drop
                    // position instead of an instrument load — see
                    // `create_sample_instance`'s own doc comment — unless
                    // it lands directly on an *existing* placed clip,
                    // which instead replaces that clip's own content in
                    // place (same position/length box, new sample
                    // underneath) — see `replace_sample_instance_content`.
                    // Any other track kind keeps the existing behavior
                    // (`load_wav_as_sampler` itself refuses a Bus).
                    Some(DragPayload::Wav(path)) => {
                        if let Some(track) = self.tracks.get(idx).filter(|t| t.kind == crate::TrackKind::Sample) {
                            let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x)).unwrap_or(0.0);
                            if let Some(instance_id) = hit_test_sample_instance(&track.sample_instances, beat) {
                                self.replace_sample_instance_content(idx, instance_id, &path);
                            } else {
                                let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                                // Dropping a fresh clip "loads the mouse
                                // cursor" with it, same as single-clicking
                                // an existing placement does — a further
                                // plain click elsewhere on a Sample track
                                // then keeps stamping down more instances
                                // of it. See `loaded_clip`.
                                if let Some(sample_id) = self.create_sample_instance(idx, &path, snapped) {
                                    self.loaded_clip = Some(ClipRef::Sample(sample_id));
                                }
                            }
                        } else {
                            self.load_wav_as_sampler(idx, &path);
                        }
                    }
                    Some(DragPayload::MidiInstance { source_track_idx, instance_id, grab_offset_beats }) => {
                        let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x) - grab_offset_beats).unwrap_or(0.0);
                        self.move_midi_instance(source_track_idx, instance_id, idx, beat, effective_snap);
                    }
                    Some(DragPayload::SampleInstance { source_track_idx, instance_id, grab_offset_beats }) => {
                        let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x) - grab_offset_beats).unwrap_or(0.0);
                        self.move_sample_instance(source_track_idx, instance_id, idx, beat, effective_snap);
                    }
                    Some(DragPayload::AutomationInstance { source_track_idx, instance_id, grab_offset_beats }) => {
                        let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x) - grab_offset_beats).unwrap_or(0.0);
                        self.move_automation_instance(source_track_idx, instance_id, idx, beat, effective_snap);
                    }
                    Some(DragPayload::MidiFromLibrary(midi_id)) => {
                        let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x)).unwrap_or(0.0);
                        let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                        self.create_midi_instance(idx, midi_id, snapped);
                        // Same "loads the cursor" convenience as a fresh
                        // sample drop above — see `loaded_clip`.
                        self.loaded_clip = Some(ClipRef::Midi(midi_id));
                    }
                    Some(DragPayload::AutomationFromLibrary(clip_id)) => {
                        let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x)).unwrap_or(0.0);
                        let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                        self.create_automation_instance(idx, clip_id, snapped);
                        self.loaded_clip = Some(ClipRef::Automation(clip_id));
                    }
                    // An instrument plugin drops onto a track row just
                    // like the bundled Sampler/TriadicSynth. An effect
                    // (LADSPA, or a non-instrument CLAP plugin) has no
                    // audio input so it can't become a track's
                    // instrument — dropped here instead of on the bottom
                    // panel's own chain widget, it selects this track
                    // (so its chain becomes visible) and appends straight
                    // onto the end of its chain, combining what would
                    // otherwise be a select-then-drag-again into one drag.
                    Some(DragPayload::Plugin(plugin)) => match &plugin {
                        AnyPluginInfo::Clap(info) if info.is_instrument => {
                            self.change_instrument_to_clap_plugin(idx, &info.path, &info.plugin_id, &info.name);
                        }
                        AnyPluginInfo::Vst3(info) if info.is_instrument => {
                            self.change_instrument_to_vst3_plugin(idx, &info.so_path, info.class_id, &info.name);
                        }
                        _ => {
                            self.select_track(idx);
                            if let Some(track) = self.tracks.get(idx).map(|c| c.track.clone()) {
                                self.add_effect_to_chain(&track.effects, &plugin);
                            }
                        }
                    },
                    // A routing connection only means anything dropped on
                    // a mixer dot (handled separately, after the mixer
                    // panel below) — dropped on a track's timeline lane
                    // instead, it's just discarded.
                    Some(DragPayload::RouteConnection { .. }) => {}
                    // Applied separately, right after each row is drawn
                    // (see `reorder_target`) — nothing left to do here.
                    Some(DragPayload::TrackReorder { .. }) => {}
                    None => {}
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
                    PickedInstrument::EmptyInstrument => {
                        self.add_empty_instrument_track();
                    }
                    PickedInstrument::Automation => {
                        self.add_automation_track();
                    }
                    PickedInstrument::Clap { path, plugin_id, name } => {
                        self.add_track_with_clap_plugin(&path, &plugin_id, &name);
                    }
                    PickedInstrument::Vst3 { so_path, class_id, name } => {
                        self.add_track_with_vst3_plugin(&so_path, class_id, &name);
                    }
                }
            }
            if drop_on_add_slot {
                match self.dragging.take() {
                    Some(DragPayload::Wav(path)) => {
                        let idx = self.add_track(InstrumentKind::Sampler);
                        self.load_wav_as_sampler(idx, &path);
                    }
                    // Dropping a MIDI/sample instance or a fresh library
                    // clip on the add-slot isn't a supported move —
                    // there's no track there yet to receive it, so it
                    // simply stays (or, for an instance, isn't removed
                    // from its source until `move_midi_instance`/
                    // `move_sample_instance` runs).
                    Some(DragPayload::MidiInstance { .. }) => {}
                    Some(DragPayload::SampleInstance { .. }) => {}
                    Some(DragPayload::AutomationInstance { .. }) => {}
                    Some(DragPayload::MidiFromLibrary(_)) => {}
                    Some(DragPayload::AutomationFromLibrary(_)) => {}
                    // An instrument plugin creates a brand-new track,
                    // same as dragging Sampler/TriadicSynth here; an
                    // effect plugin still has nowhere to go on this slot.
                    Some(DragPayload::Plugin(AnyPluginInfo::Clap(info))) if info.is_instrument => {
                        self.add_track_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                    }
                    Some(DragPayload::Plugin(AnyPluginInfo::Vst3(info))) if info.is_instrument => {
                        self.add_track_with_vst3_plugin(&info.so_path, info.class_id, &info.name);
                    }
                    Some(DragPayload::Plugin(_)) => {}
                    Some(DragPayload::RouteConnection { .. }) => {}
                    Some(DragPayload::TrackReorder { .. }) => {}
                    None => {}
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
                    // Never actually produced here — `instrument_picker_
                    // ui` (what both the right-click "Change Instrument"
                    // submenu and the empty-track-name popup feed into
                    // `change_instrument_action` through) only ever emits
                    // `Clap`/`Vst3`. Kept as a no-op arm rather than
                    // `unreachable!()` purely so a future caller mis-
                    // wiring this can't crash the app over it.
                    // Same reasoning as `EmptyInstrument` above —
                    // `instrument_picker_ui` never actually offers
                    // `Automation` (only the "+ Add" slot's own separate
                    // inline button does), so this never fires either;
                    // kept as a no-op rather than `unreachable!()` for
                    // the same "a future mis-wiring shouldn't crash"
                    // reason.
                    PickedInstrument::EmptyInstrument | PickedInstrument::Automation => {}
                    PickedInstrument::Clap { path, plugin_id, name } => {
                        self.change_instrument_to_clap_plugin(idx, &path, &plugin_id, &name);
                    }
                    PickedInstrument::Vst3 { so_path, class_id, name } => {
                        self.change_instrument_to_vst3_plugin(idx, &so_path, class_id, &name);
                    }
                }
            }
            if let Some(idx) = remove_track_idx {
                self.remove_track(idx);
            }
            if let Some((idx, candidate)) = rename_commit {
                // Never assigned directly — a manual rename must never
                // silently produce a name that collides with another
                // track's own (`unique_name_excluding` is exactly the
                // "this track's own current name doesn't count as a
                // collision" variant of the same uniquifying scheme
                // `add_track` already uses for a freshly created track).
                // Two rows both reading the same name after a rename
                // reads, at a glance, exactly like "an extra track got
                // created" — reported directly.
                let unique = self.unique_name_excluding(&candidate, Some(idx));
                if let Some(track) = self.tracks.get_mut(idx) {
                    track.name = unique;
                }
            }
            if let Some(track_id) = clear_incoming_connections_for {
                self.clear_incoming_connections(track_id);
            }
            if push_undo_for_reorder {
                self.push_app_undo();
            }
            if solo_toggled {
                self.recompute_daw_mutes();
            }
            if let Some((from, to)) = reorder_target {
                self.move_track(from, to);
                // The dragged track now sits at `to` — keep tracking
                // it from there so the next row crossed is compared
                // against its *current* spot, not where it started.
                self.dragging = Some(DragPayload::TrackReorder { from_idx: to });
                ctx.request_repaint();
            }
            if let Some((idx, sample_id)) = open_sampler_for {
                self.set_sample_editor_target(idx, sample_id);
            }
            if let Some(idx) = open_and_focus {
                // Opening an instrument editor ("opens a synth") is one
                // of the user's own explicit examples of leaving the
                // Tracks pane for something else — unload whatever clip
                // was in the cursor. See `loaded_clip`.
                self.loaded_clip = None;
                self.select_track(idx);
                let now = self.ui_time;
                for (j, c) in self.tracks.iter_mut().enumerate() {
                    let want_open = j == idx && !matches!(c.slot, InstrumentSlot::Empty);
                    if want_open {
                        c.show_editor = true;
                    } else if c.show_editor {
                        // Only one instrument editor open at a time —
                        // closing every other one this way (not just
                        // `show_editor = false`) hides its plugin's
                        // native GUI companion window rather than tearing
                        // it down — reopening it soon is a completely
                        // ordinary thing to do here (switching back and
                        // forth between two tracks' editors), so this
                        // should be exactly as cheap/safe as any other
                        // "close it for now" gesture; see
                        // `Track::hide_editor`.
                        c.hide_editor(now);
                    }
                }
                if let Some(c) = self.tracks.get(idx) {
                    if !matches!(c.slot, InstrumentSlot::Empty) {
                        focus_viewport = Some(instrument_viewport_id(c.id));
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
            // A click on empty lane space while a clip was loaded into
            // the cursor: stamp another instance of it down, snapped to
            // the grid the same way dragging one into place would be —
            // `loaded_clip` is deliberately left untouched so the next
            // plain click keeps placing more copies.
            if let Some((idx, beat, midi_id)) = place_loaded_midi_at {
                let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                self.create_midi_instance(idx, midi_id, snapped);
            }
            if let Some((idx, beat, sample_id)) = place_loaded_sample_at {
                if let Some(path) = self.sample_library.iter().find(|c| c.id == sample_id).map(|c| c.path.clone()) {
                    let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                    self.create_sample_instance(idx, &path, snapped);
                }
            }
            if let Some((idx, beat, clip_id)) = place_loaded_automation_at {
                let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                self.create_automation_instance(idx, clip_id, snapped);
            }
            // Click on empty automation-lane space with nothing loaded:
            // a brand-new clip, placed right there and opened — the
            // Automation equivalent of `place_new_midi_at` above (bar-
            // floored the same way, not fine-grid-snapped, since it's a
            // freshly created clip rather than an existing one being
            // stamped down).
            if let Some((idx, beat)) = place_new_automation_at {
                let bar_start = self.floor_to_bar(beat);
                self.add_automation_clip_at(idx, bar_start);
            }
            if let Some(midi_id) = open_piano_roll_for {
                // "Goes into piano roll" is one of the user's own
                // explicit examples of leaving the Tracks pane for
                // something else — unload whatever clip was in the
                // cursor. See `loaded_clip`.
                self.loaded_clip = None;
                self.hide_all_instrument_editors();
                // Only one piano roll open at a time, same as the
                // instrument editors — close every other clip's (which,
                // if it was a freshly-created, never-touched empty clip,
                // discards it rather than leaving it behind — see
                // `close_piano_roll`).
                let to_close: Vec<u64> = self.midi_library.iter().filter(|c| c.show_piano_roll && c.id != midi_id).map(|c| c.id).collect();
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
            if let Some((track_idx, instance_id)) = remove_midi_instance {
                self.remove_midi_instance(track_idx, instance_id);
            }
            if let Some((track_idx, instance_id)) = remove_sample_instance {
                self.remove_sample_instance(track_idx, instance_id);
            }
            if let Some((track_idx, instance_id)) = remove_automation_instance {
                self.remove_automation_instance(track_idx, instance_id);
            }
            if let Some((track_idx, new_id, dup)) = duplicate_to_create {
                self.finish_duplicate_midi_instance(track_idx, new_id, dup);
            }
            if let Some((track_idx, new_id, dup)) = duplicate_sample_to_create {
                self.finish_duplicate_sample_instance(track_idx, new_id, dup);
            }
            if let Some((track_idx, new_id, dup)) = duplicate_automation_to_create {
                self.finish_duplicate_automation_instance(track_idx, new_id, dup);
            }
            if let Some(clip_id) = open_automation_editor_for {
                // Same "only one editor auto-focused at a time" courtesy
                // as `open_piano_roll_for` above, minus the discard-if-
                // empty close (an automation clip is never meaningfully
                // empty — see `close_automation_editor`'s own doc
                // comment) — so every *other* open editor is just left
                // exactly as it was.
                self.loaded_clip = None;
                self.hide_all_instrument_editors();
                if let Some(c) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
                    c.show_editor = true;
                    c.needs_scroll_reset = true;
                }
            }
            if let Some((clip_ref, name)) = start_rename_clip {
                self.renaming_clip = Some(clip_ref);
                self.clip_rename_buffer = name;
                self.clip_rename_needs_focus = true;
            }
        });

        self.draw_clip_rename_popup(ctx);

        focus_viewport
    }

    /// The small floating dialog for `renaming_clip` — a shift-click on
    /// any placed instance of a library clip (MIDI or sample) on a
    /// track's lane. Same commit-on-Enter/cancel-on-Escape-or-click-away
    /// shape as every other in-place rename here (`renaming_track`'s own
    /// `TextEdit` above is the one to compare against); the only real
    /// difference is that a lane instance has no fixed on-screen slot to
    /// edit in place the way a track's own name row does — it can sit
    /// anywhere along a scrollable, zoomable timeline, and the same
    /// library clip can be placed more than once at once. A small
    /// floating window sidesteps both: it doesn't need to track *which*
    /// placement was clicked (the rename is a library-level operation
    /// that shows up on every placement anyway — see `ClipRef`'s own doc
    /// comment), and it isn't tied to any particular instance's rect.
    fn draw_clip_rename_popup(&mut self, ctx: &egui::Context) {
        let Some(clip_ref) = self.renaming_clip else {
            return;
        };
        let mut still_open = true;
        egui::Window::new("Rename Clip")
            .id(egui::Id::new("clip_rename_popup"))
            .collapsible(false)
            .resizable(false)
            .open(&mut still_open)
            .show(ctx, |ui| {
                let response = ui.add_sized(
                    [200.0, 20.0],
                    egui::TextEdit::singleline(&mut self.clip_rename_buffer),
                );
                if self.clip_rename_needs_focus {
                    response.request_focus();
                    // Select-all, same as the piano roll's own first-close
                    // naming prompt — typing immediately replaces the
                    // current name instead of the user having to clear it
                    // first.
                    if let Some(mut state) = egui::TextEdit::load_state(ctx, response.id) {
                        state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(self.clip_rename_buffer.chars().count()),
                            )));
                        egui::TextEdit::store_state(ctx, response.id, state);
                    }
                    self.clip_rename_needs_focus = false;
                }
                let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
                if response.lost_focus() && enter {
                    let desired = self.clip_rename_buffer.clone();
                    let _ = match clip_ref {
                        ClipRef::Midi(id) => self.rename_midi_clip(id, &desired),
                        ClipRef::Sample(id) => self.rename_sample_clip(id, &desired),
                        ClipRef::Automation(id) => self.rename_automation_clip(id, &desired),
                    };
                    self.renaming_clip = None;
                } else if escape || (response.lost_focus() && !enter) {
                    self.renaming_clip = None;
                }
            });
        if !still_open {
            self.renaming_clip = None;
        }
    }
}

/// Regression coverage for the track-lane MIDI instance interactions
/// (position/grow/shrink via drag) — added alongside the bugs they
/// caught rather than after the fact, so this file is the record of
/// "what already broke once" as the app grows. New drag/resize bugs
/// should get a case here the same way; a case that would have caught a
/// real interaction bug (not just restated the implementation) is worth
/// more than one that merely mirrors the code.
#[cfg(test)]
mod midi_instance_drag_tests {
    use super::*;
    use crate::MidiClipInstance;

    fn test_view_and_rect() -> (TimelineView, egui::Rect) {
        // 100 beats visible across 1000px -> 1 beat == 10.0 px, scrolled
        // to 0 — makes expected pixel math trivial to check by hand in
        // each test below.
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
            start_beat,
            trim_start: 0.0,
            length,
        }
    }

    // --- hit_test_instance_edges: this exact tolerance/containment logic
    // is what silently broke resize-from-the-right-edge earlier this
    // session (an exclusive `beat < end` pre-filter made the precise
    // right edge unreachable) — pin its behavior at the boundaries.

    #[test]
    fn hit_test_finds_right_edge_exactly_at_the_boundary_pixel() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        // Instance spans beats [2, 6) -> pixels [20, 60).
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_instance_edges(
            &instances,
            view,
            rect,
            egui::pos2(60.0, 20.0),
            &midi_library,
            4.0,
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
        let hit = hit_test_instance_edges(
            &instances,
            view,
            rect,
            egui::pos2(20.0, 20.0),
            &midi_library,
            4.0,
        );
        assert!(matches!(hit, Some(InstanceHit::LeftEdge(1))));
    }

    #[test]
    fn hit_test_finds_body_between_the_edges() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_instance_edges(
            &instances,
            view,
            rect,
            egui::pos2(40.0, 20.0),
            &midi_library,
            4.0,
        );
        assert!(matches!(hit, Some(InstanceHit::Body(1))));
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
        let hit = hit_test_instance_edges(
            &instances,
            view,
            rect,
            egui::pos2(35.0, 20.0),
            &midi_library,
            4.0,
        );
        assert!(hit.is_none());
    }

    // --- effective_length / auto-grow vs. pinned: the "grow while
    // adding notes, then stop growing the instant a user shortens it"
    // behavior the auto-grow bug fix implemented.

    #[test]
    fn unpinned_instance_tracks_the_clips_current_length() {
        let mut clip = piano_roll::MidiClip::new(100, "Test".to_string());
        let midi_library = vec![clip.clone()];
        let inst = instance_at(1, 100, 0.0, None);
        assert_eq!(
            inst.effective_length(&midi_library, 4.0),
            4.0,
            "empty clip should report one bar"
        );

        clip.notes.push(piano_roll::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 9.0,
            velocity: 100,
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
        let mut clip = piano_roll::MidiClip::new(100, "Test".to_string());
        clip.notes.push(piano_roll::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 2.0,
            velocity: 100,
        });
        let inst = instance_at(1, 100, 0.0, Some(3.0));
        let midi_library = vec![clip.clone()];
        assert_eq!(
            inst.effective_length(&midi_library, 4.0),
            3.0,
            "a pinned instance should report exactly the pinned length"
        );

        clip.notes.push(piano_roll::MidiNote {
            id: 2,
            note: 60,
            start_beat: 0.0,
            length_beats: 20.0,
            velocity: 100,
        });
        let midi_library = vec![clip];
        assert_eq!(
            inst.effective_length(&midi_library, 4.0),
            3.0,
            "growing the clip's own content must not move a pinned instance's length"
        );
    }

    // --- resize_left_result / resize_right_result: the pure arithmetic
    // behind dragging an instance's edges, extracted specifically so
    // this suite doesn't need a live egui pointer to exercise it.

    #[test]
    fn resize_right_extends_length_by_the_dragged_delta() {
        let state = InstanceDragState {
            instance_id: 1,
            kind: InstanceDragKind::ResizeRight,
            orig_start_beat: 2.0,
            orig_trim_start: 0.0,
            orig_length: 4.0,
        };
        let new_length = resize_right_result(&state, 3.0, 2, true, f32::MAX);
        assert_eq!(new_length, 7.0);
    }

    #[test]
    fn resize_right_extend_is_capped_at_max_length_without_a_loop() {
        let state = InstanceDragState {
            instance_id: 1,
            kind: InstanceDragKind::ResizeRight,
            orig_start_beat: 0.0,
            orig_trim_start: 0.0,
            orig_length: 4.0,
        };
        // Dragging far past what an un-looped clip's own content
        // supports must clamp, not silently do nothing (the earlier
        // "always moves instead of resizing" symptom looked exactly
        // like this from the outside).
        let new_length = resize_right_result(&state, 100.0, 2, true, 4.0);
        assert_eq!(new_length, 4.0);
    }

    #[test]
    fn resize_right_shrink_is_not_capped_by_max_length() {
        let state = InstanceDragState {
            instance_id: 1,
            kind: InstanceDragKind::ResizeRight,
            orig_start_beat: 0.0,
            orig_trim_start: 0.0,
            orig_length: 4.0,
        };
        let new_length = resize_right_result(&state, -2.0, 2, true, 4.0);
        assert_eq!(
            new_length, 2.0,
            "shrinking should always work regardless of the clip's own content cap"
        );
    }

    #[test]
    fn resize_left_moves_start_and_trim_together_and_shrinks_length() {
        let state = InstanceDragState {
            instance_id: 1,
            kind: InstanceDragKind::ResizeLeft,
            orig_start_beat: 2.0,
            orig_trim_start: 0.0,
            orig_length: 4.0,
        };
        let (new_start, new_trim_start, new_length) = resize_left_result(&state, 1.0, 2, true);
        assert_eq!(new_start, 3.0);
        assert_eq!(new_trim_start, 1.0);
        assert_eq!(
            new_length, 3.0,
            "the end must stay put: length shrinks by exactly the start's delta"
        );
    }

    #[test]
    fn resize_right_does_not_panic_when_max_length_is_below_a_grid_division() {
        // Reproduces a real crash: a sample clip trimmed from the left
        // deep enough that its remaining natural content (`max_length`,
        // computed by the caller from `natural_length_beats -
        // orig_trim_start`) is shorter than one grid division's minimum
        // length. `clamp(min_len, max_length)` with `min_len > max_length`
        // panics ("min > max") rather than clamping.
        let state = InstanceDragState {
            instance_id: 1,
            kind: InstanceDragKind::ResizeRight,
            orig_start_beat: 0.0,
            orig_trim_start: 0.0,
            orig_length: 0.5,
        };
        let new_length = resize_right_result(&state, 5.0, 2, true, 0.4027_9168);
        assert_eq!(
            new_length, 0.4027_9168,
            "pinned to the clip's real remaining content, not padded out to the grid minimum"
        );
    }

    #[test]
    fn resize_left_does_not_panic_when_orig_length_is_below_a_grid_division() {
        let state = InstanceDragState {
            instance_id: 1,
            kind: InstanceDragKind::ResizeLeft,
            orig_start_beat: 2.0,
            orig_trim_start: 0.0,
            orig_length: 0.3,
        };
        let (_, _, new_length) = resize_left_result(&state, -5.0, 2, true);
        assert!(
            new_length <= 0.3,
            "cannot grow past the clip's own already-short length"
        );
    }

    #[test]
    fn resize_left_cannot_push_trim_start_negative() {
        let state = InstanceDragState {
            instance_id: 1,
            kind: InstanceDragKind::ResizeLeft,
            orig_start_beat: 2.0,
            orig_trim_start: 1.0,
            orig_length: 4.0,
        };
        // Dragging left far enough to ask for more of the clip than
        // exists before its own trim point must clamp at trim_start ==
        // 0 (reading before the clip's beat 0 isn't possible), not go
        // negative — start_beat is locked to the same delta, so it
        // floors at orig_start_beat - orig_trim_start, not all the way
        // to wherever the drag itself reached.
        let (new_start, new_trim_start, _) = resize_left_result(&state, -10.0, 2, true);
        assert_eq!(new_trim_start, 0.0);
        assert_eq!(new_start, 1.0);
    }
}

#[cfg(test)]
mod mute_solo_vertical_centering_tests {
    use super::*;

    /// Regression guard for a real bug: the Mute/Solo block used to sit
    /// in `ui.scope(...)`, which hands its content the *row's full
    /// height* up front and paints top-anchored within it — with
    /// nothing left to retroactively re-center once the block turned
    /// out shorter than the row. `allocate_ui_with_layout` (what
    /// `add_sized` itself uses) pre-computes a centered target rect
    /// *before* the content paints, which is what actually lets the
    /// row's own `horizontal_centered` center it — this checks the
    /// block ends up centered in a 38px row, not flush against its top.
    #[test]
    fn mute_solo_block_is_vertically_centered_in_its_row() {
        const MUTE_BTN_HEIGHT: f32 = 15.0;
        const SOLO_BTN_HEIGHT: f32 = KNOB_SIZE - MUTE_BTN_HEIGHT - 1.0;

        let ctx = egui::Context::default();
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
        // A couple of px of residual asymmetry (button text-row-height
        // rounding at an 8pt font) is fine; what this actually guards
        // against is the original bug, where the block sat flush
        // against the row's *top* edge with all ~10px of slack pushed
        // entirely below it (top_gap == 0).
        assert!((top_gap - bottom_gap).abs() <= 3.0, "expected the Mute/Solo block roughly centered in the row, got top_gap={top_gap} bottom_gap={bottom_gap}");
        assert!(top_gap > 1.0, "expected some slack above the block in a 38px row for a ~28-30px block, got top_gap={top_gap} (block flush against the row's top edge — the original bug)");
    }
}

#[cfg(test)]
mod track_color_coding_tests {
    use super::*;
    use crate::InstrumentKind;

    /// Regression guard for the user's own color-coding spec: only an
    /// Instrument track with a real instrument loaded gets its own
    /// name-derived hue — everything else (an empty Instrument slot, a
    /// Bus, a Samples track, an Automation track) is the same neutral
    /// grey, regardless of what it's named.
    #[test]
    fn only_a_loaded_instrument_track_gets_its_own_color() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);

        let loaded_idx = app.add_track(InstrumentKind::TriadicSynth);
        let empty_idx = app.add_empty_instrument_track();
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let sample_idx = app.add_track(InstrumentKind::Sample);
        let automation_idx = app.add_automation_track();

        assert!(track_has_own_color(&app.tracks[loaded_idx]));
        assert_ne!(track_color(&app.tracks[loaded_idx]), NEUTRAL_TRACK_COLOR);

        for idx in [empty_idx, bus_idx, sample_idx, automation_idx] {
            assert!(
                !track_has_own_color(&app.tracks[idx]),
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

    /// Two loaded Instrument tracks sharing a name still converge on the
    /// same color (unaffected by this change — `track_color` was always
    /// purely name-driven for the kinds that have one).
    #[test]
    fn two_loaded_instrument_tracks_with_the_same_name_share_a_color() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::TriadicSynth);
        let b = app.add_track(InstrumentKind::TriadicSynth);
        app.tracks[a].name = "Vital".to_string();
        app.tracks[b].name = "Vital".to_string();
        assert_eq!(track_color(&app.tracks[a]), track_color(&app.tracks[b]));
    }
}
