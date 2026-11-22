use crate::test_support::{level_db, render, ToneSet};
use crate::unison::{self, detune_cents};
use crate::{Caps, Engine, SoundSet};
use std::sync::Arc;

const RATE: u32 = 48_000;

/// A stereo set like the grand's shape: roots a minor third apart (36 39 42 45), two layers
/// centred at 30 and 60, every file the same 220 Hz tone, so a unison voice is told from its
/// note by what it reads (`Engine::unison_source`), not by ear.
fn grand() -> Arc<SoundSet> {
    let mut tones = ToneSet::new(RATE, 2, 4, 2);
    tones.hz = Some(220.0);
    tones.load(|m| {
        for (r, root) in m.roots.iter_mut().enumerate() {
            root.midi = 36 + 3 * r as u8;
        }
    })
}

fn engine(set: &Arc<SoundSet>, polyphony: usize) -> Engine {
    engine_with(set, polyphony, true)
}

fn engine_with(set: &Arc<SoundSet>, polyphony: usize, unison: bool) -> Engine {
    let caps = Caps {
        polyphony,
        unison,
        variation: false,
    };
    Engine::new(set.clone(), caps, f64::from(RATE))
}

#[test]
fn no_key_below_a1_gets_a_unison_voice() {
    // Roots 30 33 36 39: keys 30..=32 sit under A1 (33) and have none, 33 and up do.
    let mut tones = ToneSet::new(RATE, 2, 4, 2);
    tones.hz = Some(220.0);
    let set = tones.load(|m| {
        for (r, root) in m.roots.iter_mut().enumerate() {
            root.midi = 30 + 3 * r as u8;
        }
    });
    let mut e = engine(&set, 8);
    for key in 30..=32u8 {
        e.note_on(key, 90.0, 0);
        assert_eq!(e.unisons_of(key), 0, "key {key}");
    }
    for key in 33..=36u8 {
        e.note_on(key, 90.0, 0);
        assert_eq!(e.unisons_of(key), 1, "key {key}");
    }
}

#[test]
fn the_unison_detune_follows_the_register() {
    for (key, cents) in [
        (33u8, 0.5),
        (42, 0.5),
        (43, 1.0),
        (66, 1.0),
        (67, 1.5),
        (90, 1.5),
        (91, 2.0),
        (108, 2.0),
    ] {
        assert_eq!(detune_cents(key), cents, "key {key}");
    }
    // The plan's ratio is the other root's re-pitch plus the detune: key 45 reads root 42 up
    // three semitones and one cent.
    let set = grand();
    let own = crate::keymap::plan(&set, f64::from(RATE));
    let plan = unison::plan(&set, &own, f64::from(RATE));
    let expected = 2f64.powf((3.0 + 0.01) / 12.0);
    assert!((plan[45].unwrap().ratio / expected - 1.0).abs() < 1e-9);
}

#[test]
fn the_unison_reads_the_root_on_the_other_side_of_the_key() {
    let mut e = engine(&grand(), 8);
    // (key, the root its own voice reads, the root the unison reads), as indices of 36 39 42 45.
    for (key, unison_root) in [
        (37u8, 1), // above 36: the root above
        (38, 0),   // nearest 39, which is above it: the root below
        (42, 1),   // on a root: the one below
        (36, 1),   // on the bottom root: the one above
        (45, 2),   // on the top root: the one below
    ] {
        e.reset();
        e.note_on(key, 90.0, 0);
        assert_eq!(
            e.unison_source(key).map(|s| s.0),
            Some(unison_root),
            "key {key}"
        );
    }
}

#[test]
fn a_unison_reads_the_nearest_layer_alone_and_is_never_a_blend_pair() {
    let mut e = engine(&grand(), 8);
    // Velocity 45 sits between the layers centred at 30 and 60: the note blends two voices.
    e.note_on(37, 45.0, 0);
    assert_eq!(e.blend_pairs(), 1);
    assert_eq!(e.voices_of(37), 2);
    assert_eq!(e.unisons_of(37), 1);
    let (_, layer) = e.unison_source(37).unwrap();
    // 45 is nearer 60 by the law's own measure only at 46; either way one layer, one voice.
    assert!(layer < 2);
    assert_eq!(e.active_voices(), 1);
}

