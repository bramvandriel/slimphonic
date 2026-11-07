//! Offline benchmark of the take catch-up, run by hand:
//! `cargo test --release --quiet bench_capture_catch_up -- --ignored --nocapture`.
//!
//! 16 taps on one 3 s history, each cutting a take that started 3 s back. The old cut (one
//! call, budget `u64::MAX`) and the budgeted ones (`take_budget(128)`, `take_budget(1024)`)
//! run interleaved in one process, so they see the same CPU clock. Prints the **max** time
//! of a single call in µs, the number that matters on a callback, and the call count.

use super::*;
use std::time::Instant;

const FRAMES: usize = 3 * 48_000;
const TAPS: usize = 16;
const ROUNDS: usize = 20;

/// Cuts the whole window on a fresh core with `budget`; returns (max call µs, calls).
fn cut(history: &History, scratch: &mut TakeScratch, budget: u64) -> (f64, usize) {
    let core = CaptureCore::new(
        InputChannels::Stereo(0, 1),
        48_000,
        Arc::new(AtomicBool::new(true)),
    );
    core.begin_take(0);
    core.end_take(FRAMES as u64);
    let (mut worst, mut calls) = (0.0f64, 0);
    let mut sink = vec![0.0f32; 1 << 16];
    while !core.take_complete() {
        let t = Instant::now();
        core.produce_take(history, scratch, budget);
        worst = worst.max(t.elapsed().as_secs_f64() * 1e6);
        calls += 1;
        // The writer thread's job: keep the ring from filling.
        while core.pop_take(&mut sink) == sink.len() {}
    }
    (worst, calls)
}

#[test]
#[ignore]
fn bench_capture_catch_up() {
    // Only `web_catalog/tools.rs` may spawn a process, so no `powerprofilesctl`: the kernel's
    // platform profile is the same setting; note `powerprofilesctl get` by hand otherwise.
    let profile = std::fs::read_to_string("/sys/firmware/acpi/platform_profile");
    println!("platform profile: {}", profile.unwrap_or_default().trim());
    let mut history = History::new_at(2, FRAMES, 0);
    let raw: Vec<f32> = (0..FRAMES * 2).map(|i| i as f32).collect();
    history.append(&raw);
    let mut scratch = TakeScratch::default();
    let variants = [
        ("old (u64::MAX)", u64::MAX),
        ("new take_budget(128)", take_budget(128)),
        ("new take_budget(1024)", take_budget(1024)),
    ];
    let mut worst = [(0.0f64, 0usize); 3];
    for _ in 0..ROUNDS {
        for tap in 0..TAPS {
            let _ = tap;
            for (slot, (_, budget)) in worst.iter_mut().zip(variants) {
                let (max, calls) = cut(&history, &mut scratch, budget);
                slot.0 = slot.0.max(max);
                slot.1 = calls;
            }
        }
    }
    for ((name, budget), (max, calls)) in variants.iter().zip(worst) {
        println!("{name:24} budget {budget:>20}: max per call {max:9.1} us, {calls} calls");
    }
}
