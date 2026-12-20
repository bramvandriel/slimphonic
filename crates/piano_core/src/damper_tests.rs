use crate::damper::PedalLane;
use crate::manifest::{Decay, SetKind};
use crate::test_support::{render, ToneSet, STEADY};
use crate::{Caps, Engine};

const RATE: u32 = 48_000;
const KEY: u8 = 40;

/// The grand's dampers, which most of these tests are about.
fn damper_t60(key: u8) -> Option<f64> {
    crate::damper::damper_t60(SetKind::Grand, key)
}

fn damper_strength(key: u8) -> f64 {
    crate::damper::damper_strength(SetKind::Grand, key)
}

fn tones() -> ToneSet {
    let mut t = ToneSet::new(RATE, 1, 4, 2);
    t.secs = 1.0;
    t.hz = Some(100.0);
    t
}

fn engine_with(tones: &ToneSet, decay: Decay) -> Engine {
    let set = tones.load(|m| {
        for s in m.roots.iter_mut().flat_map(|r| &mut r.samples) {
            s.decay = Some(decay);
        }
    });
    Engine::new(
        set,
        Caps {
            polyphony: 16,
            ..Caps::default()
        },
        f64::from(RATE),
    )
}

fn engine() -> Engine {
    engine_with(&tones(), STEADY)
}

