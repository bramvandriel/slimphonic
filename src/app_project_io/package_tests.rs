//! Test-only: Save As to a package and the Saves after it: one zip file, the working folder
//! beside it, the serial, the baseline the asterisk reads, and what each failure leaves.

use super::*;
use crate::app_samples::sample_clip_instance_tests::write_test_wav;
use crate::app_state::{AfterSave, ProjectHome};
use crate::app_versions::VersionWhy;
use crate::project::pieces::{self, is_project_dir};
use crate::InstrumentKind;
use eframe::egui;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use test_tmp::{snapshot, TestDir};

/// The place the package goes, removed on drop (with its permissions given back first).
struct Place(TestDir);

impl Place {
    fn new(name: &str) -> Self {
        Place(TestDir::new(&format!("slim_package_{name}")))
    }
    fn package(&self, name: &str) -> PathBuf {
        self.0.join(format!("{name}.slimphonic"))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::set_permissions(self.0.path(), std::fs::Permissions::from_mode(0o755));
    }
}

/// A never-saved song with a synth, a clip, and a take of 3000 frames in its hidden folder.
fn unsaved_song() -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let clip = app.create_midi_clip(Some(synth));
    app.create_midi_instance(synth, clip, 0.0);
    let samples = app.add_track(InstrumentKind::Sample);
    let hidden_samples = crate::project::samples_dir(app.save.home.dir());
    std::fs::create_dir_all(&hidden_samples).unwrap();
    let take = hidden_samples.join("Take 1-00000000.wav");
    write_test_wav(&take, 44100, 3000);
    app.create_sample_instance(samples, &take, 0.0);
    app
}

fn working_of(app: &SlimphonicApp) -> PathBuf {
    app.save.home.dir().to_path_buf()
}

fn names_in(package: &Path) -> Vec<String> {
    let mut names: Vec<String> = project_package::list(package)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    names.sort();
    names
}

fn serial_in(package: &Path) -> u64 {
    let out = TestDir::new("slim_package_serial");
    project_package::unpack(package, out.path()).unwrap();
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("package.json")).unwrap()).unwrap();
    json["save_serial"].as_u64().unwrap()
}

fn edit(app: &mut SlimphonicApp) {
    app.add_track(InstrumentKind::Bus);
}

#[test]
fn save_as_package_writes_one_file_and_a_working_folder_beside_it() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("one_file");
        let mut app = unsaved_song();
        let hidden = working_of(&app);
        let package = place.package("Night Drive");
        app.save_project_as_package(package.clone(), None)
            .expect("save");

        assert!(package.is_file());
        let working = working_of(&app);
        assert_eq!(working.parent(), Some(place.0.path()));
        assert_eq!(pieces::package_of_working(&working), Some(package.clone()));
        assert!(is_project_dir(&working));
        assert_eq!(app.save.home.package(), Some(package.as_path()));
        assert_eq!(app.project_name, "Night Drive");
        assert_eq!(serial_in(&package), 1);
        let beside: Vec<_> = std::fs::read_dir(place.0.path())
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(beside.len(), 2, "the package and the working folder only");
        assert!(!hidden.exists(), "the hidden folder went after both steps");
    });
}

#[test]
fn the_package_lists_exactly_the_songs_files_and_package_json() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("list");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None)
            .expect("save");
        let working = working_of(&app);
        // What a package never holds (D4), and a file that is nobody's.
        for stray in [
            "frozen/f.wav",
            "samples/.cleaned/c.wav",
            "versions/v1/x.txt",
            "notes.txt",
        ] {
            let path = working.join(stray);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        // A folder made in the Samples tab is the song's, with what was moved into it.
        let moved = working.join("samples/Drums/Take 2.wav");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        write_test_wav(&moved, 44100, 300);
        app.save_project(SaveTier::Manual).expect("second save");

        let mut expected: Vec<String> =
            pieces::song_files(&working, &mut crate::load_safety::LoadWarnings::default())
                .iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .chain(["package.json".to_string()])
                .collect();
        expected.sort();
        let names = names_in(&package);
        assert_eq!(names, expected);
        assert!(names.contains(&"song.json".to_string()));
        assert!(names.iter().any(|n| n.starts_with("samples/Take 1")));
        assert!(names.contains(&"samples/Drums/Take 2.wav".to_string()));
        for never in ["frozen", "versions", ".cleaned", "notes.txt", "machine"] {
            assert!(
                !names.iter().any(|n| n.contains(never)),
                "{never}: {names:?}"
            );
        }
    });
}

#[test]
fn unpacking_the_package_gives_a_folder_that_opens_as_the_same_song() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("unpack");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None)
            .expect("save");
        let take = app.sample_library[0].path.clone();
        let bytes = std::fs::read(&take).unwrap();

        let out = TestDir::new("slim_package_unpacked");
        let report = project_package::unpack(&package, out.path()).unwrap();
        assert!(report.skipped.is_empty());
        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(out.to_path_buf()).expect("open");
        assert_eq!(reopened.tracks.len(), app.tracks.len());
        assert_eq!(reopened.midi_library.len(), 1);
        assert_eq!(reopened.sample_library.len(), 1);
        assert_eq!(
            std::fs::read(&reopened.sample_library[0].path).unwrap(),
            bytes
        );
    });
}

#[test]
fn a_save_bumps_the_serial_and_replaces_the_package_atomically() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("serial");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None)
            .expect("save");
        let first = std::fs::read(&package).unwrap();
        edit(&mut app);
        app.save_project(SaveTier::Manual).expect("save again");
        assert_eq!(serial_in(&package), 2);
        assert_ne!(std::fs::read(&package).unwrap(), first);
        app.save_project(SaveTier::Manual).expect("and again");
        assert_eq!(serial_in(&package), 3);
        let beside: Vec<String> = std::fs::read_dir(place.0.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(beside.iter().all(|n| !n.ends_with(".tmp")), "{beside:?}");
    });
}

#[test]
fn an_edit_keeps_the_asterisk_until_the_package_is_saved_even_after_an_autosave() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("asterisk");
        let mut app = unsaved_song();
        app.save_project_as_package(place.package("Song"), None)
            .expect("save");
        assert!(!app.differs_from_saved());
        edit(&mut app);
        assert!(app.differs_from_saved());
        app.save_project(SaveTier::Full).expect("autosave");
        assert!(
            app.differs_from_saved(),
            "the working folder is not the package"
        );
        assert!(app.has_unsaved_work(), "the quit question is asked");
        app.save_project(SaveTier::Manual).expect("save");
        assert!(!app.differs_from_saved() && !app.has_unsaved_work());
    });
}

#[test]
fn a_folder_project_is_marked_saved_by_the_full_autosave_as_before() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("folder_full");
        let mut app = unsaved_song();
        app.save_project_as(place.package("Song")).expect("save");
        edit(&mut app);
        assert!(app.differs_from_saved());
        app.save_project(SaveTier::Full).expect("autosave");
        assert!(!app.differs_from_saved());
    });
}

