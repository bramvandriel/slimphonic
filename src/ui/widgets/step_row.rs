//! A step sequencer row: painter-drawn cells in groups (four, or a beat of the meter), each
//! holding a level (0 = off, `steps::NORMAL_LEVEL` a normal hit); a step plays at its level
//! scaled by the row's velocity (`steps::played_velocity`), and its colour follows the level
//! alone, so the same colour is a proportionally quieter hit in a quieter row. The DAW's
//! mouse conventions: a left click cycles a cell off, normal, accent, off; a right click
//! clears it (no menu); a vertical left-drag sets that one cell's level like turning a knob,
//! the readouts showing the velocity it plays; the velocity wheel over a lit cell does the same, five
//! levels a notch (one with the scheme's precision modifier). With pitch and pan lanes
//! (`StepLanes`), Shift
//! changes a step's pitch (up/down, a semitone per 6 px) or pan (left/right, 5 % per 4 px),
//! the axis picked from the first 4 px of motion and then kept; Shift + click resets both.
//! That Shift is fixed, whatever the control scheme: a step has no fine mode, copy or
//! selection for the scheme's modifiers to mean. The row senses the drag itself
//! (`StyleGuideAndTips.md` section 19), so a drag started on a cell never falls through to a
//! pane behind it. Nothing here knows the Schrittmacher or the Groovebox: the row's velocity
//! comes in as a parameter, and the slices may be any length.

use super::*;
use crate::edit_history::GestureEdge;
use crate::midi_generator::steps::{NORMAL_LEVEL, PAN_STEPS, PITCH_RANGE};

const CELL_WIDTH: f32 = 14.0;
/// A hair between cells of one group.
const CELL_GAP: f32 = 2.0;
/// Between groups.
const GROUP_GAP: f32 = 7.0;
/// The row's height, which is the hit area's.
const ROW_HEIGHT: f32 = 24.0;
const CELL_HEIGHT: f32 = 16.0;
/// A cell's drag moves its velocity by this share of the range per pixel: the knob's.
const DRAG_FRACTION_PER_PIXEL: f32 = 0.6 / 100.0;
const MAX_VELOCITY: u8 = 127;
/// Level units per velocity-wheel notch; the precision modifier gives one.
const WHEEL_LEVEL_STEP: i32 = 5;
const PIXELS_PER_SEMITONE: f32 = 6.0;
/// A pan drag moves one 5 % step per this many pixels, on a step and on a note.
pub(crate) const PIXELS_PER_PAN_STEP: f32 = 4.0;

/// The F1 group of a step row's gestures, shared by every panel that draws one. They are
/// fixed, whatever the control scheme: a step has no fine mode, copy or selection for the
/// scheme's modifiers to mean.
pub(crate) const STEP_SHORTCUTS: (&str, &[(&str, &str)]) = (
    "Steps",
    &[
        (
            "Click",
            "Light a step (off, the row's velocity, accent, off); sounds it while stopped",
        ),
        ("Right-click", "Clear a step"),
        ("Drag up / down", "A step's velocity"),
        (
            "{velocity_wheel}",
            "A lit step's velocity, 5 per notch (1 with the precision modifier, with Alt as the key)",
        ),
        (
            "Shift + drag up / down",
            "A step's pitch, a semitone at a time (fixed)",
        ),
        (
            "Shift + drag left / right",
            "A step's pan, 5 % at a time (fixed)",
        ),
        ("Shift + click", "Reset a step's pitch and pan (fixed)"),
    ],
);
const CROSS_DOT_RADIUS: f32 = 1.5;

/// A row's per-step pitch (semitones, ±`PITCH_RANGE`) and pan (5 % steps, ±`PAN_STEPS`),
/// each as long as the velocities.
pub(crate) struct StepLanes<'a> {
    pub(crate) pitch: &'a mut [i8],
    pub(crate) pan: &'a mut [i8],
}

/// The colours a row draws with.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct StepRowStyle {
    /// A cell at the default velocity.
    pub(crate) accent: egui::Color32,
    /// An off cell's interior.
    pub(crate) off_fill: egui::Color32,
}

impl StepRowStyle {
    /// `accent` with the off fill the panel's unselected pills use (the Triadic Synth's
    /// FM/AM/RM buttons): the theme's very dark `extreme_bg_color`.
    pub(crate) fn new(ui: &egui::Ui, accent: egui::Color32) -> Self {
        Self {
            accent,
            off_fill: ui.visuals().extreme_bg_color,
        }
    }
}

/// What the row did this frame.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct StepRowResponse {
    pub(crate) changed: bool,
    /// `Instant` for a click or clear, `Begin` on the frame a drag first changes its cell,
    /// `Continue` after.
    pub(crate) gesture: GestureEdge,
    /// The cell under the pointer, if it is within the row's length.
    pub(crate) hovered_cell: Option<usize>,
    /// A cell worth sounding now: a click that lit it (or raised it to the accent), a
    /// velocity drag's release, or each pitch or pan step of a Shift drag. A click that turns
    /// a cell off, a clear and a reset sound nothing.
    pub(crate) audition: Option<usize>,
    /// What a drag is setting, shown beside the pointer while it lasts: "Velocity 90",
    /// "+3 st", "R 30 %".
    pub(crate) drag_readout: Option<String>,
}

/// The rect a caller allocates for a row of `count` cells in groups of `group`.
pub(crate) fn step_row_size(count: usize, group: usize) -> egui::Vec2 {
    let groups = count.div_ceil(group.max(1));
    egui::vec2(
        count as f32 * CELL_WIDTH
            + (count - groups) as f32 * CELL_GAP
            + groups.saturating_sub(1) as f32 * GROUP_GAP,
        ROW_HEIGHT,
    )
}

/// Where cell `i` starts, measured from the row's left edge: every boundary inside a group
/// is a hair gap, every boundary between groups a wider one.
pub(crate) fn step_cell_left(i: usize, group: usize) -> f32 {
    let group = group.max(1);
    i as f32 * CELL_WIDTH + (i - i / group) as f32 * CELL_GAP + (i / group) as f32 * GROUP_GAP
}

fn cell_rect(row: egui::Rect, i: usize, group: usize) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(row.left() + step_cell_left(i, group), row.top()),
        egui::vec2(CELL_WIDTH, ROW_HEIGHT),
    )
}

