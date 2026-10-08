//! The nut's termination node, fret buzz and Age's string half (plan 17C,
//! 19.13, 4.6; phase 3 unit 4): tests 21, 32 and 16b.

use physmod_core::analysis::{band_envelope_db, fit_t60, peak_frequency};
use physmod_core::defaults;
use physmod_core::engine::{Engine, NoteSpec};
use physmod_core::instrument::Instrument;
use physmod_core::params;
use physmod_core::waveguide_string::Termination;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

/// A3 from the instrument's `note_spec` with `set`, rendered for
/// `seconds` on its engine (no damper press: the note rings).
fn render_spec(spec: &NoteSpec, seconds: f64) -> (Vec<f32>, Engine) {
    let mut e = Engine::new(Instrument::engine_config(FS));
    e.note_on(spec).unwrap();
    let mut out = vec![0.0f32; (seconds * FS) as usize];
    e.process(&mut out);
    (out, e)
}

fn spec_with(set: &[(u32, f64)], key: u8, velocity: f64) -> NoteSpec {
    let mut inst = Instrument::new();
    for &(id, v) in set {
        inst.set_param_now(id, v);
    }
    inst.note_spec(key, velocity).0
}

/// Test 21 (plan 17C): a massless termination is the rigid nut, sample
/// for sample (it bypasses the node); a finger (Fingered) shortens the
/// T60, a finger on a fret (Fretted: the metal holds the string) leaves it
/// within 5 % of the open string's (review R6: `t < t_open` let 3.49 vs
/// 3.50 s pass as "shorter"); neither moves the pitch 10 cents.
#[test]
fn test_21_the_termination_node() {
    let open = spec_with(&[], 57, V100);
    let massless = NoteSpec {
        termination: Some(Termination {
            mass: 0.0,
            stiffness: 1e5,
            resistance: 3.0,
        }),
        ..open
    };
    let (a, _) = render_spec(&open, 0.5);
    let (b, _) = render_spec(&massless, 0.5);
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));

    let measure = |spec: &NoteSpec| {
        let (out, _) = render_spec(spec, 3.0);
        let f = peak_frequency(&out[12_000..], FS, 220.0, 0.02);
        let env = band_envelope_db(&out, FS, f, 0.1, 0.05);
        (f, fit_t60(&env, 0.3, 2.5))
    };
    let (f_open, t_open) = measure(&open);
    println!("Open: {f_open:.3} Hz, T60 {t_open:.2} s");
    for (name, pill) in [("Fingered", 1.0), ("Fretted", 2.0)] {
        let spec = spec_with(&[(params::TERMINATION, pill)], 57, V100);
        assert!(spec.termination.is_some());
        let (f, t) = measure(&spec);
        let cents = 1200.0 * (f / f_open).log2();
        println!("{name}: {f:.3} Hz ({cents:+.2} cents), T60 {t:.2} s");
        if pill == 1.0 {
            assert!(t < 0.99 * t_open, "{name}: {t} vs {t_open}");
        } else {
            assert!((t / t_open - 1.0).abs() < 0.05, "{name}: {t} vs {t_open}");
        }
        assert!(cents.abs() < 10.0, "{name}: {cents}");
    }
}

/// With a termination node on both polarisations the string network stays
/// passive once the pick has left (plan 5).
#[test]
fn a_terminated_string_is_passive() {
    for pill in [1.0, 2.0] {
        let spec = spec_with(&[(params::TERMINATION, pill)], 45, V100);
        let mut e = Engine::new(Instrument::engine_config(FS));
        e.note_on(&spec).unwrap();
        let mut block = [0.0f32; 64];
        for _ in 0..(0.2 * FS) as usize / 64 {
            e.process(&mut block);
        }
        let mut last = e.total_energy();
        for i in 0..(3.0 * FS) as usize / 64 {
            e.process(&mut block);
            let now = e.total_energy();
            assert!(now <= last * (1.0 + 1e-6) + 1e-18, "{pill}: block {i}");
            last = now;
        }
    }
}

