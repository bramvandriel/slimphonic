//! The LFO-macher's editor: the panel an automation clip with a generator opens in its own
//! window. It reads the clip and returns `LfoEdit`s, each carrying the whole generator so two
//! changes in one frame compose; `SlimphonicApp::apply_lfo_edits` applies them after the
//! viewport loop that borrows the library (lessons 16 and 21 of `src/ui/CLAUDE.md`). The
//! shapes are the Schrittmacher's: `GestureEdge` says how an edit joins the undo history,
//! and the window is sized from the panel's own measured layout.

use std::sync::Mutex;

use eframe::egui;

use super::automation_ui::{
    edit_curve_points, segment_screen_points, CurveEditRules, CurveMapping, EndPointTimes,
};
use super::widgets::{
    button_pill, knob_column, knob_ui, pill_width_for, text_width, titled_pane, undo_redo_request,
    widget_state_scope, KnobFormat, KnobSize, WidgetState,
};
use crate::app_clips::ClipColor;
use crate::automation::lfo::{LfoGenerator, LfoShape, Polarity};
use crate::automation::AutomationLibraryClip;
use crate::edit_history::UndoStep;
use crate::midi_generator::GestureEdge;
use crate::theme;

const GAP: f32 = 6.0;

/// The custom curve's plot, in points.
const CURVE_HEIGHT: f32 = 64.0;
/// A custom point's grab radius and the closest two may come, in phase.
const MIN_POINT_GAP: f32 = 0.01;

/// One edit from the editor, applied after the viewport loop.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct LfoEdit {
    pub clip_id: u64,
    pub lfo: LfoGenerator,
    pub gesture: GestureEdge,
}

/// What one frame of the panel asks for.
#[derive(Default)]
pub(crate) struct PanelOutput {
    pub edits: Vec<LfoEdit>,
    /// Ctrl+Z / Ctrl+Y or the buttons: the window steps the clip's history.
    pub history_step: Option<UndoStep>,
    /// What the panel drew, the union of its widgets: the window is sized from it.
    pub size: egui::Vec2,
}

/// What the window does with a frame of its panel.
#[derive(Default)]
pub(crate) struct WindowOutput {
    pub edits: Vec<LfoEdit>,
    /// The generator the editor's own undo or redo yielded, to set without a new history
    /// entry (`SlimphonicApp::set_lfo`).
    pub from_history: Option<LfoGenerator>,
}

/// The generator being edited this frame and the edits made to it so far.
struct Editor {
    clip_id: u64,
    working: LfoGenerator,
    edits: Vec<LfoEdit>,
}

impl Editor {
    fn new(clip_id: u64, lfo: &LfoGenerator) -> Self {
        Self {
            clip_id,
            working: lfo.clone(),
            edits: Vec::new(),
        }
    }

    /// Applies `change` to the working copy; a change that alters nothing makes no edit.
    fn change(&mut self, gesture: GestureEdge, change: impl FnOnce(&mut LfoGenerator)) {
        let before = self.working.clone();
        change(&mut self.working);
        if self.working != before {
            self.edits.push(LfoEdit {
                clip_id: self.clip_id,
                lfo: self.working.clone(),
                gesture,
            });
        }
    }
}

/// One frame of the editor for `clip`, which must be a generated clip.
pub(crate) fn draw_panel(ui: &mut egui::Ui, clip: &AutomationLibraryClip) -> PanelOutput {
    let mut out = PanelOutput::default();
    let Some(lfo) = &clip.generator else {
        debug_assert!(false, "the LFO editor was opened on a drawn clip");
        return out;
    };
    let mut ed = Editor::new(clip.id, lfo);
    #[cfg(test)]
    test_geometry::clear(ui.ctx());
    let accent = clip.color();
    let drawn = ui.scope(|ui| {
        *ui.visuals_mut() = theme::plugin_visuals(accent);
        ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
        out.history_step = top_bar(ui, clip);
        ui.horizontal_top(|ui| {
            shape_pane(ui, &mut ed, accent);
            level_pane(ui, &mut ed, accent);
        });
    });
    // The scope's own rect: a `CentralPanel`'s `ui.min_rect()` is its whole space.
    out.size = drawn.response.rect.size();
    out.edits = ed.edits;
    out
}

