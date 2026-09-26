//! The Wummsgeber's dedicated editor panel. Top row: the cycle view (the
//! level curve over one Rate period of input and output audio, drawn from
//! the left edge each cycle, and edited in place with the automation
//! clip editor's own gestures) and the shared gain-reduction meter.
//! Bottom row: Trigger, Rate, Shape, Output.

use std::sync::Arc;

use eframe::egui;
use wummsgeber_core::{MAX_SHAPE_POINTS, MIN_SHAPE_POINTS};

use super::automation_ui::{
    edit_curve_points, paint_curve, CurveEditRules, CurveMapping, EndPointTimes,
};
use super::widgets::{
    gain_reduction_meter, labeled_knob_control_sized, pane_title, pill_button_sized,
    pill_row_ordered, pill_width_for, styled_pane, waveform_peaks_ui, KnobFormat, KnobSize,
};
use crate::automation::AutomationPoint;
use crate::{effects, name_color, parameters};

const ROW_GAP: f32 = 3.0;
/// Taller than the controls row's panes, so the curve's points have room
/// to be placed precisely.
const CYCLE_VIEW_HEIGHT: f32 = 160.0;
const METER_SIZE: egui::Vec2 = egui::vec2(28.0, CYCLE_VIEW_HEIGHT);
/// The top row's least width: the controls row's width back when the
/// Shape pane held four knobs (509 px measured), so the curve editor
/// keeps that room now the Shape pane is narrower.
const MIN_TOP_ROW_WIDTH: f32 = 509.0;
/// How far the plotted curve and audio sit inside the cycle view's frame,
/// so a point at either end or at 0/100 % draws (and grabs) whole.
const PLOT_INSET: f32 = 6.0;
/// The closest two points may be dragged together, as a fraction of the
/// cycle.
const MIN_POINT_GAP: f32 = 0.005;
const SHAPE_HINT: &str =
    "Drag a point · double-click the line to add · right-click to remove · drag the line to bend";
/// Rate pills shortest to longest, as `(param value, label)`: the param
/// itself counts from the longest (`0` = 1/1).
const RATE_PILLS: [(usize, &str); 6] = [
    (5, "1/32"),
    (4, "1/16"),
    (3, "1/8"),
    (2, "1/4"),
    (1, "1/2"),
    (0, "1/1"),
];
const TRIGGER_LABELS: [&str; 2] = ["Sync", "Audio"];

fn find<'a>(
    controls: &'a [effects::EffectControl],
    name: &str,
) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    // The cycle view spans the controls row below it, less the meter.
    let cycle_width = controls_row_width().max(MIN_TOP_ROW_WIDTH) - METER_SIZE.x - ROW_GAP;
    let top = ui
        .horizontal(|ui| {
            draw_cycle_view(ui, c, slot, salt, cycle_width);
            draw_meter(ui, c, slot, salt);
        })
        .response
        .rect;
    let bottom = ui
        .horizontal(|ui| draw_controls_row(ui, c, salt))
        .response
        .rect;
    top.union(bottom).size()
}

fn draw_controls_row(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    draw_trigger_pane(ui, c, salt);
    draw_rate_pane(ui, c);
    draw_shape_pane(ui, c);
    draw_output_pane(ui, c, salt);
}

/// The controls row's natural width, measured once on a throwaway
/// context: the cycle view above it takes that width rather than
/// `available_width()`, which is unbounded while the panel's own size is
/// being measured (`StyleGuideAndTips.md` section 1).
fn controls_row_width() -> f32 {
    static WIDTH: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *WIDTH.get_or_init(|| {
        let controls = probe_controls();
        let ctx = egui::Context::default();
        let mut width = 0.0;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
                width = ui
                    .horizontal(|ui| draw_controls_row(ui, &controls, 0))
                    .response
                    .rect
                    .width();
            });
        });
        width
    })
}

