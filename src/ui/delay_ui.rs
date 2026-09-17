//! Slimphony Delay's own dedicated editor panel — reached via
//! `effects_ui::draw_effect_editor_window`'s plugin-id dispatch, the
//! same pattern `triadic_synth_ui`/`parametric_eq_ui` already use for their
//! own bundled plugins. All 15 params live at a fixed name (`plugins/
//! slimphony_delay/src/lib.rs`'s own `PARAM_*` constants set each
//! one's `clap.params` name), looked up by name here rather than a
//! positional index — this plugin's own param count is small enough
//! (unlike the Parametric EQ's per-band layout) that name lookup reads
//! more directly than mirroring a numeric slot convention.
//!
//! Layout groups the 15 params the same way most tempo-synced delay
//! plugins do (researched against FabFilter Timeless 3, Soundtoys
//! EchoBoy, Waves H-Delay, Valhalla Delay, and Ableton's own stock
//! Echo/Delay before this was built — see the chat for the
//! comparison): Time -> Feedback -> Filter -> Character -> Output,
//! left to right then top to bottom, so the panel itself reads in the
//! same order a signal conceptually flows through the plugin.
//!
//! Visual language reused wholesale from `triadic_synth_ui`, not reinvented:
//! `widgets::styled_pane`'s gradient box, `widgets::pill_row` for every
//! stepped on/off control (Sync, Ping-Pong), and `widgets::labeled_
//! knob_control_sized`/`KnobSize` for every continuous one.
//!
//! Deliberately *not* `widgets::right_aligned_knob` — every pane here
//! uses `styled_pane`'s content-sized mode (`fixed_width: None`, since
//! unlike TriadicSynth's Mod/Unison column there's no shared width worth
//! forcing across panes of very different content). `right_aligned_
//! knob`'s own `Layout::right_to_left` has no width bound of its own —
//! it only stays contained inside `triadic_synth_ui`'s Mod/Unison panes
//! because *those* panes pass `styled_pane` an explicit `fixed_width`
//! (`MOD_COLUMN_WIDTH`). Pairing it with `fixed_width: None` here (an
//! earlier version of this file did) let every pane balloon out to
//! fill its row — and, since `right_to_left` anchors against whatever
//! *that* unbounded frame's own right edge is, the knob visibly drifted
//! further right as the window widened. `labeled_knob_control_sized`
//! doesn't have this failure mode: it always allocates its own exact-
//! size child `Ui` up front (`size.px() * width_factor` wide), so a
//! content-sized `styled_pane` correctly measures the *sum* of several
//! self-bounded knob columns instead of one unbounded guess — the same
//! reason TriadicSynth's own Osc cards (also `fixed_width: None`) are safe
//! with it. See `widgets::labeled_knob_control_sized`'s own doc comment
//! for the underlying egui mechanism.
//!
//! Row 2 (Character/Output) is forced into column alignment with Row 1
//! (Time/Feedback/Filter) rather than each pane sizing to its own
//! content: Character is given `styled_pane`'s `fixed_width` equal to
//! Time+Feedback's own combined measured width, and Output is given
//! Filter's own measured width, per the user's own "Character must be
//! as wide as Time and Feedback combined"/"align Output directly under
//! Filter" calls — see `draw_panel_contents`'s own doc comment for the
//! measurement. Every up-front probe pass (width *and* height) salts
//! with `PROBE_SALT` rather than the real `salt` — reusing a real
//! draw's own widget id for an earlier same-frame probe pass is exactly
//! the "first use of widget id"/flame-graph warning egui's own debug
//! painter draws over a widget, which is what the user actually saw and
//! reported (traced to the Character-height probe, which used the bare
//! `salt` before this fix).
//!
//! The window itself sizes off this panel's own real, measured layout
//! (`measure_panel_size`, headless-probed and cached), the same
//! technique `triadic_synth_ui::measure_panel_size` uses for TriadicSynth's own
//! wrapper window, rather than a hand-typed guess — the guess this file
//! used before drifted wide of the panel's real (now narrower) content.

use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    knob_ui, labeled_knob_control_sized, pill_button_sized, pill_row, styled_pane, KnobFormat,
    KnobSize,
};
use crate::effects;

