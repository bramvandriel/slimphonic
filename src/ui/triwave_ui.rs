//! TriWave's own dedicated instrument-editor panel — reached via
//! `effects_ui::draw_instrument_panel`'s plugin-id dispatch. Its ~50
//! params (3 oscillators × 10, 2 cross-mod slots × 2, a filter × 5, a
//! filter envelope × 8, an LFO × 4, plus the original amp envelope's 8)
//! stopped fitting `effects_ui::draw_generic_instrument_panel`'s
//! name-matching assumptions, which were built for 2 params per
//! oscillator and fall through to a flat, unordered pile of sliders for
//! everything else — unworkable at this size. Every other CLAP
//! instrument, including the bundled Sampler, still uses that generic
//! panel unchanged.
//!
//! Layout follows the user's own sketch
//! (`plans/sketches/TriWave-layout-sketch.png`), refined through several
//! rounds of their own follow-up feedback rather than the flatter stack
//! this module started with: 3 rows, one per oscillator, each row =
//! [osc card] + [a second box specific to that row] + [a third box
//! specific to that row] side by side, every box in a row height-matched
//! to that row's own osc card:
//!
//! - Row 1 (Osc 1): osc card, "Mod -> Osc 2" box, Amp Envelope.
//! - Row 2 (Osc 2): osc card, "Mod -> Osc 3" box, Filter (+ LFO tucked
//!   into its own bottom row, small-knobbed and unlabeled).
//! - Row 3 (Osc 3): osc card, Unison (Voices/Detune/Width — Osc 3's own
//!   only; Osc 1/2 keep working unison underneath, just with no GUI for
//!   it any more, the user's own explicit simplification), Filter
//!   Envelope.
//!
//! Each osc card: two invisible columns — a tight 2-wide/3-tall grid of
//! all 6 waveform shapes on the left, and Lvl/Pan/Step/Fine (mid-sized
//! knobs) bottom-aligned against the card's own floor on the right.
//!
//! Every box in this panel shares one look (`styled_pane`): a light-grey
//! fill with a barely-visible top-left-lit gradient, in place of egui's
//! own flat `Frame::group`.

use std::sync::Arc;

use eframe::egui;

use crate::{effects, ClapInstrumentHandle};
use super::effects_ui::WAVEFORM_ICONS;
use super::widgets::{draw_adsr_knob_cluster, knob_ui, percent_of_control, AdsrLabels, KnobFormat, KnobSize};

/// Same idea as `widgets::ADSR_PARAM_NAMES`, for the filter envelope's
/// own 8-param cluster — identical shape, just "Filter " prefixed, so
/// `draw_adsr_knob_cluster` (which only cares about *order*, not names)
/// works on it unmodified.
const AMP_ADSR_PARAM_NAMES: [&str; 8] = ["Attack", "Attack Tension", "Hold", "Decay", "Decay Tension", "Sustain", "Release", "Release Tension"];
const FILTER_ADSR_PARAM_NAMES: [&str; 8] =
    ["Filter Attack", "Filter Attack Tension", "Filter Hold", "Filter Decay", "Filter Decay Tension", "Filter Sustain", "Filter Release", "Filter Release Tension"];

