//! Test-only: the app side of Online libraries against an in-process child (pipes and
//! scripted lines), and the editor-window rule with the online window in it.

use std::io::Write;
use std::time::{Duration, Instant};

use super::{
    format_size, Link, Notice, OnlineLibraries, MIN_SHOW_SECS,
    ONLINE_WINDOW_DESTROY_AFTER_HIDDEN_SECS, SHOW_AFTER_ARRIVAL_SECS,
};
use crate::editor_window::EditorWindow;
use crate::online_libraries::protocol::{to_line, Command, Event};
use test_tmp::TestDir;

/// A fake child: the app's side linked to pipes the test writes events into.
struct Fake {
    online: OnlineLibraries,
    events: std::io::PipeWriter,
    commands: std::io::PipeReader,
    _stderr: std::io::PipeWriter,
    dir: TestDir,
}

fn fake(name: &str) -> Fake {
    let dir = TestDir::new(&format!("online_app_{name}"));
    let mut online = OnlineLibraries::with_folders(dir.join("data"), dir.join("Online"));
    let (stdout_r, stdout_w) = std::io::pipe().unwrap();
    let (stdin_r, stdin_w) = std::io::pipe().unwrap();
    let (stderr_r, stderr_w) = std::io::pipe().unwrap();
    online.attach(Link::new(stdin_w, stdout_r, stderr_r, || {}), None);
    Fake {
        online,
        events: stdout_w,
        commands: stdin_r,
        _stderr: stderr_w,
        dir,
    }
}

impl Fake {
    fn say(&mut self, event: &Event) {
        self.events.write_all(to_line(event).as_bytes()).unwrap();
    }

    fn say_raw(&mut self, line: &str) {
        writeln!(self.events, "{line}").unwrap();
    }

    /// Polls until `done` holds of the session (the reader thread is asynchronous).
    fn poll_until(&mut self, done: impl Fn(&OnlineLibraries) -> bool) -> Vec<Notice> {
        let mut notices = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(&self.online) {
            notices.extend(self.online.poll());
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
        notices.extend(self.online.poll());
        notices
    }
}

#[test]
fn events_reach_the_session_and_unreadable_lines_are_skipped() {
    let mut f = fake("events");
    f.say_raw("running 1 test");
    f.say_raw("{garbage");
    f.say(&Event::Ready {
        engine: "WebKitGTK 2.52.6".into(),
    });
    f.say(&Event::DownloadsActive(2));
    f.poll_until(|o| o.downloads_active == 2);
    assert_eq!(f.online.engine.as_deref(), Some("WebKitGTK 2.52.6"));
}

#[test]
fn a_download_inside_its_folder_is_noticed_and_one_outside_is_not() {
    let mut f = fake("downloaded");
    let folder = f.online.folder(0);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("kick.wav"), b"x").unwrap();
    std::fs::write(f.dir.join("outside.wav"), b"x").unwrap();
    f.say(&Event::Downloaded {
        site: "splice".into(),
        name: "outside.wav".into(),
        path: folder.join("../../outside.wav").to_string_lossy().into(),
    });
    f.say(&Event::Downloaded {
        site: "splice".into(),
        name: "kick.wav".into(),
        path: folder.join("kick.wav").to_string_lossy().into(),
    });
    f.say(&Event::DownloadsActive(9));
    let notices = f.poll_until(|o| o.downloads_active == 9);
    assert_eq!(
        notices
            .iter()
            .filter(|n| matches!(n, Notice::Downloaded { .. }))
            .count(),
        1
    );
    assert!(notices.contains(&Notice::Downloaded {
        site: "splice".into(),
        path: folder.join("kick.wav"),
    }));
    assert!(notices
        .iter()
        .any(|n| matches!(n, Notice::Status(s) if s.starts_with("Ignored a download outside"))));
}

