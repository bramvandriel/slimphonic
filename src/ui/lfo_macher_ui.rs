//! The LFO-macher's editor: the panel an automation clip with a generator opens in its own
//! window. It reads the clip and returns `LfoEdit`s, each carrying the whole generator so two
//! changes in one frame compose; `SlimphonicApp::apply_lfo_edits` applies them after the
//! viewport loop that borrows the library (lessons 16 and 21 of `docs/ui-lessons.md`). The
//! shapes are the Schrittmacher's: `GestureEdge` says how an edit joins the undo history,
//! and the window is sized from the panel's own measured layout.

use std::sync::Mutex;

use eframe::egui;

use super::automation_ui::{
    edit_curve_points, mode_dropdown, CurveEditRules, CurveMapping, EndPointTimes,
};
use super::timeline::{
    apply_span_pan_gesture, apply_span_zoom_gesture, draw_beat_grid, draw_span_scrollbar,
    paint_grid_line, TimelineView,
};
use super::widgets::{
    button_pill, envelope_polyline, knob_column, knob_ui, name_field, nearest_envelope,
    nested_knob_ui, pill_width_for, pill_width_padded, pill_width_tight, rate_control,
    tension_after_drag, text_width, titled_pane, track_gesture, undo_redo_request,
    widget_state_scope, KnobFormat, KnobSize, RateSpec, RateState, WidgetState, ENVELOPE_GRAB,
    NAME_FIELD_WIDTH, PANE_MARGIN,
};
use crate::automation::lfo::{
    Division, LfoGenerator, LfoRate, LfoShape, Polarity, DIVISION_LABELS, HZ_RANGE,
};
use crate::automation::modes::NEUTRAL_PERCENT;
use crate::automation::tempo::{factor_of_percent, percent_of_factor};
use crate::automation::{AutomationLibraryClip, AutomationPoint, ClipMode};
use crate::edit_history::GestureEdge;
use crate::edit_history::UndoStep;
use crate::theme;
use crate::time_signature::GridLine;

const GAP: f32 = 6.0;

/// The custom curve's plot, in points, until the Level pane has said where its pills end;
/// and the least it may be.
const CURVE_HEIGHT: f32 = 64.0;
const MIN_CURVE_HEIGHT: f32 = 32.0;
/// A custom point's grab radius and the closest two may come, in phase.
const MIN_POINT_GAP: f32 = 0.01;

/// What the window knows that the panel cannot work out itself.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PanelCtx {
    pub meter: crate::time_signature::TimeSignature,
    /// The song's tempo: a free rate (Hz) is a number of beats per cycle at it.
    pub bpm: f32,
    /// The panel's accent: the clip's colour (`automation_clip_color`).
    pub accent: egui::Color32,
    /// The modes the header's dropdown offers, from where the clip is placed.
    pub offers: crate::automation::ModeOffers,
}

impl PanelCtx {
    /// The meter's bar length in beats: the fades are set in whole bars.
    fn bar_beats(&self) -> f32 {
        self.meter.bar_beats()
    }
}

impl Default for PanelCtx {
    fn default() -> Self {
        Self {
            meter: crate::time_signature::TimeSignature::COMMON,
            bpm: 120.0,
            accent: theme::palette().daw_accent,
            offers: crate::automation::mode_offers(crate::automation::ClipDomain::Knob, true, &[]),
        }
    }
}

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
    /// A name typed into the header's Name field, for the app to commit.
    pub renamed: Option<String>,
    /// A mode chosen in the header's dropdown, for the app to commit.
    pub mode: Option<ClipMode>,
    /// What the panel drew, the union of its widgets: the window is sized from it.
    pub size: egui::Vec2,
}

/// What the window does with a frame of its panel.
#[derive(Default)]
pub(crate) struct WindowOutput {
    pub edits: Vec<LfoEdit>,
    /// The generator the editor's own undo or redo yielded, to set without a new history
    /// entry (`SlimphonicApp::set_lfo`).
    pub from_history: Option<(LfoGenerator, ClipMode)>,
    /// What the header asked of the app (`PanelOutput`).
    pub renamed: Option<String>,
    pub mode: Option<ClipMode>,
}

/// The generator being edited this frame and the edits made to it so far.
struct Editor {
    clip_id: u64,
    working: LfoGenerator,
    /// How the clip combines with the knob: what Level and Centre read as.
    mode: ClipMode,
    edits: Vec<LfoEdit>,
}

