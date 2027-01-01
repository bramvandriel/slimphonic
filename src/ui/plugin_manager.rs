//! The Manage plugins dialog, opened from the Instruments and Effects tabs: every plugin the
//! scan found and every catalogue entry as a tree on the left (Instruments, Effects, MIDI
//! effects, each split by who installed it), the selected one's details on the right. A catalogue
//! entry shows the inspector's own content and buttons (`web_inspector`), acting through
//! the Manage plugins dialog's `apply` like the row menu does; a plugin the catalogue does not list shows
//! what the scan knows of it. Slimphonic's bundled plugins are not listed: there is nothing
//! to manage about them.

use super::file_browser::{search_active, selectable_row, NavItem, TreeNav};
use super::plugin_facts::{catalogue_id_of, plugin_facts, PluginFacts};
use super::web_inspector::{
    draw_buttons, draw_content, inspector_buttons, run_button, Clicks, InspectorButton,
};
use super::web_tab::{
    answer_download, download_question, row_status, show_install_question, state_label, RowAction,
};
use super::widgets::dialog_viewport;
use crate::app_web_catalog::{EntryStatus, WebCatalog};
use crate::plugin_key::PluginKey;
use crate::texts;
use crate::web_catalog::manifest::PluginKind;
use crate::{AnyPluginInfo, HostedKind, SlimphonicApp};

/// The tabs' button that opens the dialog.
pub(crate) const MANAGE_PLUGINS_BUTTON: &str = "Manage plugins";
const TITLE: &str = "Plugins";
const SIZE: egui::Vec2 = egui::vec2(780.0, 540.0);
const TREE_WIDTH: f32 = 270.0;

/// What the tree lists: a catalogue entry, or a scanned plugin the catalogue does not know.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum ManagedItem {
    Entry(String),
    Scanned(PluginKey),
}

/// The dialog's own state; only the star toggle is persisted (`settings`).
pub(crate) struct PluginManager {
    /// The entry or plugin the right side shows: the last item the tree's selection rested on
    /// (the selection itself may sit on a fold header).
    pub(crate) selected: Option<ManagedItem>,
    nav: Nav,
    pub(crate) filter: String,
    /// The star toggle: the tree keeps only the catalogue's editor's picks.
    pub(crate) picks_only: bool,
    tree: TreeMemo,
    /// Its window takes the focus when next drawn: it may be behind the main one.
    raise: bool,
}

impl Default for PluginManager {
    fn default() -> Self {
        Self {
            selected: None,
            nav: Nav::default(),
            filter: String::new(),
            picks_only: crate::settings::load_plugin_picks_only(),
            tree: TreeMemo::default(),
            raise: false,
        }
    }
}

// Where a tree build is counted: the tests assert it runs once, not per frame.
#[cfg(test)]
thread_local! {
    static TREE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The tree's rows and which of them the filter shows. The rows are rebuilt (statuses, a
/// scan-wide catalogue lookup, a sort) only when the catalogue's `revision` moved, the shown
/// list only when that or the filter or the star changed; a frame in between does neither.
#[derive(Default)]
struct TreeMemo {
    revision: Option<u64>,
    items: Vec<TreeItem>,
    /// Indices into `items`, in order.
    shown: Vec<usize>,
    query: String,
    picks_only: bool,
    shown_valid: bool,
}

impl TreeMemo {
    fn refresh(
        &mut self,
        catalog: &WebCatalog,
        plugins: &[AnyPluginInfo],
        query: &str,
        picks_only: bool,
    ) {
        let revision = catalog.revision();
        if self.revision != Some(revision) {
            #[cfg(test)]
            TREE_BUILDS.with(|n| n.set(n.get() + 1));
            self.items = tree_items(catalog, plugins);
            self.revision = Some(revision);
            self.shown_valid = false;
        }
        if !self.shown_valid || self.query != query || self.picks_only != picks_only {
            self.shown = (0..self.items.len())
                .filter(|&i| shown(&self.items[i], query, picks_only))
                .collect();
            self.query = query.to_string();
            self.picks_only = picks_only;
            self.shown_valid = true;
        }
    }
}

/// The tree's first level.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Instruments,
    Effects,
    MidiEffects,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Instruments, Kind::Effects, Kind::MidiEffects];

    fn label(self) -> &'static str {
        match self {
            Kind::Instruments => "Instruments",
            Kind::Effects => "Effects",
            Kind::MidiEffects => "MIDI effects",
        }
    }

    /// The branch a scanned plugin of this kind sits under.
    fn of_hosted(kind: HostedKind) -> Kind {
        match kind {
            HostedKind::Instrument => Kind::Instruments,
            HostedKind::Effect => Kind::Effects,
            HostedKind::MidiEffect => Kind::MidiEffects,
        }
    }
}

