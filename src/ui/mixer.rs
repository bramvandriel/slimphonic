//! The mixer panel: one strip per track plus Master, each with pan/volume
//! knobs and a routing endpoint, and the "rope" cables between them — 1-to-N
//! routing, drawn only for whichever track is currently selected.

use eframe::egui;

use crate::{
    metering, name_color, parameters, row_frame, theme, DragPayload, MasterChartMode, RouteEdge,
    RouteTarget, SlimphonyApp, KNOB_SIZE, ROW_GAP, ROW_HEIGHT, RULER_HEIGHT,
};

use super::tracks::track_color;
use super::widgets::{knob_ui, vu_knob_ui, KnobSize};

/// The "under automation" indicator plans/D.Automation.md section 5
/// asks for on a Volume/Pan knob currently targeted by an Automation
/// track — a plain ring just outside the knob's own circle (not
/// overlapping its ring/indicator), rather than anything fancier, per
/// that section's own "doesn't need to be fancy for v1" spec. Reuses
/// the same green `active_note` already means "this is actively
/// engaged" elsewhere (Solo's own lit state), rather than a new color.
fn draw_under_automation_ring(ui: &egui::Ui, knob_rect: egui::Rect) {
    ui.painter().circle_stroke(
        knob_rect.center(),
        knob_rect.width() / 2.0 + 2.0,
        egui::Stroke::new(1.5_f32, theme::palette().active_note),
    );
}

/// How a mixer strip's routing endpoint paints itself — its interactive
/// behavior (drag-to-adjust, cable-pull, drop target) never changes, only
/// what it looks like at rest, so the mixer reads at a glance without
/// needing to select anything:
/// - `Knob`: this strip currently receives at least one connection (from
///   anyone, not just the selected track) — shown as the usual
///   ring-and-needle knob. Its value only reflects (and is only
///   adjustable as) the *selected* track's own connection into this
///   strip — see `editable` on `routing_endpoint_ui`.
/// - `SendDot`: this is the *selected* track's own endpoint, and it
///   currently has at least one outgoing connection — a solid dot filled
///   with the sending track's own color (see `track_color`), the same
///   color as the cable(s) leaving it, so the dot and the line it
///   anchors read as one continuous thing rather than two independently-
///   colored pieces.
/// - `EmptyCircle`: nothing routes through here right now — a hollow
///   ring, an open jack waiting for a cable.
#[derive(Clone, Copy, PartialEq)]
enum EndpointVisual {
    Knob,
    SendDot,
    EmptyCircle,
}

/// A mixer strip's routing endpoint — see `EndpointVisual` for what it
/// looks like; always the same widget underneath.
///
/// `value` is this *specific connection's* gain (the selected track's
/// own edge into this strip) — meaningful, and adjustable by a small
/// drag/scroll, only while `editable` is set; otherwise the knob still
/// paints (if `visual` is `Knob`) but a drag/scroll on it does nothing,
/// since there's no one specific connection at hand to change.
///
/// Doubles as where a routing "cable" is pulled from or dropped onto: a
/// drag that stays within `CABLE_PULL_RADIUS` of the knob adjusts
/// `value` (while `editable`); drag farther and (if `allow_cable_pull`)
/// it's reinterpreted as pulling a cable out instead. `allow_cable_pull`
/// is false for Master (never a drag source) and for any endpoint
/// currently painting as `Knob` — a receiving connector is exclusively
/// its connection's gain control, never a place to *start* a new cable
/// (see the mixer's own connection-drawing rules). `already_pulling`
/// makes the cable-vs-value decision *sticky* for the rest of one
/// continuous drag — passed in by the caller, which tracks it via
/// `self.dragging` — so it can't flicker back if the pointer drifts back
/// within the radius. `send_color` only matters for `EndpointVisual::
/// SendDot` (every other variant ignores it) — the sending track's own
/// color, matching the cable(s) leaving this exact dot. Returns `(rect,
/// pulling_cable)`.
#[allow(clippy::too_many_arguments)]
fn routing_endpoint_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut f32,
    already_pulling: bool,
    allow_cable_pull: bool,
    editable: bool,
    visual: EndpointVisual,
    send_color: egui::Color32,
) -> (egui::Rect, bool) {
    const CABLE_PULL_RADIUS: f32 = 16.0;
    let size = KnobSize::S.px();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());

    let mut pulling_cable = allow_cable_pull && already_pulling;
    if response.dragged() {
        if allow_cable_pull && !pulling_cable {
            if let (Some(press), Some(cur)) =
                ui.input(|i| (i.pointer.press_origin(), i.pointer.interact_pos()))
            {
                pulling_cable = press.distance(cur) > CABLE_PULL_RADIUS;
            }
        }
        if !pulling_cable && editable {
            let delta = -response.drag_delta().y;
            *value = (*value + delta * 0.6).clamp(0.0, crate::VOLUME_MAX);
        }
    }
    if !pulling_cable && editable && response.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            *value = (*value + scroll * 0.1).clamp(0.0, crate::VOLUME_MAX);
        }
    }

    let painter = ui.painter();
    let center = rect.center();
    let radius = rect.width() / 2.0 - 1.0;
    let color = if pulling_cable || response.dragged() {
        ui.visuals().widgets.active.fg_stroke.color
    } else if response.hovered() {
        ui.visuals().widgets.hovered.fg_stroke.color
    } else {
        ui.visuals().widgets.inactive.fg_stroke.color
    };
    match visual {
        EndpointVisual::Knob => {
            painter.circle_stroke(center, radius, egui::Stroke::new(1.2_f32, color));
            let t = (*value / crate::VOLUME_MAX).clamp(0.0, 1.0);
            let start_angle = std::f32::consts::PI * 0.75;
            let sweep = std::f32::consts::PI * 1.5;
            let angle = start_angle + t * sweep;
            let dir = egui::vec2(angle.cos(), angle.sin());
            painter.line_segment(
                [center, center + dir * radius * 0.85],
                egui::Stroke::new(1.5_f32, color),
            );
        }
        EndpointVisual::SendDot => {
            // Literally `EmptyCircle`'s own stroke (same radius, same
            // 1.2px outline, same state-dependent `color`) — an unused
            // and a connected connector must look like the exact same
            // circle. The only difference is the fill: an unused one has
            // none (the background shows through), a connected one is
            // filled solid with the sending track's own color.
            painter.circle_filled(center, radius, send_color);
            painter.circle_stroke(center, radius, egui::Stroke::new(1.2_f32, color));
        }
        EndpointVisual::EmptyCircle => {
            painter.circle_stroke(center, radius, egui::Stroke::new(1.2_f32, color));
        }
    }

    (rect, pulling_cable)
}

