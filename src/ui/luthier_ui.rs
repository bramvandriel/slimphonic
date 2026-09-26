//! Slim Luthier's dedicated panel, phase 1: static, no canvas yet (plan
//! `20260925.Luthier.md` section 13; the canvas is phase 6). Three panes
//! in a row, TriadicSynth's vocabulary (`styled_pane`, `pane_title`,
//! label-over-knob columns) in a warm variant — walnut pane fill, brass
//! accent (knob rings, pane strip, title rule), cream text — applied as a
//! `visuals_mut` override around just this panel:
//! - "String": Tuning, Damping, Brightness, Stiffness;
//! - "Play": Protrusion, Pick stiffness, Dynamics, Release, and Mechanics
//!   as a small fifth knob (plan 13);
//! - "Output": the Output knob and the engine readouts (voices sounding
//!   of the budget's cap, the CPU budget, and the safety counters, from
//!   `com.slimphonic.luthier.readouts`).
//!
//! Controls are found by name, the plugin's `clap.params` names. No
//! preset bar yet (phase 6 shares TriadicSynth's).

use eframe::egui;

use super::widgets::{
    knob_control_ui, pan_knob_control_ui, pane_title, percent_of_control, pill_button_sized,
    styled_pane, KnobFormat, KnobSize, PILL_SPACING,
};
use crate::effects;
use crate::plugin_readouts::LuthierReadout;

/// The warm variant (plan 13): a walnut pane fill with brass rings.
const WALNUT: egui::Color32 = egui::Color32::from_rgb(78, 54, 38);
const BRASS: egui::Color32 = egui::Color32::from_rgb(198, 162, 84);
const CREAM: egui::Color32 = egui::Color32::from_rgb(238, 226, 204);
const ROW_GAP: f32 = 4.0;
/// Room beside a knob column's own label, so neighbouring labels never
/// touch.
const COLUMN_PADDING: f32 = 8.0;
/// Height of the budget bar under the readouts.
const BUDGET_BAR_HEIGHT: f32 = 6.0;
/// Salt offset for the invisible pane-height probe (its widget ids must
/// not collide with the real draw's).
const PROBE_SALT: usize = 0x5A17_1E57;
/// Room a pill leaves around its label (the shared 26 px pill fits
/// "Sync"'s ~24 px measured label with ~2 px spare; these labels are
/// longer, so pills here size to the widest label plus this).
const PILL_PADDING: f32 = 10.0;

/// One knob in a pane: the plugin's param name, the label under it, and
/// how it reads.
struct Knob {
    param: &'static str,
    label: &'static str,
    size: KnobSize,
    format: fn(&effects::EffectControl) -> KnobFormat,
    centered: bool,
}

fn raw(decimals: usize, suffix: &'static str) -> KnobFormat {
    KnobFormat::Raw { decimals, suffix }
}

/// Slim Luthier's Stiffness map (`physmod_core::params::stiffness_from_
/// knob`, repeated here since the app does not link physmod_core): the
/// knob position 0..1 onto B at A4, 0 at the bottom, 0.0005 at 40 %,
/// 0.02 at the top, log in between. Shown in thousandths of B.
const STIFFNESS_DEFAULT_KNOB: f32 = 0.4;
const STIFFNESS_DEFAULT_B: f32 = 0.0005;
const STIFFNESS_MAX_B: f32 = 0.02;

fn stiffness_span() -> f32 {
    (STIFFNESS_MAX_B / STIFFNESS_DEFAULT_B).ln() / (1.0 - STIFFNESS_DEFAULT_KNOB)
}

fn stiffness_b(t: f32) -> f32 {
    if t <= 0.0 {
        0.0
    } else {
        STIFFNESS_DEFAULT_B * (stiffness_span() * (t.min(1.0) - STIFFNESS_DEFAULT_KNOB)).exp()
    }
}

fn stiffness_number(t: f32) -> String {
    format!("{:.3}", stiffness_b(t) * 1e3)
}

fn stiffness_show(t: f32) -> String {
    format!("{} x1e-3", stiffness_number(t))
}

