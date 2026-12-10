//! The song's sections (`sections.rs`) in the session: the list (saved, undone), the selected
//! one.

use crate::sections::Section;

/// What the section name field is for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum SectionName {
    /// Renames this section.
    Section(u64),
    /// Names the loop area into a new section.
    LoopArea,
}

#[derive(Default)]
pub(crate) struct Sections {
    /// Sorted by start, never overlapping.
    pub(crate) list: Vec<Section>,
    pub(crate) selected: Option<u64>,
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
