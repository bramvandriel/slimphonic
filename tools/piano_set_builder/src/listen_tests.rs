//! `#[ignore]`d: renders the same phrases through several built sets for the ear and measures
//! what the engine plays. Not part of CI.
//!
//! `PIANO_LISTEN_SETS="grand=/path/to/set;upright=/path" PIANO_LISTEN_OUT=<folder>
//!  cargo test --release listen_sets -- --ignored --nocapture`

use piano_core::{Caps, Engine, SoundSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const RATE: u32 = 48_000;
const BLOCK: usize = 512;

#[derive(Clone, Copy)]
enum Ev {
    On(u8, f64),
    Off(u8),
    Pedal(f64),
}

type Phrase = (&'static str, f64, Vec<(f64, Ev)>);

fn play(set: &Arc<SoundSet>, secs: f64, events: &[(f64, Ev)]) -> Vec<f32> {
    let mut engine = Engine::new(set.clone(), Caps::default(), f64::from(RATE));
    let mut events: Vec<(usize, Ev)> = events
        .iter()
        .map(|&(t, e)| ((t * f64::from(RATE)) as usize, e))
        .collect();
    events.sort_by_key(|e| e.0);
    let frames = (secs * f64::from(RATE)) as usize;
    let (mut out, mut left, mut right) =
        (Vec::with_capacity(frames * 2), [0.0; BLOCK], [0.0; BLOCK]);
    let (mut at, mut next) = (0, 0);
    while at < frames {
        while next < events.len() && events[next].0 < at + BLOCK {
            let (frame, ev) = events[next];
            match ev {
                Ev::On(key, v) => engine.note_on(key, v, frame - at),
                Ev::Off(key) => engine.note_off(key, 0.0, frame - at),
                Ev::Pedal(v) => engine.set_pedal(v, frame - at),
            }
            next += 1;
        }
        engine.render(&mut left, &mut right);
        for i in 0..BLOCK.min(frames - at) {
            out.extend([left[i], right[i]]);
        }
        at += BLOCK;
    }
    out
}

fn note(key: u8, v: f64, at: f64, len: f64) -> [(f64, Ev); 2] {
    [(at, Ev::On(key, v)), (at + len, Ev::Off(key))]
}

fn phrases() -> Vec<Phrase> {
    let mut soft = Vec::new();
    for (i, (key, v)) in [
        (62u8, 34.0),
        (65, 30.0),
        (69, 36.0),
        (67, 28.0),
        (65, 31.0),
        (62, 26.0),
    ]
    .into_iter()
    .enumerate()
    {
        soft.extend(note(key, v, 0.2 + 1.5 * i as f64, 1.3));
    }
    soft.extend(note(38, 30.0, 0.2, 4.5));
    soft.extend(note(45, 28.0, 5.0, 4.0));
    let mut loud = Vec::new();
    for (i, chord) in [
        [48u8, 55, 60, 63, 67],
        [41, 53, 60, 65, 68],
        [43, 55, 62, 67, 71],
        [36, 48, 60, 63, 67],
    ]
    .iter()
    .enumerate()
    {
        for &k in chord {
            loud.extend(note(
                k,
                112.0 + (k % 3) as f64 * 5.0,
                0.1 + 1.6 * i as f64,
                1.4,
            ));
        }
    }
    let ladder: Vec<_> = [
        8.0, 20.0, 32.0, 44.0, 56.0, 68.0, 80.0, 92.0, 104.0, 116.0, 127.0,
    ]
    .into_iter()
    .enumerate()
    .flat_map(|(i, v)| note(60, v, 0.2 + 1.3 * i as f64, 1.0))
    .collect();
    let mut run = Vec::new();
    for (i, key) in (21..=108u8).enumerate() {
        run.extend(note(key, 80.0, 0.1 + 0.2 * i as f64, 0.15));
    }
    for (i, key) in (21..=108u8).rev().step_by(2).enumerate() {
        run.extend(note(key, 80.0, 18.0 + 0.2 * i as f64, 0.15));
    }
    let mut pedalled = vec![(0.0, Ev::Pedal(1.0))];
    for (i, key) in [36u8, 43, 48, 52, 55, 59, 64, 67, 72]
        .into_iter()
        .enumerate()
    {
        pedalled.extend(note(key, 70.0, 0.2 + 0.3 * i as f64, 0.2));
    }
    pedalled.push((6.0, Ev::Pedal(0.0)));
    pedalled.extend([(7.0, Ev::Pedal(0.5))]);
    for k in [48u8, 55, 64] {
        pedalled.extend(note(k, 90.0, 7.1, 0.5));
    }
    pedalled.extend([
        (10.0, Ev::Pedal(0.0)),
        (10.3, Ev::Pedal(1.0)),
        (12.5, Ev::Pedal(0.0)),
    ]);
    vec![
        ("soft-slow", 11.0, soft),
        ("loud-chords", 8.5, loud),
        ("velocity-ladder-c4", 16.5, ladder),
        ("range-run", 36.0, run),
        ("pedalled", 14.0, pedalled),
    ]
}

/// The mechanical noises alone at Mechanics 1.0, one stereo render per part: staccato soft notes
/// (their releases land on the note's tail), the same keys pressed silently and released (the
/// release noise alone), and the pedal pressed and lifted with no key.
fn noise_parts(set: &Arc<SoundSet>) -> [Vec<f32>; 3] {
    let keys = [33u8, 45, 57, 60, 69, 81, 93, 105];
    let render = |setup: &dyn Fn(&mut Engine, usize), secs: f64| {
        let mut engine = Engine::new(set.clone(), Caps::default(), f64::from(RATE));
        engine.set_mechanics(1.0);
        let frames = (secs * f64::from(RATE)) as usize;
        let (mut out, mut left, mut right) = (Vec::new(), [0.0; BLOCK], [0.0; BLOCK]);
        let mut at = 0;
        while at < frames {
            setup(&mut engine, at);
            engine.render(&mut left, &mut right);
            for i in 0..BLOCK.min(frames - at) {
                out.extend([left[i], right[i]]);
            }
            at += BLOCK;
        }
        out
    };
    let every = |i: usize| (RATE as usize / 2) * (i + 1) / BLOCK * BLOCK;
    let staccato = render(
        &|e, at| {
            for (i, &key) in keys.iter().enumerate() {
                if at == every(i) {
                    e.note_on(key, 40.0, 0);
                }
                if at == every(i) + 4 * BLOCK {
                    e.note_off(key, 0.0, 0);
                }
            }
        },
        5.0,
    );
    let silent = render(
        &|e, at| {
            for (i, &key) in keys.iter().enumerate() {
                if at == every(i) {
                    e.hold_silently(key, 0);
                }
                if at == every(i) + 4 * BLOCK {
                    e.note_off(key, 0.0, 0);
                }
            }
        },
        5.0,
    );
    let pedal = render(
        &|e, at| {
            if at == RATE as usize / 2 / BLOCK * BLOCK {
                e.set_pedal(1.0, 0);
            }
            if at == 3 * RATE as usize / BLOCK * BLOCK {
                e.set_pedal(0.0, 0);
            }
        },
        5.0,
    );
    [staccato, silent, pedal]
}

fn peak_of(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

fn left(audio: &[f32]) -> Vec<f32> {
    audio.chunks(2).map(|f| f[0]).collect()
}

/// The strongest frequency within 60 ct of `expected_hz` (Hann window, 0.5 ct grid), in cents.
fn offset_cents(x: &[f32], expected_hz: f64) -> f64 {
    let n = x.len();
    let window: Vec<f64> = (0..n)
        .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos())
        .collect();
    let magnitude = |cents: f64| {
        let w = std::f64::consts::TAU * expected_hz * 2f64.powf(cents / 1200.0) / f64::from(RATE);
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &s) in x.iter().enumerate() {
            let v = f64::from(s) * window[i];
            re += v * (w * i as f64).cos();
            im += v * (w * i as f64).sin();
        }
        re * re + im * im
    };
    (-120..=120)
        .map(|c| f64::from(c) * 0.5)
        .max_by(|&a, &b| magnitude(a).total_cmp(&magnitude(b)))
        .unwrap_or(0.0)
}

/// The spectral centroid in Hz of 4096 frames, by a direct DFT up to 12 kHz.
fn centroid(x: &[f32]) -> f64 {
    let n = 4096.min(x.len());
    let (mut num, mut den) = (0.0, 0.0);
    for k in (1..n / 2).filter(|k| (*k as f64) * f64::from(RATE) / (n as f64) < 12_000.0) {
        let w = std::f64::consts::TAU * k as f64 / n as f64;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &s) in x[..n].iter().enumerate() {
            let h = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
            re += f64::from(s) * h * (w * i as f64).cos();
            im += f64::from(s) * h * (w * i as f64).sin();
        }
        let p = re * re + im * im;
        num += p * k as f64 * f64::from(RATE) / n as f64;
        den += p;
    }
    num / den.max(1e-30)
}

