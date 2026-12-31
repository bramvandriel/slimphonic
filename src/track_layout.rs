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
//!
//! Every row belongs to a [`Segment`] by its kind and stacks from the top of that segment:
//! the song's rows scroll, a Reference track's rows are pinned below them (Tracks) or above
//! Master (Mixer). A reference may sit anywhere in the track list; where it is drawn follows
//! its kind.

use crate::settings::TrackLayoutConfig;
use crate::track_hierarchy::{self, HierarchyNode};
use crate::ui::widgets::NOTE_STRIP_HEIGHT;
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

/// Which stack a row belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Segment {
    /// The song's tracks, in the scrolling list.
    Main,
    /// Reference tracks (`TrackKind::is_outside_mix`), in the pinned strip.
    Reference,
}

/// What the layout needs to know about one track beyond its hierarchy.
pub(crate) trait LayoutNode: HierarchyNode {
    /// Whether this track is drawn in the pinned reference strip.
    fn outside_mix(&self) -> bool {
        self.node_kind().is_outside_mix()
    }
    fn height(&self) -> TrackHeight;
    /// Whether this track is folded: its descendants (a Group's members, a
    /// track's Linked Automation Tracks) collapse.
    fn folded(&self) -> bool;
    /// The height a folded track's descendant goes back to on unfold.
    fn height_before_fold(&self) -> Option<TrackHeight>;
    /// The track's layer rows (how many) and whether they are unfolded: none for most tracks.
    fn layers(&self) -> (usize, bool) {
        (0, false)
    }
    /// The layers' height while it eases, instead of the one the rows need.
    fn layers_shown(&self) -> Option<f32> {
        None
    }
}

impl LayoutNode for crate::Track {
    fn layers_shown(&self) -> Option<f32> {
        self.view.layers_shown
    }
    fn layers(&self) -> (usize, bool) {
        let rows = self.view.layer_rows.iter().map(|&(_, row)| row + 1).max();
        // Folded, only a track that shows its thin lines has anything under the lane.
        let shown = self.view.layers_open || self.view.layer_lines;
        (rows.filter(|_| shown).unwrap_or(0), self.view.layers_open)
    }
    fn height(&self) -> TrackHeight {
        self.height
    }
    fn folded(&self) -> bool {
        self.folded
    }
    fn height_before_fold(&self) -> Option<TrackHeight> {
        self.height_before_fold
    }
}

