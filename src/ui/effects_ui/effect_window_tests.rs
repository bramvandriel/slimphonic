//! Test-only: the effect and instrument wrapper windows: one bar and one tab rule, modal hide, owner accent.

use super::*;

pub(super) mod wrapper_one_bar {
    use super::*;
    use crate::clap_host::fake_plugin::{fake_effect, fake_instrument, FakeState};
    use crate::live_events::LiveEvent::{NoteOff, NoteOn};
    use crate::ui::panel_probe::probe_controls_from;

    const FAKE_ID: &str = "com.slimphonic.fake";

    fn fake_source() -> crate::plugin_source::PluginSource {
        crate::plugin_source::PluginSource::Clap {
            path: "/nowhere/fake.clap".into(),
            plugin_id: FAKE_ID.to_string(),
        }
    }

    fn state_with_gui(gui: bool) -> Arc<FakeState> {
        let state = Arc::new(FakeState::default());
        if gui {
            state.answers.lock_ignore_poison().push(c"clap.gui");
            state.gui_embeddable.store(true, Ordering::Relaxed);
        }
        state
    }

    /// An app with one effect wrapper open (on a Bus) on `tab`.
    fn effect_app(gui: bool, tab: crate::WrapperTab) -> SlimphonicApp {
        effect_app_with(state_with_gui(gui), tab)
    }

    /// `effect_app` with the fake plugin's `state`.
    pub(in crate::ui::effects_ui) fn effect_app_with(
        state: Arc<FakeState>,
        tab: crate::WrapperTab,
    ) -> SlimphonicApp {
        let (processor, controls) = fake_effect(state, "Fake");
        let slot =
            effects::EffectSlot::new("Fake".to_string(), fake_source(), controls, processor, None);
        let mut app = SlimphonicApp::for_test();
        let bus = app.add_track(crate::InstrumentKind::Bus);
        app.tracks[bus]
            .track
            .effects
            .edit(|chain| chain.push(slot.clone()));
        slot.show_editor.store(true, Ordering::Relaxed);
        *slot.wrapper_tab.lock_ignore_poison() = Some(tab);
        app
    }

    /// An app whose first track holds the fake effect (with `state`) on its MIDI effects chain,
    /// the editor open.
    pub(in crate::ui::effects_ui) fn midi_effect_app_with(state: Arc<FakeState>) -> SlimphonicApp {
        let (processor, controls) = fake_effect(state, "Fake");
        let slot =
            effects::EffectSlot::new("Fake".to_string(), fake_source(), controls, processor, None);
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_empty_instrument_track();
        app.tracks[idx]
            .track
            .midi_effects
            .edit(|chain| chain.push(slot.clone()));
        slot.show_editor.store(true, Ordering::Relaxed);
        app
    }

    /// An app whose first track holds the fake instrument, its editor open on `tab`.
    fn instrument_app(gui: bool, tab: crate::WrapperTab) -> SlimphonicApp {
        instrument_app_with(state_with_gui(gui), tab)
    }

    /// `instrument_app` with the fake plugin's `state`.
    pub(in crate::ui::effects_ui) fn instrument_app_with(
        state: Arc<FakeState>,
        tab: crate::WrapperTab,
    ) -> SlimphonicApp {
        let (instrument, controls) = fake_instrument(state, "Fake", 64);
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_empty_instrument_track();
        let track = &mut app.tracks[idx];
        track.track.set_instrument(Some(instrument));
        track.slot = InstrumentSlot::Plugin(Arc::new(InstrumentHandle {
            source: fake_source(),
            display_name: "Fake".to_string(),
            controls,
            sample_path: std::sync::Mutex::new(None),
            bar: Default::default(),
        }));
        track.view.show_editor = true;
        track.view.wrapper_tab = Some(tab);
        app
    }

