//! The app's icon glyphs, named once. Every one must draw under the app's own fonts
//! (`fonts::font_definitions`); the tests below check that, and that no other file spells
//! one as a literal.

/// A sample: Browser sample rows, drag ghosts, the Drum Kit's sample line.
pub(crate) const SAMPLE: &str = "∿";
/// An instrument: Browser rows, the preset picker, drag ghosts (Bram's pick, 2026-10-10).
pub(crate) const INSTRUMENT: &str = "⊞";
/// Room for the top bar's keyboard-as-MIDI toggle, an em space: the flat keyboard is painted
/// over it ([`paint_keyboard`]), since the fonts' only 🎹 is a shaded, perspective drawing.
pub(crate) const KEYBOARD_SLOT: &str = "\u{2003}";
/// An effect: Browser rows and drag ghosts.
pub(crate) const EFFECT: &str = "⚙";
/// Undo: the top bar and the editors' toolbars.
pub(crate) const UNDO: &str = "⟲";
/// Redo: the top bar and the editors' toolbars.
pub(crate) const REDO: &str = "⟳";
/// The piano roll's computer-keyboard button and the plugin wrapper's "keys to DAW" toggle.
pub(crate) const KEYBOARD: &str = "⌨";
/// The "recording" labels (the Record button itself is painted: [`PaintedIcon::Record`]).
pub(crate) const RECORD: &str = "●";
/// A folded-open entry in the automation targets dialog.
pub(crate) const FOLD_OPEN: &str = "▾";
/// A folded-closed entry in the automation targets dialog and Browser folders.
pub(crate) const FOLD_CLOSED: &str = "▸";
/// Warnings: the top bar, a track's missing-source mark, the sidechain notice, the web catalogue.
pub(crate) const WARNING: &str = "⚠";
/// Installed / done in the web catalogue.
pub(crate) const DONE: &str = "✔";
/// An update is available in the web catalogue.
pub(crate) const UPDATE: &str = "⬆";
/// A download in progress in the web catalogue.
pub(crate) const DOWNLOAD: &str = "⬇";
/// The Browser pickers' "up one directory" button.
pub(crate) const UP_DIR: &str = "⬆";
/// The Online libraries window's Back button (beside Forward, like undo/redo).
pub(crate) const BACK: &str = "⬅";
/// The Online libraries window's Forward button.
pub(crate) const FORWARD: &str = "➡";
/// A drum kit: the Drum Kit's kit picker.
pub(crate) const DRUM_KIT: &str = "▣";
/// The web catalogue's editor's pick.
pub(crate) const STAR: &str = "★";
/// A generated MIDI clip (a step-grid): Browser generator rows and the lane's clip name.
pub(crate) const GENERATED: &str = "▦";
/// A Schrittmacher row's menu button (fill, nudge, randomize, copy, paste, clear).
pub(crate) const ROW_MENU: &str = "⚙";
/// A truncated or pending text.
pub(crate) const ELLIPSIS: &str = "…";
/// A frozen track, in its name and in the chain toggle's place.
pub(crate) const SNOWFLAKE: &str = "❄";
/// A MIDI file: Browser file rows.
pub(crate) const MIDI_FILE: &str = "♫";
/// A track being reordered: its drag ghost.
pub(crate) const REORDER: &str = "↕";
/// "Leads to": a MIDI device's claims in the Controls dialog, the stretch readout's tempo change,
/// the Triadic Synth's Mod and LFO -> Osc headings.
pub(crate) const LEADS_TO: &str = "→";
/// "Comes from": a MIDI take track's header names the port it records.
pub(crate) const COMES_FROM: &str = "←";
/// The last-MIDI-event readout for a note on.
pub(crate) const KEY_DOWN: &str = "↓";
/// The last-MIDI-event readout for a note off.
pub(crate) const KEY_UP: &str = "↑";
/// A plugin's own window, opened from its wrapper bar (a GUI that can't be embedded).
pub(crate) const EXTERNAL_WINDOW: &str = "❐";

