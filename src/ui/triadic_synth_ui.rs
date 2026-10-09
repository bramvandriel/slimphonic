//! TriadicSynth's dedicated editor panel. Left column: one wider pane per
//! oscillator (`draw_osc_row`/`osc_row_contents`) — the 2x3 waveform
//! grid, the Lvl/Pan/Step/Fine 2x2 knob matrix, a vertical separator,
//! then that row's own "extra" section inline in the same pane: Osc 1
//! and 2 get "Mod -> Osc 2"/"Mod -> Osc 3", Osc 3 gets Unison. This used
//! to be a second column of its own (one Mod/Unison pane per row,
//! `MOD_COLUMN_WIDTH` wide); merged into the Osc pane on request, since
//! the two-column shape read as more separate concepts than it actually
//! was. Right column, untouched by that merge: the Amp Envelope beside
//! row 1 and one Filter pane spanning rows 2 and 3 (type pills, Cut/Res/
//! Key, the LFO row, and the cutoff Fade in/out rows). Every pane uses
//! `widgets::styled_pane`.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;

use super::effects_ui::WAVEFORM_ICONS;
use super::panel_probe::{invisible_probe, measure_once, MEASURED_SIZE_SAFETY_MARGIN};
use super::preset_ui::{preset_bar, PresetHost, PresetTarget};
use super::widgets::{
    adsr_indices, control_choice_pill, control_pill_row, indexed_pills, label_and_right_knobs,
    PillLook,
};
use super::widgets::{
    daw_toggle_button, draw_adsr_knob_cluster, knob_control_ui, labeled_knob, pan_knob_control_ui,
    pane_heading, pane_heading_width, percent_of_control, push_to_floor, right_aligned_knob,
    step_fine_knobs, styled_pane, AdsrLabels, KnobFormat, KnobSize, PaneHeading, KNOB_SPACING,
    PANE_LEFT_MARGIN, PANE_MARGIN, PILL_HEIGHT, PILL_SPACING, PILL_WIDTH, STEP_FORMAT,
};
use crate::{effects, parameters, ClapInstrumentHandle};

const MOD_TYPE_LABELS: [&str; 4] = ["Off", "FM", "AM", "RM"];
const FILTER_TYPE_LABELS: [&str; 4] = ["Off", "LP", "HP", "BP"];
const ROW_GAP: f32 = 4.0;
/// Deliberate extra room added to the *measured* Amp Envelope/Filter
/// column width (see `envelope_width` in `draw_triadic_synth_panel`) —
/// a plain requested widening, not derived from any measurement.
const RIGHT_COLUMN_EXTRA_WIDTH: f32 = 20.0;
/// `PILL_SPACING` (`widgets/panes.rs`, shared by every plugin's pill rows)
/// plus a bit more, for just the Mod-type and Filter-type pill rows —
/// kept as a local, TriadicSynth-only spacing rather than changing the
/// shared constant, so every other plugin's pill
/// spacing is untouched.
const WIDE_PILL_SPACING: f32 = PILL_SPACING + 2.0;

/// Extra room between the name strip and the waveform grid in an Osc
/// row; `KNOB_SPACING` alone read as cramped.
const OSC_COLUMN_GAP: f32 = 10.0;
/// Extra room between the waveform grid and the knob grid specifically
/// — wider than `OSC_COLUMN_GAP` on request, once the knob labels below
/// spelled out ("level" rather than "lvl") needed the extra clearance
/// to read as their own column rather than crowding the waveform icons.
const OSC_KNOB_GAP: f32 = 16.0;
/// The waveform-icon grid's own spacing (horizontal, vertical) — shared
/// with `mod_type_grid`'s 2x2 layout so both grids' gaps match exactly
/// (requested live), rather than each keeping its own independent
/// spacing constant.
const OSC_GRID_SPACING: egui::Vec2 = egui::vec2(2.0, 3.0);
/// Salts for the invisible measurement passes, so their widget ids never
/// collide with the real draws of the same content.
const WIDTH_PROBE_SALT: usize = 0x8542_79C1;
const OSC_MOD_PROBE_SALT: usize = 0xC2B2_AE35;
const OSC_UNISON_PROBE_SALT: usize = 0x9E37_79B9;
/// The Osc row's forced width over its own measured natural content
/// width (waveform grid + knob matrix + separator + Mod/Unison content)
/// — requested live once the wider pane margins made it read a little
/// cramped.
const OSC_ROW_WIDTH_EXTRA_FRACTION: f32 = 0.10;
/// Mod's own pill width for its 2x2 type matrix. Went from the shared
/// `PILL_WIDTH` down to 60% (too small to fit "Off"/"FM"/"AM"/"RM") and
/// back up to the full size once — this is a middle ground, pulled in
/// again once the full size read as needing the buttons "closer
/// together" (requested live). `mod_pill_width_fits_every_label`
/// guards the actual failure mode (text no longer fitting), so this
/// can be tuned by eye without silently regressing into that again.
const MOD_PILL_WIDTH: f32 = 24.0;
/// `mod_type_grid`'s own gap — no longer shared with the waveform
/// grid's `OSC_GRID_SPACING`: the horizontal gap specifically was asked
/// to shrink (twice now — "pulled closer together"), without asking to
/// also tighten the (unrelated) waveform grid. Vertical gap is still
/// shared: only the horizontal one was ever asked to change.
const MOD_GRID_SPACING: egui::Vec2 = egui::vec2(0.0, OSC_GRID_SPACING.y);
/// The mod-wheel toggle sitting above the Amount knob (`mod_contents`)
/// — deliberately smaller than `daw_toggle_button`'s usual size (few
/// users will ever touch it, per the live request that added it) but
/// still needs to fit "wheel" at a small font.
const MOD_WHEEL_TOGGLE_SIZE: egui::Vec2 = egui::vec2(32.0, PILL_HEIGHT);
const MOD_WHEEL_TOGGLE_FONT_SIZE: f32 = 9.0;
/// Mod's 2x2 type matrix plus its Amount knob column beside it — the
/// pure content width, no margins. Two `MOD_PILL_WIDTH` columns, the
/// grid's own horizontal gap between them, a small gap, then the width
/// of that column's own widest occupant: the mod-wheel toggle sitting
/// above the knob (`MOD_WHEEL_TOGGLE_SIZE.x`, 32px), wider than the
/// knob itself (`KnobSize::M`'s `20.0`) so it's what this uses — not a
/// runtime `max()` of the two, just the known-wider one picked by
/// inspection. Feeds `mod_unison_column_width`'s own content-side
/// budget (the title text usually wins, but this is the floor).
const MOD_CONTENT_WIDTH: f32 =
    MOD_PILL_WIDTH * 2.0 + MOD_GRID_SPACING.x + KNOB_SPACING + MOD_WHEEL_TOGGLE_SIZE.x;

