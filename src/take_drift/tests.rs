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
