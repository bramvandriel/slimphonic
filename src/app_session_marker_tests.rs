//! The session marker through real folders: reopening after a crash, the crash-loop guard,
//! the live-marker rules and the refusal. Linux only: a "live" other process is pid 1.

#![cfg(target_os = "linux")]

use crate::app_state::{session_marker, SaveTier, SessionMarker, Stage};
use crate::platform::{os, process};
use crate::SlimphonicApp;
use eframe::egui;
use std::path::{Path, PathBuf};
use test_tmp::TestDir;

/// A temp project folder, removed on drop together with the markers the test left.
struct Rig(TestDir);

impl Rig {
    fn new(name: &str) -> Rig {
        Rig(TestDir::new(&format!("slim_marker_{name}")))
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(sessions) = crate::settings::sessions_dir() {
            let _ = std::fs::remove_dir_all(sessions);
        }
    }
}

fn sessions() -> PathBuf {
    crate::settings::sessions_dir().expect("inside with_temp_config_home")
}

fn new_app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

/// A saved project in `rig`, left by an app that has since gone (its marker removed).
fn saved_project(rig: &Rig) {
    let mut app = new_app();
    app.save_project_as(rig.0.to_path_buf(), None)
        .expect("first save");
    app.remove_session_marker();
}

fn marker(dir: &Path, pid: u32, start: u64, boot: &str, stage: Stage) -> SessionMarker {
    SessionMarker {
        project_dir: dir.to_path_buf(),
        package: None,
        pid,
        process_start: start,
        boot_id: boot.to_string(),
        stage,
        takes: Vec::new(),
    }
}

/// A marker of a process that is gone.
fn dead(dir: &Path, stage: Stage) -> SessionMarker {
    marker(dir, u32::MAX - 1, 1, &os::boot_id(), stage)
}

/// A marker of the machine's first process, which runs for the whole test.
fn live(dir: &Path) -> SessionMarker {
    let start = process::start_time(1).expect("pid 1 has a start time");
    marker(dir, 1, start, &os::boot_id(), Stage::Open)
}

fn marker_files() -> Vec<PathBuf> {
    session_marker::read_all(&sessions())
        .into_iter()
        .map(|(path, _, _)| path)
        .collect()
}

#[test]
fn a_stale_marker_reopens_its_project() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("reopen");
        saved_project(&rig);
        let old = dead(rig.0.path(), Stage::Open);
        old.write(&sessions()).unwrap();

        let mut app = new_app();
        assert_eq!(app.save.home.saved(), Some(rig.0.path()));
        let status = app.status.text().unwrap().to_string();
        assert!(status.starts_with("Recovered "), "{status}");
        assert!(status.contains("the last few seconds may be missing"));
        assert!(app.title_suffix().contains("recovered"));
        // Until the first frame completes the crashed session's marker still stands.
        assert!(old.path_in(&sessions()).exists());

        app.session_marker_frame();
        assert_eq!(
            marker_files(),
            vec![session_marker::file_for(&sessions(), std::process::id())]
        );
        let own = session_marker::read_all(&sessions()).remove(0).2;
        assert_eq!(own.stage, Stage::Open);
        assert_eq!(own.project_dir, rig.0.path());
    });
}

#[test]
fn a_live_marker_is_left_alone() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("live");
        saved_project(&rig);
        let other = live(rig.0.path());
        other.write(&sessions()).unwrap();

        let app = new_app();
        assert_eq!(app.project_name, "Untitled Project");
        assert!(app.save.home.is_unsaved());
        assert_eq!(marker_files(), vec![other.path_in(&sessions())]);
    });
}

#[test]
fn a_different_boot_id_is_stale() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("boot");
        saved_project(&rig);
        // This very process, as it was in another boot.
        marker(
            rig.0.path(),
            std::process::id(),
            process::own_start_time(),
            "another boot",
            Stage::Open,
        )
        .write(&sessions())
        .unwrap();

        let app = new_app();
        assert_eq!(app.save.home.saved(), Some(rig.0.path()));
    });
}

