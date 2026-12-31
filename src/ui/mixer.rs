//! The mixer panel: one strip per track plus Master, each with pan/volume
//! knobs and an IN/OUT connector pair, and the "rope" cables between them — 1-to-N
//! routing, drawn only for the focus track (the last-clicked selected one).

use crate::ui::widgets::MenuUntilClosedExt;
use eframe::egui;

use crate::{
    metering, name_color, parameters, row_frame, theme, DragPayload, RouteEdge, RouteTarget,
    SlimphonicApp, KNOB_SIZE,
};

use super::tracks::track_color;

mod reference_strip;
mod tutorial_picture;
use reference_strip::{draw_mixer_segment, MixerRows};
#[cfg(test)]
mod endpoint_click_tests;
#[cfg(test)]
mod knob_gesture_tests;
#[cfg(test)]
mod reference_strip_tests;
#[cfg(test)]
mod tutorial_tests;
#[cfg(test)]
mod vu_rule_tests;

/// Said when an Output Bus's cable is dropped on anything but an Input Bus's row.
pub(crate) const OUTPUT_DROP_REFUSED: &str =
    "An Output Bus's OUT connects only to an Input Bus's IN";
use crate::track_layout::{HeightState, Segment};

/// Where the last frame drew each track's connector pair (`ConnectorPos`), for tests.
#[cfg(test)]
pub(crate) const ENDPOINT_PROBE_ID: &str = "mixer_endpoint_probe";
/// Where the last frame drew each track's strip row, `(track id, rect)`,
/// for the row-alignment tests.
#[cfg(test)]
pub(crate) const ROWS_PROBE_ID: &str = "mixer_rows_probe";
/// Where the last frame drew Master's connector, for tests.
#[cfg(test)]
pub(crate) const MASTER_PANE_PROBE_ID: &str = "mixer_master_pane_probe";
/// Where the last frame drew Master's IN connector (`Option<ConnectorPos>`), for tests.
#[cfg(test)]
pub(crate) const MASTER_ENDPOINT_PROBE_ID: &str = "mixer_master_endpoint_probe";
use super::widgets::{
    drag_amount, fine_scale, held_scope, loudness_chart, vu_knob_ui, ExtraSeries, KnobSize,
    LoudnessChartState, LoudnessMode, LoudnessReadings, KNOB_TRAVEL_PER_PIXEL,
};
use crate::project::pieces::PieceName;

/// VU fill color + clip flag + raw fraction for one channel's held
/// reading: `hue` at brightness tracking loudness, snapped to literal
/// black when genuinely silent (an OKLCH tint at `t=0` isn't exact
/// black). Shared by the per-track Pan (left channel) and Gain (right
/// channel) meters, and Master's own combined one. The clip flag is `held_db >= clip_at_db`:
/// the Mixer passes `VU_FULL_AT_DBFS`, the input dialog `INPUT_FULL_SCALE_DBFS`.
pub(crate) fn vu_fill_and_clip(
    held_db: f32,
    hue: egui::Color32,
    clip_at_db: f32,
) -> (egui::Color32, bool, f32) {
    let t = metering::vu_fraction(
        held_db,
        metering::VU_DARK_AT_DBFS,
        metering::VU_FULL_AT_DBFS,
    );
    let fill = if held_db <= metering::VU_SILENT_AT_DBFS {
        egui::Color32::BLACK
    } else {
        name_color::scale_lightness(hue, t)
    };
    // `>=`, consistent with Master's hard-clipped reading.
    (fill, held_db >= clip_at_db, t)
}

/// One of a track's own knobs (the Mixer's Pan and Volume, the Tracks
/// pane's Input gain and Input pan), with a VU disc behind it when `vu`
/// (its fill and clip state) is given, reading and writing `param`, which
/// `control` backs. An
/// edit latches the automation override before the write
/// (`parameters::apply_user_edit`'s order) and a drag holds the control
/// user-controlled; `automated` draws the under-automation ring.
pub(crate) fn strip_param_knob(
    ui: &mut egui::Ui,
    id: egui::Id,
    param: &parameters::Parameter,
    control: &crate::effects::EffectControl,
    size: KnobSize,
    vu: Option<(egui::Color32, bool)>,
) -> StripKnob {
    let before = param.get();
    let mut value = before;
    let glow = super::widgets::GlowSlot::reserve(ui);
    let response = vu_knob_ui(
        ui,
        id,
        &mut value,
        param.min,
        param.max,
        size,
        param.default,
        param.format,
        vu.map(|(fill, _)| fill),
        vu.is_some_and(|(_, clipping)| clipping),
        true,
        Some(super::widgets::heard_shown(ui, control).clamp(param.min, param.max)),
    );
    let edge = super::widgets::knob_gesture_edge(ui, id, &response);
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(id.with("test_rect"), response.rect));
    if response.changed() {
        control.latch_automation_override();
        param.set(value);
        parameters::record_resolved_touch(param.id, param.display_name.clone());
    }
    if response.drag_started() {
        control.set_user_controlled(true);
    } else if response.drag_stopped() {
        control.set_user_controlled(false);
    }
    glow.fill(
        ui,
        control,
        response.rect.center(),
        response.rect.width() / 2.0,
        &response,
    );
    super::widgets::draw_link_marker(ui, &response, control, Some(theme::palette().daw_accent));
    StripKnob {
        response,
        before,
        edge,
    }
}

/// What `strip_param_knob` drew and, for the undo step, the value it started from and
/// this frame's gesture edge.
pub(crate) struct StripKnob {
    pub response: egui::Response,
    pub before: f32,
    pub edge: Option<crate::edit_history::GestureEdge>,
}

impl StripKnob {
    /// The undo step this frame's gesture asks for, if any.
    pub(crate) fn step(
        &self,
        target: crate::app_undo::KnobTarget,
    ) -> Option<crate::app_undo::KnobStep> {
        self.edge.map(|edge| crate::app_undo::KnobStep {
            target,
            before: self.before,
            edge,
        })
    }
}

/// Whether the selected track ropes into a strip: only then IN is a gain control.
#[derive(Clone, Copy, PartialEq)]
enum EndpointVisual {
    /// The selected track ropes into this strip; IN is a needle for that edge's gain.
    Knob,
    Plain,
}

/// What a strip's connector pair shows: `visual` for the gain control, and the cables drawn at
/// each end. A connector's mark (IN "<", OUT ">") is there unless one is.
#[derive(Clone, Copy)]
struct ConnectorLook<'a> {
    visual: EndpointVisual,
    /// The holder's text while the selected source's Sound is held: IN's gain does not turn,
    /// its needle is drawn inactive and the text shows on hover.
    held: Option<&'a str>,
    /// A drawn cable's plug sits on IN, which is never filled.
    plug_on_in: bool,
    /// The colour of the cable drawn from OUT, which fills it.
    cable_on_out: Option<egui::Color32>,
}

/// Each connector circle's diameter: two of them and the gap are as tall as a strip knob.
const CONNECTOR_DIAMETER: f32 = (KNOB_SIZE - 2.0) / 2.0;
const CONNECTOR_GAP: f32 = 2.0;
const _: () = assert!(2.0 * CONNECTOR_DIAMETER + CONNECTOR_GAP <= KNOB_SIZE);

/// Where a strip's connectors sit, for the ropes: a rope runs from the
/// source's `output` to the target's `input`. Master has no `output`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ConnectorPos {
    pub input: egui::Pos2,
    pub output: Option<egui::Pos2>,
}

/// A cable gain needle, painted after the ropes so a rope or a fill never hides it.
#[derive(Clone, Copy)]
struct Needle {
    center: egui::Pos2,
    radius: f32,
    /// 0..=1 of the gain's range.
    t: f32,
    color: egui::Color32,
}

impl Needle {
    fn paint(&self, painter: &egui::Painter) {
        // Start 0.75 pi, sweep 1.5 pi: the knob's own travel.
        let angle = std::f32::consts::PI * (0.75 + 1.5 * self.t);
        let dir = egui::vec2(angle.cos(), angle.sin());
        painter.line_segment(
            [self.center, self.center + dir * self.radius * 0.85],
            egui::Stroke::new(1.5_f32, self.color), // line, not a border: the needle
        );
    }
}

/// What `connector_pair_ui` reports.
struct ConnectorPair {
    rect: egui::Rect,
    clicked: bool,
    /// This frame's undo edge for the gain, when the IN needle was edited.
    gain_edge: Option<crate::edit_history::GestureEdge>,
    pulling_cable: bool,
    pos: ConnectorPos,
    /// Set while IN is a gain control; the caller paints it last (`MixerFrame::needles`).
    needle: Option<Needle>,
}

