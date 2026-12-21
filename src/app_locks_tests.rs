//! Locks in the app (`app_locks.rs`): a piece is taken at its first edit, before the save, and
//! freed when the song is left, or when it has rested saved.

use crate::app_edit_gate_tests::{plant, OTHER};
use crate::app_pieces_watch_tests::{nudge, saved_song, Ids};
use crate::app_state::{ProjectHome, SaveTier};
use crate::collab::locks::{self, State};
use crate::edit_history::note_edit;
use crate::load_safety::LoadWarnings;
use crate::midi_clip::MidiNote;
use crate::midi_take::MidiTake;
use crate::project::pieces::{
    clip_notes_file, sound_file, sound_folder, Hash, PieceName, SONG_FILE,
};
use crate::project::presence::{self, Seen};
use crate::SlimphonicApp;
use eframe::App;
use test_tmp::TestDir;

/// A saved song held by this window: its people file is written and its first look taken.
pub(crate) fn writer(rig: &TestDir) -> (SlimphonicApp, Ids) {
    let (mut app, ids) = saved_song(rig);
    app.presence_settled();
    // The Save As named the content of every piece it wrote; these tests are about who holds.
    std::fs::remove_dir_all(rig.join("locks")).ok();
    (app.save.locks.file, app.save.locks.pending) = Default::default();
    (app, ids)
}

/// My lock file's entries as `(piece, generation, held)`.
fn entries(rig: &TestDir) -> Vec<(String, u64, bool)> {
    let mut found = locks::read(
        rig.path(),
        &mut Default::default(),
        &mut LoadWarnings::default(),
    );
    let file = found.pop_first().map(|(_, file)| file).unwrap_or_default();
    assert!(found.is_empty(), "one installation, one lock file");
    (file.pieces.into_iter())
        .map(|(piece, e)| (piece, e.generation, e.state == State::Held))
        .collect()
}

fn lock_bytes(rig: &TestDir) -> Vec<Vec<u8>> {
    let files = std::fs::read_dir(rig.join("locks"))
        .into_iter()
        .flatten()
        .flatten();
    files.map(|f| std::fs::read(f.path()).unwrap()).collect()
}

/// A tempo change: one edit of the Song piece, then the frame's look.
pub(crate) fn edit_song(app: &mut SlimphonicApp) {
    app.tempo_bpm += 1.0;
    note_edit();
    app.watch_pieces(false);
}

pub(crate) fn edit_sound(app: &mut SlimphonicApp, ids: &Ids) {
    nudge(app, ids.synth);
    note_edit();
    app.watch_pieces(false);
}

#[test]
fn the_first_edit_of_a_piece_takes_its_lock_before_the_save_and_a_later_edit_writes_nothing() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_edit");
        let (mut app, ids) = writer(&rig);
        let sound = sound_file(ids.synth);
        assert!(entries(&rig).is_empty());

        // No frame look between the edit and the autosave's save: the save looks first.
        nudge(&app, ids.synth);
        note_edit();
        app.save_project(SaveTier::Full).unwrap();
        assert_eq!(entries(&rig), [(sound, 1, true)]);

        // A piece my file as last written holds is not looked up: nothing is read or written.
        std::fs::remove_dir_all(rig.join("locks")).unwrap();
        edit_sound(&mut app, &ids);
        assert!(lock_bytes(&rig).is_empty(), "the same Sound again");

        // Another piece is: the folder is read and my file written, my memory deciding (the
        // deleted copy had the Sound; it comes back).
        edit_song(&mut app);
        assert_eq!(
            entries(&rig),
            [
                (SONG_FILE.to_string(), 1, true),
                (sound_file(ids.synth), 1, true)
            ]
        );
    });
}

#[test]
fn leaving_the_song_frees_every_piece_at_its_generation() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_leave");
        let (mut app, ids) = writer(&rig);
        let sound = sound_file(ids.synth);
        edit_sound(&mut app, &ids);
        edit_song(&mut app);
        let freed = |generation| {
            [
                (SONG_FILE.to_string(), generation, false),
                (sound.clone(), generation, false),
            ]
        };
        app.leave_presence();
        assert_eq!(entries(&rig), freed(1));

        // The song is opened again (a heartbeat writes the people file) and one piece edited.
        let reopen = |app: &mut SlimphonicApp| {
            app.ui_time += presence::HEARTBEAT_SECS;
            app.presence_settled();
        };
        reopen(&mut app);
        edit_song(&mut app);
        let mut expected = entries(&rig);
        assert_eq!(expected[0], (SONG_FILE.to_string(), 2, true));

        // A held entry of mine that this visit never edited is freed too.
        app.leave_presence();
        let me = crate::settings::load_collaborator_id().unwrap();
        let mut files = locks::read(rig.path(), &mut Default::default(), &mut Default::default());
        let mine = files.get_mut(&me).unwrap();
        mine.pieces.get_mut(&sound).unwrap().state = State::Held;
        locks::write(rig.path(), me, mine).unwrap();
        reopen(&mut app);
        app.leave_presence();
        expected[0].2 = false;
        assert_eq!(entries(&rig), expected);

        // A plain close goes through `on_exit` alone.
        reopen(&mut app);
        edit_sound(&mut app, &ids);
        assert!(entries(&rig).iter().any(|e| e.2));
        app.on_exit(None);
        assert!(entries(&rig).iter().all(|e| !e.2));
        assert_eq!(std::fs::read_dir(rig.join("people")).unwrap().count(), 0);
    });
}

#[test]
fn only_the_writer_of_a_saved_song_takes() {
    crate::settings::with_temp_config_home(|| {
        // A package's working folder is looked at, and nothing in it is taken.
        let rig = TestDir::new("locks_package");
        let (mut app, _) = writer(&rig);
        let working = app.save.home.dir().to_path_buf();
        app.save.home = ProjectHome::Package {
            package: working.with_extension("slim"),
            working,
        };
        edit_song(&mut app);
        assert!(lock_bytes(&rig).is_empty());
        // What a read-only window edits is taken when it becomes the writer.
        let rig = TestDir::new("locks_open_anyway");
        let (mut app, _) = writer(&rig);
        app.save.pieces = Default::default();
        app.save.read_only = Some(Seen::Open("elsewhere".into()));
        app.watch_pieces(false);
        edit_song(&mut app);
        assert!(lock_bytes(&rig).is_empty());
        app.open_anyway();
        app.watch_pieces(false);
        assert_eq!(entries(&rig), [(SONG_FILE.to_string(), 1, true)]);
    });
}

/// `secs` of rest, then the pass that gives pieces back.
pub(crate) fn rest_after(app: &mut SlimphonicApp, secs: f64) {
    app.ui_time += secs;
    app.rest_pieces(app.change_pair());
}

