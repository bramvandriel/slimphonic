//! The mixer panel: one strip per track plus Master, each with pan/volume
//! knobs and a routing endpoint, and the "rope" cables between them — 1-to-N
//! routing, drawn only for whichever track is currently selected.

use eframe::egui;

use crate::{
    metering, name_color, parameters, row_frame, theme, DragPayload, MasterChartMode, RouteEdge,
    RouteTarget, SlimphonicApp, KNOB_SIZE, ROW_GAP, ROW_HEIGHT, RULER_HEIGHT,
};

use super::tracks::track_color;

/// Where the last frame drew each track's routing endpoint, for tests.
#[cfg(test)]
const ENDPOINT_PROBE_ID: &str = "mixer_endpoint_probe";
use super::widgets::{vu_knob_ui, KnobSize};

/// VU fill color + clip flag + raw fraction for one channel's held
/// reading: `hue` at brightness tracking loudness, snapped to literal
/// black when genuinely silent (an OKLCH tint at `t=0` isn't exact
/// black). Shared by the per-track Pan (left channel) and Gain (right
/// channel) meters, and Master's own combined one.
fn vu_fill_and_clip(held_db: f32, hue: egui::Color32) -> (egui::Color32, bool, f32) {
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
    (fill, held_db >= metering::VU_FULL_AT_DBFS, t)
}

/// The "under automation" ring outside a Volume/Pan knob targeted by an
/// Automation track, in the same green Solo uses; dimmed while the user
/// has taken the knob over for the rest of the pass.
fn draw_under_automation_ring(
    ui: &egui::Ui,
    knob: &egui::Response,
    control: &crate::effects::EffectControl,
) {
    let paused = control.is_automation_overridden();
    let color = theme::palette().active_note;
    let color = if paused {
        color.gamma_multiply(0.35)
    } else {
        color
    };
    ui.painter().circle_stroke(
        knob.rect.center(),
        knob.rect.width() / 2.0 + 2.0,
        egui::Stroke::new(1.5_f32, color),
    );
    if paused {
        knob.clone()
            .on_hover_text("Automation paused until the song loops");
    }
}

/// How a strip's routing endpoint paints at rest (the behavior never
/// changes):
/// - `Knob`: receives at least one connection; its value is the
///   selected track's own edge into this strip.
/// - `SendDot`: the selected track's endpoint with outgoing connections,
///   filled in the sending track's color like its cables.
/// - `EmptyCircle`: nothing routes here.
#[derive(Clone, Copy, PartialEq)]
enum EndpointVisual {
    Knob,
    SendDot,
    EmptyCircle,
}

/// A strip's routing endpoint. `value` is the selected track's edge into
/// this strip, adjustable only while `editable`. A drag within
/// `CABLE_PULL_RADIUS` adjusts it; farther (if `allow_cable_pull`, never
/// for Master or a `Knob`) pulls a cable out. `already_pulling` keeps
/// that decision sticky for the drag. `send_color` only matters for
/// `SendDot`. Returns `(response, pulling_cable)`.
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
) -> (egui::Response, bool) {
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
            // The same circle as `EmptyCircle`, only filled.
            painter.circle_filled(center, radius, send_color);
            painter.circle_stroke(center, radius, egui::Stroke::new(1.2_f32, color));
        }
        EndpointVisual::EmptyCircle => {
            painter.circle_stroke(center, radius, egui::Stroke::new(1.2_f32, color));
        }
    }

    (response, pulling_cable)
}

/// The damped spring a plucked or freshly connected rope relaxes
/// through; underdamped (ratio ~0.5) so it overshoots once and settles
/// in about half a second.
const ROPE_SPRING_STIFFNESS: f32 = 256.0;
const ROPE_SPRING_DAMPING: f32 = 16.0;
/// A new connection's initial sideways displacement: "plucked a bit".
const ROPE_CONNECT_WOBBLE_OFFSET: f32 = 30.0;

/// The in-progress cable's chase spring: critically damped so it reads
/// as stretching after the cursor, stiff enough that the lag is barely
/// perceptible (it was reported as visibly trailing).
const DRAG_CABLE_STIFFNESS: f32 = 900.0;
const DRAG_CABLE_DAMPING: f32 = 60.0;