/// A strip's connector pair: IN above OUT (see `ConnectorLook`), as tall as the strip's knobs; `has_out` false
/// (Master) draws IN alone, centred. While `look.visual` is `Knob`, IN shows `value`
/// (the selected track's edge into this strip) as a needle, and a drag that starts
/// on IN edits it and never pulls. Any other drag pulls
/// a cable once past `CABLE_PULL_RADIUS`, wherever on the pair it started, and
/// `already_pulling` keeps that decision sticky for the drag.
fn connector_pair_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    already_pulling: bool,
    has_out: bool,
    look: ConnectorLook,
) -> ConnectorPair {
    let held = look.held;
    const CABLE_PULL_RADIUS: f32 = 16.0;
    let radius = CONNECTOR_DIAMETER / 2.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(CONNECTOR_DIAMETER, KNOB_SIZE),
        egui::Sense::hover(),
    );
    let in_center = if has_out {
        rect.center_top() + egui::vec2(0.0, radius)
    } else {
        rect.center()
    };
    let out_center = has_out.then(|| rect.center_bottom() - egui::vec2(0.0, radius));
    let needle = look.visual == EndpointVisual::Knob;
    let mut response = ui.interact(rect, id, egui::Sense::click_and_drag());

    let (press, cur) = ui.input(|i| (i.pointer.press_origin(), i.pointer.interact_pos()));
    let on_in = |p: egui::Pos2| p.distance(in_center) <= radius + 1.0;
    // A press on a needle never pulls a cable; held, it does nothing.
    let on_needle = needle && press.is_some_and(on_in);
    let mut pulling_cable = has_out && already_pulling;
    let value_before = *value;
    // Only a primary drag pulls a cable or turns the gain: a right drag is the eraser.
    if response.dragged_by(egui::PointerButton::Primary) {
        if on_needle {
            if held.is_none() {
                // The gain is in percent.
                let travel = drag_amount(&response) * KNOB_TRAVEL_PER_PIXEL * fine_scale(ui);
                *value = (*value + travel * 100.0).clamp(0.0, crate::VOLUME_MAX);
            }
        } else if has_out && !pulling_cable {
            if let (Some(press), Some(cur)) = (press, cur) {
                pulling_cable = press.distance(cur) > CABLE_PULL_RADIUS;
            }
        }
    }
    if needle && held.is_none() && !pulling_cable && cur.is_some_and(on_in) {
        let scroll = ui.input(|i| crate::ui::widgets::value_scroll(i).y);
        if scroll != 0.0 {
            *value = (*value + scroll * 0.1).clamp(0.0, crate::VOLUME_MAX);
        }
    }
    if *value != value_before {
        response.mark_changed();
    }
    let gain_edge = super::widgets::knob_gesture_edge(ui, id, &response);

    let visuals = ui.visuals();
    let hovered = response.hovered().then_some(cur).flatten();
    let color_of = |center: egui::Pos2, active: bool| {
        if active {
            visuals.widgets.active.fg_stroke.color
        } else if hovered.is_some_and(|p| p.distance(center) <= radius + 1.0) {
            visuals.widgets.hovered.fg_stroke.color
        } else {
            visuals.widgets.inactive.fg_stroke.color
        }
    };
    let in_color = match held {
        Some(_) => super::widgets::inactive_look(visuals).text,
        None => color_of(in_center, on_needle && response.dragged()),
    };
    if let Some(text) = held.filter(|_| needle && hovered.is_some_and(on_in)) {
        response.clone().on_hover_text(text);
    }
    let painter = ui.painter();
    let stroke = |color| egui::Stroke::new(1.2_f32, color); // line, not a border: the chevron
    let rim = |color| egui::Stroke::new(theme::BORDER_WIDTH, color);
    // A circle of radius `r` leaves its outline inside the allocated width.
    let r = radius - theme::BORDER_WIDTH / 2.0;
    let chevron = |center: egui::Pos2, pointing_left: bool, color| {
        let (w, h) = (r * 0.3, r * 0.4);
        let (tail, tip) = if pointing_left { (w, -w) } else { (-w, w) };
        let points = [
            center + egui::vec2(tail, -h),
            center + egui::vec2(tip, 0.0),
            center + egui::vec2(tail, h),
        ];
        painter.line_segment([points[0], points[1]], stroke(color));
        painter.line_segment([points[1], points[2]], stroke(color));
    };
    painter.circle_stroke(in_center, r, rim(in_color));
    if !needle && !look.plug_on_in {
        chevron(in_center, true, in_color);
    }
    let needle = needle.then(|| Needle {
        center: in_center,
        radius: r,
        t: (*value / crate::VOLUME_MAX).clamp(0.0, 1.0),
        color: in_color,
    });
    if let Some(out_center) = out_center {
        let out_color = color_of(out_center, pulling_cable);
        match look.cable_on_out {
            Some(cable) => {
                painter.circle_filled(out_center, r, cable);
            }
            None => chevron(out_center, false, out_color),
        }
        painter.circle_stroke(out_center, r, rim(out_color));
    }

    ConnectorPair {
        rect,
        clicked: response.clicked(),
        gain_edge,
        pulling_cable,
        pos: ConnectorPos {
            input: in_center,
            output: out_center,
        },
        needle,
    }
}

/// The damped spring a plucked or freshly connected rope relaxes
/// through; underdamped (ratio ~0.5) so it overshoots once and settles
/// in about half a second.
const ROPE_SPRING_STIFFNESS: f32 = 256.0;
const ROPE_SPRING_DAMPING: f32 = 16.0;
/// A new connection's initial sideways displacement: "plucked a bit".
const ROPE_CONNECT_WOBBLE_OFFSET: f32 = 30.0;
/// A new route's rope stays drawn for this long (seconds) even when its
/// source is not the focus track, then fades out over the second span.
const NEW_ROPE_SHOW_SECS: f64 = 1.5;
const NEW_ROPE_FADE_SECS: f64 = 0.5;

/// The in-progress cable's chase spring: critically damped so it reads
/// as stretching after the cursor, stiff enough that the lag is barely
/// perceptible (it was reported as visibly trailing).
const DRAG_CABLE_STIFFNESS: f32 = 900.0;
const DRAG_CABLE_DAMPING: f32 = 60.0;

/// Longest step the drag cable's spring integrates at once: past about 1/30 s an explicit step
/// of this stiff spring overshoots more each frame, so a slow frame made the cable swing wider and
/// wider while held.
const DRAG_CABLE_MAX_STEP: f32 = 1.0 / 240.0;

/// Moves the drag cable's eased end one frame (`dt` seconds) toward `cursor`, in steps short
/// enough to stay stable at any frame rate.
fn chase_cursor(pos: &mut egui::Pos2, velocity: &mut egui::Vec2, cursor: egui::Pos2, dt: f32) {
    let steps = (dt / DRAG_CABLE_MAX_STEP).ceil().max(1.0);
    let step = dt / steps;
    for _ in 0..steps as usize {
        let accel = (cursor - *pos) * DRAG_CABLE_STIFFNESS - *velocity * DRAG_CABLE_DAMPING;
        *velocity += accel * step;
        *pos += *velocity * step;
    }
}

/// The four control points of a cable's curve, shared by `draw_rope` and
/// `point_near_rope`. Both ends leave horizontally (to the right) and the
/// arc widens with the distance; `right_limit` (the window's right edge)
/// caps the reach so the belly, and its pluck handle, stay on screen.
/// `pluck_offset` adds an animated displacement.
fn rope_bezier(
    from: egui::Pos2,
    to: egui::Pos2,
    pluck_offset: f32,
    right_limit: f32,
) -> [egui::Pos2; 4] {
    let distance = (to - from).length();
    let reach = (0.45 * distance)
        .min(right_limit - 12.0 - from.x.max(to.x))
        .max(24.0);
    let c1 = egui::pos2(from.x + reach + pluck_offset, from.y);
    let c2 = egui::pos2(to.x + reach + pluck_offset, to.y);
    [from, c1, c2, to]
}

/// The curve's point at t = 0.5, where the pluck handle sits.
fn rope_belly(pts: [egui::Pos2; 4]) -> egui::Pos2 {
    sample_cubic_bezier(pts, 2)[1]
}

fn sample_cubic_bezier(pts: [egui::Pos2; 4], segments: usize) -> Vec<egui::Pos2> {
    (0..=segments)
        .map(|i| {
            let t = i as f32 / segments as f32;
            let mt = 1.0 - t;
            let p = pts[0].to_vec2() * (mt * mt * mt)
                + pts[1].to_vec2() * (3.0 * mt * mt * t)
                + pts[2].to_vec2() * (3.0 * mt * t * t)
                + pts[3].to_vec2() * (t * t * t);
            p.to_pos2()
        })
        .collect()
}

fn distance_point_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// Whether `pos` is close enough to the rope to count as clicking it
/// (right-click-to-remove); samples the same curve `draw_rope` renders.
fn point_near_rope(
    pos: egui::Pos2,
    from: egui::Pos2,
    to: egui::Pos2,
    pluck_offset: f32,
    right_limit: f32,
) -> bool {
    const HIT_THRESHOLD: f32 = 8.0;
    let points = sample_cubic_bezier(rope_bezier(from, to, pluck_offset, right_limit), 24);
    points
        .windows(2)
        .any(|w| distance_point_to_segment(pos, w[0], w[1]) <= HIT_THRESHOLD)
}

/// How much thinner a selected track's incoming ropes are than its outgoing ones.
const INCOMING_ROPE_WIDTH_SCALE: f32 = 0.7;
/// An incoming rope's tip is a quarter thinner again: it lands on a small IN.
const INCOMING_TIP_SCALE: f32 = 0.75;
/// An outgoing rope's base is 30 % thicker: it leaves a filled OUT.
const OUTGOING_BASE_SCALE: f32 = 1.3;

/// A rope's width at its base (the source) and at its tip (the receiver), each as a
/// multiple of the standard width there.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RopeTaper {
    start: f32,
    end: f32,
}

impl RopeTaper {
    const STANDARD: Self = Self {
        start: 1.0,
        end: 1.0,
    };
    const INCOMING: Self = Self {
        start: INCOMING_ROPE_WIDTH_SCALE,
        end: INCOMING_ROPE_WIDTH_SCALE * INCOMING_TIP_SCALE,
    };
    const OUTGOING: Self = Self {
        start: OUTGOING_BASE_SCALE,
        end: 1.0,
    };
}

/// A tapered ribbon mesh along a cubic Bezier, thick at the source and a
/// pixel wide at the receiver, so the cable reads as an arrowhead. egui's
/// `Stroke` is constant-width, so this offsets sampled points along the
/// local tangent and fills a triangle strip (no convexity needed).
fn tapered_ribbon_mesh(
    pts: [egui::Pos2; 4],
    color: egui::Color32,
    taper: RopeTaper,
) -> egui::epaint::Mesh {
    const SEGMENTS: usize = 24;
    const START_WIDTH: f32 = 3.0;
    const END_WIDTH: f32 = 2.0; // a subtle taper, not a sharp point, at the receiving connector

    let samples = sample_cubic_bezier(pts, SEGMENTS);
    let n = samples.len();
    let mut mesh = egui::epaint::Mesh::default();
    for (i, &p) in samples.iter().enumerate() {
        let t = i as f32 / (n - 1) as f32;
        // Central-difference tangent (one-sided at the ends).
        let tangent = if i == 0 {
            samples[1] - p
        } else if i == n - 1 {
            p - samples[i - 1]
        } else {
            samples[i + 1] - samples[i - 1]
        };
        let normal = if tangent.length_sq() > 0.0 {
            egui::vec2(-tangent.y, tangent.x).normalized()
        } else {
            egui::vec2(0.0, 1.0)
        };
        let half_width = egui::lerp(START_WIDTH * taper.start..=END_WIDTH * taper.end, t) * 0.5;
        mesh.colored_vertex(p + normal * half_width, color);
        mesh.colored_vertex(p - normal * half_width, color);
    }
    for i in 0..n.saturating_sub(1) {
        let a = (i * 2) as u32;
        let (b, c, d) = (a + 1, a + 2, a + 3);
        mesh.add_triangle(a, b, c);
        mesh.add_triangle(b, d, c);
    }
    mesh
}

