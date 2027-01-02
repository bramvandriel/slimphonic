use super::*;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// The random number each table's step `s` passes: varied, so Random's table shows the pick.
const RANDOM: [u32; 12] = [5, 0, 7, 2, 9, 4, 11, 1, 6, 3, 10, 8];

/// `n` held pitches, for the patterns that read their count alone.
fn keys(n: usize) -> Vec<u8> {
    (0..n).map(|k| 48 + k as u8).collect()
}

/// The first 12 steps of `pattern` over `held` tones and `range` octaves, each step's tones
/// as entries of `L` (`index + held x octave`).
fn steps(pattern: Pattern, held: usize, range: u8) -> Vec<Vec<usize>> {
    let mut out = [Tone::default(); MAX_STEP_TONES];
    (0..12u32)
        .map(|s| {
            let random = RANDOM[s as usize];
            let count = step(pattern, s, &keys(held), range, random, &mut out);
            out[..count]
                .iter()
                .map(|t| t.index + held * (t.semitones / 12) as usize)
                .collect()
        })
        .collect()
}

/// The pitches a tone list plays over `held`.
fn pitches(held: &[u8], tones: &[Tone]) -> Vec<u8> {
    tones
        .iter()
        .map(|t| (i16::from(held[t.index]) + t.semitones) as u8)
        .collect()
}

/// A grip as a guitarist writes it: each string's fret from the low E, `x` muted.
fn frets(held: &[u8]) -> String {
    guitar::grip(held)
        .iter()
        .zip(guitar::STRINGS)
        .map(|(p, open)| p.map_or("x".to_string(), |p| (p - open).to_string()))
        .collect()
}

#[test]
fn a_chord_is_gripped_as_a_guitarist_plays_it_in_open_position() {
    for (name, held, expected) in [
        ("C", &[48, 52, 55][..], "x32010"),
        ("D", &[50, 54, 57], "xx0232"),
        ("Em", &[40, 43, 47], "022000"),
        ("E", &[40, 44, 47], "022100"),
        ("G", &[43, 47, 50], "320003"),
        ("A", &[45, 49, 52], "x02220"),
        ("Am", &[45, 48, 52], "x02210"),
        ("Dm", &[50, 53, 57], "xx0231"),
        ("Fm", &[41, 44, 48], "133111"),
        ("B7", &[47, 51, 54, 57], "x21202"),
        // Its flat seventh takes the fifth's doubled string.
        ("C7", &[48, 52, 55, 58], "x32310"),
        ("Dsus4", &[50, 55, 57], "xx0233"),
        ("C5", &[48, 55], "x3x013"),
    ] {
        assert_eq!(frets(held), expected, "{name}");
    }
}

#[test]
fn the_grip_moves_with_the_octave_the_chord_is_typed_in_and_never_leaves_two_octaves() {
    let low = guitar::grip(&[48, 52, 55]);
    let high = guitar::grip(&[60, 64, 67]);
    assert_eq!(high, low.map(|p| p.map(|p| p + 12)));
    // One pitch class is no grip: the note as typed.
    assert_eq!(
        guitar::grip(&[77, 89])
            .into_iter()
            .flatten()
            .collect::<Vec<_>>(),
        [77]
    );
    let chords: [&[u8]; 11] = [
        &[0, 4, 7],
        &[0, 3, 7],
        &[0, 3, 6],
        &[0, 4, 8],
        &[0, 2, 7],
        &[0, 5, 7],
        &[0, 4, 7, 10],
        &[0, 4, 7, 11],
        &[0, 3, 7, 10],
        &[0, 3, 6, 10],
        &[0, 3, 6, 9],
    ];
    for chord in chords {
        for root in 0..=120 {
            for inversion in 0..chord.len() {
                let mut held: Vec<u8> = chord
                    .iter()
                    .enumerate()
                    .map(|(k, i)| root + i + if k < inversion { 12 } else { 0 })
                    .filter(|&p| p <= 127)
                    .collect();
                if held.is_empty() {
                    continue;
                }
                held.sort_unstable();
                let sounding: Vec<u8> = guitar::grip(&held).into_iter().flatten().collect();
                assert_eq!(sounding.first(), Some(&held[0]), "{held:?}");
                assert!(
                    sounding
                        .iter()
                        .all(|&p| p <= held[0].saturating_add(24).min(127)),
                    "{held:?}: {sounding:?}"
                );
            }
        }
    }
}

