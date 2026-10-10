//! The app's icon glyphs, named once. Every one must draw under the app's own fonts
//! (`fonts::font_definitions`); the tests below check that, and that no other file spells
//! one as a literal.

/// A sample: Browser sample rows, drag ghosts, the Drum Kit's sample line.
pub(crate) const SAMPLE: &str = "∿";
/// An instrument: Browser rows, drag ghosts, the top bar's keyboard-as-MIDI toggle. An em
/// space holding the room: the flat keyboard is painted over it ([`paint_instrument_glyphs`],
/// [`paint_keyboard`]), since the fonts' only 🎹 is a shaded, perspective drawing.
pub(crate) const INSTRUMENT: &str = "\u{2003}";
/// An effect: Browser rows and drag ghosts.
pub(crate) const EFFECT: &str = "⚙";
/// Undo: the top bar and the editors' toolbars.
pub(crate) const UNDO: &str = "⟲";
/// Redo: the top bar and the editors' toolbars.
pub(crate) const REDO: &str = "⟳";
/// The piano roll's computer-keyboard button and the plugin wrapper's "keys to DAW" toggle.
pub(crate) const KEYBOARD: &str = "⌨";
/// The piano roll's ghost-notes toggle.
pub(crate) const GHOST_NOTES: &str = "👻";
/// An effect slot's Bypass button while the effect is bypassed.
pub(crate) const BYPASSED: &str = "◌";
/// An effect slot's Bypass button while the effect is active.
pub(crate) const ACTIVE: &str = "◉";
/// The top bar's Play button.
pub(crate) const PLAY: &str = "▶";
/// The top bar's Stop button.
pub(crate) const STOP: &str = "⏹";
/// The Record button and the "recording" labels.
pub(crate) const RECORD: &str = "⏺";
/// A folded-open entry in the automation targets dialog.
pub(crate) const FOLD_OPEN: &str = "▾";
/// A folded-closed entry in the automation targets dialog and Browser folders.
pub(crate) const FOLD_CLOSED: &str = "▸";
/// Warnings: the top bar, a track's missing-source mark, the sidechain notice, the Web tab.
pub(crate) const WARNING: &str = "⚠";
/// Installed / done in the Web tab.
pub(crate) const DONE: &str = "✔";
/// An update is available in the Web tab.
pub(crate) const UPDATE: &str = "⬆";
/// A download in progress in the Web tab.
pub(crate) const DOWNLOAD: &str = "⬇";
/// The Browser pickers' "up one directory" button.
pub(crate) const UP_DIR: &str = "⬆";
/// A drum kit: the Drum Kit's kit picker.
pub(crate) const DRUM_KIT: &str = "▣";
/// The Web tab's editor's pick.
pub(crate) const STAR: &str = "★";
/// A truncated or pending text.
pub(crate) const ELLIPSIS: &str = "…";

/// The metronome as line art, fitted and centred in `rect`. Unit geometry, in fractions of the
/// square that fits `rect` less one stroke: trapezoid body (top x 0.40..0.60 at y 0.11, base
/// x 0.25..0.75 at y 0.88), base plate x 0.20..0.80, y 0.88..1.0, knob circle (0.5, 0.06) r 0.05,
/// five beat marks x 0.46..0.54 at y 0.22 + 0.12 k, and the pendulum rod from (0.5, 0.88) to the
/// weight circle at (0.34, 0.24), r 0.05. `stroke` is the body's; the rod and weight use
/// `pendulum`. Callers size the stroke with `metronome_stroke`.
pub(crate) fn paint_metronome(
    painter: &egui::Painter,
    rect: egui::Rect,
    stroke: egui::Stroke,
    pendulum: egui::Color32,
) {
    painter.extend(metronome_shapes(rect, stroke, pendulum));
}

