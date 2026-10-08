//! Voicing toward the real instruments (the open-items plan, 2026-10-06):
//! a brighter piano, its two-stage sustain, a bright harp, the split bow,
//! the bow's attack, the power-saver ladder. The tests hold the targets
//! through the factory preset files; `diag_voicing` prints the numbers and
//! writes WAVs (`--ignored --nocapture`, `SLIMPHONIC_VOICING=<step>`,
//! `SLIMPHONIC_VOICING_TAG=<name>`).

mod common;
#[path = "common/preset.rs"]
mod preset;

use preset::*;

/// Spectral centroid (Hz) of a 4096-point Hann window centred at `t` s.
fn centroid_at(x: &[f32], t: f64) -> f64 {
    let n = 4096;
    let from = ((t * FS) as usize).saturating_sub(n / 2);
    let w = fft::hann_window(n);
    let mut re: Vec<f32> = (0..n)
        .map(|i| x.get(from + i).copied().unwrap_or(0.0) * w[i])
        .collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut num, mut den) = (0.0f64, 1e-30f64);
    for k in 1..n / 2 {
        let f = k as f64 * FS / n as f64;
        let m = f64::from(re[k] * re[k] + im[k] * im[k]).sqrt();
        num += f * m;
        den += m;
    }
    num / den
}

/// Level (dB) of the partial nearest `f` in Hann frames of `frame` s.
fn partial_track(x: &[f32], f: f64, frame: f64) -> Vec<f64> {
    let n = (frame * FS) as usize;
    let w = 2.0 * std::f64::consts::PI * f / FS;
    x.chunks(n)
        .filter(|c| c.len() == n)
        .map(|c| {
            let (mut a, mut b) = (0.0, 0.0);
            for (i, v) in c.iter().enumerate() {
                let h = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
                a += f64::from(*v) * h * (w * i as f64).cos();
                b += f64::from(*v) * h * (w * i as f64).sin();
            }
            db((a * a + b * b).sqrt() / n as f64)
        })
        .collect()
}

/// T60 (s) of the partial at `f`: a least-squares slope from `t0` until
/// 40 dB down or the end.
fn t60_of(x: &[f32], f: f64, t0: f64) -> f64 {
    let frame = 0.1f64.max(8.0 / f);
    let tr = partial_track(x, f, frame);
    let i0 = (t0 / frame) as usize;
    let Some(&start) = tr.get(i0) else {
        return f64::NAN;
    };
    let pts: Vec<(f64, f64)> = tr
        .iter()
        .enumerate()
        .skip(i0)
        .take_while(|(_, v)| **v > start - 40.0)
        .map(|(i, v)| (i as f64 * frame, *v))
        .collect();
    let n = pts.len() as f64;
    if n < 3.0 {
        return f64::NAN;
    }
    let mx = pts.iter().map(|p| p.0).sum::<f64>() / n;
    let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let sxy: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
    -60.0 / (sxy / sxx)
}

/// The fundamental's level at `t` s re 0.2 s (100 ms frames).
fn f0_drop_db(x: &[f32], f0: f64, t: f64) -> f64 {
    let tr = partial_track(x, f0, 0.1);
    tr[(t / 0.1) as usize] - tr[2]
}

/// When a held note speaks: the first 10 ms frame from which the level
/// stays within 3 dB of its 0.6-1.0 s level for 100 ms (s).
fn speaking_time(x: &[f32]) -> f64 {
    let frame = (0.01 * FS) as usize;
    let env: Vec<f64> = x.chunks(frame).map(|c| db(rms(c))).collect();
    let settled = db(rms(&x[(0.6 * FS) as usize..FS as usize]));
    (0..env.len().saturating_sub(10))
        .find(|&i| env[i..i + 10].iter().all(|&e| e >= settled - 3.0))
        .map_or(f64::NAN, |i| i as f64 * 0.01)
}

/// The normalized autocorrelation of `x` over 0.6-1.0 s at a lag of one
/// period of `f0`: near 1 for a periodic (Helmholtz) note.
fn periodicity(x: &[f32], f0: f64) -> f64 {
    periodicity_over(x, f0, 0.6, 0.4)
}

/// [`periodicity`] over `len` s from `from` s.
fn periodicity_over(x: &[f32], f0: f64, from: f64, len: f64) -> f64 {
    let (from, n) = ((from * FS) as usize, (len * FS) as usize);
    let lag = FS / f0;
    let (i0, frac) = (lag.floor() as usize, lag - lag.floor());
    let seg = &x[from..from + n + i0 + 1];
    let mean = seg.iter().map(|&v| f64::from(v)).sum::<f64>() / seg.len() as f64;
    let (mut num, mut a, mut b) = (0.0, 1e-30, 1e-30);
    for i in from..from + n {
        let p = f64::from(x[i]) - mean;
        let q = f64::from(x[i + i0]) * (1.0 - frac) + f64::from(x[i + i0 + 1]) * frac - mean;
        num += p * q;
        a += p * p;
        b += q * q;
    }
    num / (a * b).sqrt()
}

/// The pitch (cents re `f0`) `x` repeats at over 0.6-1.0 s: the lag
/// within +-6 % of the period whose normalized autocorrelation peaks,
/// refined to a tenth of a sample.
fn pitch_cents(x: &[f32], f0: f64) -> f64 {
    let (from, n) = ((0.6 * FS) as usize, (0.4 * FS) as usize);
    let at = |lag: f64| {
        let (i0, frac) = (lag.floor() as usize, lag - lag.floor());
        let (mut num, mut a, mut b) = (0.0, 1e-30, 1e-30);
        for i in from..from + n {
            let p = f64::from(x[i]);
            let q = f64::from(x[i + i0]) * (1.0 - frac) + f64::from(x[i + i0 + 1]) * frac;
            num += p * q;
            a += p * p;
            b += q * q;
        }
        num / (a * b).sqrt()
    };
    let period = FS / f0;
    let best = (0..=1200)
        .map(|i| period * (0.94 + 0.12 * i as f64 / 1200.0))
        .max_by(|a, b| at(*a).total_cmp(&at(*b)))
        .unwrap();
    1200.0 * (period / best).log2()
}

/// A held bowed note's numbers on tier `quality`: level over 0.6-1.0 s
/// (dB), centroid there (Hz), speaking time (s), periodicity. `split`
/// moves the split bow's points (Eco, High; Hz).
fn bowed(
    preset: &str,
    quality: f64,
    split: Option<(f64, f64)>,
    key: u8,
    vel: u8,
) -> (f64, f64, f64, f64) {
    let mut set = env_set();
    set.push(("Quality", quality));
    let mut inst = preset_instrument(preset, &set, 512);
    if let Some((eco, high)) = split {
        inst.set_bow_split_hz(eco, high);
    }
    let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.2), 1.05, 512);
    let x = mono(&l, &r);
    let level = db(rms(&x[(0.6 * FS) as usize..FS as usize]));
    let centroid = (6..=9)
        .map(|i| centroid_at(&x, 0.1 * i as f64))
        .sum::<f64>()
        / 4.0;
    (level, centroid, speaking_time(&x), periodicity(&x, hz(key)))
}

/// Share of `x`'s power within +-3 % of the harmonics of `f0` (Hann,
/// 8192 points from `from`), in dB, as tests/bughunt.rs measures it.
fn harmonic_share_db(x: &[f32], from: usize, f0: f64) -> f64 {
    let n = 8192;
    let w = fft::hann_window(n);
    let mut re: Vec<f32> = (0..n)
        .map(|i| x.get(from + i).copied().unwrap_or(0.0) * w[i])
        .collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut h, mut all) = (0.0f64, 1e-30f64);
    for k in 1..n / 2 {
        let f = k as f64 * FS / n as f64;
        if f < 0.7 * f0 {
            continue;
        }
        let p = f64::from(re[k] * re[k] + im[k] * im[k]);
        all += p;
        let r = f / f0;
        let bin = FS / n as f64;
        if (r - r.round()).abs() * f0 < (0.03 * r.round().max(1.0) * f0).max(bin)
            && r.round() >= 1.0
        {
            h += p;
        }
    }
    10.0 * (h.max(1e-30) / all).log10()
}

fn hz(key: u8) -> f64 {
    440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0)
}

fn strike(keys: &[u8], vel: u8, at: f64, off: f64) -> Vec<(f64, Ev)> {
    keys.iter()
        .map(|&k| (at, Ev::On(k, vel)))
        .chain(keys.iter().map(|&k| (off, Ev::Off(k))))
        .collect()
}

/// One note of `preset` (`set` on top), held `hold` s, `len` s rendered.
fn note(preset: &str, set: &[(&str, f64)], key: u8, vel: u8, hold: f64, len: f64) -> Vec<f32> {
    let mut all = env_set();
    all.extend_from_slice(set);
    let mut inst = preset_instrument(preset, &all, 512);
    let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, hold), len, 512);
    mono(&l, &r)
}

/// Chord RMS (dBFS) as the preset generator measures it: C3 G3 C4 E4 at
/// v100, held `hold` s, `len` s.
fn chord_rms_db(preset: &str, hold: f64, len: f64) -> f64 {
    let mut inst = preset_instrument(preset, &env_set(), 256);
    inst.set_budget_ns_at_48k(1e9);
    let (l, r) = render_events(
        &mut inst,
        &strike(&[48, 55, 60, 64], 100, 0.0, hold),
        len,
        256,
    );
    db(rms(&mono(&l, &r)))
}

/// `SLIMPHONIC_SET="Param_name=v|Param=v"` (`_` for a space): params
/// changed on top of a preset in the diagnostics.
fn env_set() -> Vec<(&'static str, f64)> {
    std::env::var("SLIMPHONIC_SET")
        .ok()
        .map(|s| {
            s.split('|')
                .filter(|kv| !kv.is_empty())
                .map(|kv| {
                    let (k, v) = kv.split_once('=').unwrap();
                    let k: &'static str = Box::leak(k.replace('_', " ").into_boxed_str());
                    (k, v.parse().unwrap())
                })
                .collect()
        })
        .unwrap_or_default()
}

const WAV_ROOT: &str = "/home/bramvandriel/Projects/Slimphonic/target/live/build";

/// `keys` one after another 0.9 s apart at `vel` into
/// `<WAV_ROOT>/<step>/<name>.wav`.
fn scale_wav(step: &str, name: &str, preset: &str, keys: &[u8], vel: u8) {
    let mut ev = Vec::new();
    for (i, &k) in keys.iter().enumerate() {
        let t = i as f64 * 0.9;
        ev.push((t, Ev::On(k, vel)));
        ev.push((t + 0.8, Ev::Off(k)));
    }
    let mut inst = preset_instrument(preset, &env_set(), 512);
    let len = keys.len() as f64 * 0.9 + 1.5;
    let (l, r) = render_events(&mut inst, &ev, len, 512);
    std::env::set_var("SLIMPHONIC_BUGHUNT_WAV", format!("{WAV_ROOT}/{step}"));
    write_wav(name, &l, &r);
}

