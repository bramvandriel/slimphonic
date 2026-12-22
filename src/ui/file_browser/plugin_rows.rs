//! Plugin rows: one row, its menu, the sections and category grouping, hidden and unloadable rows.

use super::super::web_tab::{draw_one, Intent, Row};
use super::*;
use crate::ui::widgets::MenuUntilClosedExt;
use crate::HostedKind;

/// Opens a plugin's web page in the system browser through egui's own
/// `open_url` (egui-winit's `webbrowser`, already compiled in), so there
/// is no process to spawn here. Only http(s): the URL comes from a
/// foreign descriptor. egui reports a failed launch to the log only.
pub(in crate::ui) fn open_url(ctx: &egui::Context, url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("Not opening {url}: only http(s) links are opened."));
    }
    ctx.open_url(egui::OpenUrl::new_tab(url));
    Ok(())
}

/// Starts the plugin drag (onto a track, the MIDI and audio effects pane or the track area) when
/// `response` begins one; shared by the Instruments/Effects rows and the web catalogue's.
pub(in crate::ui) fn begin_plugin_drag(
    response: &egui::Response,
    plugin: &AnyPluginInfo,
    dragging: &mut Option<DragPayload>,
) {
    if row_drag_started(response) {
        *dragging = Some(DragPayload::Plugin(plugin.clone()));
    }
}

/// What a plugin row's right-click menu asked for, applied by `draw_plugin_tab` after the
/// rows are drawn (StyleGuideAndTips section 16: no `&mut self` inside the row closure).
#[derive(Default)]
pub(super) struct PluginRowActions {
    /// Hide (`true`) or Unhide (`false`) the plugin with this key.
    pub(super) hide: Option<(PluginKey, bool)>,
    /// The Web catalogue entry whose files a row's Uninstall removes.
    pub(super) uninstall: Option<String>,
    /// File the plugin with this key under a category, or (`None`) back under its default.
    pub(super) category: Option<(PluginKey, Option<PluginCategory>)>,
    /// The same for an effect's Effects-tab group.
    pub(super) effect_group: Option<(PluginKey, Option<EffectGroup>)>,
}

/// A bundled "Slim <Name>" plugin: the "Native" section, flat and curated, so its rows have
/// no Category menu. Known by where it is loaded from (`AnyPluginInfo::is_bundled`), never by
/// its name, which any plugin could take.
pub(super) fn is_native(plugin: &AnyPluginInfo) -> bool {
    plugin.is_bundled()
}

/// What a plugin row reads (the visibility lists, the install records) and where its menu
/// clicks go.
pub(super) struct PluginRowEnv<'a> {
    pub(super) catalog: &'a WebCatalog,
    pub(super) actions: &'a mut PluginRowActions,
    /// Every plugin library a track or chain holds this frame: no Uninstall for those.
    pub(super) in_use: &'a [PathBuf],
}

/// Whether a Web-installed plugin's files are held by the project: a track's instrument
/// or an effect slot inside the record's files (a VST3 `.so` sits inside its bundle).
pub(super) fn record_in_use(record: &crate::settings::Record, in_use: &[PathBuf]) -> bool {
    in_use
        .iter()
        .any(|used| record.files.iter().any(|(_, file)| used.starts_with(file)))
}

/// What a row listed as `kind` does on a click and a drag.
fn action_hint(kind: HostedKind) -> &'static str {
    match kind {
        HostedKind::Instrument => texts::text("browser.instrument_row"),
        HostedKind::Effect => texts::text("browser.effect_row"),
        HostedKind::MidiEffect => texts::text("browser.midi_effect_row"),
    }
}

/// A row's hover text: the plugin's own, what a row of its `kind` does, and who hid it if
/// someone did.
pub(super) fn plugin_row_hover(
    plugin: &AnyPluginInfo,
    kind: HostedKind,
    hidden_by: Option<HiddenBy>,
) -> String {
    let mut text = plugin.hover_text();
    for line in [Some(action_hint(kind)), hidden_by.map(HiddenBy::hover_note)]
        .into_iter()
        .flatten()
    {
        text.push('\n');
        text.push_str(line);
    }
    text
}

