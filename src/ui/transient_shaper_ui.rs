//! Slim Transient Shaper's editor panel: a scrolling scope across the top
//! (what the plugin heard, what it made, and the gain it applied), then
//! four panes: Shape (Attack and Sustain are the product, drawn large),
//! Release, Bands and Out. Same shape as `ui/compressor_ui.rs`; the
//! plugin's params (`plugins/slimphonic_transient_shaper/src/lib.rs`'s
//! `PARAM_SPECS`) are looked up by name.

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{
    invisible_probe, probe_controls_from, probe_effect_slot, MEASURED_SIZE_SAFETY_MARGIN,
    PROBE_SALT,
};
use super::widgets::{
    control_pills, control_toggle_pill, draw_scroll_scope, dynamics_knob_sized,
    dynamics_scroll_scope, pill_width_for, text_width, titled_pane, with_scroll_scope_state,
    KnobFormat, KnobSize, PillLook, PillSpec, ScrollScopeState, KNOB_SPACING, PANEL_ROW_GAP,
    PERCENT_FORMAT, PILL_SPACING,
};
use crate::effects;
use crate::effects::find_control as find;

/// The scope strip's height.
const SCOPE_HEIGHT: f32 = 60.0;
/// The panel is at least this wide, so the scope has some history to
/// show even if the panes were ever narrower.
const SCOPE_MIN_WIDTH: f32 = 320.0;
/// Room a knob's label gets beside its text, so neighbours don't touch.
const LABEL_SLACK: f32 = 6.0;

/// The three Speed pills, each with what it does on hover.
const SPEED_PILLS: [(&str, &str); 3] = [
    (
        "Sharp",
        "Sharp: only the very start of a hit counts as the attack (about 3 ms)",
    ),
    (
        "Medium",
        "Medium: a balanced attack window (about 8 ms), right for most material",
    ),
    (
        "Soft",
        "Soft: a wide attack window (about 20 ms) that rounds up slow, soft onsets",
    ),
];

/// A signed whole percent as "+35%" (zero reads "0%"): the sign tells a
/// boost from a cut. Linear travel in the raw value.
const SIGNED_PERCENT: KnobFormat = KnobFormat::Mapped {
    show: show_signed_percent,
    number: show_number,
    from_number: identity,
};

/// A signed dB with one decimal, "+1.5 dB".
const SIGNED_DB: KnobFormat = KnobFormat::Mapped {
    show: show_signed_db,
    number: show_one_decimal,
    from_number: identity,
};

fn show_signed_percent(v: f32) -> String {
    let whole = v.round();
    if whole == 0.0 {
        "0%".to_string()
    } else {
        format!("{whole:+.0}%")
    }
}

fn show_signed_db(v: f32) -> String {
    let tenth = (v * 10.0).round() / 10.0;
    if tenth == 0.0 {
        "0.0 dB".to_string()
    } else {
        format!("{tenth:+.1} dB")
    }
}

fn show_number(v: f32) -> String {
    format!("{v:.0}")
}

fn show_one_decimal(v: f32) -> String {
    format!("{v:.1}")
}

fn identity(v: f32) -> f32 {
    v
}

const RELEASE_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 0,
    suffix: " ms",
};

/// Draws the panel; returns the size its panes take (the scope stretches
/// to the window's width on top of that).
pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    draw_panel_filling(ui, slot, true)
}

