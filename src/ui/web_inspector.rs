//! The Web catalogue's inspector: one entry's details in its own OS window, opened from a
//! row's "Details…" or a double-click on an installed row. Reads the catalogue and
//! `WebCatalog::status_of` every frame (so a running download shows live) and acts only
//! through `web_tab::apply`, like the row menu does. Closing never cancels a job.
//!
//! `plans/20261009.WebPluginCatalog.md` section 2.6.

use super::file_browser::open_url;
use super::web_tab::{
    apply, download_fraction, draw_download_bar, format_size, row_actions, row_status, state_label,
    RowAction,
};
use super::widgets::dialog_viewport;
use super::window_placement::EditorWindow;
use crate::app_web_catalog::{EntryStatus, GitHubView, JobState, RefreshState};
use crate::texts;
use crate::theme;
use crate::ui::icons;
use crate::web_catalog::manifest::{Archive, Entry, PluginKind};
use crate::SlimphonicApp;

const SIZE: egui::Vec2 = egui::vec2(420.0, 560.0);
const IMAGE_SIDE: f32 = 96.0;

/// One button of the inspector's bottom row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum InspectorButton {
    Install,
    Update,
    Cancel,
    Uninstall,
    Dismiss,
    Forget,
    OpenLink,
    Homepage,
    Source,
    Close,
}

impl InspectorButton {
    fn label(self) -> &'static str {
        match self {
            InspectorButton::Install => "Install",
            InspectorButton::Update => "Update",
            InspectorButton::Cancel => "Cancel",
            InspectorButton::Uninstall => "Uninstall",
            InspectorButton::Dismiss => "Dismiss",
            InspectorButton::Forget => "Try again",
            InspectorButton::OpenLink => "Open download page",
            InspectorButton::Homepage => "Homepage",
            InspectorButton::Source => "Source",
            InspectorButton::Close => "Close",
        }
    }

    /// The row action behind it, for the buttons the row menu has too.
    fn row_action(self) -> Option<RowAction> {
        Some(match self {
            InspectorButton::Install => RowAction::Install,
            InspectorButton::Update => RowAction::Update,
            InspectorButton::Cancel => RowAction::Cancel,
            InspectorButton::Uninstall => RowAction::Uninstall,
            InspectorButton::Dismiss => RowAction::Dismiss,
            InspectorButton::Forget => RowAction::Forget,
            InspectorButton::OpenLink => RowAction::OpenLink,
            InspectorButton::Homepage => RowAction::OpenHomepage,
            InspectorButton::Source | InspectorButton::Close => return None,
        })
    }
}

/// The buttons for this state, in order: the row menu's actions (derived from the same
/// function, so the two never disagree), then Source when there is source code, then Close.
pub(super) fn inspector_buttons(status: &EntryStatus, has_source: bool) -> Vec<InspectorButton> {
    let mut out: Vec<InspectorButton> = row_actions(status)
        .into_iter()
        .map(|a| match a {
            RowAction::Install => InspectorButton::Install,
            RowAction::Update => InspectorButton::Update,
            RowAction::Cancel => InspectorButton::Cancel,
            RowAction::Uninstall => InspectorButton::Uninstall,
            RowAction::Dismiss => InspectorButton::Dismiss,
            RowAction::Forget => InspectorButton::Forget,
            RowAction::OpenLink => InspectorButton::OpenLink,
            RowAction::OpenHomepage => InspectorButton::Homepage,
        })
        .collect();
    if has_source {
        out.push(InspectorButton::Source);
    }
    out.push(InspectorButton::Close);
    out
}

/// "Free, closed source; downloaded from TAL Software (tal-software.com)": what a closed-source
/// entry is, and whose server it comes from. `None` for open source.
pub(super) fn closed_source_line(entry: &Entry) -> Option<String> {
    if !entry.is_closed_source() {
        return None;
    }
    let link_only = entry
        .host_install()
        .is_some_and(|i| i.kind == crate::web_catalog::manifest::InstallKind::ManualLink);
    let verb = if link_only {
        "download it from"
    } else {
        "downloaded from"
    };
    Some(match entry.download_host() {
        Some(host) => format!("Free, closed source; {verb} {} ({host})", entry.vendor),
        None => format!("Free, closed source; {verb} {}", entry.vendor),
    })
}

