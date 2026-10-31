use super::*;

#[test]
pub(crate) fn hide_editor_is_a_no_op_when_there_was_never_a_native_gui_to_hide() {
    // The Sampler has no `clap.gui`: hiding must not panic or start the
    // destroy clock.
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Sampler);
    app.tracks[idx].hide_editor(42.0);
    assert!(app.tracks[idx].view.embedded_gui.is_none());
    assert!(!app.tracks[idx].view.show_editor);
    assert!(
        app.tracks[idx].view.gui_hidden_since.is_none(),
        "nothing hidden, no clock"
    );
}