impl Editor {
    fn new(clip_id: u64, lfo: &LfoGenerator, mode: ClipMode) -> Self {
        Self {
            clip_id,
            working: lfo.clone(),
            mode,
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
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    clip: &AutomationLibraryClip,
    ctx: &PanelCtx,
) -> PanelOutput {
    let mut out = PanelOutput::default();
    let Some(lfo) = clip.generator() else {
        debug_assert!(false, "the LFO editor was opened on a drawn clip");
        return out;
    };
    let mut ed = Editor::new(clip.id, lfo, clip.mode);
    #[cfg(test)]
    test_geometry::clear(ui.ctx());
    let accent = ctx.accent;
    let drawn = ui.scope(|ui| {
        *ui.visuals_mut() = theme::plugin_visuals(accent);
        ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
        header_row(ui, clip, ctx, &mut out);
        presets_row(ui, &mut ed, accent);
        run_view(ui, &mut ed, accent, ctx);
        pane_row(ui, &mut ed, accent, ctx);
    });
    // The scope's own rect: a `CentralPanel`'s `ui.min_rect()` is its whole space.
    out.size = drawn.response.rect.size();
    out.edits = ed.edits;
    out
}

/// One frame of the editor window's body: the panel, then the history step it asked for.
pub(crate) fn window_body(
    ui: &mut egui::Ui,
    clip: &mut AutomationLibraryClip,
    ctx: &PanelCtx,
) -> WindowOutput {
    // Scrolls only if the user makes the window smaller than its measured size.
    let panel = crate::ui::widgets::panel_scroll_area()
        .id_salt(("lfo_editor_scroll", clip.id))
        .auto_shrink([false, false])
        .scroll_source(egui::scroll_area::ScrollSource {
            drag: false,
            ..egui::scroll_area::ScrollSource::ALL
        })
        .show(ui, |ui| draw_panel(ui, clip, ctx))
        .inner;
    let from_history = panel.history_step.and_then(|step| step_history(clip, step));
    WindowOutput {
        edits: panel.edits,
        from_history,
        renamed: panel.renamed,
        mode: panel.mode,
    }
}

/// Steps the clip's generator history; the generator and mode to set, if there was a step
/// to take.
pub(crate) fn step_history(
    clip: &mut AutomationLibraryClip,
    step: UndoStep,
) -> Option<(LfoGenerator, ClipMode)> {
    let current = (clip.generator().cloned()?, clip.mode);
    match step {
        UndoStep::Undo => clip.generator_history.undo(current),
        UndoStep::Redo => clip.generator_history.redo(current),
    }
}

/// The header row, as the automation clip editor's: Name, the mode dropdown right after it
/// and the undo/redo buttons (with Ctrl+Z / Ctrl+Y), then a separator. One line: the row is
/// as tall as its tallest element and every element is centred in it (lesson 26).
fn header_row(
    ui: &mut egui::Ui,
    clip: &AutomationLibraryClip,
    ctx: &PanelCtx,
    out: &mut PanelOutput,
) {
    let height = ui.spacing().interact_size.y;
    let centred = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(egui::vec2(VIEW_SIZE.x, height), centred, |ui| {
        ui.set_min_size(egui::vec2(VIEW_SIZE.x, height));
        ui.label(super::automation_ui::AUTOMATION_NAME_LABEL);
        let owner = crate::editor_window::EditorWindow::Automation(clip.id);
        out.renamed = name_field(ui, owner, &clip.name, NAME_FIELD_WIDTH);
        let (mode, mode_rect) = mode_dropdown(ui, clip, &ctx.offers);
        out.mode = mode;
        let history = &clip.generator_history;
        out.history_step = undo_redo_request(ui, history.can_undo(), history.can_redo());
        #[cfg(test)]
        {
            let name_rect = ui
                .ctx()
                .read_response(super::widgets::name_field_id(owner))
                .map(|r| r.rect);
            test_geometry::note(
                ui.ctx(),
                "header:name".into(),
                name_rect.unwrap_or(egui::Rect::NOTHING),
            );
            test_geometry::note(ui.ctx(), "header:mode".into(), mode_rect);
        }
        #[cfg(not(test))]
        let _ = mode_rect;
    });
    // Held to the panel's width: a separator spans whatever the row offers.
    ui.scope(|ui| {
        ui.set_max_width(VIEW_SIZE.x);
        ui.separator();
    });
}

// --------------------------------------------------------------------------- the panes

/// The four panes side by side, all as tall as the tallest: each reports the
/// height its content needs, and the next frame gives every pane the largest
/// (a frame later, so a pane that shrinks, the Shape pane leaving Custom, lets
/// the row shrink too).
fn pane_row(ui: &mut egui::Ui, ed: &mut Editor, accent: egui::Color32, ctx: &PanelCtx) {
    let height_id = ed.id("pane_height");
    let height: f32 = ui.memory(|m| m.data.get_temp(height_id)).unwrap_or(0.0);
    let needed = ui
        .horizontal_top(|ui| {
            let (row_left, row_top) = (ui.cursor().left(), ui.cursor().top());
            let shape = shape_pane(ui, ed, height, row_top);
            let rate = rate_pane(ui, ed, accent, height);
            let level = level_pane(ui, ed, accent, height, rate.1.width());
            // The Fade pane takes the rest, so the row ends where the example run does.
            let fade_width = row_left + VIEW_SIZE.x - ui.cursor().left();
            let fade = fade_pane(ui, ed, accent, ctx, height, fade_width);
            [shape.0, rate.0, level.0, fade.0]
        })
        .inner
        .into_iter()
        .fold(0.0, f32::max);
    if (needed - height).abs() > 0.5 {
        ui.memory_mut(|m| m.data.insert_temp(height_id, needed));
        ui.ctx().request_repaint();
    }
}

/// A titled pane at least `min_height` tall, `width` wide when given: the height its
/// content needs, and the pane's rect.
fn equal_pane(
    ui: &mut egui::Ui,
    title: &str,
    min_height: f32,
    width: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> (f32, egui::Rect) {
    let (rect, content_bottom) = titled_pane(ui, title, min_height, width, |ui| {
        add_contents(ui);
        // The cursor, not the min rect: the pane stretches that to `min_height`.
        ui.cursor().top() - ui.spacing().item_spacing.y
    });
    #[cfg(test)]
    test_geometry::note(ui.ctx(), format!("pane:{title}"), rect);
    (content_bottom + PANE_MARGIN - rect.top(), rect)
}

/// The eight shape pills and, under them, the Custom curve's room: the curve shows only
/// for Custom, its room is kept for every shape so the pane does not change height. The
/// room ends where the Level pane's last pill does (last frame's, `level_floor`, below the
/// row's top `row_top`), so both panes' contents end on one line.
fn shape_pane(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    min_height: f32,
    row_top: f32,
) -> (f32, egui::Rect) {
    let floor: Option<f32> = ui.memory(|m| m.data.get_temp(ed.id("level_floor")));
    equal_pane(ui, "Shape", min_height, None, |ui| {
        let labels: Vec<&str> = LfoShape::ALL.iter().map(|s| s.label()).collect();
        // The widest label and 4 px a side: tighter than `pill_width_tight`, so the four
        // panes fit under the example run.
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let pill = pill_width_padded(ui, &labels, &font, 8.0, 0.0);
        for row in LfoShape::ALL.chunks(4) {
            ui.horizontal(|ui| {
                for shape in row {
                    if button_pill(ui, shape.label(), ed.working.shape == *shape, pill).clicked() {
                        // A random shape draws a new sequence on every click.
                        let seed = shape
                            .is_random()
                            .then(|| next_seed(ui.ctx(), ed.working.seed));
                        ed.change(GestureEdge::Instant, |l| {
                            l.shape = *shape;
                            if let Some(seed) = seed {
                                l.seed = seed;
                            }
                        });
                    }
                }
            });
        }
        let row_width = 4.0 * pill + 3.0 * ui.spacing().item_spacing.x;
        let height = floor.map_or(CURVE_HEIGHT, |floor| {
            (row_top + floor - ui.cursor().top()).max(MIN_CURVE_HEIGHT)
        });
        let size = egui::vec2(row_width, height);
        if ed.working.shape == LfoShape::Custom {
            custom_curve(ui, ed, size);
        } else {
            // Only the canvas's outline, so the pane keeps its height and shows where the
            // curve appears.
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            #[cfg(test)]
            test_geometry::note(ui.ctx(), "curve outline".to_string(), rect);
            let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
            ui.painter()
                .rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside);
        }
    })
}

/// Pulse width, Smooth and Steps: off the Shape pane for now (Bram, 2026-10-25),
/// kept so they can come back; the model and the renderer still honour them.
/// Its marker also keeps `int_knob` and `LfoShape::has_smooth` (`automation/lfo.rs`)
/// from warning: they are only reachable through it. Bram decided to leave all three.
#[allow(dead_code)]
fn shape_detail_knobs(ui: &mut egui::Ui, ed: &mut Editor, accent: egui::Color32) {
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
}

/// Centre and Depth, the polarity pills stacked under them, the pane `width` wide (the
/// Rate pane's).
/// How the Level pane's knobs read per mode (decision 5 of the modes plan). The stored
/// values stay 0..100 whatever the mode: Centre 50 is the neutral line, and Depth 100 swings
/// a Bipolar wave over the whole axis, so it reads as +-50 % of rotation in Add and as
/// x0.5..x2 in Multiply.
fn depth_format(mode: ClipMode) -> KnobFormat {
    match mode {
        ClipMode::Absolute => KnobFormat::Percent {
            hundred_percent_at: 100.0,
        },
        ClipMode::Add => KnobFormat::Mapped {
            show: |d| format!("±{:.0} %", d / 2.0),
            number: |d| format!("{:.0}", d / 2.0),
            from_number: |n| (n * 2.0).clamp(0.0, 100.0),
        },
        ClipMode::Multiply => KnobFormat::Mapped {
            show: |d| format!("x{:.2}", (d / 100.0).exp2()),
            number: |d| format!("{:.2}", (d / 100.0).exp2()),
            from_number: |n| (n.max(1.0).log2() * 100.0).clamp(0.0, 100.0),
        },
    }
}

/// The Centre knob's reading: free in every mode, read as the offset or factor it makes.
fn centre_format(mode: ClipMode) -> KnobFormat {
    match mode {
        ClipMode::Absolute => KnobFormat::Percent {
            hundred_percent_at: 100.0,
        },
        ClipMode::Add => KnobFormat::Mapped {
            show: |c| format!("{:+.0} %", c - NEUTRAL_PERCENT),
            number: |c| format!("{:.0}", c - NEUTRAL_PERCENT),
            from_number: |n| (n + NEUTRAL_PERCENT).clamp(0.0, 100.0),
        },
        ClipMode::Multiply => KnobFormat::Mapped {
            show: |c| format!("x{:.2}", factor_of_percent(c)),
            number: |c| format!("{:.2}", factor_of_percent(c)),
            from_number: |n| percent_of_factor(n.max(0.01)).clamp(0.0, 100.0),
        },
    }
}

fn level_pane(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    accent: egui::Color32,
    min_height: f32,
    width: f32,
) -> (f32, egui::Rect) {
    let mut floor = 0.0;
    let pane = equal_pane(ui, "Level", min_height, Some(width), |ui| {
        ui.vertical_centered(|ui| {
            ui.horizontal_top(|ui| {
                // The Rate pane's two column widths: the knobs stand as Rate and Phase do.
                let (centre_width, depth_width) = knob_pair_columns(ui);
                let knobs = centre_width + ui.spacing().item_spacing.x + depth_width;
                ui.add_space(((ui.available_width() - knobs) / 2.0).max(0.0));
                if let Some((value, edge)) = float_knob_in(
                    ui,
                    centre_width,
                    ed.id("centre"),
                    "Centre",
                    ed.working.centre,
                    (0.0, 100.0),
                    50.0,
                    centre_format(ed.mode),
                    KnobSize::L,
                    accent,
                ) {
                    ed.change(edge, |l| l.centre = value);
                }
                if let Some((value, edge)) = float_knob_in(
                    ui,
                    depth_width,
                    ed.id("depth"),
                    "Depth",
                    ed.working.depth,
                    (0.0, 100.0),
                    50.0,
                    depth_format(ed.mode),
                    KnobSize::L,
                    accent,
                ) {
                    ed.change(edge, |l| l.depth = value);
                }
            });
            let labels: Vec<&str> = Polarity::ALL.iter().map(|p| p.label()).collect();
            let pill = pill_width_for(ui, &labels);
            for polarity in Polarity::ALL {
                let hover = match polarity {
                    Polarity::Bipolar => "The wave swings around the centre",
                    Polarity::UnipolarUp => "The centre is the floor; the wave rises from it",
                    Polarity::UnipolarDown => "The centre is the ceiling; the wave falls from it",
                };
                let response =
                    button_pill(ui, polarity.label(), ed.working.polarity == polarity, pill);
                floor = response.rect.bottom();
                #[cfg(test)]
                test_geometry::note(
                    ui.ctx(),
                    format!("pill:{}", polarity.label()),
                    response.rect,
                );
                if response.on_hover_text(hover).clicked() {
                    ed.change(GestureEdge::Instant, |l| l.polarity = polarity);
                }
            }
        });
    });
    // Where the last pill ends, below the pane's top: the Shape pane's canvas ends there.
    let floor_id = ed.id("level_floor");
    ui.memory_mut(|m| m.data.insert_temp(floor_id, floor - pane.1.top()));
    pane
}

impl Editor {
    /// A widget id of this editor's clip.
    fn id(&self, what: &'static str) -> egui::Id {
        egui::Id::new(("lfo_editor", what, self.clip_id))
    }
}

// ------------------------------------------------------------------------- the presets

/// The suggestion thumbnails: Init and the factory sounds, in the order they are listed.
const FACTORY_NAMES: [&str; 7] = [
    "Init",
    "Slow sine sweep",
    "Tremolo 1/8",
    "Pump saw down 1/4",
    "Random hold 1/16",
    "Fade-in swell",
    "Square gate 1/8",
];

/// Division indices of `DIVISION_LABELS` the presets use.
const DIV_2_BARS: usize = 3;
const DIV_EIGHTH: usize = 12;
const DIV_QUARTER: usize = 9;
const DIV_SIXTEENTH: usize = 15;

/// Factory preset `index` (of [`FACTORY_NAMES`]).
fn factory_preset(index: usize) -> LfoGenerator {
    let base = LfoGenerator::default();
    match index {
        1 => LfoGenerator {
            rate: LfoRate::Synced(Division(DIV_2_BARS)),
            depth: 80.0,
            ..base
        },
        2 => LfoGenerator {
            rate: LfoRate::Synced(Division(DIV_EIGHTH)),
            centre: 60.0,
            depth: 60.0,
            ..base
        },
        3 => LfoGenerator {
            shape: LfoShape::SawDown,
            rate: LfoRate::Synced(Division(DIV_QUARTER)),
            polarity: Polarity::UnipolarDown,
            centre: 100.0,
            depth: 70.0,
            ..base
        },
        4 => LfoGenerator {
            shape: LfoShape::RandomHold,
            rate: LfoRate::Synced(Division(DIV_SIXTEENTH)),
            depth: 80.0,
            ..base
        },
        5 => LfoGenerator {
            depth: 90.0,
            fade_in_beats: 8.0,
            fade_in_tension: -0.3,
            ..base
        },
        6 => LfoGenerator {
            shape: LfoShape::Square,
            rate: LfoRate::Synced(Division(DIV_EIGHTH)),
            polarity: Polarity::UnipolarUp,
            centre: 0.0,
            depth: 100.0,
            ..base
        },
        _ => base,
    }
}

/// How long a stretch each thumbnail shows, in beats of 4/4, in [`FACTORY_NAMES`] order: a
/// few cycles of its own rate, so a fast one is not a solid block (Init and the slow sweep
/// two and one cycles, the eighth-note ones four, the 1/16 random sixteen steps); the
/// Fade-in swell its whole four-bar rise.
const THUMB_BEATS: [f32; 7] = [8.0, 8.0, 2.0, 4.0, 4.0, 16.0, 2.0];
const THUMB_HEIGHT: f32 = 30.0;

/// Each preset's curve over its [`THUMB_BEATS`] at 120 bpm, drawn small. Rendered once.
fn thumbnail_points(index: usize) -> &'static [AutomationPoint] {
    static ALL: std::sync::OnceLock<Vec<Vec<AutomationPoint>>> = std::sync::OnceLock::new();
    let all = ALL.get_or_init(|| {
        (0..FACTORY_NAMES.len())
            .map(|i| crate::automation::lfo::render(&factory_preset(i), 120.0, 4.0, THUMB_BEATS[i]))
            .collect()
    });
    &all[index]
}

/// A row of small drawn curves, Init first, as wide as the example run below it: a click
/// loads that sound as one edit. The one matching the clip's settings exactly is outlined.
fn presets_row(ui: &mut egui::Ui, ed: &mut Editor, accent: egui::Color32) {
    let count = FACTORY_NAMES.len() as f32;
    let thumb = egui::vec2(
        (VIEW_SIZE.x - (count - 1.0) * ui.spacing().item_spacing.x) / count,
        THUMB_HEIGHT,
    );
    ui.horizontal(|ui| {
        for (i, name) in FACTORY_NAMES.iter().enumerate() {
            let preset = factory_preset(i);
            let current = ed.working == preset;
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let (rect, response) = ui.allocate_exact_size(thumb, egui::Sense::click());
                #[cfg(test)]
                test_geometry::note(ui.ctx(), format!("preset:{name}"), rect);
                let hovered = response.hovered();
                let painter = ui.painter();
                painter.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
                if current || hovered {
                    painter.rect_stroke(
                        rect,
                        3.0,
                        egui::Stroke::new(
                            theme::BORDER_WIDTH,
                            if current {
                                accent
                            } else {
                                accent.gamma_multiply(0.5)
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                }
                let plot = rect.shrink2(egui::vec2(3.0, 4.0));
                let line: Vec<egui::Pos2> = thumbnail_points(i)
                    .iter()
                    .map(|p| {
                        egui::pos2(
                            plot.left() + p.time_beats / THUMB_BEATS[i] * plot.width(),
                            plot.bottom() - p.value / 100.0 * plot.height(),
                        )
                    })
                    .collect();
                painter.add(egui::Shape::line(line, egui::Stroke::new(1.25_f32, accent))); // line, not a border: the thumbnail curve
                let caption_width = thumb.x;
                ui.allocate_ui_with_layout(
                    egui::vec2(caption_width, 12.0),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(*name).small().weak())
                                .truncate()
                                .selectable(false),
                        );
                    },
                );
                if response.on_hover_text(*name).clicked() {
                    ed.change(GestureEdge::Instant, |l| *l = preset);
                }
            });
        }
    });
}