/// `fill` stretches the scope to the width the window offers; a
/// measuring pass has none to offer (its width is unbounded) and gets the
/// panes' own.
fn draw_panel_filling(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    fill: bool,
) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    let offered = ui.available_width();
    let top = ui.cursor().min.y;
    // The scope's strip is reserved now and painted once the panes have
    // said how wide the panel is.
    let (scope_slot, _) =
        ui.allocate_exact_size(egui::vec2(1.0, SCOPE_HEIGHT), egui::Sense::hover());

    // The tallest pane (Shape) sets every pane's height.
    let mut probe = invisible_probe(ui, "transient_shaper_probe");
    let (shape_rect, ()) = draw_shape_pane(&mut probe, c, salt.wrapping_add(PROBE_SALT), 0.0);
    let height = shape_rect.height();

    let row = ui
        .horizontal(|ui| {
            draw_shape_pane(ui, c, salt, height);
            draw_release_pane(ui, c, salt, height);
            draw_bands_pane(ui, c, salt, height);
            draw_out_pane(ui, c, salt, height);
        })
        .response
        .rect;

    let width = row.width().max(SCOPE_MIN_WIDTH);
    let scope_width = if fill { width.max(offered) } else { width };
    let scope_rect =
        egui::Rect::from_min_size(scope_slot.min, egui::vec2(scope_width, SCOPE_HEIGHT));
    let mut scope_ui = ui.new_child(egui::UiBuilder::new().max_rect(scope_rect));
    let trace = slot.readouts.gain_trace();
    with_scroll_scope_state(
        &mut scope_ui,
        egui::Id::new((salt, "scroll_scope")),
        |ui, state| match &slot.spectrum_tap {
            Some(tap) => dynamics_scroll_scope(ui, SCOPE_HEIGHT, tap, &trace, state),
            None => draw_scroll_scope(ui, SCOPE_HEIGHT, &trace, &ScrollScopeState::default()),
        },
    );
    egui::vec2(width, row.bottom() - top)
}

/// The width a knob's column needs for `label` above a `size` knob.
fn column_width(ui: &egui::Ui, label: &str, size: KnobSize) -> f32 {
    (text_width(ui, label, egui::TextStyle::Body) + LABEL_SLACK)
        .ceil()
        .max(size.px())
}

/// One knob of the panel in a column `width` wide, with its hover text.
#[allow(clippy::too_many_arguments)]
fn knob(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    name: &str,
    label: &str,
    size: KnobSize,
    format: KnobFormat,
    width: f32,
    hover: &str,
) {
    if let Some(response) =
        dynamics_knob_sized(ui, c, salt, name, label, size, format, width / size.px())
    {
        response.on_hover_text(hover);
    }
}

fn draw_shape_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> (egui::Rect, ()) {
    let pill_width = pill_width_for(ui, &["Sharp", "Medium", "Soft"]);
    let pills_width = 3.0 * pill_width + 2.0 * PILL_SPACING;
    // The two large knobs sit over the pill row, half of it each.
    let large = (pills_width - KNOB_SPACING) / 2.0;
    titled_pane(ui, "Shape", min_height, None, |ui| {
        ui.horizontal(|ui| {
            knob(
                ui,
                c,
                salt,
                "Attack",
                "Attack",
                KnobSize::L,
                SIGNED_PERCENT,
                large,
                "Attack: boost (+) or tame (-) the first hit of each sound. It follows \
                 the shape of the sound, not its level, so it works the same loud or quiet",
            );
            knob(
                ui,
                c,
                salt,
                "Sustain",
                "Sustain",
                KnobSize::L,
                SIGNED_PERCENT,
                large,
                "Sustain: the tail's level after the hit, raised (+) or lowered (-)",
            );
        });
        if let Some(speed) = find(c, "Speed") {
            let pills = SPEED_PILLS
                .iter()
                .enumerate()
                .map(|(value, &(label, hover))| PillSpec::new(value, label).with_hover(hover))
                .collect::<Vec<_>>();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = PILL_SPACING;
                control_pills(ui, speed, &pills, pill_width, PillLook::Accent);
            });
        }
        knob(
            ui,
            c,
            salt,
            "Detail",
            "Detail",
            KnobSize::S,
            PERCENT_FORMAT,
            pills_width,
            "Detail: lets quieter hits count as transients too, so they are shaped \
             nearly as much as loud ones. Affects the attack only",
        );
    })
}

fn draw_release_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) {
    let attack = column_width(ui, "Attack curve", KnobSize::S);
    let release = column_width(ui, "Release curve", KnobSize::S);
    titled_pane(ui, "Release", min_height, None, |ui| {
        knob(
            ui,
            c,
            salt,
            "Release",
            "Release",
            KnobSize::M,
            RELEASE_FORMAT,
            attack + release + KNOB_SPACING,
            "Release: how long after a hit the tail counts (50 to 1500 ms). Short \
             for tight drums, long for rooms and sustained notes",
        );
        ui.horizontal(|ui| {
            knob(
                ui,
                c,
                salt,
                "Attack Curve",
                "Attack curve",
                KnobSize::S,
                SIGNED_PERCENT,
                attack,
                "Attack curve: bends how the attack gain is applied, from sharp (-) to soft (+)",
            );
            knob(
                ui,
                c,
                salt,
                "Release Curve",
                "Release curve",
                KnobSize::S,
                SIGNED_PERCENT,
                release,
                "Release curve: bends how the tail gain is applied, from exponential (-) \
                 to rounded (+)",
            );
        });
    });
}

