//! Test-only: the plugin wrapper bar: tab strip, GUI scale and keyboard pills, the retry pill, the external window button.

use super::*;

#[test]
fn a_wrapper_waits_only_for_a_plugin_gui_that_can_still_dock() {
    for (native_shown, docked, cooldown_over, ready) in [
        (false, None, false, true),
        (true, None, false, false),
        (true, None, true, true),
        (true, Some(false), true, false),
        (true, Some(true), false, true),
    ] {
        let got = wrapper_ready(native_shown, docked, cooldown_over);
        assert_eq!(got, ready, "{native_shown} {docked:?} {cooldown_over}");
    }
}

/// Every line segment one frame of the bar emits, as (from, to), with `extra` run
/// after the strip and the undo/redo buttons (a control for the assertions).
fn bar_segments(
    panel: impl Fn(&egui::Context) -> egui::Panel,
    extra: impl Fn(&mut egui::Ui),
) -> Vec<(egui::Pos2, egui::Pos2)> {
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        let ctx = &ui.ctx().clone();
        panel(ctx).show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                wrapper_tab_strip(
                    ui,
                    Some("Slimphonic"),
                    crate::WrapperTab::Native,
                    egui::Color32::from_rgb(200, 60, 60),
                );
                ui.add_space(WRAPPER_BAR_GAP);
                super::super::widgets::undo_redo_request(ui, true, true);
                extra(ui);
            });
        });
    });
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            // egui still emits the panel's separator with a zero-width stroke.
            egui::Shape::LineSegment { points, stroke } if stroke.width > 0.0 => {
                Some((points[0], points[1]))
            }
            _ => None,
        })
        .collect()
}

fn horizontal_below_the_strip(segs: &[(egui::Pos2, egui::Pos2)]) -> usize {
    // The strip's baseline is at 4 + TAB_STRIP_HEIGHT - 0.5 (rounded to a pixel); the bar ends 2 pt lower.
    let limit = WRAPPER_BAR_HEIGHT - 2.0;
    segs.iter()
        .filter(|(a, b)| a.y == b.y && a.y > limit && (b.x - a.x).abs() > 50.0)
        .count()
}

#[test]
fn no_line_under_the_tabs_and_no_separator_beside_them() {
    let segs = bar_segments(|ctx| wrapper_bar_panel(ctx, "bar"), |_| {});
    assert!(!segs.is_empty(), "the baseline should be there");
    assert_eq!(horizontal_below_the_strip(&segs), 0, "{segs:?}");
    assert!(
        segs.iter().all(|(a, b)| a.x != b.x),
        "a vertical separator: {segs:?}"
    );
}

#[test]
fn the_checks_can_fail() {
    let segs = bar_segments(
        |ctx| wrapper_bar_panel(ctx, "bar").show_separator_line(true),
        |ui| {
            ui.separator();
        },
    );
    assert!(horizontal_below_the_strip(&segs) > 0, "{segs:?}");
    assert!(segs.iter().any(|(a, b)| a.x == b.x), "{segs:?}");
}

/// Filled rects with their fill, and horizontal lines as (left, right, y).
type BarShapes = (Vec<(egui::Rect, egui::Color32)>, Vec<(f32, f32, f32)>);

/// One frame of the bar in a 500 pt wide window: what the strip reports, the window,
/// and every filled rect and horizontal line it emitted.
fn bar_frame() -> (WrapperStrip, egui::Rect, BarShapes) {
    let ctx = crate::fonts::context();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));
    let mut strip = None;
    let out = crate::headless_frame::run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            let ctx = &ui.ctx().clone();
            wrapper_bar_panel(ctx, "bar").show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    strip = Some(wrapper_tab_strip(
                        ui,
                        Some("Slimphonic"),
                        crate::WrapperTab::Native,
                        egui::Color32::from_rgb(200, 60, 60),
                    ));
                    ui.add_space(WRAPPER_BAR_GAP);
                    super::super::widgets::undo_redo_request(ui, true, true);
                });
            });
        },
    );
    let mut fills = Vec::new();
    let mut lines = Vec::new();
    for shape in &out.shapes {
        match &shape.shape {
            egui::Shape::Rect(r) => fills.push((r.rect, r.fill)),
            egui::Shape::LineSegment { points, stroke }
                if stroke.width > 0.0 && points[0].y == points[1].y =>
            {
                lines.push((
                    points[0].x.min(points[1].x),
                    points[0].x.max(points[1].x),
                    points[0].y,
                ));
            }
            _ => {}
        }
    }
    (strip.unwrap(), screen, (fills, lines))
}

#[test]
fn the_line_under_the_tabs_spans_the_whole_window() {
    let (strip, screen, (_, lines)) = bar_frame();
    let (span, y) = strip.baseline;
    assert_eq!(span, screen.x_range(), "edge to edge");
    let on_baseline: Vec<_> = lines.iter().filter(|l| l.2 == y).collect();
    let left = on_baseline.iter().map(|l| l.0).fold(f32::MAX, f32::min);
    let right = on_baseline.iter().map(|l| l.1).fold(f32::MIN, f32::max);
    assert_eq!(
        (left, right),
        (screen.left(), screen.right()),
        "{on_baseline:?}"
    );
}

#[test]
fn the_grey_fill_runs_from_the_top_of_the_window_to_the_line() {
    let (strip, screen, (fills, _)) = bar_frame();
    let grey = theme::wrapper_bar_fill();
    let fill = fills
        .iter()
        .find(|(_, c)| *c == grey)
        .expect("the bar's fill")
        .0;
    assert_eq!(fill, strip.fill);
    assert_eq!(fill.top(), screen.top(), "from the window's top edge");
    assert_eq!(fill.x_range(), screen.x_range(), "edge to edge");
    let (_, y) = strip.baseline;
    assert_eq!(
        fill.bottom(),
        y - TAB_STROKE_WIDTH / 2.0,
        "down to the line's top"
    );
    assert_eq!(grey, theme::palette().pane_fill, "the panes' grey");
    // Painted behind the tabs and buttons: the first shape the bar emits after its
    // panel frame.
    let first_fill = fills.iter().position(|(_, c)| *c == grey).unwrap();
    assert!(first_fill <= 1, "{fills:?}");
}

mod gui_scale {
    use super::*;
    use crate::clap_host::fake_plugin::{fake_effect, FakeState};
    use crate::ui::panel_probe::{probe_controls_from, probe_effect_slot};

    const FAKE_KEY: &str = "clap:com.slimphonic.fake";

    /// The fake CLAP effect with a GUI that docks, on a new Bus track.
    fn app_with_fake_gui() -> (SlimphonicApp, Arc<FakeState>, Arc<effects::EffectSlot>) {
        let state = Arc::new(FakeState::default());
        state.answers.lock_ignore_poison().push(c"clap.gui");
        state.gui_embeddable.store(true, Ordering::Relaxed);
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
        let mut app = SlimphonicApp::for_test();
        let bus = app.add_track(crate::InstrumentKind::Bus);
        app.tracks[bus]
            .track
            .effects
            .edit(|chain| chain.push(slot.clone()));
        slot.show_editor.store(true, Ordering::Relaxed);
        (app, state, slot)
    }

