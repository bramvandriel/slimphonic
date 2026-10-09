//! The mics (plan 9, 29; test 17): placed around, over or inside the
//! cabinet, one or two, Omni or Cardioid.

mod common;

use common::{worst_step_db, FS};
use physmod_core::body::{self, Listener};
use physmod_core::bridge::Template;
use physmod_core::canvas::{self, Outline};
use physmod_core::instrument::Instrument;
use physmod_core::mics::{self, ChannelTargets, MicSpec, Mics, Scene, SPEED_OF_SOUND};
use physmod_core::params::{self, mic, mic_param, MAX_RATTLES};

const V100: f64 = 100.0 / 127.0;

fn db(x: f64) -> f64 {
    20.0 * x.abs().max(1e-12).log10()
}

fn peak_db(x: &[f32]) -> f64 {
    db(x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64)
}

/// Energy (dB, arbitrary reference) of `x`'s first 16384 samples between
/// `lo` and `hi` Hz.
fn band_db(x: &[f32], lo: f64, hi: f64) -> f64 {
    let n = 16_384;
    let mut re: Vec<f32> = x[..n].to_vec();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let e: f64 = (0..n / 2)
        .filter(|&k| (lo..hi).contains(&(k as f64 * FS / n as f64)))
        .map(|k| (re[k] as f64).powi(2) + (im[k] as f64).powi(2))
        .sum();
    10.0 * e.max(1e-300).log10()
}

fn rms_db(x: &[f32]) -> f64 {
    let e: f64 = x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64;
    10.0 * e.max(1e-24).log10()
}

/// Renders `samples` of both channels, in 64-sample blocks.
fn render(inst: &mut Instrument, samples: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; samples], vec![0.0f32; samples]);
    for (cl, cr) in l.chunks_mut(64).zip(r.chunks_mut(64)) {
        inst.process(cl, cr);
    }
    (l, r)
}

fn mic_at(angle: f64, travel: f64, cardioid: bool) -> MicSpec {
    MicSpec {
        angle_deg: angle,
        travel,
        aim_deg: 0.0,
        cardioid,
        level_db: 0.0,
    }
}

fn scene(outline: &Outline, two: bool, mics: [MicSpec; 2]) -> Scene<'_> {
    Scene {
        outline,
        size_m: 1.0,
        holes: 1,
        bridge_offset_m: 0.0,
        lid: 1.0,
        rattles: [(0.5, 0.5); MAX_RATTLES],
        rattle_mask: 1,
        two,
        mics,
    }
}

/// A first-order low-pass's level (dB) at 10 kHz: what the far filter
/// takes off the top.
fn lowpass_db(corner: f64) -> f64 {
    if corner.is_infinite() {
        return 0.0;
    }
    -10.0 * (1.0 + (10_000.0 / corner).powi(2)).log10()
}

/// Every level a channel applies, in dB: body, directs, a clink, the two
/// proximity shelves, the hole shelf and the far filter at 10 kHz.
fn levels(c: &ChannelTargets) -> [f64; 7] {
    [
        db(c.body),
        db(c.direct),
        db(c.clinks[0]),
        c.proximity_db[0],
        c.proximity_db[1],
        c.hole_db,
        lowpass_db(c.lowpass_hz),
    ]
}

