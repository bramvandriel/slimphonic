//! The Instruments and Effects tabs' "From web" section: the catalogue's entries that still
//! have something to do, inside the same tree as the scanned plugins. Driven through the real
//! Browser with the embedded catalogue, fake install plumbing and a temporary settings folder.

use super::plugin_visibility_tests::{button, click_text, frame, is_text, lists, y_of, Texts};
use super::*;
use crate::app_web_catalog::{InstallJob, JobState, WebCatalog};
use crate::settings::{with_temp_config_home, Record};
use crate::web_catalog::install::Refusal;
use crate::web_catalog::manifest::{Catalog, Entry, PluginKind};
use crate::web_catalog::refresh_tests::{fake, source, Serve};

fn catalog_app(records: Vec<Record>, quarantined: Vec<PathBuf>) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.available_plugins.clear();
    app.web_catalog = WebCatalog::with_parts(
        Catalog::embedded(&mut Default::default()),
        records,
        quarantined,
        Vec::new(),
        Box::new(|| Err(Refusal::UnknownEntry)),
    );
    app.left_tab = LeftTab::Instruments;
    app
}

fn entry(app: &SlimphonicApp, keep: impl Fn(&Entry) -> bool) -> &Entry {
    app.web_catalog
        .catalog
        .plugins
        .iter()
        .find(|e| keep(e))
        .expect("the embedded catalogue has such an entry")
}

fn record_of(entry: &Entry, version: &str, file: &str) -> Record {
    Record {
        catalog_id: entry.catalog_id.clone(),
        version: version.into(),
        files: vec![(crate::plugin_format::PluginFormat::Clap, file.into())],
        installed_at: 0,
        data_dirs: Vec::new(),
        data_files: None,
    }
}

fn in_section(app: &SlimphonicApp, instruments: bool) -> Vec<String> {
    let (picks, others) = crate::ui::web_tab::from_web_rows(app, instruments, "");
    picks.into_iter().chain(others).map(|r| r.id).collect()
}

fn double_click(app: &mut SlimphonicApp, ctx: &egui::Context, name: &str) {
    // The filter box shows the same text: the row is the lowest match.
    let drawn = frame(app, ctx, Vec::new());
    let pos = drawn
        .iter()
        .filter(|(t, _)| t.starts_with(name))
        .map(|(_, r)| r.center())
        .max_by(|a, b| a.y.total_cmp(&b.y))
        .expect("the row is drawn");
    let p = egui::PointerButton::Primary;
    frame(app, ctx, vec![egui::Event::PointerMoved(pos)]);
    for _ in 0..2 {
        frame(app, ctx, vec![button(pos, p, true)]);
        frame(app, ctx, vec![button(pos, p, false)]);
    }
    frame(app, ctx, Vec::new());
}

#[test]
fn from_web_sits_between_discovered_and_hidden_and_opens_and_closes() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = catalog_app(Vec::new(), Vec::new());
        let plugin = |name: &str, id: &str| {
            super::plugin_visibility_tests::clap(name, id, &["instrument"], "/x.clap")
        };
        app.available_plugins = vec![
            plugin("Slim Native One", "com.slimphonic.one"),
            plugin("Plain Synth", "org.a.plain"),
            plugin("Hidden Synth", "org.a.hidden"),
        ];
        let hide = crate::plugin_key::PluginKey::new(PluginFormat::Clap, "org.a.hidden");
        app.web_catalog.prefs.set_hidden(&hide, true).unwrap();
        let pick = entry(&app, |e| {
            e.kind == PluginKind::Instrument && e.score.editors_pick
        });
        let other = entry(&app, |e| {
            e.kind == PluginKind::Instrument && !e.score.editors_pick
        });
        let (pick, other) = (pick.name.clone(), other.name.clone());

        let texts = frame(&mut app, &ctx, Vec::new());
        let ys: Vec<f32> = ["Discovered", "From web", "Hidden"]
            .iter()
            .map(|h| y_of(&texts, h))
            .collect();
        assert!(ys[0] < ys[1] && ys[1] < ys[2], "{texts:?}");
        assert!(
            !lists(&texts, &pick),
            "From web is closed by default: {texts:?}"
        );

        click_text(&mut app, &ctx, "From web");
        let texts = frame(&mut app, &ctx, Vec::new());
        let (picks_y, other_y) = (y_of(&texts, "Editor's picks"), y_of(&texts, "All other"));
        assert!(y_of(&texts, "From web") < picks_y && picks_y < other_y);
        assert!(
            picks_y < y_of(&texts, &pick) && y_of(&texts, &pick) < other_y,
            "{texts:?}"
        );
        assert!(
            !lists(&texts, &other),
            "All other is closed by default: {texts:?}"
        );
        assert!(other_y < y_of(&texts, "Hidden"));

        click_text(&mut app, &ctx, "All other");
        assert!(lists(&frame(&mut app, &ctx, Vec::new()), &other));

        click_text(&mut app, &ctx, "From web");
        for _ in 0..30 {
            frame(&mut app, &ctx, Vec::new());
        }
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(
            !lists(&texts, &pick) && !lists(&texts, "Editor's picks"),
            "{texts:?}"
        );

        // Native and Discovered start open and collapse too.
        assert!(lists(&texts, "Plain Synth") && lists(&texts, "Slim Native One"));
        click_text(&mut app, &ctx, "Discovered");
        for _ in 0..30 {
            frame(&mut app, &ctx, Vec::new());
        }
        assert!(!lists(&frame(&mut app, &ctx, Vec::new()), "Plain Synth"));
    });
}