/// One frame of the editor window's body: the panel, then the history step it asked for.
pub(crate) fn window_body(ui: &mut egui::Ui, clip: &mut AutomationLibraryClip) -> WindowOutput {
    // Scrolls only if the user makes the window smaller than its measured size.
    let panel = egui::ScrollArea::both()
        .id_salt(("lfo_editor_scroll", clip.id))
        .auto_shrink([false, false])
        .drag_to_scroll(false)
        .show(ui, |ui| draw_panel(ui, clip))
        .inner;
    let from_history = panel.history_step.and_then(|step| step_history(clip, step));
    WindowOutput {
        edits: panel.edits,
        from_history,
    }
}

/// Steps the clip's generator history; the generator to set, if there was a step to take.
pub(crate) fn step_history(
    clip: &mut AutomationLibraryClip,
    step: UndoStep,
) -> Option<LfoGenerator> {
    let current = clip.generator.clone()?;
    match step {
        UndoStep::Undo => clip.generator_history.undo(current),
        UndoStep::Redo => clip.generator_history.redo(current),
    }
}

/// Undo and redo.
fn top_bar(ui: &mut egui::Ui, clip: &AutomationLibraryClip) -> Option<UndoStep> {
    ui.horizontal(|ui| {
        let keys = !ui.ctx().wants_keyboard_input();
        undo_redo_request(
            ui,
            clip.generator_history.can_undo(),
            clip.generator_history.can_redo(),
            keys,
        )
    })
    .inner
}

// --------------------------------------------------------------------------- the panes

fn shape_pane(ui: &mut egui::Ui, ed: &mut Editor, accent: egui::Color32) {
    titled_pane(ui, "Shape", 0.0, None, |ui| {
        let labels: Vec<&str> = LfoShape::ALL.iter().map(|s| s.label()).collect();
        let pill = pill_width_for(ui, &labels);
        for row in LfoShape::ALL.chunks(4) {
            ui.horizontal(|ui| {
                for shape in row {
                    if button_pill(ui, shape.label(), ed.working.shape == *shape, pill).clicked() {
                        ed.change(GestureEdge::Instant, |l| l.shape = *shape);
                    }
                }
            });
        }
        let row_width = 4.0 * pill + 3.0 * ui.spacing().item_spacing.x;
        custom_curve(ui, ed, row_width);

        let shape = ed.working.shape;
        ui.horizontal(|ui| {
            let sizes = KnobSize::M;
            widget_state_scope(
                ui,
                WidgetState::active_if(shape == LfoShape::Square),
                |ui| {
                    if let Some((value, edge)) = float_knob(
                        ui,
                        ed.id("pulse_width"),
                        "Pulse width",
                        ed.working.pulse_width,
                        (5.0, 95.0),
                        50.0,
                        KnobFormat::Percent {
                            hundred_percent_at: 100.0,
                        },
                        sizes,
                        accent,
                    ) {
                        ed.change(edge, |l| l.pulse_width = value);
                    }
                },
            );
            widget_state_scope(ui, WidgetState::active_if(shape.has_smooth()), |ui| {
                if let Some((value, edge)) = float_knob(
                    ui,
                    ed.id("smooth"),
                    "Smooth",
                    ed.working.smooth,
                    (0.0, 1.0),
                    0.0,
                    KnobFormat::Percent {
                        hundred_percent_at: 1.0,
                    },
                    sizes,
                    accent,
                ) {
                    ed.change(edge, |l| l.smooth = value);
                }
            });
            if let Some((value, edge)) = int_knob(
                ui,
                ed.id("steps"),
                "Steps",
                ed.working.steps as i32,
                (0, crate::automation::lfo::MAX_STEPS as i32),
                0,
                sizes,
                accent,
            ) {
                ed.change(edge, |l| l.steps = value as u32);
            }
        });
        ui.horizontal(|ui| {
            let width = pill_width_for(ui, &["Invert", "New seed"]);
            if button_pill(ui, "Invert", ed.working.invert, width)
                .on_hover_text("Turn the wave upside down")
                .clicked()
            {
                ed.change(GestureEdge::Instant, |l| l.invert = !l.invert);
            }
            widget_state_scope(ui, WidgetState::active_if(shape.is_random()), |ui| {
                if button_pill(ui, "New seed", false, width)
                    .on_hover_text("Draw a different random sequence")
                    .clicked()
                {
                    let seed = next_seed(ui.ctx(), ed.working.seed);
                    ed.change(GestureEdge::Instant, |l| l.seed = seed);
                }
            });
        });
    });
}