/// 1 px at the toggle's 16 px size, growing with the rect so a larger icon keeps its weight.
pub(crate) fn metronome_stroke(rect: egui::Rect, color: egui::Color32) -> egui::Stroke {
    egui::Stroke::new((rect.height() / 16.0).max(1.0), color)
}

fn metronome_shapes(
    rect: egui::Rect,
    stroke: egui::Stroke,
    pendulum: egui::Color32,
) -> Vec<egui::Shape> {
    use egui::{pos2, Shape};
    // Inset by the stroke so the outline stays inside `rect`.
    let area = rect.shrink(stroke.width);
    let side = area.height().min(area.width()).max(0.0);
    let origin = pos2(area.center().x - side / 2.0, area.top());
    let p = |x: f32, y: f32| pos2(origin.x + x * side, origin.y + y * side);
    let rod = egui::Stroke::new(stroke.width, pendulum);
    let mut shapes = vec![
        Shape::closed_line(
            vec![p(0.40, 0.11), p(0.60, 0.11), p(0.75, 0.88), p(0.25, 0.88)],
            stroke,
        ),
        Shape::rect_stroke(
            egui::Rect::from_min_max(p(0.20, 0.88), p(0.80, 1.0)),
            0.03 * side,
            stroke,
        ),
        Shape::circle_stroke(p(0.5, 0.06), 0.05 * side, stroke),
    ];
    for k in 0..5 {
        let y = 0.22 + 0.12 * k as f32;
        shapes.push(Shape::line_segment([p(0.46, y), p(0.54, y)], stroke));
    }
    shapes.push(Shape::line_segment([p(0.5, 0.88), p(0.34, 0.24)], rod));
    shapes.push(Shape::circle_filled(p(0.34, 0.24), 0.05 * side, pendulum));
    shapes
}

/// A flat, two-tone keyboard of five white keys and three black ones, centred in `rect` (the
/// width of an em, two thirds of it high): the outline and key lines in `color`, the black keys
/// filled with it.
pub(crate) fn paint_keyboard(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let width = rect.width().min(rect.height() * 1.2) * 0.9;
    let height = width * 0.62;
    let body = egui::Rect::from_center_size(rect.center(), egui::vec2(width, height));
    let stroke = egui::Stroke::new((height / 9.0).clamp(1.0, 1.5), color);
    let key = body.width() / 5.0;
    for i in 1..5 {
        let x = body.left() + key * i as f32;
        painter.line_segment(
            [egui::pos2(x, body.top()), egui::pos2(x, body.bottom())],
            stroke,
        );
    }
    // C D E F G: black keys between C-D, D-E and F-G.
    for boundary in [1.0, 2.0, 4.0] {
        let x = body.left() + key * boundary;
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x - key * 0.32, body.top()),
                egui::pos2(x + key * 0.32, body.top() + height * 0.6),
            ),
            0.0,
            color,
        );
    }
    painter.rect_stroke(body, 1.0, stroke);
}