#[test]
fn a_changed_page_is_reported_once_per_session() {
    let mut f = fake("mismatch");
    for _ in 0..2 {
        f.say(&Event::RecipeMismatch {
            site: "bandlab".into(),
            url: "https://www.bandlab.com/sounds/home".into(),
            missing: vec![],
        });
    }
    f.say(&Event::DownloadsActive(1));
    let notices = f.poll_until(|o| o.downloads_active == 1);
    assert_eq!(
        notices,
        [Notice::Status(
            "BandLab's page has changed: showing the full site".into()
        )]
    );
}

#[test]
fn a_child_that_stops_mid_session_is_noticed_and_reported() {
    let mut f = fake("eof");
    let events = std::mem::replace(&mut f.events, std::io::pipe().unwrap().1);
    drop(events);
    let notices = f.poll_until(|o| !o.has_child());
    assert!(f.online.stopped.is_some());
    assert_eq!(
        notices,
        [Notice::Status(
            "Online libraries: the web view stopped".into()
        )]
    );
}

#[test]
fn a_child_asked_to_quit_is_not_reported_as_stopped() {
    let mut f = fake("quit");
    f.online.quit_child();
    let events = std::mem::replace(&mut f.events, std::io::pipe().unwrap().1);
    drop(events);
    let notices = f.poll_until(|o| !o.has_child());
    assert!(notices.is_empty() && f.online.stopped.is_none());
}

#[test]
fn a_quitting_child_keeps_its_grace_however_often_it_is_asked() {
    let mut f = fake("quit_open");
    f.online.hide(0.0);
    let later = ONLINE_WINDOW_DESTROY_AFTER_HIDDEN_SECS + 1.0;
    f.online.destroy_if_hidden_long(later);
    // Read to its end: the writer thread is gone.
    std::io::Read::read_to_string(&mut f.commands, &mut String::new()).unwrap();
    // The root pass asks every frame, and polls after it.
    for _ in 0..3 {
        f.online.destroy_if_hidden_long(later);
        f.online.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    let child = f.online.child.as_ref().expect("its grace is not over");
    assert!(!child.link.is_closed());
}

#[test]
fn a_bare_links_far_side_takes_the_newest_size_and_can_close_it() {
    let (link, commands, events) = Link::pair(|| {});
    for size in [[1, 1], [2, 2]] {
        link.send(Command::Size(size));
    }
    assert_eq!(commands.try_next(), Some(Command::Size([2, 2])));
    assert_eq!(commands.try_next(), None);
    link.send(Command::Size([3, 3]));
    assert_eq!(commands.try_next(), Some(Command::Size([3, 3])));
    events.close();
    assert!(link.is_closed());
}

#[test]
fn a_child_that_never_reads_does_not_block_the_gui() {
    let f = fake("stuck");
    let started = Instant::now();
    for i in 0..10_000u32 {
        f.online.send(Command::Size([i, i]));
    }
    for _ in 0..20_000 {
        f.online.send(Command::Back);
    }
    assert!(started.elapsed() < Duration::from_secs(2), "sending waited");
    assert!(f.online.child.as_ref().unwrap().link.is_unresponsive());
}

#[test]
fn sizes_coalesce_into_the_newest() {
    let mut f = fake("sizes");
    for i in 1..=500u32 {
        f.online.send(Command::Size([i, i]));
    }
    f.online.send(Command::Quit);
    let mut text = String::new();
    std::io::Read::read_to_string(&mut f.commands, &mut text).unwrap();
    let sizes: Vec<&str> = text.lines().filter(|l| l.contains("size")).collect();
    // How many are written depends on how fast the writer runs; never more than were
    // sent, and the newest always arrives last.
    assert!(
        !sizes.is_empty() && sizes.len() <= 500,
        "{} sizes written",
        sizes.len()
    );
    assert_eq!(sizes.last(), Some(&"{\"size\":[500,500]}"));
    assert_eq!(text.lines().last(), Some("\"quit\""));
}

#[test]
fn hidden_online_window_is_not_destroyed_while_downloading() {
    let mut f = fake("downloading");
    f.say(&Event::DownloadsActive(1));
    f.poll_until(|o| o.downloads_active == 1);
    f.online.shown();
    f.online.hide(0.0);
    assert!(!f
        .online
        .destroy_if_hidden_long(ONLINE_WINDOW_DESTROY_AFTER_HIDDEN_SECS + 1.0));
}

#[test]
fn destroyed_after_last_download_finishes() {
    let mut f = fake("finished");
    f.say(&Event::DownloadsActive(1));
    f.poll_until(|o| o.downloads_active == 1);
    f.online.hide(0.0);
    let later = ONLINE_WINDOW_DESTROY_AFTER_HIDDEN_SECS + 1.0;
    assert!(!f.online.destroy_if_hidden_long(later));
    f.say(&Event::DownloadsActive(0));
    f.poll_until(|o| o.downloads_active == 0);
    assert!(!f.online.destroy_if_hidden_long(later - 2.0), "not yet due");
    assert!(f.online.destroy_if_hidden_long(later));
}

#[test]
fn the_online_window_takes_part_in_the_one_editor_rule() {
    let ctx = crate::fonts::context();
    let mut app = crate::SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(crate::InstrumentKind::TriadicSynth);
    let id = app.tracks[idx].id;
    app.open_editor(EditorWindow::OnlineLibraries);
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::OnlineLibraries)
    );
    app.open_editor(EditorWindow::Instrument(id));
    assert_eq!(app.open_editor_window(), Some(EditorWindow::Instrument(id)));
    assert!(!app.online().show && app.online().hidden_since.is_some());
    app.open_editor(EditorWindow::OnlineLibraries);
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::OnlineLibraries)
    );
    assert!(app.online().hidden_since.is_none());
    app.close_editor();
    assert_eq!(app.open_editor_window(), None);
}

