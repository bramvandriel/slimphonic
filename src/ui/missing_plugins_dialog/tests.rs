use std::path::Path;

use test_tmp::TestDir;

use super::*;
use crate::app_project_io::missing_plugin_tests::{point_plugins_at, project_with_plugins};
#[cfg(target_os = "linux")]
use crate::app_web_catalog::InstallJob;
#[cfg(target_os = "linux")]
use crate::missing_plugin::MissingPlugin;
use crate::settings::with_temp_config_home;
use crate::ui::icons;
#[cfg(target_os = "linux")]
use crate::ui::plugin_facts::{installable_id_of, plugin_facts};
#[cfg(target_os = "linux")]
use crate::ui::widgets::modal_tests::key;
use crate::ui::widgets::modal_tests::Screen;
use crate::web_catalog::tools::Tool;

#[test]
fn a_row_says_the_first_line_that_fits() {
    use EntryStatus::*;
    use RowButton::*;
    let (queued, failed) = (JobState::Queued, JobState::Failed("no space".into()));
    let (clap, vst3) = (Some(PluginFormat::Clap), Some(PluginFormat::Vst3));
    let facts = |entry, scanned| RowFacts {
        back: false,
        did_not_start: None,
        entry,
        format: PluginFormat::Clap,
        scanned,
    };
    let by_hand = || Some((InstalledBySystem("/x".into()), clap));
    let failed_line = format!("{} failed: no space", icons::WARNING);
    let crashed = format!("{} crashed last time", icons::WARNING);
    let only_vst3 = "Slimphonic installs only the VST3 version";
    for (entry, scanned, status, button) in [
        (None, true, "Not known to Slimphonic", None),
        (Some((Busy(&queued), clap)), false, "queued", None),
        (
            Some((Busy(&failed), clap)),
            false,
            &failed_line,
            Some(InstallAgain),
        ),
        (
            Some((Busy(&failed), vst3)),
            false,
            &failed_line,
            Some(Website),
        ),
        (
            Some((NotInstalled, clap)),
            false,
            "Available in Slimphonic",
            Some(Install),
        ),
        (Some((NotInstalled, vst3)), true, only_vst3, Some(Website)),
        (
            Some((InstalledBySystem("/x".into()), vst3)),
            false,
            only_vst3,
            Some(Website),
        ),
        (
            Some((NeedsTool(Tool::Curl), clap)),
            false,
            "Needs curl",
            Some(Website),
        ),
        (
            Some((LinkOnly(""), None)),
            false,
            "Available from its maker",
            Some(Website),
        ),
        (
            by_hand(),
            true,
            "Installed; loads when the song is opened again",
            None,
        ),
        (
            by_hand(),
            false,
            "Installed, without this plugin",
            Some(Website),
        ),
        (Some((Quarantined(None), clap)), false, &crashed, None),
    ] {
        let said = status_and_button(&facts(entry, scanned));
        assert_eq!(said, (status.to_string(), button));
    }
    let mut row = facts(None, false);
    row.did_not_start = Some("boom");
    assert_eq!(status_and_button(&row).0, "Did not start: boom");
    row.back = true;
    assert_eq!(status_and_button(&row), ("Back in place".to_string(), None));
}

/// `project_with_plugins` saved to `dir` with every plugin pointed at the unknown `id`.
fn song_lacking(dir: &Path, id: &str) {
    let (mut app, _, _) = project_with_plugins();
    app.save_project_as(dir.to_path_buf()).expect("save");
    point_plugins_at(dir, id, Some("/gone/a.clap"));
}

#[test]
fn an_opening_with_a_missing_plugin_asks_once_and_an_undo_or_safe_mode_never() {
    with_temp_config_home(|| {
        let dir = TestDir::new("slimphonic_missing_ask");
        song_lacking(dir.path(), "unknown.plugin.id");
        let mut app = SlimphonicApp::for_test();
        app.open_project(dir.path().to_path_buf()).expect("open");
        let listed = &app.dialogs.missing_plugins.as_ref().expect("asked").plugins;
        assert_eq!(listed.len(), 1, "one row per plugin, not per slot");
        assert_eq!(listed[0].places, 3);
        let status = app.status.text().unwrap_or_default();
        assert!(!status.contains("is missing"), "the dialog's: {status}");
        let screen = Screen::new();
        let draw = &mut |ui: &mut egui::Ui| app.draw_missing_plugins(&ui.ctx().clone());
        screen.settle(draw);
        screen.centre_of("Sampler (3 places)", draw);

        app.dialogs.missing_plugins = None;
        app.push_app_undo();
        app.undo();
        assert!(app.dialogs.missing_plugins.is_none(), "an undo");
        app.save.safe_mode = true;
        app.open_project_keeping_safe_mode(dir.path().to_path_buf())
            .expect("open");
        assert!(app.dialogs.missing_plugins.is_none(), "safe mode");
    });
}