    pub(in crate::ui::effects_ui) fn run_frames(
        ctx: &egui::Context,
        app: &mut SlimphonicApp,
        events: &[Vec<egui::Event>],
        draw: fn(&mut SlimphonicApp, &egui::Context),
    ) -> egui::FullOutput {
        let mut out = None;
        for (frame, events) in events.iter().enumerate() {
            let input = egui::RawInput {
                // Past the recreate cooldown never: no X11 window is made.
                time: Some(1.0 + frame as f64 * 0.01),
                events: events.clone(),
                ..Default::default()
            };
            out = Some(crate::headless_frame::run_frame(ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                draw(app, ctx)
            }));
        }
        out.unwrap()
    }

    pub(in crate::ui::effects_ui) fn draw_effects(app: &mut SlimphonicApp, ctx: &egui::Context) {
        app.any_gui_destroyed_at = Some(1.0);
        let _ = app.draw_effect_windows(ctx);
    }

    pub(in crate::ui::effects_ui) fn draw_instruments(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
    ) {
        app.any_gui_destroyed_at = Some(1.0);
        app.draw_instrument_windows(ctx);
    }

    /// The texts drawn, left to right, within the bar's height.
    fn bar_labels(out: &egui::FullOutput) -> Vec<String> {
        let mut found = Vec::new();
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.pos.y < WRAPPER_BAR_HEIGHT {
                        found.push((t.pos.x, t.galley.text().to_string()));
                    }
                }
            });
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.into_iter().map(|(_, t)| t).collect()
    }

    fn text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
        let mut found = None;
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == text {
                        found = Some(egui::Rect::from_min_size(t.pos, t.galley.size()));
                    }
                }
            });
        }
        found
    }

    #[test]
    fn a_key_still_down_when_the_instrument_editor_closes_ends_its_note() {
        let mut app = instrument_app(false, crate::WrapperTab::Generic);
        app.selection = crate::Selection::single(app.tracks[0].id);
        app.midi.set_routes(app.live_routes());
        let view = &mut app.tracks[0].view;
        let held = &mut view.wrapper_keyboard_held_notes;
        app.midi.keyboard().press(held, egui::Key::A, Some(60));
        view.show_editor = false;
        run_frames(
            &crate::fonts::context(),
            &mut app,
            &[vec![]],
            draw_instruments,
        );
        let events: Vec<_> = std::iter::from_fn(|| app.tracks[0].track.pop_live_event()).collect();
        assert!(
            matches!(
                events[..],
                [NoteOn { note: 60, .. }, NoteOff { note: 60, .. }]
            ),
            "{events:?}"
        );
    }

    #[test]
    fn an_effect_wrapper_s_bar_reads_the_same_on_the_native_and_generic_tabs() {
        // The size pill reads the remembered GUI scale; another test may set one.
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            crate::headless_frame::draw_viewports_in_the_frame(&ctx);
            let frames = [vec![], vec![]];
            let mut bars = Vec::new();
            for tab in [crate::WrapperTab::Native, crate::WrapperTab::Generic] {
                let mut app = effect_app(true, tab);
                let out = run_frames(&ctx, &mut app, &frames, draw_effects);
                bars.push(bar_labels(&out));
            }
            assert_eq!(bars[0], bars[1], "the bar changed with the tab");
            assert!(bars[0].contains(&"Size: auto".to_string()), "{:?}", bars[0]);
            assert!(
                bars[0].contains(&icons::KEYBOARD.to_string()),
                "{:?}",
                bars[0]
            );
        });
    }

    #[test]
    fn an_instrument_wrapper_s_bar_reads_the_same_on_the_native_and_generic_tabs() {
        // The size pill reads the remembered GUI scale; another test may set one.
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            crate::headless_frame::draw_viewports_in_the_frame(&ctx);
            let frames = [vec![], vec![]];
            let mut bars = Vec::new();
            for tab in [crate::WrapperTab::Native, crate::WrapperTab::Generic] {
                let mut app = instrument_app(true, tab);
                let out = run_frames(&ctx, &mut app, &frames, draw_instruments);
                bars.push(bar_labels(&out));
            }
            assert_eq!(bars[0], bars[1], "the bar changed with the tab");
            assert!(bars[0].contains(&"Size: auto".to_string()), "{:?}", bars[0]);
            assert!(
                !bars[0].iter().any(|t| t.starts_with("Claim MIDI")),
                "Claim MIDI left the bar: {:?}",
                bars[0]
            );
        });
    }

    #[test]
    fn a_plugin_without_a_native_gui_has_no_size_or_keys_pill() {
        // The size pill reads the remembered GUI scale; another test may set one.
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = effect_app(false, crate::WrapperTab::Generic);
            let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_effects);
            let bar = bar_labels(&out);
            assert!(!bar.contains(&"Size: auto".to_string()), "{bar:?}");
            assert!(!bar.contains(&icons::KEYBOARD.to_string()), "{bar:?}");
            let mut app = instrument_app(false, crate::WrapperTab::Generic);
            let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_instruments);
            let bar = bar_labels(&out);
            assert!(!bar.contains(&"Size: auto".to_string()), "{bar:?}");
            assert!(!bar.contains(&icons::KEYBOARD.to_string()), "{bar:?}");
        });
    }

    #[test]
    fn claim_midi_sits_under_keep_on_one_core_on_an_instrument_s_generic_tab_only() {
        let ctx = crate::fonts::context();
        let mut app = instrument_app(true, crate::WrapperTab::Generic);
        let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_instruments);
        let core = text_rect(&out, "Keep on one core").expect("Keep on one core");
        let claim = text_rect(&out, "Claim MIDI device:").expect("Claim MIDI on the Generic tab");
        assert!(claim.top() >= core.bottom(), "{claim:?} under {core:?}");
        let mut app = instrument_app(true, crate::WrapperTab::Native);
        let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_instruments);
        assert_eq!(
            text_rect(&out, "Claim MIDI device:"),
            None,
            "not on the Native tab"
        );
        let mut app = effect_app(true, crate::WrapperTab::Generic);
        let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_effects);
        assert_eq!(
            text_rect(&out, "Claim MIDI device:"),
            None,
            "never on an effect"
        );
    }

    fn press(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]
    }

    /// A pick in the Claim MIDI dropdown of the Generic tab's own row still makes the claim action.
    #[test]
    fn a_pick_in_the_generic_tab_s_claim_row_returns_the_claim_action() {
        let ctx = crate::fonts::context();
        let devices = [ClaimDevice {
            id: crate::midi::DeviceId::new("test-device"),
            label: "Keys".to_string(),
            present: true,
        }];
        let mut action = None;
        let mut run = |events: Vec<egui::Event>| {
            crate::headless_frame::run_frame(
                &ctx,
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        let mut claim = |ui: &mut egui::Ui| {
                            action = draw_claim_picker(ui, 7, &[], &devices, BarLayer::Plain)
                                .or(action.take());
                        };
                        draw_generic_panel(
                            ui,
                            &[],
                            None,
                            &PluginFacts::default(),
                            None,
                            Some(true),
                            None,
                            false,
                            Some(&mut claim),
                        );
                    });
                },
            )
        };
        let out = run(vec![]);
        let combo = text_rect(&out, "Claim MIDI device:")
            .expect("the row")
            .center()
            + egui::vec2(120.0, 0.0);
        run(press(combo, true));
        run(press(combo, false));
        let out = run(vec![]);
        let item = text_rect(&out, "Keys")
            .expect("the dropdown is open")
            .center();
        run(press(item, true));
        run(press(item, false));
        let action = action.expect("a claim action");
        assert!(action.on && action.track_id == 7);
    }

    /// One frame of an instrument's Generic tab with `events`, the key the strip reported.
    fn strip_frame(
        ctx: &egui::Context,
        track: &crate::audio::TrackHandle,
        events: Vec<egui::Event>,
    ) -> (Option<u8>, egui::Rect, egui::Rect) {
        let mut held_note = false;
        let mut out = (None, egui::Rect::NOTHING, egui::Rect::NOTHING);
        let _ = crate::headless_frame::run_frame(
            ctx,
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 500.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let controls =
                        probe_controls_from((0..60).map(|i| (["P"; 60][i], 0.0, 1.0, 0.5)));
                    let drawn = draw_generic_panel(
                        ui,
                        &controls,
                        None,
                        &PluginFacts::default(),
                        Some((track, &mut held_note)),
                        Some(true),
                        None,
                        false,
                        None,
                    );
                    out = (drawn.head.held_key, drawn.list.unwrap(), ui.min_rect());
                });
            },
        );
        out
    }

    #[test]
    fn an_instrument_s_generic_tab_ends_in_a_keyboard_pane_that_plays_the_track() {
        let ctx = crate::fonts::context();
        let track = Arc::new(crate::audio::TrackHandle::new(1));
        let (none, list, used) = strip_frame(&ctx, &track, vec![]);
        assert_eq!(none, None);
        assert!(
            used.bottom() > list.bottom(),
            "the strip sits under the list"
        );
        // The strip's rect: the band under the list. Press two white keys in turn.
        let y = used.bottom() - 4.0;
        let left = egui::pos2(used.left() + 30.0, y);
        let right = egui::pos2(used.left() + 200.0, y);
        let mut held = None;
        let mut step = |events| {
            let (key, ..) = strip_frame(&ctx, &track, events);
            crate::app_clip_preview::step_strip_key(&mut held, &track, key);
            key
        };
        step(press(left, false));
        let first = step(press(left, true)).expect("a key under the pointer");
        let second = step(vec![egui::Event::PointerMoved(right)]).expect("the dragged-to key");
        assert_ne!(first, second);
        let after_release = step(press(right, false));
        assert_eq!(after_release, None);
        let events: Vec<_> = std::iter::from_fn(|| track.pop_live_event()).collect();
        let note = |n| (n, 100u8);
        let (a, b) = (note(first), note(second));
        assert_eq!(
            events,
            [
                NoteOn {
                    note: a.0,
                    velocity: a.1,
                    channel: 0
                },
                NoteOff {
                    note: a.0,
                    channel: 0
                },
                NoteOn {
                    note: b.0,
                    velocity: b.1,
                    channel: 0
                },
                NoteOff {
                    note: b.0,
                    channel: 0
                },
            ]
        );
    }

    #[test]
    fn an_effect_s_generic_tab_has_no_keyboard_pane() {
        let ctx = crate::fonts::context();
        let mut drawn = DrawnRows::default();
        let mut used = egui::Rect::NOTHING;
        let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                drawn = draw_generic_panel(
                    ui,
                    &probe_controls_from([("A", 0.0, 1.0, 0.5)]),
                    None,
                    &PluginFacts::default(),
                    None,
                    Some(true),
                    None,
                    false,
                    None,
                );
                used = ui.min_rect();
            });
        });
        assert_eq!(drawn.head.held_key, None);
        let list = drawn.list.unwrap();
        assert!(used.bottom() <= list.bottom() + 1.0, "{used:?} {list:?}");
    }

    /// The claim row sits inside the narrowest wrapper's width, whatever the claim summary says.
    #[test]
    fn the_claim_row_fits_the_narrowest_wrapper_s_generic_tab() {
        use crate::midi::routing::MidiClaim;
        let ctx = crate::fonts::context();
        let long = vec![
            MidiClaim {
                device: crate::midi::DeviceId::new("A very long controller name:Port 1"),
            },
            MidiClaim {
                device: crate::midi::DeviceId::new("Pad"),
            },
        ];
        let mut right = 0.0;
        let _ = crate::headless_frame::run_frame(
            &ctx,
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(MIN_WRAPPER_WIDTH, 300.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.horizontal(|ui| {
                        draw_claim_picker(ui, 1, &long, &[], BarLayer::Plain);
                        right = ui.min_rect().right();
                    });
                });
            },
        );
        assert!(
            right <= MIN_WRAPPER_WIDTH - CENTRAL_PANEL_MARGIN,
            "ends at {right}"
        );
    }
}

