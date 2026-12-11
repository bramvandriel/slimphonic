//! A Samples lane holding a stack of takes shows take rows under it, opened and closed by the
//! track's fold triangle (plan `20261207.Comping`, K4b).

use super::clip_selection_and_rename::shapes_of;
use super::freeze_links_and_expanded_rows::fold_control;
use super::*;
use crate::app_samples::sample_clip_instance_tests::write_test_wav;
use crate::ui::tracks::header::fold_control_shown;

/// A Samples track with two overlapping clips of different files, laid out until the lane has
/// found its two take rows (one frame finds them, the next lays them out).
fn two_takes() -> (SlimphonicApp, egui::Context, test_tmp::TestDir) {
    let dir = test_tmp::TestDir::new("take_rows");
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let idx = app.add_track(InstrumentKind::Sample);
    for (name, beat) in [("a.wav", 1.0), ("b.wav", 1.25)] {
        write_test_wav(&dir.join(name), 44100, 44100);
        app.create_sample_instance(idx, &dir.join(name), beat);
    }
    app.selection = crate::Selection::None;
    let ctx = crate::fonts::context();
    layout_at(&mut app, &ctx, 1200.0);
    app.refresh_track_layout();
    (app, ctx, dir)
}

#[test]
fn take_rows_open_under_the_lane_and_the_fold_triangle_closes_them() {
    let (mut app, ctx, _dir) = two_takes();
    let id = app.tracks[0].id;
    let standard = app.tracks_view.track_layout_config.standard_height;
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let (row, lane) = probe.rows[0];
    assert_eq!((lane.height(), row.height()), (standard, 3.0 * standard));
    let (_, members, folded) = fold_control(&ctx, id).unwrap();
    assert!(fold_control_shown(members) && !folded);
    // The clip boxes of take row `k` (1 and 2 under the lane): rects inside its band.
    let boxes = |app: &mut SlimphonicApp, k: f32| -> Vec<egui::Rect> {
        let top = lane.top() + k * standard;
        shapes_of(app, &ctx)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Rect(r)
                    if r.rect.top() >= top
                        && r.rect.bottom() <= top + standard
                        && r.rect.height() < standard
                        && r.rect.left() > lane.left() + 20.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect()
    };
    let open = [boxes(&mut app, 1.0), boxes(&mut app, 2.0)];
    assert!(
        open.iter().all(|row| !row.is_empty()),
        "a clip box per take row"
    );

    assert!(app.toggle_fold(id));
    let probe = layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(probe.rows[0].0.height(), standard, "folded: the lane alone");
    let (first, second) = (boxes(&mut app, 1.0), boxes(&mut app, 2.0));
    assert!(
        first
            .iter()
            .chain(&second)
            .all(|r| !open[0].contains(r) && !open[1].contains(r)),
        "folded: no take row clip box"
    );
}

#[test]
fn the_mixer_row_of_a_track_with_take_rows_is_as_tall_as_the_tracks_row() {
    let (mut app, ctx, _dir) = two_takes();
    let (probe, mixer) = both_panes(&mut app, &ctx);
    let standard = app.tracks_view.track_layout_config.standard_height;
    assert_eq!(mixer[0].1.height(), 3.0 * standard);
    assert_eq!(mixer[0].1.height(), probe.rows[0].0.height());
}