/// One Rate period of the level curve, over that cycle's input (dark
/// grey) and output (lighter grey) audio. The audio is drawn statically
/// from the left edge as the cycle plays and starts over at the next
/// cycle -- a new beat in Sync mode, a new detected transient in Audio
/// mode. The curve on top is the shape editor (`draw_shape_editor`).
fn draw_cycle_view(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
    width: f32,
) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, CYCLE_VIEW_HEIGHT), egui::Sense::hover());
    let visuals = ui.visuals().clone();
    ui.painter()
        .rect_filled(rect, 2.0, visuals.extreme_bg_color);
    let plot = rect.shrink(PLOT_INSET);

    if let (Some(tap), Some((phase, cycle_samples))) =
        (&slot.spectrum_tap, slot.readouts.envelope_phase())
    {
        let id = egui::Id::new((salt, "cycle_waveform"));
        let mut wave: CycleWaveform = ui.memory(|m| m.data.get_temp(id)).unwrap_or_default();
        let buckets = (plot.width().round() as usize).max(1);
        wave.advance(buckets, phase, cycle_samples, |pre, post| {
            tap.copy_latest(pre, post)
        });
        let filled = wave.filled_buckets();
        let filled_rect = egui::Rect::from_min_size(
            plot.min,
            egui::vec2(plot.width() * filled as f32 / buckets as f32, plot.height()),
        );
        waveform_peaks_ui(
            ui,
            filled_rect,
            &wave.pre[..filled],
            name_color::lighten_toward_white(visuals.panel_fill, 0.2),
        );
        waveform_peaks_ui(
            ui,
            filled_rect,
            &wave.post[..filled],
            visuals.widgets.noninteractive.fg_stroke.color,
        );
        ui.memory_mut(|m| m.data.insert_temp(id, wave));
        if phase < 1.0 {
            let x = plot.left() + phase.clamp(0.0, 1.0) * plot.width();
            ui.painter().vline(
                x,
                rect.y_range(),
                egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
            );
        }
        ui.ctx().request_repaint();
    }

    if let Some(shape) = ShapeControls::find(c) {
        draw_shape_editor(ui, rect, &shape, salt);
    }
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color),
    );
}

/// The plugin's shape params: "Shape Points" plus one Time/Level/Tension
/// triple per slot, in slot order.
struct ShapeControls<'a> {
    count: &'a effects::EffectControl,
    slots: Vec<[&'a effects::EffectControl; 3]>,
}

impl<'a> ShapeControls<'a> {
    fn find(c: &'a [effects::EffectControl]) -> Option<Self> {
        let count = find(c, "Shape Points")?;
        let slots = (1..=MAX_SHAPE_POINTS)
            .map(|n| {
                Some([
                    find(c, &format!("Shape Point {n} Time"))?,
                    find(c, &format!("Shape Point {n} Level"))?,
                    find(c, &format!("Shape Point {n} Tension"))?,
                ])
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { count, slots })
    }

    fn all(&self) -> impl Iterator<Item = &'a effects::EffectControl> + '_ {
        std::iter::once(self.count).chain(self.slots.iter().flatten().copied())
    }

    /// The shape exactly as the plugin plays it (`sanitize_shape`), as
    /// editable points whose ids are their slots.
    fn read(&self) -> Vec<AutomationPoint> {
        let count =
            (self.count.value.get().round() as usize).clamp(MIN_SHAPE_POINTS, MAX_SHAPE_POINTS);
        let raw: Vec<(f32, f32, f32)> = self.slots[..count]
            .iter()
            .map(|[t, l, k]| (t.value.get(), l.value.get(), k.value.get()))
            .collect();
        let mut out = [curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 0.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        }; MAX_SHAPE_POINTS];
        let n = wummsgeber_core::sanitize_shape(&raw, &mut out);
        out[..n]
            .iter()
            .map(|p| AutomationPoint {
                id: p.id,
                time_beats: p.time,
                value: p.value,
                tension: p.tension,
            })
            .collect()
    }

