//! Deleting a sample file moves it to the wastebasket: refused while the song uses the file,
//! left alone when the wastebasket cannot take it, and deleted for good only after a yes.

use super::rename_undo_tests::rig;
use crate::platform::trash::TrashError;
use crate::ui::widgets::modal_tests::{key, Screen};

#[test]
fn a_file_without_a_wastebasket_is_deleted_for_good_only_after_a_yes() {
    for answer in ["Cancel", "Escape", "Delete for good", "used meanwhile"] {
        crate::settings::with_temp_config_home(|| {
            let mut r = rig("delete_for_good");
            let app = &mut r.app;
            app.rename_sample_file(&r.file, "renamed.wav").unwrap();
            let unused = r.file.with_file_name("a_unused.wav");
            std::fs::copy(&r.wav, &unused).unwrap();
            app.browser_selection.sample = Some(unused.clone());
            app.delete_sample_file_by(&unused, |_| Err(TrashError::NoBin))
                .unwrap();
            assert!(unused.exists() && app.undo.undo_stack.len() == 1);
            assert!(matches!(
                &app.dialogs.question.as_ref().unwrap().asked,
                crate::app_state::Asked::DeleteForGood(path) if *path == unused
            ));

            if answer == "used meanwhile" {
                app.sample_library[0].path = unused.clone();
            }
            let screen = Screen::new();
            let mut draw = |ui: &mut eframe::egui::Ui| app.draw_question(ui.ctx());
            screen.settle(&mut draw);
            match answer {
                "Escape" => drop(screen.frame(vec![key(eframe::egui::Key::Escape)], &mut draw)),
                "Cancel" => screen.click_text(answer, &mut draw),
                _ => screen.click_text("Delete for good", &mut draw),
            }
            assert!(app.dialogs.question.is_none(), "{answer}");
            let gone = answer == "Delete for good";
            assert_eq!(unused.exists(), !gone, "{answer}");
            assert_eq!(app.undo.undo_stack.is_empty(), gone, "{answer}");
            let selected = if gone {
                r.file.with_file_name("renamed.wav")
            } else {
                unused
            };
            assert_eq!(app.browser_selection.sample, Some(selected), "{answer}");
            if gone {
                let said = "Deleted a_unused.wav for good; undo history cleared";
                assert_eq!(app.status.text(), Some(said));
            }
        });
    }
}

/// A stand-in bin: a test build never calls the shell, so the redo's own delete is refused.
#[cfg(windows)]
#[test]
fn undo_takes_a_recycled_file_back_with_its_record_and_a_failed_redo_names_the_file() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_recycled");
        let unused = r.file.with_file_name("a_unused.wav");
        std::fs::copy(&r.wav, &unused).unwrap();
        let drive = test_tmp::TestDir::new("slim_recycle_undo");
        let bin = drive.join(r"$Recycle.Bin\S-1");
        std::fs::create_dir_all(&bin).unwrap();
        let (recycled, record) = (bin.join("$Rx.wav"), bin.join("$Ix.wav"));
        std::fs::write(&record, b"record").unwrap();
        let put = |file: &std::path::Path| {
            std::fs::rename(file, &recycled).unwrap();
            Ok(recycled.clone())
        };
        r.app.delete_sample_file_by(&unused, put).unwrap();
        assert!(!unused.exists() && recycled.exists());

        r.app.undo();
        assert!(unused.exists() && !recycled.exists() && !record.exists());
        r.app.redo();
        assert!(unused.exists());
        let said = "Can't delete a_unused.wav again: no Recycle Bin in a test build. \
                    Undo history cleared.";
        assert_eq!(r.app.status.text(), Some(said));
    });
}

#[test]
fn a_file_the_song_uses_is_not_deleted() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_used");
        // The song's own copy, and a clip whose file lies outside the song's folder.
        r.app.create_sample_instance(0, &r.wav.clone(), 0.0);
        let steps = r.app.undo.undo_stack.len();
        for file in [r.file.clone(), r.wav.clone()] {
            let refused = r.app.delete_sample_file(&file).unwrap_err();
            assert!(
                refused.ends_with("is used in this song: not deleted"),
                "{refused}"
            );
            assert!(file.exists() && r.app.undo.undo_stack.len() == steps);
        }
    });
}

