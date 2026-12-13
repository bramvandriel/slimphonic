use super::*;

const RATE: f64 = 48_000.0;

fn mark(offset: f64) -> FitMark {
    FitMark {
        offset,
        out_epoch: 0,
        in_epoch: 0,
    }
}

/// A reading with `offset` measured and a relative rate of `ppm` (± a
/// tenth).
fn reading_at(offset: f64, ppm: f64) -> Option<DriftReading> {
    Some(DriftReading {
        mark: mark(offset),
        relative: Some(RelativeDrift {
            ppm,
            stderr_ppm: 0.1,
        }),
    })
}

/// Interleaved `f32` frames as the bytes of a WAV's data.
fn bytes(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

fn run(samples: &[f32], channels: u8, correction: &DriftCorrection) -> Vec<f32> {
    let data = bytes(samples);
    let mut out = Vec::new();
    resample(&data[..], channels, correction, |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })
    .unwrap();
    out
}

/// A take of `out_frames` from output frame `out_start` on a device
/// drifting `ppm` from its start at input frame `in_start`.
fn linear(out_start: u64, in_start: u64, out_frames: u64, ppm: f64) -> DriftCorrection {
    let delta = in_start as f64 - out_start as f64;
    let end = out_start + out_frames;
    DriftCorrection {
        knots: vec![
            (out_start, delta),
            (end, delta + out_frames as f64 * ppm * 1e-6),
        ],
        trim: Vec::new(),
        out_start,
        in_start,
        out_frames,
    }
}

#[test]
fn a_locked_device_keeps_the_plain_delta() {
    let mut map = DeviceTakeMap::new(1000, 384, reading_at(50.0, 0.0));
    // The measured offset wanders a few frames, the rate reads as zero.
    for (k, wander) in [3.0, -2.5, 1.0, -3.5].into_iter().enumerate() {
        let out = 1000 + (k as u64 + 1) * 10 * 48_000;
        assert_eq!(
            map.start_frame(out, reading_at(50.0 + wander, 0.3)),
            out + 384
        );
        assert_eq!(
            map.stop(out, reading_at(50.0 + wander, 0.3)),
            TakeStopFrame::Plain(out + 384)
        );
    }
    assert!(!map.is_drifting());
    // Without any reading (no lines yet): plain too.
    assert_eq!(map.stop(5_000_000, None), TakeStopFrame::Plain(5_000_384));
}

/// 10 minutes at +50 ppm: 1440 frames more input than output. The stop
/// moves by exactly that, and the correction says 50 ppm.
#[test]
fn a_drifting_device_moves_its_stop_by_the_measured_drift() {
    let mut map = DeviceTakeMap::new(0, 384, reading_at(-20.0, 50.0));
    let out = 600 * 48_000;
    let stop = map.stop(out, reading_at(-20.0 + 1440.0, 50.0));
    assert_eq!(
        stop,
        TakeStopFrame::Corrected(out + 384 + 1440 + KERNEL_MARGIN)
    );
    assert!(map.is_drifting());
    let correction = map.correction(0, 384, out);
    assert_eq!(correction.out_frames, out);
    assert!((correction.ppm() - 50.0).abs() < 1e-9);
    // Asked again (a second take stopping there): the same answer.
    assert_eq!(map.stop(out, None), stop);
    assert_eq!(map.correction(0, 384, out), correction);
}

/// Measured drift that a measured rate doesn't back up (or contradicts)
/// is a wandering line, not drift.
#[test]
fn drift_needs_a_significant_rate_the_same_way() {
    let out = 60 * 48_000;
    for relative in [0.5, -40.0] {
        let mut map = DeviceTakeMap::new(0, 0, reading_at(0.0, relative));
        assert_eq!(
            map.stop(out, reading_at(30.0, relative)),
            TakeStopFrame::Plain(out)
        );
    }
}

/// A short first take with too little drift stays plain; a long one later
/// on the same map is corrected.
#[test]
fn a_short_take_stays_plain_and_a_long_one_is_corrected() {
    let mut map = DeviceTakeMap::new(0, 10, reading_at(0.0, 60.0));
    let short = 48_000; // 2.9 frames at 60 ppm
    assert_eq!(
        map.stop(short, reading_at(2.88, 60.0)),
        TakeStopFrame::Plain(short + 10)
    );
    let long = 300 * 48_000; // 864 frames
    assert!(matches!(
        map.stop(long, reading_at(864.0, 60.0)),
        TakeStopFrame::Corrected(_)
    ));
}

