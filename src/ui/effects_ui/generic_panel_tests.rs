//! Test-only: the one generic panel: parameter order, rows, control list, many parameters, keep-on-one-core.

use super::*;
use crate::app_tracks::OneCore;
use crate::ui::panel_probe::probe_controls_from;
use std::cell::Cell;

/// The texts of one frame of the panel and what it drew.
fn draw(
    controls: &[effects::EffectControl],
    header_knob: Option<usize>,
    track: Option<&crate::audio::TrackHandle>,
) -> (DrawnRows, Vec<String>) {
    let ctx = crate::fonts::context();
    let mut drawn = DrawnRows::default();
    let mut held = false;
    let facts = PluginFacts::default();
    let mut texts = Vec::new();
    for frame in 0..2 {
        let input = egui::RawInput {
            time: Some(frame as f64 * 0.05),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                drawn = draw_generic_panel(
                    ui,
                    controls,
                    header_knob,
                    &facts,
                    track.map(|t| (t, &mut held)),
                    Some(true),
                    None,
                    false,
                    None,
                );
            });
        });
        texts = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
    }
    (drawn, texts)
}

fn triadic_names() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for n in 1..=3 {
        names.push(format!("Osc {n} Waveform"));
        names.push(format!("Osc {n} Level"));
    }
    names.extend((1..=3).flat_map(|n| {
        [
            "Attack",
            "Attack Tension",
            "Decay",
            "Decay Tension",
            "Sustain",
            "Release",
            "Release Tension",
        ]
        .map(|param| format!("Osc {n} {param}"))
    }));
    names.push("Filter Cutoff".to_string());
    names
}

fn named(names: &[String]) -> Vec<effects::EffectControl> {
    probe_controls_from(names.iter().map(|n| (n.clone(), 0.0, 1.0, 0.5)))
}

/// The real Triadic Synth's parameters sit under module headers, in the
/// order the table first names them.
#[test]
fn the_triadic_synth_s_generic_tab_groups_its_parameters_under_modules() {
    let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
    let idx = app.add_track(crate::InstrumentKind::TriadicSynth);
    let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
        panic!("expected a Clap slot");
    };
    assert!(handle.controls.iter().all(|c| !c.meta().module.is_empty()));
    let (drawn, _) = draw(&handle.controls, None, None);
    assert_eq!(
        drawn.headers,
        [
            "Osc 1",
            "Osc 2",
            "Osc 3",
            "Mix",
            "Filter",
            "Pitch",
            "Filter LFO",
            "Voice",
            "Output",
            &format!("LFO{}Osc", crate::ui::icons::LEADS_TO),
        ]
    );
}

#[test]
fn the_triadic_synth_lists_exactly_its_parameters_in_order() {
    let names = triadic_names();
    let controls = named(&names);
    let (drawn, texts) = draw(&controls, None, None);
    let indices: Vec<usize> = drawn.rows.iter().map(|(i, _)| *i).collect();
    assert_eq!(indices, (0..names.len()).collect::<Vec<_>>());
    let labels: Vec<&String> = texts.iter().filter(|t| names.contains(t)).collect();
    assert_eq!(
        labels,
        names.iter().collect::<Vec<_>>(),
        "row labels, in order"
    );
    for cluster_word in ["Osc 1", "Osc 2", "Osc 3", "Sample:"] {
        assert!(
            !texts.iter().any(|t| t == cluster_word),
            "cluster widget {cluster_word:?} drawn: {texts:?}"
        );
    }
}

#[test]
fn a_vst3_shaped_control_set_gets_plain_rows() {
    let controls = named(&["Gain".to_string(), "Program".to_string()]);
    controls[0].set_meta(effects::ControlMeta {
        module: Arc::from(""),
        flags: effects::ControlFlags::from_vst3(1, 0),
        step_count: 0,
    });
    controls[1].set_meta(effects::ControlMeta {
        module: Arc::from(""),
        flags: effects::ControlFlags::from_vst3(1 | 16, 0),
        step_count: 0,
    });
    let (drawn, _) = draw(&controls, None, None);
    assert_eq!(drawn.rows, [(0, RowKind::Slider)], "hidden skipped");
    assert!(drawn.headers.is_empty());
}