/// The cell nearest to `x`; the gaps belong to a neighbour.
fn cell_at(row: egui::Rect, count: usize, group: usize, x: f32) -> usize {
    (0..count)
        .min_by(|&a, &b| {
            let da = (cell_rect(row, a, group).center().x - x).abs();
            let db = (cell_rect(row, b, group).center().x - x).abs();
            da.total_cmp(&db)
        })
        .unwrap_or(0)
}

/// The hover and drag readout: "Velocity 100 · +3 st · R 30 %", the neutral parts left out.
pub(crate) fn step_readout(velocity: u8, pitch: i8, pan: i8) -> String {
    if velocity == 0 {
        return "Off".to_string();
    }
    let mut text = format!("Velocity {velocity}");
    if pitch != 0 {
        text.push_str(&format!(" · {pitch:+} st"));
    }
    if pan != 0 {
        text.push_str(&format!(" · {}", pan_text(pan)));
    }
    text
}

/// A step's pan as the readouts show it: "L 30 %", "R 30 %", "Centre".
fn pan_text(pan: i8) -> String {
    match pan {
        0 => "Centre".to_string(),
        p => {
            let side = if p < 0 { "L" } else { "R" };
            format!("{side} {} %", i32::from(p).abs() * 5)
        }
    }
}

/// `text` in a small tooltip-like box just right of and above the pointer, on the
/// tooltip layer so the row's neighbours never cover it.
fn paint_drag_readout(ui: &egui::Ui, id: egui::Id, pointer: egui::Pos2, text: &str) {
    let painter = ui
        .ctx()
        .layer_painter(egui::LayerId::new(egui::Order::Tooltip, id));
    let galley = painter.layout_no_wrap(
        text.to_string(),
        egui::TextStyle::Body.resolve(ui.style()),
        ui.visuals().text_color(),
    );
    let at = pointer + egui::vec2(14.0, -galley.size().y - 10.0);
    let frame = egui::Rect::from_min_size(at, galley.size()).expand(4.0);
    painter.rect_filled(frame, 3.0, ui.visuals().window_fill);
    painter.rect_stroke(
        frame,
        3.0,
        ui.visuals().window_stroke,
        egui::StrokeKind::Inside,
    );
    painter.galley(at, galley, ui.visuals().text_color());
}

fn lane_at(lane: &[i8], cell: usize) -> i8 {
    lane.get(cell).copied().unwrap_or(0)
}

/// An off step's pitch and pan are neutral.
fn neutralize(lanes: &mut Option<StepLanes<'_>>, cell: usize) {
    if let Some(l) = lanes.as_mut() {
        for lane in [&mut *l.pitch, &mut *l.pan] {
            if let Some(v) = lane.get_mut(cell) {
                *v = 0;
            }
        }
    }
}

/// Where a lit cell's pitch and pan cross: pitch moves the horizontal line from the body's
/// middle toward its top or bottom edge, pan the vertical line toward its left or right.
fn cross_point(body: egui::Rect, pitch: i8, pan: i8) -> egui::Pos2 {
    let reach = |half: f32| (half - 1.5).max(0.0);
    egui::pos2(
        body.center().x + f32::from(pan) / f32::from(PAN_STEPS) * reach(body.width() / 2.0),
        body.center().y - f32::from(pitch) / f32::from(PITCH_RANGE) * reach(body.height() / 2.0),
    )
}

/// The velocity a left click gives a cell at `velocity`: off becomes `default`, `default`
/// becomes the ceiling (when the two differ), anything else, a hand-set in-between value
/// included, becomes off.
pub(crate) fn next_velocity(velocity: u8, default: u8) -> u8 {
    if velocity == 0 {
        default
    } else if velocity == default && default != MAX_VELOCITY {
        MAX_VELOCITY
    } else {
        0
    }
}

/// A cell's interior: off is `off_fill`; see `level_fill`.
pub(crate) fn cell_fill(velocity: u8, default: u8, style: &StepRowStyle) -> egui::Color32 {
    level_fill(velocity, default, style.off_fill, style.accent)
}

/// How far towards white the accent goes at 127: the colour the old law gave at 116, since
/// full white was too bright (Bram, 2026-11-10).
const TOP_WHITE_SHARE: f32 = 16.0 / 27.0;

/// The colour of a level at 127: the accent lightened by `TOP_WHITE_SHARE`.
pub(crate) fn level_top(accent: egui::Color32) -> egui::Color32 {
    crate::blend_color(accent, egui::Color32::WHITE, TOP_WHITE_SHARE)
}

/// The Groovebox colour law, shared by steps and piano-roll notes: level 0 is `off`; below
/// `reference` the accent fades in from `off`; `reference` is the accent; above it the accent
/// lightens towards `level_top` at 127.
pub(crate) fn level_fill(
    level: u8,
    reference: u8,
    off: egui::Color32,
    accent: egui::Color32,
) -> egui::Color32 {
    let reference = reference.clamp(1, MAX_VELOCITY);
    let level = level.min(MAX_VELOCITY);
    if level == 0 {
        off
    } else if level < reference {
        crate::blend_color(off, accent, f32::from(level) / f32::from(reference))
    } else if level == reference {
        accent
    } else {
        crate::blend_color(
            accent,
            level_top(accent),
            f32::from(level - reference) / f32::from(MAX_VELOCITY - reference),
        )
    }
}

/// A value drag picks its axis once the pointer is this far from the press.
const AXIS_SLOP: f32 = 4.0;

/// Which way a value drag went once it left the slop circle: up and down, or sideways.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum DragAxis {
    Vertical,
    Horizontal,
}

/// The axis of a drag that has moved `moved` from its press, or `None` while still inside the
/// slop. The step row (pitch / pan) and the piano roll (velocity / pan) both pick theirs here.
pub(crate) fn pick_drag_axis(moved: egui::Vec2) -> Option<DragAxis> {
    (moved.length() >= AXIS_SLOP).then_some(if moved.x.abs() > moved.y.abs() {
        DragAxis::Horizontal
    } else {
        DragAxis::Vertical
    })
}

/// What a drag moves: the velocity (unrounded), or with Shift the pitch or pan, measured
/// from the press so a rounded value never feeds back into the next frame's start (lesson 4).
#[derive(Clone, Copy)]
enum DragKind {
    Velocity {
        raw: f32,
    },
    Shifted {
        origin: egui::Pos2,
        axis: Option<DragAxis>,
        pitch: i8,
        pan: i8,
    },
}