/// The house line weight for line-art glyphs we draw ourselves: 0.075 of the glyph's
/// side (25 % lighter than the power symbol's first 0.1, Bram 2026-10-30), at least 0.9 px.
pub(crate) fn line_art_stroke(side: f32, color: egui::Color32) -> egui::Stroke {
    egui::Stroke::new((side * 0.075).max(0.9), color)
}

/// The power symbol (IEC 5009) as line art, centred in `rect`: a ring open at the top and a
/// stroke from the top down to the ring's centre. The app's fonts have no such glyph.
pub(crate) fn paint_power(painter: &egui::Painter, rect: egui::Rect, stroke: egui::Stroke) {
    painter.extend(power_shapes(rect, stroke));
}

fn power_shapes(rect: egui::Rect, stroke: egui::Stroke) -> Vec<egui::Shape> {
    use std::f32::consts::PI;
    let side = rect.width().min(rect.height()) - stroke.width;
    let centre = rect.center() + egui::vec2(0.0, 0.06 * side);
    let radius = 0.36 * side;
    // The gap at the top spans 80 degrees, the stroke runs through it.
    const STEPS: usize = 24;
    let (from, to) = (-PI / 2.0 + 0.7, -PI / 2.0 - 0.7 + 2.0 * PI);
    let ring: Vec<egui::Pos2> = (0..=STEPS)
        .map(|i| {
            let a = from + (to - from) * i as f32 / STEPS as f32;
            centre + radius * egui::vec2(a.cos(), a.sin())
        })
        .collect();
    let top = egui::pos2(centre.x, centre.y - radius - 0.1 * side);
    vec![
        egui::Shape::line(ring, stroke),
        egui::Shape::line_segment([top, centre], stroke),
    ]
}

/// A drawn icon. The fonts have no Pause, Stop or Record glyph, so the transport faces are
/// drawn (which also gives them one visual weight); `Plug`, `Link` and `Folder` are Bram's own
/// drawings for rows of text ([`RowIcon`]); `Pen`, `Brush`, `Knife` and `Speaker` face the Edit,
/// Paint, Cut and Listen pills.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PaintedIcon {
    Play,
    Pause,
    Stop,
    Record,
    /// A plugin file: a plug seen at an angle, filled.
    Plug,
    /// A route or automation link: two interlocking chain links, outlined.
    Link,
    /// A folder: an open folder, outlined in one stroke.
    Folder,
    /// A pencil, tip at the lower left: the piano roll's Edit mode.
    Pen,
    /// A paint brush, its bristles filled so it never reads as the pencil: Paint mode.
    Brush,
    /// A kitchen knife, blade to the upper left, its handle filled: Cut mode.
    Knife,
    /// A loudspeaker with two sound arcs: the Listen tool.
    Speaker,
    /// A circle with a lower-case "i": the callout's information mark.
    Info,
}

/// What leads a row of text: a font glyph, or a drawn icon laid out by `widgets::icon_label`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RowIcon {
    Glyph(&'static str),
    Painted(PaintedIcon),
}

impl From<&'static str> for RowIcon {
    fn from(glyph: &'static str) -> Self {
        RowIcon::Glyph(glyph)
    }
}

impl From<PaintedIcon> for RowIcon {
    fn from(icon: PaintedIcon) -> Self {
        RowIcon::Painted(icon)
    }
}

/// `icon` in `color`, centred in `rect`: a transport face at half its smaller side, the others
/// filling it.
pub(crate) fn paint_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    icon: PaintedIcon,
    color: egui::Color32,
) {
    painter.extend(icon_shapes(rect, icon, color));
}

