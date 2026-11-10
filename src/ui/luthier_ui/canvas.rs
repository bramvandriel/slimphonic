//! The Luthier's top view (plan 29 section 3): the cabinet, its holes,
//! bridge and strings, the rattles and the mics, drawn from the plugin's
//! own parameters through `physmod_core::canvas`, the one geometry the
//! audio side computes with.
//!
//! The player sits at the bottom, treble to the right. The cabinet is
//! drawn at one fixed scale whatever its Size (a scale bar says how big
//! it is), because the mic zones are Size-relative: a mic 0.15 Size off
//! the board is drawn as far off it on every box. Around the outline the
//! radius runs in three bands, the mic distance's own thirds: inside
//! (centre to outline) and close (0.5 Size past it) at the board's scale,
//! far (0.5 to 5 Size, log) squeezed into the outer `FAR_PX`.
//!
//! Everything here is pure (positions, hit-testing, texts) except
//! [`draw`], so the mapping and the gesture rules have direct tests.

use eframe::egui;
use physmod_core::bridge::Template;
use physmod_core::canvas::{self as geo, Outline};
use physmod_core::defaults;
use physmod_core::params as lp;

/// The value of param `id` among `controls` (its default when they lack
/// it: a panel fixture with only the names its panes use).
pub(super) fn value_of(controls: &[crate::effects::EffectControl], id: u32) -> f64 {
    lp::spec(id).map_or(0.0, |s| {
        crate::effects::find_control(controls, s.name).map_or(s.default, |c| c.value.get() as f64)
    })
}

/// The model `controls` describe, `selected_string` the String pane's;
/// the damper shows with Workshop on.
pub(super) fn model_of(
    controls: &[crate::effects::EffectControl],
    selected_string: usize,
    workshop: bool,
) -> Model {
    let model = Model::from_values(&|id| value_of(controls, id));
    Model {
        selected_string,
        damper_cm: model.damper_cm.filter(|_| workshop),
        ..model
    }
}

/// The canvas's own size (plan 29: 368 x 340 pt).
pub(super) const CANVAS_SIZE: egui::Vec2 = egui::vec2(368.0, 340.0);
/// The far band's width on screen (pt).
const FAR_PX: f32 = 40.0;
/// Room between the far band's end and the canvas edge (pt).
const EDGE_MARGIN: f32 = 4.0;
/// How far, at most, any template's outline plus the close band reaches
/// from the centre (Size units): the Upright's corner, 0.59, plus 0.5
/// (`every_template_fits_the_canvas`). One scale for every template.
const BOARD_REACH: f32 = 1.1;
/// A mic's disc and the gap from it to its aim handle (pt).
pub(super) const MIC_RADIUS: f32 = 7.0;
pub(super) const AIM_HANDLE_REACH: f32 = 22.0;
const AIM_HANDLE_RADIUS: f32 = 3.5;
/// A rattle's glyph (pt).
const RATTLE_RADIUS: f32 = 5.0;
/// Hit radii (pt), plan 29's table.
const MIC_HIT: f32 = 9.0;
const RATTLE_HIT: f32 = 7.0;
const HANDLE_HIT: f32 = 6.0;
const SYM_HIT: f32 = 4.0;
const STRING_HIT: f32 = 4.0;
const GLYPH_HIT: f32 = 6.0;
/// The exciter and damper glyphs show on a string drawn at least this
/// long (pt); a shorter one is edited on the ruler only.
pub(super) const MIN_GLYPH_STRING: f32 = 48.0;
/// Excited strings of one course drawn this far apart (pt).
const COURSE_GAP: f32 = 3.0;

/// The warm palette (plan 13): paper, grain, brass and a second accent
/// for mic 2.
pub(super) const PAPER: egui::Color32 = egui::Color32::from_rgb(232, 221, 196);
const CLOSE_TINT: egui::Color32 = egui::Color32::from_rgb(222, 206, 172);
const FAR_TINT: egui::Color32 = egui::Color32::from_rgb(214, 202, 182);
const INK: egui::Color32 = egui::Color32::from_rgb(70, 50, 36);
pub(super) const BRASS: egui::Color32 = egui::Color32::from_rgb(198, 162, 84);
pub(super) const COPPER: egui::Color32 = egui::Color32::from_rgb(184, 98, 64);
const STRING_INK: egui::Color32 = egui::Color32::from_rgb(120, 110, 100);
/// The selected string: a darker brass, to read on the pale woods.
const SELECTED_STRING: egui::Color32 = egui::Color32::from_rgb(150, 104, 30);
const HOLE_INK: egui::Color32 = egui::Color32::from_rgb(52, 36, 26);
/// The Material pad's corner woods: Spruce, Cedar, Maple, Mahogany.
const WOODS: [egui::Color32; 4] = [
    egui::Color32::from_rgb(226, 196, 140),
    egui::Color32::from_rgb(196, 132, 92),
    egui::Color32::from_rgb(236, 214, 170),
    egui::Color32::from_rgb(140, 74, 50),
];

/// A mic's colour: mic 1 brass, mic 2 copper.
pub(super) fn mic_colour(slot: usize) -> egui::Color32 {
    if slot == 0 {
        BRASS
    } else {
        COPPER
    }
}

