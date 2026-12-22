use super::*;
use crate::InstrumentKind;

/// Every track kind gets a name-derived hue, an empty Instrument track and a Samples track
/// included; only a Reference stays neutral grey.
#[test]
fn every_track_kind_but_a_reference_gets_its_own_color() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx, None, None);

    let coloured = [
        app.add_track(InstrumentKind::TriadicSynth),
        app.add_empty_instrument_track(),
        app.add_track(InstrumentKind::Bus),
        app.add_track(InstrumentKind::Sample),
        app.add_automation_track(),
    ];
    for idx in coloured {
        let track = &app.tracks[idx];
        assert!(track.has_own_color(), "{:?}", track.kind);
        assert_ne!(track_color(track), NEUTRAL_TRACK_COLOR, "{:?}", track.kind);
    }

    let reference = app.add_reference_track();
    let reference = &app.tracks[reference];
    assert_eq!(reference.kind, crate::TrackKind::Reference);
    assert!(!reference.has_own_color());
    assert_eq!(track_color(reference), NEUTRAL_TRACK_COLOR);
}

/// Two loaded Instrument tracks sharing a name share a color.
#[test]
fn two_loaded_instrument_tracks_with_the_same_name_share_a_color() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let a = app.add_track(InstrumentKind::TriadicSynth);
    let b = app.add_track(InstrumentKind::TriadicSynth);
    app.tracks[a].name = "Vital".to_string();
    app.tracks[b].name = "Vital".to_string();
    assert_eq!(track_color(&app.tracks[a]), track_color(&app.tracks[b]));
}
