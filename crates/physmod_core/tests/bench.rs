//! The instrument's cost table (`cost.rs`), measured: run with
//! `cargo test --release --test bench -- --ignored --nocapture
//! --test-threads=1`, nothing else building, and note
//! `powerprofilesctl get` beside the numbers.

use std::time::Instant;

use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;

/// ns of `process` per host sample over 2 s after `setup` and the notes
/// `keys` (held, sounding).
fn ns_per_sample(setup: &[(u32, f64)], keys: &[u8]) -> f64 {
    let mut inst = Instrument::new();
    inst.set_budget_ns_at_48k(1e9);
    for &(id, v) in setup {
        inst.set_param_now(id, v);
    }
    inst.activate(FS, 256);
    for &k in keys {
        inst.note_on(k, 0.8, 0);
    }
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    // Warm up (attacks, first sub-blocks), then time.
    for _ in 0..40 {
        inst.process(&mut l, &mut r);
    }
    let blocks = (2.0 * FS / 256.0) as usize;
    let start = Instant::now();
    for _ in 0..blocks {
        inst.process(&mut l, &mut r);
    }
    start.elapsed().as_nanos() as f64 / (blocks * 256) as f64
}

#[test]
#[ignore]
fn bench_instrument_costs() {
    let sustain = [(params::DAMPING, 30.0)];
    let chord: Vec<u8> = (0..16).map(|i| 40 + 3 * i).collect();
    let idle = ns_per_sample(&sustain, &[]);
    let pluck16 = ns_per_sample(&sustain, &chord);
    let low8 = ns_per_sample(&sustain, &[28, 29, 30, 31, 32, 33, 34, 35]);
    let high8 = ns_per_sample(&sustain, &[84, 85, 86, 87, 88, 89, 90, 91]);
    let eco16 = ns_per_sample(&[(params::DAMPING, 30.0), (params::TIER, 0.0)], &chord);
    let bow4 = ns_per_sample(&[(params::EXCITER, 3.0)], &[48, 52, 55, 60]);
    let strings3 = ns_per_sample(
        &[(params::DAMPING, 30.0), (params::STRINGS, 2.0)],
        &chord[..8],
    );
    let strings1 = ns_per_sample(&sustain, &chord[..8]);
    let vib = [
        (params::DAMPING, 30.0),
        (params::VIB_DEPTH, 50.0),
        (params::VIB_DELAY, 0.0),
    ];
    let vib8 = ns_per_sample(&vib, &chord[..8]);
    let sym6 = ns_per_sample(&[(params::SYMPATHETIC_COUNT, 6.0)], &[]);
    let near = ns_per_sample(&[(params::RESONANCE_RANGE, 1.0)], &[]);
    let wide = ns_per_sample(&[(params::RESONANCE_RANGE, 2.0)], &[]);
    let fretted = ns_per_sample(
        &[(params::DAMPING, 30.0), (params::TERMINATION, 2.0)],
        &chord[..8],
    );
    println!("idle network {idle:.0} ns/sample");
    println!(
        "16 plucks {pluck16:.0} -> {:.0} ns per voice",
        (pluck16 - idle) / 16.0
    );
    println!(
        "8 low (E1..B1) {low8:.0}, 8 high (C6..G6) {high8:.0}: {:.0} vs {:.0} ns per voice",
        (low8 - idle) / 8.0,
        (high8 - idle) / 8.0
    );
    println!(
        "16 Eco plucks {eco16:.0} -> {:.0} ns per voice",
        (eco16 - idle) / 16.0
    );
    println!(
        "4 bows {bow4:.0} -> {:.0} ns per voice",
        (bow4 - idle) / 4.0
    );
    println!(
        "8 voices x 3 strings {strings3:.0} vs x 1 {strings1:.0}: {:.0} ns per extra string",
        (strings3 - strings1) / 16.0
    );
    println!(
        "8 voices with vibrato {vib8:.0} vs without {strings1:.0}: {:+.0} %",
        100.0 * (vib8 / strings1 - 1.0)
    );
    println!(
        "6 sympathetic {sym6:.0} -> {:.0} ns each",
        (sym6 - idle) / 6.0
    );
    println!(
        "background Near {near:.0} ({:.2} ns per of 150 modes), Wide {wide:.0} ({:.2} ns per of 582)",
        (near - idle) / 150.0,
        (wide - idle) / 582.0
    );
    println!(
        "8 fretted {fretted:.0} vs open {strings1:.0}: {:+.0} ns per voice",
        (fretted - strings1) / 8.0
    );
}
