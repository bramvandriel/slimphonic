//! Presence between two windows of one computer: they share one settings root, so the second
//! window judges the first by its session marker.

use crate::app_state::session_marker;
use crate::project::presence;
use crate::SlimphonicApp;
use test_tmp::TestDir;

impl SlimphonicApp {
    /// `presence_frame`, and frames again until the folder worker's answer has been taken.
    pub(crate) fn presence_settled(&mut self) -> Option<f64> {
        let mut due = self.presence_frame();
        for _ in 0..10_000 {
            if !self.save.folder.waiting {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
            due = self.presence_frame();
        }
        due
    }
}

/// A saved song held by a first window that has had its frame (its people file is written),
/// and a second window that opened it.
fn two_windows(check: impl FnOnce(&mut SlimphonicApp, &mut SlimphonicApp, &TestDir)) {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("slim_presence_windows");
        let mut first = SlimphonicApp::for_test();
        let source = TestDir::new("slim_presence_source");
        let wav = source.join("scratch.wav");
        wav_writer::write_wav_f32(&wav, 1, 48_000, &[0.1; 480]).unwrap();
        first.save.samples = crate::project::SamplesChoice::Collect;
        let track = first.add_track(crate::InstrumentKind::Sample);
        first.create_sample_instance(track, &wav, 0.0);
        first.save_project_as(dir.to_path_buf()).expect("save");
        first.presence_settled();
        // Two windows of one process share the marker file named by the nonce; a second process
        // would write its own, so the first's marker moves aside.
        let sessions = crate::settings::sessions_dir().expect("a temp config home");
        std::fs::rename(session_marker::file_for(&sessions, 0), first_marker())
            .expect("the first window's marker");
        let mut second = SlimphonicApp::for_test();
        second.save.marker.nonce = crate::app_state::random_id();
        second.open_project(dir.to_path_buf()).expect("opens");
        second.presence_settled();
        check(&mut first, &mut second, &dir);
    });
}

fn first_marker() -> std::path::PathBuf {
    crate::settings::sessions_dir().unwrap().join("first.json")
}

fn people_files(dir: &TestDir) -> usize {
    std::fs::read_dir(dir.join("people")).map_or(0, |entries| entries.count())
}

#[test]
fn a_second_window_opens_read_only_until_the_first_is_gone() {
    two_windows(|first, second, dir| {
        assert!(first.save.read_only.is_none());
        assert_eq!(people_files(dir), 1, "only the first's file");
        assert!(second.title_suffix().contains("(read-only)"));
        assert!(
            second.status.pinned().next().unwrap().1.action.is_some(),
            "Open anyway is offered"
        );
        // The first window dies without removing its file: its session is not alive.
        std::fs::remove_file(first_marker()).unwrap();
        second.ui_time = presence::POLL_SECS;
        second.presence_settled();
        assert!(second.save.read_only.is_none(), "writable by itself");
        assert_eq!(
            people_files(dir),
            1,
            "the dead file went, the second's own came"
        );
    });
}

#[test]
fn read_only_refuses_every_write_until_open_anyway() {
    two_windows(|_, second, dir| {
        let before = test_tmp::snapshot(dir.path());
        let refused = second
            .save_project(crate::app_state::SaveTier::Manual)
            .unwrap_err();
        assert!(refused.contains("read-only here. Use Save As"), "{refused}");
        assert!(second.autosave_blocked());
        second.toggle_record_button();
        assert!(!second.recording, "recording is refused");
        assert_eq!(test_tmp::snapshot(dir.path()), before, "nothing written");
        second.open_anyway();
        assert!(
            !second.autosave_blocked()
                && second
                    .save_project(crate::app_state::SaveTier::Manual)
                    .is_ok()
        );
        assert_eq!(people_files(dir), 2);
    });
}

#[test]
fn save_as_makes_a_read_only_copy_writable() {
    two_windows(|_, second, _| {
        let copy = TestDir::new("slim_presence_copy");
        second
            .save_project_as(copy.to_path_buf())
            .expect("Save As is allowed");
        second.presence_settled();
        assert!(second.save.read_only.is_none());
        assert_eq!(people_files(&copy), 1);
    });
}

