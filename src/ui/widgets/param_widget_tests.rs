//! Test-only: every widget over a parameter draws the moved value and edits the set one.

use super::*;
use crate::atomic_value::with_shown_block;
use crate::effects::EffectControl;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Gesture {
    /// A short drag up and right from the widget's middle.
    Drag,
    Click,
    /// A click that opens a list, and one on an entry of it.
    Pick,
    /// Nothing to edit with.
    Look,
}

/// One frame of `draw` after `events`: everything painted, and the rect `draw` returns.
fn frame(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    draw: &mut dyn FnMut(&mut egui::Ui) -> egui::Rect,
) -> (String, egui::Rect) {
    let mut rect = egui::Rect::NOTHING;
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| rect = draw(ui));
    });
    (format!("{:?}", out.shapes), rect)
}

/// What a fresh window paints of `draw` once laid out.
fn picture(draw: &mut dyn FnMut(&mut egui::Ui) -> egui::Rect) -> String {
    let ctx = crate::fonts::context();
    frame(&ctx, Vec::new(), draw);
    frame(&ctx, Vec::new(), draw).0
}

/// `control` set a fifth up its range with the plugin's modulation at four fifths: `draw` paints
/// the modulated place, a passing keyboard focus writes nothing, `gesture` edits from the set
/// value, and the modulation never reaches it.
pub(crate) fn assert_widget(
    name: &str,
    control: &EffectControl,
    gesture: Gesture,
    draw: &mut dyn FnMut(&mut egui::Ui) -> egui::Rect,
) {
    let at = |share: f32| control.min() + share * (control.max() - control.min());
    control.cell().stamp_motion(10, at(0.8));
    control.value.set(at(0.2));
    let rest = picture(draw);
    let moved = with_shown_block(10, || picture(draw));
    control.value.set(at(0.8));
    assert_ne!(moved, rest, "{name}: moved by the modulation");
    assert_eq!(moved, picture(draw), "{name}: to the modulated place");
    control.value.set(at(0.2));

    // Tab through every field and out again, past a button after the widget.
    let ctx = crate::fonts::context();
    let mut followed = |ui: &mut egui::Ui| {
        let rect = draw(ui);
        let _ = ui.button(".");
        rect
    };
    let tab = egui::Event::Key {
        key: egui::Key::Tab,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    };
    with_shown_block(10, || {
        for _ in 0..8 {
            frame(&ctx, vec![tab.clone()], &mut followed);
            frame(&ctx, Vec::new(), &mut followed);
        }
    });
    assert_eq!(control.value.get(), at(0.2), "{name}: a passing focus");
    let clicks = match gesture {
        Gesture::Look => return,
        Gesture::Pick => 2,
        Gesture::Drag | Gesture::Click => 1,
    };

    let ctx = crate::fonts::context();
    with_shown_block(10, || {
        frame(&ctx, Vec::new(), draw);
        for _ in 0..clicks {
            let from = frame(&ctx, Vec::new(), draw).1.center();
            let drag = egui::vec2(8.0, -8.0);
            let to = from + drag * f32::from(gesture == Gesture::Drag);
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            for events in [
                vec![egui::Event::PointerMoved(from)],
                vec![button(from, true)],
                vec![egui::Event::PointerMoved(to)],
                vec![button(to, false)],
            ] {
                frame(&ctx, events, draw);
            }
        }
    });
    let value = control.value.get();
    assert_ne!(value, at(0.2), "{name}: the gesture edits");
    assert_ne!(value, at(0.8), "{name}: not the modulation");
    if gesture == Gesture::Drag {
        assert!(value < at(0.7), "{name}: from the set value, got {value}");
    }
}

/// Two controls, `0..=max`.
fn pair(max: f32) -> Vec<EffectControl> {
    crate::ui::panel_probe::probe_controls_from([("A", 0.0, max, 0.0), ("B", 0.0, max, 0.0)])
}

const PLAIN: KnobFormat = KnobFormat::Raw {
    decimals: 1,
    suffix: "",
};
const LABELS: [&str; 11] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10"];
const SIZE: KnobSize = KnobSize::L;

fn id() -> egui::Id {
    egui::Id::new("param_widget")
}

const RATE_LOOK: ParamRateLook = ParamRateLook {
    labels: &LABELS,
    free_format: PLAIN,
    free_readout: |v| format!("{v:.1}"),
    size: SIZE,
    column_width: SIZE.px(),
    readout: true,
};

/// The rate knob over `c[0]`: its division while `synced`, else its free value.
fn rate(ui: &mut egui::Ui, c: &[EffectControl], synced: bool) -> egui::Rect {
    let sync = &pair(1.0)[0];
    sync.value.set(f32::from(synced));
    let (free, division) = if synced { (1, 0) } else { (0, 1) };
    param_rate_control(ui, id(), "Time", &c[free], &c[division], sync, &RATE_LOOK).rect
}

