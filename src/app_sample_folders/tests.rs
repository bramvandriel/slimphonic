//! Test-only: what a move of the Samples tab's files and folders does and refuses, undo,
//! New folder and deleting a folder.

use crate::soundfont_item_tests::{add_player, instrument};
use crate::ui::widgets::modal_tests::Screen;
use crate::ui::SampleLibrary;
use crate::SlimphonicApp;
use std::path::PathBuf;
use test_tmp::TestDir;

/// An app with one library holding `inst/` (`Programs/tone.sfz` and its sound
/// `Samples/a.wav`) and an empty `dest/`.
fn library(tag: &str) -> (SlimphonicApp, TestDir, PathBuf) {
    let dir = TestDir::new(tag);
    let sfz = instrument(&dir.join("lib/inst"), 0.5);
    // What a Drum Kit imports: the same sound on a pad.
    let pad = "<region> sample=../Samples/a.wav key=36";
    std::fs::write(sfz.with_file_name("kit.sfz"), pad).unwrap();
    std::fs::create_dir_all(dir.join("lib/dest")).unwrap();
    let mut app = SlimphonicApp::for_test();
    app.sample_libraries = vec![SampleLibrary::new("Lib".into(), dir.join("lib"))];
    (app, dir, sfz)
}

#[test]
fn a_move_follows_the_clips_and_is_refused_where_it_cannot() {
    const USED: &str = "is used in this song: not moved";
    const SFZ: &str = "Move the folder inst: its sounds lie there";
    const PARTS: &str = "Move the folder inst: the instrument's sounds lie there";
    // (what moves, what the song does with it or what stands in the way, the refusal).
    let cases = [
        // The Browser has read the instrument: a single sound of it stays too.
        ("file", "read", Some(PARTS)),
        ("file", "taken", Some("a.wav already exists.")),
        ("file", "clip", None),
        // A Sampler that is not loaded keeps its path, and follows too.
        ("file", "missing", None),
        ("file", "kit", Some(USED)),
        ("file", "player", Some(USED)),
        ("folder", "free", None),
        ("folder", "taken", Some("inst already exists.")),
        ("folder", "itself", Some("Can't move inst into itself.")),
        ("folder", "clip", None),
        ("folder", "kit", Some(USED)),
        ("folder", "player", Some(USED)),
        ("sfz", "free", Some(SFZ)),
        ("sfz", "kit", Some(SFZ)),
        ("programs", "free", Some(PARTS)),
        // The Browser has read the instrument: its sounds' folder is known.
        ("samples", "read", Some(PARTS)),
        // A kit plays a file of the same name from elsewhere.
        ("file", "namesake", None),
    ];
    for (what, case, refusal) in cases {
        crate::settings::with_temp_config_home(|| {
            let (mut app, dir, sfz) = library("move_table");
            let inst = dir.join("lib/inst");
            let source = match what {
                "file" => inst.join("Samples/a.wav"),
                "folder" => inst.clone(),
                "programs" => inst.join("Programs"),
                "samples" => inst.join("Samples"),
                _ => sfz.clone(),
            };
            let mut target = dir.join("lib/dest");
            let wav = inst.join("Samples/a.wav");
            match case {
                "taken" => std::fs::create_dir(target.join(source.file_name().unwrap())).unwrap(),
                "itself" => target = inst.join("Samples"),
                "clip" => {
                    let track = app.add_track(crate::InstrumentKind::Sample);
                    app.create_sample_instance(track, &wav, 0.0);
                }
                "kit" => app.add_sound_font_track(&sfz.with_file_name("kit.sfz"), true, None),
                "missing" => {
                    let source = crate::plugin_source::PluginSource::clap(&sfz, "sampler");
                    let plugin = crate::missing_plugin::MissingPlugin::failed(
                        &source,
                        "Sampler",
                        Default::default(),
                        String::new(),
                    );
                    let track = app.add_track(crate::InstrumentKind::Sampler);
                    app.tracks[track].slot = crate::InstrumentSlot::Missing {
                        plugin: std::sync::Arc::new(plugin),
                        sample_path: Some(wav.clone()),
                    };
                }
                "player" => drop(add_player(&mut app, &sfz)),
                "read" => drop(crate::ui::read_sound_font(&sfz)),
                "namesake" => {
                    let other = instrument(&dir.join("other"), 0.5);
                    let kit = other.with_file_name("kit.sfz");
                    std::fs::copy(sfz.with_file_name("kit.sfz"), &kit).unwrap();
                    app.add_sound_font_track(&kit, true, None);
                }
                _ => {}
            }
            let clip = |app: &SlimphonicApp| {
                let library = app.sample_library.first().map(|c| c.path.clone());
                library.or_else(|| app.tracks.iter().find_map(|t| t.slot.sample_path()))
            };
            let before = clip(&app);
            let moved = app.move_sample(&source, &target);
            let label = format!("{what} {case}: {moved:?}");
            if let Some(refusal) = refusal {
                assert!(moved.unwrap_err().contains(refusal), "{label}");
                assert!(source.exists(), "{label}");
                return;
            }
            let new = moved.unwrap_or_else(|e| panic!("{label}: {e}"));
            assert!(new.exists() && !source.exists(), "{label}");
            let followed = before.as_deref().map(|p| {
                let rest = p.strip_prefix(&source).unwrap();
                if rest.as_os_str().is_empty() {
                    new.clone()
                } else {
                    new.join(rest)
                }
            });
            assert_eq!(clip(&app), followed, "{label}");
            let said = app.status.text().unwrap_or_default();
            assert!(
                said.starts_with("Moved ") && said.contains(" to dest ("),
                "{said}"
            );
            app.undo();
            assert!(source.exists() && !new.exists(), "{label}: undone");
            assert_eq!(clip(&app), before, "{label}: undone");
        });
    }
}

