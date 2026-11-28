//! Every waveform's height goes through `waveform_scale`: the lane painter and the shared
//! peaks painter, gain before the law, and the law as the one thing that decides.

use super::lane_draw::paint_waveform_columns;
use crate::ui::widgets::{waveform_peaks_ui, waveform_peaks_with, waveform_rms_with};

const COLOR: egui::Color32 = egui::Color32::from_rgb(10, 200, 30);
/// A plot 102 high: the half height is exactly 50 pixels.
const PLOT: egui::Rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 102.0));
const HALF: f32 = 50.0;
const MID: f32 = 51.0;

/// The bars `draw` paints in `COLOR`.
fn bars(mut draw: impl FnMut(&mut egui::Ui)) -> Vec<egui::Rect> {
    let ctx = crate::fonts::context();
    let output = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| draw(ui));
    output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == COLOR => Some(r.rect),
            _ => None,
        })
        .collect()
}

/// One mono lane column of a peak `peak` (symmetric), clip gain `gain`, under `law`.
fn lane_bar(peak: f32, gain: f32, law: impl Fn(f32) -> f32) -> egui::Rect {
    let rects = bars(|ui| {
        let painter = ui.ctx().layer_painter(egui::LayerId::background());
        paint_waveform_columns(
            &painter,
            PLOT,
            &[[-peak, peak, 0.0, 0.0]],
            1,
            COLOR,
            gain,
            &law,
        );
    });
    assert_eq!(rects.len(), 1, "{rects:?}");
    rects[0]
}

fn peaks_bar(peak: f32, law: impl Fn(f32) -> f32) -> egui::Rect {
    let rects = bars(|ui| waveform_peaks_with(ui, PLOT, &[(-peak, peak)], COLOR, &law));
    assert_eq!(rects.len(), 1, "{rects:?}");
    rects[0]
}

/// How far the bar reaches above the centre line, as a share of the half height.
fn up_share(bar: egui::Rect) -> f32 {
    (MID - bar.top()) / HALF
}

#[test]
fn a_clip_at_minus_40_db_draws_a_tenth_of_the_half_height() {
    let share = up_share(lane_bar(0.01, 1.0, waveform_scale::signed));
    assert!((share * HALF - 5.0).abs() < 1.0, "{share}");
}

#[test]
fn a_clip_at_minus_20_db_draws_a_third_of_the_half_height() {
    let share = up_share(lane_bar(0.1, 1.0, waveform_scale::signed));
    assert!((share * HALF - 15.8).abs() < 1.0, "{share}");
}

#[test]
fn a_full_scale_clip_still_reaches_the_top() {
    let bar = lane_bar(1.0, 1.0, waveform_scale::signed);
    assert!((bar.top() - (MID - HALF)).abs() < 0.01 && (bar.bottom() - (MID + HALF)).abs() < 0.01);
}

#[test]
fn a_silent_clip_draws_the_existing_minimum() {
    let bar = lane_bar(0.0, 1.0, waveform_scale::signed);
    assert!((bar.height() - 0.5).abs() < 1e-4, "{bar:?}");
}

#[test]
fn clip_gain_is_applied_before_the_law() {
    // -20 dB turned up 20 dB is full scale; the law runs on the product.
    let bar = lane_bar(0.1, 10.0, waveform_scale::signed);
    assert!((up_share(bar) - 1.0).abs() < 1e-4, "{bar:?}");
    // And a gain above unity on a quiet clip grows it.
    let quiet = up_share(lane_bar(0.01, 1.0, waveform_scale::signed));
    let louder = up_share(lane_bar(0.01, 4.0, waveform_scale::signed));
    assert!(louder > quiet);
}

#[test]
fn a_stereo_lane_column_gives_each_half_its_own_law_height() {
    let rects = bars(|ui| {
        let painter = ui.ctx().layer_painter(egui::LayerId::background());
        // Left peaks 0.01 (upper half), right peaks 0.1 (lower half).
        let cols = [[-0.01, 0.01, -0.1, 0.1]];
        paint_waveform_columns(&painter, PLOT, &cols, 2, COLOR, 1.0, waveform_scale::signed);
    });
    assert_eq!(rects.len(), 2);
    assert!((up_share(rects[0]) * HALF - 5.0).abs() < 1.0, "{rects:?}");
    assert!(((rects[1].bottom() - MID) - 15.8).abs() < 1.0, "{rects:?}");
}

#[test]
fn the_shared_peaks_painter_draws_minus_40_and_minus_20_db_by_the_square_root() {
    let bar = peaks_bar(0.01, waveform_scale::signed);
    assert!(
        (up_share(bar) * HALF - 5.0).abs() < 1.0
            && (MID + (bar.bottom() - MID) - bar.bottom()).abs() < 1e-3
    );
    assert!(
        (bar.bottom() - MID - 5.0).abs() < 1.0,
        "negative half mirrors: {bar:?}"
    );
    let bar = peaks_bar(0.1, waveform_scale::signed);
    assert!((up_share(bar) * HALF - 15.8).abs() < 1.0, "{bar:?}");
    let bar = peaks_bar(1.0, waveform_scale::signed);
    assert!((up_share(bar) - 1.0).abs() < 1e-4, "{bar:?}");
}