/// Draws the panel's three rows and returns the real measured size (the
/// union of what was drawn, not `ui`'s available space), which
/// `measure_panel_size` uses to size the wrapper window.
pub(crate) fn draw_triadic_synth_panel(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    _track: &Arc<crate::audio::TrackHandle>,
    _test_note_held: &mut bool,
    preset_host: Option<&dyn PresetHost>,
) -> egui::Vec2 {
    let c = &handle.controls;
    let salt = Arc::as_ptr(handle) as usize;

    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    let target = PresetTarget {
        plugin_id: &handle.plugin_id,
        controls: c,
        host: preset_host,
    };
    let bar_rect = preset_bar(ui, &target, salt);
    ui.add_space(ROW_GAP);

    // Every pane is forced to one shared height and one shared width,
    // measured up front (invisible layout, zero paint). The Osc rows'
    // own height/width both come from whichever of the two distinct
    // "extra" sections (Mod, on rows 1-2; Unison, on row 3) makes for
    // the taller/wider combined row — they must share one size even
    // though their extra content differs in shape.
    let (osc_row_width, pane_height) = {
        let mut mod_probe = invisible_probe(ui, "mod_probe");
        let (mod_rect, ()) = styled_pane(&mut mod_probe, 0.0, None, |ui| {
            osc_row_contents(ui, c, 1, salt.wrapping_add(OSC_MOD_PROBE_SALT));
        });
        let mut unison_probe = invisible_probe(ui, "unison_probe");
        let (unison_rect, ()) = styled_pane(&mut unison_probe, 0.0, None, |ui| {
            osc_row_contents(ui, c, 3, salt.wrapping_add(OSC_UNISON_PROBE_SALT));
        });
        let width =
            mod_rect.width().max(unison_rect.width()) * (1.0 + OSC_ROW_WIDTH_EXTRA_FRACTION);
        // Unison's own height alone, not the taller of the two --
        // requested live once the Mod/Unison merge and the name-strip
        // move made the rows noticeably more compact and Unison stayed
        // the taller of the two. `styled_pane` only ever treats its own
        // `min_height` as a floor, never a clip, so if Mod's content
        // ever needed more room than this on some future change, that
        // row would just grow a little taller rather than losing
        // anything.
        let height = unison_rect.height();
        (width, height)
    };
    let envelope_width = {
        let mut probe = invisible_probe(ui, "probe");
        let (rect, ()) = styled_pane(&mut probe, 0.0, None, |ui| {
            envelope_contents(
                ui,
                handle,
                "Amp Envelope",
                salt.wrapping_add(WIDTH_PROBE_SALT),
            );
        });
        rect.width() + RIGHT_COLUMN_EXTRA_WIDTH
    };

    let scroll_size = egui::ScrollArea::both()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    draw_osc_row(ui, c, 1, salt, pane_height, Some(osc_row_width));
                    draw_osc_row(ui, c, 2, salt, pane_height, Some(osc_row_width));
                    draw_osc_row(ui, c, 3, salt, pane_height, Some(osc_row_width));
                });
                // Doubled from the ambient `ROW_GAP` `item_spacing` alone,
                // so the gap to the Output pane reads as wider than the
                // gaps between the three Osc rows themselves -- this pane
                // works on their combined output, not just another row.
                ui.add_space(ROW_GAP);
                // One merged pane now (used to be Envelope and Filter as
                // two separate panes): same total height as the three Osc
                // rows combined, including the two gaps between them.
                draw_output_box(
                    ui,
                    handle,
                    c,
                    salt,
                    pane_height * 3.0 + ROW_GAP * 2.0,
                    envelope_width,
                    pane_height,
                );
            });
        })
        .content_size;

    // `content_size` only covers the ScrollArea drawn above -- the
    // preset bar sits outside it (drawn before, per Drum Kit's own
    // "buttons first, content below" convention), so its own height
    // must be added back in or the wrapper window is sized a bar's
    // worth too short.
    egui::vec2(
        scroll_size.x.max(bar_rect.width()),
        scroll_size.y + bar_rect.height() + ROW_GAP,
    )
}

/// The panel's non-linear knobs outside the amp envelope (which follows
/// `widgets::adsr_cluster_format`), by param name, for
/// `effects_ui::panel_knob_formats`; `tapered_knobs_match_the_panel`
/// checks it against the knobs drawn.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Filter Cutoff" => Some(KnobFormat::Frequency),
        "Filter Fade In Time" | "Filter Fade Out Time" => Some(KnobFormat::SecondsFromMs),
        _ => None,
    }
}

