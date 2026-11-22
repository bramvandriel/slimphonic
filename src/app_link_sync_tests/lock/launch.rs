//! Play with peers: the quantized launch, its wait and cancel, and a seek while playing, on the
//! simulated clocks of `lock.rs`.

use super::{in_temp_settings, wrap_phase, Sim, RATE};

/// Link on, a peer in the session at 120 BPM, the session's beat well into a bar.
fn peer_sim(num: u32, den: u32) -> Sim {
    let mut sim = Sim::new(120.0, 256);
    sim.r.app.time_sig_num = num;
    sim.r.app.time_sig_den = den;
    sim.r.fake.peer_joins(120.0);
    sim.r.app.set_link_enabled(true, &sim.r.ctx);
    sim.run_secs(0.73);
    sim
}

fn quantum(sim: &Sim) -> f64 {
    sim.r.app.time_sig().quarters_per_bar()
}

/// Play from `start`, stopped: the playhead is moved, then Play pressed.
pub(super) fn press_play_at(sim: &mut Sim, start: f32) {
    sim.r.app.seek_transport(start);
    sim.step();
    sim.r.app.toggle_playback();
}

/// Steps until the song's first frame was rendered; the seconds the wait took.
pub(super) fn wait_for_first_frame(sim: &mut Sim) -> f64 {
    let from = sim.blocks;
    while sim.audio().transport_stamps().play_starts == 0 {
        assert!(sim.blocks - from < 4_000, "the song never started");
        sim.step();
    }
    (sim.blocks - from) as f64 * sim.frames as f64 / RATE
}

/// The session's phase minus the start position at the instant the song's first frame is
/// heard, in output frames: the fake session's own clock, not the lock's error signal.
pub(super) fn first_frame_error_frames(sim: &Sim, start: f32) -> f64 {
    let stamps = sim.audio().transport_stamps();
    let heard = stamps.play_start_frame + stamps.play_start_lateness;
    let heard_us = (heard as f64 / RATE * 1e6) as i64 + (sim.latency_ns / 1_000) as i64;
    let apart = sim.r.fake.beat_at_our_us(heard_us) - f64::from(start);
    let beats = wrap_phase(apart, quantum(sim));
    beats * 60.0 / f64::from(sim.r.app.played_bpm()) * RATE
}

fn launches_on_the_session_s_bar(num: u32, den: u32, start: f32) {
    let mut sim = peer_sim(num, den);
    press_play_at(&mut sim, start);
    assert!(sim.r.app.link.launch.is_some());
    wait_for_first_frame(&mut sim);
    let error = first_frame_error_frames(&sim, start);
    assert!(
        error.abs() <= 1.0,
        "{num}/{den} from {start}: {error} frames"
    );
    let worst = sim.worst_bar_error_ms(10.0);

    assert_eq!(sim.reanchors(), 0);
    assert!(worst < 1.0, "{num}/{den} from {start}: {worst} ms");
    assert!(sim.r.app.link.launch.is_none(), "the wait is over");
}

#[test]
fn play_with_a_peer_starts_the_song_on_the_session_s_bar_from_beat_0_and_from_beat_9_5() {
    in_temp_settings(|| {
        launches_on_the_session_s_bar(4, 4, 0.0);
        launches_on_the_session_s_bar(4, 4, 9.5);
    });
}

#[test]
fn the_launch_holds_the_session_s_bars_in_seven_eight_and_six_eight() {
    in_temp_settings(|| {
        launches_on_the_session_s_bar(7, 8, 0.0);
        launches_on_the_session_s_bar(7, 8, 9.5);
        launches_on_the_session_s_bar(6, 8, 0.0);
        launches_on_the_session_s_bar(6, 8, 9.5);
    });
}