const MOD_TYPE_LABELS: [&str; 4] = ["Off", "FM", "AM", "RM"];
const FILTER_TYPE_LABELS: [&str; 4] = ["Off", "LP", "HP", "BP"];
/// Every pill-style button in this panel (Mod Type, Filter Type) is
/// exactly this wide — the actual value behind "make the Mod/Unison
/// column as narrow as possible": that column's own width is derived
/// from 4 of these plus their spacing, not the other way around.
const PILL_WIDTH: f32 = 26.0;
const PILL_HEIGHT: f32 = 16.0;
const PILL_SPACING: f32 = 2.0;
/// The Mod/Unison column's own fixed width — sized to exactly fit one
/// row of 4 `PILL_WIDTH` buttons plus their spacing and the pane's own
/// inner margin, since that button row is the widest thing that ever
/// lands in this column (a knob or "Voices"/"Detune"/"Width" label never
/// comes close).
const MOD_COLUMN_WIDTH: f32 = PILL_WIDTH * 4.0 + PILL_SPACING * 3.0 + PANE_MARGIN * 2.0;
const PANE_MARGIN: f32 = 4.0;
const ROW_GAP: f32 = 3.0;
/// Set once, globally, on every pane's own content `Ui` (see
/// `styled_pane`) rather than hand-tuned per row/column — the user's own
/// "everything must have tight, even spacing" call once the layout's
/// bones were in place.
const KNOB_SPACING: f32 = 4.0;
/// The extra breathing room between the waveform-icon grid and the
/// Lvl/Pan/Step/Fine knob grid inside an Osc card — the user's own
/// explicit call once `KNOB_SPACING` alone (4px) made the panel read as
/// too cramped there specifically.
const OSC_COLUMN_GAP: f32 = 10.0;
/// The AHDSR cluster's own natural height (label line, `KNOB_SPACING`,
/// and a `KnobSize::L` knob, stacked), measured with a headless probe
/// against the real `draw_adsr_knob_cluster` rather than assumed —
/// unlike the Mod box's `right_aligned_knob` (label beside the knob, so
/// its own natural height is just the knob's diameter), this cluster
/// stacks its label above the knob, so `KnobSize::L.px()` alone
/// undershot by ~17px and `push_to_floor` quietly ate the difference
/// as overshoot, exactly the "Amp/Filter Envelope panes are still
/// taller than Osc" the user reported. The probe's first measurement
/// (45.0) still undershot the real cluster by 1px — `push_to_floor`
/// reserves a gap sized to *this* constant, so any shortfall here
/// reappears one-for-one as the pane growing past its target height —
/// which is exactly the follow-up "1px taller than the other panes"
/// the user reported next. Re-measured at 46.0, which the regression
/// probe below now holds to exactly (no more `+1`/`+2` slack).
const ADSR_CLUSTER_HEIGHT: f32 = 46.0;
/// Two salts well outside the `Arc::as_ptr` address space's low bits
/// that any real salt/osc-number combination could produce, used only
/// to keep the invisible measurement passes' widget ids (see
/// `draw_triwave_panel`) from colliding with the real, visible draws of
/// the exact same content they're measuring — egui's duplicate-id
/// detection doesn't care that one side never paints anything.
const HEIGHT_PROBE_SALT: usize = 0x9E37_79B9;
const WIDTH_PROBE_SALT: usize = 0x8542_79C1;

fn find<'a>(controls: &'a [effects::EffectControl], name: &str) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

/// `ADSR_PARAM_NAMES`-style lookup: all 8 names must resolve, in order,
/// or this returns `None` (falls back to nothing being drawn rather
/// than a partial/misaligned cluster) — same all-or-nothing rule
/// `draw_generic_instrument_panel` already applies for the amp envelope.
fn adsr_indices(controls: &[effects::EffectControl], names: &[&str; 8]) -> Option<Vec<usize>> {
    names.iter().map(|want| controls.iter().position(|c| &c.name == want)).collect()
}

/// Draws the panel's full content (the 3 osc/mod/envelope rows) and
/// returns its real, measured size — the union of everything actually
/// drawn, not `ui`'s own available space (which is usually larger: the
/// wrapper window's `CentralPanel` hands this whatever room the window
/// itself was given, not the panel's own natural footprint). Returning
/// this rather than discarding it is what lets `measure_panel_size`
/// size the wrapper window itself from the exact same layout pass this
/// draws with, instead of a hand-typed guess that drifted from the real
/// thing (not wide enough, too tall — the window sat loose around the
/// panes it was supposed to fit tightly).
pub(crate) fn draw_triwave_panel(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, _track: &Arc<crate::audio::TrackHandle>, _test_note_held: &mut bool) -> egui::Vec2 {
    let c = &handle.controls;
    let salt = Arc::as_ptr(handle) as usize;

    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    // Every pane in the whole panel is forced to one shared height and
    // one shared "narrow box" width, measured up front from the two
    // panes that turned out to need the most room for their own content
    // (Unison for height, an envelope cluster for width) rather than
    // picking an arbitrary reference and hoping everything else fits
    // under it — that's what silently let Unison grow 1-2px past
    // whatever height an osc card happened to need. Both measurements
    // run through an `invisible()` child `Ui`: real layout, zero paint,
    // so there's nothing on screen to show for this pass.
    let pane_height = {
        let mut probe = ui.new_child(egui::UiBuilder::new().max_rect(ui.available_rect_before_wrap()).invisible());
        let (rect, ()) = styled_pane(&mut probe, 0.0, Some(MOD_COLUMN_WIDTH), |ui| {
            unison_contents(ui, c, 3, salt.wrapping_add(HEIGHT_PROBE_SALT));
        });
        rect.height()
    };
    let envelope_width = {
        let mut probe = ui.new_child(egui::UiBuilder::new().max_rect(ui.available_rect_before_wrap()).invisible());
        let (rect, ()) = styled_pane(&mut probe, 0.0, None, |ui| {
            envelope_contents(ui, handle, "Amp Envelope", &AMP_ADSR_PARAM_NAMES, salt.wrapping_add(WIDTH_PROBE_SALT));
        });
        rect.width()
    };

    egui::ScrollArea::both()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
            ui.horizontal(|ui| {
                draw_osc_card(ui, c, 1, salt, pane_height);
                draw_mod_box(ui, c, 1, 2, salt, pane_height);
                ui.separator();
                draw_amp_envelope_box(ui, handle, salt, pane_height, envelope_width);
            });
            ui.horizontal(|ui| {
                draw_osc_card(ui, c, 2, salt, pane_height);
                draw_mod_box(ui, c, 2, 3, salt, pane_height);
                ui.separator();
                draw_filter_box(ui, c, salt, pane_height, envelope_width);
            });
            ui.horizontal(|ui| {
                draw_osc_card(ui, c, 3, salt, pane_height);
                draw_unison_box(ui, c, 3, salt, pane_height);
                ui.separator();
                draw_filter_envelope_box(ui, handle, salt, pane_height, envelope_width);
            });
        })
        .content_size
}