/// One selectable plugin row, shared by the Browser's tabs and the effects pane's Add menu.
/// With an `env` (the Browser) it is draggable, shows the displayed name ("Reverb") and has the
/// right-click menu: Hide/Unhide, a Category submenu for
/// a non-bundled instrument, plus Uninstall for a plugin the web catalogue installed. Without
/// one (the Add menu) it is a plain clickable row with the plugin's full name ("Slim Reverb"),
/// nothing to drag and no management menu. The caller classifies the click.
pub(super) fn plugin_row_ui(
    ui: &mut egui::Ui,
    plugin: &AnyPluginInfo,
    selected: bool,
    active: bool,
    dragging: &mut Option<DragPayload>,
    env: Option<&mut PluginRowEnv<'_>>,
) -> egui::Response {
    let browser = env.as_deref().map(|env| {
        (
            env.catalog.prefs.kind_of(plugin),
            env.catalog.prefs.hidden_by(plugin),
        )
    });
    let (icon, name, hover, sense) = match browser {
        Some((kind, hidden_by)) => (
            match kind {
                HostedKind::Instrument => icons::INSTRUMENT,
                HostedKind::Effect | HostedKind::MidiEffect => icons::EFFECT,
            },
            plugin.display_name(),
            plugin_row_hover(plugin, kind, hidden_by),
            egui::Sense::click_and_drag(),
        ),
        None => (
            icons::EFFECT,
            plugin.name(),
            plugin.hover_text(),
            egui::Sense::click(),
        ),
    };
    let response = selectable_row(ui, selected, active, |ui| {
        truncating_label(ui, format!("{icon} {name}"), sense).on_hover_text(hover)
    });
    let (Some(env), Some((kind, hidden_by))) = (env, browser) else {
        return response;
    };
    begin_plugin_drag(&response, plugin, dragging);
    response.context_menu_until_closed(|ui| {
        let hide = hidden_by.is_none();
        // not a pill: menu entry
        if ui.button(if hide { "Hide" } else { "Unhide" }).clicked() {
            env.actions.hide = Some((plugin.key(), hide));
            ui.close();
        }
        if !is_native(plugin) {
            let prefs = &env.catalog.prefs;
            match kind {
                HostedKind::Instrument => category_menu(
                    ui,
                    &plugin.key(),
                    (
                        prefs.category_of(plugin),
                        prefs.category_override(plugin),
                        prefs.default_category_of(plugin),
                    ),
                    &mut env.actions.category,
                ),
                HostedKind::Effect => category_menu(
                    ui,
                    &plugin.key(),
                    (
                        prefs.effect_group_of(plugin),
                        prefs.effect_group_override(plugin),
                        plugin.effect_group(),
                    ),
                    &mut env.actions.effect_group,
                ),
                HostedKind::MidiEffect => {}
            }
        }
        // A plugin the project uses is not offered for removal (Bram, 2026-10-10).
        if let Some(record) = env.catalog.record_for_path(plugin.path()) {
            // not a pill: menu entry
            if !record_in_use(record, env.in_use)
                && ui
                    .button("Uninstall")
                    .on_hover_text(
                        env.catalog
                            .uninstall_note(&record.catalog_id)
                            .unwrap_or_else(|| texts::text("browser.uninstall_default").into()),
                    )
                    .clicked()
            {
                env.actions.uninstall = Some(record.catalog_id.clone());
                ui.close();
            }
        }
    });
    response
}