fn icon_shapes(rect: egui::Rect, icon: PaintedIcon, color: egui::Color32) -> Vec<egui::Shape> {
    use egui::{pos2, vec2, Rect, Shape};
    let side = rect.width().min(rect.height()) * 0.5;
    let c = rect.center();
    let bar = |dx: f32| {
        Shape::rect_filled(
            Rect::from_center_size(c + vec2(dx, 0.0), vec2(side * 0.34, side)),
            0.0,
            color,
        )
    };
    match icon {
        PaintedIcon::Play => vec![Shape::convex_polygon(
            vec![
                pos2(c.x - side * 0.4, c.y - side * 0.55),
                pos2(c.x + side * 0.6, c.y),
                pos2(c.x - side * 0.4, c.y + side * 0.55),
            ],
            color,
            egui::Stroke::NONE,
        )],
        PaintedIcon::Pause => vec![bar(-side * 0.3), bar(side * 0.3)],
        PaintedIcon::Stop => vec![Shape::rect_filled(
            Rect::from_center_size(c, vec2(side, side)),
            0.0,
            color,
        )],
        PaintedIcon::Record => vec![Shape::circle_filled(c, side * 0.5, color)],
        PaintedIcon::Info => {
            // line, not a border: the ring and the stem of the "i"
            let stroke = egui::Stroke::new(1.2_f32, color);
            let r = rect.width().min(rect.height()) * 0.5 - stroke.width;
            vec![
                Shape::circle_stroke(c, r, stroke),
                Shape::circle_filled(c - vec2(0.0, r * 0.45), r * 0.14 + 0.4, color),
                Shape::line_segment([c - vec2(0.0, r * 0.1), c + vec2(0.0, r * 0.5)], stroke),
            ]
        }
        PaintedIcon::Plug
        | PaintedIcon::Link
        | PaintedIcon::Folder
        | PaintedIcon::Pen
        | PaintedIcon::Brush
        | PaintedIcon::Knife
        | PaintedIcon::Speaker => drawing_shapes(rect, icon, color),
    }
}

/// One piece of a drawing, in the drawing's own units.
enum Part {
    Fill(Vec<egui::Pos2>),
    Disc(egui::Pos2, f32),
    Line(Vec<egui::Pos2>),
    Outline(Vec<egui::Pos2>),
}

/// A rounded rectangle's outline: centre `c`, half sides `half`, corner radius `r`, turned by
/// `turn` radians.
fn rounded_rect(c: egui::Pos2, half: egui::Vec2, r: f32, turn: f32) -> Vec<egui::Pos2> {
    use std::f32::consts::FRAC_PI_2;
    const STEPS: usize = 4;
    let (sin, cos) = turn.sin_cos();
    let mut points = Vec::new();
    for (corner, (sx, sy)) in [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)]
        .into_iter()
        .enumerate()
    {
        let centre = egui::vec2(sx * (half.x - r), sy * (half.y - r));
        for i in 0..=STEPS {
            let a = (corner as f32 + i as f32 / STEPS as f32) * FRAC_PI_2;
            let p = centre + r * egui::vec2(a.cos(), a.sin());
            points.push(c + egui::vec2(p.x * cos - p.y * sin, p.x * sin + p.y * cos));
        }
    }
    points
}

fn plug_parts() -> (Vec<Part>, f32) {
    use egui::pos2;
    // Upright: flat side at y 0 with two prongs above it, the round half below, the cable under
    // that; the whole turned 40 degrees clockwise.
    const BODY: f32 = 0.3;
    const PRONG: f32 = 0.05;
    let body: Vec<egui::Pos2> = (0..=12)
        .map(|i| {
            let a = std::f32::consts::PI * i as f32 / 12.0;
            pos2(BODY * a.cos(), BODY * a.sin())
        })
        .collect();
    let mut parts = vec![Part::Fill(body)];
    for x in [-0.13, 0.13] {
        parts.push(Part::Fill(vec![
            pos2(x - PRONG, -0.23),
            pos2(x + PRONG, -0.23),
            pos2(x + PRONG, 0.0),
            pos2(x - PRONG, 0.0),
        ]));
        parts.push(Part::Disc(pos2(x, -0.23), PRONG));
    }
    parts.push(Part::Fill(vec![
        pos2(-PRONG, BODY - 0.02),
        pos2(PRONG, BODY - 0.02),
        pos2(PRONG, 0.62),
        pos2(-PRONG, 0.62),
    ]));
    (parts, 40f32.to_radians())
}

