use super::*;

#[test]
pub(crate) fn loading_the_same_instrument_twice_postfixes_rather_than_prefixes() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx_a = app.add_track(InstrumentKind::Sampler);
    let idx_b = app.add_track(InstrumentKind::Sampler);
    assert_ne!(app.tracks[idx_a].name, app.tracks[idx_b].name);
    assert!(
        !app.tracks[idx_b].name.starts_with("0. "),
        "expected postfixed naming like MIDI clips, not the old '0. Name' prefix scheme"
    );
    assert!(
        app.tracks[idx_b].name.starts_with(&app.tracks[idx_a].name),
        "expected the second instance's name to extend the first's, e.g. 'Sampler 2'"
    );
}