#[test]
fn the_online_window_output_reaches_the_app() {
    use crate::ui::online_libraries_ui::OnlineWindowOutput;
    let ctx = crate::fonts::context();
    let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
    app.open_editor(EditorWindow::OnlineLibraries);
    // The root pass places the window, which is when its placement starts to exist.
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        let ctx = &ui.ctx().clone();
        app.draw_online_libraries_window(ctx)
    });
    app.playing = true;
    let at = egui::pos2(120.0, 80.0);
    app.online_io.lock().unwrap().out = OnlineWindowOutput {
        position: Some(at),
        close: true,
        transport: true,
    };
    app.apply_online_window_output();
    assert_eq!(
        app.window_placements
            .last_seen(EditorWindow::OnlineLibraries),
        Some(at)
    );
    assert!(!app.playing, "Ctrl+Space stopped the song");
    assert_eq!(app.open_editor_window(), None, "the editor closed");
    assert_eq!(
        app.online_io.lock().unwrap().out,
        OnlineWindowOutput::default()
    );
}

#[test]
fn a_change_the_root_pass_saw_repaints_the_online_window_only_then() {
    let ctx = crate::fonts::context();
    // Without it egui runs a deferred viewport inline, as an embedded one.
    ctx.set_embed_viewports(false);
    let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
    app.open_editor(EditorWindow::OnlineLibraries);
    let viewport = egui::ViewportId::from_hash_of("online_libraries");
    let delay = |app: &mut crate::SlimphonicApp| {
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_online_libraries_window(ctx)
        });
        out.viewport_output[&viewport].repaint_delay
    };
    let _ = delay(&mut app);
    assert!(delay(&mut app) > Duration::from_secs(1), "nothing changed");
    // A child event: the next poll flags the window.
    let mut f = fake("repaint");
    f.say(&Event::Ready {
        engine: "WebKitGTK 2.52.6".into(),
    });
    f.poll_until(|o| o.engine.is_some());
    assert!(f.online.window_changed, "a polled event flags the window");
    app.online().window_changed = true;
    assert!(
        delay(&mut app) < Duration::from_millis(10),
        "the window repaints"
    );
    assert!(!app.online().window_changed, "once");
}

