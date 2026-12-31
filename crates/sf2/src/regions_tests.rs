use crate::fixture::{bag, range, Bag, Font, INSTRUMENT, KEYS, SAMPLE, VELS};
use crate::tests::open;
use crate::{regions, RegionSet};
use region_engine::{Bank, Engine, Event, Frames, LoopMode, Region, SoundData, Source, Target};
use test_tmp::TestDir;

const RATE: f32 = 48_000.0;
/// The sine's period in frames: 600 Hz, and the builder's loop of 10..90.
const PERIOD: f32 = 80.0;

/// Generators and their amounts.
type Gens<'a> = &'a [(u16, i32)];

/// The regions of one preset of one instrument with these zones, each over the
/// one sound, which the builder gives root key 64 and correction -3 cents.
fn set(zones: &[Bag]) -> RegionSet {
    let zones = zones.iter().cloned().map(|mut zone| {
        zone.0.push((SAMPLE, 0));
        zone
    });
    let font = Font {
        presets: vec![("P", 0, 0, vec![bag(&[(INSTRUMENT, 0)])])],
        instruments: vec![zones.collect()],
        samples: vec![(48_000, 1, 0)],
        version: 2,
    };
    let dir = TestDir::new("sf2");
    let sf2 = open(&dir, &font.bytes()).unwrap();
    regions(&sf2.preset(0).unwrap(), &sf2)
}

/// Modes 1: looped, unless a case says otherwise.
fn zone(gens: &[(u16, i32)]) -> Bag {
    // The ranges have to lead.
    let at = (gens.iter()).take_while(|g| [KEYS, VELS].contains(&g.0));
    let mut all = gens.to_vec();
    all.insert(at.count(), (54, 1));
    bag(&all)
}

/// An engine over the set: a sine of amplitude 0.5 for `frames`, silent after.
fn engine(set: RegionSet, frames: usize) -> Engine {
    let sine = |i: usize| (std::f32::consts::TAU * i as f32 / PERIOD).sin() * 16_384.0;
    let data: Vec<i16> = (0..48_000)
        .map(|i| if i < frames { sine(i) as i16 } else { 0 })
        .collect();
    let sounds = set.sounds.iter().map(|_| {
        let frames = Frames::Int(data.clone().into());
        SoundData::new(frames, 1, RATE as u32).unwrap()
    });
    let bank = Bank::new(set.regions, &set.controls).unwrap();
    Engine::new(bank, sounds.collect(), RATE, 1)
}

fn play(engine: &mut Engine, secs: f32) -> [Vec<f32>; 2] {
    let n = (secs * RATE) as usize;
    let mut out = [vec![0.0; n], vec![0.0; n]];
    let [left, right] = &mut out;
    for (l, r) in left.chunks_mut(512).zip(right.chunks_mut(512)) {
        engine.render(l, r);
    }
    out
}

fn on(engine: &mut Engine, key: u8, velocity: u8) {
    let velocity = f32::from(velocity) / 127.0;
    engine.event(Event::NoteOn {
        key,
        velocity,
        id: -1,
    });
}

/// RMS in dB over ten periods from `at` seconds.
fn level(x: &[f32], at: f32) -> f32 {
    let x = &x[(at * RATE) as usize..][..800];
    10.0 * (x.iter().map(|v| v * v).sum::<f32>() / 800.0).log10()
}

/// The frequency of each cycle, from its rising zero crossings.
fn cycles(x: &[f32]) -> Vec<f32> {
    let rising = x
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0);
    let at: Vec<f32> = rising
        .map(|(i, w)| i as f32 + w[0] / (w[0] - w[1]))
        .collect();
    at.windows(2).map(|w| RATE / (w[1] - w[0])).collect()
}

fn near(a: f32, b: f32, within: f32, what: &str) {
    assert!((a - b).abs() <= within, "{what}: {a} is not {b}");
}

