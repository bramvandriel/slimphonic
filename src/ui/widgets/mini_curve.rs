//! A plugin's mini curve (`clap.mini-curve-display`) as a strip across an
//! effect slot, between its header and its knobs: the plugin renders
//! `uint16` values (1 at the bottom, 65534 at the top, 0 and 65535 not
//! drawn) into buffers the host owns (`clap_host::MiniCurveView`), one per
//! physical pixel, and this paints them as filled curves
//! (`paint_filled_curve`, the Master chart's look), each curve over the
//! one before, with a separator under it, above the knobs. A slot whose
//! plugin offers no curve gets no strip.

use super::*;
use clap_abi::{
    CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_REDUCTION,
    CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE,
    CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_PHASE_RESPONSE,
};

/// The strip's height: enough to read an EQ's shape, small enough that
/// the slot's knobs keep most of the box (Bram asked for 20 % over 24).
pub(crate) const MINI_CURVE_STRIP_HEIGHT: f32 = 29.0;

/// Room left above a full-scale value, as a share of the strip's height,
/// so a curve at the top keeps its line visible instead of clipping
/// against the strip's edge (the axis runs 0 % to 105 %).
const TOP_HEADROOM: f32 = 0.05;
/// The gap between the strip and the separator under it.
const SEPARATOR_GAP: f32 = 2.0;

/// The values `u16` maps onto the strip: 1 at the bottom, 65534 at the
/// top; 0 and 65535 aren't drawn.
const LOWEST: u16 = 1;
const HIGHEST: u16 = u16::MAX - 1;

/// Draws `slot`'s mini curve as a full-width strip if its plugin offers
/// one, then a separator, and returns the height both took (with the item
/// spacing below them); 0, and nothing drawn, without a curve. The curve
/// is asked for (and so kept observed and rendered) only while the strip
/// is on screen. `accent` is the main curve's colour: the caller passes a
/// grey for a bypassed slot.
pub(crate) fn effect_slot_curve_strip(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    accent: egui::Color32,
) -> f32 {
    if !slot
        .with_clap_main_thread(|main| main.offers_mini_curve())
        .unwrap_or(false)
    {
        return 0.0;
    }
    let top = ui.cursor().top();
    let rect = ui
        .scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), MINI_CURVE_STRIP_HEIGHT),
                egui::Sense::hover(),
            );
            // The line sits in the middle of its spacing.
            let separator = ui.add(egui::Separator::default().spacing(2.0 * SEPARATOR_GAP));
            #[cfg(test)]
            SEPARATOR_LINES.with(|lines| lines.borrow_mut().push(separator.rect.center().y));
            #[cfg(not(test))]
            let _ = separator;
            rect
        })
        .inner;
    #[cfg(test)]
    STRIPS_DRAWN.with(|strips| strips.borrow_mut().push((slot.id, rect)));
    let used = ui.cursor().top() - top;
    if !ui.is_rect_visible(rect) {
        return used;
    }
    let ctx = ui.ctx().clone();
    let width_px = (rect.width() * ctx.pixels_per_point()).round().max(1.0) as usize;
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    painter.rect_filled(rect, 2.0, visuals.faint_bg_color);
    let dynamic = slot
        .with_clap_main_thread(|main| {
            let view = main.mini_curve(
                ctx.cumulative_pass_nr(),
                width_px,
                std::time::Instant::now(),
            )?;
            let mut first_kind = None;
            for (kind, values) in view.curves() {
                if first_kind.is_none() {
                    first_kind = Some(kind);
                    paint_reference_line(&painter, rect, kind, visuals);
                }
                let color = kind_color(kind, accent, visuals);
                for line in curve_polylines(rect, values) {
                    paint_filled_curve(&painter, &line, rect.bottom(), color);
                }
            }
            Some(view.dynamic())
        })
        .flatten();
    if dynamic == Some(true) {
        let predicted_dt = ctx.input(|i| i.predicted_dt);
        ctx.request_repaint_after(crate::ui::effects_ui::repaint_delay_for(
            crate::clap_host::DYNAMIC_RENDER_INTERVAL,
            predicted_dt,
        ));
    }
    used
}

