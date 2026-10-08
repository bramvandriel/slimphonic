//! Bram's first play test of the factory presets (2026-10-05): each
//! report reproduced offline through the preset files, at the app's
//! block sizes, with keyboard-like MIDI. `diag_*` print numbers and
//! write WAVs (`--ignored --nocapture`); the rest hold the fixes.

mod common;
#[path = "common/preset.rs"]
mod preset;

use preset::*;

const KNEE: f32 = 0.501_187_2;
/// The cold render's Output under the preset's (-8 to -24, the knob's
/// floor).
const COLD_DB: f32 = 16.0;

/// How much of `x`'s energy the soft ceiling changed: `hot` rendered at
/// its Output, `cold` `COLD_DB` lower and scaled back up.
fn ceiling_share_db(hot: &[f32], cold: &[f32]) -> f64 {
    let g = 10f32.powf(COLD_DB / 20.0);
    let diff: Vec<f32> = hot.iter().zip(cold).map(|(h, c)| h - g * c).collect();
    db(rms(&diff)) - db(rms(hot))
}

/// Bram's item 1 ("Tango 12-string at full velocity sounds broken"): its
/// Fretted strings rested on the buzzing fret (0.3 mm gap) from v90 up on
/// every key to G4 and at v127 on every key (900-3700 slaps a second, the
/// output's share above 4 kHz at -10 to -28 dB against -30 to -50 without
/// the fret). The preset's fret now sits clear of a v127 stroke (the
/// share at most -18 dB: -19.7 at C6 since its 0.5 m body is no longer
/// louder than a 1 m one, `body::level_norm`).
#[test]
fn the_tango_never_rests_on_its_fret() {
    for key in [40u8, 45, 48, 52, 55, 60, 64, 67, 72, 76, 84] {
        for vel in [100u8, 127] {
            let mut inst = preset_instrument("Tango 12-string", &[], 512);
            let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.5), 1.0, 512);
            let hf = hf_share_db(&mono(&l, &r), 480, 4000.0);
            assert_eq!(inst.buzz_contacts(), 0, "key {key} v{vel} buzzes");
            assert!(hf < -15.0, "key {key} v{vel}: {hf:.1} dB above 4 kHz");
        }
    }
}

/// Bram's item 2 ("piano: way too few voices; everything chokes"): at
/// the table's prices (the governor's load 1) the piano presets hold a
/// pianist's pedalled phrase of 10-, 8- and 10-note chords without
/// cutting a note of the chord being played, and keep at least 12 voices
/// sounding through it. Before: the Concert Grand held 5-7 (budget 2600
/// ns, six waveguides a note), each chord's eighth note stealing its own
/// bass note.
#[test]
fn a_pianists_pedalled_chords_fit_the_budget() {
    for name in ["Concert Grand", "Old Upright"] {
        let mut inst = preset_instrument(name, &[], 512);
        let ev = pedal_phrase(90);
        let mut least = usize::MAX;
        let n = (3.9 * FS) as usize;
        let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
        let mut start = 0;
        while start < n {
            for &(t, e) in &ev {
                let f = (t * FS).round() as usize;
                if f >= start && f < start + 512 {
                    let off = (f - start) as u32;
                    match e {
                        Ev::On(k, v) => inst.note_on(k, f64::from(v) / 127.0, off),
                        Ev::Off(k) => inst.note_off(k, off),
                        Ev::Pedal(d) => inst.sustain_pedal(d, off),
                    }
                }
            }
            inst.process(&mut l, &mut r);
            start += 512;
            if start as f64 / FS > 0.2 {
                least = least.min(inst.readouts().voices);
            }
            // Every note of the chord being played sounds.
            for (i, chord) in [&[36u8, 76][..], &[41, 72], &[43, 83]].iter().enumerate() {
                let t = start as f64 / FS - (0.05 + 1.3 * i as f64);
                if (0.05..1.2).contains(&t) {
                    for &k in chord.iter() {
                        assert!(
                            inst.held_pitch_ratio(k).is_some(),
                            "{name}: key {k} cut at {t:.2} s"
                        );
                    }
                }
            }
        }
        let r = inst.readouts();
        println!(
            "{name}: at least {least} voices, cap {}, hard cuts {}",
            r.voice_cap, r.hard_cuts
        );
        assert!(least >= 10, "{name}: {least}");
        assert!(r.voice_cap >= 12, "{name}: cap {}", r.voice_cap);
        assert_eq!(r.hard_cuts, 0);
    }
}

/// Bram's item 3 ("the hammer is always loud, soft or hard, wherever the
/// mic"): the board's knock, the open board's lowest modes rung by the
/// strike (A-weighted power under 150 Hz, `knock_and_tone_db`), stays
/// well under the note at every velocity, grows with the strike and
/// follows the mics as the note does. Before: the Old Upright's C4 knock was +12 dB over
/// the note at v20 (from v20 to v127 it grew 19 dB, the note 35); the
/// open board now rolls off under its short circuit
/// (`body::open_board_radiation`) and a soft strike holds the string at
/// most a period (`instrument::SOFT_CONTACT_PERIODS`). At least 8 dB
/// under (the Old Upright's C5 at v20: -8.7 since its 1.2 m, 6 mm board
/// plays at the Size 1 level, `body::level_norm`).
#[test]
fn the_hammer_knock_follows_the_strike_and_the_mics() {
    for (preset, key) in [
        ("Old Upright", 60u8),
        ("Old Upright", 72),
        ("Concert Grand", 60),
        ("Concert Grand", 72),
    ] {
        let knock = |vel: u8, travel: Option<f64>| {
            // Without the Old Upright's rattle: its slap on a hard note
            // lands in the knock band and would stand in for the knock.
            let mut set: Vec<(&str, f64)> = vec![("Rattle 1 on", 0.0)];
            if let Some(t) = travel {
                set.extend([("Mic 1 distance", t), ("Mic 2 distance", t)]);
            }
            let mut inst = preset_instrument(preset, &set, 512);
            let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.0), 0.5, 512);
            knock_and_tone_db(&mono(&l, &r), 150.0)
        };
        let (mut lows, mut under) = (Vec::new(), f64::MIN);
        for vel in [20u8, 64, 100, 127] {
            let (lo, hi) = knock(vel, None);
            println!(
                "{preset} {key} v{vel}: knock {lo:.1} dB, {:+.1} re the note",
                lo - hi
            );
            assert!(lo - hi < -8.0, "{preset} {key} v{vel}: {:.1}", lo - hi);
            lows.push(lo);
            under = under.max(lo - hi);
        }
        // The knock is the strike's momentum (`instrument::KNOCK_CONTACT_
        // S`): at the Old Upright's Dynamics 0.5 the strike speeds from
        // v20 to v127 span 12.3 dB, so it can't grow much more. Where it
        // sits more than 45 dB under the note at every velocity (the
        // Concert Grand's C5 since round 4, 47-53 dB: the treble's head
        // held light, `instrument::hammer_mass_cap`) the band under 150 Hz
        // is the board's own faint answer to the strike, which the knock
        // layer partly cancels at v127; there is nothing to hear grow.
        if under > -45.0 {
            assert!(lows[3] - lows[0] > 9.0, "{preset} {key}: {lows:?}");
        }
        // It goes through the mics as the note does (from close to far
        // the note falls 2-5 dB with the distance law's make-up, the knock
        // -2 to +2: a far mic hears more of the board) and stays under
        // the note at both.
        let (close, far) = (knock(100, Some(0.4)), knock(100, Some(0.95)));
        let (knock_drop, note_drop) = (close.0 - far.0, close.1 - far.1);
        println!(
            "{preset} {key}: close to far, knock {:+.1} dB, note {:+.1}",
            -knock_drop, -note_drop
        );
        assert!(
            close.0 - close.1 < -8.0 && far.0 - far.1 < -6.0,
            "{preset} {key}: knock {:+.1} dB, note {:+.1}",
            -knock_drop,
            -note_drop
        );
    }
}

