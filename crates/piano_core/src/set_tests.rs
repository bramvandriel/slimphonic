use crate::manifest::{LoopPoints, Manifest, SetKind};
use crate::set::{cross_fade_loop, fade_frames, level_loop, LoadError, LoopTreatment, SoundSet};
use crate::test_support::{noise, tone, worst_window_db, wrap_level_db, write_set, SampleSpec};
use resampling::PlaybackSource;
use std::sync::Arc;
use test_tmp::TestDir;

fn plain(file: &'static str, audio: Vec<f32>) -> SampleSpec {
    SampleSpec {
        file,
        audio,
        loop_points: None,
    }
}

#[test]
fn a_decoded_set_equals_its_source_within_i16_rounding_plus_dither() {
    let dir = TestDir::new("piano_set_equal");
    let audio = tone(4800, 2, 48_000, 440.0, 0.5);
    write_set(
        dir.path(),
        48_000,
        2,
        vec![vec![plain("a.wav", audio.clone())]],
    );
    let set = SoundSet::load(dir.path()).unwrap();
    let got = &set.roots[0].samples[0];
    assert_eq!(got.audio.samples.len(), audio.len());
    // Rounding is half an LSB and TPDF dither up to one, so two LSB bound the difference.
    let worst = got
        .audio
        .samples
        .iter()
        .zip(&audio)
        .map(|(&q, &x)| (f32::from(q) - x * 32768.0).abs())
        .fold(0.0f32, f32::max);
    assert!(worst <= 2.0, "worst difference {worst} LSB");
    assert!(worst > 0.5, "dither seems absent: {worst} LSB");
    assert_eq!(got.gain, 1.5);
}

#[test]
fn two_loads_of_one_set_are_bit_identical() {
    let dir = TestDir::new("piano_set_twice");
    let roots = (0..6)
        .map(|r| {
            let name: &'static str = Box::leak(format!("n{r}.wav").into_boxed_str());
            vec![plain(
                name,
                tone(3000 + 100 * r, 1, 32_000, 200.0 + 50.0 * r as f32, 0.4),
            )]
        })
        .collect();
    write_set(dir.path(), 32_000, 1, roots);
    let a = SoundSet::load(dir.path()).unwrap();
    let b = SoundSet::load(dir.path()).unwrap();
    for (ra, rb) in a.roots.iter().zip(&b.roots) {
        assert_eq!(ra.samples[0].audio.samples, rb.samples[0].audio.samples);
    }
}

#[test]
fn a_failing_file_names_itself() {
    let dir = TestDir::new("piano_set_fail");
    write_set(
        dir.path(),
        48_000,
        1,
        vec![
            vec![plain("good.wav", tone(2000, 1, 48_000, 300.0, 0.3))],
            vec![plain("broken.wav", tone(2000, 1, 48_000, 400.0, 0.3))],
        ],
    );
    std::fs::write(dir.join("broken.wav"), b"RIFF not really a wave").unwrap();
    let err = SoundSet::load(dir.path()).unwrap_err();
    assert!(matches!(&err, LoadError::File { file, .. } if file.contains("broken.wav")));
    assert!(err.to_string().contains("broken.wav"), "{err}");

    std::fs::remove_file(dir.join("broken.wav")).unwrap();
    let err = SoundSet::load(dir.path()).unwrap_err();
    assert!(err.to_string().contains("broken.wav"), "{err}");
}

#[test]
fn a_file_that_disagrees_with_the_manifest_is_refused_by_name() {
    let dir = TestDir::new("piano_set_disagree");
    write_set(
        dir.path(),
        48_000,
        1,
        vec![vec![plain("a.wav", tone(2000, 1, 48_000, 300.0, 0.3))]],
    );
    // Right name, other frame count, other rate.
    wav_writer::write_wav_f32(
        &dir.join("a.wav"),
        1,
        48_000,
        &tone(1999, 1, 48_000, 300.0, 0.3),
    )
    .unwrap();
    let err = SoundSet::load(dir.path()).unwrap_err().to_string();
    assert!(
        err.contains("a.wav") && err.contains("1999 frames"),
        "{err}"
    );
    wav_writer::write_wav_f32(
        &dir.join("a.wav"),
        1,
        44_100,
        &tone(2000, 1, 44_100, 300.0, 0.3),
    )
    .unwrap();
    let err = SoundSet::load(dir.path()).unwrap_err().to_string();
    assert!(err.contains("a.wav") && err.contains("44100 Hz"), "{err}");
}

