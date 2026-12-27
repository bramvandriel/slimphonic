//! The shared numeric field under every control scheme: the fine key slows the drag, Shift
//! alone does not unless it is the fine key, and a double-click resets.

use eframe::egui;

use super::drag_field::{egui_speed, FINE_DRAG_DIVISOR};
use super::DragField;
use crate::controls::{self, Modifier};

const SPEED: f64 = 0.5;
const TRAVEL: f32 = 100.0;
const STEPS: usize = 20;

/// Drags a field from its centre `TRAVEL` points to the right in `STEPS` frames with `held`
/// down, and returns how far the value moved.
fn drag_with(held: egui::Modifiers) -> f64 {
    let ctx = crate::fonts::context();
    let mut value = 0.0_f64;
    let field = std::cell::Cell::new(egui::Rect::NOTHING);
    let frame = |events: Vec<egui::Event>, value: &mut f64| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 100.0),
            )),
            modifiers: held,
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let r = super::super::flat_field(ui, |ui| {
                    ui.add(DragField::new(value).speed(SPEED).range(-1000.0..=1000.0))
                });
                field.set(r.rect);
            });
        });
    };
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: held,
    };
    frame(vec![], &mut value);
    let start = field.get().center();
    frame(vec![egui::Event::PointerMoved(start)], &mut value);
    frame(vec![button(start, true)], &mut value);
    let mut at = start;
    for _ in 0..STEPS {
        at.x += TRAVEL / STEPS as f32;
        frame(vec![egui::Event::PointerMoved(at)], &mut value);
    }
    frame(vec![button(at, false)], &mut value);
    value
}

fn mods_of(m: Modifier) -> egui::Modifiers {
    match m {
        Modifier::Shift => egui::Modifiers::SHIFT,
        Modifier::Ctrl => egui::Modifiers::COMMAND | egui::Modifiers::CTRL,
        Modifier::Alt => egui::Modifiers::ALT,
    }
}

#[test]
fn a_drag_moves_the_value_by_the_travel_times_the_speed_in_every_scheme() {
    for (preset, scheme, _, _, _) in controls::snap_bypass_cases() {
        let moved = controls::with_scheme(scheme, || drag_with(egui::Modifiers::NONE));
        let wanted = f64::from(TRAVEL) * SPEED;
        assert!(
            (moved - wanted).abs() <= wanted * 0.25,
            "{preset:?}: moved {moved}, wanted about {wanted}"
        );
    }
}

#[test]
fn the_schemes_fine_key_slows_the_drag_by_the_fine_factor() {
    for (preset, scheme, key, held, _) in controls::snap_bypass_cases() {
        let second = key == Modifier::Alt
            && preset == controls::Preset::Slimphonic
            && !controls::ALT_MOUSE_RESERVED_HERE;
        if key != scheme.fine_key() && !second {
            continue;
        }
        let (plain, fine) = controls::with_scheme(scheme, || {
            (drag_with(egui::Modifiers::NONE), drag_with(held))
        });
        let ratio = fine / plain;
        assert!(
            (ratio * FINE_DRAG_DIVISOR - 1.0).abs() < 0.3,
            "{preset:?}: fine {fine} against plain {plain}"
        );
    }
}

#[test]
fn shift_alone_does_not_slow_the_drag_unless_it_is_the_fine_key() {
    for (preset, scheme, _, _, _) in controls::snap_bypass_cases() {
        let (plain, shifted) = controls::with_scheme(scheme, || {
            (
                drag_with(egui::Modifiers::NONE),
                drag_with(egui::Modifiers::SHIFT),
            )
        });
        if scheme.fine_key() == Modifier::Shift {
            assert!(
                shifted < plain * 0.2,
                "{preset:?}: {shifted} against {plain}"
            );
        } else {
            assert!(
                (shifted - plain).abs() <= plain * 0.05,
                "{preset:?}: {shifted} against {plain}"
            );
        }
    }
}

