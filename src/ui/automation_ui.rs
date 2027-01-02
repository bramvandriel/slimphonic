//! The automation clip editor window, one native OS window per open
//! library clip (mirroring `draw_piano_roll_windows`): a beat ruler and
//! grid with the shared zoom/scroll machinery, a fixed `0..100%` grid of
//! the target knob's travel in place of piano keys (never the target's
//! own values: the curve is where the knob is turned to, whatever the
//! knob's taper). Double-click the curve itself to add a point there, past the last point to
//! add a new last one (the clip grows to it), a point to type its
//! value; drag a point to move it (clamped between its neighbors; the
//! first point only moves in value); right-click an interior point
//! to delete it; drag on the curve (not on a point) to bend that
//! segment's tension. The row UI lives in `ui/tracks.rs` like every
//! other track kind. The gestures and the curve drawing
//! (`edit_curve_points`, `paint_curve`) work on a bare point list, so the
//! Wummsgeber's cycle view edits its shape with the same code.

use eframe::egui;

use super::list_click::{list_click, ListClick};
use crate::automation::{self, AutomationLibraryClip, AutomationPoint, ClipDomain, ClipMode};
use crate::project::pieces::PieceName;
use crate::ui::editor_profile::EditorProfile;
use crate::ui::file_browser::placed_clip_color;
use crate::ui::point_menu::{draw_point_menu, PointMenu, PointMenuOutcome, ValueAxis};
use crate::ui::widgets::{drag_point_2d, name_field, undo_redo_controls, NAME_FIELD_WIDTH};
use crate::ui::window_placement::EditorWindow;
use crate::ui::{
    apply_timeline_pan, apply_timeline_zoom, draw_beat_grid, draw_horizontal_scrollbar,
    grid_snap_controls, non_primary_button_held, TimelineView, OVERSCROLL_BARS,
};
use crate::{texts, theme, SlimphonicApp};

/// Pixel radius within which a press grabs an existing point.
pub(crate) const POINT_HIT_RADIUS: f32 = 9.0;
/// Vertical pixel distance within which a press bends the curve rather
/// than adding a point.
pub(crate) const LINE_HIT_DISTANCE: f32 = 10.0;
/// Samples per segment for drawing and hit-testing.
const CURVE_SAMPLES_PER_SEGMENT: usize = 24;
/// The value axis's grid, in steps over 0..100 %: the vertical snap
/// grid, the horizontal one being the beat grid.
const VALUE_GRID_STEPS: u32 = 10;

/// The Tracks-pane lane's own, much tighter hit radius for grabbing a
/// point (`ui/tracks.rs`'s gesture code): a lane clip's box shares its
/// pixels with drag/resize/remove gestures on the *placement* itself, so
/// a point only wins a press that lands almost exactly on it (`plans/
/// 20260919.WaveformLodAndInlineAutomation.md` Part B).
pub(crate) const LANE_POINT_HIT_RADIUS: f32 = 3.0;
/// The lane's own tight curve-hit distance, same reasoning as
/// `LANE_POINT_HIT_RADIUS`.
pub(crate) const LANE_LINE_HIT_DISTANCE: f32 = 3.0;

impl SlimphonicApp {
    /// The target name of every open automation editor's clip, by clip id:
    /// the first target of the first Automation track placing it.
    fn open_editor_target_names(&self) -> Vec<(u64, String)> {
        let master = self.audio.as_ref().map(|a| a.master_effects.as_ref());
        self.automation_library
            .iter()
            .filter(|clip| clip.show_editor)
            .filter_map(|clip| {
                let target = self
                    .tracks
                    .iter()
                    .filter(|t| t.automation_instances.iter().any(|i| i.clip_id == clip.id))
                    .find_map(|t| t.live_targets().next())?;
                let param = crate::parameters::parameter(&self.tracks, master, target)?;
                Some((clip.id, param.display_name))
            })
            .collect()
    }

    /// The modes each open editor's dropdown offers, by clip id.
    fn open_editor_mode_offers(&self) -> Vec<(u64, automation::ModeOffers)> {
        self.automation_library
            .iter()
            .filter(|c| c.show_editor)
            .map(|c| (c.id, self.automation_clip_mode_offers(c.id)))
            .collect()
    }

    /// Draws every currently-open automation clip editor as its own
    /// native OS window — mirrors `draw_piano_roll_windows`.
    pub(crate) fn draw_automation_editor_windows(&mut self, ctx: &egui::Context) {
        let target_names = self.open_editor_target_names();
        let mut closed_ids: Vec<u64> = Vec::new();
        let daw_grid = self.grid_division;
        // The main timeline's Snap toggle, shared with the editor's own
        // button; copied out around the clip borrow, written back after.
        let mut snap_enabled = self.snap_enabled;
        let mut space_pressed_for: Option<u64> = None;
        // Names typed into an editor's Name field, committed after the loop.
        let mut renames: Vec<(u64, String)> = Vec::new();
        // Modes chosen in an editor's dropdown, applied after the loop the same way.
        let mut mode_changes: Vec<(u64, ClipMode)> = Vec::new();
        let mode_offers = self.open_editor_mode_offers();
        // A tempo clip is Song data: its editor is greyed while another installation holds it.
        let held_song = self.edit_refusal(PieceName::Song);
        let (meter, bpm) = (self.time_sig(), self.tempo_bpm);
        let (tracks, tempo_instances) = (&self.tracks, &self.tempo_row.instances);
        let playing = self.playing;
        let window_placements = &mut self.window_placements;
        // An LFO editor's output, applied after the loop that borrows the library.
        let mut lfo_outputs: Vec<(u64, super::lfo_macher_ui::WindowOutput)> = Vec::new();
        for clip in &mut self.automation_library {
            if !clip.show_editor {
                continue;
            }
            clip.seed_grid_on_first_open(daw_grid);
            let viewport_id = automation_viewport_id(clip.id);
            // A generated clip opens the LFO editor in place of the points editor.
            let generated = clip.is_generated();
            let (title, size) = if generated {
                (
                    format!("LFO-macher — {}", clip.name),
                    super::lfo_macher_ui::measured_window_size(),
                )
            } else {
                let kind = match (clip.domain, clip.mode) {
                    (ClipDomain::Knob, _) => "Automation",
                    (ClipDomain::Tempo, ClipMode::Multiply) => "Tempo adjustment",
                    (ClipDomain::Tempo, _) => "Tempo",
                };
                (format!("{kind} — {}", clip.name), egui::vec2(700.0, 320.0))
            };
            let builder = egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size(size)
                .with_active(true);
            let (window, key) = ((builder, size), EditorWindow::Automation(clip.id));
            let held = held_song
                .as_deref()
                .filter(|_| clip.domain == ClipDomain::Tempo);
            let target_name = target_names
                .iter()
                .find(|(id, _)| *id == clip.id)
                .map(|(_, name)| name.as_str());
            let closed = window_placements.show_editor(ctx, key, viewport_id, window, |ui| {
                let ctx = &ui.ctx().clone();
                // A stopped, untouched editor sleeps; egui repaints it on any input itself.
                if playing || ctx.input(|i| i.pointer.any_down()) {
                    crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion);
                }
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let offers = mode_offers
                        .iter()
                        .find(|(id, _)| *id == clip.id)
                        .map(|(_, o)| o)
                        .expect("an offer for every open editor");
                    crate::ui::widgets::held_scope(ui, held, PieceName::Song, |ui| {
                        if generated {
                            let lfo_ctx = super::lfo_macher_ui::PanelCtx {
                                meter,
                                bpm,
                                accent: placed_clip_color(
                                    ui,
                                    tracks,
                                    tempo_instances,
                                    crate::ClipRef::Automation(clip.id),
                                ),
                                offers: offers.clone(),
                            };
                            lfo_outputs.push((
                                clip.id,
                                super::lfo_macher_ui::window_body(ui, clip, &lfo_ctx),
                            ));
                        } else {
                            let output = draw_automation_clip_editor(
                                ui,
                                clip,
                                &mut snap_enabled,
                                target_name,
                                offers,
                            );
                            if let Some(name) = output.renamed {
                                renames.push((clip.id, name));
                            }
                            if let Some(mode) = output.mode {
                                mode_changes.push((clip.id, mode));
                            }
                        }
                    });
                });
                // Its own OS window, so the main window's Space check never
                // sees this; Space stops or plays the song as in the piano
                // roll (`toggle_song_from_automation_clip`).
                if !ctx.egui_wants_keyboard_input()
                    && ctx.input(|i| i.key_pressed(egui::Key::Space))
                {
                    space_pressed_for = Some(clip.id);
                }
            });
            if closed {
                closed_ids.push(clip.id);
            }
        }
        self.snap_enabled = snap_enabled;
        for (id, output) in lfo_outputs {
            self.apply_lfo_window_output(id, output);
        }
        for (id, name) in renames {
            self.commit_editor_name(EditorWindow::Automation(id), &name);
        }
        for (id, mode) in mode_changes {
            self.set_automation_clip_mode(id, mode);
        }
        if let Some(id) = space_pressed_for {
            self.toggle_song_from_automation_clip(id);
        }
        for id in closed_ids {
            self.close_automation_editor(id);
        }
    }
}

/// An automation clip's editor viewport.
pub(crate) fn automation_viewport_id(clip_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("automation_editor", clip_id))
}

/// The label before a MIDI clip's name field (the piano roll, the Schrittmacher, the
/// Groovebox's baked clip): "Clip name", so it is not read as the track's name.
pub(crate) const CLIP_NAME_LABEL: &str = "Clip name";

/// The label before an automation clip's name field (this editor, the LFO-macher).
pub(crate) const AUTOMATION_NAME_LABEL: &str = "Automation name";

/// The frame of both the value axis and the grid: the same vertical margin, so the two
/// rects span the same y range and the top and bottom labels have room to show whole.
fn axis_frame() -> egui::Frame {
    egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 8))
}

/// What an open editor asks the app to commit once the library is no longer borrowed.
#[derive(Default)]
struct EditorOutput {
    /// A name typed into the Name field.
    renamed: Option<String>,
    /// A mode chosen in the dropdown (one app undo step, `set_automation_clip_mode`).
    mode: Option<ClipMode>,
}

/// The mode's name in the dropdown.
fn mode_name(mode: ClipMode) -> &'static str {
    match mode {
        ClipMode::Absolute => "Absolute",
        ClipMode::Add => "Add",
        ClipMode::Multiply => "Multiply",
    }
}