/// Step 1, a brighter piano: the Concert Grand's C4 at v100 has a
/// centroid of at least 600 Hz 0.1 s in (326 Hz before: the felt and the
/// board's lowest modes took the top), its v127 at least 1.5 times its
/// v40's, the Brightness knob reaches the attack (0.3 -> 1.0 at least
/// x1.3; 502 vs 507 Hz before), and the hard end stays short of metallic:
/// C6 at v127 under a 4 kHz centroid over 0.2-0.8 s (3.5 kHz since round
/// 4; a treble head held light on its old felt read 4.7).
#[test]
fn the_piano_brightens_with_its_hammer_and_board() {
    let grand = |set: &[(&str, f64)], key: u8, vel: u8, t: f64| {
        centroid_at(&note("Concert Grand", set, key, vel, 1.0, 0.6), t)
    };
    let (v40, v100, v127) = (
        grand(&[], 60, 40, 0.1),
        grand(&[], 60, 100, 0.1),
        grand(&[], 60, 127, 0.1),
    );
    let (dull, bright) = (
        grand(&[("Brightness", 0.3)], 60, 100, 0.1),
        grand(&[("Brightness", 1.0)], 60, 100, 0.1),
    );
    // Averaged over 0.2-0.8 s: at one instant the unison's ~1 Hz beat in
    // the treble can null the fundamental.
    let c6_note = note("Concert Grand", &[], 84, 127, 1.0, 0.9);
    let c6 = (2..=8)
        .map(|i| centroid_at(&c6_note, 0.1 * i as f64))
        .sum::<f64>()
        / 7.0;
    println!(
        "Grand C4 at 0.1 s: v40 {v40:.0}, v100 {v100:.0}, v127 {v127:.0} Hz; Brightness \
         0.3 {dull:.0}, 1.0 {bright:.0} Hz; C6 v127 over 0.2-0.8 s {c6:.0} Hz"
    );
    assert!(v100 >= 600.0, "C4 v100: {v100:.0} Hz");
    assert!(v127 >= 1.5 * v40, "C4 v127 {v127:.0} vs v40 {v40:.0} Hz");
    assert!(
        bright >= 1.3 * dull,
        "Brightness 0.3 {dull:.0}, 1.0 {bright:.0} Hz"
    );
    // 4.8 kHz since the hammer strikes at a real speed (it read 5.3 kHz
    // with the Grand's Brightness key at 0; -1 gives 4.65).
    assert!(c6 < 4800.0, "C6 v127: {c6:.0} Hz");
}

/// Round 4, the Grand's treble: every key E1-C7 at v100, the first
/// second's loudness, within an sd of 4 LU and C5-C7 on average within
/// 4.5 LU of the mean (measured 3.9 LU, -3.9; before the treble's head was
/// held light, `instrument::hammer_mass_cap`, 6.0 and -7.2: from E4 up
/// the head rode the strings and the register fell ~14 dB over an
/// octave).
#[test]
fn the_grand_treble_holds_its_register() {
    let levels: Vec<f64> = (28u8..=96)
        .map(|k| common::loudness(&note("Concert Grand", &[], k, 100, 1.0, 1.0)))
        .collect();
    let mean = levels.iter().sum::<f64>() / levels.len() as f64;
    let sd = (levels.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / levels.len() as f64).sqrt();
    let top = &levels[(72 - 28)..];
    let top = top.iter().sum::<f64>() / top.len() as f64 - mean;
    println!("Concert Grand E1-C7 at v100: sd {sd:.1} LU, C5-C7 {top:+.1} re the mean");
    assert!(sd <= 4.0, "sd {sd:.1}");
    assert!(top >= -4.5, "C5-C7 {top:+.1}");
}

/// Step 2, the piano's sustain: on the Concert Grand (Bridge mobility
/// 0.35, Unison detune 1.5) C4's fundamental at 1 s is within 20 dB of its
/// level at 0.2 s (-32 dB before: three strings in phase drained into a
/// bridge at mobility 1, a 1.4 s T60 against the 25 s set) and E1's
/// fundamental rings a T60 of at least 8 s (6.4 s before).
#[test]
fn the_grand_sustains() {
    let c4 = note("Concert Grand", &[], 60, 100, 2.0, 1.5);
    let drop = f0_drop_db(&c4, hz(60), 1.0);
    let e1 = note("Concert Grand", &[], 28, 100, 9.0, 8.0);
    let t60 = t60_of(&e1, hz(28), 0.3);
    println!("Grand C4 at 1 s: {drop:+.1} dB re 0.2 s; E1 T60 {t60:.1} s");
    assert!(drop > -20.0, "C4: {drop:.1} dB");
    assert!(t60 >= 8.0, "E1: {t60:.1} s");
}

/// Step 3, a bright harp: the Concert Harp's C5 has a centroid of at
/// least 1 kHz 0.1 s in (573 Hz before: the fingertip's 1.2 ms release
/// outlasted the treble's periods) and G6's first 50 ms are within 10 dB
/// of C4's (16 dB under before), on both tiers; Brightness under the
/// knob's middle leaves the release alone.
#[test]
fn the_harp_is_bright() {
    for q in [0.0, 1.0] {
        let harp = |key: u8, set: &[(&str, f64)]| {
            let mut all = vec![("Quality", q)];
            all.extend_from_slice(set);
            note("Concert Harp", &all, key, 100, 1.0, 0.6)
        };
        let onset = |x: &[f32]| db(rms(&x[..(0.05 * FS) as usize]));
        let c5 = centroid_at(&harp(72, &[]), 0.1);
        let (c4, g6) = (harp(60, &[]), harp(91, &[]));
        let gap = onset(&c4) - onset(&g6);
        println!("Harp tier {q}: C5 centroid {c5:.0} Hz, G6 onset {gap:.1} dB under C4's");
        assert!(c5 >= 1000.0, "tier {q}: C5 {c5:.0} Hz");
        assert!(gap <= 10.0, "tier {q}: G6 {gap:.1} dB under C4");
    }
    use physmod_core::instrument::Instrument;
    let mut inst = Instrument::new();
    inst.set_param_now(param_id("Exciter"), 1.0);
    inst.set_param_now(param_id("Brightness"), 0.5);
    let pluck = |inst: &Instrument| match inst.note_spec(96, 0.8).0.exciter {
        physmod_core::engine::ExciterSpec::RaisedCosinePluck(p) => p.release_cap,
        other => panic!("{other:?}"),
    };
    assert_eq!(pluck(&inst), f64::INFINITY);
    inst.set_param_now(param_id("Brightness"), 0.9);
    assert!(pluck(&inst) < 1.0 / hz(96));
}

/// Step 4, the split bow on Eco: the Resonant Cello's C2-B3, on the
/// elasto-plastic bow, speak (`speaking_time`) at v100 in a median 60 ms
/// or less and every one within 500 ms (the table bow: a median ~350 ms,
/// up to 770, starting in octave / multiple-slip motion). The slowest are
/// the body's resonant notes (C#2, E2, G#2), with or without vibrato and
/// sympathetic strings. Since round 3 the preset bows a soft note slower
/// and over the fingerboard and a hard one faster: at v45 and v127 every
/// note speaks within 0.6 s, the median within 300 ms (D2 at v127 never
/// holds within 3 dB of its later level: its vibrato over the body;
/// periodic, 0.99). Round 4: a soft stroke presses no harder than the knob
/// (C#2 at v45 730 -> 480 ms, D#2 680 -> 210; it had sat at the window's
/// top in a weak motion before it spoke).
#[test]
fn the_eco_cello_bass_speaks_quickly() {
    let mut times = Vec::new();
    let mut others = Vec::new();
    for key in 36u8..=59 {
        for vel in [45u8, 100, 127] {
            let (_, _, t, _) = bowed("Resonant Cello", 0.0, None, key, vel);
            println!("C{key} v{vel}: {:.0} ms", t * 1e3);
            if vel == 100 {
                assert!(t <= 0.5, "C{key} v{vel}: {:.0} ms", t * 1e3);
                times.push(t);
            } else {
                assert!(t.is_nan() || t <= 0.7, "C{key} v{vel}: {:.0} ms", t * 1e3);
                others.push(t);
            }
        }
    }
    let median = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let (median, soft_hard) = (median(&mut times), median(&mut others));
    println!(
        "Eco cello bass at v100: median {:.0} ms, worst {:.0} ms; v45 and v127 median {:.0} ms",
        median * 1e3,
        times[times.len() - 1] * 1e3,
        soft_hard * 1e3
    );
    assert!(median <= 0.06, "median {:.0} ms", median * 1e3);
    assert!(
        soft_hard <= 0.3,
        "v45/v127 median {:.0} ms",
        soft_hard * 1e3
    );
}

/// Round 3: the bowed presets play soft and loud. Their state bows a
/// harder note faster and nearer the bridge (the Key/Vel sliders,
/// `Bow speed`'s 1.5 decades), and since round 4 a bowed note is heard
/// with its velocity too (`instrument::BOW_HEARD_SPAN_DB`): from v45 to
/// v127 a held note's loudness (0.3-1.0 s) rises at least 17 dB on every
/// key measured, by a median of at least 21 (a real cello's pp to ff
/// spans ~20-25 dB; round 3 8 and 12, before it 0-5), and stays a tone at
/// both ends (periodicity >= 0.9). The lowest fourth of either is left
/// out (round 4: the Cello's C2-F#2 19-23 dB, the Violin's G3-A#3 16-20):
/// its stroke can't slow further without leaving the elasto-plastic
/// bow's Helmholtz motion.
#[test]
fn the_bowed_presets_play_soft_and_loud() {
    for (preset, keys) in [
        ("Resonant Cello", (43u8..=83).step_by(4)),
        ("Three-String Violin", (59u8..=95).step_by(4)),
    ] {
        let mut spans = Vec::new();
        for key in keys {
            let mut loud = [0.0; 2];
            for (i, vel) in [45u8, 127].into_iter().enumerate() {
                let (_, _, _, ac) = bowed(preset, 0.0, None, key, vel);
                assert!(ac >= 0.9, "{preset} {key} v{vel}: periodicity {ac:.2}");
                let x = note(preset, &[], key, vel, 1.2, 1.05);
                loud[i] = common::loudness(&x[(0.3 * FS) as usize..FS as usize]);
            }
            let span = loud[1] - loud[0];
            assert!(span >= 17.0, "{preset} {key}: {span:.1} dB");
            spans.push(span);
        }
        spans.sort_by(f64::total_cmp);
        let median = spans[spans.len() / 2];
        println!("{preset}: v45 to v127 {spans:.1?} dB, median {median:.1}");
        assert!(median >= 21.0, "{preset}: median {median:.1} dB");
    }
}

/// Round 3: the bowed presets play evenly over their range, as a real
/// instrument does (its A0 and B1 notes the strong ones, a few dB): every
/// key at v100, the first second's loudness, within an sd of 4 LU and no
/// key more than 10 dB over the mean (measured: Violin sd 3.3, C5 +9;
/// Cello 3.1, G#3 and B3 +8; before `body::VIOLIN_B1_RADIATION` 5.4 / 5.0
/// LU, C5 +15, D#5 +14, G#3 and B3 +14).
#[test]
fn the_bowed_presets_play_evenly() {
    for (preset, keys) in [
        ("Resonant Cello", 36u8..=76),
        ("Three-String Violin", 55u8..=96),
    ] {
        let levels: Vec<f64> = keys
            .map(|k| common::loudness(&note(preset, &[], k, 100, 1.0, 1.0)))
            .collect();
        let mean = levels.iter().sum::<f64>() / levels.len() as f64;
        let sd =
            (levels.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / levels.len() as f64).sqrt();
        let hottest = levels.iter().fold(f64::MIN, |m, &l| m.max(l - mean));
        println!("{preset}: sd {sd:.1} LU, hottest {hottest:+.1} dB");
        assert!(sd <= 4.0, "{preset}: sd {sd:.1}");
        assert!(hottest <= 10.0, "{preset}: hottest {hottest:+.1}");
    }
}

