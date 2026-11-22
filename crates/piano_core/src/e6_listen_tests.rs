//! `#[ignore]`d: the E6 listening files (16-bit stereo, in `~/.cache/slimphonic/live/piano-listen/E6/`),
//! the real grand's mono check of the plan, and the unison's CPU. Not part of CI.
//!
//! `SLIMPHONIC_PIANO_SET=<grand>[:<electric>] cargo test --release listen_e6 -- --ignored --nocapture`
//! `SLIMPHONIC_PIANO_SET=<grand> cargo test --release mono_check_real_grand -- --ignored --nocapture`

use crate::decay_listen_tests::{phrases, Ev};
use crate::s1_listen_tests::held_chord;
use crate::s1_score_tests::{candidates, treble_chord_events};
use crate::variation::Variation;
use crate::{Caps, Engine, SoundSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const RATE: u32 = 48_000;
const BLOCK: usize = 256;

type Phrase = Vec<(f64, Ev)>;

#[derive(Clone, Copy)]
pub(crate) struct Setup {
    pub(crate) width: f64,
    pub(crate) unison: bool,
    pub(crate) resonance: f64,
    pub(crate) mechanics: f64,
}

/// The plugin's defaults: Width 1, Resonance 0.5, unison on.
pub(crate) const DEFAULT: Setup = Setup {
    width: 1.0,
    unison: true,
    resonance: 0.5,
    mechanics: 0.0,
};

fn out_dir() -> PathBuf {
    let dir = PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(".cache/slimphonic/live/piano-listen/E6");
    std::fs::create_dir_all(&dir).expect("create the listening folder");
    dir
}

/// Plays `events` for `secs` in 256-frame blocks with the events fed in their own block (so the
/// unison cap and the strike counters see them in time order): both channels and the seconds
/// the render took.
pub(crate) fn play(
    set: &Arc<SoundSet>,
    setup: Setup,
    secs: f64,
    events: &Phrase,
) -> (Vec<f32>, Vec<f32>, f64) {
    let caps = Caps {
        unison: setup.unison,
        ..Caps::default()
    };
    let mut e = Engine::new(set.clone(), caps, f64::from(RATE));
    e.set_resonance(setup.resonance);
    e.set_width(setup.width);
    e.set_mechanics(setup.mechanics);
    let mut sorted = events.clone();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let frames = (secs * f64::from(RATE)) as usize / BLOCK * BLOCK;
    let (mut left, mut right) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
    let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
    let (mut spent, mut next) = (0.0, 0);
    for start in (0..frames).step_by(BLOCK) {
        while let Some(&(t, ev)) = sorted
            .get(next)
            .filter(|(t, _)| ((*t * f64::from(RATE)) as usize) < start + BLOCK)
        {
            let f = (t * f64::from(RATE)) as usize - start.min((t * f64::from(RATE)) as usize);
            match ev {
                Ev::On(k, v) => e.note_on(k, v, f),
                Ev::Off(k) => e.note_off(k, 0.0, f),
                Ev::Pedal(p) => e.set_pedal(p, f),
            }
            next += 1;
        }
        let begin = Instant::now();
        e.render(&mut l, &mut r);
        spent += begin.elapsed().as_secs_f64();
        left.extend_from_slice(&l);
        right.extend_from_slice(&r);
    }
    (left, right, spent)
}

fn write(name: &str, left: &[f32], right: &[f32], mono: bool) {
    write_in(&out_dir(), name, left, right, mono);
}

/// A 16-bit 48 kHz WAV of the two channels (or their mono sum) in `dir`.
pub(crate) fn write_in(dir: &std::path::Path, name: &str, left: &[f32], right: &[f32], mono: bool) {
    let pcm = |s: f32| (s * 32767.0).clamp(-32767.0, 32767.0) as i32;
    let (channels, samples): (u16, Vec<i32>) = if mono {
        (
            1,
            left.iter()
                .zip(right)
                .map(|(l, r)| pcm(0.5 * (l + r)))
                .collect(),
        )
    } else {
        (
            2,
            left.iter()
                .zip(right)
                .flat_map(|(&l, &r)| [pcm(l), pcm(r)])
                .collect(),
        )
    };
    wav_writer::write_wav_pcm(
        &dir.join(name),
        channels,
        RATE,
        16,
        &samples,
        &Default::default(),
    )
    .expect("write a WAV");
}

pub(crate) fn rms_db(x: &[f32]) -> f64 {
    10.0 * (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len().max(1) as f64)
        .max(1e-30)
        .log10()
}

fn correlation(a: &[f32], b: &[f32]) -> f64 {
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    ab / (aa * bb).sqrt().max(1e-30)
}

fn repeats() -> Phrase {
    (0..16)
        .flat_map(|i| {
            let t = 0.6 * f64::from(i);
            [(t, Ev::On(60, 80.0)), (t + 0.5, Ev::Off(60))]
        })
        .collect()
}

fn pedalled_arpeggio() -> (f64, Phrase) {
    let (_, secs, events) = phrases()
        .into_iter()
        .find(|(name, _, _)| *name == "pedalled-arpeggio")
        .expect("S1's pedalled arpeggio");
    (secs, events)
}

fn mono_of(l: &[f32], r: &[f32]) -> Vec<f32> {
    l.iter().zip(r).map(|(l, r)| 0.5 * (l + r)).collect()
}

const README: &str = "\
Slim Piano, E6: the unison, Width and the small difference between strikes.
All files are 16-bit, 48 kHz, with the string resonance at the plugin's default (0.5).

grand-<case>-unison.wav        the grand as it will play: Width 1.0, the unison on.
grand-<case>-nounison.wav      the same notes with the unison off (Width still 1.0, so the
                               stereo width is the same: only the unison voices differ).
grand-<case>-unison-mono.wav / -nounison-mono.wav   the same two as a mono sum (L+R)/2.
grand-treble-chords-unison.wav   S1's staccato treble chords with the unison (listen for a fold-over shimmer).
  Cases: arpeggio (S1's pedalled arpeggio), held-chord (C3 E3 G3 E4 for 6 s),
  staccato (four-note staccato chords), repeats (sixteen identical C4 strikes at velocity 80).
  Listen for: with the unison the notes are broader and a little alive, as if each key had
  more than one string; without it they are cleaner and narrower. In the mono files the
  unison must not make the piano hollow or phasey: no notch, no flutter, the level about the
  same. In 'repeats' no two strikes should sound the same: a hair of pitch, level and onset.

grand-arpeggio-width0.wav / width1.wav / width1.3.wav   the pedalled arpeggio at three Widths.
  Width 0 is mono (the image collapses to the centre), 1.0 the recording as it is plus the
  unison, 1.3 wider still with the full unison.
electric-arpeggio-width0.wav / width1.wav / width1.3.wav   the same phrase on the electric
  piano: each key sits across the field by its position (low left, high right); Width 0 is
  centred, 1.3 spreads it more.
";

#[test]
#[ignore]
fn listen_e6() {
    let sets = candidates();
    let dir = out_dir();
    std::fs::write(dir.join("README.txt"), README).expect("write the README");
    for (label, set) in &sets {
        let electric = set.name.contains("lectric") || set.channels == 1;
        let (arp_secs, arp) = pedalled_arpeggio();
        if !electric {
            let (_, stacc_secs, stacc) = phrases()
                .into_iter()
                .find(|(name, _, _)| *name == "staccato-chords")
                .expect("S1's staccato chords");
            let cases: Vec<(&str, f64, Phrase)> = vec![
                ("arpeggio", arp_secs, arp.clone()),
                ("held-chord", 9.0, held_chord()),
                ("staccato", stacc_secs, stacc),
                ("repeats", 10.5, repeats()),
            ];
            for (name, secs, events) in &cases {
                let mut renders = Vec::new();
                for (tag, unison) in [("unison", true), ("nounison", false)] {
                    let setup = Setup { unison, ..DEFAULT };
                    let (l, r, _) = play(set, setup, *secs, events);
                    write(&format!("{label}-{name}-{tag}.wav"), &l, &r, false);
                    write(&format!("{label}-{name}-{tag}-mono.wav"), &l, &r, true);
                    renders.push((l, r));
                }
                let (n, w) = (renders[1].clone(), renders[0].clone());
                println!(
                    "{label}-{name}: inter-channel correlation with unison {:.3}, without {:.3}; level {:+.2} dB",
                    correlation(&w.0, &w.1),
                    correlation(&n.0, &n.1),
                    rms_db(&mono_of(&w.0, &w.1)) - rms_db(&mono_of(&n.0, &n.1))
                );
            }
            // The treble chords, for the staccato aliasing ear check.
            let (l, r, _) = play(set, DEFAULT, 3.5, &treble_chord_events());
            write(&format!("{label}-treble-chords-unison.wav"), &l, &r, false);
            repeat_spread(set);
        }
        for width in [0.0, 1.0, 1.3] {
            let (l, r, _) = play(set, Setup { width, ..DEFAULT }, arp_secs, &arp);
            write(&format!("{label}-arpeggio-width{width}.wav"), &l, &r, false);
        }
        cpu(set, arp_secs, &arp);
    }
}

/// What the sixteen repeats drew, and what the engine's output shows of it.
fn repeat_spread(set: &Arc<SoundSet>) {
    let mut v = Variation::new(true);
    let (mut cents, mut db, mut ms) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..16 {
        let s = v.next(60, set.sample_rate, set.pre_roll_frames);
        cents.push(1200.0 * s.ratio.log2());
        db.push(20.0 * f64::from(s.gain).log10());
        ms.push(s.back / f64::from(set.sample_rate) * 1e3);
    }
    let span = |x: &[f64]| {
        let (lo, hi) = x
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, h), &v| (l.min(v), h.max(v)));
        format!("{lo:+.2}..{hi:+.2}")
    };
    println!(
        "sixteen repeats of C4: drawn pitch {} ct, level {} dB, onset {} ms",
        span(&cents),
        span(&db),
        span(&ms)
    );
    let (l, r, _) = play(
        set,
        Setup {
            unison: false,
            ..DEFAULT
        },
        10.5,
        &repeats(),
    );
    let mono = mono_of(&l, &r);
    let levels: Vec<f64> = (0..16)
        .map(|i| {
            let from = (0.6 * f64::from(i) * f64::from(RATE)) as usize;
            rms_db(&mono[from..from + 14_400])
        })
        .collect();
    println!("rendered level of each repeat's first 0.3 s: {} dB (with the resonance of the earlier ones)", span(&levels));
}

