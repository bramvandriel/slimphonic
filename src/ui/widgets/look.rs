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

pub(crate) fn rich(painter: &egui::Painter) -> bool {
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
    let points = gradient_mesh(painter, rect, radius, top, bottom);
    painter.add(egui::Shape::closed_line(
        points,
        egui::Stroke::new(1.0_f32, top.lerp_to_gamma(bottom, 0.5)),
    ));
}

/// A translucent light-to-dark overlay on a widget egui painted itself (a combo box, a menu
/// button), so it matches the gradient pills.
pub(crate) fn sheen(painter: &egui::Painter, rect: egui::Rect, radius: f32) {
    if rich(painter) {
        gradient_mesh(
            painter,
            rect,
            radius,
            egui::Color32::from_white_alpha(26),
            egui::Color32::from_black_alpha(46),
        );
    }
}

/// A soft drop shadow under a knob's face: stacked translucent circles, offset down.
pub(crate) fn knob_shadow(painter: &egui::Painter, center: egui::Pos2, radius: f32, diameter: f32) {
    if !rich(painter) || diameter < KNOB_GLOW_MIN_DIAMETER {
        return;
    }
    for (grow, alpha) in [(2.5_f32, 22_u8), (1.6, 30), (0.8, 42)] {
        painter.circle_filled(
            center + egui::vec2(0.0, 1.5),
            radius + grow,
            egui::Color32::from_black_alpha(alpha),
        );
    }
}

/// Paints the gradient mesh and returns the outline's points.
fn gradient_mesh(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    top: egui::Color32,
    bottom: egui::Color32,
) -> Vec<egui::Pos2> {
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
    points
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

/// A 1 px bar exactly `label`'s width, centred on the line at `y`.
pub(crate) fn label_underline(
    painter: &egui::Painter,
    label: egui::Rect,
    y: f32,
    color: egui::Color32,
) {
    if !rich(painter) {
        return;
    }
    let bar = egui::Rect::from_min_max(
        egui::pos2(label.left(), y - 0.5),
        egui::pos2(label.right(), y + 0.5),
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
            knob_shadow(p, rect().center(), 10.0, 30.0);
            sheen(p, rect(), 4.0);
            arc_glow(p, 40.0, &[rect().min, rect().max], fill);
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
    fn knob_shadow_is_stacked_circles_and_skipped_on_small_knobs() {
        let big = shapes(Look::Rich, |p| knob_shadow(p, rect().center(), 12.0, 30.0));
        let small = shapes(Look::Rich, |p| knob_shadow(p, rect().center(), 8.0, 18.0));
        assert_eq!(big.len(), 3);
        assert!(small.is_empty());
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
