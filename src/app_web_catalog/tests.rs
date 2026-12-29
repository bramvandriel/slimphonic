//! `WebCatalog` and its worker against a fake `curl` (`install_tests::Rig`): no network, a
//! temporary settings folder, a temporary plugin folder.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::*;
use crate::web_catalog::install::{InstallError, Record};
use crate::web_catalog::install_tests::{names_in, Rig};
use crate::web_catalog::probe::Quarantine;
use crate::web_catalog::tools::Tool;
use crate::web_catalog::worker::{Reply, Request, WebCatalogWorker, STOPPED_UNEXPECTEDLY};
use test_tmp::TestDir;

const WAIT: Duration = Duration::from_secs(60);

fn app_for(catalog: Validated<Catalog>, env: PlanEnv) -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    app.web_catalog = WebCatalog::with_parts(
        catalog,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Box::new(move || Ok(env.clone())),
    );
    app
}

fn poll_until(app: &mut SlimphonicApp, what: &str, done: impl Fn(&WebCatalog) -> bool) {
    let start = Instant::now();
    while !done(&app.web_catalog) {
        assert!(start.elapsed() < WAIT, "timed out waiting for {what}");
        app.poll_web_catalog();
        app.run_busy_jobs(&egui::Context::default());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_file(path: &Path) -> String {
    let start = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            if !text.trim().is_empty() {
                return text.trim().to_string();
            }
        }
        assert!(start.elapsed() < WAIT, "{} never appeared", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn state_of(app: &SlimphonicApp, id: &str) -> Option<JobState> {
    app.web_catalog.job_of(id).map(|j| j.state.clone())
}

/// A rig whose curl records its pid and then hangs, like a download that never ends.
fn hanging_rig(pid_file: PathBuf) -> Rig {
    Rig::with_curl(
        |pre| {
            std::fs::copy(
                crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap"),
                pre.join("Fake.clap"),
            )
            .unwrap();
        },
        move |_| format!("echo $$ > '{}'\nexec sleep 30", pid_file.display()),
    )
}

fn record(catalog_id: &str, version: &str, file: &str) -> Record {
    Record {
        catalog_id: catalog_id.into(),
        version: version.into(),
        files: vec![(PluginFormat::Clap, PathBuf::from(file))],
        installed_at: 0,
        data_dirs: Vec::new(),
        data_files: None,
        content: None,
    }
}

#[test]
fn an_install_ends_installed_with_the_record_saved() {
    settings::with_temp_config_home(|| {
        let rig = Rig::with_plugin();
        let mut app = app_for(rig.catalog(|_| {}), rig.env());
        assert_eq!(app.web_catalog.install("fake"), None);
        poll_until(&mut app, "the install", |wc| {
            wc.job_of("fake").is_some_and(|j| !j.state.is_active())
        });
        let Some(JobState::Installed(rec)) = state_of(&app, "fake") else {
            panic!("not installed: {:?}", state_of(&app, "fake"));
        };
        assert_eq!(settings::load_web_installed(), vec![rec.clone()]);
        assert!(matches!(
            app.web_catalog.status_of("fake"),
            EntryStatus::Installed(r) if *r == rec
        ));
        // The app's scan reads fixed roots, so look at the plugin folder itself.
        let found = crate::clap_host::scan_dirs(
            std::slice::from_ref(&rig.target),
            &crate::plugin_library::ScanSafety::NONE,
        );
        assert!(found.iter().any(|p| p.plugin_id == "com.slimphonic.delay"));
        assert_eq!(app.status.text(), Some("Installed Fake."));
        // The rescan armed the new file and its guard went away with the scan.
        assert!(Quarantine::in_settings().unwrap().pending().is_empty());
    });
}

#[test]
fn a_saved_record_takes_over_from_the_data_folder_marker() {
    settings::with_temp_config_home(|| {
        let rig = crate::web_catalog::install_tests::uhe_rig();
        let catalog = crate::web_catalog::install_tests::uhe_catalog(&rig);
        let mut app = app_for(catalog, rig.env());
        assert_eq!(app.web_catalog.install("fake"), None);
        poll_until(&mut app, "the install", |wc| {
            wc.job_of("fake").is_some_and(|j| !j.state.is_active())
        });
        let Some(JobState::Installed(rec)) = state_of(&app, "fake") else {
            panic!("not installed: {:?}", state_of(&app, "fake"));
        };
        assert_eq!(settings::load_web_installed(), vec![rec.clone()]);
        assert_eq!(rec.data_dirs, [rig.data.join("Z")]);
        assert_eq!(
            crate::web_catalog::data_folder::read_marker(&rig.data.join("Z")),
            None
        );
        assert!(app
            .web_catalog
            .uninstall_note("fake")
            .is_some_and(|n| n.contains("presets there stay")));
    });
}

#[test]
fn the_uninstall_message_names_what_was_kept() {
    use crate::web_catalog::install::KeptFolder;
    let home = crate::web_catalog::install::plugin_home(
        crate::platform::fs::passwd_home(),
        dirs::home_dir(),
    )
    .unwrap();
    let kept = KeptFolder {
        dir: home.join(".u-he/Zebralette3"),
        untouched: false,
    };
    assert_eq!(
        uninstalled_message("Zebralette 3", false, std::slice::from_ref(&kept)),
        "Removed Zebralette 3; kept your presets and settings in ~/.u-he/Zebralette3."
    );
    assert_eq!(
        uninstalled_message("Fake", true, &[]),
        "Removed Fake; it unloads when Slimphonic restarts."
    );
    let old = KeptFolder {
        untouched: true,
        ..kept
    };
    assert!(uninstalled_message("Zebralette 3", false, &[old])
        .contains("kept ~/.u-he/Zebralette3 untouched"));
}

#[test]
fn cancelling_a_download_places_nothing() {
    settings::with_temp_config_home(|| {
        let pid_dir = TestDir::new("slim-tools");
        let pid_file = pid_dir.path().join("curl.pid");
        let rig = hanging_rig(pid_file.clone());
        let mut app = app_for(rig.catalog(|_| {}), rig.env());
        app.web_catalog.install("fake");
        let pid = wait_for_file(&pid_file);
        app.web_catalog.cancel("fake");
        poll_until(&mut app, "the cancel", |wc| {
            wc.job_of("fake")
                .is_some_and(|j| j.state == JobState::Cancelled)
        });
        assert!(!rig.target.exists() || names_in(&rig.target).is_empty());
        assert!(settings::load_web_installed().is_empty());
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    });
}

#[test]
fn a_refusal_is_a_failed_job_and_sends_nothing() {
    settings::with_temp_config_home(|| {
        let rig = Rig::with_plugin();
        let mut env = rig.env();
        env.missing_tools = vec![Tool::Tar];
        let mut app = app_for(rig.catalog(|_| {}), env);
        app.web_catalog.install("fake");
        let Some(JobState::Failed(text)) = state_of(&app, "fake") else {
            panic!("expected a refusal, got {:?}", state_of(&app, "fake"));
        };
        assert!(text.contains("tar"), "{text}");
        app.poll_web_catalog();
        assert!(app.status.text().unwrap().contains("tar"));
        assert!(!app.web_catalog.worker.is_running());

        // A link-only entry of the real catalogue: Vitalium, never installed here (Vital
        // may be, and then reads as installed by the user instead).
        let mut app = SlimphonicApp::for_test();
        assert!(matches!(
            app.web_catalog.status_of("vitalium"),
            EntryStatus::LinkOnly(url) if url.starts_with("https://")
        ));
        app.web_catalog.install("vitalium");
        assert!(matches!(
            state_of(&app, "vitalium"),
            Some(JobState::Failed(text)) if text.contains("downloaded from")
        ));
        assert!(!app.web_catalog.worker.is_running());
    });
}

#[test]
fn the_catalogue_worker_that_died_is_restarted_on_the_next_request() {
    let rig = Rig::with_plugin();
    let catalog = rig.catalog(|_| {});
    let mut worker = WebCatalogWorker::new();
    worker.send(Request::PanicOutsideGuard);
    let start = Instant::now();
    let mut replies = Vec::new();
    while !replies.contains(&Reply::Died) {
        assert!(start.elapsed() < WAIT, "the death was never reported");
        replies.extend(worker.try_recv_all());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(replies.iter().any(|r| matches!(
        r,
        Reply::InstallFailed { error: InstallError::Failed(why), .. }
            if why == STOPPED_UNEXPECTEDLY
    )));
    assert!(!worker.is_running());

    worker.send(Request::Install(Box::new(rig.plan(&catalog, &[]))));
    assert!(worker.is_running());
    let start = Instant::now();
    loop {
        assert!(
            start.elapsed() < WAIT,
            "the respawned worker never answered"
        );
        if worker
            .try_recv_all()
            .iter()
            .any(|r| matches!(r, Reply::Installed(_)))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn dropping_the_worker_mid_download_kills_curl_quickly() {
    let pid_dir = TestDir::new("slim-tools");
    let pid_file = pid_dir.path().join("curl.pid");
    let rig = hanging_rig(pid_file.clone());
    let catalog = rig.catalog(|_| {});
    let mut worker = WebCatalogWorker::new();
    worker.send(Request::Install(Box::new(rig.plan(&catalog, &[]))));
    let pid = wait_for_file(&pid_file);
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    let start = Instant::now();
    drop(worker);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "curl is still running"
    );
}

fn inputs<'a>(
    entry: &'a Entry,
    record: Option<&'a Record>,
    scanned: &'a HashMap<String, PathBuf>,
    is_loaded: &'a dyn Fn(PluginFormat, &Path) -> bool,
) -> StatusInputs<'a> {
    StatusInputs {
        entry,
        record,
        job: None,
        scanned,
        scanned_versions: &EMPTY_VERSIONS,
        quarantined: &[],
        quarantine_why: &NO_REASONS,
        missing_tools: &[],
        content_wanted: false,
        is_loaded,
    }
}

static NO_REASONS: std::sync::LazyLock<HashMap<PathBuf, String>> =
    std::sync::LazyLock::new(HashMap::new);

static EMPTY_VERSIONS: std::sync::LazyLock<HashMap<String, String>> =
    std::sync::LazyLock::new(HashMap::new);

#[test]
fn a_link_only_entry_whose_id_is_scanned_reads_as_installed_by_the_user() {
    let catalog = crate::web_catalog::manifest::Catalog::embedded(&mut Default::default());
    let vital = catalog.entry("vital").unwrap();
    let id = vital.formats.clap.as_ref().unwrap().plugin_ids[0].clone();
    let not_loaded = |_: PluginFormat, _: &Path| false;
    let none = HashMap::new();
    assert!(matches!(
        derive_status(&inputs(vital, None, &none, &not_loaded)),
        EntryStatus::LinkOnly("https://vital.audio")
    ));
    let scanned: HashMap<String, PathBuf> =
        [(id.clone(), PathBuf::from("/home/me/.clap/Vital.clap"))].into();
    let versions: HashMap<String, String> = [(id, "1.5.5".to_string())].into();
    let mut input = inputs(vital, None, &scanned, &not_loaded);
    input.scanned_versions = &versions;
    match derive_status(&input) {
        EntryStatus::InstalledByUser { path, version } => {
            assert_eq!(path, PathBuf::from("/home/me/.clap/Vital.clap"));
            assert_eq!(version.as_deref(), Some("1.5.5"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_decoded_picture_becomes_a_texture_and_a_failed_one_keeps_its_reason() {
    let rig = Rig::with_plugin();
    let mut app = app_for(rig.catalog(|_| {}), rig.env());
    let wc = &mut app.web_catalog;
    let ctx = egui::Context::default();
    // An entry the worker has not answered for: nothing yet.
    wc.images.insert("fake".into(), ImageSlot::Loading);
    assert!(wc.image_loading("fake"));
    assert_eq!(wc.image_for(&ctx, "fake").0.map(|t| t.size()), None);
    let color = egui::ColorImage::filled([4, 2], egui::Color32::RED);
    wc.images.insert("fake".into(), ImageSlot::Decoded(color));
    let (texture, why) = wc.image_for(&ctx, "fake");
    assert_eq!(texture.map(|t| t.size()), Some([4, 2]));
    assert_eq!(why, None);
    wc.images
        .insert("fake".into(), ImageSlot::Failed("bad".into()));
    let (texture, why) = wc.image_for(&ctx, "fake");
    assert!(texture.is_none());
    assert_eq!(why.as_deref(), Some("bad"));
}

#[test]
fn a_refresh_within_a_day_of_the_last_does_nothing() {
    let rig = Rig::with_plugin();
    let mut app = app_for(rig.catalog(|_| {}), rig.env());
    let wc = &mut app.web_catalog;
    assert_eq!(wc.github_view("fake").refresh, RefreshState::Ready);
    wc.github_refreshed.insert("fake".into(), Instant::now());
    wc.refresh_github("fake");
    assert!(wc.github_fetching.is_empty(), "no request went out");
    assert!(matches!(
        wc.github_view("fake").refresh,
        RefreshState::Refreshed(_)
    ));
    // Not a repository the catalogue knows: ignored.
    wc.refresh_github("nope");
    assert!(wc.github_fetching.is_empty());
}

/// Surge XT installed before its pack came with it: same version, no content in the record.
#[test]
fn an_install_without_its_content_pack_is_offered_as_an_update() {
    let data = TestDir::new("slim-tools");
    let mut web = WebCatalog::for_tests(&[], Vec::new());
    web.catalog = Catalog::embedded(&mut Default::default());
    let entry = web.catalog.entry("surge-xt").unwrap().clone();
    let version = entry.host_install().unwrap().version.clone().unwrap();
    web.records = vec![record("surge-xt", &version, "/p/Surge XT.clap")];
    web.content_root = Some(data.path().to_path_buf());
    // Nothing there yet, then a folder of the user's own.
    for wanted in [true, false] {
        web.find_wanted_content();
        let offered = matches!(
            web.status_of("surge-xt"),
            EntryStatus::UpdateAvailable { .. }
        );
        assert_eq!(offered, wanted);
        assert_eq!(web.download_bytes(&entry), entry.download_bytes(wanted));
        std::fs::create_dir_all(data.path().join("Surge XT")).unwrap();
        data.file("Surge XT/mine.fxp", b"mine");
    }
    // The record names a pack whose folder is gone.
    std::fs::remove_dir_all(data.path().join("Surge XT")).unwrap();
    web.records[0].content = Some(crate::settings::ContentFolder {
        dir: data.path().join("Surge XT"),
        sha256: entry.content.as_ref().unwrap().sha256.clone(),
        files: 1,
        bytes: 4,
    });
    web.find_wanted_content();
    let status = web.status_of("surge-xt");
    assert!(matches!(status, EntryStatus::UpdateAvailable { .. }));
}

#[test]
fn a_recorded_version_that_differs_from_the_catalogue_is_an_update() {
    let catalog = Rig::with_plugin().catalog(|_| {});
    let entry = catalog.entry("fake").unwrap();
    let old = record("fake", "0.9", "/p/Fake.clap");
    let current = record("fake", "1.0", "/p/Fake.clap");
    let scanned = HashMap::new();
    let never = |_: PluginFormat, _: &Path| false;
    assert_eq!(
        derive_status(&inputs(entry, Some(&old), &scanned, &never)),
        EntryStatus::UpdateAvailable {
            installed: &old,
            latest: "1.0"
        }
    );
    assert_eq!(
        derive_status(&inputs(entry, Some(&current), &scanned, &never)),
        EntryStatus::Installed(&current)
    );
}

#[test]
fn a_loaded_file_whose_ids_the_rescan_lacks_waits_for_a_restart() {
    let catalog = Rig::with_plugin().catalog(|_| {});
    let entry = catalog.entry("fake").unwrap();
    let rec = record("fake", "1.0", "/p/Fake.clap");
    let loaded = |_: PluginFormat, _: &Path| true;
    let mut scanned = HashMap::new();
    assert_eq!(
        derive_status(&inputs(entry, Some(&rec), &scanned, &loaded)),
        EntryStatus::RestartToLoad(&rec)
    );
    scanned.insert(
        "com.slimphonic.delay".to_string(),
        PathBuf::from("/p/Fake.clap"),
    );
    assert_eq!(
        derive_status(&inputs(entry, Some(&rec), &scanned, &loaded)),
        EntryStatus::Installed(&rec)
    );
}

#[test]
fn a_quarantine_marker_shows_at_start_up() {
    settings::with_temp_config_home(|| {
        let bad = Path::new("/home/someone/.clap/Bad.clap");
        let guard = Quarantine::in_settings().unwrap().arm(bad).unwrap();
        // The marker of a load that never returned: the guard's drop never ran.
        std::mem::forget(guard);
        settings::save_web_installed(
            &[record("dexed", "1", "/home/someone/.clap/Bad.clap")],
            settings::WriteKind::User,
        )
        .unwrap();
        let app = SlimphonicApp::for_test();
        assert_eq!(
            app.web_catalog.status_of("dexed"),
            EntryStatus::Quarantined(None)
        );
        let message = app.status.text().unwrap();
        assert_eq!(message.matches("Bad.clap").count(), 1, "{message}");
    });
}

/// A quarantined `file` recorded for "dexed", as a start-up after a crash finds it.
fn app_with_a_quarantined(file: &Path) -> SlimphonicApp {
    // The marker of a load that never returned: the guard's drop never ran.
    std::mem::forget(Quarantine::in_settings().unwrap().arm(file).unwrap());
    settings::save_web_installed(
        &[record("dexed", "1", file.to_str().unwrap())],
        settings::WriteKind::User,
    )
    .unwrap();
    SlimphonicApp::for_test()
}

/// Runs the start-up re-check to its end, as the frames would.
fn recheck_to_the_end(app: &mut SlimphonicApp) {
    app.web_catalog.start_recheck(false);
    assert!(
        app.web_catalog.recheck.is_some(),
        "the re-check did not start"
    );
    // The probes take seconds: the start-up Warn is past its hold when the result arrives.
    app.status.tick(5.0);
    let deadline = Instant::now() + WAIT;
    while app.web_catalog.recheck.is_some() {
        assert!(Instant::now() < deadline, "the re-check did not finish");
        app.poll_web_catalog();
        app.run_busy_jobs(&egui::Context::default());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_quarantined_file_that_probes_clean_is_released_and_rescanned() {
    settings::with_temp_config_home(|| {
        let delay = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let mut app = app_with_a_quarantined(&delay);
        assert!(!lists_plugin_from(&app, &delay));
        recheck_to_the_end(&mut app);
        assert!(
            lists_plugin_from(&app, &delay),
            "the released file was not rescanned"
        );
        assert_ne!(
            app.web_catalog.status_of("dexed"),
            EntryStatus::Quarantined(None)
        );
        assert!(Quarantine::in_settings().unwrap().pending().is_empty());
        let message = app.status.text().unwrap();
        assert!(
            message.contains("1 plugins skipped after an earlier crash load again"),
            "{message}"
        );
    });
}

#[test]
fn uninstalling_a_quarantined_plugin_clears_its_marker() {
    settings::with_temp_config_home(|| {
        // No such file, so the uninstall removes nothing from the real plugin folder.
        let dir = crate::web_catalog::format::clap_target_dir().unwrap();
        let mut app = app_with_a_quarantined(&dir.join("slim-test-no-such.clap"));
        app.web_uninstall("dexed");
        poll_until(&mut app, "the uninstall", |wc| !wc.is_recorded("dexed"));
        assert!(Quarantine::in_settings().unwrap().pending().is_empty());
    });
}

#[test]
fn a_file_that_still_crashes_stays_quarantined_with_its_reason() {
    settings::with_temp_config_home(|| {
        let dir = TestDir::new("slim-tools");
        let junk = dir.path().join("Junk.clap");
        std::fs::write(&junk, b"not a library").unwrap();
        let mut app = app_with_a_quarantined(&junk);
        recheck_to_the_end(&mut app);
        let EntryStatus::Quarantined(Some(why)) = app.web_catalog.status_of("dexed") else {
            panic!("the file was released or has no reason");
        };
        assert!(why.contains("not a usable plugin"), "{why}");
        assert_eq!(Quarantine::in_settings().unwrap().pending(), vec![junk]);
    });
}

#[test]
fn the_notice_names_only_newly_quarantined_files_and_points_at_manage_plugins() {
    settings::with_temp_config_home(|| {
        let quarantine = Quarantine::in_settings().unwrap();
        for name in ["/x/One.clap", "/x/Two.clap"] {
            std::mem::forget(quarantine.arm(Path::new(name)).unwrap());
        }
        let records: Vec<Record> = ["One", "Two", "Three"]
            .iter()
            .map(|n| record(&n.to_lowercase(), "1", &format!("/x/{n}.clap")))
            .collect();
        settings::save_web_installed(&records, settings::WriteKind::User).unwrap();
        let start = || WebCatalog::new(&mut LoadWarnings::default(), true).quarantine_notice();
        let first = start().unwrap();
        assert!(
            first.starts_with("2 web-installed plugins crashed while loading and were skipped: ")
                && first.contains("One.clap")
                && first.contains("Two.clap")
                && first.ends_with("retry in Manage plugins"),
            "{first}"
        );
        assert_eq!(start(), None, "a known file nags again");
        std::mem::forget(quarantine.arm(Path::new("/x/Three.clap")).unwrap());
        let third = start().unwrap();
        assert!(
            third.contains("Three.clap") && !third.contains("One.clap"),
            "{third}"
        );
        assert!(
            third.starts_with("A web-installed plugin crashed"),
            "{third}"
        );
    });
}

#[test]
fn smoke_and_tests_never_probe_the_users_quarantine() {
    settings::with_temp_config_home(|| {
        let delay = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let mut app = app_with_a_quarantined(&delay);
        app.web_catalog.start_recheck(true);
        assert!(app.web_catalog.recheck.is_none(), "a smoke run probed");
        assert_eq!(
            app.web_catalog.status_of("dexed"),
            EntryStatus::Quarantined(None)
        );
    });
}

/// Whether the scan lists a plugin out of exactly this file (another copy of the same plugin
/// elsewhere on the machine does not count).
fn lists_plugin_from(app: &SlimphonicApp, file: &Path) -> bool {
    let file = crate::platform::fs::canonicalize(file).unwrap();
    app.available_plugins.iter().any(|p| {
        p.format() == PluginFormat::Clap
            && crate::platform::fs::canonicalize(p.path()).ok().as_ref() == Some(&file)
    })
}

#[test]
fn a_quarantined_file_is_not_loaded_until_the_user_tries_again() {
    settings::with_temp_config_home(|| {
        // A bundled plugin the scan finds in its fixed roots stands in for the web-installed one.
        let delay = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let delay_str = delay.to_str().unwrap();
        let quarantine = Quarantine::in_settings().unwrap();
        // The marker of a load that never returned: the guard's drop never ran.
        std::mem::forget(quarantine.arm(&delay).unwrap());
        settings::save_web_installed(
            &[record("dexed", "1", delay_str)],
            settings::WriteKind::User,
        )
        .unwrap();

        let mut app = SlimphonicApp::for_test();
        assert!(
            !lists_plugin_from(&app, &delay),
            "the quarantined file was loaded"
        );
        assert_eq!(
            app.web_catalog.status_of("dexed"),
            EntryStatus::Quarantined(None)
        );
        let message = app.status.text().unwrap();
        assert!(
            message.contains("delay.clap") && message.contains("retry in Manage plugins"),
            "{message}"
        );
        // A rescan keeps it out too.
        app.rescan_plugins(Rescan::Changed);
        assert!(!lists_plugin_from(&app, &delay));

        app.web_try_again("dexed");
        app.run_busy_jobs(&egui::Context::default());
        assert!(lists_plugin_from(&app, &delay), "Try again did not load it");
        assert_ne!(
            app.web_catalog.status_of("dexed"),
            EntryStatus::Quarantined(None)
        );
        // The rescan's guard is gone again: nothing is left pending.
        assert!(quarantine.pending().is_empty());
    });
}

/// A web-installed bundled plugin whose first editor open never returned.
fn app_with_a_left_editor_marker(delay: &Path) -> SlimphonicApp {
    let delay_str = delay.to_str().unwrap();
    // The marker of an editor that never came back: the guard's drop never ran.
    std::mem::forget(
        Quarantine::in_settings()
            .unwrap()
            .arm_editor(delay)
            .unwrap(),
    );
    settings::save_web_installed(
        &[record("dexed", "1", delay_str)],
        settings::WriteKind::User,
    )
    .unwrap();
    SlimphonicApp::for_test()
}

#[test]
fn a_left_editor_marker_loads_the_plugin_and_blocks_only_its_editor() {
    settings::with_temp_config_home(|| {
        let delay = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let app = app_with_a_left_editor_marker(&delay);
        assert!(lists_plugin_from(&app, &delay), "the plugin was not loaded");
        assert_ne!(
            app.web_catalog.status_of("dexed"),
            EntryStatus::Quarantined(None)
        );
        assert_ne!(
            app.web_catalog.status_of("dexed"),
            EntryStatus::NotInstalled
        );
        assert!(crate::web_catalog::editor_marks::is_held(&delay));
        assert!(!crate::web_catalog::editor_marks::is_held(Path::new(
            "/x/Other.clap"
        )));
        let message = app.status.text().unwrap();
        assert!(
            message.contains("editor crashed while opening last time")
                && message.contains("press Retry in its window to try again"),
            "{message}"
        );
    });
}

#[test]
fn the_web_tabs_try_again_clears_an_editor_marker() {
    settings::with_temp_config_home(|| {
        let delay = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let mut app = app_with_a_left_editor_marker(&delay);
        app.web_try_again("dexed");
        assert!(!crate::web_catalog::editor_marks::is_held(&delay));
        assert!(Quarantine::in_settings()
            .unwrap()
            .pending_editors()
            .is_empty());
    });
}

mod dedupe_tests {
    use std::sync::Arc;

    use super::*;
    use crate::web_catalog::manifest::FormatAliases;

    const SURGE_CLASS: [u8; 16] = [
        0xab, 0xcd, 0xef, 0x01, 0x91, 0x82, 0xfa, 0xeb, 0x56, 0x6d, 0x62, 0x41, 0x53, 0x67, 0x58,
        0x54,
    ];
    const SURGE_CLAP: &str = "org.surge-synth-team.surge-xt";

    fn aliases() -> FormatAliases {
        FormatAliases::from_catalog(&Catalog::embedded(&mut LoadWarnings::default()))
    }

    fn clap(id: &str) -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
            plugin_id: id.into(),
            name: id.into(),
            ..Default::default()
        }))
    }

    fn vst3(class_id: [u8; 16], name: &str) -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::vst3_host::Vst3PluginInfo {
            so_path: PathBuf::from("/x.vst3"),
            class_id,
            name: name.into(),
            is_instrument: true,
            sub_categories: String::new(),
            replaces: Vec::new(),
        }))
    }

    fn names(list: &[AnyPluginInfo]) -> Vec<String> {
        list.iter().map(|p| p.name().to_string()).collect()
    }

    #[test]
    fn the_vst3_row_is_dropped_when_its_clap_sibling_is_scanned() {
        let list = [vst3(SURGE_CLASS, "v"), clap(SURGE_CLAP)];
        assert_eq!(names(&dedupe_formats(&list, &aliases())), [SURGE_CLAP]);
    }

    #[test]
    fn the_vst3_row_stays_without_a_clap_sibling_or_without_an_alias() {
        let alone = [vst3(SURGE_CLASS, "v")];
        assert_eq!(dedupe_formats(&alone, &aliases()).len(), 1);
        let unknown = [vst3([7; 16], "u"), clap(SURGE_CLAP)];
        assert_eq!(dedupe_formats(&unknown, &aliases()).len(), 2);
    }

    #[test]
    fn clap_is_never_dropped_and_order_is_kept() {
        let list = [
            clap("a"),
            vst3([7; 16], "u"),
            vst3(SURGE_CLASS, "v"),
            clap(SURGE_CLAP),
            clap("b"),
        ];
        assert_eq!(
            names(&dedupe_formats(&list, &aliases())),
            ["a", "u", SURGE_CLAP, "b"]
        );
        assert!(dedupe_formats(&[], &aliases()).is_empty());
    }
}

mod draggable_tests {
    use std::sync::Arc;

    use super::*;
    use crate::web_catalog::install::Record;

    const CLAP_IDS: [&str; 2] = [
        "org.surge-synth-team.surge-xt",
        "org.surge-synth-team.surge-xt-fx",
    ];
    const CLASS_IDS: [[u8; 16]; 2] = [
        [
            0xab, 0xcd, 0xef, 1, 0x91, 0x82, 0xfa, 0xeb, 0x56, 0x6d, 0x62, 0x41, 0x53, 0x67, 0x58,
            0x54,
        ],
        [
            0xab, 0xcd, 0xef, 1, 0x91, 0x82, 0xfa, 0xeb, 0x56, 0x6d, 0x62, 0x41, 0x53, 0x46, 0x58,
            0x54,
        ],
    ];

    fn surge() -> Entry {
        let entry = Catalog::embedded(&mut LoadWarnings::default())
            .plugins
            .iter()
            .find(|e| e.catalog_id == "surge-xt")
            .cloned()
            .unwrap();
        assert_eq!(entry.formats.clap.as_ref().unwrap().plugin_ids, CLAP_IDS);
        assert_eq!(
            entry.formats.vst3.as_ref().unwrap().class_ids,
            [
                "abcdef019182faeb566d624153675854",
                "abcdef019182faeb566d624153465854"
            ]
        );
        entry
    }

    fn clap(id: &str) -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
            plugin_id: id.into(),
            name: id.into(),
            ..Default::default()
        }))
    }

    fn vst3(class_id: [u8; 16], name: &str) -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::vst3_host::Vst3PluginInfo {
            so_path: PathBuf::from("/x.vst3"),
            class_id,
            name: name.into(),
            is_instrument: true,
            sub_categories: String::new(),
            replaces: Vec::new(),
        }))
    }

    fn names(list: &[AnyPluginInfo]) -> Vec<String> {
        list.iter().map(|p| p.name().to_string()).collect()
    }

    #[test]
    fn only_a_loadable_installed_state_yields_plugins() {
        let entry = surge();
        let scanned = [clap(CLAP_IDS[0])];
        let record = Record {
            catalog_id: "surge-xt".into(),
            version: "1".into(),
            files: Vec::new(),
            installed_at: 0,
            data_dirs: Vec::new(),
            data_files: None,
            content: None,
        };
        let job = JobState::Probing;
        let yields = |s: &EntryStatus| draggable_plugins(&entry, s, &scanned).len();
        assert_eq!(yields(&EntryStatus::Installed(&record)), 1);
        assert_eq!(
            yields(&EntryStatus::InstalledBySystem(PathBuf::from("/x"))),
            1
        );
        assert_eq!(
            yields(&EntryStatus::InstalledByUser {
                path: PathBuf::from("/x"),
                version: None
            }),
            1
        );
        assert_eq!(
            yields(&EntryStatus::UpdateAvailable {
                installed: &record,
                latest: "2"
            }),
            1
        );
        for status in [
            EntryStatus::NotInstalled,
            EntryStatus::RestartToLoad(&record),
            EntryStatus::Busy(&job),
            EntryStatus::LinkOnly("u"),
            EntryStatus::Quarantined(None),
            EntryStatus::NeedsTool(Tool::SevenZ),
        ] {
            assert_eq!(yields(&status), 0);
        }
    }

    #[test]
    fn clap_is_preferred_and_the_entrys_id_order_wins() {
        let entry = surge();
        let status = EntryStatus::InstalledBySystem(PathBuf::new());
        let scanned = [
            clap(CLAP_IDS[1]),
            vst3(CLASS_IDS[0], "v0"),
            vst3(CLASS_IDS[1], "v1"),
            clap(CLAP_IDS[0]),
            clap("unrelated"),
        ];
        assert_eq!(
            names(&draggable_plugins(&entry, &status, &scanned)),
            [CLAP_IDS[0], CLAP_IDS[1]]
        );
    }

    #[test]
    fn a_vst3_only_install_yields_its_vst3_in_id_order() {
        let entry = surge();
        let status = EntryStatus::InstalledBySystem(PathBuf::new());
        let scanned = [
            vst3(CLASS_IDS[1], "v1"),
            vst3(CLASS_IDS[0], "v0"),
            clap("other"),
        ];
        assert_eq!(
            names(&draggable_plugins(&entry, &status, &scanned)),
            ["v0", "v1"]
        );
        assert!(draggable_plugins(&entry, &status, &[]).is_empty());
    }
}