#[test]
fn a_reopening_marker_starts_blank_with_a_line() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("loop");
        saved_project(&rig);
        dead(rig.0.path(), Stage::Reopening)
            .write(&sessions())
            .unwrap();

        let app = new_app();
        assert!(app.save.home.is_unsaved());
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("stopped while reopening"), "{status}");
        assert!(status.contains("File > Open Recent"));
        assert!(marker_files().is_empty());
    });
}

#[test]
fn a_second_open_of_a_live_folder_is_refused() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("refuse");
        saved_project(&rig);
        live(rig.0.path()).write(&sessions()).unwrap();

        let mut app = new_app();
        assert!(app.open_project(rig.0.to_path_buf()).is_err());
        app.request_open_project(rig.0.to_path_buf());
        app.run_busy_jobs(&egui::Context::default());
        let status = app.status.text().unwrap().to_string();
        assert!(
            status.ends_with("is open in another Slimphonic window"),
            "{status}"
        );
        assert!(app.save.home.is_unsaved(), "the blank session stays");
    });
}

#[test]
fn the_marker_appears_with_the_lazy_unsaved_folder() {
    crate::settings::with_temp_config_home(|| {
        let _rig = Rig::new("lazy");
        let mut app = new_app();
        assert!(marker_files().is_empty(), "no folder yet, no marker");

        app.save_project(SaveTier::Full).expect("autosave write");
        let found = session_marker::read_all(&sessions());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].2.project_dir, app.save.home.dir());
        assert!(found[0].2.is_live());
        let _ = std::fs::remove_dir_all(app.save.home.dir());
    });
}

#[test]
fn a_clean_quit_removes_the_marker() {
    crate::settings::with_temp_config_home(|| {
        let _rig = Rig::new("quit");
        let mut app = new_app();
        app.save_project(SaveTier::Full).expect("autosave write");
        assert_eq!(marker_files().len(), 1);

        app.quit_now(&egui::Context::default());
        assert!(marker_files().is_empty());
        let _ = std::fs::remove_dir_all(app.save.home.dir());
    });
}

/// A project with one Recording track and a marker of a dead process naming a take for it: in
/// the machine folder, or (`held_by_the_model`) already moved into `samples/` and placed.
/// Returns the track's id and the project folder.
fn crashed_with_a_take(rig: &Rig, held_by_the_model: bool) -> (u64, PathBuf) {
    let held = std::cell::Cell::new(None);
    let named = |project: &Path| project.join("samples").join("take-00000000.wav");
    crashed_with_entry(
        rig,
        |app, idx, project| {
            if held_by_the_model {
                std::fs::create_dir_all(project.join("samples")).unwrap();
                write_wav(&named(project), 44100);
                app.create_sample_instance(idx, &named(project), 3.0);
                held.set(Some(app.tracks[idx].sample_instances[0].id));
            }
        },
        |track_id, machine, project| {
            let wav = machine.join("take.wav");
            if held_by_the_model {
                let mut entry = take_entry(track_id, wav, Some(named(project)));
                entry.instance_id = held.get();
                return entry;
            }
            write_wav(&wav, 44100);
            take_entry(track_id, wav, None)
        },
    )
}

#[test]
fn recovery_places_a_take_the_model_does_not_have() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_placed");
        let (track_id, project) = crashed_with_a_take(&rig, false);
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1);
        assert_eq!(track.sample_instances[0].start_beat, 4.0);
        assert!(app
            .sample_library
            .iter()
            .any(|c| c.path.parent() == Some(project.join("samples").as_path())));
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("recovered take take"), "{status}");
    });
}

#[test]
fn recovery_skips_a_take_the_model_already_holds() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_held");
        let (track_id, _) = crashed_with_a_take(&rig, true);
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1, "no second copy");
        assert_eq!(track.sample_instances[0].start_beat, 3.0);
    });
}