    /// Hands every slot value that differs between `before` and `after`
    /// to `write`, slot by slot. The count goes last when the shape grows
    /// and first when it shrinks, so the plugin never plays a slot that
    /// isn't filled in yet.
    fn write_changes(
        &self,
        before: &[AutomationPoint],
        after: &[AutomationPoint],
        write: &mut impl FnMut(&effects::EffectControl, f32),
    ) {
        let count = after.len().min(self.slots.len());
        if count < before.len() {
            write(self.count, count as f32);
        }
        for (slot, point) in after.iter().take(count).enumerate() {
            let old = before.get(slot);
            let [time, level, tension] = self.slots[slot];
            for (ctrl, new, old) in [
                (time, point.time_beats, old.map(|p| p.time_beats)),
                (level, point.value, old.map(|p| p.value)),
                (tension, point.tension, old.map(|p| p.tension)),
            ] {
                if old != Some(new) {
                    write(ctrl, new);
                }
            }
        }
        if count > before.len() {
            write(self.count, count as f32);
        }
    }
}

/// The shape as a free-draw curve over the cycle view, edited with the
/// automation clip editor's own gestures (`edit_curve_points`): x is the
/// phase, y the level (100 % at the top). Every edit lands on the
/// plugin's params as a user edit, and a drag holds the params it moves
/// user-controlled until release, like a knob.
fn draw_shape_editor(ui: &mut egui::Ui, rect: egui::Rect, shape: &ShapeControls, salt: usize) {
    let plot = rect.shrink(PLOT_INSET);
    let time_to_x = |t: f32| plot.left() + t * plot.width();
    let x_to_time = |x: f32| ((x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0);
    let value_to_y = |v: f32| plot.bottom() - v / 100.0 * plot.height();
    let y_to_value =
        |y: f32| ((plot.bottom() - y) / plot.height().max(1.0) * 100.0).clamp(0.0, 100.0);
    let mapping = CurveMapping {
        time_to_x: &time_to_x,
        x_to_time: &x_to_time,
        value_to_y: &value_to_y,
        y_to_value: &y_to_value,
    };
    let before = shape.read();
    let mut points = before.clone();
    let rules = CurveEditRules {
        time_range: (0.0, 1.0),
        end_times: EndPointTimes::Pinned,
        max_points: Some(MAX_SHAPE_POINTS),
        snap_step: None,
        min_time_gap: MIN_POINT_GAP,
        // Ids are slots, `0..len`.
        new_point_id: points.len() as u64,
    };
    let id = egui::Id::new((salt, "shape_editor"));
    let result = edit_curve_points(ui, id, rect, &mut points, &mapping, &rules, &mut |_| {});

    let held_key = id.with("user_controlled");
    let mut held: Vec<String> = ui.memory(|m| m.data.get_temp(held_key)).unwrap_or_default();
    let dragging = result.response.dragged_by(egui::PointerButton::Primary);
    shape.write_changes(&before, &points, &mut |ctrl, value| {
        if dragging && !held.contains(&ctrl.name) {
            ctrl.set_user_controlled(true);
            held.push(ctrl.name.clone());
        }
        parameters::apply_user_edit(ctrl, value);
    });
    if !ui.input(|i| i.pointer.primary_down()) {
        for ctrl in shape.all().filter(|c| held.contains(&c.name)) {
            ctrl.set_user_controlled(false);
        }
        held.clear();
    }
    ui.memory_mut(|m| m.data.insert_temp(held_key, held));

    paint_curve(ui.painter(), &points, &time_to_x, &value_to_y);
    result.response.on_hover_text(SHAPE_HINT);
}

/// Puts the shape back to `wummsgeber_core::DEFAULT_SHAPE`, writing only
/// the values that differ.
fn reset_shape(shape: &ShapeControls) {
    let default: Vec<AutomationPoint> = wummsgeber_core::DEFAULT_SHAPE
        .iter()
        .enumerate()
        .map(|(slot, &(time, level, tension))| AutomationPoint {
            id: slot as u64,
            time_beats: time,
            value: level,
            tension,
        })
        .collect();
    shape.write_changes(&shape.read(), &default, &mut |ctrl, value| {
        parameters::apply_user_edit(ctrl, value)
    });
}

/// One cycle's min/max waveform per pixel column, for input (`pre`) and
/// output (`post`), filled left to right as the envelope's phase moves
/// and cleared when it wraps. Kept in `ui.memory()` between frames.
#[derive(Clone, Default)]
struct CycleWaveform {
    pre: Vec<(f32, f32)>,
    post: Vec<(f32, f32)>,
    /// The phase the columns are filled up to.
    filled_to: f32,
    /// Last frame's phase; `None` before the first frame.
    last_phase: Option<f32>,
}

impl CycleWaveform {
    /// Fills the columns between last frame's phase and `phase` from the
    /// newest audio: `read_latest` copies the most recent samples, oldest
    /// first, into both buffers and returns how many it wrote.
    fn advance(
        &mut self,
        buckets: usize,
        phase: f32,
        cycle_samples: f32,
        read_latest: impl FnOnce(&mut [f32], &mut [f32]) -> usize,
    ) {
        if self.pre.len() != buckets {
            *self = Self {
                pre: vec![(0.0, 0.0); buckets],
                post: vec![(0.0, 0.0); buckets],
                filled_to: 0.0,
                last_phase: self.last_phase,
            };
        }
        let phase = phase.clamp(0.0, 1.0);
        let from = match self.last_phase {
            // The first frame draws what the tap still holds of this cycle.
            None => 0.0,
            Some(last) if phase + 1e-4 < last => {
                self.pre.fill((0.0, 0.0));
                self.post.fill((0.0, 0.0));
                self.filled_to = 0.0;
                0.0
            }
            Some(last) => last,
        };
        self.last_phase = Some(phase);
        if phase <= from || cycle_samples < 1.0 {
            return;
        }
        let wanted = ((phase - from) * cycle_samples).round() as usize;
        let wanted = wanted.min(effects::SPECTRUM_RING_CAPACITY);
        if wanted == 0 {
            return;
        }
        let mut pre = vec![0.0f32; wanted];
        let mut post = vec![0.0f32; wanted];
        let got = read_latest(&mut pre, &mut post).min(wanted);
        if got == 0 {
            return;
        }
        // The newest `got` samples end at `phase`.
        let start = (phase - got as f32 / cycle_samples).max(from);
        for j in 0..got {
            let p = start + (j as f32 + 0.5) / got as f32 * (phase - start);
            let b = ((p * buckets as f32) as usize).min(buckets - 1);
            let (lo, hi) = &mut self.pre[b];
            *lo = lo.min(pre[j]);
            *hi = hi.max(pre[j]);
            let (lo, hi) = &mut self.post[b];
            *lo = lo.min(post[j]);
            *hi = hi.max(post[j]);
        }
        self.filled_to = phase;
    }

    /// How many columns, from the left, hold this cycle's audio so far.
    fn filled_buckets(&self) -> usize {
        ((self.filled_to * self.pre.len() as f32).ceil() as usize).min(self.pre.len())
    }
}

fn draw_meter(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
) {
    let depth = find(c, "Depth").map(|d| d.value.get()).unwrap_or(-12.0);
    let dt = ui.input(|i| i.stable_dt);
    let reduction_db = slot.readouts.gain_reduction_db().unwrap_or(0.0);
    gain_reduction_meter(
        ui,
        egui::Id::new((salt, "meter")),
        METER_SIZE,
        reduction_db,
        depth.abs().max(1.0),
        dt,
    );
}

/// Sync or Audio, plus the one detector setting worth exposing: how loud
/// a hit must be to trigger (Audio mode only). Smooth and Retrigger
/// Guard keep their defaults (`wummsgeber_core::DEFAULT_SMOOTH_MS`,
/// `DEFAULT_RETRIGGER_GUARD_MS`), still reachable from the Generic tab.
fn draw_trigger_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Trigger");
            let mut audio_mode = false;
            if let Some(ctrl) = find(c, "Trigger Mode") {
                audio_mode = ctrl.value.get() >= 0.5;
                let width = pill_width_for(ui, &TRIGGER_LABELS);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    let sync = pill_button_sized(ui, TRIGGER_LABELS[0], !audio_mode, width)
                        .on_hover_text("Duck on every Rate period, locked to the song");
                    if sync.clicked() {
                        parameters::apply_user_edit(ctrl, 0.0);
                    }
                    let audio = pill_button_sized(ui, TRIGGER_LABELS[1], audio_mode, width)
                        .on_hover_text(
                            "Duck on each hit in the Routing tab's sidechain source (or this \
                             track's own input, if none is set)",
                        );
                    if audio.clicked() {
                        parameters::apply_user_edit(ctrl, 1.0);
                    }
                });
            }
            if let Some(ctrl) = find(c, "Sensitivity") {
                ui.add_enabled_ui(audio_mode, |ui| {
                    labeled_knob_control_sized(
                        ui,
                        "Sens.",
                        (salt, "sensitivity"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 1,
                            suffix: " dB",
                        },
                        2.2,
                    );
                })
                .response
                .on_hover_text("How loud a hit must be to trigger (Audio mode)");
            }
        });
    });
}