mod visibility_tests {
    use super::*;
    use crate::plugin_key::PluginKey;
    use crate::plugin_prefs::{parse_keys, HiddenBy};
    use std::sync::Arc;

    fn clap(id: &str, path: &str) -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
            path: path.into(),
            plugin_id: id.into(),
            name: id.into(),
            ..Default::default()
        }))
    }

    fn ladspa(unique_id: u64) -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::ladspa::LadspaPluginInfo {
            path: "/usr/lib/ladspa/caps.so".into(),
            index: 0,
            unique_id,
            label: "L".into(),
            name: format!("L{unique_id}"),
            maker: String::new(),
            audio_in_count: 1,
            audio_out_count: 1,
            control_count: 0,
        }))
    }

    #[test]
    fn the_user_list_wins_then_the_editors_minus_the_users_overrides() {
        crate::settings::with_temp_config_home(|| {
            let mut web = WebCatalog::for_tests(&["ladspa:2601"], Vec::new());
            let (editor, plain) = (ladspa(2601), clap("org.a.plain", "/a.clap"));
            assert_eq!(web.prefs.hidden_by(&editor), Some(HiddenBy::Editor));
            assert_eq!(web.prefs.hidden_by(&plain), None);

            // Unhide an Editor-hidden plugin: the override shows it.
            web.prefs.set_hidden(&editor.key(), false).unwrap();
            assert_eq!(web.prefs.hidden_by(&editor), None);
            // Hide it again by hand: now it is the user's, and Unhide brings the override back.
            web.prefs.set_hidden(&editor.key(), true).unwrap();
            assert_eq!(web.prefs.hidden_by(&editor), Some(HiddenBy::User));
            web.prefs.set_hidden(&editor.key(), false).unwrap();
            assert_eq!(web.prefs.hidden_by(&editor), None);

            web.prefs.set_hidden(&plain.key(), true).unwrap();
            assert_eq!(web.prefs.hidden_by(&plain), Some(HiddenBy::User));
            web.prefs.set_hidden(&plain.key(), false).unwrap();
            assert_eq!(web.prefs.hidden_by(&plain), None);
            assert!(
                !crate::settings::load_plugin_prefs()
                    .hidden
                    .contains(&plain.key().to_string()),
                "unhiding a plugin the Editor never hid leaves no override behind"
            );
        });
    }

    #[test]
    fn hides_survive_a_restart_and_a_path_change() {
        crate::settings::with_temp_config_home(|| {
            let mut web = WebCatalog::for_tests(&["ladspa:2601"], Vec::new());
            let here = clap("org.a.plain", "/usr/lib/clap/a.clap");
            web.prefs.set_hidden(&here.key(), true).unwrap();
            web.prefs.set_hidden(&ladspa(2601).key(), false).unwrap();

            // A new session: the saved lists, a catalogue with the same Editor list.
            let saved = crate::settings::load_plugin_prefs();
            let mut again = WebCatalog::for_tests(&["ladspa:2601"], Vec::new());
            again.prefs.apply_saved(&saved);
            assert_eq!(
                again
                    .prefs
                    .hidden_by(&clap("org.a.plain", "/home/u/.clap/a.clap")),
                Some(HiddenBy::User)
            );
            assert_eq!(again.prefs.hidden_by(&ladspa(2601)), None);
        });
    }

    #[test]
    fn the_pickers_list_leaves_out_hidden_plugins_and_the_browser_list_keeps_them() {
        crate::settings::with_temp_config_home(|| {
            let mut web = WebCatalog::for_tests(&["ladspa:2601"], Vec::new());
            let all = vec![
                clap("org.a.one", "/one.clap"),
                clap("org.a.two", "/two.clap"),
                ladspa(2601),
            ];
            web.prefs.set_hidden(&all[1].key(), true).unwrap();
            let names =
                |v: &[AnyPluginInfo]| v.iter().map(|p| p.key().to_string()).collect::<Vec<_>>();
            assert_eq!(names(&web.prefs.visible_plugins(&all)), ["clap:org.a.one"]);
            let (visible, hidden) = web.prefs.partition_hidden(&all);
            assert_eq!(names(&visible), ["clap:org.a.one"]);
            let hidden: Vec<_> = hidden
                .iter()
                .map(|(p, by)| (p.key().to_string(), *by))
                .collect();
            assert_eq!(
                hidden,
                [
                    ("clap:org.a.two".to_string(), HiddenBy::User),
                    ("ladspa:2601".to_string(), HiddenBy::Editor)
                ]
            );
        });
    }

    #[test]
    fn an_install_record_is_found_by_the_file_or_the_bundle_holding_it() {
        let record = |id: &str, format, file: &str| Record {
            catalog_id: id.into(),
            version: "1".into(),
            files: vec![(format, PathBuf::from(file))],
            installed_at: 0,
            data_dirs: Vec::new(),
            data_files: None,
            content: None,
        };
        let web = WebCatalog::for_tests(
            &[],
            vec![
                record("flat", PluginFormat::Clap, "/home/u/.clap/Flat.clap"),
                record("bundle", PluginFormat::Vst3, "/home/u/.vst3/B.vst3"),
            ],
        );
        let id = |p: &str| {
            web.record_for_path(Path::new(p))
                .map(|r| r.catalog_id.as_str())
        };
        assert_eq!(id("/home/u/.clap/Flat.clap"), Some("flat"));
        assert_eq!(
            id("/home/u/.vst3/B.vst3/Contents/x86_64-linux/B.so"),
            Some("bundle")
        );
        assert_eq!(id("/usr/lib/clap/Flat.clap"), None);
        assert_eq!(id("/home/u/.clap/Flat.clap.other"), None);
    }

    #[test]
    fn junk_keys_in_the_saved_lists_are_dropped() {
        let parsed = parse_keys(["ladspa:5", "nonsense", "clap:", "clap:a.b"]);
        assert_eq!(parsed.len(), 2);
        assert!(parsed.contains(&PluginKey::new(PluginFormat::Ladspa, "5")));
    }
}