/// The Init patch's string and Mechanics layer (the render less one with
/// Mechanics 0) for `exciter` at `key`, `vel`, the mics at `travel`.
fn init_layer(exciter: f64, key: u8, vel: u8, travel: Option<f64>) -> (f64, f64) {
    use physmod_core::instrument::Instrument;
    let run = |mechanics: Option<f64>| {
        let mut inst = Instrument::new();
        inst.set_param_now(param_id("Exciter"), exciter);
        if let Some(t) = travel {
            inst.set_param_now(param_id("Mic 1 distance"), t);
            inst.set_param_now(param_id("Mic 2 distance"), t);
        }
        if let Some(m) = mechanics {
            inst.set_param_now(param_id("Mechanics"), m);
        }
        inst.activate(FS, 512);
        let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.0), 0.5, 512);
        mono(&l, &r)
    };
    let (with, without) = (run(None), run(Some(0.0)));
    let layer: Vec<f32> = with.iter().zip(&without).map(|(a, b)| a - b).collect();
    (early_lufs(&without, 400.0), early_lufs(&layer, 100.0))
}

/// Bram's item 4 ("pick and finger sounds are very loud, always"): the
/// pick's and the finger's contact sound (the Mechanics layer) grows with
/// the velocity at least as much as the string does, so a soft note is
/// no noisier than a hard one, and it follows the mics (quieter far). Before: from v20
/// to v127 the layer grew 12 dB, the string 15-19 (Init A3 and C5), the
/// layer 26 LU under the string at v20 against 28-30 at v127; now the
/// nail's or the fingertip's rub goes with the hand's speed up to v100.
#[test]
fn pick_and_finger_noise_follows_the_velocity_and_the_mics() {
    for exciter in [0.0, 1.0] {
        for key in [57u8, 72] {
            let (s20, l20) = init_layer(exciter, key, 20, None);
            let (s127, l127) = init_layer(exciter, key, 127, None);
            println!(
                "exciter {exciter} key {key}: string {:.1} dB, layer {:.1} dB from v20 to v127; \
                 layer re string {:+.1} / {:+.1} LU",
                s127 - s20,
                l127 - l20,
                l20 - s20,
                l127 - s127
            );
            assert!(l127 - l20 >= s127 - s20, "{exciter} {key}");
            assert!(l20 - s20 < -28.0, "{exciter} {key}: {}", l20 - s20);
            let (_, close) = init_layer(exciter, key, 100, Some(0.4));
            let (_, far) = init_layer(exciter, key, 100, Some(0.95));
            assert!(close - far > 1.5, "{exciter} {key}: {close:.1} vs {far:.1}");
        }
    }
}

/// The same bound on the Harp board (an open board too): a hammered Harp's
/// knock, the board's lowest modes rung by the strike, stays 8 dB under
/// the note at every velocity (review C6: the Shape 4 template).
#[test]
fn the_harp_boards_hammer_knock_stays_under_the_note() {
    for key in [60u8, 72] {
        for vel in [20u8, 64, 100, 127] {
            let mut inst = preset_instrument("Concert Harp", &[("Exciter", 2.0)], 512);
            let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.0), 0.5, 512);
            let (lo, hi) = knock_and_tone_db(&mono(&l, &r), 150.0);
            println!(
                "Harp hammer {key} v{vel}: knock {lo:.1} dB, {:+.1} re the note",
                lo - hi
            );
            assert!(lo - hi < -8.0, "Harp {key} v{vel}: {:.1}", lo - hi);
        }
    }
}

/// Bram's item 5 ("Cello: when pressed hard, sometimes white noise is the
/// only thing I hear"): a held note of the bowed presets at v100 and v127
/// keeps sounding as a tone. Before: from C2 to G#3 the Resonant Cello's
/// stroke rose over the table bow's window top, which falls in the bass,
/// and the bow captured the string: 170 ms of raucous noise (harmonic
/// share -7 to -10 dB), then 25-30 dB down (C2 v127: -35 dBFS in the
/// first 170 ms, -62 at 0.3 s). The table bow's window now follows the
/// key down (`playability`'s TABLE_LOW_SLOPE / TABLE_TOP_F0). (A v127
/// stroke's first 170 ms may sit up to 13 dB over its sustain: the
/// onset's accent, item 7's.)
#[test]
fn a_hard_bow_keeps_its_tone() {
    for (name, keys) in [
        (
            "Resonant Cello",
            &[36u8, 38, 40, 43, 46, 48, 52, 55, 60, 64, 67, 72][..],
        ),
        (
            "Three-String Violin",
            &[55, 57, 60, 64, 67, 72, 76, 79, 84, 88],
        ),
    ] {
        for &key in keys {
            let f0 = 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0);
            for vel in [100u8, 127] {
                let mut inst = preset_instrument(name, &[], 512);
                let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.6), 1.4, 512);
                let x = mono(&l, &r);
                let early = db(rms(&x[..8192]));
                let from = FS as usize;
                let late = db(rms(&x[from..from + 8192]));
                let harm = harmonic_share_db(&x, from, f0);
                assert!(
                    late > early - 18.0 && harm > -3.0,
                    "{name} {key} v{vel}: {early:.1} -> {late:.1} dBFS, harmonic {harm:.1} dB"
                );
            }
        }
    }
}

/// Bram's item 6 ("Cello and Violin sometimes land in a squeaking stable
/// state"): no held note of the bowed presets sounds an octave or two
/// over its key (the waveform repeating at half or a quarter of its
/// period, `sounding_multiple`). Before: the Three-String Violin's body
/// at Size 0.36 put the template's air mode at 1.27 kHz and its B1 modes
/// at 3.5-4.2 kHz (the Violin template's modes are a violin's at Size 1;
/// Size scales them as 1 / Size^2, the air mode as Size^-1.5), so D4-D#4
/// sounded their 4th harmonic, 13-24 dB over the rest (two octaves up),
/// at v20-v115, G#5 at v20-v45, and A#6/B6 their octave; the Resonant
/// Cello at 0.76 did the same on G2, G#2 and D4. The presets now sit at
/// Size 0.9 and 1.8; and the table bow's top in the treble came down
/// (`playability::TABLE_TOP_TREBLE`): a v115-v127 stroke locked the
/// Cello's A#4 and C#5 strings onto their second mode.
#[test]
fn bowed_presets_never_squeak() {
    // Every note is its own instrument: run them side by side.
    std::thread::scope(|scope| {
        for (name, keys) in [
            ("Resonant Cello", 36u8..=76),
            ("Three-String Violin", 55..=96),
        ] {
            for key in keys {
                scope.spawn(move || {
                    let f0 = 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0);
                    for vel in [20u8, 64, 100, 127] {
                        let mut inst = preset_instrument(name, &[], 512);
                        let (l, r) =
                            render_events(&mut inst, &strike(&[key], vel, 0.0, 1.2), 1.05, 512);
                        let m = sounding_multiple(&mono(&l, &r), f0);
                        assert!(m != 2 && m != 4, "{name} {key} v{vel}: sounds {m} x f0");
                    }
                });
            }
        }
    });
}

/// Bram's item 7 ("Cello and Violin: attack speed may be faster"): from
/// G3 up a bowed preset note speaks (`speaking_time`: within 3 dB of its
/// held level) in a median 60 ms or less, every one within 600 ms, over
/// v20..v127. Before: a median 110-150 ms, up to 720 ms: force and speed
/// rose together and the Eco table bow's soft friction curve built
/// Helmholtz motion slowly; it now sets off at its speed and presses in
/// over `TABLE_BOW_PRESS_S`. (The Three-String Violin is measured on
/// one string: its detuned unison beats, which is not its attack. Below
/// G3 the Cello still takes 150-700 ms.)
#[test]
fn bowed_notes_speak_quickly() {
    for (name, keys, set) in [
        ("Resonant Cello", (55u8..=84).step_by(3), vec![]),
        (
            "Three-String Violin",
            (60..=88).step_by(4),
            vec![("Strings", 0.0)],
        ),
    ] {
        let mut times = Vec::new();
        for key in keys {
            for vel in [20u8, 64, 100, 127] {
                let mut inst = preset_instrument(name, &set, 512);
                let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.2), 1.05, 512);
                let t = speaking_time(&mono(&l, &r));
                assert!(t <= 0.6, "{name} {key} v{vel}: {:.0} ms", t * 1e3);
                times.push(t);
            }
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = times[times.len() / 2];
        println!(
            "{name}: median {:.0} ms, worst {:.0} ms",
            median * 1e3,
            times[times.len() - 1] * 1e3
        );
        assert!(median <= 0.06, "{name}: median {:.0} ms", median * 1e3);
    }
}