/// A cell being dragged and whether the gesture has changed anything yet (its `Begin` was
/// sent).
#[derive(Clone, Copy)]
struct CellDrag {
    cell: usize,
    kind: DragKind,
    begun: bool,
}

impl CellDrag {
    /// Marks a change: `Begin` on the first, `Continue` after.
    fn changed(&mut self, out: &mut StepRowResponse) {
        out.changed = true;
        out.gesture = if self.begun {
            GestureEdge::Continue
        } else {
            GestureEdge::Begin
        };
        self.begun = true;
    }
}

/// Draws the row in `rect` (`step_row_size(steps.len(), group)` big) and handles its
/// pointer. Cells at or past `length` are hollow, grey and ignore the pointer. A left click
/// cycles off, the normal level, the accent; the readouts show what a step plays at
/// `row_velocity`. `gate_mode` draws a run of lit cells as
/// one bar coloured by its first cell; `playing` outlines the cell the song is on. `lanes`
/// adds the Shift gesture and draws a step's pitch and pan as a faint cross with a bright
/// dot where its lines meet.
#[allow(clippy::too_many_arguments)]
pub(crate) fn step_row(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    steps: &mut [u8],
    mut lanes: Option<StepLanes<'_>>,
    length: usize,
    group: usize,
    row_velocity: u8,
    gate_mode: bool,
    playing: Option<usize>,
    style: &StepRowStyle,
) -> StepRowResponse {
    let played = |level: u8| crate::midi_generator::steps::played_velocity(level, row_velocity);
    let count = steps.len();
    let length = length.clamp(1, count.max(1));
    let id = ui
        .id()
        .with(("step_row", rect.min.x.to_bits(), rect.min.y.to_bits()));
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());
    let mut out = StepRowResponse {
        changed: false,
        gesture: GestureEdge::Instant,
        hovered_cell: None,
        audition: None,
        drag_readout: None,
    };
    let cell_under =
        |pos: egui::Pos2| Some(cell_at(rect, count, group, pos.x)).filter(|&c| c < length);
    let shift = lanes.is_some() && ui.input(|i| i.modifiers.shift);

    let drag_id = id.with("drag");
    if response.drag_started_by(egui::PointerButton::Primary) {
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .unwrap_or_else(|| rect.center());
        let drag = cell_under(origin).map(|cell| CellDrag {
            cell,
            kind: match lanes.as_ref() {
                Some(l) if shift => DragKind::Shifted {
                    origin,
                    axis: None,
                    pitch: lane_at(l.pitch, cell),
                    pan: lane_at(l.pan, cell),
                },
                _ => DragKind::Velocity {
                    raw: f32::from(steps[cell]),
                },
            },
            begun: false,
        });
        ui.memory_mut(|m| match drag {
            Some(d) => {
                m.data.insert_temp(drag_id, d);
            }
            None => {
                m.data.remove::<CellDrag>(drag_id);
            }
        });
    }
    if response.dragged_by(egui::PointerButton::Primary) {
        if let Some(mut drag) = ui.memory(|m| m.data.get_temp::<CellDrag>(drag_id)) {
            let cell = drag.cell;
            match drag.kind {
                DragKind::Velocity { raw } => {
                    let range = f32::from(MAX_VELOCITY);
                    let raw = (raw - response.drag_delta().y * DRAG_FRACTION_PER_PIXEL * range)
                        .clamp(0.0, range);
                    drag.kind = DragKind::Velocity { raw };
                    let velocity = raw.round() as u8;
                    if velocity != steps[cell] {
                        steps[cell] = velocity;
                        if velocity == 0 {
                            neutralize(&mut lanes, cell);
                        }
                        drag.changed(&mut out);
                    }
                }
                DragKind::Shifted {
                    origin,
                    axis,
                    pitch,
                    pan,
                } => {
                    let moved = response.interact_pointer_pos().unwrap_or(origin) - origin;
                    let axis = axis.or_else(|| pick_drag_axis(moved));
                    drag.kind = DragKind::Shifted {
                        origin,
                        axis,
                        pitch,
                        pan,
                    };
                    if let (Some(axis), Some(l)) = (axis, lanes.as_mut()) {
                        // A Shift drag on an off step lights it first.
                        if steps[cell] == 0 {
                            steps[cell] = NORMAL_LEVEL;
                            drag.changed(&mut out);
                        }
                        let (lane, start, delta, limit) = match axis {
                            DragAxis::Vertical => (
                                &mut *l.pitch,
                                pitch,
                                -moved.y / PIXELS_PER_SEMITONE,
                                PITCH_RANGE,
                            ),
                            DragAxis::Horizontal => {
                                (&mut *l.pan, pan, moved.x / PIXELS_PER_PAN_STEP, PAN_STEPS)
                            }
                        };
                        let value = (f32::from(start) + delta.round())
                            .clamp(-f32::from(limit), f32::from(limit))
                            as i8;
                        if let Some(slot) = lane.get_mut(cell) {
                            if *slot != value {
                                *slot = value;
                                out.audition = Some(cell);
                                drag.changed(&mut out);
                            }
                        }
                    }
                }
            }
            out.hovered_cell = Some(cell);
            out.drag_readout = match drag.kind {
                DragKind::Velocity { .. } => Some(format!("Velocity {}", played(steps[cell]))),
                DragKind::Shifted {
                    axis: Some(axis), ..
                } => lanes.as_ref().map(|l| match axis {
                    DragAxis::Vertical => format!("{:+} st", lane_at(l.pitch, cell)),
                    DragAxis::Horizontal => pan_text(lane_at(l.pan, cell)),
                }),
                DragKind::Shifted { axis: None, .. } => None,
            };
            if let (Some(text), Some(pointer)) =
                (&out.drag_readout, response.interact_pointer_pos())
            {
                paint_drag_readout(ui, id.with("readout"), pointer, text);
            }
            ui.memory_mut(|m| m.data.insert_temp(drag_id, drag));
        }
    } else {
        let ended = ui.memory_mut(|m| {
            let ended = m.data.get_temp::<CellDrag>(drag_id);
            m.data.remove::<CellDrag>(drag_id);
            ended
        });
        // A velocity drag sounds its step once, on release, at the final velocity.
        if let Some(CellDrag {
            cell,
            kind: DragKind::Velocity { .. },
            begun: true,
        }) = ended
        {
            if steps.get(cell).is_some_and(|&v| v > 0) {
                out.audition = Some(cell);
            }
        }
    }
    if response.clicked_by(egui::PointerButton::Primary) {
        if let Some(cell) = response.interact_pointer_pos().and_then(cell_under) {
            if shift {
                // Shift + click: pitch and pan back to neutral.
                let was = lanes
                    .as_ref()
                    .map_or((0, 0), |l| (lane_at(l.pitch, cell), lane_at(l.pan, cell)));
                if was != (0, 0) {
                    neutralize(&mut lanes, cell);
                    out.changed = true;
                    out.gesture = GestureEdge::Instant;
                }
            } else {
                let before = steps[cell];
                steps[cell] = next_velocity(before, NORMAL_LEVEL);
                if steps[cell] == 0 {
                    neutralize(&mut lanes, cell);
                } else if steps[cell] > before {
                    out.audition = Some(cell);
                }
                out.changed = true;
                out.gesture = GestureEdge::Instant;
            }
        }
    }
    // `secondary_clicked()` doesn't fire reliably for a `click_and_drag` interact (the
    // knob's own note), so the raw pointer event is checked against the hovered cell.
    if response.hovered() && ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Secondary))
    {
        if let Some(cell) = response.hover_pos().and_then(cell_under) {
            if steps[cell] != 0 {
                steps[cell] = 0;
                neutralize(&mut lanes, cell);
                out.changed = true;
                out.gesture = GestureEdge::Instant;
            }
        }
    }
    if out.hovered_cell.is_none() {
        out.hovered_cell = response.hover_pos().and_then(cell_under);
    }
    // The velocity wheel over a step: a lit step's level, in every control scheme. The wheel is
    // claimed on every such frame so no enclosing scroll area scrolls under it.
    let (wheel_key, scroll, fine) = ui.input(|i| {
        let scheme = crate::controls::current();
        (
            scheme.velocity_wheel(&i.modifiers),
            wheel_delta(i),
            scheme.velocity_wheel_fine(&i.modifiers),
        )
    });
    if let (true, Some(cell)) = (wheel_key, out.hovered_cell) {
        claim_wheel(ui);
        if scroll != 0.0 && steps[cell] > 0 {
            let notches = if fine { 1 } else { WHEEL_LEVEL_STEP };
            let level = (i32::from(steps[cell]) + notches * scroll.signum() as i32)
                .clamp(1, i32::from(MAX_VELOCITY)) as u8;
            if level != steps[cell] {
                steps[cell] = level;
                out.changed = true;
                out.gesture = scroll_gesture_edge(ui, id.with("wheel_at"));
            }
        }
    }
    if let Some(cell) = out.hovered_cell {
        let (pitch, pan) = lanes
            .as_ref()
            .map_or((0, 0), |l| (lane_at(l.pitch, cell), lane_at(l.pan, cell)));
        response.on_hover_text(step_readout(played(steps[cell]), pitch, pan));
    }

    let lanes = lanes.as_ref().map(|l| (&*l.pitch, &*l.pan));
    paint_row(
        ui,
        rect,
        steps,
        lanes,
        length,
        group,
        NORMAL_LEVEL,
        gate_mode,
        playing,
        style,
    );
    out
}

