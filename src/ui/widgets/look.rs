//! The richer plugin-panel look: gradient pills, pad shadow and bevel, knob arc glow, the
//! selected pad's glow and the active tab's underline. Every painter is a no-op (or the old
//! flat shape) under [`Look::Flat`], which is the default in tests so geometry assertions
//! keep seeing the plain shapes.

use eframe::egui;

/// Whether the effects are drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Look {
    Rich,
    Flat,
}

/// Knobs narrower than this (diameter, px) get no glow: it turns to mush.
pub(crate) const KNOB_GLOW_MIN_DIAMETER: f32 = 22.0;

fn look_id() -> egui::Id {
    egui::Id::new("slimphonic_look")
}

impl Look {
    pub(crate) fn current(ctx: &egui::Context) -> Look {
        ctx.data(|d| d.get_temp::<Look>(look_id()))
            .unwrap_or(if cfg!(test) { Look::Flat } else { Look::Rich })
    }

    #[cfg(test)]
    pub(crate) fn set(ctx: &egui::Context, look: Look) {
        ctx.data_mut(|d| d.insert_temp(look_id(), look));
    }
}

fn rich(painter: &egui::Painter) -> bool {
    Look::current(painter.ctx()) == Look::Rich
}

pub(crate) fn lighten(color: egui::Color32, amount: f32) -> egui::Color32 {
    color.lerp_to_gamma(egui::Color32::WHITE, amount)
}

pub(crate) fn darken(color: egui::Color32, amount: f32) -> egui::Color32 {
    color.lerp_to_gamma(egui::Color32::BLACK, amount)
}

/// The corner points of a rounded rect, clockwise from the top-left corner's start.
fn rounded_points(rect: egui::Rect, radius: f32) -> Vec<egui::Pos2> {
    const STEPS: usize = 4;
    let r = radius
        .min(rect.width() / 2.0)
        .min(rect.height() / 2.0)
        .max(0.0);
    let corners = [
        (rect.left_top() + egui::vec2(r, r), std::f32::consts::PI),
        (
            rect.right_top() + egui::vec2(-r, r),
            std::f32::consts::PI * 1.5,
        ),
        (rect.right_bottom() + egui::vec2(-r, -r), 0.0),
        (
            rect.left_bottom() + egui::vec2(r, -r),
            std::f32::consts::PI * 0.5,
        ),
    ];
    let mut points = Vec::with_capacity(4 * (STEPS + 1));
    for (center, start) in corners {
        for i in 0..=STEPS {
            let a = start + std::f32::consts::FRAC_PI_2 * (i as f32 / STEPS as f32);
            points.push(center + egui::vec2(a.cos(), a.sin()) * r);
        }
    }
    points
}

