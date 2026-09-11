//! Central color palette, loaded once from `config/palette.json` (a plain
//! JSON file of `#RRGGBB` hex strings) so every hand-picked accent color in
//! the GUI — the playhead, clip fills, mute/record highlights, the
//! drag-and-drop highlight — lives in one editable place instead of
//! scattered through draw calls. To re-theme the app, edit that file and
//! rebuild.

use std::sync::OnceLock;

use eframe::egui::Color32;
use serde::Deserialize;

const PALETTE_JSON: &str = include_str!("../config/palette.json");

#[derive(Deserialize)]
struct RawPalette {
    playhead: String,
    clip_fill: String,
    clip_text: String,
    mute_active: String,
    loudness_warning: String,
    record_active: String,
    status_error: String,
    drag_drop_highlight: String,
    waveform_selected: String,
    active_note: String,
    midi_clip_fill: String,
    selected_note: String,
    ghost_note: String,
    loop_point: String,
}

pub struct Palette {
    pub playhead: Color32,
    pub clip_fill: Color32,
    pub clip_text: Color32,
    pub mute_active: Color32,
    /// The Master loudness chart's own mid-zone warning color
    /// (`ui/mixer.rs`'s `loudness_gradient_color`) — split out from
    /// `mute_active` (which it used to opportunistically reuse, back
    /// when both happened to be the same orange) so retheming the mute
    /// button doesn't also silently retheme the chart.
    pub loudness_warning: Color32,
    pub record_active: Color32,
    pub status_error: Color32,
    pub drag_drop_highlight: Color32,
    pub waveform_selected: Color32,
    pub active_note: Color32,
    pub midi_clip_fill: Color32,
    pub selected_note: Color32,
    pub ghost_note: Color32,
    pub loop_point: Color32,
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
        loudness_warning: hex_to_color32(&raw.loudness_warning),
        record_active: hex_to_color32(&raw.record_active),
        status_error: hex_to_color32(&raw.status_error),
        drag_drop_highlight: hex_to_color32(&raw.drag_drop_highlight),
        waveform_selected: hex_to_color32(&raw.waveform_selected),
        active_note: hex_to_color32(&raw.active_note),
        midi_clip_fill: hex_to_color32(&raw.midi_clip_fill),
        selected_note: hex_to_color32(&raw.selected_note),
        ghost_note: hex_to_color32(&raw.ghost_note),
        loop_point: hex_to_color32(&raw.loop_point),
    }
}

static PALETTE: OnceLock<Palette> = OnceLock::new();

pub fn palette() -> &'static Palette {
    PALETTE.get_or_init(load)
}
