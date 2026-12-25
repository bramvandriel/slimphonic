//! The Ensemble, the Type trims and the switch between voicings.

use super::tests::{bits_equal, chorus_with, db, delays, noise, power, sine, SR};
use super::voicing_tests::largest_step;
use super::*;

/// Pink noise (Paul Kellet's filter on seeded white noise), about unit level.
pub(super) fn pink(seed: u64, frames: usize) -> Vec<f32> {
    let (mut b0, mut b1, mut b2) = (0.0f32, 0.0f32, 0.0f32);
    noise(seed, frames, 1.0)
        .into_iter()
        .map(|w| {
            b0 = 0.99765 * b0 + w * 0.099046;
            b1 = 0.963 * b1 + w * 0.2965164;
            b2 = 0.57 * b2 + w * 1.0526913;
            (b0 + b1 + b2 + w * 0.1848) * 0.2
        })
        .collect()
}

/// The plugin's default wet chain: Low cut 150 Hz and High cut 10 kHz, 12 dB/oct each.
fn default_cuts(x: &mut [f32]) {
    use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
    for (kind, freq_hz) in [
        (FilterKind::HighPass, 150.0),
        (FilterKind::LowPass, 10_000.0),
    ] {
        let params = FilterParams {
            kind,
            freq_hz,
            gain_db: 0.0,
            q: BUTTERWORTH_Q,
        };
        let mut filter = Biquad::default();
        filter.set_coeffs(BiquadCoeffs::from_params(&params, SR));
        x.iter_mut().for_each(|s| *s = filter.process(*s));
    }
}

/// The wet alone of two unrelated pink noises behind the default cuts: the power of both
/// channels together.
fn wet_power(s: &ChorusSettings) -> f64 {
    let n = 480_000;
    let (l, r) = (pink(71, n), pink(72, n));
    let (mut wl, mut wr) = (vec![0.0; n], vec![0.0; n]);
    let mut c = chorus_with(SR, s);
    for (((l, r), wl), wr) in l
        .chunks(256)
        .zip(r.chunks(256))
        .zip(wl.chunks_mut(256))
        .zip(wr.chunks_mut(256))
    {
        c.render_wet(l, r, wl, wr);
    }
    default_cuts(&mut wl);
    default_cuts(&mut wr);
    (power(&wl[4800..]) + power(&wr[4800..])) / 2.0
}

/// The three Types, Classic first.
fn types() -> [ChorusSettings; 3] {
    [
        ChorusSettings::classic(),
        ChorusSettings::ensemble(),
        ChorusSettings::wide(),
    ]
}

#[test]
fn the_types_match_loudness_within_half_a_db() {
    let p: Vec<f64> = types().iter().map(wet_power).collect();
    let spread = |f: fn(f64, f64) -> f64| p.iter().map(|v| 10.0 * v.log10()).fold(f64::NAN, f);
    let (hi, lo) = (spread(f64::max), spread(f64::min));
    println!(
        "ensemble {:.3} dB, wide {:.3} dB against classic",
        db(p[1], p[0]),
        db(p[2], p[0])
    );
    assert!(hi - lo < 0.5, "spread {} dB", hi - lo);
}

/// The delay in samples a single-tap voicing applies, off a ramp, the middle `frames`.
fn delay_series(s: &ChorusSettings) -> Vec<f32> {
    delays(s, SR, 4800 + 64_000, 4800)[0].clone()
}

