//! The Browser's Web tab: the plugin catalogue as rows, each with what its install is doing.
//! Reads the catalogue and `WebCatalog::status_of` and changes things only through
//! `WebCatalog`'s own mutators (`install`, `cancel`, `dismiss`) and `SlimphonicApp::
//! web_uninstall`; it never touches settings, JSON or the worker.
//!
//! `plans/20261009.WebPluginCatalog.md` section 2.6.

use super::file_browser::{begin_plugin_drag, open_url, selectable_row, LeftTab};
use super::list_click::list_click;
use crate::app_web_catalog::{draggable_plugins, EntryStatus, JobState};
use crate::theme;
use crate::ui::icons;
use crate::web_catalog::install::CONFIRM_BYTES;
use crate::web_catalog::manifest::{Entry, PluginKind};
use crate::SlimphonicApp;

/// The tab's own state; not persisted.
#[derive(Default)]
pub(crate) struct WebTabState {
    /// Off: only the editor's picks are listed.
    pub(crate) show_all: bool,
    pub(crate) selected_entry: Option<String>,
    /// An install waiting for the user's yes: the entry and its download size.
    pub(crate) pending_download: Option<(String, u64)>,
    /// The entry whose inspector window is open (one at a time).
    pub(crate) inspector: Option<String>,
    /// The Manage plugins dialog, while it is open.
    pub(crate) manager: Option<super::plugin_manager::PluginManager>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RowAction {
    Install,
    Update,
    Cancel,
    Uninstall,
    Dismiss,
    /// A quarantined entry: load it again (a second crash quarantines it again).
    Forget,
    /// The entry's install page (a link-only entry's one button).
    OpenLink,
    OpenHomepage,
}

impl RowAction {
    pub(super) fn label(self) -> &'static str {
        match self {
            RowAction::Install => "Install",
            RowAction::Update => "Update",
            RowAction::Cancel => "Cancel",
            RowAction::Uninstall => "Uninstall",
            RowAction::Dismiss => "Dismiss",
            RowAction::Forget => "Try again",
            RowAction::OpenLink => "Open download page",
            RowAction::OpenHomepage => "Open homepage",
        }
    }
}

/// The status a row shows: a finished job that failed or was cancelled outranks the derived
/// status (which only reports running jobs), until it is dismissed or retried.
pub(super) fn row_status<'a>(
    catalog: &'a crate::app_web_catalog::WebCatalog,
    id: &str,
) -> EntryStatus<'a> {
    match catalog.job_of(id).map(|j| &j.state) {
        Some(state @ (JobState::Failed(_) | JobState::Cancelled)) => EntryStatus::Busy(state),
        _ => catalog.status_of(id),
    }
}

/// The weak label at a row's right, and its hover text. The arrows and tick are the ones the
/// UI font has (`the_glyphs_exist_in_the_ui_font`); `↓ ↑ ✓` draw as boxes.
pub(crate) fn state_label(status: &EntryStatus) -> (String, Option<String>) {
    let plain = |s: &str| (s.to_string(), None);
    match status {
        EntryStatus::NotInstalled => plain("Not installed"),
        EntryStatus::Installed(record) => (format!("{} {}", icons::DONE, record.version), None),
        EntryStatus::UpdateAvailable { latest, .. } => {
            (format!("{} {latest} available", icons::UPDATE), None)
        }
        EntryStatus::InstalledBySystem(path) => (
            "system-installed".to_string(),
            Some(path.display().to_string()),
        ),
        EntryStatus::LinkOnly(_) => plain("link"),
        EntryStatus::InstalledByUser { path, version } => (
            match version {
                Some(v) => format!("{} {v}", icons::DONE),
                None => format!("{} installed", icons::DONE),
            },
            Some(format!("installed by you: {}", path.display())),
        ),
        EntryStatus::NeedsTool(tool) => (format!("needs {tool}"), None),
        EntryStatus::RestartToLoad(_) => plain("restart to load"),
        EntryStatus::Quarantined => (
            format!("{} crashed last time", icons::WARNING),
            Some(
                "Crashed while loading last time and was not loaded; right-click it to try again"
                    .to_string(),
            ),
        ),
        EntryStatus::Busy(job) => match job {
            JobState::Queued => plain("queued"),
            JobState::Downloading { bytes, total } if *total > 0 => (
                format!(
                    "{} {} %",
                    icons::DOWNLOAD,
                    (bytes.saturating_mul(100) / total).min(100)
                ),
                None,
            ),
            JobState::Downloading { .. } => {
                plain(&format!("{} {}", icons::DOWNLOAD, icons::ELLIPSIS))
            }
            JobState::Verifying => plain("verifying"),
            JobState::Extracting => plain("extracting"),
            JobState::Probing => plain("probing"),
            JobState::Placing => plain("placing"),
            JobState::Uninstalling => plain("removing"),
            JobState::Installed(record) => (format!("{} {}", icons::DONE, record.version), None),
            JobState::Failed(reason) => {
                (format!("{} failed", icons::WARNING), Some(reason.clone()))
            }
            JobState::Cancelled => plain("cancelled"),
        },
    }
}

