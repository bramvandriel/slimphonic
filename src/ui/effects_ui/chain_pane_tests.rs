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

/// The Triadic Synth's oscillators each have an envelope whose three times take the AHDSR time
/// taper on the Generic tab, whatever the panel draws.
#[test]
fn the_triadic_synth_s_envelope_times_are_tapered() {
    for o in 1..=3 {
        let names: Vec<String> = ["Attack", "Attack Tension", "Decay", "Sustain", "Release"]
            .iter()
            .map(|name| format!("Osc {o} {name}"))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(
            seeded(Some(crate::BUNDLED_TRIADIC_SYNTH_ID), true, &names),
            [
                Taper::AdsrTime,
                Taper::Linear,
                Taper::AdsrTime,
                Taper::Linear,
                Taper::AdsrTime
            ],
            "Osc {o}"
        );
    }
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
    assert!(
        seeded.iter().any(|(_, taper)| *taper != Taper::Linear),
        "a bundled effect with a tapered knob"
    );
    // The generic box is what seeds the tapers, also for the effects that have a face.
    GENERIC_SLOTS_ONLY.set(true);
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
    let info = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.plugin_id == crate::BUNDLED_PARAMETRIC_EQ_ID)
        .expect("the bundled EQ");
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
    // The pane's generic knobs are what could flip the taper against the editor's.
    GENERIC_SLOTS_ONLY.set(true);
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
        // Below the row's edge: it started in the row, so it goes on.
        let pos = egui::pos2(at.x - 40.0 * step as f32, 500.0);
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
        let (processor, mut controls) = fake_effect(state.clone(), "Fake");
        // Enough parameters for the list to scroll.
        controls.extend(crate::ui::panel_probe::probe_controls_from(
            (0..8).map(|i| (format!("Extra {i}"), 0.0, 1.0, 0.5)),
        ));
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

    /// The box's header is 24 px; the rows, a knob high and `EFFECT_SLOT_ROW_GAP` apart, show
    /// six whole parameters, four under a curve strip.
    #[test]
    fn the_box_shows_six_rows_and_a_24_px_header() {
        let ctx = crate::fonts::context();
        for (curves, whole_rows) in [(None, 6), (Some(1), 4)] {
            let (_, slot) = fake_slot(curves);
            let chain = effects::EffectChain::new();
            chain.edit(|slots| slots.push(slot.clone()));
            draw(&ctx, &chain);
            let slot_box = ctx
                .data(|d| d.get_temp::<Vec<egui::Rect>>(egui::Id::new(EFFECT_SLOT_RECTS_PROBE_ID)))
                .expect("the slot rects")[0];
            let margin = egui::Frame::group(&ctx.global_style()).total_margin();
            let (inner_top, inner_bottom) = (
                slot_box.top() + margin.top,
                slot_box.bottom() - margin.bottom,
            );
            let bypass = ctx
                .data(|d| d.get_temp::<egui::Rect>(egui::Id::new(EFFECT_SLOT_BYPASS_PROBE_ID)))
                .expect("the bypass switch");
            // The heading row sits 1 px above the middle of the unraised 18 px row (9 px down).
            assert!(
                (bypass.center().y - inner_top - 8.0).abs() < 0.25,
                "Bypass centre {} below the box top",
                bypass.center().y - inner_top
            );
            let knob = |row: usize| {
                let id =
                    egui::Id::new((&chain as *const effects::EffectChain as usize, slot.id, row));
                ctx.read_response(id).map(|r| r.rect)
            };
            let first = knob(0).expect("the first knob");
            let pitch = knob(1).expect("the second knob").center().y - first.center().y;
            let row_height = pitch - EFFECT_SLOT_ROW_GAP;
            assert!(
                row_height >= first.height(),
                "a row is a knob high at least"
            );
            // The first thing under the header: the strip, else the first row.
            let below_header = strips()
                .first()
                .map_or(first.center().y - row_height / 2.0, |(_, strip)| {
                    strip.top()
                });
            assert!(
                (below_header - inner_top - 24.0).abs() < 0.5,
                "header 24 px, got {}",
                below_header - inner_top
            );
            let whole = (0..8)
                .filter_map(knob)
                .filter(|r| r.center().y + row_height / 2.0 <= inner_bottom + 0.5)
                .count();
            assert_eq!(whole, whole_rows);
        }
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
        // The strip belongs to the generic box, which the Wummsgeber's face replaces.
        GENERIC_SLOTS_ONLY.set(true);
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
    use crate::ui::panel_probe::{
        accent_frame, drag_through_undo, find_text, hover_and_click, knob_beside, walk,
        PROBE_ACCENT as ACCENT,
    };
    use crate::ui::widgets::LEVEL_DOT_RADIUS;

    const OUTER: egui::Vec2 = egui::vec2(164.0, 144.0);

    /// A running bundled effect's slot over `controls`.
    fn bundled(
        name: &str,
        id: &str,
        controls: Vec<effects::EffectControl>,
    ) -> Arc<effects::EffectSlot> {
        let source = PluginSource::clap(Path::new("/nowhere/x.clap"), id);
        let noop = Box::new(effects::NoopEffect);
        effects::EffectSlot::new(name.to_string(), source, controls, noop, None)
    }

    fn control<'a>(slot: &'a effects::EffectSlot, name: &str) -> &'a effects::EffectControl {
        effects::find_control(&slot.controls, name).unwrap()
    }

    /// A 12 px drag upward from `at` through a `ParamUndo`, the pane drawing `slot`.
    fn drag_up(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        selected: &mut Option<u64>,
        at: egui::Pos2,
    ) {
        let mut undo = crate::param_undo::ParamUndo::default();
        let drag = (at, egui::vec2(0.0, -12.0));
        drag_through_undo(&slot.controls, &mut undo, drag, |events| {
            frame(ctx, slot, selected, events);
            slot_rect(ctx)
        });
    }

    fn compressor() -> Arc<effects::EffectSlot> {
        let controls = crate::ui::compressor_ui::probe_controls();
        bundled("Compressor", crate::BUNDLED_COMPRESSOR_ID, controls)
    }

    /// The pane drawing a chain of `slot`, `selected` as the app holds it.
    fn draw(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>, selected: &mut Option<u64>) {
        draw_slots(ui, std::slice::from_ref(slot), selected);
    }

    fn draw_slots(
        ui: &mut egui::Ui,
        slots: &[Arc<effects::EffectSlot>],
        selected: &mut Option<u64>,
    ) {
        let chain = effects::EffectChain::new();
        chain.edit(|list| list.extend(slots.iter().cloned()));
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
    }

    /// One frame of `slot` with `events`: its flattened shapes.
    fn frame(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        selected: &mut Option<u64>,
        events: Vec<egui::Event>,
    ) -> Vec<egui::Shape> {
        let out = accent_frame(ctx, events, &mut |ui| draw(ui, slot, selected));
        let mut flat = Vec::new();
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| flat.push(shape.clone()));
        }
        flat
    }

    fn has_fill(shapes: &[egui::Shape], colour: egui::Color32) -> bool {
        shapes
            .iter()
            .any(|s| matches!(s, egui::Shape::Rect(r) if r.fill == colour))
    }

    fn text_rect(shapes: &[egui::Shape], text: &str) -> Option<egui::Rect> {
        shapes.iter().find_map(|s| match s {
            egui::Shape::Text(t) if t.galley.text() == text => {
                Some(t.galley.rect.translate(t.pos.to_vec2()))
            }
            _ => None,
        })
    }

    /// The slot's box as the pane laid it out.
    fn slot_rect(ctx: &egui::Context) -> egui::Rect {
        slot_rects(ctx)[0]
    }

    fn slot_rects(ctx: &egui::Context) -> Vec<egui::Rect> {
        let id = slot_rects_probe_id(effects::EffectRole::Audio);
        ctx.data(|d| d.get_temp::<Vec<egui::Rect>>(id)).unwrap()
    }

    fn editor_request(ctx: &egui::Context) -> Option<u64> {
        ctx.data_mut(|d| d.remove_temp::<u64>(egui::Id::new(SLOT_EDITOR_REQUEST)))
    }

    /// The Compressor's slot is the standard box (Title-case name, no pane plate) whose body
    /// is a square graph at the left and a column of four small knobs at the right, at the
    /// rows' pitch; a third-party slot and a missing Compressor keep the generic rows.
    #[test]
    fn only_a_running_compressor_slot_draws_the_face_in_the_standard_box() {
        let missing = MissingPlugin::failed(
            &compressor().source,
            "Compressor",
            Default::default(),
            String::new(),
        );
        let slots = [
            (compressor(), true),
            (super::mini_curve_slot::fake_slot(None).1, false),
            (effects::EffectSlot::new_missing(Arc::new(missing)), false),
        ];
        for (slot, face) in slots {
            let ctx = crate::fonts::context();
            let shapes = frame(&ctx, &slot, &mut None, vec![]);
            assert_eq!(slot_rect(&ctx).size(), OUTER);
            assert!(!has_fill(&shapes, ACCENT), "no pane plate");
            assert!(text_rect(&shapes, "COMPRESSOR").is_none());
            for label in ["KNE", "ATK", "REL", "OUT"] {
                assert_eq!(text_rect(&shapes, label).is_some(), face, "{label}");
            }
            assert!(text_rect(&shapes, "Threshold").is_none(), "no generic rows");
            if face {
                assert!(text_rect(&shapes, "Compressor").is_some(), "Title case");
                // The knobs: one column right of the graph, one row pitch apart.
                let graph = square_graph(&shapes);
                let out = accent_frame(&ctx, vec![], &mut |ui| draw(ui, &slot, &mut None));
                let knobs = ["KNE", "ATK", "REL", "OUT"].map(|label| {
                    knob_beside(&out.shapes, find_text(&out.shapes, label).unwrap()).unwrap()
                });
                let mut pitch = 0.0;
                crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                    pitch = slot_param_row_height(ui) + EFFECT_SLOT_ROW_GAP;
                });
                for (i, k) in knobs.iter().enumerate() {
                    assert!(k.left() > graph.right(), "right of the graph");
                    assert!(k.right() <= slot_rect(&ctx).right(), "inside the slot");
                    assert_eq!(k.center().x, knobs[0].center().x, "one column");
                    assert!((k.center().y - knobs[0].center().y - i as f32 * pitch).abs() < 0.5);
                }
            }
        }
    }

    /// How many `colour` arcs (a knob's value arc) `shapes` hold.
    fn arc_count(shapes: &[egui::Shape], colour: egui::Color32) -> usize {
        let solid = egui::epaint::ColorMode::Solid(colour);
        let arc = |s: &&egui::Shape| matches!(s, egui::Shape::Path(p) if p.stroke.color == solid);
        shapes.iter().filter(arc).count()
    }

    /// A Stereo Imager slot in `mode`.
    fn imager(mode: usize) -> Arc<effects::EffectSlot> {
        let controls = crate::ui::stereo_imager_ui::probe_controls();
        let slot = bundled("Stereo Imager", crate::BUNDLED_STEREO_IMAGER_ID, controls);
        control(&slot, "Mode").value.set(mode as f32);
        slot
    }

    /// The Stereo Imager's box is the standard size; its pan draws from the centre.
    #[test]
    fn the_stereo_imager_face_draws_its_pan_from_the_centre() {
        let slot = imager(0);
        let ctx = crate::fonts::context();
        let shapes = frame(&ctx, &slot, &mut None, vec![]);
        assert_eq!(slot_rect(&ctx).size(), OUTER);
        // No accent arc at the centre, one off it.
        control(&slot, "Balance pan").value.set(100.0);
        let off_centre = frame(&ctx, &slot, &mut None, vec![]);
        assert_eq!(
            arc_count(&off_centre, ACCENT),
            arc_count(&shapes, ACCENT) + 1
        );
    }

    /// The Transient Shaper's Transient gain off zero draws its arc from the centre.
    #[test]
    fn the_transient_shaper_face_draws_its_gain_from_the_centre() {
        let controls = crate::ui::transient_shaper_ui::probe_controls();
        let slot = bundled(
            "Transient Shaper",
            crate::BUNDLED_TRANSIENT_SHAPER_ID,
            controls,
        );
        let ctx = crate::fonts::context();
        let shapes = frame(&ctx, &slot, &mut None, vec![]);
        control(&slot, "Transient gain").value.set(50.0);
        let arcs = |s: &[egui::Shape]| arc_count(s, ACCENT);
        assert_eq!(
            arcs(&frame(&ctx, &slot, &mut None, vec![])),
            arcs(&shapes) + 1
        );
    }

    /// A face's square: the one square rect over 90 px a side.
    fn square_graph(shapes: &[egui::Shape]) -> egui::Rect {
        let is_square = |r: &egui::epaint::RectShape| {
            r.rect.width() > 90.0 && (r.rect.width() - r.rect.height()).abs() < 0.01
        };
        shapes
            .iter()
            .rev()
            .find_map(|s| match s {
                egui::Shape::Rect(r) if is_square(r) => Some(r.rect),
                _ => None,
            })
            .expect("the graph's frame")
    }

    /// Every face's rows, in order, as (label, parameter): a parameter the plugin lacks draws no
    /// row and fails here; none is the heading's knob.
    #[test]
    fn every_face_draws_its_rows_in_order_and_none_the_heading_sets() {
        use crate::ui::{flanger_ui, gate_ui, limiter_ui, phaser_ui, transient_shaper_ui};
        type Rows = &'static [(&'static str, &'static str)];
        let bal: Rows = &[
            ("BAL", "Balance pan"),
            ("WID", "Width"),
            ("MID", "Mid gain"),
            ("SID", "Side gain"),
            ("STZ", "Stereoize"),
        ];
        let lr: Rows = &[("L", "Pan L"), ("R", "Pan R")];
        let pos: Rows = &[
            ("POS", "Position pan"),
            ("SPR", "Spread"),
            ("TIM", "Time"),
            ("SHD", "Shadow"),
        ];
        const RATE: (&str, &str) = ("RAT", "Rate");
        let table: [(Arc<effects::EffectSlot>, Rows); 9] = [
            (
                compressor(),
                &[
                    ("KNE", "Knee"),
                    ("ATK", "Attack"),
                    ("REL", "Release"),
                    ("OUT", "Output"),
                ],
            ),
            (
                bundled("Gate", crate::BUNDLED_GATE_ID, gate_ui::probe_controls()),
                &[
                    ("RNG", "Range"),
                    ("KNE", "Knee"),
                    ("ATK", "Attack"),
                    ("HLD", "Hold"),
                    ("REL", "Release"),
                ],
            ),
            (
                bundled(
                    "Limiter",
                    crate::BUNDLED_LIMITER_ID,
                    limiter_ui::probe_controls(),
                ),
                &[
                    ("GAI", "Gain"),
                    ("KNE", "Knee"),
                    ("REL", "Release"),
                    ("AHD", "Lookahead"),
                ],
            ),
            (
                bundled(
                    "Flanger",
                    crate::BUNDLED_FLANGER_ID,
                    flanger_ui::probe_controls(),
                ),
                &[RATE, ("DEP", "Depth"), ("LOW", "Low cut"), ("WID", "Width")],
            ),
            (
                bundled(
                    "Phaser",
                    crate::BUNDLED_PHASER_ID,
                    phaser_ui::probe_controls(),
                ),
                &[RATE, ("DEP", "Depth"), ("STG", "Stages"), ("WID", "Width")],
            ),
            (
                bundled(
                    "Transient Shaper",
                    crate::BUNDLED_TRANSIENT_SHAPER_ID,
                    transient_shaper_ui::probe_controls(),
                ),
                &[
                    ("TRN", "Transient gain"),
                    ("TAI", "Tail gain"),
                    ("SNS", "Sensitivity"),
                    ("LEN", "Transient length"),
                    ("OUT", "Output"),
                ],
            ),
            (imager(0), bal),
            (imager(1), lr),
            (imager(2), pos),
        ];
        for (slot, rows) in table {
            let ctx = crate::fonts::context();
            let shapes = frame(&ctx, &slot, &mut None, vec![]);
            let square = square_graph(&shapes);
            let heading =
                header_knob_index(&slot.controls).map(|i| slot.controls[i].name().to_string());
            let mut ys = Vec::new();
            for (label, param) in rows {
                let at = text_rect(&shapes, label).unwrap_or_else(|| {
                    panic!("{} draws no {label} for {param}", slot.display_name)
                });
                assert!(at.left() > square.right(), "{label} right of the square");
                assert_ne!(
                    heading.as_deref(),
                    Some(*param),
                    "{param} is the heading's knob"
                );
                ys.push(at.center().y);
            }
            assert!(ys.windows(2).all(|w| w[0] < w[1]), "{rows:?} in order");
        }
    }

    /// The square sits as far under the heading's rule as the box's inner bottom is under it,
    /// 3 px more than the old gap, and a five-row column ends inside the square's height.
    #[test]
    fn the_square_has_equal_gaps_above_and_below_and_five_rows_fit_beside_it() {
        let gate = bundled(
            "Gate",
            crate::BUNDLED_GATE_ID,
            crate::ui::gate_ui::probe_controls(),
        );
        let ctx = crate::fonts::context();
        let out = accent_frame(&ctx, vec![], &mut |ui| draw(ui, &gate, &mut None));
        let mut shapes = Vec::new();
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| shapes.push(shape.clone()));
        }
        let square = square_graph(&shapes);
        let rule = shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::LineSegment { points, .. } if points[1].x - points[0].x > 120.0 => {
                    Some(points[0].y)
                }
                _ => None,
            })
            .expect("the heading's rule");
        let margin = slot_frame_margin(&ctx.global_style()).y / 2.0;
        let (above, below) = (
            square.top() - rule,
            slot_rect(&ctx).bottom() - margin - square.bottom(),
        );
        assert!(
            (above - 6.0).abs() < 0.5 && (below - above).abs() < 0.5,
            "{above} / {below}"
        );
        let release = find_text(&out.shapes, "REL").unwrap();
        let knob = knob_beside(&out.shapes, release).unwrap();
        assert!(
            knob.bottom() <= square.bottom() + 0.5,
            "five rows end inside the square"
        );
    }

    /// The Rate row is the free Rate, or with Sync on the division the plugin hears.
    #[test]
    fn the_flanger_and_phaser_rate_row_follows_sync() {
        let ctx = crate::fonts::context();
        for controls in [
            crate::ui::flanger_ui::probe_controls(),
            crate::ui::phaser_ui::probe_controls(),
        ] {
            let row = || {
                let mut name = "";
                let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                    name = crate::ui::chorus_ui::rate_face_row(ui, 1, &controls).0;
                });
                name
            };
            assert_eq!(row(), "Rate");
            effects::find_control(&controls, "Sync")
                .unwrap()
                .value
                .set(1.0);
            assert_eq!(row(), "Rate Division");
        }
    }

    /// A press on the face's background selects and a double-click opens the editor; a press
    /// on the curve away from a handle does neither. A bypassed face takes the inactive look.
    #[test]
    fn the_face_selects_and_opens_from_its_background_but_not_from_its_curve() {
        let (ctx, slot) = (crate::fonts::context(), compressor());
        let mut selected = None;
        let shapes = frame(&ctx, &slot, &mut selected, vec![]);
        let on_curve = square_graph(&shapes).min + egui::vec2(6.0, 6.0);
        let background = slot_rect(&ctx).left_bottom() + egui::vec2(40.0, -6.0);
        let click = |at, selected: &mut Option<u64>| {
            hover_and_click(&ctx, at, &mut |ui| draw(ui, &slot, selected));
        };
        click(on_curve, &mut selected);
        click(on_curve, &mut selected);
        assert_eq!((selected, editor_request(&ctx)), (None, None));
        click(background, &mut selected);
        assert_eq!(selected, Some(slot.id));
        click(background, &mut selected);
        assert_eq!(editor_request(&ctx), Some(slot.id));
    }

    /// The Wummsgeber's box is the standard size with its cycle view across the body and no
    /// parameter rows; a drag on a curve point sets the point's level and does not select.
    #[test]
    fn the_wummsgeber_box_is_its_cycle_view_and_a_point_drag_edits_without_selecting() {
        let (ctx, mut selected) = (crate::fonts::context(), None);
        let controls = crate::ui::wummsgeber_ui::probe_controls();
        let slot = bundled("Wummsgeber", crate::BUNDLED_WUMMSGEBER_ID, controls);
        let shapes = frame(&ctx, &slot, &mut selected, vec![]);
        assert_eq!(slot_rect(&ctx).size(), OUTER);
        assert!(text_rect(&shapes, "Rate").is_none(), "no parameter rows");
        let body = |r: &egui::epaint::RectShape| {
            (r.rect.size() - egui::vec2(150.0, 106.0)).abs().max_elem() < 1.0
        };
        let plot = shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Rect(r) if body(r) => Some(r.rect.shrink(6.0)),
                _ => None,
            })
            .expect("the cycle view across the body");
        let get = |n: &str| control(&slot, n).value.get();
        let (time, level) = (get("Shape Point 2 Time"), get("Shape Point 2 Level"));
        let at =
            plot.left_bottom() + egui::vec2(time * plot.width(), -level / 100.0 * plot.height());
        drag_up(&ctx, &slot, &mut selected, at);
        assert_ne!(get("Shape Point 2 Level"), level, "the point moved");
        assert_eq!(selected, None);
    }

    /// A drag of the Flanger's handle edits Feedback and does not select the box.
    #[test]
    fn a_drag_of_the_flanger_handle_edits_feedback_and_does_not_select() {
        use crate::ui::flanger_ui;
        let (ctx, mut selected) = (crate::fonts::context(), None);
        let controls = flanger_ui::probe_controls();
        let slot = bundled("Flanger", crate::BUNDLED_FLANGER_ID, controls);
        let square = square_graph(&frame(&ctx, &slot, &mut selected, vec![]));
        let feedback = control(&slot, "Feedback");
        let before = feedback.value.get();
        let handle = flanger_ui::handle_pos(control(&slot, "Delay").value.get(), feedback, square);
        drag_up(&ctx, &slot, &mut selected, handle);
        assert_ne!(feedback.value.get(), before, "the handle moved Feedback");
        assert_eq!(selected, None);
    }

    /// Bypassed, the box greys like any other and stays editable: it still selects and its
    /// knobs turn.
    #[test]
    fn a_bypassed_face_greys_the_box_but_still_selects_and_edits() {
        let (ctx, slot) = (crate::fonts::context(), compressor());
        slot.set_bypassed(true);
        let mut selected = None;
        let shapes = frame(&ctx, &slot, &mut selected, vec![]);
        assert!(has_fill(&shapes, ctx.global_style().visuals.faint_bg_color));

        let background = slot_rect(&ctx).left_bottom() + egui::vec2(40.0, -6.0);
        hover_and_click(&ctx, background, &mut |ui| draw(ui, &slot, &mut selected));
        assert_eq!(selected, Some(slot.id));

        let out = accent_frame(&ctx, vec![], &mut |ui| draw(ui, &slot, &mut selected));
        let label = find_text(&out.shapes, "ATK").unwrap();
        let knob = knob_beside(&out.shapes, label).unwrap().center();
        let amount = effects::find_control(&slot.controls, "Attack").unwrap();
        let before = amount.value.get();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let up = knob - egui::vec2(0.0, 20.0);
        for events in [
            vec![egui::Event::PointerMoved(knob)],
            vec![button(knob, true)],
            vec![egui::Event::PointerMoved(knob - egui::vec2(0.0, 10.0))],
            vec![egui::Event::PointerMoved(up)],
            vec![button(up, false)],
        ] {
            frame(&ctx, &slot, &mut selected, events);
        }
        assert_ne!(amount.value.get(), before, "the knob turned");
    }

    /// The face and the open editor window (an immediate viewport inside the root's pass) draw
    /// one slot: the level dot's hold advances once, the later drawing shows the first's.
    #[test]
    fn the_level_dot_advances_once_per_pass_when_the_window_draws_the_slot_too() {
        let (ctx, slot) = (crate::fonts::context(), compressor());
        // A viewport of its own, as eframe runs one: a pass count of its own.
        ctx.set_embed_viewports(false);
        egui::Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
            let input = egui::RawInput {
                viewport_id: viewport.ids.this,
                viewports: [(viewport.ids.this, Default::default())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            };
            crate::headless_frame::run_frame(ctx, input, |ui| (viewport.viewport_ui_cb)(ui));
        });
        let draw_face = |ui: &mut egui::Ui| crate::ui::compressor_ui::draw_face(ui, &slot);
        // One root pass: the window draws first hearing `window`, then the face hears `face`.
        let face_dot_x = |window: f32, face: f32| {
            let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                slot.readouts.set_input_level_db(Some(window));
                let viewport = egui::ViewportId::from_hash_of("editor window");
                ui.ctx()
                    .show_viewport_immediate(viewport, Default::default(), |ui, _| draw_face(ui));
                slot.readouts.set_input_level_db(Some(face));
                draw_face(ui);
            });
            let mut x = None;
            for clipped in &out.shapes {
                walk(&clipped.shape, &mut |shape| match shape {
                    egui::Shape::Circle(c) if c.radius == LEVEL_DOT_RADIUS => x = Some(c.center.x),
                    _ => {}
                });
            }
            x.expect("the face's level dot")
        };
        // The window is not always open: its viewport's pass count lags the root's.
        crate::headless_frame::run_frame(&ctx, Default::default(), |_| {});
        let held = face_dot_x(-30.0, -30.0);
        assert_eq!(
            face_dot_x(-30.0, -5.0),
            held,
            "a louder hit is not applied twice"
        );
    }

    fn parametric_eq() -> Arc<effects::EffectSlot> {
        let controls = crate::ui::parametric_eq_ui::probe_controls();
        bundled("Parametric EQ", crate::BUNDLED_PARAMETRIC_EQ_ID, controls)
    }

    /// One frame of a row of `slots` with `events`: its flattened shapes.
    fn row_frame(
        ctx: &egui::Context,
        slots: &[Arc<effects::EffectSlot>],
        events: Vec<egui::Event>,
    ) -> Vec<egui::Shape> {
        let out = accent_frame(ctx, events, &mut |ui| draw_slots(ui, slots, &mut None));
        let mut flat = Vec::new();
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| flat.push(shape.clone()));
        }
        flat
    }

    /// The band tokens drawn (a filled circle of the face's 12 px, or 14 px selected), band 1 first.
    fn tokens(shapes: &[egui::Shape]) -> Vec<(egui::Pos2, f32)> {
        shapes
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Circle(c)
                    if c.fill != egui::Color32::TRANSPARENT
                        && (c.radius == 6.0 || c.radius == 7.0) =>
                {
                    Some((c.center, c.radius))
                }
                _ => None,
            })
            .collect()
    }

    /// The EQ's face is two boxes and the gap wide, the next slot follows after the gap, and
    /// the panel's graph fills it with the compact tokens and no axis labels.
    #[test]
    fn the_eq_slot_is_two_boxes_wide_and_draws_the_graph_with_compact_tokens_and_no_labels() {
        let ctx = crate::fonts::context();
        let shapes = row_frame(&ctx, &[parametric_eq(), compressor()], vec![]);
        let gap = ctx.global_style().spacing.item_spacing.x;
        let rects = slot_rects(&ctx);
        assert_eq!(rects[0].size(), egui::vec2(2.0 * OUTER.x + gap, OUTER.y));
        assert_eq!(rects[1].min.x, rects[0].max.x + gap);
        let tokens = tokens(&shapes);
        assert_eq!(tokens.len(), 7);
        assert_eq!(tokens[0].1, 7.0, "the selected band");
        for label in ["100", "1k", "+8", "-8"] {
            assert!(text_rect(&shapes, label).is_none(), "{label}");
        }
        let graph = shapes.iter().find_map(|s| match s {
            egui::Shape::Rect(r) if (300.0..330.0).contains(&r.rect.width()) => Some(r.rect),
            _ => None,
        });
        assert_eq!(
            graph.unwrap().size(),
            egui::vec2(322.0, 106.0),
            "across the body"
        );
    }

    /// A drag on a token of the second of two EQ faces sets that band's Freq and Gain and
    /// nothing in the first (the faces' tokens have ids of their own); a right-click on it opens
    /// the band's type menu and not the slot's.
    #[test]
    fn a_face_token_drags_its_band_and_its_right_click_opens_the_type_menu_only() {
        let ctx = crate::fonts::context();
        let slots = [parametric_eq(), parametric_eq()];
        let at = tokens(&row_frame(&ctx, &slots, vec![]))[7 + 3].0;
        let read = |slot: &Arc<effects::EffectSlot>| {
            ["Band 4 Freq", "Band 4 Gain"].map(|n| {
                effects::find_control(&slot.controls, n)
                    .unwrap()
                    .value
                    .get()
            })
        };
        let before = read(&slots[1]);
        let button = |pos, button, pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Default::default(),
        };
        let primary = egui::PointerButton::Primary;
        let drag = |by: egui::Vec2| egui::Event::PointerMoved(at + by);
        for events in [
            vec![egui::Event::PointerMoved(at)],
            vec![button(at, primary, true)],
            vec![drag(egui::vec2(15.0, -8.0))],
            vec![drag(egui::vec2(30.0, -16.0))],
            vec![button(at + egui::vec2(30.0, -16.0), primary, false)],
        ] {
            row_frame(&ctx, &slots, events);
        }
        let after = read(&slots[1]);
        assert!(
            after[0] > before[0] && after[1] > before[1],
            "{before:?} {after:?}"
        );
        assert_eq!(read(&slots[0]), before, "the first face is untouched");

        let at = tokens(&row_frame(&ctx, &slots, vec![]))[7 + 3].0;
        let secondary = egui::PointerButton::Secondary;
        row_frame(
            &ctx,
            &slots,
            vec![egui::Event::PointerMoved(at), button(at, secondary, true)],
        );
        row_frame(&ctx, &slots, vec![button(at, secondary, false)]);
        let probe = egui::Id::new(EFFECT_SLOT_MENU_PROBE_ID);
        ctx.data_mut(|d| d.remove::<u64>(probe));
        let shapes = row_frame(&ctx, &slots, vec![]);
        assert!(text_rect(&shapes, "Off").is_some(), "the type menu");
        assert_eq!(
            ctx.data(|d| d.get_temp::<u64>(probe)),
            None,
            "not the slot's menu"
        );
    }
}
