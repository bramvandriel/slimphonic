//! The GUI, split by panel: each submodule owns one region of the
//! four-panel layout (see the crate-level doc in `main.rs`) plus whatever
//! drawing helpers only that panel needs. Shared model types (`Channel`,
//! `RouteTarget`, `DragPayload`, ...) and cross-panel widgets (`knob_ui`,
//! `row_frame`, ...) stay in `main.rs`, visible here without qualification
//! since every module below is a descendant of the crate root.

mod top_bar;
mod file_browser;
mod mixer;
mod channels;
mod effects_ui;

pub(crate) use channels::{apply_timeline_pan, apply_timeline_zoom, draw_playhead, TimelineView};
pub(crate) use file_browser::{FileBrowser, LeftTab};
pub(crate) use top_bar::FolderPicker;