/// A smoke run is a test `timeout` kills, often mid-scan: it never arms a marker.
#[test]
fn a_smoke_run_arms_no_quarantine() {
    assert!(scan_quarantine(true).is_none());
    settings::with_temp_config_home(|| assert!(scan_quarantine(false).is_some()));
}

/// The app's scan with a quarantine leaves no marker once it is done.
#[test]
fn a_finished_scan_leaves_no_marker() {
    let dir = TestDir::new("slim-tools");
    let q = Quarantine::new(dir.path().join("quarantine"));
    let delay = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
    let web = WebCatalog::with_parts(
        Catalog::embedded(&mut LoadWarnings::default()),
        vec![record("delay", "1", delay.to_str().unwrap())],
        // A quarantined file the scan must skip, which also bypasses the scan cache, so this
        // scan really loads the libraries.
        vec![dir.path().join("Gone.clap")],
        Vec::new(),
        Box::new(|| Err(Refusal::UnknownEntry)),
    );
    let found = web.scan_plugins_into(Some(&q)).plugins;
    assert!(found
        .iter()
        .any(|p| p.format() == PluginFormat::Clap && p.path() == delay));
    assert!(q.pending().is_empty());
}

mod catalogue_refresh {
    use super::*;
    use crate::web_catalog::refresh_tests::{bytes, fake, served, source, Serve};

