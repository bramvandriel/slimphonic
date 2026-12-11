//! Test-only: the effect chain pane: knob tapers and the mini curve slots.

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

/// Every bundled effect in the MIDI and audio effects pane: its knobs keep
/// the tapers the plugin's panel declared at load.
#[test]
fn the_effect_chain_pane_draws_every_bundled_effect_in_its_panels_tapers() {
    let effects: Vec<_> = crate::clap_host::scan_plugins()
        .into_iter()
        .filter(|p| {
            p.kind() == crate::HostedKind::Effect && p.plugin_id.starts_with("com.slimphonic.")
        })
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
    let _ = crate::headless_frame::run_frame(&crate::fonts::context(), Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_effect_chain_ui(
                ui,
                &handle.effects,
                &mut None,
                egui::Color32::WHITE,
                egui::Rect::EVERYTHING,
                None,
                None,
                false,
                &RowPlugins::of(&[], &Default::default()),
                None,
            );
        });
    });
    assert_eq!(tapers(), seeded);
}

/// The MIDI and audio effects pane draws every parameter of a slot as a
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
        let _ = crate::headless_frame::run_frame(&editor, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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
        let _ = crate::headless_frame::run_frame(&pane, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_effect_chain_ui(
                    ui,
                    &handle.effects,
                    &mut None,
                    egui::Color32::WHITE,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &RowPlugins::of(&[], &Default::default()),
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
        .filter(|p| {
            p.kind() == crate::HostedKind::Effect && p.plugin_id.starts_with("com.slimphonic.")
        })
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
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_effect_chain_ui(
                    ui,
                    chain,
                    &mut None,
                    egui::Color32::WHITE,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &RowPlugins::of(&[], &Default::default()),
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

mod mini_curve_slot {
    use super::*;
    use crate::clap_host::fake_plugin::{fake_effect, FakeState};
    use crate::ui::widgets::{MINI_CURVE_STRIP_HEIGHT, SEPARATOR_LINES, STRIPS_DRAWN};

    /// An effect slot hosting the fake plugin, with `curves` mini curves
    /// (`None`: no `clap.mini-curve-display` at all).
    pub(super) fn fake_slot(curves: Option<u32>) -> (Arc<FakeState>, Arc<effects::EffectSlot>) {
        let state = Arc::new(FakeState::default());
        if let Some(count) = curves {
            state.curve_count.store(count, Ordering::Relaxed);
            state
                .answers
                .lock_ignore_poison()
                .push(c"clap.mini-curve-display/3");
        }
        let (processor, controls) = fake_effect(state.clone(), "Fake");
        let slot = effects::EffectSlot::new(
            "Fake".to_string(),
            crate::plugin_source::PluginSource::Clap {
                path: "/nowhere/fake.clap".into(),
                plugin_id: "com.slimphonic.fake".to_string(),
            },
            controls,
            processor,
            None,
        );
        (state, slot)
    }

    /// One frame of `chain` in the pane; the row's height.
    fn draw(ctx: &egui::Context, chain: &effects::EffectChain) -> f32 {
        let mut height = 0.0;
        let _ = crate::headless_frame::run_frame(ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let top = ui.cursor().top();
                draw_effect_chain_ui(
                    ui,
                    chain,
                    &mut None,
                    egui::Color32::WHITE,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &RowPlugins::of(&[], &Default::default()),
                    None,
                );
                height = ui.min_rect().bottom() - top;
            });
        });
        height
    }

    fn strips() -> Vec<(u64, egui::Rect)> {
        STRIPS_DRAWN.with(|strips| std::mem::take(&mut *strips.borrow_mut()))
    }

    /// A slot whose plugin offers a curve gets a full-width strip under
    /// its header; the slot keeps its height, and its first knob row sits
    /// below the strip, inside the slot. A slot without one draws no strip
    /// and is laid out as before.
    #[test]
    fn a_curve_strip_keeps_the_slot_height_and_its_first_knob() {
        let ctx = crate::fonts::context();
        let (curve_state, curve_slot) = fake_slot(Some(1));
        let (_, plain_slot) = fake_slot(None);
        let with_curve = effects::EffectChain::new();
        with_curve.edit(|slots| slots.push(curve_slot.clone()));
        let plain = effects::EffectChain::new();
        plain.edit(|slots| slots.push(plain_slot.clone()));

        strips();
        let plain_height = draw(&ctx, &plain);
        assert!(strips().is_empty(), "no curve, no strip");
        SEPARATOR_LINES.with(|lines| lines.borrow_mut().clear());
        let curve_height = draw(&ctx, &with_curve);
        assert_eq!(curve_height, plain_height, "same outer height");

        let drawn = strips();
        assert_eq!(drawn.len(), 1);
        let (id, strip) = drawn[0];
        assert_eq!(id, curve_slot.id);
        assert_eq!(strip.height(), MINI_CURVE_STRIP_HEIGHT);
        let line_y = SEPARATOR_LINES.with(|lines| lines.borrow().last().copied());
        let gap = line_y.expect("a separator under the strip") - strip.bottom();
        assert!(
            (gap - 2.0).abs() < 0.01,
            "the separator sits 2 px under the curve, got {gap}"
        );
        assert!(
            (strip.width() - EFFECT_SLOT_WIDTH).abs() < 1.0,
            "full slot width: {}",
            strip.width()
        );
        let knob_id = egui::Id::new((
            &with_curve as *const effects::EffectChain as usize,
            curve_slot.id,
            0usize,
        ));
        let knob = ctx.read_response(knob_id).expect("the first knob").rect;
        assert!(
            knob.top() >= strip.bottom(),
            "knob {knob:?} under strip {strip:?}"
        );
        assert!(
            knob.bottom() <= strip.top() + EFFECT_SLOT_HEIGHT,
            "knob {knob:?} inside the slot"
        );
        assert_eq!(
            curve_state.curve_width_seen.load(Ordering::Relaxed),
            (strip.width() * ctx.pixels_per_point()).round() as u32,
            "one value per physical pixel"
        );
    }

    /// Every stroke colour one frame of `chain` paints, drawn with `accent`.
    fn stroke_colors(
        ctx: &egui::Context,
        chain: &effects::EffectChain,
        accent: egui::Color32,
    ) -> Vec<egui::Color32> {
        let out = crate::headless_frame::run_frame(ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_effect_chain_ui(
                    ui,
                    chain,
                    &mut None,
                    accent,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &RowPlugins::of(&[], &Default::default()),
                    None,
                );
            });
        });
        let solid = |color: egui::epaint::ColorMode, width: f32| match color {
            egui::epaint::ColorMode::Solid(c) if width > 0.0 => Some(c),
            _ => None,
        };
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::LineSegment { stroke, .. } => {
                    solid(egui::epaint::ColorMode::Solid(stroke.color), stroke.width)
                }
                egui::Shape::Path(path) => solid(path.stroke.color.clone(), path.stroke.width),
                _ => None,
            })
            .collect()
    }

    /// An active slot draws its underline, curve and knob arcs in the owner's accent (a
    /// track's colour or Master's selection accent, whatever the chain is given); a bypassed
    /// one paints neither that nor the pane's blue anywhere.
    #[test]
    fn a_bypassed_slot_loses_its_colours() {
        let ctx = crate::fonts::context();
        let (_, slot) = fake_slot(Some(1));
        let chain = effects::EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        let accent = egui::Color32::from_rgb(250, 10, 200);
        let knob_accent = ctx.global_style().visuals.selection.bg_fill;
        draw(&ctx, &chain);
        let active = stroke_colors(&ctx, &chain, accent);
        assert!(
            active.iter().filter(|&&c| c == accent).count() >= 3,
            "underline, curve and a knob arc: {active:?}"
        );
        assert!(
            !active.contains(&knob_accent),
            "no generic blue: {active:?}"
        );
        let master = egui::Color32::from_rgb(10, 240, 90);
        let on_master = stroke_colors(&ctx, &chain, master);
        assert!(
            on_master.iter().filter(|&&c| c == master).count() >= 3,
            "Master's accent: {on_master:?}"
        );
        slot.set_bypassed(true);
        let bypassed = stroke_colors(&ctx, &chain, accent);
        assert!(
            !bypassed.contains(&accent)
                && !bypassed.contains(&master)
                && !bypassed.contains(&knob_accent),
            "{bypassed:?}"
        );
    }

    /// Every mesh vertex colour one frame of `chain` paints, drawn with `accent`.
    fn fill_colors(
        ctx: &egui::Context,
        chain: &effects::EffectChain,
        accent: egui::Color32,
    ) -> Vec<egui::Color32> {
        let out = crate::headless_frame::run_frame(ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_effect_chain_ui(
                    ui,
                    chain,
                    &mut None,
                    accent,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &RowPlugins::of(&[], &Default::default()),
                    None,
                );
            });
        });
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Mesh(mesh) => Some(mesh.vertices.iter().map(|v| v.color).collect()),
                _ => None,
            })
            .flat_map(|colors: Vec<egui::Color32>| colors)
            .collect()
    }

    /// The strip's curve is the Master chart's filled curve
    /// (`widgets::paint_filled_curve`): a fill under the line, both in the
    /// track's accent while active and both in the bypassed grey after.
    #[test]
    fn the_strip_draws_a_filled_curve_in_the_slot_look() {
        let ctx = crate::fonts::context();
        let (_, slot) = fake_slot(Some(1));
        let chain = effects::EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        let accent = egui::Color32::from_rgb(250, 10, 200);
        draw(&ctx, &chain);
        for bypassed in [false, true] {
            slot.set_bypassed(bypassed);
            let curve = slot_look(bypassed, accent, &ctx.global_style().visuals).curve;
            let fill = curve.gamma_multiply(crate::ui::widgets::CURVE_FILL_SHARE);
            assert!(
                fill_colors(&ctx, &chain, accent).contains(&fill),
                "bypassed {bypassed}: the fill"
            );
            assert!(
                stroke_colors(&ctx, &chain, accent).contains(&curve),
                "bypassed {bypassed}: the line"
            );
        }
    }

    #[test]
    fn slot_look_is_the_accent_while_active_and_grey_while_bypassed() {
        let visuals = egui::Visuals::dark();
        let accent = egui::Color32::from_rgb(250, 10, 200);
        let active = slot_look(false, accent, &visuals);
        assert_eq!(active.underline, accent);
        assert_eq!(active.curve, accent);
        assert_eq!(active.knob_accent, accent);
        assert_eq!(active.text, None);
        let bypassed = slot_look(true, accent, &visuals);
        assert_eq!(
            bypassed.underline,
            visuals.widgets.noninteractive.bg_stroke.color
        );
        for c in [bypassed.curve, bypassed.knob_accent, bypassed.text.unwrap()] {
            assert!(c.r() == c.g() && c.g() == c.b(), "grey: {c:?}");
        }
    }

    /// A bypassed slot and an inactive panel widget grey the same way.
    #[test]
    fn a_bypassed_slot_looks_like_an_inactive_widget() {
        let visuals = egui::Visuals::dark();
        let look = crate::ui::widgets::inactive_look(&visuals);
        let bypassed = slot_look(true, egui::Color32::from_rgb(250, 10, 200), &visuals);
        assert_eq!(bypassed.underline, look.underline);
        assert_eq!(bypassed.curve, look.accent);
        assert_eq!(bypassed.knob_accent, look.accent);
        assert_eq!(bypassed.text, Some(look.text));
        let mut inactive = visuals.clone();
        crate::ui::widgets::apply_inactive_visuals(&mut inactive);
        assert_eq!(inactive.selection.bg_fill, bypassed.knob_accent);
        assert_eq!(inactive.override_text_color, bypassed.text);
    }

    /// The app's per-frame service unobserves a curve no frame drew since
    /// the last one: the pane showing another chain, say.
    #[test]
    fn the_app_retires_a_curve_no_frame_drew() {
        let ctx = crate::fonts::context();
        let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let (state, slot) = fake_slot(Some(1));
        app.tracks[idx]
            .track
            .effects
            .edit(|slots| slots.push(slot.clone()));
        let observed = || {
            slot.with_clap_main_thread(|main| main.mini_curve_for_test())
                .flatten()
                .map(|(observed, _)| observed)
        };
        draw(&ctx, &app.tracks[idx].track.effects);
        assert_eq!(observed(), Some(true));
        assert_eq!(state.curve_renders.load(Ordering::Relaxed), 1);
        let pass = ctx.cumulative_pass_nr();
        app.retire_unseen_mini_curves(pass);
        assert_eq!(observed(), Some(true), "drawn in the pass before");
        app.retire_unseen_mini_curves(pass + 1);
        assert_eq!(observed(), Some(false));
        assert_eq!(state.renders_while_unobserved.load(Ordering::Relaxed), 0);
    }

    /// What the strip of `slot` currently shows: its first curve's values,
    /// and how many renders it took.
    fn eq_curve(slot: &effects::EffectSlot, ctx: &egui::Context, n: usize) -> (Vec<u16>, usize) {
        slot.with_clap_main_thread(|main| {
            let renders = main.mini_curve_for_test().expect("a curve").1;
            // The pass the strip drew in: no new render.
            let pass = ctx.cumulative_pass_nr() - 1;
            let view = main
                .mini_curve(pass, n, std::time::Instant::now())
                .expect("a curve");
            let (_, values) = view.curves().next().expect("one curve");
            (values.to_vec(), renders)
        })
        .expect("a CLAP slot")
    }

    /// The values the bundled EQ's strip should hold for its controls: the
    /// panel's own response (`parametric_eq_ui::response_from_controls`)
    /// at each value's pixel centre, on this host's gain-response axes.
    fn expected_eq_curve(slot: &effects::EffectSlot, sample_rate: f32, n: usize) -> Vec<u16> {
        let hints = crate::clap_host::axis_hints(
            clap_abi::CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE,
        )
        .expect("gain-response axes");
        let freqs: Vec<f32> = (0..n)
            .map(|i| {
                let t = (i as f64 + 0.5) / n as f64;
                (hints.x_min * (hints.x_max / hints.x_min).powf(t)) as f32
            })
            .collect();
        super::super::super::parametric_eq_ui::response_from_controls(
            &slot.controls,
            sample_rate,
            &freqs,
        )
        .into_iter()
        .map(|db| {
            let t = ((f64::from(db) - hints.y_min) / (hints.y_max - hints.y_min)).clamp(0.0, 1.0);
            (1.0 + t * 65533.0).round() as u16
        })
        .collect()
    }

    /// The bundled Parametric EQ in a slot draws its response in the strip,
    /// the same response its panel draws. A band boosted from the host
    /// (delivered to the plugin, one block processed) makes the plugin
    /// report the change through `on_main_thread`; the next frame renders
    /// the new curve, once.
    #[test]
    fn the_parametric_eq_slot_draws_its_response_and_follows_a_band() {
        let info = crate::clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.plugin_id == crate::BUNDLED_PARAMETRIC_EQ_ID)
            .expect("parametric_eq.clap is committed");
        let ctx = crate::fonts::context();
        let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let handle = app.tracks[idx].track.clone();
        let chain = &handle.effects;
        app.add_effect_to_chain(chain, &AnyPluginInfo::from_arc(Arc::new(info)));
        let slot = chain.snapshot()[0].clone();
        // `add_effect_to_chain`'s rate with no stream running.
        let sample_rate = 44_100.0;

        strips();
        draw(&ctx, chain);
        let (_, strip) = strips()[0];
        let n = (strip.width() * ctx.pixels_per_point()).round() as usize;
        let (curve, renders) = eq_curve(&slot, &ctx, n);
        assert_eq!(renders, 1);
        assert_eq!(curve.len(), n);
        assert_eq!(curve, expected_eq_curve(&slot, sample_rate, n));

        // Band 4 (a Peaking band by default) up 9 dB at 1 kHz.
        let set = |name: &str, value: f32| {
            slot.controls
                .iter()
                .find(|c| c.has_name(name))
                .unwrap_or_else(|| panic!("{name}"))
                .value
                .set(value)
        };
        set("Band 4 Freq", 1_000.0);
        set("Band 4 Gain", 9.0);
        slot.with_clap_effect_mut(|effect| {
            crate::audio_role::run_as_audio_role(|| {
                effect.flush_pending_params_offline();
                let mut block = vec![0.0f32; 2 * 64];
                crate::effects::Effect::process(effect, &mut block, 2, 44_100);
            })
        });
        app.service_plugin_callbacks();
        app.retire_unseen_mini_curves(ctx.cumulative_pass_nr());
        draw(&ctx, chain);
        let (moved, renders) = eq_curve(&slot, &ctx, n);
        assert_eq!(renders, 2, "rendered again, once");
        assert_ne!(moved, curve);
        assert_eq!(moved, expected_eq_curve(&slot, sample_rate, n));
    }

    /// The bundled Wummsgeber in a slot draws one cycle of its level as a
    /// time series on this host's axes (linear gain, 0..1): its default
    /// shape starts ducked to level 20 at -12 dB Mix, rises to unity, and
    /// its full duck sits near -12 dB. A deeper Mix from the host, once
    /// delivered, is told through `on_main_thread` and redrawn deeper.
    #[test]
    fn the_wummsgeber_slot_draws_its_cycle_and_follows_mix() {
        let info = crate::clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.plugin_id == crate::BUNDLED_WUMMSGEBER_ID)
            .expect("wummsgeber.clap is committed");
        let ctx = crate::fonts::context();
        let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let handle = app.tracks[idx].track.clone();
        let chain = &handle.effects;
        app.add_effect_to_chain(chain, &AnyPluginInfo::from_arc(Arc::new(info)));
        let slot = chain.snapshot()[0].clone();
        let hints =
            crate::clap_host::axis_hints(clap_abi::CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES)
                .expect("time-series axes");
        let gain_of =
            |value: u16| hints.y_min + f64::from(value - 1) / 65533.0 * (hints.y_max - hints.y_min);

        strips();
        draw(&ctx, chain);
        let (_, strip) = strips()[0];
        let n = (strip.width() * ctx.pixels_per_point()).round() as usize;
        let (curve, renders) = eq_curve(&slot, &ctx, n);
        assert_eq!(renders, 1);
        let gains: Vec<f64> = curve.iter().map(|&v| gain_of(v)).collect();
        let lowest = gains.iter().copied().fold(f64::MAX, f64::min);
        let highest = gains.iter().copied().fold(f64::MIN, f64::max);
        assert!(
            (lowest - 10f64.powf(-0.98 * 12.0 / 20.0)).abs() < 0.01,
            "{lowest}"
        );
        assert!((highest - 1.0).abs() < 1e-3, "unity: {highest}");
        assert!(gains[0] < 0.4, "starts ducked: {}", gains[0]);

        slot.controls
            .iter()
            .find(|c| c.has_name("Mix"))
            .expect("Mix")
            .value
            .set(40.0);
        slot.with_clap_effect_mut(|effect| {
            crate::audio_role::run_as_audio_role(|| {
                effect.flush_pending_params_offline();
                let mut block = vec![0.0f32; 2 * 64];
                crate::effects::Effect::process(effect, &mut block, 2, 44_100);
            })
        });
        app.service_plugin_callbacks();
        app.retire_unseen_mini_curves(ctx.cumulative_pass_nr());
        draw(&ctx, chain);
        let (deeper, renders) = eq_curve(&slot, &ctx, n);
        assert_eq!(renders, 2, "rendered again, once");
        let lowest = deeper.iter().map(|&v| gain_of(v)).fold(f64::MAX, f64::min);
        assert!(lowest < 0.02, "-40 dB at the bottom: {lowest}");
    }

    /// A strip scrolled out of view is laid out but never asks for the
    /// curve: nothing observed, nothing rendered.
    #[test]
    fn a_strip_out_of_view_asks_nothing() {
        let ctx = crate::fonts::context();
        let (state, slot) = fake_slot(Some(1));
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_clip_rect(egui::Rect::from_min_size(
                    egui::pos2(-500.0, -500.0),
                    egui::vec2(10.0, 10.0),
                ));
                let height = effect_slot_curve_strip(ui, &slot, egui::Color32::WHITE);
                assert!(height >= MINI_CURVE_STRIP_HEIGHT, "room is still made");
            });
        });
        assert!(state.set_observed_calls.lock_ignore_poison().is_empty());
        assert_eq!(state.curve_renders.load(Ordering::Relaxed), 0);
    }
}

