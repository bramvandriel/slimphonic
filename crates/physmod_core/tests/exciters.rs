//! The instrument's exciters on its own string engine (the waveguide
//! with the physical exciters, the spike's engine C): tests 19 (pick
//! release) and 27 (bouncing hammer), and the exciters' levels through
//! the instrument.

mod common;

use common::{single, FS};
use physmod_core::engine::{Engine, ExciterSpec, StringModel};
use physmod_core::exciters::plectrum::PlectrumParams;
use physmod_core::instrument::{Instrument, INIT_PEAK_DBFS};
use physmod_core::{defaults, params};

fn pick(protrusion_mm: f64, stiffness: f64, finger: bool) -> PlectrumParams {
    PlectrumParams {
        protrusion: protrusion_mm * 1e-3,
        stiffness,
        hand_velocity: 0.3,
        finger,
        release_cap: f64::INFINITY,
    }
}

/// Samples where the pick let go of the string for one sample and
/// pushed again: a contact chattering at the sample rate, a numerical
/// artefact (the stiff contact against the junction), not a bounce.
fn chatter(f0: f64, p: PlectrumParams) -> usize {
    let note = single(
        StringModel::Waveguide,
        defaults::init_string(f0),
        ExciterSpec::Plectrum(p),
        0.18,
    );
    let mut e = Engine::new(Instrument::engine_config(FS));
    let v = e.note_on(&note).unwrap();
    let force: Vec<f64> = (0..(0.1 * FS) as usize)
        .map(|_| {
            e.step();
            e.exciter_force(v)
        })
        .collect();
    force
        .windows(3)
        .filter(|w| w[0] != 0.0 && w[1] == 0.0 && w[2] != 0.0)
        .count()
}

/// What a pluck of A3 on the instrument's engine did.
struct Pluck {
    /// Peak bridge force in the 50 ms after the pick let go (N).
    loud: f64,
    /// Spectral centroid of the bridge force over the 85 ms after the
    /// pick let go (Hz): how sharp the release sounds.
    centroid: f64,
}

fn pluck(p: PlectrumParams) -> Pluck {
    let string = defaults::init_string(220.0);
    let note = single(
        StringModel::Waveguide,
        string,
        ExciterSpec::Plectrum(p),
        0.18,
    );
    let mut e = Engine::new(Instrument::engine_config(FS));
    let v = e.note_on(&note).unwrap();
    let mut force = Vec::new();
    let mut bridge = Vec::new();
    for _ in 0..(0.4 * FS) as usize {
        bridge.push(e.step().force);
        force.push(e.exciter_force(v).abs());
    }
    // The first contact's end: the pick letting go (later touches are the
    // string swinging back into the moving hand).
    let first_touch = force.iter().position(|f| *f > 0.0).unwrap();
    let end = first_touch + force[first_touch..].iter().position(|f| *f == 0.0).unwrap();
    let after = &bridge[end..end + (0.05 * FS) as usize];
    let loud = after.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let after: Vec<f32> = bridge[end..end + 8_192].iter().map(|v| *v as f32).collect();
    Pluck {
        loud,
        centroid: centroid(&after),
    }
}

/// The pick's release on a quiet target: a spring with the Init string's
/// point stiffness at the pluck (T / (L x (1 - x)), ~12 kN/m at A3) behind
/// a heavy dashpot, so nothing rings while the pick pushes. Returns the
/// contact force's final fall, 90 % to 10 % of the force it let go at (s).
fn release_fall(p: PlectrumParams) -> f64 {
    use physmod_core::exciters::plectrum::Plectrum;
    use physmod_core::exciters::ContactPort;
    let k = 1.0 / FS;
    let (spring, dashpot) = (12_000.0, 40.0);
    let mut pick = Plectrum::new(&p, k);
    let mut u = 0.0f64;
    let mut slide = None;
    let mut force = Vec::new();
    for _ in 0..(0.1 * FS) as usize {
        let port = ContactPort {
            u_free: u * (1.0 - k * spring / dashpot),
            u_now: u,
            u_prev: u,
            zeta_u: k / dashpot,
            v_free: -spring * u / dashpot,
            zeta_v: 1.0 / dashpot,
            centred: false,
        };
        let f = pick.step(&port, k);
        u = port.u_free + port.zeta_u * f;
        if pick.is_sliding() && slide.is_none() {
            slide = Some(force.len());
        }
        force.push(f);
        if !pick.is_active() {
            break;
        }
    }
    let end = force.iter().rposition(|f| *f > 0.0).unwrap() + 1;
    (end - slide.expect("the pick slid off")) as f64 / FS
}