/// A stable window key per catalogue entry (`EditorWindow` keys are numbers).
pub(super) fn placement_key(catalog_id: &str) -> EditorWindow {
    EditorWindow::WebInspector(egui::Id::new(("web_inspector", catalog_id)).value())
}

fn viewport_id(catalog_id: &str) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("web_inspector", catalog_id))
}

/// "installed 1.3.4, 1.3.5 available" / "installed 1.3.4" / the catalogue's version.
pub(super) fn version_line(entry: &Entry, status: &EntryStatus) -> Option<String> {
    match status {
        EntryStatus::UpdateAvailable { installed, latest } => Some(format!(
            "installed {}, {latest} available",
            installed.version
        )),
        EntryStatus::Installed(r) | EntryStatus::RestartToLoad(r) => {
            Some(format!("installed {}", r.version))
        }
        _ => entry.host_install().and_then(|i| i.version.clone()),
    }
}

fn archive_label(archive: Archive) -> Option<&'static str> {
    Some(match archive {
        Archive::TarGz | Archive::Tgz => "tar.gz",
        Archive::TarXz => "tar.xz",
        Archive::Zip => "zip",
        Archive::SevenZ => "7z",
        Archive::Deb => "deb",
        Archive::None => return None,
    })
}

/// "CLAP · VST3", and which one gets installed when both exist.
pub(super) fn formats_line(entry: &Entry) -> String {
    let listed: Vec<&str> = crate::plugin_format::PluginFormat::catalogue_formats()
        .filter(|f| f.in_entry(entry).is_some())
        .map(|f| f.spec().label)
        .collect();
    match listed.as_slice() {
        [first, _, ..] => format!("{} (installs the {first})", listed.join(" · ")),
        _ => listed.join(" · "),
    }
}

/// Everything the user should be warned about, in the order shown.
pub(super) fn warnings(entry: &Entry, status: &EntryStatus) -> Vec<String> {
    let mut out = Vec::new();
    if entry.experimental {
        out.push("Alpha build: it may crash or change between releases.".to_string());
    }
    if entry.rolling_tag {
        out.push(
            "Rolling release: the checksum may go stale until the catalogue is updated."
                .to_string(),
        );
    }
    if let Some(install) = entry.host_install() {
        out.extend(install.distro_hint.clone());
        out.extend(install.post_install_notes.clone());
    }
    match status {
        EntryStatus::NeedsTool(tool) => out.push(format!("Needs {tool} installed to unpack.")),
        EntryStatus::Quarantined(why) => {
            out.push(
                "Its file stopped the app while loading last time, so it is skipped.".to_string(),
            );
            out.extend(why.map(|why| format!("Checked again at start-up, it {why}.")));
        }
        EntryStatus::RestartToLoad(_) => {
            out.push("Restart Slimphonic to load the new files.".to_string())
        }
        EntryStatus::Busy(JobState::Failed(reason)) => out.push(format!("Failed: {reason}")),
        _ => {}
    }
    out
}

fn kind_label(kind: PluginKind) -> &'static str {
    match kind {
        PluginKind::Instrument => "Instrument",
        PluginKind::Effect => "Effect",
        PluginKind::Both => "Instrument + effect",
        PluginKind::MidiEffect => "MIDI effect",
    }
}

fn chip(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(ui.visuals().widgets.noninteractive.weak_bg_fill)
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| ui.label(egui::RichText::new(text).small().weak()));
}

/// What the inspector shows beyond the manifest: the fetched picture and the live numbers.
pub(super) struct Extras {
    texture: Option<egui::TextureHandle>,
    /// Why there is no picture, when the fetch failed.
    image_failure: Option<String>,
    github: GitHubView,
    /// What an Install would download now.
    download: Option<u64>,
}