#[test]
fn a_take_interrupted_by_a_crash_is_recovered_from_the_machine_folder() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_machine");
        let mut app = new_app();
        let idx = app.add_track(crate::InstrumentKind::Recording);
        let track_id = app.tracks[idx].id;
        let project = rig.0.join("project");
        app.save_project_as(project.clone(), None).expect("save");
        let takes = crate::project::pieces::machine_folder(&project, app.save.project_id)
            .expect("a state folder")
            .join("takes");
        std::fs::create_dir_all(&takes).unwrap();
        let wav = takes.join("Take 1.wav");
        crate::app_samples::sample_clip_instance_tests::write_test_wav(&wav, 44100, 44100);
        app.remove_session_marker();
        let mut crashed = dead(&project, Stage::Open);
        crashed.takes.push(crate::app_state::TakeEntry {
            path: wav.clone(),
            final_path: None,
            instance_id: None,
            track_id,
            start_beat: 4.0,
            sample_rate: 44100,
            trim_frames: 0,
        });
        crashed.write(&sessions()).unwrap();

        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1);
        let placed = &app.sample_library[0].path;
        assert_eq!(placed.parent(), Some(project.join("samples").as_path()));
        assert!(placed.is_file() && !wav.exists(), "moved, not copied");
        let name = placed.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("Take 1-") && name.ends_with(".wav"),
            "{name}"
        );
    });
}

/// A saved project with a Recording track and a crashed session's marker naming `entry`'s take
/// (given the track id, the machine `takes/` folder and the project folder); `prepare` runs
/// before the second save. Returns the track's id and the project folder.
fn crashed_with_entry(
    rig: &Rig,
    prepare: impl FnOnce(&mut SlimphonicApp, usize, &Path),
    entry: impl FnOnce(u64, &Path, &Path) -> crate::app_state::TakeEntry,
) -> (u64, PathBuf) {
    let mut app = new_app();
    let idx = app.add_track(crate::InstrumentKind::Recording);
    let track_id = app.tracks[idx].id;
    let project = rig.0.join("project");
    app.save_project_as(project.clone(), None).expect("save");
    prepare(&mut app, idx, &project);
    app.save_project(SaveTier::Manual).expect("second save");
    let machine = crate::project::pieces::machine_folder(&project, app.save.project_id)
        .expect("a state folder")
        .join("takes");
    std::fs::create_dir_all(&machine).unwrap();
    app.remove_session_marker();
    let mut crashed = dead(&project, Stage::Open);
    crashed.takes.push(entry(track_id, &machine, &project));
    crashed.write(&sessions()).unwrap();
    (track_id, project)
}

fn take_entry(
    track_id: u64,
    path: PathBuf,
    final_path: Option<PathBuf>,
) -> crate::app_state::TakeEntry {
    crate::app_state::TakeEntry {
        path,
        final_path,
        instance_id: None,
        track_id,
        start_beat: 4.0,
        sample_rate: 44100,
        trim_frames: 0,
    }
}

fn write_wav(path: &Path, frames: u32) {
    crate::app_samples::sample_clip_instance_tests::write_test_wav(path, 44100, frames);
}

#[test]
fn recovery_never_places_an_older_take_of_the_same_name() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_older");
        let older = rig
            .0
            .join("project")
            .join("samples")
            .join("Take 1-0badc0de.wav");
        let (track_id, project) = crashed_with_entry(
            &rig,
            |_, _, project| {
                // An older recording of the same name, other audio, already in the song.
                std::fs::create_dir_all(project.join("samples")).unwrap();
                write_wav(&project.join("samples").join("Take 1-0badc0de.wav"), 22050);
            },
            |track_id, machine, project| {
                let wav = machine.join("Take 1.wav");
                write_wav(&wav, 44100);
                // The crash came after the marker named the final path, before the move.
                let planned =
                    crate::project::sample_path_for(&project.join("samples"), "Take 1", &wav);
                take_entry(track_id, wav, Some(planned))
            },
        );
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1);
        let clip = app
            .sample_library
            .iter()
            .find(|c| c.id == track.sample_instances[0].sample_id)
            .unwrap();
        assert_ne!(clip.path, older, "not the older take");
        assert_eq!(clip.path.parent(), Some(project.join("samples").as_path()));
        assert!(older.is_file(), "the older take is left alone");
        assert!(!app.sample_library.iter().any(|c| c.path == older));
    });
}

