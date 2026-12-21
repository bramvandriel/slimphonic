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

/// A saved project in `rig`, left by an app that has since gone (its marker removed).
fn saved_project(rig: &Rig) {
    let mut app = SlimphonicApp::for_test();
    app.save_project_as(rig.0.to_path_buf())
        .expect("first save");
    app.remove_session_marker();
}

fn marker(dir: &Path, pid: u32, start: u64, boot: &str, stage: Stage) -> SessionMarker {
    SessionMarker {
        project_dir: dir.to_path_buf(),
        package: None,
        pid,
        nonce: pid.into(),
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

        let mut app = SlimphonicApp::for_test();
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
            vec![session_marker::file_for(
                &sessions(),
                session_marker::own_nonce()
            )]
        );
        let own = session_marker::read_all(&sessions()).remove(0).2;
        assert_eq!(own.stage, Stage::Open);
        assert_eq!(own.project_dir, rig.0.path());
    });
}

#[test]
fn crash_recovery_of_a_package_song_opens_the_package_and_the_next_save_repacks_it() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("package");
        let package = rig.0.join("Song.SLIMPHONIC");
        let mut app = SlimphonicApp::for_test();
        app.save_project_as_package(package.clone(), None)
            .expect("package");
        let tracks = app.tracks.len();
        app.add_track(crate::InstrumentKind::Bus);
        app.save_project(SaveTier::Full).expect("an autosave");
        let working = app.save.home.dir().to_path_buf();
        app.remove_session_marker();
        drop(app);
        let packed = std::fs::read(&package).unwrap();
        let mut crashed = dead(&working, Stage::Open);
        crashed.package = Some(package.clone());
        crashed.write(&sessions()).unwrap();

        let mut app = SlimphonicApp::for_test();
        assert_eq!(app.save.home.package(), Some(package.as_path()));
        assert_eq!(
            app.tracks.len(),
            tracks + 1,
            "the working folder's autosave"
        );
        app.save_project(SaveTier::Manual).expect("save");
        assert_ne!(std::fs::read(&package).unwrap(), packed, "packed again");
    });
}

#[test]
fn crash_recovery_of_a_package_song_still_opens_the_working_folder_when_the_package_was_renamed() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("package_renamed");
        let package = rig.0.join("Song.SLIMPHONIC");
        let mut app = SlimphonicApp::for_test();
        app.save_project_as_package(package.clone(), None)
            .expect("package");
        let tracks = app.tracks.len();
        app.add_track(crate::InstrumentKind::Bus);
        app.save_project(SaveTier::Full).expect("an autosave");
        let working = app.save.home.dir().to_path_buf();
        app.remove_session_marker();
        drop(app);
        std::fs::rename(&package, rig.0.join("Renamed.SLIMPHONIC")).unwrap();
        let mut crashed = dead(&working, Stage::Open);
        crashed.package = Some(package);
        crashed.write(&sessions()).unwrap();

        let app = SlimphonicApp::for_test();
        assert_eq!(
            app.tracks.len(),
            tracks + 1,
            "the working folder's autosave"
        );
    });
}

#[test]
fn a_live_marker_is_left_alone() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("live");
        saved_project(&rig);
        let other = live(rig.0.path());
        other.write(&sessions()).unwrap();

        let app = SlimphonicApp::for_test();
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

        let app = SlimphonicApp::for_test();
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

        let app = SlimphonicApp::for_test();
        assert!(app.save.home.is_unsaved());
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("stopped while reopening"), "{status}");
        assert!(status.contains("File > Open Recent"));
        assert!(marker_files().is_empty());
    });
}

#[test]
fn the_marker_appears_with_the_lazy_unsaved_folder() {
    crate::settings::with_temp_config_home(|| {
        let _rig = Rig::new("lazy");
        let mut app = SlimphonicApp::for_test();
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
        let mut app = SlimphonicApp::for_test();
        app.save_project(SaveTier::Full).expect("autosave write");
        assert_eq!(marker_files().len(), 1);

        app.quit_now(&egui::Context::default());
        assert!(marker_files().is_empty());
        let _ = std::fs::remove_dir_all(app.save.home.dir());
    });
}

/// A project with one Recording track and a marker of a dead process naming a take for it, in
/// the machine folder. Returns the track's id and the project folder.
fn crashed_with_a_take(rig: &Rig) -> (u64, PathBuf) {
    crashed_with_entry(
        rig,
        |_, _, _| {},
        |track_id, machine, _| {
            let wav = machine.join("take.wav");
            write_wav(&wav, 44100);
            take_entry(track_id, wav)
        },
    )
}

