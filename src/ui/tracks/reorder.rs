//! The track reorder drag's target (plan `20261007-GroupingUngrouping`
//! 1.4, 1.8): which slot the pointer is over, an insertion line between
//! rows (starting where the landing depth's indentation bars end) or the
//! header of the
//! parent the drop goes into (a Group, or the track a free Automation
//! track would be linked to) lit up, red when the drop would be refused,
//! and the drop itself on release. Nothing moves while dragging: the
//! tracks land on release, so a drop into or out of a parent shows exactly
//! where it goes first.

use super::*;
use crate::track_hierarchy::{self, DropSlot, HierarchyNode};

/// The slot under the pointer's `y` for a drag of `block`, over the rows'
/// `(track id, rect)` top to bottom. Above the first row is above it;
/// below the last row is the end of the list, at the top level. The gap
/// between two rows belongs to the row above.
pub(crate) fn slot_under<T: HierarchyNode>(
    nodes: &[T],
    block: &[u64],
    rows: &[(u64, egui::Rect)],
    y: f32,
) -> Option<DropSlot> {
    let (first, last) = (rows.first()?, rows.last()?);
    if y < first.1.top() {
        return Some(track_hierarchy::drop_slot_at(nodes, block, first.0, 0.0));
    }
    if y >= last.1.bottom() {
        return Some(DropSlot::END);
    }
    let (id, rect) = rows.iter().rev().find(|(_, r)| y >= r.top())?;
    let fraction = ((y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
    Some(track_hierarchy::drop_slot_at(nodes, block, *id, fraction))
}

/// How a slot is drawn.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum SlotMark {
    /// A Group's header lit up: the drop appends to it.
    Header(egui::Rect),
    /// An insertion line at `y` for tracks landing at `depth` (0 = top
    /// level).
    Line { y: f32, depth: usize },
}

/// `gap` is the spacing between rows: a line sits in its middle.
pub(crate) fn slot_mark<T: HierarchyNode>(
    nodes: &[T],
    rows: &[(u64, egui::Rect)],
    slot: DropSlot,
    gap: f32,
) -> Option<SlotMark> {
    let rect_of = |id: u64| rows.iter().find(|(t, _)| *t == id).map(|(_, r)| *r);
    match slot {
        DropSlot::Into(group) => rect_of(group).map(SlotMark::Header),
        DropSlot::At { parent, before } => {
            let y = match before {
                Some(b) => rect_of(b)?.top() - gap / 2.0,
                None => rows.last()?.1.bottom() + gap / 2.0,
            };
            let depth = parent.map_or(0, |p| track_hierarchy::depth(nodes, p) + 1);
            Some(SlotMark::Line { y, depth })
        }
    }
}

/// Where an insertion line for `depth` starts, in a row whose left edge
/// is `row_left`: at the right edge of that depth's indentation bars.
pub(crate) fn line_left(row_left: f32, depth: usize, bar_width: f32) -> f32 {
    row_left + super::indent::indent_extent(depth, HEADER_GUTTER_WIDTH, bar_width)
}

/// While a track drag is on: marks the slot under the pointer, and on
/// release records the drop for `apply_tracks_pane_actions`. Plain
/// arguments, not `&self`: it runs inside the Tracks pane's scroll area,
/// which holds other fields of the app.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_track_drop_indicator(
    ui: &egui::Ui,
    tracks: &[Track],
    selection: &crate::Selection,
    dragging: Option<&DragPayload>,
    rows: &[(u64, egui::Rect)],
    pointer: (Option<egui::Pos2>, bool),
    config: &crate::settings::TrackLayoutConfig,
    actions: &mut TracksPaneActions,
) {
    let Some(&DragPayload::TrackReorder { track_id }) = dragging else {
        return;
    };
    let (Some(pos), released) = pointer else {
        return;
    };
    let Some(x_range) = rows.first().map(|(_, r)| r.x_range()) else {
        return;
    };
    // Released outside the Tracks pane (over the Mixer or the Browser):
    // no drop, the tracks stay.
    if !x_range.contains(pos.x) {
        return;
    }
    let block = crate::app_grouping::dragged_block(tracks, selection, track_id);
    let Some(slot) = slot_under(tracks, &block, rows, pos.y) else {
        return;
    };
    let color = if crate::app_grouping::drop_refused(tracks, selection, track_id, slot) {
        theme::palette().mute_active
    } else {
        theme::palette().drag_drop_highlight
    };
    let stroke = egui::Stroke::new(theme::BORDER_WIDTH, color);
    match slot_mark(tracks, rows, slot, config.track_spacing) {
        Some(SlotMark::Header(rect)) => {
            ui.painter()
                .rect_stroke(rect, 2.0, stroke, egui::StrokeKind::Inside);
        }
        Some(SlotMark::Line { y, depth }) => {
            let left = line_left(x_range.min, depth, config.indent_bar_width);
            ui.painter()
                .hline(egui::Rangef::new(left, x_range.max), y, stroke);
        }
        None => {}
    }
    if released {
        actions.track_drop = Some((track_id, slot));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::TrackLayoutConfig;
    use crate::track_hierarchy::tests::{top, Node};
    use crate::TrackKind;

    const ROW_HEIGHT: f32 = TrackLayoutConfig::DEFAULT.standard_height;
    const ROW_GAP: f32 = TrackLayoutConfig::DEFAULT.track_spacing;
    const BAR: f32 = TrackLayoutConfig::DEFAULT.indent_bar_width;

    fn rows(ids: &[u64]) -> Vec<(u64, egui::Rect)> {
        ids.iter()
            .enumerate()
            .map(|(i, &id)| {
                let top = i as f32 * (ROW_HEIGHT + ROW_GAP);
                (
                    id,
                    egui::Rect::from_min_size(egui::pos2(0.0, top), egui::vec2(500.0, ROW_HEIGHT)),
                )
            })
            .collect()
    }

    fn tree() -> Vec<Node> {
        vec![
            top(1, TrackKind::Instrument),
            top(10, TrackKind::Group),
            Node {
                parent: Some(10),
                ..top(11, TrackKind::Sample)
            },
            top(2, TrackKind::Bus),
        ]
    }

    #[test]
    fn the_pointer_picks_the_slot_and_its_mark() {
        let nodes = tree();
        let rows = rows(&[1, 10, 11, 2]);
        let y_in = |row: usize, f: f32| rows[row].1.top() + f * ROW_HEIGHT;
        // The Group header's middle: into it, the header lit.
        let slot = slot_under(&nodes, &[], &rows, y_in(1, 0.5)).unwrap();
        assert_eq!(slot, DropSlot::Into(10));
        assert_eq!(
            slot_mark(&nodes, &rows, slot, ROW_GAP),
            Some(SlotMark::Header(rows[1].1))
        );
        // The lower half of the member: outside, a top-level line above 2.
        let slot = slot_under(&nodes, &[], &rows, y_in(2, 0.8)).unwrap();
        assert_eq!(
            slot_mark(&nodes, &rows, slot, ROW_GAP),
            Some(SlotMark::Line {
                y: rows[3].1.top() - ROW_GAP / 2.0,
                depth: 0
            })
        );
        // The Group header's bottom quarter: inside, an indented line.
        let slot = slot_under(&nodes, &[], &rows, y_in(1, 0.9)).unwrap();
        assert!(matches!(
            slot_mark(&nodes, &rows, slot, ROW_GAP),
            Some(SlotMark::Line { depth: 1, .. })
        ));
        // Below every row: the end, at the top level.
        let below = rows[3].1.bottom() + 30.0;
        assert_eq!(slot_under(&nodes, &[], &rows, below), Some(DropSlot::END));
        // Above every row: above the first.
        assert_eq!(
            slot_under(&nodes, &[], &rows, -5.0),
            Some(DropSlot::At {
                parent: None,
                before: Some(1)
            })
        );
    }

    /// An insertion line starts at the right edge of the bars a track
    /// landing there will draw: one bar inside a Group, two between an
    /// Instrument's Linked Automation Tracks inside a Group.
    #[test]
    fn the_insertion_line_starts_where_the_landing_depths_bars_end() {
        use super::super::indent::indent_bars;
        let nodes = vec![
            top(10, TrackKind::Group),
            Node {
                parent: Some(10),
                ..top(11, TrackKind::Instrument)
            },
            Node {
                parent: Some(11),
                linked: Some(11),
                ..top(12, TrackKind::Automation)
            },
            Node {
                parent: Some(11),
                linked: Some(11),
                ..top(13, TrackKind::Automation)
            },
        ];
        let rows = rows(&[10, 11, 12, 13]);
        let bar_right = |id: u64| {
            let row = rows.iter().find(|(t, _)| *t == id).unwrap().1;
            indent_bars(&nodes, id, |_| false, row, HEADER_GUTTER_WIDTH, BAR)
                .last()
                .map_or(row.left(), |b| b.rect.right())
        };
        let cases = [
            (
                DropSlot::At {
                    parent: None,
                    before: Some(10),
                },
                10,
            ),
            (
                DropSlot::At {
                    parent: Some(10),
                    before: Some(11),
                },
                11,
            ),
            (
                DropSlot::At {
                    parent: Some(11),
                    before: Some(13),
                },
                13,
            ),
        ];
        for (slot, neighbour) in cases {
            let Some(SlotMark::Line { depth, .. }) = slot_mark(&nodes, &rows, slot, ROW_GAP) else {
                panic!("{slot:?}: a line");
            };
            assert_eq!(depth, crate::track_hierarchy::depth(&nodes, neighbour));
            assert_eq!(
                line_left(rows[0].1.left(), depth, BAR),
                bar_right(neighbour),
                "{slot:?}"
            );
        }
    }
}