// ------------------------------------------------------------------------ the example run

/// The example run's drawn size, and its scrollbar's height.
const VIEW_SIZE: egui::Vec2 = egui::vec2(772.0, 124.0);
const SCROLLBAR_HEIGHT: f32 = 8.0;
/// The closest the view zooms in to, in beats.
const MIN_VISIBLE_BEATS: f32 = 2.0;

/// The three phases of the example run, in beats: the fade-in at its length rounded up to
/// bars, a steady stretch of at least two cycles (rounded up to bars, at least one bar),
/// and the fade-out likewise.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RunLayout {
    fade_in: f32,
    steady: f32,
    fade_out: f32,
}

impl RunLayout {
    fn of(lfo: &LfoGenerator, bpm: f32, bar_beats: f32) -> Self {
        let bars_up = |beats: f32| ((beats / bar_beats * 1e4).round() / 1e4).ceil().max(0.0);
        let two_cycles = (2.0 * lfo.cycle_beats(bpm, bar_beats)) as f32;
        Self {
            fade_in: bars_up(lfo.fade_in_beats) * bar_beats,
            steady: bars_up(two_cycles).max(1.0) * bar_beats,
            fade_out: bars_up(lfo.fade_out_beats) * bar_beats,
        }
    }

    fn total(&self) -> f32 {
        self.fade_in + self.steady + self.fade_out
    }
}

