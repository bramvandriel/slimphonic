use super::*;

const ROW_HEIGHT: f32 = crate::settings::TrackLayoutConfig::DEFAULT.standard_height;

/// The Mute/Solo block used to sit in `ui.scope`, which paints
/// top-anchored in the full row height; this checks it ends up
/// centered in a 38px row.
#[test]
fn mute_solo_block_is_vertically_centered_in_its_row() {
    use super::header::{MUTE_BTN_HEIGHT, MUTE_SOLO_GAP, SOLO_BTN_HEIGHT};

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
                        ui.spacing_mut().item_spacing.y = MUTE_SOLO_GAP;
                        ui.spacing_mut().interact_size = egui::Vec2::ZERO;
                        ui.spacing_mut().button_padding = egui::Vec2::ZERO;
                        ui.vertical(|ui| {
                            // The real buttons, at their real font size: a stock button
                            // grows to its text's height.
                            let button = |ui: &mut egui::Ui, h: f32, glyph: &str| {
                                crate::ui::widgets::daw_toggle_button(
                                    ui,
                                    egui::vec2(MUTE_COL_WIDTH, h),
                                    false,
                                    glyph,
                                    Some(8.0),
                                    egui::Color32::RED,
                                )
                            };
                            let r1 = button(ui, MUTE_BTN_HEIGHT, "M");
                            let r2 = button(ui, SOLO_BTN_HEIGHT, "S");
                            assert_eq!(
                                r2.rect.bottom() - r1.rect.top(),
                                KNOB_SIZE,
                                "the drawn pair spans exactly a lone Mute"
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

/// The pair (Mute, gap, Solo) spans exactly a take track's lone Mute, `KNOB_SIZE`, with two
/// equal whole-pixel buttons.
#[test]
fn the_mute_solo_pair_spans_exactly_one_lone_mute() {
    use super::header::{MUTE_BTN_HEIGHT, MUTE_SOLO_GAP, SOLO_BTN_HEIGHT};
    assert_eq!(MUTE_BTN_HEIGHT, SOLO_BTN_HEIGHT);
    assert_eq!(MUTE_BTN_HEIGHT.fract(), 0.0, "whole pixels");
    assert_eq!(MUTE_BTN_HEIGHT + MUTE_SOLO_GAP + SOLO_BTN_HEIGHT, KNOB_SIZE);
}