#[test]
fn a_rename_is_refused_as_a_move_is_while_a_kit_names_a_file_inside() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, dir, sfz) = library("rename_used");
        app.add_sound_font_track(&sfz.with_file_name("kit.sfz"), true, None);
        let inst = dir.join("lib/inst");
        let refused = app.rename_sample_folder(&inst, "other").unwrap_err();
        assert_eq!(refused, "inst is used in this song: not renamed");
        // In the open song's own folder, outside samples/, nothing is the Browser's to move.
        app.save.home = crate::app_state::ProjectHome::Saved(dir.join("lib"));
        let refused = app.move_sample(&inst, &dir.join("lib/dest")).unwrap_err();
        assert_eq!(refused, "inst is part of this song's folder: not moved");
        // As is the same folder reached through a link added as a library.
        #[cfg(unix)]
        {
            let link = dir.join("link");
            std::os::unix::fs::symlink(dir.join("lib"), &link).unwrap();
            app.sample_libraries = vec![SampleLibrary::new("Link".into(), link.clone())];
            let refused = app.move_sample(&link.join("inst"), &link.join("dest"));
            assert_eq!(
                refused.unwrap_err(),
                "inst is part of this song's folder: not moved"
            );
            // Nor to the wastebasket.
            let refused = app.refuse_folder_delete(&link.join("inst")).unwrap_err();
            assert_eq!(refused, "inst is part of this song's folder: not deleted");
            let file = link.join("inst/Samples/a.wav");
            let refused = app.delete_sample_file(&file).unwrap_err();
            assert_eq!(refused, "a.wav is part of this song's folder: not deleted");
        }
        assert!(inst.exists());
    });
}

