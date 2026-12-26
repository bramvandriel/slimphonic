//! Six renders of the whole engine with every feature on, each pinned to a hash of the output
//! bits: a stereo 48 kHz set and a mono 32 kHz set, each played at 44.1 and 48 kHz, and the mono
//! set again as an electric one (Drive, Chorus and Tremolo up) at both rates; plus one pin on
//! the piano's chorus voicing. They pin what the engine sounds like to the bit, so a
//! refactoring that must not change the sound shows it here.
//!
//! The hashes pin Linux and Windows x86-64 (`x86-64-v2`), each with its own value (`pin`):
//! another target's libm may round a `sin` or `exp2` differently. A deliberate change of the sound
//! updates them in the same commit, with the reason in its message.
//!
//! K3 moved the layer trim from the engine into the sets' `gain` (`balance.rs`): the same
//! factor, but multiplied into the gain before the voice's product instead of inside it, so
//! the f32 rounding differs. Rendered before and after, the four outputs differ by at most one
//! ulp of the peak (1.2e-7), so the hashes were re-pinned once for that.
//!
//! K3's half damper on F6 re-pinned them again: no scenario plays F6, but the resonance bank
//! has a string there, which is now half free, so the bank's output changed (E6 and F#6 render
//! as before: `damper_tests`).
//!
//! P3 added two renders of the mono set as an electric one with Drive, Chorus and Tremolo up,
//! and a pin on the piano's chorus voicing (`ChorusSettings::electric_piano` through the
//! engine's mapping of the Chorus knob), so a change in the `chorus` crate that alters the
//! piano's sound fails here. The four grand hashes did not move.
//!
//! The electric chorus's sweep became a triangle and its wet gained a 150 Hz low cut (Bram,
//! 2026-11-23), which re-pinned the two electric renders and the chorus pin. The four grand
//! hashes did not move.
//!
//! The voices' pan now follows the Mixer's curve (`stereo::constant_power_unity`, Bram
//! 2026-11-30), which re-pinned the six renders (the chorus pin is mono-in and did not move).
//!
//! D2 re-pinned the two electric renders: their Drive (0.6) is now the soft clip in `ep_fx.rs`,
//! not `warmth` (Bram, 2026-11-22). The four grand hashes and the chorus pin did not move.

//! The soft clip's ADAA quotient lost its f32 rounding noise (the antiderivative is f64), which
//! re-pinned the two electric renders: the difference is -100 dB RMS and -53 to -57 dB for the
//! largest sample, re the render's peak. The four grand hashes and the chorus pin did not move.
//!
//! 2026-11-22 re-pinned all six: the damper T60 range (0.9 s to 0.22 s), Resonance's squared
//! feed gain (the scenarios run it at 0.8) and Mechanics' 4 m^2 noise gain (they run it at
//! 0.6) each change the bits. The chorus pin did not move.

//! The wobble fixes re-pinned the six scenario renders: every loop is levelled at load (its own
//! smoothed level divided out, `set::level_loop`), which moves the bits of each looped file;
//! the follow-up levels the loop after its cross-fade, not before, and limits the turn-up to
//! 10 dB, which moves them again. With both fixes off (no levelling, no unison cap) the six
//! and the damper pins reproduce the values they had before the first fix, bit for bit. The
//! chorus pin did not move.

use crate::manifest::SetKind;
use crate::test_support::{NoiseSpec, ToneSet};
use crate::{Caps, Engine, SoundSet};
use std::sync::Arc;

/// Frames rendered: 1.25 s at 48 kHz, long enough for the blend fade, a pedal and a steal.
const FRAMES: usize = 60_000;
const BLOCK: usize = 256;

/// One thing the script does, at an absolute frame (`SetWidth` at the start of a block).
#[derive(Clone, Copy)]
enum Ev {
    On(u8, f64),
    Off(u8),
    Pedal(f64),
    Sostenuto(f64),
    Soft(f64),
    Hold(u8),
    Width(f64),
}

