//! A log-frequency response graph with one two-axis handle; the caller owns the response and what a
//! drag changes (the Flanger's and the Phaser's panels). The caller gives a `Spread` per column
//! (`sampled` makes one from a magnitude function): a comb's teeth are narrower than a column
//! towards the right, so one value per column would jump with every frame of the sweep; a column
//! draws a power mean as the line and a faint band from its lowest to its highest level.

use eframe::egui;

use super::HANDLE_GRAB;
use super::{drag_axis_value, drag_point_2d, fine_scale, mark_right_click_taken, paint_handle};
use crate::theme;
use crate::ui::parametric_eq_ui::{draw_freq_grid, x_to_freq};

/// The graph's fixed vertical range in dB.
const GRAPH_DB: f32 = 36.0;
/// One column per this many pixels, each sampled `SAMPLES_PER_COLUMN` times.
const PIXELS_PER_POINT: f32 = 2.0;
const SAMPLES_PER_COLUMN: usize = 8;
/// The band's opacity against the 2 px line.
const BAND_ALPHA: f32 = 0.18;

/// What the graph asks its caller to change.
pub(crate) enum GraphEdit {
    /// New frequency (Hz) and height (fraction of the half height, 0 at the middle), each only
    /// when that axis moved, so a vertical drag never rewrites x through a round trip.
    Drag {
        hz: Option<f32>,
        height: Option<f32>,
    },
    /// A secondary click.
    Reset,
}

/// Per column across the graph, left to right: the line's point (the power average) and the points
/// of the column's lowest and highest level, all at the column's centre.
#[derive(Default, PartialEq, Debug)]
pub(crate) struct ResponseColumns {
    pub line: Vec<egui::Pos2>,
    pub lowest: Vec<egui::Pos2>,
    pub highest: Vec<egui::Pos2>,
}

/// The y of magnitude `h` (linear) on the fixed -36..+36 dB axis.
fn level_y(rect: egui::Rect, h: f32) -> f32 {
    let db = 20.0 * h.max(1e-6).log10();
    let t = (db.clamp(-GRAPH_DB, GRAPH_DB) + GRAPH_DB) / (2.0 * GRAPH_DB);
    rect.bottom() - t * rect.height()
}

/// What a column shows, linear magnitudes: the power mean (the line) and the lowest and highest
/// level (the band).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Spread {
    pub mean: f32,
    pub lowest: f32,
    pub highest: f32,
}

/// The `Spread` of a magnitude function (Hz in) from `SAMPLES_PER_COLUMN` values evenly spaced in
/// x across the column from `lo` to `hi` Hz.
pub(crate) fn sampled(magnitude: impl Fn(f32) -> f32) -> impl Fn(f32, f32) -> Spread {
    move |lo, hi| {
        let (mut power, mut lowest, mut highest) = (0.0, f32::MAX, 0.0_f32);
        for k in 0..SAMPLES_PER_COLUMN {
            let t = (k as f32 + 0.5) / SAMPLES_PER_COLUMN as f32;
            let h = magnitude(lo * (hi / lo).powf(t));
            power += h * h;
            lowest = lowest.min(h);
            highest = highest.max(h);
        }
        Spread {
            mean: (power / SAMPLES_PER_COLUMN as f32).sqrt(),
            lowest,
            highest,
        }
    }
}

/// `from` to `to` by `t`, each of the three in the drawn domain (dB on the graph's axis), so a
/// notch at minus infinity is the axis floor, not a poison.
pub(crate) fn blend(from: Spread, to: Spread, t: f32) -> Spread {
    let db = |h: f32| 20.0 * h.max(1e-6).log10().clamp(-GRAPH_DB / 20.0, GRAPH_DB / 20.0);
    let mix = |a, b| 10f32.powf(((1.0 - t) * db(a) + t * db(b)) / 20.0);
    Spread {
        mean: mix(from.mean, to.mean),
        lowest: mix(from.lowest, to.lowest),
        highest: mix(from.highest, to.highest),
    }
}

/// `column` (the column's lower and upper frequency in, its `Spread` out) for each column of `rect`.
pub(crate) fn response_columns(
    rect: egui::Rect,
    column: impl Fn(f32, f32) -> Spread,
) -> ResponseColumns {
    let count = (rect.width() / PIXELS_PER_POINT).max(2.0) as usize;
    let width = rect.width() / count as f32;
    let mut columns = ResponseColumns::default();
    for i in 0..count {
        let left = rect.left() + width * i as f32;
        let spread = column(x_to_freq(left, rect), x_to_freq(left + width, rect));
        let x = left + width / 2.0;
        columns.line.push(egui::pos2(x, level_y(rect, spread.mean)));
        columns
            .lowest
            .push(egui::pos2(x, level_y(rect, spread.lowest)));
        columns
            .highest
            .push(egui::pos2(x, level_y(rect, spread.highest)));
    }
    columns
}

/// `handle` maps the graph's rect to the handle's position; `column` is a column's `Spread`
/// from its lower and upper frequency.
pub(crate) fn response_graph(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    hover: &str,
    handle: impl Fn(egui::Rect) -> egui::Pos2,
    column: impl Fn(f32, f32) -> Spread,
    mut edit: impl FnMut(GraphEdit),
) {
    // Per view: the box and an open editor window each keep their own grabbed handle.
    let id = id.with(ui.id());
    let response = ui
        .allocate_response(size, egui::Sense::click_and_drag())
        .on_hover_text(hover);
    let rect = response.rect;
    let at = handle(rect);
    let grabbed = drag_point_2d(ui, id, rect, HANDLE_GRAB, std::iter::once(((), at)));
    if grabbed.is_some() && response.dragged_by(egui::PointerButton::Primary) {
        let delta = response.drag_delta() * fine_scale(ui);
        let hz = (delta.x != 0.0).then(|| {
            drag_axis_value(at.x, delta.x, rect.left()..=rect.right(), |sx| {
                x_to_freq(sx, rect)
            })
        });
        let height = (delta.y != 0.0).then(|| {
            let y = drag_axis_value(at.y, delta.y, rect.top()..=rect.bottom(), |sy| sy);
            (rect.center().y - y) / (rect.height() / 2.0)
        });
        edit(GraphEdit::Drag { hz, height });
    }
    if response.secondary_clicked() {
        mark_right_click_taken(ui.ctx());
        edit(GraphEdit::Reset);
    }

    let visuals = ui.visuals().clone();
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    draw_freq_grid(&painter, rect, &visuals, false);
    let columns = response_columns(rect, column);
    let mut band = egui::Mesh::default();
    let fill = theme::palette().clip_fill.gamma_multiply(BAND_ALPHA);
    for (high, low) in columns.highest.windows(2).zip(columns.lowest.windows(2)) {
        let base = band.vertices.len() as u32;
        for point in [high[0], high[1], low[1], low[0]] {
            band.colored_vertex(point, fill);
        }
        band.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    painter.add(egui::Shape::mesh(band));
    painter.add(egui::Shape::line(
        columns.line,
        egui::Stroke::new(2.0_f32, theme::palette().clip_fill), // line, not a border: the response curve
    ));
    paint_handle(
        &painter,
        handle(rect),
        theme::palette().clip_fill,
        visuals.strong_text_color(),
    );
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(
            theme::BORDER_WIDTH,
            visuals.weak_text_color().gamma_multiply(0.5),
        ),
        egui::StrokeKind::Inside,
    );
}
