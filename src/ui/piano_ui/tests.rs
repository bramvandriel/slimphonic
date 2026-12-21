//! Test-only: the Slim Piano's panel headless: the view from parameter values, which knobs
//! each sound draws and where, the selector's one action, the failure line, and the one window
//! size for all four sounds.

use super::*;
use crate::ui::effects_ui::panel_knob_formats;
use crate::ui::BundledInstrumentKind;

fn handle(sound: Sound) -> Arc<InstrumentHandle> {
    probe_instrument_handle(crate::BUNDLED_PIANO_ID, "Slim Piano", probe_controls(sound))
}

fn set(controls: &[effects::EffectControl], name: &str, value: f32) {
    find(controls, name).unwrap().value.set(value);
}

/// One frame of the panel over `handle` with `events`; returns the actions and every text drawn
/// with its position.
fn frame(
    ctx: &egui::Context,
    handle: &InstrumentHandle,
    failure: Option<String>,
    events: Vec<egui::Event>,
) -> (Vec<PianoAction>, Vec<(String, egui::Rect)>) {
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
            actions = draw_view(ui, &view, &handle.controls, 1).actions;
        });
    });
    let mut texts = Vec::new();
    fn collect(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_string(),
                egui::Rect::from_min_size(t.pos, t.galley.size()),
            )),
            // The drawn info mark is a stroked circle.
            egui::Shape::Circle(c) if c.fill == egui::Color32::TRANSPARENT => out.push((
                INFO_MARK.to_string(),
                egui::Rect::from_center_size(c.center, egui::Vec2::splat(2.0 * c.radius)),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    for clipped in &out.shapes {
        collect(&clipped.shape, &mut texts);
    }
    (actions, texts)
}

/// Stands in for the info mark among the texts `frame` collects.
const INFO_MARK: &str = "info mark";

fn has(texts: &[(String, egui::Rect)], text: &str) -> bool {
    texts.iter().any(|(t, _)| t == text)
}

#[test]
fn the_view_is_built_from_parameter_values_alone() {
    let controls = probe_controls(Sound::Grand);
    set(&controls, "Level", -6.0);
    set(&controls, "Width", 1.3);
    set(&controls, "Tone", 0.7);
    let view = piano_view(&controls, None);
    assert!(view.second_row.is_empty());
    let shown: Vec<(&str, &str)> = view
        .knobs
        .iter()
        .map(|k| (k.label, k.text.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("Tone", "70%"),
            ("Dynamics", "50%"),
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
fn the_electric_sound_has_tremolo_chorus_and_drive_in_a_second_row() {
    let grand = piano_view(&probe_controls(Sound::Grand), None);
    let electric = piano_view(&probe_controls(Sound::Electric), None);
    let labels = |k: &[KnobView]| k.iter().map(|k| k.label).collect::<Vec<_>>();
    assert_eq!(grand.knobs.len(), 6);
    assert!(
        grand.second_row.is_empty(),
        "the Grand's second row is empty"
    );
    assert_eq!(labels(&electric.knobs), labels(&grand.knobs));
    assert_eq!(labels(&electric.second_row), ["Tremolo", "Chorus", "Drive"]);
}

#[test]
fn the_electric_knobs_are_drawn_only_for_the_electric_sound() {
    let ctx = crate::fonts::context();
    let (_, grand) = frame(&ctx, &handle(Sound::Grand), None, vec![]);
    let (_, electric) = frame(&ctx, &handle(Sound::Electric), None, vec![]);
    for label in [
        "Tone",
        "Dynamics",
        "Resonance",
        "Mechanics",
        "Width",
        "Level",
    ] {
        assert!(has(&grand, label) && has(&electric, label), "{label}");
    }
    for label in ["Tremolo", "Chorus", "Drive"] {
        assert!(!has(&grand, label), "{label} on the grand");
        assert!(has(&electric, label), "{label} missing on the electric");
    }
}

#[test]
fn clicking_another_sound_yields_one_set_sound_action_and_no_knob_changes() {
    let ctx = crate::fonts::context();
    for (label, sound, value) in [
        ("Upright", Sound::Upright, 1.0),
        ("Electric", Sound::Electric, 2.0),
        ("Harpsichord", Sound::Harpsichord, 3.0),
    ] {
        let h = handle(Sound::Grand);
        let before: Vec<f32> = h.controls.iter().map(|c| c.value.get()).collect();
        let (_, texts) = frame(&ctx, &h, None, vec![]);
        let (_, at) = texts.iter().find(|(t, _)| t == label).unwrap();
        let click = at.min + egui::vec2(8.0, 6.0);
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
        assert_eq!(actions, [PianoAction::SetSound(sound)], "{label}");
        let after: Vec<f32> = h.controls.iter().map(|c| c.value.get()).collect();
        assert_eq!(before, after, "drawing the click wrote no parameter");
        apply_piano_action(&h.controls, actions[0]);
        assert_eq!(find(&h.controls, "Sound").unwrap().value.get(), value);
    }
}

#[test]
fn the_selector_has_four_pills_grand_upright_electric_harpsichord_in_one_row() {
    let ctx = crate::fonts::context();
    let (_, texts) = frame(&ctx, &handle(Sound::Upright), None, vec![]);
    let rects = Sound::ALL.map(|sound| label_rect(&texts, sound.label()));
    assert!(rects.windows(2).all(|pair| pair[0].max.x < pair[1].min.x));
    assert!((rects[0].center().y - rects[3].center().y).abs() < 0.5);
    assert_eq!(
        Sound::ALL.map(Sound::value),
        [0.0, 1.0, 2.0, 3.0],
        "the steps are the plugin's Sound values"
    );
    assert_eq!(
        [-1.0, 0.4, 0.6, 1.4, 1.6, 2.6, 7.0].map(Sound::of_value),
        [
            Sound::Grand,
            Sound::Grand,
            Sound::Upright,
            Sound::Upright,
            Sound::Electric,
            Sound::Harpsichord,
            Sound::Harpsichord
        ]
    );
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
        Sound::ALL.iter().all(|s| has(&texts, s.label())),
        "selector stays"
    );
}

#[test]
fn the_tooltips_come_from_the_texts_and_the_grand_credit_links_its_licence() {
    for (sound, name) in [
        (Sound::Grand, "grand"),
        (Sound::Upright, "upright"),
        (Sound::Electric, "electric"),
        (Sound::Harpsichord, "harpsichord"),
    ] {
        let key = format!("piano.sound.{name}");
        assert_eq!(sound.tooltip(), crate::texts::text(&key));
    }
    assert!(Sound::Harpsichord
        .credit_line()
        .starts_with("Harpsichord. With thanks to Versilian Studios"));
    assert!(Sound::Grand
        .credit_line()
        .ends_with("https://creativecommons.org/licenses/by/3.0/"));
}

fn press(at: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// The credits are not a line of the panel: they sit behind an info mark at the right end of the header row, level
/// with the pills, holding all four; reading them does not remove the mark.
#[test]
fn the_credits_sit_behind_a_permanent_info_mark_and_not_in_the_body() {
    let ctx = crate::fonts::context();
    let h = handle(Sound::Grand);
    let (_, texts) = frame(&ctx, &h, None, vec![]);
    for sound in Sound::ALL {
        assert!(
            !has(&texts, sound.credit_line()),
            "no credit line in the body"
        );
    }
    let mark = label_rect(&texts, INFO_MARK);
    let electric = label_rect(&texts, "Electric");
    // The knob rows' right edge: the mark ends where the panel's widest row does.
    // (the key strip's labels below the knobs are not a knob row)
    let knobs_end = label_rect(&texts, "Level").max.y + KNOB.px();
    let widest = texts
        .iter()
        .filter(|(t, r)| t != INFO_MARK && r.min.y < knobs_end)
        .map(|(_, r)| r.max.x)
        .fold(0.0, f32::max);
    assert!(
        mark.min.x >= electric.max.x && mark.max.x >= widest,
        "right-aligned after the pills: {mark:?} {electric:?}"
    );
    assert!((mark.center().y - electric.center().y).abs() < 2.0);
    let at = mark.center();
    frame(&ctx, &h, None, vec![egui::Event::PointerMoved(at)]);
    frame(&ctx, &h, None, vec![press(at, true)]);
    frame(&ctx, &h, None, vec![press(at, false)]);
    let (_, texts) = frame(&ctx, &h, None, vec![]);
    let credits = Sound::ALL.map(Sound::credit_line).join("\n");
    assert!(has(&texts, &credits), "all four credits, one per line");
    // Escape and a click outside both close the popup; the mark stays.
    let key = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&ctx, &h, None, vec![key]);
    let (_, texts) = frame(&ctx, &h, None, vec![]);
    assert!(!has(&texts, &credits), "closed");
    assert!(has(&texts, INFO_MARK), "still there");
}

/// The rect of the label `text` drawn.
fn label_rect(texts: &[(String, egui::Rect)], text: &str) -> egui::Rect {
    texts
        .iter()
        .find(|(t, _)| t == text)
        .unwrap_or_else(|| panic!("{text} not drawn"))
        .1
}

/// Labels sit at the left of their column, so two knobs share a column (and so a centre, the
/// knob being centred in it) exactly when their labels start at the same x.
#[test]
fn the_electric_knobs_sit_in_a_second_row_under_the_first_rows_leftmost_columns() {
    let ctx = crate::fonts::context();
    let (_, texts) = frame(&ctx, &handle(Sound::Electric), None, vec![]);
    for (under, electric) in [
        ("Tone", "Tremolo"),
        ("Dynamics", "Chorus"),
        ("Resonance", "Drive"),
    ] {
        let (first, second) = (label_rect(&texts, under), label_rect(&texts, electric));
        assert!(
            (first.min.x - second.min.x).abs() < 0.5,
            "{electric} at {} under {under} at {}",
            second.min.x,
            first.min.x
        );
        assert!(
            second.min.y > first.min.y + KNOB.px(),
            "{electric} is not a row below"
        );
    }
}

#[test]
fn the_second_row_is_empty_on_every_sound_but_the_electric_and_the_selector_stays() {
    let ctx = crate::fonts::context();
    for sound in [Sound::Grand, Sound::Upright, Sound::Harpsichord] {
        let (_, texts) = frame(&ctx, &handle(sound), None, vec![]);
        for label in ["Tremolo", "Chorus", "Drive"] {
            assert!(!has(&texts, label), "{label} on {sound:?}");
        }
        assert!(Sound::ALL.iter().all(|s| has(&texts, s.label())));
    }
}

#[test]
fn the_window_size_is_one_for_all_four_sounds_and_holds_two_rows_of_large_knobs() {
    let size = measure_panel_size();
    eprintln!("piano panel size: {size:?}");
    // The probe is the Electric sound; the others draw inside the same window.
    let ctx = crate::fonts::context();
    let drawn = |sound| {
        let h = handle(sound);
        let view = piano_view(&h.controls, None);
        let mut height = 0.0;
        crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                height = ui
                    .scope(|ui| draw_view(ui, &view, &h.controls, 0))
                    .response
                    .rect
                    .height();
            });
        });
        height
    };
    let (grand, upright, electric) = (
        drawn(Sound::Grand),
        drawn(Sound::Upright),
        drawn(Sound::Electric),
    );
    assert_eq!(grand, electric, "the empty second row keeps its space");
    assert_eq!(grand, upright, "and the Upright's");
    // The four pills and the mark fit the six knob columns, so the header never widens the
    // window: the mark's right edge is the knob row's.
    for scale in [1.0, 1.5] {
        let ctx = crate::fonts::context_at(scale);
        let (_, texts) = frame(&ctx, &handle(Sound::Electric), None, vec![]);
        let row = 6.0 * COLUMN_WIDTH + 5.0 * PANEL_ROW_GAP;
        let (first, mark) = (label_rect(&texts, "Grand"), label_rect(&texts, INFO_MARK));
        let pills_end = label_rect(&texts, "Harpsichord").max.x;
        assert!(pills_end < mark.min.x, "pills and mark overlap at {scale}");
        assert!(
            mark.max.x - first.min.x <= row + 0.5 && mark.max.x < size.x,
            "four pills fit the row at {scale}"
        );
    }
    assert!(electric + super::super::panel_probe::MEASURED_SIZE_SAFETY_MARGIN <= size.y + 0.5);
    assert!(
        grand >= super::super::sampler_ui::STRIP_HEIGHT + KNOB.px(),
        "the key strip is in the drawn height"
    );
    assert!((400.0..=700.0).contains(&size.x), "{size:?}");
}

