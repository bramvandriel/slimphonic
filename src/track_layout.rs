//! Track heights and the one layout pass (plan `20261007-GroupingUngrouping`
//! Step 2, 2.1-2.3): every track's height state, and where each row sits,
//! computed once per frame from the tracks, their hierarchy and the
//! `settings::TrackLayoutConfig`, then read by the Tracks pane and the
//! Mixer alike so their rows can never drift apart. No drawing code works
//! out a row's y itself.
//!
//! Rows stack top to bottom in track order, each followed by the config's
//! spacing; a Hidden row takes no space at all. With every track at
//! Standard this is exactly the old fixed pitch, `i * (38 + 1.5)`.

use crate::settings::TrackLayoutConfig;
use crate::track_hierarchy::{self, HierarchyNode};
use eframe::egui;

/// How tall a track is drawn (plan 2.1).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) enum HeightState {
    /// Not drawn and taking no space. Part of the model; nothing sets it
    /// yet.
    Hidden,
    /// A thin line in the track's colour, its clips brighter marks on it.
    Collapsed,
    /// Everything visible, as tracks have always looked.
    Standard,
    /// Taller than Standard by the track's expanded multiple.
    Expanded,
}

/// A track's own height choice, as the user left it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct TrackHeight {
    pub(crate) state: HeightState,
    /// Expanded's height as a multiple of Standard; `None` follows the
    /// config's default (no per-track setting exists yet).
    pub(crate) expanded_multiple: Option<f32>,
}

impl TrackHeight {
    pub(crate) const STANDARD: Self = Self {
        state: HeightState::Standard,
        expanded_multiple: None,
    };
}

impl Default for TrackHeight {
    fn default() -> Self {
        Self::STANDARD
    }
}

/// What the layout needs to know about one track beyond its hierarchy.
pub(crate) trait LayoutNode: HierarchyNode {
    fn height(&self) -> TrackHeight;
    /// Whether this track, a Group, is folded: its descendants collapse.
    fn folded(&self) -> bool;
}

impl LayoutNode for crate::Track {
    fn height(&self) -> TrackHeight {
        self.height
    }
    fn folded(&self) -> bool {
        self.folded
    }
}

/// One row's place in the stack, as offsets from the top of the rows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct RowLayout {
    pub(crate) id: u64,
    /// The state the row is drawn in (`effective_state`), which can
    /// differ from the track's own: folded away, or following its parent.
    pub(crate) state: HeightState,
    pub(crate) y: f32,
    pub(crate) height: f32,
    /// The rows a press selects this track over: the drawn row, or for a
    /// Collapsed line a band at least the config's click height, centred
    /// on it (plan 2.5).
    pub(crate) click: egui::Rangef,
}

impl RowLayout {
    /// Whether the row is drawn at all.
    pub(crate) fn visible(&self) -> bool {
        self.state != HeightState::Hidden
    }

    /// The row on screen, for rows whose top-left is `origin`.
    pub(crate) fn rect(&self, origin: egui::Pos2, width: f32) -> egui::Rect {
        egui::Rect::from_min_size(
            origin + egui::vec2(0.0, self.y),
            egui::vec2(width, self.height),
        )
    }

    /// The row's click target on screen.
    pub(crate) fn click_rect(&self, origin: egui::Pos2, width: f32) -> egui::Rect {
        egui::Rect::from_x_y_ranges(
            egui::Rangef::new(origin.x, origin.x + width),
            egui::Rangef::new(origin.y + self.click.min, origin.y + self.click.max),
        )
    }
}

/// Every track's row, in track order, and the stack's total height.
#[derive(Clone, Default, Debug, PartialEq)]
pub(crate) struct TrackLayout {
    rows: Vec<RowLayout>,
    content_height: f32,
}

impl TrackLayout {
    /// One per track, in track order (Hidden ones included).
    #[cfg(test)]
    pub(crate) fn rows(&self) -> &[RowLayout] {
        &self.rows
    }

    pub(crate) fn row(&self, index: usize) -> Option<&RowLayout> {
        self.rows.get(index)
    }

    /// The stack's height: every visible row plus the spacing after it,
    /// so whatever follows the rows starts here.
    pub(crate) fn content_height(&self) -> f32 {
        self.content_height
    }

    /// Whether this layout was computed for exactly these tracks, in this
    /// order: a pane drawn after the track list changed mid-frame
    /// recomputes rather than drawing rows at another track's place.
    pub(crate) fn matches<T: HierarchyNode>(&self, nodes: &[T]) -> bool {
        self.rows.len() == nodes.len()
            && self
                .rows
                .iter()
                .zip(nodes)
                .all(|(row, node)| row.id == node.node_id())
    }
}