/// What a click in the content asked for.
#[derive(Default)]
pub(super) struct Clicks {
    open_license: bool,
    refresh_github: bool,
}

/// The entry's picture, fitted into the square; the accent square with the name's initial
/// while it loads or when there is none.
fn entry_image(ui: &mut egui::Ui, name: &str, extras: &Extras) {
    let (rect, response) =
        ui.allocate_exact_size(egui::Vec2::splat(IMAGE_SIDE), egui::Sense::hover());
    if let Some(texture) = &extras.texture {
        let size = texture.size_vec2();
        let fitted = size * (IMAGE_SIDE / size.max_elem().max(1.0));
        let target = egui::Rect::from_center_size(rect.center(), fitted);
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter()
            .image(texture.id(), target, uv, egui::Color32::WHITE);
        return;
    }
    if let Some(why) = &extras.image_failure {
        response.on_hover_text(why);
    }
    placeholder_image(ui, rect, name);
}

/// The accent square with the name's initial.
fn placeholder_image(ui: &mut egui::Ui, rect: egui::Rect, name: &str) {
    let accent = theme::palette().daw_accent;
    ui.painter()
        .rect_filled(rect, 8.0, accent.gamma_multiply(0.35));
    let initial = name
        .chars()
        .next()
        .map_or(String::new(), |c| c.to_uppercase().to_string());
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial,
        egui::FontId::proportional(IMAGE_SIDE * 0.5),
        accent,
    );
}

fn field(ui: &mut egui::Ui, label: &str, value: impl Into<String>) {
    ui.horizontal_wrapped(|ui| {
        ui.weak(label);
        ui.add(egui::Label::new(value.into()).selectable(true));
    });
}

/// Draws the scrolling content; what was clicked.
pub(super) fn draw_content(
    ui: &mut egui::Ui,
    entry: &Entry,
    status: &EntryStatus,
    extras: &Extras,
) -> Clicks {
    let mut clicks = Clicks::default();
    ui.horizontal(|ui| {
        entry_image(ui, &entry.name, extras);
        ui.vertical(|ui| {
            ui.heading(&entry.name);
            ui.weak(&entry.vendor);
            let (label, hover) = state_label(status);
            let response = ui.label(label);
            if let Some(hover) = hover {
                response.on_hover_text(hover);
            }
        });
    });
    if let Some(fraction) = download_fraction(status) {
        draw_download_bar(ui, fraction);
    }
    ui.add_space(6.0);

    ui.horizontal_wrapped(|ui| {
        chip(ui, kind_label(entry.kind));
        for feature in entry.formats.clap.iter().flat_map(|c| &c.features) {
            chip(ui, feature);
        }
    });
    ui.add_space(4.0);
    if let Some(version) = version_line(entry, status) {
        field(ui, "Version", version);
    }
    ui.horizontal_wrapped(|ui| {
        ui.weak("Licence");
        if ui
            .link(&entry.license.spdx)
            .on_hover_text(&entry.license.url)
            .clicked()
        {
            clicks.open_license = true;
        }
    });
    if let Some(line) = closed_source_line(entry) {
        ui.horizontal_wrapped(|ui| {
            super::web_tab::closed_source_badge(ui);
            ui.label(line);
        });
    }
    field(ui, "Formats", formats_line(entry));
    if let Some(install) = entry.host_install() {
        let mut parts = Vec::new();
        if let Some(bytes) = extras.download {
            parts.push(format_size(bytes));
        }
        parts.extend(archive_label(install.archive).map(str::to_string));
        if !parts.is_empty() {
            field(ui, "Download", parts.join(" · "));
        }
    }
    ui.separator();
    ui.add(egui::Label::new(&entry.description).selectable(true));

    if entry.score.editors_pick {
        ui.add_space(6.0);
        ui.strong(format!("Editor's pick {}", icons::STAR));
    }
    if !entry.score.note.is_empty() {
        ui.add(egui::Label::new(&entry.score.note).selectable(true));
    }
    if let Some(tested) = &entry.score.tested_with {
        field(ui, "Tested with", tested.clone());
    }
    if let Some(github) = &entry.github {
        ui.add_space(6.0);
        let snap = extras.github.live.as_ref().unwrap_or(&github.snapshot);
        let mut parts = Vec::new();
        if let Some(stars) = snap.stars {
            parts.push(format!("{stars} stars"));
        }
        parts.push(format!("latest release {}", snap.latest_release));
        if let Some(pushed) = &snap.pushed_at {
            parts.push(format!("last push {pushed}"));
        }
        field(ui, "GitHub", parts.join(" · "));
        ui.horizontal(|ui| {
            ui.weak(format!("as of {}", snap.at));
            clicks.refresh_github = refresh_button(ui, extras.github.refresh);
        });
        if let Some(error) = &extras.github.error {
            let colour = ui.visuals().warn_fg_color;
            ui.add(egui::Label::new(egui::RichText::new(error).color(colour)));
        }
    }
    if matches!(status, EntryStatus::LinkOnly(_)) {
        ui.add_space(6.0);
        ui.label("Slimphonic does not download this one: its own page has the installer.");
    }
    let warns = warnings(entry, status);
    if !warns.is_empty() {
        ui.add_space(6.0);
        let colour = ui.visuals().warn_fg_color;
        for warn in warns {
            ui.add(egui::Label::new(
                egui::RichText::new(format!("{} {warn}", icons::WARNING)).color(colour),
            ));
        }
    }
    clicks
}

