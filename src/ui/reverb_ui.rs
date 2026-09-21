//! The Reverb's dedicated editor panel. Params are looked up by name and
//! grouped in the plugin's module order: Space, Diffusion, Modulation,
//! Damping (with a decay-vs-frequency graph), Output. Same conventions
//! as `delay_ui`, but no pane forces another's size, so no in-frame
//! probes. The graph's formula and damping constants are a verbatim
//! mirror of `plugins/slimphonic_reverb/src/dsp.rs` (a cdylib can't be
//! imported); change both together.

use std::sync::Arc;

use eframe::egui;

use super::widgets::{labeled_knob_control_sized, pane_title, styled_pane, KnobFormat, KnobSize};
use crate::effects;

const ROW_GAP: f32 = 3.0;

/// One shared `width_factor` for every knob except Mix; every label here
/// is one or two short words.
const KNOB_WIDTH_FACTOR: f32 = 3.8;

fn find<'a>(
    controls: &'a [effects::EffectControl],
    name: &str,
) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

fn percent_format() -> KnobFormat {
    KnobFormat::Raw {
        decimals: 0,
        suffix: "%",
    }
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    draw_panel_contents(ui, c, salt)
}

/// Split out so `measure_panel_size` can lay it out against
/// `probe_controls`.
fn draw_panel_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> egui::Vec2 {
    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
    egui::ScrollArea::both()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
            ui.horizontal(|ui| {
                draw_space_pane(ui, c, salt);
                draw_diffusion_pane(ui, c, salt);
                draw_modulation_pane(ui, c, salt);
            });
            ui.horizontal(|ui| {
                draw_damping_pane(ui, c, salt);
                draw_output_pane(ui, c, salt);
            });
        })
        .content_size
}

fn draw_space_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Space");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Predelay") {
                    labeled_knob_control_sized(
                        ui,
                        "Predelay",
                        (salt, "predelay"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: " ms",
                        },
                        KNOB_WIDTH_FACTOR,
                    );
                }
                if let Some(ctrl) = find(c, "Size") {
                    labeled_knob_control_sized(
                        ui,
                        "Size",
                        (salt, "size"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "",
                        },
                        KNOB_WIDTH_FACTOR,
                    );
                }
                if let Some(ctrl) = find(c, "Decay") {
                    labeled_knob_control_sized(
                        ui,
                        "Decay",
                        (salt, "decay"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 1,
                            suffix: " s",
                        },
                        KNOB_WIDTH_FACTOR,
                    );
                }
                if let Some(ctrl) = find(c, "Distance") {
                    labeled_knob_control_sized(
                        ui,
                        "Distance",
                        (salt, "distance"),
                        ctrl,
                        KnobSize::M,
                        percent_format(),
                        KNOB_WIDTH_FACTOR,
                    );
                }
            });
        });
    });
}

fn draw_diffusion_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Diffusion");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Diffusion") {
                    labeled_knob_control_sized(
                        ui,
                        "Diffusion",
                        (salt, "diffusion"),
                        ctrl,
                        KnobSize::M,
                        percent_format(),
                        KNOB_WIDTH_FACTOR,
                    );
                }
                if let Some(ctrl) = find(c, "Width") {
                    labeled_knob_control_sized(
                        ui,
                        "Width",
                        (salt, "width"),
                        ctrl,
                        KnobSize::M,
                        percent_format(),
                        KNOB_WIDTH_FACTOR,
                    );
                }
            });
        });
    });
}

fn draw_modulation_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Modulation");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Mod Rate") {
                    labeled_knob_control_sized(
                        ui,
                        "Mod Rate",
                        (salt, "modrate"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 2,
                            suffix: " Hz",
                        },
                        KNOB_WIDTH_FACTOR,
                    );
                }
                if let Some(ctrl) = find(c, "Mod Depth") {
                    labeled_knob_control_sized(
                        ui,
                        "Mod Depth",
                        (salt, "moddepth"),
                        ctrl,
                        KnobSize::M,
                        percent_format(),
                        KNOB_WIDTH_FACTOR,
                    );
                }
            });
        });
    });
}

