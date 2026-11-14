//! What the Tracks pane and the Mixer have selected, and the pure rules
//! that change it: click, Shift-click (range), Ctrl/Cmd-click (toggle),
//! right-click, and the block a reorder drag moves. Tracks are held by
//! id, so a selection survives reorders and removals of other tracks.

use crate::track_hierarchy::{self, HierarchyNode};

/// Several tracks, Master, or the tempo row, never a mix.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) enum Selection {
    #[default]
    None,
    Tracks(TrackSelection),
    Master,
    /// The tempo row in the Tracks pane: lit like a row, no track is.
    TempoRow,
}

/// One or more selected tracks. Always non-empty; `anchor` and `focus`
/// are always members.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct TrackSelection {
    /// In the order they joined (a range joins in visual order).
    ids: Vec<u64>,
    /// Where a Shift-click range starts: the last plain or Ctrl/Cmd click.
    anchor: u64,
    /// The last-clicked track: the one the MIDI and audio effects pane, the
    /// MIDI input and the computer keyboard follow.
    focus: u64,
}

/// How a track's row is drawn: the selection and the hierarchy decide it
/// (`row_visual`), and every drawing site reads this, never the selection.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum RowVisual {
    #[default]
    Default,
    /// An ancestor of a selected track: the selected row background, the
    /// name pill unlit. Behaves as unselected.
    Highlighted,
    /// In the selection: the selected row background and the lit pill.
    Selected,
}

impl RowVisual {
    /// Whether the row background (and the lit indentation bars below it)
    /// show the selected tint: Highlighted and Selected alike.
    pub(crate) fn tinted(self) -> bool {
        self != RowVisual::Default
    }
}

/// `id`'s visual: Selected when in the selection, Highlighted when not but
/// any track below it is, Default otherwise.
pub(crate) fn row_visual<T: HierarchyNode>(
    nodes: &[T],
    id: u64,
    selection: &Selection,
) -> RowVisual {
    if selection.contains(id) {
        RowVisual::Selected
    } else if track_hierarchy::subtree(nodes, id)
        .iter()
        .any(|&below| below != id && selection.contains(below))
    {
        RowVisual::Highlighted
    } else {
        RowVisual::Default
    }
}

/// Every track's visual, worked out once per frame for the drawing code.
pub(crate) fn row_visuals<T: HierarchyNode>(
    nodes: &[T],
    selection: &Selection,
) -> std::collections::HashMap<u64, RowVisual> {
    nodes
        .iter()
        .map(|n| (n.node_id(), row_visual(nodes, n.node_id(), selection)))
        .collect()
}

/// How a selecting click was modified (`controls::Controls::click_mods`
/// classifies it from the scheme's selection modifier).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ClickMods {
    /// Selects just the clicked track.
    Plain,
    /// Ctrl/Cmd: adds or removes the clicked track.
    Toggle,
    /// Shift: the visual range from the anchor to the clicked track.
    Range,
    /// Ctrl/Cmd+Shift: adds that range to the selection.
    AddRange,
}

impl Selection {
    /// Just `id`.
    pub(crate) fn single(id: u64) -> Self {
        Selection::Tracks(TrackSelection {
            ids: vec![id],
            anchor: id,
            focus: id,
        })
    }

    pub(crate) fn is_master(&self) -> bool {
        *self == Selection::Master
    }

    pub(crate) fn is_tempo_row(&self) -> bool {
        *self == Selection::TempoRow
    }

    /// The focus track's id: the last-clicked selected track.
    pub(crate) fn focus(&self) -> Option<u64> {
        match self {
            Selection::Tracks(sel) => Some(sel.focus),
            _ => None,
        }
    }

    /// Every selected track's id, in the order they joined.
    pub(crate) fn track_ids(&self) -> &[u64] {
        match self {
            Selection::Tracks(sel) => &sel.ids,
            _ => &[],
        }
    }

    pub(crate) fn contains(&self, id: u64) -> bool {
        self.track_ids().contains(&id)
    }

    /// Whether `id` is the one and only selected track (a click on it
    /// then opens rather than selects).
    pub(crate) fn is_sole(&self, id: u64) -> bool {
        self.track_ids() == [id]
    }

