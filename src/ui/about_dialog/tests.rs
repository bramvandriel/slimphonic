//! The About dialog on a headless screen, the report's address and the crash's offer.

use super::*;
use crate::ui::widgets::modal_tests::{key, Screen};

#[test]
fn each_button_and_link_gives_its_action_and_escape_closes() {
    for (label, expected) in [
        ("about.site", AboutAction::Site),
        ("about.source", AboutAction::Source),
        ("about.licences", AboutAction::Licences),
        ("about.report", AboutAction::Report),
        ("about.copy", AboutAction::Copy),
        ("about.close", AboutAction::Close),
    ] {
        let (screen, mut got) = (Screen::new(), None);
        let mut draw = |ui: &mut egui::Ui| got = draw(ui.ctx(), "details").or(got.take());
        screen.settle(&mut draw);
        screen.click_text(texts::text(label), &mut draw);
        assert_eq!(got, Some(expected), "{label}");
    }
    let (screen, mut got) = (Screen::new(), None);
    let mut draw = |ui: &mut egui::Ui| got = draw(ui.ctx(), "details").or(got.take());
    screen.settle(&mut draw);
    screen.frame(vec![key(egui::Key::Escape)], &mut draw);
    assert_eq!(got, Some(AboutAction::Close));
}

#[test]
fn the_report_address_is_encoded_and_cut_between_characters_at_its_limit() {
    let url = report_url("a&b #1");
    assert!(url.starts_with("https://github.com/bramvandriel/slimphonic/issues/new?title="));
    assert!(url.contains("&body=What%20happened%3A%0A"), "{url}");
    assert!(url.ends_with("a%26b%20%231"), "{url}");
    let long = report_url(&"é".repeat(4000));
    assert!(long.len() <= MAX_URL && long.len() > MAX_URL - 6);
    assert!(long.ends_with("%C3%A9"));
}

#[test]
fn after_a_crash_the_status_line_keeps_the_offer_and_it_opens_the_dialog_unsent() {
    let mut app = SlimphonicApp::for_test();
    app.dialogs.last_crash = Some("SIGSEGV in Foo.so".into());
    app.show_crash_notice("Slimphonic crashed".into());
    app.status.warn("a later warning");
    let (_, notice) = app.status.pinned().next().expect("the crash notice");
    assert_eq!(notice.text, "Slimphonic crashed");
    app.apply_status_action(notice.action.expect("the offer"));
    let details = app.dialogs.about.clone().expect("the dialog");
    assert!(details.contains("SIGSEGV in Foo.so"), "{details}");
    let screen = Screen::new();
    let out = screen.frame(Vec::new(), &mut |ui| app.draw_about(ui.ctx()));
    assert!(out.platform_output.commands.is_empty());
}