/// What every plugin-list helper below shares: the selection it draws, where it records
/// rows and clicks, and the row environment.
pub(super) struct PluginListCtx<'a, 'e> {
    pub(super) selected: Option<&'a AnyPluginInfo>,
    pub(super) active: bool,
    pub(super) dragging: &'a mut Option<DragPayload>,
    /// Every drawn row in visual sequence, for keyboard navigation.
    pub(super) order: &'a mut Vec<NavRow<NavItem<AnyPluginInfo>>>,
    /// How many headers deep the rows being drawn sit.
    pub(super) depth: usize,
    /// The selected header, and the one a click selected this frame.
    pub(super) selected_group: Option<egui::Id>,
    pub(super) select_group: &'a mut Option<egui::Id>,
    pub(super) select: &'a mut Option<AnyPluginInfo>,
    pub(super) activate: &'a mut Option<AnyPluginInfo>,
    /// The Browser's row environment; `None` for the Add menu's rows (`plugin_row_ui`).
    pub(super) env: Option<&'a mut PluginRowEnv<'e>>,
    /// The "From web" rows' clicks, applied after the rows are drawn.
    pub(super) web_intents: &'a mut Vec<Intent>,
    /// The selected "From web" entry's id.
    pub(super) selected_web: Option<&'a str>,
}

/// One "Native"/"Discovered" section of a plugin tab.
pub(super) struct PluginSection<'a> {
    pub(super) title: &'a str,
    pub(super) plugins: &'a [AnyPluginInfo],
    /// Listed under collapsible groups (`Grouping`) rather than as one flat list.
    pub(super) grouped: bool,
}

/// How a tab splits a section into groups: the group labels in listed order, and each
/// plugin's index into them (an index past the end lands in the last group).
pub(super) struct Grouping<'a> {
    pub(super) labels: &'static [&'static str],
    pub(super) group_of: &'a dyn Fn(&AnyPluginInfo) -> usize,
}

/// The rows of one plugin list, each appended to `order` in visual sequence. A Browser row's
/// click selects and its double-click activates; a menu row's click activates.
pub(super) fn draw_plugin_rows(
    ui: &mut egui::Ui,
    plugins: Vec<AnyPluginInfo>,
    cx: &mut PluginListCtx<'_, '_>,
) {
    for plugin in plugins {
        cx.order
            .push(NavRow::new(NavItem::Item(plugin.clone()), cx.depth, None));
        let is_selected = cx.selected == Some(&plugin);
        let in_menu = cx.env.is_none();
        let env = cx.env.as_deref_mut();
        let response = plugin_row_ui(ui, &plugin, is_selected, cx.active, cx.dragging, env);
        if in_menu {
            if response.clicked() {
                *cx.activate = Some(plugin);
            }
            continue;
        }
        match list_click(ui, egui::Id::new(("plugin_row", &plugin)), &response) {
            ListClick::Double => *cx.activate = Some(plugin),
            ListClick::Single => *cx.select = Some(plugin),
            ListClick::None => {}
        }
    }
}

/// `groups` as collapsible headers (`id_of` their ids, open or closed by default), each over
/// its plugins' rows: the Effects tab's tree and the Add menu's.
pub(super) fn draw_plugin_groups(
    ui: &mut egui::Ui,
    groups: PluginGroups,
    id_of: &dyn Fn(&str) -> egui::Id,
    default_open: bool,
    cx: &mut PluginListCtx<'_, '_>,
) {
    for (group, members) in groups {
        fold_header(ui, cx, id_of(group), group, default_open, |ui, cx| {
            draw_plugin_rows(ui, members, cx)
        });
    }
}

/// A collapsible header that is also a keyboard row: it joins `cx.order` as a folder (Right
/// and Left fold it, `set_group_open` applies that), lights while selected and selects on a
/// click. Its rows sit one level deeper.
fn fold_header(
    ui: &mut egui::Ui,
    cx: &mut PluginListCtx<'_, '_>,
    salt: impl std::hash::Hash + Copy,
    title: &str,
    default_open: bool,
    body: impl FnOnce(&mut egui::Ui, &mut PluginListCtx<'_, '_>),
) {
    // egui keeps the fold under the id its header derives inside its own `ui.vertical` child:
    // an empty child built the same way names it.
    let id = ui
        .new_child(egui::UiBuilder::new())
        .make_persistent_id(egui::Id::new(salt));
    let open = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        id,
        default_open,
    )
    .is_open();
    cx.order
        .push(NavRow::new(NavItem::Group(id), cx.depth, Some(open)));
    let (selected, active) = (cx.selected_group == Some(id), cx.active);
    cx.depth += 1;
    let header = selectable_row(ui, selected, active, |ui| {
        egui::CollapsingHeader::new(title)
            .id_salt(salt)
            .default_open(default_open)
            .show(ui, |ui| body(ui, cx))
            .header_response
    });
    cx.depth -= 1;
    if header.clicked() {
        *cx.select_group = Some(id);
    }
}