#[test]
fn an_effect_with_modules_groups_them_and_skips_the_header_knob() {
    let controls = named(&["Mix".to_string(), "Drive".to_string(), "Tone".to_string()]);
    let module = |m: &str| effects::ControlMeta {
        module: Arc::from(m),
        flags: effects::ControlFlags::DEFAULT,
        step_count: 0,
    };
    controls[1].set_meta(module("Stage"));
    controls[2].set_meta(module("Stage"));
    let promoted = header_knob_index(&controls);
    assert_eq!(promoted, Some(0));
    let (drawn, _) = draw(&controls, promoted, None);
    assert_eq!(drawn.headers, ["Stage"]);
    let indices: Vec<usize> = drawn.rows.iter().map(|(i, _)| *i).collect();
    assert_eq!(indices, [1, 2]);
}

/// Live regression: `horizontal_centered` took the whole panel for the Test Note row,
/// so the parameter rows were never drawn.
#[test]
fn the_parameter_rows_are_drawn_below_the_test_note_row() {
    let controls = named(&["Alpha".to_string(), "Beta".to_string()]);
    let track = crate::audio::TrackHandle::new(1);
    let facts = PluginFacts::default();
    let ctx = crate::fonts::context();
    let mut held = false;
    let mut texts: Vec<(String, egui::Rect)> = Vec::new();
    for frame in 0..2 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(460.0, 400.0),
            )),
            time: Some(frame as f64 * 0.05),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_generic_panel(
                    ui,
                    &controls,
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
        texts = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect();
    }
    let find = |name: &str| {
        texts
            .iter()
            .find(|(t, _)| t.starts_with(name))
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("{name} not drawn: {texts:?}"))
    };
    let button = find("Test Note");
    let alpha = find("Alpha");
    let beta = find("Beta");
    assert!(
        button.top() < 40.0,
        "the Test Note row sits at the top: {button:?}"
    );
    assert!(alpha.top() > button.bottom(), "{alpha:?} under {button:?}");
    assert!(beta.top() > alpha.bottom(), "{beta:?} under {alpha:?}");
}

#[test]
fn the_generic_head_runs_facts_then_reload_and_test_note_then_the_sleep_checkbox_then_the_list() {
    let controls = named(&["Alpha".to_string()]);
    let track = crate::audio::TrackHandle::new(1);
    let facts = PluginFacts {
        format: "CLAP",
        version: Some("1.3.4".into()),
        licence: Some("GPL-3.0".into()),
        ..PluginFacts::default()
    }
    .with_latency(512, 48_000);
    let ctx = crate::fonts::context();
    let mut held = false;
    let mut rects: Vec<(String, egui::Rect)> = Vec::new();
    for frame in 0..2 {
        let input = egui::RawInput {
            time: Some(frame as f64 * 0.05),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_generic_panel(
                    ui,
                    &controls,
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
        rects = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect();
    }
    let find = |needle: &str| {
        rects
            .iter()
            .find(|(t, _)| t.contains(needle))
            .unwrap_or_else(|| panic!("{needle} not drawn: {rects:?}"))
            .1
    };
    let line = find("CLAP · 1.3.4 · GPL-3.0, latency 10.7 ms");
    let reload = find("Reload plugin");
    let test_note = find("Test Note");
    let sleep = find("May be put to sleep when silent");
    let alpha = find("Alpha");
    assert!(reload.top() >= line.bottom(), "{line:?} above {reload:?}");
    assert!(
        test_note.left() > reload.right(),
        "{reload:?} {test_note:?}"
    );
    assert!(
        (reload.center().y - test_note.center().y).abs() <= 2.0,
        "{reload:?} {test_note:?}"
    );
    assert!(sleep.top() >= reload.bottom(), "{reload:?} above {sleep:?}");
    assert!(alpha.top() >= sleep.bottom(), "{sleep:?} above {alpha:?}");
}

#[test]
fn an_effects_generic_head_has_reload_and_the_checkbox_but_no_test_note() {
    let controls = named(&["Alpha".to_string()]);
    let (_, texts) = draw(&controls, None, None);
    for wanted in ["Reload plugin", "May be put to sleep when silent"] {
        assert!(texts.iter().any(|t| t == wanted), "{wanted}: {texts:?}");
    }
    assert!(!texts.iter().any(|t| t.contains("Test Note")), "{texts:?}");
}

#[test]
fn the_list_scrollbar_stays_at_the_panels_right_edge_with_every_module_collapsed() {
    // More than `MODULES_OPEN_UP_TO` visible controls start with every module closed.
    let names: Vec<String> = (0..MODULES_OPEN_UP_TO + 5)
        .map(|i| format!("P{i}"))
        .collect();
    let controls = named(&names);
    for control in &controls {
        control.set_meta(effects::ControlMeta {
            module: Arc::from("Stage"),
            flags: effects::ControlFlags::DEFAULT,
            step_count: 0,
        });
    }
    let ctx = crate::fonts::context();
    let facts = PluginFacts::default();
    let mut bar = egui::Rect::NOTHING;
    let mut list = egui::Rect::NOTHING;
    for frame in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(460.0, 400.0),
            )),
            time: Some(frame as f64 * 0.05),
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                bar = ui.max_rect();
                list = draw_generic_panel(
                    ui,
                    &controls,
                    None,
                    &facts,
                    None,
                    Some(true),
                    None,
                    false,
                    None,
                )
                .list
                .unwrap();
            });
        });
    }
    let (_, texts) = draw(&controls, None, None);
    assert!(!texts.iter().any(|t| t == "P0"), "collapsed: {texts:?}");
    assert!(
        (list.right() - bar.right()).abs() <= 0.5,
        "the list spans the panel: {list:?} in {bar:?}"
    );
}

