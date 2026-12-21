//! TriadicSynth's dedicated editor panel. Leftmost, the Pitch and LFO -> Osc pane
//! (`lfo_pane.rs`), as wide as the Output pane, joined by a level line to the Osc
//! rows its targets move. Then the Osc column: one wider pane per
//! oscillator (`draw_osc_row`/`osc_row_contents`) — the display block
//! (`osc_display_block`: an XY scope of the waveform, the Waveform
//! scrollbar under it, the Freedom/Chaos scrollbar beside it), the
//! two lines of four large knobs (level/pan/step/fine over the envelope), a vertical separator,
//! then that row's own "extra" section inline in the same pane: Osc 1
//! and 2 get "Mod -> Osc 2"/"Mod -> Osc 3", Osc 3 gets Unison, in the
//! same pane, since they belong to that oscillator. Right column: one
//! Output pane with the Filter
//! (type pills, C1/C2 comb buttons, Cut/Res/Key/Mix, the Fade in/out rows, the LFO row,
//! then the Gain knob under its Out heading). Every pane uses
//! `widgets::styled_pane`; their shared sizes are measured once per panel
//! (`panel_layout`), the Osc rows made tall enough that the three of them
//! end level with the taller of the two side columns.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;

use super::icons::LEADS_TO;
use super::pace::repaint_delay_for;
use super::panel_probe::{invisible_probe, PerScale};
use super::preset_ui::{preset_bar, PresetHost, PresetTarget};
use super::widgets::{
    control_choice_pill, control_cycle_pill, control_pill_scrollbar, control_pills, heard_shown,
    indexed_pills, label_and_right_knobs, paint_phosphor_xy, paint_trace, scope_screen,
    CycleValues, PillSpec, ScrollAxis, ScrollSteps, SCROLLBAR_THICKNESS,
};
use super::widgets::{
    draw_adsr_knob_cluster, knob_column, knob_control_ui, labeled_knob_width, on_floor,
    pan_knob_control_ui, pane_heading, pane_heading_width, percent_of_control,
    pill_button_look_font, pill_width_padded, push_to_floor, right_aligned_knob, styled_pane,
    text_width, top_row_gap, with_full_name, AdsrLabels, AdsrLayout, KnobFormat, KnobSize,
    PaneHeading, ADSR_KNOB_SPACING, FINE_FORMAT, KNOB_SPACING, PANEL_ROW_GAP, PILL_HEIGHT,
    PILL_SPACING, PILL_WIDTH, STEP_FORMAT, TOP_ROW_GAP,
};
use crate::{effects, parameters, texts, InstrumentHandle};

mod lfo_pane;
mod scope;
use chaos_osc::basic::BasicWave;
use chaos_osc::waveform::{self, OscWave};
use scope::{StaticTrace, STATIC_POINTS};

const MOD_TYPE_LABELS: [&str; 4] = ["Off", "FM", "AM", "RM"];
/// The filter buttons after Off, each cycling off, once, twice. Filter
/// Type's values as the plugin's `params.rs` has them: 1 LP, 2 HP, 3 BP,
/// 4 C1, 6 C2, each twice at 8, 9, 10, 5, 7 (`the_filter_buttons_follow_the_plugin`).
const FILTER_PILLS: [(&str, CycleValues, &str); 5] = [
    (
        "LP",
        CycleValues {
            off: 0,
            once: 1,
            twice: 8,
        },
        "triadic.filter.low_pass",
    ),
    (
        "HP",
        CycleValues {
            off: 0,
            once: 2,
            twice: 9,
        },
        "triadic.filter.high_pass",
    ),
    (
        "BP",
        CycleValues {
            off: 0,
            once: 3,
            twice: 10,
        },
        "triadic.filter.band_pass",
    ),
    (
        "C1",
        CycleValues {
            off: 0,
            once: 4,
            twice: 5,
        },
        "triadic.filter.comb_all",
    ),
    (
        "C2",
        CycleValues {
            off: 0,
            once: 6,
            twice: 7,
        },
        "triadic.filter.comb_odd",
    ),
];
/// Between the panel's three columns (the left pane, the Osc rows, Output): one width for
/// both gaps (Bram, 2026-11-04).
const COLUMN_GAP: f32 = 18.0;
/// `PILL_SPACING` (`widgets/panes.rs`, shared by every plugin's pill rows)
/// plus a bit more, for just the Mod-type and Filter-type pill rows —
/// kept as a local, TriadicSynth-only spacing rather than changing the
/// shared constant, so every other plugin's pill
/// spacing is untouched.
const WIDE_PILL_SPACING: f32 = PILL_SPACING + 2.0;

/// Extra room between the name strip and the display block in an Osc
/// row; `KNOB_SPACING` alone read as cramped.
const OSC_COLUMN_GAP: f32 = 10.0;
/// Extra room between the display block and the knob grid: the knob
/// labels need the clearance to read as their own column.
const OSC_KNOB_GAP: f32 = 16.0;
/// The gap between the display and its two scrollbars.
const SCOPE_BAR_GAP: f32 = 3.0;
/// The display block's side when nothing measured it (a row without
/// Unison controls, in tests): never smaller than this.
const MIN_BLOCK_SIDE: f32 = 48.0;
/// How often an animated display asks for a frame: about 30 fps.
const SCOPE_FRAME: std::time::Duration = std::time::Duration::from_millis(33);
/// The same while the audio engine is busy (`audio_load::is_busy`, the CPU
/// light at 70 % until it falls under 50 %): 10 fps, since an editor's
/// repaints are the whole app's. The trace keeps its speed (it advances by
/// wall time), only in coarser steps.
const SCOPE_FRAME_BUSY: std::time::Duration = std::time::Duration::from_millis(100);
/// Salts for the invisible measurement passes, so their widget ids never
/// collide with the real draws of the same content.
const BLOCK_PROBE_SALT: usize = 0x2545_F491;
const OSC_MOD_PROBE_SALT: usize = 0xC2B2_AE35;
const OSC_UNISON_PROBE_SALT: usize = 0x9E37_79B9;
const FILTER_PROBE_SALT: usize = 0x27D4_EB2F;
const OUTPUT_PROBE_SALT: usize = 0x1656_67B1;
const LEFT_PROBE_SALT: usize = 0x85EB_CA6B;
/// The room either side of a label in Mod's type pills and its wheel
/// toggle: every pill is the widest label plus this twice, so the four
/// read as one matrix of equal cells.
const MOD_PILL_PAD: f32 = 3.0;
/// The gap between Mod's matrix cells, both ways.
const MOD_GRID_GAP: f32 = 2.0;
/// The wider gap between the type matrix and the wheel/Amount column:
/// those two set how much, not which kind of, modulation.
const MOD_AMOUNT_GAP: f32 = 8.0;
/// One type pill's width: the widest of Off/FM/AM/RM plus
/// `MOD_PILL_PAD` either side.
fn mod_cell_width(ui: &egui::Ui) -> f32 {
    pill_width_padded(
        ui,
        &MOD_TYPE_LABELS,
        &egui::FontId::proportional(crate::UI_FONT_SIZE),
        2.0 * MOD_PILL_PAD,
        0.0,
    )
    .ceil()
}