#[cfg(unix)]
#[test]
fn a_failed_pack_keeps_the_old_package_and_the_song_changed() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("failed_pack");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None)
            .expect("save");
        let old = std::fs::read(&package).unwrap();
        edit(&mut app);
        let working = working_of(&app);

        std::fs::set_permissions(place.0.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = app.save_project(SaveTier::Manual);
        std::fs::set_permissions(place.0.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let Err(message) = refused else {
            return; // running as root: the mode bits do not bind
        };
        assert!(message.contains("could not be written"), "{message}");
        assert_eq!(
            std::fs::read(&package).unwrap(),
            old,
            "the old package is whole"
        );
        assert!(app.differs_from_saved(), "the song is still changed");
        assert_eq!(
            crate::project::saved_lanes(&working).len(),
            app.tracks.len(),
            "the working folder is saved"
        );
        assert!(std::fs::read_dir(place.0.path())
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().ends_with(".tmp")));
        app.save_project(SaveTier::Manual)
            .expect("the next save works");
        assert!(!app.differs_from_saved());
    });
}

#[test]
fn a_failed_save_as_package_rolls_back_to_the_previous_home() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("rollback");
        let mut app = unsaved_song();
        app.project_name = "Before".to_string();
        let hidden = working_of(&app);
        let take = app.sample_library[0].path.clone();
        let bytes = std::fs::read(&take).unwrap();
        let id = app.save.project_id;
        let baseline = app.save.kept_baseline();
        // The working folder's name fits the disk's 255-byte limit; the package's temporary
        // file (the name plus a suffix) does not: the first step succeeds, the pack fails.
        let package = place.package(&"s".repeat(219));
        let result = app.save_project_as_package(package.clone(), None);
        let Err(message) = result else {
            return; // a disk with longer names
        };
        assert!(message.contains("could not be written"), "{message}");
        assert_eq!(app.save.home, ProjectHome::Unsaved(hidden.clone()));
        assert_eq!(app.save.project_id, id);
        assert_eq!(app.project_name, "Before");
        assert!(!package.exists());
        assert_eq!(
            std::fs::read_dir(place.0.path()).unwrap().count(),
            0,
            "no half-made home"
        );
        assert_eq!(app.sample_library[0].path, take);
        assert_eq!(
            std::fs::read(&take).unwrap(),
            bytes,
            "the take is still there"
        );
        assert_eq!(app.save.kept_baseline(), baseline);
        assert_eq!(app.save.autosave.written_pairs().0, baseline);
    });
}

#[test]
fn save_as_from_a_folder_to_a_package_leaves_the_folder_untouched() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("folder_to_package");
        let mut app = unsaved_song();
        let folder = place.0.join("Folder.slimphonic");
        app.save_project_as(folder.clone()).expect("folder");
        let before = snapshot(&folder);
        app.save_project_as_package(place.package("Pack"), None)
            .expect("package");
        assert_eq!(snapshot(&folder), before);
        assert!(matches!(app.save.home, ProjectHome::Package { .. }));
        assert!(app
            .sample_library
            .iter()
            .all(|c| c.path.starts_with(app.save.home.dir())));
    });
}

#[test]
fn save_as_from_a_package_to_a_folder_leaves_the_package_and_its_working_folder() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("package_to_folder");
        let mut app = unsaved_song();
        let package = place.package("Pack");
        app.save_project_as_package(package.clone(), None)
            .expect("package");
        let working = working_of(&app);
        let (old_package, old_working) = (std::fs::read(&package).unwrap(), snapshot(&working));
        edit(&mut app);
        let folder = place.0.join("Folder.slimphonic");
        app.save_project_as(folder.clone()).expect("folder");
        assert_eq!(app.save.home, ProjectHome::Saved(folder));
        assert_eq!(std::fs::read(&package).unwrap(), old_package);
        assert_eq!(snapshot(&working), old_working);
        assert!(
            !app.differs_from_saved(),
            "a folder is kept by its own write"
        );
    });
}

#[test]
fn save_as_from_a_package_to_another_package_leaves_the_first() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("package_to_package");
        let mut app = unsaved_song();
        let first = place.package("First");
        app.save_project_as_package(first.clone(), None)
            .expect("first");
        let first_working = working_of(&app);
        let old_package = std::fs::read(&first).unwrap();
        let second = place.package("Second");
        app.save_project_as_package(second.clone(), None)
            .expect("second");
        assert_eq!(app.save.home.package(), Some(second.as_path()));
        assert_ne!(working_of(&app), first_working);
        assert_eq!(serial_in(&second), 1);
        assert_eq!(std::fs::read(&first).unwrap(), old_package);
        assert!(
            !first_working.exists(),
            "the first package was up to date: its working folder went"
        );
        assert_eq!(app.project_name, "Second");
    });
}

#[test]
fn save_as_package_refuses_a_folder_or_a_package_of_that_name() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("refusals");
        let mut app = unsaved_song();
        let hidden = working_of(&app);

        let folder = place.package("Dir");
        std::fs::create_dir(&folder).unwrap();
        let refused = app
            .save_project_as_package(folder.clone(), None)
            .unwrap_err();
        assert_eq!(
            refused,
            "A folder named \"Dir.slimphonic\" is already there — choose another name."
        );

        let file = place.package("File");
        std::fs::write(&file, b"zip?").unwrap();
        let refused = app.save_project_as_package(file.clone(), None).unwrap_err();
        assert_eq!(
            refused,
            "A package named \"File.slimphonic\" is already there — choose another name."
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"zip?");

        std::fs::create_dir(place.0.join("Work.slimphonic_20200101.slimphonic-open")).unwrap();
        let refused = app
            .save_project_as_package(place.package("Work"), None)
            .unwrap_err();
        assert_eq!(
            refused,
            "A working folder for \"Work\" is already there — choose another name."
        );

        assert_eq!(app.save.home, ProjectHome::Unsaved(hidden));
        // Its own package is no refusal.
        let own = place.package("Own");
        app.save_project_as_package(own.clone(), None)
            .expect("first");
        let working = working_of(&app);
        app.save_project_as_package(own, None)
            .expect("its own package again");
        assert_eq!(working_of(&app), working);
    });
}

#[test]
fn the_recent_list_and_the_title_name_the_package() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("recent");
        let mut app = unsaved_song();
        let package = place.package("Night Drive");
        app.save_project_as_package(package.clone(), None)
            .expect("save");
        let recent = crate::settings::load_recent_projects(None);
        assert_eq!(recent.len(), 1);
        assert_eq!(
            recent[0].path,
            crate::platform::fs::canonicalize(&package).unwrap()
        );
        assert_eq!(recent[0].name, "Night Drive");
        assert_eq!(app.project_name, "Night Drive");
        let sessions = crate::settings::sessions_dir().unwrap();
        let markers = crate::app_state::session_marker::read_all(&sessions);
        let own = markers
            .iter()
            .find(|(_, _, m)| m.pid == std::process::id())
            .unwrap();
        assert_eq!(own.2.package.as_deref(), Some(package.as_path()));
        assert_eq!(own.2.project_dir, working_of(&app));
    });
}