/// A small pad added to [`measure_panel_size`]'s result on each axis —
/// egui's own layout has a little float-rounding slack from one pass to
/// the next, and without this a wrapper window sized to the *exact*
/// measured content could occasionally come up a fraction of a pixel
/// short on a later real frame and trigger `ScrollArea::both()`'s own
/// scrollbars, which is both visually wrong and would themselves eat
/// into the content space, needing more room, not less. Small enough
/// that the window still reads as "tight around the panes", the actual
/// ask this exists to satisfy.
const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

/// This panel's real content size — the wrapper window's own default
/// size (`effects_ui.rs`) is derived from this instead of a hand-typed
/// pixel estimate, which had drifted from what's actually drawn (not
/// wide enough, too tall), leaving the window sized loosely around the
/// panes rather than tightly. Laid out once inside a throwaway headless
/// `egui::Context` — the same technique this module's own tests already
/// use — and cached: the panel's layout only depends on which named
/// controls exist, not their values, so this is the same regardless of
/// which real TriWave instance asks for it, and never needs
/// recomputing.
pub(crate) fn measure_panel_size(handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>) -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| {
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let mut test_note_held = false;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_triwave_panel(ui, handle, track, &mut test_note_held);
            });
        });
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// The shared look for every box in this panel: a light-grey fill with a
/// barely-visible top-left-lit gradient (a hand-built 2-triangle mesh —
/// egui's own `Frame` only offers a flat fill, no gradient), replacing
/// the plain `Frame::group` this module started with. `min_size.y` set
/// (from a row's own osc card height) height-matches every box in that
/// row; `fixed_width`, when given, forces an exact width rather than
/// sizing to content (see `MOD_COLUMN_WIDTH`).
fn styled_pane<R>(ui: &mut egui::Ui, min_height: f32, fixed_width: Option<f32>, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> (egui::Rect, R) {
    let margin = egui::Margin::same(PANE_MARGIN);
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let outer_bounds = ui.available_rect_before_wrap();
    let mut inner_rect = outer_bounds - margin;
    if let Some(w) = fixed_width {
        inner_rect.set_width(w - margin.sum().x);
    }
    inner_rect.set_height((min_height - margin.sum().y).max(0.0));
    let mut content_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
    content_ui.set_min_height(inner_rect.height());
    if let Some(w) = fixed_width {
        content_ui.set_min_width(w - margin.sum().x);
    }
    content_ui.spacing_mut().item_spacing = egui::vec2(KNOB_SPACING, KNOB_SPACING);
    let ret = add_contents(&mut content_ui);
    let mut final_rect = content_ui.min_rect() + margin;
    final_rect.max.y = final_rect.max.y.max(outer_bounds.min.y + min_height);
    if let Some(w) = fixed_width {
        final_rect.max.x = final_rect.min.x + w;
    }

    // Plain neutral grey (`Color32::from_gray`, R=G=B — zero chroma),
    // not derived from `ghost_note` any more: that base color carries a
    // slight blue hue (its blue channel runs visibly ahead of red/green)
    // which scale_lightness's OKLCH round-trip preserves right down
    // through the darkening, so every pane read as faintly blue-grey
    // rather than colorless. Spread between the three stops narrowed a
    // touch too, per the user's own "reduce the gradient depth a bit".
    let light = egui::Color32::from_gray(58);
    let mid = egui::Color32::from_gray(54);
    let dark = egui::Color32::from_gray(50);
    let mut mesh = egui::epaint::Mesh::default();
    mesh.colored_vertex(final_rect.left_top(), light);
    mesh.colored_vertex(final_rect.right_top(), mid);
    mesh.colored_vertex(final_rect.left_bottom(), mid);
    mesh.colored_vertex(final_rect.right_bottom(), dark);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    ui.painter().set(bg_idx, egui::Shape::mesh(mesh));
    ui.painter().rect_stroke(final_rect, 2.0, egui::Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color));
    ui.allocate_rect(final_rect, egui::Sense::hover());

    (final_rect, ret)
}

