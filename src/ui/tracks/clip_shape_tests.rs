//! Which part of its box a sample clip is seen in, on plain numbers: the lane is 800 px for
//! 16 beats (50 px a beat), 60 px high.

use super::automation_lane::clip_box;
use super::clip_shape::{region, Region};
use super::TimelineView;
use crate::clip_mix::{resolve_clips, ClipFade, ClipInput, MixSettings};

const PX_PER_BEAT: f32 = 50.0;

/// What a clip shows at one beat.
enum Want {
    Nothing,
    /// The whole box, top to bottom.
    Whole,
    /// Its floor is the top of clip `.0`'s range, both strictly inside the box.
    Meets(usize),
}

/// A clip as (start beat, placed beats, beats of source, fade-in seconds), at 120 bpm.
type Clip = (f64, f64, f64, Option<f32>);

/// A case: its name, its clips and what (clip, beat) shows.
type Case<'a> = (&'a str, Vec<Clip>, Vec<(usize, f64, Want)>);

fn resolve(clips: &[Clip]) -> Vec<crate::clip_mix::ResolvedClip> {
    let inputs: Vec<ClipInput> = clips
        .iter()
        .enumerate()
        .map(|(i, &(start, len, source, fade_in))| ClipInput {
            id: i as u64,
            start_beat: start,
            length_beats: len,
            trim_beats: 0.0,
            source_secs: source / 2.0,
            fade_in: ClipFade {
                manual_secs: fade_in,
                // A 4 s fade-in is fully bent.
                tension: (fade_in == Some(4.0)).then_some(-1.0),
            },
            fade_out: ClipFade::default(),
            gain_db: 0.0,
        })
        .collect();
    let map = crate::tempo_map::TempoMap::flat(120.0);
    resolve_clips(
        &inputs,
        &MixSettings {
            map: &map,
            rate: 44_100,
            declick: true,
        },
    )
}

fn regions(clips: &[Clip]) -> (Vec<Option<Region>>, egui::Rect) {
    let resolved = resolve(clips);
    let view = TimelineView::new(4.0, 0.0, 4.0);
    let lane = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 60.0));
    let boxes: Vec<egui::Rect> = clips
        .iter()
        .map(|c| {
            clip_box(
                lane,
                c.0 as f32 * PX_PER_BEAT,
                (c.0 + c.1) as f32 * PX_PER_BEAT,
            )
        })
        .collect();
    let regions = (0..clips.len())
        .map(|i| region(&resolved, i as u64, view, lane, boxes[i]))
        .collect();
    (regions, boxes[0])
}

#[test]
fn a_clips_region_per_case() {
    let cases: Vec<Case> = vec![
        (
            "two clips meet along the curve of the upper clip's fade-in",
            vec![(0.0, 8.0, 99.0, None), (4.0, 8.0, 99.0, None)],
            vec![(0, 5.0, Want::Meets(1))],
        ),
        (
            "a clip under another's body is not seen",
            vec![(0.0, 12.0, 99.0, None), (2.0, 8.0, 99.0, None)],
            vec![(0, 6.0, Want::Nothing)],
        ),
        (
            "a handover narrower than 3 px is a straight edge",
            vec![(0.0, 8.0, 99.0, None), (7.95, 4.0, 99.0, None)],
            vec![(1, 7.97, Want::Whole), (0, 7.97, Want::Nothing)],
        ),
        (
            "a box cropped past its sample keeps its tail where nothing else plays",
            vec![(0.0, 8.0, 4.0, None), (6.0, 4.0, 99.0, None)],
            vec![(0, 5.0, Want::Whole), (0, 7.0, Want::Nothing)],
        ),
        (
            "identical stacked takes with a manual fade-in show the lower one above the curve",
            vec![(0.0, 8.0, 99.0, None), (0.0, 8.0, 99.0, Some(1.0))],
            vec![(0, 0.5, Want::Meets(1)), (0, 4.0, Want::Nothing)],
        ),
        (
            "a clip whose flat foot is all a third one leaves it has nothing seen",
            vec![
                (0.0, 16.0, 99.0, None),
                (4.0, 8.0, 99.0, Some(4.0)),
                (4.4, 10.0, 99.0, None),
            ],
            vec![(1, 4.1, Want::Nothing), (1, 6.0, Want::Nothing)],
        ),
    ];
    for (name, clips, probes) in cases {
        let (regions, first) = regions(&clips);
        let (top, bottom) = (first.top(), first.bottom());
        for (clip, beat, want) in probes {
            let x = beat as f32 * PX_PER_BEAT;
            let seen = |i: usize| {
                regions[i]
                    .as_ref()
                    .map_or(Some((top, bottom)), |r| r.range_at(x))
            };
            let at = format!("{name}: clip {clip} at beat {beat}");
            match want {
                Want::Nothing => assert_eq!(seen(clip), None, "{at}"),
                Want::Whole => assert_eq!(seen(clip), Some((top, bottom)), "{at}"),
                Want::Meets(other) => {
                    let (_, floor) = seen(clip).expect(&at);
                    let (other_top, _) = seen(other).expect(&at);
                    assert!((floor - other_top).abs() < 0.01, "{at}: {floor}");
                    assert!(other_top > top + 1.0 && other_top < bottom - 1.0, "{at}");
                }
            }
        }
    }
}

