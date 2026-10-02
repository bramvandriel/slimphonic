//! The dynamics transfer-curve graph, gain-reduction meter and waveform
//! overlay shared by the Gate, Compressor and Limiter panels.

use super::*;

// Dynamics transfer-curve graph + gain-reduction meter, shared by the
// Gate/Compressor/Limiter panels; generic over `dynamics_core::GainComputer`.

/// Which of [`transfer_curve_graph`]'s handles a press grabbed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TransferCurveHandle {
    Threshold,
    Ratio,
}

/// Vertical drag pixels per unit of `ratio`: a fixed sensitivity, since
/// the curve isn't linear in ratio at a fixed screen position.
const RATIO_DRAG_PIXELS_PER_UNIT: f32 = 6.0;

/// A static input-vs-output dB transfer curve for `computer` with a
/// draggable threshold marker and ratio marker, a square plot over
/// `db_range`. Mutates `computer` (caller-owned scratch rebuilt from the
/// live params every frame) and returns whether anything changed.
pub(crate) fn transfer_curve_graph(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    computer: &mut GainComputer,
    db_range: std::ops::RangeInclusive<f32>,
    threshold_range: std::ops::RangeInclusive<f32>,
    ratio_range: std::ops::RangeInclusive<f32>,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    // Owned colors up front: `drag_point_2d` needs `&mut ui`.
    let bg_color = ui.visuals().extreme_bg_color;
    let weak_text_color = ui.visuals().weak_text_color();
    let strong_text_color = ui.visuals().strong_text_color();
    let border_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    ui.painter().rect_filled(rect, 2.0, bg_color);

    let db_min = *db_range.start();
    let db_max = *db_range.end();
    let span = (db_max - db_min).max(1.0);
    let to_x = |db: f32| rect.left() + (db - db_min) / span * rect.width();
    let to_y = |db: f32| rect.bottom() - (db - db_min) / span * rect.height();
    let x_to_db = |x: f32| db_min + (x - rect.left()) / rect.width().max(1.0) * span;

    // Gridlines every 20dB; a dB axis never needs to adapt to tempo.
    const GRID_STEP_DB: f32 = 20.0;
    let grid_color = weak_text_color.gamma_multiply(0.25);
    let mut grid_db = (db_min / GRID_STEP_DB).ceil() * GRID_STEP_DB;
    while grid_db <= db_max {
        let x = to_x(grid_db);
        let y = to_y(grid_db);
        ui.painter().line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(1.0_f32, grid_color),
        );
        ui.painter().line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(1.0_f32, grid_color),
        );
        grid_db += GRID_STEP_DB;
    }

    // The unity diagonal — the baseline reference every researched
    // dynamics-plugin transfer graph draws the real curve against.
    ui.painter().line_segment(
        [
            egui::pos2(to_x(db_min), to_y(db_min)),
            egui::pos2(to_x(db_max), to_y(db_max)),
        ],
        egui::Stroke::new(1.0_f32, weak_text_color),
    );

    // One segment per pixel column, recomputed every frame.
    let accent = theme::palette().active_note;
    let output_db = |input_db: f32| (input_db + computer.gain_db(input_db)).clamp(db_min, db_max);
    let steps = (rect.width().round() as usize).max(2);
    let curve_points: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let x_db = db_min + span * i as f32 / steps as f32;
            egui::pos2(to_x(x_db), to_y(output_db(x_db)))
        })
        .collect();
    ui.painter().add(egui::Shape::line(
        curve_points,
        egui::Stroke::new(2.0_f32, accent),
    ));

    // The threshold handle sits on the curve at the threshold; the ratio
    // handle at the far edge in the direction the curve bends.
    let threshold_pos = egui::pos2(
        to_x(computer.threshold_db),
        to_y(output_db(computer.threshold_db)),
    );
    let ratio_x_db = if computer.mode == GainMode::Compress {
        db_max
    } else {
        db_min
    };
    let ratio_pos = egui::pos2(to_x(ratio_x_db), to_y(output_db(ratio_x_db)));

    let grabbed = drag_point_2d(
        ui,
        id.with("handle"),
        rect,
        14.0,
        [
            (TransferCurveHandle::Threshold, threshold_pos),
            (TransferCurveHandle::Ratio, ratio_pos),
        ]
        .into_iter(),
    );

    let mut changed = false;
    if response.dragged() {
        let delta = response.drag_delta();
        match grabbed {
            Some(TransferCurveHandle::Threshold) => {
                let new_threshold = drag_axis_value(
                    threshold_pos.x,
                    delta.x,
                    rect.left()..=rect.right(),
                    x_to_db,
                )
                .clamp(*threshold_range.start(), *threshold_range.end());
                if (new_threshold - computer.threshold_db).abs() > f32::EPSILON {
                    computer.threshold_db = new_threshold;
                    changed = true;
                }
            }
            Some(TransferCurveHandle::Ratio) => {
                // Dragging away from the diagonal increases ratio.
                let away_from_diagonal = if computer.mode == GainMode::Compress {
                    delta.y
                } else {
                    -delta.y
                };
                let new_ratio = (computer.ratio + away_from_diagonal / RATIO_DRAG_PIXELS_PER_UNIT)
                    .clamp(*ratio_range.start(), *ratio_range.end());
                if (new_ratio - computer.ratio).abs() > f32::EPSILON {
                    computer.ratio = new_ratio;
                    changed = true;
                }
            }
            None => {}
        }
    }

    ui.painter()
        .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, border_color));
    for (pos, weight) in [(threshold_pos, 1.0), (ratio_pos, 0.7)] {
        ui.painter()
            .circle_filled(pos, 4.0, accent.gamma_multiply(weight));
        ui.painter()
            .circle_stroke(pos, 4.0, egui::Stroke::new(1.0_f32, strong_text_color));
    }

    changed
}