/// The state `nodes[index]` is drawn in: its own, or its parent's when it
/// is a Linked Automation Track (plan 2.5: it follows its parent);
/// Collapsed when a folded Group holds it (unless Hidden); and never a
/// state its kind can't take (`TrackKind::clamp_height`).
pub(crate) fn effective_state<T: LayoutNode>(nodes: &[T], index: usize) -> HeightState {
    let node = &nodes[index];
    // Follow `linked_to` to the track whose state counts; bounded, so a
    // hand-built loop can't spin.
    let mut source = node;
    for _ in 0..nodes.len() {
        match source
            .linked_to()
            .and_then(|p| nodes.iter().find(|n| n.node_id() == p))
        {
            Some(parent) if parent.node_id() != source.node_id() => source = parent,
            _ => break,
        }
    }
    let mut state = source.height().state;
    let folded_away = track_hierarchy::ancestors(nodes, node.node_id())
        .iter()
        .any(|&a| nodes.iter().any(|n| n.node_id() == a && n.folded()));
    if folded_away && state != HeightState::Hidden {
        state = HeightState::Collapsed;
    }
    node.node_kind().clamp_height(state)
}

/// A row's drawn height in `state`; `expanded_multiple` is the track's
/// own, clamped to the config's range.
pub(crate) fn height_px(
    state: HeightState,
    expanded_multiple: Option<f32>,
    config: &TrackLayoutConfig,
) -> f32 {
    match state {
        HeightState::Hidden => 0.0,
        HeightState::Collapsed => config.collapsed_height,
        HeightState::Standard => config.standard_height,
        HeightState::Expanded => {
            config.standard_height * config.expanded_multiple_or_default(expanded_multiple)
        }
    }
}

/// The one layout pass: every track's row, stacked in track order.
pub(crate) fn compute<T: LayoutNode>(nodes: &[T], config: &TrackLayoutConfig) -> TrackLayout {
    let mut y = 0.0_f32;
    let rows = (0..nodes.len())
        .map(|index| {
            let node = &nodes[index];
            let state = effective_state(nodes, index);
            let height = height_px(state, node.height().expanded_multiple, config);
            let click = if state == HeightState::Collapsed {
                let band = height.max(config.collapsed_click_height);
                let centre = y + height / 2.0;
                egui::Rangef::new(centre - band / 2.0, centre + band / 2.0)
            } else {
                egui::Rangef::new(y, y + height)
            };
            let row = RowLayout {
                id: node.node_id(),
                state,
                y,
                height,
                click,
            };
            if state != HeightState::Hidden {
                y += height + config.track_spacing;
            }
            row
        })
        .collect();
    TrackLayout {
        rows,
        content_height: y,
    }
}

