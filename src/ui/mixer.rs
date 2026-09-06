//! The mixer panel: one strip per channel plus Master, each with pan/volume
//! knobs and a routing endpoint, and the "rope" cables between them — 1-to-N
//! routing, drawn only for whichever channel is currently selected.

use eframe::egui;

use crate::{knob_ui, row_frame, theme, DragPayload, MinimalDawApp, RouteEdge, RouteTarget, KNOB_SIZE, ROW_HEIGHT, RULER_HEIGHT};

use super::channels::channel_highlight_color;

/// How a mixer strip's routing endpoint paints itself — its interactive
/// behavior (drag-to-adjust, cable-pull, drop target) never changes, only
/// what it looks like at rest, so the mixer reads at a glance without
/// needing to select anything:
/// - `Knob`: this strip currently receives at least one connection (from
///   anyone, not just the selected channel) — shown as the usual
///   ring-and-needle knob. Its value only reflects (and is only
///   adjustable as) the *selected* channel's own connection into this
///   strip — see `editable` on `routing_endpoint_ui`.
/// - `WhiteDot`: this is the *selected* channel's own endpoint, and it
///   currently has at least one outgoing connection — a solid dot, a
///   cable plugged into this jack.
/// - `EmptyCircle`: nothing routes through here right now — a hollow
///   ring, an open jack waiting for a cable.
#[derive(Clone, Copy, PartialEq)]
enum EndpointVisual {
    Knob,
    WhiteDot,
    EmptyCircle,
}

/// A mixer strip's routing endpoint — see `EndpointVisual` for what it
/// looks like; always the same widget underneath.
///
/// `value` is this *specific connection's* gain (the selected channel's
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
/// within the radius. Returns `(rect, pulling_cable)`.
fn routing_endpoint_ui(ui: &mut egui::Ui, id: egui::Id, value: &mut f32, already_pulling: bool, allow_cable_pull: bool, editable: bool, visual: EndpointVisual) -> (egui::Rect, bool) {
    const CABLE_PULL_RADIUS: f32 = 16.0;
    let size = KNOB_SIZE * 0.5;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());

    let mut pulling_cable = allow_cable_pull && already_pulling;
    if response.dragged() {
        if allow_cable_pull && !pulling_cable {
            if let (Some(press), Some(cur)) = ui.input(|i| (i.pointer.press_origin(), i.pointer.interact_pos())) {
                pulling_cable = press.distance(cur) > CABLE_PULL_RADIUS;
            }
        }
        if !pulling_cable && editable {
            let delta = -response.drag_delta().y;
            *value = (*value + delta * 0.6).clamp(0.0, 100.0);
        }
    }
    if !pulling_cable && editable && response.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            *value = (*value + scroll * 0.1).clamp(0.0, 100.0);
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
            let t = (*value / 100.0).clamp(0.0, 1.0);
            let start_angle = std::f32::consts::PI * 0.75;
            let sweep = std::f32::consts::PI * 1.5;
            let angle = start_angle + t * sweep;
            let dir = egui::vec2(angle.cos(), angle.sin());
            painter.line_segment([center, center + dir * radius * 0.85], egui::Stroke::new(1.5_f32, color));
        }
        EndpointVisual::WhiteDot => {
            painter.circle_filled(center, radius, egui::Color32::WHITE);
            painter.circle_stroke(center, radius, egui::Stroke::new(1.0_f32, egui::Color32::from_black_alpha(120)));
        }
        EndpointVisual::EmptyCircle => {
            painter.circle_stroke(center, radius, egui::Stroke::new(1.2_f32, color));
        }
    }

    (rect, pulling_cable)
}

/// The four control points of a routing "cable"'s sagging curve between
/// two endpoints — shared by `draw_rope` (rendering) and
/// `point_near_rope` (right-click hit-testing) so both always agree on
/// exactly the same shape.
///
/// The sag is stylized rather than physical: instead of hanging straight
/// down under gravity, it bulges sideways — positive pulls the belly to
/// the right, matching the "gravity pulls it to the right" brief
/// literally rather than simulating real gravity. `pluck_offset` (an
/// extra, animated sideways displacement driven by `MinimalDawApp`'s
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
            let p = pts[0].to_vec2() * (mt * mt * mt) + pts[1].to_vec2() * (3.0 * mt * mt * t) + pts[2].to_vec2() * (3.0 * mt * t * t) + pts[3].to_vec2() * (t * t * t);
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
    points.windows(2).any(|w| distance_point_to_segment(pos, w[0], w[1]) <= HIT_THRESHOLD)
}