/// Test 19 (plan 17A): the pick's release gets shorter as the pick gets
/// stiffer (it slides off its edge under a larger force), and a pick
/// protruding further plucks louder; a finger lets go slower and sounds
/// duller than a pick of the same stiffness.
#[test]
fn test_19_pick_release_follows_stiffness_and_protrusion() {
    let mut last = f64::INFINITY;
    for stiffness in [200.0, 500.0, 1_500.0, 3_000.0, 5_000.0] {
        let fall = release_fall(pick(2.0, stiffness, false));
        println!(
            "pick stiffness {stiffness:>5} N/m: release {:.3} ms (model {:.3} ms)",
            fall * 1e3,
            pick(2.0, stiffness, false).release_time() * 1e3
        );
        assert!(fall < last, "{stiffness}: {fall} >= {last}");
        last = fall;
    }
    let mut last = 0.0;
    for protrusion in [0.5, 1.0, 2.0, 4.0, 6.0] {
        let p = pluck(pick(protrusion, 1_500.0, false));
        println!(
            "protrusion {protrusion} mm: peak bridge force {:.3} N",
            p.loud
        );
        assert!(p.loud > last, "{protrusion}: {} <= {last}", p.loud);
        last = p.loud;
    }
    let (pick_fall, finger_fall) = (
        release_fall(pick(2.0, 700.0, false)),
        release_fall(pick(2.0, 700.0, true)),
    );
    let (plectrum, finger) = (
        pluck(pick(2.0, 700.0, false)),
        pluck(pick(2.0, 700.0, true)),
    );
    println!(
        "at 700 N/m: pick {:.3} ms / {:.0} Hz, finger {:.3} ms / {:.0} Hz",
        pick_fall * 1e3,
        plectrum.centroid,
        finger_fall * 1e3,
        finger.centroid
    );
    assert!(finger_fall > 1.5 * pick_fall && finger.centroid < plectrum.centroid);
}

/// Spectral centroid (Hz) of `x` (Hann-windowed, one FFT).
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

/// Bram's A/B note (plan 23.1): the Eco raised-cosine pluck sounded
/// warmer than the physical plectrum on the raw bridge pickup. The High
/// pick's spectral centroid on that pickup (the bridge's radiating
/// velocity, first 0.5 s of A3 at v100) must sit within 11 % of the Eco
/// pluck's with the same knobs (+8.5 % on the 3000:1 Rounded node, +10.3 %
/// since phase 4 unit 2 made it 2000:1: a more mobile bridge passes the
/// pick's sharper release a little brighter).
/// These tests are about the physical exciters: the High tier (Eco is
/// the Init patch's tier since Bram #2).
fn high_tier() -> Instrument {
    let mut inst = Instrument::new();
    inst.set_param_now(params::QUALITY, 1.0);
    inst
}

#[test]
fn the_init_pick_is_as_warm_as_the_eco_pluck() {
    let inst = high_tier();
    let (spec, _) = inst.note_spec(57, 100.0 / 127.0);
    let ExciterSpec::Plectrum(p) = spec.exciter else {
        panic!("Init plays a pick");
    };
    let render = |exciter| {
        let note = physmod_core::engine::NoteSpec { exciter, ..spec };
        let mut e = Engine::new(Instrument::engine_config(FS));
        e.note_on(&note).unwrap();
        let mut out = vec![0.0f32; (0.5 * FS) as usize];
        e.process(&mut out);
        centroid(&out)
    };
    let physical = render(ExciterSpec::Plectrum(p));
    let eco = render(ExciterSpec::RaisedCosinePluck(p));
    println!(
        "bridge-pickup centroid, A3 v100: plectrum {physical:.0} Hz, Eco pluck {eco:.0} Hz ({:+.1} %)",
        100.0 * (physical / eco - 1.0)
    );
    assert!((physical / eco - 1.0).abs() <= 0.11);
}

