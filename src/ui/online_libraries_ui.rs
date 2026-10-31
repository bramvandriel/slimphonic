//! The Online libraries' window: a wrapper viewport like a plugin editor's (the same bar,
//! tab strip and docking, `effects_ui`), one tab per service plus Settings, Back and Forward
//! beside the tabs, then Reload and "Download to:". The page itself is the web child's GtkPlug,
//! docked exactly as a native plugin GUI is; this side only draws the bar, the status line
//! under the page (where downloads go, the running download's progress) and the Settings tab.
//! Plan: `plans/20261029.OnlineLibraries.md`, sections 7.2 and 9.

use std::cell::RefCell;

use super::effects_ui::{
    draw_native_gui_or_fallback, plugin_wrapper_builder, wrapper_bar_panel, wrapper_bar_strip,
    PluginGuiAccess, WRAPPER_BAR_GAP,
};
use super::widgets::{
    back_forward_pair, checkbox_ui, flat_field, pill_button, pill_button_enabled, pill_toggle,
    widget_state_scope_why, WidgetState,
};
use super::wrapper_overlay::{hover_text, BarLayer};
use crate::app_online_libraries::{tilde, OnlineLibraries};
use crate::editor_window::EditorWindow;
use crate::online_libraries::protocol::Command;
use crate::online_libraries::recipe::{self, OnlineLibrarySettings, Recipe, UserLibrary};

/// The window's first size in points, page area only: about 4:3 (Bram, 2026-10-30, after
/// seeing Splice's browser at 1800 x 1000: "more square, less wide"), freely resizable.
pub(crate) const ONLINE_WINDOW_DEFAULT_WIDTH: f32 = 1600.0;
pub(crate) const ONLINE_WINDOW_DEFAULT_HEIGHT: f32 = 1250.0;

/// The tab label of the Settings view.
const SETTINGS_TAB: &str = "Settings";

/// The status line under the page: the main window's Status bar height.
const STATUS_LINE_HEIGHT: f32 = 22.0;
/// The status line's progress bar.
const STATUS_PROGRESS_WIDTH: f32 = 160.0;
const STATUS_PROGRESS_HEIGHT: f32 = 8.0;

/// What the window's status line shows (Bram, 2026-10-30: the feedback on a download belongs
/// in the window it starts from).
#[derive(Debug, PartialEq)]
pub(crate) struct StatusLine {
    /// Where the next download goes.
    pub destination: String,
    /// The running download: its name (with "+n more" when several run) and its fraction.
    pub progress: Option<(String, f32)>,
    /// Shown while nothing runs: the last line about a download.
    pub last: Option<String>,
}

pub(crate) fn status_line(online: &OnlineLibraries) -> StatusLine {
    let destination = if online.to_project {
        "Download to: Project (joins this project's samples)".to_string()
    } else {
        let today = crate::online_libraries::downloads::today();
        format!(
            "Download to: Library, {}",
            tilde(&online.folder(online.tab).join(today))
        )
    };
    let progress = online.transfers.first().map(|t| {
        let name = match online.transfers.len() - 1 {
            0 => t.name.clone(),
            more => format!("{} (+{more} more)", t.name),
        };
        (name, f32::from(t.percent) / 100.0)
    });
    StatusLine {
        destination,
        progress,
        last: online.last_line.clone(),
    }
}

/// The status line: the destination at the left, the download at the right.
fn draw_status_line(ui: &mut egui::Ui, line: &StatusLine) {
    let text = |s: &str| egui::RichText::new(s).color(crate::theme::plain_text_color());
    ui.horizontal_centered(|ui| {
        ui.label(text(&line.destination));
        ui.with_layout(
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| match &line.progress {
                Some((name, fraction)) => {
                    ui.add(
                        egui::ProgressBar::new(*fraction)
                            .desired_width(STATUS_PROGRESS_WIDTH)
                            .desired_height(STATUS_PROGRESS_HEIGHT)
                            .fill(crate::theme::palette().daw_accent),
                    );
                    ui.label(text(&format!("{:.0} %", fraction * 100.0)));
                    ui.add(egui::Label::new(text(&format!("Downloading {name}"))).truncate());
                }
                None => {
                    if let Some(last) = &line.last {
                        ui.add(egui::Label::new(text(last)).truncate());
                    }
                }
            },
        );
    });
}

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
    /// The "Download to:" toggle: downloads for the project (`true`) or the library.
    pub to_project: Option<bool>,
}