/// Paints the flat keyboard over every [`INSTRUMENT`] placeholder in `galley`, laid out at
/// `pos`.
pub(crate) fn paint_instrument_glyphs(
    painter: &egui::Painter,
    pos: egui::Pos2,
    galley: &egui::Galley,
    color: egui::Color32,
) {
    let slot = INSTRUMENT.chars().next().unwrap_or(' ');
    for row in &galley.rows {
        for glyph in row.glyphs.iter().filter(|g| g.chr == slot) {
            paint_keyboard(
                painter,
                glyph.logical_rect().translate(pos.to_vec2()),
                color,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [&str; 22] = [
        SAMPLE,
        INSTRUMENT,
        EFFECT,
        UNDO,
        REDO,
        KEYBOARD,
        GHOST_NOTES,
        BYPASSED,
        ACTIVE,
        PLAY,
        STOP,
        RECORD,
        FOLD_OPEN,
        FOLD_CLOSED,
        WARNING,
        DONE,
        UPDATE,
        DOWNLOAD,
        UP_DIR,
        DRUM_KIT,
        STAR,
        ELLIPSIS,
    ];

    /// The instrument placeholder is a plain em space with a flat keyboard painted over it,
    /// inside the placeholder's own cell.
    #[test]
    fn the_instrument_placeholder_gets_a_flat_keyboard_in_its_cell() {
        let ctx = crate::fonts::context();
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let galley = ui.painter().layout_no_wrap(
                    format!("{INSTRUMENT} Synth"),
                    egui::FontId::proportional(crate::UI_FONT_SIZE),
                    egui::Color32::WHITE,
                );
                let cell = galley.rows[0].glyphs[0].logical_rect();
                paint_instrument_glyphs(
                    ui.painter(),
                    egui::Pos2::ZERO,
                    &galley,
                    egui::Color32::WHITE,
                );
                ui.data_mut(|d| d.insert_temp(egui::Id::new("cell"), cell));
            });
        });
        let cell: egui::Rect = ctx.data(|d| d.get_temp(egui::Id::new("cell"))).unwrap();
        let mut rects = 0;
        for clipped in &output.shapes {
            if let egui::Shape::Rect(r) = &clipped.shape {
                if r.rect.width() > 100.0 {
                    continue; // the panel's own background
                }
                assert!(
                    cell.expand(1.0).contains_rect(r.rect),
                    "{:?} outside {cell:?}",
                    r.rect
                );
                rects += 1;
            }
        }
        assert_eq!(rects, 4, "three black keys and the outline");
    }

    #[test]
    fn every_icon_renders_with_the_apps_fonts() {
        let chars: Vec<char> = ALL.iter().flat_map(|s| s.chars()).collect();
        let missing = crate::fonts::missing_glyphs(crate::fonts::font_definitions(), &chars);
        assert!(missing.is_empty(), "{missing:?} would draw as boxes");
    }

    /// Characters that live in `icons.rs` only. A scan of string literals, not a parse: comment
    /// lines and everything from a top-level `#[cfg(test)] mod` on are skipped.
    #[test]
    fn no_glyph_literal_outside_icons_rs() {
        let glyphs: Vec<char> = "🎵🎹🎛🥁🔊🔇↶↷⌨👻♩▶⏹⏺▼▲◀⚠✔⬆⬇⟲⟳★⏱◌◉▣⚙▾▸∿".chars().collect();
        let mut offenders = Vec::new();
        let mut stack = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                if !name.ends_with(".rs") || name.ends_with("_tests.rs") || name == "icons.rs" {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let mut lines = text.lines().peekable();
                while let Some(line) = lines.next() {
                    if line.starts_with("#[cfg(test)]")
                        && lines.peek().is_some_and(|n| n.starts_with("mod "))
                    {
                        break;
                    }
                    let code = line.trim_start();
                    if code.starts_with("//") {
                        continue;
                    }
                    if code.chars().any(|c| glyphs.contains(&c)) {
                        offenders.push(format!("{}: {code}", path.display()));
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "use ui::icons instead:\n{}",
            offenders.join("\n")
        );
    }

    fn solid(c: egui::Color32) -> egui::epaint::ColorMode {
        egui::epaint::ColorMode::Solid(c)
    }

    fn shapes_at(size: f32, pendulum: egui::Color32) -> (egui::Rect, Vec<egui::Shape>) {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(size, size));
        let stroke = metronome_stroke(rect, egui::Color32::GRAY);
        (rect, metronome_shapes(rect, stroke, pendulum))
    }

    #[test]
    fn metronome_stays_inside_its_rect() {
        let (rect, shapes) = shapes_at(16.0, egui::Color32::RED);
        let bounds = shapes.iter().fold(egui::Rect::NOTHING, |acc, s| {
            acc.union(s.visual_bounding_rect())
        });
        assert!(
            rect.expand(0.01).contains_rect(bounds),
            "{bounds:?} outside {rect:?}"
        );
    }

    #[test]
    fn pendulum_colour_is_only_on_the_rod_and_weight() {
        let red = egui::Color32::RED;
        let (_, shapes) = shapes_at(16.0, red);
        let coloured = shapes
            .iter()
            .filter(|s| match s {
                egui::Shape::LineSegment { stroke, .. } => stroke.color == solid(red),
                egui::Shape::Circle(c) => c.fill == red,
                _ => false,
            })
            .count();
        assert_eq!(coloured, 2);
        let stray = shapes
            .iter()
            .filter(|s| match s {
                egui::Shape::Path(p) => p.stroke.color == solid(red),
                egui::Shape::Rect(r) => r.stroke.color == red,
                _ => false,
            })
            .count();
        assert_eq!(stray, 0);
    }

    #[test]
    fn stroke_scales_with_the_rect() {
        let width = |size: f32| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size, size));
            metronome_stroke(rect, egui::Color32::GRAY).width
        };
        assert_eq!(width(16.0), 1.0);
        assert_eq!(width(8.0), 1.0);
        assert_eq!(width(32.0), 2.0);
    }

    /// Writes an SVG of the icon at 128 px for a human to judge: `cargo test --
    /// --ignored render_metronome_preview`, output in `/tmp/claude-metronome.svg`.
    #[test]
    #[ignore]
    fn render_metronome_preview() {
        let size = 128.0;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size, size));
        let stroke = metronome_stroke(rect, egui::Color32::from_gray(200));
        let accent = egui::Color32::from_rgb(70, 140, 230);
        let col = |c: egui::Color32| format!("rgb({},{},{})", c.r(), c.g(), c.b());
        let col_mode = |m: egui::epaint::ColorMode| match m {
            egui::epaint::ColorMode::Solid(c) => col(c),
            _ => panic!("gradient"),
        };
        let mut svg = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='{size}' height='{size}'>\
             <rect width='100%' height='100%' fill='#222'/>"
        );
        for shape in metronome_shapes(rect, stroke, accent) {
            match shape {
                egui::Shape::LineSegment { points, stroke } => svg.push_str(&format!(
                    "<line x1='{}' y1='{}' x2='{}' y2='{}' stroke='{}' stroke-width='{}' \
                     stroke-linecap='round'/>",
                    points[0].x,
                    points[0].y,
                    points[1].x,
                    points[1].y,
                    col_mode(stroke.color),
                    stroke.width
                )),
                egui::Shape::Circle(c) => svg.push_str(&format!(
                    "<circle cx='{}' cy='{}' r='{}' fill='{}' stroke='{}' stroke-width='{}'/>",
                    c.center.x,
                    c.center.y,
                    c.radius,
                    if c.fill == egui::Color32::TRANSPARENT {
                        "none".to_string()
                    } else {
                        col(c.fill)
                    },
                    col(c.stroke.color),
                    c.stroke.width
                )),
                egui::Shape::Path(p) => {
                    let pts: Vec<String> = p
                        .points
                        .iter()
                        .map(|q| format!("{},{}", q.x, q.y))
                        .collect();
                    svg.push_str(&format!(
                        "<polygon points='{}' fill='none' stroke='{}' stroke-width='{}'/>",
                        pts.join(" "),
                        col_mode(p.stroke.color),
                        p.stroke.width
                    ));
                }
                egui::Shape::Rect(r) => svg.push_str(&format!(
                    "<rect x='{}' y='{}' width='{}' height='{}' rx='{}' fill='none' \
                     stroke='{}' stroke-width='{}'/>",
                    r.rect.min.x,
                    r.rect.min.y,
                    r.rect.width(),
                    r.rect.height(),
                    r.rounding.nw,
                    col(r.stroke.color),
                    r.stroke.width
                )),
                other => panic!("unhandled shape {other:?}"),
            }
        }
        svg.push_str("</svg>");
        std::fs::write("/tmp/claude-metronome.svg", svg).unwrap();
    }
}
