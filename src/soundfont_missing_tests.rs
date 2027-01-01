//! Test-only: a song reopened after its SoundFont was moved, renamed, changed or lost.

use super::*;
use crate::audio_backend::fake::FakeDriver;
use crate::settings::{self, with_temp_config_home, SampleLibraryEntry};
use crate::soundfont::tests::{app_with_player, settle};
use std::time::{Duration, Instant};
use test_tmp::TestDir;

const GRAND: &str = "<control> label_cc20=Air <region> sample=a.wav key=60";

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
        app.poll_plugin_params();
        app.report_soundfonts();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "never happened"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The value of the knob shown as `name`.
fn knob(app: &SlimphonicApp, name: &str) -> crate::effects::EffectControl {
    let handle = app.tracks[0].slot.handle().expect("a player");
    let control = handle.controls.iter().find(|c| c.has_name(name));
    control.expect("the knob").clone()
}

/// A saved song whose player asks for `orig/Grand.sfz`, its Attack and Air knobs turned,
/// then `change` done to that folder and the song opened again; `lib` is a sample library.
fn reopened(
    change: impl FnOnce(&TestDir),
) -> (SlimphonicApp, FakeDriver, TestDir, std::path::PathBuf) {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let orig = dir.join("orig");
    std::fs::create_dir(&orig).expect("a folder");
    std::fs::rename(dir.join("a.wav"), orig.join("a.wav")).expect("the sound");
    let file = orig.join("Grand.sfz");
    std::fs::write(&file, GRAND).expect("the instrument");
    let lib = dir.join("lib");
    std::fs::create_dir(&lib).expect("a folder");
    let library = SampleLibraryEntry {
        name: "Lib".into(),
        path: lib,
    };
    settings::save_sample_libraries(&[library]).expect("a library");
    crate::soundfont::load(&app.tracks[idx].track, &file).expect("asked");
    settle(&mut app, &mut driver, idx, |i| i.keys[0] == 1 << 60);
    for name in ["Attack", "Air (CC 20)"] {
        crate::parameters::apply_edit(&knob(&app, name), 0.75, false);
    }
    for _ in 0..4 {
        driver.pump_blocks(1, 256);
    }
    let song = dir.join("song");
    app.save_project_as_into(song.clone(), None, Some("song"))
        .expect("saved");
    change(&dir);
    assert!(app.open_project_reporting(song), "opened");
    (app, driver, dir, file)
}

fn path_of(app: &SlimphonicApp) -> std::path::PathBuf {
    let info = soundfont::info(&app.tracks[0].track).expect("a player");
    info.path.clone()
}

fn heard(app: &SlimphonicApp, path: &Path) -> bool {
    let info = soundfont::info(&app.tracks[0].track).expect("a player");
    info.path == path && info.error.is_none() && info.keys[0] == 1 << 60
}

#[test]
fn a_moved_or_renamed_soundfont_is_found_and_loaded_with_the_songs_knobs() {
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
            let turned = |app: &SlimphonicApp| {
                ["Attack", "Air (CC 20)"].map(|name| knob(app, name).value.get())
            };
            assert_eq!(turned(&app), [0.75, 0.75], "{to}");
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("saved");
            assert!(app.open_project_reporting(dir.join("song")), "opened");
            run_until(&mut app, &mut driver, |app| heard(app, &found));
            assert_eq!(turned(&app), [0.75, 0.75], "{to}: reopened");
        });
    }
}

