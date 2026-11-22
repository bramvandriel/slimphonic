//! `#[ignore]`d: the held-tail "loop wobble" of the Slim Piano on a real built set, in the
//! states a loop can be treated in (`State`): both fixes off (0), the first fix as it was merged
//! (A: levelled, then cross-faded), the order fixed (B), each ear levelled alone (C), and a
//! lower limit on the turn-up (D, E). Not part of CI.
//!
//! `SLIMPHONIC_PIANO_SET=<set folder> cargo test --release wobble_table -- --ignored --nocapture`
//! prints the fast ripple per key and state; `loop_gain_table` what the levelling turns up;
//! `wobble_listen` writes the files of one set to `~/.cache/slimphonic/live/piano-listen/wobble2/`.

use crate::manifest::Manifest;
use crate::set::{cross_fade_loop, fade_frames, level_gains, LoopTreatment};
use crate::{Caps, Engine, SoundSet};
use std::sync::Arc;

const RATE: u32 = 48_000;
const BLOCK: usize = 4096;
/// The limit the first fix was merged with, in dB.
const MERGED_MAX_GAIN_DB: f64 = 20.0;
/// The lower limit D and E try.
const LOWER_MAX_GAIN_DB: f64 = 10.0;

/// What the player did: `(second, key, velocity)` down and `(second, key)` up, the pedal's
/// `(from, to)` seconds.
struct Script {
    on: Vec<(f64, u8, f64)>,
    off: Vec<(f64, u8)>,
    pedal: Option<(f64, f64)>,
    secs: f64,
}

/// One way of treating the loops and the unison, named as the listening folder names it.
#[derive(Clone, Copy)]
struct State {
    letter: &'static str,
    name: &'static str,
    cap_unison: bool,
    treat: LoopTreatment,
}

const fn state(
    letter: &'static str,
    name: &'static str,
    fixed: bool,
    fade_first: bool,
    per_channel: bool,
    max_gain_db: f64,
) -> State {
    State {
        letter,
        name,
        cap_unison: fixed,
        treat: LoopTreatment {
            level: fixed,
            fade_first,
            per_channel,
            max_gain_db,
        },
    }
}

const STATES: [State; 6] = [
    state(
        "0",
        "both-fixes-off",
        false,
        false,
        false,
        MERGED_MAX_GAIN_DB,
    ),
    state("A", "as-merged", true, false, false, MERGED_MAX_GAIN_DB),
    state("B", "order-fixed", true, true, false, MERGED_MAX_GAIN_DB),
    state("C", "per-channel", true, true, true, MERGED_MAX_GAIN_DB),
    state("D", "lower-limit", true, true, false, LOWER_MAX_GAIN_DB),
    state(
        "E",
        "per-channel-lower-limit",
        true,
        true,
        true,
        LOWER_MAX_GAIN_DB,
    ),
];

fn load(dir: &std::ffi::OsStr, state: &State) -> Arc<SoundSet> {
    Arc::new(SoundSet::load_treated(dir.as_ref(), &state.treat).expect("the real set loads"))
}

/// Renders the script with the engine at its defaults but for `unison`, `resonance` and
/// `mechanics`.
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
    e.unison_cap = cap_unison;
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
            match kind {
                1 => e.note_on(key, value, frame - pos),
                2 => e.note_off(key, 0.0, frame - pos),
                _ => e.set_pedal(value, frame - pos),
            }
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

/// The three ripples of a held tail, in dB peak to peak, from `from` seconds to the last window
/// within 60 dB of the loudest, anything slower than about 0.25 Hz removed (the mean over 4 s
/// taken off): of the 25 ms level of both channels in power, of the worse ear's, and of the
/// difference between the ears' levels (the balance).
#[derive(Clone, Copy, Debug)]
struct Ripple {
    both: f64,
    worse_ear: f64,
    balance: f64,
}