// A test build has a wastebasket on Linux only (`platform::trash`).
#[cfg(target_os = "linux")]
#[test]
fn a_wastebasket_that_cannot_be_written_leaves_the_file_and_the_history() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_blocked");
        let unused = r.file.with_file_name("unused.wav");
        std::fs::write(&unused, b"x").unwrap();
        // A file where the wastebasket's folder should be.
        let trash = crate::settings::trash_home().unwrap();
        std::fs::write(&trash, b"in the way").unwrap();
        let refused = r.app.delete_sample_file(&unused).unwrap_err();
        assert!(
            refused.contains("unused.wav") && refused.contains(&trash.display().to_string()),
            "{refused}"
        );
        assert!(unused.exists() && r.app.undo.undo_stack.is_empty());
    });
}

#[test]
fn a_file_only_a_drum_kit_pad_or_a_kept_version_names_is_not_deleted() {
    // A link in `samples/` is named by its own name, not by its target's.
    let cases: &[&str] = if cfg!(unix) {
        &["pad", "version", "link"]
    } else {
        &["pad", "version"]
    };
    for &case in cases {
        crate::settings::with_temp_config_home(|| {
            let mut r = rig("delete_named");
            let versions = r.file.parent().unwrap().parent().unwrap().join("versions");
            // Nothing in memory names the file; the pad or a version does.
            r.app.sample_library.clear();
            let file = match case {
                "link" => r.file.with_file_name("link.wav"),
                _ => r.file.clone(),
            };
            #[cfg(unix)]
            if case == "link" {
                std::os::unix::fs::symlink(&r.wav, &file).unwrap();
                let version = versions.join("20200101-000000-manual");
                std::fs::create_dir_all(&version).unwrap();
                let song = r#"{"path":"samples/link.wav"}"#;
                std::fs::write(version.join("song.json"), song).unwrap();
            }
            if case == "pad" {
                std::fs::remove_dir_all(versions).ok();
                let kit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
                let idx =
                    r.app
                        .add_track_with_clap_plugin(&kit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
                let path = r.file.display().to_string();
                let loaded = r.app.tracks[idx]
                    .track
                    .with_clap_main_thread(|main| main.load_drum_pad(0, &path));
                assert_eq!(loaded, Some(true));
            }
            let refused = r.app.delete_sample_file(&file).unwrap_err();
            assert!(
                refused.ends_with("is used in this song: not deleted"),
                "{refused}"
            );
            assert!(file.exists(), "{case}");
        });
    }
}

// A test build has a wastebasket on Linux only (`platform::trash`).
#[cfg(target_os = "linux")]
#[test]
fn redo_leaves_a_deleted_file_a_pad_loaded_since_the_undo_plays() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_redo_pad");
        let unused = r.file.with_file_name("unused.wav");
        std::fs::copy(&r.wav, &unused).unwrap();
        let kit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let idx = (r.app).add_track_with_clap_plugin(&kit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        r.app.delete_sample_file(&unused).unwrap();
        r.app.undo();
        let path = unused.display().to_string();
        let loaded = r.app.tracks[idx]
            .track
            .with_clap_main_thread(|main| main.load_drum_pad(0, &path));
        assert_eq!(loaded, Some(true));
        r.app.redo();
        assert!(unused.exists());
        let said = "unused.wav is used in this song: not deleted";
        assert_eq!(r.app.status.text(), Some(said));
    });
}

// A test build has a wastebasket on Linux only (`platform::trash`).
#[cfg(target_os = "linux")]
#[test]
fn undo_after_the_wastebasket_was_emptied_drops_only_that_step() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("delete_emptied");
        r.app.rename_sample_file(&r.file, "renamed.wav").unwrap();
        let unused = r.file.with_file_name("unused.wav");
        std::fs::write(&unused, b"x").unwrap();
        r.app.delete_sample_file(&unused).unwrap();
        let trash = crate::settings::trash_home().unwrap();
        std::fs::remove_file(trash.join("files/unused.wav")).unwrap();

        r.app.undo();
        assert_eq!(
            r.app.status.text(),
            Some("unused.wav is no longer in the wastebasket")
        );
        assert_eq!(r.app.undo.undo_stack.len(), 1, "the rename step stays");
        r.app.undo();
        assert!(r.file.exists(), "the older step still undoes");
    });
}