/// The hardware rope's colour: the same grey whatever the Buses' colours.
const HARDWARE_ROPE_GREY: egui::Color32 = egui::Color32::from_gray(150);

/// Draws a cable on the cables' layer (it crosses the
/// ScrollArea and can bulge past the panel sideways) and returns its belly, where
/// the pluck handle sits. A per-segment wobble was tried and read as
/// jittery, so the curve stays clean.
#[allow(clippy::too_many_arguments)]
fn draw_rope(
    painter: &egui::Painter,
    from: egui::Pos2,
    to: egui::Pos2,
    color: egui::Color32,
    pluck_offset: f32,
    fade: f32,
    taper: RopeTaper,
    right_limit: f32,
) -> egui::Pos2 {
    let pts = rope_bezier(from, to, pluck_offset, right_limit);
    painter.add(egui::Shape::mesh(tapered_ribbon_mesh(pts, color, taper)));
    // A plug nub at the receiving end; the sending end is already a
    // filled OUT.
    painter.circle_filled(
        to,
        KNOB_SIZE * 0.12 * taper.end,
        egui::Color32::WHITE.gamma_multiply(fade),
    );
    rope_belly(pts)
}

/// A stored cable that is not in effect: a short rope in the warning colour, with the reason
/// on hover (a pointer check, so it takes no click). Returns whether the eraser crossed it.
fn draw_stub(
    ctx: &egui::Context,
    painter: &egui::Painter,
    (from, to): (egui::Pos2, egui::Pos2),
    why: &str,
    (source, target): (u64, u64),
    eraser: Option<(egui::Pos2, egui::Pos2)>,
    right_limit: f32,
) -> bool {
    let warn = ctx.global_style().visuals.warn_fg_color;
    let belly = draw_rope(
        painter,
        from,
        to,
        warn,
        0.0,
        1.0,
        RopeTaper::STANDARD,
        right_limit,
    );
    if ctx
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|p| painter.clip_rect().contains(p) && p.distance(belly) <= STUB_STEP)
    {
        let id = egui::Id::new(("rope_stub", source, target));
        let layer = egui::LayerId::new(crate::ui::widgets::CABLE_ORDER, id);
        egui::Tooltip::always_open(ctx.clone(), layer, id, egui::PopupAnchor::Pointer).show(|ui| {
            ui.label(format!("{} {why}", crate::ui::icons::WARNING));
        });
    }
    eraser.is_some_and(|(a, b)| {
        crate::app_eraser::stroke_samples(a, b)
            .into_iter()
            .any(|pos| point_near_rope(pos, from, to, 0.0, right_limit))
    })
}

const STUB_LENGTH: f32 = 28.0;
const STUB_STEP: f32 = 12.0;

struct Rope {
    source_id: u64,
    /// Only the cable to this target, if set.
    only: Option<RouteTarget>,
    fade: f32,
    taper: RopeTaper,
    edges: Vec<RouteEdge>,
    /// Stored cables that are not in effect, as (target id, reason).
    stubs: Vec<(u64, String)>,
}

/// Where the drawn cables touch a connector: each filled OUT with its cable's colour, and each
/// IN with a plug on it.
#[derive(Default)]
struct Plugged {
    outs: std::collections::HashMap<u64, egui::Color32>,
    ins: std::collections::HashSet<RouteTarget>,
}

/// The hardware ropes drawn: the focus Bus's.
fn shown_hardware_ropes(
    ropes: &[(u64, u64)],
    focus: Option<u64>,
) -> impl Iterator<Item = (u64, u64)> + '_ {
    (ropes.iter().copied())
        .filter(move |&(output, input)| focus == Some(output) || focus == Some(input))
}

/// The selected Input Bus's stored hardware rope that is not in effect, drawn as a stub into its
/// IN: (Input Bus, Output Bus, reason).
fn dead_hardware_rope(
    view: &crate::app_state::RoutingView,
    focus: Option<u64>,
) -> Option<(u64, u64, String)> {
    let focus = focus?;
    let (u, why) = view
        .unresolved_for(RouteTarget::Track(focus))
        .find(|(u, _)| u.what == crate::collab::resolve::Reference::HardwareRope)?;
    Some((focus, u.target, why))
}

/// One frame of the Mixer: what the rows, Master and the ropes read
/// (computed before the panel borrows `self.tracks`) and what they decide,
/// applied after the panel.
struct MixerFrame {
    /// Whether any VU meter still has something to animate.
    any_vu_signal: bool,
    pointer_released: bool,
    pointer_pos: Option<egui::Pos2>,
    /// Every strip's connector positions, for the ropes.
    track_endpoint_positions: std::collections::HashMap<u64, ConnectorPos>,
    master_endpoint_pos: Option<ConnectorPos>,
    /// The track a cable is being pulled from, if any.
    dragging_source_id: Option<u64>,
    /// The focus track (never Master) and its outgoing edges: only its
    /// ropes are drawn.
    selected_source_id: Option<u64>,
    selected_edges: Vec<RouteEdge>,
    /// Where a drawn cable touches a connector (`SlimphonicApp::plugged`).
    plugged: Plugged,
    /// A connection to add; the `f32` is its gain (`0.0` for a sidechain).
    new_connection: Option<(u64, RouteTarget, f32)>,
    /// The cables the eraser stroke crossed this frame (`app_eraser.rs`).
    removed_connections: Vec<(u64, RouteTarget)>,
    /// The cable gain needles, painted last (`draw_ropes`).
    needles: Vec<Needle>,
    /// Every hardware rope as (Output Bus, Input Bus).
    hardware_ropes: Vec<(u64, u64)>,
    /// The cable being pulled starts at an Output Bus's OUT: it can only land on an Input Bus.
    dragging_output_bus: bool,
    /// The selected track is an Output Bus.
    selected_is_output_bus: bool,
    /// A hardware rope dropped this frame, (Output Bus, Input Bus).
    new_hardware_rope: Option<(u64, u64)>,
    /// An Output Bus's cable was dropped on something that is not an Input Bus.
    refused_output_drop: bool,
    /// The Input Buses whose hardware rope the eraser crossed this frame.
    removed_hardware_ropes: Vec<u64>,
    new_edge_gains: Vec<(u64, RouteTarget, f32)>,
    /// Knob gestures this frame (strips, send gains), each becoming an undo step.
    knob_steps: Vec<crate::app_undo::KnobStep>,
    /// A selecting click on a strip (Shift/Ctrl/Cmd applied afterwards).
    click_track_idx: Option<usize>,
    /// A cable pulled from a strip: that track becomes the focus.
    focus_track_idx: Option<usize>,
    select_master: bool,
    /// Master's whole pane, where a carried effect lands on Master.
    master_pane_rect: egui::Rect,
    /// The top of the webcam's picture over Master, which the cables stop at.
    picture_top: f32,
    /// This frame's eraser stroke, checked against the drawn ropes.
    eraser_stroke: Option<(egui::Pos2, egui::Pos2)>,
    /// Why a strip's knobs are greyed: the holder's text per track whose Sound another
    /// installation holds.
    held_sounds: std::collections::HashMap<u64, String>,
}

impl MixerFrame {
    /// The holder's text when the selected source's Sound is another installation's: a send
    /// gain is part of it, so the endpoint knob turns nothing and says why on hover (a refusal
    /// in the gain loop would warn on every frame of a drag).
    fn selected_source_hold(&self) -> Option<String> {
        (self.selected_source_id).and_then(|id| self.held_sounds.get(&id).cloned())
    }
}

impl SlimphonicApp {
    /// Master's chart: one curve per Reference track, in its track colour, keyed by its id.
    pub(crate) fn reference_chart_series(&self) -> Vec<ExtraSeries> {
        self.tracks
            .iter()
            .filter(|t| t.kind.is_outside_mix())
            .map(|t| {
                let readings = LoudnessReadings {
                    lufs: t.track.level_lufs(),
                    db: t.track.level_l_dbfs().max(t.track.level_r_dbfs()),
                    dba: t.track.level_dba(),
                };
                (t.id, readings, track_color(t))
            })
            .collect()
    }