fn tail_ripple(l: &[f32], r: &[f32], from: f64) -> Ripple {
    let w = RATE as usize / 40;
    let db = |f: &dyn Fn(usize) -> f64| -> Vec<f64> {
        (0..l.len() / w)
            .map(|i| {
                10.0 * ((i * w..(i + 1) * w).map(f).sum::<f64>() / w as f64)
                    .max(1e-14)
                    .log10()
            })
            .collect()
    };
    let sq = |x: &[f32], j: usize| f64::from(x[j]).powi(2);
    let both = db(&|j| sq(l, j) + sq(r, j));
    let (left, right) = (db(&|j| sq(l, j)), db(&|j| sq(r, j)));
    let peak = both.iter().copied().fold(f64::MIN, f64::max);
    let first = (from * 40.0) as usize;
    let last = both.iter().rposition(|&d| d > peak - 60.0).unwrap_or(0);
    if last <= first + 40 {
        return Ripple {
            both: f64::NAN,
            worse_ear: f64::NAN,
            balance: f64::NAN,
        };
    }
    // The mean over 4 s about each window, shrinking symmetrically at the ends so a steep
    // decay leaves no one-sided bias there.
    let swing = |db: &[f64]| {
        let detrended: Vec<f64> = (first..=last)
            .map(|i| {
                let half = 80.min(i - first).min(last - i);
                db[i] - db[i - half..=i + half].iter().sum::<f64>() / (2 * half + 1) as f64
            })
            .collect();
        detrended.iter().copied().fold(f64::MIN, f64::max)
            - detrended.iter().copied().fold(f64::MAX, f64::min)
    };
    let balance: Vec<f64> = left.iter().zip(&right).map(|(a, b)| a - b).collect();
    Ripple {
        both: swing(&both),
        worse_ear: swing(&left).max(swing(&right)),
        balance: swing(&balance),
    }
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

/// The sets' notes of the table: `(key, soft)`.
fn table_notes() -> Vec<(u8, bool)> {
    [false, true]
        .into_iter()
        .flat_map(|soft| [36u8, 48, 60, 72, 84, 57].map(|k| (k, soft)))
        .collect()
}

#[test]
#[ignore]
fn wobble_table() {
    let Some(dir) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to measure");
        return;
    };
    let notes = table_notes();
    let mut starts = vec![0.0; notes.len()];
    let mut name = String::new();
    // Per state, per note: the ripples with the unison on.
    let mut rows: Vec<Vec<Ripple>> = Vec::new();
    for state in &STATES {
        let t = std::time::Instant::now();
        let set = load(&dir, state);
        println!(
            "  load, state {}: {:.3} s",
            state.letter,
            t.elapsed().as_secs_f64()
        );
        name = set.name.clone();
        let mut row = Vec::new();
        for (i, &(key, soft)) in notes.iter().enumerate() {
            let (v, start) = layer_note(&set, key, soft.then_some(0), 80.0);
            starts[i] = start;
            let script = Script {
                on: vec![(0.0, key, if soft { v } else { 80.0 })],
                off: vec![],
                pedal: None,
                secs: 20.0,
            };
            let (l, r) = play(&set, &script, true, state.cap_unison, (0.0, 0.0));
            row.push(tail_ripple(&l, &r, (start + 0.3).max(1.0)));
        }
        rows.push(row);
    }
    println!(
        "{name} (variation off, Resonance 0, Mechanics 0, unison on; dB peak to peak of the 25 ms level: both channels / worse ear / balance)"
    );
    println!(
        "key vel  | loop s | {}",
        STATES.map(|s| s.letter).join("            | ")
    );
    for (i, &(key, soft)) in notes.iter().enumerate() {
        let cells: Vec<String> = rows
            .iter()
            .map(|row| {
                let r = row[i];
                format!("{:5.1} {:5.1} {:5.1}", r.both, r.worse_ear, r.balance)
            })
            .collect();
        println!(
            "{key:3} {:4} | {:6.2} | {}",
            if soft { "soft" } else { "v80" },
            starts[i],
            cells.join(" | ")
        );
    }
}

/// The loop's gains, in dB, per looped file of the manifest, for `treat` (the files cross-faded
/// first, as the load does): the largest turn-up of each loop and how far the gain swings across
/// one lap (which is how far the file's own noise floor moves each lap).
fn loop_gain_stats(
    dir: &std::ffi::OsStr,
    treat: &LoopTreatment,
    layer: Option<usize>,
) -> (Vec<f64>, Vec<f64>) {
    let manifest =
        Manifest::read(&std::path::Path::new(dir).join("manifest.json")).expect("manifest");
    let (mut tops, mut swings) = (Vec::new(), Vec::new());
    for root in &manifest.roots {
        for (i, sample) in root.samples.iter().enumerate() {
            let (Some(l), true) = (sample.loop_points, layer.is_none_or(|x| x == i)) else {
                continue;
            };
            let decoded =
                audio_decode::decode_mono_or_stereo(&std::path::Path::new(dir).join(&sample.file))
                    .expect("decode");
            let channels = decoded.channels as usize;
            let mut x = decoded.samples;
            cross_fade_loop(&mut x, channels, &l, fade_frames(&l, manifest.sample_rate));
            let Some(gains) = level_gains(&x, channels, &l, manifest.sample_rate, treat) else {
                continue;
            };
            let db: Vec<f64> = gains.iter().map(|&g| 20.0 * f64::from(g).log10()).collect();
            let top = db.iter().copied().fold(f64::MIN, f64::max);
            let bottom = db.iter().copied().fold(f64::MAX, f64::min);
            tops.push(top);
            swings.push(top - bottom);
        }
    }
    (tops, swings)
}