fn level_pane(ui: &mut egui::Ui, ed: &mut Editor, accent: egui::Color32) {
    titled_pane(ui, "Level", 0.0, None, |ui| {
        ui.horizontal(|ui| {
            let percent = KnobFormat::Percent {
                hundred_percent_at: 100.0,
            };
            if let Some((value, edge)) = float_knob(
                ui,
                ed.id("centre"),
                "Centre",
                ed.working.centre,
                (0.0, 100.0),
                50.0,
                percent,
                KnobSize::L,
                accent,
            ) {
                ed.change(edge, |l| l.centre = value);
            }
            if let Some((value, edge)) = float_knob(
                ui,
                ed.id("depth"),
                "Depth",
                ed.working.depth,
                (0.0, 100.0),
                50.0,
                percent,
                KnobSize::L,
                accent,
            ) {
                ed.change(edge, |l| l.depth = value);
            }
        });
        let labels: Vec<&str> = Polarity::ALL.iter().map(|p| p.label()).collect();
        let width = pill_width_for(ui, &labels);
        ui.horizontal(|ui| {
            for polarity in Polarity::ALL {
                let hover = match polarity {
                    Polarity::Bipolar => "The wave swings around the centre",
                    Polarity::UnipolarUp => "The centre is the floor; the wave rises from it",
                    Polarity::UnipolarDown => "The centre is the ceiling; the wave falls from it",
                };
                if button_pill(ui, polarity.label(), ed.working.polarity == polarity, width)
                    .on_hover_text(hover)
                    .clicked()
                {
                    ed.change(GestureEdge::Instant, |l| l.polarity = polarity);
                }
            }
        });
    });
}

impl Editor {
    /// A widget id of this editor's clip.
    fn id(&self, what: &'static str) -> egui::Id {
        egui::Id::new(("lfo_editor", what, self.clip_id))
    }
}

// ------------------------------------------------------------------------ the custom curve

/// The Custom shape's one cycle: drawn always (the other shapes show it dimmed and inert),
/// edited by `edit_curve_points` while the shape is Custom.
fn custom_curve(ui: &mut egui::Ui, ed: &mut Editor, width: f32) {
    let editable = ed.working.shape == LfoShape::Custom;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, CURVE_HEIGHT), egui::Sense::hover());
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "curve".to_string(), rect);
    let plot = rect.shrink(4.0);
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    let mid = plot.center().y;
    painter.hline(
        plot.x_range(),
        mid,
        egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color().gamma_multiply(0.4)),
    );
    let time_to_x = |t: f32| plot.left() + t * plot.width();
    let x_to_time = |x: f32| ((x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0);
    let value_to_y = |v: f32| plot.bottom() - v * plot.height();
    let y_to_value = |y: f32| ((plot.bottom() - y) / plot.height().max(1.0)).clamp(0.0, 1.0);
    if !editable {
        let line = ui.visuals().weak_text_color();
        for w in ed.working.custom.windows(2) {
            let pts = segment_screen_points(&w[0], &w[1], &time_to_x, &value_to_y);
            painter.add(egui::Shape::line(pts, egui::Stroke::new(1.5_f32, line)));
        }
        return;
    }
    let mapping = CurveMapping {
        time_to_x: &time_to_x,
        x_to_time: &x_to_time,
        value_to_y: &value_to_y,
        y_to_value: &y_to_value,
    };
    let next_id = ed.working.custom.iter().map(|p| p.id).max().unwrap_or(0) + 1;
    let rules = CurveEditRules {
        time_range: (0.0, 1.0),
        end_times: EndPointTimes::Pinned,
        max_points: Some(*crate::automation::lfo::CUSTOM_POINTS.end()),
        snap: None,
        min_time_gap: MIN_POINT_GAP,
        linked_end_values: true,
        wrap_period: None,
        new_point_id: next_id,
    };
    let id = ed.id("custom_curve");
    let before = ed.working.custom.clone();
    let mut points = before.clone();
    let result = edit_curve_points(ui, id, rect, &mut points, &mapping, &rules, &mut |_| {});
    super::automation_ui::paint_curve(ui.painter(), &points, &time_to_x, &value_to_y);
    let changed = result.edit.is_some() && points != before;
    let dragging = result.response.dragged_by(egui::PointerButton::Primary);
    let edge = track_gesture(ui, id, dragging, changed);
    if changed {
        ed.change(edge, |l| l.custom = points);
    }
    result
        .response
        .on_hover_text("Double-click the line to add a point, right-click a point to remove it, drag the line to bend it");
}