/// The tree's second level: who installed it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Place {
    System,
    Managed,
    NotInstalled,
}

impl Place {
    const ALL: [Place; 3] = [Place::System, Place::Managed, Place::NotInstalled];

    fn label(self) -> &'static str {
        match self {
            Place::System => "System-installed",
            Place::Managed => "Slimphonic-managed",
            Place::NotInstalled => "Not yet installed",
        }
    }
}

/// One row of the tree.
#[derive(Clone, Debug)]
pub(super) struct TreeItem {
    pub(super) item: ManagedItem,
    pub(super) name: String,
    /// The weak text after the name: the entry's state, or the plugin's format.
    pub(super) note: String,
    /// What the filter also matches: the vendor.
    pub(super) vendor: String,
    pub(super) kind: Kind,
    pub(super) place: Place,
    /// The manifest marks it an editor's pick; a scanned plugin no entry lists never is.
    pub(super) pick: bool,
}

/// Where a catalogue entry sits: installed by someone else, by us (it has a record, even
/// while an update or uninstall runs), or not at all.
pub(super) fn entry_place(status: &EntryStatus, recorded: bool) -> Place {
    match status {
        EntryStatus::InstalledBySystem(_) | EntryStatus::InstalledByUser { .. } => Place::System,
        _ if recorded => Place::Managed,
        _ => Place::NotInstalled,
    }
}

/// The tree's branches for an entry's kind: a bundle of both is listed under each.
fn entry_kinds(kind: PluginKind) -> &'static [Kind] {
    match kind {
        PluginKind::Instrument => &[Kind::Instruments],
        PluginKind::Effect => &[Kind::Effects],
        PluginKind::Both => &[Kind::Instruments, Kind::Effects],
        PluginKind::MidiEffect => &[Kind::MidiEffects],
    }
}

/// Every row of the tree, alphabetical within each place: the catalogue's entries, then each
/// scanned plugin no entry lists and Slimphonic did not bundle, once per format and id.
pub(super) fn tree_items(catalog: &WebCatalog, plugins: &[AnyPluginInfo]) -> Vec<TreeItem> {
    let mut items: Vec<TreeItem> = catalog
        .catalog
        .plugins
        .iter()
        .flat_map(|entry| {
            let status = row_status(catalog, &entry.catalog_id);
            let row = move |&kind: &Kind| TreeItem {
                item: ManagedItem::Entry(entry.catalog_id.clone()),
                name: entry.name.clone(),
                note: state_label(&status).0,
                vendor: entry.vendor.clone(),
                kind,
                place: entry_place(&status, catalog.is_recorded(&entry.catalog_id)),
                pick: entry.score.editors_pick,
            };
            entry_kinds(entry.kind).iter().map(row)
        })
        .collect();
    let mut seen = std::collections::HashSet::new();
    for plugin in plugins {
        if plugin.is_bundled() || catalogue_id_of(&catalog.catalog, &plugin.source()).is_some() {
            continue;
        }
        let kind = Kind::of_hosted(catalog.prefs.kind_of(plugin));
        let key = plugin.key();
        if !seen.insert(key.clone()) {
            continue;
        }
        items.push(TreeItem {
            item: ManagedItem::Scanned(key.clone()),
            name: plugin.name().to_string(),
            note: key.format.spec().label.to_string(),
            vendor: plugin.vendor().to_string(),
            kind,
            place: Place::System,
            pick: false,
        });
    }
    items.sort_by_cached_key(|i| (i.name.to_lowercase(), i.note.clone()));
    items
}