/// The damped spring `SlimphonyApp::rope_pluck_offset`/`_velocity` relax
/// through — shared by a manually-dragged pluck and a freshly-made
/// connection's own auto-wobble (see `draw_mixer`'s handling of
/// `new_connection`) so there's one feel, not two. Underdamped (damping
/// ratio ≈0.5: `ROPE_SPRING_DAMPING / (2.0 * ROPE_SPRING_STIFFNESS.sqrt())`)
/// so it overshoots once and settles in roughly half a second — chosen to
/// match the plan's own spec for the connect-time wobble
/// (`plans/C.AudioQual.md`, "Animation of routing lines").
const ROPE_SPRING_STIFFNESS: f32 = 256.0;
const ROPE_SPRING_DAMPING: f32 = 16.0;
/// Initial sideways displacement a freshly-made connection's rope starts
/// its auto-wobble from — well inside the manual pluck's own `-70.0..90.0`
/// clamp range, so it reads as "plucked a bit", not "yanked to the limit".
const ROPE_CONNECT_WOBBLE_OFFSET: f32 = 30.0;

/// The in-progress cable's own 2D chase spring (`SlimphonyApp::
/// drag_cable_visual_pos`/`_velocity`) while a new connection is being
/// dragged out — critically damped (`damping = 2 * sqrt(stiffness)`, no
/// overshoot/wobble) so it reads as "stretching to keep up with the
/// cursor" rather than "plucked". Reported directly as lagging behind
/// the cursor noticeably at normal drag speed — raised sharply (was
/// 90.0/14.0, itself under-damped for that stiffness) so the catch-up
/// is barely perceptible instead of a visible trailing distance.
const DRAG_CABLE_STIFFNESS: f32 = 900.0;
const DRAG_CABLE_DAMPING: f32 = 60.0;

