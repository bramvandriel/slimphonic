use crate::manifest::LoopPoints;
use crate::set::{cross_fade_loop, fade_frames, LoadError, SoundSet};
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