/// What the context menu offers in this state, in menu order.
pub(crate) fn row_actions(status: &EntryStatus) -> Vec<RowAction> {
    use RowAction::*;
    let mut actions = match status {
        EntryStatus::NotInstalled => vec![Install],
        EntryStatus::Installed(_) | EntryStatus::RestartToLoad(_) => vec![Uninstall],
        EntryStatus::Quarantined => vec![Forget, Uninstall],
        EntryStatus::UpdateAvailable { .. } => vec![Update, Uninstall],
        EntryStatus::LinkOnly(_) => vec![OpenLink],
        EntryStatus::InstalledBySystem(_)
        | EntryStatus::InstalledByUser { .. }
        | EntryStatus::NeedsTool(_) => vec![],
        EntryStatus::Busy(job) => match job {
            JobState::Failed(_) | JobState::Cancelled => vec![Install, Dismiss],
            JobState::Uninstalling | JobState::Installed(_) => vec![],
            _ => vec![Cancel],
        },
    };
    actions.push(OpenHomepage);
    actions
}

/// What a double-click does; an installed entry's belongs to the inspector (C8).
pub(in crate::ui) fn double_click_action(status: &EntryStatus) -> Option<RowAction> {
    match status {
        EntryStatus::NotInstalled => Some(RowAction::Install),
        EntryStatus::UpdateAvailable { .. } => Some(RowAction::Update),
        EntryStatus::LinkOnly(_) => Some(RowAction::OpenLink),
        EntryStatus::Busy(job) if !matches!(job, JobState::Uninstalling) && job.is_active() => {
            Some(RowAction::Cancel)
        }
        _ => None,
    }
}

/// "1.1 GB" / "250 MB".
pub(crate) fn format_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let mb = bytes as f64 / MB;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{mb:.0} MB")
    }
}

/// The weak words after a name: a huge download, an alpha release.
pub(crate) fn name_suffix(entry: &Entry) -> String {
    let mut parts = Vec::new();
    if let Some(bytes) = entry.linux_install().and_then(|i| i.size_bytes) {
        if bytes >= CONFIRM_BYTES {
            parts.push(format_size(bytes));
        }
    }
    if entry.experimental {
        parts.push("alpha".to_string());
    }
    parts.join(" · ")
}

/// The entries to list, by name: every one with "Show all", else the editor's picks; a
/// non-empty `filter` keeps those whose name, vendor or description contains it.
pub(crate) fn listed<'a>(entries: &'a [Entry], filter: &str, show_all: bool) -> Vec<&'a Entry> {
    let needle = filter.trim().to_lowercase();
    let mut out: Vec<&Entry> = entries
        .iter()
        .filter(|e| show_all || e.score.editors_pick)
        .filter(|e| {
            needle.is_empty()
                || [&e.name, &e.vendor, &e.description]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&needle))
        })
        .collect();
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

const GROUPS: [(PluginKind, &str); 3] = [
    (PluginKind::Instrument, "Instruments"),
    (PluginKind::Effect, "Effects"),
    (PluginKind::Both, "Both"),
];

/// The heading of the closed-source group, after the open-source ones under "Show all".
pub(crate) const CLOSED_SOURCE_GROUP: &str = "Free (closed source)";
/// The badge on every closed-source row, in the picks too, and in the inspector.
pub(crate) const CLOSED_SOURCE_BADGE: &str = "closed source";

/// Which group heading a row is drawn under: every row by its kind while only the picks are
/// listed (a closed-source pick keeps its badge there), the closed-source rows in a group of
/// their own under "Show all".
pub(crate) fn group_of(kind: PluginKind, closed_source: bool, show_all: bool) -> &'static str {
    if closed_source && show_all {
        return CLOSED_SOURCE_GROUP;
    }
    GROUPS
        .iter()
        .find(|(k, _)| *k == kind)
        .map_or("Both", |(_, heading)| heading)
}

/// The group headings in drawing order.
fn headings() -> impl Iterator<Item = &'static str> {
    GROUPS
        .iter()
        .map(|(_, heading)| *heading)
        .chain([CLOSED_SOURCE_GROUP])
}

/// The badge's look: small weak text on a faint fill.
fn badge_format(ui: &egui::Ui) -> egui::TextFormat {
    egui::TextFormat {
        font_id: egui::TextStyle::Small.resolve(ui.style()),
        color: ui.visuals().weak_text_color(),
        background: ui.visuals().widgets.noninteractive.weak_bg_fill,
        valign: egui::Align::Center,
        ..Default::default()
    }
}

/// The closed-source badge as its own widget (the inspector's).
pub(crate) fn closed_source_badge(ui: &mut egui::Ui) {
    let mut job = egui::text::LayoutJob::default();
    job.append(&format!(" {CLOSED_SOURCE_BADGE} "), 0.0, badge_format(ui));
    ui.label(job);
}

/// Everything one row draws, owned so the catalogue is free again before anything changes.
pub(in crate::ui) struct Row {
    pub(in crate::ui) id: String,
    kind: PluginKind,
    name: String,
    suffix: String,
    closed_source: bool,
    label: String,
    hover: String,
    /// A link-only entry's button text, in place of the label.
    link_button: Option<String>,
    progress: Option<f32>,
    actions: Vec<RowAction>,
    on_double_click: Option<RowAction>,
    /// The scanned plugins an installed entry can be dragged onto a track as; the row drags
    /// the first.
    plugins: Vec<crate::AnyPluginInfo>,
    /// The Uninstall item's hover: which data folder it keeps the user's files in.
    uninstall_note: Option<String>,
}

