//! Files dragged in from the OS file manager land on the selected track, or make one.

use super::*;
use crate::ui::tracks::actions::drop_below_tracks_tests::temp_midi_file;
use crate::TrackKind;
use std::path::PathBuf;

/// One Tracks-pane frame whose raw input carries `files` as a drop.
fn drop_files(app: &mut SlimphonicApp, files: &[&PathBuf]) {
    let ctx = crate::fonts::context();
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        dropped_files: files
            .iter()
            .map(|p| egui::DroppedFile {
                path: Some((*p).clone()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        app.draw_central_panel(ui);
    });
    // The open a drop asks for runs at the start of the next frame (the busy cursor shows first).
    app.run_busy_jobs(&ctx);
}

fn app() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.grid_division = 4;
    app
}

#[test]
fn a_dropped_wav_lands_on_the_selected_samples_track_at_the_playhead() {
    let path = temp_wav("os_drop_selected", 44100, 4410);
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.focus_track(idx);
    app.playhead_beats = 8.0;
    let tracks = app.tracks.len();
    drop_files(&mut app, &[&path]);
    assert_eq!(app.tracks.len(), tracks, "no new track");
    let track = &app.tracks[idx];
    assert_eq!(track.sample_instances.len(), 1);
    assert_eq!(track.sample_instances[0].start_beat, 8.0);
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_dropped_wav_with_no_fitting_track_makes_a_samples_track() {
    let path = temp_wav("os_drop_new", 44100, 4410);
    let mut app = app();
    let inst = app.add_empty_instrument_track();
    app.focus_track(inst);
    drop_files(&mut app, &[&path]);
    let track = app.tracks.last().unwrap();
    assert_eq!(app.tracks.len(), 2);
    assert_eq!(track.kind, TrackKind::Sample);
    assert_eq!(track.sample_instances.len(), 1);
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_dropped_mid_lands_on_the_selected_instrument_track() {
    let path = temp_midi_file("os_drop_selected");
    let mut app = app();
    let idx = app.add_empty_instrument_track();
    app.focus_track(idx);
    app.playhead_beats = 4.0;
    drop_files(&mut app, &[&path]);
    assert_eq!(app.tracks.len(), 1);
    assert_eq!(app.tracks[idx].midi_instances.len(), 1);
    assert_eq!(app.tracks[idx].midi_instances[0].start_beat, 4.0);
    assert_eq!(app.midi_library.len(), 1);
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_dropped_mid_with_no_fitting_track_makes_an_empty_instrument_track() {
    let path = temp_midi_file("os_drop_new");
    let mut app = app();
    let samples = app.add_track(InstrumentKind::Sample);
    app.focus_track(samples);
    drop_files(&mut app, &[&path]);
    assert_eq!(app.tracks.len(), 2);
    assert_eq!(app.tracks[1].midi_instances.len(), 1);
    assert!(app.tracks[samples].midi_instances.is_empty());
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_dropped_txt_is_refused_with_a_line() {
    let path = std::env::temp_dir().join("slimphonic_os_drop_notes.txt");
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.focus_track(idx);
    let undo_depth = app.undo.undo_stack.len();
    drop_files(&mut app, &[&path]);
    assert_eq!(
        app.status.text(),
        Some("slimphonic_os_drop_notes.txt: not an audio or MIDI file")
    );
    assert_eq!(app.undo.undo_stack.len(), undo_depth);
    assert!(app.tracks[idx].sample_instances.is_empty());
}

/// A folder of the test's own, removed when the test ends.
struct TempFolder(PathBuf);

impl TempFolder {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_os_drop_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_dropped_kit_makes_a_drum_kit_track_with_its_pads_as_one_undo_step() {
    let dir = TempFolder::new("kit");
    wav_writer::write_wav_f32(&dir.0.join("hat.wav"), 1, 48_000, &[0.5; 480]).unwrap();
    let kit = dir.0.join("Full_Kit.SFZ");
    std::fs::write(&kit, "<region> sample=hat.wav key=42\n").unwrap();
    let mut app = app();
    let steps = app.undo_mark();
    drop_files(&mut app, &[&kit]);
    assert_eq!(app.tracks.len(), 1, "a Drum Kit track");
    let loaded = app.tracks[0]
        .track
        .with_clap_main_thread(|m| m.drum_pad_path(0));
    assert!(
        loaded.flatten().is_some_and(|p| p.ends_with("hat.wav")),
        "its pad loaded"
    );
    assert!(app.made_step_since(steps));
    let line = app.status.text().unwrap_or_default().to_string();
    assert!(
        line.starts_with(&format!(
            "New track {} with the kit Full_Kit.SFZ: Loaded 1 pad(s)",
            app.tracks[0].name
        )),
        "{line}"
    );
    app.undo();
    assert!(
        app.tracks.is_empty(),
        "one undo takes the track and the kit away"
    );
}

#[test]
fn a_dropped_kit_that_does_not_load_leaves_no_track_and_no_step() {
    let dir = TempFolder::new("broken");
    let kit = dir.0.join("Kit.sfz");
    std::fs::write(&kit, "<region> sample=missing.wav key=42\n").unwrap();
    let mut app = app();
    let steps = app.undo_mark();
    drop_files(&mut app, &[&kit]);
    assert!(app.tracks.is_empty());
    assert!(!app.made_step_since(steps));
    let line = app.status.text().unwrap_or_default().to_string();
    assert!(line.starts_with("Kit.sfz was not imported: "), "{line}");
}

#[test]
fn three_dropped_files_are_one_undo_step() {
    let a = temp_wav("os_drop_three_a", 44100, 4410);
    let b = temp_wav("os_drop_three_b", 44100, 4410);
    let mid = temp_midi_file("os_drop_three");
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.focus_track(idx);
    let undo_depth = app.undo.undo_stack.len();
    drop_files(&mut app, &[&a, &b, &mid]);
    assert_eq!(app.tracks[idx].sample_instances.len(), 2);
    let first_end = app.tracks[idx].sample_instances[0].start_beat
        + app.tracks[idx].sample_instances[0].length_beats(&app.sample_library, &app.played_map());
    assert!(
        (app.tracks[idx].sample_instances[1].start_beat - first_end).abs() < 0.26,
        "end to end (snapped)"
    );
    assert_eq!(
        app.tracks.len(),
        2,
        "the MIDI file made an Instrument track"
    );
    assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
    app.undo();
    assert_eq!(app.tracks.len(), 1);
    assert!(app.tracks[idx].sample_instances.is_empty());
    for p in [a, b, mid] {
        std::fs::remove_file(p).ok();
    }
}

/// With 50 steps the history drops its oldest as the drop's step is made: the files still
/// join that one step.
#[test]
fn three_dropped_files_are_one_undo_step_in_a_full_history() {
    let a = temp_wav("os_drop_full_a", 44100, 4410);
    let b = temp_wav("os_drop_full_b", 44100, 4410);
    let mid = temp_midi_file("os_drop_full");
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.focus_track(idx);
    for _ in 0..50 {
        app.push_app_undo();
    }
    drop_files(&mut app, &[&a, &b, &mid]);
    assert_eq!(app.tracks.len(), 2);
    assert_eq!(app.tracks[idx].sample_instances.len(), 2);
    app.undo();
    assert_eq!(app.tracks.len(), 1, "one undo takes the whole drop back");
    assert!(app.tracks[idx].sample_instances.is_empty());
    for p in [a, b, mid] {
        std::fs::remove_file(p).ok();
    }
}

#[test]
fn a_dropped_wav_skips_a_frozen_selected_track_and_makes_a_new_one() {
    let path = temp_wav("os_drop_frozen", 44100, 4410);
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.tracks[idx].frozen = Some(crate::Frozen {
        frames: 4800,
        song_end_secs: 4.0,
        song_end_beats: 8.0,
        ..crate::Frozen::stub()
    });
    app.focus_track(idx);
    drop_files(&mut app, &[&path]);
    assert!(
        app.tracks[idx].sample_instances.is_empty(),
        "the frozen track took nothing"
    );
    assert_eq!(app.tracks.len(), 2, "a new Samples track took the file");
    assert_eq!(app.tracks[1].sample_instances.len(), 1);
    std::fs::remove_file(&path).ok();
}

/// A saved project folder holding one track named "Marker", removed when the test ends.
struct SavedProject(PathBuf);

impl SavedProject {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_os_drop_project_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut saver = app();
        let idx = saver.add_empty_instrument_track();
        saver.tracks[idx].name = "Marker".to_string();
        saver.save_project_as(dir.clone()).expect("saves");
        saver.remove_session_marker();
        Self(dir)
    }
}

impl Drop for SavedProject {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn track_names(app: &SlimphonicApp) -> Vec<&str> {
    app.tracks.iter().map(|t| t.name.as_str()).collect()
}

#[test]
fn a_dropped_project_folder_and_a_dropped_project_json_each_open_the_project() {
    crate::settings::with_temp_config_home(|| {
        let project = SavedProject::new("opens");
        for dropped in [project.0.clone(), project.0.join("song.json")] {
            let mut app = app();
            drop_files(&mut app, &[&dropped]);
            assert_eq!(track_names(&app), ["Marker"], "{}", dropped.display());
            app.remove_session_marker();
        }
    });
}

#[test]
fn a_dropped_project_with_unsaved_work_asks_before_it_opens_anything() {
    crate::settings::with_temp_config_home(|| {
        let project = SavedProject::new("asks");
        let mut app = app();
        app.add_track(InstrumentKind::Sample);
        let before: Vec<String> = track_names(&app).iter().map(|n| n.to_string()).collect();
        drop_files(&mut app, &[&project.0]);
        assert_eq!(app.dialogs.open_question, Some(project.0.clone()));
        assert_eq!(
            track_names(&app),
            before,
            "nothing is opened until answered"
        );
    });
}

#[test]
fn a_project_dropped_among_other_files_opens_and_names_the_rest() {
    crate::settings::with_temp_config_home(|| {
        let project = SavedProject::new("rest");
        let wav = temp_wav("os_drop_beside_project", 44100, 4410);
        let mut app = app();
        drop_files(&mut app, &[&wav, &project.0]);
        assert_eq!(
            track_names(&app),
            ["Marker"],
            "the audio file landed nowhere"
        );
        assert_eq!(
            app.status.text(),
            Some(
                format!(
                    "Opening {}; ignored: {}.",
                    file_name(&project.0),
                    file_name(&wav)
                )
                .as_str()
            )
        );
        app.remove_session_marker();
        std::fs::remove_file(&wav).ok();
    });
}

#[test]
fn a_project_is_not_opened_while_recording_or_a_dialog_is_open() {
    crate::settings::with_temp_config_home(|| {
        let project = SavedProject::new("blocked");
        let name = file_name(&project.0);
        let mut app = app();
        app.recording = true;
        drop_files(&mut app, &[&project.0]);
        assert!(app.tracks.is_empty());
        assert_eq!(
            app.status.text(),
            Some(format!("Not opening {name}: a recording is running.").as_str())
        );
        app.recording = false;
        app.dialogs.quit_dialog_open = true;
        drop_files(&mut app, &[&project.0]);
        assert!(app.tracks.is_empty());
        assert_eq!(
            app.status.text(),
            Some(format!("Not opening {name}: a dialog is open.").as_str())
        );
    });
}

#[test]
fn a_plain_folder_keeps_the_refusal_line() {
    let dir = std::env::temp_dir().join(format!("slimphonic_os_drop_plain_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = app();
    drop_files(&mut app, &[&dir]);
    assert_eq!(
        app.status.text(),
        Some(format!("{}: not an audio or MIDI file", file_name(&dir)).as_str())
    );
    assert!(app.tracks.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

#[test]
fn a_dropped_package_file_opens() {
    crate::settings::with_temp_config_home(|| {
        let place = test_tmp::TestDir::new("os_drop_package");
        let package = place.join("Dropped.slimphonic");
        let mut maker = app();
        maker.add_track(InstrumentKind::Sample);
        maker
            .save_project_as_package(package.clone(), None)
            .unwrap();
        maker.release_working_folder();
        drop(maker);

        let mut app = app();
        drop_files(&mut app, &[&package]);
        assert_eq!(app.save.home.package(), Some(package.as_path()));
        assert_eq!(app.tracks.len(), 1);
        app.remove_session_marker();
    });
}

/// Every instance on every track, as (track, start beat).
fn landed(app: &SlimphonicApp) -> Vec<(usize, f32)> {
    let mut all = Vec::new();
    for (i, t) in app.tracks.iter().enumerate() {
        all.extend(t.sample_instances.iter().map(|n| (i, n.start_beat)));
        all.extend(t.midi_instances.iter().map(|n| (i, n.start_beat)));
    }
    all
}

#[test]
fn files_land_where_their_target_says() {
    use crate::ui::tracks::os_drop::DropTarget as T;
    use crate::ui::tracks::NewTrackDrop as N;
    let wav = temp_wav("os_drop_target_wav", 44100, 4410);
    let mid = temp_midi_file("os_drop_target_mid");
    let lane = |idx, beat| T::Lane {
        idx,
        beat,
        over: None,
    };
    // (target, file, where it lands: track 0 Samples, 1 Instrument, 2 a new one; Status text)
    let rows = [
        (lane(0, 8.0), &wav, vec![(0, 8.0)], None),
        (lane(1, 4.0), &mid, vec![(1, 4.0)], None),
        (
            lane(0, 8.0),
            &mid,
            vec![],
            Some("Samples takes no MIDI clips"),
        ),
        (lane(1, 4.0), &wav, vec![], Some("isn't a Samples track")),
        // On the clip already at beat 20 (placed below): its sample is replaced, none added.
        (
            T::Lane {
                idx: 0,
                beat: 8.0,
                over: Some(0),
            },
            &wav,
            vec![(0, 20.0)],
            None,
        ),
        (
            T::BelowTracks(N::SamplesTrackWithClip, 8.0),
            &wav,
            vec![(2, 8.0)],
            None,
        ),
        (
            T::BelowTracks(N::EmptyInstrumentWithClip, 4.0),
            &mid,
            vec![(2, 4.0)],
            None,
        ),
        // No position: the focus track at the playhead, as before.
        (T::Elsewhere, &wav, vec![(0, 0.0)], None),
    ];
    for (target, file, expected, status) in rows {
        let mut app = app();
        app.add_track(InstrumentKind::Sample);
        app.add_empty_instrument_track();
        app.tracks[0].name = "Samples".into();
        app.focus_track(0);
        let target = match target {
            T::Lane {
                over: Some(_),
                idx,
                beat,
            } => {
                app.create_sample_instance(0, &wav, 20.0);
                let over = Some(app.tracks[0].sample_instances[0].id);
                T::Lane { idx, beat, over }
            }
            other => other,
        };
        let undo_depth = app.undo.undo_stack.len();
        app.land_files(vec![file.clone()], target);
        assert_eq!(landed(&app), expected, "{target:?}");
        let steps = usize::from(!expected.is_empty());
        assert_eq!(app.undo.undo_stack.len(), undo_depth + steps);
        assert!(status.is_none_or(|s| app.status.text().is_some_and(|t| t.contains(s))));
    }
    for p in [wav, mid] {
        std::fs::remove_file(p).ok();
    }
}

#[test]
fn files_dropped_on_the_browser_join_the_project_lists_in_one_undo_step() {
    use crate::ui::tracks::os_drop::DropTarget as T;
    let wav = temp_wav("os_drop_browser_wav", 44100, 4410);
    let mid = temp_midi_file("os_drop_browser_mid");
    // (files, sounds and MIDI clips the lists gain)
    let rows = [
        (vec![&wav], (1, 0)),
        (vec![&mid], (0, 1)),
        (vec![&wav, &mid], (1, 1)),
    ];
    for (files, (sounds, clips)) in rows {
        let mut app = app();
        app.add_track(InstrumentKind::Sample);
        let undo_depth = app.undo.undo_stack.len();
        app.land_files(files.into_iter().cloned().collect(), T::Browser);
        assert_eq!(app.sample_library.len(), sounds);
        assert_eq!(app.midi_library.len(), clips);
        assert!(landed(&app).is_empty(), "nothing is placed on a track");
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
        app.undo();
        assert_eq!((app.sample_library.len(), app.midi_library.len()), (0, 0));
    }
    for p in [wav, mid] {
        std::fs::remove_file(p).ok();
    }
}

#[test]
fn a_browser_drop_says_what_it_did_not_add_and_never_hides_an_error() {
    use crate::ui::tracks::os_drop::DropTarget::Browser;
    let wav = temp_wav("os_drop_browser_said", 44100, 4410);
    let mid = temp_midi_file("os_drop_browser_said");
    let broken = std::env::temp_dir().join("slimphonic_os_drop_broken.wav");
    std::fs::write(&broken, b"not a wav").unwrap();
    let mut app = app();
    app.land_files(vec![wav.clone()], Browser);
    // (files, the Status line they leave)
    let rows: [(Vec<&PathBuf>, &str); 3] = [
        (
            vec![&wav],
            &format!("{} is already in the project.", file_name(&wav)),
        ),
        (vec![&wav, &wav], "These files are already in the project."),
        (vec![&broken, &mid], "Failed to open"),
    ];
    for (files, line) in rows {
        app.status.clear();
        app.land_files(files.into_iter().cloned().collect(), Browser);
        let said = app.status.text().unwrap_or_default();
        assert!(said.starts_with(line), "{said}");
    }
    for p in [wav, mid, broken] {
        std::fs::remove_file(p).ok();
    }
}

/// An app whose ZIP unpacking happens under `dir`, and a ZIP of `members` in it,
/// every member read-only as many zips store them.
#[cfg(target_os = "linux")]
fn app_with_zip(dir: &test_tmp::TestDir, members: &[(&str, &[u8])]) -> (SlimphonicApp, PathBuf) {
    let app = app();
    {
        let mut online = app.online();
        online.project_staging = dir.join("staging");
        online.download_root = dir.join("downloads");
    }
    let zip = dir.join("Loops [1].zip");
    let entries: Vec<(&str, &[u8], u32)> = members.iter().map(|(n, d)| (*n, *d, 0o444)).collect();
    std::fs::write(&zip, crate::web_catalog::tools_tests::zip_bytes(&entries)).unwrap();
    (app, zip)
}

#[test]
#[cfg(target_os = "linux")]
fn a_dropped_zip_fills_the_lists_wherever_it_lands_and_places_nothing() {
    use crate::ui::tracks::os_drop::DropTarget as T;
    let dir = test_tmp::TestDir::new("os_drop_zip");
    let (wav, mid) = (
        temp_wav("os_drop_zip", 44100, 4410),
        temp_midi_file("os_drop_zip"),
    );
    let members: [(&str, Vec<u8>); 4] = [
        ("Loops/kick.wav", std::fs::read(&wav).unwrap()),
        ("Loops/riff.mid", std::fs::read(&mid).unwrap()),
        ("Loops/notes.txt", b"read me".to_vec()),
        ("__MACOSX/Loops/._kick.wav", b"junk".to_vec()),
    ];
    let members: Vec<(&str, &[u8])> = members.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    for target in [
        T::Elsewhere,
        T::Lane {
            idx: 0,
            beat: 4.0,
            over: None,
        },
        T::Browser,
    ] {
        let (mut app, zip) = app_with_zip(&dir, &members);
        app.add_track(InstrumentKind::Sample);
        let undo_depth = app.undo.undo_stack.len();
        app.land_files(vec![zip], target);
        assert!(landed(&app).is_empty(), "nothing is placed on a track");
        assert_eq!((app.sample_library.len(), app.midi_library.len()), (1, 1));
        assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
        let staging = app.online().project_staging.clone();
        assert!(app.sample_library[0]
            .path
            .starts_with(staging.join("Loops [1]")));
        assert!(!staging.join("Loops [1]/__MACOSX").exists());
        // The zip's own dates are 1980: the prune of staged files must not read them as age.
        let staged = std::fs::metadata(&app.sample_library[0].path).unwrap();
        let age = staged.modified().unwrap().elapsed().unwrap_or_default();
        assert!(
            age.as_secs() < 3600,
            "unpacked files are new, not {age:?} old"
        );
        app.undo();
        assert_eq!((app.sample_library.len(), app.midi_library.len()), (0, 0));
        std::fs::remove_dir_all(&staging).unwrap();
    }
    // A zip beside a file for a lane: one undo step takes both.
    let (mut app, zip) = app_with_zip(&dir, &members);
    app.add_track(InstrumentKind::Sample);
    let undo_depth = app.undo.undo_stack.len();
    let lane = T::Lane {
        idx: 0,
        beat: 4.0,
        over: None,
    };
    app.land_files(vec![zip, wav.clone()], lane);
    assert_eq!(
        landed(&app).len(),
        1,
        "the wav is placed, the zip's files are not"
    );
    assert_eq!((app.sample_library.len(), app.midi_library.len()), (2, 1));
    assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
    app.undo();
    assert_eq!((app.sample_library.len(), app.midi_library.len()), (0, 0));
    assert!(landed(&app).is_empty());
    for p in [wav, mid] {
        std::fs::remove_file(p).ok();
    }
}

#[test]
#[cfg(target_os = "linux")]
fn a_zip_with_an_unsafe_member_is_refused_and_adds_nothing() {
    use crate::ui::tracks::os_drop::DropTarget::Browser;
    let dir = test_tmp::TestDir::new("os_drop_zip_unsafe");
    let (mut app, zip) = app_with_zip(&dir, &[("ok.wav", b"x"), ("../escape.wav", b"x")]);
    app.land_files(vec![zip], Browser);
    assert!(app
        .status
        .text()
        .unwrap_or_default()
        .contains("unsafe member name"));
    assert_eq!((app.sample_library.len(), app.midi_library.len()), (0, 0));
    assert!(!dir.join("escape.wav").exists());
    assert!(!dir.join("staging").exists());
}

#[test]
fn several_files_on_a_lane_follow_each_other_in_one_undo_step() {
    use crate::ui::tracks::os_drop::DropTarget as T;
    let (a, b) = (
        temp_wav("os_drop_lane_a", 44100, 4410),
        temp_wav("os_drop_lane_b", 44100, 4410),
    );
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    let undo_depth = app.undo.undo_stack.len();
    let target = T::Lane {
        idx,
        beat: 8.0,
        over: None,
    };
    app.land_files(vec![a.clone(), b.clone()], target);
    let starts = landed(&app);
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0], (idx, 8.0));
    assert!(starts[1].1 > 8.0, "the second starts after the first");
    assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
    app.undo();
    assert!(landed(&app).is_empty());
    for p in [a, b] {
        std::fs::remove_file(p).ok();
    }
}

#[test]
fn the_first_audio_or_midi_file_is_the_payload_and_the_rows_resolve_the_target() {
    use crate::ui::tracks::os_drop::os_drop_payload;
    let files = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
    assert!(matches!(
        os_drop_payload(&files(&["a.txt", "b.wav", "c.mid"])),
        Some(DragPayload::Wav(p)) if p.ends_with("b.wav")
    ));
    assert!(matches!(
        os_drop_payload(&files(&["c.mid"])),
        Some(DragPayload::MidiFile(_))
    ));
    assert!(os_drop_payload(&files(&["a.txt"])).is_none());
}

/// Frames with the OS pointer at `pos` (the test hook of `read_os_file_drop`): files hover,
/// then are released.
fn drag_files_over(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    file: &std::path::Path,
    pos: egui::Pos2,
) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(os_drop::TEST_POINTER), pos));
    let hovered = egui::HoveredFile {
        path: Some(file.to_path_buf()),
        ..Default::default()
    };
    let dropped = egui::DroppedFile {
        path: Some(file.to_path_buf()),
        ..Default::default()
    };
    for (hovered_files, dropped_files) in [(vec![hovered], vec![]), (vec![], vec![dropped])] {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            hovered_files,
            dropped_files,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, raw, |ui| app.draw_central_panel(ui));
        assert!(
            app.dragging.is_none(),
            "the stand-in payload never outlives the frame"
        );
    }
}

#[test]
fn a_file_released_over_a_lane_lands_there_through_the_pane() {
    let wav = temp_wav("os_drop_frame", 44100, 4410);
    let mut app = app();
    app.add_track(InstrumentKind::Sample);
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = lane_point(&view_of(&app), &probe, 0, 8.0);
    drag_files_over(&mut app, &ctx, &wav, at);
    assert_eq!(landed(&app), vec![(0, 8.0)]);
    std::fs::remove_file(wav).ok();
}
