//! A track's header: name button, row colours, armed pulse, mute/solo, fold triangle, height buttons, separator and instrument picker.

use super::row::{fold_on_double_click, selection_click, start_track_drag, RowCtx};
use super::*;
use crate::project::pieces::PieceName;
use crate::soundfont::TrackEntry;
use crate::track_layout::Segment;
use crate::track_selection::{ClickMods, RowVisual};
use crate::ui::automation_targets_ui::{why_of, WAITING};
use crate::ui::icons;
use crate::ui::widgets::MenuUntilClosedExt;
use crate::ui::widgets::{held_scope, round_step_button, widget_state_scope_why, WidgetState};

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
/// the lane's right edge, minus nearest the row's edge that stays put, centred
/// on a Standard band at that edge so they keep their place when it expands.
pub(super) const HEIGHT_BUTTON_DIAMETER: f32 = crate::ui::widgets::KnobSize::S.px();
/// Between the two circles.
pub(super) const HEIGHT_BUTTON_GAP: f32 = 2.0;
/// From the circles to the list's scrollbar, which floats over the lane's right edge.
pub(super) const HEIGHT_BUTTON_MARGIN: f32 = 4.0;

/// A height button's hover text.
pub(super) fn height_button_tooltip(step: HeightStep, state: HeightState) -> &'static str {
    match (step, state) {
        (HeightStep::Larger, _) => texts::text("tracks.height_expand"),
        (HeightStep::Smaller, HeightState::Expanded) => texts::text("tracks.height_standard"),
        (HeightStep::Smaller, _) => texts::text("tracks.height_collapse"),
    }
}

/// A header's fold triangle (plan 2.1, default 7; a Group's, or a track's
/// with Linked Automation Tracks), in the free space left of its name (or
/// of its input knobs): its centre's offset from the row's left edge
/// (painted by `widgets::paint_fold_triangle`).
pub(super) const FOLD_TRIANGLE_X: f32 = 10.0;
/// The layers icon beside or below it, about the triangle's size.
pub(super) const LAYERS_ICON_SIDE: f32 = 10.0;

