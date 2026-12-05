//! A path read from `project.json` never names a file outside the project folder: `..` is
//! refused everywhere, an absolute path only where a save writes one (a sample).

use std::path::PathBuf;

use eframe::egui;
use serde_json::{json, Value};

use crate::{InstrumentKind, SlimphonicApp};

/// A scratch project folder that removes itself, also when an assert fails.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A saved project (a Sampler track with a MIDI clip) whose JSON `edit` changed, opened.
fn opened_with(name: &str, edit: impl FnOnce(&mut Value)) -> (Dir, SlimphonicApp) {
    let dir = std::env::temp_dir().join(format!("slimphonic_paths_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = Dir(dir);
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_track(InstrumentKind::Sampler);
    app.add_midi_clip_at(idx, 0.0);
    app.save_project_as(dir.0.clone(), None).expect("save");
    crate::project::edit_json(&dir.0, edit);
    let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
    reopened.open_project(dir.0.clone()).expect("opens");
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

fn add_library_sample(json: &mut Value, path: &str) {
    json["sample_library"] = json!([
        { "id": 99, "name": "Kick", "path": path, "natural_length_secs": 1.0 }
    ]);
}

const REFUSED: &str = "leaves the project folder";

#[test]
fn a_state_path_that_leaves_the_project_is_refused_with_one_line() {
    for (name, bad) in [("state_up", "../../x.clapstate"), ("state_abs", "/etc/x")] {
        let (_dir, app) = opened_with(name, |j| {
            j["tracks"][0]["instrument"]["plugin"]["state_path"] = json!(bad)
        });
        assert_one_refusal(&status(&app), bad);
    }
}

#[test]
fn a_midi_file_that_leaves_the_project_is_refused_with_one_line() {
    for (name, bad) in [("mid_up", "../x.mid"), ("mid_abs", "/etc/x.mid")] {
        // Without its placement, which would add its own "wait for their clip" line.
        let (_dir, app) = opened_with(name, |j| {
            j["midi_library"][0]["midi_file"] = json!(bad);
            j["tracks"][0]["midi_instances"] = json!([]);
        });
        assert_one_refusal(&status(&app), bad);
        assert!(app.midi_library.is_empty(), "the clip is dropped");
    }
}

#[test]
fn a_sample_path_with_dotdot_is_refused_in_the_library_and_on_an_instrument() {
    let (_dir, app) = opened_with("sample_up", |j| {
        add_library_sample(j, "../../x.wav");
        j["tracks"][0]["sample_instances"] = json!([{
            "id": 5, "sample_id": 99,
            "placement": { "start_beat": 0.0, "trim_start": 0.0, "length": 1.0 },
            "fade_in": { "manual_secs": null, "curve": null },
            "fade_out": { "manual_secs": null, "curve": null },
            "gain_db": 0.0
        }]);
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
    let (_dir, app) = opened_with("inst_up", |j| {
        j["tracks"][0]["instrument"]["sample_path"] = json!("../x.wav")
    });
    assert_one_refusal(&status(&app), "../x.wav");
}

#[test]
fn an_absolute_sample_path_and_a_subfolder_path_still_load() {
    let (_dir, app) = opened_with("sample_ok", |j| {
        add_library_sample(j, "/somewhere/else/kick.wav");
        j["tracks"][0]["instrument"]["sample_path"] = json!("/somewhere/else/kick.wav");
    });
    assert!(!status(&app).contains(REFUSED), "{}", status(&app));
    assert_eq!(app.sample_library.len(), 1);
    let (_dir, app) = opened_with("sample_sub", |j| {
        add_library_sample(j, "samples/sub/kick.wav")
    });
    assert!(!status(&app).contains(REFUSED), "{}", status(&app));
    assert_eq!(app.sample_library.len(), 1);
}

#[test]
fn a_refused_path_is_not_written_back_and_the_next_open_is_clean() {
    use crate::app_state::SaveTier;
    let (dir, mut app) = opened_with("write_back", |j| {
        add_library_sample(j, "../../x.wav");
        j["tracks"][0]["instrument"]["sample_path"] = json!("../y.wav");
        j["tracks"][0]["instrument"]["plugin"]["state_path"] = json!("../z.clapstate");
    });
    for tier in [SaveTier::Model, SaveTier::Manual] {
        app.save_project(tier).expect("save");
        let text = crate::project::read_text(&dir.0);
        // The refused library clip's own piece is left as it was (it is not the session's).
        assert!(text.contains("x.wav"), "{tier:?} kept the refused clip");
        for bad in ["y.wav", "z.clapstate", "\"path\": \"\""] {
            assert!(!text.contains(bad), "{tier:?} wrote {bad}");
        }
        let mut again = SlimphonicApp::new(egui::Context::default(), None, None);
        again.open_project(dir.0.clone()).expect("reopens");
        // Only the kept clip is refused again: the track's own paths were dropped.
        let shown = status(&again);
        assert_eq!(shown.matches(REFUSED).count(), 1, "{shown}");
        assert!(shown.contains("../../x.wav"), "{shown}");
    }
}
