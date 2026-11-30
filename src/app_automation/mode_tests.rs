//! How an Automation track's clips of the three modes are published to the audio thread.

use super::*;
use crate::automation::{AutomationPoint, ClipMode};

fn clip(app: &mut SlimphonicApp, mode: ClipMode, percent: f32) -> u64 {
    let points = [0.0, 4.0]
        .into_iter()
        .enumerate()
        .map(|(i, time_beats)| AutomationPoint {
            id: i as u64 + 1,
            time_beats,
            value: percent,
            tension: 0.0,
        })
        .collect();
    let id = app.push_library_automation_clip(points, 4.0);
    app.automation_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap()
        .mode = mode;
    id
}

#[test]
fn a_lane_publishes_one_entry_per_target_and_mode_and_only_absolute_clips_crossfade() {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let track = app.add_automation_track();
    let owner = crate::parameters::ParameterOwner::TrackStrip(app.tracks[track].id);
    let targets: Vec<_> = (0..2)
        .map(|i| crate::parameters::ParameterId::PluginParam(owner, i))
        .collect();
    app.tracks[track].automation_targets = crate::lane_targets(targets.clone());
    app.resolve_targets();
    // Two overlapping Absolute clips and one clip each of the other modes over them.
    for (mode, percent, start) in [
        (ClipMode::Absolute, 20.0, 0.0),
        (ClipMode::Multiply, 70.0, 1.0),
        (ClipMode::Absolute, 80.0, 2.0),
        (ClipMode::Add, 30.0, 1.0),
    ] {
        let id = clip(&mut app, mode, percent);
        app.create_automation_instance(track, id, start);
    }
    let resolved = app.resolve_automation_tracks();
    let shape: Vec<_> = resolved
        .iter()
        .map(|r| (r.target, r.mode, r.clips.len()))
        .collect();
    assert_eq!(
        shape,
        [
            (Some(targets[0]), ClipMode::Absolute, 2),
            (Some(targets[0]), ClipMode::Add, 1),
            (Some(targets[0]), ClipMode::Multiply, 1),
            (Some(targets[1]), ClipMode::Absolute, 2),
            (Some(targets[1]), ClipMode::Add, 1),
            (Some(targets[1]), ClipMode::Multiply, 1),
        ],
        "a target's modes sit side by side, Absolute first"
    );
    let absolute = &resolved[0];
    assert!(
        absolute
            .clips
            .iter()
            .all(|c| c.fade_in_beats + c.fade_out_beats > 0.0),
        "the two Absolute clips overlap and crossfade"
    );
    for adjust in [&resolved[1], &resolved[2]] {
        assert_eq!(
            adjust.clips[0].fade_in_beats + adjust.clips[0].fade_out_beats,
            0.0
        );
    }
}
