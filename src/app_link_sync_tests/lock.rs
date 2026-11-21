//! The phase lock Link shares with Follow MIDI clock, on the fake backend and a `FakeLink`,
//! both on simulated clocks: the engine's blocks run at the frames' time and the session's
//! clock advances with them (plus a scripted drift).

use super::{in_temp_settings, rig, Rig};
use crate::midi_sync::phase_lock::wrap_phase;

mod launch;
mod start_stop;

const RATE: f64 = 48_000.0;

/// A rig whose callback, session and GUI share one simulated clock.
struct Sim {
    r: Rig,
    frames: usize,
    blocks: u64,
    link_us: i64,
    latency_ns: u64,
}

impl Sim {
    fn new(session_bpm: f64, frames: usize) -> Self {
        let mut r = rig(session_bpm);
        r.app.ui_time = 0.0;
        Self {
            r,
            frames,
            blocks: 0,
            link_us: 0,
            latency_ns: 0,
        }
    }

    fn ns_at(&self, blocks: u64) -> u64 {
        (blocks as f64 * self.frames as f64 / RATE * 1e9) as u64
    }

    /// One block, then the frame's passes, as the running app does them.
    fn step(&mut self) {
        let t = self.ns_at(self.blocks);
        crate::live_events::TEST_NOW_NS.set(Some(t));
        let want = (t / 1_000) as i64;
        self.r.fake.advance_us(want - self.link_us);
        self.link_us = want;
        assert!(self.r.driver.pump(self.frames));
        self.blocks += 1;
        crate::live_events::TEST_NOW_NS.set(Some(self.ns_at(self.blocks)));
        self.r.app.ui_time += self.frames as f64 / RATE;
        self.r.frame();
        let map = self.r.app.played_map();
        self.r.app.audio.as_ref().unwrap().publish_map(map);
    }

    fn run_secs(&mut self, secs: f64) {
        let steps = (secs * RATE / self.frames as f64).round() as u64;
        for _ in 0..steps {
            self.step();
        }
    }

    fn audio(&self) -> &crate::audio::AudioEngine {
        self.r.app.audio.as_ref().unwrap()
    }

    fn reanchors(&self) -> u32 {
        self.r.app.midi_sync.phase.reanchors
    }

    fn set_output_latency_ns(&mut self, ns: u64) {
        self.latency_ns = ns;
        self.r.driver.set_output_latency_ns(ns);
    }

    /// The session's beat minus the song beat of the latest block the engine rendered, both at
    /// the instant that block's first frame is heard: the fake session's own clock and the
    /// transport stamp, not the controller's error signal.
    fn link_minus_song_beats(&self) -> Option<f64> {
        let stamps = self.audio().transport_stamps();
        if !stamps.latest_playing {
            return None;
        }
        let heard_frames = stamps.latest_frame + self.audio().heard_lateness_frames();
        let heard_us = (heard_frames as f64 / RATE * 1e6) as i64 + (self.latency_ns / 1_000) as i64;
        Some(self.r.fake.beat_at_our_us(heard_us) - stamps.latest_song_beat)
    }

    /// Link's bar phase minus ours at the latest rendered block, in milliseconds of played time.
    fn bar_error_ms(&self) -> Option<f64> {
        let stamps = self.audio().transport_stamps();
        let quantum = self.r.app.time_sig().quarters_per_bar();
        let beats = wrap_phase(self.link_minus_song_beats()?, quantum);
        let map = self.r.app.played_map();
        let song = stamps.latest_song_beat;
        Some((map.seconds_at(song + beats) - map.seconds_at(song)) * 1e3)
    }

    /// Worst `bar_error_ms` (absolute) over `secs` more seconds.
    fn worst_bar_error_ms(&mut self, secs: f64) -> f64 {
        let steps = (secs * RATE / self.frames as f64).round() as u64;
        let mut worst = 0.0f64;
        for _ in 0..steps {
            self.step();
            if let Some(e) = self.bar_error_ms() {
                worst = worst.max(e.abs());
            }
        }
        worst
    }
}

impl Drop for Sim {
    fn drop(&mut self) {
        crate::live_events::TEST_NOW_NS.set(None);
    }
}

/// A session at `bpm` (our project plays 120), Link on, the song playing.
fn playing_in_session(bpm: f64, peer: bool, frames: usize) -> Sim {
    let mut sim = Sim::new(bpm, frames);
    if peer {
        sim.r.fake.peer_joins(bpm);
    }
    sim.r.app.set_link_enabled(true, &sim.r.ctx);
    sim.step();
    sim.r.app.begin_playing();
    sim
}

