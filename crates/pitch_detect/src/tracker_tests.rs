use super::*;
use std::f32::consts::TAU;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

const SR: f32 = 48_000.0;
const FLOORS: [f32; 2] = [70.0, 100.0];

fn run(floor: f32, signal: &[f32], block: usize) -> Vec<Estimate> {
    let mut t = PitchTracker::new(SR as u32, floor, 1000.0);
    let mut out = Vec::new();
    for chunk in signal.chunks(block) {
        t.process(chunk, |e| out.push(e));
    }
    out
}

fn cents(f: f32, reference: f32) -> f32 {
    1200.0 * (f / reference).log2()
}

fn seconds(s: f32) -> usize {
    (s * SR) as usize
}

/// Partials of a fundamental following `hz_at(sample)`, phase integrated.
fn voice(len: usize, amps: &[f32], hz_at: impl Fn(usize) -> f32) -> Vec<f32> {
    let mut phase = 0.0f64;
    (0..len)
        .map(|i| {
            phase += (hz_at(i) / SR) as f64;
            let p = phase.fract() as f32 * TAU;
            amps.iter()
                .enumerate()
                .map(|(h, a)| a * (p * (h + 1) as f32).sin())
                .sum()
        })
        .collect()
}

fn steady(hz: f32, amps: &[f32], secs: f32) -> Vec<f32> {
    voice(seconds(secs), amps, |_| hz)
}

fn noise(len: usize, amp: f32, mut s: u32) -> Vec<f32> {
    (0..len)
        .map(|_| {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            ((s >> 8) as f32 / (1u32 << 23) as f32 - 1.0) * amp
        })
        .collect()
}

/// A pulse train through two-pole formant resonators: a glottal-style vowel.
fn vowel(hz: f32, formants: &[(f32, f32)], secs: f32) -> Vec<f32> {
    let n = seconds(secs);
    let mut x = vec![0.0f32; n];
    let mut next = 0.0f32;
    while (next as usize) < n {
        x[next as usize] = 1.0;
        next += SR / hz;
    }
    for &(f, bw) in formants {
        let r = (-std::f32::consts::PI * bw / SR).exp();
        let (a1, a2) = (2.0 * r * (TAU * f / SR).cos(), -r * r);
        let (mut y1, mut y2) = (0.0f32, 0.0f32);
        for v in x.iter_mut() {
            let y = *v * (1.0 - r) + a1 * y1 + a2 * y2;
            y2 = y1;
            y1 = y;
            *v = y;
        }
    }
    let peak = x.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    x.iter().map(|v| v * 0.5 / peak).collect()
}

fn settled(est: &[Estimate], after_secs: f32) -> &[Estimate] {
    let from = est
        .iter()
        .position(|e| e.frame as f32 > after_secs * SR)
        .unwrap();
    &est[from..]
}

fn worst_cents(est: &[Estimate], hz: f32) -> f32 {
    est.iter()
        .map(|e| cents(e.f0_hz, hz).abs())
        .fold(0.0, f32::max)
}

#[test]
fn sines_from_the_floor_to_1000_hz_are_tracked_within_5_cents() {
    let mut worst = 0.0f32;
    for floor in FLOORS {
        for hz in [
            70.0, 100.0, 110.0, 150.0, 220.0, 330.0, 440.0, 660.0, 880.0, 1000.0,
        ] {
            if hz < floor {
                continue;
            }
            let est = run(floor, &voice(seconds(0.5), &[0.3], |_| hz), 64);
            let est = settled(&est, 0.2);
            assert!(est.iter().all(|e| e.voiced), "{hz} Hz, floor {floor}");
            let w = worst_cents(est, hz);
            assert!(w < 5.0, "{hz} Hz, floor {floor}: {w} cents");
            worst = worst.max(w);
        }
    }
    println!("worst sine error: {worst} cents");
}

