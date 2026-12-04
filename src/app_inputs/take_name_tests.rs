//! Test-only: a take's file is named after its track, but a track name is never a path.

use super::take_tests::{app_with_armed_track, FakeCapture};
use super::*;

/// Starts a take on a track called `name` and returns the file its writer opened, or `None`
/// when the take could not start; the take is stopped and the unsaved home removed.
fn take_path_for_track_named(name: &str) -> (Option<std::path::PathBuf>, std::path::PathBuf) {
    let (mut app, idx) = app_with_armed_track("name");
    app.tracks[idx].name = name.to_string();
    app.tracks[idx]
        .track
        .set_input(Some(FakeCapture::with_rate(48_000)));
    let id = app.tracks[idx].id;
    app.start_take(idx, StartAnchor::Now);
    let samples =
        crate::project::pieces::machine_folder_or_temp(app.save.home.dir(), app.save.project_id)
            .join("takes");
    let path = app.takes.active_takes.get(&id).map(|take| {
        take.writer.stop_and_join();
        take.writer.path().to_path_buf()
    });
    if path.is_some() {
        app.complete_take(id);
    }
    app.discard_unsaved_home();
    (path, samples)
}

#[test]
fn a_take_on_a_track_named_with_a_slash_records_into_its_takes_folder_with_an_underscore() {
    crate::settings::with_temp_config_home(|| {
        let (path, samples) = take_path_for_track_named("AC/DC");
        let path = path.expect("the take starts");
        assert_eq!(path.parent(), Some(samples.as_path()));
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(file.starts_with("AC_DC take 1 ("), "{file}");
    });
}

#[test]
fn a_take_on_a_track_named_like_a_parent_folder_stays_in_its_takes_folder() {
    crate::settings::with_temp_config_home(|| {
        let (path, samples) = take_path_for_track_named("../../x");
        let path = path.expect("the take starts");
        assert_eq!(path.parent(), Some(samples.as_path()), "{path:?}");
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(file.starts_with("_.._x take 1 ("), "{file}");
    });
}
