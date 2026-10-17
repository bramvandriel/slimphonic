//! The combs in the synth: what they clean, what they pass, their fades,
//! Filter Mix, and that no change to them clicks.

use super::test_support::{Ev, EventList, TestSynth};
use super::*;
use crate::comb::CombKind;
use chaos_osc::waveform::OscWave;
use chaos_osc::Kind;

const FRAMES: usize = 256;
const SR: f64 = 48_000.0;

fn note_hz(note: i16) -> f64 {
    440.0 * 2f64.powf((note as f64 - 69.0) / 12.0)
}

/// `blocks` blocks of `note` held from the first, `patch` set before it
/// and `at(block)`'s events in each: (left, right).
fn play(
    patch: &[Ev],
    note: i16,
    blocks: usize,
    at: impl Fn(usize) -> Vec<(u32, Ev)>,
) -> (Vec<f32>, Vec<f32>) {
    let synth = TestSynth::new();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
    for b in 0..blocks {
        let mut events: Vec<(u32, Ev)> = Vec::new();
        if b == 0 {
            events.extend(patch.iter().map(|&e| (0, e)));
            events.push((0, Ev::On(note, 1.0)));
        }
        events.extend(at(b));
        synth.process(&mut l, &mut r, &EventList::timed(&events));
        out_l.extend_from_slice(&l);
        out_r.extend_from_slice(&r);
    }
    (out_l, out_r)
}

fn hold(patch: &[Ev], note: i16, blocks: usize) -> Vec<f32> {
    play(patch, note, blocks, |_| Vec::new()).0
}

fn comb(value: i32, resonance: f64) -> [Ev; 2] {
    [
        Ev::Param(PARAM_FILTER_TYPE, value as f64),
        Ev::Param(PARAM_FILTER_RESONANCE, resonance),
    ]
}

/// The power spectrum of `x`'s last 2^16 samples (Hann), with its bin width.
fn spectrum(x: &[f32]) -> (Vec<f32>, f64) {
    let n = 1 << 16;
    let tail = &x[x.len() - n..];
    let window = fft::hann_window(n);
    let p = fft::power_spectrum_with_twiddles(tail, &window, &fft::precompute_twiddles(n));
    (p, SR / n as f64)
}

fn band(p: &[f32], bin_hz: f64, lo: f64, hi: f64) -> f64 {
    p[(lo / bin_hz).round() as usize..=(hi / bin_hz).round() as usize]
        .iter()
        .map(|&v| v as f64)
        .sum()
}

/// In dB: the energy within 5 % of `f0`'s harmonics `wanted` (up to
/// 8 kHz) against the rest from a tenth of `f0` to there.
fn harmonic_to_rest_db(x: &[f32], f0: f64, wanted: impl Fn(usize) -> bool) -> f64 {
    let (p, bin_hz) = spectrum(x);
    let top = (8_000.0 / f0) as usize;
    let total = band(&p, bin_hz, 0.1 * f0, (top as f64 + 0.5) * f0);
    let harmonic: f64 = (1..=top)
        .filter(|&k| wanted(k))
        .map(|k| band(&p, bin_hz, (k as f64 - 0.05) * f0, (k as f64 + 0.05) * f0))
        .sum();
    10.0 * (harmonic / (total - harmonic)).log10()
}

/// Osc 1 alone on chaos generator `kind`, free running (Freedom 1).
fn free_chaos(kind: Kind) -> Vec<Ev> {
    vec![
        Ev::Param(osc_wave(0), wave_value(OscWave::Chaos(kind))),
        Ev::Param(osc_freedom(0), 1.0),
        Ev::Param(PARAM_SUSTAIN, 1.0),
    ]
}