/// The four control points of a routing "cable"'s sagging curve between
/// two endpoints — shared by `draw_rope` (rendering) and
/// `point_near_rope` (right-click hit-testing) so both always agree on
/// exactly the same shape.
///
/// The sag is stylized rather than physical: instead of hanging straight
/// down under gravity, it bulges sideways — positive pulls the belly to
/// the right, matching the "gravity pulls it to the right" brief
/// literally rather than simulating real gravity. `pluck_offset` (an
/// extra, animated sideways displacement driven by `SlimphonyApp`'s
/// spring state) adds on top of that static sag so grabbing the rope
/// visibly deforms it.
fn rope_bezier(from: egui::Pos2, to: egui::Pos2, pluck_offset: f32) -> [egui::Pos2; 4] {
    let span = to.y - from.y;
    let static_sag = (span.abs() * 0.28).clamp(14.0, 50.0);
    let belly_x = (from.x + to.x) * 0.5 + static_sag + pluck_offset;
    let belly_y = (from.y + to.y) * 0.5;
    let belly = egui::pos2(belly_x, belly_y);
    // Control points pull the curve toward the belly near its middle
    // while staying anchored (no sideways pull) at the ends, so the rope
    // reads as slack in the middle, taut at the endpoints.
    let c1 = egui::pos2(from.x + (belly.x - from.x) * 0.6, from.y + span * 0.33);
    let c2 = egui::pos2(to.x + (belly.x - to.x) * 0.6, from.y + span * 0.67);
    [from, c1, c2, to]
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

/// Whether `pos` (a click position) is close enough to the rope drawn
/// between `from` and `to` to count as clicking the rope itself — used
/// for right-click-to-remove. Samples the same curve `draw_rope` renders
/// and checks distance to the nearest sampled segment.
fn point_near_rope(pos: egui::Pos2, from: egui::Pos2, to: egui::Pos2, pluck_offset: f32) -> bool {
    const HIT_THRESHOLD: f32 = 8.0;
    let points = sample_cubic_bezier(rope_bezier(from, to, pluck_offset), 24);
    points
        .windows(2)
        .any(|w| distance_point_to_segment(pos, w[0], w[1]) <= HIT_THRESHOLD)
}

/// Builds a tapered "ribbon" mesh along a cubic Bezier — thick at `pts[0]`
/// (`from`, the source end), narrowing to a single pixel right at
/// `pts[3]` (`to`, the receiving connector) — so the cable itself reads
/// as a stretched arrowhead pointing at whatever it feeds. `egui`'s own
/// `Stroke` is always a constant width along a shape, so this walks the
/// same sampled points `point_near_rope`'s hit-testing already uses
/// (`sample_cubic_bezier`), offsetting each one left/right of the curve's
/// local tangent by half of however wide the ribbon should be at that
/// point, and fills the resulting strip as a plain triangle mesh — the
/// standard technique for a variable-width stroke, and well within what
/// `egui::epaint::Mesh` is for (it doesn't require convexity the way
/// `Shape::convex_polygon` would, which a sagging, tapering ribbon isn't
/// guaranteed to have).
fn tapered_ribbon_mesh(pts: [egui::Pos2; 4], color: egui::Color32) -> egui::epaint::Mesh {
    const SEGMENTS: usize = 24;
    const START_WIDTH: f32 = 3.0;
    const END_WIDTH: f32 = 2.0; // a subtle taper, not a sharp point, at the receiving connector

    let samples = sample_cubic_bezier(pts, SEGMENTS);
    let n = samples.len();
    let mut mesh = egui::epaint::Mesh::default();
    for (i, &p) in samples.iter().enumerate() {
        let t = i as f32 / (n - 1) as f32;
        // Central difference for the tangent (forward/backward at the
        // very ends, where there's only one neighbor) — plenty smooth at
        // this sampling density without needing the curve's analytic
        // derivative.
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
        let half_width = (START_WIDTH + (END_WIDTH - START_WIDTH) * t) * 0.5;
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

/// Draws a "cable" between two routing endpoints on an unclipped
/// foreground layer (so it can cross the mixer's ScrollArea boundary and
/// bulge past the panel's own edge), and returns the screen position of
/// its belly (the point a click-and-drag "pluck" handle should sit at).
/// Rendered as a tapered ribbon (`tapered_ribbon_mesh`) along the same
/// cubic Bezier curve the rope has always sagged along — an earlier
/// version added a small per-segment sine wobble on top of that curve for
/// a "hand-drawn" look, but it read as jittery rather than rope-like, so
/// the curve itself is left clean.
fn draw_rope(
    painter: &egui::Painter,
    from: egui::Pos2,
    to: egui::Pos2,
    color: egui::Color32,
    pluck_offset: f32,
) -> egui::Pos2 {
    let pts = rope_bezier(from, to, pluck_offset);
    painter.add(egui::Shape::mesh(tapered_ribbon_mesh(pts, color)));

    // A small "plug" nub at the receiving end so the rope reads as
    // plugged into the knob rather than just stopping near it — small
    // enough not to cover the knob's own ring/needle underneath. The
    // sending end (`from`) doesn't get one: it's always a `SendDot`
    // (see `EndpointVisual`), already a filled disc in the track's own
    // color, so a second white dot on top of it just poked a stray hole
    // in the middle rather than adding anything.
    painter.circle_filled(to, KNOB_SIZE * 0.12, egui::Color32::WHITE);

    let span = to.y - from.y;
    let static_sag = (span.abs() * 0.28).clamp(14.0, 50.0);
    egui::pos2(
        (from.x + to.x) * 0.5 + static_sag + pluck_offset,
        (from.y + to.y) * 0.5,
    )
}

impl SlimphonyApp {
    pub(crate) fn draw_mixer(&mut self, ctx: &egui::Context) {
        // Whether any VU meter still has something to show/animate this
        // frame — checked as each one's drawn below, and used at the end
        // to decide whether a continuous repaint is even worth asking
        // for. Once the transport's stopped and every meter has decayed
        // to fully dark, there's nothing left to animate, so this stops
        // requesting repaints — no continuous redraw burning CPU/GPU for
        // a mixer that's just sitting there silent.
        let mut any_vu_signal = self.playing;
        // Every track id currently targeted by at least one Automation
        // track's own "connect" — computed once here (can't borrow
        // `self.tracks` immutably from inside the per-row loop below,
        // which already holds `self.tracks.iter_mut()`) and used to draw
        // the "under automation" ring plans/D.Automation.md section 5
        // asks for: "the user needs to be able to tell 'why is this knob
        // moving on its own'". Shown whenever a target is connected at
        // all, not just while an automation clip is actively covering
        // the current playhead position — simpler, and still answers
        // the same question even while paused or between clips.
        let automated_volume_tracks: std::collections::HashSet<u64> = self
            .tracks
            .iter()
            .filter(|t| t.kind == crate::TrackKind::Automation)
            .filter_map(|t| match t.automation_target {
                Some(parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::TrackStrip(id),
                    0,
                )) => Some(id),
                _ => None,
            })
            .collect();
        let automated_pan_tracks: std::collections::HashSet<u64> = self
            .tracks
            .iter()
            .filter(|t| t.kind == crate::TrackKind::Automation)
            .filter_map(|t| match t.automation_target {
                Some(parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::TrackStrip(id),
                    1,
                )) => Some(id),
                _ => None,
            })
            .collect();
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
        let side_panel_frame =
            egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::same(8.0));

        // Filled in while drawing the panel below: every track's own
        // routing endpoint position, by id, plus Master's — the
        // rope-drawing pass right after the panel needs both, in screen
        // space, and can't be done from inside the panel closure since it
        // has to paint on an unclipped layer that extends past the panel.
        let mut track_endpoint_positions: std::collections::HashMap<u64, egui::Pos2> =
            std::collections::HashMap::new();
        let mut master_endpoint_pos: Option<egui::Pos2> = None;
        // Which track (if any) is currently having a cable pulled out
        // of its own endpoint — checked against every track's widget so
        // exactly one can claim `already_pulling`, and read back
        // afterward to draw the live, cursor-following cable.
        let dragging_source_id = match &self.dragging {
            Some(DragPayload::RouteConnection { source_track_id }) => Some(*source_track_id),
            _ => None,
        };
        // The selected (non-Master) track's own outgoing edges,
        // snapshotted once ahead of the per-row loop below so each row's
        // endpoint can look up (and, via `new_edge_gains`, write back) its
        // own specific connection's gain without a second borrow of
        // `self.tracks` while that loop already holds one.
        let selected_source_id = if self.master_selected {
            None
        } else {
            self.selected_track
                .and_then(|idx| self.tracks.get(idx))
                .map(|c| c.id)
        };
        let selected_edges: Vec<RouteEdge> = if self.master_selected {
            Vec::new()
        } else {
            self.selected_track
                .and_then(|idx| self.tracks.get(idx))
                .map(|c| c.route_targets.clone())
                .unwrap_or_default()
        };
        // Applied after the panel closes: a connection add (drag a cable
        // out and drop it), removal (right-click on an existing rope), an
        // edited connection gain, or a plain click activating a track.
        // The `f32` is the new edge's own starting gain — `100.0` for an
        // ordinary drag-and-drop or "Route to this track" connection,
        // `0.0` for "Sidechain to this track" (the empty-connector
        // context menu's own second option): a zero-gain route
        // contributes no audible signal at all, which is exactly what a
        // track feeding a sidechain-style detector through the routing
        // graph rather than the audible mix looks like — the rope
        // itself then dims to signal this (see `draw_rope`'s own call
        // site).
        let mut new_connection: Option<(u64, RouteTarget, f32)> = None;
        let mut removed_connection: Option<(u64, RouteTarget)> = None;
        // A `Vec`, not a single slot: a track row's own edit and
        // Master's can both happen in the same frame (each is
        // unconditionally re-asserted whenever editable, not just when
        // actually changed), and sharing one slot let Master's silently
        // clobber a track row's write every single frame.
        let mut new_edge_gains: Vec<(u64, RouteTarget, f32)> = Vec::new();
        let mut select_track_idx: Option<usize> = None;
        let mut select_master = false;
        // A right-click this frame, and where — checked against every
        // rope actually drawn (the selected track's own) once the
        // panel closes.
        let secondary_click_pos = ctx.input(|i| {
            if i.pointer.button_clicked(egui::PointerButton::Secondary) {
                i.pointer.interact_pos()
            } else {
                None
            }
        });

        let mixer_panel_response = egui::SidePanel::right("mixer")
            .resizable(false)
            .exact_width(140.0)
            .frame(side_panel_frame)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.strong("Mixer");
                ui.separator();

                // Master gets its own fixed box below the scrolling
                // tracks — not part of the Filters & Effects panel,
                // and not scrolling with the rest since it isn't a
                // track — but otherwise laid out exactly like every
                // other row, no separate bordered frame of its own. Room
                // for the pan/vol/endpoint row, plus the loudness chart
                // (`MASTER_CHART_HEIGHT`) below it.
                const MASTER_BOX_HEIGHT: f32 = ROW_HEIGHT + 30.0 + MASTER_CHART_HEIGHT + 6.0;
                let scroll_height = (ui.available_height() - MASTER_BOX_HEIGHT).max(0.0);

                egui::ScrollArea::vertical()
                    .id_salt("mixer_scroll")
                    .max_height(scroll_height)
                    .vertical_scroll_offset(self.tracks_scroll_y)
                    .show(ui, |ui| {
                        // Explicit, tight, and identical to the Tracks
                        // pane's own — see `ROW_GAP`'s own doc comment.
                        ui.spacing_mut().item_spacing.y = ROW_GAP;

                        // Spacer matching the ruler's height, via the same
                        // `row_frame` wrapper the ruler itself uses, so row
                        // 0 here lines up exactly with row 0 in the
                        // track list — not just "the same height" but
                        // the same layout call, so they can't drift.
                        row_frame(ui, RULER_HEIGHT, |ui| {
                            ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), RULER_HEIGHT),
                                egui::Sense::hover(),
                            );
                        });

                        for (i, track) in self.tracks.iter_mut().enumerate() {
                            // An Automation track has no audio signal of
                            // its own — no pan/volume, no routing
                            // endpoint, no mixer strip at all (per the
                            // user's own spec). Still draws an empty row
                            // of the same height, though, rather than
                            // just skipping it outright — otherwise every
                            // track after the first automation one would
                            // drift out of alignment with its own row in
                            // the Tracks pane, which draws a real row for
                            // every track kind including this one.
                            if track.kind == crate::TrackKind::Automation {
                                row_frame(ui, ROW_HEIGHT, |_ui| {});
                                continue;
                            }
                            let already_selected =
                                self.selected_track == Some(i) && !self.master_selected;
                            let is_selected_sender =
                                already_selected && !track.route_targets.is_empty();
                            // A receiving endpoint's visual, value, and
                            // editability all reflect the *selected*
                            // track's own edge into this one, and nothing
                            // else — matching the fact that the only
                            // ropes ever drawn are the selected track's
                            // own outgoing cables (see the rope-painting
                            // pass below). A track someone *else* routes
                            // into, with no rope currently visible to it,
                            // reads as an empty connector rather than a
                            // gain knob for a connection this view isn't
                            // showing.
                            let edge_idx = selected_edges
                                .iter()
                                .position(|e| e.target == RouteTarget::Track(track.id));
                            // The selected track's own row is *never*
                            // shown as a receiving Knob, even if it
                            // (invalidly) had an edge into itself —
                            // otherwise there'd be no way left to ever
                            // start a *new* cable out of it (a receiving
                            // Knob never allows a cable pull — see
                            // `allow_cable_pull` below).
                            let visual = if !already_selected && edge_idx.is_some() {
                                EndpointVisual::Knob
                            } else if is_selected_sender {
                                EndpointVisual::SendDot
                            } else {
                                EndpointVisual::EmptyCircle
                            };
                            let editable =
                                matches!(visual, EndpointVisual::Knob) && edge_idx.is_some();
                            let mut endpoint_value = edge_idx
                                .map(|idx| selected_edges[idx].gain)
                                .unwrap_or(100.0);
                            // Never a valid place to *start* a new cable
                            // while it's showing someone's incoming
                            // connection — that gesture is exclusively
                            // this connection's own gain control there.
                            let allow_cable_pull = !matches!(visual, EndpointVisual::Knob);

                            // VU-meter-style fill for this row's volume
                            // knob: the track's own color, stable hue,
                            // brightness alone tracking loudness — fading
                            // to black by -20dBFS — see `metering::VU_*`.
                            // Never swapped out for a different color:
                            // clipping is signaled by the separate white
                            // flicker overlay `vu_knob_ui` paints on top,
                            // not by changing this base fill.
                            let dt = ui.input(|i| i.stable_dt);
                            let vu_db = track.track.level_dbfs();
                            let held_db = track.vu_peak_hold.update(vu_db, dt);
                            let vu_t = metering::vu_fraction(
                                held_db,
                                metering::VU_DARK_AT_DBFS,
                                metering::VU_FULL_AT_DBFS,
                            );
                            // `scale_lightness` at `t=0.0` alone still
                            // leaves a barely-visible tint (see `metering::
                            // VU_SILENT_AT_DBFS`'s own doc comment) — snap
                            // all the way to literal black once the level
                            // is genuinely silent, not just quiet.
                            let vu_fill = if held_db <= metering::VU_SILENT_AT_DBFS {
                                egui::Color32::BLACK
                            } else {
                                name_color::scale_lightness(track_color(track), vu_t)
                            };
                            // `>=`, not `>`: Master's own reading is hard-
                            // clipped and can only ever reach exactly
                            // `VU_FULL_AT_DBFS` at most, never exceed it
                            // (see `master_vu_clipping` below) — a
                            // track row can go either way, but using
                            // the same `>=` here keeps both rows'
                            // clipping threshold consistent.
                            let vu_clipping = held_db >= metering::VU_FULL_AT_DBFS;
                            if vu_t > 0.0 {
                                any_vu_signal = true;
                            }

                            // Hoisted out of `row_frame`'s own closure
                            // below (same "declare before, assign
                            // inside" pattern Master's own row uses for
                            // `master_endpoint_rect` and friends) so the
                            // empty-connector context menu just after it
                            // can attach to this exact rect.
                            let mut endpoint_rect = egui::Rect::NOTHING;
                            let row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                                // Both knobs now read/write through
                                // `parameters::Parameter` rather than a
                                // separate `Track`-owned `f32` field — see
                                // that module's own doc comment.
                                // `knob_ui`/`vu_knob_ui` still need a
                                // plain `&mut f32` lvalue to drag/scroll/
                                // type into (egui's immediate-mode
                                // widgets always do), so each one gets a
                                // local copy of the `Parameter`'s current
                                // value and writes it straight back
                                // through the `Parameter` only if the
                                // widget's own response says it actually
                                // changed this frame.
                                let pan_param = parameters::track_pan(track);
                                let mut pan_value = pan_param.get();
                                let pan_response = knob_ui(
                                    ui,
                                    egui::Id::new(("mixer_pan", i)),
                                    &mut pan_value,
                                    pan_param.min,
                                    pan_param.max,
                                    KnobSize::L,
                                    pan_param.default,
                                    pan_param.format,
                                );
                                if pan_response.changed() {
                                    parameters::record_resolved_touch(
                                        pan_param.id,
                                        pan_param.display_name.clone(),
                                    );
                                    pan_param.set(pan_value);
                                }
                                // A manual drag wins over automation for
                                // as long as it lasts — see
                                // `TrackHandle::pan_user_controlled`'s own
                                // doc comment (plans/D.Automation.md
                                // section 2).
                                if pan_response.drag_started() {
                                    track.track.set_pan_user_controlled(true);
                                } else if pan_response.drag_stopped() {
                                    track.track.set_pan_user_controlled(false);
                                }
                                if automated_pan_tracks.contains(&track.id) {
                                    draw_under_automation_ring(ui, pan_response.rect);
                                }
                                let volume_param = parameters::track_volume(track);
                                let mut volume_value = volume_param.get();
                                let volume_response = vu_knob_ui(
                                    ui,
                                    egui::Id::new(("mixer_vol", i)),
                                    &mut volume_value,
                                    volume_param.min,
                                    volume_param.max,
                                    KnobSize::L,
                                    volume_param.default,
                                    volume_param.format,
                                    Some(vu_fill),
                                    vu_clipping,
                                );
                                if volume_response.changed() {
                                    parameters::record_resolved_touch(
                                        volume_param.id,
                                        volume_param.display_name.clone(),
                                    );
                                    volume_param.set(volume_value);
                                }
                                if volume_response.drag_started() {
                                    track.track.set_volume_user_controlled(true);
                                } else if volume_response.drag_stopped() {
                                    track.track.set_volume_user_controlled(false);
                                }
                                if automated_volume_tracks.contains(&track.id) {
                                    draw_under_automation_ring(ui, volume_response.rect);
                                }

                                let already_pulling = dragging_source_id == Some(track.id);
                                let pulling_cable;
                                (endpoint_rect, pulling_cable) = routing_endpoint_ui(
                                    ui,
                                    egui::Id::new(("mixer_endpoint", i)),
                                    &mut endpoint_value,
                                    already_pulling,
                                    allow_cable_pull,
                                    editable,
                                    visual,
                                    track_color(track),
                                );
                                if pulling_cable {
                                    self.dragging = Some(DragPayload::RouteConnection {
                                        source_track_id: track.id,
                                    });
                                    if !already_selected {
                                        select_track_idx = Some(i);
                                    }
                                }
                                track_endpoint_positions.insert(track.id, endpoint_rect.center());
                            });
                            if editable {
                                new_edge_gains.push((
                                    selected_source_id.unwrap(),
                                    RouteTarget::Track(track.id),
                                    endpoint_value,
                                ));
                            }

                            // Any track is a valid drop target now —
                            // hit-tested against the *whole row*, not
                            // just the small knob (easy to miss with a
                            // real mouse release), same as effects
                            // already drop anywhere on a track's row
                            // rather than needing a precise slot. A plain
                            // click anywhere in the row (not a drag)
                            // activates the track, same idea.
                            //
                            // Registered *before* the connector's own
                            // right-click-to-connect interact just below
                            // — egui resolves an overlapping pointer
                            // position to whichever widget was added
                            // last, so this whole-row catcher has to go
                            // first, or it silently wins every click
                            // inside its much bigger rect (including
                            // ones landing on the small connector nested
                            // within it) and the connector's own
                            // `secondary_clicked()` never sees them —
                            // confirmed via a standalone egui repro: with
                            // this block ordered second, its own widget
                            // shadowed the connector's, and no amount of
                            // clicking precisely on the connector ever
                            // opened its context menu.
                            if let Some(DragPayload::RouteConnection { source_track_id }) =
                                &self.dragging
                            {
                                if pointer_released && *source_track_id != track.id {
                                    if let Some(pos) = pointer_pos {
                                        if row_rect.contains(pos) {
                                            new_connection = Some((
                                                *source_track_id,
                                                RouteTarget::Track(track.id),
                                                100.0,
                                            ));
                                        }
                                    }
                                }
                            }
                            if ui
                                .interact(
                                    row_rect,
                                    egui::Id::new(("mixer_row_click", i)),
                                    egui::Sense::click(),
                                )
                                .clicked()
                            {
                                select_track_idx = Some(i);
                            }

                            // Right-click an *empty* connector on a
                            // *different* (not-currently-selected) track
                            // to create a connection without dragging —
                            // same underlying `new_connection` mechanism
                            // a drag-and-drop uses, just with a menu
                            // offering either a full-gain "Route" or a
                            // zero-gain "Sidechain" connection (see
                            // `new_connection`'s own doc comment on why
                            // zero gain is what "sidechain" means here).
                            // Gated on `selected_source_id` being real —
                            // `None` exactly when Master is selected (or
                            // nothing is), and Master must never gain an
                            // outgoing cable.
                            if !already_selected && matches!(visual, EndpointVisual::EmptyCircle) {
                                if let Some(source_id) = selected_source_id {
                                    ui.interact(
                                        endpoint_rect,
                                        egui::Id::new(("mixer_endpoint_ctx", i)),
                                        egui::Sense::click(),
                                    )
                                    .context_menu(|ui| {
                                        if ui.button("Route to this track").clicked() {
                                            new_connection = Some((
                                                source_id,
                                                RouteTarget::Track(track.id),
                                                100.0,
                                            ));
                                            ui.close_menu();
                                        }
                                        if ui.button("Sidechain to this track").clicked() {
                                            new_connection = Some((
                                                source_id,
                                                RouteTarget::Track(track.id),
                                                0.0,
                                            ));
                                            ui.close_menu();
                                        }
                                    });
                                }
                            }
                        }
                    });

                ui.separator();
                // Top of the whole Master box (label, knob row, and the
                // loudness chart below) — captured here so the click
                // check below (`master_box_rect`) can cover the entire
                // section, not just the narrow knob row, per the user's
                // own report: clicking the surrounding grey background
                // (the label line, the chart, the padding around either)
                // used to do nothing.
                let master_box_top = ui.cursor().top();
                // "Master" sits on its own line above the knob row — not
                // inline to their left — so the knobs themselves still
                // line up on the same x positions as every track row's
                // pan/vol/endpoint above. Also clickable in its own
                // right (`Sense::click()`, checked alongside the row's
                // own click below) — a regular track's own name is
                // always a clickable selector, and clicking this label
                // is the natural first thing to try to select Master.
                let master_label_response =
                    ui.add(egui::Label::new("Master").sense(egui::Sense::click()));
                // Same VU-fill idea as each track row, but Master has
                // no name to derive a hue from — its own fixed accent
                // color instead, same fallback already used elsewhere in
                // this file for "no specific track" cases.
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
                let master_held_db = self.master_vu_peak_hold.update(master_db, master_dt);
                let master_vu_t = metering::vu_fraction(
                    master_held_db,
                    metering::VU_DARK_AT_DBFS,
                    metering::VU_FULL_AT_DBFS,
                );
                // See the per-track VU fill above for why silence gets a
                // literal black instead of just `scale_lightness(.., 0.0)`.
                let master_vu_fill = if master_held_db <= metering::VU_SILENT_AT_DBFS {
                    egui::Color32::BLACK
                } else {
                    name_color::scale_lightness(theme::palette().waveform_selected, master_vu_t)
                };
                // `>=`, not `>`: Master's own reading is taken after the
                // final hard clip (`AudioEngine::master_level_dbfs`'s own
                // doc comment), so it can only ever reach exactly
                // `VU_FULL_AT_DBFS` at most, never strictly exceed it —
                // with a strict `>` here, Master could clip its actual
                // output all day and this would never once fire.
                let master_vu_clipping = master_held_db >= metering::VU_FULL_AT_DBFS;
                if master_vu_t > 0.0 {
                    any_vu_signal = true;
                }

                let mut master_pan_rect = egui::Rect::NOTHING;
                let mut master_vol_rect = egui::Rect::NOTHING;
                let mut master_endpoint_rect = egui::Rect::NOTHING;
                let master_row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                    master_pan_rect = knob_ui(
                        ui,
                        egui::Id::new("master_pan"),
                        &mut self.master_pan,
                        0.0,
                        100.0,
                        KnobSize::L,
                        crate::DEFAULT_PAN,
                        crate::ui::HOST_PERCENT_FORMAT,
                    )
                    .rect;
                    master_vol_rect = vu_knob_ui(
                        ui,
                        egui::Id::new("master_vol"),
                        &mut self.master_volume,
                        0.0,
                        crate::VOLUME_MAX,
                        KnobSize::L,
                        crate::DEFAULT_VOLUME,
                        crate::ui::HOST_PERCENT_FORMAT,
                        Some(master_vu_fill),
                        master_vu_clipping,
                    )
                    .rect;

                    // Master is always a valid destination, never a drag
                    // source (nothing routes further downstream of it) —
                    // so it's either the receiving knob (showing the
                    // selected track's own edge into it, same as any
                    // other strip) or an empty circle, never the
                    // selected-sender dot.
                    let edge_idx = selected_edges
                        .iter()
                        .position(|e| e.target == RouteTarget::Master);
                    let master_visual = if edge_idx.is_some() {
                        EndpointVisual::Knob
                    } else {
                        EndpointVisual::EmptyCircle
                    };
                    let editable =
                        matches!(master_visual, EndpointVisual::Knob) && edge_idx.is_some();
                    let mut endpoint_value = edge_idx
                        .map(|idx| selected_edges[idx].gain)
                        .unwrap_or(100.0);
                    // `master_visual` is never `SendDot` (see the comment
                    // above), so `send_color` is unused here — Master
                    // never acts as a drag source, only ever a
                    // destination.
                    let (endpoint_rect, _) = routing_endpoint_ui(
                        ui,
                        egui::Id::new("master_endpoint"),
                        &mut endpoint_value,
                        false,
                        false,
                        editable,
                        master_visual,
                        egui::Color32::WHITE,
                    );
                    master_endpoint_pos = Some(endpoint_rect.center());
                    master_endpoint_rect = endpoint_rect;
                    if editable {
                        new_edge_gains.push((
                            selected_source_id.unwrap(),
                            RouteTarget::Master,
                            endpoint_value,
                        ));
                    }
                });
                let chart_readings = MasterChartReadings {
                    lufs: master_lufs,
                    db: master_db,
                    dba: master_dba,
                };
                let chart_time = ui.input(|i| i.time);
                draw_master_loudness_chart(
                    ui,
                    &mut self.master_chart_mode,
                    &mut self.master_chart_history,
                    &mut self.master_chart_reading_hold,
                    master_dt,
                    chart_time,
                    chart_readings,
                    master_pan_rect,
                    master_vol_rect,
                    master_endpoint_rect,
                );
                // Hit-tested against the whole Master row, not just the
                // small knob — same reasoning as a track row above.
                if let Some(DragPayload::RouteConnection { source_track_id }) = &self.dragging {
                    if pointer_released {
                        if let Some(pos) = pointer_pos {
                            if master_row_rect.contains(pos) {
                                new_connection =
                                    Some((*source_track_id, RouteTarget::Master, 100.0));
                            }
                        }
                    }
                }
                // The full Master box — label line, knob row, and the
                // loudness chart below, edge to edge across the panel's
                // own width (not just `master_row_rect`'s narrower knob
                // area) — so clicking anywhere in it, including the
                // surrounding grey background and the chart itself,
                // selects Master. Layered on top of the knobs/chart
                // already drawn above the same way `master_row_rect`'s
                // own interact already was — an overlapping `Sense::
                // click()` check here doesn't steal their own drag/click
                // handling, it just adds this one on top.
                let master_box_rect = egui::Rect::from_min_max(
                    egui::pos2(ui.max_rect().left(), master_box_top),
                    egui::pos2(ui.max_rect().right(), ui.cursor().top()),
                );
                if master_label_response.clicked()
                    || ui
                        .interact(
                            master_box_rect,
                            egui::Id::new("mixer_master_click"),
                            egui::Sense::click(),
                        )
                        .clicked()
                {
                    select_master = true;
                }
            });

        // A click anywhere in the Mixer "unloads" whatever clip the
        // Tracks pane had loaded into the cursor (see the doc comment on
        // `loaded_clip` itself) — touching the mixer is one of the
        // explicit examples the user gave for where that should happen.
        if mixer_panel_response.response.contains_pointer() && ctx.input(|i| i.pointer.any_click())
        {
            self.loaded_clip = None;
        }

        if select_master {
            self.master_selected = true;
            self.selected_track = None;
        } else if let Some(idx) = select_track_idx {
            self.select_track(idx);
        }

        if let Some((source_id, target, gain)) = new_connection {
            if let Some(track) = self.tracks.iter_mut().find(|c| c.id == source_id) {
                if !track.route_targets.iter().any(|e| e.target == target) {
                    track.route_targets.push(RouteEdge { target, gain });
                    // Freshly plugged in — hand this rope the same spring
                    // state a manual pluck uses (see the relax step
                    // below), pre-loaded with a sideways displacement
                    // instead of one dragged in by hand, so it wobbles
                    // and settles on its own rather than appearing
                    // already at rest. Only one rope's spring state is
                    // ever tracked at a time (`rope_pluck_key`'s own doc
                    // comment) — this simply claims that slot the same
                    // way grabbing a rope's handle does.
                    self.rope_pluck_key = Some((source_id, target));
                    self.rope_pluck_offset = ROPE_CONNECT_WOBBLE_OFFSET;
                    self.rope_pluck_velocity = 0.0;
                }
            }
            ctx.request_repaint();
        }
        for (source_id, target, gain) in new_edge_gains {
            if let Some(track) = self.tracks.iter_mut().find(|c| c.id == source_id) {
                if let Some(edge) = track.route_targets.iter_mut().find(|e| e.target == target) {
                    edge.gain = gain;
                }
            }
        }

        // Routing ropes: only ever shown while a real track (not
        // Master) is selected, per the brief — everything stays hidden
        // otherwise, except the live cable currently being pulled (drawn
        // regardless of selection, since you're actively dragging it).
        // Drawn on an unclipped foreground layer since a rope has to
        // cross the mixer ScrollArea's clip boundary and can bulge past
        // the panel's own right edge.
        let rope_painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("mixer_ropes"),
        ));
        let selected = self
            .selected_track
            .filter(|_| !self.master_selected)
            .and_then(|idx| self.tracks.get(idx));
        let mut any_rope_drawn = false;
        if let Some(track) = selected {
            let source_id = track.id;
            let base_color = track_color(track);
            if let Some(&from) = track_endpoint_positions.get(&source_id) {
                for edge in track.route_targets.clone() {
                    let target = edge.target;
                    let to = match target {
                        RouteTarget::Master => master_endpoint_pos,
                        RouteTarget::Track(id) => track_endpoint_positions.get(&id).copied(),
                    };
                    let Some(to) = to else { continue };
                    any_rope_drawn = true;
                    let key = (source_id, target);
                    let is_plucked_rope = self.rope_pluck_key == Some(key);
                    let pluck_offset = if is_plucked_rope {
                        self.rope_pluck_offset
                    } else {
                        0.0
                    };
                    // Dimmed to 30% brightness while this edge's own
                    // receiving knob is pulled to zero — a zero-gain
                    // connection contributes no audible signal at all
                    // (see `RouteEdge::gain`'s own doc comment), so in
                    // practice that's what a track's feeding a sidechain-
                    // style detector through a route rather than the
                    // audible mix looks like: dimming the rope reads as
                    // "this cable is carrying signal but you won't hear
                    // it," rather than looking identical to a normal,
                    // fully-audible connection. Snaps straight back to
                    // the sending track's own full color the moment the
                    // knob is raised above zero again.
                    let color = if edge.gain <= 0.001 {
                        base_color.gamma_multiply(0.3)
                    } else {
                        base_color
                    };
                    let belly = draw_rope(&rope_painter, from, to, color, pluck_offset);

                    if let Some(pos) = secondary_click_pos {
                        if point_near_rope(pos, from, to, pluck_offset) {
                            removed_connection = Some(key);
                        }
                    }

                    // An invisible drag handle at the rope's belly so it
                    // can be "plucked" — dragging it live-deforms the sag
                    // sideways; letting go hands off to the spring
                    // relaxation below. Only one rope's spring state is
                    // ever tracked at a time (`rope_pluck_key` says
                    // which); every other rope just draws flat.
                    let handle_size = 22.0;
                    let handle_rect =
                        egui::Rect::from_center_size(belly, egui::vec2(handle_size, handle_size));
                    let pluck_id = egui::Id::new(("rope_pluck_handle", source_id, target));
                    egui::Area::new(pluck_id)
                        .fixed_pos(handle_rect.min)
                        .order(egui::Order::Foreground)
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
                                ctx.request_repaint();
                            } else if is_plucked_rope
                                && (self.rope_pluck_offset.abs() > 0.02
                                    || self.rope_pluck_velocity.abs() > 0.02)
                            {
                                // Damped spring relaxing the pluck back to
                                // rest — stiff enough to feel taut,
                                // underdamped enough to overshoot once or
                                // twice like a plucked string.
                                let dt = ui.input(|i| i.stable_dt).min(0.05);
                                let accel = -ROPE_SPRING_STIFFNESS * self.rope_pluck_offset
                                    - ROPE_SPRING_DAMPING * self.rope_pluck_velocity;
                                self.rope_pluck_velocity += accel * dt;
                                self.rope_pluck_offset += self.rope_pluck_velocity * dt;
                                ctx.request_repaint();
                            } else if is_plucked_rope {
                                self.rope_pluck_offset = 0.0;
                                self.rope_pluck_velocity = 0.0;
                                self.rope_pluck_key = None;
                            }
                        });
                }
            }
        }
        if !any_rope_drawn && self.rope_pluck_key.is_some() {
            // Nothing to pluck any more (selection changed, or the
            // plucked connection was just removed) — snap the spring
            // state back to rest so it doesn't jump when a rope appears
            // again later.
            self.rope_pluck_key = None;
            self.rope_pluck_offset = 0.0;
            self.rope_pluck_velocity = 0.0;
        }

        // The live cable actually being pulled — its own endpoint eased
        // toward the cursor by a light chase spring (`drag_cable_visual_
        // pos`/`_velocity`, `DRAG_CABLE_*`) rather than drawn straight to
        // it, so a fast mouse move visibly stretches the cable before it
        // catches back up — cheap (a couple of floats' worth of spring
        // math, no allocation) and entirely a display concern: it never
        // touches `self.dragging`/`new_connection` themselves, so it
        // can't delay or otherwise affect the actual routing drop this
        // drag ends in.
        if let Some(source_id) = dragging_source_id {
            if let (Some(&from), Some(cursor)) =
                (track_endpoint_positions.get(&source_id), pointer_pos)
            {
                let color = self
                    .tracks
                    .iter()
                    .find(|c| c.id == source_id)
                    .map(track_color)
                    .unwrap_or(theme::palette().waveform_selected);
                let dt = ctx.input(|i| i.stable_dt).min(0.05);
                let visual_pos = self.drag_cable_visual_pos.get_or_insert(cursor);
                let accel = (cursor - *visual_pos) * DRAG_CABLE_STIFFNESS
                    - self.drag_cable_velocity * DRAG_CABLE_DAMPING;
                self.drag_cable_velocity += accel * dt;
                *visual_pos += self.drag_cable_velocity * dt;
                draw_rope(&rope_painter, from, *visual_pos, color, 0.0);
                ctx.request_repaint();
            }
        } else if self.drag_cable_visual_pos.is_some() {
            // Drag ended (dropped or cancelled) — reset so the next one
            // starts fresh from that drag's own cursor position, not
            // wherever this one last left the spring.
            self.drag_cable_visual_pos = None;
            self.drag_cable_velocity = egui::Vec2::ZERO;
        }

        if let Some((source_id, target)) = removed_connection {
            if let Some(track) = self.tracks.iter_mut().find(|c| c.id == source_id) {
                track.route_targets.retain(|e| e.target != target);
            }
            ctx.request_repaint();
        }

        // Keep animating the VU meters' decay at a smooth cadence while
        // anything's still lit up; once the transport's stopped and
        // every meter has settled to fully dark, fall back to a much
        // slower cadence — the Master loudness chart still needs *some*
        // continuous repaint even then (it keeps scrolling its 20-second
        // window forward regardless of whether anything's actually
        // playing), just not at full VU-meter smoothness, since a slow-
        // moving strip chart doesn't need 30fps to read as "live".
        let repaint_after = if any_vu_signal {
            std::time::Duration::from_millis(33)
        } else {
            std::time::Duration::from_millis(150)
        };
        ctx.request_repaint_after(repaint_after);
    }
}