#[test]
fn guitar_strum_plays_the_whole_grip_and_guitar_picking_one_ringing_string_a_step() {
    let c = [48, 52, 55];
    let first_eight = |pattern| {
        let mut out = [Tone::default(); MAX_STEP_TONES];
        (0..8)
            .map(|s| {
                let count = step(pattern, s, &c, 3, 0, &mut out);
                let rings: Vec<u8> = out[..count].iter().map(|t| t.rings).collect();
                (pitches(&c, &out[..count]), rings)
            })
            .collect::<Vec<_>>()
    };
    let grip = vec![48, 52, 55, 60, 64];
    assert_eq!(
        first_eight(Pattern::GuitarStrum),
        vec![(grip, vec![1; 5]); 8]
    );
    // Bass, G, B, G, high E, G, B, G.
    let picked = [48, 55, 60, 55, 64, 55, 60, 55];
    let rings = [8, 2, 4, 2, 8, 2, 4, 2];
    let expected: Vec<_> = picked
        .into_iter()
        .zip(rings)
        .map(|(p, r)| (vec![p], vec![r]))
        .collect();
    assert_eq!(first_eight(Pattern::GuitarPicking), expected);
    // B and C leave the high E muted (x2x41x): its step plays the B string below, which
    // then rings only until there.
    let b_c = [47, 48];
    let mut out = [Tone::default(); MAX_STEP_TONES];
    for (s, pitch) in [(2, 60), (4, 60)] {
        assert_eq!(step(Pattern::GuitarPicking, s, &b_c, 1, 0, &mut out), 1);
        assert_eq!((pitches(&b_c, &out[..1]), out[0].rings), (vec![pitch], 2));
    }
}

/// `pattern`'s tables, one tone per step: 3 and 4 tones at Range 1, 3 tones at Range 2.
fn assert_single_tone_tables(pattern: Pattern, tables: [[usize; 12]; 3]) {
    for ((held, range), expected) in [(3, 1), (4, 1), (3, 2)].into_iter().zip(tables) {
        let expected: Vec<Vec<usize>> = expected.iter().map(|&j| vec![j]).collect();
        assert_eq!(
            steps(pattern, held, range),
            expected,
            "{pattern:?}, {held} tones, Range {range}"
        );
    }
}

#[test]
fn up_walks_the_tones_low_to_high_over_the_range() {
    assert_single_tone_tables(
        Pattern::Up,
        [
            [0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2],
            [0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3],
            [0, 1, 2, 3, 4, 5, 0, 1, 2, 3, 4, 5],
        ],
    );
}

#[test]
fn down_walks_the_tones_high_to_low_over_the_range() {
    assert_single_tone_tables(
        Pattern::Down,
        [
            [2, 1, 0, 2, 1, 0, 2, 1, 0, 2, 1, 0],
            [3, 2, 1, 0, 3, 2, 1, 0, 3, 2, 1, 0],
            [5, 4, 3, 2, 1, 0, 5, 4, 3, 2, 1, 0],
        ],
    );
}

#[test]
fn up_down_plays_the_top_and_the_bottom_once_per_turn() {
    assert_single_tone_tables(
        Pattern::UpDown,
        [
            [0, 1, 2, 1, 0, 1, 2, 1, 0, 1, 2, 1],
            [0, 1, 2, 3, 2, 1, 0, 1, 2, 3, 2, 1],
            [0, 1, 2, 3, 4, 5, 4, 3, 2, 1, 0, 1],
        ],
    );
}

