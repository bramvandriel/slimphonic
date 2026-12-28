//! The central color palette, loaded once from `config/palette.json`
//! (`#RRGGBB` strings), so every accent color lives in one editable
//! place. Also builds the two `egui::Visuals`: [`daw_visuals`] (global)
//! and [`plugin_visuals`] (a nested scope around a host-drawn plugin
//! panel), so stock egui widgets re-skin from the same tokens.
//! Hand-painted widgets that read colors directly are left alone.

use std::sync::OnceLock;

use eframe::egui::{self, Color32};
use serde::Deserialize;

const PALETTE_JSON: &str = include_str!("../config/palette.json");

#[derive(Deserialize)]
struct RawPalette {
    playhead: String,
    clip_fill: String,
    clip_fill_off_key: String,
    clip_text: String,
    clip_name: String,
    mute_active: String,
    record_active: String,
    status_error: String,
    status_warn: String,
    drag_drop_highlight: String,
    waveform_selected: String,
    midi_clip_fill: String,
    selection_stroke: String,
    selection_fill: String,
    ghost_note: String,
    loop_point: String,
    onset_tick: String,
    play_marker: String,
    slice_manual: String,
    tracks_separator: String,

    daw_panel_fill: String,
    daw_window_fill: String,
    daw_accent: String,

    plugin_panel_fill: String,
    plugin_window_fill: String,
    pane_fill: String,
    plugin_pane_stroke: String,
}

pub struct Palette {
    pub playhead: Color32,
    pub clip_fill: Color32,
    /// A piano-roll note whose pitch is outside the project's key: `clip_fill` duller and
    /// greyer at about its lightness, so velocity shading reads alike.
    pub clip_fill_off_key: Color32,
    pub clip_text: Color32,
    /// A clip's name on its solid box: black, clear of the white notes and waveform.
    pub clip_name: Color32,
    pub mute_active: Color32,
    /// Mute lit by someone else's Solo: `mute_active` at 0.6 lightness.
    pub mute_by_solo: Color32,
    pub record_active: Color32,
    pub status_error: Color32,
    pub status_warn: Color32,
    pub drag_drop_highlight: Color32,
    pub waveform_selected: Color32,
    pub midi_clip_fill: Color32,
    /// The bright 1 px outline of a selected clip or note.
    pub selection_stroke: Color32,
    /// The muted fill of a selected note, its velocity bar and the selected EQ band.
    pub selection_fill: Color32,
    pub ghost_note: Color32,
    pub loop_point: Color32,
    /// The Sampler's detected onsets: their ticks while a marker is dragged, their strength
    /// marks in the Slicer's Onsets method, and the Slicer's computed slice lines.
    pub onset_tick: Color32,
    /// The Sampler's Play Start and Play End markers.
    pub play_marker: Color32,
    /// The Slicer's manual slice lines, the user's own points beside the computed ones.
    pub slice_manual: Color32,
    /// The Tracks pane's header/lane split (`ui::tracks`).
    pub tracks_separator: Color32,

    pub daw_panel_fill: Color32,
    pub daw_window_fill: Color32,
    pub daw_accent: Color32,

