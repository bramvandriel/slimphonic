//! The background strings, the pedal and the stiffness law through the
//! instrument (plan 6.2, 19.5, 19.12, phase 3).

use physmod_core::analysis::{band_envelope_db, fit_t60};
use physmod_core::background;
use physmod_core::instrument::{Instrument, INIT_PEAK_DBFS};
use physmod_core::params;
use physmod_core::units::midi_to_hz;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

fn render(inst: &mut Instrument, samples: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; samples], vec![0.0f32; samples]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    l
}

fn peak_db(x: &[f32]) -> f64 {
    20.0 * (x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64).log10()
}

/// An A3 pick on the shortest Damping (its own string dies at once) with the
/// background strings Wide at full amount, the pedal `down` or not: the
/// tail's T60 at A3 is the background's.
fn resonance_tail(pedal: bool) -> (f64, f64) {
    let mut inst = Instrument::new();
    inst.set_param_now(params::BG_RANGE, 2.0);
    inst.set_param_now(params::BG_AMOUNT, 1.0);
    inst.set_param_now(params::ROOT, 57.0);
    inst.set_param_now(params::DAMPING, 0.2);
    inst.set_param_now(params::MECHANICS, 0.0);
    inst.activate(FS, 256);
    inst.sustain_pedal(pedal, 0);
    render(&mut inst, 4_800);
    inst.note_on(57, V100, 0);
    let mut out = render(&mut inst, (0.3 * FS) as usize);
    inst.note_off(57, 0);
    out.extend(render(&mut inst, (2.0 * FS) as usize));
    let env = band_envelope_db(&out, FS, 220.0, 0.02, 0.01);
    (
        fit_t60(&env, 0.6, 1.8),
        peak_db(&out[(0.6 * FS) as usize..]),
    )
}

/// Test 31 through the instrument (plan 19.12): with the pedal down the
/// background strings ring on after a muted note (the "pedal halo"), with
/// it up they are damped; their tail's T60 differs by >= 10x.
#[test]
fn test_31_the_pedal_halo() {
    let (down, down_db) = resonance_tail(true);
    let (_, up_db) = resonance_tail(false);
    // Pedal up the damped strings (0.1 s) leave no measurable tail, so
    // the ratio is the bank's own (its unit test: 40x); here the pedal-down
    // tail rings for at least 10x the damped 0.1 s and stands far above.
    println!(
        "background tail at A3 after a muted note: pedal down T60 {down:.2} s \
         ({down_db:.1} dBFS), up {up_db:.1} dBFS (no tail)"
    );
    assert!(down >= 10.0 * background::DAMPED_T60_S, "{down}");
    assert!(down_db > up_db + 20.0);
}

/// Near and Wide add a tail the dry instrument doesn't have; Off adds
/// nothing and costs nothing.
#[test]
fn resonance_blooms_near_and_wide() {
    let tail = |range: f64| {
        let mut inst = Instrument::new();
        inst.set_param_now(params::BG_RANGE, range);
        inst.set_param_now(params::ROOT, 48.0);
        inst.activate(FS, 256);
        inst.sustain_pedal(true, 0);
        inst.note_on(55, V100, 0);
        render(&mut inst, (0.4 * FS) as usize);
        inst.choke(physmod_core::instrument::NoteMatch::all(), 0);
        render(&mut inst, (0.3 * FS) as usize);
        (
            peak_db(&render(&mut inst, (0.5 * FS) as usize)),
            inst.readouts().voice_cap,
        )
    };
    let (off, off_cap) = tail(0.0);
    let (near, near_cap) = tail(1.0);
    let (wide, wide_cap) = tail(2.0);
    println!(
        "tail 0.3-0.8 s after a choked G3, pedal down: Off {off:.1}, Near {near:.1}, \
         Wide {wide:.1} dBFS; voice cap {off_cap} / {near_cap} / {wide_cap}"
    );
    assert!(near > off + 20.0 && wide > off + 20.0);
    assert!(wide_cap <= near_cap && near_cap <= off_cap);
}