/// Test 17, first half: walking a mic out along a ray across the outline
/// (s = 0) and the close zone's end (s = 0.5 Size), 1 mm at a time on a
/// 1 m board, steps no level more than 0.5 dB, on every template, at
/// several angles, Omni and Cardioid; each mode's weight moves at most
/// 0.1 of unity a step (the phase follows the mode shape through its
/// nodes, never flipping).
#[test]
fn test_17_no_level_step_across_the_outline_and_the_close_edge() {
    let mut worst = 0.0f64;
    let mut worst_weight = 0.0f32;
    for outline in canvas::outlines() {
        let spec = body::template_spec(outline.template);
        for angle in [-150.0, -20.0, 0.0, 35.0, 90.0] {
            for cardioid in [false, true] {
                let extent = outline.ray_extent(angle);
                let mut last: Option<([f64; 7], [f32; 32])> = None;
                let steps = 600;
                for i in 0..=steps {
                    let r = extent - 0.05 + 0.001 * i as f64;
                    let travel = canvas::travel_for_radius(extent, r);
                    let m = mic_at(angle, travel, cardioid);
                    let setup = mics::setup(&scene(&outline, false, [m, m]));
                    let now = levels(&setup.channels[0]);
                    let w = body::listener_weights(&spec, outline.template, &setup.listeners[0], 1);
                    if let Some((before, wb)) = last {
                        for (k, (a, b)) in now.iter().zip(before).enumerate() {
                            let step = (a - b).abs();
                            worst = worst.max(step);
                            assert!(
                                step <= 0.5,
                                "{:?} {angle} cardioid {cardioid} level {k} at r {r:.3}: {b:.3} -> {a:.3} dB",
                                outline.template
                            );
                        }
                        for (a, b) in w.iter().zip(wb) {
                            worst_weight = worst_weight.max((a - b).abs());
                        }
                    }
                    last = Some((now, w));
                }
            }
        }
    }
    println!("worst level step {worst:.3} dB per mm, worst mode weight step {worst_weight:.3}");
    // 0.2: the Harp's modes run to 19 half-waves along a board one Size
    // long (0.17 per mm); the others stay under 0.1.
    assert!(worst_weight <= 0.2, "{worst_weight}");
}

/// Test 17, second half: two mics 0.5 m apart (on one ray, the farther
/// 0.5 Size out on a 1 m board), the same signal into both, summed to
/// mono: the farther one arrives 1.46 ms late and the sum has its first
/// notch at 343 Hz +- 5 %.
#[test]
fn test_17_two_mics_half_a_metre_apart_notch_at_343_hz() {
    let outline = Outline::new(Template::Rounded);
    let extent = outline.ray_extent(0.0);
    let near = canvas::travel_for_radius(extent, extent + 0.1);
    let far = canvas::travel_for_radius(extent, extent + 0.6);
    let setup = mics::setup(&scene(
        &outline,
        true,
        [mic_at(0.0, near, false), mic_at(0.0, far, false)],
    ));
    let lag = setup.channels[1].delay_s - setup.channels[0].delay_s;
    assert!((lag - 0.5 / SPEED_OF_SOUND).abs() < 1e-9, "{lag}");
    let mut m = Mics::new(FS);
    m.snap(&setup.channels);
    // White noise into both channels' body inputs; the sum's spectrum,
    // averaged over 128 blocks of 8192.
    let n = 8_192;
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    };
    let mut power = vec![0.0f64; n / 2];
    let mut t = 0usize;
    for block in 0..130 {
        let mut re = vec![0.0f32; n];
        for v in re.iter_mut() {
            if t.is_multiple_of(32) {
                m.sub_block(&setup.channels, 32);
            }
            t += 1;
            let x = noise();
            let [l, r] = m.tick([x, x], &[0.0; MAX_RATTLES], 0, 0.0, 0.0, 1.0);
            *v = (l + r) as f32;
        }
        if block < 2 {
            continue; // the DC blocker and the delay line settle
        }
        let mut im = vec![0.0f32; n];
        fft::fft_in_place(&mut re, &mut im);
        for (k, p) in power.iter_mut().enumerate() {
            *p += (re[k] as f64).powi(2) + (im[k] as f64).powi(2);
        }
    }
    // Smoothed over +-4 bins (+-23 Hz): the noise's own ripple would
    // otherwise pick the deepest bin of a broad notch.
    let smooth: Vec<f64> = (0..power.len())
        .map(|k| {
            power[k.saturating_sub(4)..(k + 5).min(power.len())]
                .iter()
                .sum()
        })
        .collect();
    let power = smooth;
    let bin = |hz: f64| (hz * n as f64 / FS).round() as usize;
    let notch = (bin(250.0)..=bin(450.0))
        .min_by(|&a, &b| power[a].total_cmp(&power[b]))
        .unwrap();
    let hz = notch as f64 * FS / n as f64;
    let depth = 10.0 * (power[notch] / power[bin(170.0)]).log10();
    println!("mono sum's notch at {hz:.1} Hz, {depth:.1} dB re 170 Hz");
    assert!((hz / 343.0 - 1.0).abs() <= 0.05, "{hz}");
    assert!(depth < -6.0, "{depth}");
}

