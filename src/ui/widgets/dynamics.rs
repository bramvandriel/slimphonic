//! The dynamics transfer-curve graph, gain-reduction meter and waveform
//! overlay shared by the Gate, Compressor and Limiter panels.

use super::*;

// Dynamics transfer-curve graph + gain-reduction meter, shared by the
// Gate/Compressor/Limiter panels; generic over `dynamics_core::GainComputer`.

/// The frame an input-vs-output graph draws its curve over: the
/// background on `rect`, then, over `plot` (where `range` spans both
/// axes), a faint grid line each way at every value of `grid` and the
/// unity diagonal, the baseline a transfer curve reads against.
pub(crate) fn io_graph_frame(
    ui: &egui::Ui,
    rect: egui::Rect,
    plot: egui::Rect,
    range: std::ops::RangeInclusive<f32>,
    grid: impl IntoIterator<Item = f32>,
) {
    let (lo, hi) = (*range.start(), *range.end());
    let span = hi - lo;
    let to_x = |v: f32| plot.left() + (v - lo) / span * plot.width();
    let to_y = |v: f32| plot.bottom() - (v - lo) / span * plot.height();
    let weak_text_color = ui.visuals().weak_text_color();
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    let grid_stroke = egui::Stroke::new(1.0_f32, weak_text_color.gamma_multiply(0.25));
    for v in grid {
        let (x, y) = (to_x(v), to_y(v));
        painter.line_segment(
            [egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
            grid_stroke,
        );
        painter.line_segment(
            [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
            grid_stroke,
        );
    }
    painter.line_segment(
        [
            egui::pos2(to_x(lo), to_y(lo)),
            egui::pos2(to_x(hi), to_y(hi)),
        ],
        egui::Stroke::new(1.0_f32, weak_text_color),
    );
}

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
    let strong_text_color = ui.visuals().strong_text_color();
    let border_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let db_min = *db_range.start();
    let db_max = *db_range.end();
    let span = (db_max - db_min).max(1.0);
    let to_x = |db: f32| rect.left() + (db - db_min) / span * rect.width();
    let to_y = |db: f32| rect.bottom() - (db - db_min) / span * rect.height();
    let x_to_db = |x: f32| db_min + (x - rect.left()) / rect.width().max(1.0) * span;

    // Gridlines every 20dB; a dB axis never needs to adapt to tempo.
    const GRID_STEP_DB: f32 = 20.0;
    let first_grid_db = (db_min / GRID_STEP_DB).ceil() * GRID_STEP_DB;
    let grid = std::iter::successors(Some(first_grid_db), |db| Some(db + GRID_STEP_DB))
        .take_while(|db| *db <= db_max);
    io_graph_frame(ui, rect, rect, db_range.clone(), grid);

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

// The sections the Gate, Compressor and Limiter panels share: each
// panel keeps its own panes' contents and order (they diverge in
// features: hysteresis, true peak, LUFS), built from these.

/// The top row's height: the graph, the meter and the waveform overlay.
pub(crate) const DYNAMICS_TOP_ROW_HEIGHT: f32 = 150.0;
/// The gain-reduction meter beside the graph.
pub(crate) const DYNAMICS_METER_SIZE: egui::Vec2 = egui::vec2(28.0, DYNAMICS_TOP_ROW_HEIGHT);

/// One `KnobSize::M` knob of a dynamics pane for the param `name`,
/// labeled `label`, if the plugin has it; `width_factor` as in
/// `labeled_knob_control_sized`.
pub(crate) fn dynamics_knob(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    salt: usize,
    name: &str,
    label: &str,
    format: KnobFormat,
    width_factor: f32,
) {
    if let Some(ctrl) = effects::find_control(controls, name) {
        labeled_knob_control_sized(
            ui,
            label,
            (salt, name),
            ctrl,
            KnobSize::M,
            format,
            width_factor,
        );
    }
}

/// What a dynamics panel's transfer-curve graph and meter show.
pub(crate) struct DynamicsGraph<'a> {
    pub(crate) mode: GainMode,
    pub(crate) threshold: &'a effects::EffectControl,
    /// `None` for a fixed ratio the graph can't change (the Limiter's).
    pub(crate) ratio: Option<&'a effects::EffectControl>,
    pub(crate) fixed_ratio: f32,
    pub(crate) knee: &'a effects::EffectControl,
    pub(crate) size: egui::Vec2,
    pub(crate) db_range: std::ops::RangeInclusive<f32>,
    /// How much reduction reads as "full" on the meter.
    pub(crate) meter_max_db: f32,
}

/// The transfer-curve graph plus the gain-reduction meter. The graph
/// edits a scratch `GainComputer` rebuilt from the live params each frame
/// and pushes a dragged threshold (and ratio, unless fixed) back.
pub(crate) fn dynamics_graph_and_meter(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    salt: usize,
    graph: &DynamicsGraph,
) {
    let ratio = graph.ratio.map_or(graph.fixed_ratio, |r| r.value.get());
    let mut computer = GainComputer::new(
        graph.mode,
        graph.threshold.value.get(),
        ratio,
        graph.knee.value.get(),
    );
    let ratio_range = graph
        .ratio
        .map_or(graph.fixed_ratio..=graph.fixed_ratio, |r| r.min()..=r.max());
    let changed = transfer_curve_graph(
        ui,
        egui::Id::new((salt, "graph")),
        graph.size,
        &mut computer,
        graph.db_range.clone(),
        graph.threshold.min()..=graph.threshold.max(),
        ratio_range,
    );
    if changed {
        parameters::apply_user_edit(graph.threshold, computer.threshold_db);
        if let Some(ratio) = graph.ratio {
            parameters::apply_user_edit(ratio, computer.ratio);
        }
    }

    let dt = ui.input(|i| i.stable_dt);
    let reduction_db = slot.readouts.gain_reduction_db().unwrap_or(0.0);
    gain_reduction_meter(
        ui,
        egui::Id::new((salt, "meter")),
        DYNAMICS_METER_SIZE,
        reduction_db,
        graph.meter_max_db,
        dt,
    );
}

/// A dynamics panel's top row: the graph and meter (when `graph` is
/// `Some`), then `extra` (the Limiter's LUFS chart), then the waveform
/// overlay filling the rest.
pub(crate) fn dynamics_top_row(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    salt: usize,
    graph: Option<DynamicsGraph>,
    extra: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        if let Some(graph) = &graph {
            dynamics_graph_and_meter(ui, slot, salt, graph);
        }
        extra(ui);
        if let Some(tap) = &slot.spectrum_tap {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                dynamics_waveform_overlay_ui(ui, DYNAMICS_TOP_ROW_HEIGHT, tap);
            });
        }
    });
}