fn link_parts() -> (Vec<Part>, f32) {
    use egui::{pos2, vec2};
    // Two rounded links lying along the rising diagonal, overlapping at their ends.
    let turn = -std::f32::consts::FRAC_PI_4;
    let half = vec2(0.32, 0.15);
    (
        vec![
            Part::Outline(rounded_rect(pos2(0.3, 0.7), half, 0.12, turn)),
            Part::Outline(rounded_rect(pos2(0.7, 0.3), half, 0.12, turn)),
        ],
        0.0,
    )
}

fn folder_parts() -> (Vec<Part>, f32) {
    use egui::pos2;
    // The back panel with its tab at the top left, then the front flap slanted forward.
    let path = [
        (0.0, 0.88),
        (0.0, 0.1),
        (0.38, 0.1),
        (0.5, 0.26),
        (0.84, 0.26),
        (0.84, 0.42),
        (1.0, 0.42),
        (0.8, 0.88),
        (0.0, 0.88),
        (0.22, 0.42),
        (0.84, 0.42),
    ];
    (
        vec![Part::Line(path.map(|(x, y)| pos2(x, y)).to_vec())],
        0.0,
    )
}

/// Line segments, each its own `Part::Line`.
fn segments(points: &[[(f32, f32); 2]]) -> Vec<Part> {
    points
        .iter()
        .map(|ends| Part::Line(ends.map(|(x, y)| egui::pos2(x, y)).to_vec()))
        .collect()
}

fn pen_parts() -> (Vec<Part>, f32) {
    // Upright, tip down: the body's two sides and its end, the band of the eraser, the collar
    // where the sharpened cone starts, and the cone to the tip; leaned 45 degrees clockwise,
    // which takes the tip to the lower left.
    let parts = segments(&[
        [(0.38, 0.0), (0.62, 0.0)],
        [(0.38, 0.0), (0.38, 0.72)],
        [(0.62, 0.0), (0.62, 0.72)],
        [(0.38, 0.14), (0.62, 0.14)],
        [(0.38, 0.72), (0.62, 0.72)],
        [(0.38, 0.72), (0.5, 1.0)],
        [(0.62, 0.72), (0.5, 1.0)],
    ]);
    (parts, 45f32.to_radians())
}

fn brush_parts() -> (Vec<Part>, f32) {
    use egui::pos2;
    // Upright, bristles down: a thin handle, the ferrule as a small box, then the bristles as
    // one filled flame; leaned as the pen is, so the two differ in their ends, not their angle.
    let mut parts = segments(&[
        [(0.5, 0.0), (0.5, 0.48)],
        [(0.41, 0.48), (0.59, 0.48)],
        [(0.41, 0.48), (0.41, 0.64)],
        [(0.59, 0.48), (0.59, 0.64)],
    ]);
    parts.push(Part::Fill(vec![
        pos2(0.41, 0.64),
        pos2(0.59, 0.64),
        pos2(0.65, 0.8),
        pos2(0.5, 1.0),
        pos2(0.35, 0.8),
    ]));
    (parts, 45f32.to_radians())
}

fn knife_parts() -> (Vec<Part>, f32) {
    use egui::pos2;
    // Lying flat, point to the left: the straight spine, the bolster, the edge rising in one
    // long bevel to a sharp point, and the filled handle; turned 35 degrees clockwise, which
    // lifts the point to the upper left, away from the pen's lower-left tip.
    let blade = [(0.0, 0.4), (0.6, 0.4), (0.6, 0.62), (0.4, 0.62), (0.0, 0.4)];
    (
        vec![
            Part::Line(blade.map(|(x, y)| pos2(x, y)).to_vec()),
            Part::Fill(vec![
                pos2(0.64, 0.43),
                pos2(1.0, 0.43),
                pos2(1.0, 0.59),
                pos2(0.64, 0.59),
            ]),
        ],
        35f32.to_radians(),
    )
}

fn speaker_parts() -> (Vec<Part>, f32) {
    use egui::pos2;
    // The box and its cone as one outline, then two arcs of sound centred on the cone's mouth.
    let body = [
        (0.0, 0.36),
        (0.22, 0.36),
        (0.5, 0.1),
        (0.5, 0.9),
        (0.22, 0.64),
        (0.0, 0.64),
    ];
    let mut parts = vec![Part::Outline(body.map(|(x, y)| pos2(x, y)).to_vec())];
    for radius in [0.22_f32, 0.42] {
        let arc = (0..=6).map(|i| {
            let a = (i as f32 / 6.0 - 0.5) * 100f32.to_radians();
            pos2(0.5 + radius * a.cos(), 0.5 + radius * a.sin())
        });
        parts.push(Part::Line(arc.collect()));
    }
    (parts, 0.0)
}