/// The button of a link-only entry (a vendor download page), and its inner margin.
const LINK_BUTTON_LABEL: &str = "Download";
const LINK_BUTTON_PAD: f32 = 4.0;

pub(in crate::ui) fn build_row(app: &SlimphonicApp, entry: &Entry) -> Row {
    let status = row_status(&app.web_catalog, &entry.catalog_id);
    let (label, state_hover) = state_label(&status);
    let progress = download_fraction(&status);
    let link_button = match &status {
        // Short, so a Browser-pane row keeps room for the name; where it leads is on
        // the row's hover and in the inspector.
        EntryStatus::LinkOnly(_) => Some(LINK_BUTTON_LABEL.to_string()),
        _ => None,
    };
    Row {
        id: entry.catalog_id.clone(),
        kind: entry.kind,
        name: entry.name.clone(),
        suffix: name_suffix(entry),
        closed_source: entry.is_closed_source(),
        label,
        hover: state_hover
            .unwrap_or_else(|| format!("{} - {}\n{}", entry.name, entry.vendor, entry.description)),
        link_button,
        progress,
        actions: row_actions(&status),
        on_double_click: double_click_action(&status),
        plugins: draggable_plugins(entry, &status, &app.available_plugins),
        uninstall_note: app.web_catalog.uninstall_note(&entry.catalog_id),
    }
}

/// How far a running download is, when its size is known.
pub(super) fn download_fraction(status: &EntryStatus) -> Option<f32> {
    match status {
        EntryStatus::Busy(JobState::Downloading { bytes, total }) if *total > 0 => {
            Some((*bytes as f64 / *total as f64).clamp(0.0, 1.0) as f32)
        }
        _ => None,
    }
}

/// The thin accent bar under a row (and in the inspector) while a download runs.
pub(super) fn draw_download_bar(ui: &mut egui::Ui, fraction: f32) {
    ui.add(
        egui::ProgressBar::new(fraction)
            .desired_height(3.0)
            .fill(theme::palette().daw_accent),
    );
}

/// What a frame's clicks asked for; applied after the rows are drawn.
pub(in crate::ui) enum Intent {
    Select(String),
    Do(String, RowAction),
    Details(String),
}

/// One row: the name (truncated, with its weak suffix) and, right-aligned, the state label or
/// a link-only entry's button. Returns the row's response and whether the button was clicked.
fn draw_row(ui: &mut egui::Ui, row: &Row, selected: bool, active: bool) -> (egui::Response, bool) {
    let mut button_clicked = false;
    let response = selectable_row(ui, selected, active, |ui| {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let height = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), height),
            if row.plugins.is_empty() {
                egui::Sense::click()
            } else {
                egui::Sense::click_and_drag()
            },
        );
        let right_width = if let Some(text) = &row.link_button {
            // Narrow inner margins: the pill hugs its label.
            let label =
                ui.painter()
                    .layout_no_wrap(text.clone(), font.clone(), egui::Color32::WHITE);
            let size = egui::vec2(
                label.size().x + 2.0 * LINK_BUTTON_PAD,
                ui.spacing().interact_size.y,
            );
            let button = egui::Rect::from_center_size(
                egui::pos2(rect.right() - size.x / 2.0, rect.center().y),
                size,
            );
            button_clicked = ui
                .allocate_new_ui(egui::UiBuilder::new().max_rect(button), |ui| {
                    super::widgets::pill(
                        ui,
                        text,
                        Some(size.x),
                        false,
                        crate::theme::palette().daw_accent,
                        true,
                    )
                })
                .inner
                .clicked();
            button.width()
        } else {
            let weak = ui.visuals().weak_text_color();
            let galley = ui
                .painter()
                .layout_no_wrap(row.label.clone(), font.clone(), weak);
            let width = galley.size().x;
            let pos = egui::pos2(
                rect.right() - width,
                rect.center().y - galley.size().y / 2.0,
            );
            ui.painter().galley(pos, galley, weak);
            width
        };
        // The name gets what the right side leaves, and elides rather than overlaps.
        let mut job = egui::text::LayoutJob::default();
        job.append(
            &row.name,
            0.0,
            egui::TextFormat::simple(font.clone(), ui.visuals().text_color()),
        );
        if row.closed_source {
            job.append(&format!(" {CLOSED_SOURCE_BADGE} "), 6.0, badge_format(ui));
        }
        if !row.suffix.is_empty() {
            job.append(
                &row.suffix,
                6.0,
                egui::TextFormat::simple(font, ui.visuals().weak_text_color()),
            );
        }
        job.wrap = egui::text::TextWrapping::truncate_at_width(
            (rect.width() - right_width - 8.0).max(0.0),
        );
        let galley = ui.painter().layout_job(job);
        let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
        ui.painter().galley(pos, galley, ui.visuals().text_color());
        response
    });
    (response, button_clicked)
}