/// The three loudness readings the Master chart can show, taken once per
/// frame from the audio engine — which one's actually plotted/appended to
/// history depends on `MasterChartMode`.
#[derive(Clone, Copy)]
struct MasterChartReadings {
    lufs: f32,
    db: f32,
    dba: f32,
}

impl MasterChartReadings {
    fn for_mode(self, mode: MasterChartMode) -> f32 {
        match mode {
            MasterChartMode::Lufs => self.lufs,
            MasterChartMode::Db => self.db,
            MasterChartMode::DbA => self.dba,
        }
    }
}

/// How far back the Master chart's scrolling window reaches — the same
/// chart width now spans a quarter of what it used to, so the trace
/// scrolls across it four times as fast (the user's own explicit call).
const MASTER_CHART_WINDOW_SECONDS: f64 = 5.0;
/// The chart's own plotted height — shared between `draw_mixer` (which
/// budgets vertical space for the whole Master box, this included) and
/// `draw_master_loudness_chart` (which actually allocates and paints it),
/// so the two can never quietly drift apart.
const MASTER_CHART_HEIGHT: f32 = 40.0;
/// The dB range the chart's vertical axis covers — anything quieter than
/// the bottom just reads as a flat line at the floor, same as a real VU
/// meter has a practical noise floor.
const MASTER_CHART_DB_FLOOR: f32 = -60.0;
const MASTER_CHART_DB_CEIL: f32 = 6.0;

