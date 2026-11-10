//! A small oscilloscope screen: flat, borderless, rounded like an old
//! scope's tube, black like the knob faces. Two ways to draw on it: an XY
//! phosphor trace (`paint_phosphor_xy`, left channel across, right
//! channel up, older points fading out) from a fixed ring of recent
//! points (`PhosphorRing`), and a plain one-cycle trace (`paint_trace`,
//! time across, value up). Segments only, no textures; the ring is a
//! fixed array, so feeding and drawing it never allocates.

use eframe::egui;

/// The screen's corner radius.
pub(crate) const SCOPE_ROUNDING: f32 = 6.0;
/// The screen's fill (the pill scrollbar's gutter shares it).
pub(crate) const SCOPE_SCREEN: egui::Color32 = super::GUTTER_FILL;
/// How far in from the screen's edges a trace at full scale reaches.
const SCOPE_INSET: f32 = 4.0;
/// The faint centre cross, as a share of the trace colour.
const GRATICULE_ALPHA: f32 = 0.12;
/// How steeply the phosphor fades: a point's brightness is its age's
/// complement (newest 1, oldest near 0) to this power.
const FADE_POWER: f32 = 1.6;
const TRACE_WIDTH: f32 = 1.3;

/// The last `N` points fed in, oldest overwritten first.
#[derive(Clone)]
pub(crate) struct PhosphorRing<const N: usize> {
    points: [(f32, f32); N],
    /// Where the next point goes.
    head: usize,
    len: usize,
}

impl<const N: usize> Default for PhosphorRing<N> {
    fn default() -> Self {
        Self {
            points: [(0.0, 0.0); N],
            head: 0,
            len: 0,
        }
    }
}

impl<const N: usize> PhosphorRing<N> {
    pub(crate) fn push(&mut self, point: (f32, f32)) {
        self.points[self.head] = point;
        self.head = (self.head + 1) % N;
        self.len = (self.len + 1).min(N);
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// The points, oldest first.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
        let start = (self.head + N - self.len) % N;
        (0..self.len).map(move |i| self.points[(start + i) % N])
    }

    /// The largest coordinate magnitude held, for a display gain.
    pub(crate) fn peak(&self) -> f32 {
        self.iter()
            .fold(0.0_f32, |peak, (x, y)| peak.max(x.abs()).max(y.abs()))
    }
}

/// Paints the empty screen over `rect`, with a faint centre cross in
/// `trace`'s colour, and returns a painter clipped to it.
pub(crate) fn scope_screen(ui: &egui::Ui, rect: egui::Rect, trace: egui::Color32) -> egui::Painter {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, SCOPE_ROUNDING, SCOPE_SCREEN);
    let cross = egui::Stroke::new(1.0_f32, trace.gamma_multiply(GRATICULE_ALPHA));
    let c = rect.center();
    painter.line_segment(
        [egui::pos2(rect.left(), c.y), egui::pos2(rect.right(), c.y)],
        cross,
    );
    painter.line_segment(
        [egui::pos2(c.x, rect.top()), egui::pos2(c.x, rect.bottom())],
        cross,
    );
    painter
}

/// The screen point for (`x`, `y`) in -1..1 (up positive) at `gain`.
fn to_screen(rect: egui::Rect, gain: f32, (x, y): (f32, f32)) -> egui::Pos2 {
    let half = rect.size() / 2.0 - egui::Vec2::splat(SCOPE_INSET);
    let c = rect.center();
    egui::pos2(c.x + x * gain * half.x, c.y - y * gain * half.y)
}

/// The ring as an XY trace: each segment's brightness falls with its
/// age, the newest point a bright dot (the beam).
pub(crate) fn paint_phosphor_xy<const N: usize>(
    painter: &egui::Painter,
    rect: egui::Rect,
    ring: &PhosphorRing<N>,
    gain: f32,
    color: egui::Color32,
) {
    let len = ring.len();
    let mut previous: Option<egui::Pos2> = None;
    for (i, point) in ring.iter().enumerate() {
        let pos = to_screen(rect, gain, point);
        if let Some(from) = previous {
            let age = (i as f32 + 1.0) / len as f32;
            painter.line_segment(
                [from, pos],
                egui::Stroke::new(TRACE_WIDTH, color.gamma_multiply(age.powf(FADE_POWER))),
            );
        }
        previous = Some(pos);
    }
    if let Some(beam) = previous {
        painter.circle_filled(beam, TRACE_WIDTH, beam_color(color));
    }
}

/// The beam: the trace colour lifted toward white.
fn beam_color(color: egui::Color32) -> egui::Color32 {
    let lift = |c: u8| c.saturating_add((255 - c) / 2);
    egui::Color32::from_rgb(lift(color.r()), lift(color.g()), lift(color.b()))
}

/// A trace of `points` values (-1..1, from `value(i)`) spread across the
/// screen, at `alpha` of `color`.
pub(crate) fn paint_trace(
    painter: &egui::Painter,
    rect: egui::Rect,
    points: usize,
    value: impl Fn(usize) -> f32,
    color: egui::Color32,
    alpha: f32,
) {
    if points < 2 {
        return;
    }
    let stroke = egui::Stroke::new(TRACE_WIDTH, color.gamma_multiply(alpha));
    let at = |i: usize| {
        let x = i as f32 / (points - 1) as f32 * 2.0 - 1.0;
        to_screen(rect, 1.0, (x, value(i)))
    };
    // One polyline, not a segment per step: since egui 0.31 a short horizontal segment snaps
    // and feathers on its own, so a flat stretch made of many of them read as dotted.
    painter.add(egui::Shape::line((0..points).map(at).collect(), stroke));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_keeps_the_newest_points_oldest_first_and_never_grows() {
        let mut ring = PhosphorRing::<4>::default();
        assert_eq!(ring.len(), 0);
        for i in 0..10 {
            ring.push((i as f32, 0.0));
        }
        assert_eq!(ring.len(), 4);
        let xs: Vec<f32> = ring.iter().map(|(x, _)| x).collect();
        assert_eq!(xs, [6.0, 7.0, 8.0, 9.0]);
        assert_eq!(ring.peak(), 9.0);
    }

    #[test]
    fn full_scale_reaches_the_inset_edges_and_up_is_up() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 50.0));
        let top_right = to_screen(rect, 1.0, (1.0, 1.0));
        assert_eq!(top_right, egui::pos2(100.0 - SCOPE_INSET, SCOPE_INSET));
        assert_eq!(to_screen(rect, 1.0, (0.0, 0.0)), rect.center());
    }
}
