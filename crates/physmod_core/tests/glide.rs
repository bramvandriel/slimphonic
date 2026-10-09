//! Tension modulation (review C8): a hard-struck string sounds sharp and
//! settles as the swing dies.

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::analysis::peak_frequency;
use preset::Ev;

const FS: f64 = 48_000.0;

/// The ringing power of the voice at `times` (s) after note-on.
pub fn ring_track(key: u8, vel: u8, times: &[f64]) -> Vec<f64> {
    let mut inst = preset::preset_instrument("Concert Grand", &[("Mechanics", 0.0)], 32);
    inst.set_budget_ns_at_48k(1e9);
    inst.note_on(key, f64::from(vel) / 127.0, 0);
    let mut out = Vec::new();
    let (mut l, mut r) = (vec![0.0f32; 32], vec![0.0f32; 32]);
    let mut t = 0usize;
    for &at in times {
        let target = (at * FS) as usize;
        while t < target {
            inst.process(&mut l, &mut r);
            t += 32;
        }
        out.push(inst.ring_power_of_voice(0));
    }
    out
}

fn render(key: u8, vel: u8, scale: f64) -> Vec<f32> {
    let mut inst = preset::preset_instrument("Concert Grand", &[("Mechanics", 0.0)], 256);
    inst.set_budget_ns_at_48k(1e9);
    inst.set_glide_scale(scale);
    let (l, r) = preset::render_events(&mut inst, &[(0.0, Ev::On(key, vel))], 3.0, 256);
    preset::mono(&l, &r)
}

/// The pitch (cents) the glide adds at `times`: the fundamental's peak in
/// a 0.2 s window around each, against the same render without the glide.
pub fn glide_cents(key: u8, vel: u8, times: &[f64]) -> Vec<f64> {
    let (on, off) = (render(key, vel, 1.0), render(key, vel, 0.0));
    let f0 = {
        let inst = preset::preset_instrument("Concert Grand", &[], 256);
        inst.note_spec(key, f64::from(vel) / 127.0).0.string.f0
    };
    times
        .iter()
        .map(|&t| {
            let from = ((t - 0.1).max(0.0) * FS) as usize;
            let seg = |x: &[f32]| x[from..from + (0.2 * FS) as usize].to_vec();
            let (a, b) = (seg(&on), seg(&off));
            let fa = peak_frequency(&a, FS, f0, 0.01);
            let fb = peak_frequency(&b, FS, f0, 0.01);
            1200.0 * (fa / fb).log2()
        })
        .collect()
}

/// `cargo test --release --test glide diag_glide -- --ignored --nocapture`
#[test]
#[ignore = "diag: cargo test --release -p physmod_core --test glide diag_glide -- --ignored --nocapture"]
fn diag_glide() {
    let times = [0.05, 0.1, 0.2, 0.4, 0.8, 1.5, 2.5];
    for vel in [40u8, 100, 127] {
        let ring = ring_track(60, vel, &times);
        let line: Vec<String> = ring.iter().map(|r| format!("{r:.3e}")).collect();
        println!(
            "Grand C4 v{vel}: ring power at {times:?}: {}",
            line.join(" ")
        );
        let cents = glide_cents(60, vel, &times);
        let line: Vec<String> = cents.iter().map(|c| format!("{c:+.2}")).collect();
        println!("Grand C4 v{vel}: glide {} ct", line.join(" "));
    }
}

/// At ff the Grand's C4 is sharp by 3-6 ct in its first 0.2 s and settles
/// with its swing (a third of it by 1.5 s); at v40 it moves 0.5 ct at most.
#[test]
fn a_hard_struck_string_glides_down_from_sharp() {
    let times = [0.1, 0.4, 1.5];
    let ff = glide_cents(60, 127, &times);
    let pp = glide_cents(60, 40, &times);
    println!("Grand C4 glide: v127 {ff:+.2?} ct, v40 {pp:+.2?} ct");
    assert!((3.0..=6.0).contains(&ff[0]), "v127 at 0.1 s: {:+.2}", ff[0]);
    assert!(ff[1] < ff[0] && ff[2] < ff[0] / 3.0, "{ff:?}");
    assert!(pp.iter().all(|c| c.abs() <= 0.5), "v40: {pp:?}");
}

/// ns per host sample of 16 held Grand notes, with the glide and without.
#[test]
#[ignore = "diag: cargo test --release -p physmod_core --test glide diag_glide_cost -- --ignored --nocapture"]
fn diag_glide_cost() {
    let run = |scale: f64| {
        let mut inst = preset::preset_instrument("Concert Grand", &[("Mechanics", 0.0)], 256);
        inst.set_budget_ns_at_48k(1e9);
        inst.set_glide_scale(scale);
        for k in 0..16u8 {
            inst.note_on(40 + 3 * k, 0.8, 0);
        }
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        for _ in 0..40 {
            inst.process(&mut l, &mut r);
        }
        let start = std::time::Instant::now();
        for _ in 0..400 {
            inst.process(&mut l, &mut r);
        }
        start.elapsed().as_nanos() as f64 / (400.0 * 256.0)
    };
    let (mut with, mut without) = (f64::MAX, f64::MAX);
    for _ in 0..5 {
        with = with.min(run(1.0));
        without = without.min(run(0.0));
    }
    println!("16 held Grand notes: {with:.0} ns/sample with the glide, {without:.0} without");
}