// ------------------------------------------------------------------------------- the knobs

/// The `GestureEdge` a change this frame would carry. Called every frame of a widget, changed
/// or not, so the remembered "a drag's undo step is open" flag ends with the drag: a change
/// outside a drag is one `Instant` step, the first changing frame of a drag opens a step
/// (`Begin`) and the rest fold into it (`Continue`).
fn track_gesture(ui: &egui::Ui, id: egui::Id, dragging: bool, changed: bool) -> GestureEdge {
    let open_id = id.with("open");
    let was_open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
    ui.memory_mut(|m| {
        m.data
            .insert_temp(open_id, dragging && (was_open || changed))
    });
    match (dragging, was_open) {
        (false, _) => GestureEdge::Instant,
        (true, false) => GestureEdge::Begin,
        (true, true) => GestureEdge::Continue,
    }
}

/// The width of a labelled knob's column: the label, or the knob, whichever is wider.
fn column_width(ui: &egui::Ui, label: &str, size: KnobSize) -> f32 {
    (text_width(ui, label, egui::TextStyle::Body) + 8.0).max(size.px() + 8.0)
}

/// A labelled continuous knob: the new value and how it was reached, if it changed.
#[allow(clippy::too_many_arguments)]
fn float_knob(
    ui: &mut egui::Ui,
    id: egui::Id,
    label: &str,
    value: f32,
    (min, max): (f32, f32),
    default: f32,
    format: KnobFormat,
    size: KnobSize,
    accent: egui::Color32,
) -> Option<(f32, GestureEdge)> {
    knob_column(ui, label, column_width(ui, label, size), |ui| {
        let mut v = value;
        let response = knob_ui(
            ui,
            id,
            &mut v,
            min,
            max,
            size,
            default,
            format,
            Some(egui::Color32::BLACK),
            Some(accent),
        );
        #[cfg(test)]
        test_geometry::note(ui.ctx(), label.to_string(), response.rect);
        let edge = track_gesture(ui, id, response.dragged(), v != value);
        (v != value).then_some((v, edge))
    })
}