#[test]
fn the_test_note_button_is_for_instruments_only() {
    let controls = named(&["A".to_string()]);
    let track = crate::audio::TrackHandle::new(1);
    let (_, with) = draw(&controls, None, Some(&track));
    assert!(with.iter().any(|t| t.contains("Test Note")), "{with:?}");
    let (_, without) = draw(&controls, None, None);
    assert!(
        !without.iter().any(|t| t.contains("Test Note")),
        "{without:?}"
    );
}

#[test]
fn the_keyboard_greys_the_keys_a_plugin_cannot_sound_and_only_those() {
    use crate::clap_host::{instantiate_instrument, plugins_in_file, ClapInstrument};
    // The winds sound a few octaves of the strip; the piano names no range, so all keys play.
    for (dir, file, distinct_white_fills) in [
        ("slimphonic_winds", "winds.clap", 2),
        ("slimphonic_piano", "piano.clap", 1),
    ] {
        let info = plugins_in_file(&crate::plugin_library::bundled_clap(dir, file))
            .unwrap_or_default()
            .remove(0);
        let (mut plugin, controls) = instantiate_instrument(&info, 48_000, 256).expect("hosts");
        let main = std::cell::RefCell::new(
            plugin
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .and_then(|i| i.main_thread_mut())
                .expect("the main-thread half"),
        );
        let call_main = |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
            f(&mut **main.borrow_mut());
        };
        let track = crate::audio::TrackHandle::new(1);
        let (mut held, facts) = (false, PluginFacts::default());
        let shapes = crate::ui::panel_probe::painted_shapes(|ui| {
            draw_generic_panel(
                ui,
                &controls,
                None,
                &facts,
                Some((&track, &mut held)),
                Some(true),
                Some(&call_main),
                false,
                None,
            );
        });
        // A white key spans the strip's whole height; a black one does not.
        let mut fills = Vec::new();
        for shape in shapes {
            crate::ui::panel_probe::walk(&shape, &mut |s| {
                if let egui::Shape::Rect(r) = s {
                    let tall = r.rect.height() == super::super::sampler_ui::STRIP_HEIGHT;
                    if tall && r.fill.a() == 255 && !fills.contains(&r.fill) {
                        fills.push(r.fill);
                    }
                }
            });
        }
        assert_eq!(fills.len(), distinct_white_fills, "{file}: {fills:?}");
    }
}

mod generic_control_list {
    use super::*;
    use crate::clap_host::{instantiate, plugins_in_file, ClapEffect};
    use std::cell::RefCell;

    fn plugin(dir: &str, file: &str) -> crate::clap_host::ClapPluginInfo {
        let path = crate::plugin_library::bundled_clap(dir, file);
        plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("committed")
    }