#[test]
fn the_machine_folder_is_keyed_by_the_package() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("key");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None)
            .expect("save");
        let id = app.save.project_id;
        let by_package = pieces::machine_folder(&package, id).unwrap();
        assert_eq!(
            pieces::machine_folder(&working_of(&app), id),
            Some(by_package.clone())
        );
        assert!(
            pieces::machine_file(&package, id).unwrap().is_file(),
            "the side file"
        );
        // A folder project of another name has another key.
        assert_ne!(
            pieces::machine_folder(&place.0.join("Other.slimphonic"), id),
            Some(by_package)
        );
    });
}

// ---- Opening a package, and closing one -------------------------------------------------

use super::package_open::{open_target, shipped_songs, OpenPlan, TEST_SONGS_ROOT};
use crate::app_state::Severity;

/// A package of `unsaved_song`, saved by an app that then closes cleanly (its working folder
/// goes): what a user's package file looks like at rest.
fn package_at_rest(place: &Place, name: &str) -> (PathBuf, SlimphonicApp) {
    let mut app = unsaved_song();
    let package = place.package(name);
    app.save_project_as_package(package.clone(), None)
        .expect("save");
    let working = working_of(&app);
    app.release_working_folder();
    assert!(!working.exists());
    (package, app)
}

/// A session that did not close: the app gone, nothing deleted, the marker as a crash leaves it.
fn crash(app: SlimphonicApp) {
    drop(app);
}

fn names_beside(place: &Place) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(place.0.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_package_opens_into_a_working_folder_and_is_the_same_song() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("opens");
        let (package, first) = package_at_rest(&place, "Night Drive");
        let (tracks, clips, id) = (
            first.tracks.len(),
            first.midi_library.len(),
            first.save.project_id,
        );
        let take = std::fs::read(&first.sample_library[0].path).unwrap_or_default();
        drop(first);

        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).expect("open");
        let working = pieces::working_folder_of(&package, pieces::today());
        assert_eq!(
            app.save.home,
            ProjectHome::Package {
                package: package.clone(),
                working: working.clone()
            }
        );
        assert_eq!((app.tracks.len(), app.midi_library.len()), (tracks, clips));
        assert_eq!(app.save.project_id, id);
        assert_eq!(app.project_name, "Night Drive");
        assert_eq!(app.sample_library.len(), 1);
        assert!(app.sample_library[0].path.starts_with(&working));
        if !take.is_empty() {
            assert_eq!(std::fs::read(&app.sample_library[0].path).unwrap(), take);
        }
        let recent = crate::settings::load_recent_projects(None);
        assert_eq!(
            recent[0].path,
            crate::platform::fs::canonicalize(&package).unwrap()
        );
        assert!(!app.differs_from_saved(), "the package holds what is open");
        assert_eq!(
            app.status.text(),
            Some("Project ready."),
            "no issue on a plain open"
        );
    });
}

#[test]
fn opening_a_package_twice_in_a_row_is_a_reload_and_not_a_continued_session() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("reload");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        let working = working_of(&app);
        app.open_path(package).unwrap();
        assert_eq!(
            working_of(&app),
            working,
            "the same working folder, unpacked afresh"
        );
        assert!(!app.differs_from_saved());
        assert!(!app.status.text().unwrap().contains("Continued"));
    });
}

#[test]
fn a_failed_fresh_unpack_keeps_the_open_songs_working_folder() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("failed_unpack");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        let working = working_of(&app);
        // A file where the unpack wants its `.partial` folder makes the unpack fail the way a
        // full disk does, after the leave decision named this folder for replacement.
        let mut blocker = working.file_name().unwrap().to_os_string();
        blocker.push(".partial");
        let blocker = working.with_file_name(blocker);
        std::fs::write(&blocker, b"not a folder").unwrap();
        let id = app.save.project_id;

        assert!(app.open_path(package.clone()).is_err());
        assert!(
            working.join(pieces::SONG_FILE).is_file(),
            "the folder is intact"
        );
        assert_eq!(working_of(&app), working);
        assert_eq!(app.save.project_id, id);
        assert_eq!(app.project_name, "Song");
        std::fs::remove_file(&blocker).unwrap();
    });
}

#[cfg(unix)]
#[test]
fn a_package_in_a_folder_that_cannot_be_written_says_to_copy_it() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("read_only_folder");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        std::fs::set_permissions(place.0.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = app.open_path(package);
        std::fs::set_permissions(place.0.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let Err(message) = refused else {
            return; // running as root: the mode bits do not bind
        };
        assert_eq!(
            message,
            "\"Song\" cannot be opened where it is: copy it to a folder of your own first."
        );
    });
}

#[test]
fn closing_after_a_save_removes_the_working_folder_and_keeps_the_package() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("close_saved");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None)
            .expect("save");
        edit(&mut app);
        app.save_project(SaveTier::Manual).expect("save again");
        let working = working_of(&app);
        let bytes = std::fs::read(&package).unwrap();
        app.release_working_folder();
        assert!(!working.exists());
        assert_eq!(std::fs::read(&package).unwrap(), bytes);
        assert_eq!(names_beside(&place), ["Song.slimphonic"]);
    });
}

#[test]
fn closing_through_new_and_through_open_removes_the_working_folder_of_a_saved_package() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("close_new_open");
        let (package, _) = package_at_rest(&place, "Song");
        // (An edit counter shared by every app of the process: make the other song first.)
        let (other, _) = package_at_rest(&place, "Other");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        let working = working_of(&app);
        app.start_blank_project();
        assert!(!working.exists(), "New left the package up to date");

        app.open_path(package.clone()).unwrap();
        let working = working_of(&app);
        app.open_path(other).unwrap();
        assert!(!working.exists(), "Open of another song too");
        assert!(package.is_file());
    });
}

#[test]
fn dont_save_removes_the_working_folder() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("dont_save");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None)
            .expect("save");
        let bytes = std::fs::read(&package).unwrap();
        let working = working_of(&app);
        edit(&mut app);
        app.save_project(SaveTier::Full).expect("an autosave");
        app.release_working_folder();
        assert!(working.exists(), "an unsaved change keeps the folder");

        let ctx = egui::Context::default();
        app.answer_leave(&ctx, AfterSave::Quit, 1);
        app.release_working_folder(); // what the exit does
        assert!(!working.exists());
        assert_eq!(
            std::fs::read(&package).unwrap(),
            bytes,
            "the package is as saved"
        );
        assert!(!app.save.dont_save);
    });
}

#[test]
fn dont_save_before_new_or_open_removes_the_working_folder_once_it_has_happened() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("dont_save_new");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        edit(&mut app);
        let working = working_of(&app);
        app.answer_leave(&Default::default(), AfterSave::NewProject, 1);
        assert!(!working.exists());
        assert!(app.save.home.is_unsaved());

        app.open_path(package.clone()).unwrap();
        let working = working_of(&app);
        edit(&mut app);
        // A refused open must not delete anything: the flag is spent, the folder stays.
        app.save.dont_save = true;
        let blocked = place.0.join("not a song.txt");
        std::fs::write(&blocked, b"x").unwrap();
        app.open_project_reporting(blocked);
        assert!(working.exists());
        assert!(!app.save.dont_save);
    });
}