mod wrapper_consistency {
    use super::*;
    use crate::ui::panel_probe::{probe_controls_from, probe_effect_slot};

    fn texts(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect()
    }

    fn bypass_toggles_drawn() -> usize {
        BYPASS_TOGGLES_DRAWN.with(|n| n.get())
    }

    #[test]
    fn the_first_tab_is_native_for_a_gui_and_slimphonic_for_our_own_panel() {
        assert_eq!(wrapper_first_tab(true, false), Some("Native"));
        assert_eq!(wrapper_first_tab(false, true), Some("Slimphonic"));
        assert_eq!(wrapper_first_tab(true, true), Some("Native"));
        assert_eq!(wrapper_first_tab(false, false), None, "Generic alone");
        assert_eq!(
            default_wrapper_tab(Some("Slimphonic")),
            crate::WrapperTab::Native
        );
        assert_eq!(default_wrapper_tab(None), crate::WrapperTab::Generic);
    }

    /// A bundled effect on a track with its editor open, drawn like the app does.
    fn bundled_effect_slot(dir: &str, file: &str) -> Arc<effects::EffectSlot> {
        let path = crate::plugin_library::bundled_clap(dir, file);
        let info = crate::clap_host::plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the bundled plugin");
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let track = app.add_track_with_name("Bass".into());
        let handle = app.tracks[track].track.clone();
        app.add_effect_to_chain(
            &handle.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(info)),
        );
        let slot = handle.effects.snapshot()[0].clone();
        assert!(slot.source.bundled_kind().is_some());
        slot.show_editor.store(true, Ordering::Relaxed);
        slot
    }

    fn editor_frame(slot: &Arc<effects::EffectSlot>, facts: &PluginFacts) -> Vec<String> {
        let ctx = crate::fonts::context();
        let mut placements = WindowPlacements::default();
        let mut out = None;
        for _ in 0..2 {
            out = Some(crate::headless_frame::run_frame(
                &ctx,
                Default::default(),
                |ui| {
                    let ctx = &ui.ctx().clone();
                    let _ = draw_effect_editor_window(
                        ctx,
                        slot,
                        48_000,
                        120.0,
                        0,
                        crate::span_edit::SnapGrid::new(
                            4,
                            crate::time_signature::TimeSignature::COMMON,
                        ),
                        None,
                        Some(crate::RouteTarget::Master),
                        effect_owner_accent(None, &ctx.global_style().visuals),
                        &SourcePicks::default(),
                        &mut placements,
                        facts,
                        None,
                        EffectWindowKeys::default(),
                        false,
                    );
                },
            ));
        }
        texts(&out.unwrap()).into_iter().map(|(t, _)| t).collect()
    }

    /// A window's bar floor follows what its bar draws: a bundled effect is its panel plus the
    /// chrome (the Flanger) unless a source picker (the Gate's, on a track's chain) widens the
    /// bar; a third-party effect without a GUI gets the same computed floor; a bundled
    /// instrument without a GUI has no Mix knob, so the Piano is its panel plus the chrome.
    #[test]
    fn a_window_s_bar_floor_follows_what_the_bar_holds() {
        let track = Some(crate::RouteTarget::Master);
        let flanger = bundled_effect_slot("slimphonic_flanger", "flanger.clap");
        let gate = bundled_effect_slot("slimphonic_gate", "gate.clap");
        let third_party = probe_effect_slot("Fx", probe_controls_from([("Mix", 0.0, 1.0, 0.5)]));
        assert!(gate.has_sidechain_port() && !flanger.has_input(SlotInput::Sidechain));
        for (slot, owner, floor) in [
            (&flanger, track, bar_floor(false, true, 0)),
            (&gate, None, bar_floor(false, true, 0)),
            (&gate, track, bar_floor(false, true, 1)),
            (&third_party, track, bar_floor(false, true, 0)),
        ] {
            assert_eq!(effect_bar_floor(slot, owner, false), floor);
        }
        let panel = super::super::super::flanger_ui::measure_panel_size().x;
        let flanger_window = dedicated_effect_window_size(
            flanger.source.bundled_kind().unwrap(),
            bar_floor(false, true, 0),
        );
        assert_eq!(flanger_window.size[0], panel + 2.0 * CENTRAL_PANEL_MARGIN);

        let piano = super::super::super::piano_ui::measure_panel_size();
        let piano_window = wrapper_window_size(piano, bar_floor(false, false, 0));
        assert_eq!(
            piano_window.x,
            piano.x + 2.0 * CENTRAL_PANEL_MARGIN,
            "{piano:?}"
        );
        assert!(piano_window.x < MIN_WRAPPER_WIDTH, "{piano_window:?}");
    }

    #[test]
    fn a_bundled_effect_gets_slimphonic_and_generic_tabs_and_no_bypass() {
        let slot = bundled_effect_slot("slimphonic_wummsgeber", "wummsgeber.clap");
        let facts = PluginFacts {
            format: "CLAP",
            version: Some("9.9".into()),
            ..PluginFacts::default()
        };
        let before = bypass_toggles_drawn();
        let shown = editor_frame(&slot, &facts);
        assert!(shown.iter().any(|t| t == "Slimphonic"), "{shown:?}");
        assert!(shown.iter().any(|t| t == "Generic"), "{shown:?}");
        assert!(!shown.iter().any(|t| t == "Native"), "{shown:?}");
        assert!(
            !shown.iter().any(|t| t.starts_with("CLAP · 9.9")),
            "our own panel first: {shown:?}"
        );
        assert_eq!(
            bypass_toggles_drawn(),
            before,
            "no Bypass in the effect wrapper"
        );

        // The Generic tab is the plain list, facts line first; still no Bypass of the slot's.
        *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
        let bypass_params = slot
            .controls
            .iter()
            .filter(|c| row_kind(c.flags()) == RowKind::Bypass && !c.flags().hidden())
            .count();
        let before = bypass_toggles_drawn();
        let shown = editor_frame(&slot, &facts);
        assert!(
            shown.iter().any(|t| t.starts_with("CLAP · 9.9")),
            "{shown:?}"
        );
        assert_eq!(
            bypass_toggles_drawn() - before,
            2 * bypass_params,
            "two frames"
        );
    }

    /// One header row of the MIDI and audio effects pane over a few frames, clicking at `click`
    /// (press and release on frames of their own); returns the bypass radio's rect.
    fn header_frames(slot: &effects::EffectSlot, click: Option<egui::Pos2>) -> egui::Rect {
        let ctx = crate::fonts::context();
        let mut bypass = egui::Rect::NOTHING;
        let presses: Vec<Option<bool>> = match click {
            Some(_) => vec![None, Some(true), Some(false), None],
            None => vec![None, None],
        };
        for (frame, pressed) in presses.into_iter().enumerate() {
            let mut events = Vec::new();
            if let (Some(pos), Some(pressed)) = (click, pressed) {
                events.push(egui::Event::PointerMoved(pos));
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            let input = egui::RawInput {
                time: Some(frame as f64 * 0.05),
                events,
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.set_width(150.0);
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            bypass = draw_header_controls(ui, slot, None).bypass;
                        });
                    });
                });
            });
        }
        bypass
    }

    #[test]
    fn the_slot_headers_radio_toggles_bypass() {
        let slot = probe_effect_slot("Fx", probe_controls_from([("Drive", 0.0, 1.0, 0.5)]));
        let before = bypass_toggles_drawn();
        let rect = header_frames(&slot, None);
        assert!(
            bypass_toggles_drawn() > before,
            "the pane's header draws the radio"
        );
        assert!(!slot.is_bypassed());
        header_frames(&slot, Some(rect.center()));
        assert!(slot.is_bypassed(), "a click bypasses");
        header_frames(&slot, Some(rect.center()));
        assert!(!slot.is_bypassed(), "a second click enables");
    }

    struct GenericFrame {
        drawn: DrawnRows,
        panel: egui::Rect,
        texts: Vec<(String, egui::Rect)>,
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    const ACCENT: egui::Color32 = egui::Color32::from_rgb(200, 60, 60);

    /// The Generic tab of an instrument in a 460 pt window, inside the plugin visuals.
    fn generic_frame(controls: &[effects::EffectControl]) -> GenericFrame {
        let track = crate::audio::TrackHandle::new(1);
        let facts = PluginFacts {
            format: "CLAP",
            version: Some("1.0".into()),
            ..PluginFacts::default()
        };
        let ctx = crate::fonts::context();
        let mut held = false;
        let mut drawn = DrawnRows::default();
        let mut panel = egui::Rect::NOTHING;
        let mut out = None;
        for frame in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(460.0, 400.0),
                )),
                time: Some(frame as f64 * 0.05),
                ..Default::default()
            };
            out = Some(crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.scope(|ui| {
                        *ui.visuals_mut() = theme::plugin_visuals(ACCENT);
                        panel = ui.max_rect();
                        drawn = draw_generic_panel(
                            ui,
                            controls,
                            None,
                            &facts,
                            Some((&track, &mut held)),
                            Some(true),
                            None,
                            false,
                            None,
                        );
                    });
                });
            }));
        }
        let out = out.unwrap();
        GenericFrame {
            drawn,
            panel,
            texts: texts(&out),
            shapes: out.shapes,
        }
    }

    fn named(names: &[&str]) -> Vec<effects::EffectControl> {
        probe_controls_from(names.iter().map(|n| (*n, 0.0, 1.0, 0.5)))
    }

    #[test]
    fn a_separator_sits_under_the_facts_line_and_another_above_the_parameters() {
        let frame = generic_frame(&named(&["Alpha", "Beta"]));
        let facts = frame
            .texts
            .iter()
            .find(|(t, _)| t.starts_with("CLAP · 1.0"))
            .expect("facts line")
            .1;
        let first_row = frame.drawn.rects[0].name;
        let between = |y: f32| y > facts.bottom() && y < first_row.top();
        let separators: Vec<_> = frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::LineSegment { points, stroke }
                    if stroke.width > 0.0 && points[0].y == points[1].y && between(points[0].y) =>
                {
                    Some((points[0].x, points[1].x))
                }
                _ => None,
            })
            .collect();
        assert_eq!(separators.len(), 2, "{separators:?}");
        for (a, b) in separators {
            assert!(
                (b - a).abs() >= frame.panel.width() - 1.0,
                "spans the panel: {a} {b} {:?}",
                frame.panel
            );
        }
    }

    #[test]
    fn names_sit_left_and_the_sliders_line_up_at_the_right_edge() {
        let controls = named(&["A", "A much longer parameter name", "Mid name"]);
        let frame = generic_frame(&controls);
        let rects = &frame.drawn.rects;
        assert_eq!(rects.len(), 3);
        let right = frame.panel.right();
        for r in rects {
            assert!(
                (r.name.left() - frame.panel.left()).abs() <= 0.5,
                "name left-aligned: {r:?}"
            );
            assert!(
                (r.column.right() - right).abs() <= 0.5,
                "column flush right: {r:?} vs {right}"
            );
            assert!(r.name.right() <= r.column.left(), "{r:?}");
        }
        let lefts: Vec<f32> = rects.iter().map(|r| r.widget.left()).collect();
        let rights: Vec<f32> = rects.iter().map(|r| r.widget.right()).collect();
        assert!(
            lefts.iter().all(|&x| (x - lefts[0]).abs() <= 0.5),
            "{lefts:?}"
        );
        assert!(
            rights.iter().all(|&x| (x - rights[0]).abs() <= 0.5),
            "{rights:?}"
        );
        assert!((rights[0] - right).abs() <= 1.0, "{rights:?} vs {right}");
    }

    #[test]
    fn a_module_rows_slider_lines_up_with_the_flat_rows() {
        let controls = named(&["Flat", "In module"]);
        controls[1].set_meta(effects::ControlMeta {
            module: Arc::from("Stage"),
            flags: effects::ControlFlags::DEFAULT,
            step_count: 0,
        });
        let frame = generic_frame(&controls);
        let [flat, module] = [frame.drawn.rects[0], frame.drawn.rects[1]];
        assert!(
            module.name.left() > flat.name.left(),
            "indented under its header"
        );
        assert!((module.widget.left() - flat.widget.left()).abs() <= 0.5);
        assert!((module.widget.right() - flat.widget.right()).abs() <= 0.5);
    }

    /// Every text drawn (facts line, Test Note, module header, names, values) in the plain
    /// light grey; the slider handles keep the accent.
    #[test]
    fn every_text_is_plain_grey_and_only_the_handles_keep_the_accent() {
        let controls = named(&["Flat", "In module"]);
        controls[1].set_meta(effects::ControlMeta {
            module: Arc::from("Stage"),
            flags: effects::ControlFlags::DEFAULT,
            step_count: 0,
        });
        let frame = generic_frame(&controls);
        let grey = theme::plain_text_color();
        let mut seen = Vec::new();
        for shape in &frame.shapes {
            if let egui::Shape::Text(t) = &shape.shape {
                // The keyboard pane's octave labels are the strip's own.
                let text = t.galley.text();
                if text.len() == 2
                    && text.starts_with('C')
                    && text.ends_with(|c: char| c.is_ascii_digit())
                {
                    continue;
                }
                for section in &t.galley.job.sections {
                    let color = t.override_text_color.unwrap_or(
                        if section.format.color == egui::Color32::PLACEHOLDER {
                            t.fallback_color
                        } else {
                            section.format.color
                        },
                    );
                    assert_eq!(color, grey, "{:?} is {color:?}", t.galley.text());
                }
                seen.push(t.galley.text().to_string());
            }
        }
        for wanted in [
            "CLAP · 1.0",
            "Test Note (hold)",
            "Stage",
            "Flat",
            "In module",
            "0.5",
        ] {
            assert!(
                seen.iter().any(|t| t.starts_with(wanted)),
                "{wanted:?} not drawn: {seen:?}"
            );
        }
        let accent_handles = frame
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Circle(c) if c.stroke.color == ACCENT))
            .count();
        assert_eq!(accent_handles, 2, "one accent handle per slider");
    }
}