/// The wheel/Amount column's width: "wheel" at its small font plus
/// `MOD_PILL_PAD` either side, never narrower than the knob.
fn mod_amount_column_width(ui: &egui::Ui) -> f32 {
    pill_width_padded(
        ui,
        &["wheel"],
        &crate::fonts::small_font(),
        2.0 * MOD_PILL_PAD,
        KnobSize::M.px(),
    )
    .ceil()
}

/// Mod's content width, no margins: the 2x2 type matrix, the wider gap,
/// then the wheel/Amount column.
fn mod_content_width(ui: &egui::Ui) -> f32 {
    2.0 * mod_cell_width(ui) + MOD_GRID_GAP + MOD_AMOUNT_GAP + mod_amount_column_width(ui)
}

/// Draws the panel's three rows and returns the real measured size (the
/// union of what was drawn, not `ui`'s available space), which
/// `measure_panel_size` uses to size the wrapper window.
pub(crate) fn draw_triadic_synth_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    _track: &Arc<crate::audio::TrackHandle>,
    _test_note_held: &mut bool,
    preset_host: Option<&dyn PresetHost>,
) -> egui::Vec2 {
    let c = &handle.controls;
    let salt = Arc::as_ptr(handle) as usize;

    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    let target = PresetTarget {
        plugin_id: handle.plugin_id(),
        controls: c,
        host: preset_host,
    };
    let bar_rect = preset_bar(ui, &target, salt, None);
    top_row_gap(ui);

    let PanelLayout {
        block_side,
        osc_row_width,
        pane_height,
        output_width,
    } = panel_layout(ui, handle, salt);

    let scroll_size = crate::ui::widgets::panel_scroll_area()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                // Three columns, the Pitch and LFO -> Osc pane (as wide as the
                // Output pane), the Osc rows and the Output pane, one `COLUMN_GAP`
                // apart: wider than the gaps between the Osc rows, since each
                // column works on all three.
                let top = ui.cursor().top();
                let rows_height = pane_height * 3.0 + PANEL_ROW_GAP * 2.0;
                let (heard, lfo) = lfo_pane::left_column(ui, c, salt, rows_height, output_width);
                ui.add_space(COLUMN_GAP - PANEL_ROW_GAP);
                let osc_rows = ui.vertical(|ui| {
                    draw_osc_row(ui, c, 1, salt, pane_height, Some(osc_row_width), block_side);
                    draw_osc_row(ui, c, 2, salt, pane_height, Some(osc_row_width), block_side);
                    draw_osc_row(ui, c, 3, salt, pane_height, Some(osc_row_width), block_side);
                });
                let osc_left = osc_rows.response.rect.left();
                for rope in lfo_pane::ropes(ui, &heard, lfo.right(), top, pane_height, osc_left) {
                    ui.painter().add(rope);
                }
                ui.add_space(COLUMN_GAP - PANEL_ROW_GAP);
                // As tall as the three Osc rows combined, including the
                // two gaps between them.
                draw_output_box(
                    ui,
                    c,
                    salt,
                    pane_height * 3.0 + PANEL_ROW_GAP * 2.0,
                    output_width,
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
        scroll_size.y + bar_rect.height() + TOP_ROW_GAP,
    )
}

/// The sizes every pane is forced to, measured in invisible passes of the
/// real content (layout, zero paint): the display block's side, one
/// shared width and height for the three Osc rows, and the Output
/// column's width.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PanelLayout {
    block_side: f32,
    osc_row_width: f32,
    pane_height: f32,
    output_width: f32,
}

/// The panel's `PanelLayout`, measured on its first frame and kept in
/// egui's memory per instrument and display scale: it depends only on
/// which controls exist and on the fonts, never on their values or the
/// window's size (`the_layout_is_measured_once_and_never_depends_on_
/// values_or_room`), so measuring it every frame was four invisible
/// layout passes for nothing.
fn panel_layout(ui: &mut egui::Ui, handle: &Arc<InstrumentHandle>, salt: usize) -> PanelLayout {
    let id = egui::Id::new((
        salt,
        "triadic_layout",
        ui.ctx().pixels_per_point().to_bits(),
    ));
    if let Some(layout) = ui.ctx().data(|d| d.get_temp::<PanelLayout>(id)) {
        return layout;
    }
    let layout = measure_layout(ui, handle, salt);
    ui.ctx().data_mut(|d| d.insert_temp(id, layout));
    layout
}