#[test]
fn a_sound_downloaded_for_the_project_is_saved_under_its_project_name() {
    // Saving touches the settings file (recent projects): never the user's real one.
    crate::settings::with_temp_config_home(saved_under_its_project_name);
}

fn saved_under_its_project_name() {
    let dir = TestDir::new("online_app_for_project");
    let staging = dir.join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    let staged = staging.join("Splice_KICK_123 [one shot].wav");
    crate::app_samples::sample_clip_instance_tests::write_test_wav(&staged, 44100, 441);
    let ctx = crate::fonts::context();
    let mut app = crate::SlimphonicApp::new(ctx, None, None);
    app.online().project_staging = staging.clone();
    let id = app.find_or_create_sample_clip(&staged).unwrap();
    app.set_sample_clip_name(id, "Big kick").unwrap();
    let project = dir.join("project");
    app.save_project_as(project.clone()).unwrap();
    let clip = app.sample_library.iter().find(|c| c.id == id).unwrap();
    assert_eq!(
        clip.path,
        crate::project::sample_path_for(&project.join("samples"), "Big kick", &staged)
    );
    assert!(clip.path.is_file());
    assert!(
        staged.is_file(),
        "the staged file stays for undo steps from before the save"
    );
}

#[test]
fn the_toggle_sends_where_downloads_go() {
    let mut f = fake("toggle");
    f.online.set_to_project(true);
    f.online.set_to_project(false);
    f.online.send(Command::Quit);
    let mut text = String::new();
    std::io::Read::read_to_string(&mut f.commands, &mut text).unwrap();
    let staging = serde_json::to_string(&f.online.project_staging).unwrap();
    assert_eq!(
        text.lines().collect::<Vec<_>>(),
        [
            "{\"download_into\":null}",
            format!("{{\"download_into\":{staging}}}").as_str(),
            "{\"download_into\":null}",
            "\"quit\"",
        ]
    );
}

#[test]
fn a_project_download_becomes_a_project_sample_notice() {
    let mut f = fake("project_notice");
    std::fs::create_dir_all(&f.online.project_staging).unwrap();
    let path = f.online.project_staging.join("loop.wav");
    std::fs::write(&path, b"x").unwrap();
    f.say(&Event::Downloaded {
        site: "bandlab".into(),
        name: "loop.wav".into(),
        path: path.to_string_lossy().into(),
    });
    f.say(&Event::DownloadsActive(3));
    let notices = f.poll_until(|o| o.downloads_active == 3);
    assert_eq!(notices, [Notice::ForProject { path }]);
}

