//! The Online libraries' window: a wrapper viewport like a plugin editor's (the same bar,
//! tab strip and docking, `effects_ui`), one tab per service plus Settings, Back and Forward
//! beside the tabs, then Reload and "Download to:". The page itself is the web child's GtkPlug,
//! docked exactly as a native plugin GUI is; this side only draws the bar, the status line
//! under the page (where downloads go, the running download's progress) and the Settings tab.
//! Plan: `plans/20261029.OnlineLibraries.md`, sections 7.2 and 9.

use std::sync::{Arc, Mutex};

use super::effects_ui::{
    draw_native_gui_or_fallback, plugin_wrapper_builder, wrapper_bar_panel, wrapper_bar_strip,
    PluginGuiAccess, WRAPPER_BAR_GAP,
};
use super::file_browser::{open_folder_entry, register_heading, selectable_row};
use super::widgets::{
    back_forward_pair, checkbox_ui, flat_field, pill_button, pill_button_enabled, pill_toggle,
    widget_state_scope_why, MenuUntilClosedExt, WidgetState,
};
use super::wrapper_overlay::{hover_text, BarLayer};
use crate::app_online_libraries::{check_libs, tilde, OnlineLibraries};
use crate::editor_window::EditorWindow;
use crate::lock::LockIgnorePoison;
use crate::online_libraries::child;
use crate::online_libraries::protocol::Command;
use crate::online_libraries::recipe::{self, Offers, OnlineLibrarySettings, Recipe, UserLibrary};
use crate::texts;

/// The window's first size in points, page area only: about 4:3 (Bram, 2026-10-30, after
/// seeing Splice's browser at 1800 x 1000: "more square, less wide"), freely resizable.
pub(crate) const ONLINE_WINDOW_DEFAULT_WIDTH: f32 = 1600.0;
pub(crate) const ONLINE_WINDOW_DEFAULT_HEIGHT: f32 = 1250.0;

/// The window's title, by which Windows finds it for docking.
const WINDOW_TITLE: &str = "Online libraries";

/// The tab label of the Settings view.
const SETTINGS_TAB: &str = "Settings";

/// The status line under the page: the main window's Status bar height.
const STATUS_LINE_HEIGHT: f32 = 22.0;
/// Inner space at the line's ends.
const STATUS_LINE_PAD: f32 = 8.0;

/// What the window's status line shows (Bram, 2026-10-30: the feedback on a download belongs
/// in the window it starts from; 2026-10-31: the whole line is the animation).
#[derive(Debug, PartialEq)]
pub(crate) struct StatusLine {
    /// Where the next download goes: "Download to: Library".
    pub destination: String,
    /// The destination's folder, for the hover.
    pub destination_hover: String,
    /// One row per running download, oldest first: where it goes ("Download to: Project"),
    /// "name · size" and how full the bar is, `None` while the size is unknown (the bar
    /// sweeps).
    pub rows: Vec<(String, String, Option<f32>)>,
    /// Shown while nothing runs: the last line about a download.
    pub last: Option<String>,
}

pub(crate) fn status_line(online: &OnlineLibraries) -> StatusLine {
    let (destination, destination_hover) = if online.to_project {
        (
            destination_label(true).to_string(),
            tilde(&online.project_staging),
        )
    } else {
        let today = crate::online_libraries::downloads::today();
        (
            destination_label(false).to_string(),
            tilde(&online.folder(online.tab).join(today)),
        )
    };
    let rows = online
        .transfers
        .iter()
        .map(|t| {
            let mut text = t.name.clone();
            if let Some(size) = t.size_text() {
                text = format!("{text} · {size}");
            }
            (
                destination_label(t.to_project).to_string(),
                text,
                t.fraction(),
            )
        })
        .collect();
    StatusLine {
        destination,
        destination_hover,
        rows,
        last: online.last_line.clone(),
    }
}

/// A row's destination text: where its download goes.
fn destination_label(to_project: bool) -> &'static str {
    if to_project {
        "Download to: Project"
    } else {
        "Download to: Library"
    }
}

/// The status line's height: one row per running download, at least one.
fn status_line_height(rows: usize) -> f32 {
    rows.max(1) as f32 * STATUS_LINE_HEIGHT
}