#[test]
fn from_web_lists_only_this_tabs_kind_and_both() {
    with_temp_config_home(|| {
        let app = catalog_app(Vec::new(), Vec::new());
        let ids = |instruments| in_section(&app, instruments);
        let (instruments, effects) = (ids(true), ids(false));
        for e in &app.web_catalog.catalog.plugins {
            let (in_i, in_e) = (
                instruments.contains(&e.catalog_id),
                effects.contains(&e.catalog_id),
            );
            match e.kind {
                PluginKind::Instrument => assert!(in_i && !in_e, "{}", e.name),
                PluginKind::Effect => assert!(!in_i && in_e, "{}", e.name),
                PluginKind::Both => assert!(in_i && in_e, "{}", e.name),
            }
        }
        // Picks and the rest are split on the editor's pick.
        let (picks, others) = crate::ui::web_tab::from_web_rows(&app, true, "");
        let by_id = |id: &str| {
            app.web_catalog
                .catalog
                .entry(id)
                .unwrap()
                .score
                .editors_pick
        };
        assert!(!picks.is_empty() && !others.is_empty());
        assert!(picks.iter().all(|r| by_id(&r.id)) && others.iter().all(|r| !by_id(&r.id)));
    });
}

#[test]
fn an_entry_leaves_from_web_only_when_nothing_is_left_to_do() {
    with_temp_config_home(|| {
        let mut app = catalog_app(Vec::new(), Vec::new());
        let ids: Vec<(String, Option<String>)> = app
            .web_catalog
            .catalog
            .plugins
            .iter()
            .filter(|e| e.kind != PluginKind::Effect)
            .map(|e| {
                (
                    e.catalog_id.clone(),
                    e.linux_install().and_then(|i| i.version.clone()),
                )
            })
            .collect();
        let plain = |id: &str| id != "vital" && id != "dexed";
        let mut free = ids.iter().filter(|(id, _)| plain(id));
        let (current, _) = free.next().unwrap().clone();
        let (installing, _) = free.next().unwrap().clone();
        let (failed, _) = free.next().unwrap().clone();
        let (stale, stale_latest) = free
            .find(|(_, v)| v.is_some())
            .map(|(i, v)| (i.clone(), v.clone()))
            .expect("an entry with a version");
        let (quarantined, _) = free.next().unwrap().clone();
        let by_system = "dexed".to_string();
        assert!(![&current, &installing, &failed, &stale, &quarantined].contains(&&by_system));
        let by_user = "vital".to_string();

        let version_of = |app: &SlimphonicApp, id: &str| {
            let e = app.web_catalog.catalog.entry(id).unwrap();
            (e.clone(), e.linux_install().and_then(|i| i.version.clone()))
        };
        let (cur_entry, cur_version) = version_of(&app, &current);
        let (stale_entry, _) = version_of(&app, &stale);
        let (q_entry, _) = version_of(&app, &quarantined);
        assert!(stale_latest.is_some());
        let records = vec![
            record_of(
                &cur_entry,
                cur_version.as_deref().unwrap_or("1"),
                "/no/current.clap",
            ),
            record_of(&stale_entry, "0.0.1-old", "/no/stale.clap"),
            record_of(&q_entry, "1", "/no/quarantined.clap"),
        ];
        let q_path = PathBuf::from("/no/quarantined.clap");
        app = catalog_app(records, vec![q_path]);
        for (id, state) in [
            (&installing, JobState::Downloading { bytes: 1, total: 4 }),
            (&failed, JobState::Failed("disk full".into())),
        ] {
            app.web_catalog.jobs.push(InstallJob {
                catalog_id: id.clone(),
                state,
                notes: Vec::new(),
            });
        }
        // Installed by the system: the scan finds the entry's own plugin id.
        let sys_entry = app.web_catalog.catalog.entry(&by_system).unwrap().clone();
        let sys_id = sys_entry
            .formats
            .clap
            .as_ref()
            .and_then(|c| c.plugin_ids.first().cloned());
        let listed = in_section(&app, true);
        // (stale needs an update only when its latest differs from the record: it does)
        if cur_version.is_some() {
            assert!(
                !listed.contains(&current),
                "{current} is installed and current"
            );
        }
        for present in [&installing, &failed, &stale, &quarantined, &by_user] {
            assert!(
                listed.contains(present),
                "{present} still has work: {listed:?}"
            );
        }
        {
            let id = sys_id.expect("Dexed has a CLAP id");
            let plugin =
                super::plugin_visibility_tests::clap(&sys_entry.name, &id, &[], "/sys.clap");
            app.available_plugins = vec![plugin];
            app.web_catalog.set_scanned(&app.available_plugins);
            assert!(
                !in_section(&app, true).contains(&by_system),
                "installed by the system"
            );
        }
    });
}

