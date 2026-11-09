//! A project file with ids no Slimphonic writes is refused, and a MIDI claim on a track
//! that cannot play MIDI is dropped with a line.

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

fn saved(name: &str, kind: InstrumentKind) -> Dir {
    let dir = std::env::temp_dir().join(format!("slimphonic_ids_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_track(kind);
    if kind == InstrumentKind::Sampler {
        app.add_midi_clip_at(idx, 0.0);
    }
    app.save_project_as(dir.clone()).expect("save");
    Dir(dir)
}

fn edit_json(dir: &Dir, edit: impl FnOnce(&mut Value)) {
    let file = dir.0.join("project.json");
    let mut json: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    edit(&mut json);
    std::fs::write(&file, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
}

fn refused(dir: &Dir) -> String {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let before = app.add_track(InstrumentKind::Sampler);
    let err = app
        .open_project(dir.0.clone())
        .expect_err("an oversized id is refused");
    assert_eq!(
        app.tracks.len(),
        before + 1,
        "the open session is untouched"
    );
    err
}

#[test]
fn a_track_id_above_2_53_refuses_the_project() {
    let dir = saved("track", InstrumentKind::Sampler);
    edit_json(&dir, |j| j["tracks"][0]["id"] = json!((1u64 << 53) + 1));
    assert!(refused(&dir).contains("2^53"));
}

#[test]
fn a_clip_id_above_2_53_refuses_the_project() {
    let dir = saved("clip", InstrumentKind::Sampler);
    edit_json(&dir, |j| j["midi_library"][0]["id"] = json!(u64::MAX));
    assert!(refused(&dir).contains("2^53"));
}

#[test]
fn an_id_at_2_53_still_opens() {
    let dir = saved("edge", InstrumentKind::Sampler);
    edit_json(&dir, |j| j["midi_library"][0]["id"] = json!(1u64 << 53));
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.open_project(dir.0.clone()).expect("opens");
}

#[test]
fn a_claim_on_a_samples_track_is_dropped_with_a_line() {
    let dir = saved("claim", InstrumentKind::Sample);
    edit_json(&dir, |j| {
        j["tracks"][0]["midi_claims"] = json!([{ "device": "Keys" }])
    });
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.open_project(dir.0.clone()).expect("opens");
    assert!(app.tracks.iter().all(|t| t.midi_claims.is_empty()));
    let status = app.status.text().unwrap_or_default().to_string();
    assert!(status.contains("MIDI device claim was dropped"), "{status}");
}

#[test]
fn a_claim_on_an_instrument_track_loads() {
    let dir = saved("claim_ok", InstrumentKind::Sampler);
    edit_json(&dir, |j| {
        j["tracks"][0]["midi_claims"] = json!([{ "device": "Keys" }])
    });
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.open_project(dir.0.clone()).expect("opens");
    assert_eq!(app.tracks[0].midi_claims.len(), 1);
}

#[test]
fn a_track_id_at_the_top_of_u64_does_not_overflow_the_next_id() {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.add_track_unpublished("Edge".to_string(), u64::MAX);
    assert_eq!(app.ids.next_track_id, u64::MAX);
}