    /// One frame of the app's effect windows at `time`, with `events`.
    fn frame(
        ctx: &egui::Context,
        app: &mut SlimphonicApp,
        time: f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            time: Some(time),
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            let _ = app.draw_effect_windows(ctx);
        })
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

    /// Presses and releases at `pos`, a frame each; the output after both.
    fn click(
        ctx: &egui::Context,
        app: &mut SlimphonicApp,
        time: f64,
        pos: egui::Pos2,
    ) -> egui::FullOutput {
        let mut out = None;
        for pressed in [true, false] {
            let events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ];
            out = Some(frame(ctx, app, time, events));
        }
        out.unwrap()
    }

    #[test]
    fn auto_is_the_display_scale_and_a_choice_replaces_it() {
        assert_eq!(native_gui_scale(None, 1.5), 1.5);
        assert_eq!(native_gui_scale(None, 1.0), 1.0);
        assert_eq!(native_gui_scale(Some(100), 1.5), 1.0);
        assert_eq!(native_gui_scale(Some(125), 1.5), 1.25);
        assert_eq!(native_gui_scale(Some(150), 1.0), 1.5);
    }

    /// The pill's hover names the size fallback only when it was applied.
    #[test]
    fn the_scale_pill_hover_mentions_the_size_fallback_only_when_it_applied() {
        assert!(!gui_scale_hover(150.0, false).contains("scaled by size"));
        assert!(gui_scale_hover(150.0, true).contains("scaled by size: this plugin ignores"));
    }

    /// The scale a wrapper creates the GUI at reaches the plugin's `set_scale`:
    /// the choice when there is one, the display scale for Auto.
    #[test]
    fn the_chosen_scale_reaches_clap_set_scale_and_auto_passes_the_display_scale() {
        for (choice, expected) in [(Some(125), 1.25), (None, 1.5)] {
            let (_app, state, slot) = app_with_fake_gui();
            let access = NativeGuiAccess(&*slot, None);
            assert!(access.gui_supported());
            assert_eq!(
                access.gui_create(native_gui_scale(choice, 1.5), None),
                Some((400, 300))
            );
            assert_eq!(*state.gui_scales.lock_ignore_poison(), [expected]);
        }
    }

    /// The whole effect window: the pill shows on every tab; picking
    /// 125 % saves it under the plugin's key in the settings file (never in the
    /// project), destroys the GUI and starts the recreate cooldown, and once
    /// that is over the GUI is created again at 1.25. The frames on the Native
    /// tab all run inside a cooldown, so no X11 window is ever made.
    #[test]
    fn picking_a_scale_saves_it_for_the_plugin_and_creates_the_gui_again_at_it() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            crate::headless_frame::draw_viewports_in_the_frame(&ctx);
            let ppp = f64::from(ctx.pixels_per_point());
            let (mut app, state, slot) = app_with_fake_gui();
            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
            let out = frame(&ctx, &mut app, 1.0, vec![]);
            assert!(
                text_rect(&out, "Size: auto").is_some(),
                "the pill on Generic too"
            );
            assert_eq!(*state.gui_scales.lock_ignore_poison(), [ppp], "Auto");

            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Native);
            app.any_gui_destroyed_at = Some(2.0);
            frame(&ctx, &mut app, 2.0, vec![]);
            let out = frame(&ctx, &mut app, 2.0, vec![]);
            let pill = text_rect(&out, "Size: auto").expect("the pill on the Native tab");
            click(&ctx, &mut app, 2.0, pill.center());
            // The popup shows from the frame after the click.
            let out = frame(&ctx, &mut app, 2.0, vec![]);
            let item = text_rect(&out, "Size: 125 %").expect("the picker is open");
            state.take_gui_calls();
            click(&ctx, &mut app, 2.1, item.center());
            assert_eq!(state.take_gui_calls(), ["destroy"]);
            assert_eq!(app.any_gui_destroyed_at, Some(2.1), "the cooldown starts");
            let key = crate::plugin_key::PluginKey::parse(FAKE_KEY).unwrap();
            assert_eq!(app.web_catalog.prefs.gui_scale(&key), Some(125));
            assert_eq!(
                crate::settings::load_plugin_prefs().gui_scales,
                [(FAKE_KEY.to_string(), 125)].into()
            );
            let out = frame(&ctx, &mut app, 2.2, vec![]);
            assert!(
                text_rect(&out, "Size: 125 %").is_some(),
                "the pill shows the choice"
            );
            assert_eq!(
                state.take_gui_calls(),
                Vec::<String>::new(),
                "not within the cooldown"
            );

            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
            frame(&ctx, &mut app, 2.7, vec![]);
            assert_eq!(state.take_gui_calls(), ["create embedded", "scale"]);
            assert_eq!(state.gui_scales.lock_ignore_poison().last(), Some(&1.25));

            let dir = tempfile_dir();
            app.save_project_as(dir.clone()).unwrap();
            let project = crate::project::saved_text(&dir);
            assert!(
                !project.contains("gui_scale"),
                "an app setting, not the project's"
            );
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    /// Where the plugin GUI cannot be embedded (off Linux a test's `EmbeddedPluginGui::new` answers
    /// `Err`; it is not constructible on Linux, so the Linux failure hook stands in: a plugin
    /// whose GUI will not embed), the wrapper makes no embedded GUI and keeps the Generic tab.
    #[test]
    fn a_gui_that_cannot_embed_leaves_the_wrapper_on_its_generic_tab() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let (mut app, state, slot) = app_with_fake_gui();
            state.gui_embeddable.store(false, Ordering::Relaxed);
            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Native);
            frame(&ctx, &mut app, 1.0, vec![]);
            let out = frame(&ctx, &mut app, 1.1, vec![]);
            assert!(
                !state
                    .take_gui_calls()
                    .iter()
                    .any(|c| c == "create embedded"),
                "no embedded GUI"
            );
            assert!(
                text_rect(&out, "Generic").is_some(),
                "the Generic tab is there"
            );
        });
    }

    /// The keyboard pill is an app setting under the plugin's key, never the project's.
    #[test]
    fn keys_to_the_plugin_are_saved_in_the_settings_not_the_project() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, _state, _slot) = app_with_fake_gui();
            let key = crate::plugin_key::PluginKey::parse(FAKE_KEY).unwrap();
            app.web_catalog
                .prefs
                .set_keys_to_plugin(&key, true)
                .unwrap();
            assert_eq!(
                crate::settings::load_plugin_prefs().keys_to_plugin,
                [FAKE_KEY.to_string()]
            );
            let dir = tempfile_dir();
            app.save_project_as(dir.clone()).unwrap();
            let project = crate::project::saved_text(&dir);
            assert!(
                !project.contains("keys_to"),
                "an app setting, not the project's"
            );
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    fn tempfile_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic-gui-scale-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A wrapper's bar, `width` wide, as the windows lay it out: the tabs, with `gui` the
    /// scale pill and the keyboard pill, `pickers` source pickers, undo/redo, and Pin flush right
    /// with the Mix knob when `mix`. Returns the rects left to right: the tabs (no native GUI),
    /// the pills (native GUI), the pickers', undo/redo's and the right-hand cluster's.
    fn bar_rects(width: f32, gui: bool, mix: bool, pickers: usize) -> Vec<egui::Rect> {
        let full = gui;
        let (slot, picks) = sidechain_setup();
        let ctx = crate::fonts::context();
        let mut rects = None;
        for _ in 0..2 {
            let _ = crate::headless_frame::run_frame(
                &ctx,
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 300.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let ctx = &ui.ctx().clone();
                    wrapper_bar_panel(ctx, "bar").show_inside(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(4.0);
                            let tabs_start = ui.cursor().left();
                            let first = if full { "Native" } else { "Slimphonic" };
                            wrapper_tab_strip(
                                ui,
                                Some(first),
                                crate::WrapperTab::Native,
                                egui::Color32::RED,
                            );
                            let row = ui.max_rect();
                            let tabs = egui::Rect::from_min_max(
                                egui::pos2(tabs_start, row.top()),
                                egui::pos2(ui.cursor().left(), row.bottom()),
                            );
                            let mut rects_here = vec![tabs];
                            ui.add_space(WRAPPER_BAR_GAP);
                            if full {
                                let pill = gui_scale_pill(
                                    ui,
                                    1u64,
                                    true,
                                    BarLayer::Plain,
                                    Some(125),
                                    false,
                                )
                                .unwrap();
                                let keys = keyboard_pill(
                                    ui,
                                    true,
                                    BarLayer::Plain,
                                    true,
                                    egui::Color32::RED,
                                )
                                .unwrap()
                                .rect;
                                rects_here = vec![pill.rect, keys];
                                ui.add_space(WRAPPER_BAR_GAP);
                            }
                            for kind in [SlotInput::Sidechain, SlotInput::Midi]
                                .into_iter()
                                .take(pickers)
                            {
                                let start = ui.cursor().left();
                                draw_slot_source_picker(
                                    ui,
                                    &slot,
                                    RouteTarget::Track(1),
                                    &picks,
                                    BarLayer::Plain,
                                    kind,
                                    &mut Vec::new(),
                                );
                                rects_here.push(egui::Rect::from_min_max(
                                    egui::pos2(start, row.top()),
                                    egui::pos2(ui.cursor().left(), row.bottom()),
                                ));
                                ui.add_space(WRAPPER_BAR_GAP);
                            }
                            let undo_start = ui.cursor().left();
                            super::super::super::widgets::undo_redo_request(ui, true, true);
                            rects_here.push(egui::Rect::from_min_max(
                                egui::pos2(undo_start, row.top()),
                                egui::pos2(ui.cursor().left(), row.bottom()),
                            ));
                            let right = ui
                                .with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if mix {
                                            draw_header_knob(
                                                ui,
                                                &slot,
                                                Some(egui::Color32::RED),
                                                BarLayer::Plain,
                                            )
                                            .expect("the Mix knob");
                                        }
                                        pin_toggle(ui, BarLayer::Plain, false);
                                    },
                                )
                                .response
                                .rect;
                            rects_here.push(right);
                            rects = Some(rects_here);
                        });
                    });
                },
            );
        }
        rects.unwrap()
    }

    /// The narrowest wrapper a native GUI gets in practice, a 480 px wide one
    /// at 1.5 plus the panel margins: the pill and the knob stay apart, both
    /// inside the bar's height.
    #[test]
    fn the_scale_pill_keyboard_pill_and_mix_knob_do_not_overlap_in_a_narrow_wrapper() {
        let width = wrapper_size_for_native((480, 320), 1.5).x;
        let [pill, keys, undo, knob] = bar_rects(width, true, true, 0)[..] else {
            panic!("four items");
        };
        for (left, right) in [(pill, keys), (keys, undo), (undo, knob)] {
            assert!(left.right() + 4.0 <= right.left(), "{left:?} {right:?}");
        }
        assert!(keys.height() <= TAB_STRIP_HEIGHT, "{keys:?}");
        assert!(
            keys.width() >= text_width_in_pill(icons::KEYBOARD),
            "measured: {keys:?}"
        );
        assert!(knob.right() <= width, "{knob:?} in {width}");
        assert!(pill.height() <= TAB_STRIP_HEIGHT, "{pill:?}");
        assert!(
            pill.width() >= text_width_in_pill("Size: 125 %"),
            "measured: {pill:?}"
        );
    }

    fn text_width_in_pill(text: &str) -> f32 {
        let ctx = crate::fonts::context();
        let mut w = 0.0;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                w = super::super::super::widgets::text_width_in_font(
                    ui,
                    text,
                    &egui::FontId::proportional(crate::UI_FONT_SIZE),
                );
            });
        });
        w
    }

    /// The keyboard pill is the standard borderless pill with the keyboard glyph
    /// and nothing else on it, lit in the wrapper's accent while typing here.
    #[test]
    fn the_keyboard_pill_is_borderless_shows_only_the_glyph_and_lights_in_the_accent() {
        let accent = egui::Color32::from_rgb(200, 40, 90);
        for typing_here in [false, true] {
            crate::ui::panel_probe::assert_pills_are_borderless(1, |ui| {
                keyboard_pill(ui, true, BarLayer::Plain, typing_here, accent);
            });
            let shapes = crate::ui::panel_probe::painted_shapes(|ui| {
                keyboard_pill(ui, true, BarLayer::Plain, typing_here, accent);
            });
            let mut texts = Vec::new();
            let mut lit = false;
            for shape in &shapes {
                crate::ui::panel_probe::walk(shape, &mut |shape| match shape {
                    egui::Shape::Text(t) => texts.push(t.galley.text().to_string()),
                    egui::Shape::Rect(r) => lit |= r.fill == accent,
                    _ => {}
                });
            }
            assert_eq!(texts, [icons::KEYBOARD]);
            assert_eq!(lit, typing_here, "accent only while typing here");
        }
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                assert!(keyboard_pill(ui, false, BarLayer::Plain, false, accent).is_none());
            });
        });
    }

    /// The whole effect window: its bar shows the keyboard pill on every tab, and a click
    /// selects it for the plugin, saved in the settings under the plugin's key. The frames run inside a recreate
    /// cooldown, so no X11 window is made.
    #[test]
    fn clicking_an_effect_s_keyboard_pill_hands_its_keys_to_the_plugin() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            crate::headless_frame::draw_viewports_in_the_frame(&ctx);
            let (mut app, _state, slot) = app_with_fake_gui();
            let key = crate::plugin_key::PluginKey::parse(FAKE_KEY).unwrap();
            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
            let out = frame(&ctx, &mut app, 1.0, vec![]);
            assert!(text_rect(&out, icons::KEYBOARD).is_some(), "on Generic too");

            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Native);
            app.any_gui_destroyed_at = Some(2.0);
            frame(&ctx, &mut app, 2.0, vec![]);
            let out = frame(&ctx, &mut app, 2.0, vec![]);
            let pill = text_rect(&out, icons::KEYBOARD).expect("the pill on the Native tab");
            assert!(
                !app.web_catalog.prefs.keys_to_plugin(&key),
                "the DAW's by default"
            );
            click(&ctx, &mut app, 2.1, pill.center());
            assert!(app.web_catalog.prefs.keys_to_plugin(&key));
            assert_eq!(
                crate::settings::load_plugin_prefs().keys_to_plugin,
                [FAKE_KEY.to_string()]
            );
            click(&ctx, &mut app, 2.2, pill.center());
            assert!(!app.web_catalog.prefs.keys_to_plugin(&key), "and back");
        });
    }

    /// The host keeps `clap.preset-load`, but the bar no longer draws a path
    /// field or a Load button for it.
    #[test]
    fn the_effect_bar_draws_no_preset_path_field_or_load_button_for_a_preset_load_plugin() {
        let state = Arc::new(FakeState::default());
        {
            let mut answers = state.answers.lock_ignore_poison();
            answers.push(c"clap.gui");
            answers.push(c"clap.preset-load/2");
        }
        state.gui_embeddable.store(true, Ordering::Relaxed);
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
        assert!(slot.loads_files, "the fake declares preset-load");
        let mut app = SlimphonicApp::for_test();
        let bus = app.add_track(crate::InstrumentKind::Bus);
        app.tracks[bus]
            .track
            .effects
            .edit(|chain| chain.push(slot.clone()));
        slot.show_editor.store(true, Ordering::Relaxed);
        let ctx = crate::fonts::context();
        frame(&ctx, &mut app, 1.0, vec![]);
        let out = frame(&ctx, &mut app, 1.0, vec![]);
        assert_eq!(text_rect(&out, "Load"), None, "no Load button");
        assert_eq!(text_rect(&out, "preset file path..."), None, "no path hint");
    }

    /// Runs `play_effect_wrapper_keys` in one frame at `time`.
    fn effect_keys(app: &mut SlimphonicApp, time: f64, playing: bool, notes: &[(egui::Key, bool)]) {
        let ctx = crate::fonts::context();
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.play_effect_wrapper_keys(ctx, playing, notes)
        });
    }

    fn live_events(app: &SlimphonicApp, idx: usize) -> Vec<crate::live_events::LiveEvent> {
        std::iter::from_fn(|| app.tracks[idx].track.pop_live_event()).collect()
    }

    /// A letter an effect wrapper grabbed with its keys to the DAW plays the
    /// focus track's instrument, as the computer keyboard does in the main
    /// window; it ends when the wrapper stops taking the playing keys, and a
    /// focus change mid-hold ends it on the track it went to.
    #[test]
    fn an_effect_wrapper_s_grabbed_letter_plays_the_focus_track_and_ends_cleanly() {
        use crate::live_events::LiveEvent::{NoteOff, NoteOn};
        let (mut app, _state, _slot) = app_with_fake_gui();
        let piano = app.add_empty_instrument_track();
        let organ = app.add_empty_instrument_track();
        app.selection = crate::Selection::single(app.tracks[piano].id);
        app.midi.set_routes(app.live_routes());
        let note =
            crate::computer_keyboard::note_for_physical_key(egui::Key::Z, app.keyboard_layout())
                .unwrap();

        effect_keys(&mut app, 1.0, true, &[(egui::Key::Z, true)]);
        assert_eq!(
            live_events(&app, piano),
            [NoteOn {
                note,
                velocity: 100,
                channel: 0
            }]
        );
        effect_keys(&mut app, 1.1, false, &[]);
        assert_eq!(live_events(&app, piano), [NoteOff { note, channel: 0 }]);

        effect_keys(&mut app, 2.0, true, &[(egui::Key::Z, true)]);
        app.selection = crate::Selection::single(app.tracks[organ].id);
        app.midi.set_routes(app.live_routes());
        effect_keys(&mut app, 2.1, true, &[]);
        assert_eq!(
            live_events(&app, piano),
            [
                NoteOn {
                    note,
                    velocity: 100,
                    channel: 0
                },
                NoteOff { note, channel: 0 }
            ]
        );
        assert!(live_events(&app, organ).is_empty(), "never sent there");
    }

    /// One frame of a bare scale pill (current 100 %) on `layer` with `events`.
    fn scale_frame(
        ctx: &egui::Context,
        layer: BarLayer,
        events: Vec<egui::Event>,
    ) -> (ScalePill, egui::FullOutput) {
        let mut pill = None;
        let out = crate::headless_frame::run_frame(
            ctx,
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    pill = gui_scale_pill(ui, 1u64, true, layer, Some(100), false);
                });
            },
        );
        (pill.expect("the pill"), out)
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

    /// Opens the picker with a click on the pill; the frame after.
    fn open_picker(ctx: &egui::Context, layer: BarLayer) -> (ScalePill, egui::FullOutput) {
        let (pill, _) = scale_frame(ctx, layer, vec![]);
        scale_frame(ctx, layer, press(pill.rect.center(), true));
        scale_frame(ctx, layer, press(pill.rect.center(), false));
        scale_frame(ctx, layer, vec![])
    }

    fn overlay_shown(ctx: &egui::Context, popup_id: egui::Id) -> bool {
        let overlay = super::super::super::wrapper_overlay::overlay_id(popup_id);
        ctx.memory(|m| {
            m.areas()
                .is_visible(&egui::LayerId::new(egui::Order::Tooltip, overlay))
        })
    }

    fn popup_shown(ctx: &egui::Context, popup_id: egui::Id) -> bool {
        ctx.memory(|m| {
            m.areas()
                .is_visible(&egui::LayerId::new(egui::Order::Foreground, popup_id))
        })
    }

    const DOCKED: BarLayer = BarLayer::Overlay {
        plugin_focused: false,
    };

    /// Above a docked GUI the picker opens in the overlay window, never as
    /// egui's popup under the plugin; otherwise it is the plain popup.
    #[test]
    fn the_scale_picker_opens_in_the_overlay_above_a_docked_gui_and_as_a_popup_otherwise() {
        let ctx = crate::fonts::context();
        let (pill, out) = open_picker(&ctx, DOCKED);
        assert!(overlay_shown(&ctx, pill.popup_id));
        assert!(!popup_shown(&ctx, pill.popup_id));
        assert!(text_rect(&out, "Size: 125 %").is_some(), "the choices");

        let ctx = crate::fonts::context();
        let (pill, out) = open_picker(&ctx, BarLayer::Plain);
        assert!(popup_shown(&ctx, pill.popup_id));
        assert!(!overlay_shown(&ctx, pill.popup_id));
        assert!(text_rect(&out, "Size: 125 %").is_some(), "the choices");
    }

    /// A click on a choice in the overlay picks it and closes the overlay.
    #[test]
    fn picking_in_the_overlay_applies_the_scale_and_closes_it() {
        let ctx = crate::fonts::context();
        let (_, out) = open_picker(&ctx, DOCKED);
        let item = text_rect(&out, "Size: 125 %").unwrap().center();
        let (pill, _) = scale_frame(&ctx, DOCKED, press(item, true));
        assert_eq!(pill.picked, None, "a press alone picks nothing");
        let (pill, _) = scale_frame(&ctx, DOCKED, press(item, false));
        assert_eq!(pill.picked, Some(Some(125)));
        scale_frame(&ctx, DOCKED, vec![]);
        assert!(!egui::Popup::is_id_open(&ctx, pill.popup_id));
        assert!(!overlay_shown(&ctx, pill.popup_id));
    }

    /// Escape, a press elsewhere in the wrapper and a click into the plugin GUI
    /// while open (it takes the focus) each close the overlay without a pick;
    /// focus still in the plugin when the picker opens does not.
    #[test]
    fn the_overlay_picker_closes_on_escape_a_press_elsewhere_and_the_plugin_s_focus() {
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let focused = BarLayer::Overlay {
            plugin_focused: true,
        };
        let cases: [(BarLayer, Vec<egui::Event>); 3] = [
            (DOCKED, vec![escape]),
            (DOCKED, press(egui::pos2(300.0, 300.0), true)),
            (focused, vec![]),
        ];
        for (layer, events) in cases {
            let ctx = crate::fonts::context();
            let (pill, _) = open_picker(&ctx, DOCKED);
            assert!(egui::Popup::is_id_open(&ctx, pill.popup_id));
            let (pill, _) = scale_frame(&ctx, layer, events);
            assert_eq!(pill.picked, None);
            assert!(!egui::Popup::is_id_open(&ctx, pill.popup_id));
            scale_frame(&ctx, DOCKED, vec![]);
            assert!(!overlay_shown(&ctx, pill.popup_id));
        }

        let ctx = crate::fonts::context();
        let (pill, _) = open_picker(&ctx, focused);
        for _ in 0..2 {
            scale_frame(&ctx, focused, vec![]);
        }
        assert!(egui::Popup::is_id_open(&ctx, pill.popup_id));
        assert!(overlay_shown(&ctx, pill.popup_id));
    }

    #[test]
    fn no_pill_without_a_native_gui_shown() {
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                assert!(gui_scale_pill(ui, 1u64, false, BarLayer::Plain, None, false).is_none());
            });
        });
    }

    // The bar's other popups: the sidechain list, the plugin menu, the Mix knob's boxes.

    const KICK_COLOR: egui::Color32 = egui::Color32::from_rgb(200, 60, 40);

    /// A slot on track 1 ("Bass") with Kick routed into it and Hats routed
    /// to Master, so Kick alone is listed.
    fn sidechain_setup() -> (Arc<effects::EffectSlot>, SourcePicks) {
        let slot = probe_effect_slot("Fx", probe_controls_from([("Mix", 0.0, 100.0, 50.0)]));
        let pick = |id, name: &str, color, routes_to| SidechainPick {
            id,
            name: name.to_string(),
            color,
            kind: crate::TrackKind::Instrument,
            carries_audio: true,
            routes_to,
        };
        let picks = vec![
            pick(1, "Bass", None, vec![RouteTarget::Master]),
            pick(2, "Kick", Some(KICK_COLOR), vec![RouteTarget::Track(1)]),
            pick(3, "Hats", None, vec![RouteTarget::Master]),
        ];
        let picks = SourcePicks {
            tracks: picks,
            ..Default::default()
        };
        (slot, picks)
    }

    /// One frame of a bare sidechain picker for track 1 on `layer`; its
    /// popup id, the dropdown's rect and the frame's output.
    fn sidechain_frame(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        picks: &SourcePicks,
        layer: BarLayer,
        events: Vec<egui::Event>,
    ) -> (egui::Id, egui::Rect, egui::FullOutput) {
        source_frame(ctx, slot, picks, layer, events, SlotInput::Sidechain)
    }

    /// `sidechain_frame` for either dropdown.
    fn source_frame(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        picks: &SourcePicks,
        layer: BarLayer,
        events: Vec<egui::Event>,
        kind: SlotInput,
    ) -> (egui::Id, egui::Rect, egui::FullOutput) {
        let mut popup_id = egui::Id::NULL;
        let out = crate::headless_frame::run_frame(
            ctx,
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let name = match kind {
                        SlotInput::Sidechain => "sidechain_source",
                        SlotInput::Midi => "midi_source",
                    };
                    popup_id = ui.make_persistent_id((name, slot.id));
                    draw_slot_source_picker(
                        ui,
                        slot,
                        RouteTarget::Track(1),
                        picks,
                        layer,
                        kind,
                        &mut Vec::new(),
                    );
                });
            },
        );
        let combo = ctx
            .data(|d| d.get_temp::<egui::Rect>(egui::Id::new(SIDECHAIN_COMBO_PROBE_ID)))
            .expect("the dropdown");
        (popup_id, combo, out)
    }

    /// Opens the sidechain list with a click on the dropdown; the frame after.
    fn open_sidechain(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        picks: &SourcePicks,
        layer: BarLayer,
    ) -> (egui::Id, egui::FullOutput) {
        let (_, combo, _) = sidechain_frame(ctx, slot, picks, layer, vec![]);
        for pressed in [true, false] {
            sidechain_frame(ctx, slot, picks, layer, press(combo.center(), pressed));
        }
        let (id, _, out) = sidechain_frame(ctx, slot, picks, layer, vec![]);
        (id, out)
    }

    /// A click on an Instrument track in the "MIDI in" list sets the MIDI
    /// source, not the sidechain; a Sample track is not offered, and an
    /// unrouted Instrument track sits under "New MIDI input:".
    #[test]
    fn the_midi_in_list_offers_instrument_tracks_and_sets_the_midi_source() {
        let (slot, mut picks) = sidechain_setup();
        picks.tracks.push(SidechainPick {
            id: 4,
            name: "Pad".to_string(),
            color: None,
            kind: crate::TrackKind::Instrument,
            carries_audio: true,
            routes_to: vec![RouteTarget::Master],
        });
        picks.tracks.push(SidechainPick {
            id: 5,
            name: "Loops".to_string(),
            color: None,
            kind: crate::TrackKind::Sample,
            carries_audio: true,
            routes_to: vec![RouteTarget::Track(1)],
        });
        let ctx = crate::fonts::context();
        let open = |kind| {
            let (_, combo, _) = source_frame(&ctx, &slot, &picks, DOCKED, vec![], kind);
            for pressed in [true, false] {
                source_frame(
                    &ctx,
                    &slot,
                    &picks,
                    DOCKED,
                    press(combo.center(), pressed),
                    kind,
                );
            }
            let (id, _, out) = source_frame(&ctx, &slot, &picks, DOCKED, vec![], kind);
            (id, out)
        };
        let (popup_id, out) = open(SlotInput::Midi);
        assert!(text_rect(&out, "New MIDI input:").is_some());
        assert!(text_rect(&out, "Kick").is_some(), "routed in");
        assert!(text_rect(&out, "Pad").is_some(), "could be routed in");
        assert!(
            text_rect(&out, "Loops").is_none(),
            "a Sample track sends no MIDI"
        );
        assert!(text_rect(&out, "New sidechain input:").is_none());
        let kick = text_rect(&out, "Kick").unwrap().center();
        for pressed in [true, false] {
            source_frame(
                &ctx,
                &slot,
                &picks,
                DOCKED,
                press(kick, pressed),
                SlotInput::Midi,
            );
        }
        assert_eq!(slot.chosen(crate::effects::SlotInput::Midi), Some(2));
        assert_eq!(slot.chosen(crate::effects::SlotInput::Sidechain), None);
        source_frame(&ctx, &slot, &picks, DOCKED, vec![], SlotInput::Midi);
        assert!(!egui::Popup::is_id_open(&ctx, popup_id));

        // The sidechain list still offers the Sample track.
        let ctx2 = crate::fonts::context();
        let (_, combo, _) =
            source_frame(&ctx2, &slot, &picks, DOCKED, vec![], SlotInput::Sidechain);
        for pressed in [true, false] {
            source_frame(
                &ctx2,
                &slot,
                &picks,
                DOCKED,
                press(combo.center(), pressed),
                SlotInput::Sidechain,
            );
        }
        let (_, _, out) = source_frame(&ctx2, &slot, &picks, DOCKED, vec![], SlotInput::Sidechain);
        assert!(text_rect(&out, "Loops").is_some());
    }

    /// "This track" heads the MIDI-in list of an effect on a track that plays notes, picking it
    /// stores the owner's own id as the source and the closed dropdown names it; the sidechain
    /// list has no such entry.
    #[test]
    fn this_track_heads_the_midi_in_list_and_sets_the_owners_own_id() {
        let (slot, picks) = sidechain_setup();
        let ctx = crate::fonts::context();
        let open = |ctx: &egui::Context, kind| {
            let (_, combo, _) = source_frame(ctx, &slot, &picks, DOCKED, vec![], kind);
            for pressed in [true, false] {
                source_frame(
                    ctx,
                    &slot,
                    &picks,
                    DOCKED,
                    press(combo.center(), pressed),
                    kind,
                );
            }
            source_frame(ctx, &slot, &picks, DOCKED, vec![], kind).2
        };
        let out = open(&ctx, SlotInput::Midi);
        let own = text_rect(&out, "This track").expect("offered");
        let kick = text_rect(&out, "Kick").expect("routed in");
        assert!(own.center().y < kick.center().y, "first after None");
        for pressed in [true, false] {
            source_frame(
                &ctx,
                &slot,
                &picks,
                DOCKED,
                press(own.center(), pressed),
                SlotInput::Midi,
            );
        }
        assert_eq!(slot.chosen(crate::effects::SlotInput::Midi), Some(1));
        let (_, _, closed) = source_frame(&ctx, &slot, &picks, DOCKED, vec![], SlotInput::Midi);
        assert!(
            text_rect(&closed, "This track").is_some(),
            "shown as the pick"
        );

        let ctx2 = crate::fonts::context();
        let out = open(&ctx2, SlotInput::Sidechain);
        assert!(text_rect(&out, "This track").is_none());
    }

    /// The colour `text` was laid out in.
    fn text_color(out: &egui::FullOutput, text: &str) -> Option<egui::Color32> {
        let mut found = None;
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == text {
                        found = t.galley.job.sections.first().map(|s| s.format.color);
                    }
                }
            });
        }
        found
    }

    /// Above a docked GUI the sidechain list opens in the overlay, Kick in its
    /// track colour; otherwise it is egui's popup, as before.
    #[test]
    fn the_sidechain_list_opens_in_the_overlay_above_a_docked_gui_and_as_a_popup_otherwise() {
        let (slot, picks) = sidechain_setup();
        let ctx = crate::fonts::context();
        let (popup_id, out) = open_sidechain(&ctx, &slot, &picks, DOCKED);
        assert!(overlay_shown(&ctx, popup_id));
        assert!(!popup_shown(&ctx, popup_id));
        assert!(text_rect(&out, "Kick").is_some());
        assert!(
            text_rect(&out, "New sidechain input:").is_some(),
            "Hats, not routed in, is offered under this label"
        );
        assert!(text_rect(&out, "Hats").is_some());
        assert_eq!(text_color(&out, "Kick"), Some(KICK_COLOR));

        let ctx = crate::fonts::context();
        let (popup_id, out) = open_sidechain(&ctx, &slot, &picks, BarLayer::Plain);
        assert!(popup_shown(&ctx, popup_id));
        assert!(!overlay_shown(&ctx, popup_id));
        assert_eq!(text_color(&out, "Kick"), Some(KICK_COLOR));
    }

    /// A pick the routing view does not put in effect reads as its reason, in the warning colour.
    #[test]
    fn the_source_picker_shows_an_unresolved_pick_with_its_reason() {
        let (slot, mut picks) = sidechain_setup();
        let ctx = crate::fonts::context();
        let warn = Some(ctx.global_style().visuals.warn_fg_color);
        // A track that is not in the song: the reason alone.
        slot.set_live(crate::effects::SlotInput::Sidechain, Some(99));
        picks.unresolved.push((
            slot.id,
            SlotInput::Sidechain,
            "waiting for Ghost".to_string(),
        ));
        let (_, _, out) = sidechain_frame(&ctx, &slot, &picks, BarLayer::Plain, vec![]);
        assert_eq!(text_color(&out, "waiting for Ghost"), warn);
        assert!(text_rect(&out, "None").is_none());
        // A known track: its name, then the reason.
        slot.set_live(crate::effects::SlotInput::Sidechain, Some(2));
        picks.unresolved[0].2 = "would close a loop".to_string();
        let (_, _, out) = sidechain_frame(&ctx, &slot, &picks, BarLayer::Plain, vec![]);
        assert_eq!(text_color(&out, "Kick (would close a loop)"), warn);
    }

    /// A click on Kick in the overlay sets the source and closes the list; a
    /// click on the "(not routed)" row picks nothing.
    #[test]
    fn picking_a_sidechain_source_in_the_overlay_sets_it_and_closes_it() {
        let (slot, picks) = sidechain_setup();
        let ctx = crate::fonts::context();
        let (popup_id, out) = open_sidechain(&ctx, &slot, &picks, DOCKED);
        let kick = text_rect(&out, "Kick").unwrap().center();
        for pressed in [true, false] {
            sidechain_frame(&ctx, &slot, &picks, DOCKED, press(kick, pressed));
        }
        assert_eq!(slot.chosen(crate::effects::SlotInput::Sidechain), Some(2));
        sidechain_frame(&ctx, &slot, &picks, DOCKED, vec![]);
        assert!(!egui::Popup::is_id_open(&ctx, popup_id));
        assert!(!overlay_shown(&ctx, popup_id));

        // Hats is selected but no longer routed in: its row is only to read.
        slot.set_live(crate::effects::SlotInput::Sidechain, Some(3));
        let (popup_id, out) = open_sidechain(&ctx, &slot, &picks, DOCKED);
        let row = text_rect(&out, "Hats (not routed)")
            .expect("the row")
            .center();
        for pressed in [true, false] {
            sidechain_frame(&ctx, &slot, &picks, DOCKED, press(row, pressed));
        }
        assert_eq!(slot.chosen(crate::effects::SlotInput::Sidechain), Some(3));
        assert!(egui::Popup::is_id_open(&ctx, popup_id));
    }

    /// One frame of a bar-like strip with the plugin's global menu on
    /// `layer` (a plugin with no entries); the menu's overlay id.
    fn menu_frame(
        ctx: &egui::Context,
        layer: BarLayer,
        events: Vec<egui::Event>,
    ) -> (egui::Id, egui::FullOutput) {
        let mut popup_id = egui::Id::NULL;
        let out = crate::headless_frame::run_frame(
            ctx,
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                egui::Panel::top("bar")
                    .exact_size(32.0)
                    .show_inside(ui, |ui| {
                        popup_id = ui.id().with("menu").with("overlay_menu");
                        let call_main =
                            |_: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {};
                        wrapper_bar_global_menu(ui, "menu", true, &call_main, layer);
                    });
            },
        );
        (popup_id, out)
    }

    fn right_click(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            },
        ]
    }

    /// Above a docked GUI a right-click on the bar opens the plugin menu in the
    /// overlay at the click, and Escape closes it; otherwise it is egui's
    /// context menu.
    #[test]
    fn the_plugin_menu_opens_in_the_overlay_at_the_click_above_a_docked_gui() {
        let at = egui::pos2(60.0, 12.0);
        let ctx = crate::fonts::context();
        menu_frame(&ctx, DOCKED, vec![]);
        for pressed in [true, false] {
            menu_frame(&ctx, DOCKED, right_click(at, pressed));
        }
        let (popup_id, out) = menu_frame(&ctx, DOCKED, vec![]);
        assert!(overlay_shown(&ctx, popup_id));
        let shown = ctx
            .memory(|m| m.area_rect(super::super::super::wrapper_overlay::overlay_id(popup_id)))
            .expect("the overlay");
        assert_eq!(shown.min, at, "at the click");
        assert!(text_rect(&out, "No plugin menu entries.").is_some());
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        menu_frame(&ctx, DOCKED, vec![escape]);
        menu_frame(&ctx, DOCKED, vec![]);
        assert!(!overlay_shown(&ctx, popup_id));

        let ctx = crate::fonts::context();
        menu_frame(&ctx, BarLayer::Plain, vec![]);
        for pressed in [true, false] {
            menu_frame(&ctx, BarLayer::Plain, right_click(at, pressed));
        }
        let (popup_id, out) = menu_frame(&ctx, BarLayer::Plain, vec![]);
        assert!(!overlay_shown(&ctx, popup_id));
        assert!(
            text_rect(&out, "No plugin menu entries.").is_some(),
            "egui's menu"
        );
    }

    /// The overlay lists the menu as `draw_clap_menu_items` draws it: an
    /// enabled entry carries its action, a disabled one and the headers none,
    /// a submenu flattens to a separator and an italic header, a checked entry
    /// shows selected.
    #[test]
    fn plugin_menu_rows_carry_their_actions_and_flatten_submenus() {
        let items = [
            ClapMenuItem::Title {
                title: "Fake".into(),
                enabled: true,
            },
            ClapMenuItem::Entry {
                label: "Reset".into(),
                enabled: true,
                action_id: 7,
            },
            ClapMenuItem::Entry {
                label: "Greyed".into(),
                enabled: false,
                action_id: 8,
            },
            ClapMenuItem::Separator,
            ClapMenuItem::BeginSubmenu {
                label: "More".into(),
                enabled: true,
            },
            ClapMenuItem::CheckEntry {
                label: "Oversample".into(),
                enabled: true,
                checked: true,
                action_id: 9,
            },
            ClapMenuItem::EndSubmenu,
        ];
        let (rows, actions) = clap_menu_picker_items(&items, &egui::Visuals::dark());
        assert_eq!(
            rows.len(),
            7,
            "the submenu adds a separator, its end nothing"
        );
        assert_eq!(
            actions,
            [None, Some(7), None, None, None, None, Some(9)],
            "Title, Reset, Greyed, separator, separator + More, Oversample"
        );
        let (rows, actions) = clap_menu_picker_items(&[], &egui::Visuals::dark());
        assert_eq!((rows.len(), actions), (1, vec![None]), "the empty note");
    }

    /// One frame of a wrapper bar with the slot's header knob flush right on
    /// `layer`; the bar's and the knob's rects.
    fn knob_bar_frame(
        ctx: &egui::Context,
        slot: &effects::EffectSlot,
        layer: BarLayer,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, egui::Rect) {
        let mut rects = (egui::Rect::NOTHING, egui::Rect::NOTHING);
        let _ = crate::headless_frame::run_frame(
            ctx,
            egui::RawInput {
                // The held modifiers are the ones the test's click carries.
                modifiers: events
                    .iter()
                    .find_map(|e| match e {
                        egui::Event::PointerButton { modifiers, .. } => Some(*modifiers),
                        _ => None,
                    })
                    .unwrap_or_default(),
                events,
                ..Default::default()
            },
            |ui| {
                let ctx = &ui.ctx().clone();
                let bar = wrapper_bar_panel(ctx, "bar").show_inside(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Tabs");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            draw_header_knob(ui, slot, None, layer)
                        })
                        .inner
                    })
                    .inner
                });
                rects = (bar.response.rect, bar.inner.expect("a Mix knob"));
            },
        );
        rects
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }
    }

    fn shift_right_click(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        let mut events = right_click(pos, pressed);
        if let Some(egui::Event::PointerButton { modifiers, .. }) = events.last_mut() {
            *modifiers = egui::Modifiers::SHIFT;
        }
        events
    }

    /// Above a docked GUI the Mix knob's type-in box opens inside the bar, left
    /// of the knob, straight from the right-click (no room for the menu
    /// there), and a typed value with Enter sets the control; otherwise a
    /// Shift+right-click opens the knob's menu and its "Type value" opens the
    /// box below the knob.
    #[test]
    fn the_header_knob_s_type_in_box_stays_in_the_bar_above_a_docked_gui() {
        let slot = probe_effect_slot("Fx", probe_controls_from([("Mix", 0.0, 100.0, 50.0)]));
        let edit_area = egui::Id::new(("header_knob", slot.id)).with("edit_area");
        let ctx = crate::fonts::context();
        let (bar, knob) = knob_bar_frame(&ctx, &slot, DOCKED, vec![]);
        for pressed in [true, false] {
            knob_bar_frame(&ctx, &slot, DOCKED, right_click(knob.center(), pressed));
        }
        knob_bar_frame(&ctx, &slot, DOCKED, vec![]);
        let shown = ctx.memory(|m| m.area_rect(edit_area)).expect("the box");
        assert!(bar.contains_rect(shown), "{shown:?} in {bar:?}");
        assert!(shown.right() <= knob.left(), "left of the knob");
        let mut typing = vec![key(egui::Key::End)];
        typing.extend((0..8).map(|_| key(egui::Key::Backspace)));
        typing.push(egui::Event::Text("40".into()));
        knob_bar_frame(&ctx, &slot, DOCKED, typing);
        knob_bar_frame(&ctx, &slot, DOCKED, vec![key(egui::Key::Enter)]);
        knob_bar_frame(&ctx, &slot, DOCKED, vec![]);
        assert!((slot.controls[0].value.get() - 40.0).abs() < 1e-3);

        let ctx = crate::fonts::context();
        let (_, knob) = knob_bar_frame(&ctx, &slot, BarLayer::Plain, vec![]);
        for pressed in [true, false] {
            knob_bar_frame(
                &ctx,
                &slot,
                BarLayer::Plain,
                shift_right_click(knob.center(), pressed),
            );
        }
        knob_bar_frame(&ctx, &slot, BarLayer::Plain, vec![]);
        let menu_area = egui::Id::new(("header_knob", slot.id)).with("menu_area");
        let menu = ctx.memory(|m| m.area_rect(menu_area)).expect("the menu");
        assert!(menu.top() >= knob.bottom(), "the menu is below the knob");
        // Its first entry, "Type value", a third of the way down.
        let entry = egui::pos2(menu.left() + 12.0, menu.top() + menu.height() / 6.0);
        for pressed in [true, false] {
            knob_bar_frame(&ctx, &slot, BarLayer::Plain, press(entry, pressed));
        }
        knob_bar_frame(&ctx, &slot, BarLayer::Plain, vec![]);
        let shown = ctx.memory(|m| m.area_rect(edit_area)).expect("the box");
        assert!(shown.top() >= knob.bottom(), "below the knob");
    }

    /// Above a docked GUI the Mix knob's live readout while dragging shows in
    /// the bar, left of the knob.
    #[test]
    fn the_header_knob_s_drag_readout_stays_in_the_bar_above_a_docked_gui() {
        let slot = probe_effect_slot("Fx", probe_controls_from([("Mix", 0.0, 100.0, 50.0)]));
        let readout = egui::Id::new(("header_knob", slot.id)).with("value_popup");
        let ctx = crate::fonts::context();
        let (bar, knob) = knob_bar_frame(&ctx, &slot, DOCKED, vec![]);
        let at = knob.center();
        knob_bar_frame(&ctx, &slot, DOCKED, press(at, true));
        for step in 1..4 {
            let pos = at - egui::vec2(0.0, 4.0 * step as f32);
            knob_bar_frame(&ctx, &slot, DOCKED, vec![egui::Event::PointerMoved(pos)]);
        }
        let shown = ctx.memory(|m| m.area_rect(readout)).expect("the readout");
        assert!(bar.contains_rect(shown), "{shown:?} in {bar:?}");
        assert!(shown.right() <= knob.left(), "left of the knob");
    }

    /// The narrowest width at which the bar's items keep a 4 pt gap, measured whole points up
    /// from the left: each bar's floor (its measured need plus slack) covers it.
    #[test]
    fn the_narrowest_wrapper_holds_its_bar_without_overlap() {
        for (name, gui, mix, pickers) in [
            ("instrument", false, false, 0),
            ("instrument with a GUI", true, false, 0),
            ("short effect", false, true, 0),
            ("full", true, true, 0),
            ("one picker", false, true, 1),
            ("two pickers", false, true, 2),
        ] {
            let fits = |w: f32| {
                bar_rects(w, gui, mix, pickers)
                    .windows(2)
                    .all(|pair| pair[0].right() + 4.0 <= pair[1].left())
            };
            let floor = bar_floor(gui, mix, pickers);
            let needed = (100..900)
                .find(|w| fits(*w as f32))
                .expect("some width fits");
            assert!(
                // Never wider than the need's slack: a picker costs the Sidechain label's 197,
                // so a MIDI in picker (a shorter label) leaves 16 more.
                (needed as f32 + 8.0..=needed as f32 + 24.0).contains(&floor),
                "the {name} bar needs {needed} pt, the floor is {floor}"
            );
            assert!(fits(floor), "{name}");
        }
    }
}