mod wrapper_modal_hide {
    use super::*;
    use crate::clap_host::fake_plugin::{fake_effect, fake_instrument, FakeState};

    fn fake_source() -> crate::plugin_source::PluginSource {
        crate::plugin_source::PluginSource::Clap {
            path: "/nowhere/fake.clap".into(),
            plugin_id: "com.slimphonic.fake".to_string(),
        }
    }

    fn effect_app() -> SlimphonicApp {
        let (processor, controls) = fake_effect(Arc::new(FakeState::default()), "Fake");
        let slot =
            effects::EffectSlot::new("Fake".to_string(), fake_source(), controls, processor, None);
        let mut app = SlimphonicApp::for_test();
        let bus = app.add_track(crate::InstrumentKind::Bus);
        app.tracks[bus]
            .track
            .effects
            .edit(|chain| chain.push(slot.clone()));
        slot.show_editor.store(true, Ordering::Relaxed);
        app
    }

    fn instrument_app() -> SlimphonicApp {
        let (instrument, controls) = fake_instrument(Arc::new(FakeState::default()), "Fake", 64);
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_empty_instrument_track();
        let track = &mut app.tracks[idx];
        track.track.set_instrument(Some(instrument));
        track.slot = InstrumentSlot::Plugin(Arc::new(InstrumentHandle {
            source: fake_source(),
            display_name: "Fake".to_string(),
            controls,
            sample_path: std::sync::Mutex::new(None),
            bar: Default::default(),
        }));
        track.view.show_editor = true;
        app
    }