/// The Web tab: "Show all", then the rows under Instruments / Effects / Both, and under "Show
/// all" the closed-source ones under their own heading (`group_of`; flat while a filter is
/// typed), then the over-size confirmation when one is pending.
pub(super) fn draw_web_tab(ui: &mut egui::Ui, app: &mut SlimphonicApp) {
    // The tab's first open of the day checks for a newer signed catalogue, in the background.
    app.web_catalog.refresh_catalog_if_due();
    let filter = app.browser_filters.get(LeftTab::Web).to_string();
    let total = app.web_catalog.catalog.plugins.len();
    let picks = app
        .web_catalog
        .catalog
        .plugins
        .iter()
        .filter(|e| e.score.editors_pick)
        .count();
    ui.horizontal(|ui| {
        let show_all = crate::ui::widgets::pill_toggle(ui, "Show all", app.web_tab.show_all);
        if show_all.clicked() {
            app.web_tab.show_all = !app.web_tab.show_all;
        }
        show_all.on_hover_text("Off: only the editor's picks. On: every plugin in the catalogue.");
        ui.weak(if app.web_tab.show_all {
            format!("{total} plugins")
        } else {
            format!("{picks} of {total}: editor's picks")
        });
    });

    let rows: Vec<Row> = listed(
        &app.web_catalog.catalog.plugins,
        &filter,
        app.web_tab.show_all,
    )
    .into_iter()
    .map(|e| build_row(app, e))
    .collect();

    let active = app.browser_active;
    let mut intents: Vec<Intent> = Vec::new();
    let mut drag = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .id_salt("web_scroll")
        .show(ui, |ui| {
            if rows.is_empty() {
                ui.weak(if filter.is_empty() {
                    "Nothing in the catalogue."
                } else if app.web_tab.show_all {
                    "No matches."
                } else {
                    "No matches among the picks. Try Show all."
                });
            }
            let selected = &app.web_tab.selected_entry;
            let show_all = app.web_tab.show_all;
            if filter.is_empty() {
                for heading in headings() {
                    let mut group = rows
                        .iter()
                        .filter(|r| group_of(r.kind, r.closed_source, show_all) == heading)
                        .peekable();
                    if group.peek().is_none() {
                        continue;
                    }
                    ui.strong(heading);
                    for row in group {
                        draw_one(ui, row, selected, active, &mut intents, &mut drag);
                    }
                }
            } else {
                for row in &rows {
                    draw_one(ui, row, selected, active, &mut intents, &mut drag);
                }
            }
        });

    if drag.is_some() {
        app.dragging = drag;
    }
    for intent in intents {
        if let Some(id) = apply_intent(ui.ctx(), app, intent) {
            app.web_tab.selected_entry = Some(id);
        }
    }
    draw_download_confirm(ui.ctx(), app);
}

/// Carries out one click's intent; a selection is the caller's (each list keeps its own), so
/// it comes back as the entry's id.
pub(in crate::ui) fn apply_intent(
    ctx: &egui::Context,
    app: &mut SlimphonicApp,
    intent: Intent,
) -> Option<String> {
    match intent {
        Intent::Select(id) => return Some(id),
        Intent::Do(id, action) => apply(ctx, app, &id, action),
        Intent::Details(id) => app.web_tab.inspector = Some(id),
    }
    None
}

/// Enter on a selected row: what a double-click does, else the inspector.
pub(in crate::ui) fn activate_entry(ctx: &egui::Context, app: &mut SlimphonicApp, id: &str) {
    match double_click_action(&row_status(&app.web_catalog, id)) {
        Some(action) => apply(ctx, app, id, action),
        None => app.web_tab.inspector = Some(id.to_string()),
    }
}

/// Whether a catalogue entry still has something to do in the plugin tabs' "From web"
/// section: everything but installed-and-current (or installed by the system or the user),
/// which the plugin lists show under "Discovered".
pub(in crate::ui) fn has_work_left(status: &EntryStatus) -> bool {
    !matches!(
        status,
        EntryStatus::Installed(_)
            | EntryStatus::InstalledBySystem(_)
            | EntryStatus::InstalledByUser { .. }
    )
}

/// The rows of an Instruments (`instruments`) or Effects tab's "From web" section: the
/// entries of its kind or `Both` with work left that match `filter`, as (editor's picks,
/// all other).
pub(in crate::ui) fn from_web_rows(
    app: &SlimphonicApp,
    instruments: bool,
    filter: &str,
) -> (Vec<Row>, Vec<Row>) {
    let kind = if instruments {
        PluginKind::Instrument
    } else {
        PluginKind::Effect
    };
    let filter = if super::file_browser::search_active(filter) {
        filter
    } else {
        ""
    };
    let (mut picks, mut others) = (Vec::new(), Vec::new());
    for entry in listed(&app.web_catalog.catalog.plugins, filter, true) {
        if entry.kind != kind && entry.kind != PluginKind::Both {
            continue;
        }
        if !has_work_left(&row_status(&app.web_catalog, &entry.catalog_id)) {
            continue;
        }
        let row = build_row(app, entry);
        if entry.score.editors_pick {
            picks.push(row);
        } else {
            others.push(row);
        }
    }
    (picks, others)
}

