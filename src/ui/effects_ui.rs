//! The Filters & Effects pane (the selected track's or Master's chain
//! plus a read-only routing summary; routing management is the Mixer's
//! job), the effect-chain widget, and every instrument/effect editor
//! pop-out window. The knob-cluster helpers live in `ui/widgets/`.

mod chain_pane;
mod effect_window;
mod generic_panel;
mod header_controls;
mod instrument_panels;
mod instrument_window;
mod native_gui_service;
mod source_pickers;
mod wrapper_bar;

use crate::app_missing::{MissingAction, MissingTarget};
use crate::app_undo::EffectStep;
use crate::effects::SlotInput;
use crate::lock::LockIgnorePoison;
use crate::ui::icons;
use crate::web_catalog::manifest::Catalog;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use eframe::egui;

use super::list_click::list_click;
use super::missing_plugin_ui::{missing_menu_items, missing_panel, missing_slot_body};
use super::plugin_facts::{draw_facts_line, plugin_facts, PluginFacts};
use super::tracks::{select_or_open, track_color, SelectOpen};
use super::widgets::{
    adsr_cluster_format, adsr_indices, commit_control_edit, effect_slot_curve_strip,
    knob_control_ui_with_popups, knob_took_right_click, picker_popup, right_aligned_knob,
    tab_strip_styled, KnobFormat, KnobPopups, KnobSize, TabStyle, TAB_STRIP_HEIGHT,
    TAB_STROKE_WIDTH,
};
use super::window_placement::{EditorWindow, WindowPlacements};
use super::wrapper_overlay::{BarLayer, PickerItem};
use crate::clap_host::ClapMenuItem;
use crate::param_undo::{GestureInput, ParamUndo};
use crate::{
    blend_color, effects, parameters, theme, truncate_label, AnyPluginInfo, DragPayload,
    InstrumentHandle, InstrumentSlot, RouteTarget, SlimphonicApp,
};

pub(crate) use chain_pane::{effects_pane_height, instrument_editor_view};
#[cfg(test)]
pub(crate) use effect_window::feed_effect_wrapper_keys;
#[cfg(test)]
pub(crate) use instrument_panels::assert_drawn_tapers_match_panel_formats;
pub(crate) use instrument_panels::{
    panel_knob_formats, seed_control_tapers, BundledInstrumentKind,
};
pub(crate) use native_gui_service::repaint_delay_for;
pub(super) use native_gui_service::{
    draw_native_gui_or_fallback, plugin_wrapper_builder, PluginGuiAccess,
};
pub(crate) use source_pickers::offers;
pub(crate) use wrapper_bar::wrapper_first_tab;
pub(super) use wrapper_bar::{wrapper_bar_panel, wrapper_bar_strip, CENTRAL_PANEL_MARGIN};

use chain_pane::*;
#[cfg(test)]
use effect_window::*;
use generic_panel::*;
use header_controls::*;
use instrument_panels::*;
use native_gui_service::*;
use source_pickers::*;
use wrapper_bar::*;

fn effect_viewport_id(slot_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("effect_editor", slot_id))
}

/// The empty Filters & Effects pane's hint while an Automation track,
/// which holds no effects, is selected.
const AUTOMATION_SELECTED_HINT: &str = "Automation tracks hold no effects: select another track.";

/// The accent of an effect slot's owner: the owning track's colour (the
/// colour of its name pill), or the theme's selection accent for Master's
/// chain, which has no colour of its own. The slot in the Filters &
/// Effects pane and the slot's editor window both use it, so the window
/// shows whose effect it is. An instrument's wrapper uses its track's
/// colour the same way.
pub(crate) fn effect_owner_accent(
    track: Option<&crate::Track>,
    visuals: &egui::Visuals,
) -> egui::Color32 {
    track.map(track_color).unwrap_or(visuals.selection.bg_fill)
}

/// Folds this frame's panel edits into the editor window's own undo
/// history (`param_undo`), from that window's own input.
fn observe_param_edits(
    ctx: &egui::Context,
    undo: &mut ParamUndo,
    before: &[f32],
    controls: &[effects::EffectControl],
) {
    if undo.observe(before, controls, GestureInput::from_ctx(ctx)) {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
            crate::param_undo::SCROLL_SETTLE_SECS,
        ));
    }
}