/// Mirrors, but deliberately doesn't import, `plugins/slimphony_delay/
/// src/lib.rs`'s own `DIVISIONS` table — a cdylib isn't meant to be
/// depended on as an `rlib`, so the two sides agree on this fixed order
/// by convention, the same way `parametric_eq_ui.rs`'s own `FILTER_
/// KIND_ORDER` mirror already does for the EQ plugin. Never reorder
/// without reordering it there too — a saved project's stored index
/// depends on it.
const DIVISION_LABELS: [&str; 13] = [
    "1/1", "1/2.", "1/2", "1/2T", "1/4.", "1/4", "1/4T", "1/8.", "1/8", "1/8T", "1/16.", "1/16",
    "1/16T",
];

const ROW_GAP: f32 = 3.0;

/// Added to `salt` for every up-front measurement probe (width or
/// height) so a probe pass never reuses a widget id the *real* draw
/// pass allocates later in the same frame — see this module's own doc
/// comment for why that collision is exactly the "first use of widget
/// id" warning egui's debug painter draws directly over a widget.
/// Arbitrary but fixed; only needs to differ from the real salt.
const PROBE_SALT: usize = 0x9E37_79B9;

/// `labeled_knob_control_sized`'s own `width_factor` for the Time
/// pane's Time L/R knobs — fits "Time L"/"Time R" (~43px measured) at
/// `KnobSize::L` (28px) with a little headroom, same measure-don't-
/// guess approach `parametric_eq_ui::BAND_KNOB_WIDTH_FACTOR` already
/// established for its own band row.
const TIME_KNOB_WIDTH_FACTOR: f32 = 1.7;
/// For the Feedback pane's L/R knobs — a bare "L"/"R" label only needs
/// ~1.0x, so this still gives the knobs some room to breathe (per the
/// user's own earlier call) without ballooning the pane the way `1.8`
/// (this constant's first value, matching `sampler_ui::SAMPLER_KNOB_
/// WIDTH_FACTOR`'s much longer "Sustain"/"Release"-style labels) did —
/// the user's own later "Feedback pane got too wide" correction.
const FEEDBACK_KNOB_WIDTH_FACTOR: f32 = 1.3;
/// For the Filter pane's Low Cut/High Cut knobs (`KnobSize::M`, 20px) —
/// fits "High Cut" (~55px measured).
const FILTER_KNOB_WIDTH_FACTOR: f32 = 3.0;
/// For the Character pane's knobs (`KnobSize::M`, 20px) — fits "Mod
/// Depth" (~71px measured, the widest of that pane's own four labels).
const CHARACTER_KNOB_WIDTH_FACTOR: f32 = 3.8;

fn find<'a>(
    controls: &'a [effects::EffectControl],
    name: &str,
) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

fn percent_format() -> KnobFormat {
    KnobFormat::Raw {
        decimals: 0,
        suffix: "%",
    }
}

/// Row 2's own two pane widths, derived from Row 1's three measured
/// pane widths (Time/Feedback/Filter, in that order) — pulled out as
/// its own pure function so the column-alignment arithmetic has a
/// direct unit test instead of only an indirect, harder-to-pin-down
/// pixel-layout one. Character spans Time+Feedback's combined width
/// plus the one row-gap between them; Output takes Filter's own width.
/// The algebra behind *why* this lands Output directly under Filter:
/// Row 2's second pane starts at `character_width + ROW_GAP`; Row 1's
/// third pane starts at `time_width + ROW_GAP + feedback_width +
/// ROW_GAP` — substituting `character_width` shows these are equal.
fn row_two_widths(time_width: f32, feedback_width: f32, filter_width: f32) -> (f32, f32) {
    (time_width + feedback_width + ROW_GAP, filter_width)
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    draw_panel_contents(ui, c, salt)
}

