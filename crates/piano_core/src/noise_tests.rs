use crate::noise::{self, NoiseBank};
use crate::test_support::{render, NoiseSpec, ToneSet};
use crate::{Caps, Engine, SoundSet};
use std::sync::Arc;

const RATE: u32 = 48_000;
/// The synthetic set's roots sit at 40, 52, 64, 76; its noises' keys at 40, 52, 64, 76 too.
const KEYS: [u8; 4] = [40, 52, 64, 76];

fn set_with(channels: u16, noises: Option<NoiseSpec>) -> Arc<SoundSet> {
    let mut tones = ToneSet::new(RATE, channels, 4, 2);
    tones.noises = noises;
    tones.load(|_| {})
}

fn set() -> Arc<SoundSet> {
    set_with(2, Some(NoiseSpec::new(RATE, &KEYS)))
}

fn engine_on(set: &Arc<SoundSet>, mechanics: f64) -> Engine {
    let caps = Caps {
        polyphony: 128,
        variation: false,
        ..Caps::default()
    };
    let mut e = Engine::new(set.clone(), caps, f64::from(RATE));
    e.set_mechanics(mechanics);
    e
}

fn power(l: &[f32], r: &[f32]) -> f64 {
    l.iter()
        .chain(r)
        .map(|&s| f64::from(s).powi(2))
        .sum::<f64>()
}

/// What `script` makes the engine play on top of the same script at Mechanics 0: the noises
/// alone, as both channels.
fn noise_of(
    set: &Arc<SoundSet>,
    mechanics: f64,
    frames: usize,
    script: impl Fn(&mut Engine),
) -> (Vec<f32>, Vec<f32>) {
    let mut quiet = engine_on(set, 0.0);
    let mut loud = engine_on(set, mechanics);
    script(&mut quiet);
    script(&mut loud);
    let (ql, qr) = render(&mut quiet, frames);
    let (ll, lr) = render(&mut loud, frames);
    (
        ll.iter().zip(&ql).map(|(a, b)| a - b).collect(),
        lr.iter().zip(&qr).map(|(a, b)| a - b).collect(),
    )
}

/// The energy of `x` at `hz`, by a single-bin DFT.
fn at(x: &[f32], hz: f32) -> f64 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, &s) in x.iter().enumerate() {
        let a = std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(RATE);
        re += f64::from(s) * a.cos();
        im += f64::from(s) * a.sin();
    }
    (re * re + im * im).sqrt() / x.len() as f64
}

/// A held key with no sound: noise-only renders.
fn silent_release(e: &mut Engine, key: u8, velocity: f64, frame: usize) {
    e.hold_silently(key, 0);
    e.note_off(key, velocity, frame);
}

#[test]
fn mechanics_zero_starts_no_noise_voice() {
    let with = set();
    let without = set_with(2, None);
    let play = |e: &mut Engine| {
        e.note_on(52, 90.0, 0);
        e.note_off(52, 64.0, 100);
        e.set_pedal(1.0, 150);
        e.set_pedal(0.0, 400);
    };
    let mut a = engine_on(&with, 0.0);
    let mut b = engine_on(&without, 0.0);
    play(&mut a);
    play(&mut b);
    let (al, ar) = render(&mut a, 2_000);
    let (bl, br) = render(&mut b, 2_000);
    assert_eq!(a.noise_voices(), 0);
    assert_eq!(a.noise_slots(), 0);
    assert!(al == bl && ar == br);
}

#[test]
fn a_set_without_noises_loads_and_plays_none() {
    let set = set_with(2, None);
    assert!(set.noises.is_none());
    let mut e = engine_on(&set, 1.0);
    e.note_on(52, 90.0, 0);
    e.note_off(52, 64.0, 100);
    e.set_pedal(1.0, 150);
    render(&mut e, 1_000);
    assert_eq!(e.noise_voices(), 0);
}

#[test]
fn a_set_with_noises_loads_them_mono_at_their_own_rate() {
    let mut spec = NoiseSpec::new(44_100, &KEYS);
    spec.takes = 2;
    let set = set_with(2, Some(spec));
    let n = set.noises.as_ref().expect("noises");
    assert_eq!(n.sample_rate, 44_100);
    assert_eq!(n.release.len(), 4);
    assert_eq!((n.pedal_down.len(), n.pedal_up.len()), (2, 2));
    assert!(n.samples.iter().all(|s| s.audio.channels == 1));
}

