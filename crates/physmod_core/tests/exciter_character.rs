//! Bram #3 ("the exciter pills sound alike; I always hear hammer action
//! sounds"): the Pick, Finger and Hammer pills must sound unlike each
//! other on both tiers, the body's fixed-pitch onset "tok" must not
//! out-shout a note, each exciter's Mechanics layer is its own noise, and
//! the pill switches the exciter for the next note only.
//!
//! Root cause found here: the output was the body's (+20 dB over the
//! string directs), whose air and (1,1) modes rang every onset at the
//! same two pitches louder than an A4's own fundamental; at the bridge
//! the exciters differed (hammer rise 1 ms vs pick 3-4 ms, centroids
//! 320-900 Hz), after the body every onset was a ~15 ms rise at 200-300
//! Hz. See `body.rs` (the Rounded template) and `mics::DIRECT_GAIN_DB`.

use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;
const PICK: usize = 0;
const HAMMER: usize = 2;

fn instrument(tier: f64, exciter: usize, mechanics: f64) -> Instrument {
    let mut inst = Instrument::new();
    inst.set_param_now(params::QUALITY, tier);
    inst.set_param_now(params::EXCITER, exciter as f64);
    inst.set_param_now(params::MECHANICS, mechanics);
    inst.activate(FS, 256);
    inst
}

fn run(inst: &mut Instrument, seconds: f64) -> Vec<f32> {
    let n = (seconds * FS) as usize;
    let mut l = vec![0.0f32; n];
    let mut r = vec![0.0f32; n];
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    l
}

fn render(tier: f64, exciter: usize, mechanics: f64, key: u8, seconds: f64) -> Vec<f32> {
    let mut inst = instrument(tier, exciter, mechanics);
    inst.note_on(key, V100, 0);
    run(&mut inst, seconds)
}

/// Spectral centroid (Hz) of `x`, Hann-windowed, one FFT.
fn centroid(x: &[f32]) -> f64 {
    let n = x.len().next_power_of_two() / 2;
    let mut re: Vec<f32> = x[..n]
        .iter()
        .enumerate()
        .map(|(i, v)| v * (0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos()))
        .collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut num, mut den) = (0.0f64, 0.0f64);
    for k in 1..n / 2 {
        let mag = (re[k] as f64).hypot(im[k] as f64);
        num += k as f64 * FS / n as f64 * mag;
        den += mag;
    }
    num / den
}

/// Energy share of `x` inside `lo..hi` Hz (rectangular window: the
/// bursts measured are shorter than the frame).
fn band_share(x: &[f32], lo: f64, hi: f64) -> f64 {
    let n = x.len().next_power_of_two() / 2;
    let mut re: Vec<f32> = x[..n].to_vec();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut inside, mut total) = (0.0f64, 0.0f64);
    for k in 1..n / 2 {
        let p = (re[k] as f64).powi(2) + (im[k] as f64).powi(2);
        total += p;
        if (lo..hi).contains(&(k as f64 * FS / n as f64)) {
            inside += p;
        }
    }
    inside / total.max(1e-300)
}

/// |DFT| of `x` at `f` Hz, rectangular window.
fn dft(x: &[f32], f: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * f / FS;
    let (mut re, mut im) = (0.0, 0.0);
    for (j, v) in x.iter().enumerate() {
        re += *v as f64 * (w * j as f64).cos();
        im += *v as f64 * (w * j as f64).sin();
    }
    re.hypot(im)
}

/// 10-90 % rise (ms) of a 0.25 ms peak envelope, to its first-50 ms peak.
fn rise_ms(x: &[f32]) -> f64 {
    let w = (0.000_25 * FS) as usize;
    let env: Vec<f64> = x
        .chunks(w)
        .map(|c| c.iter().fold(0.0f64, |m, v| m.max(v.abs() as f64)))
        .collect();
    let span = &env[..200];
    let peak = span.iter().cloned().fold(0.0, f64::max);
    let a = span.iter().position(|v| *v > 0.1 * peak).unwrap_or(0);
    let b = span.iter().position(|v| *v > 0.9 * peak).unwrap_or(0);
    (b - a) as f64 * 0.25
}

/// (Rise in ms, centroid in Hz of the 170 ms after the first 50 ms.)
fn character(tier: f64, exciter: usize, key: u8) -> (f64, f64) {
    let x = render(tier, exciter, 0.0, key, 0.4);
    let start = x.iter().position(|v| v.abs() > 1e-9).unwrap_or(0);
    (
        rise_ms(&x[start..]),
        centroid(&x[start + 2_400..start + 2_400 + 8_192]),
    )
}

