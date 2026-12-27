//! Which part of its box a sample clip is seen in, on plain numbers: the lane is 800 px for
//! 16 beats (50 px a beat), 60 px high.

use super::automation_lane::clip_box;
use super::clip_shape::{fades, region, Gap, Region};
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

/// The two fills end on the gap lines `draw_fade_curves` strokes, slivers at both borders
/// included, and close without a step where the curve runs flat along one.
#[test]
fn the_fills_end_on_the_gap_lines_and_close_gradually_along_a_border() {
    let view = TimelineView::new(4.0, 0.0, 4.0);
    let lane = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 60.0));
    let y = clip_box(lane, 0.0, 400.0).y_range();
    for (name, beats, tension) in [
        ("shallow", 1.5, 0.0),
        ("steep", 0.1, 0.0),
        ("strongly bent", 1.5, -1.0),
    ] {
        for (side_of_clip, rising) in [(0, true), (1, false)] {
            let mut resolved = resolve(&[(0.0, 12.0, 99.0, None), (4.0, 4.0, 99.0, None)]);
            let r = &mut resolved[1];
            (r.fade_in_beats, r.fade_out_beats) = (beats, beats);
            (r.fade_in_tension, r.fade_out_tension) = (tension, tension);
            let fade = fades(r)[side_of_clip];
            let x0 = view.beat_to_x(lane, fade.0 as f32);
            let x1 = view.beat_to_x(lane, (fade.0 + fade.1) as f32);
            // The curve itself, between the fade's ends.
            let level = |x: f32| {
                let t = (x - x0) / (x1 - x0);
                let t = if rising { t } else { 1.0 - t };
                (x0..=x1)
                    .contains(&x)
                    .then(|| y.max - curve::clip_fade_shape(t, tension) * y.span())
            };
            let (lower, upper) = (clip_box(lane, 0.0, 600.0), clip_box(lane, 200.0, 400.0));
            for (i, bounds, side) in [(1, upper, 1.0), (0, lower, -1.0)] {
                let what = format!("{name}, rising {rising}, side {side}");
                let clip = region(&resolved, i, view, lane, bounds).expect(&what);
                let edge = |x: f32| {
                    let (top, floor) = clip.fill_at(x.floor() + 0.5, x)?;
                    Some(if side > 0.0 { top } else { floor })
                };
                let gap = Gap::new(view, lane, y, fade, side);
                for w in gap.line(x0, x1, lane.x_range()).windows(2) {
                    let p = w[0] + (w[1] - w[0]) * 0.5;
                    if p.y > y.min + 0.25 && p.y < y.max - 0.25 {
                        let at = edge(p.x);
                        assert!(
                            at.is_some_and(|f| (f - p.y).abs() < 0.75),
                            "{what}: {p:?} {at:?}"
                        );
                    }
                }
                for x in (200..399).map(|k| k as f32 + 0.5) {
                    let (Some(a), Some(b)) = (level(x), level(x + 1.0)) else {
                        continue;
                    };
                    if let (true, Some(here), Some(next)) =
                        ((a - b).abs() < 0.3, edge(x), edge(x + 1.0))
                    {
                        assert!((here - next).abs() <= 1.0, "{what}: x {x}: {here} {next}");
                        // Near the border the gap is no wider than the curve is far from it.
                        let near = (a - y.min).min(y.max - a).max(1.5 * (a - b).abs());
                        assert!((here - a).abs() <= near + 0.35, "{what}: x {x}: {a} {here}");
                    }
                }
            }
        }
    }
    // Only what is on the lane gets points, however long the fade.
    let long = Gap::new(view, lane, y, (0.0, 2000.0, 0.0, true), 1.0);
    assert!(long.line(0.0, 100_000.0, lane.x_range()).len() <= 810);
}

/// A selected clip's lines are drawn only where its own fill is, go round each piece of it,
/// and a lone fade counts as the whole box.
#[test]
fn a_clip_that_meets_another_is_outlined_where_it_is_seen() {
    let view = TimelineView::new(4.0, 0.0, 4.0);
    let lane = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 60.0));
    for tension in [0.0, 1.0, -1.0] {
        let mut resolved = resolve(&[(0.0, 12.0, 99.0, None), (4.0, 4.0, 99.0, Some(1.0))]);
        resolved[1].fade_in_tension = tension;
        for (i, rect, pieces) in [
            (0, clip_box(lane, 0.0, 600.0), 2),
            (1, clip_box(lane, 200.0, 400.0), 1),
        ] {
            let own = region(&resolved, i, view, lane, rect).expect("a region");
            let ctx = crate::fonts::context();
            let output = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
                let painter = ui.ctx().layer_painter(egui::LayerId::background());
                let stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
                super::lane_draw::outline_seen(&painter, &own, rect, stroke);
            });
            let mut seen: Vec<egui::Pos2> = (output.shapes.iter())
                .filter_map(|s| match s.shape {
                    egui::Shape::LineSegment { points: [a, b], .. } => Some((a, b)),
                    _ => None,
                })
                .flat_map(|(a, b)| (1..2000).map(move |k| a + (b - a) * (k as f32 / 2000.0)))
                .collect();
            for p in &seen {
                let has = (own.fill_at(p.x.floor() + 0.5, p.x.floor() + 0.5))
                    .is_some_and(|(t, f)| f - t >= 1.0 && t - 1.0 <= p.y && p.y <= f + 1.0);
                assert!(
                    has,
                    "tension {tension}, clip {i}: {p:?} where the clip is not"
                );
            }
            // A curve's flat tail within half a pixel of the top has the top border.
            for x in (rect.left() as i32..rect.right() as i32).map(|x| x as f32 + 0.5) {
                let at_top =
                    (own.fill_at(x, x)).is_some_and(|(t, f)| f - t >= 1.0 && t < rect.top() + 0.5);
                let has = |p: &egui::Pos2| (p.x - x).abs() < 0.5 && p.y == rect.top() + 0.5;
                assert!(
                    !at_top || seen.iter().any(has),
                    "tension {tension}, clip {i}: no top border at {x}"
                );
            }
            seen.sort_by(|a, b| a.x.total_cmp(&b.x));
            let breaks = seen.windows(2).filter(|w| w[1].x - w[0].x > 2.0).count();
            assert_eq!(breaks + 1, pieces, "tension {tension}, clip {i}");
        }
    }
    let (lone, _) = regions(&[(0.0, 8.0, 99.0, Some(1.0))]);
    assert!(lone[0].as_ref().expect("a fade cuts in").is_whole());
}