#[allow(clippy::too_many_arguments)]
fn paint_row(
    ui: &egui::Ui,
    rect: egui::Rect,
    steps: &[u8],
    lanes: Option<(&[i8], &[i8])>,
    length: usize,
    group: usize,
    default: u8,
    gate_mode: bool,
    playing: Option<usize>,
    style: &StepRowStyle,
) {
    let cell_rect = |row: egui::Rect, i: usize| cell_rect(row, i, group);
    let painter = ui.painter_at(rect.expand(2.0));
    let visuals = ui.visuals();
    let text = visuals.widgets.noninteractive.fg_stroke.color;
    let outline = egui::Stroke::new(1.0_f32, text.gamma_multiply(0.55));
    let past_length = egui::Stroke::new(1.0_f32, text.gamma_multiply(0.18));
    let cell_body = |cell: egui::Rect| {
        egui::Rect::from_center_size(cell.center(), egui::vec2(cell.width(), CELL_HEIGHT))
    };

    let mut i = 0;
    while i < steps.len() {
        let cell = cell_rect(rect, i);
        if i >= length {
            painter.rect_stroke(cell_body(cell), 2.0, past_length, egui::StrokeKind::Inside);
            i += 1;
            continue;
        }
        let velocity = steps[i];
        if velocity == 0 {
            painter.rect_filled(cell_body(cell), 2.0, style.off_fill);
            painter.rect_stroke(cell_body(cell), 2.0, outline, egui::StrokeKind::Inside);
            i += 1;
            continue;
        }
        // Gate: a run of lit cells is one note, at the first cell's level.
        let mut last = i;
        if gate_mode {
            while last + 1 < length && steps[last + 1] > 0 {
                last += 1;
            }
        }
        let bar =
            egui::Rect::from_min_max(cell_body(cell).min, cell_body(cell_rect(rect, last)).max);
        painter.rect_filled(bar, 2.0, cell_fill(velocity, default, style));
        painter.rect_stroke(bar, 2.0, outline, egui::StrokeKind::Inside);
        // Cell edges inside a bar keep the cells countable.
        for inner in i..last {
            let x = (cell_rect(rect, inner).right() + cell_rect(rect, inner + 1).left()) / 2.0;
            painter.line_segment(
                [
                    egui::pos2(x, bar.top() + 3.0),
                    egui::pos2(x, bar.bottom() - 3.0),
                ],
                egui::Stroke::new(1.0_f32, visuals.extreme_bg_color.gamma_multiply(0.7)),
            );
        }
        if let Some((pitch, pan)) = lanes {
            for c in i..=last {
                paint_cross(
                    &painter,
                    cell_body(cell_rect(rect, c)),
                    pitch,
                    pan,
                    c,
                    style,
                );
            }
        }
        i = last + 1;
    }

    // The marker is the cell's own outline in white: same size and rounding as the
    // cell, so it reads as the lit cell, not as a frame around it.
    if let Some(step) = playing.filter(|&s| s < length) {
        painter.rect_stroke(
            cell_body(cell_rect(rect, step)),
            2.0,
            egui::Stroke::new(theme::BORDER_WIDTH, egui::Color32::WHITE),
            egui::StrokeKind::Inside,
        );
    }
}