    fn probe() -> (Box<dyn effects::Effect>, Vec<effects::EffectControl>) {
        instantiate(
            &plugin("slimphonic_test_probe", "test_probe.clap"),
            48_000,
            512,
        )
        .expect("loads")
    }

    fn draw(
        controls: &[effects::EffectControl],
        main: Option<&RefCell<&mut crate::clap_host::ClapMainThread>>,
        frames: usize,
    ) -> DrawnRows {
        let call_main = |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
            f(&mut **main.unwrap().borrow_mut());
        };
        let ctx = crate::fonts::context();
        let mut drawn = DrawnRows::default();
        for frame in 0..frames {
            let input = egui::RawInput {
                time: Some(frame as f64 * 0.05),
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    drawn = generic_control_list(
                        ui,
                        controls,
                        &|_| false,
                        main.map(|_| &call_main as MainThreadCall),
                        false,
                    );
                });
            });
        }
        drawn
    }

    #[test]
    fn each_flag_gets_its_widget_and_hidden_is_skipped_without_renumbering() {
        let (_effect, controls) = probe();
        let drawn = draw(&controls, None, 2);
        use RowKind::*;
        assert_eq!(
            drawn.rows,
            [
                (0, Slider),
                (2, ReadOnly),
                (3, Bypass),
                (4, Slider),
                (5, Stepped),
                (6, Stepped),
                (7, Stepped),
                (8, Stepped),
                (9, Stepped),
                (10, Stepped),
                (11, Stepped),
                (12, Slider),
                (13, Stepped),
                (14, Stepped),
                (15, Stepped),
                (16, Stepped)
            ],
            "index 1 (Hidden) is absent, every other row keeps its index"
        );
        assert_eq!(controls.len(), 17);
        assert_eq!(&*controls[1].name(), "Hidden");
        assert_eq!(&*controls[6].name(), "Shape");
    }

    #[test]
    fn modules_become_headers_and_a_moduleless_plugin_stays_flat() {
        let (_effect, controls) = probe();
        let drawn = draw(&controls, None, 1);
        assert_eq!(
            drawn.headers,
            ["Probe/Flags", "Probe/Enum", "Probe/Control", "Probe/Fault"]
        );
        let plain: Vec<_> = ["A", "B"]
            .iter()
            .map(|n| {
                effects::EffectControl::new(
                    n.to_string(),
                    Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
                    0.0,
                    1.0,
                    0.0,
                )
            })
            .collect();
        let drawn = draw(&plain, None, 1);
        assert!(drawn.headers.is_empty());
        assert_eq!(drawn.rows.len(), 2);
    }

    #[test]
    fn an_enum_shows_the_plugin_text_and_asks_once_per_value() {
        let (mut effect, controls) = probe();
        let main = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .unwrap()
            .main_thread_mut()
            .unwrap();
        controls[6].value.set(1.0);
        assert_eq!(main.param_text(6, 1.0).as_deref(), Some("Saw"));
        assert_eq!(main.param_text(6, 1.0).as_deref(), Some("Saw"));
        assert_eq!(main.text_queries, 1, "the second ask is a compare");
        assert_eq!(main.param_text(6, 2.0).as_deref(), Some("Square"));
        assert_eq!(main.text_queries, 2, "a new value is asked once");
        let cell = RefCell::new(main);
        draw(&controls, Some(&cell), 1);
        let after_one_frame = cell.borrow().text_queries;
        draw(&controls, Some(&cell), 4);
        assert_eq!(
            cell.borrow().text_queries,
            after_one_frame,
            "more frames over unchanged values ask the plugin nothing"
        );
    }

    #[test]
    fn the_parametric_eq_type_param_shows_its_names() {
        let (mut effect, controls) = instantiate(
            &plugin("slimphonic_parametric_eq", "parametric_eq.clap"),
            48_000,
            512,
        )
        .expect("loads");
        let index = controls
            .iter()
            .position(|c| c.has_name("Band 1 Type"))
            .expect("Band 1 Type");
        assert!(row_kind(controls[index].flags()) == RowKind::Stepped);
        let main = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .unwrap()
            .main_thread_mut()
            .unwrap();
        assert_eq!(main.param_text(index, 0.0).as_deref(), Some("Off"));
        assert_eq!(main.param_text(index, 5.0).as_deref(), Some("Peaking"));
    }
}

