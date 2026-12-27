//! A sample clip around a tempo change: its right-edge zone, its waveform and a move all follow
//! the tempo map (a clip's length and trim are seconds at the tempo of its start).

use super::central_panel_smoke_tests::flat_shapes;
use super::clip_shape::instance_box;
use super::hit_test::{hit_test_body, hit_test_edges, EDGE_GRAB_OUTSIDE_PX};
use super::lane_draw::{draw_clip_waveform, ClipFrames};
use super::{InstanceHit, TimelineView};
use crate::app_clips::ClipInstanceCopy;
use crate::clip_placement::{Placement, PlacementLength};
use crate::tempo_map::{Segment, TempoMap};
use crate::{SampleClipInstance, SampleLibraryClip};

/// 96 BPM, then a step to 120 at beat 18 or a ramp to 140 over 18..26.
fn maps() -> [(&'static str, TempoMap); 2] {
    let map = |parts: &[(f64, f64, f64, f64)]| {
        let seg = |&(start_beat, end_beat, from_bpm, to_bpm)| Segment {
            start_beat,
            end_beat,
            from_bpm,
            to_bpm,
            start_secs: 0.0,
        };
        TempoMap::new(96.0, parts.iter().map(seg).collect())
    };
    [
        (
            "step",
            map(&[(0.0, 18.0, 96.0, 96.0), (18.0, 1000.0, 120.0, 120.0)]),
        ),
        (
            "ramp",
            map(&[
                (0.0, 18.0, 96.0, 96.0),
                (18.0, 26.0, 96.0, 140.0),
                (26.0, 1000.0, 140.0, 140.0),
            ]),
        ),
    ]
}

fn library() -> Vec<SampleLibraryClip> {
    vec![SampleLibraryClip {
        id: 7,
        name: "loop".to_string(),
        path: std::path::PathBuf::new(),
        natural_length_secs: 60.0,
        tempo_bpm: None,
        overview: None,
        original_frames: None,
    }]
}

fn clip(start: f32, length: Option<f32>) -> SampleClipInstance {
    let mut placement = Placement::at(start);
    placement.trim_start = 2.0;
    if let Some(l) = length {
        placement.length = PlacementLength::Pinned(l);
    }
    SampleClipInstance {
        id: 1,
        sample_id: 7,
        placement,
        fade_in: Default::default(),
        fade_out: Default::default(),
        gain_db: 0.0,
        stretch: Default::default(),
        plays: true,
        reversed: false,
        edits: Default::default(),
        normalize: None,
    }
}

/// Before, straddling and after the change, cropped; and one following the sample.
fn clips() -> [(&'static str, SampleClipInstance); 4] {
    [
        ("before", clip(4.0, Some(8.0))),
        ("straddling", clip(10.0, Some(24.0))),
        ("after", clip(30.0, Some(8.0))),
        ("following", clip(10.0, None)),
    ]
}

/// 20 px a beat from beat 0.
fn view_and_lane() -> (TimelineView, egui::Rect) {
    let lane = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 60.0));
    (TimelineView::new(15.0, 0.0, 4.0), lane)
}

#[test]
fn the_right_edge_zone_sits_on_the_drawn_edge() {
    let (view, lane) = view_and_lane();
    let lib = library();
    for (map_name, map) in maps() {
        for (name, inst) in clips() {
            let right = instance_box(&inst, &lib, &map, view, lane).right();
            let at = |x: f32| {
                let length = |c: &SampleClipInstance| c.length_beats(&lib, &map);
                hit_test_edges(
                    std::slice::from_ref(&inst),
                    length,
                    view,
                    lane,
                    egui::pos2(x, 30.0),
                )
            };
            // Just inside the edge, just past it, further out.
            let zone = [
                right - 1.0,
                right + EDGE_GRAB_OUTSIDE_PX - 0.5,
                right + EDGE_GRAB_OUTSIDE_PX + 2.0,
            ]
            .map(at);
            let grabbed = matches!(
                zone,
                [
                    Some(InstanceHit::RightEdge(_)),
                    Some(InstanceHit::RightEdge(_)),
                    None
                ]
            );
            assert!(grabbed, "{map_name}, {name}: {zone:?}");
            let body = |x: f32| {
                let length = |c: &SampleClipInstance| c.length_beats(&lib, &map);
                hit_test_body(std::slice::from_ref(&inst), view.x_to_beat(lane, x), length)
            };
            assert!(
                body(right - 1.0).is_some() && body(right + 1.0).is_none(),
                "{map_name}, {name}: the body ends at the drawn edge"
            );
        }
    }
}