#[test]
fn the_fine_key_slows_the_drag_and_shift_stays_plain_when_the_key_is_another() {
    let scheme = [
        controls::Preset::Slimphonic,
        controls::Preset::Ableton,
        controls::Preset::FlStudio,
        controls::Preset::Bitwig,
        controls::Preset::Cubase,
    ]
    .map(controls::Controls::preset)
    .into_iter()
    .find(|s| s.fine_key() != Modifier::Shift)
    .expect("a preset whose fine key is not Shift");
    let key = scheme.fine_key();
    let (plain, fine, shifted) = controls::with_scheme(scheme, || {
        (
            drag_with(egui::Modifiers::NONE),
            drag_with(mods_of(key)),
            drag_with(egui::Modifiers::SHIFT),
        )
    });
    assert!(fine < plain * 0.2, "{fine} against {plain}");
    assert!(
        (shifted - plain).abs() <= plain * 0.05,
        "{shifted} against {plain}"
    );
}

#[test]
fn egui_speed_cancels_eguis_shift_rule_exactly() {
    assert_eq!(egui_speed(0.5, false, false), 0.5);
    assert_eq!(egui_speed(0.5, true, false), 0.5 / FINE_DRAG_DIVISOR);
    // egui divides by the factor itself after this.
    assert_eq!(egui_speed(0.5, false, true) / FINE_DRAG_DIVISOR, 0.5);
    assert_eq!(
        egui_speed(0.5, true, true) / FINE_DRAG_DIVISOR,
        0.5 / FINE_DRAG_DIVISOR
    );
}

#[test]
fn a_double_click_puts_the_field_back_to_its_reset_and_a_field_without_one_keeps_its_value() {
    let ctx = crate::fonts::context();
    for reset in [Some(7.0_f64), None] {
        let mut value = 42.0_f64;
        let field = std::cell::Cell::new(egui::Rect::NOTHING);
        let frame = |events: Vec<egui::Event>, value: &mut f64| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 100.0),
                )),
                events,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let mut f = DragField::new(value).speed(SPEED);
                    if let Some(r) = reset {
                        f = f.reset_to(r);
                    }
                    field.set(super::super::flat_field(ui, |ui| ui.add(f)).rect);
                });
            });
        };
        let click = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![], &mut value);
        let at = field.get().center();
        frame(vec![egui::Event::PointerMoved(at)], &mut value);
        for _ in 0..2 {
            frame(vec![click(at, true)], &mut value);
            frame(vec![click(at, false)], &mut value);
        }
        match reset {
            Some(to) => assert_eq!(value, to),
            None => assert_eq!(value, 42.0),
        }
    }
}

/// One frame of a lone knob at `value` with `held` down; returns the knob's rect.
fn knob_frame(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    held: egui::Modifiers,
    value: &mut f32,
) -> egui::Rect {
    let mut rect = egui::Rect::NOTHING;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(300.0, 300.0),
        )),
        modifiers: held,
        events,
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let r = super::knob::knob_ui(
                ui,
                egui::Id::new("fine_knob"),
                value,
                0.0,
                1.0,
                super::KnobSize::M,
                0.5,
                super::KnobFormat::Raw {
                    decimals: 2,
                    suffix: "",
                },
                None,
                None,
            );
            rect = r.rect;
        });
    });
    rect
}

const UP: egui::Vec2 = egui::vec2(0.0, -5.0);

const LEFT: egui::PointerButton = egui::PointerButton::Primary;

/// Drags a knob eight times `step` by button `by` with `held` down; returns how far the value
/// moved.
fn knob_drag_with(by: egui::PointerButton, held: egui::Modifiers, step: egui::Vec2) -> f32 {
    let ctx = crate::fonts::context();
    let mut value = 0.5_f32;
    let rect = knob_frame(&ctx, vec![], held, &mut value);
    let start = rect.center();
    let button = |pressed| egui::Event::PointerButton {
        pos: start,
        button: by,
        pressed,
        modifiers: held,
    };
    knob_frame(
        &ctx,
        vec![egui::Event::PointerMoved(start)],
        held,
        &mut value,
    );
    knob_frame(&ctx, vec![button(true)], held, &mut value);
    let mut at = start;
    for _ in 0..8 {
        at += step;
        knob_frame(&ctx, vec![egui::Event::PointerMoved(at)], held, &mut value);
    }
    knob_frame(&ctx, vec![button(false)], held, &mut value);
    value - 0.5
}