#[test]
fn a_missing_manifest_is_a_manifest_error() {
    let dir = TestDir::new("piano_set_nomanifest");
    let err = SoundSet::load(dir.path()).unwrap_err();
    assert!(matches!(&err, LoadError::Manifest(t) if t.contains("manifest.json")));
}

#[test]
fn a_file_shared_by_two_layers_is_decoded_once_and_both_read_the_same_samples() {
    let dir = TestDir::new("piano_set_shared");
    let shared = tone(3000, 1, 32_000, 500.0, 0.4);
    write_set(
        dir.path(),
        32_000,
        1,
        vec![vec![
            plain("one.wav", tone(3000, 1, 32_000, 250.0, 0.4)),
            plain("shared.wav", shared.clone()),
            plain("shared.wav", shared),
        ]],
    );
    let set = SoundSet::load(dir.path()).unwrap();
    let s = &set.roots[0].samples;
    assert!(Arc::ptr_eq(&s[1].audio, &s[2].audio));
    assert!(!Arc::ptr_eq(&s[0].audio, &s[1].audio));
    assert_eq!(set.files_decoded, 2);
    assert_eq!(set.bytes, 2 * 3000 * 2);
    assert_eq!(
        s[1].source(0).read(1234, None),
        s[2].source(0).read(1234, None)
    );
}

#[test]
fn a_file_shared_with_different_loops_is_refused() {
    let dir = TestDir::new("piano_set_sharedloops");
    let audio = tone(3000, 1, 32_000, 500.0, 0.4);
    let looped = |start| SampleSpec {
        file: "s.wav",
        audio: audio.clone(),
        loop_points: Some(LoopPoints {
            start,
            end: 3000,
            seam_mismatch: 0.5,
        }),
    };
    write_set(
        dir.path(),
        32_000,
        1,
        vec![vec![looped(1000), looped(1200)]],
    );
    let err = SoundSet::load(dir.path()).unwrap_err().to_string();
    assert!(err.contains("s.wav") && err.contains("different"), "{err}");
}

#[test]
fn a_mono_32k_set_and_a_stereo_48k_set_both_load() {
    let mono = TestDir::new("piano_set_mono");
    write_set(
        mono.path(),
        32_000,
        1,
        vec![vec![plain("a.wav", tone(1000, 1, 32_000, 300.0, 0.3))]],
    );
    let set = SoundSet::load(mono.path()).unwrap();
    assert_eq!((set.sample_rate, set.channels), (32_000, 1));
    assert_eq!(set.roots[0].samples[0].audio.samples.len(), 1000);

    let stereo = TestDir::new("piano_set_stereo");
    write_set(
        stereo.path(),
        48_000,
        2,
        vec![vec![plain("a.wav", tone(1000, 2, 48_000, 300.0, 0.3))]],
    );
    let set = SoundSet::load(stereo.path()).unwrap();
    assert_eq!((set.sample_rate, set.channels), (48_000, 2));
    let a = &set.roots[0].samples[0];
    assert_eq!(a.audio.samples.len(), 2000);
    // The two channels carry different phases: the source picks its own.
    assert_ne!(a.source(0).read(7, None), a.source(1).read(7, None));
}

/// A signal with no period of its own, so a loop cut anywhere joins with a step.
fn aperiodic(frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| {
            let t = i as f32 / 48_000.0;
            0.3 * (t * 2.0 * std::f32::consts::PI * 311.0).sin()
                + 0.2 * (t * 2.0 * std::f32::consts::PI * 1013.7).sin()
        })
        .collect()
}

