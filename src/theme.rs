//! Central color palette, loaded once from `config/palette.json` (a plain
//! JSON file of `#RRGGBB` hex strings) so every hand-picked accent color in
//! the GUI — the playhead, clip fills, mute/record highlights, the
//! drag-and-drop highlight — lives in one editable place instead of
//! scattered through draw calls. To re-theme the app, edit that file and
//! rebuild.
//!
//! Also builds this app's two `egui::Visuals` — [`daw_visuals`] (applied
//! once, globally, in `main`'s `app_creator`) and [`plugin_visuals`] (applied
//! as a nested `ui.scope` override around just a host-drawn plugin panel's
//! own content — see `ui/effects_ui.rs`'s effect/instrument editor viewports)
//! — so every stock egui widget (buttons, panels, sliders, the plain
//! `Frame`-based chrome) re-skins from these same `palette.json` tokens too,
//! not just the hand-picked accent colors above. Hand-painted widgets that
//! read colors directly (knobs, `ui/widgets.rs`'s other bespoke controls)
//! are deliberately left alone — they're a different, more involved kind of
//! "theme," out of scope here.

use std::sync::OnceLock;

use eframe::egui::{self, Color32};
use serde::Deserialize;

const PALETTE_JSON: &str = include_str!("../config/palette.json");

#[derive(Deserialize)]
struct RawPalette {
    playhead: String,
    clip_fill: String,
    clip_text: String,
    mute_active: String,
    record_active: String,
    status_error: String,
    drag_drop_highlight: String,
    waveform_selected: String,
    active_note: String,
    midi_clip_fill: String,
    selected_note: String,
    ghost_note: String,
    loop_point: String,

    daw_panel_fill: String,
    daw_window_fill: String,
    daw_accent: String,

    plugin_panel_fill: String,
    plugin_window_fill: String,
    plugin_pane_fill: String,
    plugin_pane_stroke: String,
    plugin_accent: String,
}

pub struct Palette {
    pub playhead: Color32,
    pub clip_fill: Color32,
    pub clip_text: Color32,
    pub mute_active: Color32,
    pub record_active: Color32,
    pub status_error: Color32,
    pub drag_drop_highlight: Color32,
    pub waveform_selected: Color32,
    pub active_note: Color32,
    pub midi_clip_fill: Color32,
    pub selected_note: Color32,
    pub ghost_note: Color32,
    pub loop_point: Color32,

    pub daw_panel_fill: Color32,
    pub daw_window_fill: Color32,
    pub daw_accent: Color32,

    pub plugin_panel_fill: Color32,
    pub plugin_window_fill: Color32,
    pub plugin_pane_fill: Color32,
    pub plugin_pane_stroke: Color32,
    pub plugin_accent: Color32,
}

fn hex_to_color32(hex: &str) -> Color32 {
    let hex = hex.trim_start_matches('#');
    let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(255);
    let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
    let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(255);
    Color32::from_rgb(r, g, b)
}

fn load() -> Palette {
    let raw: RawPalette =
        serde_json::from_str(PALETTE_JSON).expect("config/palette.json is malformed");
    Palette {
        playhead: hex_to_color32(&raw.playhead),
        clip_fill: hex_to_color32(&raw.clip_fill),
        clip_text: hex_to_color32(&raw.clip_text),
        mute_active: hex_to_color32(&raw.mute_active),
        record_active: hex_to_color32(&raw.record_active),
        status_error: hex_to_color32(&raw.status_error),
        drag_drop_highlight: hex_to_color32(&raw.drag_drop_highlight),
        waveform_selected: hex_to_color32(&raw.waveform_selected),
        active_note: hex_to_color32(&raw.active_note),
        midi_clip_fill: hex_to_color32(&raw.midi_clip_fill),
        selected_note: hex_to_color32(&raw.selected_note),
        ghost_note: hex_to_color32(&raw.ghost_note),
        loop_point: hex_to_color32(&raw.loop_point),

        daw_panel_fill: hex_to_color32(&raw.daw_panel_fill),
        daw_window_fill: hex_to_color32(&raw.daw_window_fill),
        daw_accent: hex_to_color32(&raw.daw_accent),

        plugin_panel_fill: hex_to_color32(&raw.plugin_panel_fill),
        plugin_window_fill: hex_to_color32(&raw.plugin_window_fill),
        plugin_pane_fill: hex_to_color32(&raw.plugin_pane_fill),
        plugin_pane_stroke: hex_to_color32(&raw.plugin_pane_stroke),
        plugin_accent: hex_to_color32(&raw.plugin_accent),
    }
}

static PALETTE: OnceLock<Palette> = OnceLock::new();

pub fn palette() -> &'static Palette {
    PALETTE.get_or_init(load)
}

// ============================================================
// egui::Visuals — one for the DAW's own chrome, one for a host-drawn
// plugin panel's own content. Both start from `egui::Visuals::dark()`
// (so anything not explicitly overridden below keeps egui's own
// sensible dark-theme default) and only retouch the handful of fields
// this app's stock-widget chrome actually shows: panel/window
// background, the "noninteractive" fill/stroke `ui/widgets.rs::
// styled_pane` reads for its own box background (deliberately given a
// different value than `panel_fill` here, so a pane still reads as a
// raised box sitting on the panel behind it — stock `Visuals::dark()`
// sets them equal), and the selection/hyperlink accent.
// ============================================================

fn build_visuals(
    panel_fill: Color32,
    window_fill: Color32,
    pane_fill: Color32,
    pane_stroke: Color32,
    accent: Color32,
) -> egui::Visuals {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = panel_fill;
    visuals.window_fill = window_fill;
    visuals.widgets.noninteractive.bg_fill = pane_fill;
    visuals.widgets.noninteractive.weak_bg_fill = pane_fill;
    visuals.widgets.noninteractive.bg_stroke.color = pane_stroke;
    visuals.selection.bg_fill = accent;
    visuals.hyperlink_color = accent;
    visuals
}

static DAW_VISUALS: OnceLock<egui::Visuals> = OnceLock::new();
static PLUGIN_VISUALS: OnceLock<egui::Visuals> = OnceLock::new();

/// The DAW's own chrome (top bar, browser, tracks, mixer, the bottom
/// panel's wrapper bars) — set once, globally, via `ctx.set_visuals` in
/// `main`'s `app_creator`.
pub fn daw_visuals() -> egui::Visuals {
    DAW_VISUALS
        .get_or_init(|| {
            let p = palette();
            build_visuals(
                p.daw_panel_fill,
                p.daw_window_fill,
                p.daw_panel_fill,
                Color32::from_gray(60),
                p.daw_accent,
            )
        })
        .clone()
}

/// A host-drawn plugin panel's own content — a bundled effect/
/// instrument's dedicated `*_ui.rs` panel, the generic param-slider
/// fallback, or a third-party plugin's own "Generic" tab. Applied as a
/// nested `ui.scope(|ui| ui.set_visuals(theme::plugin_visuals()))`
/// around just that content (see `ui/effects_ui.rs`'s effect/instrument
/// editor viewports) — never globally, so the DAW's own chrome and a
/// third-party plugin's real embedded "Native" GUI (outside egui
/// entirely — see `embedded_gui.rs`) are unaffected.
pub fn plugin_visuals() -> egui::Visuals {
    PLUGIN_VISUALS
        .get_or_init(|| {
            let p = palette();
            build_visuals(
                p.plugin_panel_fill,
                p.plugin_window_fill,
                p.plugin_pane_fill,
                p.plugin_pane_stroke,
                p.plugin_accent,
            )
        })
        .clone()
}
