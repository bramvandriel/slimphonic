//! Test-only: a song reopened after its SoundFont was moved, renamed, changed or lost.

use super::*;
use crate::audio_backend::fake::FakeDriver;
use crate::settings::{self, with_temp_config_home, SampleLibraryEntry};
use crate::soundfont::tests::{app_with_player, settle};
use std::time::{Duration, Instant};
use test_tmp::TestDir;

/// Frames of the app until `done`.
fn run_until(
    app: &mut SlimphonicApp,
    driver: &mut FakeDriver,
    done: impl Fn(&SlimphonicApp) -> bool,
) {
    let started = Instant::now();
    while !done(app) {
        driver.pump_blocks(1, 256);
        app.service_plugin_callbacks();
        app.report_soundfonts();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "never happened"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A saved song whose player asks for `orig/Grand.sfz`, then `change` done to that folder,
/// and the song opened again; `lib` is a sample library.
fn reopened(
    change: impl FnOnce(&TestDir),
) -> (SlimphonicApp, FakeDriver, TestDir, std::path::PathBuf) {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let orig = dir.join("orig");
    std::fs::create_dir(&orig).expect("a folder");
    std::fs::rename(dir.join("a.wav"), orig.join("a.wav")).expect("the sound");
    let file = orig.join("Grand.sfz");
    std::fs::write(&file, "<region> sample=a.wav key=60").expect("the instrument");
    let lib = dir.join("lib");
    std::fs::create_dir(&lib).expect("a folder");
    let library = SampleLibraryEntry {
        name: "Lib".into(),
        path: lib,
    };
    settings::save_sample_libraries(&[library]).expect("a library");
    crate::soundfont::load(&app.tracks[idx].track, &file).expect("asked");
    settle(&mut app, &mut driver, idx, |i| i.keys[0] == 1 << 60);
    let song = dir.join("song");
    app.save_project_as_into(song.clone(), None, Some("song"))
        .expect("saved");
    change(&dir);
    assert!(app.open_project_reporting(song), "opened");
    (app, driver, dir, file)
}

fn path_of(app: &SlimphonicApp) -> std::path::PathBuf {
    soundfont::info(&app.tracks[0].track)
        .expect("a player")
        .path
        .clone()
}

fn heard(app: &SlimphonicApp, path: &Path) -> bool {
    let info = soundfont::info(&app.tracks[0].track).expect("a player");
    info.path == path && info.error.is_none() && info.keys[0] == 1 << 60
}

#[test]
fn a_moved_or_renamed_soundfont_is_found_in_the_libraries_and_loaded() {
    for to in ["lib/there/Grand.sfz", "lib/there/Other name.sfz"] {
        with_temp_config_home(|| {
            let (mut app, mut driver, dir, _) = reopened(|dir| {
                let there = dir.join("lib/there");
                std::fs::rename(dir.join("orig"), &there).expect("moved");
                std::fs::rename(there.join("Grand.sfz"), dir.join(to)).expect("named");
            });
            let found = dir.join(to);
            run_until(&mut app, &mut driver, |app| heard(app, &found));
            assert!(app.dialogs.missing_plugins.is_none(), "{to}");
            let said = app.status.text().unwrap_or_default();
            assert!(said.contains("Grand.sfz was found in"), "{to}: {said}");
        });
    }
}

#[test]
fn a_lost_soundfont_is_a_dialog_row_the_song_keeps_and_locate_takes_only_its_name_or_content() {
    with_temp_config_home(|| {
        let (mut app, mut driver, dir, file) = reopened(|dir| {
            std::fs::rename(dir.join("orig"), dir.join("away")).expect("moved away");
        });
        run_until(&mut app, &mut driver, |app| {
            app.dialogs.missing_plugins.is_some()
        });
        let track = app.tracks[0].id;
        let gone = app.gone_sound_font(MissingTarget::Instrument(track));
        assert_eq!(gone, Some(("Grand.sfz".to_string(), track)));
        assert_eq!(app.dialogs.gone.list[0].state, GoneState::NotFound);

        // Saved again, the song still asks for it.
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("saved");
        assert!(app.open_project_reporting(dir.join("song")), "opened");
        run_until(&mut app, &mut driver, |app| {
            app.dialogs.missing_plugins.is_some()
        });
        assert_eq!(path_of(&app), file);

        std::fs::write(dir.join("away/Else.sfz"), "<region> sample=a.wav key=61").expect("write");
        std::fs::write(
            dir.join("away/Grand.sfz"),
            "<region> sample=a.wav key=60 pan=1",
        )
        .expect("write");
        let track = app.tracks[0].id;
        let refused = app.locate_gone_sound_font(track, &dir.join("away/Else.sfz"));
        assert!(refused.expect_err("another").contains("is not Grand.sfz"));
        app.locate_gone_sound_font(track, &dir.join("away/Grand.sfz"))
            .expect("its name");
        let said = app.status.text().unwrap_or_default().to_string();
        assert!(said.contains("differs"), "{said}");
        let picked = dir.join("away/Grand.sfz");
        run_until(&mut app, &mut driver, |app| heard(app, &picked));
    });
}

#[test]
fn only_a_checked_archive_at_a_direct_address_is_downloaded_and_the_rest_opens_a_page() {
    for (url, bytes, archive) in [
        ("https://x.org/a/Harp%202.tar.xz", 5, true),
        ("https://x.org/pack.zip", 5, true),
        ("http://x.org/pack.zip", 5, false),
        ("https://x.org/pack.zip", 0, false),
        ("https://x.org/instruments/harp", 5, false),
    ] {
        let note = format!(r#"{{"source": "{url}", "archive_bytes": {bytes}}}"#);
        let source = Source::parse(&note).expect("an address");
        assert_eq!(source.archive().is_some(), archive, "{url} {bytes}");
    }
    assert_eq!(Source::parse(r#"{"source": "file:///etc/passwd"}"#), None);
    assert_eq!(Source::parse(""), None);
}
