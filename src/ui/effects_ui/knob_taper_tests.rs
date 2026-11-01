use super::*;
use crate::taper::Taper;

fn controls(names: &[&str]) -> Vec<effects::EffectControl> {
    names
        .iter()
        .map(|name| {
            effects::EffectControl::new(
                name.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
                1.0,
                1000.0,
                1.0,
            )
        })
        .collect()
}

fn seeded(plugin_id: Option<&str>, is_instrument: bool, names: &[&str]) -> Vec<Taper> {
    let controls = controls(names);
    seed_control_tapers(plugin_id, is_instrument, &controls);
    controls.iter().map(|c| c.range.taper()).collect()
}

#[test]
fn bundled_frequency_knobs_seed_a_log_taper() {
    assert_eq!(
        seeded(
            Some(crate::BUNDLED_COMPRESSOR_ID),
            false,
            &["Threshold", "Attack", "Release"]
        ),
        [Taper::Linear, Taper::Log, Taper::Log]
    );
    assert_eq!(
        seeded(Some(crate::BUNDLED_DELAY_ID), false, &["Low Cut", "Mix"]),
        [Taper::Log, Taper::Linear]
    );
    // The EQ by position: band 1's Type, Freq, Gain, Q.
    assert_eq!(
        seeded(
            Some(crate::BUNDLED_PARAMETRIC_EQ_ID),
            false,
            &["a", "b", "c", "d"]
        ),
        [Taper::Linear, Taper::Log, Taper::Linear, Taper::Log]
    );
    assert_eq!(
        seeded(
            Some(crate::BUNDLED_TRIADIC_SYNTH_ID),
            true,
            &["Filter Cutoff", "Filter Fade In Time", "Filter Resonance"]
        ),
        [Taper::Log, Taper::AdsrTime, Taper::Linear]
    );
}

/// Luthier's formats come from its pane layout, including another
/// string's (a signed offset from the main row, so linear) and a
/// sympathetic string's copy of a knob.
#[test]
fn luthier_knobs_take_their_layout_format() {
    assert_eq!(
        seeded(
            Some(crate::BUNDLED_LUTHIER_ID),
            true,
            &["Damping", "String 2 damping", "Sym 3 damping", "Unknown"]
        ),
        [Taper::Log, Taper::Linear, Taper::Log, Taper::Linear]
    );
    // The Cabinet and Rattles panes (phase 4 unit 7), any rattle slot.
    assert_eq!(
        seeded(
            Some(crate::BUNDLED_LUTHIER_ID),
            true,
            &[
                "Size",
                "Hole size",
                "Rattle 4 weight",
                "Rattle 1 tone",
                "Strain"
            ]
        ),
        [
            Taper::Log,
            Taper::Log,
            Taper::Log,
            Taper::Log,
            Taper::Linear
        ]
    );
}

/// Any instrument with the full ADSR set gets the cluster's time
/// curve (the generic panel draws it for a third-party plugin too);
/// an effect with the same names, drawn as sliders, stays linear.
#[test]
fn the_adsr_cluster_tapers_its_time_knobs_on_any_instrument() {
    let want = [
        Taper::AdsrTime,
        Taper::Linear,
        Taper::AdsrTime,
        Taper::AdsrTime,
        Taper::Linear,
        Taper::Linear,
        Taper::AdsrTime,
        Taper::Linear,
    ];
    assert_eq!(
        seeded(None, true, &super::super::widgets::ADSR_PARAM_NAMES),
        [Taper::Linear; 8],
        "the generic panel draws no cluster, so a non-bundled synth gets no cluster tapers"
    );
    assert_eq!(
        seeded(
            Some(crate::BUNDLED_SAMPLER_ID),
            true,
            &super::super::widgets::ADSR_PARAM_NAMES
        ),
        want
    );
    assert_eq!(
        seeded(None, false, &super::super::widgets::ADSR_PARAM_NAMES),
        [Taper::Linear; 8]
    );
    // Not the whole set: the generic panel draws sliders.
    assert_eq!(
        seeded(None, true, &["Attack", "Release"]),
        [Taper::Linear; 2]
    );
}

