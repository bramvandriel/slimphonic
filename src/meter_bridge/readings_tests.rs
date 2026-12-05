//! Test-only: the Stereo and the Loudness and dynamics accumulators, fed synthetic frames the
//! way `drain` feeds them, through `Readings`.

use super::*;
use crate::effects::{PairSlice, SpectrumTap, TapLayout};
use loudness::LoudnessMeter;

/// Low enough that a minute of audio is quick to measure, high enough for the 2 kHz split.
const RATE: u32 = 8_000;

fn sine(hz: f32, amplitude: f32, seconds: f32) -> Vec<f32> {
    (0..(seconds * RATE as f32) as usize)
        .map(|i| amplitude * (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin())
        .collect()
}

/// One tone in each of the three bands.
fn broadband(seconds: f32) -> Vec<f32> {
    let parts = [
        sine(60.0, 0.1, seconds),
        sine(500.0, 0.1, seconds),
        sine(3_000.0, 0.1, seconds),
    ];
    (0..parts[0].len())
        .map(|i| parts.iter().map(|p| p[i]).sum())
        .collect()
}

/// Feeds the song (`left`, `right`) and the reference one second at a time, as the GUI frames
/// of a steady drain would, with the panel shown (`viewed`) or not.
fn feed(readings: &mut Readings, song: (&[f32], &[f32]), reference: (&[f32], &[f32]), viewed: u32) {
    let len = song.0.len().max(reference.0.len());
    for start in (0..len).step_by(RATE as usize) {
        let part = |lane: &[f32]| {
            lane[start.min(lane.len())..(start + RATE as usize).min(lane.len())].to_vec()
        };
        readings.frames.main_left = part(song.0);
        readings.frames.main_right = part(song.1);
        readings.frames.second_left = part(reference.0);
        readings.frames.second_right = part(reference.1);
        readings.frames.newest_stamp += readings.frames.main_left.len() as u64;
        readings.fold(RATE, viewed, true);
    }
}

fn song_only(readings: &mut Readings, left: &[f32], right: &[f32]) {
    feed(readings, (left, right), (&[], &[]), RATE);
}

fn identical(readings: &mut Readings, signal: &[f32]) {
    feed(readings, (signal, signal), (signal, signal), RATE);
}

fn offline(left: &[f32], right: &[f32]) -> LoudnessMeter {
    let mut meter = LoudnessMeter::new(RATE, 2);
    let interleaved: Vec<f32> = left.iter().zip(right).flat_map(|(&l, &r)| [l, r]).collect();
    meter.push_interleaved(&interleaved);
    meter
}

/// Alternating five-second stretches at two levels, for a range that is not zero.
fn varying(seconds: usize) -> Vec<f32> {
    (0..seconds)
        .flat_map(|s| sine(1000.0, if (s / 5) % 2 == 0 { 0.1 } else { 0.4 }, 1.0))
        .collect()
}

fn near(a: Option<f32>, b: f64, within: f32) {
    let a = a.expect("a reading");
    assert!(
        (f64::from(a) - b).abs() < f64::from(within),
        "{a} against {b}"
    );
}

#[test]
fn a_mono_file_has_width_zero_and_correlation_plus_one() {
    let mut readings = Readings::default();
    let mono = broadband(4.0);
    identical(&mut readings, &mono);
    let [song, _] = readings.stereo.readings();
    assert!(
        song.width.iter().all(|w| w.is_some_and(|w| w < 1e-6)),
        "{song:?}"
    );
    assert!(
        song.correlation.is_some_and(|c| (c - 1.0).abs() < 1e-3),
        "{song:?}"
    );
}

#[test]
fn an_anti_phase_file_has_width_one_and_correlation_minus_one() {
    let mut readings = Readings::default();
    let left = broadband(4.0);
    let right: Vec<f32> = left.iter().map(|v| -v).collect();
    song_only(&mut readings, &left, &right);
    let [song, _] = readings.stereo.readings();
    assert!(
        song.width.iter().all(|w| w.is_some_and(|w| w > 1.0 - 1e-6)),
        "{song:?}"
    );
    assert!(
        song.correlation.is_some_and(|c| (c + 1.0).abs() < 1e-3),
        "{song:?}"
    );
}

#[test]
fn the_same_file_on_both_sides_gives_identical_readings() {
    let mut readings = Readings::default();
    identical(&mut readings, &varying(8));
    let [song, reference] = readings.stereo.readings();
    assert_eq!(song, reference);
    let loudness = readings.dynamics.readings();
    assert_eq!(loudness.song, loudness.reference);
    assert!(loudness.song.integrated.is_some());
}

#[test]
fn integrated_lufs_lra_and_true_peak_of_a_known_file_are_within_0_1_of_loudness_measure() {
    let mut readings = Readings::default();
    let file = varying(65);
    song_only(&mut readings, &file, &file);
    let song = readings.dynamics.readings().song;
    let reference = offline(&file, &file);
    near(song.integrated, reference.integrated_lufs(), 0.1);
    near(song.lra, reference.loudness_range().expect("a range"), 0.1);
    near(song.true_peak, reference.true_peak_dbtp(), 0.1);
    near(song.short_term, reference.short_term_lufs(), 0.1);
}

#[test]
fn plr_is_true_peak_minus_integrated() {
    let mut readings = Readings::default();
    let file = varying(12);
    song_only(&mut readings, &file, &file);
    let song = readings.dynamics.readings().song;
    near(
        song.plr,
        f64::from(song.true_peak.unwrap() - song.integrated.unwrap()),
        1e-4,
    );
    let reference = offline(&file, &file);
    near(
        song.plr,
        reference.true_peak_dbtp() - reference.integrated_lufs(),
        0.1,
    );
}

#[test]
fn psr_is_the_3_s_true_peak_minus_short_term() {
    let mut readings = Readings::default();
    // A loud second, then six quiet ones: the 3 s window no longer holds the burst.
    let mut file = sine(1000.0, 0.8, 1.0);
    file.extend(sine(1000.0, 0.1, 6.0));
    song_only(&mut readings, &file, &file);
    let song = readings.dynamics.readings().song;
    let short_term = offline(&file, &file).short_term_lufs();
    near(song.psr, -20.0 - short_term, 0.1);
    // The reading since Reset still holds the burst.
    near(song.true_peak, 20.0 * 0.8f64.log10(), 0.1);
}

#[test]
fn the_window_true_peak_is_what_a_standalone_detector_reads_per_channel() {
    let (left, right) = (sine(1000.0, 0.5, 3.0), sine(700.0, 0.3, 3.0));
    let mut readings = Readings::default();
    song_only(&mut readings, &left, &right);
    let expected_peak = loudness::TruePeak::new()
        .process(&left)
        .max(loudness::TruePeak::new().process(&right));
    let short_term = offline(&left, &right).short_term_lufs() as f32;
    let psr = readings.dynamics.readings().song.psr.unwrap();
    assert_eq!(psr, 20.0 * expected_peak.log10() - short_term);
}

#[test]
#[allow(non_snake_case)]
fn a_sine_below_120_hz_has_a_low_end_crest_of_3_dB() {
    let mut readings = Readings::default();
    let tone = sine(50.0, 0.5, 6.0);
    song_only(&mut readings, &tone, &tone);
    near(readings.dynamics.readings().song.low_crest, 3.01, 0.1);
}

#[test]
fn lra_shows_a_dash_until_60_s_are_counted() {
    let mut readings = Readings::default();
    let file = varying(60);
    song_only(
        &mut readings,
        &file[..59 * RATE as usize],
        &file[..59 * RATE as usize],
    );
    let early = readings.dynamics.readings().song;
    assert_eq!(early.lra, None);
    assert!(early.integrated.is_some());
    song_only(
        &mut readings,
        &file[59 * RATE as usize..],
        &file[59 * RATE as usize..],
    );
    assert!(readings.dynamics.readings().song.lra.is_some());
}

#[test]
fn reset_clears_both_sides() {
    let mut readings = Readings::default();
    identical(&mut readings, &varying(8));
    assert!(readings.dynamics.readings().reference.integrated.is_some());
    assert!(readings.stereo.readings()[1].correlation.is_some());
    readings.reset();
    assert_eq!(readings.dynamics.readings(), LoudnessReadings::default());
    assert_eq!(readings.stereo.readings(), <[StereoReadings; 2]>::default());
    assert!(readings.tonal.curves(Resolution::Coarse).is_none());
}

#[test]
fn a_stopped_transport_moves_the_live_readings_and_leaves_the_songs_alone() {
    let mut readings = Readings::default();
    let song = varying(4);
    song_only(&mut readings, &song, &song);
    let played = readings.dynamics.readings().song;
    let counted = readings.dynamics.counted();
    // Stopped: a louder second second of audio keeps arriving, the stamp advancing.
    let live = sine(1000.0, 0.5, 4.0);
    readings.frames.main_left = live.clone();
    readings.frames.main_right = live;
    // Three seconds more than it returns went missing while stopped: still no gap.
    readings.frames.newest_stamp += 3 * u64::from(RATE) + readings.frames.main_left.len() as u64;
    readings.fold(RATE, RATE, false);
    let stopped = readings.dynamics.readings();
    assert!(
        !stopped.incomplete,
        "a loss while stopped is none of the song's"
    );
    assert_eq!(readings.dynamics.counted(), counted);
    let song_side = stopped.song;
    assert_ne!(song_side.momentary, played.momentary);
    assert_ne!(song_side.short_term, played.short_term);
    assert!(readings.tonal.hops_held() > 0 && readings.stereo.readings()[0].correlation.is_some());
    for (now, before) in [
        (song_side.integrated, played.integrated),
        (song_side.lra, played.lra),
        (song_side.true_peak, played.true_peak),
    ] {
        assert_eq!(now, before, "the song's own readings");
    }
    // Playing again continues the song's count, still without a gap.
    song_only(&mut readings, &song, &song);
    assert!(readings.dynamics.counted() > counted);
    assert!(!readings.dynamics.readings().incomplete);
}

#[test]
fn a_gap_in_the_tap_shows_incomplete_until_reset() {
    let mut readings = Readings::default();
    let file = varying(2);
    song_only(&mut readings, &file, &file);
    // The next read finds 3 s newer than the cursor but returns one second of it.
    readings.frames.newest_stamp += 3 * u64::from(RATE);
    readings.frames.main_left = file[..RATE as usize].to_vec();
    readings.frames.main_right = file[..RATE as usize].to_vec();
    readings.fold(RATE, RATE, true);
    assert!(readings.dynamics.readings().incomplete);
    readings.reset();
    assert!(!readings.dynamics.readings().incomplete);
}

#[test]
fn loudness_is_counted_with_the_window_closed_and_the_spectrum_is_not() {
    let mut readings = Readings::default();
    let file = varying(4);
    feed(&mut readings, (&file, &file), (&file, &file), 0);
    assert_eq!(readings.dynamics.counted(), file.len() as u64);
    assert!(readings.dynamics.readings().song.momentary.is_some());
    assert_eq!(readings.stereo.readings(), <[StereoReadings; 2]>::default());
    assert_eq!(readings.tonal.hops_held(), 0);
}

#[test]
fn the_work_per_frame_is_bounded_and_allocates_nothing_after_warm_up() {
    let tap = SpectrumTap::new(TapLayout::StereoPair);
    let bridge = MeterBridge::new();
    let block = sine(1000.0, 0.3, 0.128);
    let stereo: Vec<f32> = block.iter().flat_map(|&v| [v, v]).collect();
    let push = || {
        tap.capture_pre(&stereo, 2);
        tap.capture_sidechain(Some(&stereo), block.len(), 2);
        tap.push_post(&stereo, 2);
    };
    // The panel is closed: the loudness is counted, no spectrum is analysed (that allocates).
    let drained = || {
        bridge.drain(&tap, RATE, true);
    };
    // 20 s: the long-lived buffers have reached their size.
    for _ in 0..160 {
        push();
        drained();
    }
    let mut counts = (0, 0);
    for _ in 0..40 {
        push();
        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        drained();
        let after = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        counts = (counts.0 + after.0 - before.0, counts.1 + after.1 - before.1);
    }
    assert_eq!(counts, (0, 0), "allocations and frees in the drain");
    // The stereo readings of a shown panel allocate nothing either, once their window exists.
    let mut shown = stereo::Stereo::default();
    let frames = PairSlice {
        main_left: block.clone(),
        main_right: block.clone(),
        second_left: block.clone(),
        second_right: block.clone(),
        newest_stamp: 0,
    };
    for _ in 0..40 {
        shown.feed(&frames, RATE);
    }
    let before = alloc_counter::thread_alloc_count();
    shown.feed(&frames, RATE);
    assert_eq!(alloc_counter::thread_alloc_count(), before);
    // After a stall of ten seconds the next drain reads at most the tap's history.
    for _ in 0..80 {
        push();
    }
    let counted = bridge.readings.lock_ignore_poison().dynamics.counted();
    bridge.drain(&tap, RATE, true);
    let read = bridge.readings.lock_ignore_poison().dynamics.counted() - counted;
    assert!(read <= 2 * u64::from(RATE), "{read} frames in one drain");
    assert!(bridge.loudness_readings().incomplete);
}
