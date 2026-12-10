//! The song's sections (`sections.rs`) in the session: the list (saved, undone), the selected
//! one and whether the lane is shown (saved with this machine's view, not an undo step).

use crate::sections::Section;

#[derive(Default)]
pub(crate) struct Sections {
    /// Sorted by start, never overlapping.
    pub(crate) list: Vec<Section>,
    pub(crate) selected: Option<u64>,
    pub(crate) shown: bool,
}

impl Sections {
    /// Puts back the list of an undo step; a selection whose section is gone is dropped.
    pub(crate) fn restore(&mut self, list: Vec<Section>) {
        self.list = list;
        self.selected = self
            .selected
            .filter(|id| self.list.iter().any(|s| s.id == *id));
    }
}
