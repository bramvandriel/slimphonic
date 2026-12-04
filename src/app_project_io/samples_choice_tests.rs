//! "Collect into project" or "Keep references": what each user's Save and each autosave does
//! with a sample outside the project, through the busy jobs the menus queue.

use crate::app_state::{AfterSave, BusyJob, SaveTier};
use crate::project::SamplesChoice;
use crate::{SampleLibraryClip, SlimphonicApp};
use eframe::egui;
use std::path::{Path, PathBuf};
use test_tmp::TestDir;

/// A temp folder holding the project and an `outside/` sample, removed on drop.
struct Rig(TestDir);

impl Rig {
    fn new(name: &str) -> Rig {
        Rig(TestDir::new(&format!("slim_samples_choice_{name}")))
    }
    fn project(&self) -> PathBuf {
        self.0.join("project")
    }
    fn outside(&self) -> PathBuf {
        self.0.join("outside/kick.wav")
    }
}

fn app_with_outside_sample(rig: &Rig) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let path = rig.outside();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"RIFF").unwrap();
    app.sample_library.push(SampleLibraryClip {
        id: 1,
        name: "kick".to_string(),
        path,
        natural_length_secs: 1.0,
        tempo_bpm: None,
        overview: None,
        color_override: None,
        original_frames: None,
    });
    app
}

/// Runs the queued busy jobs the way the next frame does.
fn run_jobs(app: &mut SlimphonicApp) {
    app.run_busy_jobs(&egui::Context::default());
}

fn save_as_job(app: &mut SlimphonicApp, dir: &Path) {
    app.queue_busy_job(BusyJob::SaveAs(
        dir.to_path_buf(),
        crate::project::pieces::shown_folder_name(dir),
        app.save.samples,
        Default::default(),
    ));
    run_jobs(app);
}

fn save_job(app: &mut SlimphonicApp) {
    app.queue_busy_job(BusyJob::Save(AfterSave::Nothing));
    run_jobs(app);
}

/// Files under `samples/` (the folder itself may exist empty).
fn sample_files(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("samples")).map_or(0, |entries| entries.count())
}

fn json(dir: &Path) -> String {
    crate::project::read_text(dir)
}

#[test]
fn a_new_project_leaves_its_samples_where_they_are_and_says_how_many() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("reference");
        let mut app = app_with_outside_sample(&rig);
        assert_eq!(app.save.samples, SamplesChoice::Reference);
        save_as_job(&mut app, &rig.project());
        assert_eq!(sample_files(&rig.project()), 0, "nothing copied");
        assert!(json(&rig.project()).contains(&rig.outside().to_string_lossy().to_string()));
        assert!(app
            .status
            .text()
            .unwrap()
            .starts_with("1 sample stays outside this project;"));
        assert!(crate::settings::load_recent_projects(None)
            .iter()
            .any(|r| r.path == rig.project()));
        let mut second = app.sample_library[0].clone();
        second.id = crate::app_state::new_id();
        second.path = rig.0.join("outside/snare.wav");
        std::fs::write(&second.path, b"RIFF").unwrap();
        app.sample_library.push(second);
        save_job(&mut app);
        assert!(
            app.status
                .text()
                .unwrap()
                .starts_with("2 samples stay outside"),
            "{:?}",
            app.status.text()
        );
        app.remove_session_marker();
    });
}

/// Where a save puts the copy of the rig's outside `kick.wav`.
fn kick_copy(rig: &Rig) -> std::path::PathBuf {
    crate::project::sample_path_for(&rig.project().join("samples"), "kick", &rig.outside())
}

#[test]
fn under_copy_into_project_a_save_copies_and_says_plain_saved() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("collect");
        let mut app = app_with_outside_sample(&rig);
        app.save.samples = SamplesChoice::Collect;
        save_as_job(&mut app, &rig.project());
        assert!(kick_copy(&rig).is_file());
        assert_eq!(app.status.text(), Some("Project saved."));
        app.remove_session_marker();
    });
}

