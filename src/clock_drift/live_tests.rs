//! Live, on this machine's sound server: how far each capture device's
//! clock drifts from the output's.
//!
//! ```text
//! SLIMPHONIC_DRIFT_SECS=120 cargo test live_input_drift -- --ignored --nocapture
//! ```
//!
//! Opens the default output (the app's own engine) and every interface
//! and microphone source, then prints, every 10 s, each one's rate
//! against the wall clock and against the output. Under PipeWire, which
//! runs every stream on one graph clock, the relative drift should read
//! about 0 and never as significant.

use std::time::{Duration, Instant};

use super::{input_frame_at, relative_drift};
use crate::audio_input::{InputChannels, InputPick, InputSourceKind};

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