pub(in crate::ui) fn draw_one(
    ui: &mut egui::Ui,
    row: &Row,
    selected: &Option<String>,
    active: bool,
    intents: &mut Vec<Intent>,
    drag: &mut Option<crate::DragPayload>,
) {
    let is_selected = selected.as_deref() == Some(row.id.as_str());
    let (response, button_clicked) = draw_row(ui, row, is_selected, active);
    let response = response.on_hover_text(&row.hover);
    if let Some(first) = row.plugins.first() {
        begin_plugin_drag(&response, first, drag);
    }
    if button_clicked {
        intents.push(Intent::Do(row.id.clone(), RowAction::OpenLink));
    } else {
        let click = list_click(ui, egui::Id::new(("web_row", &row.id)), &response);
        if click.is_double() {
            // Where a double-click has nothing to start (an installed entry), it opens
            // the inspector.
            intents.push(match row.on_double_click {
                Some(action) => Intent::Do(row.id.clone(), action),
                None => Intent::Details(row.id.clone()),
            });
        } else if click.is_single() {
            intents.push(Intent::Select(row.id.clone()));
        }
    }
    response.context_menu(|ui| {
        // not a pill: menu entry
        if ui.button("Details…").clicked() {
            intents.push(Intent::Details(row.id.clone()));
            ui.close_menu();
        }
        for action in &row.actions {
            // not a pill: menu entry
            let mut button = ui.button(action.label());
            if let (RowAction::Uninstall, Some(note)) = (action, &row.uninstall_note) {
                button = button.on_hover_text(note);
            }
            if button.clicked() {
                intents.push(Intent::Do(row.id.clone(), *action));
                ui.close_menu();
            }
        }
    });
    if let Some(fraction) = row.progress {
        draw_download_bar(ui, fraction);
    }
    if is_selected && has_plugin_chips(&row.plugins) {
        // Here and not in the inspector: that is its own OS window, and a drag started in
        // one never reaches the main window's drop handling.
        ui.horizontal_wrapped(|ui| {
            for plugin in &row.plugins {
                // Dragged out, so the pill also senses drags.
                let response = super::widgets::pill_button(ui, plugin.name())
                    .interact(egui::Sense::click_and_drag())
                    .on_hover_text("Drag onto a track");
                begin_plugin_drag(&response, plugin, drag);
            }
        });
    }
}

/// Only an entry with several plugins gets a chip per plugin; one plugin drags from its row.
fn has_plugin_chips(plugins: &[crate::AnyPluginInfo]) -> bool {
    plugins.len() > 1
}

pub(super) fn apply(ctx: &egui::Context, app: &mut SlimphonicApp, id: &str, action: RowAction) {
    let url_of = |app: &SlimphonicApp, homepage: bool| {
        let entry = app.web_catalog.catalog.entry(id)?;
        if homepage {
            Some(entry.homepage.clone())
        } else {
            entry.linux_install()?.link_url.clone()
        }
    };
    match action {
        RowAction::Install | RowAction::Update => {
            if let Some(bytes) = app.web_catalog.install(id) {
                app.web_tab.pending_download = Some((id.to_string(), bytes));
            }
        }
        RowAction::Cancel => app.web_catalog.cancel(id),
        RowAction::Uninstall => app.web_uninstall(id),
        RowAction::Dismiss => app.web_catalog.dismiss(id),
        RowAction::Forget => app.web_try_again(id),
        RowAction::OpenLink | RowAction::OpenHomepage => {
            if let Some(url) = url_of(app, action == RowAction::OpenHomepage) {
                if let Err(message) = open_url(ctx, &url) {
                    app.status_message = Some(message);
                }
            }
        }
    }
}

/// The pending download's question: the entry, the title and the message.
pub(super) fn download_question(app: &SlimphonicApp) -> Option<(String, String, String)> {
    let (id, bytes) = app.web_tab.pending_download.clone()?;
    let name = app
        .web_catalog
        .catalog
        .entry(&id)
        .map_or(id.clone(), |e| e.name.clone());
    let title = format!("Download {}?", format_size(bytes));
    let message = format!("Installing {name} downloads {}.", format_size(bytes));
    Some((id, title, message))
}

/// The buttons of the download question; the first downloads.
pub(super) const DOWNLOAD_BUTTONS: [&str; 2] = ["Download", "Cancel"];

/// Carries out the answer `button` to the download question about `id`.
pub(super) fn answer_download(app: &mut SlimphonicApp, id: &str, button: usize) {
    app.web_tab.pending_download = None;
    if button == 0 {
        app.web_catalog.install_confirmed(id);
    }
}

