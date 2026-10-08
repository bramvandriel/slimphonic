//! The canvas's geometry (plan 8, 29): one source for where things are,
//! read by the audio side (mics, sympathetic strings) and the panel that
//! draws and edits it. Pure and allocation-free.
//!
//! Coordinates. A top view, the player at the bottom. *Canvas units* are
//! Size units: the cabinet's long side is 1, so a mic "0.15 from the
//! board" stays close whatever the Size knob says (plan 9's zone law is
//! Size-relative); metres are canvas units times Size. The origin is the
//! cabinet's centre, +x is treble (right, the Key spread's direction), +y
//! is away from the player (toward the nut: the strings run up from the
//! bridge). *Plate coordinates* (u, v) in 0..1 are the body's mode-shape
//! square (`body.rs`, phi = sin(pi p u) sin(pi q v)) laid over the
//! outline's bounding box, u along x and v along y.
//!
//! A mic sits in polar form around the centre: an angle (0 in front of
//! the player, +90 to the treble side), a *distance travel* 0..1 (a
//! third each for inside, close and far, see [`radius_for_travel`]) and
//! an aim relative to facing the centre. Polar keeps the musical moves
//! one parameter each ("pull the mic back", "walk around the box") and
//! keeps a mic's relation to the box through a Shape switch.

use crate::bridge::Template;

/// The templates, in the Shape pill's order.
pub const TEMPLATES: [Template; Template::COUNT] = Template::ALL;

/// Points on each outline polygon.
pub const OUTLINE_POINTS: usize = 96;

/// The distance travel's zone ends: inside up to a third, close up to two
/// thirds, far beyond.
pub const INSIDE_END: f64 = 1.0 / 3.0;
pub const CLOSE_END: f64 = 2.0 / 3.0;
/// How far the close zone reaches past the outline (Size units, plan 9:
/// close is 0 <= s < 0.5 Size), and the far zone's end.
pub const CLOSE_REACH: f64 = 0.5;
pub const FAR_REACH: f64 = 5.0;

/// Most holes a template draws (the Holes pill's largest count).
pub const MAX_HOLES: usize = 6;

/// The cabinet's bounding box (width, height) in Size units: the long
/// side is 1. An upright's board is wide (bass to treble), a guitar's and
/// a violin's body long along the strings.
pub fn board_size(template: Template) -> (f64, f64) {
    match template {
        Template::Upright => (1.0, 0.62),
        // The Rounded plate law's 0.5 x 0.38 aspect, long along y.
        Template::Rounded => (0.76, 1.0),
        // The Violin's 0.36 x 0.2.
        Template::Violin => (0.56, 1.0),
        // A concert grand's case, 1.57 x 2.74 m.
        Template::Grand => (GRAND_WIDTH, 1.0),
        // The Harp lies along x like the Upright (the bridge line, Key
        // spread, runs along the board's length).
        Template::Harp => (1.0, 0.5),
    }
}

/// Where the bridge drives the plate (plate coordinates): an upright's
/// long bass bridge left of centre, a guitar's in the lower bout, a
/// violin's between the f-holes on the bass-bar side.
pub fn bridge_point(template: Template) -> (f64, f64) {
    match template {
        Template::Upright => (0.35, 0.45),
        Template::Rounded => (0.45, 0.3),
        Template::Violin => (0.45, 0.4),
        // The long bridge's tenor stretch, a little left of the middle
        // and toward the keyboard, off the (1, 2) mode's node line.
        Template::Grand => (0.38, 0.42),
        // The strings enter along the centre line (a little off it, so
        // the board's cross modes are excited, weakly), at A4's place
        // toward the middle of the board.
        Template::Harp => (0.55, 0.43),
    }
}

/// The Grand's case width re its length.
const GRAND_WIDTH: f64 = 0.58;
/// The Grand's outline, in canvas-y from the keyboard edge (-0.5): the
/// cheek's end, where the bentside starts, and the bentside's end, where
/// the tail's curve starts.
const GRAND_CHEEK_END: f64 = -0.32;
const GRAND_BENT_END: f64 = 0.34;
/// How far in (share of the width) the bentside comes at the tail.
const GRAND_BEND_IN: f64 = 0.55;
/// Where the tail's curve meets the spine (canvas y).
const GRAND_SPINE_TOP: f64 = 0.3;