/// On every chaos generator, free running at C4, C1 lifts the harmonics
/// over the rest by at least 10 dB at Resonance 75 (C2 its odd ones), more
/// as Resonance rises, and more twice than once.
#[test]
fn the_combs_clean_every_chaos_generator() {
    const NOTE: i16 = 60;
    const BLOCKS: usize = 470; // 2.5 s: R 100 has built up (T60 2.7 s)
    let f0 = note_hz(NOTE);
    let mut report = String::new();
    let mut failed = false;
    for kind in Kind::ALL {
        let patch = free_chaos(kind);
        for (once, twice, wanted) in [
            (FILTER_C1, FILTER_C1_TWICE, (|_| true) as fn(usize) -> bool),
            (FILTER_C2, FILTER_C2_TWICE, |k| k % 2 == 1),
        ] {
            let ratio = |extra: &[Ev]| {
                let all = [patch.as_slice(), extra].concat();
                harmonic_to_rest_db(&hold(&all, NOTE, BLOCKS), f0, wanted)
            };
            let dry = ratio(&[]);
            let by_r: Vec<f64> = [25.0, 50.0, 75.0, 100.0]
                .iter()
                .map(|&r| ratio(&comb(once, r)) - dry)
                .collect();
            let twice_75 = ratio(&comb(twice, 75.0)) - dry;
            report += &format!(
                "{:<8} C{}: R 25/50/75/100 {:+.1} {:+.1} {:+.1} {:+.1} dB, twice at 75 {:+.1}\n",
                kind.name(),
                if once == FILTER_C1 { 1 } else { 2 },
                by_r[0],
                by_r[1],
                by_r[2],
                by_r[3],
                twice_75
            );
            failed |=
                by_r[2] < 10.0 || by_r.windows(2).any(|w| w[1] <= w[0]) || twice_75 <= by_r[2];
        }
    }
    println!("{report}");
    assert!(!failed, "{report}");
}

/// The harmonic levels of `x` (1..=8 of `f0`), in dB.
fn harmonics_db(x: &[f32], f0: f64) -> Vec<f64> {
    let (p, bin_hz) = spectrum(x);
    (1..=8)
        .map(|k| {
            let hz = k as f64 * f0;
            10.0 * band(&p, bin_hz, hz - 4.0, hz + 4.0).log10()
        })
        .collect()
}

/// A saw passes C1, once or twice, at unity: harmonics 1-8 within 0.5 dB
/// of the unfiltered saw's, at Resonance 50 and 75, once the comb's makeup
/// gain (`balance::comb_makeup`, the same for every harmonic) is taken out.
#[test]
fn a_saw_passes_c1_at_unity() {
    const NOTE: i16 = 48;
    let f0 = note_hz(NOTE);
    let sustain = [Ev::Param(PARAM_SUSTAIN, 1.0)];
    let dry = harmonics_db(&hold(&sustain, NOTE, 400), f0);
    for value in [FILTER_C1, FILTER_C1_TWICE] {
        for resonance in [50.0, 75.0] {
            let patch = [sustain.as_slice(), &comb(value, resonance)].concat();
            let wet = harmonics_db(&hold(&patch, NOTE, 400), f0);
            let twice = value == FILTER_C1_TWICE;
            let makeup = crate::balance::comb_makeup(CombKind::All, twice, resonance);
            let makeup_db = 20.0 * makeup.log10();
            let diffs: Vec<f64> = wet
                .iter()
                .zip(&dry)
                .map(|(w, d)| w - d - makeup_db)
                .collect();
            assert!(
                diffs.iter().all(|d| d.abs() < 0.5),
                "type {value} R {resonance}: {diffs:.2?} dB"
            );
        }
    }
}

/// Filter Mix 0 is the dry sound for LP, HP and BP, bit for bit, and 50 %
/// lies between dry and filtered.
#[test]
fn filter_mix_runs_from_dry_to_filtered() {
    let patch = |filter: f64, mix: f64| {
        vec![
            Ev::Param(PARAM_FILTER_TYPE, filter),
            Ev::Param(PARAM_FILTER_CUTOFF, 800.0),
            Ev::Param(PARAM_FILTER_RESONANCE, 40.0),
            Ev::Param(PARAM_FILTER_MIX, mix),
        ]
    };
    let off = hold(&patch(0.0, 100.0), 48, 20);
    for filter in [1.0, 2.0, 3.0] {
        let dry = hold(&patch(filter, 0.0), 48, 20);
        assert!(off
            .iter()
            .zip(&dry)
            .all(|(a, b)| a.to_bits() == b.to_bits()));
        let wet = hold(&patch(filter, 100.0), 48, 20);
        let half = hold(&patch(filter, 50.0), 48, 20);
        for i in 0..off.len() {
            let want = 0.5 * (off[i] + wet[i]);
            assert!((half[i] - want).abs() < 1e-5, "type {filter} frame {i}");
        }
    }
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len() as f64).sqrt()
}

