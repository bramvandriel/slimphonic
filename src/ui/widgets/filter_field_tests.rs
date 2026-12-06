//! Test-only: the filter field's X and Escape empty it, and its rect never depends on the text.

use super::modal_tests::{key, Screen};
use super::*;

/// One field on a screen, its text and what the last frame reported.
struct Rig {
    screen: Screen,
    text: String,
    rect: egui::Rect,
    focused: bool,
    cleared: bool,
}

impl Rig {
    fn new(text: &str) -> Self {
        let mut rig = Self {
            screen: Screen::new(),
            text: text.into(),
            rect: egui::Rect::NOTHING,
            focused: false,
            cleared: false,
        };
        rig.frame(Vec::new());
        rig
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        let Self {
            text,
            rect,
            focused,
            cleared,
            ..
        } = self;
        self.screen.frame(events, &mut |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let field = filter_field(ui, text, "Filter…", 200.0);
                (*rect, *focused, *cleared) = (
                    field.response.rect,
                    field.response.has_focus(),
                    field.cleared,
                );
            });
        });
    }

    fn click_x(&mut self) {
        let at = egui::pos2(self.rect.right() - 8.0, self.rect.center().y);
        self.frame(vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.frame(vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
    }
}

#[test]
fn the_x_shows_with_text_only_and_a_click_on_it_empties_the_field_and_keeps_focus() {
    let mut empty = Rig::new("");
    empty.click_x();
    assert!(!empty.cleared, "an empty field has no X");

    let mut rig = Rig::new("kick");
    rig.click_x();
    assert_eq!(rig.text, "");
    assert!(rig.focused);
    rig.frame(Vec::new());
    assert!(rig.focused);
}

#[test]
fn escape_empties_a_focused_field_with_text_and_leaves_an_empty_one_to_others() {
    let mut rig = Rig::new("kick");
    rig.click_x();
    rig.frame(vec![egui::Event::Text("snare".into())]);
    rig.frame(vec![key(egui::Key::Escape)]);
    assert!(rig.cleared);
    assert_eq!(rig.text, "");

    // Nothing left to empty: the key stays for whoever else wants it.
    let mut escape_seen = false;
    let Rig { screen, text, .. } = &mut rig;
    screen.frame(vec![key(egui::Key::Escape)], &mut |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            filter_field(ui, text, "Filter…", 200.0);
        });
        escape_seen = ui.input(|i| i.key_pressed(egui::Key::Escape));
    });
    assert!(escape_seen);
}

#[test]
fn the_field_has_the_same_rect_with_and_without_text() {
    assert_eq!(Rig::new("").rect, Rig::new("a long query").rect);
}
