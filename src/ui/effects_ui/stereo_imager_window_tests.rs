//! Test-only: Slim Stereo Imager in its wrapper window, the real committed `.clap` on a track's
//! effect chain: its own panel (three panes) and not the generic parameter list, one size, and the
//! stereo tap the readouts will read.

use super::*;
use crate::ui::panel_probe::walk;

#[test]
fn the_effect_window_shows_the_imagers_panel_and_not_the_generic_one() {
    crate::settings::with_temp_config_home(|| {
        let path =
            crate::plugin_library::bundled_clap("slimphonic_stereo_imager", "stereo_imager.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the committed Stereo Imager");
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let track = app.add_track_with_name("Bass".into());
        let handle = app.tracks[track].track.clone();
        app.add_effect_to_chain(
            &handle.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(info)),
        );
        let slot = handle.effects.snapshot()[0].clone();
        assert_eq!(
            slot.source.bundled_kind(),
            Some(effects::BundledEffectKind::StereoImager)
        );
        assert!(slot.spectrum_tap.is_some(), "the readouts' stereo tap");
        slot.show_editor.store(true, Ordering::Relaxed);

        let ctx = crate::fonts::context();
        let mut placements = WindowPlacements::default();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                let ctx = &ui.ctx().clone();
                let _ = draw_effect_editor_window(
                    ctx,
                    &slot,
                    48_000,
                    120.0,
                    0,
                    crate::span_edit::SnapGrid::new(
                        4,
                        crate::time_signature::TimeSignature::COMMON,
                    ),
                    None,
                    Some(crate::RouteTarget::Master),
                    effect_owner_accent(None, &ctx.global_style().visuals),
                    &SourcePicks::default(),
                    &mut placements,
                    &PluginFacts::default(),
                    None,
                    EffectWindowKeys::default(),
                    false,
                );
            });
            texts.clear();
            for s in &out.shapes {
                walk(&s.shape, &mut |shape| {
                    if let egui::Shape::Text(t) = shape {
                        texts.push(t.galley.text().to_string());
                    }
                });
            }
        }
        for title in ["BALANCE", "STEREO", "OUTPUT"] {
            assert!(texts.iter().any(|t| t == title), "{title} in {texts:?}");
        }
        assert_eq!(
            dedicated_effect_window_size(
                effects::BundledEffectKind::StereoImager,
                MIN_WRAPPER_WIDTH
            )
            .resize,
            PanelResize::Fixed
        );
    });
}
