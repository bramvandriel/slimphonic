//! Plugin rows: one row, its menu, the sections and category grouping, hidden and unloadable rows.

use super::*;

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

/// Starts the plugin drag (onto a track, the Filters & Effects pane or the track area) when
/// `response` begins one; shared by the Instruments/Effects rows and the Web tab's.
pub(in crate::ui) fn begin_plugin_drag(
    response: &egui::Response,
    plugin: &AnyPluginInfo,
    dragging: &mut Option<DragPayload>,
) {
    if response.drag_started() {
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

/// A row's hover text: the plugin's own, and who hid it if someone did.
pub(super) fn plugin_row_hover(plugin: &AnyPluginInfo, hidden_by: Option<HiddenBy>) -> String {
    match hidden_by {
        Some(by) => format!("{}\n{}", plugin.hover_text(), by.hover_note()),
        None => plugin.hover_text(),
    }
}

/// One draggable, selectable plugin row, shared by "Discovered" and
/// "Browse for more". A click selects (the caller updates its state);
/// the caller classifies the click with `list_click` for the tab's own
/// double-click action. The right-click menu is Hide/Unhide, a Category submenu for a
/// non-bundled instrument, plus Uninstall for a plugin the Web tab installed; the
/// Manual/Website/Support links live in the Web tab's inspector.
pub(super) fn plugin_row_ui(
    ui: &mut egui::Ui,
    plugin: &AnyPluginInfo,
    selected: bool,
    active: bool,
    dragging: &mut Option<DragPayload>,
    env: &mut PluginRowEnv<'_>,
) -> egui::Response {
    let hidden_by = env.catalog.prefs.hidden_by(plugin);
    let icon = if plugin.is_instrument() {
        icons::INSTRUMENT
    } else {
        icons::EFFECT
    };
    let response = selectable_row(ui, selected, active, |ui| {
        truncating_label(
            ui,
            format!("{icon} {}", plugin.name()),
            egui::Sense::click_and_drag(),
        )
        .on_hover_text(plugin_row_hover(plugin, hidden_by))
    });
    begin_plugin_drag(&response, plugin, dragging);
    response.context_menu(|ui| {
        let hide = hidden_by.is_none();
        // not a pill: menu entry
        if ui.button(if hide { "Hide" } else { "Unhide" }).clicked() {
            env.actions.hide = Some((plugin.key(), hide));
            ui.close_menu();
        }
        if plugin.is_instrument() && !is_native(plugin) {
            category_menu(ui, plugin, env);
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
                            .unwrap_or_else(|| "Removes the files its download placed".into()),
                    )
                    .clicked()
            {
                env.actions.uninstall = Some(record.catalog_id.clone());
                ui.close_menu();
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
    pub(super) order: &'a mut Vec<NavItem<AnyPluginInfo>>,
    pub(super) select: &'a mut Option<AnyPluginInfo>,
    pub(super) activate: &'a mut Option<AnyPluginInfo>,
    pub(super) env: &'a mut PluginRowEnv<'e>,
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
    pub(super) labels: &'a [&'a str],
    pub(super) group_of: &'a dyn Fn(&AnyPluginInfo) -> usize,
}

/// The Effects tab's groups: each plugin's `effect_group` in `CATEGORY_GROUPS`, "Other" last.
/// Only CLAP descriptors name a category.
pub(super) fn effect_group_of(plugin: &AnyPluginInfo) -> usize {
    let groups = crate::clap_host::CATEGORY_GROUPS;
    groups
        .iter()
        .position(|g| *g == plugin.effect_group())
        .unwrap_or(groups.len() - 1)
}

/// The rows of one plugin list, each appended to `order` in visual sequence.
fn draw_plugin_rows(
    ui: &mut egui::Ui,
    plugins: Vec<AnyPluginInfo>,
    cx: &mut PluginListCtx<'_, '_>,
) {
    for plugin in plugins {
        cx.order.push(NavItem::Item(plugin.clone()));
        let is_selected = cx.selected == Some(&plugin);
        let response = plugin_row_ui(ui, &plugin, is_selected, cx.active, cx.dragging, cx.env);
        match list_click(ui, egui::Id::new(("plugin_row", &plugin)), &response) {
            ListClick::Double => *cx.activate = Some(plugin),
            ListClick::Single => *cx.select = Some(plugin),
            ListClick::None => {}
        }
    }
}

/// The Category submenu: every category with the current one checked, and "Use default
/// (<label>)" while the user's own choice is set. Recorded, applied after the rows.
fn category_menu(ui: &mut egui::Ui, plugin: &AnyPluginInfo, env: &mut PluginRowEnv<'_>) {
    let prefs = &env.catalog.prefs;
    let current = prefs.category_of(plugin);
    let chosen = prefs.category_override(plugin);
    let default = prefs.default_category_of(plugin);
    ui.menu_button("Category", |ui| {
        for category in PluginCategory::ALL {
            // not a pill: Category submenu entry
            if ui.radio(category == current, category.label()).clicked() {
                env.actions.category = Some((plugin.key(), Some(category)));
                ui.close_menu();
            }
        }
        if chosen.is_some() {
            ui.separator();
            // not a pill: Category submenu entry
            if ui
                .button(format!("Use default ({})", default.label()))
                .clicked()
            {
                env.actions.category = Some((plugin.key(), None));
                ui.close_menu();
            }
        }
    });
}

/// One plugin-list section drawn flat (a header and a filtered, ranked list in its own
/// scroll area): every section of a tab while a query is typed, or when the tab lists
/// nothing. Every row is appended to `order` in visual sequence for keyboard nav.
pub(super) fn draw_plugin_list_section(
    ui: &mut egui::Ui,
    id_salt: &str,
    section: &PluginSection<'_>,
    filter: &str,
    draw_empty: impl FnOnce(&mut egui::Ui),
    cx: &mut PluginListCtx<'_, '_>,
) {
    let filtered: Vec<AnyPluginInfo> = filter_and_rank(section.plugins, filter, |p| p.name())
        .into_iter()
        .cloned()
        .collect();
    if filtered.is_empty() {
        // `draw_empty` decides whether to draw anything, header included:
        // an empty "Native" heading would read as a bug.
        draw_empty(ui);
        return;
    }
    ui.label(egui::RichText::new(section.title).weak());
    egui::ScrollArea::vertical()
        .id_salt(id_salt)
        // Default `auto_shrink` is `true` on both axes: the area (and so
        // its content's own `available_width()`, and where the vertical
        // scrollbar actually sits) shrinks to whatever's currently the
        // *widest row*, not the panel's real width -- so widening the
        // resizable Browser pane never gave a row's own `.truncate()`
        // any more room to work with, and the scrollbar drifted off the
        // panel's real right edge. Never shrink horizontally; still
        // shrink vertically, same as any ordinary scrollable list.
        .auto_shrink([false, true])
        .show(ui, |ui| draw_plugin_rows(ui, filtered, cx));
}

/// The "Hidden" section after "Native" and "Discovered": one flat list under a header that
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
    let shown: Vec<AnyPluginInfo> = filter_and_rank(hidden.plugins, filter, |p| p.name())
        .into_iter()
        .cloned()
        .collect();
    let failed = filter_and_rank(hidden.unloadable, filter, |p| &p.name);
    if shown.is_empty() && failed.is_empty() {
        return;
    }
    let rows = |ui: &mut egui::Ui| {
        draw_plugin_rows(ui, shown, cx);
        draw_unloadable_rows(ui, &failed);
    };
    if search_active(filter) {
        ui.label(egui::RichText::new("Hidden").weak());
        rows(ui);
    } else {
        egui::CollapsingHeader::new("Hidden")
            .id_salt((id_salt, "hidden"))
            .default_open(false)
            .show(ui, rows);
    }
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
    pub(super) fn is_empty(&self) -> bool {
        self.plugins.is_empty() && self.unloadable.is_empty()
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

/// `plugins` split into `grouping`'s groups in one pass: listed order, empty groups left
/// out, each plugin keeping its place in `plugins` within its group.
pub(super) fn plugins_by_group<'l>(
    plugins: &[AnyPluginInfo],
    grouping: &Grouping<'l>,
) -> Vec<(&'l str, Vec<AnyPluginInfo>)> {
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

/// A tab's "Native" and "Discovered" sections in one scroll area, each either flat or split
/// into collapsible groups (`section.grouped`). A group header's open/closed state is egui's
/// persistent `CollapsingState` under an id salted per tab and section, like a sample
/// library's; a collapsed group draws no rows, so keyboard navigation skips them. The flat
/// "Hidden" section closes the same scroll area.
pub(super) fn draw_grouped_plugin_sections(
    ui: &mut egui::Ui,
    tab_salt: &str,
    sections: &[PluginSection<'_>],
    grouping: &Grouping<'_>,
    hidden: &HiddenRows<'_>,
    cx: &mut PluginListCtx<'_, '_>,
) {
    egui::ScrollArea::vertical()
        .id_salt(format!("{tab_salt}_scroll"))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for section in sections {
                if section.plugins.is_empty() {
                    continue;
                }
                ui.label(egui::RichText::new(section.title).weak());
                if !section.grouped {
                    draw_plugin_rows(ui, section.plugins.to_vec(), cx);
                    continue;
                }
                for (group, members) in plugins_by_group(section.plugins, grouping) {
                    egui::CollapsingHeader::new(group)
                        .id_salt(category_header_id(tab_salt, section.title, group))
                        .default_open(true)
                        .show(ui, |ui| draw_plugin_rows(ui, members, cx));
                }
            }
            draw_hidden_section(ui, tab_salt, hidden, "", cx);
        });
}

/// A group header's id salt: per tab, so the Instruments and Effects tabs never share a
/// group's open/closed state.
fn category_header_id<'a>(tab_salt: &'a str, section: &'a str, group: &'a str) -> egui::Id {
    egui::Id::new(("plugin_category", tab_salt, section, group))
}