/// One row's place in the stack, as offsets from the top of the rows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct RowLayout {
    pub(crate) id: u64,
    /// The stack the row sits in; `y` counts from the top of that stack.
    pub(crate) segment: Segment,
    /// The state the row is drawn in (`effective_state`), which can
    /// differ from the track's own: folded away, or following its parent.
    pub(crate) state: HeightState,
    pub(crate) y: f32,
    /// The whole row, the layers' rows under the lane included.
    pub(crate) height: f32,
    /// The part of `height` under the lane that its layer rows take.
    pub(crate) layers_height: f32,
    /// The part of `height` between the lane's clips and its layer rows that the names of the
    /// clips' notes and chords take: 0 on a row that shows none.
    pub(crate) strip_height: f32,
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
    reference_height: f32,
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

    /// The main stack's height: every visible row plus the spacing after it,
    /// so whatever follows the rows (the add row, the drop zones) starts here.
    pub(crate) fn content_height(&self) -> f32 {
        self.content_height
    }

    /// The pinned reference strip's height, built like [`Self::content_height`]; 0 with no
    /// reference, and then no strip is drawn.
    pub(crate) fn reference_height(&self) -> f32 {
        self.reference_height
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

/// The track whose height choice `nodes[index]` is drawn with: itself,
/// or for a Linked Automation Track the parent it is linked to (plan 2.5:
/// it follows its parent in every state, at the same multiple).
fn height_source<T: LayoutNode>(nodes: &[T], index: usize) -> usize {
    // Follow `linked_to`; bounded, so a hand-built loop can't spin.
    let mut source = index;
    for _ in 0..nodes.len() {
        let here = &nodes[source];
        match here
            .linked_to()
            .and_then(|p| nodes.iter().position(|n| n.node_id() == p))
        {
            Some(parent) if parent != source => source = parent,
            _ => break,
        }
    }
    source
}

/// The id whose own height a change to `id` sets: `id` itself, or the
/// parent a Linked Automation Track follows.
fn height_owner<T: LayoutNode>(nodes: &[T], id: u64) -> Option<u64> {
    let index = nodes.iter().position(|n| n.node_id() == id)?;
    Some(nodes[height_source(nodes, index)].node_id())
}

/// Whether a folded track holds `id` (a folded Group, or the folded track
/// a Linked Automation Track belongs to), which then draws Collapsed
/// whatever its own state.
fn folded_away<T: LayoutNode>(nodes: &[T], id: u64) -> bool {
    track_hierarchy::ancestors(nodes, id)
        .iter()
        .any(|&a| nodes.iter().any(|n| n.node_id() == a && n.folded()))
}

/// The state `nodes[index]` is drawn in: its own, or its parent's when it
/// is a Linked Automation Track (plan 2.5: it follows its parent); and
/// Collapsed when a folded track holds it (unless Hidden). Every kind
/// takes every state.
pub(crate) fn effective_state<T: LayoutNode>(nodes: &[T], index: usize) -> HeightState {
    let state = nodes[height_source(nodes, index)].height().state;
    if state != HeightState::Hidden && folded_away(nodes, nodes[index].node_id()) {
        HeightState::Collapsed
    } else {
        state
    }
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

/// The height of the pinned header above the scrolling list: the ruler and, while it shows,
/// the sections row under it with its `spacing`. The Tracks pane stacks them, the Mixer's
/// stand-in band takes this one height, so their lists start at the same y.
pub(crate) fn timeline_header_height(sections_row_height: Option<f32>, spacing: f32) -> f32 {
    crate::RULER_HEIGHT + sections_row_height.map_or(0.0, |h| spacing + h)
}

/// Whether a clip in a row `height` tall draws its content (notes, a
/// waveform, an automation curve) or only its coloured bar (plan 2.3):
/// from the config's threshold, Standard by default, up.
pub(crate) fn shows_clip_content(height: f32, config: &TrackLayoutConfig) -> bool {
    height >= config.clip_content_min_height
}

/// The one layout pass: every track's row, stacked in track order.
pub(crate) fn compute<T: LayoutNode>(nodes: &[T], config: &TrackLayoutConfig) -> TrackLayout {
    let mut main_y = 0.0_f32;
    let mut reference_y = 0.0_f32;
    let mut rows: Vec<RowLayout> = (0..nodes.len())
        .map(|index| {
            let node = &nodes[index];
            let segment = if node.outside_mix() {
                Segment::Reference
            } else {
                Segment::Main
            };
            let y = match segment {
                Segment::Main => &mut main_y,
                Segment::Reference => &mut reference_y,
            };
            let state = effective_state(nodes, index);
            let multiple = nodes[height_source(nodes, index)]
                .height()
                .expanded_multiple;
            // A thin line per layer row when folded, a standard row when unfolded.
            let (rows, open) = node.layers();
            let each = [config.collapsed_height, config.standard_height][usize::from(open)];
            let shown = matches!(state, HeightState::Standard | HeightState::Expanded);
            let layers_height = if shown {
                let target = rows as f32 * (each + config.track_spacing);
                node.layers_shown().unwrap_or(target)
            } else {
                0.0
            };
            // By the row alone, never by what was found in its clips: the height must not jump
            // when an analysis lands. Above unfolded layers the lane holds no clip to name.
            let named = state == HeightState::Expanded
                && node.node_kind().supports_sample_clips()
                && !(open && rows > 0);
            let strip_height = if named { NOTE_STRIP_HEIGHT } else { 0.0 };
            let height = height_px(state, multiple, config) + strip_height + layers_height;
            let click = if state == HeightState::Collapsed {
                let band = height.max(config.collapsed_click_height);
                let centre = *y + height / 2.0;
                egui::Rangef::new(centre - band / 2.0, centre + band / 2.0)
            } else {
                egui::Rangef::new(*y, *y + height)
            };
            let row = RowLayout {
                id: node.node_id(),
                segment,
                state,
                y: *y,
                height,
                layers_height,
                strip_height,
                click,
            };
            if state != HeightState::Hidden {
                *y += height + config.track_spacing;
            }
            row
        })
        .collect();
    clip_collapsed_bands(&mut rows);
    TrackLayout {
        rows,
        content_height: main_y,
        reference_height: reference_y,
    }
}

/// A Collapsed line's click band is taller than the line, so two lines
/// close together would both claim the space between them. Each band stops
/// at the midpoint to a Collapsed neighbouring row, so the bands partition
/// the space (and still contain their own line). Against a taller row the
/// band deliberately wins its edge.
fn clip_collapsed_bands(rows: &mut [RowLayout]) {
    for segment in [Segment::Main, Segment::Reference] {
        clip_collapsed_bands_in(rows, segment);
    }
}

/// [`clip_collapsed_bands`] for one stack: rows of two stacks are never neighbours.
fn clip_collapsed_bands_in(rows: &mut [RowLayout], segment: Segment) {
    let visible: Vec<usize> = (0..rows.len())
        .filter(|&i| rows[i].visible() && rows[i].segment == segment)
        .collect();
    for (at, &i) in visible.iter().enumerate() {
        if rows[i].state != HeightState::Collapsed {
            continue;
        }
        let mut band = rows[i].click;
        if at > 0 {
            let above = &rows[visible[at - 1]];
            if above.state == HeightState::Collapsed {
                band.min = band.min.max((above.y + above.height + rows[i].y) / 2.0);
            }
        }
        if let Some(&next) = visible.get(at + 1) {
            if rows[next].state == HeightState::Collapsed {
                let mid = (rows[i].y + rows[i].height + rows[next].y) / 2.0;
                band.max = band.max.min(mid);
            }
        }
        rows[i].click = band;
    }
}

/// Which way a height button moves a track (plan 2.5).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) enum HeightStep {
    /// Minus: Expanded to Standard, Standard to Collapsed.
    Smaller,
    /// Plus: Collapsed to Standard, Standard to Expanded.
    Larger,
}

impl HeightState {
    /// One step from this state, if there is one: Hidden is never stepped
    /// into or out of.
    pub(crate) fn stepped(self, step: HeightStep) -> Option<HeightState> {
        use HeightState::*;
        match (self, step) {
            (Collapsed, HeightStep::Larger) | (Expanded, HeightStep::Smaller) => Some(Standard),
            (Standard, HeightStep::Smaller) => Some(Collapsed),
            (Standard, HeightStep::Larger) => Some(Expanded),
            _ => None,
        }
    }

    /// The +/- buttons a selected row in this state shows:
    /// minus and plus at Standard, minus only at Expanded, none on a
    /// Collapsed line (a second click expands it) or a Hidden row.
    pub(crate) fn height_buttons(self) -> &'static [HeightStep] {
        match self {
            HeightState::Standard => &[HeightStep::Smaller, HeightStep::Larger],
            HeightState::Expanded => &[HeightStep::Smaller],
            HeightState::Collapsed | HeightState::Hidden => &[],
        }
    }
}