    /// An app on the embedded catalogue whose refresh reads from `fakes`, after one check.
    fn checked(manifest: Serve, signature: Serve) -> (SlimphonicApp, TestDir) {
        let dir = TestDir::new("slim-tools");
        let fakes = fake(manifest, signature);
        let mut app = SlimphonicApp::for_test();
        app.status.clear();
        app.web_catalog
            .set_refresh_source(source(dir.path(), &fakes));
        app.web_catalog.refresh_catalog_if_due();
        assert!(app.web_catalog.refresh_running());
        poll_until(&mut app, "the catalogue check", |w| !w.refresh_running());
        (app, dir)
    }

    fn embedded_date() -> String {
        Catalog::embedded(&mut LoadWarnings::default())
            .generated_at
            .clone()
    }

    #[test]
    fn an_accepted_catalogue_update_replaces_the_catalogue_in_use() {
        let (app, dir) = checked(served("newer.json"), served("newer.json.minisig"));
        let catalog = &app.web_catalog.catalog;
        assert_eq!(catalog.generated_at, "2099-01-01");
        assert!(catalog.plugins.is_empty());
        assert_eq!(catalog.hidden[0].key, "clap:org.example.refresh-fixture");
        assert_eq!(
            std::fs::read(dir.path().join("linux.json")).unwrap(),
            bytes("newer.json")
        );
        assert_eq!(app.status.text(), None);
    }