/// Draws a "cable" between two routing endpoints on an unclipped
/// foreground layer (so it can cross the mixer's ScrollArea boundary and
/// bulge past the panel's own edge), and returns the screen position of
/// its belly (the point a click-and-drag "pluck" handle should sit at).
/// Rendered as a true cubic Bezier `Shape` — egui tessellates that into
/// its own smooth curve — rather than a hand-sampled polyline; an
/// earlier version added a small per-segment sine wobble for a
/// "hand-drawn" look, but it read as jittery rather than rope-like, so
/// the curve is now left clean.
fn draw_rope(painter: &egui::Painter, from: egui::Pos2, to: egui::Pos2, color: egui::Color32, pluck_offset: f32) -> egui::Pos2 {
    let pts = rope_bezier(from, to, pluck_offset);
    painter.add(egui::epaint::CubicBezierShape::from_points_stroke(pts, false, egui::Color32::TRANSPARENT, egui::Stroke::new(2.5_f32, color)));

    // A small "plug" nub at each end so the rope reads as plugged into
    // the knob rather than just stopping near it — small enough not to
    // cover the knob's own ring/needle underneath.
    painter.circle_filled(from, KNOB_SIZE * 0.12, egui::Color32::WHITE);
    painter.circle_filled(to, KNOB_SIZE * 0.12, egui::Color32::WHITE);

    let span = to.y - from.y;
    let static_sag = (span.abs() * 0.28).clamp(14.0, 50.0);
    egui::pos2((from.x + to.x) * 0.5 + static_sag + pluck_offset, (from.y + to.y) * 0.5)
}

impl MinimalDawApp {
    pub(crate) fn draw_mixer(&mut self, ctx: &egui::Context) {
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
        let side_panel_frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::same(8.0));

        // Filled in while drawing the panel below: every channel's own
        // routing endpoint position, by id, plus Master's — the
        // rope-drawing pass right after the panel needs both, in screen
        // space, and can't be done from inside the panel closure since it
        // has to paint on an unclipped layer that extends past the panel.
        let mut channel_endpoint_positions: std::collections::HashMap<u64, egui::Pos2> = std::collections::HashMap::new();
        let mut master_endpoint_pos: Option<egui::Pos2> = None;
        // Every channel currently named as *anyone's* route target — its
        // endpoint paints as the receiving knob regardless of who's
        // selected. Built ahead of the panel since it needs to see every
        // channel's `route_targets` at once, before the loop below starts
        // mutably borrowing them one at a time.
        let receiving_ids: std::collections::HashSet<u64> =
            self.channels.iter().flat_map(|c| c.route_targets.iter().filter_map(|e| if let RouteTarget::Channel(id) = e.target { Some(id) } else { None })).collect();
        let receiving_master = self.channels.iter().any(|c| c.route_targets.iter().any(|e| e.target == RouteTarget::Master));
        // Which channel (if any) is currently having a cable pulled out
        // of its own endpoint — checked against every channel's widget so
        // exactly one can claim `already_pulling`, and read back
        // afterward to draw the live, cursor-following cable.
        let dragging_source_id = match &self.dragging {
            Some(DragPayload::RouteConnection { source_channel_id }) => Some(*source_channel_id),
            _ => None,
        };
        // The selected (non-Master) channel's own outgoing edges,
        // snapshotted once ahead of the per-row loop below so each row's
        // endpoint can look up (and, via `new_edge_gains`, write back) its
        // own specific connection's gain without a second borrow of
        // `self.channels` while that loop already holds one.
        let selected_source_id = if self.master_selected { None } else { self.selected_channel.and_then(|idx| self.channels.get(idx)).map(|c| c.id) };
        let selected_edges: Vec<RouteEdge> = if self.master_selected {
            Vec::new()
        } else {
            self.selected_channel.and_then(|idx| self.channels.get(idx)).map(|c| c.route_targets.clone()).unwrap_or_default()
        };
        // Applied after the panel closes: a connection add (drag a cable
        // out and drop it), removal (right-click on an existing rope), an
        // edited connection gain, or a plain click activating a channel.
        let mut new_connection: Option<(u64, RouteTarget)> = None;
        let mut removed_connection: Option<(u64, RouteTarget)> = None;
        // A `Vec`, not a single slot: a channel row's own edit and
        // Master's can both happen in the same frame (each is
        // unconditionally re-asserted whenever editable, not just when
        // actually changed), and sharing one slot let Master's silently
        // clobber a channel row's write every single frame.
        let mut new_edge_gains: Vec<(u64, RouteTarget, f32)> = Vec::new();
        let mut select_channel_idx: Option<usize> = None;
        let mut select_master = false;
        // A right-click this frame, and where — checked against every
        // rope actually drawn (the selected channel's own) once the
        // panel closes.
        let secondary_click_pos = ctx.input(|i| if i.pointer.button_clicked(egui::PointerButton::Secondary) { i.pointer.interact_pos() } else { None });