/// The mode dropdown: the modes `offers` allows, greyed with its reason when locked. Returns
/// a mode chosen other than the clip's own, and the dropdown's rect.
pub(super) fn mode_dropdown(
    ui: &mut egui::Ui,
    clip: &AutomationLibraryClip,
    offers: &automation::ModeOffers,
) -> (Option<ClipMode>, egui::Rect) {
    let mut chosen = clip.mode;
    let mut rect = egui::Rect::NOTHING;
    let mut draw = |ui: &mut egui::Ui, chosen: &mut ClipMode| {
        let response = crate::ui::widgets::dropdown(
            ui,
            ("automation_mode", clip.id),
            crate::ui::widgets::DropdownOpts::new(mode_name(clip.mode)),
            |ui| {
                for &mode in &offers.modes {
                    ui.selectable_value(chosen, mode, mode_name(mode));
                }
            },
        )
        .response;
        rect = response.rect;
        response
    };
    match offers.locked {
        Some(why) => crate::ui::widgets::widget_state_scope_why(
            ui,
            crate::ui::widgets::WidgetState::Inactive,
            why,
            |ui| {
                draw(ui, &mut chosen);
            },
        ),
        None => {
            draw(ui, &mut chosen).on_hover_text(texts::text("automation_editor.mode"));
        }
    }
    ((chosen != clip.mode).then_some(chosen), rect)
}

/// One clip's editor panel: the piano roll's toolbar (name, mode, Grid/Snap,
/// undo/redo), the beat grid, the curve and point/tension editing.
fn draw_automation_clip_editor(
    ui: &mut egui::Ui,
    clip: &mut AutomationLibraryClip,
    snap_enabled: &mut bool,
    target_name: Option<&str>,
    offers: &automation::ModeOffers,
) -> EditorOutput {
    let mut output = EditorOutput::default();
    ui.horizontal(|ui| {
        ui.label(AUTOMATION_NAME_LABEL);
        output.renamed = name_field(
            ui,
            EditorWindow::Automation(clip.id),
            &clip.name,
            NAME_FIELD_WIDTH,
        );
        output.mode = mode_dropdown(ui, clip, offers).0;
        ui.separator();
        grid_snap_controls(
            ui,
            "automation_editor_grid",
            &mut clip.grid_division,
            snap_enabled,
        );
        if let Some((points, mode, length)) = undo_redo_controls(ui, &mut clip.history, || {
            (clip.points.clone(), clip.mode, clip.length_beats)
        }) {
            clip.points = points;
            clip.length_beats = length;
            // A mode the clip's placement no longer offers (it was placed on a lane that
            // refuses it since) stays as it is; the points still come back.
            if offers.modes.contains(&mode) {
                clip.mode = mode;
            }
        }
        if let Some(name) = target_name {
            ui.separator();
            ui.label(egui::RichText::new(name).weak())
                .on_hover_text(EditorProfile::of(clip.domain, clip.mode).hover());
        }
    });
    ui.separator();
    // The precision modifier bypasses snapping for one drag, as in the piano roll.
    let snap = ui
        .input(|i| crate::controls::current().snap(*snap_enabled, &i.modifiers))
        .then(|| editor_snap_grid(clip.grid_division));

    let profile = EditorProfile::of(clip.domain, clip.mode);
    let total_bars = (clip.length_beats / 4.0).max(1.0) + OVERSCROLL_BARS;
    let beats_per_bar = 4.0; // an automation clip has no time signature of its own to snap to
    const VALUE_AXIS_WIDTH: f32 = 36.0;
    // The grid alone: the zoom and pan measure against its width.
    let pane = ui.available_rect_before_wrap();
    let area = pane.with_min_x(pane.left() + VALUE_AXIS_WIDTH);
    apply_timeline_zoom(
        ui.ctx(),
        area,
        total_bars,
        beats_per_bar,
        0.5,
        &mut clip.visible_bars,
        &mut clip.scroll_beats,
    );
    apply_timeline_pan(
        ui.ctx(),
        area,
        total_bars,
        beats_per_bar,
        clip.visible_bars,
        &mut clip.scroll_beats,
    );
    if clip.needs_scroll_reset {
        clip.scroll_beats = 0.0;
        clip.needs_scroll_reset = false;
    }

    const SCROLLBAR_HEIGHT: f32 = 12.0;
    egui::Panel::bottom("automation_editor_scrollbar")
        .exact_size(SCROLLBAR_HEIGHT + 4.0)
        .frame(egui::Frame::new())
        .show_separator_line(false)
        .show_inside(ui, |ui| {
            ui.add_space(2.0);
            let (scrollbar_rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), SCROLLBAR_HEIGHT),
                egui::Sense::hover(),
            );
            draw_horizontal_scrollbar(
                ui,
                scrollbar_rect,
                total_bars,
                beats_per_bar,
                clip.visible_bars,
                &mut clip.scroll_beats,
            );
        });

    egui::Panel::left("automation_value_axis")
        .exact_size(VALUE_AXIS_WIDTH)
        .resizable(false)
        .frame(axis_frame())
        .show_inside(ui, |ui| {
            let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
            let painter = ui.painter();
            for (pct, label) in profile.labels() {
                let y = rect.bottom() - (pct / 100.0) * rect.height();
                painter.text(
                    egui::pos2(rect.right() - 4.0, y),
                    egui::Align2::RIGHT_CENTER,
                    label,
                    egui::FontId::monospace(10.0),
                    ui.visuals().weak_text_color(),
                );
            }
        });

    egui::CentralPanel::default()
        .frame(axis_frame())
        .show_inside(ui, |ui| {
            let view = TimelineView::new(clip.visible_bars, clip.scroll_beats, beats_per_bar);
            let (grid_rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(grid_rect, 0.0, ui.visuals().extreme_bg_color);
            // The value grid (the profile's lines), the midline brightest and the edges
            // next, so the eye finds 50 % first. A knob's values snap to these lines too.
            for pct in profile.grid_lines() {
                let y = grid_rect.bottom() - pct / 100.0 * grid_rect.height();
                let stroke = if pct == 50.0 {
                    ui.visuals().text_color()
                } else if pct == 0.0 || pct == 100.0 {
                    ui.visuals().weak_text_color()
                } else {
                    ui.visuals().weak_text_color().gamma_multiply(0.35)
                };
                painter.hline(grid_rect.x_range(), y, egui::Stroke::new(1.0_f32, stroke));
            }
            // The same subdivision/beat/bar grid the piano roll draws, so the
            // snap grid is visible.
            draw_beat_grid(
                &painter.with_clip_rect(grid_rect),
                grid_rect,
                &view,
                total_bars.ceil() as u32,
                crate::time_signature::TimeSignature::COMMON,
                clip.grid_division,
                ui.visuals(),
            );
            // The clip's own end, past which there's nothing to edit.
            let end_x = view.beat_to_x(grid_rect, clip.length_beats);
            if end_x < grid_rect.right() {
                painter.rect_filled(
                    egui::Rect::from_x_y_ranges(end_x..=grid_rect.right(), grid_rect.y_range()),
                    0.0,
                    egui::Color32::from_black_alpha(90),
                );
            }

            let value_to_y =
                |v: f32| grid_rect.bottom() - (v / 100.0).clamp(0.0, 1.0) * grid_rect.height();
            let y_to_value = |y: f32| {
                ((grid_rect.bottom() - y) / grid_rect.height().max(1.0) * 100.0).clamp(0.0, 100.0)
            };
            let beat_to_x = |t: f32| view.beat_to_x(grid_rect, t);
            paint_curve(painter, &clip.points, &beat_to_x, &value_to_y);

            handle_point_and_curve_interaction(
                ui, grid_rect, &view, clip, snap, value_to_y, y_to_value,
            );
        });
    output
}

/// An editable curve as the editors draw it: the line, sampled densely
/// enough per segment to read as smooth at any tension, plus a circle on
/// every point. Shared by the automation editor and the Wummsgeber's
/// cycle view.
pub(crate) fn paint_curve(
    painter: &egui::Painter,
    points: &[AutomationPoint],
    time_to_x: &impl Fn(f32) -> f32,
    value_to_y: &impl Fn(f32) -> f32,
) {
    let color = theme::palette().waveform_selected;
    for w in points.windows(2) {
        let pts = segment_screen_points(&w[0], &w[1], time_to_x, value_to_y);
        painter.add(egui::Shape::line(pts, egui::Stroke::new(2.0_f32, color))); // line, not a border: the automation curve
    }
    for point in points {
        let center = egui::pos2(time_to_x(point.time_beats), value_to_y(point.value));
        painter.circle_filled(center, 4.0, color);
        painter.circle_stroke(
            center,
            4.0,
            egui::Stroke::new(1.0_f32, egui::Color32::WHITE),
        );
    }
}

/// What the automation editor snaps to: its own grid division, with
/// 4/4 bars from the clip's start, since an automation clip has no meter
/// of its own (its editor draws a 4/4 grid whatever the project's is).
fn editor_snap_grid(division: u32) -> crate::span_edit::SnapGrid {
    crate::span_edit::SnapGrid::new(
        division.max(1),
        crate::time_signature::TimeSignature::COMMON,
    )
}

/// A knob clip holds 0..100 (percent of the knob's travel) and types that.
pub(crate) fn automation_value_axis() -> ValueAxis {
    EditorProfile::of(ClipDomain::Knob, ClipMode::Absolute).axis()
}

/// The automation editor's grid gestures: `edit_curve_points` under the
/// clip's own rules. `snap` is the grid to snap a point's time to,
/// `None` with snapping off (or Alt held). Every edit snapshots
/// the point list onto `clip.history` first: a click or double-click
/// before it acts, a drag on its first frame.
fn handle_point_and_curve_interaction(
    ui: &mut egui::Ui,
    grid_rect: egui::Rect,
    view: &TimelineView,
    clip: &mut AutomationLibraryClip,
    snap: Option<crate::span_edit::SnapGrid>,
    value_to_y: impl Fn(f32) -> f32,
    y_to_value: impl Fn(f32) -> f32,
) {
    let id = ui.id().with("automation_grid");
    let beat_to_x = |t: f32| view.beat_to_x(grid_rect, t);
    let x_to_beat = |x: f32| view.x_to_beat(grid_rect, x);
    let mapping = CurveMapping {
        time_to_x: &beat_to_x,
        x_to_time: &x_to_beat,
        value_to_y: &value_to_y,
        y_to_value: &y_to_value,
    };
    let rules = CurveEditRules {
        time_range: (0.0, clip.length_beats),
        end_times: EndPointTimes::LastFree,
        max_points: None,
        snap,
        min_time_gap: 0.01,
        linked_end_values: false,
        wrap_period: None,
        new_point_id: clip.next_point_id,
        value_axis: EditorProfile::of(clip.domain, clip.mode).axis(),
    };
    let (history, mode, length) = (&mut clip.history, clip.mode, clip.length_beats);
    let result = edit_curve_points(
        ui,
        id,
        grid_rect,
        &mut clip.points,
        &mapping,
        &rules,
        &mut |before| history.push((before.to_vec(), mode, length)),
    );
    if matches!(result.edit, Some(CurveEdit::Inserted { .. })) {
        clip.next_point_id += 1;
    }
    // The last point is the clip's end: moving it in time, or adding a new last one past
    // the end, resizes the clip.
    if let Some(CurveEdit::Moved { index } | CurveEdit::Inserted { index }) = result.edit {
        if index + 1 == clip.points.len() {
            clip.length_beats = clip.points[index].time_beats.max(0.01);
        }
    }
}

