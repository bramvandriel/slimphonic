//! The Samples tab's Online libraries rows through real frames: the name folds, the link
//! opens the window, the downloads under a row are the Samples tab's own rows, listed once.

use std::path::PathBuf;

use eframe::egui;

use crate::online_libraries::child;
use crate::ui::LeftTab;
use crate::{DragPayload, SlimphonicApp};

/// A download root with one file in the first service's day folder, removed on drop.
struct Rig {
    root: PathBuf,
    file: PathBuf,
}

impl Rig {
    fn new(app: &SlimphonicApp, tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "slimphonic online rows {tag} {}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        app.online().download_root = root.clone();
        let day = app.online().folder(0).join("2026-11-17");
        std::fs::create_dir_all(&day).unwrap();
        let file = day.join("kick.wav");
        std::fs::write(&file, b"").unwrap();
        Rig { root, file }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn samples_app() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Samples;
    app.sample_libraries.clear();
    app
}

fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    width: f32,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Rect)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_string(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 700.0),
        )),
        events,
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_file_browser(ui));
    let mut out = Vec::new();
    output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

fn wide(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<(String, egui::Rect)> {
    frame(app, ctx, 1200.0, Vec::new())
}

fn rects_of(drawn: &[(String, egui::Rect)], text: &str) -> Vec<egui::Rect> {
    drawn
        .iter()
        .filter(|(t, _)| t == text || t.ends_with(&format!(" {text}")))
        .map(|(_, r)| *r)
        .collect()
}

fn rect_of(drawn: &[(String, egui::Rect)], text: &str) -> egui::Rect {
    *rects_of(drawn, text)
        .first()
        .unwrap_or_else(|| panic!("{text} is drawn: {drawn:?}"))
}

fn press(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn click(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
    frame(
        app,
        ctx,
        1200.0,
        vec![egui::Event::PointerMoved(pos), press(pos, true)],
    );
    frame(app, ctx, 1200.0, vec![press(pos, false)]);
    frame(app, ctx, 1200.0, Vec::new());
}

/// The first service's name, as its row shows it.
fn service(app: &SlimphonicApp, index: usize) -> String {
    app.online().recipes[index].name.clone()
}

/// The link saying `words` on the row of `name`: the one on that row's line.
fn open_link(drawn: &[(String, egui::Rect)], name: &str, words: &str) -> egui::Rect {
    let row = rect_of(drawn, name);
    *rects_of(drawn, words)
        .iter()
        .find(|r| (r.center().y - row.center().y).abs() < 2.0)
        .unwrap_or_else(|| panic!("{words:?} beside {name}: {drawn:?}"))
}

#[test]
fn a_rows_link_says_what_the_site_offers_and_open_when_it_does_not_say() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = samples_app();
        let _rig = Rig::new(&app, "words");
        app.online().recipes[1].offers = None;
        let drawn = wide(&mut app, &ctx);
        for (row, words) in [
            (0, "download samples"),
            (1, "open"),
            (4, "download SoundFonts"),
        ] {
            open_link(&drawn, &service(&app, row), words);
        }
    });
}

#[test]
fn a_click_on_a_service_name_shows_and_hides_its_downloads_and_opens_nothing() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = samples_app();
        let _rig = Rig::new(&app, "fold");
        let name = service(&app, 0);
        let drawn = wide(&mut app, &ctx);
        assert!(rects_of(&drawn, "2026-11-17").is_empty(), "closed at first");

        click(&mut app, &ctx, rect_of(&drawn, &name).center());
        let drawn = wide(&mut app, &ctx);
        assert_eq!(rects_of(&drawn, "2026-11-17").len(), 1, "open: {drawn:?}");
        assert!(!app.online().show, "the window stays shut");
        assert_eq!(app.status.text(), None, "nothing asked of the web view");

        click(&mut app, &ctx, rect_of(&drawn, &name).center());
        let drawn = wide(&mut app, &ctx);
        assert!(rects_of(&drawn, "2026-11-17").is_empty(), "closed again");
    });
}

#[test]
fn a_click_on_open_opens_the_window_on_that_service_and_leaves_the_row_folded() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = samples_app();
        let _rig = Rig::new(&app, "open");
        let name = service(&app, 0);
        let drawn = wide(&mut app, &ctx);
        let open = open_link(&drawn, &name, "download samples");
        assert!(
            rect_of(&drawn, &name).right() < open.left(),
            "name, then the link"
        );

        click(&mut app, &ctx, open.center());
        // Under `cargo test` no web view can start: the window's own refusal proves the
        // click reached `open_online_library`, as the whole row's click did.
        assert_eq!(
            app.status.text(),
            Some(child::refusal("no web view under cargo test").as_str())
        );
        let drawn = wide(&mut app, &ctx);
        assert!(rects_of(&drawn, "2026-11-17").is_empty(), "still folded");
    });
}

