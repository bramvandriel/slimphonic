//! The Wummsgeber's dedicated editor panel. Top row: the cycle view (the
//! duck curve over one Rate period of input and output audio, drawn from
//! the left edge each cycle) and the shared gain-reduction meter. Bottom
//! row: Trigger, Rate, Shape, Output.

use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    gain_reduction_meter, labeled_knob_control_sized, pane_title, pill_button_sized,
    pill_row_ordered, pill_width_for, styled_pane, waveform_peaks_ui, KnobFormat, KnobSize,
};
use crate::{effects, name_color, parameters};

const ROW_GAP: f32 = 3.0;
const PANE_HEIGHT: f32 = 120.0;
const METER_SIZE: egui::Vec2 = egui::vec2(28.0, PANE_HEIGHT);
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
/// Points the duck curve is sampled at across the cycle view.
const CURVE_SAMPLES: usize = 128;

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
    let cycle_width = controls_row_width() - METER_SIZE.x - ROW_GAP;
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
    draw_shape_pane(ui, c, salt);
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

/// One Rate period of the duck curve, in the accent color, over that
/// cycle's input (dark grey) and output (lighter grey) audio. The audio
/// is drawn statically from the left edge as the cycle plays and starts
/// over at the next cycle -- a new beat in Sync mode, a new detected
/// transient in Audio mode.
fn draw_cycle_view(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
    width: f32,
) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, PANE_HEIGHT), egui::Sense::hover());
    let visuals = ui.visuals().clone();
    ui.painter()
        .rect_filled(rect, 2.0, visuals.extreme_bg_color);

    if let (Some(tap), Some((phase, cycle_samples))) =
        (&slot.spectrum_tap, slot.readouts.envelope_phase())
    {
        let id = egui::Id::new((salt, "cycle_waveform"));
        let mut wave: CycleWaveform = ui.memory(|m| m.data.get_temp(id)).unwrap_or_default();
        let buckets = (rect.width().round() as usize).max(1);
        wave.advance(buckets, phase, cycle_samples, |pre, post| {
            tap.copy_latest(pre, post)
        });
        let filled = wave.filled_buckets();
        let filled_rect = egui::Rect::from_min_size(
            rect.min,
            egui::vec2(rect.width() * filled as f32 / buckets as f32, rect.height()),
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
            let x = rect.left() + phase.clamp(0.0, 1.0) * rect.width();
            ui.painter().vline(
                x,
                rect.y_range(),
                egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
            );
        }
        ui.ctx().request_repaint();
    }

    if let (Some(attack), Some(hold), Some(release), Some(curve_ctrl)) = (
        find(c, "Attack"),
        find(c, "Hold"),
        find(c, "Release"),
        find(c, "Curve"),
    ) {
        let points = wummsgeber_core::build_shape_points(
            attack.value.get() / 100.0,
            hold.value.get() / 100.0,
            release.value.get() / 100.0,
            curve_ctrl.value.get(),
        );
        draw_curve(ui, rect, &points, visuals.selection.bg_fill);
    }
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color),
    );
}

/// The duck curve as a plain line: no reduction at the top, the full
/// Depth at the bottom (so a shallow duck still spans the view).
fn draw_curve(
    ui: &egui::Ui,
    rect: egui::Rect,
    points: &[curve::CurvePoint; 4],
    color: egui::Color32,
) {
    let line: Vec<egui::Pos2> = (0..=CURVE_SAMPLES)
        .map(|i| {
            let phase = i as f32 / CURVE_SAMPLES as f32;
            let reduction_frac =
                (curve::evaluate_curve(points, phase).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
            let y = rect.top() + reduction_frac * rect.height();
            egui::pos2(rect.left() + phase * rect.width(), y)
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(line, egui::Stroke::new(2.0_f32, color)));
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
                        parameters::record_control_touch(ctrl);
                        ctrl.value.set(0.0);
                    }
                    let audio = pill_button_sized(ui, TRIGGER_LABELS[1], audio_mode, width)
                        .on_hover_text(
                            "Duck on each hit in the Routing tab's sidechain source (or this \
                             track's own input, if none is set)",
                        );
                    if audio.clicked() {
                        parameters::record_control_touch(ctrl);
                        ctrl.value.set(1.0);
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

fn draw_shape_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Shape");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Attack") {
                    labeled_knob_control_sized(
                        ui,
                        "Attack",
                        (salt, "attack"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "%",
                        },
                        2.2,
                    );
                }
                if let Some(ctrl) = find(c, "Hold") {
                    labeled_knob_control_sized(
                        ui,
                        "Hold",
                        (salt, "hold"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "%",
                        },
                        2.0,
                    );
                }
            });
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Release") {
                    labeled_knob_control_sized(
                        ui,
                        "Release",
                        (salt, "release"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "%",
                        },
                        2.4,
                    );
                }
                if let Some(ctrl) = find(c, "Curve") {
                    labeled_knob_control_sized(
                        ui,
                        "Curve",
                        (salt, "curve"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 2,
                            suffix: "",
                        },
                        2.0,
                    );
                }
            });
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

fn probe_controls() -> Vec<effects::EffectControl> {
    [
        ("Rate", 0.0, 5.0, 2.0),
        ("Depth", -40.0, 0.0, -12.0),
        ("Attack", 0.0, 30.0, 2.0),
        ("Hold", 0.0, 50.0, 0.0),
        ("Release", 1.0, 90.0, 70.0),
        ("Curve", -1.0, 1.0, 0.3),
        ("Output Gain", -12.0, 12.0, 0.0),
        ("Trigger Mode", 0.0, 1.0, 0.0),
        ("Sensitivity", -40.0, 0.0, -20.0),
        ("Smooth", 0.1, 50.0, 5.0),
        ("Retrigger Guard", 0.0, 200.0, 50.0),
    ]
    .into_iter()
    .map(|(name, min, max, default)| {
        effects::EffectControl::new(
            name.to_string(),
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
        assert!(size.y > PANE_HEIGHT && size.y < 600.0, "{size:?}");
    }
}