fn draw_rate_pane(ui: &mut egui::Ui, c: &[effects::EffectControl]) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Rate");
            if let Some(ctrl) = find(c, "Rate") {
                pill_row_ordered(ui, ctrl, &RATE_PILLS);
            }
        });
    });
}

/// The shape itself is drawn on the cycle view; this pane only resets it.
fn draw_shape_pane(ui: &mut egui::Ui, c: &[effects::EffectControl]) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Shape");
            if let Some(shape) = ShapeControls::find(c) {
                let width = pill_width_for(ui, &["Reset"]);
                if pill_button_sized(ui, "Reset", false, width)
                    .on_hover_text("Back to the default shape")
                    .clicked()
                {
                    reset_shape(&shape);
                }
            }
        });
    });
}

fn draw_output_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Output");
            if let Some(ctrl) = find(c, "Depth") {
                labeled_knob_control_sized(
                    ui,
                    "Depth",
                    (salt, "depth"),
                    ctrl,
                    KnobSize::M,
                    KnobFormat::Raw {
                        decimals: 1,
                        suffix: " dB",
                    },
                    2.4,
                );
            }
            if let Some(ctrl) = find(c, "Output Gain") {
                labeled_knob_control_sized(
                    ui,
                    "Gain",
                    (salt, "output_gain"),
                    ctrl,
                    KnobSize::M,
                    KnobFormat::Raw {
                        decimals: 1,
                        suffix: " dB",
                    },
                    2.4,
                );
            }
        });
    });
}

