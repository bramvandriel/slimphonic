//! The central panel: the track list (knob/name/mute/lane rows) and its
//! ruler, the zoomable/scrollable timeline view those rows share with the
//! piano roll, drag/resize handling for placed MIDI instances, and the
//! piano-roll pop-out windows.

use eframe::egui;

use super::audio_input_ui::{self, InputDialogAction};
use super::timeline::{
    apply_timeline_pan, apply_timeline_zoom, draw_horizontal_scrollbar, draw_playhead, draw_ruler,
    TimelineView, OVERSCROLL_BARS,
};
use super::widgets::{daw_toggle_button, knob_ui, picker_popup, vu_knob_ui};
use crate::app_midi::{first_instance_of, tracks_placing};
use crate::audio_input::{InputChannels, InputSource};
use crate::clip_placement::{apply_resize, InstanceDragKind, InstanceDragState, PlacedClip};
use crate::ui::KnobSize;
use crate::{
    automation, blend_color, instance_notes, instrument_viewport_id, metering, name_color,
    parameters, piano_roll, piano_roll_viewport_id, row_frame, row_prefix_spacer, snap_beat,
    take_writer, theme, truncate_label, AnyPluginInfo, ArmState, AutomationClipInstance, ClipKind,
    ClipRef, DragPayload, InstrumentKind, InstrumentSlot, MidiClipInstance, SampleClipInstance,
    SampleLibraryClip, SlimphonicApp, Track, KNOB_SIZE, LONG_PRESS_SECONDS, MUTE_COL_WIDTH,
    NAME_COL_WIDTH, NAME_MAX_CHARS, REORDER_HANDLE_WIDTH, ROW_GAP, ROW_HEIGHT, RULER_HEIGHT,
};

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

/// Whether `track_kind` accepts a lane-drop of `payload`: Sample clips
/// on Sample or Recording tracks, MIDI clips on Instrument tracks,
/// Automation clips on Automation tracks. Any other drag kind is
/// governed elsewhere and reads as accepted here.
fn track_accepts_clip_drop(track_kind: crate::TrackKind, payload: &DragPayload) -> bool {
    match payload {
        DragPayload::Instance {
            kind: ClipKind::Midi,
            ..
        }
        | DragPayload::MidiFromLibrary(_) => track_kind == crate::TrackKind::Instrument,
        DragPayload::Instance {
            kind: ClipKind::Sample,
            ..
        } => track_kind.supports_sample_clips(),
        DragPayload::Instance {
            kind: ClipKind::Automation,
            ..
        }
        | DragPayload::AutomationFromLibrary(_) => track_kind == crate::TrackKind::Automation,
        _ => true,
    }
}

/// What part of an instance the pointer landed on — decides whether a
/// drag moves the whole instance or trims one of its edges.
#[derive(Debug)]
enum InstanceHit {
    Body(u64),
    LeftEdge(u64),
    RightEdge(u64),
}

/// Hit-tests `pos` against `instances` of any kind with a pixel
/// tolerance around each edge so a resize drag is easy to grab.
fn hit_test_edges<T: PlacedClip>(
    instances: &[T],
    natural_length: impl Fn(&T) -> f32,
    view: TimelineView,
    rect: egui::Rect,
    pos: egui::Pos2,
) -> Option<InstanceHit> {
    const EDGE_PX: f32 = 6.0;
    // Reversed for the same reason as `hit_test_body`: the instance drawn
    // on top (last in the list) wins an overlap.
    let items: Vec<(u64, f32, f32)> = instances
        .iter()
        .rev()
        .map(|inst| {
            let p = inst.placement();
            (
                inst.id(),
                p.start_beat,
                p.effective_length(natural_length(inst)),
            )
        })
        .collect();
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

/// What a press on a lane starts: a body drag (with where inside the
/// instance it was grabbed, so that point stays under the cursor) or an
/// edge resize captured as `InstanceDragState`. Shared by every kind.
#[derive(Debug)]
enum PressAction {
    Body { id: u64, grab_offset_beats: f32 },
    Resize(InstanceDragState),
}

fn classify_press<T: PlacedClip>(
    instances: &[T],
    natural_length: impl Fn(&T) -> f32,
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
    };
    let inst = instances.iter().find(|c| c.id() == id)?;
    Some(PressAction::Resize(InstanceDragState::begin(
        inst,
        kind,
        natural_length(inst),
    )))
}