/// The signal line's y at each beat of a case: `None`, or the range it lies in. Clip `i`'s row
/// middle is `10 + 20 i`.
#[test]
fn the_signal_line_follows_what_is_heard() {
    type Probes = Vec<(f64, Option<(f32, f32)>)>;
    let cases: Vec<(&str, Vec<Clip>, Probes)> = vec![
        (
            "a lone fade-in leaves the line flat on its row",
            vec![(0.0, 8.0, 99.0, Some(1.0))],
            vec![(0.5, Some((10.0, 10.0))), (4.0, Some((10.0, 10.0)))],
        ),
        (
            "a handover crosses from the lower row to the upper by the level",
            vec![(0.0, 8.0, 99.0, None), (4.0, 8.0, 99.0, Some(1.0))],
            vec![
                (3.0, Some((10.0, 10.0))),
                (4.0, Some((10.0, 10.1))),
                (5.0, Some((10.5, 29.5))),
                (6.5, Some((30.0, 30.0))),
            ],
        ),
        (
            "a clip inside another goes down to its row and back",
            vec![(0.0, 12.0, 99.0, None), (4.0, 2.0, 99.0, None)],
            vec![
                (2.0, Some((10.0, 10.0))),
                (5.0, Some((30.0, 30.0))),
                (8.0, Some((10.0, 10.0))),
            ],
        ),
        (
            "clips that touch with no fade step from row to row",
            vec![(0.0, 4.0, 99.0, None), (4.0, 4.0, 99.0, None)],
            vec![(3.9, Some((10.0, 10.0))), (4.1, Some((30.0, 30.0)))],
        ),
        (
            "where nothing plays there is no line",
            vec![(0.0, 2.0, 99.0, None), (6.0, 2.0, 99.0, None)],
            vec![(4.0, None), (20.0, None)],
        ),
    ];
    for (name, clips, probes) in cases {
        let resolved = resolve(&clips);
        for (beat, want) in probes {
            let y =
                super::clip_shape::signal_y(&resolved, |id| Some(10.0 + 20.0 * id as f32), beat);
            let ok = match (y, want) {
                (None, None) => true,
                (Some(y), Some((lo, hi))) => lo - 0.01 <= y && y <= hi + 0.01,
                _ => false,
            };
            assert!(ok, "{name}: beat {beat} gave {y:?}, wanted {want:?}");
        }
    }
    // Half way through the handover (beats 4 to 6) the line is at the fade's own level.
    let resolved = resolve(&[(0.0, 8.0, 99.0, None), (4.0, 8.0, 99.0, Some(1.0))]);
    let want = 10.0 + 20.0 * curve::clip_fade_shape(0.5, resolved[1].fade_in_tension);
    let y = super::clip_shape::signal_y(&resolved, |id| Some(10.0 + 20.0 * id as f32), 5.0);
    assert!(y.is_some_and(|y| (y - want).abs() < 0.01), "{y:?} {want}");
}

#[test]
fn the_waveform_columns_stay_inside_their_ranges() {
    let (regions, _) = regions(&[(0.0, 8.0, 99.0, None), (4.0, 8.0, 99.0, None)]);
    let region = regions[0].as_ref().expect("a region");
    let ctx = crate::fonts::context();
    let output = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        let painter = ui.ctx().layer_painter(egui::LayerId::background());
        // Loud columns over the box, 4 to 12 beats: the part over the overlap is cut.
        let plot = egui::Rect::from_min_max(egui::pos2(200.0, 2.0), egui::pos2(600.0, 59.0));
        let cols = vec![[-1.0, 1.0, -1.0, 1.0]; 400];
        super::lane_draw::paint_waveform_columns(
            &painter,
            plot,
            &cols,
            2,
            egui::Color32::WHITE,
            1.0,
            |p| p,
            Some(region),
        );
    });
    let bars: Vec<egui::Rect> = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Rect(r) => Some(r.rect),
            _ => None,
        })
        .collect();
    assert!(!bars.is_empty());
    for bar in bars {
        let (top, floor) = region.inner_at(bar.left()).expect("a bar only where seen");
        assert!(
            bar.top() >= top - 0.01 && bar.bottom() <= floor + 0.01,
            "{bar:?}"
        );
    }
}