#[test]
fn recovery_skips_a_take_a_clip_of_the_project_already_names() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_held");
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(crate::InstrumentKind::Recording);
        let track_id = app.tracks[idx].id;
        let project = rig.0.join("project");
        app.save_project_as(project.clone()).expect("save");
        let takes = crate::project::pieces::machine_folder(&project, app.save.project_id)
            .expect("a state folder")
            .join("takes");
        std::fs::create_dir_all(&takes).unwrap();
        let wav = takes.join("take.wav");
        write_wav(&wav, 44100);
        app.create_sample_instance(idx, &wav, 3.0);
        // An autosave wrote the clip before the crash, and the marker still lists the take.
        app.save_project(SaveTier::Full).expect("autosave");
        app.remove_session_marker();
        let mut crashed = dead(&project, Stage::Open);
        crashed.takes.push(take_entry(track_id, wav));
        crashed.write(&sessions()).unwrap();

        let app = SlimphonicApp::for_test();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1, "no second copy");
        assert_eq!(track.sample_instances[0].start_beat, 3.0);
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
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(crate::InstrumentKind::Recording);
    let track_id = app.tracks[idx].id;
    let project = rig.0.join("project");
    app.save_project_as(project.clone()).expect("save");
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

fn take_entry(track_id: u64, path: PathBuf) -> crate::app_state::TakeEntry {
    crate::app_state::TakeEntry {
        path,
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
                take_entry(track_id, path)
            },
        );
        let app = SlimphonicApp::for_test();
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
                    take_entry(track_id, named.borrow().clone())
                },
            );
            let app = SlimphonicApp::for_test();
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
                take_entry(track_id, path)
            },
        );
        let app = SlimphonicApp::for_test();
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
                take_entry(track_id, path)
            },
        );
        let app = SlimphonicApp::for_test();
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
                take_entry(track_id, path)
            },
        );
        let app = SlimphonicApp::for_test();
        let kept = wav.borrow().is_file();
        let placed = app
            .sample_library
            .iter()
            .any(|c| c.path.parent().is_some_and(|p| p.ends_with("samples")));
        assert!(kept || placed, "the audio is still somewhere");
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
                take_entry(track_id, path)
            },
        );
        let app = SlimphonicApp::for_test();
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
                take_entry(track_id, wav)
            },
        );
        let first = SlimphonicApp::for_test();
        // The recovery leaves the file where it lies.
        let entry = first.save.marker.takes[0].clone();
        assert!(entry.path.is_file());
        drop(first);
        // The crash came before the first frame saved anything: the marker as the first
        // recovery left it.
        let _ = std::fs::remove_dir_all(sessions());
        let mut crashed = dead(&project, Stage::Open);
        crashed.takes.push(entry);
        crashed.write(&sessions()).unwrap();
        let app = SlimphonicApp::for_test();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1, "exactly one clip");
        let clip = app
            .sample_library
            .iter()
            .find(|c| c.id == track.sample_instances[0].sample_id)
            .unwrap();
        assert_eq!(std::fs::read(&clip.path).unwrap(), *bytes.borrow());
        assert_eq!(app.sample_library.len(), 1);
    });
}

/// A package in `rig` saved by an app that has since gone, its working folder left as a crash
/// leaves it; returns the package and the working folder.
fn crashed_package(rig: &Rig) -> (PathBuf, PathBuf) {
    let mut app = SlimphonicApp::for_test();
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

        let app = SlimphonicApp::for_test();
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

        let mut app = SlimphonicApp::for_test();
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

#[test]
fn two_apps_of_one_process_are_other_windows_to_each_other() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("two_apps");
        let mut first = SlimphonicApp::for_test();
        first.save_project_as(rig.0.to_path_buf()).expect("save");
        let mut second = SlimphonicApp::for_test();
        second.save.marker.nonce = crate::app_state::random_id();
        assert!(second.open_in_another_window(rig.0.path()));
        assert!(
            !first.open_in_another_window(rig.0.path()),
            "its own marker is its own"
        );
    });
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
fn a_crashed_sessions_take_is_recovered_at_its_track_and_beat_when_the_song_opens() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("recover_at_open");
        let (track_id, project) = crashed_with_a_take(&rig);
        let mut app = SlimphonicApp::for_test();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(placements(&app), vec![(track.name.clone(), 4.0)]);
        let wav = app.sample_library[0].path.clone();
        let takes = crate::project::pieces::machine_folder_or_temp(&project, app.save.project_id)
            .join("takes");
        assert_eq!(wav.parent(), Some(takes.as_path()));
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("recovered 1 recording(s)"), "{status}");
        // The crashed session's marker stands until the first frame; then this session's lists it.
        assert!(marker_files().len() == 1 && marker_files()[0].exists());
        app.session_marker_frame();
        let markers = session_marker::read_all(&sessions());
        assert_eq!(markers.len(), 1, "the crashed session's marker is gone");
        assert_eq!(markers[0].2.pid, std::process::id());
        assert_eq!(markers[0].2.takes[0].path, wav);
    });
}

