//! Track-bound automation UI — phase 4 of `plans/D.Automation.md`. One
//! row per `automation::AutomationTrack`, drawn at the bottom of the
//! Tracks pane (`ui/tracks.rs` calls `draw_automation_tracks` once,
//! right after its own track list and "+ Add" track slot, inside the
//! same scroll area so they share its scrollbar): a "connect" target
//! picker, the track's own name, and a line-graph lane with point
//! editing — click empty lane space to add a point (creating a new clip
//! there first if nothing already covers that position), drag a point to
//! move it, double-click a point to delete it, right-click a point to
//! change the curve segment leading into it.
//!
//! Deliberate scope limits, each easy to lift later:
//! - The target picker only offers a track's built-in Volume/Pan, not
//!   its plugin parameters — `mix_callback` (`audio.rs`) doesn't resolve
//!   `ParameterId::PluginParam` writes yet (see that phase's own note in
//!   `parameters.rs`), so offering one here would silently do nothing
//!   once automated.
//! - The drawn curve always renders as straight segments between points,
//!   even for `CurveKind::Smooth` (which really eases) — a cosmetic
//!   simplification only; `automation::evaluate_track` (what actually
//!   drives the parameter during playback) already implements the real
//!   easing.
//! - No reordering/removal gesture for automation tracks yet (real
//!   tracks have drag-to-reorder and a right-click-to-remove menu) —
//!   automation tracks are new enough, and few enough at once, that this
//!   wasn't worth building alongside everything else here.

use eframe::egui;

use crate::automation::{AutomationClip, AutomationPoint, AutomationTrack, CurveKind};
use crate::parameters::{self, ParameterId};
use crate::ui::TimelineView;
use crate::{row_frame, theme, SlimphonyApp, KNOB_SIZE, MUTE_COL_WIDTH, NAME_COL_WIDTH, REORDER_HANDLE_WIDTH, ROW_GAP, ROW_HEIGHT};

/// A point's own on-screen hit target, square and centered on it — big
/// enough to grab reliably with a mouse, small enough not to overlap its
/// neighbors on a normally-zoomed lane.
const POINT_HIT_SIZE: f32 = 10.0;

/// Default span a freshly clicked-into-existence clip gets — one bar at
/// the common 4/4 case; not tied to the project's actual time signature
/// since a clip's own length is just a starting point the user can
/// already drag-resize like any other clip once phase 4 grows that
/// gesture (not yet — see this module's own doc comment).
const DEFAULT_NEW_CLIP_LENGTH_BEATS: f32 = 4.0;

/// This target's own display label ("Kick — Volume") and, for a bound
/// target, the live value range the lane's y-axis should map to — looked
/// up from `params` (the full registry — `parameters::list_parameters`
/// — snapshotted once before the automation-track loop below, same
/// reason `draw_automation_tracks` computes it up front rather than
/// re-querying live per row: it needs `&self.tracks`, which can't be
/// borrowed at the same time the loop mutably borrows `self.
/// automation_tracks`, but a `Parameter`'s own accessor is independent
/// of `self.tracks`'s lifetime once built, so the snapshot works fine
/// used from inside that loop). `None` for an unbound target, or one
/// pointing at a parameter that no longer exists (its track got
/// deleted, in principle — deleting a track already clears the target
/// that pointed at it, but this stays defensive rather than assuming
/// that's the only way to get here).
fn target_info(target: Option<ParameterId>, params: &[parameters::Parameter]) -> (String, Option<(f32, f32)>) {
    let Some(target) = target else { return ("Not connected".to_string(), None) };
    match params.iter().find(|p| p.id == target) {
        Some(p) => (p.display_name.clone(), Some((p.min, p.max))),
        None => ("(missing)".to_string(), None),
    }
}