#[test]
fn a_lanes_value_is_drawn_while_it_is_current_and_not_after() {
    // A knob's own value, and the Sync that picks which value a rate knob shows.
    let knob = pair(10.0);
    let c = pair(10.0);
    let sync = &pair(1.0)[0];
    knob[0].value.set(2.0);
    c[1].value.set(7.0);
    let mut draw_knob = |ui: &mut egui::Ui| knob_control_ui(ui, id(), &knob[0], SIZE, PLAIN).rect;
    let mut draw_rate = |ui: &mut egui::Ui| {
        param_rate_control(ui, id(), "Time", &c[0], &c[1], sync, &RATE_LOOK).rect
    };
    type Row<'a> = (
        &'a EffectControl,
        f32,
        &'a mut dyn FnMut(&mut egui::Ui) -> egui::Rect,
    );
    let rows: [Row; 2] = [(&knob[0], 8.0, &mut draw_knob), (sync, 1.0, &mut draw_rate)];
    for (control, heard, draw) in rows {
        let set = control.value.get();
        control.heard.set_lanes(crate::atomic_value::LANE_ADJUST);
        control.heard.stamp(&control.value, 10, heard);
        let rest = picture(draw);
        let current = with_shown_block(10, || picture(draw));
        let stale = with_shown_block(10_000, || picture(draw));
        control.value.set(heard);
        assert_ne!(current, rest, "moved by the lane");
        assert_eq!(current, picture(draw), "to the lane's value");
        assert_eq!(stale, rest, "and back once the stamp is old");
        control.value.set(set);
    }
}

#[test]
fn a_rate_drag_keeps_its_mode_when_sync_flips_under_it() {
    let c = pair(10.0);
    let sync = &pair(1.0)[0];
    let mut draw = |ui: &mut egui::Ui| {
        param_rate_control(ui, id(), "Time", &c[0], &c[1], sync, &RATE_LOOK).rect
    };
    let ctx = crate::fonts::context();
    let at = frame(&ctx, Vec::new(), &mut draw).1.center();
    let primary = egui::PointerButton::Primary;
    let button = |at, pressed| crate::ui::panel_probe::button_event(at, primary, pressed);
    let to = |x: f32| at + egui::vec2(x, 0.0);
    frame(&ctx, vec![egui::Event::PointerMoved(at)], &mut draw);
    frame(&ctx, vec![button(at, true)], &mut draw);
    frame(&ctx, vec![egui::Event::PointerMoved(to(20.0))], &mut draw);
    assert!(c[0].is_user_controlled());
    let (free, division) = (c[0].value.get(), c[1].value.get());
    sync.value.set(1.0);
    frame(&ctx, vec![egui::Event::PointerMoved(to(40.0))], &mut draw);
    frame(&ctx, vec![button(to(40.0), false)], &mut draw);
    assert!(c[0].value.get() > free && c[1].value.get() == division);
    assert!(!c[0].is_user_controlled() && !c[1].is_user_controlled());
    // A linked hardware knob holds its control while a take runs: no drag of this knob.
    c[0].set_user_controlled(true);
    let held = picture(&mut draw);
    c[0].set_user_controlled(false);
    assert_eq!(held, picture(&mut draw), "Sync picks the mode");
}

/// The pair of time and tension, `c[0]` outer when `outer`; its rect.
fn nested(ui: &mut egui::Ui, c: &[EffectControl], outer: bool) -> egui::Rect {
    let (o, i) = if outer { (0, 1) } else { (1, 0) };
    let salts = [(0, "outer"), (0, "inner")];
    nested_knob_control(
        ui,
        "Attack",
        salts[0],
        &c[o],
        "Tension",
        salts[1],
        &c[i],
        KnobSize::S,
        false,
        1.0,
    );
    let rect = ui
        .ctx()
        .read_response(egui::Id::new(salts[usize::from(!outer)]))
        .map_or(egui::Rect::NOTHING, |r| r.rect);
    if outer {
        // The inner knob lies over the outer's middle: take hold of its rim.
        let rim = rect.left_center() + egui::vec2(2.0, 0.0);
        egui::Rect::from_center_size(rim, egui::Vec2::ZERO)
    } else {
        rect
    }
}

type Row = (
    &'static str,
    f32,
    Gesture,
    fn(&mut egui::Ui, &[EffectControl]) -> egui::Rect,
);