/// This panel's real content size, laid out once headlessly and cached;
/// the layout depends only on which named controls exist.
pub(crate) fn measure_panel_size(
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
) -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    measure_once(&MEASURED, |ui| {
        let mut test_note_held = false;
        draw_triadic_synth_panel(ui, handle, track, &mut test_note_held, None)
            + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// The oscillator's own name, stacked one letter per line ("O"/"S"/"C"/
/// its number) in the current font and the instrument's own accent
/// color, in a narrow strip to the left of the row's waveform/knob/mod
/// content -- replaces the old horizontal "Osc N" heading that used to
/// sit above the whole row (moved on request, so the row reads as one
/// wide strip rather than a heading-topped card).
fn osc_name_strip(ui: &mut egui::Ui, osc_num: usize) {
    let accent = ui.visuals().selection.bg_fill;
    let chars = [
        'O',
        'S',
        'C',
        char::from_digit(osc_num as u32, 10).unwrap_or('?'),
    ];
    // An explicit, bounded column width (the widest glyph's own measured
    // width), not `ui.vertical_centered` -- centering needs a known
    // width to center *within*, and during the invisible width-
    // measuring probe this row's own width is unbounded (`fixed_width:
    // None`), so centering inflated this strip to egui's ~10,000pt
    // fallback and ballooned the whole row -- the exact crash class
    // `measured_size_is_finite_and_sane` exists to catch.
    let width = chars
        .iter()
        .map(|ch| {
            ui.painter()
                .layout_no_wrap(
                    ch.to_string(),
                    egui::FontId::proportional(crate::UI_FONT_SIZE),
                    accent,
                )
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    ui.allocate_ui_with_layout(
        egui::vec2(width, ui.available_height()),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for ch in chars {
                ui.label(
                    egui::RichText::new(ch)
                        .strong()
                        .size(crate::UI_FONT_SIZE)
                        .color(accent),
                );
            }
        },
    );
}

/// One oscillator's row: the 2x3 waveform-icon grid, a 2x2 grid of
/// mid-sized knobs (Lvl/Pan, Step/Fine) bottom-aligned, a vertical
/// separator, then that row's own "extra" section inline in the same
/// pane -- Mod for oscillators 1 and 2, Unison for oscillator 3 (see
/// `osc_row_contents`). `fixed_width`: forced to `osc_row_width`
/// (measured + widened 10%, see `draw_triadic_synth_panel`) at every
/// real call site; `None` only from the width-measuring probe itself,
/// which needs the row's own natural (unforced) width.
fn draw_osc_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    osc_num: usize,
    salt: usize,
    min_height: f32,
    fixed_width: Option<f32>,
) {
    styled_pane(ui, min_height, fixed_width, |ui| {
        osc_row_contents(ui, c, osc_num, salt);
    });
}

/// Split out so the width/height probes measure this exact content, same
/// reasoning as `unison_contents`. Oscillators 1 and 2 get "Mod -> Osc
/// {osc_num + 1}" as their own extra section; oscillator 3 gets Unison
/// instead -- this used to be a second pane of its own next to the Osc
/// card, merged into one pane on request (a vertical separator, not a
/// second `styled_pane`, marks the boundary between the two sections
/// now).
fn osc_row_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], osc_num: usize, salt: usize) {
    ui.horizontal(|ui| {
        osc_name_strip(ui, osc_num);
        ui.add_space((OSC_COLUMN_GAP - KNOB_SPACING).max(0.0));
        if let Some(wf) = find(c, &format!("Osc {osc_num} Waveform")) {
            let current = wf.value.get().round() as u8;
            // Deliberately accent-colored, even unselected: an old
            // oscilloscope-screen look (a dark "screen" behind an
            // accent-colored trace), requested live after trying
            // the neutral-gray version. The selected icon's own
            // solid accent fill (`selection.bg_fill`, read by
            // `waveform_icon_button` itself) is what still marks
            // the current waveform.
            // `Grid` defaults `min_col_width` to `interact_size.x`
            // (~40px), which padded the 24px icon columns apart.
            egui::Grid::new((salt, "wfgrid", osc_num))
                .min_col_width(24.0)
                .spacing(OSC_GRID_SPACING)
                .show(ui, |ui| {
                    for chunk in WAVEFORM_ICONS.chunks(2) {
                        for (name, val) in chunk {
                            if super::effects_ui::waveform_icon_button(ui, *val, current == *val)
                                .on_hover_text(*name)
                                .clicked()
                            {
                                crate::parameters::apply_user_edit(wf, *val as f32);
                            }
                        }
                        ui.end_row();
                    }
                });
        }
        // Top the ambient 4px spacing up to `OSC_KNOB_GAP` -- wider than
        // the name-strip/waveform gap, so the knob column (spelled-out
        // labels now) reads as clearly its own column.
        ui.add_space((OSC_KNOB_GAP - KNOB_SPACING).max(0.0));
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            // Bottom-up stacking flips add order: Step/Fine (lower)
            // is added first, Level/Pan (upper) after.
            ui.horizontal(|ui| {
                step_fine_knobs(
                    ui,
                    (salt, "tune", osc_num),
                    find(c, &format!("Osc {osc_num} Coarse")),
                    find(c, &format!("Osc {osc_num} Fine")),
                    KnobSize::M,
                );
            });
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, &format!("Osc {osc_num} Level")) {
                    labeled_knob(
                        ui,
                        "level",
                        (salt, "lvl", osc_num),
                        ctrl,
                        percent_of_control(ctrl),
                        false,
                    );
                }
                if let Some(ctrl) = find(c, &format!("Osc {osc_num} Pan")) {
                    labeled_knob(
                        ui,
                        "pan",
                        (salt, "pan", osc_num),
                        ctrl,
                        crate::ui::BIPOLAR_PAN_FORMAT,
                        true,
                    );
                }
            });
        });
        // Perpendicular to this horizontal row, so a plain vertical
        // line spanning the row's height -- the boundary between
        // this row's own osc content and its Mod/Unison section.
        ui.separator();
        if osc_num < 3 {
            mod_contents(ui, c, osc_num, osc_num + 1, salt);
        } else {
            unison_contents(ui, c, osc_num, salt);
        }
    });
}

/// The Mod/Unison column's shared width: wide enough for the pills+
/// knob content (`MOD_CONTENT_WIDTH`) *or* the wider of the two "Mod ->
/// Osc N" titles, whichever needs more room, plus the pane's own
/// margins. A compile-time const (the old `MOD_UNISON_COLUMN_WIDTH`)
/// had no way to know the title's own measured width, so it wrapped
/// once the pills grew back to a legible size — resolved at runtime
/// instead, the same way `envelope_width` already is elsewhere in this
/// file.
fn mod_unison_column_width(ui: &egui::Ui) -> f32 {
    let title_width =
        pane_heading_width(ui, "Mod -> Osc 2").max(pane_heading_width(ui, "Mod -> Osc 3"));
    MOD_CONTENT_WIDTH.max(title_width) + PANE_LEFT_MARGIN + PANE_MARGIN
}