#[test]
fn value_text_keeps_at_most_five_decimals_and_fits_the_sample() {
    assert_eq!(value_number_text(120.0), "120");
    assert_eq!(value_number_text(4.986751234), "4.98675");
    assert_eq!(value_number_text(0.5), "0.5");
    assert_eq!(value_box_text("4.986751234 ms"), "4.98675 ms");
    assert_eq!(
        value_box_text("82 % ~4.5:1"),
        "82 % ~4.5:1",
        "the sample fits whole"
    );
    assert_eq!(
        value_box_text("1.2.3456789"),
        "1.2.34567",
        "each decimal run"
    );
    assert_eq!(value_box_text("Very long plugin text"), "Very long …");
}

/// A long value can't widen its row: every row's widget column and
/// value box keep the same edges whatever the value reads.
#[test]
fn a_long_value_keeps_the_rows_lined_up() {
    let control = |name: &str, value: f32, max: f32| {
        effects::EffectControl::new(
            name.to_string(),
            Arc::new(crate::atomic_value::AtomicF32::new(value)),
            0.0,
            max,
            value,
        )
    };
    let controls = [
        control("Beats Per Minute", 120.0, 200.0),
        control("Chorus Delay 1", 4.986_751, 10.0),
        control("Ratio", 1_234.567_9, 100_000.0),
    ];
    let ctx = crate::fonts::context();
    let mut rects = Vec::new();
    let mut value_width = 0.0;
    for _ in 0..2 {
        rects.clear();
        let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                value_width = generic_value_width(ui);
                for c in &controls {
                    rects.push(generic_control_row(ui, c, None));
                }
            });
        });
    }
    let first = rects[0];
    for r in &rects {
        assert!((r.widget.left() - first.widget.left()).abs() < 0.5, "{r:?}");
        assert!(
            (r.widget.right() - first.widget.right()).abs() < 0.5,
            "{r:?}"
        );
    }
    assert!(
        first.widget.width()
            <= GENERIC_SLIDER_WIDTH + ctx.global_style().spacing.item_spacing.x + value_width + 0.5,
        "the column holds the rail and one fixed box: {first:?}"
    );
}

/// Right-clicks a generic row; returns how often it reached the plugin's
/// main thread (the value's text every frame, the param's menu on the
/// right-click).
fn right_click_row(with_menu: bool) -> usize {
    let control = effects::EffectControl::new(
        "Cutoff".to_string(),
        Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
        0.0,
        1.0,
        0.5,
    );
    let calls = Cell::new(0);
    let call_main = |_: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
        calls.set(calls.get() + 1);
    };
    let ctx = crate::fonts::context();
    let pos = egui::pos2(20.0, 10.0);
    for (frame, pressed) in [None, Some(true), Some(false), None, None]
        .into_iter()
        .enumerate()
    {
        let mut events = vec![egui::Event::PointerMoved(pos)];
        if let Some(pressed) = pressed {
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let input = egui::RawInput {
            time: Some(frame as f64 * 0.05),
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let plugin = PluginRow {
                    index: 3,
                    call_main: &call_main,
                    context_menu: with_menu,
                };
                generic_control_row(ui, &control, Some(plugin));
            });
        });
    }
    calls.get()
}

/// The `clap.context-menu` a generic effect row had, every generic row
/// (a CLAP instrument's too) now gets through the one row widget.
#[test]
fn a_right_click_asks_the_plugin_for_the_param_menu() {
    assert!(right_click_row(true) > right_click_row(false));
}