#[test]
fn a_take_equal_to_an_existing_file_is_recovered_as_a_placement() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_equal");
        let (track_id, project) = crashed_with_entry(
            &rig,
            |app, idx, project| {
                // An earlier take of the same audio is placed at beat 3.
                let samples = project.join("samples");
                std::fs::create_dir_all(&samples).unwrap();
                let probe = samples.join("probe.wav");
                write_wav(&probe, 44100);
                let named = crate::project::sample_path_for(&samples, "Take 1", &probe);
                std::fs::rename(&probe, &named).unwrap();
                app.create_sample_instance(idx, &named, 3.0);
            },
            |track_id, machine, _| {
                let wav = machine.join("Take 2.wav");
                write_wav(&wav, 44100);
                take_entry(track_id, wav, None)
            },
        );
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        let mut starts: Vec<f32> = track
            .sample_instances
            .iter()
            .map(|i| i.placement.start_beat)
            .collect();
        starts.sort_by(f32::total_cmp);
        assert_eq!(starts, vec![3.0, 4.0], "both takes are placed");
        assert_eq!(app.sample_library.len(), 1, "one file, one library clip");
        assert_eq!(
            std::fs::read_dir(project.join("samples")).unwrap().count(),
            1
        );
    });
}

#[test]
fn recovery_deletes_the_file_of_an_empty_take() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_empty");
        let wav = std::cell::RefCell::new(PathBuf::new());
        let (track_id, _) = crashed_with_entry(
            &rig,
            |_, _, _| {},
            |track_id, machine, _| {
                let path = machine.join("Take 1.wav");
                write_wav(&path, 0);
                *wav.borrow_mut() = path.clone();
                take_entry(track_id, path, None)
            },
        );
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert!(track.sample_instances.is_empty());
        assert!(!wav.borrow().exists());
    });
}

#[test]
fn a_marker_naming_a_file_outside_the_takes_folder_is_refused_and_the_file_stays() {
    use std::os::unix::fs::symlink;
    // Each case names where the entry's path points, from the machine `takes/` folder.
    type Make = fn(&Rig, &Path) -> PathBuf;
    let cases: [(&str, Make); 4] = [
        ("elsewhere", |rig, _| rig.0.join("victim.wav")),
        ("dotdot", |rig, takes| {
            let sneaky = takes.join("..").join("victim.wav");
            std::fs::copy(rig.0.join("victim.wav"), takes.join("../victim.wav")).unwrap();
            sneaky
        }),
        ("symlink", |rig, takes| {
            let link = takes.join("Take 1.wav");
            symlink(rig.0.join("victim.wav"), &link).unwrap();
            link
        }),
        ("subfolder", |rig, takes| {
            let sub = takes.join("sub");
            std::fs::create_dir_all(&sub).unwrap();
            let file = sub.join("Take 1.wav");
            std::fs::copy(rig.0.join("victim.wav"), &file).unwrap();
            file
        }),
    ];
    for (name, make) in cases {
        crate::settings::with_temp_config_home(|| {
            let rig = Rig::new(&format!("take_outside_{name}"));
            let victim = rig.0.join("victim.wav");
            write_wav(&victim, 44100);
            let named = std::cell::RefCell::new(PathBuf::new());
            let (track_id, _) = crashed_with_entry(
                &rig,
                |_, _, _| {},
                |track_id, machine, _| {
                    *named.borrow_mut() = make(&rig, machine);
                    take_entry(track_id, named.borrow().clone(), None)
                },
            );
            let app = new_app();
            let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
            assert!(track.sample_instances.is_empty(), "{name}");
            assert!(victim.is_file(), "{name}: neither moved nor deleted");
            assert!(named.borrow().exists(), "{name}: the named file stays");
            let status = app.status.text().unwrap().to_string();
            assert!(status.contains("left alone"), "{name}: {status}");
            assert!(
                app.save.marker.takes.is_empty(),
                "{name}: a refused path is dropped"
            );
        });
    }
}