/// Which of the bar's buttons can act, from the page on show.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct BarButtons {
    pub back: bool,
    pub forward: bool,
    pub reload: bool,
}

pub(crate) fn bar_buttons(online: &OnlineLibraries) -> BarButtons {
    match (!online.settings_tab)
        .then(|| online.pages[online.tab].as_ref())
        .flatten()
    {
        Some(page) => BarButtons {
            back: page.can_back,
            forward: page.can_forward,
            reload: true,
        },
        None => BarButtons::default(),
    }
}

/// The bar: the service tabs and Settings, Back and Forward beside them, then Reload for
/// the page on show and where downloads go. A signed-in page shows compact by itself.
fn draw_bar(ui: &mut egui::Ui, online: &OnlineLibraries, layer: BarLayer) -> BarClicks {
    let mut clicks = BarClicks::default();
    let mut labels: Vec<&str> = online.recipes.iter().map(|r| r.name.as_str()).collect();
    labels.push(SETTINGS_TAB);
    let selected = if online.settings_tab {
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
        ui.add_space(WRAPPER_BAR_GAP);
        ui.label(egui::RichText::new("Download to:").color(crate::theme::plain_text_color()));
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
            online.settings_tab = true;
        } else {
            online.settings_tab = false;
            let site = online.recipes[tab].id.clone();
            online.select(&site);
        }
    }
    if clicks.back {
        online.send(Command::Back);
    }
    if clicks.forward {
        online.send(Command::Forward);
    }
    if clicks.reload {
        online.send(Command::Reload);
    }
    if let Some(on) = clicks.to_project {
        online.set_to_project(on);
    }
}

/// What the Settings tab asked for this frame.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SettingsEdit {
    /// A library's checkbox: show it (Samples tab row and tab) or not.
    Show { id: String, on: bool },
    /// Remove a library the user added.
    Remove { name: String },
    /// Add the library in the "Add a library" fields.
    Add,
}

/// The settings `edit` leads to, from `online`'s current ones; `Err` says why not.
pub(crate) fn edited_settings(
    online: &OnlineLibraries,
    edit: &SettingsEdit,
) -> Result<OnlineLibrarySettings, String> {
    let mut settings = online.settings.clone();
    match edit {
        SettingsEdit::Show { id, on: true } => settings.hidden.retain(|h| h != id),
        SettingsEdit::Show { id, on: false } => {
            if online.recipes.len() <= 1 {
                return Err("One library always stays on, so this window stays reachable.".into());
            }
            settings.hidden.push(id.clone());
        }
        SettingsEdit::Remove { name } => {
            if online.recipes.len() <= 1 && online.recipes[0].name == *name {
                return Err("One library always stays on, so this window stays reachable.".into());
            }
            settings.added.retain(|l| l.name != *name);
            let id = Recipe::from_user(&UserLibrary {
                name: name.clone(),
                home: String::new(),
                login: None,
            })
            .id;
            settings.hidden.retain(|h| *h != id);
        }
        SettingsEdit::Add => {
            let form = &online.add_form;
            let login = form
                .login
                .as_deref()
                .map(str::trim)
                .filter(|l| !l.is_empty());
            let lib = UserLibrary {
                name: form.name.trim().to_string(),
                home: form.home.trim().to_string(),
                login: login.map(str::to_string),
            };
            lib.check(&recipe::every(&online.settings))?;
            settings.added.push(lib);
        }
    }
    Ok(settings)
}