#[test]
fn a_piece_rests_after_two_minutes_once_it_is_saved() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_rest");
        let (mut app, ids) = writer(&rig);
        let (sound, song) = (sound_file(ids.synth), SONG_FILE.to_string());
        app.ui_time = 1.0;
        edit_sound(&mut app, &ids);
        // Not saved, or saved by the Model tier only: held however long.
        rest_after(&mut app, 1000.0);
        app.save_project(SaveTier::Model).unwrap();
        rest_after(&mut app, 1000.0);
        assert_eq!(entries(&rig), [(sound.clone(), 1, true)]);

        edit_sound(&mut app, &ids);
        app.save_project(SaveTier::Full).unwrap();
        rest_after(&mut app, 119.0);
        assert_eq!(entries(&rig), [(sound.clone(), 1, true)]);
        rest_after(&mut app, 2.0);
        assert_eq!(entries(&rig), [(sound.clone(), 1, false)]);

        // Edited again: taken again, one generation higher.
        edit_sound(&mut app, &ids);
        assert_eq!(entries(&rig), [(sound.clone(), 2, true)]);
        app.save_project(SaveTier::Full).unwrap();
        // One piece rests while another was just edited.
        rest_after(&mut app, 100.0);
        edit_song(&mut app);
        app.save_project(SaveTier::Full).unwrap();
        rest_after(&mut app, 25.0);
        assert_eq!(
            entries(&rig),
            [(song.clone(), 1, true), (sound.clone(), 2, false)]
        );

        // A Save As does not count as the song's own save.
        app.ui_time += 1.0;
        edit_sound(&mut app, &ids);
        let id = app.save.project_id;
        app.save_project_from(SaveTier::Full, Some((rig.path(), id)))
            .unwrap();
        rest_after(&mut app, 1000.0);
        assert_eq!(entries(&rig), [(song, 1, false), (sound.clone(), 3, true)]);
        // A piece listed after the save that wrote it, with nothing left to save, rests too.
        edit_sound(&mut app, &ids);
        app.save_project(SaveTier::Full).unwrap();
        rest_after(&mut app, 10.0);
        app.save.pieces.changed = vec![sound.clone()];
        app.take_listed_pieces();
        rest_after(&mut app, 121.0);
        assert_eq!(entries(&rig)[1], (sound, 3, false));
    });
}

#[test]
fn an_open_editor_keeps_its_piece_until_two_minutes_after_it_closes() {
    crate::settings::with_temp_config_home(|| {
        // The window's name, the edit of its piece and its flag (the synth is track 1).
        type Case = (
            &'static str,
            fn(&mut SlimphonicApp, &Ids),
            fn(&mut SlimphonicApp, bool),
        );
        let tempo_clip = |app: &mut SlimphonicApp, _: &Ids| {
            app.add_tempo_clip_at(0.0);
            app.watch_pieces(false);
        };
        let cases: [Case; 3] = [
            ("instrument", edit_sound, |app, on| {
                app.tracks[1].view.show_editor = on
            }),
            ("bus", edit_sound, |app, on| {
                app.tracks[1].view.show_bus_window = on
            }),
            ("tempo", tempo_clip, |app, on| {
                app.automation_library[0].show_editor = on
            }),
        ];
        for (name, edit, window) in cases {
            let rig = TestDir::new(&format!("locks_rest_{name}"));
            let (mut app, ids) = writer(&rig);
            app.ui_time = 1.0;
            edit(&mut app, &ids);
            window(&mut app, true);
            app.save_project(SaveTier::Full).unwrap();
            rest_after(&mut app, 1000.0);
            // (The tempo clip's own Lane and Clip pieces rest: only the Song stays.)
            assert!(entries(&rig).iter().any(|e| e.2), "{name} open");
            // Closed, and no save after: two minutes later the piece rests.
            window(&mut app, false);
            rest_after(&mut app, 119.0);
            assert!(entries(&rig).iter().any(|e| e.2), "{name} closed 119 s");
            rest_after(&mut app, 2.0);
            assert!(entries(&rig).iter().all(|e| !e.2), "{name} closed 121 s");
        }
    });
}

#[test]
fn nothing_rests_while_recording_or_when_the_save_failed() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_rest_blocked");
        let (mut app, ids) = writer(&rig);
        let sound = sound_file(ids.synth);
        let states = || -> std::collections::BTreeSet<_> {
            let files = std::fs::read_dir(rig.join(sound_folder(ids.synth))).unwrap();
            files.flatten().map(|f| f.file_name()).collect()
        };
        app.ui_time = 1.0;
        edit_sound(&mut app, &ids);
        app.save_project(SaveTier::Full).unwrap();
        (app.recording, app.playing) = (true, true);
        rest_after(&mut app, 1000.0);
        assert_eq!(entries(&rig), [(sound.clone(), 1, true)]);
        app.recording = false;
        rest_after(&mut app, 1.0);
        assert_eq!(entries(&rig), [(sound.clone(), 1, false)]);

        // An edit writes a state file the folder lacks: learn its name, edit back, then put a
        // folder in the file's place. The write fails and the save goes on without it.
        let known = states();
        edit_sound(&mut app, &ids);
        app.save_project(SaveTier::Full).unwrap();
        let new = states().difference(&known).next().cloned().unwrap();
        edit_sound(&mut app, &ids);
        app.save_project(SaveTier::Full).unwrap();
        let blocker = rig.join(sound_folder(ids.synth)).join(new);
        std::fs::create_dir(&blocker).unwrap();
        app.ui_time += 1.0;
        edit_sound(&mut app, &ids);
        app.save_project(SaveTier::Full).unwrap();
        rest_after(&mut app, 1000.0);
        assert_eq!(entries(&rig), [(sound.clone(), 2, true)]);
        std::fs::remove_dir(&blocker).unwrap();
        app.save_project(SaveTier::Full).unwrap();
        rest_after(&mut app, 1.0);
        assert_eq!(entries(&rig), [(sound, 2, false)]);
    });
}

/// An edit whose lock could not be written is locked as soon as it can be, with no further edit.
#[test]
fn a_failed_lock_write_is_tried_again_for_the_same_pieces() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_retry");
        let (mut app, ids) = writer(&rig);
        // A file where the folder goes: nothing can be written.
        std::fs::write(rig.join("locks"), b"x").unwrap();
        edit_sound(&mut app, &ids);
        std::fs::remove_file(rig.join("locks")).unwrap();
        app.publish_recording();
        assert!(entries(&rig).is_empty(), "not at every frame");
        app.ui_time += presence::POLL_SECS;
        app.publish_recording();
        assert_eq!(entries(&rig), [(sound_file(ids.synth), 1, true)]);
    });
}

