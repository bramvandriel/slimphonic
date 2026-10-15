//! A plugin's mini curve (`clap.mini-curve-display`) as a strip across an
//! effect slot, between its header and its knobs: the plugin renders
//! `uint16` values (1 at the bottom, 65534 at the top, 0 and 65535 not
//! drawn) into buffers the host owns (`clap_host::MiniCurveView`), one per
//! physical pixel, and this paints them as polylines, each curve over the
//! one before, with a separator under it, above the knobs. A slot whose
//! plugin offers no curve gets no strip.

use super::*;
use clap_abi::{
    CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_REDUCTION,
    CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE,
    CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_PHASE_RESPONSE,
    CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES,
};

/// The strip's height: enough to read an EQ's shape, small enough that
/// the slot's knobs keep most of the box (Bram asked for 20 % over 24).
pub(crate) const MINI_CURVE_STRIP_HEIGHT: f32 = 29.0;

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
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), MINI_CURVE_STRIP_HEIGHT),
        egui::Sense::hover(),
    );
    ui.separator();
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
                for line in curve_polylines(rect, values) {
                    painter.add(egui::Shape::line(
                        line,
                        egui::Stroke::new(1.5_f32, kind_color(kind, accent, visuals)),
                    ));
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
    let y = rect.bottom() - t * rect.height();
    painter.hline(
        rect.x_range(),
        y,
        egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.5)),
    );
}

/// A curve's colour by its kind: the slot's accent for a response or
/// transfer curve, quieter tones for the rest, so stacked curves stay
/// apart.
fn kind_color(kind: i32, accent: egui::Color32, visuals: &egui::Visuals) -> egui::Color32 {
    match kind {
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_PHASE_RESPONSE => visuals.weak_text_color(),
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_REDUCTION => theme::palette().clip_fill,
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES => visuals.strong_text_color(),
        _ => accent,
    }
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
        line.push(egui::pos2(x, rect.bottom() - t * rect.height()));
    }
    if line.len() > 1 {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0 and 65535 break the line; 1 is the bottom edge, 65534 the top.
    #[test]
    fn undrawn_values_break_the_polyline() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 0.0), egui::vec2(6.0, 24.0));
        let lines = curve_polylines(rect, &[1, 65534, 0, 300, 65535, 400]);
        assert_eq!(lines.len(), 1, "300 and 400 stand alone");
        let lines = curve_polylines(rect, &[1, 65534, 0, 300, 400, 500]);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0][0], egui::pos2(10.5, 24.0), "1 sits on the bottom");
        assert_eq!(lines[0][1], egui::pos2(11.5, 0.0), "65534 on the top");
        assert_eq!(lines[1].len(), 3, "the run after the gap");
        assert!(curve_polylines(rect, &[0, 0, 65535]).is_empty());
        assert!(
            curve_polylines(rect, &[7]).is_empty(),
            "one point draws nothing"
        );
    }
}