/// Every bundled effect in the Filters & Effects pane: its knobs keep
/// the tapers the plugin's panel declared at load.
#[test]
fn the_effect_chain_pane_draws_every_bundled_effect_in_its_panels_tapers() {
    let effects: Vec<_> = crate::clap_host::scan_plugins()
        .into_iter()
        .filter(|p| !p.is_instrument() && p.plugin_id.starts_with("com.slimphonic."))
        .collect();
    let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let handle = app.tracks[idx].track.clone();
    for info in effects {
        app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(info)));
    }
    let tapers = || -> Vec<(String, Taper)> {
        handle
            .effects
            .snapshot()
            .iter()
            .flat_map(|slot| {
                slot.controls
                    .iter()
                    .map(|c| {
                        (
                            format!("{}: {}", slot.display_name, c.name()),
                            c.range.taper(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let seeded = tapers();
    if !seeded.iter().any(|(_, taper)| *taper != Taper::Linear) {
        eprintln!("skipping: no bundled effect with a tapered knob loaded");
        return;
    }
    let _ = crate::fonts::context().run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            draw_effect_chain_ui(
                ui,
                &handle.effects,
                &mut None,
                egui::Color32::WHITE,
                None,
                egui::Rect::EVERYTHING,
                None,
                None,
                false,
                &[],
                None,
            );
        });
    });
    assert_eq!(tapers(), seeded);
}

/// The Filters & Effects pane draws every parameter of a slot as a
/// small knob while the slot's editor window draws the plugin's panel.
/// Both declare the knob's taper as they draw, so a pane knob in a
/// format of its own flipped the Freq knob's taper twice a frame, and
/// automation, which maps its percent through the taper every block,
/// jumped between two values.
#[test]
fn the_effect_chain_pane_keeps_the_panels_tapers_under_automation() {
    let Some(info) = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.plugin_id == crate::BUNDLED_PARAMETRIC_EQ_ID)
    else {
        eprintln!("skipping: parametric_eq.clap not found");
        return;
    };
    let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let handle = app.tracks[idx].track.clone();
    app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(info)));
    let slot = handle.effects.snapshot()[0].clone();
    let seeded: Vec<Taper> = slot.controls.iter().map(|c| c.range.taper()).collect();
    let freq = slot
        .controls
        .iter()
        .find(|c| c.has_name("Band 1 Freq"))
        .expect("Band 1 Freq")
        .clone();
    let at_20_percent = Taper::Log.value_at(0.2, freq.min(), freq.max());
    let automate = || {
        freq.apply_automated_percent(20.0);
        freq.value.get()
    };
    let editor = crate::fonts::context();
    let pane = crate::fonts::context();
    for frame in 0..3 {
        let _ = editor.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                super::super::parametric_eq_ui::draw_panel(
                    ui,
                    slot.id,
                    &slot.controls,
                    48_000,
                    None,
                );
            });
        });
        assert_eq!(automate(), at_20_percent, "frame {frame}, after the editor");
        let _ = pane.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_effect_chain_ui(
                    ui,
                    &handle.effects,
                    &mut None,
                    egui::Color32::WHITE,
                    None,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &[],
                    None,
                );
            });
        });
        assert_eq!(automate(), at_20_percent, "frame {frame}, after the pane");
    }
    let drawn: Vec<Taper> = slot.controls.iter().map(|c| c.range.taper()).collect();
    assert_eq!(
        drawn, seeded,
        "no knob changed the taper the panel declared"
    );
}