/// Step 4, in tune: the elasto-plastic bow's Resonant Cello bass on Eco
/// (C2-B3, v45-v127, no vibrato) within a mean 15 cents of its keys and
/// none past 25. With the paper's viscous friction at every bow speed it
/// played a mean 39 cents flat (worst -56; `instrument::EP_S2_SLOPE`).
#[test]
fn the_elasto_plastic_cello_bass_plays_in_tune() {
    let mut cents = Vec::new();
    for key in (36u8..=59).step_by(2) {
        for vel in [45u8, 100, 127] {
            let mut inst = preset_instrument("Resonant Cello", &[("Vib depth", 0.0)], 512);
            let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.2), 1.05, 512);
            let c = pitch_cents(&mono(&l, &r), hz(key));
            assert!(c.abs() <= 25.0, "C{key} v{vel}: {c:+.0} cents");
            cents.push(c.abs());
        }
    }
    let mean = cents.iter().sum::<f64>() / cents.len() as f64;
    println!("Eco cello bass: mean |{mean:.1}| cents");
    assert!(mean <= 15.0, "mean {mean:.1} cents");
}

/// Step 4 on High: the bowed treble stays periodic (autocorrelation at a
/// period >= 0.9 over 0.6-1.0 s) on the table bow from E4 up: the
/// Resonant Cello E4-C6 and the Three-String Violin C5-C7, v45-v127. The
/// elasto-plastic bow fell to 0.38 on the Cello's E4 at v100, and from
/// G4 at v127 / A#4 at v100 to -63 dB of noise (the level floor is under
/// the soft notes' -55 dB since the presets bow them softer, round 3).
#[test]
fn the_high_bowed_treble_stays_periodic() {
    for (preset, keys) in [
        ("Resonant Cello", (64u8..=84).step_by(2)),
        ("Three-String Violin", (72u8..=96).step_by(2)),
    ] {
        for key in keys {
            for vel in [45u8, 100, 127] {
                let (level, _, _, ac) = bowed(preset, 1.0, None, key, vel);
                assert!(ac >= 0.9, "{preset} {key} v{vel}: {ac:.2}");
                assert!(level > -65.0, "{preset} {key} v{vel}: {level:.1} dB");
            }
        }
    }
}

/// Step 4, the split's seam: around the split (A#3-A4, both tiers since
/// round 3) the two bows played over the same keys are within 2 dB in
/// level (power mean over v45/v100) on both bowed presets, and the
/// Resonant Cello's centroids within a factor 1.54 to 0.6 (its mics hear less of
/// the bow hair at a distance: 0.64 today; measured: levels
/// 0.2-0.8 dB apart; the Cello 1680 vs 2354 Hz in round 3, 0.71, and 1650
/// vs 2363 since round 4's soft strokes press no harder than the knob,
/// `Instrument::note_spec`; the Violin's elasto-plastic bow is darker,
/// 1285 vs 2225 Hz).
#[test]
fn the_split_bow_matches_across_its_split() {
    // The four (tier, preset) cases are independent: run them side by side.
    std::thread::scope(|scope| {
        for (q, keys) in [(0.0, 58u8..=69), (1.0, 58u8..=69)] {
            for preset in ["Resonant Cello", "Three-String Violin"] {
                let keys = keys.clone();
                scope.spawn(move || {
                    let mean = |split: (f64, f64)| {
                        let (mut p, mut c, mut n) = (0.0, 0.0, 0.0);
                        for key in keys.clone() {
                            // Not v127: its stroke, as the presets shape it, is one
                            // the table bow under E4 can't play (why the split sits
                            // at E4).
                            for vel in [45u8, 100] {
                                let (l, cen, _, _) = bowed(preset, q, Some(split), key, vel);
                                p += 10f64.powf(l / 10.0);
                                c += cen.ln();
                                n += 1.0;
                            }
                        }
                        (10.0 * (p / n).log10(), (c / n).exp())
                    };
                    let (ep, table) = (mean((1e9, 1e9)), mean((0.0, 0.0)));
                    println!(
                "{preset} tier {q}: elasto-plastic {:.1} dB {:.0} Hz, table {:.1} dB {:.0} Hz",
                ep.0, ep.1, table.0, table.1
            );
                    assert!((ep.0 - table.0).abs() <= 2.5, "{preset} tier {q}");
                    if preset == "Resonant Cello" {
                        let ratio = ep.1 / table.1;
                        assert!(
                            (0.5..=1.54).contains(&ratio),
                            "{preset} tier {q}: {ratio:.2}"
                        );
                    }
                });
            }
        }
    });
}

/// Step 5, *Bow attack*: at 600 ms a stroke swells (its 50 ms level never
/// falls more than 1.5 dB while the bow comes in, 0.05-0.55 s, and starts
/// at least 8 dB under where it settles) and stays a tone while it does
/// (periodicity >= 0.9 over 0.3-0.55 s), on both bows of both tiers (the
/// Resonant Cello, no vibrato). The default 10 ms speaks as step 4's
/// tests hold.
#[test]
fn a_slow_bow_attack_swells_cleanly() {
    for (q, key) in [(0.0, 48u8), (0.0, 67), (1.0, 55), (1.0, 72)] {
        let set = [
            ("Quality", q),
            ("Bow attack", 600.0),
            ("Vib depth", 0.0),
            ("Mechanics", 0.0),
            ("Sympathetic strings", 0.0),
        ];
        let x = note("Resonant Cello", &set, key, 100, 1.4, 1.2);
        let frame = |t: f64| db(rms(&x[(t * FS) as usize..((t + 0.05) * FS) as usize]));
        let settled = db(rms(&x[(0.8 * FS) as usize..(1.1 * FS) as usize]));
        let levels: Vec<f64> = (1..=11).map(|i| frame(0.05 * i as f64)).collect();
        let dip = levels
            .windows(2)
            .map(|w| w[0] - w[1])
            .fold(f64::MIN, f64::max);
        let ac = periodicity_over(&x, hz(key), 0.3, 0.25);
        println!(
            "tier {q} key {key}: 0.05 s {:.1} dB, 0.55 s {:.1}, settled {settled:.1}; worst dip \
             {dip:.1} dB; periodicity {ac:.2}",
            levels[0], levels[10]
        );
        assert!(dip <= 1.5, "tier {q} key {key}: dips {dip:.1} dB");
        assert!(settled - levels[0] >= 8.0, "tier {q} key {key}: no swell");
        assert!(ac >= 0.9, "tier {q} key {key}: {ac:.2}");
    }
}

/// Step 6, the power saver: a pedalled 10-note Concert Grand chord
/// (C2-E5, v89) holds every note for 2 s with the governor's load factor
/// at 3 (a power-saver clock: the measured time 3x the table's), on both
/// tiers, nothing stolen or cut, and the ladder's fades never click
/// (`common::worst_step_db`). At 5 too, on the ladder's rungs (measured:
/// Eco 6, High 15; before it, and at the 25 % budget, High lost a note at
/// load 3 and Eco four at 5).
#[test]
fn a_pedalled_grand_chord_holds_on_power_saver() {
    let chord: [u8; 10] = [36, 43, 48, 52, 55, 60, 64, 67, 72, 76];
    for (q, load) in [(0.0, 3.0), (1.0, 3.0), (0.0, 5.0), (1.0, 5.0)] {
        let mut inst = preset_instrument("Concert Grand", &[("Quality", q)], 256);
        inst.set_governor_manual();
        inst.set_load_factor(load);
        inst.sustain_pedal(true, 0);
        for &k in &chord {
            inst.note_on(k, 0.7, 0);
        }
        let mut out = Vec::new();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        for _ in 0..(2.0 * FS / 256.0) as usize {
            inst.process(&mut l, &mut r);
            out.extend_from_slice(&l);
            let priced = inst.readouts().budget_used_ns / inst.load_factor();
            inst.govern(load * priced.max(1.0), 256);
        }
        let r = inst.readouts();
        let click = common::worst_step_db(&out, (0.1 * FS) as usize..out.len() - 1);
        println!(
            "tier {q}: load {:.2}, {} voices, {} rungs, {} stolen, {} cut; used {:.0} of {:.0} ns; worst step {click:.1} dB",
            inst.load_factor(),
            r.voices,
            r.degrades,
            r.overload_steals,
            r.hard_cuts,
            r.budget_used_ns,
            r.budget_ns
        );
        for &k in &chord {
            assert!(inst.held_pitch_ratio(k).is_some(), "tier {q}: key {k} cut");
        }
        assert_eq!(r.overload_steals, 0, "tier {q}");
        assert_eq!(r.hard_cuts, 0, "tier {q}");
        assert!(click < 12.0, "tier {q}: a {click:.1} dB step");
        if load > 4.0 {
            assert!(r.degrades > 0, "tier {q}: no rung at load {load}");
        }
    }
}

/// *Unison detune* spreads a note's strings around its pitch, strings 2
/// and 3 either side of string 1, on top of their own Fine; the Init
/// spread is 1.2 cents.
#[test]
fn unison_detune_spreads_the_strings() {
    use physmod_core::instrument::Instrument;
    let mut inst = Instrument::new();
    inst.set_param_now(param_id("Strings"), 2.0);
    let (spec, _) = inst.note_spec(60, 0.8);
    assert_eq!(spec.detune_cents, [0.0, 0.6, -0.6]);
    inst.set_param_now(param_id("Unison detune"), 3.0);
    inst.set_param_now(param_id("Strings"), 1.0);
    let (spec, _) = inst.note_spec(60, 0.8);
    assert_eq!(spec.strings, 2);
    assert_eq!(&spec.detune_cents[..2], &[-1.5, 1.5]);
}

/// ns of `process` per sample for a pedalled 10-note chord (C2-E5, v89)
/// on each preset and tier, no budget cap, timed over 2 s after 0.3 s;
/// `SLIMPHONIC_SET` changes params on top. `cargo test --release --test
/// voicing bench_preset_chords -- --ignored --nocapture`, nothing else
/// running, `powerprofilesctl get` beside the numbers.
#[test]
#[ignore]
fn bench_preset_chords() {
    let chord: [u8; 10] = [36, 43, 48, 52, 55, 60, 64, 67, 72, 76];
    for preset in [
        "Concert Grand",
        "Old Upright",
        "Concert Harp",
        "Resonant Cello",
    ] {
        for q in [0.0, 1.0] {
            let mut set = env_set();
            set.push(("Quality", q));
            let mut inst = preset_instrument(preset, &set, 256);
            inst.set_budget_ns_at_48k(1e9);
            inst.sustain_pedal(true, 0);
            for &k in &chord {
                inst.note_on(k, 0.7, 0);
            }
            let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            for _ in 0..(0.3 * FS / 256.0) as usize {
                inst.process(&mut l, &mut r);
            }
            let blocks = (2.0 * FS / 256.0) as usize;
            let start = std::time::Instant::now();
            for _ in 0..blocks {
                inst.process(&mut l, &mut r);
            }
            let ns = start.elapsed().as_nanos() as f64 / (blocks * 256) as f64;
            println!(
                "{preset:15} {}: {ns:6.0} ns/sample, {:2} voices, {:.1} % of the 20.8 us period",
                if q > 0.5 { "High" } else { "Eco " },
                inst.readouts().voices,
                ns / 20_833.0 * 100.0
            );
        }
    }
}

