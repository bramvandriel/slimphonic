//! The damper's landing is a faint touch, not a knock (plan 20261007.
//! LuthierReview B1): the release transient re the note's attack, at every
//! Release and every mic distance, and how fast the note stops.

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;
const KEY: u8 = 57;
const OFF_S: f64 = 1.0;
const LENGTH_S: f64 = 4.0;
/// Mic distance travels: inside, close, far.
const ZONES: [(&str, f64); 3] = [("inside", 0.15), ("close", 0.45), ("far", 0.85)];

fn render(exciter: usize, release: f64, travel: f64, sustain: bool, velocity: f64) -> Vec<f32> {
    let mut inst = Instrument::new();
    inst.set_param_now(params::EXCITER, exciter as f64);
    inst.set_param_now(params::RELEASE, release);
    for (name, v) in [("Mic 1 distance", travel), ("Mic 2 distance", travel)] {
        inst.set_param_now(preset::param_id(name), v);
    }
    inst.set_param_now(params::SUSTAIN, if sustain { 1.0 } else { 0.0 });
    inst.activate(FS, 256);
    let off = (OFF_S * FS) as usize;
    let n = (LENGTH_S * FS) as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for (b, (cl, cr)) in l.chunks_mut(256).zip(r.chunks_mut(256)).enumerate() {
        let span = b * 256..(b + 1) * 256;
        if b == 0 {
            inst.note_on(KEY, velocity, 0);
        }
        if span.contains(&off) {
            inst.note_off(KEY, (off - span.start) as u32);
        }
        inst.process(cl, cr);
    }
    preset::mono(&l, &r)
}

fn peak(x: &[f32]) -> f64 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}

pub struct Release {
    /// Peak within 150 ms after the key-off, re the attack's peak (dB).
    pub peak_db: f64,
    /// RMS of the 150 ms after the key-off, re the 40 ms before it (dB).
    pub rms_db: f64,
    /// Seconds from the key-off until the 20 ms RMS (from 60 ms on, past
    /// the landing) is 20 dB under the level just before it.
    pub t20_s: f64,
    /// What the damper added or removed in the 40 ms after the key-off
    /// (the damped render minus the sustained one), peak, re the sustained
    /// note's peak in the 40 ms before (dB): the landing plus the first
    /// of the damping.
    pub delta_db: f64,
    /// The landing alone: a note struck at velocity 1 (so there is hardly
    /// a note to hear), damped minus sustained, peak in the 150 ms after
    /// the key-off, re the v100 note's attack peak (dB).
    pub thump_db: f64,
}

pub fn measure(exciter: usize, release: f64, travel: f64) -> Release {
    let x = render(exciter, release, travel, false, V100);
    let held = render(exciter, release, travel, true, V100);
    let off = (OFF_S * FS) as usize;
    let ms = |t: f64| (t * 1e-3 * FS) as usize;
    let attack = peak(&x[..ms(100.0)]);
    let before = rms(&x[off - ms(40.0)..off]);
    let after = &x[off..off + ms(150.0)];
    let mut t20 = LENGTH_S - OFF_S;
    let mut i = off + ms(60.0);
    while i + ms(20.0) < x.len() {
        if db(rms(&x[i..i + ms(20.0)]) / before) < -20.0 {
            t20 = (i - off) as f64 / FS;
            break;
        }
        i += ms(5.0);
    }
    Release {
        peak_db: db(peak(after) / attack),
        rms_db: db(rms(after) / before),
        t20_s: t20,
        thump_db: {
            let soft = render(exciter, release, travel, false, 1.0 / 127.0);
            let soft_held = render(exciter, release, travel, true, 1.0 / 127.0);
            let diff: Vec<f32> = soft[off..off + ms(150.0)]
                .iter()
                .zip(&soft_held[off..])
                .map(|(a, b)| a - b)
                .collect();
            db(peak(&diff) / attack)
        },
        delta_db: {
            let diff: Vec<f32> = after.iter().zip(&held[off..]).map(|(a, b)| a - b).collect();
            db(peak(&diff) / peak(&held[off - ms(40.0)..off]))
        },
    }
}

/// `cargo test --release --test damper_release -- --ignored --nocapture`
#[test]
#[ignore]
fn diag_damper_release() {
    for (name, exciter) in [("Hammer", 2usize), ("Finger", 1)] {
        for release in [0.0, 0.5, 1.0] {
            let cells: Vec<String> = ZONES
                .iter()
                .map(|&(z, t)| {
                    let m = measure(exciter, release, t);
                    format!(
                        "{z} peak {:+.1} rms {:+.1} t20 {:.2}s thump {:+.1}",
                        m.peak_db, m.rms_db, m.t20_s, m.thump_db
                    )
                })
                .collect();
            println!("{name} Release {release}: {}", cells.join(" | "));
        }
    }
}

/// Before the landing was capped (inside mic, Init, A3 v100, off at 1 s):
/// the time to fall 20 dB, per exciter and Release 0 / 0.5 / 1.
const OLD_T20_S: [(usize, [f64; 3]); 2] = [(2, [0.15, 0.17, 0.18]), (1, [0.16, 0.19, 0.20])];

#[test]
fn the_damper_lands_softly_and_still_stops_the_note() {
    for (exciter, old) in OLD_T20_S {
        for (release, old_t20) in [0.0, 0.5, 1.0].into_iter().zip(old) {
            for (zone, travel) in [ZONES[0], ZONES[2]] {
                let m = measure(exciter, release, travel);
                let what = format!("exciter {exciter} Release {release} {zone}");
                // At most the note's own level (the attack is ~20 dB over
                // the note at the key-off), whatever Release says.
                assert!(
                    m.peak_db <= -19.0,
                    "{what}: peak {:+.1} dB re the attack",
                    m.peak_db
                );
                // The landing alone (a note struck at v1): it was +5 dB
                // at Release 1 with the full-strength pad.
                assert!(m.thump_db <= -24.0, "{what}: thump {:+.1} dB", m.thump_db);
                // 20 % + one 5 ms step of the measurement.
                assert!(
                    (m.t20_s - old_t20).abs() <= 0.2 * old_t20 + 0.005,
                    "{what}: stops in {:.3} s, was {old_t20}",
                    m.t20_s
                );
            }
        }
    }
}

/// The A3 fundamental's level (dB re its level at the key-off) every
/// 25 ms after the key-off, on the string's bridge force.
#[test]
#[ignore]
fn diag_damper_fundamental() {
    use physmod_core::analysis::band_envelope_db;
    use physmod_core::engine::Engine;
    for release in [0.0, 0.5, 1.0] {
        let mut inst = Instrument::new();
        inst.set_param_now(params::RELEASE, release);
        let (spec, _) = inst.note_spec(57, V100);
        let mut e = Engine::new(Instrument::engine_config(FS));
        let voice = e.note_on(&spec).unwrap();
        let off = (0.5 * FS) as usize;
        let x: Vec<f32> = (0..(1.5 * FS) as usize)
            .map(|i| {
                if i == off {
                    e.note_off(voice);
                    e.press_damper(voice);
                }
                e.step().force as f32
            })
            .collect();
        let env = band_envelope_db(&x, FS, 220.0, 0.02, 0.005);
        let at = |t: f64| {
            env.iter()
                .find(|(tt, _)| *tt >= t)
                .map(|p| p.1)
                .unwrap_or(f64::NAN)
        };
        let base = at(0.5);
        let cells: Vec<String> = (0..12)
            .map(|i| format!("{:.0}", at(0.5 + 0.025 * i as f64) - base))
            .collect();
        println!("Release {release}: {}", cells.join(" "));
    }
}