/// Ballistics for [`gain_reduction_meter`]: a short hold, a quick decay.
const GAIN_REDUCTION_METER_HOLD_SECONDS: f32 = 0.15;
const GAIN_REDUCTION_METER_DECAY_DB_PER_SECOND: f32 = 40.0;

/// A small bar showing the current gain reduction in dB, shared by the
/// Gate/Compressor/Limiter panels. `PeakHold` state lives in egui memory
/// keyed by `id`. `gain_reduction_db` is the plugin's real per-block
/// value, never a display-side estimate. `max_db` reads as full.
pub(crate) fn gain_reduction_meter(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    gain_reduction_db: f32,
    max_db: f32,
    dt_seconds: f32,
) {
    // `PeakHold` is "louder is bigger", so hold the positive magnitude.
    let held_reduction_db = ui
        .memory_mut(|m| {
            let hold = m.data.get_temp_mut_or_insert_with(id, || {
                metering::PeakHold::new(
                    GAIN_REDUCTION_METER_HOLD_SECONDS,
                    GAIN_REDUCTION_METER_DECAY_DB_PER_SECOND,
                )
            });
            hold.update(-gain_reduction_db, dt_seconds)
        })
        .max(0.0);
    let fraction = metering::vu_fraction(held_reduction_db, 0.0, max_db.max(1.0));

    let (rect, _response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let visuals = ui.visuals();
    ui.painter()
        .rect_filled(rect, 2.0, visuals.extreme_bg_color);
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color),
    );
    if fraction > 0.0 {
        // Fills from the top down: how far it's pulled down from nothing.
        let filled = egui::Rect::from_min_max(
            rect.min,
            egui::pos2(rect.max.x, rect.min.y + rect.height() * fraction),
        );
        ui.painter()
            .rect_filled(filled, 2.0, theme::palette().mute_active);
    }
    ui.painter().text(
        rect.center_top() + egui::vec2(0.0, 2.0),
        egui::Align2::CENTER_TOP,
        format!("-{held_reduction_db:.1} dB"),
        egui::FontId::proportional(9.0),
        visuals.strong_text_color(),
    );
}

/// Samples shown by [`dynamics_waveform_overlay_ui`], about 170ms at
/// 48kHz: a "what's happening right now" strip.
const DYNAMICS_WAVEFORM_WINDOW_SAMPLES: usize = 8192;

/// The dim-original + accent-processed waveform overlay for a dynamics
/// panel, from `tap`'s most recent pre/post audio.
pub(crate) fn dynamics_waveform_overlay_ui(
    ui: &mut egui::Ui,
    height: f32,
    tap: &effects::SpectrumTap,
) {
    let mut pre = vec![0.0f32; DYNAMICS_WAVEFORM_WINDOW_SAMPLES];
    let mut post = vec![0.0f32; DYNAMICS_WAVEFORM_WINDOW_SAMPLES];
    tap.copy_latest(&mut pre, &mut post);

    let response = waveform_frame_ui(ui, height);
    let rect = response.rect;
    let bucket_count = (rect.width().round() as usize).max(1);
    let pre_peaks = compute_waveform_peaks_with(
        DYNAMICS_WAVEFORM_WINDOW_SAMPLES,
        1,
        bucket_count,
        |_ch, frame| pre[frame as usize],
    );
    let post_peaks = compute_waveform_peaks_with(
        DYNAMICS_WAVEFORM_WINDOW_SAMPLES,
        1,
        bucket_count,
        |_ch, frame| post[frame as usize],
    );
    waveform_peaks_ui(
        ui,
        rect,
        &pre_peaks,
        name_color::lighten_toward_white(ui.visuals().panel_fill, 0.2),
    );
    waveform_peaks_ui(
        ui,
        rect,
        &post_peaks,
        // Plain grey, not the plugin's own accent -- same fix as
        // Sampler's/Recorder's own waveform. Shared by every caller of
        // this function (Gate/Compressor/Limiter/Wummsgeber/Saturation),
        // so fixing it here fixes all five at once.
        ui.visuals().widgets.noninteractive.fg_stroke.color,
    );
}
