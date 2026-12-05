//! A project file with ids no Slimphonic writes is refused, and a MIDI claim on a track
//! that cannot play MIDI is dropped with a line.

use serde_json::{json, Value};
use test_tmp::TestDir;

use crate::project::pieces;
use crate::{InstrumentKind, SlimphonicApp};

fn saved(name: &str, kind: InstrumentKind) -> TestDir {
    let dir = TestDir::new(&format!("slimphonic_ids_{name}"));
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(kind);
    if kind == InstrumentKind::Sampler {
        app.add_midi_clip_at(idx, 0.0);
    }
    app.save_project_as(dir.to_path_buf(), None).expect("save");
    dir
}

/// Gives the saved track the id `id`: its folder and the id in its two pieces.
fn renumber_track(dir: &TestDir, id: u64) {
    let old = crate::project::saved_lanes(dir.path())[0].id;
    std::fs::rename(
        dir.join(pieces::sound_folder(old)),
        dir.join(pieces::sound_folder(id)),
    )
    .unwrap();
    for file in [pieces::sound_file, pieces::lane_file] {
        let path = dir.join(file(id));
        crate::project::edit_piece(&path, |j: &mut Value| j["id"] = json!(id));
    }
}

/// Gives the saved MIDI clip the id `id`: its file name and the id in its body.
fn renumber_clip(dir: &TestDir, id: u64) {
    let old = crate::project::clip_piece(dir.path(), |b| matches!(b, pieces::ClipBody::Midi(_)));
    crate::project::edit_piece(&old, |j: &mut Value| j["body"]["id"] = json!(id));
    std::fs::rename(old, dir.join(pieces::clip_file(id))).unwrap();
}

/// The saved track claims the device "Keys" (per machine, so in the side file).
fn claim_keys(dir: &TestDir) {
    crate::project::edit_piece(
        &crate::project::machine_path(dir.path()),
        |j: &mut Value| j["tracks"][0]["midi_claims"] = json!([{ "device": "Keys" }]),
    );
}

fn refused(dir: &TestDir) -> String {
    let mut app = SlimphonicApp::for_test();
    let before = app.add_track(InstrumentKind::Sampler);
    let err = app
        .open_project(dir.to_path_buf())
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
    renumber_track(&dir, (1u64 << 53) + 1);
    assert!(refused(&dir).contains("2^53"));
}

#[test]
fn a_clip_id_above_2_53_refuses_the_project() {
    let dir = saved("clip", InstrumentKind::Sampler);
    renumber_clip(&dir, u64::MAX);
    assert!(refused(&dir).contains("2^53"));
}

#[test]
fn an_id_at_2_53_still_opens() {
    let dir = saved("edge", InstrumentKind::Sampler);
    renumber_clip(&dir, 1u64 << 53);
    let mut app = SlimphonicApp::for_test();
    app.open_project(dir.to_path_buf()).expect("opens");
}

#[test]
fn a_claim_on_a_samples_track_is_dropped_with_a_line() {
    let dir = saved("claim", InstrumentKind::Sample);
    claim_keys(&dir);
    let mut app = SlimphonicApp::for_test();
    app.open_project(dir.to_path_buf()).expect("opens");
    assert!(app.tracks.iter().all(|t| t.midi_claims.is_empty()));
    let status = app.status.text().unwrap_or_default().to_string();
    assert!(status.contains("MIDI device claim was dropped"), "{status}");
}

#[test]
fn a_claim_on_an_instrument_track_loads() {
    let dir = saved("claim_ok", InstrumentKind::Sampler);
    claim_keys(&dir);
    let mut app = SlimphonicApp::for_test();
    app.open_project(dir.to_path_buf()).expect("opens");
    assert_eq!(app.tracks[0].midi_claims.len(), 1);
}