#[test]
fn a_second_app_cannot_take_the_same_data_folder() {
    let dir = TestDir::new("online_app_lock");
    let mut first = OnlineLibraries::with_folders(dir.to_path_buf(), dir.join("Online"));
    let mut second = OnlineLibraries::with_folders(dir.to_path_buf(), dir.join("Online"));
    first.take_lock().unwrap();
    assert_eq!(
        second.take_lock().unwrap_err(),
        "Online libraries are open in another Slimphonic window"
    );
    drop(first);
    // Another test forking a child meanwhile holds a copy of the lock until that child
    // execs (the descriptor is close-on-exec), so the release can lag a moment.
    let deadline = Instant::now() + Duration::from_secs(5);
    while second.take_lock().is_err() {
        assert!(Instant::now() < deadline, "the lock was never released");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn write_zip(path: &std::path::Path, files: &[(&str, &[u8])]) {
    let entries: Vec<(&str, &[u8], u32)> = files.iter().map(|(n, d)| (*n, *d, 0o644)).collect();
    std::fs::write(path, crate::web_catalog::tools_tests::zip_bytes(&entries)).unwrap();
}

#[test]
// Linux only: online libraries and their unzip exist on Linux only (docs/windows-port.md, decision 4).
#[cfg(target_os = "linux")]
fn a_pack_unpacks_into_its_folder_and_the_archive_goes() {
    let dir = TestDir::new("online_app_unpack");
    let (folder, incoming) = (dir.join("Splice"), dir.join(".incoming"));
    std::fs::create_dir_all(&incoming).unwrap();
    let zip = dir.join("Drums [Vol 1].zip");
    write_zip(
        &zip,
        &[
            ("Drums/Kick [Dry].wav", b"kick"),
            ("Drums/sub/snare.wav", b"snare"),
            ("__MACOSX/Drums/._Kick [Dry].wav", b"junk"),
            ("Drums/.DS_Store", b"junk"),
            ("source.json", br#"{"licence": "CC0-1.0", "source": 5}"#),
        ],
    );
    let (url, bytes) = ("https://x/drums.zip", std::fs::read(&zip).unwrap());
    let signed = "https://me:key@x/drums.zip?token=1#part";
    let target = super::unpack_pack(&zip, &folder, &incoming, signed, "Splice").unwrap();
    assert_eq!(target, folder.join("Drums [Vol 1]"));
    let note: serde_json::Value =
        serde_json::from_slice(&std::fs::read(target.join(sfz::SOURCE_FILE)).unwrap()).unwrap();
    assert_eq!(
        (&note["source"], &note["site"], &note["archive_bytes"]),
        (&url.into(), &"Splice".into(), &bytes.len().into())
    );
    assert_eq!(note["archive_sha256"].as_str().map(str::len), Some(64));
    assert_eq!(note["licence"], "CC0-1.0", "the pack's own is kept");
    assert_eq!(
        std::fs::read(target.join("Drums/Kick [Dry].wav")).unwrap(),
        b"kick"
    );
    assert!(target.join("Drums/sub/snare.wav").is_file());
    assert!(!target.join("__MACOSX").exists() && !target.join("Drums/.DS_Store").exists());
    assert!(
        !zip.exists(),
        "the archive is deleted after a verified unpack"
    );
    assert_eq!(std::fs::read_dir(&incoming).unwrap().count(), 0);
    // The same pack again replaces the first.
    write_zip(&zip, &[("Drums/Kick [Dry].wav", b"kick 2")]);
    assert_eq!(
        super::unpack_pack(&zip, &folder, &incoming, "", "Splice").unwrap(),
        folder.join("Drums [Vol 1]")
    );
    assert_eq!(
        std::fs::read(target.join("Drums/Kick [Dry].wav")).unwrap(),
        b"kick 2"
    );
    assert!(
        !target.join("Drums/sub").exists(),
        "the old pack's files went with it"
    );
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
}

#[test]
// Linux only: online libraries and their unzip exist on Linux only (docs/windows-port.md, decision 4).
#[cfg(target_os = "linux")]
fn an_unsafe_pack_is_refused_and_kept() {
    let dir = TestDir::new("online_app_unsafe_pack");
    let (folder, incoming) = (dir.join("Splice"), dir.join(".incoming"));
    std::fs::create_dir_all(&incoming).unwrap();
    let zip = dir.join("evil.zip");
    write_zip(&zip, &[("ok.wav", b"x"), ("../escape.wav", b"x")]);
    let why = super::unpack_pack(&zip, &folder, &incoming, "", "Splice").unwrap_err();
    assert!(why.contains("unsafe member name"), "{why}");
    assert!(zip.exists(), "a refused archive stays");
    assert!(!dir.join("escape.wav").exists());
    assert_eq!(std::fs::read_dir(&incoming).unwrap().count(), 0);
}

#[test]
fn the_long_lived_childs_environment_is_a_desktops_not_ours() {
    use std::ffi::{OsStr, OsString};
    let ours: Vec<(OsString, OsString)> = [
        ("DISPLAY", ":0"),
        ("LANG", "nl_NL.UTF-8"),
        ("SystemRoot", "C:\\Windows"),
        ("GDK_BACKEND", "wayland"),
        ("AWS_SECRET_ACCESS_KEY", "x"),
        ("GTK_IM_MODULE", "ibus"),
        ("WEBKIT_DISABLE_DMABUF_RENDERER", "1"),
        ("NOT_WEBKIT_X", "1"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    let env = crate::web_catalog::tools::long_lived_env(
        ours,
        &[
            ("GDK_BACKEND", OsStr::new("x11")),
            ("SLIMPHONIC_WEB", OsStr::new("{}")),
        ],
    );
    let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    assert_eq!(get("DISPLAY"), Some(":0".into()));
    assert_eq!(get("LANG"), Some("nl_NL.UTF-8".into()));
    assert_eq!(get("SystemRoot"), Some("C:\\Windows".into()));
    assert_eq!(get("GDK_BACKEND"), Some("x11".into()));
    assert_eq!(get("SLIMPHONIC_WEB"), Some("{}".into()));
    assert_eq!(get("AWS_SECRET_ACCESS_KEY"), None);
    assert_eq!(get("LC_ALL"), None);
    assert_eq!(get("GTK_IM_MODULE"), Some("ibus".into()));
    assert_eq!(get("WEBKIT_DISABLE_DMABUF_RENDERER"), Some("1".into()));
    assert_eq!(get("NOT_WEBKIT_X"), None);
}

#[test]
fn hiding_adding_and_removing_libraries_from_the_settings_tab() {
    use crate::ui::online_libraries_ui::{apply_settings_edit, SettingsEdit};
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("online_app_settings_tab");
        let mut online = OnlineLibraries::with_folders(dir.join("data"), dir.join("Online"));
        let n = online.recipes.len();
        apply_settings_edit(
            &mut online,
            &SettingsEdit::Show {
                id: "looperman".into(),
                on: false,
            },
        );
        assert_eq!(online.recipes.len(), n - 1);
        assert!(online.recipes.iter().all(|r| r.id != "looperman"));
        assert_eq!(
            crate::settings::load_online_libraries().hidden,
            ["looperman"]
        );
        online.add_form.name = "Mine".into();
        online.add_form.home = "https://mine.example.com/sounds".into();
        apply_settings_edit(&mut online, &SettingsEdit::Add);
        assert_eq!(online.add_error, None);
        assert_eq!(online.recipes.last().unwrap().name, "Mine");
        assert!(
            online.add_form.name.is_empty(),
            "the form clears after an add"
        );
        online.add_form.name = "mine".into();
        online.add_form.home = "https://x.com/".into();
        apply_settings_edit(&mut online, &SettingsEdit::Add);
        assert!(online.add_error.as_deref().unwrap().contains("already"));
        apply_settings_edit(
            &mut online,
            &SettingsEdit::Remove {
                name: "Mine".into(),
            },
        );
        assert!(online.recipes.iter().all(|r| r.name != "Mine"));
        assert_eq!(online.pages.len(), online.recipes.len());
    });
}

#[test]
fn the_last_library_on_cannot_be_switched_off() {
    use crate::ui::online_libraries_ui::{edited_settings, SettingsEdit};
    let dir = TestDir::new("online_app_last_on");
    let mut online = OnlineLibraries::with_folders(dir.join("data"), dir.join("Online"));
    let mut settings = online.settings.clone();
    settings.hidden = online
        .recipes
        .iter()
        .skip(1)
        .map(|r| r.id.clone())
        .collect();
    online.settings = settings.clone();
    online.recipes = crate::online_libraries::recipe::active(&settings);
    assert_eq!(online.recipes.len(), 1);
    let only = online.recipes[0].id.clone();
    let why = edited_settings(
        &online,
        &SettingsEdit::Show {
            id: only,
            on: false,
        },
    )
    .unwrap_err();
    assert!(why.contains("always stays on"), "{why}");
}

/// The window's status line follows a download: started at 0 %, its progress, gone once it
/// arrived; and a failure the child could not name clears with the last one running.
#[test]
fn a_running_download_is_tracked_from_start_to_arrival() {
    let mut f = fake("transfers");
    let folder = f.online.folder(0).join("2026-10-30");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("kick.wav"), b"x").unwrap();
    let site = f.online.recipes[0].id.clone();
    f.say(&Event::DownloadStarted {
        site: site.clone(),
        name: "kick.wav".into(),
        url: String::new(),
    });
    f.say(&Event::DownloadProgress {
        site: site.clone(),
        name: "kick.wav".into(),
        received: 40,
        total: Some(100),
    });
    f.poll_until(|o| o.transfers.first().is_some_and(|t| t.received == 40));
    assert!(
        !f.online.transfers[0].to_project,
        "started while the toggle said Library"
    );
    f.online.set_to_project(true);
    assert!(
        !f.online.transfers[0].to_project,
        "the toggle does not move a running one"
    );
    f.online.set_to_project(false);
    // The file arrives numbered: the row is still found by the name it was announced under.
    f.say(&Event::Downloaded {
        site: site.clone(),
        name: "kick.wav".into(),
        path: folder.join("kick (2).wav").to_string_lossy().into(),
    });
    f.poll_until(|o| o.transfers.first().is_some_and(|t| t.finished_at.is_some()));
    f.online.now = SHOW_AFTER_ARRIVAL_SECS + 0.1;
    f.poll_until(|o| o.transfers.is_empty());
    f.say(&Event::DownloadStarted {
        site,
        name: "snare.wav".into(),
        url: String::new(),
    });
    f.poll_until(|o| o.transfers.len() == 1);
    f.say(&Event::DownloadsActive(0));
    f.poll_until(|o| o.transfers.is_empty());
}

/// A pack downloaded "for the project" is a library all the same: it unpacks into its
/// service's day folder, not into the project's staging folder.
#[test]
// Linux only: online libraries and their unzip exist on Linux only (docs/windows-port.md, decision 4).
#[cfg(target_os = "linux")]
fn a_pack_downloaded_for_the_project_unpacks_into_the_library() {
    let mut f = fake("project_pack");
    f.online.set_to_project(true);
    std::fs::create_dir_all(&f.online.project_staging).unwrap();
    let zip = f.online.project_staging.join("Loops.zip");
    write_zip(&zip, &[("Loops/a.wav", b"a")]);
    let site = f.online.recipes[0].id.clone();
    f.say(&Event::Downloaded {
        site: site.clone(),
        name: "pack.zip".into(),
        path: zip.to_string_lossy().into(),
    });
    let unpacked = f
        .online
        .folder(0)
        .join(crate::online_libraries::downloads::today())
        .join("Loops");
    let notices = f.poll_until(|_| unpacked.join("Loops/a.wav").is_file());
    assert!(!notices.is_empty());
    assert!(!f.online.project_staging.join("Loops").exists());
}

/// A small file arrives within one poll: it still shows, full, for `SHOW_AFTER_ARRIVAL_SECS`.
#[test]
fn a_download_that_arrives_at_once_still_shows_for_its_minimum_time() {
    let mut f = fake("transfer_race");
    let folder = f.online.folder(0).join("2026-10-30");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("kick.wav"), b"x").unwrap();
    let site = f.online.recipes[0].id.clone();
    f.online.now = 10.0;
    f.say(&Event::DownloadStarted {
        site: site.clone(),
        name: "kick.wav".into(),
        url: String::new(),
    });
    f.say(&Event::Downloaded {
        site,
        name: "kick.wav".into(),
        path: folder.join("kick.wav").to_string_lossy().into(),
    });
    f.say(&Event::DownloadsActive(0));
    f.poll_until(|o| o.downloads_active == 0 && !o.transfers.is_empty());
    assert_eq!(f.online.transfers.len(), 1, "not gone in the same poll");
    assert_eq!(f.online.transfers[0].fraction(), Some(1.0), "shown full");
    f.online.now = 10.0 + MIN_SHOW_SECS - 0.1;
    f.online.poll();
    assert_eq!(f.online.transfers.len(), 1, "still there at 1.4 s");
    f.online.now = 10.0 + SHOW_AFTER_ARRIVAL_SECS - 0.1;
    f.online.poll();
    assert_eq!(
        f.online.transfers.len(),
        1,
        "an arrived row stays until 4 s"
    );
    f.online.now = 10.0 + SHOW_AFTER_ARRIVAL_SECS + 0.1;
    f.online.poll();
    assert!(f.online.transfers.is_empty(), "gone after it");
}

/// An unknown total keeps the bar sweeping with the bytes so far; a known one gives a
/// fraction; a failure goes at once.
#[test]
fn a_transfer_shows_its_bytes_or_its_fraction_and_a_failure_goes_at_once() {
    let mut f = fake("transfer_sizes");
    let site = f.online.recipes[0].id.clone();
    let name = || "loop.wav".to_string();
    f.say(&Event::DownloadStarted {
        site: site.clone(),
        name: name(),
        url: String::new(),
    });
    f.say(&Event::DownloadProgress {
        site: site.clone(),
        name: name(),
        received: 300_000,
        total: None,
    });
    f.poll_until(|o| o.transfers.first().is_some_and(|t| t.received == 300_000));
    let t = &f.online.transfers[0];
    assert_eq!(
        (t.fraction(), t.size_text().as_deref()),
        (None, Some("300 KB"))
    );
    f.say(&Event::DownloadProgress {
        site: site.clone(),
        name: name(),
        received: 250,
        total: Some(1000),
    });
    f.poll_until(|o| o.transfers.first().is_some_and(|t| t.total == Some(1000)));
    let t = &f.online.transfers[0];
    assert_eq!(
        (t.fraction(), t.size_text().as_deref()),
        (Some(0.25), Some("1 KB"))
    );
    f.say(&Event::DownloadFailed {
        site,
        name: name(),
        error: "no".into(),
    });
    f.poll_until(|o| o.transfers.is_empty());
}

#[test]
fn sizes_are_written_in_kilobytes_and_megabytes() {
    assert_eq!(format_size(3), "3 B");
    assert_eq!(format_size(850_000), "850 KB");
    assert_eq!(format_size(1_200_000), "1.2 MB");
    assert_eq!(format_size(2_500_000_000), "2.5 GB");
}

#[test]
fn downloads_go_to_the_library_by_default() {
    let mut f = fake("default_target");
    assert!(!f.online.to_project);
    f.online.send(Command::Quit);
    let mut text = String::new();
    std::io::Read::read_to_string(&mut f.commands, &mut text).unwrap();
    assert_eq!(text.lines().next(), Some("{\"download_into\":null}"));
}

#[cfg(windows)]
#[test]
fn a_runtime_installed_after_a_refused_click_is_found_by_the_next_click() {
    let dir = TestDir::new("online_app_runtime");
    let mut online = OnlineLibraries::with_folders(dir.join("data"), dir.join("Online"));
    assert!(online.libs_for_click(|| Err("missing".into())).is_err());
    assert_eq!(online.unavailable(), Some("missing"));
    assert!(online.libs_for_click(|| Ok("1".into())).is_ok());
    assert_eq!(online.unavailable(), None);
    let asked_again = || panic!("a runtime once found is not looked for again");
    assert!(online.libs_for_click(asked_again).is_ok());
}

#[test]
fn the_non_linux_child_answers_check_libs_with_not_available() {
    // The stub `run` is compiled off Linux only; its answer travels as the check-libs
    // report's detail, which greys the rows and refuses the window like a missing WebKitGTK.
    let dir = TestDir::new("online_app_not_available");
    let mut online = OnlineLibraries::with_folders(dir.join("data"), dir.join("Online"));
    let report = crate::online_libraries::child::LibsReport {
        ok: false,
        detail: crate::online_libraries::child::NOT_AVAILABLE.into(),
    };
    online.libs = Some(Err(report.detail.clone()));
    assert_eq!(online.unavailable(), Some(report.detail.as_str()));
    let refused = online.ensure_child(|| {}).unwrap_err();
    assert!(
        refused.contains("not available on this system yet"),
        "{refused}"
    );
}