/// The Grand's bentside x at canvas height `y` (cheek end to bent end):
/// half an S, half straight, so it is still heading for the tail where
/// the tail's curve takes over (the outline stays star-shaped around the
/// centre).
fn grand_bentside(y: f64) -> (f64, f64) {
    let w = GRAND_WIDTH;
    let span = GRAND_BENT_END - GRAND_CHEEK_END;
    let t = ((y - GRAND_CHEEK_END) / span).clamp(0.0, 1.0);
    let s = 0.5 * t * t * (3.0 - 2.0 * t) + 0.5 * t;
    let ds = (0.5 * 6.0 * t * (1.0 - t) + 0.5) / span;
    (w / 2.0 - GRAND_BEND_IN * w * s, -GRAND_BEND_IN * w * ds)
}

/// The Grand's case seen from above, the keyboard at the bottom: the
/// cheek (a short straight treble side), the bentside sweeping in toward
/// the tail, the round tail and the long straight spine on the bass side,
/// counter-clockwise from the keyboard's treble corner.
fn grand_outline(points: &mut [(f64, f64); OUTLINE_POINTS]) {
    let (w, h) = (GRAND_WIDTH, 1.0);
    let (x0, x1) = (-w / 2.0, w / 2.0);
    let (cheek, bent, tail, spine) = (6, 40, 24, 14);
    let keys = OUTLINE_POINTS - cheek - bent - tail - spine;
    let mut k = 0;
    let mut push = |p: (f64, f64)| {
        points[k] = p;
        k += 1;
    };
    for i in 0..cheek {
        let f = i as f64 / cheek as f64;
        push((x1, -h / 2.0 + f * (GRAND_CHEEK_END + h / 2.0)));
    }
    for i in 0..bent {
        let y = GRAND_CHEEK_END + (GRAND_BENT_END - GRAND_CHEEK_END) * i as f64 / bent as f64;
        push((grand_bentside(y).0, y));
    }
    // The tail: a cubic from the bentside's end, along its heading, round
    // to the spine, arriving straight down it.
    let p0 = (grand_bentside(GRAND_BENT_END).0, GRAND_BENT_END);
    let slope = grand_bentside(GRAND_BENT_END).1;
    let len = (slope * slope + 1.0).sqrt();
    let reach = 0.16;
    let p1 = (p0.0 + reach * slope / len, p0.1 + reach / len);
    let p3 = (x0, GRAND_SPINE_TOP);
    let p2 = (x0, GRAND_SPINE_TOP + 0.2);
    for i in 0..tail {
        let t = i as f64 / tail as f64;
        let u = 1.0 - t;
        let b = |a: f64, b: f64, c: f64, d: f64| {
            u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
        };
        push((b(p0.0, p1.0, p2.0, p3.0), b(p0.1, p1.1, p2.1, p3.1)));
    }
    for i in 0..spine {
        let f = i as f64 / spine as f64;
        push((x0, GRAND_SPINE_TOP - f * (GRAND_SPINE_TOP + h / 2.0)));
    }
    for i in 0..keys {
        let f = i as f64 / keys as f64;
        push((x0 + f * w, -h / 2.0));
    }
}

/// The Harp's half width (canvas y) at canvas x: a slender trapezoid, wide
/// at the bass end (-x) and narrowing toward the treble, the corners
/// rounded off. (Drawn about twice as wide as the 1.6 m board's 0.1-0.4 m
/// against its length, for the canvas's mics and rattles to have room.)
fn harp_half_width(x: f64) -> f64 {
    let t = (x + 0.5).clamp(0.0, 1.0);
    let end = (1.0 - (2.0 * t - 1.0).abs().powi(8)).max(0.0).sqrt();
    (0.25 - 0.05 * t) * end.max(0.05)
}

/// The Harp's soundboard from above, the bass end to the left: along the
/// bottom edge (the player's side, -y) to the treble end and back along
/// the top, counter-clockwise from the bass end.
fn harp_outline(points: &mut [(f64, f64); OUTLINE_POINTS]) {
    let half = OUTLINE_POINTS / 2;
    for k in 0..half {
        let t = 0.5 - 0.5 * (std::f64::consts::PI * k as f64 / half as f64).cos();
        let x = t - 0.5;
        points[k] = (x, -harp_half_width(x));
        let t = 0.5 + 0.5 * (std::f64::consts::PI * k as f64 / half as f64).cos();
        let x = t - 0.5;
        points[half + k] = (x, harp_half_width(x));
    }
}