#[test]
fn the_loop_wraps_seamlessly() {
    let dir = TestDir::new("piano_set_seam");
    let audio = aperiodic(24_000);
    let (start, end) = (4_000u64, 20_000u64);
    let loop_points = LoopPoints {
        start,
        end,
        seam_mismatch: 0.9,
    };
    let step = |a: &dyn Fn(usize) -> f32| {
        (1..24_000)
            .map(|i| (a(i) - a(i - 1)).abs())
            .fold(0.0f32, f32::max)
    };
    let largest_step = step(&|i| audio[i]);
    let raw_jump = (audio[end as usize - 1] - audio[start as usize]).abs();
    assert!(
        raw_jump > largest_step,
        "the fixture must have a seam to hide"
    );

    write_set(
        dir.path(),
        48_000,
        1,
        vec![vec![SampleSpec {
            file: "a.wav",
            audio,
            loop_points: Some(loop_points),
        }]],
    );
    let set = SoundSet::load(dir.path()).unwrap();
    let source = set.roots[0].samples[0].source(0);
    let jump = (source.read(end as i64, None) - source.read(end as i64 - 1, None)).abs();
    // Dither adds up to an LSB on each side.
    assert!(
        jump <= largest_step + 3.0 / 32768.0,
        "wrap jump {jump} vs step {largest_step}"
    );
    // And it is the wrap itself that was repaired: the same tone, still a loop one period on.
    assert_eq!(
        source.read(end as i64 + 5, None),
        source.read(start as i64 + 5, None)
    );
}

#[test]
fn the_fade_is_longer_for_a_worse_seam_never_over_half_the_loop_nor_before_the_start() {
    let l = |start, end, m| LoopPoints {
        start,
        end,
        seam_mismatch: m,
    };
    let rate = 48_000;
    assert_eq!(
        fade_frames(&l(5000, 15_000, 0.0), rate),
        240,
        "a short fixed fade"
    );
    assert!(fade_frames(&l(5000, 15_000, 0.8), rate) > fade_frames(&l(5000, 15_000, 0.4), rate));
    assert_eq!(
        fade_frames(&l(9000, 19_000, 1.5), rate),
        5000,
        "half the loop at most"
    );
    assert_eq!(
        fade_frames(&l(100, 10_100, 1.4), rate),
        100,
        "not before the start"
    );
    assert_eq!(
        fade_frames(&l(0, 10_000, 1.4), rate),
        0,
        "nothing before a loop at zero"
    );
}

#[test]
fn the_cross_fade_is_equal_power_for_the_seams_correlation_and_ends_on_the_frame_before_the_start()
{
    let mut data: Vec<f32> = (0..200).map(|i| (i as f32 * 0.37).sin()).collect();
    let before = data.clone();
    let l = LoopPoints {
        start: 100,
        end: 200,
        seam_mismatch: 1.0,
    };
    cross_fade_loop(&mut data, 1, &l, 40);
    assert_eq!(data[..160], before[..160]);
    assert!((data[199] - before[99]).abs() < 1e-6);
    // Each faded frame is the cosine/sine weighting of the two frames it blends, normalised for
    // the correlation 1 - 1.0^2 / 2 = 0.5.
    for k in 0..40 {
        let angle = (k + 1) as f32 / 40.0 * std::f32::consts::FRAC_PI_2;
        let norm = 1.0 / (1.0 + 0.5 * (2.0 * angle).sin()).sqrt();
        let want = (before[160 + k] * angle.cos() + before[60 + k] * angle.sin()) * norm;
        assert!((data[160 + k] - want).abs() < 1e-6, "frame {k}");
    }
}

#[test]
fn a_loose_seam_keeps_the_level_around_the_wrap_within_a_decibel_after_the_cross_fade() {
    let dir = TestDir::new("piano_set_loose");
    // Two unrelated noise bursts: the loop's end and the audio before its start share nothing.
    let mut audio = noise(14_400, 7, 0.3);
    audio.extend(noise(43_200, 99, 0.3));
    let loop_points = LoopPoints {
        start: 14_400,
        end: 57_600,
        seam_mismatch: 1.4,
    };
    write_set(
        dir.path(),
        48_000,
        1,
        vec![vec![SampleSpec {
            file: "n.wav",
            audio,
            loop_points: Some(loop_points),
        }]],
    );
    let set = SoundSet::load(dir.path()).unwrap();
    let sample = &set.roots[0].samples[0];
    let fade = fade_frames(&loop_points, 48_000);
    let at_wrap = wrap_level_db(sample, 48_000).unwrap();
    let worst = worst_window_db(sample, 48_000, fade).unwrap();
    assert!(
        at_wrap.abs() < 1.0,
        "20 ms around the wrap is {at_wrap:.2} dB off the mean"
    );
    assert!(
        worst.abs() < 1.0,
        "the worst 20 ms in the fade is {worst:.2} dB off the mean"
    );
}

