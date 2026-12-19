//! The song's sections in the session (`sections.rs` has the rules, `app_state/sections.rs`
//! the state): the actions the lane (`ui/tracks`) calls, each one undo step. Selecting is not.

use crate::app_state::SectionName;
use crate::clip_placement::{InstanceDragKind, Placement};
use crate::project::pieces::PieceName;
use crate::sections::{self, Section};
use crate::ui::tracks::SectionAction;
use crate::{span_edit, texts, SlimphonicApp};
use eframe::egui::{Color32, Rect};

/// The sections row's height: one pill row, the height of the ruler's own.
const ROW_HEIGHT: f32 = crate::RULER_HEIGHT;

/// How long a new section made at a beat is at most, in bars.
const DEFAULT_BARS: f32 = 8.0;

impl SlimphonicApp {
    /// The sections row's height in pixels, `None` while the song has no section: the one number
    /// the Tracks pane and the Mixer's pinned stand-in band both lay out from (`timeline_header_height`).
    pub(crate) fn sections_row_height(&self) -> Option<f32> {
        (!self.sections.list.is_empty()).then_some(ROW_HEIGHT)
    }

    /// The shortest a section may be at the current grid.
    fn section_min_length(&self) -> f32 {
        span_edit::min_span(self.snap_grid(), self.snap_enabled)
    }

    /// A new section from `beat` (already snapped by the caller) over the free run of the next
    /// eight bars; see `add_section_over`.
    pub(crate) fn add_section_at(&mut self, beat: f32) -> Option<u64> {
        self.add_section_over(beat, beat + DEFAULT_BARS * self.bar_beats(), None)
    }

    /// A new section over the first free run of `[start, end)`, selected, named `name` or "Section
    /// n"; `None` when no run of the minimum length is free.
    pub(crate) fn add_section_over(
        &mut self,
        start: f32,
        end: f32,
        name: Option<String>,
    ) -> Option<u64> {
        let min = self.section_min_length();
        let (beat, to) = sections::create_span(&self.sections.list, start, end, min)?;
        if self.refuse_if_held(PieceName::Song) {
            return None;
        }
        self.push_app_undo();
        let name = name.unwrap_or_else(|| self.default_section_name());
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
        if self.sections.list.iter().all(|s| s.id != id) || self.refuse_if_held(PieceName::Song) {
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

    /// No clip and no section selected: the two never are selected together.
    pub(crate) fn deselect_clips_and_section(&mut self) {
        self.clip_selection.clear();
        self.sections.selected = None;
    }

    /// Applies what the lane asked for this frame.
    pub(crate) fn apply_section_actions(&mut self, actions: Vec<SectionAction>) {
        for action in actions {
            match action {
                SectionAction::Create(beat, lane) => {
                    if let Some(id) = self.add_section_at(beat) {
                        self.start_section_name(
                            SectionName::Section(id),
                            Some(lane),
                            "New Section",
                        );
                    }
                }
                SectionAction::Select { id, at } => {
                    self.select_section(Some(id));
                    if let Some(beat) = at {
                        self.click_ruler_at(beat);
                    }
                }
                SectionAction::Deselect => self.deselect_clips_and_section(),
                SectionAction::Commit { id, wanted, grab } => {
                    self.set_section_placement(id, wanted, grab)
                }
                SectionAction::Rename(id, bar) => {
                    self.start_section_name(SectionName::Section(id), Some(bar), "Rename Section")
                }
                SectionAction::Remove(id) => self.remove_section(id),
                SectionAction::Color(id, color) => self.set_section_color(id, color),
            }
        }
    }

    /// Opens the section name field over `anchor` (the default spot without one), its text
    /// selected: a section's own name, or the default name of the section the loop area would
    /// become. `title` names the field: "New Section" or "Rename Section".
    pub(crate) fn start_section_name(
        &mut self,
        target: SectionName,
        anchor: Option<Rect>,
        title: &'static str,
    ) {
        let name = match target {
            SectionName::Section(id) => match self.sections.list.iter().find(|s| s.id == id) {
                Some(section) => section.name.clone(),
                None => return,
            },
            SectionName::LoopArea => self.default_section_name(),
        };
        self.renames.section_name.start_selecting_all(target, name);
        self.renames.section_name_anchor = anchor;
        self.renames.section_name_title = title;
    }

    /// F2 with nothing else to rename, and the ruler's gestures: the name field for the loop
    /// area. False without a loop area.
    pub(crate) fn start_loop_area_name(&mut self, anchor: Option<Rect>) -> bool {
        let there = self.song_loop.active().is_some();
        if there {
            self.start_section_name(SectionName::LoopArea, anchor, "New Section");
        }
        there
    }

    /// Enter in the name field: the section's new name, or a new section over the loop area
    /// (trimmed to the free part), the Status bar saying when none of it is free.
    pub(crate) fn confirm_section_name(&mut self, target: SectionName, typed: &str) {
        let name = (!typed.is_empty()).then(|| typed.to_string());
        match (target, name) {
            (SectionName::Section(id), Some(name)) => self.rename_section(id, name),
            (SectionName::Section(_), None) => {}
            (SectionName::LoopArea, name) => {
                let Some(range) = self.song_loop.active() else {
                    return;
                };
                if self
                    .add_section_over(range.start(), range.end(), name)
                    .is_none()
                {
                    self.status
                        .warn(texts::text("sections.no_room").to_string());
                }
            }
        }
    }

    fn default_section_name(&self) -> String {
        texts::fill(
            "sections.default_name",
            &[("n", &(self.sections.list.len() + 1))],
        )
    }

    /// One undo step if `change` alters section `id`; none for a missing section or no change.
    fn edit_section(&mut self, id: u64, change: impl FnOnce(&mut Section)) {
        let Some(old) = self.sections.list.iter().find(|s| s.id == id) else {
            return;
        };
        let mut new = old.clone();
        change(&mut new);
        if new == *old || self.refuse_if_held(PieceName::Song) {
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