#[cfg(test)]
thread_local! {
    /// Every strip this thread allocated, as (slot id, rect).
    pub(crate) static STRIPS_DRAWN: std::cell::RefCell<Vec<(u64, egui::Rect)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The y of every separator line drawn under a strip.
    pub(crate) static SEPARATOR_LINES: std::cell::RefCell<Vec<f32>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A faint line where the kind's natural zero sits (0 dB on a gain
/// response), so a flat curve reads as "no change".
fn paint_reference_line(
    painter: &egui::Painter,
    rect: egui::Rect,
    kind: i32,
    visuals: &egui::Visuals,
) {
    let Some(hints) = crate::clap_host::axis_hints(kind) else {
        return;
    };
    if kind != CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE || hints.y_max <= hints.y_min {
        return;
    }
    let t = ((0.0 - hints.y_min) / (hints.y_max - hints.y_min)) as f32;
    let y = value_y(rect, t);
    painter.hline(
        rect.x_range(),
        y,
        egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.5)),
    );
}

/// A curve's colour by its kind: the slot's accent for a response,
/// transfer curve or time series (the Wummsgeber's level), quieter tones
/// for phase and gain reduction, so stacked curves stay apart.
fn kind_color(kind: i32, accent: egui::Color32, visuals: &egui::Visuals) -> egui::Color32 {
    match kind {
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_PHASE_RESPONSE => visuals.weak_text_color(),
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_REDUCTION => theme::palette().clip_fill,
        _ => accent,
    }
}

/// How opaque a filled curve's area is, as a share of its line's colour.
pub(crate) const CURVE_FILL_SHARE: f32 = 0.35;
/// A filled curve's line width.
const CURVE_LINE_WIDTH: f32 = 1.25;

/// The one look for a curve drawn as an area chart (the Master chart's
/// loudness history, an effect slot's mini curve): a translucent fill in
/// `color` from the line down to `floor_y`, under a thin opaque line in
/// `color`. Fewer than two points draw nothing.
pub(crate) fn paint_filled_curve(
    painter: &egui::Painter,
    points: &[egui::Pos2],
    floor_y: f32,
    color: egui::Color32,
) {
    paint_filled_curve_with_width(painter, points, floor_y, color, CURVE_LINE_WIDTH);
}

/// `paint_filled_curve` with the line `line_width` wide (a secondary curve under a main one).
pub(crate) fn paint_filled_curve_with_width(
    painter: &egui::Painter,
    points: &[egui::Pos2],
    floor_y: f32,
    color: egui::Color32,
    line_width: f32,
) {
    painter.extend(filled_curve_shapes(points, floor_y, color, line_width));
}

/// What `paint_filled_curve` paints: the fill (one quad per pair of
/// points, down to `floor_y`), then the line on top.
pub(crate) fn filled_curve_shapes(
    points: &[egui::Pos2],
    floor_y: f32,
    color: egui::Color32,
    line_width: f32,
) -> Vec<egui::Shape> {
    if points.len() < 2 {
        return Vec::new();
    }
    let fill = color.gamma_multiply(CURVE_FILL_SHARE);
    vec![
        egui::Shape::mesh(filled_area_mesh(points, floor_y, fill)),
        egui::Shape::line(points.to_vec(), egui::Stroke::new(line_width, color)),
    ]
}

/// The area under `points` down to `floor_y` in `fill`, as one mesh: a
/// quad per pair of points, vertices top-left, top-right, then the two
/// on the floor.
pub(crate) fn filled_area_mesh(
    points: &[egui::Pos2],
    floor_y: f32,
    fill: egui::Color32,
) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(a, fill);
        mesh.colored_vertex(b, fill);
        mesh.colored_vertex(egui::pos2(b.x, floor_y), fill);
        mesh.colored_vertex(egui::pos2(a.x, floor_y), fill);
        mesh.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    mesh
}

