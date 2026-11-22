//! `#[ignore]`d: the S1 spike's scoring of candidate grand sets against the full
//! Accurate-Salamander source (16 layers at every root). Not part of CI.
//!
//! `SLIMPHONIC_PIANO_SET=<set>[:<set>...]` names the candidates (the folder's name labels the
//! row), `SLIMPHONIC_PIANO_SOURCE` the source folder (default `~/Samples/AccurateSalamander`),
//! `SLIMPHONIC_PIANO_REFERENCE` the lossless set the codec test compares with.
//! `cargo test --release s1_ -- --ignored --nocapture --test-threads=1`

use crate::ageing_fit_tests::{held, source_note};
use crate::decay_listen_tests::{baseline, render_phrase, rms_db, Ev};
use crate::test_support::render;
use crate::{touch, Caps, Engine, SoundSet};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

const RATE: f64 = 48_000.0;
/// The upstream velocity ranges' upper edges (SFZ), one per source layer v01..v16.
const SOURCE_HI: [f64; 16] = [
    26.0, 32.0, 37.0, 42.0, 47.0, 52.0, 58.0, 64.0, 71.0, 79.0, 87.0, 95.0, 103.0, 111.0, 119.0,
    127.0,
];
/// The middle of each range, rounded up: where the builder puts a kept layer's centre.
pub(crate) const SOURCE_CENTRES: [f64; 16] = [
    14.0, 30.0, 35.0, 40.0, 45.0, 50.0, 56.0, 62.0, 68.0, 76.0, 84.0, 92.0, 100.0, 108.0, 116.0,
    124.0,
];

pub(crate) fn note_name(key: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!(
        "{}{}",
        NAMES[usize::from(key % 12)],
        i32::from(key / 12) - 1
    )
}

/// The source layer (file number, 1-based) whose velocity range holds `velocity`.
fn file_layer_of(velocity: f64) -> u32 {
    SOURCE_HI
        .iter()
        .position(|&hi| velocity <= hi)
        .unwrap_or(15) as u32
        + 1
}

/// The candidates named by `SLIMPHONIC_PIANO_SET` (colon separated), labelled by folder name.
pub(crate) fn candidates() -> Vec<(String, Arc<SoundSet>)> {
    let Some(list) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to score");
        return Vec::new();
    };
    std::env::split_paths(&list)
        .map(|dir| {
            let label = dir.file_name().unwrap().to_string_lossy().into_owned();
            let set = SoundSet::load(&dir).unwrap_or_else(|e| panic!("{label} loads: {e}"));
            (label, Arc::new(set))
        })
        .collect()
}

/// A source note: mono mix and declared rate.
type SourceNote = Arc<(Vec<f32>, f64)>;

type SourceCache = Mutex<HashMap<(u8, u32), Option<SourceNote>>>;

/// A source note decoded once per process (mono mix, declared rate).
fn cached_source(key: u8, layer: u32) -> Option<SourceNote> {
    static CACHE: OnceLock<SourceCache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().unwrap().get(&(key, layer)) {
        return hit.clone();
    }
    let note = source_note(key, &note_name(key), layer).map(Arc::new);
    cache.lock().unwrap().insert((key, layer), note.clone());
    note
}

/// The first sample reaching 5 % of the first second's peak.
fn onset(x: &[f32], rate: f64) -> usize {
    let head = &x[..x.len().min(rate as usize)];
    let peak = head.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    head.iter()
        .position(|v| v.abs() >= 0.05 * peak)
        .unwrap_or(0)
}

/// Third-octave centres from 62.5 Hz to 16 kHz (1 kHz x 2^(n/3), n = -12..=14).
fn band_centres() -> Vec<f64> {
    (-12..=14)
        .map(|n| 1000.0 * 2f64.powf(f64::from(n) / 3.0))
        .collect()
}

/// One analysis window: power per third-octave band and the spectral centroid.
pub(crate) struct Seg {
    pub bands: Vec<f64>,
    pub centroid: f64,
}