/// What pressing `step` on track `pressed` does (plan 2.5, "+/- with mixed
/// heights"): every track in `selected` (or `pressed` alone when it isn't
/// selected) takes the state one step from the *pressed* track's drawn
/// state. A selected track implies everything below it (a Group its
/// members), and a Linked Automation Track's change goes to the parent it
/// follows, so the two never diverge. A track a folded Group holds, or a
/// Hidden one, is skipped: its drawn state isn't its own to change. Returns
/// `(track id, new state)` for each track whose own state changes, top to
/// bottom; empty when the step goes nowhere.
pub(crate) fn height_press<T: LayoutNode>(
    nodes: &[T],
    selected: &[u64],
    pressed: u64,
    step: HeightStep,
) -> Vec<(u64, HeightState)> {
    let Some(index) = nodes.iter().position(|n| n.node_id() == pressed) else {
        return Vec::new();
    };
    let Some(target) = effective_state(nodes, index).stepped(step) else {
        return Vec::new();
    };
    let roots: &[u64] = if selected.contains(&pressed) {
        selected
    } else {
        std::slice::from_ref(&pressed)
    };
    let mut owners: Vec<u64> = Vec::new();
    // A folded-away track is skipped before it names its owner: a Linked
    // Automation Track folded under its parent must not step the parent.
    for id in track_hierarchy::close_over_subtrees(nodes, roots) {
        if folded_away(nodes, id) {
            continue;
        }
        if let Some(owner) = height_owner(nodes, id) {
            if !owners.contains(&owner) {
                owners.push(owner);
            }
        }
    }
    nodes
        .iter()
        .filter(|n| owners.contains(&n.node_id()))
        .filter(|n| n.height().state != HeightState::Hidden && !folded_away(nodes, n.node_id()))
        .filter(|n| n.height().state != target)
        .map(|n| (n.node_id(), target))
        .collect()
}

/// One track's height after folding or unfolding: its own height and the
/// one it returns to on unfold.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct FoldChange {
    pub(crate) id: u64,
    pub(crate) height: TrackHeight,
    pub(crate) height_before_fold: Option<TrackHeight>,
}