#[test]
fn locks_a_crash_left_rest_too() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_rest_crash");
        let (mut first, ids) = writer(&rig);
        let sound = sound_file(ids.synth);
        // The first window dies holding the Sound: its file says held.
        edit_sound(&mut first, &ids);
        first.leave_presence();
        let me = crate::settings::load_collaborator_id().unwrap();
        let mut files = locks::read(rig.path(), &mut Default::default(), &mut Default::default());
        let mine = files.get_mut(&me).unwrap();
        mine.pieces.get_mut(&sound).unwrap().state = State::Held;
        locks::write(rig.path(), me, mine).unwrap();

        let mut app = SlimphonicApp::for_test();
        app.save.marker.nonce = crate::app_state::random_id();
        app.open_project(rig.to_path_buf()).expect("opens");
        app.presence_settled();
        app.watch_pieces(false);
        rest_after(&mut app, 119.0);
        assert_eq!(entries(&rig), [(sound.clone(), 1, true)]);
        rest_after(&mut app, 2.0);
        assert_eq!(entries(&rig), [(sound.clone(), 1, false)]);

        // An edit made while read-only is not on disk when this window becomes the writer.
        app.ui_time += 1.0;
        app.leave_presence();
        app.open_project(rig.to_path_buf()).expect("opens");
        app.leave_presence();
        app.save.read_only = Some(Seen::Open("on studio-pc".into()));
        app.watch_pieces(false);
        nudge(&app, ids.synth);
        note_edit();
        app.open_anyway();
        app.watch_pieces(false);
        rest_after(&mut app, 1000.0);
        assert_eq!(entries(&rig), [(sound.clone(), 2, true)]);
        app.save_project(SaveTier::Full).unwrap();
        rest_after(&mut app, 121.0);
        assert_eq!(entries(&rig), [(sound, 2, false)]);
    });
}

/// The bytes of `files` in the song folder.
fn on_disk(rig: &TestDir, files: &[String]) -> Vec<Vec<u8>> {
    files
        .iter()
        .map(|f| std::fs::read(rig.join(f)).unwrap())
        .collect()
}

/// The pinned notice that changes are not saved.
fn pinned(app: &SlimphonicApp) -> Option<String> {
    app.status.pinned().next().map(|(_, n)| n.text.clone())
}

fn said(app: &SlimphonicApp, piece: PieceName) -> Option<String> {
    Some(format!(
        "{}: your change to it is not saved",
        app.edit_refusal(piece)?
    ))
}

#[test]
fn a_save_leaves_a_piece_another_holds_unwritten_and_keeps_saying_so() {
    type Row = (&'static str, fn(&mut SlimphonicApp) -> PieceName);
    let rows: [Row; 6] = [
        ("the Song", |app| {
            app.tempo_bpm = 99.0;
            PieceName::Song
        }),
        ("the Master", |app| {
            app.master_volume = 50.0;
            PieceName::Master
        }),
        ("a Sound", |app| {
            app.tracks[0].muted = true;
            PieceName::Sound(app.tracks[0].id)
        }),
        // Saved, then deleted: its tombstone would overwrite what another has taken since.
        ("a deleted track's Sound", |app| {
            let id = app.tracks[0].id;
            app.delete_tracks(&[id], false);
            PieceName::Sound(id)
        }),
        ("a Lane", |app| {
            app.rename_tracks(&[0], "Renamed");
            PieceName::Lane(app.tracks[0].id)
        }),
        ("a Clip and its .mid", |app| {
            app.midi_library[0].notes.push(MidiNote {
                id: 1,
                note: 60,
                start_beat: 0.0,
                length_beats: 1.0,
                velocity: 90,
                release_velocity: 64,
                expressions: Vec::new(),
            });
            PieceName::Clip(app.midi_library[0].id)
        }),
    ];
    crate::settings::with_temp_config_home(|| {
        for tier in [SaveTier::Manual, SaveTier::Full] {
            for (what, edit) in rows {
                let rig = TestDir::new("locks_not_mine");
                let (mut app, ids) = writer(&rig);
                let piece = edit(&mut app);
                plant(&rig, piece, State::Held);
                app.reread_others();
                (app.tracks.iter_mut().find(|t| t.id == ids.synth).unwrap()).muted = true;
                note_edit();
                let mut held = vec![piece.file()];
                if let PieceName::Clip(id) = piece {
                    held.push(clip_notes_file(id));
                }
                let (theirs, rest) = (
                    on_disk(&rig, &held),
                    on_disk(&rig, &[sound_file(ids.synth)]),
                );

                app.save_project(tier).unwrap();
                assert_eq!(on_disk(&rig, &held), theirs, "{what} {tier:?}: B's bytes");
                assert_ne!(
                    on_disk(&rig, &[sound_file(ids.synth)]),
                    rest,
                    "{what}: the rest"
                );
                assert_eq!(pinned(&app), said(&app, piece), "{what}");
                app.save_project(tier).unwrap();
                assert_eq!(pinned(&app), said(&app, piece), "{what}: still said");
                assert_eq!(on_disk(&rig, &held), theirs, "{what}: still B's");
            }
        }
    });
}

#[test]
fn a_tie_of_generations_ends_my_writing_of_the_piece_before_the_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_tie");
        let (mut app, _) = writer(&rig);
        edit_song(&mut app);
        // The other (a lower id than mine) took the Song at the same generation.
        plant(&rig, PieceName::Song, State::Held);
        let theirs = on_disk(&rig, &[SONG_FILE.to_string()]);
        app.ui_time += presence::POLL_SECS;
        edit_song(&mut app);
        app.save_project(SaveTier::Full).unwrap();
        assert_eq!(on_disk(&rig, &[SONG_FILE.to_string()]), theirs);
        assert!(!app.save.locks.file.holds(SONG_FILE), "my entry is beaten");
        assert_eq!(pinned(&app), said(&app, PieceName::Song));
    });
}

#[test]
fn a_piece_that_diverged_stays_unwritten_and_refuses_edits_when_it_is_freed() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_diverged");
        let (mut app, _) = writer(&rig);
        let song = [SONG_FILE.to_string()];
        let mine = on_disk(&rig, &song);
        plant(&rig, PieceName::Song, State::Held);
        app.reread_others();
        app.tempo_bpm = 98.0;
        note_edit();
        app.save_project(SaveTier::Full).unwrap();
        plant(&rig, PieceName::Song, State::Free);
        app.reread_others();
        assert!(app.save.locks.others.is_empty());
        app.tempo_bpm = 97.0;
        note_edit();
        app.save_project(SaveTier::Full).unwrap();
        assert_eq!(on_disk(&rig, &song), mine, "freed, still not written");
        let text = "Your change to the Song settings is not saved";
        assert_eq!(app.edit_refusal(PieceName::Song).as_deref(), Some(text));
        assert_eq!(pinned(&app).as_deref(), Some(text));
        // Leaving frees it (the solo save writes what changed: `a_knob_move_rewrites_one_sound_
        // piece_and_nothing_else`).
        app.leave_presence();
        assert!(app.save.locks.diverged.is_empty() && pinned(&app).is_none());
    });
}