/// "refreshed 3 h ago" for the disabled button's hover text.
pub(super) fn ago_text(ago: std::time::Duration) -> String {
    let minutes = ago.as_secs() / 60;
    let hours = minutes / 60;
    match minutes {
        0 => texts::text("plugin_manager.refreshed_now").into(),
        1..=59 => texts::fill("plugin_manager.refreshed_minutes", &[("minutes", &minutes)]),
        _ => texts::fill("plugin_manager.refreshed_hours", &[("hours", &hours)]),
    }
}

/// The Refresh button; true when it was clicked (it is disabled while fetching and for a day
/// after a fetch).
fn refresh_button(ui: &mut egui::Ui, state: RefreshState) -> bool {
    let disabled_hover = match state {
        RefreshState::Ready => None,
        RefreshState::Fetching => Some(texts::text("plugin_manager.refresh_fetching").to_string()),
        RefreshState::Refreshed(ago) => Some(ago_text(ago)),
    };
    let response = super::widgets::pill_button_enabled(ui, "Refresh", disabled_hover.is_none());
    match disabled_hover {
        None => response
            .on_hover_text(texts::text("plugin_manager.refresh"))
            .clicked(),
        Some(text) => {
            response.on_disabled_hover_text(text);
            false
        }
    }
}

/// The bottom row; the clicked button, if any.
pub(super) fn draw_buttons(
    ui: &mut egui::Ui,
    entry: &Entry,
    buttons: &[InspectorButton],
    uninstall_note: Option<&str>,
) -> Option<InspectorButton> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        for &button in buttons {
            let label = match button {
                InspectorButton::OpenLink => entry
                    .host_install()
                    .and_then(|i| i.link_label.clone())
                    .unwrap_or_else(|| button.label().to_string()),
                _ => button.label().to_string(),
            };
            let mut response = super::widgets::pill_button(ui, &label);
            if let (InspectorButton::Uninstall, Some(note)) = (button, uninstall_note) {
                response = response.on_hover_text(note);
            }
            if response.clicked() {
                clicked = Some(button);
            }
        }
    });
    clicked
}

/// Runs a button: the shared row actions through `apply`, Source and Close here.
pub(super) fn run_button(
    ctx: &egui::Context,
    app: &mut SlimphonicApp,
    id: &str,
    button: InspectorButton,
) {
    match button {
        InspectorButton::Close => app.web_tab.inspector = None,
        InspectorButton::Source => {
            let url = app
                .web_catalog
                .catalog
                .entry(id)
                .and_then(|e| e.source.clone());
            if let Some(Err(message)) = url.map(|u| open_url(ctx, &u)) {
                app.status.error(message);
            }
        }
        other => {
            if let Some(action) = other.row_action() {
                apply(ctx, app, id, action);
            }
        }
    }
}

