//! The Online libraries' window: a wrapper viewport like a plugin editor's (the same bar,
//! tab strip and docking, `effects_ui`), one tab per service plus Info, Back and Forward
//! beside the tabs, then Reload and Compact. The page itself is the web child's GtkPlug,
//! docked exactly as a native plugin GUI is; this side only draws the bar and the Info tab.
//! Plan: `plans/20261029.OnlineLibraries.md`, sections 7.2 and 9.

use std::cell::RefCell;

use super::effects_ui::{
    draw_native_gui_or_fallback, plugin_wrapper_builder, wrapper_bar_panel, wrapper_bar_strip,
    PluginGuiAccess, WRAPPER_BAR_GAP,
};
use super::widgets::{back_forward_pair, pill_button_enabled, pill_toggle};
use super::wrapper_overlay::{hover_text, BarLayer};
use crate::app_online_libraries::{tilde, OnlineLibraries};
use crate::editor_window::EditorWindow;
use crate::online_libraries::protocol::Command;

/// The window's first size in points, page area only: about 4:3 (Bram, 2026-10-30, after
/// seeing Splice's browser at 1800 x 1000: "more square, less wide"), freely resizable.
pub(crate) const ONLINE_WINDOW_DEFAULT_WIDTH: f32 = 1600.0;
pub(crate) const ONLINE_WINDOW_DEFAULT_HEIGHT: f32 = 1250.0;

/// The tab label of the Info view.
const INFO_TAB: &str = "Info";

/// The default page area in physical pixels on a monitor `monitor` points wide: the full
/// default width unless the monitor is narrower (then its width), the height within 90 %.
pub(crate) fn default_content_size(monitor: Option<egui::Vec2>, ppp: f32) -> (u32, u32) {
    let (mut w, mut h) = (ONLINE_WINDOW_DEFAULT_WIDTH, ONLINE_WINDOW_DEFAULT_HEIGHT);
    if let Some(monitor) = monitor {
        w = w.min(monitor.x);
        h = h.min(monitor.y * 0.9);
    }
    ((w * ppp).round() as u32, (h * ppp).round() as u32)
}

/// The web child seen as a native GUI, so the plugin wrappers' docking drives it.
struct WebGui<'a> {
    online: RefCell<&'a mut OnlineLibraries>,
    ctx: egui::Context,
}

impl PluginGuiAccess for WebGui<'_> {
    fn gui_supported(&self) -> bool {
        true
    }

    fn gui_create(&self, pixels_per_point: f32, _max: Option<(u32, u32)>) -> Option<(u32, u32)> {
        let mut online = self.online.borrow_mut();
        if !online.has_child() {
            let ctx = self.ctx.clone();
            if let Err(e) = online.ensure_child(move || ctx.request_repaint()) {
                online.stopped = Some(e);
                return None;
            }
        }
        let monitor = self.ctx.input(|i| i.viewport().monitor_size);
        Some(
            online
                .content_size
                .unwrap_or_else(|| default_content_size(monitor, pixels_per_point)),
        )
    }

    fn gui_embed(&self, x11_window: u64) -> bool {
        let online = self.online.borrow();
        online.send(Command::Embed(x11_window));
        online.send(Command::Show(online.recipes[online.tab].id.clone()));
        true
    }

    fn gui_show(&self) {}

    fn gui_hide(&self) {}

    fn gui_set_size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        let mut online = self.online.borrow_mut();
        if online.content_size != Some((width, height)) {
            online.content_size = Some((width, height));
            online.send(Command::Size([width, height]));
        }
        Some((width, height))
    }

    fn gui_set_focus(&self, _focused: bool) {}

    fn gui_pump(&self) -> Option<std::time::Duration> {
        None
    }

    fn gui_take_pending_resize(&self) -> Option<(u32, u32)> {
        None
    }

    fn gui_was_closed(&self) -> bool {
        !self.online.borrow().has_child()
    }

    fn gui_destroy(&self) {
        self.online.borrow_mut().quit_child();
    }

    fn gui_external_window(&self) -> bool {
        false
    }

    fn gui_set_external_window_visible(&self, _visible: bool, _title: &str, _ppp: f32) -> bool {
        false
    }

    fn gui_external_window_visible(&self) -> bool {
        false
    }
}

/// What the bar asked for this frame.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct BarClicks {
    pub tab: Option<usize>,
    pub back: bool,
    pub forward: bool,
    pub reload: bool,
    pub compact: Option<bool>,
    /// The "To:" toggle: downloads for the project (`true`) or the library.
    pub to_project: Option<bool>,
}