#[test]
fn a_key_between_recorded_keys_plays_the_nearest_noise_not_re_pitched() {
    let set = set();
    let bank = NoiseBank::new(&set, f64::from(RATE)).expect("a bank");
    let file_of = |key: u8| {
        let i = bank.release_of[usize::from(key)].expect("a noise");
        set.noises
            .as_ref()
            .unwrap()
            .release
            .iter()
            .find(|(_, s)| *s == i)
            .unwrap()
            .0
    };
    assert_eq!(file_of(10), 40);
    assert_eq!(file_of(46), 40, "the lower of two equally near");
    assert_eq!(file_of(47), 52);
    assert_eq!(file_of(105), 76);
}

#[test]
fn the_release_noise_level_follows_the_release_velocity_and_zero_plays_as_64() {
    let set = set();
    let level = |velocity: f64| {
        let (l, r) = noise_of(&set, 1.0, 4_000, |e| silent_release(e, 52, velocity, 0));
        (power(&l, &r), l, r)
    };
    let (p127, ..) = level(127.0);
    let (p64, l64, r64) = level(64.0);
    let (p32, ..) = level(32.0);
    let (p0, l0, r0) = level(0.0);
    assert!((p127 / p64 - (127.0f64 / 64.0).powi(2)).abs() < 0.01 * p127 / p64);
    assert!((p64 / p32 - 4.0).abs() < 0.01 * 4.0);
    assert!(l0 == l64 && r0 == r64, "0 is the default 64, bit for bit");
    assert!(p0 > 0.0);
}

#[test]
fn mechanics_scales_the_noise_level_by_four_times_its_square() {
    let set = set();
    let release = |m: f64| noise_of(&set, m, 4_000, |e| silent_release(e, 52, 100.0, 0));
    let peak =
        |(l, r): &(Vec<f32>, Vec<f32>)| l.iter().chain(r).fold(0.0f32, |p, s| p.max(s.abs()));
    let (low, full, half) = (release(0.3), release(1.0), release(0.5));
    let (p_low, p_full, p_half) = (peak(&low), peak(&full), peak(&half));
    // Amplitude 4 m^2: 0.36 at the default 0.3, 1.0 at 0.5, 4 at 1 (12 dB over the source).
    assert!((p_full / p_half - 4.0).abs() < 0.04, "{}", p_full / p_half);
    assert!((p_low / p_half - 0.36).abs() < 0.01, "{}", p_low / p_half);
    eprintln!(
        "synthetic release noise peak: 0.3 {p_low:.5}, 0.5 {p_half:.5}, 1.0 {p_full:.5} (4 m^2 over the source's gain)"
    );
    // The pedal noise follows the same law.
    let pedal = |m: f64| {
        let (l, r) = noise_of(&set, m, 4_000, |e| e.set_pedal(1.0, 0));
        peak(&(l, r))
    };
    assert!((pedal(1.0) / pedal(0.3) - 4.0 / 0.36).abs() < 0.2);
    assert_eq!(pedal(0.0), 0.0, "Mechanics 0 is silent");
}

#[test]
fn a_release_noise_starts_on_the_frame_of_the_note_off() {
    let set = set();
    let (l, r) = noise_of(&set, 1.0, 1_000, |e| silent_release(e, 52, 90.0, 333));
    assert!(l[..333].iter().chain(&r[..333]).all(|&s| s == 0.0));
    assert!(l[333..400].iter().chain(&r[333..400]).any(|&s| s != 0.0));
}

