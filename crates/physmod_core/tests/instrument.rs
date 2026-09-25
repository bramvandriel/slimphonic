//! The phase-1 instrument (plan 14 phase 1): tests 3, 8 and 14, the Init
//! patch's level, stealing and the guards through the instrument path.
//! (Test 13 for this path is in `no_alloc.rs`.)

use physmod_core::engine::Engine;
use physmod_core::instrument::{Instrument, POLYPHONY};
use physmod_core::params::{self, PARAMS};

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

fn render(inst: &mut Instrument, samples: usize) -> Vec<f32> {
    let mut l = vec![0.0f32; samples];
    let mut r = vec![0.0f32; samples];
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    assert_eq!(l, r, "dual-mono");
    l
}

fn peak(x: &[f32]) -> f64 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64
}

/// Plan 18: the Init patch sits at -12 dBFS peak at velocity 100 (A3,
/// where it is calibrated; +-1.5 dB).
#[test]
fn init_patch_sits_at_minus_12_dbfs() {
    let mut inst = Instrument::new();
    inst.activate(FS, 512);
    inst.note_on(57, V100, 0);
    let out = render(&mut inst, 48_000);
    let db = 20.0 * peak(&out).log10();
    println!("Init A3 v100: peak {db:.2} dBFS");
    assert!((db + 12.0).abs() <= 1.5, "{db} dBFS");
    assert!(out.iter().all(|v| v.is_finite()));
}

/// Test 3 (plan 4.2): bridge-force RMS over the first 100 ms across MIDI
/// 36..96 within 3 dB for the pick, at Key follow 0 (phase 1 has none),
/// velocity 100 and default knobs — the voicing law, not a gain.
#[test]
fn test_03_pluck_voicing_across_the_compass() {
    let inst = Instrument::new();
    let mut levels = Vec::new();
    for key in 36u8..=96 {
        let (spec, _) = inst.note_spec(key, V100);
        let mut e = Engine::new(Instrument::engine_config(FS));
        e.note_on(&spec).unwrap();
        let n = (0.1 * FS) as usize;
        let sum: f64 = (0..n).map(|_| e.step().force.powi(2)).sum();
        levels.push((key, 10.0 * (sum / n as f64).log10()));
    }
    let lo = levels
        .iter()
        .cloned()
        .fold((0, f64::MAX), |a, b| if b.1 < a.1 { b } else { a });
    let hi = levels
        .iter()
        .cloned()
        .fold((0, f64::MIN), |a, b| if b.1 > a.1 { b } else { a });
    println!(
        "bridge-force rms: min {:.2} dB (MIDI {}), max {:.2} dB (MIDI {}), spread {:.2} dB",
        lo.1,
        lo.0,
        hi.1,
        hi.0,
        hi.1 - lo.1
    );
    assert!(hi.1 - lo.1 <= 3.0);
}

fn phrase(inst: &mut Instrument) -> Vec<f32> {
    inst.activate(FS, 256);
    let mut out = Vec::new();
    let mut l = vec![0.0f32; 256];
    let mut r = vec![0.0f32; 256];
    for block in 0..400 {
        match block {
            0 => inst.note_on(48, 0.9, 17),
            10 => inst.note_on(55, 0.5, 200),
            30 => inst.set_param_at(params::BRIGHTNESS, 0.2, 5),
            40 => inst.note_off(48, 100),
            60 => inst.note_on(64, 1.0, 0),
            80 => inst.set_param_at(params::DAMPING, 1.0, 30),
            120 => inst.all_notes_off(0),
            _ => {}
        }
        inst.process(&mut l, &mut r);
        out.extend_from_slice(&l);
    }
    out
}

/// Test 8: two renders of one event list from `activate` are
/// bit-identical, Mechanics on (its noise is seeded per voice and note).
/// Parameters survive `activate` by design, so each render starts from
/// a fresh instrument's.
#[test]
fn test_08_instrument_renders_are_deterministic() {
    assert!(Instrument::new().param(params::MECHANICS) > 0.0);
    let a = phrase(&mut Instrument::new());
    let b = phrase(&mut Instrument::new());
    assert!(a.iter().any(|v| *v != 0.0));
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}

/// Largest sample-to-sample step inside `range`, relative to the largest
/// step in the +-10 ms around it (the local envelope of the signal's own
/// motion; a click stands out of it). Returns the worst ratio in dB.
fn worst_step_db(y: &[f32], range: std::ops::Range<usize>) -> f64 {
    let d: Vec<f64> = y.windows(2).map(|w| (w[1] - w[0]).abs() as f64).collect();
    let win = (0.01 * FS) as usize;
    let mut worst = f64::MIN;
    for n in range {
        let lo = n.saturating_sub(win);
        let hi = (n + win).min(d.len());
        let around = d[lo..n.saturating_sub(1)]
            .iter()
            .chain(d[(n + 2).min(hi)..hi].iter())
            .fold(0.0f64, |m, v| m.max(*v));
        if around < 1e-7 {
            continue; // silence: nothing to click against
        }
        worst = worst.max(20.0 * (d[n] / around).log10());
    }
    worst
}

