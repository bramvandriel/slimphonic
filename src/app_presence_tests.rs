//! Presence between two windows of one computer: they share one settings root, so the second
//! window judges the first by its session marker.

use crate::app_state::session_marker;
use crate::project::presence;
use crate::SlimphonicApp;
use test_tmp::TestDir;

/// A saved song held by a first window that has had its frame (its people file is written),
/// and a second window that opened it.
fn two_windows(check: impl FnOnce(&mut SlimphonicApp, &mut SlimphonicApp, &TestDir)) {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("slim_presence_windows");
        let mut first = SlimphonicApp::for_test();
        first.save_project_as(dir.to_path_buf()).expect("save");
        first.presence_frame();
        // Two windows of one process share the marker file named by the pid; a second process
        // would write its own, so the first's marker moves aside.
        let sessions = crate::settings::sessions_dir().expect("a temp config home");
        std::fs::rename(
            session_marker::file_for(&sessions, std::process::id()),
            first_marker(),
        )
        .expect("the first window's marker");
        let mut second = SlimphonicApp::for_test();
        second.save.marker.nonce = crate::app_state::random_id();
        second.open_project(dir.to_path_buf()).expect("opens");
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
        assert!(second
            .title_suffix()
            .contains("read-only: open in another window"));
        assert!(
            second.status.notice().unwrap().action.is_some(),
            "Open anyway is offered"
        );
        // The first window dies without removing its file: its session is not alive.
        std::fs::remove_file(first_marker()).unwrap();
        second.ui_time = presence::POLL_SECS;
        second.presence_frame();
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
        assert!(refused.starts_with("Read-only:"), "{refused}");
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
        second.presence_frame();
        assert!(second.save.read_only.is_none());
        assert_eq!(people_files(&copy), 1);
    });
}