#[test]
fn a_note_off_with_the_pedal_down_or_above_f6_starts_no_release_noise() {
    let set = set();
    // Half pedal (0.55) is at or over 0.5 for the rule and under 0.6 for the pedal noise.
    let mut e = engine_on(&set, 1.0);
    e.set_pedal(0.55, 0);
    e.note_on(52, 90.0, 0);
    e.note_off(52, 64.0, 300);
    render(&mut e, 600);
    assert_eq!(e.noise_voices(), 0, "pedal down: no damper falls");

    let mut e = engine_on(&set, 1.0);
    e.note_on(90, 90.0, 0);
    e.note_off(90, 64.0, 10);
    render(&mut e, 64);
    assert_eq!(e.noise_voices(), 0, "F#6: no damper");
    e.note_on(89, 90.0, 0);
    e.note_off(89, 64.0, 10);
    render(&mut e, 64);
    assert_eq!(e.noise_voices(), 1, "F6 has one");
    e.note_on(52, 90.0, 0);
    e.note_off(52, 64.0, 10);
    render(&mut e, 64);
    assert_eq!(e.noise_voices(), 2);
}

#[test]
fn a_note_off_of_a_key_that_is_not_held_starts_no_noise() {
    let set = set();
    let mut e = engine_on(&set, 1.0);
    e.note_off(52, 64.0, 0);
    render(&mut e, 64);
    assert_eq!(e.noise_voices(), 0);
    e.note_on(52, 64.0, 0);
    e.note_off(52, 64.0, 5);
    e.note_off(52, 64.0, 9);
    render(&mut e, 64);
    assert_eq!(e.noise_voices(), 1, "the second note-off finds the key up");
}

#[test]
fn the_pedal_coming_up_starts_only_the_pedal_up_noise() {
    let set = set();
    let keys = [40, 44, 48, 52, 56, 60, 64, 70];
    let mut e = engine_on(&set, 1.0);
    e.set_pedal(1.0, 0);
    for key in keys {
        e.note_on(key, 80.0, 1);
    }
    let (down, _) = render(&mut e, 2_000);
    assert_eq!(e.noise_voices(), 1, "the pedal going down");
    assert!(at(&down, NoiseSpec::DOWN_HZ) > 5.0 * at(&down, NoiseSpec::UP_HZ));
    // The down noise is over (0.3 s) when the keys come up under the pedal, then it lifts.
    render(&mut e, 14_000);
    for (i, key) in keys.into_iter().enumerate() {
        e.note_off(key, 64.0, 10 + i);
    }
    render(&mut e, 64);
    assert_eq!(e.noise_voices(), 0, "no release noise under the pedal");
    e.set_pedal(0.0, 0);
    let (up, _) = render(&mut e, 2_000);
    assert_eq!(e.noise_voices(), 1);
    // The notes' own sound has no energy at these tones; the up noise does.
    assert!(at(&up, NoiseSpec::UP_HZ) > 5.0 * at(&up, NoiseSpec::RELEASE_HZ));
}

#[test]
fn many_notes_released_under_the_pedal_give_one_pedal_up_noise() {
    let set = set();
    let mut e = engine_on(&set, 1.0);
    e.set_pedal(1.0, 0);
    let keys: Vec<u8> = (40..60).collect();
    for &k in &keys {
        e.note_on(k, 80.0, 1);
    }
    render(&mut e, 20_000);
    for &k in &keys {
        e.note_off(k, 64.0, 10);
    }
    e.set_pedal(0.0, 50);
    render(&mut e, 256);
    assert_eq!(e.noise_voices(), 1);
}

#[test]
fn a_pedal_hovering_between_0_45_and_0_55_starts_no_noise() {
    let set = set();
    let mut e = engine_on(&set, 1.0);
    for i in 0..40 {
        e.set_pedal(if i % 2 == 0 { 0.45 } else { 0.55 }, i * 64);
    }
    render(&mut e, 40 * 64);
    assert_eq!(e.noise_voices(), 0);
}

#[test]
fn a_pedal_down_noise_starts_once_and_not_again_until_the_pedal_has_been_up() {
    let set = set();
    let steps = [
        0.7, 0.5, 0.9, 0.45, 1.0, // never under 0.4: one down noise
        0.3, // up
        0.5, 0.65, // down again
    ];
    // Each step's noise is over (0.3 s) before the next; count what each step started.
    let mut e = engine_on(&set, 1.0);
    let mut started = Vec::new();
    for v in steps {
        e.set_pedal(v, 0);
        render(&mut e, 64);
        started.push(e.noise_voices());
        render(&mut e, 14_500);
    }
    assert_eq!(started, vec![1, 0, 0, 0, 0, 1, 0, 1]);
}