#[test]
fn a_near_perfect_seam_does_not_swell_where_the_cross_fade_blends_two_equal_signals() {
    let dir = TestDir::new("piano_set_tight");
    // 480 Hz at 48 kHz repeats every 100 frames: the loop's end and the audio before its start
    // are the same signal, the case where plain equal-power gains swell by 3 dB.
    let audio = tone(32_000, 1, 48_000, 480.0, 0.4);
    let loop_points = LoopPoints {
        start: 4_800,
        end: 28_800,
        seam_mismatch: 0.5,
    };
    write_set(
        dir.path(),
        48_000,
        1,
        vec![vec![SampleSpec {
            file: "t.wav",
            audio,
            loop_points: Some(loop_points),
        }]],
    );
    let set = SoundSet::load(dir.path()).unwrap();
    let fade = fade_frames(&loop_points, 48_000);
    let worst = worst_window_db(&set.roots[0].samples[0], 48_000, fade).unwrap();
    assert!(worst.abs() < 0.3, "{worst:.2} dB off the loop's mean");
}

/// A stereo loop of `secs` whose level swings by `ripple_db` peak to peak once per lap and
/// slopes by `slope_db` across it, from tones of whole cycles per lap (so the carrier meets
/// itself at the wrap and only the level can step there).
fn rippled_loop(rate: u32, secs: f32, ripple_db: f32, slope_db: f32) -> Vec<f32> {
    let frames = (rate as f32 * secs) as usize;
    let tau = std::f32::consts::TAU;
    (0..frames)
        .flat_map(|i| {
            let x = i as f32 / frames as f32;
            let db = 0.5 * ripple_db * (tau * x).sin() - slope_db * (x - 0.5);
            let level = 10f32.powf(db / 20.0);
            let cycles = |c: f32| level * (tau * c * x).cos();
            [0.3 * cycles(440.0 * secs), 0.2 * cycles(331.0 * secs)]
        })
        .collect()
}

/// Peak to peak, in dB, of the loop's 25 ms level over one lap (both channels together, or
/// `channel` alone), leaving out `edge_secs` at each end.
fn ripple_db(x: &[f32], rate: u32, edge_secs: f32, channel: Option<usize>) -> f64 {
    let w = rate as usize / 40;
    let edge = (edge_secs * rate as f32) as usize;
    let power: Vec<f64> = x
        .chunks(2)
        .map(|f| match channel {
            Some(c) => f64::from(f[c]).powi(2),
            None => f.iter().map(|&s| f64::from(s).powi(2)).sum(),
        })
        .collect();
    let levels: Vec<f64> = power[edge..power.len() - edge]
        .chunks(w)
        .filter(|c| c.len() == w)
        .map(|c| 10.0 * (c.iter().sum::<f64>() / w as f64).log10())
        .collect();
    levels.iter().copied().fold(f64::MIN, f64::max)
        - levels.iter().copied().fold(f64::MAX, f64::min)
}

/// The lap's ripple leaving out 100 ms at each end: the raw lap steps there, and the
/// cross-fade repairs that seam.
fn lap_ripple_db(x: &[f32], rate: u32) -> f64 {
    ripple_db(x, rate, 0.1, None)
}

fn whole_loop(frames: usize) -> LoopPoints {
    LoopPoints {
        start: 0,
        end: frames as u64,
        seam_mismatch: 0.1,
    }
}

#[test]
fn a_loops_own_level_ripple_and_slope_are_flattened_to_under_a_decibel() {
    let rate = 48_000;
    let mut x = rippled_loop(rate, 0.8, 6.0, 3.0);
    let before = lap_ripple_db(&x, rate);
    assert!(before > 6.0, "the fixture ripples {before} dB");
    let frames = x.len() / 2;
    level_loop(
        &mut x,
        2,
        &whole_loop(frames),
        rate,
        &LoopTreatment::COMMITTED,
    );
    let after = lap_ripple_db(&x, rate);
    assert!(after < 1.0, "{after} dB left of {before}");
}