/// The playhead never jumps: every block moves it forward by about its own length.
fn assert_continuous(sim: &mut Sim, secs: f64) {
    let steps = (secs * RATE / sim.frames as f64).round() as u64;
    let mut last = f64::from(sim.audio().playhead_beats());
    for _ in 0..steps {
        sim.step();
        let now = f64::from(sim.audio().playhead_beats());
        let block_beats = sim.frames as f64 / RATE * sim.r.app.played_bpm() as f64 / 60.0;
        assert!(
            (now - last) >= -1e-6 && (now - last) < 3.0 * block_beats + 1e-3,
            "the playhead jumped from {last} to {now}"
        );
        last = now;
    }
}

#[test]
fn a_session_at_20_and_at_999_bpm_is_held_within_a_millisecond() {
    in_temp_settings(|| {
        for bpm in [20.0, 999.0] {
            let mut sim = playing_in_session(bpm, true, 256);
            sim.run_secs(10.0);
            let error = sim.bar_error_ms().expect("a reading");
            assert!(error.abs() < 1.0, "{bpm} BPM: {error} ms");
            assert!(sim.reanchors() <= 1, "{bpm} BPM: {}", sim.reanchors());
        }
    });
}

#[test]
fn enabling_and_disabling_link_alone_while_playing_moves_nothing() {
    in_temp_settings(|| {
        let mut sim = Sim::new(120.0, 256);
        sim.r.app.begin_playing();
        sim.run_secs(0.5);
        sim.r.app.set_link_enabled(true, &sim.r.ctx);
        assert_continuous(&mut sim, 2.0);
        sim.r.app.set_link_enabled(false, &sim.r.ctx);
        assert_continuous(&mut sim, 1.0);
        assert_eq!(sim.reanchors(), 0);
        assert_eq!(sim.r.app.tempo_row.follow_trim, 0.0);
    });
}

#[test]
fn a_peer_joining_while_we_play_re_anchors_nothing() {
    in_temp_settings(|| {
        let mut sim = playing_in_session(120.0, false, 256);
        sim.run_secs(2.0);
        sim.r.fake.peer_joins(100.0);
        assert_continuous(&mut sim, 4.0);
        assert_eq!(sim.reanchors(), 0);
        assert_eq!(sim.r.app.played_bpm(), 100.0);
    });
}

#[test]
fn the_lock_holds_the_session_within_a_quarter_millisecond_over_ten_minutes_of_drift() {
    in_temp_settings(|| {
        for ppm in [100.0, -80.0] {
            let mut sim = playing_in_session(120.0, false, 1_024);
            sim.r.fake.set_drift_ppm(ppm);
            sim.run_secs(120.0);
            let worst = sim.worst_bar_error_ms(480.0);
            // The shared law settles at about 0.2 ms for 100 ppm (its proportional term carries
            // the drift; the trim moves in steps of 20 ppm).
            assert!(worst < 0.25, "{ppm} ppm: worst {worst} ms");
            assert_eq!(sim.reanchors(), 0, "{ppm} ppm");
        }
    });
}

#[test]
fn a_changed_output_latency_is_back_under_a_millisecond_within_five_seconds() {
    in_temp_settings(|| {
        let mut sim = playing_in_session(120.0, false, 256);
        sim.run_secs(10.0);
        // The shared law's trim moves at most 5 ms per second and settles slowly: 1.5 ms are
        // left after 3 s, under 1 ms after 5.
        sim.set_output_latency_ns(6_000_000);
        sim.run_secs(5.0);
        let error = sim.bar_error_ms().expect("a reading");
        assert!(error.abs() < 1.0, "{error} ms");
    });
}

#[test]
fn an_unsnapped_loop_with_a_peer_is_never_re_anchored() {
    in_temp_settings(|| {
        let mut sim = Sim::new(120.0, 256);
        sim.r.app.begin_loop_range_edit();
        sim.r
            .app
            .apply_loop_range_edit(crate::loop_range::LoopRange::new(0.0, 2.37).unwrap());
        sim.r.app.end_loop_range_edit();
        let audio = sim.r.app.audio.as_ref().unwrap();
        sim.r.app.push_song_loop(audio);
        sim.r.fake.peer_joins(120.0);
        sim.r.app.set_link_enabled(true, &sim.r.ctx);
        sim.r.app.begin_playing();
        sim.run_secs(60.0);
        assert_eq!(sim.reanchors(), 0);
        assert!(sim.audio().playhead_beats() < 2.37);
    });
}

#[test]
fn joining_a_session_while_playing_re_anchors_once_and_lands_on_its_bars() {
    in_temp_settings(|| {
        let mut sim = Sim::new(120.0, 256);
        // Link's beat is 1.4 into a beat before we play, so our bars start off its own.
        sim.run_secs(0.7);
        sim.r.app.begin_playing();
        sim.run_secs(1.3);
        sim.r.fake.peer_joins(120.0);
        sim.r.app.set_link_enabled(true, &sim.r.ctx);
        sim.run_secs(4.0);
        assert_eq!(sim.reanchors(), 1);
        let error = sim.bar_error_ms().expect("a reading");
        assert!(error.abs() < 1.0, "{error} ms");
        let worst = sim.worst_bar_error_ms(2.0);
        assert!(worst < 1.0, "{worst} ms");
    });
}