/// HF/LF Damping knobs plus the decay-vs-frequency graph (a mirror of
/// the plugin's `dsp::decay_time_at_freq`).
fn draw_damping_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Damping");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "HF Damping") {
                    labeled_knob_control_sized(
                        ui,
                        "HF Damping",
                        (salt, "hfdamp"),
                        ctrl,
                        KnobSize::M,
                        percent_format(),
                        KNOB_WIDTH_FACTOR,
                    );
                }
                if let Some(ctrl) = find(c, "LF Damping") {
                    labeled_knob_control_sized(
                        ui,
                        "LF Damping",
                        (salt, "lfdamp"),
                        ctrl,
                        KnobSize::M,
                        percent_format(),
                        KNOB_WIDTH_FACTOR,
                    );
                }
            });
            let hf = find(c, "HF Damping")
                .map(|c| c.value.get() / 100.0)
                .unwrap_or(0.0);
            let lf = find(c, "LF Damping")
                .map(|c| c.value.get() / 100.0)
                .unwrap_or(0.0);
            let rt60 = find(c, "Decay").map(|c| c.value.get()).unwrap_or(2.5);
            draw_decay_graph(ui, hf, lf, rt60);
        });
    });
}

fn draw_output_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Output");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Shimmer") {
                    labeled_knob_control_sized(
                        ui,
                        "Shimmer",
                        (salt, "shimmer"),
                        ctrl,
                        KnobSize::M,
                        percent_format(),
                        KNOB_WIDTH_FACTOR,
                    );
                }
                if let Some(ctrl) = find(c, "Mix") {
                    labeled_knob_control_sized(
                        ui,
                        "Mix",
                        (salt, "mix"),
                        ctrl,
                        KnobSize::L,
                        percent_format(),
                        1.0,
                    );
                }
            });
        });
    });
}

// Decay-vs-frequency graph: verbatim mirrors of the plugin's dsp.rs.

const HF_DAMPING_FREQ_HZ: f32 = 4_500.0;
const LF_DAMPING_FREQ_HZ: f32 = 180.0;
const MAX_DAMPING_CUT_DB: f32 = -22.0;
/// Mirrors `dsp::BASE_DELAY_MS`'s own average — see `decay_time_at_freq`'s
/// doc comment for why this matters to the formula.
const AVG_TANK_DELAY_MS: f32 = (23.0 + 29.0 + 31.0 + 37.0 + 41.0 + 43.0 + 47.0 + 53.0) / 8.0;
const GRAPH_SAMPLE_RATE_REF: f32 = 48_000.0;
const GRAPH_FREQ_MIN_HZ: f32 = 20.0;
const GRAPH_FREQ_MAX_HZ: f32 = 20_000.0;

fn damping_gain_db(amount: f32) -> f32 {
    amount.clamp(0.0, 1.0) * MAX_DAMPING_CUT_DB
}

/// Verbatim mirror of `dsp::decay_time_at_freq` — see that function's
/// own doc comment for the full derivation.
fn decay_time_at_freq(
    freq_hz: f32,
    rt60_seconds: f32,
    hf_damping: f32,
    lf_damping: f32,
    sample_rate: f32,
) -> f32 {
    let avg_delay_seconds = AVG_TANK_DELAY_MS / 1000.0;
    let hf_coeffs = biquad::BiquadCoeffs::from_params(
        &biquad::FilterParams {
            kind: biquad::FilterKind::HighShelf,
            freq_hz: HF_DAMPING_FREQ_HZ,
            gain_db: damping_gain_db(hf_damping),
            q: std::f32::consts::FRAC_1_SQRT_2,
        },
        sample_rate,
    );
    let lf_coeffs = biquad::BiquadCoeffs::from_params(
        &biquad::FilterParams {
            kind: biquad::FilterKind::LowShelf,
            freq_hz: LF_DAMPING_FREQ_HZ,
            gain_db: damping_gain_db(lf_damping),
            q: std::f32::consts::FRAC_1_SQRT_2,
        },
        sample_rate,
    );
    let shelf_db = hf_coeffs.magnitude_response_db(freq_hz, sample_rate)
        + lf_coeffs.magnitude_response_db(freq_hz, sample_rate);
    let base_db_per_sec = 60.0 / rt60_seconds.max(0.01);
    let extra_db_per_sec = (-shelf_db).max(0.0) / avg_delay_seconds;
    60.0 / (base_db_per_sec + extra_db_per_sec)
}

/// The graph's fixed size: fits under two knobs, curve still readable.
const GRAPH_SIZE: egui::Vec2 = egui::vec2(160.0, 64.0);
const GRAPH_CURVE_SAMPLES: usize = 64;