/// What the canvas shows, read from the plugin's values (so the pure
/// functions here need no controls).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Model {
    pub template: Template,
    pub size_m: f64,
    pub material: [f64; 2],
    /// The Holes pill's count and the hole size (mm).
    pub holes: usize,
    pub hole_mm: f64,
    /// Key spread (cm per semitone).
    pub key_spread_cm: f64,
    /// The Grand's lid opening, 0..1 (drawn on the Grand only).
    pub lid: f64,
    /// Excited strings (1..3) and the selected one.
    pub strings: usize,
    pub selected_string: usize,
    /// The exciter (Pick, Finger, Hammer, Bow) and its position (cm from
    /// the bridge on the A4 string), the damper's.
    pub exciter: usize,
    pub position_cm: f64,
    /// The damper's position, when it is shown (Workshop: plan 29).
    pub damper_cm: Option<f64>,
    /// Placed sympathetic strings (0..4), their places and ratio labels.
    pub syms: usize,
    pub sym_place: [f64; lp::MAX_SYMPATHETIC],
    pub sym_label: [&'static str; lp::MAX_SYMPATHETIC],
    pub rattle_on: [bool; lp::MAX_RATTLES],
    pub rattle_at: [(f64, f64); lp::MAX_RATTLES],
    pub two_mics: bool,
    pub mics: [MicModel; lp::MAX_MICS],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MicModel {
    pub angle: f64,
    pub travel: f64,
    pub aim: f64,
    pub cardioid: bool,
}

impl Default for Model {
    /// The Init patch's view (`params::ParamValues::default()`).
    fn default() -> Self {
        Model::from_values(&|id| lp::ParamValues::default().get(id))
    }
}

impl Model {
    /// The model `get` (a param id's value) describes.
    pub(super) fn from_values(get: &dyn Fn(u32) -> f64) -> Self {
        let template = Template::from_index(get(lp::SHAPE).round() as i64);
        let exciter = (get(lp::EXCITER).round().max(0.0) as usize).min(3);
        let strings = (get(lp::STRINGS).round().max(0.0) as usize + 1).min(lp::MAX_EXCITED);
        let ratio_label = |s: usize| {
            let ratio = get(lp::sym_param(s, lp::sym::RATIO))
                .round()
                .clamp(0.0, 11.0) as usize;
            lp::JUST_RATIO_LABELS[ratio]
        };
        Self {
            template,
            size_m: get(lp::SIZE),
            material: [get(lp::MATERIAL_X), get(lp::MATERIAL_Y)],
            holes: physmod_core::body::HOLE_COUNTS
                [(get(lp::HOLE_COUNT).round().max(0.0) as usize).min(3)],
            hole_mm: get(lp::HOLE_SIZE),
            key_spread_cm: get(lp::KEY_SPREAD),
            lid: get(lp::LID),
            strings,
            selected_string: 0,
            exciter,
            position_cm: get(lp::POSITION + 2 * exciter as u32),
            damper_cm: Some(get(lp::DAMPER_POSITION)),
            syms: (get(lp::SYMPATHETIC_COUNT).round().max(0.0) as usize).min(lp::MAX_SYMPATHETIC),
            sym_place: std::array::from_fn(|s| get(lp::sym_param(s, lp::sym::PLACE))),
            sym_label: std::array::from_fn(ratio_label),
            rattle_on: std::array::from_fn(|s| get(lp::rattle_param(s, lp::rattle::ON)) >= 0.5),
            rattle_at: std::array::from_fn(|s| {
                (
                    get(lp::rattle_param(s, lp::rattle::X)),
                    get(lp::rattle_param(s, lp::rattle::Y)),
                )
            }),
            two_mics: get(lp::MICS) >= 0.5,
            mics: std::array::from_fn(|m| MicModel {
                angle: get(lp::mic_param(m, lp::mic::ANGLE)),
                travel: get(lp::mic_param(m, lp::mic::DISTANCE)),
                aim: get(lp::mic_param(m, lp::mic::AIM)),
                cardioid: get(lp::mic_param(m, lp::mic::PATTERN)) >= 0.5,
            }),
        }
    }

    /// How many mics are in play.
    pub(super) fn mic_count(&self) -> usize {
        if self.two_mics {
            2
        } else {
            1
        }
    }
}

/// The canvas's screen mapping for one frame.
#[derive(Clone, Copy, Debug)]
pub(super) struct View {
    pub rect: egui::Rect,
    pub centre: egui::Pos2,
    /// Points per Size unit.
    pub scale: f32,
}

impl View {
    pub(super) fn new(rect: egui::Rect) -> Self {
        let half = 0.5 * rect.width().min(rect.height()) - EDGE_MARGIN - FAR_PX;
        Self {
            rect,
            centre: rect.center(),
            scale: (half / BOARD_REACH).max(1.0),
        }
    }

    /// A canvas point (Size units) on screen.
    pub(super) fn screen_of(&self, (x, y): (f64, f64)) -> egui::Pos2 {
        self.centre + egui::vec2(x as f32 * self.scale, -(y as f32) * self.scale)
    }

    /// A screen point in canvas units.
    pub(super) fn canvas_of(&self, p: egui::Pos2) -> (f64, f64) {
        let d = p - self.centre;
        ((d.x / self.scale) as f64, (-d.y / self.scale) as f64)
    }

    /// The screen radius of a mic at `travel` on a ray whose outline is
    /// `extent` (Size) out: inside and close at the board's scale, far
    /// linear in travel over `FAR_PX` (the travel is log there already).
    pub(super) fn radius_px(&self, extent: f64, travel: f64) -> f32 {
        let t = travel.clamp(0.0, 1.0);
        if t < geo::CLOSE_END {
            geo::radius_for_travel(extent, t) as f32 * self.scale
        } else {
            let far = ((t - geo::CLOSE_END) / (1.0 - geo::CLOSE_END)) as f32;
            (extent + geo::CLOSE_REACH) as f32 * self.scale + far * FAR_PX
        }
    }

    /// The travel a screen radius `r` stands for (the inverse; clamped).
    pub(super) fn travel_at(&self, extent: f64, r: f32) -> f64 {
        let close_end = (extent + geo::CLOSE_REACH) as f32 * self.scale;
        if r <= close_end {
            geo::travel_for_radius(extent, (r / self.scale) as f64)
        } else {
            let far = ((r - close_end) / FAR_PX).min(1.0) as f64;
            geo::CLOSE_END + far * (1.0 - geo::CLOSE_END)
        }
    }

    /// The screen direction of angle `deg` (0 down, toward the player).
    fn direction(deg: f64) -> egui::Vec2 {
        let (x, y) = geo::direction(deg);
        egui::vec2(x as f32, -(y as f32))
    }

    /// Where a mic at (`angle`, `travel`) is drawn.
    pub(super) fn mic_at(&self, outline: &Outline, angle: f64, travel: f64) -> egui::Pos2 {
        self.centre + Self::direction(angle) * self.radius_px(outline.ray_extent(angle), travel)
    }

    /// The (angle, travel) a mic dragged to `p` takes.
    pub(super) fn mic_placement(&self, outline: &Outline, p: egui::Pos2) -> (f64, f64) {
        let d = p - self.centre;
        let angle = geo::angle_of(((d.x) as f64, (-d.y) as f64));
        (angle, self.travel_at(outline.ray_extent(angle), d.length()))
    }

    /// A cardioid's aim handle: `AIM_HANDLE_REACH` out along its facing.
    pub(super) fn aim_handle(&self, mic: egui::Pos2, angle: f64, aim: f64) -> egui::Pos2 {
        let (fx, fy) = geo::mic_facing(angle, aim);
        mic + egui::vec2(fx as f32, -(fy as f32)) * AIM_HANDLE_REACH
    }

    /// The aim that points a mic at `angle` drawn at `mic` toward `p`.
    pub(super) fn aim_toward(&self, mic: egui::Pos2, angle: f64, p: egui::Pos2) -> f64 {
        let d = p - mic;
        if d.length() < 1e-3 {
            return 0.0;
        }
        geo::aim_toward(angle, (d.x as f64, -d.y as f64))
    }

    /// The close and far bands' outer edges, `steps` points round.
    fn band_ring(&self, outline: &Outline, travel: f64, steps: usize) -> Vec<egui::Pos2> {
        (0..steps)
            .map(|i| {
                let angle = -180.0 + 360.0 * i as f64 / steps as f64;
                self.mic_at(outline, angle, travel)
            })
            .collect()
    }
}

/// One mic as drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MicGlyph {
    pub slot: usize,
    pub pos: egui::Pos2,
    /// The aim handle (a cardioid's only).
    pub handle: Option<egui::Pos2>,
    pub cardioid: bool,
    /// "L" / "R" with two mics, "1" alone.
    pub label: &'static str,
}

