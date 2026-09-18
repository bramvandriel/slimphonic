//! TriadicSynth's dedicated editor panel: its ~50 params outgrew the
//! generic panel. Three rows, one per oscillator, each an osc card plus
//! two row-specific boxes height-matched to the card: Osc 1 with
//! "Mod -> Osc 2" and Amp Envelope; Osc 2 with "Mod -> Osc 3" and Filter
//! (LFO tucked into its bottom row); Osc 3 with Unison (Osc 3 only, by
//! design) and Filter Envelope. Each osc card: a 2x3 waveform grid on
//! the left, Lvl/Pan/Step/Fine knobs bottom-aligned on the right. Every
//! box uses `widgets::styled_pane`.

use std::sync::Arc;

use eframe::egui;

use super::effects_ui::WAVEFORM_ICONS;
use super::widgets::{
    draw_adsr_knob_cluster, knob_ui, percent_of_control, pill_row, push_to_floor,
    right_aligned_knob, styled_pane, AdsrLabels, KnobFormat, KnobSize, KNOB_SPACING, PANE_MARGIN,
    PILL_SPACING, PILL_WIDTH,
};
use crate::{effects, ClapInstrumentHandle};

/// `ADSR_PARAM_NAMES` with a "Filter " prefix; `draw_adsr_knob_cluster`
/// only cares about order.
const AMP_ADSR_PARAM_NAMES: [&str; 8] = [
    "Attack",
    "Attack Tension",
    "Hold",
    "Decay",
    "Decay Tension",
    "Sustain",
    "Release",
    "Release Tension",
];
const FILTER_ADSR_PARAM_NAMES: [&str; 8] = [
    "Filter Attack",
    "Filter Attack Tension",
    "Filter Hold",
    "Filter Decay",
    "Filter Decay Tension",
    "Filter Sustain",
    "Filter Release",
    "Filter Release Tension",
];

const MOD_TYPE_LABELS: [&str; 4] = ["Off", "FM", "AM", "RM"];
const FILTER_TYPE_LABELS: [&str; 4] = ["Off", "LP", "HP", "BP"];
/// The Mod/Unison column's width: one row of 4 pills plus spacing and
/// the pane margin, the widest thing in it.
const MOD_COLUMN_WIDTH: f32 = PILL_WIDTH * 4.0 + PILL_SPACING * 3.0 + PANE_MARGIN * 2.0;
const ROW_GAP: f32 = 3.0;
/// Extra room between the waveform grid and the knob grid in an Osc
/// card; `KNOB_SPACING` alone read as cramped.
const OSC_COLUMN_GAP: f32 = 10.0;
/// The AHDSR cluster's natural height (label, spacing, an `L` knob),
/// measured with a headless probe: `KnobSize::L.px()` alone undershot
/// by ~17px and `push_to_floor` turned that into the Envelope panes
/// growing taller than Osc. Held exactly by the regression probe.
const ADSR_CLUSTER_HEIGHT: f32 = 46.0;
/// Salts for the invisible measurement passes, so their widget ids never
/// collide with the real draws of the same content.
const HEIGHT_PROBE_SALT: usize = 0x9E37_79B9;
const WIDTH_PROBE_SALT: usize = 0x8542_79C1;

fn find<'a>(
    controls: &'a [effects::EffectControl],
    name: &str,
) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

/// All 8 names must resolve, in order, or `None` (nothing drawn rather
/// than a partial cluster).
fn adsr_indices(controls: &[effects::EffectControl], names: &[&str; 8]) -> Option<Vec<usize>> {
    names
        .iter()
        .map(|want| controls.iter().position(|c| &c.name == want))
        .collect()
}