/// 25 ms rms envelope in dB.
fn envelope(x: &[f32]) -> Vec<f64> {
    x.chunks(RATE as usize / 40).map(|w| db(rms(w))).collect()
}

fn measure(name: &str, set: &Arc<SoundSet>, load_ms: u128) {
    println!(
        "== {name}: {} Hz, {} ch, {} roots, {} layers, {:.1} MB RAM, {} files, load {load_ms} ms",
        set.sample_rate,
        set.channels,
        set.roots.len(),
        set.layers.len(),
        set.bytes as f64 / 1e6,
        set.files_decoded
    );
    println!(
        "layer levels (dB): {:?}",
        set.layers.iter().map(|l| l.level_db).collect::<Vec<_>>()
    );
    let loops: Vec<f64> = set
        .roots
        .iter()
        .flat_map(|r| &r.samples)
        .filter_map(|s| {
            s.loop_points
                .map(|l| l.start as f64 / f64::from(set.sample_rate))
        })
        .collect();
    let total: usize = set.roots.iter().map(|r| r.samples.len()).sum();
    let mut sorted = loops.clone();
    sorted.sort_by(f64::total_cmp);
    println!(
        "loops: {} of {total} samples have one; start s min {:.2} median {:.2} max {:.2}",
        loops.len(),
        sorted.first().unwrap_or(&0.0),
        sorted.get(sorted.len() / 2).unwrap_or(&0.0),
        sorted.last().unwrap_or(&0.0)
    );
    println!("level of first 200 ms, dB, by key at v32/v64/v100/v127:");
    for key in [28u8, 36, 48, 60, 72, 84, 96, 104] {
        let l: Vec<String> = [32.0, 64.0, 100.0, 127.0]
            .iter()
            .map(|&v| {
                let a = play(set, 0.2, &[(0.0, Ev::On(key, v))]);
                format!("{:6.1}", db(rms(&a)))
            })
            .collect();
        println!("  key {key:>3}: {}", l.join(" "));
    }
    println!("tuning offset from equal temperament A440 (cents, v100, 1 s after 0.2 s):");
    let mut offs = Vec::new();
    for key in [33u8, 45, 57, 69, 81, 93, 105] {
        let a = left(&play(set, 1.5, &[(0.0, Ev::On(key, 100.0))]));
        let hz = 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0);
        let c = offset_cents(&a[RATE as usize / 5..RATE as usize / 5 + RATE as usize], hz);
        offs.push(format!("{key}:{c:+.1}"));
    }
    println!("  {}", offs.join(" "));
    println!("centroid Hz at v50/v110 (first 4096 frames from 50 ms):");
    for key in [36u8, 48, 60, 72, 84] {
        let c: Vec<String> = [50.0, 110.0]
            .iter()
            .map(|&v| {
                let a = left(&play(set, 0.3, &[(0.0, Ev::On(key, v))]));
                format!("{:7.0}", centroid(&a[2400..]))
            })
            .collect();
        println!("  key {key:>3}: {}", c.join(" "));
    }
    println!("decay of a held note (v80): seconds from peak to -20 / -40 dB, then late floor (18-20 s) re peak, loop ripple (peak-to-peak dB of 25 ms rms after the loop start, 8-18 s detrended):");
    for key in [36u8, 48, 60, 72, 84, 96] {
        let a = left(&play(set, 21.0, &[(0.0, Ev::On(key, 80.0))]));
        let env = envelope(&a);
        let peak = env.iter().copied().fold(f64::MIN, f64::max);
        let at = |drop: f64| {
            let p = env.iter().position(|&e| e >= peak - 0.01).unwrap_or(0);
            env[p..]
                .iter()
                .position(|&e| e <= peak - drop)
                .map_or(f64::NAN, |i| i as f64 * 0.025)
        };
        let floor = db(rms(&a[18 * RATE as usize..20 * RATE as usize])) - peak;
        let seg = &env[8 * 40..18 * 40];
        let n = seg.len() as f64;
        let (mx, my) = ((n - 1.0) / 2.0, seg.iter().sum::<f64>() / n);
        let slope = seg
            .iter()
            .enumerate()
            .map(|(i, y)| (i as f64 - mx) * (y - my))
            .sum::<f64>()
            / (0..seg.len()).map(|i| (i as f64 - mx).powi(2)).sum::<f64>();
        let resid: Vec<f64> = seg
            .iter()
            .enumerate()
            .map(|(i, y)| y - my - slope * (i as f64 - mx))
            .collect();
        let ripple = resid.iter().copied().fold(f64::MIN, f64::max)
            - resid.iter().copied().fold(f64::MAX, f64::min);
        println!("  key {key:>3}: -20 dB {:5.2} s, -40 dB {:5.2} s, floor {floor:6.1} dB, ripple {ripple:4.1} dB", at(20.0), at(40.0));
    }
}