/// What `instrument_picker_ui` handed back.
pub(super) enum PickedInstrument {
    Bus,
    /// An empty Group track (the usual way is grouping a selection).
    Group,
    Sample,
    Recording,
    /// A reference track (`TrackKind::Reference`).
    Reference,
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

/// What the instrument picker offers: the visible plugins whose kind
/// (`PluginPrefs::kind_of`) is Instrument, in the Instruments tab's order.
pub(super) fn instrument_plugins(
    prefs: &crate::plugin_prefs::PluginPrefs,
    available: &[AnyPluginInfo],
) -> Vec<AnyPluginInfo> {
    prefs
        .visible_plugins(available)
        .into_iter()
        .filter(|p| prefs.kind_of(p) == crate::HostedKind::Instrument)
        .collect()
}

/// The one instrument-picker menu over `instruments` (`instrument_plugins`).
/// Shared by a track's "Change Instrument" submenu and an empty
/// Instrument track's name button.
pub(super) fn instrument_picker_ui(
    ui: &mut egui::Ui,
    instruments: &[AnyPluginInfo],
    mut on_pick: impl FnMut(PickedInstrument),
) {
    ui.set_min_width(160.0);
    for plugin in instruments {
        // not a pill: menu entry
        if ui.button(plugin.display_name()).clicked() {
            on_pick(PickedInstrument::Plugin {
                source: plugin.source(),
                name: plugin.display_name().to_string(),
            });
            ui.close();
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
        // The inherited colour exists only while the parent (or link) is in the song.
        reset_label: if track.inherited_color.is_some() {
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
        crate::time::beat_at_seconds(ui_time, f64::from(tempo_bpm))
    };
    let cycle_pos = beat_pos / period_beats.max(0.001) as f64;
    1.0 - cycle_pos.rem_euclid(1.0) as f32
}

/// Whether this kind's row draws Mute/Solo or reserves the width;
/// Automation makes no sound of its own.
pub(super) fn track_shows_mute_solo(kind: crate::TrackKind) -> bool {
    kind != crate::TrackKind::Automation && !kind.is_outside_mix()
}

/// Why the track's instrument is not playing, for its name pill's ⚠ and hover: missing, or
/// its sandboxed process died.
fn instrument_trouble(track: &crate::Track) -> Option<String> {
    if let Some(missing) = track.slot.missing() {
        return Some(texts::fill(
            "tracks.instrument_missing",
            &[
                ("name", &missing.display_name),
                ("reason", &missing.reason.describe()),
            ],
        ));
    }
    let name = &track.slot.handle()?.display_name;
    let failure = track.track.instrument_failure()?;
    Some(texts::fill(
        "tracks.instrument_failed",
        &[("name", name), ("failure", &failure.describe())],
    ))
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
    // Why the track's instrument is not playing (the hover): missing, or crashed. The name
    // then wears a ⚠ in the warning colour.
    missing: Option<String>,
) -> egui::Response {
    name_pill(ui, true, selected, highlight, label, frozen, missing)
}

/// The tempo row's "Tempo": a track's name pill, unlit and inert (no hover, no click), so only
/// the word shows, at the place an Instrument track's name sits in its row.
pub(super) fn draw_tempo_label(
    ui: &mut egui::Ui,
    row: egui::Rect,
    selected: bool,
    disabled: Option<&str>,
) {
    let builder = egui::UiBuilder::new()
        .max_rect(row)
        .layout(egui::Layout::left_to_right(egui::Align::Center));
    ui.scope_builder(builder, |ui| {
        // The same strips a track row leaves before its name (`draw_row_header`).
        ui.allocate_exact_size(
            egui::vec2(HEADER_GUTTER_WIDTH, KNOB_SIZE),
            egui::Sense::hover(),
        );
        ui.allocate_exact_size(
            egui::vec2(INPUT_KNOB_COL_WIDTH, KNOB_SIZE),
            egui::Sense::hover(),
        );
        let response = ui
            .scope(|ui| {
                if disabled.is_some() {
                    crate::ui::widgets::apply_inactive_visuals(ui.visuals_mut());
                }
                name_pill(
                    ui,
                    false,
                    selected,
                    egui::Color32::TRANSPARENT,
                    "Tempo",
                    None,
                    None,
                )
            })
            .inner;
        if let Some(why) = disabled {
            response.on_hover_text(why);
        }
    });
}

fn name_pill(
    ui: &mut egui::Ui,
    enabled: bool,
    selected: bool,
    highlight: egui::Color32,
    label: &str,
    frozen: Option<(String, bool)>,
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
        enabled,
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

/// The name button also drags its track. Its own drag sense (rather than
/// leaving the drag to the row background below) makes the name the
/// dragged widget, so a drag is never read as a click (which could rename).
fn name_drag(
    i: usize,
    track_id: u64,
    kind: crate::TrackKind,
    response: egui::Response,
    row: &mut RowCtx<'_>,
) -> egui::Response {
    let response = response.interact(egui::Sense::drag());
    if response.drag_started_by(egui::PointerButton::Primary) {
        start_track_drag(i, track_id, kind, row);
    }
    response
}

/// A Shift/Ctrl/Cmd click on a name button only changes the selection and
/// never opens anything; returns whether `response` was one.
fn modified_click(
    ui: &egui::Ui,
    i: usize,
    response: &egui::Response,
    row: &mut RowCtx<'_>,
) -> bool {
    if !response.clicked() {
        return false;
    }
    let mods = ui.input(|inp| crate::controls::current().click_mods(&inp.modifiers));
    if mods == ClickMods::Plain {
        return false;
    }
    row.actions.click_track_idx = Some((i, mods));
    true
}

/// What a track's name-button menu acts on: the selection when this track
/// is part of it, otherwise this track alone, which a right-click makes
/// the selection. Ids, for a group rename.
fn menu_targets(
    response: &egui::Response,
    i: usize,
    track: &Track,
    row: &mut RowCtx<'_>,
) -> Vec<u64> {
    if response.secondary_clicked() {
        row.actions.right_click_idx = Some(i);
    }
    if row.selection.contains(track.id) {
        row.selection.track_ids().to_vec()
    } else {
        vec![track.id]
    }
}

/// A Linked Automation Track's right-click menu: the selection line when
/// it acts on several tracks, then Delete only.
fn draw_linked_automation_menu(
    response: &egui::Response,
    target_count: usize,
    on_remove: impl FnOnce(),
) {
    response.context_menu_until_closed(|ui| {
        if let Some((label, tooltip)) = selection_line(target_count) {
            ui.add(egui::Label::new(egui::RichText::new(label).weak()))
                .on_hover_text(tooltip);
            ui.separator();
        }
        // not a pill: menu entry
        if ui.button("Delete").clicked() {
            on_remove();
            ui.close();
        }
    });
}

/// The Group / Ungroup entries of `track`'s menu: the selection's when
/// it belongs to it, else its own.
fn group_menu_for(track: &Track, row: &RowCtx<'_>) -> crate::app_grouping::GroupMenu {
    row.group_menus
        .for_track(track.id, row.selection.contains(track.id))
}

/// The indentation gutter, input knob (or its reserved space), the
/// kind-specific name button, and mute/solo.
pub(super) fn draw_row_header(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut Track,
    row: &mut RowCtx<'_>,
) {
    // The strip left free for the hierarchy's indentation; a press here
    // is the row background's (select, or drag the track).
    let (gutter, _) = ui.allocate_exact_size(
        egui::vec2(HEADER_GUTTER_WIDTH, KNOB_SIZE),
        egui::Sense::hover(),
    );

    // The input knobs' column, the same width on every row so the names
    // line up; hover only, so a press beside the knobs is the row
    // background's.
    let (column, _) = ui.allocate_exact_size(
        egui::vec2(INPUT_KNOB_COL_WIDTH, KNOB_SIZE),
        egui::Sense::hover(),
    );
    if track.shows_input_knobs() {
        draw_input_knobs(ui, i, track, column, row);
    }
    if track.kind == crate::TrackKind::Group {
        // A Group is always top level and has no input knobs: the whole
        // strip left of its name is free.
        draw_fold_control(ui, track, gutter.left(), gutter.union(column), row);
    } else if track.kind.links_children() || !track.view.layer_rows.is_empty() {
        // Its Linked Automation Tracks fold the same way, and its layers. The controls
        // sit at the Group's x, right of the one indentation bar such a track has inside
        // a Group.
        let left = gutter.left() + FOLD_TRIANGLE_X - crate::ui::widgets::FOLD_TRIANGLE_HALF - 1.0;
        let strip = egui::Rect::from_x_y_ranges(left..=gutter.right(), gutter.y_range());
        draw_fold_control(ui, track, gutter.left(), strip, row);
    }

    draw_name_button(ui, i, track, row);
    draw_mute_solo(ui, i, track, row);
}

/// A header's disclosure controls in `area`, the strip left of its name
/// (plan 2.1, default 7). The triangle folds a Group's members or a track's
/// Linked Automation Tracks (pointing down while open, right while folded;
/// `SlimphonicApp::toggle_fold`); the layers icon unfolds its layer rows
/// (`toggle_layers`, no undo step). A drag from either is still the row's. A
/// track holding nothing shows nothing (the strip stays, so the name doesn't
/// move) and takes no click.
fn draw_fold_control(
    ui: &mut egui::Ui,
    track: &Track,
    header_left: f32,
    area: egui::Rect,
    row: &mut RowCtx<'_>,
) {
    let members = row.fold_members.get(&track.id).copied().unwrap_or(0);
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(("fold_control_probe", track.id)),
            (area, members, track.folded),
        )
    });
    let layers = !track.view.layer_rows.is_empty();
    // A track with both stacks them: the triangle above, the layers below.
    let (upper, lower) = if members > 0 && layers {
        area.split_top_bottom_at_fraction(0.5)
    } else {
        (area, area)
    };
    // The Group's x for every kind: `area` may start right of the header's edge.
    let x = header_left + FOLD_TRIANGLE_X;
    let control = |ui: &mut egui::Ui, name: &str, rect: egui::Rect, hover: &str| {
        let response = ui
            .interact(rect, egui::Id::new((name, track.id)), egui::Sense::click())
            .on_hover_text(texts::text(hover));
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        response
    };
    if fold_control_shown(members) {
        let open = !track.folded;
        let hover = match (track.kind == crate::TrackKind::Group, open) {
            (true, false) => "tracks.group_unfold",
            (true, true) => "tracks.group_fold",
            (false, false) => "tracks.automation_unfold",
            (false, true) => "tracks.automation_fold",
        };
        let response = control(ui, "fold_control", upper, hover);
        if response.clicked() {
            row.actions.toggle_fold = Some(track.id);
        }
        let centre = egui::pos2(x, upper.center().y);
        crate::ui::widgets::paint_fold_triangle(ui, centre, !open, response.hovered());
    }
    if layers {
        let open = track.view.layers_open;
        let hover = if open {
            "tracks.layers_fold"
        } else {
            "tracks.layers_unfold"
        };
        let response = control(ui, "layers_control", lower, hover);
        if response.clicked() {
            row.actions.toggle_layers = Some(track.id);
        }
        let icon = egui::Rect::from_center_size(
            egui::pos2(x, lower.center().y),
            egui::Vec2::splat(LAYERS_ICON_SIDE),
        );
        let colour = crate::ui::widgets::fold_glyph_colour(response.hovered());
        icons::paint_icon(
            ui.painter(),
            icon,
            icons::PaintedIcon::Layers { open },
            colour,
        );
    }
}

/// Only a track whose fold hides tracks has a disclosure triangle.
pub(crate) fn fold_control_shown(members: usize) -> bool {
    members > 0
}

/// Which row a shared row control belongs to: a track, or the tempo row (which has no track).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum RowId {
    Track(u64),
    TempoRow,
}

