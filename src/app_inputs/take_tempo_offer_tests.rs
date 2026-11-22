//! Test-only: a take recorded while a sync owned the tempo offers the session's tempo on the
//! Status bar, and taking the offer is one undo step that leaves the take on the grid.

use super::take_tests::{app_with_armed_track, FakeCapture};
use super::*;
use crate::app_state::StatusAction;
use crate::take_writer::tests::wait_for;

const FRAMES: usize = 4800;

/// Starts a take on each of `tracks`, records `FRAMES` frames and completes them in one pass.
fn record(app: &mut SlimphonicApp, tracks: &[usize]) {
    let mut ids = Vec::new();
    for &idx in tracks {
        let capture = FakeCapture::with_rate(48_000);
        app.tracks[idx].track.set_input(Some(capture.clone()));
        app.start_take(idx, StartAnchor::Now);
        capture.take.push(&[0.5; FRAMES]);
        let id = app.tracks[idx].id;
        let writer = app.takes.active_takes[&id].writer.clone();
        assert!(wait_for(|| writer.frames_written() == FRAMES as u64));
        writer.stop_and_join();
        ids.push(id);
    }
    for id in ids {
        app.complete_take(id);
    }
}

/// An app whose project is at 100 BPM and whose session (a sync) is at `session`.
fn app_under(tag: &str, session: Option<f32>) -> (SlimphonicApp, usize) {
    let (mut app, idx) = app_with_armed_track(tag);
    app.tempo_bpm = 100.0;
    app.tempo_row.external_bpm = session;
    app.tempo_row.from_outside = session.is_some();
    (app, idx)
}

fn offered(app: &SlimphonicApp) -> Option<(String, StatusAction)> {
    let notice = app.status.notice()?;
    Some((notice.text.clone(), notice.action?))
}

fn pinned(instance: &SampleClipInstance) -> f32 {
    match instance.placement.length {
        crate::clip_placement::PlacementLength::Pinned(v) => v,
        crate::clip_placement::PlacementLength::FollowsClip => panic!("a take is pinned"),
    }
}

/// The offer, taken: the project's tempo becomes the session's in one undo step and the take
/// stays as it was placed.
fn take_the_offer_and_check(session: f32, tag: &str) {
    let (mut app, idx) = app_under(tag, Some(session));
    record(&mut app, &[idx]);
    let (text, action) = offered(&app).expect("an offer");
    assert_eq!(
        text,
        format!("Recorded at {session} BPM; the project is at 100 BPM.")
    );
    assert_eq!(action, StatusAction::AdoptTempo(session));
    assert_eq!(action.label(), format!("Use {session} BPM"));

    let clip = &app.tracks[idx].sample_instances[0];
    let (start, length) = (clip.placement.start_beat, pinned(clip));
    let seconds = FRAMES as f32 / 48_000.0;
    assert!(
        (length - seconds * session / 60.0).abs() < 1e-3,
        "placed as played at the session tempo"
    );

    app.status.clear();
    app.apply_status_action(action);
    assert_eq!(app.tempo_bpm, session);
    assert!(
        app.pending_tempo_restretch.is_none(),
        "no restretch question"
    );
    let clip = &app.tracks[idx].sample_instances[0];
    assert_eq!((clip.placement.start_beat, pinned(clip)), (start, length));
    assert_eq!(clip.stretch, crate::clip_mix::ClipStretch::Off);
    app.undo();
    assert_eq!(app.tempo_bpm, 100.0, "one step takes it back");
}

#[test]
fn a_take_recorded_at_a_link_peers_tempo_offers_it_as_one_undo_step() {
    crate::settings::with_temp_config_home(|| take_the_offer_and_check(130.0, "link_offer"));
}

#[test]
fn a_take_recorded_while_following_a_midi_clock_offers_the_clock_s_tempo() {
    crate::settings::with_temp_config_home(|| take_the_offer_and_check(127.5, "clock_offer"));
}

#[test]
fn equal_tempos_and_no_sync_offer_nothing() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_under("equal", Some(100.0));
        record(&mut app, &[idx]);
        assert_eq!(offered(&app), None, "equal tempos");

        let (mut app, idx) = app_under("alone", None);
        record(&mut app, &[idx]);
        assert_eq!(offered(&app), None, "no sync");
    });
}

#[test]
fn a_session_tempo_outside_the_tempo_range_offers_nothing() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_under("too_fast", Some(999.0));
        record(&mut app, &[idx]);
        assert_eq!(offered(&app), None, "the project could not take 999 BPM");
    });
}

#[test]
fn an_offer_goes_when_the_session_tempo_moves_away_from_it() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_under("moved", Some(130.0));
        record(&mut app, &[idx]);
        app.drop_stale_tempo_offer();
        assert!(offered(&app).is_some(), "the session still plays 130");
        app.tempo_row.external_bpm = Some(150.0);
        app.drop_stale_tempo_offer();
        assert_eq!(
            offered(&app),
            None,
            "its pill would set a tempo the session left"
        );
    });
}

#[test]
fn two_takes_finishing_together_post_one_offer() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, first) = app_under("pair", Some(130.0));
        let second = app.add_track(crate::InstrumentKind::Recording);
        app.tracks[second].audio_input = app.tracks[first].audio_input.clone();
        app.tracks[second].name = format!("{} two", app.tracks[first].name);
        record(&mut app, &[first, second]);
        let (text, _) = offered(&app).expect("one offer");
        assert_eq!(text, "Recorded at 130 BPM; the project is at 100 BPM.");
        assert!(app.status.take().is_some());
        assert_eq!(app.status.notice(), None, "nothing queued behind it");
    });
}

#[test]
fn a_tempo_prints_whole_or_with_up_to_two_decimals() {
    let label = |bpm| StatusAction::AdoptTempo(bpm).label();
    assert_eq!(label(130.0), "Use 130 BPM");
    assert_eq!(label(127.5), "Use 127.5 BPM");
    assert_eq!(label(99.987), "Use 99.99 BPM");
}
