use super::*;
use crate::ui::{instrument_editor_view, BundledInstrumentKind};
use crate::WrapperTab;

fn add_triadic(app: &mut SlimphonicApp) -> usize {
    app.add_track_with_clap_plugin(
        Path::new(crate::BUNDLED_TRIADIC_SYNTH_PATH),
        crate::BUNDLED_TRIADIC_SYNTH_ID,
        "Slim Triadic Synth",
    )
}

fn swap_to_clap(app: &mut SlimphonicApp, idx: usize, path: &Path) {
    let info = crate::clap_host::plugins_in_file(path)
        .unwrap_or_default()
        .into_iter()
        .find(|i| i.is_instrument())
        .expect("an instrument in the file");
    app.change_instrument_to_clap_plugin(idx, &info.path, &info.plugin_id, &info.name);
}

fn installed(path: PathBuf) -> Option<PathBuf> {
    if path.exists() {
        Some(path)
    } else {
        eprintln!("skipping: {} not installed", path.display());
        None
    }
}

fn vital() -> Option<PathBuf> {
    installed(PathBuf::from(std::env::var_os("HOME")?).join(".clap/Vital.clap"))
}

fn surge() -> Option<PathBuf> {
    installed(PathBuf::from("/usr/lib/clap/Surge XT.clap"))
}

fn drumkit() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins/slimphonic_drumkit/drumkit.clap")
}

/// The editor's per-plugin state all starts over, whatever the old
/// plugin's editor had: tab choice, undo, and the
/// viewport itself.
#[test]
fn a_swap_resets_every_piece_of_editor_state() {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = add_triadic(&mut app);
    let view = instrument_editor_view(&app.tracks[idx]);
    assert_eq!(view.bundled_kind, Some(BundledInstrumentKind::TriadicSynth));
    assert_eq!(view.effective_tab, WrapperTab::Native, "our panel");
    let track = &mut app.tracks[idx];
    track.view.wrapper_tab = Some(WrapperTab::Generic);
    track.view.test_note_held = true;
    track.view.gui_hidden_since = Some(1.0);
    let old_viewport = track.editor_viewport_id();

    swap_to_clap(&mut app, idx, &drumkit());
    let track = &app.tracks[idx];
    assert_eq!(track.view.wrapper_tab, None);
    assert_eq!(track.view.gui_hidden_since, None);
    assert!(!track.view.test_note_held);
    assert!(track.view.embedded_gui.is_none());
    assert!(!track.view.param_undo.can_undo());
    assert_ne!(track.editor_viewport_id(), old_viewport, "a fresh window");
    assert!(
        track.view.show_editor,
        "a picked instrument opens its editor"
    );
    let view = instrument_editor_view(track);
    assert_eq!(view.bundled_kind, Some(BundledInstrumentKind::DrumKit));
    assert_eq!(view.effective_tab, WrapperTab::Native, "the Drum Kit panel");
}

/// Turning an instrument track into a Bus closes its editor: nothing
/// is left to edit.
#[test]
fn a_swap_to_bus_closes_the_editor() {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = add_triadic(&mut app);
    assert!(app.tracks[idx].view.show_editor);
    let old_viewport = app.tracks[idx].editor_viewport_id();
    app.change_instrument(idx, InstrumentKind::Bus);
    assert!(!app.tracks[idx].view.show_editor);
    assert_ne!(app.tracks[idx].editor_viewport_id(), old_viewport);
}

/// Undoing a swap restores the old plugin with its own default view,
/// not the tab picked for the one being undone.
#[test]
fn undoing_a_swap_gives_the_restored_plugin_its_own_view() {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = add_triadic(&mut app);
    swap_to_clap(&mut app, idx, &drumkit());
    app.tracks[idx].view.wrapper_tab = Some(WrapperTab::Generic);
    app.undo();
    let view = instrument_editor_view(&app.tracks[idx]);
    assert_eq!(view.bundled_kind, Some(BundledInstrumentKind::TriadicSynth));
    assert_eq!(view.effective_tab, WrapperTab::Native);
}

/// The reported bug: the Triadic Synth's editor had asked "native
/// GUI?" (no) and the answer was cached on the track, so Vital dropped
/// on top of it was shown as its parameter list. Also with the tab
/// explicitly set to Generic for the Triadic Synth. Heavy (loads
/// Vital): `cargo test instrument_swap_editor -- --ignored`.
#[test]
#[ignore]
fn triadic_then_swap_to_vital_shows_vitals_own_gui() {
    let Some(vital) = vital() else { return };
    for pick_generic_first in [false, true] {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = add_triadic(&mut app);
        // What the open editor's first frame asks.
        let before = instrument_editor_view(&app.tracks[idx]);
        assert!(!before.gui_supported);
        if pick_generic_first {
            app.tracks[idx].view.wrapper_tab = Some(WrapperTab::Generic);
        }
        swap_to_clap(&mut app, idx, &vital);
        let view = instrument_editor_view(&app.tracks[idx]);
        assert!(view.gui_supported, "Vital has a native GUI");
        assert_eq!(view.bundled_kind, None);
        assert_eq!(view.effective_tab, WrapperTab::Native);
        assert!(app.tracks[idx].view.show_editor);

        // And back: our own panel, not an attempt to embed Vital's.
        app.change_instrument_to_clap_plugin(
            idx,
            Path::new(crate::BUNDLED_TRIADIC_SYNTH_PATH),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            "Slim Triadic Synth",
        );
        let view = instrument_editor_view(&app.tracks[idx]);
        assert!(!view.gui_supported);
        assert_eq!(view.bundled_kind, Some(BundledInstrumentKind::TriadicSynth));
        assert_eq!(view.effective_tab, WrapperTab::Native);
        app.graceful_shutdown_plugins();
    }
}

/// Third-party to third-party: Vital to Surge XT stays on a native GUI,
/// even after the user had picked Generic for Vital.
#[test]
#[ignore]
fn swap_from_vital_to_surge_stays_native() {
    let (Some(vital), Some(surge)) = (vital(), surge()) else {
        return;
    };
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = add_triadic(&mut app);
    swap_to_clap(&mut app, idx, &vital);
    assert!(instrument_editor_view(&app.tracks[idx]).gui_supported);
    app.tracks[idx].view.wrapper_tab = Some(WrapperTab::Generic);
    swap_to_clap(&mut app, idx, &surge);
    let view = instrument_editor_view(&app.tracks[idx]);
    assert!(view.gui_supported, "Surge XT has a native GUI");
    assert_eq!(view.effective_tab, WrapperTab::Native);
    app.graceful_shutdown_plugins();
}