/// Draws the panel's three rows and returns the real measured size (the
/// union of what was drawn, not `ui`'s available space), which
/// `measure_panel_size` uses to size the wrapper window.
pub(crate) fn draw_triadic_synth_panel(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    _track: &Arc<crate::audio::TrackHandle>,
    _test_note_held: &mut bool,
) -> egui::Vec2 {
    let c = &handle.controls;
    let salt = Arc::as_ptr(handle) as usize;

    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    // Every pane is forced to one shared height and one shared narrow
    // width, measured up front (invisible layout, zero paint) from the
    // panes that need the most room: Unison for height, an envelope
    // cluster for width.
    let pane_height = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        let (rect, ()) = styled_pane(&mut probe, 0.0, Some(MOD_COLUMN_WIDTH), |ui| {
            unison_contents(ui, c, 3, salt.wrapping_add(HEIGHT_PROBE_SALT));
        });
        rect.height()
    };
    let envelope_width = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        let (rect, ()) = styled_pane(&mut probe, 0.0, None, |ui| {
            envelope_contents(
                ui,
                handle,
                "Amp Envelope",
                &AMP_ADSR_PARAM_NAMES,
                salt.wrapping_add(WIDTH_PROBE_SALT),
            );
        });
        rect.width()
    };

    egui::ScrollArea::both()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
            ui.horizontal(|ui| {
                draw_osc_card(ui, c, 1, salt, pane_height);
                draw_mod_box(ui, c, 1, 2, salt, pane_height);
                ui.separator();
                draw_amp_envelope_box(ui, handle, salt, pane_height, envelope_width);
            });
            ui.horizontal(|ui| {
                draw_osc_card(ui, c, 2, salt, pane_height);
                draw_mod_box(ui, c, 2, 3, salt, pane_height);
                ui.separator();
                draw_filter_box(ui, c, salt, pane_height, envelope_width);
            });
            ui.horizontal(|ui| {
                draw_osc_card(ui, c, 3, salt, pane_height);
                draw_unison_box(ui, c, 3, salt, pane_height);
                ui.separator();
                draw_filter_envelope_box(ui, handle, salt, pane_height, envelope_width);
            });
        })
        .content_size
}

/// A small pad on the measured size: egui's float slack could otherwise
/// leave the window a fraction short and trigger scrollbars.
const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

/// This panel's real content size, laid out once headlessly and cached;
/// the layout depends only on which named controls exist.
pub(crate) fn measure_panel_size(
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
) -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| {
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let mut test_note_held = false;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_triadic_synth_panel(ui, handle, track, &mut test_note_held);
            });
        });
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// One oscillator's card: the 2x3 waveform-icon grid and a 2x2 grid of
/// mid-sized knobs (Lvl/Pan, Step/Fine) bottom-aligned.
fn draw_osc_card(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    osc_num: usize,
    salt: usize,
    min_height: f32,
) {
    styled_pane(ui, min_height, None, |ui| {
        ui.vertical(|ui| {
            ui.strong(format!("Osc {osc_num}"));
            ui.horizontal(|ui| {
                if let Some(wf) = find(c, &format!("Osc {osc_num} Waveform")) {
                    let current = wf.value.get().round() as u8;
                    // `Grid` defaults `min_col_width` to `interact_size.x`
                    // (~40px), which padded the 24px icon columns apart.
                    egui::Grid::new((salt, "wfgrid", osc_num))
                        .min_col_width(24.0)
                        .spacing(egui::vec2(1.0, 2.0))
                        .show(ui, |ui| {
                            for chunk in WAVEFORM_ICONS.chunks(2) {
                                for (name, val) in chunk {
                                    if super::effects_ui::waveform_icon_button(
                                        ui,
                                        *val,
                                        current == *val,
                                    )
                                    .on_hover_text(*name)
                                    .clicked()
                                    {
                                        wf.value.set(*val as f32);
                                    }
                                }
                                ui.end_row();
                            }
                        });
                }
                // Top the ambient 4px spacing up to `OSC_COLUMN_GAP`.
                ui.add_space((OSC_COLUMN_GAP - KNOB_SPACING).max(0.0));
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    // Bottom-up stacking flips add order: Step/Fine (lower)
                    // is added first, Level/Pan (upper) after.
                    ui.horizontal(|ui| {
                        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Coarse")) {
                            labeled_knob(
                                ui,
                                "Step",
                                (salt, "crs", osc_num),
                                ctrl,
                                KnobFormat::Raw {
                                    decimals: 0,
                                    suffix: " st",
                                },
                            );
                        }
                        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Fine")) {
                            labeled_knob(
                                ui,
                                "Fine",
                                (salt, "fin", osc_num),
                                ctrl,
                                KnobFormat::Raw {
                                    decimals: 0,
                                    suffix: "\u{a2}",
                                },
                            );
                        }
                    });
                    ui.horizontal(|ui| {
                        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Level")) {
                            labeled_knob(
                                ui,
                                "Lvl",
                                (salt, "lvl", osc_num),
                                ctrl,
                                percent_of_control(ctrl),
                            );
                        }
                        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Pan")) {
                            labeled_knob(
                                ui,
                                "Pan",
                                (salt, "pan", osc_num),
                                ctrl,
                                percent_of_control(ctrl),
                            );
                        }
                    });
                });
            });
        });
    });
}