#[test]
fn an_unsaved_change_and_a_crash_leave_the_working_folder() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("crash");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        let working = working_of(&app);
        edit(&mut app);
        app.release_working_folder();
        assert!(working.exists(), "changed: the exit keeps the folder");
        crash(app);
        assert!(working.exists(), "no close path ran");
        assert!(package.is_file());
    });
}

#[cfg(unix)]
#[test]
fn a_failed_pack_never_lets_the_folder_go() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("failed_pack_close");
        let mut app = unsaved_song();
        app.save_project_as_package(place.package("Song"), None)
            .unwrap();
        let working = working_of(&app);
        edit(&mut app);
        std::fs::set_permissions(place.0.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = app.save_project(SaveTier::Manual);
        std::fs::set_permissions(place.0.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        if refused.is_ok() {
            return; // running as root
        }
        app.release_working_folder();
        assert!(working.exists());
    });
}

#[test]
fn a_leftover_with_the_same_serial_is_continued_and_marked_changed() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("continue");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        let tracks = app.tracks.len();
        edit(&mut app);
        app.save_project(SaveTier::Full).expect("an autosave");
        let working = working_of(&app);
        crash(app);

        let mut again = SlimphonicApp::for_test();
        again.open_path(package.clone()).expect("continue");
        assert_eq!(again.save.home.package(), Some(package.as_path()));
        assert_eq!(working_of(&again), working);
        assert_eq!(again.tracks.len(), tracks + 1, "what the session autosaved");
        assert!(again.differs_from_saved(), "the package is behind");
        assert!(again.has_unsaved_work());
        assert!(again
            .status
            .text()
            .unwrap()
            .starts_with("Continued where the last session stopped"));
        again.save.last_dirty_check = f64::NEG_INFINITY;
        assert!(
            again.differs_from_saved(),
            "the first frame does not reset it"
        );
        again.save_project(SaveTier::Manual).expect("save");
        assert_eq!(serial_in(&package), 2);
        assert!(!again.differs_from_saved());
    });
}

#[test]
fn a_package_with_an_upper_case_suffix_reopens_its_leftover_working_folder() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("upper_case");
        let package = place.0.join("Song.SLIMPHONIC");
        let mut app = unsaved_song();
        app.save_project_as_package(package.clone(), None)
            .expect("save");
        app.release_working_folder();
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        let (working, tracks) = (working_of(&app), app.tracks.len());
        edit(&mut app);
        app.save_project(SaveTier::Full).expect("an autosave");
        crash(app);

        let mut again = SlimphonicApp::for_test();
        again.open_path(package.clone()).expect("continue");
        assert_eq!(again.save.home.package(), Some(package.as_path()));
        assert_eq!(working_of(&again), working);
        assert_eq!(again.tracks.len(), tracks + 1, "what the session autosaved");
        // Opening the working folder itself finds the package too.
        assert!(matches!(
            open_target(&working),
            OpenPlan::Package(found) if found == package
        ));
    });
}

#[test]
fn a_leftover_of_a_replaced_package_is_refused_and_nothing_is_touched() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("replaced");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        crash(app);
        // The package is replaced meanwhile: another copy of the song, saved once more.
        let other = TestDir::new("slim_package_replacement");
        project_package::unpack(&package, &other.join("x")).unwrap();
        std::fs::write(other.join("x/package.json"), br#"{"save_serial":99}"#).unwrap();
        let files: Vec<PathBuf> = project_package::list(&package)
            .unwrap()
            .into_iter()
            .map(|e| PathBuf::from(e.name))
            .collect();
        project_package::write(&package, &other.join("x"), &files).unwrap();
        let before = snapshot(place.0.path());

        let mut app = SlimphonicApp::for_test();
        let refused = app.open_path(package.clone()).unwrap_err();
        assert!(refused.contains("was changed since"), "{refused}");
        assert!(refused.contains("Song.slimphonic"), "{refused}");
        assert!(refused.contains(".slimphonic-open"), "{refused}");
        assert_eq!(snapshot(place.0.path()), before, "nothing was touched");
        assert!(app.save.home.is_unsaved(), "the blank session stays");
    });
}

/// A package at rest, opened and edited once, the session gone: its working folder as a kill
/// leaves it, and that folder.
fn leftover_after_a_kill(place: &Place) -> (PathBuf, PathBuf, usize) {
    let (package, _) = package_at_rest(place, "Song");
    let mut app = SlimphonicApp::for_test();
    app.open_path(package.clone()).unwrap();
    edit(&mut app);
    app.save_project(SaveTier::Full).expect("an autosave");
    let (working, tracks) = (working_of(&app), app.tracks.len());
    crash(app);
    (package, working, tracks)
}

fn set_working_serial(working: &Path, serial: u64) {
    std::fs::write(
        working.join("package.json"),
        format!(r#"{{"save_serial":{serial}}}"#),
    )
    .unwrap();
}

/// Rewrites `entry` of `package` with `bytes`, the rest as it was.
fn replace_entry(package: &Path, entry: &str, bytes: &[u8]) {
    let scratch = TestDir::new("slim_package_entry");
    project_package::unpack(package, &scratch.join("x")).unwrap();
    std::fs::write(scratch.join("x").join(entry), bytes).unwrap();
    let files: Vec<PathBuf> = project_package::list(package)
        .unwrap()
        .into_iter()
        .map(|e| PathBuf::from(e.name))
        .collect();
    project_package::write(package, &scratch.join("x"), &files).unwrap();
}

#[test]
fn a_working_copy_one_save_ahead_is_continued_as_an_unfinished_save() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("one_ahead");
        let (package, working, tracks) = leftover_after_a_kill(&place);
        let serial = serial_in(&package);
        set_working_serial(&working, serial + 1);

        let mut again = SlimphonicApp::for_test();
        again.open_path(package.clone()).expect("continued");
        assert_eq!(working_of(&again), working);
        assert_eq!(again.tracks.len(), tracks, "the edit is there");
        assert!(again.differs_from_saved(), "the package is behind");
        assert!(again.status.text().unwrap().starts_with(
            "The last save of this package did not finish; continued from the working copy, \
             and the next Save writes the package again."
        ));
        again.save_project(SaveTier::Manual).expect("save");
        assert_eq!(serial_in(&package), serial + 2);
    });
}

#[test]
fn a_working_copy_without_a_readable_serial_is_continued_when_it_is_the_same_song() {
    crate::settings::with_temp_config_home(|| {
        for (name, garbage) in [("gone", false), ("garbled", true)] {
            let place = Place::new(&format!("no_serial_{name}"));
            let (package, working, tracks) = leftover_after_a_kill(&place);
            let info = working.join("package.json");
            if garbage {
                std::fs::write(&info, b"{not json").unwrap();
            } else {
                std::fs::remove_file(&info).unwrap();
            }
            let mut again = SlimphonicApp::for_test();
            again.open_path(package.clone()).expect("continued");
            assert_eq!(again.tracks.len(), tracks);
            assert!(again.differs_from_saved());
            assert!(again
                .status
                .text()
                .unwrap()
                .starts_with("The last save of this package did not finish"));
        }
    });
}