/// Which of the bar's buttons can act, from the page on show.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct BarButtons {
    pub back: bool,
    pub forward: bool,
    pub reload: bool,
    /// The Compact toggle's state; `None` hides it (no page).
    pub compact: Option<bool>,
}

pub(crate) fn bar_buttons(online: &OnlineLibraries) -> BarButtons {
    match (!online.info_tab)
        .then(|| online.pages[online.tab].as_ref())
        .flatten()
    {
        Some(page) => BarButtons {
            back: page.can_back,
            forward: page.can_forward,
            reload: true,
            compact: Some(page.compact),
        },
        None => BarButtons::default(),
    }
}

/// The bar: the service tabs and Info, Back and Forward beside them, then Reload and
/// Compact for the page on show.
pub(crate) fn draw_bar(ui: &mut egui::Ui, online: &OnlineLibraries, layer: BarLayer) -> BarClicks {
    let mut clicks = BarClicks::default();
    let mut labels: Vec<&str> = online.recipes.iter().map(|r| r.name.as_str()).collect();
    labels.push(INFO_TAB);
    let selected = if online.info_tab {
        labels.len() - 1
    } else {
        online.tab
    };
    let accent = ui.visuals().selection.bg_fill;
    let buttons = bar_buttons(online);
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        clicks.tab = wrapper_bar_strip(ui, &labels, selected, accent).clicked;
        ui.add_space(WRAPPER_BAR_GAP);
        let (back, forward) = back_forward_pair(ui, buttons.back, buttons.forward);
        clicks.back = hover_text(back, layer, "Back").clicked() && buttons.back;
        clicks.forward = hover_text(forward, layer, "Forward").clicked() && buttons.forward;
        ui.add_space(WRAPPER_BAR_GAP);
        clicks.reload = pill_button_enabled(ui, "Reload", buttons.reload).clicked();
        if let Some(on) = buttons.compact {
            let compact = pill_toggle(ui, "Compact", on);
            let compact = hover_text(
                compact,
                layer,
                "Only the sound browser: no site menus, banners or animations",
            );
            if compact.clicked() {
                clicks.compact = Some(!on);
            }
        }
        ui.add_space(WRAPPER_BAR_GAP);
        ui.label(egui::RichText::new("To:").color(crate::theme::plain_text_color()));
        let service = &online.recipes[online.tab].name;
        let project = hover_text(
            pill_toggle(ui, "Project", online.to_project),
            layer,
            "Downloads join this project's samples: rename them there, and saving files \
             them in the project's samples folder under that name",
        );
        let library = hover_text(
            pill_toggle(ui, "Library", !online.to_project),
            layer,
            format!("Downloads go to Online libraries / {service}, for any project"),
        );
        if project.clicked() && !online.to_project {
            clicks.to_project = Some(true);
        }
        if library.clicked() && online.to_project {
            clicks.to_project = Some(false);
        }
    });
    clicks
}

/// Applies the bar's clicks to the session and the child.
pub(crate) fn apply_bar(online: &mut OnlineLibraries, clicks: &BarClicks) {
    if let Some(tab) = clicks.tab {
        if tab == online.recipes.len() {
            online.info_tab = true;
        } else {
            online.info_tab = false;
            let site = online.recipes[tab].id.clone();
            online.select(&site);
        }
    }
    let site = online.recipes[online.tab].id.clone();
    if clicks.back {
        online.send(Command::Back);
    }
    if clicks.forward {
        online.send(Command::Forward);
    }
    if clicks.reload {
        online.send(Command::Reload);
    }
    if let Some(on) = clicks.compact {
        online.send(Command::Compact { site, on });
    }
    if let Some(on) = clicks.to_project {
        online.set_to_project(on);
    }
}

/// The Info tab: what the window runs on, where files go, and what the child said last.
fn draw_info(ui: &mut egui::Ui, online: &OnlineLibraries) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some(stopped) = &online.stopped {
                ui.colored_label(crate::theme::palette().status_error, stopped);
                ui.add_space(6.0);
            }
            let webkit = online.webkit.as_deref().unwrap_or("not started");
            ui.label(format!("WebKitGTK {webkit}"));
            ui.label("Sign in with an email address: Google refuses embedded browsers.");
            ui.add_space(6.0);
            ui.strong("Downloads go to");
            if online.to_project {
                ui.label(
                    "This project's samples (\"To: Project\"): rename them in the Samples \
                     tab's Project list; saving files them in the project's samples folder \
                     under that name.",
                );
                ui.label(format!(
                    "Until then they wait in {}.",
                    tilde(&online.project_staging)
                ));
                ui.label("Packs (zip, 7z, tar) unpack into the library folders below.");
            } else {
                ui.label("The library folders (\"To: Library\"), shown under Online libraries:");
            }
            for (i, recipe) in online.recipes.iter().enumerate() {
                ui.label(format!("{}: {}", recipe.name, tilde(&online.folder(i))));
            }
            ui.add_space(6.0);
            ui.strong("Web view messages");
            let lines = online.stderr_lines();
            if lines.is_empty() {
                ui.weak("none");
            }
            for line in lines {
                ui.monospace(line);
            }
        });
}

