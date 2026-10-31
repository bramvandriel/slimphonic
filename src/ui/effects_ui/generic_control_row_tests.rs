use super::*;
use std::cell::Cell;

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
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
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
            <= GENERIC_SLIDER_WIDTH + ctx.style().spacing.item_spacing.x + value_width + 0.5,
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
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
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
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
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
