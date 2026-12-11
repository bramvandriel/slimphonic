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

/// Where the mark is painted and in which colour: the Warning's glyph text, the Info's circle.
fn mark(out: &egui::FullOutput, kind: CalloutKind) -> Option<(egui::Rect, egui::Color32)> {
    let mut found = None;
    for clipped in &out.shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| match (kind, shape) {
            (CalloutKind::Warning, egui::Shape::Text(t)) if t.galley.text() == icons::WARNING => {
                let colour = t.galley.job.sections.first().map(|s| s.format.color);
                found = colour.map(|c| (t.galley.rect.translate(t.pos.to_vec2()), c));
            }
            (CalloutKind::Info, egui::Shape::Circle(c)) if c.fill == egui::Color32::TRANSPARENT => {
                found = Some((
                    egui::Rect::from_center_size(c.center, egui::Vec2::splat(2.0 * c.radius)),
                    c.stroke.color,
                ));
            }
            _ => {}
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
        assert_eq!(mark(&out, kind).map(|m| m.1), Some(expected), "{kind:?}");
    }
}

#[test]
fn the_mark_is_as_high_as_a_pill_and_sits_after_it_on_the_same_row() {
    let screen = Screen::new();
    for kind in [CalloutKind::Warning, CalloutKind::Info] {
        let mut bar = Bar { kind, closed: 0 };
        let out = screen.frame(Vec::new(), &mut |ui| bar.draw(ui));
        let pill = find_text(&out.shapes, "Browse").expect("Browse");
        let mark = mark(&out, kind).expect("the mark").0;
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

/// The close X: the two diagonal strokes, if painted.
fn close_x(out: &egui::FullOutput) -> Option<egui::Rect> {
    let mut x = egui::Rect::NOTHING;
    for clipped in &out.shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
            if let egui::Shape::LineSegment { points, .. } = shape {
                if points[0].x != points[1].x && points[0].y != points[1].y {
                    x = x.union(egui::Rect::from_two_pos(points[0], points[1]));
                }
            }
        });
    }
    x.is_positive().then_some(x)
}

#[test]
fn a_long_popup_stays_inside_its_window_with_a_close_x_that_closes_it_and_a_short_one_has_none() {
    let screen = Screen::new();
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
    let long = "a line of the credits\n".repeat(200);
    for (text, big) in [("one line", false), (long.as_str(), true)] {
        let mut closed = 0;
        let popup_id = std::cell::Cell::new(egui::Id::NULL);
        let mut draw = |ui: &mut egui::Ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                popup_id.set(ui.id().with(("callout", text)).with("popup"));
                closed += u32::from(callout(ui, text, CalloutKind::Info, text));
            });
        };
        let at = mark(&screen.frame(Vec::new(), &mut draw), CalloutKind::Info)
            .unwrap()
            .0
            .center();
        screen.click(at, &mut draw);
        let x = close_x(&screen.frame(Vec::new(), &mut draw));
        let popup = screen
            .ctx
            .memory(|m| m.area_rect(popup_id.get()))
            .expect("open");
        assert!(window.contains_rect(popup), "{big}: {popup:?}");
        assert!(popup.height() < window.height(), "{big}: {popup:?}");
        assert_eq!(x.is_some(), big, "the X shows for a big popup only");
        if let Some(x) = x {
            screen.click(x.center(), &mut draw);
            assert!(
                close_x(&screen.frame(Vec::new(), &mut draw)).is_none(),
                "closed"
            );
            assert_eq!(closed, 1);
        }
    }
}