#[test]
fn a_glottal_pulse_vowel_is_tracked() {
    let formants = [(700.0, 90.0), (1200.0, 110.0), (2600.0, 160.0)];
    for floor in FLOORS {
        for hz in [100.0, 130.0, 220.0, 300.0] {
            let est = run(floor, &vowel(hz, &formants, 0.6), 64);
            let est = settled(&est, 0.2);
            assert!(est.iter().all(|e| e.voiced), "{hz} Hz, floor {floor}");
            let w = worst_cents(est, hz);
            assert!(w < 12.0, "{hz} Hz, floor {floor}: {w} cents");
            println!("vowel {hz} Hz floor {floor}: worst {w} cents");
        }
    }
}

#[test]
fn a_strong_second_harmonic_is_not_an_octave_up() {
    for floor in FLOORS {
        for amps in [[0.5, 1.0], [0.3, 1.0]] {
            let est = run(floor, &steady(180.0, &amps, 0.6), 64);
            let w = worst_cents(settled(&est, 0.2), 180.0);
            assert!(w < 10.0, "{amps:?} floor {floor}: {w} cents");
        }
    }
}

#[test]
fn a_missing_fundamental_is_tracked_at_the_fundamental() {
    for floor in FLOORS {
        let est = run(floor, &steady(150.0, &[0.0, 1.0, 0.8, 0.6, 0.4], 0.6), 64);
        let est = settled(&est, 0.2);
        assert!(est.iter().all(|e| e.voiced), "floor {floor}");
        let w = worst_cents(est, 150.0);
        assert!(w < 10.0, "floor {floor}: {w} cents");
    }
}

#[test]
fn a_male_vowel_with_a_dominant_second_harmonic() {
    for floor in FLOORS {
        let est = run(floor, &steady(110.0, &[0.35, 1.0, 0.4, 0.2, 0.1], 0.6), 64);
        let w = worst_cents(settled(&est, 0.2), 110.0);
        assert!(w < 10.0, "floor {floor}: {w} cents");
    }
}

#[test]
fn a_soprano_with_vibrato_at_900_hz() {
    let vib = |i: usize| 900.0 * (50.0 / 1200.0 * (TAU * 6.0 * i as f32 / SR).sin()).exp2();
    let signal = voice(seconds(1.0), &[1.0, 0.5, 0.3], vib);
    for floor in FLOORS {
        let est = run(floor, &signal, 64);
        let est = settled(&est, 0.2);
        let (mut worst, mut lo, mut hi) = (0.0f32, f32::MAX, f32::MIN);
        for e in est {
            assert!(e.voiced);
            let c = cents(e.f0_hz, 900.0);
            let truth = cents(vib(e.frame as usize), 900.0);
            worst = worst.max((c - truth).abs());
            lo = lo.min(c);
            hi = hi.max(c);
        }
        println!("vibrato floor {floor}: worst {worst} cents off the true pitch, swing {lo}..{hi}");
        assert!(worst < 8.0, "{worst}");
        assert!(lo < -40.0 && hi > 40.0, "{lo}..{hi}");
    }
}

/// Octaves at the first estimate that reads the new note, in hops after the tone changed.
fn leap(from: f32, to: f32) -> (f32, f32) {
    let at = seconds(0.4);
    let signal = voice(
        seconds(0.9),
        &[1.0, 0.5],
        |i| if i < at { from } else { to },
    );
    let est = run(70.0, &signal, 64);
    let first = est
        .iter()
        .position(|e| e.frame as usize > at && cents(e.f0_hz, to).abs() < 30.0)
        .unwrap();
    for e in &est[first..] {
        assert!(cents(e.f0_hz, to).abs() < 30.0, "{e:?}");
    }
    // Stamps within a span of the leap are of windows holding both tones.
    for e in est.iter().filter(|e| e.frame as usize + 2000 <= at) {
        assert!(cents(e.f0_hz, from).abs() < 30.0 || !e.voiced, "{e:?}");
    }
    let hop = 128.0;
    let late = est[first].frame as f32 - at as f32;
    (late / hop, est[first].frame as f32 / SR)
}