/// Everything the canvas draws, on screen.
#[derive(Clone, Debug)]
pub(super) struct Layout {
    pub outline: Vec<egui::Pos2>,
    pub close_ring: Vec<egui::Pos2>,
    pub far_ring: Vec<egui::Pos2>,
    pub holes: Vec<(egui::Pos2, f32)>,
    /// The bridge bar's ends.
    pub bridge: (egui::Pos2, egui::Pos2),
    /// The excited course's strings (bridge end, nut end), by slot.
    pub strings: Vec<(egui::Pos2, egui::Pos2)>,
    pub selected_string: usize,
    /// The exciter's and damper's glyphs on the selected string, when it
    /// is drawn long enough to hold them.
    pub exciter: Option<egui::Pos2>,
    pub damper: Option<egui::Pos2>,
    /// Placed sympathetic strings: slot, bridge end, nut end.
    pub syms: Vec<(usize, egui::Pos2, egui::Pos2)>,
    pub rattles: Vec<(usize, egui::Pos2)>,
    pub mics: Vec<MicGlyph>,
    /// The Grand's lid: its hinge along the spine and its outline seen
    /// from above (narrower as it opens), with where its label goes.
    pub lid: Option<LidGlyph>,
}

/// The Grand's lid as drawn.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LidGlyph {
    pub hinge: (egui::Pos2, egui::Pos2),
    pub outline: Vec<egui::Pos2>,
    pub open: bool,
    pub label_at: egui::Pos2,
}

/// The lid's angle on its full stick (degrees): a concert grand's long
/// stick holds it at about 38.
const LID_FULL_DEG: f64 = 38.0;

/// The Grand's lid on `view`: hinged on the spine (the outline's leftmost
/// edge), raised by `lid` x the full stick's angle, so from above its
/// free side sits cos(angle) as far from the hinge (the open side shows
/// between it and the bentside).
pub(super) fn lid_glyph(view: &View, outline: &Outline, lid: f64) -> LidGlyph {
    let x0 = outline
        .points
        .iter()
        .map(|p| p.0)
        .fold(f64::INFINITY, f64::min);
    let spine: Vec<f64> = outline
        .points
        .iter()
        .filter(|p| (p.0 - x0).abs() < 1e-9)
        .map(|p| p.1)
        .collect();
    let (y0, y1) = spine
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &y| {
            (lo.min(y), hi.max(y))
        });
    let lid = lid.clamp(0.0, 1.0);
    let squeeze = (lid * LID_FULL_DEG).to_radians().cos();
    let projected: Vec<egui::Pos2> = outline
        .points
        .iter()
        .map(|&(x, y)| view.screen_of((x0 + (x - x0) * squeeze, y)))
        .collect();
    let right = outline
        .points
        .iter()
        .map(|p| p.0)
        .fold(f64::NEG_INFINITY, f64::max);
    LidGlyph {
        hinge: (view.screen_of((x0, y0)), view.screen_of((x0, y1))),
        outline: projected,
        open: lid >= 0.02,
        label_at: view.screen_of((x0 + (right - x0) * squeeze, -0.42)),
    }
}

/// How long the A4 string is drawn (pt) on a board of `size_m`.
pub(super) fn string_px(view: &View, size_m: f64) -> f32 {
    (defaults::LENGTH_A4_M / size_m.max(1e-3)) as f32 * view.scale
}

