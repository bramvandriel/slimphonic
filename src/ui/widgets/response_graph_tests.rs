//! Test-only: the response graph's column rules: a sampled column's line is the power average of
//! its eight samples with a band from their lowest to their highest, and a blend between two
//! columns is taken in the drawn dB domain.

use eframe::egui;

use super::response_graph::{blend, response_columns, sampled, Spread};

fn rect() -> egui::Rect {
    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 100.0))
}

/// The dB a y on the graph stands for (the fixed -36..+36 axis).
fn db_at(y: f32) -> f32 {
    (rect().bottom() - y) / rect().height() * 72.0 - 36.0
}

#[test]
fn a_column_draws_the_power_average_with_a_band_from_its_lowest_to_its_highest() {
    // (name, the level of an odd call, of an even call, the line's, lowest and highest dB): the
    // response is a function of the call's number, so every column alternates or stays put.
    let table = [
        ("alternating 1 and 0", 1.0, 0.0, [-3.0, -36.0, 0.0]),
        ("constant 0.5", 0.5, 0.5, [-6.02, -6.02, -6.02]),
    ];
    for (name, odd, even, [line, lowest, highest]) in table {
        let calls = std::cell::Cell::new(0);
        let columns = response_columns(
            rect(),
            sampled(|_| {
                calls.set(calls.get() + 1);
                if calls.get() % 2 == 0 {
                    even
                } else {
                    odd
                }
            }),
        );
        for i in 0..columns.line.len() {
            for (points, want) in [
                (&columns.line, line),
                (&columns.lowest, lowest),
                (&columns.highest, highest),
            ] {
                let db = db_at(points[i].y);
                assert!(
                    (db - want).abs() < 1.0,
                    "{name}: column {i} is {db} dB, want {want}"
                );
            }
        }
    }
}

#[test]
fn a_blend_runs_through_the_axis_floor_for_a_notch_instead_of_minus_infinity() {
    let level = |h| Spread {
        mean: h,
        lowest: h,
        highest: h,
    };
    // Halfway between a dead notch (the floor, -36 dB) and 0 dB is -18 dB.
    let half = blend(level(0.0), level(1.0), 0.5);
    assert!((20.0 * half.mean.log10() + 18.0).abs() < 0.01, "{half:?}");
}
