//! The GUI, split by panel: each submodule owns one region of the
//! four-panel layout (see the crate-level doc in `main.rs`) plus whatever
//! drawing helpers only that panel needs. Shared model types (`Track`,
//! `RouteTarget`, `DragPayload`, ...) and generic layout helpers
//! (`row_frame`, ...) stay in `main.rs`, visible here without
//! qualification since every module below is a descendant of the crate
//! root; the knob widgets (`widgets/`) and timeline/ruler/playhead
//! cluster (`timeline.rs`) get their own files instead, both shared
//! across several panels (and, for the timeline cluster, `piano_roll.rs`
//! too) rather than belonging to any one of them.

mod about_dialog;
mod arpeggiatore_ui;
pub(crate) mod audio_input_ui;
mod audio_load;
pub(crate) mod automation_targets_ui;
pub(crate) mod automation_ui;
pub(crate) mod bus_window;
mod chorus_ui;
mod compressor_ui;
pub(crate) mod controls_ui;
mod deesser_ui;
mod delay_ui;
pub(crate) mod drumkit_ui;
pub(crate) mod editor_profile;
pub(crate) mod effects_ui;
pub(crate) mod export_ui;
mod file_browser;
mod flanger_ui;
mod gate_ui;
pub(crate) mod generator_ui;
pub(crate) mod groovebox_ui;
pub(crate) mod icons;
pub(crate) mod input_source_ui;
pub(crate) mod lfo_macher_ui;
mod library_dialog;
mod limiter_ui;
pub(crate) mod link_ui;
pub(crate) mod links_ui;
pub(crate) mod list_click;
mod luthier_ui;
mod meter_bridge_ui;
mod missing_plugin_ui;
pub(crate) mod missing_plugins_dialog;
mod mixer;
pub(crate) mod pace;
pub(crate) mod people_ui;
mod phaser_ui;
mod piano_ui;
pub(crate) mod point_menu;
mod soundfont_ui;
mod stereo_imager_ui;
mod sweep_panel;
pub(crate) mod versions_ui;
mod winds_ui;
pub(crate) use mixer::MasterMeterState;
pub(crate) mod online_libraries_ui;
pub(crate) mod panel_probe;
pub(crate) mod parametric_eq_ui;
pub(crate) mod play_helpers_ui;
pub(crate) mod plugin_facts;
mod plugin_manager;
mod preset_picker;
pub(crate) mod preset_ui;
mod reverb_ui;
pub(crate) mod sampler_ui;
mod saturation_ui;
mod schrittmacher_ui;
mod timeline;
mod top_bar;
pub(crate) mod tracks;
mod transient_shaper_ui;
mod triadic_synth_ui;
pub(crate) mod tutorial_ui;
pub(crate) mod ui_scale;
mod web_inspector;
mod web_tab;
pub(crate) mod welcome_dialog;
pub(crate) mod widgets;
pub(crate) mod window_placement;
mod wrapper_overlay;
mod wummsgeber_ui;
mod zuiver_ui;

pub(crate) use file_browser::{
    files_under, first_preset, fragment_reason, is_drum, read_sound_font, sf2_presets, top_reaching,
};
pub(crate) use file_browser::{
    remap_path, BrowserFilters, BrowserSelection, FileBrowser, LeftTab, SampleDirCache,
    SampleLibrary,
};
pub(crate) use library_dialog::LibraryDialog;
#[cfg(test)]
mod button_audit;
#[cfg(test)]
mod misdrop_tests;
#[cfg(test)]
mod quiet_frame_tests;
#[cfg(test)]
pub(crate) mod test_geometry;
#[cfg(test)]
pub(crate) use timeline::RangeGesture;
pub(crate) use timeline::{
    apply_timeline_pan, apply_timeline_zoom, clipboard_events, draw_beat_grid,
    draw_horizontal_scrollbar, draw_playhead, draw_ruler, grid_division_combo, grid_snap_controls,
    key_zoom_factor, middle_drag, non_primary_button_held, paint_pinned_handle, pinned_handle,
    preserve_zoom_across_resize, zoom_area, zoom_span_around_centre, RulerCtx, RulerOutput,
    TimelineView, OVERSCROLL_BARS,
};
pub(crate) use top_bar::FolderPicker;
pub(crate) use web_tab::WebTabState;
pub(crate) use widgets::{
    apply_menu_style, pill_button, pill_button_enabled, pill_cycle, pill_toggle, shortcuts_window,
    ShortcutGroups,
};
pub(crate) use widgets::{
    draw_drag_ghost, flat_field, picker_popup, CutLine, InlineRename, SelectBox,
};
// Most `widgets` items are reached by sibling `ui` submodules directly
// (`super::widgets::{...}`) rather than through this re-export —
// `KnobSize`/`KnobFormat`/`HOST_PERCENT_FORMAT`/`percent_of_control` are
// the ones also needed from outside `ui` (`parameters.rs`, alongside
// `LeftTab` above), so those get re-exported too.
pub(crate) use widgets::{
    confirm_modal, percent_of_control, KnobFormat, KnobSize, BIPOLAR_PAN_FORMAT, HOST_PAN_FORMAT,
    HOST_PERCENT_FORMAT,
};
// Every control's knob taper, from the panel that draws it, seeded when
// a plugin loads (`app_tracks.rs`).
pub(crate) use effects_ui::seed_control_tapers;
// Which bundled instrument a plugin id names.
pub(crate) use effects_ui::BundledInstrumentKind;
// The instrument editor's view choice, checked by the swap tests.
#[cfg(test)]
pub(crate) use effects_ui::instrument_editor_view;
