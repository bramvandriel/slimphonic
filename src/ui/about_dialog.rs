//! Settings > About Slimphonic…, also what the "Report…" of a crash's Status line opens.
//! Slimphonic sends nothing itself: the report opens in the browser, from this dialog only, so
//! the details have been on screen first.

use std::path::Path;

use eframe::egui;

use super::file_browser::open_url;
use super::widgets::{modal_window, pill_button};
use crate::app_state::{Severity, StatusAction};
use crate::{platform, texts, SlimphonicApp};

const WIDTH: f32 = 520.0;
const SITE: &str = "https://slimphonic.eu";
const PROJECT: &str = "https://github.com/bramvandriel/slimphonic";
/// Where a packaged build keeps the licence texts (`scripts/release.sh`).
const LICENCE_DIR: &str = "/usr/share/doc/slimphonic";
/// The longest report address: browsers and GitHub refuse much longer ones.
const MAX_URL: usize = 6000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AboutAction {
    Close,
    Site,
    Source,
    Licences,
    Report,
    Copy,
}

fn version() -> String {
    texts::fill("about.version", &[("version", &env!("CARGO_PKG_VERSION"))])
}

/// A row of links or buttons; `action` takes the clicked one's.
fn row(
    ui: &mut egui::Ui,
    action: &mut Option<AboutAction>,
    widget: fn(&mut egui::Ui, &str) -> egui::Response,
    items: [(&str, AboutAction); 3],
) {
    ui.horizontal(|ui| {
        for (key, clicked) in items {
            if widget(ui, texts::text(key)).clicked() {
                *action = Some(clicked);
            }
        }
    });
}

fn draw(ctx: &egui::Context, details: &str) -> Option<AboutAction> {
    let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut action = escape.then_some(AboutAction::Close);
    modal_window(ctx, egui::Id::new("about"), "About Slimphonic")
        .title_bar(false)
        .show(ctx, |ui| {
            ui.set_width(WIDTH);
            let strong = ui.visuals().strong_text_color();
            ui.horizontal(|ui| {
                let name = egui::RichText::new(texts::text("about.name"));
                ui.label(name.size(20.0).color(strong));
                ui.label(version());
            });
            ui.label(texts::text("about.credits"));
            ui.add_space(6.0);
            let links = [
                ("about.site", AboutAction::Site),
                ("about.source", AboutAction::Source),
                ("about.licences", AboutAction::Licences),
            ];
            row(ui, &mut action, |ui, text| ui.link(text), links);
            ui.separator();
            ui.label(texts::text("about.not_working"));
            let line = egui::RichText::new(details).weak();
            ui.add(egui::Label::new(line).selectable(true));
            ui.add_space(6.0);
            let buttons = [
                ("about.report", AboutAction::Report),
                ("about.copy", AboutAction::Copy),
                ("about.close", AboutAction::Close),
            ];
            row(ui, &mut action, pill_button, buttons);
        });
    action
}

/// The new-issue address with its title and body filled in.
fn report_url(details: &str) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let title = texts::fill("about.report_title", &[("version", &version)]);
    let mut body = String::new();
    for question in ["about.happened", "about.expected", "about.steps"] {
        body += texts::text(question);
        body += "\n\n\n";
    }
    body += details;
    let mut url = format!("{PROJECT}/issues/new?title=");
    encode(&mut url, &title);
    url.push_str("&body=");
    encode(&mut url, &body);
    url
}

/// Percent-encodes `text` onto `url`, stopping at `MAX_URL` between two characters.
fn encode(url: &mut String, text: &str) {
    for c in text.chars() {
        let mut next = String::new();
        for b in c.encode_utf8(&mut [0; 4]).bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                next.push(char::from(b));
            } else {
                next += &format!("%{b:02X}");
            }
        }
        if url.len() + next.len() > MAX_URL {
            return;
        }
        url.push_str(&next);
    }
}

impl SlimphonicApp {
    /// What the dialog shows, copies and reports: nothing in it names the user, a path, a
    /// song or a device.
    pub(crate) fn about_details(&self) -> String {
        let running = self.audio.as_ref().filter(|a| a.has_stream());
        let audio = running.map_or_else(
            || texts::text("about.no_audio").to_string(),
            |a| {
                let buffer = a.observed_buffer_frames().or(a.buffer_size_frames);
                let buffer = buffer.map_or("?".to_string(), |frames| frames.to_string());
                // Only our own names for a backend: another one might carry a device's.
                let known = crate::settings::BackendSetting::for_backend_name(&a.backend_name());
                let backend = known.map_or(texts::text("about.other_backend"), |s| s.label());
                texts::fill(
                    "about.audio",
                    &[
                        ("backend", &backend),
                        ("rate", &a.sample_rate),
                        ("buffer", &buffer),
                    ],
                )
            },
        );
        let crash = self.dialogs.last_crash.as_deref();
        let crash = crash.unwrap_or_else(|| texts::text("about.no_crash"));
        texts::fill(
            "about.details",
            &[
                ("version", &version()),
                ("system", &platform::os::system_name()),
                ("display", &platform::os::display_name()),
                ("audio", &audio),
                ("scale", &crate::settings::load_ui_scale()),
                ("plugins", &self.available_plugins.len()),
                ("crash", &crash),
            ],
        )
    }

    /// The start's crash line, pinned so a later notice does not take its place; with a crash
    /// that could be read it offers the report.
    pub(crate) fn show_crash_notice(&mut self, crashed: String) {
        if !crashed.is_empty() {
            let report = self.dialogs.last_crash.as_ref();
            let report = report.map(|_| StatusAction::Report);
            self.status.pin("crash", Severity::Warn, crashed, report);
        }
    }

    pub(crate) fn open_about(&mut self) {
        self.dialogs.about = Some(self.about_details());
    }

    pub(crate) fn draw_about(&mut self, ctx: &egui::Context) {
        let Some(details) = self.dialogs.about.clone() else {
            return;
        };
        match draw(ctx, &details) {
            None => {}
            Some(AboutAction::Close) => self.dialogs.about = None,
            Some(AboutAction::Site) => self.open_link(ctx, SITE),
            Some(AboutAction::Source) => self.open_link(ctx, PROJECT),
            Some(AboutAction::Licences) if Path::new(LICENCE_DIR).is_dir() => {
                if let Err(e) = crate::web_catalog::tools::show_folder(Path::new(LICENCE_DIR)) {
                    self.status.error(e.to_string());
                }
            }
            Some(AboutAction::Licences) => self.open_link(ctx, PROJECT),
            Some(AboutAction::Report) => self.open_link(ctx, &report_url(&details)),
            Some(AboutAction::Copy) => ctx.copy_text(details),
        }
    }

    fn open_link(&mut self, ctx: &egui::Context, url: &str) {
        if let Err(e) = open_url(ctx, url) {
            self.status.error(e);
        }
    }
}

#[cfg(test)]
mod tests;
