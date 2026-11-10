//! The Reverb's dedicated editor panel: three panes left to right, Space,
//! Character and Output, each a column of "label ... knob" rows (labels
//! flush left, knobs flush right). Params are looked up by name. Every
//! pane is as tall as Character, the tallest, measured with an invisible
//! same-frame probe.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;

use super::panel_probe::{
    invisible_probe, measure_once, probe_controls_from, MEASURED_SIZE_SAFETY_MARGIN, PROBE_SALT,
};
use super::widgets::{db_format, ms_time_format, PANEL_ROW_GAP, PERCENT_FORMAT};
use super::widgets::{
    label_knob_row, label_knob_row_width, pane_horizontal_margins, titled_pane,
    titled_pane_inner_width, KnobFormat, KnobSize,
};
use crate::effects;

/// Room between two panes.
const PANE_GAP: f32 = 4.0;

/// One knob row: the param's name, the row's label, its id key, size and
/// format.
struct Knob {
    param: &'static str,
    label: &'static str,
    key: &'static str,
    size: KnobSize,
    format: KnobFormat,
}

const fn knob(
    param: &'static str,
    label: &'static str,
    key: &'static str,
    format: KnobFormat,
) -> Knob {
    Knob {
        param,
        label,
        key,
        size: KnobSize::M,
        format,
    }
}

const SPACE_KNOBS: [Knob; 4] = [
    knob("Predelay", "Predelay", "predelay", PREDELAY_FORMAT),
    knob(
        "Size",
        "Size",
        "size",
        KnobFormat::Raw {
            decimals: 0,
            suffix: "",
        },
    ),
    knob(
        "Decay",
        "Decay",
        "decay",
        KnobFormat::Raw {
            decimals: 1,
            suffix: " s",
        },
    ),
    knob("Distance", "Distance", "distance", PERCENT_FORMAT),
];

const CHARACTER_KNOBS: [Knob; 6] = [
    knob("Diffusion", "Diffusion", "diffusion", PERCENT_FORMAT),
    knob("Width", "Width", "width", PERCENT_FORMAT),
    knob(
        "Mod Rate",
        "Mod Rate",
        "modrate",
        KnobFormat::Raw {
            decimals: 2,
            suffix: " Hz",
        },
    ),
    knob("Mod Depth", "Mod Depth", "moddepth", PERCENT_FORMAT),
    knob("LF Damping", "LF Damping", "lfdamp", PERCENT_FORMAT),
    knob("HF Damping", "HF Damping", "hfdamp", PERCENT_FORMAT),
];

const SHIMMER_KNOB: Knob = knob("Shimmer", "Shimmer", "shimmer", PERCENT_FORMAT);

/// Predelay starts at 0 ms: the ease-in time taper, so short predelays get room.
const PREDELAY_FORMAT: KnobFormat = ms_time_format(0, 0.0);
/// Shared with the Delay's Output pane (`delay_ui.rs`).
pub(super) const DUCK_ATTACK_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 1,
    suffix: " ms",
};
pub(super) const DUCK_RELEASE_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 0,
    suffix: " ms",
};

/// The Output pane's middle section, between its two separators: the
/// automatic ducking of the wet by the dry input. Left out (with its
/// second separator) for a plugin build without these params.
const DUCKING_KNOBS: [Knob; 3] = [
    knob("Duck Amount", "Duck Amount", "duckamount", db_format(1)),
    knob(
        "Duck Attack",
        "Duck Attack",
        "duckattack",
        DUCK_ATTACK_FORMAT,
    ),
    knob(
        "Duck Release",
        "Duck Release",
        "duckrelease",
        DUCK_RELEASE_FORMAT,
    ),
];

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above
/// (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Predelay" => Some(PREDELAY_FORMAT),
        "Duck Attack" => Some(DUCK_ATTACK_FORMAT),
        "Duck Release" => Some(DUCK_RELEASE_FORMAT),
        _ => None,
    }
}

const MIX_KNOB: Knob = Knob {
    param: "Mix",
    label: "Mix",
    key: "mix",
    size: KnobSize::L,
    format: PERCENT_FORMAT,
};

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    draw_panel_contents(ui, c, salt)
}

/// Split out so `measure_panel_size` can lay it out against
/// `probe_controls`.
fn draw_panel_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> egui::Vec2 {
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    crate::ui::widgets::panel_scroll_area()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANE_GAP, PANEL_ROW_GAP);
            let layout = PaneLayout::new(ui);
            let height = tallest_pane_height(ui, c, salt, &layout);
            ui.horizontal_top(|ui| {
                draw_space_pane(ui, c, salt, &layout, height);
                draw_character_pane(ui, c, salt, &layout, height);
                draw_output_pane(ui, c, salt, &layout, height);
            });
        })
        .content_size
}