fn draw_bands_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize, min_height: f32) {
    let split = column_width(ui, "Split", KnobSize::M);
    let low = column_width(ui, "Low", KnobSize::M).max(split);
    titled_pane(ui, "Bands", min_height, None, |ui| {
        ui.horizontal(|ui| {
            knob(
                ui,
                c,
                salt,
                "Split",
                "Split",
                KnobSize::M,
                KnobFormat::Frequency,
                low,
                "Split: where the sound is divided into a low and a high band (60 to 1000 Hz)",
            );
            knob(
                ui,
                c,
                salt,
                "Low",
                "Low",
                KnobSize::M,
                PERCENT_FORMAT,
                low,
                "Low: how much of the shaping the low band gets. 0% leaves the bass untouched",
            );
        });
    });
}

fn draw_out_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize, min_height: f32) {
    let pill_width = pill_width_for(ui, &["Link", "Clip"]);
    titled_pane(ui, "Out", min_height, None, |ui| {
        ui.horizontal(|ui| {
            let output = column_width(ui, "Output", KnobSize::M);
            knob(
                ui,
                c,
                salt,
                "Output",
                "Output",
                KnobSize::M,
                SIGNED_DB,
                output,
                "Output: the final level, -12 to +12 dB",
            );
            let drive = column_width(ui, "Drive", KnobSize::S);
            knob(
                ui,
                c,
                salt,
                "Drive",
                "Drive",
                KnobSize::S,
                PERCENT_FORMAT,
                drive,
                "Drive: warmth added to the shaped sound, level-matched so it never just gets louder",
            );
            let mix = column_width(ui, "Mix", KnobSize::S);
            knob(
                ui,
                c,
                salt,
                "Mix",
                "Mix",
                KnobSize::S,
                PERCENT_FORMAT,
                mix,
                "Mix: blends the shaped sound with the dry input (delayed to line up)",
            );
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = PILL_SPACING;
            if let Some(link) = find(c, "Link") {
                control_toggle_pill(ui, link, "Link", pill_width).on_hover_text(
                    "Link: keeps the overall loudness close to unchanged (over about 300 ms), \
                     so Attack and Sustain change the shape without changing the level",
                );
            }
            if let Some(clip) = find(c, "Clip") {
                control_toggle_pill(ui, clip, "Clip", pill_width).on_hover_text(
                    "Clip: a soft ceiling at 0 dBFS starting at -6 dB. A safety net, not a limiter",
                );
            }
        });
    });
}

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above
/// (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Split" => Some(KnobFormat::Frequency),
        "Release" => Some(RELEASE_FORMAT),
        _ => None,
    }
}

/// The panel laid out once in `ctx`: its panes plus the safety margin.
fn measured_size_in(ctx: egui::Context) -> egui::Vec2 {
    super::panel_probe::probe_frame_in(ctx, |ui| {
        draw_panel_filling(
            ui,
            &probe_effect_slot("Transient Shaper", probe_controls()),
            false,
        )
    }) + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
}

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| measured_size_in(crate::fonts::context()))
}

/// Mirrors the plugin's `PARAM_SPECS` (name, min, max, default), in its
/// order; `the_probe_matches_the_bundled_plugin` checks it.
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Attack", -100.0, 100.0, 0.0),
        ("Sustain", -100.0, 100.0, 0.0),
        ("Detail", 0.0, 100.0, 0.0),
        ("Speed", 0.0, 2.0, 0.0),
        ("Release", 50.0, 1500.0, 150.0),
        ("Attack Curve", -100.0, 100.0, 0.0),
        ("Release Curve", -100.0, 100.0, 0.0),
        ("Split", 60.0, 1000.0, 150.0),
        ("Low", 0.0, 100.0, 60.0),
        ("Drive", 0.0, 100.0, 0.0),
        ("Mix", 0.0, 100.0, 100.0),
        ("Output", -12.0, 12.0, 0.0),
        ("Link", 0.0, 1.0, 1.0),
        ("Clip", 0.0, 1.0, 0.0),
    ])
}

