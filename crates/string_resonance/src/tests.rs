use super::*;
use crate::tuning::{self, LANES};

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

const RATES: [f32; 3] = [44_100.0, 48_000.0, 96_000.0];

fn et() -> [f32; KEYS] {
    equal_temperament(440.0)
}

fn bank(sample_rate: f32) -> Bank {
    Bank::new(sample_rate, &et())
}

/// Every string free: pedal down.
fn all_free(bank: &mut Bank) {
    for key in 0..KEYS {
        bank.set_damped(key, 0.0);
    }
}

/// Every string skipped but `key`, so one string's answer can be heard alone.
fn only(bank: &mut Bank, key: usize) {
    for k in 0..KEYS {
        bank.set_skip(k, k != key);
    }
}

fn tone(hz: f64, sample_rate: f32, frames: usize, amp: f32) -> Vec<f32> {
    (0..frames)
        .map(|n| amp * (std::f64::consts::TAU * hz * n as f64 / sample_rate as f64).sin() as f32)
        .collect()
}

fn render(bank: &mut Bank, input: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let mut l = vec![0.0; input.len()];
    let mut r = vec![0.0; input.len()];
    bank.process(input, &mut l, &mut r);
    (l, r)
}

fn noise(seed: u64, frames: usize, amp: f32) -> Vec<f32> {
    let mut rng = xorshift::XorShift64Star::new(seed);
    (0..frames)
        .map(|_| amp * rng.next_bipolar() as f32)
        .collect()
}

fn lane_hz(key: usize, lane: usize) -> f64 {
    tuning::string_lanes(key, et()[key] as f64)[lane].hz
}

fn lanes_used(key: usize) -> usize {
    tuning::string_lanes(key, 100.0)
        .iter()
        .filter(|l| l.weight > 0.0)
        .count()
}

/// Rings one slot down from 1.0 with its damper at `damped` and returns its measured T60 in
/// seconds: the level at 0.1 and 0.5 of the expected T60 gives the slope.
fn ring_down(sample_rate: f32, key: usize, lane: usize, damped: f32, expected_t60: f64) -> f64 {
    let mut b = bank(sample_rate);
    b.set_damped(key, damped);
    b.strings.excite(key, lane, 1.0);
    let zeros = [0.0f32; 32];
    let (mut l, mut r) = ([0.0f32; 32], [0.0f32; 32]);
    let chunks_at = |secs: f64| (secs * sample_rate as f64 / 32.0).round() as usize;
    let (c1, c2) = (chunks_at(0.1 * expected_t60), chunks_at(0.5 * expected_t60));
    let (mut m1, mut m2) = (0.0f64, 0.0f64);
    for c in 1..=c2 {
        b.process(&zeros, &mut l, &mut r);
        let (x, y) = b.strings.slot(key, lane);
        if c == c1 {
            m1 = (x as f64).hypot(y as f64);
        }
        m2 = (x as f64).hypot(y as f64);
    }
    let secs = (c2 - c1) as f64 * 32.0 / sample_rate as f64;
    60.0 * secs / (20.0 * (m1 / m2).log10())
}

#[test]
fn every_resonators_t60_and_frequency_match_their_settings_at_every_sample_rate() {
    for &sr in &RATES {
        for key in [0, 5, 11, 12, 40, 70, 87] {
            let specs = tuning::string_lanes(key, et()[key] as f64);
            for lane in (0..LANES).filter(|&k| specs[k].weight > 0.0) {
                let expected = tuning::undamped_t60(key) * specs[lane].t60_mult;
                let t60 = ring_down(sr, key, lane, 0.0, expected);
                assert!(
                    (t60 / expected - 1.0).abs() < 0.02,
                    "sr {sr} key {key} lane {lane}: T60 {t60} vs {expected}"
                );
                let mut b = bank(sr);
                b.set_damped(key, 0.0);
                b.strings.excite(key, lane, 1.0);
                let hz = phase_hz(&mut b, key, lane, sr, 2000);
                assert!(
                    (hz / specs[lane].hz - 1.0).abs() < 1e-3,
                    "sr {sr} key {key} lane {lane}: {hz} Hz vs {}",
                    specs[lane].hz
                );
            }
        }
    }
}

