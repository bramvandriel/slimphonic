//! The edit gate (`app_locks.rs`'s `edit_refusal`, `app_freeze.rs`'s `refuse_lane_edit`): a
//! Lane another installation holds refuses its edits with the holder's name, a frozen one still
//! says Unfreeze, and the table of holders follows the lock files. The lane gestures are in
//! `ui/tracks/cut_tool_tests.rs` and `listen_tool_tests.rs`.

use crate::app_clips::SelectedClipInstance;
use crate::app_locks_tests::{edit_song, writer};
use crate::collab::locks::{self, Entry, LockFile, State};
use crate::project::pieces::{lane_file, PieceName};
use crate::project::presence::{self, Seen};
use crate::{ClipKind, SlimphonicApp};
use test_tmp::TestDir;

/// Another installation: any id that is not mine (mine is random and far above this).
const OTHER: u64 = 7;
const HOLDER_TEXT: &str = "studio-pc holds this track's Lane";

/// The other installation's lock file, saying `state` of track `track`'s Lane.
fn plant(rig: &TestDir, track: u64, state: State) {
    let entry = Entry {
        generation: 1,
        state,
    };
    let file = LockFile {
        host: "studio-pc".into(),
        pieces: [(lane_file(track), entry)].into(),
    };
    locks::write(rig.path(), OTHER, &file).unwrap();
}

/// A writer of a saved song whose synth's Lane `held` says another holds: planted, then read
/// by the take of an edit, as the app reads. The synth's row and its clip, selected.
fn rig(rig: &TestDir, held: bool) -> (SlimphonicApp, usize) {
    let (mut app, ids) = writer(rig);
    if held {
        plant(rig, ids.synth, State::Held);
    }
    edit_song(&mut app);
    let idx = app.tracks.iter().position(|t| t.id == ids.synth).unwrap();
    let inst = app.tracks[idx].midi_instances[0].id;
    let clip = SelectedClipInstance::on_track(ids.synth, ClipKind::Midi, inst);
    app.clip_selection.single(clip);
    (app, idx)
}

/// What a Lane edit would change.
fn lane_of(app: &SlimphonicApp, idx: usize) -> String {
    let track = &app.tracks[idx];
    let starts: Vec<f32> = (track.midi_instances.iter())
        .map(|i| i.placement.start_beat)
        .collect();
    format!("{:?}", (&track.name, track.color_override, starts))
}

type Edit = fn(&mut SlimphonicApp, usize);

#[test]
fn a_lane_another_holds_refuses_its_edits_with_the_holders_name() {
    crate::settings::with_temp_config_home(|| {
        // Calls the app function of each edit directly: the lane gate and the Cut tool, which
        // need a laid-out pane, are in the Tracks tests.
        let rows: [(&str, Edit); 4] = [
            ("delete the selection", |app, _| {
                app.delete_selected_clips();
            }),
            ("cut the selection", |app, _| {
                app.cut_selected_clips();
            }),
            ("duplicate the selection", |app, _| {
                app.duplicate_selected_clip();
            }),
            ("rename", |app, idx| app.rename_tracks(&[idx], "Renamed")),
        ];
        for (n, (what, edit)) in rows.into_iter().enumerate() {
            let dir = TestDir::new(&format!("edit_gate_held_{n}"));
            let (mut app, idx) = rig(&dir, true);
            let before = lane_of(&app, idx);
            edit(&mut app, idx);
            assert_eq!(
                lane_of(&app, idx),
                before,
                "{what}: a held Lane is left alone"
            );
            assert_eq!(app.status.text(), Some(HOLDER_TEXT), "{what}");

            let dir = TestDir::new(&format!("edit_gate_mine_{n}"));
            let (mut app, idx) = rig(&dir, false);
            let before = lane_of(&app, idx);
            edit(&mut app, idx);
            assert_ne!(lane_of(&app, idx), before, "{what}: my Lane is edited");
        }
    });
}

#[test]
fn a_frozen_lane_still_says_unfreeze_and_a_held_lane_still_plays() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("edit_gate_frozen");
        let (mut app, idx) = rig(&dir, false);
        app.tracks[idx].frozen = Some(crate::Frozen::stub());
        let ids = [app.tracks[idx].id];
        assert!(app.refuse_lane_edit(idx));
        let name = app.tracks[idx].name.clone();
        assert_eq!(
            app.status.text(),
            Some(&*format!("Unfreeze {name} to edit it"))
        );
        assert!(app.clips_in_beats(&ids, false, 0.0, 1.0).is_empty());

        // A held Lane is no frozen one: its clips still select (box select, Ctrl+A, copy).
        let dir = TestDir::new("edit_gate_held_plays");
        let (mut app, idx) = rig(&dir, true);
        let ids = [app.tracks[idx].id];
        assert!(app.refuse_lane_edit(idx));
        assert_eq!(app.status.text(), Some(HOLDER_TEXT));
        assert_eq!(app.clips_in_beats(&ids, false, 0.0, 1.0).len(), 1);
    });
}

#[test]
fn the_table_follows_the_lock_files() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("edit_gate_table");
        let (mut app, ids) = writer(&dir);
        let lane = PieceName::Lane(ids.synth);
        assert!(app.save.locks.others.is_empty());

        // Becoming the writer reads: a read-only window is not gated, "Open anyway" is read.
        plant(&dir, ids.synth, State::Held);
        app.save.read_only = Some(Seen::Open("elsewhere".into()));
        edit_song(&mut app);
        assert_eq!(app.edit_refusal(lane), None);
        app.open_anyway();
        assert_eq!(app.edit_refusal(lane).as_deref(), Some(HOLDER_TEXT));
        assert_eq!(
            crate::settings::load_collaborator_id(),
            None,
            "no take, no id"
        );

        // While something is held the folder is read every POLL_SECS, and the repaint waits no
        // longer; the holder's file saying free ends it within one poll.
        plant(&dir, ids.synth, State::Free);
        app.ui_time += presence::POLL_SECS - 1.0;
        assert!(app.presence_frame().unwrap() <= presence::POLL_SECS);
        assert!(app.edit_refusal(lane).is_some(), "not yet due");
        app.ui_time += 1.0;
        app.presence_frame();
        assert_eq!(app.edit_refusal(lane), None);
        assert_eq!(
            crate::settings::load_collaborator_id(),
            None,
            "a poll takes nothing"
        );

        // No poll while nothing is held; leaving empties the table.
        plant(&dir, ids.synth, State::Held);
        app.ui_time += presence::POLL_SECS;
        app.presence_frame();
        assert_eq!(app.edit_refusal(lane), None, "an empty table never polls");
        app.save.locks.others.insert(lane, "studio-pc".into());
        app.leave_presence();
        assert!(app.save.locks.others.is_empty());
    });
}