/// Across a timeline jump (an xrun) the offsets don't connect: the
/// measured rate carries the drift over the distance instead.
#[test]
fn the_rate_bridges_a_timeline_jump() {
    let mut map = DeviceTakeMap::new(0, 0, reading_at(0.0, 50.0));
    let out = 600 * 48_000;
    let mut after_jump = reading_at(-4800.0, 50.0).unwrap();
    after_jump.mark.in_epoch = 1;
    assert_eq!(
        map.stop(out, Some(after_jump)),
        TakeStopFrame::Corrected(out + 1440 + KERNEL_MARGIN)
    );
}

/// A take punched in later on the same device starts where the drift has
/// moved the input to, and reads every output frame it shares with the
/// first take at bit-identical input positions.
#[test]
fn a_punch_in_shares_the_first_takes_positions() {
    let mut map = DeviceTakeMap::new(0, 100, reading_at(0.0, 80.0));
    let punch = 200 * 48_000;
    // 768 frames of drift by then.
    let in_punch = map.start_frame(punch, reading_at(768.0, 80.0));
    assert_eq!(in_punch, punch + 100 + 768);
    let stop = 400 * 48_000;
    let plan = map.stop(stop, reading_at(1536.0, 80.0));
    assert!(matches!(plan, TakeStopFrame::Corrected(_)));
    let first = map.correction(0, 100, stop);
    let second = map.correction(punch, in_punch, stop);
    for n in [punch, punch + 1, punch + 12_345, stop - 1] {
        let (w1, f1) = first.position(n);
        let (w2, f2) = second.position(n);
        assert_eq!(w1 + 100, w2 + in_punch as i64);
        assert_eq!(f1.to_bits(), f2.to_bits());
    }
    // The punch-in's first output frame reads its own first input frame.
    assert_eq!(second.position(punch), (0, 0.0));
}

/// A correction with no drift reads every input frame as it is.
#[test]
fn no_drift_resamples_to_the_same_samples() {
    let input: Vec<f32> = (0..20_000)
        .map(|k| ((k * 7919) % 1000) as f32 / 500.0 - 1.0)
        .collect();
    let out = run(&input, 1, &linear(5, 0, 20_000, 0.0));
    assert_eq!(out, input);
}

/// The kernel's accuracy (about -100 dB up to 20 kHz, -60 dB at 22 kHz):
/// a sine sampled on a clock 100 ppm fast,
/// resampled, against the same sine computed at the output's own times.
#[test]
fn a_drifting_sine_resamples_onto_the_output_clock() {
    let ppm = 100.0;
    let frames = 48_000u64;
    for (freq, max_db) in [
        (100.0, -110.0),
        (1000.0, -95.0),
        (10_000.0, -95.0),
        (20_000.0, -95.0),
        (22_000.0, -55.0),
    ] {
        // Two channels, the second a quarter period on.
        let input: Vec<f32> = (0..frames + 200)
            .flat_map(|m| {
                let t = m as f64 / RATE;
                let p = 2.0 * std::f64::consts::PI * freq * t;
                [p.sin() as f32, (p + 1.0).sin() as f32]
            })
            .collect();
        let correction = linear(0, 0, frames, ppm);
        let out = run(&input, 2, &correction);
        assert_eq!(out.len() as u64, frames * 2);
        let mut worst = 0.0f64;
        for k in 64..frames - 64 {
            let (whole, frac) = correction.position(k);
            let t = (whole as f64 + frac) / RATE;
            let p = 2.0 * std::f64::consts::PI * freq * t;
            for (c, offset) in [0.0, 1.0].into_iter().enumerate() {
                let error = out[k as usize * 2 + c] as f64 - (p + offset).sin();
                worst = worst.max(error.abs());
            }
        }
        let db = 20.0 * worst.log10();
        assert!(db < max_db, "{freq} Hz: worst error {db:.1} dB");
    }
}