impl RowId {
    /// A test probe's key: the track's own id, `u64::MAX` for the tempo row.
    #[cfg(test)]
    pub(crate) fn probe_key(self) -> u64 {
        match self {
            RowId::Track(id) => id,
            RowId::TempoRow => u64::MAX,
        }
    }
}

/// The +/- height buttons on a selected Standard or Expanded row
/// (`HeightState::height_buttons`), at the lane's right edge on the
/// Standard band (`standard_height` tall) at the edge that stays put; no "+"
/// on a row that cannot grow (the tempo row stops at Standard). Drawn after the lane, so a
/// hovered button takes the press (click and drag both) and the lane under it
/// never sees it. Returns the step pressed; the caller applies it (a track row
/// steps every selected track, `track_layout::height_press`; the tempo row
/// steps itself).
pub(super) fn draw_height_buttons(
    ui: &mut egui::Ui,
    id: RowId,
    rect: egui::Rect,
    state: HeightState,
    standard_height: f32,
    can_grow: bool,
    segment: Segment,
) -> Option<HeightStep> {
    // The edge that stays put, and the way into the row from it: the list grows downwards, the
    // strip stands on the pane's floor and grows upwards.
    let (edge, inward) = match segment {
        Segment::Main => (rect.top(), 1.0),
        Segment::Reference => (rect.bottom(), -1.0),
    };
    let half_band = standard_height.min(rect.height()) / 2.0;
    let d = HEIGHT_BUTTON_DIAMETER;
    let offset = (d + HEIGHT_BUTTON_GAP) / 2.0;
    // The bar at its widest, as the pointer over it makes it.
    let bar = ui.spacing().scroll;
    let bar = bar.bar_outer_margin + bar.bar_width;
    let x = rect.right() - bar - HEIGHT_BUTTON_MARGIN - d / 2.0;
    let mut pressed = None;
    for &step in state.height_buttons() {
        if step == HeightStep::Larger && !can_grow {
            continue;
        }
        let (glyph, depth) = match step {
            HeightStep::Smaller => ("\u{2212}", half_band - offset),
            HeightStep::Larger => ("+", half_band + offset),
        };
        let centre = egui::pos2(x, edge + inward * depth);
        let button = egui::Rect::from_center_size(centre, egui::vec2(d, d));
        let response = round_step_button(
            ui,
            button,
            ui.id().with(("height_button", id, step)),
            glyph,
            true,
        );
        #[cfg(test)]
        ui.ctx().data_mut(|d| {
            let galley = d.get_temp::<egui::Rect>(response.id.with("round_step_glyph"));
            d.insert_temp(
                egui::Id::new(("height_button_probe", id.probe_key(), step)),
                button,
            );
            if let Some(galley) = galley {
                d.insert_temp(
                    egui::Id::new(("height_glyph_probe", id.probe_key(), step)),
                    galley,
                );
            }
        });
        let response = response.on_hover_text(height_button_tooltip(step, state));
        if response.clicked() {
            pressed = Some(step);
        }
    }
    pressed
}