    /// One frame; the visibility commands it carried (embedded wrapper viewports report
    /// theirs with the root's).
    fn frame(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        modal: bool,
        effect: bool,
    ) -> Vec<egui::ViewportCommand> {
        let input = egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.any_gui_destroyed_at = Some(1.0);
            if modal {
                super::super::super::window_placement::note_modal_dialog(ctx);
            }
            if effect {
                let _ = app.draw_effect_windows(ctx);
            } else {
                app.draw_instrument_windows(ctx);
            }
        });
        out.viewport_output
            .values()
            .flat_map(|v| v.commands.iter().cloned())
            .filter(|c| matches!(c, egui::ViewportCommand::Visible(_)))
            .collect()
    }

    fn check(effect: bool) {
        let ctx = crate::fonts::context();
        let mut app = if effect {
            effect_app()
        } else {
            instrument_app()
        };
        let shown = egui::ViewportCommand::Visible(true);
        let hidden = egui::ViewportCommand::Visible(false);
        assert_eq!(frame(&mut app, &ctx, false, effect), vec![shown.clone()]);
        assert!(frame(&mut app, &ctx, false, effect).is_empty());
        assert_eq!(frame(&mut app, &ctx, true, effect), vec![hidden]);
        assert!(frame(&mut app, &ctx, true, effect).is_empty());
        let mut after = Vec::new();
        for _ in 0..3 {
            after.extend(frame(&mut app, &ctx, false, effect));
        }
        assert_eq!(after, vec![shown], "shown again once, without a Focus");
    }

    #[test]
    fn an_instrument_wrapper_hides_for_a_modal_dialog_and_returns_once() {
        check(false);
    }

    #[test]
    fn an_effect_wrapper_hides_for_a_modal_dialog_and_returns_once() {
        check(true);
    }

    #[test]
    fn a_wrapper_opened_under_a_modal_dialog_is_created_visible_once_it_is_answered() {
        for (effect, mut app) in [(false, instrument_app()), (true, effect_app())] {
            let ctx = crate::fonts::context();
            // The last one is the pass after the answer. A created wrapper sends its state.
            for modal in [true, true, false] {
                assert_eq!(frame(&mut app, &ctx, modal, effect), vec![], "no window");
            }
            let shown = vec![egui::ViewportCommand::Visible(true)];
            assert_eq!(frame(&mut app, &ctx, false, effect), shown);
        }
    }

    #[test]
    fn a_modal_hide_does_not_start_the_hidden_editor_destroy_clock() {
        let ctx = crate::fonts::context();
        let mut app = instrument_app();
        frame(&mut app, &ctx, false, false);
        frame(&mut app, &ctx, true, false);
        frame(&mut app, &ctx, true, false);
        assert_eq!(app.tracks[0].view.gui_hidden_since, None);
        assert!(app.tracks[0].view.show_editor);
    }
}

