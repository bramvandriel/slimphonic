//! A step sequencer row: painter-drawn cells in groups of four, each holding a velocity
//! (0 = off). The DAW's mouse conventions: a left click cycles a cell off, default, accent,
//! off; a right click clears it (no menu); a vertical left-drag sets that one cell's
//! velocity like turning a knob. The row senses the drag itself (`StyleGuideAndTips.md`
//! section 19), so a drag started on a cell never falls through to a pane behind it.
//! Nothing here knows the Schrittmacher: the cycle's target velocities come in as
//! parameters, and the slice may be any length.

use super::*;
use crate::midi_generator::GestureEdge;

const CELL_WIDTH: f32 = 14.0;
/// A hair between cells of one group.
const CELL_GAP: f32 = 2.0;
/// Between groups of four.
const GROUP_GAP: f32 = 7.0;
/// The row's height, which is the hit area's.
const ROW_HEIGHT: f32 = 24.0;
const CELL_HEIGHT: f32 = 16.0;
/// A cell's drag moves its velocity by this share of the range per pixel: the knob's.
const DRAG_FRACTION_PER_PIXEL: f32 = 0.6 / 100.0;
const MAX_VELOCITY: u8 = 127;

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
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct StepRowResponse {
    pub(crate) changed: bool,
    /// `Instant` for a click or clear, `Begin` on the frame a drag first changes its cell,
    /// `Continue` after.
    pub(crate) gesture: GestureEdge,
    /// The cell under the pointer, if it is within the row's length.
    pub(crate) hovered_cell: Option<usize>,
}

/// The rect a caller allocates for a row of `count` cells.
pub(crate) fn step_row_size(count: usize) -> egui::Vec2 {
    let groups = count.div_ceil(4);
    egui::vec2(
        count as f32 * CELL_WIDTH
            + (count - groups) as f32 * CELL_GAP
            + groups.saturating_sub(1) as f32 * GROUP_GAP,
        ROW_HEIGHT,
    )
}

/// Where cell `i` starts, measured from the row's left edge: every boundary inside a group
/// is a hair gap, every boundary between groups a wider one.
fn cell_left(i: usize) -> f32 {
    i as f32 * CELL_WIDTH + (i - i / 4) as f32 * CELL_GAP + (i / 4) as f32 * GROUP_GAP
}

fn cell_rect(row: egui::Rect, i: usize) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(row.left() + cell_left(i), row.top()),
        egui::vec2(CELL_WIDTH, ROW_HEIGHT),
    )
}