/// Input pan beside Input gain (Mixer order), two small knobs in `column`. A hardware input
/// Bus's gain knob carries a VU disc, so the incoming signal and clipping show at all times.
fn draw_input_knobs(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut Track,
    column: egui::Rect,
    row: &mut RowCtx<'_>,
) {
    let (pan_rect, gain_rect) = input_knob_rects(column);
    let held = row.sound_held(track.id);
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(("input_knob_rects", track.id)),
            (pan_rect, gain_rect),
        )
    });
    let gain_vu = track.track.input_capture().map(|capture| {
        let held_db = track.view.input_vu_peak_hold.update(
            crate::metering::dbfs_peak(&[capture.peak()]),
            ui.input(|inp| inp.stable_dt),
        );
        let (fill, clipping, _) = crate::ui::mixer::vu_fill_and_clip(
            held_db,
            track_color(track),
            crate::metering::VU_FULL_AT_DBFS,
        );
        (fill, clipping)
    });
    let knobs = [
        (
            pan_rect,
            "track_input_pan",
            parameters::track_input_pan(track),
            &track.track.input_pan_control,
            None,
        ),
        (
            gain_rect,
            "track_input_gain",
            parameters::track_input_gain(track),
            &track.track.input_gain_control,
            gain_vu,
        ),
    ];
    for (rect, salt, param, control, vu) in knobs {
        let mut knob_area = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        // A frozen track's input stage is baked into its file; a held Sound is another's
        // (its own hold scope, so the knob's link menu stays reachable).
        let knob = widget_state_scope_why(
            &mut knob_area,
            WidgetState::active_if(!track.is_frozen()),
            held.as_deref().unwrap_or_default(),
            |ui| {
                held_scope(ui, held.as_deref(), PieceName::Sound(track.id), |ui| {
                    crate::ui::mixer::strip_param_knob(
                        ui,
                        egui::Id::new((salt, track.id)),
                        &param,
                        control,
                        INPUT_KNOB_SIZE,
                        vu,
                    )
                })
            },
        );
        let target = if salt == "track_input_pan" {
            crate::app_undo::KnobTarget::InputPan(track.id)
        } else {
            crate::app_undo::KnobTarget::InputGain(track.id)
        };
        row.actions.knob_steps.extend(knob.step(target));
        // not a text: the parameter's own name and value
        let response = knob.response.on_hover_text(format!(
            "{}: {}",
            param.name,
            param.format.display(param.get())
        ));
        if response.clicked() {
            selection_click(ui, i, row);
        }
    }
}

/// The Input pan (left) and Input gain (right) knob rects: side by side
/// `INPUT_KNOB_GAP` apart, centered on `column`'s middle, right-aligned to
/// its right edge.
pub(super) fn input_knob_rects(column: egui::Rect) -> (egui::Rect, egui::Rect) {
    let size = INPUT_KNOB_SIZE.px();
    let top = column.center().y - size / 2.0;
    let gain_left = column.right() - size;
    let gain = egui::Rect::from_min_size(egui::pos2(gain_left, top), egui::vec2(size, size));
    let pan = gain.translate(egui::vec2(-(size + INPUT_KNOB_GAP), 0.0));
    (pan, gain)
}

/// A SoundFont Player's or a Drum Kit's own entries: "Open in" the other of the two, and the
/// player's "Collect anyway" for a large SoundFont a collecting song would only reference.
fn sound_font_entries(
    ui: &mut egui::Ui,
    track: &Track,
    collect_anyway: Option<&std::collections::BTreeSet<String>>,
    action: &mut Option<(u64, TrackEntry)>,
) {
    let id = track.slot.handle().map_or("", |h| h.plugin_id());
    let player = id == crate::BUNDLED_SOUNDFONT_ID;
    let other = match id {
        crate::BUNDLED_SOUNDFONT_ID => Some("soundfont.open_in_kit"),
        crate::BUNDLED_DRUMKIT_ID => Some("soundfont.open_in_player"),
        // Its kit is collected as the Drum Kit's; it has no "Open in".
        crate::BUNDLED_GROOVEBOX_ID => None,
        _ => return,
    };
    let path = crate::soundfont::sound_font_of(track);
    if let Some(other) = other {
        ui.separator();
        // The Drum Kit plays no `.sf2`.
        let sf2 = (path.as_deref()).is_some_and(|p| {
            crate::file_kind::has_extension(crate::file_kind::sound_font_file(p), &["sf2"])
        });
        let can = path.is_some() && !(player && sf2);
        let why = match sf2 {
            true => "soundfont.kit_plays_sfz",
            false => "soundfont.no_file",
        };
        // not a pill: menu entry
        let entry = ui.add_enabled(can, egui::Button::new(texts::text(other)));
        if entry.on_disabled_hover_text(texts::text(why)).clicked() {
            *action = Some((track.id, TrackEntry::OpenIn));
            ui.close();
        }
    }
    let (Some(anyway), Some(path)) = (collect_anyway, path) else {
        return;
    };
    let Some((size, fingerprint)) = facts_once_per_opening(ui, &path) else {
        return;
    };
    if size > crate::soundfont_item::COLLECT_LIMIT && !anyway.contains(&fingerprint) {
        let size = crate::app_online_libraries::format_size(size);
        let label = texts::fill("soundfont.collect_anyway", &[("size", &size)]);
        // not a pill: menu entry
        if ui.button(label).clicked() {
            let name = crate::file_kind::sound_font_name(&path);
            let entry = TrackEntry::CollectAnyway { fingerprint, name };
            *action = Some((track.id, entry));
            ui.close();
        }
    }
}