#[test]
fn an_open_row_lists_its_downloads_once_as_draggable_sample_rows() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = samples_app();
        let rig = Rig::new(&app, "list");
        let name = service(&app, 0);
        let drawn = wide(&mut app, &ctx);
        click(&mut app, &ctx, rect_of(&drawn, &name).center());
        let drawn = wide(&mut app, &ctx);
        click(&mut app, &ctx, rect_of(&drawn, "2026-11-17").center());
        let drawn = wide(&mut app, &ctx);
        let rows = rects_of(&drawn, "kick.wav");
        assert_eq!(rows.len(), 1, "listed once: {drawn:?}");

        let from = rows[0].center();
        let to = from + egui::vec2(40.0, 0.0);
        frame(
            &mut app,
            &ctx,
            1200.0,
            vec![egui::Event::PointerMoved(from), press(from, true)],
        );
        for k in 1..=4 {
            let at = from + (to - from) * (k as f32 / 4.0);
            frame(&mut app, &ctx, 1200.0, vec![egui::Event::PointerMoved(at)]);
        }
        assert!(
            matches!(&app.dragging, Some(DragPayload::Wav(p)) if *p == rig.file),
            "dragged as a sample: {:?}",
            app.dragging.is_some()
        );
    });
}

#[test]
fn a_service_with_no_downloads_opens_on_no_downloads_yet() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = samples_app();
        let _rig = Rig::new(&app, "empty");
        let name = service(&app, 1);
        let drawn = wide(&mut app, &ctx);
        assert!(rects_of(&drawn, "No downloads yet").is_empty());
        click(&mut app, &ctx, rect_of(&drawn, &name).center());
        let drawn = wide(&mut app, &ctx);
        assert_eq!(rects_of(&drawn, "No downloads yet").len(), 1, "{drawn:?}");
    });
}

#[test]
fn a_long_service_name_is_cut_short_and_open_stays_whole_at_the_browsers_minimum_width() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = samples_app();
        let _rig = Rig::new(&app, "narrow");
        let long = "A sound library with a very long name indeed".to_string();
        app.online().recipes[0].name = long.clone();
        let width = crate::ui::file_browser::BROWSER_MIN_WIDTH;
        frame(&mut app, &ctx, width, Vec::new());
        let drawn = frame(&mut app, &ctx, width, Vec::new());
        // The galley keeps the whole text; cut short, it is drawn narrower than laid out whole.
        let font = egui::TextStyle::Body.resolve(&ctx.global_style());
        let full = ctx.fonts_mut(|f| {
            f.layout_no_wrap(long.clone(), font, egui::Color32::WHITE)
                .size()
                .x
        });
        let cut = drawn
            .iter()
            .find(|(t, _)| *t == long)
            .unwrap_or_else(|| panic!("the name is drawn: {drawn:?}"));
        assert!(
            cut.1.width() < full,
            "cut short: {} of {full}",
            cut.1.width()
        );
        let open = open_link(&drawn, &long, "download samples");
        assert!(cut.1.right() <= open.left(), "{cut:?} before {open:?}");
        let close = rects_of(&drawn, ")")
            .into_iter()
            .find(|r| (r.center().y - cut.1.center().y).abs() < 2.0)
            .expect("the closing parenthesis");
        assert!(close.right() <= width, "{close:?} inside {width}");
    });
}

#[test]
fn a_service_rows_menu_opens_its_download_folder() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = samples_app();
        let _rig = Rig::new(&app, "menu");
        let name = service(&app, 0);
        let drawn = wide(&mut app, &ctx);
        let at = rect_of(&drawn, &name).center();
        let secondary = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            1200.0,
            vec![egui::Event::PointerMoved(at), secondary(true)],
        );
        frame(&mut app, &ctx, 1200.0, vec![secondary(false)]);
        let menu = wide(&mut app, &ctx);
        crate::web_catalog::tools::take_shown_folders();
        click(
            &mut app,
            &ctx,
            rect_of(&menu, crate::ui::file_browser::OPEN_FOLDER_ENTRY).center(),
        );
        assert_eq!(
            crate::web_catalog::tools::take_shown_folders(),
            vec![app.online().folder(0)]
        );
    });
}