/// Lays the model out on `view`.
pub(super) fn layout(view: &View, model: &Model) -> Layout {
    let t = model.template;
    let outline = Outline::new(t);
    let on_board = |p: (f64, f64)| view.screen_of(geo::plate_to_canvas(t, p));
    let (hole_list, hole_count) = geo::holes(t, model.holes);
    let hole_radius = (0.5 * model.hole_mm * 1e-3 / model.size_m) as f32 * view.scale;
    let bridge_at = on_board(geo::bridge_point(t));
    // The bridge bar spans the keyboard's places (Key spread, A0..C8).
    let span = |key: f64| ((key - 69.0) * model.key_spread_cm * 0.01 / model.size_m) as f32;
    // Kept on the board: a wide spread on a small box would reach past it.
    let board: Vec<egui::Pos2> = outline.points.iter().map(|&p| view.screen_of(p)).collect();
    let across = |x: f32| {
        let (lo, hi) = (0..board.len())
            .filter_map(|i| {
                let (a, b) = (board[i], board[(i + 1) % board.len()]);
                ((a.y > bridge_at.y) != (b.y > bridge_at.y))
                    .then(|| a.x + (bridge_at.y - a.y) * (b.x - a.x) / (b.y - a.y))
            })
            .fold((f32::MAX, f32::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)));
        x.clamp(lo + 2.0, hi - 2.0)
    };
    let bridge = (
        egui::pos2(
            across(bridge_at.x + (span(21.0) * view.scale).min(-3.0)),
            bridge_at.y,
        ),
        egui::pos2(
            across(bridge_at.x + (span(108.0) * view.scale).max(3.0)),
            bridge_at.y,
        ),
    );
    // Long strings on a small board run off the top: stop at the edge.
    let length = string_px(view, model.size_m).min(bridge_at.y - view.rect.top() - EDGE_MARGIN);
    let strings: Vec<(egui::Pos2, egui::Pos2)> = (0..model.strings)
        .map(|s| {
            let dx = (s as f32 - 0.5 * (model.strings - 1) as f32) * COURSE_GAP;
            let foot = bridge_at + egui::vec2(dx, 0.0);
            (foot, foot - egui::vec2(0.0, length))
        })
        .collect();
    let selected_string = model.selected_string.min(model.strings - 1);
    let (selected_foot, _) = strings[selected_string];
    let along = |cm: f64| {
        let foot = selected_foot;
        foot - egui::vec2(0.0, (cm * 0.01 / defaults::LENGTH_A4_M) as f32 * length)
    };
    let glyphs = length >= MIN_GLYPH_STRING;
    let (_, bridge_v) = geo::bridge_point(t);
    let syms = (0..model.syms)
        .map(|s| {
            let u = geo::sym_string_u(&outline, model.sym_place[s]);
            let foot = on_board((u, bridge_v));
            (s, foot, foot - egui::vec2(0.0, length))
        })
        .collect();
    let rattles = (0..lp::MAX_RATTLES)
        .filter(|&s| model.rattle_on[s])
        .map(|s| (s, on_board(model.rattle_at[s])))
        .collect();
    let mics = (0..model.mic_count())
        .map(|m| {
            let mic = &model.mics[m];
            let pos = view.mic_at(&outline, mic.angle, mic.travel);
            MicGlyph {
                slot: m,
                pos,
                handle: mic
                    .cardioid
                    .then(|| view.aim_handle(pos, mic.angle, mic.aim)),
                cardioid: mic.cardioid,
                label: match (model.two_mics, m) {
                    (false, _) => "1",
                    (true, 0) => "L",
                    (true, _) => "R",
                },
            }
        })
        .collect();
    Layout {
        outline: board,
        close_ring: view.band_ring(&outline, geo::CLOSE_END, 120),
        far_ring: view.band_ring(&outline, 1.0, 120),
        holes: hole_list[..hole_count]
            .iter()
            .map(|&h| (on_board(h), hole_radius.max(2.0)))
            .collect(),
        bridge,
        strings,
        selected_string,
        exciter: glyphs.then(|| along(model.position_cm)),
        damper: model.damper_cm.filter(|_| glyphs).map(along),
        syms,
        rattles,
        mics,
        lid: (t == Template::Grand).then(|| lid_glyph(view, &outline, model.lid)),
    }
}

/// What a pointer can land on, in plan 29's priority order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    AimHandle(usize),
    Mic(usize),
    Rattle(usize),
    Exciter,
    Damper,
    Sym(usize),
    String(usize),
    Board,
    Outside,
}

/// What the inspector shows: the canvas's selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Inspected {
    #[default]
    Cabinet,
    Rattle(usize),
    Mic(usize),
    Sym(usize),
}

impl Inspected {
    /// The canvas object this selection is, if it is one.
    pub(super) fn target(self) -> Option<Target> {
        match self {
            Inspected::Cabinet => None,
            Inspected::Rattle(s) => Some(Target::Rattle(s)),
            Inspected::Mic(m) => Some(Target::Mic(m)),
            Inspected::Sym(s) => Some(Target::Sym(s)),
        }
    }
}

fn distance_to_segment(p: egui::Pos2, (a, b): (egui::Pos2, egui::Pos2)) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (a + ab * t - p).length()
}

fn inside_polygon(points: &[egui::Pos2], p: egui::Pos2) -> bool {
    let mut inside = false;
    for i in 0..points.len() {
        let (a, b) = (points[i], points[(i + 1) % points.len()]);
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y);
            if p.x < x {
                inside = !inside;
            }
        }
    }
    inside
}

/// Whether `target` is under `p` (its own hit area alone).
fn hits(layout: &Layout, target: Target, p: egui::Pos2) -> bool {
    match target {
        Target::AimHandle(m) => layout
            .mics
            .iter()
            .find(|g| g.slot == m)
            .and_then(|g| g.handle)
            .is_some_and(|h| h.distance(p) <= HANDLE_HIT),
        Target::Mic(m) => layout
            .mics
            .iter()
            .any(|g| g.slot == m && g.pos.distance(p) <= MIC_HIT),
        Target::Rattle(s) => layout
            .rattles
            .iter()
            .any(|&(r, at)| r == s && at.distance(p) <= RATTLE_HIT),
        Target::Exciter => layout.exciter.is_some_and(|g| g.distance(p) <= GLYPH_HIT),
        Target::Damper => layout.damper.is_some_and(|g| g.distance(p) <= GLYPH_HIT),
        Target::Sym(s) => layout
            .syms
            .iter()
            .any(|&(i, a, b)| i == s && distance_to_segment(p, (a, b)) <= SYM_HIT),
        Target::String(s) => layout
            .strings
            .get(s)
            .is_some_and(|&seg| distance_to_segment(p, seg) <= STRING_HIT),
        Target::Board => inside_polygon(&layout.outline, p),
        Target::Outside => true,
    }
}