#[test]
fn a_marker_final_path_outside_samples_is_refused() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("final_outside");
        let victim = rig.0.join("victim.wav");
        write_wav(&victim, 44100);
        let machine_take = std::cell::RefCell::new(PathBuf::new());
        let (track_id, _) = crashed_with_entry(
            &rig,
            |_, _, _| {},
            |track_id, machine, _| {
                let wav = machine.join("Take 1.wav");
                write_wav(&wav, 44100);
                *machine_take.borrow_mut() = wav.clone();
                take_entry(track_id, wav, Some(victim.clone()))
            },
        );
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert!(track.sample_instances.is_empty());
        assert!(victim.is_file() && machine_take.borrow().is_file());
    });
}

/// A float take the take writer left: `frames` mono frames of audio, then the header put back
/// to claim `claimed` frames, as a crash between two header flushes leaves it.
fn write_cut_off_take(path: &Path, frames: usize, claimed: u64) {
    let mut file = wav_writer::WavFile::create(path, 1, 44100).unwrap();
    file.append_samples(&vec![0.25; frames], &mut Vec::new())
        .unwrap();
    file.finalize();
    let mut bytes = std::fs::read(path).unwrap();
    bytes[..44].copy_from_slice(&wav_writer::header_bytes(1, 44100, claimed * 4));
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn a_take_cut_off_by_a_crash_is_recovered_at_its_full_length() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_full_length");
        let (track_id, _) = crashed_with_entry(
            &rig,
            |_, _, _| {},
            |track_id, machine, _| {
                let path = machine.join("Take 1.wav");
                write_cut_off_take(&path, 3 * 44100, 44100);
                take_entry(track_id, path, None)
            },
        );
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1);
        let clip = app
            .sample_library
            .iter()
            .find(|c| c.id == track.sample_instances[0].sample_id)
            .unwrap();
        let frames = crate::audio::AudioFileDecoder::open(&clip.path)
            .unwrap()
            .frame_count();
        assert_eq!(frames, Some(3 * 44100));
    });
}

#[test]
fn a_take_already_in_samples_is_never_repaired() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_in_samples");
        let finished = std::cell::RefCell::new(PathBuf::new());
        crashed_with_entry(
            &rig,
            |_, _, _| {},
            |track_id, machine, project| {
                // The take's move happened: only the song's samples/ holds it, and its header
                // claims less than the audio behind it (the marker is untrusted).
                let samples = project.join("samples");
                std::fs::create_dir_all(&samples).unwrap();
                let moved = samples.join("take-00000000.wav");
                write_cut_off_take(&moved, 3 * 44100, 44100);
                *finished.borrow_mut() = moved.clone();
                take_entry(track_id, machine.join("Take 1.wav"), Some(moved))
            },
        );
        let moved = finished.into_inner();
        let before = std::fs::read(&moved).unwrap();
        let _ = new_app();
        assert_eq!(
            std::fs::read(&moved).unwrap(),
            before,
            "its bytes are as they were"
        );
    });
}

#[test]
fn a_take_with_no_frames_is_still_treated_as_empty() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_no_frames");
        let wav = std::cell::RefCell::new(PathBuf::new());
        let (track_id, _) = crashed_with_entry(
            &rig,
            |_, _, _| {},
            |track_id, machine, _| {
                let path = machine.join("Take 1.wav");
                write_cut_off_take(&path, 0, 0);
                *wav.borrow_mut() = path.clone();
                take_entry(track_id, path, None)
            },
        );
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert!(track.sample_instances.is_empty());
        assert!(!wav.borrow().exists());
    });
}

