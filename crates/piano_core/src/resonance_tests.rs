use crate::manifest::LoopPoints;
use crate::resonance::string_damping;
use crate::test_support::{partials, render, write_set, SampleSpec};
use crate::{Caps, Engine, SoundSet};
use std::sync::Arc;

const RATE: u32 = 48_000;
/// Equal-tempered pitches of keys 40, 52 and 59 and a free fourth: the struck note's partials
/// sit exactly on the strings of the keys the tests hold.
const KEY_HZ: [f64; 4] = [82.406_889, 164.813_778, 246.941_651, 329.627_557];

fn fr(t: f64) -> usize {
    (t * f64::from(RATE)) as usize
}

/// One root (key 40) whose note has partials on the strings of keys 40, 52, 59 and 64. Looped
/// from 0.1 s (a held note sounds on), or one that ends by itself after `secs`.
fn harmonic(looped: bool, secs: f64) -> Arc<SoundSet> {
    let dir = test_tmp::TestDir::new("piano-resonance");
    let audio = partials(fr(secs), RATE, &KEY_HZ.map(|hz| (hz, 0.1, 0.0)));
    let spec = || SampleSpec {
        file: "a.wav",
        audio: audio.clone(),
        loop_points: looped.then(|| LoopPoints {
            start: u64::from(RATE) / 10,
            end: audio.len() as u64,
            seam_mismatch: 0.1,
        }),
    };
    write_set(dir.path(), RATE, 1, vec![vec![spec(), spec()]]);
    Arc::new(SoundSet::load(dir.path()).expect("the harmonic set loads"))
}

fn engine(set: &Arc<SoundSet>, resonance: f64) -> Engine {
    let caps = Caps {
        polyphony: 16,
        variation: false,
        ..Caps::default()
    };
    let mut e = Engine::new(set.clone(), caps, f64::from(RATE));
    e.set_resonance(resonance);
    e
}

/// Renders `secs` in blocks cut at `splits` (frames), after `script` gave its events (absolute
/// frames); the two channels summed.
fn play(
    set: &Arc<SoundSet>,
    resonance: f64,
    secs: f64,
    splits: &[usize],
    script: &dyn Fn(&mut Engine),
) -> Vec<f32> {
    let mut e = engine(set, resonance);
    script(&mut e);
    let total = fr(secs);
    let mut out = Vec::with_capacity(total);
    let mut at = 0;
    for &end in splits.iter().chain([&total]) {
        let (l, r) = render(&mut e, end.min(total) - at);
        out.extend(l.iter().zip(&r).map(|(l, r)| l + r));
        at = end.min(total);
    }
    out
}

/// What the bank adds: the render at Resonance 0.5 less the render at 0.
fn bank_part(set: &Arc<SoundSet>, secs: f64, script: &dyn Fn(&mut Engine)) -> Vec<f32> {
    let with = play(set, 0.5, secs, &[], script);
    let without = play(set, 0.0, secs, &[], script);
    with.iter().zip(&without).map(|(a, b)| a - b).collect()
}

fn rms_db(x: &[f32], from: f64, to: f64) -> f64 {
    let x = &x[fr(from)..fr(to)];
    10.0 * (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len() as f64)
        .max(1e-30)
        .log10()
}

/// Amplitude in dB of the component at `hz` over `from..to` seconds.
fn tone_db(x: &[f32], hz: f64, from: f64, to: f64) -> f64 {
    let x = &x[fr(from)..fr(to)];
    let (mut c, mut s) = (0.0, 0.0);
    for (i, &v) in x.iter().enumerate() {
        let a = std::f64::consts::TAU * hz * i as f64 / f64::from(RATE);
        c += f64::from(v) * a.cos();
        s += f64::from(v) * a.sin();
    }
    20.0 * (2.0 * c.hypot(s) / x.len() as f64).max(1e-30).log10()
}

fn strike(e: &mut Engine) {
    e.note_on(40, 100.0, fr(0.1));
}

/// The struck note alone, for a reference level.
fn struck_db(set: &Arc<SoundSet>) -> f64 {
    rms_db(&play(set, 0.0, 0.5, &[], &strike), 0.1, 0.2)
}

#[test]
fn a_silently_held_key_rings_when_a_related_key_is_struck() {
    let set = harmonic(true, 1.0);
    let part = bank_part(&set, 1.5, &|e| {
        e.hold_silently(52, 0);
        strike(e);
    });
    let ring = rms_db(&part, 1.0, 1.5);
    let reference = struck_db(&set);
    eprintln!("held ring {:.1} dB re the struck note", ring - reference);
    assert!(ring - reference > -50.0);
    // At the held string's own pitch, not at the struck partials the bank does not own.
    assert!(tone_db(&part, KEY_HZ[1], 1.0, 1.5) > tone_db(&part, KEY_HZ[2], 1.0, 1.5) + 20.0);
}