#[test]
fn a_moved_kit_is_found_and_keeps_its_knobs_and_file_pads() {
    with_temp_config_home(|| {
        let (mut app, mut driver, dir, idx) = app_with_player();
        let clap = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        app.change_instrument_to_plugin(
            idx,
            &crate::plugin_source::PluginSource::clap(&clap, crate::BUNDLED_DRUMKIT_ID),
            "Kit",
        );
        for folder in ["orig", "lib"] {
            std::fs::create_dir(dir.join(folder)).expect("a folder");
        }
        std::fs::copy(dir.join("a.wav"), dir.join("orig/a.wav")).expect("the sound");
        let file = dir.file("orig/Kit.sfz", "<region> sample=a.wav key=36");
        let library = SampleLibraryEntry {
            name: "Lib".into(),
            path: dir.join("lib"),
        };
        settings::save_sample_libraries(&[library]).expect("a library");
        let own = dir.join("a.wav").to_string_lossy().into_owned();
        let track = app.tracks[0].track.clone();
        crate::ui::drumkit_ui::import_kit(&track, &file).expect("taken");
        track.with_clap_main_thread(|kit| kit.load_drum_pad(1, &own));
        crate::parameters::apply_edit(&knob(&app, "Pad 1 Volume"), -6.0, false);
        driver.pump_blocks(4, 256);
        let song = dir.join("song");
        app.save_project_as_into(song.clone(), None, Some("song"))
            .expect("saved");
        std::fs::rename(dir.join("orig"), dir.join("lib/there")).expect("moved");
        assert!(app.open_project_reporting(song), "opened");
        let found = dir.join("lib/there/Kit.sfz");
        run_until(&mut app, &mut driver, |app| {
            let info = soundfont::info(&app.tracks[0].track).expect("a kit");
            info.path == found && info.loading.is_none() && info.error.is_none()
        });
        assert_eq!(knob(&app, "Pad 1 Volume").value.get(), -6.0);
        let pad = app.tracks[0]
            .track
            .with_clap_main_thread(|kit| kit.drum_pad_path(1));
        assert_eq!(pad.flatten(), Some(own));
    });
}

#[test]
fn a_result_for_a_player_that_has_another_file_by_then_is_dropped() {
    with_temp_config_home(|| {
        let (mut app, mut driver, dir, _) = reopened(|dir| {
            std::fs::rename(dir.join("orig"), dir.join("lib/there")).expect("moved");
        });
        run_until(&mut app, &mut driver, |app| {
            !app.dialogs.gone.list.is_empty()
        });
        let other = dir.file("lib/there/Other.sfz", "<region> sample=a.wav key=61");
        crate::soundfont::load(&app.tracks[0].track, &other).expect("picked");
        settle(&mut app, &mut driver, 0, |i| i.keys[0] == 1 << 61);
        run_until(&mut app, &mut driver, |app| {
            app.dialogs.gone.search.is_none()
        });
        assert_eq!(path_of(&app), other);
        let track = app.tracks[0].id;
        assert_eq!(app.gone_sound_font(MissingTarget::Instrument(track)), None);
    });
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
        assert_eq!(gone.as_deref(), Some("Grand.sfz"));
        assert_eq!(app.dialogs.gone.list[0].state, GoneState::NotFound);

        // Saved again, the song still asks for it.
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("saved");
        assert!(app.open_project_reporting(dir.join("song")), "opened");
        run_until(&mut app, &mut driver, |app| {
            app.dialogs.missing_plugins.is_some()
        });
        assert_eq!(path_of(&app), file);

        let else_ = dir.file("away/Else.sfz", "<region> sample=a.wav key=61");
        let picked = dir.file("away/Grand.sfz", "<region> sample=a.wav key=60 pan=1");
        let track = app.tracks[0].id;
        let refused = app.locate_gone_sound_font(track, &else_);
        assert!(refused.expect_err("another").contains("is not Grand.sfz"));
        app.locate_gone_sound_font(track, &picked)
            .expect("its name");
        let said = app.status.text().unwrap_or_default().to_string();
        assert!(said.contains("differs"), "{said}");
        run_until(&mut app, &mut driver, |app| heard(app, &picked));
    });
}