/// What `instrument_picker_ui` handed back.
enum PickedInstrument {
    Bus,
    Sample,
    Recording,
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

/// The one instrument-picker menu: Bus/Sample/Recording quick-adds (when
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
        if ui.button(InstrumentKind::Recording.label()).clicked() {
            on_pick(PickedInstrument::Recording);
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

/// Whether `track` gets a real name-derived color: an Instrument track
/// with an instrument loaded, or a Recording track with a connected
/// input (its name carries the input's own name, so the color follows
/// it the same way).
fn track_has_own_color(track: &Track) -> bool {
    (track.kind == crate::TrackKind::Instrument && !matches!(track.slot, InstrumentSlot::Empty))
        || (track.kind == crate::TrackKind::Recording && track.audio_input.is_some())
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

/// Whether `track`'s row draws a real input-gain knob or just reserves
/// the width: every Instrument track, or a Recording track with a
/// connected input (the same knob then doubles as its input-level trim,
/// drawn with a VU disc behind it, see the call site). One of the small
/// capability toggles a `TrackKind` opts into on top of the shared row
/// primitives.
fn track_shows_input_knob(track: &Track) -> bool {
    track.kind == crate::TrackKind::Instrument
        || (track.kind == crate::TrackKind::Recording && track.audio_input.is_some())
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

/// The outcome of a "select, or select-then-open, or double-click-to-
/// open-directly" gesture: a click on an unselected object selects it;
/// a click on an already-selected object opens it; a double-click opens
/// it directly regardless of prior selection. Shared by every track-
/// name button and an effect slot (`plans/done/20260923.
/// SelectThenOpenPattern.md`) -- previously four independent copies of
/// the same `if/else` across the four track kinds.
pub(crate) enum SelectOpen {
    None,
    Select,
    Open,
}

pub(crate) fn select_or_open(response: &egui::Response, already_selected: bool) -> SelectOpen {
    if response.double_clicked() {
        SelectOpen::Open
    } else if response.clicked() {
        if already_selected {
            SelectOpen::Open
        } else {
            SelectOpen::Select
        }
    } else {
        SelectOpen::None
    }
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
/// (plus `trim_start`/`window_length`), never a fixed constant like
/// `ROW_HEIGHT`, so this maps just as correctly onto a tall rect (the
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
    Some(egui::Rect::from_min_max(
        egui::pos2(x0, lane_rect.top() + 2.0),
        egui::pos2(x1, lane_rect.bottom() - 1.0),
    ))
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
    snap_step: Option<u32>,
) -> AutomationDoubleClickOutcome {
    let beat_to_x = |t: f32| map.beat_to_x(t);
    let value_to_y = |v: f32| map.value_to_y(v);
    if super::automation_ui::should_add_point_on_double_click(clip, &beat_to_x, &value_to_y, pos) {
        let time_beats = super::automation_ui::snap_time(map.x_to_beat(pos.x), snap_step);
        let value = super::automation_ui::snap_value(map.y_to_value(pos.y), snap_step.is_some());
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

/// Draws every placed automation instance in `automation_instances` into
/// `rect`: the dashed "held value" carry-over line between clips (see
/// `automation::evaluate_track`), then each instance's own dimmed,
/// name-colored box, precise curve (`automation_ui::segment_screen_
/// points`, not an approximation) and hover-only point dots. Shared
/// verbatim between a Tracks-pane row's own lane (`draw_lane`, below)
/// and the piano roll's clip-bound automation lane (`piano_roll.rs`'s
/// `draw_panel`) -- both call this with their own `rect`/`view`, which is
/// all the geometry this needs (`AutomationLaneMap`'s own doc comment
/// explains why that's enough to make it height-agnostic).
pub(crate) fn draw_automation_instances(
    painter: &egui::Painter,
    view: TimelineView,
    rect: egui::Rect,
    automation_instances: &[AutomationClipInstance],
    automation_library: &[automation::AutomationLibraryClip],
    pointer_pos: Option<egui::Pos2>,
) {
    // Between clips, and after the last one, an Automation track holds
    // the value the preceding clip ended on (see
    // `automation::evaluate_track`): shown as a thin dotted line in that
    // clip's color from its end to the next clip's start (or the lane's
    // right edge), at the held value's height. Clipped to the lane, so it
    // stays visible with the clip itself scrolled out of view.
    {
        let mut spans: Vec<(f32, f32, f32, egui::Color32)> = automation_instances
            .iter()
            .filter_map(|inst| {
                let clip = automation_library.iter().find(|c| c.id == inst.clip_id)?;
                let length = inst.effective_length(automation_library);
                let held = automation::evaluate_curve(&clip.points, inst.trim_start + length)?;
                Some((
                    inst.start_beat,
                    inst.start_beat + length,
                    held,
                    name_color::color_for_name(&clip.name),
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
        let fill = name_color::color_for_name(&clip.name);
        // Same treatment as a placed sample clip's own background
        // (`sample_instances` above): the *fill* dimmed/translucent, the
        // border stroke left at full strength for contrast.
        painter.rect_filled(clip_rect, 2.0, fill.gamma_multiply(0.35));
        painter.rect_stroke(clip_rect, 2.0, egui::Stroke::new(1.5_f32, fill));
        if clip_rect.width() > 6.0 {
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
            let map = AutomationLaneMap::new(
                clip_rect,
                inst.trim_start,
                inst.effective_length(automation_library),
            );
            let beat_to_x = |t: f32| map.beat_to_x(t);
            let value_to_y = |v: f32| map.value_to_y(v);
            let preview_color = theme::palette().waveform_selected;
            let clipped = painter.with_clip_rect(clip_rect);
            for w in clip.points.windows(2) {
                let pts = super::automation_ui::segment_screen_points(
                    &w[0],
                    &w[1],
                    &beat_to_x,
                    &value_to_y,
                );
                clipped.add(egui::Shape::line(
                    pts,
                    egui::Stroke::new(1.0_f32, preview_color),
                ));
            }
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
                    &clip.points,
                    &beat_to_x,
                    &value_to_y,
                    p,
                    super::automation_ui::LANE_POINT_HIT_RADIUS,
                )
                .or_else(|| {
                    super::automation_ui::end_point_near(
                        &clip.points,
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(p),
                    )
                })
            });
            for (idx, point) in clip.points.iter().enumerate() {
                let is_interior = idx != 0 && idx + 1 != clip.points.len();
                if is_interior && !hovering {
                    continue;
                }
                let center = egui::pos2(beat_to_x(point.time_beats), value_to_y(point.value));
                let radius = if hovered_point_id == Some(point.id) {
                    3.0
                } else {
                    1.5
                };
                clipped.circle_filled(center, radius, preview_color);
            }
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
    // Current pointer position, screen space, so an automation instance's
    // interior dots can show only while actually hovered (Part B's hover
    // affordance) without this read-only rendering function needing an
    // interactive `egui::Response` of its own.
    pointer_pos: Option<egui::Pos2>,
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
        let x1 = view.beat_to_x(rect, inst.start_beat + inst.length_beats(sample_library));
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
        // content stays visibly bare. `None` until the background worker
        // (`waveform_overview.rs`) has an answer -- the clip still draws
        // its box, border and name meanwhile.
        if let Some(lib_clip) = lib_clip {
            if let Some(overview) = &lib_clip.overview {
                if !overview.buckets.is_empty() && lib_clip.natural_length_beats > 0.0 {
                    let content_end_beats = lib_clip
                        .natural_length_beats
                        .min(inst.trim_start + inst.length_beats(sample_library));
                    if content_end_beats > inst.trim_start {
                        let wave_color = name_color::lighten_toward_white(border, 0.55);
                        // The overview's own real duration vs. the library
                        // clip's beats gives seconds-per-beat without
                        // needing the current tempo at all -- both sides
                        // of the ratio were captured together, whatever
                        // the tempo was at the time (see `app_samples::
                        // duration_beats_from_overview`).
                        let total_secs =
                            overview.buckets.len() as f32 / overview.buckets_per_second.max(0.0001);
                        let secs_per_beat = total_secs / lib_clip.natural_length_beats;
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

    draw_automation_instances(
        &painter,
        view,
        rect,
        automation_instances,
        automation_library,
        pointer_pos,
    );

    draw_playhead(&painter, rect, playhead_beats, view, playing);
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
            let y_top = mid_y - bucket[1].clamp(-1.0, 1.0) * half_h;
            let y_bot = mid_y - bucket[0].clamp(-1.0, 1.0) * half_h;
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x0, y_top.min(y_bot)),
                    egui::pos2(x1, y_top.max(y_bot).max(y_top.min(y_bot) + 0.5)),
                ),
                0.0,
                color,
            );
        } else {
            let l = bucket[1].max(bucket[0].abs()).clamp(0.0, 1.0);
            let r = bucket[3].max(bucket[2].abs()).clamp(0.0, 1.0);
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
                clip.open_editor(now);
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
            // A lane-driven edit to a library automation clip's own point
            // list (insert/move/delete), deferred like every other lane
            // mutation here: the actual mutation needs `push_app_undo`,
            // which needs the whole `&mut self` (`StyleGuideAndTips.md`
            // section 16).
            let mut automation_point_edit: Option<AutomationPointEdit> = None;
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
            // The input dialog's/arm menu's own deferred actions --
            // `app_inputs.rs`'s connect/disconnect/arm calls need `&mut
            // self` in full (undo, spawning the connect worker).
            let mut connect_input_action: Option<(usize, InputSource, String, InputChannels)> =
                None;
            let mut disconnect_input_for: Option<usize> = None;
            let mut set_arm_action: Option<(usize, ArmState)> = None;
            let mut record_now_for: Option<usize> = None;
            // A method call (unlike a plain field write) always needs the
            // whole `&mut self`, which conflicts with the live
            // `self.tracks.iter_mut()` borrow below -- deferred like
            // everything else here.
            let mut refresh_sources_requested = false;
            let mut reorder_target: Option<(usize, usize)> = None;
            // Set inside the row loop, applied after it: `push_app_undo` needs
            // `&mut self`.
            let mut push_undo_for_reorder = false;
            // Same deferral: exclusive solo needs every other track's
            // `solo`/`daw_muted`, not just this row's own `&mut Track`.
            let mut solo_clicked_idx: Option<usize> = None;
            let beats_per_bar_val = self.time_sig_num.max(1) as f32;

            // The dragged instance's length, looked up before the row loop so
            // every row can draw an accurate landing preview.
            let dragging_clip_len: Option<f32> = match &self.dragging {
                Some(DragPayload::Instance { kind: ClipKind::Midi, source_track_idx, instance_id, .. }) => self
                    .tracks
                    .get(*source_track_idx)
                    .and_then(|c| c.midi_instances.iter().find(|inst| inst.id == *instance_id))
                    .map(|inst| inst.effective_length(&self.midi_library, beats_per_bar_val)),
                Some(DragPayload::MidiFromLibrary(midi_id)) => self.midi_library.iter().find(|c| c.id == *midi_id).map(|c| c.length_beats(beats_per_bar_val)),
                Some(DragPayload::Instance { kind: ClipKind::Sample, source_track_idx, instance_id, .. }) => {
                    self.tracks.get(*source_track_idx).and_then(|c| c.sample_instances.iter().find(|inst| inst.id == *instance_id)).map(|inst| inst.length_beats(&self.sample_library))
                }
                Some(DragPayload::Instance { kind: ClipKind::Automation, source_track_idx, instance_id, .. }) => self
                    .tracks
                    .get(*source_track_idx)
                    .and_then(|c| c.automation_instances.iter().find(|inst| inst.id == *instance_id))
                    .map(|inst| inst.effective_length(&self.automation_library)),
                Some(DragPayload::AutomationFromLibrary(clip_id)) => self.automation_library.iter().find(|c| c.id == *clip_id).map(|c| c.length_beats),
                _ => None,
            };
            // Where inside the instance it was grabbed, so the preview keeps
            // that point under the cursor.
            let dragging_grab_offset_beats: f32 = match &self.dragging {
                Some(DragPayload::Instance { grab_offset_beats, .. }) => *grab_offset_beats,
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
                    let bound_input_picks = audio_input_ui::bound_picks(&self.tracks);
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
                        let armed_not_recording = track
                            .audio_input
                            .as_ref()
                            .is_some_and(|b| b.arm != ArmState::Off)
                            && !self.active_takes.contains_key(&track.id);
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
                            let period_beats =
                                armed_pulse_period_beats(self.recording, self.playing, beats_per_bar_val);
                            let fraction = armed_pulse_fraction(
                                self.playing,
                                self.playhead_beats,
                                self.ui_time,
                                self.tempo_bpm,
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
                        } else if selected == Some(i) {
                            ui.painter().rect_filled(bg_rect, 0.0, regular_tint);
                        }
                        let row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                            let (handle_rect, handle_response) =
                                ui.allocate_exact_size(egui::vec2(REORDER_HANDLE_WIDTH, KNOB_SIZE), egui::Sense::click_and_drag());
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
                                push_undo_for_reorder = true;
                                self.dragging = Some(DragPayload::TrackReorder { from_idx: i });
                            }
                            if handle_response.clicked() {
                                select_track_idx = Some(i);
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
                                        let held_db =
                                            track.input_vu_peak_hold.update(
                                                metering::dbfs_peak(&[peak]),
                                                ui.input(|inp| inp.stable_dt),
                                            );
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
                                    None => knob_ui(ui, egui::Id::new(("track_vol", i)), &mut track.input_volume, 0.0, crate::VOLUME_MAX, KnobSize::L, crate::DEFAULT_VOLUME, crate::ui::HOST_PERCENT_FORMAT, None, None),
                                };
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
                                // Same select-then-open shape as every other
                                // track kind's name button, via the shared
                                // `select_or_open` helper -- a double-click
                                // always lands the popup open (never toggles
                                // it closed), a click-again-once-selected
                                // toggles it, same as before.
                                match select_or_open(&name_response, selected == Some(i)) {
                                    SelectOpen::Open => {
                                        select_track_idx = Some(i);
                                        if name_response.double_clicked() {
                                            ui.memory_mut(|m| m.open_popup(popup_id));
                                        } else {
                                            ui.memory_mut(|m| m.toggle_popup(popup_id));
                                        }
                                    }
                                    SelectOpen::Select => select_track_idx = Some(i),
                                    SelectOpen::None => {}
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
                                let name_response = draw_track_name_button(ui, selected == Some(i), highlight, &truncate_label(&track.name, NAME_MAX_CHARS));
                                let input_popup_id = egui::Id::new(("input_dialog_popup", track.id));
                                // Same select-then-open shape as every other
                                // track kind's name button, via the shared
                                // `select_or_open` helper.
                                match select_or_open(&name_response, selected == Some(i)) {
                                    SelectOpen::Open => {
                                        select_track_idx = Some(i);
                                        refresh_sources_requested = true;
                                        if name_response.double_clicked() {
                                            ui.memory_mut(|m| m.open_popup(input_popup_id));
                                        } else {
                                            ui.memory_mut(|m| m.toggle_popup(input_popup_id));
                                        }
                                    }
                                    SelectOpen::Select => select_track_idx = Some(i),
                                    SelectOpen::None => {}
                                }
                                let action = audio_input_ui::draw_input_dialog_popup(
                                    ui,
                                    input_popup_id,
                                    &name_response,
                                    &self.input_sources,
                                    track.id,
                                    track.audio_input.as_ref(),
                                    &bound_input_picks,
                                );
                                match action {
                                    Some(InputDialogAction::Connect { source, channel_label, channels }) => {
                                        connect_input_action = Some((i, source, channel_label, channels));
                                    }
                                    Some(InputDialogAction::Disconnect) => {
                                        disconnect_input_for = Some(i);
                                    }
                                    Some(InputDialogAction::SetArm(arm)) => {
                                        set_arm_action = Some((i, arm));
                                    }
                                    Some(InputDialogAction::RecordNow) => {
                                        record_now_for = Some(i);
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
                                    // Arm-mode/Record now moved to the left-click
                                    // input dialog's own "Arm for recording"
                                    // column -- no extra options here anymore.
                                    |_ui| {},
                                );
                                let name_response = name_response.on_hover_text(match &track.audio_input {
                                    Some(binding) => {
                                        let underruns =
                                            track.track.input_capture().map(|c| c.underruns()).unwrap_or(0);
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
                            } else {
                                // Instrument and Bus share the name button;
                                // only an empty Instrument slot's highlight
                                // falls back to neutral grey.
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
                                        // Bus has no user-facing editor: a
                                        // click just selects.
                                    if name_response.clicked() || name_response.double_clicked() {
                                        select_track_idx = Some(i);
                                    }
                                } else {
                                    // The reference select-then-open shape
                                    // every other track kind's name button
                                    // now also goes through.
                                    match select_or_open(&name_response, selected == Some(i)) {
                                        SelectOpen::Open => {
                                            select_track_idx = Some(i);
                                            open_and_focus = Some(i);
                                        }
                                        SelectOpen::Select => select_track_idx = Some(i),
                                        SelectOpen::None => {}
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
                                            select_track_idx = Some(i);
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
                                            solo_clicked_idx = Some(i);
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
                            // mid-resize. True for a Sample or Recording
                            // track alike -- both place and interact with
                            // sample clips on their lane identically.
                            let is_sample_track = track.kind.supports_sample_clips();
                            // An Automation instance has no edge-resize gesture yet:
                            // body-drag only.
                            let is_automation_track = track.kind == crate::TrackKind::Automation;
                            let resizing_now = !is_automation_track && lane_response.dragged_by(egui::PointerButton::Primary) && ui.memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id)).flatten().is_some();
                            let near_edge = resizing_now
                                || (lane_response
                                        .hover_pos()
                                        .map(|pos| {
                                            let hit = if is_automation_track {
                                                hit_test_edges(&track.automation_instances, |inst| inst.effective_length(&self.automation_library), view, lane_rect, pos)
                                            } else if is_sample_track {
                                                hit_test_edges(&track.sample_instances, |inst| inst.length_beats(&self.sample_library), view, lane_rect, pos)
                                            } else {
                                                hit_test_edges(&track.midi_instances, |inst| inst.effective_length(&self.midi_library, beats_per_bar_val), view, lane_rect, pos)
                                            };
                                            matches!(hit, Some(InstanceHit::LeftEdge(_)) | Some(InstanceHit::RightEdge(_)))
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
                                    if let Some((_, clip, map)) = automation_instance_at(view, lane_rect, &track.automation_instances, &self.automation_library, pos) {
                                        let beat_to_x = |t: f32| map.beat_to_x(t);
                                        let value_to_y = |v: f32| map.value_to_y(v);
                                        let near_point = super::automation_ui::interior_point_near(&clip.points, &beat_to_x, &value_to_y, pos, super::automation_ui::LANE_POINT_HIT_RADIUS).is_some()
                                            || super::automation_ui::end_point_near(&clip.points, map.window(), &beat_to_x, &value_to_y, Some(pos)).is_some();
                                        let near_curve = !near_point && super::automation_ui::curve_distance(clip, &beat_to_x, &value_to_y, pos) <= super::automation_ui::LANE_LINE_HIT_DISTANCE;
                                        if near_point || (near_curve && !near_edge) {
                                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                    }
                                }
                            }

                            // Double-click an instance: open its clip's editor and
                            // select the track. Single click: select and "load" the
                            // clip into the cursor. Click empty space with a clip
                            // loaded: stamp another instance (the clip stays
                            // loaded). Click empty space with nothing loaded on a
                            // track with an instrument: start a new MIDI clip and
                            // open its piano roll; on an empty track, just surface
                            // the MIDI tab. A Sample or Recording track never
                            // places MIDI: clicks select, right-click removes
                            // a sample clip.
                            if is_sample_track {
                                if lane_response.double_clicked() {
                                    if let Some(pos) = lane_response.interact_pointer_pos() {
                                        let beat = view.x_to_beat(lane_rect, pos.x);
                                        if let Some(instance_id) = hit_test_body(&track.sample_instances, beat, |inst: &SampleClipInstance| inst.length_beats(&self.sample_library)) {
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
                                    let hit = lane_response.interact_pointer_pos().and_then(|pos| hit_test_body(&track.sample_instances, view.x_to_beat(lane_rect, pos.x), |inst: &SampleClipInstance| inst.length_beats(&self.sample_library)));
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
                                        if let Some(instance_id) = hit_test_body(&track.sample_instances, beat, |inst: &SampleClipInstance| inst.length_beats(&self.sample_library)) {
                                            remove_sample_instance = Some((i, instance_id));
                                        }
                                    }
                                }
                            } else if track.kind == crate::TrackKind::Automation {
                            // Same shape as the Sample branch above, plus the
                            // point-editing gestures Part B adds: double-click
                            // adds a point when near the curve and off every
                            // point, otherwise (including landing on a point)
                            // opens the editor exactly as before.
                                if lane_response.double_clicked() {
                                    if let Some(pos) = lane_response.interact_pointer_pos() {
                                        if let Some((inst, clip, map)) = automation_instance_at(view, lane_rect, &track.automation_instances, &self.automation_library, pos) {
                                            let snap_step = effective_snap.then(|| self.grid_division.max(1));
                                            match classify_automation_double_click(clip, &map, pos, snap_step) {
                                                AutomationDoubleClickOutcome::AddPoint { time_beats, value } => {
                                                    automation_point_edit = Some(AutomationPointEdit::Insert { clip_id: inst.clip_id, time_beats, value });
                                                }
                                                AutomationDoubleClickOutcome::OpenEditor => {
                                                    open_automation_editor_for = Some(inst.clip_id);
                                                }
                                            }
                                            select_track_idx = Some(i);
                                        } else {
                                        // Empty space, double-clicked: start a
                                        // brand new automation clip right away.
                                        // A single click here only selects
                                        // (below) -- a plain click on empty
                                        // lane space must never spontaneously
                                        // create content.
                                            let beat = view.x_to_beat(lane_rect, pos.x);
                                            place_new_automation_at = Some((i, beat.max(0.0)));
                                            select_track_idx = Some(i);
                                        }
                                    }
                                } else if lane_response.clicked() {
                                    let shift_clicked = ui.input(|inp| inp.modifiers.shift);
                                    let hit = lane_response.interact_pointer_pos().and_then(|pos| hit_test_body(&track.automation_instances, view.x_to_beat(lane_rect, pos.x), |inst: &AutomationClipInstance| inst.effective_length(&self.automation_library)));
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
                                        // Empty space, single click: only
                                        // "stamp" a clip that's already loaded
                                        // on the cursor (a deliberate exception
                                        // -- see
                                        // plans/20260923.ClickVsDoubleClick.md).
                                        // Spontaneously creating new content
                                        // here is the double-click branch's
                                        // job now.
                                        (false, None) => {
                                            if let (Some(ClipRef::Automation(clip_id)), Some(pos)) = (self.loaded_clip, lane_response.interact_pointer_pos()) {
                                                let beat = view.x_to_beat(lane_rect, pos.x);
                                                place_loaded_automation_at = Some((i, beat, clip_id));
                                            }
                                            select_track_idx = Some(i);
                                        }
                                        (true, None) => select_track_idx = Some(i),
                                    }
                                }
                                if lane_response.secondary_clicked() {
                                    if let Some(pos) = lane_response.interact_pointer_pos() {
                                        let beat = view.x_to_beat(lane_rect, pos.x);
                                        // An interior point under the click deletes
                                        // just that point; otherwise the existing
                                        // meaning (remove the whole placement).
                                        let point_hit = automation_instance_at(view, lane_rect, &track.automation_instances, &self.automation_library, pos).and_then(|(inst, clip, map)| {
                                            let beat_to_x = |t: f32| map.beat_to_x(t);
                                            let value_to_y = |v: f32| map.value_to_y(v);
                                            super::automation_ui::interior_point_near(&clip.points, &beat_to_x, &value_to_y, pos, super::automation_ui::LANE_POINT_HIT_RADIUS)
                                                .map(|point_id| (inst.clip_id, point_id))
                                        });
                                        if let Some((clip_id, point_id)) = point_hit {
                                            automation_point_edit = Some(AutomationPointEdit::Delete { clip_id, point_id });
                                        } else if let Some(instance_id) = hit_test_body(&track.automation_instances, beat, |inst: &AutomationClipInstance| inst.effective_length(&self.automation_library)) {
                                            remove_automation_instance = Some((i, instance_id));
                                        }
                                    }
                                }
                            } else if lane_response.double_clicked() {
                                if let Some(pos) = lane_response.interact_pointer_pos() {
                                    let beat = view.x_to_beat(lane_rect, pos.x);
                                    match hit_test_body(&track.midi_instances, beat, |inst: &MidiClipInstance| inst.effective_length(&self.midi_library, beats_per_bar_val)) {
                                        Some(instance_id) => {
                                            if let Some(inst) = track.midi_instances.iter().find(|c| c.id == instance_id) {
                                                open_piano_roll_for = Some(inst.midi_id);
                                            }
                                            select_track_idx = Some(i);
                                        }
                                        // Empty space, double-clicked: start a
                                        // brand new MIDI clip and open its piano
                                        // roll right away. A single click here
                                        // only selects (below) -- a plain click
                                        // on empty lane space must never
                                        // spontaneously create content.
                                        None if !matches!(track.slot, InstrumentSlot::Empty) => {
                                            place_new_midi_at = Some((i, beat));
                                            select_track_idx = Some(i);
                                        }
                                        None => {}
                                    }
                                }
                            } else if lane_response.clicked() {
                                if let Some(pos) = lane_response.interact_pointer_pos() {
                                    let beat = view.x_to_beat(lane_rect, pos.x);
                                    let shift_clicked = ui.input(|inp| inp.modifiers.shift);
                                    match hit_test_body(&track.midi_instances, beat, |inst: &MidiClipInstance| inst.effective_length(&self.midi_library, beats_per_bar_val)) {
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
                                        // Empty space, single click: only "stamp"
                                        // a clip that's already loaded on the
                                        // cursor (a deliberate exception -- see
                                        // plans/20260923.ClickVsDoubleClick.md).
                                        // Spontaneously creating new content here
                                        // is the double-click branch's job now.
                                        None if !matches!(track.slot, InstrumentSlot::Empty) => {
                                            if let Some(ClipRef::Midi(midi_id)) = self.loaded_clip {
                                                place_loaded_midi_at = Some((i, beat, midi_id));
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
                            if !is_sample_track && track.kind != crate::TrackKind::Automation && lane_response.secondary_clicked() {
                                if let Some(pos) = lane_response.interact_pointer_pos() {
                                    let beat = view.x_to_beat(lane_rect, pos.x);
                                    if let Some(instance_id) = hit_test_body(&track.midi_instances, beat, |inst: &MidiClipInstance| inst.effective_length(&self.midi_library, beats_per_bar_val)) {
                                        remove_midi_instance = Some((i, instance_id));
                                    }
                                }
                            }
                            // Drag off an instance's body: cross-track move via
                            // `self.dragging`. Drag off an edge: trim in place, tracked
                            // in `ui.memory()` and applied live. On an Automation
                            // lane, an interior point under the press wins first
                            // (gesture priority 1 of 3, `plans/20260919.
                            // WaveformLodAndInlineAutomation.md` Part B), tracked
                            // the same way as the resize state below.
                            let point_drag_id = lane_response.id.with("automation_point_drag");
                            let segment_drag_id = lane_response.id.with("automation_segment_drag");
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
                                // enough to push an edge grab outside `EDGE_PX`.
                                let press_pos = ui.input(|inp| inp.pointer.press_origin()).or_else(|| lane_response.interact_pointer_pos());
                                // Resolved once, shared by the point check below and
                                // the curve/segment check further down, so both agree
                                // on exactly the same instance/clip/mapping a press
                                // landed on.
                                let automation_press_hit = press_pos
                                    .filter(|_| is_automation_track)
                                    .and_then(|pos| automation_instance_at(view, lane_rect, &track.automation_instances, &self.automation_library, pos).map(|(inst, clip, map)| (pos, inst, clip, map)));
                                // `(instance_id, point_id, value_only)`: an interior
                                // grab moves both time and value; a first/last grab
                                // (`end_point_near`) is value-only, `move_point`'s own
                                // last-point time-drag being a library-wide
                                // `length_beats` resize that would collide with the
                                // lane's separate, placement-level edge-drag on the
                                // same pixels (`plans/20260919.
                                // WaveformLodAndInlineAutomation.md` Part C).
                                let point_press: Option<(u64, u64, bool)> = automation_press_hit
                                    .as_ref()
                                    .and_then(|(pos, inst, clip, map)| {
                                        let beat_to_x = |t: f32| map.beat_to_x(t);
                                        let value_to_y = |v: f32| map.value_to_y(v);
                                        if let Some(hit) = super::automation_ui::classify_automation_press(&clip.points, map.window(), &beat_to_x, &value_to_y, Some(*pos)) {
                                            return Some((inst.id, hit.point_id, false));
                                        }
                                        super::automation_ui::end_point_near(&clip.points, map.window(), &beat_to_x, &value_to_y, Some(*pos))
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
                                    let action = if is_automation_track {
                                        classify_press(&track.automation_instances, |inst| inst.effective_length(&self.automation_library), view, lane_rect, press_pos)
                                    } else if is_sample_track {
                                        classify_press(&track.sample_instances, |inst| inst.length_beats(&self.sample_library), view, lane_rect, press_pos)
                                    } else {
                                        classify_press(&track.midi_instances, |inst| inst.effective_length(&self.midi_library, beats_per_bar_val), view, lane_rect, press_pos)
                                    };
                                    // Priority 3: a `Body` classification the generic
                                    // classifier returned might actually land on the
                                    // curve itself. This always loses to an edge --
                                    // `classify_press` already tests edges before body
                                    // containment (`hit_test_edges`) -- so it only ever
                                    // overrides a `Body` outcome, never a `Resize`.
                                    let segment_press: Option<(u64, u64)> = match &action {
                                        Some(PressAction::Body { .. }) => automation_press_hit.as_ref().and_then(|(pos, inst, clip, map)| {
                                            let beat_to_x = |t: f32| map.beat_to_x(t);
                                            let value_to_y = |v: f32| map.value_to_y(v);
                                            let near_curve = super::automation_ui::curve_distance(clip, &beat_to_x, &value_to_y, *pos) <= super::automation_ui::LANE_LINE_HIT_DISTANCE;
                                            near_curve
                                                .then(|| super::automation_ui::segment_at(&clip.points, map.window(), map.x_to_beat(pos.x)))
                                                .flatten()
                                                .map(|left_point_id| (inst.id, left_point_id))
                                        }),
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
                                            Some(PressAction::Body { id, grab_offset_beats }) => {
                                                let kind = if is_automation_track { ClipKind::Automation } else if is_sample_track { ClipKind::Sample } else { ClipKind::Midi };
                                                let mut instance_id = id;
                                                if ui.input(|inp| inp.modifiers.command) {
                                                    // Ctrl+drag: leave the original and drag a
                                                    // fresh copy whose id is predicted here.
                                                    match kind {
                                                        ClipKind::Automation => {
                                                            if let Some(original) = track.automation_instances.iter().find(|c| c.id == id).cloned() {
                                                                instance_id = self.next_automation_instance_id;
                                                                duplicate_automation_to_create = Some((i, instance_id, original));
                                                            }
                                                        }
                                                        ClipKind::Sample => {
                                                            if let Some(original) = track.sample_instances.iter().find(|c| c.id == id).cloned() {
                                                                instance_id = self.next_sample_instance_id;
                                                                duplicate_sample_to_create = Some((i, instance_id, original));
                                                            }
                                                        }
                                                        ClipKind::Midi => {
                                                            if let Some(original) = track.midi_instances.iter().find(|c| c.id == id).cloned() {
                                                                instance_id = self.next_midi_instance_id;
                                                                duplicate_to_create = Some((i, instance_id, original));
                                                            }
                                                        }
                                                    }
                                                }
                                                self.dragging = Some(DragPayload::Instance { kind, source_track_idx: i, instance_id, grab_offset_beats });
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
                            if lane_response.dragged_by(egui::PointerButton::Primary) {
                                if let Some(Some((instance_id, point_id, value_only))) = ui.memory(|m| m.data.get_temp::<Option<(u64, u64, bool)>>(point_drag_id)) {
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
                                        if let Some(inst) = track.automation_instances.iter().find(|c| c.id == instance_id) {
                                            if let Some(clip_rect) = automation_instance_rect(view, lane_rect, inst, &self.automation_library) {
                                                let map = AutomationLaneMap::new(clip_rect, inst.trim_start, inst.effective_length(&self.automation_library));
                                                let snap_step = effective_snap.then(|| self.grid_division.max(1));
                                                let value = super::automation_ui::snap_value(map.y_to_value(pos.y), snap_step.is_some());
                                                automation_point_edit = Some(if value_only {
                                                    AutomationPointEdit::MoveValueOnly {
                                                        clip_id: inst.clip_id,
                                                        point_id,
                                                        value,
                                                        first_frame: lane_response.drag_started_by(egui::PointerButton::Primary),
                                                    }
                                                } else {
                                                    let time_beats = super::automation_ui::snap_time(map.x_to_beat(pos.x), snap_step);
                                                    AutomationPointEdit::Move {
                                                        clip_id: inst.clip_id,
                                                        point_id,
                                                        time_beats,
                                                        value,
                                                        first_frame: lane_response.drag_started_by(egui::PointerButton::Primary),
                                                    }
                                                });
                                            }
                                        }
                                    }
                                } else if let Some(Some((instance_id, left_point_id))) = ui.memory(|m| m.data.get_temp::<Option<(u64, u64)>>(segment_drag_id)) {
                                    // Priority 3: bending a segment's tension by
                                    // dragging the curve itself -- reuses the
                                    // editor's own `bend_segment` (`ui/automation_
                                    // ui.rs`) so the mouse-follows-slope direction
                                    // rule holds here too, by construction.
                                    if let Some(inst) = track.automation_instances.iter().find(|c| c.id == instance_id) {
                                        if let Some(clip_rect) = automation_instance_rect(view, lane_rect, inst, &self.automation_library) {
                                            let map = AutomationLaneMap::new(clip_rect, inst.trim_start, inst.effective_length(&self.automation_library));
                                            let delta_y_px = ui.input(|inp| inp.pointer.delta().y);
                                            automation_point_edit = Some(AutomationPointEdit::Bend {
                                                clip_id: inst.clip_id,
                                                left_point_id,
                                                delta_y_px,
                                                height_px: map.usable_height(),
                                                first_frame: lane_response.drag_started_by(egui::PointerButton::Primary),
                                            });
                                        }
                                    }
                                } else if let Some(state) = ui.memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id)).flatten() {
                                    if let (Some(press), Some(cur)) = (ui.input(|inp| inp.pointer.press_origin()), ui.input(|inp| inp.pointer.interact_pos())) {
                                        let delta_beats = (cur.x - press.x) / lane_rect.width() * view.visible_beats();
                                        // The same trim/extend for every kind; both pin
                                        // the length, and either may stretch past the
                                        // content (silence / the last value follows).
                                        if is_automation_track {
                                            apply_resize(&mut track.automation_instances, &state, delta_beats, self.grid_division, effective_snap);
                                        } else if is_sample_track {
                                            apply_resize(&mut track.sample_instances, &state, delta_beats, self.grid_division, effective_snap);
                                        } else {
                                            apply_resize(&mut track.midi_instances, &state, delta_beats, self.grid_division, effective_snap);
                                        }
                                    }
                                }
                            }

                            // Hide a dragged instance in its old spot; the landing
                            // preview under the cursor is the one shadow.
                            let dragging_this_instance = match &self.dragging {
                                Some(DragPayload::Instance { kind: ClipKind::Midi, source_track_idx, instance_id, .. }) if *source_track_idx == i => Some(*instance_id),
                                _ => None,
                            };
                            let lane_instances: std::borrow::Cow<[MidiClipInstance]> = match dragging_this_instance {
                                Some(hide_id) => std::borrow::Cow::Owned(track.midi_instances.iter().filter(|inst| inst.id != hide_id).cloned().collect()),
                                None => std::borrow::Cow::Borrowed(&track.midi_instances),
                            };
                            let dragging_this_sample = match &self.dragging {
                                Some(DragPayload::Instance { kind: ClipKind::Sample, source_track_idx, instance_id, .. }) if *source_track_idx == i => Some(*instance_id),
                                _ => None,
                            };
                            let lane_sample_instances: std::borrow::Cow<[SampleClipInstance]> = match dragging_this_sample {
                                Some(hide_id) => std::borrow::Cow::Owned(track.sample_instances.iter().filter(|inst| inst.id != hide_id).cloned().collect()),
                                None => std::borrow::Cow::Borrowed(&track.sample_instances),
                            };
                            let dragging_this_automation = match &self.dragging {
                                Some(DragPayload::Instance { kind: ClipKind::Automation, source_track_idx, instance_id, .. }) if *source_track_idx == i => Some(*instance_id),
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
                                pointer_pos,
                            );

                            // A live take in progress: a growing placeholder
                            // (no real library sample exists until it's
                            // stopped) with its own live waveform, folded
                            // by the take writer as it writes (`plans/
                            // 20260919.WaveformLodAndInlineAutomation.md`
                            // Part A) -- the same column drawing a placed
                            // sample clip's stored overview uses.
                            if let Some(take) = self.active_takes.get(&track.id) {
                                let frames = take.writer.frames_written();
                                let length_beats = (take_writer::frames_to_beats(
                                    frames,
                                    take.sample_rate,
                                    self.tempo_bpm,
                                ) - take.trim_start_beats)
                                    .max(0.02);
                                let x0 = view.beat_to_x(lane_rect, take.start_beat);
                                let x1 = view.beat_to_x(lane_rect, take.start_beat + length_beats);
                                let rect = egui::Rect::from_min_max(
                                    egui::pos2(x0, lane_rect.top() + 2.0),
                                    egui::pos2(x1.max(x0 + 1.0), lane_rect.bottom() - 1.0),
                                );
                                let painter = ui.painter().with_clip_rect(lane_rect);
                                painter.rect_filled(rect, 2.0, theme::palette().record_active.gamma_multiply(0.55));
                                let channels = if take.writer.channels() <= 1 { 1 } else { 2 };
                                take.writer.with_buckets_so_far(|buckets| {
                                    draw_clip_waveform(
                                        &painter,
                                        view,
                                        lane_rect,
                                        rect,
                                        take.start_beat,
                                        take.trim_start_beats,
                                        take.trim_start_beats,
                                        take.trim_start_beats + length_beats,
                                        60.0 / self.tempo_bpm.max(1.0),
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
                            if ui.button("+ Recording track").clicked() {
                                new_track_slot = Some(PickedInstrument::Recording);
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
                        if let Some(track) = self.tracks.get(idx).filter(|t| t.kind.supports_sample_clips()) {
                            let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x)).unwrap_or(0.0);
                            if let Some(instance_id) = hit_test_body(&track.sample_instances, beat, |inst: &SampleClipInstance| inst.length_beats(&self.sample_library)) {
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
                    Some(DragPayload::Instance { kind, source_track_idx, instance_id, grab_offset_beats }) => {
                        let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x) - grab_offset_beats).unwrap_or(0.0);
                        match kind {
                            ClipKind::Midi => self.move_midi_instance(source_track_idx, instance_id, idx, beat, effective_snap),
                            ClipKind::Sample => self.move_sample_instance(source_track_idx, instance_id, idx, beat, effective_snap),
                            ClipKind::Automation => self.move_automation_instance(source_track_idx, instance_id, idx, beat, effective_snap),
                        }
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
                                self.add_effect_to_chain(&track.effects, &plugin, None);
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
                    PickedInstrument::Recording => {
                        self.add_track(InstrumentKind::Recording);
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
                    Some(DragPayload::Instance { .. }) => {}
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
                    PickedInstrument::Recording => {
                        self.change_instrument(idx, InstrumentKind::Recording);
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
            if let Some((idx, source, channel_label, channels)) = connect_input_action {
                self.connect_track_input(idx, &source, &channel_label, channels);
            }
            if let Some(idx) = disconnect_input_for {
                self.disconnect_track_input(idx);
            }
            if let Some((idx, arm)) = set_arm_action {
                self.set_track_arm(idx, arm);
            }
            if let Some(idx) = record_now_for {
                self.record_now(idx);
            }
            if refresh_sources_requested {
                self.refresh_input_sources();
            }
            if push_undo_for_reorder {
                self.push_app_undo();
            }
            if let Some(idx) = solo_clicked_idx {
                self.toggle_solo_exclusive(idx);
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
            if let Some(edit) = automation_point_edit {
                match edit {
                    AutomationPointEdit::Insert { clip_id, time_beats, value } => {
                        self.insert_automation_point(clip_id, time_beats, value);
                    }
                    AutomationPointEdit::Move { clip_id, point_id, time_beats, value, first_frame } => {
                        self.move_automation_point(clip_id, point_id, time_beats, value, first_frame);
                    }
                    AutomationPointEdit::MoveValueOnly { clip_id, point_id, value, first_frame } => {
                        self.move_automation_point_value_only(clip_id, point_id, value, first_frame);
                    }
                    AutomationPointEdit::Delete { clip_id, point_id } => {
                        self.delete_automation_point(clip_id, point_id);
                    }
                    AutomationPointEdit::Bend { clip_id, left_point_id, delta_y_px, height_px, first_frame } => {
                        self.bend_automation_segment(clip_id, left_point_id, delta_y_px, height_px, first_frame);
                    }
                }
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
                    c.open_editor(self.ui_time);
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
    fn an_armed_track_still_counts_as_pulsing_even_when_selected() {
        let ctx = egui::Context::default();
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
        let armed_not_recording = track
            .audio_input
            .as_ref()
            .is_some_and(|b| b.arm != ArmState::Off)
            && !app.active_takes.contains_key(&track.id);
        assert!(app.selected_track == Some(idx));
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

    /// `map()` above uses a 40px-tall rect, matching a Tracks-pane row
    /// (`ROW_HEIGHT` = 38.0). The piano roll's own clip-bound automation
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
    /// still within `EDGE_PX` of the clip's own right edge: the point
    /// check (priority 1) must miss it, leaving the edge (priority 2) to
    /// win, exactly as the plan's own hit-zone sizing intends (`LANE_
    /// POINT_HIT_RADIUS` = 3.0 is deliberately narrower than `EDGE_PX` =
    /// 6.0).
    #[test]
    fn an_interior_dot_just_shy_of_its_own_radius_loses_to_the_edge_within_edge_px() {
        let view = TimelineView::new(100.0, 0.0, 1.0);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0));
        // Instance spans beats [0, 10) -> pixels [0, 100); its own library
        // clip has an interior point 4 beats (40px) from the start, so the
        // right edge sits 60px away from it -- irrelevant here, what
        // matters is the *press*, placed 5px from the right edge (inside
        // EDGE_PX) and, by construction, more than LANE_POINT_HIT_RADIUS
        // from every point.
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
        let press = egui::pos2(95.0, 20.0); // 5px from the right edge at x=100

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

        // Midway along the curve, snapped to a whole beat under `Some(1)`.
        let mid = egui::pos2(lane_map.beat_to_x(4.1), lane_map.value_to_y(50.0));
        match classify_automation_double_click(&clip, &lane_map, mid, Some(1)) {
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
            classify_automation_double_click(&clip, &lane_map, on_first_point, Some(1)),
            AutomationDoubleClickOutcome::OpenEditor
        ));
    }

    /// Segment-bend gesture priority (`plans/20260919.
    /// WaveformLodAndInlineAutomation.md` Part C): priority 2 (an edge)
    /// beats priority 3 (the curve) even when a press happens to sit on
    /// both -- `classify_press` (which tests edges before body
    /// containment) is what the row loop gates the curve/segment check
    /// behind, so a press this close to an edge must resolve to a
    /// `Resize`, never fall through to a segment grab.
    #[test]
    fn a_press_within_edge_px_of_the_edge_wins_over_the_curve_underneath_it() {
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
        // 5px from the right edge (within EDGE_PX = 6), sitting right on
        // the curve itself (its value at beat 9.5 on the 5..10 segment).
        let beat = 9.5;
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
            crate::ui::automation_ui::curve_distance(&clip, &beat_to_x, &value_to_y, press)
                <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE,
            "the press must genuinely sit on the curve for this to be a real priority conflict"
        );
        let action = classify_press(
            std::slice::from_ref(&inst),
            |inst: &AutomationClipInstance| inst.effective_length(&library),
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
        // Mid-segment on [5, 10]: 25px from the right edge (past EDGE_PX)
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
            view,
            rect,
            Some(press),
        );
        assert!(
            matches!(action, Some(PressAction::Body { .. })),
            "away from any edge this press must classify as a body hit, got {action:?}"
        );
        assert!(
            crate::ui::automation_ui::curve_distance(&clip, &beat_to_x, &value_to_y, press)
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
    /// interior_dot_just_shy_of_its_own_radius_loses_to_the_edge_within_
    /// edge_px`): an end point coincides with the placement's own edge in
    /// the common untrimmed case, so it must win exactly the way an
    /// interior point already does -- inside its own `LANE_POINT_HIT_
    /// RADIUS`, the point wins even though the edge zone also covers that
    /// pixel; just outside that radius (still within the wider `EDGE_PX`
    /// band), the edge wins as it always did.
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
        // within EDGE_PX = 6): the point must win.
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

        // 5px from the dot (outside LANE_POINT_HIT_RADIUS, still inside
        // EDGE_PX): the point must decline, leaving the edge to win, same
        // as before this change.
        let outside_radius = last_point + egui::vec2(-5.0, 0.0);
        assert_eq!(
            crate::ui::automation_ui::end_point_near(
                &clip.points,
                lane_map.window(),
                &beat_to_x,
                &value_to_y,
                Some(outside_radius),
            ),
            None,
            "5px is past the point's own radius"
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