/// The instrument editor window's `PresetHost`: the instrument's
/// `clap.state` through its main-thread half (`TrackHandle::with_clap_
/// main_thread`, never the audio lock), and what the preset bar did this
/// frame, read back by the window afterwards.
pub(super) struct InstrumentPresetHost<'a> {
    track: &'a crate::audio::TrackHandle,
    /// The callback's heartbeat, so a state save waits for pending param
    /// changes to reach the plugin; `None` with no stream.
    heartbeat: Option<&'a std::sync::atomic::AtomicU64>,
    pub(super) replaced: std::cell::RefCell<Option<Vec<u8>>>,
    /// The preset bar's state a load or Init replaced this frame.
    pub(super) bar_replaced: std::cell::RefCell<Option<super::preset_ui::BarSnapshot>>,
    /// The editor window's context, where the preset bar keeps its state.
    ctx: egui::Context,
    pub(super) status: std::cell::RefCell<Option<String>>,
}

impl<'a> InstrumentPresetHost<'a> {
    pub(super) fn new(
        track: &'a crate::audio::TrackHandle,
        heartbeat: Option<&'a std::sync::atomic::AtomicU64>,
        ctx: &egui::Context,
    ) -> Self {
        Self {
            track,
            heartbeat,
            replaced: Default::default(),
            bar_replaced: Default::default(),
            ctx: ctx.clone(),
            status: Default::default(),
        }
    }
}

impl crate::param_undo::StateAccess for InstrumentPresetHost<'_> {
    fn save_state(&self) -> Option<Vec<u8>> {
        // Presets and editor undo carry a `clap.state` (`presets::
        // preset_carries_state`), CLAP's alone.
        match self.track.save_instrument_state(self.heartbeat)? {
            crate::plugin_source::SavedPluginState::Clap(bytes) => Some(bytes),
            _ => None,
        }
    }

    fn load_state(&self, bytes: &[u8]) -> bool {
        self.track
            .with_clap_main_thread(|main| main.load_state(bytes))
            .unwrap_or(false)
    }

    fn note_user_state_load(&self) {
        self.track
            .with_clap_main_thread(|main| main.note_user_state_load());
    }

    fn bar_snapshot(&self) -> super::preset_ui::BarSnapshot {
        super::preset_ui::bar_snapshot(&self.ctx)
    }

    fn restore_bar(&self, snapshot: &super::preset_ui::BarSnapshot) {
        super::preset_ui::restore_bar(&self.ctx, snapshot);
    }
}

impl super::preset_ui::PresetHost for InstrumentPresetHost<'_> {
    fn init_state(&self) -> Option<Vec<u8>> {
        self.track
            .with_clap_main_thread(|main| main.init_state().map(<[u8]>::to_vec))
            .flatten()
    }

    fn state_replaced(&self, before: Vec<u8>) {
        self.replaced.borrow_mut().get_or_insert(before);
    }

    fn bar_replaced(&self, before: super::preset_ui::BarSnapshot) {
        self.bar_replaced.borrow_mut().get_or_insert(before);
    }

    fn report(&self, message: String) {
        *self.status.borrow_mut() = Some(message);
    }

    fn missing_files(&self) -> Vec<String> {
        self.track
            .with_clap_main_thread(|main| main.unloaded_drum_pads())
            .unwrap_or_default()
            .into_iter()
            .map(|(pad, path)| format!("pad {}: {path}", pad + 1))
            .collect()
    }
}

/// Turns drained `clap.undo` host callbacks into `SlimphonicApp` undo
/// actions; collected while `self.tracks`/`self.audio` are borrowed and
/// applied here afterwards. A `BeginChange` takes the checkpoint before the
/// edit, so the `ChangeMade` that closes the pair adds none; a `ChangeMade`
/// without a `BeginChange` pushes one now, after the edit already landed (a
/// named limitation).
fn apply_undo_events(app: &mut SlimphonicApp, events: Vec<crate::clap_host::PendingUndoEvent>) {
    use crate::clap_host::PendingUndoEvent;
    for event in events {
        match event {
            PendingUndoEvent::BeginChange => {
                app.push_app_undo();
                app.plugin_change_open = true;
            }
            PendingUndoEvent::CancelChange => {
                if std::mem::take(&mut app.plugin_change_open) {
                    app.cancel_pending_undo();
                }
            }
            PendingUndoEvent::ChangeMade => {
                if !std::mem::take(&mut app.plugin_change_open) {
                    app.push_app_undo();
                }
            }
            PendingUndoEvent::RequestUndo => app.undo(),
            PendingUndoEvent::RequestRedo => app.redo(),
        }
    }
}

