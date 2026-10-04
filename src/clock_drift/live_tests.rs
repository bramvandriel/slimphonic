//! Live, on this machine's sound server: how far each capture device's
//! clock drifts from the output's, and how steady each device's
//! estimated capture time is.
//!
//! ```text
//! SLIMPHONIC_DRIFT_SECS=120 cargo test live_input_drift -- --ignored --nocapture
//! SLIMPHONIC_CAPTURE_SECS=60 cargo test live_capture_offset -- --ignored --nocapture
//! ```
//!
//! Both open the default output (the app's own engine) and every
//! interface and microphone source. `live_input_drift` prints, every
//! 10 s, each one's rate against the wall clock and against the output.
//! Under PipeWire, which runs every stream on one graph clock, the
//! relative drift should read about 0 and never as significant.
//! `live_capture_offset` records every device's reads, then replays them
//! through the capture thread's own code and through the old method.

use std::time::{Duration, Instant};

use super::{input_frame_at, relative_drift};
use crate::audio_backend::cpal_pulse::{record_read_stamps, ReadStamp};
use crate::audio_backend::FrameTiming;
use crate::audio_input::{CaptureDevice, InputChannels, InputPick, InputSourceKind};

#[test]
#[ignore]
fn live_input_drift() {
    let seconds: u64 = std::env::var("SLIMPHONIC_DRIFT_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let engine = crate::audio::AudioEngine::new().expect("an output");
    let inputs = engine.input_backend().expect("per-device captures");
    let rate = engine.sample_rate;
    let mut captures = Vec::new();
    for source in inputs.list_sources() {
        if source.kind != InputSourceKind::Interface {
            continue;
        }
        let pick = InputPick {
            source_id: source.id.clone(),
            source_channels: source.channels,
            channels: InputChannels::Mono(0),
        };
        match inputs.open(&pick, rate) {
            Ok(capture) => {
                let name = source
                    .product_name
                    .clone()
                    .unwrap_or(source.display_name.clone());
                println!("input: {name} ({})", source.id);
                captures.push((name, capture));
            }
            Err(e) => println!("skipped {}: {e}", source.id),
        }
    }
    assert!(!captures.is_empty(), "no input to measure");
    println!("output at {rate} Hz; measuring {seconds} s");
    let start = Instant::now();
    let mut first_offsets: Vec<Option<f64>> = vec![None; captures.len()];
    let mut next_report = Duration::from_secs(10);
    while start.elapsed() < Duration::from_secs(seconds) {
        std::thread::sleep(Duration::from_millis(200));
        if start.elapsed() < next_report {
            continue;
        }
        next_report += Duration::from_secs(10);
        let Some(output) = engine.output_drift_fit() else {
            println!("no output fit yet");
            continue;
        };
        println!(
            "[{:>4} s] output {:+.2} ppm vs wall (±{:.2}, converged {})",
            start.elapsed().as_secs(),
            output.ppm(),
            output.ppm_stderr(),
            output.converged
        );
        for (k, (name, capture)) in captures.iter().enumerate() {
            let Some(input) = capture.drift_fit() else {
                println!("    {name}: no fit yet");
                continue;
            };
            // Input frame minus output frame at the output's newest frame:
            // drift shows as this moving.
            let offset =
                input_frame_at(&output, &input, output.ref_frame) - output.ref_frame as f64;
            let first = *first_offsets[k].get_or_insert(offset);
            let relative = relative_drift(&output, &input);
            println!(
                "    {name}: {:+.2} ppm vs wall (±{:.2}); vs output {}; offset moved {:+.2} frames (epoch {})",
                input.ppm(),
                input.ppm_stderr(),
                relative.map_or("not measured yet".to_string(), |r| format!(
                    "{:+.3} ppm ±{:.3}{}",
                    r.ppm,
                    r.stderr_ppm,
                    if r.is_significant() { " SIGNIFICANT" } else { "" }
                )),
                offset - first,
                input.epoch,
            );
        }
    }
}

/// How far each device's estimated capture time (its `FrameTiming`
/// frame 0) moves, and how far two devices' move apart, under the old
/// method (`read - reported`, smoothed over ~16 blocks) and the capture
/// thread's own (`CaptureLatency`), from the same recorded reads. Clock
/// drift moves frame 0 steadily (`take_drift`'s job), so each figure is
/// around its own straight line.
#[test]
#[ignore]
fn live_capture_offset() {
    let seconds: f64 = std::env::var("SLIMPHONIC_CAPTURE_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60.0);
    // Keeps (or, once there, replays) the reads as `<device>.csv` files.
    let dir = std::env::var("SLIMPHONIC_CAPTURE_DIR").ok();
    let (rate, recordings) = match dir.as_deref().and_then(load_recordings) {
        Some(loaded) => loaded,
        None => {
            let (rate, recordings) = record(seconds);
            if let Some(dir) = &dir {
                save_recordings(dir, rate, &recordings);
            }
            (rate, recordings)
        }
    };
    let seconds = recordings
        .iter()
        .map(|r| (r.2.last().unwrap().1 - r.2[0].1) as f64 * 1e-9)
        .fold(f64::MAX, f64::min);
    let t0 = recordings
        .iter()
        .map(|r| r.2[0].1 as f64)
        .fold(f64::MAX, f64::min);
    // Each device's estimates, and each pair's difference (what decides
    // whether takes on both start together), every 50 ms.
    let mut rows: Vec<(String, [Series; 2])> = Vec::new();
    for (name, channels, stamps) in &recordings {
        let (old, new) = replay(stamps, *channels, rate);
        rows.push((
            name.clone(),
            [sample(&old, t0, seconds), sample(&new, t0, seconds)],
        ));
    }
    for a in 0..recordings.len() {
        for b in a + 1..recordings.len() {
            let apart = |m: usize| difference(&rows[a].1[m], &rows[b].1[m]);
            let pair = [apart(0), apart(1)];
            rows.push((format!("{} vs {}", rows[a].0, rows[b].0), pair));
        }
    }
    // How far from where it ends up (the line through its last third,
    // at most a minute: it may still drift), per stretch of the run.
    let settled_from = seconds - (seconds / 3.0).min(60.0);
    let mut stretches = vec![5.0, 30.0, 60.0, 120.0, seconds];
    stretches.retain(|&s| s <= seconds);
    stretches.dedup();
    println!(
        "ms off the settled value (line through {settled_from:.0}-{seconds:.0} s), \
         max per stretch; old method / new"
    );
    for (name, [old, new]) in &rows {
        let cells: Vec<String> = stretches
            .windows(2)
            .map(|w| {
                format!(
                    "{:.0}-{:.0} s: {} / {}",
                    w[0],
                    w[1],
                    off_settled(old, settled_from, w[0], w[1]),
                    off_settled(new, settled_from, w[0], w[1]),
                )
            })
            .collect();
        println!("{name}: {}", cells.join("; "));
    }
    let mut minutes = vec![(5.0, (seconds).min(65.0))];
    if seconds >= 125.0 {
        minutes.push((seconds - 60.0, seconds));
    }
    for (from, to) in minutes {
        println!("ms moved {from:.0}-{to:.0} s, peak to peak around a line; old method / new");
        for (name, [old, new]) in &rows {
            println!(
                "{name}: {} / {}",
                peak_to_peak(old, from, to),
                peak_to_peak(new, from, to)
            );
        }
    }
    println!("every 10 s, ms off the settled value; old method / new");
    for (name, [old, new]) in &rows {
        let trace: Vec<String> = (1..(seconds / 10.0) as usize)
            .map(|k| {
                let (from, to) = (k as f64 * 10.0, k as f64 * 10.0 + 0.05);
                format!(
                    "{} / {}",
                    off_settled(old, settled_from, from, to),
                    off_settled(new, settled_from, from, to)
                )
            })
            .collect();
        println!("{name}: {}", trace.join(", "));
    }
}

/// The least-squares line through `points` between `from` and `to` s.
fn line_through(points: &[(f64, f64)], from: f64, to: f64) -> impl Fn(f64) -> f64 {
    let fit: Vec<_> = points.iter().filter(|p| p.0 >= from && p.0 < to).collect();
    let n = fit.len() as f64;
    let mx = fit.iter().map(|p| p.0).sum::<f64>() / n;
    let my = fit.iter().map(|p| p.1).sum::<f64>() / n;
    let sxx: f64 = fit.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let sxy: f64 = fit.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let slope = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    move |s| my + slope * (s - mx)
}

/// The largest distance, in ms, of `points` between `from` and `to` s
/// from the line through those after `settled_from` s.
fn off_settled(points: &[(f64, f64)], settled_from: f64, from: f64, to: f64) -> String {
    let line = line_through(points, settled_from, f64::MAX);
    let worst = points
        .iter()
        .filter(|p| p.0 >= from && p.0 < to)
        .map(|p| (p.1 - line(p.0)).abs())
        .fold(0.0, f64::max);
    format!("{:.2}", worst / 1e6)
}

/// How far, in ms, `points` between `from` and `to` s move around their
/// own line: peak to peak.
fn peak_to_peak(points: &[(f64, f64)], from: f64, to: f64) -> String {
    let line = line_through(points, from, to);
    let residuals = points
        .iter()
        .filter(|p| p.0 >= from && p.0 < to)
        .map(|p| p.1 - line(p.0));
    let (min, max) = residuals.fold((f64::MAX, f64::MIN), |(lo, hi), r| (lo.min(r), hi.max(r)));
    format!("{:.2}", (max - min) / 1e6)
}

/// One device's reads: its name, channel count and read stamps.
type Recording = (String, usize, Vec<ReadStamp>);

/// `seconds` of reads from every interface and microphone at once, with
/// the output running as in the app; and the rate.
fn record(seconds: f64) -> (u32, Vec<Recording>) {
    let engine = crate::audio::AudioEngine::new().expect("an output");
    let inputs = engine.input_backend().expect("per-device captures");
    let rate = engine.sample_rate;
    let sources: Vec<_> = inputs
        .list_sources()
        .into_iter()
        .filter(|s| s.kind == InputSourceKind::Interface)
        .collect();
    assert!(!sources.is_empty(), "no input to measure");
    println!("output at {rate} Hz; recording {seconds} s from every input at once");
    let recordings = std::thread::scope(|scope| {
        let threads: Vec<_> = sources
            .iter()
            .map(|source| {
                scope.spawn(move || {
                    let name = source
                        .product_name
                        .clone()
                        .unwrap_or(source.display_name.clone());
                    let stamps = record_read_stamps(&source.id, source.channels, rate, seconds)
                        .expect("a recording");
                    (name, source.channels as usize, stamps)
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    (rate, recordings)
}

/// Writes `<dir>/<name>.csv`: a `rate,channels` line, then one
/// `end,read_ns,latency_ns` line per read.
fn save_recordings(dir: &str, rate: u32, recordings: &[Recording]) {
    std::fs::create_dir_all(dir).unwrap();
    for (name, channels, stamps) in recordings {
        let mut text = format!("{rate},{channels}\n");
        for (end, read_ns, latency_ns) in stamps {
            text += &format!("{end},{read_ns},{latency_ns}\n");
        }
        std::fs::write(format!("{dir}/{name}.csv"), text).unwrap();
    }
}

/// What `save_recordings` wrote to `dir`, if anything.
fn load_recordings(dir: &str) -> Option<(u32, Vec<Recording>)> {
    let mut rate = 0;
    let mut recordings = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        let path = entry.ok()?.path();
        if path.extension().is_none_or(|e| e != "csv") {
            continue;
        }
        let text = std::fs::read_to_string(&path).ok()?;
        let mut lines = text.lines();
        let numbers =
            |line: &str| -> Vec<u64> { line.split(',').map(|v| v.parse().unwrap()).collect() };
        let header = numbers(lines.next()?);
        rate = header[0] as u32;
        let stamps = lines.map(numbers).map(|v| (v[0], v[1], v[2])).collect();
        let name = path.file_stem()?.to_string_lossy().into_owned();
        recordings.push((name, header[1] as usize, stamps));
    }
    recordings.sort_by(|a, b| a.0.cmp(&b.0));
    println!("replaying {} recordings from {dir}", recordings.len());
    (!recordings.is_empty()).then_some((rate, recordings))
}

/// (time, estimated frame 0) points: per read, or sampled.
type Series = Vec<(f64, f64)>;

/// `stamps` replayed under the old method and the new: a `FrameTiming`
/// fed `read - reported` per block, as the capture thread used to, and
/// the capture thread's own `DeviceProducer`.
fn replay(stamps: &[ReadStamp], channels: usize, rate: u32) -> (Series, Series) {
    let old_timing = FrameTiming::default();
    let (device, mut producer) = CaptureDevice::new(rate, channels, stamps[0].0 as usize);
    let tap = device.test_tap(InputChannels::Mono(0), 1 << 16);
    let mut previous = 0;
    let (mut old, mut new) = (Vec::new(), Vec::new());
    for &(end, read_ns, latency_ns) in stamps {
        let raw = vec![0.0; (end - previous) as usize * channels];
        previous = end;
        old_timing.observe(end, read_ns as i64 - latency_ns as i64, rate);
        producer.produce(&raw, read_ns, latency_ns);
        old.push((read_ns as f64, old_timing.frame0_ns().unwrap() as f64));
        new.push((read_ns as f64, tap.clock().frame0_ns.unwrap() as f64));
    }
    (old, new)
}

/// `series`' latest value every 50 ms of the first `seconds` after `t0`,
/// as (seconds, value); from its first value on.
fn sample(series: &[(f64, f64)], t0: f64, seconds: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut k = 0;
    for step in 0..(seconds * 20.0) as u64 {
        let s = step as f64 / 20.0;
        let t = t0 + s * 1e9;
        while k + 1 < series.len() && series[k + 1].0 <= t {
            k += 1;
        }
        if series[k].0 <= t {
            out.push((s, series[k].1));
        }
    }
    out
}

/// `a - b` where both have a value.
fn difference(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let b: std::collections::HashMap<u64, f64> = b
        .iter()
        .map(|p| ((p.0 * 20.0).round() as u64, p.1))
        .collect();
    a.iter()
        .filter_map(|p| {
            b.get(&((p.0 * 20.0).round() as u64))
                .map(|q| (p.0, p.1 - q))
        })
        .collect()
}