/// A Hann window of `len_secs` from `from_secs` (zero-padded to a power of two).
pub(crate) fn analyse(x: &[f32], rate: f64, from_secs: f64, len_secs: f64) -> Seg {
    let (start, n) = ((from_secs * rate) as usize, (len_secs * rate) as usize);
    let size = fft::next_pow2(n);
    let mut re = vec![0.0f32; size];
    let mut im = vec![0.0f32; size];
    for (i, slot) in re.iter_mut().take(n).enumerate() {
        let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos();
        *slot = x.get(start + i).copied().unwrap_or(0.0) * w;
    }
    fft::fft_in_place(&mut re, &mut im);
    let power: Vec<f64> = (0..=size / 2)
        .map(|i| f64::from(re[i]).powi(2) + f64::from(im[i]).powi(2))
        .collect();
    let bin_hz = rate / size as f64;
    let edge = 2f64.powf(1.0 / 6.0);
    let bands = band_centres()
        .iter()
        .map(|&fc| {
            let (lo, hi) = (
                (fc / edge / bin_hz).ceil() as usize,
                (fc * edge / bin_hz) as usize,
            );
            power[lo.min(power.len() - 1)..(hi + 1).min(power.len())]
                .iter()
                .sum()
        })
        .collect();
    let usable = (0.45 * rate / bin_hz) as usize;
    let (mut sum, mut weighted) = (0.0, 0.0);
    for (bin, &p) in power.iter().enumerate().take(usable) {
        sum += p;
        weighted += p * bin as f64 * bin_hz;
    }
    Seg {
        bands,
        centroid: weighted / sum.max(1e-30),
    }
}

