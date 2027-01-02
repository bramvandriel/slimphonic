//! The combs in the synth: what they clean, what they pass, their fades,
//! Filter Mix, and that no change to them clicks.

use super::plugin_tests::{new_synth, param};
use super::*;
use crate::comb::CombKind;
use chaos_osc::waveform::OscWave;
use chaos_osc::Kind;
use clap_test_host::{whole_and_split, EventList, TimedEvent};

const FRAMES: usize = 256;
const SR: f64 = 48_000.0;

fn note_hz(note: i16) -> f64 {
    440.0 * 2f64.powf((note as f64 - 69.0) / 12.0)
}

/// `blocks` blocks of `note` held from the first, `patch` set before it
/// and `at(block)`'s events in each: (left, right).
fn play(
    patch: &[TimedEvent],
    note: i16,
    blocks: usize,
    at: impl Fn(usize) -> Vec<TimedEvent>,
) -> (Vec<f32>, Vec<f32>) {
    let synth = new_synth();
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
    for b in 0..blocks {
        let mut events: Vec<TimedEvent> = Vec::new();
        if b == 0 {
            events.extend_from_slice(patch);
            events.push(TimedEvent::On(0, note, 1.0));
        }
        events.extend(at(b));
        synth.process_events(None, &mut l, &mut r, &EventList::new(&events));
        out_l.extend_from_slice(&l);
        out_r.extend_from_slice(&r);
    }
    (out_l, out_r)
}

fn hold(patch: &[TimedEvent], note: i16, blocks: usize) -> Vec<f32> {
    play(patch, note, blocks, |_| Vec::new()).0
}

