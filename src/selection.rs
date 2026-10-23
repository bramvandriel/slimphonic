//! A multi-selection of ids with an anchor, following the click rules the
//! track selection uses (`track_selection::Selection::click`): the Tracks
//! pane's selected clips today.

use crate::track_selection::ClickMods;

/// The selected ids in the order they joined (the last is the focus) and
/// the anchor a range click measures from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdSelection<Id: Copy + Eq> {
    ids: Vec<Id>,
    anchor: Option<Id>,
}

impl<Id: Copy + Eq> Default for IdSelection<Id> {
    fn default() -> Self {
        Self {
            ids: Vec::new(),
            anchor: None,
        }
    }
}

impl<Id: Copy + Eq> IdSelection<Id> {
    /// Applies a selecting click on `id`. `range(from, to)` names the ids
    /// a Range click spans, both ends included.
    pub(crate) fn click(&mut self, id: Id, mods: ClickMods, range: impl FnOnce(Id, Id) -> Vec<Id>) {
        match mods {
            ClickMods::Plain => self.single(id),
            ClickMods::Toggle => self.toggle(id),
            ClickMods::Range | ClickMods::AddRange => {
                let from = *self.anchor.get_or_insert(id);
                let span = range(from, id);
                if mods == ClickMods::AddRange {
                    self.extend(span);
                } else {
                    self.ids = span;
                }
            }
        }
    }

    /// Just `id`, as the anchor too.
    pub(crate) fn single(&mut self, id: Id) {
        self.ids = vec![id];
        self.anchor = Some(id);
    }

    /// Exactly `ids`; the anchor stays when it is still a member, else it
    /// becomes the first.
    pub(crate) fn replace(&mut self, ids: Vec<Id>) {
        self.ids = ids;
        if self.anchor.is_none_or(|a| !self.ids.contains(&a)) {
            self.anchor = self.ids.first().copied();
        }
    }

    /// Adds the ids not yet selected.
    pub(crate) fn extend(&mut self, ids: impl IntoIterator<Item = Id>) {
        for id in ids {
            if !self.ids.contains(&id) {
                self.ids.push(id);
            }
        }
    }

    /// Removes `id` when selected (the last remaining id takes over the
    /// anchor), else adds it as the new anchor.
    pub(crate) fn toggle(&mut self, id: Id) {
        if self.ids.contains(&id) {
            self.ids.retain(|x| *x != id);
            if self.anchor == Some(id) || self.ids.is_empty() {
                self.anchor = self.ids.last().copied();
            }
        } else {
            self.ids.push(id);
            self.anchor = Some(id);
        }
    }

    pub(crate) fn contains(&self, id: &Id) -> bool {
        self.ids.contains(id)
    }

    /// The last id to join.
    pub(crate) fn focus(&self) -> Option<Id> {
        self.ids.last().copied()
    }

    // Only the tests read it so far; a range click uses the field directly.
    #[allow(dead_code)]
    pub(crate) fn anchor(&self) -> Option<Id> {
        self.anchor
    }

    /// Keeps the ids `keep` accepts; an anchor that goes passes to the
    /// last remaining id.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&Id) -> bool) {
        self.ids.retain(|id| keep(id));
        if self.anchor.is_some_and(|a| !self.ids.contains(&a)) {
            self.anchor = self.ids.last().copied();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.ids.clear();
        self.anchor = None;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.ids.len()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Id> {
        self.ids.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(from: u32, to: u32) -> Vec<u32> {
        (from.min(to)..=from.max(to)).collect()
    }

    fn ids(sel: &IdSelection<u32>) -> Vec<u32> {
        sel.iter().copied().collect()
    }

    #[test]
    fn a_plain_click_selects_just_that_id_and_anchors_it() {
        let mut sel = IdSelection::default();
        sel.click(1, ClickMods::Plain, span);
        sel.click(5, ClickMods::Toggle, span);
        sel.click(3, ClickMods::Plain, span);
        assert_eq!(ids(&sel), vec![3]);
        assert_eq!(sel.anchor(), Some(3));
        assert_eq!(sel.focus(), Some(3));
    }

    #[test]
    fn a_toggle_click_adds_then_removes_and_the_last_remaining_id_takes_over() {
        let mut sel = IdSelection::default();
        sel.click(1, ClickMods::Toggle, span);
        sel.click(4, ClickMods::Toggle, span);
        sel.click(2, ClickMods::Toggle, span);
        assert_eq!(ids(&sel), vec![1, 4, 2]);
        assert_eq!(sel.anchor(), Some(2));
        sel.click(2, ClickMods::Toggle, span);
        assert_eq!(ids(&sel), vec![1, 4]);
        assert_eq!(sel.anchor(), Some(4));
        assert_eq!(sel.focus(), Some(4));
        sel.click(4, ClickMods::Toggle, span);
        sel.click(1, ClickMods::Toggle, span);
        assert!(sel.is_empty());
        assert_eq!(sel.anchor(), None);
    }

    #[test]
    fn a_range_click_replaces_the_ids_and_keeps_the_anchor() {
        let mut sel = IdSelection::default();
        sel.click(2, ClickMods::Plain, span);
        sel.click(4, ClickMods::Range, span);
        assert_eq!(ids(&sel), vec![2, 3, 4]);
        assert_eq!(sel.anchor(), Some(2));
        sel.click(1, ClickMods::Range, span);
        assert_eq!(ids(&sel), vec![1, 2]);
        assert_eq!(sel.anchor(), Some(2));
        let mut empty = IdSelection::default();
        empty.click(7, ClickMods::Range, span);
        assert_eq!(ids(&empty), vec![7]);
        assert_eq!(empty.anchor(), Some(7));
    }

    #[test]
    fn an_add_range_click_appends_the_range_without_duplicates() {
        let mut sel = IdSelection::default();
        sel.click(2, ClickMods::Plain, span);
        sel.click(9, ClickMods::Toggle, span);
        sel.click(3, ClickMods::AddRange, |_, to| span(to, 4));
        assert_eq!(ids(&sel), vec![2, 9, 3, 4]);
        sel.click(3, ClickMods::AddRange, |_, to| span(to, 4));
        assert_eq!(ids(&sel), vec![2, 9, 3, 4]);
    }

    #[test]
    fn retain_drops_the_anchor_when_it_goes() {
        let mut sel = IdSelection::default();
        sel.click(1, ClickMods::Plain, span);
        sel.click(2, ClickMods::Toggle, span);
        sel.click(3, ClickMods::Toggle, span);
        assert_eq!(sel.anchor(), Some(3));
        sel.retain(|id| *id != 3);
        assert_eq!(ids(&sel), vec![1, 2]);
        assert_eq!(sel.anchor(), Some(2));
        sel.retain(|_| false);
        assert!(sel.is_empty());
        assert_eq!(sel.anchor(), None);
    }
}