/// One pane's width: its rows span `row`, the pane adds the margins.
#[derive(Clone, Copy)]
struct PaneWidth {
    row: f32,
    pane: f32,
}

/// Each pane is as wide as its own widest label and heading need, not
/// as wide as the panel's widest label. Measured (Body font, M knob 20
/// plus the 12 gap): Space 82 (Predelay, Distance), Character 103 (HF
/// Damping), Output 110 (Duck Amount, Duck Release); one shared width
/// was 110 each. Heights stay shared (`tallest_pane_height`).
struct PaneLayout {
    space: PaneWidth,
    character: PaneWidth,
    output: PaneWidth,
}

impl PaneLayout {
    fn new(ui: &egui::Ui) -> Self {
        let width = |title: &str, knobs: &[&Knob]| {
            let row = knobs
                .iter()
                .map(|k| label_knob_row_width(ui, &[k.label], k.size))
                .fold(0.0, f32::max);
            let inner = titled_pane_inner_width(ui, title, row);
            PaneWidth {
                row: inner,
                pane: inner + pane_horizontal_margins(),
            }
        };
        let output: Vec<&Knob> = std::iter::once(&SHIMMER_KNOB)
            .chain(&DUCKING_KNOBS)
            .chain(std::iter::once(&MIX_KNOB))
            .collect();
        Self {
            space: width("Space", &SPACE_KNOBS.iter().collect::<Vec<_>>()),
            character: width("Character", &CHARACTER_KNOBS.iter().collect::<Vec<_>>()),
            output: width("Output", &output),
        }
    }
}

#[cfg(test)]
fn all_knobs() -> impl Iterator<Item = &'static Knob> {
    SPACE_KNOBS
        .iter()
        .chain(&CHARACTER_KNOBS)
        .chain(std::iter::once(&SHIMMER_KNOB))
        .chain(&DUCKING_KNOBS)
        .chain(std::iter::once(&MIX_KNOB))
}

/// Draws `knob`'s row if the plugin has its param; returns whether it did.
fn knob_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    knob: &Knob,
    width: f32,
) -> bool {
    let Some(ctrl) = find(c, knob.param) else {
        return false;
    };
    label_knob_row(
        ui,
        knob.label,
        (salt, knob.key),
        ctrl,
        knob.size,
        knob.format,
        width,
    );
    true
}

/// The taller of Character and Output (Space has the fewest rows), each
/// measured with an invisible probe.
fn tallest_pane_height(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    layout: &PaneLayout,
) -> f32 {
    let probe_salt = salt.wrapping_add(PROBE_SALT);
    let mut height = 0.0_f32;
    for (name, draw) in [
        ("character", draw_character_pane as PaneFn),
        ("output", draw_output_pane),
    ] {
        let mut probe = invisible_probe(ui, ("reverb_height_probe", name));
        height = height.max(draw(&mut probe, c, probe_salt, layout, 0.0).height());
    }
    height
}

type PaneFn = fn(&mut egui::Ui, &[effects::EffectControl], usize, &PaneLayout, f32) -> egui::Rect;

fn draw_space_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    layout: &PaneLayout,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, "Space", height, Some(layout.space.pane), |ui| {
        for knob in &SPACE_KNOBS {
            knob_row(ui, c, salt, knob, layout.space.row);
        }
    })
    .0
}

fn draw_character_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    layout: &PaneLayout,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, "Character", height, Some(layout.character.pane), |ui| {
        for knob in &CHARACTER_KNOBS {
            knob_row(ui, c, salt, knob, layout.character.row);
        }
    })
    .0
}

/// Shimmer, the ducking section, then Mix, each part set off by a
/// separator.
fn draw_output_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    layout: &PaneLayout,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, "Output", height, Some(layout.output.pane), |ui| {
        knob_row(ui, c, salt, &SHIMMER_KNOB, layout.output.row);
        ui.separator();
        let mut ducking = false;
        for knob in &DUCKING_KNOBS {
            ducking |= knob_row(ui, c, salt, knob, layout.output.row);
        }
        if ducking {
            ui.separator();
        }
        knob_row(ui, c, salt, &MIX_KNOB, layout.output.row);
    })
    .0
}

// Window sizing; `effects_ui.rs` adds `2.0 * CENTRAL_PANEL_MARGIN`.