#[test]
fn each_family_of_generators_becomes_the_regions_fields() {
    type Check = fn(&Region) -> bool;
    let cases: [(&str, Gens, Check); 7] = [
        (
            "ranges",
            &[(KEYS, range(10, 20)), (VELS, range(0, 63))],
            |r| r.keys == (10..=20) && r.velocity == (0.0..=(64.0f32 / 127.0).next_down()),
        ),
        (
            "root and tune",
            &[(58, 70), (51, 2), (52, 7), (56, 50)],
            |r| (r.pitch.key_center, r.pitch.key_track, r.pitch.tune) == (70, 50.0, 204.0),
        ),
        (
            "frames and loop",
            &[(0, 5), (1, -5), (2, 1), (54, 3)],
            |r| {
                (r.sound.frames.clone(), r.sound.loop_frames.clone()) == (5..47_995, 11..90)
                    && r.sound.loop_mode == LoopMode::Sustain
            },
        ),
        ("pan and attenuation", &[(17, -250), (48, 200)], |r| {
            (r.amp.pan, r.amp.gain_db, r.amp.velocity_tracking) == (-0.5, -8.0, 0.0)
        }),
        ("fixed key and velocity", &[(46, 70), (47, 64)], |r| {
            // Velocity to attenuation is fixed, so no route moves by it.
            (r.pitch.key_track, r.pitch.tune) == (0.0, 597.0)
                && r.routes.iter().all(|x| x.source != Source::Note(0))
                && (r.amp.gain_db + 11.91).abs() < 0.1
        }),
        (
            "volume envelope",
            &[
                (33, 1200),
                (34, 0),
                (35, -1200),
                (36, 1200),
                (37, 200),
                (38, 2400),
                (39, 100),
            ],
            |r| {
                let s = r.eg.stages;
                let got = [s.delay, s.attack, s.hold, s.decay, s.sustain, s.release];
                // Twelve keys under 60 the hold lasts an octave longer.
                let hold = (r.routes.iter()).find(|x| x.to == Target::EgHold);
                got == [2.0, 1.0, 0.5, 2.0, 10f32.powf(-0.96), 4.0]
                    && hold.unwrap().curve.as_ref().unwrap()[48] == 0.5
            },
        ),
        (
            "modulation envelope and LFOs",
            &[
                (7, 100),
                (10, 200),
                (13, 30),
                (6, 50),
                (29, 250),
                (28, 0),
                (22, -851),
            ],
            |r| {
                let amounts: Vec<_> = (r.routes.iter())
                    .filter(|x| matches!(x.source, Source::Lfo(_) | Source::Eg(_)))
                    .filter(|x| x.also.is_none())
                    .map(|x| (x.source, x.to, x.amount))
                    .collect();
                let eg = r.mod_egs[0].unwrap().stages;
                amounts.starts_with(&[
                    (Source::Lfo(1), Target::Pitch, 50.0),
                    (Source::Eg(0), Target::Pitch, 100.0),
                    (Source::Lfo(0), Target::Cutoff(0), 200.0),
                    (Source::Lfo(0), Target::Gain, 3.0),
                ]) && (eg.sustain, eg.decay) == (0.75, 1.0)
                    && (r.lfos[0].freq - 5.0).abs() < 0.01
            },
        ),
    ];
    for (what, gens, check) in cases {
        assert!(check(&set(&[zone(gens)]).regions[0]), "{what}");
    }
    let plain = &set(&[zone(&[])]).regions[0];
    // The LFOs are there for the wheel's vibrato.
    assert!(plain.filters[0].is_none() && plain.lfos.len() == 2 && plain.mod_egs[0].is_none());
}

#[test]
fn modulators_become_routes_and_what_cannot_be_played_is_named() {
    // Source, destination, amount, amount source, transform.
    let mods = vec![
        [0x0102, 8, -1200i16 as u16, 0, 0],      // velocity to the cutoff
        [0x0D81, 17, 500, 0, 0],                 // CC 1, a switch downwards, to pan
        [0x000D, 52, 100, 0, 0],                 // pressure to fine tune
        [0x0102, 34, 1200, 0, 0],                // velocity to the attack
        [0x0081, 6, 40, 0x0502, 0],              // CC 1 by velocity to the vibrato
        [0x0102, 8, -2400i16 as u16, 0x0C02, 0], // 2.01's default: nothing
        [0x000A, 48, 10, 0, 0],                  // poly pressure
        [0x007F, 48, 10, 0, 0],                  // a link
        [0x0081, 0x8000, 10, 0, 0],              // a link
        [0x0081, 16, 10, 0, 0],                  // a send
        [0x0081, 56, 10, 0, 0],                  // nothing moves the scale
    ];
    let mut one = zone(&[(15, 100)]);
    one.1 = mods;
    let set = set(&[one]);
    let unplayed: Vec<_> = set
        .unsupported
        .iter()
        .map(|(n, c)| (n.as_str(), *c))
        .collect();
    assert_eq!(
        unplayed,
        [
            ("chorus send", 1),
            ("modulator destination", 1),
            ("modulator link", 1),
            ("poly pressure", 1),
            ("reverb send", 1),
        ]
    );
    let routes = &set.regions[0].routes;
    let to = |to| routes.iter().filter(move |r| r.to == to);
    let cutoff: Vec<_> = to(Target::Cutoff(0)).collect();
    assert_eq!((cutoff.len(), cutoff[0].amount), (1, -1200.0));
    assert_eq!(cutoff[0].curve.as_ref().unwrap()[64], 63.0 / 128.0);
    let switch = to(Target::Pan).find(|r| r.source == Source::Cc(1)).unwrap();
    let curve = switch.curve.as_ref().unwrap();
    assert_eq!((switch.amount, curve[63], curve[64]), (1.0, 1.0, 0.0));
    let pressure = to(Target::Pitch)
        .find(|r| r.source == Source::Cc(129))
        .unwrap();
    assert!(pressure.curve.is_none() && pressure.amount == 100.0);
    // The wheel's two semitones, by FluidSynth's 128 steps.
    let wheel = to(Target::Pitch)
        .find(|r| r.source == Source::Cc(128))
        .unwrap();
    assert_eq!(wheel.amount, 198.4375);
    let attack = to(Target::EgAttack).next().unwrap();
    // At velocity 64 the attack's time gains 63/128 of 1200 timecents.
    let at = attack.curve.as_ref().unwrap()[64];
    let longer = 2f32.powf((-12_000.0 + 590.625) / 1200.0);
    near(at, longer - 2f32.powf(-10.0), 1e-6, "attack");
    let vibrato = routes.iter().any(|r| {
        r.source == Source::Lfo(1) && r.also.as_ref().is_some_and(|a| a.0 == Source::Cc(1))
    });
    assert!(vibrato);
}

