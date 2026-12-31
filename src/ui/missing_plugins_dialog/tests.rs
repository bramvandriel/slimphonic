use std::path::Path;

use test_tmp::TestDir;

use super::*;
#[cfg(target_os = "linux")]
use crate::app_project_io::missing_plugin_tests::rename_plugins;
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
    let (install, again, website) = (
        "missing_plugins.install",
        "missing_plugins.install_again",
        "missing_plugins.website",
    );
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
            Some(again),
        ),
        (
            Some((Busy(&failed), vst3)),
            false,
            &failed_line,
            Some(website),
        ),
        (
            Some((NotInstalled, clap)),
            false,
            "Available in Slimphonic",
            Some(install),
        ),
        (Some((NotInstalled, vst3)), true, only_vst3, Some(website)),
        (
            Some((InstalledBySystem("/x".into()), vst3)),
            false,
            only_vst3,
            Some(website),
        ),
        (
            Some((NeedsTool(Tool::Curl), clap)),
            false,
            "Needs curl",
            Some(website),
        ),
        (
            Some((LinkOnly(""), None)),
            false,
            "Available from its maker",
            Some(website),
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
            Some(website),
        ),
        (Some((Quarantined(None), clap)), false, &crashed, None),
    ] {
        let (said, asked) = status_and_button(&facts(entry, scanned), "x");
        assert_eq!((said.as_str(), asked.map(|(key, _)| key)), (status, button));
    }
    let mut row = facts(None, false);
    row.did_not_start = Some("boom");
    assert_eq!(status_and_button(&row, "x").0, "Did not start: boom");
    row.back = true;
    assert_eq!(
        status_and_button(&row, "x"),
        ("Back in place".to_string(), None)
    );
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
fn install_all_takes_each_entry_once_and_only_while_every_row_still_out_has_install() {
    // A row a letter: '.' is back, '-' has no button, 'w' only a website, else Install.
    let row = |c: char| {
        let entry = c.to_string();
        let button = match c {
            '.' | '-' => None,
            'w' => Some(MissingPluginsAction::Website(entry)),
            _ => Some(MissingPluginsAction::Install(entry)),
        };
        let (name, status, back) = (String::new(), String::new(), c == '.');
        let buttons = button.map(|b| ("", b)).into_iter().collect();
        Row {
            name,
            status,
            back,
            buttons,
        }
    };
    for (rows, entries) in [("aba.", "ab"), ("aw", ""), ("a-", ""), (".", "")] {
        let rows: Vec<Row> = rows.chars().map(row).collect();
        assert_eq!(install_all(&rows).concat(), entries, "{}", entries);
    }
}

/// The dialog and the install question, in `update`'s order.
#[cfg(target_os = "linux")]
fn dialogs(app: &mut SlimphonicApp) -> impl FnMut(&mut egui::Ui) + '_ {
    |ui| {
        let ctx = ui.ctx().clone();
        app.draw_missing_plugins(&ctx);
        app.draw_download_confirm(&ctx);
    }
}

#[test]
#[cfg(target_os = "linux")] // The catalogue is empty elsewhere.
fn install_all_asks_one_at_a_time_a_no_skips_only_that_one_and_closing_the_dialog_stops_it() {
    with_temp_config_home(|| {
        let dir = TestDir::new("slimphonic_missing_install");
        let mut app = SlimphonicApp::for_test();
        // Two CLAP plugins whose entries ask before they install, on a computer without them.
        app.available_plugins.clear();
        app.web_catalog.set_scanned(&[]);
        let web = &app.web_catalog;
        let two: Vec<_> = (web.catalog.plugins.iter())
            .filter(|e| PluginFormat::chosen_for(e) == Some(PluginFormat::Clap))
            .filter(|e| web.needs_confirmation(&e.catalog_id).is_some())
            .filter(|e| web.status_of(&e.catalog_id) == EntryStatus::NotInstalled)
            .filter_map(|e| PluginFormat::Clap.ids(e).first().cloned())
            .take(2)
            .collect();
        let (mut song, _, _) = project_with_plugins();
        song.save_project_as(dir.path().to_path_buf())
            .expect("save");
        // The instrument lacks one, the two effects the other.
        let id = |old: &str| two[usize::from(!old.contains("sampler"))].as_str();
        rename_plugins(dir.path(), &id, Some("/gone/a.clap"));
        app.open_project(dir.path().to_path_buf()).expect("open");
        app.web_catalog.jobs.push(InstallJob {
            catalog_id: "another".into(),
            state: JobState::Queued,
            notes: Vec::new(),
        });
        let screen = Screen::new();
        let asked = |app: &mut SlimphonicApp| {
            screen.settle(&mut dialogs(app));
            app.web_tab.pending_download.as_ref().map(|p| p.0.clone())
        };
        let escape =
            |app: &mut SlimphonicApp| screen.frame(vec![key(egui::Key::Escape)], &mut dialogs(app));

        screen.settle(&mut dialogs(&mut app));
        screen.click_text("Install all", &mut dialogs(&mut app));
        assert_eq!(asked(&mut app), None, "an install runs");
        // An entry no row offers any more is passed over.
        let queue = &mut app.dialogs.missing_plugins.as_mut().expect("open").queue;
        queue.insert(0, "gone".into());
        app.web_catalog.jobs[0].state = JobState::Failed("no space".into());
        let first = asked(&mut app).expect("the first question");
        assert_eq!(app.web_catalog.jobs.len(), 1);
        escape(&mut app);
        let second = asked(&mut app).expect("a no skips only that one");
        assert_ne!(first, second);
        escape(&mut app);
        assert_eq!(asked(&mut app), None);

        // A row's own Install (the lower row's) asks on its own.
        screen.click_text("Install", &mut dialogs(&mut app));
        assert_eq!(asked(&mut app).as_ref(), Some(&second));
        escape(&mut app);

        // Said no there while another install runs, it is not the queue's to ask again.
        app.web_catalog.jobs[0].state = JobState::Queued;
        screen.click_text("Install all", &mut dialogs(&mut app));
        screen.click_text("Install", &mut dialogs(&mut app));
        assert_eq!(asked(&mut app).as_ref(), Some(&second));
        escape(&mut app);
        app.web_catalog.jobs[0].state = JobState::Cancelled;
        assert_eq!(asked(&mut app).as_ref(), Some(&first));
        escape(&mut app);
        assert_eq!(asked(&mut app), None);

        // A queued entry that fails lets the next one start.
        screen.click_text("Install all", &mut dialogs(&mut app));
        assert_eq!(asked(&mut app).as_ref(), Some(&first));
        app.web_tab.pending_download = None;
        app.web_catalog.jobs[0].catalog_id = first;
        assert_eq!(asked(&mut app), Some(second));
        app.web_catalog.jobs[0].catalog_id = "another".into();
        escape(&mut app);

        // Escape on the frame an entry is due closes the dialog and starts nothing.
        app.web_catalog.jobs[0].state = JobState::Queued;
        screen.click_text("Install all", &mut dialogs(&mut app));
        app.web_catalog.jobs[0].state = JobState::Cancelled;
        escape(&mut app);
        assert_eq!(asked(&mut app), None);
        assert!(app.dialogs.missing_plugins.is_none());

        app.ask_about_missing_plugins();
        app.web_catalog.jobs[0].state = JobState::Queued;
        screen.settle(&mut dialogs(&mut app));
        screen.click_text("Continue", &mut dialogs(&mut app));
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