/// The Settings tab: the libraries (on or off, their login and search pages, Remove for one
/// the user added), adding one, then what the window runs on and where files go.
fn draw_settings(ui: &mut egui::Ui, online: &mut OnlineLibraries) -> Option<SettingsEdit> {
    let mut edit = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some(stopped) = &online.stopped {
                ui.colored_label(crate::theme::palette().status_error, stopped);
                ui.add_space(6.0);
            }
            ui.strong("Libraries");
            ui.weak("A library that is off has no row in the Samples tab and no tab here.");
            let libraries = online.every_library();
            let on_count = libraries.iter().filter(|(_, on)| *on).count();
            egui::Grid::new("online_libraries_settings")
                .num_columns(4)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    for (recipe, on) in &libraries {
                        let last = *on && on_count == 1;
                        let mut checked = *on;
                        let toggled = widget_state_scope_why(
                            ui,
                            WidgetState::active_if(!last),
                            "One library always stays on, so this window stays reachable",
                            |ui| checkbox_ui(ui, &mut checked, &recipe.name).changed(),
                        );
                        if toggled {
                            edit = Some(SettingsEdit::Show {
                                id: recipe.id.clone(),
                                on: checked,
                            });
                        }
                        ui.label(format!(
                            "Login page: {}",
                            recipe
                                .login
                                .as_deref()
                                .unwrap_or("none (no account needed)")
                        ));
                        ui.label(format!("Search page: {}", recipe.home));
                        if recipe.user_added {
                            if pill_button(ui, "Remove").clicked() {
                                edit = Some(SettingsEdit::Remove {
                                    name: recipe.name.clone(),
                                });
                            }
                        } else {
                            ui.label("");
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(10.0);
            ui.strong("Add a library");
            ui.weak(
                "Any site with downloads: its name becomes the folder and the tab. Without \
                 a recipe it shows the full site, with no compact view.",
            );
            egui::Grid::new("online_libraries_add")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Name");
                    flat_field(ui, |ui| ui.text_edit_singleline(&mut online.add_form.name));
                    ui.end_row();
                    ui.label("Search page");
                    flat_field(ui, |ui| ui.text_edit_singleline(&mut online.add_form.home));
                    ui.end_row();
                    ui.label("Login page (optional)");
                    let login = online.add_form.login.get_or_insert_with(String::new);
                    flat_field(ui, |ui| ui.text_edit_singleline(login));
                    ui.end_row();
                });
            if pill_button(ui, "Add").clicked() {
                edit = Some(SettingsEdit::Add);
            }
            if let Some(why) = &online.add_error {
                ui.colored_label(crate::theme::palette().status_error, why);
            }
            ui.add_space(10.0);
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
    edit
}

/// Applies a Settings-tab edit: the new settings saved and taken, or the reason shown under
/// the Add button.
pub(crate) fn apply_settings_edit(online: &mut OnlineLibraries, edit: &SettingsEdit) {
    match edited_settings(online, edit).and_then(|s| online.change_settings(s)) {
        Ok(()) => {
            online.add_error = None;
            if *edit == SettingsEdit::Add {
                online.add_form = UserLibrary {
                    name: String::new(),
                    home: String::new(),
                    login: None,
                };
            }
        }
        Err(why) => online.add_error = Some(why),
    }
}

