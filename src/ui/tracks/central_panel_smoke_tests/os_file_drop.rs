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
        app.draw_welcome(ui.ctx());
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

#[test]
fn a_dropped_kit_makes_a_drum_kit_track_with_its_pads_as_one_undo_step() {
    let dir = test_tmp::TestDir::new("os_drop_kit");
    wav_writer::write_wav_f32(&dir.join("hat.wav"), 1, 48_000, &[0.5; 480]).unwrap();
    let kit = dir.file("Full_Kit.SFZ", "<region> sample=hat.wav key=42\n");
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
    let drum_kit = app.tracks[0].slot.handle().unwrap();
    let shown = drum_kit.bar.lock().unwrap().name();
    assert_eq!(shown, "Full_Kit", "the preset bar names the kit");
    app.undo();
    assert!(
        app.tracks.is_empty(),
        "one undo takes the track and the kit away"
    );
}

/// A SoundFont row dragged from the Samples tab makes its track under the row it is let go
/// on, else at the end from below the tracks or the Mixer's empty space, and nowhere else.
#[test]
fn a_soundfont_row_makes_one_track_under_the_row_it_is_let_go_on() {
    let dir = test_tmp::TestDir::new("sound_font_drag");
    wav_writer::write_wav_f32(&dir.join("hat.wav"), 1, 48_000, &[0.5; 480]).unwrap();
    let kit = dir.file("Kit.sfz", "<region> sample=hat.wav key=42\n");
    let mut app = app();
    app.add_empty_instrument_track();
    app.add_track(InstrumentKind::Sample);
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let under = probe.add_slot.bottom() + 100.0;
    let row0 = lane_point(&view, &probe, 0, 4.0);
    for (at, lands_at) in [
        (row0, Some(1)),
        (lane_point(&view, &probe, 1, 4.0), Some(2)),
        (egui::pos2(view.beat_to_x(probe.ruler, 6.0), under), Some(2)),
        // The Mixer's empty space, one of its strips and its Master pane.
        (egui::pos2(1130.0, under), Some(2)),
        (egui::pos2(1130.0, row0.y), None),
        (egui::pos2(1130.0, 690.0), None),
    ] {
        let (tracks, steps) = (app.tracks.len(), app.undo_mark());
        app.dragging = Some(DragPayload::SoundFont(kit.clone()));
        let release = crate::ui::panel_probe::button_event(at, egui::PointerButton::Primary, false);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            events: vec![egui::Event::PointerMoved(at), release],
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
            app.draw_mixer(ui);
            app.draw_central_panel(ui);
        });
        app.end_unclaimed_drag();
        app.run_busy_jobs(&ctx);
        let made = usize::from(lands_at.is_some());
        assert_eq!(app.tracks.len(), tracks + made, "{at:?}");
        assert_eq!(app.made_step_since(steps), lands_at.is_some(), "{at:?}");
        if let Some(idx) = lands_at {
            let handle = app.tracks[idx].slot.handle().expect("the new track");
            assert_eq!(handle.plugin_id(), crate::BUNDLED_DRUMKIT_ID, "{at:?}");
            app.undo();
            assert_eq!(app.tracks.len(), tracks, "one step");
        }
    }
}