/// The strip is the panel's last part, so its top is the drawn height less the strip's.
#[test]
fn the_key_strip_sits_at_one_place_for_every_sound_below_the_electric_second_row() {
    let ctx = crate::fonts::context();
    let strip_top = |sound| {
        let h = handle(sound);
        let view = piano_view(&h.controls, None);
        let mut bottom = 0.0;
        crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let rect = ui
                    .scope(|ui| draw_view(ui, &view, &h.controls, 0))
                    .response
                    .rect;
                bottom = rect.bottom() - super::super::sampler_ui::STRIP_HEIGHT;
            });
        });
        bottom
    };
    let (_, texts) = frame(&ctx, &handle(Sound::Electric), None, vec![]);
    let drive_bottom = label_rect(&texts, "Drive").max.y;
    let electric = strip_top(Sound::Electric);
    assert!(drive_bottom < electric, "{drive_bottom} {electric}");
    for sound in Sound::ALL {
        assert_eq!(strip_top(sound), electric, "{sound:?}");
    }
}

#[test]
fn the_piano_panel_has_no_preset_bar() {
    assert!(!BundledInstrumentKind::Piano.has_preset_bar());
    let ctx = crate::fonts::context();
    let (_, texts) = frame(&ctx, &handle(Sound::Grand), None, vec![]);
    assert!(
        !has(&texts, "Init") && !has(&texts, "Save"),
        "a preset bar is drawn"
    );
}

#[test]
fn the_piano_id_gets_the_panel_however_the_plugin_was_loaded() {
    assert_eq!(
        BundledInstrumentKind::from_plugin_id("com.slimphonic.piano"),
        Some(BundledInstrumentKind::Piano)
    );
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