/// One control per name this panel looks up, with the plugin's ranges;
/// the fixture for `measure_panel_size` and the tests.
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Predelay", 0.0, 200.0, 20.0),
        ("Size", 0.3, 3.0, 1.0),
        ("Decay", 0.2, 30.0, 2.5),
        ("Distance", 0.0, 100.0, 20.0),
        ("Diffusion", 0.0, 100.0, 65.0),
        ("Width", 0.0, 100.0, 100.0),
        ("Mod Rate", 0.02, 2.0, 0.35),
        ("Mod Depth", 0.0, 100.0, 30.0),
        ("HF Damping", 0.0, 100.0, 40.0),
        ("LF Damping", 0.0, 100.0, 15.0),
        ("Shimmer", 0.0, 100.0, 0.0),
        ("Mix", 0.0, 100.0, 30.0),
        ("Duck Amount", 0.0, 40.0, 0.0),
        ("Duck Attack", 0.5, 200.0, 5.0),
        ("Duck Release", 20.0, 3000.0, 300.0),
    ])
}

/// This panel's real content size, headless-probed once and cached
/// (`+4px` margin); the caller adds `2.0 * CENTRAL_PANEL_MARGIN`.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    measure_once(&MEASURED, |ui| {
        draw_panel_contents(ui, &probe_controls(), 1)
            + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

#[cfg(test)]
mod tests {
    use super::super::widgets::{assert_heading_rules_fit_their_panes, LabelKnobRow};
    use super::*;

    const PANES: [(&str, PaneFn); 3] = [
        ("Space", draw_space_pane),
        ("Character", draw_character_pane),
        ("Output", draw_output_pane),
    ];

