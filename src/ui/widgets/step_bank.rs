//! The Schrittmacher's step bank: sixteen painter-drawn cells in four groups of four, one
//! row of the step sequencer. A click cycles a cell (Off, Normal, Accent), a drag paints the
//! state the first cell took. The bank senses the drag itself (`StyleGuideAndTips.md`
//! section 19), so a drag started on a cell never falls through to a pane behind it.

#![allow(dead_code)] // until the Schrittmacher panel draws it
use super::*;
use crate::midi_generator::schrittmacher::{Step, STEPS};
use crate::midi_generator::GestureEdge;

const CELL_WIDTH: f32 = 14.0;
/// A hair between cells of one group.
const CELL_GAP: f32 = 2.0;
/// Between groups of four.
const GROUP_GAP: f32 = 7.0;
/// An accented cell fills the bank's height; the others are shorter.
const BANK_HEIGHT: f32 = 24.0;
const PLAIN_CELL_HEIGHT: f32 = 16.0;

/// What the bank did this frame.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct StepBankResponse {
    pub(crate) changed: bool,
    /// `Instant` for a click, `Begin` on the frame a drag first paints, `Continue` after.
    pub(crate) gesture: GestureEdge,
    pub(crate) right_clicked: bool,
}

/// The bank's size: the rect a caller allocates for [`step_bank`].
pub(crate) fn step_bank_size() -> egui::Vec2 {
    let groups = STEPS / 4;
    egui::vec2(
        STEPS as f32 * CELL_WIDTH
            + (STEPS - groups) as f32 * CELL_GAP
            + (groups - 1) as f32 * GROUP_GAP,
        BANK_HEIGHT,
    )
}

/// Where cell `i` starts, measured from the bank's left edge: every boundary inside a group
/// is a hair gap, every boundary between groups a wider one.
fn cell_left(i: usize) -> f32 {
    i as f32 * CELL_WIDTH + (i - i / 4) as f32 * CELL_GAP + (i / 4) as f32 * GROUP_GAP
}

fn cell_rect(bank: egui::Rect, i: usize) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(bank.left() + cell_left(i), bank.top()),
        egui::vec2(CELL_WIDTH, BANK_HEIGHT),
    )
}

/// The cell nearest to `x`; the gaps belong to a neighbour, so a drag never skips one.
fn cell_at(bank: egui::Rect, x: f32) -> usize {
    (0..STEPS)
        .min_by(|&a, &b| {
            let da = (cell_rect(bank, a).center().x - x).abs();
            let db = (cell_rect(bank, b).center().x - x).abs();
            da.total_cmp(&db)
        })
        .unwrap_or(0)
}

/// Draws the bank in `rect` (`step_bank_size()` big) and handles its clicks and drags.
/// Cells at or past `length` are hollow, grey and ignore the pointer. `gate_mode` draws a
/// run of lit cells as one bar; `playing_step` outlines the cell the song is on.
pub(crate) fn step_bank(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    steps: &mut [Step; STEPS],
    length: u8,
    gate_mode: bool,
    playing_step: Option<u8>,
    accent: egui::Color32,
) -> StepBankResponse {
    let length = (length as usize).clamp(1, STEPS);
    let id = ui
        .id()
        .with(("step_bank", rect.min.x.to_bits(), rect.min.y.to_bits()));
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());
    let mut out = StepBankResponse {
        changed: false,
        gesture: GestureEdge::Instant,
        right_clicked: response.secondary_clicked(),
    };

    // (state being painted, last cell painted): kept while the drag lasts.
    let paint_id = id.with("paint");
    if response.drag_started_by(egui::PointerButton::Primary) {
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .unwrap_or_else(|| rect.center());
        let first = cell_at(rect, origin.x);
        if first < length {
            let painted = steps[first].cycled();
            steps[first] = painted;
            out.changed = true;
            out.gesture = GestureEdge::Begin;
            ui.memory_mut(|m| m.data.insert_temp(paint_id, (painted, first)));
        }
    }
    if response.dragged_by(egui::PointerButton::Primary) {
        let held: Option<(Step, usize)> = ui.memory(|m| m.data.get_temp(paint_id));
        let pointer = ui.input(|i| i.pointer.interact_pos());
        if let (Some((painted, last)), Some(pointer)) = (held, pointer) {
            let now = cell_at(rect, pointer.x);
            let mut painted_any = false;
            let (from, to) = (last.min(now), last.max(now).min(length - 1));
            let span = if from <= to { from..to + 1 } else { 0..0 };
            for step in steps[span].iter_mut().filter(|s| **s != painted) {
                *step = painted;
                painted_any = true;
            }
            if painted_any && !out.changed {
                out.changed = true;
                out.gesture = GestureEdge::Continue;
            }
            ui.memory_mut(|m| m.data.insert_temp(paint_id, (painted, now)));
        }
    } else {
        ui.memory_mut(|m| m.data.remove::<(Step, usize)>(paint_id));
    }
    if response.clicked_by(egui::PointerButton::Primary) {
        if let Some(pointer) = response.interact_pointer_pos() {
            let cell = cell_at(rect, pointer.x);
            if cell < length {
                steps[cell] = steps[cell].cycled();
                out.changed = true;
                out.gesture = GestureEdge::Instant;
            }
        }
    }

    paint_bank(ui, rect, steps, length, gate_mode, playing_step, accent);
    out
}