/// This panel's real measured content size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| {
        let slot = probe_slot(probe_controls());
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_panel(ui, &slot);
            });
        });
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// The plugin's params with their defaults, the shape's taken from
/// `wummsgeber_core` like the plugin's own.
fn probe_controls() -> Vec<effects::EffectControl> {
    let mut specs: Vec<(String, f32, f32, f32)> = [
        ("Rate", 0.0, 5.0, 2.0),
        ("Depth", -40.0, 0.0, -12.0),
        ("Output Gain", -12.0, 12.0, 0.0),
        ("Trigger Mode", 0.0, 1.0, 0.0),
        ("Sensitivity", -40.0, 0.0, -20.0),
        ("Smooth", 0.1, 50.0, wummsgeber_core::DEFAULT_SMOOTH_MS),
        (
            "Retrigger Guard",
            0.0,
            200.0,
            wummsgeber_core::DEFAULT_RETRIGGER_GUARD_MS,
        ),
        (
            "Shape Points",
            MIN_SHAPE_POINTS as f32,
            MAX_SHAPE_POINTS as f32,
            wummsgeber_core::DEFAULT_SHAPE.len() as f32,
        ),
    ]
    .into_iter()
    .map(|(name, min, max, default)| (name.to_string(), min, max, default))
    .collect();
    for slot in 0..MAX_SHAPE_POINTS {
        let (time, level, tension) = wummsgeber_core::default_shape_slot(slot);
        let n = slot + 1;
        specs.push((format!("Shape Point {n} Time"), 0.0, 1.0, time));
        specs.push((format!("Shape Point {n} Level"), 0.0, 100.0, level));
        specs.push((format!("Shape Point {n} Tension"), -1.0, 1.0, tension));
    }
    specs
        .into_iter()
        .map(|(name, min, max, default)| {
            effects::EffectControl::new(
                name,
                Arc::new(crate::atomic_value::AtomicF32::new(default)),
                min,
                max,
                default,
            )
        })
        .collect()
}