/// Pushes `add_contents` down to the floor of whatever vertical space
/// `ui` has left, leaving any unused space *above* it as a gap —
/// `content_height` is the caller's own best estimate of how tall that
/// content will render (the row's tallest knob, in every call site so
/// far). Deliberately a plain `ui.add_space` gap ahead of an ordinary
/// top-down child, not `ui.with_layout(Layout::bottom_up(...))`: a
/// `bottom_up` region wrapping a single child measurably over-reports
/// its own height in this egui version — a fixed ~10px more than
/// whatever space it was actually given, confirmed with a headless
/// probe (a 20px budget came back as 30px; a 48px budget came back as
/// 58px) — which is exactly what made the Mod/Envelope panes grow
/// taller than the Osc card they're supposed to match once their own
/// bottom-anchored content grew (the Amount knob to `KnobSize::L`, the
/// ADSR cluster's own bottom_up wrap). `add_space` sidesteps that
/// mechanism entirely: it only ever reports the space actually used,
/// content overflow included, never manufacturing extra.
fn push_to_floor(ui: &mut egui::Ui, content_height: f32, add_contents: impl FnOnce(&mut egui::Ui)) {
    let gap = (ui.available_height() - content_height - 1.0).max(0.0);
    ui.add_space(gap);
    add_contents(ui);
}

/// One small hand-painted "pill" button — unlike `egui::SelectableLabel`
/// / plain `Button`, this always shows a visible box (border), selected
/// or not, so the Mod/Filter Type row reads as a row of buttons rather
/// than plain text. Every call site passes the same `width`
/// (`PILL_WIDTH`) so a row of these lines up as equal-width segments.
fn pill_button(ui: &mut egui::Ui, text: &str, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(PILL_WIDTH, PILL_HEIGHT), egui::Sense::click());
    let visuals = ui.visuals().clone();
    let bg = if selected {
        visuals.selection.bg_fill
    } else if response.hovered() {
        visuals.widgets.hovered.bg_fill
    } else {
        visuals.extreme_bg_color
    };
    let stroke_color = if selected { visuals.selection.stroke.color } else { visuals.widgets.inactive.fg_stroke.color };
    let text_color = if selected { visuals.selection.stroke.color } else { visuals.text_color() };
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, bg);
    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, stroke_color));
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(10.0), text_color);
    response
}

/// A row of `pill_button`s at `PILL_WIDTH` each with `PILL_SPACING`
/// between them, driving a stepped param whose value is the row index.
fn pill_row(ui: &mut egui::Ui, control: &effects::EffectControl, labels: &[&str]) {
    let current = control.value.get().round() as i32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PILL_SPACING;
        for (i, label) in labels.iter().enumerate() {
            if pill_button(ui, label, current == i as i32).clicked() {
                control.value.set(i as f32);
            }
        }
    });
}

/// A knob with its label to the left and the knob itself pushed flush
/// against the row's right edge (`Layout::right_to_left`), rather than
/// `labeled_knob_control`'s usual label-above-knob stacking — used by
/// the Mod box's Amount knob and every Unison knob, per the user's own
/// "align the knob to the right" feedback.
fn right_aligned_knob(ui: &mut egui::Ui, label: &str, salt: impl std::hash::Hash, control: &effects::EffectControl, size: KnobSize, format: KnobFormat) {
    ui.horizontal(|ui| {
        // Empty label (the Mod box's knob, per the user's own call — the
        // pane title already says "Mod -> Osc N", so a second "Amount"
        // next to the knob was redundant) skips the label entirely
        // rather than reserving space for a blank one, so the knob
        // itself doesn't shift from where a labeled knob would sit.
        if !label.is_empty() {
            ui.label(label);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut v = control.value.get();
            let resp = knob_ui(ui, egui::Id::new(salt), &mut v, control.min, control.max, size, control.default, format);
            control.value.set(v);
            // The label text still names the knob for a sighted user
            // hovering it even with no visible caption (Mod box only —
            // see the `label.is_empty()` check above).
            if label.is_empty() {
                resp.on_hover_text("Amount");
            }
        });
    });
}