    pub(crate) fn draw_mixer(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        self.ensure_track_layout();
        let config = self.tracks_view.track_layout_config;
        // Whether any VU meter still has something to animate; once dark
        // and stopped, stop requesting continuous repaints.
        let any_vu_signal = self.playing;
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
        // No margin on the panel itself: its two sub-panes (the scrolling
        // strips, the Master pane) carry their own, so the Master pane can
        // reach the window's bottom edge exactly like the effects pane.
        let side_panel_frame =
            egui::Frame::side_top_panel(&ctx.global_style()).inner_margin(egui::Margin::ZERO);
        let inner_frame = egui::Frame::new().inner_margin(egui::Margin::same(8));

        // Every endpoint's screen position, for the rope pass after the
        // panel (which paints on the cables' layer).
        let track_endpoint_positions: std::collections::HashMap<u64, ConnectorPos> =
            std::collections::HashMap::new();
        let master_endpoint_pos: Option<ConnectorPos> = None;
        // Which track is having a cable pulled out, so exactly one widget
        // claims `already_pulling`.
        let dragging_source_id = match &self.dragging {
            Some(DragPayload::RouteConnection { source_track_id }) => Some(*source_track_id),
            _ => None,
        };
        // The focus track's outgoing edges, snapshotted before the row
        // loop.
        let selected_source_id = self
            .focus_track_idx()
            .and_then(|idx| self.tracks.get(idx))
            .map(|c| c.id);
        let hardware_ropes = self.hardware_rope_edges();
        let view = self.routing_view();
        let selected_edges: Vec<RouteEdge> = selected_source_id
            .map(|id| view.routes_of(id).to_vec())
            .unwrap_or_default();
        // Applied after the panel: add/remove/edit a connection or select a
        // track. The `f32` is the new edge's gain: `100.0` for a normal
        // route, `0.0` for "Sidechain to this track" (inaudible; the rope
        // dims).
        let new_connection: Option<(u64, RouteTarget, f32)> = None;
        let removed_connections: Vec<(u64, RouteTarget)> = Vec::new();
        let dragging_output_bus = dragging_source_id
            .and_then(|id| self.tracks.iter().find(|t| t.id == id))
            .is_some_and(|t| t.sends_to_hardware());
        let warn = ctx.global_style().visuals.warn_fg_color;
        let plugged = self.plugged(&view, &hardware_ropes, dragging_source_id, warn);
        drop(view);
        let selected_is_output_bus = self
            .focus_track_idx()
            .and_then(|idx| self.tracks.get(idx))
            .is_some_and(|t| t.sends_to_hardware());
        // A `Vec`: a track row and Master can both write in one frame, and
        // one slot let Master clobber the row's write.
        let new_edge_gains: Vec<(u64, RouteTarget, f32)> = Vec::new();
        let knob_steps: Vec<crate::app_undo::KnobStep> = Vec::new();
        let click_track_idx: Option<usize> = None;
        let tempo_height = self.tempo_row_height();
        let sections_height = self.sections_row_height();
        let focus_track_idx: Option<usize> = None;
        let select_master = false;
        let eraser_stroke = self.eraser_stroke;
        let held_sounds = (self.tracks.iter())
            .filter_map(|t| Some((t.id, self.edit_refusal(PieceName::Sound(t.id))?)))
            .collect();

        let mut frame = MixerFrame {
            any_vu_signal,
            pointer_released,
            pointer_pos,
            track_endpoint_positions,
            master_endpoint_pos,
            dragging_source_id,
            selected_source_id,
            selected_edges,
            plugged,
            new_connection,
            removed_connections,
            needles: Vec::new(),
            hardware_ropes,
            dragging_output_bus,
            selected_is_output_bus,
            new_hardware_rope: None,
            refused_output_drop: false,
            removed_hardware_ropes: Vec::new(),
            new_edge_gains,
            knob_steps,
            click_track_idx,
            focus_track_idx,
            select_master,
            master_pane_rect: egui::Rect::NOTHING,
            picture_top: f32::INFINITY,
            eraser_stroke,
            held_sounds,
        };
        // Each strip's row and the part of the list on screen, for a carried effect.
        let mut rows = MixerRows::default();
        let mut rows_viewport = egui::Rect::NOTHING;
        let mut strip_rect = egui::Rect::NOTHING;

        let mixer_panel_response = egui::Panel::right("mixer")
            .resizable(false)
            .exact_size(self.tutorial.mixer_width())
            .frame(side_panel_frame)
            .show_inside(ui, |ui| {
                // Master in its own frameless bottom pane: level with the
                // MIDI and audio effects pane (same height, same bottom edge),
                // yet still part of the Mixer to the eye -- no box, only
                // the pane's own separator line above it.
                egui::Panel::bottom("mixer_master_pane")
                    .frame(inner_frame)
                    .resizable(false)
                    // The pane's own line runs edge to edge and read as a
                    // box; the plain `ui.separator()` below is inset by
                    // the margin like the strips' own separators.
                    .show_separator_line(false)
                    // Taller than the effects pane by exactly what puts the
                    // inset separator's line level with that pane's own top
                    // line: the pane margin plus half the separator's spacing.
                    .exact_size(
                        super::effects_ui::effects_pane_height(ctx) + MASTER_PANE_LINE_OFFSET,
                    )
                    .show_inside(ui, |ui| {
                        self.draw_master_row(ui, &mut frame);
                        // Last, over everything in the pane and its margin.
                        let pane = frame.master_pane_rect + inner_frame.inner_margin;
                        let cable =
                            matches!(self.dragging, Some(DragPayload::RouteConnection { .. }));
                        let tutorial = &mut self.tutorial;
                        if let Some(top) = tutorial_picture::draw(ui, tutorial, pane, cable) {
                            frame.picture_top = top;
                        }
                    });

                // The Reference tracks' rows, pinned directly above Master and level with the
                // Tracks pane's strip. Added after the Master pane, so it sits above it.
                let strip_height = self.tracks_view.track_layout.reference_height();
                if strip_height > 0.0 {
                    egui::Panel::bottom("mixer_reference_strip")
                        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 0)))
                        .resizable(false)
                        .show_separator_line(false)
                        .exact_size(strip_height + strip_floor(ui.style()))
                        .show_inside(ui, |ui| {
                            let area = ui.max_rect();
                            ui.painter().hline(
                                area.x_range(),
                                area.top(),
                                egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()),
                            );
                            strip_rect = area;
                            draw_mixer_segment(
                                ui,
                                &mut self.tracks,
                                &self.tracks_view.track_layout,
                                Segment::Reference,
                                (area.min, area.width()),
                                config.standard_height,
                                &mut self.dragging,
                                &mut frame,
                                &mut rows,
                            );
                        });
                }

                egui::CentralPanel::default()
                    .frame(inner_frame)
                    .show_inside(ui, |ui| {
                        super::widgets::main_pane_header(ui, "Mixer", None);

                        // The Tracks pane's own row spacing, so the pinned band
                        // ends where its ruler and sections row do.
                        ui.spacing_mut().item_spacing.y = config.track_spacing;
                        // The same `row_frame` call as the ruler, so row 0 lines up
                        // exactly with the track list: the pinned ruler and sections row
                        // in one band (`timeline_header_height`).
                        let header_height = crate::track_layout::timeline_header_height(
                            sections_height,
                            config.track_spacing,
                        );
                        row_frame(ui, header_height, |ui| {
                            ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), header_height),
                                egui::Sense::hover(),
                            );
                        });

                        let list_area = ui.available_rect_before_wrap();
                        egui::ScrollArea::vertical()
                            .id_salt("mixer_scroll")
                            .max_height(ui.available_height())
                            .vertical_scroll_offset(self.tracks_view.tracks_scroll_y)
                            .show(ui, |ui| {
                                super::tracks::clip_to_list_area(ui, list_area);
                                // The tempo row scrolls with the list, as the Tracks
                                // pane's does.
                                if let Some(h) = tempo_height {
                                    ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), h),
                                        egui::Sense::hover(),
                                    );
                                }

                                // Each strip at its track's row from the layout
                                // pass the Tracks pane draws from. Every strip
                                // is drawn, on screen or not: a rope to an
                                // off-screen track still needs its endpoint.
                                let rows_origin = ui.cursor().min;
                                let rows_width = ui.available_width();
                                rows_viewport = ui.clip_rect();
                                draw_mixer_segment(
                                    ui,
                                    &mut self.tracks,
                                    &self.tracks_view.track_layout,
                                    Segment::Main,
                                    (rows_origin, rows_width),
                                    config.standard_height,
                                    &mut self.dragging,
                                    &mut frame,
                                    &mut rows,
                                );
                                let rows_end =
                                    rows_origin.y + self.tracks_view.track_layout.content_height();
                                ui.add_space((rows_end - ui.cursor().min.y).max(0.0));
                                let under = egui::Rect::everything_below(rows_end);
                                self.tracks_view.mixer_free = Some(rows_viewport.intersect(under));
                            });
                    });
            });

        #[cfg(test)]
        ctx.data_mut(|d| {
            d.insert_temp(egui::Id::new(MASTER_PANE_PROBE_ID), frame.master_pane_rect)
        });
        #[cfg(test)]
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(ROWS_PROBE_ID), rows.probe.clone()));
        self.carried_effect_over_mixer(
            ctx,
            &rows.effect_rows,
            rows_viewport.union(strip_rect),
            frame.master_pane_rect,
        );

        // A click in the Mixer unloads the clip cursor (see `loaded_clip`).
        if mixer_panel_response.response.contains_pointer() && ctx.input(|i| i.pointer.any_click())
        {
            self.loaded_clip = None;
        }

        if frame.select_master {
            self.selection = crate::Selection::Master;
        } else if let Some(idx) = frame.click_track_idx {
            let mods = ctx.input(|i| crate::controls::current().click_mods(&i.modifiers));
            self.click_track(idx, mods);
        } else if let Some(idx) = frame.focus_track_idx {
            self.focus_track(idx);
        }

        if let Some((source_id, target, gain)) = frame.new_connection {
            self.draw_rope(source_id, target, gain);
            ctx.request_repaint();
        }
        if frame.refused_output_drop {
            self.status.warn(OUTPUT_DROP_REFUSED.to_string());
        }
        if let Some((output, input)) = frame.new_hardware_rope.take() {
            if self.connect_hardware_rope(output, input).is_ok() {
                self.open_editor(crate::editor_window::EditorWindow::Bus(input));
            }
            ctx.request_repaint();
        }
        for (source_id, target, gain) in std::mem::take(&mut frame.new_edge_gains) {
            if let Some(track) = self.tracks.iter_mut().find(|c| c.id == source_id) {
                if let Some(edge) = track.route_targets.iter_mut().find(|e| e.target == target) {
                    edge.gain = gain;
                }
            }
        }
        for step in std::mem::take(&mut frame.knob_steps) {
            self.push_knob_step(step);
        }

        #[cfg(test)]
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new(MASTER_ENDPOINT_PROBE_ID),
                frame.master_endpoint_pos,
            )
        });
        #[cfg(test)]
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new(ENDPOINT_PROBE_ID),
                frame.track_endpoint_positions.clone(),
            )
        });

        self.draw_ropes(ctx, &mut frame, rows_viewport.top());

        for (source_id, target) in std::mem::take(&mut frame.removed_connections) {
            self.erase_route(source_id, target);
            ctx.request_repaint();
        }
        for input in std::mem::take(&mut frame.removed_hardware_ropes) {
            self.disconnect_hardware_rope(input);
            ctx.request_repaint();
        }

        // Frames while a meter is lit and while the Master chart's window still holds what it
        // drew; a lit level wakes the app again (`gui_wake`).
        if frame.any_vu_signal {
            self.tracks_view.meter_lit_at = self.ui_time;
        }
        if self.ui_time - self.tracks_view.meter_lit_at
            <= crate::ui::widgets::LOUDNESS_CHART_WINDOW_SECONDS
        {
            crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Live);
        }
    }

    /// A carried effect (`DragPayload::EffectSlot`) over a strip or Master's
    /// pane: a chain that takes it lights up in the drop colour and takes the
    /// drop on release; an Automation strip shows NoDrop and says why on release.
    fn carried_effect_over_mixer(
        &mut self,
        ctx: &egui::Context,
        rows: &[(u64, egui::Rect)],
        viewport: egui::Rect,
        master: egui::Rect,
    ) {
        let Some(DragPayload::EffectSlot { from, .. }) = &self.dragging else {
            return;
        };
        let from = *from;
        let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        // A slot keeps its kind: a MIDI effect goes to a track's MIDI chain, never to Master.
        let role = from.role();
        let (chain, takes, rect) = if master.contains(pos) {
            (
                crate::EffectChainId::Master,
                role == crate::effects::EffectRole::Audio,
                master,
            )
        } else if viewport.contains(pos) {
            match rows.iter().find(|(_, r)| r.contains(pos)) {
                Some((id, r)) => {
                    let takes = crate::track_hierarchy::chain_takes(&self.tracks, *id, from.role());
                    (crate::EffectChainId::track(*id, from.role()), takes, *r)
                }
                None => return,
            }
        } else {
            return;
        };
        if chain == from {
            return;
        }
        if takes {
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("mixer_effect_drop"),
            ))
            .rect_stroke(
                rect,
                2.0,
                egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().drag_drop_highlight),
                egui::StrokeKind::Inside,
            );
        } else {
            ctx.set_cursor_icon(egui::CursorIcon::NoDrop);
        }
        if ctx.input(|i| i.pointer.any_released()) {
            self.drop_effect_slot(ctx, chain);
        }
    }

    /// The Master pane's content: its Pan/Volume knobs with stereo VU,
    /// its IN connector (a destination only), the loudness chart, and
    /// a click anywhere selecting Master.
    fn draw_master_row(&mut self, ui: &mut egui::Ui, frame: &mut MixerFrame) {
        frame.master_pane_rect = ui.max_rect();
        ui.separator();
        // The whole pane is a click target for selecting
        // Master, registered before its content so the
        // chart's own click (which also selects) still wins
        // hit-testing.
        let master_box_click = ui
            .interact(
                ui.max_rect(),
                egui::Id::new("mixer_master_click"),
                egui::Sense::click(),
            )
            .clicked();
        // "Master" on its own line so the knobs align with the rows
        // above; clickable like a track name.
        let master_label_response = ui.add(egui::Label::new("Master").sense(egui::Sense::click()));
        if let Some(tag) = self.save.holder_tag(PieceName::Master) {
            // Right-aligned on the label's line in a child, so no knob moves.
            let line = egui::Rect::from_x_y_ranges(
                master_label_response.rect.right()..=ui.max_rect().right(),
                master_label_response.rect.y_range(),
            );
            let right_to_left = egui::Layout::right_to_left(egui::Align::Center);
            let mut child =
                ui.new_child(egui::UiBuilder::new().max_rect(line).layout(right_to_left));
            crate::ui::widgets::name_tag(&mut child, &tag);
        }
        // VU fill with Master's fixed accent color (no name hue).
        let master_dt = ui.input(|i| i.stable_dt);
        let master_db = self
            .audio
            .as_ref()
            .map(|a| a.master_level_dbfs())
            .unwrap_or(f32::NEG_INFINITY);
        let master_lufs = self
            .audio
            .as_ref()
            .map(|a| a.master_level_lufs())
            .unwrap_or(f32::NEG_INFINITY);
        let master_dba = self
            .audio
            .as_ref()
            .map(|a| a.master_level_dba())
            .unwrap_or(f32::NEG_INFINITY);
        // Genuinely stereo, same split as every track's own Pan/
        // Gain meters: Pan reads the left channel, Gain the right.
        let master_l = self
            .audio
            .as_ref()
            .map(|a| a.master_level_l_dbfs())
            .unwrap_or(f32::NEG_INFINITY);
        let master_r = self
            .audio
            .as_ref()
            .map(|a| a.master_level_r_dbfs())
            .unwrap_or(f32::NEG_INFINITY);
        let master_held_db_l = self
            .master_meters
            .vu_peak_hold_l
            .update(master_l, master_dt);
        let master_held_db_r = self
            .master_meters
            .vu_peak_hold_r
            .update(master_r, master_dt);
        let (master_pan_vu_fill, master_pan_vu_clipping, master_pan_vu_t) = vu_fill_and_clip(
            master_held_db_l,
            theme::palette().waveform_selected,
            metering::VU_FULL_AT_DBFS,
        );
        let (master_vol_vu_fill, master_vol_vu_clipping, master_vol_vu_t) = vu_fill_and_clip(
            master_held_db_r,
            theme::palette().waveform_selected,
            metering::VU_FULL_AT_DBFS,
        );
        if master_pan_vu_t > 0.0 || master_vol_vu_t > 0.0 {
            frame.any_vu_signal = true;
        }

        let mut master_pan_rect = egui::Rect::NOTHING;
        let mut master_endpoint_rect = egui::Rect::NOTHING;
        let (pan_before, volume_before) = (self.master_pan, self.master_volume);
        let held = self.edit_refusal(PieceName::Master);
        let master_row_rect = row_frame(
            ui,
            self.tracks_view.track_layout_config.standard_height,
            |ui| {
                let (pan_edge, vol_edge) =
                    held_scope(ui, held.as_deref(), PieceName::Master, |ui| {
                        let pan_response = vu_knob_ui(
                            ui,
                            egui::Id::new("master_pan"),
                            &mut self.master_pan,
                            0.0,
                            100.0,
                            KnobSize::L,
                            crate::DEFAULT_PAN,
                            crate::ui::HOST_PAN_FORMAT,
                            Some(master_pan_vu_fill),
                            master_pan_vu_clipping,
                            false,
                            None,
                        );
                        master_pan_rect = pan_response.rect;
                        #[cfg(test)]
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(
                                egui::Id::new("master_pan").with("test_rect"),
                                master_pan_rect,
                            )
                        });
                        let pan_edge = super::widgets::knob_gesture_edge(
                            ui,
                            egui::Id::new("master_pan"),
                            &pan_response,
                        );
                        let vol_response = vu_knob_ui(
                            ui,
                            egui::Id::new("master_vol"),
                            &mut self.master_volume,
                            0.0,
                            crate::VOLUME_MAX,
                            KnobSize::L,
                            crate::DEFAULT_VOLUME,
                            crate::ui::HOST_PERCENT_FORMAT,
                            Some(master_vol_vu_fill),
                            master_vol_vu_clipping,
                            false,
                            None,
                        );
                        #[cfg(test)]
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(
                                egui::Id::new("master_vol").with("test_rect"),
                                vol_response.rect,
                            )
                        });
                        let vol_edge = super::widgets::knob_gesture_edge(
                            ui,
                            egui::Id::new("master_vol"),
                            &vol_response,
                        );
                        (pan_edge, vol_edge)
                    });
                frame
                    .knob_steps
                    .extend(pan_edge.map(|edge| crate::app_undo::KnobStep {
                        target: crate::app_undo::KnobTarget::MasterPan,
                        before: pan_before,
                        edge,
                    }));
                frame
                    .knob_steps
                    .extend(vol_edge.map(|edge| crate::app_undo::KnobStep {
                        target: crate::app_undo::KnobTarget::MasterVolume,
                        before: volume_before,
                        edge,
                    }));

                // Master is a destination only: a receiving Knob or empty.
                let edge_idx = frame
                    .selected_edges
                    .iter()
                    .position(|e| e.target == RouteTarget::Master);
                let master_visual = if edge_idx.is_some() {
                    EndpointVisual::Knob
                } else {
                    EndpointVisual::Plain
                };
                let hold = frame.selected_source_hold();
                let editable = matches!(master_visual, EndpointVisual::Knob)
                    && edge_idx.is_some()
                    && hold.is_none();
                let mut endpoint_value = edge_idx
                    .map(|idx| frame.selected_edges[idx].gain)
                    .unwrap_or(100.0);
                let gain_before = endpoint_value;
                let pair = connector_pair_ui(
                    ui,
                    egui::Id::new("master_endpoint"),
                    &mut endpoint_value,
                    false,
                    false,
                    ConnectorLook {
                        visual: master_visual,
                        plug_on_in: frame.plugged.ins.contains(&RouteTarget::Master),
                        cable_on_out: None,
                        held: hold.as_deref(),
                    },
                );
                let endpoint_rect = pair.rect;
                frame.master_endpoint_pos = Some(pair.pos);
                frame.needles.extend(pair.needle);
                master_endpoint_rect = endpoint_rect;
                #[cfg(test)]
                ui.ctx().data_mut(|d| {
                    d.insert_temp(
                        egui::Id::new("master_endpoint").with("test_rect"),
                        endpoint_rect,
                    )
                });
                if edge_idx.is_none()
                    && connector_route_menu(
                        ui,
                        frame,
                        endpoint_rect,
                        egui::Id::new("master_endpoint_ctx"),
                        RouteTarget::Master,
                        "Master",
                    )
                {
                    frame.select_master = true;
                }
                if let (true, Some(edge)) = (editable, pair.gain_edge) {
                    let source = frame.selected_source_id.unwrap();
                    frame
                        .new_edge_gains
                        .push((source, RouteTarget::Master, endpoint_value));
                    frame.knob_steps.push(crate::app_undo::KnobStep {
                        target: crate::app_undo::KnobTarget::EdgeGain(source, RouteTarget::Master),
                        before: gain_before,
                        edge,
                    });
                }
            },
        );
        let chart_readings = LoudnessReadings {
            lufs: master_lufs,
            db: master_db,
            dba: master_dba,
        };
        let chart_time = ui.input(|i| i.time);
        let references = self.reference_chart_series();
        // A click on the chart cycles its mode *and* selects
        // Master, like a click anywhere else in the pane.
        let chart_clicked = draw_master_loudness_chart(
            ui,
            &mut self.master_meters.chart,
            master_dt,
            chart_time,
            chart_readings,
            &references,
            master_pan_rect,
            master_endpoint_rect,
        );
        // Hit-tested against the whole Master row, not just the
        // small knob — same reasoning as a track row above.
        if let Some(DragPayload::RouteConnection { source_track_id }) = &self.dragging {
            if frame.pointer_released {
                if let Some(pos) = frame.pointer_pos {
                    if master_row_rect.contains(pos) {
                        if frame.dragging_output_bus {
                            frame.refused_output_drop = true;
                        } else {
                            frame.new_connection =
                                Some((*source_track_id, RouteTarget::Master, 100.0));
                        }
                    }
                }
            }
        }
        if master_label_response.clicked() || master_box_click || chart_clicked {
            frame.select_master = true;
        }
    }

    /// The focus track's id: whose ropes the Mixer draws.
    fn focus_track_id(&self) -> Option<u64> {
        self.focus_track_idx()
            .and_then(|idx| self.tracks.get(idx))
            .map(|t| t.id)
    }

    /// The ropes `draw_ropes` paints this frame: the focus track's own, the ones into it
    /// (thinner, landing on its IN), and a just-added one from any other source while it fades.
    /// Each carries exactly the cables drawn for it and its cut ones (stubs).
    fn rope_sources(
        &self,
        view: &crate::app_state::RoutingView,
        focus_id: Option<u64>,
        now: f64,
    ) -> Vec<Rope> {
        let rope = |source_id, only, fade, taper| Rope {
            source_id,
            only,
            fade,
            taper,
            edges: view.routes_of(source_id).to_vec(),
            stubs: Vec::new(),
        };
        let mut sources: Vec<Rope> = focus_id
            .map(|id| Rope {
                stubs: view.cut_cables(id, None),
                ..rope(id, None, 1.0, RopeTaper::OUTGOING)
            })
            .into_iter()
            .collect();
        if let Some(focus) = focus_id {
            let into_focus = RouteTarget::Track(focus);
            for t in self.tracks.iter().filter(|t| t.id != focus) {
                let cut = view.cut_cables(t.id, Some(focus));
                if view.routes_of(t.id).iter().any(|e| e.target == into_focus)
                    || t.take_feed_edge().is_some_and(|e| e.target == into_focus)
                    || !cut.is_empty()
                {
                    sources.push(Rope {
                        stubs: cut,
                        ..rope(t.id, Some(into_focus), 1.0, RopeTaper::INCOMING)
                    });
                }
            }
        }
        let incoming_new = |n: &crate::NewRope| Some(n.target) == focus_id.map(RouteTarget::Track);
        if let Some(new) = self
            .new_rope
            .filter(|n| Some(n.source_id) != focus_id && !incoming_new(n))
            .filter(|n| now - n.since < NEW_ROPE_SHOW_SECS + NEW_ROPE_FADE_SECS)
        {
            let over = ((now - new.since - NEW_ROPE_SHOW_SECS) / NEW_ROPE_FADE_SECS) as f32;
            sources.push(rope(
                new.source_id,
                Some(new.target),
                1.0 - over.clamp(0.0, 1.0),
                RopeTaper::STANDARD,
            ));
        }
        for rope in &mut sources {
            let Some(t) = self.tracks.iter().find(|t| t.id == rope.source_id) else {
                continue;
            };
            // An Output Bus sends to its ports and nowhere else: no cable to Master or a track.
            if t.sends_to_hardware() {
                rope.edges.clear();
            }
            // A take track's rope to its Bus shows while either is selected.
            if focus_id == Some(t.id) || (focus_id.is_some() && focus_id == t.linked_to) {
                rope.edges.extend(t.take_feed_edge());
            }
            let only = rope.only;
            rope.edges.retain(|e| only.is_none_or(|to| e.target == to));
        }
        sources
    }

    /// Where the cables `draw_ropes` paints this frame touch a connector, read from the same
    /// lists, so a mark and a cable never meet and are never both missing. `warn` is a stub's
    /// colour.
    fn plugged(
        &self,
        view: &crate::app_state::RoutingView,
        hardware_ropes: &[(u64, u64)],
        dragging_source_id: Option<u64>,
        warn: egui::Color32,
    ) -> Plugged {
        let focus_id = self.focus_track_id();
        // A cable needs a connector at both ends: a Collapsed or hidden row has none.
        let on = |id: u64| {
            (self.tracks.iter().enumerate()).any(|(i, t)| {
                let row = self.tracks_view.track_layout.row(i);
                t.id == id
                    && t.kind.makes_audio()
                    && row.is_some_and(|r| r.visible() && r.state != HeightState::Collapsed)
            })
        };
        let colour = |id: u64| self.tracks.iter().find(|t| t.id == id).map(track_color);
        let mut plugged = Plugged::default();
        for rope in self.rope_sources(view, focus_id, self.ui_time) {
            let source = rope.source_id;
            for e in rope.edges {
                let lands = match e.target {
                    RouteTarget::Master => true,
                    RouteTarget::Track(id) => on(id),
                };
                if let Some(colour) = colour(source).filter(|_| lands && on(source)) {
                    plugged.outs.insert(source, colour);
                    plugged.ins.insert(e.target);
                }
            }
            // A stub leaves its source's OUT, or ends on the focus track's IN.
            if !rope.stubs.is_empty() {
                match rope.only {
                    None if on(source) => {
                        plugged.outs.entry(source).or_insert(warn);
                    }
                    Some(into) if focus_id.is_some_and(on) => {
                        plugged.ins.insert(into);
                    }
                    _ => {}
                }
            }
        }
        for (output, input) in shown_hardware_ropes(hardware_ropes, focus_id) {
            if on(output) && on(input) {
                plugged.outs.insert(output, HARDWARE_ROPE_GREY);
                plugged.ins.insert(RouteTarget::Track(input));
            }
        }
        if let Some((input, ..)) = dead_hardware_rope(view, focus_id).filter(|d| on(d.0)) {
            plugged.ins.insert(RouteTarget::Track(input));
        }
        if let Some((source, colour)) = dragging_source_id.and_then(|id| Some((id, colour(id)?))) {
            plugged.outs.insert(source, colour);
        }
        plugged
    }

    /// The routing ropes from the selected track (each pluckable by a
    /// handle at its belly, a right-click removing it) and the live cable
    /// being pulled, on a layer over the panels, cut off at `top`, the scrolling rows' top edge,
    /// and at the webcam's picture.
    fn draw_ropes(&mut self, ctx: &egui::Context, frame: &mut MixerFrame, top: f32) {
        // Ropes only while a real track is selected, plus the live cable
        // being pulled. A track scrolled out at the top has its OUT over the Top menu.
        let rope_painter = ctx
            .layer_painter(egui::LayerId::new(
                crate::ui::widgets::CABLE_ORDER,
                egui::Id::new("mixer_ropes"),
            ))
            .with_clip_rect({
                let window = ctx.content_rect();
                let bottom = window.bottom().min(frame.picture_top);
                window.with_min_y(top).with_max_y(bottom)
            });
        let in_sight = |(a, b): &(egui::Pos2, egui::Pos2)| a.y.min(b.y) >= top;
        frame.eraser_stroke = frame.eraser_stroke.filter(in_sight);
        let right_limit = ctx.content_rect().right();
        let now = self.ui_time;
        if let Some(new) = self.new_rope {
            if now - new.since >= NEW_ROPE_SHOW_SECS + NEW_ROPE_FADE_SECS {
                self.new_rope = None;
            } else {
                crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion);
            }
        }
        let focus_id = self.focus_track_id();
        let sources = self.rope_sources(&self.routing_view(), focus_id, now);
        let mut any_rope_drawn = false;
        for Rope {
            source_id,
            only,
            fade,
            taper,
            edges,
            stubs,
        } in sources
        {
            let Some(track) = self.tracks.iter().find(|t| t.id == source_id) else {
                continue;
            };
            let base_color = track_color(track);
            // A take track's rope to its Bus has no eraser.
            let feed = track.take_feed_edge().map(|e| e.target);
            if let Some(from) = frame
                .track_endpoint_positions
                .get(&source_id)
                .and_then(|p| p.output)
            {
                for edge in edges {
                    let target = edge.target;
                    let to = match target {
                        RouteTarget::Master => frame.master_endpoint_pos,
                        RouteTarget::Track(id) => frame.track_endpoint_positions.get(&id).copied(),
                    };
                    let Some(to) = to.map(|p| p.input) else {
                        continue;
                    };
                    any_rope_drawn = true;
                    let key = (source_id, target);
                    if let Some(new) = self.new_rope.as_mut() {
                        if !new.seeded && (new.source_id, new.target) == key {
                            // Freshly plugged in: claim the one spring slot pre-loaded
                            // with a displacement, so it wobbles and settles.
                            new.seeded = true;
                            self.rope_pluck_key = Some(key);
                            self.rope_pluck_offset = ROPE_CONNECT_WOBBLE_OFFSET;
                            self.rope_pluck_velocity = 0.0;
                        }
                    }
                    let is_plucked_rope = self.rope_pluck_key == Some(key);
                    let pluck_offset = if is_plucked_rope {
                        self.rope_pluck_offset
                    } else {
                        0.0
                    };
                    // Dimmed to 30% at zero gain: carrying signal you won't
                    // hear (a sidechain feed).
                    let color = if edge.gain <= 0.001 {
                        base_color.gamma_multiply(0.3)
                    } else {
                        base_color
                    }
                    .gamma_multiply(fade);
                    let belly = draw_rope(
                        &rope_painter,
                        from,
                        to,
                        color,
                        pluck_offset,
                        fade,
                        taper,
                        right_limit,
                    );

                    // The eraser (a right-click is a stroke of length zero):
                    // the cable goes where the stroke crosses it.
                    if let Some((a, b)) = frame.eraser_stroke.filter(|_| feed != Some(target)) {
                        if crate::app_eraser::stroke_samples(a, b)
                            .into_iter()
                            .any(|pos| point_near_rope(pos, from, to, pluck_offset, right_limit))
                        {
                            frame.removed_connections.push(key);
                        }
                    }

                    // An invisible drag handle at the belly to pluck it; only
                    // one rope's spring is tracked at a time.
                    if belly.y < top || belly.y > frame.picture_top {
                        continue;
                    }
                    let handle_size = 22.0;
                    let handle_rect =
                        egui::Rect::from_center_size(belly, egui::vec2(handle_size, handle_size));
                    let pluck_id = egui::Id::new(("rope_pluck_handle", source_id, target));
                    egui::Area::new(pluck_id)
                        .fixed_pos(handle_rect.min)
                        .order(crate::ui::widgets::CABLE_ORDER)
                        .show(ctx, |ui| {
                            let (_, resp) = ui.allocate_exact_size(
                                handle_rect.size(),
                                egui::Sense::click_and_drag(),
                            );
                            if resp.dragged() {
                                self.rope_pluck_key = Some(key);
                                self.rope_pluck_offset = (self.rope_pluck_offset
                                    + resp.drag_delta().x)
                                    .clamp(-70.0, 90.0);
                                self.rope_pluck_velocity = 0.0;
                                crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion);
                            } else if is_plucked_rope
                                && (self.rope_pluck_offset.abs() > 0.02
                                    || self.rope_pluck_velocity.abs() > 0.02)
                            {
                                // Damped spring back to rest.
                                let dt = ui.input(|i| i.stable_dt).min(0.05);
                                let accel = -ROPE_SPRING_STIFFNESS * self.rope_pluck_offset
                                    - ROPE_SPRING_DAMPING * self.rope_pluck_velocity;
                                self.rope_pluck_velocity += accel * dt;
                                self.rope_pluck_offset += self.rope_pluck_velocity * dt;
                                crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion);
                            } else if is_plucked_rope {
                                self.rope_pluck_offset = 0.0;
                                self.rope_pluck_velocity = 0.0;
                                self.rope_pluck_key = None;
                            }
                        });
                }
            }
            let at = &frame.track_endpoint_positions;
            for (n, (target, why)) in stubs.iter().enumerate() {
                let reach = egui::vec2(STUB_LENGTH, STUB_STEP * (n as f32 + 1.0));
                let ends = match only {
                    None => at
                        .get(&source_id)
                        .and_then(|p| p.output)
                        .map(|o| (o, o + reach)),
                    Some(_) => frame
                        .selected_source_id
                        .and_then(|f| at.get(&f))
                        .map(|p| (p.input - reach, p.input)),
                };
                let Some(ends) = ends else { continue };
                let hit = draw_stub(
                    ctx,
                    &rope_painter,
                    ends,
                    why,
                    (source_id, *target),
                    frame.eraser_stroke,
                    right_limit,
                );
                if hit {
                    frame
                        .removed_connections
                        .push((source_id, RouteTarget::Track(*target)));
                }
            }
        }
        if !any_rope_drawn && self.rope_pluck_key.is_some() {
            // Nothing to pluck any more: reset the spring.
            self.rope_pluck_key = None;
            self.rope_pluck_offset = 0.0;
            self.rope_pluck_velocity = 0.0;
        }

        // The hardware ropes of the selected Bus: grey and dotted, nothing printed on them.
        for (output, input) in shown_hardware_ropes(&frame.hardware_ropes, focus_id) {
            let (Some(from), Some(to)) = (
                frame
                    .track_endpoint_positions
                    .get(&output)
                    .and_then(|p| p.output),
                frame.track_endpoint_positions.get(&input).map(|p| p.input),
            ) else {
                continue;
            };
            draw_rope(
                &rope_painter,
                from,
                to,
                HARDWARE_ROPE_GREY,
                0.0,
                1.0,
                RopeTaper::STANDARD,
                right_limit,
            );
            // The eraser, a right-click included, cuts it like any rope.
            if let Some((a, b)) = frame.eraser_stroke {
                if crate::app_eraser::stroke_samples(a, b)
                    .into_iter()
                    .any(|pos| point_near_rope(pos, from, to, 0.0, right_limit))
                {
                    frame.removed_hardware_ropes.push(input);
                }
            }
        }

        // A stored rope into the selected Input Bus that is not in effect is a stub like a cut
        // cable, labelled with its reason; the eraser cuts it.
        let dead_rope = dead_hardware_rope(&self.routing_view(), focus_id);
        if let Some((input, from, why)) = dead_rope {
            let reach = egui::vec2(STUB_LENGTH, STUB_STEP);
            if let Some(end) = frame.track_endpoint_positions.get(&input).map(|p| p.input) {
                let ends = (end - reach, end);
                let eraser = frame.eraser_stroke;
                if draw_stub(
                    ctx,
                    &rope_painter,
                    ends,
                    &why,
                    (from, input),
                    eraser,
                    right_limit,
                ) {
                    frame.removed_hardware_ropes.push(input);
                }
            }
        }

        // The live cable, its end eased toward the cursor by a chase
        // spring; display only, never touching the drop itself.
        if let Some(source_id) = frame.dragging_source_id {
            if let (Some(from), Some(cursor)) = (
                frame
                    .track_endpoint_positions
                    .get(&source_id)
                    .and_then(|p| p.output),
                frame.pointer_pos,
            ) {
                let color = self
                    .tracks
                    .iter()
                    .find(|c| c.id == source_id)
                    .map(track_color)
                    .unwrap_or(theme::palette().waveform_selected);
                let dt = ctx.input(|i| i.stable_dt).min(0.05);
                let visual_pos = self.drag_cable_visual_pos.get_or_insert(cursor);
                chase_cursor(visual_pos, &mut self.drag_cable_velocity, cursor, dt);
                draw_rope(
                    &rope_painter,
                    from,
                    *visual_pos,
                    color,
                    0.0,
                    1.0,
                    RopeTaper::STANDARD,
                    right_limit,
                );
                crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion);
            }
        } else if self.drag_cable_visual_pos.is_some() {
            // Drag ended: reset for the next one.
            self.drag_cable_visual_pos = None;
            self.drag_cable_velocity = egui::Vec2::ZERO;
        }
        // On the ropes' layer and after every rope, so the needle shows over cable and fill.
        for needle in &frame.needles {
            needle.paint(&rope_painter);
        }
    }
}

