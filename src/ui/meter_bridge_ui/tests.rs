use super::*;
use crate::effects::{SpectrumTap, TapLayout};
use crate::meter_bridge::Resolution;

const RATE: u32 = 48_000;
const SONG: egui::Color32 = egui::Color32::from_rgb(10, 200, 30);
const REFERENCE: egui::Color32 = egui::Color32::from_rgb(220, 40, 160);

/// A Bridge slot and its pair tap.
fn bridge_slot() -> (Arc<effects::EffectSlot>, Arc<SpectrumTap>) {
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
    (slot, tap)
}

/// One second of a 1 kHz tone on the song and, when `reference`, half as loud on the second
/// input, drained with the panel marked as shown.
fn fed_slot(reference: bool) -> Arc<effects::EffectSlot> {
    let (slot, tap) = bridge_slot();
    let tone = |amp: f32| -> Vec<f32> {
        (0..RATE as usize)
            .flat_map(|i| {
                let v = amp * (std::f32::consts::TAU * 1000.0 * i as f32 / RATE as f32).sin();
                [v, v]
            })
            .collect()
    };
    let main = tone(0.5);
    let second = tone(0.25);
    for (chunk, side) in main.chunks(1024).zip(second.chunks(1024)) {
        tap.capture_pre(chunk, 2);
        tap.capture_sidechain(reference.then_some(side), chunk.len() / 2, 2);
        tap.push_post(chunk, 2);
        let bridge = slot.bridge.as_ref().unwrap();
        bridge.mark_viewed(RATE);
        bridge.drain(&tap);
    }
    slot
}

fn view_of(slot: &effects::EffectSlot, reference: bool, mode: TonalMode) -> MeterBridgeView {
    let look = reference.then(|| ReferenceLook {
        name: "Master ref".into(),
        colour: REFERENCE,
    });
    meter_bridge_view(slot, mode, SONG, look).expect("a Bridge")
}

/// The solid colours of every polyline drawn.
fn curve_colours(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Color32> {
    let mut colours = Vec::new();
    for s in shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Path(p) = shape {
                if let egui::epaint::ColorMode::Solid(c) = p.stroke.color {
                    colours.push(c);
                }
            }
        });
    }
    colours
}

fn draw(view: &MeterBridgeView) -> (Option<MeterBridgeAction>, Vec<egui::Color32>) {
    let ctx = crate::fonts::context();
    let mut action = None;
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            action = draw_meter_bridge(ui, view);
        });
    });
    (action, curve_colours(&out.shapes))
}

#[test]
fn the_song_is_drawn_in_the_selection_colour_and_the_reference_in_its_track_colour() {
    let slot = fed_slot(true);
    let view = view_of(&slot, true, TonalMode::default());
    assert!(view.tonal.is_some());
    let (_, colours) = draw(&view);
    assert!(colours.contains(&SONG), "{colours:?}");
    assert!(colours.contains(&REFERENCE), "{colours:?}");
    // The song is drawn last, on top.
    let last = |c| colours.iter().rposition(|x| *x == c).unwrap();
    assert!(last(SONG) > last(REFERENCE));
}

#[test]
fn no_second_input_draws_one_curve() {
    let slot = fed_slot(false);
    let view = view_of(
        &slot,
        false,
        TonalMode {
            difference: true,
            ..Default::default()
        },
    );
    let (_, colours) = draw(&view);
    assert_eq!(
        colours.iter().filter(|c| **c == SONG).count(),
        1,
        "{colours:?}"
    );
    assert!(!colours.contains(&REFERENCE));
    // Difference needs a reference: asked without one, the song's own curve still shows.
    let with_reference = view_of(
        &fed_slot(true),
        true,
        TonalMode {
            difference: true,
            ..Default::default()
        },
    );
    let (_, colours) = draw(&with_reference);
    assert!(
        !colours.contains(&SONG) && !colours.contains(&REFERENCE),
        "{colours:?}"
    );
}

#[test]
fn a_reset_action_clears_the_view_and_the_view_has_the_resolutions_bands() {
    let slot = fed_slot(true);
    let view = view_of(&slot, true, TonalMode::default());
    assert!(view
        .tonal
        .as_ref()
        .is_some_and(|c| c.song.len() == Resolution::Coarse.bands()));
    apply_meter_bridge_action(&slot, MeterBridgeAction::Reset);
    assert!(meter_bridge_view(&slot, TonalMode::default(), SONG, None)
        .unwrap()
        .tonal
        .is_none());
}

#[test]
fn a_slot_that_is_no_bridge_has_no_view() {
    let slot = crate::ui::panel_probe::probe_effect_slot("Fx", Vec::new());
    assert!(meter_bridge_view(&slot, TonalMode::default(), SONG, None).is_none());
}