/// Split out from `draw_panel` so `measure_panel_size` can lay this out
/// against a synthetic, real-`EffectSlot`-free control set (`probe_
/// controls`) the same way `triadic_synth_ui::measure_panel_size` reuses
/// `draw_triadic_synth_panel`. Returns the panel's own real, measured size —
/// see `draw_triadic_synth_panel`'s own doc comment for why that (not `ui`'s
/// available space) is the right thing to return.
fn draw_panel_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> egui::Vec2 {
    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    // Every probe pass below measures against `probe_controls()` — a
    // fresh, throwaway fixture (same one `measure_panel_size` already
    // uses) — never the real, audio-thread-shared `c`. This used to
    // pass `c` straight through, which silently broke Sync mode: each
    // pane function (`draw_time_pane`, via `time_knob`) *writes* its
    // own controls as a side effect of drawing (Sync's own division
    // knob snaps and writes back every call, not just while dragging —
    // see `time_knob`'s own doc comment), and since the probe UI's own
    // "raw" knob position lives in `ui.memory()` under a *different*
    // id (`PROBE_SALT`) than the real draw's, it never re-syncs to the
    // real value after its first frame — a division change made via
    // the real knob got silently overwritten by this frozen, stale
    // probe value every single subsequent frame, then corrected back
    // moments later by the real draw right after. The audio thread,
    // reading the shared atomic asynchronously, could catch that
    // momentary stale value on some blocks — a continuous, rapid
    // flicker between the real and stale division for as long as the
    // panel stayed open, reported directly as "small spring effect
    // distortions", audible only while the GUI was shown. A pure
    // measurement pass has no business writing to *anything* real in
    // the first place; probing against an isolated fixture instead
    // makes that structurally impossible, not just less likely.
    let probe_c = probe_controls();
    let c_probe = probe_c.as_slice();

    // Row 1's own pane rects (Time's own width isn't needed on its own,
    // but Feedback's real *height* now matters too — Filter is forced
    // to match it, per the user's own "Filter pane gets as high as the
    // Feedback pane" call), and Character's own natural height (2 rows
    // of knobs, reliably taller than Output's single Mix knob) —
    // measured once each via an invisible probe pass (real layout, zero
    // paint), so Row 2 can be forced into exact column alignment with
    // Row 1 instead of sizing to its own unrelated content. Same
    // technique `triadic_synth_ui::draw_triadic_synth_panel` already uses for its
    // own row-height matching; see this module's own doc comment for
    // why every probe here salts with `PROBE_SALT`.
    let time_rect = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        draw_time_pane(&mut probe, c_probe, salt.wrapping_add(PROBE_SALT))
    };
    let time_width = time_rect.width();
    // Feedback forced to Time's own height (per the user's own "Feedback
    // and Filter panes must be exactly as high as the Time pane" call —
    // Time's own `time_knob` has a third row, the value readout under
    // each knob, that Feedback's `labeled_knob_control_sized` doesn't,
    // which is what was actually making them uneven) — same probe-then-
    // force technique Filter below already uses against Feedback.
    let feedback_rect = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        draw_feedback_pane(
            &mut probe,
            c_probe,
            salt.wrapping_add(PROBE_SALT),
            time_rect.height(),
        )
    };
    // Filter's own width is measured *with* `min_height` already forced
    // to Feedback's height, so this is the exact same call the real
    // draw makes below — no risk of a second, slightly different probe
    // drifting from what's actually drawn.
    let filter_width = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        draw_filter_pane(
            &mut probe,
            c_probe,
            salt.wrapping_add(PROBE_SALT),
            feedback_rect.height(),
        )
        .width()
    };
    let character_height = {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        let (rect, ()) = styled_pane(&mut probe, 0.0, None, |ui| {
            character_contents(ui, c_probe, salt.wrapping_add(PROBE_SALT))
        });
        rect.height()
    };
    let (character_width, output_width) =
        row_two_widths(time_width, feedback_rect.width(), filter_width);

    egui::ScrollArea::both()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
            ui.horizontal(|ui| {
                draw_time_pane(ui, c, salt);
                draw_feedback_pane(ui, c, salt, time_rect.height());
                draw_filter_pane(ui, c, salt, feedback_rect.height());
            });
            ui.horizontal(|ui| {
                draw_character_pane(ui, c, salt, character_height, character_width);
                draw_output_pane(ui, c, salt, character_height, output_width);
            });
        })
        .content_size
}

/// Sync (Free/Synced pill, Synced by default — see `plugins/slimphony_
/// delay/src/lib.rs`'s own `PARAM_SYNC` default), then one knob per
/// channel that drives *either* the free-ms "Time L"/"Time R" param or
/// the stepped "Div L"/"Div R" one depending on the current Sync state
/// — see `time_knob`'s own doc comment for why this is one combined
/// knob rather than two separate controls shown/hidden by mode.
fn draw_time_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> egui::Rect {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Time");
            let Some(sync) = find(c, "Sync") else { return };
            pill_row(ui, sync, &["Free", "Sync"]);
            let is_synced = sync.value.get() >= 0.5;

            let (Some(time_l), Some(div_l), Some(time_r), Some(div_r)) = (
                find(c, "Time L"),
                find(c, "Div L"),
                find(c, "Time R"),
                find(c, "Div R"),
            ) else {
                return;
            };
            ui.horizontal(|ui| {
                time_knob(ui, "Time L", (salt, "time_l"), time_l, div_l, is_synced);
                time_knob(ui, "Time R", (salt, "time_r"), time_r, div_r, is_synced);
            });
        });
    })
    .0
}