/// How far `a` is from `b`, relative to `b`'s level.
fn distance(a: &[f32], b: &[f32]) -> f64 {
    let diff: Vec<f32> = a.iter().zip(b).map(|(x, y)| x - y).collect();
    rms(&diff) / rms(b)
}

/// A comb's Fade In of -48 starts the note dry (its attack untouched) and
/// lets the comb in over the Fade In time; a Fade Out of -48 lets the
/// unfiltered sound back in on release.
#[test]
fn the_fades_move_a_comb_from_dry_to_wet() {
    let chaos = free_chaos(Kind::Lorenz);
    let with = |extra: &[Ev]| [chaos.as_slice(), &comb(FILTER_C1, 75.0), extra].concat();
    let fade_in = [
        Ev::Param(PARAM_FILTER_FADE_IN_SEMITONES, -48.0),
        Ev::Param(PARAM_FILTER_FADE_IN_TIME, 300.0),
    ];
    let dry = hold(
        &[chaos.as_slice(), &[Ev::Param(PARAM_FILTER_MIX, 0.0)]].concat(),
        60,
        120,
    );
    let wet = hold(&with(&[]), 60, 120);
    let faded = hold(&with(&fade_in), 60, 120);
    let early = 0..480; // the first 10 ms
    let late = 19_200..28_800; // 0.4-0.6 s
    let (at_start, at_end) = (
        distance(&faded[early.clone()], &dry[early.clone()]),
        distance(&faded[late.clone()], &wet[late.clone()]),
    );
    let comb_starts = distance(&wet[early.clone()], &dry[early]);
    assert!(
        at_start < 0.05 && comb_starts > 0.5,
        "{at_start} {comb_starts}"
    );
    assert!(at_end < 1e-4, "{at_end}");

    // Released at 0.5 s with a Fade Out of -48 over 100 ms: by 0.65 s the
    // output is the dry sound (under the same release).
    let release = |extra: &[Ev]| {
        let patch = [extra, &[Ev::Param(PARAM_RELEASE, 2000.0)]].concat();
        play(&patch, 60, 150, |b| {
            if b == 94 {
                vec![(0, Ev::Off(60))]
            } else {
                Vec::new()
            }
        })
        .0
    };
    let fade_out = [
        Ev::Param(PARAM_FILTER_FADE_OUT_SEMITONES, -48.0),
        Ev::Param(PARAM_FILTER_FADE_OUT_TIME, 100.0),
    ];
    let out = release(&with(&fade_out));
    let dry_release = release(&[chaos.as_slice(), &[Ev::Param(PARAM_FILTER_MIX, 0.0)]].concat());
    let after = 31_200..30_720 + 4_800;
    assert!(
        distance(&out[after.clone()], &dry_release[after]) < 0.05,
        "the fade-out reaches dry"
    );
}

/// The largest second difference of `x` over `range`, after a 6-sample
/// moving average: a click (a step) is a spike in it, a sine's is small,
/// and anything near 20 kHz (a resonant low-pass ringing at the top of the
/// band, which no one hears) is averaged away.
fn max_curvature(x: &[f32], range: std::ops::Range<usize>) -> f64 {
    let smooth = |i: usize| (i - 5..=i).map(|k| x[k] as f64).sum::<f64>() / 6.0;
    range
        .map(|i| (smooth(i) - 2.0 * smooth(i - 1) + smooth(i - 2)).abs())
        .fold(0.0, f64::max)
}

/// The click test's sound: a C3 sine plus a sine a fifth up (which a comb
/// at C3 removes, so a switch changes the sound), held, with `events` 0.3 s
/// in; the left channel and where the events land.
fn click_take(setup: &[Ev], events: &[Ev]) -> (Vec<f32>, usize) {
    let mut patch = vec![
        Ev::Param(osc_wave(0), SINE_WAVE),
        Ev::Param(osc_wave(1), SINE_WAVE),
        Ev::Param(osc_level(1), 0.7),
        Ev::Param(osc_coarse(1), 7.0),
        Ev::Param(PARAM_SUSTAIN, 1.0),
    ];
    patch.extend_from_slice(setup);
    const AT: usize = 56;
    let (l, _) = play(&patch, 48, 120, |b| {
        if b == AT {
            events.iter().map(|&e| (100, e)).collect()
        } else {
            Vec::new()
        }
    });
    (l, AT * FRAMES + 100)
}