impl SlimphonicApp {
    /// The entry's picture and live GitHub numbers, and whether either is still on its way.
    pub(super) fn entry_extras(&mut self, ctx: &egui::Context, id: &str) -> (Extras, bool) {
        let (texture, image_failure) = self.web_catalog.image_for(ctx, id);
        let github = self.web_catalog.github_view(id);
        let waiting =
            self.web_catalog.image_loading(id) || github.refresh == RefreshState::Fetching;
        let extras = Extras {
            texture,
            image_failure,
            github,
            download: self
                .web_catalog
                .catalog
                .entry(id)
                .and_then(|e| self.web_catalog.download_bytes(e)),
        };
        (extras, waiting)
    }

    /// What a click in an entry's details asked for: a GitHub refresh, the licence page.
    pub(super) fn apply_entry_clicks(
        &mut self,
        ctx: &egui::Context,
        entry: &Entry,
        clicks: &Clicks,
    ) {
        if clicks.refresh_github {
            self.web_catalog.refresh_github(&entry.catalog_id);
        }
        if clicks.open_license {
            if let Err(message) = open_url(ctx, &entry.license.url) {
                self.status.error(message);
            }
        }
    }

    /// Draws the open inspector, if any, as its own native window; mirrors
    /// `draw_automation_editor_windows`.
    pub(crate) fn draw_web_inspector(&mut self, ctx: &egui::Context) {
        let Some(id) = self.web_tab.inspector.clone() else {
            return;
        };
        let Some(entry) = self.web_catalog.catalog.entry(&id).cloned() else {
            self.web_tab.inspector = None;
            return;
        };
        let viewport = viewport_id(&id);
        let key = placement_key(&id);
        let builder = egui::ViewportBuilder::default()
            .with_title(format!("{} - plugin details", entry.name))
            .with_inner_size(SIZE)
            .with_min_inner_size(egui::vec2(320.0, 320.0))
            .with_resizable(true)
            .with_active(true);
        let builder = self.window_placements.place(builder, key, viewport, SIZE);

        let (extras, waiting) = self.entry_extras(ctx, &id);
        let status = row_status(&self.web_catalog, &id);
        let buttons = inspector_buttons(&status, entry.source.is_some());
        let uninstall_note = self.web_catalog.uninstall_note(&id);
        let running = matches!(&status, EntryStatus::Busy(job) if job.is_active());
        let mut clicked = None;
        let mut clicks = Clicks::default();
        let placements = &mut self.window_placements;
        let outcome = dialog_viewport(ctx, viewport, builder, |ui| {
            let ctx = &ui.ctx().clone();
            placements.observe(key, ctx.input(|i| i.viewport().outer_rect).map(|r| r.min));
            if running || waiting {
                // The job's progress is read from the catalogue each frame.
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            egui::Panel::bottom("web_inspector_buttons").show_inside(ui, |ui| {
                ui.add_space(4.0);
                clicked = draw_buttons(ui, &entry, &buttons, uninstall_note.as_deref());
                ui.add_space(4.0);
            });
            egui::CentralPanel::default().show_inside(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| clicks = draw_content(ui, &entry, &status, &extras));
            });
        });
        let close = outcome.close;