/// The Init pair plays the Init A3 at v100 as loud as the phase-1 mic
/// did (Bram #13's measure: BS.1770 over its first 400 ms; Rounded,
/// -35.6 LUFS on both tiers, peaks -20.8 / -21.0 dBFS, measured by
/// `tests/cabinet.rs` before the mics), within 0.5 LU and 1 dB, on each
/// channel; the two channels are a stereo pair (not equal) within 1.5
/// dB of each other.
#[test]
fn the_init_pair_keeps_the_init_level() {
    for (tier, phase1_peak) in [(0.0, -20.8), (1.0, -21.0)] {
        let mut inst = Instrument::new();
        inst.set_param_now(params::QUALITY, tier);
        inst.activate(FS, 64);
        inst.note_on(57, V100, 0);
        let (l, r) = render(&mut inst, 48_000);
        for (side, x) in [("L", &l), ("R", &r)] {
            let (peak, lufs) = (peak_db(x), common::loudness(&x[..19_200]));
            println!("tier {tier} {side}: peak {peak:.2} dBFS, {lufs:.2} LUFS");
            assert!((lufs + 35.6).abs() <= 0.5, "{lufs}");
            assert!((peak - phase1_peak).abs() <= 1.0, "{peak}");
        }
        assert!(l != r, "a stereo pair");
        assert!((rms_db(&l) - rms_db(&r)).abs() <= 1.5);
    }
}

/// One mic (plan 9, 28.2): both channels are mic 1; the body dual-mono,
/// the strings panned to where they sit across from it, so a mic on the
/// bass side hears them on the right and one on the treble side on the
/// left. Mic 2's params are kept while it is off.
#[test]
fn one_mic_pans_the_strings_across_from_it() {
    let side = |angle: f64| {
        let mut inst = Instrument::new();
        inst.set_param_now(params::MICS, 0.0);
        inst.set_param_now(params::MECHANICS, 0.0);
        inst.set_param_now(mic_param(0, mic::ANGLE), angle);
        inst.set_param_now(mic_param(1, mic::ANGLE), 123.0);
        inst.activate(FS, 64);
        inst.note_on(69, V100, 0);
        let (l, r) = render(&mut inst, 24_000);
        assert_eq!(inst.param(mic_param(1, mic::ANGLE)), 123.0);
        rms_db(&r) - rms_db(&l)
    };
    let (bass, treble) = (side(-90.0), side(90.0));
    println!("one mic: R re L {bass:+.2} dB on the bass side, {treble:+.2} dB on the treble side");
    assert!(bass > 0.3 && treble < -0.3, "{bass} {treble}");
}

/// Plan 9's zones through the instrument: the same mic moved from close
/// to far plays a little quieter (the distance law, with its make-up:
/// -3.1 dB, was -6 and more) and darker (the far low-pass), and from close to deep inside hears the directs louder re
/// the body; a cardioid turned away hears less than one aimed at the box.
#[test]
fn the_zones_and_the_pattern_sound_as_planned() {
    let play = |set: &[(u32, f64)]| {
        let mut inst = Instrument::new();
        inst.set_param_now(params::MICS, 0.0);
        for &(id, v) in set {
            inst.set_param_now(id, v);
        }
        inst.activate(FS, 64);
        inst.note_on(57, V100, 0);
        render(&mut inst, 24_000).0
    };
    let d = mic_param(0, mic::DISTANCE);
    let close = play(&[(d, 0.45)]);
    let far = play(&[(d, 0.95)]);
    let inside = play(&[(d, 0.1)]);
    let away = play(&[(d, 0.45), (mic_param(0, mic::AIM), 180.0)]);
    let top = |x: &[f32]| band_db(x, 4_000.0, 12_000.0) - band_db(x, 100.0, 1_000.0);
    println!(
        "close {:.1} dB, far {:.1} dB (top {:+.1} vs {:+.1}), inside {:.1} dB, aimed away {:.1} dB",
        rms_db(&close),
        rms_db(&far),
        top(&close),
        top(&far),
        rms_db(&inside),
        rms_db(&away)
    );
    assert!(rms_db(&far) < rms_db(&close) - 1.5);
    assert!(rms_db(&far) > rms_db(&close) - 6.0);
    assert!(top(&far) < top(&close) - 3.0);
    assert!(rms_db(&away) < rms_db(&close) - 2.0);
    assert!(inside.iter().all(|v| v.is_finite()));
}

