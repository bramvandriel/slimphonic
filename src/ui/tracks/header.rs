//! A track's header: name button, row colours, armed pulse, mute/solo, fold triangle, height buttons, separator and instrument picker.

use super::*;

/// Width of the dark line between the Tracks pane's headers and its
/// lanes. Drawn just left of the split, so it never covers beat 0 of a lane.
pub(super) const TRACKS_SEPARATOR_WIDTH: f32 = 1.0;

/// The separator's rect: `width` px ending exactly at `split_x` (rounded
/// to a physical pixel so both edges are crisp), spanning `y`.
pub(super) fn tracks_separator_rect(
    split_x: f32,
    y: egui::Rangef,
    width: f32,
    pixels_per_point: f32,
) -> egui::Rect {
    let right = (split_x * pixels_per_point).round() / pixels_per_point;
    egui::Rect::from_x_y_ranges(right - width..=right, y)
}

/// The +/- height buttons on a selected row: two small circles stacked at
/// the lane's right edge (plus above minus), centred on the row's Standard
/// band so they stay put when it expands.
pub(super) const HEIGHT_BUTTON_DIAMETER: f32 = crate::ui::widgets::KnobSize::S.px();
/// Between the two circles, and from them to the lane's edge.
pub(super) const HEIGHT_BUTTON_GAP: f32 = 2.0;
const HEIGHT_BUTTON_MARGIN: f32 = 4.0;

/// The rect of `step`'s button for a row whose lane ends at `right` and
/// whose Standard band is centred on `centre_y`. Each step has its own
/// slot, so minus stays put when plus is gone (Expanded).
pub(super) fn height_button_rect(right: f32, centre_y: f32, step: HeightStep) -> egui::Rect {
    let d = HEIGHT_BUTTON_DIAMETER;
    let offset = (d + HEIGHT_BUTTON_GAP) / 2.0;
    let dy = match step {
        HeightStep::Larger => -offset,
        HeightStep::Smaller => offset,
    };
    egui::Rect::from_center_size(
        egui::pos2(right - HEIGHT_BUTTON_MARGIN - d / 2.0, centre_y + dy),
        egui::vec2(d, d),
    )
}

/// A height button's hover text.
pub(super) fn height_button_tooltip(step: HeightStep, state: HeightState) -> &'static str {
    match (step, state) {
        (HeightStep::Larger, _) => "Expand",
        (HeightStep::Smaller, HeightState::Expanded) => "Back to standard",
        (HeightStep::Smaller, _) => "Collapse",
    }
}

/// A header's fold triangle (plan 2.1, default 7; a Group's, or a track's
/// with Linked Automation Tracks), in the free space left of its name (or
/// of its input knobs): its centre's offset from the row's left edge, and
/// half its size (it points right folded, down open).
pub(super) const FOLD_TRIANGLE_X: f32 = 10.0;
pub(super) const FOLD_TRIANGLE_HALF: f32 = 4.0;
/// The folded count's left edge, from the triangle's centre.
pub(super) const FOLD_COUNT_GAP: f32 = 7.0;
pub(super) const FOLD_GLYPH: egui::Color32 = egui::Color32::from_gray(165);
pub(super) const FOLD_GLYPH_HOVER: egui::Color32 = egui::Color32::from_gray(225);

/// The fold triangle's points around `centre`: pointing right when
/// `folded`, down when open.
pub(super) fn fold_triangle(centre: egui::Pos2, folded: bool) -> Vec<egui::Pos2> {
    let h = FOLD_TRIANGLE_HALF;
    if folded {
        vec![
            centre + egui::vec2(-h * 0.7, -h),
            centre + egui::vec2(h * 0.9, 0.0),
            centre + egui::vec2(-h * 0.7, h),
        ]
    } else {
        vec![
            centre + egui::vec2(-h, -h * 0.7),
            centre + egui::vec2(h, -h * 0.7),
            centre + egui::vec2(0.0, h * 0.9),
        ]
    }
}

