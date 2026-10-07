//! What the Tracks pane and the Mixer have selected, and the pure rules
//! that change it: click, Shift-click (range), Ctrl/Cmd-click (toggle),
//! right-click, and the block a reorder drag moves. Tracks are held by
//! id, so a selection survives reorders and removals of other tracks.

/// Several tracks, or Master, never both.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) enum Selection {
    #[default]
    None,
    Tracks(TrackSelection),
    Master,
}

/// One or more selected tracks. Always non-empty; `anchor` and `focus`
/// are always members.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct TrackSelection {
    /// In the order they joined (a range joins in visual order).
    ids: Vec<u64>,
    /// Where a Shift-click range starts: the last plain or Ctrl/Cmd click.
    anchor: u64,
    /// The last-clicked track: the one the Filters & Effects pane, the
    /// MIDI input and the computer keyboard follow.
    focus: u64,
}

/// How a selecting click was modified.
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

impl ClickMods {
    pub(crate) fn from_modifiers(modifiers: eframe::egui::Modifiers) -> Self {
        match (modifiers.command, modifiers.shift) {
            (false, false) => ClickMods::Plain,
            (true, false) => ClickMods::Toggle,
            (false, true) => ClickMods::Range,
            (true, true) => ClickMods::AddRange,
        }
    }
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

/// The live step of a reorder drag: `dragged` (one of `block`) is held
/// over `target`'s row, so the block moves next to `target`, before it
/// when `target` is above `dragged`, after it when below; the same as
/// moving a single track onto that row. `None` when nothing moves. The
/// flat rule; the app drags through `track_hierarchy::drag_block_over`,
/// which adds the hierarchy's.
#[cfg(test)]
pub(crate) fn drag_block_over(
    order: &[u64],
    block: &[u64],
    dragged: u64,
    target: u64,
) -> Option<Vec<u64>> {
    let before = drag_insertion_point(order, block, dragged, target)?;
    let new_order = insert_block(order, block, before);
    (new_order != order).then_some(new_order)
}

/// Where `drag_block_over` puts the block: before the returned track
/// (`Some(None)` = at the end). `None` when `target` is part of the block
/// or either track is missing.
pub(crate) fn drag_insertion_point(
    order: &[u64],
    block: &[u64],
    dragged: u64,
    target: u64,
) -> Option<Option<u64>> {
    if block.contains(&target) {
        return None;
    }
    let dragged_at = order.iter().position(|x| *x == dragged)?;
    let target_at = order.iter().position(|x| *x == target)?;
    Some(if target_at < dragged_at {
        Some(target)
    } else {
        // The first non-block track below `target`.
        order[target_at + 1..]
            .iter()
            .copied()
            .find(|id| !block.contains(id))
    })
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
        // The same result as a live drag of 6 held over track 4's row.
        let dragged = drag_block_over(&ORDER, sel.track_ids(), 6, 4);
        assert_eq!(dragged, Some(moved));
    }

    #[test]
    fn a_block_dragged_down_lands_after_the_target() {
        let block = [2, 3];
        assert_eq!(
            drag_block_over(&ORDER, &block, 3, 5),
            Some(vec![1, 4, 5, 2, 3, 6, 7, 8, 9, 10])
        );
        // Onto the last row.
        assert_eq!(
            drag_block_over(&ORDER, &block, 2, 10),
            Some(vec![1, 4, 5, 6, 7, 8, 9, 10, 2, 3])
        );
        // Over one of its own rows: nothing moves.
        assert_eq!(drag_block_over(&ORDER, &block, 2, 3), None);
    }

    #[test]
    fn a_single_track_drag_matches_the_old_one_row_move() {
        let order = [1, 2, 3, 4];
        assert_eq!(drag_block_over(&order, &[1], 1, 3), Some(vec![2, 3, 1, 4]));
        assert_eq!(drag_block_over(&order, &[4], 4, 2), Some(vec![1, 4, 2, 3]));
        assert_eq!(drag_block_over(&order, &[2], 2, 1), Some(vec![2, 1, 3, 4]));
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