    #[test]
    fn a_refused_catalogue_update_keeps_the_catalogue_and_says_so_on_the_status_bar() {
        let (app, _dir) = checked(served("newer.json"), served("newer.json.other-key.minisig"));
        assert_eq!(app.web_catalog.catalog.generated_at, embedded_date());
        let message = app.status.text().unwrap();
        assert!(
            message.starts_with("Catalogue update refused: "),
            "{message}"
        );
    }

    #[test]
    fn an_unpublished_signature_keeps_the_catalogue_without_a_status_line() {
        let (app, _dir) = checked(served("newer.json"), Serve::Status(404));
        assert_eq!(app.web_catalog.catalog.generated_at, embedded_date());
        assert_eq!(app.status.text(), None);
    }

    #[test]
    fn a_second_check_waits_a_day() {
        let (mut app, _dir) = checked(served("newer.json"), Serve::Status(404));
        app.web_catalog.refresh_catalog_if_due();
        assert!(!app.web_catalog.refresh_running());
    }
}

/// A fake install folder with `Fake.clap` directly in it, a `~/.u-he` stand-in beside it, and a
/// catalogue knowing "fake".
struct AdoptRig {
    dir: TestDir,
    data: TestDir,
    catalog: Validated<Catalog>,
    id: String,
}

