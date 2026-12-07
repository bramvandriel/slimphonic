//! The Piano / Scale tabs' reach down to the toolbar's rule, through real frames.

use super::paint_mode_tests::click;
use super::performance_pane::GEOMETRY;
use super::pointer_and_key_tests::Harness;
use super::scale_tab_tests::{rig, C_MAJOR};
use super::*;

/// The rig drawn at `ppp` pixels per point.
fn at_scale(ppp: f32, view: PitchView) -> (Harness, MidiClip) {
    let (mut h, mut clip) = rig(C_MAJOR, view, &[60]);
    h.ctx.set_pixels_per_point(ppp);
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    (h, clip)
}

/// Every horizontal line segment of the last frame as `(y, left, right)`.
fn hlines(h: &Harness) -> Vec<(f32, f32, f32)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(f32, f32, f32)>) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            egui::Shape::LineSegment { points, .. } if points[0].y == points[1].y => {
                out.push((points[0].y, points[0].x, points[1].x));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

/// The tabs' bottom line, the rule's line and the open tab's break, for the open tab `open`.
fn assert_one_line(h: &Harness, open: &str) {
    let tab = GEOMETRY.get(&h.ctx, open);
    let rule = GEOMETRY.get(&h.ctx, "tab_rule");
    let y = rule.center().y;
    let on_line: Vec<_> = hlines(h)
        .into_iter()
        .filter(|(ly, ..)| (ly - y).abs() <= 0.5)
        .collect();
    // The tabs' bottom edge is that line: a half stroke above their rect's bottom.
    let edge = tab.bottom() - crate::ui::widgets::TAB_STROKE_WIDTH / 2.0;
    assert!((edge - y).abs() <= 0.5, "tab edge {edge}, rule line {y}");
    assert!(
        on_line
            .iter()
            .any(|(_, _, right)| (right - rule.right()).abs() <= 0.5),
        "the rule runs to the row's right edge: {on_line:?}"
    );
    // One line, in pieces: nothing runs through the open tab, whichever piece drew it.
    for (ly, left, right) in &on_line {
        assert!(
            *right <= tab.left() + 1.0 || *left >= tab.right() - 1.0,
            "line at {ly} from {left} to {right} crosses the open tab {tab:?}"
        );
    }
}

#[test]
fn the_tabs_bottom_line_and_the_toolbar_rule_are_one_line_at_both_scales() {
    for ppp in [1.0, 1.25] {
        for (view, open) in [
            (PitchView::Piano, "tab_Piano"),
            (PitchView::Scale, "tab_Scale"),
        ] {
            let (h, _) = at_scale(ppp, view);
            assert_one_line(&h, open);
        }
    }
}

#[test]
fn the_inactive_scale_tab_reaches_the_rule_too() {
    let (mut h, mut clip) = at_scale(1.0, PitchView::Piano);
    h.note_names = vec![crate::clap_host::ClapNoteNameEntry {
        name: "Kick".to_string(),
        key: 60,
    }];
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    assert_one_line(&h, "tab_Piano");
    let (scale, rule) = (
        GEOMETRY.get(&h.ctx, "tab_Scale"),
        GEOMETRY.get(&h.ctx, "tab_rule"),
    );
    assert!((scale.bottom() - 0.5 - rule.center().y).abs() <= 0.5);
}

#[test]
fn the_label_stays_level_with_the_mode_pills_and_the_row_does_not_grow() {
    for ppp in [1.0, 1.25] {
        let (h, _) = at_scale(ppp, PitchView::Piano);
        let pill = GEOMETRY.get(&h.ctx, "mode_Edit");
        let piano = GEOMETRY.get(&h.ctx, "tab_Piano");
        let label = h
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text() == "Piano" => {
                    Some(t.pos.y + t.galley.size().y / 2.0)
                }
                _ => None,
            })
            .next()
            .expect("the Piano label");
        assert!(
            (label - pill.center().y).abs() <= 0.5,
            "label {label}, pills {}",
            pill.center().y
        );
        // The tab is the pills' height plus its foot, which ends on the rule's line.
        let foot = piano.height() - pill.height();
        assert!(
            foot > 0.0 && (piano.top() - pill.top()).abs() <= 0.5,
            "{piano:?} {pill:?}"
        );
        let rule = GEOMETRY.get(&h.ctx, "tab_rule");
        assert!(
            (rule.top() - pill.bottom() - h.ctx.global_style().spacing.item_spacing.y).abs() <= 0.5
        );
    }
}

#[test]
fn the_toolbar_takes_the_space_it_took_before_the_tabs_had_a_foot() {
    // Pinned from a run with no foot: the rule's allocation, and the grid beside it.
    let (h, _) = at_scale(1.0, PitchView::Piano);
    let rule = GEOMETRY.get(&h.ctx, "tab_rule");
    assert!(
        (rule.top() - 60.1).abs() < 0.1 && (rule.bottom() - 66.1).abs() < 0.1,
        "{rule:?}"
    );
    let grid = GEOMETRY.get(&h.ctx, "note_grid");
    assert_eq!((grid.left(), grid.right()), (52.0, 792.0));
}

#[test]
fn clicking_the_foot_of_a_tab_still_opens_it() {
    let (mut h, mut clip) = at_scale(1.0, PitchView::Piano);
    let tab = GEOMETRY.get(&h.ctx, "tab_Scale");
    click(
        &mut h,
        &mut clip,
        egui::pos2(tab.center().x, tab.bottom() - 1.0),
    );
    assert_eq!(clip.pitch_view, PitchView::Scale);
}