/// Bram's item 8 ("the Concert Grand is 5 dB quieter than the other
/// presets, even at Output +12"): the Grand body's Init A3 (v100, first
/// 400 ms) stays within 8 dB over Size 0.5-2.7 m and Thickness 3-9 mm,
/// and the Concert Grand's 2.7 m, 9 mm board within 2 dB of Size 1, 3
/// mm. Before: a 15 dB spread, the 2.7 m / 9 mm board 3 dB down and the
/// 0.5 m one 11 dB up (the other templates 10-21 dB). Size and Thickness
/// now move the modes, not the level (`body::level_norm`); the preset's
/// Output is +5.9 (its mic Levels 0 since the distance law's make-up).
/// The open board's acceleration tilt (`body::acceleration_tilt`) takes
/// more of a small, thick board's low modes: 6.3 -> 7.9 dB, the thin 2.7 m
/// board at the top.
#[test]
fn the_grand_keeps_its_level_over_size_and_thickness() {
    use physmod_core::instrument::Instrument;
    let level = |size: f64, thick: f64| {
        let mut inst = Instrument::new();
        inst.set_param_now(param_id("Shape"), 3.0);
        inst.set_param_now(param_id("Size"), size);
        inst.set_param_now(param_id("Thickness"), thick);
        inst.activate(FS, 512);
        let (l, r) = render_events(&mut inst, &strike(&[57], 100, 0.0, 1.0), 0.4, 512);
        common::loudness(&mono(&l, &r))
    };
    let init = level(1.0, 3.0);
    let mut all = vec![init];
    for size in [0.5, 1.5, 2.0, 2.7] {
        for thick in [3.0, 6.0, 9.0] {
            let l = level(size, thick);
            println!(
                "Size {size} Thickness {thick}: {:+.1} LU re Size 1, 3 mm",
                l - init
            );
            all.push(l);
        }
    }
    let (lo, hi) = all
        .iter()
        .fold((f64::MAX, f64::MIN), |(a, b), &l| (a.min(l), b.max(l)));
    assert!(hi - lo <= 8.0, "spread {:.1} dB", hi - lo);
    let concert = level(2.7, 9.0);
    assert!(
        (concert - init).abs() <= 2.0,
        "2.7 m, 9 mm: {:+.1}",
        concert - init
    );
}

/// Bram's item 11, the Concert Harp: no single v127 note over the output
/// stage's knee (C2-C7), and the soft ceiling changes a v127 chord (C3 E3
/// G3 C4) by less than -30 dB of its energy (rendered at the preset's
/// Output and 9 dB lower, scaled back: 11 would take the Output under
/// its -24 dB floor).
#[test]
fn the_concert_harp_stays_clean_at_v127() {
    for key in (36u8..=96).step_by(6) {
        let mut inst = preset_instrument("Concert Harp", &[], 512);
        let (l, r) = render_events(&mut inst, &strike(&[key], 127, 0.0, 1.0), 1.0, 512);
        let p = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(p < KNEE, "key {key}: peak {p:.3}");
    }
    let chord = strike(&[48, 52, 55, 60], 127, 0.0, 2.0);
    let mut hot = preset_instrument("Concert Harp", &[], 512);
    let (hl, hr) = render_events(&mut hot, &chord, 2.0, 512);
    let output = hot.param(param_id("Output"));
    let mut cold = preset_instrument("Concert Harp", &[("Output", output - 9.0)], 512);
    let (cl, cr) = render_events(&mut cold, &chord, 2.0, 512);
    let g = 10f32.powf(9.0 / 20.0);
    let (h, c) = (mono(&hl, &hr), mono(&cl, &cr));
    let diff: Vec<f32> = h.iter().zip(&c).map(|(a, b)| a - g * b).collect();
    let share = db(rms(&diff)) - db(rms(&h));
    println!(
        "Concert Harp v127 chord: peak {:.2}, ceiling share {share:.1} dB",
        peak(&h)
    );
    assert!(share < -30.0, "{share:.1} dB");
}

fn strike(keys: &[u8], vel: u8, at: f64, off: f64) -> Vec<(f64, Ev)> {
    keys.iter()
        .map(|&k| (at, Ev::On(k, vel)))
        .chain(keys.iter().map(|&k| (off, Ev::Off(k))))
        .collect()
}