    pub plugin_panel_fill: Color32,
    pub plugin_window_fill: Color32,
    pub pane_fill: Color32,
    pub plugin_pane_stroke: Color32,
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
    let mute_active = hex_to_color32(&raw.mute_active);
    Palette {
        playhead: hex_to_color32(&raw.playhead),
        clip_fill: hex_to_color32(&raw.clip_fill),
        clip_fill_off_key: hex_to_color32(&raw.clip_fill_off_key),
        clip_text: hex_to_color32(&raw.clip_text),
        clip_name: hex_to_color32(&raw.clip_name),
        mute_active,
        // Derived, not a second hex, so the pair cannot drift apart.
        mute_by_solo: crate::name_color::scale_lightness(mute_active, 0.6),
        record_active: hex_to_color32(&raw.record_active),
        status_error: hex_to_color32(&raw.status_error),
        status_warn: hex_to_color32(&raw.status_warn),
        drag_drop_highlight: hex_to_color32(&raw.drag_drop_highlight),
        waveform_selected: hex_to_color32(&raw.waveform_selected),
        midi_clip_fill: hex_to_color32(&raw.midi_clip_fill),
        selection_stroke: hex_to_color32(&raw.selection_stroke),
        selection_fill: hex_to_color32(&raw.selection_fill),
        ghost_note: hex_to_color32(&raw.ghost_note),
        loop_point: hex_to_color32(&raw.loop_point),
        onset_tick: hex_to_color32(&raw.onset_tick),
        play_marker: hex_to_color32(&raw.play_marker),
        slice_manual: hex_to_color32(&raw.slice_manual),
        tracks_separator: hex_to_color32(&raw.tracks_separator),

        daw_panel_fill: hex_to_color32(&raw.daw_panel_fill),
        daw_window_fill: hex_to_color32(&raw.daw_window_fill),
        daw_accent: hex_to_color32(&raw.daw_accent),

        plugin_panel_fill: hex_to_color32(&raw.plugin_panel_fill),
        plugin_window_fill: hex_to_color32(&raw.plugin_window_fill),
        pane_fill: hex_to_color32(&raw.pane_fill),
        plugin_pane_stroke: hex_to_color32(&raw.plugin_pane_stroke),
    }
}

static PALETTE: OnceLock<Palette> = OnceLock::new();

pub fn palette() -> &'static Palette {
    PALETTE.get_or_init(load)
}

// Both visuals start from `Visuals::dark()` and retouch only the panel/
// window background, the "noninteractive" fill/stroke `styled_pane`
// reads (deliberately different from `panel_fill`, so a pane reads as a
// raised box), and the selection/hyperlink accent. `fg_stroke_accent`
// additionally drives every knob ring's rest/hover/drag color (and, by
// reading the same `widgets.inactive.fg_stroke` field, a pill button's
// unselected border) — `daw_visuals()` passes `None` so the DAW's own
// chrome keeps egui's plain default stroke color; `plugin_visuals()`
// passes `Some(accent)` so every plugin panel's knobs/pills read that
// plugin's own identity color instead.

fn build_visuals(
    panel_fill: Color32,
    window_fill: Color32,
    pane_fill: Color32,
    pane_stroke: Color32,
    accent: Color32,
    fg_stroke_accent: Option<Color32>,
) -> egui::Visuals {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = panel_fill;
    visuals.window_fill = window_fill;
    visuals.widgets.noninteractive.bg_fill = pane_fill;
    visuals.widgets.noninteractive.weak_bg_fill = pane_fill;
    visuals.widgets.noninteractive.bg_stroke.color = pane_stroke;
    visuals.selection.bg_fill = accent;
    visuals.hyperlink_color = accent;
    visuals.window_stroke.width = BORDER_WIDTH;
    // egui 0.33 made slider handles rounded rectangles; ours stay round.
    visuals.handle_shape = egui::style::HandleShape::Circle;
    visuals.selection.stroke.width = BORDER_WIDTH;
    for state in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        if state.bg_stroke.width > 0.0 {
            state.bg_stroke.width = BORDER_WIDTH;
        }
    }
    if let Some(fg) = fg_stroke_accent {
        // Plugin panels: labels as bright as a plain button's text (the
        // preset bar's Init/Load), readable on the grey panes.
        visuals.widgets.noninteractive.fg_stroke.color = plain_text_color();
        visuals.widgets.inactive.fg_stroke.color = fg;
        visuals.widgets.hovered.fg_stroke.color = fg;
        visuals.widgets.active.fg_stroke.color = fg;
    }
    visuals
}

