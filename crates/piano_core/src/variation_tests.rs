use crate::test_support::{partials, render, write_set, SampleSpec};
use crate::variation::{Strike, Variation, CENTS, LEVEL_DB, ONSET_MS};
use crate::{Caps, Engine, SoundSet};
use std::sync::Arc;

const RATE: u32 = 48_000;
const PRE_ROLL: usize = 480;
/// 82.41 Hz: the tone of root 40, so a key 40 reads it at ratio 1.
const HZ: f64 = 82.406_889_228_217_48;

/// One root, one file of a silent 10 ms pre-roll then a second of tone, no loop, stereo.
fn click_set() -> Arc<SoundSet> {
    let dir = test_tmp::TestDir::new("piano-variation");
    let tone = partials(RATE as usize, RATE, &[(HZ, 0.25, 0.0)]);
    let mut audio = vec![0.0; PRE_ROLL * 2];
    audio.extend(tone.iter().flat_map(|&s| [s, s]));
    let spec = || SampleSpec {
        file: "a.wav",
        audio: audio.clone(),
        loop_points: None,
    };
    write_set(dir.path(), RATE, 2, vec![vec![spec(), spec()]]);
    let path = dir.join("manifest.json");
    let mut m = crate::manifest::Manifest::read(&path).unwrap();
    m.pre_roll_frames = PRE_ROLL as u32;
    m.write(&path).unwrap();
    Arc::new(SoundSet::load(dir.path()).expect("the set loads"))
}

fn engine(set: &Arc<SoundSet>, variation: bool) -> Engine {
    let caps = Caps {
        polyphony: 8,
        unison: false,
        variation,
    };
    Engine::new(set.clone(), caps, f64::from(RATE))
}

/// The frequency of `x` from the interpolated rising zero crossings, in Hz.
fn frequency(x: &[f32]) -> f64 {
    let crossings: Vec<f64> = x
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[0] <= 0.0 && w[1] > 0.0)
        .map(|(i, w)| i as f64 + f64::from(-w[0]) / f64::from(w[1] - w[0]))
        .collect();
    (crossings.len() - 1) as f64 * f64::from(RATE) / (crossings[crossings.len() - 1] - crossings[0])
}

/// The first frame above the load's dither noise.
fn audible(x: &[f32]) -> usize {
    x.iter().position(|&s| s.abs() > 1e-3).unwrap()
}

fn db(a: f64, b: f64) -> f64 {
    20.0 * (a / b).log10()
}

#[test]
fn two_hundred_strikes_use_the_whole_range_of_all_three_draws_and_stay_inside_it() {
    let mut v = Variation::new(true);
    let strikes: Vec<Strike> = (0..200)
        .map(|_| v.next(60, RATE, PRE_ROLL as u32))
        .collect();
    let cents: Vec<f64> = strikes.iter().map(|s| 1200.0 * s.ratio.log2()).collect();
    let level: Vec<f64> = strikes
        .iter()
        .map(|s| 20.0 * f64::from(s.gain).log10())
        .collect();
    let late: Vec<f64> = strikes
        .iter()
        .map(|s| s.back / f64::from(RATE) * 1e3)
        .collect();
    let range = |x: &[f64]| {
        (
            x.iter().copied().fold(f64::MAX, f64::min),
            x.iter().copied().fold(f64::MIN, f64::max),
        )
    };
    let (lo, hi) = range(&cents);
    assert!(lo >= -CENTS - 1e-9 && hi <= CENTS + 1e-9 && lo < -0.9 * CENTS && hi > 0.9 * CENTS);
    let (lo, hi) = range(&level);
    assert!(
        lo >= -LEVEL_DB - 1e-5
            && hi <= LEVEL_DB + 1e-5
            && lo < -0.9 * LEVEL_DB
            && hi > 0.9 * LEVEL_DB
    );
    let (lo, hi) = range(&late);
    assert!(lo >= 0.0 && hi <= ONSET_MS + 1e-9 && lo < 0.1 * ONSET_MS && hi > 0.9 * ONSET_MS);
    // The mean of each is near zero (or the middle): no lean.
    assert!((cents.iter().sum::<f64>() / 200.0).abs() < 0.2);
    assert!((level.iter().sum::<f64>() / 200.0).abs() < 0.05);
}