mod editor_retry {
    use super::*;
    use crate::web_catalog::editor_marks::{self, EditorMarks};
    use crate::web_catalog::probe::Quarantine;

    fn frame(
        ctx: &egui::Context,
        plugin: &std::path::Path,
        events: Vec<egui::Event>,
    ) -> egui::Rect {
        let mut rect = egui::Rect::NOTHING;
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    editor_retry_pill(ui, Some(plugin));
                    rect = ui.min_rect();
                });
            });
        });
        rect
    }

    #[test]
    fn retry_on_the_wrapper_bar_clears_the_marker() {
        crate::settings::with_temp_config_home(|| {
            let file = std::path::Path::new("/home/someone/.clap/Bad.clap");
            // An editor open that never returned.
            std::mem::forget(Quarantine::in_settings().unwrap().arm_editor(file).unwrap());
            editor_marks::install(EditorMarks::new(
                Quarantine::in_settings(),
                vec![file.to_path_buf()],
            ));
            let ctx = crate::fonts::context();
            let rect = frame(&ctx, file, vec![]);
            assert!(rect.width() > 10.0, "the Retry pill is drawn while held");

            let pos = egui::pos2(rect.right() - 4.0, rect.center().y);
            for pressed in [true, false] {
                frame(
                    &ctx,
                    file,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
            assert!(!editor_marks::is_held(file));
            assert!(Quarantine::in_settings()
                .unwrap()
                .pending_editors()
                .is_empty());
            assert!(
                frame(&ctx, file, vec![]).width() < 1.0,
                "no pill once cleared"
            );
        });
    }
}

mod external_window_button {
    use super::*;
    use crate::clap_host::fake_plugin::{fake_effect, FakeState};

    fn fake_slot(floating_gui: bool) -> (Arc<FakeState>, Arc<effects::EffectSlot>) {
        let state = Arc::new(FakeState::default());
        if floating_gui {
            state.answers.lock_ignore_poison().push(c"clap.gui");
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

    /// One frame of the button with `events`; its rect when drawn.
    fn frame(
        ctx: &egui::Context,
        slot: &effects::EffectSlot,
        events: Vec<egui::Event>,
    ) -> Option<egui::Rect> {
        let mut rect = None;
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            egui::CentralPanel::default().show_inside(ui, |ui| {
                rect = external_window_button(ctx, ui, &NativeGuiAccess(slot, None), "Fake");
            });
        });
        rect
    }

    fn click_at(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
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

    /// A click opens the plugin's window; the plugin closing it itself turns
    /// the button off (the next frame does not show it again), and a second
    /// click opens it once more.
    #[test]
    fn the_button_opens_the_window_and_follows_the_plugin_closing_it() {
        let ctx = crate::fonts::context();
        let (state, slot) = fake_slot(true);
        let rect = frame(&ctx, &slot, vec![]).expect("the button is drawn");
        assert!(state.take_gui_calls().is_empty(), "closed until clicked");

        frame(&ctx, &slot, click_at(rect.center(), true));
        frame(&ctx, &slot, click_at(rect.center(), false));
        assert_eq!(
            state.take_gui_calls(),
            ["create floating", "scale", "title Fake", "show"]
        );
        frame(&ctx, &slot, vec![]);
        assert!(state.take_gui_calls().is_empty(), "stays shown");

        state.close_gui(false);
        frame(&ctx, &slot, vec![]);
        frame(&ctx, &slot, vec![]);
        assert!(
            state.take_gui_calls().is_empty(),
            "closed by the plugin: not shown again"
        );

        frame(&ctx, &slot, click_at(rect.center(), true));
        frame(&ctx, &slot, click_at(rect.center(), false));
        assert_eq!(state.take_gui_calls(), ["show"]);
        assert!(slot.with_native_gui_mut(|g| g.external_window_visible()) == Some(true));
    }

    /// No button for a plugin that has no window of its own.
    #[test]
    fn no_button_without_an_external_window() {
        let ctx = crate::fonts::context();
        let (_, slot) = fake_slot(false);
        assert_eq!(frame(&ctx, &slot, vec![]), None);
    }
}