/// Test 32 (plan 19.13): a Fretted string buzzes on loud low notes and
/// not on soft ones; an Open or Fingered string never does.
#[test]
fn test_32_fret_buzz_on_loud_low_notes() {
    let buzz = |set: &[(u32, f64)], key: u8, velocity: f64| {
        let spec = spec_with(set, key, velocity);
        let (out, e) = render_spec(&spec, 1.0);
        assert!(out.iter().all(|v| v.is_finite()));
        assert_eq!(e.stats().runaway_voices, 0, "the fret must stay passive");
        e.buzz_contacts(0)
    };
    let fretted = [(params::TERMINATION, 2.0)];
    let (loud, soft) = (buzz(&fretted, 40, 1.0), buzz(&fretted, 40, 30.0 / 127.0));
    let high = buzz(&fretted, 76, 1.0);
    println!("Fretted E2: v127 {loud} slaps, v30 {soft}; E5 v127 {high}");
    assert!(loud > 0);
    assert_eq!(soft, 0);
    assert_eq!(buzz(&[(params::TERMINATION, 1.0)], 40, 1.0), 0);
    assert_eq!(buzz(&[], 40, 1.0), 0);
    // A lower fret (a smaller gap) buzzes more readily.
    let tight = buzz(&[(params::TERMINATION, 2.0), (params::BUZZ, 0.15)], 40, 0.6);
    let wide = buzz(&[(params::TERMINATION, 2.0), (params::BUZZ, 2.0)], 40, 0.6);
    println!("E2 v76: gap 0.15 mm {tight} slaps, 2 mm {wide}");
    assert!(tight > wide);
}

/// Checkpoint review #9: below E2 the fret's gap grows with the string's
/// length (its swing), so at the default 0.3 mm no bass note rests on the
/// fret: across A0..E2 a v30 or v100 note never buzzes and plays within 3
/// cents of the open string (before: A0..G1 at v100 slapped 180-340
/// times and rang +72..+105 cents sharp), while a v127 one still buzzes.
#[test]
fn the_fret_gap_follows_the_string_down_the_bass() {
    let fretted = [(params::TERMINATION, 2.0)];
    for key in [21u8, 24, 28, 31, 35, 40] {
        let f0 = physmod_core::units::midi_to_hz(key as f64);
        let pitch = |x: &[f32]| peak_frequency(&x[(0.3 * FS) as usize..], FS, f0, 0.05);
        let (open, _) = render_spec(&spec_with(&[], key, V100), 1.0);
        let mut line = format!("key {key}:");
        for velocity in [30.0 / 127.0, V100] {
            let (out, e) = render_spec(&spec_with(&fretted, key, velocity), 1.0);
            let cents = 1200.0 * (pitch(&out) / pitch(&open)).log2();
            line += &format!(
                " v{:.0} {} slaps {cents:+.1} cents,",
                velocity * 127.0,
                e.buzz_contacts(0)
            );
            assert_eq!(e.buzz_contacts(0), 0, "key {key} rests on the fret");
            assert!(cents.abs() < 3.0, "key {key}: {cents}");
        }
        let (_, e) = render_spec(&spec_with(&fretted, key, 1.0), 1.0);
        println!("{line} v127 {} slaps", e.buzz_contacts(0));
        assert!(e.buzz_contacts(0) > 0, "key {key}: v127 must still buzz");
    }
}

