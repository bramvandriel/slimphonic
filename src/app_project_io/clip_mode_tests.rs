use super::*;
use crate::automation::{ClipDomain, ClipMode};
use test_tmp::TestDir;

fn dir(name: &str) -> TestDir {
    TestDir::new(&format!("slimphonic_clip_mode_{name}"))
}

/// An app with a knob clip placed on an Automation track and a tempo clip on the shown row.
fn app_with_both() -> (SlimphonicApp, u64, u64) {
    let mut app = SlimphonicApp::for_test();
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

/// Edits the body of every saved automation clip: the knob one's piece and the song's tempo ones.
fn edited_clips(dir: &TestDir, edit: impl Fn(&mut serde_json::Value)) {
    use crate::project::pieces::{ClipBody, SONG_FILE};
    let knob = crate::project::clip_piece(dir.path(), |b| matches!(b, ClipBody::Automation(_)));
    crate::project::edit_piece(&knob, |json: &mut serde_json::Value| {
        edit(&mut json["body"])
    });
    crate::project::edit_piece(
        &dir.path().join(SONG_FILE),
        |json: &mut serde_json::Value| {
            json["tempo_clips"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .for_each(|c| edit(&mut c["body"]))
        },
    );
}

#[test]
fn domain_and_mode_round_trip_through_the_project_file() {
    crate::settings::with_temp_config_home(|| {
        let dir = dir("round_trip");
        let (mut app, knob, tempo) = app_with_both();
        app.save_project_as(dir.to_path_buf(), None).expect("save");
        let saved = crate::project::pieces::read_pieces(dir.path(), &mut Default::default());
        let saved = saved.unwrap();
        let clips = saved.clips.iter().chain(&saved.song.tempo_clips);
        assert!(clips
            .filter(|c| matches!(c.body, crate::project::pieces::ClipBody::Automation(_)))
            .all(|c| serde_json::to_value(&c.body).unwrap().get("kind").is_none()));
        let mut reopened = SlimphonicApp::for_test();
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
        edited_clips(&dir, |clip| {
            let object = clip.as_object_mut().unwrap();
            object.remove("domain");
            object.remove("mode");
            if object["id"] == tempo {
                object.insert("kind".into(), "adjustment".into());
            }
        });
        let mut reopened = SlimphonicApp::for_test();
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
        edited_clips(&dir, |clip| {
            if clip["id"] == knob {
                clip["mode"] = "subtract".into();
            }
        });
        let mut reopened = SlimphonicApp::for_test();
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