/// "Download 1.1 GB?" for an install past `CONFIRM_BYTES`. While the Manage plugins dialog is
/// open it asks in its own window instead.
pub(super) fn draw_download_confirm(ctx: &egui::Context, app: &mut SlimphonicApp) {
    if app.web_tab.manager.is_some() {
        return;
    }
    let Some((id, title, message)) = download_question(app) else {
        return;
    };
    if let Some(button) = super::confirm_modal(ctx, &title, &message, &DOWNLOAD_BUTTONS, 1) {
        answer_download(app, &id, button);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Record;
    use crate::web_catalog::tools::Tool;
    use std::path::PathBuf;

    fn record(version: &str) -> Record {
        Record {
            catalog_id: "x".into(),
            version: version.into(),
            files: Vec::new(),
            installed_at: 0,
            data_dirs: Vec::new(),
            data_files: None,
        }
    }

    #[test]
    fn every_state_has_its_label() {
        let r = record("1.3.4");
        let cases: Vec<(EntryStatus, String, Option<&str>)> = vec![
            (EntryStatus::NotInstalled, "Not installed".to_string(), None),
            (EntryStatus::Installed(&r), format!("{} 1.3.4", icons::DONE), None),
            (
                EntryStatus::UpdateAvailable {
                    installed: &r,
                    latest: "1.3.5",
                },
                format!("{} 1.3.5 available", icons::UPDATE),
                None,
            ),
            (
                EntryStatus::InstalledBySystem(PathBuf::from("/usr/lib/clap/x.clap")),
                "system-installed".to_string(),
                Some("/usr/lib/clap/x.clap"),
            ),
            (EntryStatus::LinkOnly("https://x"), "link".to_string(), None),
            (
                EntryStatus::InstalledByUser {
                    path: PathBuf::from("/home/me/.clap/Vital.clap"),
                    version: Some("1.5.5".into()),
                },
                format!("{} 1.5.5", icons::DONE),
                Some("installed by you: /home/me/.clap/Vital.clap"),
            ),
            (
                EntryStatus::InstalledByUser {
                    path: PathBuf::new(),
                    version: None,
                },
                format!("{} installed", icons::DONE),
                Some("installed by you: "),
            ),
            (EntryStatus::NeedsTool(Tool::SevenZ), "needs 7z".to_string(), None),
            (EntryStatus::RestartToLoad(&r), "restart to load".to_string(), None),
            (
                EntryStatus::Quarantined,
                format!("{} crashed last time", icons::WARNING),
                Some(
                    "Crashed while loading last time and was not loaded; right-click it to try again",
                ),
            ),
        ];
        for (status, label, hover) in cases {
            assert_eq!(
                state_label(&status),
                (label.clone(), hover.map(str::to_string)),
                "{status:?}"
            );
        }
    }

    #[test]
    fn every_job_state_has_its_label() {
        let down = |bytes, total| JobState::Downloading { bytes, total };
        let cases: Vec<(JobState, String, Option<&str>)> = vec![
            (JobState::Queued, "queued".to_string(), None),
            (down(43, 100), format!("{} 43 %", icons::DOWNLOAD), None),
            (down(500, 100), format!("{} 100 %", icons::DOWNLOAD), None),
            (
                down(5, 0),
                format!("{} {}", icons::DOWNLOAD, icons::ELLIPSIS),
                None,
            ),
            (JobState::Verifying, "verifying".to_string(), None),
            (JobState::Extracting, "extracting".to_string(), None),
            (JobState::Probing, "probing".to_string(), None),
            (JobState::Placing, "placing".to_string(), None),
            (JobState::Uninstalling, "removing".to_string(), None),
            (
                JobState::Installed(record("2.0")),
                format!("{} 2.0", icons::DONE),
                None,
            ),
            (
                JobState::Failed("disk full".into()),
                format!("{} failed", icons::WARNING),
                Some("disk full"),
            ),
            (JobState::Cancelled, "cancelled".to_string(), None),
        ];
        for (job, label, hover) in cases {
            assert_eq!(
                state_label(&EntryStatus::Busy(&job)),
                (label.clone(), hover.map(str::to_string)),
                "{job:?}"
            );
        }
    }

    #[test]
    fn row_actions_follow_the_state() {
        use RowAction::*;
        let r = record("1");
        let job = |j: &JobState| row_actions(&EntryStatus::Busy(j));
        let upd = EntryStatus::UpdateAvailable {
            installed: &r,
            latest: "2",
        };
        assert_eq!(
            row_actions(&EntryStatus::NotInstalled),
            [Install, OpenHomepage]
        );
        assert_eq!(
            row_actions(&EntryStatus::Installed(&r)),
            [Uninstall, OpenHomepage]
        );
        assert_eq!(row_actions(&upd), [Update, Uninstall, OpenHomepage]);
        assert_eq!(
            row_actions(&EntryStatus::RestartToLoad(&r)),
            [Uninstall, OpenHomepage]
        );
        assert_eq!(
            row_actions(&EntryStatus::Quarantined),
            [Forget, Uninstall, OpenHomepage]
        );
        assert_eq!(
            row_actions(&EntryStatus::LinkOnly("u")),
            [OpenLink, OpenHomepage]
        );
        assert_eq!(
            row_actions(&EntryStatus::InstalledBySystem(PathBuf::new())),
            [OpenHomepage]
        );
        assert_eq!(
            row_actions(&EntryStatus::InstalledByUser {
                path: PathBuf::new(),
                version: None
            }),
            [OpenHomepage]
        );
        assert_eq!(
            row_actions(&EntryStatus::NeedsTool(Tool::SevenZ)),
            [OpenHomepage]
        );
        for running in [
            JobState::Queued,
            JobState::Downloading { bytes: 1, total: 2 },
            JobState::Verifying,
            JobState::Extracting,
            JobState::Probing,
            JobState::Placing,
        ] {
            assert_eq!(job(&running), [Cancel, OpenHomepage], "{running:?}");
        }
        assert_eq!(job(&JobState::Uninstalling), [OpenHomepage]);
        assert_eq!(
            job(&JobState::Failed("x".into())),
            [Install, Dismiss, OpenHomepage]
        );
        assert_eq!(job(&JobState::Cancelled), [Install, Dismiss, OpenHomepage]);
    }

    #[test]
    fn a_double_click_installs_cancels_or_opens_the_link_and_leaves_installed_alone() {
        let r = record("1");
        let upd = EntryStatus::UpdateAvailable {
            installed: &r,
            latest: "2",
        };
        assert_eq!(
            double_click_action(&EntryStatus::NotInstalled),
            Some(RowAction::Install)
        );
        assert_eq!(double_click_action(&upd), Some(RowAction::Update));
        assert_eq!(
            double_click_action(&EntryStatus::LinkOnly("u")),
            Some(RowAction::OpenLink)
        );
        assert_eq!(
            double_click_action(&EntryStatus::Busy(&JobState::Probing)),
            Some(RowAction::Cancel)
        );
        assert_eq!(
            double_click_action(&EntryStatus::Busy(&JobState::Cancelled)),
            None
        );
        assert_eq!(double_click_action(&EntryStatus::Installed(&r)), None);
    }

    #[test]
    fn from_web_keeps_every_state_with_work_left_and_drops_the_installed_ones() {
        let r = record("1");
        let upd = EntryStatus::UpdateAvailable {
            installed: &r,
            latest: "2",
        };
        for (status, listed) in [
            (EntryStatus::NotInstalled, true),
            (EntryStatus::Busy(&JobState::Probing), true),
            (EntryStatus::Busy(&JobState::Failed("x".into())), true),
            (EntryStatus::Busy(&JobState::Cancelled), true),
            (upd, true),
            (EntryStatus::RestartToLoad(&r), true),
            (EntryStatus::Quarantined, true),
            (EntryStatus::LinkOnly("u"), true),
            (EntryStatus::NeedsTool(Tool::SevenZ), true),
            (EntryStatus::Installed(&r), false),
            (EntryStatus::InstalledBySystem(PathBuf::new()), false),
            (
                EntryStatus::InstalledByUser {
                    path: PathBuf::new(),
                    version: None,
                },
                false,
            ),
        ] {
            assert_eq!(has_work_left(&status), listed, "{status:?}");
        }
    }

    fn embedded() -> crate::web_catalog::manifest::Validated<crate::web_catalog::manifest::Catalog>
    {
        crate::web_catalog::manifest::Catalog::embedded(&mut Default::default())
    }

    #[test]
    fn sizes_and_suffixes() {
        assert_eq!(format_size(1181116006), "1.1 GB");
        assert_eq!(format_size(250 * 1024 * 1024), "250 MB");
        let mut entry = embedded().plugins[0].clone();
        entry.experimental = false;
        for i in entry.install.values_mut() {
            i.size_bytes = Some(1_000);
        }
        assert_eq!(name_suffix(&entry), "");
        entry.experimental = true;
        assert_eq!(name_suffix(&entry), "alpha");
        for i in entry.install.values_mut() {
            i.size_bytes = Some(1181116006);
        }
        assert_eq!(name_suffix(&entry), "1.1 GB · alpha");
    }

    #[test]
    fn picks_first_show_all_and_a_filter_that_matches_vendor_and_description() {
        // The shipped catalogue is all picks so far: make some entries plain.
        let mut plugins = embedded().plugins.clone();
        for e in plugins.iter_mut().step_by(2) {
            e.score.editors_pick = false;
        }
        let picks = plugins.iter().filter(|e| e.score.editors_pick).count();
        assert!(picks > 0 && picks < plugins.len(), "needs both kinds");
        assert_eq!(listed(&plugins, "", false).len(), picks);
        assert_eq!(listed(&plugins, "", true).len(), plugins.len());
        let sample = &plugins[0];
        let first_word = sample.description.split_whitespace().next().unwrap();
        for needle in [
            sample.name.to_uppercase(),
            sample.vendor.to_lowercase(),
            first_word.to_string(),
        ] {
            assert!(
                listed(&plugins, &needle, true)
                    .iter()
                    .any(|e| e.catalog_id == sample.catalog_id),
                "{needle} should find {}",
                sample.name
            );
        }
        // Picks only, even when the query matches a plain entry.
        assert!(!listed(&plugins, &sample.name, false)
            .iter()
            .any(|e| e.catalog_id == sample.catalog_id));
        assert!(listed(&plugins, "no such plugin zzz", true).is_empty());
    }

    /// Every text `draw_file_browser` draws this frame.
    fn texts(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 1400.0),
            )),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
        let mut out = Vec::new();
        output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    #[test]
    fn the_tab_lists_the_picks_then_everything_under_kind_headings() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Web;
        let plugins = app.web_catalog.catalog.plugins.clone();
        let drawn = |t: &[String], e: &Entry| t.iter().any(|s| s.starts_with(&e.name));
        let t = texts(&mut app, &ctx);
        let picks = plugins.iter().filter(|e| e.score.editors_pick).count();
        assert_eq!(
            plugins.iter().filter(|e| drawn(&t, e)).count(),
            picks,
            "{t:?}"
        );
        assert!(t.iter().any(|s| s == "Instruments" || s == "Effects"));

        app.web_tab.show_all = true;
        let t = texts(&mut app, &ctx);
        assert!(plugins.iter().all(|e| drawn(&t, e)), "{t:?}");
    }

    #[test]
    fn closed_source_rows_group_apart_only_under_show_all() {
        use PluginKind::*;
        assert_eq!(group_of(Instrument, true, true), CLOSED_SOURCE_GROUP);
        assert_eq!(group_of(Effect, true, true), CLOSED_SOURCE_GROUP);
        assert_eq!(group_of(Instrument, true, false), "Instruments");
        assert_eq!(group_of(Effect, false, true), "Effects");
        assert_eq!(group_of(Both, false, false), "Both");
        assert_eq!(headings().last(), Some(CLOSED_SOURCE_GROUP));
    }

    #[test]
    fn the_closed_source_group_and_badge_are_drawn() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Web;
        let badge = format!(" {CLOSED_SOURCE_BADGE} ");
        let has = |t: &[String], s: &str| t.iter().any(|x| x.contains(s));
        // Picks only: the u-he picks under Instruments, badged; no closed-source heading.
        let t = texts(&mut app, &ctx);
        assert!(has(&t, "Zebralette 3") && has(&t, &badge), "{t:?}");
        assert!(!t.iter().any(|s| s == CLOSED_SOURCE_GROUP), "{t:?}");
        // Show all: the heading, after the open-source groups, and the TAL rows.
        app.web_tab.show_all = true;
        let t = texts(&mut app, &ctx);
        let at = |s: &str| t.iter().position(|x| x == s);
        let closed = at(CLOSED_SOURCE_GROUP).expect("the closed-source heading");
        assert!(at("Instruments").unwrap() < closed && at("Effects").unwrap() < closed);
        let noisemaker = t
            .iter()
            .position(|x| x.starts_with("TAL-NoiseMaker"))
            .unwrap();
        assert!(noisemaker > closed, "{t:?}");
    }

    #[test]
    fn a_filter_flattens_the_groups() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Web;
        app.web_tab.show_all = true;
        let name = app.web_catalog.catalog.plugins[0].name.clone();
        *app.browser_filters.get_mut(LeftTab::Web) = name.clone();
        let t = texts(&mut app, &ctx);
        assert!(t.iter().any(|s| s.starts_with(&name)), "{t:?}");
        assert!(!t.iter().any(|s| s == "Instruments" || s == "Both"));
    }
}