/// A function in a step row's tool menu (the wrench at its right end), shared by every
/// step sequencer; each panel applies it to its own row with `midi_generator::steps`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum StepTool {
    /// Light every n-th step from the first.
    Fill(u8),
    Nudge(crate::midi_generator::steps::Nudge),
    Randomize,
    Copy,
    Paste,
    Clear,
}

/// The tool menu's entries: the Fills on one line, then the nudges and randomize, then the
/// clipboard. Returns the one picked and closes the menu.
pub(crate) fn step_tools_menu(ui: &mut egui::Ui, can_paste: bool) -> Option<StepTool> {
    use crate::midi_generator::steps::{Nudge, FILL_SPACINGS};
    let mut picked = None;
    let mut entry = |ui: &mut egui::Ui, text: &str, tool: StepTool, enabled: bool| {
        if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
            picked = Some(tool);
            ui.close();
        }
    };
    // "Fill" over its spacings on one line, so the menu stays short enough for a small
    // window.
    ui.label("Fill");
    ui.horizontal(|ui| {
        for every in FILL_SPACINGS {
            entry(ui, &every.to_string(), StepTool::Fill(every), true);
        }
    })
    .response
    .on_hover_text("Light every n-th step from the first; the rest go off");
    ui.separator();
    entry(ui, "Nudge left", StepTool::Nudge(Nudge::Left), true);
    entry(ui, "Nudge right", StepTool::Nudge(Nudge::Right), true);
    entry(ui, "Randomize", StepTool::Randomize, true);
    ui.separator();
    entry(ui, "Copy steps", StepTool::Copy, true);
    entry(ui, "Paste steps", StepTool::Paste, can_paste);
    entry(ui, "Clear steps", StepTool::Clear, true);
    picked
}