/// What `instrument_picker_ui` handed back.
pub(super) enum PickedInstrument {
    Bus,
    /// An empty Group track (the usual way is grouping a selection).
    Group,
    Sample,
    Recording,
    Automation,
    /// A bare Instrument track named "(empty)"; the user picks a plugin
    /// from its name button afterwards.
    EmptyInstrument,
    /// A discovered instrument plugin.
    Plugin {
        source: crate::plugin_source::PluginSource,
        name: String,
    },
}

/// The one instrument-picker menu: every discovered instrument plugin in
/// the Instruments tab's order (both read `available_plugins` directly).
/// Shared by a track's "Change Instrument" submenu and an empty
/// Instrument track's name button.
pub(super) fn instrument_picker_ui(
    ui: &mut egui::Ui,
    available_plugins: &[AnyPluginInfo],
    mut on_pick: impl FnMut(PickedInstrument),
) {
    ui.set_min_width(160.0);
    for plugin in available_plugins.iter().filter(|p| p.is_instrument()) {
        // not a pill: menu entry
        if ui.button(plugin.name()).clicked() {
            on_pick(PickedInstrument::Plugin {
                source: plugin.source(),
                name: plugin.name().to_string(),
            });
            ui.close_menu();
        }
    }
}

/// The neutral track color for anything without an instrument to be
/// colored by (Bus, Sample, Automation, an empty Instrument track) and no
/// "Change color" pick; matches egui's dark-theme `widgets.inactive.bg_fill`.
pub(super) const NEUTRAL_TRACK_COLOR: egui::Color32 = egui::Color32::from_gray(60);

/// The track's color as drawn: `Track::color`, else
/// `NEUTRAL_TRACK_COLOR`. Independent of which clips are placed on it.
/// A selected track's row tint, in the Tracks pane and the Mixer alike: a
/// muted, panel-mixed version of the track's own colour.
pub(crate) fn selected_row_tint(ui: &egui::Ui, track: &Track) -> egui::Color32 {
    selected_row_color(ui.visuals(), track)
}

pub(super) fn selected_row_color(visuals: &egui::Visuals, track: &Track) -> egui::Color32 {
    blend_color(visuals.panel_fill, track_color(track), 0.15)
}

pub(crate) fn track_color(track: &Track) -> egui::Color32 {
    track.display_color().unwrap_or(NEUTRAL_TRACK_COLOR)
}

/// What a track's "Change color" entry shows. Every kind offers it; a
/// track without a pick keeps its usual colour (name-derived or neutral).
pub(super) fn track_color_menu(track: &Track) -> ColorMenu {
    ColorMenu {
        current: track_color(track),
        overridden: track.color_override.is_some(),
        reset_label: if track.parent_id.is_some() || track.linked_to.is_some() {
            RESET_TO_PARENT_COLOR
        } else if track.has_own_color() {
            RESET_TO_NAME_COLOR
        } else {
            "Reset to default color"
        },
    }
}

/// An armed track's row pulse period, in beats -- three tiers, each
/// building on the last: once per bar while merely armed (the original
/// shape -- at any real tempo, a busier pulse reads as too flashy for
/// something meant to sit quietly in the background until it actually
/// matters); twice per bar once the DAW's own Record button is also on
/// (`daw_recording`, the top bar's toggle -- a track about to record
/// imminently deserves a more urgent pulse); and exactly once per beat,
/// perfectly aligned to the time signature, once the transport is
/// actually playing too (`playing`) -- at that point the track really is
/// recording (or about to, for an "Arm with DAW" track), so the pulse
/// becomes a literal beat indicator.
pub(super) fn armed_pulse_period_beats(
    daw_recording: bool,
    playing: bool,
    beats_per_bar: f32,
) -> f32 {
    if daw_recording && playing {
        1.0
    } else if daw_recording {
        (beats_per_bar / 2.0).max(0.25)
    } else {
        beats_per_bar.max(0.25)
    }
}