/// A drawing turned, then scaled to fill the largest square that fits `rect` less one stroke,
/// and centred. The drawing's own units never leave this function.
fn drawing_shapes(rect: egui::Rect, icon: PaintedIcon, color: egui::Color32) -> Vec<egui::Shape> {
    use egui::{pos2, vec2, Shape};
    let (parts, turn) = match icon {
        PaintedIcon::Plug => plug_parts(),
        PaintedIcon::Link => link_parts(),
        PaintedIcon::Pen => pen_parts(),
        PaintedIcon::Brush => brush_parts(),
        PaintedIcon::Knife => knife_parts(),
        PaintedIcon::Speaker => speaker_parts(),
        _ => folder_parts(),
    };
    let (sin, cos) = turn.sin_cos();
    let turned = |p: egui::Pos2| pos2(p.x * cos - p.y * sin, p.x * sin + p.y * cos);
    let mut bounds = egui::Rect::NOTHING;
    for part in &parts {
        match part {
            Part::Disc(c, r) => {
                let c = turned(*c);
                bounds.extend_with(c - vec2(*r, *r));
                bounds.extend_with(c + vec2(*r, *r));
            }
            Part::Fill(points) | Part::Line(points) | Part::Outline(points) => {
                points.iter().for_each(|p| bounds.extend_with(turned(*p)));
            }
        }
    }
    let full = rect.width().min(rect.height());
    let stroke = line_art_stroke(full, color);
    let scale = (full - stroke.width).max(0.0) / bounds.width().max(bounds.height());
    let place = |p: egui::Pos2| rect.center() + (turned(p) - bounds.center()) * scale;
    let placed = |points: Vec<egui::Pos2>| points.into_iter().map(place).collect::<Vec<_>>();
    parts
        .into_iter()
        .map(|part| match part {
            Part::Fill(points) => Shape::convex_polygon(placed(points), color, egui::Stroke::NONE),
            Part::Disc(c, r) => Shape::circle_filled(place(c), r * scale, color),
            Part::Line(points) => Shape::line(placed(points), stroke),
            Part::Outline(points) => Shape::closed_line(placed(points), stroke),
        })
        .collect()
}

/// A broom as line art, fitted and centred in `rect`, leaning right. Unit geometry, upright
/// before the 35 degree lean: the handle from (0.5, 0) to (0.5, 0.6), a crossbar x 0.35..0.65
/// at y 0.6, and four hairs fanning from x 0.38..0.62 on it to x 0.26..0.74 at y 1.0.
pub(crate) fn paint_broom(painter: &egui::Painter, rect: egui::Rect, stroke: egui::Stroke) {
    painter.extend(broom_shapes(rect, stroke));
}