fn comb(value: i32, resonance: f64) -> [TimedEvent; 2] {
    [
        param(PARAM_FILTER_TYPE, value as f64),
        param(PARAM_FILTER_RESONANCE, resonance),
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
fn free_chaos(kind: Kind) -> Vec<TimedEvent> {
    vec![
        param(osc_wave(0), wave_value(OscWave::Chaos(kind))),
        param(osc_freedom(0), 1.0),
        param(osc_env(0, ENV_SUSTAIN), 1.0),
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
            let ratio = |extra: &[TimedEvent]| {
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
    let sustain = [param(osc_env(0, ENV_SUSTAIN), 1.0)];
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
            param(PARAM_FILTER_TYPE, filter),
            param(PARAM_FILTER_CUTOFF, 800.0),
            param(PARAM_FILTER_RESONANCE, 40.0),
            param(PARAM_FILTER_MIX, mix),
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

/// The Fade knobs sweep a comb's base frequency like an SVF's cutoff: a
/// positive Fade In starts that many semitones above the note's pitch (12
/// is an octave up at a 1 kHz cutoff) and glides down to it over the Fade
/// In time; at 0 semitones the comb sits at the note's pitch throughout.
#[test]
fn the_fades_sweep_the_combs_base_frequency() {
    const NOTE: i16 = 48;
    let f0 = note_hz(NOTE);
    let patch = |semitones: f64| {
        let setup = [
            param(osc_env(0, ENV_SUSTAIN), 1.0),
            param(PARAM_FILTER_CUTOFF, 1000.0),
            param(PARAM_FILTER_FADE_IN_SEMITONES, semitones),
            param(PARAM_FILTER_FADE_IN_TIME, 400.0),
        ];
        [&setup[..], &comb(FILTER_C1, 90.0)].concat()
    };
    // The output's level at `hz` over a 1024-sample window.
    let level_at = |x: &[f32], from: usize, hz: f64| {
        let tail = &x[from..from + 1024];
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, v) in tail.iter().enumerate() {
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / 1024.0).cos();
            let ph = 2.0 * std::f64::consts::PI * hz * (from + i) as f64 / SR;
            re += *v as f64 * w * ph.cos();
            im += *v as f64 * w * ph.sin();
        }
        re.hypot(im)
    };
    // A comb at f0 passes f0's harmonics and notches halfway between them;
    // one an octave up passes only every second harmonic, so the odd
    // harmonics (f0 itself, 3 f0) fall in its notches.
    let first_odd = |x: &[f32], from: usize| {
        let odd = level_at(x, from, f0) + level_at(x, from, 3.0 * f0);
        let even = level_at(x, from, 2.0 * f0) + level_at(x, from, 4.0 * f0);
        odd / (odd + even)
    };
    let faded = hold(&patch(12.0), NOTE, 200);
    let plain = hold(&patch(0.0), NOTE, 200);
    // Right after the 5 ms onset (nearly an octave up) against 800 ms (landed, Fade In 400 ms).
    let early = 240;
    let late = 800 * 48;
    assert!(
        first_odd(&faded, early) < first_odd(&faded, late) - 0.15,
        "an octave up at first, at the note's pitch after the fade"
    );
    assert!(
        (first_odd(&plain, early) - first_odd(&plain, late)).abs() < 0.1,
        "0 semitones: at the note's pitch from the start"
    );
}

/// A comb's wet share is Filter Mix after a 5 ms onset from the note's
/// start: at Mix 100 the first sample is the dry sound, and from 5 ms on
/// the output is linear in the Mix (half the Mix, half the comb's share).
#[test]
fn a_comb_s_wet_share_ramps_to_filter_mix_in_five_milliseconds() {
    let at_mix = |mix: f64| {
        let patch = [&comb(FILTER_C1, 75.0)[..], &[param(PARAM_FILTER_MIX, mix)]].concat();
        hold(&patch, 60, 20)
    };
    let (dry, half, full) = (at_mix(0.0), at_mix(50.0), at_mix(100.0));
    assert_eq!(full[0], dry[0], "the first sample is dry");
    let wet_early = (1..120).any(|n| (full[n] - dry[n]).abs() > 1e-4);
    assert!(wet_early, "the comb is already coming in");
    for n in 250..1500 {
        let (whole, part) = (full[n] - dry[n], half[n] - dry[n]);
        assert!(
            (whole - 2.0 * part).abs() < 1e-4 + 1e-3 * whole.abs(),
            "{n}: {whole} against {part}"
        );
    }
    assert!((240..1500).any(|n| (full[n] - dry[n]).abs() > 0.01));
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
fn click_take(setup: &[TimedEvent], events: &[TimedEvent]) -> (Vec<f32>, usize) {
    let mut patch = vec![
        param(osc_wave(0), SINE_WAVE),
        param(osc_wave(1), SINE_WAVE),
        param(osc_level(1), 0.7),
        param(osc_coarse(1), 7.0),
        param(osc_env(1, ENV_SUSTAIN), 1.0),
        param(osc_env(0, ENV_SUSTAIN), 1.0),
    ];
    patch.extend_from_slice(setup);
    const AT: usize = 56;
    let (l, _) = play(&patch, 48, 120, |b| {
        if b == AT {
            events.iter().map(|e| e.at(100)).collect()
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
fn click_ratio(setup: &[TimedEvent], events: &[TimedEvent]) -> f64 {
    let (l, at) = click_take(setup, events);
    // The unfiltered sound with the same pitch changes (a bend step is a
    // kink the oscillator makes), none of the filter's.
    let pitch_only: Vec<TimedEvent> = events
        .iter()
        .copied()
        .filter(|e| match e {
            TimedEvent::Param(_, id, _) => {
                ![PARAM_FILTER_TYPE, PARAM_FILTER_RESONANCE, PARAM_FILTER_MIX]
                    .contains(&(*id as usize))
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
    let to = |value: i32| vec![param(PARAM_FILTER_TYPE, value as f64)];
    // A cutoff between the two sines, so once and twice sound different.
    let svf = |value: i32| [to(value), vec![param(PARAM_FILTER_CUTOFF, 160.0)]].concat();
    let (lp, bp) = (svf(1), svf(3));
    let cases: Vec<(&str, Vec<TimedEvent>, Vec<TimedEvent>)> = vec![
        ("off to C1", vec![], to(FILTER_C1)),
        ("C1 to off", c1.to_vec(), to(0)),
        ("C1 to C2", c1.to_vec(), to(FILTER_C2)),
        ("C1 to LP", c1.to_vec(), to(1)),
        ("LP to C2 twice", to(1), to(FILTER_C2_TWICE)),
        ("C1 once to twice", c1.to_vec(), to(FILTER_C1_TWICE)),
        ("LP once to twice", lp.to_vec(), to(8)),
        ("LP twice to once", [lp.as_slice(), &to(8)].concat(), to(1)),
        ("BP once to twice", bp.to_vec(), to(10)),
        (
            "LP twice to C1",
            [lp.as_slice(), &to(8)].concat(),
            to(FILTER_C1),
        ),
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
            vec![param(PARAM_FILTER_RESONANCE, 100.0)],
        ),
        (
            "R 75 to 0",
            c1.to_vec(),
            vec![param(PARAM_FILTER_RESONANCE, 0.0)],
        ),
        (
            "Mix 100 to 0",
            c1.to_vec(),
            vec![param(PARAM_FILTER_MIX, 0.0)],
        ),
        (
            "Mix 0 to 100",
            [c1.as_slice(), &[param(PARAM_FILTER_MIX, 0.0)]].concat(),
            vec![param(PARAM_FILTER_MIX, 100.0)],
        ),
        (
            "bend step",
            c1.to_vec(),
            vec![TimedEvent::Midi(0, 0xE0, 0x7F, 0x7F)],
        ),
        (
            "vibrato",
            c1.to_vec(),
            vec![
                param(PARAM_VIBRATO_DEPTH, 50.0),
                param(PARAM_VIBRATO_RATE, 7.0),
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
    let sine = [param(osc_wave(0), SINE_WAVE)];
    let onset = |extra: &[TimedEvent]| {
        let l = hold(&[sine.as_slice(), extra].concat(), 48, 10);
        max_curvature(&l, 7..2_400)
    };
    let plain = onset(&[]);
    for value in [FILTER_C1, FILTER_C1_TWICE, FILTER_C2, FILTER_C2_TWICE] {
        let combed = onset(&comb(value, 100.0));
        assert!(combed <= 1.5 * plain, "type {value}: {combed} vs {plain}");
    }
}

/// The Filter Type values: 0-3 the SVF's, then C1, C1 twice, C2, C2 twice,
/// then LP, HP and BP twice; out of range is Off.
#[test]
fn filter_type_values_name_one_filter_each() {
    use crate::comb::CombKind::{All, Odd};
    let modes: Vec<FilterMode> = (0..11).map(|v| FilterMode::from_value(v as f64)).collect();
    assert_eq!(
        modes,
        [
            FilterMode::Off,
            FilterMode::Svf(1, false),
            FilterMode::Svf(2, false),
            FilterMode::Svf(3, false),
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
            FilterMode::Svf(1, true),
            FilterMode::Svf(2, true),
            FilterMode::Svf(3, true),
        ]
    );
    assert_eq!(FilterMode::from_value(11.0), FilterMode::Off);
    assert_eq!(PARAM_SPECS[PARAM_FILTER_TYPE].max, 10.0);
    assert_eq!(PARAM_SPECS[PARAM_FILTER_MIX].default, 100.0);
}

/// LP and HP fall 12 dB an octave once and 24 twice, BP 6 and 12 on each
/// side: a sine an octave up, well inside the stop band, loses that much
/// (within 1.5 dB). The cutoffs: LP 100 Hz, HP 8 kHz, BP 200 Hz (the sines
/// above it).
#[test]
fn twice_doubles_the_slope_of_lp_hp_and_bp() {
    // (type once, cutoff, lower note, once's dB a falling octave)
    let table = [
        (1, 100.0, 84, 12.0),
        (2, 8000.0, 60, -12.0),
        (3, 200.0, 96, 6.0),
    ];
    for (once, cutoff, note, slope) in table {
        for (value, db) in [(once, slope), (once + 7, 2.0 * slope)] {
            let level = |note: i16| {
                let patch = [
                    param(osc_wave(0), SINE_WAVE),
                    param(PARAM_FILTER_TYPE, value as f64),
                    param(PARAM_FILTER_CUTOFF, cutoff),
                    param(PARAM_FILTER_RESONANCE, 0.0),
                    param(PARAM_FILTER_KEYTRACK, 0.0),
                ];
                let x = hold(&patch, note, 120);
                let peak = x[x.len() - 8192..]
                    .iter()
                    .fold(0.0f32, |m, s| m.max(s.abs()));
                20.0 * f64::from(peak).log10()
            };
            let fall = level(note) - level(note + 12);
            assert!(
                (fall - db).abs() < 1.5,
                "type {value}: {fall:.2} dB an octave, wanted {db}"
            );
        }
    }
}

/// A second click on HP over a bass note takes away and adds nothing: the second stage starts
/// from silence, not with the bass the first one holds.
#[test]
fn hp_once_to_twice_lets_no_bass_through() {
    // One sine at C1, about 59 dB down.
    let hp = [
        param(PARAM_FILTER_TYPE, 2.0),
        param(PARAM_FILTER_CUTOFF, 1000.0),
        param(osc_coarse(0), -24.0),
        param(osc_level(1), 0.0),
    ];
    let (x, at) = click_take(&hp, &[param(PARAM_FILTER_TYPE, 9.0)]);
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let (before, after) = (peak(&x[at - 4_800..at]), peak(&x[at..at + 4_800]));
    assert!(after <= before * 1.05, "{after} after {before}");
}

/// A comb's events mid-block (a bend, a release with a Fade Out, a
/// Resonance and a type change) render exactly as if the block had been
/// split at their frames.
#[test]
fn mid_block_comb_events_match_a_block_split_at_their_frames() {
    let mut setup = free_chaos(Kind::Rossler);
    setup.extend([
        param(PARAM_FILTER_TYPE, FILTER_C1_TWICE as f64),
        param(PARAM_FILTER_RESONANCE, 80.0),
        param(PARAM_FILTER_FADE_IN_SEMITONES, -30.0),
        param(PARAM_FILTER_FADE_OUT_SEMITONES, -48.0),
        param(PARAM_FILTER_MIX, 70.0),
        TimedEvent::On(0, 57, 0.8),
    ]);
    let events = [
        TimedEvent::Midi(40, 0xE0, 0x00, 0x50),
        TimedEvent::Off(70, 57),
        param(PARAM_FILTER_RESONANCE, 30.0).at(120),
        param(PARAM_FILTER_TYPE, FILTER_C2 as f64).at(190),
    ];
    let (whole, split) = whole_and_split(new_synth, &setup, &events);
    assert!(whole.0.iter().any(|s| s.abs() > 1e-4));
    assert_eq!(whole, split);
}