#[cfg(test)]
mod drag_tests {
    use super::*;
    use std::sync::Arc;

    fn clap(id: &str, name: &str) -> crate::AnyPluginInfo {
        crate::AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
            plugin_id: id.into(),
            name: name.into(),
            ..Default::default()
        }))
    }

    /// One frame of the Web tab with `events`; returns the position of the first text that
    /// starts with `find`.
    fn frame(
        ctx: &egui::Context,
        app: &mut SlimphonicApp,
        events: Vec<egui::Event>,
        find: &str,
    ) -> Option<egui::Pos2> {
        fn walk(shape: &egui::Shape, find: &str, out: &mut Option<egui::Pos2>) {
            match shape {
                egui::Shape::Text(t) if t.galley.text().starts_with(find) && out.is_none() => {
                    *out = Some(t.pos + egui::vec2(8.0, 6.0));
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, find, out)),
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 1400.0),
            )),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
        let mut found = None;
        output
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, find, &mut found));
        found
    }

    fn drag_from(app: &mut SlimphonicApp, ctx: &egui::Context, find: &str) {
        let at = frame(ctx, app, vec![], find).expect("the row is drawn");
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(ctx, app, vec![egui::Event::PointerMoved(at)], find);
        frame(ctx, app, vec![button(true)], find);
        for step in 1..=3 {
            let to = at + egui::vec2(10.0 * step as f32, 0.0);
            frame(ctx, app, vec![egui::Event::PointerMoved(to)], find);
        }
    }

    fn setup(scanned: Vec<crate::AnyPluginInfo>) -> (egui::Context, SlimphonicApp) {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Web;
        app.web_tab.show_all = true;
        app.available_plugins = scanned;
        app.web_catalog.set_scanned(&app.available_plugins);
        (ctx, app)
    }

    #[test]
    fn dragging_an_installed_row_starts_the_browsers_plugin_drag() {
        // Own settings: the user's real ones (a hidden plugin, an install record) or
        // another test's must not change what the row drags.
        crate::settings::with_temp_config_home(|| {
            let dexed = clap("com.digital-suburban.dexed", "Dexed");
            let (ctx, mut app) = setup(vec![dexed.clone()]);
            drag_from(&mut app, &ctx, "Dexed");
            assert!(
                matches!(&app.dragging, Some(crate::DragPayload::Plugin(p)) if *p == dexed),
                "dragging was not the scanned plugin"
            );
        });
    }

    #[test]
    fn dragging_a_not_installed_row_starts_nothing() {
        let (ctx, mut app) = setup(vec![]);
        drag_from(&mut app, &ctx, "Dexed");
        assert!(app.dragging.is_none());
    }

    #[test]
    fn chips_exist_only_for_multi_plugin_entries() {
        let one = clap("a", "a");
        assert!(!has_plugin_chips(&[]));
        assert!(!has_plugin_chips(std::slice::from_ref(&one)));
        assert!(has_plugin_chips(&[one.clone(), one]));

        let ids = [
            "org.surge-synth-team.surge-xt",
            "org.surge-synth-team.surge-xt-fx",
        ];
        let (ctx, mut app) = setup(vec![clap(ids[0], "Chip Synth"), clap(ids[1], "Chip FX")]);
        app.web_tab.selected_entry = Some("surge-xt".into());
        frame(&ctx, &mut app, vec![], "Surge");
        assert!(frame(&ctx, &mut app, vec![], "Chip FX").is_some());
        app.web_tab.selected_entry = Some("dexed".into());
        assert!(frame(&ctx, &mut app, vec![], "Chip FX").is_none());
    }
}