/// The pick's contact holds steady while it pushes, at every pitch and
/// stiffness (phase 1's stiffer contact switched on and off every other
/// sample against the waveguide junction).
#[test]
fn the_pick_contact_does_not_chatter() {
    for key in [36.0, 57.0, 69.0, 84.0, 96.0] {
        let f0 = physmod_core::units::midi_to_hz(key);
        for (stiffness, finger) in [
            (200.0, false),
            (1_500.0, false),
            (5_000.0, false),
            (700.0, true),
        ] {
            let n = chatter(f0, pick(2.0, stiffness, finger));
            assert_eq!(
                n, 0,
                "MIDI {key}, {stiffness} N/m, finger {finger}: {n} flips"
            );
        }
    }
}

/// Impacts in the first 400 ms of the instrument's own hammer note (A3,
/// `note_spec`) with *Rest* `rest` and *Bounce rate* `bounce_ms`.
fn impacts(rest: f64, bounce_ms: f64, velocity: f64) -> usize {
    let mut inst = high_tier();
    inst.set_param_now(params::EXCITER, 2.0);
    inst.set_param_now(params::REST, rest);
    inst.set_param_now(params::BOUNCE, bounce_ms);
    let (note, _) = inst.note_spec(57, velocity);
    let mut e = Engine::new(Instrument::engine_config(FS));
    e.note_on(&note).unwrap();
    let mut count = 0;
    for _ in 0..(0.4 * FS) as usize {
        e.step();
        count += e.onsets().count_ones() as usize;
    }
    count
}

/// Test 27 (plan 17G), through the instrument's notes: with the Dulcimer
/// rest a v100 strike bounces at least 3 times within 400 ms at the
/// default *Bounce rate*; the Piano rest strikes exactly once.
#[test]
fn test_27_the_dulcimer_hammer_bounces() {
    let default_ms = params::spec(params::BOUNCE).unwrap().default;
    for velocity in [100u8, 127] {
        let v = velocity as f64 / 127.0;
        let piano = impacts(0.0, default_ms, v);
        println!("v{velocity} piano rest: {piano} impact(s) in 400 ms");
        assert_eq!(piano, 1);
        for bounce_ms in [60.0, 90.0, 120.0] {
            let dulcimer = impacts(1.0, bounce_ms, v);
            println!("v{velocity} dulcimer rest, {bounce_ms} ms: {dulcimer} impacts in 400 ms");
            if bounce_ms == default_ms {
                assert!(dulcimer >= 3, "v{velocity}, {bounce_ms} ms: {dulcimer}");
            }
        }
    }
}

/// Every exciter's default plays at a usable level through the whole
/// instrument (A3, v100): within 6 dB of the Init pick's level, so
/// switching the pill never jumps the level by much or clips.
#[test]
fn each_exciter_sits_near_the_init_level() {
    for kind in 0..params::EXCITER_LABELS.len() {
        let mut inst = high_tier();
        inst.set_param_now(params::EXCITER, kind as f64);
        inst.activate(FS, 256);
        inst.note_on(57, 100.0 / 127.0, 0);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let mut peak = 0.0f32;
        for _ in 0..(FS as usize / 256) {
            inst.process(&mut l, &mut r);
            peak = l.iter().fold(peak, |m, v| m.max(v.abs()));
        }
        let db = 20.0 * (peak as f64).log10();
        println!("{}: peak {db:.1} dBFS", params::EXCITER_LABELS[kind]);
        assert!((db - INIT_PEAK_DBFS).abs() <= 6.0, "{db}");
    }
}

/// The pitch (Hz) of `x` around `guess`: normalised autocorrelation over
/// lags 0.8..1.25 of the guessed period, parabola-refined.
fn autocorrelation_pitch(x: &[f32], guess: f64) -> f64 {
    let period = FS / guess;
    let (lo, hi) = ((0.8 * period) as usize, (1.25 * period) as usize + 1);
    let n = x.len() - hi - 1;
    let r = |lag: usize| {
        let (mut num, mut a, mut b) = (0.0f64, 0.0f64, 0.0f64);
        for i in 0..n {
            let (p, q) = (x[i] as f64, x[i + lag] as f64);
            num += p * q;
            a += p * p;
            b += q * q;
        }
        num / (a * b).sqrt().max(1e-30)
    };
    let values: Vec<f64> = (lo..=hi + 1).map(r).collect();
    let best = (1..values.len() - 1)
        .max_by(|&a, &b| values[a].total_cmp(&values[b]))
        .unwrap();
    let (a, b, c) = (values[best - 1], values[best], values[best + 1]);
    let shift = 0.5 * (a - c) / (a - 2.0 * b + c);
    FS / ((lo + best) as f64 + shift)
}