/// [`float_knob`] for a whole number: the knob's own position stays unrounded in egui
/// memory while the model gets the rounded value (lesson 4 of `src/ui/CLAUDE.md`).
#[allow(clippy::too_many_arguments)]
fn int_knob(
    ui: &mut egui::Ui,
    id: egui::Id,
    label: &str,
    value: i32,
    (min, max): (i32, i32),
    default: i32,
    size: KnobSize,
    accent: egui::Color32,
) -> Option<(i32, GestureEdge)> {
    knob_column(ui, label, column_width(ui, label, size), |ui| {
        let raw_id = id.with("raw");
        let mut raw = ui
            .memory(|m| m.data.get_temp::<f32>(raw_id))
            .filter(|r| r.round() as i32 == value)
            .unwrap_or(value as f32);
        let response = knob_ui(
            ui,
            id,
            &mut raw,
            min as f32,
            max as f32,
            size,
            default as f32,
            KnobFormat::Raw {
                decimals: 0,
                suffix: "",
            },
            Some(egui::Color32::BLACK),
            Some(accent),
        );
        #[cfg(test)]
        test_geometry::note(ui.ctx(), label.to_string(), response.rect);
        ui.memory_mut(|m| m.data.insert_temp(raw_id, raw));
        let new = (raw.round() as i32).clamp(min, max);
        let edge = track_gesture(ui, id, response.dragged(), new != value);
        (new != value).then_some((new, edge))
    })
}

/// A seed different from `seed`, from a counter in egui memory so a click makes the same
/// sequence of seeds in a test.
fn next_seed(ctx: &egui::Context, seed: u64) -> u64 {
    let id = egui::Id::new("lfo_seed_counter");
    let n: u64 = ctx.memory(|m| m.data.get_temp(id)).unwrap_or(0);
    ctx.memory_mut(|m| m.data.insert_temp(id, n + 1));
    // splitmix64 of the old seed and the counter: any change makes a new lattice.
    let mut z = seed.wrapping_add((n + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

// ------------------------------------------------------------------------------ the window

/// The window's inner size, at the window's scale. The panel is laid out once in a headless
/// context with the app's fonts (lessons 2 and 5) and kept per scale: every control has a
/// fixed width, so no generator's values change the layout.
pub(crate) fn measured_window_size() -> egui::Vec2 {
    static CACHE: Mutex<Vec<(u32, egui::Vec2)>> = Mutex::new(Vec::new());
    let scale = crate::fonts::probe_pixels_per_point();
    let key = scale.to_bits();
    if let Ok(cache) = CACHE.lock() {
        if let Some(found) = cache.iter().find(|e| e.0 == key) {
            return found.1;
        }
    }
    let size = measured_window_size_in(crate::fonts::context_at(scale));
    if let Ok(mut cache) = CACHE.lock() {
        cache.push((key, size));
    }
    size
}

/// [`measured_window_size`] in `ctx`: the panel's content plus the window's own central
/// panel margin, and `MEASURED_SIZE_SAFETY_MARGIN` against float slack.
pub(crate) fn measured_window_size_in(ctx: egui::Context) -> egui::Vec2 {
    let content = super::panel_probe::probe_frame_in(ctx, |ui| {
        let mut clip = AutomationLibraryClip::new_generated(
            0,
            "probe",
            LfoGenerator::default(),
            crate::time_signature::TimeSignature::COMMON.bar_beats(),
        );
        // The widest layout: every control in play.
        if let Some(lfo) = clip.generator.as_mut() {
            lfo.shape = LfoShape::Custom;
        }
        draw_panel(ui, &clip).size
    });
    content
        + egui::Vec2::splat(
            2.0 * super::effects_ui::CENTRAL_PANEL_MARGIN
                + super::panel_probe::MEASURED_SIZE_SAFETY_MARGIN,
        )
}

/// Where the last frame put each knob and the curve, by label, for the tests.
#[cfg(test)]
pub(super) mod test_geometry {
    use eframe::egui;

    type Found = Vec<(String, egui::Rect)>;

    fn id() -> egui::Id {
        egui::Id::new("lfo_test_geometry")
    }

    pub(super) fn clear(ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp::<Found>(id(), Vec::new()));
    }

    pub(super) fn note(ctx: &egui::Context, what: String, rect: egui::Rect) {
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Found>(id()).push((what, rect)));
    }

    pub(crate) fn find(ctx: &egui::Context, what: &str) -> Option<egui::Rect> {
        ctx.data(|d| d.get_temp::<Found>(id()))
            .and_then(|all| all.into_iter().find(|(name, _)| name == what))
            .map(|(_, rect)| rect)
    }
}

#[cfg(test)]
mod tests;
