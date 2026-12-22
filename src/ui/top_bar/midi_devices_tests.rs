//! The MIDI Devices dialog as a table, through real frames of the Top menu.

use crate::settings::with_temp_config_home;
use crate::ui::panel_probe::{accent_frame, find_text, hover_and_click};
use crate::SlimphonicApp;

/// An app whose open dialog lists "B:Two" (connected) above "A:One" (lost).
fn app_with_one_lost_device() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.midi.plug_for_test(&["A:One 20:0", "B:Two 21:0"]);
    app.midi.plug_for_test(&["B:Two 21:0"]);
    app.dialogs.midi_devices_popup_open = true;
    app
}

#[test]
fn each_device_is_one_row_with_mpe_or_reassign_in_the_last_column() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app_with_one_lost_device();
        let mut draw = |ui: &mut eframe::egui::Ui| app.draw_top_bar(ui);
        accent_frame(&ctx, Vec::new(), &mut draw);
        let out = accent_frame(&ctx, Vec::new(), &mut draw);
        let find = |text: &str| find_text(&out.shapes, text).unwrap_or_else(|| panic!("{text}"));
        let (two, one, lost) = (find("B:Two"), find("A:One"), find("(not connected)"));
        let (mpe, reassign) = (find("MPE"), find("Reassign"));
        assert!(two.bottom() <= one.top(), "connected rows first");
        assert!((mpe.center().y - two.center().y).abs() < 1.0);
        assert!((lost.center().y - one.center().y).abs() < 1.0);
        assert!(mpe.left() > two.right() && reassign.left() > lost.right());
    });
}

#[test]
fn picking_a_connected_device_in_reassign_forgets_the_lost_one() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app_with_one_lost_device();
        let mut draw = |ui: &mut eframe::egui::Ui| app.draw_top_bar(ui);
        accent_frame(&ctx, Vec::new(), &mut draw);
        let shown = accent_frame(&ctx, Vec::new(), &mut draw);
        let at = |out: &eframe::egui::FullOutput, t| find_text(&out.shapes, t).unwrap().center();
        hover_and_click(&ctx, at(&shown, "Reassign"), &mut draw);
        let open = accent_frame(&ctx, Vec::new(), &mut draw);
        hover_and_click(&ctx, at(&open, "Two"), &mut draw);
        assert_eq!(app.midi.devices().listed().len(), 1);
    });
}
