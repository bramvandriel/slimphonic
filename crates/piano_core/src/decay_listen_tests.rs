//! `#[ignore]`d: renders held, released, pedalled and staccato phrases of a real set for the ear
//! and compares the held grand note with the full source note. Not part of CI.
//!
//! `SLIMPHONIC_PIANO_SET=<set> cargo test --release listen_decay -- --ignored --nocapture`
//! writes `~/.cache/slimphonic/live/piano-listen/E3/<set>-<case>.wav` (16-bit mono mix).
//! `SLIMPHONIC_PIANO_SET=<grand> cargo test --release baseline_comparison -- --ignored --nocapture`
//! prints the table against the source (`~/Samples/AccurateSalamander`).

use crate::ageing_fit_tests::{centroid_at, grand, held, source_note};
use crate::{Caps, Engine, SoundSet};
use std::path::PathBuf;
use std::sync::Arc;

const RATE: u32 = 48_000;

#[derive(Clone, Copy)]
pub(crate) enum Ev {
    On(u8, f64),
    Off(u8),
    Pedal(f64),
}

fn out_dir() -> PathBuf {
    let dir = PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(".cache/slimphonic/live/piano-listen/E3");
    std::fs::create_dir_all(&dir).expect("create the listening folder");
    dir
}

/// Plays `events` (seconds, event) for `secs`: the mono mix.
pub(crate) fn render_phrase(set: &Arc<SoundSet>, secs: f64, events: &[(f64, Ev)]) -> Vec<f32> {
    render_phrase_blend(set, secs, events, crate::engine::DEFAULT_BLEND_SECS)
}

/// [`render_phrase`] with the engine's `blend_secs` set.
pub(crate) fn render_phrase_blend(
    set: &Arc<SoundSet>,
    secs: f64,
    events: &[(f64, Ev)],
    blend_secs: f64,
) -> Vec<f32> {
    let mut e = Engine::new(set.clone(), Caps::default(), f64::from(RATE));
    e.set_blend_secs(blend_secs);
    let frames = (secs * f64::from(RATE)) as usize;
    let mut out = Vec::with_capacity(frames);
    let mut at = 0;
    while at < frames {
        let block = 512.min(frames - at);
        for &(t, ev) in events {
            let f = (t * f64::from(RATE)) as usize;
            if (at..at + block).contains(&f) {
                match ev {
                    Ev::On(k, v) => e.note_on(k, v, f - at),
                    Ev::Off(k) => e.note_off(k, 0.0, f - at),
                    Ev::Pedal(p) => e.set_pedal(p, f - at),
                }
            }
        }
        let (mut l, mut r) = (vec![0.0; block], vec![0.0; block]);
        e.render(&mut l, &mut r);
        out.extend(l.iter().zip(&r).map(|(l, r)| 0.5 * (l + r)));
        at += block;
    }
    out
}

/// Writes a mono mix as 16-bit.
pub(crate) fn write_mono16(path: &std::path::Path, mix: &[f32]) {
    let pcm: Vec<i32> = mix
        .iter()
        .map(|&s| (s * 32767.0).clamp(-32767.0, 32767.0) as i32)
        .collect();
    wav_writer::write_wav_pcm(path, 1, RATE, 16, &pcm, &Default::default()).expect("write a WAV");
}

fn write(set: &Arc<SoundSet>, case: &str, secs: f64, events: &[(f64, Ev)]) {
    let path = out_dir().join(format!("{}-{case}.wav", set.name));
    write_mono16(&path, &render_phrase(set, secs, events));
}