/// A typed B in thousandths back to the knob position.
fn stiffness_position(thousandths: f32) -> f32 {
    let b = thousandths * 1e-3;
    if b <= 0.0 {
        0.0
    } else {
        ((b / STIFFNESS_DEFAULT_B).ln() / stiffness_span() + STIFFNESS_DEFAULT_KNOB).clamp(0.0, 1.0)
    }
}

const STRING_KNOBS: [Knob; 4] = [
    Knob {
        param: "Tuning",
        label: "Tuning",
        size: KnobSize::L,
        format: |_| raw(2, " st"),
        centered: true,
    },
    Knob {
        param: "Damping",
        label: "Damping",
        size: KnobSize::L,
        format: |_| KnobFormat::LogRaw {
            decimals: 2,
            suffix: " s",
        },
        centered: false,
    },
    Knob {
        param: "Brightness",
        label: "Brightness",
        size: KnobSize::L,
        format: percent_of_control,
        centered: false,
    },
    Knob {
        param: "Stiffness",
        label: "Stiffness",
        size: KnobSize::L,
        format: |_| KnobFormat::Mapped {
            show: stiffness_show,
            number: stiffness_number,
            from_number: stiffness_position,
        },
        centered: false,
    },
];

const fn log_raw(decimals: usize, suffix: &'static str) -> KnobFormat {
    KnobFormat::LogRaw { decimals, suffix }
}

/// The Play row's first two knobs: the active exciter's own pair (each
/// exciter has its own param ids, so automation never changes meaning),
/// indexed like the plugin's *Exciter* labels.
const EXCITER_PAIRS: [[Knob; 2]; 4] = [
    [
        Knob {
            param: "Protrusion",
            label: "Protrusion",
            size: KnobSize::L,
            format: |_| raw(1, " mm"),
            centered: false,
        },
        Knob {
            param: "Pick stiffness",
            label: "Pick stiffness",
            size: KnobSize::L,
            format: |_| log_raw(0, " N/m"),
            centered: false,
        },
    ],
    [
        Knob {
            param: "Finger depth",
            label: "Depth",
            size: KnobSize::L,
            format: |_| raw(1, " mm"),
            centered: false,
        },
        Knob {
            param: "Finger stiffness",
            label: "Flesh",
            size: KnobSize::L,
            format: |_| log_raw(0, " N/m"),
            centered: false,
        },
    ],
    [
        Knob {
            param: "Hardness",
            label: "Hardness",
            size: KnobSize::L,
            format: |_| log_raw(0, " N"),
            centered: false,
        },
        Knob {
            param: "Hammer mass",
            label: "Mass",
            size: KnobSize::L,
            format: |_| log_raw(1, " g"),
            centered: false,
        },
    ],
    [
        Knob {
            param: "Bow force",
            label: "Bow force",
            size: KnobSize::L,
            format: percent_of_control,
            centered: false,
        },
        Knob {
            param: "Bow speed",
            label: "Bow speed",
            size: KnobSize::L,
            format: |_| log_raw(2, " m/s"),
            centered: false,
        },
    ],
];

const EXCITER_LABELS: [&str; 4] = ["Pick", "Finger", "Hammer", "Bow"];
const REST_LABELS: [&str; 2] = ["Piano", "Dulcimer"];
const DAMPER_LABELS: [&str; 2] = ["Gated", "Mute"];
const TIER_LABELS: [&str; 2] = ["Eco", "High"];

/// The Play row after the exciter's pair.
const PLAY_KNOBS: [Knob; 3] = [
    Knob {
        param: "Dynamics",
        label: "Dynamics",
        size: KnobSize::L,
        format: percent_of_control,
        centered: false,
    },
    Knob {
        param: "Release",
        label: "Release",
        size: KnobSize::L,
        format: percent_of_control,
        centered: false,
    },
    Knob {
        param: "Mechanics",
        label: "Mechanics",
        size: KnobSize::M,
        format: percent_of_control,
        centered: false,
    },
];

const OUTPUT_KNOB: Knob = Knob {
    param: "Output",
    label: "Output",
    size: KnobSize::L,
    format: |_| raw(1, " dB"),
    centered: false,
};

fn find<'a>(
    controls: &'a [effects::EffectControl],
    name: &str,
) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

/// The warm variant's colours, over whatever plugin visuals are in scope.
fn apply_warm_visuals(ui: &mut egui::Ui) {
    let v = ui.visuals_mut();
    v.selection.bg_fill = BRASS;
    v.widgets.noninteractive.bg_fill = WALNUT;
    v.override_text_color = Some(CREAM);
}