/// Microseconds per 256-frame block of the phrase with the unison on and off, interleaved.
fn cpu(set: &Arc<SoundSet>, secs: f64, events: &Phrase) {
    let (mut on, mut off) = (0.0, 0.0);
    for _ in 0..3 {
        on += play(set, DEFAULT, secs, events).2;
        off += play(
            set,
            Setup {
                unison: false,
                ..DEFAULT
            },
            secs,
            events,
        )
        .2;
    }
    let blocks = 3.0 * (secs * f64::from(RATE) / BLOCK as f64).floor();
    println!(
        "{}: per 256-frame block, unison on {:.1} us, off {:.1} us",
        set.name,
        on / blocks * 1e6,
        off / blocks * 1e6
    );
}

/// The third-octave band powers (dB) from 100 Hz to 10 kHz over the 2 s from 1 s of `x`.
fn bands(x: &[f32]) -> Vec<f64> {
    const N: usize = 1 << 16;
    let window = fft::hann_window(N);
    let twiddles = fft::precompute_twiddles(N);
    let mut power = vec![0.0f64; N / 2 + 1];
    for start in [RATE as usize, RATE as usize + 32_768 + 15_000] {
        for (p, q) in power.iter_mut().zip(fft::power_spectrum_with_twiddles(
            &x[start..start + N],
            &window,
            &twiddles,
        )) {
            *p += f64::from(q);
        }
    }
    (0..21)
        .map(|k| {
            let centre = 100.0 * 2f64.powf(f64::from(k) / 3.0);
            let (lo, hi) = (
                centre * 2f64.powf(-1.0 / 6.0),
                centre * 2f64.powf(1.0 / 6.0),
            );
            let sum: f64 = power
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    let hz = *i as f64 * f64::from(RATE) / N as f64;
                    hz >= lo && hz < hi
                })
                .map(|(_, p)| p)
                .sum();
            10.0 * sum.max(1e-18).log10()
        })
        .collect()
}