/// A step's pitch and pan: a faint dark cross, which stays visible as a loud step's fill
/// lightens, with a bright dot where its lines meet, which stays visible on a quiet, dark
/// step. A line is drawn only for a value off neutral, nothing at all for a neutral step.
fn paint_cross(
    painter: &egui::Painter,
    body: egui::Rect,
    pitch: &[i8],
    pan: &[i8],
    cell: usize,
    style: &StepRowStyle,
) {
    let (p, n) = (lane_at(pitch, cell), lane_at(pan, cell));
    if (p, n) == (0, 0) {
        return;
    }
    let at = cross_point(body, p, n);
    let inset = body.shrink(1.5);
    let line = egui::Stroke::new(1.0_f32, style.off_fill.gamma_multiply(0.75));
    if p != 0 {
        painter.line_segment(
            [
                egui::pos2(inset.left(), at.y),
                egui::pos2(inset.right(), at.y),
            ],
            line,
        );
    }
    if n != 0 {
        painter.line_segment(
            [
                egui::pos2(at.x, inset.top()),
                egui::pos2(at.x, inset.bottom()),
            ],
            line,
        );
    }
    painter.circle_filled(at, CROSS_DOT_RADIUS, egui::Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT: u8 = 100;
    const ACCENT: u8 = 127;

    fn style() -> StepRowStyle {
        StepRowStyle {
            accent: egui::Color32::from_rgb(200, 120, 40),
            off_fill: egui::Color32::from_rgb(10, 10, 14),
        }
    }

    /// Drives `step_row` through real `ctx.run` frames.
    struct Harness {
        ctx: egui::Context,
        time: f64,
        steps: Vec<u8>,
        /// `Some` gives the row its pitch and pan lanes.
        lanes: Option<(Vec<i8>, Vec<i8>)>,
        length: usize,
        group: usize,
        gate: bool,
        shift: bool,
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    const ORIGIN: egui::Pos2 = egui::pos2(20.0, 20.0);

    impl Harness {
        fn with_cells(count: usize, length: usize) -> Self {
            Self {
                ctx: egui::Context::default(),
                time: 0.0,
                steps: vec![0; count],
                lanes: None,
                length,
                group: 4,
                gate: false,
                shift: false,
                shapes: Vec::new(),
            }
        }

        fn new(length: usize) -> Self {
            Self::with_cells(16, length)
        }

        fn with_lanes(length: usize) -> Self {
            let mut h = Self::new(length);
            h.lanes = Some((vec![0; 16], vec![0; 16]));
            h
        }

        fn pitch(&self, cell: usize) -> i8 {
            self.lanes.as_ref().expect("lanes").0[cell]
        }

        fn pan(&self, cell: usize) -> i8 {
            self.lanes.as_ref().expect("lanes").1[cell]
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> StepRowResponse {
            self.time += 0.05;
            // A widget reads the top-level modifiers, not an event's own (lesson 8).
            let modifiers = if self.shift {
                egui::Modifiers::SHIFT
            } else {
                egui::Modifiers::NONE
            };
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 100.0),
                )),
                time: Some(self.time),
                modifiers,
                events,
                ..Default::default()
            };
            let mut response = None;
            let (steps, length, group, gate) =
                (&mut self.steps, self.length, self.group, self.gate);
            let lanes = &mut self.lanes;
            let output = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let rect = egui::Rect::from_min_size(ORIGIN, step_row_size(steps.len(), group));
                    let lanes = lanes.as_mut().map(|(pitch, pan)| StepLanes { pitch, pan });
                    response = Some(step_row(
                        ui,
                        rect,
                        steps,
                        lanes,
                        length,
                        group,
                        DEFAULT,
                        gate,
                        None,
                        &style(),
                    ));
                });
            });
            self.shapes = output.shapes;
            response.expect("the row was drawn")
        }

        fn rect(&self) -> egui::Rect {
            egui::Rect::from_min_size(ORIGIN, step_row_size(self.steps.len(), self.group))
        }

        fn center_of(&self, cell: usize) -> egui::Pos2 {
            cell_rect(self.rect(), cell, self.group).center()
        }
    }

    fn moved(pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerMoved(pos)
    }

    fn button(button: egui::PointerButton, pressed: bool, pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click_with(
        h: &mut Harness,
        which: egui::PointerButton,
        cell: usize,
    ) -> Vec<StepRowResponse> {
        let at = h.center_of(cell);
        vec![
            h.frame(vec![moved(at)]),
            h.frame(vec![button(which, true, at)]),
            h.frame(vec![button(which, false, at)]),
        ]
    }

    fn click(h: &mut Harness, cell: usize) -> Vec<StepRowResponse> {
        click_with(h, egui::PointerButton::Primary, cell)
    }

    /// Presses on `cell`, drags it up by `dy` pixels over `frames` frames, releases.
    fn drag_up(h: &mut Harness, cell: usize, dy: f32, frames: usize) -> Vec<StepRowResponse> {
        let start = h.center_of(cell);
        let primary = egui::PointerButton::Primary;
        let mut out = vec![
            h.frame(vec![moved(start)]),
            h.frame(vec![button(primary, true, start)]),
        ];
        let mut at = start;
        for k in 1..=frames {
            at = start - egui::vec2(0.0, dy * k as f32 / frames as f32);
            out.push(h.frame(vec![moved(at)]));
        }
        out.push(h.frame(vec![button(primary, false, at)]));
        out
    }

    #[test]
    fn the_cells_sit_in_four_groups_of_four_inside_the_row() {
        let h = Harness::new(16);
        let row = h.rect();
        for i in 0..16 {
            let c = cell_rect(row, i, 4);
            assert!(row.contains_rect(c), "cell {i}: {c:?} in {row:?}");
            if i > 0 {
                let gap = c.left() - cell_rect(row, i - 1, 4).right();
                let want = if i % 4 == 0 { GROUP_GAP } else { CELL_GAP };
                assert!((gap - want).abs() < 1e-4, "gap before {i} is {gap}");
            }
        }
        assert!((cell_rect(row, 15, 4).right() - row.right()).abs() < 1e-4);
    }

    #[test]
    fn the_row_fits_any_cell_count() {
        for count in [4, 8, 12, 16, 32] {
            let row = egui::Rect::from_min_size(ORIGIN, step_row_size(count, 4));
            let last = cell_rect(row, count - 1, 4);
            assert!((last.right() - row.right()).abs() < 1e-4, "{count}");
        }
    }

    #[test]
    fn a_click_cycles_off_default_accent_off() {
        let mut h = Harness::new(16);
        for want in [DEFAULT, ACCENT, 0] {
            let frames = click(&mut h, 5);
            let changed: Vec<_> = frames.iter().filter(|r| r.changed).collect();
            assert_eq!(changed.len(), 1, "one edit per click");
            assert_eq!(changed[0].gesture, GestureEdge::Instant);
            assert_eq!(h.steps[5], want);
        }
        assert!(h.steps.iter().all(|&s| s == 0));
    }

    #[test]
    fn a_click_on_an_in_between_velocity_clears_it() {
        let mut h = Harness::new(16);
        h.steps[2] = 57;
        click(&mut h, 2);
        assert_eq!(h.steps[2], 0);
        h.steps[3] = 126;
        click(&mut h, 3);
        assert_eq!(h.steps[3], 0);
    }

    #[test]
    fn the_cycle_never_sticks_when_the_default_is_already_127() {
        assert_eq!(next_velocity(0, 127), 127);
        assert_eq!(next_velocity(127, 127), 0);
        assert_eq!(next_velocity(0, 50), 50);
        assert_eq!(next_velocity(50, 50), 127);
        assert_eq!(next_velocity(127, 50), 0);
        assert_eq!(next_velocity(77, 50), 0);
    }

    #[test]
    fn a_right_click_clears_the_cell_and_opens_no_menu() {
        let mut h = Harness::new(16);
        h.steps[3] = 80;
        h.steps[4] = 90;
        let frames = click_with(&mut h, egui::PointerButton::Secondary, 3);
        let changed: Vec<_> = frames.iter().filter(|r| r.changed).collect();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].gesture, GestureEdge::Instant);
        assert_eq!(h.steps[3], 0);
        assert_eq!(h.steps[4], 90, "the neighbour is untouched");
        // A menu would be an Area on the context; the row opens none.
        assert!(!egui::Popup::is_any_open(&h.ctx));
    }

    #[test]
    fn a_right_click_on_an_off_cell_changes_nothing() {
        let mut h = Harness::new(16);
        let frames = click_with(&mut h, egui::PointerButton::Secondary, 3);
        assert!(frames.iter().all(|r| !r.changed));
    }

    #[test]
    fn a_vertical_drag_sets_one_cells_velocity_as_a_begin_then_continues() {
        let mut h = Harness::new(16);
        let frames = drag_up(&mut h, 4, 60.0, 6);
        let edges: Vec<_> = frames
            .iter()
            .filter(|r| r.changed)
            .map(|r| r.gesture)
            .collect();
        assert_eq!(edges.first(), Some(&GestureEdge::Begin), "{edges:?}");
        assert_eq!(
            edges.iter().filter(|e| **e == GestureEdge::Begin).count(),
            1,
            "{edges:?}"
        );
        assert!(
            edges[1..].iter().all(|e| *e == GestureEdge::Continue),
            "{edges:?}"
        );
        assert!(h.steps[4] > 20, "60 px up raised the cell: {}", h.steps[4]);
        for (i, &v) in h.steps.iter().enumerate().filter(|(i, _)| *i != 4) {
            assert_eq!(v, 0, "cell {i} stays off");
        }
    }

    #[test]
    fn a_drag_down_lowers_the_velocity_to_off_and_stops_there() {
        let mut h = Harness::new(16);
        h.steps[1] = 60;
        let start = h.center_of(1);
        let primary = egui::PointerButton::Primary;
        h.frame(vec![moved(start)]);
        h.frame(vec![button(primary, true, start)]);
        for k in 1..=8 {
            h.frame(vec![moved(start + egui::vec2(0.0, 30.0 * k as f32))]);
        }
        assert_eq!(h.steps[1], 0);
        assert!(h.steps[0] == 0 && h.steps[2] == 0);
    }

    #[test]
    fn a_drag_is_capped_at_127() {
        let mut h = Harness::new(16);
        h.steps[1] = 100;
        drag_up(&mut h, 1, 300.0, 10);
        assert_eq!(h.steps[1], 127);
    }

    #[test]
    fn dragging_across_cells_never_paints_them() {
        let mut h = Harness::new(16);
        let start = h.center_of(0);
        let primary = egui::PointerButton::Primary;
        h.frame(vec![moved(start)]);
        h.frame(vec![button(primary, true, start)]);
        for cell in 1..6 {
            h.frame(vec![moved(h.center_of(cell))]);
        }
        h.frame(vec![button(primary, false, h.center_of(5))]);
        assert!(h.steps[1..].iter().all(|&v| v == 0), "{:?}", h.steps);
    }

    #[test]
    fn cells_past_the_length_ignore_every_gesture() {
        let mut h = Harness::new(4);
        assert!(click(&mut h, 9).iter().all(|r| !r.changed));
        h.steps[9] = 50;
        assert!(click_with(&mut h, egui::PointerButton::Secondary, 9)
            .iter()
            .all(|r| !r.changed));
        assert!(drag_up(&mut h, 9, 60.0, 5).iter().all(|r| !r.changed));
        assert_eq!(h.steps[9], 50);
        assert!(h.steps.iter().enumerate().all(|(i, &v)| i == 9 || v == 0));
    }

    #[test]
    fn hovering_a_cell_reports_it_for_the_velocity_hover_text() {
        let mut h = Harness::new(4);
        h.frame(Vec::new());
        h.frame(vec![moved(h.center_of(2))]);
        let r = h.frame(Vec::new());
        assert_eq!(r.hovered_cell, Some(2));
        h.frame(vec![moved(h.center_of(9))]);
        let r = h.frame(Vec::new());
        assert_eq!(r.hovered_cell, None, "past the length");
    }

    #[test]
    fn the_row_works_on_a_slice_of_any_length() {
        let mut h = Harness::with_cells(8, 8);
        click(&mut h, 7);
        assert_eq!(h.steps[7], DEFAULT);
    }

    #[test]
    fn the_colour_law_has_five_cases() {
        let s = style();
        let d = 100;
        assert_eq!(cell_fill(0, d, &s), s.off_fill);
        assert_eq!(
            cell_fill(50, d, &s),
            crate::blend_color(s.off_fill, s.accent, 0.5)
        );
        assert_eq!(cell_fill(d, d, &s), s.accent);
        assert_eq!(
            cell_fill(114, d, &s),
            crate::blend_color(s.accent, level_top(s.accent), 14.0 / 27.0)
        );
        assert_eq!(cell_fill(127, d, &s), level_top(s.accent));
    }

    #[test]
    fn a_note_at_100_is_the_accent_and_127_near_white() {
        let (off, accent) = (egui::Color32::BLACK, egui::Color32::from_rgb(40, 90, 160));
        assert_eq!(level_fill(100, 100, off, accent), accent);
        assert_eq!(level_fill(127, 100, off, accent), level_top(accent));
        assert_ne!(level_top(accent), egui::Color32::WHITE, "not full white");
        assert_eq!(
            level_fill(50, 100, off, accent),
            crate::blend_color(off, accent, 0.5)
        );
    }

    #[test]
    fn changing_the_default_recolours_a_cell_without_touching_it() {
        let s = style();
        assert_eq!(cell_fill(80, 80, &s), s.accent);
        assert_ne!(cell_fill(80, 100, &s), s.accent);
        assert_eq!(cell_fill(127, 127, &s), s.accent);
    }

    #[test]
    fn a_gate_run_is_one_bar_coloured_by_its_first_cell() {
        let mut h = Harness::new(16);
        h.gate = true;
        h.steps[2] = 40;
        h.steps[3] = 127;
        h.steps[4] = 100;
        h.frame(Vec::new());
        let row = h.rect();
        let want = cell_fill(40, DEFAULT, &style());
        let bars: Vec<egui::Rect> = h
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == want => Some(r.rect),
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 1, "{bars:?}");
        assert!((bars[0].left() - cell_rect(row, 2, 4).left()).abs() < 1e-3);
        assert!((bars[0].right() - cell_rect(row, 4, 4).right()).abs() < 1e-3);
    }

    /// Presses on `cell`, drags it by `by` over `frames` frames, releases.
    fn drag_by(
        h: &mut Harness,
        cell: usize,
        by: egui::Vec2,
        frames: usize,
    ) -> Vec<StepRowResponse> {
        let start = h.center_of(cell);
        let primary = egui::PointerButton::Primary;
        let mut out = vec![
            h.frame(vec![moved(start)]),
            h.frame(vec![button(primary, true, start)]),
        ];
        let mut at = start;
        for k in 1..=frames {
            at = start + by * (k as f32 / frames as f32);
            out.push(h.frame(vec![moved(at)]));
        }
        out.push(h.frame(vec![button(primary, false, at)]));
        out
    }

    #[test]
    fn groups_follow_the_given_size() {
        for group in [3, 4, 6] {
            let row = egui::Rect::from_min_size(ORIGIN, step_row_size(12, group));
            for i in 1..12 {
                let gap = cell_rect(row, i, group).left() - cell_rect(row, i - 1, group).right();
                let want = if i % group == 0 { GROUP_GAP } else { CELL_GAP };
                assert!(
                    (gap - want).abs() < 1e-4,
                    "group {group}, gap before {i} is {gap}"
                );
            }
            assert!((cell_rect(row, 11, group).right() - row.right()).abs() < 1e-4);
        }
    }

    #[test]
    fn shift_and_an_upward_drag_raise_the_pitch_a_semitone_per_six_pixels() {
        let mut h = Harness::with_lanes(16);
        h.steps[2] = DEFAULT;
        h.shift = true;
        let frames = drag_by(&mut h, 2, egui::vec2(1.0, -18.0), 6);
        assert_eq!(h.pitch(2), 3);
        assert_eq!(h.pan(2), 0, "the axis is pitch only");
        assert_eq!(h.steps[2], DEFAULT, "velocity untouched");
        let edges: Vec<_> = frames
            .iter()
            .filter(|r| r.changed)
            .map(|r| r.gesture)
            .collect();
        assert_eq!(edges.first(), Some(&GestureEdge::Begin), "{edges:?}");
        assert!(
            edges[1..].iter().all(|e| *e == GestureEdge::Continue),
            "{edges:?}"
        );
        assert_eq!(
            frames.iter().filter(|r| r.audition == Some(2)).count(),
            3,
            "each semitone sounds"
        );
    }

    #[test]
    fn a_drag_shows_what_it_sets_beside_the_pointer() {
        let mut h = Harness::with_lanes(16);
        h.steps[2] = DEFAULT;
        h.shift = true;
        let frames = drag_by(&mut h, 2, egui::vec2(1.0, -18.0), 6);
        let shown: Vec<&str> = frames
            .iter()
            .filter_map(|r| r.drag_readout.as_deref())
            .collect();
        assert_eq!(shown.last(), Some(&"+3 st"), "{shown:?}");

        h.shift = false;
        let frames = drag_by(&mut h, 2, egui::vec2(0.0, -10.0), 4);
        assert!(frames
            .iter()
            .filter_map(|r| r.drag_readout.as_deref())
            .all(|t| t.starts_with("Velocity ")));
        assert_eq!(pan_text(-6), "L 30 %");
        assert_eq!(pan_text(0), "Centre");
    }

    #[test]
    fn a_sideways_shift_drag_pans_and_the_axis_stays_once_picked() {
        let mut h = Harness::with_lanes(16);
        h.steps[5] = DEFAULT;
        h.shift = true;
        // Mostly right first, then a wander upward that must not touch the pitch.
        let start = h.center_of(5);
        let primary = egui::PointerButton::Primary;
        h.frame(vec![moved(start)]);
        h.frame(vec![button(primary, true, start)]);
        h.frame(vec![moved(start + egui::vec2(8.0, 0.0))]);
        h.frame(vec![moved(start + egui::vec2(16.0, -30.0))]);
        h.frame(vec![button(
            primary,
            false,
            start + egui::vec2(16.0, -30.0),
        )]);
        assert_eq!(h.pan(5), 4, "16 px right is four 5 % steps");
        assert_eq!(h.pitch(5), 0);
    }

    #[test]
    fn pitch_and_pan_stop_at_their_ranges() {
        let mut h = Harness::with_lanes(16);
        h.steps[0] = DEFAULT;
        h.shift = true;
        drag_by(&mut h, 0, egui::vec2(0.0, -300.0), 10);
        assert_eq!(h.pitch(0), PITCH_RANGE);
        drag_by(&mut h, 1, egui::vec2(-300.0, 0.0), 10);
        assert_eq!(h.pan(1), -PAN_STEPS);
    }

    #[test]
    fn a_shift_drag_on_an_off_step_lights_it_at_the_default() {
        let mut h = Harness::with_lanes(16);
        h.shift = true;
        drag_by(&mut h, 3, egui::vec2(0.0, -12.0), 4);
        assert_eq!(h.steps[3], DEFAULT);
        assert_eq!(h.pitch(3), 2);
    }

    #[test]
    fn shift_click_resets_pitch_and_pan_and_keeps_the_velocity() {
        let mut h = Harness::with_lanes(16);
        h.steps[4] = 90;
        if let Some((pitch, pan)) = h.lanes.as_mut() {
            pitch[4] = 5;
            pan[4] = -3;
        }
        h.shift = true;
        let frames = click(&mut h, 4);
        assert_eq!((h.pitch(4), h.pan(4), h.steps[4]), (0, 0, 90));
        assert!(
            frames.iter().all(|r| r.audition.is_none()),
            "a reset is silent"
        );
        assert_eq!(frames.iter().filter(|r| r.changed).count(), 1);
        // A neutral step: nothing to reset, no edit.
        let frames = click(&mut h, 4);
        assert!(frames.iter().all(|r| !r.changed));
    }

    #[test]
    fn turning_a_step_off_neutralizes_its_pitch_and_pan() {
        let mut h = Harness::with_lanes(16);
        h.steps[6] = ACCENT;
        h.steps[7] = 60;
        if let Some((pitch, pan)) = h.lanes.as_mut() {
            pitch[6] = 4;
            pan[7] = 2;
        }
        click(&mut h, 6); // 127 cycles to off
        click_with(&mut h, egui::PointerButton::Secondary, 7);
        assert_eq!((h.pitch(6), h.pan(7)), (0, 0));
    }

    #[test]
    fn without_lanes_shift_is_an_ordinary_click_and_drag() {
        let mut h = Harness::new(16);
        h.shift = true;
        click(&mut h, 1);
        assert_eq!(h.steps[1], DEFAULT);
        drag_up(&mut h, 1, 30.0, 5);
        assert!(h.steps[1] > DEFAULT);
    }

    #[test]
    fn a_lighting_click_sounds_and_a_clearing_click_does_not() {
        let mut h = Harness::new(16);
        let sounded = |f: &[StepRowResponse]| f.iter().any(|r| r.audition == Some(2));
        assert!(sounded(&click(&mut h, 2)), "off to default");
        assert!(sounded(&click(&mut h, 2)), "default to the accent");
        assert!(!sounded(&click(&mut h, 2)), "the accent to off");
        h.steps[2] = 80;
        assert!(!sounded(&click_with(
            &mut h,
            egui::PointerButton::Secondary,
            2
        )));
    }

    #[test]
    fn a_velocity_drag_sounds_once_on_release() {
        let mut h = Harness::new(16);
        h.steps[3] = 50;
        let frames = drag_up(&mut h, 3, 40.0, 5);
        let sounded: Vec<usize> = frames
            .iter()
            .enumerate()
            .filter(|(_, r)| r.audition == Some(3))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(sounded, [frames.len() - 1], "only the release frame");
    }

    #[test]
    fn the_readout_names_only_what_is_off_neutral() {
        assert_eq!(step_readout(0, 3, 4), "Off");
        assert_eq!(step_readout(100, 0, 0), "Velocity 100");
        assert_eq!(step_readout(100, 3, 0), "Velocity 100 · +3 st");
        assert_eq!(step_readout(100, -2, 6), "Velocity 100 · -2 st · R 30 %");
        assert_eq!(step_readout(90, 0, -20), "Velocity 90 · L 100 %");
    }

    #[test]
    fn a_pitched_step_draws_a_cross_with_a_dot_and_a_neutral_one_nothing() {
        let mut h = Harness::with_lanes(16);
        h.steps[1] = DEFAULT;
        h.steps[2] = DEFAULT;
        if let Some((pitch, pan)) = h.lanes.as_mut() {
            pitch[1] = PITCH_RANGE;
            pan[1] = PAN_STEPS / 2;
        }
        h.frame(Vec::new());
        let dots: Vec<egui::Pos2> = h
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Circle(c) if c.fill == egui::Color32::WHITE => Some(c.center),
                _ => None,
            })
            .collect();
        assert_eq!(dots.len(), 1, "only the pitched step: {dots:?}");
        let cell = cell_rect(h.rect(), 1, 4);
        let body = egui::Rect::from_center_size(cell.center(), egui::vec2(CELL_WIDTH, CELL_HEIGHT));
        assert!(
            dots[0].y < body.center().y - 4.0,
            "an octave up is near the top"
        );
        assert!(dots[0].x > body.center().x, "panned right");
        assert!(body.contains(dots[0]));
        let lines = h
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::LineSegment { .. }))
            .count();
        assert!(lines >= 2, "both lines of the cross");
    }
}
