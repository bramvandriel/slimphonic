//! The Edit / Paint / Cut / Listen tool pills, shared by the piano roll and the Tracks view: the tool,
//! its glyph, its number key and the pill group. Each owner words its own hover texts.

use super::{pill_painted, pill_width};
use crate::ui::icons;
use eframe::egui;

/// What a drag on empty space does. Not saved: every owner starts in Edit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum EditTool {
    /// A drag on empty space draws a selection box.
    #[default]
    Edit,
    /// A drag on empty space lays material back to back.
    Paint,
    /// A click splits, a drag draws a cut line.
    Cut,
    /// A press and hold plays from the grid line at or left of the pointer; nothing is edited.
    Listen,
}

impl EditTool {
    /// The pills' order, which is also the number keys' (1, 2, 3, 4).
    pub(crate) const ALL: [EditTool; 4] = [
        EditTool::Edit,
        EditTool::Paint,
        EditTool::Cut,
        EditTool::Listen,
    ];

    /// Whether a primary press may change the song's material: every tool but Listen.
    pub(crate) fn edits(self) -> bool {
        self != EditTool::Listen
    }

    /// The glyph on the pill (a pen, a brush, a knife, a speaker); the hover text names the
    /// tool.
    pub(crate) fn icon(self) -> icons::PaintedIcon {
        match self {
            EditTool::Edit => icons::PaintedIcon::Pen,
            EditTool::Paint => icons::PaintedIcon::Brush,
            EditTool::Cut => icons::PaintedIcon::Knife,
            EditTool::Listen => icons::PaintedIcon::Speaker,
        }
    }

    pub(crate) fn key(self) -> egui::Key {
        match self {
            EditTool::Edit => egui::Key::Num1,
            EditTool::Paint => egui::Key::Num2,
            EditTool::Cut => egui::Key::Num3,
            EditTool::Listen => egui::Key::Num4,
        }
    }

    /// The tool whose number key was pressed this frame, with no modifier held.
    pub(crate) fn pressed(ctx: &egui::Context) -> Option<EditTool> {
        ctx.input(|i| {
            let plain = !i.modifiers.command && !i.modifiers.alt && !i.modifiers.shift;
            EditTool::ALL
                .into_iter()
                .find(|t| plain && i.key_pressed(t.key()))
        })
    }
}

/// The space between two tool pills.
const TOOL_PILL_GAP: f32 = 2.0;

/// How wide the group `tool_pills` draws is.
pub(crate) fn tool_pills_width(ui: &egui::Ui) -> f32 {
    let count = EditTool::ALL.len() as f32;
    count * pill_width(ui, icons::TOOL_PILL_SLOT) + (count - 1.0) * TOOL_PILL_GAP
}

/// One glyph pill per tool, the current one lit, side by side as one group. Each is as wide
/// as a pill around `icons::TOOL_PILL_SLOT`. `hovers` follow `EditTool::ALL`. Returns the
/// pills' rects in that order.
pub(crate) fn tool_pills(
    ui: &mut egui::Ui,
    tool: &mut EditTool,
    hovers: [&str; EditTool::ALL.len()],
) -> [egui::Rect; EditTool::ALL.len()] {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = TOOL_PILL_GAP;
        let height = ui.spacing().interact_size.y;
        let size = egui::vec2(pill_width(ui, icons::TOOL_PILL_SLOT), height);
        let accent = crate::theme::palette().daw_accent;
        let mut rects = [egui::Rect::NOTHING; EditTool::ALL.len()];
        for (t, (rect, hover)) in EditTool::ALL.into_iter().zip(rects.iter_mut().zip(hovers)) {
            let pill = pill_painted(
                ui,
                size,
                *tool == t,
                accent,
                true,
                |painter, rect, color| {
                    let glyph = egui::Rect::from_center_size(
                        rect.center(),
                        egui::Vec2::splat(height - 4.0),
                    );
                    icons::paint_icon(painter, glyph, t.icon(), color);
                },
            );
            *rect = pill.rect;
            if pill.on_hover_text(hover).clicked() {
                *tool = t;
            }
        }
        rects
    })
    .inner
}
