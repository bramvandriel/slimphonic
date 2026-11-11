//! Test-only: the vendor-licence question before a free closed-source install, through the
//! real row action and the real dialog frames.

use super::*;
use crate::settings::with_temp_config_home;
use crate::web_catalog::install_tests::Rig;
use serde_json::{json, Value};

const EULA: &str = "https://vendor.example/eula";

fn freeware(url: &'static str) -> impl FnOnce(&mut Value) {
    move |e| {
        e["license"] = json!({"spdx": "Freeware", "url": url, "kind": "free-closed-source"});
        e["source"] = Value::Null;
        e["github"] = Value::Null;
        e["install"]["linux-x86_64"]["kind"] = json!("vendor-download");
        e["install"]["linux-x86_64"]["url"] =
            json!("https://tal-software.com/downloads/plugins/TAL-X_64_linux.zip");
    }
}

fn app_with(rig: &Rig, edit: impl FnOnce(&mut Value)) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let env = rig.env();
    app.web_catalog = crate::app_web_catalog::WebCatalog::with_parts(
        rig.catalog(edit),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Box::new(move || Ok(env.clone())),
    );
    app
}

type Texts = Vec<(String, egui::Rect)>;

fn frame(app: &mut SlimphonicApp, ctx: &egui::Context, events: Vec<egui::Event>) -> Texts {
    fn walk(shape: &egui::Shape, out: &mut Texts) {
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
            egui::vec2(1000.0, 800.0),
        )),
        time: Some(ctx.input(|i| i.time) + 0.1),
        events,
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| {
        app.draw_download_confirm(&ui.ctx().clone())
    });
    let mut out = Vec::new();
    output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

/// A window shows from its second frame on.
fn drawn(app: &mut SlimphonicApp, ctx: &egui::Context) -> Texts {
    frame(app, ctx, Vec::new());
    frame(app, ctx, Vec::new())
}

fn click(app: &mut SlimphonicApp, ctx: &egui::Context, needle: &str) {
    let drawn = drawn(app, ctx);
    let pos = drawn
        .iter()
        .find(|(t, _)| t.starts_with(needle))
        .unwrap_or_else(|| panic!("{needle} is drawn: {drawn:?}"))
        .1
        .center();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
    frame(app, ctx, vec![button(false)]);
}

fn install_row(app: &mut SlimphonicApp, ctx: &egui::Context) {
    apply(ctx, app, "fake", RowAction::Install);
}

#[test]
fn a_freeware_entry_asks_before_installing_and_cancel_installs_nothing() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let rig = Rig::with_plugin();
        let mut app = app_with(&rig, freeware(EULA));
        install_row(&mut app, &ctx);
        assert!(app.web_tab.pending_download.is_some());
        assert!(app.web_catalog.job_of("fake").is_none());
        let drawn = drawn(&mut app, &ctx);
        for needle in [
            "Fake by Someone",
            "free but not open source",
            "Read the licence",
            "Accept and install",
            "Cancel",
        ] {
            assert!(
                drawn.iter().any(|(t, _)| t.contains(needle)),
                "{needle} is drawn: {drawn:?}"
            );
        }
        click(&mut app, &ctx, "Cancel");
        assert!(app.web_tab.pending_download.is_none());
        assert!(app.web_catalog.job_of("fake").is_none());
        assert!(crate::settings::load_accepted_licences().is_empty());
    });
}

#[test]
fn accepting_installs_and_is_remembered_for_that_licence_url() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let rig = Rig::with_plugin();
        let mut app = app_with(&rig, freeware(EULA));
        install_row(&mut app, &ctx);
        click(&mut app, &ctx, "Accept and install");
        assert!(app.web_tab.pending_download.is_none());
        assert!(
            app.web_catalog.job_of("fake").is_some(),
            "the install started"
        );
        assert_eq!(
            crate::settings::load_accepted_licences()
                .get("fake")
                .map(String::as_str),
            Some(EULA)
        );
        // A reinstall or an update goes straight through, also after a restart.
        install_row(&mut app, &ctx);
        assert!(app.web_tab.pending_download.is_none());
        assert_eq!(app.web_catalog.needs_confirmation("fake"), None);
    });
}

#[test]
fn a_changed_licence_url_asks_again() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let rig = Rig::with_plugin();
        let mut app = app_with(&rig, freeware(EULA));
        install_row(&mut app, &ctx);
        click(&mut app, &ctx, "Accept and install");
        app.web_catalog.catalog = rig.catalog(freeware("https://vendor.example/eula-v2"));
        let ask = app.web_catalog.needs_confirmation("fake");
        assert_eq!(
            ask.and_then(|a| a.licence_url).as_deref(),
            Some("https://vendor.example/eula-v2")
        );
    });
}

#[test]
fn accepting_records_the_licence_url_that_was_shown_not_a_newer_one() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let rig = Rig::with_plugin();
        let mut app = app_with(&rig, freeware(EULA));
        install_row(&mut app, &ctx);
        app.web_catalog.catalog = rig.catalog(freeware("https://vendor.example/eula-v2"));
        click(&mut app, &ctx, "Accept and install");
        assert_eq!(
            crate::settings::load_accepted_licences()
                .get("fake")
                .map(String::as_str),
            Some(EULA)
        );
        assert!(app.web_catalog.needs_confirmation("fake").is_some());
    });
}

#[test]
fn an_open_source_entry_installs_without_asking() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let rig = Rig::with_plugin();
        let mut app = app_with(&rig, |_| {});
        install_row(&mut app, &ctx);
        assert!(app.web_tab.pending_download.is_none());
        assert!(
            app.web_catalog.job_of("fake").is_some(),
            "the install started"
        );
        assert!(crate::settings::load_accepted_licences().is_empty());
    });
}
