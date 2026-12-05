use super::*;
use crate::automation::{ClipDomain, ClipMode};
use eframe::egui;
use test_tmp::TestDir;

fn dir(name: &str) -> TestDir {
    TestDir::new(&format!("slimphonic_clip_mode_{name}"))
}

fn new_app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

/// An app with a knob clip placed on an Automation track and a tempo clip on the shown row.
fn app_with_both() -> (SlimphonicApp, u64, u64) {
    let mut app = new_app();
    let track = app.add_automation_track();
    let knob = app.create_automation_clip(4.0);
    app.create_automation_instance(track, knob, 0.0);
    app.set_tempo_row_shown(true);
    let tempo = app.create_automation_clip(4.0);
    let clip = app
        .automation_library
        .iter_mut()
        .find(|c| c.id == tempo)
        .unwrap();
    clip.domain = ClipDomain::Tempo;
    clip.mode = ClipMode::Multiply;
    app.place_automation_instance(&LaneOwner::TempoRow, tempo, 0.0);
    (app, knob, tempo)
}

fn edited_json(dir: &TestDir, edit: impl FnOnce(&mut serde_json::Value)) {
    crate::project::edit_json(dir.path(), |json| {
        edit(json);
    });
}

#[test]
fn domain_and_mode_round_trip_through_the_project_file() {
    crate::settings::with_temp_config_home(|| {
        let dir = dir("round_trip");
        let (mut app, knob, tempo) = app_with_both();
        app.save_project_as(dir.to_path_buf(), None).expect("save");
        let json: serde_json::Value = crate::project::read_json(dir.path());
        let lib = json["automation_library"].as_array().unwrap();
        assert!(lib.iter().all(|c| c.get("kind").is_none()));
        let mut reopened = new_app();
        reopened.open_project(dir.to_path_buf()).expect("open");
        let shape = |app: &SlimphonicApp, id| {
            app.automation_library
                .iter()
                .find(|c| c.id == id)
                .map(|c| (c.domain, c.mode))
        };
        assert_eq!(
            shape(&reopened, knob),
            Some((ClipDomain::Knob, ClipMode::Absolute))
        );
        assert_eq!(
            shape(&reopened, tempo),
            Some((ClipDomain::Tempo, ClipMode::Multiply))
        );
        assert_eq!(reopened.tempo_row.instances.len(), 1);
    });
}

#[test]
fn an_old_clip_without_a_mode_is_reported_once_and_dropped_its_instances_wait_and_the_project_opens(
) {
    crate::settings::with_temp_config_home(|| {
        let dir = dir("old_clip");
        let (mut app, knob, tempo) = app_with_both();
        app.save_project_as(dir.to_path_buf(), None).expect("save");
        // The old shape: a `kind` string and neither `domain` nor `mode`.
        edited_json(&dir, |json| {
            for clip in json["automation_library"].as_array_mut().unwrap() {
                let object = clip.as_object_mut().unwrap();
                object.remove("domain");
                object.remove("mode");
                if object["id"] == tempo {
                    object.insert("kind".into(), "adjustment".into());
                }
            }
        });
        let mut reopened = new_app();
        reopened
            .open_project(dir.to_path_buf())
            .expect("the project opens");
        assert!(reopened
            .automation_library
            .iter()
            .all(|c| c.id != knob && c.id != tempo));
        assert_eq!(reopened.tempo_row.instances.len(), 1);
        let stubs: usize = (reopened.tracks.iter())
            .map(|t| t.automation_instances.len())
            .sum();
        assert_eq!(stubs, 1);
        let message = reopened.status.text().unwrap().to_string();
        assert_eq!(
            message.matches("no clip mode").count(),
            2,
            "one line per clip: {message}"
        );
    });
}

#[test]
fn an_unknown_mode_string_is_reported_and_dropped() {
    crate::settings::with_temp_config_home(|| {
        let dir = dir("unknown_mode");
        let (mut app, knob, tempo) = app_with_both();
        app.save_project_as(dir.to_path_buf(), None).expect("save");
        edited_json(&dir, |json| {
            for clip in json["automation_library"].as_array_mut().unwrap() {
                if clip["id"] == knob {
                    clip["mode"] = "subtract".into();
                }
            }
        });
        let mut reopened = new_app();
        reopened.open_project(dir.to_path_buf()).expect("open");
        assert!(reopened.automation_library.iter().all(|c| c.id != knob));
        assert!(reopened.automation_library.iter().any(|c| c.id == tempo));
        let message = reopened.status.text().unwrap().to_string();
        assert_eq!(message.matches("no clip mode").count(), 1, "{message}");
        assert_eq!(
            reopened.tempo_row.instances.len(),
            1,
            "the other clip stays"
        );
    });
}