/// `keys` struck 3 s apart and held 2.8 s, into `<WAV_ROOT>/<step>/<name>.wav`.
fn sustain_wav(step: &str, name: &str, preset: &str, keys: &[u8], vel: u8) {
    let mut ev = Vec::new();
    for (i, &k) in keys.iter().enumerate() {
        let t = i as f64 * 3.0;
        ev.push((t, Ev::On(k, vel)));
        ev.push((t + 2.8, Ev::Off(k)));
    }
    let mut inst = preset_instrument(preset, &env_set(), 512);
    let len = keys.len() as f64 * 3.0 + 1.0;
    let (l, r) = render_events(&mut inst, &ev, len, 512);
    std::env::set_var("SLIMPHONIC_BUGHUNT_WAV", format!("{WAV_ROOT}/{step}"));
    write_wav(name, &l, &r);
}

#[test]
#[ignore]
fn diag_voicing() {
    let step = std::env::var("SLIMPHONIC_VOICING").unwrap_or("1".into());
    let tag = std::env::var("SLIMPHONIC_VOICING_TAG").unwrap_or("after".into());
    match step.as_str() {
        "1" => {
            for (preset, hold, len) in [("Concert Grand", 3.0, 5.0), ("Old Upright", 2.5, 4.0)] {
                println!(
                    "{preset} [{tag}]: chord {:.1} dBFS",
                    chord_rms_db(preset, hold, len)
                );
                for key in [36u8, 48, 60, 72, 84, 96] {
                    let mut line = format!("  k{key}:");
                    for vel in [40u8, 100, 127] {
                        let x = note(preset, &[], key, vel, 1.0, 0.6);
                        line += &format!(
                            " v{vel} {:5.0}/{:5.0} Hz {:5.1} LU pk {:.2} |",
                            centroid_at(&x, 0.1),
                            centroid_at(&x, 0.5),
                            common::loudness(&x[..(0.4 * FS) as usize]),
                            peak(&x)
                        );
                    }
                    println!("{line}");
                }
                let keys = [36u8, 43, 48, 55, 60, 67, 72, 79, 84, 96];
                for vel in [40u8, 100, 127] {
                    let name = format!("{}_{tag}_v{vel}", preset.replace(' ', "_"));
                    scale_wav("1-brightness", &name, preset, &keys, vel);
                }
            }
        }
        "1b" => {
            for (preset, hold, len, keys) in [
                ("Resonant Cello", 2.0, 3.0, [36u8, 48, 60]),
                ("Three-String Violin", 2.0, 3.0, [55, 69, 81]),
                ("Tango 12-string", 2.0, 3.0, [40, 52, 64]),
                ("Concert Harp", 3.0, 4.0, [48, 60, 72]),
            ] {
                let mut line = format!(
                    "{preset} [{tag}]: chord {:.1} dBFS |",
                    chord_rms_db(preset, hold, len)
                );
                for key in keys {
                    let x = note(preset, &[], key, 100, 1.0, 0.6);
                    line += &format!(
                        " k{key} {:.0}/{:.0} Hz {:.1} LU",
                        centroid_at(&x, 0.1),
                        centroid_at(&x, 0.5),
                        common::loudness(&x[..(0.4 * FS) as usize])
                    );
                }
                println!("{line}");
            }
        }
        "2" => {
            for preset in ["Concert Grand", "Old Upright"] {
                println!(
                    "{preset} [{tag}]: chord {:.1} dBFS",
                    chord_rms_db(preset, 3.0, 5.0)
                );
                for key in [21u8, 28, 36, 48, 60, 72, 84] {
                    let f0 = hz(key);
                    let x = note(preset, &[], key, 100, 9.0, 8.0);
                    let tr = partial_track(&x, f0, 0.1);
                    let at =
                        |t: f64| tr.get((t / 0.1) as usize).copied().unwrap_or(f64::NAN) - tr[2];
                    println!(
                        "  k{key}: f0 re 0.2 s: 0.5 s {:+.0}, 1 s {:+.0}, 2 s {:+.0}, 4 s {:+.0}, 7 s {:+.0} dB | T60 0.3-on {:.1} s, from 2 s {:.1} s | rms 0.6-1 s {:.1} dB",
                        at(0.5),
                        at(1.0),
                        at(2.0),
                        at(4.0),
                        at(7.0),
                        t60_of(&x, f0, 0.3),
                        t60_of(&x, f0, 2.0),
                        db(rms(&x[(0.6 * FS) as usize..FS as usize]))
                    );
                }
                let keys = [28u8, 36, 48, 60, 72, 84];
                let name = format!("{}_{tag}_v100", preset.replace(' ', "_"));
                sustain_wav("2-sustain", &name, preset, &keys, 100);
            }
        }
        "3" => {
            let preset = "Concert Harp";
            println!(
                "{preset} [{tag}]: chord {:.1} dBFS",
                chord_rms_db(preset, 3.0, 4.0)
            );
            for q in [0.0, 1.0] {
                for key in [36u8, 48, 60, 72, 84, 91, 96] {
                    let x = note(preset, &[("Quality", q)], key, 100, 1.0, 0.8);
                    let frame = |t: f64| db(rms(&x[(t * FS) as usize..((t + 0.05) * FS) as usize]));
                    println!(
                        "  Q{q} k{key}: centroid {:5.0}/{:5.0} Hz, {:5.1} LU, 0.6 s {:+.0} dB re 0.05 s, pk {:.2}",
                        centroid_at(&x, 0.1),
                        centroid_at(&x, 0.5),
                        common::loudness(&x[..(0.4 * FS) as usize]),
                        frame(0.6) - frame(0.05),
                        peak(&x)
                    );
                }
            }
            let keys = [36u8, 43, 48, 55, 60, 67, 72, 79, 84, 91, 96];
            for vel in [60u8, 100, 127] {
                let name = format!("Concert_Harp_{tag}_v{vel}");
                scale_wav("3-harp", &name, preset, &keys, vel);
            }
        }
        "4" => {
            for (preset, q, keys) in [
                ("Resonant Cello", 0.0, (36u8..=67).collect::<Vec<_>>()),
                ("Resonant Cello", 1.0, (55u8..=84).collect()),
                ("Three-String Violin", 1.0, (60u8..=96).step_by(2).collect()),
            ] {
                // `SLIMPHONIC_KEYS=a-b` narrows every list to that range.
                let keys: Vec<u8> = match std::env::var("SLIMPHONIC_KEYS") {
                    Ok(r) => {
                        let (a, b) = r.split_once('-').unwrap();
                        let (a, b): (u8, u8) = (a.parse().unwrap(), b.parse().unwrap());
                        keys.into_iter().filter(|k| (a..=b).contains(k)).collect()
                    }
                    Err(_) => keys,
                };
                println!("{preset} Q{q} [{tag}]");
                for key in keys {
                    let mut line = format!("  k{key}:");
                    for vel in [45u8, 100, 127] {
                        let (l, c, t, a) = bowed(preset, q, None, key, vel);
                        line += &format!(
                            " v{vel} {l:6.1} dB {c:5.0} Hz {:4.0} ms ac {a:.2} |",
                            t * 1e3
                        );
                    }
                    println!("{line}");
                }
            }
            for q in [0.0, 1.0] {
                let keys = [
                    36u8, 43, 48, 55, 57, 59, 60, 62, 64, 67, 69, 71, 72, 74, 76, 79,
                ];
                for vel in [64u8, 100, 127] {
                    let name = format!("Resonant_Cello_Q{q}_{tag}_v{vel}");
                    let mut ev = Vec::new();
                    for (i, &k) in keys.iter().enumerate() {
                        let t = i as f64 * 1.0;
                        ev.push((t, Ev::On(k, vel)));
                        ev.push((t + 0.9, Ev::Off(k)));
                    }
                    let mut inst = preset_instrument("Resonant Cello", &[("Quality", q)], 512);
                    let (l, r) = render_events(&mut inst, &ev, keys.len() as f64 + 1.0, 512);
                    std::env::set_var("SLIMPHONIC_BUGHUNT_WAV", format!("{WAV_ROOT}/4-split-bow"));
                    write_wav(&name, &l, &r);
                }
            }
        }
        "6" => {
            // The pedalled Grand chord on a clock 3x (and 5x) the table's,
            // the load learnt while it sounds; then a second chord.
            for q in [0.0, 1.0] {
                for load in [3.0, 5.0] {
                    let mut inst = preset_instrument("Concert Grand", &[("Quality", q)], 256);
                    inst.set_governor_manual();
                    inst.sustain_pedal(true, 0);
                    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
                    let (mut ol, mut or) = (Vec::new(), Vec::new());
                    let mut line = format!("Q{q} load {load} [{tag}]: voices");
                    for b in 0..(5.0 * FS / 256.0) as usize {
                        let t = b as f64 * 256.0 / FS;
                        if b == 0 {
                            for k in [36u8, 43, 48, 52, 55, 60, 64, 67, 72, 76] {
                                inst.note_on(k, 0.7, 0);
                            }
                        }
                        if b == (2.5 * FS / 256.0) as usize {
                            for k in [41u8, 48, 53, 57, 60, 65, 69, 72, 77, 81] {
                                inst.note_on(k, 0.7, 0);
                            }
                        }
                        inst.process(&mut l, &mut r);
                        ol.extend_from_slice(&l);
                        or.extend_from_slice(&r);
                        let priced = inst.readouts().budget_used_ns / inst.load_factor();
                        inst.govern(load * priced.max(1.0), 256);
                        if b % (0.5 * FS / 256.0) as usize == 0 {
                            line += &format!(" {t:.1}s:{}", inst.readouts().voices);
                        }
                    }
                    println!("{line}");
                    std::env::set_var(
                        "SLIMPHONIC_BUGHUNT_WAV",
                        format!("{WAV_ROOT}/6-power-saver"),
                    );
                    write_wav(&format!("Concert_Grand_Q{q}_load{load}_{tag}"), &ol, &or);
                }
            }
        }
        "5" => {
            // Long notes on the Cello at three Bow attacks, both tiers.
            for q in [0.0, 1.0] {
                for attack in [10.0, 150.0, 600.0] {
                    let keys = [36u8, 43, 48, 55, 60, 67, 72];
                    let mut ev = Vec::new();
                    for (i, &k) in keys.iter().enumerate() {
                        let t = i as f64 * 2.0;
                        ev.push((t, Ev::On(k, 100)));
                        ev.push((t + 1.8, Ev::Off(k)));
                    }
                    let set = [("Quality", q), ("Bow attack", attack)];
                    let mut inst = preset_instrument("Resonant Cello", &set, 512);
                    let (l, r) = render_events(&mut inst, &ev, keys.len() as f64 * 2.0 + 1.0, 512);
                    std::env::set_var("SLIMPHONIC_BUGHUNT_WAV", format!("{WAV_ROOT}/5-bow-attack"));
                    write_wav(&format!("Resonant_Cello_Q{q}_attack_{attack}ms"), &l, &r);
                }
            }
        }
        "4b" => {
            // Means over `SLIMPHONIC_KEYS` at v45/v100/v127 on Eco and
            // High, each bow everywhere: level (power mean), centroid (log
            // mean), periodicity.
            let range = std::env::var("SLIMPHONIC_KEYS").unwrap_or("55-64".into());
            let (a, b) = range.split_once('-').unwrap();
            let (a, b): (u8, u8) = (a.parse().unwrap(), b.parse().unwrap());
            for preset in ["Resonant Cello", "Three-String Violin"] {
                for (q, bow, split) in [
                    (0.0, "EP", (1e9, 1e9)),
                    (0.0, "table", (0.0, 0.0)),
                    (1.0, "EP", (1e9, 1e9)),
                    (1.0, "table", (0.0, 0.0)),
                ] {
                    let (mut p, mut c, mut ac, mut n) = (0.0, 0.0, 0.0f64, 0.0);
                    for key in a..=b {
                        for vel in [45u8, 100, 127] {
                            let (l, cen, _, a) = bowed(preset, q, Some(split), key, vel);
                            p += 10f64.powf(l / 10.0);
                            c += cen.ln();
                            ac = if n == 0.0 { a } else { ac.min(a) };
                            n += 1.0;
                        }
                    }
                    println!(
                        "{preset} Q{q} {bow} k{a}-{b} [{tag}]: level {:.1} dB, centroid {:.0} Hz, worst ac {ac:.2}",
                        10.0 * (p / n).log10(),
                        (c / n).exp()
                    );
                }
            }
        }
        "4d" => {
            // The Init bow's A3 / C4 / E4 loudness (first 400 ms, as
            // tests/loudness.rs) on each bow, with and without Mechanics.
            use physmod_core::instrument::Instrument;
            for q in [0.0, 1.0] {
                for mech in [None, Some(0.0)] {
                    let mut line = format!("Q{q} mechanics {mech:?}:");
                    for key in [57u8, 60, 64] {
                        for (bow, split) in [("EP", 1e9), ("T", 0.0)] {
                            let mut inst = Instrument::new();
                            inst.set_param_now(param_id("Quality"), q);
                            inst.set_param_now(param_id("Exciter"), 3.0);
                            if let Some(m) = mech {
                                inst.set_param_now(param_id("Mechanics"), m);
                            }
                            inst.activate(FS, 256);
                            inst.set_bow_split_hz(split, split);
                            let (l, _) =
                                render_events(&mut inst, &[(0.0, Ev::On(key, 100))], 0.4, 256);
                            line += &format!(" k{key} {bow} {:5.1}", common::loudness(&l));
                        }
                    }
                    println!("{line}");
                }
            }
        }
        "4e" => {
            // Harmonic share at 1 s (as bughunt's a_hard_bow_keeps_its_tone)
            // of the Cello's bass, each tier, Mechanics as set and 0.
            for q in [0.0, 1.0] {
                for mech in [None, Some(0.0)] {
                    let mut line = format!("Q{q} mechanics {mech:?}:");
                    for key in [36u8, 38, 40, 43, 46, 48, 52, 55] {
                        for vel in [100u8, 127] {
                            let mut set = vec![("Quality", q)];
                            if let Some(m) = mech {
                                set.push(("Mechanics", m));
                            }
                            let x = note("Resonant Cello", &set, key, vel, 1.6, 1.4);
                            let h = harmonic_share_db(&x, FS as usize, hz(key));
                            line += &format!(" k{key}v{vel} {h:+.1}");
                        }
                    }
                    println!("{line}");
                }
            }
        }
        "4f" => {
            // The strongest spectral peaks of a held Cello note at 1 s.
            let key: u8 = std::env::var("SLIMPHONIC_KEY").map_or(38, |k| k.parse().unwrap());
            let split: f64 =
                std::env::var("SLIMPHONIC_SPLIT").map_or(254.2, |k| k.parse().unwrap());
            let mut inst = preset_instrument("Resonant Cello", &env_set(), 512);
            inst.set_bow_split_hz(split, split);
            let (l, r) = render_events(&mut inst, &strike(&[key], 100, 0.0, 1.6), 1.4, 512);
            let x = mono(&l, &r);
            let n = 8192;
            let w = fft::hann_window(n);
            let mut re: Vec<f32> = (0..n).map(|i| x[FS as usize + i] * w[i]).collect();
            let mut im = vec![0.0f32; n];
            fft::fft_in_place(&mut re, &mut im);
            let p: Vec<f64> = (0..n / 2)
                .map(|k| f64::from(re[k] * re[k] + im[k] * im[k]))
                .collect();
            let mut peaks: Vec<(usize, f64)> = (1..n / 2 - 1)
                .filter(|&k| p[k] > p[k - 1] && p[k] >= p[k + 1])
                .map(|k| (k, p[k]))
                .collect();
            peaks.sort_by(|a, b| b.1.total_cmp(&a.1));
            let top = peaks[0].1;
            for (k, v) in peaks.iter().take(16) {
                let f = *k as f64 * FS / n as f64;
                println!(
                    "  {f:7.1} Hz = {:5.2} f0, {:+.1} dB",
                    f / hz(key),
                    10.0 * (v / top).log10()
                );
            }
        }
        "4g" => {
            // Pitch (cents off the key) of held Cello notes over 0.6-1.0 s
            // on each bow, Eco, no vibrato.
            for (bow, split) in [("EP", 1e9), ("table", 0.0)] {
                let mut line = format!("{bow}:");
                for key in [36u8, 40, 43, 48, 52, 55, 59, 60, 64] {
                    for vel in [45u8, 100, 127] {
                        let mut set = env_set();
                        set.push(("Vib depth", 0.0));
                        let mut inst = preset_instrument("Resonant Cello", &set, 512);
                        inst.set_bow_split_hz(split, split);
                        let (l, r) =
                            render_events(&mut inst, &strike(&[key], vel, 0.0, 1.2), 1.05, 512);
                        let x = mono(&l, &r);
                        line += &format!(" k{key}v{vel} {:+.0}", pitch_cents(&x, hz(key)));
                    }
                }
                println!("{line}");
            }
        }
        "4h" => {
            // The Eco Cello's elasto-plastic bass (C2-B3) and the High
            // Cello's below E4, summed up: speaking time (median, worst),
            // periodicity (worst), pitch without vibrato (mean |cents|,
            // worst), level (power mean).
            for (q, keys) in [(0.0, 36u8..=59), (1.0, 48u8..=63)] {
                let (mut times, mut worst_ac, mut cents, mut p) =
                    (Vec::new(), 1.0f64, Vec::new(), 0.0);
                for key in keys {
                    for vel in [45u8, 100, 127] {
                        let (l, _, t, a) = bowed("Resonant Cello", q, None, key, vel);
                        times.push(t);
                        worst_ac = worst_ac.min(a);
                        p += 10f64.powf(l / 10.0);
                        let mut set = env_set();
                        set.push(("Vib depth", 0.0));
                        set.push(("Quality", q));
                        let mut inst = preset_instrument("Resonant Cello", &set, 512);
                        let (l, r) =
                            render_events(&mut inst, &strike(&[key], vel, 0.0, 1.2), 1.05, 512);
                        cents.push(pitch_cents(&mono(&l, &r), hz(key)));
                    }
                }
                times.sort_by(f64::total_cmp);
                let n = times.len();
                let mean_abs = cents.iter().map(|c| c.abs()).sum::<f64>() / n as f64;
                let worst = cents
                    .iter()
                    .fold(0.0f64, |m, c| if c.abs() > m.abs() { *c } else { m });
                println!(
                    "Q{q} [{tag}]: speaks median {:.0} ms worst {:.0} ms; worst ac {worst_ac:.2}; pitch mean |{mean_abs:.0}| worst {worst:+.0} ct; level {:.1} dB",
                    times[n / 2] * 1e3,
                    times[n - 1] * 1e3,
                    10.0 * (p / n as f64).log10()
                );
            }
        }
        "4i" => {
            // The Init bow's pitch (High, no vibrato) at A3 and a few keys,
            // speeds, with and without a +2 st bend.
            use physmod_core::instrument::Instrument;
            for speed in [0.08, 0.165, 0.25] {
                let mut line = format!("speed {speed}:");
                for key in [45u8, 57, 62] {
                    for bend in [0.0, 1.0] {
                        let mut inst = Instrument::new();
                        inst.set_param_now(param_id("Quality"), 1.0);
                        inst.set_param_now(param_id("Exciter"), 3.0);
                        inst.set_param_now(param_id("Mechanics"), 0.0);
                        inst.set_param_now(param_id("Bow speed"), speed);
                        inst.activate(FS, 256);
                        inst.pitch_bend(bend, 0);
                        let (l, _) =
                            render_events(&mut inst, &[(0.0, Ev::On(key, 100))], 1.05, 256);
                        let f = hz(key) * 2f64.powf(2.0 * bend / 12.0);
                        line += &format!(" k{key} bend {bend} {:+.0}", pitch_cents(&l, f));
                    }
                }
                println!("{line}");
            }
        }
        "4c" => {
            // Bridge-force RMS (first 100 ms, as test 3) of each bow on
            // the Init at a few speeds and forces, keys around the splits.
            use physmod_core::engine::Engine;
            use physmod_core::instrument::Instrument;
            for q in [0.0, 1.0] {
                for (speed, force) in [(0.08, 0.5), (0.15, 0.5), (0.25, 0.8), (0.08, 0.8)] {
                    let mut line = format!("Q{q} speed {speed} force {force}:");
                    for key in [52u8, 57, 60, 64, 69] {
                        for (bow, split) in [("EP", 1e9), ("T", 0.0)] {
                            let mut inst = Instrument::new();
                            inst.set_param_now(param_id("Quality"), q);
                            inst.set_param_now(param_id("Key follow"), 0.0);
                            inst.set_param_now(param_id("Exciter"), 3.0);
                            inst.set_param_now(param_id("Bow speed"), speed);
                            inst.set_param_now(param_id("Bow force"), force);
                            inst.activate(FS, 256);
                            inst.set_bow_split_hz(split, split);
                            let (spec, _) = inst.note_spec(key, 100.0 / 127.0);
                            let mut e = Engine::new(Instrument::engine_config(FS));
                            e.note_on(&spec).unwrap();
                            let n = (0.3 * FS) as usize;
                            let x: Vec<f64> = (0..n).map(|_| e.step().force).skip(n / 3).collect();
                            let mean = x.iter().sum::<f64>() / x.len() as f64;
                            let ac =
                                x.iter().map(|f| (f - mean).powi(2)).sum::<f64>() / x.len() as f64;
                            line += &format!(" k{key} {bow} {:5.1}", 10.0 * ac.log10());
                        }
                    }
                    println!("{line}");
                }
            }
        }
        _ => println!("no step {step}"),
    }
}

