//! The `label ... controls` row of a form dialog: the label left in a fixed column, the
//! controls right-aligned in the rest. Shared by the Export dialog and the Bus window.

use eframe::egui;

/// A cell of exactly `size` with `layout`; what `add` drew may not leave it.
pub(crate) fn fixed_cell<R>(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    layout: egui::Layout,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, egui::Rect) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    let result = add(&mut child);
    (result, child.min_rect())
}

/// One row: the label left-aligned in a column `label_w` wide, the controls right-aligned in
/// the next `right_w` (added right to left, so the first thing `add` adds sits at the right
/// edge). Returns what the label and the controls drew, as rects.
pub(crate) fn form_row(
    ui: &mut egui::Ui,
    label_w: f32,
    right_w: f32,
    row_h: f32,
    label: impl FnOnce(&mut egui::Ui),
    add: impl FnOnce(&mut egui::Ui),
) -> (egui::Rect, egui::Rect) {
    ui.horizontal(|ui| {
        let (_, label_rect) = fixed_cell(
            ui,
            egui::vec2(label_w, row_h),
            egui::Layout::left_to_right(egui::Align::Center),
            label,
        );
        let (_, right_rect) = fixed_cell(
            ui,
            egui::vec2(right_w, row_h),
            egui::Layout::right_to_left(egui::Align::Center),
            add,
        );
        (label_rect, right_rect)
    })
    .inner
}

/// A small dialog's option row: the label left in a narrow column, the controls (added right
/// to left) in all the rest.
pub(crate) fn option_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    const LABEL_WIDTH: f32 = 80.0;
    let right_w = ui.available_width() - LABEL_WIDTH - ui.spacing().item_spacing.x;
    let row_h = ui.spacing().interact_size.y;
    let label = |ui: &mut egui::Ui| {
        ui.label(label);
    };
    form_row(ui, LABEL_WIDTH, right_w, row_h, label, add);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_row_right_aligns_the_control() {
        let ctx = egui::Context::default();
        let mut seen = None;
        let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let mut control = egui::Rect::NOTHING;
                let start = ui.cursor().left();
                let gap = ui.spacing().item_spacing.x;
                form_row(
                    ui,
                    64.0,
                    200.0,
                    26.0,
                    |ui| {
                        ui.label("Port");
                    },
                    |ui| {
                        control = ui.allocate_space(egui::vec2(60.0, 20.0)).1;
                    },
                );
                seen = Some((control, start + 64.0 + gap + 200.0));
            });
        });
        let (control, column_right) = seen.unwrap();
        assert_eq!(control.right(), column_right);
        assert!(control.width() < 200.0, "narrower than its column");
    }
}