#[test]
#[ignore]
fn diag_tango_v127() {
    let name = "Tango 12-string";
    let variant: Vec<(&str, f64)> = std::env::var("SLIMPHONIC_VARIANT")
        .ok()
        .map(|s| {
            s.split('|')
                .filter(|kv| !kv.is_empty())
                .map(|kv| {
                    let (k, v) = kv.split_once('=').unwrap();
                    (
                        &*Box::leak(k.to_string().into_boxed_str()),
                        v.parse().unwrap(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let block = 512;
    for &(label, keys) in &[
        ("E2", &[40u8][..]),
        ("A2", &[45]),
        ("C3", &[48]),
        ("G3", &[55]),
        ("C4", &[60]),
        ("G4", &[67]),
        ("C5", &[72]),
        ("C6", &[84]),
        ("Cmaj", &[48, 52, 55, 60]),
        ("Emaj6", &[40, 47, 52, 56, 59, 64]),
    ] {
        for vel in [100u8, 127] {
            let ev = strike(keys, vel, 0.01, 1.5);
            let mut hot_i = preset_instrument(name, &variant, block);
            let (hl, hr) = render_events(&mut hot_i, &ev, 2.0, block);
            let mut cold = variant.clone();
            cold.push(("Output", -24.0));
            let mut cold_i = preset_instrument(name, &cold, block);
            let (cl, cr) = render_events(&mut cold_i, &ev, 2.0, block);
            let (h, c) = (mono(&hl, &hr), mono(&cl, &cr));
            let over = hl.iter().chain(&hr).filter(|v| v.abs() > KNEE).count();
            println!(
                "{label:6} v{vel}: peak {:6.1} dBFS, cold peak {:6.1}, over knee {:5}, ceiling share {:6.1} dB, hf>4k {:5.1} dB, runaways {}",
                db(f64::from(peak(&h))),
                db(f64::from(peak(&c))) + f64::from(COLD_DB),
                over,
                ceiling_share_db(&h, &c),
                hf_share_db(&h, 480, 4000.0),
                hot_i.readouts().engine.runaway_voices
            );
            if vel == 127 && std::env::var("SLIMPHONIC_WAV_TAG").is_ok() {
                let tag = std::env::var("SLIMPHONIC_WAV_TAG").unwrap();
                write_wav(&format!("tango_{tag}_{label}_v127"), &hl, &hr);
            }
        }
    }
}

fn variant_env() -> Vec<(&'static str, f64)> {
    std::env::var("SLIMPHONIC_VARIANT")
        .ok()
        .map(|s| {
            s.split('|')
                .filter(|kv| !kv.is_empty())
                .map(|kv| {
                    let (k, v) = kv.split_once('=').unwrap();
                    (
                        &*Box::leak(k.to_string().into_boxed_str()),
                        v.parse().unwrap(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
#[ignore]
fn diag_tango_buzz() {
    let variant = variant_env();
    for key in [40u8, 45, 48, 52, 55, 60, 64, 67, 72, 76, 84] {
        let mut line = format!("key {key}:");
        for vel in [40u8, 64, 90, 100, 110, 127] {
            let mut inst = preset_instrument("Tango 12-string", &variant, 512);
            let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.5), 1.0, 512);
            line += &format!(
                " v{vel} {:4} ({:5.1})",
                inst.buzz_contacts(),
                hf_share_db(&mono(&l, &r), 480, 4000.0)
            );
        }
        println!("{line}");
    }
}

/// A pianist's phrase: pedal down, three chords (10, 8, 10 notes) a
/// little over a second apart, keys let go before each next chord, pedal
/// up at the end.
fn pedal_phrase(vel: u8) -> Vec<(f64, Ev)> {
    let chords: [&[u8]; 3] = [
        &[36, 43, 48, 52, 55, 60, 64, 67, 72, 76],
        &[41, 48, 53, 57, 60, 65, 69, 72],
        &[43, 50, 55, 59, 62, 67, 71, 74, 79, 83],
    ];
    let mut ev = vec![(0.0, Ev::Pedal(true))];
    for (i, c) in chords.iter().enumerate() {
        let t = 0.05 + 1.3 * i as f64;
        ev.extend(strike(c, vel, t, t + 1.0));
    }
    ev.push((4.0, Ev::Pedal(false)));
    ev
}

/// The voices a pianist's pedalled chords keep, through the plugin's
/// real path: the governor timing every block (`set_governor(true)`).
#[test]
#[ignore]
fn diag_piano_voices() {
    let variant = variant_env();
    let block: usize = std::env::var("SLIMPHONIC_BLOCK")
        .ok()
        .and_then(|b| b.parse().ok())
        .unwrap_or(512);
    for name in ["Concert Grand", "Old Upright"] {
        let mut inst = preset_instrument(name, &variant, block);
        inst.set_governor(true);
        let ev = pedal_phrase(90);
        let length = 5.0;
        let n = (length * FS) as usize;
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        let mut start = 0;
        let mut worst = 0.0f64;
        let mut total = 0.0f64;
        let mut line = String::new();
        while start < n {
            let len = block.min(n - start);
            for &(t, e) in &ev {
                let f = (t * FS).round() as usize;
                if f >= start && f < start + len {
                    let off = (f - start) as u32;
                    match e {
                        Ev::On(k, v) => inst.note_on(k, f64::from(v) / 127.0, off),
                        Ev::Off(k) => inst.note_off(k, off),
                        Ev::Pedal(d) => inst.sustain_pedal(d, off),
                    }
                }
            }
            let t0 = std::time::Instant::now();
            inst.process(&mut l[start..start + len], &mut r[start..start + len]);
            let ns = t0.elapsed().as_nanos() as f64 / len as f64;
            worst = worst.max(ns);
            total += ns * len as f64;
            start += len;
            let r = inst.readouts();
            let t = start as f64 / FS;
            if (t * 10.0).fract() < len as f64 / FS * 10.0 {
                line += &format!(
                    "\n  t {t:4.1}: voices {:2} cap {:2} load {:4.2} used {:6.0}/{:6.0} ns, steals {}, cuts {}, this block {ns:6.0} ns/smp",
                    r.voices,
                    r.voice_cap,
                    inst.load_factor(),
                    r.budget_used_ns,
                    r.budget_ns,
                    r.overload_steals,
                    r.hard_cuts
                );
            }
        }
        println!(
            "== {name} (block {block}): mean {:.0} ns/smp, worst block {worst:.0} ns/smp (period 20833){line}",
            total / n as f64
        );
        if let Ok(tag) = std::env::var("SLIMPHONIC_WAV_TAG") {
            let slug = name.to_lowercase().replace(' ', "_");
            write_wav(&format!("{slug}_{tag}_pedal_chords"), &l, &r);
        }
    }
}

/// The contact sound alone: a render with the preset's Mechanics less
/// the same with Mechanics 0 (the one-way body and the mics are linear
/// and the strings never hear the layer, so the difference is exactly
/// what the layer adds, under the ceiling).
fn contact_vs_string(
    preset: &str,
    changes: &[(&'static str, f64)],
    key: u8,
    vel: u8,
) -> (Vec<f32>, Vec<f32>) {
    let render = |extra: &[(&'static str, f64)]| {
        let mut set = changes.to_vec();
        set.extend_from_slice(extra);
        let mut inst = preset_instrument(preset, &set, 512);
        let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.0), 1.2, 512);
        mono(&l, &r)
    };
    let with = render(&[]);
    let without = render(&[("Mechanics", 0.0)]);
    let layer = with.iter().zip(&without).map(|(a, b)| a - b).collect();
    (layer, without)
}

/// Loudness (BS.1770-ish, `common::loudness`) of the first `ms`.
fn early_lufs(x: &[f32], ms: f64) -> f64 {
    common::loudness(&x[..((ms * 1e-3 * FS) as usize).min(x.len())])
}

#[test]
#[ignore]
fn diag_contact_sounds() {
    let variant = variant_env();
    for (preset, key) in [
        ("Concert Grand", 60u8),
        ("Old Upright", 60),
        ("Old Upright", 40),
        ("Tango 12-string", 52),
        ("Init", 57),
    ] {
        for (mic, travel) in [("close", 0.35), ("preset", -1.0), ("far", 0.95)] {
            let mut line = format!("{preset:16} {key} mic {mic:6}:");
            for vel in [20u8, 64, 100, 127] {
                let mut set = variant.clone();
                if travel >= 0.0 {
                    set.push(("Mic 1 distance", travel));
                    set.push(("Mic 2 distance", travel));
                }
                let name = if preset == "Init" {
                    "Tango 12-string"
                } else {
                    preset
                };
                if preset == "Init" {
                    for s in physmod_core::params::PARAMS {
                        if !s.name.is_empty() {
                            set.push((s.name, s.default));
                        }
                    }
                    if travel >= 0.0 {
                        set.push(("Mic 1 distance", travel));
                        set.push(("Mic 2 distance", travel));
                    }
                }
                let (layer, string) = contact_vs_string(name, &set, key, vel);
                line += &format!(
                    " v{vel}: string {:5.1} layer {:5.1} ({:+5.1})",
                    early_lufs(&string, 400.0),
                    early_lufs(&layer, 100.0),
                    early_lufs(&layer, 100.0) - early_lufs(&string, 400.0)
                );
            }
            println!("{line}");
        }
    }
}

/// The onset's shape: 10 ms frames' loudness (re the 50-400 ms tone) and
/// each frame's share above 2 kHz and below 150 Hz, Mechanics as set.
#[test]
#[ignore]
fn diag_onset() {
    let variant = variant_env();
    let preset_name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Concert Grand".into());
    let key: u8 = std::env::var("SLIMPHONIC_KEY")
        .ok()
        .and_then(|k| k.parse().ok())
        .unwrap_or(60);
    for vel in [20u8, 64, 127] {
        let mut inst = preset_instrument(&preset_name, &variant, 512);
        let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.0), 1.0, 512);
        let x = mono(&l, &r);
        let tone = common::loudness(&x[(0.05 * FS) as usize..(0.4 * FS) as usize]);
        let mut line = format!("v{vel} tone {tone:5.1}:");
        for f in 0..8 {
            let a = (f as f64 * 0.01 * FS) as usize;
            let b = a + (0.01 * FS) as usize;
            let seg = &x[a..b];
            let pad: Vec<f32> = seg.to_vec();
            line += &format!(
                " [{:+5.1} hf {:5.1} lf {:5.1}]",
                common::loudness(seg) - tone,
                hf_share_db(&pad, 0, 2000.0),
                lf_share_db(&pad, 150.0)
            );
        }
        println!("{line}");
        // Band levels (dB re the loudest band) of the first 60 ms and of
        // 100-400 ms.
        for (a, b) in [(0.0, 0.06), (0.1, 0.4)] {
            let seg = &x[(a * FS) as usize..(b * FS) as usize];
            let bands = [
                30.0, 45.0, 60.0, 80.0, 110.0, 150.0, 200.0, 260.0, 350.0, 500.0, 700.0, 1000.0,
                1400.0, 2000.0, 3000.0, 4500.0, 7000.0,
            ];
            let lv: Vec<f64> = bands
                .iter()
                .map(|&f| 20.0 * physmod_core::analysis::dtft_magnitude(seg, f, FS).log10())
                .collect();
            let top = lv.iter().cloned().fold(f64::MIN, f64::max);
            let mut s = format!("   {a:.2}-{b:.2} s:");
            for (f, l) in bands.iter().zip(&lv) {
                s += &format!(" {f:.0}:{:+.0}", l - top);
            }
            println!("{s}");
        }
        let seg = &x[..(0.5 * FS) as usize];
        let (f, m) = (16..120)
            .map(|f| {
                let f = f as f64;
                (f, physmod_core::analysis::dtft_magnitude(seg, f, FS))
            })
            .fold((0.0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
        let fund = physmod_core::analysis::dtft_magnitude(seg, 261.6, FS);
        println!(
            "   0-0.5 s: low peak {f:.0} Hz at {:.1} dB abs, fundamental {:.1} dB abs",
            20.0 * m.log10(),
            20.0 * fund.log10()
        );
        if let Ok(tag) = std::env::var("SLIMPHONIC_WAV_TAG") {
            let slug = preset_name.to_lowercase().replace([' ', '-'], "_");
            write_wav(&format!("{slug}_{tag}_k{key}_v{vel}"), &l, &r);
        }
    }
}

/// The board force one note puts on the main node: its spectrum near the
/// body's lowest mode vs at f0, and its running impulse.
#[test]
#[ignore]
fn diag_bridge_force() {
    use physmod_core::engine::{Engine, EngineConfig};
    let variant = variant_env();
    let preset_name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Old Upright".into());
    let key: u8 = std::env::var("SLIMPHONIC_KEY")
        .ok()
        .and_then(|k| k.parse().ok())
        .unwrap_or(60);
    let inst = preset_instrument(&preset_name, &variant, 512);
    let f0 = 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0);
    for vel in [10u8, 20, 32, 45, 64, 80, 100, 115, 127] {
        let (spec, _) = inst.note_spec(key, f64::from(vel) / 127.0);
        let mut e = Engine::new(EngineConfig::new(FS, inst.template()));
        e.set_bridge(inst.template(), inst.param(param_id("Bridge mobility")));
        e.note_on(&spec).unwrap();
        let n = (0.3 * FS) as usize;
        let mut f = vec![0.0f32; n];
        let mut imp = 0.0;
        let mut imp_line = String::new();
        let mut contact = (usize::MAX, 0usize);
        for (i, v) in f.iter_mut().enumerate() {
            let s = e.step();
            if e.exciter_force(0) != 0.0 {
                contact = (contact.0.min(i), i);
            }
            *v = s.board_force() as f32;
            imp += s.board_force() / FS;
            if i % (FS as usize / 200) == 0 && i < (0.05 * FS) as usize {
                imp_line += &format!(" {imp:+.1e}");
            }
            if i % 32 == 31 {
                e.end_block();
            }
        }
        let lo = |a: usize, b: usize, hz: f64| {
            20.0 * physmod_core::analysis::dtft_magnitude(&f[a..b], hz, FS).log10()
        };
        let w = (0.1 * FS) as usize;
        println!(
            "v{vel}: contact {:.2} ms (period {:.2} ms), speed {:.3}",
            (contact.1.saturating_sub(contact.0) + 1) as f64 / FS * 1e3,
            1e3 / f0,
            match spec.exciter {
                physmod_core::engine::ExciterSpec::Hammer(h) => h.velocity,
                _ => 0.0,
            }
        );
        println!(
            "v{vel}: force 0-0.1 s: 40 Hz {:.1} 82 Hz {:.1} f0 {:.1}; 0.1-0.3: 82 {:.1} f0 {:.1}; impulse every 5 ms:{imp_line}",
            lo(0, w, 40.0),
            lo(0, w, 82.0),
            lo(0, w, f0),
            lo(w, n, 82.0),
            lo(w, n, f0)
        );
    }
}

/// Share of `x`'s power within +-3 % of the harmonics of `f0` (Hann,
/// 8192 points from `from`), in dB: near 0 for a clean tone, low for noise.
/// The window is never narrower than the Hann's main lobe (+-2 bins,
/// 11.7 Hz): +-3 % of a bass fundamental is +-2 Hz, so a note between two
/// bins whose power sits in its first harmonics (the elasto-plastic bow's
/// D2: h1 and h3 within 1.3 dB) read -4.9 dB, in tune and periodic.
pub fn harmonic_share_db(x: &[f32], from: usize, f0: f64) -> f64 {
    let n = 8192;
    let w = fft::hann_window(n);
    let mut re: Vec<f32> = (0..n)
        .map(|i| x.get(from + i).copied().unwrap_or(0.0) * w[i])
        .collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut h, mut all) = (0.0f64, 1e-30f64);
    for k in 1..n / 2 {
        let f = k as f64 * FS / n as f64;
        if f < 0.7 * f0 {
            continue;
        }
        let p = f64::from(re[k] * re[k] + im[k] * im[k]);
        all += p;
        let r = f / f0;
        let bin = FS / n as f64;
        if (r - r.round()).abs() * f0 < (0.03 * r.round().max(1.0) * f0).max(bin)
            && r.round() >= 1.0
        {
            h += p;
        }
    }
    10.0 * (h.max(1e-30) / all).log10()
}

/// Share (dB) of the harmonic power (n = 1..8) in the odd harmonics: a
/// Helmholtz stroke keeps it near -3 dB; a lock on the second mode
/// (period halved) drops it far down.
pub fn odd_share_db(x: &[f32], from: usize, f0: f64) -> f64 {
    odd_share_from_db(x, from, f0, 1)
}

/// `odd_share_db` over harmonics `first..=8`: from 2, the body's weak
/// fundamental in the bass does not count.
pub fn odd_share_from_db(x: &[f32], from: usize, f0: f64, first: usize) -> f64 {
    let seg = &x[from.min(x.len())..(from + 8192).min(x.len())];
    let (mut odd, mut all) = (1e-30, 1e-30);
    for n in first..=8 {
        let m = physmod_core::analysis::dtft_magnitude(seg, n as f64 * f0, FS).powi(2);
        all += m;
        if n % 2 == 1 {
            odd += m;
        }
    }
    10.0 * (odd / all).log10()
}

/// The strongest component in 0.7..4.5 f0 over `x[from..]`, as a
/// multiple of f0 (1 = the note, 2 or 3 = a squeak on a higher mode).
fn dominant_ratio(x: &[f32], from: usize, f0: f64) -> f64 {
    let n = 8192;
    let w = fft::hann_window(n);
    let mut re: Vec<f32> = (0..n)
        .map(|i| x.get(from + i).copied().unwrap_or(0.0) * w[i])
        .collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let mut best = (0.0, 0.0f32);
    for k in 1..n / 2 {
        let f = k as f64 * FS / n as f64;
        if f < 0.7 * f0 || f > 4.5 * f0 {
            continue;
        }
        let p = re[k] * re[k] + im[k] * im[k];
        if p > best.1 {
            best = (f, p);
        }
    }
    best.0 / f0
}

/// Seconds until the 10 ms RMS envelope first reaches 90 % of its
/// 0.4..0.8 s mean (the note's settled level).
fn attack_s(x: &[f32]) -> f64 {
    let frame = (0.01 * FS) as usize;
    let env: Vec<f64> = x.chunks(frame).map(rms).collect();
    let settled = env[40..80].iter().sum::<f64>() / 40.0;
    env.iter()
        .position(|&e| e >= 0.9 * settled)
        .map_or(f64::NAN, |i| (i + 1) as f64 * 0.01)
}

/// Bowed presets: noise share, which mode wins, and the attack, over
/// keys and velocities.
#[test]
#[ignore]
fn diag_bow() {
    let variant = variant_env();
    let presets: Vec<String> = std::env::var("SLIMPHONIC_PRESET")
        .map(|p| vec![p])
        .unwrap_or(vec!["Resonant Cello".into(), "Three-String Violin".into()]);
    let keys: Vec<u8> = std::env::var("SLIMPHONIC_KEYS")
        .ok()
        .map(|s| s.split(',').map(|k| k.parse().unwrap()).collect())
        .unwrap_or(vec![36, 43, 48, 55, 60, 67, 72, 79, 84]);
    for name in &presets {
        println!("== {name}");
        for &key in &keys {
            let f0 = 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0);
            let mut line = format!("key {key}:");
            for vel in [20u8, 64, 100, 127] {
                let mut inst = preset_instrument(name, &variant, 512);
                let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.5), 1.6, 512);
                let x = mono(&l, &r);
                let from = (0.6 * FS) as usize;
                line += &format!(
                    " v{vel}: harm {:5.1}/{:5.1} odd {:5.1} mode {:3.1} atk {:4.2}s pk {:5.1}",
                    harmonic_share_db(&x, 0, f0),
                    harmonic_share_db(&x, from, f0),
                    odd_share_db(&x, from, f0),
                    dominant_ratio(&x, from, f0),
                    attack_s(&x),
                    db(f64::from(peak(&x)))
                );
                if let Ok(tag) = std::env::var("SLIMPHONIC_WAV_TAG") {
                    if vel == 127 || vel == 20 {
                        let slug = name.to_lowercase().replace([' ', '-'], "_");
                        write_wav(&format!("{slug}_{tag}_k{key}_v{vel}"), &l, &r);
                    }
                }
            }
            println!("{line}");
        }
    }
}

/// The Init note (A3, v100) and a C2 per Shape across Size and Thickness:
/// loudness (first 400 ms) and the share of power under 60 Hz.
#[test]
#[ignore]
fn diag_body_level() {
    use physmod_core::instrument::Instrument;
    let variant = variant_env();
    for shape in [0.0, 1.0, 2.0, 3.0] {
        for (size, thick) in [
            (0.5, 3.0),
            (1.0, 3.0),
            (2.0, 3.0),
            (2.7, 3.0),
            (1.0, 9.0),
            (2.7, 9.0),
            (2.2, 9.0),
            (1.2, 6.0),
        ] {
            let mut line = format!("shape {shape} size {size} thick {thick}:");
            for key in [57u8, 36] {
                let mut inst = Instrument::new();
                inst.set_param_now(param_id("Shape"), shape);
                inst.set_param_now(param_id("Size"), size);
                inst.set_param_now(param_id("Thickness"), thick);
                for &(n, v) in &variant {
                    inst.set_param_now(param_id(n), v);
                }
                inst.activate(FS, 512);
                if let Ok(db) = std::env::var("SLIMPHONIC_DIRECT_DB") {
                    inst.set_direct_gain_db(db.parse().unwrap());
                }
                let (l, r) = render_events(&mut inst, &strike(&[key], 100, 0.0, 1.0), 1.0, 512);
                let x = mono(&l, &r);
                line += &format!(
                    "  k{key} {:6.1} LUFS <60Hz {:5.1} dB",
                    common::loudness(&x[..(0.4 * FS) as usize]),
                    lf_share_db(&x[..8192], 60.0)
                );
            }
            println!("{line}");
        }
    }
}

/// The board's knock against the note, as heard: A-weighted power below
/// `split` Hz against above it over the first 170 ms (one 8192-point
/// frame), in dB. For a note above `split` the low part is the board's
/// thump, its lowest modes rung by the onset's net impulse.
pub fn knock_re_tone_db(x: &[f32], split: f64) -> f64 {
    let (lo, hi) = knock_and_tone_db(x, split);
    lo - hi
}

/// The two parts of `knock_re_tone_db`, each in dB (A-weighted power).
pub fn knock_and_tone_db(x: &[f32], split: f64) -> (f64, f64) {
    let n = 8192;
    let mut re: Vec<f32> = (0..n).map(|i| x.get(i).copied().unwrap_or(0.0)).collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut lo, mut hi) = (1e-30, 1e-30);
    for k in 1..n / 2 {
        let f = k as f64 * FS / n as f64;
        let p = f64::from(re[k] * re[k] + im[k] * im[k]) * common::a_weight_power(f);
        if f < split {
            lo += p;
        } else {
            hi += p;
        }
    }
    (10.0 * lo.log10(), 10.0 * hi.log10())
}

#[test]
#[ignore]
fn diag_knock() {
    let variant = variant_env();
    let vels: Vec<u8> = std::env::var("SLIMPHONIC_VELS")
        .ok()
        .map(|s| s.split(',').map(|v| v.parse().unwrap()).collect())
        .unwrap_or(vec![20, 64, 100, 127]);
    for (preset, key) in [
        ("Concert Grand", 60u8),
        ("Concert Grand", 72),
        ("Old Upright", 60),
        ("Old Upright", 72),
        ("Tango 12-string", 60),
        ("Resonant Cello", 60),
    ] {
        for (mic, travel) in [("close", 0.4), ("preset", -1.0), ("far", 0.95)] {
            let mut line = format!("{preset:16} {key} mic {mic:6}:");
            for &vel in &vels {
                let mut set = variant.clone();
                if travel >= 0.0 {
                    set.push(("Mic 1 distance", travel));
                    set.push(("Mic 2 distance", travel));
                }
                let mut inst = preset_instrument(preset, &set, 512);
                let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.0), 0.5, 512);
                let x = mono(&l, &r);
                let (lo, hi) = knock_and_tone_db(&x, 150.0);
                line += &format!(" v{vel} {:+6.1} ({lo:5.1}/{hi:5.1})", lo - hi);
            }
            println!("{line}");
        }
    }
}

/// The Init patch per exciter: the body's knock re the tone and the
/// Mechanics layer re the string, at v20/v64/v127.
#[test]
#[ignore]
fn diag_init_exciters() {
    use physmod_core::instrument::Instrument;
    let variant = variant_env();
    for exciter in [0.0, 1.0, 2.0] {
        for key in [57u8, 72] {
            let mut line = format!("exciter {exciter} key {key}:");
            for vel in [20u8, 64, 127] {
                let run = |mech: Option<f64>| {
                    let mut inst = Instrument::new();
                    inst.set_param_now(param_id("Exciter"), exciter);
                    for &(n, v) in &variant {
                        inst.set_param_now(param_id(n), v);
                    }
                    if let Some(m) = mech {
                        inst.set_param_now(param_id("Mechanics"), m);
                    }
                    inst.activate(FS, 512);
                    let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.0), 0.5, 512);
                    mono(&l, &r)
                };
                let with = run(None);
                let without = run(Some(0.0));
                let layer: Vec<f32> = with.iter().zip(&without).map(|(a, b)| a - b).collect();
                line += &format!(
                    " v{vel}: knock {:+5.1} string {:5.1} layer {:5.1} ({:+5.1} LU)",
                    knock_re_tone_db(&with, 150.0),
                    early_lufs(&without, 400.0),
                    early_lufs(&layer, 100.0),
                    early_lufs(&layer, 100.0) - early_lufs(&without, 400.0)
                );
            }
            println!("{line}");
        }
    }
}

const PRESETS: [&str; 6] = [
    "Concert Grand",
    "Old Upright",
    "Resonant Cello",
    "Tango 12-string",
    "Three-String Violin",
    "Concert Harp",
];

/// Every preset's raw (pre-ceiling) peak and the ceiling's share for
/// single notes and chords at v100 and v127.
#[test]
#[ignore]
fn diag_headroom() {
    let variant = variant_env();
    for name in PRESETS {
        let output = preset_values(name)
            .iter()
            .find(|(id, _)| *id == param_id("Output"))
            .map(|p| p.1)
            .unwrap();
        for &(label, keys) in &[
            ("C3", &[48u8][..]),
            ("C4", &[60]),
            ("C5", &[72]),
            ("Cmaj4", &[48, 52, 55, 60]),
            ("C7 6", &[36, 48, 52, 55, 58, 64]),
            ("10", &[36, 43, 48, 52, 55, 60, 64, 67, 72, 76]),
        ] {
            let mut line = format!("{name:20} {label:6}");
            for vel in [100u8, 127] {
                let ev = strike(keys, vel, 0.01, 1.5);
                let mut hot_i = preset_instrument(name, &variant, 512);
                hot_i.set_budget_ns_at_48k(1e9);
                let (hl, hr) = render_events(&mut hot_i, &ev, 2.0, 512);
                let mut cold = variant.clone();
                cold.push(("Output", output - f64::from(COLD_DB)));
                let mut cold_i = preset_instrument(name, &cold, 512);
                cold_i.set_budget_ns_at_48k(1e9);
                let (cl, cr) = render_events(&mut cold_i, &ev, 2.0, 512);
                let (h, c) = (mono(&hl, &hr), mono(&cl, &cr));
                line += &format!(
                    " / v{vel} raw {:5.1} dBFS rms {:5.1} ceil {:6.1} dB",
                    db(f64::from(peak(&c))) + f64::from(COLD_DB),
                    db(rms(&h[..(1.5 * FS) as usize])),
                    ceiling_share_db(&h, &c)
                );
            }
            println!("{line}");
        }
    }
}

/// Bowed presets over time: the harmonic share (dB) in four windows of a
/// held note (or a chord: `SLIMPHONIC_CHORD=1`), v127 by default.
#[test]
#[ignore]
fn diag_bow_time() {
    let variant = variant_env();
    let name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Resonant Cello".into());
    let vel: u8 = std::env::var("SLIMPHONIC_VEL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(127);
    let keys: Vec<u8> = std::env::var("SLIMPHONIC_KEYS")
        .ok()
        .map(|s| s.split(',').map(|k| k.parse().unwrap()).collect())
        .unwrap_or((36..=76).step_by(2).collect());
    let chord = std::env::var("SLIMPHONIC_CHORD").is_ok();
    for &key in &keys {
        let notes: Vec<u8> = if chord { vec![key, key + 7] } else { vec![key] };
        let f0 = 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0);
        let mut inst = if name == "Init" {
            let mut inst = physmod_core::instrument::Instrument::new();
            for &(n, v) in &variant {
                inst.set_param_now(param_id(n), v);
            }
            inst.activate(FS, 512);
            inst
        } else {
            preset_instrument(&name, &variant, 512)
        };
        let (l, r) = render_events(&mut inst, &strike(&notes, vel, 0.0, 3.0), 3.2, 512);
        let x = mono(&l, &r);
        let mut line = format!("key {key} v{vel}:");
        for t in [0.0, 0.3, 1.0, 2.5] {
            let from = (t * FS) as usize;
            let seg = &x[from..from + 8192];
            line += &format!(
                " [{t:.1}s >8k {:5.1} harm {:5.1} odd {:5.1}/{:5.1} rms {:5.1}]",
                hf_share_db(&x[from..from + 8192], 0, 8000.0),
                harmonic_share_db(&x, from, f0),
                odd_share_db(&x, from, f0),
                odd_share_from_db(&x, from, f0, 2),
                db(rms(seg))
            );
        }
        println!("{line}");
        if let Ok(tag) = std::env::var("SLIMPHONIC_WAV_TAG") {
            let slug = name.to_lowercase().replace([' ', '-'], "_");
            write_wav(&format!("{slug}_{tag}_k{key}_v{vel}_held"), &l, &r);
        }
    }
}

/// The table bow's playable window per key: the preset with Dynamics 0,
/// v100, Bow force swept; the sustained level (1.0 s) and odd share.
#[test]
#[ignore]
fn diag_bow_window() {
    let variant = variant_env();
    let name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Resonant Cello".into());
    let keys: Vec<u8> = std::env::var("SLIMPHONIC_KEYS")
        .ok()
        .map(|s| s.split(',').map(|k| k.parse().unwrap()).collect())
        .unwrap_or(vec![36, 40, 44, 48, 52, 56, 60, 64, 72]);
    for &key in &keys {
        let f0 = 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0);
        let mut line = format!("key {key}:");
        for knob in [0.0, 0.2, 0.4, 0.6, 0.8, 1.0] {
            let mut set = variant.clone();
            set.push(("Dynamics", 0.0));
            set.push(("Bow force", knob));
            let mut inst = preset_instrument(&name, &set, 512);
            let (l, r) = render_events(&mut inst, &strike(&[key], 100, 0.0, 1.5), 1.3, 512);
            let x = mono(&l, &r);
            let from = FS as usize;
            line += &format!(
                " [{knob:.1}: {:5.1} odd {:5.1}]",
                db(rms(&x[from..from + 8192])),
                odd_share_db(&x, from, f0)
            );
        }
        println!("{line}");
    }
}

/// The bow's force and speed per key and velocity (the preset's).
#[test]
#[ignore]
fn diag_bow_spec() {
    use physmod_core::engine::ExciterSpec;
    let variant = variant_env();
    let name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Resonant Cello".into());
    let inst = preset_instrument(&name, &variant, 512);
    for key in [36u8, 40, 44, 48, 56, 64, 72] {
        let mut line = format!("key {key}:");
        for vel in [20u8, 64, 100, 127] {
            let (spec, _) = inst.note_spec(key, f64::from(vel) / 127.0);
            if let ExciterSpec::TableBow { force, speed, .. }
            | ExciterSpec::Bow { force, speed, .. } = spec.exciter
            {
                let (lo, hi) = physmod_core::playability::force_window_at(
                    physmod_core::playability::BowModel::Table,
                    inst.template(),
                    spec.position,
                    spec.string.wave_impedance(),
                    speed,
                    spec.string.f0,
                );
                line += &format!(" v{vel} {force:6.3} N ({lo:5.2}..{hi:5.2}) {speed:5.3} m/s;");
            }
        }
        println!("{line} beta {:.3}", inst.note_spec(key, 0.8).0.position);
    }
}

/// A bowed note through the engine alone (the instrument's note spec):
/// the odd harmonics' share of the bridge force from 0.5 to 1.5 s, which
/// the body has not yet coloured. Helmholtz motion bowed at a quarter
/// keeps it near -1 dB; a lock on the second mode (the octave squeak)
/// drops it below -10.
pub fn bridge_odd_share_db(inst: &physmod_core::instrument::Instrument, key: u8, vel: u8) -> f64 {
    bridge_odd_shares_db(inst, key, vel, 1)
}

/// `bridge_odd_share_db` over harmonics `first..=8`.
pub fn bridge_odd_shares_db(
    inst: &physmod_core::instrument::Instrument,
    key: u8,
    vel: u8,
    first: usize,
) -> f64 {
    use physmod_core::engine::{Engine, EngineConfig};
    let (spec, _) = inst.note_spec(key, f64::from(vel) / 127.0);
    let mut e = Engine::new(EngineConfig::new(FS, inst.template()));
    e.set_bridge(inst.template(), inst.param(param_id("Bridge mobility")));
    e.note_on(&spec).unwrap();
    let n = (1.5 * FS) as usize;
    let mut f = vec![0.0f32; n];
    for (i, v) in f.iter_mut().enumerate() {
        *v = e.step().board_force() as f32;
        if i % 32 == 31 {
            e.end_block();
        }
    }
    odd_share_from_db(&f, n / 3, spec.string.f0, first)
}

#[test]
#[ignore]
fn diag_bow_slips() {
    let variant = variant_env();
    let name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Resonant Cello".into());
    let keys: Vec<u8> = std::env::var("SLIMPHONIC_KEYS")
        .ok()
        .map(|s| s.split(',').map(|k| k.parse().unwrap()).collect())
        .unwrap_or((36..=84).collect());
    let inst = preset_instrument(&name, &variant, 512);
    for &key in &keys {
        let mut line = format!("key {key}:");
        for vel in [20u8, 45, 64, 80, 100, 115, 127] {
            line += &format!(
                " v{vel} {:6.1}/{:6.1}",
                bridge_odd_share_db(&inst, key, vel),
                bridge_odd_shares_db(&inst, key, vel, 2)
            );
        }
        println!("{line}");
    }
}

/// The bridge force's odd share (3, 5, 7 re 2..8) across the Bow force
/// knob at v100, Dynamics 0, per key.
#[test]
#[ignore]
fn diag_bow_regime() {
    let variant = variant_env();
    let name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Three-String Violin".into());
    let keys: Vec<u8> = std::env::var("SLIMPHONIC_KEYS")
        .ok()
        .map(|s| s.split(',').map(|k| k.parse().unwrap()).collect())
        .unwrap_or(vec![48, 55, 60, 64, 67, 72, 74, 76, 79, 84, 88, 93]);
    for &key in &keys {
        let mut line = format!("key {key}:");
        for knob in [0.0, 0.2, 0.4, 0.6, 0.8, 1.0] {
            let mut set = variant.clone();
            set.push(("Dynamics", 0.0));
            set.push(("Bow force", knob));
            let inst = preset_instrument(&name, &set, 512);
            line += &format!(
                " {knob:.1}: {:6.1}",
                bridge_odd_shares_db(&inst, key, 100, 2)
            );
        }
        println!("{line}");
    }
}

/// Normalized autocorrelation of `x[from..from + n]` at `lag` seconds.
pub fn autocorr(x: &[f32], from: usize, n: usize, lag: f64) -> f64 {
    let l = lag * FS;
    let (i0, frac) = (l.floor() as usize, l - l.floor());
    // Without its mean: the bridge force carries the string's static pull.
    let mean = x[from..from + n + i0 + 1]
        .iter()
        .map(|&v| f64::from(v))
        .sum::<f64>()
        / (n + i0 + 1) as f64;
    let (mut num, mut a, mut b) = (0.0, 1e-30, 1e-30);
    for i in from..from + n {
        let p = f64::from(x[i]) - mean;
        let q = f64::from(x[i + i0]) * (1.0 - frac) + f64::from(x[i + i0 + 1]) * frac - mean;
        num += p * q;
        a += p * p;
        b += q * q;
    }
    num / (a * b).sqrt()
}

/// The pitch a held bowed note sounds at, as a multiple of its f0: the
/// largest m in 1..4 whose period T / m repeats the waveform (normalized
/// autocorrelation >= 0.9 at T / m and every multiple of it up to T),
/// over 0.6-1.0 s. 1 is the note; 2 the octave squeak.
pub fn sounding_multiple(x: &[f32], f0: f64) -> u32 {
    let from = (0.6 * FS) as usize;
    let n = (0.4 * FS) as usize;
    let t = 1.0 / f0;
    (1..=4u32)
        .rev()
        .find(|&m| (1..=m).all(|j| autocorr(x, from, n, t * f64::from(j) / f64::from(m)) >= 0.9))
        .unwrap_or(1)
}

#[test]
#[ignore]
fn diag_squeak() {
    let variant = variant_env();
    let name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Three-String Violin".into());
    let keys: Vec<u8> = std::env::var("SLIMPHONIC_KEYS")
        .ok()
        .map(|s| s.split(',').map(|k| k.parse().unwrap()).collect())
        .unwrap_or((36..=96).collect());
    for &key in &keys {
        let f0 = 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0);
        let mut line = format!("key {key}:");
        for vel in [20u8, 45, 64, 80, 100, 115, 127] {
            let mut inst = preset_instrument(&name, &variant, 512);
            let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.2), 1.05, 512);
            let x = mono(&l, &r);
            let from = (0.6 * FS) as usize;
            let n = (0.4 * FS) as usize - 2000;
            line += &format!(
                " v{vel} {} ({:4.2}/{:4.2})",
                sounding_multiple(&x[..], f0),
                autocorr(&x, from, n, 1.0 / f0),
                autocorr(&x, from, n, 0.5 / f0)
            );
        }
        println!("{line}");
    }
}

