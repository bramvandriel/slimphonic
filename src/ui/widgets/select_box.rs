//! The rubber-band select box shared by the piano roll and the Tracks pane:
//! a press stores an anchor in egui temp memory under the widget's id, and
//! the box only exists once the pointer has travelled `MIN_TRAVEL`, so a
//! slightly sloppy click stays a click.

use eframe::egui;

/// How far the pointer must travel before a press becomes a box. egui's own
/// click/drag split (6 px, or any press held past 0.8 s) turned a sloppy
/// click into a box that did nothing.
const MIN_TRAVEL: f32 = 8.0;

#[derive(Clone, Copy)]
pub(crate) struct SelectBox {
    id: egui::Id,
}

impl SelectBox {
    pub(crate) fn new(id: egui::Id) -> Self {
        Self { id }
    }

    /// Starts a box at `pos` (screen space).
    pub(crate) fn press(&self, ctx: &egui::Context, pos: egui::Pos2) {
        ctx.memory_mut(|m| m.data.insert_temp::<Option<egui::Pos2>>(self.id, Some(pos)));
    }

    /// Forgets the anchor without selecting anything.
    pub(crate) fn cancel(&self, ctx: &egui::Context) {
        ctx.memory_mut(|m| m.data.insert_temp::<Option<egui::Pos2>>(self.id, None));
    }

    pub(crate) fn anchor(&self, ctx: &egui::Context) -> Option<egui::Pos2> {
        ctx.memory(|m| m.data.get_temp::<Option<egui::Pos2>>(self.id))
            .flatten()
    }

    /// The box so far, once the pointer at `cur` is past `MIN_TRAVEL`.
    pub(crate) fn drag_rect(&self, ctx: &egui::Context, cur: egui::Pos2) -> Option<egui::Rect> {
        let anchor = self.anchor(ctx)?;
        (anchor.distance(cur) >= MIN_TRAVEL).then(|| egui::Rect::from_two_pos(anchor, cur))
    }

    /// Ends the box at `cur`: `Some` when it travelled, `None` when it was a
    /// click. The anchor is cleared either way.
    pub(crate) fn release(&self, ctx: &egui::Context, cur: egui::Pos2) -> Option<egui::Rect> {
        let rect = self.drag_rect(ctx, cur);
        self.cancel(ctx);
        rect
    }

    pub(crate) fn paint(painter: &egui::Painter, rect: egui::Rect) {
        let highlight = crate::theme::palette().drag_drop_highlight;
        painter.rect_filled(rect, 0.0, highlight.gamma_multiply(0.15));
        painter.rect_stroke(
            rect,
            0.0,
            egui::Stroke::new(1.0_f32, highlight),
            egui::StrokeKind::Inside,
        );
    }
}