/// Whether `item` matches the filter `query` (by name or vendor); a short query matches all.
fn matches(item: &TreeItem, query: &str) -> bool {
    if !search_active(query) {
        return true;
    }
    let query = query.to_lowercase();
    item.name.to_lowercase().contains(&query) || item.vendor.to_lowercase().contains(&query)
}

/// Whether the tree lists `item`: the text filter AND, with the star toggle on, a pick.
fn shown(item: &TreeItem, query: &str, picks_only: bool) -> bool {
    (!picks_only || item.pick) && matches(item, query)
}

fn draw_item(ui: &mut egui::Ui, item: &TreeItem, selected: bool) -> egui::Response {
    let mut job = egui::text::LayoutJob::default();
    let style = ui.style().clone();
    egui::RichText::new(&item.name).append_to(
        &mut job,
        &style,
        egui::FontSelection::Default,
        egui::Align::Center,
    );
    egui::RichText::new(format!("  {}", item.note))
        .weak()
        .small()
        .append_to(
            &mut job,
            &style,
            egui::FontSelection::Default,
            egui::Align::Center,
        );
    selectable_row(ui, selected, true, |ui| {
        ui.add(egui::Label::new(job).truncate().sense(egui::Sense::click()))
    })
    .on_hover_text(&item.name)
}

type Key = NavItem<ManagedItem>;

type Nav = TreeNav<Key>;

/// The tree. While a query is typed every level is a plain heading, so a collapsed one cannot
/// hide a match.
fn draw_tree(ui: &mut egui::Ui, memo: &TreeMemo, nav: &mut Nav) {
    let flat = search_active(&memo.query);
    for kind in Kind::ALL {
        let of_kind: Vec<&TreeItem> = memo
            .shown
            .iter()
            .map(|&i| &memo.items[i])
            .filter(|i| i.kind == kind)
            .collect();
        if of_kind.is_empty() {
            continue;
        }
        let places = |nav: &mut Nav, ui: &mut egui::Ui| {
            for place in Place::ALL {
                let rows: Vec<&&TreeItem> = of_kind.iter().filter(|i| i.place == place).collect();
                if rows.is_empty() {
                    continue;
                }
                let title = format!("{} ({})", place.label(), rows.len());
                let body = |nav: &mut Nav, ui: &mut egui::Ui| {
                    for item in &rows {
                        let key = NavItem::Item(item.item.clone());
                        let depth = if flat { 0 } else { 2 };
                        nav.row(key, depth, None, |sel| draw_item(ui, item, sel));
                    }
                };
                if flat {
                    ui.weak(title);
                    body(nav, ui);
                } else {
                    let salt = ("plugin_manager_place", kind.label(), place.label());
                    nav.fold(ui, 1, salt, title, place != Place::System, body);
                }
            }
        };
        if flat {
            ui.strong(kind.label());
            places(nav, ui);
        } else {
            let title = egui::RichText::new(kind.label()).strong();
            let salt = ("plugin_manager_kind", kind.label());
            nav.fold(ui, 0, salt, title, true, places);
        }
    }
}

fn field(ui: &mut egui::Ui, label: &str, value: impl Into<String>) {
    ui.horizontal_wrapped(|ui| {
        ui.weak(label);
        ui.add(egui::Label::new(value.into()).selectable(true));
    });
}

/// A plugin the catalogue does not list: what the scan knows of it.
fn draw_scanned(ui: &mut egui::Ui, facts: &PluginFacts, kind: HostedKind) {
    ui.heading(facts.name.as_deref().unwrap_or("Plugin"));
    if let Some(vendor) = &facts.vendor {
        ui.weak(vendor);
    }
    ui.add_space(6.0);
    let kind = match kind {
        HostedKind::Instrument => "Instrument",
        HostedKind::Effect => "Effect",
        HostedKind::MidiEffect => "MIDI effect",
    };
    field(ui, "Kind", kind);
    field(ui, "Format", facts.format);
    if let Some(version) = &facts.version {
        field(ui, "Version", version.clone());
    }
    if let Some(licence) = &facts.licence {
        field(ui, "Licence", licence.clone());
    }
    field(ui, "File", facts.path.display().to_string());
    ui.add_space(6.0);
    ui.label(
        "Installed outside Slimphonic: remove or update it the way it was installed \
         (the system's package manager, or the vendor's installer).",
    );
}

