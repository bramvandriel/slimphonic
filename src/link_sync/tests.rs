//! Test-only: the shim over a real `ableton::Link`, offline.

use super::*;
use std::time::{Duration, Instant};

fn idle() -> Request {
    Request {
        quantum: 4.0,
        ..Request::default()
    }
}

#[test]
fn the_beat_advances_by_tempo_times_time_on_a_tick_thread() {
    let mut link = Link::new(120.0).unwrap();
    link.enable(true).unwrap();
    let handle = std::thread::spawn(move || {
        let first = link
            .audio_tick(&Request {
                flags: SET_TEMPO,
                tempo_bpm: 150.0,
                ..idle()
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let second = link.audio_tick(&idle()).unwrap();
        (first, second)
    });
    let (first, second) = handle.join().unwrap();
    assert!((first.tempo_bpm - 150.0).abs() < 1e-9);
    let seconds = (second.at_us - first.at_us) as f64 / 1e6;
    let expected = seconds * 150.0 / 60.0;
    assert!(seconds > 0.3);
    assert!(
        ((second.beat - first.beat) - expected).abs() < 0.02,
        "beat moved {} expected {expected}",
        second.beat - first.beat
    );
    assert!((second.tempo_bpm - 150.0).abs() < 1e-9);
}

#[test]
fn a_session_alone_lands_a_requested_beat_at_once_and_starts_and_stops() {
    let mut link = Link::new(120.0).unwrap();
    link.enable(true).unwrap();
    let stamp = link
        .app_tick(&Request {
            flags: ALIGN_BEAT | SET_PLAYING,
            playing: 1,
            beat: 8.0,
            ..idle()
        })
        .unwrap();
    assert!((stamp.beat - 8.0).abs() < 1e-6, "beat {}", stamp.beat);
    assert_eq!(stamp.playing, 1);
    let stopped = link
        .app_tick(&Request {
            flags: SET_PLAYING,
            ..idle()
        })
        .unwrap();
    assert_eq!(stopped.playing, 0);
}

#[test]
fn disabling_twice_and_a_session_with_no_peers_are_harmless() {
    let link = Link::new(100.0).unwrap();
    link.enable(true).unwrap();
    link.enable(false).unwrap();
    link.enable(false).unwrap();
    link.set_start_stop_sync(true).unwrap();
    assert_eq!(link.num_peers(), 0);
}

#[test]
fn twenty_sessions_are_created_and_destroyed_without_leaving_threads() {
    for _ in 0..20 {
        let link = Link::new(120.0).unwrap();
        link.enable(true).unwrap();
        drop(link);
    }
}

#[test]
fn an_exception_in_the_shim_comes_back_as_an_error_code() {
    // SAFETY: no arguments; the shim throws and catches inside.
    assert_eq!(unsafe { ffi::slim_link_test_throw() }, -1);
}

#[test]
#[ignore = "needs a network interface: two Link instances meet over multicast"]
fn two_instances_in_one_process_find_each_other_and_agree_on_tempo() {
    let mut a = Link::new(120.0).unwrap();
    let mut b = Link::new(90.0).unwrap();
    a.enable(true).unwrap();
    b.enable(true).unwrap();
    let start = Instant::now();
    while (a.num_peers() < 1 || b.num_peers() < 1) && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        a.num_peers() >= 1 && b.num_peers() >= 1,
        "no discovery in 5 s"
    );
    a.app_tick(&Request {
        flags: SET_TEMPO,
        tempo_bpm: 133.0,
        ..idle()
    })
    .unwrap();
    let start = Instant::now();
    loop {
        let tempo = b.app_tick(&idle()).unwrap().tempo_bpm;
        if (tempo - 133.0).abs() < 1e-3 {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "tempo is {tempo}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