/// One oscillator's card: two invisible columns — a tight 2-wide/3-tall
/// waveform-icon grid on the left, and a 2x2 grid of mid-sized knobs on
/// the right (Lvl/Pan on the first row, Step/Fine — this panel's own
/// display names for what the plugin itself still calls Coarse/Fine —
/// on the second), bottom-aligned against the card's own floor.
fn draw_osc_card(ui: &mut egui::Ui, c: &[effects::EffectControl], osc_num: usize, salt: usize, min_height: f32) {
    styled_pane(ui, min_height, None, |ui| {
        ui.vertical(|ui| {
            ui.strong(format!("Osc {osc_num}"));
            ui.horizontal(|ui| {
                if let Some(wf) = find(c, &format!("Osc {osc_num} Waveform")) {
                    let current = wf.value.get().round() as u8;
                    // `Grid` defaults `min_col_width` to
                    // `ui.spacing().interact_size.x` (~40px in this
                    // app's style) rather than its cells' own content
                    // width — with a 24px-wide icon button that silently
                    // padded every column out well past the 1px gap
                    // `spacing()` below actually asks for, which is what
                    // was keeping the two columns apart despite that
                    // value. Pinning it to the icon button's own width
                    // removes that hidden padding.
                    egui::Grid::new((salt, "wfgrid", osc_num)).min_col_width(24.0).spacing(egui::vec2(1.0, 2.0)).show(ui, |ui| {
                        for chunk in WAVEFORM_ICONS.chunks(2) {
                            for (name, val) in chunk {
                                if super::effects_ui::waveform_icon_button(ui, *val, current == *val).on_hover_text(*name).clicked() {
                                    wf.value.set(*val as f32);
                                }
                            }
                            ui.end_row();
                        }
                    });
                }
                // `content_ui`'s own global spacing (`KNOB_SPACING`,
                // 4px) already sits between the grid and this column;
                // topping it up to `OSC_COLUMN_GAP` (10px total) — the
                // user's own call once the panel's overall tightness
                // made this particular seam read as too cramped.
                ui.add_space((OSC_COLUMN_GAP - KNOB_SPACING).max(0.0));
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    // Bottom-up stacking flips add order: the *second*
                    // row added here ends up visually on top, so
                    // Step/Fine (wanted second, i.e. lower) is added
                    // first and Level/Pan (wanted first, i.e. upper) is
                    // added after it.
                    ui.horizontal(|ui| {
                        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Coarse")) {
                            labeled_knob(ui, "Step", (salt, "crs", osc_num), ctrl, KnobFormat::Raw { decimals: 0, suffix: " st" });
                        }
                        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Fine")) {
                            labeled_knob(ui, "Fine", (salt, "fin", osc_num), ctrl, KnobFormat::Raw { decimals: 0, suffix: "\u{a2}" });
                        }
                    });
                    ui.horizontal(|ui| {
                        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Level")) {
                            labeled_knob(ui, "Lvl", (salt, "lvl", osc_num), ctrl, percent_of_control(ctrl));
                        }
                        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Pan")) {
                            labeled_knob(ui, "Pan", (salt, "pan", osc_num), ctrl, percent_of_control(ctrl));
                        }
                    });
                });
            });
        });
    });
}

/// Bottom-aligned mid-sized labeled knob — `widgets::labeled_knob_
/// control` always stacks label-above-knob top-down starting from
/// wherever the cursor already is; this instead is only ever called
/// inside a `Layout::bottom_up` `Ui` (see `draw_osc_card`), which
/// flips the stacking order so the *last* thing added ends up lowest —
/// meaning the knob must be added before its label for the label to
/// still land above it once the whole row is flush against the card's
/// own floor. Cross-axis `Align::Center` (not `Min`) so the label — its
/// width varying row to row ("Lvl" vs "Step" vs "Fine") — sits centered
/// under the knob rather than left-edge-aligned with it, which is what
/// made the 2x2 grid read as unevenly stacked. Bounded to the knob's own
/// width via `allocate_ui_with_layout` rather than a bare
/// `ui.with_layout` — `Align::Center` "pretends" to use the whole
/// cross-axis frame it's given (egui's own centering mechanism), and an
/// unbounded frame (this card's own width is content-sized, not fixed)
/// is exactly what let that pretend-frame balloon out to the full
/// window — see `widgets::labeled_knob_control`'s own doc comment,
/// which hit the same bug in the generic ADSR cluster.
fn labeled_knob(ui: &mut egui::Ui, label: &str, salt: impl std::hash::Hash, control: &effects::EffectControl, format: KnobFormat) {
    // The knob's own diameter alone was too tight a bound: `ui.label`
    // wraps by default, and "Step"/"Fine" both render wider than
    // `KnobSize::M`'s 20px, so they wrapped onto two lines instead of
    // overflowing past the knob — the user's own report, with a screen-
    // shot showing "Step"/"Fine" split as "Ste"/"p" and "Fin"/"e". 1.5x
    // the knob width comfortably fits every label this card uses
    // ("Step" is the widest, ~27px, under the resulting 30px) with a
    // few px to spare.
    let desired = egui::vec2(KnobSize::M.px() * 1.5, ui.available_height());
    ui.allocate_ui_with_layout(desired, egui::Layout::bottom_up(egui::Align::Center), |ui| {
        let mut v = control.value.get();
        knob_ui(ui, egui::Id::new(salt), &mut v, control.min, control.max, KnobSize::M, control.default, format);
        control.value.set(v);
        ui.label(label);
    });
}