/// A bottom-aligned mid-sized labeled knob for a `Layout::bottom_up`
/// `Ui`: the knob is added before its label so the label lands above
/// it. Cross-axis `Align::Center` so a varying-width label sits centered,
/// bounded via `allocate_ui_with_layout` since an unbounded centering
/// frame ballooned to the full window (see `labeled_knob_control`).
fn labeled_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    format: KnobFormat,
) {
    // The knob's diameter alone wrapped "Step"/"Fine" onto two lines;
    // 1.5x fits every label here.
    let desired = egui::vec2(KnobSize::M.px() * 1.5, ui.available_height());
    ui.allocate_ui_with_layout(
        desired,
        egui::Layout::bottom_up(egui::Align::Center),
        |ui| {
            let mut v = control.value.get();
            knob_ui(
                ui,
                egui::Id::new(salt),
                &mut v,
                control.min,
                control.max,
                KnobSize::M,
                control.default,
                format,
            );
            control.value.set(v);
            ui.label(label);
        },
    );
}

/// The "Mod `source` -> Osc `target`" box: an Off/FM/AM/RM pill row and
/// a right-aligned Amount knob, for oscillators 1 and 2. Plain ASCII
/// `->`: the arrow glyph didn't render.
fn draw_mod_box(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    source: usize,
    target: usize,
    salt: usize,
    min_height: f32,
) {
    let ty = find(c, &format!("Mod Osc {source} -> Osc {target} Type"));
    let amount = find(c, &format!("Mod Osc {source} -> Osc {target} Amount"));
    let (Some(ty), Some(amount)) = (ty, amount) else {
        return;
    };
    styled_pane(ui, min_height, Some(MOD_COLUMN_WIDTH), |ui| {
        ui.vertical(|ui| {
            ui.strong(format!("Mod -> Osc {target}"));
            pill_row(ui, ty, &MOD_TYPE_LABELS);
            // Pushed to the pane's floor, a full-size knob anchoring the bottom.
            push_to_floor(ui, KnobSize::L.px(), |ui| {
                right_aligned_knob(
                    ui,
                    "",
                    (salt, "modamt", source),
                    amount,
                    KnobSize::L,
                    percent_of_control(amount),
                );
            });
        });
    });
}

/// Osc 3's Unison (Voices/Detune/Width), the only place unison is
/// user-adjustable; same fixed-width column as `draw_mod_box`.
fn draw_unison_box(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    osc_num: usize,
    salt: usize,
    min_height: f32,
) {
    styled_pane(ui, min_height, Some(MOD_COLUMN_WIDTH), |ui| {
        unison_contents(ui, c, osc_num, salt)
    });
}

/// Split out so the height probe measures this exact content, the
/// panel's tallest pane.
fn unison_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], osc_num: usize, salt: usize) {
    ui.vertical(|ui| {
        ui.strong("Unison");
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Voices")) {
            right_aligned_knob(
                ui,
                "Voices",
                (salt, "univ", osc_num),
                ctrl,
                KnobSize::M,
                KnobFormat::Raw {
                    decimals: 0,
                    suffix: "",
                },
            );
        }
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Detune")) {
            right_aligned_knob(
                ui,
                "Detune",
                (salt, "unid", osc_num),
                ctrl,
                KnobSize::M,
                KnobFormat::Raw {
                    decimals: 0,
                    suffix: "\u{a2}",
                },
            );
        }
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Width")) {
            right_aligned_knob(
                ui,
                "Width",
                (salt, "uniw", osc_num),
                ctrl,
                KnobSize::M,
                percent_of_control(ctrl),
            );
        }
    });
}

fn draw_amp_envelope_box(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    salt: usize,
    min_height: f32,
    fixed_width: f32,
) {
    styled_pane(ui, min_height, Some(fixed_width), |ui| {
        envelope_contents(ui, handle, "Amp Envelope", &AMP_ADSR_PARAM_NAMES, salt)
    });
}