/// Opens or closes the header `id` (a `NavItem::Group`), as its click does.
pub(super) fn set_group_open(ctx: &egui::Context, id: egui::Id, open: bool) {
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ctx, id, open);
    state.set_open(open);
    state.store(ctx);
}

/// A set of groups a plugin can be filed under: instrument categories or effect groups.
pub(super) trait FileUnder: Copy + PartialEq + 'static {
    fn options() -> &'static [Self];
    fn label(self) -> &'static str;
}

impl FileUnder for PluginCategory {
    fn options() -> &'static [Self] {
        &Self::ALL
    }
    fn label(self) -> &'static str {
        PluginCategory::label(self)
    }
}

impl FileUnder for EffectGroup {
    fn options() -> &'static [Self] {
        &Self::ALL
    }
    fn label(self) -> &'static str {
        EffectGroup::label(self)
    }
}

/// The Category submenu: every group with the current one checked, and "Use default
/// (<label>)" while the user's own choice is set. Recorded in `slot`, applied after the rows.
fn category_menu<T: FileUnder>(
    ui: &mut egui::Ui,
    key: &PluginKey,
    (current, chosen, default): (T, Option<T>, T),
    slot: &mut Option<(PluginKey, Option<T>)>,
) {
    crate::ui::widgets::submenu(ui, "Category", |ui| {
        for &group in T::options() {
            // not a pill: Category submenu entry
            if ui.radio(group == current, group.label()).clicked() {
                *slot = Some((key.clone(), Some(group)));
                ui.close();
            }
        }
        if chosen.is_some() {
            ui.separator();
            // not a pill: Category submenu entry
            if ui
                .button(format!("Use default ({})", default.label()))
                .clicked()
            {
                *slot = Some((key.clone(), None));
                ui.close();
            }
        }
    });
}

/// `filter_and_rank` for plugins: listed and ranked by the displayed name ("Sampler"), found
/// by it or by the declared one ("Slim Sampler").
fn filter_plugins<'a>(plugins: &'a [AnyPluginInfo], filter: &str) -> Vec<&'a AnyPluginInfo> {
    if !search_active(filter) {
        return plugins.iter().collect();
    }
    rank_matches(
        plugins,
        &filter.to_lowercase(),
        |p| std::borrow::Cow::Owned(format!("{} {}", p.display_name(), p.name()).to_lowercase()),
        |p| p.display_name(),
    )
}

/// The "Hidden" section: one flat list under a header that
/// is collapsed by default, the hidden plugins and then the files the scan could not load.
/// While a query is typed the header is a plain label instead (a collapsed one would hide
/// matches) and its saved open/closed state is left alone, as the Samples tab does. Draws
/// nothing when nothing matches. The caller supplies the scroll area.
pub(super) fn draw_hidden_section(
    ui: &mut egui::Ui,
    id_salt: &str,
    hidden: &HiddenRows<'_>,
    filter: &str,
    cx: &mut PluginListCtx<'_, '_>,
) {
    let shown: Vec<AnyPluginInfo> = filter_plugins(hidden.plugins, filter)
        .into_iter()
        .cloned()
        .collect();
    let failed = filter_and_rank(hidden.unloadable, filter, |p| &p.name);
    if shown.is_empty() && failed.is_empty() {
        return;
    }
    entry_point(
        ui,
        cx,
        (id_salt, "hidden"),
        "Hidden",
        search_active(filter),
        false,
        |ui, cx| {
            draw_plugin_rows(ui, shown, cx);
            draw_unloadable_rows(ui, &failed);
        },
    );
}