/// A label-over-knob column exactly as wide as its own label (measured,
/// not guessed) or the knob, whichever is wider — self-bounded, so a
/// content-sized pane measures the sum of its columns (StyleGuide 1).
fn text_width(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_string(),
            egui::TextStyle::Body.resolve(ui.style()),
            egui::Color32::WHITE,
        )
        .size()
        .x
}

fn knob_column(ui: &mut egui::Ui, knob: &Knob, control: &effects::EffectControl, salt: usize) {
    knob_column_at_least(ui, knob, control, salt, 0.0);
}

/// [`knob_column`] at least `min_label_width` wide: a column whose knob
/// changes with a pill keeps the width of its widest alternative, so the
/// pane (and the window sized from it) never jumps.
fn knob_column_at_least(
    ui: &mut egui::Ui,
    knob: &Knob,
    control: &effects::EffectControl,
    salt: usize,
    min_label_width: f32,
) {
    let label_width = text_width(ui, knob.label).max(min_label_width);
    let width = label_width.max(knob.size.px()) + COLUMN_PADDING;
    let desired = egui::vec2(width, ui.available_height());
    ui.allocate_ui_with_layout(desired, egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.label(knob.label);
        let id = egui::Id::new((salt, knob.param));
        let format = (knob.format)(control);
        if knob.centered {
            pan_knob_control_ui(ui, id, control, knob.size, format);
        } else {
            knob_control_ui(ui, id, control, knob.size, format);
        }
    });
}

fn knob_pane_contents(
    ui: &mut egui::Ui,
    title: &str,
    knobs: &[Knob],
    controls: &[effects::EffectControl],
    salt: usize,
) {
    ui.vertical(|ui| {
        pane_title(ui, title);
        ui.horizontal(|ui| {
            for knob in knobs {
                if let Some(control) = find(controls, knob.param) {
                    knob_column(ui, knob, control, salt);
                }
            }
        });
    });
}

/// A pill row for a choice param, each pill as wide as the widest label
/// (measured) so the row never changes width with the selection.
fn choice_pills(ui: &mut egui::Ui, control: &effects::EffectControl, labels: &[&str]) {
    let width = labels
        .iter()
        .map(|l| text_width(ui, l))
        .fold(0.0f32, f32::max)
        + PILL_PADDING;
    let current = control.value.get().round() as i32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PILL_SPACING;
        for (i, label) in labels.iter().enumerate() {
            if pill_button_sized(ui, label, current == i as i32, width).clicked() {
                crate::parameters::record_control_touch(control);
                control.value.set(i as f32);
            }
        }
    });
}

/// One pill for an on/off choice param (label shown either way; lit when
/// on).
fn toggle_pill(ui: &mut egui::Ui, control: &effects::EffectControl, label: &str) {
    let on = control.value.get() >= 0.5;
    let width = text_width(ui, label) + PILL_PADDING;
    if pill_button_sized(ui, label, on, width).clicked() {
        crate::parameters::record_control_touch(control);
        control.value.set(if on { 0.0 } else { 1.0 });
    }
}

/// The *Exciter* choice's current index (0 when the control is missing).
fn exciter_index(controls: &[effects::EffectControl]) -> usize {
    find(controls, "Exciter")
        .map_or(0, |c| c.value.get().round().max(0.0) as usize)
        .min(EXCITER_PAIRS.len() - 1)
}