#[test]
fn a_diverged_piece_leaves_when_my_change_is_undone_or_the_folder_reopens() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_diverged_leaves");
        let (mut app, _) = writer(&rig);
        let start = app.tempo_bpm;
        // What a save wrote is what an undone change compares with.
        app.save_project(SaveTier::Full).unwrap();
        plant(&rig, PieceName::Song, State::Held);
        app.reread_others();
        for leave in [0, 1] {
            app.ui_time += 1.0;
            app.tempo_bpm = 99.0;
            note_edit();
            app.save_project(SaveTier::Full).unwrap();
            assert_eq!(app.save.locks.diverged.len(), 1, "{leave}");
            if leave == 0 {
                app.ui_time += 1.0;
                app.tempo_bpm = start;
                note_edit();
                app.save_project(SaveTier::Full).unwrap();
            } else {
                app.reopen_keeping_home(rig.to_path_buf()).unwrap();
            }
            assert!(app.save.locks.diverged.is_empty(), "{leave}");
            assert!(pinned(&app).is_none(), "{leave}: {:?}", pinned(&app));
        }
    });
}

#[test]
fn only_an_edit_since_the_last_whole_save_makes_a_skipped_piece_diverge() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_playback");
        let (mut app, _) = writer(&rig);
        let skipped = std::collections::HashSet::from([PieceName::Master]);
        // Playback alone changed the bytes: no look listed the piece.
        app.note_diverged(&skipped);
        assert!(app.save.locks.diverged.is_empty());
        app.save.saved_at = 1.0;
        let edited = |edited| crate::collab::locks::Touched { edited, used: 0.0 };
        app.save
            .locks
            .touched
            .insert(PieceName::Master.file(), edited(0.5));
        app.note_diverged(&skipped);
        assert!(app.save.locks.diverged.is_empty(), "edited before the save");
        app.save
            .locks
            .touched
            .insert(PieceName::Master.file(), edited(2.0));
        app.note_diverged(&skipped);
        assert_eq!(app.save.locks.diverged.len(), 1);
    });
}

fn set_aside(app: &SlimphonicApp) -> Vec<crate::app_versions::Version> {
    let all = app.list_versions();
    let kept = all.into_iter();
    kept.filter(|v| v.why == crate::app_versions::VersionWhy::SetAside)
        .collect()
}

/// The file another changed under me: its bytes with one more at the end.
fn change_outside(rig: &TestDir, file: &str) -> Vec<u8> {
    let theirs = [std::fs::read(rig.join(file)).unwrap(), b"\n".to_vec()].concat();
    std::fs::write(rig.join(file), &theirs).unwrap();
    theirs
}

#[test]
fn a_file_that_changed_under_me_is_kept_as_one_version_before_my_save_writes_over_it() {
    type Row = (
        &'static str,
        fn(&mut SlimphonicApp, &Ids) -> PieceName,
        bool,
    );
    let clip_note: fn(&mut SlimphonicApp, &Ids) -> PieceName = |app, _| {
        app.midi_library[0].notes.push(MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 90,
            release_velocity: 64,
            expressions: Vec::new(),
        });
        PieceName::Clip(app.midi_library[0].id)
    };
    let rows: [Row; 6] = [
        (
            "the Song",
            |app, _| {
                app.tempo_bpm += 1.0;
                PieceName::Song
            },
            false,
        ),
        (
            "the Master",
            |app, _| {
                app.master_volume = 50.0;
                PieceName::Master
            },
            false,
        ),
        (
            "a Sound",
            |app, ids| {
                nudge(app, ids.synth);
                PieceName::Sound(ids.synth)
            },
            false,
        ),
        (
            "a Lane",
            |app, _| {
                app.rename_tracks(&[0], "Renamed");
                PieceName::Lane(app.tracks[0].id)
            },
            false,
        ),
        ("a clip's piece", clip_note, false),
        ("a clip's .mid", clip_note, true),
    ];
    crate::settings::with_temp_config_home(|| {
        for (what, edit, notes) in rows {
            let rig = TestDir::new("locks_set_aside");
            let (mut app, ids) = writer(&rig);
            let piece = edit(&mut app, &ids);
            note_edit();
            app.watch_pieces(false);
            let file = match piece {
                PieceName::Clip(id) if notes => clip_notes_file(id),
                _ => piece.file(),
            };
            let theirs = change_outside(&rig, &file);

            app.save_project(SaveTier::Full).unwrap();
            let asides = set_aside(&app);
            assert_eq!(asides.len(), 1, "{what}");
            assert!(asides[0].label().starts_with("Set aside"), "{what}");
            assert_eq!(std::fs::read(asides[0].path.join(&file)).unwrap(), theirs);
            assert_ne!(
                on_disk(&rig, std::slice::from_ref(&file))[0],
                theirs,
                "{what}: mine"
            );
            let notice = pinned(&app).unwrap_or_default();
            assert!(
                notice.contains("changed outside this window"),
                "{what}: {notice}"
            );
            app.save_project(SaveTier::Full).unwrap();
            assert_eq!(set_aside(&app).len(), 1, "{what}: a second save makes none");
        }
    });
}

#[test]
fn a_moved_sound_that_playback_alone_changed_stays_as_it_is_with_the_state_it_names() {
    crate::settings::with_temp_config_home(|| {
        for held in [false, true] {
            let rig = TestDir::new("locks_playback_moved");
            let (mut app, ids) = writer(&rig);
            let piece = PieceName::Sound(ids.synth);
            if held {
                plant(&rig, piece, State::Held);
                app.reread_others();
            }
            // Playback alone changed the Sound's bytes, no look listed it: the bytes I would
            // write are no longer the ones I know.
            app.save.autosave.written.learn(
                rig.join(piece.file()),
                crate::project::pieces::Hash::UNREADABLE,
            );
            if held {
                app.save_project(SaveTier::Full).unwrap();
            }
            // The other's Sound names a state file this session knows and my pieces do not.
            let name = format!("{}.clapstate", "a".repeat(64));
            let state = format!("{}/{name}", sound_folder(ids.synth));
            std::fs::write(rig.join(&state), b"state").unwrap();
            app.save.autosave.known_state.insert(state.clone().into());
            let mut json: serde_json::Value =
                serde_json::from_slice(&std::fs::read(rig.join(piece.file())).unwrap()).unwrap();
            json["manifest"][&name] = "x".into();
            let theirs = serde_json::to_vec(&json).unwrap();
            std::fs::write(rig.join(piece.file()), &theirs).unwrap();
            if held {
                plant(&rig, piece, State::Free);
                app.reread_others();
            }
            // No version can name the file: only the disk's Sound does.
            std::fs::remove_file(rig.join(SONG_FILE)).unwrap();
            std::fs::remove_dir_all(rig.join("versions")).unwrap();
            app.save_project(SaveTier::Full).unwrap();
            assert_eq!(on_disk(&rig, &[piece.file()]), [theirs], "held {held}");
            assert!(
                rig.join(&state).is_file(),
                "held {held}: the state it names"
            );
            assert!(set_aside(&app).is_empty(), "held {held}");
        }
    });
}