/// The SoundFont's size and fingerprint, read once per opening of the menu: one with missing
/// sounds is not kept by the index, and reading it walks all its files.
fn facts_once_per_opening(ui: &egui::Ui, path: &std::path::Path) -> Option<(u64, String)> {
    type Seen = (u64, Option<(u64, String)>);
    let id = egui::Id::new(("sound_font_menu", path));
    let pass = ui.ctx().cumulative_pass_nr();
    let kept: Option<Seen> = ui.data(|d| d.get_temp(id));
    let facts = match kept {
        Some((seen, facts)) if pass <= seen + 1 => facts,
        _ => {
            let font = crate::ui::read_sound_font(path).ok();
            font.map(|font| (font.size, font.fingerprint.clone()))
        }
    };
    ui.data_mut(|d| d.insert_temp(id, (pass, facts.clone())));
    facts
}

/// The warning glyph at the right end of an Automation track's name
/// button while a target of it does not resolve; true when clicked (the caller opens
/// the target dialog). Drawn over the button, so it takes no row space.
fn draw_lost_targets_glyph(
    ui: &mut egui::Ui,
    track: &Track,
    whys: &[(u64, usize, String)],
    name: &egui::Response,
) -> bool {
    // Lost, or waiting for its SoundFont to name the knob: the second is grey.
    let targets = track.automation_targets.iter().enumerate();
    let idle: Vec<_> = targets
        .map(|(at, t)| (t, why_of(whys, track.id, at)))
        .filter(|(t, why)| t.id.is_none() || why.is_some())
        .collect();
    if idle.is_empty() {
        return false;
    }
    let lost = idle.iter().any(|(t, _)| t.id.is_none());
    let size = KNOB_SIZE.min(name.rect.height());
    let rect = egui::Rect::from_min_size(
        egui::pos2(name.rect.right() - size, name.rect.center().y - size / 2.0),
        egui::vec2(size, size),
    );
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(("lost_targets_glyph_probe", track.id)), rect));
    let response = ui.interact(
        rect,
        ui.id().with(("lost_targets", track.id)),
        egui::Sense::click(),
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        icons::WARNING,
        egui::FontId::proportional(size * 0.8),
        match lost {
            true => theme::palette().status_error,
            false => ui.visuals().weak_text_color(),
        },
    );
    let hovered = response.hovered();
    let clicked = response.clicked();
    response.on_hover_ui(|ui| {
        for (t, why) in &idle {
            let name = &t.saved.name;
            ui.label(match why {
                Some(why) if t.id.is_some() => format!("{name} ({why})"),
                _ => texts::fill("tracks.plugin_gone", &[("name", name)]),
            });
        }
    });
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    clicked
}