#[test]
fn only_a_checked_archive_at_a_direct_address_is_downloaded_and_the_rest_opens_a_page() {
    let hash = "0123456789abcdef".repeat(4);
    for (url, bytes, sha, saved_as) in [
        (
            "https://x.org/a/Harp.tar.xz",
            5,
            &*hash,
            Some("Harp-0123456789abcdef.tar.xz"),
        ),
        (
            "https://x.org/pack.zip",
            5,
            &*hash,
            Some("pack-0123456789abcdef.zip"),
        ),
        ("http://x.org/pack.zip", 5, &*hash, None),
        ("https://x.org/pack.zip", 0, &*hash, None),
        ("https://x.org/pack.zip", MAX_TOTAL_BYTES + 1, &*hash, None),
        ("https://x.org/pack.zip", 5, "", None),
        ("https://x.org/pack.zip", 5, "12", None),
        ("https://x.org/instruments/harp", 5, &*hash, None),
    ] {
        let note = format!(
            r#"{{"source": "{url}", "archive_bytes": {bytes}, "archive_sha256": "{sha}"}}"#
        );
        let source = Source::parse(&note).expect("an address");
        assert_eq!(source.archive().as_deref(), saved_as, "{url} {bytes} {sha}");
    }
    assert_eq!(Source::parse(r#"{"source": "file:///etc/passwd"}"#), None);
    assert_eq!(Source::parse(""), None);
}

/// The stand-in `curl` of a shell script, so Linux only.
#[cfg(target_os = "linux")]
#[test]
fn a_download_is_checked_unpacked_once_and_holds_the_soundfont_or_says_why_not() {
    use crate::web_catalog::tools::Tool;
    use crate::web_catalog::tools_tests::FakeTools;
    let dir = TestDir::new("sfz-fetch");
    // The pack as it is served, holding `Grand.sfz` with `text`.
    let pack = |name: &str, text: &str| {
        let from = dir.join(name);
        std::fs::create_dir_all(from.join("Pack")).expect("a folder");
        std::fs::write(from.join("Pack/Grand.sfz"), text).expect("write");
        std::fs::write(from.join("Pack/a.wav"), [0u8; 64]).expect("write");
        let zip = dir.join(format!("{name}.zip"));
        let files = ["Pack/Grand.sfz", "Pack/a.wav"].map(PathBuf::from);
        project_package::write(&zip, &from, &files).expect("zipped");
        zip
    };
    let (good, other) = (pack("good", GRAND), pack("other", "<region> sample=a.wav"));
    let original = dir.join("good/Pack/Grand.sfz");
    let facts = crate::ui::read_sound_font(&original).expect("read");
    let wanted = Wanted {
        name: "Grand.sfz".into(),
        fingerprint: facts.fingerprint.clone(),
        size: facts.size,
    };
    let sha = |file: &Path| crate::web_catalog::download::sha256_file(file).expect("hashed");
    for (what, served, hash, expected) in [
        ("wrong hash", &good, sha(&other), Err("corrupted")),
        (
            "wrong content",
            &other,
            sha(&other),
            Err("does not hold it"),
        ),
        ("downloaded", &good, sha(&good), Ok(())),
        // The folder is there: nothing is fetched.
        ("there already", &good, sha(&good), Ok(())),
        // It has lost the SoundFont: fetched again.
        ("incomplete folder", &good, sha(&good), Ok(())),
    ] {
        let folder = format!("root/{FETCHED}/pack-{}", &sha(&good)[..16]);
        let unpacked = dir.join(folder).join("Pack/Grand.sfz");
        if what == "incomplete folder" {
            std::fs::remove_file(&unpacked).expect("removed");
        }
        let script = match what {
            "there already" => "exit 7".to_string(),
            _ => format!(
                "out=\"\"\nwhile [ $# -gt 0 ]; do [ \"$1\" = \"-o\" ] && out=\"$2\"; shift; \
                 done\ncp '{}' \"$out\"\necho \"200 https://cdn.example/p.zip\"",
                served.display()
            ),
        };
        let curl = FakeTools::new().script(Tool::Curl, &script);
        let ctx = ToolCtx {
            path: Some(curl.path_env()),
            cancel: Arc::default(),
        };
        let size = std::fs::metadata(served).expect("served").len();
        let source = Source {
            url: "https://x.org/pack.zip".into(),
            sha256: hash,
            bytes: size,
        };
        let got = fetch(&source, &dir.join("root"), ctx, &wanted);
        match expected {
            Ok(()) => assert!(got.is_ok() && unpacked.is_file(), "{what}: {got:?}"),
            Err(why) => {
                let said = got.expect_err(what);
                assert!(said.to_lowercase().contains(why), "{what}: {said}");
            }
        }
    }
}