#[test]
fn the_choice_round_trips_and_a_file_without_it_does_not_open() {
    crate::settings::with_temp_config_home(|| {
        for choice in SamplesChoice::ALL {
            let rig = Rig::new("round_trip");
            let mut app = app_with_outside_sample(&rig);
            app.save.samples = choice;
            save_as_job(&mut app, &rig.project());
            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.save.samples = match choice {
                SamplesChoice::Collect => SamplesChoice::Reference,
                SamplesChoice::Reference => SamplesChoice::Collect,
            };
            reopened.open_project(rig.project()).expect("opens");
            assert_eq!(reopened.save.samples, choice);

            let song = rig.project().join("song.json");
            let stripped = std::fs::read_to_string(&song)
                .unwrap()
                .replace("samples_choice", "other_field");
            std::fs::write(&song, stripped).unwrap();
            let err = reopened.open_project(rig.project()).unwrap_err();
            assert!(err.contains("samples_choice"), "{err}");
            app.remove_session_marker();
            reopened.remove_session_marker();
        }
    });
}

#[test]
fn collect_samples_copies_everything_in_flips_the_choice_and_saves_in_one_job() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("collect_cmd");
        let mut app = app_with_outside_sample(&rig);
        save_as_job(&mut app, &rig.project());
        assert_eq!(sample_files(&rig.project()), 0);
        app.run_busy(|app, _| app.collect_samples());
        let jobs = app.dialogs.busy.take_due();
        assert_eq!(jobs.len(), 1, "one busy job");
        for job in jobs {
            app.queue_busy_job(job);
        }
        run_jobs(&mut app);
        assert_eq!(app.save.samples, SamplesChoice::Collect);
        assert!(kick_copy(&rig).is_file());
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(rig.project()).expect("opens");
        assert!(reopened.sample_library[0].path.starts_with(rig.project()));
        assert_eq!(reopened.save.samples, SamplesChoice::Collect);
        app.remove_session_marker();
        reopened.remove_session_marker();
    });
}

#[test]
fn an_autosave_copies_nothing_under_either_choice() {
    crate::settings::with_temp_config_home(|| {
        for choice in SamplesChoice::ALL {
            let rig = Rig::new("autosave");
            let mut app = app_with_outside_sample(&rig);
            app.save.samples = choice;
            app.save.home = crate::app_state::ProjectHome::Saved(rig.project());
            std::fs::create_dir_all(rig.project()).unwrap();
            for tier in [SaveTier::Full, SaveTier::Model] {
                app.save_project(tier).expect("autosaves");
                assert_eq!(sample_files(&rig.project()), 0, "{choice:?} {tier:?}");
            }
            app.remove_session_marker();
        }
    });
}

#[test]
fn a_drum_pad_sample_follows_the_choice() {
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    for choice in SamplesChoice::ALL {
        crate::settings::with_temp_config_home(|| {
            let rig = Rig::new("drum_pad");
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            app.save.samples = choice;
            let idx =
                app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
            let outside = rig.outside();
            std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
            let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
            wav_writer::write_wav_f32(&outside, 1, 48_000, &tone).unwrap();
            let loaded = app.tracks[idx].track.with_clap_main_thread(|main| {
                main.load_drum_pad(0, &outside.display().to_string())
            });
            assert_eq!(loaded, Some(true));
            save_as_job(&mut app, &rig.project());
            let copied = kick_copy(&rig).is_file();
            assert_eq!(copied, choice == SamplesChoice::Collect, "{choice:?}");
            if choice == SamplesChoice::Reference {
                assert!(
                    app.status.text().unwrap().contains("stays outside"),
                    "{:?}",
                    app.status.text()
                );
            }
            app.remove_session_marker();
        });
    }
}

fn clip(id: u64, name: &str, path: &Path) -> SampleLibraryClip {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"RIFF").unwrap();
    SampleLibraryClip {
        id,
        name: name.to_string(),
        path: path.to_path_buf(),
        natural_length_secs: 1.0,
        tempo_bpm: None,
        overview: None,
        color_override: None,
        original_frames: None,
    }
}