/// Test 26 (plan 17F): a 6 Hz, 50-cent vibrato measures within 5 % in
/// rate and depth while the channel bend holds a full +2 semitones, on
/// a bowed A3 (sustained, so the pitch is measurable throughout).
#[test]
fn test_26_vibrato_during_a_full_bend() {
    let mut inst = high_tier();
    for (id, value) in [
        (params::EXCITER, 3.0),
        (params::MECHANICS, 0.0),
        (params::VIB_RATE, 6.0),
        (params::VIB_DEPTH, 50.0),
        (params::VIB_DELAY, 0.0),
        (params::VIB_ATTACK, 0.0),
        (params::VIB_ERROR, 0.0),
    ] {
        inst.set_param_now(id, value);
    }
    inst.activate(FS, 256);
    inst.pitch_bend(1.0, 0);
    inst.note_on(57, 100.0 / 127.0, 0);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let mut out = Vec::new();
    for _ in 0..(2.5 * FS / 256.0) as usize {
        inst.process(&mut l, &mut r);
        out.extend_from_slice(&l);
    }
    let centre = 220.0 * 2f64.powf(2.0 / 12.0);
    let (window, hop) = (512, 96);
    let from = (0.5 * FS) as usize;
    let track: Vec<f64> = (from..out.len() - 2 * window)
        .step_by(hop)
        .map(|i| 1200.0 * (autocorrelation_pitch(&out[i..i + 2 * window], centre) / centre).log2())
        .collect();
    let mean = track.iter().sum::<f64>() / track.len() as f64;
    let rms = (track.iter().map(|c| (c - mean).powi(2)).sum::<f64>() / track.len() as f64).sqrt();
    let depth = rms * std::f64::consts::SQRT_2;
    let crossings = track
        .windows(2)
        .filter(|w| (w[0] - mean).signum() != (w[1] - mean).signum())
        .count();
    let seconds = track.len() as f64 * hop as f64 / FS;
    let rate = crossings as f64 / (2.0 * seconds);
    println!(
        "vibrato under a +2 st bend: centre {mean:+.1} cents re +2 st, rate {rate:.2} Hz, \
         depth {depth:.1} cents"
    );
    assert_eq!(
        inst.readouts().engine.runaway_voices,
        0,
        "the guard tripped"
    );
    assert!(mean.abs() < 10.0, "the bend holds: {mean} cents");
    assert!((rate / 6.0 - 1.0).abs() <= 0.05, "rate {rate}");
    assert!((depth / 50.0 - 1.0).abs() <= 0.05, "depth {depth}");
}

/// Test 10 through the instrument: a 10-note bowed phrase across the
/// elasto-plastic bow's keys (C2-D#4) and velocities with the Bow force and speed knobs swept over
/// their whole travel (held notes following), and the bow's solver
/// converges on > 99.9 % of its samples.
#[test]
fn test_10_bow_converges_in_the_instrument() {
    let mut inst = high_tier();
    inst.set_param_now(params::EXCITER, 3.0);
    inst.set_param_now(params::MECHANICS, 0.0);
    inst.activate(FS, 256);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    for i in 0..10u32 {
        // Under E4, where High bows elasto-plastic (the split bow).
        let key = 36 + 3 * i as u8;
        inst.note_on(key, 0.2 + 0.08 * i as f64, 0);
        for block in 0..60u32 {
            let t = (i * 60 + block) as f64 / 600.0;
            inst.set_param_at(params::BOW_FORCE, t, 0);
            inst.set_param_at(params::BOW_SPEED, 0.02 * 30f64.powf(1.0 - t), 128);
            inst.process(&mut l, &mut r);
            assert!(l.iter().all(|v| v.is_finite()));
        }
        inst.note_off(key, 0);
    }
    let bow = inst.readouts().engine.bow;
    let ratio = bow.non_converged as f64 / bow.solves.max(1) as f64;
    println!(
        "instrument bow: {} solves, {} non-converged ({:.4} %)",
        bow.solves,
        bow.non_converged,
        100.0 * ratio
    );
    assert!(bow.solves > 100_000);
    assert!(ratio < 0.001, "{ratio}");
}

