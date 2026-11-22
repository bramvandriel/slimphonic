use crate::test_support::{render, ToneSet};
use crate::{Caps, Engine};

const RATE: u32 = 48_000;

fn engine_of(tones: &ToneSet, polyphony: usize) -> Engine {
    Engine::new(
        tones.load(|_| {}),
        Caps {
            polyphony,
            ..Caps::default()
        },
        f64::from(tones.rate),
    )
}

fn first_nonzero(x: &[f32]) -> Option<usize> {
    x.iter().position(|&s| s != 0.0)
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn a_note_starts_on_exactly_the_frame_it_was_given() {
    let mut engine = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
    engine.note_on(40, 100.0, 37);
    let (left, right) = render(&mut engine, 200);
    // The right channel's tone starts at phase 1, so its first sample is not zero.
    assert_eq!(first_nonzero(&right), Some(37));
    assert!(left[..37].iter().all(|&s| s == 0.0));
}

#[test]
fn a_note_given_a_frame_past_the_block_waits_for_it() {
    let mut engine = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
    engine.note_on(40, 100.0, 150);
    let (_, first) = render(&mut engine, 100);
    let (_, second) = render(&mut engine, 100);
    assert_eq!(first_nonzero(&first), None);
    assert_eq!(first_nonzero(&second), Some(50));
}

#[test]
fn two_blocks_split_anywhere_equal_one_block_bit_for_bit() {
    let play = |engine: &mut Engine| {
        engine.note_on(40, 100.0, 37);
        engine.note_on(47, 60.0, 150);
        engine.note_off(40, 0.0, 300);
    };
    let mut whole = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
    play(&mut whole);
    let (left, right) = render(&mut whole, 1000);
    for split in [1, 37, 123, 150, 299, 300, 301, 999] {
        let mut halves = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
        play(&mut halves);
        let (mut l, mut r) = render(&mut halves, split);
        let (l2, r2) = render(&mut halves, 1000 - split);
        l.extend(l2);
        r.extend(r2);
        assert!(l == left && r == right, "split at {split} differs");
    }
}

#[test]
fn a_mono_set_at_width_zero_plays_centred_to_both_channels() {
    let mut engine = engine_of(&ToneSet::new(32_000, 1, 1, 2), 8);
    engine.set_width(0.0);
    engine.note_on(40, 100.0, 0);
    let (left, right) = render(&mut engine, 4_000);
    assert!(left == right);
    assert!(left.iter().any(|&s| s.abs() > 0.05));
}

#[test]
fn a_note_without_a_loop_ends_by_itself_and_frees_its_voice() {
    let mut tones = ToneSet::new(RATE, 2, 1, 2);
    tones.looped = false;
    tones.secs = 0.2;
    let mut engine = engine_of(&tones, 8);
    engine.note_on(40, 100.0, 0);
    let (_, early) = render(&mut engine, 4_800);
    assert_eq!(engine.active_voices(), 1);
    let (_, late) = render(&mut engine, 19_200);
    assert!(early.iter().any(|&s| s.abs() > 0.05));
    assert_eq!(engine.active_voices(), 0);
    assert!(late[4_810..].iter().all(|&s| s == 0.0));
}

#[test]
fn a_looped_note_keeps_sounding_until_it_is_released_and_then_fades_out() {
    let mut engine = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
    engine.note_on(40, 127.0, 0);
    let (_, held) = render(&mut engine, 4 * RATE as usize);
    let rms = |x: &[f32]| (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
    assert!((rms(&held[..4_800]) / rms(&held[held.len() - 4_800..]) - 1.0).abs() < 0.1);
    engine.note_off(40, 0.0, 10);
    let (_, tail) = render(&mut engine, RATE as usize);
    assert!(tail[..10].iter().any(|&s| s != 0.0));
    assert!(rms(&tail[..4_800]) < rms(&held[..4_800]));
    assert!(tail[RATE as usize - 100..].iter().all(|&s| s == 0.0));
    assert_eq!(engine.active_voices(), 0);
}

#[test]
fn at_the_cap_the_quietest_note_is_stolen() {
    let mut engine = engine_of(&ToneSet::new(RATE, 2, 1, 2), 3);
    engine.note_on(40, 100.0, 0);
    engine.note_on(41, 30.0, 0);
    engine.note_on(42, 100.0, 0);
    render(&mut engine, 100);
    engine.note_on(43, 100.0, 0);
    render(&mut engine, 500);
    assert!(!engine.is_sounding(41));
    assert!([40, 42, 43].iter().all(|&k| engine.is_sounding(k)));
    assert_eq!(engine.active_voices(), 3);
}

#[test]
fn among_equally_quiet_notes_the_oldest_is_stolen() {
    let mut engine = engine_of(&ToneSet::new(RATE, 2, 1, 2), 3);
    for key in [41, 40, 42] {
        engine.note_on(key, 100.0, 0);
    }
    render(&mut engine, 100);
    engine.note_on(43, 100.0, 0);
    render(&mut engine, 500);
    assert!(!engine.is_sounding(41));
    assert!([40, 42, 43].iter().all(|&k| engine.is_sounding(k)));
}

#[test]
fn a_steal_makes_no_click_above_the_notes_own_step() {
    // One voice: the second note steals the first at full level.
    let alone = |key: u8| {
        let mut engine = engine_of(&ToneSet::new(RATE, 2, 1, 2), 1);
        engine.note_on(key, 127.0, 0);
        let (left, _) = render(&mut engine, 2_000);
        left
    };
    let own = max_step(&alone(40)) + max_step(&alone(41));
    let mut engine = engine_of(&ToneSet::new(RATE, 2, 1, 2), 1);
    engine.note_on(40, 127.0, 0);
    render(&mut engine, 1_000);
    engine.note_on(41, 127.0, 0);
    let (left, _) = render(&mut engine, 1_000);
    // The tone's amplitude is far above this bound: a hard cut would show.
    assert!(
        max_step(&left) < own * 1.1,
        "{} against {own}",
        max_step(&left)
    );
    assert!(left.iter().any(|&s| s.abs() > 5.0 * own));
}

#[test]
fn reset_silences_and_restores_the_start_up_state() {
    let play = |engine: &mut Engine| {
        engine.note_on(40, 90.0, 20);
        engine.note_on(45, 50.0, 0);
        render(engine, 3_000)
    };
    let tones = ToneSet::new(RATE, 2, 1, 2);
    let mut engine = engine_of(&tones, 2);
    play(&mut engine);
    // More notes than the cap, so the age counter and the fading slots have both been used.
    engine.note_on(41, 70.0, 0);
    engine.reset();
    let (left, right) = render(&mut engine, 1_000);
    assert!(left.iter().chain(&right).all(|&s| s == 0.0));
    assert_eq!(engine.active_voices(), 0);
    let fresh = play(&mut engine_of(&tones, 2));
    assert!(play(&mut engine) == fresh);
}

#[test]
fn note_on_note_off_and_render_allocate_nothing() {
    let mut engine = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
    let (mut left, mut right) = (vec![0.0; 256], vec![0.0; 256]);
    engine.note_on(40, 90.0, 0);
    engine.render(&mut left, &mut right);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    // Past the cap too: the steal path runs.
    for i in 0..20u8 {
        engine.note_on(36 + i, 60.0 + f64::from(i), usize::from(i));
        engine.render(&mut left, &mut right);
        engine.note_off(36 + i / 2, 0.0, 5);
        engine.render(&mut left, &mut right);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
}

#[test]
fn a_note_on_of_velocity_zero_or_less_is_a_note_off() {
    for velocity in [0.0, -5.0, f64::NAN] {
        let mut engine = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
        engine.note_on(40, velocity, 0);
        assert_eq!(
            engine.active_voices(),
            0,
            "velocity {velocity} starts no voice"
        );
        engine.note_on(40, 100.0, 0);
        render(&mut engine, 2_000);
        engine.note_on(40, velocity, 0);
        // The re-strike path would have faded the first note and started a second.
        assert_eq!(engine.voices_of(40), 1);
        let mut by_off = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
        by_off.note_on(40, 100.0, 0);
        render(&mut by_off, 2_000);
        by_off.note_off(40, 0.0, 0);
        assert!(
            render(&mut engine, 6_000) == render(&mut by_off, 6_000),
            "velocity {velocity}"
        );
    }
}

#[test]
fn render_with_buffers_of_two_lengths_renders_the_shorter_and_clears_the_rest() {
    let play = |engine: &mut Engine| engine.note_on(40, 100.0, 0);
    let mut uneven = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
    play(&mut uneven);
    let (mut left, mut right) = (vec![1.0; 100], vec![1.0; 40]);
    uneven.render(&mut left, &mut right);
    let mut even = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
    play(&mut even);
    let (l, r) = render(&mut even, 40);
    assert!(left[..40] == l[..] && right == r);
    assert!(left[40..].iter().all(|&s| s == 0.0));
    // The next block starts where the shorter one ended.
    assert!(render(&mut uneven, 60) == render(&mut even, 60));
}

#[test]
fn a_key_above_127_does_nothing() {
    let tones = ToneSet::new(RATE, 2, 1, 2);
    let mut engine = engine_of(&tones, 8);
    engine.note_on(40, 100.0, 0);
    for key in [128u8, 168, 255] {
        engine.note_on(key, 100.0, 0);
        engine.note_off(key, 64.0, 0);
        engine.hold_silently(key, 0);
    }
    assert_eq!(engine.active_voices(), 1);
    assert!(engine.is_sounding(40));
    let mut alone = engine_of(&tones, 8);
    alone.note_on(40, 100.0, 0);
    assert!(render(&mut engine, 4_000) == render(&mut alone, 4_000));
}

#[test]
fn the_engine_is_silent_only_when_no_voice_noise_or_ring_remains() {
    let mut engine = engine_of(&ToneSet::new(RATE, 2, 1, 2), 8);
    assert!(engine.is_silent());
    engine.note_on(40, 100.0, 0);
    assert!(!engine.is_silent());
    render(&mut engine, 1_000);
    engine.note_off(40, 64.0, 0);
    render(&mut engine, 100);
    assert!(!engine.is_silent(), "a released note still decaying sounds");
    render(&mut engine, 2 * RATE as usize);
    assert!(engine.is_silent());
}