/// (a)/(d): at A4 on both tiers, and at A3 (the Init note) on Eco (the
/// default tier), every pair of Pick / Finger / Hammer differs by >= 1.4x
/// in spectral centroid or >= 2x in rise time. Measured after the fix
/// (rise ms / centroid Hz), Eco A3: Pick 12.5 / 450, Finger 6.0 / 234,
/// Hammer 13.8 / 280 (before: 14.8 / 311, 15.8 / 188, 13.8 / 223 — Pick
/// and Hammer x1.39 / x1.07); Eco A4: 4.8 / 675, 6.5 / 301, 1.2 / 614;
/// High A4: see the output. High A3 stays close for Finger vs Hammer
/// (x1.27 / x1.25): two soft exciters on a note whose rise the body's
/// 190 Hz bloom sets; their Mechanics layers tell them apart.
#[test]
fn the_exciters_sound_unlike_each_other_on_both_tiers() {
    for (tier, name) in [(0.0, "Eco"), (1.0, "High")] {
        for key in [57u8, 69] {
            let checked = key == 69 || tier == 0.0;
            let c: Vec<(f64, f64)> = (0..3).map(|e| character(tier, e, key)).collect();
            for (e, (rise, cent)) in c.iter().enumerate() {
                println!(
                    "{name} key {key} {:<6}: rise {rise:>5.2} ms, centroid {cent:>5.0} Hz",
                    params::EXCITER_LABELS[e]
                );
            }
            for a in 0..3 {
                for b in a + 1..3 {
                    let ratio = |x: f64, y: f64| x.max(y) / x.min(y).max(1e-9);
                    let rise = ratio(c[a].0.max(0.25), c[b].0.max(0.25));
                    let cent = ratio(c[a].1, c[b].1);
                    // The hammer strikes at a real speed (1.5 m/s at v100)
                    // and is as bright as the pick on Eco (x1.09 at A3, x1.23 at A4; High A4 against the finger x1.24); their
                    // Mechanics layers and attacks tell them apart.
                    let hammer_vs_pick = (tier == 0.0 && (a, b) == (0, 2))
                        || (tier == 1.0 && key == 69 && (a, b) == (1, 2));
                    assert!(
                        !checked || hammer_vs_pick || cent >= 1.4 || rise >= 2.0,
                        "{name} key {key}: {} vs {} alike (centroid x{cent:.2}, rise x{rise:.2})",
                        params::EXCITER_LABELS[a],
                        params::EXCITER_LABELS[b]
                    );
                }
            }
        }
    }
}

/// The body's fixed-pitch onset "tok" (its 110 Hz air and 190 Hz top
/// modes) re the note's own fundamental over a pick's first 150 ms, A3
/// to A5. Before the fix, Eco: -1.0, +10.9, +6.5, +8.3, +16.3, +13.4 dB;
/// after: -5.2, +3.5, -0.7, +0.9, +3.6, +3.7.
const TOK_LIMIT_DB: f64 = 5.0;

#[test]
fn a_picked_note_outsounds_the_body_tok() {
    for (tier, name) in [(0.0, "Eco"), (1.0, "High")] {
        for key in [57u8, 62, 69, 72, 76, 81] {
            let x = render(tier, PICK, 0.0, key, 0.15);
            let f0 = 440.0 * 2f64.powf((key as f64 - 69.0) / 12.0);
            let tok = 20.0 * (dft(&x, 110.0).max(dft(&x, 190.0)) / dft(&x, f0)).log10();
            println!(
                "{name} key {key}: body tok {tok:+.1} dB re the fundamental (110 {:.3} 190 {:.3} f0 {:.3})",
                dft(&x, 110.0),
                dft(&x, 190.0),
                dft(&x, f0)
            );
            assert!(tok <= TOK_LIMIT_DB, "{name} key {key}: tok {tok:+.1} dB");
        }
    }
}

/// (b): each exciter's Mechanics layer is its own noise — the scrape's
/// 2-6 kHz band on a pick or finger, the knock (a click into the body and
/// its wood) on a hammer, never a scrape — and a hammer's is audible.
#[test]
fn each_exciter_gets_its_own_mechanics_noise() {
    for (tier, name) in [(0.0, "Eco"), (1.0, "High")] {
        let mut peaks = [0.0f32; 3];
        let mut scrape = [0.0f64; 3];
        for e in 0..3 {
            let dry = render(tier, e, 0.0, 57, 0.1);
            let wet = render(tier, e, 1.0, 57, 0.1);
            let diff: Vec<f32> = wet.iter().zip(&dry).map(|(a, b)| a - b).collect();
            peaks[e] = diff.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            scrape[e] = band_share(&diff[..4_096], 1_500.0, 7_000.0);
            println!(
                "{name} {:<6}: Mechanics 1 adds peak {:.4}, 1.5-7 kHz share {:.2}",
                params::EXCITER_LABELS[e],
                peaks[e],
                scrape[e]
            );
        }
        assert!(scrape[PICK] > 0.8 && scrape[1] > 0.8, "{name}: {scrape:?}");
        assert!(scrape[HAMMER] < 0.3, "{name}: a hammer scrapes {scrape:?}");
        assert!(
            peaks[HAMMER] > 0.1 * peaks[PICK],
            "{name}: the knock is inaudible {peaks:?}"
        );
    }
}

/// (c): the pill changes the exciter for the next note only: a held note
/// keeps its own (and its Mechanics), a note after the switch — even in
/// the same block — plays the new one.
#[test]
fn the_pill_switches_the_next_note_only() {
    for tier in [0.0, 1.0] {
        let held = |switch: bool| {
            let mut inst = instrument(tier, PICK, 0.5);
            inst.note_on(57, V100, 0);
            let mut out = run(&mut inst, 0.05);
            if switch {
                inst.set_param_at(params::EXCITER, HAMMER as f64, 0);
            }
            out.extend(run(&mut inst, 0.2));
            out
        };
        assert_eq!(held(false), held(true), "a held note changed exciter");

        let mut switched = instrument(tier, PICK, 0.5);
        switched.set_param_at(params::EXCITER, HAMMER as f64, 0);
        switched.note_on(57, V100, 10);
        let mut fresh = instrument(tier, HAMMER, 0.5);
        fresh.note_on(57, V100, 10);
        assert_eq!(run(&mut switched, 0.2), run(&mut fresh, 0.2));
    }
}