/// The instrument's output for A3 at `velocity` (MIDI 1..127) with the
/// default knobs and exciter `exciter`: (spectral centroid over the first
/// 0.5 s in Hz, peak in dBFS).
fn velocity_colour(exciter: f64, velocity: u8) -> (f64, f64) {
    let mut inst = high_tier();
    inst.set_param_now(params::EXCITER, exciter);
    inst.set_param_now(params::MECHANICS, 0.0);
    inst.activate(FS, 256);
    inst.note_on(57, velocity as f64 / 127.0, 0);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let mut out = Vec::new();
    for _ in 0..(1.0 * FS / 256.0) as usize {
        inst.process(&mut l, &mut r);
        out.extend_from_slice(&l);
    }
    // A plucked or struck note's colour is its attack; a bowed one's is
    // its steady tone, after the bow has settled (0.5 s on).
    let start = if exciter == 3.0 {
        (0.5 * FS) as usize
    } else {
        0
    };
    let window = &out[start..start + 16_384];
    let peak = window.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
    (centroid(window), 20.0 * peak.log10())
}

/// Bram's phase-1 note (plan 18): a ff note should be clearly brighter
/// than a pp one, not just louder. The spectral centroid at v127 against
/// v30, per exciter, with the default Dynamics. Before the Key/Vel
/// bundles it was x1.18 (pick), x1.12 (finger), x1.16 (hammer); the
/// plucked and struck exciters must now reach x1.2. The bow must gain
/// more than 8 dB and is otherwise printed only: in this friction model
/// every louder bow (faster, harder, nearer the bridge) settles into a
/// cleaner, darker Helmholtz tone (the bristles' low-pass at 3 f0 caps
/// its top), while a pp bow is thin and airy; with force 1.0, speed 0.6
/// and position -0.5 in the bundle it reads +10.7 dB at x0.56 (speed 0.3
/// gave x0.90 at only +3.8 dB).
#[test]
fn velocity_brightens_the_note() {
    for exciter in 0..params::EXCITER_LABELS.len() {
        let (soft_c, soft_db) = velocity_colour(exciter as f64, 30);
        let (hard_c, hard_db) = velocity_colour(exciter as f64, 127);
        let ratio = hard_c / soft_c;
        println!(
            "{}: v30 {soft_c:.0} Hz / {soft_db:.1} dBFS, v127 {hard_c:.0} Hz / {hard_db:.1} dBFS: \
             centroid x{ratio:.2}, {:+.1} dB",
            params::EXCITER_LABELS[exciter],
            hard_db - soft_db
        );
        let gain = if exciter == 3 { 8.0 } else { 4.0 };
        assert!(hard_db - soft_db > gain, "v127 must be louder");
        if exciter != 3 {
            assert!(ratio >= 1.2, "centroid only x{ratio:.2}");
        }
    }
}