fn draw_filter_envelope_box(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    salt: usize,
    min_height: f32,
    fixed_width: f32,
) {
    styled_pane(ui, min_height, Some(fixed_width), |ui| {
        // A distinct salt from the amp envelope's: both clusters use the
        // same internal tags, and dragging one moved both.
        envelope_contents(
            ui,
            handle,
            "Filter Envelope",
            &FILTER_ADSR_PARAM_NAMES,
            salt.wrapping_add(1),
        );
    });
}

/// One AHDSR cluster's contents, shared by the real boxes and the width
/// probe.
fn envelope_contents(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    title: &str,
    names: &[&str; 8],
    salt: usize,
) {
    ui.vertical(|ui| {
        ui.strong(title);
        if let Some(indices) = adsr_indices(&handle.controls, names) {
            // Pushed to the pane's floor; the label sits above the knob, so
            // `ADSR_CLUSTER_HEIGHT`, not the knob's diameter.
            push_to_floor(ui, ADSR_CLUSTER_HEIGHT, |ui| {
                draw_adsr_knob_cluster(ui, handle, &indices, salt, AdsrLabels::Short, 1.0);
            });
        }
    });
}

/// Filter controls (title and Off/LP/HP/BP pills on one line) with the
/// LFO's Rate and 3 depth knobs tucked into the bottom.
fn draw_filter_box(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
    fixed_width: f32,
) {
    styled_pane(ui, min_height, Some(fixed_width), |ui| {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.strong("Filter:");
                if let Some(ty) = find(c, "Filter Type") {
                    pill_row(ui, ty, &FILTER_TYPE_LABELS);
                }
            });
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Filter Cutoff") {
                    labeled_knob_m(
                        ui,
                        "Cut",
                        (salt, "cut"),
                        ctrl,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: " Hz",
                        },
                    );
                }
                if let Some(ctrl) = find(c, "Filter Resonance") {
                    labeled_knob_m(ui, "Res", (salt, "res"), ctrl, percent_of_control(ctrl));
                }
                if let Some(ctrl) = find(c, "Filter Env Amount") {
                    labeled_knob_m(ui, "Env", (salt, "fenv"), ctrl, percent_of_control(ctrl));
                }
                if let Some(ctrl) = find(c, "Filter Keytrack") {
                    labeled_knob_m(ui, "Key", (salt, "fkey"), ctrl, percent_of_control(ctrl));
                }
            });
            ui.horizontal(|ui| {
                ui.label("LFO:");
                if let Some(ctrl) = find(c, "LFO Rate") {
                    bare_knob(
                        ui,
                        (salt, "lrate"),
                        ctrl,
                        KnobFormat::Raw {
                            decimals: 1,
                            suffix: " Hz",
                        },
                    );
                }
                if let Some(ctrl) = find(c, "LFO Pitch Depth") {
                    bare_knob(ui, (salt, "lpit"), ctrl, percent_of_control(ctrl));
                }
                if let Some(ctrl) = find(c, "LFO Filter Depth") {
                    bare_knob(ui, (salt, "lflt"), ctrl, percent_of_control(ctrl));
                }
                if let Some(ctrl) = find(c, "LFO Amp Depth") {
                    bare_knob(ui, (salt, "lamp"), ctrl, percent_of_control(ctrl));
                }
            });
        });
    });
}

fn labeled_knob_m(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    format: KnobFormat,
) {
    ui.vertical(|ui| {
        ui.label(label);
        let mut v = control.value.get();
        knob_ui(
            ui,
            egui::Id::new(salt),
            &mut v,
            control.min,
            control.max,
            KnobSize::M,
            control.default,
            format,
        );
        control.value.set(v);
    });
}

/// A knob with no label; the LFO row shares one "LFO:" word.
fn bare_knob(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    format: KnobFormat,
) {
    let mut v = control.value.get();
    knob_ui(
        ui,
        egui::Id::new(salt),
        &mut v,
        control.min,
        control.max,
        KnobSize::S,
        control.default,
        format,
    );
    control.value.set(v);
}

#[cfg(test)]
mod osc_card_width_regression_probe {
    use super::*;