impl AdoptRig {
    fn new() -> Self {
        Self::with_catalog(|_| {})
    }

    fn with_catalog(edit: impl FnOnce(&mut serde_json::Value)) -> Self {
        let dir = TestDir::new("slim-tools");
        std::fs::write(dir.path().join("Fake.clap"), b"x").unwrap();
        let catalog = Rig::with_plugin().catalog(edit);
        let id = catalog
            .entry("fake")
            .unwrap()
            .formats
            .clap
            .as_ref()
            .unwrap()
            .plugin_ids[0]
            .clone();
        AdoptRig {
            dir,
            data: TestDir::new("slim-tools"),
            catalog,
            id,
        }
    }

    fn targets(&self) -> InstallFolders {
        InstallFolders {
            plugins: vec![(PluginFormat::Clap, self.dir.path().to_path_buf())],
            data: vec![(InstallTo::UHeData, self.data.path().to_path_buf())],
        }
    }

    /// Replaces `Fake.clap` by a bundle folder holding the library, as Firefly Synth 2 ships.
    fn bundle(&self) -> PathBuf {
        let bundle = self.dir.path().join("Fake.clap");
        std::fs::remove_file(&bundle).unwrap();
        let inner = bundle.join("Contents").join("x86_64-linux");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("Fake.clap"), b"x").unwrap();
        inner.join("Fake.clap")
    }

    fn adopt(&self, file: PathBuf, records: &[Record], version: Option<&str>) -> Vec<Record> {
        let scanned: HashMap<String, PathBuf> = [(self.id.clone(), file)].into();
        let versions: HashMap<String, String> = version
            .map(|v| (self.id.clone(), v.to_string()))
            .into_iter()
            .collect();
        adopt_unrecorded(
            &self.catalog.plugins,
            records,
            &scanned,
            &versions,
            &self.targets(),
            7,
        )
    }

    fn web(&self) -> WebCatalog {
        let env = Rig::with_plugin().env();
        WebCatalog::with_parts(
            Rig::with_plugin().catalog(|_| {}),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Box::new(move || Ok(env.clone())),
        )
    }
}