/// egui's default light grey for a plain button's or label's text: the plugin panels'
/// labels, the preset bar and every text of the Generic tab.
pub fn plain_text_color() -> Color32 {
    egui::Visuals::dark().widgets.inactive.fg_stroke.color
}

/// A plugin wrapper's bar behind its tabs and buttons: the panes' own grey
/// (`pane_fill` in `config/palette.json`, the one setting for both).
pub fn wrapper_bar_fill() -> Color32 {
    palette().pane_fill
}

/// The width of every border: pane, field, clip and note outlines, knob rims, window frames.
/// A line that is not a border (curve, grid, playhead, cable) keeps its own width.
pub const BORDER_WIDTH: f32 = 1.0;

/// The corner radius of a clip, a lane, a waveform's box and the note strip under one.
pub const CLIP_RADIUS: f32 = 2.0;

static DAW_VISUALS: OnceLock<egui::Visuals> = OnceLock::new();

/// The DAW's own chrome, set once globally.
pub fn daw_visuals() -> egui::Visuals {
    DAW_VISUALS
        .get_or_init(|| {
            let p = palette();
            let mut visuals = build_visuals(
                p.daw_panel_fill,
                p.daw_window_fill,
                p.daw_panel_fill,
                Color32::from_gray(60),
                p.daw_accent,
                None,
            );
            // A selectable-button toggle's own selected-state text
            // (Snap, ...) otherwise uses
            // egui's own default pale ice-blue `selection.stroke`, which
            // read as washed-out against a saturated accent fill
            // (reported live, "must be white"); full white instead,
            // matching the fix applied to every custom-painted toggle
            // button (`widgets::daw_toggle_button`).
            visuals.selection.stroke.color = Color32::WHITE;
            visuals
        })
        .clone()
}

/// A host-drawn plugin panel's content, applied as a nested `ui.scope`
/// around just that content; a plugin's own native GUI is unaffected.
/// `accent` is that specific plugin instance's own identity color —
/// computed fresh by the caller every time, never cached: unlike
/// `daw_visuals()`, there's no one shared value to cache a `Visuals`
/// struct under, since every plugin instance/track has its own.
pub fn plugin_visuals(accent: Color32) -> egui::Visuals {
    let p = palette();
    build_visuals(
        p.plugin_panel_fill,
        p.plugin_window_fill,
        p.pane_fill,
        p.plugin_pane_stroke,
        accent,
        Some(accent),
    )
}

/// Whether `visuals` are a plugin panel's (`plugin_visuals`) and not the DAW's: only a plugin
/// panel's panel fill is `plugin_panel_fill`, which is how a shared widget tells them apart.
pub fn is_plugin_panel(visuals: &egui::Visuals) -> bool {
    visuals.panel_fill == palette().plugin_panel_fill
}

/// `accent` muted the way a track's row tints with its colour: 15 % of it
/// over the DAW's dark panel. A selected track row's background, and a
/// plugin pill's hover.
pub fn muted_accent(accent: Color32) -> Color32 {
    crate::blend_color(palette().daw_panel_fill, accent, 0.15)
}

/// The song's loop range's colours, all from the playhead's (the two
/// belong together, so changing the playhead colour changes these too):
/// the edges and handles in full, the ruler's band and the lanes' tint as
/// faint washes of it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LoopRangeColors {
    pub edge: Color32,
    pub band: Color32,
    pub tint: Color32,
}

impl LoopRangeColors {
    pub fn from_playhead(playhead: Color32) -> Self {
        Self {
            edge: playhead,
            band: playhead.gamma_multiply(0.30),
            tint: playhead.gamma_multiply(0.07),
        }
    }
}

/// The alpha of a section's wash under the clips of every lane: one number, to judge by eye.
pub const SECTION_TINT_ALPHA: u8 = 18;

/// A section's muted `color` as the faint wash the lanes carry under their clips.
pub fn section_tint(color: Color32) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), SECTION_TINT_ALPHA)
}