#[test]
fn the_launch_waits_between_the_margin_and_a_bar_and_its_progress_rises_to_one() {
    in_temp_settings(|| {
        let mut sim = peer_sim(4, 4);
        press_play_at(&mut sim, 0.0);
        let mut progress = vec![sim.r.app.link.launch_progress(crate::live_events::now_ns())];
        let from = sim.blocks;
        while sim.audio().transport_stamps().play_starts == 0 {
            sim.step();
            progress.push(sim.r.app.link.launch_progress(crate::live_events::now_ns()));
        }
        let wait = (sim.blocks - from) as f64 * 256.0 / RATE;
        let bar = 4.0 * 60.0 / 120.0;
        // The margin is two periods and 20 ms; the beat may land one bar after it.
        assert!(wait >= 0.02, "waited {wait} s");
        assert!(wait <= bar + 0.1, "waited {wait} s");
        let seen: Vec<f32> = progress.into_iter().flatten().collect();
        assert_eq!(seen[0], 0.0);
        assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
        assert!(seen.iter().any(|p| (0.3..0.7).contains(p)), "{seen:?}");
        assert!(*seen.last().unwrap() > 0.95, "{seen:?}");
    });
}

#[test]
fn with_a_peer_play_does_not_count_in_and_alone_it_does() {
    in_temp_settings(|| {
        let mut sim = peer_sim(4, 4);
        sim.r.app.metronome_enabled = true;
        sim.r.app.count_in.on_play = true;
        sim.r.app.count_in.bars = 1;
        sim.r.app.toggle_playback();
        sim.step();
        assert!(!sim.audio().is_counting_in());
        assert!(sim.r.app.link.launch.is_some());

        let mut alone = Sim::new(120.0, 256);
        alone.r.app.metronome_enabled = true;
        alone.r.app.count_in.on_play = true;
        alone.r.app.count_in.bars = 1;
        alone.r.app.set_link_enabled(true, &alone.r.ctx);
        alone.step();
        alone.r.app.toggle_playback();
        alone.step();
        assert!(alone.audio().is_counting_in());
        assert!(alone.r.app.link.launch.is_none());
    });
}

fn cancelled_leaves_nothing_playing(cancel: impl Fn(&mut Sim), steps_before: usize) {
    let mut sim = peer_sim(4, 4);
    press_play_at(&mut sim, 5.0);
    for _ in 0..steps_before {
        sim.step();
    }
    cancel(&mut sim);
    sim.run_secs(6.0);
    assert!(!sim.r.app.playing);
    assert_eq!(
        sim.audio().transport_stamps().play_starts,
        0,
        "a frame played"
    );
    assert!(sim.r.app.link.launch.is_none());
    assert!(sim.r.app.link.refs.is_none());
    assert_eq!(sim.r.app.midi_sync.phase.reanchors, 0);
    // A later Play launches as ever.
    sim.r.app.toggle_playback();
    wait_for_first_frame(&mut sim);
    let error = first_frame_error_frames(&sim, sim.r.app.playhead_beats);
    assert!(error.abs() <= 1.0, "{error} frames");
}

#[test]
fn a_second_play_and_escape_cancel_the_wait_before_and_after_the_reading_came() {
    in_temp_settings(|| {
        // Before any block ran, and with the anchored start already handed to the engine.
        for steps in [0, 3] {
            cancelled_leaves_nothing_playing(|s| s.r.app.toggle_playback(), steps);
            cancelled_leaves_nothing_playing(|s| s.r.app.cancel_link_launch(), steps);
        }
    });
}

#[test]
fn alone_play_starts_at_once_with_one_align() {
    in_temp_settings(|| {
        let mut sim = Sim::new(120.0, 256);
        sim.r.app.set_link_enabled(true, &sim.r.ctx);
        sim.step();
        sim.r.app.toggle_playback();
        sim.step();
        assert!(sim.r.app.playing);
        assert_eq!(sim.audio().transport_stamps().play_starts, 1);
        assert!(sim.r.app.link.launch.is_none());
        sim.run_secs(1.0);
        assert_eq!(sim.r.app.link.align_seq, 1);
        assert_eq!(sim.audio().link().reading().unwrap().align.seq, 1);
    });
}