/// Test 16b (plan 4.6): at Age 0 a unison plays exactly the default
/// micro-spread (Age adds nothing); at Age 1 each excited string drifts
/// within +-15 cents of it, the same on every render of that key (fixed
/// per key and string, not per note-on), and differently on another key.
#[test]
fn test_16b_age_drifts_unisons_deterministically() {
    let unison = [(params::STRINGS, 2.0), (params::EXCITER, 2.0)];
    let young = spec_with(&unison, 60, V100);
    let (spread, _) = defaults::unison(3);
    assert_eq!(young.detune_cents, spread);
    assert_eq!(young.secondary_stiffness, 1.0);
    let (a, _) = render_spec(&young, 0.3);
    let (b, _) = render_spec(&spec_with(&unison, 60, V100), 0.3);
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));

    let old = [
        (params::STRINGS, 2.0),
        (params::EXCITER, 2.0),
        (params::AGE, 1.0),
    ];
    let mut inst = Instrument::new();
    for (id, v) in old {
        inst.set_param_now(id, v);
    }
    inst.activate(FS, 256);
    let first = inst.note_spec(60, V100).0;
    // Play a few notes: the counter moves, the drift doesn't.
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    for key in [60, 62, 64] {
        inst.note_on(key, 0.7, 0);
        inst.process(&mut l, &mut r);
    }
    let again = inst.note_spec(60, V100).0;
    assert_eq!(first.detune_cents, again.detune_cents);
    let drift: Vec<f64> = (0..3).map(|s| first.detune_cents[s] - spread[s]).collect();
    println!(
        "Age 1, C4: drift {drift:+.2?} cents; stiffness split {:.3}",
        first.secondary_stiffness
    );
    assert!(drift.iter().all(|d| d.abs() <= 15.0));
    assert!(drift.iter().any(|d| d.abs() > 1.0));
    assert_ne!(first.detune_cents, inst.note_spec(61, V100).0.detune_cents);
    assert!((first.secondary_stiffness - 1.0).abs() <= 0.2 + 1e-12);
    let (x, _) = render_spec(&first, 0.3);
    let (y, _) = render_spec(&again, 0.3);
    assert!(x.iter().zip(&y).all(|(p, q)| p.to_bits() == q.to_bits()));
    // Dead strings: duller and shorter.
    assert!(first.string.brightness < young.string.brightness);
    assert!(first.string.t60 < young.string.t60);
}

/// Bram #4: a fretless (Fingered) note lands up to Seek cents off, either
/// way, and slides onto the pitch with one overshoot, within 1 cent by
/// 200 ms; Open and Fretted notes start exactly on it; two renders of the
/// same notes seek identically.
#[test]
fn a_fingered_note_seeks_its_pitch() {
    use physmod_core::instrument::Seek;
    // The trajectory itself, at the knob's end and both settle extremes.
    for (cents, settle) in [(40.0, 0.06), (-40.0, 0.15), (25.0, 0.1)] {
        let s = Seek { cents, settle };
        assert_eq!(s.offset(0.0), cents);
        let path: Vec<f64> = (0..=400).map(|ms| s.offset(ms as f64 * 1e-3)).collect();
        assert!(path.iter().all(|c| c.abs() <= cents.abs() + 1e-9));
        assert!(
            path[200..].iter().all(|c| c.abs() < 1.0),
            "{cents} {settle}"
        );
        // One overshoot of ~20 %, on the other side of the pitch.
        let over = path.iter().map(|c| -c * cents.signum()).fold(0.0, f64::max);
        assert!((0.15..0.25).contains(&(over / cents.abs())), "{over}");
    }

    let trajectory = |termination: f64| {
        let mut inst = Instrument::new();
        inst.set_param_now(params::TERMINATION, termination);
        inst.set_param_now(params::SEEK, 40.0);
        inst.activate(FS, 256);
        let (mut l, mut r) = (vec![0.0f32; 32], vec![0.0f32; 32]);
        let mut starts = Vec::new();
        let mut late = Vec::new();
        for n in 0..6 {
            let key = 57 + n;
            inst.note_on(key, V100, 0);
            inst.process(&mut l, &mut r);
            starts.push(1200.0 * inst.held_pitch_ratio(key).unwrap().log2());
            for _ in 0..(0.2 * FS / 32.0) as usize {
                inst.process(&mut l, &mut r);
            }
            late.push(1200.0 * inst.held_pitch_ratio(key).unwrap().log2());
            inst.note_off(key, 0);
        }
        (starts, late)
    };
    let (starts, late) = trajectory(1.0);
    println!("Fingered starts {starts:.1?} cents, at 200 ms {late:.3?}");
    assert!(starts.iter().all(|c| c.abs() <= 40.0));
    assert!(starts.iter().any(|c| *c > 5.0) && starts.iter().any(|c| *c < -5.0));
    assert!(late.iter().all(|c| c.abs() < 1.0));
    assert_eq!(trajectory(1.0), (starts, late), "renders differ");
    for fixed in [0.0, 2.0] {
        let (starts, late) = trajectory(fixed);
        assert!(starts.iter().chain(&late).all(|c| *c == 0.0), "{fixed}");
    }
}