/// Frequency of one slot from its phase advance per frame over `frames` frames.
fn phase_hz(b: &mut Bank, key: usize, lane: usize, sr: f32, frames: usize) -> f64 {
    let mut turn = 0.0;
    let (zero, mut l, mut r) = ([0.0f32], [0.0f32], [0.0f32]);
    let mut z = (1.0f64, 0.0f64);
    for _ in 0..frames {
        b.process(&zero, &mut l, &mut r);
        let (x, y) = b.strings.slot(key, lane);
        let n = (x as f64, y as f64);
        turn += (n.1 * z.0 - n.0 * z.1).atan2(n.0 * z.0 + n.1 * z.1);
        z = n;
    }
    turn / frames as f64 * sr as f64 / std::f64::consts::TAU
}

#[test]
fn a_pair_beats_at_its_detune_at_every_sample_rate() {
    for &sr in &RATES {
        for key in [30, 75, 87] {
            let f0 = et()[key] as f64;
            let cents = tuning::pair_separation_cents(key);
            let expected = f0 * (2f64.powf(cents / 1200.0) - 1.0);
            let mut b = bank(sr);
            b.set_damped(key, 0.0);
            b.strings.excite(key, 0, 1.0);
            b.strings.excite(key, 1, 1.0);
            let first = phase_hz(&mut b, key, 0, sr, 4000);
            let mut b2 = bank(sr);
            b2.set_damped(key, 0.0);
            b2.strings.excite(key, 1, 1.0);
            let second = phase_hz(&mut b2, key, 1, sr, 4000);
            let beat = second - first;
            assert!(
                (beat / expected - 1.0).abs() < 0.02,
                "sr {sr} key {key}: beat {beat} Hz vs {expected}"
            );
        }
    }
}

#[test]
fn a_pair_s_output_envelope_dips_once_per_beat() {
    let (sr, key) = (48_000.0, 87);
    let cents = tuning::pair_separation_cents(key);
    let beat_hz = et()[key] as f64 * (2f64.powf(cents / 1200.0) - 1.0);
    let mut b = bank(sr);
    only(&mut b, key);
    b.set_damped(key, 0.0);
    b.strings.excite(key, 0, 1.0);
    b.strings.excite(key, 1, 1.0);
    let (l, r) = render(&mut b, &vec![0.0; 72_000]);
    let mag: Vec<f32> = l.iter().zip(&r).map(|(a, b)| a.hypot(*b)).collect();
    // Envelope: the peak over one cycle of the carrier.
    let w = (sr as f64 / et()[key] as f64).ceil() as usize + 1;
    let env: Vec<f32> = mag
        .windows(w)
        .map(|v| v.iter().cloned().fold(0.0, f32::max))
        .collect();
    let half_beat = (sr as f64 / beat_hz / 2.0) as usize;
    let mut dips = Vec::new();
    let mut i = half_beat / 2;
    while i + half_beat / 2 < env.len() {
        let lo = i - half_beat / 2;
        let hi = i + half_beat / 2;
        if env[lo..=hi].iter().all(|&e| e >= env[i]) {
            dips.push(i as f64 / sr as f64);
            i += half_beat;
        } else {
            i += 1;
        }
    }
    assert!(dips.len() >= 2, "{dips:?}");
    for (k, t) in dips.iter().enumerate() {
        let expected = (k as f64 + 0.5) / beat_hz;
        assert!(
            (t - expected).abs() < 0.15 / beat_hz,
            "dip {k} at {t}, expected {expected}"
        );
    }
}