/// One track's Mixer row: Pan and Volume with stereo VU (and the
/// automation ring), the IN/OUT connector pair, the row as a click target and
/// a cable drop target, and the endpoint's Route/Sidechain menu. An
/// track that makes no audio (Automation, Midi) gets an empty row, so the rows stay aligned with the
/// Tracks pane; so does a Collapsed track (no mixer elements), which has no
/// endpoint either, so no rope runs from or to it (`draw_ropes` skips an
/// endpoint it has no position for). `rect` and `state` are the
/// track's row from the layout pass: an Expanded row keeps its strip at
/// its Standard place, top-aligned, so nothing moves between the two.
/// Returns the row's rect.
fn draw_mixer_row(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut crate::Track,
    (rect, state, standard_height): (egui::Rect, HeightState, f32),
    already_selected: bool,
    dragging: &mut Option<DragPayload>,
    frame: &mut MixerFrame,
) -> egui::Rect {
    // `plugged` repeats these two returns: without a connector no cable is drawn.
    if state == HeightState::Collapsed {
        return rect;
    }
    // A track that makes no audio has no strip, but still an
    // empty row so later rows stay aligned.
    if !track.kind.makes_audio() {
        ui.allocate_rect(rect, egui::Sense::hover());
        return rect;
    }
    let strip_height = standard_height.min(rect.height());
    // A receiving endpoint's needle is only the selected track's edge into it.
    let edge_idx = frame
        .selected_edges
        .iter()
        .position(|e| e.target == RouteTarget::Track(track.id));
    // The selected row is never a receiving Knob, or
    // a new cable could never start from it.
    let visual = if !already_selected && edge_idx.is_some() {
        EndpointVisual::Knob
    } else {
        EndpointVisual::Plain
    };
    let hold = frame.selected_source_hold();
    let editable = matches!(visual, EndpointVisual::Knob) && edge_idx.is_some() && hold.is_none();
    let mut endpoint_value = edge_idx
        .map(|idx| frame.selected_edges[idx].gain)
        .unwrap_or(100.0);

    // VU fill: the track's hue, brightness tracking
    // loudness; clipping is the white flicker on top.
    // Genuinely stereo -- Pan gets the left channel's
    // own reading, Gain the right's, each with its own
    // ballistics so one channel's decay never drags the
    // other's meter down with it.
    let dt = ui.input(|i| i.stable_dt);
    let held_db_l = track
        .view
        .vu_peak_hold_l
        .update(track.track.level_l_dbfs(), dt);
    let held_db_r = track
        .view
        .vu_peak_hold_r
        .update(track.track.level_r_dbfs(), dt);
    let (pan_vu_fill, pan_vu_clipping, pan_vu_t) =
        vu_fill_and_clip(held_db_l, track_color(track), metering::VU_FULL_AT_DBFS);
    let (vol_vu_fill, vol_vu_clipping, vol_vu_t) =
        vu_fill_and_clip(held_db_r, track_color(track), metering::VU_FULL_AT_DBFS);
    if pan_vu_t > 0.0 || vol_vu_t > 0.0 {
        frame.any_vu_signal = true;
    }

    // Hoisted out of the row closure for the context
    // menu.
    let mut endpoint_rect = egui::Rect::NOTHING;
    let mut endpoint_clicked = false;
    // Registered before the strip's knobs and endpoint: egui gives an overlap to the
    // widget added last, so they win their clicks (double-click reset, right-click
    // value box) and this one sees the row's empty part.
    let row_click = ui.interact(
        rect,
        egui::Id::new(("mixer_row_click", i)),
        egui::Sense::click(),
    );
    row_frame(ui, strip_height, |ui| {
        // A Reference has no output stage: its Gain and Pan are the input stage.
        let reference = track.kind.is_outside_mix();
        let [pan, gain] = if reference {
            [
                (
                    parameters::track_input_pan(track),
                    &track.track.input_pan_control,
                    crate::app_undo::KnobTarget::InputPan(track.id),
                ),
                (
                    parameters::track_input_gain(track),
                    &track.track.input_gain_control,
                    crate::app_undo::KnobTarget::InputGain(track.id),
                ),
            ]
        } else {
            [
                (
                    parameters::track_pan(track),
                    &track.track.pan_control,
                    crate::app_undo::KnobTarget::StripPan(track.id),
                ),
                (
                    parameters::track_volume(track),
                    &track.track.volume_control,
                    crate::app_undo::KnobTarget::StripVolume(track.id),
                ),
            ]
        };
        let held = frame.held_sounds.get(&track.id).map(String::as_str);
        held_scope(ui, held, PieceName::Sound(track.id), |ui| {
            for (salt, (param, control, target), vu, label) in [
                ("mixer_pan", pan, (pan_vu_fill, pan_vu_clipping), "Pan"),
                ("mixer_vol", gain, (vol_vu_fill, vol_vu_clipping), "Gain"),
            ] {
                let knob = strip_param_knob(
                    ui,
                    egui::Id::new((salt, i)),
                    &param,
                    control,
                    KnobSize::L,
                    Some(vu),
                );
                frame.knob_steps.extend(knob.step(target));
                if reference {
                    knob.response.on_hover_text(label);
                }
            }
        });

        // No cable runs from or to a Reference: its row is the two knobs.
        if reference {
            return;
        }
        let already_pulling = frame.dragging_source_id == Some(track.id);
        let gain_before = endpoint_value;
        let pair = connector_pair_ui(
            ui,
            egui::Id::new(("mixer_endpoint", i)),
            &mut endpoint_value,
            already_pulling,
            true,
            ConnectorLook {
                visual,
                plug_on_in: frame.plugged.ins.contains(&RouteTarget::Track(track.id)),
                cable_on_out: frame.plugged.outs.get(&track.id).copied(),
                held: hold.as_deref(),
            },
        );
        frame.needles.extend(pair.needle);
        let pulling_cable = pair.pulling_cable;
        endpoint_rect = pair.rect;
        endpoint_clicked = pair.clicked;
        if let (true, Some(edge)) = (editable, pair.gain_edge) {
            let source = frame.selected_source_id.unwrap();
            let target = RouteTarget::Track(track.id);
            frame.new_edge_gains.push((source, target, endpoint_value));
            frame.knob_steps.push(crate::app_undo::KnobStep {
                target: crate::app_undo::KnobTarget::EdgeGain(source, target),
                before: gain_before,
                edge,
            });
        }
        if pulling_cable {
            *dragging = Some(DragPayload::RouteConnection {
                source_track_id: track.id,
            });
            if !already_selected {
                frame.focus_track_idx = Some(i);
            }
        }
        frame.track_endpoint_positions.insert(track.id, pair.pos);
    });
    // The whole row, however tall, is the strip's click and drop target.
    let row_rect = rect;

    // The whole row is a drop target and a click
    // selects the track. Registered before the
    // connector's right-click interact: egui gives an
    // overlap to the widget added last, and ordered
    // second this catcher swallowed the connector's
    // clicks. (It is registered before the strip's knobs too, below.)
    if let Some(DragPayload::RouteConnection { source_track_id }) = &*dragging {
        let dropped_here = frame.pointer_released
            && track.kind.is_target()
            && *source_track_id != track.id
            && frame.pointer_pos.is_some_and(|p| row_rect.contains(p));
        if dropped_here && !frame.dragging_output_bus {
            frame.new_connection = Some((*source_track_id, RouteTarget::Track(track.id), 100.0));
        } else if dropped_here && track.is_input_bus() {
            // An Output Bus's OUT carries only the hardware rope, onto an Input Bus.
            frame.new_hardware_rope = Some((*source_track_id, track.id));
        } else if dropped_here {
            frame.refused_output_drop = true;
        }
    }
    if row_click.clicked() || endpoint_clicked {
        frame.click_track_idx = Some(i);
    }

    // Right-click an empty connector on another track.
    if !already_selected
        && visual == EndpointVisual::Plain
        && track.kind.is_target()
        && connector_route_menu(
            ui,
            frame,
            endpoint_rect,
            egui::Id::new(("mixer_endpoint_ctx", i)),
            RouteTarget::Track(track.id),
            "this track",
        )
    {
        frame.click_track_idx = Some(i);
    }
    row_rect
}