/// A throwaway `EffectSlot` so the probe can call the real `draw_panel`.
fn probe_slot(controls: Vec<effects::EffectControl>) -> Arc<effects::EffectSlot> {
    effects::EffectSlot::new(
        "Wummsgeber".to_string(),
        effects::EffectSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        controls,
        Box::new(NoopEffect),
        None,
    )
}

struct NoopEffect;
impl effects::Effect for NoopEffect {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

#[cfg(test)]
mod cycle_waveform_tests {
    use super::*;

    /// Feeds `advance` a constant input of 0.5 and output of 0.25.
    fn step(wave: &mut CycleWaveform, phase: f32) {
        wave.advance(100, phase, 1000.0, |pre, post| {
            pre.fill(0.5);
            post.fill(0.25);
            pre.len()
        });
    }

    #[test]
    fn fills_columns_left_to_right_as_the_phase_advances() {
        let mut wave = CycleWaveform::default();
        step(&mut wave, 0.0);
        step(&mut wave, 0.25);
        assert_eq!(wave.filled_buckets(), 25);
        assert_eq!(wave.pre[10], (0.0, 0.5));
        assert_eq!(wave.post[24], (0.0, 0.25));
        assert_eq!(wave.pre[30], (0.0, 0.0), "not reached yet");
        step(&mut wave, 0.5);
        assert_eq!(wave.filled_buckets(), 50);
    }

    /// A new cycle (a beat, or a detected hit) starts drawing from the
    /// left again, leaving nothing of the previous cycle behind.
    #[test]
    fn a_wrapped_phase_clears_and_restarts_from_the_left() {
        let mut wave = CycleWaveform::default();
        step(&mut wave, 0.0);
        step(&mut wave, 0.9);
        step(&mut wave, 0.1);
        assert_eq!(wave.filled_buckets(), 10);
        assert_eq!(
            wave.pre[50],
            (0.0, 0.0),
            "the previous cycle's audio is gone"
        );
        assert_eq!(wave.pre[5], (0.0, 0.5));
    }

    /// Audio mode holds the phase at 1.0 until the next hit: the finished
    /// cycle stays on screen instead of being overwritten.
    #[test]
    fn a_held_phase_keeps_the_finished_cycle() {
        let mut wave = CycleWaveform::default();
        step(&mut wave, 0.0);
        step(&mut wave, 1.0);
        let before = wave.pre.clone();
        step(&mut wave, 1.0);
        assert_eq!(wave.filled_buckets(), 100);
        assert_eq!(wave.pre, before);
    }