#[test]
fn an_undamped_string_answers_its_partial_with_unit_gain() {
    for key in [3, 40, 87] {
        let sr = 48_000.0;
        let mut b = bank(sr);
        only(&mut b, key);
        b.set_damped(key, 0.0);
        b.set_t60_scale(0.5);
        let lane = lanes_used(key) - 1;
        let amp = 0.5;
        let frames = (5.0 * tuning::undamped_t60(key) * 0.5 * 0.6 / 6.9 * sr as f64) as usize;
        let input = tone(lane_hz(key, lane), sr, frames, amp);
        let (l, r) = render(&mut b, &input);
        let (x, y) = b.strings.slot(key, lane);
        let gain = (x as f64).hypot(y as f64) / amp as f64;
        assert!((gain - 1.0).abs() < 0.02, "key {key}: gain {gain}");
        let tail = frames - 2048;
        let peak = (tail..frames).map(|i| l[i].hypot(r[i])).fold(0.0, f32::max);
        assert!(
            (peak / amp - 1.0).abs() < 0.1,
            "key {key}: output peak {peak}"
        );
    }
}

#[test]
fn a_damped_string_rings_at_least_30_db_below_the_same_string_undamped() {
    let sr = 48_000.0;
    let key = 5;
    let input = tone(lane_hz(key, 0), sr, 48_000, 0.5);
    let peak = |damped: f32| {
        let mut b = bank(sr);
        only(&mut b, key);
        b.set_damped(key, damped);
        let (l, r) = render(&mut b, &input);
        (43_000..48_000)
            .map(|i| l[i].hypot(r[i]))
            .fold(0.0, f32::max)
    };
    let (free, damped) = (peak(0.0), peak(0.95));
    let db = 20.0 * (damped / free).log10();
    assert!(db < -30.0, "{db} dB");
    assert!(
        damped > 0.0,
        "a nearly closed damper still lets a little through"
    );
}

#[test]
fn a_closed_damper_feeds_nothing_and_the_bank_stays_asleep() {
    let mut b = bank(48_000.0);
    let (l, r) = render(&mut b, &noise(1, 20_000, 1.0));
    assert!(b.is_asleep());
    assert!(l.iter().chain(&r).all(|&s| s == 0.0));
    assert_eq!(b.strings.ticks, 0);
}

#[test]
fn asleep_costs_no_resonator_ticks_and_awake_does() {
    let mut b = bank(48_000.0);
    for _ in 0..10 {
        render(&mut b, &noise(2, 256, 1.0));
    }
    render(&mut b, &vec![0.0; 256]);
    assert_eq!(b.strings.ticks, 0);
    b.set_damped(40, 0.0);
    render(&mut b, &noise(3, 256, 1.0));
    assert!(b.strings.ticks > 0 && !b.is_asleep());
    // The input stops; the one free string rings out and the bank goes back to sleep.
    b.set_damped(40, 1.0);
    for _ in 0..200 {
        render(&mut b, &[0.0; 256]);
    }
    assert!(b.is_asleep());
    let before = b.strings.ticks;
    render(&mut b, &vec![0.0; 4096]);
    assert_eq!(b.strings.ticks, before);
}