/// The "Mod `source` -> Osc `target`" section: an Off/FM/AM/RM pill row
/// and a right-aligned Amount knob, inline inside oscillators 1 and 2's
/// own row now (used to be a separate pane of its own). Plain ASCII
/// `->`: the arrow glyph didn't render.
fn mod_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    source: usize,
    target: usize,
    salt: usize,
) {
    let ty = find(c, &format!("Mod Osc {source} -> Osc {target} Type"));
    let amount = find(c, &format!("Mod Osc {source} -> Osc {target} Amount"));
    let mod_wheel = find(c, &format!("Mod Osc {source} -> Osc {target} Mod Wheel"));
    let (Some(ty), Some(amount)) = (ty, amount) else {
        return;
    };
    ui.vertical(|ui| {
        ui.set_width(mod_unison_column_width(ui));
        // Ruled across the column exactly like `unison_contents`' heading
        // (same shared column width), so the two accent rules are the
        // same width (requested live: they read as different widths).
        pane_heading(ui, format!("Mod -> Osc {target}")).finish(ui, ui.max_rect().right());
        // Off/FM/AM/RM as a 2x2 matrix (was a single row of four) so it
        // lines up with the waveform grid's own lowest two rows.
        // `egui::Grid`'s own real height lands a shade taller than this
        // estimate; see the small slack in `mod_contents_height_never_
        // exceeds_its_target_min_height` rather than chasing an exact
        // match here.
        let content_height = 2.0 * PILL_HEIGHT + MOD_GRID_SPACING.y;
        push_to_floor(ui, content_height, |ui| {
            ui.horizontal(|ui| {
                mod_type_grid(ui, ty, (salt, "modgrid", source));
                // The mod-wheel toggle (`MOD_WHEEL_TOGGLE_SIZE`, see its
                // own doc comment) sits above the Amount knob, top-
                // aligned with Off/FM; the knob's own bottom lands flush
                // with the grid's (AM/RM's) bottom, closer to where
                // Unison's own last knob sits in its row (requested
                // live).
                ui.vertical(|ui| {
                    if let Some(mod_wheel) = mod_wheel {
                        let on = mod_wheel.value.get() >= 0.5;
                        if daw_toggle_button(
                            ui,
                            MOD_WHEEL_TOGGLE_SIZE,
                            on,
                            "wheel",
                            Some(MOD_WHEEL_TOGGLE_FONT_SIZE),
                            ui.visuals().selection.bg_fill,
                        )
                        .on_hover_text("Connect to mod wheel of midi keyboard")
                        .clicked()
                        {
                            parameters::apply_user_edit(mod_wheel, if on { 0.0 } else { 1.0 });
                        }
                    } else {
                        ui.add_space(PILL_HEIGHT + MOD_GRID_SPACING.y);
                    }
                    // A little narrower than the toggle above it --
                    // nudged right to sit roughly centered under it
                    // rather than sharing its left edge (`ui.vertical`'s
                    // own default alignment). Not `vertical_centered`:
                    // this column has no explicit width of its own, and
                    // that widget needs one during the invisible
                    // measurement pass or it balloons (the same crash
                    // class `osc_name_strip` was fixed for earlier).
                    ui.horizontal(|ui| {
                        ui.add_space((MOD_WHEEL_TOGGLE_SIZE.x - KnobSize::M.px()) / 2.0);
                        knob_control_ui(
                            ui,
                            egui::Id::new((salt, "modamt", source)),
                            amount,
                            KnobSize::M,
                            percent_of_control(amount),
                        )
                        .on_hover_text("Amount");
                    });
                });
            });
        });
    });
}

/// Off/FM/AM/RM as 2 columns x 2 rows (top-left Off, top-right FM,
/// bottom-left AM, bottom-right RM) instead of the Filter row's single
/// row of four -- same selection/click logic, `egui::Grid` laid out the
/// same way the waveform-icon grid already is.
fn mod_type_grid(ui: &mut egui::Ui, control: &effects::EffectControl, salt: impl std::hash::Hash) {
    egui::Grid::new(salt)
        .spacing(MOD_GRID_SPACING)
        .show(ui, |ui| {
            for (row, chunk) in MOD_TYPE_LABELS.chunks(2).enumerate() {
                for (col, label) in chunk.iter().enumerate() {
                    let i = row * 2 + col;
                    control_choice_pill(ui, control, i, label, MOD_PILL_WIDTH, PillLook::Neutral);
                }
                ui.end_row();
            }
        });
}

/// Osc 3's Unison (Voices/Detune/Width), the only place unison is
/// user-adjustable -- inline inside oscillator 3's own row now (used to
/// be a separate pane of its own, like Mod on rows 1-2).
fn unison_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], osc_num: usize, salt: usize) {
    ui.vertical(|ui| {
        ui.set_width(mod_unison_column_width(ui));
        pane_heading(ui, "Unison").finish(ui, ui.max_rect().right());
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Voices")) {
            right_aligned_knob(
                ui,
                "voices",
                (salt, "univ", osc_num),
                ctrl,
                KnobSize::M,
                KnobFormat::Steps { suffix: "" },
            );
        }
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Detune")) {
            right_aligned_knob(
                ui,
                "detune",
                (salt, "unid", osc_num),
                ctrl,
                KnobSize::M,
                KnobFormat::Raw {
                    decimals: 0,
                    suffix: "\u{a2}",
                },
            );
        }
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Width")) {
            right_aligned_knob(
                ui,
                "width",
                (salt, "uniw", osc_num),
                ctrl,
                KnobSize::M,
                percent_of_control(ctrl),
            );
        }
    });
}