#[test]
fn a_read_only_window_leaves_the_song_folder_byte_for_byte_unchanged() {
    use crate::app_versions::VersionWhy;
    use crate::audio::TapPoint;
    two_windows(|_, second, dir| {
        // What the first window's Clean Up parked, and a file only Clean Up would take.
        std::fs::create_dir_all(dir.join("samples/.cleaned")).unwrap();
        dir.file("samples/.cleaned/parked.wav", b"parked");
        dir.file("samples/unused.wav", b"unused");
        let unused = dir.join("samples/unused.wav");
        let before = test_tmp::snapshot(dir.path());
        let sample = second.sample_library[0].clone();
        let track = second.tracks[0].id;
        let send = crate::app_slice_kit::KitSend {
            source: sample.path.clone(),
            edits: Default::default(),
            clip: crate::app_midi::SliceClipSource {
                slices: Vec::new(),
                play_start: 0.0,
                play_end: 1.0,
                sample_secs: 1.0,
                sample_bpm: 120.0,
            },
            spans: Vec::new(),
        };
        let song = dir.to_path_buf();
        type Action = Box<dyn Fn(&mut SlimphonicApp)>;
        let actions: [(&str, Action); 10] = [
            (
                "a third window opens the song",
                Box::new(move |_| {
                    let mut third = SlimphonicApp::for_test();
                    third.save.marker.nonce = crate::app_state::random_id();
                    third.open_project(song.clone()).expect("opens");
                    assert!(third.save.read_only.is_some());
                }),
            ),
            (
                "export with the default folder",
                Box::new(|a| {
                    let info = a.export_context();
                    let mut dlg =
                        crate::ui::export_ui::ExportDialog::new(&Default::default(), &info);
                    assert!(!dlg.choices.out_dir(&info).starts_with(a.save.home.dir()));
                    // A folder picked inside the song is refused before it is created.
                    dlg.choices.folder = Some(a.save.home.dir().join("Exports"));
                    a.begin_export_from(&mut dlg, &info);
                    assert!(dlg.notice.is_some());
                }),
            ),
            (
                "the purge at quit",
                Box::new(|a| assert_eq!(a.purge_parked_samples(), 0)),
            ),
            (
                "Clean Up",
                Box::new(|a| assert!(a.cleanup_unused_samples().is_err())),
            ),
            (
                "Delete of a sample",
                Box::new(move |a| a.delete_sample_clip(sample.id)),
            ),
            (
                "a rename of a sample",
                Box::new(move |a| {
                    let path = a.sample_library[0].path.clone();
                    assert!(a.rename_sample_file(&path, "renamed.wav").is_err());
                }),
            ),
            (
                "Delete of a sample file",
                Box::new(move |a| assert!(a.delete_sample_file(&unused).is_err())),
            ),
            (
                "a version",
                Box::new(|a| assert!(a.write_version(VersionWhy::Manual).is_err())),
            ),
            (
                "a bake",
                Box::new(move |a| a.begin_bake(&[track], TapPoint::Wet)),
            ),
            (
                "Send to Drum Kit",
                Box::new(move |a| a.send_slices_to_drum_kit(track, send.clone())),
            ),
        ];
        let mut failed = Vec::new();
        for (name, action) in actions {
            action(second);
            if test_tmp::snapshot(dir.path()) != before
                || second.freeze.is_running()
                || second.tracks[0].view.kit_send.is_some()
            {
                failed.push(name);
            }
        }
        assert!(failed.is_empty(), "changed the song: {failed:?}");
        second.reset_to_blank_project();
        assert_eq!(test_tmp::snapshot(dir.path()), before, "New");
    });
}

#[test]
fn a_leftover_name_in_people_never_replaces_the_open_anyway_offer() {
    two_windows(|_, _, dir| {
        for name in [
            "x.json.123-456.tmp",
            "0123456789abcdef (conflicted copy).json",
        ] {
            dir.file(format!("people/{name}"), b"x");
        }
        let mut third = SlimphonicApp::for_test();
        third.save.marker.nonce = crate::app_state::random_id();
        third.open_project(dir.to_path_buf()).expect("opens");
        third.presence_settled();
        let notice = third.status.pinned().next().unwrap().1;
        assert!(notice.action.is_some(), "{}", notice.text);
    });
}