#[test]
fn lifting_a_damper_mid_ring_and_dropping_it_again_makes_no_step_above_the_signals_own() {
    let sr = 48_000.0;
    let key = 5;
    let input = tone(lane_hz(key, 0), sr, 72_000, 0.5);
    let max_step = |l: &[f32]| {
        l.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    let mut steady = bank(sr);
    only(&mut steady, key);
    steady.set_damped(key, 0.0);
    let (reference, _) = render(&mut steady, &input);
    let mut b = bank(sr);
    only(&mut b, key);
    b.set_damped(key, 0.0);
    let mut out = Vec::new();
    for (part, d) in [
        (0..24_000, 0.0),
        (24_000..48_000, 0.9),
        (48_000..72_000, 0.0),
    ] {
        b.set_damped(key, d);
        out.extend(render(&mut b, &input[part]).0);
    }
    assert!(
        max_step(&out) <= max_step(&reference) * 1.001,
        "{} vs {}",
        max_step(&out),
        max_step(&reference)
    );
}

#[test]
fn half_damped_t60_is_the_geometric_mean_of_the_two() {
    let sr = 48_000.0;
    let (key, lane) = (20, 0);
    let free = tuning::undamped_t60(key) * 0.7;
    let expected = (free * tuning::DAMPED_T60).sqrt();
    let mut b = bank(sr);
    b.set_damped(key, 0.5);
    b.strings.excite(key, lane, 1.0);
    let zeros = [0.0f32; 32];
    let (mut l, mut r) = ([0.0f32; 32], [0.0f32; 32]);
    let mut level = |b: &mut Bank, secs: f64| {
        for _ in 0..(secs * sr as f64 / 32.0) as usize {
            b.process(&zeros, &mut l, &mut r);
        }
        let (x, y) = b.strings.slot(key, lane);
        (x as f64).hypot(y as f64)
    };
    let m1 = level(&mut b, 0.1);
    let span = 0.4;
    let m2 = level(&mut b, span);
    let t60 = 60.0 * span / (20.0 * (m1 / m2).log10());
    assert!((t60 / expected - 1.0).abs() < 0.02, "{t60} vs {expected}");
}

#[test]
fn a_skipped_string_stays_silent_while_its_neighbours_ring() {
    let mut b = bank(48_000.0);
    all_free(&mut b);
    b.set_skip(40, true);
    let (l, r) = render(&mut b, &noise(4, 48_000, 0.5));
    assert!(l.iter().chain(&r).any(|&s| s != 0.0));
    assert_eq!(b.strings.energy(40), 0.0);
    assert!(b.strings.energy(39) > 1e-7 && b.strings.energy(41) > 1e-7);
}

#[test]
fn a_string_skipped_while_it_rings_is_no_longer_fed_and_decays() {
    let sr = 48_000.0;
    let key = 40;
    let input = tone(lane_hz(key, 0), sr, 48_000, 0.5);
    let energy_after = |skip: bool| {
        let mut b = bank(sr);
        only(&mut b, key);
        b.set_damped(key, 0.0);
        render(&mut b, &input[..24_000]);
        b.set_skip(key, skip);
        render(&mut b, &input[24_000..]);
        b.strings.energy(key)
    };
    assert!(energy_after(true) < energy_after(false) * 0.5);
}

#[test]
fn a_string_an_octave_and_a_fifth_above_a_driven_low_tone_rings_and_a_tritone_away_does_not() {
    let sr = 48_000.0;
    let c2 = 15; // MIDI 36
    let f0 = et()[c2] as f64;
    let mut input = vec![0.0f32; 96_000];
    for h in 1..=6 {
        for (v, t) in input.iter_mut().zip(tone(f0 * h as f64, sr, 96_000, 0.1)) {
            *v += t;
        }
    }
    let mut b = bank(sr);
    all_free(&mut b);
    b.set_skip(c2, true);
    render(&mut b, &input);
    let fifth = b.strings.energy(c2 + 19);
    let tritone = b.strings.energy(c2 + 18);
    assert!(
        fifth > 1e-6,
        "the third harmonic's string should ring: {fifth}"
    );
    let db = 10.0 * (tritone / fifth).log10();
    assert!(db < -20.0, "tritone {db} dB re the fifth");
}

#[test]
fn output_is_panned_by_key_position_and_width_zero_is_mono() {
    let sr = 48_000.0;
    let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
    let mut low = bank(sr);
    only(&mut low, 0);
    low.set_damped(0, 0.0);
    let (l, r) = render(&mut low, &tone(lane_hz(0, 0), sr, 48_000, 0.5));
    assert!(
        rms(&l) > 0.05 && rms(&r) == 0.0,
        "lowest key sits left: {} {}",
        rms(&l),
        rms(&r)
    );
    let mut high = bank(sr);
    only(&mut high, 87);
    high.set_damped(87, 0.0);
    let (l, r) = render(&mut high, &tone(lane_hz(87, 2), sr, 4_800, 0.5));
    assert!(
        rms(&r) > 1e-3 && rms(&l) < rms(&r) * 1e-6,
        "highest key sits right"
    );
    let mut mono = bank(sr);
    all_free(&mut mono);
    mono.set_width(0.0);
    let (l, r) = render(&mut mono, &noise(5, 24_000, 0.5));
    assert!(l.iter().any(|&s| s != 0.0));
    assert!(l.iter().zip(&r).all(|(a, b)| a.to_bits() == b.to_bits()));
}

/// A scenario with wake-ups, retirements, a skip, a damper slew and a width, rendered in
/// two phases (a setting changes between them) cut at `cuts` inside each phase.
fn scenario(cuts: &[usize]) -> (Vec<u32>, Vec<u32>) {
    let sr = 48_000.0;
    let mut b = bank(sr);
    for key in (0..KEYS).step_by(3) {
        b.set_damped(key, 0.0);
    }
    b.set_damped(20, 0.4);
    b.set_skip(33, true);
    b.set_width(0.7);
    let mut input = tone(300.0, sr, 40_000, 0.3);
    input
        .iter_mut()
        .zip(noise(6, 40_000, 0.2))
        .for_each(|(a, n)| *a += n);
    input[15_000..].iter_mut().for_each(|s| *s = 0.0);
    let (mut l, mut r) = (vec![0.0; 40_000], vec![0.0; 40_000]);
    for (phase, range) in [(0, 0..20_000), (1, 20_000..40_000)] {
        if phase == 1 {
            for key in (0..KEYS).step_by(3) {
                b.set_damped(key, 1.0);
            }
            b.set_damped(20, 0.0);
            b.set_t60_scale(0.7);
        }
        let mut at = range.start;
        for end in cuts.iter().map(|c| range.start + c).chain([range.end]) {
            b.process(&input[at..end], &mut l[at..end], &mut r[at..end]);
            at = end;
        }
    }
    (
        l.iter().map(|s| s.to_bits()).collect(),
        r.iter().map(|s| s.to_bits()).collect(),
    )
}

#[test]
fn two_blocks_split_anywhere_equal_one_block_bit_for_bit() {
    let whole = scenario(&[]);
    assert!(whole.0.iter().any(|&b| f32::from_bits(b) != 0.0));
    for cuts in [
        vec![1],
        vec![31],
        vec![32],
        vec![33],
        vec![7, 100, 101],
        vec![9_999],
        vec![19_999],
    ] {
        assert!(scenario(&cuts) == whole, "cuts {cuts:?}");
    }
}

#[test]
fn reset_returns_the_start_up_state() {
    let run = |b: &mut Bank| render(b, &noise(7, 30_000, 0.4));
    let configure = |b: &mut Bank| {
        for key in 10..60 {
            b.set_damped(key, 0.0);
        }
        b.set_skip(30, true);
    };
    let mut fresh = bank(48_000.0);
    configure(&mut fresh);
    let expected = run(&mut fresh);
    let mut used = bank(48_000.0);
    configure(&mut used);
    run(&mut used);
    run(&mut used);
    used.reset();
    assert!(used.is_asleep());
    let again = run(&mut used);
    assert!(again
        .0
        .iter()
        .zip(&expected.0)
        .all(|(a, b)| a.to_bits() == b.to_bits()));
    assert!(again
        .1
        .iter()
        .zip(&expected.1)
        .all(|(a, b)| a.to_bits() == b.to_bits()));
}

#[test]
fn ten_seconds_of_full_scale_noise_into_every_free_string_stays_bounded_then_sleeps() {
    let sr = 48_000.0;
    let mut b = bank(sr);
    all_free(&mut b);
    let mut peak = 0.0f32;
    let mut rng = xorshift::XorShift64Star::new(8);
    for _ in 0..(10 * 48_000 / 256) {
        let input: Vec<f32> = (0..256).map(|_| rng.next_bipolar() as f32).collect();
        let (l, r) = render(&mut b, &input);
        assert!(l.iter().chain(&r).all(|s| s.is_finite()));
        peak = l.iter().chain(&r).fold(peak, |p, s| p.max(s.abs()));
    }
    println!(
        "worst-case peak with full-scale white noise into all 88 free strings: {peak} ({:.1} dBFS)",
        20.0 * peak.log10()
    );
    assert!(peak < 4.0, "peak {peak} is over +12 dBFS");
    // The longest T60 in the bank, a 1.4x pair member at its register.
    let longest = (0..KEYS)
        .flat_map(|k| tuning::string_lanes(k, 100.0).map(|l| tuning::undamped_t60(k) * l.t60_mult))
        .fold(0.0, f64::max);
    let mut seconds = 0.0;
    while !b.is_asleep() && seconds < longest * 1.05 {
        render(&mut b, &[0.0; 4800]);
        seconds += 0.1;
    }
    assert!(
        b.is_asleep(),
        "still ringing after {seconds} s (longest T60 {longest})"
    );
}

#[test]
fn nothing_allocates_after_new() {
    let mut b = bank(48_000.0);
    let input = noise(9, 256, 1.0);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    for round in 0..200usize {
        b.set_damped(round % KEYS, if round % 2 == 0 { 0.0 } else { 1.0 });
        b.set_skip((round * 7) % KEYS, round % 3 == 0);
        b.set_width((round % 10) as f32 / 10.0);
        b.set_t60_scale(0.5 + (round % 5) as f32 * 0.25);
        b.process(&input, &mut l, &mut r);
        if round % 50 == 49 {
            b.reset();
        }
    }
    assert_eq!(events(), before);
    assert!(l.iter().any(|&s| s != 0.0) || r.iter().any(|&s| s != 0.0) || b.is_asleep());
}

#[test]
fn the_bank_has_252_resonators_and_a_rising_inharmonicity() {
    let counted: usize = (0..KEYS).map(lanes_used).sum();
    assert_eq!(counted, tuning::RESONATORS);
    assert_eq!(counted, 252);
    assert!((0..KEYS - 1)
        .all(|k| tuning::inharmonicity(k + 1) >= tuning::inharmonicity(k) * 0.999 || k < 12));
    let b = tuning::inharmonicity(48);
    let f0 = 440.0;
    let expected = 2.0 * f0 * ((1.0 + 4.0 * b) / (1.0 + b)).sqrt();
    assert!((tuning::second_partial_hz(f0, b) - expected).abs() < 1e-9);
    assert!(tuning::second_partial_hz(f0, b) > 2.0 * f0);
}

/// The retuned bank equals a bank built at the new tuning, once both rang the same.
#[test]
fn set_tuning_moves_a_free_strings_answer_to_the_new_pitch() {
    let sr = 48_000.0;
    let key = 30;
    let sharp: [f32; KEYS] = std::array::from_fn(|k| et()[k] * 2f32.powf(50.0 / 1200.0));
    let drive = tone(f64::from(sharp[key]), sr, 24_000, 0.5);
    let answer = |tune: bool| {
        let mut b = bank(sr);
        if tune {
            b.set_tuning(&sharp);
        }
        all_free(&mut b);
        only(&mut b, key);
        let (l, r) = render(&mut b, &drive);
        l.iter()
            .chain(&r)
            .map(|&s| f64::from(s).powi(2))
            .sum::<f64>()
    };
    let (flat, retuned) = (answer(false), answer(true));
    assert!(
        retuned > 4.0 * flat,
        "a string 50 ct away answers a tone at its own pitch far more: {retuned} vs {flat}"
    );
    let mut built = Bank::new(sr, &sharp);
    all_free(&mut built);
    only(&mut built, key);
    let (l, r) = render(&mut built, &drive);
    let sum = l
        .iter()
        .chain(&r)
        .map(|&s| f64::from(s).powi(2))
        .sum::<f64>();
    assert!(
        (sum / retuned - 1.0).abs() < 1e-6,
        "same as a bank built there"
    );
}

#[test]
fn set_tuning_on_a_ringing_bank_makes_no_step_above_the_signals_own() {
    let sr = 48_000.0;
    let key = 40;
    let mut b = bank(sr);
    all_free(&mut b);
    only(&mut b, key);
    let (l, _) = render(&mut b, &tone(lane_hz(key, 0), sr, 12_000, 0.5));
    let own = l[l.len() - 2_000..]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    let sharp: [f32; KEYS] = std::array::from_fn(|k| et()[k] * 2f32.powf(50.0 / 1200.0));
    b.set_tuning(&sharp);
    let (l, _) = render(&mut b, &vec![0.0; 2_000]);
    let after = l
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(after < 1.5 * own, "retune step {after} vs own {own}");
}