/// The largest curvature in the 150 ms after `events`, against the
/// largest of the steady sound's before and after them and of the same
/// sound unfiltered (with the same pitch changes): every moment of a click-free change is a smooth blend
/// of sounds like those.
fn click_ratio(setup: &[Ev], events: &[Ev]) -> f64 {
    let (l, at) = click_take(setup, events);
    // The unfiltered sound with the same pitch changes (a bend step is a
    // kink the oscillator makes), none of the filter's.
    let pitch_only: Vec<Ev> = events
        .iter()
        .copied()
        .filter(|e| match e {
            Ev::Param(id, _) => {
                ![PARAM_FILTER_TYPE, PARAM_FILTER_RESONANCE, PARAM_FILTER_MIX].contains(id)
            }
            _ => true,
        })
        .collect();
    let (dry, _) = click_take(&[], &pitch_only);
    let steady = max_curvature(&l, at - 4_800..at)
        .max(max_curvature(&l, at + 9_600..at + 14_400))
        .max(max_curvature(&dry, at - 4_800..at + 14_400));
    max_curvature(&l, at..at + 7_200) / steady
}

/// No comb change clicks: switching the type in and out and between the
/// combs, cycling a comb button (once, twice, off), Resonance and Filter
/// Mix jumps, a pitch-bend step and vibrato. A click is a spike in the
/// waveform's curvature; no change makes one past 1.5 times the steady
/// sound's.
#[test]
fn comb_changes_do_not_click() {
    let c1 = comb(FILTER_C1, 75.0);
    let to = |value: i32| vec![Ev::Param(PARAM_FILTER_TYPE, value as f64)];
    let cases: Vec<(&str, Vec<Ev>, Vec<Ev>)> = vec![
        ("off to C1", vec![], to(FILTER_C1)),
        ("C1 to off", c1.to_vec(), to(0)),
        ("C1 to C2", c1.to_vec(), to(FILTER_C2)),
        ("C1 to LP", c1.to_vec(), to(1)),
        ("LP to C2 twice", to(1), to(FILTER_C2_TWICE)),
        ("C1 once to twice", c1.to_vec(), to(FILTER_C1_TWICE)),
        (
            "C1 twice to off",
            comb(FILTER_C1_TWICE, 75.0).to_vec(),
            to(0),
        ),
        (
            "C1 twice to once",
            comb(FILTER_C1_TWICE, 75.0).to_vec(),
            to(FILTER_C1),
        ),
        (
            "R 75 to 100",
            c1.to_vec(),
            vec![Ev::Param(PARAM_FILTER_RESONANCE, 100.0)],
        ),
        (
            "R 75 to 0",
            c1.to_vec(),
            vec![Ev::Param(PARAM_FILTER_RESONANCE, 0.0)],
        ),
        (
            "Mix 100 to 0",
            c1.to_vec(),
            vec![Ev::Param(PARAM_FILTER_MIX, 0.0)],
        ),
        (
            "Mix 0 to 100",
            [c1.as_slice(), &[Ev::Param(PARAM_FILTER_MIX, 0.0)]].concat(),
            vec![Ev::Param(PARAM_FILTER_MIX, 100.0)],
        ),
        ("bend step", c1.to_vec(), vec![Ev::Midi([0xE0, 0x7F, 0x7F])]),
        (
            "vibrato",
            c1.to_vec(),
            vec![
                Ev::Param(PARAM_LFO_PITCH_DEPTH, 100.0),
                Ev::Param(PARAM_LFO_RATE, 7.0),
            ],
        ),
    ];
    let mut report = String::new();
    let mut failed = false;
    for (name, setup, events) in &cases {
        let ratio = click_ratio(setup, events);
        report += &format!("{name}: {ratio:.2}\n");
        failed |= ratio > 1.5;
    }
    // The detector does see a click: the sound with a 0.01 step in it.
    let (mut stepped, at) = click_take(&c1, &[]);
    for s in &mut stepped[at..] {
        *s += 0.01;
    }
    let (dry, _) = click_take(&[], &[]);
    let reference =
        max_curvature(&stepped, at - 4_800..at).max(max_curvature(&dry, at..at + 7_200));
    let step = max_curvature(&stepped, at..at + 7_200) / reference;
    report += &format!("a 0.01 step (the detector's check): {step:.2}\n");
    failed |= step < 3.0;
    println!("{report}");
    assert!(!failed, "{report}");
}