#[test]
fn a_working_copy_two_saves_ahead_or_behind_is_refused_and_untouched() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("two_apart");
        let (package, working, _) = leftover_after_a_kill(&place);
        let serial = serial_in(&package);
        for other in [serial + 2, serial + 40] {
            set_working_serial(&working, other);
            let before = snapshot(place.0.path());
            let refused = SlimphonicApp::for_test()
                .open_path(package.clone())
                .unwrap_err();
            assert!(refused.contains("was changed since"), "{refused}");
            assert_eq!(snapshot(place.0.path()), before, "nothing was touched");
        }
        // A package saved again meanwhile leaves the working copy behind it.
        replace_entry(&package, "package.json", br#"{"save_serial":7}"#);
        set_working_serial(&working, 5);
        let before = snapshot(place.0.path());
        assert!(SlimphonicApp::for_test().open_path(package).is_err());
        assert_eq!(snapshot(place.0.path()), before);
    });
}

#[test]
fn an_unreadable_song_file_in_the_working_copy_is_refused_without_advising_to_delete() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("working_song_garbled");
        let (package, working, _) = leftover_after_a_kill(&place);
        std::fs::write(working.join("song.json"), b"{not json").unwrap();
        let before = snapshot(place.0.path());
        let refused = SlimphonicApp::for_test().open_path(package).unwrap_err();
        assert!(refused.contains("cannot be read"), "{refused}");
        assert!(refused.contains("move the folder aside"), "{refused}");
        assert!(!refused.contains("delete"), "{refused}");
        assert_eq!(snapshot(place.0.path()), before);
    });
}

#[test]
fn an_unreadable_song_file_in_the_package_fails_the_open_and_touches_nothing() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("package_song_garbled");
        let (package, working, _) = leftover_after_a_kill(&place);
        replace_entry(&package, "song.json", b"{not json");
        let before = snapshot(place.0.path());
        let mut app = SlimphonicApp::for_test();
        let failed = app.open_path(package).unwrap_err();
        assert!(failed.contains("cannot be read"), "{failed}");
        assert!(
            !failed.contains("folder"),
            "no advice about the folder: {failed}"
        );
        assert!(working.exists());
        assert_eq!(snapshot(place.0.path()), before);
        assert!(app.save.home.is_unsaved());
    });
}

#[test]
fn no_refusal_advises_deleting() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("no_delete_advice");
        let (package, working, _) = leftover_after_a_kill(&place);
        let mut refusals = Vec::new();
        // Another song's package under this name.
        let other_place = Place::new("no_delete_advice_other");
        let (other, _) = package_at_rest(&other_place, "Other");
        let mine = std::fs::read(&package).unwrap();
        std::fs::copy(&other, &package).unwrap();
        refusals.push(
            SlimphonicApp::for_test()
                .open_path(package.clone())
                .unwrap_err(),
        );
        std::fs::write(&package, mine).unwrap();
        // A serial far apart.
        set_working_serial(&working, 99);
        refusals.push(
            SlimphonicApp::for_test()
                .open_path(package.clone())
                .unwrap_err(),
        );
        // An unreadable working copy.
        std::fs::write(working.join("song.json"), b"{not json").unwrap();
        refusals.push(SlimphonicApp::for_test().open_path(package).unwrap_err());
        for text in refusals {
            assert!(text.contains("aside"), "{text}");
            assert!(!text.to_lowercase().contains("delete"), "{text}");
        }
    });
}

#[test]
fn opening_a_working_folder_opens_its_package() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("working_to_package");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        let working = working_of(&app);
        crash(app);
        assert_eq!(open_target(&working), OpenPlan::Package(package.clone()));

        let mut again = SlimphonicApp::for_test();
        again.open_path(working.clone()).unwrap();
        assert_eq!(again.save.home, ProjectHome::Package { package, working });
    });
}

#[test]
fn a_working_folder_whose_package_is_gone_opens_as_a_folder() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("orphan_working");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        let working = working_of(&app);
        crash(app);
        std::fs::remove_file(&package).unwrap();
        assert_eq!(open_target(&working), OpenPlan::Folder(working));
    });
}

#[test]
fn a_partial_unpack_is_cleaned_at_the_next_open() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("partial");
        let (package, _) = package_at_rest(&place, "Song");
        let ours = place
            .0
            .join("Song.slimphonic_20250101.slimphonic-open.partial");
        let todays = pieces::working_folder_of(&package, pieces::today());
        let todays_partial = place.0.join(format!(
            "{}.partial",
            todays.file_name().unwrap().to_string_lossy()
        ));
        let others = place
            .0
            .join("Other.slimphonic_20250101.slimphonic-open.partial");
        for dir in [&ours, &todays_partial, &others] {
            std::fs::create_dir_all(dir.join("samples")).unwrap();
            std::fs::write(dir.join("song.json"), b"half").unwrap();
        }
        let mut app = SlimphonicApp::for_test();
        app.open_path(package).expect("open");
        assert!(!ours.exists() && !todays_partial.exists());
        assert!(
            others.exists(),
            "another song's partial is not ours to delete"
        );
        assert!(is_project_dir(&working_of(&app)));
    });
}

#[test]
fn stale_temp_files_beside_the_package_are_removed() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("temp");
        let (package, _) = package_at_rest(&place, "Song");
        let stale = place.0.join("Song.slimphonic.4242-1700000000.tmp");
        let foreign = place.0.join("Other.slimphonic.4242-1.tmp");
        std::fs::write(&stale, b"half a zip").unwrap();
        std::fs::write(&foreign, b"not ours").unwrap();
        let mut app = SlimphonicApp::for_test();
        app.open_path(package).expect("open");
        assert!(!stale.exists());
        assert!(foreign.exists());
    });
}

/// `package` rewritten with two entries whose names are patched after zipping into `..` and an
/// absolute path (the same length, so the checksums and offsets stay).
fn with_unsafe_entries(package: &Path, scratch: &TestDir) {
    let root = scratch.join("tree");
    project_package::unpack(package, &root).unwrap();
    std::fs::create_dir_all(root.join("xx")).unwrap();
    std::fs::write(root.join("xx/evil.txt"), b"evil").unwrap();
    std::fs::write(root.join("abcdefghijk"), b"evil").unwrap();
    let mut files: Vec<PathBuf> = project_package::list(package)
        .unwrap()
        .into_iter()
        .filter(|e| !e.name.ends_with('/'))
        .map(|e| PathBuf::from(e.name))
        .collect();
    files.extend([PathBuf::from("xx/evil.txt"), PathBuf::from("abcdefghijk")]);
    let made = scratch.join("made.slimphonic");
    project_package::write(&made, &root, &files).unwrap();
    let mut bytes = std::fs::read(&made).unwrap();
    for (from, to) in [
        (&b"xx/evil.txt"[..], &b"../evil.txt"[..]),
        (b"abcdefghijk", b"/abcdefghij"),
    ] {
        let mut at = 0;
        while let Some(i) = bytes[at..].windows(from.len()).position(|w| w == from) {
            bytes[at + i..at + i + from.len()].copy_from_slice(to);
            at += i + from.len();
        }
    }
    std::fs::write(package, bytes).unwrap();
}