mod effect_owner_accent {
    use super::*;

    /// An app on the fake backend, so Master has a chain.
    fn app_on_fake() -> SlimphonicApp {
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        SlimphonicApp::new(crate::fonts::context(), Some(engine), None)
    }

    fn bundled_gate() -> crate::AnyPluginInfo {
        let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the bundled Gate");
        crate::AnyPluginInfo::from_arc(Arc::new(info))
    }

    /// The colour of the open tab's label (`tab`) in the effect windows the
    /// app draws: the window's accent.
    fn open_tab_colour(app: &mut SlimphonicApp, tab: &str) -> egui::Color32 {
        let ctx = crate::fonts::context();
        let mut out = None;
        for _ in 0..2 {
            out = Some(crate::headless_frame::run_frame(
                &ctx,
                Default::default(),
                |ui| {
                    let ctx = &ui.ctx().clone();
                    let _ = app.draw_effect_windows(ctx);
                },
            ));
        }
        let mut colour = None;
        for s in &out.unwrap().shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == tab {
                        colour = Some(t.galley.job.sections[0].format.color);
                    }
                }
            });
        }
        colour.expect("the open tab's label")
    }

    #[test]
    fn reloading_an_effect_keeps_its_slot_id_its_editor_and_every_parameter_value() {
        crate::settings::with_temp_config_home(|| {
            // No engine: the parameter values reach the plugin by the offline flush, as a project
            // save does.
            let mut app = SlimphonicApp::for_test();
            let bass = app.add_track_with_name("Bass".into());
            let handle = app.tracks[bass].track.clone();
            app.add_effect_to_chain(&handle.effects, &bundled_gate());
            let old = handle.effects.snapshot()[0].clone();
            old.show_editor.store(true, Ordering::Relaxed);
            for (i, control) in old.controls.iter().enumerate() {
                let range = control.range.clone();
                let (lo, hi) = (range.min(), range.max());
                control
                    .value
                    .set(lo + (hi - lo) * (0.3 + 0.1 * (i % 5) as f32));
            }
            // The host owns the follow-the-source param; it is not the user's value.
            let user_values = |slot: &Arc<crate::effects::EffectSlot>| -> Vec<(String, f32)> {
                slot.controls
                    .iter()
                    .filter(|c| &*c.name() != crate::effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM)
                    .map(|c| (c.name().to_string(), c.value.get()))
                    .collect()
            };
            let before = user_values(&old);
            app.reload_effect(crate::EffectChainId::Track(app.tracks[bass].id), old.id);
            let slots = handle.effects.snapshot();
            assert_eq!(slots.len(), 1);
            let new = &slots[0];
            assert!(!Arc::ptr_eq(new, &old), "a new instance");
            assert_eq!(new.id, old.id, "the same slot id");
            assert!(
                new.show_editor.load(Ordering::Relaxed),
                "the editor stays open"
            );
            let after = user_values(new);
            assert_eq!(after.len(), before.len());
            for ((name, was), (_, now)) in before.iter().zip(&after) {
                assert!((was - now).abs() < 1e-4, "{name}: {was} became {now}");
            }
            assert_eq!(app.status.text(), Some("Reloaded Gate"));
        });
    }

    #[test]
    fn a_plugin_the_user_keeps_awake_loads_with_the_sleep_flag_off() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_on_fake();
            let gate = bundled_gate();
            app.web_catalog
                .prefs
                .set_may_sleep(&gate.key(), false)
                .unwrap();
            let bass = app.add_track_with_name("Bass".into());
            let handle = app.tracks[bass].track.clone();
            app.add_effect_to_chain(&handle.effects, &gate);
            assert!(handle.effects.snapshot()[0].readouts.keep_awake());
        });
    }

    /// Its audio is always quiet and the notes it sends are not counted, so the host never
    /// puts a MIDI effect to sleep, whatever the user's sleep setting for the plugin.
    #[test]
    fn a_plugin_on_the_midi_chain_loads_kept_awake_though_the_user_lets_it_sleep() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_on_fake();
            let gate = bundled_gate();
            assert!(app.web_catalog.prefs.may_sleep(&gate.key()));
            let bass = app.add_track_with_name("Bass".into());
            let handle = app.tracks[bass].track.clone();
            app.add_effect_to_chain(&handle.midi_effects, &gate);
            app.add_effect_to_chain(&handle.effects, &gate);
            assert!(handle.midi_effects.snapshot()[0].readouts.keep_awake());
            assert!(
                !handle.effects.snapshot()[0].readouts.keep_awake(),
                "on the audio chain it may sleep as before"
            );
        });
    }

    /// A MIDI-chain slot is always kept awake, so its Generic tab offers no sleep
    /// checkbox; an audio-chain slot's still does.
    #[test]
    fn a_midi_chain_slots_wrapper_has_no_sleep_checkbox_and_an_audio_ones_still_has() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
            let bass = app.add_track_with_name("Bass".into());
            let handle = app.tracks[bass].track.clone();
            for (chain, offered) in [(&handle.midi_effects, false), (&handle.effects, true)] {
                app.add_effect_to_chain(chain, &bundled_gate());
                let slot = chain.snapshot()[0].clone();
                slot.show_editor.store(true, Ordering::Relaxed);
                *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
                let ctx = crate::fonts::context();
                let mut out = None;
                for _ in 0..2 {
                    out = Some(crate::headless_frame::run_frame(
                        &ctx,
                        Default::default(),
                        |ui| {
                            let ctx = &ui.ctx().clone();
                            let _ = app.draw_effect_windows(ctx);
                        },
                    ));
                }
                let mut texts = Vec::new();
                for s in &out.unwrap().shapes {
                    crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                        if let egui::Shape::Text(t) = shape {
                            texts.push(t.galley.text().to_string());
                        }
                    });
                }
                assert!(texts.iter().any(|t| t == "Reload plugin"), "{texts:?}");
                let sleep = texts.iter().any(|t| t == "May be put to sleep when silent");
                assert_eq!(sleep, offered, "{:?} chain: {texts:?}", chain.role());
                slot.show_editor.store(false, Ordering::Relaxed);
            }
        });
    }

    /// The GUI's latency refresh reaches a MIDI-chain slot as it does an audio one: the
    /// chain's total, which the engine adds to the instrument's latency, is the plugin's.
    #[test]
    fn the_latency_refresh_gives_a_midi_chain_slot_the_latency_its_plugin_reports() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_on_fake();
            let path = crate::plugin_library::bundled_clap(
                "slimphonic_transient_shaper",
                "transient_shaper.clap",
            );
            let info = crate::clap_host::plugins_in_file(&path)
                .unwrap_or_default()
                .into_iter()
                .next()
                .expect("the bundled Transient Shaper");
            let shaper = crate::AnyPluginInfo::from_arc(Arc::new(info));
            let bass = app.add_track_with_name("Bass".into());
            let handle = app.tracks[bass].track.clone();
            app.add_effect_to_chain(&handle.midi_effects, &shaper);
            app.add_effect_to_chain(&handle.effects, &shaper);
            app.refresh_latency_caches();
            let audio = handle.effects.total_latency_samples();
            assert_eq!(audio, 72, "1.5 ms of lookahead at 48 kHz");
            assert_eq!(handle.midi_effects.total_latency_samples(), audio);
        });
    }

    #[test]
    fn a_track_effects_window_takes_the_tracks_colour_and_follows_a_change() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_on_fake();
            let bass = app.add_track_with_name("Bass".into());
            let handle = app.tracks[bass].track.clone();
            app.add_effect_to_chain(&handle.effects, &bundled_gate());
            let slot = handle.effects.snapshot()[0].clone();
            slot.show_editor.store(true, Ordering::Relaxed);
            let colour = track_color(&app.tracks[bass]);
            assert_eq!(open_tab_colour(&mut app, "Slimphonic"), colour);
            let picked = egui::Color32::from_rgb(20, 200, 90);
            assert_ne!(picked, colour);
            app.tracks[bass].color_override = Some(picked);
            assert_eq!(open_tab_colour(&mut app, "Slimphonic"), picked);
        });
    }

    #[test]
    fn a_master_effects_window_takes_the_master_slots_accent() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_on_fake();
            let master = app.audio.as_ref().unwrap().master_effects.clone();
            app.add_effect_to_chain(&master, &bundled_gate());
            master.snapshot()[0]
                .show_editor
                .store(true, Ordering::Relaxed);
            let visuals = crate::fonts::context().global_style().visuals.clone();
            let accent = visuals.selection.bg_fill;
            assert_eq!(effect_owner_accent(None, &visuals), accent);
            assert_eq!(open_tab_colour(&mut app, "Slimphonic"), accent);
        });
    }

    #[test]
    fn a_third_party_effects_window_takes_the_tracks_colour_too() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_on_fake();
            let pad = app.add_track_with_name("Pad".into());
            let slot = crate::ui::panel_probe::probe_effect_slot(
                "Some LADSPA Echo",
                crate::ui::panel_probe::probe_controls_from([("Delay", 0.0, 1.0, 0.5)]),
            );
            assert!(slot.source.bundled_kind().is_none());
            slot.show_editor.store(true, Ordering::Relaxed);
            app.tracks[pad].track.effects.edit(|slots| slots.push(slot));
            assert_eq!(
                open_tab_colour(&mut app, "Generic"),
                track_color(&app.tracks[pad])
            );
        });
    }
}