#[test]
fn pedal_takes_alternate_and_the_pedal_noise_is_centred() {
    let mut spec = NoiseSpec::new(RATE, &KEYS);
    spec.takes = 2;
    let set = set_with(2, Some(spec));
    let amp_of_press = |e: &mut Engine, up: bool| {
        e.set_pedal(if up { 0.0 } else { 1.0 }, 0);
        let (l, r) = render(e, 14_500);
        assert!(l == r, "centred");
        l.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    };
    let mut e = engine_on(&set, 1.0);
    let down1 = amp_of_press(&mut e, false);
    let up1 = amp_of_press(&mut e, true);
    let down2 = amp_of_press(&mut e, false);
    let up2 = amp_of_press(&mut e, true);
    let down3 = amp_of_press(&mut e, false);
    assert!((down2 / down1 - 2.0).abs() < 0.05, "{down1} {down2}");
    assert!((down3 / down1 - 1.0).abs() < 0.05);
    assert!((up2 / up1 - 2.0).abs() < 0.05);
}

#[test]
fn the_noise_pool_never_steals_a_note_voice_and_a_note_never_steals_a_noise() {
    let set = set();
    let mut e = engine_on(&set, 1.0);
    for key in 30..60u8 {
        e.note_on(key, 80.0, 0);
    }
    let notes = e.active_voices();
    for key in 30..60u8 {
        e.note_off(key, 64.0, 5);
    }
    render(&mut e, 64);
    assert_eq!(e.noise_voices(), noise::MAX_VOICES);
    assert_eq!(e.active_voices(), notes);
    // A tiny polyphony: notes steal each other all day, the noises stand.
    let caps = Caps {
        polyphony: 2,
        variation: false,
        ..Caps::default()
    };
    let mut e = Engine::new(set.clone(), caps, f64::from(RATE));
    e.set_mechanics(1.0);
    for key in 30..40u8 {
        e.note_on(key, 80.0, 0);
        e.note_off(key, 64.0, 1);
    }
    render(&mut e, 64);
    let sounding = e.noise_voices();
    for key in 50..60u8 {
        e.note_on(key, 80.0, 0);
    }
    render(&mut e, 64);
    assert_eq!(e.noise_voices(), sounding);
    assert_eq!(sounding, 10);
}

#[test]
fn the_seventeenth_noise_fades_the_oldest_without_a_step() {
    let set = set();
    let reference = |count: usize| {
        let mut e = engine_on(&set, 1.0);
        for _ in 0..count {
            silent_release(&mut e, 52, 100.0, 0);
        }
        render(&mut e, 2_000)
    };
    let (l16, _) = reference(16);
    let (l17, _) = reference(17);
    // 17 identical noises: 16 whole ones and the displaced one's fade; the extra is the
    // fade's share of one noise, falling linearly over 20 ms.
    let fade_frames = (noise::FADE_SECS * f64::from(RATE)) as usize;
    let one: Vec<f32> = l16.iter().map(|s| s / 16.0).collect();
    let mut worst = 0.0f32;
    for i in (0..fade_frames).step_by(7) {
        if one[i].abs() < 1e-3 {
            continue;
        }
        let share = (l17[i] - l16[i]) / one[i];
        let want = 1.0 - (i + 1) as f32 / fade_frames as f32;
        worst = worst.max((share - want).abs());
    }
    assert!(worst < 0.02, "the fade departs from a line by {worst}");
    for i in fade_frames + 5..2_000 {
        assert!((l17[i] - l16[i]).abs() < 1e-6, "frame {i}");
    }
}

#[test]
fn the_seventeenth_noise_leaves_sixteen_sounding_and_frees_the_slot_after_the_fade() {
    let set = set();
    let mut e = engine_on(&set, 1.0);
    for _ in 0..17 {
        silent_release(&mut e, 52, 100.0, 0);
    }
    render(&mut e, 10);
    assert_eq!(e.noise_voices(), 16);
    assert_eq!(e.noise_slots(), 17);
    render(&mut e, 2_000);
    assert_eq!(e.noise_slots(), 16);
}