/// What a tab's "Hidden" section lists.
pub(super) struct HiddenRows<'a> {
    /// The plugins the user or the Editor hid.
    pub(super) plugins: &'a [AnyPluginInfo],
    /// The library files the scan could not load (both tabs list them all: whether a file
    /// that failed held instruments or effects is unknown).
    pub(super) unloadable: &'a [UnloadablePlugin],
}

impl HiddenRows<'_> {
    /// Nothing in "Hidden" matches `filter`.
    fn is_empty_for(&self, filter: &str) -> bool {
        filter_plugins(self.plugins, filter).is_empty()
            && filter_and_rank(self.unloadable, filter, |p| &p.name).is_empty()
    }
}

/// A library file the scan could not load: greyed, not selectable, draggable or reachable by
/// keyboard (there is nothing to load), why it failed on hover.
fn draw_unloadable_rows(ui: &mut egui::Ui, unloadable: &[&UnloadablePlugin]) {
    for plugin in unloadable {
        super::super::widgets::widget_state_scope_why(
            ui,
            super::super::widgets::WidgetState::Inactive,
            &plugin.hover_text(),
            |ui| {
                truncating_label(
                    ui,
                    format!("{} {}", icons::WARNING, plugin.name),
                    egui::Sense::hover(),
                );
            },
        );
    }
}

/// A section's plugins by group: label and members, in display order.
pub(in crate::ui) type PluginGroups = Vec<(&'static str, Vec<AnyPluginInfo>)>;

/// `plugins` split into `grouping`'s groups in one pass: listed order, empty groups left
/// out, each plugin keeping its place in `plugins` within its group.
pub(super) fn plugins_by_group(plugins: &[AnyPluginInfo], grouping: &Grouping<'_>) -> PluginGroups {
    let last = grouping.labels.len().saturating_sub(1);
    let mut buckets: Vec<Vec<AnyPluginInfo>> = vec![Vec::new(); grouping.labels.len()];
    for plugin in plugins {
        if let Some(bucket) = buckets.get_mut((grouping.group_of)(plugin).min(last)) {
            bucket.push(plugin.clone());
        }
    }
    grouping
        .labels
        .iter()
        .zip(buckets)
        .filter(|(_, members)| !members.is_empty())
        .map(|(label, members)| (*label, members))
        .collect()
}

/// The Effects tab's group labels in display order: "MIDI" first (MIDI effects run before the
/// instrument), then `EffectGroup::LABELS`. "MIDI" is a type of this list only, never an
/// `EffectGroup`, so it stays out of the Category menu and the saved settings.
const EFFECT_TYPE_LABELS: [&str; EffectGroup::LABELS.len() + 1] = {
    let mut labels = ["MIDI"; EffectGroup::LABELS.len() + 1];
    let mut i = 0;
    while i < EffectGroup::LABELS.len() {
        labels[i + 1] = EffectGroup::LABELS[i];
        i += 1;
    }
    labels
};

/// These plugins grouped by type, in display order, empty groups left out: "MIDI" first (the
/// plugins the user's Kind resolves to a MIDI effect), then the effect groups (the user's
/// Category, else the plugin's own). The Effects tab's tree and any menu listing the same
/// types call this.
pub(in crate::ui) fn effect_type_groups(
    plugins: &[AnyPluginInfo],
    prefs: &crate::plugin_prefs::PluginPrefs,
) -> PluginGroups {
    plugins_by_group(
        plugins,
        &Grouping {
            labels: &EFFECT_TYPE_LABELS,
            group_of: &|p| {
                if prefs.kind_of(p) == HostedKind::MidiEffect {
                    0
                } else {
                    prefs.effect_group_of(p).index() + 1
                }
            },
        },
    )
}

/// The "From web" section's rows: the catalogue entries of the tab's kind that still have
/// something to do, the editor's picks apart from the rest.
pub(super) struct WebRows<'a> {
    pub(super) picks: &'a [Row],
    pub(super) others: &'a [Row],
}