#[test]
fn a_real_octave_leap_is_accepted_within_8_hops() {
    // The estimate is stamped at its span's centre, so a leap shows up half a span late
    // even with no guard in the way; the guards add at most 8 hops of waiting.
    for (from, to) in [
        (200.0, 400.0),
        (400.0, 200.0),
        (150.0, 300.0),
        (300.0, 150.0),
    ] {
        let (hops, _) = leap(from, to);
        println!("leap {from} -> {to}: first new estimate stamped {hops} hops after the leap");
        assert!(hops < 8.0 + 3.0 * 48_000.0 / from / 128.0, "{hops}");
    }
}

fn tracker_on(period: f32, confidence: f32) -> PitchTracker {
    let mut t = PitchTracker::new(SR as u32, 70.0, 1000.0);
    t.voiced = true;
    t.note = Some(Note { period, confidence });
    t
}

#[test]
fn a_one_hop_octave_slip_never_reaches_the_estimates() {
    let mut t = tracker_on(60.0, 0.98);
    // The first dip is at half the period for one hop; no dip at the period itself.
    let (p, _, held) = t.guard(
        &[Dip {
            period: 30.1,
            depth: 0.05,
        }],
        t.note,
    );
    assert!(held && (p - 60.2).abs() < 0.5, "{p}");
    // And with a dip at the period as deep as the slip: continuity picks it.
    let (p, _, _) = t.guard(
        &[
            Dip {
                period: 30.0,
                depth: 0.05,
            },
            Dip {
                period: 60.0,
                depth: 0.06,
            },
        ],
        t.note,
    );
    assert!((p - 60.0).abs() < 0.5, "{p}");
    // A downward slip is moved up the same way.
    let (p, _, _) = t.guard(
        &[Dip {
            period: 119.0,
            depth: 0.05,
        }],
        t.note,
    );
    assert!((p - 59.5).abs() < 0.5, "{p}");
}

#[test]
fn an_octave_jump_waits_4_hops_when_confident_and_8_when_not() {
    for (depth, hops) in [(0.02, 4), (0.09, 8)] {
        let mut t = tracker_on(60.0, 0.98);
        let mut seen = 0;
        loop {
            seen += 1;
            let (p, _, held) = t.guard(
                &[Dip {
                    period: 30.0,
                    depth,
                }],
                t.note,
            );
            if !held {
                assert!((p - 30.0).abs() < 0.1);
                break;
            }
            assert!((p - 60.0).abs() < 0.5, "{p}");
            assert!(seen < 20);
        }
        assert_eq!(seen, hops, "depth {depth}");
    }
}

#[test]
fn a_voice_below_the_floor_is_left_alone() {
    let formants = [(700.0, 90.0), (1200.0, 110.0)];
    for hz in [80.0, 90.0] {
        let signals = [
            steady(hz, &[1.0], 0.6),
            steady(hz, &[0.4, 1.0], 0.6),
            steady(hz, &[0.3, 1.0, 0.2], 0.6),
            vowel(hz, &formants, 0.6),
        ];
        for (k, s) in signals.iter().enumerate() {
            let est = run(100.0, s, 64);
            assert!(
                est.iter().all(|e| !e.voiced && e.f0_hz == 0.0),
                "{hz} Hz signal {k}"
            );
        }
    }
    // The same vowel is a normal voice for the lower floor.
    let est = run(70.0, &vowel(80.0, &formants, 0.6), 64);
    assert!(settled(&est, 0.3).iter().all(|e| e.voiced));
}

#[test]
fn noise_and_silence_are_unvoiced() {
    for floor in FLOORS {
        for amp in [0.01, 0.3, 1.0] {
            let est = run(floor, &noise(seconds(1.0), amp, 7), 64);
            assert!(
                !est.is_empty() && est.iter().all(|e| !e.voiced),
                "noise {amp}"
            );
        }
        let est = run(floor, &vec![0.0; seconds(0.5)], 64);
        assert!(est
            .iter()
            .all(|e| !e.voiced && e.f0_hz == 0.0 && e.rms == 0.0));
    }
}