/// A comb note starts with no more curvature than the same note unfiltered.
#[test]
fn a_comb_note_on_does_not_click() {
    let sine = [Ev::Param(osc_wave(0), SINE_WAVE)];
    let onset = |extra: &[Ev]| {
        let l = hold(&[sine.as_slice(), extra].concat(), 48, 10);
        max_curvature(&l, 7..2_400)
    };
    let plain = onset(&[]);
    for value in [FILTER_C1, FILTER_C1_TWICE, FILTER_C2, FILTER_C2_TWICE] {
        let combed = onset(&comb(value, 100.0));
        assert!(combed <= 1.5 * plain, "type {value}: {combed} vs {plain}");
    }
}

/// The Filter Type values: 0-3 the SVF's, then C1, C1 twice, C2, C2 twice;
/// out of range is Off.
#[test]
fn filter_type_values_name_one_filter_each() {
    use crate::comb::CombKind::{All, Odd};
    let modes: Vec<FilterMode> = (0..8).map(|v| FilterMode::from_value(v as f64)).collect();
    assert_eq!(
        modes,
        [
            FilterMode::Off,
            FilterMode::Svf(1),
            FilterMode::Svf(2),
            FilterMode::Svf(3),
            FilterMode::Comb {
                kind: All,
                twice: false
            },
            FilterMode::Comb {
                kind: All,
                twice: true
            },
            FilterMode::Comb {
                kind: Odd,
                twice: false
            },
            FilterMode::Comb {
                kind: Odd,
                twice: true
            },
        ]
    );
    assert_eq!(FilterMode::from_value(8.0), FilterMode::Off);
    assert_eq!(PARAM_SPECS[PARAM_FILTER_TYPE].max, 7.0);
    assert_eq!(PARAM_SPECS[PARAM_FILTER_MIX].default, 100.0);
}

/// A comb's events mid-block (a bend, a release with a Fade Out, a
/// Resonance and a type change) render exactly as if the block had been
/// split at their frames.
#[test]
fn mid_block_comb_events_match_a_block_split_at_their_frames() {
    let mut setup = free_chaos(Kind::Rossler);
    setup.extend([
        Ev::Param(PARAM_FILTER_TYPE, FILTER_C1_TWICE as f64),
        Ev::Param(PARAM_FILTER_RESONANCE, 80.0),
        Ev::Param(PARAM_FILTER_FADE_IN_SEMITONES, -30.0),
        Ev::Param(PARAM_FILTER_FADE_OUT_SEMITONES, -48.0),
        Ev::Param(PARAM_FILTER_MIX, 70.0),
        Ev::On(57, 0.8),
    ]);
    let setup = EventList::new(&setup);
    let events = [
        (40, Ev::Midi([0xE0, 0x00, 0x50])),
        (70, Ev::Off(57)),
        (120, Ev::Param(PARAM_FILTER_RESONANCE, 30.0)),
        (190, Ev::Param(PARAM_FILTER_TYPE, FILTER_C2 as f64)),
    ];
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let whole = TestSynth::new();
    whole.process(&mut l, &mut r, &setup);
    whole.process(&mut l, &mut r, &EventList::timed(&events));
    let whole_out = (l.clone(), r.clone());

    let split = TestSynth::new();
    split.process(&mut l, &mut r, &setup);
    // Each piece starts with the event at its first frame.
    let starts: Vec<usize> = std::iter::once(0)
        .chain(events.iter().map(|&(at, _)| at as usize))
        .collect();
    for (i, &from) in starts.iter().enumerate() {
        let to = starts.get(i + 1).copied().unwrap_or(FRAMES);
        let event: Vec<Ev> = i.checked_sub(1).map(|e| events[e].1).into_iter().collect();
        split.process(&mut l[from..to], &mut r[from..to], &EventList::new(&event));
    }
    assert!(whole_out.0.iter().any(|s| s.abs() > 1e-4));
    assert_eq!(whole_out, (l, r));
}