fn db(x: &[f32]) -> f64 {
    10.0 * (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len() as f64).log10()
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// Level over `frames` from `at`.
fn level(x: &[f32], at: usize, frames: usize) -> f64 {
    db(&x[at..at + frames])
}

#[test]
fn the_damper_t60_runs_from_a0_to_f6_and_stops_there() {
    assert!((damper_t60(21).unwrap() - 0.9).abs() < 1e-9);
    assert!((damper_t60(89).unwrap() - 0.22).abs() < 1e-9);
    assert!(damper_t60(55).unwrap() < damper_t60(40).unwrap());
    assert_eq!(damper_t60(90), None);
}

#[test]
fn a_released_note_falls_at_the_dampers_t60_with_the_pedal_up() {
    let mut e = engine();
    e.note_on(KEY, 127.0, 0);
    render(&mut e, 4_800);
    e.note_off(KEY, 0.0, 0);
    let (x, _) = render(&mut e, 24_000);
    let t60 = damper_t60(KEY).unwrap();
    // The fall between 50 ms and 50 ms + t60 / 2 is 30 dB.
    let a = level(&x, 2_400, 480);
    let b = level(&x, 2_400 + (t60 / 2.0 * 48_000.0) as usize, 480);
    assert!(
        (a - b - 30.0).abs() < 3.0,
        "fell {} dB in {} s",
        a - b,
        t60 / 2.0
    );
}

#[test]
fn the_note_off_makes_no_jump_above_the_signals_own() {
    let mut e = engine();
    e.note_on(KEY, 127.0, 0);
    let (held, _) = render(&mut e, 9_600);
    e.note_off(KEY, 0.0, 37);
    let (after, _) = render(&mut e, 9_600);
    assert!(max_step(&after) <= max_step(&held) * 1.001);
}

#[test]
fn the_pedal_holds_a_released_note_and_lifting_it_damps() {
    let mut e = engine();
    e.set_pedal(1.0, 0);
    e.note_on(KEY, 127.0, 0);
    render(&mut e, 4_800);
    e.note_off(KEY, 0.0, 0);
    let (rung, _) = render(&mut e, 48_000);
    // A second of ringing with a steady decay: no level lost.
    assert!(level(&rung, 0, 480) - level(&rung, 47_000, 480) < 1.0);
    e.set_pedal(0.0, 0);
    let (fell, _) = render(&mut e, 36_000);
    assert!(level(&fell, 0, 480) - level(&fell, 24_000, 480) > 40.0);
}

#[test]
fn a_half_pedal_gives_the_geometric_mean_of_the_two_t60s() {
    let natural = Decay {
        a: 1.0,
        tau1_secs: 2.0,
        tau2_secs: 2.0,
        from_strike: false,
    };
    let mut e = engine_with(&tones(), natural);
    e.set_pedal(0.5, 0);
    e.note_on(KEY, 127.0, 0);
    render(&mut e, 4_800);
    e.note_off(KEY, 0.0, 0);
    let (x, _) = render(&mut e, 2 * 48_000);
    let (damper, natural_t60) = (damper_t60(KEY).unwrap(), 2.0 * 10f64.ln() * 3.0);
    let expected = (damper * natural_t60).sqrt();
    // Fall over one second, read in dB per second against 60 dB per T60.
    let fell = level(&x, 2_400, 480) - level(&x, 2_400 + 48_000, 480);
    let t60 = 60.0 / fell;
    assert!(t60 > damper && t60 < natural_t60);
    assert!(
        (t60 / expected - 1.0).abs() < 0.12,
        "T60 {t60} s, expected {expected}"
    );
}

#[test]
fn re_pedalling_within_the_dampers_fall_catches_the_note() {
    let run = |catch: bool| {
        let mut e = engine();
        e.note_on(KEY, 127.0, 0);
        render(&mut e, 4_800);
        e.note_off(KEY, 0.0, 0);
        render(&mut e, 4_800);
        if catch {
            e.set_pedal(1.0, 0);
        }
        let (x, _) = render(&mut e, 24_000);
        level(&x, 0, 480) - level(&x, 23_000, 480)
    };
    assert!(run(false) > 40.0);
    assert!(run(true) < 1.5);
}

#[test]
fn a_sweep_of_the_pedal_from_0_to_1_to_0_in_a_second_gives_no_step_above_the_signals_own() {
    let mut e = engine();
    e.note_on(KEY, 127.0, 0);
    let (held, _) = render(&mut e, 52_800);
    let mut e = engine();
    e.note_on(KEY, 127.0, 0);
    render(&mut e, 4_800);
    e.note_off(KEY, 0.0, 0);
    // One event every 100 frames over 1 s.
    for i in 0..480usize {
        let p = 1.0 - (i as f64 / 240.0 - 1.0).abs();
        e.set_pedal(p, i * 100);
    }
    let (x, _) = render(&mut e, 48_000);
    assert!(
        max_step(&x) <= max_step(&held) * 1.001,
        "{} against {}",
        max_step(&x),
        max_step(&held)
    );
}

const NATURAL_2S: Decay = Decay {
    a: 1.0,
    tau1_secs: 2.0,
    tau2_secs: 2.0,
    from_strike: false,
};

/// The natural T60 of `NATURAL_2S` at `key`: the file plays faster the higher the key is above
/// its root (MIDI 76 here), and its decay with it.
fn natural_t60_at(key: u8) -> f64 {
    2.0 * 10f64.ln() * 3.0 / 2f64.powf((f64::from(key) - 76.0) / 12.0)
}

/// The T60 in seconds of `key` released with `pedal`, read from the fall over `secs` from 50 ms
/// after the note-off, against 60 dB per T60.
fn released_t60(key: u8, pedal: f64, secs: f64) -> f64 {
    let mut e = engine_with(&tones(), NATURAL_2S);
    e.set_pedal(pedal, 0);
    e.note_on(key, 127.0, 0);
    render(&mut e, 4_800);
    e.note_off(key, 0.0, 0);
    let (x, _) = render(&mut e, 2 * 48_000);
    let len = (secs * 48_000.0) as usize;
    60.0 * secs / (level(&x, 2_400, 480) - level(&x, 2_400 + len, 480))
}

#[test]
fn the_damper_strength_is_full_to_e6_half_on_f6_and_none_above() {
    assert_eq!(damper_strength(21), 1.0);
    assert_eq!(damper_strength(88), 1.0);
    assert_eq!(damper_strength(89), 0.5);
    assert_eq!(damper_strength(90), 0.0);
    assert_eq!(damper_strength(127), 0.0);
}

#[test]
fn f6_released_with_the_pedal_up_rings_for_the_geometric_mean_of_its_damped_and_natural_t60() {
    let expected = (damper_t60(89).unwrap() * natural_t60_at(89)).sqrt();
    let f6 = released_t60(89, 0.0, 0.5);
    assert!(
        (f6 / expected - 1.0).abs() < 0.12,
        "F6 T60 {f6} s, expected {expected}"
    );
    let e6 = released_t60(88, 0.0, 0.05);
    let f_sharp_6 = released_t60(90, 0.0, 0.5);
    assert!(e6 < 0.3 && f6 > 5.0 * e6, "E6 {e6} s, F6 {f6} s");
    assert!(
        f_sharp_6 > 2.0 * f6,
        "F#6 {f_sharp_6} s must ring free, F6 {f6} s"
    );
}

#[test]
fn a_released_key_falls_sixty_db_in_the_damper_t60_a0_slow_and_middle_c_quicker() {
    let (a0, c4) = (released_t60(21, 0.0, 0.4), released_t60(60, 0.0, 0.2));
    eprintln!("release T60: A0 {a0:.3} s, C4 {c4:.3} s");
    // Read over 0.4 s from 50 ms after the note-off, the fall measures a little quick.
    assert!((a0 / 0.9 - 1.0).abs() < 0.15, "A0 {a0} s");
    let expected_c4 = damper_t60(60).unwrap();
    assert!(
        (c4 / expected_c4 - 1.0).abs() < 0.1,
        "C4 {c4} s, expected {expected_c4}"
    );
    assert!(c4 > 0.3 && c4 < 0.5, "C4 {c4} s");
}

#[test]
fn a_half_damper_under_a_half_pedal_is_a_pedal_at_three_quarters() {
    let expected = damper_t60(89).unwrap().powf(0.25) * natural_t60_at(89).powf(0.75);
    let t60 = released_t60(89, 0.5, 1.0);
    assert!(
        (t60 / expected - 1.0).abs() < 0.12,
        "T60 {t60} s, expected {expected}"
    );
}

/// FNV-1a over the bits of the left channel.
fn bits_hash(x: &[f32]) -> u64 {
    x.iter().fold(0xcbf2_9ce4_8422_2325, |h, s| {
        s.to_bits()
            .to_le_bytes()
            .iter()
            .fold(h, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
    })
}

/// Pinned before the half damper was built: F#6 (no damper) sounds as it did. E6 was re-pinned
/// when the damper T60 range became 0.9 s to 0.22 s (2026-11-22); its damper is the only change.
/// Both were re-pinned when every loop became levelled at load (`set::level_loop`: the tones'
/// loops move by float rounding, and again when the levelling moved after the cross-fade);
/// neither's damper changed.
#[test]
fn e6_and_f_sharp_6_render_as_they_did_before_the_half_damper() {
    let play = |key: u8| {
        let mut e = engine_with(&tones(), NATURAL_2S);
        e.set_pedal(0.3, 0);
        e.note_on(key, 100.0, 0);
        render(&mut e, 4_800);
        e.note_off(key, 0.0, 0);
        e.set_pedal(0.7, 1_000);
        bits_hash(&render(&mut e, 24_000).0)
    };
    assert_eq!(play(88), 0x0354f884dcdeee02);
    assert_eq!(play(90), 0x1e9eef4984725de8);
}

#[test]
fn keys_above_the_top_damper_key_are_never_damped() {
    let mut e = engine();
    // MIDI 96 is above F6 (89): the root at 76 re-pitched up.
    e.note_on(96, 127.0, 0);
    render(&mut e, 4_800);
    e.note_off(96, 0.0, 0);
    let (x, _) = render(&mut e, 24_000);
    assert!(level(&x, 0, 480) - level(&x, 23_000, 480) < 1.5);
}

#[test]
fn with_the_pedal_up_a_re_strike_fades_the_older_note_and_with_it_down_both_ring() {
    let mut e = engine();
    for _ in 0..3 {
        e.note_on(KEY, 100.0, 0);
        render(&mut e, 100);
    }
    render(&mut e, 4_800);
    assert_eq!(e.notes_of(KEY), 1);
    assert_eq!(e.voices_of(KEY), 1);

    let mut e = engine();
    e.set_pedal(1.0, 0);
    render(&mut e, 10);
    for count in [1, 2, 2] {
        e.note_on(KEY, 100.0, 0);
        render(&mut e, 4_800);
        assert_eq!(e.notes_of(KEY), count);
    }
}

#[test]
fn a_blend_pair_counts_as_one_note_in_the_two_per_key_rule() {
    let mut t = tones();
    t.layers = 2;
    let set = t.load(|_| {});
    let mut e = Engine::new(
        set,
        Caps {
            polyphony: 16,
            ..Caps::default()
        },
        f64::from(RATE),
    );
    e.set_blend_secs(f64::INFINITY);
    e.set_pedal(1.0, 0);
    render(&mut e, 10);
    // Velocity 45 is between the two layers' centres (30 and 60): a pair.
    for _ in 0..3 {
        e.note_on(KEY, 45.0, 0);
        render(&mut e, 4_800);
    }
    assert_eq!(e.notes_of(KEY), 2);
    assert_eq!(e.voices_of(KEY), 4);
}

#[test]
fn a_pair_is_damped_as_one_note() {
    let fall = |velocity: f64| {
        let mut t = tones();
        t.layers = 2;
        let mut e = Engine::new(
            t.load(|_| {}),
            Caps {
                polyphony: 16,
                ..Caps::default()
            },
            f64::from(RATE),
        );
        e.set_blend_secs(f64::INFINITY);
        e.note_on(KEY, velocity, 0);
        render(&mut e, 4_800);
        e.note_off(KEY, 0.0, 0);
        let (x, _) = render(&mut e, 9_600);
        level(&x, 0, 480) - level(&x, 9_000, 480)
    };
    // Alone (velocity 1: below the first centre) and as a pair (between the centres).
    assert!((fall(1.0) - fall(45.0)).abs() < 1.0);
}

#[test]
fn a_dense_pedal_lane_is_coalesced_and_its_first_event_lands_on_its_own_frame() {
    let mut lane = PedalLane::new();
    for i in 0..256u64 {
        lane.push(i, i as f32 / 255.0);
    }
    lane.close_until(256);
    let mut applied = Vec::new();
    while let Some(e) = lane.pop_before(256) {
        applied.push(e);
    }
    assert!(applied.len() <= 8, "{} applied", applied.len());
    assert_eq!(applied[0], (0, 0.0));
    // The window's last value is what it applies at the next window.
    assert_eq!(applied[1], (32, 31.0 / 255.0));

    let mut lone = PedalLane::new();
    lone.push(100, 0.7);
    lone.close_until(256);
    assert_eq!(lone.pop_before(256), Some((100, 0.7)));
}

#[test]
fn two_blocks_split_anywhere_equal_one_block_bit_for_bit_with_pedal_events() {
    // What happens, by absolute frame and in the order a host delivers it: pedal (value),
    // note on (key), note off (key).
    #[derive(Clone, Copy)]
    enum Ev {
        Pedal(f64),
        On(u8),
        Off(u8),
    }
    let events = [
        (5u64, Ev::Pedal(1.0)),
        (10, Ev::On(40)),
        (77, Ev::Pedal(0.4)),
        (120, Ev::On(52)),
        (130, Ev::Pedal(0.9)),
        (131, Ev::Pedal(0.2)),
        (150, Ev::Off(40)),
        (200, Ev::Pedal(1.0)),
        (210, Ev::On(40)),
        (220, Ev::On(40)),
        (230, Ev::On(40)),
        (260, Ev::Off(52)),
        (300, Ev::Off(40)),
        (333, Ev::Pedal(0.0)),
        (340, Ev::Pedal(0.6)),
    ];
    let play = |cuts: &[u64]| {
        let mut e = engine();
        let (mut left, mut at) = (Vec::new(), 0u64);
        for &end in cuts {
            for &(f, ev) in events.iter().filter(|(f, _)| (at..end).contains(f)) {
                let frame = (f - at) as usize;
                match ev {
                    Ev::Pedal(v) => e.set_pedal(v, frame),
                    Ev::On(k) => e.note_on(k, 90.0, frame),
                    Ev::Off(k) => e.note_off(k, 0.0, frame),
                }
            }
            left.extend(render(&mut e, (end - at) as usize).0);
            at = end;
        }
        left
    };
    let whole = play(&[600]);
    for split in [
        1u64, 5, 6, 32, 37, 77, 78, 130, 131, 132, 200, 209, 233, 333, 341, 599,
    ] {
        let got = play(&[split, 600]);
        let first = got.iter().zip(&whole).position(|(a, b)| a != b);
        assert!(
            first.is_none(),
            "split at {split} differs from frame {first:?}"
        );
    }
    assert!(play(&[40, 133, 400, 600]) == whole);
}

#[test]
fn set_pedal_note_on_note_off_and_render_allocate_nothing() {
    let mut e = engine();
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    e.note_on(KEY, 90.0, 0);
    e.render(&mut l, &mut r);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for i in 0..40u8 {
        e.set_pedal(f64::from(i % 3) / 2.0, usize::from(i));
        e.set_pedal(f64::from((i + 1) % 3) / 2.0, usize::from(i) + 1);
        e.note_on(KEY + i % 4, 60.0 + f64::from(i), usize::from(i));
        e.render(&mut l, &mut r);
        e.note_off(KEY + i % 3, 0.0, 5);
        e.render(&mut l, &mut r);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
}
