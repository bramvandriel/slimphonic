use super::*;

const ROW_HEIGHT: f32 = crate::settings::TrackLayoutConfig::DEFAULT.standard_height;

/// The Mute/Solo block used to sit in `ui.scope`, which paints
/// top-anchored in the full row height; this checks it ends up
/// centered in a 38px row.
#[test]
fn mute_solo_block_is_vertically_centered_in_its_row() {
    const MUTE_BTN_HEIGHT: f32 = 15.0;
    const SOLO_BTN_HEIGHT: f32 = KNOB_SIZE - MUTE_BTN_HEIGHT - 1.0;

    let ctx = crate::fonts::context();
    let mut row_top = 0.0_f32;
    let mut block_top = 0.0_f32;
    let mut block_bottom = 0.0_f32;
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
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