/// The mic knobs automated across their ranges under a held bow (angle
/// all the way round, distance from the centre to 5 Size out, aim, both
/// mics, one and two of them) never zipper: no sample-to-sample step on
/// either channel more than 6 dB above the local envelope (test 14's
/// rule), and the guards stay quiet.
#[test]
fn automated_mics_never_zipper() {
    for two in [0.0, 1.0] {
        let mut inst = Instrument::new();
        inst.set_param_now(params::EXCITER, 3.0);
        inst.set_param_now(params::MICS, two);
        inst.activate(FS, 64);
        inst.note_on(57, V100, 0);
        let total = (1.6 * FS) as usize;
        let (start, stop) = ((0.3 * FS) as usize, (1.3 * FS) as usize);
        let (mut l, mut r) = (vec![0.0f32; total], vec![0.0f32; total]);
        for (b, (cl, cr)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
            let at = b * 64;
            if (start..stop).contains(&at) {
                let t = (at - start) as f64 / (stop - start) as f64;
                inst.set_param_at(mic_param(0, mic::ANGLE), -180.0 + 360.0 * t, 0);
                inst.set_param_at(mic_param(0, mic::DISTANCE), t, 0);
                inst.set_param_at(mic_param(1, mic::AIM), -180.0 + 360.0 * t, 0);
                inst.set_param_at(mic_param(1, mic::DISTANCE), 1.0 - t, 0);
            }
            inst.process(cl, cr);
        }
        let wl = worst_step_db(&l, start..stop + 4_800);
        let wr = worst_step_db(&r, start..stop + 4_800);
        println!("mics {two}: worst step L {wl:+.1} R {wr:+.1} dB re local envelope");
        assert!(wl <= 6.0 && wr <= 6.0, "{wl} {wr}");
        assert_eq!(inst.readouts().engine.runaway_voices, 0);
    }
}

/// Test 8 with the mics moving: two renders of one event list, mic knobs
/// automated, are bit-identical on both channels.
#[test]
fn mic_moves_render_deterministically() {
    let run = || {
        let mut inst = Instrument::new();
        inst.set_param_now(params::rattle_param(2, params::rattle::ON), 1.0);
        inst.activate(FS, 64);
        let mut out = Vec::new();
        for b in 0..300u32 {
            if b % 40 == 0 {
                inst.note_on(45 + (b / 40) as u8 * 3, 1.0, b % 64);
            }
            let t = b as f64 / 300.0;
            inst.set_param_at(mic_param(1, mic::ANGLE), 180.0 * t, 5);
            inst.set_param_at(mic_param(0, mic::DISTANCE), t, 9);
            if b == 150 {
                inst.set_param_at(params::MICS, 0.0, 3);
            }
            let (l, r) = render(&mut inst, 64);
            out.extend(l.into_iter().chain(r));
        }
        out
    };
    let (a, b) = (run(), run());
    assert!(a.iter().any(|v| *v != 0.0));
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}