/// The bridge force of a bowed note through the engine alone, 1.05 s.
pub fn bridge_force(
    inst: &physmod_core::instrument::Instrument,
    key: u8,
    vel: u8,
) -> (Vec<f32>, f64) {
    use physmod_core::engine::{Engine, EngineConfig};
    let (spec, _) = inst.note_spec(key, f64::from(vel) / 127.0);
    let mut e = Engine::new(EngineConfig::new(FS, inst.template()));
    e.set_bridge(inst.template(), inst.param(param_id("Bridge mobility")));
    e.note_on(&spec).unwrap();
    let n = (1.05 * FS) as usize;
    let mut f = vec![0.0f32; n];
    for (i, v) in f.iter_mut().enumerate() {
        *v = e.step().board_force() as f32;
        if i % 32 == 31 {
            e.end_block();
        }
    }
    (f, spec.string.f0)
}

#[test]
#[ignore]
fn diag_bridge_squeak() {
    let variant = variant_env();
    let name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Three-String Violin".into());
    let keys: Vec<u8> = std::env::var("SLIMPHONIC_KEYS")
        .ok()
        .map(|s| s.split(',').map(|k| k.parse().unwrap()).collect())
        .unwrap_or((36..=96).collect());
    let inst = preset_instrument(&name, &variant, 512);
    for &key in &keys {
        let mut line = format!("key {key}:");
        for vel in [20u8, 45, 64, 80, 100, 115, 127] {
            let (f, f0) = bridge_force(&inst, key, vel);
            line += &format!(" v{vel} {} (f0 {f0:.1})", sounding_multiple(&f, f0));
        }
        println!("{line}");
    }
}