/// The status line over the panel's whole rect, one row per download, oldest at the top.
/// While a download shows, the DAW accent fills its row (in proportion, or sweeping while the
/// size is unknown) with white text on top, each row naming where its own download goes (the
/// toggle may change between downloads). With no download: the next destination at the left
/// and the last download line at the right.
fn draw_status_line(ui: &mut egui::Ui, line: &StatusLine) {
    let rect = ui.max_rect();
    let (_, response) = ui.allocate_exact_size(rect.size(), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, ui.visuals().panel_fill);
    let count = line.rows.len();
    for index in 0..count.max(1) {
        let top = rect.bottom() - (count.max(1) - index) as f32 * STATUS_LINE_HEIGHT;
        let row_rect = egui::Rect::from_min_size(
            egui::pos2(rect.left(), top),
            egui::vec2(rect.width(), STATUS_LINE_HEIGHT),
        );
        let download = line.rows.get(index);
        let (destination, right) = match download {
            Some((to, text, _)) => (to.as_str(), Some(text)),
            None => (line.destination.as_str(), line.last.as_ref()),
        };
        draw_row(
            ui,
            row_rect,
            Some(destination),
            download.map(|r| r.2),
            right,
        );
    }
    if count > 0 {
        ui.ctx().request_repaint_after(SWEEP_FRAME);
        // The root pass expires a transfer that arrived; it must run while one shows.
        ui.ctx()
            .request_repaint_after_for(SWEEP_FRAME, egui::ViewportId::ROOT);
    }
    response.on_hover_text(&line.destination_hover);
}

/// One row: the accent bar when it carries a download (`Some(fraction)`, `None` inside it
/// sweeping), the destination at the left when given, `right` at the right.
fn draw_row(
    ui: &egui::Ui,
    rect: egui::Rect,
    destination: Option<&str>,
    download: Option<Option<f32>>,
    right: Option<&String>,
) {
    let painter = ui.painter();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let color = if download.is_some() {
        egui::Color32::WHITE
    } else {
        crate::theme::plain_text_color()
    };
    if let Some(fraction) = download {
        let accent = crate::theme::palette().daw_accent;
        let (from, to) = match fraction {
            Some(f) => (0.0, rect.width() * f),
            None => sweep_span(ui.input(|i| i.time), rect.width()),
        };
        if to > from {
            let bar = egui::Rect::from_x_y_ranges(
                (rect.left() + from)..=(rect.left() + to),
                rect.y_range(),
            );
            painter.rect_filled(bar, 0.0, accent);
        }
    }
    let left_end = match destination {
        Some(text) => painter
            .text(
                rect.left_center() + egui::vec2(STATUS_LINE_PAD, 0.0),
                egui::Align2::LEFT_CENTER,
                text,
                font.clone(),
                color,
            )
            .right(),
        None => rect.left(),
    };
    if let Some(text) = right {
        let room = (rect.right() - STATUS_LINE_PAD - left_end - STATUS_LINE_PAD).max(0.0);
        let mut job = egui::text::LayoutJob::simple_singleline(text.clone(), font, color);
        job.wrap.max_width = room;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = painter.layout_job(job);
        let at = egui::pos2(
            rect.right() - STATUS_LINE_PAD - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        );
        painter.galley(at, galley, color);
    }
}

/// One sweep of the unknown-size download bar, left to right, and its redraw interval
/// (about 30 frames a second).
const SWEEP_SECS: f64 = 1.2;
const SWEEP_FRAME: std::time::Duration = std::time::Duration::from_millis(33);
/// The sweeping block's share of the bar's width.
const SWEEP_SHARE: f32 = 0.3;

/// The sweeping block's span in a bar `width` wide at `time` seconds, clipped to the bar: it
/// enters at the left edge and leaves at the right one, once per `SWEEP_SECS`.
pub(crate) fn sweep_span(time: f64, width: f32) -> (f32, f32) {
    let block = width * SWEEP_SHARE;
    let phase = (time / SWEEP_SECS).fract() as f32;
    let left = -block + phase * (width + block);
    (left.max(0.0), (left + block).min(width))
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
    online: &'a Mutex<OnlineLibraries>,
    ctx: egui::Context,
}

/// The window's viewport; a deferred one, so it repaints on its own schedule.
pub(crate) fn window_viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("online_libraries")
}