/// The Play pane: the Exciter pills (and the hammer's Rest pills), then
/// the active exciter's pair, Dynamics, Release and the small Mechanics
/// knob (plan 13).
fn play_pane_contents(ui: &mut egui::Ui, controls: &[effects::EffectControl], salt: usize) {
    ui.vertical(|ui| {
        pane_title(ui, "Play");
        ui.horizontal(|ui| {
            if let Some(c) = find(controls, "Exciter") {
                choice_pills(ui, c, &EXCITER_LABELS);
            }
            if let Some(c) = find(controls, "Rest") {
                ui.add_space(COLUMN_PADDING);
                choice_pills(ui, c, &REST_LABELS);
            }
        });
        ui.horizontal(|ui| {
            if let Some(c) = find(controls, "Damper") {
                choice_pills(ui, c, &DAMPER_LABELS);
            }
            if let Some(c) = find(controls, "Sustain") {
                ui.add_space(COLUMN_PADDING);
                toggle_pill(ui, c, "Sustain");
            }
        });
        let pair = &EXCITER_PAIRS[exciter_index(controls)];
        ui.horizontal(|ui| {
            for (slot, knob) in pair.iter().enumerate() {
                let widest = EXCITER_PAIRS
                    .iter()
                    .map(|p| text_width(ui, p[slot].label))
                    .fold(0.0f32, f32::max);
                if let Some(control) = find(controls, knob.param) {
                    knob_column_at_least(ui, knob, control, salt, widest);
                }
            }
            for knob in &PLAY_KNOBS {
                if let Some(control) = find(controls, knob.param) {
                    knob_column(ui, knob, control, salt);
                }
            }
        });
    });
}

/// What the Output pane's readout lines say.
pub(crate) fn readout_lines(readout: Option<LuthierReadout>) -> (String, String, f32) {
    match readout {
        Some(r) => {
            let fraction = if r.budget_ns > 0.0 {
                (r.budget_used_ns / r.budget_ns).clamp(0.0, 2.0)
            } else {
                0.0
            };
            (
                format!("voices {} of {}", r.voices, r.voice_cap),
                format!("CPU budget {:.0} %", fraction * 100.0),
                fraction,
            )
        }
        None => ("voices -".to_string(), "CPU budget -".to_string(), 0.0),
    }
}

/// The engine's safety counters, one small line (plan 12): voices the
/// energy guard faded, whole-network resets, notes the FDTD grid sent to
/// the waveguide, steals cut short. All zero in normal playing.
pub(crate) fn counters_line(readout: Option<LuthierReadout>) -> String {
    let r = readout.unwrap_or_default();
    let n = |v: u32| {
        if v > 9_999 {
            "9999+".to_string()
        } else {
            v.to_string()
        }
    };
    format!(
        "guard {}  reset {}  fallback {}  cut {}",
        n(r.runaway_voices),
        n(r.network_resets),
        n(r.fdtd_fallbacks),
        n(r.hard_cuts)
    )
}

/// The widest text each readout line can ever show, so a live value
/// never resizes the pane the window was sized from.
const WIDEST_READOUTS: [&str; 2] = ["voices 16 of 16", "CPU budget 200 %"];
const WIDEST_COUNTERS: &str = "guard 9999+  reset 9999+  fallback 9999+  cut 9999+";

fn output_pane_contents(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    readout: Option<LuthierReadout>,
    salt: usize,
) {
    ui.vertical(|ui| {
        pane_title(ui, "Output");
        if let Some(c) = find(controls, "Tier") {
            choice_pills(ui, c, &TIER_LABELS);
        }
        ui.horizontal(|ui| {
            if let Some(control) = find(controls, OUTPUT_KNOB.param) {
                knob_column(ui, &OUTPUT_KNOB, control, salt);
            }
            let text_width = |ui: &egui::Ui, text: &str, style: egui::TextStyle| {
                ui.painter()
                    .layout_no_wrap(
                        text.to_string(),
                        style.resolve(ui.style()),
                        egui::Color32::WHITE,
                    )
                    .size()
                    .x
            };
            let width = WIDEST_READOUTS
                .iter()
                .map(|t| text_width(ui, t, egui::TextStyle::Body))
                .fold(
                    text_width(ui, WIDEST_COUNTERS, egui::TextStyle::Small),
                    f32::max,
                );
            let desired = egui::vec2(width, ui.available_height());
            ui.allocate_ui_with_layout(desired, egui::Layout::top_down(egui::Align::Min), |ui| {
                let (voices, budget, fraction) = readout_lines(readout);
                ui.label(voices);
                ui.label(budget);
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(width, BUDGET_BAR_HEIGHT),
                    egui::Sense::hover(),
                );
                let painter = ui.painter();
                painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, BRASS));
                let mut filled = rect;
                filled.set_width(rect.width() * fraction.min(1.0));
                let fill = if fraction > 1.0 {
                    egui::Color32::from_rgb(200, 80, 60)
                } else {
                    BRASS
                };
                painter.rect_filled(filled, 2.0, fill);
                ui.label(egui::RichText::new(counters_line(readout)).small());
            });
        });
    });
}