#[test]
fn an_unsafe_entry_is_skipped_with_a_warning_and_the_song_still_opens() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("unsafe");
        let (package, first) = package_at_rest(&place, "Song");
        let scratch = TestDir::new("slim_package_unsafe");
        with_unsafe_entries(&package, &scratch);
        let mut app = SlimphonicApp::for_test();
        app.open_path(package).expect("the song opens");
        assert_eq!(app.tracks.len(), first.tracks.len());
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("unsafe name"), "{status}");
        assert_eq!(
            status.matches("unsafe name").count(),
            1,
            "one line for the kind: {status}"
        );
        assert!(!place.0.join("evil.txt").exists());
        assert!(!working_of(&app).join("evil.txt").exists());
        assert!(!working_of(&app).join("abcdefghij").exists());
    });
}

#[test]
fn a_file_that_is_not_a_package_is_refused_without_a_trace() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("not_a_package");
        let fake = place.package("x");
        std::fs::write(&fake, b"just some text").unwrap();
        let plain = place.0.join("notes.txt");
        std::fs::write(&plain, b"text").unwrap();
        let mut app = SlimphonicApp::for_test();
        for path in [&fake, &plain] {
            let OpenPlan::Refused(reason) = open_target(path) else {
                panic!("{} is refused", path.display());
            };
            assert!(app.open_path(path.clone()).unwrap_err().contains(&reason));
        }
        assert_eq!(names_beside(&place), ["notes.txt", "x.slimphonic"]);
        assert!(app.save.home.is_unsaved());
    });
}

#[test]
fn a_zip_without_a_song_is_refused_without_a_trace() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("no_song");
        let root = TestDir::new("slim_package_no_song");
        std::fs::write(root.join("readme.txt"), b"hello").unwrap();
        let package = place.package("Empty");
        project_package::write(&package, root.path(), &[PathBuf::from("readme.txt")]).unwrap();
        let mut app = SlimphonicApp::for_test();
        assert!(app
            .open_path(package)
            .unwrap_err()
            .contains("without a song"));
        assert_eq!(names_beside(&place), ["Empty.slimphonic"]);
    });
}

#[test]
fn frozen_audio_and_takes_survive_close_and_reopen_of_a_package() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("machine");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None).unwrap();
        let machine = pieces::machine_folder(&package, app.save.project_id).unwrap();
        for file in ["frozen/f.wav", "takes/t.wav"] {
            std::fs::create_dir_all(machine.join(file).parent().unwrap()).unwrap();
            std::fs::write(machine.join(file), b"audio").unwrap();
        }
        let working = working_of(&app);
        app.release_working_folder();
        assert!(!working.exists());
        for file in ["frozen/f.wav", "takes/t.wav"] {
            assert!(machine.join(file).is_file(), "{file} outlives the close");
        }
        let mut again = SlimphonicApp::for_test();
        again.open_path(package.clone()).unwrap();
        assert_eq!(
            pieces::machine_folder(again.save.home.dir(), again.save.project_id),
            Some(machine.clone())
        );
        assert!(machine.join("takes/t.wav").is_file());
    });
}

#[test]
fn open_recent_opens_a_package() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("recent_open");
        let (package, _) = package_at_rest(&place, "Night Drive");
        let entry = crate::settings::load_recent_projects(None).remove(0);
        assert!(pieces::is_openable(&entry.path), "the menu lists it");
        let mut app = SlimphonicApp::for_test();
        app.request_open_project(entry.path);
        app.run_busy_jobs(&egui::Context::default());
        assert_eq!(app.save.home.package(), Some(package.as_path()));
        assert_eq!(app.project_name, "Night Drive");
    });
}

#[test]
fn a_package_with_unsaved_work_in_the_open_song_asks_before_it_opens() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("asks");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.add_track(InstrumentKind::Bus);
        app.request_open_project(package.clone());
        assert!(matches!(
            app.dialogs.asking_to_leave(),
            Some(AfterSave::Open(dir)) if *dir == package
        ));
        assert!(
            app.save.home.is_unsaved(),
            "nothing is opened until answered"
        );
    });
}

/// `unsaved_song` as a demo under a songs root of this test's own.
fn shipped_song(place: &Place) -> PathBuf {
    std::fs::create_dir_all(place.0.join("demo")).unwrap();
    let mut app = unsaved_song();
    let package = place.0.join("demo/First Steps.slimphonic");
    app.save_project_as_package(package.clone(), None)
        .expect("save");
    app.release_working_folder();
    TEST_SONGS_ROOT.set(Some(place.0.to_path_buf()));
    package
}

#[test]
fn a_shipped_song_opens_as_a_new_song_and_untouched_it_leaves_nothing() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("shipped");
        let package = shipped_song(&place);
        let bytes = std::fs::read(&package).unwrap();
        let other = place.package("Mine");
        package_at_rest(&place, "Mine");
        for how in ["quit", "new", "open"] {
            let recent = |current: Option<&Path>| {
                let list = crate::settings::load_recent_projects(current);
                list.into_iter().map(|p| p.path).collect::<Vec<_>>()
            };
            let before = recent(None);
            let mut app = SlimphonicApp::for_test();
            app.open_path(package.clone()).expect("open");
            let hidden = working_of(&app);
            assert!(app.save.home.is_unsaved() && hidden.is_dir(), "{how}");
            assert_eq!(app.project_name, "First Steps");
            assert_eq!(app.tracks.len(), 2);
            assert!(!app.has_unsaved_work(), "{how}");
            assert_eq!(recent(Some(&hidden)), before, "not in Open Recent");
            match how {
                "quit" => app.release_working_folder(),
                "new" => app.file_new(),
                _ => app.open_path(other.clone()).unwrap(),
            }
            assert!(app.dialogs.question.is_none(), "{how}");
            assert!(!hidden.exists(), "{how}");
        }
        assert_eq!(std::fs::read(&package).unwrap(), bytes);
        assert_eq!(names_beside(&place), ["Mine.slimphonic", "demo"]);
    });
}

#[test]
fn a_changed_shipped_song_asks_and_keeps_its_folder() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("shipped_changed");
        let package = shipped_song(&place);
        let working = pieces::working_folder_of(&package, pieces::today());
        assert_eq!(open_target(&working), OpenPlan::Package(package.clone()));
        let mut app = SlimphonicApp::for_test();
        app.open_path(package).expect("open");
        let hidden = working_of(&app);
        edit(&mut app);
        app.save_project(SaveTier::Full).expect("an autosave");
        app.undo();
        assert!(app.has_unsaved_work(), "undone is still changed");
        app.file_new();
        assert!(app.dialogs.asking_to_leave().is_some());
        app.release_working_folder();
        assert!(hidden.join(pieces::SONG_FILE).is_file());
    });
}