/// A stepped VST3 param (normalized 0..1, `stepCount` 4) dragged across
/// its slider reaches exactly its five values (the review's C3: a step
/// of 1 reached only the ends).
#[test]
fn a_four_step_param_reaches_all_five_values() {
    let control = effects::EffectControl::new(
        "Mode".to_string(),
        Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
        0.0,
        1.0,
        0.0,
    )
    .with_meta(effects::ControlMeta {
        flags: effects::ControlFlags::from_vst3(vst3_abi::PARAM_CAN_AUTOMATE, 4),
        step_count: 4,
        ..Default::default()
    });
    let ctx = crate::fonts::context();
    let frame = |events: Vec<egui::Event>, n: usize| {
        let input = egui::RawInput {
            time: Some(n as f64 * 0.05),
            events,
            ..Default::default()
        };
        let mut rects = None;
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                rects = Some(generic_control_row(ui, &control, None));
            });
        });
        rects.unwrap()
    };
    let rail = frame(Vec::new(), 0).widget;
    let (left, right, y) = (
        rail.left(),
        rail.left() + GENERIC_SLIDER_WIDTH,
        rail.center().y,
    );
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let start = egui::pos2(left, y);
    frame(
        vec![egui::Event::PointerMoved(start), button(start, true)],
        1,
    );
    let mut seen = Vec::new();
    for i in 0..=40 {
        let pos = egui::pos2(left + (right - left) * i as f32 / 40.0, y);
        frame(vec![egui::Event::PointerMoved(pos)], 2 + i);
        let value = control.value.get();
        if !seen.contains(&value) {
            seen.push(value);
        }
    }
    assert_eq!(seen, [0.0, 0.25, 0.5, 0.75, 1.0]);
}

/// A plugin with thousands of parameters (Fire has 4634) lays out only the rows in
/// view: drawing all of them cost ~12 ms a frame in release.
#[test]
fn the_generic_list_draws_only_the_rows_in_view() {
    let controls: Vec<effects::EffectControl> = (0..3000)
        .map(|i| {
            effects::EffectControl::new(
                format!("Param {i}"),
                Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
                0.0,
                1.0,
                0.5,
            )
        })
        .collect();
    let facts = PluginFacts::default();
    let ctx = crate::fonts::context();
    let mut drawn = DrawnRows::default();
    for _ in 0..2 {
        let _ = crate::headless_frame::run_frame(
            &ctx,
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    drawn = draw_generic_panel(
                        ui,
                        &controls,
                        None,
                        &facts,
                        None,
                        Some(true),
                        None,
                        false,
                        None,
                    );
                });
            },
        );
    }
    assert!(
        !drawn.rows.is_empty() && drawn.rows[0].0 == 0,
        "the top rows are drawn"
    );
    assert!(drawn.rows.len() < 60, "{} rows laid out", drawn.rows.len());
}

/// Clicks the row's checkbox (press and release on two frames) and returns what the
/// row reported on each frame.
fn click_row(one_core: OneCore) -> Vec<Option<bool>> {
    let ctx = crate::fonts::context();
    let mut at = egui::Pos2::ZERO;
    let mut picks = Vec::new();
    let frame = |events: Vec<egui::Event>, picks: &mut Vec<Option<bool>>, at: &mut egui::Pos2| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                *at = ui.cursor().min + egui::vec2(8.0, 8.0);
                picks.push(keep_on_one_core_row(ui, one_core));
            });
        });
    };
    frame(Vec::new(), &mut picks, &mut at);
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let pos = at;
    frame(
        vec![egui::Event::PointerMoved(pos), press(pos, true)],
        &mut picks,
        &mut at,
    );
    frame(vec![press(pos, false)], &mut picks, &mut at);
    picks
}

#[test]
fn the_checkbox_shows_the_effective_value_and_a_click_turns_it() {
    let kept = OneCore {
        kept: true,
        listed: false,
    };
    assert_eq!(
        click_row(kept).last(),
        Some(&Some(false)),
        "checked, so a click unchecks"
    );
    let shared = OneCore {
        kept: false,
        listed: false,
    };
    assert_eq!(click_row(shared).last(), Some(&Some(true)));
}

#[test]
fn a_listed_plugin_s_checkbox_ignores_clicks() {
    let listed = OneCore {
        kept: true,
        listed: true,
    };
    assert!(click_row(listed).iter().all(Option::is_none));
}