#[test]
fn save_as_out_of_the_unsaved_home_keeps_takes_and_bakes_but_not_the_users_outside_files() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("unsaved_home");
        let mut app = app_with_outside_sample(&rig);
        let hidden = app.save.home.dir().to_path_buf();
        // What a take and a bake write while the project is unsaved.
        app.sample_library
            .push(clip(2, "take", &hidden.join("samples/take_1.wav")));
        app.sample_library
            .push(clip(3, "bake", &hidden.join("samples/bake_1.wav")));
        save_as_job(&mut app, &rig.project());
        assert!(!hidden.exists(), "the hidden folder went");
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(rig.project()).expect("opens");
        let paths: Vec<_> = reopened
            .sample_library
            .iter()
            .map(|c| c.path.clone())
            .collect();
        assert_eq!(
            paths[0],
            rig.outside(),
            "the user's own file stays referenced"
        );
        for inside in &paths[1..] {
            assert!(
                inside.starts_with(rig.project()) && inside.is_file(),
                "{inside:?}"
            );
        }
        app.remove_session_marker();
        reopened.remove_session_marker();
    });
}

#[test]
fn save_as_from_one_project_to_another_copies_the_first_ones_own_files() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("a_to_b");
        let mut app = app_with_outside_sample(&rig);
        app.save.samples = SamplesChoice::Collect;
        save_as_job(&mut app, &rig.0.join("a"));
        app.save.samples = SamplesChoice::Reference;
        let user = rig.0.join("elsewhere/user.wav");
        app.sample_library.push(clip(2, "user", &user));
        save_as_job(&mut app, &rig.0.join("b"));
        std::fs::remove_dir_all(rig.0.join("a")).unwrap();
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(rig.0.join("b")).expect("opens");
        let own = &reopened.sample_library[0].path;
        assert!(own.starts_with(rig.0.join("b")) && own.is_file(), "{own:?}");
        assert_eq!(reopened.sample_library[1].path, user);
        app.remove_session_marker();
        reopened.remove_session_marker();
    });
}

#[test]
fn a_staged_file_a_drum_pad_names_is_copied_in_even_under_keep_references() {
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("staged_pad");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        let staging = app.online().project_staging.clone();
        let staged = staging.join(format!("slim_choice_pad_{}.wav", std::process::id()));
        std::fs::create_dir_all(&staging).unwrap();
        let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        wav_writer::write_wav_f32(&staged, 1, 48_000, &tone).unwrap();
        let loaded = app.tracks[idx]
            .track
            .with_clap_main_thread(|main| main.load_drum_pad(0, &staged.display().to_string()));
        assert_eq!(loaded, Some(true));
        save_as_job(&mut app, &rig.project());
        let stem = staged.file_stem().unwrap().to_string_lossy().into_owned();
        let copy = crate::project::sample_path_for(&rig.project().join("samples"), &stem, &staged);
        let _ = std::fs::remove_file(&staged);
        assert!(copy.is_file(), "copied in under Keep references");
        app.remove_session_marker();
    });
}

#[test]
fn a_failed_save_as_leaves_the_choice_alone() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("failed_save_as");
        let mut app = app_with_outside_sample(&rig);
        std::fs::create_dir_all(rig.project()).unwrap();
        std::fs::write(rig.project().join("in_the_way.txt"), b"x").unwrap();
        app.queue_busy_job(BusyJob::SaveAs(
            rig.project(),
            "Song".to_string(),
            SamplesChoice::Collect,
            Default::default(),
        ));
        run_jobs(&mut app);
        assert!(app.status.text().unwrap().starts_with("Save failed"));
        assert_eq!(app.save.samples, SamplesChoice::Reference);
        app.remove_session_marker();
    });
}

#[test]
fn the_outside_count_shows_together_with_a_load_safety_warning() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("count_and_warning");
        let mut app = app_with_outside_sample(&rig);
        let gone = rig.0.join("outside/gone.wav");
        app.sample_library.push(clip(2, "gone", &gone));
        std::fs::remove_file(&gone).unwrap();
        save_as_job(&mut app, &rig.project());
        let text = app.status.text().unwrap();
        assert!(
            text.contains("gone.wav") && text.contains("samples stay outside"),
            "{text}"
        );
        app.remove_session_marker();
    });
}