/// A middle-drag over an overflowing effect row pans it and the offset
/// stays put after release and across idle frames.
#[test]
fn a_middle_drag_pans_the_effect_row_and_it_stays() {
    let effects: Vec<_> = crate::clap_host::scan_plugins()
        .into_iter()
        .filter(|p| !p.is_instrument() && p.plugin_id.starts_with("com.slimphonic."))
        .take(8)
        .collect();
    assert!(effects.len() >= 6, "needs 6 bundled effects");
    let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let handle = app.tracks[idx].track.clone();
    for info in effects {
        app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(info)));
    }
    let ctx = crate::fonts::context();
    let chain = &handle.effects;
    let mut time = 0.0;
    let mut frame = |events: Vec<egui::Event>| -> f32 {
        time += 0.016;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 400.0),
            )),
            events,
            time: Some(time),
            ..Default::default()
        };
        let mut read = 0.0;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_effect_chain_ui(
                    ui,
                    chain,
                    &mut None,
                    egui::Color32::WHITE,
                    None,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &[],
                    None,
                );
                let id = ui.make_persistent_id(egui::Id::new((
                    "effect_chain_scroll",
                    chain as *const effects::EffectChain as usize,
                )));
                read = egui::scroll_area::State::load(ctx, id)
                    .map(|s| s.offset.x)
                    .unwrap_or(0.0);
            });
        });
        read
    };
    let at = egui::pos2(300.0, 60.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Middle,
        pressed,
        modifiers: Default::default(),
    };
    frame(vec![egui::Event::PointerMoved(at)]);
    frame(vec![]);
    frame(vec![button(at, true)]);
    let mut last = 0.0;
    for step in 1..=6 {
        let pos = egui::pos2(at.x - 40.0 * step as f32, at.y);
        last = frame(vec![egui::Event::PointerMoved(pos)]);
        eprintln!("drag {step}: offset {last}");
    }
    assert!(last > 100.0, "the drag panned the row: {last}");
    let end = egui::pos2(at.x - 240.0, at.y);
    let released = frame(vec![button(end, false)]);
    eprintln!("released: {released}");
    assert!(
        released >= last - 1.0,
        "release kept the offset: {released} vs {last}"
    );
    for _ in 0..2 {
        let idle = frame(vec![]);
        eprintln!("idle: {idle}");
        assert!(
            idle >= last - 1.0,
            "idle frame kept the offset: {idle} vs {last}"
        );
    }
}

#[test]
fn a_third_party_effect_stays_linear() {
    assert_eq!(
        seeded(Some("org.example.filter"), false, &["Cutoff"]),
        [Taper::Linear]
    );
}

#[test]
fn the_gate_and_limiter_time_knobs_seed_the_tapers_that_keep_the_low_end_precise() {
    assert_eq!(
        seeded(
            Some(crate::BUNDLED_GATE_ID),
            false,
            &["Threshold", "Attack", "Hold", "Release"]
        ),
        [Taper::Linear, Taper::Log, Taper::AdsrTime, Taper::Log]
    );
    assert_eq!(
        seeded(
            Some(crate::BUNDLED_LIMITER_ID),
            false,
            &["Ceiling", "Release", "Lookahead"]
        ),
        [Taper::Linear, Taper::Log, Taper::Linear]
    );
}

#[test]
fn the_gate_release_gives_its_first_ten_milliseconds_a_quarter_of_the_travel() {
    let format = crate::ui::gate_ui::tapered_knob_format("Release").unwrap();
    let travel = format.taper().position_of(10.0, 1.0, 2000.0);
    assert!(travel >= 0.25, "first 10 ms take {travel} of the travel");
}

#[test]
fn the_compressor_time_formats_keep_their_log_taper_and_display() {
    let attack = crate::ui::compressor_ui::tapered_knob_format("Attack").unwrap();
    let release = crate::ui::compressor_ui::tapered_knob_format("Release").unwrap();
    assert_eq!(attack.taper(), Taper::Log);
    assert_eq!(release.taper(), Taper::Log);
    assert_eq!(attack.display(2.5), "2.5 ms");
    assert_eq!(release.display(150.0), "150 ms");
}

/// The Reverb's Predelay (0..200 ms) eases in, so short predelays get room.
#[test]
fn the_reverb_predelay_eases_in() {
    assert_eq!(
        seeded(Some(crate::BUNDLED_REVERB_ID), false, &["Predelay", "Size"]),
        [Taper::AdsrTime, Taper::Linear]
    );
}