/// The plan's mono check: C3, C4, C6 at v80, Width 1.3, unison on against off, mono = (L+R)/2
/// over 0 to 4 s.
#[test]
#[ignore]
fn mono_check_real_grand() {
    let Some((label, set)) = candidates().into_iter().next() else {
        return;
    };
    let mut failed = false;
    for (name, key) in [("C3", 48u8), ("C4", 60), ("C6", 84)] {
        let events: Phrase = vec![(0.0, Ev::On(key, 80.0))];
        let mono = |unison: bool| {
            let (l, r, _) = play(
                &set,
                Setup {
                    width: 1.3,
                    unison,
                    resonance: 0.0,
                    ..DEFAULT
                },
                4.0,
                &events,
            );
            mono_of(&l, &r)
        };
        let (on, off) = (mono(true), mono(false));
        let integrated = rms_db(&on) - rms_db(&off);
        let window = 2_400;
        for i in 0..on.len() / window {
            let (a, b) = (
                rms_db(&on[i * window..(i + 1) * window]),
                rms_db(&off[i * window..(i + 1) * window]),
            );
            if a - b < -2.0 {
                println!("  window {i}: on {a:.1} off {b:.1}");
            }
        }
        let worst_window = (0..on.len() / window)
            .map(|i| {
                rms_db(&on[i * window..(i + 1) * window])
                    - rms_db(&off[i * window..(i + 1) * window])
            })
            .fold(f64::MAX, f64::min);
        let (bon, boff) = (bands(&on), bands(&off));
        let worst_band = bon
            .iter()
            .zip(&boff)
            .map(|(a, b)| a - b)
            .fold(f64::MAX, f64::min);
        println!(
            "{label} {name}: integrated {integrated:+.2} dB, worst 50 ms window {worst_window:+.2} dB, worst third-octave band {worst_band:+.2} dB"
        );
        failed |= integrated < -1.0 || worst_window < -3.0 || worst_band < -3.0;
    }
    assert!(!failed, "the mono check failed (numbers above)");
}