#[test]
fn after_a_failed_revert_the_next_save_writes_every_piece_and_sets_nothing_aside() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_failed_revert");
        let (mut app, ids) = writer(&rig);
        // What a Revert whose copy failed leaves: the folder's files are not known.
        app.save.autosave.written.clear();
        let sound = sound_file(ids.synth);
        let theirs = change_outside(&rig, &sound);
        // That save stops after the first files (a folder stands where a clip goes) and is retried.
        let clip = rig.join(PieceName::Clip(app.midi_library[0].id).file());
        std::fs::rename(&clip, rig.join("aside")).unwrap();
        std::fs::create_dir(&clip).unwrap();
        assert!(app.save_project(SaveTier::Full).is_err());
        std::fs::remove_dir(&clip).unwrap();
        app.save_project(SaveTier::Full).unwrap();
        assert_ne!(on_disk(&rig, &[sound]), [theirs]);
        assert!(set_aside(&app).is_empty() && pinned(&app).is_none());
    });
}

#[test]
fn a_save_still_works_when_there_is_no_song_file_to_copy_a_version_from() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_no_song");
        let (mut app, ids) = writer(&rig);
        edit_sound(&mut app, &ids);
        let sound = sound_file(ids.synth);
        let theirs = change_outside(&rig, &sound);
        std::fs::remove_file(rig.join(SONG_FILE)).unwrap();
        app.save_project(SaveTier::Full).unwrap();
        assert_ne!(on_disk(&rig, &[sound]), [theirs], "mine is written");
        assert!(set_aside(&app).is_empty());
    });
}

/// My generation of `piece` in the folder's lock files, and who decides it.
fn decided(rig: &TestDir, me: u64, piece: PieceName) -> (u64, locks::Holder) {
    let files = locks::read(rig.path(), &mut Default::default(), &mut Default::default());
    let generation = files[&me].pieces[&piece.file()].generation;
    (generation, locks::holder(&piece.file(), me, &files))
}

#[test]
fn taking_over_a_held_piece_gives_me_the_next_generation_and_my_save_sets_the_holders_aside() {
    type Row = (&'static str, fn(&mut SlimphonicApp, &Ids) -> PieceName);
    let rows: [Row; 5] = [
        ("a Clip", |app, _| {
            app.midi_library[0].notes.push(MidiNote {
                id: 1,
                note: 60,
                start_beat: 0.0,
                length_beats: 1.0,
                velocity: 90,
                release_velocity: 64,
                expressions: Vec::new(),
            });
            PieceName::Clip(app.midi_library[0].id)
        }),
        ("the Song", |app, _| {
            app.tempo_bpm += 1.0;
            PieceName::Song
        }),
        ("the Master", |app, _| {
            app.master_volume = 50.0;
            PieceName::Master
        }),
        ("a Sound", |app, ids| {
            nudge(app, ids.synth);
            PieceName::Sound(ids.synth)
        }),
        ("a Lane", |app, _| {
            app.tracks[0].name = "Renamed".into();
            PieceName::Lane(app.tracks[0].id)
        }),
    ];
    crate::settings::with_temp_config_home(|| {
        for (what, edit) in rows {
            for diverged in [false, true] {
                let rig = TestDir::new("locks_take_over");
                let (mut app, ids) = writer(&rig);
                app.save_project(SaveTier::Full).unwrap();
                let piece = edit(&mut app, &ids);
                // The other holds the piece and wrote a newer one; either my change is saved
                // (the disk is what I know) or it stays unwritten.
                if !diverged {
                    note_edit();
                    app.save_project(SaveTier::Full).unwrap();
                }
                plant(&rig, piece, State::Held);
                app.reread_others();
                if diverged {
                    app.ui_time += 1.0;
                    note_edit();
                    app.save_project(SaveTier::Full).unwrap();
                    assert!(app.save.locks.diverged.contains(&piece), "{what}");
                }
                // A clip's notes are a file of their own, the holder's too.
                let mut files = vec![piece.file()];
                if let PieceName::Clip(id) = piece {
                    files.push(clip_notes_file(id));
                }
                let theirs: Vec<_> = files.iter().map(|f| change_outside(&rig, f)).collect();

                app.take_over(&[piece]);
                let (generation, holder) = decided(&rig, app.save.locks.me(), piece);
                assert_eq!((generation, holder), (2, locks::Holder::Me), "{what}");
                assert!(!app.refuse_if_held(piece), "{what}: I may edit");
                assert!(app.save.locks.diverged.is_empty(), "{what}");

                // The autosave comes by itself: the take-over made the song count as changed.
                let pair = app.change_pair();
                app.autosave_tick(pair);
                app.ui_time += 60.0;
                app.autosave_tick(pair);
                let asides = set_aside(&app);
                assert_eq!(asides.len(), 1, "{what} {diverged}");
                for (file, theirs) in files.iter().zip(&theirs) {
                    let kept = std::fs::read(asides[0].path.join(file)).unwrap();
                    assert_eq!(&kept, theirs, "{what}: {file}");
                    let mine = std::fs::read(rig.join(file)).unwrap();
                    assert_ne!(&mine, theirs, "{what}: {file} is written");
                }
            }
        }
    });
}

#[test]
fn taking_over_one_half_of_a_track_its_holder_deleted_takes_the_other_half_too() {
    let halves: [fn(u64) -> PieceName; 2] = [PieceName::Sound, PieceName::Lane];
    crate::settings::with_temp_config_home(|| {
        for (k, half) in halves.into_iter().enumerate() {
            let rig = TestDir::new("locks_deleted_track");
            let (mut app, _) = writer(&rig);
            let id = app.tracks[0].id;
            for piece in [PieceName::Sound(id), PieceName::Lane(id)] {
                let file = rig.join(piece.file());
                let tombstone = crate::project::pieces::tombstone(&std::fs::read(&file).unwrap());
                std::fs::write(file, tombstone.unwrap()).unwrap();
            }
            plant(&rig, half(id), State::Held);
            app.reread_others();
            // Without a known holder the line names the part asked for, not its twin.
            let known = k == 0;
            if !known {
                app.save.locks.others.clear();
            }
            app.take_over(&[half(id)]);
            let me = app.save.locks.me();
            for piece in [PieceName::Sound(id), PieceName::Lane(id)] {
                let holder = locks::holder(&piece.file(), me, &read_locks(&rig));
                assert_eq!(holder, locks::Holder::Me, "{piece:?}");
            }
            let said = app.status.text().unwrap_or_default();
            let expected = if known {
                "You now hold 2 parts that".to_string()
            } else {
                format!("You now hold {}", app.piece_label(half(id)))
            };
            assert!(said.starts_with(&expected), "asked for one: {said}");
        }
    });
}

/// `OTHER` (host "studio-pc", there or not) holds `held`; a third installation holds the Master.
pub(crate) fn plant_holders(dir: &std::path::Path, held: &[PieceName], there: bool) {
    let held_entry = locks::Entry {
        generation: 1,
        state: State::Held,
        ..Default::default()
    };
    let file = |host: &str, pieces: &[PieceName]| locks::LockFile {
        host: host.into(),
        pieces: pieces
            .iter()
            .map(|p| (p.file(), held_entry.clone()))
            .collect(),
        ..Default::default()
    };
    locks::write(dir, OTHER, &file("studio-pc", held)).unwrap();
    locks::write(dir, OTHER + 1, &file("laptop", &[PieceName::Master])).unwrap();
    if there {
        let mut watch = presence::Watch::default();
        watch.host = "studio-pc".into();
        presence::write(dir, OTHER, OTHER, &mut watch).unwrap();
    }
}

#[test]
fn a_gone_holder_of_several_pieces_offers_everything_and_the_others_ask_as_before() {
    use crate::app_state::StatusAction;
    use crate::ui::widgets::modal_tests::Screen;
    // (the holder is there, how many pieces it holds, the button, pieces of mine afterwards)
    let rows = [
        (false, 3, "Take over everything", 3),
        (false, 3, "Take over only this", 1),
        (false, 3, "Cancel", 0),
        (true, 3, "Take over", 1),
        (false, 1, "Take over", 1),
    ];
    crate::settings::with_temp_config_home(|| {
        for (there, count, button, mine) in rows {
            let rig = TestDir::new("locks_take_over_everything");
            let (mut app, _) = writer(&rig);
            let lane = PieceName::Lane(app.tracks[0].id);
            let held = [lane, PieceName::Song, PieceName::Sound(app.tracks[0].id)];
            plant_holders(rig.path(), &held[..count], there);
            app.reread_others();
            app.apply_status_action(StatusAction::TakeOver(lane));
            let screen = Screen::new();
            let mut draw = |ui: &mut eframe::egui::Ui| app.draw_take_over_question(ui.ctx());
            screen.settle(&mut draw);
            let extra = !screen
                .centres_of("Take over everything", &mut draw)
                .is_empty();
            assert_eq!(extra, !there && count > 1, "{there} {count}");
            screen.click_lowest_text(button, &mut draw);
            let me = app.save.locks.me();
            let files = read_locks(&rig);
            let mine_now = (held.iter())
                .filter(|p| locks::holder(&p.file(), me, &files) == locks::Holder::Me)
                .count();
            assert_eq!(mine_now, mine, "{there} {count} {button}");
            // Another installation's piece stays its own.
            let master = locks::holder(&PieceName::Master.file(), me, &files);
            assert_eq!(master, locks::Holder::Other(OTHER + 1), "{button}");
            if button == "Take over everything" {
                let said = "You now hold 3 parts that studio-pc held";
                assert_eq!(app.status.text(), Some(said));
            }
        }
    });
}

#[test]
fn the_question_keeps_its_buttons_when_the_holder_frees_its_pieces_behind_it() {
    use crate::app_state::StatusAction;
    use crate::ui::widgets::modal_tests::Screen;
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_question_holder_frees");
        let (mut app, _) = writer(&rig);
        let lane = PieceName::Lane(app.tracks[0].id);
        plant_holders(rig.path(), &[lane, PieceName::Song], false);
        app.reread_others();
        app.apply_status_action(StatusAction::TakeOver(lane));
        plant_holders(rig.path(), &[], false);
        app.reread_others();
        let screen = Screen::new();
        let mut draw = |ui: &mut eframe::egui::Ui| app.draw_take_over_question(ui.ctx());
        screen.settle(&mut draw);
        screen.click_lowest_text("Cancel", &mut draw);
        let files = read_locks(&rig);
        let holder = locks::holder(&lane.file(), app.save.locks.me(), &files);
        assert_eq!(holder, locks::Holder::Free);
    });
}