/// What a press at `p` lands on: plan 29's fixed priority — an aim
/// handle, then whatever is selected, then mics, rattles, the exciter
/// and damper glyphs, sympathetic strings, the excited strings, the
/// board, and outside it.
pub(super) fn hit(layout: &Layout, p: egui::Pos2, selected: Inspected) -> Target {
    let handles = layout.mics.iter().map(|g| Target::AimHandle(g.slot));
    let first = handles.chain(selected.target());
    let mics = layout.mics.iter().map(|g| Target::Mic(g.slot));
    let rattles = layout.rattles.iter().map(|&(s, _)| Target::Rattle(s));
    let glyphs = [Target::Exciter, Target::Damper];
    let syms = layout.syms.iter().map(|&(s, _, _)| Target::Sym(s));
    let strings = (0..layout.strings.len()).map(Target::String);
    first
        .chain(mics)
        .chain(rattles)
        .chain(glyphs)
        .chain(syms)
        .chain(strings)
        .chain([Target::Board])
        .find(|&t| hits(layout, t, p))
        .unwrap_or(Target::Outside)
}

/// The wood colour of the Material pad's point (bilinear, as the pad).
pub(super) fn wood(material: [f64; 2]) -> egui::Color32 {
    let (x, y) = (
        material[0].clamp(0.0, 1.0) as f32,
        material[1].clamp(0.0, 1.0) as f32,
    );
    let w = [(1.0 - x) * (1.0 - y), x * (1.0 - y), (1.0 - x) * y, x * y];
    let mix = |c: fn(&egui::Color32) -> u8| {
        WOODS
            .iter()
            .zip(w)
            .map(|(col, w)| c(col) as f32 * w)
            .sum::<f32>()
            .round() as u8
    };
    egui::Color32::from_rgb(mix(|c| c.r()), mix(|c| c.g()), mix(|c| c.b()))
}

/// The scale bar's length (m) and label for a board of `size_m`: the
/// round length nearest 60 pt.
pub(super) fn scale_bar(view: &View, size_m: f64) -> (f32, &'static str) {
    const LENGTHS: [(f64, &str); 6] = [
        (0.1, "10 cm"),
        (0.2, "20 cm"),
        (0.5, "50 cm"),
        (1.0, "1 m"),
        (2.0, "2 m"),
        (5.0, "5 m"),
    ];
    let px_per_m = view.scale as f64 / size_m.max(1e-3);
    let (m, label) = LENGTHS
        .iter()
        .min_by(|a, b| {
            let da = (a.0 * px_per_m - 60.0).abs();
            let db = (b.0 * px_per_m - 60.0).abs();
            da.total_cmp(&db)
        })
        .copied()
        .unwrap_or(LENGTHS[2]);
    ((m * px_per_m) as f32, label)
}

/// The vertical grain lines inside `outline`: for each x, the y-runs the
/// outline covers (pairs of crossings).
fn grain_runs(outline: &[egui::Pos2], x: f32) -> Vec<(f32, f32)> {
    let mut ys: Vec<f32> = (0..outline.len())
        .filter_map(|i| {
            let (a, b) = (outline[i], outline[(i + 1) % outline.len()]);
            ((a.x > x) != (b.x > x)).then(|| a.y + (x - a.x) * (b.y - a.y) / (b.x - a.x))
        })
        .collect();
    ys.sort_by(f32::total_cmp);
    ys.as_chunks::<2>().0.iter().map(|&[a, b]| (a, b)).collect()
}

/// What draws highlighted: the hovered target and the selection.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Marks {
    pub hovered: Option<Target>,
    pub selected: Inspected,
}