/// Puts a loaded project's height choices right (a hand-edited file),
/// once its hierarchy is settled: `folded` on anything but a Group is
/// dropped, and so is a height to return to on a track no folded Group
/// holds; a state the track's kind can't take becomes Standard; an
/// expanded multiple outside the config's range is clamped. Returns one
/// line per fix, for the load's warnings.
pub(crate) fn repair_heights(
    tracks: &mut [crate::Track],
    config: &TrackLayoutConfig,
) -> Vec<String> {
    let mut report = Vec::new();
    for track in tracks.iter_mut() {
        if track.folded && track.kind != crate::TrackKind::Group {
            track.folded = false;
            report.push(format!(
                "track \"{}\" was folded, but only a Group folds; unfolded",
                track.name
            ));
        }
    }
    let held: Vec<bool> = tracks
        .iter()
        .map(|t| {
            track_hierarchy::ancestors(tracks, t.id)
                .iter()
                .any(|&a| tracks.iter().any(|g| g.id == a && g.folded))
        })
        .collect();
    for (track, held) in tracks.iter_mut().zip(held) {
        if track.height_before_fold.is_some() && !held {
            track.height_before_fold = None;
            report.push(format!(
                "track \"{}\" had a height to return to on unfold, but no folded Group holds it; dropped",
                track.name
            ));
        }
        let (kind, name) = (track.kind, track.name.clone());
        let mut fix = |height: &mut TrackHeight, what: &str| {
            if !kind.allows_height(height.state) {
                report.push(format!(
                    "track \"{name}\"{what} can't be {:?}; Standard instead",
                    height.state
                ));
                height.state = kind.clamp_height(height.state);
            }
            if let Some(multiple) = height.expanded_multiple {
                let fixed = config.expanded_multiple_or_default(Some(multiple));
                if fixed != multiple {
                    report.push(format!(
                        "track \"{name}\"{what}: expanded multiple {multiple} is outside {}..={}; using {fixed}",
                        config.expanded_multiple_min, config.expanded_multiple_max
                    ));
                    height.expanded_multiple = Some(fixed);
                }
            }
        };
        fix(&mut track.height, "");
        if let Some(before) = track.height_before_fold.as_mut() {
            fix(before, " (its height before folding)");
        }
    }
    report
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::parameters::ParameterId;
    use crate::TrackKind;
    use HeightState::*;

    /// A hand-built track for the layout.
    #[derive(Clone, Debug)]
    pub(crate) struct Row {
        id: u64,
        kind: TrackKind,
        parent: Option<u64>,
        linked: Option<u64>,
        height: TrackHeight,
        folded: bool,
    }

    impl HierarchyNode for Row {
        fn node_id(&self) -> u64 {
            self.id
        }
        fn node_kind(&self) -> TrackKind {
            self.kind
        }
        fn parent_id(&self) -> Option<u64> {
            self.parent
        }
        fn linked_to(&self) -> Option<u64> {
            self.linked
        }
        fn targets(&self) -> Vec<ParameterId> {
            Vec::new()
        }
    }

    impl LayoutNode for Row {
        fn height(&self) -> TrackHeight {
            self.height
        }
        fn folded(&self) -> bool {
            self.folded
        }
    }

    fn row(id: u64, kind: TrackKind, parent: Option<u64>) -> Row {
        Row {
            id,
            kind,
            parent,
            linked: None,
            height: TrackHeight::STANDARD,
            folded: false,
        }
    }

    /// Group 10 holding Instrument 11 (with Linked Automation 12) and
    /// Samples 13; then top-level Instrument 20 and Bus 30.
    fn six() -> Vec<Row> {
        vec![
            row(10, TrackKind::Group, None),
            row(11, TrackKind::Instrument, Some(10)),
            Row {
                linked: Some(11),
                ..row(12, TrackKind::Automation, Some(11))
            },
            row(13, TrackKind::Sample, Some(10)),
            row(20, TrackKind::Instrument, None),
            row(30, TrackKind::Bus, None),
        ]
    }

    fn set(rows: &mut [Row], id: u64, state: HeightState) {
        rows.iter_mut().find(|r| r.id == id).unwrap().height.state = state;
    }

    fn config() -> TrackLayoutConfig {
        TrackLayoutConfig::DEFAULT
    }

    fn states(layout: &TrackLayout) -> Vec<HeightState> {
        layout.rows().iter().map(|r| r.state).collect()
    }

    /// Each row starts where the previous visible one ended plus the gap.
    fn assert_stacked(layout: &TrackLayout) {
        let gap = config().track_spacing;
        let mut y = 0.0;
        for row in layout.rows() {
            assert_eq!(row.y, y, "row {} starts after the rows above it", row.id);
            if row.visible() {
                y += row.height + gap;
            } else {
                assert_eq!(row.height, 0.0);
            }
        }
        assert_eq!(layout.content_height(), y);
    }

    #[test]
    fn all_standard_is_the_old_fixed_pitch_exactly() {
        let layout = compute(&six(), &config());
        assert_eq!(config().standard_height, 38.0);
        assert_eq!(config().track_spacing, 1.5);
        for (i, row) in layout.rows().iter().enumerate() {
            assert_eq!(row.y, i as f32 * (38.0 + 1.5));
            assert_eq!(row.height, 38.0);
            assert_eq!(row.click, egui::Rangef::new(row.y, row.y + 38.0));
            assert_eq!(row.state, Standard);
        }
        assert_eq!(layout.content_height(), 6.0 * (38.0 + 1.5));
        assert!(layout.matches(&six()));
    }

    #[test]
    fn offsets_are_cumulative_over_every_state_mix() {
        let all = [Hidden, Collapsed, Standard, Expanded];
        // Every state on every non-linked track, two at a time.
        let ids = [10, 11, 13, 20, 30];
        for &a in &ids {
            for &b in &ids {
                for &sa in &all {
                    for &sb in &all {
                        let mut rows = six();
                        set(&mut rows, a, sa);
                        set(&mut rows, b, sb);
                        assert_stacked(&compute(&rows, &config()));
                    }
                }
            }
        }
        let mut rows = six();
        set(&mut rows, 11, Expanded);
        set(&mut rows, 13, Collapsed);
        set(&mut rows, 30, Hidden);
        let layout = compute(&rows, &config());
        let heights: Vec<f32> = layout.rows().iter().map(|r| r.height).collect();
        // The linked track follows its parent but can't expand.
        assert_eq!(heights, vec![38.0, 76.0, 38.0, 2.0, 38.0, 0.0]);
        assert_eq!(
            states(&layout),
            vec![Standard, Expanded, Standard, Collapsed, Standard, Hidden]
        );
        assert_stacked(&layout);
    }

    #[test]
    fn hidden_rows_take_no_space() {
        let mut rows = six();
        set(&mut rows, 20, Hidden);
        let layout = compute(&rows, &config());
        let hidden = layout.rows()[4];
        assert!(!hidden.visible());
        assert_eq!(hidden.height, 0.0);
        assert_eq!(
            layout.rows()[5].y,
            hidden.y,
            "the next row moves up into its place"
        );
        assert_eq!(layout.content_height(), 5.0 * 39.5);
    }

    #[test]
    fn a_folded_group_collapses_its_descendants_but_keeps_its_own_height() {
        let mut rows = six();
        rows[0].folded = true;
        set(&mut rows, 13, Expanded);
        let layout = compute(&rows, &config());
        assert_eq!(
            states(&layout),
            vec![Standard, Collapsed, Collapsed, Collapsed, Standard, Standard]
        );
        assert_stacked(&layout);
        // Folding never shows a Hidden child.
        set(&mut rows, 13, Hidden);
        assert_eq!(compute(&rows, &config()).rows()[3].state, Hidden);
        // Folding the Group doesn't touch tracks outside it, and the
        // Group's own state still counts for itself.
        set(&mut rows, 10, Expanded);
        let layout = compute(&rows, &config());
        assert_eq!(layout.rows()[0].height, 76.0);
        assert_eq!(layout.rows()[4].state, Standard);
    }

    #[test]
    fn a_linked_automation_track_follows_its_parent_never_its_own_state() {
        let mut rows = six();
        set(&mut rows, 12, Collapsed);
        assert_eq!(
            effective_state(&rows, 2),
            Standard,
            "its own state is ignored"
        );
        set(&mut rows, 11, Collapsed);
        assert_eq!(effective_state(&rows, 2), Collapsed);
        set(&mut rows, 11, Hidden);
        assert_eq!(effective_state(&rows, 2), Hidden);
        // An Automation track never expands: Standard instead.
        set(&mut rows, 11, Expanded);
        assert_eq!(effective_state(&rows, 2), Standard);
        // A free Automation track's own Expanded is clamped too.
        let free = vec![Row {
            height: TrackHeight {
                state: Expanded,
                expanded_multiple: Some(3.0),
            },
            ..row(1, TrackKind::Automation, None)
        }];
        assert_eq!(compute(&free, &config()).rows()[0].height, 38.0);
    }

    #[test]
    fn a_collapsed_rows_click_target_is_taller_than_its_line_and_centred_on_it() {
        let mut rows = six();
        set(&mut rows, 20, Collapsed);
        let layout = compute(&rows, &config());
        let line = layout.rows()[4];
        assert_eq!(line.height, config().collapsed_height);
        assert!(line.click.span() > line.height);
        assert_eq!(line.click.span(), config().collapsed_click_height);
        let centre = line.y + line.height / 2.0;
        assert!((line.click.center() - centre).abs() < 1e-4);
        let origin = egui::pos2(5.0, 100.0);
        let drawn = line.rect(origin, 300.0);
        let click = line.click_rect(origin, 300.0);
        assert!(click.contains_rect(drawn) && click.height() > drawn.height());
    }

    #[test]
    fn the_expanded_multiple_defaults_and_clamps_to_the_configs_range() {
        let c = config();
        assert_eq!(height_px(Expanded, None, &c), 2.0 * 38.0);
        assert_eq!(height_px(Expanded, Some(3.0), &c), 3.0 * 38.0);
        assert_eq!(height_px(Expanded, Some(9.0), &c), 4.0 * 38.0);
        assert_eq!(height_px(Expanded, Some(0.2), &c), 38.0);
        assert_eq!(height_px(Expanded, Some(f32::NAN), &c), 2.0 * 38.0);
    }

    #[test]
    fn a_layout_for_other_tracks_does_not_match() {
        let layout = compute(&six(), &config());
        let mut moved = six();
        moved.swap(4, 5);
        assert!(!layout.matches(&moved));
        assert!(!layout.matches(&six()[..5]));
    }
}