    fn run_panel(ctx: &egui::Context, c: &[effects::EffectControl]) -> egui::FullOutput {
        crate::headless_frame::run_frame(ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_panel_contents(ui, c, 1);
            });
        })
    }

    /// Every pane self-bounds: none reports anywhere near a 3000px row.
    #[test]
    fn no_pane_balloons_in_an_ultra_wide_row() {
        let controls = probe_controls();
        for (name, draw) in PANES {
            let ctx = crate::fonts::context();
            let mut width = 0.0;
            let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.set_width(3000.0);
                    let layout = PaneLayout::new(ui);
                    width = ui
                        .horizontal(|ui| draw(ui, &controls, 1, &layout, 0.0))
                        .inner
                        .width();
                });
            });
            assert!(width < 400.0, "{name} pane ballooned to {width}px");
        }
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let ctx = crate::fonts::context();
        let out = run_panel(&ctx, &probe_controls());
        let accent = ctx.global_style().visuals.selection.bg_fill;
        assert_eq!(assert_heading_rules_fit_their_panes(&out.shapes, accent), 3);
    }

    /// Left to right Space, Character, Output, all one height and
    /// `PANE_GAP` apart; in every row the label sits at the content's
    /// left edge and the knob at its right edge.
    #[test]
    fn panes_line_up_with_labels_left_and_knobs_right() {
        let controls = probe_controls();
        let ctx = crate::fonts::context();
        let mut rects: Vec<egui::Rect> = Vec::new();
        let mut rows: Vec<(&str, LabelKnobRow)> = Vec::new();
        let mut layout = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.spacing_mut().item_spacing.x = PANE_GAP;
                let l = PaneLayout::new(ui);
                let height = tallest_pane_height(ui, &controls, 1, &l);
                rects = ui
                    .horizontal_top(|ui| {
                        PANES
                            .iter()
                            .map(|(_, draw)| draw(ui, &controls, 1, &l, height))
                            .collect()
                    })
                    .inner;
                let output = [&SHIMMER_KNOB, &MIX_KNOB].into_iter().chain(&DUCKING_KNOBS);
                let groups = [
                    (SPACE_KNOBS.iter().collect::<Vec<_>>(), l.space.row),
                    (CHARACTER_KNOBS.iter().collect(), l.character.row),
                    (output.collect(), l.output.row),
                ];
                for (knob, row_width) in groups
                    .iter()
                    .flat_map(|(knobs, w)| knobs.iter().map(move |k| (*k, *w)))
                {
                    let ctrl = find(&controls, knob.param).unwrap();
                    let row = label_knob_row(
                        ui,
                        knob.label,
                        (2, knob.key),
                        ctrl,
                        knob.size,
                        knob.format,
                        row_width,
                    );
                    rows.push((knob.label, row));
                }
                layout = Some(l);
            });
        });
        let layout = layout.unwrap();
        for pair in rects.windows(2) {
            assert!(
                (pair[1].left() - pair[0].right() - PANE_GAP).abs() < 0.5,
                "{rects:?}"
            );
            assert_eq!(pair[0].height(), pair[1].height(), "{rects:?}");
            assert_eq!(pair[0].top(), pair[1].top());
        }
        for (label, row) in rows {
            assert!(
                row.label.right() + 4.0 <= row.knob.left(),
                "{label}: {row:?}"
            );
            assert!((row.label.left() - row.rect.left()).abs() < 0.5, "{label}");
            assert!((row.knob.right() - row.rect.right()).abs() < 0.5, "{label}");
        }
        // A row spans its pane's content width exactly.
        for (rect, w) in rects
            .iter()
            .zip([layout.space, layout.character, layout.output])
        {
            assert!((rect.width() - w.row - pane_horizontal_margins()).abs() < 0.5);
        }
    }

    #[test]
    fn character_lists_its_six_knobs_in_order_and_every_knob_exists() {
        let labels: Vec<&str> = CHARACTER_KNOBS.iter().map(|k| k.label).collect();
        assert_eq!(
            labels,
            [
                "Diffusion",
                "Width",
                "Mod Rate",
                "Mod Depth",
                "LF Damping",
                "HF Damping"
            ]
        );
        let controls = probe_controls();
        for knob in all_knobs() {
            assert!(find(&controls, knob.param).is_some(), "{}", knob.param);
        }
    }

    /// The decay chart is gone: no long polyline is drawn any more.
    #[test]
    fn no_curve_is_drawn() {
        let ctx = crate::fonts::context();
        let out = run_panel(&ctx, &probe_controls());
        let curves = out
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Path(p) if p.points.len() > 32))
            .count();
        assert_eq!(curves, 0);
    }

    /// The Output pane: Shimmer, separator, the three ducking knobs,
    /// separator, Mix, top to bottom.
    #[test]
    fn output_pane_holds_shimmer_ducking_and_mix_in_order() {
        let labels: Vec<&str> = std::iter::once(&SHIMMER_KNOB)
            .chain(&DUCKING_KNOBS)
            .chain(std::iter::once(&MIX_KNOB))
            .map(|k| k.label)
            .collect();
        assert_eq!(
            labels,
            [
                "Shimmer",
                "Duck Amount",
                "Duck Attack",
                "Duck Release",
                "Mix"
            ]
        );
        let ctx = crate::fonts::context();
        let controls = probe_controls();
        let out = run_panel(&ctx, &controls);
        // Two separators (Shimmer | ducking | Mix), none elsewhere.
        let separator = ctx
            .global_style()
            .visuals
            .widgets
            .noninteractive
            .bg_stroke
            .color;
        let separators = out
            .shapes
            .iter()
            .filter(|s| match &s.shape {
                egui::Shape::LineSegment { points, stroke } => {
                    stroke.color == separator && (points[0].y - points[1].y).abs() < 0.01
                }
                _ => false,
            })
            .count();
        assert_eq!(separators, 2);
    }

    /// The Output pane, now the tallest, sets every pane's height, and
    /// fits inside it.
    #[test]
    fn every_pane_is_as_tall_as_the_output_pane_needs() {
        let controls = probe_controls();
        let ctx = crate::fonts::context();
        let mut natural = 0.0;
        let mut shared = 0.0;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let l = PaneLayout::new(ui);
                natural = ui
                    .horizontal_top(|ui| draw_output_pane(ui, &controls, 7, &l, 0.0))
                    .inner
                    .height();
                shared = tallest_pane_height(ui, &controls, 1, &l);
            });
        });
        assert!((natural - shared).abs() < 0.5, "{natural} vs {shared}");
    }

    #[test]
    fn tapered_knobs_match_the_panel() {
        let controls = probe_controls();
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_REVERB_ID,
            false,
            &controls,
            |ui| {
                draw_panel_contents(ui, &controls, 1);
            },
        );
    }

    /// Panes of 102 + 123 + 130 (label rows 82, 103, 110, 20 of margins
    /// each) and two 4 gaps; measured 369 x 184 content (368 before egui 0.34's font renderer, 366 before 0.33's even kerning) (was 398 wide: one shared
    /// 130 pane width). Must not grow back.
    #[test]
    fn the_reverb_panel_is_no_wider_than_369() {
        let size = measure_panel_size() - egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN);
        assert!(size.x <= 369.0, "{size:?}");
    }

    #[test]
    fn measure_panel_size_reports_a_sane_nonzero_size() {
        let size = measure_panel_size();
        assert!(
            size.x > 100.0 && size.x < 1200.0,
            "expected a sane measured width, got {}",
            size.x
        );
        assert!(
            size.y > 50.0 && size.y < 800.0,
            "expected a sane measured height, got {}",
            size.y
        );
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Reverb",
            &super::probe_controls(),
        );
    }
}