#[test]
fn a_levelled_loop_keeps_its_level_at_the_start_and_its_stereo_image_and_its_gain_meets_at_the_wrap(
) {
    let rate = 48_000;
    let original = rippled_loop(rate, 0.8, 6.0, 3.0);
    let mut x = original.clone();
    let frames = x.len() / 2;
    level_loop(
        &mut x,
        2,
        &whole_loop(frames),
        rate,
        &LoopTreatment::COMMITTED,
    );
    // The first frame is unchanged and the two channels keep their ratio everywhere.
    assert_eq!(x[0], original[0]);
    assert_eq!(x[1], original[1]);
    for i in [1000usize, 20_000, 38_000] {
        let (a, b) = (
            x[2 * i] / original[2 * i],
            x[2 * i + 1] / original[2 * i + 1],
        );
        assert!((a / b - 1.0).abs() < 1e-3, "frame {i}: gains {a} and {b}");
    }
    // The raw loop steps 3 dB where the lap ends and begins; the gain at the last frame meets
    // the gain of the first (1), because the level estimate wraps round.
    let last = frames - 1;
    let gain = x[2 * last] / original[2 * last];
    assert!((gain - 1.0).abs() < 0.01, "gain {gain} at the last frame");
}

#[test]
fn a_levelled_loop_in_a_loaded_set_has_no_larger_step_at_the_wrap_than_inside_the_loop() {
    // A long note whose level beats over 1.6 s and slopes, the loop cut from its middle.
    let rate = 48_000u32;
    let tau = std::f32::consts::TAU;
    let frames = (1.1 * rate as f32) as usize;
    let audio: Vec<f32> = (0..frames)
        .flat_map(|i| {
            let t = i as f32 / rate as f32;
            let db = 3.0 * (tau * t / 1.6).sin() - 2.0 * t;
            let level = 0.3 * 10f32.powf(db / 20.0);
            [
                level * (tau * 440.0 * t).cos(),
                level * (tau * 331.0 * t).cos(),
            ]
        })
        .collect();
    let (start, end) = (14_400u64, frames as u64);
    let dir = TestDir::new("piano_set_levelled_wrap");
    write_set(
        dir.path(),
        rate,
        2,
        vec![vec![SampleSpec {
            file: "a.wav",
            audio,
            loop_points: Some(LoopPoints {
                start,
                end,
                seam_mismatch: 0.2,
            }),
        }]],
    );
    let set = SoundSet::load(dir.path()).unwrap();
    let source = set.roots[0].samples[0].source(0);
    let at = |i: i64| source.read(i, None);
    let inside = (start as i64 + 1..end as i64)
        .map(|i| (at(i) - at(i - 1)).abs())
        .fold(0.0f32, f32::max);
    let wrap = (at(end as i64) - at(end as i64 - 1)).abs();
    assert!(wrap <= inside, "wrap step {wrap} against {inside} inside");
}

#[test]
fn a_loaded_loop_comes_out_levelled_not_as_the_file_holds_it() {
    let rate = 48_000;
    let audio = rippled_loop(rate, 0.8, 6.0, 3.0);
    let frames = audio.len() / 2;
    let dir = TestDir::new("piano_set_levelled");
    write_set(
        dir.path(),
        rate,
        2,
        vec![vec![SampleSpec {
            file: "a.wav",
            audio,
            loop_points: Some(whole_loop(frames)),
        }]],
    );
    let set = SoundSet::load(dir.path()).unwrap();
    let sample = &set.roots[0].samples[0];
    let lap: Vec<f32> = (0..frames as i64)
        .flat_map(|i| (0..2).map(move |c| (i, c)))
        .map(|(i, c)| sample.source(c).read(i, None))
        .collect();
    let ripple = lap_ripple_db(&lap, rate);
    assert!(ripple < 1.0, "{ripple} dB of ripple left after loading");
}