/// The run's render, memoised in egui memory: the same function the lane's clip uses
/// (`lfo::render`), redone only when the settings, tempo, meter or run length change.
fn run_points(
    ctx: &egui::Context,
    clip_id: u64,
    lfo: &LfoGenerator,
    panel: &PanelCtx,
    total: f32,
) -> std::sync::Arc<[AutomationPoint]> {
    type Memo = ((u64, u32, u32, u32), std::sync::Arc<[AutomationPoint]>);
    let id = egui::Id::new(("lfo_run_memo", clip_id));
    let key = (
        lfo.hash_key(),
        total.to_bits(),
        panel.bpm.to_bits(),
        panel.bar_beats().to_bits(),
    );
    if let Some((memo_key, points)) = ctx.data(|d| d.get_temp::<Memo>(id)) {
        if memo_key == key {
            return points;
        }
    }
    let points: std::sync::Arc<[AutomationPoint]> =
        crate::automation::lfo::render(lfo, panel.bpm, panel.bar_beats(), total).into();
    ctx.data_mut(|d| d.insert_temp::<Memo>(id, (key, points.clone())));
    points
}

/// Which fade's envelope a drag grabbed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fade {
    In,
    Out,
}

/// The view's zoom and scroll, kept per clip in egui memory.
#[derive(Clone, Copy, Debug)]
struct ViewState {
    visible: f32,
    scroll: f32,
    /// The run length the zoom was last fitted to: a view still showing all of it keeps
    /// showing all of it as the run changes.
    last_total: f32,
}