/// One entry point of a tab's tree (Native, Discovered, From web, Hidden, or a child of From
/// web): a collapsible header, open or closed by default. While a query is typed it is a
/// plain label instead and the saved open/closed state is left alone (a collapsed header
/// would hide matches), as the Samples tab does.
fn entry_point(
    ui: &mut egui::Ui,
    cx: &mut PluginListCtx<'_, '_>,
    id: impl std::hash::Hash + Copy,
    title: &str,
    searching: bool,
    default_open: bool,
    body: impl FnOnce(&mut egui::Ui, &mut PluginListCtx<'_, '_>),
) {
    if searching {
        ui.label(egui::RichText::new(title).weak());
        body(ui, cx);
    } else {
        fold_header(ui, cx, id, title, default_open, body);
    }
}

fn draw_web_rows(ui: &mut egui::Ui, rows: &[Row], cx: &mut PluginListCtx<'_, '_>) {
    let selected = cx.selected_web.map(str::to_string);
    for row in rows {
        cx.order
            .push(NavRow::new(NavItem::Web(row.id.clone()), cx.depth, None));
        draw_one(ui, row, &selected, cx.active, cx.web_intents, cx.dragging);
    }
}

/// A tab's tree in one scroll area: "Native" and "Discovered" (each flat or split into
/// collapsible groups by `section.grouped`), "From web" (editor's picks, all other) and the
/// flat "Hidden" list, in that order, each a collapsible entry point and a section only when
/// it has rows. A query lists the matches flat under plain headings in every section. A
/// group header's open/closed state is egui's persistent `CollapsingState` under an id
/// salted per tab and section, like a sample library's; a collapsed header draws no rows, so
/// keyboard navigation skips them. `draw_empty` runs when nothing at all is listed.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_plugin_tree(
    ui: &mut egui::Ui,
    tab_salt: &str,
    sections: &[PluginSection<'_>],
    group: &dyn Fn(&[AnyPluginInfo]) -> PluginGroups,
    web: &WebRows<'_>,
    hidden: &HiddenRows<'_>,
    filter: &str,
    draw_empty: impl FnOnce(&mut egui::Ui),
    cx: &mut PluginListCtx<'_, '_>,
) {
    let searching = search_active(filter);
    egui::ScrollArea::vertical()
        .id_salt(format!("{tab_salt}_scroll"))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let mut any = false;
            for section in sections {
                let shown: Vec<AnyPluginInfo> = filter_plugins(section.plugins, filter)
                    .into_iter()
                    .cloned()
                    .collect();
                if shown.is_empty() {
                    continue;
                }
                any = true;
                entry_point(
                    ui,
                    cx,
                    (tab_salt, "section", section.title),
                    section.title,
                    searching,
                    true,
                    |ui, cx| {
                        if searching || !section.grouped {
                            draw_plugin_rows(ui, shown, cx);
                            return;
                        }
                        draw_plugin_groups(
                            ui,
                            group(&shown),
                            &|label| category_header_id(tab_salt, section.title, label),
                            true,
                            cx,
                        );
                    },
                );
            }
            if !(web.picks.is_empty() && web.others.is_empty()) {
                any = true;
                entry_point(
                    ui,
                    cx,
                    (tab_salt, "from_web"),
                    "From web",
                    searching,
                    false,
                    |ui, cx| {
                        for (title, rows, open) in [
                            ("Editor's picks", web.picks, true),
                            ("All other", web.others, false),
                        ] {
                            if rows.is_empty() {
                                continue;
                            }
                            entry_point(
                                ui,
                                cx,
                                (tab_salt, "from_web", title),
                                title,
                                searching,
                                open,
                                |ui, cx| draw_web_rows(ui, rows, cx),
                            );
                        }
                    },
                );
            }
            if !hidden.is_empty_for(filter) {
                any = true;
                draw_hidden_section(ui, tab_salt, hidden, filter, cx);
            }
            if !any {
                draw_empty(ui);
            }
        });
}