/// One channel's Time knob — the *same* physical knob drives either
/// `time_control` (continuous, ms) or `division_control` (stepped,
/// snapped to one of `DIVISION_LABELS`) depending on `is_synced`,
/// rather than showing two separate controls and disabling whichever
/// doesn't apply — per the user's own "use the same knobs for setting
/// time in ms (free) and change knob behavior to snap to rounded
/// intervals when set to Sync" call. A small label under the knob
/// always shows the value actually in effect: "`N` ms" in Free mode, or
/// the division's own name ("1/8") in Sync mode.
///
/// In Sync mode, the knob's own displayed/dragged position stays
/// *continuous* — it never itself gets rounded — while only the value
/// actually sent to the plugin (`division_control`) snaps to a whole
/// step every frame. An earlier version of this function rounded
/// `division_control`'s own value and fed that rounded value straight
/// back in as the knob's next-frame starting point; since `knob_at_
/// rect`'s own drag math (see its doc comment) adds a *per-frame* mouse
/// delta onto whatever value it's handed rather than tracking an
/// absolute position, snapping that starting point every frame made the
/// knob visibly jump between its 13 positions instead of gliding — the
/// user's own correction: "the time knobs should still move
/// continuously, not snap, rounding gives the synced delay time". The
/// fix keeps the knob's own raw, never-rounded position in `ui.memory()`
/// (the same per-widget continuous-state mechanism `parametric_eq_ui.rs`
/// already uses for its own UI-only state), seeded from `division_
/// control`'s last snapped value the first frame this knob is ever
/// drawn, and only *reads* (never rounds) it on every later frame — the
/// rounded value written to `division_control` is a derived side
/// product, not the knob's own state. One accepted tradeoff: once
/// seeded, this raw position no longer resyncs from an externally-
/// changed `division_control` (e.g. loading a project) — matches the
/// scope of the user's own report, which was about drag smoothness, not
/// external-write sync.
///
/// The live drag popup shows the division's own name ("1/8", "1/4.",
/// "1/16T", ...) rather than a raw step index, via `KnobFormat::
/// NoteDivision(&DIVISION_LABELS)` — used to fall back to a bare index
/// number while actually dragging (only the persistent label below was
/// the friendly name), reported directly.
fn time_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    time_control: &effects::EffectControl,
    division_control: &effects::EffectControl,
    is_synced: bool,
) {
    let desired = egui::vec2(
        KnobSize::L.px() * TIME_KNOB_WIDTH_FACTOR,
        ui.available_height(),
    );
    ui.allocate_ui_with_layout(desired, egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.label(label);
        let id = egui::Id::new(salt);
        let value_text = if is_synced {
            let raw_id = id.with("raw_division");
            let mut v = ui
                .memory(|m| m.data.get_temp(raw_id))
                .unwrap_or_else(|| division_control.value.get());
            knob_ui(
                ui,
                id,
                &mut v,
                division_control.min,
                division_control.max,
                KnobSize::L,
                division_control.default,
                KnobFormat::NoteDivision(&DIVISION_LABELS),
            );
            ui.memory_mut(|m| m.data.insert_temp(raw_id, v));
            let snapped = v.round().clamp(division_control.min, division_control.max);
            division_control.value.set(snapped);
            let idx = (snapped as usize).min(DIVISION_LABELS.len() - 1);
            DIVISION_LABELS[idx].to_string()
        } else {
            let mut v = time_control.value.get();
            knob_ui(
                ui,
                id,
                &mut v,
                time_control.min,
                time_control.max,
                KnobSize::L,
                time_control.default,
                KnobFormat::Raw {
                    decimals: 0,
                    suffix: " ms",
                },
            );
            time_control.value.set(v);
            format!("{v:.0} ms")
        };
        ui.label(egui::RichText::new(value_text).small());
    });
}