/// The merged Output pane: Amp Envelope and Filter as two subsections of
/// one card (used to be two separate panes) so the card itself reads as
/// "this works on the combined output of all three Osc rows," per its
/// own doubled left-hand gap from the Osc column (`draw_triadic_synth_
/// panel`). `envelope_height` bounds the Envelope subsection to its own
/// budget (an `allocate_ui_with_layout` child, same technique `styled_
/// pane` itself uses to bound a whole pane) so its own `push_to_floor`
/// lands at the Envelope subsection's own floor, not the merged card's
/// -- without that bound, the Envelope's cluster would push almost all
/// the way to the bottom of the whole (now much taller) card, leaving
/// Filter almost no room. Filter gets whatever's left after the
/// separator, unbounded like it always was, since it already ends in
/// its own `push_to_floor` calls (`fade_row`'s knobs) that only need
/// `ui`'s own remaining height, not a second nested budget.
fn draw_output_box(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
    fixed_width: f32,
    envelope_height: f32,
) {
    let (rect, headings) = styled_pane(ui, min_height, Some(fixed_width), |ui| {
        // `styled_pane`'s own `content_ui` inherits the *layout
        // direction* of whatever `Ui` built it, never resets to a fresh
        // top-down default (`StyleGuideAndTips.md`'s own documented
        // pitfall) -- here that's the horizontal row
        // `draw_triadic_synth_panel` lays the Osc column and this pane
        // out in. Wrapping the whole body in `ui.vertical` (the guide's
        // own fix, same shape `unison_contents` already uses) forces it
        // back, so the bare `ui.separator()` between Amp Envelope and
        // Filter draws as the horizontal rule it should be, not a
        // stray vertical one.
        ui.vertical(|ui| {
            let envelope = ui
                .allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), envelope_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| envelope_contents(ui, handle, "Amp Envelope", salt),
                )
                .inner;
            ui.separator();
            [envelope, filter_contents(ui, c, salt)]
        })
        .inner
    });
    for heading in headings {
        heading.finish_in_pane(ui, rect);
    }
}

/// One AHDSR cluster's contents, shared by the real boxes and the width
/// probe; its heading's rule is the pane's to finish.
fn envelope_contents(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    title: &str,
    salt: usize,
) -> PaneHeading {
    ui.vertical(|ui| {
        let heading = pane_heading(ui, title);
        if let Some(indices) = adsr_indices(&handle.controls) {
            // No more floor-push: that anchored the knobs to the bottom
            // of a short, standalone Envelope pane so they lined up with
            // an Osc row's own bottom-aligned knobs beside it. Now that
            // Envelope sits above Filter in one taller merged pane
            // instead, the knobs read more naturally right under the
            // title, with the ordinary pane spacing between them.
            draw_adsr_knob_cluster(ui, handle, &indices, salt, AdsrLabels::Short, 1.0);
        }
        heading
    })
    .inner
}

/// Filter controls: the title, the Off/LP/HP/BP pills under it, the
/// Cut/Res/Key knobs, then the LFO row set off by separators, then the
/// cutoff Fade in / Fade out rows -- the last three all `knob_row`s.
/// Content only (no pane wrapper), same shape as `envelope_contents`,
/// shared by the real Output pane and the width probe.
fn filter_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> PaneHeading {
    ui.vertical(|ui| {
        let heading = pane_heading(ui, "Filter");
        if let Some(ty) = find(c, "Filter Type") {
            control_pill_row(
                ui,
                ty,
                &indexed_pills(&FILTER_TYPE_LABELS),
                PILL_WIDTH,
                WIDE_PILL_SPACING,
                PillLook::Neutral,
            );
        }
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "Filter Cutoff") {
                labeled_knob_m(ui, "cut", (salt, "cut"), ctrl, KnobFormat::Frequency);
            }
            if let Some(ctrl) = find(c, "Filter Resonance") {
                labeled_knob_m(ui, "res", (salt, "res"), ctrl, percent_of_control(ctrl));
            }
            if let Some(ctrl) = find(c, "Filter Keytrack") {
                labeled_knob_m(ui, "key", (salt, "fkey"), ctrl, percent_of_control(ctrl));
            }
        });
        ui.separator();
        let lfo: Vec<RowKnob> = [
            ("LFO Rate", "lrate", "Rate"),
            ("LFO Pitch Depth", "lpit", "Pitch depth"),
            ("LFO Filter Depth", "lflt", "Filter depth"),
            ("LFO Amp Depth", "lamp", "Amp depth"),
        ]
        .into_iter()
        .filter_map(|(name, tag, hover)| {
            let control = find(c, name)?;
            let format = if name == "LFO Rate" {
                KnobFormat::Raw {
                    decimals: 1,
                    suffix: " Hz",
                }
            } else {
                percent_of_control(control)
            };
            Some(RowKnob {
                tag,
                control,
                format,
                hover: hover.to_string(),
                centered: false,
            })
        })
        .collect();
        knob_row(ui, "LFO", salt, &lfo);
        ui.separator();
        fade_row(ui, c, salt, "fade in", "In");
        fade_row(ui, c, salt, "fade out", "Out");
        heading
    })
    .inner
}

/// One unlabeled mid-sized knob in a `knob_row`. `centered`: a bipolar
/// knob drawn like Pan (`pan_knob_control_ui`), no arc at its midpoint.
struct RowKnob<'a> {
    tag: &'static str,
    control: &'a effects::EffectControl,
    format: KnobFormat,
    hover: String,
    centered: bool,
}