/// Draws the panel and returns its real measured size (the union of what
/// was drawn), which `measure_panel_size` uses to size the wrapper window.
pub(crate) fn draw_luthier_panel(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    readout: Option<LuthierReadout>,
    salt: usize,
) -> egui::Vec2 {
    ui.scope(|ui| {
        apply_warm_visuals(ui);
        ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
        // Every pane gets the tallest one's height, measured up front in
        // an invisible pass (StyleGuide 5A), with its own salt (3).
        let pane_height = {
            let mut probe = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(ui.available_rect_before_wrap())
                    .invisible(),
            );
            let probe_salt = salt.wrapping_add(PROBE_SALT);
            let heights = [
                styled_pane(&mut probe, 0.0, None, |ui| {
                    knob_pane_contents(ui, "String", &STRING_KNOBS, controls, probe_salt)
                })
                .0
                .height(),
                styled_pane(&mut probe, 0.0, None, |ui| {
                    play_pane_contents(ui, controls, probe_salt)
                })
                .0
                .height(),
                styled_pane(&mut probe, 0.0, None, |ui| {
                    output_pane_contents(ui, controls, readout, probe_salt)
                })
                .0
                .height(),
            ];
            heights.into_iter().fold(0.0f32, f32::max)
        };
        ui.horizontal(|ui| {
            styled_pane(ui, pane_height, None, |ui| {
                knob_pane_contents(ui, "String", &STRING_KNOBS, controls, salt)
            });
            styled_pane(ui, pane_height, None, |ui| {
                play_pane_contents(ui, controls, salt)
            });
            styled_pane(ui, pane_height, None, |ui| {
                output_pane_contents(ui, controls, readout, salt)
            });
        })
        .response
        .rect
        .size()
    })
    .inner
}

/// A small pad on the measured size: egui's float slack could otherwise
/// leave the window a fraction short and trigger scrollbars.
const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

