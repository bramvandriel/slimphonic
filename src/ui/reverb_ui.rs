//! Slimphony Reverb's own dedicated editor panel — reached via
//! `effects_ui::draw_effect_editor_window`'s plugin-id dispatch, the
//! same pattern `delay_ui`/`parametric_eq_ui` already use for their own
//! bundled plugins. All 12 params live at a fixed name (`plugins/
//! slimphony_reverb/src/lib.rs`'s own `PARAM_*` constants set each
//! one's `clap.params` name), looked up by name here rather than a
//! positional index, same reasoning `delay_ui.rs`'s own doc comment
//! gives for its own small param count.
//!
//! Layout groups the 12 params the same way the plugin's own module
//! order does (see that file's own doc comment): Space (Predelay,
//! Size, Decay, Distance) -> Diffusion (Diffusion, Width) ->
//! Modulation (Mod Rate, Mod Depth) -> Damping (HF/LF Damping, plus a
//! small decay-vs-frequency graph visualizing what those two knobs
//! actually do) -> Output (Shimmer, Mix), left to right then top to
//! bottom.
//!
//! Visual language and layout conventions reused wholesale from
//! `delay_ui.rs`, per `plans/J.StyleGuideAndTips.md`'s own "reuse
//! before building" section — `widgets::styled_pane`'s gradient box and
//! `widgets::labeled_knob_control_sized` for every knob (self-bounding,
//! so no `widgets::right_aligned_knob`-class unbounded-width risk — see
//! that style guide's section 1). Unlike `delay_ui.rs`, no pane here
//! needs to force another pane's width/height (no column-alignment ask
//! for this plugin), so every pane stays plain content-sized — no
//! in-frame measurement probes, and therefore no `PROBE_SALT`-style
//! salting needed either (`measure_panel_size` below runs its own probe
//! in a fully separate headless `egui::Context`, which can't collide
//! with the real draw pass's own widget ids regardless). The window's
//! own real-layout sizing still applies `2.0 * effects_ui::CENTRAL_
//! PANEL_MARGIN` on top of the measured result (that style guide's
//! section 5, item 5 — a mistake made once already for both TriadicSynth's
//! and Delay's own windows, applied correctly here from the start).
//!
//! The decay-vs-frequency graph's own formula (`decay_time_at_freq`)
//! and the damping-shelf constants it depends on (`HF_DAMPING_FREQ_HZ`/
//! `LF_DAMPING_FREQ_HZ`/`MAX_DAMPING_CUT_DB`) are a deliberate, verbatim
//! mirror of `plugins/slimphony_reverb/src/dsp.rs`'s own copies — a
//! CLAP plugin builds as a `cdylib`, not an `rlib`, so this file can't
//! literally import them; kept identical by convention instead, the
//! same "mirrors, but deliberately doesn't import" pattern `delay_ui.rs`'s
//! own `DIVISION_LABELS` already established. Never change the DSP
//! crate's own formula/constants without updating this file's copies to
//! match.

use std::sync::Arc;

use eframe::egui;

use super::widgets::{labeled_knob_control_sized, styled_pane, KnobFormat, KnobSize};
use crate::effects;

const ROW_GAP: f32 = 3.0;

/// `labeled_knob_control_sized`'s own `width_factor` for every knob in
/// this panel except the final Mix knob — one shared value across
/// several different-length labels ("Predelay"/"Distance"/"HF Damping"/
/// "Mod Depth"/...), the same "one factor covers a whole group of
/// comparable-length labels" choice `delay_ui::CHARACTER_KNOB_WIDTH_
/// FACTOR` already made for its own Character pane (Drive/Diffusion/Mod
/// Rate/Mod Depth, at `KnobSize::M`) — reused here rather than measured
/// fresh per label, since every label in this panel falls in the same
/// "one or two short words" length class that factor already covers.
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

/// Split out from `draw_panel` so `measure_panel_size` can lay this out
/// against a synthetic, real-`EffectSlot`-free control set (`probe_
/// controls`), same reasoning as `delay_ui::draw_panel_contents`'s own
/// doc comment.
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
            ui.strong("Space");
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
            ui.strong("Diffusion");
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
            ui.strong("Modulation");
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

/// HF/LF Damping knobs, plus the decay-vs-frequency graph visualizing
/// what they actually do to the tail — see this module's own doc
/// comment for why the graph's own formula is a verbatim, deliberately-
/// not-imported mirror of the plugin's own `dsp::decay_time_at_freq`.
fn draw_damping_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Damping");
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
            ui.strong("Output");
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

// ============================================================
// Decay-vs-frequency graph — see this module's own top-of-file doc
// comment for why every constant/function below is a verbatim mirror
// of `plugins/slimphony_reverb/src/dsp.rs`'s own copies rather than an
// import.
// ============================================================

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

/// Fixed on-screen size for the decay-vs-frequency graph — small enough
/// to sit comfortably under two knobs in one pane, big enough that the
/// curve's own shape (where HF/LF damping bends it down relative to the
/// flat base RT60) is actually readable.
const GRAPH_SIZE: egui::Vec2 = egui::vec2(160.0, 64.0);
const GRAPH_CURVE_SAMPLES: usize = 64;

fn draw_decay_graph(ui: &mut egui::Ui, hf_damping: f32, lf_damping: f32, rt60_seconds: f32) {
    let (rect, _response) = ui.allocate_exact_size(GRAPH_SIZE, egui::Sense::hover());
    let visuals = ui.visuals().clone();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);

    // The y-axis scales to the current Decay setting (not a fixed
    // 0..30s) so the curve's own shape stays legible whether Decay is
    // dialed to 0.3s or 20s — a fixed full-range axis would flatten a
    // short decay's own curve down to a sliver near the bottom.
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

// ============================================================
// Window sizing — see this module's own top-of-file doc comment for
// why `2.0 * effects_ui::CENTRAL_PANEL_MARGIN` must be added back onto
// this at the `effects_ui.rs` call site.
// ============================================================

/// One of each param this panel actually looks up by name, with the
/// same ranges/defaults the real plugin (`plugins/slimphony_reverb/src/
/// lib.rs`) reports — enough for every pane function to find what it's
/// looking for. Used both as `measure_panel_size`'s own stand-in for a
/// real `EffectSlot` and as the test module's own fixture, same dual
/// role `delay_ui::probe_controls` plays.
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

/// This panel's real content size — see `delay_ui::measure_panel_size`'s
/// own doc comment for the full reasoning (headless-probed once against
/// `probe_controls`, cached, `+4px` safety margin). `effects_ui.rs`'s
/// own `is_reverb` branch must still add `2.0 * CENTRAL_PANEL_MARGIN` on
/// top of this result — see this module's own top-of-file doc comment.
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

    /// Same regression class `delay_ui.rs`'s own `no_pane_balloons_in_
    /// an_ultra_wide_row` guards against — every pane here uses
    /// `labeled_knob_control_sized`, which self-bounds regardless of
    /// how wide a row it's placed in (see `plans/J.StyleGuideAndTips.md`
    /// section 1), so none of them should ever report back anywhere
    /// close to the 3000px row they're placed in for this test.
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
        // Mirrors `plugins/slimphony_reverb/src/dsp.rs`'s own identical
        // test — confirms this file's deliberately-duplicated copy of
        // the formula hasn't drifted from the plugin's own.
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