#[test]
fn a_change_in_a_shipped_song_stays_one_after_reload_plugin() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("shipped_reload");
        let package = shipped_song(&place);
        let mut app = SlimphonicApp::for_test();
        app.open_path(package).expect("open");
        let hidden = working_of(&app);
        app.tracks[0].track.instrument_readouts().mark_state_dirty();
        app.reload_instrument(app.tracks[0].id);
        assert!(app.has_unsaved_work());
        app.release_working_folder();
        assert!(hidden.is_dir());
    });
}

#[test]
fn a_shipped_song_that_cannot_open_leaves_the_open_song_and_no_folder() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("shipped_damaged");
        let package = shipped_song(&place);
        let mut damaged = std::fs::read(&package).unwrap();
        // Inside the take's stored samples: its checksum fails.
        let take = damaged.windows(4).position(|w| w == b"RIFF").unwrap();
        damaged[take + 100] ^= 0xff;
        let unreadable = TestDir::new("slim_package_unreadable_song");
        std::fs::write(unreadable.join(pieces::SONG_FILE), b"{}").unwrap();
        let mut app = SlimphonicApp::for_test();
        app.add_track(InstrumentKind::Bus);
        let home = working_of(&app);
        let unsaved = crate::settings::unsaved_root().unwrap();
        let folders = || std::fs::read_dir(&unsaved).map_or(0, |d| d.count());
        let before = folders();
        for reason in ["damaged", "song"] {
            if reason == "damaged" {
                std::fs::write(&package, &damaged).unwrap();
            } else {
                let song = [PathBuf::from(pieces::SONG_FILE)];
                project_package::write(&package, unreadable.path(), &song).unwrap();
            }
            let error = app.open_path(package.clone()).expect_err(reason);
            assert!(error.contains(reason), "{error}");
            assert_eq!((working_of(&app), app.tracks.len()), (home.clone(), 1));
            assert_eq!(folders(), before, "{reason}");
        }
    });
}

#[test]
fn every_shipped_song_opens_clean_with_bundled_plugins_only() {
    crate::settings::with_temp_config_home(|| {
        let mut songs = [shipped_songs("demo"), shipped_songs("templates")].concat();
        // One of our own as well, so the checks run while no song ships yet.
        let place = Place::new("shipped_check");
        songs.push(shipped_song(&place));
        TEST_SONGS_ROOT.set(None);
        for song in songs {
            let mut app = SlimphonicApp::for_test();
            app.open_path(song.clone()).expect("open");
            let notice = app.status.notice().expect("a line");
            assert_ne!(notice.severity, Severity::Warn, "{song:?}: {}", notice.text);
            assert!(app.dialogs.missing_plugins.is_none(), "{song:?}");
            assert!(!app.tracks.iter().any(|t| t.is_frozen()), "{song:?}");
            for (_, _, held) in app.plugins_by_owner() {
                let id = held.source().plugin_id().unwrap_or_default();
                assert!(
                    id == crate::BUNDLED_GROOVEBOX_ID
                        || crate::plugin_library::BUNDLED.iter().any(|b| b.id == id),
                    "{song:?}: {id:?} does not come with the app"
                );
            }
        }
    });
}

#[test]
fn a_failed_save_as_package_leaves_the_session_marker_as_it_was() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("marker_rollback");
        let mut app = unsaved_song();
        // The song has a take the marker lists, and the marker is on disk.
        app.save_project(SaveTier::Full).expect("an autosave");
        // Not running: a successful save would drop it from the marker.
        app.save.marker.takes.push(crate::app_state::TakeEntry {
            path: PathBuf::from("/nonexistent/take.wav"),
            track_id: 1,
            start_beat: 0.0,
            sample_rate: 44100,
            trim_frames: 0,
        });
        app.sync_session_marker();
        let sessions = crate::settings::sessions_dir().unwrap();
        let read = || {
            crate::app_state::session_marker::read_all(&sessions)
                .into_iter()
                .find(|(_, _, m)| m.pid == std::process::id())
                .map(|(_, _, m)| (m.project_dir, m.package, m.takes))
        };
        let before = read().expect("a marker");
        assert_eq!(before.2.len(), 1);

        // The first step succeeds, the pack fails (a name the disk cannot hold twice).
        let package = place.package(&"s".repeat(219));
        let Err(_) = app.save_project_as_package(package, None) else {
            return; // a disk with longer names
        };
        assert_eq!(app.save.marker.takes.len(), 1, "the take is still tracked");
        assert_eq!(read().expect("a marker"), before);
    });
}

#[cfg(unix)]
/// A Save whose pack fails because the folder beside the package is read-only; `None` when the
/// mode bits do not bind (running as root).
fn failed_save(app: &mut SlimphonicApp, place: &Place) -> Option<String> {
    std::fs::set_permissions(place.0.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    let refused = app.save_project(SaveTier::Manual);
    std::fs::set_permissions(place.0.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    refused.err()
}

/// A take in the machine `takes/` of the open song, named by a clip on its Sample track.
fn song_with_a_take(app: &mut SlimphonicApp) -> PathBuf {
    let takes = pieces::machine_folder(app.save.home.dir(), app.save.project_id)
        .unwrap()
        .join("takes");
    std::fs::create_dir_all(&takes).unwrap();
    let take = takes.join("Take 2.wav");
    write_test_wav(&take, 44100, 3000);
    app.create_sample_instance(1, &take, 4.0);
    take
}

#[cfg(unix)]
#[test]
fn a_failed_save_or_pack_deletes_no_take() {
    crate::settings::with_temp_config_home(|| {
        // The pack fails: the folder beside the package is read-only.
        let place = Place::new("failed_pack_keeps_take");
        let mut app = unsaved_song();
        app.save_project_as_package(place.package("Song"), None)
            .expect("save");
        let take = song_with_a_take(&mut app);
        if failed_save(&mut app, &place).is_some() {
            assert!(take.is_file(), "a failed pack deletes no take");
        }

        // The song's write fails: a second take, copied after the first, cannot be read.
        let place = Place::new("failed_write_keeps_take");
        let mut app = unsaved_song();
        app.save_project_as_package(place.package("Song"), None)
            .expect("save");
        let take = song_with_a_take(&mut app);
        let unreadable = take.with_file_name("Take 3.wav");
        write_test_wav(&unreadable, 44100, 3000);
        app.create_sample_instance(1, &unreadable, 8.0);
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&unreadable).is_ok() {
            return;
        }
        let saved = app.save_project(SaveTier::Manual);
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(saved.is_err());
        assert!(
            take.is_file() && unreadable.is_file(),
            "a failed save deletes no take"
        );
        app.save_project(SaveTier::Manual).expect("the retry");
        let samples = app.save.home.dir().join("samples");
        assert!(app
            .sample_library
            .iter()
            .all(|c| c.path.is_file() && c.path.starts_with(&samples)));
    });
}

#[cfg(unix)]
#[test]
fn a_failed_pack_leaves_the_working_folders_serial_equal_to_the_packages() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("failed_serial");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None).unwrap();
        let working = working_of(&app);
        edit(&mut app);
        if failed_save(&mut app, &place).is_none() {
            return;
        }
        assert_eq!(
            super::package::working_serial(&working),
            Some(serial_in(&package))
        );
        app.save_project(SaveTier::Manual).unwrap();
        assert_eq!(
            super::package::working_serial(&working),
            Some(serial_in(&package))
        );
        assert_eq!(serial_in(&package), 2);
    });
}