#[test]
fn level_follows_attenuation_times_two_fifths_and_the_velocity_curve() {
    // RMS of the sine at half scale in the middle, volume 100, expression 127.
    // Attenuation, velocity and volume never add up to a boost.
    for attenuation in [-1200, 0, 200] {
        for velocity in [32, 64, 127] {
            let mut e = engine(set(&[zone(&[(48, attenuation)])]), 48_000);
            on(&mut e, 64, velocity);
            let [left, right] = play(&mut e, 0.2);
            let by_velocity = 40.0 * (f32::from(velocity) / 127.0).log10();
            let gain = by_velocity - 4.15 - 0.04 * attenuation as f32;
            let expected = -12.04 + gain.min(0.0);
            near(level(&left, 0.1), expected, 0.05, "level");
            near(level(&right, 0.1), expected, 0.05, "level");
        }
    }
}

#[test]
fn pitch_follows_the_tunings_and_the_vibrato() {
    // Generators, key, cents from the sine's own pitch.
    let cases: [(Gens, u8, f32); 4] = [
        (&[], 76, 1197.0),
        (&[(51, 1), (52, 10)], 64, 107.0),
        (&[(56, 50)], 76, 597.0),
        (&[(46, 76)], 40, 1197.0),
    ];
    for (gens, key, cents) in cases {
        let mut e = engine(set(&[zone(gens)]), 48_000);
        on(&mut e, key, 100);
        let [left, _] = play(&mut e, 0.5);
        let found = cycles(&left[4800..]);
        let mean = found.iter().sum::<f32>() / found.len() as f32;
        near(1200.0 * (mean / 600.0).log2(), cents, 1.0, "pitch");
    }
    // 100 cents of vibrato at 5 Hz.
    let mut e = engine(set(&[zone(&[(6, 100), (24, -851)])]), 48_000);
    on(&mut e, 64, 100);
    let [left, _] = play(&mut e, 2.0);
    let found: Vec<f32> = cycles(&left)
        .iter()
        .map(|f| 1200.0 * (f / 600.0).log2())
        .collect();
    let most = found.iter().fold(f32::MIN, |a, &c| a.max(c));
    let least = found.iter().fold(f32::MAX, |a, &c| a.min(c));
    near(most, 97.0, 4.0, "depth up");
    near(least, -103.0, 4.0, "depth down");
    let swings = found
        .windows(2)
        .filter(|w| w[0] < -3.0 && w[1] >= -3.0)
        .count();
    assert!((9..=10).contains(&swings), "{swings} swings in 2 s");
}

#[test]
fn decay_and_release_fall_by_96_db_over_their_time() {
    // Generators, note-off at, measured at, dB under the full level.
    let decay: &[(u16, i32)] = &[(36, 0), (37, 1440)];
    let cases = [
        (decay, None, 0.5, -48.0),
        (decay, None, 0.9, -86.4),
        (&[(36, 0), (37, 400)], None, 0.9, -38.4),
        (&[(38, 0)], Some(0.2), 0.7, -48.0),
        (&[(38, 0)], Some(0.2), 1.1, -86.4),
    ];
    let mut full = engine(set(&[zone(&[])]), 48_000);
    on(&mut full, 64, 100);
    let full = level(&play(&mut full, 0.1)[0], 0.05);
    for (gens, off, at, expected) in cases {
        let mut e = engine(set(&[zone(gens)]), 48_000);
        on(&mut e, 64, 100);
        let mut left = play(&mut e, off.unwrap_or(0.0))[0].clone();
        if off.is_some() {
            e.event(Event::NoteOff { key: 64, id: -1 });
        }
        left.extend_from_slice(&play(&mut e, 1.2)[0]);
        // The window's middle stands for it.
        near(level(&left, at - 0.0083) - full, expected, 0.3, "envelope");
    }
}