/// The y of a value `t` (0 at the bottom, 1 at full scale) in `rect`, with
/// [`TOP_HEADROOM`] above full scale.
fn value_y(rect: egui::Rect, t: f32) -> f32 {
    rect.bottom() - t * rect.height() / (1.0 + TOP_HEADROOM)
}

/// `values` as screen polylines across `rect`, one point per value at its
/// pixel's centre, broken wherever a value is 0 or 65535 (not drawn); a
/// run of a single point is dropped (nothing to join).
pub(crate) fn curve_polylines(rect: egui::Rect, values: &[u16]) -> Vec<Vec<egui::Pos2>> {
    let count = values.len().max(1) as f32;
    let mut lines = Vec::new();
    let mut line: Vec<egui::Pos2> = Vec::new();
    for (i, &value) in values.iter().enumerate() {
        if !(LOWEST..=HIGHEST).contains(&value) {
            if line.len() > 1 {
                lines.push(std::mem::take(&mut line));
            }
            line.clear();
            continue;
        }
        let x = rect.left() + (i as f32 + 0.5) / count * rect.width();
        let t = f32::from(value - LOWEST) / f32::from(HIGHEST - LOWEST);
        line.push(egui::pos2(x, value_y(rect, t)));
    }
    if line.len() > 1 {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A filled curve is a mesh in the colour at the fill share, reaching
    /// from each point down to the floor, under a line in the colour.
    #[test]
    fn a_filled_curve_is_a_translucent_fill_under_an_opaque_line() {
        let color = egui::Color32::from_rgb(250, 10, 200);
        let points = [
            egui::pos2(0.0, 5.0),
            egui::pos2(4.0, 2.0),
            egui::pos2(8.0, 9.0),
        ];
        let shapes = filled_curve_shapes(&points, 20.0, color, CURVE_LINE_WIDTH);
        let [egui::Shape::Mesh(mesh), egui::Shape::Path(line)] = &shapes[..] else {
            panic!("a fill then a line: {shapes:?}");
        };
        let fill = color.gamma_multiply(CURVE_FILL_SHARE);
        assert!(mesh.vertices.iter().all(|v| v.color == fill));
        assert_eq!(mesh.vertices.len(), 8, "one quad per pair");
        for p in points {
            assert!(mesh.vertices.iter().any(|v| v.pos == p));
            assert!(mesh.vertices.iter().any(|v| v.pos == egui::pos2(p.x, 20.0)));
        }
        assert_eq!(line.points, points.to_vec());
        assert_eq!(
            line.stroke.color,
            egui::epaint::ColorMode::Solid(color),
            "the line is opaque"
        );
        assert!(filled_curve_shapes(&points[..1], 20.0, color, CURVE_LINE_WIDTH).is_empty());
    }

    /// 0 and 65535 break the line; 1 is the bottom edge, 65534 full scale,
    /// which sits [`TOP_HEADROOM`] below the top so its line isn't clipped.
    #[test]
    fn undrawn_values_break_the_polyline() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 0.0), egui::vec2(6.0, 24.0));
        let lines = curve_polylines(rect, &[1, 65534, 0, 300, 65535, 400]);
        assert_eq!(lines.len(), 1, "300 and 400 stand alone");
        let lines = curve_polylines(rect, &[1, 65534, 0, 300, 400, 500]);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0][0], egui::pos2(10.5, 24.0), "1 sits on the bottom");
        let full_scale = lines[0][1];
        assert_eq!(full_scale.x, 11.5);
        let expected = 24.0 - 24.0 / 1.05;
        assert!(
            (full_scale.y - expected).abs() < 1e-4,
            "65534 sits {expected} below the top, got {}",
            full_scale.y
        );
        assert!(
            full_scale.y > 1.0,
            "a full-scale line keeps a point of room"
        );
        assert_eq!(lines[1].len(), 3, "the run after the gap");
        assert!(curve_polylines(rect, &[0, 0, 65535]).is_empty());
        assert!(
            curve_polylines(rect, &[7]).is_empty(),
            "one point draws nothing"
        );
    }
}