#[test]
fn a_mono_set_has_no_unison() {
    let tones = ToneSet::new(32_000, 1, 4, 2);
    let mut e = Engine::new(
        tones.load(|m| {
            for (r, root) in m.roots.iter_mut().enumerate() {
                root.midi = 36 + 3 * r as u8;
            }
        }),
        Caps {
            polyphony: 8,
            ..Caps::default()
        },
        32_000.0,
    );
    e.set_width(1.3);
    for key in [36u8, 37, 40, 45] {
        e.note_on(key, 90.0, 0);
    }
    assert_eq!(e.unison_voices(), 0);
}

#[test]
fn width_asks_for_the_unison_from_above_half() {
    let mut e = engine(&grand(), 8);
    e.set_width(0.5);
    e.note_on(37, 90.0, 0);
    assert_eq!(e.unison_voices(), 0);
    e.set_width(0.6);
    e.note_on(38, 90.0, 0);
    assert_eq!(e.unison_voices(), 1);
    let mut e = engine_with(&grand(), 8, false);
    e.set_width(0.6);
    e.note_on(37, 90.0, 0);
    assert_eq!(e.unison_voices(), 0);
}

#[test]
fn the_unison_is_minus_6_db_at_full_amount_and_follows_width_between() {
    let set = grand();
    let level_of_unison = |width: f64| {
        let part = |on: bool| {
            let mut e = engine_with(&set, 8, on);
            e.set_width(1.3);
            e.note_on(42, 90.0, 0);
            let (l, _) = render(&mut e, 4800);
            e.set_width(width);
            let (l2, _) = render(&mut e, 24_000);
            [l, l2].concat()
        };
        let (with, without) = (part(true), part(false));
        let only: Vec<f32> = with.iter().zip(&without).map(|(a, b)| a - b).collect();
        level_db(&only[20_000..]) - level_db(&without[20_000..])
    };
    // At 1.3 the unison alone is a note at -6 dB (the test set's tones give equal levels).
    let full = level_of_unison(1.3);
    assert!((full + 6.0).abs() < 0.6, "{full} dB");
    // Width 0.9 is half the amount (-6 dB more), 0.5 none.
    let half = level_of_unison(0.9);
    assert!((half + 12.0).abs() < 1.0, "{half} dB");
}

#[test]
fn at_most_sixteen_unison_voices_sound_and_the_oldest_fades_in_20_ms() {
    let mut e = engine(&grand(), 64);
    // Ten keys have a unison in this set; the pedal lets each key hold two notes: 20 notes.
    e.set_pedal(1.0, 0);
    for _ in 0..2 {
        for key in 36..46u8 {
            e.note_on(key, 90.0, 0);
        }
    }
    assert_eq!(e.active_voices(), 20);
    assert_eq!(
        e.unison_voices(),
        16,
        "the cap is no polyphony: all 20 notes sound"
    );
    assert_eq!(
        e.unison_active_slots(),
        20,
        "the four oldest are still fading"
    );
    render(&mut e, (0.010 * f64::from(RATE)) as usize);
    assert_eq!(e.unison_active_slots(), 20, "still fading at 10 ms");
    render(&mut e, (0.012 * f64::from(RATE)) as usize);
    assert_eq!(e.unison_active_slots(), 16, "gone after 22 ms");
    assert_eq!(e.active_voices(), 20);
}