/// The Tracks ruler's second band: the song span an open piano roll's
/// play range runs through, under the loop band.
pub fn clip_range_band() -> Color32 {
    palette().daw_accent.gamma_multiply(0.35)
}

pub fn loop_range_colors() -> LoopRangeColors {
    LoopRangeColors::from_playhead(palette().playhead)
}

#[cfg(test)]
mod tests {
    use super::*;
    use palette::{IntoColor, Oklch, Srgb};

    fn oklch(c: Color32) -> Oklch {
        let srgb = Srgb::new(
            c.r() as f32 / 255.0,
            c.g() as f32 / 255.0,
            c.b() as f32 / 255.0,
        );
        srgb.into_color()
    }

    #[test]
    fn the_palette_carries_the_selection_pair_and_no_selected_note() {
        assert!(!PALETTE_JSON.contains("\"selected_note\""));
        assert_eq!(
            palette().selection_stroke,
            Color32::from_rgb(0xDC, 0xE6, 0xF0)
        );
        assert_eq!(
            palette().selection_fill,
            Color32::from_rgb(0x6E, 0x8F, 0xB0)
        );
    }

    #[test]
    fn no_source_names_the_removed_green() {
        let (field, hex) = (["active", "note"].join("_"), ["#3CDC", "8C"].join(""));
        let mut hits = Vec::new();
        let mut stack = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    // `active_notes` is the audio thread's held-note array.
                    let named = text.contains(&format!("palette().{field}"))
                        || text.contains(&format!("pub {field}:"))
                        || text.to_lowercase().contains(&hex.to_lowercase());
                    if named {
                        hits.push(path);
                    }
                }
            }
        }
        assert!(hits.is_empty(), "the removed green is named in {hits:?}");
        assert!(!PALETTE_JSON.contains(&field));
        assert!(!PALETTE_JSON.to_lowercase().contains(&hex.to_lowercase()));
    }

    #[test]
    fn the_off_key_note_blue_is_greyer_and_a_little_darker_than_the_note_blue() {
        let (key, off) = (
            oklch(palette().clip_fill),
            oklch(palette().clip_fill_off_key),
        );
        let darker = key.l - off.l;
        assert!((0.04..0.10).contains(&darker), "{} vs {}", key.l, off.l);
        assert!(
            off.chroma < key.chroma * 0.5,
            "{} vs {}",
            off.chroma,
            key.chroma
        );
        let hue = (key.hue.into_degrees() - off.hue.into_degrees()).abs();
        assert!(
            hue.min(360.0 - hue) < 25.0,
            "still a blue: hue moved by {hue}"
        );
    }

    /// The Slicer's manual lines read apart from its computed ones and from every other line
    /// on the waveform: the play and loop markers and the playhead.
    #[test]
    fn the_manual_slice_colour_stands_apart_from_every_waveform_line() {
        let manual = oklch(palette().slice_manual);
        for (name, other) in [
            ("computed slice", palette().onset_tick),
            ("play marker", palette().play_marker),
            ("loop marker", palette().loop_point),
            ("playhead", palette().playhead),
        ] {
            let hue = (manual.hue.into_degrees() - oklch(other).hue.into_degrees()).abs();
            assert!(hue.min(360.0 - hue) > 45.0, "{name}: hue only {hue} apart");
        }
    }

    #[test]
    fn mute_by_solo_is_the_mute_red_at_sixty_percent_lightness_with_the_same_hue() {
        let (active, dim) = (oklch(palette().mute_active), oklch(palette().mute_by_solo));
        let hue = (active.hue.into_degrees() - dim.hue.into_degrees()).abs();
        // 8-bit rounding of a dark colour moves the hue by a few degrees.
        assert!(hue.min(360.0 - hue) < 5.0, "hue moved by {hue}");
        assert!(
            (dim.l - active.l * 0.6).abs() < 0.04,
            "{} vs {}",
            dim.l,
            active.l
        );
    }
}