#[test]
fn the_generic_tab_row_glows_behind_its_handle() {
    let controls = named(&["Cutoff".to_string()]);
    controls[0].heard.set_glow(Some([200, 40, 40]));
    let ctx = crate::fonts::context();
    // The app's round slider handle, not egui's default.
    ctx.set_visuals(crate::theme::daw_visuals());
    let facts = PluginFacts::default();
    let mut shapes: Vec<egui::Shape> = Vec::new();
    for frame in 0..2 {
        let input = egui::RawInput {
            time: Some(frame as f64 * 0.05),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_generic_panel(
                    ui,
                    &controls,
                    None,
                    &facts,
                    None,
                    Some(true),
                    None,
                    false,
                    None,
                );
            });
        });
        shapes = out.shapes.iter().map(|s| s.shape.clone()).collect();
    }
    fn circles(shape: &egui::Shape, out: &mut Vec<egui::epaint::CircleShape>) {
        match shape {
            egui::Shape::Circle(c) => out.push(*c),
            egui::Shape::Vec(inner) => inner.iter().for_each(|s| circles(s, out)),
            _ => {}
        }
    }
    let mut all = Vec::new();
    shapes.iter().for_each(|s| circles(s, &mut all));
    let fills = crate::ui::widgets::glow_layer_fills([200, 40, 40], false);
    let glow: Vec<usize> = (0..all.len())
        .filter(|&i| fills.contains(&all[i].fill))
        .collect();
    assert_eq!(glow.len(), 6, "one glow of six discs");
    let centre = all[glow[0]].center;
    let handle = (glow[5] + 1..all.len())
        .find(|&i| !fills.contains(&all[i].fill) && (all[i].center - centre).length() < 0.6)
        .expect("the slider handle is painted after the glow, at its centre");
    assert!(handle > glow[5]);
}

/// What the Generic tab reads from `text` typed into the bundled Delay's parameter `name`,
/// with the real plugin behind the row.
fn typed_into_the_delay(name: &str, text: &str) -> Option<f64> {
    use crate::audio_backend::fake::FakeBackend;
    let (backend, _driver) = FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    let track = app.add_empty_instrument_track();
    let chain = app.tracks[track].track.clone();
    let path = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    app.add_effect_to_chain(
        &chain.effects,
        &crate::AnyPluginInfo::from_arc(Arc::new(info)),
    );
    let slot = chain.effects.snapshot().remove(0);
    let index = slot
        .controls
        .iter()
        .position(|c| &*c.name() == name)
        .expect("the Delay has this parameter");
    let call_main = |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
        slot.host.with_clap_main_thread(|main| f(main));
    };
    let row = PluginRow {
        index,
        call_main: &call_main,
        context_menu: false,
    };
    let stepped = row_kind(slot.controls[index].flags()) == RowKind::Stepped;
    typed_value(Some(row), stepped, text)
}

/// "3" typed into the Delay's Div L is the plugin's to refuse: the app must not read it as a
/// number and clamp it onto the last division.
#[test]
fn a_number_typed_into_a_choice_on_the_generic_tab_changes_nothing() {
    assert_eq!(typed_into_the_delay("Div L", "3"), None);
    assert_eq!(typed_into_the_delay("Sync", "1"), None);
    assert_eq!(typed_into_the_delay("Sync", "Free"), Some(0.0));
    assert!(typed_into_the_delay("Div L", "1/8").is_some());
}

#[test]
fn a_number_typed_into_a_continuous_parameter_without_a_unit_is_read() {
    assert_eq!(typed_into_the_delay("Time L", "250"), Some(250.0));
    assert_eq!(typed_into_the_delay("Time L", "250 ms"), Some(250.0));
    assert_eq!(typed_into_the_delay("Time L", "loud"), None);
}