/// The Sidechain pane: the Ext pill, the HP and LP filters, and with
/// `with_link` the Stereo Link knob.
pub(crate) fn dynamics_sidechain_pane(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    salt: usize,
    with_link: bool,
) {
    titled_pane(ui, "Sidechain", 0.0, None, |ui| {
        if let Some(ctrl) = effects::find_control(controls, "External Sidechain") {
            control_toggle_pill(ui, ctrl, "Ext", PILL_WIDTH).on_hover_text(
                "Detect from the external sidechain input instead of the main signal",
            );
        }
        ui.horizontal(|ui| {
            let freq = KnobFormat::Frequency;
            dynamics_knob(ui, controls, salt, "Sidechain HP", "HP", freq, 2.6);
            dynamics_knob(ui, controls, salt, "Sidechain LP", "LP", freq, 2.6);
            if with_link {
                dynamics_knob(
                    ui,
                    controls,
                    salt,
                    "Stereo Link",
                    "Link",
                    PERCENT_FORMAT,
                    2.2,
                );
            }
        });
    });
}

/// A dynamics panel's measured size, once: `draw` draws the panel and
/// returns its lower row's size (`draw_panel`'s own return); the top row
/// is `top_row_width` wide at least and `DYNAMICS_TOP_ROW_HEIGHT` tall.
pub(crate) fn measure_dynamics_panel(
    cell: &std::sync::OnceLock<egui::Vec2>,
    top_row_width: f32,
    draw: impl FnOnce(&mut egui::Ui) -> egui::Vec2,
) -> egui::Vec2 {
    use crate::ui::panel_probe::{measure_once, MEASURED_SIZE_SAFETY_MARGIN};
    measure_once(cell, |ui| {
        let size = draw(ui);
        egui::vec2(
            size.x.max(top_row_width),
            size.y + DYNAMICS_TOP_ROW_HEIGHT + PANEL_ROW_GAP,
        ) + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}