/// The name column: an inline rename field while renaming, otherwise the
/// kind's name button (Automation: target picker; Recording: input
/// dialog; Instrument/Bus/Samples: select-then-open) with its context
/// menu and the rename click (`rename_click`).
fn draw_name_button(ui: &mut egui::Ui, i: usize, track: &mut Track, row: &mut RowCtx<'_>) {
    if row.track_rename.is(&track.id) {
        // `add_sized` centers only the TextEdit's box;
        // the text inside stays top-left unless told
        // otherwise, so the name would jump on rename.
        let event = row.track_rename.show(ui, |ui, edit| {
            ui.add_sized(
                [NAME_COL_WIDTH, KNOB_SIZE],
                edit.horizontal_align(egui::Align::Center)
                    .vertical_align(egui::Align::Center),
            )
        });
        if let RenameEvent::Confirmed(typed) = event {
            let candidate = typed.trim().to_string();
            if crate::is_reasonable_name(&candidate) {
                row.actions.rename_commit = Some((i, candidate));
            }
            row.track_rename.finish();
        }
    } else if track.kind == crate::TrackKind::Automation {
        // An Automation track's name is its button
        // (via `draw_track_name_button`); clicking it
        // opens the "connect" picker directly.
        // The name reads as the targets: one shown by
        // name, several as a count.
        let popup_id = egui::Id::new(("automation_targets_popup", track.id));
        let highlight = track_color(track);
        let name_response = draw_track_name_button(
            ui,
            row.visual(track.id) == RowVisual::Selected,
            highlight,
            &truncate_label(&track.name, NAME_MAX_CHARS),
            track
                .freeze_hover()
                .map(|hover| (hover, track.is_frozen_stale())),
            None,
        );
        let name_response = name_drag(i, track.id, track.kind, name_response, row);
        // Same select-then-open shape as every other
        // track kind's name button, via the shared
        // `select_or_open` helper -- a double-click
        // always lands the popup open (never toggles
        // it closed), a click-again-once-selected
        // toggles it, same as before.
        let click = list_click(ui, egui::Id::new(("track_name", track.id)), &name_response);
        if rename_click(ui, click, &name_response) {
            row.track_rename.start(track.id, track.name.clone());
            row.track_rename_group.clear();
        } else if !modified_click(ui, i, &name_response, row) {
            match select_or_open(click, row.selection.is_sole(track.id)) {
                SelectOpen::Open => {
                    row.actions.focus_track_idx = Some(i);
                    if click.is_double() {
                        egui::Popup::open_id(ui.ctx(), popup_id);
                    } else {
                        egui::Popup::toggle_id(ui.ctx(), popup_id);
                    }
                }
                SelectOpen::Select => row.actions.click_track_idx = Some((i, ClickMods::Plain)),
                SelectOpen::None => {}
            }
        }
        let action = crate::ui::automation_targets_ui::draw_automation_targets_popup(
            ui,
            popup_id,
            &name_response,
            track.id,
            row.automation_target_params,
            &track.automation_targets,
            row.target_whys,
            row.last_touched_target,
            row.recent_touch_targets,
            track.linked_to,
        );
        if let Some(action) = action {
            row.actions.automation_targets_edit = Some((track.id, action));
        }
        if draw_lost_targets_glyph(ui, track, row.target_whys, &name_response) {
            row.actions.focus_track_idx = Some(i);
            egui::Popup::open_id(ui.ctx(), popup_id);
        }
        let targets = menu_targets(&name_response, i, track, row);
        let target_count = targets.len();
        if track.linked_to.is_some() {
            // A Linked Automation Track never moves, recolors or ungroups
            // on its own: Delete is all its menu offers (plan 1.8).
            draw_linked_automation_menu(&name_response, target_count, || {
                row.actions.remove_track_idx = Some(i)
            });
        } else {
            let grouping = group_menu_for(track, row);
            let group_targets = targets.clone();
            draw_track_context_menu(
                &name_response,
                || selection_line(target_count).into_iter().collect(),
                track_color_menu(track),
                |pick| row.actions.set_track_color = Some((i, pick)),
                |_| {},
                || {
                    row.track_rename.start(track.id, track.name.clone());
                    *row.track_rename_group = targets;
                },
                || row.actions.remove_track_idx = Some(i),
                grouping,
                |action| row.actions.group_action = Some((action, group_targets)),
                None,
                |_| {},
                |ui| add_track_below_entry(ui, track, &mut row.actions.add_track_below),
            );
        }
        name_response.on_hover_ui(|ui| {
            if track.automation_targets.is_empty() {
                ui.label(texts::text("tracks.automation_unconnected"));
                return;
            }
            ui.label(texts::text("tracks.automating"));
            for (at, t) in track.automation_targets.iter().enumerate() {
                let why = why_of(row.target_whys, track.id, at);
                let name = match (t.id, why) {
                    (Some(id), None) => crate::ui::automation_targets_ui::target_name(
                        row.automation_target_params,
                        id,
                    ),
                    (_, why) => {
                        let why = why.as_deref().unwrap_or(WAITING);
                        format!("{} ({why})", t.saved.name)
                    }
                };
                ui.label(name);
            }
        });
    } else if track.kind == crate::TrackKind::Recording {
        // A Recording track's name button opens the
        // input dialog once selected -- the same
        // "select first, open once already selected"
        // rule as an Instrument track's own editor.
        // A plain Samples track (`TrackKind::Sample`)
        // never reaches this branch -- it falls
        // through to the generic Instrument/Bus
        // "else" below, whose "click just selects"
        // path is exactly what a Samples track needs.
        let highlight = track_color(track);
        let name_response = draw_track_name_button(
            ui,
            row.visual(track.id) == RowVisual::Selected,
            highlight,
            &truncate_label(&track.name, NAME_MAX_CHARS),
            track
                .freeze_hover()
                .map(|hover| (hover, track.is_frozen_stale())),
            None,
        );
        let name_response = name_drag(i, track.id, track.kind, name_response, row);
        let input_popup_id = egui::Id::new(("input_dialog_popup", track.id));
        // Same select-then-open shape as every other
        // track kind's name button, via the shared
        // `select_or_open` helper.
        let click = list_click(ui, egui::Id::new(("track_name", track.id)), &name_response);
        if rename_click(ui, click, &name_response) {
            row.track_rename.start(track.id, track.name.clone());
            row.track_rename_group.clear();
        } else if !modified_click(ui, i, &name_response, row) {
            match select_or_open(click, row.selection.is_sole(track.id)) {
                // A take track's input is its Bus's: no dialog of its own.
                SelectOpen::Open if track.is_take_track() => {}
                SelectOpen::Open => {
                    row.actions.focus_track_idx = Some(i);
                    row.actions.refresh_sources_requested = true;
                    if click.is_double() {
                        egui::Popup::open_id(ui.ctx(), input_popup_id);
                    } else {
                        egui::Popup::toggle_id(ui.ctx(), input_popup_id);
                    }
                }
                SelectOpen::Select => row.actions.click_track_idx = Some((i, ClickMods::Plain)),
                SelectOpen::None => {}
            }
        }
        let no_offers = Default::default();
        let capture = track.track.input_capture();
        let action = (!track.is_take_track())
            .then(|| {
                audio_input_ui::draw_input_dialog_popup(
                    ui,
                    input_popup_id,
                    &name_response,
                    &audio_input_ui::InputDialogView {
                        sources: row.input_sources,
                        bound: row.bound_input_picks,
                        offers: row.input_offers.get(&track.id).unwrap_or(&no_offers),
                        gain: track
                            .audio_input
                            .as_ref()
                            .and_then(|b| b.device_source_id())
                            .and_then(|id| row.input_gains.get(id)),
                    },
                    track.id,
                    track.audio_input.as_ref(),
                    super::super::input_source_ui::LevelInputs {
                        row: row.input_level,
                        capture: capture.as_deref(),
                    },
                )
            })
            .flatten();
        match action {
            Some(InputDialogAction::Connect {
                source,
                channel_label,
                channels,
            }) => {
                row.actions.connect_input_action = Some((i, source, channel_label, channels));
            }
            Some(InputDialogAction::ConnectTrack {
                source_track_id,
                channels,
            }) => {
                row.actions.connect_track_input_action = Some((i, source_track_id, channels));
            }
            Some(InputDialogAction::Disconnect) => {
                row.actions.disconnect_input_for = Some(i);
            }
            Some(InputDialogAction::SetArm(arm)) => {
                row.actions.set_arm_action = Some((i, arm));
            }
            Some(InputDialogAction::SetGain(db)) => {
                row.actions.set_input_gain = Some((i, db));
            }
            Some(InputDialogAction::RecordNow) => {
                row.actions.record_now_for = Some(i);
            }
            Some(InputDialogAction::StopRecording) => {
                row.actions.stop_recording_requested = true;
            }
            None => {}
        }
        let targets = menu_targets(&name_response, i, track, row);
        let target_count = targets.len();
        let grouping = group_menu_for(track, row);
        let group_targets = targets.clone();
        let freeze_targets = targets.clone();
        draw_track_context_menu(
            &name_response,
            || selection_line(target_count).into_iter().collect(),
            track_color_menu(track),
            |pick| row.actions.set_track_color = Some((i, pick)),
            |_| {},
            || {
                row.track_rename.start(track.id, track.name.clone());
                *row.track_rename_group = targets;
            },
            || row.actions.remove_track_idx = Some(i),
            grouping,
            |action| row.actions.group_action = Some((action, group_targets)),
            freeze_menu_for(track),
            |action| row.actions.freeze_action = Some((freeze_targets, action)),
            |ui| add_track_below_entry(ui, track, &mut row.actions.add_track_below),
        );
        name_response.on_hover_text(match &track.audio_input {
            Some(binding) => {
                let losses = track
                    .track
                    .input_capture()
                    .and_then(|c| c.losses().describe(c.sample_rate()));
                match losses {
                    Some(losses) => format!(
                        "{}\n{}",
                        texts::fill("tracks.input_name", &[("name", &binding.display_name)]),
                        texts::fill("tracks.input_losses", &[("losses", &losses)])
                    ),
                    None => texts::fill("tracks.input_name", &[("name", &binding.display_name)]),
                }
            }
            None => texts::text("tracks.input_unconnected").to_string(),
        });
    } else {
        // Instrument, Midi and Bus share the name button;
        // only an empty Instrument slot's highlight
        // falls back to neutral grey.
        let highlight = track_color(track);
        // A take or send track takes no instrument: where the picker would be, it names the
        // port it records or plays to.
        let label = if track.is_take_track() {
            let port = match track.midi_claims.first() {
                Some(claim) => claim.device.short_label().to_string(),
                None => "no port".to_string(),
            };
            format!("{} {port}", crate::ui::icons::COMES_FROM)
        } else if let Some(crate::app_bus_hardware::BusChild::Send { port }) = &track.bus_child {
            format!("{} {port}", crate::ui::icons::LEADS_TO)
        } else {
            track.name.clone()
        };
        let name_response = draw_track_name_button(
            ui,
            row.visual(track.id) == RowVisual::Selected,
            highlight,
            &truncate_label(&label, NAME_MAX_CHARS),
            track
                .freeze_hover()
                .map(|hover| (hover, track.is_frozen_stale())),
            instrument_trouble(track),
        );
        let name_response = name_drag(i, track.id, track.kind, name_response, row);
        // An empty Instrument track's name button picks a
        // plugin through a combo-box-style popup.
        let is_empty_instrument = track.kind == crate::TrackKind::Instrument
            && matches!(track.slot, InstrumentSlot::Empty);
        let instrument_popup_id = egui::Id::new(("pick_instrument_popup", track.id));
        let click = list_click(ui, egui::Id::new(("track_name", track.id)), &name_response);
        if rename_click(ui, click, &name_response) {
            row.track_rename.start(track.id, track.name.clone());
            row.track_rename_group.clear();
        } else if modified_click(ui, i, &name_response, row) {
            // A selection modifier only changes the selection.
        } else if is_empty_instrument {
            if name_response.clicked() {
                row.actions.click_track_idx = Some((i, ClickMods::Plain));
                egui::Popup::open_id(ui.ctx(), instrument_popup_id);
            }
        } else if !matches!(
            track.kind,
            crate::TrackKind::Instrument | crate::TrackKind::Bus
        ) {
            // Only an Instrument and a Bus have a window to open: any other click just
            // selects.
            if name_response.clicked() {
                row.actions.click_track_idx = Some((i, ClickMods::Plain));
            }
            fold_on_double_click(click, track, row);
        } else {
            // The select-then-open shape of the Instrument's editor, and of
            // a Bus's window.
            match select_or_open(click, row.selection.is_sole(track.id)) {
                SelectOpen::Open => {
                    row.actions.focus_track_idx = Some(i);
                    row.actions.open_and_focus = Some(i);
                }
                SelectOpen::Select => row.actions.click_track_idx = Some((i, ClickMods::Plain)),
                SelectOpen::None => {}
            }
        }
        if is_empty_instrument {
            picker_popup(instrument_popup_id, &name_response, 160.0, |ui| {
                instrument_picker_ui(ui, row.instrument_plugins, |slot| {
                    row.actions.change_instrument_action = Some((i, slot))
                });
            });
        }
        let targets = menu_targets(&name_response, i, track, row);
        let target_count = targets.len();
        let grouping = group_menu_for(track, row);
        let group_targets = targets.clone();
        let freeze_targets = targets.clone();
        draw_track_context_menu(
            &name_response,
            || selection_line(target_count).into_iter().collect(),
            track_color_menu(track),
            |pick| row.actions.set_track_color = Some((i, pick)),
            |ui| {
                if track.kind == crate::TrackKind::Instrument {
                    crate::ui::widgets::submenu(ui, "Change Instrument", |ui| {
                        instrument_picker_ui(ui, row.instrument_plugins, |slot| {
                            row.actions.change_instrument_action = Some((i, slot))
                        });
                    });
                }
            },
            || {
                row.track_rename.start(track.id, track.name.clone());
                *row.track_rename_group = targets;
            },
            || row.actions.remove_track_idx = Some(i),
            grouping,
            |action| row.actions.group_action = Some((action, group_targets)),
            freeze_menu_for(track),
            |action| row.actions.freeze_action = Some((freeze_targets, action)),
            |ui| {
                if track.kind.is_bus_like() {
                    ui.separator();
                    if ui
                        // not a pill: menu entry
                        .button("Clear incoming connections")
                        .on_hover_text(texts::text("track_menu.clear_incoming"))
                        .clicked()
                    {
                        row.actions.clear_incoming_connections_for = Some(track.id);
                        ui.close();
                    }
                }
                add_track_below_entry(ui, track, &mut row.actions.add_track_below);
                sound_font_entries(ui, track, row.collect_anyway, &mut row.actions.sound_font);
                if let Some(hover) = crate::app_grouping::add_automation_hover(track.kind) {
                    // not a pill: menu entry
                    if ui.button("Add Automation").on_hover_text(hover).clicked() {
                        row.actions.add_automation_for = Some(track.id);
                        ui.close();
                    }
                }
            },
        );
    }
}

