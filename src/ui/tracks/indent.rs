//! The track hierarchy's indentation (plan `20261007-GroupingUngrouping`
//! 1.9): a track at depth `d` draws `d` narrow dark bars side by side in
//! its header's free gutter, one per level, outermost first. Nothing in
//! the row moves. The bar for a level takes that level's parent's dimmed
//! colour while the parent is lit, so a selected Group lights a
//! column down all its members and a selected Instrument lights its
//! Linked Automation Tracks' inner bar. A parent counts as lit when its
//! `RowVisual` is Highlighted too: an Instrument selected inside a Group
//! lights the Group's bar on itself and its siblings. The number of bars comes from
//! `track_hierarchy::depth` alone; the drop indicator's insertion line
//! starts where the landing depth's bars end (`indent_extent`), so it
//! lines up with them.

use super::*;
use crate::settings::TrackLayoutConfig;
use crate::track_hierarchy::{self, HierarchyNode};
use crate::INDENT_BAR_GAP;

/// How a bar is coloured.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BarRole {
    /// The plain dark bar.
    Plain,
    /// Its level's parent is lit (selected, or holding a selected track):
    /// that parent's selected-row colour.
    ParentLit,
}

/// One bar of a row.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct IndentBar {
    pub rect: egui::Rect,
    /// 1 for the outermost level (a Group's members), counting inwards.
    pub level: usize,
    /// The track this level belongs to: the ancestor at depth `level - 1`.
    pub parent: u64,
    pub role: BarRole,
}

/// The bars' horizontal spans for `depth` levels, as offsets from the
/// row's left edge: `bar_width` wide (the config's `indent_bar_width`),
/// `INDENT_BAR_GAP` apart. When
/// they would overrun `gutter`, bar and gap shrink together to fill it
/// exactly; below 1 px a bar keeps 1 px with no gap and any level past
/// the gutter is left out (never reached with today's two levels).
pub(crate) fn bar_spans(depth: usize, gutter: f32, bar_width: f32) -> Vec<egui::Rangef> {
    if depth == 0 || gutter <= 0.0 {
        return Vec::new();
    }
    let n = depth as f32;
    let natural = n * bar_width + (n - 1.0) * INDENT_BAR_GAP;
    let scale = (gutter / natural).min(1.0);
    let (mut width, mut gap) = (bar_width * scale, INDENT_BAR_GAP * scale);
    if width < 1.0 {
        width = 1.0;
        gap = 0.0;
    }
    (0..depth)
        .map(|k| {
            let min = k as f32 * (width + gap);
            egui::Rangef::new(min, min + width)
        })
        .take_while(|span| span.max <= gutter + 1e-3)
        .collect()
}

/// Where `depth`'s bars end, from the row's left edge: the x an insertion
/// line for a track landing at that depth starts at (0 at the top level).
pub(crate) fn indent_extent(depth: usize, gutter: f32, bar_width: f32) -> f32 {
    bar_spans(depth, gutter, bar_width)
        .last()
        .map_or(0.0, |span| span.max)
}

/// `id`'s bars in `row`, outermost first, each lit when `lit` says
/// its level's parent is lit.
pub(crate) fn indent_bars<T: HierarchyNode>(
    nodes: &[T],
    id: u64,
    lit: impl Fn(u64) -> bool,
    row: egui::Rect,
    gutter: f32,
    bar_width: f32,
) -> Vec<IndentBar> {
    // Nearest first, so reversed: level 1 is the outermost ancestor.
    let mut parents = track_hierarchy::ancestors(nodes, id);
    parents.reverse();
    bar_spans(parents.len(), gutter, bar_width)
        .into_iter()
        .zip(parents)
        .enumerate()
        .map(|(k, (span, parent))| IndentBar {
            rect: egui::Rect::from_x_y_ranges(
                egui::Rangef::new(row.left() + span.min, row.left() + span.max),
                row.y_range(),
            ),
            level: k + 1,
            parent,
            role: if lit(parent) {
                BarRole::ParentLit
            } else {
                BarRole::Plain
            },
        })
        .collect()
}

/// The plain bar's fill: the panel background, darkened, so it reads as a
/// notch in the row whether the row is tinted or not.
pub(crate) fn plain_bar_fill(visuals: &egui::Visuals) -> egui::Color32 {
    blend_color(visuals.panel_fill, egui::Color32::BLACK, 0.6)
}

/// A bar's fill: plain, or `parent_row_tint`, the parent's row background
/// as drawn when selected (`selected_row_tint`), so a lit bar and the
/// Group's own background are one colour. A plain bar on a Collapsed row's thin line is
/// transparent: a dark block beside the line only adds noise.
pub(crate) fn bar_fill(
    visuals: &egui::Visuals,
    role: BarRole,
    parent_row_tint: egui::Color32,
    state: HeightState,
) -> egui::Color32 {
    match (role, state) {
        (BarRole::Plain, HeightState::Collapsed) => egui::Color32::TRANSPARENT,
        (BarRole::Plain, _) => plain_bar_fill(visuals),
        (BarRole::ParentLit, _) => parent_row_tint,
    }
}