#[test]
fn the_production_peaks_painter_uses_the_crates_default_law() {
    let drawn = bars(|ui| waveform_peaks_ui(ui, PLOT, &[(-0.01, 0.01)], COLOR));
    let want = peaks_bar(0.01, waveform_scale::signed);
    assert_eq!(drawn, [want]);
}

#[test]
fn the_default_scale_drives_every_waveform() {
    // The painters take the law as a function; production passes the crate's, so whatever
    // `DEFAULT` is, the drawing follows. Swapping the law swaps the pixels.
    let linear = |v: f32| waveform_scale::Scale::Linear.signed(v);
    assert!((up_share(lane_bar(0.01, 1.0, linear)) - 0.01).abs() < 1e-3);
    assert!((up_share(peaks_bar(0.01, linear)) - 0.01).abs() < 1e-3);
    let decibel = |v: f32| waveform_scale::Scale::Decibel.signed(v);
    assert!((up_share(peaks_bar(0.01, decibel)) - (1.0 - 40.0 / 48.0)).abs() < 1e-3);
    // And the production law is exactly the crate's default.
    assert_eq!(
        lane_bar(0.05, 1.0, waveform_scale::signed),
        lane_bar(0.05, 1.0, |v| waveform_scale::DEFAULT.signed(v))
    );
}

#[test]
fn the_rms_core_follows_the_law_and_stays_inside_the_peaks() {
    let rects = bars(|ui| {
        waveform_rms_with(
            ui,
            PLOT,
            &[(-0.25, 0.25)],
            &[0.01],
            COLOR,
            waveform_scale::height,
        );
    });
    assert_eq!(rects.len(), 1);
    assert!((up_share(rects[0]) * HALF - 5.0).abs() < 1.0, "{rects:?}");
    let peak = peaks_bar(0.25, waveform_scale::signed);
    assert!(rects[0].top() >= peak.top() && rects[0].bottom() <= peak.bottom());
}

/// A gain curve over a wave sits where that wave, scaled by the gain, peaks.
#[test]
fn a_gain_over_a_wave_is_drawn_where_the_scaled_wave_peaks() {
    for gain in [0.01, 0.1, 0.5, 1.0] {
        let y = crate::ui::widgets::gain_over_wave_y(PLOT.top(), PLOT.bottom(), gain);
        let bar = peaks_bar(gain, waveform_scale::signed);
        assert!((y - bar.top()).abs() < 1e-3, "{gain}: {y} vs {bar:?}");
    }
}

#[test]
fn the_pointer_height_maps_back_to_the_gain_it_was_drawn_for() {
    for gain in [0.0, 0.01, 0.1, 0.5, 1.0] {
        let y = crate::ui::widgets::gain_over_wave_y(PLOT.top(), PLOT.bottom(), gain);
        let back = crate::ui::widgets::gain_at_wave_y(PLOT.top(), PLOT.bottom(), y);
        assert!((back - gain).abs() < 1e-4, "{gain}: {back}");
    }
    let below = crate::ui::widgets::gain_at_wave_y(PLOT.top(), PLOT.bottom(), PLOT.bottom());
    assert_eq!(below, 0.0, "under the centre line is silence");
}

#[test]
fn the_envelope_overlay_runs_over_the_waveform_it_shapes() {
    let ctx = crate::fonts::context();
    let points = [
        crate::ui::widgets::EnvelopePoint { x: 0.0, level: 0.0 },
        crate::ui::widgets::EnvelopePoint { x: 0.5, level: 0.1 },
        crate::ui::widgets::EnvelopePoint { x: 1.0, level: 1.0 },
    ];
    let output = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        crate::ui::widgets::envelope_curve_overlay_ui(ui, PLOT, &points, COLOR);
    });
    let line = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Path(l) => Some(l.points.clone()),
            _ => None,
        })
        .expect("the overlay line");
    for (p, at) in points.iter().zip(&line) {
        let want = MID - waveform_scale::height(p.level) * HALF;
        assert!((at.y - want).abs() < 1e-3, "{} vs {want}", at.y);
    }
}

#[test]
fn a_clips_fade_curve_meets_the_clips_waveform() {
    // The clip box is the wave's rect grown by the 2 px inset on both sides.
    let (top, bottom) = (PLOT.top() - 2.0, PLOT.bottom() + 2.0);
    for gain in [0.05, 0.25, 0.6, 1.0] {
        let y = super::lane_draw::fade_gain_y(top, bottom, gain);
        let bar = lane_bar(gain, 1.0, waveform_scale::signed);
        assert!((y - bar.top()).abs() < 1e-3, "{gain}: {y} vs {bar:?}");
    }
}