/// The right-click menu of an empty connector while another track is
/// selected: "Route to <label>" (full gain) or "Sidechain to <label>" (zero
/// gain) without dragging. Returns whether the connector was left-clicked
/// (registered last so it wins the click; the caller selects its row).
fn connector_route_menu(
    ui: &mut egui::Ui,
    frame: &mut MixerFrame,
    endpoint_rect: egui::Rect,
    id: egui::Id,
    target: RouteTarget,
    label: &str,
) -> bool {
    let Some(source_id) = frame.selected_source_id else {
        return false;
    };
    // An Output Bus sends no software audio: no Route or Sidechain entry.
    if frame.selected_is_output_bus {
        return false;
    }
    let response = ui.interact(endpoint_rect, id, egui::Sense::click());
    response.context_menu_until_closed(|ui| {
        // not a pill: menu entry
        if ui.button(format!("Route to {label}")).clicked() {
            frame.new_connection = Some((source_id, target, 100.0));
            ui.close();
        }
        // not a pill: menu entry
        if ui.button(format!("Sidechain to {label}")).clicked() {
            frame.new_connection = Some((source_id, target, 0.0));
            ui.close();
        }
    });
    response.clicked()
}

/// The Master strip's meter state, kept across frames.
pub(crate) struct MasterMeterState {
    /// VU ballistics for the Pan (left channel) and Gain (right channel)
    /// knobs -- see `Track::vu_peak_hold_l`'s own doc comment for why
    /// they're independent.
    vu_peak_hold_l: metering::PeakHold,
    vu_peak_hold_r: metering::PeakHold,
    /// The Master's loudness chart: its mode, history and ballistics. Not saved: every
    /// session starts on LUFS.
    chart: LoudnessChartState,
}

