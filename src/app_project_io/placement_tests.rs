//! A hand-edited or corrupt project.json can never put an impossible placement into the
//! session: bad clips are dropped with a report, everything else loads.

use std::path::PathBuf;

use serde_json::{json, Value};

use super::{placement_from_data, PlacementAudit};
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::load_safety::LoadWarnings;
use crate::project::pieces::{self, ClipBody};
use crate::{midi_clip, project, InstrumentKind, SlimphonicApp};
use test_tmp::TestDir;

/// A scratch project folder and wav that remove themselves, also when an assert fails.
struct Rig {
    dir: TestDir,
    wav: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.wav);
    }
}

/// A saved project with one clip of each kind placed at beat 0: a MIDI clip carrying a
/// clip-bound lane, a sample clip and an automation clip.
fn saved(name: &str) -> Rig {
    let dir = TestDir::new(&format!("slimphonic_placement_{name}"));
    let wav = temp_wav(&format!("placement_{name}"), 44100, 44100);
    let rig = Rig { dir, wav };
    let mut app = SlimphonicApp::for_test();
    let synth = app.add_track(InstrumentKind::Sampler);
    let midi = app.add_midi_clip_at(synth, 0.0);
    app.add_midi_clip_automation_at(midi, midi_clip::MidiAutomationTarget::Cc(1), 0.0, 4.0);
    let sample = app.add_track(InstrumentKind::Sample);
    app.create_sample_instance(sample, &rig.wav, 0.0);
    let auto = app.add_automation_track();
    app.add_automation_clip_at(auto, 0.0);
    app.save_project_as(rig.dir.to_path_buf(), None)
        .expect("save");
    rig
}

/// Every placement of the lists called `list` in `json` (`midi_instances`, `sample_instances`,
/// `automation_instances`, or a clip-bound lane's `instances`).
fn placements<'a>(json: &'a mut Value, list: &str, out: &mut Vec<&'a mut Value>) {
    match json {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if key == list {
                    for item in child.as_array_mut().into_iter().flatten() {
                        out.push(&mut item["placement"]);
                    }
                } else {
                    placements(child, list, out);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|c| placements(c, list, out)),
        _ => {}
    }
}

/// Edits the placement of the one clip of `list`, wherever its piece is.
fn edit_placement(rig: &Rig, list: &str, edit: impl Fn(&mut Value)) {
    let mut found = 0;
    for file in project::piece_files(rig.dir.path()) {
        project::edit_piece(&file, |json: &mut Value| {
            let mut out = Vec::new();
            placements(json, list, &mut out);
            found += out.len();
            out.into_iter().for_each(&edit);
        });
    }
    assert_eq!(found, 1, "one clip in {list}");
}

/// Edits the body of the one saved library clip of a kind.
fn edit_clip(rig: &Rig, is: fn(&ClipBody) -> bool, edit: impl FnOnce(&mut Value)) {
    project::edit_piece(
        &project::clip_piece(rig.dir.path(), is),
        |json: &mut Value| edit(&mut json["body"]),
    );
}

const LISTS: [&str; 4] = [
    "midi_instances",
    "sample_instances",
    "automation_instances",
    "instances",
];

fn open(rig: &Rig) -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    app.open_project(rig.dir.to_path_buf()).expect("open");
    app
}

fn instance_counts(app: &SlimphonicApp) -> (usize, usize, usize, usize) {
    (
        app.tracks.iter().map(|t| t.midi_instances.len()).sum(),
        app.tracks.iter().map(|t| t.sample_instances.len()).sum(),
        app.tracks
            .iter()
            .map(|t| t.automation_instances.len())
            .sum(),
        app.midi_library
            .iter()
            .flat_map(|c| &c.automation_lanes)
            .map(|l| l.instances.len())
            .sum(),
    )
}

fn data(start: f32, trim: f32, length: Option<f32>) -> project::PlacementData {
    project::PlacementData {
        start_beat: start,
        trim_start: trim,
        length,
    }
}

fn judged(d: project::PlacementData) -> (bool, Option<String>) {
    let (mut warnings, mut audit) = (LoadWarnings::default(), PlacementAudit::default());
    let kept = placement_from_data(d, &mut warnings, &mut audit, "track 1, clip").is_some();
    (kept, warnings.into_status_message("x"))
}

