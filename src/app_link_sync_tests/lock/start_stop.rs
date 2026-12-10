//! Start Stop Sync: our Play and Stop announced to the session, a peer's start and stop
//! followed, on the simulated clocks of `lock.rs`.

use super::launch::{first_frame_error_frames, press_play_at, wait_for_first_frame};
use super::{in_temp_settings, Sim};
use crate::{settings, SlimphonicApp};
use test_tmp::TestDir;

/// Link on with the option as given, one peer in the session (or none), settled.
fn sync_sim(sync: bool, peer: bool) -> Sim {
    let mut sim = Sim::new(120.0, 256);
    if peer {
        sim.r.fake.peer_joins(120.0);
    }
    sim.r.app.set_link_start_stop_sync(sync);
    sim.r.app.set_link_enabled(true, &sim.r.ctx);
    sim.run_secs(0.73);
    sim
}

#[test]
fn with_the_option_on_play_and_stop_with_a_peer_reach_the_session() {
    in_temp_settings(|| {
        let mut sim = sync_sim(true, true);
        assert!(!sim.r.fake.is_playing());
        press_play_at(&mut sim, 0.0);
        wait_for_first_frame(&mut sim);
        sim.run_secs(0.1);
        assert!(sim.r.fake.is_playing(), "the launch commit carried play");
        sim.r.app.toggle_playback();
        sim.run_secs(0.1);
        assert!(!sim.r.fake.is_playing());
        // Our own start and stop are not answered by their echo.
        assert_eq!(sim.r.fake.play_commits(), 2);
        sim.run_secs(1.0);
        assert!(!sim.r.app.playing);
        assert_eq!(sim.audio().transport_stamps().play_starts, 1);
    });
}

#[test]
fn with_the_option_off_the_session_never_sees_a_play_state() {
    in_temp_settings(|| {
        let mut sim = sync_sim(false, true);
        press_play_at(&mut sim, 0.0);
        wait_for_first_frame(&mut sim);
        sim.run_secs(0.2);
        sim.r.app.toggle_playback();
        sim.run_secs(0.2);
        assert_eq!(sim.r.fake.play_commits(), 0);
        assert!(!sim.r.fake.is_playing());
    });
}

#[test]
fn alone_with_the_option_on_play_starts_at_once_and_the_session_shows_it() {
    in_temp_settings(|| {
        let mut sim = sync_sim(true, false);
        sim.r.app.toggle_playback();
        sim.step();
        assert!(sim.r.app.playing);
        assert_eq!(sim.audio().transport_stamps().play_starts, 1);
        sim.run_secs(0.5);
        assert!(sim.r.fake.is_playing());
        assert_eq!(sim.audio().transport_stamps().play_starts, 1);
        sim.r.app.stop_all();
        sim.run_secs(0.2);
        assert!(!sim.r.fake.is_playing());
    });
}

#[test]
fn a_peer_s_start_launches_us_on_the_session_s_bar_from_the_start_position() {
    in_temp_settings(|| {
        let mut sim = sync_sim(true, true);
        sim.r.app.seek_transport(9.5);
        sim.run_secs(0.1);
        sim.r.fake.peer_sets_playing(true);
        sim.run_secs(0.05);
        assert!(sim.r.app.link.launch.is_some(), "a launch waits");
        wait_for_first_frame(&mut sim);
        let error = first_frame_error_frames(&sim, 9.5);
        assert!(error.abs() <= 2.0, "{error} frames");
        sim.run_secs(2.0);
        assert_eq!(sim.reanchors(), 0);
        assert!(sim.r.app.playing);
        // The session already played: nothing of ours was announced.
        assert_eq!(sim.r.fake.play_commits(), 0);
    });
}

#[test]
fn a_peer_s_stop_pauses_us_where_we_are() {
    in_temp_settings(|| {
        let mut sim = sync_sim(true, true);
        sim.r.fake.peer_sets_playing(true);
        sim.run_secs(0.05);
        wait_for_first_frame(&mut sim);
        sim.run_secs(1.0);
        sim.r.fake.peer_sets_playing(false);
        sim.run_secs(0.1);
        assert!(!sim.r.app.playing);
        let kept = sim.r.app.playhead_beats;
        assert!(kept > 1.0, "paused where it was: {kept}");
        assert_eq!(kept, sim.audio().playhead_beats());
        sim.run_secs(0.5);
        assert_eq!(sim.audio().playhead_beats(), kept);
        assert_eq!(sim.r.fake.play_commits(), 0, "no stop of ours answers it");
    });
}