/// Level-normalised distance of two band spectra: RMS over the bands of the dB difference
/// of each band's share of its own total (floored 90 dB down).
pub(crate) fn distance_db(a: &Seg, b: &Seg) -> f64 {
    let share = |s: &Seg| -> Vec<f64> {
        let total: f64 = s.bands.iter().sum::<f64>().max(1e-30);
        s.bands
            .iter()
            .map(|p| 10.0 * (p / total).max(1e-9).log10())
            .collect()
    };
    let (sa, sb) = (share(a), share(b));
    (sa.iter()
        .zip(&sb)
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        / sa.len() as f64)
        .sqrt()
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

fn worst(v: &[f64]) -> f64 {
    v.iter().fold(0.0f64, |m, x| m.max(x.abs()))
}

const TIMBRE_KEYS: [u8; 6] = [24, 36, 48, 60, 72, 84];

#[test]
#[ignore]
fn s1_timbre_across_velocity() {
    for (label, set) in candidates() {
        let (mut d_early, mut d_late, mut c_early, mut c_late) = (vec![], vec![], vec![], vec![]);
        let mut per_layer = vec![Vec::new(); 16];
        for &key in &TIMBRE_KEYS {
            for layer in 1..=16u32 {
                let Some(src) = cached_source(key, layer) else {
                    continue;
                };
                let (sx, srate) = (&src.0, src.1);
                let ours = held(&set, key, SOURCE_CENTRES[layer as usize - 1], 1.6);
                let (oo, os) = (
                    onset(&ours, RATE) as f64 / RATE,
                    onset(sx, srate) as f64 / srate,
                );
                if os + 1.5 > sx.len() as f64 / srate {
                    continue;
                }
                let e = (analyse(&ours, RATE, oo, 0.2), analyse(sx, srate, os, 0.2));
                let l = (
                    analyse(&ours, RATE, oo + 0.5, 1.0),
                    analyse(sx, srate, os + 0.5, 1.0),
                );
                let (de, dl) = (distance_db(&e.0, &e.1), distance_db(&l.0, &l.1));
                d_early.push(de);
                d_late.push(dl);
                per_layer[layer as usize - 1].push(de);
                c_early.push((e.0.centroid / e.1.centroid - 1.0) * 100.0);
                c_late.push((l.0.centroid / l.1.centroid - 1.0) * 100.0);
            }
        }
        let abs = |v: &[f64]| v.iter().map(|x| x.abs()).collect::<Vec<_>>();
        println!(
            "S1 timbre | {label} | {} comparisons | spectrum dB early mean {:.2} worst {:.2}, \
             0.5-1.5 s mean {:.2} worst {:.2} | centroid % early mean|.| {:.1} worst {:.1}, \
             0.5-1.5 s mean|.| {:.1} worst {:.1} | score (mean of both dB) {:.3}",
            d_early.len(),
            mean(&d_early),
            worst(&d_early),
            mean(&d_late),
            worst(&d_late),
            mean(&abs(&c_early)),
            worst(&c_early),
            mean(&abs(&c_late)),
            worst(&c_late),
            0.5 * (mean(&d_early) + mean(&d_late))
        );
        println!(
            "S1 timbre per source layer v01..v16 | {label} | early dB mean over keys {:?}",
            per_layer
                .iter()
                .map(|v| (mean(v) * 100.0).round() / 100.0)
                .collect::<Vec<_>>()
        );
    }
}

const SUSTAIN_KEYS: [u8; 7] = [21, 30, 36, 48, 60, 72, 84];

#[test]
#[ignore]
fn s1_sustain_and_decay() {
    for (label, set) in candidates() {
        let (mut rms, mut max, mut cent, mut excess) = (vec![], vec![], vec![], vec![]);
        for velocity in [56.0, 116.0] {
            for &key in &SUSTAIN_KEYS {
                let Some(b) = baseline(
                    &set,
                    key,
                    &note_name(key),
                    velocity,
                    file_layer_of(velocity),
                    10.0,
                ) else {
                    println!(
                        "S1 sustain | {label} | {} v{velocity}: no source or no loop",
                        note_name(key)
                    );
                    continue;
                };
                let c: Vec<String> = b
                    .centroids
                    .iter()
                    .map(|c| c.map_or("n/a".into(), |(o, s)| format!("{o:.0}/{s:.0}")))
                    .collect();
                for (o, s) in b.centroids.iter().flatten() {
                    cent.push((o / s - 1.0).abs() * 100.0);
                }
                rms.push(b.level_rms);
                max.push(b.level_max);
                excess.push((b.ripple_ours.1 - b.ripple_source.1).max(0.0));
                println!(
                    "S1 sustain | {label} | {} v{velocity} | level max {:.2} rms {:.2} dB ({} windows) | \
                     centroid 0.5/2/5/8 s {} | loop {:.2} s period {:.2} s | ripple ours ({:.2}, {:.2}) src ({:.2}, {:.2})",
                    note_name(key),
                    b.level_max,
                    b.level_rms,
                    b.windows,
                    c.join(" "),
                    b.loop_from,
                    b.period,
                    b.ripple_ours.0,
                    b.ripple_ours.1,
                    b.ripple_source.0,
                    b.ripple_source.1
                );
            }
        }
        println!(
            "S1 sustain summary | {label} | {} cases | level rms mean {:.2} dB, level max mean {:.2} dB, \
             centroid |dev| mean {:.1} % (worst {:.1}), ripple rms excess over the source mean {:.2} dB",
            rms.len(),
            mean(&rms),
            mean(&max),
            mean(&cent),
            worst(&cent),
            mean(&excess)
        );
    }
}

/// Three-note staccato chords in the top two octaves: (time, keys).
const CHORDS: [(f64, [u8; 3]); 6] = [
    (0.0, [84, 90, 96]),
    (0.5, [87, 93, 99]),
    (1.0, [90, 96, 102]),
    (1.5, [93, 99, 105]),
    (2.0, [96, 102, 108]),
    (2.5, [84, 93, 102]),
];

pub(crate) fn treble_chord_events() -> Vec<(f64, Ev)> {
    let mut events = Vec::new();
    for (t, keys) in CHORDS {
        for key in keys {
            events.push((t, Ev::On(key, 110.0)));
            events.push((t + 0.15, Ev::Off(key)));
        }
    }
    events
}

/// RMS in dB of the first `frames` of both channels of a decoded file.
fn file_energy_db(audio: &crate::set::Audio, frames: usize) -> f64 {
    let n = (frames * audio.channels).min(audio.samples.len());
    let s: f64 = audio.samples[..n]
        .iter()
        .map(|&v| (f64::from(v) / 32768.0).powi(2))
        .sum();
    10.0 * (s / n.max(1) as f64).max(1e-10).log10()
}

#[test]
#[ignore]
fn s1_codec_treble_chords() {
    let Some(reference) = std::env::var_os("SLIMPHONIC_PIANO_REFERENCE") else {
        println!("SLIMPHONIC_PIANO_REFERENCE is not set: nothing to compare with");
        return;
    };
    let reference = Arc::new(SoundSet::load(reference.as_ref()).expect("the reference loads"));
    let events = treble_chord_events();
    let ref_mix = render_phrase(&reference, 3.0, &events);
    for (label, set) in candidates() {
        // The file's pre-roll (2 ms) holds the codec's pre-echo; the engine never plays it.
        let mut pre = vec![];
        for (r, root) in set.roots.iter().enumerate().filter(|(_, r)| r.midi >= 84) {
            for (s, sample) in root.samples.iter().enumerate() {
                let theirs = &reference.roots[r].samples[s].audio;
                pre.push(
                    file_energy_db(&sample.audio, set.pre_roll_frames as usize)
                        - file_energy_db(theirs, set.pre_roll_frames as usize),
                );
            }
        }
        let mix = render_phrase(&set, 3.0, &events);
        let (mut dist, mut smear, mut pre_play) = (vec![], vec![], vec![]);
        for (t, keys) in CHORDS {
            let chord = (analyse(&mix, RATE, t, 0.4), analyse(&ref_mix, RATE, t, 0.4));
            dist.push(distance_db(&chord.0, &chord.1));
            // Error energy over the first 20 ms after the strike against the reference's.
            let (from, len) = ((t * RATE) as usize, (0.02 * RATE) as usize);
            let err: f64 = (from..from + len)
                .map(|i| f64::from(mix[i] - ref_mix[i]).powi(2))
                .sum();
            let sig: f64 = (from..from + len)
                .map(|i| f64::from(ref_mix[i]).powi(2))
                .sum();
            smear.push(10.0 * (err / sig.max(1e-20)).max(1e-12).log10());
            // The 5 ms before the strike in what is played: only the previous chord's tail.
            let before = (0.005 * RATE) as usize;
            pre_play.push(
                rms_db(&mix, from.saturating_sub(before), before)
                    - rms_db(&ref_mix, from.saturating_sub(before), before),
            );
            let _ = keys;
        }
        println!(
            "S1 codec | {label} vs reference | spectrum dB per chord {:?} mean {:.2} worst {:.2} | \
             attack error (first 20 ms, dB re the reference's signal) mean {:.1} worst {:.1} | \
             file pre-roll energy re the reference over {} files: mean {:+.1} dB worst {:+.1} dB | \
             5 ms before a strike as played, re the reference: {:?}",
            dist.iter().map(|d| (d * 100.0).round() / 100.0).collect::<Vec<_>>(),
            mean(&dist),
            worst(&dist),
            mean(&smear),
            smear.iter().fold(f64::MIN, |m, x| m.max(*x)),
            pre.len(),
            mean(&pre),
            pre.iter().fold(f64::MIN, |m, x| m.max(*x)),
            pre_play.iter().map(|d| (d * 10.0).round() / 10.0).collect::<Vec<_>>()
        );
    }
}

const BLENDS: [(&str, f64); 3] = [("0", 0.0), ("0.3", 0.3), ("inf", f64::INFINITY)];

/// One note per velocity 1..=127: (early level, sustained level, early centroid, sustained
/// centroid) with the windows 0-0.2 s and 1.0-1.5 s.
fn velocity_series(set: &Arc<SoundSet>, key: u8, blend: f64) -> [Vec<f64>; 4] {
    let mut engine = Engine::new(set.clone(), Caps::default(), RATE);
    engine.set_blend_secs(blend);
    let mut out: [Vec<f64>; 4] = Default::default();
    for v in 1..=127 {
        engine.reset();
        engine.note_on(key, f64::from(v), 0);
        let (l, r) = render(&mut engine, 76_800);
        let mix: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
        out[0].push(rms_db(&mix, 0, 9600));
        out[1].push(rms_db(&mix, 48_000, 24_000));
        out[2].push(analyse(&mix, RATE, 0.0, 0.2).centroid);
        out[3].push(analyse(&mix, RATE, 1.0, 0.5).centroid);
    }
    out
}

/// The largest adjacent step (absolute dB, or relative in %) and the velocity it follows.
fn largest(v: &[f64], relative: bool) -> (f64, usize) {
    v.windows(2)
        .enumerate()
        .map(|(i, w)| {
            (
                if relative {
                    (w[1] / w[0] - 1.0) * 100.0
                } else {
                    w[1] - w[0]
                },
                i + 1,
            )
        })
        .max_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
        .unwrap()
}

const COMB_PARTIALS: usize = 20;
const C4_HZ: f64 = 261.626;

/// Mean-mix of a note held 1.5 s at `velocity` with `blend` seconds of blend.
fn note_mix(set: &Arc<SoundSet>, key: u8, velocity: f64, blend: f64) -> Vec<f32> {
    let mut engine = Engine::new(set.clone(), Caps::default(), RATE);
    engine.set_blend_secs(blend);
    engine.note_on(key, velocity, 0);
    let (l, r) = render(&mut engine, 72_000);
    l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect()
}

/// Power in a band around each of the first 20 partials of C4 over 0.75-1.25 s, the Touch
/// law's gain at `velocity` divided out.
fn partial_powers(mix: &[f32], velocity: f64) -> Vec<f64> {
    let (start, n) = (36_000, 24_000);
    let size = fft::next_pow2(n);
    let mut re = vec![0.0f32; size];
    let mut im = vec![0.0f32; size];
    for i in 0..n {
        let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos();
        re[i] = mix[start + i] * w;
    }
    fft::fft_in_place(&mut re, &mut im);
    let bin_hz = RATE / size as f64;
    let law = f64::from(touch::level(velocity, 0.5));
    (1..=COMB_PARTIALS)
        .map(|k| {
            let f = C4_HZ * k as f64;
            let (lo, hi) = ((f * 0.985 / bin_hz) as usize, (f * 1.015 / bin_hz) as usize);
            let p: f64 = (lo..=hi)
                .map(|b| f64::from(re[b]).powi(2) + f64::from(im[b]).powi(2))
                .sum();
            p / (law * law)
        })
        .collect()
}

#[test]
#[ignore]
fn s1_blend_time() {
    for (label, set) in candidates() {
        for (name, key) in [("C2", 36u8), ("C4", 60), ("C6", 84)] {
            for (blend_name, blend) in BLENDS {
                let [le, ls, ce, cs] = velocity_series(&set, key, blend);
                let up = |c: &[f64]| c.windows(2).filter(|w| w[1] >= w[0]).count();
                let (lse, lsv) = largest(&le, false);
                let (lss, lssv) = largest(&ls, false);
                let (cse, csev) = largest(&ce, true);
                let (css, cssv) = largest(&cs, true);
                println!(
                    "S1 blend | {label} | {name} blend {blend_name} | first 200 ms: level step {lse:+.3} dB at v{lsv}, \
                     centroid step {cse:+.2} % at v{csev}, centroid rises {} of 126 | 1.0-1.5 s: level step {lss:+.3} dB at v{lssv}, \
                     centroid step {css:+.2} % at v{cssv}, rises {} of 126",
                    up(&ce),
                    up(&cs)
                );
            }
        }
        // The comb on the real layers: C4 at 40 % of each gap, 1 s into the note, against the
        // nearer (lower) layer played alone, and against blend 0 (the same tilt, no pair).
        let centres: Vec<f64> = set
            .layers
            .iter()
            .map(|l| f64::from(l.velocity_centre))
            .collect();
        for (blend_name, blend) in BLENDS {
            let (mut vs_alone, mut vs_zero, mut rms_alone) = (vec![], vec![], vec![]);
            for gap in 0..centres.len() - 1 {
                let v = centres[gap] + 0.4 * (centres[gap + 1] - centres[gap]);
                let alone = partial_powers(&note_mix(&set, 60, centres[gap], 0.0), centres[gap]);
                let zero = partial_powers(&note_mix(&set, 60, v, 0.0), v);
                let this = partial_powers(&note_mix(&set, 60, v, blend), v);
                let dev = |a: &[f64], b: &[f64]| -> Vec<f64> {
                    a.iter()
                        .zip(b)
                        .map(|(x, y)| 10.0 * (x / y).log10())
                        .collect()
                };
                let d_alone = dev(&this, &alone);
                rms_alone.push(
                    (d_alone.iter().map(|d| d * d).sum::<f64>() / d_alone.len() as f64).sqrt(),
                );
                vs_alone.push(worst(&d_alone));
                vs_zero.push(worst(&dev(&this, &zero)));
            }
            println!(
                "S1 comb | {label} | C4 blend {blend_name} | per gap, worst partial of 20 off the nearer layer alone {:?} dB (worst {:.2}, rms mean {:.2}); \
                 off blend 0 at the same velocity {:?} dB (worst {:.2})",
                vs_alone.iter().map(|d| (d * 100.0).round() / 100.0).collect::<Vec<_>>(),
                worst(&vs_alone),
                mean(&rms_alone),
                vs_zero.iter().map(|d| (d * 100.0).round() / 100.0).collect::<Vec<_>>(),
                worst(&vs_zero)
            );
        }
    }
}

#[test]
#[ignore]
fn s1_repeats() {
    for (label, set) in candidates() {
        // Sixteen v80 notes on C4: each from a reset engine, then one after the other with
        // the previous note released.
        let mut fresh: Vec<Vec<f32>> = Vec::new();
        let mut engine = Engine::new(set.clone(), Caps::default(), RATE);
        for _ in 0..16 {
            engine.reset();
            engine.note_on(60, 80.0, 0);
            fresh.push(render(&mut engine, 48_000).0);
        }
        let identical = fresh.iter().all(|n| *n == fresh[0]);
        let mut engine = Engine::new(set.clone(), Caps::default(), RATE);
        let mut chained: Vec<Vec<f32>> = Vec::new();
        for _ in 0..16 {
            engine.note_on(60, 80.0, 0);
            chained.push(render(&mut engine, 48_000).0);
            engine.note_off(60, 0.0, 0);
            render(&mut engine, 96_000);
        }
        let peak = chained[0].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let worst_diff = chained
            .iter()
            .map(|n| {
                n.iter()
                    .zip(&chained[0])
                    .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()))
            })
            .fold(0.0f32, f32::max);
        println!(
            "S1 repeats | {label} | sixteen v80 C4 notes, first second: from a reset engine bit-identical {identical}; \
             one after another (released, 2 s apart) largest difference to the first {:.1} dB re its peak (0 = identical)",
            20.0 * (f64::from(worst_diff) / f64::from(peak)).max(1e-12).log10()
        );
    }
}

