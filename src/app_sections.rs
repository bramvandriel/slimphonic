//! The song's sections in the session (`sections.rs` has the rules, `app_state/sections.rs`
//! the state): the actions the lane (`ui/tracks`) calls, each one undo step. Selecting is not.
// Nothing but the tests calls these until the lane (unit S1b) does; that unit deletes this line.
#![cfg_attr(not(test), expect(dead_code))]

use crate::clip_placement::{InstanceDragKind, Placement};
use crate::sections::{self, Section};
use crate::{span_edit, texts, SlimphonicApp};
use eframe::egui::Color32;

/// How long a new section made at a beat is at most, in bars.
const DEFAULT_BARS: f32 = 8.0;

impl SlimphonicApp {
    /// The shortest a section may be at the current grid.
    fn section_min_length(&self) -> f32 {
        span_edit::min_span(self.snap_grid(), self.snap_enabled)
    }

    /// A new section from `beat` (already snapped by the caller) over the free run of the next
    /// eight bars; see `add_section_over`.
    pub(crate) fn add_section_at(&mut self, beat: f32) -> Option<u64> {
        self.add_section_over(beat, beat + DEFAULT_BARS * self.bar_beats())
    }

    /// A new section over the first free run of `[start, end)`, named "Section n" and selected;
    /// `None` when no run of the minimum length is free.
    pub(crate) fn add_section_over(&mut self, start: f32, end: f32) -> Option<u64> {
        let min = self.section_min_length();
        let (beat, to) = sections::create_span(&self.sections.list, start, end, min)?;
        self.push_app_undo();
        let n = self.sections.list.len() + 1;
        let name = texts::fill("sections.default_name", &[("n", &n)]);
        let id = crate::app_state::new_id();
        sections::insert_sorted(
            &mut self.sections.list,
            Section::new(id, beat, to - beat, name),
        );
        self.select_section(Some(id));
        Some(id)
    }

    /// Section `id` takes the placement `wanted` (a move, or the edge `grab` resized), clamped
    /// at its neighbours and beat 0.
    pub(crate) fn set_section_placement(
        &mut self,
        id: u64,
        wanted: Placement,
        grab: Option<InstanceDragKind>,
    ) {
        let min = self.section_min_length();
        let placement = sections::clamp_edit(&self.sections.list, id, wanted, grab, min);
        self.edit_section(id, |s| s.placement = placement);
    }

    pub(crate) fn rename_section(&mut self, id: u64, name: String) {
        self.edit_section(id, |s| s.name = name);
    }

    /// Sets the colour override; `None` goes back to the name's colour.
    pub(crate) fn set_section_color(&mut self, id: u64, color: Option<Color32>) {
        self.edit_section(id, |s| s.color = color);
    }

    pub(crate) fn remove_section(&mut self, id: u64) {
        if self.sections.list.iter().all(|s| s.id != id) {
            return;
        }
        self.push_app_undo();
        self.sections.list.retain(|s| s.id != id);
        self.sections.selected = self.sections.selected.filter(|&sel| sel != id);
    }

    /// Selects a section (or none); a section and clips are never selected together.
    pub(crate) fn select_section(&mut self, id: Option<u64>) {
        self.sections.selected = id;
        if id.is_some() {
            self.clip_selection.clear();
        }
    }

    /// One undo step if `change` alters section `id`; none for a missing section or no change.
    fn edit_section(&mut self, id: u64, change: impl FnOnce(&mut Section)) {
        let Some(old) = self.sections.list.iter().find(|s| s.id == id) else {
            return;
        };
        let mut new = old.clone();
        change(&mut new);
        if new == *old {
            return;
        }
        self.push_app_undo();
        if let Some(section) = self.sections.list.iter_mut().find(|s| s.id == id) {
            *section = new;
        }
    }
}

#[cfg(test)]
mod tests;