#[cfg(test)]
thread_local! {
    /// `measure_layout` calls on this thread, for the caching test.
    static LAYOUT_MEASURES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Measures `PanelLayout`. The Osc rows' height and width both come from
/// whichever of the two distinct "extra" sections (Mod, on rows 1-2;
/// Unison, on row 3) makes for the taller/wider combined row: they share
/// one size although their extra content differs in shape.
fn measure_layout(ui: &mut egui::Ui, handle: &Arc<InstrumentHandle>, salt: usize) -> PanelLayout {
    #[cfg(test)]
    LAYOUT_MEASURES.with(|n| n.set(n.get() + 1));
    let c = &handle.controls;
    let block_side = osc_block_side(ui, c, salt.wrapping_add(BLOCK_PROBE_SALT));
    let mut mod_probe = invisible_probe(ui, "mod_probe");
    let (mod_rect, ()) = styled_pane(&mut mod_probe, 0.0, None, |ui| {
        osc_row_contents(ui, c, 1, salt.wrapping_add(OSC_MOD_PROBE_SALT), block_side);
    });
    let mut unison_probe = invisible_probe(ui, "unison_probe");
    let (unison_rect, ()) = styled_pane(&mut unison_probe, 0.0, None, |ui| {
        osc_row_contents(
            ui,
            c,
            3,
            salt.wrapping_add(OSC_UNISON_PROBE_SALT),
            block_side,
        );
    });
    // The filter's two natural-width rows (the rest right-align to the
    // pane, whatever its width).
    let mut filter_probe = invisible_probe(ui, "filter_probe");
    let (filter_rect, ()) = styled_pane(&mut filter_probe, 0.0, None, |ui| {
        ui.vertical(|ui| {
            filter_type_row(ui, c);
            filter_knob_row(ui, c, salt.wrapping_add(FILTER_PROBE_SALT));
        });
    });
    let output_width = filter_rect.width();
    // Unison's own height, the taller of the two. `styled_pane` treats
    // `min_height` as a floor, never a clip, so a taller Mod would only
    // grow its row, never lose anything.
    let unison_height = unison_rect.height();
    // The Output pane and the left pane laid out at that row height: if either needs
    // more than the three rows give it, every row grows by the same share
    // so the columns still end level (hence a third of the shortfall each).
    let mut output_probe = invisible_probe(ui, "output_probe");
    let output = draw_output_box(
        &mut output_probe,
        c,
        salt.wrapping_add(OUTPUT_PROBE_SALT),
        0.0,
        output_width,
    );
    let mut left_probe = invisible_probe(ui, "left_probe");
    let (_, left) = lfo_pane::left_column(
        &mut left_probe,
        c,
        salt.wrapping_add(LEFT_PROBE_SALT),
        0.0,
        output_width,
    );
    let shortfall = column_shortfall(output.height(), unison_height)
        .max(column_shortfall(left.height(), unison_height));
    PanelLayout {
        block_side,
        osc_row_width: mod_rect.width().max(unison_rect.width()),
        pane_height: unison_height + shortfall / 3.0,
        output_width,
    }
}

/// How much taller than three Osc rows of `row_height` (and their two gaps)
/// a side column's `column_height` is, 0 if it fits.
fn column_shortfall(column_height: f32, row_height: f32) -> f32 {
    (column_height - (3.0 * row_height + 2.0 * PANEL_ROW_GAP))
        .max(0.0)
        .ceil()
}

/// The panel's non-linear knobs by param name (the oscillators' envelope times among them), for
/// `effects_ui::panel_knob_formats`; `tapered_knobs_match_the_panel` checks it against the knobs
/// drawn.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    let envelope_time = name
        .strip_prefix("Osc ")
        .and_then(|rest| rest.get(2..))
        .is_some_and(|param| matches!(param, "Attack" | "Decay" | "Release"));
    match name {
        "Filter Cutoff" => Some(KnobFormat::Frequency),
        "Filter Fade In Time"
        | "Filter Fade Out Time"
        | "Pitch Start Time"
        | "Pitch End Time"
        | "Glide" => Some(KnobFormat::SecondsFromMs),
        _ if envelope_time => Some(KnobFormat::SecondsFromMs),
        _ => None,
    }
}

/// This panel's real content size, laid out once headlessly and cached;
/// the layout depends only on which named controls exist.
pub(crate) fn measure_panel_size(
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
) -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        let mut test_note_held = false;
        draw_triadic_synth_panel(ui, handle, track, &mut test_note_held, None)
    })
}

/// The oscillator's own name, stacked one letter per line ("O"/"S"/"C"/
/// its number) in the current font and the instrument's own accent
/// color, in a narrow strip to the left of the row's waveform/knob/mod
/// content, so the row reads as one wide strip rather than a
/// heading-topped card.
fn osc_name_chars(osc_num: usize) -> [char; 4] {
    [
        'O',
        'S',
        'C',
        char::from_digit(osc_num as u32, 10).unwrap_or('?'),
    ]
}

fn osc_name_font() -> egui::FontId {
    egui::FontId::proportional(crate::UI_FONT_SIZE)
}

