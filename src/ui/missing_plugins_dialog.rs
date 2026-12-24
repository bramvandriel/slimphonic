//! The dialog an open shows when the song has plugins that are not running: one row per
//! plugin with what can be done about it. A read-only view in, an action out; which plugins
//! it lists is decided by `app_missing.rs`.

use eframe::egui;

use super::file_browser::open_url;
use super::web_tab::{apply, row_status, state_label, RowAction};
use super::widgets::{modal_window, pill_button};
use crate::app_web_catalog::{EntryStatus, JobState};
use crate::missing_plugin::MissingReason;
use crate::plugin_format::PluginFormat;
use crate::plugin_source::PluginSource;
use crate::texts;
use crate::SlimphonicApp;

const COLUMNS: [f32; 2] = [200.0, 260.0];
const ROW_HEIGHT: f32 = 24.0;
const ROWS_SHOWN: f32 = 10.0;

/// One plugin the dialog lists, taken at the opening so a row that is back stays.
#[derive(Clone)]
pub(crate) struct ListedPlugin {
    pub source: PluginSource,
    pub name: String,
    /// How many slots it was missing in.
    pub places: usize,
}

pub(crate) struct MissingPluginsDialog {
    pub plugins: Vec<ListedPlugin>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RowButton {
    Install,
    InstallAgain,
    Website,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum MissingPluginsAction {
    Install(String),
    Website(String),
    Continue,
}

struct Row {
    name: String,
    status: String,
    button: Option<(RowButton, String)>,
}

struct View {
    rows: Vec<Row>,
    /// A listed job runs: its progress is read each frame.
    waiting: bool,
}

/// What a row knows about its plugin.
pub(crate) struct RowFacts<'a> {
    /// No slot lacks it any more.
    pub back: bool,
    pub did_not_start: Option<&'a str>,
    /// The entry that lists it, with the format the catalogue installs it in.
    pub entry: Option<(EntryStatus<'a>, Option<PluginFormat>)>,
    pub format: PluginFormat,
    /// The scan has it.
    pub scanned: bool,
}

/// The status and button of a row: the first line that fits.
pub(crate) fn status_and_button(facts: &RowFacts) -> (String, Option<RowButton>) {
    use RowButton::*;
    let say = |key: &str| texts::text(key).to_string();
    let words = |status: &EntryStatus| match state_label(status) {
        (label, Some(why)) if matches!(status, EntryStatus::Busy(_)) => format!("{label}: {why}"),
        (label, _) => label,
    };
    if facts.back {
        return (say("missing_plugins.back"), None);
    }
    if let Some(why) = facts.did_not_start {
        let line = texts::fill("missing_plugins.did_not_start", &[("reason", &why)]);
        return (line, None);
    }
    let Some((status, installs)) = &facts.entry else {
        return (say("missing_plugins.unknown"), None);
    };
    let ours = *installs == Some(facts.format);
    let other = installs.filter(|_| !ours);
    match status {
        EntryStatus::Busy(job) if job.is_active() => (words(status), None),
        EntryStatus::Busy(JobState::Failed(_) | JobState::Cancelled) => (
            words(status),
            Some(if ours { InstallAgain } else { Website }),
        ),
        EntryStatus::NotInstalled | EntryStatus::NeedsTool(_) if other.is_some() => {
            let label = other.map_or("", |f| f.spec().label);
            let line = texts::fill("missing_plugins.only_format", &[("format", &label)]);
            (line, Some(Website))
        }
        EntryStatus::NotInstalled if ours => (say("missing_plugins.available"), Some(Install)),
        EntryStatus::NeedsTool(tool) => {
            let line = texts::fill("missing_plugins.needs", &[("tool", tool)]);
            (line, Some(Website))
        }
        EntryStatus::LinkOnly(_) => (say("missing_plugins.maker"), Some(Website)),
        _ if facts.scanned => (say("missing_plugins.installed_reopen"), None),
        EntryStatus::Installed(_)
        | EntryStatus::InstalledBySystem(_)
        | EntryStatus::InstalledByUser { .. }
        | EntryStatus::UpdateAvailable { .. } => {
            (say("missing_plugins.without_plugin"), Some(Website))
        }
        _ => (words(status), None),
    }
}

fn view(app: &SlimphonicApp, dialog: &MissingPluginsDialog) -> View {
    let missing: Vec<_> = (app.missing_targets().into_iter())
        .filter_map(|target| app.missing_at(target))
        .collect();
    let mut waiting = false;
    let rows = (dialog.plugins.iter())
        .map(|plugin| {
            let id = plugin.source.identity();
            let slots: Vec<_> = missing
                .iter()
                .filter(|m| m.source.identity() == id)
                .collect();
            let did_not_start = slots.iter().find_map(|m| match &m.reason {
                MissingReason::FailedToStart { why } => Some(why.as_str()),
                _ => None,
            });
            let catalog = &app.web_catalog.catalog;
            let entry_id = super::plugin_facts::catalogue_id_of(catalog, &plugin.source);
            let entry = entry_id.as_ref().and_then(|id| {
                let entry = catalog.entry(id)?;
                let status = row_status(&app.web_catalog, id);
                waiting |= matches!(&status, EntryStatus::Busy(job) if job.is_active());
                Some((status, PluginFormat::chosen_for(entry)))
            });
            let (status, button) = status_and_button(&RowFacts {
                back: slots.is_empty(),
                did_not_start,
                entry,
                format: plugin.source.format(),
                scanned: app.scan_has(&plugin.source),
            });
            let mut name = plugin.name.clone();
            let twin = |p: &&ListedPlugin| p.name == plugin.name;
            if dialog.plugins.iter().filter(twin).count() > 1 {
                name = format!("{name} ({})", plugin.source.format().spec().label);
            }
            if plugin.places > 1 {
                name = texts::fill(
                    "missing_plugins.places",
                    &[("name", &name), ("count", &plugin.places)],
                );
            }
            Row {
                name,
                status,
                button: button.zip(entry_id),
            }
        })
        .collect();
    View { rows, waiting }
}

/// Draws the dialog. While an install question is open (`asking`), Escape is the question's.
fn draw(ctx: &egui::Context, view: &View, asking: bool) -> Option<MissingPluginsAction> {
    let escape = !asking && ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut action = escape.then_some(MissingPluginsAction::Continue);
    if view.waiting {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    let id = egui::Id::new("missing_plugins");
    modal_window(ctx, id, texts::text("missing_plugins.title")).show(ctx, |ui| {
        ui.set_width(COLUMNS[0] + COLUMNS[1] + 130.0);
        ui.label(texts::text("missing_plugins.intro"));
        ui.add_space(8.0);
        let cell = |ui: &mut egui::Ui, width: f32, text: egui::RichText| {
            ui.allocate_ui_with_layout(
                egui::vec2(width, ROW_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    ui.set_width(width);
                    ui.label(text);
                },
            );
        };
        ui.horizontal(|ui| {
            let heads = ["missing_plugins.col_plugin", "missing_plugins.col_status"];
            for (width, key) in COLUMNS.into_iter().zip(heads) {
                cell(ui, width, egui::RichText::new(texts::text(key)).weak());
            }
        });
        egui::ScrollArea::vertical()
            .max_height(ROWS_SHOWN * (ROW_HEIGHT + ui.spacing().item_spacing.y))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for row in &view.rows {
                    ui.horizontal(|ui| {
                        cell(ui, COLUMNS[0], egui::RichText::new(&row.name));
                        cell(ui, COLUMNS[1], egui::RichText::new(&row.status));
                        let Some((button, entry)) = &row.button else {
                            return;
                        };
                        let install = || MissingPluginsAction::Install(entry.clone());
                        let (key, asked) = match button {
                            RowButton::Install => ("missing_plugins.install", install()),
                            RowButton::InstallAgain => ("missing_plugins.install_again", install()),
                            RowButton::Website => (
                                "missing_plugins.website",
                                MissingPluginsAction::Website(entry.clone()),
                            ),
                        };
                        if pill_button(ui, texts::text(key)).clicked() {
                            action = Some(asked);
                        }
                    });
                }
            });
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if pill_button(ui, texts::text("missing_plugins.continue")).clicked() {
                action = Some(MissingPluginsAction::Continue);
            }
        });
    });
    action
}

impl SlimphonicApp {
    /// Once a frame, before the install question: that one reads Escape without taking it.
    pub(crate) fn draw_missing_plugins(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &self.dialogs.missing_plugins else {
            return;
        };
        let view = view(self, dialog);
        match draw(ctx, &view, self.web_tab.pending_download.is_some()) {
            None => {}
            Some(MissingPluginsAction::Continue) => self.dialogs.missing_plugins = None,
            Some(MissingPluginsAction::Install(id)) => apply(ctx, self, &id, RowAction::Install),
            Some(MissingPluginsAction::Website(id)) => {
                let entry = self.web_catalog.catalog.entry(&id);
                let url = entry.map(|e| {
                    let link = e.linux_install().and_then(|i| i.link_url.clone());
                    link.unwrap_or_else(|| e.homepage.clone())
                });
                if let Some(Err(message)) = url.map(|url| open_url(ctx, &url)) {
                    self.status.error(message);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