/// The pedal thump (plan 19.12): a CC64 transition knocks low, about
/// -30 dB re the Init note's peak (`INIT_PEAK_DBFS`) at the default Mechanics, and
/// not at all with Mechanics off.
#[test]
fn the_pedal_thumps_quietly() {
    let thump = |mechanics: f64| {
        let mut inst = Instrument::new();
        inst.set_param_now(params::MECHANICS, mechanics);
        inst.activate(FS, 256);
        render(&mut inst, 2_400);
        inst.sustain_pedal(true, 0);
        peak_db(&render(&mut inst, 4_800))
    };
    let level = thump(0.25);
    println!("pedal thump at the default Mechanics: {level:.1} dBFS");
    assert!((level - (INIT_PEAK_DBFS - 30.0)).abs() <= 3.0, "{level}");
    assert!(thump(0.0) < -120.0);
}

/// Auto-stretch (plan 19.5) retunes the excited strings by the Railsback
/// curve (0 at A4), and Wound below makes the low strings less stiff.
#[test]
fn auto_stretch_and_wound_strings() {
    let mut inst = Instrument::new();
    let off = inst.note_spec(96, V100).0.string.f0;
    inst.set_param_now(params::AUTO_STRETCH, 1.0);
    let on = inst.note_spec(96, V100).0.string.f0;
    let b = params::stiffness_from_knob(params::STIFFNESS_DEFAULT_KNOB);
    let expected = background::stretch_cents(96.0, b, inst.template().stiffness_slope());
    let got = 1200.0 * (on / off).log2();
    println!("Auto-stretch at C7: {got:+.2} cents (curve {expected:+.2})");
    assert!((got - expected).abs() < 1e-6 && got > 2.0);
    assert!((inst.note_spec(69, V100).0.string.f0 - midi_to_hz(69.0)).abs() < 1e-9);

    // The Rounded template's strings are wound below A2 (Bram #9): G#2
    // is 0.3x as stiff as the law gives it, and dies sooner, A2 is plain.
    let (slope, b) = (inst.template().stiffness_slope(), b);
    let law = |f0: f64| b * (f0 / 440.0).powf(slope);
    let wound = inst.note_spec(44, V100).0.string;
    let plain = inst.note_spec(45, V100).0.string;
    assert!((wound.stiffness / law(wound.f0) - 0.3).abs() < 1e-9);
    assert!((plain.stiffness / law(plain.f0) - 1.0).abs() < 1e-9);
    assert!(wound.t60 < plain.t60);
    assert_eq!(inst.note_spec(50, V100).0.string.stiffness, {
        let mut i = Instrument::new();
        i.set_param_now(params::AUTO_STRETCH, 1.0);
        i.note_spec(50, V100).0.string.stiffness
    });
}

/// Largest sample-to-sample step within `n - 128 .. n + 2400`, relative
/// to the largest step in the 10 ms around it (dB).
fn worst_step_db(out: &[f32], n: usize) -> f64 {
    let d: Vec<f64> = out.windows(2).map(|w| (w[1] - w[0]).abs() as f64).collect();
    let win = (0.01 * FS) as usize;
    let mut worst = f64::MIN;
    for i in n - 128..n + 2_400 {
        let around = d[i - win..i - 1]
            .iter()
            .chain(d[i + 2..i + win].iter())
            .fold(0.0f64, |m, v| m.max(*v));
        if around > 1e-9 {
            worst = worst.max(20.0 * (d[i] / around).log10());
        }
    }
    worst
}