/// Draws the Master strip's loudness-history chart directly below its
/// pan/vol/endpoint row — exactly as wide as the two knobs together
/// (`pan_rect`'s left edge to `vol_rect`'s right edge), with the current
/// numeric reading right-aligned under the endpoint (`endpoint_rect`).
/// Clicking anywhere in the chart cycles `*mode` (Lufs -> Db -> DbA ->
/// Lufs) and clears `*history` — a mode switch starts a fresh trace
/// rather than continuing the previous mode's own scale/reading. The
/// line/fill color itself doesn't change with mode (see `color` below).
#[allow(clippy::too_many_arguments)]
fn draw_master_loudness_chart(
    ui: &mut egui::Ui,
    mode: &mut MasterChartMode,
    history: &mut std::collections::VecDeque<(f64, f32)>,
    reading_hold: &mut metering::PeakHold,
    dt_seconds: f32,
    now: f64,
    readings: MasterChartReadings,
    pan_rect: egui::Rect,
    vol_rect: egui::Rect,
    endpoint_rect: egui::Rect,
) {
    if pan_rect == egui::Rect::NOTHING || vol_rect == egui::Rect::NOTHING {
        return;
    }
    let current = readings.for_mode(*mode);
    history.push_back((now, current));
    while history
        .front()
        .is_some_and(|&(t, _)| now - t > MASTER_CHART_WINDOW_SECONDS)
    {
        history.pop_front();
    }

    let width = (vol_rect.max.x - pan_rect.min.x).max(1.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, MASTER_CHART_HEIGHT), egui::Sense::click());
    // `allocate_exact_size` places the rect at the layout cursor, which
    // is already `pan_rect.min.x` (this is drawn right after the row
    // above, same horizontal starting point) — nudge it explicitly
    // anyway so a future layout change upstream can't silently misalign
    // the chart under the knobs.
    let rect = egui::Rect::from_min_size(egui::pos2(pan_rect.min.x, rect.min.y), rect.size());

    if response.clicked() {
        *mode = mode.next();
        history.clear();
        history.push_back((now, current));
        // A mode switch jumps to a different scale (LUFS/dB/dB(A) don't
        // share a range) — start the held reading fresh at the new
        // mode's own current value instead of decaying down (or holding)
        // from the old mode's last number, which would misread as this
        // mode's own reading.
        *reading_hold = metering::PeakHold::new(
            metering::MASTER_CHART_READING_HOLD_SECONDS,
            metering::MASTER_CHART_READING_DECAY_DB_PER_SECOND,
        );
    }
    let held_reading = reading_hold.update(current, dt_seconds);

    // One fixed color regardless of mode (Lufs/Db/DbA no longer get their
    // own distinct accents — the user's own correction, having tried the
    // per-mode-color version), matching the same highlight color every
    // other "this is the active/selected one" widget already uses (the
    // Snap button's own toggled-on state, the Browser's own selected
    // tab), for both the line and its fill.
    let color = ui.visuals().selection.bg_fill;

    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(90)),
    );

    let db_to_y = |db: f32| -> f32 {
        let t = ((db - MASTER_CHART_DB_FLOOR) / (MASTER_CHART_DB_CEIL - MASTER_CHART_DB_FLOOR))
            .clamp(0.0, 1.0);
        rect.max.y - t * rect.height()
    };
    let time_to_x = |t: f64| -> f32 {
        rect.max.x - ((now - t) / MASTER_CHART_WINDOW_SECONDS) as f32 * rect.width()
    };

    let points: Vec<(f32, f32)> = history
        .iter()
        .map(|&(t, db)| {
            (
                time_to_x(t),
                db_to_y(if db.is_finite() {
                    db
                } else {
                    MASTER_CHART_DB_FLOOR
                }),
            )
        })
        .collect();
    if points.len() >= 2 {
        // A filled area chart, not a bare line: each segment between
        // consecutive samples becomes a quad from the curve down to the
        // chart floor, in one flat translucent fill (the same color as
        // the line itself, just lower alpha) — no more height-keyed
        // severity gradient; see this function's own `color` doc
        // comment.
        let fill = color.gamma_multiply(0.35);
        let mut mesh = egui::Mesh::default();
        for pair in points.windows(2) {
            let [(x0, y0), (x1, y1)] = [pair[0], pair[1]];
            let base = mesh.vertices.len() as u32;
            mesh.colored_vertex(egui::pos2(x0, y0), fill);
            mesh.colored_vertex(egui::pos2(x1, y1), fill);
            mesh.colored_vertex(egui::pos2(x1, rect.max.y), fill);
            mesh.colored_vertex(egui::pos2(x0, rect.max.y), fill);
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        painter.add(egui::Shape::mesh(mesh));

        // A thin, fully-opaque line tracing the actual curve on top of
        // the fill, in that same fixed color.
        let line_points: Vec<egui::Pos2> = points.iter().map(|&(x, y)| egui::pos2(x, y)).collect();
        painter.add(egui::Shape::line(
            line_points,
            egui::Stroke::new(1.25_f32, color),
        ));
    }

    painter.text(
        rect.min + egui::vec2(4.0, 3.0),
        egui::Align2::LEFT_TOP,
        mode.label(),
        egui::FontId::proportional(10.0),
        color,
    );

    // Anything this quiet (or truly silent, `NEG_INFINITY`) just reads
    // as "-∞" rather than a meaninglessly precise very-negative number.
    let reading_text = if held_reading <= metering::VU_SILENT_AT_DBFS {
        "-∞".to_string()
    } else {
        format!("{:.0}", held_reading)
    };
    // Aligned under the endpoint connector above (not the chart's own
    // right edge — the endpoint is narrower than the vol knob it sits
    // next to), nudged a little further right of dead-center so it
    // doesn't look glued to the connector.
    painter.text(
        egui::pos2(endpoint_rect.center().x + 4.0, rect.min.y + 3.0),
        egui::Align2::CENTER_TOP,
        reading_text,
        egui::FontId::proportional(10.0),
        color,
    );
}