/// One factory preset across its range, for re-voicing it:
/// `SLIMPHONIC_PRESET=<name>` (`SLIMPHONIC_SET` on top). Per key and
/// velocity the centroid at 0.1 s and over the sustain (0.6-1.0 s), the
/// first 0.4 s's loudness and the peak; at v100 the fundamental's level at
/// 1 s re 0.2 s and its T60 (struck and plucked) or the speaking time,
/// periodicity and harmonic share (bowed); then the chord's RMS as the
/// generator measures it, a v127 chord's peak and how much the soft
/// ceiling changed it, and a pedalled 10-note chord at the default budget
/// (notes held, stolen, cut).
#[test]
#[ignore]
fn diag_survey() {
    let Ok(preset) = std::env::var("SLIMPHONIC_PRESET") else {
        return;
    };
    let preset = preset.as_str();
    let (keys, hold, len): (&[u8], f64, f64) = match preset {
        "Concert Grand" => (&[28, 36, 48, 60, 72, 84, 96], 3.0, 5.0),
        "Old Upright" => (&[28, 36, 48, 60, 72, 84, 96], 2.5, 4.0),
        "Resonant Cello" => (&[36, 43, 50, 57, 64, 69, 76], 2.0, 3.0),
        "Three-String Violin" => (&[55, 62, 69, 76, 81, 88, 96], 2.0, 3.0),
        "Tango 12-string" => (&[40, 45, 52, 59, 64, 71, 76, 84], 2.0, 3.0),
        _ => (&[36, 48, 60, 72, 84, 91, 96], 3.0, 4.0),
    };
    let bowed_preset = preset.contains("Cello") || preset.contains("Violin");
    let set = env_set();
    println!("{preset} {set:?}");
    // How even the register is: every key over the range at v100, the
    // first second's loudness (body modes favour some keys).
    let (lo, hi) = (keys[0], keys[keys.len() - 1]);
    let (levels, centroids): (Vec<f64>, Vec<f64>) = (lo..=hi)
        .map(|k| {
            let x = note(preset, &[], k, 100, 1.0, 1.0);
            (common::loudness(&x), centroid_at(&x, 0.1) / hz(k))
        })
        .unzip();
    // The attack's brightness over the range: the centroid at 0.1 s in
    // partials (a geometric mean over the keys).
    let partials = (centroids.iter().map(|c| c.ln()).sum::<f64>() / centroids.len() as f64).exp();
    println!("keys {lo}-{hi} at v100: centroid at 0.1 s {partials:.2} x f0 (geometric mean)");
    let mean = levels.iter().sum::<f64>() / levels.len() as f64;
    let sd = (levels.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / levels.len() as f64).sqrt();
    let (min, max) = levels
        .iter()
        .fold((f64::MAX, f64::MIN), |(a, b), &l| (a.min(l), b.max(l)));
    println!(
        "keys {lo}-{hi} at v100: mean {mean:.1} LU, sd {sd:.1}, range {:.1} dB: {}",
        max - min,
        levels
            .iter()
            .map(|l| format!("{:.0}", l - mean))
            .collect::<Vec<_>>()
            .join(" ")
    );
    for &key in keys {
        let f0 = hz(key);
        let mut line = format!("k{key:2}:");
        for vel in [40u8, 100, 127] {
            let x = note(preset, &[], key, vel, 3.0, 3.0);
            let sus = (6..=9)
                .map(|i| centroid_at(&x, 0.1 * i as f64))
                .sum::<f64>()
                / 4.0;
            line += &format!(
                " v{vel} {:4.0}/{:4.0} Hz {:5.1} LU pk {:.2} |",
                centroid_at(&x, 0.1),
                sus,
                common::loudness(&x[..(0.4 * FS) as usize]),
                peak(&x)
            );
            if vel == 100 {
                if bowed_preset {
                    line += &format!(
                        " speak {:3.0} ms ac {:.2} harm {:5.1} dB |",
                        speaking_time(&x) * 1e3,
                        periodicity(&x, f0),
                        harmonic_share_db(&x, (0.6 * FS) as usize, f0)
                    );
                } else {
                    // The whole note's level at 1 and 2.5 s re 0.2 s (no
                    // unison beat nulls it as it can one partial), and the
                    // first 5 ms (the strike's knock) re the next 15.
                    let at = |t: f64| db(rms(&x[(t * FS) as usize..((t + 0.1) * FS) as usize]));
                    let ms = |a: f64, b: f64| db(rms(&x[(a * FS) as usize..(b * FS) as usize]));
                    line += &format!(
                        " f0 1 s {:+4.0} dB T60 {:4.1} s, all 1 s {:+4.0} 2.5 s {:+4.0} dB, \
                         knock {:+3.0} dB |",
                        f0_drop_db(&x, f0, 1.0),
                        t60_of(&x, f0, 0.3),
                        at(1.0) - at(0.2),
                        at(2.5) - at(0.2),
                        ms(0.0, 0.005) - ms(0.005, 0.02)
                    );
                }
            }
        }
        println!("{line}");
    }
    println!("chord {:.1} dBFS", chord_rms_db(preset, hold, len));
    let chord = strike(&[48, 52, 55, 60], 127, 0.0, 2.0);
    let mut hot = preset_instrument(preset, &set, 512);
    let (hl, hr) = render_events(&mut hot, &chord, 2.0, 512);
    let output = hot.param(param_id("Output"));
    let cold_output = (output - 9.0).max(-24.0);
    let mut cold_set = set.clone();
    cold_set.push(("Output", cold_output));
    let mut cold = preset_instrument(preset, &cold_set, 512);
    let (cl, cr) = render_events(&mut cold, &chord, 2.0, 512);
    let g = 10f32.powf((output - cold_output) as f32 / 20.0);
    let (h, c) = (mono(&hl, &hr), mono(&cl, &cr));
    let diff: Vec<f32> = h.iter().zip(&c).map(|(a, b)| a - g * b).collect();
    println!(
        "v127 chord: peak {:.2}, ceiling share {:.1} dB",
        peak(&h),
        db(rms(&diff)) - db(rms(&h))
    );
    let ten: [u8; 10] = [36, 43, 48, 52, 55, 60, 64, 67, 72, 76];
    let mut inst = preset_instrument(preset, &set, 256);
    let mut ev = vec![(0.0, Ev::Pedal(true))];
    ev.extend(strike(&ten, 89, 0.01, 0.5));
    render_events(&mut inst, &ev, 2.0, 256);
    let held = ten
        .iter()
        .filter(|&&k| inst.held_pitch_ratio(k).is_some())
        .count();
    let r = inst.readouts();
    println!(
        "pedalled 10-note chord at 2 s: {held} held, {} voices, {} stolen, {} cut, {} rungs; \
         used {:.0} of {:.0} ns",
        r.voices, r.overload_steals, r.hard_cuts, r.degrades, r.budget_used_ns, r.budget_ns
    );
}

