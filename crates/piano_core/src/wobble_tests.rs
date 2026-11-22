//! `#[ignore]`d: the held-tail "loop wobble" of the Slim Piano on a real built set, with the two
//! engine fixes (the unison's cap, `ageing::Cap`; the loop's levelling, `set::level_loop`)
//! switched off and on one by one. Not part of CI.
//!
//! `SLIMPHONIC_PIANO_SET=<set folder> cargo test --release wobble_table -- --ignored --nocapture`
//! prints the fast ripple per key; `wobble_listen` (the grand) writes the before and after files
//! to `~/.cache/slimphonic/live/piano-listen/wobble/`.

use crate::set::FIXES_OFF;
use crate::{Caps, Engine, SoundSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;

const RATE: u32 = 48_000;
const BLOCK: usize = 4096;

/// What the player did: `(second, key, velocity)` down and `(second, key)` up, the pedal's
/// `(from, to)` seconds.
struct Script {
    on: Vec<(f64, u8, f64)>,
    off: Vec<(f64, u8)>,
    pedal: Option<(f64, f64)>,
    secs: f64,
}

#[derive(Clone, Copy)]
struct Fixes {
    cap_unison: bool,
    level_loops: bool,
}

const BEFORE: Fixes = Fixes {
    cap_unison: false,
    level_loops: false,
};
const AFTER: Fixes = Fixes {
    cap_unison: true,
    level_loops: true,
};

fn off_bits(f: Fixes) -> u8 {
    u8::from(!f.cap_unison) | (u8::from(!f.level_loops) << 1)
}

fn load(dir: &std::ffi::OsStr, f: Fixes) -> Arc<SoundSet> {
    FIXES_OFF.store(off_bits(f), Ordering::Relaxed);
    let t = std::time::Instant::now();
    let set = SoundSet::load(dir.as_ref()).expect("the real set loads");
    println!(
        "  load, levelling {}: {:.3} s",
        if f.level_loops { "on" } else { "off" },
        t.elapsed().as_secs_f64()
    );
    FIXES_OFF.store(0, Ordering::Relaxed);
    Arc::new(set)
}

/// Renders the script with the engine at its defaults but for `unison`, `resonance` and
/// `mechanics`; `cap_unison` is read when each note starts.
fn play(
    set: &Arc<SoundSet>,
    s: &Script,
    unison: bool,
    cap_unison: bool,
    knobs: (f64, f64),
) -> (Vec<f32>, Vec<f32>) {
    let caps = Caps {
        unison,
        variation: false,
        ..Caps::default()
    };
    let mut e = Engine::new(set.clone(), caps, f64::from(RATE));
    e.set_resonance(knobs.0);
    e.set_mechanics(knobs.1);
    let at = |t: f64| (t * f64::from(RATE)) as usize;
    let mut events: Vec<(usize, u8, u8, f64)> = Vec::new();
    for &(t, k, v) in &s.on {
        events.push((at(t), 1, k, v));
    }
    for &(t, k) in &s.off {
        events.push((at(t), 2, k, 0.0));
    }
    if let Some((a, b)) = s.pedal {
        events.push((at(a), 0, 0, 1.0));
        events.push((at(b), 0, 0, 0.0));
    }
    events.sort_by_key(|e| e.0);
    let frames = at(s.secs);
    let (mut l, mut r) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
    let (mut bl, mut br) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
    let (mut next, mut pos) = (0, 0);
    while pos < frames {
        while next < events.len() && events[next].0 < pos + BLOCK {
            let (frame, kind, key, value) = events[next];
            FIXES_OFF.store(u8::from(!cap_unison), Ordering::Relaxed);
            match kind {
                1 => e.note_on(key, value, frame - pos),
                2 => e.note_off(key, 0.0, frame - pos),
                _ => e.set_pedal(value, frame - pos),
            }
            FIXES_OFF.store(0, Ordering::Relaxed);
            next += 1;
        }
        e.render(&mut bl, &mut br);
        let n = BLOCK.min(frames - pos);
        l.extend_from_slice(&bl[..n]);
        r.extend_from_slice(&br[..n]);
        pos += BLOCK;
    }
    (l, r)
}

/// Peak to peak, in dB, of the 25 ms level (both channels in power, or the left alone) from
/// `from` seconds to the last window within 60 dB of the loudest, anything slower than about
/// 0.25 Hz removed (the mean over 4 s taken off).
fn fast_ripple_db(l: &[f32], r: &[f32], from: f64, both: bool) -> f64 {
    let w = RATE as usize / 40;
    let db: Vec<f64> = (0..l.len() / w)
        .map(|i| {
            let p: f64 = (i * w..(i + 1) * w)
                .map(|j| f64::from(l[j]).powi(2) + if both { f64::from(r[j]).powi(2) } else { 0.0 })
                .sum();
            10.0 * (p / w as f64).max(1e-14).log10()
        })
        .collect();
    let peak = db.iter().copied().fold(f64::MIN, f64::max);
    let first = (from * 40.0) as usize;
    let last = db.iter().rposition(|&d| d > peak - 60.0).unwrap_or(0);
    if last <= first + 40 {
        return f64::NAN;
    }
    // The mean over 4 s about each window, shrinking symmetrically at the ends so a steep
    // decay leaves no one-sided bias there.
    let detrended: Vec<f64> = (first..=last)
        .map(|i| {
            let half = 80.min(i - first).min(last - i);
            db[i] - db[i - half..=i + half].iter().sum::<f64>() / (2 * half + 1) as f64
        })
        .collect();
    detrended.iter().copied().fold(f64::MIN, f64::max)
        - detrended.iter().copied().fold(f64::MAX, f64::min)
}

/// The velocity that stands for `layer` and the seconds into the note its loop begins.
fn layer_note(set: &SoundSet, key: u8, layer: Option<usize>, at: f64) -> (f64, f64) {
    let root = set
        .roots
        .iter()
        .min_by_key(|r| (i32::from(r.midi) - i32::from(key)).abs())
        .expect("a root");
    let layer = layer.unwrap_or_else(|| {
        (0..root.samples.len())
            .min_by(|&a, &b| {
                let d = |i: usize| (f64::from(set.layers[i].velocity_centre) - at).abs();
                d(a).total_cmp(&d(b))
            })
            .unwrap_or(0)
    });
    let s = &root.samples[layer];
    let start = s.loop_points.map_or(0.0, |l| {
        (l.start as f64 - f64::from(set.pre_roll_frames)) / f64::from(set.sample_rate)
    });
    (f64::from(set.layers[layer].velocity_centre), start)
}

#[test]
#[ignore]
fn wobble_table() {
    let Some(dir) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to measure");
        return;
    };
    let sets = [
        (load(&dir, BEFORE), false),
        (
            load(
                &dir,
                Fixes {
                    cap_unison: false,
                    level_loops: true,
                },
            ),
            true,
        ),
    ];
    println!(
        "{} (variation off, Resonance 0, Mechanics 0; dB peak to peak, 25 ms level)",
        sets[0].0.name
    );
    println!("key vel | unison on, both ch: before fix1 fix2 both | left only: before fix1 fix2 both | unison off, both: before fix2 | loop start s");
    for (soft, vel_label) in [(false, "v80"), (true, "soft")] {
        for key in [36u8, 48, 60, 72, 84, 57] {
            let (velocity, loop_secs) = {
                let (v, start) = layer_note(&sets[0].0, key, soft.then_some(0), 80.0);
                (if soft { v } else { 80.0 }, start)
            };
            let script = Script {
                on: vec![(0.0, key, velocity)],
                off: vec![],
                pedal: None,
                secs: 20.0,
            };
            let from = (loop_secs + 0.3).max(1.0);
            let run = |s: usize, unison: bool, cap: bool| {
                play(&sets[s].0, &script, unison, cap, (0.0, 0.0))
            };
            let row = |states: &[(usize, bool)], unison: bool, both: bool| {
                states
                    .iter()
                    .map(|&(s, cap)| {
                        let (l, r) = run(s, unison, cap);
                        format!("{:5.1}", fast_ripple_db(&l, &r, from, both))
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let on = [(0, false), (0, true), (1, false), (1, true)];
            println!(
                "{key:3} {vel_label:4} | {} | {} | {} | {:.1}",
                row(&on, true, true),
                row(&on, true, false),
                row(&[(0, false), (1, false)], false, true),
                loop_secs
            );
        }
    }
}

fn write(dir: &std::path::Path, name: &str, l: &[f32], r: &[f32], gain: f32) {
    let pcm: Vec<i32> = l
        .iter()
        .zip(r)
        .flat_map(|(l, r)| [l, r])
        .map(|&s| (s * gain * 32767.0).round().clamp(-32767.0, 32767.0) as i32)
        .collect();
    wav_writer::write_wav_pcm(&dir.join(name), 2, RATE, 16, &pcm, &Default::default())
        .expect("write a WAV");
}

/// The tail boost, in dB, of the `tail-` files: fixed for all of them.
const TAIL_BOOST_DB: f32 = 12.0;

#[test]
#[ignore]
fn wobble_listen() {
    let Some(dir) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to render");
        return;
    };
    let out = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(".cache/slimphonic/live/piano-listen/wobble");
    std::fs::create_dir_all(&out).expect("create the listening folder");
    let before = load(&dir, BEFORE);
    let after = load(&dir, AFTER);
    let single = |key: u8, velocity: f64| Script {
        on: vec![(0.0, key, velocity)],
        off: vec![(19.5, key)],
        pedal: None,
        secs: 20.0,
    };
    let (_, _) = (&before, &after);
    let soft = f64::from(before.layers[0].velocity_centre);
    let phrase = Script {
        on: vec![
            (0.0, 48, 70.0),
            (2.0, 64, 72.0),
            (5.0, 67, 68.0),
            (9.0, 72, 70.0),
            (13.0, 76, 66.0),
        ],
        off: vec![(16.0, 48), (16.0, 64), (17.0, 67), (18.0, 72), (18.0, 76)],
        pedal: Some((0.0, 21.0)),
        secs: 24.0,
    };
    let scripts = [
        ("C4-v80", single(60, 80.0)),
        ("C5-v80", single(72, 80.0)),
        ("C2-soft", single(36, soft)),
        ("C4-soft", single(60, soft)),
        ("phrase", phrase),
    ];
    let mut tail_peak = 0.0f32;
    let mut pairs = Vec::new();
    for (name, script) in &scripts {
        let b = play(&before, script, true, false, (0.5, 0.3));
        let a = play(&after, script, true, true, (0.5, 0.3));
        let peak =
            |x: &(Vec<f32>, Vec<f32>)| x.0.iter().chain(&x.1).fold(0.0f32, |m, s| m.max(s.abs()));
        let gain = (0.89 / peak(&a).max(peak(&b))).min(1.0);
        let from = 8 * RATE as usize;
        for x in [&a, &b] {
            let t = x.0[from..]
                .iter()
                .chain(&x.1[from..])
                .fold(0.0f32, |m, s| m.max(s.abs()));
            tail_peak = tail_peak.max(t * gain);
        }
        println!(
            "{name}: gain {gain:.3}, peak before {:.3} after {:.3}",
            peak(&b),
            peak(&a)
        );
        pairs.push((name, gain, b, a));
    }
    let boost = 10f32.powf(TAIL_BOOST_DB / 20.0).min(0.9 / tail_peak);
    println!("tail boost {:.1} dB", 20.0 * boost.log10());
    for (name, gain, b, a) in &pairs {
        let from = 8 * RATE as usize;
        for (label, x) in [("before", b), ("after", a)] {
            write(&out, &format!("{label}-{name}.wav"), &x.0, &x.1, *gain);
            write(
                &out,
                &format!("tail-{label}-{name}.wav"),
                &x.0[from..],
                &x.1[from..],
                gain * boost,
            );
        }
    }
    println!("tail boost used: {:.1} dB", 20.0 * boost.log10());
}