fn broom_shapes(rect: egui::Rect, stroke: egui::Stroke) -> Vec<egui::Shape> {
    use egui::{pos2, vec2, Shape};
    let mut lines = vec![
        [pos2(0.5, 0.0), pos2(0.5, 0.6)],
        [pos2(0.35, 0.6), pos2(0.65, 0.6)],
    ];
    for (top, bottom) in [(0.38, 0.26), (0.46, 0.42), (0.54, 0.58), (0.62, 0.74)] {
        lines.push([pos2(top, 0.6), pos2(bottom, 1.0)]);
    }
    let (sin, cos) = 35f32.to_radians().sin_cos();
    let lean = |p: egui::Pos2| {
        let (x, y) = (p.x - 0.5, p.y - 0.5);
        vec2(x * cos - y * sin, x * sin + y * cos)
    };
    let bounds = lines.iter().flatten().fold(egui::Rect::NOTHING, |r, p| {
        r.union(egui::Rect::from_min_size(
            lean(*p).to_pos2(),
            egui::Vec2::ZERO,
        ))
    });
    // Inset by the stroke so the lines stay inside `rect`.
    let side = (rect.width().min(rect.height()) - stroke.width).max(0.0);
    let scale = side / bounds.width().max(bounds.height());
    let place = |p: egui::Pos2| rect.center() + (lean(p) - bounds.center().to_vec2()) * scale;
    lines
        .into_iter()
        .map(|line| Shape::line_segment(line.map(place), stroke))
        .collect()
}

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
            egui::StrokeKind::Middle,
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
    painter.rect_stroke(body, 1.0, stroke, egui::StrokeKind::Middle);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [&str; 26] = [
        SAMPLE,
        INSTRUMENT,
        EFFECT,
        UNDO,
        REDO,
        KEYBOARD,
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
        GENERATED,
        ROW_MENU,
        MIDI_FILE,
        REORDER,
        LEADS_TO,
        KEY_DOWN,
        KEY_UP,
        EXTERNAL_WINDOW,
        SNOWFLAKE,
    ];

    /// The power symbol stays inside the rect it is given, whatever its size.
    #[test]
    fn the_power_symbol_stays_in_its_rect() {
        for size in [12.0_f32, 16.0, 24.0] {
            let rect = egui::Rect::from_min_size(egui::pos2(5.0, 7.0), egui::vec2(size, size));
            let stroke = egui::Stroke::new(1.5_f32, egui::Color32::WHITE);
            let mut points = Vec::new();
            for shape in power_shapes(rect, stroke) {
                match shape {
                    egui::Shape::Path(path) => points.extend(path.points),
                    egui::Shape::LineSegment { points: p, .. } => points.extend(p),
                    other => panic!("unexpected shape {other:?}"),
                }
            }
            let inner = rect.shrink(stroke.width / 2.0 - 0.01);
            assert!(
                points.iter().all(|p| inner.contains(*p)),
                "{size}: {points:?}"
            );
        }
    }

    /// Every painted icon stays inside the rect it is given, whatever its size, and the
    /// drawings (the row icons and the piano roll's mode glyphs) fill most of it.
    #[test]
    fn every_painted_icon_stays_inside_its_rect() {
        use PaintedIcon::*;
        for size in [
            egui::vec2(28.0, 20.0),
            egui::vec2(12.0, 12.0),
            egui::vec2(16.0, 16.0),
        ] {
            let rect = egui::Rect::from_min_size(egui::pos2(5.0, 7.0), size);
            for icon in [
                Play, Pause, Stop, Record, Plug, Link, Folder, Pen, Brush, Knife, Speaker, Info,
            ] {
                let bounds = icon_shapes(rect, icon, egui::Color32::WHITE)
                    .iter()
                    .fold(egui::Rect::NOTHING, |acc, s| {
                        acc.union(s.visual_bounding_rect())
                    });
                assert!(
                    rect.expand(0.01).contains_rect(bounds),
                    "{icon:?} {size:?}: {bounds:?}"
                );
                if matches!(icon, Plug | Link | Folder | Pen | Brush | Knife | Speaker) {
                    let side = size.x.min(size.y);
                    assert!(
                        bounds.width().max(bounds.height()) > side * 0.9,
                        "{icon:?} {size:?}: {bounds:?}"
                    );
                }
            }
        }
    }

    /// The route ghost draws the chain links, then the name beside them.
    #[test]
    fn the_drag_label_shows_the_link_icon_and_the_name() {
        let ctx = crate::fonts::context();
        // An area is hidden for the frame that sizes it.
        let mut output = Default::default();
        for _ in 0..2 {
            output = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                let ctx = &ui.ctx().clone();
                crate::ui::draw_icon_drag_ghost(
                    ctx,
                    Some(egui::pos2(50.0, 50.0)),
                    PaintedIcon::Link,
                    "Route",
                );
            });
        }
        fn walk(shape: &egui::Shape, texts: &mut Vec<egui::Rect>, paths: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Text(t) => {
                    assert_eq!(t.galley.text(), "Route");
                    texts.push(t.galley.rect.translate(t.pos.to_vec2()));
                }
                egui::Shape::Path(p) => paths.push(p.visual_bounding_rect()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, texts, paths)),
                _ => {}
            }
        }
        let (mut texts, mut paths) = (Vec::new(), Vec::new());
        output
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut texts, &mut paths));
        assert_eq!(texts.len(), 1, "the name");
        let links = paths.iter().filter(|r| r.width() > 4.0).count();
        assert_eq!(links, 2, "two chain links: {paths:?}");
        assert!(paths.iter().all(|r| r.center().x < texts[0].center().x));
    }

    /// The broom stays inside the rect it is given, whatever its size.
    #[test]
    fn the_broom_stays_in_its_rect() {
        for size in [12.0_f32, 14.0, 24.0] {
            let rect =
                egui::Rect::from_min_size(egui::pos2(5.0, 7.0), egui::vec2(size, size * 1.2));
            let stroke = line_art_stroke(size, egui::Color32::WHITE);
            let bounds = broom_shapes(rect, stroke)
                .iter()
                .fold(egui::Rect::NOTHING, |acc, s| {
                    acc.union(s.visual_bounding_rect())
                });
            assert!(
                rect.expand(0.01).contains_rect(bounds),
                "{size}: {bounds:?} outside {rect:?}"
            );
        }
    }

    /// The flat keyboard stays inside the rect it is given.
    #[test]
    fn the_flat_keyboard_stays_in_its_rect() {
        let ctx = crate::fonts::context();
        let cell = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(14.0, 16.0));
        let output = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                paint_keyboard(ui.painter(), cell, egui::Color32::WHITE);
            });
        });
        let mut rects = 0;
        for clipped in &output.shapes {
            if let egui::Shape::Rect(r) = &clipped.shape {
                if r.rect.width() > 100.0 {
                    continue; // the panel's own background
                }
                assert!(cell.contains_rect(r.rect), "{:?} outside {cell:?}", r.rect);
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

    /// A symbol, not prose: arrows, technical and geometric symbols, dingbats, braille, musical
    /// symbols and the emoji planes. Typographic punctuation (U+2000-206F), letters and the
    /// mathematical operators (`≤`, `−`) are text.
    fn is_symbol(c: char) -> bool {
        matches!(c as u32,
            0x2190..=0x21FF | 0x2300..=0x2BFF | 0x1D100..=0x1D1FF | 0x1F000..=0x1FAFF)
    }

    /// The lines of `text` that put a symbol in code: comment lines and `#[cfg(test)]` items
    /// are skipped.
    fn symbol_lines(text: &str) -> Vec<String> {
        crate::source_audit::production_lines(text)
            .into_iter()
            .map(|(_, line)| line.trim_start())
            .filter(|code| !code.starts_with("//") && code.chars().any(is_symbol))
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn the_glyph_audit_flags_a_planted_symbol_and_not_prose() {
        assert_eq!(symbol_lines("let a = \"\u{1F4C1} x\";").len(), 1);
        assert_eq!(symbol_lines("let a = \"\u{2192}\";").len(), 1);
        assert!(symbol_lines("let a = \"a \u{2014} b\u{2026} \u{2264} \u{00B0}\";").is_empty());
        assert!(symbol_lines("// \u{1F4C1}\n#[cfg(test)]\nmod t {\n\"\u{1F4C1}\"\n}\n").is_empty());
        assert_eq!(
            symbol_lines("#[cfg(test)]\nmod t {\n}\n\"\u{1F4C1}\"").len(),
            1
        );
    }

    /// Symbols live in `icons.rs` only. A scan of lines, not a parse.
    #[test]
    fn no_glyph_literal_outside_icons_rs() {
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
                if !name.ends_with(".rs")
                    || name.ends_with("_tests.rs")
                    || name == "tests.rs"
                    || name == "icons.rs"
                    || crate::source_audit::is_test_module_file(&path)
                {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for code in symbol_lines(&text) {
                    offenders.push(format!("{}: {code}", path.display()));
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
                egui::Shape::LineSegment { stroke, .. } => stroke.color == red,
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
                    col(stroke.color),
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
                    f32::from(r.corner_radius.nw),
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