/// Every effect-chain slot box is this size regardless of content: a
/// slot with more parameters than fit scrolls rather than growing.
const EFFECT_SLOT_WIDTH: f32 = 150.0;
const EFFECT_SLOT_HEIGHT: f32 = 130.0;
/// Vertical budget of the name+Bypass row and separator, so the
/// parameter `ScrollArea`'s `max_height` agrees with them.
const EFFECT_SLOT_HEADER_HEIGHT: f32 = 34.0;
/// Height of the instrument-editor wrapper's top bar: a tab strip plus the bar frame's
/// vertical margins (`wrapper_bar_frame`: 4 above, 2 below), so the tabs get the Browser's
/// height — see `draw_instrument_windows`.
const WRAPPER_BAR_HEIGHT: f32 = TAB_STRIP_HEIGHT + 6.0;
/// The gap between the bar's groups (strip, sidechain, preset, undo): no separator lines,
/// the touching tabs and their baseline already read as the bar's edge.
pub(super) const WRAPPER_BAR_GAP: f32 = 10.0;

/// The app's own in-flight Browser-pane sample drag, as seen from *any*
/// instrument editor's own separate OS viewport — reconstructed by the
/// per-track loop below (`root_global_cursor_pos`/`root_drag_released`)
/// from the ROOT window's own authoritative pointer state, not read
/// from a given editor's own `ctx.input()`. Confirmed live (with a
/// diagnostic overlay on both sides, during the Drum Kit case this was
/// first built for) that an editor window's own pointer state is
/// useless for a drag that started elsewhere: the press landed in the
/// Browser pane's own, separate OS window, and X11's implicit pointer
/// grab keeps routing every subsequent motion and the eventual release
/// to *that* window for the rest of the gesture — the editor window
/// observes none of it, so `ctx.input(|i| i.pointer.hover_pos()/
/// primary_down())` there just stay frozen at whatever they were the
/// instant before the drag began. A genuine OS-level file drop (from
/// the system's own file manager) is unaffected and still read straight
/// off the editor's own `ctx.input()`: XDND actually targets whichever
/// window the file is currently over, unlike this app-internal drag.
#[derive(Clone, Copy)]
pub(crate) struct AppDrag<'a> {
    pub path: &'a Path,
    /// The drag's current position in this viewport's own local
    /// coordinates, computed by the caller as `root_global_cursor_pos -
    /// this_viewport_outer_rect.min` — `None` until the caller has
    /// learned both.
    pub local_pos: Option<egui::Pos2>,
    /// Whether the ROOT window's own pointer was released this frame.
    pub released: bool,
}

/// The ROOT window's pointer in screen space, from its content rect (not the decorated outer
/// rect). The X11 implicit grab ends on release and `hover_pos()` can go `None` on exactly
/// that frame, when the drop needs it, so the last known position is cached every frame and
/// used when the release frame has none.
pub(crate) fn root_global_cursor_pos(ctx: &egui::Context) -> Option<egui::Pos2> {
    let released = ctx.input(|i| i.pointer.any_released());
    let fresh = ctx.input(|i| i.viewport().inner_rect).and_then(|rect| {
        ctx.input(|i| i.pointer.hover_pos())
            .map(|local| rect.min + local.to_vec2())
    });
    let id = egui::Id::new("root_global_cursor_pos_last_known");
    if let Some(pos) = fresh {
        ctx.memory_mut(|m| m.data.insert_temp(id, pos));
        Some(pos)
    } else if released {
        ctx.memory(|m| m.data.get_temp::<egui::Pos2>(id))
    } else {
        None
    }
}

/// Where an instrument editor's content sits on screen, as its own viewport pass last saw
/// it: remembered here because the ROOT pass draws the Tracks pane before the editors.
fn editor_inner_rect_id(viewport: egui::ViewportId) -> egui::Id {
    egui::Id::new("editor_inner_rect").with(viewport)
}