/// Amplitude (in the series' unit) of the strongest component between 5.5 and 6.5 Hz, and its
/// frequency, by a Hann-windowed single-bin DFT scanned in 0.05 Hz steps.
fn strongest_near_6_hz(d: &[f32]) -> (f32, f32) {
    let n = d.len();
    let mean = d.iter().sum::<f32>() / n as f32;
    let w = |i: usize| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
    let norm: f64 = (0..n).map(w).sum();
    (0..=20)
        .map(|k| 5.5 + 0.05 * k as f64)
        .map(|f| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, v) in d.iter().enumerate() {
                let a = std::f64::consts::TAU * f * i as f64 / SR as f64;
                re += w(i) * (*v - mean) as f64 * a.cos();
                im += w(i) * (*v - mean) as f64 * a.sin();
            }
            ((2.0 * re.hypot(im) / norm) as f32, f as f32)
        })
        .fold((0.0, 0.0), |m, v| if v.0 > m.0 { v } else { m })
}

#[test]
fn the_shimmer_is_six_hz_and_free_runs() {
    // One tap of the Ensemble at depth 0, so the delay is the shimmer alone (three taps a
    // third of a turn apart would cancel it in the mean).
    let mut s = ChorusSettings::ensemble();
    s.voicing.tap_count = 1;
    s.voicing.trim = 1.0;
    s.depth_ms = 0.0;
    let expected = 0.15 * SR * 0.001;
    for rate in [0.5, 3.0, 9.0] {
        s.rate_hz = rate;
        let (amp, hz) = strongest_near_6_hz(&delay_series(&s));
        assert!((hz - 6.0).abs() <= 0.2, "rate {rate}: {hz} Hz");
        assert!(
            (amp / expected - 1.0).abs() < 0.1,
            "rate {rate}: {amp} vs {expected} samples"
        );
    }
    // Depth does not scale it: the same with the knob at the voicing's own depth.
    s.depth_ms = 1.5;
    s.rate_hz = 0.5;
    let (amp, _) = strongest_near_6_hz(&delay_series(&s));
    assert!((amp / expected - 1.0).abs() < 0.1, "{amp}");
}

/// Renders `x` through `start`, switching to each of `steps` at its frame; blocks of `cut`
/// frames inside each stretch (a switch lands mid-block for any cut that does not divide it).
fn run_switches(
    start: &ChorusSettings,
    steps: &[(usize, ChorusSettings)],
    x: &[f32],
    cut: usize,
) -> (Vec<f32>, Vec<f32>) {
    let mut c = chorus_with(SR, start);
    let (mut wl, mut wr) = (vec![0.0; x.len()], vec![0.0; x.len()]);
    let mut edges: Vec<usize> = steps.iter().map(|s| s.0).collect();
    edges.push(x.len());
    let mut at = 0;
    for (i, end) in edges.into_iter().enumerate() {
        if i > 0 {
            c.set(&steps[i - 1].1);
        }
        while at < end {
            let e = (at + cut).min(end);
            c.render_wet(&x[at..e], &x[at..e], &mut wl[at..e], &mut wr[at..e]);
            at = e;
        }
    }
    (wl, wr)
}

/// The largest step of either side's wet from `from` on.
fn steps_after(w: &(Vec<f32>, Vec<f32>), from: usize) -> f32 {
    largest_step(&w.0, from).max(largest_step(&w.1, from))
}

/// The largest step of each Type held for 3 s (a whole number of its sweeps, so the extremes
/// are in it).
fn steady_step(s: &ChorusSettings) -> f32 {
    let x = sine(1000.0, 144_000, 0.5, SR);
    steps_after(&run_switches(s, &[], &x, 256), 9600)
}

#[test]
fn a_type_switch_has_no_step() {
    let x = sine(1000.0, 144_000, 0.5, SR);
    let steady: Vec<f32> = types().iter().map(steady_step).collect();
    let mut worst: f32 = 0.0;
    for (a, from) in types().iter().enumerate() {
        for (b, to) in types().iter().enumerate().filter(|(b, _)| *b != a) {
            for at in [60_000, 70_000, 80_000, 90_000] {
                let w = run_switches(from, &[(at, *to)], &x, 256);
                let step = steps_after(&w, at - 500).max(0.0);
                let bound = 1.5 * steady[a].max(steady[b]);
                worst = worst.max(step / steady[a].max(steady[b]));
                assert!(step < bound, "{a} -> {b} at {at}: {step}, bound {bound}");
            }
        }
    }
    println!("largest switch step: {worst} x the larger steady maximum");
}