/// A group header's id salt: per tab, so the Instruments and Effects tabs never share a
/// group's open/closed state.
fn category_header_id<'a>(tab_salt: &'a str, section: &'a str, group: &'a str) -> egui::Id {
    egui::Id::new(("plugin_category", tab_salt, section, group))
}

/// Forgets the row `draw_plugin_type_menu` under `id` had reached, for a menu opening afresh.
pub(in crate::ui) fn forget_type_menu_selection(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|d| d.remove::<Option<NavItem<AnyPluginInfo>>>(id.with("selected")));
}

/// The effects pane's Add menu: `plugins` as the Effects tab's type tree (`effect_type_groups`:
/// "MIDI" first, the effect groups after), collapsed, in one scroll area of at most
/// `max_height`; a query lists the matches flat across every type instead (`filter_plugins`).
/// The same rows as the Browser's, without drag or management menu and under their full names.
/// A click, or Enter on the row Up/Down reached (the first match while a query is typed),
/// returns the plugin. The row Up/Down reached is kept in egui's memory under `id`.
pub(in crate::ui) fn draw_plugin_type_menu(
    ui: &mut egui::Ui,
    id: egui::Id,
    plugins: &[AnyPluginInfo],
    prefs: &crate::plugin_prefs::PluginPrefs,
    filter: &str,
    max_height: f32,
) -> Option<AnyPluginInfo> {
    let searching = search_active(filter);
    let selected_id = id.with("selected");
    let mut selected: Option<NavItem<AnyPluginInfo>> = ui
        .data(|d| d.get_temp::<Option<NavItem<AnyPluginInfo>>>(selected_id))
        .flatten();
    let (mut order, mut select, mut activate) = (Vec::new(), None, None);
    let (mut dragging, mut web_intents) = (None, Vec::new());
    let (current, current_group) = match &selected {
        Some(NavItem::Item(p)) => (Some(p.clone()), None),
        Some(NavItem::Group(id)) => (None, Some(*id)),
        _ => (None, None),
    };
    let mut select_group = None;
    let mut cx = PluginListCtx {
        selected: current.as_ref(),
        active: true,
        dragging: &mut dragging,
        order: &mut order,
        depth: 0,
        selected_group: current_group,
        select_group: &mut select_group,
        select: &mut select,
        activate: &mut activate,
        env: None,
        web_intents: &mut web_intents,
        selected_web: None,
    };
    egui::ScrollArea::vertical()
        .id_salt(id.with("scroll"))
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if searching {
                let found: Vec<AnyPluginInfo> = filter_plugins(plugins, filter)
                    .into_iter()
                    .cloned()
                    .collect();
                if found.is_empty() {
                    ui.weak("No matches.");
                }
                draw_plugin_rows(ui, found, &mut cx);
            } else if plugins.is_empty() {
                ui.weak("No effects found.");
            } else {
                draw_plugin_groups(
                    ui,
                    effect_type_groups(plugins, prefs),
                    &|label| id.with(("type", label)),
                    false,
                    &mut cx,
                );
            }
        });
    if let Some(group) = select_group {
        selected = Some(NavItem::Group(group));
    }
    // The search field holds the keyboard: Left and Right move its caret once it has text.
    let keys = BrowserKeys {
        arrows: true,
        enter: true,
        sideways: filter.is_empty(),
    };
    let nav = handle_tree_navigation(ui.ctx(), &order, &mut selected, keys);
    if let Some((NavItem::Group(group), open)) = nav.fold {
        set_group_open(ui.ctx(), group, open);
    }
    ui.data_mut(|d| d.insert_temp(selected_id, selected.clone()));
    let from_enter = || match selected {
        Some(item) if order.iter().any(|r| r.key == item) => Some(item),
        _ => searching
            .then(|| order.first().map(|r| r.key.clone()))
            .flatten(),
    };
    activate.or_else(|| match nav.enter.then(from_enter).flatten() {
        Some(NavItem::Item(p)) => Some(p),
        _ => None,
    })
}