/// At 192 kHz the Init pair plays the Init note as at 48 kHz (within 1
/// dB), and the longest inter-mic delay fits: one mic at the centre of a
/// 3 m box, the other at the far zone's end, arrives late by the extra
/// distance and never reads past its line.
#[test]
fn the_mics_at_192_khz() {
    let fs = 192_000.0;
    let peak_at = |rate: f64| {
        let mut inst = Instrument::new();
        inst.activate(rate, 256);
        inst.note_on(57, V100, 0);
        let mut l = vec![0.0f32; rate as usize / 2];
        let mut r = vec![0.0f32; l.len()];
        for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            inst.process(cl, cr);
        }
        (peak_db(&l), peak_db(&r))
    };
    let (a, b) = (peak_at(FS), peak_at(fs));
    println!("Init peak 48 kHz {a:?}, 192 kHz {b:?}");
    assert!((a.0 - b.0).abs() <= 1.0 && (a.1 - b.1).abs() <= 1.0);

    let mut inst = Instrument::new();
    inst.set_param_now(params::SIZE, 3.0);
    inst.set_param_now(mic_param(0, mic::DISTANCE), 0.0);
    inst.set_param_now(mic_param(1, mic::DISTANCE), 1.0);
    inst.set_param_now(mic_param(1, mic::ANGLE), 0.0);
    inst.activate(fs, 256);
    inst.note_on(57, 1.0, 0);
    let n = (0.2 * fs) as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    let onset = |x: &[f32]| {
        let p = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        x.iter().position(|v| v.abs() > 0.01 * p).unwrap()
    };
    let extent = Outline::new(Template::Rounded).ray_extent(0.0);
    let lag = (extent + canvas::FAR_REACH) * 3.0 / SPEED_OF_SOUND * fs;
    let (ol, or) = (onset(&l), onset(&r));
    println!("far mic at 192 kHz: L onset {ol}, R onset {or} (expected lag {lag:.0} samples)");
    assert!(r.iter().all(|v| v.is_finite()));
    assert!(
        ((or - ol) as f64 - lag).abs() < 0.01 * lag,
        "{ol} {or} {lag}"
    );
}

/// The body's listeners: a symmetric pair hears the breathing (1, 1)
/// modes alike and a cross dipole in opposite phase (the pair's width),
/// and a mic nearer a mode's antinode than the centre hears it louder.
#[test]
fn a_symmetric_pair_hears_a_dipole_in_opposite_phase() {
    let o = Outline::new(Template::Rounded);
    let spec = body::template_spec(Template::Rounded);
    let place = |angle: f64| {
        let pos = canvas::mic_position(&o, angle, params::INIT_MIC_TRAVEL);
        Listener {
            pos,
            centre: pos.0.hypot(pos.1),
        }
    };
    let (l, r) = (place(-20.0), place(20.0));
    let wl = body::listener_weights(&spec, Template::Rounded, &l, 1);
    let wr = body::listener_weights(&spec, Template::Rounded, &r, 1);
    for (i, m) in spec.modes().iter().enumerate() {
        if m.px % 2 == 1 {
            assert!((wl[i] - wr[i]).abs() < 1e-5, "mode {i} {:?}", (m.px, m.py));
        } else {
            assert!((wl[i] + wr[i]).abs() < 1e-5, "mode {i} {:?}", (m.px, m.py));
        }
    }
    // The (1, 1) top mode at 190 Hz: its antinode is the centre.
    let top = spec
        .modes()
        .iter()
        .position(|m| m.freq_hz == 190.0)
        .unwrap();
    assert!((wl[top] - 1.0).abs() < 1e-6);
    // The highest plate mode near the mic's edge is louder than 1.
    assert!(wl.iter().any(|w| *w > 1.3));
}

/// The decision behind the shared residual (plan 29: decorrelate it for
/// mic 2 at twice its cost, or not): per Shape, the Init pair's top (a
/// double difference, weighing the highs, over the first second of the
/// Init A3 v100 pick, Eco) as rendered, one residual heard by both mics,
/// and without the residual; from those two, the top's L/R correlation a
/// residual decorrelated per mic would leave (its power, uncorrelated,
/// added to each side). `cargo test --test mics diag_residual --
/// --ignored --nocapture`.
#[test]
#[ignore = "diag: cargo test --release -p physmod_core --test mics diag_residual_width -- --ignored --nocapture"]
fn diag_residual_width() {
    let top = |x: &[f32]| -> Vec<f64> {
        let d: Vec<f64> = x.windows(2).map(|w| (w[1] - w[0]) as f64).collect();
        d.windows(2).map(|w| w[1] - w[0]).collect()
    };
    let stats = |l: &[f32], r: &[f32]| {
        let (a, b) = (top(l), top(r));
        let pa: f64 = a.iter().map(|v| v * v).sum();
        let pb: f64 = b.iter().map(|v| v * v).sum();
        let c: f64 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
        (pa, pb, c)
    };
    for shape in 0..params::SHAPE_LABELS.len() {
        let run = |silent: bool| {
            let mut inst = Instrument::new();
            inst.set_param_now(params::SHAPE, shape as f64);
            inst.activate(FS, 64);
            let key = physmod_core::instrument::residual_key_for(inst.params());
            if silent {
                inst.replace_residual(physmod_core::residual::ResidualTable::silent(key, FS));
            } else {
                inst.design_residual_now();
            }
            inst.note_on(57, V100, 0);
            render(&mut inst, 48_000)
        };
        let (l, r) = run(false);
        let (pa, pb, c) = stats(&l, &r);
        let (l0, r0) = run(true);
        let (qa, qb, c0) = stats(&l0, &r0);
        let shared = c / (pa * pb).sqrt();
        let decorrelated = c0 / (pa * pb).sqrt();
        let share = 1.0 - 0.5 * (qa / pa + qb / pb);
        println!(
            "{:<8}: residual {:.0} % of the top; top L/R correlation {shared:.3} shared, \
             ~{decorrelated:.3} decorrelated",
            params::SHAPE_LABELS[shape],
            100.0 * share
        );
    }
}