#[test]
fn the_pinned_notice_offers_take_over_and_returns_after_cancel() {
    use crate::app_state::StatusAction;
    use crate::ui::widgets::modal_tests::Screen;
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_notice_button");
        let mut app = unwritten_song(&rig);
        app.save_project(SaveTier::Full).unwrap();
        let offered = StatusAction::TakeOver(PieceName::Song);
        assert_eq!(app.status.pinned().next().unwrap().1.action, Some(offered));
        // The click takes the notice it sat on away, then acts; Cancel puts it back.
        let key = app.status.pinned().next().unwrap().0;
        app.status.unpin(key);
        app.apply_status_action(offered);
        let screen = Screen::new();
        let mut draw = |ui: &mut eframe::egui::Ui| app.draw_take_over_question(ui.ctx());
        screen.settle(&mut draw);
        screen.click_lowest_text("Cancel", &mut draw);
        assert_eq!(app.status.pinned().next().unwrap().1.action, Some(offered));
    });
}

#[test]
fn the_status_lines_take_over_pill_asks_once_and_cancel_changes_nothing() {
    use crate::app_state::StatusAction;
    use crate::ui::widgets::modal_tests::Screen;
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_take_over_button");
        let (mut app, _) = writer(&rig);
        plant(&rig, PieceName::Song, State::Held);
        app.reread_others();
        assert!(app.refuse_if_held(PieceName::Song));
        let offered = app.status.notice().and_then(|n| n.action);
        assert_eq!(offered, Some(StatusAction::TakeOver(PieceName::Song)));
        let screen = Screen::new();
        for take in [false, true] {
            // The click on the pill clears its notice, then acts.
            app.status.clear();
            app.apply_status_action(offered.unwrap());
            let mut draw = |ui: &mut eframe::egui::Ui| app.draw_take_over_question(ui.ctx());
            screen.settle(&mut draw);
            screen.click_lowest_text(if take { "Take over" } else { "Cancel" }, &mut draw);
            assert_eq!(app.dialogs.take_over_question, None, "take {take}");
            assert_eq!(app.save.locks.others.is_empty(), take);
        }
        assert_eq!(app.status.text(), Some("You now hold the song"));
    });
}

#[test]
fn a_freed_diverged_piece_refuses_edits_like_a_held_one() {
    use crate::lane_owner::LaneOwner;
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_diverged_gate");
        let (mut app, _) = writer(&rig);
        let lane = PieceName::Lane(app.tracks[0].id);
        let clip = PieceName::Clip(app.midi_library[0].id);
        app.save.locks.diverged.extend([lane, clip]);
        let kept = app.editable_of(vec![0], |_| LaneOwner::Track(0), false);
        assert!(kept.is_empty(), "the Lane's placements");
        assert!(app.refuse_if_any_clip_held(), "a sort rewrites every clip");
        // The Tracks pane's lane cover and the set drag's preview ask the same method.
        assert!(app.save.locks.refuses(lane));
    });
}

