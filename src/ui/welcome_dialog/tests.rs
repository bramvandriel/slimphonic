//! The welcome screen on a headless screen: it fits, its buttons, what closes it.

use super::*;
use crate::ui::widgets::modal_tests::{key, Screen};
use WelcomeAction::*;

fn full() -> WelcomeDialog {
    WelcomeDialog {
        show_at_start: true,
        demo: Some("demo/First Song.slimphonic".into()),
        templates: vec!["templates/Trap.slimphonic".into()],
        sound: Some("Speakers".into()),
    }
}

fn now(pack: Option<StarterPackView>) -> Now {
    Now {
        pack,
        ended: None,
        catalogue: true,
        asking: false,
    }
}

const PACK: Option<StarterPackView> = Some(StarterPackView::Idle { size: 94_000_000 });

/// The texts painted whole: inside their clip and the screen.
fn shown(screen: &Screen, draw: &mut dyn FnMut(&mut egui::Ui)) -> Vec<String> {
    screen.settle(draw);
    let out = screen.frame(Vec::new(), draw);
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, screen.size);
    let mut texts = Vec::new();
    for clipped in &out.shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                let rect = t.galley.rect.translate(t.pos.to_vec2());
                if window.contains_rect(rect) && clipped.clip_rect.contains_rect(rect) {
                    texts.push(t.galley.text().to_string());
                }
            }
        });
    }
    texts
}

fn has(shown: &[String], key: &str) -> bool {
    shown.iter().any(|t| t == texts::text(key))
}

#[test]
fn it_needs_no_scroll_at_720_and_keeps_title_and_foot_at_1024_by_600() {
    let (dialog, now) = (full(), now(PACK));
    let mut draw = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &dialog, &now));
    let texts = shown(&Screen::sized(egui::vec2(1280.0, 720.0)), &mut draw);
    assert!(has(&texts, "welcome.title") && has(&texts, "welcome.close"));
    assert!(STEPS.iter().all(|key| has(&texts, key)), "{texts:?}");
    let texts = shown(&Screen::sized(egui::vec2(1024.0, 600.0)), &mut draw);
    assert!(has(&texts, "welcome.title") && has(&texts, "welcome.close"));
    assert!(has(&texts, "welcome.show_at_start"), "{texts:?}");
}

#[test]
fn each_button_gives_its_action() {
    let downloading = Some(StarterPackView::Downloading { done: 1, size: 2 });
    let silent = WelcomeDialog {
        sound: None,
        ..full()
    };
    let demo = full().demo.unwrap();
    for (dialog, pack, label, expected) in [
        (full(), PACK, "starter_pack.download", Pack),
        (full(), downloading, "starter_pack.cancel", Pack),
        (
            full(),
            Some(StarterPackView::Listed),
            "welcome.show_pack",
            ShowPack,
        ),
        (full(), None, "welcome.find_plugins", FindPlugins),
        (full(), None, "welcome.open_demo", OpenSong(demo)),
        (full(), None, "welcome.start_empty", StartEmpty),
        (full(), None, "welcome.test", Test),
        (silent, None, "welcome.audio", AudioSettings),
        (full(), None, "welcome.show_at_start", ShowAtStart(false)),
        (full(), None, "welcome.close", Close),
    ] {
        let (screen, now, mut got) = (Screen::new(), now(pack), None);
        let mut draw = |ui: &mut egui::Ui| got = draw(ui.ctx(), &dialog, &now).or(got.take());
        screen.settle(&mut draw);
        screen.click_text(texts::text(label), &mut draw);
        assert_eq!(got, Some(expected), "{label}");
    }
}

#[test]
fn a_template_is_chosen_from_the_dropdown_and_escape_closes_that_first() {
    let (dialog, now, screen) = (full(), now(None), Screen::new());
    let mut got = Vec::new();
    let mut draw = |ui: &mut egui::Ui| got.extend(draw(ui.ctx(), &dialog, &now));
    screen.settle(&mut draw);
    screen.click_text(texts::text("welcome.choose"), &mut draw);
    screen.frame(vec![key(egui::Key::Escape)], &mut draw);
    screen.settle(&mut draw);
    screen.click_text(texts::text("welcome.choose"), &mut draw);
    screen.click_text("Trap", &mut draw);
    assert_eq!(got, [OpenSong(dialog.templates[0].clone())]);
}

#[test]
fn escape_closes_it_unless_an_install_question_is_open() {
    for (asking, expected) in [(false, Some(Close)), (true, None)] {
        let (dialog, screen) = (full(), Screen::new());
        let now = Now {
            asking,
            ..now(None)
        };
        let mut got = None;
        let mut draw = |ui: &mut egui::Ui| got = draw(ui.ctx(), &dialog, &now).or(got.take());
        screen.settle(&mut draw);
        screen.frame(vec![key(egui::Key::Escape)], &mut draw);
        assert_eq!(got, expected);
    }
}