#[test]
fn the_engine_plays_each_strike_at_its_draw_pitch_level_and_onset() {
    let set = click_set();
    let mut plain = engine(&set, false);
    plain.note_on(40, 100.0, 0);
    let (pl, _) = render(&mut plain, 40_000);
    let (f0, level0) = (
        frequency(&pl[PRE_ROLL..]),
        pl[2000..30_000]
            .iter()
            .map(|s| f64::from(s * s))
            .sum::<f64>()
            .sqrt(),
    );
    let first0 = audible(&pl);
    let mut e = engine(&set, true);
    let (mut cents, mut levels, mut onsets) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..200 {
        // The previous note has run out its file: each strike starts alone.
        e.note_on(40, 100.0, 0);
        let (l, _) = render(&mut e, 60_000);
        cents.push(1200.0 * (frequency(&l[PRE_ROLL..40_000]) / f0).log2());
        levels.push(db(
            l[2000..30_000]
                .iter()
                .map(|s| f64::from(s * s))
                .sum::<f64>()
                .sqrt(),
            level0,
        ));
        onsets.push(audible(&l) as f64 - first0 as f64);
    }
    let range = |x: &[f64]| {
        (
            x.iter().copied().fold(f64::MAX, f64::min),
            x.iter().copied().fold(f64::MIN, f64::max),
        )
    };
    let (lo, hi) = range(&cents);
    eprintln!("pitch {lo:.2}..{hi:.2} ct");
    assert!(lo > -1.6 && hi < 1.6 && lo < -1.0 && hi > 1.0, "{lo} {hi}");
    let (lo, hi) = range(&levels);
    eprintln!("level {lo:.2}..{hi:.2} dB");
    assert!(
        lo > -0.35 && hi < 0.35 && lo < -0.2 && hi > 0.2,
        "{lo} {hi}"
    );
    let (lo, hi) = range(&onsets);
    eprintln!("onset {lo}..{hi} frames");
    assert!(
        lo >= -1.0 && hi <= 49.0 && lo < 6.0 && hi > 42.0,
        "{lo} {hi}"
    );
}

#[test]
fn sixteen_repeats_of_one_key_at_one_velocity_differ() {
    let set = click_set();
    let render_repeats = |variation: bool| {
        let mut e = engine(&set, variation);
        (0..16)
            .map(|_| {
                e.note_on(40, 80.0, 0);
                render(&mut e, 60_000).0
            })
            .collect::<Vec<_>>()
    };
    let off = render_repeats(false);
    assert!(
        off.windows(2).all(|w| w[0] == w[1]),
        "without variation they are copies"
    );
    let on = render_repeats(true);
    for i in 0..16 {
        for j in 0..i {
            assert!(on[i] != on[j], "repeats {i} and {j} are identical");
        }
    }
}

#[test]
fn two_keys_draw_independently() {
    let mut v = Variation::new(true);
    let a: Vec<f64> = (0..200)
        .map(|_| v.next(60, RATE, 480).ratio.log2())
        .collect();
    let b: Vec<f64> = (0..200)
        .map(|_| v.next(61, RATE, 480).ratio.log2())
        .collect();
    assert!(a != b);
    let (ma, mb) = (a.iter().sum::<f64>() / 200.0, b.iter().sum::<f64>() / 200.0);
    let cov: f64 = a.iter().zip(&b).map(|(x, y)| (x - ma) * (y - mb)).sum();
    let var = |x: &[f64], m: f64| x.iter().map(|v| (v - m).powi(2)).sum::<f64>();
    let corr = cov / (var(&a, ma) * var(&b, mb)).sqrt();
    assert!(corr.abs() < 0.2, "correlation {corr}");
}

#[test]
fn the_same_notes_render_the_same_bits_twice_and_again_after_a_reset() {
    let set = click_set();
    let play = |e: &mut Engine| {
        let mut out = Vec::new();
        for i in 0..6usize {
            e.note_on(40 + (i % 3) as u8, 70.0 + 5.0 * i as f64, 100 * i);
            out.extend(render(e, 3_000).0);
        }
        out
    };
    let mut a = engine(&set, true);
    let mut b = engine(&set, true);
    let first = play(&mut a);
    assert!(first == play(&mut b), "two engines");
    a.reset();
    assert!(first == play(&mut a), "after reset");
    assert!(first != play(&mut a), "the counters moved on without it");
}

#[test]
fn the_level_law_holds_on_average_over_strikes_with_variation_on() {
    // A velocity's level is the mean over 60 strikes; adjacent velocities differ by at most the
    // law's 0.5 dB (the exact-level tests run with variation off and pin the law itself).
    let set = click_set();
    let mean_db = |velocity: f64, variation: bool| {
        let mut e = engine(&set, variation);
        let total: f64 = (0..60)
            .map(|_| {
                e.note_on(40, velocity, 0);
                let (l, _) = render(&mut e, 40_000);
                20.0 * l[2000..30_000]
                    .iter()
                    .map(|s| f64::from(s * s))
                    .sum::<f64>()
                    .sqrt()
                    .log10()
            })
            .sum();
        total / 60.0
    };
    let mut last: Option<f64> = None;
    for v in [60.0, 61.0, 62.0, 63.0, 64.0] {
        let on = mean_db(v, true);
        let off = mean_db(v, false);
        assert!((on - off).abs() < 0.1, "velocity {v}: {on} against {off}");
        if let Some(prev) = last {
            assert!((on - prev).abs() <= 0.5, "step {} at {v}", on - prev);
        }
        last = Some(on);
    }
}

#[test]
fn a_strike_never_reads_before_the_file_and_never_starts_more_than_a_millisecond_late() {
    let mut v = Variation::new(true);
    for key in 0..128u8 {
        for _ in 0..50 {
            let s = v.next(key, RATE, PRE_ROLL as u32);
            assert!(s.back >= 0.0 && s.back <= f64::from(RATE) * 1e-3 + 1e-9);
        }
    }
    // A pre-roll shorter than the draw clamps it.
    assert!(Variation::new(true).next(60, RATE, 10).back <= 10.0);
}