impl crate::SlimphonicApp {
    /// Opens the window on `site`'s tab (the one-editor rule: `open_editor`). The first
    /// time, this checks that WebKitGTK is installed; without it the rows grey out.
    pub(crate) fn open_online_library(&mut self, site: &str) {
        if let Err(why) = self.online.libs().clone() {
            self.status_message = Some(format!("Online libraries need WebKitGTK 4.1: {why}"));
            return;
        }
        self.online.info_tab = false;
        self.online.select(site);
        self.open_editor(EditorWindow::OnlineLibraries);
    }

    /// The Samples tab's "Online libraries" section, above the user's libraries: one row
    /// per service, drawn like a library folder. A click on the name opens the window on
    /// that service and opens the row on its downloads; the triangle only opens or closes
    /// the row (Bram's D2). The files are ordinary sample rows (`draw_sample_folder_body`).
    pub(crate) fn draw_online_libraries_section(
        &mut self,
        ui: &mut egui::Ui,
        order: &mut Vec<std::path::PathBuf>,
        scroll_to_selection: bool,
    ) {
        let searching = super::file_browser::search_active(self.browser_filters.get(self.left_tab));
        let unavailable = self.online.unavailable().map(str::to_string);
        let mut open_site = None;
        egui::CollapsingHeader::new("Online libraries")
            .id_salt("online_libraries_section")
            .default_open(true)
            .open(searching.then_some(true))
            .show(ui, |ui| {
                for i in 0..self.online.recipes.len() {
                    let name = self.online.recipes[i].name.clone();
                    let folder = self.online.folder(i);
                    let id = ui.make_persistent_id(("online_library", i));
                    let mut state =
                        egui::collapsing_header::CollapsingState::load_with_default_open(
                            ui.ctx(),
                            id,
                            false,
                        );
                    if self.online.reveal == Some(i) || searching {
                        state.set_open(true);
                        self.online.reveal = self.online.reveal.filter(|r| *r != i);
                    }
                    let text = match unavailable {
                        Some(_) => egui::RichText::new(&name).weak(),
                        None => egui::RichText::new(&name),
                    };
                    let mut expanded = std::mem::take(&mut self.online.expanded[i]);
                    let (_, header, _) = state
                        .show_header(ui, |ui| {
                            ui.add(egui::Label::new(text).sense(egui::Sense::click()))
                        })
                        .body(|ui| {
                            if folder.is_dir() {
                                self.draw_sample_folder_body(
                                    ui,
                                    &folder,
                                    &mut expanded,
                                    order,
                                    scroll_to_selection,
                                );
                            } else {
                                ui.weak("No downloads yet");
                            }
                        });
                    self.online.expanded[i] = expanded;
                    let hover = match &unavailable {
                        Some(why) => {
                            format!("Needs WebKitGTK 4.1 (Ubuntu: libwebkit2gtk-4.1-0)\n{why}")
                        }
                        None => format!(
                            "Open {name} in the Online libraries window\nDownloads: {}",
                            tilde(&folder)
                        ),
                    };
                    if header.inner.on_hover_text(hover).clicked() && unavailable.is_none() {
                        let mut state =
                            egui::collapsing_header::CollapsingState::load_with_default_open(
                                ui.ctx(),
                                id,
                                false,
                            );
                        state.set_open(true);
                        state.store(ui.ctx());
                        open_site = Some(self.online.recipes[i].id.clone());
                    }
                }
            });
        if let Some(site) = open_site {
            self.open_online_library(&site);
        }
    }