#[test]
fn a_second_switch_inside_the_fade_has_no_step() {
    let x = sine(1000.0, 144_000, 0.5, SR);
    let t = types();
    let steady = t.iter().map(steady_step).fold(0.0, f32::max);
    for order in [[0, 1, 2], [2, 0, 1], [1, 2, 0], [0, 2, 1]] {
        for at in [60_000, 70_000, 80_000] {
            // 5 ms apart: A -> B -> C -> A, each inside the 20 ms fade of the one before.
            let steps = [
                (at, t[order[1]]),
                (at + 240, t[order[2]]),
                (at + 480, t[order[0]]),
            ];
            let w = run_switches(&t[order[0]], &steps, &x, 256);
            let step = steps_after(&w, at - 500);
            assert!(
                step < 1.5 * steady,
                "{order:?} at {at}: {step}, steady {steady}"
            );
        }
    }
}

#[test]
fn a_switch_renders_the_same_bits_under_any_block_cut() {
    let x = noise(81, 12_000, 0.5);
    let t = types();
    let steps = [(3001, t[1]), (5000, t[2]), (5300, t[0]), (5311, t[1])];
    let whole = run_switches(&t[0], &steps, &x, 12_000);
    for cut in [1, 15, 16, 17, 64, 700] {
        let w = run_switches(&t[0], &steps, &x, cut);
        assert!(
            bits_equal(&w.0, &whole.0) && bits_equal(&w.1, &whole.1),
            "cut {cut}"
        );
    }
}

#[test]
fn a_switch_inside_skipped_frames_leaves_what_rendering_would() {
    let x = noise(82, 12_000, 0.5);
    let t = types();
    let mut rendered = chorus_with(SR, &t[0]);
    let mut skipped = chorus_with(SR, &t[0]);
    let (mut a, mut b) = (vec![0.0; 12_000], vec![0.0; 12_000]);
    let mut scratch = vec![0.0; 12_000];
    for (c, skip) in [(&mut rendered, false), (&mut skipped, true)] {
        let w = if skip { &mut b } else { &mut a };
        c.render_wet(&x[..2000], &x[..2000], &mut w[..2000], &mut scratch[..2000]);
        c.set(&t[1]);
        if skip {
            c.skip_wet(&x[2000..5000], &x[2000..5000]);
        } else {
            c.render_wet(
                &x[2000..5000],
                &x[2000..5000],
                &mut w[2000..5000],
                &mut scratch[..3000],
            );
        }
        c.render_wet(&x[5000..], &x[5000..], &mut w[5000..], &mut scratch[..7000]);
    }
    assert!(bits_equal(&a[5000..], &b[5000..]));
}

#[test]
fn switches_allocate_nothing() {
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let mut c = Chorus::new(SR);
    let (mut l, mut r) = (noise(11, 512, 0.5), noise(12, 512, 0.5));
    c.set(&ChorusSettings::default());
    let before = events();
    for round in 0..3 {
        for s in types() {
            c.set(&s);
            c.process_stereo(&mut l, &mut r, 0.5);
        }
        // Four distinct voicings in a row: the quietest makes room.
        let mut odd = ChorusSettings::classic();
        odd.base_delay_ms = 9.0 + round as f32;
        c.set(&odd);
        c.process_stereo(&mut l[..100], &mut r[..100], 0.5);
    }
    c.advance(100_000);
    c.set(&ChorusSettings::wide());
    assert_eq!(events(), before);
}

/// Amplitude of the 50 Hz sine the fade tests feed through.
const AMP: f32 = 0.5;