#[test]
fn the_filter_finds_a_from_web_entry_by_vendor_and_by_description_and_opens_its_section() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = catalog_app(Vec::new(), Vec::new());
        let sample = entry(&app, |e| e.catalog_id == "dexed").clone();
        let word = sample
            .description
            .split_whitespace()
            .find(|w| w.len() > 6 && w.chars().all(char::is_alphabetic))
            .expect("a long word")
            .to_string();
        assert!(!lists(&frame(&mut app, &ctx, Vec::new()), &sample.name));
        for query in [sample.vendor.clone(), word] {
            *app.browser_filters.get_mut(LeftTab::Instruments) = query.clone();
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(
                texts.iter().any(|(t, _)| is_text(t, &sample.name)),
                "{query} finds {}: {texts:?}",
                sample.name
            );
        }
        // A vendor matching nothing here lists nothing of the section.
        *app.browser_filters.get_mut(LeftTab::Instruments) = "zzzzqq".into();
        let texts: Texts = frame(&mut app, &ctx, Vec::new());
        assert!(
            !lists(&texts, "From web") && lists(&texts, "No matches."),
            "{texts:?}"
        );
    });
}

#[test]
fn a_double_click_on_a_from_web_row_installs_or_asks_before_a_big_download() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = catalog_app(Vec::new(), Vec::new());
        let small = entry(&app, |e| {
            e.kind == PluginKind::Instrument
                && e.linux_install()
                    .is_some_and(|i| i.size_bytes.unwrap_or(0) < 1_000_000)
                && e.linux_install().is_some_and(|i| {
                    i.kind != crate::web_catalog::manifest::InstallKind::ManualLink
                })
                && !e.is_closed_source()
        })
        .clone();
        let big = entry(&app, |e| e.catalog_id == "cardinal").clone();
        for target in [&small, &big] {
            *app.browser_filters.get_mut(LeftTab::Instruments) = target.name.clone();
            double_click(&mut app, &ctx, &target.name);
        }
        // The fake plumbing refuses the small one: a failed job proves the install started.
        assert!(
            matches!(
                app.web_catalog.job_of(&small.catalog_id).map(|j| &j.state),
                Some(JobState::Failed(_))
            ),
            "the small entry's install was started"
        );
        // The big one waits for the user's yes.
        assert_eq!(
            app.web_tab
                .pending_download
                .as_ref()
                .map(|(id, _)| id.as_str()),
            Some("cardinal")
        );
        assert!(app.web_catalog.job_of("cardinal").is_none());
    });
}

#[test]
fn the_plugin_tab_triggers_the_daily_catalogue_refresh() {
    with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = catalog_app(Vec::new(), Vec::new());
        let dir = crate::web_catalog::tools_tests::TempDir::new();
        let fakes = fake(Serve::Status(404), Serve::Status(404));
        app.web_catalog
            .set_refresh_source(source(dir.path(), &fakes));
        assert!(!app.web_catalog.refresh_running());
        frame(&mut app, &ctx, Vec::new());
        assert!(app.web_catalog.refresh_running());
    });
}