/// One full run as the clip would play it: the fade-in, a steady stretch and the fade-out,
/// separated by vertical lines, with the bars grid, a faint line at each cycle and the fade
/// envelopes in bright accent. Ctrl+scroll zooms, middle-drag and the scrollbar pan; dragging
/// a fade's envelope bends that fade's tension, and the Fade pane's knob follows. The wave
/// itself is not draggable.
fn run_view(ui: &mut egui::Ui, ed: &mut Editor, accent: egui::Color32, panel: &PanelCtx) {
    let lfo = ed.working.clone();
    let bar = panel.bar_beats();
    let layout = RunLayout::of(&lfo, panel.bpm, bar);
    let total = layout.total();
    let points = run_points(ui.ctx(), ed.clip_id, &lfo, panel, total);

    let state_id = ed.id("view_state");
    let mut state: ViewState = ui
        .memory(|m| m.data.get_temp(state_id))
        .unwrap_or(ViewState {
            visible: total,
            scroll: 0.0,
            last_total: total,
        });
    if (state.visible - state.last_total).abs() < 1e-3 {
        state.visible = total;
    }
    state.last_total = total;
    state.visible = state.visible.clamp(MIN_VISIBLE_BEATS.min(total), total);
    state.scroll = state.scroll.clamp(0.0, (total - state.visible).max(0.0));

    let (rect, response) = ui.allocate_exact_size(VIEW_SIZE, egui::Sense::click_and_drag());
    let (bar_rect, _) = ui.allocate_exact_size(
        egui::vec2(VIEW_SIZE.x, SCROLLBAR_HEIGHT),
        egui::Sense::hover(),
    );
    #[cfg(test)]
    test_geometry::note(ui.ctx(), "view".to_string(), rect);
    apply_span_zoom_gesture(
        ui.ctx(),
        rect,
        total,
        MIN_VISIBLE_BEATS.min(total),
        &mut state.visible,
        &mut state.scroll,
    );
    apply_span_pan_gesture(ui.ctx(), rect, total, state.visible, &mut state.scroll);
    draw_span_scrollbar(
        ui,
        ("lfo_view_scrollbar", ed.clip_id),
        bar_rect,
        total,
        state.visible,
        &mut state.scroll,
    );

    let view = TimelineView::new(state.visible / bar, state.scroll, bar);
    let x_of = |beat: f32| view.beat_to_x(rect, beat);
    let y_of = |value: f32| rect.bottom() - value / 100.0 * rect.height();

    // The fade envelopes, as screen polylines over each fade's actual length, on the side the
    // wave moves: the bottom for Down, whose top is the flat ceiling.
    let moving_side = |(top, bottom): (f32, f32)| match lfo.polarity {
        Polarity::UnipolarDown => bottom,
        Polarity::Bipolar | Polarity::UnipolarUp => top,
    };
    let envelope_line = |fade: Fade| -> Vec<egui::Pos2> {
        let (from, to) = match fade {
            Fade::In => (0.0, lfo.fade_in_beats.min(total)),
            Fade::Out => ((total - lfo.fade_out_beats).max(0.0), total),
        };
        if to - from <= 0.0 {
            return Vec::new();
        }
        envelope_polyline(32, |u| {
            let t = from + (to - from) * u;
            egui::pos2(
                x_of(t),
                y_of(moving_side(crate::automation::lfo::envelope(
                    &lfo, t, total,
                ))),
            )
        })
    };
    let lines = [
        (Fade::In, envelope_line(Fade::In)),
        (Fade::Out, envelope_line(Fade::Out)),
    ];

    // Dragging a fade's envelope bends its tension.
    let grab_id = ed.id("view_grab");
    let mut grabbed: Option<Fade> = ui.memory(|m| m.data.get_temp(grab_id)).flatten();
    if response.drag_started_by(egui::PointerButton::Primary) {
        // From where the button went down: the pointer has moved on by now.
        let press = ui
            .input(|i| i.pointer.press_origin())
            .or_else(|| response.interact_pointer_pos());
        grabbed = press.and_then(|pos| nearest_envelope(&lines, pos, ENVELOPE_GRAB));
    }
    let dragging = response.dragged_by(egui::PointerButton::Primary) && grabbed.is_some();
    if !dragging && !response.dragged() {
        grabbed = None;
    }
    ui.memory_mut(|m| m.data.insert_temp(grab_id, grabbed));
    let tension_id = ed.id("view_tension");
    if let (Some(fade), true) = (grabbed, dragging) {
        // Up raises the curve: a positive tension swells early.
        let current = match fade {
            Fade::In => ed.working.fade_in_tension,
            Fade::Out => ed.working.fade_out_tension,
        };
        let new = tension_after_drag(current, response.drag_delta().y);
        let changed = new != current;
        let edge = track_gesture(ui, tension_id, true, changed);
        if changed {
            ed.change(edge, |l| match fade {
                Fade::In => l.fade_in_tension = new,
                Fade::Out => l.fade_out_tension = new,
            });
        }
    } else {
        track_gesture(ui, tension_id, false, false);
    }
    let hovered_fade = response
        .hover_pos()
        .and_then(|pos| nearest_envelope(&lines, pos, ENVELOPE_GRAB));
    if grabbed.is_some() || hovered_fade.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }

    // Painting.
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    let faint = ui
        .visuals()
        .widgets
        .noninteractive
        .bg_stroke
        .color
        .gamma_multiply(0.6);
    for level in [25.0, 75.0] {
        painter.hline(
            rect.x_range(),
            y_of(level),
            egui::Stroke::new(0.5_f32, faint), // line, not a border: a grid line
        );
    }
    // The middle as bright as a bar line; the wave's own baseline fainter, while it is not
    // where its polarity starts it (the centre for Bipolar, the floor for Up, the ceiling
    // for Down).
    let middle = ui.visuals().weak_text_color();
    painter.hline(
        rect.x_range(),
        y_of(50.0),
        egui::Stroke::new(1.0_f32, middle),
    );
    // In Add and Multiply the middle is the neutral line: it reads +0 or x1.
    if let Some(name) = middle_label(ed.mode) {
        let at = egui::pos2(rect.left() + 3.0, y_of(50.0) - 1.0);
        let drawn = painter.text(
            at,
            egui::Align2::LEFT_BOTTOM,
            name,
            egui::FontId::proportional(10.0),
            middle,
        );
        #[cfg(test)]
        test_geometry::note(ui.ctx(), format!("middle:{name}"), drawn);
        #[cfg(not(test))]
        let _ = drawn;
    }
    if let Some(level) = moved_baseline(&lfo) {
        painter.hline(
            rect.x_range(),
            y_of(level),
            egui::Stroke::new(1.0_f32, middle.gamma_multiply(0.45)),
        );
    }
    draw_beat_grid(
        &painter,
        rect,
        &view,
        (total / bar).ceil() as u32,
        panel.meter,
        1,
        ui.visuals(),
    );
    // A line at each cycle, in the beat grid's own grey.
    let cycle = lfo.cycle_beats(panel.bpm, bar) as f32;
    if cycle > 0.0 && (x_of(cycle) - x_of(0.0)).abs() > 6.0 {
        let mut t = cycle;
        while t < total {
            paint_grid_line(
                &painter,
                x_of(t),
                rect.y_range(),
                GridLine::Beat,
                ui.visuals(),
            );
            t += cycle;
        }
    }
    let curve: Vec<egui::Pos2> = points
        .iter()
        .map(|p| egui::pos2(x_of(p.time_beats), y_of(p.value)))
        .collect();
    painter.add(egui::Shape::line(
        curve,
        egui::Stroke::new(1.75_f32, theme::palette().waveform_selected), // line, not a border: the envelope curve
    ));
    for (fade, line) in &lines {
        if line.len() < 2 {
            continue;
        }
        let bright = grabbed == Some(*fade) || hovered_fade == Some(*fade);
        painter.add(egui::Shape::line(
            line.clone(),
            egui::Stroke::new(if bright { 3.0_f32 } else { 2.0_f32 }, accent), // line, not a border: the fade curves
        ));
    }
    // The phases' dividers and names.
    let edges = [
        (0.0, layout.fade_in, "fade in"),
        (layout.fade_in, layout.fade_in + layout.steady, "steady"),
        (layout.fade_in + layout.steady, total, "fade out"),
    ];
    let label_color = ui.visuals().weak_text_color();
    for (i, (from, to, name)) in edges.iter().enumerate() {
        if to - from <= 0.0 {
            continue;
        }
        if i > 0 {
            painter.vline(
                x_of(*from),
                rect.y_range(),
                egui::Stroke::new(1.5_f32, label_color), // line, not a border: a phase divider
            );
        }
        let (x0, x1) = (x_of(*from).max(rect.left()), x_of(*to).min(rect.right()));
        if x1 - x0 > 60.0 {
            painter.text(
                egui::pos2((x0 + x1) / 2.0, rect.top() + 3.0),
                egui::Align2::CENTER_TOP,
                name,
                egui::FontId::proportional(10.0),
                label_color,
            );
        }
    }
    // The tension being set, beside the pointer.
    if let (Some(fade), Some(pos)) = (grabbed.or(hovered_fade), response.hover_pos()) {
        let tension = match fade {
            Fade::In => lfo.fade_in_tension,
            Fade::Out => lfo.fade_out_tension,
        };
        painter.text(
            pos + egui::vec2(10.0, -12.0),
            egui::Align2::LEFT_BOTTOM,
            format!("curve {tension:+.2}"),
            egui::FontId::proportional(11.0),
            ui.visuals().text_color(),
        );
    }
    ui.memory_mut(|m| m.data.insert_temp(state_id, state));
}