#[test]
fn a_plugin_directly_in_the_install_folder_gets_a_record_with_its_scanned_version() {
    let rig = AdoptRig::new();
    let file = rig.dir.path().join("Fake.clap");
    let found = rig.adopt(file.clone(), &[], Some("0.9"));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].catalog_id, "fake");
    assert_eq!(found[0].version, "0.9");
    assert_eq!(found[0].files, [(PluginFormat::Clap, file)]);
    assert_eq!(found[0].installed_at, 7);
    assert!(found[0].data_dirs.is_empty() && found[0].data_files.is_none());
    assert_eq!(
        rig.adopt(rig.dir.path().join("Fake.clap"), &[], None)[0].version,
        "unknown"
    );
}

#[test]
fn a_plugin_in_another_folder_or_a_subfolder_is_not_adopted() {
    let rig = AdoptRig::new();
    let other = TestDir::new("slim-tools");
    std::fs::write(other.path().join("Fake.clap"), b"x").unwrap();
    assert!(rig
        .adopt(other.path().join("Fake.clap"), &[], None)
        .is_empty());
    let sub = rig.dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("Fake.clap"), b"x").unwrap();
    assert!(rig.adopt(sub.join("Fake.clap"), &[], None).is_empty());
}

#[test]
fn a_bundle_folder_directly_in_the_install_folder_is_adopted_whole() {
    let rig = AdoptRig::new();
    let library = rig.bundle();
    let found = rig.adopt(library, &[], None);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].files,
        [(PluginFormat::Clap, rig.dir.path().join("Fake.clap"))]
    );
}

