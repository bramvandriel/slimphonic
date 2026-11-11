//! Test-only: the memoized control layout: built once per change, not once per frame.

use super::control_layout::ControlLayout;
use super::*;
use crate::ui::panel_probe::{probe_controls_from, probe_effect_slot};

/// A realistic big plugin (Fire has 4,634): thousands of parameters, some in modules, the
/// promoted "Mix" last.
fn many_controls(count: usize) -> Vec<effects::EffectControl> {
    let controls = probe_controls_from(
        (0..count)
            .map(|i| (format!("Param {i}"), 0.0, 1.0, 0.5))
            .chain([("Mix".to_string(), 0.0, 1.0, 1.0)]),
    );
    for control in controls.iter().step_by(2) {
        control.set_meta(effects::ControlMeta {
            module: Arc::from("Stage"),
            ..Default::default()
        });
    }
    controls
}

/// One frame of what a visible slot draws: its header knob, and the generic panel's list.
fn frame(ctx: &egui::Context, slot: &effects::EffectSlot) {
    let _ = crate::headless_frame::run_frame(ctx, egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                draw_header_knob(ui, slot, None, BarLayer::Plain);
            });
            let promoted = control_layout(ui.ctx(), &slot.controls).promoted;
            generic_control_list(ui, &slot.controls, &|i| promoted == Some(i), None, false);
        });
    });
}

fn builds() -> usize {
    control_layout::BUILDS.with(|b| b.get())
}

#[test]
fn a_slot_with_five_thousand_parameters_builds_its_layout_once_over_many_frames() {
    let slot = probe_effect_slot("Fire", many_controls(5_000));
    let ctx = crate::fonts::context();
    frame(&ctx, &slot);
    let after_first = builds();
    assert_eq!(after_first, 2, "one layout and one set of knob formats");
    for _ in 0..30 {
        frame(&ctx, &slot);
    }
    assert_eq!(
        builds(),
        after_first,
        "no frame after the first walks the controls"
    );
    let layout = control_layout(&ctx, &slot.controls);
    assert_eq!(layout.promoted, Some(5_000));
    assert_eq!(layout.modules.len(), 1);
}

#[test]
fn a_plugin_param_rescan_rebuilds_the_layout() {
    let slot = probe_effect_slot("Fire", many_controls(200));
    let ctx = crate::fonts::context();
    frame(&ctx, &slot);
    let before = builds();
    let layout = control_layout(&ctx, &slot.controls);
    assert_eq!(layout.promoted, Some(200));
    assert_eq!(builds(), before, "a repeat is a hit");
    // The plugin now calls its first parameter "Mix" and hides the old one.
    slot.controls[0].set_info("Mix", effects::ControlMeta::default(), 0.0, 1.0, 0.5);
    slot.controls[200].set_meta(effects::ControlMeta {
        flags: effects::ControlFlags::DEFAULT.with_hidden(),
        ..Default::default()
    });
    frame(&ctx, &slot);
    assert_eq!(builds(), before + 2, "layout and formats, once each");
    let layout = control_layout(&ctx, &slot.controls);
    assert_eq!(
        layout.promoted,
        Some(0),
        "the renamed control is promoted now"
    );
    assert!(
        !layout.plain.contains(&200),
        "the hidden one is out of the list"
    );
}

#[test]
fn a_plugin_swap_does_not_reuse_the_old_layout() {
    let ctx = crate::fonts::context();
    let first = probe_effect_slot("A", many_controls(50));
    frame(&ctx, &first);
    let before = builds();
    drop(first);
    // The allocator may hand the new list the old address and length.
    let second = probe_effect_slot(
        "B",
        probe_controls_from((0..51).map(|i| (format!("X{i}"), 0.0, 1.0, 0.5))),
    );
    frame(&ctx, &second);
    assert_eq!(
        builds(),
        before + 1,
        "a new layout; no promoted knob, so no formats"
    );
    assert_eq!(control_layout(&ctx, &second.controls).promoted, None);
}

/// `cargo test --release bench_control_layout -- --ignored --nocapture`: a frame of a
/// 5,000-parameter slot's header and list, against what each frame did before the memo (two
/// full format passes and three promoted-control searches, plus the list's per-row meta reads).
#[test]
#[ignore]
fn bench_control_layout() {
    let slot = probe_effect_slot("Fire", many_controls(5_000));
    let ctx = crate::fonts::context();
    frame(&ctx, &slot);
    let time = |f: &mut dyn FnMut()| {
        let start = std::time::Instant::now();
        for _ in 0..200 {
            f();
        }
        start.elapsed().as_secs_f64() * 1e6 / 200.0
    };
    let memoized = time(&mut || frame(&ctx, &slot));
    let before = time(&mut || {
        for _ in 0..3 {
            std::hint::black_box(header_knob_index(&slot.controls));
        }
        for _ in 0..2 {
            std::hint::black_box(panel_knob_formats(None, false, &slot.controls));
        }
        std::hint::black_box(ControlLayout::build(&slot.controls));
    });
    println!("bench_control_layout: frame with memo {memoized:.1} us; the walks it replaced {before:.1} us");
}