/// The wet of `x` through `start`: `change` (a `set`, then an optional `advance`) lands at `at`,
/// and `sleep` frames of silence are skipped first when given. The sleep also runs in the steady
/// render (`change` None) so the two differ by the switch alone.
fn switched_wet(
    start: &ChorusSettings,
    change: Option<&ChorusSettings>,
    sleep: u64,
    at: usize,
    x: &[f32],
) -> Vec<f32> {
    let mut c = chorus_with(SR, start);
    let (mut wl, mut wr) = (vec![0.0; x.len()], vec![0.0; x.len()]);
    let mut scratch = vec![0.0; x.len()];
    for (from, to) in [(0, at), (at, x.len())] {
        if from == at {
            if sleep > 0 {
                c.advance(sleep);
            }
            if let Some(s) = change {
                c.set(s);
            }
        }
        c.render_wet(
            &x[from..to],
            &x[from..to],
            &mut wl[from..to],
            &mut scratch[..to - from],
        );
        let _ = &mut wr;
    }
    wl
}

/// The wet of the steady Type subtracted from the switched one, from `at` on.
fn switch_difference(sleep: u64) -> Vec<f32> {
    let at = 60_245;
    let x = sine(50.0, 62_000, AMP, SR);
    let (from, to) = (ChorusSettings::classic(), ChorusSettings::ensemble());
    let steady = switched_wet(&from, None, sleep, at, &x);
    let switched = switched_wet(&from, Some(&to), sleep, at, &x);
    (at..x.len()).map(|n| switched[n] - steady[n]).collect()
}

/// The most a switch difference may move in one sample: twice what the fade's slope and the
/// sine's own would add up to.
fn fade_step_bound() -> f32 {
    let fade = std::f32::consts::FRAC_PI_2 / (SWITCH_MS * 0.001 * SR);
    2.0 * AMP * (fade + std::f32::consts::TAU * 50.0 / SR)
}

/// The largest value of `d[from..to]`.
fn peak(d: &[f32], from: usize, to: usize) -> f32 {
    d[from..to].iter().fold(0.0, |m, v| m.max(v.abs()))
}

/// A switch difference starts below -60 dB of the wet (the first two frames after the layer
/// sounds) and rises without a step above the bound.
fn assert_starts_from_silence(d: &[f32], first_sounding: usize) {
    let quiet = AMP * 10f32.powf(-60.0 / 20.0);
    let start = peak(d, first_sounding, first_sounding + 2);
    let step = d.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    println!(
        "start {start} (limit {quiet}), step {step} (bound {})",
        fade_step_bound()
    );
    assert!(start < quiet, "first frames {start}");
    assert!(step < fade_step_bound(), "largest step {step}");
}

#[test]
fn a_new_layer_starts_from_silence() {
    // 5 frames into a cell: the new layer waits 11 frames for its first cell, and the fade
    // must not move meanwhile.
    let d = switch_difference(0);
    assert_eq!(peak(&d, 0, 11), 0.0, "nothing sounds before the first cell");
    assert_starts_from_silence(&d, 11);
}

#[test]
fn a_switch_after_a_sleep_crossfades() {
    // 100 frames asleep, then the Type changes: not a cut to the new voicing. Only the first
    // 150 frames count: the silence the sleep wrote into the lines reaches the taps then, a step
    // of the input and not of the switch.
    let d = switch_difference(100);
    assert_starts_from_silence(&d[..150], 0);
}

/// The Types sounding as letters (`c` Classic, `e` Ensemble, `w` Wide, `o` another): the
/// selected first, the rest in order.
fn sounding(c: &Chorus) -> String {
    let mut layers = c.sweep.live_layers();
    layers.sort_by_key(|(selected, s)| (!selected, s.voicing.tap_count));
    layers
        .iter()
        .map(|(_, s)| match s.voicing.tap_count {
            3 => 'e',
            _ if s.voicing.cross_feed != 0.0 => 'w',
            _ if s.base_delay_ms == 7.0 => 'c',
            _ => 'o',
        })
        .collect()
}