#[test]
fn a_take_that_crashed_before_its_header_was_updated_is_not_deleted() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_header");
        let wav = std::cell::RefCell::new(PathBuf::new());
        crashed_with_entry(
            &rig,
            |_, _, _| {},
            |track_id, machine, _| {
                // The header says no audio; the audio is behind it.
                let path = machine.join("Take 1.wav");
                write_wav(&path, 0);
                let mut bytes = std::fs::read(&path).unwrap();
                bytes.resize(bytes.len() + 4096, 0);
                std::fs::write(&path, bytes).unwrap();
                *wav.borrow_mut() = path.clone();
                take_entry(track_id, path, None)
            },
        );
        let app = new_app();
        let kept = wav.borrow().is_file();
        let placed = app
            .sample_library
            .iter()
            .any(|c| c.path.parent().is_some_and(|p| p.ends_with("samples")));
        assert!(kept || placed, "the audio is still somewhere");
    });
}

#[test]
fn a_recovered_take_whose_move_fails_is_placed_from_the_machine_folder() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("recover_move_fails");
        let (track_id, project) = crashed_with_entry(
            &rig,
            |_, _, _| {},
            |track_id, machine, _| {
                let wav = machine.join("Take 1.wav");
                write_wav(&wav, 44100);
                take_entry(track_id, wav, None)
            },
        );
        // A file where `samples/` should be: the move cannot create its folder.
        std::fs::remove_dir_all(project.join("samples")).ok();
        std::fs::write(project.join("samples"), b"in the way").unwrap();
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1, "placed all the same");
        let path = &app.sample_library[0].path;
        assert!(crate::project::pieces::is_machine_take(path) && path.is_file());
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("recovered take"), "{status}");
    });
}

#[test]
fn a_take_whose_header_says_no_audio_is_left_alone_and_named_on_the_status_line() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_left_alone");
        let wav = std::cell::RefCell::new(PathBuf::new());
        crashed_with_entry(
            &rig,
            |_, _, _| {},
            |track_id, machine, _| {
                let path = machine.join("Take 1.wav");
                write_wav(&path, 0);
                let mut bytes = std::fs::read(&path).unwrap();
                bytes.resize(bytes.len() + 4096, 0);
                std::fs::write(&path, bytes).unwrap();
                *wav.borrow_mut() = path.clone();
                take_entry(track_id, path, None)
            },
        );
        let app = new_app();
        assert!(wav.borrow().is_file());
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("its header says no audio"), "{status}");
    });
}

#[test]
fn a_second_crash_during_recovery_still_recovers_the_take_once() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_second_crash");
        let bytes = std::cell::RefCell::new(Vec::new());
        let (track_id, project) = crashed_with_entry(
            &rig,
            |_, _, _| {},
            |track_id, machine, _| {
                let wav = machine.join("Take 1.wav");
                write_wav(&wav, 44100);
                *bytes.borrow_mut() = std::fs::read(&wav).unwrap();
                take_entry(track_id, wav, None)
            },
        );
        let first = new_app();
        // The recovery named the final path before it moved the file.
        let entry = first.save.marker.takes[0].entry.clone();
        assert!(entry.final_path.as_ref().is_some_and(|f| f.is_file()));
        assert!(!entry.path.exists());
        drop(first);
        // The crash came before the first frame saved anything: the marker as the first
        // recovery left it, the file already in samples/.
        let _ = std::fs::remove_dir_all(sessions());
        let mut crashed = dead(&project, Stage::Open);
        crashed.takes.push(entry);
        crashed.write(&sessions()).unwrap();
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1, "exactly one clip");
        let clip = app
            .sample_library
            .iter()
            .find(|c| c.id == track.sample_instances[0].sample_id)
            .unwrap();
        assert_eq!(std::fs::read(&clip.path).unwrap(), *bytes.borrow());
        assert_eq!(
            std::fs::read_dir(project.join("samples")).unwrap().count(),
            1
        );
    });
}

/// A package in `rig` saved by an app that has since gone, its working folder left as a crash
/// leaves it; returns the package and the working folder.
fn crashed_package(rig: &Rig) -> (PathBuf, PathBuf) {
    let mut app = new_app();
    app.add_track(crate::InstrumentKind::Sample);
    let package = rig.0.join("Song.slimphonic");
    app.save_project_as_package(package.clone(), None)
        .expect("first save");
    let working = app.save.home.dir().to_path_buf();
    app.remove_session_marker();
    (package, working)
}

