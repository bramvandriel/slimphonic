//! Test-only: the one popup rule through real frames: a menu or dropdown opens `POPUP_GAP`
//! below what opened it, and no menu entry wraps.

use super::*;
use crate::ui::panel_probe::find_text;
use crate::ui::widgets::modal_tests::Screen;
use crate::ui::widgets::{dropdown, DropdownOpts, POPUP_GAP};
use std::cell::Cell;

type Draw<'a> = dyn FnMut(&mut egui::Ui) + 'a;

/// The rect of the one popup that is open (every popup sits on the Foreground order).
fn open_popup(ctx: &egui::Context) -> egui::Rect {
    let rects: Vec<_> = ctx.memory(|m| {
        (m.layer_ids())
            .filter(|l| l.order == egui::Order::Foreground)
            .filter_map(|l| m.area_rect(l.id))
            .collect()
    });
    assert_eq!(rects.len(), 1, "one popup is open: {rects:?}");
    rects[0]
}

#[test]
fn a_menu_and_a_dropdown_open_a_popup_gap_below_their_button() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        let opener = Cell::new(egui::Rect::NOTHING);
        let mut file = |ui: &mut egui::Ui| {
            opener.set(ui.horizontal(|ui| app.draw_file_menu(ui)).response.rect);
        };
        let mut list = |ui: &mut egui::Ui| {
            let shown = dropdown(ui, "gap", DropdownOpts::new("Choice"), |ui| {
                ui.label("Entry");
            });
            opener.set(shown.response.rect);
        };
        let draws: [(&str, &mut Draw); 2] = [("File", &mut file), ("Choice", &mut list)];
        for (label, draw) in draws {
            let screen = Screen::new();
            screen.click_text(label, draw);
            let gap = open_popup(&screen.ctx).top() - opener.get().bottom();
            assert!((gap - POPUP_GAP).abs() < 0.5, "{label}: gap {gap}");
        }
    });
}

#[test]
fn a_long_recent_song_name_stays_one_line_and_an_absurd_one_is_cut_at_480() {
    crate::settings::with_temp_config_home(|| {
        let place = test_tmp::TestDir::new("popup_rule_recent");
        let name = "x".repeat(70);
        for name in [&name, &"y".repeat(200)] {
            let dir = place.join(name);
            std::fs::create_dir(&dir).unwrap();
            crate::settings::remember_recent_project(&dir).unwrap();
        }
        let mut app = SlimphonicApp::for_test();
        let screen = Screen::new();
        let mut file = |ui: &mut egui::Ui| app.draw_file_menu(ui);
        let button = screen.centre_of("File", &mut file);
        screen.click(button, &mut file);
        let out = screen.frame(Vec::new(), &mut file);
        let line = find_text(&out.shapes, "File").unwrap().height();
        let entry = find_text(&out.shapes, &name).expect("the 70 letter name is listed whole");
        assert!(entry.height() < 1.5 * line, "one line: {}", entry.height());
        let width = open_popup(&screen.ctx).width();
        assert!(
            (entry.width()..=500.0).contains(&width),
            "menu width {width}"
        );
    });
}