/// A synthetic set with noises: four roots a minor third apart (36 39 42 45, so the stereo set's
/// keys get unison voices), two layers centred at 30 and 60 (a velocity between them blends).
fn set(rate: u32, channels: u16, kind: SetKind) -> Arc<SoundSet> {
    let mut tones = ToneSet::new(rate, channels, 4, 2);
    tones.layer_amps = vec![1.0, 0.8];
    let mut noises = NoiseSpec::new(rate, &[36, 39, 42, 45]);
    noises.takes = 2;
    tones.noises = Some(noises);
    tones.load(|m| {
        m.kind = kind;
        for (r, root) in m.roots.iter_mut().enumerate() {
            root.midi = 36 + 3 * r as u8;
            root.cents = 4.0 * r as f32;
        }
    })
}

/// Blend pairs, a pedal with its noises, sostenuto, soft, silent holds, a Width glide down and
/// up, and five more notes than the polyphony of 6 holds (a steal).
fn script() -> Vec<(usize, Ev)> {
    let mut s = vec![
        (0, Ev::On(38, 45.0)),
        (0, Ev::On(41, 100.0)),
        (300, Ev::On(44, 70.0)),
        (3_000, Ev::Hold(37)),
        (4_000, Ev::Pedal(1.0)),
        (6_000, Ev::Sostenuto(1.0)),
        (7_000, Ev::Soft(0.8)),
        (7_200, Ev::On(40, 60.0)),
        (9_000, Ev::Off(38)),
        (9_500, Ev::Off(37)),
        (12_000, Ev::Width(0.4)),
        (15_000, Ev::Pedal(0.0)),
        (15_500, Ev::Sostenuto(0.0)),
        (16_000, Ev::Off(41)),
        (18_000, Ev::Width(1.3)),
        (20_000, Ev::Soft(0.0)),
    ];
    for (i, key) in [36u8, 39, 42, 45, 43, 38, 41, 44].into_iter().enumerate() {
        s.push((21_000 + 150 * i, Ev::On(key, 30.0 + 11.0 * i as f64)));
    }
    s.push((30_000, Ev::Off(44)));
    s.push((31_000, Ev::Off(36)));
    s.push((31_100, Ev::Off(45)));
    s
}