/// Ping-Pong sits right under the "Feedback" title, in the same row-slot
/// the Time pane's own Free/Sync pill occupies right under "Time" — a
/// single toggle rather than a captioned `pill_row` (Ping-Pong is
/// inherently one on/off switch, not a choice between two named
/// things), filled/highlighted when on. Used to go label-less (blank
/// face, name only reachable via hover) because "Ping-Pong" doesn't fit
/// the shared `PILL_WIDTH` every other pill uses — reported directly as
/// looking broken, not deliberately blank — so this one now uses
/// `pill_button_sized` at its own wider `PING_PONG_PILL_WIDTH` instead,
/// same font size as every other pill (including Time's own Free/Sync)
/// since both go through the same `pill_button`/`pill_button_sized`
/// painting code.
const PING_PONG_PILL_WIDTH: f32 = 64.0;

/// `min_height` — see `draw_panel_contents`'s own doc comment: forced to
/// the Time pane's own height, per the user's own "Feedback pane gets
/// as high as the Time pane" call.
fn draw_feedback_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    styled_pane(ui, min_height, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Feedback");
            if let Some(ctrl) = find(c, "Ping-Pong") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button_sized(ui, "Ping-Pong", on, PING_PONG_PILL_WIDTH).clicked() {
                    ctrl.value.set(if on { 0.0 } else { 1.0 });
                }
            }
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Feedback L") {
                    labeled_knob_control_sized(
                        ui,
                        "L",
                        (salt, "fb_l"),
                        ctrl,
                        KnobSize::L,
                        percent_format(),
                        FEEDBACK_KNOB_WIDTH_FACTOR,
                    );
                }
                if let Some(ctrl) = find(c, "Feedback R") {
                    labeled_knob_control_sized(
                        ui,
                        "R",
                        (salt, "fb_r"),
                        ctrl,
                        KnobSize::L,
                        percent_format(),
                        FEEDBACK_KNOB_WIDTH_FACTOR,
                    );
                }
            });
        });
    })
    .0
}

/// High Cut stacked above Low Cut, per the user's own call — was a
/// side-by-side row. `min_height` — see `draw_panel_contents`'s own doc
/// comment: forced to the Feedback pane's own height, per the user's
/// own "Filter pane gets as high as the Feedback pane" call.
fn draw_filter_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    styled_pane(ui, min_height, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Filter");
            if let Some(ctrl) = find(c, "High Cut") {
                labeled_knob_control_sized(
                    ui,
                    "High Cut",
                    (salt, "highcut"),
                    ctrl,
                    KnobSize::M,
                    KnobFormat::Raw {
                        decimals: 0,
                        suffix: " Hz",
                    },
                    FILTER_KNOB_WIDTH_FACTOR,
                );
            }
            if let Some(ctrl) = find(c, "Low Cut") {
                labeled_knob_control_sized(
                    ui,
                    "Low Cut",
                    (salt, "lowcut"),
                    ctrl,
                    KnobSize::M,
                    KnobFormat::Raw {
                        decimals: 0,
                        suffix: " Hz",
                    },
                    FILTER_KNOB_WIDTH_FACTOR,
                );
            }
        });
    })
    .0
}

/// `width`/`min_height` — see `draw_panel_contents`'s own doc comment:
/// forced to Time+Feedback's combined width and Character's own natural
/// height respectively, per the user's own alignment calls.
fn draw_character_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
    width: f32,
) {
    styled_pane(ui, min_height, Some(width), |ui| {
        character_contents(ui, c, salt)
    });
}

/// Split out from `draw_character_pane` so `draw_panel`'s own up-front
/// height probe (see its own doc comment) measures this exact content
/// rather than a second copy of it that could quietly drift out of
/// sync with what actually gets drawn.
fn character_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    ui.vertical(|ui| {
        ui.strong("Character");
        // A 2x2 grid, not one row of 4 — "Mod Depth" alone needs a
        // ~76px column at this knob size, so a single row would make
        // this pane by far the widest on the panel; two rows of two
        // keeps it roughly in line with its neighbors.
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "Drive") {
                labeled_knob_control_sized(
                    ui,
                    "Drive",
                    (salt, "drive"),
                    ctrl,
                    KnobSize::M,
                    percent_format(),
                    CHARACTER_KNOB_WIDTH_FACTOR,
                );
            }
            if let Some(ctrl) = find(c, "Diffusion") {
                labeled_knob_control_sized(
                    ui,
                    "Diffusion",
                    (salt, "diffusion"),
                    ctrl,
                    KnobSize::M,
                    percent_format(),
                    CHARACTER_KNOB_WIDTH_FACTOR,
                );
            }
        });
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "Mod Rate") {
                labeled_knob_control_sized(
                    ui,
                    "Mod Rate",
                    (salt, "modrate"),
                    ctrl,
                    KnobSize::M,
                    KnobFormat::Raw {
                        decimals: 2,
                        suffix: " Hz",
                    },
                    CHARACTER_KNOB_WIDTH_FACTOR,
                );
            }
            if let Some(ctrl) = find(c, "Mod Depth") {
                labeled_knob_control_sized(
                    ui,
                    "Mod Depth",
                    (salt, "moddepth"),
                    ctrl,
                    KnobSize::M,
                    percent_format(),
                    CHARACTER_KNOB_WIDTH_FACTOR,
                );
            }
        });
    });
}