#[test]
fn nothing_rings_with_the_pedal_up_and_no_key_held() {
    let set = harmonic(true, 1.0);
    let part = bank_part(&set, 1.5, &strike);
    let ring = rms_db(&part, 1.0, 1.5) - struck_db(&set);
    eprintln!("pedal up, nothing held: {ring:.1} dB re the struck note");
    // Only the strings above the top damper are free: they answer far off their pitch.
    assert!(ring < -55.0);
}

#[test]
fn a_pedal_pressed_two_hundred_ms_after_a_chord_still_brings_the_resonance_in() {
    let set = harmonic(true, 1.0);
    let part = bank_part(&set, 2.0, &|e| {
        e.note_on(40, 100.0, 0);
        e.note_off(40, 0.0, fr(0.15));
        e.set_pedal(1.0, fr(0.2));
    });
    let ring = rms_db(&part, 0.4, 0.5) - struck_db(&set);
    eprintln!("late pedal: {ring:.1} dB re the struck note");
    assert!(ring > -60.0);
}

#[test]
fn the_sostenuto_keeps_only_the_keys_held_when_it_went_down() {
    let set = harmonic(false, 0.2);
    let part = bank_part(&set, 1.2, &|e| {
        e.hold_silently(52, 0);
        e.set_sostenuto(1.0, fr(0.1));
        e.hold_silently(59, fr(0.15));
        e.note_off(52, 0.0, fr(0.2));
        e.note_off(59, 0.0, fr(0.2));
        strike(e);
    });
    let caught = tone_db(&part, KEY_HZ[1], 0.6, 1.2);
    let late = tone_db(&part, KEY_HZ[2], 0.6, 1.2);
    eprintln!("caught {caught:.1} dB, pressed after {late:.1} dB");
    assert!(caught > late + 30.0);
}

#[test]
fn a_sostenuto_pressed_before_the_keys_catches_nothing() {
    let set = harmonic(false, 0.2);
    let part = bank_part(&set, 1.2, &|e| {
        e.set_sostenuto(1.0, 0);
        e.hold_silently(52, fr(0.05));
        e.note_off(52, 0.0, fr(0.2));
        strike(e);
    });
    let ring = tone_db(&part, KEY_HZ[1], 0.6, 1.2);
    eprintln!("nothing caught: {ring:.1} dB");
    assert!(ring < -100.0);
}

#[test]
fn the_caught_keys_are_damped_again_when_the_sostenuto_comes_up() {
    let set = harmonic(true, 1.0);
    let part = bank_part(&set, 1.6, &|e| {
        e.hold_silently(52, 0);
        e.set_sostenuto(1.0, fr(0.05));
        e.note_off(52, 0.0, fr(0.1));
        strike(e);
        e.set_sostenuto(0.0, fr(0.8));
    });
    let before = tone_db(&part, KEY_HZ[1], 0.6, 0.8);
    let after = tone_db(&part, KEY_HZ[1], 1.2, 1.6);
    eprintln!("sostenuto down {before:.1} dB, up {after:.1} dB");
    assert!(after < before - 40.0);
}

#[test]
fn a_struck_keys_own_string_is_skipped() {
    let set = harmonic(true, 1.0);
    let down = |e: &mut Engine| {
        e.set_pedal(1.0, 0);
        strike(e);
    };
    // The first 100 ms of the struck note are the same with the pedal down.
    let up_total = play(&set, 0.5, 0.5, &[], &strike);
    let down_total = play(&set, 0.5, 0.5, &[], &down);
    let diff = rms_db(&down_total, 0.1, 0.2) - rms_db(&up_total, 0.1, 0.2);
    assert!(diff.abs() < 1.0, "{diff} dB");
    // Later, the bank at the struck note's own pitch is only what the other strings answer.
    let part = bank_part(&set, 4.0, &down);
    let own = tone_db(&part, KEY_HZ[0], 3.0, 4.0);
    let sample = tone_db(&play(&set, 0.0, 4.0, &[], &down), KEY_HZ[0], 3.0, 4.0);
    // -12 dB measured; a string that was not skipped would sit near 0.
    assert!(own - sample < -9.0);
}