/// The embedded face of the Compressor's slot (`slot_face`).
mod face_slot {
    use super::*;
    use crate::missing_plugin::MissingPlugin;
    use crate::plugin_source::PluginSource;
    use crate::ui::panel_probe::{find_text, knob_beside, walk, PROBE_ACCENT as ACCENT};
    use crate::ui::widgets::LEVEL_DOT_RADIUS;

    const OUTER: egui::Vec2 = egui::vec2(164.0, 144.0);

    fn compressor() -> Arc<effects::EffectSlot> {
        effects::EffectSlot::new(
            "Compressor".to_string(),
            PluginSource::clap(Path::new("/nowhere/c.clap"), crate::BUNDLED_COMPRESSOR_ID),
            crate::ui::compressor_ui::probe_controls(),
            Box::new(effects::NoopEffect),
            None,
        )
    }

    /// One frame of a chain of `slot` at time `t`, `selected` as the app holds it.
    fn frame(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        selected: &mut Option<u64>,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let chain = effects::EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.visuals_mut().selection.bg_fill = ACCENT;
                draw_effect_chain_ui(
                    ui,
                    &chain,
                    selected,
                    ACCENT,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &RowPlugins::of(&[], &Default::default()),
                    None,
                );
            });
        })
    }

    fn shapes_of(out: &egui::FullOutput) -> Vec<&egui::Shape> {
        let mut all = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut |s| all.push(s));
        }
        all
    }

    fn rects(out: &egui::FullOutput, size: egui::Vec2) -> Vec<egui::Rect> {
        shapes_of(out)
            .into_iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r) if (r.rect.size() - size).length() < 0.6 => Some(r.rect),
                _ => None,
            })
            .collect()
    }

    /// The slot's box as the pane laid it out.
    fn slot_rect(ctx: &egui::Context) -> egui::Rect {
        let id = slot_rects_probe_id(effects::EffectRole::Audio);
        ctx.data(|d| d.get_temp::<Vec<egui::Rect>>(id)).unwrap()[0]
    }

    /// A press and release at `pos`, the second pair of a double click a frame later.
    fn click(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        sel: &mut Option<u64>,
        pos: egui::Pos2,
        times: usize,
    ) {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        for _ in 0..times {
            for event in [egui::Event::PointerMoved(pos), button(true), button(false)] {
                frame(ctx, slot, sel, vec![event]);
            }
        }
    }

    fn editor_request(ctx: &egui::Context) -> Option<u64> {
        ctx.data_mut(|d| d.remove_temp::<u64>(egui::Id::new(SLOT_EDITOR_REQUEST)))
    }

    /// The Compressor's slot is a pane of the generic box's size with the face's heading and
    /// labels and none of the generic rows; a third-party slot and a missing Compressor keep
    /// the generic box.
    #[test]
    fn only_a_running_compressor_slot_draws_the_face_at_the_generic_boxs_size() {
        let missing = MissingPlugin::failed(
            &PluginSource::clap(Path::new("/nowhere/c.clap"), crate::BUNDLED_COMPRESSOR_ID),
            "Slim Compressor",
            crate::app_undo::RemovedEffect {
                params: Vec::new(),
                state: None,
            },
            String::new(),
        );
        let slots = [
            (compressor(), true),
            (super::mini_curve_slot::fake_slot(None).1, false),
            (effects::EffectSlot::new_missing(Arc::new(missing)), false),
        ];
        for (slot, face) in slots {
            let ctx = crate::fonts::context();
            let out = frame(&ctx, &slot, &mut None, vec![]);
            assert_eq!(slot_rect(&ctx).size(), OUTER);
            let plate = shapes_of(&out)
                .iter()
                .any(|s| matches!(s, egui::Shape::Rect(r) if r.fill == ACCENT));
            assert_eq!(plate, face, "the accent plate of {}", slot.display_name);
            let shapes: Vec<_> = out.shapes.clone();
            for label in ["COMPRESSOR", "AMT", "ATK", "REL", "OUT"] {
                assert_eq!(find_text(&shapes, label).is_some(), face, "{label}");
            }
            assert!(find_text(&shapes, "Threshold").is_none(), "no generic rows");
        }
    }

    /// "COMPRESSOR" ends left of the on/off toggle, and the header knob is Mix.
    #[test]
    fn the_heading_leaves_room_for_the_toggle_and_the_header_knob_is_mix() {
        let (ctx, slot) = (crate::fonts::context(), compressor());
        let out = frame(&ctx, &slot, &mut None, vec![]);
        let heading = find_text(&out.shapes, "COMPRESSOR").expect("the heading");
        let toggle = ctx
            .data(|d| d.get_temp::<egui::Rect>(egui::Id::new(EFFECT_SLOT_BYPASS_PROBE_ID)))
            .unwrap();
        assert!(
            heading.right() <= toggle.left(),
            "{heading:?} vs {toggle:?}"
        );
        let knob = header_knob_index(&slot.controls).unwrap();
        assert!(slot.controls[knob].has_name("Mix"));
    }

    /// A press on the face's background selects and a double-click opens the editor; a press
    /// on the curve away from a handle does neither. A bypassed face takes the inactive look.
    #[test]
    fn the_face_selects_and_opens_from_its_background_but_not_from_its_curve() {
        let (ctx, slot) = (crate::fonts::context(), compressor());
        let mut selected = None;
        let out = frame(&ctx, &slot, &mut selected, vec![]);
        let (pane, curve) = (slot_rect(&ctx), rects(&out, egui::Vec2::splat(62.0))[0]);
        click(
            &ctx,
            &slot,
            &mut selected,
            curve.min + egui::vec2(6.0, 6.0),
            2,
        );
        assert_eq!((selected, editor_request(&ctx)), (None, None));
        let background = pane.left_bottom() + egui::vec2(40.0, -6.0);
        click(&ctx, &slot, &mut selected, background, 1);
        assert_eq!(selected, Some(slot.id));
        click(&ctx, &slot, &mut selected, background, 2);
        assert_eq!(editor_request(&ctx), Some(slot.id));

        let plate = |out: &egui::FullOutput, colour| {
            shapes_of(out)
                .iter()
                .any(|s| matches!(s, egui::Shape::Rect(r) if r.fill == colour))
        };
        slot.set_bypassed(true);
        let out = frame(&ctx, &slot, &mut selected, vec![]);
        let inactive = crate::ui::widgets::inactive_look(&ctx.global_style().visuals).edge;
        assert!(plate(&out, inactive) && !plate(&out, ACCENT));
    }

    /// The face's curve and knobs edit the slot's parameters.
    #[test]
    fn dragging_the_faces_threshold_handle_and_amount_knob_edits_them() {
        let (ctx, slot) = (crate::fonts::context(), compressor());
        let out = frame(&ctx, &slot, &mut None, vec![]);
        let curve = rects(&out, egui::Vec2::splat(62.0))[0];
        let param = |name: &str| {
            effects::find_control(&slot.controls, name)
                .unwrap()
                .value
                .get()
        };
        let amount_label = find_text(&out.shapes, "AMT").unwrap();
        let knob = knob_beside(&out.shapes, amount_label).unwrap().center();
        // The threshold handle sits on the curve at its x: -20 dB of 0..-60.
        let handle = egui::pos2(
            curve.left() + curve.width() * 40.0 / 60.0,
            curve.bottom() - curve.height() * 40.0 / 60.0,
        );
        let before = (param("Threshold"), param("Amount"));
        for (from, by) in [
            (handle, egui::vec2(-12.0, 0.0)),
            (knob, egui::vec2(0.0, -20.0)),
        ] {
            let events = [
                vec![egui::Event::PointerMoved(from)],
                vec![egui::Event::PointerButton {
                    pos: from,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                }],
                vec![egui::Event::PointerMoved(from + by * 0.5)],
                vec![egui::Event::PointerMoved(from + by)],
                vec![egui::Event::PointerButton {
                    pos: from + by,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
            ];
            for events in events {
                frame(&ctx, &slot, &mut None, events);
            }
        }
        assert!(
            param("Threshold") < before.0,
            "the handle moved the threshold down"
        );
        assert_ne!(param("Amount"), before.1, "the knob moved the amount");
    }

    /// The face and the open window draw one slot in one pass: the level dot's hold advances once.
    #[test]
    fn the_level_dot_advances_once_per_pass_when_two_drawings_share_a_slot() {
        let (ctx, slot) = (crate::fonts::context(), compressor());
        let dots = |level: [f32; 2]| {
            let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                for db in level {
                    slot.readouts.set_input_level_db(Some(db));
                    ui.scope(|ui| crate::ui::compressor_ui::draw_face(ui, &slot));
                }
            });
            shapes_of(&out)
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Circle(c) if c.radius == LEVEL_DOT_RADIUS => Some(c.center.x),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        dots([-30.0, -30.0]);
        // The second drawing hears a louder hit but shows the first's held level.
        let xs = dots([-30.0, -5.0]);
        assert_eq!(xs.len(), 2);
        assert_eq!(xs[0] - xs[1], 0.0, "{xs:?}");
    }
}
