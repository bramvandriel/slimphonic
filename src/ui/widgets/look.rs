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

/// A translucent white that, drawn over a face, lightens it by `alpha / 255` toward white
/// in gamma space (what `lighten` does), the way egui blends. Never
/// `Color32::from_white_alpha`: that takes a *linear* alpha and encodes the rgb in gamma, so
/// its 36 comes out as (105, 105, 105, 36) and brightens a dark face three times as much.
fn white_tint(alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha)
}

/// A translucent black that darkens a face by `alpha / 255` toward black.
fn black_tint(alpha: u8) -> egui::Color32 {
    egui::Color32::from_black_alpha(alpha)
}

pub(crate) fn darken(color: egui::Color32, amount: f32) -> egui::Color32 {
    color.lerp_to_gamma(egui::Color32::BLACK, amount)
}

/// egui's edge feathering in points: every `rect_filled` has its opaque body inset by half
/// of it and a rim fading to transparent half of it outside.
fn feathering(painter: &egui::Painter) -> f32 {
    let ctx = painter.ctx();
    let pixels = ctx.tessellation_options(|o| {
        if o.feathering {
            o.feathering_size_in_pixels
        } else {
            0.0
        }
    });
    pixels / ctx.pixels_per_point().max(0.1)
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

/// A translucent light-to-dark overlay on a widget egui painted itself (a combo box, a menu
/// button), so it matches the gradient pills.
pub(crate) fn sheen(painter: &egui::Painter, rect: egui::Rect, radius: f32) {
    if rich(painter) {
        feathered_gradient(painter, rect, radius, white_tint(26), black_tint(46));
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

/// `rect`'s rounded shape as a vertical gradient, `top` to `bottom`, with egui's own edge
/// feathering: the opaque ring sits half a feather inside `rect` and a transparent ring half
/// a feather outside, exactly where `rect_filled` puts its anti-aliased rim, so the mesh lands
/// on the pixel grid as the rect would. A hard-edged mesh laid over a face missed that rim: on
/// a half-pixel row it tinted the top edge and not the bottom one, and a hover square behind
/// showed along the bottom (2026-10-29). The fan from the first point interpolates slightly
/// radially; at these amounts it reads as vertical.
fn feathered_gradient(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    top: egui::Color32,
    bottom: egui::Color32,
) {
    let f = feathering(painter);
    if rect.width() <= f || rect.height() <= f {
        painter.rect_filled(rect, radius, top.lerp_to_gamma(bottom, 0.5));
        return;
    }
    let color_at = |y: f32| {
        let t = ((y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
        top.lerp_to_gamma(bottom, t)
    };
    let inner = rounded_points(rect.shrink(f / 2.0), (radius - f / 2.0).max(0.0));
    let mut mesh = egui::epaint::Mesh::default();
    for p in &inner {
        mesh.colored_vertex(*p, color_at(p.y));
    }
    let n = inner.len() as u32;
    for i in 1..n - 1 {
        mesh.add_triangle(0, i, i + 1);
    }
    if f > 0.0 {
        for p in rounded_points(rect.expand(f / 2.0), radius + f / 2.0) {
            mesh.colored_vertex(p, egui::Color32::TRANSPARENT);
        }
        for i in 0..n {
            let j = (i + 1) % n;
            mesh.add_triangle(i, n + i, n + j);
            mesh.add_triangle(i, n + j, j);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// `rect_filled(rect, radius, fill)`, as a gentle gradient when rich: 14 % toward white at
/// the top, 18 % toward black at the bottom, one feathered mesh with a rect's own corners
/// and anti-aliased rim and never an outline (a 1 px stroke once cut the hover's corner dots).
pub(crate) fn fill_rect(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    fill: egui::Color32,
) {
    if rich(painter) {
        feathered_gradient(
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

/// Where the accent strip's glow starts, peaks and ends, as fractions of its height.
const STRIP_GLOW_STOPS: [f32; 3] = [0.10, 0.375, 0.70];
/// How far toward white the glow's peak lightens the accent.
const STRIP_GLOW_LIGHTEN: f32 = 0.25;

/// A pane's accent strip glowing: a vertical mesh over `strip` that is the plain accent at 10 %
/// of its height, `STRIP_GLOW_LIGHTEN` lighter at 37.5 % and plain again at 70 %. Rich look only;
/// the mesh starts below the strip's rounded top, so the plate's corners stay clean. Its left edge
/// sits half a feather inside, where `rect_filled` puts its opaque body.
pub(crate) fn strip_glow(
    painter: &egui::Painter,
    strip: egui::Rect,
    accent: egui::Color32,
) -> Option<egui::Shape> {
    if !rich(painter) {
        return None;
    }
    let left = strip.left() + feathering(painter) / 2.0;
    let colors = [
        accent,
        crate::blend_color(accent, egui::Color32::WHITE, STRIP_GLOW_LIGHTEN),
        accent,
    ];
    let mut mesh = egui::epaint::Mesh::default();
    for (fraction, color) in STRIP_GLOW_STOPS.into_iter().zip(colors) {
        let y = strip.top() + strip.height() * fraction;
        mesh.colored_vertex(egui::pos2(left, y), color);
        mesh.colored_vertex(egui::pos2(strip.right(), y), color);
    }
    for row in 0..2 {
        let i = row * 2;
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 3, i + 2);
    }
    Some(egui::Shape::mesh(mesh))
}

/// The side of the pane texture's tile, in texels (one texel is one physical pixel on screen).
const PANE_NOISE_SIZE: usize = 128;
/// The grain's strength in luminance levels on the pane fill: white texels lighten the face by
/// up to this many, black ones darken it by as many, so the face keeps its average grey.
const PANE_NOISE_LEVELS: f32 = 4.0;
/// No texel is more opaque than this, so a very dark or light pane fill cannot turn the grain
/// into speckle.
const PANE_NOISE_MAX_ALPHA: f32 = 40.0;
/// Lattice cells across the tile for each octave; each divides the tile size, so the tile wraps.
const PANE_NOISE_OCTAVES: [usize; 3] = [16, 32, 64];
const PANE_NOISE_SEED: u64 = 0x05EE_D0FA_9A4E;

/// One periodic Perlin octave: a gradient lattice of `cells` x `cells` that wraps, so the field
/// is seamless over `cells` lattice units in both directions.
fn perlin_octave(cells: usize, rng: &mut xorshift::XorShift64Star) -> impl Fn(f32, f32) -> f32 {
    let gradients: Vec<(f32, f32)> = (0..cells * cells)
        .map(|_| {
            let angle = rng.next_f32() * std::f32::consts::TAU;
            (angle.cos(), angle.sin())
        })
        .collect();
    move |x, y| {
        let (cx, cy) = (x.floor(), y.floor());
        let (fx, fy) = (x - cx, y - cy);
        let corner = |dx: usize, dy: usize| {
            let gx = (cx as usize + dx) % cells;
            let gy = (cy as usize + dy) % cells;
            let (ux, uy) = gradients[gy * cells + gx];
            ux * (fx - dx as f32) + uy * (fy - dy as f32)
        };
        let fade = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
        let (u, v) = (fade(fx), fade(fy));
        let top = corner(0, 0) + u * (corner(1, 0) - corner(0, 0));
        let bottom = corner(0, 1) + u * (corner(1, 1) - corner(0, 1));
        top + v * (bottom - top)
    }
}

/// The pane texture's tile: white where the noise is positive, black where negative. The alpha
/// follows the noise magnitude so that, over the palette's pane fill, the strongest texel moves
/// the luminance by `PANE_NOISE_LEVELS` either way (black needs far more alpha than white on a
/// dark face). Swap the algorithm (white noise, say) by replacing this body.
fn pane_noise_tile(size: usize) -> egui::ColorImage {
    let mut rng = xorshift::XorShift64Star::new(PANE_NOISE_SEED);
    let octaves: Vec<_> = PANE_NOISE_OCTAVES
        .iter()
        .map(|&cells| (cells, perlin_octave(cells, &mut rng)))
        .collect();
    let mut noise = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let mut sum = 0.0;
            for (i, (cells, octave)) in octaves.iter().enumerate() {
                let scale = *cells as f32 / size as f32;
                sum += octave(x as f32 * scale, y as f32 * scale) / (1 << i) as f32;
            }
            noise.push(sum);
        }
    }
    let peak = noise.iter().fold(f32::EPSILON, |m, n| m.max(n.abs()));
    let face = crate::theme::palette().pane_fill.r() as f32;
    let alpha_for = |room: f32, n: f32| {
        (n.abs() / peak * PANE_NOISE_LEVELS * 255.0 / room.max(1.0))
            .round()
            .min(PANE_NOISE_MAX_ALPHA) as u8
    };
    let rgba: Vec<u8> = noise
        .iter()
        .flat_map(|&n| {
            if n > 0.0 {
                let a = alpha_for(255.0 - face, n);
                [255, 255, 255, a]
            } else {
                [0, 0, 0, alpha_for(face, n)]
            }
        })
        .collect();
    egui::ColorImage::from_rgba_unmultiplied([size, size], &rgba)
}

/// The tile's texture, generated and uploaded the first time a pane face asks for it.
fn pane_noise_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::new("slimphonic_pane_noise");
    if let Some(texture) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return texture;
    }
    let texture = ctx.load_texture(
        "pane_noise",
        pane_noise_tile(PANE_NOISE_SIZE),
        egui::TextureOptions::LINEAR_REPEAT,
    );
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    texture
}

/// A pane face's grain: `rect` filled with the tiled noise, one texel per physical pixel and
/// anchored to the screen, so neighbouring panes continue one pattern and a resize does not
/// swim it. Rich look only.
pub(crate) fn pane_texture(
    painter: &egui::Painter,
    rect: egui::Rect,
    rounding: egui::CornerRadius,
) -> Option<egui::Shape> {
    if !rich(painter) {
        return None;
    }
    let ctx = painter.ctx();
    let texture = pane_noise_texture(ctx);
    let to_tiles = ctx.pixels_per_point() / PANE_NOISE_SIZE as f32;
    let uv = egui::Rect::from_min_max(rect.min * to_tiles, rect.max * to_tiles);
    Some(
        egui::epaint::RectShape::filled(rect, rounding, egui::Color32::WHITE)
            .with_texture(texture.id(), uv)
            .into(),
    )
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
        let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            let ctx = &ui.ctx().clone();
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

    fn the_mesh(drawn: &[egui::Shape]) -> &egui::epaint::Mesh {
        drawn
            .iter()
            .find_map(|s| match s {
                egui::Shape::Mesh(m) => Some(m),
                _ => None,
            })
            .expect("a gradient mesh")
    }

    /// The rich face is one feathered mesh: the opaque ring half a feather inside the rect,
    /// coloured `lighten(fill, 0.14)` at its top and `darken(fill, 0.18)` at its bottom (the
    /// gradient the pills had before the face was egui's own rect; a translucent
    /// `from_white_alpha` tint once made the top three times as bright, 2026-10-29), and a
    /// transparent ring half a feather outside; no rect and no outline beside it.
    #[test]
    fn rich_fill_is_one_feathered_gradient_mesh_with_the_old_colours() {
        for fill in [egui::Color32::from_gray(60), egui::Color32::from_gray(10)] {
            let drawn = shapes(Look::Rich, |p| fill_rect(p, rect(), 3.0, fill));
            assert_eq!(drawn.len(), 1, "{drawn:?}");
            let mesh = the_mesh(&drawn);
            let f = 1.0 / crate::fonts::context().pixels_per_point();
            let opaque: Vec<_> = mesh
                .vertices
                .iter()
                .filter(|v| v.color.a() == 255)
                .collect();
            let clear: Vec<_> = mesh.vertices.iter().filter(|v| v.color.a() == 0).collect();
            assert_eq!(opaque.len() + clear.len(), mesh.vertices.len());
            assert_eq!(opaque.len(), clear.len());
            let top = opaque
                .iter()
                .min_by(|a, b| a.pos.y.total_cmp(&b.pos.y))
                .unwrap();
            let bottom = opaque
                .iter()
                .max_by(|a, b| a.pos.y.total_cmp(&b.pos.y))
                .unwrap();
            assert!((top.pos.y - (rect().top() + f / 2.0)).abs() < 1e-3);
            assert!((bottom.pos.y - (rect().bottom() - f / 2.0)).abs() < 1e-3);
            let near = |a: egui::Color32, b: egui::Color32| {
                (0..3).all(|i| (i32::from(a[i]) - i32::from(b[i])).abs() <= 1)
            };
            assert!(near(top.color, lighten(fill, 0.14)), "{:?}", top.color);
            assert!(near(bottom.color, darken(fill, 0.18)), "{:?}", bottom.color);
            let outer = rect().expand(f / 2.0 + 1e-3);
            for v in &mesh.vertices {
                assert!(outer.contains(v.pos), "{:?} outside {outer:?}", v.pos);
            }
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

    #[test]
    fn the_strip_glows_between_10_and_70_percent_in_the_rich_look_only() {
        let accent = egui::Color32::from_rgb(40, 120, 200);
        let strip = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(4.0, 100.0));
        let flat = shapes(Look::Flat, |p| {
            assert!(strip_glow(p, strip, accent).is_none());
        });
        assert!(flat.is_empty());
        let glow = std::cell::RefCell::new(None);
        shapes(Look::Rich, |p| {
            *glow.borrow_mut() = strip_glow(p, strip, accent)
        });
        let egui::Shape::Mesh(mesh) = glow.into_inner().expect("rich look glows") else {
            panic!("not a mesh");
        };
        let at = |y: f32| {
            mesh.vertices
                .iter()
                .find(|v| (v.pos.y - y).abs() < 0.01)
                .expect("a row")
                .color
        };
        let peak = crate::blend_color(accent, egui::Color32::WHITE, STRIP_GLOW_LIGHTEN);
        assert_eq!(at(10.0), accent);
        assert_eq!(at(37.5), peak);
        assert_eq!(at(70.0), accent);
        assert!(mesh
            .vertices
            .iter()
            .all(|v| v.pos.y >= 10.0 && v.pos.y <= 70.0));
    }

    /// Each texel's luminance shift on the palette's pane fill, in levels.
    fn tile_shifts() -> Vec<f32> {
        let face = crate::theme::palette().pane_fill.r() as f32;
        pane_noise_tile(PANE_NOISE_SIZE)
            .pixels
            .iter()
            .map(|c| {
                let a = c.a() as f32 / 255.0;
                if c.r() > 0 {
                    (255.0 - face) * a
                } else {
                    -face * a
                }
            })
            .collect()
    }

    #[test]
    fn the_noise_tile_wraps_seamlessly() {
        let shifts = tile_shifts();
        let at = |x: usize, y: usize| shifts[y * PANE_NOISE_SIZE + x];
        let last = PANE_NOISE_SIZE - 1;
        // The seam steps no more than the largest step between neighbours inside the tile.
        let inner = (0..PANE_NOISE_SIZE)
            .flat_map(|i| (0..last).map(move |j| (i, j)))
            .flat_map(|(i, j)| {
                [
                    (at(j + 1, i) - at(j, i)).abs(),
                    (at(i, j + 1) - at(i, j)).abs(),
                ]
            })
            .fold(0.0, f32::max);
        for i in 0..PANE_NOISE_SIZE {
            assert!((at(0, i) - at(last, i)).abs() <= inner, "left/right at {i}");
            assert!((at(i, 0) - at(i, last)).abs() <= inner, "top/bottom at {i}");
        }
    }

    #[test]
    fn the_noise_tile_is_subtle() {
        let shifts = tile_shifts();
        let (lo, hi) = shifts
            .iter()
            .fold((0.0f32, 0.0f32), |(l, h), &d| (l.min(d), h.max(d)));
        assert!(
            hi <= PANE_NOISE_LEVELS + 0.5 && -lo <= PANE_NOISE_LEVELS + 0.5,
            "{lo}..{hi}"
        );
        assert!(
            (hi + lo).abs() <= 1.0,
            "lightens by {hi}, darkens by {}",
            -lo
        );
        let mean = shifts.iter().sum::<f32>() / shifts.len() as f32;
        assert!(mean.abs() < 0.5, "mean shift {mean}");
    }

    #[test]
    fn the_pane_texture_is_made_once() {
        let ctx = egui::Context::default();
        Look::set(&ctx, Look::Rich);
        let mut ids = Vec::new();
        for _ in 0..3 {
            crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
                let painter = ui.painter().clone();
                for _ in 0..2 {
                    let Some(egui::Shape::Rect(r)) = pane_texture(&painter, rect(), 3.0.into())
                    else {
                        panic!("rich look textures");
                    };
                    ids.push(r.fill_texture_id());
                }
            });
        }
        assert_eq!(ids.len(), 6);
        assert!(ids.iter().all(|id| *id == ids[0]));
        assert_eq!(
            ctx.tex_manager().read().num_allocated(),
            2,
            "fonts and the tile"
        );
    }

    #[test]
    fn the_flat_look_draws_no_texture() {
        let flat = shapes(Look::Flat, |p| {
            assert!(pane_texture(p, rect(), 3.0.into()).is_none());
        });
        assert!(flat.is_empty());
    }
}
