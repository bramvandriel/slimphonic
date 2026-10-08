//! Phantom partials (review C7): the quadratic term on the bridge force
//! into the board, absent from a soft note, present in a loud one.

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::analysis::{dtft_magnitude, peak_frequency};
use physmod_core::engine::Engine;
use physmod_core::instrument::Instrument;
use preset::Ev;

const FS: f64 = 48_000.0;

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-30).log10()
}

/// Peak bridge force (N) of the Grand's `key` at `vel`.
pub fn force_peak(key: u8, vel: u8) -> f64 {
    let inst = preset::preset_instrument("Concert Grand", &[], 256);
    let (spec, _) = inst.note_spec(key, f64::from(vel) / 127.0);
    let mut e = Engine::new(Instrument::engine_config(FS));
    e.note_on(&spec).unwrap();
    (0..(0.5 * FS) as usize)
        .map(|_| e.step().force.abs())
        .fold(0.0, f64::max)
}

fn render(key: u8, vel: u8, phantom: Option<f64>) -> Vec<f32> {
    let mut inst = preset::preset_instrument("Concert Grand", &[("Mechanics", 0.0)], 256);
    inst.set_budget_ns_at_48k(1e9);
    inst.set_phantom_gain(phantom.unwrap_or(0.0));
    let (l, r) = preset::render_events(&mut inst, &[(0.0, Ev::On(key, vel))], 1.5, 256);
    preset::mono(&l, &r)
}

/// The phantom contribution (the render with minus without) at the
/// partials' places, in dB re the note's fundamental, over 0.1-1.1 s; and
/// its loudness change re the note (LU).
pub fn phantom_level(key: u8, vel: u8, phantom: f64) -> (f64, f64) {
    let off = render(key, vel, None);
    let on = render(key, vel, Some(phantom));
    let diff: Vec<f32> = on.iter().zip(&off).map(|(a, b)| a - b).collect();
    let window = (0.1 * FS) as usize..(1.1 * FS) as usize;
    let inst = preset::preset_instrument("Concert Grand", &[], 256);
    let f0 = inst.note_spec(key, f64::from(vel) / 127.0).0.string.f0;
    let seg = |x: &[f32]| x[window.clone()].to_vec();
    let (note, d) = (seg(&off), seg(&diff));
    let p1 = dtft_magnitude(&note, peak_frequency(&note, FS, f0, 0.015), FS);
    let lines: f64 = (1..=24)
        .map(|p| {
            let f = peak_frequency(&d, FS, f0 * p as f64, 0.015);
            dtft_magnitude(&d, f, FS).powi(2)
        })
        .sum();
    let lu = common::loudness(&on[..19_200]) - common::loudness(&off[..19_200]);
    (db(lines.sqrt()) - db(p1), lu)
}

/// `cargo test --release --test phantom diag_phantom -- --ignored --nocapture`
#[test]
#[ignore]
fn diag_phantom() {
    for vel in [40u8, 100, 127] {
        println!(
            "Grand C4 v{vel}: bridge force peak {:.2} N",
            force_peak(60, vel)
        );
    }
    let gain: f64 = std::env::var("PHANTOM_G")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.001);
    for key in [48u8, 60, 72] {
        for vel in [40u8, 100, 127] {
            let (level, lu) = phantom_level(key, vel, gain);
            println!("Grand key {key} v{vel}: phantom lines {level:+.1} dB re p1, {lu:+.2} LU");
        }
    }
}

/// At ff the Grand's C4 carries the phantom lines at -28...-40 dB re its
/// fundamental (it carried none), at pp (v40) under -60 dB; none of it
/// changes the loudness by more than 0.3 LU at any register.
#[test]
fn phantom_partials_are_present_at_ff_and_absent_at_pp() {
    let gain = 0.0015;
    let (ff, _) = phantom_level(60, 127, gain);
    let (pp, _) = phantom_level(60, 40, gain);
    println!("Grand C4: phantom lines {ff:+.1} dB at v127, {pp:+.1} dB at v40");
    assert!((-40.0..=-28.0).contains(&ff), "v127: {ff:+.1} dB");
    assert!(pp <= -60.0, "v40: {pp:+.1} dB");
    for key in [48u8, 72] {
        let (_, lu) = phantom_level(key, 127, gain);
        assert!(lu.abs() <= 0.3, "key {key}: {lu:+.2} LU");
    }
}

/// The shipped gain is the one the test pins.
#[test]
fn the_shipped_phantom_gain_is_the_pinned_one() {
    let inst = Instrument::new();
    assert_eq!(inst.phantom_gain_now(), 0.0015);
}
