use super::*;
use crate::ui::panel_probe::probe_controls_from;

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
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                drawn = draw_generic_panel(
                    ui,
                    controls,
                    header_knob,
                    &facts,
                    track.map(|t| (t, &mut held)),
                    true,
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
    names.extend(
        super::super::widgets::ADSR_PARAM_NAMES
            .iter()
            .map(|n| n.to_string()),
    );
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
            "Amp envelope",
            "Mix",
            "Filter",
            "LFO",
            "Voice",
            "Output"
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
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_generic_panel(
                    ui,
                    &controls,
                    None,
                    &facts,
                    Some((&track, &mut held)),
                    true,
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
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_generic_panel(
                    ui,
                    &controls,
                    None,
                    &facts,
                    Some((&track, &mut held)),
                    true,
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
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                bar = ui.max_rect();
                list =
                    draw_generic_panel(ui, &controls, None, &facts, None, true, None, false, None)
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