#[test]
fn a_near_silent_stretch_is_not_turned_up_into_noise() {
    let rate = 48_000;
    let mut x = rippled_loop(rate, 0.8, 0.0, 0.0);
    let frames = x.len() / 2;
    // The second half falls 80 dB, to a hiss: at most the floor's 20 dB may come back.
    for (i, s) in x.iter_mut().enumerate().skip(frames) {
        *s *= 1e-4 * (1.0 + (i % 7) as f32);
    }
    let loudest = x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    level_loop(
        &mut x,
        2,
        &whole_loop(frames),
        rate,
        &LoopTreatment::COMMITTED,
    );
    assert!(x.iter().all(|s| s.is_finite()));
    assert!(
        x.iter().all(|s| s.abs() <= 1.01 * loudest),
        "grew past the loud half"
    );
    let hiss = x[frames + 5_000..]
        .iter()
        .fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(
        hiss < 0.01 * loudest,
        "the hiss came back at {hiss} of {loudest}"
    );

    let mut silent = vec![0.0f32; 2 * frames];
    level_loop(
        &mut silent,
        2,
        &whole_loop(frames),
        rate,
        &LoopTreatment::COMMITTED,
    );
    assert!(silent.iter().all(|&s| s == 0.0));
}

/// A stereo file: `before` seconds of louder rippled noise (the audio the cross-fade fades the
/// loop's end into: unrelated to the loop, so the fade's power law is exact), then a rippled
/// loop of `secs`. Returns the audio and its loop (the cross-fade at its longest).
fn file_with_a_rippled_run_up(rate: u32, before: f32, secs: f32) -> (Vec<f32>, LoopPoints) {
    let tau = std::f32::consts::TAU;
    let frames = (rate as f32 * before) as usize;
    let (left, right) = (noise(frames, 5, 1.0), noise(frames, 11, 1.0));
    let mut audio: Vec<f32> = (0..frames)
        .flat_map(|i| {
            let t = i as f32 / rate as f32;
            let level = 10f32.powf((6.0 + 2.0 * (tau * t / 0.21).sin()) / 20.0);
            [0.3 * level * left[i], 0.2 * level * right[i]]
        })
        .collect();
    let start = frames;
    audio.extend(rippled_loop(rate, secs, 6.0, 3.0));
    let end = audio.len() / 2;
    let l = LoopPoints {
        start: start as u64,
        end: end as u64,
        seam_mismatch: std::f32::consts::SQRT_2,
    };
    (audio, l)
}

fn loaded_lap(rate: u32, treat: &LoopTreatment) -> Vec<f32> {
    let (audio, l) = file_with_a_rippled_run_up(rate, 0.6, 0.8);
    let dir = TestDir::new("piano_set_run_up");
    write_set(
        dir.path(),
        rate,
        2,
        vec![vec![SampleSpec {
            file: "a.wav",
            audio,
            loop_points: Some(l),
        }]],
    );
    let set = SoundSet::load_treated(dir.path(), treat).unwrap();
    let samples = &set.roots[0].samples[0].audio.samples;
    samples[l.start as usize * 2..l.end as usize * 2]
        .iter()
        .map(|&q| f32::from(q) / 32768.0)
        .collect()
}

#[test]
fn the_whole_lap_is_level_including_the_stretch_the_cross_fade_brings_in_from_before_the_loop() {
    let rate = 48_000;
    let fixed = ripple_db(
        &loaded_lap(rate, &LoopTreatment::COMMITTED),
        rate,
        0.0,
        None,
    );
    assert!(fixed < 1.0, "{fixed} dB of ripple over the whole lap");
    // Levelled before the fade, the fade slides its stretch back to the run-up's envelope.
    let old = LoopTreatment {
        fade_first: false,
        ..LoopTreatment::COMMITTED
    };
    let before = ripple_db(&loaded_lap(rate, &old), rate, 0.0, None);
    assert!(
        before > fixed + 2.0,
        "{before} dB the other way round, {fixed} the right way"
    );
}

#[test]
fn a_loop_shorter_than_two_level_windows_is_left_as_it_is() {
    let rate = 48_000;
    let frames = 4_000;
    let mut x = rippled_loop(rate, frames as f32 / rate as f32, 6.0, 3.0);
    let before = x.clone();
    level_loop(
        &mut x,
        2,
        &whole_loop(frames),
        rate,
        &LoopTreatment::COMMITTED,
    );
    assert_eq!(x, before);
}