/// How a curve's screen space maps to its own time/value space, as plain
/// closures so a zoomed/scrolled timeline and a fixed box share
/// `edit_curve_points`.
pub(crate) struct CurveMapping<'a> {
    pub(crate) time_to_x: &'a dyn Fn(f32) -> f32,
    pub(crate) x_to_time: &'a dyn Fn(f32) -> f32,
    pub(crate) value_to_y: &'a dyn Fn(f32) -> f32,
    pub(crate) y_to_value: &'a dyn Fn(f32) -> f32,
}

/// What an end point's time does when dragged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EndPointTimes {
    /// The first point keeps its time; the last moves freely past its
    /// neighbor (an automation clip's last point is its end, and the
    /// caller resizes the clip to follow it, see `move_point`).
    LastFree,
    /// Both ends keep their time; only their values move (a cycle's
    /// shape, pinned to `0..1`).
    Pinned,
    /// The ends are points like any other (a clip's controller curve): both move in time
    /// and can be deleted, down to an empty curve, and the line is held beyond them, so a
    /// double-click there (anywhere, while empty) adds a point.
    Free,
}

impl EndPointTimes {
    /// The point under `pos` that may be deleted.
    fn removable_near(
        self,
        points: &[AutomationPoint],
        mapping: &CurveMapping,
        pos: egui::Pos2,
    ) -> Option<u64> {
        let (x, y) = (mapping.time_to_x, mapping.value_to_y);
        match self {
            Self::Free => point_near(points, &x, &y, pos, POINT_HIT_RADIUS),
            _ => interior_point_near(points, &x, &y, pos, POINT_HIT_RADIUS),
        }
    }

    fn remove(self, points: &mut Vec<AutomationPoint>, point_id: u64) -> bool {
        match self {
            Self::Free => {
                let before = points.len();
                points.retain(|p| p.id != point_id);
                points.len() < before
            }
            _ => delete_point(points, point_id),
        }
    }

    /// Whether `pos` is on the line held beyond the ends, or the curve is empty.
    fn on_held_line(
        self,
        points: &[AutomationPoint],
        mapping: &CurveMapping,
        pos: egui::Pos2,
    ) -> bool {
        let near = |p: &AutomationPoint| {
            ((mapping.value_to_y)(p.value) - pos.y).abs() <= LINE_HIT_DISTANCE
        };
        let x_of = |p: &AutomationPoint| (mapping.time_to_x)(p.time_beats);
        self == Self::Free
            && match (points.first(), points.last()) {
                (Some(first), Some(last)) => {
                    (pos.x < x_of(first) && near(first)) || (pos.x > x_of(last) && near(last))
                }
                _ => true,
            }
    }
}

/// What a curve owner allows `edit_curve_points` to do.
pub(crate) struct CurveEditRules {
    /// Where a double-click may add a point, in curve time.
    pub(crate) time_range: (f32, f32),
    pub(crate) end_times: EndPointTimes,
    /// A double-click add is refused once the curve holds this many.
    pub(crate) max_points: Option<usize>,
    /// The grid a time snaps to, in curve time (values then snap to the
    /// value grid too); `None` for no snapping.
    pub(crate) snap: Option<crate::span_edit::SnapGrid>,
    /// The closest a dragged point may come to a neighbor, in curve time.
    pub(crate) min_time_gap: f32,
    /// Dragging either end point moves the other end's value with it: a
    /// repeating cycle whose ends differ would jump at every wrap.
    pub(crate) linked_end_values: bool,
    /// The curve is a cycle drawn shifted and wrapped across the grid's
    /// edges (so `time_to_x` is not monotone) and `x_to_time` returns
    /// the time modulo this period: a dragged point takes the time's
    /// image closest to the room between its neighbors, so crossing the
    /// seam never makes it jump to the far neighbor.
    pub(crate) wrap_period: Option<f32>,
    /// The id a point added this frame gets.
    pub(crate) new_point_id: u64,
    /// What "Set value…" types: the curve's value range and unit.
    pub(crate) value_axis: ValueAxis,
}

/// Which edit `edit_curve_points` made this frame, by the point's index
/// in the list afterwards.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CurveEdit {
    Inserted { index: usize },
    Deleted { index: usize },
    Moved { index: usize },
    Bent { index: usize },
}

pub(crate) struct CurveEditResult {
    /// The grid's own response, for hover text and drag edges.
    pub(crate) response: egui::Response,
    pub(crate) edit: Option<CurveEdit>,
}

/// All click/drag handling for a free-draw curve in `rect`: drag a point
/// (clamped between its neighbors), double-click the line to add one,
/// right-click a point to delete it (`EndPointTimes`), drag the line itself to
/// bend that segment's tension. The one copy of these gestures, shared
/// by the automation clip editor and the Wummsgeber's cycle view.
/// `before_edit` gets the point list as it was just before it changes: a
/// click or double-click before it acts, a drag on its first frame.
pub(crate) fn edit_curve_points(
    ui: &mut egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    points: &mut Vec<AutomationPoint>,
    mapping: &CurveMapping,
    rules: &CurveEditRules,
    before_edit: &mut dyn FnMut(&[AutomationPoint]),
) -> CurveEditResult {
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());
    let edit = edit_curve_points_with(ui, id, rect, &response, points, mapping, rules, before_edit);
    CurveEditResult { response, edit }
}

#[allow(clippy::too_many_arguments)]
fn edit_curve_points_with(
    ui: &mut egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    response: &egui::Response,
    points: &mut Vec<AutomationPoint>,
    mapping: &CurveMapping,
    rules: &CurveEditRules,
    before_edit: &mut dyn FnMut(&[AutomationPoint]),
) -> Option<CurveEdit> {
    let time_to_x = mapping.time_to_x;
    let value_to_y = mapping.value_to_y;
    if let Some(edit) = drive_point_menu(ui, id, points, rules, before_edit) {
        return edit;
    }
    // A middle-drag over this grid is the timeline pan; `press_origin()`,
    // `dragged()` and `drag_point_2d` are all button-agnostic, so without
    // this a pan would also bend a segment or move a point.
    if non_primary_button_held(ui) {
        return None;
    }
    // Snapshot only once the drag has something to move or bend.
    let started = response.drag_started_by(egui::PointerButton::Primary);
    let index_of =
        |points: &[AutomationPoint], point_id: u64| points.iter().position(|p| p.id == point_id);

    // Which point this press grabbed, resolved once and remembered by
    // `drag_point_2d`.
    let grabbed_point = drag_point_2d(
        ui,
        id,
        rect,
        POINT_HIT_RADIUS,
        points.iter().map(|p| {
            (
                p.id,
                egui::pos2(time_to_x(p.time_beats), value_to_y(p.value)),
            )
        }),
    );

    let Some(press_pos) = ui
        .input(|i| i.pointer.press_origin())
        .filter(|p| rect.contains(*p))
    else {
        // No button down: nothing is grabbed (this covers the release frame
        // too; `press_origin()` is already `None` there). Only the segment
        // memory is this function's own to clear.
        ui.memory_mut(|m| m.data.remove::<Option<u64>>(id.with("grabbed_segment")));
        // Double-click *on the line itself* adds a point there, one past a free
        // last point adds the new last point; one on an existing point opens
        // its value entry (no point is ever added on top of one); anywhere
        // else empty does nothing. Both clicks must
        // land on the same point or grid cell (`curve_click_target`).
        let click = response
            .interact_pointer_pos()
            .filter(|_| response.clicked())
            .map(|pos| curve_click_target(points, mapping, rules.snap, pos))
            .map_or(ListClick::None, |target| {
                list_click(ui, id.with(target), response)
            });
        if click.is_double() {
            let room = rules.max_points.is_none_or(|max| points.len() < max);
            if let Some(pos) = response.interact_pointer_pos() {
                let near_point =
                    point_near(points, &time_to_x, &value_to_y, pos, POINT_HIT_RADIUS).is_some();
                if near_point {
                    open_point_menu(ui, id, points, mapping, rules, pos, true);
                    return None;
                }
                let near_line = curve_distance(points, &time_to_x, &value_to_y, pos)
                    <= LINE_HIT_DISTANCE
                    || rules.end_times.on_held_line(points, mapping, pos);
                // Past a free last point (the clip's end) the add makes the new last point.
                let last_time = points.last().map(|p| p.time_beats);
                let past_end = rules.end_times == EndPointTimes::LastFree
                    && last_time.is_some_and(|t| (mapping.x_to_time)(pos.x) > t);
                if room && (near_line || past_end) {
                    before_edit(points);
                    let time = snap_time((mapping.x_to_time)(pos.x), rules.snap);
                    let time = match last_time.filter(|_| past_end) {
                        Some(last) => time.max(last + rules.min_time_gap),
                        None => time.clamp(rules.time_range.0, rules.time_range.1),
                    };
                    let value = rules
                        .value_axis
                        .snap((mapping.y_to_value)(pos.y), rules.snap.is_some());
                    insert_curve_point(points, rules.new_point_id, time, value);
                    return index_of(points, rules.new_point_id)
                        .map(|index| CurveEdit::Inserted { index });
                }
            }
        } else if response.secondary_clicked()
            && !ui.input(|i| crate::controls::current().rmb_deletes(&i.modifiers))
        {
            if let Some(pos) = response.interact_pointer_pos() {
                open_point_menu(ui, id, points, mapping, rules, pos, false);
            }
        } else if response.secondary_clicked()
            && ui.input(|i| crate::controls::current().rmb_deletes(&i.modifiers))
        {
            // Right-click on a point removes it; the curve is drawn fresh
            // from consecutive pairs every frame (`segment_screen_points`),
            // so the line to its former neighbors reconnects for free.
            if let Some(pos) = response.interact_pointer_pos() {
                if let Some(point_id) = rules.end_times.removable_near(points, mapping, pos) {
                    let index = index_of(points, point_id);
                    let before = points.clone();
                    if rules.end_times.remove(points, point_id) {
                        before_edit(&before);
                        return index.map(|index| CurveEdit::Deleted { index });
                    }
                }
            }
        }
        return None;
    };

    if let Some(point_id) = grabbed_point {
        if started {
            before_edit(points);
        }
        if response.dragged_by(egui::PointerButton::Primary) {
            if let Some(pos) = response.interact_pointer_pos() {
                let mut time = snap_time((mapping.x_to_time)(pos.x), rules.snap);
                if let (Some(period), Some(index)) = (rules.wrap_period, index_of(points, point_id))
                {
                    let lo = index.checked_sub(1).map_or(0.0, |i| points[i].time_beats);
                    let hi = points
                        .get(index + 1)
                        .map_or(f32::INFINITY, |p| p.time_beats);
                    time = nearest_period_image(time, lo, hi, period);
                }
                let value = rules
                    .value_axis
                    .snap((mapping.y_to_value)(pos.y), rules.snap.is_some());
                let ends = rules.end_times;
                move_curve_point(points, point_id, time, value, rules.min_time_gap, ends);
                let index = index_of(points, point_id)?;
                let last = points.len() - 1;
                if rules.linked_end_values && last > 0 && (index == 0 || index == last) {
                    let value = points[index].value;
                    points[last - index].value = value;
                }
                return Some(CurveEdit::Moved { index });
            }
        }
        return None;
    }

    // Not a point: bending a segment's tension. Needs its own
    // "resolve once, remember" memory so a diagonal drag can't wander
    // into a neighboring segment.
    let segment_key = id.with("grabbed_segment");
    let left_id: Option<u64> = ui
        .memory(|m| m.data.get_temp(segment_key))
        .unwrap_or_else(|| {
            // By time, not x: a wrapped cycle's segment can run across
            // the grid's edge.
            let press_time = (mapping.x_to_time)(press_pos.x);
            let seg = points
                .windows(2)
                .find(|w| press_time >= w[0].time_beats && press_time <= w[1].time_beats);
            let resolved = seg.map(|w| w[0].id);
            ui.memory_mut(|m| m.data.insert_temp(segment_key, resolved));
            resolved
        });

    // A press outside every segment bends nothing.
    let left_id = left_id?;
    if started {
        before_edit(points);
    }
    if response.dragged_by(egui::PointerButton::Primary) {
        // Dragging up always bows the curve up on screen, down always
        // bows it down, whichever way the segment itself rises or falls
        // -- `bend_segment` (shared with the lane's identical gesture,
        // `ui/tracks.rs`) is what encodes that direction rule.
        let delta_y = ui.input(|i| i.pointer.delta().y);
        bend_segment(points, left_id, delta_y, rect.height());
        return index_of(points, left_id).map(|index| CurveEdit::Bent { index });
    }
    None
}