/// The four control points of a cable's sagging curve, shared by
/// `draw_rope` and `point_near_rope`. The sag bulges sideways (right)
/// rather than down; `pluck_offset` adds an animated displacement.
fn rope_bezier(from: egui::Pos2, to: egui::Pos2, pluck_offset: f32) -> [egui::Pos2; 4] {
    let span = to.y - from.y;
    let static_sag = (span.abs() * 0.28).clamp(14.0, 50.0);
    let belly_x = (from.x + to.x) * 0.5 + static_sag + pluck_offset;
    let belly_y = (from.y + to.y) * 0.5;
    let belly = egui::pos2(belly_x, belly_y);
    // Slack in the middle, taut at the ends.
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

/// Whether `pos` is close enough to the rope to count as clicking it
/// (right-click-to-remove); samples the same curve `draw_rope` renders.
fn point_near_rope(pos: egui::Pos2, from: egui::Pos2, to: egui::Pos2, pluck_offset: f32) -> bool {
    const HIT_THRESHOLD: f32 = 8.0;
    let points = sample_cubic_bezier(rope_bezier(from, to, pluck_offset), 24);
    points
        .windows(2)
        .any(|w| distance_point_to_segment(pos, w[0], w[1]) <= HIT_THRESHOLD)
}

/// A tapered ribbon mesh along a cubic Bezier, thick at the source and a
/// pixel wide at the receiver, so the cable reads as an arrowhead. egui's
/// `Stroke` is constant-width, so this offsets sampled points along the
/// local tangent and fills a triangle strip (no convexity needed).
fn tapered_ribbon_mesh(pts: [egui::Pos2; 4], color: egui::Color32) -> egui::epaint::Mesh {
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

/// Draws a cable on an unclipped foreground layer (it crosses the
/// ScrollArea and can bulge past the panel) and returns its belly, where
/// the pluck handle sits. A per-segment wobble was tried and read as
/// jittery, so the curve stays clean.
fn draw_rope(
    painter: &egui::Painter,
    from: egui::Pos2,
    to: egui::Pos2,
    color: egui::Color32,
    pluck_offset: f32,
) -> egui::Pos2 {
    let pts = rope_bezier(from, to, pluck_offset);
    painter.add(egui::Shape::mesh(tapered_ribbon_mesh(pts, color)));

    // A plug nub at the receiving end; the sending end is already a
    // filled `SendDot`.
    painter.circle_filled(to, KNOB_SIZE * 0.12, egui::Color32::WHITE);

    let span = to.y - from.y;
    let static_sag = (span.abs() * 0.28).clamp(14.0, 50.0);
    egui::pos2(
        (from.x + to.x) * 0.5 + static_sag + pluck_offset,
        (from.y + to.y) * 0.5,
    )
}

impl SlimphonicApp {
    pub(crate) fn draw_mixer(&mut self, ctx: &egui::Context) {
        // Whether any VU meter still has something to animate; once dark
        // and stopped, stop requesting continuous repaints.
        let mut any_vu_signal = self.playing;
        // Every track targeted by an Automation track, computed before the
        // row loop borrows `self.tracks`; shown whenever connected, not
        // only while a clip covers the playhead.
        let automated_volume_tracks: std::collections::HashSet<u64> = self
            .tracks
            .iter()
            .filter(|t| t.kind == crate::TrackKind::Automation)
            .flat_map(|t| t.automation_targets.iter().copied())
            .filter_map(|target| match Some(target) {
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
            .flat_map(|t| t.automation_targets.iter().copied())
            .filter_map(|target| match Some(target) {
                Some(parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::TrackStrip(id),
                    1,
                )) => Some(id),
                _ => None,
            })
            .collect();
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
        // No margin on the panel itself: its two sub-panes (the scrolling
        // strips, the Master pane) carry their own, so the Master pane can
        // reach the window's bottom edge exactly like the effects pane.
        let side_panel_frame =
            egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::ZERO);
        let inner_frame = egui::Frame::none().inner_margin(egui::Margin::same(8.0));

        // Every endpoint's screen position, for the rope pass after the
        // panel (which paints on an unclipped layer).
        let mut track_endpoint_positions: std::collections::HashMap<u64, egui::Pos2> =
            std::collections::HashMap::new();
        let mut master_endpoint_pos: Option<egui::Pos2> = None;
        // Which track is having a cable pulled out, so exactly one widget
        // claims `already_pulling`.
        let dragging_source_id = match &self.dragging {
            Some(DragPayload::RouteConnection { source_track_id }) => Some(*source_track_id),
            _ => None,
        };
        // The selected track's outgoing edges, snapshotted before the row
        // loop.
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
        // Applied after the panel: add/remove/edit a connection or select a
        // track. The `f32` is the new edge's gain: `100.0` for a normal
        // route, `0.0` for "Sidechain to this track" (inaudible; the rope
        // dims).
        let mut new_connection: Option<(u64, RouteTarget, f32)> = None;
        let mut removed_connection: Option<(u64, RouteTarget)> = None;
        // A `Vec`: a track row and Master can both write in one frame, and
        // one slot let Master clobber the row's write.
        let mut new_edge_gains: Vec<(u64, RouteTarget, f32)> = Vec::new();
        let mut select_track_idx: Option<usize> = None;
        let mut select_master = false;
        // A right-click this frame, checked against the drawn ropes after.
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
                // Master in its own frameless bottom pane: level with the
                // Filters & Effects pane (same height, same bottom edge),
                // yet still part of the Mixer to the eye -- no box, only
                // the pane's own separator line above it.
                egui::TopBottomPanel::bottom("mixer_master_pane")
                    .frame(inner_frame)
                    .resizable(false)
                    // The pane's own line runs edge to edge and read as a
                    // box; the plain `ui.separator()` below is inset by
                    // the margin like the strips' own separators.
                    .show_separator_line(false)
                    // Taller than the effects pane by exactly what puts the
                    // inset separator's line level with that pane's own top
                    // line: the pane margin plus half the separator's spacing.
                    .exact_height(
                        super::effects_ui::effects_pane_height(ctx) + MASTER_PANE_LINE_OFFSET,
                    )
                    .show_inside(ui, |ui| {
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
                        let master_label_response =
                            ui.add(egui::Label::new("Master").sense(egui::Sense::click()));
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
                        let master_held_db_l =
                            self.master_vu_peak_hold_l.update(master_l, master_dt);
                        let master_held_db_r =
                            self.master_vu_peak_hold_r.update(master_r, master_dt);
                        let (master_pan_vu_fill, master_pan_vu_clipping, master_pan_vu_t) =
                            vu_fill_and_clip(master_held_db_l, theme::palette().waveform_selected);
                        let (master_vol_vu_fill, master_vol_vu_clipping, master_vol_vu_t) =
                            vu_fill_and_clip(master_held_db_r, theme::palette().waveform_selected);
                        if master_pan_vu_t > 0.0 || master_vol_vu_t > 0.0 {
                            any_vu_signal = true;
                        }

                        let mut master_pan_rect = egui::Rect::NOTHING;
                        let mut master_vol_rect = egui::Rect::NOTHING;
                        let mut master_endpoint_rect = egui::Rect::NOTHING;
                        let master_row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                            master_pan_rect = vu_knob_ui(
                                ui,
                                egui::Id::new("master_pan"),
                                &mut self.master_pan,
                                0.0,
                                100.0,
                                KnobSize::L,
                                crate::DEFAULT_PAN,
                                crate::ui::HOST_PERCENT_FORMAT,
                                Some(master_pan_vu_fill),
                                master_pan_vu_clipping,
                                None,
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
                                Some(master_vol_vu_fill),
                                master_vol_vu_clipping,
                                None,
                            )
                            .rect;

                            // Master is a destination only: a receiving Knob or empty.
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
                            // Never `SendDot`, so `send_color` is unused.
                            let (endpoint_response, _) = routing_endpoint_ui(
                                ui,
                                egui::Id::new("master_endpoint"),
                                &mut endpoint_value,
                                false,
                                false,
                                editable,
                                master_visual,
                                egui::Color32::WHITE,
                            );
                            let endpoint_rect = endpoint_response.rect;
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
                        // A click on the chart cycles its mode *and* selects
                        // Master, like a click anywhere else in the pane.
                        let chart_clicked = draw_master_loudness_chart(
                            ui,
                            &mut self.master_chart_mode,
                            &mut self.master_chart_history,
                            &mut self.master_chart_reading_hold,
                            &mut self.master_chart_smoother,
                            master_dt,
                            chart_time,
                            chart_readings,
                            master_pan_rect,
                            master_vol_rect,
                            master_endpoint_rect,
                        );
                        // Hit-tested against the whole Master row, not just the
                        // small knob — same reasoning as a track row above.
                        if let Some(DragPayload::RouteConnection { source_track_id }) =
                            &self.dragging
                        {
                            if pointer_released {
                                if let Some(pos) = pointer_pos {
                                    if master_row_rect.contains(pos) {
                                        new_connection =
                                            Some((*source_track_id, RouteTarget::Master, 100.0));
                                    }
                                }
                            }
                        }
                        if master_label_response.clicked() || master_box_click || chart_clicked {
                            select_master = true;
                        }
                    });

                egui::CentralPanel::default()
                    .frame(inner_frame)
                    .show_inside(ui, |ui| {
                        ui.add_space(4.0);
                        ui.strong("Mixer");
                        ui.separator();

                        egui::ScrollArea::vertical()
                            .id_salt("mixer_scroll")
                            .max_height(ui.available_height())
                            .vertical_scroll_offset(self.tracks_scroll_y)
                            .show(ui, |ui| {
                                // Explicit, tight, and identical to the Tracks
                                // pane's own — see `ROW_GAP`'s own doc comment.
                                ui.spacing_mut().item_spacing.y = ROW_GAP;

                                // The same `row_frame` call as the ruler, so row 0
                                // lines up exactly with the track list.
                                row_frame(ui, RULER_HEIGHT, |ui| {
                                    ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), RULER_HEIGHT),
                                        egui::Sense::hover(),
                                    );
                                });

                                for (i, track) in self.tracks.iter_mut().enumerate() {
                                    // An Automation track has no strip, but still an
                                    // empty row so later rows stay aligned.
                                    if track.kind == crate::TrackKind::Automation {
                                        row_frame(ui, ROW_HEIGHT, |_ui| {});
                                        continue;
                                    }
                                    let already_selected =
                                        self.selected_track == Some(i) && !self.master_selected;
                                    let is_selected_sender =
                                        already_selected && !track.route_targets.is_empty();
                                    // A receiving endpoint reflects only the selected
                                    // track's edge into it; other connections have no
                                    // rope drawn and read as empty.
                                    let edge_idx = selected_edges
                                        .iter()
                                        .position(|e| e.target == RouteTarget::Track(track.id));
                                    // The selected row is never a receiving Knob, or
                                    // a new cable could never start from it.
                                    let visual = if !already_selected && edge_idx.is_some() {
                                        EndpointVisual::Knob
                                    } else if is_selected_sender {
                                        EndpointVisual::SendDot
                                    } else {
                                        EndpointVisual::EmptyCircle
                                    };
                                    let editable = matches!(visual, EndpointVisual::Knob)
                                        && edge_idx.is_some();
                                    let mut endpoint_value = edge_idx
                                        .map(|idx| selected_edges[idx].gain)
                                        .unwrap_or(100.0);
                                    // A receiving Knob is only its gain control.
                                    let allow_cable_pull = !matches!(visual, EndpointVisual::Knob);

                                    // VU fill: the track's hue, brightness tracking
                                    // loudness; clipping is the white flicker on top.
                                    // Genuinely stereo -- Pan gets the left channel's
                                    // own reading, Gain the right's, each with its own
                                    // ballistics so one channel's decay never drags the
                                    // other's meter down with it.
                                    let dt = ui.input(|i| i.stable_dt);
                                    let held_db_l =
                                        track.vu_peak_hold_l.update(track.track.level_l_dbfs(), dt);
                                    let held_db_r =
                                        track.vu_peak_hold_r.update(track.track.level_r_dbfs(), dt);
                                    let (pan_vu_fill, pan_vu_clipping, pan_vu_t) =
                                        vu_fill_and_clip(held_db_l, track_color(track));
                                    let (vol_vu_fill, vol_vu_clipping, vol_vu_t) =
                                        vu_fill_and_clip(held_db_r, track_color(track));
                                    if pan_vu_t > 0.0 || vol_vu_t > 0.0 {
                                        any_vu_signal = true;
                                    }

                                    // Hoisted out of the row closure for the context
                                    // menu.
                                    let mut endpoint_rect = egui::Rect::NOTHING;
                                    let mut endpoint_clicked = false;
                                    let row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                                        // Both knobs read/write through
                                        // `parameters::Parameter`; the widgets need a local
                                        // `&mut f32`, written back only on change.
                                        let pan_param = parameters::track_pan(track);
                                        let mut pan_value = pan_param.get();
                                        let pan_response = vu_knob_ui(
                                            ui,
                                            egui::Id::new(("mixer_pan", i)),
                                            &mut pan_value,
                                            pan_param.min,
                                            pan_param.max,
                                            KnobSize::L,
                                            pan_param.default,
                                            pan_param.format,
                                            Some(pan_vu_fill),
                                            pan_vu_clipping,
                                            None,
                                        );
                                        if pan_response.changed() {
                                            // Latched before the write; see
                                            // `parameters::apply_user_edit`.
                                            track.track.pan_control.latch_automation_override();
                                            pan_param.set(pan_value);
                                            parameters::record_resolved_touch(
                                                pan_param.id,
                                                pan_param.display_name.clone(),
                                            );
                                        }
                                        // A manual edit wins over automation for the pass.
                                        if pan_response.drag_started() {
                                            track.track.set_pan_user_controlled(true);
                                        } else if pan_response.drag_stopped() {
                                            track.track.set_pan_user_controlled(false);
                                        }
                                        if automated_pan_tracks.contains(&track.id) {
                                            draw_under_automation_ring(
                                                ui,
                                                &pan_response,
                                                &track.track.pan_control,
                                            );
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
                                            Some(vol_vu_fill),
                                            vol_vu_clipping,
                                            None,
                                        );
                                        if volume_response.changed() {
                                            // Latched before the write; see
                                            // `parameters::apply_user_edit`.
                                            track.track.volume_control.latch_automation_override();
                                            volume_param.set(volume_value);
                                            parameters::record_resolved_touch(
                                                volume_param.id,
                                                volume_param.display_name.clone(),
                                            );
                                        }
                                        if volume_response.drag_started() {
                                            track.track.set_volume_user_controlled(true);
                                        } else if volume_response.drag_stopped() {
                                            track.track.set_volume_user_controlled(false);
                                        }
                                        if automated_volume_tracks.contains(&track.id) {
                                            draw_under_automation_ring(
                                                ui,
                                                &volume_response,
                                                &track.track.volume_control,
                                            );
                                        }

                                        let already_pulling = dragging_source_id == Some(track.id);
                                        let (endpoint_response, pulling_cable) =
                                            routing_endpoint_ui(
                                                ui,
                                                egui::Id::new(("mixer_endpoint", i)),
                                                &mut endpoint_value,
                                                already_pulling,
                                                allow_cable_pull,
                                                editable,
                                                visual,
                                                track_color(track),
                                            );
                                        endpoint_rect = endpoint_response.rect;
                                        endpoint_clicked = endpoint_response.clicked();
                                        if pulling_cable {
                                            self.dragging = Some(DragPayload::RouteConnection {
                                                source_track_id: track.id,
                                            });
                                            if !already_selected {
                                                select_track_idx = Some(i);
                                            }
                                        }
                                        track_endpoint_positions
                                            .insert(track.id, endpoint_rect.center());
                                    });
                                    if editable {
                                        new_edge_gains.push((
                                            selected_source_id.unwrap(),
                                            RouteTarget::Track(track.id),
                                            endpoint_value,
                                        ));
                                    }

                                    // The whole row is a drop target and a click
                                    // selects the track. Registered before the
                                    // connector's right-click interact: egui gives an
                                    // overlap to the widget added last, and ordered
                                    // second this catcher swallowed the connector's
                                    // clicks (confirmed with a standalone repro).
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
                                        || endpoint_clicked
                                    {
                                        select_track_idx = Some(i);
                                    }

                                    // Right-click an empty connector on another
                                    // track: "Route" (full gain) or "Sidechain"
                                    // (zero gain) without dragging. Never from Master.
                                    if !already_selected
                                        && matches!(visual, EndpointVisual::EmptyCircle)
                                    {
                                        if let Some(source_id) = selected_source_id {
                                            let ctx_response = ui.interact(
                                                endpoint_rect,
                                                egui::Id::new(("mixer_endpoint_ctx", i)),
                                                egui::Sense::click(),
                                            );
                                            // Added last, this catches the
                                            // connector's left click too: it
                                            // selects the track, as the row does.
                                            if ctx_response.clicked() {
                                                select_track_idx = Some(i);
                                            }
                                            ctx_response.context_menu(|ui| {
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
                    });
            });

        // A click in the Mixer unloads the clip cursor (see `loaded_clip`).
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
                    // Freshly plugged in: claim the one spring slot pre-loaded with a
                    // displacement, so it wobbles and settles.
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

        #[cfg(test)]
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new(ENDPOINT_PROBE_ID),
                track_endpoint_positions.clone(),
            )
        });

        // Ropes only while a real track is selected, plus the live cable
        // being pulled; on an unclipped layer.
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
                    // Dimmed to 30% at zero gain: carrying signal you won't
                    // hear (a sidechain feed).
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

                    // An invisible drag handle at the belly to pluck it; only
                    // one rope's spring is tracked at a time.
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
                                // Damped spring back to rest.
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
            // Nothing to pluck any more: reset the spring.
            self.rope_pluck_key = None;
            self.rope_pluck_offset = 0.0;
            self.rope_pluck_velocity = 0.0;
        }

        // The live cable, its end eased toward the cursor by a chase
        // spring; display only, never touching the drop itself.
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
            // Drag ended: reset for the next one.
            self.drag_cable_visual_pos = None;
            self.drag_cable_velocity = egui::Vec2::ZERO;
        }

        if let Some((source_id, target)) = removed_connection {
            if let Some(track) = self.tracks.iter_mut().find(|c| c.id == source_id) {
                track.route_targets.retain(|e| e.target != target);
            }
            ctx.request_repaint();
        }

        // Smooth repaints while any meter is lit; otherwise a slow cadence,
        // since the Master chart keeps scrolling regardless.
        let repaint_after = if any_vu_signal {
            std::time::Duration::from_millis(33)
        } else {
            std::time::Duration::from_millis(150)
        };
        ctx.request_repaint_after(repaint_after);
    }
}