/// A stereo loop whose channels swing 6 dB each, a quarter lap apart.
fn out_of_phase_loop(rate: u32) -> Vec<f32> {
    let frames = (rate as f32 * 0.8) as usize;
    let tau = std::f32::consts::TAU;
    (0..frames)
        .flat_map(|i| {
            let x = i as f32 / frames as f32;
            let level = |phase: f32| 10f32.powf(3.0 * (tau * x + phase).sin() / 20.0);
            [
                0.3 * level(0.0) * (tau * 440.0 * 0.8 * x).cos(),
                0.1 * level(1.6) * (tau * 331.0 * 0.8 * x).cos(),
            ]
        })
        .collect()
}

#[test]
fn per_channel_levelling_flattens_each_ear_alone_and_both_start_at_gain_one() {
    let rate = 48_000;
    let original = out_of_phase_loop(rate);
    let frames = original.len() / 2;
    let levelled = |per_channel: bool| {
        let mut x = original.clone();
        let treat = LoopTreatment {
            per_channel,
            ..LoopTreatment::COMMITTED
        };
        level_loop(&mut x, 2, &whole_loop(frames), rate, &treat);
        x
    };
    let (joint, own) = (levelled(false), levelled(true));
    for x in [&joint, &own] {
        assert_eq!((x[0], x[1]), (original[0], original[1]));
    }
    let worst_ear =
        |x: &[f32]| ripple_db(x, rate, 0.1, Some(0)).max(ripple_db(x, rate, 0.1, Some(1)));
    assert!(
        worst_ear(&own) < 1.0,
        "{} dB with each ear alone",
        worst_ear(&own)
    );
    assert!(
        worst_ear(&joint) > 2.0 * worst_ear(&own),
        "joint {} dB, own {} dB",
        worst_ear(&joint),
        worst_ear(&own)
    );
}

#[test]
fn a_loop_is_never_turned_up_by_more_than_the_gain_limit() {
    let rate = 48_000;
    let mut x = rippled_loop(rate, 0.8, 0.0, 0.0);
    let frames = x.len() / 2;
    // A smooth 30 dB dip in the lap's middle, the level at its ends untouched.
    for (i, s) in x.iter_mut().enumerate() {
        let dip = 0.5 + 0.5 * (std::f32::consts::TAU * (i / 2) as f32 / frames as f32).cos();
        *s *= 0.03 + 0.97 * dip;
    }
    for max_gain_db in [6.0, 10.0] {
        let treat = LoopTreatment {
            max_gain_db,
            ..LoopTreatment::COMMITTED
        };
        let gains = crate::set::level_gains(&x, 2, &whole_loop(frames), rate, &treat).unwrap();
        let top = gains.iter().copied().fold(0.0f32, f32::max);
        let top_db = 20.0 * f64::from(top).log10();
        assert!(
            top_db <= max_gain_db + 0.01,
            "{top_db} dB past {max_gain_db}"
        );
        assert!(
            top_db > max_gain_db - 1.5,
            "{top_db} dB: the limit is never reached"
        );
    }
}

#[test]
fn a_wind_set_keeps_its_loop_and_its_layers_levels_as_built() {
    let rate = 48_000;
    let audio = rippled_loop(rate, 0.8, 6.0, 3.0);
    let frames = audio.len() / 2;
    let spec = |file, gain: f32| SampleSpec {
        file,
        audio: audio.iter().map(|s| s * gain).collect(),
        loop_points: Some(whole_loop(frames)),
    };
    let dir = TestDir::new("piano_set_wind");
    write_set(
        dir.path(),
        rate,
        2,
        vec![vec![spec("soft.wav", 0.1), spec("loud.wav", 1.0)]],
    );
    let path = dir.join("manifest.json");
    let mut m = Manifest::read(&path).unwrap();
    m.kind = SetKind::Wind;
    m.roots[0].settled = Some(0);
    m.roots[0].samples.iter_mut().for_each(|s| s.gain = 1.5);
    crate::balance::write_balanced(dir.path(), &mut m).unwrap();
    assert!(m.roots[0].samples.iter().all(|s| s.gain == 1.5), "trimmed");
    let set = SoundSet::load(dir.path()).unwrap();
    let lap: Vec<f32> = (0..frames as i64)
        .flat_map(|i| (0..2).map(move |c| (i, c)))
        .map(|(i, c)| set.roots[0].samples[1].source(c).read(i, None))
        .collect();
    assert!(lap_ripple_db(&lap, rate) > 3.0, "the loop was levelled");
}