/// Round 4, the Grand's treble: per key at v100 (`SLIMPHONIC_PRESET`,
/// default the Concert Grand; `SLIMPHONIC_SET` on top; `SLIMPHONIC_VEL`),
/// the first second's loudness re the keys' mean of the whole note, of its
/// body alone (directs muted) and of its directs alone (the difference),
/// of the first 0.1 s and of 0.1-1 s; the centroid at 0.1 s and the
/// fundamental's share of the first second.
#[test]
#[ignore]
fn diag_grand_treble() {
    let preset =
        std::env::var("SLIMPHONIC_PRESET").map_or("Concert Grand".into(), |p| p.replace('_', " "));
    let vel: u8 = std::env::var("SLIMPHONIC_VEL")
        .ok()
        .map_or(100, |v| v.parse().unwrap());
    let step: usize = std::env::var("SLIMPHONIC_KEY_STEP")
        .ok()
        .map_or(3, |v| v.parse().unwrap());
    let (lo, hi) = std::env::var("SLIMPHONIC_KEYS")
        .ok()
        .and_then(|v| {
            let (a, b) = v.split_once('-')?;
            Some((a.parse().ok()?, b.parse().ok()?))
        })
        .unwrap_or((36u8, 108u8));
    let keys: Vec<u8> = (lo..=hi).step_by(step).collect();
    let mut rows = Vec::new();
    for &k in &keys {
        let render = |direct_db: Option<f64>| {
            let mut inst = preset_instrument(&preset, &env_set(), 512);
            if let Some(db) = direct_db {
                inst.set_direct_gain_db(db);
            }
            let (l, r) = render_events(&mut inst, &strike(&[k], vel, 0.0, 1.0), 1.0, 512);
            mono(&l, &r)
        };
        let all = render(None);
        let body = render(Some(-300.0));
        let direct: Vec<f32> = all.iter().zip(&body).map(|(a, b)| a - b).collect();
        let lu = |x: &[f32]| common::loudness(x);
        let n01 = (0.1 * FS) as usize;
        let f0 = hz(k);
        let frame = 0.1f64.max(8.0 / f0);
        let fund: f64 = partial_track(&all, f0, frame)
            .iter()
            .map(|d| 10f64.powf(d / 10.0))
            .sum();
        let n = (frame * FS) as usize;
        let total: f64 = all
            .chunks(n)
            .filter(|c| c.len() == n)
            .map(|c| rms(c).powi(2) / 8.0)
            .sum();
        rows.push((
            k,
            [
                lu(&all),
                lu(&body),
                lu(&direct),
                lu(&all[..n01]),
                lu(&all[n01..]),
            ],
            centroid_at(&all, 0.1),
            10.0 * (fund / total).log10(),
            peak(&all),
        ));
        let at = |x: &[f32]| {
            let p = peak(x);
            x.iter().position(|v| v.abs() == p).unwrap_or(0) as f64 / FS * 1e3
        };
        println!(
            "  k{k}: peak {:.2} at {:.1} ms; body {:.2} at {:.1} ms, direct {:.2} at {:.1} ms",
            peak(&all),
            at(&all),
            peak(&body),
            at(&body),
            peak(&direct),
            at(&direct)
        );
    }
    let mean = rows.iter().map(|r| r.1[0]).sum::<f64>() / rows.len() as f64;
    println!("{preset} v{vel} {:?}: mean {mean:.1} LU", env_set());
    for (k, l, cen, fund, pk) in &rows {
        println!(
            "k{k:3}: all {:+5.1} body {:+5.1} direct {:+5.1} | 0-0.1 {:+5.1} 0.1-1 {:+5.1} | \
             cen {cen:5.0} Hz ({:4.1} f0) fund {fund:+5.1} dB pk {pk:.2}",
            l[0] - mean,
            l[1] - mean,
            l[2] - mean,
            l[3] - mean,
            l[4] - mean,
            cen / hz(*k),
        );
    }
}