/// Mute and Solo, stacked in one column; an Automation track reserves the
/// space and draws nothing.
/// Mute and Solo in a pair: two equal whole-pixel buttons and a gap that together fill
/// `KNOB_SIZE`, exactly the height of a take track's lone Mute (Bram, 2026-11-10).
pub(super) const MUTE_SOLO_GAP: f32 = 2.0;
pub(super) const MUTE_BTN_HEIGHT: f32 = (KNOB_SIZE - MUTE_SOLO_GAP) / 2.0;
pub(super) const SOLO_BTN_HEIGHT: f32 = MUTE_BTN_HEIGHT;

fn draw_mute_solo(ui: &mut egui::Ui, i: usize, track: &mut Track, row: &mut RowCtx<'_>) {
    // Mute (top) and Solo (bottom) stacked into the footprint
    // the single Mute button used to have. Mute lights red
    // whenever the track is silent for either reason
    // (`Track::effective_muted`); Solo lights green only
    // while this track's own toggle is on.
    const MUTE_SOLO_FONT_SIZE: f32 = 8.0; // ~40% smaller than the default button text
                                          // `allocate_ui_with_layout`, not `ui.scope`: the row's
                                          // `horizontal_centered` can only center a child whose rect
                                          // it pre-computes; `ui.scope` handed the full row height
                                          // and painted top-anchored. An Automation track reserves
                                          // the space and draws nothing (not an early return: it
                                          // still has a lane).
    if track.kind.is_outside_mix() {
        // A/B takes the place of Mute and Solo: one button, the row's height.
        if daw_toggle_button(
            ui,
            egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE),
            row.ab_listened == Some(track.id),
            "A/B",
            Some(MUTE_SOLO_FONT_SIZE),
            theme::palette().selection_stroke,
        )
        .on_hover_text(texts::text("tracks.ab_reference"))
        .clicked()
        {
            row.actions.toggle_ab = Some(track.id);
        }
    } else if !track_shows_mute_solo(track.kind) {
        ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE), egui::Sense::hover());
    } else {
        ui.allocate_ui_with_layout(
            egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                // Swallows a drag that starts on Mute/Solo (click-only
                // buttons), which would otherwise fall through to the row
                // background and move the track.
                ui.interact(
                    ui.max_rect(),
                    egui::Id::new(("mute_solo_drag_guard", track.id)),
                    egui::Sense::drag(),
                );
                ui.spacing_mut().item_spacing.y = MUTE_SOLO_GAP;
                // A plain `Button` floors its size at `interact_size`
                // and pads by `button_padding`, so the stacked pair
                // grew past `KNOB_SIZE` and broke row alignment.
                // Zeroing both lets the requested sizes win.
                ui.spacing_mut().interact_size = egui::Vec2::ZERO;
                ui.spacing_mut().button_padding = egui::Vec2::ZERO;
                // A take track has Mute alone, at the height of the pair: unmuted, it plays
                // its takes instead of the live input, and it follows its Bus's Solo.
                let take = track.is_take_track();
                let mute_height = if take { KNOB_SIZE } else { MUTE_BTN_HEIGHT };
                let held = row.sound_held(track.id);
                ui.vertical(|ui| {
                    let mute_clicked =
                        held_scope(ui, held.as_deref(), PieceName::Sound(track.id), |ui| {
                            daw_toggle_button(
                                ui,
                                egui::vec2(MUTE_COL_WIDTH, mute_height),
                                track.effective_muted(),
                                "M",
                                Some(MUTE_SOLO_FONT_SIZE),
                                if track.muted {
                                    theme::palette().mute_active
                                } else {
                                    theme::palette().mute_by_solo
                                },
                            )
                            .on_hover_text(if take {
                                texts::text("tracks.mute_takes")
                            } else {
                                texts::text("tracks.mute")
                            })
                            .clicked()
                        });
                    if mute_clicked {
                        row.actions.toggle_mute = Some(track.id);
                    }
                    if !take
                        && daw_toggle_button(
                            ui,
                            egui::vec2(MUTE_COL_WIDTH, SOLO_BTN_HEIGHT),
                            track.solo,
                            "S",
                            Some(MUTE_SOLO_FONT_SIZE),
                            theme::palette().selection_stroke,
                        )
                        .on_hover_text(texts::text("tracks.solo"))
                        .clicked()
                    {
                        row.actions.solo_clicked_idx = Some(i);
                    }
                });
            },
        );
    }
}