#[test]
fn alone_a_start_and_a_seek_while_playing_each_post_one_align_and_link_follows_the_song() {
    in_temp_settings(|| {
        let mut sim = Sim::new(120.0, 256);
        sim.r.app.set_link_enabled(true, &sim.r.ctx);
        sim.run_secs(0.5);
        assert_eq!(sim.r.app.link.align_seq, 0, "stopped: nothing to align");
        sim.r.app.begin_playing();
        sim.run_secs(1.0);
        assert_eq!(sim.r.app.link.align_seq, 1);
        assert_eq!(sim.audio().link().reading().unwrap().align.seq, 1);
        sim.r.app.seek_transport(10.0);
        sim.run_secs(1.0);
        assert_eq!(sim.r.app.link.align_seq, 2);
        assert_eq!(sim.audio().link().reading().unwrap().align.seq, 2);
        // Link's beat at a heard instant is our song beat there, to the wire's rounding.
        let apart = sim.link_minus_song_beats().expect("playing");
        assert!(apart.abs() < 1e-3, "link is {apart} beats from the song");
        assert_eq!(sim.reanchors(), 0);
        // A seek with a peer keeps the session's bars: no align.
        sim.r.fake.peer_joins(120.0);
        sim.run_secs(0.5);
        sim.r.app.seek_transport(20.0);
        assert_eq!(sim.r.app.link.align_seq, 2);
    });
}

#[test]
fn an_align_asked_while_stopped_is_not_consumed_until_a_block_plays() {
    in_temp_settings(|| {
        let mut sim = Sim::new(120.0, 256);
        sim.r.app.set_link_enabled(true, &sim.r.ctx);
        sim.r.app.send_link_align();
        let commits = sim.r.fake.ticks().1;
        sim.run_secs(0.5);
        assert_eq!(sim.r.fake.ticks().1, commits, "nothing reached the session");
        assert_eq!(sim.audio().link().reading().unwrap().align.seq, 0);
        sim.r.app.begin_playing();
        sim.run_secs(0.5);
        let applied = sim.audio().link().reading().unwrap().align.seq;
        assert_eq!(applied, sim.r.app.link.align_seq);
    });
}

#[test]
fn an_export_releases_the_lock_and_posts_no_align() {
    in_temp_settings(|| {
        let mut sim = playing_in_session(120.0, false, 256);
        sim.run_secs(1.0);
        let seq = sim.r.app.link.align_seq;
        sim.r.app.tempo_row.follow_trim = 1e-3;
        let scratch = std::env::temp_dir().join(format!("slim_link_lock_{}", std::process::id()));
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
        assert_eq!(sim.r.app.tempo_row.follow_trim, 0.0);
        sim.r.app.send_link_align();
        sim.r.app.link_align_after_seek();
        assert_eq!(sim.r.app.link.align_seq, seq, "no align during an export");
        progress.cancel();
    });
}

#[test]
fn an_align_number_that_comes_with_a_newer_pair_replaces_the_refs() {
    in_temp_settings(|| {
        let mut sim = playing_in_session(120.0, false, 256);
        sim.run_secs(1.0);
        let mut reading = sim.audio().link().reading().expect("a stamp");
        reading.align.seq = sim.r.app.link.align_seq;
        reading.align.link_beat = 3.0;
        reading.align.beats_played = 1.0;
        sim.r.app.steer_link(&reading);
        reading.align.link_beat = 11.0;
        reading.align.beats_played = 2.0;
        sim.r.app.steer_link(&reading);
        let refs = sim.r.app.link.refs.expect("refs");
        assert_eq!((refs.link_beat, refs.played_beats), (11.0, 2.0));
    });
}

#[test]
fn joining_in_seven_eight_with_a_peer_two_beats_away_re_anchors_once_on_the_session_s_bars() {
    in_temp_settings(|| {
        let mut sim = Sim::new(120.0, 256);
        sim.r.app.time_sig_num = 7;
        sim.r.app.time_sig_den = 8;
        assert_eq!(sim.r.app.time_sig().quarters_per_bar(), 3.5);
        sim.r.fake.peer_joins(120.0);
        sim.r.app.set_link_enabled(true, &sim.r.ctx);
        // Link's beat is 1.5 when the song starts: its bars are two beats from ours.
        sim.run_secs(0.75);
        sim.r.app.begin_playing();
        sim.run_secs(6.0);
        assert_eq!(sim.reanchors(), 1);
        let error = sim.bar_error_ms().expect("playing");
        assert!(error.abs() < 1.0, "{error} ms");
    });
}
