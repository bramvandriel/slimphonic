//! The central panel: the track list (knob/name/mute/lane rows) and its
//! ruler, the zoomable/scrollable timeline view those rows share with the
//! piano roll, drag/resize handling for placed MIDI instances, and the
//! piano-roll pop-out windows.

use eframe::egui;

use super::timeline::{
    apply_timeline_pan, apply_timeline_zoom, draw_horizontal_scrollbar, draw_playhead, draw_ruler,
    TimelineView, OVERSCROLL_BARS,
};
use super::widgets::{knob_ui, picker_popup};
use crate::app_midi::{first_instance_of, tracks_placing};
use crate::ui::KnobSize;
use crate::{
    automation, blend_color, instance_notes, instrument_viewport_id, name_color, parameters,
    piano_roll, piano_roll_viewport_id, row_frame, row_prefix_spacer, snap_beat, theme,
    truncate_label, AnyPluginInfo, AutomationClipInstance, ClipRef, DragPayload, InstrumentKind,
    InstrumentSlot, MidiClipInstance, SampleClipInstance, SampleLibraryClip, SlimphonicApp, Track,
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

/// Whether `track_kind` accepts a lane-drop of `payload`: Sample clips
/// on Sample tracks, MIDI clips on Instrument tracks, Automation clips
/// on Automation tracks. Any other drag kind is governed elsewhere and
/// reads as accepted here.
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

/// `hit_test_sample_instance` for an Automation track's lane; the
/// library is needed because an instance's length is its library
/// clip's.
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

/// `hit_test_instance_edges` for a Sample track's lane (no library
/// lookup: a `SampleClipInstance` carries its own length). Both funnel
/// into `hit_test_edges_generic`.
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

/// The shared edge/body hit-test core: each caller adapts its instance
/// list into `(id, start_beat, length)` triples first.
fn hit_test_edges_generic(
    items: impl Iterator<Item = (u64, f32, f32)>,
    view: TimelineView,
    rect: egui::Rect,
    pos: egui::Pos2,
) -> Option<InstanceHit> {
    const EDGE_PX: f32 = 6.0;
    let items: Vec<(u64, f32, f32)> = items.collect();
    // Edges first, in pixel space: the exact right edge is outside the
    // half-open `[start, start+length)` range, so gating edges behind the
    // containment check would make a resize impossible to start there.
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

/// Hit-tests `pos` against `instances` with a pixel tolerance around
/// each edge so a resize drag is easy to grab.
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

/// Local drag state for trimming an instance's edges, kept in
/// `ui.memory()` per lane: a resize never crosses tracks, so it needs
/// none of the app-wide drag machinery.
#[derive(Clone, Copy)]
struct InstanceDragState {
    instance_id: u64,
    kind: InstanceDragKind,
    orig_start_beat: f32,
    orig_trim_start: f32,
    orig_length: f32,
}

/// Pure resize math for trimming an instance's left edge: offset and
/// start move together, the end stays put. Returns
/// `(start_beat, trim_start, length)`. Extracted so it's testable
/// without a live egui pointer.
fn resize_left_result(
    state: &InstanceDragState,
    delta_beats: f32,
    grid_division: u32,
    snap_enabled: bool,
) -> (f32, f32, f32) {
    // Capped at `orig_length`: a clip shorter than one grid division
    // would otherwise hand `clamp` a min above its max, which panics.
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

/// Pure resize math for an instance's right edge. `max_length` is
/// `f32::MAX` for a looped clip, else the content length minus the
/// trim offset (the caller's lookup). Returns the new `length`.
fn resize_right_result(
    state: &InstanceDragState,
    delta_beats: f32,
    grid_division: u32,
    snap_enabled: bool,
    max_length: f32,
) -> f32 {
    // Capped at `max_length`: a sample trimmed to less than one grid
    // division would otherwise hand `clamp` a min above its max.
    let min_len = (1.0 / grid_division.max(1) as f32).min(max_length.max(0.0));
    let raw_end = state.orig_start_beat + state.orig_length + delta_beats;
    let snapped_end = snap_beat(raw_end, grid_division, snap_enabled);
    (snapped_end - state.orig_start_beat).clamp(min_len, max_length)
}

/// What `instrument_picker_ui` handed back.
enum PickedInstrument {
    Bus,
    Sample,
    Automation,
    /// A bare Instrument track named "(empty)"; the user picks a plugin
    /// from its name button afterwards.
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

/// The one instrument-picker menu: Bus/Sample quick-adds (when
/// `show_bus_and_sample`), then every discovered instrument plugin in
/// the Insts tab's order (both read `available_plugins` directly).
/// Shared by a track's "Change Instrument" submenu (`true`) and an empty
/// Instrument track's name button (`false`).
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

/// The neutral track color for anything without an instrument to be
/// colored by (Bus, Sample, Automation, an empty Instrument track);
/// matches egui's dark-theme `widgets.inactive.bg_fill`.
const NEUTRAL_TRACK_COLOR: egui::Color32 = egui::Color32::from_gray(60);

/// Whether `track` gets a real name-derived color: only an Instrument
/// track with an instrument loaded.
fn track_has_own_color(track: &Track) -> bool {
    track.kind == crate::TrackKind::Instrument && !matches!(track.slot, InstrumentSlot::Empty)
}

/// The track's color: name-derived via `color_for_name` once
/// `track_has_own_color`, else `NEUTRAL_TRACK_COLOR`. Independent of
/// which clips are placed on it.
pub(crate) fn track_color(track: &Track) -> egui::Color32 {
    if track_has_own_color(track) {
        name_color::color_for_name(&track.name)
    } else {
        NEUTRAL_TRACK_COLOR
    }
}

/// Whether this kind's row draws a real input-gain knob (Instrument
/// only) or just reserves the width. One of the small capability
/// toggles a `TrackKind` opts into on top of the shared row primitives.
fn track_shows_input_knob(kind: crate::TrackKind) -> bool {
    kind == crate::TrackKind::Instrument
}

/// Whether this kind's row draws Mute/Solo or reserves the width;
/// Automation makes no sound of its own.
fn track_shows_mute_solo(kind: crate::TrackKind) -> bool {
    kind != crate::TrackKind::Automation
}

/// The shared track-row name button every `TrackKind` renders through:
/// a `[NAME_COL_WIDTH, KNOB_SIZE]` `SelectableLabel` (not a `Button`,
/// which always paints its own chrome and left an early Automation row
/// in a permanent grey box), filled with `highlight` while `selected`.
/// What a click does is the caller's concern.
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

/// The shared right-click menu on a track's name button: Rename and
/// Remove Track everywhere, plus whatever `extra` adds (drawing its own
/// leading separator).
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

/// A track row's timeline lane: beat/bar grid, placed MIDI, sample and
/// automation instances, and the playhead.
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
    // The track's hue, dimmed, as a placed sample clip's background so
    // the border can carry the sample-name color.
    track_bg_color: egui::Color32,
    // The selected row leaves its lane background transparent so the
    // row's own selection tint (painted behind the row) shows through
    // the grid; every other row's lane is solid. By selection only,
    // never by track kind.
    lane_background_transparent: bool,
    // `Some(prefix)` (the track name's first two characters) on an
    // Instrument track: a placed MIDI clip's color is then derived from
    // prefix + clip name, so it reads as this instrument's take on the
    // melody. `None` elsewhere.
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
        // Mark each loop repeat boundary so a stretched block reads as
        // a repeated motif.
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
        // A miniature piano-roll silhouette: the notes actually playing
        // in this window (loop-tiling included), pitch mapped to this
        // clip's own range so the contour reads. Skipped on slivers.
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

    // Placed sample clips: track-hued background, sample-name border,
    // and that color lightened as the overview waveform.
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

        // The portion of the overview this instance's trim window plays,
        // cropped at the sample's natural length so a stretch past the
        // content stays visibly bare.
        if let Some(lib_clip) = lib_clip {
            let n = lib_clip.waveform_peaks.len();
            if n > 0 && lib_clip.natural_length_beats > 0.0 {
                let content_end_beats = lib_clip
                    .natural_length_beats
                    .min(inst.trim_start + inst.length_beats);
                if content_end_beats > inst.trim_start {
                    // The border hue lightened partway toward white.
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

    // Placed automation clips: an opaque name-colored box (a named
    // library item, like a MIDI clip) with a mini-preview of the curve.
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

impl SlimphonicApp {
    /// For every open piano roll, which other clips play in parallel
    /// with it (first instance of each, scanning tracks top to bottom,
    /// overlapping windows) and the beat shift into this clip's local
    /// coordinates. See `piano_roll::GhostClip`.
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

    /// Every clip with `show_piano_roll` gets its own OS window this
    /// frame. A note lights up if any track placing this clip has it
    /// sounding.
    pub(crate) fn draw_piano_roll_windows(&mut self, ctx: &egui::Context) {
        let time_sig_num = self.time_sig_num;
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
            .collect();

        // Which clip the standalone preview is playing, for its playhead.
        let preview_beat_for = self
            .clip_preview
            .as_ref()
            .map(|p| (p.clip_id, p.cursor_beat));

        let now = ctx.input(|i| i.time);
        let mut closed_ids: Vec<u64> = Vec::new();
        let mut space_pressed_for: Option<u64> = None;
        let mut ctrl_space_pressed_for: Option<u64> = None;
        let mut renames: Vec<(u64, String)> = Vec::new();
        let mut finalized_renames: Vec<(u64, String)> = Vec::new();
        // Clip-bound automation's deferred actions: `piano_roll::draw_panel`
        // borrows one `MidiClip`, so anything needing id counters or other
        // fields is collected and applied after the loop.
        let mut place_new_midi_clip_automation: Vec<(u64, piano_roll::MidiAutomationTarget, f32)> =
            Vec::new();
        let mut open_midi_automation_editor_for: Vec<u64> = Vec::new();
        let mut remove_midi_automation_instance: Vec<(u64, u64)> = Vec::new();
        let mut ensure_default_midi_clip_automation: Vec<(u64, piano_roll::MidiAutomationTarget)> =
            Vec::new();
        // Clips still in their focus-retry window; the focus command is
        // sent after the loop, once each viewport exists this frame. See
        // `MidiClip::focus_until`.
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
            // `with_active(true)`: without it a fresh piano roll window
            // didn't reliably get keyboard focus on Linux, so a Ctrl+scroll
            // right after opening read as a plain scroll.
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
                    // Which track's instrument this editor plays through; only
                    // once the clip is placed somewhere.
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
                    // `clap.note-name` labels (a drum kit's "Kick"/"Snare"),
                    // from whichever track this clip previews through; empty
                    // means the default pitch labels.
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
                    if let Some(name) = panel_result.name_finalized {
                        finalized_renames.push((midi_id, name));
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
                // Its own OS window, so the main window's Space check never
                // sees this. Space previews the clip alone; Ctrl+Space seeks
                // the song transport to its placement. Neither toggles the
                // main transport.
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
        // Applied after the loop, via the no-undo-entry path.
        for (id, name) in renames {
            self.live_rename_midi_clip(id, &name);
        }
        for (id, name) in finalized_renames {
            self.finalize_midi_clip_rename(id, &name);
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

    /// The Tracks pane. Returns the instrument viewport to focus this
    /// frame, if any; the caller sends that after the window exists. A
    /// piano roll's focus is handled by `MidiClip::focus_until` instead.
    pub(crate) fn draw_central_panel(&mut self, ctx: &egui::Context) -> Option<egui::ViewportId> {
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
        let mut focus_viewport: Option<egui::ViewportId> = None;

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(4.0);
            ui.strong("Tracks");
            ui.separator();

            // Alt disables grid snapping, read every frame so it toggles
            // live mid-drag. The window manager's own Alt+drag gesture can't
            // be suppressed from userspace; the fix is the desktop setting
            // (GNOME: `mouse-button-modifier`).
            let alt_held = ui.input(|inp| inp.modifiers.alt);
            let effective_snap = self.snap_enabled && !alt_held;

            // Ctrl+scroll zooms around the cursor, middle-drag pans; both
            // only while hovering this panel.
            let timeline_area = ui.available_rect_before_wrap();
            let beats_per_bar = self.time_sig_num as f32;
            // The song's content plus overscroll room past its end.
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
            // A click on empty lane space with a clip loaded into the cursor
            // stamps another instance there: `(track_idx, beat, library id)`,
            // deferred since placing needs `&mut self`.
            let mut place_loaded_midi_at: Option<(usize, f32, u64)> = None;
            let mut place_loaded_sample_at: Option<(usize, f32, u64)> = None;
            let mut place_loaded_automation_at: Option<(usize, f32, u64)> = None;
            let mut place_new_automation_at: Option<(usize, f32)> = None;
            let mut remove_midi_instance: Option<(usize, u64)> = None;
            let mut remove_sample_instance: Option<(usize, u64)> = None;
            let mut remove_automation_instance: Option<(usize, u64)> = None;
            let mut open_automation_editor_for: Option<u64> = None;
            // A placed sample clip was clicked: open the Sampler editor with
            // that clip forced current. `(track_idx, sample_id)`.
            let mut open_sampler_for: Option<(usize, u64)> = None;
            // Shift-click a placed instance: rename its library entry.
            // `(ClipRef, current name)`.
            let mut start_rename_clip: Option<(ClipRef, String)> = None;
            // Ctrl+drag off an instance: a duplicate is created in place and
            // that copy is dragged. Its id is predicted here so `self.dragging`
            // can reference it this frame; inserted after the loop.
            let mut duplicate_to_create: Option<(usize, u64, MidiClipInstance)> = None;
            let mut duplicate_sample_to_create: Option<(usize, u64, SampleClipInstance)> = None;
            let mut duplicate_automation_to_create: Option<(usize, u64, AutomationClipInstance)> = None;
            let mut change_instrument_action: Option<(usize, PickedInstrument)> = None;
            let mut remove_track_idx: Option<usize> = None;
            // A committed track rename, deferred: uniquifying needs `&self`.
            let mut rename_commit: Option<(usize, String)> = None;
            // A Bus's "Clear incoming connections", deferred: it mutates every
            // other track's routes.
            let mut clear_incoming_connections_for: Option<u64> = None;
            let mut reorder_target: Option<(usize, usize)> = None;
            // Set inside the row loop, applied after it: `push_app_undo` needs
            // `&mut self`.
            let mut push_undo_for_reorder = false;
            // Same deferral: Solo changes other tracks' `daw_muted`.
            let mut solo_toggled = false;
            let beats_per_bar_val = self.time_sig_num.max(1) as f32;

            // The dragged instance's length, looked up before the row loop so
            // every row can draw an accurate landing preview.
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
            // Where inside the instance it was grabbed, so the preview keeps
            // that point under the cursor.
            let dragging_grab_offset_beats: f32 = match &self.dragging {
                Some(DragPayload::MidiInstance { grab_offset_beats, .. }) => *grab_offset_beats,
                Some(DragPayload::SampleInstance { grab_offset_beats, .. }) => *grab_offset_beats,
                Some(DragPayload::AutomationInstance { grab_offset_beats, .. }) => *grab_offset_beats,
                _ => 0.0,
            };
            // Every automatable parameter for an automation track's "connect"
            // picker, computed before the row loop borrows `self.tracks`.
            // `master_effects` is `None` only without an audio engine.
            let automation_target_params: Vec<parameters::Parameter> =
                parameters::list_parameters(&self.tracks, self.audio.as_ref().map(|a| a.master_effects.as_ref()));
            // The last knob the user moved anywhere, for the dialog's "Add
            // last tweaked" shortcut; cloned out before the row loop borrows
            // `self.tracks`.
            let last_touched_target: Option<(parameters::ParameterId, String)> = self
                .last_touched_parameter
                .as_ref()
                .and_then(|t| t.id.map(|id| (id, t.display_name.clone())));

            // A draggable indicator of where the view sits in the song.
            // Reserved as a bottom panel before the scroll area so it's pinned
            // to the pane's floor rather than sitting under the last row.
            const TRACKS_SCROLLBAR_HEIGHT: f32 = 10.0;
            const TRACKS_SCROLLBAR_PADDING: f32 = 3.0;
            egui::TopBottomPanel::bottom("tracks_scrollbar_panel")
                .exact_height(TRACKS_SCROLLBAR_HEIGHT + TRACKS_SCROLLBAR_PADDING * 2.0)
                .frame(egui::Frame::none())
                .show_separator_line(false)
                .show_inside(ui, |ui| {
                    // A filled, bordered footer strip so it reads as a fixed
                    // sub-pane the list scrolls under.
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
                    // Captured inside the closure so the whole-row drop check
                    // can tell the lane apart from the prefix.
                        let mut lane_rect_for_row: Option<egui::Rect> = None;
                    // The full row is always a click target for selecting the
                    // track, registered before the row's content so the real
                    // widgets still win hit-testing; this catches the gaps.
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
                                    // Applied after the row loop: the drag
                                    // moves tracks live but undoes as one step.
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
                                // No input to trim on a Bus/Sample/Automation
                                // track: reserve the width so columns line up.
                                let (_, resp) = ui.allocate_exact_size(egui::vec2(KNOB_SIZE, KNOB_SIZE), egui::Sense::click());
                                if resp.clicked() {
                                    select_track_idx = Some(i);
                                }
                            }

                            if self.renaming_track == Some(i) {
                                // `add_sized` centers only the TextEdit's box;
                                // the text inside stays top-left unless told
                                // otherwise, so the name would jump on rename.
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
                                    if crate::is_reasonable_name(&candidate) {
                                        rename_commit = Some((i, candidate));
                                    }
                                    self.renaming_track = None;
                                } else if escape || (response.lost_focus() && !enter) {
                                    self.renaming_track = None;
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
                                        automation_target_params
                                            .iter()
                                            .find(|p| p.id == *id)
                                            .map(|p| p.display_name.clone())
                                            .unwrap_or_else(|| "(missing)".to_string())
                                    })
                                    .collect();
                                let popup_id = egui::Id::new(("automation_targets_popup", track.id));
                                let highlight = track_color(track);
                                let name_response = draw_track_name_button(ui, selected == Some(i), highlight, &truncate_label(&track.name, NAME_MAX_CHARS));
                                // As an Instrument track's name: the first click
                                // selects the track, a click on the already-selected
                                // track opens its editor -- here the targets dialog.
                                if name_response.clicked() {
                                    if selected == Some(i) {
                                        ui.memory_mut(|m| m.toggle_popup(popup_id));
                                    } else {
                                        select_track_idx = Some(i);
                                    }
                                }
                                let action = super::automation_targets_ui::draw_automation_targets_popup(
                                    ui,
                                    popup_id,
                                    &name_response,
                                    track.id,
                                    &automation_target_params,
                                    &track.automation_targets,
                                    last_touched_target.as_ref(),
                                );
                                match action {
                                    Some(super::automation_targets_ui::AutomationTargetsAction::Add(id)) => {
                                        if !track.automation_targets.contains(&id) {
                                            track.automation_targets.push(id);
                                        }
                                    }
                                    Some(super::automation_targets_ui::AutomationTargetsAction::Remove(id)) => {
                                        track.automation_targets.retain(|t| *t != id);
                                    }
                                    None => {}
                                }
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
                                name_response.on_hover_text(match target_names.as_slice() {
                                    [] => "Not connected — click to add automation targets".to_string(),
                                    names => format!("Automating:\n{}", names.join("\n")),
                                });
                            } else {
                                // Instrument, Bus and Sample share the name
                                // button; only an empty Instrument slot's
                                // highlight falls back to neutral grey.
                                let highlight = track_color(track);
                                let name_response = draw_track_name_button(ui, selected == Some(i), highlight, &truncate_label(&track.name, NAME_MAX_CHARS));
                                // An empty Instrument track's name button picks a
                                // plugin through a combo-box-style popup.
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
                                        // Bus and Sample have no user-facing editor
                                        // (a Sample track's Sampler is internal
                                        // plumbing): a click just selects.
                                    if name_response.clicked() || name_response.double_clicked() {
                                        select_track_idx = Some(i);
                                    }
                                } else if name_response.double_clicked() {
                                                // Double-click: activate and open.
                                    select_track_idx = Some(i);
                                    open_and_focus = Some(i);
                                } else if name_response.clicked() {
                                                // A single click opens the editor only
                                                // if this track is already active;
                                                // otherwise it activates it.
                                    if selected == Some(i) {
                                        open_and_focus = Some(i);
                                    } else {
                                        select_track_idx = Some(i);
                                    }
                                }
                                if is_empty_instrument {
                                    picker_popup(ui, instrument_popup_id, &name_response, 160.0, |ui| {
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
                                                    // Bus and Sample are offered here
                                                    // too: repurposing a track wholesale.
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
                                // Long-press (without dragging) to rename.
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
                                ui.allocate_ui_with_layout(egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE), egui::Layout::top_down(egui::Align::Min), |ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                // A plain `Button` floors its size at `interact_size`
                                // and pads by `button_padding`, so the stacked pair
                                // grew past `KNOB_SIZE` and broke row alignment.
                                // Zeroing both lets the requested sizes win.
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
                            // A Bus has no lane: a plain clickable placeholder.
                                let lane_size = egui::vec2(ui.available_width(), ROW_HEIGHT);
                                let (lane_rect, lane_response) = ui.allocate_exact_size(lane_size, egui::Sense::click());
                                lane_rect_for_row = Some(lane_rect);
                                ui.painter().rect_filled(lane_rect, 2.0, visuals.extreme_bg_color);
                                if lane_response.clicked() {
                                    select_track_idx = Some(i);
                                }
                                return;
                            }

                            // The full `ROW_HEIGHT`: a filled rectangle a few px
                            // short leaves a visible seam between rows.
                            let lane_size = egui::vec2(ui.available_width(), ROW_HEIGHT);
                            let (lane_rect, lane_response) = ui.allocate_exact_size(lane_size, egui::Sense::click_and_drag());
                            lane_rect_for_row = Some(lane_rect);
                            let resize_id = lane_response.id.with("instance_resize");

                            // Resize cursor near an instance's edge, hovering or
                            // mid-resize.
                            let is_sample_track = track.kind == crate::TrackKind::Sample;
                            // An Automation instance has no edge-resize gesture yet:
                            // body-drag only.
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

                            // Double-click an instance: open its clip's editor and
                            // select the track. Single click: select and "load" the
                            // clip into the cursor. Click empty space with a clip
                            // loaded: stamp another instance (the clip stays
                            // loaded). Click empty space with nothing loaded on a
                            // track with an instrument: start a new MIDI clip and
                            // open its piano roll; on an empty track, just surface
                            // the MIDI tab. A Sample track never places MIDI:
                            // clicks select, right-click removes a sample clip.
                            if track.kind == crate::TrackKind::Sample {
                                if lane_response.double_clicked() {
                                    if let Some(pos) = lane_response.interact_pointer_pos() {
                                        let beat = view.x_to_beat(lane_rect, pos.x);
                                        if let Some(instance_id) = hit_test_sample_instance(&track.sample_instances, beat) {
                                        // Open the Sampler on the clip actually
                                        // double-clicked.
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
                                        // Select and load the cursor.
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
                            // Same shape as the Sample branch above.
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
                                        // Select and load the cursor.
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
                            // Right-click an instance: remove just this placement;
                            // the library clip and other placements are untouched.
                            if track.kind != crate::TrackKind::Sample && track.kind != crate::TrackKind::Automation && lane_response.secondary_clicked() {
                                if let Some(pos) = lane_response.interact_pointer_pos() {
                                    let beat = view.x_to_beat(lane_rect, pos.x);
                                    if let Some(instance_id) = hit_test_midi_instance(&track.midi_instances, beat, &self.midi_library, beats_per_bar_val) {
                                        remove_midi_instance = Some((i, instance_id));
                                    }
                                }
                            }
                            // Drag off an instance's body: cross-track move via
                            // `self.dragging`. Drag off an edge: trim in place, tracked
                            // in `ui.memory()` and applied live.
                            if lane_response.drag_started() {
                                // Classify the drag from the press point, not
                                // `interact_pointer_pos()`: by the time `drag_started`
                                // fires the pointer has moved past the drag threshold,
                                // enough to push an edge grab outside `EDGE_PX`.
                                let press_pos = ui.input(|inp| inp.pointer.press_origin()).or_else(|| lane_response.interact_pointer_pos());
                                let resize_state = if is_automation_track {
                                    // Body-only: no edge-resize for automation yet.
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
                                                // Ctrl+drag duplicate, as for MIDI below.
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
                                            // Where inside the instance it was grabbed,
                                            // so that point stays under the cursor.
                                        let grab_offset_beats = press_pos
                                            .map(|pos| view.x_to_beat(lane_rect, pos.x))
                                            .zip(track.midi_instances.iter().find(|c| c.id == id))
                                            .map(|(press_beat, inst)| press_beat - inst.start_beat)
                                            .unwrap_or(0.0);
                                            // Ctrl+drag: leave the original and drag a
                                            // fresh copy.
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
                                // Always written, `None` included, so a body drag
                                // can't inherit stale resize state.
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
                                            // Free to stretch past the sample's length:
                                            // playback just goes silent.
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
                                                // Trimming pins the length: no more
                                                // auto-growing with the notes.
                                                        inst.length = Some(new_length);
                                                    }
                                                }
                                                InstanceDragKind::ResizeRight => {
                                            // Free to stretch: extra space plays silence.
                                                    let new_length = resize_right_result(&state, delta_beats, self.grid_division, effective_snap, f32::MAX);
                                                    if let Some(inst) = track.midi_instances.iter_mut().find(|c| c.id == state.instance_id) {
                                                // Pins the length (see ResizeLeft).
                                                        inst.length = Some(new_length);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            // Hide a dragged instance in its old spot; the landing
                            // preview under the cursor is the one shadow.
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
                            // A MIDI clip on an Instrument track derives its color
                            // from the track's name.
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
                                selected == Some(i),
                                midi_color_prefix.as_deref(),
                                &visuals,
                            );

                            let dragging_accepted_here = self.dragging.as_ref().is_some_and(|payload| track_accepts_clip_drop(track.kind, payload));
                            if dragging_accepted_here {
                                if let Some(pos) = pointer_pos {
                                    if lane_rect.contains(pos) {
                                        ui.painter().rect_stroke(lane_rect, 2.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                                    // The dragged clip's exact landing spot, computed
                                    // as `move_midi_clip` will on release.
                                        if let Some(len) = dragging_clip_len {
                                    // Keep the grab point under the cursor.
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

                    // A sample/instrument/effect drop lands anywhere on the row,
                    // not just the lane; the lane itself is handled above.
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

                    // Track reordering applies live as the drag crosses rows.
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

            // The "add track" slot sits right after the last track: no
            // border, no lane, just the button aligned with a real row's
            // name column.
                    let add_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                        ui.allocate_exact_size(egui::vec2(REORDER_HANDLE_WIDTH, KNOB_SIZE), egui::Sense::hover());
                        ui.allocate_exact_size(egui::vec2(KNOB_SIZE, KNOB_SIZE), egui::Sense::hover());

                        let response = ui.add_sized([NAME_COL_WIDTH, KNOB_SIZE], egui::Button::new("+ Add track"));
                        let popup_id = ui.make_persistent_id("add_track_popup");
                        if response.clicked() {
                            ui.memory_mut(|m| m.toggle_popup(popup_id));
                        }
                        picker_popup(ui, popup_id, &response, 160.0, |ui| {
                            // A bare "+ Instrument track"; picking a plugin is the
                            // empty track's name button's job.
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

            // Still a full-row drop target; only the static border went.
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
                    // A Sample track gets a new placed clip at the drop position,
                    // or replaces an existing clip's content if dropped on one.
                    Some(DragPayload::Wav(path)) => {
                        if let Some(track) = self.tracks.get(idx).filter(|t| t.kind == crate::TrackKind::Sample) {
                            let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x)).unwrap_or(0.0);
                            if let Some(instance_id) = hit_test_sample_instance(&track.sample_instances, beat) {
                                self.replace_sample_instance_content(idx, instance_id, &path);
                            } else {
                                let snapped = snap_beat(beat.max(0.0), self.grid_division, effective_snap);
                        // A dropped clip loads the cursor, same as clicking one.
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
                // An instrument plugin becomes the track's instrument; an
                // effect selects the track and appends to its chain.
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
                // A routing connection only means anything on a mixer dot.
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
                // No track here yet to receive a clip.
                    Some(DragPayload::MidiInstance { .. }) => {}
                    Some(DragPayload::SampleInstance { .. }) => {}
                    Some(DragPayload::AutomationInstance { .. }) => {}
                    Some(DragPayload::MidiFromLibrary(_)) => {}
                    Some(DragPayload::AutomationFromLibrary(_)) => {}
                // An instrument plugin creates a new track.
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
            // Never produced by `instrument_picker_ui`; a no-op rather than
            // `unreachable!()` so a future mis-wiring can't crash the app.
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
            // Never assigned directly: two rows reading the same name after
            // a rename looked exactly like "an extra track got created".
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
            // Track the dragged row from its new spot.
                self.dragging = Some(DragPayload::TrackReorder { from_idx: to });
                ctx.request_repaint();
            }
            if let Some((idx, sample_id)) = open_sampler_for {
                self.set_sample_editor_target(idx, sample_id);
            }
            if let Some(idx) = open_and_focus {
            // Opening a synth leaves the Tracks pane: drop the clip cursor.
                self.loaded_clip = None;
                self.select_track(idx);
                let now = self.ui_time;
                for (j, c) in self.tracks.iter_mut().enumerate() {
                    let want_open = j == idx && !matches!(c.slot, InstrumentSlot::Empty);
                    if want_open {
                        c.show_editor = true;
                    } else if c.show_editor {
                    // Only one instrument editor at a time; a hide, not a
                    // destroy, since switching back is ordinary.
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
        // Stamp another instance of the loaded clip, snapped; the clip
        // stays loaded.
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
        // A new automation clip, placed and opened (bar-floored, like
        // `place_new_midi_at`).
            if let Some((idx, beat)) = place_new_automation_at {
                let bar_start = self.floor_to_bar(beat);
                self.add_automation_clip_at(idx, bar_start);
            }
            if let Some(midi_id) = open_piano_roll_for {
            // Opening a piano roll leaves the Tracks pane.
                self.loaded_clip = None;
                self.hide_all_instrument_editors();
            // Only one piano roll at a time; a never-touched empty clip is
            // discarded on close.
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
            // Only one auto-focused editor at a time; other editors are left
            // as they were.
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

    /// The floating rename dialog for `renaming_clip` (shift-click on a
    /// placed instance). A floating window because a lane instance has no
    /// fixed on-screen slot and the rename is a library-level operation.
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
                    // Select-all so typing replaces the current name.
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

/// Regression coverage for lane instance interactions (position/grow/
/// shrink via drag), added alongside the bugs they caught.
#[cfg(test)]
mod midi_instance_drag_tests {
    use super::*;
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
            start_beat,
            trim_start: 0.0,
            length,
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

    // effective_length: grow while adding notes, stop the instant the
    // user shortens it.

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

    // resize_left_result / resize_right_result: the pure arithmetic.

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
        // Dragging past an un-looped clip's content must clamp, not
        // silently do nothing.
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
        // A real crash: a sample trimmed from the left until its remaining
        // content was shorter than one grid division panicked in `clamp`.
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
        // Dragging left past the clip's beat 0 clamps trim_start at 0.
        let (new_start, new_trim_start, _) = resize_left_result(&state, -10.0, 2, true);
        assert_eq!(new_trim_start, 0.0);
        assert_eq!(new_start, 1.0);
    }
}

#[cfg(test)]
mod mute_solo_vertical_centering_tests {
    use super::*;

    /// The Mute/Solo block used to sit in `ui.scope`, which paints
    /// top-anchored in the full row height; this checks it ends up
    /// centered in a 38px row.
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
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);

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

    /// Two loaded Instrument tracks sharing a name share a color.
    #[test]
    fn two_loaded_instrument_tracks_with_the_same_name_share_a_color() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::TriadicSynth);
        let b = app.add_track(InstrumentKind::TriadicSynth);
        app.tracks[a].name = "Vital".to_string();
        app.tracks[b].name = "Vital".to_string();
        assert_eq!(track_color(&app.tracks[a]), track_color(&app.tracks[b]));
    }
}