    /// The selection after a selecting click on `id`; `order` is every
    /// track's id top to bottom, for ranges.
    pub(crate) fn click(&self, id: u64, mods: ClickMods, order: &[u64]) -> Selection {
        let current = match self {
            Selection::Tracks(sel) => Some(sel),
            _ => None,
        };
        match (mods, current) {
            (ClickMods::Plain, _) | (_, None) => Selection::single(id),
            (ClickMods::Toggle, Some(sel)) => {
                if sel.ids.contains(&id) {
                    let ids: Vec<u64> = sel.ids.iter().copied().filter(|x| *x != id).collect();
                    // The most recent remaining member takes over whatever
                    // role the removed track had.
                    match ids.last().copied() {
                        None => Selection::None,
                        Some(last) => Selection::Tracks(TrackSelection {
                            anchor: if sel.anchor == id { last } else { sel.anchor },
                            focus: if sel.focus == id { last } else { sel.focus },
                            ids,
                        }),
                    }
                } else {
                    let mut ids = sel.ids.clone();
                    ids.push(id);
                    Selection::Tracks(TrackSelection {
                        ids,
                        anchor: id,
                        focus: id,
                    })
                }
            }
            (ClickMods::Range | ClickMods::AddRange, Some(sel)) => {
                let range = visual_range(order, sel.anchor, id);
                if range.is_empty() {
                    return Selection::single(id);
                }
                let ids = if mods == ClickMods::AddRange {
                    let mut ids = sel.ids.clone();
                    ids.extend(range.into_iter().filter(|x| !sel.ids.contains(x)));
                    ids
                } else {
                    range
                };
                Selection::Tracks(TrackSelection {
                    ids,
                    anchor: sel.anchor,
                    focus: id,
                })
            }
        }
    }

    /// The selection after a right-click on `id`: kept when `id` is part
    /// of it, so the menu acts on all of it; otherwise just `id`.
    pub(crate) fn right_click(&self, id: u64) -> Selection {
        if self.contains(id) {
            self.clone()
        } else {
            Selection::single(id)
        }
    }

    /// `id` becomes the focus without dropping the rest of the selection
    /// when it already belongs to it (clicking a clip on one of several
    /// selected tracks); otherwise just `id` is selected.
    pub(crate) fn focus_on(&self, id: u64) -> Selection {
        match self {
            Selection::Tracks(sel) if sel.ids.contains(&id) => Selection::Tracks(TrackSelection {
                ids: sel.ids.clone(),
                anchor: id,
                focus: id,
            }),
            _ => Selection::single(id),
        }
    }

    /// Drops every track `exists` rejects (a removed track); a removed
    /// anchor or focus passes to the most recent remaining member.
    pub(crate) fn retain(&mut self, exists: impl Fn(u64) -> bool) {
        let Selection::Tracks(sel) = self else {
            return;
        };
        sel.ids.retain(|id| exists(*id));
        let Some(&last) = sel.ids.last() else {
            *self = Selection::None;
            return;
        };
        if !sel.ids.contains(&sel.anchor) {
            sel.anchor = last;
        }
        if !sel.ids.contains(&sel.focus) {
            sel.focus = last;
        }
    }
}

/// The ids from `from` to `to` inclusive, top to bottom, in `order`;
/// empty when either is missing.
fn visual_range(order: &[u64], from: u64, to: u64) -> Vec<u64> {
    let (Some(a), Some(b)) = (
        order.iter().position(|x| *x == from),
        order.iter().position(|x| *x == to),
    ) else {
        return Vec::new();
    };
    order[a.min(b)..=a.max(b)].to_vec()
}

/// `order` with `block`'s tracks taken out and put back together, in
/// their previous visual order, right before `before` (at the end for
/// `None`). `before` must not be in `block`.
pub(crate) fn insert_block(order: &[u64], block: &[u64], before: Option<u64>) -> Vec<u64> {
    let moved: Vec<u64> = order
        .iter()
        .copied()
        .filter(|id| block.contains(id))
        .collect();
    let mut rest: Vec<u64> = order
        .iter()
        .copied()
        .filter(|id| !block.contains(id))
        .collect();
    let at = before
        .and_then(|b| rest.iter().position(|x| *x == b))
        .unwrap_or(rest.len());
    rest.splice(at..at, moved);
    rest
}