#[test]
fn a_fourth_voicing_takes_a_silent_layer_first() {
    let t = types();
    let mut odd = t[0];
    odd.base_delay_ms = 9.0;
    let mut c = chorus_with(SR, &t[0]);
    let play = |c: &mut Chorus, frames: usize| {
        let (mut l, mut r) = (noise(91, frames, 0.5), noise(92, frames, 0.5));
        c.process_stereo(&mut l, &mut r, 0.5);
    };
    play(&mut c, 256);
    // Classic fades into Ensemble for good, then Wide begins to replace it: one slot is free,
    // and a new voicing takes that one, leaving the two that sound.
    c.set(&t[1]);
    play(&mut c, 3000);
    c.set(&t[2]);
    play(&mut c, 256);
    assert_eq!(sounding(&c), "we");
    c.set(&odd);
    assert_eq!(sounding(&c), "owe");
    // All three slots busy and none silent: the selected one, which has not sounded yet, goes.
    c.set(&t[0]);
    assert_eq!(sounding(&c), "cwe");
    // Once it sounds a little it is the quietest still, and goes again.
    play(&mut c, 40);
    c.set(&odd);
    assert_eq!(sounding(&c), "owe");
}

#[test]
fn set_during_a_fade_changes_only_the_selected_layer() {
    let t = types();
    let mut c = chorus_with(SR, &t[0]);
    let (mut l, mut r) = (noise(95, 400, 0.5), noise(96, 400, 0.5));
    c.process_stereo(&mut l, &mut r, 0.5);
    c.set(&t[1]);
    c.process_stereo(&mut l[..150], &mut r[..300], 0.5);
    let mut knob = t[1];
    knob.depth_ms = 0.4;
    knob.rate_hz = 3.0;
    c.set(&knob);
    let layers = c.sweep.live_layers();
    assert_eq!(layers.len(), 2, "still fading");
    for (selected, s) in layers {
        let expected = if selected { knob } else { t[0] };
        assert_eq!(s, expected.clamped(), "selected: {selected}");
    }
}

#[test]
fn ensemble_at_its_widest_stays_inside_the_line() {
    let line = MAX_DELAY_MS * 0.001 * SR + 1.0;
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for base in [0.0, 3.0, 10.0, 20.0, 33.0, 40.0] {
        let mut s = ChorusSettings::ensemble();
        s.base_delay_ms = base;
        s.depth_ms = 100.0;
        // 40 Hz sweeps all phases; at 0.01 Hz the sweep stands where the clock starts it.
        for (rate, starts) in [(40.0, 1), (0.01, 40)] {
            for k in 0..starts {
                s.rate_hz = rate;
                let mut c = chorus_with(SR, &s);
                c.set_clock((starts > 1).then_some(Clock {
                    cycles: k as f64 / starts as f64,
                    cycles_per_frame: 0.01 / SR as f64,
                }));
                let x = noise(97, 256, 0.5);
                for _ in 0..if starts > 1 { 1 } else { 400 } {
                    let (mut l, mut r) = (x.clone(), x.clone());
                    c.process_stereo(&mut l, &mut r, 1.0);
                    let d = c.sweep.selected_delays();
                    for side in d {
                        for v in &side[..s.voicing.tap_count] {
                            lo = lo.min(*v);
                            hi = hi.max(*v);
                        }
                    }
                }
            }
        }
    }
    println!("delays read from {lo} to {hi} samples, the line holds up to {line}");
    assert!(lo >= 1.0 - 1e-3 && hi <= line + 1e-3);
}

/// Windows of `WINDOW` frames, from `LEAD` frames before a switch to `SPAN` after it.
const WINDOW: usize = 192;
const LEAD: usize = 480;
const SPAN: usize = 1920;