#[test]
fn a_dropped_kit_that_does_not_load_leaves_no_track_and_no_step() {
    let dir = test_tmp::TestDir::new("os_drop_broken");
    let kit = dir.file("Kit.sfz", "<region> sample=missing.wav key=42\n");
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

/// A saved project folder holding one track named "Marker", inside a folder removed on drop.
fn saved_project() -> (test_tmp::TestDir, PathBuf) {
    let dir = test_tmp::TestDir::new("os_drop_project");
    let path = dir.join("song");
    let mut saver = app();
    let idx = saver.add_empty_instrument_track();
    saver.tracks[idx].name = "Marker".to_string();
    saver.save_project_as(path.clone()).expect("saves");
    saver.remove_session_marker();
    (dir, path)
}

fn track_names(app: &SlimphonicApp) -> Vec<&str> {
    app.tracks.iter().map(|t| t.name.as_str()).collect()
}

#[test]
fn a_dropped_project_folder_and_a_dropped_project_json_each_open_the_project() {
    crate::settings::with_temp_config_home(|| {
        let (_dir, project) = saved_project();
        for dropped in [project.clone(), project.join("song.json")] {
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
        let (_dir, project) = saved_project();
        let mut app = app();
        app.add_track(InstrumentKind::Sample);
        let before: Vec<String> = track_names(&app).iter().map(|n| n.to_string()).collect();
        drop_files(&mut app, &[&project]);
        assert!(matches!(
            app.dialogs.asking_to_leave(),
            Some(crate::app_state::AfterSave::Open(dir)) if *dir == project
        ));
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
        let (_dir, project) = saved_project();
        let wav = temp_wav("os_drop_beside_project", 44100, 4410);
        let mut app = app();
        drop_files(&mut app, &[&wav, &project]);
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
                    file_name(&project),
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
        let (_dir, project) = saved_project();
        let name = file_name(&project);
        let mut app = app();
        app.takes.start_midi_take();
        drop_files(&mut app, &[&project]);
        assert!(app.tracks.is_empty());
        assert_eq!(
            app.status.text(),
            Some(format!("Not opening {name}: a recording is running.").as_str())
        );
        app.takes.midi_takes.clear();
        // A modal dialog, the welcome screen among them; the folder picker is a window.
        let dialogs: [fn(&mut SlimphonicApp); 2] = [SlimphonicApp::open_welcome, |app| {
            app.dialogs.welcome = None;
            app.file_open();
        }];
        for open in dialogs {
            app.status.clear();
            open(&mut app);
            drop_files(&mut app, &[&project]);
            assert!(app.tracks.is_empty());
            assert_eq!(
                app.status.text(),
                Some(format!("Not opening {name}: a dialog is open.").as_str())
            );
        }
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
    let wav2 = temp_wav("os_drop_target_wav2", 44100, 4410);
    let mid = temp_midi_file("os_drop_target_mid");
    let lane = |idx, beat| T::Lane {
        idx,
        beat,
        over: None,
    };
    // (target, files, where they land: track 0 Samples, 1 Instrument, 2 a new one; Status text)
    let rows = [
        (lane(0, 8.0), vec![&wav], vec![(0, 8.0)], None),
        // Several files follow each other from the target's beat.
        (
            lane(0, 8.0),
            vec![&wav, &wav2],
            vec![(0, 8.0), (0, 8.25)],
            None,
        ),
        (lane(1, 4.0), vec![&mid], vec![(1, 4.0)], None),
        (
            lane(0, 8.0),
            vec![&mid],
            vec![],
            Some("Samples takes no MIDI clips"),
        ),
        (
            lane(1, 4.0),
            vec![&wav],
            vec![],
            Some("isn't a Samples track"),
        ),
        // On the clip already at beat 20 (placed below): its sample is replaced, none added.
        (
            T::Lane {
                idx: 0,
                beat: 8.0,
                over: Some(0),
            },
            vec![&wav],
            vec![(0, 20.0)],
            None,
        ),
        (
            T::BelowTracks(N::SamplesTrackWithClip, 8.0),
            vec![&wav],
            vec![(2, 8.0)],
            None,
        ),
        (
            T::BelowTracks(N::EmptyInstrumentWithClip, 4.0),
            vec![&mid],
            vec![(2, 4.0)],
            None,
        ),
        // No position: the focus track at the playhead, as before.
        (T::Elsewhere, vec![&wav], vec![(0, 0.0)], None),
    ];
    for (target, files, expected, status) in rows {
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
        app.land_files(
            &egui::Context::default(),
            files.into_iter().cloned().collect(),
            target,
        );
        assert_eq!(landed(&app), expected, "{target:?}");
        let steps = usize::from(!expected.is_empty());
        assert_eq!(app.undo.undo_stack.len(), undo_depth + steps);
        assert!(status.is_none_or(|s| app.status.text().is_some_and(|t| t.contains(s))));
    }
    for p in [wav, wav2, mid] {
        std::fs::remove_file(p).ok();
    }
}

#[test]
fn files_dropped_on_the_browser_join_the_project_lists_in_one_undo_step() {
    use crate::ui::tracks::os_drop::DropTarget as T;
    let wav = temp_wav("os_drop_browser_wav", 44100, 4410);
    let mid = temp_midi_file("os_drop_browser_mid");
    // (files, sounds and MIDI clips the lists gain)
    let rows = [(vec![&wav, &mid], (1, 1))];
    for (files, (sounds, clips)) in rows {
        let mut app = app();
        app.add_track(InstrumentKind::Sample);
        let undo_depth = app.undo.undo_stack.len();
        app.land_files(
            &egui::Context::default(),
            files.into_iter().cloned().collect(),
            T::Browser,
        );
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
    app.land_files(&egui::Context::default(), vec![wav.clone()], Browser);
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
        app.land_files(
            &egui::Context::default(),
            files.into_iter().cloned().collect(),
            Browser,
        );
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
        app.land_files(&egui::Context::default(), vec![zip], target);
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
    app.land_files(&egui::Context::default(), vec![zip, wav.clone()], lane);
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
    app.land_files(&egui::Context::default(), vec![zip], Browser);
    assert!(app
        .status
        .text()
        .unwrap_or_default()
        .contains("unsafe member name"));
    assert_eq!((app.sample_library.len(), app.midi_library.len()), (0, 0));
    assert!(!dir.join("escape.wav").exists());
    assert!(!dir.join("staging").exists());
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