/// What the right side shows, gathered before the window borrows the app.
// One per frame on the stack: boxing the entry would only add an allocation.
#[allow(clippy::large_enum_variant)]
enum Detail<'a> {
    Nothing,
    Entry {
        entry: crate::web_catalog::manifest::Entry,
        status: EntryStatus<'a>,
        extras: super::web_inspector::Extras,
        buttons: Vec<InspectorButton>,
        uninstall_note: Option<String>,
    },
    Scanned {
        facts: PluginFacts,
        kind: HostedKind,
    },
}

impl SlimphonicApp {
    /// Opens the Manage plugins dialog, or keeps the open one, and brings its window forward.
    pub(crate) fn open_plugin_manager(&mut self) {
        self.web_tab
            .manager
            .get_or_insert_with(Default::default)
            .raise = true;
    }

    /// Opens the Manage plugins dialog on the catalogue entry `catalog_id`.
    pub(crate) fn open_plugin_manager_at(&mut self, catalog_id: String) {
        self.open_plugin_manager();
        if let Some(manager) = &mut self.web_tab.manager {
            let entry = NavItem::Item(ManagedItem::Entry(catalog_id));
            manager.nav.go_to(Some(entry));
            manager.filter.clear();
        }
    }

    /// Draws the Manage plugins dialog, if open, as its own native window.
    pub(crate) fn draw_plugin_manager(&mut self, ctx: &egui::Context) {
        let Some(manager) = self.web_tab.manager.as_mut() else {
            return;
        };
        // A fold header selected keeps the last item on the right.
        if let Some(NavItem::Item(item)) = manager.nav.selected.clone() {
            manager.selected = Some(item);
        }
        let selected = manager.selected.clone();
        let mut waiting = false;
        let entry_extras = match &selected {
            Some(ManagedItem::Entry(id)) => {
                let (extras, still) = self.entry_extras(ctx, id);
                waiting = still;
                Some(extras)
            }
            _ => None,
        };
        let detail = match (&selected, entry_extras) {
            (Some(ManagedItem::Entry(id)), Some(extras)) => {
                match self.web_catalog.catalog.entry(id).cloned() {
                    Some(entry) => {
                        let status = row_status(&self.web_catalog, id);
                        waiting |= matches!(&status, EntryStatus::Busy(job) if job.is_active());
                        let mut buttons = inspector_buttons(&status, entry.source.is_some());
                        // The dialog has its own Close.
                        buttons.retain(|b| *b != InspectorButton::Close);
                        Detail::Entry {
                            uninstall_note: self.web_catalog.uninstall_note(id),
                            entry,
                            status,
                            extras,
                            buttons,
                        }
                    }
                    None => Detail::Nothing,
                }
            }
            (Some(ManagedItem::Scanned(key)), _) => {
                match self.available_plugins.iter().find(|p| p.key() == *key) {
                    Some(plugin) => Detail::Scanned {
                        facts: plugin_facts(
                            &plugin.source(),
                            &self.available_plugins,
                            &self.web_catalog.catalog,
                        ),
                        kind: self.web_catalog.prefs.kind_of(plugin),
                    },
                    None => Detail::Nothing,
                }
            }
            _ => Detail::Nothing,
        };
        let question = download_question(self);

        let Some(manager) = self.web_tab.manager.as_mut() else {
            return;
        };
        let (query, picks_only) = (manager.filter.as_str(), manager.picks_only);
        manager.tree.refresh(
            &self.web_catalog,
            &self.available_plugins,
            query,
            picks_only,
        );
        // Created visible: see WindowPlacements::place.
        let builder = egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_inner_size(SIZE)
            .with_min_inner_size(egui::vec2(520.0, 340.0))
            .with_resizable(true);
        let viewport = egui::ViewportId::from_hash_of("plugin_manager");
        if std::mem::take(&mut manager.raise) {
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
        }
        let builder =
            super::window_placement::place_dialog_in_main_window(ctx, builder, viewport, SIZE, 0.5);
        let mut enter = false;
        let mut clicked_button = None;
        let mut clicks = Clicks::default();
        let mut answer = None;
        let mut close = false;
        let mut rescan = false;
        let outcome = dialog_viewport(ctx, viewport, builder, |ui| {
            let ctx = &ui.ctx().clone();
            if waiting {
                // A running job's progress and a fetched picture are read each frame.
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            egui::Panel::bottom("plugin_manager_buttons").show_inside(ui, |ui| {
                ui.add_space(4.0);
                // One row's height, given: a centred layout takes all the height it is
                // offered, and in a panel sized by its content that grows every frame.
                let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
                let right_to_left = egui::Layout::right_to_left(egui::Align::Center);
                ui.allocate_ui_with_layout(row, right_to_left, |ui| {
                    if super::widgets::pill_button(ui, "Close").clicked() {
                        close = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        rescan = super::widgets::pill_button(ui, "Rescan")
                            .on_hover_text(texts::text("plugin_manager.rescan"))
                            .clicked();
                        if let Detail::Entry {
                            entry,
                            buttons,
                            uninstall_note,
                            ..
                        } = &detail
                        {
                            clicked_button =
                                draw_buttons(ui, entry, buttons, uninstall_note.as_deref());
                        }
                    });
                });
                ui.add_space(4.0);
            });
            egui::Panel::left("plugin_manager_tree")
                .resizable(true)
                .default_size(TREE_WIDTH)
                .show_inside(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let star = super::icons::STAR;
                        let field = ui.available_width()
                            - super::widgets::pill_width(ui, star)
                            - ui.spacing().item_spacing.x;
                        super::widgets::filter_field(ui, &mut manager.filter, "Filter…", field);
                        if super::widgets::pill_toggle(ui, star, manager.picks_only)
                            .on_hover_text(texts::text("plugin_manager.picks_only"))
                            .clicked()
                        {
                            manager.picks_only = !manager.picks_only;
                            if let Err(e) =
                                crate::settings::save_plugin_picks_only(manager.picks_only)
                            {
                                eprintln!("[settings] {e}");
                            }
                        }
                    });
                    ui.separator();
                    manager.nav.begin();
                    egui::ScrollArea::vertical()
                        .id_salt("plugin_manager_tree_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| draw_tree(ui, &manager.tree, &mut manager.nav));
                    enter = manager.nav.finish(ctx, None).enter;
                });
            egui::CentralPanel::default().show_inside(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("plugin_manager_detail_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| match &detail {
                        Detail::Nothing => {
                            ui.weak("Pick a plugin on the left.");
                        }
                        Detail::Entry {
                            entry,
                            status,
                            extras,
                            ..
                        } => clicks = draw_content(ui, entry, status, extras),
                        Detail::Scanned { facts, kind } => draw_scanned(ui, facts, *kind),
                    });
            });
            if let Some(question) = &question {
                answer = show_install_question(ctx, question);
            }
            // The install question has no Escape of its own: the key is taken here so it
            // does not also close the manager.
            if question.is_some() {
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            }
        });
        close |= outcome.close;
        // Enter on the selected entry does what its double-click does in the Browser.
        if let (true, None, Detail::Entry { buttons, .. }) = (enter, &question, &detail) {
            clicked_button = clicked_button.or(buttons.iter().copied().find(|b| {
                matches!(
                    b,
                    InspectorButton::Row(
                        RowAction::Install | RowAction::Update | RowAction::OpenLink
                    )
                )
            }));
        }
        let entry = match detail {
            Detail::Entry { entry, .. } => Some(entry),
            _ => None,
        };
        if let Some(entry) = entry {
            self.apply_entry_clicks(ctx, &entry, &clicks);
            if let Some(button) = clicked_button {
                run_button(ctx, self, &entry.catalog_id, button);
            }
        }
        if let (Some(question), Some(button)) = (question, answer) {
            answer_download(self, &question, button);
        }
        if rescan {
            // Only this Rescan lets the user's own quarantined libraries load again, and opens
            // the unchanged ones too.
            self.run_busy(|app, _| {
                app.web_catalog.release_user_quarantine();
                app.rescan_plugins(crate::plugin_library::Rescan::Everything);
            });
        }
        if close {
            self.web_tab.manager = None;
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