#[test]
fn the_filter_has_fluidsynths_height_at_its_cutoff() {
    // Cutoff, resonance in cB, dB against no filter at all: half the
    // resonance less 3.01 at the cutoff, level with it well below.
    let flat = level(&play_one(&[], 0.3), 0.25);
    for (cutoff, q, expected) in [
        (7437, 0, -3.01),
        (7437, 100, 1.99),
        (7437, 200, 6.99),
        (11_000, 0, 0.0),
    ] {
        let filtered = level(&play_one(&[(8, cutoff), (9, q)], 0.3), 0.25);
        near(filtered - flat, expected, 0.15, "filter");
    }
}

#[test]
fn a_start_moved_before_the_regions_own_plays_from_there() {
    // Velocity takes the start from frame 200 back to 1; the sound ends at 150.
    let mut moved = bag(&[(0, 200)]);
    moved.1 = vec![[0x0002, 0, -200i16 as u16, 0, 0]];
    let mut e = engine(set(&[moved]), 150);
    on(&mut e, 64, 127);
    let [left, _] = play(&mut e, 0.1);
    assert!(left[..100].iter().any(|x| x.abs() > 0.1));
}

fn play_one(gens: &[(u16, i32)], secs: f32) -> Vec<f32> {
    let mut e = engine(set(&[zone(gens)]), 48_000);
    on(&mut e, 64, 100);
    play(&mut e, secs)[0].clone()
}

#[test]
fn a_class_ends_the_others_but_not_its_own_note() {
    let of = |key: u8, pan| zone(&[(KEYS, range(key, key)), (57, 1), (17, pan)]);
    let zones = [of(60, -500), of(62, 500), of(64, -500), of(64, 500)];
    let mut e = engine(set(&zones), 48_000);
    on(&mut e, 60, 100);
    play(&mut e, 0.1);
    on(&mut e, 62, 100);
    let [left, right] = play(&mut e, 0.6);
    assert!(level(&left, 0.45) < -100.0 && level(&right, 0.45) > -30.0);
    // A stereo pair is two zones of one note.
    on(&mut e, 64, 100);
    let [left, right] = play(&mut e, 0.6);
    assert!(level(&left, 0.45) > -30.0 && level(&right, 0.45) > -30.0);
}

#[test]
fn the_three_loop_modes_and_a_loop_from_before_the_start() {
    // Mode, start offset; whether it sounds while held and after the release.
    let cases = [
        (0, 0, false, false),
        (1, 0, true, true),
        (3, 0, true, false),
        (1, 50, true, true),
    ];
    for (mode, start, held, released) in cases {
        let gens: &[(u16, i32)] = &[(54, mode), (0, start), (38, 1200)];
        // Past the loop the sound is silent.
        let mut e = engine(set(&[bag(gens)]), 100);
        on(&mut e, 64, 100);
        let heard = |x: [Vec<f32>; 2], at| level(&x[0], at) > -40.0;
        assert_eq!(heard(play(&mut e, 0.3), 0.2), held, "mode {mode}");
        e.event(Event::NoteOff { key: 64, id: -1 });
        assert_eq!(heard(play(&mut e, 0.3), 0.1), released, "mode {mode}");
    }
}

#[test]
fn nonsense_amounts_stay_harmless() {
    let sources = [
        0x0000, 0x0502, 0x0E03, 0x0081, 0x020E, 0x000D, 0x0010, 0xFFFF, 0x0A87,
    ];
    let dests: Vec<u16> = (0..61).chain([0x8001]).collect();
    for amount in [i16::MIN, -1, i16::MAX] {
        let gens: Vec<(u16, i32)> = (0..59)
            .filter(|g| ![41, 43, 44, 53].contains(g))
            .map(|g| (g, i32::from(amount)))
            .collect();
        let mut all = bag(&gens);
        for (i, &dest) in dests.iter().enumerate() {
            let by = |n: usize| sources[n % sources.len()];
            all.1
                .push([by(i), dest, amount as u16, by(i / 3), (i % 4) as u16]);
        }
        let mut wild = zone(&[]);
        wild.1 = all.1.clone();
        let mut e = engine(set(&[all, wild]), 48_000);
        for key in [0, 64, 127] {
            on(&mut e, key, 127);
            e.event(Event::Controller {
                number: 1,
                value: 1.0,
            });
            let [left, right] = play(&mut e, 0.1);
            assert!(left.iter().chain(&right).all(|x| x.is_finite()), "{amount}");
        }
    }
}