/// The "Mod `source` -> Osc `target`" box: an Off/FM/AM/RM pill row plus
/// a right-aligned Amount knob — one per row, for oscillators 1 and 2
/// only (the only possible cross-mod *sources* in the confirmed Osc 1
/// -> Osc 2 -> Osc 3 chain; Osc 3 gets `draw_unison_box` in this slot
/// instead). Plain ASCII `->` in the title, not a unicode arrow glyph —
/// the arrow glyph silently failed to render for the user.
fn draw_mod_box(ui: &mut egui::Ui, c: &[effects::EffectControl], source: usize, target: usize, salt: usize, min_height: f32) {
    let ty = find(c, &format!("Mod Osc {source} -> Osc {target} Type"));
    let amount = find(c, &format!("Mod Osc {source} -> Osc {target} Amount"));
    let (Some(ty), Some(amount)) = (ty, amount) else { return };
    styled_pane(ui, min_height, Some(MOD_COLUMN_WIDTH), |ui| {
        ui.vertical(|ui| {
            ui.strong(format!("Mod -> Osc {target}"));
            pill_row(ui, ty, &MOD_TYPE_LABELS);
            // Pushed to the pane's own floor (leaving whatever gap
            // the pill row above doesn't use), rather than stacking
            // directly under the pills — the user's own call, paired
            // with sizing Amount up to a full-size knob now that it's
            // the one thing anchoring the bottom of the pane.
            push_to_floor(ui, KnobSize::L.px(), |ui| {
                right_aligned_knob(ui, "", (salt, "modamt", source), amount, KnobSize::L, percent_of_control(amount));
            });
        });
    });
}

/// Osc 3's own Unison (Voices/Detune/Width) — the *only* place unison is
/// user-adjustable any more (Osc 1/2 keep working unison underneath at
/// whatever value it's left at, just with no GUI for it — the user's own
/// explicit simplification when this layout was sketched). Same
/// fixed-width column as `draw_mod_box`, so the column reads as one
/// consistent width down all 3 rows.
fn draw_unison_box(ui: &mut egui::Ui, c: &[effects::EffectControl], osc_num: usize, salt: usize, min_height: f32) {
    styled_pane(ui, min_height, Some(MOD_COLUMN_WIDTH), |ui| unison_contents(ui, c, osc_num, salt));
}

/// Osc 3's Unison contents, split out from `draw_unison_box` so
/// `draw_triwave_panel`'s up-front height probe (see its own doc
/// comment) can measure this exact content — the panel's tallest
/// pane, and so the one every other pane's height gets matched to —
/// without duplicating it out of sync with what actually gets drawn.
fn unison_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], osc_num: usize, salt: usize) {
    ui.vertical(|ui| {
        ui.strong("Unison");
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Voices")) {
            right_aligned_knob(ui, "Voices", (salt, "univ", osc_num), ctrl, KnobSize::M, KnobFormat::Raw { decimals: 0, suffix: "" });
        }
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Detune")) {
            right_aligned_knob(ui, "Detune", (salt, "unid", osc_num), ctrl, KnobSize::M, KnobFormat::Raw { decimals: 0, suffix: "\u{a2}" });
        }
        if let Some(ctrl) = find(c, &format!("Osc {osc_num} Unison Width")) {
            right_aligned_knob(ui, "Width", (salt, "uniw", osc_num), ctrl, KnobSize::M, percent_of_control(ctrl));
        }
    });
}

fn draw_amp_envelope_box(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, salt: usize, min_height: f32, fixed_width: f32) {
    styled_pane(ui, min_height, Some(fixed_width), |ui| envelope_contents(ui, handle, "Amp Envelope", &AMP_ADSR_PARAM_NAMES, salt));
}

fn draw_filter_envelope_box(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, salt: usize, min_height: f32, fixed_width: f32) {
    styled_pane(ui, min_height, Some(fixed_width), |ui| {
        // A distinct salt from the amp envelope's own — both clusters
        // use the exact same internal tags ("atk", "dec", ...), which
        // would otherwise collide onto the same egui ids and have
        // dragging one silently move both.
        envelope_contents(ui, handle, "Filter Envelope", &FILTER_ADSR_PARAM_NAMES, salt.wrapping_add(1));
    });
}

/// One AHDSR envelope cluster's contents (title + its 5-knob strip),
/// split out so both the real Amp/Filter Envelope boxes and
/// `draw_triwave_panel`'s up-front width probe (see its own doc
/// comment) draw the exact same thing rather than two copies that
/// could quietly drift apart.
fn envelope_contents(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, title: &str, names: &[&str; 8], salt: usize) {
    ui.vertical(|ui| {
        ui.strong(title);
        if let Some(indices) = adsr_indices(&handle.controls, names) {
            // Pushed to the pane's own floor, leaving whatever gap
            // the title above doesn't use — the user's own call, same
            // idea as the Mod box's Amount knob. Unlike that knob (label
            // beside it), this cluster's label sits above the knob, so
            // it needs `ADSR_CLUSTER_HEIGHT`, not just the knob's own
            // diameter — see that constant's own doc comment.
            push_to_floor(ui, ADSR_CLUSTER_HEIGHT, |ui| {
                draw_adsr_knob_cluster(ui, handle, &indices, salt, AdsrLabels::Short, 1.0);
            });
        }
    });
}

