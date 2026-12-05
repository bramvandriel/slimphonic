//! A vertical level bar: a track from `range.0` at the bottom to `range.1` at the top, filled up
//! to the value, with an optional tick line (the Loudness pane's two bars: short-term loudness
//! filled, integrated loudness the tick; the Channels row's: the level, the hold line).

use eframe::egui;

const TICK_WIDTH: f32 = 2.0;

/// How the fill is coloured.
#[derive(Clone, Copy)]
pub(crate) enum BarColour<'a> {
    Solid(egui::Color32),
    /// `(from, colour)` pairs, ascending: the part of the fill at or above `from` has `colour`.
    Zones(&'a [(f32, egui::Color32)]),
}

/// `size` is the whole bar; a `None` value leaves the track empty. Values past the range clamp.
pub(crate) fn level_bar(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    range: (f32, f32),
    value: Option<f32>,
    tick: Option<f32>,
    colour: BarColour,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
    let y_of = |v: f32| {
        let fraction = ((v - range.0) / (range.1 - range.0)).clamp(0.0, 1.0);
        rect.bottom() - fraction * rect.height()
    };
    if let Some(v) = value {
        let zones = match colour {
            BarColour::Solid(c) => &[(range.0, c)][..],
            BarColour::Zones(z) => z,
        };
        for (i, (from, c)) in zones.iter().enumerate() {
            let top = zones.get(i + 1).map_or(v, |next| next.0.min(v));
            if top > *from {
                let band = egui::Rect::from_x_y_ranges(rect.x_range(), y_of(top)..=y_of(*from));
                painter.rect_filled(band, 0.0, c.gamma_multiply(0.7));
            }
        }
    }
    if let Some(t) = tick {
        // line, not a border: the integrated value's mark across the bar
        painter.hline(
            rect.x_range(),
            y_of(t),
            egui::Stroke::new(TICK_WIDTH, ui.visuals().strong_text_color()),
        );
    }
    response
}