#[test]
fn a_nan_or_negative_placement_is_dropped_with_a_line() {
    // Every value the validator refuses, by the one function all four kinds go through.
    for (d, word) in [
        (data(f32::NAN, 0.0, None), "start"),
        (data(-1.0, 0.0, None), "start"),
        (data(f32::INFINITY, 0.0, None), "start"),
        (data(2.0e6, 0.0, None), "start"),
        (data(0.0, f32::NAN, None), "trim"),
        (data(0.0, 2.0e6, None), "trim"),
        (data(0.0, 0.0, Some(f32::NAN)), "length"),
        (data(0.0, 0.0, Some(0.0)), "length"),
        (data(0.0, 0.0, Some(-4.0)), "length"),
        (data(0.0, 0.0, Some(2.0e6)), "length"),
    ] {
        let (kept, message) = judged(d);
        assert!(!kept, "{d:?}");
        let message = message.unwrap();
        assert!(
            message.contains("track 1, clip") && message.contains(word),
            "{message}"
        );
    }
    assert!(judged(data(0.0, 0.0, None)).0);
    assert!(judged(data(8.0, 1.0, Some(4.0))).0);

    // And through a file, for each kind: a negative start drops that clip only.
    for kind in 0..4 {
        let rig = saved(&format!("negative_{kind}"));
        edit_placement(&rig, LISTS[kind], |p| p["start_beat"] = json!(-3.0));
        let app = open(&rig);
        let mut want = [1, 1, 1, 1];
        want[kind] = 0;
        let got = instance_counts(&app);
        assert_eq!([got.0, got.1, got.2, got.3], want, "kind {kind}");
        let message = app.status.text().unwrap().to_string();
        assert!(
            message.contains("clip dropped") && message.contains("start is -3"),
            "{message}"
        );
        assert!(message.contains("1 clips dropped; saving will remove them"));
    }
}

#[test]
fn a_negative_trim_is_clamped_with_a_line() {
    let rig = saved("trim");
    edit_placement(&rig, "sample_instances", |p| p["trim_start"] = json!(-2.0));
    let app = open(&rig);
    assert_eq!(instance_counts(&app), (1, 1, 1, 1), "nothing dropped");
    let message = app.status.text().unwrap().to_string();
    assert!(message.contains("trim -2 clamped to 0"), "{message}");
    assert!(!message.contains("dropped"), "{message}");
    assert!(app
        .tracks
        .iter()
        .flat_map(|t| &t.sample_instances)
        .all(|i| i.placement.trim_start == 0.0));
}

#[test]
fn twenty_one_drops_report_twenty_and_one_more() {
    let rig = saved("many");
    for lane in project::saved_lanes(rig.dir.path()) {
        let file = rig.dir.path().join(pieces::lane_file(lane.id));
        project::edit_piece(&file, |track: &mut Value| {
            if !track["midi_instances"].as_array().unwrap().is_empty() {
                let mut bad = track["midi_instances"][0].clone();
                bad["placement"]["start_beat"] = json!(-1.0);
                track["midi_instances"] = Value::Array(vec![bad; 21]);
            }
        });
    }
    let app = open(&rig);
    let message = app.status.text().unwrap().to_string();
    assert_eq!(message.matches("clip dropped").count(), 20, "{message}");
    assert!(message.contains("and 1 more"), "{message}");
    assert!(
        message.contains("21 clips dropped; saving will remove them"),
        "{message}"
    );
}

#[test]
fn a_dropped_clip_does_not_mark_the_project_unsaved() {
    crate::settings::with_temp_config_home(|| {
        let rig = saved("unsaved");
        edit_placement(&rig, "midi_instances", |p| p["start_beat"] = json!(-1.0));
        let app = open(&rig);
        assert_eq!(instance_counts(&app).0, 0);
        assert!(!app.differs_from_saved());
        assert!(app.undo.undo_stack.is_empty());
    });
}

#[test]
fn a_library_entry_with_an_absurd_length_is_clamped_and_its_clips_dropped() {
    let rig = saved("library");
    edit_clip(
        &rig,
        |b| matches!(b, ClipBody::Sample(_)),
        |clip| clip["natural_length_secs"] = json!(9.0e8),
    );
    edit_clip(
        &rig,
        |b| matches!(b, ClipBody::Automation(_)),
        |clip| clip["length_beats"] = json!(-5.0),
    );
    let app = open(&rig);
    let message = app.status.text().unwrap().to_string();
    assert!(message.contains("clamped"), "{message}");
    // The sample follows its clip: 1e6 s is over the bound in beats, so the clip goes.
    assert_eq!(instance_counts(&app).1, 0, "{message}");
    assert_eq!(app.sample_library.len(), 1, "the library is not pruned");
    assert!(app.automation_library[0].length_beats >= 0.0);
}