/// This panel's real content size, laid out once headlessly and cached;
/// the layout depends only on which named controls exist.
pub(crate) fn measure_panel_size(controls: &[effects::EffectControl]) -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| {
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_luthier_panel(ui, controls, None, 0);
            });
        });
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// The plugin's params the panel draws, by the names its
    /// `clap.params` gives.
    fn controls() -> Vec<effects::EffectControl> {
        [
            ("Tuning", -24.0, 24.0, 0.0),
            ("Damping", 0.2, 30.0, 4.0),
            ("Brightness", 0.0, 1.0, 0.6),
            ("Stiffness", 0.0, 1.0, 0.4),
            ("Exciter", 0.0, 3.0, 0.0),
            ("Protrusion", 0.5, 6.0, 2.0),
            ("Pick stiffness", 200.0, 5000.0, 1000.0),
            ("Finger depth", 0.5, 6.0, 3.0),
            ("Finger stiffness", 50.0, 1000.0, 700.0),
            ("Hardness", 20.0, 400.0, 80.0),
            ("Hammer mass", 2.0, 20.0, 6.0),
            ("Rest", 0.0, 1.0, 0.0),
            ("Damper", 0.0, 1.0, 0.0),
            ("Sustain", 0.0, 1.0, 0.0),
            ("Bow force", 0.0, 1.0, 0.5),
            ("Bow speed", 0.02, 0.6, 0.06),
            ("Dynamics", 0.0, 1.0, 0.6),
            ("Release", 0.0, 1.0, 0.5),
            ("Mechanics", 0.0, 1.0, 0.25),
            ("Output", -24.0, 12.0, 0.0),
            ("Tier", 0.0, 1.0, 1.0),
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

    fn laid_out_size(width: f32, readout: Option<LuthierReadout>) -> egui::Vec2 {
        laid_out_size_with(&controls(), width, readout)
    }

    fn laid_out_size_with(
        controls: &[effects::EffectControl],
        width: f32,
        readout: Option<LuthierReadout>,
    ) -> egui::Vec2 {
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(width);
                size = draw_luthier_panel(ui, controls, readout, 7);
            });
        });
        size
    }

    /// StyleGuide 1's regression class: the panel sizes to its content,
    /// not to however wide a window it sits in.
    #[test]
    fn panel_is_content_sized_and_sane() {
        let narrow = laid_out_size(900.0, None);
        let wide = laid_out_size(4000.0, None);
        assert_eq!(narrow, wide, "the panel grew with its window");
        assert!(narrow.x > 300.0 && narrow.x < 1200.0, "{narrow:?}");
        assert!(narrow.y > 40.0 && narrow.y < 200.0, "{narrow:?}");
    }

    /// Picking another exciter swaps the Play row's pair but never the
    /// panel's size (the window is sized once).
    #[test]
    fn switching_the_exciter_does_not_resize_the_panel() {
        let controls = controls();
        let first = laid_out_size_with(&controls, 900.0, None);
        for exciter in 1..EXCITER_PAIRS.len() {
            find(&controls, "Exciter")
                .unwrap()
                .value
                .set(exciter as f32);
            assert_eq!(laid_out_size_with(&controls, 900.0, None), first);
        }
    }

    /// A live readout never changes the panel's size (the window is sized
    /// once, from a pass without readouts).
    #[test]
    fn readouts_do_not_resize_the_panel() {
        let r = LuthierReadout {
            voices: 16,
            voice_cap: 16,
            budget_used_ns: 1_500.0,
            budget_ns: 1_200.0,
            runaway_voices: 123_456,
            network_resets: 20_000,
            fdtd_fallbacks: 9_999,
            hard_cuts: 10_000,
            ..LuthierReadout::default()
        };
        assert_eq!(laid_out_size(900.0, None), laid_out_size(900.0, Some(r)));
    }

    /// The panel's copy of the plugin's Stiffness map: the numbers the
    /// plugin's own text shows (its contract golden) and a round trip.
    #[test]
    fn stiffness_knob_reads_b_in_thousandths() {
        assert_eq!(stiffness_show(0.0), "0.000 x1e-3");
        assert_eq!(stiffness_show(0.4), "0.500 x1e-3");
        assert_eq!(stiffness_show(1.0), "20.000 x1e-3");
        for t in [0.1, 0.4, 0.8] {
            assert!((stiffness_position(stiffness_b(t) * 1e3) - t).abs() < 1e-4);
        }
    }

    #[test]
    fn readout_lines_show_voices_and_budget() {
        let r = LuthierReadout {
            voices: 3,
            voice_cap: 11,
            budget_used_ns: 600.0,
            budget_ns: 1_200.0,
            hard_cuts: 2,
            ..LuthierReadout::default()
        };
        assert_eq!(
            counters_line(Some(r)),
            "guard 0  reset 0  fallback 0  cut 2"
        );
        let (voices, budget, fraction) = readout_lines(Some(r));
        assert_eq!(voices, "voices 3 of 11");
        assert_eq!(budget, "CPU budget 50 %");
        assert_eq!(fraction, 0.5);
    }

    /// StyleGuide's TriadicSynth lesson: measure the panel on the exact
    /// path the app takes, with a real loaded Luthier's controls (not the
    /// fixture above), so a control the fixture lacks can't hide a
    /// ballooning layout. Every knob the panel looks up must exist.
    #[test]
    fn measured_size_with_the_real_plugin_is_finite_and_sane() {
        let ctx = egui::Context::default();
        let mut app = crate::SlimphonicApp::new(ctx, None, None);
        let path = std::path::Path::new(crate::BUNDLED_LUTHIER_PATH);
        let idx = app.add_track_with_clap_plugin(path, crate::BUNDLED_LUTHIER_ID, "Slim Luthier");
        let crate::InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let pairs = EXCITER_PAIRS.iter().flatten();
        for knob in STRING_KNOBS
            .iter()
            .chain(&PLAY_KNOBS)
            .chain(pairs)
            .chain([&OUTPUT_KNOB])
        {
            assert!(
                find(&handle.controls, knob.param).is_some(),
                "the plugin has no '{}'",
                knob.param
            );
        }
        let size = measure_panel_size(&handle.controls);
        assert!(size.x.is_finite() && size.y.is_finite(), "{size:?}");
        assert!(size.x > 300.0 && size.x < 1200.0, "{size:?}");
        assert!(size.y > 40.0 && size.y < 400.0, "{size:?}");
    }
}
