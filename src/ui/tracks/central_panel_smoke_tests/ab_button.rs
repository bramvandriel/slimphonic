//! The A/B button of a Reference row, in the place Mute and Solo take on every other row
//! (plan `20261203.ReferenceTrack`, E1c).

use super::*;

/// Where the Mute / Solo column's centre is in `row`.
fn column(probe: &TracksLayoutProbe, row: egui::Rect) -> egui::Pos2 {
    egui::pos2(probe.split_x - MUTE_COL_WIDTH / 2.0 - 4.0, row.center().y)
}

/// Two Buses and two References, laid out; the References' ids.
fn song() -> (
    SlimphonicApp,
    egui::Context,
    [u64; 2],
    crate::audio_backend::fake::FakeDriver,
) {
    let (mut app, driver) = crate::app_ab_tests::app_with_engine();
    app.add_track(InstrumentKind::Bus);
    app.add_track(InstrumentKind::Bus);
    let ids = [0, 1].map(|_| {
        let idx = app.add_track(InstrumentKind::Reference);
        app.tracks[idx].id
    });
    app.selection = crate::Selection::None;
    (app, crate::fonts::context(), ids, driver)
}

fn heard(app: &SlimphonicApp) -> Option<u64> {
    app.audio.as_ref().unwrap().ab_source()
}

#[test]
fn the_ab_button_sits_where_mute_and_solo_sit_on_a_reference_row_only() {
    let (mut app, ctx, ids, _driver) = song();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    for row in &probe.rows {
        click(&mut app, &ctx, column(&probe, row.0));
    }
    assert_eq!(heard(&app), None, "no other row has an A/B button");
    click(&mut app, &ctx, column(&probe, probe.reference_rows[0].0));
    assert_eq!(heard(&app), Some(ids[0]));
    assert!(
        app.tracks.iter().all(|t| !t.muted && !t.solo),
        "the reference row has no Mute or Solo"
    );
}

#[test]
fn turning_one_on_turns_the_others_off_and_clicking_the_lit_one_returns_to_the_song() {
    let (mut app, ctx, ids, _driver) = song();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let [first, second] = [0, 1].map(|i| column(&probe, probe.reference_rows[i].0));
    click(&mut app, &ctx, first);
    assert_eq!(app.tracks_view.ab.listened, Some(ids[0]));
    click(&mut app, &ctx, second);
    assert_eq!(
        (app.tracks_view.ab.listened, heard(&app)),
        (Some(ids[1]), Some(ids[1]))
    );
    click(&mut app, &ctx, second);
    assert_eq!((app.tracks_view.ab.listened, heard(&app)), (None, None));
}