/// A row with its one word on the left and `knobs` right-aligned, in
/// the order given (added right-to-left, so reversed on the way in).
fn knob_row(ui: &mut egui::Ui, label: &str, salt: usize, knobs: &[RowKnob<'_>]) {
    label_and_right_knobs(ui, label, None, |ui| {
        for knob in knobs.iter().rev() {
            let id = egui::Id::new((salt, knob.tag));
            let response = if knob.centered {
                pan_knob_control_ui(ui, id, knob.control, KnobSize::M, knob.format)
            } else {
                knob_control_ui(ui, id, knob.control, KnobSize::M, knob.format)
            };
            response.on_hover_text(&knob.hover);
        }
    });
}

/// One cutoff-fade row: the time knob (the amp Attack knob's own 0-32 s
/// curve via `KnobFormat::SecondsFromMs`, with no tension knob on it)
/// and the semitone knob (the oscillators' Step format), which rests at
/// the top (0 st, no fade): fade in starts that many semitones above or
/// below the set cutoff and glides to it; fade out is the same, for where
/// the cutoff heads after release. `which` is "In"/"Out", the param
/// names' own middle word.
fn fade_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    label: &str,
    which: &str,
) {
    let time = find(c, &format!("Filter Fade {which} Time"));
    let amount = find(c, &format!("Filter Fade {which} Semitones"));
    let (Some(time), Some(amount)) = (time, amount) else {
        return;
    };
    let (time_tag, amount_tag) = if which == "In" {
        ("fadet_in", "fadea_in")
    } else {
        ("fadet_out", "fadea_out")
    };
    let knobs = [
        RowKnob {
            tag: time_tag,
            control: time,
            format: KnobFormat::SecondsFromMs,
            hover: format!("{label} time"),
            centered: false,
        },
        RowKnob {
            tag: amount_tag,
            control: amount,
            format: STEP_FORMAT,
            hover: format!(
                "{label}: how many semitones below (left) or above (right) the set cutoff it {}",
                if which == "In" { "starts" } else { "ends" }
            ),
            centered: true,
        },
    ];
    knob_row(ui, label, salt, &knobs);
}

fn labeled_knob_m(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    format: KnobFormat,
) {
    ui.vertical(|ui| {
        ui.label(label);
        knob_control_ui(ui, egui::Id::new(salt), control, KnobSize::M, format);
    });
}

#[cfg(test)]
mod osc_row_width_regression_probe {
    use super::*;

    fn osc1_controls() -> Vec<effects::EffectControl> {
        [
            ("Osc 1 Waveform", 0.0, 5.0, 0.0),
            ("Osc 1 Coarse", -24.0, 24.0, 0.0),
            ("Osc 1 Fine", -100.0, 100.0, 0.0),
            ("Osc 1 Level", 0.0, 1.0, 1.0),
            ("Osc 1 Pan", -1.0, 1.0, 0.0),
        ]
        .into_iter()
        .map(|(name, min, max, default)| {
            effects::EffectControl::new(
                name.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(default)),
                min,
                max,
                default,
            )
        })
        .collect()
    }

    /// `widgets::width_ballooning_regression_probe` at the call site
    /// that hit it: a content-sized Osc row handed `Align::Center` an
    /// unbounded frame. `osc1_controls` has no Mod controls, so the
    /// row's own Mod section is absent (a plain no-op guard in
    /// `mod_contents`) -- this only exercises the osc-only portion's own
    /// sizing, which is exactly what this regression is about.
    #[test]
    fn osc_row_does_not_balloon_in_an_ultra_wide_row() {
        let controls = osc1_controls();
        let ctx = egui::Context::default();
        let mut width = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(3000.0);
                width = ui
                    .horizontal(|ui| draw_osc_row(ui, &controls, 1, 1, 0.0, None))
                    .response
                    .rect
                    .width();
            });
        });
        assert!(
            width < 300.0,
            "Osc row ballooned to the row's width instead of its own content: {width}px"
        );
    }

    /// Bounding the column to the knob's diameter wrapped "step"/"fine";
    /// a single knob+label column must render one text line high.
    #[test]
    fn step_label_does_not_wrap_onto_two_lines() {
        let controls = osc1_controls();
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(ctrl) = find(&controls, "Osc 1 Coarse") {
                    height = ui
                        .horizontal(|ui| {
                            labeled_knob(
                                ui,
                                "step",
                                (1usize, "probe"),
                                ctrl,
                                KnobFormat::Raw {
                                    decimals: 0,
                                    suffix: " st",
                                },
                                true,
                            )
                        })
                        .response
                        .rect
                        .height();
                }
            });
        });
        assert!(height < 45.0, "\"Step\" label wrapped onto a second line (knob + one text line should be well under 45px): {height}px");
    }
}

#[cfg(test)]
mod pane_height_regression_probe {
    use super::*;

    fn mod_controls() -> Vec<effects::EffectControl> {
        [
            ("Mod Osc 1 -> Osc 2 Type", 0.0, 3.0, 0.0),
            ("Mod Osc 1 -> Osc 2 Amount", 0.0, 1.0, 0.0),
        ]
        .into_iter()
        .map(|(name, min, max, default)| {
            effects::EffectControl::new(
                name.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(default)),
                min,
                max,
                default,
            )
        })
        .collect()
    }

    /// `Layout::bottom_up` wrapping a single child reports ~10px more
    /// than its budget, which made the Mod section taller than the row's
    /// own Osc content; `push_to_floor` reports only used space. Wraps
    /// `mod_contents` in its own `styled_pane` here (unlike production,
    /// where it's inline inside the wider Osc row's pane) purely to give
    /// it the same fixed height budget `draw_osc_row` would, so this
    /// still catches the same regression in isolation.
    #[test]
    fn mod_contents_height_never_exceeds_its_target_min_height() {
        let controls = mod_controls();
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let target_min_height = 97.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_height(400.0);
                height = ui
                    .horizontal(|ui| {
                        styled_pane(ui, target_min_height, None, |ui| {
                            mod_contents(ui, &controls, 1, 2, 1)
                        })
                        .0
                    })
                    .inner
                    .height();
            });
        });
        // A few px of slack, not an exact match: `target_min_height`
        // here is a stand-in for whatever `pane_height` (Unison-driven,
        // `draw_triadic_synth_panel`) happens to measure as in the real
        // app, and `egui::Grid`'s own real height can land a couple px
        // off a hand-computed budget. This test's real job is catching
        // the historical ballooning-to-thousands-of-px crash class, not
        // pixel-perfect budgeting.
        let slack = 4.0_f32;
        assert!(height <= target_min_height + slack, "Mod contents grew to {height}px, well past its {target_min_height}px target plus slack (an Osc row's own height)");
    }

    /// `MOD_PILL_WIDTH` has been tuned by eye more than once (see its own
    /// doc comment) -- this is the actual failure mode to guard rather
    /// than a specific pixel value: "Off" (the widest of the four
    /// labels) must still fit inside its own pill, with a little
    /// breathing room, at whatever width gets picked.
    #[test]
    fn mod_pill_width_fits_every_label() {
        let ctx = egui::Context::default();
        let mut widest = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for label in MOD_TYPE_LABELS {
                    let w = ui.fonts(|f| {
                        f.layout_no_wrap(
                            label.to_string(),
                            egui::FontId::proportional(crate::UI_FONT_SIZE),
                            egui::Color32::WHITE,
                        )
                        .size()
                        .x
                    });
                    widest = widest.max(w);
                }
            });
        });
        assert!(
            MOD_PILL_WIDTH >= widest + 2.0,
            "MOD_PILL_WIDTH ({MOD_PILL_WIDTH}px) is too narrow for the widest label ({widest}px) plus a little breathing room"
        );
    }

    /// `MOD_PILL_WIDTH` above has its own guard for exactly this failure
    /// mode (a hand-tuned width silently regressing past what its own
    /// label needs); `MOD_WHEEL_TOGGLE_SIZE` picks a width for "wheel"
    /// the same way and had no equivalent guard until an adversarial
    /// review pointed out the inconsistency.
    #[test]
    fn mod_wheel_toggle_width_fits_its_own_label() {
        let ctx = egui::Context::default();
        let mut width = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                width = ui.fonts(|f| {
                    f.layout_no_wrap(
                        "wheel".to_string(),
                        egui::FontId::proportional(MOD_WHEEL_TOGGLE_FONT_SIZE),
                        egui::Color32::WHITE,
                    )
                    .size()
                    .x
                });
            });
        });
        assert!(
            MOD_WHEEL_TOGGLE_SIZE.x >= width + 2.0,
            "MOD_WHEEL_TOGGLE_SIZE.x ({}px) is too narrow for \"wheel\" ({width}px) plus a little breathing room",
            MOD_WHEEL_TOGGLE_SIZE.x
        );
    }
}