/// A named phrase: its case, its length in seconds and its events.
pub(crate) type Phrase = (&'static str, f64, Vec<(f64, Ev)>);

/// E3's three phrases: a pedalled arpeggio let ring, a half pedal with a re-pedal, staccato chords.
pub(crate) fn phrases() -> Vec<Phrase> {
    let mut arp = vec![(0.0, Ev::Pedal(1.0))];
    for (i, key) in [36u8, 43, 48, 52, 55, 60].into_iter().enumerate() {
        arp.push((0.2 + 0.25 * i as f64, Ev::On(key, 80.0)));
        arp.push((0.35 + 0.25 * i as f64, Ev::Off(key)));
    }
    arp.push((9.5, Ev::Pedal(0.0)));
    let half = vec![
        (0.0, Ev::Pedal(0.5)),
        (0.1, Ev::On(48, 90.0)),
        (0.1, Ev::On(55, 90.0)),
        (0.1, Ev::On(64, 90.0)),
        (0.6, Ev::Off(48)),
        (0.6, Ev::Off(55)),
        (0.6, Ev::Off(64)),
        (3.0, Ev::Pedal(0.0)),
        (3.15, Ev::Pedal(1.0)),
        (5.0, Ev::Pedal(0.0)),
    ];
    let mut stacc = Vec::new();
    for i in 0..8 {
        let t = 0.5 * i as f64;
        for key in [48u8, 52, 55, 60] {
            stacc.push((t, Ev::On(key + (i % 3) as u8, 85.0)));
            stacc.push((t + 0.12, Ev::Off(key + (i % 3) as u8)));
        }
    }
    vec![
        ("pedalled-arpeggio", 11.0, arp),
        ("half-pedal-and-repedal", 7.0, half),
        ("staccato-chords", 5.0, stacc),
    ]
}

#[test]
#[ignore]
fn listen_decay() {
    let Some(set) = grand() else { return };
    let keys = [(21u8, "A0"), (36, "C2"), (60, "C4"), (84, "C6"), (96, "C7")];
    for (key, name) in keys {
        for v in [100.0, 40.0] {
            write(
                &set,
                &format!("{name}-v{v}-held12s"),
                12.0,
                &[(0.0, Ev::On(key, v))],
            );
            write(
                &set,
                &format!("{name}-v{v}-released1s"),
                4.0,
                &[(0.0, Ev::On(key, v)), (1.0, Ev::Off(key))],
            );
        }
    }
    for (case, secs, events) in phrases() {
        write(&set, case, secs, &events);
    }
    println!("wrote {} files for {}", 5 * 4 + 3, set.name);
}

/// RMS in dB of `x[from..from + len]` (clamped to the data).
pub(crate) fn rms_db(x: &[f32], from: usize, len: usize) -> f64 {
    let end = (from + len).min(x.len());
    let s: f64 = x[from.min(end)..end]
        .iter()
        .map(|&v| f64::from(v).powi(2))
        .sum();
    10.0 * (s / (end - from.min(end)).max(1) as f64).max(1e-20).log10()
}

/// The 50 ms RMS level series (dB) from `from` to `to` seconds.
pub(crate) fn series(x: &[f32], rate: f64, from: f64, to: f64) -> Vec<f64> {
    let w = (0.05 * rate) as usize;
    let mut out = Vec::new();
    let mut t = from;
    while t + 0.05 <= to && ((t + 0.05) * rate) as usize <= x.len() {
        out.push(rms_db(x, (t * rate) as usize, w));
        t += 0.05;
    }
    out
}

/// The 50 ms level's deviation from its own mean over one loop period: (max, rms) in dB. The
/// loop-rate ripple, with the decay's slope taken out.
pub(crate) fn ripple(levels: &[f64], period_secs: f64) -> (f64, f64) {
    let half = ((period_secs / 0.05) as usize / 2).max(1);
    let devs: Vec<f64> = (half..levels.len().saturating_sub(half))
        .map(|i| {
            let mean = levels[i - half..=i + half].iter().sum::<f64>() / (2 * half + 1) as f64;
            levels[i] - mean
        })
        .collect();
    let max = devs.iter().fold(0.0f64, |m, d| m.max(d.abs()));
    let rms = (devs.iter().map(|d| d * d).sum::<f64>() / devs.len().max(1) as f64).sqrt();
    (max, rms)
}

/// One held note against its full source note: the sustain scores.
pub(crate) struct Baseline {
    /// Level in 250 ms windows over `secs`, ours minus the source's after aligning the first
    /// 200 ms: the largest absolute and the RMS, in dB, and the window count.
    pub level_max: f64,
    pub level_rms: f64,
    pub windows: usize,
    /// Centroid ours, source in Hz at 0.5, 2, 5 and 8 s (`None` where the source is shorter).
    pub centroids: Vec<Option<(f64, f64)>>,
    pub loop_from: f64,
    pub period: f64,
    /// The 50 ms level's ripple over one loop period (max, rms dB), ours and the source's.
    pub ripple_ours: (f64, f64),
    pub ripple_source: (f64, f64),
}

/// Our note `key` at `velocity` held `secs` against the source layer `file_layer` of that key.
pub(crate) fn baseline(
    set: &Arc<SoundSet>,
    key: u8,
    name: &str,
    velocity: f64,
    file_layer: u32,
    secs: f64,
) -> Option<Baseline> {
    let (src, srate) = source_note(key, name, file_layer)?;
    let ours = held(set, key, velocity, secs);
    let nearest = (0..set.layers.len())
        .min_by(|&a, &b| {
            let d = |i: usize| (f64::from(set.layers[i].velocity_centre) - velocity).abs();
            d(a).total_cmp(&d(b))
        })
        .unwrap();
    let lp = set.roots.iter().find(|r| r.midi == key)?.samples[nearest].loop_points?;
    let rate = f64::from(RATE);
    // Level in 250 ms windows, aligned on the first 200 ms.
    let (wo, ws) = ((0.25 * rate) as usize, (0.25 * srate) as usize);
    let align = rms_db(&ours, 0, (0.2 * rate) as usize) - rms_db(&src, 0, (0.2 * srate) as usize);
    let count = (secs / 0.25) as usize;
    let diffs: Vec<f64> = (0..count)
        .filter(|k| (k + 1) * ws <= src.len())
        .map(|k| rms_db(&ours, k * wo, wo) - rms_db(&src, k * ws, ws) - align)
        .collect();
    let centroids = [0.5, 2.0, 5.0, 8.0]
        .iter()
        .map(|&t| {
            ((t + 0.35) * srate <= src.len() as f64 && t + 0.35 <= secs)
                .then(|| (centroid_at(&ours, rate, t), centroid_at(&src, srate, t)))
        })
        .collect();
    let from = (lp.start - u64::from(set.pre_roll_frames)) as f64 / rate;
    let period = (lp.end - lp.start) as f64 / rate;
    let to = (src.len() as f64 / srate).min(secs);
    Some(Baseline {
        level_max: diffs.iter().fold(0.0f64, |m, d| m.max(d.abs())),
        level_rms: (diffs.iter().map(|d| d * d).sum::<f64>() / diffs.len().max(1) as f64).sqrt(),
        windows: diffs.len(),
        centroids,
        loop_from: from,
        period,
        ripple_ours: ripple(&series(&ours, rate, from, to), period),
        ripple_source: ripple(&series(&src, srate, from, to), period),
    })
}

#[test]
#[ignore]
fn baseline_comparison() {
    let Some(set) = grand() else { return };
    println!("key  | level 250 ms/10 s max, rms dB | centroid ours/source at 0.5, 2, 5, 8 s | loop from, period | ripple 50 ms (max, rms) ours / source");
    for (key, name) in [(21u8, "A0"), (36, "C2"), (60, "C4"), (84, "C6")] {
        let Some(b) = baseline(&set, key, name, 100.0, 12, 10.0) else {
            continue;
        };
        let c: Vec<String> = b
            .centroids
            .iter()
            .map(|c| c.map_or("n/a".to_string(), |(o, s)| format!("{o:.0}/{s:.0}")))
            .collect();
        println!(
            "{name} | {:.2}, {:.2} ({} windows) | {} | {:.2} s, {:.2} s | ({:.2}, {:.2}) / ({:.2}, {:.2})",
            b.level_max,
            b.level_rms,
            b.windows,
            c.join("  "),
            b.loop_from,
            b.period,
            b.ripple_ours.0,
            b.ripple_ours.1,
            b.ripple_source.0,
            b.ripple_source.1
        );
    }
}