    fn osc1_controls() -> Vec<effects::EffectControl> {
        [
            ("Osc 1 Waveform", 0.0, 5.0, 0.0),
            ("Osc 1 Coarse", -24.0, 24.0, 0.0),
            ("Osc 1 Fine", -100.0, 100.0, 0.0),
            ("Osc 1 Level", 0.0, 1.0, 1.0),
            ("Osc 1 Pan", -1.0, 1.0, 0.0),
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

    /// `widgets::width_ballooning_regression_probe` at the call site
    /// that hit it: a content-sized Osc card handed `Align::Center` an
    /// unbounded frame.
    #[test]
    fn osc_card_does_not_balloon_in_an_ultra_wide_row() {
        let controls = osc1_controls();
        let ctx = egui::Context::default();
        let mut width = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(3000.0);
                width = ui
                    .horizontal(|ui| draw_osc_card(ui, &controls, 1, 1, 0.0))
                    .response
                    .rect
                    .width();
            });
        });
        assert!(
            width < 300.0,
            "Osc card ballooned to the row's width instead of its own content: {width}px"
        );
    }

    /// Bounding the column to the knob's diameter wrapped "Step"/"Fine";
    /// a single knob+label column must render one text line high.
    #[test]
    fn step_label_does_not_wrap_onto_two_lines() {
        let controls = osc1_controls();
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(ctrl) = find(&controls, "Osc 1 Coarse") {
                    height = ui
                        .horizontal(|ui| {
                            labeled_knob(
                                ui,
                                "Step",
                                (1usize, "probe"),
                                ctrl,
                                KnobFormat::Raw {
                                    decimals: 0,
                                    suffix: " st",
                                },
                            )
                        })
                        .response
                        .rect
                        .height();
                }
            });
        });
        assert!(height < 45.0, "\"Step\" label wrapped onto a second line (knob + one text line should be well under 45px): {height}px");
    }
}

#[cfg(test)]
mod pane_height_regression_probe {
    use super::*;

    fn mod_controls() -> Vec<effects::EffectControl> {
        [
            ("Mod Osc 1 -> Osc 2 Type", 0.0, 3.0, 0.0),
            ("Mod Osc 1 -> Osc 2 Amount", 0.0, 1.0, 0.0),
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

    /// `Layout::bottom_up` wrapping a single child reports ~10px more
    /// than its budget, which made the Mod and Envelope panes taller
    /// than the Osc card; `push_to_floor` reports only used space.
    #[test]
    fn mod_box_height_never_exceeds_its_target_min_height() {
        let controls = mod_controls();
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let target_min_height = 97.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_height(400.0);
                height = ui
                    .horizontal(|ui| draw_mod_box(ui, &controls, 1, 2, 1, target_min_height))
                    .response
                    .rect
                    .height();
            });
        });
        assert!(height <= target_min_height, "Mod box grew to {height}px, taller than its {target_min_height}px target (an Osc card's own height)");
    }
}

#[cfg(test)]
mod envelope_height_regression_probe {
    use super::*;

    fn amp_env_controls() -> Vec<effects::EffectControl> {
        AMP_ADSR_PARAM_NAMES
            .iter()
            .map(|name| {
                effects::EffectControl::new(
                    name.to_string(),
                    Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
                    0.0,
                    1.0,
                    0.0,
                )
            })
            .collect()
    }

    fn synthetic_handle(controls: Vec<effects::EffectControl>) -> Arc<ClapInstrumentHandle> {
        Arc::new(ClapInstrumentHandle {
            plugin_path: std::path::PathBuf::new(),
            plugin_id: "probe".to_string(),
            display_name: "probe".to_string(),
            controls,
            sample_path: std::sync::Mutex::new(None),
        })
    }

    /// `push_to_floor`'s `content_height` for the Envelope panes was the
    /// knob's 28px, but the cluster stacks its label above and needs
    /// `ADSR_CLUSTER_HEIGHT`, measured here.
    #[test]
    fn amp_envelope_box_height_never_exceeds_its_target_min_height() {
        let handle = synthetic_handle(amp_env_controls());
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let target_min_height = 97.0_f32;
        let target_width = 160.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_height(400.0);
                height = ui
                    .horizontal(|ui| {
                        draw_amp_envelope_box(ui, &handle, 1, target_min_height, target_width)
                    })
                    .response
                    .rect
                    .height();
            });
        });
        assert!(height <= target_min_height, "Amp Envelope box grew to {height}px, taller than its {target_min_height}px target (an Osc card's own height)");
    }
}