/// Paints `track`'s bars over its header's gutter in `row`.
pub(super) fn draw_indent_bars(
    ui: &egui::Ui,
    tracks: &[Track],
    track_id: u64,
    visuals_by_id: &std::collections::HashMap<u64, crate::track_selection::RowVisual>,
    row: egui::Rect,
    config: &TrackLayoutConfig,
) {
    let bars = indent_bars(
        tracks,
        track_id,
        |id| visuals_by_id.get(&id).is_some_and(|v| v.tinted()),
        row,
        HEADER_GUTTER_WIDTH,
        config.indent_bar_width,
    );
    let state = tracks
        .iter()
        .position(|t| t.id == track_id)
        .map_or(HeightState::Standard, |i| {
            crate::track_layout::effective_state(tracks, i)
        });
    for bar in bars {
        let parent_tint = tracks
            .iter()
            .find(|t| t.id == bar.parent)
            .map_or(egui::Color32::TRANSPARENT, |t| selected_row_tint(ui, t));
        ui.painter().rect_filled(
            bar.rect,
            0.0,
            bar_fill(ui.visuals(), bar.role, parent_tint, state),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::track_hierarchy::tests::{top, Node};
    use crate::TrackKind;

    const ROW: egui::Rect = egui::Rect {
        min: egui::pos2(10.0, 100.0),
        max: egui::pos2(900.0, 100.0 + TrackLayoutConfig::DEFAULT.standard_height),
    };
    const INDENT_BAR_WIDTH: f32 = TrackLayoutConfig::DEFAULT.indent_bar_width;

    fn under(id: u64, parent: u64, kind: TrackKind) -> Node {
        Node {
            parent: Some(parent),
            ..top(id, kind)
        }
    }

    /// Group 10 > Instrument 11 > linked Automation 12; top-level 1; and a
    /// hand-built depth-3 chain (100 > 101 > 102 > 103), beyond what the
    /// rules allow, to show rendering takes any depth.
    fn tree() -> Vec<Node> {
        vec![
            top(1, TrackKind::Instrument),
            top(10, TrackKind::Group),
            under(11, 10, TrackKind::Instrument),
            Node {
                linked: Some(11),
                ..under(12, 11, TrackKind::Automation)
            },
            top(100, TrackKind::Group),
            under(101, 100, TrackKind::Instrument),
            under(102, 101, TrackKind::Instrument),
            under(103, 102, TrackKind::Automation),
        ]
    }

    fn bars(id: u64, lit: &[u64]) -> Vec<IndentBar> {
        indent_bars(
            &tree(),
            id,
            |t| lit.contains(&t),
            ROW,
            HEADER_GUTTER_WIDTH,
            INDENT_BAR_WIDTH,
        )
    }

    fn roles(bars: &[IndentBar]) -> Vec<(u64, BarRole)> {
        bars.iter().map(|b| (b.parent, b.role)).collect()
    }

    #[test]
    fn one_bar_per_level_at_every_depth() {
        use BarRole::Plain;
        assert!(bars(1, &[]).is_empty(), "depth 0 draws nothing");
        assert!(bars(10, &[]).is_empty(), "a Group is level 0");
        assert_eq!(roles(&bars(11, &[])), vec![(10, Plain)]);
        assert_eq!(roles(&bars(12, &[])), vec![(10, Plain), (11, Plain)]);
        assert_eq!(
            roles(&bars(103, &[])),
            vec![(100, Plain), (101, Plain), (102, Plain)]
        );
        // Two levels (the deepest a track nests) side by side from the row's left edge, the full row height, in
        // the gutter, a gap apart.
        let deep = bars(12, &[]);
        for (k, bar) in deep.iter().enumerate() {
            assert_eq!(bar.level, k + 1);
            let left = ROW.left() + k as f32 * (INDENT_BAR_WIDTH + INDENT_BAR_GAP);
            assert_eq!(
                bar.rect.x_range(),
                egui::Rangef::new(left, left + INDENT_BAR_WIDTH)
            );
            assert_eq!(bar.rect.y_range(), ROW.y_range());
            assert!(bar.rect.right() <= ROW.left() + HEADER_GUTTER_WIDTH);
        }
    }

    #[test]
    fn a_selected_group_lights_its_level_on_every_descendant() {
        use BarRole::{ParentLit as Lit, Plain};
        assert_eq!(roles(&bars(11, &[10])), vec![(10, Lit)]);
        assert_eq!(roles(&bars(12, &[10])), vec![(10, Lit), (11, Plain)]);
        // Another group's members stay plain.
        assert_eq!(roles(&bars(101, &[10]))[0].1, Plain);
    }

    #[test]
    fn a_selected_instrument_lights_its_linked_tracks_inner_bar() {
        use BarRole::{ParentLit as Lit, Plain};
        assert_eq!(roles(&bars(12, &[11])), vec![(10, Plain), (11, Lit)]);
        // The instrument's own bar is its Group's level: unlit.
        assert_eq!(roles(&bars(11, &[11])), vec![(10, Plain)]);
        // Both selected: both lit.
        assert_eq!(roles(&bars(12, &[10, 11])), vec![(10, Lit), (11, Lit)]);
        // Depth 3: each level lights for its own parent only.
        assert_eq!(
            roles(&bars(103, &[101])),
            vec![(100, Plain), (101, Lit), (102, Plain)]
        );
    }

    #[test]
    fn a_lit_parent_lights_the_bar_for_every_child_of_it() {
        use BarRole::{ParentLit as Lit, Plain};
        // Highlighted and Selected parents alike are "lit" here.
        assert_eq!(roles(&bars(12, &[10])), vec![(10, Lit), (11, Plain)]);
        assert_eq!(roles(&bars(11, &[10])), vec![(10, Lit)]);
    }

    #[test]
    fn nothing_selected_leaves_every_bar_plain() {
        for id in [11, 12, 101, 102, 103] {
            assert!(bars(id, &[]).iter().all(|b| b.role == BarRole::Plain));
        }
    }

    #[test]
    fn too_many_levels_shrink_to_the_gutter_then_clip() {
        let gutter = HEADER_GUTTER_WIDTH;
        let fits =
            |d: usize| d as f32 * INDENT_BAR_WIDTH + (d - 1) as f32 * INDENT_BAR_GAP <= gutter;
        let deep = (1..64).find(|&d| !fits(d)).unwrap();
        let spans = bar_spans(deep, gutter, INDENT_BAR_WIDTH);
        assert_eq!(spans.len(), deep, "shrunk, every level still drawn");
        assert!(
            (spans.last().unwrap().max - gutter).abs() < 1e-3,
            "fills the gutter"
        );
        assert!(spans[0].span() < INDENT_BAR_WIDTH);
        // Far past it: 1 px bars, the deepest levels left out.
        let spans = bar_spans(100, gutter, INDENT_BAR_WIDTH);
        assert!(spans.iter().all(|s| (s.span() - 1.0).abs() < 1e-6));
        assert!(spans.last().unwrap().max <= gutter);
    }

    #[test]
    fn the_extent_is_the_last_bars_right_edge() {
        assert_eq!(indent_extent(0, HEADER_GUTTER_WIDTH, INDENT_BAR_WIDTH), 0.0);
        assert_eq!(
            indent_extent(1, HEADER_GUTTER_WIDTH, INDENT_BAR_WIDTH),
            INDENT_BAR_WIDTH
        );
        assert_eq!(
            indent_extent(2, HEADER_GUTTER_WIDTH, INDENT_BAR_WIDTH),
            2.0 * INDENT_BAR_WIDTH + INDENT_BAR_GAP
        );
    }

    #[test]
    fn a_lit_bar_is_the_parents_selected_row_tint_and_the_plain_bar_darker_than_the_row() {
        let visuals = theme::daw_visuals();
        let plain = bar_fill(
            &visuals,
            BarRole::Plain,
            egui::Color32::RED,
            HeightState::Standard,
        );
        let panel = visuals.panel_fill;
        assert!(plain.r() < panel.r() && plain.g() < panel.g() && plain.b() < panel.b());
        let tint = egui::Color32::from_rgb(70, 40, 40);
        assert_eq!(
            bar_fill(&visuals, BarRole::ParentLit, tint, HeightState::Standard),
            tint
        );
    }

    #[test]
    fn a_collapsed_row_drops_the_plain_bar_and_keeps_the_lit_one() {
        let visuals = theme::daw_visuals();
        let tint = egui::Color32::from_rgb(70, 40, 40);
        for (role, state, want) in [
            (
                BarRole::Plain,
                HeightState::Collapsed,
                egui::Color32::TRANSPARENT,
            ),
            (BarRole::ParentLit, HeightState::Collapsed, tint),
            (
                BarRole::Plain,
                HeightState::Standard,
                plain_bar_fill(&visuals),
            ),
            (
                BarRole::Plain,
                HeightState::Expanded,
                plain_bar_fill(&visuals),
            ),
        ] {
            assert_eq!(
                bar_fill(&visuals, role, tint, state),
                want,
                "{role:?} {state:?}"
            );
        }
    }
}