#[test]
fn every_widget_draws_the_modulated_value_and_edits_the_set_one() {
    use Gesture::{Click, Drag, Pick};
    const CYCLE: CycleValues = CycleValues {
        off: 0,
        once: 1,
        twice: 2,
    };
    let rows: [Row; 15] = [
        ("choice pill", 1.0, Click, |ui, c| {
            control_choice_pill(ui, &c[0], 1, "One", 60.0).rect
        }),
        ("toggle pill", 1.0, Click, |ui, c| {
            toggle_pill(ui, &c[0], "On", 60.0).rect
        }),
        ("cycle pill", 2.0, Click, |ui, c| {
            let words = ["Off", "Once", "Twice"];
            control_cycle_pill(ui, &c[0], words, CYCLE, egui::vec2(60.0, 18.0)).rect
        }),
        ("drag value", 10.0, Drag, |ui, c| {
            control_drag_value(ui, &c[0], true, |field| field.range(0.0..=10.0).speed(0.1)).rect
        }),
        ("dropdown", 4.0, Pick, |ui, c| {
            let mut entry = None;
            let opts = |shown| DropdownOpts::new(LABELS[shown]);
            let shut = control_dropdown(ui, &c[0], id(), 5, opts, |ui, value, selected| {
                let item = ui.selectable_label(selected, LABELS[value]);
                if value == 4 {
                    entry = Some(item.rect);
                }
                item
            });
            entry.unwrap_or(shut.rect)
        }),
        ("knob", 10.0, Drag, |ui, c| {
            knob_control_ui(ui, id(), &c[0], SIZE, PLAIN).rect
        }),
        ("stepped knob", 10.0, Drag, |ui, c| {
            let format = KnobFormat::StepLabels(&LABELS);
            knob_control_ui(ui, id(), &c[0], SIZE, format).rect
        }),
        ("pan knob", 10.0, Drag, |ui, c| {
            pan_knob_control_ui(ui, id(), &c[0], SIZE, PLAIN).rect
        }),
        ("knob in a range", 10.0, Drag, |ui, c| {
            knob_control_ui_in_range(ui, id(), &c[0], SIZE, PLAIN, 0.0, 10.0, 0.0).rect
        }),
        ("outer nested knob", 100.0, Drag, |ui, c| {
            nested(ui, c, true)
        }),
        ("inner nested knob", 100.0, Drag, |ui, c| {
            nested(ui, c, false)
        }),
        ("scrollbar", 10.0, Drag, |ui, c| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(100.0, 8.0), egui::Sense::hover());
            let steps = ScrollSteps::Continuous;
            let text = |v: f32| v.to_string();
            control_pill_scrollbar(ui, id(), rect, &c[0], ScrollAxis::Horizontal, steps, text).rect
        }),
        ("free rate", 10.0, Drag, |ui, c| rate(ui, c, false)),
        ("synced rate", 10.0, Drag, |ui, c| rate(ui, c, true)),
        ("scrollbar, stepped", 10.0, Drag, |ui, c| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(110.0, 8.0), egui::Sense::hover());
            let steps = ScrollSteps::Stepped(&LABELS);
            let axis = ScrollAxis::Horizontal;
            control_pill_scrollbar(ui, id(), rect, &c[0], axis, steps, |_| String::new()).rect
        }),
    ];
    for (name, max, gesture, draw) in rows {
        let c = pair(max);
        assert_widget(name, &c[0], gesture, &mut |ui| draw(ui, &c));
    }
}

#[test]
fn a_strip_knob_draws_the_modulated_value_and_edits_the_set_one() {
    let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
    let i = app.add_track(crate::InstrumentKind::TriadicSynth);
    let track = &app.tracks[i];
    let control = &track.track.pan_control;
    assert_widget("strip knob", control, Gesture::Drag, &mut |ui| {
        let param = crate::parameters::track_pan(track);
        crate::ui::mixer::strip_param_knob(ui, id(), &param, control, SIZE, None)
            .response
            .rect
    });
}

#[test]
fn a_middle_drag_across_a_knob_leaves_its_value_and_its_automation() {
    let control = &pair(100.0)[0];
    let ctx = crate::fonts::context();
    let mut draw = |ui: &mut egui::Ui| knob_control_ui(ui, id(), control, SIZE, PLAIN).rect;
    let center = frame(&ctx, Vec::new(), &mut draw).1.center();
    let up = center - egui::vec2(0.0, 20.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Middle,
        pressed,
        modifiers: Default::default(),
    };
    for events in [
        vec![egui::Event::PointerMoved(center)],
        vec![button(center, true)],
        vec![egui::Event::PointerMoved(up)],
        vec![button(up, false)],
    ] {
        frame(&ctx, events, &mut draw);
        assert!(!control.is_automation_overridden());
    }
    assert_eq!(control.value.get(), 0.0);
}