#[test]
fn a_pedalled_chord_stops_ringing_within_the_damped_t60_when_the_pedal_comes_up() {
    let set = harmonic(true, 1.0);
    let part = bank_part(&set, 3.0, &|e| {
        e.set_pedal(1.0, 0);
        e.note_on(40, 100.0, 0);
        e.note_off(40, 0.0, fr(0.3));
        e.set_pedal(0.0, fr(1.5));
    });
    let held = rms_db(&part, 1.2, 1.5);
    let after = rms_db(&part, 2.2, 2.5);
    eprintln!("pedalled {held:.1} dB, 0.7 s after the pedal {after:.1} dB");
    assert!(after < held - 60.0);
    let step = |a: f64, b: f64| {
        part[fr(a)..fr(b)]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    assert!(step(1.5, 2.5) <= step(1.0, 1.5) * 1.001);
}

#[test]
fn a_half_pedal_rings_for_a_time_between_up_and_down() {
    let set = harmonic(true, 1.0);
    let after = |pedal: f64| {
        let part = bank_part(&set, 3.0, &|e| {
            e.set_pedal(1.0, 0);
            e.note_on(40, 100.0, 0);
            e.note_off(40, 0.0, fr(0.3));
            e.set_pedal(pedal, fr(1.5));
        });
        rms_db(&part, 2.4, 2.5)
    };
    let (up, half, down) = (after(0.0), after(0.5), after(1.0));
    eprintln!("after the pedal moved to 0: {up:.1}, 0.5: {half:.1}, 1: {down:.1} dB");
    assert!(up + 10.0 < half && half + 5.0 < down);
}

#[test]
fn a_key_held_after_its_sample_ended_still_frees_its_string() {
    let set = harmonic(false, 0.2);
    let part = bank_part(&set, 1.5, &|e| {
        // Key 52 plays an octave up: its sample is over after 0.1 s, the key stays down.
        e.note_on(52, 100.0, 0);
        e.note_on(40, 100.0, fr(0.5));
    });
    let ring = tone_db(&part, KEY_HZ[1], 0.8, 1.5);
    eprintln!("ended but held: {ring:.1} dB");
    assert!(ring > -90.0);
}

#[test]
fn the_soft_pedal_lowers_the_level_by_three_db() {
    let set = harmonic(true, 1.0);
    let play_soft = |soft: f64| {
        play(&set, 0.0, 0.5, &[], &|e| {
            e.set_soft(soft);
            strike(e);
        })
    };
    let diff = rms_db(&play_soft(1.0), 0.1, 0.3) - rms_db(&play_soft(0.0), 0.1, 0.3);
    assert!((diff + 3.0).abs() < 0.05, "{diff} dB");
}

#[test]
fn the_soft_pedal_darkens_a_note_between_two_different_layers() {
    let dark = partials(fr(1.0), RATE, &[(KEY_HZ[0], 0.2, 0.0)]);
    let bright = partials(
        fr(1.0),
        RATE,
        &KEY_HZ
            .map(|hz| (hz * 6.0, 0.1, 0.0))
            .iter()
            .chain(&[(KEY_HZ[0], 0.2, 0.0)])
            .copied()
            .collect::<Vec<_>>(),
    );
    let set =
        crate::test_support::load_layers(RATE, &[30, 100], &["d.wav", "b.wav"], vec![dark, bright]);
    let played = |soft: f64| {
        play(&set, 0.0, 0.6, &[], &|e| {
            e.set_soft(soft);
            e.note_on(40, 90.0, 0);
        })
    };
    let (plain, soft) = (played(0.0), played(1.0));
    let c = |x: &[f32]| crate::test_support::centroid(x, RATE);
    eprintln!("centroid {:.0} Hz, soft {:.0} Hz", c(&plain), c(&soft));
    assert!(c(&soft) < c(&plain) * 0.95);
}

#[test]
fn a_soft_pedal_released_before_a_note_leaves_it_bit_exact() {
    let set = harmonic(true, 1.0);
    let with = play(&set, 0.5, 0.5, &[], &|e| {
        e.set_soft(1.0);
        e.set_soft(0.0);
        strike(e);
    });
    let without = play(&set, 0.5, 0.5, &[], &strike);
    assert!(with == without);
}

#[test]
fn two_hundred_fifty_six_sostenuto_events_in_one_block_are_coalesced_like_the_pedal() {
    let set = harmonic(true, 1.0);
    let mut e = engine(&set, 0.5);
    for i in 0..256usize {
        e.set_sostenuto(i as f64 / 255.0, i);
        e.set_soft(i as f64 / 255.0);
    }
    let sost = e.resonance.coalesced_events(256);
    assert!((7..=8).contains(&sost), "{sost}");
}

#[test]
fn resonance_zero_leaves_the_bank_asleep_and_the_output_as_without_it() {
    let set = harmonic(true, 1.0);
    let script = |e: &mut Engine| {
        e.set_pedal(1.0, 0);
        e.hold_silently(52, 0);
        e.set_sostenuto(1.0, fr(0.1));
        strike(e);
    };
    let mut e = engine(&set, 0.0);
    script(&mut e);
    render(&mut e, fr(1.0));
    assert!(e.resonance_asleep());
    // An engine that had the bank on and switched it off before any note plays the same.
    let mut f = engine(&set, 0.9);
    f.set_resonance(0.0);
    script(&mut f);
    let (a, b) = (
        render(&mut engine_after(&set, &script), fr(1.0)),
        render(&mut f, fr(1.0)),
    );
    assert!(a == b);
}

fn engine_after(set: &Arc<SoundSet>, script: &dyn Fn(&mut Engine)) -> Engine {
    let mut e = engine(set, 0.0);
    script(&mut e);
    e
}

#[test]
fn the_bank_is_silent_and_asleep_when_no_string_is_free() {
    let set = harmonic(true, 1.0);
    let mut e = engine(&set, 1.0);
    strike(&mut e);
    render(&mut e, fr(1.0));
    // Treble strings above the top damper are always free; nothing they are fed rings
    // audibly, and the bank sleeps once the note is gone.
    e.note_off(40, 0.0, 0);
    render(&mut e, fr(10.0));
    assert!(e.resonance_asleep());
}

#[test]
fn blocks_split_anywhere_equal_one_block_bit_for_bit_with_all_three_pedals_moving() {
    let set = harmonic(true, 1.0);
    let script = |e: &mut Engine| {
        e.hold_silently(52, fr(0.05));
        e.note_on(40, 100.0, fr(0.1));
        e.note_on(47, 80.0, fr(0.13));
        e.set_pedal(1.0, fr(0.12));
        e.set_sostenuto(1.0, fr(0.2));
        e.set_soft(1.0);
        e.note_off(52, 0.0, fr(0.3));
        e.note_off(40, 0.0, fr(0.31));
        e.set_pedal(0.4, fr(0.5));
        e.set_sostenuto(0.0, fr(0.55));
        e.set_soft(0.0);
        e.note_on(59, 90.0, fr(0.6));
    };
    let whole = play(&set, 0.8, 1.0, &[], &script);
    for split in [
        1usize, 31, 32, 33, 1_000, 4_801, 5_761, 9_999, 24_001, 40_000,
    ] {
        assert!(
            play(&set, 0.8, 1.0, &[split], &script) == whole,
            "split at {split}"
        );
    }
    assert!(play(&set, 0.8, 1.0, &[37, 1_500, 12_345, 30_000], &script) == whole);
}

#[test]
fn the_pedals_keys_resonance_and_render_allocate_nothing() {
    let set = harmonic(true, 1.0);
    let mut e = engine(&set, 0.5);
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    e.note_on(40, 90.0, 0);
    e.render(&mut l, &mut r);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for i in 0..60u8 {
        e.set_pedal(f64::from(i % 3) / 2.0, usize::from(i));
        e.set_sostenuto(f64::from(i % 2), usize::from(i));
        e.set_soft(f64::from(i % 2));
        e.hold_silently(50 + i % 5, usize::from(i));
        e.note_on(40 + i % 4, 60.0 + f64::from(i), usize::from(i));
        e.set_resonance(f64::from(i % 4) / 3.0 + 0.1);
        e.render(&mut l, &mut r);
        e.note_off(40 + i % 3, 0.0, 5);
        e.note_off(50 + i % 5, 0.0, 6);
        e.render(&mut l, &mut r);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
}

#[test]
fn a_fortissimo_chord_repeated_with_the_pedal_down_keeps_the_bank_in_its_level_band() {
    let set = harmonic(true, 1.0);
    let script = |e: &mut Engine| {
        e.set_pedal(1.0, 0);
        for rep in 0..6 {
            let t = 0.6 * f64::from(rep);
            for (i, key) in [28u8, 35, 40, 47, 52, 56, 59, 64, 67, 71]
                .into_iter()
                .enumerate()
            {
                e.note_on(key, 127.0, fr(t + 0.01 * i as f64));
                e.note_off(key, 0.0, fr(t + 0.5));
            }
        }
    };
    let dry = play(&set, 0.0, 4.0, &[], &script);
    let full = play(&set, 1.0, 4.0, &[], &script);
    let part: Vec<f32> = full.iter().zip(&dry).map(|(f, d)| f - d).collect();
    let (b, d) = (rms_db(&part, 1.0, 3.5), rms_db(&dry, 1.0, 3.5));
    eprintln!("bank {:.1} dB re dry rms at Resonance 1", b - d);
    assert!(b - d <= -3.0, "{} dB", b - d);
}

/// The bank's ring re the dry sum, in dB, for a pedalled v100 C3-E3-G3 chord at `level`.
fn chord_ring_db(set: &Arc<SoundSet>, level: f64) -> f64 {
    let script = |e: &mut Engine| {
        e.set_pedal(1.0, 0);
        for key in [48u8, 52, 55] {
            e.note_on(key, 100.0, fr(0.05));
        }
    };
    let dry = play(set, 0.0, 2.5, &[], &script);
    let with = play(set, level, 2.5, &[], &script);
    let part: Vec<f32> = with.iter().zip(&dry).map(|(f, d)| f - d).collect();
    rms_db(&part, 1.0, 2.0) - rms_db(&dry, 1.0, 2.0)
}

#[test]
fn the_feed_follows_the_square_of_the_level_so_the_top_is_ten_db_over_the_old_top() {
    let set = harmonic(true, 2.5);
    let (half, full) = (chord_ring_db(&set, 0.5), chord_ring_db(&set, 1.0));
    eprintln!("chord ring re dry: {half:.1} dB at 0.5, {full:.1} dB at 1.0");
    // The feed is 12 dB higher at 1 than at 0.5; the longer T60 at 1 is not heard in the window.
    assert!((9.0..=13.0).contains(&(full - half)), "{} dB", full - half);
    assert!(chord_ring_db(&set, 0.1) < half - 10.0);
}

#[test]
fn the_string_of_f6_is_half_free_and_those_below_it_damped_and_above_it_free() {
    let damping = |key, free, pedal| string_damping(crate::SetKind::Grand, key, free, pedal);
    assert_eq!(damping(88, false, 0.0), 1.0);
    assert_eq!(damping(89, false, 0.0), 0.5);
    assert_eq!(damping(90, false, 0.0), 0.0);
    // The pedal lifts a part-strength damper in proportion; a held or caught key is free.
    assert_eq!(damping(89, false, 0.5), 0.25);
    assert_eq!(damping(89, false, 1.0), 0.0);
    assert_eq!(damping(40, false, 0.5), 0.5);
    assert_eq!(damping(89, true, 0.0), 0.0);
    // A harpsichord's string is fully damped on every key.
    assert_eq!(
        string_damping(crate::SetKind::Harpsichord, 100, false, 0.0),
        1.0
    );
}

/// The largest jump between neighbouring frames of the left channel.
fn largest_jump(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// A ringing bank (note over, pedal down) with Resonance at `after` from 1.0 s on: the output
/// from then.
fn ring_then_set(after: f64, secs: f64) -> (Engine, Vec<f32>) {
    let set = harmonic(false, 0.3);
    let mut e = engine(&set, 0.5);
    e.set_pedal(1.0, 0);
    strike(&mut e);
    render(&mut e, fr(1.0));
    let (mut l, _) = render(&mut e, 1);
    e.set_resonance(after);
    l.extend(render(&mut e, fr(secs)).0);
    (e, l)
}

#[test]
fn resonance_to_zero_lets_the_ringing_strings_die_out_without_a_click() {
    let (_, kept) = ring_then_set(0.5, 0.1);
    let (mut e, zeroed) = ring_then_set(0.0, 0.1);
    assert!(
        kept.iter().any(|s| s.abs() > 1e-5),
        "the bank must still ring"
    );
    // The ringing's own slope bounds the step; vanishing in one frame would be the whole level.
    let (own, step) = (largest_jump(&kept), largest_jump(&zeroed));
    assert!(
        step <= own * 1.1,
        "step {step} against the ringing's own {own}"
    );
    assert!(
        zeroed.iter().any(|s| s.abs() > 1e-5),
        "it rings on at level 0"
    );
    render(&mut e, fr(60.0));
    assert!(e.resonance_asleep() && e.is_silent());
    // A new note at level 0 feeds the sleeping bank nothing.
    strike(&mut e);
    render(&mut e, fr(0.5));
    assert!(e.resonance_asleep());
}