/// The x range of the bars the lane draws for `inst`'s waveform, whose source is silent but
/// for the seconds `loud` (the whole of it when `None`), from the overview or, when that is
/// `coarse`, from the frames.
fn bars(
    inst: &SampleClipInstance,
    map: &TempoMap,
    loud: Option<(f32, f32)>,
    coarse: bool,
) -> (f32, f32) {
    let (view, lane) = view_and_lane();
    let lib = library();
    let bps = if coarse { 5.0 } else { 50.0 };
    let level = |s: f32| 0.8 * f32::from(loud.is_none_or(|(a, b)| s >= a && s < b));
    let buckets: Vec<[f32; 4]> = (0..(60.0 * bps) as usize)
        .map(|k| [level(k as f32 / bps); 4])
        .collect();
    let (start, trim) = (inst.placement.start_beat, inst.placement.trim_start);
    let bpm = map.bpm_at(f64::from(start)) as f32;
    let source = (0..if coarse { 60_000 } else { 0 }).flat_map(|f| [level(f as f32 / 1000.0); 2]);
    let source = sample_asset::SampleAsset::new(2, 1000, source.collect());
    let buffer = crate::audio::AudioBuffer {
        samples: sample_asset::with_mirror(&source).into_raw_data(),
        frames: 60_000,
    };
    let frames = coarse.then_some(ClipFrames {
        buffer: &buffer,
        rate: 1000.0,
        song_secs_per_beat: 60.0 / bpm,
    });
    let natural = lib[0].natural_length_beats(1.0, bpm);
    let mirrored_in = inst.reversed.then_some(natural);
    let end = natural.min(trim + inst.local_length_beats(&lib, map));
    let rect = instance_box(inst, &lib, map, view, lane);
    let output = crate::headless_frame::run_frame(
        &crate::fonts::context(),
        egui::RawInput::default(),
        |ui| {
            let painter = ui.ctx().clone().layer_painter(egui::LayerId::background());
            #[rustfmt::skip]
            draw_clip_waveform(
                &painter, view, map, lane, rect, start, trim, trim, end, mirrored_in, false, 60.0 / bpm,
                &buckets, bps, 2, egui::Color32::WHITE, 1.0, frames, None,
            );
        },
    );
    let rects: Vec<egui::Rect> = flat_shapes(&output.shapes)
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Rect(r) if r.rect.height() > 2.0 => Some(r.rect),
            _ => None,
        })
        .collect();
    let edge = |f: fn(&egui::Rect) -> f32, init: f32, pick: fn(f32, f32) -> f32| {
        rects.iter().map(f).fold(init, pick)
    };
    (
        edge(|r| r.left(), f32::MAX, f32::min),
        edge(|r| r.right(), f32::MIN, f32::max),
    )
}

#[test]
fn a_source_second_is_drawn_where_the_engine_plays_it() {
    let (view, lane) = view_and_lane();
    let lib = library();
    for (map_name, map) in maps() {
        for (name, inst) in clips().into_iter().take(3) {
            let case = format!("{map_name}, {name}");
            let start = f64::from(inst.placement.start_beat);
            let secs_per_beat = 60.0 / map.bpm_at(start);
            let trim_secs = f64::from(inst.placement.trim_start) * secs_per_beat;
            // The source second a quarter of the way through the clip's playing time.
            let into = f64::from(inst.local_length_beats(&lib, &map)) * secs_per_beat * 0.25;
            let loud = (trim_secs + into) as f32;
            let (left, right) = bars(&inst, &map, Some((loud, loud + 0.2)), false);
            let play_x = view.beat_to_x(lane, map.beat_at(map.seconds_at(start) + into) as f32);
            assert!(
                left <= play_x + 1.5 && play_x - 1.5 <= right,
                "{case}: plays at x {play_x}, drawn {left}..{right}"
            );
            let outline = instance_box(&inst, &lib, &map, view, lane).right();
            let whole = bars(&inst, &map, None, false).1;
            assert!(
                (whole - outline).abs() <= 1.5,
                "{case}: waveform ends {whole}, outline {outline}"
            );
        }
    }
}

