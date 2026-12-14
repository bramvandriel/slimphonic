//! Locks in the app (`app_locks.rs`): a piece is taken at its first edit, before the save, and
//! freed when the song is left.

use crate::app_pieces_watch_tests::{nudge, saved_song, Ids};
use crate::app_state::{ProjectHome, SaveTier};
use crate::collab::locks::{self, State};
use crate::edit_history::note_edit;
use crate::load_safety::LoadWarnings;
use crate::project::pieces::{sound_file, SONG_FILE};
use crate::project::presence::{self, Seen};
use crate::SlimphonicApp;
use eframe::App;
use test_tmp::TestDir;

/// A saved song held by this window: its people file is written and its first look taken.
pub(crate) fn writer(rig: &TestDir) -> (SlimphonicApp, Ids) {
    let (mut app, ids) = saved_song(rig);
    app.presence_frame();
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

fn edit_sound(app: &mut SlimphonicApp, ids: &Ids) {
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

        // Another piece is: the folder is read (it is the truth for my file) and written.
        edit_song(&mut app);
        assert_eq!(entries(&rig), [(SONG_FILE.to_string(), 1, true)]);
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
            app.presence_frame();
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