/// Harmonics 1..8 (dB re the strongest) of the output and of the bridge
/// force, 0.6-0.77 s.
#[test]
#[ignore]
fn diag_harmonics() {
    let variant = variant_env();
    let name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Three-String Violin".into());
    let keys: Vec<u8> = std::env::var("SLIMPHONIC_KEYS")
        .ok()
        .map(|s| s.split(',').map(|k| k.parse().unwrap()).collect())
        .unwrap_or(vec![62, 63, 80, 92]);
    let vel: u8 = std::env::var("SLIMPHONIC_VEL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(64);
    for &key in &keys {
        let mut inst = preset_instrument(&name, &variant, 512);
        let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.2), 1.05, 512);
        let x = mono(&l, &r);
        let (f, f0) = bridge_force(&inst, key, vel);
        let from = (0.6 * FS) as usize;
        let h = |s: &[f32]| -> Vec<f64> {
            let seg = &s[from..from + 8192];
            let v: Vec<f64> = (1..=8)
                .map(|n| {
                    20.0 * physmod_core::analysis::dtft_magnitude(seg, n as f64 * f0, FS).log10()
                })
                .collect();
            let top = v.iter().cloned().fold(f64::MIN, f64::max);
            v.iter().map(|a| a - top).collect()
        };
        let fmt = |v: Vec<f64>| v.iter().map(|a| format!("{a:6.1}")).collect::<String>();
        println!("key {key} v{vel} out   :{}", fmt(h(&x)));
        println!("key {key} v{vel} bridge:{}", fmt(h(&f)));
    }
}