#[test]
fn a_recovered_take_is_written_by_the_first_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("recovered_written");
        let (track_id, project) = crashed_with_a_take(&rig);
        let mut app = SlimphonicApp::for_test();
        // The first frame forgets the crashed session's marker; a reopen then recovers nothing.
        app.session_marker_frame();
        app.save_project(SaveTier::Full).expect("first save");
        app.remove_session_marker();
        let mut again = SlimphonicApp::for_test();
        again.open_project(project).expect("open");
        let track = again.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1, "the Lane was written");
    });
}

#[test]
fn a_take_waits_and_is_recovered_by_the_next_open_by_hand() {
    // Each case leaves a crashed session's marker as a start does not reopen its song.
    type Break = fn(&Path, SessionMarker) -> Box<dyn FnOnce()>;
    let cases: [(&str, Break); 3] = [
        ("loop guard", |_, mut crashed| {
            crashed.stage = Stage::Reopening;
            crashed.write(&sessions()).unwrap();
            Box::new(|| {})
        }),
        ("older marker", |project, crashed| {
            let file = std::fs::File::options()
                .write(true)
                .open(crashed.path_in(&sessions()))
                .unwrap();
            file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
                .unwrap();
            // A newer marker names a folder with no song.
            let gone = project.join("gone");
            marker(&gone, u32::MAX - 2, 1, &os::boot_id(), Stage::Open)
                .write(&sessions())
                .unwrap();
            Box::new(|| {})
        }),
        ("failed reopen", |project, _| {
            let song = project.join("song.json");
            let good = std::fs::read(&song).unwrap();
            std::fs::write(&song, b"not a song").unwrap();
            Box::new(move || std::fs::write(song, good).unwrap())
        }),
    ];
    for (name, break_it) in cases {
        crate::settings::with_temp_config_home(|| {
            let rig = Rig::new("waits");
            let (track_id, project) = crashed_with_a_take(&rig);
            let crashed = session_marker::read_all(&sessions()).remove(0).2;
            let mend = break_it(&project, crashed.clone());
            let mut app = SlimphonicApp::for_test();
            assert!(placements(&app).is_empty(), "{name}: nothing placed yet");
            let waiting = session_marker::read_all(&sessions());
            let waiting = waiting.iter().find(|(_, _, m)| m.pid == crashed.pid);
            let waiting = &waiting.expect("the marker stays").2;
            assert_eq!(
                (waiting.stage, waiting.takes.len()),
                (Stage::Waiting, 1),
                "{name}"
            );
            mend();
            app.open_project(project).expect("open");
            let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
            assert_eq!(track.sample_instances.len(), 1, "{name}");
            app.session_marker_frame();
            assert_eq!(marker_files().len(), 1, "{name}: only this session's");
        });
    }
}

#[test]
fn a_waiting_marker_never_reopens_a_song_says_nothing_at_start_and_expires_after_30_days() {
    // (days since it was written, it is still there)
    for (days, kept) in [(5, true), (31, false)] {
        crate::settings::with_temp_config_home(|| {
            let rig = Rig::new("waiting_quiet");
            saved_project(&rig);
            let mut waiting = dead(rig.0.path(), Stage::Waiting);
            waiting.takes.push(take_entry(1, rig.0.join("take.wav")));
            waiting.write(&sessions()).unwrap();
            let file = std::fs::File::open(waiting.path_in(&sessions())).unwrap();
            let written =
                std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
            file.set_modified(written).unwrap();
            let app = SlimphonicApp::for_test();
            assert!(app.save.home.is_unsaved());
            assert!(app.status.text().is_none());
            let there = marker_files() == vec![waiting.path_in(&sessions())];
            assert_eq!(there, kept, "{days} days");
        });
    }
}