#[test]
fn a_move_out_of_place_is_refused_for_a_file_a_version_saved_by_name_uses() {
    const USED: &str = "a.wav is used by the version \"mix 1\"";
    for (why, refusal) in [("kept", Some(USED)), ("timed", None)] {
        crate::settings::with_temp_config_home(|| {
            let (mut app, dir, _) = library("version_used");
            let song = dir.join("song");
            let version = song.join(format!("versions/20260101-100000-{why}"));
            std::fs::create_dir_all(&version).unwrap();
            std::fs::write(version.join("song.json"), r#"{"path":"samples/a.wav"}"#).unwrap();
            std::fs::write(version.join("name.txt"), "mix 1").unwrap();
            let samples = song.join("samples");
            std::fs::create_dir_all(samples.join("dest")).unwrap();
            std::fs::write(samples.join("a.wav"), b"x").unwrap();
            app.save.home = crate::app_state::ProjectHome::Saved(song);
            let moved = app.move_sample(&samples.join("a.wav"), &samples.join("dest"));
            assert_eq!(moved.err().as_deref(), refusal, "{why}");
            assert_eq!(samples.join("a.wav").exists(), refusal.is_some(), "{why}");
            if refusal.is_some() {
                // Moved before the version was saved: its undo is refused too.
                std::fs::write(version.join("song.json"), "{}").unwrap();
                app.move_sample(&samples.join("a.wav"), &samples.join("dest"))
                    .unwrap();
                std::fs::write(
                    version.join("song.json"),
                    r#"{"path":"samples/dest/a.wav"}"#,
                )
                .unwrap();
                app.undo();
                let said = format!("{USED}. Undo history cleared.");
                assert_eq!(app.status.text(), Some(said.as_str()));
                assert!(samples.join("dest/a.wav").exists());
            }
        });
    }
}

#[test]
fn undo_takes_a_new_folder_away_only_while_it_is_empty() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, dir, _) = library("new_folder");
        let lib = dir.join("lib");
        let first = app.new_sample_folder(&lib).unwrap();
        let second = app.new_sample_folder(&lib).unwrap();
        assert_eq!(first, lib.join("New folder"));
        assert_eq!(second, lib.join("New folder (2)"));
        assert!(app.renames.sample_rename.is(&second), "named inline");
        app.undo();
        assert!(!second.exists() && first.exists());
        app.redo();
        assert!(second.exists());
        std::fs::write(second.join("kept.wav"), b"x").unwrap();
        app.undo();
        assert!(second.join("kept.wav").exists());
    });
}

#[test]
fn a_folder_goes_to_the_wastebasket_after_a_yes_unless_the_song_uses_it() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, dir, _) = library("delete_folder");
        let inst = dir.join("lib/inst");
        let track = app.add_track(crate::InstrumentKind::Sample);
        app.create_sample_instance(track, &inst.join("Samples/a.wav"), 0.0);
        let refused = app.refuse_folder_delete(&inst).unwrap_err();
        assert_eq!(refused, "inst is used in this song: not deleted");
        app.sample_library.clear();
        app.tracks[track].sample_instances.clear();

        // tone.sfz, kit.sfz, more.sfzh, a.wav and readme.txt.
        let count = app.refuse_folder_delete(&inst).unwrap();
        assert_eq!(count, 5);
        app.ask_delete_folder(inst.clone(), count);
        let screen = Screen::new();
        let mut draw = |ui: &mut eframe::egui::Ui| app.draw_question(ui.ctx());
        screen.settle(&mut draw);
        assert!(inst.exists(), "asked first");
        screen.click_text("Delete", &mut draw);
        let kept = crate::settings::trash_home().unwrap().join("files/inst");
        assert!(!inst.exists() && kept.join("Samples/a.wav").exists());
    });
}

#[test]
fn undoing_a_move_is_refused_once_a_kit_has_loaded_from_the_new_place() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, dir, _) = library("undo_used");
        let inst = dir.join("lib/inst");
        let moved = app.move_sample(&inst, &dir.join("lib/dest")).unwrap();
        app.add_sound_font_track(&moved.join("Programs/kit.sfz"), true, None);
        // As a pad load is in the song: with no step of its own.
        app.undo.undo_stack.pop();
        app.undo();
        assert!(moved.exists() && !inst.exists() && app.undo.undo_stack.is_empty());
    });
}