#[test]
fn crash_recovery_lands_in_the_package_home() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("recover_package");
        let (package, working) = crashed_package(&rig);
        let mut old = dead(&working, Stage::Open);
        old.package = Some(package.clone());
        old.write(&sessions()).unwrap();

        let app = new_app();
        assert_eq!(
            app.save.home,
            crate::app_state::ProjectHome::Package {
                package: package.clone(),
                working
            },
            "never Saved(working)"
        );
        let status = app.status.text().unwrap().to_string();
        assert!(status.starts_with("Recovered Song"), "{status}");
        assert!(app.differs_from_saved(), "the package is behind a recovery");
        assert_eq!(app.tracks.len(), 1);
    });
}

#[test]
fn a_package_open_in_another_window_is_refused() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("refuse_package");
        let (package, working) = crashed_package(&rig);
        live(&working).write(&sessions()).unwrap();
        let before = test_tmp::snapshot(rig.0.path());

        let mut app = new_app();
        let refused = app.open_path(package.clone()).unwrap_err();
        assert!(refused.contains("already open"), "{refused}");
        assert_eq!(test_tmp::snapshot(rig.0.path()), before, "nothing unpacked");
        // The same through the user's click.
        app.request_open_project(package);
        app.run_busy_jobs(&egui::Context::default());
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("already open"), "{status}");
        assert!(app.save.home.is_unsaved(), "the blank session stays");
    });
}

/// A saved song in `rig` and a finished-looking take its machine `takes/` holds that no clip
/// names, as a lost marker leaves it. Returns the song folder and the take.
fn song_with_a_loose_take(rig: &Rig) -> (PathBuf, PathBuf) {
    let mut app = new_app();
    app.save_project_as(rig.0.to_path_buf(), None)
        .expect("first save");
    let takes = crate::project::pieces::machine_folder(rig.0.path(), app.save.project_id)
        .expect("a state folder")
        .join("takes");
    std::fs::create_dir_all(&takes).unwrap();
    let wav = takes.join("Loose take.wav");
    write_wav(&wav, 44100);
    app.remove_session_marker();
    (rig.0.to_path_buf(), wav)
}

/// Every placement of every track, as (track name, start beat).
fn placements(app: &SlimphonicApp) -> Vec<(String, f32)> {
    app.tracks
        .iter()
        .flat_map(|t| {
            let name = t.name.clone();
            t.sample_instances
                .iter()
                .map(move |i| (name.clone(), i.placement.start_beat))
        })
        .collect()
}

#[test]
fn opening_a_song_adopts_a_take_no_clip_names_onto_a_new_recording_track() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("adopt_open");
        let (project, wav) = song_with_a_loose_take(&rig);
        let mut app = new_app();
        app.open_project(project.clone()).expect("open");
        assert_eq!(placements(&app), vec![("Loose take".to_string(), 0.0)]);
        let track = app.tracks.last().unwrap();
        assert_eq!(track.kind, crate::TrackKind::Recording);
        let clip = &app.sample_library[0];
        assert_eq!(clip.path.parent(), Some(project.join("samples").as_path()));
        assert!(clip.path.is_file() && !wav.exists(), "moved into the song");
        let status = app.status.text().unwrap().to_string();
        assert!(
            status.starts_with("Recovered 1 recording(s) that were not placed: Loose take"),
            "{status}"
        );
        assert!(app.has_unsaved_work(), "the user saves to keep it");
        assert!(app.undo.undo_stack.is_empty(), "no undo step");
    });
}

#[test]
fn a_take_with_a_marker_entry_lands_on_its_track_at_its_beat() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("adopt_marker_entry");
        let (track_id, _) = crashed_with_entry(
            &rig,
            |_, _, _| {},
            |track_id, machine, _| {
                // Another take sits beside it that the marker does not list.
                write_wav(&machine.join("Unlisted.wav"), 44100);
                let wav = machine.join("Take 1.wav");
                write_wav(&wav, 44100);
                take_entry(track_id, wav, None)
            },
        );
        let app = new_app();
        let on_track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(on_track.sample_instances.len(), 1);
        assert_eq!(on_track.sample_instances[0].placement.start_beat, 4.0);
        let mut all = placements(&app);
        all.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], ("Unlisted".to_string(), 0.0));
    });
}

