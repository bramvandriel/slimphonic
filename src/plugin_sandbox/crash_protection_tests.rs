//! The wrapper's "Crash protection (sandbox)" checkbox on the Generic tab, in real frames
//! against a third-party copy of the probe: a toggle saves the user's pref, reloads that one
//! slot in or out of its host child (state, id and editor kept), is no undo step and says so
//! in the Status bar; another instance waits for its next load.

use super::failure_tests::{find, Rig};
use crate::effects::EffectSlot;
use eframe::egui;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const ROW: &str = "Crash protection (sandbox)";

fn click(rig: &mut Rig, at: egui::Pos2) {
    for pressed in [true, false] {
        rig.frame(
            true,
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
}

/// The Generic tab of `slot`'s open editor, drawn, and the row's centre.
fn open_generic(rig: &mut Rig, slot: &EffectSlot) -> egui::Pos2 {
    slot.show_editor.store(true, Ordering::Relaxed);
    *slot.wrapper_tab.lock().unwrap() = Some(crate::WrapperTab::Generic);
    rig.frame(true, Vec::new());
    let out = rig.frame(true, Vec::new());
    find(&out, ROW)
        .expect("the row on the Generic tab")
        .center()
}

#[test]
fn ticking_and_unticking_moves_that_slot_in_and_out_of_its_child_and_leaves_the_others() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("crash-protection");
        crate::headless_frame::draw_viewports_in_the_frame(&rig.ctx);
        rig.add_instance();
        let (first, second) = (rig.slots()[0].clone(), rig.slots()[1].clone());
        assert!(first.sandboxed() && second.sandboxed(), "the pref is on");
        for _ in 0..4 {
            rig.block();
        }
        super::failure_tests::control(&first.controls, "Plain")
            .value
            .set(0.8);
        for _ in 0..4 {
            rig.block();
        }
        let undo_depth = rig.app.undo.undo_stack.len();
        let key = first.source.key().unwrap();
        let name = first.display_name.clone();

        // Unticking: in-process at once, the pref off, the other instance as it was.
        let at = open_generic(&mut rig, &first);
        click(&mut rig, at);
        let now = rig.slots();
        assert!(!Arc::ptr_eq(&now[0], &first), "a new instance");
        assert_eq!(now[0].id, first.id, "the same slot");
        assert!(!now[0].sandboxed(), "in-process");
        assert!(
            now[0].show_editor.load(Ordering::Relaxed),
            "the editor stays open"
        );
        let kept = super::failure_tests::control(&now[0].controls, "Plain")
            .value
            .get();
        assert!((kept - 0.8).abs() < 1e-3, "state kept, got {kept}");
        assert!(!rig.app.web_catalog.prefs.sandboxed(&key));
        assert!(Arc::ptr_eq(&now[1], &second) && now[1].sandboxed());
        assert_eq!(rig.app.undo.undo_stack.len(), undo_depth, "no undo step");
        assert_eq!(
            rig.app.status.text(),
            Some(format!("{name} now runs without crash protection").as_str())
        );
        // The pref went to the settings file.
        assert!(!crate::settings::load_plugin_prefs()
            .sandboxed
            .contains(&key.to_string()));

        // Ticking: sandboxed again, the facts line says so, the other instance untouched.
        let at = open_generic(&mut rig, &now[0]);
        click(&mut rig, at);
        let now = rig.slots();
        assert!(now[0].sandboxed() && now[0].show_editor.load(Ordering::Relaxed));
        assert_eq!(now[0].id, first.id);
        assert!(rig.app.web_catalog.prefs.sandboxed(&key));
        assert!(crate::settings::load_plugin_prefs()
            .sandboxed
            .contains(&key.to_string()));
        assert!(Arc::ptr_eq(&now[1], &second));
        assert_eq!(rig.app.undo.undo_stack.len(), undo_depth);
        assert_eq!(
            rig.app.status.text(),
            Some(format!("{name} now runs with crash protection").as_str())
        );
        let out = rig.frame(true, Vec::new());
        let mut says_sandboxed = false;
        for shape in &out.shapes {
            crate::ui::panel_probe::walk(&shape.shape, &mut |s| {
                if let egui::Shape::Text(t) = s {
                    says_sandboxed |= t.galley.text().contains(", sandboxed");
                }
            });
        }
        assert!(says_sandboxed, "the facts line says it runs sandboxed");
    });
}

#[test]
fn a_bundled_plugin_and_a_ladspa_one_get_no_crash_protection_row() {
    let bundled = crate::plugin_source::PluginSource::Clap {
        path: crate::plugin_library::bundled_clap("slimphonic_triadic_synth", "triadic_synth.clap"),
        plugin_id: "com.slimphonic.triadic-synth".to_string(),
    };
    assert_eq!(crate::app_tracks::sandbox_row_of(&bundled, false), None);
    let ladspa = crate::plugin_source::PluginSource::Ladspa {
        path: "/usr/lib/ladspa/x.so".into(),
        index: 0,
    };
    assert_eq!(crate::app_tracks::sandbox_row_of(&ladspa, false), None);
    let third_party = crate::plugin_source::PluginSource::Clap {
        path: "/home/u/.clap/x.clap".into(),
        plugin_id: "org.x.y".to_string(),
    };
    assert_eq!(
        crate::app_tracks::sandbox_row_of(&third_party, true),
        Some(true)
    );
}