mod bar_mix_knob_undo {
    use super::*;
    use crate::ui::panel_probe::{probe_controls_from, probe_effect_slot};

    /// A plain effect (Generic tab, so the bar's Mix knob is the only Mix control) in a
    /// 420 x 430 window, drawn frame by frame on one clock.
    struct Rig {
        ctx: egui::Context,
        slot: Arc<effects::EffectSlot>,
        placements: WindowPlacements,
        time: f64,
    }

    impl Rig {
        fn new() -> Self {
            let slot = probe_effect_slot("Fx", probe_controls_from([("Mix", 0.0, 1.0, 0.5)]));
            slot.show_editor.store(true, Ordering::Relaxed);
            let mut rig = Self {
                ctx: crate::fonts::context(),
                slot,
                placements: WindowPlacements::default(),
                time: 1.0,
            };
            rig.frames(vec![vec![], vec![]]);
            rig
        }

        fn frames(&mut self, script: Vec<Vec<egui::Event>>) {
            for events in script {
                self.time += 0.05;
                let input = egui::RawInput {
                    time: Some(self.time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 430.0),
                    )),
                    // egui reads the held modifiers from the frame's input, not the key event.
                    modifiers: if events.iter().any(|e| matches!(e, egui::Event::Key { .. })) {
                        egui::Modifiers::COMMAND
                    } else {
                        Default::default()
                    },
                    events,
                    ..Default::default()
                };
                let _ = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
                    let ctx = &ui.ctx().clone();
                    let _ = draw_effect_editor_window(
                        ctx,
                        &self.slot,
                        48_000,
                        120.0,
                        0,
                        crate::span_edit::SnapGrid::new(
                            4,
                            crate::time_signature::TimeSignature::COMMON,
                        ),
                        Some(0.0),
                        Some(crate::RouteTarget::Master),
                        effect_owner_accent(None, &ctx.global_style().visuals),
                        &SourcePicks::default(),
                        &mut self.placements,
                        &PluginFacts::default(),
                        None,
                        EffectWindowKeys::default(),
                        false,
                    );
                });
            }
        }

        /// The centre of the bar's Mix knob as the last frame drew it.
        fn knob(&self) -> egui::Pos2 {
            let id = egui::Id::new(("header_knob", self.slot.id)).with("test_rect");
            let rect = self
                .ctx
                .data(|d| d.get_temp::<egui::Rect>(id))
                .expect("the bar drew its knob");
            rect.center()
        }

        /// Drags the bar's knob down by 40 px, then lets two frames pass.
        fn drag_knob(&mut self) {
            let knob = self.knob();
            let mut script = vec![pointer(knob, None), pointer(knob, Some(true))];
            for step in 1..=4 {
                script.push(pointer(knob + egui::vec2(0.0, 10.0 * step as f32), None));
            }
            script.push(pointer(knob + egui::vec2(0.0, 40.0), Some(false)));
            script.push(vec![]);
            script.push(vec![]);
            self.frames(script);
        }

        fn mix(&self) -> f32 {
            self.slot.controls[0].value.get()
        }

        fn pushed(&self) -> u64 {
            self.slot.param_undo.lock_ignore_poison().pushed()
        }
    }

    fn pointer(pos: egui::Pos2, pressed: Option<bool>) -> Vec<egui::Event> {
        let mut events = vec![egui::Event::PointerMoved(pos)];
        if let Some(pressed) = pressed {
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        events
    }

    fn ctrl_z() -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key: egui::Key::Z,
            physical_key: Some(egui::Key::Z),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }]
    }

    #[test]
    fn a_drag_on_the_wrapper_bar_mix_knob_is_one_undo_entry() {
        let mut rig = Rig::new();
        rig.drag_knob();
        assert_ne!(rig.mix(), 0.5, "the drag moved the knob");
        assert_eq!(rig.pushed(), 1);
        rig.frames(vec![ctrl_z(), vec![]]);
        assert_eq!(rig.mix(), 0.5, "one undo puts it back");
    }

    #[test]
    fn the_bar_undo_button_does_not_record_itself_as_an_edit() {
        let mut rig = Rig::new();
        rig.drag_knob();
        rig.frames(vec![ctrl_z(), vec![], vec![]]);
        assert_eq!(rig.mix(), 0.5);
        assert_eq!(rig.pushed(), 1, "the undo added no entry");
        assert!(rig.slot.param_undo.lock_ignore_poison().can_redo());
    }

    #[test]
    fn the_same_control_in_the_editor_window_undoes_in_that_window() {
        // The main window's scope, around the whole drag, hears nothing of it.
        let main_window = crate::param_undo::EditScope::enter();
        let mut rig = Rig::new();
        rig.drag_knob();
        assert!(main_window.finish().is_empty());
        assert_eq!(rig.pushed(), 1, "the window's own history took it");
    }
}

mod status_line_tests {
    use crate::ui::effects_ui::instrument_window::one_status_line;

    #[test]
    fn a_preset_status_is_not_overwritten_by_the_sampler_in_the_same_frame() {
        let preset = Some("Loaded preset Warm".to_string());
        let sampler = Some("Found 12 slices".to_string());
        assert_eq!(
            one_status_line(preset.clone(), sampler.clone()),
            preset,
            "the first message set stays"
        );
        assert_eq!(one_status_line(None, sampler.clone()), sampler);
        assert_eq!(one_status_line(None, None), None);
    }
}
