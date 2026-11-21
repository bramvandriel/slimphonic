//! Test-only: the fake's semantics, the stub's message, and one scenario run against both the
//! fake and the real shim.

use super::*;

fn idle() -> Request {
    Request {
        quantum: 4.0,
        ..Request::default()
    }
}

fn script() -> Vec<Stamp> {
    let mut link = FakeLink::new(120.0);
    link.set_drift_ppm(37.0);
    let mut stamps = Vec::new();
    for step in 0..6 {
        link.advance_us(123_457);
        let request = match step {
            1 => Request {
                flags: SET_TEMPO | ALIGN_BEAT,
                tempo_bpm: 91.5,
                beat: 3.0,
                latency_us: 5_000,
                ..idle()
            },
            3 => Request {
                flags: SET_PLAYING,
                playing: 1,
                ..idle()
            },
            _ => idle(),
        };
        if step == 2 {
            link.peer_joins(100.0);
        }
        stamps.push(link.audio_tick(&request).unwrap());
    }
    stamps
}

#[test]
fn the_fake_gives_bit_identical_stamps_for_the_same_script() {
    let (a, b) = (script(), script());
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(&b) {
        assert_eq!(x, y);
        assert_eq!(x.beat.to_bits(), y.beat.to_bits());
    }
}

#[test]
fn with_a_peer_a_requested_beat_keeps_the_sessions_phase_and_lands_later() {
    let mut link = FakeLink::new(120.0);
    link.peer_joins(120.0);
    link.advance_us(1_300_000); // beat 2.6 of the shared timeline
    let before = link.app_tick(&idle()).unwrap();
    let after = link
        .app_tick(&Request {
            flags: ALIGN_BEAT,
            beat: 0.0,
            ..idle()
        })
        .unwrap();
    assert!((before.phase - 2.6).abs() < 1e-9);
    assert!((after.phase - before.phase).abs() < 1e-9, "{}", after.phase);
    // beat 0 itself arrives 1.4 beats = 0.7 s later
    link.advance_us(700_000);
    let landed = link.app_tick(&idle()).unwrap();
    assert!(landed.beat.abs() < 1e-9, "{}", landed.beat);
}

#[test]
fn alone_a_requested_beat_lands_at_once() {
    let mut link = FakeLink::new(120.0);
    link.advance_us(1_300_000);
    let stamp = link
        .app_tick(&Request {
            flags: ALIGN_BEAT,
            beat: 0.0,
            ..idle()
        })
        .unwrap();
    assert_eq!(stamp.beat, 0.0);
}

#[test]
fn a_peer_joining_changes_the_peer_count_and_the_tempo_and_a_peer_may_start_us() {
    let mut link = FakeLink::new(120.0);
    assert_eq!(link.num_peers(), 0);
    link.peer_joins(95.0);
    assert_eq!(link.num_peers(), 1);
    assert_eq!(link.app_tick(&idle()).unwrap().tempo_bpm, 95.0);
    link.peer_sets_tempo(101.0);
    assert_eq!(link.app_tick(&idle()).unwrap().tempo_bpm, 101.0);
    link.peer_sets_playing(true);
    assert_eq!(link.app_tick(&idle()).unwrap().playing, 0);
    link.set_start_stop_sync(true).unwrap();
    link.peer_sets_playing(true);
    assert_eq!(link.app_tick(&idle()).unwrap().playing, 1);
    link.peer_leaves();
    assert_eq!(link.num_peers(), 0);
}

#[test]
fn a_clock_100_ppm_fast_shows_as_the_expected_beat_difference_after_ten_seconds() {
    let mut link = FakeLink::new(120.0);
    let first = link.audio_tick(&idle()).unwrap();
    link.set_drift_ppm(100.0);
    link.advance_us(10_000_000);
    let second = link.audio_tick(&idle()).unwrap();
    let on_time = 10.0 * 120.0 / 60.0;
    let drift = (second.beat - first.beat) - on_time;
    assert!((drift - on_time * 1e-4).abs() < 1e-6, "drift {drift}");
}

#[test]
fn the_stub_reports_that_link_is_not_available_in_this_build() {
    assert_eq!(UNAVAILABLE, "Ableton Link is not available in this build");
}

/// The scenario both sessions run: align at beat 0, set a tempo, let ~200 ms pass, start, stop.
/// Returns (beat after align, tempo after set, beat advance minus tempo times the stamps' own
/// elapsed time, playing after start, playing after stop).
fn scenario<S: LinkSession>(link: &mut S, wait: impl Fn(&mut S)) -> (f64, f64, f64, u32, u32) {
    let aligned = link
        .app_tick(&Request {
            flags: ALIGN_BEAT,
            beat: 0.0,
            ..idle()
        })
        .unwrap();
    let set = link
        .app_tick(&Request {
            flags: SET_TEMPO,
            tempo_bpm: 150.0,
            ..idle()
        })
        .unwrap();
    wait(link);
    let later = link.app_tick(&idle()).unwrap();
    let seconds = (later.at_us - set.at_us) as f64 / 1e6;
    let advance = (later.beat - set.beat) - seconds * set.tempo_bpm / 60.0;
    let started = link
        .app_tick(&Request {
            flags: SET_PLAYING,
            playing: 1,
            ..idle()
        })
        .unwrap();
    let stopped = link
        .app_tick(&Request {
            flags: SET_PLAYING,
            ..idle()
        })
        .unwrap();
    (
        aligned.beat,
        set.tempo_bpm,
        advance,
        started.playing,
        stopped.playing,
    )
}

#[cfg(target_os = "linux")]
#[test]
fn the_fake_and_the_real_shim_agree_on_a_lone_session() {
    let mut fake = FakeLink::new(120.0);
    let f = scenario(&mut fake, |l| l.advance_us(200_000));
    // Link stays disabled: a lone session's timeline needs no network.
    let mut real = Link::new(120.0).unwrap();
    let r = scenario(&mut real, |_| {
        std::thread::sleep(std::time::Duration::from_millis(200))
    });
    eprintln!("fake {f:?}\nreal {r:?}");
    assert!((f.0 - r.0).abs() < 1e-3);
    assert!((f.1 - r.1).abs() < 1e-3);
    assert!(f.2.abs() < 1e-3 && r.2.abs() < 1e-3);
    assert_eq!((f.3, f.4), (r.3, r.4));
    assert_eq!((r.3, r.4), (1, 0));
}