/// A plate point in canvas units.
pub fn plate_to_canvas(template: Template, (u, v): (f64, f64)) -> (f64, f64) {
    let (w, h) = board_size(template);
    ((u - 0.5) * w, (v - 0.5) * h * template_flip(template))
}

/// The Harp's plate v runs away from the player (+y on the canvas is the
/// far side of its long board); the others' run toward +y.
fn template_flip(template: Template) -> f64 {
    if template == Template::Harp {
        -1.0
    } else {
        1.0
    }
}

/// A canvas point in plate coordinates (not clamped).
pub fn canvas_to_plate(template: Template, (x, y): (f64, f64)) -> (f64, f64) {
    let (w, h) = board_size(template);
    (x / w + 0.5, y / h * template_flip(template) + 0.5)
}

/// The unit vector at `angle_deg`: 0 toward the player (-y), +90 toward
/// the treble side (+x).
pub fn direction(angle_deg: f64) -> (f64, f64) {
    let a = angle_deg.to_radians();
    (a.sin(), -a.cos())
}

/// The angle (degrees, -180..180) of the direction from the centre to
/// `p` (0 for the centre itself).
pub fn angle_of((x, y): (f64, f64)) -> f64 {
    if x == 0.0 && y == 0.0 {
        return 0.0;
    }
    x.atan2(-y).to_degrees()
}

/// Wraps an angle into -180..180.
pub fn wrap_degrees(a: f64) -> f64 {
    let w = (a + 180.0).rem_euclid(360.0) - 180.0;
    if w == -180.0 {
        180.0
    } else {
        w
    }
}

fn length((x, y): (f64, f64)) -> f64 {
    x.hypot(y)
}

fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A template's outline: a closed polygon in canvas units, counter-
/// clockwise, star-shaped around the centre (every ray from the centre
/// crosses it once).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline {
    pub template: Template,
    pub points: [(f64, f64); OUTLINE_POINTS],
}

impl Outline {
    pub fn new(template: Template) -> Self {
        let (w, h) = board_size(template);
        let n = OUTLINE_POINTS;
        let mut points = [(0.0, 0.0); OUTLINE_POINTS];
        match template {
            Template::Upright => {
                // A rounded rectangle: a quarter circle of radius r at
                // each corner, n / 4 points each.
                let r = 0.05;
                let per = n / 4;
                let corners = [
                    (w / 2.0 - r, -h / 2.0 + r, -90.0),
                    (w / 2.0 - r, h / 2.0 - r, 0.0),
                    (-w / 2.0 + r, h / 2.0 - r, 90.0),
                    (-w / 2.0 + r, -h / 2.0 + r, 180.0),
                ];
                for (c, &(cx, cy, start)) in corners.iter().enumerate() {
                    for k in 0..per {
                        let a = (start + 90.0 * k as f64 / (per - 1) as f64).to_radians();
                        points[c * per + k] = (cx + r * a.cos(), cy + r * a.sin());
                    }
                }
            }
            Template::Rounded => {
                // A superellipse |x/a|^2.4 + |y/b|^2.4 = 1: a rounded box,
                // fuller in the corners than an ellipse.
                const N: f64 = 2.4;
                let (a, b) = (w / 2.0, h / 2.0);
                for (k, p) in points.iter_mut().enumerate() {
                    let t = 2.0 * std::f64::consts::PI * k as f64 / n as f64
                        - 0.5 * std::f64::consts::PI;
                    let (c, s) = (t.cos(), t.sin());
                    *p = (
                        a * c.signum() * c.abs().powf(2.0 / N),
                        b * s.signum() * s.abs().powf(2.0 / N),
                    );
                }
            }
            Template::Violin => {
                // Up the treble side and back down the bass side, half
                // width `violin_half_width(v)`; v spaced by a cosine so the
                // round ends get their share of points.
                let half = n / 2;
                for k in 0..half {
                    let v = 0.5 - 0.5 * (std::f64::consts::PI * k as f64 / half as f64).cos();
                    points[k] = (violin_half_width(v, w), (v - 0.5) * h);
                    let v = 0.5 + 0.5 * (std::f64::consts::PI * k as f64 / half as f64).cos();
                    points[half + k] = (-violin_half_width(v, w), (v - 0.5) * h);
                }
            }
            Template::Grand => grand_outline(&mut points),
            Template::Harp => harp_outline(&mut points),
        }
        Self { template, points }
    }