/// A repaint due at once, in one frame (a zero delay would draw two).
const AT_ONCE: std::time::Duration = std::time::Duration::from_nanos(1);

/// What the window's frame hands the root pass, which applies it (`SlimphonicApp::
/// apply_online_window_output`): the deferred closure has no `&mut SlimphonicApp`.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct OnlineWindowOutput {
    /// Where the window's outer rect starts, for `WindowPlacements::observe`.
    pub position: Option<egui::Pos2>,
    /// The window was asked to close (its X, or Escape).
    pub close: bool,
    /// Ctrl+Space reached the docked page's key grab.
    pub transport: bool,
}

/// The state the root pass and the window's closure share besides `OnlineLibraries`.
#[derive(Debug, Default)]
pub(crate) struct OnlineWindowIo {
    /// `SlimphonicApp::any_gui_destroyed_at`, written each root frame.
    pub destroyed_at: Option<f64>,
    pub out: OnlineWindowOutput,
}

impl PluginGuiAccess for WebGui<'_> {
    fn gui_supported(&self) -> bool {
        true
    }

    fn gui_create(&self, pixels_per_point: f32, _max: Option<(u32, u32)>) -> Option<(u32, u32)> {
        let mut online = self.online.lock_ignore_poison();
        if !online.has_child() {
            let ctx = self.ctx.clone();
            // The child's events are read by the root pass (`poll_online_libraries`), which
            // repaints the window if they changed it; the window itself also wakes, since
            // a repaint of the viewport on show is all a deferred setup would otherwise get.
            let wake = move || {
                ctx.request_repaint_after_for(AT_ONCE, egui::ViewportId::ROOT);
                ctx.request_repaint_after_for(AT_ONCE, window_viewport());
            };
            if let Err(e) = online.ensure_child(wake) {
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
        let online = self.online.lock_ignore_poison();
        online.send(Command::Embed { parent: x11_window });
        // A new child in a window that keeps its size: `gui_set_size` would never tell it.
        // LINUX-CHECK: resize the window, switch a library off in its Settings tab (the web view restarts), go back to a service tab: the page fills the window without another resize.
        if let Some((width, height)) = online.content_size {
            online.send(Command::Size([width, height]));
        }
        online.send(Command::Show(online.recipes[online.tab].id.clone()));
        true
    }

    fn gui_show(&self) {
        self.online.lock_ignore_poison().set_visible(true);
    }

    fn gui_hide(&self) {
        self.online.lock_ignore_poison().set_visible(false);
    }

    fn gui_set_size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        let mut online = self.online.lock_ignore_poison();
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
        !self.online.lock_ignore_poison().has_child()
    }

    fn gui_destroy(&self) {
        self.online.lock_ignore_poison().quit_child();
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
        clicks.back = hover_text(back, layer, texts::text("online.back")).clicked() && buttons.back;
        clicks.forward =
            hover_text(forward, layer, texts::text("online.forward")).clicked() && buttons.forward;
        ui.add_space(WRAPPER_BAR_GAP);
        clicks.reload = pill_button_enabled(ui, "Reload", buttons.reload).clicked();
        ui.add_space(WRAPPER_BAR_GAP);
        ui.label(egui::RichText::new("Download to:").color(crate::theme::plain_text_color()));
        let service = &online.recipes[online.tab].name;
        let library = hover_text(
            pill_toggle(ui, "Library", !online.to_project),
            layer,
            texts::fill("online.download_to_library", &[("service", service)]),
        );
        let project = hover_text(
            pill_toggle(ui, "Project", online.to_project),
            layer,
            texts::text("online.download_to_project"),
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
            let engine = online.engine.as_deref().unwrap_or("not started");
            ui.label(engine.to_string());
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
    /// time, this checks that the web engine is installed; without it the rows grey out.
    pub(crate) fn open_online_library(&mut self, site: &str) {
        let libs = self.online().libs_for_click(check_libs).clone();
        if let Err(why) = libs {
            self.status.warn(child::refusal(&why));
            return;
        }
        {
            let mut online = self.online();
            online.settings_tab = false;
            online.select(site);
        }
        self.open_editor(EditorWindow::OnlineLibraries);
    }

    /// The Samples tab's "Online libraries" section, above the user's libraries: one row
    /// per service, a tree row like a library folder's: the triangle or the name opens or
    /// closes it on the service's downloads, and the underlined link after the name
    /// (`service_row_header`) opens the window on that service. The files are ordinary
    /// sample rows (`draw_sample_folder_body`), listed nowhere else. Like a library's
    /// heading, the row is a keyboard item (`register_heading`).
    pub(crate) fn draw_online_libraries_section(
        &mut self,
        ui: &mut egui::Ui,
        order: &mut Vec<super::file_browser::NavRow<std::path::PathBuf>>,
        scroll_to_selection: bool,
    ) {
        let searching =
            super::file_browser::search_active(self.browser_filters.applied(self.left_tab));
        let unavailable = self.online().unavailable().map(str::to_string);
        let service_count = self.online().recipes.len();
        let mut open_site = None;
        egui::CollapsingHeader::new("Online libraries")
            .id_salt("online_libraries_section")
            .default_open(true)
            .open(searching.then_some(true))
            .show(ui, |ui| {
                for i in 0..service_count {
                    let (name, offers, folder) = {
                        let online = self.online();
                        let recipe = &online.recipes[i];
                        (recipe.name.clone(), recipe.offers, online.folder(i))
                    };
                    let id = ui.make_persistent_id(("online_library", i));
                    let mut state =
                        egui::collapsing_header::CollapsingState::load_with_default_open(
                            ui.ctx(),
                            id,
                            false,
                        );
                    let revealed = self.online().reveal == Some(i);
                    if revealed || searching {
                        state.set_open(true);
                        if revealed {
                            self.online().reveal = None;
                        }
                    }
                    let mut expanded = std::mem::take(&mut self.online().expanded[i]);
                    if !searching {
                        register_heading(ui, order, &folder, id, state.is_open());
                    }
                    let selected = self.browser_selection.sample.as_ref() == Some(&folder);
                    let active = self.browser_active;
                    let (_, header, _) = state
                        .show_header(ui, |ui| {
                            let mut parts = None;
                            selectable_row(ui, selected, active, |ui| {
                                let (name_row, open) =
                                    service_row_header(ui, &name, offers, unavailable.is_none());
                                parts = Some((name_row.clone(), open));
                                name_row
                            });
                            parts.expect("selectable_row runs its closure")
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
                    self.online().expanded[i] = expanded;
                    let hover = match &unavailable {
                        Some(why) if !cfg!(target_os = "linux") => why.clone(),
                        Some(why) => texts::fill(
                            "online.needs",
                            &[
                                ("library", &child::REQUIREMENT),
                                ("package", &child::REQUIREMENT_HINT),
                                ("why", why),
                            ],
                        ),
                        None => texts::fill("online.open", &[("name", &name)]),
                    };
                    let (name_row, open) = header.inner;
                    name_row.context_menu_until_closed(|ui| {
                        open_folder_entry(ui, &folder, &mut self.status);
                    });
                    let name_hover =
                        texts::fill("online.service_row", &[("folder", &tilde(&folder))]);
                    if name_row.on_hover_text(name_hover).clicked() {
                        self.browser_selection.sample = Some(folder.clone());
                        let mut state =
                            egui::collapsing_header::CollapsingState::load_with_default_open(
                                ui.ctx(),
                                id,
                                false,
                            );
                        state.toggle(ui);
                        state.store(ui.ctx());
                    }
                    // On Windows a click on a greyed row looks for the runtime again.
                    let can_ask = unavailable.is_none() || cfg!(windows);
                    if open.on_hover_text(hover).clicked() && can_ask {
                        open_site = Some(self.online().recipes[i].id.clone());
                    }
                }
                #[cfg(windows)]
                if let Some(why) = &unavailable {
                    use crate::online_libraries::win::{GET_RUNTIME, RUNTIME_URL};
                    ui.horizontal_wrapped(|ui| {
                        ui.label(why);
                        if ui.link(GET_RUNTIME).on_hover_text(RUNTIME_URL).clicked() {
                            super::file_browser::open_url(ui.ctx(), RUNTIME_URL).ok();
                        }
                    });
                }
            });
        if let Some(site) = open_site {
            self.open_online_library(&site);
        }
    }

    /// Applies what the window's last frames left (`OnlineWindowOutput`): the observed
    /// position, a Ctrl+Space from the docked page, a close request.
    pub(crate) fn apply_online_window_output(&mut self) {
        let out = std::mem::take(&mut self.online_io.lock_ignore_poison().out);
        self.window_placements
            .observe(EditorWindow::OnlineLibraries, out.position);
        if out.transport {
            self.toggle_playback_by_space();
        }
        if out.close {
            self.close_editor();
        }
    }

    /// The window, while open. A deferred viewport: it repaints on its own input, its
    /// child's events (`poll_online_libraries` and the child's waker ask for it) and,
    /// while the page is docked, a grabbed key (`EmbeddedPluginGui::set_wake_viewport`),
    /// not with every frame of the root window.
    pub(crate) fn draw_online_libraries_window(&mut self, ctx: &egui::Context) {
        self.apply_online_window_output();
        let (show, changed) = {
            let mut online = self.online();
            (online.show, std::mem::take(&mut online.window_changed))
        };
        if !show {
            return;
        }
        let viewport = window_viewport();
        if changed {
            ctx.request_repaint_after_for(AT_ONCE, viewport);
        }
        let key = EditorWindow::OnlineLibraries;
        let monitor = ctx.input(|i| i.viewport().monitor_size);
        let (w, h) = default_content_size(monitor, 1.0);
        let size = egui::vec2(w as f32, h as f32);
        let builder = plugin_wrapper_builder(viewport, WINDOW_TITLE)
            .with_inner_size(size)
            .with_resizable(true);
        let builder = self.window_placements.place(builder, key, viewport, size);
        self.online_io.lock_ignore_poison().destroyed_at = self.any_gui_destroyed_at;
        let online = Arc::clone(&self.online);
        let io = Arc::clone(&self.online_io);
        ctx.show_viewport_deferred(viewport, builder, move |ui, _class| {
            draw_window_frame(ui, &online, &io);
        });
    }
}

/// A service row's header beside its fold triangle: the name (truncated first, so the
/// link always shows), then the link in brackets, saying what the site `offers`,
/// underlined, a link, not a pill; inactive while the web view is unavailable. The name's
/// response, then the link's.
fn service_row_header(
    ui: &mut egui::Ui,
    name: &str,
    offers: Option<Offers>,
    can_open: bool,
) -> (egui::Response, egui::Response) {
    let words = texts::text(match offers {
        Some(Offers::Samples) => "online.download_samples",
        Some(Offers::Soundfonts) => "online.download_soundfonts",
        None => "online.open_link",
    });
    ui.spacing_mut().item_spacing.x = 0.0;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let suffix = ui
        .painter()
        .layout_no_wrap(format!(" ({words})"), font, egui::Color32::WHITE)
        .size()
        .x;
    let room = egui::vec2(
        (ui.available_width() - suffix).max(0.0),
        ui.spacing().interact_size.y,
    );
    let name_row = ui
        .allocate_ui_with_layout(
            room,
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| super::file_browser::truncating_label(ui, name, egui::Sense::click()),
        )
        .inner;
    ui.label(" (");
    let link = egui::RichText::new(words).underline();
    let link = if can_open { link } else { link.weak() };
    let open = ui.add(egui::Label::new(link).sense(egui::Sense::click()));
    let open = if can_open {
        open.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        open
    };
    ui.label(")");
    (name_row, open)
}

/// One frame of the window, in its own viewport pass.
fn draw_window_frame(
    ui: &mut egui::Ui,
    online_cell: &Arc<Mutex<OnlineLibraries>>,
    io: &Mutex<OnlineWindowIo>,
) {
    // Hidden after the root pass registered this viewport: a draw would dock the page again.
    if !online_cell.lock_ignore_poison().show {
        return;
    }
    let ctx = &ui.ctx().clone();
    let destroyed_at = io.lock_ignore_poison().destroyed_at;
    let mut out = OnlineWindowOutput {
        position: ctx.input(|i| i.viewport().outer_rect).map(|r| r.min),
        ..Default::default()
    };
    let mut clicks = BarClicks::default();
    // A docked page would cover egui's own tooltips under the bar.
    let layer = {
        let online = online_cell.lock_ignore_poison();
        BarLayer::for_wrapper(!online.settings_tab && online.embedded.is_some(), false)
    };
    wrapper_bar_panel(ctx, "online_libraries_bar").show_inside(ui, |ui| {
        clicks = draw_bar(ui, &online_cell.lock_ignore_poison(), layer);
    });
    apply_bar(&mut online_cell.lock_ignore_poison(), &clicks);
    // Before the page, so the page's area (and the docked view) ends above it.
    let status = status_line(&online_cell.lock_ignore_poison());
    egui::Panel::bottom("online_libraries_status")
        .exact_size(status_line_height(status.rows.len()))
        .frame(egui::Frame::new())
        .show_inside(ui, |ui| draw_status_line(ui, &status));
    egui::CentralPanel::default().show_inside(ui, |ui| {
        let (mut embedded, mut hidden_since, show_page) = {
            let mut online = online_cell.lock_ignore_poison();
            (
                online.embedded.take(),
                online.embedded_hidden_since,
                !online.settings_tab,
            )
        };
        let mut settings_edit = None;
        {
            let gui = WebGui {
                online: online_cell,
                ctx: ctx.clone(),
            };
            #[cfg(windows)]
            if embedded.as_ref().is_some_and(|gui| !gui.is_docked()) {
                crate::embedded_gui::remember_titled_window(window_viewport(), WINDOW_TITLE);
            }
            // A dock that gave up is only logged here: no Generic tab to turn to.
            draw_native_gui_or_fallback(
                ctx,
                ui,
                show_page,
                &gui,
                ctx.pixels_per_point(),
                &mut embedded,
                &mut hidden_since,
                destroyed_at,
                false, // route_drops: a dropped file:// would navigate the page
                "online_libraries",
                "Online libraries",
                |ui| {
                    settings_edit = draw_settings(ui, &mut online_cell.lock_ignore_poison());
                },
            );
        }
        #[cfg(windows)]
        {
            // A press egui sees is beside the page, never on it.
            if ctx.input(|i| i.pointer.any_pressed()) {
                crate::online_libraries::win::take_keyboard();
            }
            // This window then has the keyboard, and `route_keys` only the page's keys.
            out.transport |= ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Space));
        }
        // Space belongs to the page (a search box, a preview's play key); Ctrl+Space
        // stays the transport, as in a plugin wrapper.
        if let Some(gui) = embedded.as_mut() {
            gui.set_key_grab(crate::embedded_gui::KeyGrab {
                space: false,
                ctrl_space: true,
                letters: false,
            });
            // A grabbed key wakes this viewport, not only the root.
            gui.set_wake_viewport(window_viewport());
            out.transport |= gui.route_keys(|_| false).transport;
            // The page is active and focused while this window or the page holds
            // the keyboard (XEmbed: GTK and WebKit see an active, focused window).
            let active = ctx.input(|i| i.focused) || gui.has_input_focus();
            gui.xembed_set_active(active);
        }
        let mut online = online_cell.lock_ignore_poison();
        // A child that went away during the draw takes its companion with it.
        let has_child = online.has_child();
        online.embedded = embedded.filter(|_| has_child);
        online.embedded_hidden_since = hidden_since;
        if let Some(edit) = settings_edit {
            apply_settings_edit(&mut online, &edit);
        }
    });
    let escaped = crate::app_tracks::EditorEscape::report_if_pressed(ctx);
    out.close = ctx.input(|i| i.viewport().close_requested());
    let wake_root = out.close || out.transport || escaped;
    {
        // Unread output of an earlier frame stays: a close or a key must not be lost to a
        // frame that came before the root pass applied it.
        let mut io = io.lock_ignore_poison();
        io.out.position = out.position.or(io.out.position);
        io.out.close |= out.close;
        io.out.transport |= out.transport;
    }
    if wake_root {
        // The root pass applies the output and closes the editor on Escape.
        ctx.request_repaint_after_for(AT_ONCE, egui::ViewportId::ROOT);
    }
}

#[cfg(test)]
mod service_row_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn the_download_sweep_crosses_the_bar_left_to_right_and_starts_again() {
        let w = 160.0;
        let at = |t: f64| super::sweep_span(t, w);
        assert_eq!(at(0.0), (0.0, 0.0), "enters at the left edge");
        let (a, b) = at(0.3);
        let (c, d) = at(0.6);
        assert!(c > a && d > b, "moves right: {a}..{b} then {c}..{d}");
        assert!(at(1.19).0 > 140.0, "leaves at the right edge");
        assert_eq!(at(super::SWEEP_SECS), at(0.0), "and starts again");
        assert!((0..100).all(|i| {
            let (x, y) = at(i as f64 * 0.037);
            0.0 <= x && x <= y && y <= w
        }));
    }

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
        let online = Mutex::new(OnlineLibraries::with_folders(
            "/tmp/x".into(),
            "/tmp/y".into(),
        ));
        let ctx = egui::Context::default();
        let gui = WebGui {
            online: &online,
            ctx: ctx.clone(),
        };
        assert_eq!(gui.gui_set_size(1200, 900), Some((1200, 900)));
        assert_eq!(online.lock_ignore_poison().content_size, Some((1200, 900)));
    }

    #[test]
    fn a_new_web_view_in_a_window_of_the_same_size_hears_that_size() {
        let mut online = OnlineLibraries::with_folders("/tmp/x".into(), "/tmp/y".into());
        online.content_size = Some((1200, 900));
        let (link, commands, _events) = crate::app_online_libraries::Link::pair(|| {});
        online.attach(link, None);
        let first = online.recipes[0].id.clone();
        let online = Mutex::new(online);
        let gui = WebGui {
            online: &online,
            ctx: egui::Context::default(),
        };
        while commands.try_next().is_some() {}
        gui.gui_embed(7);
        gui.gui_set_size(1200, 900);
        let heard: Vec<Command> = std::iter::from_fn(|| commands.try_next()).collect();
        let size = Command::Size([1200, 900]);
        assert_eq!(
            heard,
            [Command::Embed { parent: 7 }, size, Command::Show(first)]
        );
    }

    #[test]
    fn the_web_view_hears_once_per_change_whether_its_page_is_on_show() {
        let (link, commands, _events) = crate::app_online_libraries::Link::pair(|| {});
        let mut online = OnlineLibraries::with_folders("/tmp/x".into(), "/tmp/y".into());
        online.attach(link, None);
        let online = Mutex::new(online);
        let gui = WebGui {
            online: &online,
            ctx: egui::Context::default(),
        };
        while commands.try_next().is_some() {}
        let steps: [(&dyn Fn(), bool); 4] = [
            (&|| gui.gui_show(), true),
            (&|| gui.gui_hide(), false),
            (&|| gui.gui_show(), true),
            (&|| online.lock_ignore_poison().hide(0.0), false),
        ];
        for (step, visible) in steps {
            step();
            step();
            assert_eq!(commands.try_next(), Some(Command::Visible(visible)));
            assert_eq!(commands.try_next(), None);
        }
    }

    #[test]
    fn a_window_hidden_after_it_was_registered_draws_nothing() {
        let online = OnlineLibraries::with_folders("/tmp/x".into(), "/tmp/y".into());
        let online = Arc::new(Mutex::new(online));
        let ctx = crate::fonts::context();
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            draw_window_frame(ui, &online, &Mutex::default());
        });
        assert!(out.shapes.is_empty());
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
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                assert_eq!(draw_bar(ui, &online, BarLayer::Plain), BarClicks::default());
            });
        });
    }

    fn transfer(
        name: &str,
        received: u64,
        total: Option<u64>,
    ) -> crate::app_online_libraries::Transfer {
        crate::app_online_libraries::Transfer {
            site: "splice".into(),
            name: name.into(),
            url: String::new(),
            received,
            total,
            started_at: 0.0,
            finished_at: None,
            to_project: false,
        }
    }

    /// The status line names where downloads go and, while one runs, its name and size;
    /// with nothing running it keeps the last download line.
    #[test]
    fn the_status_line_shows_the_destination_and_the_running_download() {
        let dir = std::env::temp_dir().join(format!("online_status_{}", std::process::id()));
        let mut online = OnlineLibraries::with_folders(dir.join("data"), dir.join("Online"));
        let line = status_line(&online);
        assert_eq!(line.destination, "Download to: Library");
        let service = online.recipes[online.tab].name.clone();
        assert!(line
            .destination_hover
            .replace('\\', "/")
            .contains(&format!("Online/{service}/")));
        assert_eq!((line.rows, line.last), (Vec::new(), None));
        online.to_project = true;
        assert_eq!(status_line(&online).destination, "Download to: Project");
        online
            .transfers
            .push(transfer("kick.wav", 400, Some(1_200_000)));
        online.transfers.push(transfer("snare.wav", 0, None));
        let rows = status_line(&online).rows;
        assert_eq!(rows.len(), 2, "one row per transfer, oldest first");
        assert_eq!(rows[0].1, "kick.wav · 1.2 MB");
        assert!(rows[0].2.unwrap() < 0.01);
        assert_eq!(rows[1].1, "snare.wav", "no size yet");
        assert_eq!(rows[1].2, None, "sweeps");
        online.transfers[1].received = 850_000;
        assert_eq!(
            (
                status_line(&online).rows[1].1.as_str(),
                status_line(&online).rows[1].2
            ),
            ("snare.wav · 850 KB", None),
            "the bytes so far while the total is unknown"
        );
        // Each row names its own download's destination, whatever the toggle says now.
        online.transfers[0].to_project = true;
        online.to_project = false;
        let rows = status_line(&online).rows;
        assert_eq!(rows[0].0, "Download to: Project");
        assert_eq!(rows[1].0, "Download to: Library");
        online.transfers.clear();
        online.last_line = Some("kick.wav is in Online libraries / X".into());
        assert_eq!(status_line(&online).last, online.last_line);
    }

    #[test]
    fn the_status_line_draws_idle_and_busy_without_panicking() {
        let mut online = OnlineLibraries::with_folders("/tmp/x".into(), "/tmp/y".into());
        let ctx = crate::fonts::context();
        let draw = |line: &StatusLine| {
            let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                egui::Panel::bottom("s")
                    .exact_size(STATUS_LINE_HEIGHT)
                    .frame(egui::Frame::new())
                    .show_inside(ui, |ui| draw_status_line(ui, line));
            });
        };
        draw(&status_line(&online));
        online.transfers.push(transfer("a.wav", 5, Some(10)));
        draw(&status_line(&online));
        online.transfers[0].total = None;
        draw(&status_line(&online));
    }

    #[test]
    fn the_status_line_height_is_one_row_per_download_and_at_least_one() {
        assert_eq!(status_line_height(0), STATUS_LINE_HEIGHT);
        assert_eq!(status_line_height(1), STATUS_LINE_HEIGHT);
        assert_eq!(status_line_height(3), 3.0 * STATUS_LINE_HEIGHT);
    }

    #[test]
    fn two_downloads_draw_two_accent_rows_the_known_one_half_full() {
        let mut online = OnlineLibraries::with_folders("/tmp/x".into(), "/tmp/y".into());
        online.transfers.push(transfer("a.wav", 5, Some(10)));
        online.transfers.push(transfer("b.wav", 0, None));
        let line = status_line(&online);
        let ctx = crate::fonts::context();
        let mut screen = egui::Rect::NOTHING;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 100.0),
            )),
            ..Default::default()
        };
        let output = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::Panel::bottom("s")
                .exact_size(status_line_height(line.rows.len()))
                .frame(egui::Frame::new())
                .show_inside(ui, |ui| {
                    screen = ui.max_rect();
                    draw_status_line(ui, &line)
                });
        });
        let accent = crate::theme::palette().daw_accent;
        let mut fills: Vec<egui::Rect> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == accent => Some(r.rect),
                _ => None,
            })
            .collect();
        fills.sort_by(|a, b| a.top().total_cmp(&b.top()));
        assert_eq!(screen.height(), 2.0 * STATUS_LINE_HEIGHT);
        assert!(!fills.is_empty() && fills.len() <= 2, "{fills:?}");
        let first = fills[0];
        assert_eq!(first.top(), screen.top(), "oldest on the top row");
        assert_eq!(first.height(), STATUS_LINE_HEIGHT);
        assert!((first.width() - screen.width() * 0.5).abs() < 0.5);
        if let Some(second) = fills.get(1) {
            assert_eq!(second.top(), screen.top() + STATUS_LINE_HEIGHT);
        }
    }
}