/// Opens the point menu on the point under `pos`; `typing` goes straight to the value entry.
fn open_point_menu(
    ui: &egui::Ui,
    id: egui::Id,
    points: &[AutomationPoint],
    mapping: &CurveMapping,
    rules: &CurveEditRules,
    pos: egui::Pos2,
    typing: bool,
) {
    let (time_to_x, value_to_y) = (mapping.time_to_x, mapping.value_to_y);
    let Some(point_id) = point_near(points, &time_to_x, &value_to_y, pos, POINT_HIT_RADIUS) else {
        return;
    };
    let removable = rules
        .end_times
        .removable_near(points, mapping, pos)
        .is_some();
    let mut menu = PointMenu::new(pos, point_id, None, removable);
    if let Some(point) = typing
        .then(|| points.iter().find(|p| p.id == point_id))
        .flatten()
    {
        menu.start_typing(rules.value_axis.text(point.value));
    }
    ui.memory_mut(|m| m.data.insert_temp(id.with("point_menu"), menu));
}

/// Draws the point menu while one is open on this curve and applies what it did: `Some`
/// when the frame's edit is decided (`Some(None)` for a menu that changed nothing).
fn drive_point_menu(
    ui: &mut egui::Ui,
    id: egui::Id,
    points: &mut Vec<AutomationPoint>,
    rules: &CurveEditRules,
    before_edit: &mut dyn FnMut(&[AutomationPoint]),
) -> Option<Option<CurveEdit>> {
    let key = id.with("point_menu");
    let mut menu: PointMenu = ui.memory(|m| m.data.get_temp(key))?;
    let index = points.iter().position(|p| p.id == menu.point_id);
    let Some(index) = index else {
        ui.memory_mut(|m| m.data.remove::<PointMenu>(key));
        return None;
    };
    let outcome = draw_point_menu(
        ui.ctx(),
        key,
        &mut menu,
        points[index].value,
        &rules.value_axis,
    );
    if outcome == PointMenuOutcome::Open {
        ui.memory_mut(|m| m.data.insert_temp(key, menu));
        return None;
    }
    ui.memory_mut(|m| m.data.remove::<PointMenu>(key));
    match outcome {
        PointMenuOutcome::SetValue(value) => {
            before_edit(points);
            points[index].value = value;
            let last = points.len() - 1;
            let linked = rules.linked_end_values && last > 0 && (index == 0 || index == last);
            if linked {
                points[last - index].value = value;
            }
            Some(Some(CurveEdit::Moved { index }))
        }
        PointMenuOutcome::Delete => {
            let before = points.clone();
            let id = points[index].id;
            if rules.end_times.remove(points, id) {
                before_edit(&before);
                return Some(Some(CurveEdit::Deleted { index }));
            }
            Some(None)
        }
        _ => Some(None),
    }
}

/// `time` or its image one period earlier or later, whichever lies
/// closest to `lo..=hi`.
fn nearest_period_image(time: f32, lo: f32, hi: f32, period: f32) -> f32 {
    let gap = |t: f32| (lo - t).max(t - hi).max(0.0);
    [time, time - period, time + period]
        .into_iter()
        .min_by(|a, b| gap(*a).total_cmp(&gap(*b)))
        .unwrap_or(time)
}

/// What a click on a curve grid landed on, for `list_click`'s
/// same-target check: egui's own `double_clicked` is pointer-global, so a
/// click anywhere and then a quick click on the line added a point there.
#[derive(Hash)]
enum CurveClickTarget {
    /// The point under the click, by index.
    Point(usize),
    /// A grid cell in time (the snap grid's steps).
    Cell(i64),
    /// With no grid, a screen cell twice the point hit radius wide.
    ScreenCell(i64),
}

fn curve_click_target(
    points: &[AutomationPoint],
    mapping: &CurveMapping,
    snap: Option<crate::span_edit::SnapGrid>,
    pos: egui::Pos2,
) -> CurveClickTarget {
    let (time_to_x, value_to_y) = (mapping.time_to_x, mapping.value_to_y);
    if let Some(point_id) = point_near(points, &time_to_x, &value_to_y, pos, POINT_HIT_RADIUS) {
        if let Some(index) = points.iter().position(|p| p.id == point_id) {
            return CurveClickTarget::Point(index);
        }
    }
    match snap {
        Some(grid) => {
            let time = (mapping.x_to_time)(pos.x);
            CurveClickTarget::Cell((time / grid.step()).floor() as i64)
        }
        None => CurveClickTarget::ScreenCell((pos.x / (2.0 * POINT_HIT_RADIUS)).floor() as i64),
    }
}

/// Bends the segment starting at `left_point_id`'s tension by one
/// screen-drag step -- `delta_y_px` over a box `height_px` tall, the
/// same `* 3.0` sensitivity and `-1.0..=1.0` clamp the editor's own
/// gesture always used. Shared by the editor's own segment-bend drag
/// (above) and the lane's identical one (`ui/tracks.rs`), so both reach
/// the same direction rule by construction.
///
/// The raw delta's sign is flipped by the segment's own slope
/// (`right.value - left.value`) so a drag *up* always bows the curve up
/// on screen and a drag *down* always bows it down, whichever way the
/// segment itself rises or falls. A fixed sign only reads right for a
/// rising segment: `interpolate`'s `t' = t - tension * t * (1 - t)`
/// warp bows *up* for negative tension on a rising segment but *down*
/// for that same negative tension on a falling one. A flat segment has
/// no visible bow either way -- `interpolate` returns `a.value`
/// regardless of tension once both ends match -- so `f32::signum`'s
/// arbitrary sign at exactly zero is harmless; nothing here divides by
/// the slope, so it can't produce NaN.
pub(crate) fn bend_segment(
    points: &mut [AutomationPoint],
    left_point_id: u64,
    delta_y_px: f32,
    height_px: f32,
) {
    let Some(index) = points.iter().position(|p| p.id == left_point_id) else {
        return;
    };
    let Some(right_value) = points.get(index + 1).map(|p| p.value) else {
        return;
    };
    let direction = (right_value - points[index].value).signum();
    let raw = delta_y_px / height_px.max(1.0) * 3.0;
    let left = &mut points[index];
    left.tension = (left.tension + raw * direction).clamp(-1.0, 1.0);
}

/// Distance (screen pixels) from `pos` to the curve itself, sampling
/// each segment the same way it's drawn (`segment_screen_points`).
/// `beat_to_x` is a plain closure, like `segment_screen_points`'s own,
/// so both the editor's zoomed/scrolled grid and the Tracks-pane lane's
/// clip-local mapping (`ui/tracks.rs`) can share this unchanged.
pub(crate) fn curve_distance(
    points: &[AutomationPoint],
    beat_to_x: &impl Fn(f32) -> f32,
    value_to_y: &impl Fn(f32) -> f32,
    pos: egui::Pos2,
) -> f32 {
    let mut best = f32::INFINITY;
    for w in points.windows(2) {
        let pts = segment_screen_points(&w[0], &w[1], beat_to_x, value_to_y);
        for pair in pts.windows(2) {
            // A step back in x is a cycle wrapping across the grid's
            // edge, not a line to hit.
            if pair[1].x < pair[0].x {
                continue;
            }
            best = best.min(distance_point_to_segment(pos, pair[0], pair[1]));
        }
    }
    best
}

/// One curve segment's on-screen polyline: normally `CURVE_SAMPLES_PER_
/// SEGMENT + 1` points densely sampling the tension curve, smooth enough
/// to read as a curve at any tension and shared verbatim between drawing
/// and hit-testing (`curve_distance`) *and* the Tracks-pane lane's own
/// clip preview (`ui/tracks.rs`'s `draw_automation_clip_preview`) so all
/// three read the identical shape rather than three separate
/// approximations that can drift apart -- `beat_to_x` is a plain
/// closure rather than a `TimelineView`/`grid_rect` pair specifically so
/// the lane preview (which maps clip-relative time into a small on-lane
/// rect, not the editor's own zoomed/scrolled timeline) can reuse this
/// unchanged.
///
/// A genuine vertical jump -- two points at the same `time_beats` (an
/// instant value change, e.g. two clicks landing on the same snapped
/// time) -- is a special case, not just a very steep curve:
/// `evaluate_curve`'s own segment lookup treats `time <= first.time` and
/// `time >= last.time` as "past the segment, clamp to that end", and
/// with `a.time_beats == b.time_beats` *every* sampled `t` satisfies
/// both simultaneously, so every sample collapsed onto `a`'s own value
/// -- a degenerate, all-identical-point path that drew (and hit-tested)
/// as nothing at all. Drawn directly as a two-point vertical line
/// instead.
pub(crate) fn segment_screen_points(
    a: &AutomationPoint,
    b: &AutomationPoint,
    beat_to_x: &impl Fn(f32) -> f32,
    value_to_y: &impl Fn(f32) -> f32,
) -> Vec<egui::Pos2> {
    if (b.time_beats - a.time_beats).abs() < 1e-4 {
        let x = beat_to_x(a.time_beats);
        return vec![
            egui::pos2(x, value_to_y(a.value)),
            egui::pos2(x, value_to_y(b.value)),
        ];
    }
    (0..=CURVE_SAMPLES_PER_SEGMENT)
        .map(|i| {
            let t = a.time_beats
                + (b.time_beats - a.time_beats) * (i as f32 / CURVE_SAMPLES_PER_SEGMENT as f32);
            let v = automation::evaluate_curve(&[*a, *b], t).unwrap_or(a.value);
            egui::pos2(beat_to_x(t), value_to_y(v))
        })
        .collect()
}