impl MasterMeterState {
    pub(crate) fn new() -> Self {
        Self {
            vu_peak_hold_l: metering::PeakHold::new(
                metering::VU_HOLD_SECONDS,
                metering::VU_DECAY_DB_PER_SECOND,
            ),
            vu_peak_hold_r: metering::PeakHold::new(
                metering::VU_HOLD_SECONDS,
                metering::VU_DECAY_DB_PER_SECOND,
            ),
            chart: LoudnessChartState::new(LoudnessMode::Lufs),
        }
    }

    /// Drops the VU meters' held peaks (a Stop).
    pub(crate) fn reset_vu(&mut self) {
        self.vu_peak_hold_l.reset();
        self.vu_peak_hold_r.reset();
    }
}

/// The chart's minimum height; it grows to fill the Master pane.
const MASTER_CHART_HEIGHT: f32 = 40.0;
/// How much taller the Master pane is than the MIDI and audio effects pane:
/// its inner margin (8) plus half a `ui.separator()`'s spacing (3), so
/// the inset separator line lands level with the effects pane's top
/// line, which egui draws at that pane's very top edge.
pub(crate) const MASTER_PANE_LINE_OFFSET: f32 = 8.0 + 3.0;

/// Empty floor under the Mixer's Reference rows, so they are level with the Tracks pane's: that
/// strip stands on its footer and the pane's own bottom margin, the Mixer's on Master's pane,
/// which sticks out `MASTER_PANE_LINE_OFFSET` above the effects pane's line.
fn strip_floor(style: &egui::Style) -> f32 {
    super::tracks::TRACKS_FOOTER_HEIGHT
        + f32::from(egui::Frame::central_panel(style).inner_margin.bottom)
        - MASTER_PANE_LINE_OFFSET
}