/// Reserves the strip's width (its widest glyph) in the row, as tall as
/// the display block beside it; nothing is painted yet: [`paint_osc_name`]
/// does, once the block's top is known. A horizontal row centres each
/// item on the height it has so far, so the strip, placed first, can't
/// find the block's top by layout.
fn reserve_osc_name(ui: &mut egui::Ui, osc_num: usize, height: f32) -> egui::Rect {
    let width = osc_name_chars(osc_num)
        .iter()
        .map(|ch| {
            ui.painter()
                .layout_no_wrap(ch.to_string(), osc_name_font(), egui::Color32::WHITE)
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover())
        .0
}

/// "O S C n" one letter per line, centred on `strip`'s x, from `top`
/// down: "OSC" in the weak text colour, the number in the accent.
fn paint_osc_name(ui: &egui::Ui, strip: egui::Rect, top: f32, osc_num: usize) {
    let accent = ui.visuals().selection.bg_fill;
    let grey = ui.visuals().weak_text_color();
    let chars = osc_name_chars(osc_num);
    let mut y = top;
    for (i, ch) in chars.into_iter().enumerate() {
        let color = if i + 1 == chars.len() { accent } else { grey };
        let galley = ui
            .painter()
            .layout_no_wrap(ch.to_string(), osc_name_font(), color);
        let size = galley.size();
        ui.painter().galley(
            egui::pos2(strip.center().x - size.x / 2.0, y),
            galley,
            color,
        );
        y += size.y;
    }
}

/// The display block's side: as tall as the Unison column (heading and
/// three knob rows), the tallest thing in an Osc row, so the block runs
/// from the pane's top content edge to its floor. Measured in an
/// invisible pass of the real column.
fn osc_block_side(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> f32 {
    let mut probe = invisible_probe(ui, ("block_probe", salt));
    let height = probe
        .vertical(|ui| unison_contents(ui, c, 3, salt))
        .response
        .rect
        .height();
    height.max(MIN_BLOCK_SIDE)
}

/// The display block's parts, inside its `side` x `side` square: the
/// screen, the Freedom bar on its right, the Waveform bar under it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct BlockRects {
    screen: egui::Rect,
    waveform_bar: egui::Rect,
    freedom_bar: egui::Rect,
}

fn block_rects(block: egui::Rect) -> BlockRects {
    let screen_side = (block.width() - SCOPE_BAR_GAP - SCROLLBAR_THICKNESS).max(0.0);
    let screen = egui::Rect::from_min_size(block.min, egui::vec2(screen_side, screen_side));
    BlockRects {
        screen,
        waveform_bar: egui::Rect::from_min_size(
            egui::pos2(screen.left(), screen.bottom() + SCOPE_BAR_GAP),
            egui::vec2(screen_side, SCROLLBAR_THICKNESS),
        ),
        freedom_bar: egui::Rect::from_min_size(
            egui::pos2(screen.right() + SCOPE_BAR_GAP, screen.top()),
            egui::vec2(SCROLLBAR_THICKNESS, screen_side),
        ),
    }
}

/// Whether the oscillator whose Waveform param is `waveform` reaches the
/// chaos generators and Noise (`chaos_osc::waveform::waveforms`): Osc 1
/// and 2 do, Osc 3 has the basic five only. Read off the param's range,
/// so the panel follows the plugin.
fn reaches_chaos(waveform: &effects::EffectControl) -> bool {
    waveform.max() > (waveform::waveforms(false).len() - 1) as f32 + 0.5
}

/// One oscillator's display block, `side` square: the scope of what the
/// Waveform param plays at the Freedom param's setting, the Waveform
/// scrollbar under it (one step per waveform), the Freedom scrollbar on
/// its right (0 at the bottom), which also sets the block off from the
/// knobs. A chaos generator animates (`scope::ChaosScope`) and asks for
/// frames at about 30 fps while drawn in the focused editor window, and
/// holds its last frame otherwise; a basic waveform is one static cycle. Returns the block's rect.
fn osc_display_block(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    osc_num: usize,
    salt: usize,
    side: f32,
) -> egui::Rect {
    let (block, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    let rects = block_rects(block);
    let waveform = find(c, &format!("Osc {osc_num} Waveform"));
    let freedom = find(c, &format!("Osc {osc_num} Freedom"));
    let with_chaos = waveform.is_some_and(reaches_chaos);
    let labels = waveform::names(with_chaos);
    let shape = waveform::waveform_at(
        with_chaos,
        waveform.map_or(waveform::DEFAULT_WAVE.index() as f32, |w| {
            heard_shown(ui, w)
        }) as f64,
    );
    if let Some(wf) = waveform {
        control_pill_scrollbar(
            ui,
            egui::Id::new((salt, "wfbar", osc_num)),
            rects.waveform_bar,
            wf,
            ScrollAxis::Horizontal,
            ScrollSteps::Stepped(labels),
            |_| String::new(),
        );
    }
    if let Some(fr) = freedom {
        // Noise's slope: white at 0, pink at 50 %, brown at 100 %.
        let word = shape.family().freedom_label();
        control_pill_scrollbar(
            ui,
            egui::Id::new((salt, "freebar", osc_num)),
            rects.freedom_bar,
            fr,
            ScrollAxis::Vertical,
            ScrollSteps::Continuous,
            |v| format!("{word} {:.0} %", v * 100.0),
        );
    }
    if !ui.is_visible() {
        return block;
    }
    let accent = ui.visuals().selection.bg_fill;
    let painter = scope_screen(ui, rects.screen, accent);
    let freedom_value = freedom.map_or(0.0, |f| heard_shown(ui, f));
    match shape {
        OscWave::Basic(BasicWave::Noise) => {
            let trace = StaticTrace::noise(freedom_value);
            let gain = trace.gain();
            let value = |i: usize| trace.values[i] * gain;
            paint_trace(&painter, rects.screen, STATIC_POINTS, value, accent, 0.7);
        }
        OscWave::Basic(wave) => {
            let trace = StaticTrace::basic(wave, freedom_value);
            let gain = trace.gain();
            let value = |i: usize| trace.values[i] * gain;
            paint_trace(&painter, rects.screen, STATIC_POINTS, value, accent, 1.0);
        }
        OscWave::Chaos(kind) => {
            let cell = scope::scope_cell(ui.ctx(), egui::Id::new((salt, "scope", osc_num)));
            // Animated only while the editor window has the focus (Bram):
            // an immediate viewport repaints its parent too, so a running
            // scope would keep the whole app drawing at 30 fps. Unfocused,
            // the last frame stays up and no frame is asked for.
            let (now, predicted_dt, focused) =
                ui.input(|i| (i.time, i.predicted_dt, i.viewport().focused == Some(true)));
            scope::with_chaos_scope(
                &cell,
                kind,
                freedom_value,
                focused.then_some(now),
                |scope| {
                    paint_phosphor_xy(&painter, rects.screen, &scope.ring, scope.gain, accent);
                },
            );
            if focused {
                let frame = if super::audio_load::is_busy(ui.ctx()) {
                    SCOPE_FRAME_BUSY
                } else {
                    SCOPE_FRAME
                };
                ui.ctx()
                    .request_repaint_after(repaint_delay_for(frame, predicted_dt));
            }
        }
    }
    block
}

/// One oscillator's row: the display block, two lines of four large
/// knobs (level, pan, step, fine; the envelope) on its floor, a vertical separator, then
/// that row's own "extra" section inline in the same pane -- Mod for
/// oscillators 1 and 2, Unison for oscillator 3 (see `osc_row_contents`).
/// `fixed_width`: forced to `osc_row_width` at every real call site;
/// `None` only from the width-measuring probe itself, which needs the
/// row's own natural (unforced) width. `block_side`: `osc_block_side`.
fn draw_osc_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    osc_num: usize,
    salt: usize,
    min_height: f32,
    fixed_width: Option<f32>,
    block_side: f32,
) {
    styled_pane(ui, min_height, fixed_width, |ui| {
        osc_row_contents(ui, c, osc_num, salt, block_side);
    });
}

/// Split out so the width/height probes measure this exact content.
/// Oscillators 1 and 2 get "Mod -> Osc {osc_num + 1}" as their own extra
/// section; oscillator 3 gets Unison instead, past a vertical separator.
/// The display block sits on the row's floor, like the knobs.
fn osc_row_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    osc_num: usize,
    salt: usize,
    block_side: f32,
) {
    ui.horizontal(|ui| {
        let strip = reserve_osc_name(ui, osc_num, block_side);
        ui.add_space((OSC_COLUMN_GAP - KNOB_SPACING).max(0.0));
        let mut block = egui::Rect::NOTHING;
        ui.vertical(|ui| {
            push_to_floor(ui, block_side, |ui| {
                block = osc_display_block(ui, c, osc_num, salt, block_side);
            });
        });
        // The name starts level with the display's top.
        paint_osc_name(ui, strip, block.top(), osc_num);
        // Top the ambient 4px spacing up to `OSC_KNOB_GAP` -- wider than
        // the name-strip/display gap, so the knob column (spelled-out
        // labels now) reads as clearly its own column.
        ui.add_space((OSC_KNOB_GAP - KNOB_SPACING).max(0.0));
        // The two knob lines end on the display block's floor (not `Layout::bottom_up`: it
        // over-reports its height).
        ui.vertical(|ui| {
            ui.set_max_height(block_side);
            on_floor(ui, salt, |ui, salt| {
                tuning_row(ui, c, osc_num, salt);
                envelope_row(ui, c, osc_num, salt);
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

/// Level, pan, step and fine as one row of large knobs, in the envelope row's columns.
fn tuning_row(ui: &mut egui::Ui, c: &[effects::EffectControl], osc_num: usize, salt: usize) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = ADSR_KNOB_SPACING;
        let width = labeled_knob_width(KnobSize::L);
        let knobs = [
            ("level", "Level", None, false),
            ("pan", "Pan", Some(crate::ui::BIPOLAR_PAN_FORMAT), true),
            ("step", "Coarse", Some(STEP_FORMAT), true),
            ("fine", "Fine", Some(FINE_FORMAT), true),
        ];
        for (label, name, format, centered) in knobs {
            let Some(ctrl) = find(c, &format!("Osc {osc_num} {name}")) else {
                continue;
            };
            let format = format.unwrap_or_else(|| percent_of_control(ctrl));
            let id = egui::Id::new((salt, label, osc_num));
            knob_column(ui, label, width, |ui| {
                let knob = if centered {
                    pan_knob_control_ui(ui, id, ctrl, KnobSize::L, format)
                } else {
                    knob_control_ui(ui, id, ctrl, KnobSize::L, format)
                };
                with_full_name(knob, label);
            });
        }
    });
}

/// The oscillator's own envelope (no Hold) as one row of knobs, tensions nested in the times,
/// in columns as wide as the row of level / pan / step / fine above it.
fn envelope_row(ui: &mut egui::Ui, c: &[effects::EffectControl], osc_num: usize, salt: usize) {
    let names = [
        "Attack",
        "Attack Tension",
        "Decay",
        "Decay Tension",
        "Sustain",
        "Release",
        "Release Tension",
    ];
    let found: Option<Vec<usize>> = names
        .iter()
        .map(|n| {
            c.iter()
                .position(|x| x.has_name(&format!("Osc {osc_num} {n}")))
        })
        .collect();
    let Some(stages) = found.and_then(|v| <[usize; 7]>::try_from(v).ok()) else {
        return;
    };
    draw_adsr_knob_cluster(
        ui,
        c,
        &stages,
        AdsrLayout::NoHold,
        salt.wrapping_add(osc_num),
        AdsrLabels::Short,
        labeled_knob_width(KnobSize::L) / KnobSize::L.px(),
    );
}

/// The Mod/Unison column's shared width: the widest of Mod's content
/// (`mod_content_width`), Unison's (a label beside its knob) and the
/// headings. No margins: the pane around the row already has its own.
fn mod_unison_column_width(ui: &egui::Ui) -> f32 {
    let title_width =
        pane_heading_width(ui, &mod_heading(2)).max(pane_heading_width(ui, &mod_heading(3)));
    let unison_width = ["voices", "detune", "width"]
        .iter()
        .map(|l| text_width(ui, l, egui::TextStyle::Body))
        .fold(0.0, f32::max)
        + ui.spacing().item_spacing.x
        + KnobSize::M.px();
    mod_content_width(ui).max(title_width).max(unison_width)
}

/// "Mod -> Osc `target`" with the arrow glyph, the cross-mod section's
/// heading.
fn mod_heading(target: usize) -> String {
    format!("Mod{LEADS_TO}Osc {target}")
}

/// The "Mod `source` -> Osc `target`" section: Off/FM/AM/RM as a 2x2
/// matrix of equal cells, then a third column with the mod-wheel toggle
/// over the Amount knob, inline inside oscillators 1 and 2's own row.
/// Plain ASCII `->`.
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
    let cell = mod_cell_width(ui);
    let amount_col = mod_amount_column_width(ui);
    ui.vertical(|ui| {
        ui.set_width(mod_unison_column_width(ui));
        // Ruled across the column exactly like `unison_contents`' heading
        // (same shared column width), so the two accent rules match.
        pane_heading(ui, mod_heading(target)).finish(ui, ui.max_rect().right());
        let content_height = 2.0 * PILL_HEIGHT + MOD_GRID_GAP;
        push_to_floor(ui, content_height, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(MOD_GRID_GAP, MOD_GRID_GAP);
                mod_type_grid(ui, ty, cell);
                ui.add_space(MOD_AMOUNT_GAP - MOD_GRID_GAP);
                // Set apart from the type matrix: the wheel toggle over
                // the Amount knob, centred in their column.
                ui.vertical(|ui| {
                    ui.set_width(amount_col);
                    if let Some(mod_wheel) = mod_wheel {
                        let on = mod_wheel.value.get() >= 0.5;
                        // The type pills' own look and behaviour, at the
                        // wheel's smaller font.
                        if pill_button_look_font(
                            ui,
                            "wheel",
                            on,
                            amount_col,
                            crate::fonts::SMALL_FONT_SIZE,
                        )
                        .on_hover_text(texts::text("triadic.mod_wheel"))
                        .clicked()
                        {
                            parameters::apply_user_edit(mod_wheel, if on { 0.0 } else { 1.0 });
                        }
                    } else {
                        ui.add_space(PILL_HEIGHT + MOD_GRID_GAP);
                    }
                    // Not `vertical_centered`: it needs an explicit width
                    // during the invisible measurement pass or balloons.
                    ui.horizontal(|ui| {
                        ui.add_space(((amount_col - KnobSize::M.px()) / 2.0).max(0.0));
                        knob_control_ui(
                            ui,
                            egui::Id::new((salt, "modamt", source)),
                            amount,
                            KnobSize::M,
                            percent_of_control(amount),
                        )
                        .on_hover_text(texts::text("triadic.mod_amount"));
                    });
                });
            });
        });
    });
}