#[test]
fn a_take_a_clip_already_names_is_not_adopted_twice() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("adopt_twice");
        let (project, wav) = song_with_a_loose_take(&rig);
        let mut app = new_app();
        app.open_project(project).expect("open");
        assert_eq!(placements(&app).len(), 1);
        // Again, and with the same audio back in `takes/`: the song already holds it.
        assert_eq!(app.adopt_loose_takes(Vec::new()).0.len(), 0);
        // A clip naming a file still in `takes/` (a failed move) keeps it there, placed once.
        write_wav(&wav, 44100);
        let idx = app.add_track(crate::InstrumentKind::Sample);
        app.create_sample_instance(idx, &wav, 2.0);
        let before = placements(&app).len();
        assert_eq!(app.adopt_loose_takes(Vec::new()).0.len(), 0);
        assert_eq!(placements(&app).len(), before);
        assert!(wav.is_file());
    });
}

#[test]
fn a_take_being_written_is_not_adopted() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("adopt_writing");
        let (project, wav) = song_with_a_loose_take(&rig);
        let mut app = new_app();
        app.open_project(project).expect("open");
        // Back in `takes/` as a running take's file: the marker lists it, not yet placed.
        write_wav(&wav, 44100);
        let mut entry = take_entry(1, wav.clone(), None);
        entry.sample_rate = 44100;
        app.track_take_in_marker(entry);
        let before = placements(&app).len();
        assert_eq!(app.adopt_loose_takes(Vec::new()).0.len(), 0);
        assert_eq!(placements(&app).len(), before);
        assert!(wav.is_file());
    });
}

#[test]
fn after_the_reopen_loop_guard_dropped_the_marker_the_take_is_still_adopted() {
    // Each case leaves a crashed session's marker as a start drops it without placing its
    // takes; the take is adopted when the song is opened later.
    type Break = fn(&Path) -> Box<dyn FnOnce()>;
    let cases: [(&str, Break); 4] = [
        ("loop guard", |project| {
            dead(project, Stage::Reopening).write(&sessions()).unwrap();
            Box::new(|| {})
        }),
        ("older marker", |project| {
            let mut older = marker(project, u32::MAX - 2, 1, &os::boot_id(), Stage::Open);
            older.takes.clear();
            older.write(&sessions()).unwrap();
            let file = std::fs::File::options()
                .write(true)
                .open(older.path_in(&sessions()))
                .unwrap();
            file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
                .unwrap();
            // The newest names a folder with no song: it is dropped too.
            dead(&project.join("gone"), Stage::Open)
                .write(&sessions())
                .unwrap();
            Box::new(|| {})
        }),
        ("no project at the time", |project| {
            let song = project.join("song.json");
            let hidden = project.join("song.json.away");
            std::fs::rename(&song, &hidden).unwrap();
            dead(project, Stage::Open).write(&sessions()).unwrap();
            let back = (song, hidden);
            Box::new(move || std::fs::rename(back.1, back.0).unwrap())
        }),
        ("failed reopen", |project| {
            let song = project.join("song.json");
            let good = std::fs::read(&song).unwrap();
            std::fs::write(&song, b"not a song").unwrap();
            dead(project, Stage::Open).write(&sessions()).unwrap();
            Box::new(move || std::fs::write(song, good).unwrap())
        }),
    ];
    for (name, break_it) in cases {
        crate::settings::with_temp_config_home(|| {
            let rig = Rig::new("adopt_after_drop");
            let (project, _) = song_with_a_loose_take(&rig);
            let mend = break_it(&project);
            let mut app = new_app();
            assert!(placements(&app).is_empty(), "{name}: nothing placed yet");
            mend();
            app.open_project(project).expect("open");
            assert_eq!(placements(&app).len(), 1, "{name}");
        });
    }
}