/// What the run view's middle line reads: the neutral line of Add (+0) and Multiply (x1).
fn middle_label(mode: ClipMode) -> Option<&'static str> {
    match mode {
        ClipMode::Absolute => None,
        ClipMode::Add => Some("+0"),
        ClipMode::Multiply => Some("x1"),
    }
}

/// Where the wave's baseline sits, in lane percent, when it is not its polarity's default
/// (Bipolar's centre at 50, Up's floor at 0, Down's ceiling at 100).
fn moved_baseline(lfo: &LfoGenerator) -> Option<f32> {
    let centre = lfo.centre.clamp(0.0, 100.0);
    let default = match lfo.polarity {
        Polarity::Bipolar => 50.0,
        Polarity::UnipolarUp => 0.0,
        Polarity::UnipolarDown => 100.0,
    };
    ((centre - default).abs() > 0.05).then_some(centre)
}

// -------------------------------------------------------------------------- the Rate pane

/// The Rate pane's knob: the synced division or the free Hz, through `widgets::rate_control`.
fn rate_spec(ui: &egui::Ui) -> RateSpec {
    // The readout under the knob is the widest of the division names and "20.00 Hz".
    let widest = DIVISION_LABELS
        .iter()
        .copied()
        .chain(["20.00 Hz"])
        .map(|t| text_width(ui, t, egui::TextStyle::Small))
        .fold(0.0, f32::max);
    RateSpec {
        labels: &DIVISION_LABELS,
        division_default: Division::BAR.0,
        free_min: *HZ_RANGE.start(),
        free_max: *HZ_RANGE.end(),
        free_default: 1.0,
        free_format: KnobFormat::Frequency,
        free_readout: |hz| format!("{hz:.2} Hz"),
        size: KnobSize::L,
        column_width: (widest + 8.0).max(KnobSize::L.px() + 8.0),
        readout: true,
    }
}