/// Off/FM/AM/RM as 2 columns x 2 rows of `cell`-wide pills (top-left
/// Off, top-right FM, bottom-left AM, bottom-right RM), `MOD_GRID_GAP`
/// apart (the caller's item spacing). Plain rows, not `egui::Grid`,
/// whose `min_col_width` (`interact_size.x`) padded the columns apart.
fn mod_type_grid(ui: &mut egui::Ui, control: &effects::EffectControl, cell: f32) {
    ui.vertical(|ui| {
        for (row, chunk) in MOD_TYPE_LABELS.chunks(2).enumerate() {
            ui.horizontal(|ui| {
                for (col, label) in chunk.iter().enumerate() {
                    let pill = control_choice_pill(ui, control, row * 2 + col, label, cell);
                    with_full_name(pill, label);
                }
            });
        }
    });
}

/// Osc 3's Unison (Voices/Detune/Width), the only place unison is
/// user-adjustable, inline in oscillator 3's own row (as Mod is in rows
/// 1-2).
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

/// The Output pane: the Filter and the voice controls, which work on the combined output of all
/// three Osc rows, hence its doubled left-hand gap from the Osc column
/// (`draw_triadic_synth_panel`). The envelopes belong to the Osc rows.
fn draw_output_box(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
    fixed_width: f32,
) -> egui::Rect {
    let (rect, headings) = styled_pane(ui, min_height, Some(fixed_width), |ui| {
        // `styled_pane`'s content inherits the horizontal row the panel lays this pane out in,
        // so the body is wrapped in `ui.vertical` to stack top-down.
        ui.vertical(|ui| {
            let filter = filter_contents(ui, c, salt);
            let mut out = None;
            if let Some(gain) = find(c, "Output Gain") {
                ui.separator();
                out = Some(pane_heading(ui, "Out"));
                let format = KnobFormat::Raw {
                    decimals: 1,
                    suffix: " dB",
                };
                let knob = RowKnob {
                    tag: "gain",
                    control: gain,
                    format,
                    hover: texts::text("triadic.gain"),
                    centered: false,
                };
                knob_row(ui, "Gain", salt, &[knob]);
            }
            std::iter::once(filter).chain(out).collect::<Vec<_>>()
        })
        .inner
    });
    for heading in headings {
        heading.finish_in_pane(ui, rect);
    }
    rect
}