#[test]
fn reset_silences_the_pool_and_the_same_notes_then_render_the_same() {
    let set = set();
    let play = |e: &mut Engine| {
        e.note_on(52, 90.0, 0);
        e.note_on(64, 70.0, 20);
        e.note_off(52, 50.0, 200);
        e.set_pedal(1.0, 300);
        e.note_off(64, 0.0, 400);
        e.set_pedal(0.0, 900);
        render(e, 2_000)
    };
    let mut e = engine_on(&set, 0.6);
    let first = play(&mut e);
    silent_release(&mut e, 40, 100.0, 0);
    e.reset();
    assert_eq!(e.noise_slots(), 0);
    let (l, r) = render(&mut e, 500);
    assert!(l.iter().chain(&r).all(|&s| s == 0.0));
    assert!(play(&mut e) == first, "after reset");
    assert!(play(&mut engine_on(&set, 0.6)) == first, "a fresh engine");
}

#[test]
fn two_blocks_split_anywhere_equal_one_block_bit_for_bit_with_noises_sounding() {
    let set = set();
    // (frame, what): notes, releases, a pedal press and lift.
    let script: [(usize, u8); 8] = [
        (0, 0),
        (10, 1),
        (200, 2),
        (330, 3),
        (400, 4),
        (700, 5),
        (900, 6),
        (1_100, 7),
    ];
    let apply = |e: &mut Engine, at: usize, what: u8| match what {
        0 => e.note_on(52, 90.0, at),
        1 => e.note_on(64, 70.0, at),
        2 => e.note_off(52, 40.0, at),
        3 => e.set_pedal(1.0, at),
        4 => e.note_off(64, 0.0, at),
        5 => e.note_on(60, 100.0, at),
        6 => e.set_pedal(0.0, at),
        _ => e.note_off(60, 127.0, at),
    };
    let total = 4_000;
    let mut whole = engine_on(&set, 0.8);
    for (at, what) in script {
        apply(&mut whole, at, what);
    }
    let reference = render(&mut whole, total);
    for split in [
        1, 31, 32, 33, 199, 200, 331, 400, 401, 1_099, 1_100, 1_101, 3_999,
    ] {
        let mut e = engine_on(&set, 0.8);
        for (at, what) in script.into_iter().filter(|(at, _)| *at < split) {
            apply(&mut e, at, what);
        }
        let (mut l, mut r) = render(&mut e, split);
        for (at, what) in script.into_iter().filter(|(at, _)| *at >= split) {
            apply(&mut e, at - split, what);
        }
        let (l2, r2) = render(&mut e, total - split);
        l.extend(l2);
        r.extend(r2);
        let first = l.iter().zip(&reference.0).position(|(a, b)| a != b);

        assert!(
            (l, r) == reference,
            "split at {split}: first differing frame {first:?}"
        );
    }
    assert!(power(&reference.0, &reference.1) > 0.0);
}

#[test]
fn a_release_noise_sits_at_its_keys_place_and_width_scales_the_spread() {
    let set = set();
    let balance = |key: u8, width: f64| {
        let mut quiet = engine_on(&set, 0.0);
        let mut loud = engine_on(&set, 1.0);
        for e in [&mut quiet, &mut loud] {
            e.set_width(width);
            silent_release(e, key, 100.0, 0);
        }
        let (ql, qr) = render(&mut quiet, 2_000);
        let (ll, lr) = render(&mut loud, 2_000);
        let l: f64 = ll
            .iter()
            .zip(&ql)
            .map(|(a, b)| f64::from(a - b).powi(2))
            .sum();
        let r: f64 = lr
            .iter()
            .zip(&qr)
            .map(|(a, b)| f64::from(a - b).powi(2))
            .sum();
        10.0 * (l / r).log10()
    };
    assert!(balance(30, 1.0) > 1.0, "a low key leans left");
    assert!(balance(88, 1.0) < -1.0, "a high key leans right");
    assert!(balance(30, 0.0).abs() < 1e-6, "Width 0 centres it");
    assert!(balance(30, 0.5).abs() < balance(30, 1.0).abs());
}

