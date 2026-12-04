//! Test-only: Save As to a package and the Saves after it: one zip file, the working folder
//! beside it, the serial, the baseline the asterisk reads, and what each failure leaves.

use super::*;
use crate::app_samples::sample_clip_instance_tests::write_test_wav;
use crate::app_state::ProjectHome;
use crate::project::pieces::{self, is_project_dir};
use crate::InstrumentKind;
use eframe::egui;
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
        let _ = std::fs::set_permissions(self.0.path(), std::fs::Permissions::from_mode(0o755));
    }
}

/// A never-saved song with a synth, a clip, and a take of 3000 frames in its hidden folder.
fn unsaved_song() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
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
        app.save_project_as_package(package.clone()).expect("save");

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
        app.save_project_as_package(package.clone()).expect("save");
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
        app.save_project_as_package(package.clone()).expect("save");
        let take = app.sample_library[0].path.clone();
        let bytes = std::fs::read(&take).unwrap();

        let out = TestDir::new("slim_package_unpacked");
        let report = project_package::unpack(&package, out.path()).unwrap();
        assert!(report.skipped.is_empty());
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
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
        app.save_project_as_package(package.clone()).expect("save");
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
        app.save_project_as_package(place.package("Song"))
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

#[test]
fn a_failed_pack_keeps_the_old_package_and_the_song_changed() {
    crate::settings::with_temp_config_home(|| {
        let place = Place::new("failed_pack");
        let mut app = unsaved_song();
        let package = place.package("Song");
        app.save_project_as_package(package.clone()).expect("save");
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
            crate::project::read(&working).unwrap().tracks.len(),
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
        let package = place.package(&"s".repeat(220));
        let result = app.save_project_as_package(package.clone());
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
        app.save_project_as_package(place.package("Pack"))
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
        app.save_project_as_package(package.clone())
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
        app.save_project_as_package(first.clone()).expect("first");
        let first_working = working_of(&app);
        let (old_package, old_working) = (std::fs::read(&first).unwrap(), snapshot(&first_working));
        let second = place.package("Second");
        app.save_project_as_package(second.clone()).expect("second");
        assert_eq!(app.save.home.package(), Some(second.as_path()));
        assert_ne!(working_of(&app), first_working);
        assert_eq!(serial_in(&second), 1);
        assert_eq!(std::fs::read(&first).unwrap(), old_package);
        assert_eq!(snapshot(&first_working), old_working);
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
        let refused = app.save_project_as_package(folder.clone()).unwrap_err();
        assert_eq!(
            refused,
            "A folder named \"Dir.slimphonic\" is already there — choose another name."
        );

        let file = place.package("File");
        std::fs::write(&file, b"zip?").unwrap();
        let refused = app.save_project_as_package(file.clone()).unwrap_err();
        assert_eq!(
            refused,
            "A package named \"File.slimphonic\" is already there — choose another name."
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"zip?");

        std::fs::create_dir(place.0.join("Work_20200101.slimphonic-open")).unwrap();
        let refused = app
            .save_project_as_package(place.package("Work"))
            .unwrap_err();
        assert_eq!(
            refused,
            "A working folder for \"Work\" is already there — choose another name."
        );

        assert_eq!(app.save.home, ProjectHome::Unsaved(hidden));
        // Its own package is no refusal.
        let own = place.package("Own");
        app.save_project_as_package(own.clone()).expect("first");
        let working = working_of(&app);
        app.save_project_as_package(own)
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
        app.save_project_as_package(package.clone()).expect("save");
        let recent = crate::settings::load_recent_projects(None);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].path, std::fs::canonicalize(&package).unwrap());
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
        app.save_project_as_package(package.clone()).expect("save");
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