#[test]
fn random_plays_the_entry_its_random_number_picks() {
    assert_single_tone_tables(
        Pattern::Random,
        [
            [2, 0, 1, 2, 0, 1, 2, 1, 0, 0, 1, 2],
            [1, 0, 3, 2, 1, 0, 3, 1, 2, 3, 2, 0],
            [5, 0, 1, 2, 3, 4, 5, 1, 0, 3, 4, 2],
        ],
    );
}

#[test]
fn alberti_alternates_each_inner_tone_with_the_top_one_octave_after_the_other() {
    assert_single_tone_tables(
        Pattern::Alberti,
        [
            [0, 2, 1, 2, 0, 2, 1, 2, 0, 2, 1, 2],
            [0, 3, 1, 3, 2, 3, 0, 3, 1, 3, 2, 3],
            [0, 2, 1, 2, 3, 5, 4, 5, 0, 2, 1, 2],
        ],
    );
}

#[test]
fn broken_goes_up_two_and_back_one_wrapping_at_the_top() {
    assert_single_tone_tables(
        Pattern::Broken,
        [
            [0, 2, 1, 0, 2, 1, 0, 2, 1, 0, 2, 1],
            [0, 2, 1, 3, 2, 0, 3, 1, 0, 2, 1, 3],
            [0, 2, 1, 3, 2, 4, 3, 5, 4, 0, 5, 1],
        ],
    );
}

#[test]
fn extended_plays_the_top_and_the_bottom_twice() {
    assert_single_tone_tables(
        Pattern::Extended,
        [
            [0, 1, 2, 2, 1, 0, 0, 1, 2, 2, 1, 0],
            [0, 1, 2, 3, 3, 2, 1, 0, 0, 1, 2, 3],
            [0, 1, 2, 3, 4, 5, 5, 4, 3, 2, 1, 0],
        ],
    );
}

#[test]
fn octave_bass_alternates_the_lowest_tone_with_itself_an_octave_up() {
    assert_single_tone_tables(
        Pattern::OctaveBass,
        [
            [0, 3, 0, 3, 0, 3, 0, 3, 0, 3, 0, 3],
            [0, 4, 0, 4, 0, 4, 0, 4, 0, 4, 0, 4],
            [0, 3, 0, 3, 0, 3, 0, 3, 0, 3, 0, 3],
        ],
    );
    // Range 3 walks up to two octaves and back.
    let three: Vec<Vec<usize>> = [0, 3, 6, 3, 0, 3, 6, 3, 0, 3, 6, 3]
        .iter()
        .map(|&j| vec![j])
        .collect();
    assert_eq!(steps(Pattern::OctaveBass, 3, 3), three);
}

#[test]
fn waltz_plays_the_lowest_tone_then_the_others_together_twice() {
    let low = |j: usize| vec![j];
    let three_tones = [low(0), vec![1, 2], vec![1, 2]];
    let expected: Vec<Vec<usize>> = three_tones.iter().cycle().take(12).cloned().collect();
    assert_eq!(steps(Pattern::Waltz, 3, 1), expected);

    let four_tones = [low(0), vec![1, 2, 3], vec![1, 2, 3]];
    let expected: Vec<Vec<usize>> = four_tones.iter().cycle().take(12).cloned().collect();
    assert_eq!(steps(Pattern::Waltz, 4, 1), expected);

    // Range 2: each bar of three an octave after the one before, then back.
    let up = [low(3), vec![4, 5], vec![4, 5]];
    let expected: Vec<Vec<usize>> = three_tones
        .iter()
        .chain(&up)
        .cycle()
        .take(12)
        .cloned()
        .collect();
    assert_eq!(steps(Pattern::Waltz, 3, 2), expected);
}

#[test]
fn waltz_returns_several_tones_on_steps_1_and_2() {
    let mut out = [Tone::default(); MAX_STEP_TONES];
    for s in [1, 2] {
        assert_eq!(step(Pattern::Waltz, s, &keys(3), 1, 0, &mut out), 2);
    }
    assert_eq!(step(Pattern::Waltz, 0, &keys(3), 1, 0, &mut out), 1);
}

