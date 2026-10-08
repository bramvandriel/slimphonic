//! The piano hammer's real speed (review C2): its bridge-force spectrum, the
//! Grand's brightness and its dynamic span.

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::analysis::{dtft_magnitude, peak_frequency};
use physmod_core::engine::Engine;
use physmod_core::instrument::Instrument;
use physmod_core::params;
use preset::Ev;

const FS: f64 = 48_000.0;

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-30).log10()
}

/// Bridge-force partial `p` re partial 1 (dB) of the Init Rounded hammer at
/// `key`, v100, in the 0.1 s window after 0.1 s.
pub fn force_partial(p: usize, key: u8, tier: f64) -> f64 {
    let mut inst = Instrument::new();
    inst.set_param_now(params::EXCITER, 2.0);
    inst.set_param_now(params::QUALITY, tier);
    inst.set_param_now(params::MECHANICS, 0.0);
    inst.activate(FS, 256);
    let (spec, _) = inst.note_spec(key, 100.0 / 127.0);
    let f0 = spec.string.f0;
    let mut engine = Engine::new(Instrument::engine_config(FS));
    engine.note_on(&spec).unwrap();
    let force: Vec<f32> = (0..(0.3 * FS) as usize)
        .map(|_| engine.step().force as f32)
        .collect();
    let seg = &force[(0.1 * FS) as usize..(0.2 * FS) as usize];
    let level = |q: usize| {
        let f = peak_frequency(seg, FS, f0 * q as f64, 0.015);
        db(dtft_magnitude(seg, f, FS))
    };
    level(p) - level(1)
}

/// The output's spectral centroid (Hz) in the 0.1 s from 0.1 s.
pub fn centroid(x: &[f32]) -> f64 {
    let seg = &x[(0.1 * FS) as usize..(0.1 * FS) as usize + 4096];
    let mut re = seg.to_vec();
    let mut im = vec![0.0f32; 4096];
    fft::fft_in_place(&mut re, &mut im);
    let (mut num, mut den) = (0.0, 0.0);
    for k in 1..2048 {
        let p = f64::from(re[k]).powi(2) + f64::from(im[k]).powi(2);
        num += k as f64 * FS / 4096.0 * p;
        den += p;
    }
    num / den
}

fn grand(key: u8, vel: u8, changes: &[(&str, f64)]) -> Vec<f32> {
    let mut inst = preset::preset_instrument("Concert Grand", changes, 256);
    inst.set_budget_ns_at_48k(1e9);
    let (l, r) = preset::render_events(&mut inst, &[(0.0, Ev::On(key, vel))], 1.0, 256);
    preset::mono(&l, &r)
}

/// `cargo test --release --test hammer_speed diag_hammer_speed -- --ignored --nocapture`
#[test]
#[ignore]
fn diag_hammer_speed() {
    for tier in [0.0, 1.0] {
        println!(
            "Init hammer A3 tier {tier}: bridge force p4 {:+.1} p8 {:+.1} p12 {:+.1} dB re p1",
            force_partial(4, 57, tier),
            force_partial(8, 57, tier),
            force_partial(12, 57, tier)
        );
    }
    for key in [48u8, 60, 72] {
        let l: Vec<f64> = [40u8, 64, 100, 127]
            .iter()
            .map(|&v| common::loudness(&grand(key, v, &[])[..19_200]))
            .collect();
        let c40 = centroid(&grand(key, 40, &[]));
        let c100 = centroid(&grand(key, 100, &[]));
        let c127 = centroid(&grand(key, 127, &[]));
        println!(
            "Grand key {key}: centroid v40 {c40:.0} v100 {c100:.0} v127 {c127:.0} Hz (127/40 {:.2}); \
             loudness v40/64/100/127 {:.1}/{:.1}/{:.1}/{:.1} LUFS, v40-v127 span {:.1} LU",
            c127 / c40,
            l[0],
            l[1],
            l[2],
            l[3],
            l[3] - l[0]
        );
    }
    // The Init A3 at v100 on each exciter, as loud as before.
    let mut line = String::new();
    for mechanics in [0.25, 0.0] {
        for tier in [0.0, 1.0] {
            let mut inst = Instrument::new();
            inst.set_param_now(params::EXCITER, 2.0);
            inst.set_param_now(params::QUALITY, tier);
            inst.set_param_now(params::MECHANICS, mechanics);
            inst.activate(FS, 256);
            let (l, _) = preset::render_events(&mut inst, &[(0.0, Ev::On(57, 100))], 0.6, 256);
            line += &format!(
                " [Mechanics {mechanics} tier {tier}: {:.2} LUFS]",
                common::loudness(&l[..19_200])
            );
        }
    }
    println!("Init hammer A3 v100:{line}");
}

/// The Init hammer strikes at a real speed: its bridge force keeps its
/// upper partials (partial 8 re the fundamental at A3 was -58 / -61 dB on
/// Eco / High at 0.35 m/s; -32 / -28 at 1.5), and the trim outside the
/// bridge solve keeps the note as loud as it was (-36.7 LUFS).
#[test]
fn the_hammer_keeps_its_upper_partials_at_the_init_level() {
    for tier in [0.0, 1.0] {
        let p8 = force_partial(8, 57, tier);
        println!("tier {tier}: bridge force partial 8 {p8:+.1} dB re partial 1");
        assert!(p8 > -40.0, "tier {tier}: {p8:.1} dB");
        let mut inst = Instrument::new();
        inst.set_param_now(params::EXCITER, 2.0);
        inst.set_param_now(params::QUALITY, tier);
        inst.activate(FS, 256);
        let (l, _) = preset::render_events(&mut inst, &[(0.0, Ev::On(57, 100))], 0.6, 256);
        let lufs = common::loudness(&l[..19_200]);
        assert!((lufs + 36.7).abs() <= 0.5, "tier {tier}: {lufs:.2} LUFS");
    }
}
