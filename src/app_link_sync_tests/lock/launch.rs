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
fn press_play_at(sim: &mut Sim, start: f32) {
    sim.r.app.seek_transport(start);
    sim.step();
    sim.r.app.toggle_playback();
}

/// Steps until the song's first frame was rendered; the seconds the wait took.
fn wait_for_first_frame(sim: &mut Sim) -> f64 {
    let from = sim.blocks;
    while sim.audio().transport_stamps().play_starts == 0 {
        assert!(sim.blocks - from < 4_000, "the song never started");
        sim.step();
    }
    (sim.blocks - from) as f64 * sim.frames as f64 / RATE
}

/// The session's phase minus the start position at the instant the song's first frame is
/// heard, in output frames: the fake session's own clock, not the lock's error signal.
fn first_frame_error_frames(sim: &Sim, start: f32) -> f64 {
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