/// An armed track's row pulse: `1.0` (full tint) at the start of the
/// current period, fading linearly to `0.0` by its end -- the playhead's
/// own beat while playing, UI time times tempo while stopped, so an
/// armed track visibly waits either way. `period_beats` is
/// `armed_pulse_period_beats`'s own result; the caller applies this
/// fraction to the tint's *transparency* (see the call site), not to a
/// color blend, so it fades into whatever's actually behind the row
/// rather than to black.
pub(super) fn armed_pulse_fraction(
    playing: bool,
    playhead_beats: f32,
    ui_time: f64,
    tempo_bpm: f32,
    period_beats: f32,
) -> f32 {
    let beat_pos = if playing {
        playhead_beats as f64
    } else {
        ui_time * (tempo_bpm as f64 / 60.0)
    };
    let cycle_pos = beat_pos / period_beats.max(0.001) as f64;
    1.0 - cycle_pos.rem_euclid(1.0) as f32
}

/// Whether this kind's row draws Mute/Solo or reserves the width;
/// Automation makes no sound of its own.
pub(super) fn track_shows_mute_solo(kind: crate::TrackKind) -> bool {
    kind != crate::TrackKind::Automation
}

/// The shared track-row name button every `TrackKind` renders through: a
/// `[NAME_COL_WIDTH, KNOB_SIZE]` pill in `PillStyle::TRACK` (bare while unselected, so the
/// row's tint shows; filled with `highlight` while `selected`). What a click does is the
/// caller's concern.
pub(super) fn draw_track_name_button(
    ui: &mut egui::Ui,
    selected: bool,
    highlight: egui::Color32,
    label: &str,
    // The ❄'s hover text when the track is frozen (`Track::freeze_hover`),
    // and whether it is out of date (the ❄ then wears the warning colour).
    frozen: Option<(String, bool)>,
    // The reason the track's instrument is missing (the hover); the name then
    // wears a ⚠ in the warning colour.
    missing: Option<String>,
) -> egui::Response {
    use super::super::widgets::{pill_core, PillLit, PillStyle};
    let warn = ui.visuals().warn_fg_color;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let pad = ui.spacing().button_padding.x;
    // Leading glyphs, each with its own colour (`None`: the label's).
    let mut prefix: Vec<(&str, Option<egui::Color32>)> = Vec::new();
    if missing.is_some() {
        prefix.push((crate::ui::icons::WARNING, Some(warn)));
    }
    if let Some((_, stale)) = &frozen {
        prefix.push((crate::ui::icons::SNOWFLAKE, stale.then_some(warn)));
    }
    let lit = if selected {
        PillLit::Selected
    } else {
        PillLit::Off
    };
    let size = egui::vec2(NAME_COL_WIDTH, KNOB_SIZE);
    // Where the centred text starts, for the ❄'s hover zone.
    let text_left = std::cell::Cell::new(None);
    let response = pill_core(
        ui,
        size,
        PillStyle::TRACK,
        lit,
        highlight,
        true,
        |painter, rect, color| {
            let mut job = egui::text::LayoutJob::default();
            for (glyph, glyph_color) in &prefix {
                job.append(
                    &format!("{glyph} "),
                    0.0,
                    egui::TextFormat::simple(font.clone(), glyph_color.unwrap_or(color)),
                );
            }
            job.append(label, 0.0, egui::TextFormat::simple(font.clone(), color));
            job.wrap =
                egui::text::TextWrapping::truncate_at_width((rect.width() - 2.0 * pad).max(0.0));
            let galley = painter.layout_job(job);
            let at = egui::Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
            text_left.set(Some(at.min.x));
            painter.galley(at.min, galley, color);
        },
    );
    if let Some(reason) = missing {
        return response.on_hover_text(reason);
    }
    if let Some((hover, _)) = frozen {
        // Hover only, so the press still reaches the name button.
        let left = text_left.get().unwrap_or(response.rect.min.x);
        let glyph = egui::Rect::from_min_size(
            egui::pos2(left, response.rect.min.y),
            egui::vec2(KNOB_SIZE, KNOB_SIZE),
        );
        ui.interact(
            glyph,
            response.id.with("frozen_glyph"),
            egui::Sense::hover(),
        )
        .on_hover_text(hover);
    }
    response
}
