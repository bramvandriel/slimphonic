use super::*;
use crate::effects::{SpectrumTap, TapLayout};

/// A Bridge slot whose pair tap was fed 300 frames: main at 0.5, the second input at 0.25.
fn fed_slot() -> Arc<effects::EffectSlot> {
    let tap = SpectrumTap::new(TapLayout::StereoPair);
    let source = crate::plugin_source::PluginSource::clap(
        std::path::Path::new(""),
        crate::BUNDLED_METER_BRIDGE_ID,
    );
    let slot = effects::EffectSlot::new(
        "Slim Meter Bridge".to_string(),
        source,
        Vec::new(),
        Box::new(effects::NoopEffect),
        Some(tap.clone()),
    );
    let (main, second) = (vec![0.5f32; 600], vec![0.25f32; 600]);
    tap.capture_pre(&main, 2);
    tap.capture_sidechain(Some(&second), 300, 2);
    tap.push_post(&main, 2);
    slot.bridge.as_ref().unwrap().drain(&tap);
    slot
}

#[test]
fn the_panel_shell_reads_both_peaks() {
    let slot = fed_slot();
    let view = meter_bridge_view(&slot).expect("a Bridge");
    let (song, reference) = (view.song_peak_db.unwrap(), view.reference_peak_db.unwrap());
    assert!((song - -6.02).abs() < 0.01, "song {song}");
    assert!((reference - -12.04).abs() < 0.01, "reference {reference}");

    // Drawn, the readings are on the panel; Reset is the one action and clears them.
    let ctx = crate::fonts::context();
    let mut action = None;
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            action = draw_meter_bridge(ui, &view);
        });
    });
    let mut texts = Vec::new();
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                texts.push(t.galley.text().to_string());
            }
        });
    }
    assert!(
        texts.contains(&"Song peak -6.0 dBFS".to_string()),
        "{texts:?}"
    );
    assert!(
        texts.contains(&"Reference peak -12.0 dBFS".to_string()),
        "{texts:?}"
    );
    assert_eq!(action, None);
    apply_meter_bridge_action(&slot, MeterBridgeAction::Reset);
    let cleared = meter_bridge_view(&slot).unwrap();
    assert_eq!(
        (cleared.song_peak_db, cleared.reference_peak_db),
        (None, None)
    );
}

#[test]
fn a_slot_that_is_no_bridge_has_no_view() {
    let slot = crate::ui::panel_probe::probe_effect_slot("Fx", Vec::new());
    assert!(meter_bridge_view(&slot).is_none());
}
