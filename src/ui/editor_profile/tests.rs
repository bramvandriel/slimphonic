use super::*;
use crate::automation::tempo::{bpm_of_percent, factor_of_percent, percent_of_bpm};
use crate::automation::{
    AutomationLibraryClip, AutomationPoint, ClipDomain, ClipMode, ADJUSTMENT_CLIP, KNOB_CLIP,
    TEMPO_CLIP,
};
use crate::ui::tracks::{
    classify_automation_double_click, AutomationDoubleClickOutcome, AutomationLaneMap,
};

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn a_tempo_clip_editor_labels_its_grid_in_bpm() {
    let profile = EditorProfile::of(TEMPO_CLIP.0, TEMPO_CLIP.1);
    let labels = profile.labels();
    let texts: Vec<&str> = labels.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(texts, ["40", "100", "150", "200", "250", "300"]);
    assert!(close(labels[0].0, 0.0) && close(labels[5].0, 100.0));
    // 150 BPM sits where the linear 40..300 axis puts it.
    assert!(close(labels[2].0, (150.0 - 40.0) / 260.0 * 100.0));
    assert_eq!(profile.grid_lines().len(), labels.len());
}

#[test]
fn an_adjustment_clip_editor_labels_its_grid_as_factors_with_one_in_the_middle() {
    let labels = EditorProfile::of(ADJUSTMENT_CLIP.0, ADJUSTMENT_CLIP.1).labels();
    let texts: Vec<&str> = labels.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(
        texts,
        ["\u{d7}0.5", "\u{d7}0.75", "\u{d7}1", "\u{d7}1.5", "\u{d7}2"]
    );
    assert!(close(labels[2].0, 50.0));
}

#[test]
fn a_tempo_point_drag_snaps_to_whole_bpm_and_fine_to_a_tenth() {
    let axis = EditorProfile::of(TEMPO_CLIP.0, TEMPO_CLIP.1).axis();
    let raw = percent_of_bpm(120.4);
    assert!(close(bpm_of_percent(axis.snap(raw, true)), 120.0));
    let raw = percent_of_bpm(120.46);
    assert!(close(bpm_of_percent(axis.snap(raw, true)), 120.0));
    assert!(close(bpm_of_percent(axis.snap(raw, false)), 120.5));
    assert!(close(axis.snap(0.0, true), 0.0) && close(axis.snap(100.0, true), 100.0));
}

#[test]
fn an_adjustment_point_snaps_to_twentieth_octaves_with_one_on_the_grid() {
    let axis = EditorProfile::of(ADJUSTMENT_CLIP.0, ADJUSTMENT_CLIP.1).axis();
    assert_eq!(axis.snap(51.9, true), 50.0);
    assert_eq!(factor_of_percent(axis.snap(50.4, true)), 1.0);
    let up = factor_of_percent(axis.snap(53.0, true));
    assert!(close(up, 2.0_f32.powf(0.1)), "one step is 2^0.1, got {up}");
    assert_eq!(axis.snap(53.0, false), 53.0, "bypassed it is free");
}

#[test]
fn set_value_types_bpm_on_a_tempo_point() {
    let axis = EditorProfile::of(TEMPO_CLIP.0, TEMPO_CLIP.1).axis();
    assert_eq!(axis.text(percent_of_bpm(120.0)), "120 BPM");
    for typed in ["90", "90 BPM", " 90 bpm "] {
        let v = axis.parse(typed).expect(typed);
        assert!(close(bpm_of_percent(v), 90.0), "{typed}");
    }
    assert_eq!(axis.parse("1000"), Some(100.0), "clamped to the axis");
    assert_eq!(axis.parse("fast"), None);
}

#[test]
fn set_value_types_a_factor_on_an_adjustment_point() {
    let axis = EditorProfile::of(ADJUSTMENT_CLIP.0, ADJUSTMENT_CLIP.1).axis();
    assert_eq!(axis.text(50.0), "\u{d7}1");
    assert_eq!(axis.text(percent_of_factor(1.25)), "\u{d7}1.25");
    for typed in ["1.25", "\u{d7}1.25", "x1.25", "1.25x"] {
        let v = axis.parse(typed).expect(typed);
        assert!(close(factor_of_percent(v), 1.25), "{typed}");
    }
    assert_eq!(axis.parse("0"), None, "a factor is positive");
}

#[test]
fn the_row_lane_snaps_with_the_profile() {
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 40.0));
    let map = AutomationLaneMap::new(rect, 0.0, 8.0);
    let at = |kind: (ClipDomain, ClipMode), bpm_percent: f32| {
        let mut clip = AutomationLibraryClip::new(1, "Row", 8.0);
        (clip.domain, clip.mode) = kind;
        clip.points = vec![
            AutomationPoint {
                id: 1,
                time_beats: 0.0,
                value: 0.0,
                tension: 0.0,
            },
            AutomationPoint {
                id: 2,
                time_beats: 8.0,
                value: 100.0,
                tension: 0.0,
            },
        ];
        let pos = egui::pos2(map.beat_to_x(4.0), map.value_to_y(bpm_percent));
        // Snapping on; the grid only matters for the time.
        let grid = Some(crate::span_edit::SnapGrid::new(
            1,
            crate::time_signature::TimeSignature::COMMON,
        ));
        match classify_automation_double_click(&clip, &map, pos, grid) {
            AutomationDoubleClickOutcome::AddPoint { value, .. } => value,
            AutomationDoubleClickOutcome::OpenEditor => panic!("expected an add"),
        }
    };
    let tempo = at(TEMPO_CLIP, 50.0);
    assert!(close(bpm_of_percent(tempo), bpm_of_percent(tempo).round()));
    let knob = at(KNOB_CLIP, 53.0);
    assert!(close(knob, 50.0), "a knob keeps its ten steps, got {knob}");
}

#[test]
fn a_knob_clip_keeps_its_percent_axis_exactly() {
    let profile = EditorProfile::of(KNOB_CLIP.0, KNOB_CLIP.1);
    let texts: Vec<String> = profile.labels().into_iter().map(|(_, t)| t).collect();
    assert_eq!(texts, ["0%", "20%", "40%", "60%", "80%", "100%"]);
    let lines = profile.grid_lines();
    assert_eq!(lines.len(), 11);
    assert_eq!(lines[5], 50.0);
    let axis = profile.axis();
    assert_eq!(axis.text(37.5), "37.5");
    assert_eq!(axis.parse("37.5%"), Some(37.5));
    assert_eq!(axis.snap(44.0, true), 40.0);
    assert_eq!(axis.snap(44.0, false), 44.0);
}