#[test]
fn a_seek_with_peers_while_playing_keeps_the_place_in_the_bar_and_posts_no_align() {
    in_temp_settings(|| {
        let mut sim = peer_sim(4, 4);
        press_play_at(&mut sim, 0.0);
        wait_for_first_frame(&mut sim);
        sim.run_secs(3.3);
        let seq = sim.r.app.link.align_seq;
        let before = f64::from(sim.audio().playhead_beats());
        sim.r.app.seek_transport(23.3);
        let landed = f64::from(sim.r.app.playhead_beats);
        assert!(
            (landed - (20.0 + before.rem_euclid(4.0))).abs() < 1e-4,
            "from {before} to {landed}"
        );
        assert_eq!(sim.r.app.link.align_seq, seq, "no align");
        let worst = sim.worst_bar_error_ms(10.0);
        assert!(worst < 1.0, "{worst} ms");
        assert_eq!(sim.reanchors(), 0);
        assert_eq!(sim.r.app.link.align_seq, seq);
    });
}

#[test]
fn an_export_running_posts_no_launch() {
    in_temp_settings(|| {
        let mut sim = peer_sim(4, 4);
        let scratch = std::env::temp_dir().join(format!("slim_link_launch_{}", std::process::id()));
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).ok();
            }
        }
        let _cleanup = Cleanup(scratch.clone());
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
        sim.r.frame();
        sim.r.app.toggle_playback();
        assert!(sim.r.app.link.launch.is_none());
        assert_eq!(sim.r.app.link.align_seq, 0);
        progress.cancel();
    });
}

/// One block of the simulated clocks with no GUI frame after it: the callback runs, the
/// window's frame is late.
fn step_without_frame(sim: &mut Sim) {
    let t = sim.ns_at(sim.blocks);
    crate::live_events::TEST_NOW_NS.set(Some(t));
    let want = (t / 1_000) as i64;
    sim.r.fake.advance_us(want - sim.link_us);
    sim.link_us = want;
    assert!(sim.r.driver.pump(sim.frames));
    sim.blocks += 1;
    crate::live_events::TEST_NOW_NS.set(Some(sim.ns_at(sim.blocks)));
    sim.r.app.ui_time += sim.frames as f64 / RATE;
    let map = sim.r.app.played_map();
    sim.audio().publish_map(map);
}

fn settles_on_the_session_s_bar(sim: &mut Sim, start: f32) {
    wait_for_first_frame(sim);
    let error = first_frame_error_frames(sim, start);
    assert!(error.abs() <= 2.0, "{error} frames");
    let worst = sim.worst_bar_error_ms(5.0);
    assert!(worst < 1.0, "{worst} ms");
    assert_eq!(sim.reanchors(), 0);
}

#[test]
fn a_launch_whose_answer_is_read_after_its_instant_waits_for_the_next_bar() {
    in_temp_settings(|| {
        let mut sim = peer_sim(4, 4);
        // The session's phase is 1.47 beats: a start at 1.6 is 40 ms away, less than the GUI gap.
        press_play_at(&mut sim, 1.6);
        for _ in 0..20 {
            step_without_frame(&mut sim);
        }
        settles_on_the_session_s_bar(&mut sim, 1.6);
    });
}

#[test]
fn a_seek_while_a_launch_waits_launches_again_from_the_new_position() {
    in_temp_settings(|| {
        // Before the answer came, and with the start already held in the engine.
        for steps in [0, 3] {
            let mut sim = peer_sim(4, 4);
            press_play_at(&mut sim, 0.0);
            for _ in 0..steps {
                sim.step();
            }
            sim.r.app.seek_transport(9.5);
            while sim.audio().transport_stamps().play_starts == 0 {
                assert!(sim.blocks < 4_000, "never started");
                sim.step();
            }
            assert_eq!(sim.audio().transport_stamps().play_start_song_beat, 9.5);
            let error = first_frame_error_frames(&sim, 9.5);
            assert!(error.abs() <= 2.0, "{steps} steps: {error} frames");
            assert!(sim.worst_bar_error_ms(5.0) < 1.0);
            assert_eq!(sim.reanchors(), 0);
        }
    });
}

#[test]
fn another_start_during_the_wait_cancels_the_launch_and_aligns_as_a_plain_start() {
    in_temp_settings(|| {
        let mut sim = peer_sim(4, 4);
        press_play_at(&mut sim, 0.0);
        sim.step();
        sim.step();
        let seq = sim.r.app.link.align_seq;
        sim.r.app.begin_playing();
        assert!(sim.r.app.link.launch.is_none());
        assert_eq!(sim.r.app.link.align_seq, seq + 1, "an align was posted");
        sim.run_secs(0.2);
        assert_eq!(
            sim.audio().transport_stamps().play_starts,
            1,
            "no hold remains"
        );
    });
}