/// Filter controls: the title, a drive knob row and a separator, the Off/LP/HP/BP and C1/C2 pills,
/// the Cut/Res/Key/Mix knobs, the cutoff Fade in / Fade out rows, then the LFO
/// row set apart below a separator -- the last three all `knob_row`s.
/// Content only (no pane wrapper), same shape as `envelope_contents`,
/// shared by the real Output pane and the width probe.
fn filter_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> PaneHeading {
    ui.vertical(|ui| {
        let heading = pane_heading(ui, "Filter");
        if let Some(drive) = find(c, "Drive") {
            let knob = RowKnob {
                tag: "drive",
                control: drive,
                format: percent_of_control(drive),
                hover: texts::text("triadic.drive"),
                centered: false,
            };
            knob_row(ui, "drive", salt, &[knob]);
            ui.separator();
        }
        filter_type_row(ui, c);
        filter_knob_row(ui, c, salt);
        ui.separator();
        fade_row(
            ui,
            c,
            salt,
            "cutoff fade-in",
            "Filter Fade In",
            ["triadic.fade_in_time", "triadic.fade_in_semitones"],
        );
        fade_row(
            ui,
            c,
            salt,
            "cutoff fade-out",
            "Filter Fade Out",
            ["triadic.fade_out_time", "triadic.fade_out_semitones"],
        );
        // The LFO last, set apart: it is not a filter setting.
        ui.separator();
        let lfo: Vec<RowKnob> = [
            ("LFO Rate", "lrate", "triadic.filter_lfo.rate"),
            ("LFO Pitch Depth", "lpit", "triadic.filter_lfo.pitch"),
            ("LFO Filter Depth", "lflt", "triadic.filter_lfo.filter"),
            ("LFO Amp Depth", "lamp", "triadic.filter_lfo.amp"),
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
                hover: texts::text(hover),
                centered: false,
            })
        })
        .collect();
        knob_row(ui, FILTER_LFO_TITLE, salt, &lfo);
        heading
    })
    .inner
}

/// The Filter pane's LFO row: the one global LFO on pitch, filter and amp.
pub(super) const FILTER_LFO_TITLE: &str = "Filter LFO";

/// The filter's type buttons: Off, then LP, HP, BP and the combs, each
/// cycling off, once, twice.
fn filter_type_row(ui: &mut egui::Ui, c: &[effects::EffectControl]) {
    let Some(ty) = find(c, "Filter Type") else {
        return;
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = WIDE_PILL_SPACING;
        control_pills(ui, ty, &indexed_pills(&["Off"]), PILL_WIDTH);
        for (label, values, hover) in FILTER_PILLS {
            control_cycle_pill(
                ui,
                ty,
                [label; 3],
                values,
                egui::vec2(PILL_WIDTH, PILL_HEIGHT),
            )
            .on_hover_text(texts::text(hover));
        }
    });
}

/// Cutoff at the default (fully open) and the pitch where Keytrack 100 %
/// follows the played note (C4).
const CUTOFF_OPEN_HZ: f32 = 20_000.0;
const CUTOFF_C4_HZ: f32 = 261.63;

/// The Cutoff knob. A double-click resets to 20 kHz like any knob; one
/// that finds it already there goes to C4 instead, so a band-pass
/// follows the played note.
fn cutoff_knob(ui: &mut egui::Ui, salt: impl std::hash::Hash, ctrl: &effects::EffectControl) {
    ui.vertical(|ui| {
        ui.label("cut");
        let was_open = (ctrl.value.get() - CUTOFF_OPEN_HZ).abs() <= 0.5;
        let knob = knob_control_ui(
            ui,
            egui::Id::new(salt),
            ctrl,
            KnobSize::M,
            KnobFormat::Frequency,
        );
        if knob.double_clicked() && was_open {
            crate::parameters::apply_user_edit(ctrl, CUTOFF_C4_HZ);
        }
        let knob = with_full_name(knob, "cut");
        knob.on_hover_text(texts::text("triadic.cutoff"));
    });
}

/// Cutoff, Resonance, Keytrack, Filter Mix and Filter Chaos, labelled
/// above; the Output pane's width comes from this row too (it is drawn by
/// the width probe), so the fifth knob widens the pane rather than
/// crowding it.
fn filter_knob_row(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    ui.horizontal(|ui| {
        if let Some(ctrl) = find(c, "Filter Cutoff") {
            cutoff_knob(ui, (salt, "cut"), ctrl);
        }
        if let Some(ctrl) = find(c, "Filter Resonance") {
            labeled_knob_m(ui, "res", (salt, "res"), ctrl, percent_of_control(ctrl));
        }
        if let Some(ctrl) = find(c, "Filter Keytrack") {
            labeled_knob_m(ui, "key", (salt, "fkey"), ctrl, percent_of_control(ctrl));
        }
        if let Some(ctrl) = find(c, "Filter Mix") {
            labeled_knob_m(ui, "mix", (salt, "fmix"), ctrl, percent_of_control(ctrl));
        }
        if let Some(ctrl) = find(c, "Filter Chaos") {
            labeled_knob_m(
                ui,
                "chaos",
                (salt, "fchaos"),
                ctrl,
                percent_of_control(ctrl),
            );
        }
    });
}