/// Review R2: the termination node scales with each note's string and its
/// reflection delay is folded into the loop's tuning, so a Fingered or
/// Fretted note plays in tune across the compass (it was -60 cents at D6)
/// and keeps a real T60 in the treble (it collapsed above A5): MIDI
/// 21..108 at 48 kHz, and a spread of keys at 96 and 192 kHz (the node's
/// resonance, 6.26 f0, passes Nyquist above ~MIDI 100 at 48 kHz).
#[test]
fn test_21_the_termination_across_the_compass() {
    let spec_at = |fs: f64, set: &[(u32, f64)], key: u8| {
        let mut inst = Instrument::new();
        for &(id, v) in set {
            inst.set_param_now(id, v);
        }
        inst.activate(fs, 256);
        inst.note_spec(key, V100).0
    };
    let measure = |fs: f64, spec: &NoteSpec, f0: f64, seconds: f64| {
        let mut e = Engine::new(Instrument::engine_config(fs));
        e.note_on(spec).unwrap();
        let mut out = vec![0.0f32; (seconds * fs) as usize];
        e.process(&mut out);
        let f = peak_frequency(&out[(0.25 * fs) as usize..], fs, f0, 0.03);
        let env = band_envelope_db(&out, fs, f, 0.05, 0.02);
        (f, fit_t60(&env, 0.3, seconds - 0.2))
    };
    let cases: Vec<(f64, Vec<u8>, f64)> = vec![
        (
            48_000.0,
            (21u8..=108).step_by(6).chain([108]).collect(),
            2.0,
        ),
        (96_000.0, vec![21, 45, 69, 93, 108], 1.5),
        (192_000.0, vec![21, 69, 108], 1.2),
    ];
    // Every key is its own pair of renders: run them side by side.
    let (spec_at, measure) = (&spec_at, &measure);
    let worst = std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for (fs, keys, seconds) in cases {
            for key in keys {
                jobs.push(scope.spawn(move || {
                    let mut worst: f64 = 0.0;
                    let f0 = physmod_core::units::midi_to_hz(key as f64);
                    let (f_open, t_open) = measure(fs, &spec_at(fs, &[], key), f0, seconds);
                    for (name, pill) in [("Fingered", 1.0), ("Fretted", 2.0)] {
                        // At the default gap, which grows below E2 so the bass no
                        // longer rests on the fret (checkpoint review #9).
                        let set = [(params::TERMINATION, pill)];
                        let spec = spec_at(fs, &set, key);
                        let (f, t) = measure(fs, &spec, f0, seconds);
                        let cents = 1200.0 * (f / f_open).log2();
                        println!(
                    "{:>3} kHz key {key:>3} {name:<8}: {cents:+6.2} cents, T60 {t:.2} s (open \
                     {t_open:.2}, x{:.2})",
                    fs / 1000.0,
                    t / t_open
                );
                        worst = worst.max(cents.abs());
                        assert!(
                            cents.abs() <= 10.0,
                            "{fs} {name} key {key}: {cents:+.2} cents"
                        );
                        assert!(
                            t >= 0.5 * t_open,
                            "{fs} {name} key {key}: T60 {t:.2} vs open {t_open:.2}"
                        );
                        if pill == 2.0 {
                            assert!(
                                (t / t_open - 1.0).abs() < 0.05,
                                "{fs} {name} key {key}: T60 {t:.2}"
                            );
                        }
                    }
                    worst
                }));
            }
        }
        jobs.into_iter()
            .map(|j| j.join().unwrap())
            .fold(0.0f64, f64::max)
    });
    println!("worst {worst:.2} cents");
}