/// The curve through `points` between beats `visible.0` and `visible.1` as one
/// polyline: a straight segment is its two ends, a bent one
/// [`segment_screen_points`], and points sharing a pixel column fold to that
/// column's first, lowest, highest and last. A dense render (thousands of
/// points) so costs what the lane is wide, not what the clip holds.
pub(crate) fn curve_polyline(
    points: &[AutomationPoint],
    visible: (f32, f32),
    beat_to_x: &impl Fn(f32) -> f32,
    value_to_y: &impl Fn(f32) -> f32,
) -> Vec<egui::Pos2> {
    let mut line = ColumnFold::default();
    if points.len() < 2 {
        return line.out;
    }
    let first = curve::segment_index(|i| points[i].time_beats, points.len(), visible.0);
    line.push(egui::pos2(
        beat_to_x(points[first].time_beats),
        value_to_y(points[first].value),
    ));
    for w in points[first..].windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if a.tension.abs() < 1e-6 || (b.time_beats - a.time_beats).abs() < 1e-4 {
            line.push(egui::pos2(beat_to_x(b.time_beats), value_to_y(b.value)));
        } else {
            for p in segment_screen_points(a, b, beat_to_x, value_to_y)
                .into_iter()
                .skip(1)
            {
                line.push(p);
            }
        }
        if b.time_beats > visible.1 {
            break;
        }
    }
    line.finish()
}

/// Folds a polyline's points per whole pixel column (see [`curve_polyline`]).
#[derive(Default)]
pub(crate) struct ColumnFold {
    out: Vec<egui::Pos2>,
    /// The open column: its first, lowest-y, highest-y and last point.
    column: Option<[egui::Pos2; 4]>,
}

impl ColumnFold {
    pub(crate) fn push(&mut self, p: egui::Pos2) {
        match &mut self.column {
            Some(c) if p.x.floor() == c[0].x.floor() => {
                if p.y < c[1].y {
                    c[1] = p;
                }
                if p.y > c[2].y {
                    c[2] = p;
                }
                c[3] = p;
            }
            _ => {
                self.close();
                self.column = Some([p; 4]);
            }
        }
    }

    fn close(&mut self) {
        let Some([first, low, high, last]) = self.column.take() else {
            return;
        };
        // In time order, so a rise draws up and a fall down.
        let (a, b) = if low.x <= high.x {
            (low, high)
        } else {
            (high, low)
        };
        for p in [first, a, b, last] {
            if self.out.last() != Some(&p) {
                self.out.push(p);
            }
        }
    }

    pub(crate) fn finish(mut self) -> Vec<egui::Pos2> {
        self.close();
        self.out
    }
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

/// Inserts a new point at `(time_beats, value)`, clamped inside the
/// clip's own span, sorted into place by time. Shared by the editor's
/// own double-click-on-the-curve gesture and the lane's identical one
/// (`ui/tracks.rs`).
pub(crate) fn insert_point(clip: &mut AutomationLibraryClip, time_beats: f32, value: f32) {
    let time_beats = time_beats.clamp(0.0, clip.length_beats);
    let id = clip.next_point_id;
    clip.next_point_id += 1;
    insert_curve_point(&mut clip.points, id, time_beats, value);
}

/// Adds a straight-segment point `id` at `(time, value)` and sorts it
/// into place by time; the caller has already clamped `time`.
pub(crate) fn insert_curve_point(
    points: &mut Vec<AutomationPoint>,
    id: u64,
    time: f32,
    value: f32,
) {
    points.push(AutomationPoint {
        id,
        time_beats: time,
        value,
        tension: 0.0,
    });
    points.sort_by(|a, b| a.time_beats.total_cmp(&b.time_beats));
}

/// A point's value on the value grid while snapping (the same Snap
/// toggle, and Alt bypass, as the time grid): a knob's ten-step grid, the default of
/// every `ValueAxis`.
pub(crate) fn snap_value(value: f32, snapping: bool) -> f32 {
    if !snapping {
        return value;
    }
    let step = 100.0 / VALUE_GRID_STEPS as f32;
    ((value / step).round() * step).clamp(0.0, 100.0)
}

/// A point's time on the snap grid (grid and bar lines), if there is
/// one. Shared with the lanes' own time snap (the main grid and meter
/// seen from the placed clip, `ui::tracks::automation_point_snap`,
/// instead of the editor's own 4/4 grid).
pub(crate) fn snap_time(time_beats: f32, snap: Option<crate::span_edit::SnapGrid>) -> f32 {
    match snap {
        Some(grid) => crate::span_edit::snap(time_beats, grid, true),
        None => time_beats,
    }
}

/// Moves point `point_id` to `(time_beats, value)`, clamped so it can't
/// cross its neighbors. The first point only moves in value (it pins
/// beat 0); the last point is the clip's end: dragging it in time
/// lengthens or shortens the clip itself. The lane never drives this for
/// the first or last point (`ui/tracks.rs` excludes both from its own
/// point-drag entirely, see `plans/20260919.
/// WaveformLodAndInlineAutomation.md` Part B), only for an interior one,
/// where this behaves exactly as the editor's own drag.
pub(crate) fn move_point(
    clip: &mut AutomationLibraryClip,
    point_id: u64,
    time_beats: f32,
    value: f32,
) {
    let ends = EndPointTimes::LastFree;
    move_curve_point(&mut clip.points, point_id, time_beats, value, 0.01, ends);
    if let Some(last) = clip.points.last().filter(|p| p.id == point_id) {
        clip.length_beats = last.time_beats.max(0.01);
    }
}

/// Moves point `point_id` to `(time, value)`, its time clamped to stay
/// `min_gap` clear of both neighbors. `ends` says whether an end point may
/// move in time at all.
pub(crate) fn move_curve_point(
    points: &mut [AutomationPoint],
    point_id: u64,
    time: f32,
    value: f32,
    min_gap: f32,
    ends: EndPointTimes,
) {
    let Some(index) = points.iter().position(|p| p.id == point_id) else {
        return;
    };
    let pinned = match ends {
        EndPointTimes::LastFree => index == 0,
        EndPointTimes::Pinned => index == 0 || index == points.len() - 1,
        EndPointTimes::Free => false,
    };
    // The first point of a free curve may reach beat 0 itself.
    let min_time = match index.checked_sub(1) {
        Some(prev) => points[prev].time_beats + min_gap,
        None => 0.0,
    };
    let next_time = if index + 1 < points.len() {
        points[index + 1].time_beats
    } else {
        f32::INFINITY
    };
    let point = &mut points[index];
    point.value = value;
    if !pinned {
        // A gap so it never lands exactly on a neighbor's time.
        let max_time = next_time - min_gap;
        if max_time > min_time {
            point.time_beats = time.clamp(min_time, max_time);
        }
    }
}

/// Moves `point_id`'s value only -- time, and for the last point `clip.
/// length_beats`, untouched. The lane's own grab on the first/last point
/// (`ui/tracks.rs`'s value-only branch of `AutomationPointEdit`), kept
/// deliberately separate from `move_point`: a first-point time-drag is
/// already pinned there, but a *last*-point time-drag resizes the
/// library clip's own `length_beats` (`move_point`'s `is_last` branch) --
/// a content-level change that would conflict with the lane's separate,
/// placement-level edge-drag on the same pixels. Keeping both lane
/// end-point grabs value-only, symmetrically, sidesteps that conflict
/// instead of needing a tie-break rule (`plans/20260919.
/// WaveformLodAndInlineAutomation.md` Part C).
pub(crate) fn move_point_value_only(points: &mut [AutomationPoint], point_id: u64, value: f32) {
    if let Some(point) = points.iter_mut().find(|p| p.id == point_id) {
        point.value = value;
    }
}

/// The first point (any index, including the first and last) within
/// `radius` screen pixels of `pos`. The base hit test every point-radius
/// check in this module builds on: the editor's and the lane's own
/// "don't add a point on top of an existing one" double-click check use
/// it directly (a point right at either end should still block an add),
/// `interior_point_near` restricts it to the draggable/deletable middle
/// ones, and `end_point_near` restricts it to just the first/last (the
/// lane's own value-only grab on those two, `ui/tracks.rs`). `pub(crate)`
/// like its siblings, so a future lane gesture can build on it the same
/// way without a second point-radius formula.
pub(crate) fn point_near(
    points: &[AutomationPoint],
    beat_to_x: &impl Fn(f32) -> f32,
    value_to_y: &impl Fn(f32) -> f32,
    pos: egui::Pos2,
    radius: f32,
) -> Option<u64> {
    points
        .iter()
        .find(|p| egui::pos2(beat_to_x(p.time_beats), value_to_y(p.value)).distance(pos) <= radius)
        .map(|p| p.id)
}

/// The interior point (never the first or last) within `radius` of
/// `pos`, if any -- the shared hit test behind `delete_point`, used by
/// both the editor's own right-click (`handle_point_and_curve_
/// interaction`) and the lane's (`ui/tracks.rs`), and by the lane's
/// point-drag priority check (`classify_automation_press`). Closure-
/// mapped so the editor's zoomed/scrolled grid and the lane's clip-local
/// window can share it without either owning a `TimelineView`.
pub(crate) fn interior_point_near(
    points: &[AutomationPoint],
    beat_to_x: &impl Fn(f32) -> f32,
    value_to_y: &impl Fn(f32) -> f32,
    pos: egui::Pos2,
    radius: f32,
) -> Option<u64> {
    if points.len() <= 2 {
        return None;
    }
    point_near(
        &points[1..points.len() - 1],
        beat_to_x,
        value_to_y,
        pos,
        radius,
    )
}

/// Deletes point `point_id`, refusing the first and last -- the mutation
/// half of `interior_point_near`'s hit test. Whether one was deleted.
pub(crate) fn delete_point(points: &mut Vec<AutomationPoint>, point_id: u64) -> bool {
    if points.len() <= 2 {
        return false;
    }
    let Some(index) = points.iter().position(|p| p.id == point_id) else {
        return false;
    };
    if index == 0 || index == points.len() - 1 {
        return false;
    }
    points.remove(index);
    true
}

/// What a lane press grabbed, before the generic edge/body classifier
/// (`ui/tracks.rs`'s `classify_press`) even runs -- gesture priority 1
/// (now shared with `end_point_near`, below) of the lane's whole
/// priority chain (`plans/20260919.WaveformLodAndInlineAutomation.md`
/// Parts B and C).
pub(crate) struct LanePointHit {
    pub(crate) point_id: u64,
}

/// The interior point (if any) within `LANE_POINT_HIT_RADIUS` of a lane
/// press, restricted to `window` (the placement's own clip-relative
/// reach, `trim_start..=trim_start + effective_length`): a point outside
/// it is unreachable from the lane by design, even if its mapped screen
/// position would otherwise land inside the radius (a degenerate case at
/// the very edge of a tightly trimmed clip).
pub(crate) fn classify_automation_press(
    points: &[AutomationPoint],
    window: (f32, f32),
    beat_to_x: &impl Fn(f32) -> f32,
    value_to_y: &impl Fn(f32) -> f32,
    press_pos: Option<egui::Pos2>,
) -> Option<LanePointHit> {
    let pos = press_pos?;
    let point_id = interior_point_near(points, beat_to_x, value_to_y, pos, LANE_POINT_HIT_RADIUS)?;
    let point = points.iter().find(|p| p.id == point_id)?;
    let (start, end) = window;
    (point.time_beats >= start && point.time_beats <= end).then_some(LanePointHit { point_id })
}

/// The first or last point within `LANE_POINT_HIT_RADIUS` of a lane
/// press, restricted to `window` exactly like `classify_automation_press`
/// -- the lane's *other* priority-1 grab, kept as its own function
/// instead of folded into `classify_automation_press` so that function's
/// existing "interior only" contract (and its existing tests) stay
/// exactly what its name says. Returns the point's own id; the caller
/// (`ui/tracks.rs`) is what decides a grab found this way moves value
/// only (`move_point_value_only`), never `classify_automation_press`'s
/// business.
pub(crate) fn end_point_near(
    points: &[AutomationPoint],
    window: (f32, f32),
    beat_to_x: &impl Fn(f32) -> f32,
    value_to_y: &impl Fn(f32) -> f32,
    pos: Option<egui::Pos2>,
) -> Option<u64> {
    let pos = pos?;
    let point = [points.first()?, points.last()?].into_iter().find(|p| {
        point_near(
            std::slice::from_ref(*p),
            beat_to_x,
            value_to_y,
            pos,
            LANE_POINT_HIT_RADIUS,
        )
        .is_some()
    })?;
    let (start, end) = window;
    (point.time_beats >= start && point.time_beats <= end).then_some(point.id)
}

/// The segment (its *left* point's id) whose clip-relative span contains
/// `time_beats`, restricted to `window` like `classify_automation_press`
/// -- gesture priority 3 of 4 in `plans/20260919.
/// WaveformLodAndInlineAutomation.md` Part C, resolved once at press time
/// and remembered by the lane for the drag's duration the same way
/// `point_drag_id` remembers a point grab (`ui/tracks.rs`).
pub(crate) fn segment_at(
    points: &[AutomationPoint],
    window: (f32, f32),
    time_beats: f32,
) -> Option<u64> {
    let (start, end) = window;
    if time_beats < start || time_beats > end {
        return None;
    }
    points
        .windows(2)
        .find(|w| time_beats >= w[0].time_beats && time_beats <= w[1].time_beats)
        .map(|w| w[0].id)
}

/// Whether a lane double-click at `pos` should add a point on the curve:
/// within `LANE_LINE_HIT_DISTANCE` of it and not within `LANE_POINT_HIT_
/// RADIUS` of any existing point (first, last or interior alike -- an add
/// must never land on top of one). `false` routes the lane's double-click
/// to its other meaning, opening the full editor, same as landing
/// anywhere else that isn't "on the curve, off a point."
pub(crate) fn should_add_point_on_double_click(
    points: &[AutomationPoint],
    beat_to_x: &impl Fn(f32) -> f32,
    value_to_y: &impl Fn(f32) -> f32,
    pos: egui::Pos2,
) -> bool {
    point_near(points, beat_to_x, value_to_y, pos, LANE_POINT_HIT_RADIUS).is_none()
        && curve_distance(points, beat_to_x, value_to_y, pos) <= LANE_LINE_HIT_DISTANCE
}

#[cfg(test)]
mod mode_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn point(id: u64, time_beats: f32, value: f32) -> AutomationPoint {
        AutomationPoint {
            id,
            time_beats,
            value,
            tension: 0.0,
        }
    }