/// `width`/`min_height` — see `draw_panel_contents`'s own doc comment:
/// forced to Filter's own width (so Output aligns directly under it)
/// and Character's own natural height, per the user's own alignment
/// calls.
fn draw_output_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
    width: f32,
) {
    styled_pane(ui, min_height, Some(width), |ui| {
        ui.vertical(|ui| {
            ui.strong("Output");
            if let Some(ctrl) = find(c, "Mix") {
                // `labeled_knob_control_sized` only centers the knob
                // within its own narrow column (`KnobSize::L.px()`
                // wide) — that column itself still sits left-aligned
                // inside the pane's own, wider `width`, unlike
                // Character's own 2-per-row knobs (which naturally fill
                // their pane with no leftover space to misalign
                // within). Centering that column here too, in its own
                // `Layout::top_down(Align::Center)` (matching every
                // other centering in this module), fixes that — the
                // "Output" title above stays left-aligned, same as
                // every other pane's own title.
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    labeled_knob_control_sized(
                        ui,
                        "Mix",
                        (salt, "mix"),
                        ctrl,
                        KnobSize::L,
                        percent_format(),
                        1.0,
                    );
                });
            }
        });
    });
}

/// One of each param this panel actually looks up by name, with the
/// same ranges/defaults the real plugin (`plugins/slimphony_delay/src/
/// lib.rs`) reports — enough for every pane function to find what it's
/// looking for. Used both as `measure_panel_size`'s own stand-in for a
/// real `EffectSlot` (this panel's layout only depends on which named
/// params exist, not their values, same reasoning `triadic_synth_ui::measure_
/// panel_size`'s own doc comment gives) and as the test module's own
/// fixture.
fn probe_controls() -> Vec<effects::EffectControl> {
    [
        ("Sync", 0.0, 1.0, 1.0),
        ("Time L", 1.0, 2000.0, 350.0),
        ("Time R", 1.0, 2000.0, 350.0),
        ("Div L", 0.0, 12.0, 8.0),
        ("Div R", 0.0, 12.0, 8.0),
        ("Feedback L", 0.0, 100.0, 35.0),
        ("Feedback R", 0.0, 100.0, 35.0),
        ("Ping-Pong", 0.0, 1.0, 0.0),
        ("Low Cut", 20.0, 2000.0, 20.0),
        ("High Cut", 500.0, 20_000.0, 20_000.0),
        ("Drive", 0.0, 100.0, 0.0),
        ("Mod Rate", 0.02, 8.0, 0.4),
        ("Mod Depth", 0.0, 100.0, 0.0),
        ("Diffusion", 0.0, 100.0, 0.0),
        ("Mix", 0.0, 100.0, 30.0),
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

/// A small pad added to the measured result — same rationale as
/// `triadic_synth_ui::MEASURED_SIZE_SAFETY_MARGIN`'s own doc comment: egui's
/// layout has a little float-rounding slack frame to frame, and without
/// this a window sized to the *exact* measured content could come up a
/// fraction of a pixel short later and trigger `ScrollArea::both()`'s
/// own scrollbars.
const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

/// This panel's real content size — the effect editor window's own
/// default size (`effects_ui.rs`'s `is_delay` branch) is derived from
/// this instead of a hand-typed pixel guess, which drifted wide of the
/// panel's real (now narrower) footprint, per the user's own "the
/// window... is way too big; re-use logic to match the TriadicSynth window"
/// call. Same technique as `triadic_synth_ui::measure_panel_size`: laid out
/// once inside a throwaway headless `egui::Context` against `probe_
/// controls` and cached, since the layout is the same regardless of
/// which real `EffectSlot` asks for it.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| {
        let controls = probe_controls();
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_panel_contents(ui, &controls, 1);
            });
        });
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