    #[test]
    fn measured_size_is_finite_and_sane() {
        let size = measure_panel_size();
        assert!(size.x.is_finite() && size.y.is_finite(), "{size:?}");
        assert!(size.x > 200.0 && size.x < 1000.0, "{size:?}");
        assert!(size.y > CYCLE_VIEW_HEIGHT && size.y < 600.0, "{size:?}");
    }
}

/// The shape editor driven through real synthetic input, the way a user
/// edits it: every gesture must land on the plugin's params.
#[cfg(test)]
mod shape_editor_tests {
    use super::*;

    const RECT: egui::Rect = egui::Rect {
        min: egui::pos2(0.0, 0.0),
        max: egui::pos2(400.0, CYCLE_VIEW_HEIGHT),
    };

    /// Screen position of `(time, level)` on the editor's plot.
    fn pos_of(time: f32, level: f32) -> egui::Pos2 {
        let plot = RECT.shrink(PLOT_INSET);
        egui::pos2(
            plot.left() + time * plot.width(),
            plot.bottom() - level / 100.0 * plot.height(),
        )
    }

    struct Harness {
        ctx: egui::Context,
        controls: Vec<effects::EffectControl>,
        time: f64,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                ctx: egui::Context::default(),
                controls: probe_controls(),
                time: 0.0,
            }
        }