#[cfg(test)]
mod taper_tests {
    use super::*;

    #[test]
    fn tapered_knobs_match_the_panel() {
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_TRANSIENT_SHAPER_ID,
            false,
            &slot.controls,
            |ui| {
                draw_panel(ui, &slot);
            },
        );
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            draw_panel(ui, &slot);
        });
        assert_eq!(rules, 4);
    }

    #[test]
    fn signed_knobs_show_their_sign() {
        assert_eq!(SIGNED_PERCENT.display(35.0), "+35%");
        assert_eq!(SIGNED_PERCENT.display(-100.0), "-100%");
        assert_eq!(SIGNED_PERCENT.display(0.2), "0%");
        assert_eq!(SIGNED_DB.display(1.5), "+1.5 dB");
        assert_eq!(SIGNED_DB.display(0.0), "0.0 dB");
        assert_eq!(RELEASE_FORMAT.display(300.0), "300 ms");
    }
}

#[cfg(test)]
mod size_tests {
    use super::*;

    /// What the panel takes in a window of `screen`, at `scale`.
    fn used_in(scale: f32, screen: egui::Vec2) -> egui::Vec2 {
        let ctx = crate::fonts::context_at(scale);
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        let mut used = egui::Vec2::ZERO;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                used = draw_panel(ui, &slot);
            });
        });
        used
    }

    #[test]
    fn the_panel_fits_its_measured_size_and_never_balloons() {
        let margins = 2.0 * crate::ui::effects_ui::CENTRAL_PANEL_MARGIN;
        for scale in [1.0_f32, 1.5] {
            let measured = measured_size_in(crate::fonts::context_at(scale));
            assert!(
                measured.x > 320.0
                    && measured.x < 900.0
                    && measured.y > 140.0
                    && measured.y < 400.0,
                "{scale}: {measured:?}"
            );
            // The window opens at the measured size plus its panel margins.
            for screen in [
                measured + egui::Vec2::splat(margins),
                egui::vec2(3000.0, 2000.0),
            ] {
                let used = used_in(scale, screen);
                assert!(
                    used.x <= measured.x && used.y <= measured.y,
                    "{scale} on {screen:?}: the panel took {used:?}, measured {measured:?}"
                );
                assert!(
                    measured.x - used.x <= 2.0 * MEASURED_SIZE_SAFETY_MARGIN
                        && measured.y - used.y <= 2.0 * MEASURED_SIZE_SAFETY_MARGIN,
                    "{scale} on {screen:?}: {used:?} leaves slack in {measured:?}"
                );
            }
        }
    }

    #[test]
    fn the_four_panes_sit_side_by_side_inside_the_window_with_equal_heights() {
        let ctx = crate::fonts::context();
        let measured = measured_size_in(crate::fonts::context());
        let slot = probe_effect_slot("Transient Shaper", probe_controls());
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                measured + egui::Vec2::splat(2.0 * crate::ui::effects_ui::CENTRAL_PANEL_MARGIN),
            )),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_panel(ui, &slot);
            });
        });
        let accent = ctx.style().visuals.selection.bg_fill;
        let mut plates: Vec<egui::Rect> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == accent && r.rect.height() > 40.0 => Some(r.rect),
                _ => None,
            })
            .collect();
        plates.sort_by(|a, b| a.left().total_cmp(&b.left()));
        assert_eq!(plates.len(), 4, "{plates:?}");
        for pair in plates.windows(2) {
            assert!(pair[0].right() <= pair[1].left() + 0.5, "{plates:?}");
            assert!(
                (pair[0].height() - pair[1].height()).abs() < 0.5,
                "{plates:?}"
            );
        }
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, measured);
        assert!(
            plates.iter().all(|p| window.expand(8.0).contains_rect(*p)),
            "{plates:?}"
        );
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Transient Shaper",
            &super::probe_controls(),
        );
    }
}