fn draw_decay_graph(ui: &mut egui::Ui, hf_damping: f32, lf_damping: f32, rt60_seconds: f32) {
    let (rect, _response) = ui.allocate_exact_size(GRAPH_SIZE, egui::Sense::hover());
    let visuals = ui.visuals().clone();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);

    // The y-axis scales to the current Decay so a short decay isn't a
    // sliver at the bottom.
    let max_decay = (rt60_seconds * 1.3).max(1.0);
    let log_min = GRAPH_FREQ_MIN_HZ.log10();
    let log_max = GRAPH_FREQ_MAX_HZ.log10();
    let points: Vec<egui::Pos2> = (0..GRAPH_CURVE_SAMPLES)
        .map(|i| {
            let t = i as f32 / (GRAPH_CURVE_SAMPLES - 1) as f32;
            let freq = 10f32.powf(log_min + t * (log_max - log_min));
            let decay = decay_time_at_freq(
                freq,
                rt60_seconds,
                hf_damping,
                lf_damping,
                GRAPH_SAMPLE_RATE_REF,
            )
            .clamp(0.0, max_decay);
            let x = rect.left() + t * rect.width();
            let y = rect.bottom() - (decay / max_decay) * rect.height();
            egui::pos2(x, y)
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(1.5_f32, visuals.selection.bg_fill),
    ));
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
    );
}

// Window sizing; `effects_ui.rs` adds `2.0 * CENTRAL_PANEL_MARGIN`.

/// One control per name this panel looks up, with the plugin's ranges;
/// the fixture for `measure_panel_size` and the tests.
fn probe_controls() -> Vec<effects::EffectControl> {
    [
        ("Predelay", 0.0, 200.0, 20.0),
        ("Size", 0.3, 3.0, 1.0),
        ("Decay", 0.2, 30.0, 2.5),
        ("Distance", 0.0, 100.0, 20.0),
        ("Diffusion", 0.0, 100.0, 65.0),
        ("Width", 0.0, 100.0, 100.0),
        ("Mod Rate", 0.02, 2.0, 0.35),
        ("Mod Depth", 0.0, 100.0, 30.0),
        ("HF Damping", 0.0, 100.0, 40.0),
        ("LF Damping", 0.0, 100.0, 15.0),
        ("Shimmer", 0.0, 100.0, 0.0),
        ("Mix", 0.0, 100.0, 30.0),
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

const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

/// This panel's real content size, headless-probed once and cached
/// (`+4px` margin); the caller adds `2.0 * CENTRAL_PANEL_MARGIN`.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| {
        let controls = probe_controls();
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_panel_contents(ui, &controls, 1);
            });
        });
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type PaneFn = fn(&mut egui::Ui, &[effects::EffectControl], usize);

    fn width_in_ultra_wide_row(draw: impl FnOnce(&mut egui::Ui)) -> f32 {
        let ctx = egui::Context::default();
        let mut width = 0.0_f32;
        let mut draw = Some(draw);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(3000.0);
                if let Some(draw) = draw.take() {
                    width = ui.horizontal(draw).response.rect.width();
                }
            });
        });
        width
    }

    /// Every pane self-bounds: none reports anywhere near a 3000px row.
    #[test]
    fn no_pane_balloons_in_an_ultra_wide_row() {
        let controls = probe_controls();
        let panes: [(&str, PaneFn); 5] = [
            ("Space", draw_space_pane),
            ("Diffusion", draw_diffusion_pane),
            ("Modulation", draw_modulation_pane),
            ("Damping", draw_damping_pane),
            ("Output", draw_output_pane),
        ];
        for (name, draw) in panes {
            let width = width_in_ultra_wide_row(|ui| {
                draw(ui, &controls, 1);
            });
            assert!(width < 400.0, "{name} pane ballooned to {width}px in an ultra-wide row instead of sizing to its own content");
        }
    }

    #[test]
    fn zero_damping_matches_the_base_rt60_everywhere() {
        // Mirrors the plugin's own test, so the copied formula can't drift.
        let rt60 = 3.3;
        for freq in [60.0, 500.0, 2_000.0, 10_000.0] {
            let d = decay_time_at_freq(freq, rt60, 0.0, 0.0, 48_000.0);
            assert!((d - rt60).abs() < 0.05, "with no damping, decay time at {freq}Hz should equal the base RT60 ({rt60}s), got {d}s");
        }
    }

    #[test]
    fn hf_damping_makes_high_frequencies_decay_faster_than_low() {
        let rt60 = 2.0;
        let low = decay_time_at_freq(200.0, rt60, 0.8, 0.0, 48_000.0);
        let high = decay_time_at_freq(8_000.0, rt60, 0.8, 0.0, 48_000.0);
        assert!(
            high < low,
            "with HF damping applied, 8kHz should decay faster than 200Hz: high={high} low={low}"
        );
    }

    #[test]
    fn measure_panel_size_reports_a_sane_nonzero_size() {
        let size = measure_panel_size();
        assert!(
            size.x > 100.0 && size.x < 1200.0,
            "expected a sane measured width, got {}",
            size.x
        );
        assert!(
            size.y > 50.0 && size.y < 800.0,
            "expected a sane measured height, got {}",
            size.y
        );
    }
}
