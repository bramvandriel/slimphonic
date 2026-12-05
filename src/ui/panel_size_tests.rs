//! Pins every bundled panel's measured size (the window's content size, safety margin
//! included), so the margin's one home cannot move a panel.

use super::*;

/// Every panel that measures itself from a parameterless call, by name.
fn measured() -> Vec<(&'static str, egui::Vec2)> {
    vec![
        ("arpeggiatore", arpeggiatore_ui::measure_panel_size()),
        ("chorus", chorus_ui::measure_panel_size()),
        ("compressor", compressor_ui::measure_panel_size()),
        ("delay", delay_ui::measure_panel_size()),
        ("drumkit", drumkit_ui::measure_panel_size()),
        ("gate", gate_ui::measure_panel_size()),
        ("limiter", limiter_ui::measure_panel_size()),
        ("meter-bridge", meter_bridge_ui::measure_panel_size()),
        ("piano", piano_ui::measure_panel_size()),
        ("reverb", reverb_ui::measure_panel_size()),
        ("sampler", sampler_ui::measure_panel_size()),
        ("saturation", saturation_ui::measure_panel_size()),
        ("stereo-imager", stereo_imager_ui::measure_panel_size()),
        (
            "transient-shaper",
            transient_shaper_ui::measure_panel_size(),
        ),
        ("wummsgeber", wummsgeber_ui::measure_panel_size()),
        ("zuiver", zuiver_ui::measure_panel_size()),
        (
            "eq-height",
            egui::vec2(0.0, parametric_eq_ui::measure_panel_height()),
        ),
        (
            "schrittmacher-window",
            generator_ui::measured_window_size(crate::midi_generator::GeneratorKind::Schrittmacher),
        ),
        ("lfo-window", lfo_macher_ui::measured_window_size()),
    ]
}

#[test]
fn every_bundled_panel_measures_the_size_it_always_did() {
    // Recorded at the default display scale before the safety margin moved into `PerScale`.
    let pinned: &[(&str, f32, f32)] = &[
        ("arpeggiatore", 265.0, 291.0),
        ("chorus", 430.84375, 154.0),
        ("compressor", 502.0, 238.0),
        ("delay", 579.90625, 130.0),
        ("drumkit", 584.375, 295.40625),
        ("gate", 647.53125, 238.0),
        ("limiter", 495.75, 257.0),
        ("meter-bridge", 640.0, 456.0),
        ("piano", 451.0, 126.0),
        ("reverb", 385.0, 184.0),
        ("sampler", 786.0, 484.125),
        ("saturation", 358.0, 319.0),
        ("stereo-imager", 870.9375, 208.0),
        ("transient-shaper", 456.0, 249.0),
        ("wummsgeber", 623.0, 293.0),
        ("zuiver", 468.75, 185.0),
        ("eq-height", 0.0, 465.0),
        ("schrittmacher-window", 722.5, 379.125),
        ("lfo-window", 792.09375, 409.125),
    ];
    let got = measured();
    assert_eq!(got.len(), pinned.len());
    for ((name, size), (pin, x, y)) in got.iter().zip(pinned) {
        assert_eq!(name, pin);
        assert_eq!((size.x, size.y), (*x, *y), "{name}");
    }
}
