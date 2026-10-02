//! What the bundled plugins' panels measure themselves with: a synthetic
//! control list mirroring the plugin's params (`probe_controls`), a
//! throwaway `EffectSlot` around it (`probe_effect_slot`), and a headless
//! frame to lay the real panel out in once (`probe_frame`,
//! `measure_once`). `StyleGuideAndTips.md` section 2: measure, don't
//! guess.

use std::sync::{Arc, OnceLock};

use eframe::egui;

use crate::effects;

/// A small pad on a measured size: egui's float slack could otherwise
/// leave the window a fraction short and trigger scrollbars.
pub(crate) const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

/// One control per `(name, min, max, default)`, each at its default.
pub(crate) fn probe_controls_from<S: Into<String>>(
    specs: impl IntoIterator<Item = (S, f32, f32, f32)>,
) -> Vec<effects::EffectControl> {
    specs
        .into_iter()
        .map(|(name, min, max, default)| {
            effects::EffectControl::new(
                name.into(),
                Arc::new(crate::atomic_value::AtomicF32::new(default)),
                min,
                max,
                default,
            )
        })
        .collect()
}

/// An `EffectSlot` named `name` around `controls` and an
/// `effects::NoopEffect`, so a probe can call a panel's real
/// `draw_panel`.
pub(crate) fn probe_effect_slot(
    name: &str,
    controls: Vec<effects::EffectControl>,
) -> Arc<effects::EffectSlot> {
    effects::EffectSlot::new(
        name.to_string(),
        effects::EffectSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        controls,
        Box::new(effects::NoopEffect),
        None,
    )
}

/// Runs `draw` in one fresh headless frame (a default `Context`, a
/// `CentralPanel`) and returns what it returns.
pub(crate) fn probe_frame<R>(draw: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let ctx = egui::Context::default();
    let mut draw = Some(draw);
    let mut out = None;
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(draw) = draw.take() {
                out = Some(draw(ui));
            }
        });
    });
    out.expect("the probe frame ran its panel")
}

/// `probe_frame`, once per process: the first call measures and caches in
/// `cell`, every later one returns the cached value.
pub(crate) fn measure_once<T: Clone>(
    cell: &OnceLock<T>,
    draw: impl FnOnce(&mut egui::Ui) -> T,
) -> T {
    cell.get_or_init(|| probe_frame(draw)).clone()
}

/// Asserts that every control in `probe` exists, by name, on the bundled
/// plugin `plugin_name` (instantiated for real through the CLAP host)
/// with the same range and default: a panel's measured size and its
/// tests are only as good as its probe's likeness to the plugin.
/// Reports every mismatch at once. Skips, loudly, when the plugin isn't
/// built.
#[cfg(test)]
pub(crate) fn assert_probe_matches_bundled_plugin(
    plugin_name: &str,
    probe: &[effects::EffectControl],
) {
    let Some(info) = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.name == plugin_name)
    else {
        eprintln!("skipping: {plugin_name} not found by scan_plugins");
        return;
    };
    let (_effect, real) =
        crate::clap_host::instantiate(&info, 48_000, 512).expect("hosting the bundled plugin");
    let close = |a: f32, b: f32| (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0);
    let mut mismatches = Vec::new();
    for p in probe {
        let Some(r) = real.iter().find(|r| r.name == p.name) else {
            mismatches.push(format!("{}: no such param on the plugin", p.name));
            continue;
        };
        for (what, probe_value, real_value) in [
            ("min", p.min(), r.min()),
            ("max", p.max(), r.max()),
            ("default", p.default(), r.default()),
        ] {
            if !close(probe_value, real_value) {
                mismatches.push(format!(
                    "{}: {what} is {probe_value} in the probe, {real_value} on the plugin",
                    p.name
                ));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{plugin_name}'s panel probe differs from the plugin:\n{}",
        mismatches.join("\n")
    );
}