/// Test 14 (plan 3's smoothing): sweeping every phase-1 parameter across
/// a held (or, for Release, a releasing) note, as host automation in
/// 64-sample steps from its minimum to its maximum over one second,
/// produces no sample-to-sample step more than 6 dB above the local
/// envelope.
#[test]
fn test_14_parameter_sweeps_do_not_zipper() {
    for p in PARAMS {
        let mut inst = Instrument::new();
        inst.activate(FS, 64);
        inst.note_on(57, V100, 0);
        let total = (1.6 * FS) as usize;
        let (start, stop) = ((0.3 * FS) as usize, (1.3 * FS) as usize);
        let mut out = vec![0.0f32; total];
        let mut r = vec![0.0f32; 64];
        for (b, chunk) in out.chunks_mut(64).enumerate() {
            let at = b * 64;
            if p.id == params::RELEASE && at == start {
                inst.note_off(57, 0);
            }
            if (start..stop).contains(&at) {
                let t = (at - start) as f64 / (stop - start) as f64;
                let v = if p.log {
                    p.min * (p.max / p.min).powf(t)
                } else {
                    p.min + (p.max - p.min) * t
                };
                inst.set_param_at(p.id, v, 0);
            }
            inst.process(chunk, &mut r[..chunk.len()]);
        }
        assert!(out.iter().all(|v| v.is_finite()), "{}", p.name);
        let worst = worst_step_db(&out, start..stop + 4_800);
        println!(
            "{:>14}: worst step {worst:+.1} dB re local envelope",
            p.name
        );
        assert!(worst <= 6.0, "{} zippers: {worst} dB", p.name);
    }
}

/// Stealing: with the budget out of the way a 17th held note fades the
/// oldest out and never more than 16 sound; at the default budget the
/// budget binds first (11 plucked voices) and is never exceeded.
#[test]
fn a_seventeenth_note_steals_the_oldest() {
    for open_budget in [true, false] {
        let mut inst = Instrument::new();
        if open_budget {
            inst.set_budget_ns_at_48k(1e9);
        }
        inst.activate(FS, 256);
        for (i, key) in (40u8..=57).enumerate() {
            inst.note_on(key, V100, (i * 10) as u32);
        }
        let out = render(&mut inst, 2_048);
        let r = inst.readouts();
        println!(
            "open budget {open_budget}: voices {} budget {:.0}/{:.0} ns",
            r.voices, r.budget_used_ns, r.budget_ns
        );
        if open_budget {
            assert_eq!(r.voices, POLYPHONY);
        } else {
            assert!(r.voices >= 8 && r.voices < POLYPHONY);
            assert!(r.budget_used_ns <= r.budget_ns);
        }
        assert!(out.iter().all(|v| v.is_finite()));
    }
}

/// Re-plucking a sounding key replaces it (one string per key).
#[test]
fn a_repeated_key_replaces_its_voice() {
    let mut inst = Instrument::new();
    inst.activate(FS, 256);
    for i in 0..5 {
        inst.note_on(60, V100, i * 50);
    }
    render(&mut inst, 4_800);
    assert_eq!(inst.readouts().voices, 1);
}

/// A NaN in a voice is contained by the guards; the instrument plays on.
#[test]
fn the_guards_hold_through_the_instrument() {
    let mut inst = Instrument::new();
    inst.activate(FS, 256);
    inst.note_on(57, V100, 0);
    render(&mut inst, 2_048);
    inst.corrupt_a_voice();
    let out = render(&mut inst, 2_048);
    assert!(out.iter().all(|v| v.is_finite()));
    assert_eq!(inst.readouts().engine.network_resets, 1);
    inst.note_on(60, V100, 0);
    let out = render(&mut inst, 4_800);
    assert!(peak(&out) > 1e-3, "plays after the reset");
}

/// Released notes die (the Gated damper) and free their voices.
#[test]
fn released_notes_retire() {
    let mut inst = Instrument::new();
    inst.activate(FS, 256);
    inst.note_on(57, V100, 0);
    render(&mut inst, 4_800);
    inst.note_off(57, 0);
    render(&mut inst, 48_000);
    assert_eq!(inst.readouts().voices, 0);
}

/// A host `reset` silences everything and restarts the render: the same
/// events after it render the same samples as after `activate`.
#[test]
fn reset_restarts_the_render() {
    let run = |inst: &mut Instrument| {
        inst.note_on(52, 0.7, 3);
        render(inst, 4_096)
    };
    let mut inst = Instrument::new();
    inst.activate(FS, 256);
    let a = run(&mut inst);
    inst.note_on(70, 1.0, 0);
    render(&mut inst, 1_000);
    inst.reset();
    let b = run(&mut inst);
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}