fn paint_bank(
    ui: &egui::Ui,
    rect: egui::Rect,
    steps: &[Step; STEPS],
    length: usize,
    gate_mode: bool,
    playing_step: Option<u8>,
    accent: egui::Color32,
) {
    let painter = ui.painter_at(rect.expand(2.0));
    let visuals = ui.visuals();
    let text = visuals.widgets.noninteractive.fg_stroke.color;
    let outline = text.gamma_multiply(0.55);
    let past_length = text.gamma_multiply(0.18);
    let dim = crate::blend_color(visuals.extreme_bg_color, accent, 0.45);
    let plain_rect = |cell: egui::Rect| {
        egui::Rect::from_center_size(cell.center(), egui::vec2(cell.width(), PLAIN_CELL_HEIGHT))
    };

    let mut i = 0;
    while i < STEPS {
        let cell = cell_rect(rect, i);
        if i >= length {
            painter.rect_stroke(
                plain_rect(cell),
                2.0,
                egui::Stroke::new(1.0_f32, past_length),
            );
            i += 1;
            continue;
        }
        let step = steps[i];
        if !step.is_on() {
            painter.rect_stroke(plain_rect(cell), 2.0, egui::Stroke::new(1.0_f32, outline));
            i += 1;
            continue;
        }
        // Gate: a run of lit cells is one note, at the first cell's level.
        let mut last = i;
        if gate_mode {
            while last + 1 < length && steps[last + 1].is_on() {
                last += 1;
            }
        }
        let height = if step == Step::Accent {
            BANK_HEIGHT
        } else {
            PLAIN_CELL_HEIGHT
        };
        let bar = egui::Rect::from_min_max(
            egui::pos2(cell.left(), cell.center().y - height / 2.0),
            egui::pos2(
                cell_rect(rect, last).right(),
                cell.center().y + height / 2.0,
            ),
        );
        painter.rect_filled(bar, 2.0, if step == Step::Accent { accent } else { dim });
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

    if let Some(step) = playing_step.map(usize::from).filter(|&s| s < length) {
        painter.rect_stroke(
            cell_rect(rect, step).expand(1.0),
            3.0,
            egui::Stroke::new(1.5_f32, egui::Color32::WHITE),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_generator::schrittmacher::Step::{Accent, Normal, Off};

    /// Drives `step_bank` through real `ctx.run` frames.
    struct Harness {
        ctx: egui::Context,
        time: f64,
        steps: [Step; STEPS],
        length: u8,
    }

    const ORIGIN: egui::Pos2 = egui::pos2(20.0, 20.0);

    impl Harness {
        fn new(length: u8) -> Self {
            Self {
                ctx: egui::Context::default(),
                time: 0.0,
                steps: [Off; STEPS],
                length,
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> StepBankResponse {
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
            let (steps, length) = (&mut self.steps, self.length);
            let _ = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rect = egui::Rect::from_min_size(ORIGIN, step_bank_size());
                    response = Some(step_bank(
                        ui,
                        rect,
                        steps,
                        length,
                        false,
                        None,
                        egui::Color32::from_rgb(200, 120, 40),
                    ));
                });
            });
            response.expect("the bank was drawn")
        }
    }

    fn center_of(cell: usize) -> egui::Pos2 {
        let bank = egui::Rect::from_min_size(ORIGIN, step_bank_size());
        cell_rect(bank, cell).center()
    }

    fn moved(pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerMoved(pos)
    }

    fn button(pressed: bool, pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click(h: &mut Harness, cell: usize) -> Vec<StepBankResponse> {
        let at = center_of(cell);
        vec![
            h.frame(vec![moved(at)]),
            h.frame(vec![button(true, at)]),
            h.frame(vec![button(false, at)]),
        ]
    }

    /// Presses on `cells[0]`, moves through the rest one frame each, releases.
    fn drag_through(h: &mut Harness, cells: &[usize]) -> Vec<StepBankResponse> {
        let mut frames = vec![
            h.frame(vec![moved(center_of(cells[0]))]),
            h.frame(vec![button(true, center_of(cells[0]))]),
        ];
        for &cell in &cells[1..] {
            frames.push(h.frame(vec![moved(center_of(cell))]));
        }
        let last = center_of(*cells.last().unwrap());
        frames.push(h.frame(vec![button(false, last)]));
        frames
    }

    #[test]
    fn the_cells_sit_in_four_groups_of_four_inside_the_bank() {
        let bank = egui::Rect::from_min_size(ORIGIN, step_bank_size());
        for i in 0..STEPS {
            let c = cell_rect(bank, i);
            assert!(bank.contains_rect(c), "cell {i}: {c:?} in {bank:?}");
            if i > 0 {
                let gap = c.left() - cell_rect(bank, i - 1).right();
                let want = if i % 4 == 0 { GROUP_GAP } else { CELL_GAP };
                assert!((gap - want).abs() < 1e-4, "gap before {i} is {gap}");
            }
        }
        assert!((cell_rect(bank, STEPS - 1).right() - bank.right()).abs() < 1e-4);
    }

    #[test]
    fn a_click_cycles_off_normal_accent_off() {
        let mut h = Harness::new(16);
        for want in [Normal, Accent, Off] {
            let frames = click(&mut h, 5);
            let changed: Vec<_> = frames.iter().filter(|r| r.changed).collect();
            assert_eq!(changed.len(), 1, "one edit per click");
            assert_eq!(changed[0].gesture, GestureEdge::Instant);
            assert_eq!(h.steps[5], want);
        }
        assert!(h.steps.iter().all(|s| *s == Off));
    }

    #[test]
    fn a_drag_across_four_cells_is_one_begin_then_continues() {
        let mut h = Harness::new(16);
        let frames = drag_through(&mut h, &[0, 1, 2, 3]);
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
        assert_eq!(&h.steps[..4], &[Normal; 4]);
        assert_eq!(h.steps[4], Off, "the drag stopped at cell 3");
    }

    #[test]
    fn a_drag_paints_the_state_the_first_cell_took_over_cells_in_other_states() {
        let mut h = Harness::new(16);
        h.steps[0] = Normal; // takes Accent
        h.steps[1] = Accent; // already the painted state
        h.steps[2] = Off;
        drag_through(&mut h, &[0, 1, 2, 3]);
        assert_eq!(&h.steps[..4], &[Accent; 4]);
    }

    #[test]
    fn a_fast_drag_does_not_skip_the_cells_between() {
        let mut h = Harness::new(16);
        drag_through(&mut h, &[2, 9]);
        assert_eq!(&h.steps[2..10], &[Normal; 8]);
        assert_eq!(h.steps[1], Off);
        assert_eq!(h.steps[10], Off);
    }

    #[test]
    fn cells_past_the_length_ignore_clicks_and_drags() {
        let mut h = Harness::new(4);
        let frames = click(&mut h, 9);
        assert!(frames.iter().all(|r| !r.changed));
        drag_through(&mut h, &[2, 3, 4, 5, 6]);
        assert_eq!(&h.steps[..4], &[Off, Off, Normal, Normal]);
        assert!(h.steps[4..].iter().all(|s| *s == Off), "{:?}", h.steps);
    }

    #[test]
    fn a_right_click_is_reported_and_changes_nothing() {
        let mut h = Harness::new(16);
        let at = center_of(3);
        h.frame(vec![moved(at)]);
        let secondary = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let down = h.frame(vec![secondary(true)]);
        let up = h.frame(vec![secondary(false)]);
        assert!(down.right_clicked || up.right_clicked);
        assert!(!down.changed && !up.changed);
        assert_eq!(h.steps, [Off; STEPS]);
    }
}
