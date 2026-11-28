use super::*;
use crate::piano_roll::{HIGH_NOTE, KEY_COL_WIDTH, LOW_NOTE, ROW_H};
use crate::ui::panel_probe::painted_shapes;
use crate::ui::widgets::{is_black_key, BLACK_KEY, WHITE_KEY};

const WIDTH: f32 = 400.0;

/// The row loop as the piano roll drew it before `draw_key_row` existed, kept as the reference
/// the shared painter must match shape for shape.
#[allow(clippy::too_many_arguments)]
fn the_old_row_body(
    painter: &egui::Painter,
    origin: egui::Pos2,
    note: u8,
    visuals: &egui::Visuals,
    tint: &SoundingTint,
    active: bool,
    override_name: Option<&str>,
    note_key: Option<NoteKey>,
) {
    let full = egui::Rect::from_min_size(origin, egui::vec2(WIDTH, 1000.0));
    let keys_right = full.left() + KEY_COL_WIDTH;
    let row_top = full.top() + (HIGH_NOTE as i32 - note as i32) as f32 * ROW_H;
    let key_rect = egui::Rect::from_min_size(
        egui::pos2(full.left(), row_top),
        egui::vec2(KEY_COL_WIDTH, ROW_H),
    );
    let grid_row_rect = egui::Rect::from_min_size(
        egui::pos2(keys_right, row_top),
        egui::vec2(full.right() - keys_right, ROW_H),
    );
    let black = is_black_key(note);
    painter.rect_filled(key_rect, 0.0, if black { BLACK_KEY } else { WHITE_KEY });
    painter.rect_filled(
        grid_row_rect,
        0.0,
        if black {
            visuals.extreme_bg_color
        } else {
            visuals.faint_bg_color
        },
    );
    if active {
        painter.rect_filled(
            key_rect,
            0.0,
            if black {
                tint.black_key
            } else {
                tint.white_key
            },
        );
        painter.rect_filled(grid_row_rect, 0.0, tint.row);
    }
    painter.line_segment(
        [
            egui::pos2(key_rect.left(), key_rect.bottom()),
            egui::pos2(key_rect.right(), key_rect.bottom()),
        ],
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(140)),
    );
    if note.is_multiple_of(12) {
        painter.line_segment(
            [
                egui::pos2(full.left(), row_top),
                egui::pos2(full.right(), row_top),
            ],
            egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
        );
    }
    if note.is_multiple_of(12) || override_name.is_some() {
        let label_color = if black {
            egui::Color32::from_gray(180)
        } else {
            egui::Color32::from_gray(25)
        };
        painter.text(
            egui::pos2(full.left() + 4.0, row_top + 1.0),
            egui::Align2::LEFT_TOP,
            override_name
                .map(str::to_string)
                .unwrap_or_else(|| note_name_in_key(note, note_key)),
            crate::fonts::small_font(),
            label_color,
        );
    }
}

#[test]
fn the_shared_key_row_painter_draws_the_shapes_the_inline_row_loop_drew() {
    let key = Some((0u8, crate::computer_keyboard::KeyboardScale::ALL[0]));
    let axis = PitchAxis::Piano;
    for (active, named) in [(false, false), (true, false), (false, true), (true, true)] {
        let draw = |old: bool| {
            painted_shapes(|ui| {
                let visuals = ui.visuals().clone();
                let tint = SoundingTint::of(crate::theme::palette().clip_fill);
                let look = KeyRowLook {
                    axis,
                    visuals: &visuals,
                    tint,
                    note_key: key,
                };
                let origin = ui.max_rect().min + egui::vec2(3.5, 2.25);
                let painter = ui.painter();
                for note in LOW_NOTE..=HIGH_NOTE {
                    let name = (named && note % 5 == 0).then_some("Kick");
                    if old {
                        the_old_row_body(painter, origin, note, &visuals, &tint, active, name, key);
                    } else {
                        let (top, bottom) = axis.span(note);
                        let top = origin.y + top;
                        let bottom = top + (bottom - axis.span(note).0);
                        let right = origin.x + KEY_COL_WIDTH;
                        let key_rect = egui::Rect::from_min_max(
                            egui::pos2(origin.x, top),
                            egui::pos2(right, bottom),
                        );
                        let grid_row = egui::Rect::from_min_max(
                            egui::pos2(right, top),
                            egui::pos2(origin.x + WIDTH, bottom),
                        );
                        draw_key_row(painter, key_rect, grid_row, note, &look, active, name);
                    }
                }
            })
        };
        let (old, new) = (draw(true), draw(false));
        assert!(old.len() > 3 * 116, "the rows were drawn: {}", old.len());
        assert_eq!(old, new, "active {active}, named {named}");
    }
}