/// What brings every track's own height in line with the folds (plan 2.1,
/// default 7), after a Group folds or unfolds or tracks move in or out of
/// one: a track a folded track (a Group, or a Linked Automation Track's
/// parent) newly holds stores its height and goes Collapsed; one no
/// folded track holds any more takes its stored height
/// back. A track already holding a stored height keeps it, so folding an
/// outer Group over a folded inner one, then unfolding the outer, leaves
/// the inner one's members as they were. A Hidden track is left alone
/// (folding never uses Hidden). Top to bottom.
pub(crate) fn fold_changes<T: LayoutNode>(nodes: &[T]) -> Vec<FoldChange> {
    nodes
        .iter()
        .filter_map(|n| {
            let (id, height) = (n.node_id(), n.height());
            match (folded_away(nodes, id), n.height_before_fold()) {
                (true, None) if height.state != HeightState::Hidden => Some(FoldChange {
                    id,
                    height: TrackHeight {
                        state: HeightState::Collapsed,
                        ..height
                    },
                    height_before_fold: Some(height),
                }),
                (false, Some(before)) => Some(FoldChange {
                    id,
                    height: before,
                    height_before_fold: None,
                }),
                _ => None,
            }
        })
        .collect()
}

/// How many of track `id`'s tracks its fold hides away: every descendant
/// (a Group's members, a track's Linked Automation Tracks) that isn't
/// Hidden. The count a folded header shows, and whether its fold control does anything at all.
pub(crate) fn fold_member_count<T: LayoutNode>(nodes: &[T], id: u64) -> usize {
    track_hierarchy::subtree(nodes, id)
        .into_iter()
        .filter(|&d| d != id)
        .filter(|&d| {
            nodes
                .iter()
                .position(|n| n.node_id() == d)
                .is_some_and(|i| effective_state(nodes, i) != HeightState::Hidden)
        })
        .count()
}

/// Whether Ctrl+0 (plan 2.5) changes anything: some track is folded or
/// some row is drawn other than Standard.
pub(crate) fn differs_from_all_standard<T: LayoutNode>(nodes: &[T]) -> bool {
    nodes.iter().any(|n| n.folded())
        || (0..nodes.len()).any(|i| effective_state(nodes, i) != HeightState::Standard)
}

