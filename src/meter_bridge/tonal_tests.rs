//! Test-only: the Tonal balance accumulator, fed synthetic frames the way `drain` feeds it.

use super::tonal::{Resolution, Tonal, MAX_HOPS_PER_FEED};
use crate::effects::PairSlice;

const RATE: u32 = 48_000;
/// Enough for the long FFT's window and a few hops.
const FRAMES: usize = 40_000;

fn sine(hz: f32, amplitude: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| amplitude * (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin())
        .collect()
}

/// Both channels of each side carry the given signal.
fn pair(song: &[f32], reference: &[f32]) -> PairSlice {
    PairSlice {
        main_left: song.to_vec(),
        main_right: song.to_vec(),
        second_left: reference.to_vec(),
        second_right: reference.to_vec(),
        newest_stamp: 0,
    }
}

fn fed(song: &[f32], reference: &[f32]) -> Tonal {
    let mut tonal = Tonal::default();
    tonal.feed(&pair(song, reference), RATE);
    tonal
}

fn loudest(levels: &[f32]) -> usize {
    (0..levels.len())
        .max_by(|&a, &b| levels[a].total_cmp(&levels[b]))
        .unwrap()
}

#[test]
fn the_same_file_on_both_sides_gives_identical_curves_and_a_flat_difference() {
    let signal = sine(440.0, 0.3, FRAMES);
    let tonal = fed(&signal, &signal);
    for res in [Resolution::Coarse, Resolution::Fine] {
        let curves = tonal.curves(res).expect("analysed");
        assert_eq!(curves.song, curves.reference);
        assert!(curves.difference().iter().all(|d| *d == 0.0));
    }
}

#[test]
fn a_1_khz_tone_peaks_in_the_1_khz_band_at_both_resolutions() {
    let tone = sine(1000.0, 0.5, FRAMES);
    let tonal = fed(&tone, &tone);
    for res in [Resolution::Coarse, Resolution::Fine] {
        let song = tonal.curves(res).unwrap().song;
        assert_eq!(song.len(), res.bands());
        let band = loudest(&song);
        assert!(
            res.edge_hz(band) <= 1000.0 && 1000.0 <= res.edge_hz(band + 1),
            "{res:?}: band {band} spans {}..{} Hz",
            res.edge_hz(band),
            res.edge_hz(band + 1)
        );
        // Amplitude 0.5 is -6 dB of full scale; a band holds the tone whole.
        assert!((song[band] + 6.02).abs() < 1.0, "{res:?}: {}", song[band]);
    }
}

#[test]
fn the_curves_are_as_measured_with_no_level_matching() {
    let quiet = sine(1000.0, 0.25, FRAMES);
    let loud = sine(1000.0, 0.5, FRAMES);
    // The reference 6 dB louder reads 6 dB higher; the Difference is song minus reference.
    let tonal = fed(&quiet, &loud);
    let curves = tonal.curves(Resolution::Fine).unwrap();
    let band = loudest(&curves.song);
    assert!((curves.reference[band] - curves.song[band] - 6.02).abs() < 0.01);
    assert!((curves.difference()[band] + 6.02).abs() < 0.01);
    let swapped = fed(&loud, &quiet).curves(Resolution::Fine).unwrap();
    assert!((swapped.difference()[band] - 6.02).abs() < 0.01);
}

#[test]
fn reset_clears_the_averages() {
    let tone = sine(1000.0, 0.5, FRAMES);
    let mut tonal = fed(&tone, &tone);
    assert!(tonal.curves(Resolution::Coarse).is_some());
    tonal.reset();
    assert!(tonal.curves(Resolution::Coarse).is_none());
    // And a new rate starts over by itself.
    tonal.feed(&pair(&tone, &tone), RATE);
    assert!(tonal.curves(Resolution::Coarse).is_some());
    tonal.feed(&pair(&tone[..100], &tone[..100]), 44_100);
    assert!(tonal.curves(Resolution::Coarse).is_none());
}

#[test]
fn nothing_is_analysed_while_the_panel_is_not_shown() {
    let tone = sine(1000.0, 0.5, FRAMES);
    let mut tonal = Tonal::default();
    tonal.feed(&pair(&tone, &tone), 0);
    assert_eq!(tonal.hops_held(), 0);
}

#[test]
fn the_analysis_work_per_frame_is_bounded() {
    // Sixteen hops arrive in one call, as after a stalled GUI: only the newest few are analysed.
    let tone = sine(1000.0, 0.5, 16 * 8192);
    let tonal = fed(&tone, &tone);
    assert_eq!(tonal.hops_held(), MAX_HOPS_PER_FEED);
    // A steady frame (800 new frames at 60 fps) analyses at most one.
    let mut steady = fed(&tone[..8192], &tone[..8192]);
    let before = steady.hops_held();
    steady.feed(&pair(&tone[..800], &tone[..800]), RATE);
    assert!(steady.hops_held() <= before + 1);
}