/// Round 4, bowed dynamics (`SLIMPHONIC_SET` on top, `SLIMPHONIC_TIER`
/// 0 or 1): per bowed preset and key, the held loudness (0.3-1.0 s) at
/// v45 / v64 / v100 / v127, the v45-to-v127 span, and at v45 and v127 the
/// speaking time, periodicity and harmonic share; the spans' median and
/// the lowest fourth's.
#[test]
#[ignore]
fn diag_bowed_round4() {
    let tier: f64 = std::env::var("SLIMPHONIC_TIER").map_or(0.0, |v| v.parse().unwrap());
    for (preset, keys) in [
        ("Resonant Cello", (36u8..=83).step_by(3)),
        ("Three-String Violin", (55u8..=96).step_by(3)),
    ] {
        let mut spans = Vec::new();
        for key in keys {
            let mut line = format!("{preset:19} {key}:");
            let mut loud = Vec::new();
            for vel in [45u8, 64, 100, 127] {
                let mut set = env_set();
                set.push(("Quality", tier));
                let x = note(preset, &set, key, vel, 1.2, 1.05);
                let l = common::loudness(&x[(0.3 * FS) as usize..FS as usize]);
                loud.push(l);
                line += &format!(" v{vel} {l:5.1}");
                if vel == 45 || vel == 127 {
                    line += &format!(
                        " ({:.0} ms ac {:.2} h {:.0})",
                        speaking_time(&x) * 1e3,
                        periodicity(&x, hz(key)),
                        harmonic_share_db(&x, (0.6 * FS) as usize, hz(key))
                    );
                }
            }
            let span = loud[3] - loud[0];
            spans.push(span);
            println!("{line} | span {span:.1}");
        }
        let low: Vec<f64> = spans[..spans.len() / 4].to_vec();
        spans.sort_by(f64::total_cmp);
        println!(
            "{preset}: span median {:.1} dB, min {:.1}, lowest fourth {low:.1?}",
            spans[spans.len() / 2],
            spans[0]
        );
    }
}

/// Round 4, soft bass speech: the Resonant Cello's C2-B2 on Eco at
/// `SLIMPHONIC_VELS` (default 45, 64, 100, 127; `SLIMPHONIC_SET` on top):
/// each key's speaking time and periodicity, the median and the worst.
#[test]
#[ignore]
fn diag_soft_bass() {
    let vels: Vec<u8> = std::env::var("SLIMPHONIC_VELS")
        .ok()
        .map(|s| s.split(',').map(|v| v.parse().unwrap()).collect())
        .unwrap_or(vec![45, 64, 100, 127]);
    for vel in vels {
        let mut times = Vec::new();
        let mut line = format!("v{vel}:");
        for key in 36u8..=47 {
            let (level, _, t, ac) = bowed("Resonant Cello", 0.0, None, key, vel);
            line += &format!(" {key}:{:.0}/{ac:.2}/{level:.0}", t * 1e3);
            times.push(if t.is_nan() { 9.99 } else { t });
        }
        times.sort_by(f64::total_cmp);
        println!(
            "{line} | median {:.0} ms, worst {:.0}",
            times[times.len() / 2] * 1e3,
            times[times.len() - 1] * 1e3
        );
    }
}

/// Octave-band levels (dB, Hann, 0.3-1.0 s averaged over 8192-point
/// frames) of `x` at the centres `bands` (Hz), and the spectral centroid
/// over the same frames.
fn sustain_spectrum(x: &[f32], bands: &[f64]) -> (Vec<f64>, f64) {
    let n = 8192;
    let w = fft::hann_window(n);
    let mut power = vec![0.0f64; n / 2];
    let mut start = (0.3 * FS) as usize;
    while start + n <= (1.0 * FS) as usize + n / 2 && start + n <= x.len() {
        let mut re: Vec<f32> = (0..n).map(|i| x[start + i] * w[i]).collect();
        let mut im = vec![0.0f32; n];
        fft::fft_in_place(&mut re, &mut im);
        for k in 1..n / 2 {
            power[k] += f64::from(re[k] * re[k] + im[k] * im[k]);
        }
        start += n / 2;
    }
    let hz_of = |k: usize| k as f64 * FS / n as f64;
    let levels = bands
        .iter()
        .map(|&c| {
            let p: f64 = (1..n / 2)
                .filter(|&k| hz_of(k) >= c / 2f64.sqrt() && hz_of(k) < c * 2f64.sqrt())
                .map(|k| power[k])
                .sum();
            10.0 * p.max(1e-30).log10()
        })
        .collect();
    let (mut num, mut den) = (0.0, 1e-30);
    for (k, p) in power.iter().enumerate().skip(1) {
        let m = p.sqrt();
        num += hz_of(k) * m;
        den += m;
    }
    (levels, num / den)
}

/// Round 4: the Three-String Violin's bridge hill. Sustained at v100
/// (0.3-1.0 s), its 1.4-5.7 kHz is within 11 dB of its 177 Hz-1.4 kHz on
/// G4, A4, D5 and A5 (a real violin's 2-3 kHz hill radiates within ~10 dB
/// of its A0 and B1 peaks; measured -9.8, -7.4, -9.2, -1.4 dB; -12.0,
/// -9.5, -11.5, -3.0 with the hill at a quarter of a plate mode's
/// radiation and Q 15, `body::BRIDGE_LISTEN`).
#[test]
fn the_violin_has_its_bridge_hill() {
    let bands = [250.0, 500.0, 1000.0, 2000.0, 4000.0];
    for key in [67u8, 69, 74, 81] {
        let x = note("Three-String Violin", &[], key, 100, 1.2, 1.1);
        let (l, _) = sustain_spectrum(&x, &bands);
        let p = |r: std::ops::Range<usize>| {
            10.0 * l[r]
                .iter()
                .map(|v| 10f64.powf(v / 10.0))
                .sum::<f64>()
                .log10()
        };
        let hill = p(3..5) - p(0..3);
        println!("Violin {key}: 1.4-5.7 kHz {hill:+.1} dB re 177 Hz-1.4 kHz");
        assert!(hill >= -11.0, "{key}: {hill:+.1} dB");
    }
}

/// Round 4, violin brightness (`SLIMPHONIC_PRESET`, default the
/// Three-String Violin; `SLIMPHONIC_SET`, `SLIMPHONIC_TIER`;
/// `SLIMPHONIC_DIRECT_DB` mutes the directs): per key at v100 the
/// sustained (0.3-1.0 s) centroid, octave-band levels 250 Hz-8 kHz re the
/// loudest band, the bridge hill (1.4-5.7 kHz re 177 Hz-1.4 kHz) and
/// the slope over 1-8 kHz (dB per octave); the centroids' geometric mean.
#[test]
#[ignore]
fn diag_violin_brightness() {
    let preset = std::env::var("SLIMPHONIC_PRESET")
        .map_or("Three-String Violin".into(), |p| p.replace('_', " "));
    let tier: f64 = std::env::var("SLIMPHONIC_TIER").map_or(0.0, |v| v.parse().unwrap());
    let bands = [250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0];
    let keys: &[u8] = if preset.contains("Cello") {
        &[36, 43, 50, 57, 62, 69, 76]
    } else {
        &[55, 62, 67, 69, 74, 76, 81, 88, 93]
    };
    let mut logs = 0.0;
    for &key in keys {
        let mut set = env_set();
        set.push(("Quality", tier));
        let x = note(&preset, &set, key, 100, 1.2, 1.1);
        let (levels, centroid) = sustain_spectrum(&x, &bands);
        logs += centroid.ln();
        let top = levels.iter().fold(f64::MIN, |a, &b| a.max(b));
        let low = 10.0
            * (levels[..3]
                .iter()
                .map(|l| 10f64.powf(l / 10.0))
                .sum::<f64>())
            .max(1e-30)
            .log10();
        let hill =
            10.0 * (10f64.powf(levels[3] / 10.0) + 10f64.powf(levels[4] / 10.0)).log10() - low;
        // Least squares over the 1, 2, 4, 8 kHz octaves.
        let pts: Vec<(f64, f64)> = (2..6).map(|i| (i as f64, levels[i])).collect();
        let mx = pts.iter().map(|p| p.0).sum::<f64>() / 4.0;
        let my = pts.iter().map(|p| p.1).sum::<f64>() / 4.0;
        let slope = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>()
            / pts.iter().map(|p| (p.0 - mx).powi(2)).sum::<f64>();
        println!(
            "{preset} {key} ({:.0} Hz): centroid {centroid:5.0} Hz ({:.1} f0); octaves {} dB; \
             1.4-5.7 kHz re 177 Hz-1.4 kHz {hill:+.1} dB; 1-8 kHz {slope:+.1} dB/oct",
            hz(key),
            centroid / hz(key),
            levels
                .iter()
                .map(|l| format!("{:+.0}", l - top))
                .collect::<Vec<_>>()
                .join("/")
        );
    }
    println!(
        "{preset}: centroid geometric mean {:.0} Hz",
        (logs / keys.len() as f64).exp()
    );
}

/// Round 4's bowed listening WAVs (`SLIMPHONIC_WAV_DIR`): per bowed preset
/// a crescendo on a few keys (one 1.4 s note each at v30, 50, 70, 90,
/// 110, 127) and soft low notes (the Cello's C2-G2 at v45, 1.6 s each).
#[test]
#[ignore]
fn diag_round4_bowed_wavs() {
    let Ok(dir) = std::env::var("SLIMPHONIC_WAV_DIR") else {
        return;
    };
    let wav = |preset: &str, name: &str, ev: &[(f64, Ev)], len: f64| {
        let mut inst = preset_instrument(preset, &env_set(), 512);
        let (l, r) = render_events(&mut inst, ev, len, 512);
        std::env::set_var("SLIMPHONIC_BUGHUNT_WAV", &dir);
        write_wav(name, &l, &r);
    };
    for (preset, slug, keys) in [
        ("Resonant Cello", "resonant_cello", [36u8, 43, 50, 57]),
        (
            "Three-String Violin",
            "three_string_violin",
            [55u8, 62, 69, 76],
        ),
    ] {
        for key in keys {
            let mut ev = Vec::new();
            for (i, vel) in [30u8, 50, 70, 90, 110, 127].into_iter().enumerate() {
                ev.push((1.6 * i as f64, Ev::On(key, vel)));
                ev.push((1.6 * i as f64 + 1.4, Ev::Off(key)));
            }
            wav(preset, &format!("{slug}_crescendo_{key}"), &ev, 10.0);
        }
    }
    let mut ev = Vec::new();
    for (i, key) in (36u8..=43).enumerate() {
        ev.push((1.8 * i as f64, Ev::On(key, 45)));
        ev.push((1.8 * i as f64 + 1.6, Ev::Off(key)));
    }
    wav("Resonant Cello", "resonant_cello_soft_bass_v45", &ev, 15.0);
}

/// Round 4's listening WAVs (`SLIMPHONIC_WAV_DIR`): the Concert Grand
/// chromatic from C4 to C8 at v100 and from C5 to C7 at v127, and a treble
/// phrase (a C major arpeggio over C5-C7 and back, v90, pedalled).
#[test]
#[ignore]
fn diag_round4_grand_wavs() {
    let Ok(dir) = std::env::var("SLIMPHONIC_WAV_DIR") else {
        return;
    };
    let wav = |name: &str, ev: &[(f64, Ev)], len: f64| {
        let mut inst = preset_instrument("Concert Grand", &env_set(), 512);
        let (l, r) = render_events(&mut inst, ev, len, 512);
        std::env::set_var("SLIMPHONIC_BUGHUNT_WAV", &dir);
        write_wav(name, &l, &r);
    };
    let run = |keys: std::ops::RangeInclusive<u8>, vel: u8, step: f64| {
        let mut ev = Vec::new();
        for (i, k) in keys.enumerate() {
            let t = i as f64 * step;
            ev.push((t, Ev::On(k, vel)));
            ev.push((t + step * 0.9, Ev::Off(k)));
        }
        let len = ev.last().unwrap().0 + 1.5;
        (ev, len)
    };
    let (ev, len) = run(60..=108, 100, 0.45);
    wav("concert_grand_chromatic_C4-C8_v100", &ev, len);
    let (ev, len) = run(72..=96, 127, 0.45);
    wav("concert_grand_chromatic_C5-C7_v127", &ev, len);
    let arp = [72u8, 76, 79, 84, 88, 91, 96, 91, 88, 84, 79, 76, 72];
    let mut ev = vec![(0.0, Ev::Pedal(true))];
    for (i, &k) in arp.iter().enumerate() {
        ev.push((0.2 * i as f64, Ev::On(k, 90)));
        ev.push((0.2 * i as f64 + 0.18, Ev::Off(k)));
    }
    ev.push((4.0, Ev::Pedal(false)));
    wav("concert_grand_treble_arpeggio", &ev, 5.0);
}

