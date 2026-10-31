use super::*;
use crate::ui::panel_probe::{probe_controls_from, probe_effect_slot};

fn controls(names: &[&str]) -> Vec<effects::EffectControl> {
    probe_controls_from(names.iter().map(|n| (*n, 0.0, 100.0, 50.0)))
}

#[test]
fn mix_beats_output_and_case_does_not_matter() {
    assert_eq!(
        header_knob_index(&controls(&["Drive", "Output", "Mix"])),
        Some(2)
    );
    assert_eq!(header_knob_index(&controls(&["Drive", "output"])), Some(1));
    assert_eq!(header_knob_index(&controls(&["mIX", "Output"])), Some(0));
}

#[test]
fn a_name_ending_in_mix_and_dry_wet_qualify_but_output_gain_does_not() {
    // Surge XT Effects: "Output Mix" is its wet control.
    assert_eq!(
        header_knob_index(&controls(&["Drive", "Output Gain", "Output Mix"])),
        Some(2)
    );
    assert_eq!(
        header_knob_index(&controls(&["Output Mix", "Mix"])),
        Some(1),
        "a plain Mix beats Output Mix"
    );
    assert_eq!(
        header_knob_index(&controls(&["Drive", "Output Gain", "Dry/Wet"])),
        Some(2)
    );
    assert_eq!(
        header_knob_index(&controls(&["Dry/Wet", "Output"])),
        Some(0),
        "Dry/Wet beats Output"
    );
    assert_eq!(
        header_knob_index(&controls(&["Drive", "Output Gain"])),
        None
    );
    assert_eq!(
        header_knob_index(&controls(&["Remix"])),
        None,
        "no space before Mix"
    );
    assert_eq!(header_knob_index(&[]), None);
}

#[test]
fn a_read_only_or_hidden_control_is_ignored() {
    let list = controls(&["Mix", "Output", "Mix"]);
    let flagged = |clap_flags| effects::ControlMeta {
        module: Arc::from(""),
        flags: effects::ControlFlags::from_clap(clap_flags),
        step_count: 0,
    };
    list[0].set_meta(flagged(clap_abi::CLAP_PARAM_IS_READONLY));
    assert_eq!(header_knob_index(&list), Some(2), "the next Mix");
    list[2].set_meta(flagged(clap_abi::CLAP_PARAM_IS_HIDDEN));
    assert_eq!(header_knob_index(&list), Some(1), "falls back to Output");
}

/// One header row as the pane draws it, `width` wide: the right-aligned controls, the
/// row's height and the container's right edge.
fn header(slot: &effects::EffectSlot, width: f32) -> (HeaderRects, f32, f32) {
    let ctx = crate::fonts::context();
    let mut out = None;
    for frame in 0..2 {
        let input = egui::RawInput {
            time: Some(frame as f64 * 0.05),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(width);
                let right = ui.max_rect().right();
                let row = ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        draw_header_controls(ui, slot, None)
                    })
                    .inner
                });
                out = Some((row.inner, row.response.rect.height(), right));
            });
        });
    }
    out.unwrap()
}

fn assert_knob_at_the_right_edge(names: &[&str]) {
    let with = probe_effect_slot("Fx", controls(names));
    let (rects, height, right) = header(&with, 150.0);
    let knob = rects.knob.expect("promoted");
    assert!((knob.right() - right).abs() <= 1.0, "{knob:?} vs {right}");
    assert!(
        rects.bypass.right() <= knob.left(),
        "{:?} {knob:?}",
        rects.bypass
    );
    assert!(knob.left() - rects.bypass.right() <= 8.0, "directly left");
    assert_eq!(knob.height(), KnobSize::S.px());
    let without = probe_effect_slot("Fx", controls(&["Drive"]));
    let (plain, plain_height, _) = header(&without, 150.0);
    assert!(plain.knob.is_none());
    assert_eq!(height, plain_height, "the header's height is unchanged");
    assert!(
        (plain.bypass.right() - right).abs() <= 1.0,
        "bypass alone sits flush right"
    );
}

#[test]
fn mix_sits_at_the_right_edge_with_bypass_left_of_it() {
    assert_knob_at_the_right_edge(&["Drive", "Mix"]);
}

#[test]
fn output_alone_is_promoted_too() {
    assert_knob_at_the_right_edge(&["Drive", "Output"]);
}

#[test]
fn the_generic_list_drops_the_promoted_control() {
    let list = controls(&["Drive", "Mix", "Output"]);
    let promoted = header_knob_index(&list);
    let ctx = crate::fonts::context();
    let mut drawn = DrawnRows::default();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            drawn = generic_control_list(ui, &list, &|i| promoted == Some(i), None, false);
        });
    });
    let indices: Vec<usize> = drawn.rows.iter().map(|(i, _)| *i).collect();
    assert_eq!(indices, [0, 2], "Mix is in the header, Output stays");
}

#[test]
fn a_bundled_panel_still_finds_the_promoted_control_by_name() {
    // Compressor, Delay, Reverb, Saturation and Wummsgeber draw their own Mix through
    // `find_control`; the header takes no control away from them.
    let slot = probe_effect_slot("Compressor", controls(&["Mix"]));
    assert_eq!(header_knob_index(&slot.controls), Some(0));
    assert!(effects::find_control(&slot.controls, "Mix").is_some());
}