#[test]
fn a_running_take_flags_my_lane_at_once_and_the_flag_goes_when_the_take_ends() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_recording");
        let (mut app, _) = writer(&rig);
        let lane = app.tracks[0].id;
        let flagged = || {
            read_locks(&rig)
                .values()
                .any(|f| !f.flags_are(&Default::default()))
        };
        let take = MidiTake::start(lane, 0.0, 0.0, std::iter::empty());
        app.takes.midi_takes.insert(lane, take);
        app.publish_recording();
        assert!(flagged());
        assert_eq!(entries(&rig), [(PieceName::Lane(lane).file(), 1, true)]);
        app.takes.midi_takes.clear();
        app.publish_recording();
        assert!(!flagged());
    });
}

#[test]
fn a_lane_cannot_be_taken_over_while_its_holder_records_and_is_there() {
    // (the holder is recording, the holder's computer has the song open, the take-over works)
    let rows = [
        (true, true, false),
        (false, true, true),
        (true, false, true),
    ];
    crate::settings::with_temp_config_home(|| {
        for (recording, present, works) in rows {
            let rig = TestDir::new("locks_recording_take_over");
            let (mut app, _) = writer(&rig);
            let lane = PieceName::Lane(app.tracks[0].id);
            let held = locks::Entry {
                generation: 1,
                state: State::Held,
                recording,
                ..Default::default()
            };
            let file = locks::LockFile {
                host: "studio-pc".into(),
                pieces: [(lane.file(), held)].into(),
                ..Default::default()
            };
            locks::write(rig.path(), OTHER, &file).unwrap();
            if present {
                let mut watch = presence::Watch::default();
                watch.host = "studio-pc".into();
                presence::write(rig.path(), OTHER, OTHER, &mut watch).unwrap();
            }
            app.reread_others();
            app.take_over(&[lane]);
            let me = app.save.locks.me();
            let holder = locks::holder(&lane.file(), me, &read_locks(&rig));
            assert_eq!(holder == locks::Holder::Me, works, "{recording} {present}");
            let said = app.status.text().unwrap_or_default().to_string();
            let refused =
                "studio-pc is recording on this track: take it over when the recording stops";
            assert_eq!(said == refused, !works, "{said}");
        }
    });
}

fn read_locks(rig: &TestDir) -> std::collections::BTreeMap<u64, locks::LockFile> {
    locks::read(rig.path(), &mut Default::default(), &mut Default::default())
}

/// A song whose Song piece another holds while my tempo change to it waits for a save to skip it.
pub(crate) fn unwritten_song(rig: &TestDir) -> SlimphonicApp {
    let (mut app, _) = writer(rig);
    app.save_project(SaveTier::Full).unwrap();
    app.tempo_bpm += 1.0;
    plant(rig, PieceName::Song, State::Held);
    app.reread_others();
    app.ui_time += 1.0;
    note_edit();
    app
}

#[test]
fn a_leave_after_a_save_that_left_a_piece_unwritten_asks_and_only_quit_anyway_quits() {
    use crate::app_state::{AfterSave, BusyJob};
    use crate::ui::widgets::modal_tests::Screen;
    crate::settings::with_temp_config_home(|| {
        for anyway in [false, true] {
            let rig = TestDir::new("locks_leave_diverged");
            let mut app = unwritten_song(&rig);
            let ctx = eframe::egui::Context::default();
            app.queue_busy_job(BusyJob::Save(AfterSave::Quit));
            app.run_busy_jobs(&ctx);
            assert!(!app.save.locks.diverged.is_empty() && !app.save.quit_allowed);
            assert!(app.dialogs.diverged_leave.is_some(), "asked");
            let screen = Screen::new();
            let mut draw = |ui: &mut eframe::egui::Ui| app.draw_diverged_leave_question(ui.ctx());
            screen.settle(&mut draw);
            screen.click_text(if anyway { "Quit anyway" } else { "Cancel" }, &mut draw);
            assert!(app.dialogs.diverged_leave.is_none());
            assert_eq!(app.save.quit_allowed, anyway);
        }
    });
}

#[test]
fn a_writer_keeps_a_holder_whose_counter_moves_and_drops_one_that_stands_still() {
    crate::settings::with_temp_config_home(|| {
        for moving in [true, false] {
            let rig = TestDir::new("locks_sightings");
            let (mut app, _) = writer(&rig);
            plant(&rig, PieceName::Song, State::Held);
            app.reread_others();
            let mut watch = presence::Watch::default();
            watch.host = "studio-pc".into();
            // Past `GONE_SECS`, one poll at a time.
            for _ in 0..40 {
                app.ui_time += presence::POLL_SECS;
                watch.counter += u64::from(moving);
                presence::write(rig.path(), OTHER, OTHER, &mut watch).unwrap();
                app.presence_settled();
            }
            assert_eq!(app.is_present(rig.path(), OTHER), moving);
        }
    });
}

#[test]
fn the_words_for_a_piece_read_as_a_name_at_a_sentence_start_and_in_its_middle() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_piece_words");
        let (app, _) = writer(&rig);
        let rows = [
            (PieceName::Song, "The song", "the song"),
            (PieceName::Master, "The Master", "the Master"),
            (
                PieceName::Lane(u64::MAX),
                "A deleted track",
                "a deleted track",
            ),
            (
                PieceName::Sound(u64::MAX),
                "A deleted track",
                "a deleted track",
            ),
            (
                PieceName::Clip(u64::MAX),
                "A deleted clip",
                "a deleted clip",
            ),
        ];
        for (piece, start, middle) in rows {
            assert_eq!(app.piece_name(piece), start);
            assert_eq!(app.piece_label(piece), middle);
        }
    });
}

#[cfg(unix)]
#[test]
fn a_moved_file_that_cannot_be_read_says_no_version_of_it_was_kept() {
    use std::os::unix::fs::PermissionsExt;
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_unreadable_moved");
        let (mut app, ids) = writer(&rig);
        edit_sound(&mut app, &ids);
        let file = sound_file(ids.synth);
        change_outside(&rig, &file);
        let mode =
            |mode| std::fs::set_permissions(rig.join(&file), PermissionsExt::from_mode(mode));
        mode(0o000).unwrap();
        // Running as root reads it anyway.
        let unreadable = std::fs::File::open(rig.join(&file)).is_err();
        let saved = app.save_project(SaveTier::Full);
        mode(0o644).unwrap();
        saved.unwrap();
        if unreadable {
            let name = app.piece_name(PieceName::Sound(ids.synth));
            let said = pinned(&app).unwrap_or_default();
            assert_eq!(
                said,
                format!("{name} on disk could not be read: no version of it was kept")
            );
        }
    });
}