pub(crate) fn editor_inner_rect(
    ctx: &egui::Context,
    viewport: egui::ViewportId,
) -> Option<egui::Rect> {
    ctx.memory(|m| {
        m.data
            .get_temp::<egui::Rect>(editor_inner_rect_id(viewport))
    })
}

/// Whether a drag at `cursor` (screen space) is over one of the open editor windows'
/// content rects. The X11 grab routes the whole gesture, release included, to the ROOT
/// window, so the Tracks pane still sees the cursor "over" a lane that an editor window
/// covers; the editor resolves the drop itself, so the pane must neither light up nor accept
/// it.
pub(crate) fn drop_claimed_by_viewport(
    cursor: Option<egui::Pos2>,
    editor_inner_rects: impl IntoIterator<Item = egui::Rect>,
) -> bool {
    cursor.is_some_and(|c| editor_inner_rects.into_iter().any(|r| r.contains(c)))
}

impl crate::SlimphonicApp {
    /// True while a Browser sample drag is over an open instrument editor window: computed
    /// once per frame before the Tracks pane draws, which then ignores the pointer.
    pub(crate) fn wav_drop_claimed_by_editor(&self, ctx: &egui::Context) -> bool {
        if !matches!(self.dragging, Some(DragPayload::Wav(_))) {
            return false;
        }
        let rects = self
            .tracks
            .iter()
            .filter(|t| t.view.show_editor)
            .filter_map(|t| editor_inner_rect(ctx, t.editor_viewport_id()));
        drop_claimed_by_viewport(root_global_cursor_pos(ctx), rects)
    }
}

/// Test-only: keep on one core tests.
#[cfg(test)]
mod keep_on_one_core_tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "native_gui_live_tests.rs"]
mod native_gui_live_tests;

#[cfg(test)]
#[path = "effect_drop_tests.rs"]
mod effect_drop_tests;

/// Test-only: effect owner accent tests.
#[cfg(test)]
mod effect_owner_accent_tests;

/// Test-only: native gui service tests.
#[cfg(test)]
mod native_gui_service_tests;

/// Test-only: sidechain picker tests.
#[cfg(test)]
mod sidechain_picker_tests;

/// "plugin error (processing stopped)" while the plugin's `process`
/// reports `CLAP_PROCESS_ERROR` (a bundled plugin does so for good after a
/// panic; its audio is silenced).
fn draw_plugin_error(ui: &mut egui::Ui, readouts: &crate::plugin_readouts::PluginReadouts) {
    if readouts.process_failed() {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "plugin error (processing stopped)",
        );
    }
}

/// Test-only: knob taper tests.
#[cfg(test)]
mod knob_taper_tests;

/// Test-only: generic control row tests.
#[cfg(test)]
mod generic_control_row_tests;

/// Test-only: undo event tests.
#[cfg(test)]
mod undo_event_tests;

/// The generic panel's rows against the test probe, which declares one
/// parameter per flag and an enum in `Probe/…` modules.
#[cfg(test)]
mod generic_control_list_tests;

/// Test-only: editor retry tests.
#[cfg(test)]
mod editor_retry_tests;

/// Test-only: wrapper bar tests.
#[cfg(test)]
mod wrapper_bar_tests;

/// Test-only: header knob tests.
#[cfg(test)]
mod header_knob_tests;

/// The one generic panel: parameter order, no name-matched widgets.
#[cfg(test)]
mod generic_panel_tests;

/// Bram's 2026-10-10 wrapper requests: one tab rule for both wrappers, no Bypass in the effect
/// wrapper, a radio for the slot's Bypass, and a plain, right-aligned Generic list.
#[cfg(test)]
mod wrapper_consistency_tests;

/// One wrapper bar on every tab; Claim MIDI and the keyboard pane on an instrument's Generic tab.
#[cfg(test)]
mod wrapper_one_bar_tests;

/// Test-only: many params tests.
#[cfg(test)]
mod many_params_tests;

/// Test-only: mini curve slot tests.
#[cfg(test)]
mod mini_curve_slot_tests;

/// Test-only: external window button tests.
#[cfg(test)]
mod external_window_button_tests;

/// Test-only: gui scale tests.
#[cfg(test)]
mod gui_scale_tests;

/// Test-only: chain power toggle tests.
#[cfg(test)]
mod chain_power_toggle_tests;
/// Open wrappers hide while a modal dialog shows in the main window.
#[cfg(test)]
mod wrapper_modal_hide_tests;