    fn edges(&self) -> impl Iterator<Item = ((f64, f64), (f64, f64))> + '_ {
        (0..OUTLINE_POINTS).map(|i| (self.points[i], self.points[(i + 1) % OUTLINE_POINTS]))
    }

    /// Whether `p` lies inside (even-odd rule).
    pub fn contains(&self, (px, py): (f64, f64)) -> bool {
        let mut inside = false;
        for ((ax, ay), (bx, by)) in self.edges() {
            if (ay > py) != (by > py) {
                let x = ax + (py - ay) * (bx - ax) / (by - ay);
                if px < x {
                    inside = !inside;
                }
            }
        }
        inside
    }

    /// The nearest point on the outline to `p`.
    pub fn nearest_on(&self, (px, py): (f64, f64)) -> (f64, f64) {
        let mut best = (f64::INFINITY, (0.0, 0.0));
        for ((ax, ay), (bx, by)) in self.edges() {
            let (dx, dy) = (bx - ax, by - ay);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 {
                (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let q = (ax + t * dx, ay + t * dy);
            let d = length((px - q.0, py - q.1));
            if d < best.0 {
                best = (d, q);
            }
        }
        best.1
    }

    /// The signed distance (Size units) from `p` to the outline: negative
    /// inside, positive outside, continuous across it (plan 9's s).
    pub fn signed_distance(&self, p: (f64, f64)) -> f64 {
        let q = self.nearest_on(p);
        let d = length((p.0 - q.0, p.1 - q.1));
        if self.contains(p) {
            -d
        } else {
            d
        }
    }

    /// How far the outline is from the centre along `direction(angle)`.
    pub fn ray_extent(&self, angle_deg: f64) -> f64 {
        let (dx, dy) = direction(angle_deg);
        let mut best: f64 = 0.0;
        for ((ax, ay), (bx, by)) in self.edges() {
            // Solve t d = a + k (b - a), t >= 0, 0 <= k <= 1.
            let (ex, ey) = (bx - ax, by - ay);
            let det = dx * (-ey) - dy * (-ex);
            if det.abs() < 1e-15 {
                continue;
            }
            let t = (ax * (-ey) - ay * (-ex)) / det;
            let k = (dx * ay - dy * ax) / det;
            if t >= 0.0 && (-1e-12..=1.0 + 1e-12).contains(&k) {
                best = best.max(t);
            }
        }
        best
    }

    /// `p` if it lies at least `margin` inside the outline; otherwise the
    /// point that far inside on the way from `p` to the centre (where a
    /// rattle dragged off the board lands).
    pub fn clamp_inside(&self, p: (f64, f64), margin: f64) -> (f64, f64) {
        if self.signed_distance(p) <= -margin {
            return p;
        }
        let (mut lo, mut hi) = (0.0f64, 1.0f64);
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            if self.signed_distance((p.0 * mid, p.1 * mid)) <= -margin {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (p.0 * lo, p.1 * lo)
    }

    /// How far right of the bridge the board reaches at the bridge's
    /// height (Size units): the room a sympathetic string's *place*
    /// spans, kept a little inside the edge.
    pub fn sym_room(&self) -> f64 {
        let (bx, by) = plate_to_canvas(self.template, bridge_point(self.template));
        let mut right = bx;
        for ((ax, ay), (cx, cy)) in self.edges() {
            if (ay > by) != (cy > by) {
                right = right.max(ax + (by - ay) * (cx - ax) / (cy - ay));
            }
        }
        SYM_ROOM_SHARE * (right - bx).max(0.0)
    }
}

/// A sympathetic string at place 1 sits this share of the way from the
/// bridge to the board's edge.
const SYM_ROOM_SHARE: f64 = 0.9;

/// The Violin's half width at height `v` (plate units) for a body `w`
/// wide: a lower bout, a waist (the C-bouts) and a narrower upper bout,
/// with round ends.
fn violin_half_width(v: f64, w: f64) -> f64 {
    let end = (1.0 - (2.0 * v - 1.0).abs().powi(3)).max(0.0).sqrt();
    let waist = 0.36 * (-((v - 0.55) / 0.085).powi(2)).exp();
    let upper = 0.14 * smoothstep(0.45, 0.8, v);
    0.5 * w * end * (1.0 - waist - upper)
}

/// Every template's outline, built once.
pub fn outlines() -> [Outline; Template::COUNT] {
    TEMPLATES.map(Outline::new)
}

/// The distance travel's zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Inside,
    Close,
    Far,
}

pub fn zone_of_travel(travel: f64) -> Zone {
    if travel < INSIDE_END {
        Zone::Inside
    } else if travel < CLOSE_END {
        Zone::Close
    } else {
        Zone::Far
    }
}

/// How far past the outline (Size units, along the ray) a travel in the
/// close or far zone reaches: linear 0..0.5 over close, log 0.5..5 over
/// far (0 inside).
pub fn reach_for_travel(travel: f64) -> f64 {
    let t = travel.clamp(0.0, 1.0);
    if t < INSIDE_END {
        0.0
    } else if t < CLOSE_END {
        CLOSE_REACH * (t - INSIDE_END) / (CLOSE_END - INSIDE_END)
    } else {
        let f = (t - CLOSE_END) / (1.0 - CLOSE_END);
        CLOSE_REACH * (FAR_REACH / CLOSE_REACH).powf(f)
    }
}

/// The distance from the centre (Size units) a travel puts a mic at, on a
/// ray whose outline is `extent` from the centre: inside, linear from
/// the centre to the outline; then `reach_for_travel` past it. Linear in
/// travel through inside and close, so automation and the canvas radius
/// move together there; continuous everywhere.
pub fn radius_for_travel(extent: f64, travel: f64) -> f64 {
    let t = travel.clamp(0.0, 1.0);
    if t < INSIDE_END {
        extent * t / INSIDE_END
    } else {
        extent + reach_for_travel(t)
    }
}

/// The inverse of [`radius_for_travel`] (clamped to 0..1).
pub fn travel_for_radius(extent: f64, radius: f64) -> f64 {
    let r = radius.max(0.0);
    if r < extent {
        return INSIDE_END * r / extent.max(1e-12);
    }
    let reach = r - extent;
    if reach < CLOSE_REACH {
        INSIDE_END + (CLOSE_END - INSIDE_END) * reach / CLOSE_REACH
    } else {
        let f = (reach / CLOSE_REACH).ln() / (FAR_REACH / CLOSE_REACH).ln();
        (CLOSE_END + (1.0 - CLOSE_END) * f).min(1.0)
    }
}

/// Where a mic at (`angle_deg`, `travel`) sits (canvas units).
pub fn mic_position(outline: &Outline, angle_deg: f64, travel: f64) -> (f64, f64) {
    let r = radius_for_travel(outline.ray_extent(angle_deg), travel);
    let (dx, dy) = direction(angle_deg);
    (r * dx, r * dy)
}

/// The (angle, travel) that puts a mic at `p` (a canvas drag's inverse).
pub fn mic_placement(outline: &Outline, p: (f64, f64)) -> (f64, f64) {
    let angle = angle_of(p);
    (
        angle,
        travel_for_radius(outline.ray_extent(angle), length(p)),
    )
}

/// The way a mic at `angle_deg` faces with aim `aim_deg` (relative to
/// facing the centre; positive turns it clockwise seen from above).
pub fn mic_facing(angle_deg: f64, aim_deg: f64) -> (f64, f64) {
    direction(angle_deg + 180.0 + aim_deg)
}

/// The aim (relative to facing the centre) that points a mic at `angle_deg`
/// toward the direction `facing`.
pub fn aim_toward(angle_deg: f64, facing: (f64, f64)) -> f64 {
    wrap_degrees(angle_of(facing) - angle_deg - 180.0)
}

/// The cosine of the angle between a mic's `facing` and the direction
/// from `mic` to `source` (1 on axis; 1 when they coincide).
pub fn on_axis_cosine(mic: (f64, f64), facing: (f64, f64), source: (f64, f64)) -> f64 {
    let d = (source.0 - mic.0, source.1 - mic.1);
    let l = length(d);
    if l < 1e-9 {
        return 1.0;
    }
    ((d.0 * facing.0 + d.1 * facing.1) / l).clamp(-1.0, 1.0)
}

/// The holes of `template` with `count` of them (1, 2, 3 or 6; plate
/// coordinates), and how many: fixed per template and count (plan 29,
/// Bram: not draggable in v1). A guitar's rosette above the bridge, a
/// violin's f-holes either side of it, an upright's case openings near
/// the top and bottom. A grand has none: its case is open below and its
/// lid opens above (`body::radiation_toward`).
pub fn holes(template: Template, count: usize) -> ([(f64, f64); MAX_HOLES], usize) {
    let mut out = [(0.0, 0.0); MAX_HOLES];
    let list: &[(f64, f64)] = match (template, count) {
        (Template::Rounded, 1) => &[(0.5, 0.62)],
        (Template::Rounded, 2) => &[(0.38, 0.62), (0.62, 0.62)],
        (Template::Rounded, 3) => &[(0.5, 0.7), (0.37, 0.58), (0.63, 0.58)],
        (Template::Rounded, _) => &[
            (0.5, 0.76),
            (0.36, 0.69),
            (0.64, 0.69),
            (0.36, 0.55),
            (0.64, 0.55),
            (0.5, 0.48),
        ],
        (Template::Violin, 1) => &[(0.5, 0.68)],
        (Template::Violin, 2) => &[(0.3, 0.47), (0.7, 0.47)],
        (Template::Violin, 3) => &[(0.3, 0.47), (0.7, 0.47), (0.5, 0.76)],
        (Template::Violin, _) => &[
            (0.3, 0.42),
            (0.7, 0.42),
            (0.3, 0.54),
            (0.7, 0.54),
            (0.4, 0.76),
            (0.6, 0.76),
        ],
        (Template::Grand, _) => &[],
        // A column of back holes along the board, on the player's side.
        (Template::Harp, 1) => &[(0.5, 0.72)],
        (Template::Harp, 2) => &[(0.4, 0.72), (0.6, 0.72)],
        (Template::Harp, 3) => &[(0.3, 0.72), (0.5, 0.72), (0.7, 0.72)],
        (Template::Harp, _) => &[
            (0.2, 0.72),
            (0.32, 0.72),
            (0.44, 0.72),
            (0.56, 0.72),
            (0.68, 0.72),
            (0.8, 0.72),
        ],
        (Template::Upright, 1) => &[(0.5, 0.88)],
        (Template::Upright, 2) => &[(0.25, 0.88), (0.75, 0.88)],
        (Template::Upright, 3) => &[(0.2, 0.88), (0.5, 0.88), (0.8, 0.88)],
        (Template::Upright, _) => &[
            (0.2, 0.88),
            (0.5, 0.88),
            (0.8, 0.88),
            (0.2, 0.12),
            (0.5, 0.12),
            (0.8, 0.12),
        ],
    };
    for (o, p) in out.iter_mut().zip(list) {
        *o = *p;
    }
    (out, list.len())
}

/// The nearest antinode of plate mode (p, q) to the plate point (u, v)
/// (clamped onto the plate): sin(pi p u) sin(pi q v) peaks at
/// u = (a + 1/2) / p, v = (b + 1/2) / q.
pub fn nearest_antinode(p: u32, q: u32, (u, v): (f64, f64)) -> (f64, f64) {
    let pick = |x: f64, n: u32| -> f64 {
        let n = n.max(1);
        let a = ((x.clamp(0.0, 1.0) * n as f64).floor() as u32).min(n - 1);
        (a as f64 + 0.5) / n as f64
    };
    (pick(u, p), pick(v, q))
}

/// The phase a listener at plate point (u, v) hears mode (p, q) with,
/// -1..1: its shape sin(pi p u) sin(pi q v) with (u, v) held inside the
/// outermost antinodes, so over the board it follows the shape (through
/// 0 on a node line, continuously: a dragged mic never flips a mode's
/// sign in a step) and beyond the board it takes the nearest edge's
/// antinode (+-1). Two mics either side of a dipole hear it in opposite
/// phase, and a mic on its node plane not at all.
pub fn mode_phase(p: u32, q: u32, (u, v): (f64, f64)) -> f64 {
    let along = |x: f64, n: u32| -> f64 {
        let n = n.max(1) as f64;
        let edge = 0.5 / n;
        (std::f64::consts::PI * n * x.clamp(edge, 1.0 - edge)).sin()
    };
    along(u, p) * along(v, q)
}

/// A sympathetic string's plate u at *place* (0 on the bridge, 1 near the
/// board's treble edge at the bridge's height).
pub fn sym_string_u(outline: &Outline, place: f64) -> f64 {
    let (w, _) = board_size(outline.template);
    bridge_point(outline.template).0 + place.clamp(0.0, 1.0) * outline.sym_room() / w
}

/// How far (m) along the bridge a sympathetic string at `place` sits from
/// the main node on a board of `size_m`.
pub fn sym_offset_m(outline: &Outline, place: f64, size_m: f64) -> f64 {
    place.clamp(0.0, 1.0) * outline.sym_room() * size_m
}

/// A distance travel as the knob reads it: "inside 40 %" (of the way out
/// from the centre), then how far past the outline the ray reaches, in
/// cm or m on a board of `size_m` ("14 cm", "1.8 m"), or in Size units
/// when the Size isn't known ("0.15 x Size").
pub fn describe_distance(travel: f64, size_m: Option<f64>) -> String {
    let t = travel.clamp(0.0, 1.0);
    if t < INSIDE_END {
        return format!("inside {:.0} %", 100.0 * t / INSIDE_END);
    }
    let reach = reach_for_travel(t);
    match size_m {
        Some(size) => {
            let m = reach * size;
            if m < 1.0 {
                format!("{:.0} cm", m * 100.0)
            } else {
                format!("{m:.1} m")
            }
        }
        None => format!("{reach:.2} x Size"),
    }
}

/// An angle as a mic's knob reads it ("+20°", "-90°").
pub fn describe_angle(deg: f64) -> String {
    format!("{:+.0}°", deg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines_are_closed_star_shaped_and_bounded() {
        for o in outlines() {
            let (w, h) = board_size(o.template);
            assert!(o.contains((0.0, 0.0)), "{:?}", o.template);
            for &(x, y) in &o.points {
                assert!(x.abs() <= w / 2.0 + 1e-9 && y.abs() <= h / 2.0 + 1e-9);
            }
            // Every ray crosses once: just inside the extent is inside,
            // just past it outside, and nothing past it is inside again.
            for k in 0..360 {
                let a = k as f64 - 180.0;
                let r = o.ray_extent(a);
                let (dx, dy) = direction(a);
                assert!(r > 0.1, "{:?} {a}: {r}", o.template);
                assert!(
                    o.contains((dx * r * 0.999, dy * r * 0.999)),
                    "{:?} {a}",
                    o.template
                );
                for f in [1.001, 1.2, 2.0] {
                    assert!(
                        !o.contains((dx * r * f, dy * r * f)),
                        "{:?} {a}",
                        o.template
                    );
                }
            }
            // The bridge sits on the board.
            let b = plate_to_canvas(o.template, bridge_point(o.template));
            assert!(o.signed_distance(b) < -0.05, "{:?}", o.template);
        }
    }

    /// Plan 29 unit 1: s is continuous across the outline on every
    /// template, 0 on it, negative inside.
    #[test]
    fn signed_distance_is_continuous_across_the_outline() {
        for o in outlines() {
            for k in 0..72 {
                let a = k as f64 * 5.0 - 180.0;
                let r = o.ray_extent(a);
                let (dx, dy) = direction(a);
                let mut last = o.signed_distance((0.0, 0.0));
                assert!(last < 0.0);
                let steps = 2_000;
                for i in 1..=steps {
                    let rr = 2.0 * r * i as f64 / steps as f64;
                    let s = o.signed_distance((dx * rr, dy * rr));
                    // A step of dr moves s by at most dr.
                    let dr = 2.0 * r / steps as f64;
                    assert!((s - last).abs() <= dr + 1e-9, "{:?} {a} {rr}", o.template);
                    last = s;
                }
                let on = o.signed_distance((dx * r, dy * r));
                assert!(on.abs() < 1e-9, "{:?} {a}: {on}", o.template);
            }
        }
    }

    #[test]
    fn travel_map_round_trips_and_is_continuous() {
        for extent in [0.2, 0.38, 0.5] {
            let mut last = radius_for_travel(extent, 0.0);
            assert_eq!(last, 0.0);
            for i in 1..=1_000 {
                let t = i as f64 / 1_000.0;
                let r = radius_for_travel(extent, t);
                assert!(r >= last, "monotonic");
                // The far zone is log: 0.035 a step at its far end.
                assert!(r - last < 0.04, "continuous at {t}: {last} -> {r}");
                assert!((travel_for_radius(extent, r) - t).abs() < 1e-9, "{t}");
                last = r;
            }
            assert!((radius_for_travel(extent, INSIDE_END) - extent).abs() < 1e-12);
            assert!((radius_for_travel(extent, CLOSE_END) - extent - CLOSE_REACH).abs() < 1e-12);
            assert!((radius_for_travel(extent, 1.0) - extent - FAR_REACH).abs() < 1e-9);
        }
        assert_eq!(zone_of_travel(0.2), Zone::Inside);
        assert_eq!(zone_of_travel(0.5), Zone::Close);
        assert_eq!(zone_of_travel(0.9), Zone::Far);
        assert_eq!(describe_distance(1.0 / 6.0, Some(1.0)), "inside 50 %");
        assert_eq!(describe_distance(INSIDE_END + 0.1, Some(1.0)), "15 cm");
        assert_eq!(describe_distance(1.0, Some(2.0)), "10.0 m");
        assert_eq!(describe_distance(INSIDE_END + 0.1, None), "0.15 x Size");
    }

    #[test]
    fn mic_placement_round_trips() {
        for o in outlines() {
            for angle in [-170.0, -20.0, 0.0, 20.0, 95.0, 180.0] {
                for travel in [0.05, 0.3, 0.4333, 0.6, 0.8, 1.0] {
                    let p = mic_position(&o, angle, travel);
                    let (a, t) = mic_placement(&o, p);
                    assert!((wrap_degrees(a - angle)).abs() < 1e-6, "{angle} {a}");
                    assert!((t - travel).abs() < 1e-6, "{travel} {t}");
                }
            }
        }
        // Aim 0 faces the centre; aim_toward inverts mic_facing.
        let f = mic_facing(20.0, 0.0);
        let to_centre = direction(200.0);
        assert!((f.0 - to_centre.0).abs() < 1e-12 && (f.1 - to_centre.1).abs() < 1e-12);
        for aim in [-170.0, -30.0, 0.0, 45.0, 179.0] {
            assert!((aim_toward(20.0, mic_facing(20.0, aim)) - aim).abs() < 1e-9);
        }
        let o = Outline::new(Template::Rounded);
        let m = mic_position(&o, 0.0, 0.6);
        assert!((on_axis_cosine(m, mic_facing(0.0, 0.0), (0.0, 0.0)) - 1.0).abs() < 1e-12);
        assert!((on_axis_cosine(m, mic_facing(0.0, 180.0), (0.0, 0.0)) + 1.0).abs() < 1e-12);
    }

    #[test]
    fn holes_and_sympathetic_places_lie_on_the_board() {
        for o in outlines() {
            for count in [1, 2, 3, 6] {
                let (h, n) = holes(o.template, count);
                let want = if o.template == Template::Grand {
                    0
                } else {
                    count
                };
                assert_eq!(n, want);
                for &p in &h[..n] {
                    let c = plate_to_canvas(o.template, p);
                    assert!(
                        o.signed_distance(c) < -0.02,
                        "{:?} {count} {p:?}",
                        o.template
                    );
                }
            }
            let room = o.sym_room();
            assert!(room > 0.1, "{:?}: {room}", o.template);
            let (_, bv) = bridge_point(o.template);
            let far = plate_to_canvas(o.template, (sym_string_u(&o, 1.0), bv));
            assert!(o.contains(far), "{:?}", o.template);
            assert_eq!(sym_offset_m(&o, 0.0, 1.0), 0.0);
            assert!((sym_offset_m(&o, 1.0, 2.0) - 2.0 * room).abs() < 1e-12);
        }
    }

    #[test]
    fn antinodes_and_clamping() {
        assert_eq!(nearest_antinode(1, 1, (0.1, 0.9)), (0.5, 0.5));
        assert_eq!(nearest_antinode(2, 1, (0.9, 0.5)), (0.75, 0.5));
        assert_eq!(nearest_antinode(3, 2, (2.0, -1.0)), ((2.5 / 3.0), 0.25));
        // The phase: +-1 off the board, 0 on a node line, continuous.
        assert!((mode_phase(2, 1, (-0.3, 0.5)) - 1.0).abs() < 1e-12);
        assert!((mode_phase(2, 1, (1.3, 0.5)) + 1.0).abs() < 1e-12);
        assert!(mode_phase(2, 1, (0.5, 0.5)).abs() < 1e-12);
        assert_eq!(mode_phase(1, 1, (0.2, 2.0)), 1.0);
        for i in 0..1_000 {
            let u = i as f64 / 1_000.0;
            let step = mode_phase(7, 3, (u + 0.001, 0.4)) - mode_phase(7, 3, (u, 0.4));
            assert!(step.abs() <= 7.0 * std::f64::consts::PI * 0.001 + 1e-12);
        }
        let o = Outline::new(Template::Violin);
        let p = o.clamp_inside((0.5, 0.0), 0.02);
        assert!(o.signed_distance(p) <= -0.02 + 1e-9 && o.signed_distance(p) > -0.03);
        assert_eq!(o.clamp_inside((0.0, 0.1), 0.02), (0.0, 0.1));
        assert_eq!(wrap_degrees(190.0), -170.0);
        assert_eq!(wrap_degrees(-180.0), 180.0);
    }
}