#[cfg(test)]
mod output_pane_regression_probe {
    use super::*;

    /// Every control both `envelope_contents` and `filter_contents` look
    /// up, at the plugin's own ranges -- one handle for the merged Output
    /// pane, replacing the two separate pre-merge fixtures.
    fn output_controls() -> Vec<effects::EffectControl> {
        let amp_env = super::super::widgets::ADSR_PARAM_NAMES.iter().map(|name| {
            effects::EffectControl::new(
                name.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
                0.0,
                1.0,
                0.0,
            )
        });
        let filter = [
            ("Filter Type", 0.0, 3.0, 0.0),
            ("Filter Cutoff", 20.0, 20000.0, 20000.0),
            ("Filter Resonance", 0.0, 100.0, 0.0),
            ("Filter Keytrack", 0.0, 100.0, 0.0),
            ("LFO Rate", 0.05, 20.0, 2.0),
            ("LFO Pitch Depth", 0.0, 100.0, 0.0),
            ("LFO Filter Depth", 0.0, 100.0, 0.0),
            ("LFO Amp Depth", 0.0, 100.0, 0.0),
            ("Filter Fade In Time", 0.0, 32000.0, 200.0),
            ("Filter Fade In Semitones", -48.0, 48.0, 0.0),
            ("Filter Fade Out Time", 0.0, 32000.0, 200.0),
            ("Filter Fade Out Semitones", -48.0, 48.0, 0.0),
        ]
        .into_iter()
        .map(|(name, min, max, default)| {
            effects::EffectControl::new(
                name.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(default)),
                min,
                max,
                default,
            )
        });
        amp_env.chain(filter).collect()
    }

    fn synthetic_handle(controls: Vec<effects::EffectControl>) -> Arc<ClapInstrumentHandle> {
        Arc::new(ClapInstrumentHandle {
            plugin_path: std::path::PathBuf::new(),
            plugin_id: "probe".to_string(),
            display_name: "probe".to_string(),
            controls,
            sample_path: std::sync::Mutex::new(None),
        })
    }

    /// The merged Output pane (Amp Envelope + Filter as two subsections
    /// of one card, `draw_output_box`) must fit inside the three-Osc-
    /// rows-combined height it's given, the Envelope subsection bounded
    /// to its own one-row budget so its `push_to_floor` can't eat into
    /// Filter's own space -- replaces the two separate pre-merge probes
    /// (`amp_envelope_box_height_never_exceeds_its_target_min_height`,
    /// `filter_box_fits_the_two_row_height_it_is_given`) now that both
    /// live in one pane.
    #[test]
    fn output_box_fits_the_three_row_height_it_is_given() {
        let handle = synthetic_handle(output_controls());
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let pane_height = 97.0_f32;
        let target_min_height = pane_height * 3.0 + ROW_GAP * 2.0;
        let target_width = 160.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_height(600.0);
                height = ui
                    .horizontal(|ui| {
                        draw_output_box(
                            ui,
                            &handle,
                            &handle.controls,
                            1,
                            target_min_height,
                            target_width,
                            pane_height,
                        )
                    })
                    .response
                    .rect
                    .height();
            });
        });
        assert!(height <= target_min_height, "Output box grew to {height}px, taller than the {target_min_height}px target (three Osc rows combined, incl. gaps)");
    }

    /// The amp envelope's and the filter's knobs against
    /// `panel_knob_formats`.
    #[test]
    fn tapered_knobs_match_the_panel() {
        let handle = synthetic_handle(output_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            true,
            &handle.controls,
            |ui| {
                ui.horizontal(|ui| {
                    draw_output_box(ui, &handle, &handle.controls, 1, 300.0, 160.0, 97.0)
                });
            },
        );
    }
}

#[cfg(test)]
mod measure_panel_size_regression {
    use crate::{InstrumentKind, InstrumentSlot, SlimphonicApp};