#[test]
fn a_tempo_change_during_the_wait_still_lands_on_the_bar() {
    in_temp_settings(|| {
        let mut sim = peer_sim(4, 4);
        press_play_at(&mut sim, 4.0);
        for _ in 0..4 {
            sim.step();
        }
        assert!(sim.r.app.link.launch.is_some());
        sim.r.fake.peer_sets_tempo(140.0);
        settles_on_the_session_s_bar(&mut sim, 4.0);
    });
}

#[test]
fn the_launch_is_over_when_the_engine_reports_the_start_not_when_the_clock_says_so() {
    in_temp_settings(|| {
        let mut sim = peer_sim(4, 4);
        sim.set_output_latency_ns(50_000_000);
        sim.run_secs(0.1);
        press_play_at(&mut sim, 0.0);
        wait_for_first_frame(&mut sim);
        assert!(sim.r.app.link.launch.is_none());
    });
}

#[test]
fn the_play_button_gets_a_progress_only_while_a_launch_waits() {
    in_temp_settings(|| {
        let mut sim = peer_sim(4, 4);
        assert_eq!(sim.r.app.link_launch_progress(), None);
        press_play_at(&mut sim, 0.0);
        let waiting = sim.r.app.link_launch_progress();
        assert!(
            waiting.is_some_and(|p| (0.0..=1.0).contains(&p)),
            "{waiting:?}"
        );
        wait_for_first_frame(&mut sim);
        sim.step();
        assert_eq!(sim.r.app.link_launch_progress(), None);
    });
}

/// A peer sim with `latency_ms` of output latency, Play pressed at `start`, stopped at the frame
/// that posted the launch instant.
fn launch_posted(start: f32, latency_ms: u64) -> Sim {
    let mut sim = peer_sim(4, 4);
    sim.set_output_latency_ns(latency_ms * 1_000_000);
    sim.run_secs(0.1);
    press_play_at(&mut sim, start);
    for _ in 0..50 {
        if sim.r.app.link.launch.is_some_and(|l| l.at_ns.is_some()) {
            return sim;
        }
        sim.step();
    }
    panic!("the launch was never posted");
}

/// Steps without a GUI frame until the waiting launch's instant is `lo..hi` ahead of now.
fn step_until_instant_is_ahead_by(sim: &mut Sim, lo_ms: i64, hi_ms: i64) {
    for _ in 0..2_000 {
        let at = sim.r.app.link.launch.and_then(|l| l.at_ns).unwrap();
        let ahead = (at as i64 - crate::live_events::now_ns() as i64) / 1_000_000;
        if (lo_ms..hi_ms).contains(&ahead) {
            return;
        }
        step_without_frame(sim);
    }
    panic!("the instant never came that close");
}

#[test]
fn the_safe_lead_is_the_reported_latency_and_periods_over_a_50_ms_floor() {
    in_temp_settings(|| {
        let sim = launch_posted(0.0, 80);
        assert!(sim.audio().anchor_safe_lead_ns() >= 80_000_000);
        let sim = launch_posted(0.0, 10);
        assert!(sim.audio().anchor_safe_lead_ns() < 50_000_000);
    });
}

#[test]
fn a_tempo_change_while_the_instant_is_inside_the_output_latency_reposts_nothing() {
    in_temp_settings(|| {
        let mut sim = launch_posted(0.0, 80);
        // The engine starts the song once a block is heard past the instant, at 80 ms and a
        // block before it: a repost from here on could land after it started.
        step_until_instant_is_ahead_by(&mut sim, 86, 91);
        let before = sim.r.app.link.launch.and_then(|l| l.at_ns);
        sim.r.fake.peer_sets_tempo(121.0);
        step_without_frame(&mut sim);
        sim.r.frame();
        assert_eq!(sim.audio().transport_stamps().play_starts, 0, "not started");
        assert_eq!(sim.r.app.link.launch.and_then(|l| l.at_ns), before);
    });
}