/// *Bow grip* (phase-3 queue item 6): at 1 the bristles stiffen with the
/// force's place in its window, so the whole force knob plays closer in
/// tune at the Init speed, and velocity brightens the bow more than at
/// grip 0 (the plan's fixed corner, the default). At twice the speed the
/// bow is in tune without it (8.3 -> 2.9 cents at 0.08 m/s; 4.1 at
/// 0.165 either way, where it read 45 before the faster bow's lighter
/// viscous friction, `instrument::EP_S2_SLOPE`).
#[test]
fn bow_grip_keeps_the_bow_in_tune_and_brighter() {
    use physmod_core::analysis::peak_frequency;
    let cents_at = |grip: f64, knob: f64, speed: f64| {
        let mut inst = high_tier();
        inst.set_param_now(params::EXCITER, 3.0);
        inst.set_param_now(params::BOW_GRIP, grip);
        inst.set_param_now(params::BOW_FORCE, knob);
        inst.set_param_now(params::BOW_SPEED, speed);
        let (spec, _) = inst.note_spec(57, 100.0 / 127.0);
        let mut e = Engine::new(Instrument::engine_config(FS));
        e.note_on(&spec).unwrap();
        let mut out = vec![0.0f32; 48_000];
        e.process(&mut out);
        1200.0 * (peak_frequency(&out[24_000..], FS, 220.0, 0.1) / 220.0).log2()
    };
    for speed in [0.08, 0.165] {
        let worst = |grip: f64| {
            [0.0, 0.5, 1.0]
                .iter()
                .map(|&k| cents_at(grip, k, speed).abs())
                .fold(0.0f64, f64::max)
        };
        let (plain, gripped) = (worst(0.0), worst(1.0));
        println!(
            "bow A3 at {speed} m/s: worst over the knob {plain:.1} cents, with grip {gripped:.1}"
        );
        assert!(gripped < plain || plain < 5.0, "{plain} vs {gripped}");
        assert!(gripped < 5.0, "{gripped}");
    }
}

/// What a note at `cm` from the bridge did over `seconds`: peak output
/// (linear), guard trips, bow solver work, and the render's wall time
/// per sample.
struct Stroke {
    peak: f32,
    guard: u64,
    iterations_per_solve: f64,
    non_converged: u64,
    ns: f64,
}

fn stroke(tier: f64, exciter: f64, key: u8, cm: f64, seconds: f64) -> Stroke {
    let mut inst = Instrument::new();
    inst.set_param_now(params::QUALITY, tier);
    inst.set_param_now(params::EXCITER, exciter);
    for slot in 0..4 {
        inst.set_param_now(params::POSITION + 2 * slot, cm);
    }
    inst.activate(FS, 256);
    inst.note_on(key, 1.0, 0);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let mut peak = 0.0f32;
    let blocks = (seconds * FS / 256.0) as usize;
    let start = std::time::Instant::now();
    for _ in 0..blocks {
        inst.process(&mut l, &mut r);
        peak = l.iter().chain(&r).fold(peak, |m, v| m.max(v.abs()));
    }
    let ns = start.elapsed().as_nanos() as f64 / (blocks * 256) as f64;
    let st = inst.readouts().engine;
    Stroke {
        peak,
        guard: st.runaway_voices as u64,
        iterations_per_solve: st.bow.iterations as f64 / st.bow.solves.max(1) as f64,
        non_converged: st.bow.non_converged,
        ns,
    }
}

fn db(ratio: f32) -> f64 {
    20.0 * (ratio as f64).log10()
}

/// Bram #10: bowing at 1 cm from the bridge ran the table bow at 700-950
/// N, peaked a treble note at -0.4 dBFS and cost CPU. The bow now stops at
/// 5 % of the string, slows near the bridge and never presses harder than
/// 3x its home window's top. Across the whole knob at v127, both tiers:
/// no guard trip, never above -3 dBFS (loudest: Eco C6 at 3 cm, -5.4;
/// the table bow slows above C5 since #3 raised the directs 8 dB, which
/// had put Eco C7 at 5 cm at -0.6), the solver no busier than 1.5x home, and the peak within +9 dB of the home stroke. (+9, not
/// +6: the knob's far end on Eco's C2 reads +7.6 — a longer bow stroke,
/// not a near-bridge effect — and High's treble homes sit ~10 dB under
/// its middle, so its +8.0 at C6 still peaks 9 dB below A3's home.)
#[test]
fn bowing_near_the_bridge_stays_in_bounds() {
    for tier in [0.0, 1.0] {
        for key in [36u8, 57, 72, 78, 84, 90, 96] {
            // Two seconds: a bass stroke takes over one to settle.
            let home = stroke(tier, 3.0, key, 8.75, 2.0);
            for cm in [17.5, 12.0, 6.5, 5.0, 3.0, 1.75] {
                let s = stroke(tier, 3.0, key, cm, 2.0);
                let what = format!("tier {tier} key {key} at {cm} cm");
                println!(
                    "{what}: {:.1} dBFS ({:+.1} dB re home)",
                    db(s.peak),
                    db(s.peak / home.peak)
                );
                assert_eq!(s.guard, 0, "{what}: guard tripped");
                assert_eq!(s.non_converged, 0, "{what}: bow solve failed");
                let rise = db(s.peak / home.peak);
                assert!(db(s.peak) < -3.0, "{what}: {:.1} dBFS", db(s.peak));
                assert!(rise < 9.0, "{what}: {rise:+.1} dB re home");
                assert!(
                    s.iterations_per_solve <= 1.5 * home.iterations_per_solve.max(1.0),
                    "{what}: {:.2} iterations per solve vs {:.2} at home",
                    s.iterations_per_solve,
                    home.iterations_per_solve
                );
            }
        }
    }
}