#[test]
fn a_new_session_with_the_pid_of_a_crashed_one_keeps_its_waiting_marker() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("same_pid");
        let mut crashed = marker(
            rig.0.path(),
            std::process::id(),
            1,
            &os::boot_id(),
            Stage::Waiting,
        );
        crashed.nonce = 5;
        crashed.takes.push(take_entry(1, rig.0.join("take.wav")));
        crashed.write(&sessions()).unwrap();
        let mut app = SlimphonicApp::for_test();
        app.save_project(SaveTier::Full).expect("autosave write");
        assert_eq!(marker_files().len(), 2);
        let kept = session_marker::read_all(&sessions());
        let kept = kept.iter().find(|(_, _, m)| m.nonce == 5);
        assert_eq!(kept.expect("the crashed marker").2.takes.len(), 1);
        let _ = std::fs::remove_dir_all(app.save.home.dir());
    });
}

#[test]
fn a_normal_open_adopts_nothing_from_the_takes_folder() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("adopt_nothing");
        let mut app = SlimphonicApp::for_test();
        app.save_project_as(rig.0.to_path_buf()).expect("save");
        let takes = crate::project::pieces::machine_folder(rig.0.path(), app.save.project_id)
            .expect("a state folder")
            .join("takes");
        std::fs::create_dir_all(&takes).unwrap();
        write_wav(&takes.join("Loose take.wav"), 44100);
        let mut other = SlimphonicApp::for_test();
        other.open_project(rig.0.to_path_buf()).expect("open");
        assert!(placements(&other).is_empty());
        assert!(takes.join("Loose take.wav").is_file());
    });
}

#[test]
fn a_marker_names_a_song_by_its_folder_or_its_package() {
    let package = Path::new("/songs/A.slimphonic");
    let mut named = dead(
        Path::new("/work/A_20261205.slimphonic-open"),
        Stage::Waiting,
    );
    named.package = Some(package.to_path_buf());
    assert!(named.names(Path::new("/work/A_20261205.slimphonic-open"), None));
    assert!(named.names(Path::new("/work/A_20261206.slimphonic-open"), Some(package)));
    assert!(!named.names(Path::new("/work/B"), Some(Path::new("/songs/B.slimphonic"))));
    assert!(!named.names(Path::new("/work/B"), None));
}

#[test]
fn a_marker_written_before_nonces_is_read_kept_and_has_nonce_zero() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("no_nonce");
        let mut json = serde_json::to_value(dead(rig.0.path(), Stage::Open)).unwrap();
        json.as_object_mut().unwrap().remove("nonce");
        std::fs::create_dir_all(sessions()).unwrap();
        std::fs::write(sessions().join("old.json"), json.to_string()).unwrap();
        let found = session_marker::read_all(&sessions());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].2.nonce, 0);
        assert!(sessions().join("old.json").exists());
    });
}

#[test]
fn a_read_only_open_leaves_a_crashed_sessions_takes_and_marker_for_a_writable_open() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("read_only_waits");
        let (_, project) = crashed_with_a_take(&rig);
        // Another computer has the song open: the start's own reopen of it is read-only.
        let mut stranger = crate::project::presence::Watch::default();
        (stranger.host, stranger.boot_id) = ("far".to_string(), "elsewhere".to_string());
        crate::project::presence::write(&project, 77, 77, &mut stranger).unwrap();
        let mut app = SlimphonicApp::for_test();
        assert!(app.save.read_only.is_some());
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("its unsaved recordings wait"), "{status}");
        app.session_marker_frame();
        assert!(placements(&app).is_empty(), "nothing placed into the song");
        let crashed = |m: &SessionMarker| !m.takes.is_empty() && !m.is_live();
        let waiting = session_marker::read_all(&sessions());
        assert!(
            waiting.iter().any(|(_, _, m)| crashed(m)),
            "the marker stands"
        );
        let own = app.save.marker.nonce;
        assert!(
            waiting.iter().any(|(_, _, m)| m.nonce == own),
            "the read-only window is a session of its own"
        );
        drop(app);
        std::fs::remove_dir_all(project.join("people")).unwrap();
        let mut later = SlimphonicApp::for_test();
        later.open_project(project).expect("open");
        assert_eq!(
            placements(&later).len(),
            1,
            "a writable open recovers the take"
        );
    });
}
