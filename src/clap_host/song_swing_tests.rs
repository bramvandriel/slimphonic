//! `com.slimphonic.swing`, host side, against `fake_plugin`: what an in-process plugin
//! reads, and that a sandbox child, which withholds it, offers nothing.

use super::fake_plugin::{FakeFactory, FakeState};
use super::*;
use crate::song_swing::{publish_song_swing, withhold_song_swing};

/// The swing a plugin hosted on `host` reads through the extension; `None` when absent.
fn read_swing(host: *const ClapHost) -> Option<ClapSwing> {
    unsafe {
        let ext =
            ((*host).get_extension)(host, c"com.slimphonic.swing".as_ptr()) as *const ClapHostSwing;
        let ext = ext.as_ref()?;
        let mut out = ClapSwing::STRAIGHT;
        (ext.get)(host, &mut out).then_some(out)
    }
}

#[test]
fn an_in_process_plugin_gets_the_songs_swing_and_sees_the_guis_next_publish() {
    crate::song_swing::reset_song_swing_for_test();
    let state = Arc::new(FakeState::default());
    let _core = FakeFactory::new(state.clone()).load("Fake").unwrap();
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), None, None);
    app.swing = crate::swing::Swing::STRAIGHT.with_amount(66.0).unwrap();
    app.publish_midi_notes(4.0);
    let swing = read_swing(state.host()).expect("offered once the GUI published");
    assert_eq!(
        (swing.amount, swing.feel_ms),
        (66.0, 0.0),
        "the song's current swing"
    );
    app.swing = crate::swing::Swing::STRAIGHT
        .with_amount(71.5)
        .and_then(|s| s.with_feel(-12.0))
        .unwrap();
    app.publish_midi_notes(4.0);
    let swing = read_swing(state.host()).unwrap();
    assert_eq!((swing.amount, swing.feel_ms), (71.5, -12.0));
}

/// Before the GUI's first publish the swing reads straight, as a new song is.
#[test]
fn before_the_first_publish_the_swing_is_straight() {
    crate::song_swing::reset_song_swing_for_test();
    let state = Arc::new(FakeState::default());
    let _core = FakeFactory::new(state.clone()).load("Fake").unwrap();
    assert_eq!(read_swing(state.host()), Some(ClapSwing::STRAIGHT));
}

/// A sandbox child withholds the extension first thing (`child::run`): a plugin there gets
/// null and plays straight, whatever was published.
#[test]
fn a_sandbox_child_withholds_the_swing() {
    crate::song_swing::reset_song_swing_for_test();
    let state = Arc::new(FakeState::default());
    let _core = FakeFactory::new(state.clone()).load("Fake").unwrap();
    withhold_song_swing();
    publish_song_swing(::swing::Swing::STRAIGHT.with_amount(70.0).unwrap());
    assert!(offered_extension(b"com.slimphonic.swing").is_null());
    assert_eq!(read_swing(state.host()), None);
    crate::song_swing::reset_song_swing_for_test();
}

/// The plugin may call `get` from `process`: two atomic loads, nothing allocated.
#[test]
fn reading_the_swing_allocates_nothing() {
    crate::song_swing::reset_song_swing_for_test();
    let state = Arc::new(FakeState::default());
    let _core = FakeFactory::new(state.clone()).load("Fake").unwrap();
    publish_song_swing(::swing::Swing::STRAIGHT.with_amount(60.0).unwrap());
    let host = state.host();
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    let mut sum = 0.0;
    for _ in 0..1000 {
        sum += read_swing(host).map_or(0.0, |s| s.amount);
    }
    assert_eq!(events(), before);
    assert_eq!(sum, 60_000.0);
}