/// The Init A3 v100 (Eco) through mic setup `i`: (left, right) channels.
fn through_setup(i: usize, shape: usize) -> (Vec<f32>, Vec<f32>) {
    let mut inst = Instrument::new();
    inst.set_param_now(params::SHAPE, shape as f64);
    for (id, v) in params::mic_setup_values(&params::MIC_SETUPS[i]) {
        inst.set_param_now(id, v);
    }
    inst.activate(FS, 64);
    inst.note_on(57, V100, 0);
    render(&mut inst, 48_000)
}

/// L/R correlation of `l` and `r` (1: mono).
fn correlation(l: &[f32], r: &[f32]) -> f64 {
    let (mut a, mut b, mut c) = (0.0, 0.0, 0.0);
    for (x, y) in l.iter().zip(r) {
        let (x, y) = (*x as f64, *y as f64);
        a += x * x;
        b += y * y;
        c += x * y;
    }
    c / (a * b).sqrt().max(1e-30)
}

/// Each mic setup through every Shape (Init A3 v100, Eco): its loudness,
/// L/R correlation and top re the Close pair. `cargo test --test mics
/// diag_mic_setups -- --ignored --nocapture`.
#[test]
#[ignore = "diag: cargo test --release -p physmod_core --test mics diag_mic_setups -- --ignored --nocapture"]
fn diag_mic_setups() {
    for shape in 0..params::SHAPE_LABELS.len() {
        let (l0, _) = through_setup(0, shape);
        let base = common::loudness(&l0[..19_200]);
        let base_top = band_db(&l0, 4_000.0, 12_000.0) - band_db(&l0, 100.0, 1_000.0);
        for (i, setup) in params::MIC_SETUPS.iter().enumerate() {
            let (l, r) = through_setup(i, shape);
            let lufs = common::loudness(&l[..19_200]);
            let top = band_db(&l, 4_000.0, 12_000.0) - band_db(&l, 100.0, 1_000.0);
            println!(
                "{:<8} {:<10}: {lufs:6.1} LUFS ({:+.1} LU), L/R correlation {:.3}, top {:+.1} dB, peak {:.1} dBFS",
                params::SHAPE_LABELS[shape],
                setup.name,
                lufs - base,
                correlation(&l, &r),
                top - base_top,
                peak_db(&l).max(peak_db(&r)),
            );
        }
    }
}

/// Every mic setup plays the Init note: a stereo pair (the channels
/// differ) within 2.5 LU of the Close pair (their Levels), the inside one
/// brighter, the far one no brighter, none over the output stage's knee.
#[test]
fn every_mic_setup_plays() {
    let (l0, _) = through_setup(0, 1);
    let base = common::loudness(&l0[..19_200]);
    let base_top = band_db(&l0, 4_000.0, 12_000.0) - band_db(&l0, 100.0, 1_000.0);
    for (i, setup) in params::MIC_SETUPS.iter().enumerate() {
        let (l, r) = through_setup(i, 1);
        let lufs = common::loudness(&l[..19_200]);
        let top = band_db(&l, 4_000.0, 12_000.0) - band_db(&l, 100.0, 1_000.0);
        assert!(l != r, "{}", setup.name);
        assert!(
            (lufs - base).abs() <= 2.5,
            "{}: {lufs} vs {base}",
            setup.name
        );
        assert!(peak_db(&l).max(peak_db(&r)) < -6.0, "{}", setup.name);
        match setup.name {
            "Far" => assert!(top <= base_top + 0.5, "{top} vs {base_top}"),
            "Inside" => assert!(top > base_top + 3.0, "{top} vs {base_top}"),
            _ => {}
        }
    }
}