/// The people file of a person on `host` as their window would write it.
fn arrive(dir: &std::path::Path, nonce: u64, host: &str, hue: Option<u8>) {
    let mut watch = presence::Watch::default();
    (watch.host, watch.hue) = (host.into(), hue);
    presence::write(dir, nonce, nonce, &mut watch).unwrap();
}

#[test]
fn a_writer_alone_finds_a_newcomer_within_one_poll() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_newcomer");
        let (mut app, _) = writer(&rig);
        arrive(rig.path(), 1, "far", None);
        app.ui_time += presence::POLL_SECS - 1.0;
        app.presence_settled();
        assert!(
            app.save.presence.people.is_empty(),
            "no read before the poll is due"
        );
        app.ui_time += 1.0;
        app.presence_settled();
        assert_eq!(app.save.presence.people.len(), 1);
        arrive(rig.path(), 2, "farther", None);
        app.ui_time += presence::POLL_SECS;
        app.presence_settled();
        assert_eq!(
            app.save.presence.people.len(),
            2,
            "polled every few seconds now"
        );
    });
}

#[test]
fn a_name_tag_names_who_holds_a_piece_and_only_when_somebody_else_is_there() {
    use locks::Tag;
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_holder_tag");
        let (mut app, _) = writer(&rig);
        let lane = PieceName::Lane(app.tracks[0].id);
        edit_song(&mut app);
        assert_eq!(
            app.save.holder_tag(PieceName::Song),
            None,
            "alone in the song"
        );
        // `OTHER` on studio-pc is there and holds the Lane; a laptop that is not there the Master.
        plant_holders(rig.path(), &[lane], false);
        arrive(rig.path(), OTHER, "studio-pc", Some(3));
        app.ui_time += presence::HEARTBEAT_SECS;
        app.presence_settled();
        fn tag(name: &str, hue: Option<u8>, mine: bool) -> Option<Tag<'_>> {
            Some(Tag { name, hue, mine })
        }
        let me = app.save.presence.name.clone();
        let mine = app.save.presence.hue;
        assert_eq!(
            app.save.holder_tag(PieceName::Song),
            tag(&me, mine, true),
            "mine"
        );
        assert_eq!(
            app.save.holder_tag(lane),
            tag("studio-pc", Some(3), false),
            "another there"
        );
        assert_eq!(
            app.save.holder_tag(PieceName::Master),
            tag("laptop", None, false),
            "not there"
        );
        assert_eq!(
            app.save.holder_tag(PieceName::Sound(app.tracks[0].id)),
            None,
            "nobody"
        );
        // Silent past `GONE_SECS`, polled every few seconds.
        for _ in 0..40 {
            app.ui_time += presence::POLL_SECS;
            app.presence_settled();
        }
        assert_eq!(
            app.save.holder_tag(lane),
            tag("studio-pc", None, false),
            "gone"
        );
    });
}

/// Every piece file of the song in `dir` is named by its content in the lock files.
pub(crate) fn assert_content_names_the_files(dir: &std::path::Path) {
    let files = locks::read(dir, &mut Default::default(), &mut Default::default());
    let pieces = crate::project::pieces::piece_names(dir, &mut LoadWarnings::default());
    assert!(pieces.len() > 2, "a song with tracks");
    for piece in pieces {
        let file = piece.file();
        let hash = Hash::of(&std::fs::read(dir.join(&file)).unwrap());
        let named = files
            .values()
            .any(|f| (f.pieces.get(&file)).is_some_and(|entry| entry.content == Some(hash)));
        assert!(named, "{file}");
    }
}

#[test]
fn every_save_and_a_revert_name_the_content_of_the_pieces_in_my_lock_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_content");
        let (mut app, ids) = saved_song(&rig);
        app.presence_settled();
        // A save that writes every piece (the files are not known) names them all.
        app.save.autosave.written.clear();
        app.save_project(SaveTier::Manual).unwrap();
        assert_content_names_the_files(rig.path());
        for tier in [SaveTier::Manual, SaveTier::Full, SaveTier::Model] {
            edit_sound(&mut app, &ids);
            edit_song(&mut app);
            app.save_project(tier).unwrap();
            assert_content_names_the_files(rig.path());
        }
        let version = app.list_versions().pop().expect("a version");
        edit_sound(&mut app, &ids);
        app.save_project(SaveTier::Full).unwrap();
        app.revert_to(&version).unwrap();
        assert_content_names_the_files(rig.path());
    });
}

#[test]
fn moving_to_another_song_drops_my_lock_memory_even_when_my_people_file_never_got_there() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_forget");
        let (mut app, _) = saved_song(&rig);
        app.save.locks.pending.insert(SONG_FILE.to_string());
        app.save
            .locks
            .file
            .pieces
            .insert(SONG_FILE.to_string(), Default::default());
        app.sync_presence();
        assert!(app.save.locks.pending.is_empty() && app.save.locks.file.pieces.is_empty());
    });
}

#[test]
fn a_save_whose_lock_file_could_not_be_written_is_repaired_by_the_next_frame() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_content_retry");
        let (mut app, _) = saved_song(&rig);
        app.presence_settled();
        app.save.autosave.written.clear();
        app.save_project(SaveTier::Manual).unwrap();
        edit_song(&mut app);
        // A folder where my file goes: only the save's write of the content meets it.
        let mine = rig.join(format!("locks/{:016x}.json", app.save.locks.me()));
        std::fs::remove_file(&mine).unwrap();
        std::fs::create_dir(&mine).unwrap();
        edit_song(&mut app);
        app.save_project(SaveTier::Manual).unwrap();
        std::fs::remove_dir(&mine).unwrap();
        app.ui_time += presence::POLL_SECS;
        app.publish_recording();
        assert_content_names_the_files(rig.path());
    });
}

#[test]
fn an_older_copy_of_my_lock_file_is_written_over_by_the_next_frame_and_at_leaving() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("locks_older_copy");
        let (mut app, ids) = writer(&rig);
        edit_sound(&mut app, &ids);
        edit_song(&mut app);
        let sound = PieceName::Sound(ids.synth);
        app.give_back(sound);
        let (me, mine) = (app.save.locks.me(), app.save.locks.file.pieces.clone());
        // A backup from before I gave the Sound back: the same generation, held, other content.
        let mut older = read_locks(&rig).remove(&me).unwrap();
        let entry = older.pieces.get_mut(&sound.file()).unwrap();
        (entry.state, entry.content) = (State::Held, Some(Hash::of(b"old")));
        for leaving in [false, true] {
            locks::write(rig.path(), me, &older).unwrap();
            app.reread_others();
            if leaving {
                app.leave_presence();
            } else {
                app.publish_recording();
            }
            let (now, key) = (&read_locks(&rig)[&me].pieces, sound.file());
            assert_eq!(now[&key], mine[&key], "leaving {leaving}");
        }
    });
}
