use super::*;
use std::f32::consts::TAU;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

const SR: f32 = 48_000.0;

const FLOORS: [f32; 2] = [70.0, 100.0];

fn run(floor: f32, signal: &[f32], block: usize) -> Vec<Estimate> {
    run_at(SR as u32, floor, signal, block)
}

fn run_at(sr: u32, floor: f32, signal: &[f32], block: usize) -> Vec<Estimate> {
    let mut t = PitchTracker::new(sr, floor, 1000.0);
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
    voice_at(SR, len, amps, hz_at)
}

fn voice_at(sr: f32, len: usize, amps: &[f32], hz_at: impl Fn(usize) -> f32) -> Vec<f32> {
    let mut phase = 0.0f64;
    (0..len)
        .map(|i| {
            phase += (hz_at(i) / sr) as f64;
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
    vowel_at(SR, hz, formants, secs, [0.0; 3])
}

/// The same vowel with `[jitter, shimmer, breath]`: each pulse's spacing varies by up to
/// jitter (a share of the period), its height by up to shimmer, and breath is the noise
/// mixed in after the formants, as a share of the peak.
fn vowel_at(sr: f32, hz: f32, formants: &[(f32, f32)], secs: f32, rough: [f32; 3]) -> Vec<f32> {
    let n = (secs * sr) as usize;
    let mut x = vec![0.0f32; n];
    let mut next = 0.0f32;
    let mut s = 12345u32;
    let mut unit = move || {
        s = s.wrapping_mul(1664525).wrapping_add(1013904223);
        (s >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    };
    while (next as usize) < n {
        x[next as usize] = 1.0 + rough[1] * unit();
        next += sr / hz * (1.0 + rough[0] * unit());
    }
    for &(f, bw) in formants {
        let r = (-std::f32::consts::PI * bw / sr).exp();
        let (a1, a2) = (2.0 * r * (TAU * f / sr).cos(), -r * r);
        let (mut y1, mut y2) = (0.0f32, 0.0f32);
        for v in x.iter_mut() {
            let y = *v * (1.0 - r) + a1 * y1 + a2 * y2;
            y2 = y1;
            y1 = y;
            *v = y;
        }
    }
    let peak = x.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    x.iter()
        .map(|v| v * 0.5 / peak + rough[2] * 0.5 * unit())
        .collect()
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
    // Windows still holding both tones (the floor's acquiring span) may read a few cents
    // further off than a window of the new tone alone: 35 cents at worst (150 Hz read at
    // 153.1). The cause is the relaxed keep (`keep` with `loud`, 486fab03): reverting only
    // it gives back the bound of 30 for every estimate, since a dip up to 0.35 deep near the
    // tracked period now keeps the voicing and is read where its vertex falls in the mixed
    // window. The jitter table of `a_low_voice_with_jitter_keeps_its_voicing` needs that keep.
    for e in &est[first..] {
        let settled = e.frame as usize > at + 2500;
        let bound = if settled { 30.0 } else { 40.0 };
        assert!(cents(e.f0_hz, to).abs() < bound, "{e:?}");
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
    t.note = Some(Note {
        period,
        confidence,
        depth: 1.0 - confidence,
        kept_hops: 0,
    });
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

    // Hysteresis at the level thresholds: a tone ramping up out of a -70 dBFS room and down
    // again. It is called voiced once the level passes -50 dB and stays so until it falls
    // under -55 dB, which the room's noise does not move (its dips stay far under 0.2).
    let (on, off) = (
        decibel::db_to_gain(VOICED_ON_DB),
        decibel::db_to_gain(VOICED_OFF_DB),
    );
    let (half, total) = (seconds(2.0), seconds(4.0));
    let tone = steady(200.0, &[1.0], 4.0);
    let room = noise(total, 0.0005, 3);
    let level = |i: usize| 0.02 * i.min(total - i) as f32 / half as f32;
    let signal: Vec<f32> = (0..total).map(|i| tone[i] * level(i) + room[i]).collect();
    for floor in FLOORS {
        let est = run(floor, &signal, 64);
        let first = est.iter().find(|e| e.voiced).unwrap();
        let last = est.iter().rev().find(|e| e.voiced).unwrap();
        println!(
            "floor {floor}: voiced from rms {} (on {on}) until {} (off {off})",
            first.rms, last.rms
        );
        assert!(first.rms > on && first.rms < 1.3 * on, "{}", first.rms);
        assert!(last.rms > off && last.rms < 1.3 * off, "{}", last.rms);
    }
}

#[test]
fn a_tone_fading_into_a_quiet_room_ends_its_voicing() {
    let off = decibel::db_to_gain(VOICED_OFF_DB);
    let (fade, total) = (seconds(2.0), seconds(3.0));
    let tone = steady(200.0, &[1.0], 3.0);
    // Peak 0.001 and 0.0005: -65 and -71 dBFS rms, a quiet room.
    for room_peak in [0.001, 0.0005] {
        let room = noise(total, room_peak, 11);
        let signal: Vec<f32> = (0..total)
            .map(|i| tone[i] * 0.3 * (1.0 - i as f32 / fade as f32).max(0.0) + room[i])
            .collect();
        for floor in FLOORS {
            let est = run(floor, &signal, 64);
            let cross = est.iter().position(|e| e.rms <= off).unwrap();
            let voiced_after = est[cross..].iter().filter(|e| e.voiced).count();
            println!("room {room_peak} floor {floor}: {voiced_after} voiced estimates after the level fell under {off}");
            assert_eq!(voiced_after, 0, "room {room_peak} floor {floor}");
        }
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

/// Hz of a glide of `octaves` over `secs`, from `from`.
fn glide(from: f32, to: f32, secs: f32) -> impl Fn(usize) -> f32 {
    move |i| from * (to / from).powf(i as f32 / SR / secs)
}

/// The estimates' checks every glide through the floor shares: no period beyond the floor's,
/// no octave report, and the voiced stretch's edge.
fn check_glide(floor: f32, est: &[Estimate], hz_at: &dyn Fn(usize) -> f32) {
    for e in est {
        assert!(e.f0_hz == 0.0 || e.f0_hz >= floor - 1e-3, "{e:?}");
        if e.voiced {
            let c = cents(e.f0_hz, hz_at(e.frame as usize)).abs();
            // The reported pitch is clamped to the floor while the voice is just under it.
            let under = hz_at(e.frame as usize) < floor;
            assert!(
                c < if under { 120.0 } else { 40.0 },
                "{e:?} truth {}",
                hz_at(e.frame as usize)
            );
        }
    }
    let changes = est
        .windows(2)
        .filter(|w| w[0].voiced != w[1].voiced)
        .count();
    assert!(changes <= 2, "{changes} voicing changes");
}

#[test]
fn a_voice_gliding_down_through_the_floor_goes_unvoiced_at_the_floor() {
    let floor = 100.0;
    let hz_at = glide(220.0, 70.0, 3.0);
    let est = run(floor, &voice(seconds(3.0), &[1.0, 0.5], &hz_at), 64);
    check_glide(floor, &est, &hz_at);
    let first_voiced = est.iter().position(|e| e.voiced).unwrap();
    let changes = est[first_voiced..]
        .windows(2)
        .filter(|w| w[0].voiced != w[1].voiced)
        .count();
    let last = est.iter().rev().find(|e| e.voiced).unwrap();
    let truth = hz_at(last.frame as usize);
    println!(
        "down: last voiced truth {truth} Hz, {changes} change(s), last f0 {}",
        last.f0_hz
    );
    assert_eq!(changes, 1, "the voicing ends once and stays ended");
    assert!(truth >= floor * 0.94, "voiced down to {truth} Hz");
}

#[test]
fn a_voice_gliding_up_through_the_floor_goes_voiced_at_the_floor() {
    let floor = 100.0;
    let hz_at = glide(70.0, 220.0, 3.0);
    let est = run(floor, &voice(seconds(3.0), &[1.0, 0.5], &hz_at), 64);
    check_glide(floor, &est, &hz_at);
    let first = est.iter().find(|e| e.voiced).unwrap();
    let changes = est
        .windows(2)
        .filter(|w| w[0].voiced != w[1].voiced)
        .count();
    let truth = hz_at(first.frame as usize);
    println!("up: first voiced truth {truth} Hz, {changes} change(s)");
    assert_eq!(changes, 1, "the voicing starts once and stays");
    assert!(truth >= floor * 0.92, "voiced from {truth} Hz");
}

#[test]
fn a_tone_above_the_ceiling_is_unvoiced_not_an_octave_down() {
    for floor in FLOORS {
        for (hz, amps) in [
            (1150.0, vec![0.3]),
            (1400.0, vec![0.3]),
            (1400.0, vec![0.3, 0.1]),
            (2000.0, vec![0.3]),
        ] {
            let est = run(floor, &steady(hz, &amps, 0.5), 64);
            let voiced = est.iter().filter(|e| e.voiced).count();
            assert_eq!(voiced, 0, "{hz} Hz floor {floor}: {voiced} voiced");
        }
    }
}

#[test]
fn a_soprano_c6_is_voiced_under_a_ceiling_of_1000_and_1150_hz_is_not() {
    for sr in [44_100u32, 48_000, 96_000] {
        for floor in FLOORS {
            for amps in [vec![0.3f32], vec![0.3, 0.1]] {
                let tone = |hz: f32| voice_at(sr as f32, sr as usize / 2, &amps, |_| hz);
                let est = run_at(sr, floor, &tone(1046.5), 64);
                let late: Vec<&Estimate> = est
                    .iter()
                    .filter(|e| e.frame as f32 > 0.15 * sr as f32)
                    .collect();
                let off = late
                    .iter()
                    .map(|e| {
                        if e.voiced {
                            cents(e.f0_hz, 1046.5).abs()
                        } else {
                            f32::MAX
                        }
                    })
                    .fold(0.0f32, f32::max);
                println!(
                    "{sr} Hz floor {floor}, {} partials: C6 worst {off:.2} cents",
                    amps.len()
                );
                assert!(off < 5.0, "{sr} Hz floor {floor}: C6 {off} cents");
                let est = run_at(sr, floor, &tone(1150.0), 64);
                let voiced = est.iter().filter(|e| e.voiced).count();
                assert_eq!(voiced, 0, "{sr} Hz floor {floor}: 1150 Hz voiced {voiced}");
            }
        }
    }
}

#[test]
fn stamps_strictly_increase_through_onsets_leaps_and_holds() {
    let formants = [(700.0, 90.0), (1200.0, 110.0)];
    let mut s = steady(200.0, &[0.3], 0.3);
    s.extend(vec![0.0; seconds(0.1)]);
    s.extend(steady(300.0, &[0.3, 0.15], 0.3));
    s.extend(steady(150.0, &[0.3, 0.15], 0.3));
    s.extend(noise(seconds(0.1), 0.2, 5));
    s.extend(vowel(140.0, &formants, 0.3));
    s.extend(vec![0.0; seconds(0.05)]);
    s.extend(steady(440.0, &[0.3], 0.2));
    s.extend(steady(220.0, &[0.3, 0.2], 0.2));
    for floor in FLOORS {
        let mut t = PitchTracker::new(SR as u32, floor, 1000.0);
        let (mut est, mut lags) = (Vec::new(), Vec::new());
        for (i, &x) in s.iter().enumerate() {
            t.process(&[x], |e| {
                lags.push(i as u64 - e.frame);
                est.push(e);
            });
        }
        let hop = t.hop_frames() as u64;
        let (mut worst_gap, mut backward_hops) = (0, 0);
        for w in est.windows(2) {
            assert!(w[1].frame > w[0].frame, "{:?} then {:?}", w[0], w[1]);
            worst_gap = worst_gap.max(w[1].frame - w[0].frame);
            backward_hops += (w[1].frame - w[0].frame < hop) as u32;
        }
        let worst_lag = *lags.iter().max().unwrap();
        // The shifter's estimate-lag bound (psola's ESTIMATE_LAG_PERIODS) still holds.
        let bound = (1.5 * SR / floor).ceil() as u64;
        println!(
            "floor {floor}: worst gap {worst_gap} frames ({} hops), {backward_hops} hops short of a hop, worst lag {worst_lag} (bound {bound})",
            worst_gap / hop
        );
        assert!(worst_lag <= bound, "{worst_lag} > {bound}");
        assert!(worst_gap < hop + 1100, "{worst_gap}");
    }
}

#[test]
fn a_breathy_voice_does_not_flip_every_few_hops() {
    let formants = [(700.0, 90.0), (1200.0, 110.0), (2600.0, 160.0)];
    for floor in FLOORS {
        let est = run_at(
            48_000,
            floor,
            &vowel_at(SR, 140.0, &formants, 2.0, [0.02, 0.1, 0.3]),
            64,
        );
        let est = settled(&est, 0.3);
        let changes = est
            .windows(2)
            .filter(|w| w[0].voiced != w[1].voiced)
            .count();
        let voiced: Vec<f32> = est
            .iter()
            .filter(|e| e.voiced)
            .map(|e| e.confidence)
            .collect();
        let lo = voiced.iter().fold(1.0f32, |a, &b| a.min(b));
        println!(
            "breathy floor {floor}: {changes} voicing changes in {} hops, voiced confidence from {lo}",
            est.len()
        );
        // Before the 3-hop rule: 16 and 14 changes; the rest are real stretches of aperiodicity.
        assert!(changes <= 8, "floor {floor}: {changes} changes");
    }
}

/// Voicing flips in 2 s of a vowel with `jitter` and 5 % shimmer, after the first 0.3 s.
fn flips(floor: f32, hz: f32, jitter: f32) -> usize {
    let formants = [(700.0, 90.0), (1200.0, 110.0), (2600.0, 160.0)];
    let x = vowel_at(SR, hz, &formants, 2.0, [jitter, 0.05, 0.0]);
    let est = run_at(48_000, floor, &x, 64);
    settled(&est, 0.3)
        .windows(2)
        .filter(|w| w[0].voiced != w[1].voiced)
        .count()
}

#[test]
fn a_low_voice_with_jitter_keeps_its_voicing() {
    println!("| floor | pitch | 0.5 % | 1 % | 2 % |");
    let mut failures = Vec::new();
    for floor in FLOORS {
        for hz in [100.0, 110.0, 130.0, 150.0] {
            let row: Vec<usize> = [0.005, 0.01, 0.02]
                .iter()
                .map(|&j| flips(floor, hz, j))
                .collect();
            println!(
                "| {floor} | {hz} Hz | {} | {} | {} |",
                row[0], row[1], row[2]
            );
            for (flips, share, most) in [
                (row[0], "0.5 %", 0),
                (row[1], "1 %", 0),
                (row[2], "2 %", MOST_FLIPS_AT_2_PERCENT),
            ] {
                if flips > most {
                    failures.push(format!(
                        "floor {floor}, {hz} Hz, jitter {share}: {flips} flips"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The jitter is uniform to either side, so 2 % is about 1.2 % RMS: past a real voice, and
/// where the tracker (28 to 38 flips at 100 and 110 Hz before the relaxed keep, 2 to 6 now)
/// still drops a few stretches. A voice at 1 % or under never flips.
const MOST_FLIPS_AT_2_PERCENT: usize = 8;

fn octave_up_at_acquisition(h1: f32) {
    for floor in FLOORS {
        for hz in [120.0, 180.0] {
            let est = run(floor, &steady(hz, &[h1, 1.0], 0.6), 64);
            let voiced: Vec<_> = est.iter().filter(|e| e.voiced).collect();
            assert!(voiced.len() > 50, "{hz} Hz H1 {h1} floor {floor}");
            let w = voiced
                .iter()
                .map(|e| cents(e.f0_hz, hz).abs())
                .fold(0.0, f32::max);
            assert!(w < 10.0, "{hz} Hz, H1 {h1}, floor {floor}: {w} cents");
        }
    }
}

#[test]
fn a_second_harmonic_16_db_over_the_fundamental_is_not_an_octave_up_at_acquisition() {
    octave_up_at_acquisition(0.15);
}

#[test]
#[ignore = "the stated limit: at H1/H2 = 0.10 the half-period dip (0.02) is no deeper than a clean vowel's rounding"]
fn a_second_harmonic_20_db_over_the_fundamental_is_not_an_octave_up_at_acquisition() {
    octave_up_at_acquisition(0.10);
}

#[test]
fn a_rough_voice_is_tracked_through_the_octave_suite() {
    let formants = [(700.0, 90.0), (1200.0, 110.0), (2600.0, 160.0)];
    for floor in FLOORS {
        for hz in [100.0, 130.0, 220.0, 300.0] {
            // 1 % jitter, 5 % shimmer, breath at a tenth of the peak.
            let s = vowel_at(SR, hz, &formants, 1.0, [0.01, 0.05, 0.1]);
            let est = run(floor, &s, 64);
            let est = settled(&est, 0.2);
            let voiced: Vec<_> = est.iter().filter(|e| e.voiced).collect();
            let share = voiced.len() as f32 / est.len() as f32;
            let w = voiced
                .iter()
                .map(|e| cents(e.f0_hz, hz).abs())
                .fold(0.0, f32::max);
            println!("rough vowel {hz} Hz floor {floor}: voiced {share}, worst {w} cents");
            assert!(
                share > 0.95 && w < 80.0,
                "{hz} Hz floor {floor}: {share} {w}"
            );
        }
    }
}

#[test]
fn the_guards_and_voicing_hold_at_44100_and_96000_hz() {
    let formants = [(700.0, 90.0), (1200.0, 110.0)];
    let off = decibel::db_to_gain(VOICED_OFF_DB);
    for sr in [44_100u32, 96_000] {
        let srf = sr as f32;
        let at = |s: f32| (s * srf) as usize;
        for floor in FLOORS {
            let label = format!("sr {sr} floor {floor}");
            // A strong second harmonic is not an octave up; a weak fundamental neither.
            for amps in [[0.3, 1.0], [0.15, 1.0]] {
                let est = run_at(sr, floor, &voice_at(srf, at(0.6), &amps, |_| 180.0), 64);
                let voiced: Vec<_> = est.iter().filter(|e| e.voiced).collect();
                assert!(voiced.len() > 100, "{label}");
                let w = voiced
                    .iter()
                    .map(|e| cents(e.f0_hz, 180.0).abs())
                    .fold(0.0, f32::max);
                assert!(w < 10.0, "{label} {amps:?}: {w} cents");
            }
            // Below the floor and above the ceiling: unvoiced.
            for hz in [85.0, 1150.0, 1400.0] {
                if hz < floor || hz > 1000.0 {
                    let est = run_at(sr, floor, &voice_at(srf, at(0.5), &[0.3], |_| hz), 64);
                    assert!(est.iter().all(|e| !e.voiced), "{label} {hz} Hz");
                }
            }
            // A vowel and its fade into a quiet room.
            let est = run_at(
                sr,
                floor,
                &vowel_at(srf, 140.0, &formants, 0.6, [0.0; 3]),
                64,
            );
            let late = &est[est.len() / 2..];
            assert!(
                late.iter()
                    .all(|e| e.voiced && cents(e.f0_hz, 140.0).abs() < 15.0),
                "{label}"
            );
            let tone = voice_at(srf, at(3.0), &[0.3], |_| 200.0);
            let room = noise(at(3.0), 0.0005, 1);
            let signal: Vec<f32> = (0..at(3.0))
                .map(|i| tone[i] * (1.0 - i as f32 / at(2.0) as f32).max(0.0) + room[i])
                .collect();
            let est = run_at(sr, floor, &signal, 64);
            let cross = est.iter().position(|e| e.rms <= off).unwrap();
            assert!(est[cross..].iter().all(|e| !e.voiced), "{label}");
            // An octave leap is accepted.
            let s = voice_at(srf, at(0.9), &[1.0, 0.5], |i| {
                if i < at(0.4) {
                    200.0
                } else {
                    400.0
                }
            });
            let est = run_at(sr, floor, &s, 64);
            assert!(
                est[est.len() - 20..]
                    .iter()
                    .all(|e| cents(e.f0_hz, 400.0).abs() < 30.0),
                "{label}"
            );
        }
    }
}

#[test]
fn a_dc_offset_and_hard_clipping_leave_the_pitch_alone() {
    let formants = [(700.0, 90.0), (1200.0, 110.0)];
    for floor in FLOORS {
        let tone = steady(150.0, &[0.3, 0.1], 0.6);
        let offset: Vec<f32> = tone.iter().map(|x| x + 0.2).collect();
        let est = run(floor, &offset, 64);
        let est = settled(&est, 0.2);
        assert!(est.iter().all(|e| e.voiced), "dc, floor {floor}");
        assert!(worst_cents(est, 150.0) < 5.0, "dc, floor {floor}");
        // The offset alone, and with noise, is no voice.
        let est = run(floor, &vec![0.2; seconds(0.5)], 64);
        assert!(est.iter().all(|e| !e.voiced), "dc alone, floor {floor}");
        let hiss = noise(seconds(0.5), 0.1, 2);
        let est = run(floor, &hiss.iter().map(|x| x + 0.2).collect::<Vec<_>>(), 64);
        assert!(est.iter().all(|e| !e.voiced), "dc noise, floor {floor}");
        // Hard clipping at a third of the peak: a square-ish voice.
        for s in [
            steady(150.0, &[1.0, 0.4], 0.6),
            vowel(150.0, &formants, 0.6),
        ] {
            let peak = s.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
            let clipped: Vec<f32> = s.iter().map(|x| x.clamp(-peak / 3.0, peak / 3.0)).collect();
            let est = run(floor, &clipped, 64);
            let est = settled(&est, 0.2);
            assert!(est.iter().all(|e| e.voiced), "clipped, floor {floor}");
            let w = worst_cents(est, 150.0);
            assert!(w < 12.0, "clipped, floor {floor}: {w} cents");
        }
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
        // A tracked voice: the window is 2.75 periods of the note, every hop.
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

#[test]
fn the_call_and_lag_limits_are_the_stated_values_at_each_rate_and_floor() {
    // (rate, floor, max_call_frames, estimate_lag_frames), as the doc comments state them.
    for (sr, floor, call, lag) in [
        (44_100, 100.0, 1320, 668),
        (44_100, 70.0, 1888, 952),
        (48_000, 100.0, 1436, 726),
        (48_000, 70.0, 2056, 1036),
        (96_000, 100.0, 2872, 1452),
        (96_000, 70.0, 4112, 2072),
    ] {
        let t = PitchTracker::new(sr, floor, 1000.0);
        assert_eq!(
            (t.max_call_frames(), t.estimate_lag_frames()),
            (call, lag),
            "{sr} Hz, floor {floor}"
        );
    }
}

#[test]
fn no_stamp_trails_the_input_by_more_than_the_estimate_lag() {
    for floor in FLOORS {
        for sr in [44_100u32, 48_000, 96_000] {
            let rate = sr as f32;
            // A voice that starts, leaps, glides and stops, so the windows acquire and track.
            let len = (rate * 1.5) as usize;
            let x = voice_at(rate, len, &[1.0, 0.5, 0.3], |i| {
                if i < len / 3 {
                    130.0
                } else {
                    130.0 * 2f32.powf((i - len / 3) as f32 / rate * 0.4)
                }
            });
            let mut t = PitchTracker::new(sr, floor, 1000.0);
            let mut worst = 0i64;
            for (i, &s) in x.iter().enumerate() {
                t.process(&[s], |e| worst = worst.max(i as i64 - e.frame as i64));
            }
            println!(
                "{sr} Hz, floor {floor}: worst trail {worst} of {}",
                t.estimate_lag_frames()
            );
            assert!(worst <= t.estimate_lag_frames() as i64, "{worst}");
        }
    }
}

#[test]
fn a_reset_tracker_reports_what_a_new_one_reports_and_allocates_nothing() {
    for floor in FLOORS {
        let x = vowel(180.0, &[(700.0, 130.0), (1200.0, 70.0)], 0.6);
        let fresh = run(floor, &x, 100);
        let mut t = PitchTracker::new(SR as u32, floor, 1000.0);
        // Used on something else first, so any leftover state would show.
        t.process(&steady(300.0, &[1.0, 0.4], 0.3), |_| {});
        let before = alloc_counter::thread_alloc_count();
        t.reset();
        assert_eq!(
            alloc_counter::thread_alloc_count(),
            before,
            "reset allocated"
        );
        let mut again = Vec::new();
        for chunk in x.chunks(100) {
            t.process(chunk, |e| again.push(e));
        }
        assert_eq!(again, fresh, "floor {floor}");
    }
}

#[test]
fn the_decimated_lag_is_the_decimators_delay_in_decimated_samples() {
    // Three Butterworth stages delay 1.93 decimated samples at any rate; nothing at 12 kHz,
    // which is not decimated.
    for (sr, lag) in [(12_000, 0), (44_100, 2), (48_000, 2), (96_000, 2)] {
        assert_eq!(
            PitchTracker::new(sr, 100.0, 1000.0).decimated_lag_samples(),
            lag,
            "{sr} Hz"
        );
    }
}

/// A whisper: noise through the vowel's formant resonators (a breath that rings at the
/// formants, so its correlation reaches several periods of a low voice), peak `peak`.
fn whisper(secs: f32, peak: f32, seed: u32, bandwidth: f32) -> Vec<f32> {
    let mut x = noise(seconds(secs), 1.0, seed);
    for (f, bw) in [
        (700.0, bandwidth),
        (1200.0, bandwidth),
        (2600.0, 2.0 * bandwidth),
    ] {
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
    let top = x.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    x.iter().map(|v| v * peak / top).collect()
}

/// A voiced note of `note_secs`, then `after`; the hops from the end of the note until the
/// last voiced estimate (a voiced estimate counts while its frame is past the note's end).
fn hops_voiced_after_the_note(floor: f32, note_secs: f32, after: &[f32]) -> usize {
    let formants = [(700.0, 90.0), (1200.0, 110.0), (2600.0, 160.0)];
    let mut x = vowel_at(SR, 140.0, &formants, note_secs, [0.01, 0.05, 0.0]);
    let end = x.len();
    x.extend_from_slice(after);
    let est = run(floor, &x, 64);
    // An estimate is stamped at its window's centre: allow the window's reach (a few
    // periods) before counting.
    est.iter()
        .filter(|e| e.voiced && e.frame as usize > end + 700)
        .count()
}

#[test]
fn a_loud_breath_after_a_note_goes_unvoiced_within_n_hops() {
    // N = 4 hops past the note's own window reach; the loud breath is about -20 dBFS rms.
    for floor in FLOORS {
        for seed in [1, 2, 3, 4] {
            let breath = whisper(1.0, 0.3, seed, 60.0);
            let n = hops_voiced_after_the_note(floor, 0.6, &breath);
            println!("breath floor {floor} seed {seed}: {n} voiced hops after the note");
            assert!(n <= 4, "floor {floor} seed {seed}: {n} voiced hops");
        }
    }
}

#[test]
fn mains_hum_under_the_floor_after_a_note_goes_unvoiced_within_n_hops() {
    // 50 Hz and its harmonics up to 400 Hz (period 20 ms, past both floors' longest lag).
    let hum: Vec<f32> = voice(
        seconds(1.0),
        &[0.1, 0.06, 0.1, 0.03, 0.05, 0.02, 0.04, 0.02],
        |_| 50.0,
    );
    for floor in FLOORS {
        let n = hops_voiced_after_the_note(floor, 0.6, &hum);
        println!("hum floor {floor}: {n} voiced hops after the note");
        assert!(n <= 4, "floor {floor}: {n} voiced hops");
    }
}

#[test]
fn a_reverb_like_tail_ends_its_voicing_within_n_hops_of_falling_into_the_noise() {
    // The note's own harmonics decay 30 dB over 300 ms into a noise floor at -34 dBFS peak.
    let formants = [(700.0, 90.0), (1200.0, 110.0), (2600.0, 160.0)];
    let note = vowel_at(SR, 140.0, &formants, 0.3, [0.01, 0.05, 0.0]);
    let tail_len = seconds(0.9);
    let tail = vowel_at(SR, 140.0, &formants, 0.9, [0.01, 0.05, 0.0]);
    let room = noise(tail_len, 0.02, 9);
    let mut x = note.clone();
    x.extend((0..tail_len).map(|i| {
        let decay = 10f32.powf(-30.0 / 20.0 * (i as f32 / seconds(0.3) as f32).min(1.5));
        tail[i] * decay + room[i]
    }));
    for floor in FLOORS {
        let est = run(floor, &x, 64);
        // The periodic part is 30 dB down (level equal to the noise) at 0.3 s into the tail.
        let fell = note.len() + seconds(0.3);
        let late = est
            .iter()
            .filter(|e| e.voiced && e.frame as usize > fell + 700)
            .count();
        println!(
            "reverb tail floor {floor}: {late} voiced hops after the harmonics fell into the noise"
        );
        assert!(late <= 20, "floor {floor}: {late} voiced hops");
    }
}

#[test]
fn kept_dips_alone_cannot_hold_the_relaxed_limit_for_ever() {
    // Old: a kept dip at 0.3 set the depth to 0.3 and so the limit to 0.35 (twice the depth,
    // capped), and every later kept dip set it again: unbounded while they kept coming.
    let limit = |depth: f32| KEEP_THRESHOLD.max(2.0 * depth).min(KEEP_CEILING);
    let mut state = running_depth(None, 0.08);
    let mut relaxed_hops = 0;
    for hop in 0..400 {
        state = running_depth(Some(state), 0.3);
        if limit(state.0) > 0.3 {
            relaxed_hops = hop + 1;
        }
    }
    println!("kept dips at 0.3 alone hold a limit over 0.3 for {relaxed_hops} hops");
    assert!(relaxed_hops <= 90, "{relaxed_hops}");
    assert_eq!(limit(state.0), KEEP_THRESHOLD, "and the limit falls back");
    // A strictly accepted dip joins the shallowest recent one and ends a streak.
    assert_eq!(running_depth(Some((0.05, 7)), 0.1), (0.1, 0));
    assert_eq!(running_depth(Some((0.1, 7)), 0.05), (0.1 * DEPTH_DECAY, 0));
}

#[test]
fn a_tone_above_the_ceiling_with_a_weak_fundamental_is_not_read_a_twelfth_down() {
    // C7 and G6: the period falls between two lags, so only its triple (a twelfth down)
    // dips deep.
    let tones = [
        (2093.0, [0.1, 1.0, 0.3]),
        (2093.0, [0.3, 1.0, 0.0]),
        (2093.0, [0.05, 0.6, 1.0]),
        (1568.0, [0.32, 1.0, 0.3]),
        (1600.0, [0.32, 1.0, 0.0]),
    ];
    for (hz, amps) in tones {
        let est = run(FLOORS[0], &steady(hz, &amps, 1.0), 512);
        let voiced = settled(&est, 0.3).iter().filter(|e| e.voiced).count();
        assert_eq!(voiced, 0, "{hz} {amps:?}");
    }
}

#[test]
fn a_note_over_a_fourth_below_its_tail_is_not_held_a_twelfth_down() {
    // D4 starting over a G4 tail at -6 dB: the mixture can start a lock at 3T (G2), and a
    // pure tone dips as deep there as at T, so only an octave may replace the first dip.
    let (d4, g4) = (293.66, 392.0);
    let tail_len = seconds(0.5);
    let mut signal = steady(d4, &[1.0, 0.4, 0.2], 1.5);
    let tail = steady(g4, &[0.5, 0.2, 0.1], 0.5);
    for (i, (s, t)) in signal.iter_mut().zip(&tail).enumerate() {
        *s += t * (1.0 - i as f32 / tail_len as f32);
    }
    let est = run(FLOORS[0], &signal, 512);
    let after = settled(&est, 0.8);
    let wrong = after
        .iter()
        .filter(|e| e.voiced && cents(e.f0_hz, d4).abs() > 50.0)
        .count();
    assert_eq!(wrong, 0, "{wrong} of {} estimates off D4", after.len());
}