#[cfg(test)]
mod width_ballooning_regression_probe {
    use super::*;

    /// Local alias — this test module's own fixture predates `probe_
    /// controls` gaining its second (production, window-sizing) use.
    fn delay_controls() -> Vec<effects::EffectControl> {
        probe_controls()
    }

    /// Regression guard for a real bug: an earlier version of this
    /// panel used `widgets::right_aligned_knob` (label beside the
    /// knob, `Layout::right_to_left`) inside a content-sized
    /// (`fixed_width: None`) `styled_pane`. `right_to_left` has no
    /// width bound of its own and needs the *pane* to provide one
    /// (`triadic_synth_ui`'s own Mod/Unison panes do, via `Some(MOD_COLUMN_
    /// WIDTH)`) — pairing it with a content-sized pane instead let
    /// every pane balloon out to fill its row, and since `right_to_
    /// left` anchors against that unbounded frame's own right edge,
    /// the knob visibly drifted further right as the window widened —
    /// exactly what the user reported ("much too wide... elements move
    /// further to the right with the window"). Every pane here now
    /// uses `labeled_knob_control_sized` (or, for the Time pane, the
    /// equally self-bounding `time_knob`) instead, which self-bounds
    /// regardless of how wide a row it's placed in — this test proves
    /// that by placing each pane in a deliberately huge (3000px) row
    /// and checking it still reports its own small, natural width.
    type PaneFn = fn(&mut egui::Ui, &[effects::EffectControl], usize) -> egui::Rect;