/// The Pitch block of the left pane: its heading, one row of the Mono switch
/// (Poly, Legato, Mono) with Glide right-aligned, then where a note's pitch starts and ends.
fn pitch_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    pane_heading(ui, "Pitch").finish(ui, ui.max_rect().right());
    ui.horizontal(|ui| {
        if let Some(mode) = find(c, "Voice Mode") {
            // Off and lit read Legato (the plugin's 0 is Poly and 2 Legato, told apart by the
            // look), bright Mono (1), one width for the widest word.
            let labels = ["Legato", "Legato", "Mono"];
            let width = pill_width_padded(
                ui,
                &labels,
                &egui::FontId::proportional(crate::UI_FONT_SIZE),
                2.0 * MOD_PILL_PAD,
                0.0,
            )
            .ceil();
            let hover = match mode.value.get().round() as i32 {
                1 => "triadic.voice.mono",
                2 => "triadic.voice.legato",
                _ => "triadic.voice.poly",
            };
            let values = CycleValues {
                off: 0,
                once: 2,
                twice: 1,
            };
            control_cycle_pill(ui, mode, labels, values, egui::vec2(width, PILL_HEIGHT))
                .on_hover_text(texts::text(hover));
        }
        // Active in all three states: Poly keeps its glide (Bram, 2026-12-14).
        if let Some(glide) = find(c, "Glide") {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let id = egui::Id::new((salt, "glide"));
                knob_control_ui(ui, id, glide, KnobSize::M, KnobFormat::SecondsFromMs)
                    .on_hover_text(texts::text("triadic.glide"));
            });
        }
    });
    fade_row(
        ui,
        c,
        salt,
        "bend in",
        "Pitch Start",
        ["triadic.pitch_start_time", "triadic.pitch_start_semitones"],
    );
    fade_row(
        ui,
        c,
        salt,
        "bend out",
        "Pitch End",
        ["triadic.pitch_end_time", "triadic.pitch_end_semitones"],
    );
}

/// One unlabeled mid-sized knob in a `knob_row`. `centered`: a bipolar
/// knob drawn like Pan (`pan_knob_control_ui`), no arc at its midpoint.
struct RowKnob<'a> {
    tag: &'static str,
    control: &'a effects::EffectControl,
    format: KnobFormat,
    hover: &'static str,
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
            response.on_hover_text(knob.hover);
        }
    });
}

/// One fade row: a time knob (`KnobFormat::SecondsFromMs`, the envelope times' 0-32 s curve)
/// and a semitone knob (the oscillators' Step format, resting at 0 st: no fade). For the
/// filter: where the cutoff (or a comb's tuning) starts, and where it heads after release. For
/// Pitch: where the note's pitch starts, and where it moves after the note-off.
/// `prefix` is the params' common name ("Filter Fade In", "Pitch Start"), `hovers` the time
/// and semitone knobs' text keys (also their widget ids).
fn fade_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    label: &str,
    prefix: &str,
    hovers: [&'static str; 2],
) {
    let time = find(c, &format!("{prefix} Time"));
    let amount = find(c, &format!("{prefix} Semitones"));
    let (Some(time), Some(amount)) = (time, amount) else {
        return;
    };
    let knobs = [
        RowKnob {
            tag: hovers[0],
            control: time,
            format: KnobFormat::SecondsFromMs,
            hover: texts::text(hovers[0]),
            centered: false,
        },
        RowKnob {
            tag: hovers[1],
            control: amount,
            format: STEP_FORMAT,
            hover: texts::text(hovers[1]),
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
        let knob = knob_control_ui(ui, egui::Id::new(salt), control, KnobSize::M, format);
        with_full_name(knob, label);
    });
}

#[cfg(test)]
mod osc_row_width_regression_probe {
    use super::*;

    fn osc1_controls() -> Vec<effects::EffectControl> {
        [
            ("Osc 1 Waveform", 0.0, 10.0, 3.0),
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
        let ctx = crate::fonts::context();
        let mut width = 0.0_f32;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_width(3000.0);
                width = ui
                    .horizontal(|ui| draw_osc_row(ui, &controls, 1, 1, 0.0, None, 90.0))
                    .response
                    .rect
                    .width();
            });
        });
        assert!(
            width < 400.0, // measured 312 with the four large knob columns
            "Osc row ballooned to the row's width instead of its own content: {width}px"
        );
    }

    /// The OSC name strip starts at the display's top, in a row as tall
    /// as a real one (the Unison row's height).
    #[test]
    fn the_osc_name_starts_at_the_displays_top() {
        let controls = osc1_controls();
        let ctx = crate::fonts::context();
        let output = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_osc_row(ui, &controls, 1, 1, 130.0, None, 90.0);
            });
        });
        let mut name_top = None;
        let mut grid_top = f32::INFINITY;
        let mut walk = vec![];
        for clipped in &output.shapes {
            walk.push(clipped.shape.clone());
        }
        while let Some(shape) = walk.pop() {
            match shape {
                egui::Shape::Vec(v) => walk.extend(v),
                egui::Shape::Text(t) if t.galley.text() == "O" => name_top = Some(t.pos.y),
                egui::Shape::Rect(r)
                    if (f32::from(r.corner_radius.nw) - crate::ui::widgets::SCOPE_ROUNDING)
                        .abs()
                        < 0.01 =>
                {
                    grid_top = grid_top.min(r.rect.top());
                }
                _ => {}
            }
        }
        let name_top = name_top.expect("the strip's O");
        assert!(grid_top.is_finite(), "the display");
        assert!(
            (name_top - grid_top).abs() <= 1.0,
            "OSC starts at {name_top}, the display at {grid_top}"
        );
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
        let ctx = crate::fonts::context();
        let mut height = 0.0_f32;
        let target_min_height = 97.0_f32;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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

    /// The four type pills share one width, and they and the wheel toggle
    /// fit their labels with `MOD_PILL_PAD` either side.
    #[test]
    fn mod_cells_are_equal_and_fit_every_label_with_its_padding() {
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let cell = mod_cell_width(ui);
                let width = |text: &str, size: f32| {
                    ui.fonts_mut(|f| {
                        f.layout_no_wrap(
                            text.to_string(),
                            egui::FontId::proportional(size),
                            egui::Color32::WHITE,
                        )
                        .size()
                        .x
                    })
                };
                for label in MOD_TYPE_LABELS {
                    assert!(cell >= width(label, crate::UI_FONT_SIZE) + 2.0 * MOD_PILL_PAD);
                }
                let amount = mod_amount_column_width(ui);
                assert!(
                    amount >= width("wheel", crate::fonts::SMALL_FONT_SIZE) + 2.0 * MOD_PILL_PAD
                );
                assert!(amount >= KnobSize::M.px());
                assert_eq!(
                    mod_content_width(ui),
                    2.0 * cell + MOD_GRID_GAP + MOD_AMOUNT_GAP + amount
                );
            });
        });
    }
}