/// Names for `count` tracks renamed together to `base`, top to bottom:
/// `base` itself if free, then the usual unique suffixes. `taken` says
/// whether a name belongs to a track outside the renamed set.
pub(crate) fn multi_rename_names(
    base: &str,
    count: usize,
    taken: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut names: Vec<String> = Vec::with_capacity(count);
    for i in 0..count {
        let used = |candidate: &str| taken(candidate) || names.iter().any(|n| n == candidate);
        let name = crate::app_midi::make_unique_name(base, used)
            .unwrap_or_else(|| format!("{base} {}", i + 1));
        names.push(name);
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selected_member_highlights_its_group_and_nothing_else() {
        use crate::track_hierarchy::tests::{top, Node};
        use crate::TrackKind;
        use RowVisual::{Default as D, Highlighted as H, Selected as S};
        let (c, a, b) = (1, 2, 3);
        let nodes: Vec<Node> = vec![
            top(c, TrackKind::Group),
            Node {
                parent: Some(c),
                ..top(a, TrackKind::Instrument)
            },
            Node {
                parent: Some(c),
                ..top(b, TrackKind::Instrument)
            },
        ];
        let visuals = |sel: &Selection| [c, a, b].map(|id| row_visual(&nodes, id, sel));
        assert_eq!(visuals(&Selection::single(b)), [H, D, S]);
        assert_eq!(visuals(&Selection::single(c)), [S, D, D]);
        let both = Selection::single(a).click(b, ClickMods::Toggle, &[c, a, b]);
        assert_eq!(visuals(&both), [H, S, S]);
        assert_eq!(visuals(&Selection::None), [D, D, D]);
        assert_eq!(visuals(&Selection::Master), [D, D, D]);
        assert_eq!(row_visuals(&nodes, &Selection::single(b))[&c], H);
    }

    #[test]
    fn the_tempo_row_selection_lights_no_track_row() {
        use crate::track_hierarchy::tests::{top, Node};
        use crate::TrackKind;
        let nodes: Vec<Node> = vec![top(1, TrackKind::Group), top(2, TrackKind::Instrument)];
        let sel = Selection::TempoRow;
        assert!(sel.is_tempo_row());
        assert!(nodes
            .iter()
            .all(|n| row_visual(&nodes, n.node_id(), &sel) == RowVisual::Default));
        assert!(sel.track_ids().is_empty());
        assert_eq!(sel.focus(), None);
        // A track click replaces it, as it replaces Master.
        assert_eq!(
            sel.click(2, ClickMods::Range, &[1, 2]),
            Selection::single(2)
        );
    }

    fn ids(sel: &Selection) -> Vec<u64> {
        sel.track_ids().to_vec()
    }

    const ORDER: [u64; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];

    #[test]
    fn a_plain_click_selects_only_that_track() {
        let sel = Selection::single(3).click(7, ClickMods::Toggle, &ORDER);
        let sel = sel.click(5, ClickMods::Plain, &ORDER);
        assert_eq!(ids(&sel), vec![5]);
        assert_eq!(sel.focus(), Some(5));
        // From Master or nothing too.
        assert_eq!(
            Selection::Master.click(2, ClickMods::Plain, &ORDER),
            Selection::single(2)
        );
    }

    #[test]
    fn shift_click_selects_the_visual_range_from_the_anchor() {
        let sel = Selection::single(4).click(7, ClickMods::Range, &ORDER);
        assert_eq!(ids(&sel), vec![4, 5, 6, 7]);
        assert_eq!(sel.focus(), Some(7), "the last-clicked track is the focus");
        // The anchor stays: a second Shift-click re-ranges from 4.
        let sel = sel.click(2, ClickMods::Range, &ORDER);
        assert_eq!(ids(&sel), vec![2, 3, 4]);
        // Visual order, not id order.
        let order = [9, 4, 1, 7];
        let sel = Selection::single(4).click(7, ClickMods::Range, &order);
        assert_eq!(ids(&sel), vec![4, 1, 7]);
    }

    #[test]
    fn shift_click_without_a_selection_selects_just_the_track() {
        assert_eq!(
            Selection::None.click(6, ClickMods::Range, &ORDER),
            Selection::single(6)
        );
        assert_eq!(
            Selection::Master.click(6, ClickMods::Range, &ORDER),
            Selection::single(6)
        );
    }

    #[test]
    fn ctrl_click_toggles_one_track_and_moves_the_anchor() {
        let sel = Selection::single(2).click(6, ClickMods::Toggle, &ORDER);
        assert_eq!(ids(&sel), vec![2, 6]);
        assert_eq!(sel.focus(), Some(6));
        // A following Shift-click ranges from the toggled track.
        let ranged = sel.click(8, ClickMods::Range, &ORDER);
        assert_eq!(ids(&ranged), vec![6, 7, 8]);
        // Ctrl+Shift adds the range instead.
        let added = sel.click(8, ClickMods::AddRange, &ORDER);
        assert_eq!(ids(&added), vec![2, 6, 7, 8]);
        // Toggling the focus off hands focus to the latest remaining one.
        let sel = sel.click(6, ClickMods::Toggle, &ORDER);
        assert_eq!(ids(&sel), vec![2]);
        assert_eq!(sel.focus(), Some(2));
        // And toggling the last one off empties the selection.
        assert_eq!(sel.click(2, ClickMods::Toggle, &ORDER), Selection::None);
    }

    #[test]
    fn right_click_keeps_a_selection_it_lands_in_and_replaces_one_it_misses() {
        let sel = Selection::single(2)
            .click(6, ClickMods::Toggle, &ORDER)
            .click(7, ClickMods::Toggle, &ORDER);
        assert_eq!(sel.right_click(6), sel);
        assert_eq!(sel.right_click(3), Selection::single(3));
        assert_eq!(Selection::Master.right_click(3), Selection::single(3));
    }

    #[test]
    fn focus_on_keeps_the_selection_only_for_a_member() {
        let sel = Selection::single(2).click(6, ClickMods::Toggle, &ORDER);
        let focused = sel.focus_on(2);
        assert_eq!(ids(&focused), vec![2, 6]);
        assert_eq!(focused.focus(), Some(2));
        assert_eq!(sel.focus_on(9), Selection::single(9));
    }

    #[test]
    fn removing_tracks_prunes_the_selection_and_passes_the_focus_on() {
        let mut sel = Selection::single(2)
            .click(6, ClickMods::Toggle, &ORDER)
            .click(7, ClickMods::Toggle, &ORDER);
        sel.retain(|id| id != 7);
        assert_eq!(ids(&sel), vec![2, 6]);
        assert_eq!(sel.focus(), Some(6));
        sel.retain(|_| false);
        assert_eq!(sel, Selection::None);
        let mut master = Selection::Master;
        master.retain(|_| false);
        assert_eq!(master, Selection::Master);
    }

    #[test]
    fn the_plans_ten_track_example_gathers_in_visual_order() {
        // Select 6, 2 and 7 (in that order); drop between 3 and 4.
        let sel = Selection::single(6)
            .click(2, ClickMods::Toggle, &ORDER)
            .click(7, ClickMods::Toggle, &ORDER);
        let moved = insert_block(&ORDER, sel.track_ids(), Some(4));
        assert_eq!(moved, vec![1, 3, 2, 6, 7, 4, 5, 8, 9, 10]);
    }

    #[test]
    fn insert_block_appends_without_a_target() {
        assert_eq!(insert_block(&[1, 2, 3, 4], &[3, 1], None), vec![2, 4, 1, 3]);
    }

    #[test]
    fn renaming_several_tracks_gives_unique_names_top_to_bottom() {
        let others = ["Lead".to_string(), "Bass".to_string()];
        let taken = |n: &str| others.iter().any(|o| o == n);
        assert_eq!(
            multi_rename_names("Pad", 3, taken),
            vec!["Pad", "Pad 1", "Pad 2"]
        );
        assert_eq!(
            multi_rename_names("Lead", 2, taken),
            vec!["Lead 1", "Lead 2"]
        );
    }
}