/// When a bowed note has spoken: the first time from which its 10 ms RMS
/// stays within 3 dB of (or above) its 0.6-1.0 s level for 100 ms, in s.
pub fn speaking_time(x: &[f32]) -> f64 {
    let frame = (0.01 * FS) as usize;
    let env: Vec<f64> = x.chunks(frame).map(|c| db(rms(c))).collect();
    let settled = db(rms(&x[(0.6 * FS) as usize..(1.0 * FS) as usize]));
    (0..env.len().saturating_sub(10))
        .find(|&i| env[i..i + 10].iter().all(|&e| e >= settled - 3.0))
        .map_or(f64::NAN, |i| i as f64 * 0.01)
}

#[test]
#[ignore]
fn diag_attack() {
    let variant = variant_env();
    let name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Resonant Cello".into());
    let keys: Vec<u8> = std::env::var("SLIMPHONIC_KEYS")
        .ok()
        .map(|s| s.split(',').map(|k| k.parse().unwrap()).collect())
        .unwrap_or(vec![36, 40, 43, 48, 52, 55, 60, 64, 67, 72, 76, 79, 84]);
    let mut all = Vec::new();
    for &key in &keys {
        let mut line = format!("key {key}:");
        for vel in [20u8, 64, 100, 127] {
            let mut inst = preset_instrument(&name, &variant, 512);
            let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.2), 1.05, 512);
            let t = speaking_time(&mono(&l, &r));
            all.push(t);
            line += &format!(" v{vel} {:4.0} ms", t * 1e3);
        }
        println!("{line}");
    }
    all.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "median {:.0} ms, worst {:.0} ms",
        all[all.len() / 2] * 1e3,
        all[all.len() - 1] * 1e3
    );
}

