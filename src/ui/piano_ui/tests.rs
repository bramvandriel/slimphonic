//! Test-only: the Slim Piano's panel headless: the view from parameter values, which knobs
//! each sound draws, the selector's one action, the failure line, both sizes and the window
//! size sent once per Sound switch.

use super::*;
use crate::ui::effects_ui::{fit_window_on_change, panel_knob_formats};
use crate::ui::BundledInstrumentKind;

fn handle(sound: Sound) -> Arc<InstrumentHandle> {
    probe_instrument_handle(crate::BUNDLED_PIANO_ID, "Slim Piano", probe_controls(sound))
}

fn set(controls: &[effects::EffectControl], name: &str, value: f32) {
    find(controls, name).unwrap().value.set(value);
}

fn target(controls: &[effects::EffectControl]) -> PresetTarget<'_> {
    PresetTarget {
        plugin_id: crate::BUNDLED_PIANO_ID,
        controls,
        host: None,
    }
}

/// One frame of the panel over `handle` with `events`; returns the actions and every text drawn
/// with its position.
fn frame(
    ctx: &egui::Context,
    handle: &InstrumentHandle,
    failure: Option<String>,
    events: Vec<egui::Event>,
) -> (Vec<PianoAction>, Vec<(String, egui::Pos2)>) {
    let mut actions = Vec::new();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 400.0),
        )),
        events,
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let view = piano_view(&handle.controls, failure.clone());
            actions = draw_view(ui, &view, &handle.controls, 1, &target(&handle.controls));
        });
    });
    let mut texts = Vec::new();
    fn collect(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
        match shape {
            egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.pos)),
            egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    for clipped in &out.shapes {
        collect(&clipped.shape, &mut texts);
    }
    (actions, texts)
}

fn has(texts: &[(String, egui::Pos2)], text: &str) -> bool {
    texts.iter().any(|(t, _)| t == text)
}

#[test]
fn the_view_is_built_from_parameter_values_alone() {
    let controls = probe_controls(Sound::Grand);
    set(&controls, "Level", -6.0);
    set(&controls, "Width", 1.3);
    set(&controls, "Tone", 0.7);
    let view = piano_view(&controls, None);
    let shown: Vec<(&str, &str)> = view
        .knobs
        .iter()
        .map(|k| (k.label, k.text.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("Tone", "70%"),
            ("Touch", "50%"),
            ("Resonance", "50%"),
            ("Mechanics", "30%"),
            ("Width", "130%"),
            ("Level", "-6.0 dB"),
        ]
    );
    assert_eq!(view.sound, Sound::Grand);
    assert_eq!(view.failure, None);
}

#[test]
fn the_electric_sound_adds_tremolo_chorus_and_drive() {
    let grand = piano_view(&probe_controls(Sound::Grand), None);
    let electric = piano_view(&probe_controls(Sound::Electric), None);
    let labels = |v: &PianoView| v.knobs.iter().map(|k| k.label).collect::<Vec<_>>();
    assert_eq!(labels(&grand).len(), 6);
    assert_eq!(
        labels(&electric)[6..],
        ["Tremolo", "Chorus", "Drive"],
        "{:?}",
        labels(&electric)
    );
}

#[test]
fn the_electric_knobs_are_drawn_only_for_the_electric_sound() {
    let ctx = crate::fonts::context();
    let (_, grand) = frame(&ctx, &handle(Sound::Grand), None, vec![]);
    let (_, electric) = frame(&ctx, &handle(Sound::Electric), None, vec![]);
    for label in ["Tone", "Touch", "Resonance", "Mechanics", "Width", "Level"] {
        assert!(has(&grand, label) && has(&electric, label), "{label}");
    }
    for label in ["Tremolo", "Chorus", "Drive"] {
        assert!(!has(&grand, label), "{label} on the grand");
        assert!(has(&electric, label), "{label} missing on the electric");
    }
}