#[test]
fn a_unison_voice_is_released_and_stolen_with_its_note() {
    let mut e = engine(&grand(), 2);
    e.note_on(37, 90.0, 0);
    e.note_on(40, 90.0, 0);
    assert_eq!(e.unison_voices(), 2);
    // A third note steals the quieter-or-older note, unison included.
    e.note_on(43, 90.0, 0);
    assert_eq!(e.active_voices(), 2);
    assert_eq!(e.unison_voices(), 2);
    // The stolen note's unison went with it, the other note keeps its own.
    let kept: Vec<u8> = [37u8, 40, 43]
        .into_iter()
        .filter(|&k| e.unison_source(k).is_some())
        .collect();
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().all(|&k| e.voices_of(k) == 1));
    // A note off damps both voices of a note: the note and its unison end together.
    let mut e = engine(&grand(), 8);
    e.note_on(40, 90.0, 0);
    e.note_off(40, 0.0, 0);
    render(&mut e, RATE as usize);
    assert_eq!(e.voices_of(40) + e.unisons_of(40), 0);
    assert_eq!(e.unison_active_slots(), 0);
}

#[test]
fn a_held_pedal_keeps_the_unison_ringing_with_its_note() {
    let mut e = engine(&grand(), 8);
    e.set_pedal(1.0, 0);
    e.note_on(40, 90.0, 0);
    e.note_off(40, 0.0, 100);
    render(&mut e, 2 * RATE as usize);
    assert_eq!(e.unisons_of(40), 1);
    assert_eq!(e.voices_of(40), 1);
}

#[test]
fn two_blocks_split_anywhere_equal_one_block_with_unison_variation_and_a_width_glide() {
    let set = grand();
    let play = |split: usize| {
        let mut e = Engine::new(
            set.clone(),
            Caps {
                polyphony: 8,
                ..Caps::default()
            },
            f64::from(RATE),
        );
        e.set_resonance(0.5);
        e.note_on(37, 90.0, 0);
        let (mut l, mut r) = render(&mut e, 1000);
        // The glide runs from here; the split falls somewhere inside it.
        e.set_width(1.3);
        e.note_on(40, 100.0, 500);
        e.note_off(37, 0.0, 2_000);
        e.set_pedal(1.0, 3_000);
        let (a, b) = render(&mut e, split);
        l.extend(a);
        r.extend(b);
        let (a, b) = render(&mut e, 9_000 - split);
        l.extend(a);
        r.extend(b);
        (l, r)
    };
    let whole = play(9_000);
    for split in [1, 31, 32, 33, 500, 2_000, 3_001, 4_500] {
        assert!(play(split) == whole, "split at {split}");
    }
    assert!(whole.0 != whole.1);
}

#[test]
fn unison_width_variation_and_the_bank_allocate_nothing() {
    let set = grand();
    let mut e = Engine::new(
        set,
        Caps {
            polyphony: 8,
            ..Caps::default()
        },
        f64::from(RATE),
    );
    e.set_resonance(0.5);
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    e.note_on(40, 90.0, 0);
    e.render(&mut l, &mut r);
    let allocs = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for i in 0..80u8 {
        e.set_width(f64::from(i % 7) * 0.2);
        e.note_on(36 + i % 10, 60.0 + f64::from(i), usize::from(i));
        e.set_pedal(f64::from(i % 3) / 2.0, usize::from(i));
        e.render(&mut l, &mut r);
        e.note_off(36 + i % 10, 0.0, 5);
        e.render(&mut l, &mut r);
    }
    e.reset();
    assert_eq!(alloc_counter::thread_alloc_count(), allocs.0);
    assert_eq!(alloc_counter::thread_free_count(), allocs.1);
}