#[test]
#[cfg(target_os = "linux")] // The catalogue is empty elsewhere.
fn escape_answers_the_install_question_alone_and_continue_closes_while_a_job_runs() {
    with_temp_config_home(|| {
        let dir = TestDir::new("slimphonic_missing_install");
        let mut app = SlimphonicApp::for_test();
        // A CLAP entry that asks before it installs, on a computer that has none of it.
        app.available_plugins.clear();
        app.web_catalog.set_scanned(&[]);
        let web = &app.web_catalog;
        let (entry, plugin) = (web.catalog.plugins.iter())
            .filter(|e| PluginFormat::chosen_for(e) == Some(PluginFormat::Clap))
            .filter(|e| web.needs_confirmation(&e.catalog_id).is_some())
            .filter(|e| web.status_of(&e.catalog_id) == EntryStatus::NotInstalled)
            .find_map(|e| {
                Some((
                    e.catalog_id.clone(),
                    PluginFormat::Clap.ids(e).first()?.clone(),
                ))
            })
            .expect("the catalogue has such an entry");
        song_lacking(dir.path(), &plugin);
        app.open_project(dir.path().to_path_buf()).expect("open");
        let screen = Screen::new();
        let draw = &mut |ui: &mut egui::Ui| {
            let ctx = ui.ctx().clone();
            app.draw_missing_plugins(&ctx);
            app.draw_download_confirm(&ctx);
        };
        screen.settle(draw);
        screen.click_text("Install", draw);
        screen.settle(draw);
        screen.frame(vec![key(egui::Key::Escape)], draw);
        screen.settle(draw);
        assert!(app.web_tab.pending_download.is_none());
        assert!(app.dialogs.missing_plugins.is_some(), "the question only");

        app.web_catalog.jobs.push(InstallJob {
            catalog_id: entry,
            state: JobState::Queued,
            notes: Vec::new(),
        });
        let draw = &mut |ui: &mut egui::Ui| app.draw_missing_plugins(&ui.ctx().clone());
        screen.settle(draw);
        screen.click_text("Continue", draw);
        assert!(app.dialogs.missing_plugins.is_none());
        assert_eq!(app.web_catalog.jobs.len(), 1, "the job goes on");
    });
}

#[test]
#[cfg(target_os = "linux")] // The catalogue is empty elsewhere.
fn the_slots_own_install_is_left_out_only_for_another_format() {
    let app = SlimphonicApp::for_test();
    let catalog = &app.web_catalog.catalog;
    let (entry, class) = (catalog.plugins.iter())
        .filter(|e| PluginFormat::chosen_for(e) == Some(PluginFormat::Clap))
        .find_map(|e| Some((e, PluginFormat::Vst3.ids(e).first()?)))
        .expect("an entry that lists both formats");
    let clap = PluginFormat::Clap.ids(entry)[0].clone();
    let class_id = std::array::from_fn(|i| u8::from_str_radix(&class[2 * i..][..2], 16).unwrap());
    for (source, offered) in [
        (PluginSource::clap(Path::new("/gone/a.clap"), &clap), true),
        (
            PluginSource::Vst3 {
                so_path: "/gone/a.so".into(),
                class_id,
            },
            false,
        ),
    ] {
        // The slot's menu and wrapper bar, and the effect wrapper's facts.
        let id = installable_id_of(catalog, &source);
        let missing = MissingPlugin::failed(&source, "x", Default::default(), String::new());
        let facts = plugin_facts(&source, &[], catalog);
        for said in [id, app.install_entry_for(&missing), facts.installable_id] {
            assert_eq!(said.is_some(), offered, "{source:?}");
        }
    }
}
