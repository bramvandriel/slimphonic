//! Test-only: the callout mark alone: its two kinds and their theme colours, the pill row's
//! height, hover that keeps the message, and the popup a click opens until a click outside or
//! Escape closes it.

use super::modal_tests::{key, Screen, OUTSIDE};
use super::*;
use crate::ui::icons;
use crate::ui::panel_probe::find_text;

/// A bar with a Browse pill and one callout after it, counting the frames its popup closed.
struct Bar {
    kind: CalloutKind,
    closed: u32,
}

impl Bar {
    fn draw(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                pill_button(ui, "Browse");
                if callout(ui, "mark", self.kind, "the full message") {
                    self.closed += 1;
                }
            });
        });
    }
}

fn glyph(kind: CalloutKind) -> &'static str {
    match kind {
        CalloutKind::Warning => icons::WARNING,
        CalloutKind::Info => icons::INFO,
    }
}

fn text_colour(out: &egui::FullOutput, text: &str) -> Option<egui::Color32> {
    let mut found = None;
    for clipped in &out.shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == text {
                    found = t.galley.job.sections.first().map(|s| s.format.color);
                }
            }
        });
    }
    found
}

#[test]
fn a_warning_is_orange_and_an_info_is_the_weak_text_colour() {
    let screen = Screen::new();
    for kind in [CalloutKind::Warning, CalloutKind::Info] {
        let mut bar = Bar { kind, closed: 0 };
        let out = screen.frame(Vec::new(), &mut |ui| bar.draw(ui));
        let expected = match kind {
            CalloutKind::Warning => theme::palette().status_warn,
            CalloutKind::Info => screen.ctx.global_style().visuals.weak_text_color(),
        };
        assert_eq!(text_colour(&out, glyph(kind)), Some(expected), "{kind:?}");
    }
}

#[test]
fn the_mark_is_as_high_as_a_pill_and_sits_after_it_on_the_same_row() {
    let screen = Screen::new();
    for kind in [CalloutKind::Warning, CalloutKind::Info] {
        let mut bar = Bar { kind, closed: 0 };
        let out = screen.frame(Vec::new(), &mut |ui| bar.draw(ui));
        let pill = find_text(&out.shapes, "Browse").expect("Browse");
        let mark = find_text(&out.shapes, glyph(kind)).expect("the mark");
        assert!(mark.min.x >= pill.max.x, "{kind:?}: {pill:?} {mark:?}");
        assert!(
            (mark.center().y - pill.center().y).abs() < 2.0,
            "{kind:?}: {pill:?} {mark:?}"
        );
    }
    let mut ui_size = None;
    screen.frame(Vec::new(), &mut |ui| {
        ui_size = Some(callout_size(ui, CalloutKind::Warning));
    });
    assert_eq!(ui_size.unwrap().y, PILL_HEIGHT);
}

#[test]
fn hovering_does_not_close_it_and_a_click_opens_the_full_text_until_clicked_outside() {
    let screen = Screen::new();
    let mut bar = Bar {
        kind: CalloutKind::Warning,
        closed: 0,
    };
    let mut draw = |ui: &mut egui::Ui| bar.draw(ui);
    let at = screen.centre_of(icons::WARNING, &mut draw);
    screen.frame(vec![egui::Event::PointerMoved(at)], &mut draw);
    screen.frame(Vec::new(), &mut draw);
    assert_eq!(bar.closed, 0);
    let mut draw = |ui: &mut egui::Ui| bar.draw(ui);
    screen.click(at, &mut draw);
    let out = screen.frame(Vec::new(), &mut draw);
    assert!(find_text(&out.shapes, "the full message").is_some(), "open");
    screen.click(OUTSIDE, &mut draw);
    let out = screen.frame(Vec::new(), &mut draw);
    assert!(
        find_text(&out.shapes, "the full message").is_none(),
        "closed"
    );
    assert_eq!(bar.closed, 1, "reported once");
}

#[test]
fn escape_closes_it_and_a_click_on_the_mark_does_too() {
    let screen = Screen::new();
    let mut bar = Bar {
        kind: CalloutKind::Warning,
        closed: 0,
    };
    let mut draw = |ui: &mut egui::Ui| bar.draw(ui);
    let at = screen.centre_of(icons::WARNING, &mut draw);
    screen.click(at, &mut draw);
    screen.frame(vec![key(egui::Key::Escape)], &mut draw);
    let out = screen.frame(Vec::new(), &mut draw);
    assert!(find_text(&out.shapes, "the full message").is_none());
    let mut draw = |ui: &mut egui::Ui| bar.draw(ui);
    screen.click(at, &mut draw);
    screen.click(at, &mut draw);
    let out = screen.frame(Vec::new(), &mut draw);
    assert!(find_text(&out.shapes, "the full message").is_none());
    assert_eq!(bar.closed, 2);
}