#[test]
fn a_noise_runs_at_the_hosts_rate_whatever_rate_the_file_has() {
    // A file at 24 kHz plays at the host's 48 kHz: its 0.3 s still last 0.3 s.
    let set = set_with(2, Some(NoiseSpec::new(24_000, &KEYS)));
    let mut e = engine_on(&set, 1.0);
    silent_release(&mut e, 52, 100.0, 0);
    render(&mut e, 12_000);
    assert_eq!(e.noise_slots(), 1);
    render(&mut e, 4_000);
    assert_eq!(e.noise_slots(), 0);
}

#[test]
fn starting_and_rendering_noises_allocates_nothing() {
    let set = set();
    let mut e = engine_on(&set, 1.0);
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    e.note_on(52, 90.0, 0);
    e.render(&mut l, &mut r);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for i in 0..40usize {
        let key = 36 + (i % 30) as u8;
        e.note_on(key, 80.0, 0);
        e.note_off(key, 64.0, 3);
        e.set_pedal(if i % 2 == 0 { 1.0 } else { 0.0 }, 100);
        e.render(&mut l, &mut r);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
    assert!(e.noise_slots() > 0);
}

#[test]
fn a_release_noise_on_a_stereo_set_keeps_its_own_pan_at_width_1_3() {
    // The noise's placement is its pan law alone: the M/S side stage is for the voices.
    let set = set();
    let (l, r) = {
        let script = |e: &mut Engine| {
            e.set_width(1.3);
            silent_release(e, 40, 100.0, 0);
        };
        noise_of(&set, 1.0, 4_000, script)
    };
    let (gl, gr) = crate::width::pan_gains(crate::width::key_position(40), 0.5 * 1.3);
    let want = f64::from(gl / gr).powi(2);
    let got = power(&l, &[]) / power(&r, &[]);
    assert!((got / want - 1.0).abs() < 1e-3, "{got} against {want}");
}

#[test]
fn the_noises_do_not_excite_the_resonance_bank() {
    // A ringing note under the pedal keeps the bank awake and every string free; the pedal
    // noises (2 kHz and 700 Hz tones) must pass it by, so Resonance changes nothing of them.
    let set = set();
    let noise_with = |resonance: f64| {
        let part = |mechanics: f64| {
            let mut e = engine_on(&set, mechanics);
            e.set_resonance(resonance);
            e.set_pedal(1.0, 0);
            e.note_on(52, 90.0, 0);
            e.note_off(52, 64.0, 6_000);
            e.set_pedal(0.0, 12_000);
            render(&mut e, 20_000).0
        };
        let (loud, quiet) = (part(1.0), part(0.0));
        loud.iter()
            .zip(&quiet)
            .map(|(a, b)| a - b)
            .collect::<Vec<f32>>()
    };
    let (with, without) = (noise_with(1.0), noise_with(0.0));
    let worst = with
        .iter()
        .zip(&without)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(worst < 1e-5, "the bank answered the noises by {worst}");
}

#[test]
fn a_release_and_a_pedal_noise_leave_a_sleeping_bank_asleep() {
    let set = set();
    let mut e = engine_on(&set, 1.0);
    e.set_resonance(1.0);
    silent_release(&mut e, 52, 100.0, 100);
    e.set_pedal(1.0, 2_000);
    e.set_pedal(0.0, 6_000);
    render(&mut e, 12_000);
    assert!(e.resonance_asleep());
}

#[test]
fn a_waiting_or_sounding_noise_keeps_the_engine_from_being_silent() {
    let set = set();
    let mut e = engine_on(&set, 1.0);
    assert!(e.is_silent());
    silent_release(&mut e, 52, 100.0, 500);
    render(&mut e, 400);
    assert!(!e.is_silent(), "the release noise waits for its frame");
    render(&mut e, 200);
    assert_eq!(e.noise_voices(), 1);
    assert!(!e.is_silent());
    render(&mut e, 20_000);
    assert!(e.is_silent());
}

#[test]
fn a_key_above_127_is_not_aliased_onto_a_key_it_shares_its_low_bits_with() {
    let set = set();
    let mut e = engine_on(&set, 1.0);
    e.hold_silently(52 + 128, 0);
    e.note_off(52, 64.0, 0);
    render(&mut e, 64);
    assert_eq!(
        e.noise_voices(),
        0,
        "key 180 is no key, so key 52 was never held"
    );
}