#[test]
fn a_reversed_clips_picture_is_the_forward_one_mirrored() {
    let (view, lane) = view_and_lane();
    let map = TempoMap::flat(120.0);
    let forward = clip(4.0, Some(8.0));
    let mut reversed = forward.clone();
    reversed.flip(&library(), &map);
    let area = instance_box(&forward, &library(), &map, view, lane);
    for coarse in [false, true] {
        // The clip plays the source's seconds 1 to 5.
        let loud = Some((1.6, 2.4));
        let (left, right) = bars(&forward, &map, loud, coarse);
        let (from, to) = bars(&reversed, &map, loud, coarse);
        let mirrored = (
            area.left() + area.right() - right,
            area.left() + area.right() - left,
        );
        assert!(
            (from - mirrored.0).abs() <= 1.5 && (to - mirrored.1).abs() <= 1.5,
            "coarse {coarse}: {from}..{to}, expected {mirrored:?}"
        );
    }
}

#[test]
fn moving_a_clip_across_a_change_keeps_its_seconds_and_what_it_plays() {
    let secs = |i: &SampleClipInstance, map: &TempoMap| {
        let per_beat = 60.0 / map.bpm_at(f64::from(i.placement.start_beat));
        let pinned = i.placement.effective_length(0.0);
        (
            f64::from(i.placement.trim_start) * per_beat,
            f64::from(pinned) * per_beat,
        )
    };
    let played = |i: &SampleClipInstance, map: &TempoMap| {
        let r =
            crate::clip_mix::resolve_track(std::slice::from_ref(i), &library(), map, 48_000, false);
        (r[0].source_offset_frames, r[0].len_frames as i64)
    };
    for (map_name, map) in maps() {
        for (name, from, to) in [
            ("across", 4.0, 30.0),
            ("out of a change", 10.0, 40.0),
            ("same tempo", 4.0, 8.0),
        ] {
            let moved = |before: &SampleClipInstance| {
                let mut copy = ClipInstanceCopy::Sample(before.clone());
                copy.set_start(to, &map);
                let ClipInstanceCopy::Sample(after) = copy else {
                    unreachable!()
                };
                after
            };
            let case = format!("{map_name}, {name}");
            // Stretched to the song tempo, a clip is fixed in beats.
            let mut stretched = clip(from, Some(6.0));
            stretched.stretch = crate::clip_mix::ClipStretch::ToTempo;
            let after = moved(&stretched);
            assert_eq!(
                (
                    after.placement.trim_start,
                    after.placement.effective_length(0.0)
                ),
                (2.0, 6.0),
                "{case}: a ToTempo clip keeps its beats"
            );
            for stretch in [
                crate::clip_mix::ClipStretch::Off,
                crate::clip_mix::ClipStretch::Ratio(1.5),
            ] {
                let case = format!("{case}, {stretch:?}");
                let mut before = clip(from, Some(6.0));
                before.stretch = stretch;
                let after = moved(&before);
                let (a, b) = (secs(&before, &map), secs(&after, &map));
                assert!(
                    (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6,
                    "{case}: {a:?} -> {b:?}"
                );
                let (offset_a, len_a) = played(&before, &map);
                let (offset_b, len_b) = played(&after, &map);
                assert_eq!(offset_a, offset_b, "{case}: the frame it starts from");
                assert!((len_a - len_b).abs() <= 1, "{case}: the frames it plays");
            }
        }
    }
}