/// The widths of the Rate pane's two columns (Sync over Rate, Free over Phase), each as wide
/// as its own knob or pill. The Level pane puts Centre and Depth in the same two widths, so
/// both pairs of knobs stand the same distance apart.
fn knob_pair_columns(ui: &egui::Ui) -> (f32, f32) {
    let pill = pill_width_tight(ui, &["Sync", "Free"]);
    (
        pill.max(rate_spec(ui).column_width),
        pill.max(column_width(ui, "Phase", KnobSize::L)),
    )
}

/// Two columns: the Sync pill over the Rate knob, the Free pill over Phase,
/// each knob centred under its pill.
fn rate_pane(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    accent: egui::Color32,
    min_height: f32,
) -> (f32, egui::Rect) {
    equal_pane(ui, "Rate", min_height, None, |ui| {
        let spec = rate_spec(ui);
        let id = ed.id("rate");
        let stash_id = id.with("other_mode");
        // The value of the mode not in use, kept so toggling back finds it again.
        let (synced, current) = match ed.working.rate {
            LfoRate::Synced(d) => (true, d.0 as f32),
            LfoRate::Hz(hz) => (false, hz),
        };
        let mut stash: (usize, f32) = ui
            .memory(|m| m.data.get_temp(stash_id))
            .unwrap_or((Division::BAR.0, 1.0));
        if synced {
            stash.0 = current as usize;
        } else {
            stash.1 = current;
        }
        ui.memory_mut(|m| m.data.insert_temp(stash_id, stash));
        let pill = pill_width_tight(ui, &["Sync", "Free"]);
        let mode_pill = |ui: &mut egui::Ui, ed: &mut Editor, to_synced: bool| {
            let (label, hover) = if to_synced {
                ("Sync", "A cycle is a note length of the song's tempo")
            } else {
                ("Free", "A cycle is a number of Hz, at the song's tempo")
            };
            if button_pill(ui, label, synced == to_synced, pill)
                .on_hover_text(hover)
                .clicked()
                && synced != to_synced
            {
                let rate = if to_synced {
                    LfoRate::Synced(Division(stash.0))
                } else {
                    LfoRate::Hz(stash.1)
                };
                ed.change(GestureEdge::Instant, |l| l.rate = rate);
            }
        };
        let state = RateState {
            synced,
            division: if synced { current as usize } else { stash.0 },
            free: if synced { stash.1 } else { current },
        };
        // Each column as wide as its own knob: Rate centred under Sync, Phase under Free.
        let height = ui.available_height();
        let (rate_width, phase_width) = knob_pair_columns(ui);
        let rate_column = egui::vec2(rate_width, height);
        let phase_column = egui::vec2(phase_width, height);
        let centred = egui::Layout::top_down(egui::Align::Center);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(rate_column, centred, |ui| {
                mode_pill(ui, ed, true);
                let out = rate_control(ui, id, "Rate", state, &spec);
                #[cfg(test)]
                test_geometry::note(ui.ctx(), "Rate".to_string(), out.response.rect);
                let changed = out.state != state;
                let edge = track_gesture(ui, id, out.response.dragged(), changed);
                if changed {
                    let rate = if out.state.synced {
                        LfoRate::Synced(Division(out.state.division))
                    } else {
                        LfoRate::Hz(out.state.free)
                    };
                    ed.change(edge, |l| l.rate = rate);
                }
            });
            ui.allocate_ui_with_layout(phase_column, centred, |ui| {
                mode_pill(ui, ed, false);
                let shape = ed.working.shape;
                widget_state_scope(ui, WidgetState::active_if(!shape.is_random()), |ui| {
                    if let Some((value, edge)) = float_knob(
                        ui,
                        ed.id("phase"),
                        "Phase",
                        ed.working.phase_deg,
                        (0.0, 360.0),
                        0.0,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "\u{b0}",
                        },
                        KnobSize::L,
                        accent,
                    ) {
                        ed.change(edge, |l| l.phase_deg = value);
                    }
                });
            });
        });
    })
}

// -------------------------------------------------------------------------- the Fade pane

/// The longest fade the knob offers, in bars.
const MAX_FADE_BARS: f32 = 8.0;
/// The fade knob's step, in bars.
const FADE_STEP_BARS: f32 = 0.125;

/// The bars a fade-knob position of `raw_bars` means: an eighth of a bar's step, at most
/// [`MAX_FADE_BARS`].
fn fade_bars(raw_bars: f32) -> f32 {
    ((raw_bars / FADE_STEP_BARS).round() * FADE_STEP_BARS).clamp(0.0, MAX_FADE_BARS)
}