#[test]
fn a_library_in_a_plain_subfolder_is_not_adopted() {
    let rig = AdoptRig::new();
    let nested = rig.dir.path().join("sub").join("Contents");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("Fake.clap"), b"x").unwrap();
    assert!(rig.adopt(nested.join("Fake.clap"), &[], None).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn a_bundle_linked_in_from_elsewhere_is_not_adopted() {
    let rig = AdoptRig::new();
    let elsewhere = TestDir::new("slim-tools");
    let real = elsewhere.path().join("Real.clap").join("Contents");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join("Fake.clap"), b"x").unwrap();
    let link = rig.dir.path().join("Linked.clap");
    std::os::unix::fs::symlink(elsewhere.path().join("Real.clap"), &link).unwrap();
    assert!(rig
        .adopt(link.join("Contents").join("Fake.clap"), &[], None)
        .is_empty());
}

#[test]
fn a_data_folder_entry_is_adopted_with_its_folder_and_no_file_list() {
    let rig = AdoptRig::with_catalog(|e| {
        e["install"]["linux-x86_64"]["data"] =
            serde_json::json!({"install_to": "UHeData", "path": "*/Fake"});
        e["formats"]["clap"]["paths"] = serde_json::json!(["pre/Fake/Fake.so"]);
    });
    let file = rig.dir.path().join("Fake.clap");
    assert!(rig.adopt(file.clone(), &[], None)[0].data_dirs.is_empty());
    let folder = rig.data.path().join("Fake");
    std::fs::create_dir(&folder).unwrap();
    let found = rig.adopt(file, &[], None);
    assert_eq!(found[0].data_dirs, [folder]);
    assert!(found[0].data_files.is_none());
}

#[test]
fn an_entry_with_a_record_is_left_alone() {
    let rig = AdoptRig::new();
    let have = [record("fake", "1.0", "/elsewhere/Fake.clap")];
    assert!(rig
        .adopt(rig.dir.path().join("Fake.clap"), &have, None)
        .is_empty());
}

#[test]
fn a_link_only_entry_is_never_adopted() {
    let catalog = crate::web_catalog::manifest::Catalog::embedded(&mut Default::default());
    let vital = catalog.entry("vital").unwrap();
    let id = vital.formats.clap.as_ref().unwrap().plugin_ids[0].clone();
    let dir = TestDir::new("slim-tools");
    std::fs::write(dir.path().join("Vital.clap"), b"x").unwrap();
    let scanned: HashMap<String, PathBuf> = [(id, dir.path().join("Vital.clap"))].into();
    let targets = InstallFolders {
        plugins: vec![(PluginFormat::Clap, dir.path().to_path_buf())],
        data: Vec::new(),
    };
    let found = adopt_unrecorded(
        std::slice::from_ref(vital),
        &[],
        &scanned,
        &HashMap::new(),
        &targets,
        0,
    );
    assert!(found.is_empty());
}

#[test]
fn adopting_saves_once_and_nothing_to_adopt_saves_nothing() {
    crate::settings::with_temp_config_home(|| {
        let rig = AdoptRig::new();
        let mut web = rig.web();
        web.scanned = [(rig.id.clone(), rig.dir.path().join("Fake.clap"))].into();
        assert!(web.adopt_scanned(&InstallFolders::default()).is_none());
        assert!(crate::settings::load_web_installed().is_empty());
        let notice = web.adopt_scanned(&rig.targets()).unwrap();
        assert!(
            notice.starts_with("Took back 1 plugin installed earlier"),
            "{notice}"
        );
        assert_eq!(crate::settings::load_web_installed().len(), 1);
        assert!(web.adopt_scanned(&rig.targets()).is_none());
    });
}

#[test]
fn an_adopted_plugin_reads_as_installed_or_outdated_and_can_be_uninstalled() {
    crate::settings::with_temp_config_home(|| {
        let rig = AdoptRig::new();
        let mut web = rig.web();
        web.scanned = [(rig.id.clone(), rig.dir.path().join("Fake.clap"))].into();
        assert!(matches!(
            web.status_of("fake"),
            EntryStatus::InstalledBySystem(_)
        ));
        web.scanned_versions = [(rig.id.clone(), "1.0".to_string())].into();
        web.adopt_scanned(&rig.targets()).unwrap();
        let status = web.status_of("fake");
        assert!(matches!(status, EntryStatus::Installed(_)), "{status:?}");
        // No version known: the catalogue's is newer as far as we can tell.
        let mut web = rig.web();
        web.scanned = [(rig.id.clone(), rig.dir.path().join("Fake.clap"))].into();
        web.adopt_scanned(&rig.targets()).unwrap();
        assert!(matches!(
            web.status_of("fake"),
            EntryStatus::UpdateAvailable { .. }
        ));
    });
}

#[test]
fn a_users_own_library_is_skipped_named_for_rescan_and_loaded_again_by_rescan() {
    settings::with_temp_config_home(|| {
        // A bundled plugin the scan finds in its fixed roots stands in for the user's library:
        // no install record names it.
        let delay = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        // The marker of a load that never returned: the guard's drop never ran.
        std::mem::forget(Quarantine::in_settings().unwrap().arm(&delay).unwrap());

        let mut app = SlimphonicApp::for_test();
        assert!(
            !lists_plugin_from(&app, &delay),
            "the quarantined library was loaded"
        );
        let message = app.status.text().unwrap();
        assert!(
            message.contains("delay.clap crashed Slimphonic while it was being scanned")
                && message.ends_with("press Rescan in Manage plugins to try it again"),
            "{message}"
        );
        let listed = app
            .unloadable_plugins
            .iter()
            .find(|u| u.path == delay)
            .expect("the skipped library is listed as unloadable");
        assert_eq!(
            listed.reason,
            crate::plugin_library::QUARANTINED_USER_REASON
        );
        // The start-up re-check leaves it for Rescan.
        app.web_catalog.start_recheck(false);
        assert!(
            app.web_catalog.recheck.is_none(),
            "a user library was re-checked"
        );

        // What the Manage plugins Rescan pill does; a failed check's reason goes with it.
        let why = &mut app.web_catalog.quarantine_why;
        why.insert(delay.clone(), "crashed".into());
        app.web_catalog.release_user_quarantine();
        assert!(app.web_catalog.quarantine_why.is_empty());
        app.rescan_plugins(Rescan::Everything);
        assert!(lists_plugin_from(&app, &delay), "Rescan did not load it");
        assert!(Quarantine::in_settings().unwrap().pending().is_empty());
    });
}

#[test]
fn rescan_keeps_a_web_installed_file_quarantined_until_try_again() {
    settings::with_temp_config_home(|| {
        let delay = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let mut app = app_with_a_quarantined(&delay);
        app.rescan_plugins(Rescan::Changed);
        assert!(!lists_plugin_from(&app, &delay));
        assert_eq!(
            app.web_catalog.status_of("dexed"),
            EntryStatus::Quarantined(None)
        );
        assert_eq!(Quarantine::in_settings().unwrap().pending(), vec![delay]);
    });
}