#[cfg(unix)]
#[test]
fn after_a_failed_save_and_a_crash_the_package_opens_and_continues_in_the_working_folder() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("failed_crash");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None).unwrap();
        let tracks = app.tracks.len();
        edit(&mut app);
        if failed_save(&mut app, &place).is_none() {
            return;
        }
        let working = working_of(&app);
        crash(app);

        let mut again = SlimphonicApp::for_test();
        again.open_path(package.clone()).expect("continues");
        assert_eq!(working_of(&again), working);
        assert_eq!(again.tracks.len(), tracks + 1, "the unsaved edit is there");
        assert!(again.differs_from_saved());
        assert!(again
            .status
            .text()
            .unwrap()
            .starts_with("Continued where the last session stopped"));
    });
}

#[test]
fn dont_save_then_opening_the_same_package_loads_the_package_as_saved() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("dont_save_same");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        let tracks = app.tracks.len();
        let working = working_of(&app);
        edit(&mut app);
        app.save_project(SaveTier::Full).expect("an autosave");
        std::fs::write(working.join("stray.txt"), b"x").unwrap();

        app.save.dont_save = true;
        app.open_path(package.clone()).unwrap();
        assert_eq!(app.tracks.len(), tracks, "the dropped edit is not there");
        assert!(!app.differs_from_saved());
        assert!(!app.has_unsaved_work());
        assert!(working_of(&app).is_dir());
        assert!(
            !working_of(&app).join("stray.txt").exists(),
            "unpacked afresh"
        );
        assert!(!app.status.text().unwrap().contains("Continued"));
    });
}

#[test]
fn reopening_an_unchanged_package_gives_the_same_song_unchanged() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("reopen_unchanged");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        let tracks = app.tracks.len();
        let id = app.save.project_id;
        app.open_path(package.clone()).unwrap();
        assert_eq!(app.tracks.len(), tracks);
        assert_eq!(app.save.project_id, id);
        assert!(!app.differs_from_saved());
        assert_eq!(app.save.home.package(), Some(package.as_path()));
    });
}

#[test]
fn a_dont_save_whose_open_is_refused_does_not_remove_a_folder_later() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("dont_save_refused");
        let (package, _) = package_at_rest(&place, "Song");
        let mut app = SlimphonicApp::for_test();
        app.open_path(package.clone()).unwrap();
        edit(&mut app);
        let working = working_of(&app);
        app.save.dont_save = true;
        app.takes.start_midi_take();
        assert!(app.open_path(package.clone()).is_err());
        app.takes.midi_takes.clear();
        assert!(!app.save.dont_save, "the refused open spent the answer");
        app.release_working_folder();
        assert!(
            working.exists(),
            "a later close keeps the changed song's folder"
        );
    });
}

#[test]
fn a_folder_that_only_has_the_name_of_a_working_copy_is_not_continued() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("other_song");
        let (package, _) = package_at_rest(&place, "Song");
        let (other, _) = package_at_rest(&place, "Other");
        let name = pieces::working_folder_of(&package, pieces::today());
        project_package::unpack(&other, &name).unwrap();
        let before = snapshot(place.0.path());

        let mut app = SlimphonicApp::for_test();
        let refused = app.open_path(package.clone()).unwrap_err();
        assert!(refused.contains("not a working copy"), "{refused}");
        assert_eq!(snapshot(place.0.path()), before, "nothing was touched");
        assert!(app.save.home.is_unsaved());
    });
}

#[test]
fn revert_in_a_package_keeps_the_package_home_and_marks_it_changed() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("revert");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None).unwrap();
        app.tempo_bpm = 90.0;
        app.save_project(SaveTier::Manual).unwrap();
        app.tempo_bpm = 100.0;
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = app
            .list_versions()
            .into_iter()
            .find(|v| v.why == crate::app_versions::VersionWhy::Manual)
            .expect("a manual version");
        app.revert_to(&chosen).unwrap();
        assert_eq!(app.save.home.package(), Some(package.as_path()));
        assert!(app.differs_from_saved(), "the package does not hold it yet");
        app.save_project(SaveTier::Manual).unwrap();
        assert!(!app.differs_from_saved());
        assert!(serial_in(&package) >= 3, "the Save packed");
        let recent = crate::settings::load_recent_projects(None);
        assert_eq!(
            recent[0].path,
            crate::platform::fs::canonicalize(&package).unwrap()
        );
    });
}

#[test]
fn a_recently_saved_package_sorts_among_the_recent_songs() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("recent_sort");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone(), None).unwrap();
        let recent = crate::settings::load_recent_projects(None);
        assert!(
            recent[0].last_saved.is_some(),
            "the package has its own time"
        );
        let other = TestDir::new("slim_package_recent_folder");
        let mut folder = unsaved_song();
        folder.save_project_as(other.join("Folder")).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&package)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let recent = crate::settings::load_recent_projects(None);
        assert_eq!(recent.len(), 2);
        assert_eq!(
            recent[1].path,
            crate::platform::fs::canonicalize(&package).unwrap()
        );
        assert!(
            recent[1].last_saved.is_some(),
            "listed by its time, not last as unknown"
        );
        assert!(recent[0].last_saved > recent[1].last_saved);
    });
}

#[test]
fn a_package_carries_its_kept_versions_and_the_state_they_name_but_no_automatic_one() {
    for song_names_it_too in [false, true] {
        crate::settings::with_temp_config_home(|| {
            let place = Place::new("kept_versions");
            let mut app = unsaved_song();
            let package = place.package("Song");
            app.save_project_as_package(package.clone(), None).unwrap();
            let working = working_of(&app);
            let hash = crate::project::pieces::sha256_hex(b"state");
            let state = format!("{hash}.clapstate");
            std::fs::write(working.join("master").join(&state), b"state").unwrap();
            // Names the state file in the master piece of `folder`, as a save's manifest does.
            let name_it = |folder: &Path| {
                let file = folder.join("master/master.json");
                let mut piece: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                piece["manifest"][&state] = hash.clone().into();
                std::fs::write(file, piece.to_string()).unwrap();
            };
            let kept = app.write_version(VersionWhy::Manual).unwrap();
            let automatic = app.write_version(VersionWhy::Timed).unwrap();
            let automatic = automatic
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            name_it(&kept);
            app.keep_version(&kept, "mix", true).unwrap();
            if song_names_it_too {
                name_it(&working);
            }
            app.pack_working_folder(&mut LoadWarnings::default())
                .expect("a state file both name is listed once");
            assert!(!names_in(&package).iter().any(|n| n.contains(&automatic)));
            // `name.txt` and the state file came back: the label, and nothing reported missing.
            app.release_working_folder();
            let mut reopened = SlimphonicApp::for_test();
            reopened.open_path(package).expect("open");
            let version = reopened.list_versions().remove(0);
            assert_eq!(version.label(), "mix");
            reopened.revert_to(&version).unwrap();
            assert_eq!(reopened.status.text(), Some("Reverted to mix"));
        });
    }
}