#[test]
#[ignore]
fn listen_sets() {
    let (Some(sets), Some(out)) = (
        std::env::var("PIANO_LISTEN_SETS").ok(),
        std::env::var_os("PIANO_LISTEN_OUT"),
    ) else {
        println!("PIANO_LISTEN_SETS and PIANO_LISTEN_OUT are not set: nothing to render");
        return;
    };
    let out = PathBuf::from(out);
    std::fs::create_dir_all(&out).unwrap();
    let mut loaded = Vec::new();
    for spec in sets.split(';') {
        let (name, dir) = spec.split_once('=').expect("name=dir");
        let start = Instant::now();
        let set = Arc::new(SoundSet::load(dir.as_ref()).expect("the set loads"));
        let ms = start.elapsed().as_millis();
        measure(name, &set, ms);
        loaded.push((name.to_string(), set));
    }
    // The noises: parts one after another (staccato notes, silent releases, pedal down then up),
    // as the engine plays them; and again with the two noise-only parts 24 dB louder. One gain
    // for every set, so their levels stay as they play.
    let parts: Vec<(&str, [Vec<f32>; 3])> = loaded
        .iter()
        .map(|(n, s)| (n.as_str(), noise_parts(s)))
        .collect();
    for boost in [1.0f32, 15.85] {
        let joined = |p: &[Vec<f32>; 3]| -> Vec<f32> {
            let gap = vec![0.0f32; RATE as usize * 2];
            let mut all = Vec::new();
            for (i, part) in p.iter().enumerate() {
                let g = if i == 0 { 1.0 } else { boost };
                all.extend(part.iter().map(|s| s * g));
                all.extend(&gap);
            }
            all
        };
        let all: Vec<Vec<f32>> = parts.iter().map(|(_, p)| joined(p)).collect();
        let peak = all.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
        let gain = if peak > 0.89 { 0.89 / peak } else { 1.0 };
        for ((name, _), audio) in parts.iter().zip(&all) {
            let ints: Vec<i32> = audio.iter().map(|&s| (s * gain * 32767.0) as i32).collect();
            let suffix = if boost > 1.0 {
                "-noises-boosted"
            } else {
                "-noises"
            };
            let path = out.join(format!("{name}{suffix}.wav"));
            wav_writer::write_wav_pcm(&path, 2, RATE, 16, &ints, &Default::default()).unwrap();
            println!(
                "noises: {name}{suffix} peak {:.3} (gain {gain:.3})",
                peak * gain
            );
        }
    }
    for (phrase, secs, events) in phrases() {
        let renders: Vec<(&str, Vec<f32>)> = loaded
            .iter()
            .map(|(n, s)| (n.as_str(), play(s, secs, &events)))
            .collect();
        let peak = renders
            .iter()
            .flat_map(|(_, a)| a)
            .fold(0.0f32, |m, x| m.max(x.abs()));
        // One gain for every set, so their levels stay as they play.
        let gain = if peak > 0.89 { 0.89 / peak } else { 1.0 };
        // And each set at the first set's loudness (rms), for comparing timbre rather than level.
        let target = rms(&renders[0].1);
        for (name, audio) in &renders {
            let matched = (target / rms(audio)).min(0.89 / f64::from(peak_of(audio))) as f32;
            for (suffix, g) in [("", gain), ("-matched", matched)] {
                let ints: Vec<i32> = audio.iter().map(|&s| (s * g * 32767.0) as i32).collect();
                let path = out.join(format!("{name}-{phrase}{suffix}.wav"));
                wav_writer::write_wav_pcm(&path, 2, RATE, 16, &ints, &Default::default()).unwrap();
            }
            println!(
                "{phrase}: {name} peak {:.3} rms {:.1} dBFS (gain {gain:.3})",
                audio.iter().fold(0.0f32, |m, x| m.max(x.abs())) * gain,
                db(rms(audio) * f64::from(gain))
            );
        }
    }
}