    /// A dense straight-line render costs at most four vertices per pixel
    /// column, and each column keeps its extremes: a 2000-cycle square in a
    /// 100 px lane still reaches top and bottom.
    #[test]
    fn a_dense_curve_folds_to_its_pixel_columns() {
        let points: Vec<AutomationPoint> = (0..8000)
            .map(|i| point(i, i as f32 * 0.01, if i % 4 < 2 { 0.0 } else { 100.0 }))
            .collect();
        let x = |t: f32| t * 100.0 / 80.0;
        let y = |v: f32| 100.0 - v;
        let line = curve_polyline(&points, (0.0, 80.0), &x, &y);
        assert!(line.len() <= 4 * 101, "{} vertices", line.len());
        assert!(line.iter().any(|p| p.y == 0.0) && line.iter().any(|p| p.y == 100.0));
        assert!(line.windows(2).all(|w| w[0].x <= w[1].x), "in time order");
    }

    /// Only the visible stretch is walked, plus the segment either side.
    #[test]
    fn a_curve_is_drawn_from_just_before_to_just_after_the_view() {
        let points: Vec<AutomationPoint> = (0..100)
            .map(|i| point(i, i as f32, (i % 2) as f32 * 100.0))
            .collect();
        let x = |t: f32| t * 10.0;
        let line = curve_polyline(&points, (40.5, 42.5), &x, &|v| v);
        assert_eq!(line.first().unwrap().x, 400.0);
        assert_eq!(line.last().unwrap().x, 430.0);
    }

    /// A bent segment keeps its curve; a straight one is its two ends.
    #[test]
    fn a_bent_segment_is_sampled_and_a_straight_one_is_not() {
        let mut bent = [point(1, 0.0, 0.0), point(2, 10.0, 100.0)];
        let x = |t: f32| t * 10.0;
        let straight = curve_polyline(&bent, (0.0, 10.0), &x, &|v| v);
        assert_eq!(straight.len(), 2);
        bent[0].tension = 0.6;
        let curved = curve_polyline(&bent, (0.0, 10.0), &x, &|v| v);
        assert_eq!(
            curved,
            segment_screen_points(&bent[0], &bent[1], &x, &|v| v)
        );
    }

    /// The editor snaps on its own 4/4 grid: with a quarter grid a point
    /// near 3.5 goes to 3 or 4 whatever the project's meter, exactly as
    /// the plain grid always did.
    #[test]
    fn the_editor_snaps_on_a_four_four_grid() {
        for division in [1, 2, 3, 4, 8, 16] {
            let grid = editor_snap_grid(division);
            assert_eq!(grid.meter, crate::time_signature::TimeSignature::COMMON);
            for i in 0..2000 {
                let t = i as f32 * 0.0173;
                let step = 1.0 / division as f32;
                assert_eq!(snap_time(t, Some(grid)), (t / step).round() * step);
            }
        }
        assert_eq!(snap_time(3.45, Some(editor_snap_grid(1))), 3.0);
    }