/// A tone 0.3 s long, then `after`.
fn tone_then(after: Vec<f32>) -> Vec<f32> {
    let mut s = steady(200.0, &[0.3], 0.3);
    s.extend(after);
    s
}

#[test]
fn voicing_has_hysteresis_and_holds_20_ms() {
    // Hold: after the tone ends, the last pitch is still reported for 20 ms.
    let est = run(70.0, &tone_then(vec![0.0; seconds(0.3)]), 64);
    let off = est
        .iter()
        .position(|e| !e.voiced && e.frame > 5000)
        .unwrap();
    let last_voiced = est[off - 1];
    assert!(last_voiced.voiced);
    let held: Vec<_> = est[off..].iter().take_while(|e| e.f0_hz > 0.0).collect();
    let span_ms = (held.last().unwrap().frame - last_voiced.frame) as f32 * 1000.0 / SR;
    println!("held {} hops, {span_ms} ms", held.len());
    assert!((17.0..=20.0).contains(&span_ms), "{span_ms}");
    assert!(held
        .iter()
        .all(|e| e.f0_hz == last_voiced.f0_hz && e.confidence < 0.9));
    assert!(est[off + held.len()..]
        .iter()
        .all(|e| e.f0_hz == 0.0 && !e.voiced));

    // Hysteresis: a tone fading in out of steady noise is called voiced at a higher level
    // than the one at which it stops being voiced on the way out.
    for seed in 1..5 {
        let (half, total) = (seconds(2.0), seconds(4.0));
        let tone = steady(200.0, &[1.0], 4.0);
        let hiss = noise(total, 0.3, seed);
        let level = |i: usize| 0.6 * i.min(total - i) as f32 / half as f32;
        let signal: Vec<f32> = (0..total).map(|i| tone[i] * level(i) + hiss[i]).collect();
        let est = run(70.0, &signal, 64);
        let on = level(est.iter().find(|e| e.voiced).unwrap().frame as usize);
        let out = level(est.iter().rev().find(|e| e.voiced).unwrap().frame as usize);
        println!("seed {seed}: voiced from tone level {on}, until {out}");
        assert!(out < on * 0.97, "{out} {on}");
    }
}

#[test]
fn the_first_estimate_comes_within_three_floor_periods_and_a_hop_of_a_voiced_onset() {
    let onset = seconds(0.2);
    for floor in FLOORS {
        let mut signal = vec![0.0; onset];
        signal.extend(steady(floor * 1.05, &[0.3, 0.2], 0.5));
        let mut t = PitchTracker::new(SR as u32, floor, 1000.0);
        let mut arrival = None;
        for (i, &x) in signal.iter().enumerate() {
            t.process(&[x], |e| {
                if e.voiced && arrival.is_none() {
                    arrival = Some(i + 1);
                }
            });
        }
        let ms = (arrival.unwrap() - onset) as f32 * 1000.0 / SR;
        let bound = 3000.0 / floor + 128.0 * 1000.0 / SR;
        println!("floor {floor}: first voiced estimate {ms} ms after the onset (bound {bound})");
        assert!(ms <= bound, "{ms} > {bound}");
    }
}

#[test]
fn the_stamp_is_the_windows_centre() {
    // A glide of one semitone per 100 ms: an estimate stamped at its window's centre
    // equals the glide's pitch at that frame; a stamp off by a hop would be off by 2.7 cents.
    let hz_at = |i: usize| 200.0 * (i as f32 / SR / 0.1 / 12.0).exp2();
    let signal = voice(seconds(0.8), &[1.0, 0.4], hz_at);
    for floor in FLOORS {
        let est = run(floor, &signal, 64);
        let est = settled(&est, 0.2);
        let (mut mean, mut worst) = (0.0f32, 0.0f32);
        for e in est {
            let err = cents(e.f0_hz, hz_at(e.frame as usize));
            mean += err / est.len() as f32;
            worst = worst.max(err.abs());
        }
        println!("glide floor {floor}: mean {mean} cents, worst {worst} cents");
        assert!(mean.abs() < 1.0 && worst < 2.0, "{mean} {worst}");
    }
}