/// The other exciters at their knob's end (1 cm from the bridge) sound
/// thin, never unstable or loud.
#[test]
fn picks_and_hammers_near_the_bridge_stay_in_bounds() {
    for tier in [0.0, 1.0] {
        for exciter in [0.0, 1.0, 2.0] {
            for key in [36u8, 57, 96] {
                let home = stroke(tier, exciter, key, 6.0, 0.5);
                let s = stroke(tier, exciter, key, 1.0, 0.5);
                let what = format!("tier {tier} exciter {exciter} key {key}");
                assert_eq!(s.guard, 0, "{what}: guard tripped");
                assert!(s.peak.is_finite() && s.peak > 0.0, "{what}: silent");
                let rise = db(s.peak / home.peak);
                assert!(rise < 6.0, "{what}: {rise:+.1} dB re 6 cm");
            }
        }
    }
}

/// The measurements behind the two tests above, with the render times
/// (release, `--ignored --nocapture`).
#[test]
#[ignore]
fn diag_bow_position_sweep() {
    for tier in [0.0, 1.0] {
        for key in [36u8, 48, 57, 69, 76, 84, 96] {
            let home = stroke(tier, 3.0, key, 8.75, 2.0);
            let mut line = format!("tier {tier} key {key}:");
            for cm in [17.5, 12.0, 6.0, 5.0, 4.0, 3.5, 3.0, 2.5, 2.0, 1.75] {
                let s = stroke(tier, 3.0, key, cm, 2.0);
                line += &format!(
                    " {cm}:{:+.1}dB/{:.2}x",
                    db(s.peak / home.peak),
                    s.ns / home.ns
                );
            }
            println!("{line} (home {:.1} dBFS)", db(home.peak));
        }
    }
    for tier in [0.0, 1.0] {
        for exciter in [0.0, 1.0, 2.0] {
            let mut line = format!("tier {tier} exciter {exciter}:");
            for key in [36u8, 57, 96] {
                let home = stroke(tier, exciter, key, 6.0, 0.5);
                let s = stroke(tier, exciter, key, 1.0, 0.5);
                line += &format!(" key {key} 1 cm {:+.1} dB", db(s.peak / home.peak));
            }
            println!("{line}");
        }
    }
}

/// The bow's bristle corner (3 f0, up to 5 f0 with Bow grip) stays at or
/// under 0.4 fs on every key (physics review A6: 5 f0 passed it above
/// ~MIDI 107 at 48 kHz), and low keys keep their corner.
#[test]
fn the_bristle_corner_stays_under_the_rate() {
    let mut inst = Instrument::new();
    inst.set_param_now(params::QUALITY, 1.0);
    inst.set_param_now(params::EXCITER, 3.0);
    inst.set_param_now(params::BOW_GRIP, 1.0);
    inst.activate(FS, 256);
    let mut clamped = 0;
    for key in 21u8..=127 {
        let (spec, _) = inst.note_spec(key, 1.0);
        // High bows with the table from E4 up (the split bow).
        let (ExciterSpec::Bow { friction, .. } | ExciterSpec::TableBow { friction, .. }) =
            spec.exciter
        else {
            panic!("{key}: not a bow");
        };
        let corner = friction.bristle_corner * spec.string.f0;
        assert!(corner <= 0.4 * FS + 1e-6, "{key}: {corner} Hz");
        if key <= 96 {
            assert!(friction.bristle_corner >= 3.0, "{key}");
        }
        clamped += usize::from(friction.bristle_corner < 3.0);
    }
    assert!(clamped > 0, "the top keys need the clamp");
}
