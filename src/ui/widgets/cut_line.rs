//! The Cut tool's vertical line, shared by the piano roll and the Tracks pane: a press stores
//! the anchor (and which button pressed) in egui temp memory under the widget's id; the owner
//! maps the pointer's y to its own rows and does its own cutting on release.

use eframe::egui;

use crate::span_edit::{self, SnapGrid};
use crate::ui::TimelineView;

/// How far the pointer must travel for a release to count as a drag, not a click.
const MIN_TRAVEL: f32 = 8.0;

/// A cut line being dragged: where it was pressed and whether the right button did it.
#[derive(Clone, Copy)]
pub(crate) struct CutPress {
    pub anchor: egui::Pos2,
    pub drop_shorter: bool,
}

/// A finished press: where it started and ended, as a click or a drag.
#[derive(Clone, Copy)]
pub(crate) struct CutEnd {
    pub anchor: egui::Pos2,
    pub at: egui::Pos2,
    pub drop_shorter: bool,
    /// Read by the Tracks pane, where a click cuts the clip under it; the piano roll cuts on
    /// either.
    #[cfg_attr(not(test), allow(dead_code))]
    pub click: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct CutLine {
    id: egui::Id,
}

impl CutLine {
    pub(crate) fn new(id: egui::Id) -> Self {
        Self { id }
    }

    /// Starts a cut line at `pos` (screen space); the right button drops each shorter part.
    pub(crate) fn press(&self, ctx: &egui::Context, pos: egui::Pos2, drop_shorter: bool) {
        let press = CutPress {
            anchor: pos,
            drop_shorter,
        };
        ctx.memory_mut(|m| m.data.insert_temp::<Option<CutPress>>(self.id, Some(press)));
    }

    /// Forgets the press without cutting anything.
    pub(crate) fn cancel(&self, ctx: &egui::Context) {
        ctx.memory_mut(|m| m.data.insert_temp::<Option<CutPress>>(self.id, None));
    }

    /// The press in progress, if any.
    pub(crate) fn pressed(&self, ctx: &egui::Context) -> Option<CutPress> {
        ctx.memory(|m| m.data.get_temp::<Option<CutPress>>(self.id))
            .flatten()
    }

    /// Ends the press at `cur`; the press is cleared either way.
    pub(crate) fn release(&self, ctx: &egui::Context, cur: egui::Pos2) -> Option<CutEnd> {
        let press = self.pressed(ctx)?;
        self.cancel(ctx);
        Some(CutEnd {
            anchor: press.anchor,
            at: cur,
            drop_shorter: press.drop_shorter,
            click: press.anchor.distance(cur) < MIN_TRAVEL,
        })
    }

    /// Where a cut at `x` falls: the pointer's beat, on the nearest grid line when `snap_on`
    /// (the caller decides that from `Controls::cut_snap`).
    pub(crate) fn cut_beat(
        view: TimelineView,
        rect: egui::Rect,
        x: f32,
        snap_on: bool,
        grid: SnapGrid,
    ) -> f32 {
        let beat = view.x_to_beat(rect, x).max(0.0);
        if snap_on {
            span_edit::snap(beat, grid, true).max(0.0)
        } else {
            beat
        }
    }

    /// The line at `x` from `top` to `bottom`.
    pub(crate) fn paint(painter: &egui::Painter, x: f32, top: f32, bottom: f32) {
        let stroke = egui::Stroke::new(
            crate::theme::BORDER_WIDTH,
            crate::theme::palette().selection_stroke,
        );
        painter.line_segment(
            [egui::pos2(x, top), egui::pos2(x, bottom)],
            stroke, // line, not a border: the cut line
        );
    }
}