#[test]
#[ignore]
fn s1_load_cost() {
    let Some(list) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        return;
    };
    for dir in std::env::split_paths(&list) {
        let label: PathBuf = dir.file_name().unwrap().into();
        let mut line = format!("S1 load | {} |", label.display());
        let mut held_bytes = 0;
        for threads in [1usize, 4] {
            let mut times: Vec<f64> = (0..5)
                .map(|_| {
                    let t = std::time::Instant::now();
                    let set = SoundSet::load_with_threads(&dir, threads).expect("loads");
                    held_bytes = set.bytes;
                    t.elapsed().as_secs_f64()
                })
                .collect();
            times.sort_by(f64::total_cmp);
            line += &format!(
                " {threads} thread(s): best {:.2} s, median {:.2} s |",
                times[0], times[2]
            );
        }
        println!("{line} held {:.1} MB", held_bytes as f64 / 1e6);
    }
}

/// What the full source does at its own layer changes: the step in level and centroid between
/// the last velocity of one layer's range and the first of the next, in the windows of
/// `s1_blend_time` (the SFZ's own law `1 - t + t v^2`, `t` = 0.985, applied to the files).
#[test]
#[ignore]
fn s1_source_layer_steps() {
    let law = |v: f64| 0.015 + 0.985 * (v / 127.0).powi(2);
    for (name, key) in [("C2", 36u8), ("C4", 60), ("C6", 84)] {
        let (mut early, mut late, mut c_early, mut c_late) = (vec![], vec![], vec![], vec![]);
        for layer in 1..16u32 {
            let (Some(a), Some(b)) = (cached_source(key, layer), cached_source(key, layer + 1))
            else {
                continue;
            };
            let v = SOURCE_HI[layer as usize - 1];
            let g = 20.0 * (law(v + 1.0) / law(v)).log10();
            let at = |n: &SourceNote, from: f64, len: f64| {
                let o = onset(&n.0, n.1) as f64 / n.1;
                (
                    rms_db(&n.0, ((o + from) * n.1) as usize, (len * n.1) as usize),
                    analyse(&n.0, n.1, o + from, len).centroid,
                )
            };
            let (ae, be) = (at(&a, 0.0, 0.2), at(&b, 0.0, 0.2));
            let (al, bl) = (at(&a, 1.0, 0.5), at(&b, 1.0, 0.5));
            early.push(be.0 - ae.0 + g);
            late.push(bl.0 - al.0 + g);
            c_early.push((be.1 / ae.1 - 1.0) * 100.0);
            c_late.push((bl.1 / al.1 - 1.0) * 100.0);
        }
        let r = |v: &[f64]| {
            v.iter()
                .map(|x| (x * 10.0).round() / 10.0)
                .collect::<Vec<_>>()
        };
        println!(
            "S1 source steps | {name} at the 15 layer changes | first 200 ms level dB {:?}, centroid % {:?} | 1.0-1.5 s level dB {:?}, centroid % {:?}",
            r(&early), r(&c_early), r(&late), r(&c_late)
        );
    }
}