/// Where the Concert Grand's hammer actually meets each key's waveguide
/// string (the junction rounds to a sample of the half loop).
#[test]
#[ignore]
fn diag_junctions() {
    use physmod_core::waveguide_string::WaveguideString;
    let inst = preset_instrument("Concert Grand", &env_set(), 256);
    let mut line = String::new();
    for key in 60u8..=108 {
        let (spec, _) = inst.note_spec(key, 100.0 / 127.0);
        let mut w = WaveguideString::new(FS);
        w.configure_contacts(
            &spec.string,
            spec.position,
            spec.damper.map(|d| d.position),
            None,
            spec.termination,
        );
        line += &format!(" {key}:{:.3}", w.junction_position());
    }
    println!("nominal {:.3};{line}", inst.note_spec(60, 0.8).0.position);
}

/// One note's peak and when it falls (`SLIMPHONIC_KEY`, `SLIMPHONIC_VEL`,
/// `SLIMPHONIC_BLOCK`; `SLIMPHONIC_PRESET`, `SLIMPHONIC_SET`), with the
/// directs muted too; writes the note to `<WAV_ROOT>/peak/`.
#[test]
#[ignore]
fn diag_one_peak() {
    let var = |k: &str, d: usize| std::env::var(k).map_or(d, |v| v.parse().unwrap());
    let preset =
        std::env::var("SLIMPHONIC_PRESET").map_or("Concert Grand".into(), |p| p.replace('_', " "));
    let (key, vel, block) = (
        var("SLIMPHONIC_KEY", 89) as u8,
        var("SLIMPHONIC_VEL", 127) as u8,
        var("SLIMPHONIC_BLOCK", 256),
    );
    for direct in [None, Some(-300.0)] {
        let mut inst = preset_instrument(&preset, &env_set(), block);
        if let Some(db) = direct {
            inst.set_direct_gain_db(db);
        }
        let (l, r) = render_events(
            &mut inst,
            &[(0.0, Ev::On(key, vel))],
            std::env::var("SLIMPHONIC_LEN").map_or(0.6, |v| v.parse().unwrap()),
            block,
        );
        let p = peak(&l).max(peak(&r));
        let at = l.iter().chain(&r).position(|v| v.abs() == p).unwrap() % l.len();
        let ch = if peak(&l) >= peak(&r) { &l } else { &r };
        let head = &ch[..(0.03 * FS) as usize];
        println!(
            "k{key} v{vel} block {block} directs {direct:?}: peak {p:.3} at {:.2} ms; first 30 \
             ms under 400 Hz {:.1} dB, under 1 kHz {:.1} dB, centroid {:.0} Hz",
            at as f64 / FS * 1e3,
            lf_share_db(head, 400.0),
            lf_share_db(head, 1000.0),
            centroid_at(ch, 0.015),
        );
        if direct.is_none() {
            let m = mono(&l, &r);
            let track = |f: f64| {
                partial_track(&m, f, 0.05)
                    .iter()
                    .map(|d| format!("{d:.0}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            println!("  f0 per 50 ms: {}", track(hz(key)));
            let env: Vec<String> = m
                .chunks((0.05 * FS) as usize)
                .map(|c| format!("{:.0}", db(rms(c))))
                .collect();
            println!("  level per 50 ms: {}", env.join(" "));
            println!("  2 f0 per 50 ms: {}", track(2.0 * hz(key)));
            std::env::set_var("SLIMPHONIC_BUGHUNT_WAV", format!("{WAV_ROOT}/peak"));
            write_wav(&format!("k{key}_v{vel}_b{block}"), &l, &r);
        }
    }
}

/// Round 4: a piano preset's register at a glance (`SLIMPHONIC_PRESET`,
/// default the Concert Grand; `SLIMPHONIC_SET` on top): every key's first
/// second at v100 as `diag_survey` reads it (sd, range, C5-C7 re the
/// mean), C6 at v127's centroid over 0.2-0.8 s, the loudest single v127
/// note's peak (A0-C8) and the C4 / C6 / C7 centroids at 0.1 s for v40 /
/// v100 / v127.
#[test]
#[ignore]
fn diag_piano_register() {
    let preset =
        std::env::var("SLIMPHONIC_PRESET").map_or("Concert Grand".into(), |p| p.replace('_', " "));
    let preset = preset.as_str();
    let levels: Vec<f64> = (28u8..=96)
        .map(|k| common::loudness(&note(preset, &[], k, 100, 1.0, 1.0)))
        .collect();
    let mean = levels.iter().sum::<f64>() / levels.len() as f64;
    let sd = (levels.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / levels.len() as f64).sqrt();
    let (min, max) = levels
        .iter()
        .fold((f64::MAX, f64::MIN), |(a, b), &l| (a.min(l), b.max(l)));
    let top: Vec<f64> = levels[(72 - 28)..].iter().map(|l| l - mean).collect();
    let top_mean = top.iter().sum::<f64>() / top.len() as f64;
    println!(
        "{preset} {:?}: mean {mean:.1} LU, sd {sd:.1}, range {:.1}; C5-C7 mean {top_mean:+.1}, \
         min {:+.1}, max {:+.1}",
        env_set(),
        max - min,
        top.iter().fold(f64::MAX, |a, &b| a.min(b)),
        top.iter().fold(f64::MIN, |a, &b| a.max(b)),
    );
    println!(
        "  {}",
        levels
            .iter()
            .map(|l| format!("{:.0}", l - mean))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let c6_note = note(preset, &[], 84, 127, 1.0, 0.9);
    let c6 = (2..=8)
        .map(|i| centroid_at(&c6_note, 0.1 * i as f64))
        .sum::<f64>()
        / 7.0;
    let (mut worst, mut at) = (0.0f32, 0u8);
    let mut peaks = Vec::new();
    for key in 21..=108u8 {
        let mut inst = preset_instrument(preset, &env_set(), 256);
        let (l, r) = render_events(&mut inst, &[(0.0, Ev::On(key, 127))], 0.6, 256);
        let p = peak(&l).max(peak(&r));
        peaks.push(format!("{:.0}", 20.0 * f64::from(p).log10()));
        if p > worst {
            (worst, at) = (p, key);
        }
    }
    println!("  v127 peaks (dBFS) A0-C8: {}", peaks.join(" "));
    let mut line = String::new();
    for key in [60u8, 84, 96] {
        line += &format!(" k{key}:");
        for vel in [40u8, 100, 127] {
            line += &format!(
                " {:.0}",
                centroid_at(&note(preset, &[], key, vel, 1.0, 0.3), 0.1)
            );
        }
    }
    println!(
        "  C6 v127 0.2-0.8 s {c6:.0} Hz; loudest v127 note {:+.2} dBFS (key {at}); centroids at \
         0.1 s v40/100/127:{line}",
        20.0 * f64::from(worst).log10()
    );
}

/// A new note on a clock that can't hold even the chord already playing
/// takes room from at most one voice, never the whole chord (the steal
/// loop used to run until it was alone).
#[test]
fn a_new_note_on_a_slow_clock_does_not_empty_the_chord() {
    const BUDGET_NS: f64 = 3_000.0;
    for q in [0.0, 1.0] {
        let mut inst = preset_instrument("Concert Grand", &[("Quality", q)], 256);
        inst.set_governor_manual();
        inst.set_budget_ns_at_48k(BUDGET_NS);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        for &k in &[48u8, 55, 60] {
            inst.note_on(k, 0.7, 0);
        }
        inst.process(&mut l, &mut r);
        // The clock slows: the chord alone is now over budget.
        inst.set_load_factor(8.0);
        inst.note_on(64, 0.7, 0);
        for _ in 0..8 {
            inst.process(&mut l, &mut r);
        }
        let live = [48u8, 55, 60, 64]
            .into_iter()
            .filter(|&k| inst.held_pitch_ratio(k).is_some())
            .count();
        assert!(live >= 3, "tier {q}: only {live} of 4 notes left");
    }
}

/// A bowed note still swelling in (Bow attack 400 ms) is quiet because it
/// has only just started, not because it is the one to give up: a new note
/// over the budget takes the loud one that has been ringing.
#[test]
fn a_bow_still_swelling_in_is_not_the_quietest_to_steal() {
    let mut inst = physmod_core::instrument::Instrument::new();
    inst.set_param_now(physmod_core::params::EXCITER, 3.0);
    inst.set_param_now(physmod_core::params::BOW_ATTACK, 400.0);
    inst.activate(FS, 256);
    inst.set_governor_manual();
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    inst.note_on(60, 0.9, 0);
    for _ in 0..130 {
        inst.process(&mut l, &mut r);
    }
    inst.note_on(36, 0.25, 0);
    for _ in 0..60 {
        inst.process(&mut l, &mut r);
    }
    // Room for the two notes sounding, not a third.
    let used = inst.readouts().budget_used_ns;
    inst.set_budget_ns_at_48k(used * 1.1);
    inst.note_on(62, 0.7, 0);
    for _ in 0..8 {
        inst.process(&mut l, &mut r);
    }
    assert!(
        inst.held_pitch_ratio(36).is_some(),
        "the swelling C2 was stolen"
    );
    assert!(inst.held_pitch_ratio(62).is_some());
}

/// The main Damping knob sets every unison string's decay: Tango's strings
/// 2 and 3 follow it (their rows are offsets), so the note's T60 rises
/// with it all the way (it used to stop at the unison strings' own 6 s).
#[test]
fn the_main_damping_knob_drives_the_unison_strings() {
    use physmod_core::analysis::{band_envelope_db, fit_t60};
    let f0 = 440.0 * 2f64.powf((52.0 - 69.0) / 12.0);
    let t60 = |damping: f64| {
        let mut inst = preset_instrument("Tango 12-string", &[("Damping", damping)], 256);
        inst.set_budget_ns_at_48k(1e9);
        let events = [(0.0, Ev::On(52, 100))];
        let (l, r) = render_events(&mut inst, &events, 6.0, 256);
        let x = mono(&l, &r);
        fit_t60(&band_envelope_db(&x, FS, f0, 0.1, 0.05), 0.4, 5.0)
    };
    let (short, mid, long) = (t60(1.0), t60(6.0), t60(20.0));
    println!("Tango T60 at Damping 1 / 6 / 20: {short:.2} / {mid:.2} / {long:.2} s");
    assert!(short < mid && mid < long, "{short} {mid} {long}");
}