#[test]
fn a_single_held_tone_repeats_in_every_pattern() {
    let mut out = [Tone::default(); MAX_STEP_TONES];
    for pattern in Pattern::ALL {
        if pattern == Pattern::OctaveBass {
            continue;
        }
        for s in 0..24 {
            let count = step(pattern, s, &keys(1), 1, s * 13, &mut out);
            assert_eq!(count, 1, "{pattern:?} step {s}");
            let itself = Tone {
                rings: 1,
                ..Tone::default()
            };
            assert_eq!(out[0], itself, "{pattern:?} step {s}");
        }
    }
    // Octave bass's single tone is its lowest, an octave up every other step.
    for s in 0..24 {
        assert_eq!(step(Pattern::OctaveBass, s, &keys(1), 1, 0, &mut out), 1);
        assert_eq!(out[0].index, 0);
    }
}

#[test]
fn no_pattern_returns_a_tone_past_the_held_ones_or_an_octave_past_the_range() {
    let mut out = [Tone::default(); MAX_STEP_TONES];
    let mut random = 0x9e37_79b9u32;
    // A guitar grip's octaves are its own (the grip's test).
    for pattern in Pattern::ALL.into_iter().filter(|p| p.uses_range()) {
        for held in 1..=8 {
            let pitches = keys(held);
            for range in 1..=MAX_RANGE {
                // Octave bass reaches one octave up even at a Range of 1.
                let octaves = if pattern == Pattern::OctaveBass {
                    range.max(2)
                } else {
                    range
                };
                for s in 0..200 {
                    random ^= random << 13;
                    random ^= random >> 17;
                    random ^= random << 5;
                    let count = step(pattern, s, &pitches, range, random, &mut out);
                    assert!((1..=MAX_STEP_TONES).contains(&count));
                    for t in &out[..count] {
                        assert!(t.index < held, "{pattern:?} {held} {range} {s}: {t:?}");
                        assert!(
                            t.semitones < 12 * i16::from(octaves),
                            "{pattern:?} {held} {range} {s}: {t:?}"
                        );
                    }
                }
                // The extreme random numbers too.
                for r in [0, u32::MAX] {
                    let count = step(pattern, u32::MAX, &pitches, range, r, &mut out);
                    assert!(out[..count].iter().all(|t| t.index < held));
                }
            }
        }
    }
}

#[test]
fn no_held_tone_plays_nothing() {
    let mut out = [Tone::default(); MAX_STEP_TONES];
    for pattern in Pattern::ALL {
        assert_eq!(step(pattern, 3, &[], 2, 7, &mut out), 0);
    }
}

#[test]
fn a_waltz_chord_over_more_tones_than_the_buffer_plays_the_lowest_that_fit() {
    let mut out = [Tone::default(); MAX_STEP_TONES];
    let count = step(Pattern::Waltz, 1, &keys(40), 1, 0, &mut out);
    assert_eq!(count, MAX_STEP_TONES);
    assert_eq!(out[0].index, 1);
    assert_eq!(out[MAX_STEP_TONES - 1].index, MAX_STEP_TONES);
}

#[test]
fn every_id_round_trips_through_from_id_and_an_unknown_one_is_none() {
    for pattern in Pattern::ALL {
        assert_eq!(Pattern::from_id(pattern.id()), Some(pattern));
        assert_eq!(pattern.id(), pattern.id().to_lowercase());
    }
    assert_eq!(Pattern::from_id("sideways"), None);
}

#[test]
fn the_step_function_allocates_nothing() {
    let mut out = [Tone::default(); MAX_STEP_TONES];
    let held = keys(5);
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    let mut sum = 0usize;
    for pattern in Pattern::ALL {
        for s in 0..100 {
            sum += step(pattern, s, &held, 3, s, &mut out);
        }
    }
    assert_eq!(events(), before);
    assert!(sum > 0);
}