#[test]
#[ignore]
fn loop_gain_table() {
    let Some(dir) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to measure");
        return;
    };
    let quantile = |v: &mut Vec<f64>, q: f64| {
        v.sort_by(f64::total_cmp);
        v[((v.len() - 1) as f64 * q).round() as usize]
    };
    println!("loop gains in dB (per loop: its largest turn-up; and its swing over a lap), floor {MERGED_MAX_GAIN_DB} dB");
    for (label, layer) in [("soft layer", Some(0)), ("all layers", None)] {
        for per_channel in [false, true] {
            let treat = LoopTreatment {
                per_channel,
                ..STATES[2].treat
            };
            let (tops, mut swings) = loop_gain_stats(&dir, &treat, layer);
            let over = |t: f64| tops.iter().filter(|&&g| g > t).count();
            println!(
                "{label}, {}: {} loops; largest turn-up median {:.1} p95 {:.1} max {:.1}; over +6 dB {}, +10 dB {}, +12 dB {}; swing over a lap median {:.1} p95 {:.1} max {:.1}",
                if per_channel { "per channel" } else { "joint" },
                tops.len(),
                quantile(&mut tops.clone(), 0.5),
                quantile(&mut tops.clone(), 0.95),
                tops.iter().copied().fold(f64::MIN, f64::max),
                over(6.0),
                over(10.0),
                over(12.0),
                quantile(&mut swings, 0.5),
                quantile(&mut swings, 0.95),
                swings.iter().copied().fold(f64::MIN, f64::max),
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

/// A tail is boosted until the loudest state's tail peaks at this (about -12 dBFS): one gain per
/// material, the same for all its states, so the states compare at equal level.
const TAIL_PEAK: f32 = 0.25;

/// Whose whole note is written (the folder's size allows the tails of all): the states `0` and
/// `B` of the materials named here.
const FULL_NOTES: ([&str; 2], [&str; 1]) = (["0", "B"], ["C5-v80"]);

/// Renders the set in `SLIMPHONIC_PIANO_SET` in every state to the listening folder: per
/// material its tail (`<set>-<note>__<letter>-<name>__tail.wav`, from 8 s on, from 14 s for the
/// phrase, whose last note starts at 13 s) boosted to `TAIL_PEAK`, and for `FULL_NOTES` the
/// whole note (`...__<letter>-<name>.wav`) at one gain common to the states.
#[test]
#[ignore]
fn wobble_listen() {
    let Some(dir) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to render");
        return;
    };
    let out = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(".cache/slimphonic/live/piano-listen/wobble2");
    std::fs::create_dir_all(&out).expect("create the listening folder");
    let prefix = std::path::Path::new(&dir)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("set")
        .to_string();
    let sets: Vec<Arc<SoundSet>> = STATES.iter().map(|s| load(&dir, s)).collect();
    let single = |key: u8, velocity: f64| Script {
        on: vec![(0.0, key, velocity)],
        off: vec![(19.5, key)],
        pedal: None,
        secs: 20.0,
    };
    let soft = f64::from(sets[0].layers[0].velocity_centre);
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
    let scripts: Vec<(&str, Script)> = if prefix == "upright" {
        vec![
            ("C5-v80", single(72, 80.0)),
            ("C5-soft", single(72, soft)),
            ("phrase", phrase),
        ]
    } else {
        vec![
            ("C4-v80", single(60, 80.0)),
            ("C5-v80", single(72, 80.0)),
            ("C6-v80", single(84, 80.0)),
            ("A3-v80", single(57, 80.0)),
            ("C2-soft", single(36, soft)),
            ("C4-soft", single(60, soft)),
            ("C5-soft", single(72, soft)),
            ("phrase", phrase),
        ]
    };
    for (name, script) in &scripts {
        let renders: Vec<(Vec<f32>, Vec<f32>)> = STATES
            .iter()
            .zip(&sets)
            .map(|(state, set)| play(set, script, true, state.cap_unison, (0.5, 0.3)))
            .collect();
        let peak = |x: &[f32], y: &[f32]| x.iter().chain(y).fold(0.0f32, |m, s| m.max(s.abs()));
        let gain = (0.89
            / renders
                .iter()
                .map(|x| peak(&x.0, &x.1))
                .fold(0.0f32, f32::max))
        .min(1.0);
        let from = (if *name == "phrase" { 14 } else { 8 }) * RATE as usize;
        let tail_peak = renders
            .iter()
            .map(|x| peak(&x.0[from..], &x.1[from..]))
            .fold(0.0f32, f32::max);
        let boost = TAIL_PEAK / tail_peak;
        println!(
            "{prefix} {name}: gain {gain:.3}, tail from {} s boosted {:+.1} dB",
            from / RATE as usize,
            20.0 * boost.log10()
        );
        for (state, x) in STATES.iter().zip(&renders) {
            let base = format!("{prefix}-{name}__{}-{}", state.letter, state.name);
            if FULL_NOTES.0.contains(&state.letter) && FULL_NOTES.1.contains(name) {
                write(&out, &format!("{base}.wav"), &x.0, &x.1, gain);
            }
            write(
                &out,
                &format!("{base}__tail.wav"),
                &x.0[from..],
                &x.1[from..],
                boost,
            );
        }
    }
}