/// A fade length as the knob shows it: "0", "1.5", "2.375", no trailing zeros.
fn fade_number(raw_bars: f32) -> String {
    let text = format!("{:.3}", fade_bars(raw_bars));
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn fade_text(raw_bars: f32) -> String {
    let number = fade_number(raw_bars);
    let unit = if number == "1" { "bar" } else { "bars" };
    format!("{number} {unit}")
}

/// One fade's row: its name on the left, its length knob on the right with the curve's
/// tension as a small knob on top (the AHDSR Attack's shape). The length's unrounded
/// position stays in egui memory (lesson 4), so a stepped drag glides.
fn fade_row(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    fade: Fade,
    label_width: f32,
    bar_beats: f32,
    accent: egui::Color32,
) {
    let (label, beats, tension, length_id, tension_id) = match fade {
        Fade::In => (
            "Fade in",
            ed.working.fade_in_beats,
            ed.working.fade_in_tension,
            ed.id("fade_in"),
            ed.id("fade_in_tension"),
        ),
        Fade::Out => (
            "Fade out",
            ed.working.fade_out_beats,
            ed.working.fade_out_tension,
            ed.id("fade_out"),
            ed.id("fade_out_tension"),
        ),
    };
    ui.horizontal(|ui| {
        // A fixed label column, so both rows' knobs line up flush right.
        let text = ui.add(egui::Label::new(label).selectable(false));
        // The knob flush right, at least a gap from the widest label.
        let to_right = ui.available_width() - KnobSize::L.px();
        ui.add_space(to_right.max(label_width - text.rect.width()));
        let raw_id = length_id.with("raw");
        let mut raw = ui
            .memory(|m| m.data.get_temp::<f32>(raw_id))
            .filter(|r| (fade_bars(*r) * bar_beats - beats).abs() < 1e-3)
            .unwrap_or(beats / bar_beats);
        let mut bent = tension;
        let (length, curve) = nested_knob_ui(
            ui,
            length_id,
            &mut raw,
            0.0,
            MAX_FADE_BARS,
            KnobSize::L,
            0.0,
            KnobFormat::Mapped {
                show: fade_text,
                number: fade_number,
                from_number: |bars| bars,
            },
            tension_id,
            &mut bent,
            -1.0,
            1.0,
            KnobSize::S,
            0.0,
            KnobFormat::Percent {
                hundred_percent_at: 1.0,
            },
            accent,
        );
        ui.memory_mut(|m| m.data.insert_temp(raw_id, raw));
        #[cfg(test)]
        {
            test_geometry::note(ui.ctx(), label.to_string(), length.rect);
            test_geometry::note(ui.ctx(), format!("{label} curve"), curve.rect);
        }
        let new = fade_bars(raw) * bar_beats;
        let changed = (new - beats).abs() > 1e-4;
        let edge = track_gesture(ui, length_id, length.dragged(), changed);
        if changed {
            ed.change(edge, |l| match fade {
                Fade::In => l.fade_in_beats = new,
                Fade::Out => l.fade_out_beats = new,
            });
        }
        let changed = bent != tension;
        let edge = track_gesture(ui, tension_id, curve.dragged(), changed);
        if changed {
            ed.change(edge, |l| match fade {
                Fade::In => l.fade_in_tension = bent,
                Fade::Out => l.fade_out_tension = bent,
            });
        }
        length.on_hover_text(format!("{label}: how long the depth takes"));
        curve.on_hover_text(format!("{label} curve"));
    });
}

/// Fade in over Fade out, `width` wide: the rest of the row, so its right edge is the
/// example run's.
fn fade_pane(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    accent: egui::Color32,
    ctx: &PanelCtx,
    min_height: f32,
    width: f32,
) -> (f32, egui::Rect) {
    equal_pane(ui, "Fade", min_height, Some(width), |ui| {
        let label_width = ["Fade in", "Fade out"]
            .map(|l| text_width(ui, l, egui::TextStyle::Body))
            .into_iter()
            .fold(0.0, f32::max)
            + GAP;
        fade_row(ui, ed, Fade::In, label_width, ctx.bar_beats(), accent);
        fade_row(ui, ed, Fade::Out, label_width, ctx.bar_beats(), accent);
    })
}

// ------------------------------------------------------------------------ the custom curve

/// The Custom shape's one cycle, shown only while the shape is Custom and edited in place
/// by `edit_curve_points`.
fn custom_curve(ui: &mut egui::Ui, ed: &mut Editor, size: egui::Vec2) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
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
        value_axis: crate::ui::point_menu::ValueAxis::percent(0.0, 1.0, 1.0),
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
    let width = column_width(ui, label, size);
    float_knob_in(
        ui,
        width,
        id,
        label,
        value,
        (min, max),
        default,
        format,
        size,
        accent,
    )
}

/// [`float_knob`] in a column `width` wide.
#[allow(clippy::too_many_arguments)]
fn float_knob_in(
    ui: &mut egui::Ui,
    width: f32,
    id: egui::Id,
    label: &str,
    value: f32,
    (min, max): (f32, f32),
    default: f32,
    format: KnobFormat,
    size: KnobSize,
    accent: egui::Color32,
) -> Option<(f32, GestureEdge)> {
    knob_column(ui, label, width, |ui| {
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
/// memory while the model gets the rounded value (lesson 4 of `docs/ui-lessons.md`).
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
    seed_after(seed, n)
}

/// splitmix64 of the old seed and the counter: any change makes a new lattice.
fn seed_after(seed: u64, n: u64) -> u64 {
    xorshift::mix(seed.wrapping_add(n.wrapping_mul(xorshift::GOLDEN_GAMMA)))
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
        // The widest layout: every control in play.
        let lfo = LfoGenerator {
            shape: LfoShape::Custom,
            ..LfoGenerator::default()
        };
        let clip = AutomationLibraryClip::new_generated(
            0,
            "probe",
            lfo,
            crate::time_signature::TimeSignature::COMMON.bar_beats(),
        );
        draw_panel(ui, &clip, &PanelCtx::default()).size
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