/// Paints the canvas: the paper and its bands, the cabinet with its
/// grain, holes, bridge and strings, the rattles and the mics, the scale
/// bar and the zone labels. Nothing outside `view.rect`.
pub(super) fn draw(painter: &egui::Painter, view: &View, model: &Model, l: &Layout, marks: Marks) {
    let painter = painter.with_clip_rect(view.rect);
    let small = egui::FontId::proportional(10.0);
    painter.rect_filled(view.rect, 4.0, PAPER);
    painter.add(egui::Shape::convex_polygon(
        l.far_ring.clone(),
        FAR_TINT,
        egui::Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        l.close_ring.clone(),
        CLOSE_TINT,
        egui::Stroke::NONE,
    ));
    // The board: its wood, the grain along the strings, the outline.
    let fill = wood(model.material);
    let mesh_centre = view.centre;
    let mut mesh = egui::Mesh::default();
    for i in 0..l.outline.len() {
        let (a, b) = (l.outline[i], l.outline[(i + 1) % l.outline.len()]);
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(mesh_centre, fill);
        mesh.colored_vertex(a, fill);
        mesh.colored_vertex(b, fill);
        mesh.add_triangle(base, base + 1, base + 2);
    }
    painter.add(egui::Shape::mesh(mesh));
    let grain = egui::Stroke::new(1.0_f32, fill.gamma_multiply(0.82));
    let (left, right) = l.outline.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
        (lo.min(p.x), hi.max(p.x))
    });
    let mut x = left + 3.0;
    while x < right {
        for (a, b) in grain_runs(&l.outline, x) {
            painter.line_segment([egui::pos2(x, a + 1.0), egui::pos2(x, b - 1.0)], grain);
        }
        x += 6.0;
    }
    let board_selected = marks.selected == Inspected::Cabinet;
    let edge = if board_selected { BRASS } else { INK };
    painter.add(egui::Shape::closed_line(
        l.outline.clone(),
        egui::Stroke::new(if board_selected { 2.0_f32 } else { 1.5 }, edge), // line, not a border: the instrument drawing
    ));
    for &(at, r) in &l.holes {
        painter.circle_filled(at, r, HOLE_INK);
    }
    // The bridge, as long as the keyboard's places along it.
    painter.line_segment([l.bridge.0, l.bridge.1], egui::Stroke::new(3.0_f32, INK)); // line, not a border: the instrument drawing
    for &(s, a, b) in &l.syms {
        let hot = marks.hovered == Some(Target::Sym(s)) || marks.selected == Inspected::Sym(s);
        let stroke = egui::Stroke::new(1.0_f32, if hot { BRASS } else { STRING_INK });
        painter.add(egui::Shape::dashed_line(&[a, b], stroke, 4.0, 3.0));
        painter.text(
            b - egui::vec2(0.0, 2.0),
            egui::Align2::CENTER_BOTTOM,
            model.sym_label[s],
            small.clone(),
            INK,
        );
    }
    for (s, &(a, b)) in l.strings.iter().enumerate() {
        let colour = if s == l.selected_string {
            SELECTED_STRING
        } else {
            STRING_INK
        };
        let hot = marks.hovered == Some(Target::String(s));
        painter.line_segment(
            [a, b],
            egui::Stroke::new(if hot { 2.0_f32 } else { 1.2 }, colour), // line, not a border: the instrument drawing
        );
    }
    if let Some(at) = l.damper {
        let hot = marks.hovered == Some(Target::Damper);
        painter.rect_filled(
            egui::Rect::from_center_size(at, egui::vec2(9.0, 3.0)),
            1.0,
            if hot { BRASS } else { INK },
        );
    }
    if let Some(at) = l.exciter {
        exciter_glyph(
            &painter,
            at,
            model.exciter,
            marks.hovered == Some(Target::Exciter),
        );
    }
    for &(s, at) in &l.rattles {
        let hot =
            marks.hovered == Some(Target::Rattle(s)) || marks.selected == Inspected::Rattle(s);
        let ring = if hot { BRASS } else { INK };
        painter.add(egui::Shape::convex_polygon(
            (0..6)
                .map(|k| {
                    let a = std::f32::consts::FRAC_PI_3 * k as f32;
                    at + RATTLE_RADIUS * egui::vec2(a.cos(), a.sin())
                })
                .collect(),
            PAPER,
            egui::Stroke::new(if hot { 2.0_f32 } else { 1.0 }, ring),
        ));
        painter.text(
            at,
            egui::Align2::CENTER_CENTER,
            RATTLE_DIGITS[s],
            egui::FontId::proportional(8.0),
            INK,
        );
    }
    if let Some(lid) = &l.lid {
        // The hinge on the spine, the raised lid's outline from above,
        // and which way it opens.
        painter.line_segment([lid.hinge.0, lid.hinge.1], egui::Stroke::new(3.0_f32, INK)); // line, not a border: the instrument drawing
        if lid.open {
            let mut ring = lid.outline.clone();
            ring.push(ring[0]);
            painter.add(egui::Shape::dashed_line(
                &ring,
                egui::Stroke::new(1.0_f32, INK.gamma_multiply(0.7)),
                4.0,
                3.0,
            ));
        }
        painter.text(
            lid.label_at,
            egui::Align2::RIGHT_BOTTOM,
            if lid.open {
                "lid open ›"
            } else {
                "lid closed"
            },
            small.clone(),
            INK,
        );
    }
    for g in &l.mics {
        mic_glyph(&painter, g, marks);
    }
    // The scale bar and the zone labels, bottom left and right.
    let (bar, label) = scale_bar(view, model.size_m);
    let y = view.rect.bottom() - 8.0;
    let x0 = view.rect.left() + 8.0;
    painter.line_segment(
        [egui::pos2(x0, y), egui::pos2(x0 + bar, y)],
        egui::Stroke::new(1.5_f32, INK), // line, not a border: the instrument drawing
    );
    for x in [x0, x0 + bar] {
        painter.line_segment(
            [egui::pos2(x, y - 3.0), egui::pos2(x, y + 1.0)],
            egui::Stroke::new(1.0_f32, INK),
        );
    }
    painter.text(
        egui::pos2(x0 + bar + 4.0, y),
        egui::Align2::LEFT_CENTER,
        label,
        small.clone(),
        INK,
    );
    painter.text(
        egui::pos2(view.rect.right() - 6.0, y),
        egui::Align2::RIGHT_CENTER,
        ZONE_LABEL,
        small,
        INK.gamma_multiply(0.8),
    );
}

/// The zone labels' line (plan 29: small text, one corner).
pub(super) const ZONE_LABEL: &str = "inside · close · far";
const RATTLE_DIGITS: [&str; lp::MAX_RATTLES] = ["1", "2", "3", "4"];

