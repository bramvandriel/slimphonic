use super::*;
use crate::InstrumentKind;

/// Only an Instrument track with an instrument loaded gets a
/// name-derived hue, as is a Bus; everything else is neutral grey.
#[test]
fn only_a_loaded_instrument_track_gets_its_own_color() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx, None, None);

    let loaded_idx = app.add_track(InstrumentKind::TriadicSynth);
    let empty_idx = app.add_empty_instrument_track();
    let bus_idx = app.add_track(InstrumentKind::Bus);
    let sample_idx = app.add_track(InstrumentKind::Sample);
    let automation_idx = app.add_automation_track();

    assert!(app.tracks[loaded_idx].has_own_color());
    assert_ne!(track_color(&app.tracks[loaded_idx]), NEUTRAL_TRACK_COLOR);

    assert!(
        app.tracks[bus_idx].has_own_color(),
        "a Bus has a name colour"
    );
    assert_ne!(track_color(&app.tracks[bus_idx]), NEUTRAL_TRACK_COLOR);

    for idx in [empty_idx, sample_idx, automation_idx] {
        assert!(
            !app.tracks[idx].has_own_color(),
            "track {idx} (kind {:?}) should not have its own color",
            app.tracks[idx].kind
        );
        assert_eq!(
            track_color(&app.tracks[idx]),
            NEUTRAL_TRACK_COLOR,
            "track {idx} (kind {:?}) should be the neutral grey",
            app.tracks[idx].kind
        );
    }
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

/// A Bus with no "Change color" pick wears a name-derived colour.
#[test]
fn a_bus_has_a_name_colour() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let bus = app.add_track(InstrumentKind::Bus);
    assert!(app.tracks[bus].color_override.is_none());
    assert!(app.tracks[bus].color().is_some());
}