/// The three readings the Master chart can show, taken once per frame.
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

/// How far back the Master chart's window reaches.
const MASTER_CHART_WINDOW_SECONDS: f64 = 5.0;
/// The chart's minimum height; it grows to fill the Master pane.
const MASTER_CHART_HEIGHT: f32 = 40.0;
/// How much taller the Master pane is than the Filters & Effects pane:
/// its inner margin (8) plus half a `ui.separator()`'s spacing (3), so
/// the inset separator line lands level with the effects pane's top
/// line, which egui draws at that pane's very top edge.
const MASTER_PANE_LINE_OFFSET: f32 = 8.0 + 3.0;
/// The chart's vertical dB range; quieter reads as a flat floor.
const MASTER_CHART_DB_FLOOR: f32 = -60.0;
const MASTER_CHART_DB_CEIL: f32 = 6.0;

/// The Master loudness-history chart under the knob row, as wide as the
/// two knobs, reading right-aligned under the endpoint. A click cycles
/// `*mode` and clears `*history`; returns whether it was clicked. The
/// plotted line is `smoother`'s output (instant up, eased down), not
/// the raw per-frame reading.
#[allow(clippy::too_many_arguments)]
fn draw_master_loudness_chart(
    ui: &mut egui::Ui,
    mode: &mut MasterChartMode,
    history: &mut std::collections::VecDeque<(f64, f32)>,
    reading_hold: &mut metering::PeakHold,
    smoother: &mut metering::AsymmetricSmoother,
    dt_seconds: f32,
    now: f64,
    readings: MasterChartReadings,
    pan_rect: egui::Rect,
    vol_rect: egui::Rect,
    endpoint_rect: egui::Rect,
) -> bool {
    if pan_rect == egui::Rect::NOTHING || vol_rect == egui::Rect::NOTHING {
        return false;
    }
    let current = readings.for_mode(*mode);
    let plotted = smoother.update(current, dt_seconds);
    history.push_back((now, plotted));
    while history
        .front()
        .is_some_and(|&(t, _)| now - t > MASTER_CHART_WINDOW_SECONDS)
    {
        history.pop_front();
    }

    let width = (vol_rect.max.x - pan_rect.min.x).max(1.0);
    // Fills whatever the Master pane has left under the knob row.
    let height = ui.available_height().max(MASTER_CHART_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    // Pin the rect to `pan_rect.min.x` explicitly.
    let rect = egui::Rect::from_min_size(egui::pos2(pan_rect.min.x, rect.min.y), rect.size());

    if response.clicked() {
        *mode = mode.next();
        history.clear();
        // A new mode has a different scale: restart the held reading and
        // the plotted line.
        smoother.reset();
        history.push_back((now, smoother.update(readings.for_mode(*mode), dt_seconds)));
        *reading_hold = metering::PeakHold::new(
            metering::MASTER_CHART_READING_HOLD_SECONDS,
            metering::MASTER_CHART_READING_DECAY_DB_PER_SECOND,
        );
    }
    let held_reading = reading_hold.update(current, dt_seconds);

    // One fixed color regardless of mode (per-mode colors were tried),
    // the same highlight every active widget uses.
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
        // A filled area chart in one translucent fill.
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
    // Under the endpoint connector, nudged right of center.
    painter.text(
        egui::pos2(endpoint_rect.center().x + 4.0, rect.min.y + 3.0),
        egui::Align2::CENTER_TOP,
        reading_text,
        egui::FontId::proportional(10.0),
        color,
    );
    response.clicked()
}

#[cfg(test)]
mod endpoint_click_tests {
    use super::*;
    use crate::InstrumentKind;

    fn frame(app: &mut SlimphonicApp, ctx: &egui::Context, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.draw_mixer(ctx));
    }

    fn click(app: &mut SlimphonicApp, ctx: &egui::Context, track_idx: usize) {
        let id = app.tracks[track_idx].id;
        let pos = ctx
            .data(|d| {
                d.get_temp::<std::collections::HashMap<u64, egui::Pos2>>(egui::Id::new(
                    ENDPOINT_PROBE_ID,
                ))
            })
            .and_then(|m| m.get(&id).copied())
            .expect("the endpoint was drawn");
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(app, ctx, vec![button(false)]);
        frame(app, ctx, Vec::new());
    }

    /// An unconnected connector (with its right-click menu on top) and a
    /// receiving one (a gain knob) both select their track on a click.
    #[test]
    fn clicking_a_connector_selects_its_track() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let a = app.add_track(InstrumentKind::Bus);
        let b = app.add_track(InstrumentKind::Bus);
        let c = app.add_track(InstrumentKind::Bus);
        let b_id = app.tracks[b].id;
        app.tracks[a].route_targets.push(RouteEdge {
            target: RouteTarget::Track(b_id),
            gain: 50.0,
        });
        app.select_track(a);
        frame(&mut app, &ctx, Vec::new());
        frame(&mut app, &ctx, Vec::new());

        click(&mut app, &ctx, c);
        assert_eq!(app.selected_track, Some(c), "an empty connector");

        app.select_track(a);
        frame(&mut app, &ctx, Vec::new());
        click(&mut app, &ctx, b);
        assert_eq!(app.selected_track, Some(b), "a receiving gain knob");
        let edge = app.tracks[a]
            .route_targets
            .iter()
            .find(|e| e.target == RouteTarget::Track(b_id))
            .expect("the edge survives");
        assert_eq!(edge.gain, 50.0, "a click edits nothing");
    }
}