/// The file round trip: a WAV corrected in place, the new length in its
/// header, the overview fed every frame.
#[test]
fn a_take_file_is_corrected_in_place() {
    let dir = std::env::temp_dir().join(format!("slimphonic_take_drift_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("take.wav");
    let input: Vec<f32> = (0..30_000).map(|k| (k as f32 * 0.01).sin()).collect();
    wav_writer::write_wav_f32(&path, 1, 48_000, &input).unwrap();
    let correction = linear(1000, 0, 29_000, -200.0);
    let mut fed = 0;
    let frames =
        correct_take_file(&path, 1, 48_000, &correction, |chunk| fed += chunk.len()).unwrap();
    assert_eq!((frames, fed), (29_000, 29_000));
    let written = std::fs::read(&path).unwrap();
    assert_eq!(
        written.len() as u64,
        wav_writer::WAV_HEADER_LEN + 29_000 * 4,
        "the header and the new length"
    );
    assert!(!path.with_extension("drift.tmp").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The kernel's exact output: a hash of every output bit for a drifting
/// two-channel take, so a change to the shared kernel code that moves a
/// single bit fails here.
#[test]
fn a_drifting_take_resamples_to_the_same_bits_as_ever() {
    let input: Vec<f32> = (0..20_000u32)
        .map(|k| ((k.wrapping_mul(7919)) % 1000) as f32 / 500.0 - 1.0)
        .collect();
    let out = run(&input, 2, &linear(3, 0, 9_000, 250.0));
    let hash = out.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, s| {
        (h ^ s.to_bits() as u64).wrapping_mul(0x0000_0100_0000_01b3)
    });
    assert_eq!(out.len(), 18_000);
    assert_eq!(hash, 13394459186229571326, "the output moved");
}

/// Trim steps as the app notes them: `(output frame, trim)`, from the take's start.
fn track(steps: &[(u64, f64)]) -> TrimTrack {
    let mut track = TrimTrack::default();
    for &(frame, trim) in steps {
        track.note(frame, trim);
    }
    track
}

/// The project time the take gained over the output's by output frame `w`, worked out
/// from the steps directly (the code under test integrates them as knots).
fn gained(steps: &[(u64, f64)], w: f64) -> f64 {
    steps
        .iter()
        .enumerate()
        .map(|(i, &(at, trim))| {
            let end = steps.get(i + 1).map_or(f64::MAX, |next| next.0 as f64);
            trim * (w.min(end) - at as f64).max(0.0)
        })
        .sum()
}

const CLICK_PERIOD: u64 = 8_000;

/// A click train on the project grid (one click every `CLICK_PERIOD` project frames) as a
/// device 'r' fast (input frame = output frame * (1 + r)) records it under the trim
/// `steps`: project time at output frame `w` is `w + gained(w)`.
fn recorded_clicks(steps: &[(u64, f64)], span: u64, r: f64) -> Vec<f32> {
    let project_at = |input: f64| {
        let w = input / (1.0 + r);
        w + gained(steps, w)
    };
    let frames = (span as f64 * (1.0 + r)) as u64 + 200;
    let mut out = vec![0.0f32; frames as usize];
    let line = |input: f64| (project_at(input) / CLICK_PERIOD as f64).floor();
    let mut before = line(-0.5);
    for (i, sample) in out.iter_mut().enumerate() {
        let after = line(i as f64 + 0.5);
        if after > before {
            *sample = 1.0;
        }
        before = after;
    }
    out
}

/// Where the click nearest `at` sits in `x`, to a fraction of a frame.
fn click_near(x: &[f32], at: usize) -> f64 {
    let (lo, hi) = (at.saturating_sub(3).max(1), (at + 3).min(x.len() - 2));
    let peak = (lo..=hi)
        .max_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs()))
        .unwrap();
    let (a, b, c) = (x[peak - 1] as f64, x[peak] as f64, x[peak + 1] as f64);
    peak as f64 + 0.5 * (a - c) / (a - 2.0 * b + c)
}

/// Records `span` output frames of clicks under `steps` on a device `r` fast, corrects them
/// as the Stop path does, and returns the file with the clicks' distances from the project
/// grid at the first click, each third of the take and its end.
fn grid_errors(steps: &[(u64, f64)], span: u64, r: f64) -> (Vec<f32>, Vec<f64>) {
    let input = recorded_clicks(steps, span, r);
    let correction = linear(0, 0, span, r * 1e6).with_trim(&track(steps));
    let out = run(&input, 1, &correction);
    assert_eq!(out.len() as u64, correction.out_frames);
    let clicks = out.len() as u64 / CLICK_PERIOD;
    let errors = [1, clicks / 3, clicks * 2 / 3, clicks - 1]
        .into_iter()
        .map(|k| click_near(&out, (k * CLICK_PERIOD) as usize) - (k * CLICK_PERIOD) as f64)
        .collect();
    (out, errors)
}

const FIVE_MINUTES: u64 = 300 * 16_000;

/// A positive trim means the song ran faster than the output clock: the take holds more
/// project time than output frames, so the file gets longer, by the trim times its length.
#[test]
fn a_constant_trim_stretches_a_take_to_its_project_time_and_onto_the_grid() {
    for (trim, gain) in [(100e-6, 480), (-80e-6, -384)] {
        let (out, errors) = grid_errors(&[(0, trim)], FIVE_MINUTES, 0.0);
        assert_eq!(out.len() as i64, FIVE_MINUTES as i64 + gain, "{trim}");
        assert!(errors.iter().all(|e| e.abs() <= 1.0), "{trim}: {errors:?}");
    }
}

/// A heard output frame maps to the file frame the corrected take holds it at: the start to 0,
/// the stop to the file's length, and in between ever later.
#[test]
fn a_heard_frame_maps_to_its_frame_in_the_corrected_file() {
    let (start, span) = (1_000, 1_000_000);
    for steps in [
        vec![],
        vec![(start, 100e-6)],
        vec![(start, 100e-6), (start + 400_000, -80e-6)],
    ] {
        let correction = linear(start, 0, span, 0.0).with_trim(&track(&steps));
        assert_eq!(correction.frame_of(start), Some(0), "{steps:?}");
        assert_eq!(
            correction.frame_of(start + span),
            Some(correction.out_frames)
        );
        // The inverse of the file's own map: frame k is heard at `k - gain(k)`.
        for k in (0..=10).map(|i| i * correction.out_frames / 10) {
            let heard = start + (k as f64 - correction.gain_at(k as f64)).round() as u64;
            let got = correction.frame_of(heard).unwrap();
            assert!(got.abs_diff(k) <= 1, "{steps:?}: {k} -> {got}");
        }
    }
}

#[test]
fn a_trim_that_changes_during_the_take_keeps_every_third_on_the_grid() {
    let third = FIVE_MINUTES / 3;
    let steps = [(0, 0.0), (third, 200e-6), (2 * third, -100e-6)];
    let (out, errors) = grid_errors(&steps, FIVE_MINUTES, 0.0);
    let gain = (200e-6 - 100e-6) * third as f64;
    assert_eq!(out.len() as i64, FIVE_MINUTES as i64 + gain.round() as i64);
    assert!(errors.iter().all(|e| e.abs() <= 1.0), "{errors:?}");
}

/// The trim's displacement and the device's drift add in one resampling pass: a device
/// 60 ppm fast under a +150 ppm trim, against the clicks worked out for both.
#[test]
fn a_trim_and_a_device_drift_correct_in_one_pass() {
    let span = 120 * 16_000;
    let (_, errors) = grid_errors(&[(0, 150e-6)], span, 60e-6);
    assert!(errors.iter().all(|e| e.abs() <= 1.0), "{errors:?}");
}

#[test]
fn a_take_with_no_trim_is_left_alone() {
    // Never noted, or noted as zero all along: no gain, no correction made.
    for steps in [vec![], vec![(0, 0.0), (5_000, 0.0)]] {
        let track = track(&steps);
        assert_eq!(track.gain(0, 100_000), None);
        let plain = linear(0, 0, 100_000, 0.0);
        assert_eq!(plain.clone().with_trim(&track), plain);
    }
    // A few frames of gain are below what is worth a resample.
    assert_eq!(track(&[(0, 1e-5)]).gain(0, 100_000), None);
}

/// The trim is not folded into the drift the Audio popup reports.
#[test]
fn the_trim_leaves_the_device_drift_reading_alone() {
    let correction = linear(0, 0, 100_000, 50.0).with_trim(&track(&[(0, 300e-6)]));
    assert!(correction.corrects_trim());
    assert!(
        (correction.ppm() - 50.0).abs() < 1e-3,
        "{}",
        correction.ppm()
    );
}