/// The power in each window around a switch from `from` to `to` (or none), over mono pink noise
/// of `seed`, the switch landing `phase` frames after a whole second.
fn window_powers(
    from: &ChorusSettings,
    to: Option<&ChorusSettings>,
    seed: u64,
    phase: usize,
) -> Vec<f64> {
    let at = 4_800 + phase;
    let n = at + SPAN;
    let x = pink(seed, n);
    let mut c = chorus_with(SR, from);
    let (mut wl, mut wr) = (vec![0.0; n], vec![0.0; n]);
    for (i, (xb, (lb, rb))) in x
        .chunks(100)
        .zip(wl.chunks_mut(100).zip(wr.chunks_mut(100)))
        .enumerate()
    {
        if let (Some(to), true) = (to, i * 100 <= at && at < (i + 1) * 100) {
            // Cut the block at the switch.
            let k = at - i * 100;
            let (lb, rb) = (&mut *lb, &mut *rb);
            c.render_wet(&xb[..k], &xb[..k], &mut lb[..k], &mut rb[..k]);
            c.set(to);
            c.render_wet(&xb[k..], &xb[k..], &mut lb[k..], &mut rb[k..]);
        } else {
            c.render_wet(xb, xb, lb, rb);
        }
    }
    (at - LEAD..at + SPAN - WINDOW + 1)
        .step_by(WINDOW)
        .map(|w| (power(&wl[w..w + WINDOW]) + power(&wr[w..w + WINDOW])) / 2.0)
        .collect()
}

/// The wet level of every window through the switch, against the steady levels of the two
/// Types over the same noise, for all six ordered pairs: the worst bump above the louder and
/// dip below the quieter steady level, in dB.
fn switch_level_extremes() -> (f64, f64) {
    let t = types();
    let runs: Vec<(u64, usize)> = (0..128).map(|k| (200 + k as u64, 13 * k)).collect();
    let mean = |s: &ChorusSettings, to: Option<&ChorusSettings>| -> Vec<f64> {
        let all: Vec<Vec<f64>> = runs
            .iter()
            .map(|&(seed, ph)| window_powers(s, to, seed, ph))
            .collect();
        (0..all[0].len())
            .map(|w| all.iter().map(|r| r[w]).sum::<f64>() / all.len() as f64)
            .collect()
    };
    let steady: Vec<Vec<f64>> = t.iter().map(|s| mean(s, None)).collect();
    let (mut bump, mut dip) = (f64::MIN, f64::MAX);
    for a in 0..3 {
        for b in (0..3).filter(|&b| b != a) {
            let through = mean(&t[a], Some(&t[b]));
            let (mut pair_bump, mut pair_dip) = (f64::MIN, f64::MAX);
            for w in 0..through.len() {
                let (hi, lo) = (
                    steady[a][w].max(steady[b][w]),
                    steady[a][w].min(steady[b][w]),
                );
                pair_bump = pair_bump.max(db(through[w], hi));
                pair_dip = pair_dip.min(db(through[w], lo));
            }
            println!("{a} -> {b}: bump {pair_bump:+.2} dB, dip {pair_dip:+.2} dB");
            bump = bump.max(pair_bump);
            dip = dip.min(pair_dip);
        }
    }
    println!("worst bump {bump:+.2} dB, worst dip {dip:+.2} dB");
    (bump, dip)
}

#[test]
fn the_wet_level_through_a_switch_stays_within_x_db() {
    // Linear gain law, over 128 noises: worst bump 0.00 dB, worst dip -1.38 dB (Classic <->
    // Ensemble, whose wets are coherent on mono noise); 256 noises gave -1.28 dB. The equal-power
    // sine law measured a bump of +1.49 dB (256 noises), so the linear law stays. The limit is
    // the worst deviation plus 0.5 dB.
    const X_DB: f64 = 1.9;
    let (bump, dip) = switch_level_extremes();
    assert!(bump < X_DB && dip > -X_DB, "bump {bump} dB, dip {dip} dB");
}