impl SlimphonyApp {
    /// Draws every automation track's own row, and the "+ Add Automation
    /// Track" row after them — called once by `draw_central_panel`
    /// (`ui/tracks.rs`), inside the same vertical `ScrollArea` and using
    /// the same `view` (shared horizontal scroll/zoom) its own track
    /// rows just drew with, so everything stays aligned and scrolls
    /// together.
    pub(crate) fn draw_automation_tracks(&mut self, ui: &mut egui::Ui, view: TimelineView) {
        // Only the built-in Volume/Pan entries are offered as targets
        // (see this module's own doc comment on why plugin params are
        // excluded for now) — `list_parameters` already emits every
        // track's own entries adjacent to each other, so this flat,
        // filtered list already reads as "grouped by track, then by
        // parameter" per the plan's own picker spec, no nested submenu
        // needed.
        let params: Vec<parameters::Parameter> = parameters::list_parameters(&self.tracks).into_iter().filter(|p| matches!(p.id, ParameterId::TrackVolume(_) | ParameterId::TrackPan(_))).collect();
        let pointer_pos = ui.input(|i| i.pointer.interact_pos());
        let primary_clicked = ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Primary));
        let secondary_clicked = ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Secondary));

        for auto_track in &mut self.automation_tracks {
            ui.push_id(("automation_row", auto_track.id), |ui| {
                row_frame(ui, ROW_HEIGHT, |ui| {
                    ui.allocate_exact_size(egui::vec2(REORDER_HANDLE_WIDTH, ROW_HEIGHT), egui::Sense::hover());

                    let (target_label, value_range) = target_info(auto_track.target, &params);
                    let prefix_rect = ui.allocate_exact_size(egui::vec2(KNOB_SIZE + NAME_COL_WIDTH, ROW_HEIGHT), egui::Sense::hover()).0;
                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(prefix_rect), |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.menu_button("🔗", |ui| {
                                ui.set_min_width(180.0);
                                ui.weak(&target_label);
                                ui.separator();
                                for param in &params {
                                    if ui.button(format!("{} ({})", param.display_name, param.format.display(param.get()))).clicked() {
                                        auto_track.target = Some(param.id);
                                        ui.close_menu();
                                    }
                                }
                                if auto_track.target.is_some() {
                                    ui.separator();
                                    if ui.button("Disconnect").clicked() {
                                        auto_track.target = None;
                                        ui.close_menu();
                                    }
                                }
                            })
                            .response
                            .on_hover_text(format!("Connected to: {target_label}"));
                            ui.add(egui::Label::new(egui::RichText::new(&auto_track.name).small()).truncate());
                        });
                    });

                    ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, ROW_HEIGHT), egui::Sense::hover());

                    let (lane_rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), egui::Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(lane_rect, 2.0, ui.visuals().extreme_bg_color);

                    // No target yet: the lane's still editable (per the
                    // plan's own edge case — "clips just don't affect
                    // playback until a target is set"), just against an
                    // arbitrary 0..100 range since there's no real
                    // parameter to size it to.
                    let (value_min, value_max) = value_range.unwrap_or((0.0, 100.0));
                    let value_to_y = |v: f32| -> f32 {
                        let t = ((v - value_min) / (value_max - value_min).max(f32::EPSILON)).clamp(0.0, 1.0);
                        lane_rect.bottom() - t * lane_rect.height()
                    };
                    let y_to_value = |y: f32| -> f32 { value_min + ((lane_rect.bottom() - y) / lane_rect.height().max(1.0)).clamp(0.0, 1.0) * (value_max - value_min) };
                    let color = theme::palette().waveform_selected;

                    // Every point's own screen-space hit rect, computed
                    // once up front (needed both to draw them and to
                    // decide, below, whether a lane-wide click landed on
                    // one of them rather than empty space).
                    struct PointHit {
                        clip_index: usize,
                        point_index: usize,
                        rect: egui::Rect,
                    }
                    let mut hits: Vec<PointHit> = Vec::new();
                    for (clip_index, clip) in auto_track.clips.iter().enumerate() {
                        let band_x0 = view.beat_to_x(lane_rect, clip.start_beats).max(lane_rect.left());
                        let band_x1 = view.beat_to_x(lane_rect, clip.start_beats + clip.length_beats).min(lane_rect.right());
                        if band_x1 > band_x0 {
                            painter.rect_filled(egui::Rect::from_x_y_ranges(band_x0..=band_x1, lane_rect.y_range()), 0.0, color.gamma_multiply(0.08));
                        }
                        // The curve itself: straight segments between
                        // consecutive points (see this module's own doc
                        // comment on why `Smooth` isn't drawn eased).
                        // `Hold` instead draws as a step — flat at the
                        // earlier point's value, then a vertical jump
                        // right at the later point's own time.
                        for w in clip.points.windows(2) {
                            let (a, b) = (&w[0], &w[1]);
                            let (ax, ay) = (view.beat_to_x(lane_rect, a.time_beats), value_to_y(a.value));
                            let (bx, by) = (view.beat_to_x(lane_rect, b.time_beats), value_to_y(b.value));
                            match a.curve {
                                CurveKind::Hold => {
                                    painter.line_segment([egui::pos2(ax, ay), egui::pos2(bx, ay)], egui::Stroke::new(1.5_f32, color));
                                    painter.line_segment([egui::pos2(bx, ay), egui::pos2(bx, by)], egui::Stroke::new(1.5_f32, color));
                                }
                                CurveKind::Linear | CurveKind::Smooth => {
                                    painter.line_segment([egui::pos2(ax, ay), egui::pos2(bx, by)], egui::Stroke::new(1.5_f32, color));
                                }
                            }
                        }
                        for (point_index, point) in clip.points.iter().enumerate() {
                            let center = egui::pos2(view.beat_to_x(lane_rect, point.time_beats), value_to_y(point.value));
                            painter.circle_filled(center, 3.0, color);
                            painter.circle_stroke(center, 3.0, egui::Stroke::new(1.0_f32, egui::Color32::WHITE));
                            hits.push(PointHit { clip_index, point_index, rect: egui::Rect::from_center_size(center, egui::vec2(POINT_HIT_SIZE, POINT_HIT_SIZE)) });
                        }
                    }

                    // Per-point interaction: drag to move, double-click
                    // to delete, right-click to cycle its curve.
                    let mut delete: Option<(usize, usize)> = None;
                    let mut cycle_curve: Option<(usize, usize)> = None;
                    let mut hit_this_frame = false;
                    for hit in &hits {
                        let point_id = ui.id().with(("automation_point", hit.clip_index, hit.point_index));
                        let response = ui.interact(hit.rect, point_id, egui::Sense::click_and_drag());
                        if response.hovered() || response.dragged() {
                            hit_this_frame |= pointer_pos.is_some_and(|p| hit.rect.contains(p));
                        }
                        if response.dragged() {
                            let delta = response.drag_delta();
                            if let Some(clip) = auto_track.clips.get_mut(hit.clip_index) {
                                let clip_start = clip.start_beats;
                                let clip_end = clip.start_beats + clip.length_beats;
                                if let Some(point) = clip.points.get_mut(hit.point_index) {
                                    let beat_delta = delta.x / lane_rect.width().max(1.0) * view.visible_beats();
                                    point.time_beats = (point.time_beats + beat_delta).clamp(clip_start, clip_end);
                                    point.value = (point.value - delta.y / lane_rect.height().max(1.0) * (value_max - value_min)).clamp(value_min, value_max);
                                }
                            }
                        }
                        if response.double_clicked() {
                            delete = Some((hit.clip_index, hit.point_index));
                        }
                        let right_clicked_here = secondary_clicked && pointer_pos.is_some_and(|p| hit.rect.contains(p));
                        if right_clicked_here {
                            cycle_curve = Some((hit.clip_index, hit.point_index));
                        }
                    }
                    if let Some((clip_index, point_index)) = delete {
                        if let Some(clip) = auto_track.clips.get_mut(clip_index) {
                            if point_index < clip.points.len() {
                                clip.points.remove(point_index);
                            }
                        }
                    }
                    if let Some((clip_index, point_index)) = cycle_curve {
                        if let Some(point) = auto_track.clips.get_mut(clip_index).and_then(|c| c.points.get_mut(point_index)) {
                            point.curve = match point.curve {
                                CurveKind::Linear => CurveKind::Hold,
                                CurveKind::Hold => CurveKind::Smooth,
                                CurveKind::Smooth => CurveKind::Linear,
                            };
                        }
                    }
                    // Keep every clip's own points sorted by time after
                    // a drag might have reordered them — `evaluate_track`
                    // relies on that ordering.
                    for clip in &mut auto_track.clips {
                        clip.points.sort_by(|a, b| a.time_beats.total_cmp(&b.time_beats));
                    }

                    // A plain click on empty lane space (not on any
                    // point's own hit rect, checked manually above,
                    // since overlapping `ui.interact` calls don't
                    // exclude each other automatically) adds a point —
                    // to whichever clip already covers that time, or to
                    // a freshly created one if nothing does.
                    if primary_clicked && !hit_this_frame {
                        if let Some(pos) = pointer_pos.filter(|p| lane_rect.contains(*p)) {
                            let click_beat = view.x_to_beat(lane_rect, pos.x);
                            let click_value = y_to_value(pos.y);
                            let covering = auto_track.clips.iter_mut().find(|c| click_beat >= c.start_beats && click_beat < c.start_beats + c.length_beats);
                            match covering {
                                Some(clip) => {
                                    clip.points.push(AutomationPoint { time_beats: click_beat, value: click_value, curve: CurveKind::Linear });
                                    clip.points.sort_by(|a, b| a.time_beats.total_cmp(&b.time_beats));
                                }
                                None => {
                                    // Don't run into the next existing
                                    // clip (lanes are non-overlapping) —
                                    // shrink the new one to fit the gap
                                    // if it's narrower than the default.
                                    let next_start = auto_track.clips.iter().map(|c| c.start_beats).filter(|&s| s > click_beat).fold(f32::INFINITY, f32::min);
                                    let length = (next_start - click_beat).clamp(0.25, DEFAULT_NEW_CLIP_LENGTH_BEATS);
                                    auto_track.clips.push(AutomationClip {
                                        id: auto_track.clips.iter().map(|c| c.id).max().unwrap_or(0) + 1,
                                        start_beats: click_beat,
                                        length_beats: length,
                                        points: vec![AutomationPoint { time_beats: click_beat, value: click_value, curve: CurveKind::Linear }],
                                    });
                                }
                            }
                        }
                    }
                });
            });
        }

        ui.add_space(ROW_GAP);
        let add_rect = row_frame(ui, ROW_HEIGHT, |ui| {
            ui.allocate_exact_size(egui::vec2(REORDER_HANDLE_WIDTH, ROW_HEIGHT), egui::Sense::hover());
            ui.allocate_exact_size(egui::vec2(KNOB_SIZE, ROW_HEIGHT), egui::Sense::hover());
            if ui.button("+ Add automation track").clicked() {
                let id = self.next_automation_track_id;
                self.next_automation_track_id += 1;
                self.automation_tracks.push(AutomationTrack::new(id, format!("Automation {}", id + 1)));
            }
            ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), egui::Sense::hover());
        });
        let _ = add_rect;
    }
}