    /// Reported live: dragging TriadicSynth onto a track crashed the
    /// whole app (MESA DRI3 `xcb_dri3_pixmap_from_buffer` allocation
    /// failure, then a winit event-loop abort) the very first time this
    /// panel was measured with real controls. Root cause: `mod_contents`/
    /// `unison_contents` both end in a `right_aligned_knob`, whose
    /// `Layout::right_to_left` has no natural width of its own -- it
    /// always stretches to fill whatever it's given. The Osc/Mod merge
    /// (`osc_row_contents`) dropped the fixed `MOD_COLUMN_WIDTH` bound
    /// those sections used to be drawn at and measured them with `fixed_
    /// width: None` instead, so on the *real* `measure_panel_size` path
    /// (a fresh headless `egui::Context` with no `screen_rect` set) they
    /// ballooned out to `egui`'s ~10,000pt fallback screen size instead
    /// of their own small intrinsic width -- a synthetic test fixture
    /// missing the Mod/Unison controls entirely masked this in the
    /// existing `osc_row_width_regression_probe`. Mirrors `effects_ui.
    /// rs`'s real call to `measure_panel_size` on the exact path a
    /// drag-onto-a-track takes (`add_track` -> `open_editor_exclusively`),
    /// with a real loaded TriadicSynth handle rather than a synthetic
    /// fixture, so this exercises the Mod/Unison controls for real.
    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let ctx = eframe::egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let track = app.tracks[idx].track.clone();
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            super::draw_triadic_synth_panel(ui, handle, &track, &mut false, None);
        });
        // Mod -> Osc 2, Mod -> Osc 3, Unison, Amp Envelope, Filter.
        assert_eq!(rules, 5);
    }

    /// The shared preset bar (Init / Load / Save) sits at the panel's top.
    #[test]
    fn panel_shows_the_preset_bar() {
        let ctx = eframe::egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let track = app.tracks[idx].track.clone();
        let texts = crate::ui::preset_ui::painted_texts(|ui| {
            super::draw_triadic_synth_panel(ui, handle, &track, &mut false, None);
        });
        assert!(crate::ui::preset_ui::shows_preset_bar(&texts), "{texts:?}");
    }

    #[test]
    fn measured_size_is_finite_and_sane() {
        let ctx = eframe::egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let track_handle = app.tracks[idx].track.clone();
        let size = super::measure_panel_size(&handle, &track_handle);
        assert!(
            size.x.is_finite() && size.y.is_finite(),
            "measured size is not finite: {size:?}"
        );
        assert!(
            size.x > 0.0 && size.y > 0.0,
            "measured size is not positive: {size:?}"
        );
        assert!(
            size.x < 1000.0 && size.y < 1000.0,
            "measured size is implausibly large -- likely ballooned to \
             egui's unbounded-headless-pass fallback width again: {size:?}"
        );
    }

    /// The Load dialog opens below the Load button at the top of the
    /// synth window, so it must fit within the panel's own height or its
    /// bottom (the Load/Add-library buttons) falls outside the window.
    #[test]
    fn load_dialog_fits_within_the_synth_panel() {
        let ctx = eframe::egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let panel = super::measure_panel_size(&handle, &app.tracks[idx].track);

        let ctx = eframe::egui::Context::default();
        let open_id = eframe::egui::Id::new("load_probe");
        ctx.memory_mut(|m| m.data.insert_temp(open_id, true));
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                eframe::egui::CentralPanel::default().show(ctx, |ui| {
                    let anchor = ui.button("Load");
                    crate::ui::preset_ui::draw_load_popup(
                        ui,
                        &anchor,
                        &crate::ui::preset_ui::PresetTarget {
                            plugin_id: &handle.plugin_id,
                            controls: &handle.controls,
                            host: None,
                        },
                        open_id,
                        open_id.with("last"),
                    );
                });
            });
        }
        let dialog = ctx
            .memory(|m| m.area_rect(open_id.with("area")))
            .expect("the dialog should have been drawn");
        // Bottom edge, not just height: the dialog opens below the Load
        // button, which sits in the panel's top row here as in the app.
        assert!(
            dialog.bottom() <= panel.y,
            "Load dialog ends at {}px ({}px tall), the synth panel is only {}px",
            dialog.bottom(),
            dialog.height(),
            panel.y
        );
    }

    /// Selecting a preset in the Load dialog loads it right away and
    /// leaves the dialog open, so Down, Down auditions two presets.
    #[test]
    fn selecting_a_preset_with_the_arrow_keys_loads_it_and_keeps_browsing() {
        let ctx = eframe::egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let control = &handle.controls[0];
        let ext = crate::presets::preset_extension(&handle.plugin_id);

        let dir = std::env::temp_dir().join(format!(
            "slimphonic_preset_browse_test_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, t) in [("A", 0.25_f32), ("B", 0.75)] {
            let value = control.min() + t * (control.max() - control.min());
            let params = [(control.name().to_string(), value)].into_iter().collect();
            let preset = crate::presets::PresetFile::new(
                handle.plugin_id.clone(),
                String::new(),
                String::new(),
                String::new(),
                params,
            );
            crate::presets::save_preset(&dir.join(format!("{name}.{ext}")), &preset).unwrap();
        }
        let expect = |t: f32| control.min() + t * (control.max() - control.min());

        let ctx = eframe::egui::Context::default();
        let open_id = eframe::egui::Id::new("load_probe");
        ctx.memory_mut(|m| {
            m.data.insert_temp(open_id, true);
            m.data.insert_temp(open_id.with("dir"), dir.clone());
        });
        let frame = |events: Vec<eframe::egui::Event>| {
            let input = eframe::egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                eframe::egui::CentralPanel::default().show(ctx, |ui| {
                    let anchor = ui.button("Load");
                    crate::ui::preset_ui::draw_load_popup(
                        ui,
                        &anchor,
                        &crate::ui::preset_ui::PresetTarget {
                            plugin_id: &handle.plugin_id,
                            controls: &handle.controls,
                            host: None,
                        },
                        open_id,
                        open_id.with("last"),
                    );
                });
            });
        };
        let down = || eframe::egui::Event::Key {
            key: eframe::egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: eframe::egui::Modifiers::NONE,
        };
        frame(vec![]);
        frame(vec![down()]);
        assert_eq!(control.value.get(), expect(0.25), "first preset loaded");
        frame(vec![down()]);
        assert_eq!(control.value.get(), expect(0.75), "second preset loaded");
        let still_open: bool = ctx.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
        assert!(still_open, "browsing keeps the dialog open");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