/// The grand's shape with the unison's source holding more of its strike than the note: two
/// stereo roots (36 and 39) whose files carry their own natural decay up to a loop at 3 s, the
/// note's (root 39) of 4 s, its unison's (root 36) of 12 s. With `from_strike` the decays say
/// the file does not hold them: the files are flat and the engine's model alone is the decay.
fn slow_unison_source(from_strike: bool) -> Arc<SoundSet> {
    use crate::manifest::{Decay, LoopPoints};
    use crate::test_support::{flattened_tone, write_set, SampleSpec};
    let decay = |tau: f32| Decay {
        a: 1.0,
        tau1_secs: tau,
        tau2_secs: tau,
        from_strike,
    };
    let loop_start = 3 * u64::from(RATE);
    let spec = |file: &'static str, tau: f32| {
        let held_from = if from_strike { 0 } else { loop_start };
        let tone = flattened_tone(RATE, 4.0, 220.0, held_from, &decay(tau));
        let audio = tone.iter().flat_map(|&s| [s, s]).collect::<Vec<f32>>();
        SampleSpec {
            file,
            loop_points: Some(LoopPoints {
                start: loop_start,
                end: (audio.len() / 2) as u64,
                seam_mismatch: 0.1,
            }),
            audio,
        }
    };
    let dir = test_tmp::TestDir::new("piano-slow-unison");
    write_set(
        dir.path(),
        RATE,
        2,
        vec![
            vec![spec("a.wav", 12.0), spec("a.wav", 12.0)],
            vec![spec("b.wav", 4.0), spec("b.wav", 4.0)],
        ],
    );
    let path = dir.join("manifest.json");
    let mut manifest = crate::manifest::Manifest::read(&path).expect("read the manifest back");
    for (r, root) in manifest.roots.iter_mut().enumerate() {
        root.midi = 36 + 3 * r as u8;
        for s in &mut root.samples {
            s.decay = Some(decay(if r == 0 { 12.0 } else { 4.0 }));
        }
    }
    manifest.write(&path).expect("write the patched manifest");
    Arc::new(SoundSet::load(dir.path()).expect("the set loads"))
}

/// The unison's rms over its note's, at the strike and at each of `times` seconds, for a note of
/// the slow-unison set (note 39).
fn unison_shares(set: &Arc<SoundSet>, times: &[f64], capped: bool) -> (f64, Vec<f64>) {
    let render_all = |unison: bool| {
        let mut e = engine_with(set, 8, unison);
        e.unison_cap = capped;
        e.note_on(39, 90.0, 0);
        render(&mut e, 20 * RATE as usize)
    };
    let (with_l, with_r) = render_all(true);
    let (alone_l, alone_r) = render_all(false);
    // The note is the same with and without its unison, so the difference is the unison alone.
    let rms =
        |x: &[f32]| (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len() as f64).sqrt();
    let share_at = |from_secs: f64| {
        let a = (from_secs * f64::from(RATE)) as usize;
        let range = a..a + RATE as usize / 2;
        let mut sum = 0.0;
        for (with, alone) in [(&with_l, &alone_l), (&with_r, &alone_r)] {
            let uni: Vec<f32> = range.clone().map(|i| with[i] - alone[i]).collect();
            sum += rms(&uni) / rms(&alone[range.clone()]);
        }
        sum / 2.0
    };
    (share_at(0.2), times.iter().map(|&t| share_at(t)).collect())
}

#[test]
fn the_unison_holds_its_designed_level_against_its_note_over_a_20_s_tail() {
    let times = [2.0, 6.0, 12.0, 19.0];
    let (early, shares) = unison_shares(&slow_unison_source(false), &times, true);
    assert!(early > 0.0);
    for (t, share) in times.iter().zip(shares) {
        // Never above its designed level, and not cut far below it either (the unison's re-pitch
        // makes its own model age 19 % faster, which is why it sinks over the tail).
        assert!(
            (0.35 * early..=1.02 * early).contains(&share),
            "at {t} s the unison is {share} of its note, {early} at the strike"
        );
    }
}

#[test]
fn a_unison_whose_files_do_not_hold_their_decay_is_not_capped_by_it() {
    // The cap divides two envelopes the files do not hold: built, it would turn the unison down
    // by their ratio. Not built, the render is the one with the cap switched off, bit for bit.
    let set = slow_unison_source(true);
    let times = [6.0, 12.0];
    assert_eq!(
        unison_shares(&set, &times, true),
        unison_shares(&set, &times, false)
    );
}

#[test]
fn a_unison_with_the_cap_switched_off_is_not_held_to_its_note() {
    let set = slow_unison_source(false);
    let times = [6.0, 12.0];
    let (_, held) = unison_shares(&set, &times, true);
    let (_, free) = unison_shares(&set, &times, false);
    for ((t, held), free) in times.iter().zip(held).zip(free) {
        assert!(free > 1.3 * held, "at {t} s: {free} free, {held} held");
    }
}