/// A fade with nothing below cuts into the clip, on either side and bend: under the curve the
/// solid part, above it the bare part, meeting at one y; past the fade the clip is whole.
#[test]
fn a_fade_with_nothing_below_splits_the_clip_at_its_curve() {
    let view = TimelineView::new(4.0, 0.0, 4.0);
    let lane = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 60.0));
    let bounds = clip_box(lane, 0.0, 400.0);
    for (fade_in, tension) in [(true, 0.0), (true, -1.0), (false, 0.0), (false, -1.0)] {
        let xs = [10.5, 25.5, 40.5].map(|x| if fade_in { x } else { 400.0 - x });
        let mut resolved = resolve(&[(0.0, 8.0, 99.0, None)]);
        let r = &mut resolved[0];
        let (len, bend) = if fade_in {
            (&mut r.fade_in_beats, &mut r.fade_in_tension)
        } else {
            (&mut r.fade_out_beats, &mut r.fade_out_tension)
        };
        (*len, *bend) = (1.0, tension);
        let region = region(&resolved, 0, view, lane, bounds).expect("a fade cuts in");
        let (solid, bare) = (region.split_at_cut(false), region.split_at_cut(true));
        for x in xs {
            let what = format!("fade-in {fade_in}, tension {tension}, x {x}");
            let (curve, bottom) = solid.range_at(x).expect("solid under the curve");
            let (top, meets) = bare.range_at(x).expect("bare above the curve");
            assert_eq!((top, bottom), (bounds.top(), bounds.bottom()), "{what}");
            assert_eq!(meets, curve, "{what}: one curve");
            assert!(curve > top && curve < bottom, "{what}: strictly inside");
            assert!(solid.inner_at(x).is_none_or(|(t, _)| t == curve), "{what}");
            assert!(bare.inner_at(x).is_none_or(|(_, f)| f == curve), "{what}");
        }
        // The name sits under the highest top of the columns it spans.
        let name = solid.name_at(1.0, 360.0).expect("room for a name");
        let tops = (0..=360).map(|k| solid.range_at(name.x + k as f32 + 0.5).unwrap().0);
        assert_eq!(name.y, tops.fold(f32::MIN, f32::max), "fade-in {fade_in}");
        let whole = Some((bounds.top(), bounds.bottom()));
        assert_eq!(solid.range_at(200.5), whole, "past the fade: whole");
        assert_eq!(bare.range_at(200.5), None, "past the fade: nothing bare");
    }
}

/// Two clips meeting along a fade leave a void of at least 3 px between their fills, across
/// the curve too (a column's neighbours count) and up to the box's top and bottom: a curve
/// near an edge is never taken for the edge.
#[test]
fn two_clips_meeting_on_a_curve_leave_a_three_pixel_void_even_on_a_steep_one() {
    for (name, fade) in [("a long crossfade", None), ("a 4 px fade", Some(0.04))] {
        let (regions, bounds) = regions(&[(0.0, 8.0, 99.0, None), (4.0, 8.0, 99.0, fade)]);
        let (lower, upper) = (regions[0].as_ref().unwrap(), regions[1].as_ref().unwrap());
        // What the lane draws: a column of 2 px or more.
        let drawn = |r: &Region, x: f32| r.inner_at(x).filter(|r| r.1 - r.0 >= 2.0);
        let mut voids = 0;
        for k in 200..400 {
            let x = k as f32 + 0.5;
            if let (Some(seen), Some(inner)) = (upper.range_at(x), drawn(upper, x)) {
                let apart = seen.0 == bounds.top() || inner.0 >= seen.0 + 1.5 - 0.01;
                assert!(
                    apart,
                    "{name}: x {x}: snapped to the edge {seen:?} {inner:?}"
                );
            }
            let Some((_, floor)) = drawn(lower, x).filter(|r| r.1 < bounds.bottom()) else {
                continue;
            };
            voids += 1;
            for dx in [-1.0, 0.0, 1.0] {
                if let Some((top, _)) = drawn(upper, x + dx) {
                    assert!(top >= floor + 3.0 - 0.01, "{name}: x {x}: {floor} vs {top}");
                }
            }
        }
        assert!(voids > 0, "{name}: no void found");
    }
}