/// Filter controls — title and the Off/LP/HP/BP pill row share one
/// line — with the LFO's own Rate + 3 depth knobs (mid-sized, no
/// per-knob labels, just the "LFO:" word ahead of them) tucked into the
/// box's own bottom, since the LFO modulates the filter and the user's
/// sketch had no separate box for it.
fn draw_filter_box(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize, min_height: f32, fixed_width: f32) {
    styled_pane(ui, min_height, Some(fixed_width), |ui| {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.strong("Filter:");
                if let Some(ty) = find(c, "Filter Type") {
                    pill_row(ui, ty, &FILTER_TYPE_LABELS);
                }
            });
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Filter Cutoff") {
                    labeled_knob_m(ui, "Cut", (salt, "cut"), ctrl, KnobFormat::Raw { decimals: 0, suffix: " Hz" });
                }
                if let Some(ctrl) = find(c, "Filter Resonance") {
                    labeled_knob_m(ui, "Res", (salt, "res"), ctrl, percent_of_control(ctrl));
                }
                if let Some(ctrl) = find(c, "Filter Env Amount") {
                    labeled_knob_m(ui, "Env", (salt, "fenv"), ctrl, percent_of_control(ctrl));
                }
                if let Some(ctrl) = find(c, "Filter Keytrack") {
                    labeled_knob_m(ui, "Key", (salt, "fkey"), ctrl, percent_of_control(ctrl));
                }
            });
            ui.horizontal(|ui| {
                ui.label("LFO:");
                if let Some(ctrl) = find(c, "LFO Rate") {
                    bare_knob(ui, (salt, "lrate"), ctrl, KnobFormat::Raw { decimals: 1, suffix: " Hz" });
                }
                if let Some(ctrl) = find(c, "LFO Pitch Depth") {
                    bare_knob(ui, (salt, "lpit"), ctrl, percent_of_control(ctrl));
                }
                if let Some(ctrl) = find(c, "LFO Filter Depth") {
                    bare_knob(ui, (salt, "lflt"), ctrl, percent_of_control(ctrl));
                }
                if let Some(ctrl) = find(c, "LFO Amp Depth") {
                    bare_knob(ui, (salt, "lamp"), ctrl, percent_of_control(ctrl));
                }
            });
        });
    });
}

fn labeled_knob_m(ui: &mut egui::Ui, label: &str, salt: impl std::hash::Hash, control: &effects::EffectControl, format: KnobFormat) {
    ui.vertical(|ui| {
        ui.label(label);
        let mut v = control.value.get();
        knob_ui(ui, egui::Id::new(salt), &mut v, control.min, control.max, KnobSize::M, control.default, format);
        control.value.set(v);
    });
}

/// A knob with no label at all — the LFO row shares one "LFO:" word for
/// all 4 instead of labeling each individually (Rate/Pitch/Filter/Amp),
/// per the user's own explicit call once the Filter box turned out to
/// have enough room to fit the LFO in at all.
fn bare_knob(ui: &mut egui::Ui, salt: impl std::hash::Hash, control: &effects::EffectControl, format: KnobFormat) {
    let mut v = control.value.get();
    knob_ui(ui, egui::Id::new(salt), &mut v, control.min, control.max, KnobSize::S, control.default, format);
    control.value.set(v);
}

#[cfg(test)]
mod osc_card_width_regression_probe {
    use super::*;

    fn osc1_controls() -> Vec<effects::EffectControl> {
        [("Osc 1 Waveform", 0.0, 5.0, 0.0), ("Osc 1 Coarse", -24.0, 24.0, 0.0), ("Osc 1 Fine", -100.0, 100.0, 0.0), ("Osc 1 Level", 0.0, 1.0, 1.0), ("Osc 1 Pan", -1.0, 1.0, 0.0)]
            .into_iter()
            .map(|(name, min, max, default)| effects::EffectControl { name: name.to_string(), value: Arc::new(crate::atomic_value::AtomicF32::new(default)), min, max, default })
            .collect()
    }