impl crate::SlimphonicApp {
    /// Opens the window on `site`'s tab (the one-editor rule: `open_editor`). The first
    /// time, this checks that WebKitGTK is installed; without it the rows grey out.
    pub(crate) fn open_online_library(&mut self, site: &str) {
        if let Err(why) = self.online.libs().clone() {
            self.status_message = Some(format!("Online libraries need WebKitGTK 4.1: {why}"));
            return;
        }
        self.online.settings_tab = false;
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
        let mut transport = false;
        ctx.show_viewport_immediate(viewport, builder, |ctx, _class| {
            placements.observe(key, ctx.input(|i| i.viewport().outer_rect).map(|r| r.min));
            let mut clicks = BarClicks::default();
            // A docked page would cover egui's own tooltips under the bar.
            let docked = !online.settings_tab && online.embedded.is_some();
            let layer = BarLayer::for_wrapper(docked, false);
            wrapper_bar_panel(ctx, "online_libraries_bar").show(ctx, |ui| {
                clicks = draw_bar(ui, online, layer);
            });
            apply_bar(online, &clicks);
            // Before the page, so the page's area (and the docked view) ends above it.
            let status = status_line(online);
            egui::TopBottomPanel::bottom("online_libraries_status")
                .exact_height(STATUS_LINE_HEIGHT)
                .show(ctx, |ui| draw_status_line(ui, &status));
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut embedded = online.embedded.take();
                let mut hidden_since = online.embedded_hidden_since;
                let show_page = !online.settings_tab;
                let mut settings_edit = None;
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
                        |ui| settings_edit = draw_settings(ui, &mut gui.online.borrow_mut()),
                    );
                }
                // Space belongs to the page (a search box, a preview's play key); Ctrl+Space
                // stays the transport, as in a plugin wrapper.
                if let Some(gui) = embedded.as_mut() {
                    gui.set_key_grab(crate::embedded_gui::KeyGrab {
                        space: false,
                        ctrl_space: true,
                        alphanumerics: false,
                    });
                    transport |= gui.route_keys(|_| false).transport;
                    // The page is active and focused while this window or the page holds
                    // the keyboard (XEmbed: GTK and WebKit see an active, focused window).
                    let active = ctx.input(|i| i.focused) || gui.has_input_focus();
                    gui.xembed_set_active(active);
                }
                // A child that went away during the draw takes its companion with it.
                online.embedded = embedded.filter(|_| online.has_child());
                online.embedded_hidden_since = hidden_since;
                if let Some(edit) = settings_edit {
                    apply_settings_edit(online, &edit);
                }
            });
            crate::app_tracks::EditorEscape::report_if_pressed(ctx);
            close = ctx.input(|i| i.viewport().close_requested());
        });
        if transport {
            self.toggle_playback_by_space();
        }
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
    fn the_bar_sends_back_forward_and_reload_for_the_tab_on_show() {
        let mut online = OnlineLibraries::with_folders("/tmp/x".into(), "/tmp/y".into());
        online.tab = 1;
        let clicks = BarClicks {
            back: true,
            ..Default::default()
        };
        // No child: nothing is sent, and nothing panics.
        apply_bar(&mut online, &clicks);
        let info = BarClicks {
            tab: Some(online.recipes.len()),
            ..Default::default()
        };
        apply_bar(&mut online, &info);
        assert!(online.settings_tab);
        let splice = BarClicks {
            tab: Some(0),
            ..Default::default()
        };
        apply_bar(&mut online, &splice);
        assert!(!online.settings_tab);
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
            }
        );
        online.settings_tab = true;
        assert_eq!(
            bar_buttons(&online),
            BarButtons::default(),
            "Settings has no page"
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

    /// The status line names where downloads go and, while one runs, its name and progress;
    /// with nothing running it keeps the last download line.
    #[test]
    fn the_status_line_shows_the_destination_and_the_running_download() {
        let dir = std::env::temp_dir().join(format!("online_status_{}", std::process::id()));
        let mut online = OnlineLibraries::with_folders(dir.join("data"), dir.join("Online"));
        online.to_project = true;
        let line = status_line(&online);
        assert!(line.destination.contains("Project"));
        assert_eq!((line.progress, line.last), (None, None));
        online.to_project = false;
        let service = online.recipes[online.tab].name.clone();
        assert!(status_line(&online)
            .destination
            .contains(&format!("Online/{service}/")));
        for name in ["kick.wav", "snare.wav"] {
            online
                .transfers
                .push(crate::app_online_libraries::Transfer {
                    site: online.recipes[0].id.clone(),
                    name: name.into(),
                    percent: 40,
                });
        }
        assert_eq!(
            status_line(&online).progress,
            Some(("kick.wav (+1 more)".into(), 0.4))
        );
        online.transfers.clear();
        online.last_line = Some("kick.wav is in Online libraries / X".into());
        assert_eq!(status_line(&online).last, online.last_line);
    }
}