/// Puts a loaded project's height choices right (a hand-edited file),
/// once its hierarchy is settled: `folded` on a track holding no tracks is
/// dropped, and so is a height to return to on a track no folded track
/// holds; an expanded multiple outside the config's range is clamped.
/// Every kind takes every state, so no state itself is wrong. Returns one
/// line per fix, for the load's warnings.
pub(crate) fn repair_heights(
    tracks: &mut [crate::Track],
    config: &TrackLayoutConfig,
) -> Vec<String> {
    let mut report = Vec::new();
    let empty: Vec<bool> = tracks
        .iter()
        .map(|t| fold_member_count(tracks, t.id) == 0)
        .collect();
    for (track, empty) in tracks.iter_mut().zip(empty) {
        if track.folded && empty {
            track.folded = false;
            report.push(format!(
                "track \"{}\" was folded, but holds no tracks to fold; unfolded",
                track.name
            ));
        }
    }
    let held: Vec<bool> = tracks.iter().map(|t| folded_away(tracks, t.id)).collect();
    for (track, held) in tracks.iter_mut().zip(held) {
        if track.height_before_fold.is_some() && !held {
            track.height_before_fold = None;
            report.push(format!(
                "track \"{}\" had a height to return to on unfold, but no folded track holds it; dropped",
                track.name
            ));
        }
        let name = track.name.clone();
        let mut fix = |height: &mut TrackHeight, what: &str| {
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
        before_fold: Option<TrackHeight>,
        layers: (usize, bool),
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
        fn height_before_fold(&self) -> Option<TrackHeight> {
            self.before_fold
        }
        fn layers(&self) -> (usize, bool) {
            self.layers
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
            before_fold: None,
            layers: (0, false),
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
        // The linked track follows its parent, Expanded included.
        assert_eq!(heights, vec![38.0, 76.0, 76.0, 3.0, 38.0, 0.0]);
        assert_eq!(
            states(&layout),
            vec![Standard, Expanded, Expanded, Collapsed, Standard, Hidden]
        );
        assert_stacked(&layout);
    }

    #[test]
    fn only_an_expanded_row_that_shows_sample_clips_grows_by_the_note_strip() {
        use TrackKind::*;
        for kind in [
            Instrument, Bus, Sample, Recording, Automation, Group, Midi, Reference,
        ] {
            for state in [Hidden, Collapsed, Standard, Expanded] {
                for layers in [(0, false), (0, true), (2, false), (2, true)] {
                    let mut track = Row {
                        layers,
                        ..row(1, kind, None)
                    };
                    track.height.state = state;
                    let layout = compute(&[track], &config());
                    let got = layout.rows()[0];
                    let grows = state == Expanded
                        && matches!(kind, Sample | Recording | Reference)
                        && layers != (2, true);
                    let strip = if grows { NOTE_STRIP_HEIGHT } else { 0.0 };
                    let case = format!("{kind:?} {state:?} {layers:?}");
                    assert_eq!(got.strip_height, strip, "{case}");
                    let without = height_px(state, None, &config()) + got.layers_height;
                    assert_eq!(got.height, without + strip, "{case}");
                }
            }
        }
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
        // Expanded too, at the parent's own multiple.
        rows[1].height = TrackHeight {
            state: Expanded,
            expanded_multiple: Some(3.0),
        };
        assert_eq!(effective_state(&rows, 2), Expanded);
        assert_eq!(compute(&rows, &config()).rows()[2].height, 3.0 * 38.0);
        // A free Automation track takes every state, Expanded included.
        let free = vec![Row {
            height: TrackHeight {
                state: Expanded,
                expanded_multiple: Some(3.0),
            },
            ..row(1, TrackKind::Automation, None)
        }];
        assert_eq!(compute(&free, &config()).rows()[0].height, 3.0 * 38.0);
    }

    #[test]
    fn a_collapsed_row_is_three_pixels_high() {
        let mut rows = six();
        set(&mut rows, 20, Collapsed);
        let layout = compute(&rows, &config());
        assert_eq!(layout.rows()[4].height, 3.0);
        assert_eq!(config().collapsed_height, 3.0);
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
    fn adjacent_collapsed_bands_do_not_overlap_and_still_hold_their_line() {
        let mut rows = six();
        for id in [10, 11, 12, 13] {
            set(&mut rows, id, Collapsed);
        }
        let layout = compute(&rows, &config());
        let visible: Vec<_> = layout.rows().iter().filter(|r| r.visible()).collect();
        for pair in visible.windows(2) {
            if pair.iter().any(|r| r.state != Collapsed) {
                continue;
            }
            assert!(
                pair[0].click.max <= pair[1].click.min + 1e-4,
                "bands of {} and {} overlap",
                pair[0].id,
                pair[1].id
            );
        }
        for row in &visible {
            assert!(row.click.min <= row.y && row.click.max >= row.y + row.height);
        }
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

    fn press(
        rows: &[Row],
        selected: &[u64],
        pressed: u64,
        step: HeightStep,
    ) -> Vec<(u64, HeightState)> {
        height_press(rows, selected, pressed, step)
    }

    /// Applies a press's changes, as the app does.
    fn apply(rows: &mut [Row], changes: &[(u64, HeightState)]) {
        for &(id, state) in changes {
            set(rows, id, state);
        }
    }

    #[test]
    fn steps_and_buttons_follow_the_three_visible_states() {
        use HeightStep::*;
        assert_eq!(Standard.stepped(Smaller), Some(Collapsed));
        assert_eq!(Standard.stepped(Larger), Some(Expanded));
        assert_eq!(Expanded.stepped(Smaller), Some(Standard));
        assert_eq!(Expanded.stepped(Larger), None);
        assert_eq!(Collapsed.stepped(Larger), Some(Standard));
        assert_eq!(Collapsed.stepped(Smaller), None);
        assert_eq!(Hidden.stepped(Larger), None);
        assert_eq!(Standard.height_buttons(), &[Smaller, Larger]);
        assert_eq!(Expanded.height_buttons(), &[Smaller]);
        assert!(Collapsed.height_buttons().is_empty());
        assert!(Hidden.height_buttons().is_empty());
    }

    #[test]
    fn a_single_track_steps_from_its_own_state() {
        let mut rows = six();
        assert_eq!(
            press(&rows, &[20], 20, HeightStep::Smaller),
            vec![(20, Collapsed)]
        );
        assert_eq!(
            press(&rows, &[20], 20, HeightStep::Larger),
            vec![(20, Expanded)]
        );
        set(&mut rows, 20, Expanded);
        assert_eq!(
            press(&rows, &[20], 20, HeightStep::Smaller),
            vec![(20, Standard)]
        );
        assert!(
            press(&rows, &[20], 20, HeightStep::Larger).is_empty(),
            "nothing above Expanded"
        );
        // An unselected track's press is its own.
        assert_eq!(
            press(&rows, &[30], 20, HeightStep::Smaller),
            vec![(20, Standard)]
        );
    }

    #[test]
    fn a_mixed_selection_jumps_to_the_pressed_tracks_target() {
        let mut rows = six();
        set(&mut rows, 20, Expanded);
        set(&mut rows, 13, Collapsed);
        // 30 Standard, 20 Expanded, 13 Collapsed: minus on 30 collapses
        // all three (13 already is).
        let all = [13, 20, 30];
        assert_eq!(
            press(&rows, &all, 30, HeightStep::Smaller),
            vec![(20, Collapsed), (30, Collapsed)]
        );
        // Plus on the Expanded one goes nowhere, for anyone.
        assert!(press(&rows, &all, 20, HeightStep::Larger).is_empty());
        // Minus on the Expanded one: all to Standard.
        let changes = press(&rows, &all, 20, HeightStep::Smaller);
        assert_eq!(changes, vec![(13, Standard), (20, Standard)]);
        apply(&mut rows, &changes);
        assert!(rows.iter().all(|r| r.height.state == Standard));
        // Plus on a Standard one: all to Expanded, the Collapsed included.
        set(&mut rows, 13, Collapsed);
        assert_eq!(
            press(&rows, &all, 30, HeightStep::Larger),
            vec![(13, Expanded), (20, Expanded), (30, Expanded)]
        );
    }

    #[test]
    fn a_selected_group_takes_its_members_along() {
        let mut rows = six();
        set(&mut rows, 13, Expanded);
        let changes = press(&rows, &[10], 10, HeightStep::Smaller);
        // The Group, its members, and the linked track through its parent.
        assert_eq!(
            changes,
            vec![(10, Collapsed), (11, Collapsed), (13, Collapsed)]
        );
        apply(&mut rows, &changes);
        let layout = compute(&rows, &config());
        assert_eq!(&states(&layout)[..4], &[Collapsed; 4]);
        // A folded Group's members aren't theirs to change.
        let mut folded = six();
        folded[0].folded = true;
        assert_eq!(
            press(&folded, &[10], 10, HeightStep::Larger),
            vec![(10, Expanded)]
        );
    }

    #[test]
    fn a_linked_automation_track_in_the_selection_follows_its_parent() {
        let mut rows = six();
        // The linked track alone: its press moves its parent.
        let changes = press(&rows, &[12], 12, HeightStep::Smaller);
        assert_eq!(changes, vec![(11, Collapsed)]);
        apply(&mut rows, &changes);
        assert_eq!(effective_state(&rows, 1), Collapsed);
        assert_eq!(effective_state(&rows, 2), Collapsed);
        // Pressed on another track, with the linked one selected too.
        let changes = press(&rows, &[12, 20], 20, HeightStep::Larger);
        assert_eq!(changes, vec![(11, Expanded), (20, Expanded)]);
        apply(&mut rows, &changes);
        assert_eq!(effective_state(&rows, 2), effective_state(&rows, 1));
        // Its own state never changes, so it can't diverge later.
        assert_eq!(rows[2].height.state, Standard);
        // Parent and linked both selected: one change, the parent's.
        let changes = press(&rows, &[11, 12], 12, HeightStep::Smaller);
        assert_eq!(changes, vec![(11, Standard)]);
    }

    #[test]
    fn hidden_tracks_are_skipped() {
        let mut rows = six();
        set(&mut rows, 30, Hidden);
        assert_eq!(
            press(&rows, &[20, 30], 20, HeightStep::Smaller),
            vec![(20, Collapsed)]
        );
    }

    #[test]
    fn clip_content_shows_from_the_configs_threshold_up() {
        let mut c = config();
        assert!(shows_clip_content(38.0, &c), "Standard draws content");
        assert!(shows_clip_content(76.0, &c), "so does Expanded");
        assert!(!shows_clip_content(37.9, &c), "anything shorter is a bar");
        assert!(!shows_clip_content(2.0, &c));
        c.clip_content_min_height = 20.0;
        assert!(shows_clip_content(24.0, &c));
    }

    /// Applies `fold_changes`, as the app does; returns how many tracks
    /// changed.
    fn sync_folds(rows: &mut [Row]) -> usize {
        let changes = fold_changes(rows);
        for c in &changes {
            let r = rows.iter_mut().find(|r| r.id == c.id).unwrap();
            r.height = c.height;
            r.before_fold = c.height_before_fold;
        }
        changes.len()
    }

    fn fold(rows: &mut [Row], id: u64, folded: bool) {
        rows.iter_mut().find(|r| r.id == id).unwrap().folded = folded;
        sync_folds(rows);
    }

    fn own(rows: &[Row], id: u64) -> (HeightState, Option<HeightState>) {
        let r = rows.iter().find(|r| r.id == id).unwrap();
        (r.height.state, r.before_fold.map(|h| h.state))
    }

    #[test]
    fn folding_stores_every_members_height_and_unfolding_restores_it() {
        let mut rows = six();
        rows[1].height = TrackHeight {
            state: Expanded,
            expanded_multiple: Some(3.0),
        };
        set(&mut rows, 13, Collapsed);
        set(&mut rows, 20, Expanded);
        let before = rows.clone();
        fold(&mut rows, 10, true);
        assert_eq!(own(&rows, 10), (Standard, None), "the header keeps its own");
        assert_eq!(own(&rows, 11), (Collapsed, Some(Expanded)));
        assert_eq!(own(&rows, 12), (Collapsed, Some(Standard)));
        assert_eq!(own(&rows, 13), (Collapsed, Some(Collapsed)));
        assert_eq!(own(&rows, 20), (Expanded, None), "outside the Group");
        assert_eq!(sync_folds(&mut rows), 0, "settled");
        assert_eq!(
            states(&compute(&rows, &config())),
            vec![Standard, Collapsed, Collapsed, Collapsed, Expanded, Standard]
        );
        assert_eq!(fold_member_count(&rows, 10), 3);
        fold(&mut rows, 10, false);
        for (now, was) in rows.iter().zip(&before) {
            assert_eq!(now.height, was.height, "track {} restored", now.id);
            assert_eq!(now.before_fold, None);
        }
        // A Hidden member is left as it is, and isn't counted.
        set(&mut rows, 13, Hidden);
        fold(&mut rows, 10, true);
        assert_eq!(own(&rows, 13), (Hidden, None));
        assert_eq!(fold_member_count(&rows, 10), 2);
        fold(&mut rows, 10, false);
        assert_eq!(own(&rows, 13), (Hidden, None));
        assert_eq!(fold_member_count(&rows, 20), 0, "no members");
    }

    /// Outer Group 1 holding inner Group 2 (holding 3) and 4; then 5. The
    /// app never nests Groups today; the fold rules don't rely on that.
    fn nested() -> Vec<Row> {
        vec![
            row(1, TrackKind::Group, None),
            row(2, TrackKind::Group, Some(1)),
            row(3, TrackKind::Instrument, Some(2)),
            row(4, TrackKind::Instrument, Some(1)),
            row(5, TrackKind::Bus, None),
        ]
    }

    #[test]
    fn unfolding_an_outer_group_leaves_a_folded_inner_one_folded() {
        let mut rows = nested();
        set(&mut rows, 3, Expanded);
        set(&mut rows, 4, Collapsed);
        fold(&mut rows, 2, true);
        assert_eq!(own(&rows, 3), (Collapsed, Some(Expanded)));
        fold(&mut rows, 1, true);
        assert_eq!(own(&rows, 2), (Collapsed, Some(Standard)));
        assert_eq!(
            own(&rows, 3),
            (Collapsed, Some(Expanded)),
            "kept, not overwritten"
        );
        assert_eq!(own(&rows, 4), (Collapsed, Some(Collapsed)));
        assert_eq!(fold_member_count(&rows, 1), 3);
        fold(&mut rows, 1, false);
        assert!(rows[1].folded, "the inner Group keeps its own fold");
        assert_eq!(own(&rows, 2), (Standard, None));
        assert_eq!(own(&rows, 4), (Collapsed, None));
        assert_eq!(
            own(&rows, 3),
            (Collapsed, Some(Expanded)),
            "still folded away"
        );
        assert_eq!(
            states(&compute(&rows, &config())),
            vec![Standard, Standard, Collapsed, Collapsed, Standard]
        );
        fold(&mut rows, 2, false);
        assert_eq!(own(&rows, 3), (Expanded, None));
        // Folding the outer one alone folds everything under it.
        fold(&mut rows, 1, true);
        assert_eq!(
            states(&compute(&rows, &config()))[1..4],
            [Collapsed, Collapsed, Collapsed]
        );
    }

    #[test]
    fn a_track_leaving_a_folded_group_unfolds_and_one_joining_folds() {
        let mut rows = six();
        set(&mut rows, 13, Expanded);
        fold(&mut rows, 10, true);
        // 13 dragged out to the top level: its own height back.
        rows[3].parent = None;
        assert_eq!(sync_folds(&mut rows), 1);
        assert_eq!(own(&rows, 13), (Expanded, None));
        // 20 dropped into the folded Group: folded away, height stored.
        set(&mut rows, 20, Expanded);
        rows[4].parent = Some(10);
        assert_eq!(sync_folds(&mut rows), 1);
        assert_eq!(own(&rows, 20), (Collapsed, Some(Expanded)));
        assert_eq!(compute(&rows, &config()).rows()[4].state, Collapsed);
        // An Instrument carrying its Linked Automation Track out takes it
        // along: both unfold.
        rows[1].parent = None;
        sync_folds(&mut rows);
        assert_eq!(own(&rows, 11), (Standard, None));
        assert_eq!(own(&rows, 12), (Standard, None));
    }

    #[test]
    fn only_a_fold_or_a_non_standard_row_differs_from_all_standard() {
        let mut rows = six();
        assert!(!differs_from_all_standard(&rows));
        // A linked track's own state is never drawn.
        set(&mut rows, 12, Collapsed);
        assert!(!differs_from_all_standard(&rows));
        set(&mut rows, 30, Expanded);
        assert!(differs_from_all_standard(&rows));
        set(&mut rows, 30, Standard);
        rows[0].folded = true;
        assert!(differs_from_all_standard(&rows));
        // An empty folded Group counts too: Ctrl+0 unfolds it.
        let mut empty = vec![row(1, TrackKind::Group, None)];
        empty[0].folded = true;
        assert!(differs_from_all_standard(&empty));
    }

    /// Song rows around two references: Instrument 1, Reference 2, Bus 3, Reference 4.
    fn with_references() -> Vec<Row> {
        vec![
            row(1, TrackKind::Instrument, None),
            row(2, TrackKind::Reference, None),
            row(3, TrackKind::Bus, None),
            row(4, TrackKind::Reference, None),
        ]
    }

    #[test]
    fn matches_and_row_work_for_a_reference_anywhere_in_tracks() {
        let rows = with_references();
        let layout = compute(&rows, &config());
        assert!(layout.matches(&rows));
        let mut reordered = rows.clone();
        reordered.swap(1, 3);
        assert!(
            !layout.matches(&reordered),
            "the order is part of the match"
        );
        for (index, expected) in [
            Segment::Main,
            Segment::Reference,
            Segment::Main,
            Segment::Reference,
        ]
        .into_iter()
        .enumerate()
        {
            let row = layout.row(index).expect("a row per track");
            assert_eq!((row.id, row.segment), (rows[index].id, expected));
        }
        // Each stack counts from its own top, in track order.
        let pitch = 38.0 + 1.5;
        let ys: Vec<f32> = layout.rows().iter().map(|r| r.y).collect();
        assert_eq!(ys, vec![0.0, 0.0, pitch, pitch]);
    }

    #[test]
    fn a_song_without_a_reference_lays_out_exactly_as_before() {
        let layout = compute(&six(), &config());
        assert_eq!(layout.reference_height(), 0.0);
        assert!(layout.rows().iter().all(|r| r.segment == Segment::Main));
        for (i, row) in layout.rows().iter().enumerate() {
            assert_eq!(row.y, i as f32 * (38.0 + 1.5));
        }
        // A reference changes nothing for the rows around it.
        let mut with = six();
        with.insert(2, row(40, TrackKind::Reference, None));
        let with = compute(&with, &config());
        let song: Vec<&RowLayout> = with.rows().iter().filter(|r| r.id != 40).collect();
        for (a, b) in song.iter().zip(layout.rows()) {
            assert_eq!(
                (a.y, a.height, a.click, a.state),
                (b.y, b.height, b.click, b.state)
            );
        }
        assert_eq!(with.content_height(), layout.content_height());
    }

    #[test]
    fn the_strip_grows_with_every_reference_and_content_height_is_the_main_stacks() {
        let mut rows = vec![row(1, TrackKind::Instrument, None)];
        for n in 0..5 {
            let layout = compute(&rows, &config());
            assert_eq!(layout.reference_height(), n as f32 * (38.0 + 1.5));
            assert_eq!(
                layout.content_height(),
                38.0 + 1.5,
                "the add row stays under the song"
            );
            rows.push(row(10 + n, TrackKind::Reference, None));
        }
    }

    #[test]
    fn a_reference_row_expands_like_a_song_row() {
        let mut rows = with_references();
        set(&mut rows, 2, Expanded);
        set(&mut rows, 1, Expanded);
        let layout = compute(&rows, &config());
        assert_eq!(layout.row(1).unwrap().state, Expanded);
        // The song row here is an Instrument's, without the note strip.
        let song_row = layout.row(0).unwrap().height;
        assert_eq!(layout.row(1).unwrap().height, song_row + NOTE_STRIP_HEIGHT);
        set(&mut rows, 2, Collapsed);
        let layout = compute(&rows, &config());
        assert_eq!(layout.row(1).unwrap().height, config().collapsed_height);
    }

    #[test]
    fn collapsed_click_bands_never_reach_across_the_two_stacks() {
        let rows = vec![
            Row {
                height: TrackHeight {
                    state: Collapsed,
                    expanded_multiple: None,
                },
                ..row(1, TrackKind::Instrument, None)
            },
            Row {
                height: TrackHeight {
                    state: Collapsed,
                    expanded_multiple: None,
                },
                ..row(2, TrackKind::Reference, None)
            },
        ];
        let layout = compute(&rows, &config());
        let (a, b) = (layout.row(0).unwrap(), layout.row(1).unwrap());
        // Both start at their stack's top: neither band is cut at a midpoint to the other.
        assert_eq!(a.click, b.click);
        assert!(a.click.max - a.click.min >= config().collapsed_click_height - 0.01);
    }
}