#[test]
fn a_download_that_ended_short_says_so_above_its_button() {
    let failed = texts::fill("starter_pack.failed", &[("reason", &"no network")]);
    for (ended, line, button) in [
        (
            Ended::Failed("no network".into()),
            failed.as_str(),
            "starter_pack.download",
        ),
        (
            Ended::Stopped(40_000_000),
            "Stopped at 40 of 94 MB.",
            "welcome.go_on",
        ),
    ] {
        let (dialog, screen) = (full(), Screen::new());
        let now = Now {
            ended: Some(ended),
            ..now(PACK)
        };
        let mut got = None;
        let mut draw = |ui: &mut egui::Ui| got = draw(ui.ctx(), &dialog, &now).or(got.take());
        assert!(
            shown(&screen, &mut draw).iter().any(|t| t == line),
            "{line}"
        );
        screen.click_text(texts::text(button), &mut draw);
        assert_eq!(got, Some(Pack), "{line}");
    }
}

#[test]
fn without_a_pack_or_catalogue_their_buttons_are_not_drawn() {
    let (dialog, screen) = (full(), Screen::new());
    let now = Now {
        catalogue: false,
        ..now(None)
    };
    let mut draw = |ui: &mut egui::Ui| drop(draw(ui.ctx(), &dialog, &now));
    let texts = shown(&screen, &mut draw);
    assert!(!has(&texts, "starter_pack.download") && !has(&texts, "welcome.find_plugins"));
}

/// The dropdown's own test is its action above; here neither button answers without files.
#[test]
fn the_demo_and_template_buttons_are_inactive_without_files() {
    let dialog = WelcomeDialog {
        demo: None,
        templates: Vec::new(),
        ..full()
    };
    let (screen, now, mut got) = (Screen::new(), now(None), Vec::new());
    let mut draw = |ui: &mut egui::Ui| got.extend(draw(ui.ctx(), &dialog, &now));
    screen.settle(&mut draw);
    screen.click_text(texts::text("welcome.open_demo"), &mut draw);
    screen.click_text(texts::text("welcome.choose"), &mut draw);
    assert!(!egui::Popup::is_any_open(&screen.ctx));
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn a_button_closes_the_screen_first_except_test_the_box_and_the_pack() {
    crate::settings::with_temp_config_home(|| {
        for (action, stays) in [
            (Test, true),
            (ShowAtStart(false), true),
            (Pack, true),
            (ShowPack, false),
            (FindPlugins, false),
            (OpenSong("nowhere.slimphonic".into()), false),
            (StartEmpty, false),
            (AudioSettings, false),
            (Close, false),
        ] {
            let mut app = SlimphonicApp::for_test();
            app.open_welcome();
            app.apply_welcome(action.clone());
            assert_eq!(app.dialogs.welcome.is_some(), stays, "{action:?}");
            let audio = app.dialogs.audio_settings_popup_open;
            assert_eq!(audio, action == AudioSettings);
            assert_eq!(app.web_tab.manager.is_some(), action == FindPlugins);
        }
        // The box was written at once, and the next opening reads it.
        let mut app = SlimphonicApp::for_test();
        app.open_welcome();
        assert!(!app.dialogs.welcome.as_ref().unwrap().show_at_start);
        // A project that arrives some other way (a drop) closes it too.
        app.start_blank_project();
        assert!(app.dialogs.welcome.is_none());
    });
}

#[cfg(target_os = "linux")]
#[test]
fn the_pack_downloads_with_the_screen_open_and_then_shows_in_the_browser() {
    crate::settings::with_temp_config_home(|| {
        use crate::starter_pack::tests::{good, Rig, SERVE};
        let mut rig = Rig::new(&good(), SERVE);
        rig.app.open_welcome();
        let screen = Screen::new();
        let mut draw = |ui: &mut egui::Ui| rig.app.draw_welcome(ui.ctx());
        screen.settle(&mut draw);
        screen.click_text(texts::text("starter_pack.download"), &mut draw);
        rig.finish();
        rig.app.left_tab = crate::ui::LeftTab::Effects;
        let mut draw = |ui: &mut egui::Ui| rig.app.draw_welcome(ui.ctx());
        screen.settle(&mut draw);
        screen.click_text(texts::text("welcome.show_pack"), &mut draw);
        assert!(rig.app.dialogs.welcome.is_none());
        assert!(rig.app.left_tab == crate::ui::LeftTab::Samples);
    });
}

#[test]
fn the_test_tone_is_half_a_second_soft_and_faded_at_both_ends() {
    let tone = test_tone(48_000);
    assert_eq!((tone.frames, tone.samples.len()), (24_000, 48_000));
    assert_eq!((tone.samples[0], tone.samples[47_999]), (0.0, 0.0));
    let peak = tone.samples.iter().fold(0.0f32, |p, s| p.max(s.abs()));
    assert!((0.19..=0.2).contains(&peak), "{peak}");
}