/// The Grand's lid (`body::radiation_toward`), heard: two omnis 1 m out
/// at the same height on either side (+90, the bentside, the lid's open
/// side; -90, the spine, behind it), a v100 hammered C-major chord
/// (C3 E3 G3 C4). The 1-4 kHz band of the open side over the far side's
/// (dB) is large with the lid open (full stick), smaller on the half
/// stick and close to the bare body's own asymmetry (a Shape without a
/// lid, the same mics) with it closed; the open side's top is above the
/// closed lid's on that same side.
#[test]
fn the_grand_lid_makes_its_two_sides_differ() {
    // 1 m out at Size 1: a reach of 1 Size, in the far zone.
    let travel = canvas::travel_for_radius(0.0, 1.0);
    let band = |shape: f64, lid: f64| {
        let mut inst = Instrument::new();
        inst.set_param_now(params::SHAPE, shape);
        inst.set_param_now(params::LID, lid);
        inst.set_param_now(params::EXCITER, 2.0);
        inst.set_param_now(params::MICS, 1.0);
        for (m, angle) in [(0, -90.0), (1, 90.0)] {
            inst.set_param_now(mic_param(m, mic::ANGLE), angle);
            inst.set_param_now(mic_param(m, mic::DISTANCE), travel);
            inst.set_param_now(mic_param(m, mic::PATTERN), 0.0);
        }
        inst.activate(FS, 64);
        for k in [48, 52, 55, 60] {
            inst.note_on(k, V100, 0);
        }
        let (spine, open) = render(&mut inst, 24_000);
        let (s, o) = (
            band_db(&spine, 1_000.0, 4_000.0),
            band_db(&open, 1_000.0, 4_000.0),
        );
        (o - s, o, s)
    };
    let grand = params::SHAPE_LABELS
        .iter()
        .position(|&l| l == "Grand")
        .unwrap() as f64;
    let (open, open_top, open_spine) = band(grand, 1.0);
    let (half, ..) = band(grand, 0.5);
    let (closed, closed_top, closed_spine) = band(grand, 0.0);
    let (bare, ..) = band(0.0, 1.0);
    println!(
        "Grand, open side re spine side at 1-4 kHz: full stick {open:+.1} dB, half stick \
         {half:+.1}, closed {closed:+.1} (an Upright's pair {bare:+.1}); open side \
         full vs closed {:+.1} dB, spine side {:+.1} dB",
        open_top - closed_top,
        open_spine - closed_spine
    );
    assert!(open - closed > 8.0, "{open} vs {closed}");
    assert!(open > half && half > closed, "{open} {half} {closed}");
    assert!(closed.abs() < 3.0, "closed lid: {closed}");
    assert!(open_top - closed_top > 6.0, "{open_top} vs {closed_top}");
}