#[test]
fn whole_and_cut_every_53_and_every_1_frames_give_identical_estimates() {
    let mut s = vowel(140.0, &[(700.0, 90.0), (1200.0, 110.0)], 0.4);
    s.extend(noise(seconds(0.1), 0.2, 5));
    s.extend(steady(330.0, &[0.3, 0.1], 0.3));
    s.extend(vec![0.0; seconds(0.1)]);
    for floor in FLOORS {
        let whole = run(floor, &s, s.len());
        assert!(whole.len() > 100);
        assert_eq!(whole, run(floor, &s, 53));
        assert_eq!(whole, run(floor, &s, 1));
    }
}

#[test]
fn process_never_allocates() {
    for sr in [44_100u32, 48_000, 96_000] {
        let mut t = PitchTracker::new(sr, 70.0, 1000.0);
        let mut s = steady(150.0, &[0.3, 0.2], 1.0);
        s.extend(noise(seconds(0.3), 0.2, 9));
        s.extend(steady(600.0, &[0.3], 0.5));
        t.process(&s[..1000], |_| {});
        let mut n = 0;
        let before = alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
        for chunk in s[1000..].chunks(64) {
            t.process(chunk, |_| n += 1);
        }
        let after = alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
        assert!(n > 100);
        assert_eq!(before, after, "sample rate {sr}");
    }
}

#[test]
fn other_sample_rates_keep_the_hop_time_and_the_pitch() {
    for sr in [44_100u32, 96_000] {
        let s: Vec<f32> = (0..sr as usize / 2)
            .map(|i| 0.3 * (TAU * 220.0 * i as f32 / sr as f32).sin())
            .collect();
        let mut t = PitchTracker::new(sr, 70.0, 1000.0);
        let mut est = Vec::new();
        t.process(&s, |e| est.push(e));
        let ms = t.hop_frames() as f32 * 1000.0 / sr as f32;
        assert!((ms - 2.67).abs() < 0.1, "{sr}: hop {ms} ms");
        assert!(est[est.len() / 2..]
            .iter()
            .all(|e| cents(e.f0_hz, 220.0).abs() < 5.0));
    }
}

#[test]
#[ignore = "prints the cost of one hop"]
fn bench_one_hop() {
    for floor in FLOORS {
        let s = steady(floor * 1.5, &[0.3, 0.2, 0.1], 2.0);
        let mut t = PitchTracker::new(SR as u32, floor, 1000.0);
        t.process(&s[..seconds(0.5)], |_| {});
        // Acquiring: the widest window, every hop (the worst case).
        let mut worst = 0.0f64;
        let mut total = 0.0f64;
        let mut hops = 0;
        for _ in 0..20 {
            let mut t = PitchTracker::new(SR as u32, floor, 1000.0);
            t.process(&s[..seconds(0.3)], |_| {});
            let rest = &s[seconds(0.3)..];
            for chunk in rest.chunks(128) {
                let start = std::time::Instant::now();
                t.process(chunk, |_| {});
                let ns = start.elapsed().as_nanos() as f64;
                worst = worst.max(ns);
                total += ns;
                hops += 1;
            }
        }
        let mean = total / hops as f64;
        println!(
            "floor {floor}: mean {mean:.0} ns per 128 frames, worst {worst:.0} ns = {:.1} % of a 64-frame block's {:.0} us (mean {:.2} %)",
            worst / 13_333.0,
            1333.3,
            mean / 13_333.0
        );
    }
}