        egui::SidePanel::right("mixer")
            .resizable(false)
            .exact_width(140.0)
            .frame(side_panel_frame)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.strong("Mixer");
                ui.separator();

                // Master gets its own fixed box below the scrolling
                // channels — not part of the "effects chain" bottom
                // panel, and not scrolling with the rest since it isn't a
                // channel — but otherwise laid out exactly like every
                // other row, no separate bordered frame of its own.
                const MASTER_BOX_HEIGHT: f32 = ROW_HEIGHT + 30.0;
                let scroll_height = (ui.available_height() - MASTER_BOX_HEIGHT).max(0.0);

                egui::ScrollArea::vertical()
                    .id_salt("mixer_scroll")
                    .max_height(scroll_height)
                    .vertical_scroll_offset(self.channels_scroll_y)
                    .show(ui, |ui| {
                        // Spacer matching the ruler's height, via the same
                        // `row_frame` wrapper the ruler itself uses, so row
                        // 0 here lines up exactly with row 0 in the
                        // channel list — not just "the same height" but
                        // the same layout call, so they can't drift.
                        row_frame(ui, RULER_HEIGHT, |ui| {
                            ui.allocate_exact_size(egui::vec2(ui.available_width(), RULER_HEIGHT), egui::Sense::hover());
                        });

                        for (i, channel) in self.channels.iter_mut().enumerate() {
                            let already_selected = self.selected_channel == Some(i) && !self.master_selected;
                            let is_selected_sender = already_selected && !channel.route_targets.is_empty();
                            let visual = if receiving_ids.contains(&channel.id) {
                                EndpointVisual::Knob
                            } else if is_selected_sender {
                                EndpointVisual::WhiteDot
                            } else {
                                EndpointVisual::EmptyCircle
                            };
                            // A receiving endpoint's value/editability
                            // reflects the *selected* channel's own edge
                            // into this one, if it has one — never
                            // anyone else's, even if several channels
                            // route in at once.
                            let edge_idx = selected_edges.iter().position(|e| e.target == RouteTarget::Channel(channel.id));
                            let editable = matches!(visual, EndpointVisual::Knob) && edge_idx.is_some();
                            let mut endpoint_value = edge_idx.map(|idx| selected_edges[idx].gain).unwrap_or(100.0);
                            // Never a valid place to *start* a new cable
                            // while it's showing someone's incoming
                            // connection — that gesture is exclusively
                            // this connection's own gain control there.
                            let allow_cable_pull = !matches!(visual, EndpointVisual::Knob);

                            let row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                                knob_ui(ui, egui::Id::new(("mixer_pan", i)), &mut channel.pan, 0.0, 100.0, KNOB_SIZE);
                                knob_ui(ui, egui::Id::new(("mixer_vol", i)), &mut channel.output_volume, 0.0, 100.0, KNOB_SIZE);

                                let already_pulling = dragging_source_id == Some(channel.id);
                                let (endpoint_rect, pulling_cable) =
                                    routing_endpoint_ui(ui, egui::Id::new(("mixer_endpoint", i)), &mut endpoint_value, already_pulling, allow_cable_pull, editable, visual);
                                if pulling_cable {
                                    self.dragging = Some(DragPayload::RouteConnection { source_channel_id: channel.id });
                                    if !already_selected {
                                        select_channel_idx = Some(i);
                                    }
                                }
                                channel_endpoint_positions.insert(channel.id, endpoint_rect.center());
                            });
                            if editable {
                                new_edge_gains.push((selected_source_id.unwrap(), RouteTarget::Channel(channel.id), endpoint_value));
                            }

                            // Any channel is a valid drop target now —
                            // hit-tested against the *whole row*, not
                            // just the small knob (easy to miss with a
                            // real mouse release), same as effects
                            // already drop anywhere on a channel's row
                            // rather than needing a precise slot. A plain
                            // click anywhere in the row (not a drag)
                            // activates the channel, same idea.
                            if let Some(DragPayload::RouteConnection { source_channel_id }) = &self.dragging {
                                if pointer_released && *source_channel_id != channel.id {
                                    if let Some(pos) = pointer_pos {
                                        if row_rect.contains(pos) {
                                            new_connection = Some((*source_channel_id, RouteTarget::Channel(channel.id)));
                                        }
                                    }
                                }
                            }
                            if ui.interact(row_rect, egui::Id::new(("mixer_row_click", i)), egui::Sense::click()).clicked() {
                                select_channel_idx = Some(i);
                            }
                            ui.separator();
                        }
                    });

                ui.separator();
                // "Master" sits on its own line above the knob row — not
                // inline to their left — so the knobs themselves still
                // line up on the same x positions as every channel row's
                // pan/vol/endpoint above.
                ui.label("Master");
                let master_row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                    knob_ui(ui, egui::Id::new("master_pan"), &mut self.master_pan, 0.0, 100.0, KNOB_SIZE);
                    knob_ui(ui, egui::Id::new("master_vol"), &mut self.master_volume, 0.0, 100.0, KNOB_SIZE);

                    // Master is always a valid destination, never a drag
                    // source (nothing routes further downstream of it) —
                    // so it's either the receiving knob (showing the
                    // selected channel's own edge into it, same as any
                    // other strip) or an empty circle, never the
                    // selected-sender dot.
                    let edge_idx = selected_edges.iter().position(|e| e.target == RouteTarget::Master);
                    let master_visual = if receiving_master { EndpointVisual::Knob } else { EndpointVisual::EmptyCircle };
                    let editable = matches!(master_visual, EndpointVisual::Knob) && edge_idx.is_some();
                    let mut endpoint_value = edge_idx.map(|idx| selected_edges[idx].gain).unwrap_or(100.0);
                    let (endpoint_rect, _) = routing_endpoint_ui(ui, egui::Id::new("master_endpoint"), &mut endpoint_value, false, false, editable, master_visual);
                    master_endpoint_pos = Some(endpoint_rect.center());
                    if editable {
                        new_edge_gains.push((selected_source_id.unwrap(), RouteTarget::Master, endpoint_value));
                    }
                });
                // Hit-tested against the whole Master row, not just the
                // small knob — same reasoning as a channel row above.
                if let Some(DragPayload::RouteConnection { source_channel_id }) = &self.dragging {
                    if pointer_released {
                        if let Some(pos) = pointer_pos {
                            if master_row_rect.contains(pos) {
                                new_connection = Some((*source_channel_id, RouteTarget::Master));
                            }
                        }
                    }
                }
                if ui.interact(master_row_rect, egui::Id::new("mixer_master_click"), egui::Sense::click()).clicked() {
                    select_master = true;
                }
            });

        if select_master {
            self.master_selected = true;
            self.selected_channel = None;
        } else if let Some(idx) = select_channel_idx {
            self.select_channel(idx);
        }

        if let Some((source_id, target)) = new_connection {
            if let Some(channel) = self.channels.iter_mut().find(|c| c.id == source_id) {
                if !channel.route_targets.iter().any(|e| e.target == target) {
                    channel.route_targets.push(RouteEdge { target, gain: 100.0 });
                }
            }
            ctx.request_repaint();
        }
        for (source_id, target, gain) in new_edge_gains {
            if let Some(channel) = self.channels.iter_mut().find(|c| c.id == source_id) {
                if let Some(edge) = channel.route_targets.iter_mut().find(|e| e.target == target) {
                    edge.gain = gain;
                }
            }
        }

        // Routing ropes: only ever shown while a real channel (not
        // Master) is selected, per the brief — everything stays hidden
        // otherwise, except the live cable currently being pulled (drawn
        // regardless of selection, since you're actively dragging it).
        // Drawn on an unclipped foreground layer since a rope has to
        // cross the mixer ScrollArea's clip boundary and can bulge past
        // the panel's own right edge.
        let rope_painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("mixer_ropes")));
        let selected = self.selected_channel.filter(|_| !self.master_selected).and_then(|idx| self.channels.get(idx));
        let mut any_rope_drawn = false;
        if let Some(channel) = selected {
            let source_id = channel.id;
            let color = channel_highlight_color(channel, &self.midi_library).unwrap_or(theme::palette().waveform_selected);
            if let Some(&from) = channel_endpoint_positions.get(&source_id) {
                for edge in channel.route_targets.clone() {
                    let target = edge.target;
                    let to = match target {
                        RouteTarget::Master => master_endpoint_pos,
                        RouteTarget::Channel(id) => channel_endpoint_positions.get(&id).copied(),
                    };
                    let Some(to) = to else { continue };
                    any_rope_drawn = true;
                    let key = (source_id, target);
                    let is_plucked_rope = self.rope_pluck_key == Some(key);
                    let pluck_offset = if is_plucked_rope { self.rope_pluck_offset } else { 0.0 };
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
                    let handle_rect = egui::Rect::from_center_size(belly, egui::vec2(handle_size, handle_size));
                    let pluck_id = egui::Id::new(("rope_pluck_handle", source_id, target));
                    egui::Area::new(pluck_id)
                        .fixed_pos(handle_rect.min)
                        .order(egui::Order::Foreground)
                        .show(ctx, |ui| {
                            let (_, resp) = ui.allocate_exact_size(handle_rect.size(), egui::Sense::click_and_drag());
                            if resp.dragged() {
                                self.rope_pluck_key = Some(key);
                                self.rope_pluck_offset = (self.rope_pluck_offset + resp.drag_delta().x).clamp(-70.0, 90.0);
                                self.rope_pluck_velocity = 0.0;
                                ctx.request_repaint();
                            } else if is_plucked_rope && (self.rope_pluck_offset.abs() > 0.02 || self.rope_pluck_velocity.abs() > 0.02) {
                                // Damped spring relaxing the pluck back to
                                // rest — stiff enough to feel taut,
                                // underdamped enough to overshoot once or
                                // twice like a plucked string.
                                let dt = ui.input(|i| i.stable_dt).min(0.05);
                                let stiffness = 140.0;
                                let damping = 7.0;
                                let accel = -stiffness * self.rope_pluck_offset - damping * self.rope_pluck_velocity;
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

        // The live cable actually being pulled — drawn all the way from
        // its source's endpoint to wherever the pointer currently is, so
        // it reads as being pulled out of the dot in real time, not just
        // appearing once dropped.
        if let Some(source_id) = dragging_source_id {
            if let (Some(&from), Some(cursor)) = (channel_endpoint_positions.get(&source_id), pointer_pos) {
                let color = self
                    .channels
                    .iter()
                    .find(|c| c.id == source_id)
                    .and_then(|c| channel_highlight_color(c, &self.midi_library))
                    .unwrap_or(theme::palette().waveform_selected);
                draw_rope(&rope_painter, from, cursor, color, 0.0);
                ctx.request_repaint();
            }
        }

        if let Some((source_id, target)) = removed_connection {
            if let Some(channel) = self.channels.iter_mut().find(|c| c.id == source_id) {
                channel.route_targets.retain(|e| e.target != target);
            }
            ctx.request_repaint();
        }
    }
}