        self.apply_entry_clicks(ctx, &entry, &clicks);
        if let Some(button) = clicked {
            run_button(ctx, self, &id, button);
        }
        if close {
            self.web_tab.inspector = None;
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::settings::Record;
    use crate::web_catalog::tools::Tool;
    use InspectorButton::*;

    fn record(version: &str) -> Record {
        Record {
            catalog_id: "x".into(),
            version: version.into(),
            files: Vec::new(),
            installed_at: 0,
            data_dirs: Vec::new(),
            data_files: None,
            content: None,
        }
    }

    fn first_entry() -> Entry {
        crate::web_catalog::manifest::Catalog::embedded(&mut Default::default()).plugins[0].clone()
    }

    #[test]
    fn the_formats_line_names_each_listed_format_and_the_one_installed() {
        let catalog = crate::web_catalog::manifest::Catalog::embedded(&mut Default::default());
        let line_of = |clap: bool, vst3: bool| {
            catalog
                .plugins
                .iter()
                .find(|e| e.formats.clap.is_some() == clap && e.formats.vst3.is_some() == vst3)
                .map(formats_line)
        };
        assert_eq!(
            line_of(true, true).as_deref(),
            Some("CLAP · VST3 (installs the CLAP)")
        );
        assert_eq!(line_of(true, false).as_deref(), Some("CLAP"));
        assert_eq!(line_of(false, true).as_deref(), Some("VST3"));
    }

    #[test]
    fn buttons_follow_the_state_and_always_end_with_source_and_close() {
        let r = record("1");
        let upd = EntryStatus::UpdateAvailable {
            installed: &r,
            latest: "2",
        };
        let job = |j: &JobState| inspector_buttons(&EntryStatus::Busy(j), true);
        let check = |status: &EntryStatus, head: &[InspectorButton]| {
            let got = inspector_buttons(status, true);
            let (body, end) = got.split_at(got.len() - 2);
            assert_eq!(end, [Source, Close], "{status:?}");
            assert_eq!(body, head, "{status:?}");
        };
        check(&EntryStatus::NotInstalled, &[Install, Homepage]);
        check(&EntryStatus::Installed(&r), &[Uninstall, Homepage]);
        check(&upd, &[Update, Uninstall, Homepage]);
        check(&EntryStatus::RestartToLoad(&r), &[Uninstall, Homepage]);
        check(
            &EntryStatus::Quarantined(None),
            &[Forget, Uninstall, Homepage],
        );
        check(&EntryStatus::LinkOnly("u"), &[OpenLink, Homepage]);
        check(&EntryStatus::InstalledBySystem("/x".into()), &[Homepage]);
        check(
            &EntryStatus::InstalledByUser {
                path: "/x".into(),
                version: None,
            },
            &[Homepage],
        );
        check(&EntryStatus::NeedsTool(Tool::SevenZ), &[Homepage]);
        for running in [
            JobState::Queued,
            JobState::Downloading { bytes: 1, total: 2 },
            JobState::Verifying,
            JobState::Extracting,
            JobState::Probing,
            JobState::Placing,
        ] {
            assert_eq!(job(&running), [Cancel, Homepage, Source, Close]);
        }
        assert_eq!(job(&JobState::Uninstalling), [Homepage, Source, Close]);
        for ended in [JobState::Failed("x".into()), JobState::Cancelled] {
            assert_eq!(job(&ended), [Install, Dismiss, Homepage, Source, Close]);
        }
    }

    #[test]
    fn a_closed_source_entry_says_so_and_has_no_source_button() {
        let catalog = crate::web_catalog::manifest::Catalog::embedded(&mut Default::default());
        let tal = catalog.entry("tal-noisemaker").unwrap();
        assert_eq!(
            closed_source_line(tal).unwrap(),
            "Free, closed source; downloaded from TAL Software (tal-software.com)"
        );
        assert_eq!(closed_source_line(&first_entry()), None);
        let buttons = inspector_buttons(&EntryStatus::NotInstalled, tal.source.is_some());
        assert_eq!(buttons, [Install, Homepage, Close]);
    }

    #[test]
    fn the_version_line_names_both_versions_on_an_update() {
        let entry = first_entry();
        let r = record("1.3.4");
        let upd = EntryStatus::UpdateAvailable {
            installed: &r,
            latest: "1.3.5",
        };
        assert_eq!(
            version_line(&entry, &upd).unwrap(),
            "installed 1.3.4, 1.3.5 available"
        );
        assert_eq!(
            version_line(&entry, &EntryStatus::Installed(&r)).unwrap(),
            "installed 1.3.4"
        );
        assert_eq!(
            version_line(&entry, &EntryStatus::NotInstalled),
            entry.host_install().unwrap().version
        );
    }

    #[test]
    fn warnings_cover_alpha_rolling_and_the_installs_own_notes() {
        let mut entry = first_entry();
        entry.experimental = true;
        entry.rolling_tag = true;
        for i in entry.install.values_mut() {
            i.distro_hint = Some("apt install foo".into());
            i.post_install_notes = Some("Restart your session.".into());
        }
        let w = warnings(&entry, &EntryStatus::Quarantined(None));
        assert_eq!(w.len(), 5, "{w:?}");
        assert!(w[0].contains("Alpha") && w[1].contains("Rolling"), "{w:?}");
        assert!(w.contains(&"apt install foo".to_string()));
        assert!(w.contains(&"Restart your session.".to_string()));
    }

    fn app() -> (egui::Context, SlimphonicApp) {
        let ctx = crate::fonts::context();
        let app = SlimphonicApp::new(ctx.clone(), None, None);
        (ctx, app)
    }

    fn frame(ctx: &egui::Context, app: &mut SlimphonicApp) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 1000.0),
            )),
            ..Default::default()
        };
        crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_web_inspector(ctx)
        })
    }

    #[test]
    fn the_inspector_draws_for_every_embedded_entry() {
        let (ctx, mut app) = app();
        let ids: Vec<String> = app
            .web_catalog
            .catalog
            .plugins
            .iter()
            .map(|e| e.catalog_id.clone())
            .collect();
        assert!(!ids.is_empty());
        for id in ids {
            app.web_tab.inspector = Some(id.clone());
            let output = frame(&ctx, &mut app);
            assert!(!output.shapes.is_empty(), "{id} drew nothing");
            assert_eq!(app.web_tab.inspector.as_deref(), Some(id.as_str()));
        }
    }

    #[test]
    fn the_homepage_and_source_buttons_queue_their_urls() {
        let (ctx, mut app) = app();
        let entry = first_entry();
        for (button, url) in [
            (Homepage, entry.homepage.clone()),
            (Source, entry.source.clone().unwrap()),
        ] {
            let output = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                let ctx = &ui.ctx().clone();
                run_button(ctx, &mut app, &entry.catalog_id, button)
            });
            let opened = output
                .platform_output
                .commands
                .iter()
                .find_map(|command| match command {
                    egui::OutputCommand::OpenUrl(open) => Some(open),
                    _ => None,
                })
                .expect("a url was queued");
            assert_eq!(opened.url, url);
            assert!(opened.new_tab);
        }
    }

    #[test]
    fn opening_another_entry_replaces_the_inspector_and_close_clears_it() {
        let (ctx, mut app) = app();
        let ids: Vec<String> = app
            .web_catalog
            .catalog
            .plugins
            .iter()
            .take(2)
            .map(|e| e.catalog_id.clone())
            .collect();
        assert_eq!(ids.len(), 2);
        app.web_tab.inspector = Some(ids[0].clone());
        frame(&ctx, &mut app);
        app.web_tab.inspector = Some(ids[1].clone());
        frame(&ctx, &mut app);
        assert_eq!(app.web_tab.inspector.as_deref(), Some(ids[1].as_str()));
        run_button(&ctx, &mut app, &ids[1], Close);
        assert_eq!(app.web_tab.inspector, None);
        frame(&ctx, &mut app);
    }

    #[test]
    fn the_placement_key_is_stable_per_entry_and_places_the_window_once() {
        use crate::ui::window_placement::{RootFrame, WindowPlacements};
        assert_eq!(placement_key("a"), placement_key("a"));
        assert_ne!(placement_key("a"), placement_key("b"));
        let mut placements = WindowPlacements::default();
        placements.begin_frame(RootFrame {
            content_origin: Some(egui::pos2(0.0, 0.0)),
            pointer: Some(egui::pos2(100.0, 100.0)),
            ..Default::default()
        });
        let key = placement_key("a");
        let viewport = viewport_id("a");
        assert!(placements.position_for(key, viewport, SIZE).is_some());
        assert!(placements.position_for(key, viewport, SIZE).is_none());
    }
}