    /// Same regression as `widgets::width_ballooning_regression_probe`,
    /// at the actual call site the user hit it on: an Osc card sizes
    /// itself to content (`styled_pane(..., None, ...)`, no fixed
    /// width), which used to hand `labeled_knob`'s `Align::Center` an
    /// unbounded frame to "pretend" to fill — see that other probe's own
    /// doc comment for the underlying mechanism.
    #[test]
    fn osc_card_does_not_balloon_in_an_ultra_wide_row() {
        let controls = osc1_controls();
        let ctx = egui::Context::default();
        let mut width = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(3000.0);
                width = ui.horizontal(|ui| draw_osc_card(ui, &controls, 1, 1, 0.0)).response.rect.width();
            });
        });
        assert!(width < 300.0, "Osc card ballooned to the row's width instead of its own content: {width}px");
    }

    /// Regression guard for the fix's own follow-on bug: bounding each
    /// knob+label column to exactly the knob's own diameter (20px) was
    /// too tight for "Step"/"Fine" to render on — `ui.label` wraps by
    /// default, so they split onto two lines ("Ste"/"p", "Fin"/"e") per
    /// the user's own screenshot. Reserving 1.5x the knob width fixed
    /// it; this checks a single knob+label column renders at roughly
    /// one text line's height, not two.
    #[test]
    fn step_label_does_not_wrap_onto_two_lines() {
        let controls = osc1_controls();
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(ctrl) = find(&controls, "Osc 1 Coarse") {
                    height = ui.horizontal(|ui| labeled_knob(ui, "Step", (1usize, "probe"), ctrl, KnobFormat::Raw { decimals: 0, suffix: " st" })).response.rect.height();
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
        [("Mod Osc 1 -> Osc 2 Type", 0.0, 3.0, 0.0), ("Mod Osc 1 -> Osc 2 Amount", 0.0, 1.0, 0.0)]
            .into_iter()
            .map(|(name, min, max, default)| effects::EffectControl { name: name.to_string(), value: Arc::new(crate::atomic_value::AtomicF32::new(default)), min, max, default })
            .collect()
    }

    /// Regression guard for a real bug: `draw_mod_box` and
    /// `envelope_contents` used to push their bottom row down with
    /// `ui.with_layout(Layout::bottom_up(Align::Min), ...)` wrapping a
    /// single child. A headless probe wrapping just that pattern found
    /// it reports a *constant* ~10px more than whatever height budget
    /// it was actually given, regardless of the budget itself (a 20px
    /// budget came back as 30px; a 48px budget came back as 58px) — so
    /// once the Mod box's Amount knob grew to `KnobSize::L` (and the
    /// Envelope panes' own AHDSR row got the same bottom_up wrap), that
    /// fixed overshoot pushed both panes taller than the Osc card
    /// they're supposed to match, exactly as the user reported. Fixed
    /// by `push_to_floor`'s plain `add_space` gap instead of
    /// `bottom_up`, which only ever reports actually-used space.
    #[test]
    fn mod_box_height_never_exceeds_its_target_min_height() {
        let controls = mod_controls();
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let target_min_height = 97.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_height(400.0);
                height = ui.horizontal(|ui| draw_mod_box(ui, &controls, 1, 2, 1, target_min_height)).response.rect.height();
            });
        });
        assert!(height <= target_min_height, "Mod box grew to {height}px, taller than its {target_min_height}px target (an Osc card's own height)");
    }
}

#[cfg(test)]
mod envelope_height_regression_probe {
    use super::*;

    fn amp_env_controls() -> Vec<effects::EffectControl> {
        AMP_ADSR_PARAM_NAMES
            .iter()
            .map(|name| effects::EffectControl { name: name.to_string(), value: Arc::new(crate::atomic_value::AtomicF32::new(0.0)), min: 0.0, max: 1.0, default: 0.0 })
            .collect()
    }

    fn synthetic_handle(controls: Vec<effects::EffectControl>) -> Arc<ClapInstrumentHandle> {
        Arc::new(ClapInstrumentHandle { plugin_path: std::path::PathBuf::new(), plugin_id: "probe".to_string(), display_name: "probe".to_string(), controls, sample_path: std::sync::Mutex::new(None) })
    }

    /// Regression guard for a real bug: `push_to_floor`'s `content_
    /// height` argument for the Envelope panes was `KnobSize::L.px()`
    /// (28px, just the knob) — correct for the Mod box's own
    /// `right_aligned_knob`, whose label sits *beside* its knob, but
    /// the AHDSR cluster stacks its label *above* the knob, needing
    /// ~45px. Underestimating it meant the label silently overflowed
    /// past the reserved gap, growing the whole pane past its target —
    /// exactly what made the Envelope panes taller than Osc/Mod/Unison.
    /// `ADSR_CLUSTER_HEIGHT` (45.0) was measured directly from this
    /// cluster with a headless probe rather than assumed.
    #[test]
    fn amp_envelope_box_height_never_exceeds_its_target_min_height() {
        let handle = synthetic_handle(amp_env_controls());
        let ctx = egui::Context::default();
        let mut height = 0.0_f32;
        let target_min_height = 97.0_f32;
        let target_width = 160.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_height(400.0);
                height = ui.horizontal(|ui| draw_amp_envelope_box(ui, &handle, 1, target_min_height, target_width)).response.rect.height();
            });
        });
        assert!(height <= target_min_height, "Amp Envelope box grew to {height}px, taller than its {target_min_height}px target (an Osc card's own height)");
    }
}
