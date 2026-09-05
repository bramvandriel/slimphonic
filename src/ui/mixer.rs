//! The mixer panel: one strip per channel plus Master, each with pan/volume
//! knobs and a routing endpoint, and the "rope" cables between them — 1-to-N
//! routing, drawn only for whichever channel is currently selected.

use eframe::egui;

use crate::{knob_ui, row_frame, theme, DragPayload, MinimalDawApp, RouteTarget, KNOB_SIZE, ROW_HEIGHT, RULER_HEIGHT};

use super::channels::channel_highlight_color;

/// How a mixer strip's routing endpoint paints itself — its interactive
/// behavior (drag-to-adjust, cable-pull, drop target) never changes, only
/// what it looks like at rest, so the mixer reads at a glance without
/// needing to select anything:
/// - `Knob`: this strip currently receives at least one connection (from
///   anyone, not just the selected channel) — shown as the usual
///   ring-and-needle knob bound to its input-gain trim.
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
/// looks like; always the same widget underneath; bound to `value` (this
/// strip's own input-gain trim, meaningful whenever it's actually
/// receiving, but stored/adjustable regardless).
///
/// Doubles as where a routing "cable" is pulled from or dropped onto: a
/// drag that stays within `CABLE_PULL_RADIUS` of the knob adjusts
/// `value` like a normal knob; drag farther and (if `allow_cable_pull`)
/// it's reinterpreted as pulling a cable out instead, leaving `value` at
/// whatever it was the moment that threshold was crossed.
/// `already_pulling` makes that decision *sticky* for the rest of one
/// continuous drag — passed in by the caller, which tracks it via
/// `self.dragging` — so the cable can't flicker back into a value tweak
/// if the pointer happens to drift back within the radius.
/// `allow_cable_pull` is false for Master, which is a valid destination
/// but never a drag source. Returns `(rect, pulling_cable)`.
fn routing_endpoint_ui(ui: &mut egui::Ui, id: egui::Id, value: &mut f32, already_pulling: bool, allow_cable_pull: bool, visual: EndpointVisual) -> (egui::Rect, bool) {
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
        if !pulling_cable {
            let delta = -response.drag_delta().y;
            *value = (*value + delta * 0.6).clamp(0.0, 100.0);
        }
    }
    if !pulling_cable && response.hovered() {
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
            self.channels.iter().flat_map(|c| c.route_targets.iter().filter_map(|t| if let RouteTarget::Channel(id) = t { Some(*id) } else { None })).collect();
        let receiving_master = self.channels.iter().any(|c| c.route_targets.contains(&RouteTarget::Master));
        // Which channel (if any) is currently having a cable pulled out
        // of its own endpoint — checked against every channel's widget so
        // exactly one can claim `already_pulling`, and read back
        // afterward to draw the live, cursor-following cable.
        let dragging_source_id = match &self.dragging {
            Some(DragPayload::RouteConnection { source_channel_id }) => Some(*source_channel_id),
            _ => None,
        };
        // Applied after the panel closes: a connection add (drag a cable
        // out and drop it) or removal (right-click on an existing rope).
        let mut new_connection: Option<(u64, RouteTarget)> = None;
        let mut removed_connection: Option<(u64, RouteTarget)> = None;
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

                // Master gets its own fixed box (same knob layout as every
                // other strip) below the scrolling channels — not part of
                // the "effects chain" bottom panel, and not scrolling with
                // the rest since it isn't a channel.
                const MASTER_BOX_HEIGHT: f32 = 96.0;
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
                            let row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                                knob_ui(ui, egui::Id::new(("mixer_pan", i)), &mut channel.pan, 0.0, 100.0, KNOB_SIZE);
                                knob_ui(ui, egui::Id::new(("mixer_vol", i)), &mut channel.output_volume, 0.0, 100.0, KNOB_SIZE);

                                // Every channel is both a valid routing
                                // source and destination now (any channel
                                // to any channel, including for
                                // sidechaining) — same widget everywhere,
                                // bound to its own input-gain trim, but
                                // painted according to its current role
                                // (see `EndpointVisual`) so the mixer
                                // reads at a glance without selecting
                                // anything.
                                let is_selected_sender = self.selected_channel == Some(i) && !self.master_selected && !channel.route_targets.is_empty();
                                let visual = if receiving_ids.contains(&channel.id) {
                                    EndpointVisual::Knob
                                } else if is_selected_sender {
                                    EndpointVisual::WhiteDot
                                } else {
                                    EndpointVisual::EmptyCircle
                                };
                                let already_pulling = dragging_source_id == Some(channel.id);
                                let (endpoint_rect, pulling_cable) =
                                    routing_endpoint_ui(ui, egui::Id::new(("mixer_endpoint", i)), &mut channel.input_volume, already_pulling, true, visual);
                                if pulling_cable {
                                    self.dragging = Some(DragPayload::RouteConnection { source_channel_id: channel.id });
                                }
                                channel_endpoint_positions.insert(channel.id, endpoint_rect.center());
                            });
                            // Any channel is a valid drop target now —
                            // hit-tested against the *whole row*, not
                            // just the small knob (easy to miss with a
                            // real mouse release), same as effects
                            // already drop anywhere on a channel's row
                            // rather than needing a precise slot.
                            if let Some(DragPayload::RouteConnection { source_channel_id }) = &self.dragging {
                                if pointer_released && *source_channel_id != channel.id {
                                    if let Some(pos) = pointer_pos {
                                        if row_rect.contains(pos) {
                                            new_connection = Some((*source_channel_id, RouteTarget::Channel(channel.id)));
                                        }
                                    }
                                }
                            }
                            ui.separator();
                        }
                    });

                ui.separator();
                let master_frame = if self.master_selected {
                    egui::Frame::group(ui.style()).stroke(egui::Stroke::new(1.5_f32, theme::palette().waveform_selected))
                } else {
                    egui::Frame::group(ui.style())
                };
                let master_response = master_frame
                    .show(ui, |ui| {
                        ui.strong("Master");
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label("Pan");
                                knob_ui(ui, egui::Id::new("master_pan"), &mut self.master_pan, 0.0, 100.0, KNOB_SIZE);
                            });
                            ui.vertical(|ui| {
                                ui.label("Vol");
                                knob_ui(ui, egui::Id::new("master_vol"), &mut self.master_volume, 0.0, 100.0, KNOB_SIZE);
                            });
                            ui.vertical(|ui| {
                                ui.add_space(18.0);
                                // Master is always a valid destination,
                                // never a drag source (nothing routes
                                // further downstream of it) — so it's
                                // either the receiving knob or an empty
                                // circle, never the selected-sender dot.
                                let master_visual = if receiving_master { EndpointVisual::Knob } else { EndpointVisual::EmptyCircle };
                                let (endpoint_rect, _) = routing_endpoint_ui(ui, egui::Id::new("master_endpoint"), &mut self.master_input_gain, false, false, master_visual);
                                master_endpoint_pos = Some(endpoint_rect.center());
                            });
                        });
                    })
                    .response;
                // Hit-tested against the whole Master box, not just the
                // small knob — same reasoning as a channel row above.
                if let Some(DragPayload::RouteConnection { source_channel_id }) = &self.dragging {
                    if pointer_released {
                        if let Some(pos) = pointer_pos {
                            if master_response.rect.contains(pos) {
                                new_connection = Some((*source_channel_id, RouteTarget::Master));
                            }
                        }
                    }
                }
                if master_response.interact(egui::Sense::click()).clicked() {
                    self.master_selected = true;
                    self.selected_channel = None;
                }
            });

        if let Some((source_id, target)) = new_connection {
            if let Some(channel) = self.channels.iter_mut().find(|c| c.id == source_id) {
                if !channel.route_targets.contains(&target) {
                    channel.route_targets.push(target);
                }
            }
            ctx.request_repaint();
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
                for target in channel.route_targets.clone() {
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
                channel.route_targets.retain(|t| *t != target);
            }
            ctx.request_repaint();
        }
    }
}