/// The exciter's glyph: a pick's triangle, a finger's disc, a hammer's
/// square, a bow's bar across the string.
fn exciter_glyph(painter: &egui::Painter, at: egui::Pos2, exciter: usize, hot: bool) {
    let fill = if hot { BRASS } else { COPPER };
    let stroke = egui::Stroke::new(1.0_f32, INK);
    match exciter {
        0 => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    at + egui::vec2(-4.5, -3.5),
                    at + egui::vec2(4.5, -3.5),
                    at + egui::vec2(0.0, 4.5),
                ],
                fill,
                stroke,
            ));
        }
        1 => {
            painter.circle(at, 4.0, fill, stroke);
        }
        2 => {
            painter.rect(
                egui::Rect::from_center_size(at, egui::vec2(8.0, 6.0)),
                1.0,
                fill,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        _ => {
            painter.rect(
                egui::Rect::from_center_size(at, egui::vec2(16.0, 3.0)),
                1.0,
                fill,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
    }
}

/// A mic: its disc labelled L, R or 1; a cardioid's teardrop toward its
/// aim and its handle dot; an omni's ring.
fn mic_glyph(painter: &egui::Painter, g: &MicGlyph, marks: Marks) {
    let colour = mic_colour(g.slot);
    let hot =
        marks.hovered == Some(Target::Mic(g.slot)) || marks.selected == Inspected::Mic(g.slot);
    let stroke = egui::Stroke::new(if hot { 2.0_f32 } else { 1.0 }, INK);
    if let Some(h) = g.handle {
        let dir = (h - g.pos).normalized();
        let side = egui::vec2(-dir.y, dir.x);
        let tip = g.pos + dir * (MIC_RADIUS + 9.0);
        painter.add(egui::Shape::convex_polygon(
            vec![
                g.pos + side * (MIC_RADIUS - 1.0),
                tip,
                g.pos - side * (MIC_RADIUS - 1.0),
            ],
            colour.gamma_multiply(0.45),
            egui::Stroke::NONE,
        ));
        painter.line_segment([tip, h], egui::Stroke::new(1.0_f32, colour));
        let handle_hot = marks.hovered == Some(Target::AimHandle(g.slot));
        painter.circle(
            h,
            AIM_HANDLE_RADIUS,
            if handle_hot { colour } else { PAPER },
            egui::Stroke::new(1.0_f32, colour),
        );
    } else {
        painter.circle_stroke(g.pos, MIC_RADIUS + 3.0, egui::Stroke::new(1.0_f32, colour));
    }
    painter.circle(g.pos, MIC_RADIUS, colour, stroke);
    painter.text(
        g.pos,
        egui::Align2::CENTER_CENTER,
        g.label,
        egui::FontId::proportional(9.0),
        INK,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View::new(egui::Rect::from_min_size(
            egui::pos2(10.0, 20.0),
            CANVAS_SIZE,
        ))
    }

    #[test]
    fn every_template_fits_the_canvas() {
        let v = view();
        for o in geo::outlines() {
            let reach = (0..360)
                .map(|a| o.ray_extent(a as f64))
                .fold(0.0f64, f64::max);
            assert!(
                reach + geo::CLOSE_REACH <= BOARD_REACH as f64,
                "{:?} {reach}",
                o.template
            );
            for a in 0..72 {
                let p = v.mic_at(&o, a as f64 * 5.0, 1.0);
                assert!(
                    v.rect.shrink(EDGE_MARGIN - 0.5).contains(p),
                    "{:?} {p:?}",
                    o.template
                );
            }
        }
    }

    /// The screen mapping round-trips: board points, and mics at every
    /// angle and travel (inside, close, far), and aim handles.
    #[test]
    fn the_mapping_round_trips() {
        let v = view();
        for p in [(0.0, 0.0), (0.3, -0.2), (-0.45, 0.48)] {
            let back = v.canvas_of(v.screen_of(p));
            assert!((back.0 - p.0).abs() < 1e-5 && (back.1 - p.1).abs() < 1e-5);
        }
        for o in geo::outlines() {
            for angle in [-170.0, -90.0, -20.0, 0.0, 45.0, 135.0] {
                for travel in [0.1, 0.33, 0.4333, 0.6, 0.7, 0.95] {
                    let at = v.mic_at(&o, angle, travel);
                    let (a, t) = v.mic_placement(&o, at);
                    assert!(geo::wrap_degrees(a - angle).abs() < 1e-2, "{angle} {a}");
                    assert!((t - travel).abs() < 1e-4, "{travel} {t}");
                    for aim in [-120.0, 0.0, 30.0] {
                        let h = v.aim_handle(at, angle, aim);
                        assert!((h.distance(at) - AIM_HANDLE_REACH).abs() < 1e-3);
                        let back = v.aim_toward(at, angle, h);
                        assert!(geo::wrap_degrees(back - aim).abs() < 1e-2, "{aim} {back}");
                    }
                }
            }
        }
        // Down is toward the player: a mic at angle 0 sits under the
        // centre, one at +90 to its right.
        let o = Outline::new(Template::Rounded);
        assert!(v.mic_at(&o, 0.0, 0.5).y > v.centre.y);
        assert!(v.mic_at(&o, 90.0, 0.5).x > v.centre.x);
    }

    /// Plan 29's priority: a handle over the mic it belongs to, the mic
    /// over a rattle under it, the selection over the rest, the board
    /// inside the outline and outside beyond.
    #[test]
    fn hits_follow_the_priority_table() {
        let v = view();
        let mut model = Model::default();
        model.rattle_on[0] = true;
        let l = layout(&v, &model);
        let mic = l.mics[0];
        assert_eq!(hit(&l, mic.pos, Inspected::Cabinet), Target::Mic(0));
        assert_eq!(
            hit(&l, mic.handle.unwrap(), Inspected::Cabinet),
            Target::AimHandle(0)
        );
        let rattle = l.rattles[0].1;
        assert_eq!(hit(&l, rattle, Inspected::Cabinet), Target::Rattle(0));
        assert_eq!(
            hit(
                &l,
                v.rect.left_top() + egui::vec2(2.0, 2.0),
                Inspected::Cabinet
            ),
            Target::Outside
        );
        // A rattle dragged under a mic: the selected one wins.
        let mut over = l.clone();
        over.rattles[0].1 = mic.pos;
        assert_eq!(hit(&over, mic.pos, Inspected::Cabinet), Target::Mic(0));
        assert_eq!(hit(&over, mic.pos, Inspected::Rattle(0)), Target::Rattle(0));
        // The board, away from everything on it.
        let corner = v.screen_of(geo::plate_to_canvas(Template::Rounded, (0.7, 0.8)));
        assert_eq!(hit(&l, corner, Inspected::Cabinet), Target::Board);
        // The excited string, along it above the glyphs.
        let (foot, nut) = l.strings[0];
        let mid = foot + (nut - foot) * 0.9;
        assert_eq!(hit(&l, mid, Inspected::Cabinet), Target::String(0));
        // The exciter's glyph shows on a string drawn long enough: a
        // smaller board.
        model.size_m = 0.5;
        let l = layout(&v, &model);
        assert_eq!(
            hit(&l, l.exciter.unwrap(), Inspected::Cabinet),
            Target::Exciter
        );
        // The damper sits nearer the bridge, just under the exciter.
        let below = l.damper.unwrap() + egui::vec2(0.0, 3.0);
        assert_eq!(hit(&l, below, Inspected::Cabinet), Target::Damper);
    }

    /// The lid shows on the Grand only: its hinge on the spine (the
    /// outline's left edge), its outline narrower toward the bentside as
    /// it opens (cos 38 degrees on the full stick), the case's own when
    /// closed.
    #[test]
    fn the_grand_draws_its_lid() {
        let v = view();
        let model_at = |shape: f64, lid: f64| {
            let mut values = lp::ParamValues::default();
            values.set(lp::SHAPE, shape);
            values.set(lp::LID, lid);
            Model::from_values(&|id| values.get(id))
        };
        assert!(layout(&v, &model_at(1.0, 1.0)).lid.is_none());
        let width = |g: &LidGlyph| {
            let xs = g.outline.iter().map(|p| p.x);
            xs.clone().fold(f32::MIN, f32::max) - xs.fold(f32::MAX, f32::min)
        };
        let closed = layout(&v, &model_at(3.0, 0.0)).lid.unwrap();
        let open = layout(&v, &model_at(3.0, 1.0)).lid.unwrap();
        let case = layout(&v, &model_at(3.0, 0.0)).outline;
        assert!(!closed.open && open.open);
        let left = case.iter().map(|p| p.x).fold(f32::MAX, f32::min);
        assert!((closed.hinge.0.x - left).abs() < 1e-3);
        let ratio = width(&open) / width(&closed);
        assert!((ratio - 38f32.to_radians().cos()).abs() < 0.01, "{ratio}");
        assert!(v.rect.contains(open.label_at));
    }

    /// No two objects' default glyphs overlap: every mic, rattle (all
    /// eight on), hole, the exciter glyph and sympathetic labels clear of
    /// each other on every template.
    #[test]
    fn default_glyphs_never_overlap() {
        let v = view();
        for shape in 0..lp::SHAPE_LABELS.len() {
            let mut values = lp::ParamValues::default();
            values.set(lp::SHAPE, shape as f64);
            for s in 0..lp::MAX_RATTLES {
                values.set(lp::rattle_param(s, lp::rattle::ON), 1.0);
            }
            let model = Model::from_values(&|id| values.get(id));
            let l = layout(&v, &model);
            let mut discs: Vec<(String, egui::Pos2, f32)> = Vec::new();
            for g in &l.mics {
                discs.push((format!("mic {}", g.slot), g.pos, MIC_RADIUS));
                if let Some(h) = g.handle {
                    discs.push((format!("handle {}", g.slot), h, AIM_HANDLE_RADIUS));
                }
            }
            for &(s, at) in &l.rattles {
                discs.push((format!("rattle {s}"), at, RATTLE_RADIUS));
            }
            for (i, &(at, r)) in l.holes.iter().enumerate() {
                discs.push((format!("hole {i}"), at, r));
            }
            if let Some(at) = l.exciter {
                discs.push(("exciter".into(), at, 4.5));
            }
            for (i, a) in discs.iter().enumerate() {
                for b in &discs[i + 1..] {
                    assert!(
                        a.1.distance(b.1) >= a.2 + b.2,
                        "{:?}: {} overlaps {} ({:?} r {} / {:?} r {})",
                        model.template,
                        a.0,
                        b.0,
                        a.1,
                        a.2,
                        b.1,
                        b.2
                    );
                }
            }
        }
    }

    /// Nothing the canvas paints reaches outside its rect, whatever the
    /// layout: every template at the smallest and largest Size, all
    /// rattles and sympathetic strings in, mics at the far zone's end.
    #[test]
    fn nothing_is_painted_outside_the_canvas() {
        for shape in 0..lp::SHAPE_LABELS.len() {
            for size in [0.3, 1.0, 3.0] {
                let mut values = lp::ParamValues::default();
                values.set(lp::SHAPE, shape as f64);
                values.set(lp::SIZE, size);
                values.set(lp::SYMPATHETIC_COUNT, 4.0);
                values.set(lp::STRINGS, 2.0);
                for s in 0..lp::MAX_RATTLES {
                    values.set(lp::rattle_param(s, lp::rattle::ON), 1.0);
                }
                values.set(lp::mic_param(0, lp::mic::DISTANCE), 1.0);
                values.set(lp::mic_param(1, lp::mic::DISTANCE), 1.0);
                values.set(lp::mic_param(1, lp::mic::ANGLE), 135.0);
                values.set(lp::mic_param(1, lp::mic::AIM), 90.0);
                let model = Model::from_values(&|id| values.get(id));
                let ctx = crate::fonts::context();
                let mut rect = egui::Rect::NOTHING;
                let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        let (r, _) = ui.allocate_exact_size(CANVAS_SIZE, egui::Sense::hover());
                        let v = View::new(r);
                        draw(
                            ui.painter(),
                            &v,
                            &model,
                            &layout(&v, &model),
                            Marks::default(),
                        );
                        rect = r;
                    });
                });
                let mut n = 0;
                // Only the canvas's own shapes (the panel's background
                // fills the whole headless screen).
                for clipped in out.shapes.iter().filter(|c| c.clip_rect == rect) {
                    let b = clipped.shape.visual_bounding_rect();
                    if b.is_positive() {
                        n += 1;
                        assert!(
                            rect.expand(1.0).contains_rect(b),
                            "shape {shape} size {size}: {b:?} outside {rect:?}"
                        );
                    }
                }
                assert!(n > 20, "{n} shapes");
            }
        }
    }

    #[test]
    fn the_scale_bar_and_the_wood() {
        let v = view();
        let (px, label) = scale_bar(&v, 1.0);
        assert_eq!(label, "50 cm");
        assert!((px - 0.5 * v.scale).abs() < 1e-3);
        let (px, label) = scale_bar(&v, 3.0);
        assert!((30.0..=100.0).contains(&px), "{px} {label}");
        assert_eq!(wood([0.0, 0.0]), WOODS[0]);
        assert_eq!(wood([1.0, 1.0]), WOODS[3]);
    }
}