/// T4: for every source layer at six roots, the tail against the attack: level at 1.0-1.5 s and
/// 3-4 s relative to the first 200 ms (dB), the centroid at 1.0-1.5 s (Hz), and the level of
/// the file's last 0.5 s relative to the attack (the noise floor the author's equalisation
/// raised). One row per root, one cell per layer: `tail1/tail3/floor/centroid`.
#[test]
#[ignore]
fn t4_source_tail_table() {
    for (name, key) in [
        ("C1", 24u8),
        ("C2", 36),
        ("C3", 48),
        ("C4", 60),
        ("C5", 72),
        ("C6", 84),
    ] {
        println!("T4 tail {name} | layer: tail1.0-1.5 / tail3-4 / last0.5s (dB re attack), centroid1.0-1.5 Hz, seconds");
        for layer in 1..=16u32 {
            let Some(n) = cached_source(key, layer) else {
                continue;
            };
            let o = onset(&n.0, n.1) as f64 / n.1;
            let rate = n.1;
            let at = |from: f64, len: f64| {
                rms_db(&n.0, ((o + from) * rate) as usize, (len * rate) as usize)
            };
            let secs = n.0.len() as f64 / rate;
            let attack = at(0.0, 0.2);
            let last = rms_db(
                &n.0,
                n.0.len().saturating_sub((0.5 * rate) as usize),
                (0.5 * rate) as usize,
            );
            let cell = |from: f64, len: f64| {
                if o + from + len <= secs {
                    format!("{:6.1}", at(from, len) - attack)
                } else {
                    "     -".into()
                }
            };
            println!(
                "T4 tail {name} v{layer:02} | {} {} {:6.1} | {:6.0} | {secs:.1}",
                cell(1.0, 0.5),
                cell(3.0, 1.0),
                last - attack,
                analyse(&n.0, rate, o + 1.0, 0.5).centroid
            );
        }
    }
}