/// Review R3: switching the background range mid-tail (pedal down, the
/// played string dead at once, so the tail is the bank's) neither chirps
/// nor cuts. Near -> Wide keeps every ringing string on its key, Wide ->
/// Near keeps the Near ones ringing and fades the rest, and Off fades
/// the whole bank out over ~20 ms: no step over 6 dB above the local
/// envelope at any switch, and the tail is still there 2 ms after it.
#[test]
fn switching_the_range_mid_tail_is_click_free() {
    let mut inst = Instrument::new();
    inst.set_param_now(params::BG_RANGE, 1.0);
    inst.set_param_now(params::BG_AMOUNT, 1.0);
    inst.set_param_now(params::ROOT, 57.0);
    inst.set_param_now(params::DAMPING, 0.2);
    inst.set_param_now(params::MECHANICS, 0.0);
    inst.activate(FS, 256);
    inst.sustain_pedal(true, 0);
    inst.note_on(57, V100, 0);
    let mut out = render(&mut inst, (0.4 * FS) as usize);
    for (name, range) in [
        ("Near -> Wide", 2.0),
        ("Wide -> Near", 1.0),
        ("Near -> Off", 0.0),
    ] {
        let at = out.len();
        inst.set_param(params::BG_RANGE, range);
        out.extend(render(&mut inst, (0.3 * FS) as usize));
        let before = peak_db(&out[at - 480..at]);
        let after = peak_db(&out[at + 48..at + 96]);
        let step = worst_step_db(&out, at);
        println!("{name}: worst step {step:+.1} dB; level {before:.1} -> {after:.1} dBFS");
        assert!(step <= 6.0, "{name}: {step:+.1} dB");
        assert!(
            after > before - 12.0,
            "{name}: cut {before:.1} -> {after:.1}"
        );
    }
    let end = peak_db(&out[out.len() - 480..]);
    assert!(
        end < -100.0 || end.is_infinite(),
        "Off leaves {end:.1} dBFS"
    );
}

/// Physics review A3: with the background on, a released hammered chord
/// lets the instance sleep within a few seconds of its output falling
/// 90 dB under the chord's peak (a retired damper's static load, let go
/// over seconds, used to hold the bank's drive tracker awake: Near, Eco,
/// asleep 30.6 s after release with the output under -90 dB from 4.7 s;
/// now 0.8-1.1 s).
#[test]
fn the_background_sleeps_soon_after_the_output_falls_silent() {
    for (range, name) in [(1.0, "Near"), (2.0, "Wide")] {
        for quality in [0.0, 1.0] {
            let mut inst = Instrument::new();
            inst.set_param_now(params::BG_RANGE, range);
            inst.set_param_now(params::QUALITY, quality);
            inst.set_param_now(params::EXCITER, 2.0);
            inst.activate(FS, 256);
            let chord = [45u8, 52, 57, 61, 64];
            for k in chord {
                inst.note_on(k, 1.0, 0);
            }
            let held = render(&mut inst, FS as usize);
            let peak = held.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
            for k in chord {
                inst.note_off(k, 0);
            }
            let (mut silent_at, mut asleep_at) = (None, None);
            for b in 0..(40.0 * FS / 256.0) as usize {
                let out = render(&mut inst, 256);
                let t = (b + 1) as f64 * 256.0 / FS;
                let block = out.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
                if block > 10f64.powf(-90.0 / 20.0) * peak {
                    silent_at = None;
                } else if silent_at.is_none() {
                    silent_at = Some(t);
                }
                if inst.is_asleep() {
                    asleep_at = Some(t);
                    break;
                }
            }
            println!(
                "{name} tier {quality}: output under -90 dB re peak from {silent_at:?} s, \
                 asleep at {asleep_at:?} s after release"
            );
            // Asleep (60 dB under the peak, plan 26) it is silent, so a
            // -90 dB stretch may never be seen awake: then 5 s is the
            // bound.
            let (silent, asleep) = (silent_at.unwrap_or(2.0), asleep_at.unwrap_or(f64::MAX));
            assert!(
                asleep <= silent + 3.0,
                "{name}: silent {silent} s, asleep {asleep} s"
            );
        }
    }
}