        fn shape(&self) -> ShapeControls<'_> {
            ShapeControls::find(&self.controls).expect("every shape param")
        }

        fn points(&self) -> Vec<(f32, f32, f32)> {
            self.shape()
                .read()
                .iter()
                .map(|p| (p.time_beats, p.value, p.tension))
                .collect()
        }

        fn value(&self, name: &str) -> f32 {
            find(&self.controls, name).unwrap().value.get()
        }

        /// One frame per event, like real input arrives.
        fn frames(&mut self, events: Vec<egui::Event>) {
            for event in std::iter::once(None).chain(events.into_iter().map(Some)) {
                self.time += 0.05;
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    time: Some(self.time),
                    events: event.into_iter().collect(),
                    ..Default::default()
                };
                let controls = &self.controls;
                let _ = self.ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let shape = ShapeControls::find(controls).unwrap();
                        draw_shape_editor(ui, RECT, &shape, 0);
                    });
                });
            }
        }

        fn click(&mut self, pos: egui::Pos2, button: egui::PointerButton, times: usize) {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            for _ in 0..times {
                events.push(press(button, true, pos));
                events.push(press(button, false, pos));
            }
            self.frames(events);
        }

        fn drag(&mut self, from: egui::Pos2, to: egui::Pos2) {
            let mid = from + (to - from) * 0.5;
            self.frames(vec![
                egui::Event::PointerMoved(from),
                press(egui::PointerButton::Primary, true, from),
                egui::Event::PointerMoved(mid),
                egui::Event::PointerMoved(to),
                press(egui::PointerButton::Primary, false, to),
            ]);
        }
    }

    fn press(button: egui::PointerButton, pressed: bool, pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn assert_near(actual: f32, expected: f32, what: &str) {
        assert!(
            (actual - expected).abs() < 0.02 * expected.abs().max(1.0),
            "{what}: {actual}, expected {expected}"
        );
    }

    #[test]
    fn double_click_on_the_line_adds_a_point() {
        let mut h = Harness::new();
        // The flat top between 0.40 and 0.93.
        h.click(pos_of(0.6, 100.0), egui::PointerButton::Primary, 2);
        let points = h.points();
        assert_eq!(points.len(), 7, "{points:?}");
        assert_eq!(h.value("Shape Points"), 7.0);
        assert_near(points[4].0, 0.6, "the new point's time");
        assert_near(points[4].1, 100.0, "the new point's level");
        // The later points shifted up a slot.
        assert_eq!(h.value("Shape Point 6 Time"), 0.93);
        assert_eq!(h.value("Shape Point 7 Time"), 1.0);
        assert_eq!(h.value("Shape Point 7 Level"), 40.0);
    }

    #[test]
    fn a_double_click_is_refused_at_the_point_limit() {
        let mut h = Harness::new();
        find(&h.controls, "Shape Points")
            .unwrap()
            .value
            .set(MAX_SHAPE_POINTS as f32);
        let before = h.points();
        // Slots 7.. default to unity at the cycle end: the flat top is
        // still a line to double-click on.
        h.click(pos_of(0.6, 100.0), egui::PointerButton::Primary, 2);
        assert_eq!(h.points(), before);
        assert_eq!(h.value("Shape Points"), MAX_SHAPE_POINTS as f32);
    }

    #[test]
    fn right_click_on_an_interior_point_removes_it() {
        let mut h = Harness::new();
        h.click(pos_of(0.22, 62.0), egui::PointerButton::Secondary, 1);
        let points = h.points();
        assert_eq!(points.len(), 5, "{points:?}");
        assert_eq!(h.value("Shape Points"), 5.0);
        assert!(points.iter().all(|p| p.0 != 0.22), "{points:?}");
        assert_eq!(points[2], (0.40, 100.0, 0.0), "slots shifted down");
        assert_eq!(*points.last().unwrap(), (1.0, 40.0, 0.0));
    }

    #[test]
    fn dragging_a_point_writes_its_time_and_level() {
        let mut h = Harness::new();
        h.drag(pos_of(0.22, 62.0), pos_of(0.30, 50.0));
        assert_near(h.value("Shape Point 3 Time"), 0.30, "time");
        assert_near(h.value("Shape Point 3 Level"), 50.0, "level");
        assert_eq!(h.value("Shape Points"), 6.0);
        assert!(
            h.shape().all().all(|c| !c.is_user_controlled()),
            "released with the mouse button"
        );
    }

    /// Dragging the line between two points bends that segment only.
    #[test]
    fn dragging_the_line_bends_its_segment() {
        let mut h = Harness::new();
        h.drag(pos_of(0.6, 100.0), pos_of(0.6, 80.0));
        assert_ne!(h.value("Shape Point 4 Tension"), 0.0);
        let points = h.points();
        assert_eq!(
            (points[3].0, points[3].1),
            (0.40, 100.0),
            "the point stays put"
        );
        assert_eq!(points[4].2, 0.4, "the next segment is untouched");
    }

    #[test]
    fn end_points_keep_their_times_and_move_only_in_level() {
        let mut h = Harness::new();
        h.drag(pos_of(1.0, 40.0), pos_of(0.8, 70.0));
        h.drag(pos_of(0.0, 40.0), pos_of(0.1, 20.0));
        let points = h.points();
        assert_eq!(points[0].0, 0.0);
        assert_near(points[0].1, 20.0, "first level");
        assert_eq!(points[5].0, 1.0);
        assert_near(points[5].1, 70.0, "last level");
        assert_eq!(h.value("Shape Point 1 Time"), 0.0);
        assert_eq!(h.value("Shape Point 6 Time"), 1.0);
    }

    #[test]
    fn reset_restores_the_default_shape() {
        let mut h = Harness::new();
        h.click(pos_of(0.22, 62.0), egui::PointerButton::Secondary, 1);
        h.drag(pos_of(0.06, 30.0), pos_of(0.1, 5.0));
        assert_ne!(h.points(), wummsgeber_core::DEFAULT_SHAPE.to_vec());
        reset_shape(&h.shape());
        assert_eq!(h.points(), wummsgeber_core::DEFAULT_SHAPE.to_vec());
        assert_eq!(h.value("Shape Points"), 6.0);
    }

    /// `SHAPE_HINT`'s separator must be in egui's bundled font
    /// (`StyleGuideAndTips.md` section 2).
    #[test]
    fn the_hint_separator_has_a_glyph() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |_| {});
        assert!(ctx.fonts(|f| f.has_glyph(&egui::FontId::default(), '·')));
    }
}