/// The cell nearest to `x`; the gaps belong to a neighbour.
fn cell_at(row: egui::Rect, count: usize, x: f32) -> usize {
    (0..count)
        .min_by(|&a, &b| {
            let da = (cell_rect(row, a).center().x - x).abs();
            let db = (cell_rect(row, b).center().x - x).abs();
            da.total_cmp(&db)
        })
        .unwrap_or(0)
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

/// A cell's interior: off is `off_fill`; below the default the accent fades in from it; the
/// default is the accent; above it the accent lightens to white at 127.
pub(crate) fn cell_fill(velocity: u8, default: u8, style: &StepRowStyle) -> egui::Color32 {
    let default = default.clamp(1, MAX_VELOCITY);
    let velocity = velocity.min(MAX_VELOCITY);
    if velocity == 0 {
        style.off_fill
    } else if velocity < default {
        crate::blend_color(
            style.off_fill,
            style.accent,
            f32::from(velocity) / f32::from(default),
        )
    } else if velocity == default {
        style.accent
    } else {
        crate::blend_color(
            style.accent,
            egui::Color32::WHITE,
            f32::from(velocity - default) / f32::from(MAX_VELOCITY - default),
        )
    }
}

/// A cell being dragged: where its velocity is, unrounded, and whether the gesture has
/// changed anything yet (its `Begin` was sent).
#[derive(Clone, Copy)]
struct CellDrag {
    cell: usize,
    raw: f32,
    begun: bool,
}

/// Draws the row in `rect` (`step_row_size(steps.len())` big) and handles its pointer.
/// Cells at or past `length` are hollow, grey and ignore the pointer. A left click
/// cycles off, `default_velocity`, 127 (the accent). `gate_mode` draws a run of lit
/// cells as one bar coloured by its first cell; `playing` outlines the cell the song is on.
#[allow(clippy::too_many_arguments)]
pub(crate) fn step_row(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    steps: &mut [u8],
    length: usize,
    default_velocity: u8,
    gate_mode: bool,
    playing: Option<usize>,
    style: &StepRowStyle,
) -> StepRowResponse {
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
    };
    let cell_under = |pos: egui::Pos2| Some(cell_at(rect, count, pos.x)).filter(|&c| c < length);

    let drag_id = id.with("drag");
    if response.drag_started_by(egui::PointerButton::Primary) {
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .unwrap_or_else(|| rect.center());
        let drag = cell_under(origin).map(|cell| CellDrag {
            cell,
            raw: f32::from(steps[cell]),
            begun: false,
        });
        ui.memory_mut(|m| match drag {
            Some(d) => m.data.insert_temp(drag_id, d),
            None => m.data.remove::<CellDrag>(drag_id),
        });
    }
    if response.dragged_by(egui::PointerButton::Primary) {
        if let Some(mut drag) = ui.memory(|m| m.data.get_temp::<CellDrag>(drag_id)) {
            let range = f32::from(MAX_VELOCITY);
            drag.raw = (drag.raw - response.drag_delta().y * DRAG_FRACTION_PER_PIXEL * range)
                .clamp(0.0, range);
            let velocity = drag.raw.round() as u8;
            if velocity != steps[drag.cell] {
                steps[drag.cell] = velocity;
                out.changed = true;
                out.gesture = if drag.begun {
                    GestureEdge::Continue
                } else {
                    GestureEdge::Begin
                };
                drag.begun = true;
            }
            out.hovered_cell = Some(drag.cell);
            ui.memory_mut(|m| m.data.insert_temp(drag_id, drag));
        }
    } else {
        ui.memory_mut(|m| m.data.remove::<CellDrag>(drag_id));
    }
    if response.clicked_by(egui::PointerButton::Primary) {
        if let Some(cell) = response.interact_pointer_pos().and_then(cell_under) {
            steps[cell] = next_velocity(steps[cell], default_velocity);
            out.changed = true;
            out.gesture = GestureEdge::Instant;
        }
    }
    // `secondary_clicked()` doesn't fire reliably for a `click_and_drag` interact (the
    // knob's own note), so the raw pointer event is checked against the hovered cell.
    if response.hovered() && ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Secondary))
    {
        if let Some(cell) = response.hover_pos().and_then(cell_under) {
            if steps[cell] != 0 {
                steps[cell] = 0;
                out.changed = true;
                out.gesture = GestureEdge::Instant;
            }
        }
    }
    if out.hovered_cell.is_none() {
        out.hovered_cell = response.hover_pos().and_then(cell_under);
    }
    if let Some(cell) = out.hovered_cell {
        let text = match steps[cell] {
            0 => "Off".to_string(),
            v => format!("Velocity {v}"),
        };
        response.on_hover_text(text);
    }

    paint_row(
        ui,
        rect,
        steps,
        length,
        default_velocity,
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
    length: usize,
    default: u8,
    gate_mode: bool,
    playing: Option<usize>,
    style: &StepRowStyle,
) {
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
            painter.rect_stroke(cell_body(cell), 2.0, past_length);
            i += 1;
            continue;
        }
        let velocity = steps[i];
        if velocity == 0 {
            painter.rect_filled(cell_body(cell), 2.0, style.off_fill);
            painter.rect_stroke(cell_body(cell), 2.0, outline);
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
        painter.rect_stroke(bar, 2.0, outline);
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
        i = last + 1;
    }

    // The marker is the cell's own outline in white: same size and rounding as the
    // cell, so it reads as the lit cell, not as a frame around it.
    if let Some(step) = playing.filter(|&s| s < length) {
        painter.rect_stroke(
            cell_body(cell_rect(rect, step)),
            2.0,
            egui::Stroke::new(1.5_f32, egui::Color32::WHITE),
        );
    }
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
        length: usize,
        gate: bool,
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    const ORIGIN: egui::Pos2 = egui::pos2(20.0, 20.0);

    impl Harness {
        fn with_cells(count: usize, length: usize) -> Self {
            Self {
                ctx: egui::Context::default(),
                time: 0.0,
                steps: vec![0; count],
                length,
                gate: false,
                shapes: Vec::new(),
            }
        }

        fn new(length: usize) -> Self {
            Self::with_cells(16, length)
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> StepRowResponse {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 100.0),
                )),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut response = None;
            let (steps, length, gate) = (&mut self.steps, self.length, self.gate);
            let output = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rect = egui::Rect::from_min_size(ORIGIN, step_row_size(steps.len()));
                    response = Some(step_row(
                        ui,
                        rect,
                        steps,
                        length,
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
            egui::Rect::from_min_size(ORIGIN, step_row_size(self.steps.len()))
        }

        fn center_of(&self, cell: usize) -> egui::Pos2 {
            cell_rect(self.rect(), cell).center()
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
            let c = cell_rect(row, i);
            assert!(row.contains_rect(c), "cell {i}: {c:?} in {row:?}");
            if i > 0 {
                let gap = c.left() - cell_rect(row, i - 1).right();
                let want = if i % 4 == 0 { GROUP_GAP } else { CELL_GAP };
                assert!((gap - want).abs() < 1e-4, "gap before {i} is {gap}");
            }
        }
        assert!((cell_rect(row, 15).right() - row.right()).abs() < 1e-4);
    }

    #[test]
    fn the_row_fits_any_cell_count() {
        for count in [4, 8, 12, 16, 32] {
            let row = egui::Rect::from_min_size(ORIGIN, step_row_size(count));
            let last = cell_rect(row, count - 1);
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
        assert!(!h.ctx.memory(|m| m.any_popup_open()));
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
            crate::blend_color(s.accent, egui::Color32::WHITE, 14.0 / 27.0)
        );
        assert_eq!(cell_fill(127, d, &s), egui::Color32::WHITE);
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
        assert!((bars[0].left() - cell_rect(row, 2).left()).abs() < 1e-3);
        assert!((bars[0].right() - cell_rect(row, 4).right()).abs() < 1e-3);
    }
}