#[test]
fn clicking_the_other_sound_yields_one_set_sound_action_and_no_knob_changes() {
    let ctx = crate::fonts::context();
    let h = handle(Sound::Grand);
    let before: Vec<f32> = h.controls.iter().map(|c| c.value.get()).collect();
    let (_, texts) = frame(&ctx, &h, None, vec![]);
    let (_, at) = texts.iter().find(|(t, _)| t == "Electric").unwrap();
    let click = *at + egui::vec2(8.0, 6.0);
    let button = |pressed| egui::Event::PointerButton {
        pos: click,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let (actions, _) = frame(
        &ctx,
        &h,
        None,
        vec![
            egui::Event::PointerMoved(click),
            button(true),
            button(false),
        ],
    );
    assert_eq!(actions, [PianoAction::SetSound(Sound::Electric)]);
    let after: Vec<f32> = h.controls.iter().map(|c| c.value.get()).collect();
    assert_eq!(before, after, "drawing the click wrote no parameter");
    apply_piano_action(&h.controls, actions[0]);
    assert_eq!(find(&h.controls, "Sound").unwrap().value.get(), 1.0);
}

#[test]
fn a_failed_set_load_replaces_the_knobs_with_one_line() {
    let ctx = crate::fonts::context();
    let line = "Sound files missing: /x/sounds/grand".to_string();
    let (_, texts) = frame(&ctx, &handle(Sound::Electric), Some(line.clone()), vec![]);
    assert!(has(&texts, &line));
    for label in ["Tone", "Level", "Tremolo", "Drive"] {
        assert!(!has(&texts, label), "{label} drawn beside the failure line");
    }
    assert!(
        has(&texts, "Grand") && has(&texts, "Electric"),
        "selector stays"
    );
}

#[test]
fn the_credit_line_and_both_tooltips_read_verbatim() {
    assert_eq!(
        Sound::Grand.credit_line(),
        "Samples: Salamander Grand (A. Holm, C. Yamauchi), CC-BY 3.0"
    );
    assert_eq!(
        Sound::Electric.credit_line(),
        "Samples: mda ePiano (P. Kellett), MIT"
    );
    assert_eq!(
        Sound::Grand.tooltip(),
        "Grand piano. Samples: Salamander Grand Piano by Alexander Holm, remastered as \
         Accurate-Salamander 6.2e by Chisato Yamauchi; layers selected, trimmed, re-encoded, \
         levels voiced. Licence: CC BY 3.0, https://creativecommons.org/licenses/by/3.0/"
    );
    assert_eq!(
        Sound::Electric.tooltip(),
        "Electric piano. Samples: mda ePiano by Paul Kellett (2008), with the JUCE version by \
         M.I. Hollemans. Licence: MIT."
    );
    let ctx = crate::fonts::context();
    let (_, texts) = frame(&ctx, &handle(Sound::Grand), None, vec![]);
    assert!(has(&texts, Sound::Grand.credit_line()));
}

#[test]
fn the_panel_is_laid_out_wider_for_the_electric_sound_at_one_height() {
    let grand = measure_panel_size(Sound::Grand);
    let electric = measure_panel_size(Sound::Electric);
    eprintln!("piano panel sizes: grand {grand:?} electric {electric:?}");
    assert!(electric.x > grand.x + 100.0, "{grand:?} {electric:?}");
    assert_eq!(grand.y, electric.y);
    assert!((80.0..=200.0).contains(&grand.y), "{grand:?}");
    assert!((400.0..=700.0).contains(&grand.x), "{grand:?}");
    assert!((600.0..=800.0).contains(&electric.x), "{electric:?}");
}

#[test]
fn the_window_size_is_sent_once_per_sound_switch_not_every_frame() {
    let ctx = crate::fonts::context();
    let h = handle(Sound::Grand);
    let mut sent = Vec::new();
    let mut run = |h: &Arc<InstrumentHandle>| {
        crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let wanted = draw_panel(ui, h, None);
                sent.push(fit_window_on_change(ui, "piano_window_size", h, wanted));
            });
        });
    };
    for _ in 0..3 {
        run(&h);
    }
    set(&h.controls, "Sound", 1.0);
    for _ in 0..3 {
        run(&h);
    }
    assert_eq!(sent, [true, false, false, true, false, false]);
}

#[test]
fn the_piano_id_gets_the_panel_however_the_plugin_was_loaded() {
    assert_eq!(
        BundledInstrumentKind::from_plugin_id("com.slimphonic.piano"),
        Some(BundledInstrumentKind::Piano)
    );
    assert!(BundledInstrumentKind::Piano.has_preset_bar());
}

#[test]
fn panel_knob_formats_covers_the_piano() {
    let controls = probe_controls(Sound::Grand);
    let formats = panel_knob_formats(Some(crate::BUNDLED_PIANO_ID), true, &controls);
    for (control, format) in controls.iter().zip(&formats) {
        let drawn = MAIN_KNOBS
            .iter()
            .chain(&ELECTRIC_KNOBS)
            .any(|k| control.has_name(k.param));
        assert_eq!(format.is_some(), drawn, "{}", control.name());
    }
}

#[test]
fn the_newest_error_a_plugin_logged_is_remembered_by_its_name() {
    let error = |plugin: &str, text: &str, severity| plugin_log::LogMessage {
        severity,
        plugin: plugin.into(),
        text: text.into(),
    };
    plugin_log::remember_error(&error("Piano Test A", "old", clap_abi::CLAP_LOG_ERROR));
    plugin_log::remember_error(&error("Piano Test A", "new", clap_abi::CLAP_LOG_ERROR));
    plugin_log::remember_error(&error("Piano Test A", "warn", clap_abi::CLAP_LOG_WARNING));
    assert_eq!(
        plugin_log::last_error_of("Piano Test A").as_deref(),
        Some("new")
    );
    assert_eq!(plugin_log::last_error_of("Piano Test B"), None);
}

/// The panel's failure line ends when the plugin says it loaded: missing files show the line,
/// files restored plus a new Piano show the knobs.
#[test]
fn the_failure_line_ends_when_a_new_instance_loads_its_sets() {
    let log = |severity, text: &str| plugin_log::LogMessage {
        severity,
        plugin: "Piano Test C".into(),
        text: text.into(),
    };
    let controls = probe_controls(Sound::Grand);
    let shown = || piano_view(&controls, plugin_log::last_error_of("Piano Test C"));
    plugin_log::remember_error(&log(clap_abi::CLAP_LOG_ERROR, "Grand sounds missing"));
    let view = shown();
    assert_eq!(view.failure.as_deref(), Some("Grand sounds missing"));
    plugin_log::remember_error(&log(clap_abi::CLAP_LOG_INFO, "Sounds loaded"));
    let view = shown();
    assert_eq!(view.failure, None);
    assert!(!view.knobs.is_empty());
}