    fn grid() -> (TimelineView, egui::Rect) {
        (
            TimelineView::new(4.0, 0.0, 4.0),
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 200.0)),
        )
    }

    /// The actual bug: two points at the same time drew (and hit-tested)
    /// as nothing, because `evaluate_curve`'s clamped-at-both-ends lookup
    /// degenerates when a segment has zero time width. Must come out as
    /// a real two-point vertical line instead.
    #[test]
    fn coincident_times_draw_a_vertical_line_not_a_degenerate_point() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let a = point(1, 2.0, 20.0);
        let b = point(2, 2.0, 80.0);
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let pts = segment_screen_points(&a, &b, &beat_to_x, &value_to_y);
        assert_eq!(
            pts.len(),
            2,
            "a coincident-time segment should be a plain two-point line"
        );
        assert_eq!(
            pts[0].x, pts[1].x,
            "both ends must be at the same x (same time)"
        );
        assert!(
            (pts[0].y - value_to_y(20.0)).abs() < 0.01
                && (pts[1].y - value_to_y(80.0)).abs() < 0.01,
            "the line must actually span both points' values, got {:?}",
            pts
        );
    }

    #[test]
    fn coincident_times_are_hit_testable_along_the_vertical_line() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        clip.points = vec![point(1, 2.0, 20.0), point(2, 2.0, 80.0)];
        // A point on the vertical line, halfway between the two values.
        let x = view.beat_to_x(rect, 2.0);
        let pos = egui::pos2(x, value_to_y(50.0));
        let dist = curve_distance(&clip.points, &beat_to_x, &value_to_y, pos);
        assert!(
            dist < 1.0,
            "expected a near-zero distance on the line itself, got {dist}"
        );
    }

    #[test]
    fn ordinary_segment_still_starts_and_ends_at_its_own_points() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let a = point(1, 0.0, 0.0);
        let b = point(2, 4.0, 100.0);
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let pts = segment_screen_points(&a, &b, &beat_to_x, &value_to_y);
        assert_eq!(pts.len(), CURVE_SAMPLES_PER_SEGMENT + 1);
        assert!((pts.first().unwrap().x - view.beat_to_x(rect, 0.0)).abs() < 0.01);
        assert!((pts.last().unwrap().x - view.beat_to_x(rect, 4.0)).abs() < 0.01);
    }

    #[test]
    fn insert_point_keeps_the_list_sorted_by_time() {
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        insert_point(&mut clip, 3.0, 40.0);
        insert_point(&mut clip, 1.0, 10.0);
        let times: Vec<f32> = clip.points.iter().map(|p| p.time_beats).collect();
        let mut sorted = times.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        assert_eq!(times, sorted);
        assert_eq!(
            clip.points.len(),
            4,
            "the original two endpoints plus the two new ones"
        );
    }

    /// Right-click's whole delete story, now split across the two shared
    /// pieces: find via `interior_point_near`, then `delete_point`.
    /// Removing a middle point must leave its former neighbors as an
    /// ordinary adjacent pair -- since the curve is drawn fresh from
    /// consecutive pairs every frame, nothing else needs to happen for the
    /// line to "reconnect".
    #[test]
    fn interior_point_near_then_delete_point_removes_only_the_targeted_middle_point() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        clip.points = vec![
            point(1, 0.0, 0.0),
            point(2, 3.0, 60.0),
            point(3, 8.0, 100.0),
        ];
        let middle_pos = egui::pos2(view.beat_to_x(rect, 3.0), value_to_y(60.0));
        let hit = interior_point_near(
            &clip.points,
            &beat_to_x,
            &value_to_y,
            middle_pos,
            POINT_HIT_RADIUS,
        );
        assert_eq!(hit, Some(2));
        assert!(delete_point(&mut clip.points, hit.unwrap()));
        assert_eq!(
            clip.points.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![1, 3],
            "only the middle point should be gone; the endpoints are untouched"
        );
    }

    /// `interior_point_near`'s own stated rule: the first and last points
    /// are never found, even if the press happens to land right on them --
    /// and `delete_point` refuses them too, even given their real id
    /// directly (belt and suspenders, since it's the shared piece the
    /// lane's `Delete` action calls without going through the hit test
    /// again).
    #[test]
    fn interior_point_near_and_delete_point_never_touch_the_first_or_last_point() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        clip.points = vec![point(1, 0.0, 0.0), point(2, 8.0, 100.0)];
        let first_pos = egui::pos2(view.beat_to_x(rect, 0.0), value_to_y(0.0));
        assert_eq!(
            interior_point_near(
                &clip.points,
                &beat_to_x,
                &value_to_y,
                first_pos,
                POINT_HIT_RADIUS
            ),
            None
        );
        assert!(!delete_point(&mut clip.points, 1));
        assert!(!delete_point(&mut clip.points, 2));
        assert_eq!(clip.points.len(), 2);
    }

    /// `classify_automation_press`'s own priority-1 job: an interior point
    /// is found within `LANE_POINT_HIT_RADIUS`, but the first/last points
    /// never are, even sitting right under the press.
    #[test]
    fn classify_automation_press_only_grabs_an_interior_point() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let points = vec![
            point(1, 0.0, 0.0),
            point(2, 4.0, 50.0),
            point(3, 8.0, 100.0),
        ];
        let window = (0.0, 8.0);
        let mid_pos = egui::pos2(view.beat_to_x(rect, 4.0), value_to_y(50.0));
        let hit =
            classify_automation_press(&points, window, &beat_to_x, &value_to_y, Some(mid_pos));
        assert_eq!(hit.map(|h| h.point_id), Some(2));

        let first_pos = egui::pos2(view.beat_to_x(rect, 0.0), value_to_y(0.0));
        assert!(classify_automation_press(
            &points,
            window,
            &beat_to_x,
            &value_to_y,
            Some(first_pos)
        )
        .is_none());
        let last_pos = egui::pos2(view.beat_to_x(rect, 8.0), value_to_y(100.0));
        assert!(classify_automation_press(
            &points,
            window,
            &beat_to_x,
            &value_to_y,
            Some(last_pos)
        )
        .is_none());
    }

    /// A point outside the placement's own window is unreachable, even if
    /// its mapped screen position would otherwise be within radius --
    /// the "reach" rule from Part B's review additions.
    #[test]
    fn classify_automation_press_ignores_a_point_outside_the_window() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let points = vec![
            point(1, 0.0, 0.0),
            point(2, 4.0, 50.0),
            point(3, 8.0, 100.0),
        ];
        // A window that trims the interior point away.
        let window = (5.0, 8.0);
        let mid_pos = egui::pos2(view.beat_to_x(rect, 4.0), value_to_y(50.0));
        assert!(
            classify_automation_press(&points, window, &beat_to_x, &value_to_y, Some(mid_pos))
                .is_none()
        );
    }

    /// `should_add_point_on_double_click`'s own rule: near the curve and
    /// away from every point says yes; near a point (interior, first or
    /// last) says no even if the curve also passes right through there.
    #[test]
    fn should_add_point_on_double_click_only_near_the_curve_and_off_every_point() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let clip_from = |points: Vec<AutomationPoint>| {
            let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
            clip.points = points;
            clip
        };
        let clip = clip_from(vec![point(1, 0.0, 0.0), point(2, 8.0, 100.0)]);
        let on_curve = egui::pos2(view.beat_to_x(rect, 4.0), value_to_y(50.0));
        assert!(should_add_point_on_double_click(
            &clip.points,
            &beat_to_x,
            &value_to_y,
            on_curve
        ));

        let on_first_point = egui::pos2(view.beat_to_x(rect, 0.0), value_to_y(0.0));
        assert!(!should_add_point_on_double_click(
            &clip.points,
            &beat_to_x,
            &value_to_y,
            on_first_point
        ));
        let on_last_point = egui::pos2(view.beat_to_x(rect, 8.0), value_to_y(100.0));
        assert!(!should_add_point_on_double_click(
            &clip.points,
            &beat_to_x,
            &value_to_y,
            on_last_point
        ));

        let far_away = egui::pos2(rect.left() + 5.0, rect.top() + 5.0);
        assert!(!should_add_point_on_double_click(
            &clip.points,
            &beat_to_x,
            &value_to_y,
            far_away
        ));
    }

    /// The bug this fixes: a fixed tension sign only bows a *rising*
    /// segment the way the mouse moved; a falling segment bowed the
    /// opposite way. Dragging up must bow the curve above the linear
    /// midpoint, and dragging down below it, for a rising segment and a
    /// falling one alike.
    #[test]
    fn bend_segment_follows_the_mouse_regardless_of_segment_slope() {
        for (a_value, b_value) in [(0.0, 100.0), (100.0, 0.0)] {
            let mut base = AutomationLibraryClip::new(1, "Test", 4.0);
            base.points = vec![point(1, 0.0, a_value), point(2, 4.0, b_value)];
            let linear_mid = (a_value + b_value) / 2.0;

            let mut up = base.clone();
            bend_segment(&mut up.points, 1, -20.0, 200.0); // drag up: negative delta_y
            let up_mid = automation::evaluate_curve(&up.points, 2.0).unwrap();
            assert!(
                up_mid > linear_mid,
                "drag up should bow above the linear midpoint for {a_value}->{b_value}, got {up_mid} vs {linear_mid}"
            );

            let mut down = base.clone();
            bend_segment(&mut down.points, 1, 20.0, 200.0); // drag down: positive delta_y
            let down_mid = automation::evaluate_curve(&down.points, 2.0).unwrap();
            assert!(
                down_mid < linear_mid,
                "drag down should bow below the linear midpoint for {a_value}->{b_value}, got {down_mid} vs {linear_mid}"
            );
        }
    }

    #[test]
    fn bend_segment_on_an_unknown_point_or_the_last_point_is_a_no_op() {
        let mut clip = AutomationLibraryClip::new(1, "Test", 4.0);
        clip.points = vec![point(1, 0.0, 0.0), point(2, 4.0, 100.0)];
        let before = clip.points.clone();
        bend_segment(&mut clip.points, 999, -20.0, 200.0); // no such point
        bend_segment(&mut clip.points, 2, -20.0, 200.0); // the last point has no segment after it
        assert_eq!(clip.points, before);
    }

    #[test]
    fn segment_at_resolves_the_left_points_id_within_the_window() {
        let points = vec![
            point(1, 0.0, 0.0),
            point(2, 4.0, 50.0),
            point(3, 8.0, 100.0),
        ];
        assert_eq!(segment_at(&points, (0.0, 8.0), 2.0), Some(1));
        assert_eq!(segment_at(&points, (0.0, 8.0), 6.0), Some(2));
        // Outside the window entirely: unreachable from the lane.
        assert_eq!(segment_at(&points, (5.0, 8.0), 2.0), None);
    }

    /// `end_point_near`'s own contract: finds the first and last point
    /// (never an interior one), and honors the window restriction the
    /// same way `classify_automation_press` does.
    #[test]
    fn end_point_near_finds_only_the_first_and_last_point() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let points = vec![
            point(1, 0.0, 0.0),
            point(2, 4.0, 50.0),
            point(3, 8.0, 100.0),
        ];
        let window = (0.0, 8.0);

        let first_pos = egui::pos2(beat_to_x(0.0), value_to_y(0.0));
        assert_eq!(
            end_point_near(&points, window, &beat_to_x, &value_to_y, Some(first_pos)),
            Some(1)
        );
        let last_pos = egui::pos2(beat_to_x(8.0), value_to_y(100.0));
        assert_eq!(
            end_point_near(&points, window, &beat_to_x, &value_to_y, Some(last_pos)),
            Some(3)
        );
        let mid_pos = egui::pos2(beat_to_x(4.0), value_to_y(50.0));
        assert_eq!(
            end_point_near(&points, window, &beat_to_x, &value_to_y, Some(mid_pos)),
            None,
            "the interior point must never be found here"
        );

        // Outside the window: unreachable, same reach rule as every other
        // lane point/segment hit test.
        let narrow_window = (5.0, 8.0);
        assert_eq!(
            end_point_near(
                &points,
                narrow_window,
                &beat_to_x,
                &value_to_y,
                Some(first_pos)
            ),
            None
        );
    }

    #[test]
    fn move_point_value_only_never_touches_time_or_length_for_either_end() {
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        clip.points = vec![point(1, 0.0, 0.0), point(2, 8.0, 100.0)];

        move_point_value_only(&mut clip.points, 1, 40.0);
        assert_eq!(clip.points[0].value, 40.0);
        assert_eq!(
            clip.points[0].time_beats, 0.0,
            "the first point's time must stay pinned"
        );
        assert_eq!(
            clip.length_beats, 8.0,
            "a first-point value drag must never resize the clip"
        );

        move_point_value_only(&mut clip.points, 2, 60.0);
        assert_eq!(clip.points[1].value, 60.0);
        assert_eq!(
            clip.points[1].time_beats, 8.0,
            "the last point's time must stay put"
        );
        assert_eq!(
            clip.length_beats, 8.0,
            "a last-point value drag must never resize the clip, unlike `move_point`'s own"
        );
    }

    /// Drags from the middle point (beat 8, value 50) with `button`
    /// through the real editor interaction, one input event per frame,
    /// and returns the clip afterwards.
    fn drag_middle_point_with(button: egui::PointerButton) -> AutomationLibraryClip {
        let mut clip = AutomationLibraryClip::new(1, "test", 16.0);
        insert_point(&mut clip, 8.0, 50.0);
        drag_from(&mut clip, button, 8.0);
        clip
    }

    fn drag_from(clip: &mut AutomationLibraryClip, button: egui::PointerButton, beat: f32) {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let y_to_value = |y: f32| (rect.bottom() - y) / rect.height() * 100.0;
        let start = egui::pos2(view.beat_to_x(rect, beat), value_to_y(50.0));
        let pressed = |pressed, pos| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let frames = [
            egui::Event::PointerMoved(start),
            pressed(true, start),
            egui::Event::PointerMoved(start + egui::vec2(20.0, 30.0)),
            egui::Event::PointerMoved(start + egui::vec2(40.0, 50.0)),
            pressed(false, start + egui::vec2(40.0, 50.0)),
        ];
        let ctx = crate::fonts::context();
        for event in frames {
            let input = egui::RawInput {
                events: vec![event],
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    handle_point_and_curve_interaction(
                        ui, rect, &view, clip, None, value_to_y, y_to_value,
                    );
                });
            });
        }
    }

    #[test]
    fn a_drag_past_the_clips_end_bends_nothing() {
        let mut clip = AutomationLibraryClip::new(1, "test", 4.0);
        let drawn = clip.points.clone();
        drag_from(&mut clip, egui::PointerButton::Primary, 6.0);
        assert_eq!(clip.points, drawn);
        drag_from(&mut clip, egui::PointerButton::Primary, 2.0);
        assert_ne!(clip.points, drawn, "on a segment it bends");
    }

    /// A middle-drag over the editor grid is the timeline pan; it must
    /// never also move the point it happened to start on.
    #[test]
    fn middle_drag_on_a_point_does_not_move_it() {
        let clip = drag_middle_point_with(egui::PointerButton::Middle);
        let middle = clip
            .points
            .iter()
            .find(|p| p.time_beats > 0.0 && p.time_beats < 16.0);
        let middle = middle.expect("the inserted point should still be there, unmoved");
        assert_eq!((middle.time_beats, middle.value), (8.0, 50.0));
        assert!(
            clip.points.iter().all(|p| p.tension == 0.0),
            "no segment bent either"
        );
    }

    /// The control case: the same gesture with the primary button really
    /// does move the point, so the test above isn't passing vacuously.
    #[test]
    fn primary_drag_on_a_point_moves_it() {
        let clip = drag_middle_point_with(egui::PointerButton::Primary);
        let moved = clip.points.iter().any(|p| {
            p.time_beats != 0.0 && p.time_beats != 16.0 && (p.time_beats, p.value) != (8.0, 50.0)
        });
        assert!(moved, "points after a primary drag: {:?}", clip.points);
    }

    /// Clicks `clip`'s editor grid at each of `beats` (at value 50), 0.03 s
    /// apart; returns the type-in text of the point menu left open, if any.
    fn click_grid(clip: &mut AutomationLibraryClip, beats: &[f32]) -> Option<String> {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let y_to_value = |y: f32| (rect.bottom() - y) / rect.height() * 100.0;
        let ctx = crate::fonts::context();
        let (mut time, mut typing) = (0.0, None);
        for &beat in beats {
            let pos = egui::pos2(view.beat_to_x(rect, beat), value_to_y(50.0));
            for button in [None, Some(true), Some(false)] {
                time += 0.03;
                let mut events = vec![egui::Event::PointerMoved(pos)];
                if let Some(pressed) = button {
                    events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let input = egui::RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        handle_point_and_curve_interaction(
                            ui,
                            rect,
                            &view,
                            clip,
                            Some(editor_snap_grid(4)),
                            value_to_y,
                            y_to_value,
                        );
                        let key = ui.id().with("automation_grid").with("point_menu");
                        typing = ui
                            .memory(|m| m.data.get_temp::<PointMenu>(key))
                            .and_then(|menu| menu.typing);
                    });
                });
            }
        }
        typing
    }

    fn flat_clip(domain: ClipDomain) -> AutomationLibraryClip {
        let mut clip = AutomationLibraryClip::new(1, "test", 16.0);
        clip.domain = domain;
        clip.points = vec![point(1, 0.0, 50.0), point(2, 16.0, 50.0)];
        clip.next_point_id = 3;
        clip
    }

    fn click_line_at(beats: &[f32]) -> usize {
        let mut clip = flat_clip(ClipDomain::Knob);
        click_grid(&mut clip, beats);
        clip.points.len()
    }

    /// A click on the line, then a quick click on it a few beats away, is
    /// two single clicks: egui's own double-click is pointer-global.
    #[test]
    fn two_quick_clicks_in_different_cells_add_no_point() {
        assert_eq!(click_line_at(&[2.0, 10.0]), 2);
    }

    #[test]
    fn a_double_click_on_the_line_adds_a_point() {
        assert_eq!(click_line_at(&[10.0, 10.0]), 3);
    }

    /// On a parameter lane's clip and on the tempo clip alike: a double-click on a point
    /// opens that point's value entry and adds nothing; on the line it still adds one.
    #[test]
    fn a_double_click_on_a_point_opens_its_value_entry() {
        for domain in [ClipDomain::Knob, ClipDomain::Tempo] {
            let mut clip = flat_clip(domain);
            insert_point(&mut clip, 8.0, 50.0);
            assert!(click_grid(&mut clip, &[8.0, 8.0]).is_some(), "{domain:?}");
            assert_eq!(clip.points.len(), 3, "{domain:?}: a point was added");
            let mut clip = flat_clip(domain);
            assert!(click_grid(&mut clip, &[10.0, 10.0]).is_none(), "{domain:?}");
            assert_eq!(clip.points.len(), 3, "{domain:?}: the line add is gone");
        }
    }

    /// Past the end, on either clip kind, the add is the new last point and the clip's
    /// length follows exactly as dragging the last point there does, in one undo step.
    #[test]
    fn a_double_click_past_the_end_adds_a_last_point_like_dragging_the_last_one() {
        for domain in [ClipDomain::Knob, ClipDomain::Tempo] {
            let mut clip = flat_clip(domain);
            clip.length_beats = 8.0;
            clip.points[1].time_beats = 8.0;
            let mut dragged = clip.clone();
            move_point(&mut dragged, 2, 12.0, 50.0);
            assert_eq!(click_grid(&mut clip, &[12.0, 12.0]), None);
            let last = clip.points.last().unwrap();
            assert_eq!(
                (clip.points.len(), last.time_beats),
                (3, 12.0),
                "{domain:?}"
            );
            assert_eq!(clip.length_beats, dragged.length_beats, "{domain:?}");
            let now = (clip.points.clone(), clip.mode, clip.length_beats);
            let (before, _, length) = clip.history.undo(now.clone()).unwrap();
            assert_eq!((before.len(), length), (2, 8.0), "{domain:?}");
            assert!(!clip.history.can_undo(), "{domain:?}: one undo step");
            let redone = clip.history.redo((before, clip.mode, length)).unwrap();
            assert_eq!((redone.0.len(), redone.2), (3, 12.0), "{domain:?}");
        }
    }

    /// A generated clip opens the LFO editor in its window, not the points
    /// editor, and what the editor returns reaches the app.
    #[test]
    fn a_generated_clip_opens_the_lfo_editor_window() {
        let ctx = crate::fonts::context();
        crate::headless_frame::draw_viewports_in_the_frame(&ctx);
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let id = app.create_generated_automation_clip(Default::default());
        app.automation_library
            .iter_mut()
            .for_each(|c| c.show_editor = c.id == id);
        let mut texts = String::new();
        let mut run = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            let full = crate::headless_frame::run_frame(&ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                app.draw_automation_editor_windows(ctx)
            });
            texts = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("|");
        };
        run(&mut app, Vec::new());
        assert!(
            texts.contains("SHAPE") && texts.contains("LEVEL"),
            "{texts}"
        );
        assert!(
            texts.contains(AUTOMATION_NAME_LABEL) && !texts.contains("Snap"),
            "the LFO header, not the points editor's toolbar: {texts}"
        );
    }

    /// The editor's Name field commits through `rename_automation_clip`:
    /// a name another clip has is made unique, and the rename is one undo
    /// step.
    #[test]
    fn the_editor_name_field_renames_through_the_app() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let first = app.create_automation_clip(4.0);
        let second = app.create_automation_clip(4.0);
        app.automation_library
            .iter_mut()
            .for_each(|c| c.show_editor = c.id == first);
        let name = |app: &SlimphonicApp, id| {
            app.automation_library
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .name
                .clone()
        };
        let (first_name, taken) = (name(&app, first), name(&app, second));
        let run = |app: &mut SlimphonicApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                app.draw_automation_editor_windows(ctx)
            });
        };
        run(&mut app, Vec::new());
        let field = crate::ui::widgets::name_field_id(EditorWindow::Automation(first));
        ctx.memory_mut(|m| m.request_focus(field));
        run(&mut app, Vec::new());
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        // "Automation 1" -> "Automation 2", the other clip's name.
        run(
            &mut app,
            vec![key(egui::Key::End), key(egui::Key::Backspace)],
        );
        let last = taken.chars().last().unwrap().to_string();
        run(&mut app, vec![egui::Event::Text(last)]);
        run(&mut app, vec![key(egui::Key::Enter)]);
        run(&mut app, Vec::new());
        let renamed = name(&app, first);
        assert!(renamed.starts_with(&taken), "{renamed}");
        assert_ne!(renamed, taken, "made unique");
        app.undo();
        assert_eq!(name(&app, first), first_name);
    }

    /// Every value label sits on its grid line, and the 0 % and 100 % labels are whole
    /// inside the window instead of clipped at the panel's edges.
    #[test]
    fn each_axis_label_sits_on_its_grid_line_and_the_end_labels_show_whole() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let id = app.create_automation_clip(4.0);
        app.automation_library
            .iter_mut()
            .for_each(|c| c.show_editor = c.id == id);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
        let mut labels = Vec::new();
        let mut lines = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let output = crate::headless_frame::run_frame(&ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                app.draw_automation_editor_windows(ctx)
            });
            labels.clear();
            lines.clear();
            for clipped in &output.shapes {
                match &clipped.shape {
                    egui::epaint::Shape::Text(t) if t.galley.text().ends_with('%') => {
                        let rect = t.galley.rect.translate(t.pos.to_vec2());
                        labels.push((t.galley.text().to_string(), rect, clipped.clip_rect));
                    }
                    egui::epaint::Shape::LineSegment { points, .. }
                        if points[0].y == points[1].y
                            && (points[1].x - points[0].x).abs() > 100.0 =>
                    {
                        lines.push(points[0].y)
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(labels.len(), 6, "{labels:?}");
        for (text, rect, clip) in &labels {
            assert!(
                lines.iter().any(|y| (y - rect.center().y).abs() < 0.5),
                "{text} at {} has no grid line in {lines:?}",
                rect.center().y
            );
            assert!(screen.contains_rect(*rect), "{text} outside the window");
            assert!(
                clip.contains_rect(*rect),
                "{text} clipped: {rect:?} {clip:?}"
            );
        }
    }
}