/// One wheel notch over a knob with `held` down, reported as egui does (horizontal under
/// Shift); returns how far the value moved.
fn knob_wheel_with(held: egui::Modifiers) -> f32 {
    let ctx = crate::fonts::context();
    let mut value = 0.5_f32;
    let rect = knob_frame(&ctx, vec![], held, &mut value);
    knob_frame(
        &ctx,
        vec![egui::Event::PointerMoved(rect.center())],
        held,
        &mut value,
    );
    let delta = if held.shift {
        egui::vec2(5.0, 0.0)
    } else {
        egui::vec2(0.0, 5.0)
    };
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        phase: egui::TouchPhase::Move,
        delta,
        modifiers: held,
    };
    knob_frame(&ctx, vec![wheel], held, &mut value);
    knob_frame(&ctx, vec![], held, &mut value);
    value - 0.5
}

/// A scheme whose fine key is `key`.
fn scheme_with_fine(key: Modifier) -> controls::Controls {
    controls::snap_bypass_cases()
        .into_iter()
        .map(|c| c.1)
        .find(|s| s.fine_key() == key)
        .unwrap_or_else(|| panic!("a preset whose fine key is {key:?}"))
}

#[test]
fn fine_scale_is_a_tenth_with_the_fine_key_held_and_one_without() {
    for key in [Modifier::Shift, Modifier::Ctrl] {
        let scheme = scheme_with_fine(key);
        let ctx = crate::fonts::context();
        let scale = |held| {
            let mut out = 0.0;
            let input = egui::RawInput {
                modifiers: held,
                ..Default::default()
            };
            controls::with_scheme(scheme, || {
                crate::headless_frame::run_frame(&ctx, input, |ui| out = super::fine_scale(ui));
            });
            out
        };
        assert_eq!(scale(egui::Modifiers::NONE), 1.0, "{key:?}");
        assert!((scale(mods_of(key)) - 0.1).abs() < 1e-6, "{key:?}");
    }
}

#[test]
fn a_knob_dragged_with_the_fine_key_moves_a_tenth_as_far() {
    for key in [Modifier::Shift, Modifier::Ctrl] {
        let scheme = scheme_with_fine(key);
        let (plain, fine) = controls::with_scheme(scheme, || {
            (
                knob_drag_with(LEFT, egui::Modifiers::NONE, UP),
                knob_drag_with(LEFT, mods_of(key), UP),
            )
        });
        assert!(plain > 0.05, "{key:?}: the plain drag moved the knob");
        assert!(
            (fine * 10.0 - plain).abs() < plain * 0.1,
            "{key:?}: {fine} vs {plain}"
        );
    }
}

#[test]
fn a_knob_drag_adds_its_two_directions_with_and_without_the_fine_key() {
    controls::with_scheme(scheme_with_fine(Modifier::Shift), || {
        for held in [egui::Modifiers::NONE, egui::Modifiers::SHIFT] {
            let up = knob_drag_with(LEFT, held, UP);
            for (x, y, times) in [(5.0, 0.0, 1.0), (-5.0, 0.0, -1.0), (5.0, 5.0, 0.0)] {
                let moved = knob_drag_with(LEFT, held, egui::vec2(x, y));
                assert!((moved - times * up).abs() < 1e-5, "{x}, {y}: {moved}");
            }
        }
    });
}

#[test]
fn a_middle_drag_across_a_knob_leaves_its_value() {
    let by = egui::PointerButton::Middle;
    assert_eq!(knob_drag_with(by, egui::Modifiers::NONE, UP), 0.0);
}

#[test]
fn a_wheel_notch_over_a_knob_with_the_fine_key_moves_a_tenth_as_far() {
    for key in [Modifier::Shift, Modifier::Ctrl] {
        let scheme = scheme_with_fine(key);
        let (plain, fine) = controls::with_scheme(scheme, || {
            (
                knob_wheel_with(egui::Modifiers::NONE),
                knob_wheel_with(mods_of(key)),
            )
        });
        assert!(plain != 0.0, "{key:?}: the plain wheel moved the knob");
        assert!(
            (fine * 10.0 - plain).abs() < plain.abs() * 0.1,
            "{key:?}: {fine} vs {plain}"
        );
    }
}