    fn width_in_ultra_wide_row(draw: impl FnOnce(&mut egui::Ui)) -> f32 {
        let ctx = egui::Context::default();
        let mut width = 0.0_f32;
        let mut draw = Some(draw);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(3000.0);
                if let Some(draw) = draw.take() {
                    width = ui.horizontal(draw).response.rect.width();
                }
            });
        });
        width
    }

    #[test]
    fn no_pane_balloons_in_an_ultra_wide_row() {
        let controls = delay_controls();
        let panes: [(&str, PaneFn); 1] = [("Time", draw_time_pane)];
        for (name, draw) in panes {
            let width = width_in_ultra_wide_row(|ui| {
                draw(ui, &controls, 1);
            });
            assert!(width < 300.0, "{name} pane ballooned to {width}px in an ultra-wide row instead of sizing to its own content");
        }
        // Feedback and Filter now each take an extra `min_height`
        // (Feedback forced to match the Time pane's own height, Filter
        // forced to match Feedback's), so neither fits `PaneFn`'s shape
        // any more — tested separately with an arbitrary min_height.
        let feedback_width = width_in_ultra_wide_row(|ui| {
            draw_feedback_pane(ui, &controls, 1, 0.0);
        });
        assert!(feedback_width < 300.0, "Feedback pane ballooned to {feedback_width}px in an ultra-wide row instead of sizing to its own content");
        let filter_width = width_in_ultra_wide_row(|ui| {
            draw_filter_pane(ui, &controls, 1, 0.0);
        });
        assert!(filter_width < 300.0, "Filter pane ballooned to {filter_width}px in an ultra-wide row instead of sizing to its own content");
        // Character/Output now take an explicit `fixed_width` (forced
        // column alignment with Row 1 — see `draw_panel_contents`'s own
        // doc comment), so this only re-proves the *mechanism*:
        // `styled_pane`'s `fixed_width` mode should still report back
        // exactly the width it was given, not balloon to the row's own
        // 3000px, even inside one.
        for (name, min_height, pane_width) in [("Character", 0.0, 100.0), ("Output", 0.0, 100.0)] {
            let width = width_in_ultra_wide_row(|ui| {
                if name == "Character" {
                    draw_character_pane(ui, &controls, 1, min_height, pane_width);
                } else {
                    draw_output_pane(ui, &controls, 1, min_height, pane_width);
                }
            });
            assert!(width < 300.0, "{name} pane ballooned to {width}px in an ultra-wide row instead of sizing to its given fixed width");
        }
    }

    /// Regression guard for the user's own "Feedback and Filter panes
    /// must be exactly as high as the Time pane" call — reproduces the
    /// exact probe-then-force sequence `draw_panel_contents` runs.
    #[test]
    fn feedback_and_filter_panes_are_forced_to_times_own_height() {
        let controls = delay_controls();
        let ctx = egui::Context::default();
        let (mut time_h, mut feedback_h, mut filter_h) = (0.0_f32, 0.0_f32, 0.0_f32);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let time_rect = draw_time_pane(ui, &controls, 1);
                let feedback_rect = draw_feedback_pane(ui, &controls, 2, time_rect.height());
                let filter_rect = draw_filter_pane(ui, &controls, 3, feedback_rect.height());
                time_h = time_rect.height();
                feedback_h = feedback_rect.height();
                filter_h = filter_rect.height();
            });
        });
        assert_eq!(
            feedback_h, time_h,
            "Feedback pane should be forced to exactly Time's own height"
        );
        assert_eq!(
            filter_h, time_h,
            "Filter pane should be forced to exactly Time's own height (via Feedback)"
        );
    }

    /// Regression guard for the two column-alignment calls ("Character
    /// pane must be as wide as Time and Feedback panes combined",
    /// "align 'Output' directly under 'Filter' pane"): checks
    /// `row_two_widths` — the actual production function `draw_panel_
    /// contents` calls — against representative measured widths, plus
    /// the algebra that makes Output's own left edge land on Filter's.
    #[test]
    fn row_two_widths_align_character_and_output_under_row_one() {
        let (time_width, feedback_width, filter_width) = (120.0_f32, 80.0_f32, 60.0_f32);
        let (character_width, output_width) =
            row_two_widths(time_width, feedback_width, filter_width);
        assert_eq!(
            character_width,
            time_width + feedback_width + ROW_GAP,
            "Character should span Time+Feedback's own combined width"
        );
        assert_eq!(
            output_width, filter_width,
            "Output should take Filter's own width so it aligns directly under it"
        );
        let row2_second_pane_start = character_width + ROW_GAP;
        let row1_third_pane_start = time_width + ROW_GAP + feedback_width + ROW_GAP;
        assert_eq!(
            row2_second_pane_start, row1_third_pane_start,
            "Output's own left edge must land exactly on Filter's own left edge"
        );
    }

    /// Regression guard for the exact bug the user reported and
    /// corrected: "the time knobs should still move continuously, not
    /// snap, rounding gives the synced delay time". Seeds the knob's
    /// own raw memory with a genuinely fractional position (as if
    /// mid-drag), runs one frame, and checks that raw position survives
    /// *unrounded* while the plugin-facing `Div L` value still snaps.
    #[test]
    fn time_knob_keeps_a_continuous_raw_position_while_snapping_the_plugin_value() {
        let controls = probe_controls();
        let div_l = find(&controls, "Div L").unwrap();
        div_l.value.set(8.0);
        let ctx = egui::Context::default();
        let id = egui::Id::new(1);
        let raw_id = id.with("raw_division");
        ctx.memory_mut(|m| m.data.insert_temp(raw_id, 3.5_f32));
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                time_knob(
                    ui,
                    "Time L",
                    1,
                    find(&controls, "Time L").unwrap(),
                    div_l,
                    true,
                );
            });
        });
        let raw_after: f32 = ctx
            .memory(|m| m.data.get_temp(raw_id))
            .expect("time_knob should keep its own raw position in memory");
        assert_eq!(raw_after, 3.5, "the knob's own continuous position must not be rounded away just because Sync mode snaps the plugin-facing value");
        assert_eq!(div_l.value.get(), 4.0, "the plugin-facing Div L value should still be the rounded snap of the raw position (3.5 rounds to 4)");
    }

    /// Regression guard for the Time knob's own snapping: dragging
    /// should never leave `Div L`/`Div R` on a fractional value — every
    /// value written back must be one of the 13 whole steps `time_knob`
    /// claims to snap to.
    #[test]
    fn time_knob_always_snaps_division_to_a_whole_step() {
        let controls = delay_controls();
        let div_l = find(&controls, "Div L").unwrap();
        for raw in [0.0f32, 3.2, 3.6, 7.9, 12.0] {
            div_l.value.set(raw);
            let ctx = egui::Context::default();
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    time_knob(
                        ui,
                        "Time L",
                        1,
                        find(&controls, "Time L").unwrap(),
                        div_l,
                        true,
                    );
                });
            });
            let after = div_l.value.get();
            assert_eq!(after, after.round(), "Div L should always be a whole number after time_knob runs, got {after} from raw input {raw}");
        }
    }
}
