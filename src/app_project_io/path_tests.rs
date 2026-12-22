//! A path read from `project.json` never names a file outside the project folder: `..` is
//! refused everywhere, an absolute path only where a save writes one (a sample).

use serde_json::{json, Value};
use std::path::Path;
use test_tmp::TestDir;

use crate::project::pieces::{self, ClipBody};
use crate::project::{self, edit_piece};
use crate::{InstrumentKind, SlimphonicApp};

/// A saved project (a Sampler track with a MIDI clip) whose pieces `edit` changed, opened.
fn opened_with(name: &str, edit: impl FnOnce(&Path)) -> (TestDir, SlimphonicApp) {
    let dir = TestDir::new(&format!("slimphonic_paths_{name}"));
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::Sampler);
    app.add_midi_clip_at(idx, 0.0);
    app.save_project_as(dir.to_path_buf()).expect("save");
    edit(dir.path());
    let mut reopened = SlimphonicApp::for_test();
    reopened.open_project(dir.to_path_buf()).expect("opens");
    assert_eq!(reopened.tracks.len(), 1, "the rest of the project opens");
    (dir, reopened)
}

fn status(app: &SlimphonicApp) -> String {
    app.status.text().unwrap_or_default().to_string()
}

/// The open reported exactly one problem, and it is the refusal (lines are joined by "; ").
fn assert_one_refusal(status: &str, bad: &str) {
    assert!(status.contains(REFUSED) && status.contains(bad), "{status}");
    assert!(!status.contains("; "), "more than one line: {status}");
}

/// Puts a sample clip with `path` into the song's library.
fn add_library_sample(dir: &Path, path: &str) {
    let clip = json!({ "order": "zz", "body": {
        "clip_kind": "Sample", "id": 99, "name": "Kick", "path": path, "natural_length_secs": 1.0
    }});
    std::fs::write(
        dir.join(pieces::clip_file(99)),
        pieces::encode(&clip, Default::default()).unwrap(),
    )
    .unwrap();
}

const REFUSED: &str = "leaves the project folder";

#[test]
fn a_state_path_that_leaves_the_project_is_refused_with_one_line() {
    for (name, bad) in [("state_up", "../../x.clapstate"), ("state_abs", "/etc/x")] {
        let (_dir, app) = opened_with(name, |dir| {
            project::edit_track(dir, 0, pieces::sound_file, |j: &mut Value| {
                j["instrument"]["plugin"]["state_path"] = json!(bad)
            })
        });
        assert_one_refusal(&status(&app), bad);
    }
}

#[test]
fn a_midi_file_that_leaves_the_project_is_refused_with_one_line() {
    for (name, bad) in [("mid_up", "../x.mid"), ("mid_abs", "/etc/x.mid")] {
        // Without its placement, which would add its own "wait for their clip" line.
        let (_dir, app) = opened_with(name, |dir| {
            let clip = project::clip_piece(dir, |b| matches!(b, ClipBody::Midi(_)));
            edit_piece(&clip, |j: &mut Value| j["body"]["midi_file"] = json!(bad));
            project::edit_track(dir, 0, pieces::lane_file, |j: &mut Value| {
                j["midi_instances"] = json!([])
            });
        });
        assert_one_refusal(&status(&app), bad);
        assert!(app.midi_library.is_empty(), "the clip is dropped");
    }
}

#[test]
fn a_sample_path_with_dotdot_is_refused_in_the_library_and_on_an_instrument() {
    let (_dir, app) = opened_with("sample_up", |dir| {
        add_library_sample(dir, "../../x.wav");
        project::edit_track(dir, 0, pieces::lane_file, |j: &mut Value| {
            j["sample_instances"] = json!([{
                "id": 5, "sample_id": 99,
                "placement": { "start_beat": 0.0, "trim_start": 0.0, "length": 1.0 },
                "fade_in": { "manual_secs": null, "curve": null },
                "fade_out": { "manual_secs": null, "curve": null },
                "gain_db": 0.0
            }])
        });
    });
    // The refusal, then the one summary line for the placement that now waits.
    let text = status(&app);
    assert!(
        text.contains(REFUSED) && text.contains("../../x.wav"),
        "{text}"
    );
    assert_eq!(text.matches("; ").count(), 1, "{text}");
    assert!(
        text.contains("1 clip placement(s) wait for their clip."),
        "{text}"
    );
    assert!(app.sample_library.is_empty() && app.tracks[0].sample_instances.len() == 1);
    let (_dir, app) = opened_with("inst_up", |dir| {
        project::edit_track(dir, 0, pieces::sound_file, |j: &mut Value| {
            j["instrument"]["sample_path"] = json!("../x.wav")
        })
    });
    assert_one_refusal(&status(&app), "../x.wav");
}

#[test]
fn an_absolute_sample_path_and_a_subfolder_path_still_load() {
    // Absolute on this system: Windows reads "/somewhere" as relative to the current drive.
    const ELSEWHERE: &str = if cfg!(windows) {
        "C:/somewhere/else/kick.wav"
    } else {
        "/somewhere/else/kick.wav"
    };
    let (_dir, app) = opened_with("sample_ok", |dir| {
        add_library_sample(dir, ELSEWHERE);
        project::edit_track(dir, 0, pieces::sound_file, |j: &mut Value| {
            j["instrument"]["sample_path"] = json!(ELSEWHERE)
        });
    });
    assert!(!status(&app).contains(REFUSED), "{}", status(&app));
    assert_eq!(app.sample_library.len(), 1);
    let (_dir, app) = opened_with("sample_sub", |dir| {
        add_library_sample(dir, "samples/sub/kick.wav")
    });
    assert!(!status(&app).contains(REFUSED), "{}", status(&app));
    assert_eq!(app.sample_library.len(), 1);
}

#[test]
fn a_refused_path_is_not_written_back_and_the_next_open_is_clean() {
    use crate::app_state::SaveTier;
    let (dir, mut app) = opened_with("write_back", |dir| {
        add_library_sample(dir, "../../x.wav");
        project::edit_track(dir, 0, pieces::sound_file, |j: &mut Value| {
            j["instrument"]["sample_path"] = json!("../y.wav");
            j["instrument"]["plugin"]["state_path"] = json!("../z.clapstate");
        });
    });
    for tier in [SaveTier::Model, SaveTier::Manual] {
        app.save_project(tier).expect("save");
        let text = crate::project::saved_text(dir.path());
        // The refused library clip's own piece is left as it was (it is not the session's).
        assert!(text.contains("x.wav"), "{tier:?} kept the refused clip");
        for bad in ["y.wav", "z.clapstate", "\"path\": \"\""] {
            assert!(!text.contains(bad), "{tier:?} wrote {bad}");
        }
        let mut again = SlimphonicApp::for_test();
        again.open_project(dir.to_path_buf()).expect("reopens");
        // Only the kept clip is refused again: the track's own paths were dropped.
        let shown = status(&again);
        assert_eq!(shown.matches(REFUSED).count(), 1, "{shown}");
        assert!(shown.contains("../../x.wav"), "{shown}");
    }
}