#[test]
fn a_session_that_already_plays_does_not_start_us_joining_or_turning_the_option_on() {
    in_temp_settings(|| {
        let mut sim = Sim::new(120.0, 256);
        sim.r.fake.peer_joins(120.0);
        sim.r.fake.was_playing_when_we_joined();
        sim.r.app.set_link_start_stop_sync(true);
        sim.r.app.set_link_enabled(true, &sim.r.ctx);
        sim.run_secs(1.0);
        assert!(!sim.r.app.playing);
        assert!(sim.r.app.link.launch.is_none());
        assert_eq!(sim.audio().transport_stamps().play_starts, 0);

        let mut later = Sim::new(120.0, 256);
        later.r.fake.peer_joins(120.0);
        later.r.fake.was_playing_when_we_joined();
        later.r.app.set_link_enabled(true, &later.r.ctx);
        later.run_secs(0.73);
        later.r.app.set_link_start_stop_sync(true);
        later.run_secs(1.0);
        assert!(later.r.fake.start_stop_sync());
        assert!(!later.r.app.playing);
        assert!(later.r.app.link.launch.is_none());
    });
}

#[test]
fn a_peer_s_start_while_our_own_launch_waits_starts_the_song_once() {
    in_temp_settings(|| {
        let mut sim = sync_sim(true, true);
        press_play_at(&mut sim, 5.0);
        sim.step();
        sim.r.fake.peer_sets_playing(true);
        wait_for_first_frame(&mut sim);
        sim.run_secs(2.0);
        assert!(sim.r.app.playing);
        assert_eq!(sim.audio().transport_stamps().play_starts, 1);
        assert_eq!(sim.reanchors(), 0);
    });
}

#[test]
fn an_export_neither_announces_nor_follows_a_peer() {
    in_temp_settings(|| {
        let mut sim = sync_sim(true, true);
        let scratch = TestDir::new("slim_link_start_stop");
        let progress = sim
            .r
            .app
            .audio
            .as_mut()
            .unwrap()
            .begin_render(crate::audio::RenderJob {
                start_beats: 0.0,
                end_beats: 100_000.0,
                tail: crate::audio::TailMode::Cut,
                temp_dir: crate::audio::render_temp_dir(&scratch),
                master: true,
                stems: Vec::new(),
                stems_through_master: false,
                paced_by: None,
            })
            .expect("the render starts");
        let commits = sim.r.fake.ticks().1;
        sim.r.fake.peer_sets_playing(true);
        sim.r.app.ui_time += 0.3;
        sim.r.frame();
        assert!(sim.r.app.link.launch.is_none(), "a peer's start is ignored");
        sim.r.app.playing = true;
        sim.r.app.announce_link_stop();
        sim.r.app.send_link_start_align();
        assert_eq!(sim.r.fake.ticks().1, commits, "nothing announced");
        assert_eq!(sim.r.fake.play_commits(), 0);
        progress.cancel();
    });
}

#[test]
fn the_option_is_applied_at_start_up_when_saved_on_and_a_refused_toggle_by_a_later_poll() {
    in_temp_settings(|| {
        settings::save_link_enabled(true).unwrap();
        settings::save_link_start_stop_sync(true).unwrap();
        let mut sim = Sim::new(120.0, 256);
        sim.r.app.start_up_link(&sim.r.ctx);
        sim.run_secs(0.1);
        assert!(sim.r.fake.start_stop_sync(), "applied at start-up");

        let cell = sim.audio().link().cell().expect("a session");
        cell.hold_for_test(true);
        sim.r.app.set_link_start_stop_sync(false);
        sim.run_secs(0.1);
        assert!(sim.r.fake.start_stop_sync(), "the held claim refused it");
        assert!(!settings::load_link_start_stop_sync(), "but it is saved");
        cell.hold_for_test(false);
        sim.run_secs(0.1);
        assert!(!sim.r.fake.start_stop_sync(), "a later poll applied it");
    });
}

#[test]
fn ending_a_groovebox_play_by_stop_or_pause_announces_nothing_to_the_session() {
    in_temp_settings(|| {
        // A session that already plays when we join: we stay stopped, and must not stop it.
        let mut sim = Sim::new(120.0, 256);
        sim.r.fake.peer_joins(120.0);
        sim.r.fake.was_playing_when_we_joined();
        sim.r.app.set_link_start_stop_sync(true);
        sim.r.app.set_link_enabled(true, &sim.r.ctx);
        sim.run_secs(1.0);
        let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let app = &mut sim.r.app;
        let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
        let id = app.tracks[idx].id;
        app.tracks[idx].view.show_editor = true;
        for stop in [SlimphonicApp::stop_all, SlimphonicApp::toggle_playback] {
            sim.r.app.toggle_groovebox_play(id);
            sim.run_secs(0.1);
            assert!(sim.r.app.playing && sim.r.app.groovebox_play.is_some());
            let commits = sim.r.fake.play_commits();
            stop(&mut sim.r.app);
            sim.run_secs(0.1);
            assert!(sim.r.app.groovebox_play.is_none());
            assert!(sim.r.fake.is_playing(), "the peer plays on");
            assert_eq!(sim.r.fake.play_commits(), commits, "the play was local");
        }
    });
}