/// A rect filled with a vertical gradient, `top` to `bottom`, under a 1 px stroke in their
/// mean (a mesh has no anti-aliased edge of its own).
pub(crate) fn vgradient_rect(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    top: egui::Color32,
    bottom: egui::Color32,
) {
    let points = rounded_points(rect, radius);
    let mut mesh = egui::epaint::Mesh::default();
    for p in &points {
        let t = ((p.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
        mesh.colored_vertex(*p, top.lerp_to_gamma(bottom, t));
    }
    for i in 1..points.len() as u32 - 1 {
        mesh.add_triangle(0, i, i + 1);
    }
    painter.add(egui::Shape::Mesh(mesh));
    painter.add(egui::Shape::closed_line(
        points,
        egui::Stroke::new(1.0_f32, top.lerp_to_gamma(bottom, 0.5)),
    ));
}

/// `rect_filled(rect, radius, fill)`, as a gentle gradient around `fill` when rich.
pub(crate) fn fill_rect(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    fill: egui::Color32,
) {
    if rich(painter) {
        vgradient_rect(
            painter,
            rect,
            radius,
            lighten(fill, 0.14),
            darken(fill, 0.18),
        );
    } else {
        painter.rect_filled(rect, radius, fill);
    }
}

/// A soft drop shadow under `rect`, painted before the widget.
pub(crate) fn soft_shadow(painter: &egui::Painter, rect: egui::Rect, radius: f32) {
    if !rich(painter) {
        return;
    }
    let shadow = egui::epaint::Shadow {
        offset: egui::vec2(0.0, 2.0),
        blur: 6.0,
        spread: 0.0,
        color: egui::Color32::from_black_alpha(150),
    };
    painter.add(shadow.as_shape(rect, radius));
}

/// A light line along the top inside edge and a dark one along the bottom, over a fill.
pub(crate) fn bevel(painter: &egui::Painter, rect: egui::Rect, radius: f32) {
    if !rich(painter) {
        return;
    }
    let inset = radius.max(2.0);
    let x = (rect.left() + inset)..=(rect.right() - inset);
    painter.hline(
        x.clone(),
        rect.top() + 1.5,
        egui::Stroke::new(1.0_f32, egui::Color32::from_white_alpha(45)),
    );
    painter.hline(
        x,
        rect.bottom() - 1.5,
        egui::Stroke::new(1.0_f32, egui::Color32::from_black_alpha(90)),
    );
}

/// Stacked translucent outlines around `rect`, widest and faintest first.
pub(crate) fn glow_rect(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    color: egui::Color32,
) {
    if !rich(painter) {
        return;
    }
    for (width, alpha) in [(8.0_f32, 0.08_f32), (5.0, 0.16), (3.0, 0.3)] {
        painter.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(width, color.gamma_multiply(alpha)),
        );
    }
}

/// Two translucent wide strokes under an arc polyline.
pub(crate) fn glow_stroke(painter: &egui::Painter, points: &[egui::Pos2], color: egui::Color32) {
    if !rich(painter) {
        return;
    }
    for (width, alpha) in [(7.0_f32, 0.12_f32), (4.5, 0.28)] {
        painter.add(egui::Shape::line(
            points.to_vec(),
            egui::Stroke::new(width, color.gamma_multiply(alpha)),
        ));
    }
}

/// The glow under a knob's value arc, skipped on small knobs.
pub(crate) fn arc_glow(
    painter: &egui::Painter,
    knob_diameter: f32,
    points: &[egui::Pos2],
    color: egui::Color32,
) {
    if knob_diameter >= KNOB_GLOW_MIN_DIAMETER {
        glow_stroke(painter, points, color);
    }
}

/// A selected pad's glow plus a small dot in each corner.
pub(crate) fn selected_pad_marks(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    accent: egui::Color32,
) {
    if !rich(painter) {
        return;
    }
    glow_rect(painter, rect, radius, accent);
    painter.rect_stroke(rect, radius, egui::Stroke::new(1.5_f32, accent));
    let inset = 5.0;
    for corner in [
        rect.left_top() + egui::vec2(inset, inset),
        rect.right_top() + egui::vec2(-inset, inset),
        rect.left_bottom() + egui::vec2(inset, -inset),
        rect.right_bottom() + egui::vec2(-inset, -inset),
    ] {
        painter.circle_filled(corner, 1.5, accent);
    }
}

/// A 2 px bar exactly `label`'s width, centred under it, its bottom at `bottom`.
pub(crate) fn label_underline(
    painter: &egui::Painter,
    label: egui::Rect,
    bottom: f32,
    color: egui::Color32,
) {
    if !rich(painter) {
        return;
    }
    let bar = egui::Rect::from_min_max(
        egui::pos2(label.left(), bottom - 2.0),
        egui::pos2(label.right(), bottom),
    );
    painter.rect_filled(bar, 0.0, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shapes `draw` paints on one frame, with the look set.
    fn shapes(look: Look, draw: impl Fn(&egui::Painter)) -> Vec<egui::Shape> {
        let ctx = crate::fonts::context();
        Look::set(&ctx, look);
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            draw(&ctx.layer_painter(egui::LayerId::background()));
        });
        out.shapes.into_iter().map(|s| s.shape).collect()
    }

    fn rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(60.0, 60.0))
    }

    #[test]
    fn look_flat_draws_exactly_the_old_shapes() {
        let fill = egui::Color32::from_rgb(40, 50, 60);
        let drawn = shapes(Look::Flat, |p| {
            fill_rect(p, rect(), 4.0, fill);
            soft_shadow(p, rect(), 4.0);
            bevel(p, rect(), 4.0);
            glow_rect(p, rect(), 4.0, fill);
            arc_glow(p, 40.0, &[rect().min, rect().max], fill);
            selected_pad_marks(p, rect(), 4.0, fill);
            label_underline(p, rect(), 70.0, fill);
        });
        assert_eq!(drawn.len(), 1, "{drawn:?}");
        match &drawn[0] {
            egui::Shape::Rect(r) => assert_eq!(r.fill, fill),
            other => panic!("not the old rect_filled: {other:?}"),
        }
    }

    #[test]
    fn rich_fill_is_a_gradient_that_stays_inside_its_rect() {
        let drawn = shapes(Look::Rich, |p| {
            fill_rect(p, rect(), 4.0, egui::Color32::from_gray(80))
        });
        let mesh = drawn
            .iter()
            .find_map(|s| match s {
                egui::Shape::Mesh(m) => Some(m),
                _ => None,
            })
            .expect("a gradient mesh");
        let top = mesh.vertices.iter().map(|v| v.color.r()).max().unwrap();
        let bottom = mesh.vertices.last().unwrap().color.r();
        assert!(top > bottom, "lighter at the top");
        for v in &mesh.vertices {
            assert!(rect().expand(0.01).contains(v.pos));
        }
    }

    #[test]
    fn selected_pad_draws_its_glow_and_four_dots() {
        let accent = egui::Color32::from_rgb(255, 120, 20);
        let drawn = shapes(Look::Rich, |p| selected_pad_marks(p, rect(), 4.0, accent));
        let dots = drawn
            .iter()
            .filter(|s| matches!(s, egui::Shape::Circle(_)))
            .count();
        let glow = drawn
            .iter()
            .filter(|s| matches!(s, egui::Shape::Rect(_)))
            .count();
        assert_eq!(dots, 4);
        assert!(glow >= 2, "stacked glow layers: {glow}");
    }

    #[test]
    fn knob_glow_skipped_on_small_knobs() {
        let arc = [rect().min, rect().center(), rect().max];
        let accent = egui::Color32::from_rgb(255, 120, 20);
        let small = shapes(Look::Rich, |p| arc_glow(p, 20.0, &arc, accent));
        let big = shapes(Look::Rich, |p| arc_glow(p, 30.0, &arc, accent));
        assert!(small.is_empty());
        assert!(!big.is_empty());
    }
}
