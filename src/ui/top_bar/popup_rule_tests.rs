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

#[test]
fn a_menu_reopened_with_a_longer_entry_grows_to_it_and_settles() {
    crate::settings::with_temp_config_home(|| {
        let place = test_tmp::TestDir::new("popup_rule_reopen");
        let mut app = SlimphonicApp::for_test();
        let screen = Screen::new();
        let mut file = |ui: &mut egui::Ui| app.draw_file_menu(ui);
        let button = screen.centre_of("File", &mut file);
        screen.click(button, &mut file);
        screen.settle(&mut file);
        let before = open_popup(&screen.ctx).width();
        egui::Popup::close_all(&screen.ctx);
        screen.settle(&mut file);
        let name = "x".repeat(60);
        let dir = place.join(&name);
        std::fs::create_dir(&dir).unwrap();
        crate::settings::remember_recent_project(&dir).unwrap();
        screen.click(button, &mut file);
        let widths: Vec<f32> = (0..6)
            .map(|_| {
                screen.settle(&mut file);
                open_popup(&screen.ctx).width()
            })
            .collect();
        let out = screen.frame(Vec::new(), &mut file);
        let line = find_text(&out.shapes, "File").unwrap().height();
        let entry = find_text(&out.shapes, &name).expect("the new song is listed whole");
        assert!(entry.height() < 1.5 * line, "one line: {}", entry.height());
        assert!(widths[0] > before + 50.0, "wider than {before}: {widths:?}");
        assert!(
            widths[1..].iter().all(|w| *w == widths[5]),
            "settled: {widths:?}"
        );
    });
}

#[test]
fn a_menu_without_long_entries_is_not_stretched_to_the_cap() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        let screen = Screen::new();
        let mut file = |ui: &mut egui::Ui| app.draw_file_menu(ui);
        let button = screen.centre_of("File", &mut file);
        screen.click(button, &mut file);
        screen.settle(&mut file);
        let width = open_popup(&screen.ctx).width();
        assert!(width < 300.0, "the File menu is {width} wide");
    });
}

#[test]
fn a_dropdown_keeps_the_height_and_the_text_of_egui_s_combo_box_and_a_point_menu_the_gap() {
    let screen = Screen::new();
    let shown = Cell::new(egui::Rect::NOTHING);
    let expected_height = Cell::new(0.0);
    let mut list = |ui: &mut egui::Ui| {
        // Padding that makes the text row taller than `interact_size.y`.
        ui.spacing_mut().button_padding.y = 8.0;
        let font = egui::TextStyle::Button.resolve(ui.style());
        let text = ui
            .painter()
            .layout_no_wrap("Wide text".into(), font, egui::Color32::WHITE);
        let spacing = ui.spacing();
        expected_height.set(
            (text.size().y.max(spacing.icon_width) + 2.0 * spacing.button_padding.y)
                .max(spacing.interact_size.y),
        );
        shown.set(
            dropdown(ui, "h", DropdownOpts::new("Wide text").width(20.0), |_| {})
                .response
                .rect,
        );
    };
    screen.settle(&mut list);
    assert_eq!(shown.get().height(), expected_height.get());
    assert!(
        shown.get().width() > 20.0,
        "an explicit width still shows the text"
    );
    let mut menu = |ui: &mut egui::Ui| {
        let at = egui::pos2(100.0, 100.0);
        let rect =
            crate::ui::widgets::menu_at_point(ui.ctx(), egui::Id::new("m"), at, 50.0, |ui| {
                ui.label("x");
            })
            .response
            .rect;
        shown.set(rect);
    };
    screen.settle(&mut menu);
    assert_eq!(shown.get().top(), 100.0 + POPUP_GAP);
}