    /// The window, while open.
    pub(crate) fn draw_online_libraries_window(&mut self, ctx: &egui::Context) {
        if !self.online.show {
            return;
        }
        let viewport = egui::ViewportId::from_hash_of("online_libraries");
        let key = EditorWindow::OnlineLibraries;
        let monitor = ctx.input(|i| i.viewport().monitor_size);
        let (w, h) = default_content_size(monitor, 1.0);
        let size = egui::vec2(w as f32, h as f32);
        let builder = plugin_wrapper_builder(viewport, "Online libraries")
            .with_inner_size(size)
            .with_resizable(true);
        let builder = self.window_placements.place(builder, key, viewport, size);
        let destroyed_at = self.any_gui_destroyed_at;
        let placements = &mut self.window_placements;
        let online = &mut self.online;
        let mut close = false;
        ctx.show_viewport_immediate(viewport, builder, |ctx, _class| {
            placements.observe(key, ctx.input(|i| i.viewport().outer_rect).map(|r| r.min));
            let mut clicks = BarClicks::default();
            // A docked page would cover egui's own tooltips under the bar.
            let docked = !online.info_tab && online.embedded.is_some();
            let layer = BarLayer::for_wrapper(docked, false);
            wrapper_bar_panel(ctx, "online_libraries_bar").show(ctx, |ui| {
                clicks = draw_bar(ui, online, layer);
            });
            apply_bar(online, &clicks);
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut embedded = online.embedded.take();
                let mut hidden_since = online.embedded_hidden_since;
                let show_page = !online.info_tab;
                {
                    let gui = WebGui {
                        online: RefCell::new(&mut *online),
                        ctx: ctx.clone(),
                    };
                    draw_native_gui_or_fallback(
                        ctx,
                        ui,
                        show_page,
                        &gui,
                        ctx.pixels_per_point(),
                        &mut embedded,
                        &mut hidden_since,
                        destroyed_at,
                        "online_libraries",
                        "Online libraries",
                        |ui| draw_info(ui, &gui.online.borrow()),
                    );
                }
                // A child that went away during the draw takes its companion with it.
                online.embedded = embedded.filter(|_| online.has_child());
                online.embedded_hidden_since = hidden_since;
            });
            crate::app_tracks::EditorEscape::report_if_pressed(ctx);
            close = ctx.input(|i| i.viewport().close_requested());
        });
        if close {
            self.close_editor();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_size_is_about_four_by_three_within_the_monitor() {
        let at = |w: f32, h: f32| default_content_size(Some(egui::vec2(w, h)), 1.0);
        assert_eq!(at(2560.0, 1600.0), (1600, 1250));
        assert_eq!(at(1920.0, 1080.0), (1600, 972));
        assert_eq!(at(1366.0, 768.0), (1366, 691));
        assert_eq!(default_content_size(None, 2.0), (3200, 2500));
    }

    #[test]
    fn a_size_the_user_gave_is_kept_for_the_next_open() {
        let mut online = OnlineLibraries::with_folders("/tmp/x".into(), "/tmp/y".into());
        let ctx = egui::Context::default();
        {
            let gui = WebGui {
                online: RefCell::new(&mut online),
                ctx: ctx.clone(),
            };
            assert_eq!(gui.gui_set_size(1200, 900), Some((1200, 900)));
        }
        assert_eq!(online.content_size, Some((1200, 900)));
    }

    #[test]
    fn the_bar_sends_back_forward_reload_and_compact_for_the_tab_on_show() {
        let mut online = OnlineLibraries::with_folders("/tmp/x".into(), "/tmp/y".into());
        online.tab = 1;
        let clicks = BarClicks {
            back: true,
            compact: Some(true),
            ..Default::default()
        };
        // No child: nothing is sent, and nothing panics.
        apply_bar(&mut online, &clicks);
        let info = BarClicks {
            tab: Some(online.recipes.len()),
            ..Default::default()
        };
        apply_bar(&mut online, &info);
        assert!(online.info_tab);
        let splice = BarClicks {
            tab: Some(0),
            ..Default::default()
        };
        apply_bar(&mut online, &splice);
        assert!(!online.info_tab);
        assert_eq!(online.tab, 0);
    }

    #[test]
    fn back_and_forward_grey_out_from_the_page() {
        use crate::online_libraries::protocol::Page;
        let mut online = OnlineLibraries::with_folders("/tmp/x".into(), "/tmp/y".into());
        assert_eq!(bar_buttons(&online), BarButtons::default(), "no page yet");
        online.pages[0] = Some(Page {
            site: "splice".into(),
            url: "https://splice.com/sounds".into(),
            title: String::new(),
            signed_in: None,
            compact: true,
            can_back: true,
            can_forward: false,
        });
        assert_eq!(
            bar_buttons(&online),
            BarButtons {
                back: true,
                forward: false,
                reload: true,
                compact: Some(true),
            }
        );
        online.info_tab = true;
        assert_eq!(
            bar_buttons(&online),
            BarButtons::default(),
            "Info has no page"
        );
    }

    #[test]
    fn the_bar_draws_every_service_and_info() {
        let online = OnlineLibraries::with_folders("/tmp/x".into(), "/tmp/y".into());
        let ctx = crate::fonts::context();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert_eq!(draw_bar(ui, &online, BarLayer::Plain), BarClicks::default());
            });
        });
    }
}