/// FNV-1a over the bit patterns of every sample, left then right.
fn hash(left: &[f32], right: &[f32]) -> u64 {
    left.iter()
        .chain(right)
        .fold(0xcbf2_9ce4_8422_2325, |h, s| {
            s.to_bits()
                .to_le_bytes()
                .iter()
                .fold(h, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
        })
}

/// Plays the script on an engine with every feature on, in blocks cut at the script's events.
fn render_scenario(file_rate: u32, channels: u16, host_rate: u32) -> u64 {
    render_kind(file_rate, channels, host_rate, SetKind::Grand)
}

/// [`render_scenario`] for a set of `kind`; an electric one plays with its three effects up and
/// the tremolo's rate changed mid-script.
fn render_kind(file_rate: u32, channels: u16, host_rate: u32, kind: SetKind) -> u64 {
    let caps = Caps {
        polyphony: 6,
        ..Caps::default()
    };
    let mut engine = Engine::new(set(file_rate, channels, kind), caps, f64::from(host_rate));
    engine.set_tune_cents(30.0);
    engine.set_resonance(0.8);
    engine.set_mechanics(0.6);
    engine.set_width(1.3);
    engine.set_drive(0.6);
    engine.set_chorus(0.7);
    engine.set_tremolo(0.5);
    engine.set_tremolo_rate(5.5);
    let (mut left, mut right) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let events = script();
    let mut next = 0;
    let mut at = 0;
    let mut pairs_seen = 0;
    let mut unisons_seen = 0;
    while at < FRAMES {
        // A block ends at BLOCK frames or where the next event waits, so events land on their
        // own frame offsets and the Width changes at a block start.
        let mut end = (at + BLOCK).min(FRAMES);
        if let Some(&(frame, _)) = events.get(next) {
            if frame > at {
                end = end.min(frame);
            }
        }
        while let Some(&(frame, ev)) = events.get(next).filter(|(f, _)| *f <= at) {
            debug_assert!(frame == at || frame < end);
            match ev {
                Ev::On(key, velocity) => engine.note_on(key, velocity, 0),
                Ev::Off(key) => engine.note_off(key, 64.0, 0),
                Ev::Pedal(v) => engine.set_pedal(v, 0),
                Ev::Sostenuto(v) => engine.set_sostenuto(v, 0),
                Ev::Soft(v) => engine.set_soft(v),
                Ev::Hold(key) => engine.hold_silently(key, 0),
                Ev::Width(w) => {
                    engine.set_width(w);
                    engine.set_tremolo_rate(3.0 + 2.0 * w);
                }
            }
            next += 1;
        }
        engine.render(&mut left[at..end], &mut right[at..end]);
        pairs_seen = pairs_seen.max(engine.blend_pairs());
        unisons_seen = unisons_seen.max(engine.unison_voices());
        at = end;
    }
    assert!(pairs_seen > 0, "the script never blended two layers");
    assert_eq!(
        unisons_seen > 0,
        channels == 2,
        "unison voices on a stereo set only"
    );
    assert!(left.iter().chain(&right).any(|s| s.abs() > 0.05), "silent");
    hash(&left, &right)
}

/// Per system: the platform's C maths library rounds the last bit differently.
fn pin(linux: u64, windows: u64) -> u64 {
    if cfg!(windows) {
        windows
    } else {
        linux
    }
}

#[test]
fn the_stereo_48_khz_set_at_44_1_khz_renders_to_its_pinned_bits() {
    let pinned = pin(0xd3e6b6f603cd4441, 0xc3c6c78548dd3c0a);
    assert_eq!(render_scenario(48_000, 2, 44_100), pinned);
}

#[test]
fn the_stereo_48_khz_set_at_48_khz_renders_to_its_pinned_bits() {
    let pinned = pin(0xbf2a7111aae92fa4, 0xa51add7f16a02598);
    assert_eq!(render_scenario(48_000, 2, 48_000), pinned);
}

#[test]
fn the_mono_32_khz_set_at_44_1_khz_renders_to_its_pinned_bits() {
    let pinned = pin(0x08758903ad90f1af, 0x121391398173ff66);
    assert_eq!(render_scenario(32_000, 1, 44_100), pinned);
}

#[test]
fn the_mono_32_khz_set_at_48_khz_renders_to_its_pinned_bits() {
    let pinned = pin(0x21f366099b6efbe7, 0x166ab5e03d725782);
    assert_eq!(render_scenario(32_000, 1, 48_000), pinned);
}

#[test]
fn the_mono_32_khz_set_as_an_electric_one_at_44_1_khz_renders_to_its_pinned_bits() {
    assert_eq!(
        render_kind(32_000, 1, 44_100, SetKind::Electric),
        pin(0x76c39a88dcb7c47d, 0x5332b79dfddb10c1)
    );
}

#[test]
fn the_mono_32_khz_set_as_an_electric_one_at_48_khz_renders_to_its_pinned_bits() {
    assert_eq!(
        render_kind(32_000, 1, 48_000, SetKind::Electric),
        pin(0xde15a089d9ef6e6d, 0xac305921e1d77f89)
    );
}

/// The chorus alone, as the piano uses it: the Chorus knob at its top (the crate's mix 0.5) on
/// a fixed stereo signal, in blocks of 256. A change to `ChorusSettings::electric_piano`, the
/// knob's mapping or the chorus crate's sound shows here, in the piano's own test.
#[test]
fn the_pianos_chorus_voicing_renders_to_its_pinned_bits() {
    let frames = 48_000;
    let tones = crate::test_support::partials(
        frames,
        48_000,
        &[(196.0, 0.3, 0.0), (523.0, 0.2, 1.0), (1900.0, 0.1, 2.0)],
    );
    let mut left = tones.clone();
    let mut right: Vec<f32> = tones.iter().map(|t| 0.6 * t).collect();
    let mut fx = crate::ep_fx::EpFx::new(48_000.0);
    fx.set_chorus(1.0);
    for (l, r) in left.chunks_mut(256).zip(right.chunks_mut(256)) {
        fx.process(l, r);
    }
    assert_eq!(hash(&left, &right), 0xa791d4e0b4e4dbd4);
}