/// The Master loudness chart under the knob row, as wide as the two knobs and the connector
/// together; a click on it cycles its mode (the widget's own). Returns whether it was clicked.
#[allow(clippy::too_many_arguments)]
fn draw_master_loudness_chart(
    ui: &mut egui::Ui,
    chart: &mut LoudnessChartState,
    dt_seconds: f32,
    now: f64,
    readings: LoudnessReadings,
    references: &[ExtraSeries],
    pan_rect: egui::Rect,
    endpoint_rect: egui::Rect,
) -> bool {
    if pan_rect == egui::Rect::NOTHING || endpoint_rect == egui::Rect::NOTHING {
        return false;
    }
    let rect = master_chart_rect(ui, pan_rect, endpoint_rect);
    // One fixed color regardless of mode (per-mode colors were tried),
    // the same highlight every active widget uses.
    let color = ui.visuals().selection.bg_fill;
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new("master_chart").with("test_rect"), rect));
    loudness_chart(
        ui, rect, chart, dt_seconds, now, readings, color, references,
    )
    .clicked()
}

/// Where the chart sits: from the Pan knob's left edge to the connector's right edge, filling
/// whatever the Master pane has left under the knob row.
fn master_chart_rect(ui: &egui::Ui, pan_rect: egui::Rect, endpoint_rect: egui::Rect) -> egui::Rect {
    let width = (endpoint_rect.max.x - pan_rect.min.x).max(1.0);
    let height = ui.available_height().max(MASTER_CHART_HEIGHT);
    egui::Rect::from_min_size(
        egui::pos2(pan_rect.min.x, ui.cursor().min.y),
        egui::vec2(width, height),
    )
}