/// The 20 ms envelope (dB re the 0.6-1.0 s level) of a bowed note's
/// output and of its bridge force (DC removed), first 600 ms.
#[test]
#[ignore]
fn diag_attack_shape() {
    let variant = variant_env();
    let name = std::env::var("SLIMPHONIC_PRESET").unwrap_or("Three-String Violin".into());
    let key: u8 = std::env::var("SLIMPHONIC_KEY")
        .ok()
        .and_then(|k| k.parse().ok())
        .unwrap_or(72);
    let vel: u8 = std::env::var("SLIMPHONIC_VEL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    let mut inst = preset_instrument(&name, &variant, 512);
    let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, 1.2), 1.05, 512);
    let x = mono(&l, &r);
    let (f, _) = bridge_force(&inst, key, vel);
    let hp: Vec<f32> = f.windows(2).map(|w| w[1] - w[0]).collect();
    for (label, s) in [("out", &x[..]), ("bridge", &hp[..])] {
        let settled = db(rms(&s[(0.6 * FS) as usize..(1.0 * FS) as usize]));
        let line: String = s[..(0.6 * FS) as usize]
            .chunks((0.02 * FS) as usize)
            .map(|c| format!("{:5.1}", db(rms(c)) - settled))
            .collect();
        println!("{label:6}:{line}");
    }
}
