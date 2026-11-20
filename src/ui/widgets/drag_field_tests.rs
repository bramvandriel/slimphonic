//! The shared numeric field under every control scheme: the precision key slows the drag, Shift
//! alone does not unless it is the precision key, and a double-click resets.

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
fn the_schemes_precision_key_slows_the_drag_by_the_fine_factor() {
    for (preset, scheme, key, held, _) in controls::snap_bypass_cases() {
        if key != scheme.precision() {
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
fn shift_alone_does_not_slow_the_drag_unless_it_is_the_precision_key() {
    for (preset, scheme, _, _, _) in controls::snap_bypass_cases() {
        let (plain, shifted) = controls::with_scheme(scheme, || {
            (
                drag_with(egui::Modifiers::NONE),
                drag_with(egui::Modifiers::SHIFT),
            )
        });
        if scheme.precision() == Modifier::Shift {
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
fn the_precision_key_slows_the_drag_and_shift_stays_plain_when_the_key_is_another() {
    let scheme = [
        controls::Preset::Slimphonic,
        controls::Preset::Ableton,
        controls::Preset::FlStudio,
        controls::Preset::Bitwig,
        controls::Preset::Cubase,
    ]
    .map(controls::Controls::preset)
    .into_iter()
    .find(|s| s.precision() != Modifier::Shift)
    .expect("a preset whose precision key is not Shift");
    let key = scheme.precision();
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