#[test]
fn a_people_file_judged_gone_is_deleted_but_a_rebooted_computers_waits_its_150_seconds() {
    crate::settings::with_temp_config_home(|| {
        let song = TestDir::new("slim_presence_gone");
        let mut owner = SlimphonicApp::for_test();
        owner.save_project_as(song.to_path_buf()).expect("save");
        owner.presence_settled();
        owner.leave_presence();
        let own = presence::Watch::default();
        for (nonce, host, boot_id) in [
            (1, "far".to_string(), "x".to_string()),
            (2, own.host.clone(), "an earlier boot".to_string()),
        ] {
            let mut watch = presence::Watch::default();
            (watch.host, watch.boot_id) = (host, boot_id);
            presence::write(song.path(), nonce, nonce, &mut watch).unwrap();
        }
        let mut app = SlimphonicApp::for_test();
        app.save.marker.nonce = crate::app_state::random_id();
        app.open_project(song.to_path_buf()).expect("opens");
        assert!(app.save.read_only.is_some());
        // (seconds, people files left): the 150 s rule deletes both, the second's own comes.
        for (secs, files) in [(0.0, 2), (149.0, 2), (155.0, 1)] {
            app.ui_time = secs;
            app.presence_settled();
            assert_eq!(people_files(&song), files, "at {secs} s");
        }
        assert!(app.save.read_only.is_none());
    });
}

#[test]
fn the_read_only_notice_stays_through_other_messages_and_a_dismissal_lasts() {
    two_windows(|_, second, _| {
        assert_eq!(second.status.pinned().count(), 1);
        second.status.warn("something else");
        second.status.clear();
        assert_eq!(
            second.status.pinned().count(),
            1,
            "pinned beside passing ones"
        );
        second.status.dismiss("presence");
        second.ui_time = presence::POLL_SECS;
        second.presence_settled();
        assert_eq!(
            second.status.pinned().count(),
            0,
            "not back at the next poll"
        );
        assert!(second.save.read_only.is_some());
        second.open_anyway();
        assert_eq!(second.status.pinned().count(), 0);
    });
}

#[test]
fn the_read_only_notice_goes_when_the_window_turns_writable() {
    two_windows(|_, second, _| {
        std::fs::remove_file(first_marker()).unwrap();
        second.ui_time = presence::POLL_SECS;
        second.presence_settled();
        assert!(second.save.read_only.is_none());
        assert_eq!(second.status.pinned().count(), 0);
    });
}

#[test]
fn the_collaboration_dialog_saves_a_typed_name_into_the_setting_and_my_people_file() {
    use eframe::egui::{Event, Key, ViewportId};
    two_windows(|first, _, dir| {
        let ctx = crate::fonts::context();
        let frame = |app: &mut SlimphonicApp, events| {
            crate::app_busy_tests::frame_on(app, &ctx, ViewportId::ROOT, None, events, |_| {});
        };
        let typed = || vec![Event::Text("Zed\u{7}".into())];
        let press = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let enter = press(Key::Enter);
        let before = crate::settings::person_name();
        // Escape closes without Save: nothing changes.
        first.dialogs.person_name = Some(before.clone());
        for events in [vec![], vec![], typed(), vec![press(Key::Escape)]] {
            frame(first, events);
        }
        assert!(first.dialogs.person_name.is_none());
        assert_eq!(crate::settings::person_name(), before);
        first.dialogs.person_name = Some(before.clone());
        first.save.pieces.changed = vec!["song.json".to_string()];
        first.take_listed_pieces();
        for events in [vec![], vec![], typed(), vec![enter], vec![]] {
            frame(first, events);
        }
        assert!(first.dialogs.person_name.is_none());
        let saved = crate::settings::person_name();
        assert!(saved.contains("Zed") && !saved.contains('\u{7}'), "{saved}");
        let file = std::fs::read_dir(dir.join("people"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert!(text.contains(&format!("\"name\":\"{saved}\"")), "{text}");
        // The held piece's lock file says the new name too.
        let locks = std::fs::read_dir(dir.join("locks"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let text = std::fs::read_to_string(locks.path()).unwrap();
        assert!(text.contains(&format!("\"name\":\"{saved}\"")), "{text}");
    });
}