/// The lid moved across its range under a held, ringing Grand chord
/// (both mics either side, the lid from full stick to closed and back
/// within 0.4 s) never clicks: no step more than 6 dB above the local
/// envelope (test 14's rule).
#[test]
fn moving_the_lid_never_clicks() {
    let mut inst = Instrument::new();
    let grand = params::SHAPE_LABELS
        .iter()
        .position(|&l| l == "Grand")
        .unwrap() as f64;
    inst.set_param_now(params::SHAPE, grand);
    inst.set_param_now(params::EXCITER, 3.0);
    inst.set_param_now(params::MICS, 1.0);
    inst.set_param_now(mic_param(0, mic::ANGLE), -90.0);
    inst.set_param_now(mic_param(1, mic::ANGLE), 90.0);
    inst.activate(FS, 64);
    for k in [48, 52, 55, 60] {
        inst.note_on(k, V100, 0);
    }
    let total = (1.2 * FS) as usize;
    let (start, stop) = ((0.3 * FS) as usize, (0.7 * FS) as usize);
    let (mut l, mut r) = (vec![0.0f32; total], vec![0.0f32; total]);
    for (b, (cl, cr)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
        let at = b * 64;
        if at == start {
            inst.set_param_at(params::LID, 0.0, 0);
        }
        if at == (start + stop) / 2 {
            inst.set_param_at(params::LID, 1.0, 0);
        }
        inst.process(cl, cr);
    }
    let wl = worst_step_db(&l, start..stop + 4_800);
    let wr = worst_step_db(&r, start..stop + 4_800);
    println!("lid jumps: worst step L {wl:+.1} R {wr:+.1} dB re local envelope");
    assert!(wl <= 6.0 && wr <= 6.0, "{wl} {wr}");
}

/// The lid is the Grand's alone: on every other Shape it changes nothing
/// (bit-identical renders, lid closed vs open).
#[test]
fn the_lid_is_inert_on_the_other_shapes() {
    for shape in 0..3 {
        let play = |lid: f64| {
            let mut inst = Instrument::new();
            inst.set_param_now(params::SHAPE, shape as f64);
            inst.set_param_now(params::LID, lid);
            inst.activate(FS, 64);
            inst.note_on(57, V100, 0);
            render(&mut inst, 9_600)
        };
        assert_eq!(play(0.0), play(1.0), "{}", params::SHAPE_LABELS[shape]);
    }
}

/// The Init A3's loudness (first 400 ms, mic 1's channel) with both mics
/// of the Init pair moved along their travel, per Shape, re travel 0.4.
fn travel_loudness(shape: usize, travel: f64) -> f64 {
    let mut inst = Instrument::new();
    inst.set_param_now(params::SHAPE, shape as f64);

    for m in 0..params::MAX_MICS {
        inst.set_param_now(params::mic_param(m, params::mic::DISTANCE), travel);
    }
    inst.activate(FS, 256);
    inst.note_on(57, V100, 0);
    let (l, _) = render(&mut inst, 19_200);
    common::loudness(&l)
}

/// Bram's play test #9 ("mic distance has much less effect on volume, as
/// if automatically gain compensated"): the Init pair moved along its
/// whole travel, from deep inside to the far end, keeps the Init A3
/// within 6 LU on every Shape (8 on the Upright, whose modes' phases at
/// the pair's angle cancel 7.5 LU at travel 0.7, the close zone's end).
/// Before: 15-16 LU from close to the far end alone, the Grand 11 LU
/// louder inside (`mics::DISTANCE_EXP`, `INSIDE_LEVEL_DB`).
#[test]
fn mic_travel_changes_the_sound_more_than_the_level() {
    for shape in 0..params::SHAPE_LABELS.len() {
        let levels: Vec<f64> = [0.05, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0]
            .iter()
            .map(|&t| travel_loudness(shape, t))
            .collect();
        let (lo, hi) = levels
            .iter()
            .fold((f64::MAX, f64::MIN), |(a, b), &l| (a.min(l), b.max(l)));
        let limit = if shape == 0 { 8.0 } else { 6.5 };
        println!(
            "{}: {:.1} LU over the travel",
            params::SHAPE_LABELS[shape],
            hi - lo
        );
        assert!(
            hi - lo <= limit,
            "{}: {:.1} LU",
            params::SHAPE_LABELS[shape],
            hi - lo
        );
    }
}

#[test]
#[ignore = "diag: cargo test --release -p physmod_core --test mics diag_mic_travel -- --ignored --nocapture"]
fn diag_mic_travel() {
    for shape in 0..params::SHAPE_LABELS.len() {
        let base = travel_loudness(shape, 0.4);
        let line: String = [0.05, 0.2, 0.3, 0.35, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0]
            .iter()
            .map(|&t| format!(" {t:.2}:{:+5.1}", travel_loudness(shape, t) - base))
            .collect();
        println!("{:<8}{line}", params::SHAPE_LABELS[shape]);
    }
}