#[cfg(test)]
mod output_pane_regression_probe {
    use super::*;

    /// Every control `filter_contents` and the voice row look up, at the plugin's own ranges.
    fn output_controls() -> Vec<effects::EffectControl> {
        [
            ("Filter Type", 0.0, 10.0, 0.0),
            ("Filter Cutoff", 20.0, 20000.0, 20000.0),
            ("Filter Resonance", 0.0, 100.0, 0.0),
            ("Filter Keytrack", 0.0, 100.0, 0.0),
            ("Filter Mix", 0.0, 100.0, 100.0),
            ("LFO Rate", 0.05, 20.0, 2.0),
            ("LFO Pitch Depth", 0.0, 100.0, 0.0),
            ("LFO Filter Depth", 0.0, 100.0, 0.0),
            ("LFO Amp Depth", 0.0, 100.0, 0.0),
            ("Filter Fade In Time", 0.0, 32000.0, 200.0),
            ("Filter Fade In Semitones", -48.0, 48.0, 0.0),
            ("Filter Fade Out Time", 0.0, 32000.0, 200.0),
            ("Filter Fade Out Semitones", -48.0, 48.0, 0.0),
            ("Voice Mode", 0.0, 2.0, 0.0),
            ("Glide", 0.0, 2000.0, 0.0),
            ("Pitch Start Time", 0.0, 32000.0, 30.0),
            ("Pitch Start Semitones", -48.0, 48.0, 0.0),
            ("Pitch End Time", 0.0, 32000.0, 200.0),
            ("Pitch End Semitones", -48.0, 48.0, 0.0),
            ("Output Gain", -24.0, 12.0, -9.0),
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

    fn synthetic_handle(controls: Vec<effects::EffectControl>) -> Arc<InstrumentHandle> {
        Arc::new(InstrumentHandle {
            source: crate::plugin_source::PluginSource::Clap {
                path: std::path::PathBuf::new(),
                plugin_id: "probe".to_string(),
            },
            display_name: "probe".to_string(),
            controls,
            sample_path: std::sync::Mutex::new(None),
        })
    }

    /// The Output pane (`draw_output_box`) must fit inside the three-Osc-rows-combined height
    /// it's given. The rows grow as `measure_layout` grows them (`output_shortfall`) when the
    /// Output pane needs more.
    #[test]
    fn output_box_fits_the_three_row_height_it_is_given() {
        let handle = synthetic_handle(output_controls());
        let ctx = crate::fonts::context();
        let target_width = 200.0_f32;
        let draw = |min_height: f32| {
            let mut height = 0.0_f32;
            let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.set_height(600.0);
                    height = ui
                        .horizontal(|ui| {
                            draw_output_box(ui, &handle.controls, 1, min_height, target_width)
                        })
                        .response
                        .rect
                        .height();
                });
            });
            height
        };
        let unison_height = 97.0_f32;
        let natural = draw(0.0);
        let pane_height = unison_height + column_shortfall(natural, unison_height) / 3.0;
        let target_min_height = pane_height * 3.0 + PANEL_ROW_GAP * 2.0;
        let height = draw(target_min_height);
        assert!(height <= target_min_height, "Output box grew to {height}px, taller than the {target_min_height}px target (three Osc rows combined, incl. gaps)");
    }

    /// The filter's knobs against `panel_knob_formats`.
    #[test]
    fn tapered_knobs_match_the_panel() {
        let handle = synthetic_handle(output_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            true,
            &handle.controls,
            |ui| {
                ui.horizontal(|ui| draw_output_box(ui, &handle.controls, 1, 300.0, 200.0));
                ui.vertical(|ui| pitch_contents(ui, &handle.controls, 2));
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
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let track = app.tracks[idx].track.clone();
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            super::draw_triadic_synth_panel(ui, handle, &track, &mut false, None);
        });
        // Pitch, LFO -> Osc, Mod -> Osc 2, Mod -> Osc 3, Unison, Filter, Out.
        assert_eq!(rules, 7);
        // "Targets" is a plain label, "Out" a heading of the Output pane.
        let c = &handle.controls;
        let left = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            super::lfo_pane::left_column(ui, c, 1, 0.0, 200.0);
        });
        let output = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            super::draw_output_box(ui, c, 2, 0.0, 200.0);
        });
        assert_eq!((left, output), (2, 2));
    }

    /// The shared preset bar (Init / Load / Save) sits at the panel's top.
    #[test]
    fn panel_shows_the_preset_bar() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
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
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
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
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let panel = super::measure_panel_size(&handle, &app.tracks[idx].track);

        let ctx = crate::fonts::context();
        let open_id = eframe::egui::Id::new("load_probe");
        ctx.memory_mut(|m| m.data.insert_temp(open_id, true));
        for _ in 0..2 {
            let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                eframe::egui::CentralPanel::default().show_inside(ui, |ui| {
                    let anchor = ui.button("Load");
                    crate::ui::preset_ui::draw_load_popup(
                        ui,
                        &anchor,
                        &crate::ui::preset_ui::PresetTarget {
                            plugin_id: handle.plugin_id(),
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
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let control = &handle.controls[0];
        let ext = crate::presets::preset_extension(handle.plugin_id());

        let dir = std::env::temp_dir().join(format!(
            "slimphonic_preset_browse_test_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, t) in [("A", 0.25_f32), ("B", 0.75)] {
            let value = control.min() + t * (control.max() - control.min());
            let params = [(control.name().to_string(), value)].into_iter().collect();
            let preset = crate::presets::PresetFile::new(
                handle.plugin_id().to_string(),
                String::new(),
                String::new(),
                String::new(),
                params,
            );
            crate::presets::save_preset(&dir.join(format!("{name}.{ext}")), &preset).unwrap();
        }
        let expect = |t: f32| control.min() + t * (control.max() - control.min());

        let ctx = crate::fonts::context();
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
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                eframe::egui::CentralPanel::default().show_inside(ui, |ui| {
                    let anchor = ui.button("Load");
                    crate::ui::preset_ui::draw_load_popup(
                        ui,
                        &anchor,
                        &crate::ui::preset_ui::PresetTarget {
                            plugin_id: handle.plugin_id(),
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

#[cfg(test)]
mod display_tests;