/// The head rows and the parameters are one scroll area; an instrument's keyboard stays put.
#[test]
fn the_whole_generic_tab_scrolls_as_one_above_a_fixed_keyboard() {
    let names: Vec<String> = (0..40).map(|i| format!("Q{i}")).collect();
    let controls = named(&names);
    let track = crate::audio::TrackHandle::new(1);
    let ctx = crate::fonts::context();
    let facts = PluginFacts::default();
    // One frame with the pointer over the area and `wheel` points scrolled: the text
    // positions drawn and the top of a white key.
    let frame = |wheel: f32| {
        let mut held = false;
        let mut extra = |ui: &mut egui::Ui| {
            ui.label("Extra");
        };
        let mut events = vec![egui::Event::PointerMoved(egui::pos2(200.0, 100.0))];
        if wheel != 0.0 {
            events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, wheel),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(460.0, 300.0),
            )),
            events,
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_generic_panel(
                    ui,
                    &controls,
                    None,
                    &facts,
                    Some((&track, &mut held)),
                    Some(true),
                    None,
                    false,
                    Some(&mut extra),
                );
            });
        });
        let mut texts: Vec<(String, f32)> = Vec::new();
        // A white key spans the strip's whole height.
        let mut key_top = f32::NAN;
        for shape in &out.shapes {
            crate::ui::panel_probe::walk(&shape.shape, &mut |s| match s {
                egui::Shape::Text(t) => texts.push((t.galley.text().to_string(), t.pos.y)),
                egui::Shape::Rect(r)
                    if r.rect.height() == super::super::sampler_ui::STRIP_HEIGHT
                        && r.fill.a() == 255 =>
                {
                    key_top = r.rect.top();
                }
                _ => {}
            });
        }
        (texts, key_top)
    };
    let y_of =
        |texts: &[(String, f32)], name: &str| texts.iter().find(|t| t.0 == name).map(|t| t.1);
    frame(0.0);
    let (before, key_before) = frame(0.0);
    let reload = y_of(&before, "Reload plugin").expect("the head is drawn");
    let order = [
        "Reload plugin",
        "May be put to sleep when silent",
        "Extra",
        "Q0",
    ]
    .map(|n| y_of(&before, n).unwrap_or(f32::NAN));
    assert!(
        order.windows(2).all(|w| w[0] < w[1]),
        "head order {order:?}"
    );
    let mut after = Vec::new();
    let mut key_after = 0.0;
    for _ in 0..12 {
        (after, key_after) = frame(-400.0);
    }
    assert!(
        y_of(&after, "Reload plugin").is_none_or(|y| y < reload - 20.0),
        "the head rows scroll with the list"
    );
    assert!(
        y_of(&after, "Q39").is_some(),
        "the last parameter comes into view"
    );
    assert!(key_before.is_finite(), "the keyboard is drawn");
    assert_eq!(key_before, key_after, "the keyboard stays at the foot");
}

#[test]
fn every_generic_row_draws_the_modulated_value_and_edits_the_set_one() {
    use crate::ui::widgets::param_widget_tests::{assert_widget, Gesture};
    use clap_abi::{CLAP_PARAM_IS_BYPASS, CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED};
    // The part of the row's widget to take hold of: the rail at its left, the value box after.
    let rail = |r: egui::Rect| r.with_max_x(r.left() + GENERIC_SLIDER_WIDTH);
    let boxed = |r: egui::Rect| r.with_min_x(r.left() + GENERIC_SLIDER_WIDTH);
    let whole = |r: egui::Rect| r;
    type Part<'a> = &'a dyn Fn(egui::Rect) -> egui::Rect;
    let rows: [(&str, u32, f32, Gesture, Part); 6] = [
        ("slider", 0, 10.0, Gesture::Drag, &rail),
        ("value box", 0, 10.0, Gesture::Drag, &boxed),
        (
            "stepped slider",
            CLAP_PARAM_IS_STEPPED,
            10.0,
            Gesture::Drag,
            &rail,
        ),
        (
            "stepped value box",
            CLAP_PARAM_IS_STEPPED,
            10.0,
            Gesture::Drag,
            &boxed,
        ),
        (
            "read-only",
            CLAP_PARAM_IS_READONLY,
            10.0,
            Gesture::Look,
            &whole,
        ),
        ("bypass", CLAP_PARAM_IS_BYPASS, 1.0, Gesture::Click, &whole),
    ];
    let control = |flags: u32, max: f32| {
        let controls = probe_controls_from([("P", 0.0, max, 0.0)]);
        controls[0].set_meta(effects::ControlMeta {
            module: Arc::from(""),
            flags: effects::ControlFlags::from_clap(flags),
            step_count: 0,
        });
        controls
    };
    for (name, flags, max, gesture, part) in rows {
        let controls = control(flags, max);
        assert_widget(name, &controls[0], gesture, &mut |ui| {
            part(generic_control_row(ui, &controls[0], None).widget)
        });
    }
    // Between two steps: egui would round it, and the rounding must not read as an edit.
    let controls = control(CLAP_PARAM_IS_STEPPED, 10.0);
    controls[0].value.set(2.0);
    controls[0].cell().stamp_motion(10, 7.6);
    let (_, texts) = crate::atomic_value::with_shown_block(10, || draw(&controls, None, None));
    assert!(texts.iter().any(|t| t == "8"), "{texts:?}");
    assert_eq!(controls[0].value.get(), 2.0);
}
