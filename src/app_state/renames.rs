//! The in-place rename boxes: a track's name, a library MIDI or Automation row, a
//! clip's popup, a sample file or library. Written by the rename starters (menus, F2)
//! and the Browser and Tracks panes that draw and confirm them. Also the editors' Name
//! fields' typed text, which an editor's close commits (`SlimphonicApp::commit_typed_name`).

use crate::{ui, ClipRef};
use eframe::egui;
use std::path::PathBuf;

pub(crate) struct Renames {
    /// In-place rename of a track's name, by track id (an index would
    /// need remapping on every reorder and removal).
    pub(crate) track_rename: ui::InlineRename<u64>,
    /// The tracks a menu Rename renames together (the selection it was
    /// opened on); empty for a single-track rename.
    pub(crate) track_rename_group: Vec<u64>,
    /// Inline rename of a library MIDI clip's Browser row, by id.
    pub(crate) midi_rename: ui::InlineRename<u64>,
    /// Inline rename of an Automation browser row.
    pub(crate) automation_rename: ui::InlineRename<u64>,
    /// The clip rename popup (a placed instance's rename click or F2 /
    /// Ctrl+R, a Browser sample clip's Rename); renames the library entry.
    pub(crate) clip_rename: ui::InlineRename<ClipRef>,
    /// The screen rect of the placement `clip_rename` was opened on: the
    /// popup sits just above it. `None` opens it at its default spot.
    pub(crate) clip_rename_anchor: Option<egui::Rect>,
    /// The Browser's group of sample clips named alike being renamed in its row, by stem.
    pub(crate) sample_group_rename: ui::InlineRename<String>,
    /// The section name field (a section's rename, or the loop area's new section), and the
    /// screen rect it sits at: the section's bar or the loop area in the ruler.
    pub(crate) section_name: ui::InlineRename<crate::app_state::SectionName>,
    pub(crate) section_name_anchor: Option<egui::Rect>,
    /// That field's title: "New Section" while one is made, else "Rename Section".
    pub(crate) section_name_title: &'static str,
    /// The sample file or folder being renamed inline (confirming renames
    /// it on disk).
    pub(crate) sample_rename: ui::InlineRename<PathBuf>,
    /// A sample library's display name being renamed inline, by root.
    pub(crate) sample_library_rename: ui::InlineRename<PathBuf>,
    /// What the editors' Name fields hold typed, for an editor closing mid-edit.
    pub(crate) typed_names: ui::widgets::TypedNames,
}

impl Renames {
    pub(crate) fn new(ctx: &egui::Context) -> Self {
        Self {
            track_rename: Default::default(),
            track_rename_group: Vec::new(),
            midi_rename: Default::default(),
            automation_rename: Default::default(),
            clip_rename: Default::default(),
            clip_rename_anchor: None,
            sample_group_rename: Default::default(),
            section_name: Default::default(),
            section_name_anchor: None,
            section_name_title: "",
            sample_rename: Default::default(),
            sample_library_rename: Default::default(),
            typed_names: ui::widgets::TypedNames::new(ctx),
        }
    }
}
