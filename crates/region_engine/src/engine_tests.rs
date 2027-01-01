use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use note_expression::Kind;
use xorshift::XorShift64Star;

use crate::lfo::LfoState;
use crate::voice::Voice;
use crate::{
    builtin_curve, AdsrParams, Bank, Curve, Eg, Engine, Event, Filter, FilterKind, Frames, Lfo,
    LoopMode, OffMode, Part, Region, Route, Sound, SoundData, Source, Stages, Target, Trigger,
    Wave, MAX_VOICES, NO_LIMIT, POLY_PRESSURE,
};

const RATE: f32 = 48_000.0;

/// A route from the region's first LFO.
fn lfo_route(to: Target, amount: f32) -> Route {
    Route {
        source: Source::Lfo(0),
        ..Route::new(0, to, amount)
    }
}

/// A region over the whole of a sound of `len` frames, looped over all of it.
fn looped(len: u64, set: impl FnOnce(&mut Region)) -> Region {
    let mut region = Region {
        sound: Sound {
            frames: 0..len,
            loop_mode: LoopMode::Continuous,
            loop_frames: 0..len,
            ..Sound::default()
        },
        ..Region::default()
    };
    region.pitch.key_track = 0.0;
    set(&mut region);
    region
}

fn mono(samples: Vec<f32>) -> SoundData {
    SoundData::new(Frames::Float(samples.into()), 1, RATE as u32).unwrap()
}

/// 1000 frames of one value.
fn flat(value: f32) -> SoundData {
    mono(vec![value; 1000])
}

/// An engine and the events still to come, by frame from the next block's
/// first: it cuts its blocks at them, as a plugin does.
struct Rig {
    engine: Engine,
    queue: Vec<(usize, Event)>,
}

impl Deref for Rig {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        &self.engine
    }
}

impl DerefMut for Rig {
    fn deref_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }
}

impl Rig {
    fn event(&mut self, at: usize, event: Event) {
        let after = self.queue.partition_point(|q| q.0 <= at);
        self.queue.insert(after, (at, event));
    }

    fn express(&mut self, at: usize, key: Option<u8>, id: i64, kind: Kind, value: f64) {
        let event = Event::Expression {
            key,
            id,
            kind,
            value,
        };
        self.event(at, event);
    }

    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len();
        let mut at = 0;
        loop {
            while self.queue.first().is_some_and(|q| q.0 <= at) {
                let (_, event) = self.queue.remove(0);
                self.engine.event(event);
            }
            if at >= frames {
                break;
            }
            let end = self.queue.first().map_or(frames, |q| q.0.min(frames));
            self.engine.render(&mut left[at..end], &mut right[at..end]);
            at = end;
        }
        self.queue.iter_mut().for_each(|q| q.0 -= frames);
    }
}

fn engine(regions: Vec<Region>, sound: SoundData) -> Rig {
    Rig {
        engine: Engine::new(Bank::new(regions, &[]).unwrap(), vec![sound], RATE, 7),
        queue: Vec::with_capacity(1024),
    }
}

fn render(engine: &mut Rig, frames: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut left, mut right) = (vec![9.0; frames], vec![9.0; frames]);
    engine.render(&mut left, &mut right);
    (left, right)
}

fn on(engine: &mut Rig, at: usize, key: u8, id: i64) {
    let velocity = 1.0;
    engine.event(at, Event::NoteOn { key, velocity, id });
}

fn off(engine: &mut Rig, at: usize, key: u8, id: i64) {
    engine.event(at, Event::NoteOff { key, id });
}

fn live(engine: &Engine) -> Vec<&Voice> {
    engine.voices.iter().filter(|v| v.off.is_none()).collect()
}

fn largest_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn every_event_lands_on_its_frame_however_the_blocks_are_cut() {
    let script = |engine: &mut Rig, with_off: bool| {
        on(engine, 101, 60, 1);
        on(engine, 733, 67, 2);
        engine.express(901, None, 2, Kind::Tuning, 0.3);
        engine.express(950, Some(67), -1, Kind::Brightness, 0.9);
        if with_off {
            off(engine, 1203, 60, -1);
        }
        engine.event(1500, Event::AllSoundOff);
    };
    let make = || {
        let regions = vec![looped(997, |r| {
            r.pitch.key_track = 100.0;
            r.eg.stages.attack = 0.004;
            r.eg.stages.release = 0.1;
            r.delay = 0.0005;
            r.eg.stages.delay = 0.0002;
        })];
        engine(regions, noise(997))
    };
    let mut whole = make();
    script(&mut whole, true);
    let (left, right) = render(&mut whole, 2400);

    // Two delays of 24 and 9 frames after the event at 101.
    let start = 101 + 24 + 9;
    assert!(left[..start].iter().all(|x| *x == 0.0));
    assert_ne!(left[start], 0.0);
    let mut held = make();
    script(&mut held, false);
    let held = render(&mut held, 2400).0;
    let first = left.iter().zip(&held).position(|(a, b)| a != b);
    assert_eq!(first, Some(1203));

    let mut rng = XorShift64Star::new(11);
    for _ in 0..20 {
        let mut split = make();
        script(&mut split, true);
        let (mut l, mut r) = (Vec::new(), Vec::new());
        while l.len() < 2400 {
            let n = (1 + rng.next_below(90) as usize).min(2400 - l.len());
            let (a, b) = render(&mut split, n);
            l.extend(a);
            r.extend(b);
        }
        assert!(l == left && r == right);
    }
}

fn noise(len: usize) -> SoundData {
    let mut rng = XorShift64Star::new(3);
    mono((0..len).map(|_| rng.next_bipolar() as f32).collect())
}

#[test]
fn decay_and_release_fall_90_db_over_their_time() {
    let db = |x: &[f32], at: usize| 20.0 * (x[at] / x[0]).log10();
    let fall = |sustain: f32| {
        let mut e = engine(
            vec![looped(1000, |r| {
                r.eg.stages.decay = 1.0;
                r.eg.stages.sustain = sustain;
                r.eg.stages.release = 1.0;
            })],
            flat(0.5),
        );
        on(&mut e, 0, 60, 1);
        let left = render(&mut e, 48_000).0;
        (e, left)
    };
    let (e, decayed) = fall(0.0);
    assert!((db(&decayed, 24_000) + 45.0).abs() < 0.2);
    assert!((db(&decayed, 47_500) + 90.0 * 47_500.0 / 48_000.0).abs() < 0.3);
    drop(e);
    // A sustain of -20 dB is reached 2/9 of the way down and held.
    let held = fall(0.1).1;
    assert!((db(&held, 47_000) + 20.0).abs() < 0.05);
    assert!((db(&held, 6_000) + 90.0 / 8.0).abs() < 0.2);
    // One under -50 dB ends by itself, the key still down.
    let mut quiet = fall(0.002).0;
    render(&mut quiet, 48_000);
    assert!(quiet.silent());
    // Sustain 0 ends with the decay, however long the release.
    let mut short = engine(
        vec![looped(1000, |r| {
            r.eg.stages.decay = 0.1;
            r.eg.stages.sustain = 0.0;
            r.eg.stages.release = 5.0;
        })],
        flat(0.5),
    );
    on(&mut short, 0, 60, 1);
    render(&mut short, 9_600);
    assert!(short.silent());

    let (mut e, _) = fall(1.0);
    off(&mut e, 0, 60, 1);
    let released = render(&mut e, 48_000).0;
    assert!((db(&released, 24_000) + 45.0).abs() < 0.2);
    assert!((db(&released, 47_500) + 90.0 * 47_500.0 / 48_000.0).abs() < 0.3);
    render(&mut e, 100);
    assert!(e.silent());
}

#[test]
fn pan_width_position_and_velocity_follow_sfizz() {
    let half = std::f32::consts::FRAC_1_SQRT_2;
    // (channels, pan, width, position, veltrack, velocity, left, right) of a
    // sound that is 1 on the left and 0 on the right (mono: 1).
    let table = [
        (1, 0.0, 1.0, 0.0, 1.0, 1.0, half, half),
        (1, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0),
        (2, 0.0, 1.0, 0.0, 1.0, 1.0, half, 0.0),
        (2, 0.0, -1.0, 0.0, 1.0, 1.0, 0.0, half),
        (2, 0.0, 0.0, 0.0, 1.0, 1.0, half / 2.0, half / 2.0),
        (2, 0.0, 1.0, -1.0, 1.0, 1.0, half * 1.412_537_5, 0.0),
        (1, -1.0, 1.0, 0.0, 1.0, 0.5, 0.25, 0.0),
        (1, -1.0, 1.0, 0.0, 0.5, 0.5, 0.625, 0.0),
        (1, -1.0, 1.0, 0.0, -1.0, 0.5, 0.75, 0.0),
    ];
    for (row, (channels, pan, width, position, tracking, velocity, l, r)) in
        table.into_iter().enumerate()
    {
        let frames = if channels == 1 {
            vec![1.0; 1000]
        } else {
            (0..2000).map(|i| (1 - i % 2) as f32).collect()
        };
        let data = SoundData::new(Frames::Float(frames.into()), channels, RATE as u32).unwrap();
        let region = looped(1000, |region| {
            region.amp.pan = pan;
            region.amp.width = width;
            region.amp.position = position;
            region.amp.velocity_tracking = tracking;
        });
        let mut e = engine(vec![region], data);
        let id = -1;
        e.event(
            0,
            Event::NoteOn {
                key: 60,
                velocity,
                id,
            },
        );
        let (left, right) = render(&mut e, 200);
        assert!((left[100] - l).abs() < 1e-3, "{row}: left {}", left[100]);
        assert!((right[100] - r).abs() < 1e-3, "{row}: right {}", right[100]);
    }
}

#[test]
fn a_note_expression_reaches_only_the_voices_it_addresses() {
    let mut e = engine(vec![looped(1000, |_| {})], flat(0.5));
    on(&mut e, 0, 60, 1);
    on(&mut e, 0, 60, 2);
    e.express(0, Some(60), 2, Kind::Pan, 0.0);
    let (left, right) = render(&mut e, 2000);
    // Both voices on the left, only the first on the right.
    assert!((left[1999] - 2.0 * right[1999]).abs() < 1e-4);
    assert!(right[1999] > 0.1);
    // Without an id only the key's newest note: the hit still ringing keeps its pan.
    let mut e = engine(vec![looped(1000, |_| {})], flat(0.5));
    on(&mut e, 0, 60, -1);
    on(&mut e, 10, 60, -1);
    e.express(10, Some(60), -1, Kind::Pan, 0.0);
    let (left, right) = render(&mut e, 2000);
    assert!((left[1999] - 2.0 * right[1999]).abs() < 1e-4);
    assert!(right[1999] > 0.1);
}

#[test]
fn a_start_silences_as_off_by_and_off_mode_say() {
    // (off_by, off_mode, spares_own_note, same key, sounding after 100 ms, after 1 s)
    let table = [
        (Some(3), OffMode::Fast, false, false, 2, 2),
        (Some(2), OffMode::Fast, false, false, 1, 1),
        (Some(2), OffMode::Normal, false, false, 2, 1),
        (Some(2), OffMode::Time(0.4), false, false, 2, 1),
        (Some(2), OffMode::Time(0.01), false, false, 1, 1),
        // The first voice of the note itself, not yet heard.
        (Some(2), OffMode::Fast, false, true, 1, 1),
        (Some(2), OffMode::Fast, true, true, 2, 2),
    ];
    for (row, (off_by, off_mode, spares, same_key, early, late)) in table.into_iter().enumerate() {
        let regions = vec![
            looped(1000, |r| {
                r.keys = 60..=60;
                r.group = 1;
                r.off_by = off_by;
                r.off_mode = off_mode;
                r.spares_own_note = spares;
                r.eg.stages.release = 0.5;
            }),
            looped(1000, |r| {
                r.keys = if same_key { 60..=60 } else { 62..=62 };
                r.group = 2;
            }),
        ];
        let mut e = engine(regions, flat(0.5));
        on(&mut e, 0, 60, 1);
        if !same_key {
            on(&mut e, 500, 62, 2);
        }
        render(&mut e, 500 + 4_800);
        assert_eq!(e.voices.len(), early, "row {row}");
        render(&mut e, 48_000);
        assert_eq!(e.voices.len(), late, "row {row}");
    }
}

#[test]
fn a_polyphony_takes_the_oldest_and_note_polyphony_masks_the_softer() {
    // (set on the first layer, layers, two notes as (key, velocity), ids still
    // sounding)
    type Set = fn(&mut Region);
    type Row = (Set, usize, [(u8, f32); 2], &'static [i64]);
    let note: Set = |r| r.note_polyphony = 1;
    let unmasked: Set = |r| {
        r.note_polyphony = 1;
        r.self_mask = false;
    };
    let region: Set = |r| r.polyphony = 1;
    let group: Set = |r| r.group_polyphony = 1;
    let table: [Row; 8] = [
        (note, 1, [(60, 0.5), (60, 1.0)], &[2]),
        (note, 1, [(60, 1.0), (60, 0.5)], &[1, 2]),
        (unmasked, 1, [(60, 1.0), (60, 0.5)], &[2]),
        (note, 1, [(60, 0.5), (62, 1.0)], &[1, 2]),
        (region, 1, [(60, 1.0), (62, 0.5)], &[2]),
        (group, 1, [(60, 1.0), (62, 0.5)], &[2]),
        (|_| {}, 1, [(60, 1.0), (60, 0.5)], &[1, 2]),
        // The other layer of the first note goes with it.
        (region, 2, [(60, 1.0), (62, 0.5)], &[2, 2]),
    ];
    for (row, (set, layers, notes, sounding)) in table.into_iter().enumerate() {
        let mut regions = vec![looped(1000, set)];
        regions.extend((1..layers).map(|_| looped(1000, |_| {})));
        let mut e = engine(regions, flat(0.5));
        for (id, (key, velocity)) in (1..).zip(notes) {
            e.event(100 * id as usize, Event::NoteOn { key, velocity, id });
        }
        render(&mut e, 1000);
        let ids: Vec<i64> = live(&e).iter().map(|v| v.id).collect();
        assert_eq!(ids, sounding, "row {row}");
    }
}

#[test]
fn a_full_engine_steals_the_released_then_the_oldest_without_a_click() {
    let make = || {
        let region = looped(1000, |r| {
            r.eg.stages.attack = 0.01;
            r.eg.stages.release = 2.0;
        });
        let mut e = engine(vec![region], flat(1.0 / 256.0));
        for i in 0..MAX_VOICES {
            on(&mut e, i, (i % 128) as u8, i as i64);
        }
        render(&mut e, 2_000);
        e
    };
    let taken = |e: &Engine| -> Vec<i64> {
        let off = e.voices.iter().filter(|v| v.off.is_some());
        off.map(|v| v.id).collect()
    };
    // The 257th takes the oldest, or the one in release.
    for (release, victim) in [(None, 0), (Some(100), 100)] {
        let mut e = make();
        if let Some(id) = release {
            off(&mut e, 0, (id % 128) as u8, id);
        }
        render(&mut e, 4_800);
        let before = render(&mut e, 100).0;
        on(&mut e, 10, 0, 999);
        let fading = render(&mut e, 100).0;
        assert_eq!((taken(&e), e.steals()), (vec![victim], 1));
        let after = render(&mut e, 300).0;
        let joined = [before, fading, after].concat();
        assert!(largest_step(&joined) < 5e-4, "{}", largest_step(&joined));
    }
    // 600 on one frame: the old ones fade, those of them never heard just go.
    let mut e = make();
    let before = render(&mut e, 100).0;
    for i in 0..600 {
        on(&mut e, 10, (i % 128) as u8, 1_000 + i);
    }
    let after = render(&mut e, 1_000).0;
    assert_eq!((live(&e).len(), e.steals()), (MAX_VOICES, 600));
    let joined = [&before[..], &after[..]].concat();
    assert!(largest_step(&joined) < 0.04, "{}", largest_step(&joined));
    // Two full sets within a fade: no more than 256 keep fading.
    for block in 0..2 {
        for i in 0..MAX_VOICES {
            on(&mut e, 0, (i % 128) as u8, 2_000 + block);
        }
        render(&mut e, 20);
    }
    assert_eq!(e.voices.len(), 2 * MAX_VOICES);
}

#[test]
fn a_release_sample_starts_only_while_its_note_sounds() {
    // (frames of the attack sound, release trigger, what happens, voices of
    // the release region afterwards)
    type Events = fn(&mut Rig);
    let tap: Events = |e| off(e, 4_000, 60, -1);
    let pedal: Events = |e| {
        let pedal = |value| Event::Controller { number: 64, value };
        e.event(10, pedal(1.0));
        off(e, 100, 60, -1);
        e.event(4_000, pedal(0.0));
    };
    // Key 62 silences the note, which is as if it were let go.
    let choke: Events = |e| on(e, 4_000, 62, 9);
    let table = [
        (1_000, Trigger::Release, tap, 0),
        (48_000, Trigger::Release, tap, 1),
        (1_000, Trigger::ReleaseKey, tap, 1),
        (48_000, Trigger::Release, pedal, 1),
        (48_000, Trigger::Release, choke, 1),
    ];
    for (row, (len, trigger, events, released)) in table.into_iter().enumerate() {
        let regions = vec![
            looped(len, |r| {
                r.keys = 60..=60;
                r.sound.loop_mode = LoopMode::NoLoop;
                r.off_by = Some(5);
                r.eg.stages.release = 1.0;
            }),
            looped(48_000, |r| {
                r.keys = 60..=60;
                r.trigger = trigger;
            }),
            looped(48_000, |r| {
                r.keys = 62..=62;
                r.group = 5;
            }),
        ];
        let mut e = engine(regions, mono(vec![0.5; 48_000]));
        on(&mut e, 0, 60, 1);
        events(&mut e);
        render(&mut e, 3_999);
        let started = |e: &Engine| live(e).iter().filter(|v| v.region == 1).count();
        // Nothing before the key or the pedal lets go.
        let early = if row == 3 { 0 } else { started(&e) };
        assert_eq!(early, 0, "row {row}");
        render(&mut e, 100);
        assert_eq!(started(&e), released, "row {row}");
    }
}

#[test]
fn a_looped_sine_a_semitone_up_holds_for_ten_seconds() {
    // Ten periods of 480 Hz.
    let sine = (0..1000)
        .map(|i| (i as f32 * std::f32::consts::TAU / 100.0).sin())
        .collect();
    let mut e = engine(
        vec![looped(1000, |r| r.pitch.key_track = 100.0)],
        mono(sine),
    );
    on(&mut e, 0, 61, 1);
    let left = render(&mut e, 480_000).0;
    let rising = |x: &[f32]| x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    let want = 480.0 * 2f32.powf(1.0 / 12.0);
    for second in [&left[..48_000], &left[432_000..]] {
        assert!((rising(second) as f32 - want).abs() <= 1.5);
        let peak = second.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        assert!((peak - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01);
    }
}

/// Every kind of region there is, on a handful of keys.
fn wild(rng: &mut XorShift64Star) -> Vec<Region> {
    let modes = [
        LoopMode::NoLoop,
        LoopMode::OneShot,
        LoopMode::Continuous,
        LoopMode::Sustain,
    ];
    let triggers = [Trigger::Attack, Trigger::Release, Trigger::ReleaseKey];
    (0..40)
        .map(|_| {
            looped(1 + u64::from(rng.next_below(3_000)), |r| {
                let key = 60 + rng.next_below(6) as u8;
                r.keys = key..=key + 2;
                r.sound.loop_mode = modes[rng.next_below(4) as usize];
                r.sound.loop_crossfade = rng.next_below(3) as f32 * 0.01;
                r.trigger = triggers[rng.next_below(5).saturating_sub(2) as usize];
                r.group = i64::from(rng.next_below(3));
                r.off_by = (rng.next_below(3) == 0).then(|| i64::from(rng.next_below(3)));
                r.off_mode = [OffMode::Fast, OffMode::Normal, OffMode::Time(0.05)]
                    [rng.next_below(3) as usize];
                r.note_polyphony = 1 + rng.next_below(9);
                r.polyphony = 1 + rng.next_below(40);
                r.pitch.key_track = 100.0 * rng.next_below(30) as f32;
                r.delay = rng.next_below(2) as f32 * 0.01;
                r.offset_random = u64::from(rng.next_below(2) * 5_000);
                r.eg.stages.delay = rng.next_below(2) as f32 * 0.005;
                r.eg.stages.sustain = rng.next_below(3) as f32 * 0.5;
                r.eg.stages.decay = 0.3;
                if rng.next_below(10) == 0 {
                    r.on_controllers = vec![(1, 0.5..=1.0)];
                }
                let to = [
                    Target::Gain,
                    Target::Pitch,
                    Target::EgSustain,
                    Target::Offset,
                ];
                r.eg.dynamic = rng.next_below(2) == 0;
                r.routes = (0..rng.next_below(12))
                    .map(|_| Route {
                        smooth: rng.next_below(2) as f32 * 0.02,
                        ..Route::new(1, to[rng.next_below(4) as usize], 3.0)
                    })
                    .collect();
                if rng.next_below(2) == 0 {
                    r.filters[0] = Some(Filter {
                        kind: [FilterKind::LowPass, FilterKind::HighPass]
                            [rng.next_below(2) as usize],
                        poles: [1, 2, 4, 6][rng.next_below(4) as usize],
                        cutoff: 20.0 + 8_000.0 * rng.next_f32(),
                        resonance: 40.0 * rng.next_f32(),
                        ..Filter::default()
                    });
                    r.lfos = vec![Lfo {
                        wave: Wave::SampleHold,
                        freq: 30.0,
                        delay: 0.01,
                        fade: 0.02,
                        ..Lfo::default()
                    }];
                    r.routes.push(lfo_route(Target::Cutoff(0), 2_400.0));
                }
                if rng.next_below(3) == 0 {
                    set_eg_and_eq(r, 100.0 + 8_000.0 * rng.next_f32());
                }
                if rng.next_below(3) == 0 {
                    r.eg.shapes = Some([20.0 * rng.next_f32() - 10.0; 3]);
                    r.off_shape = 20.0 * rng.next_f32() - 10.0;
                }
                r.part = rng.next_below(4) as u8;
            })
        })
        .collect()
}

fn wild_part(rng: &mut XorShift64Star) -> Part {
    let envelope = AdsrParams {
        release_secs: 0.02 * rng.next_f32(),
        ..AdsrParams::DEFAULT
    };
    Part {
        gain: 2.0 * rng.next_f32(),
        pan: rng.next_bipolar() as f32,
        tune: 200.0 * rng.next_f32() - 100.0,
        glide: rng.next_below(2) == 0,
        attack: 2.0 * rng.next_f32(),
        release: 2.0 * rng.next_f32(),
        envelope: (rng.next_below(3) == 0).then_some(envelope),
        run: rng.next_below(3) == 0,
        choke: rng.next_below(3) as u8,
        hit_limit: [1, 3, NO_LIMIT][rng.next_below(3) as usize],
    }
}

#[test]
fn a_long_storm_of_events_neither_allocates_nor_panics_and_ends_in_silence() {
    let mut rng = XorShift64Star::new(23);
    let mut e = engine(wild(&mut rng), mono(vec![0.2; 3_000]));
    let (mut left, mut right) = (vec![0.0; 512], vec![0.0; 512]);
    let count = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = count();
    let mut most = 0;
    for _ in 0..1_500 {
        for _ in 0..rng.next_below(12) {
            let at = rng.next_below(700) as usize;
            let key = 60 + rng.next_below(8) as u8;
            let id = i64::from(rng.next_below(4)) - 1;
            let value = rng.next_f32();
            let kind = Kind::Brightness;
            let event = match rng.next_below(40) {
                0..=17 => Event::NoteOn {
                    key,
                    velocity: value,
                    id,
                },
                18..=29 => Event::NoteOff { key, id },
                30..=32 => Event::Controller { number: 64, value },
                33 => Event::Controller { number: 66, value },
                34 => Event::Controller { number: 1, value },
                35 => Event::Expression {
                    key: Some(key),
                    id,
                    kind,
                    value: f64::from(value),
                },
                36 => Event::AllNotesOff,
                37 => Event::AllSoundOff,
                38 => Event::Program(key),
                _ => Event::Reset,
            };
            e.event(at, event);
        }
        if rng.next_below(20) == 0 {
            let part = rng.next_below(4) as u8;
            e.set_part(part, wild_part(&mut rng));
            if rng.next_below(10) == 0 {
                e.cut_part(part);
            }
            e.set_tone(40_000.0 * rng.next_f32());
            e.set_level(2.0 * rng.next_f32());
        }
        let n = 1 + rng.next_below(512) as usize;
        e.render(&mut left[..n], &mut right[..n]);
        most = most.max(e.voices.len());
        assert!(left.iter().chain(&right).all(|x| x.is_finite()));
    }
    e.event(
        0,
        Event::Controller {
            number: 64,
            value: 0.0,
        },
    );
    e.event(700, Event::AllNotesOff);
    for _ in 0..1_000 {
        e.render(&mut left, &mut right);
    }
    assert_eq!(count(), before);
    assert!(e.silent(), "{} voices", e.voices.len());
    // The storm was one.
    assert!(most > 50, "{most}");
}

fn set_filter(r: &mut Region, cutoff: f32, resonance: f32) {
    r.filters[0] = Some(Filter {
        cutoff,
        resonance,
        key_track: f32::INFINITY,
        ..Filter::default()
    });
}

/// An LFO at `freq` Hz on pitch, gain and, over a filter, cutoff.
fn set_lfo(r: &mut Region, freq: f32) {
    set_filter(r, 1_000.0, 0.0);
    r.filters[0].iter_mut().for_each(|f| f.key_track = 0.0);
    r.lfos = vec![Lfo {
        freq,
        ..Lfo::default()
    }];
    for to in [Target::Pitch, Target::Gain, Target::Cutoff(0)] {
        r.routes.push(lfo_route(to, 1e9));
    }
}

/// A pitch envelope and an EQ band at `freq` Hz that the envelope and
/// controller 1 move.
fn set_eg_and_eq(r: &mut Region, freq: f32) {
    r.mod_egs[0] = Some(Eg {
        stages: Stages {
            delay: 0.001,
            attack: 0.01,
            decay: 0.02,
            sustain: 0.5,
            release: 0.03,
            ..Stages::default()
        },
        ..Eg::default()
    });
    r.eq[1] = Some(Filter {
        kind: FilterKind::Peaking,
        cutoff: freq,
        resonance: 1.0,
        gain: 6.0,
        ..Filter::default()
    });
    let of_eg = |to, amount| Route {
        source: Source::Eg(0),
        ..Route::new(0, to, amount)
    };
    r.routes.push(of_eg(Target::Pitch, 700.0));
    r.routes.push(of_eg(Target::EqGain(1), 6.0));
    r.routes.push(Route::new(1, Target::EqFreq(1), 2_000.0));
}

#[test]
fn nonsense_values_are_harmless_and_no_number_reaches_the_mix() {
    // (set, silent)
    type Set = fn(&mut Region);
    let table: [(Set, bool); 14] = [
        (
            |r| {
                r.eg.stages.attack = 0.01;
                r.eg.shapes = Some([f32::NAN, f32::INFINITY, -1e9]);
                r.off_shape = f32::NAN;
            },
            false,
        ),
        (|r| set_eg_and_eq(r, f32::NAN), false),
        (
            |r| {
                set_eg_and_eq(r, 1e9);
                r.eq.iter_mut()
                    .flatten()
                    .for_each(|b| b.resonance = f32::NAN);
                let eg = r.mod_egs.iter_mut().flatten();
                eg.for_each(|e| e.stages.attack = f32::NAN);
            },
            false,
        ),
        // A sweep that blows the filter up.
        (
            |r| {
                set_filter(r, 1_000.0, 30.0);
                r.filters[0].iter_mut().for_each(|f| f.key_track = 0.0);
                r.lfos = vec![Lfo {
                    freq: 1_000.0,
                    ..Lfo::default()
                }];
                r.routes = vec![lfo_route(Target::Cutoff(0), 4_800.0)];
            },
            false,
        ),
        (|r| set_filter(r, 0.0, 0.0), false),
        (|r| set_filter(r, f32::NAN, f32::NAN), false),
        (|r| set_filter(r, 1e9, 1_000.0), false),
        (|r| set_lfo(r, 1e9), false),
        (|r| set_lfo(r, f32::NAN), false),
        // A key above the centre then reads the sound at a ratio of 0.
        (|r| r.pitch.key_track = -1e6, false),
        (|r| r.amp.pan = f32::NAN, true),
        (|r| r.amp.gain_db = f32::INFINITY, true),
        (|r| r.amp.width = f32::INFINITY, true),
        // A controller's voice on a centre past the keys, which the note
        // then silences.
        (
            |r| {
                r.pitch.key_center = 200;
                r.on_controllers = vec![(1, 0.5..=1.0)];
                r.off_by = Some(0);
            },
            false,
        ),
    ];
    for (row, (set, silent)) in table.into_iter().enumerate() {
        let data = SoundData::new(Frames::Float(vec![0.5; 2000].into()), 2, RATE as u32);
        let mut e = engine(vec![looped(1000, set)], data.unwrap());
        let value = 1.0;
        e.event(0, Event::Controller { number: 1, value });
        on(&mut e, 0, 61, 1);
        let (left, right) = render(&mut e, 48_000);
        assert!(left.iter().chain(&right).all(|x| x.is_finite()), "{row}");
        assert_eq!(left.iter().all(|x| *x == 0.0), silent, "{row}");
    }
}

#[test]
fn resetting_the_controllers_lifts_the_pedal() {
    let mut e = engine(vec![looped(1000, |_| {})], flat(0.5));
    let value = 1.0;
    e.event(0, Event::Controller { number: 64, value });
    on(&mut e, 0, 60, 1);
    off(&mut e, 100, 60, 1);
    render(&mut e, 4_800);
    assert!(!e.silent());
    e.event(0, Event::ResetControllers);
    render(&mut e, 4_800);
    assert!(e.silent());
}

/// The level of a held note of `region` over a sound of ones, at controller 1
/// standing at `cc`: left and right of a centred mono note are 1.
fn level(region: Region, data: SoundData, cc: f32) -> (f32, f32) {
    let mut e = engine(vec![region], data);
    let centre = std::f32::consts::FRAC_PI_4.cos();
    e.event(
        0,
        Event::Controller {
            number: 1,
            value: cc,
        },
    );
    on(&mut e, 0, 60, 1);
    let (left, right) = render(&mut e, 600);
    (left[500] / centre, right[500] / centre)
}

#[test]
fn a_route_is_heard_at_the_controller_through_its_curve() {
    let half = 64.0 / 127.0;
    let db = |x: f32| decibel::db_to_gain(x);
    let builtin = |i| Some(Arc::new(builtin_curve(i)));
    let own: Arc<Curve> = Arc::new(std::array::from_fn(|i| if i < 64 { 0.25 } else { 0.75 }));
    let pan = |p: f32| {
        let at = (p + 1.0) * std::f32::consts::FRAC_PI_4;
        (at.cos() * 2f32.sqrt(), at.sin() * 2f32.sqrt())
    };
    // (to, amount, curve, left and right at controller 0, half and full)
    type Row = (Target, f32, Option<Arc<Curve>>, [(f32, f32); 3]);
    let same = |x: f32| (x, x);
    let gains = |g: [f32; 3]| g.map(same);
    let table: [Row; 7] = [
        (
            Target::Gain,
            -12.0,
            None,
            gains([1.0, db(-12.0 * half), db(-12.0)]),
        ),
        (
            Target::Gain,
            -12.0,
            builtin(2),
            gains([db(-12.0), db(-12.0 * (1.0 - half)), 1.0]),
        ),
        (
            Target::Gain,
            6.0,
            builtin(1),
            gains([db(-6.0), db(6.0 * (2.0 * half - 1.0)), db(6.0)]),
        ),
        (
            Target::Gain,
            -12.0,
            Some(own),
            gains([db(-3.0), db(-9.0), db(-9.0)]),
        ),
        (Target::Amplitude, 1.0, None, gains([0.0, half, 1.0])),
        (Target::Pan, 1.0, None, [same(1.0), pan(half), pan(1.0)]),
        (
            Target::Pan,
            -1.0,
            builtin(3),
            [pan(-1.0), pan(2.0 * half - 1.0), pan(1.0)],
        ),
    ];
    for (row, (to, amount, curve, expected)) in table.into_iter().enumerate() {
        for (cc, (l, r)) in [0.0, half, 1.0].into_iter().zip(expected) {
            let route = Route {
                curve: curve.clone(),
                ..Route::new(1, to, amount)
            };
            let got = level(looped(1000, |x| x.routes = vec![route]), flat(1.0), cc);
            assert!(
                (got.0 - l).abs() < 2e-3 && (got.1 - r).abs() < 2e-3,
                "row {row} at {cc}: {got:?}, not {l} {r}"
            );
        }
    }
}

#[test]
fn width_and_position_routes_move_a_stereo_sound() {
    // Left only: full width at rest, then to mono, and turned to the right.
    let sound = || {
        let samples: Vec<f32> = [1.0, 0.0].repeat(1000);
        SoundData::new(Frames::Float(samples.into()), 2, RATE as u32).unwrap()
    };
    let at = |to, amount, cc| {
        level(
            looped(1000, |r| r.routes = vec![Route::new(1, to, amount)]),
            sound(),
            cc,
        )
    };
    let (l, r) = at(Target::Width, -1.0, 0.0);
    assert!(l > 0.5 && r.abs() < 1e-6, "{l} {r}");
    let (l, r) = at(Target::Width, -1.0, 1.0);
    assert!((l - r).abs() < 1e-3 && l > 0.3, "{l} {r}");
    let (l, r) = at(Target::Position, 1.0, 1.0);
    assert!(l.abs() < 1e-3 && r.abs() < 1e-3, "{l} {r}");
}

/// The frames of the sound read per output frame by a note of `region` after
/// `before`, over a ramp.
fn speed(set: impl FnOnce(&mut Region), before: Event) -> f32 {
    let step = 1e-5;
    let data = mono((0..100_000).map(|i| 0.1 + i as f32 * step).collect());
    let mut e = engine(vec![looped(100_000, set)], data);
    e.event(0, before);
    on(&mut e, 0, 60, 1);
    let (left, _) = render(&mut e, 4_000);
    (left[3_000] - left[1_000]) / (2_000.0 * step * std::f32::consts::FRAC_PI_4.cos())
}

#[test]
fn the_wheel_and_a_pitch_route_change_the_speed() {
    let half = 64.0 / 127.0;
    let bend = |value| Event::Controller {
        number: crate::BEND,
        value,
    };
    let asymmetric = |r: &mut Region| (r.pitch.bend_up, r.pitch.bend_down) = (700.0, -1200.0);
    type Set = fn(&mut Region);
    let rows: [(Set, f32, f32); 5] = [
        (|_| {}, 1.0, 200.0),
        (|_| {}, -1.0, -200.0),
        (asymmetric, 1.0, 700.0),
        (asymmetric, -0.5, -600.0),
        (
            |r| (r.pitch.bend_up, r.pitch.bend_down) = (0.0, 0.0),
            1.0,
            0.0,
        ),
    ];
    for (row, (set, value, cents)) in rows.into_iter().enumerate() {
        let got = speed(set, bend(value));
        let want = (cents / 1200.0).exp2();
        assert!((got - want).abs() < 2e-3, "row {row}: {got}, not {want}");
    }
    let route = |r: &mut Region| r.routes = vec![Route::new(1, Target::Pitch, 1200.0)];
    for value in [0.0, half, 1.0] {
        let got = speed(route, Event::Controller { number: 1, value });
        assert!((got - value.exp2()).abs() < 2e-3, "{value}: {got}");
    }
}

/// A held note with `routes` on a sound of ones, `events` by frame, rendered
/// in blocks of `block`.
fn moved(region: Region, events: &[(usize, u16, f32)], block: usize, seed: u64) -> Vec<f32> {
    let bank = Bank::new(vec![region], &[]).unwrap();
    let mut e = Rig {
        engine: Engine::new(bank, vec![flat(1.0)], RATE, seed),
        queue: Vec::with_capacity(16),
    };
    on(&mut e, 0, 60, 1);
    for &(at, number, value) in events {
        e.event(at, Event::Controller { number, value });
    }
    let (mut left, mut right) = (vec![0.0; 6_000], vec![0.0; 6_000]);
    for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
        e.render(l, r);
    }
    left
}

#[test]
fn a_controller_moved_is_heard_from_the_next_cell_as_a_ramp() {
    let region = |smooth, dynamic| {
        looped(1000, |r| {
            r.eg.dynamic = dynamic;
            r.routes = vec![Route {
                smooth,
                ..Route::new(1, Target::Gain, -96.0)
            }];
        })
    };
    let out = moved(region(0.0, false), &[(1005, 1, 1.0)], 6_000, 7);
    let rest = out[1000];
    assert_eq!(out[1007], rest);
    assert!(out[1008] < rest);
    // A step takes 128 frames.
    assert!(out[1100] > rest * 0.1);
    assert!((out[1136] - rest * decibel::db_to_gain(-96.0)).abs() < 1e-6);
    assert!(largest_step(&out[900..]) <= rest / 128.0 + 1e-6);

    // Smoothed, a time constant in it has gone 63 % of the way in dB.
    let out = moved(region(0.02, false), &[(960, 1, 1.0)], 6_000, 7);
    let gone = decibel::gain_to_db(out[1920] / rest) / -96.0;
    assert!((gone - 0.63).abs() < 0.02, "{gone}");

    // The sustain follows only with `ampeg_dynamic`.
    for (dynamic, follows) in [(false, false), (true, true)] {
        let region = looped(1000, |r| {
            r.eg.dynamic = dynamic;
            r.routes = vec![Route::new(1, Target::EgSustain, -0.5)];
        });
        let out = moved(region, &[(960, 1, 1.0)], 6_000, 7);
        assert_eq!(out[5_000] < rest * 0.6, follows, "{dynamic}");
    }

    // However the blocks are cut.
    let events = [
        (5, 1, 0.3),
        (1005, 1, 1.0),
        (1009, crate::BEND, 0.7),
        (2000, 1, 0.1),
    ];
    let whole = moved(region(0.01, false), &events, 6_000, 7);
    for block in [1, 7, 64, 509] {
        assert_eq!(
            moved(region(0.01, false), &events, block, 7),
            whole,
            "{block}"
        );
    }
}

#[test]
fn an_envelope_time_moved_under_a_note_keeps_its_level() {
    // (attack, decay, sustain, release, route, amount, note-off, move)
    let rows = [
        (
            0.0,
            0.0,
            1.0,
            0.25,
            Target::EgRelease,
            5.0,
            Some(960),
            5_760,
        ),
        (0.0, 2.0, 0.0, 0.03, Target::EgDecay, 60.0, None, 48_000),
        (0.5, 0.0, 1.0, 0.03, Target::EgAttack, -0.4, None, 4_800),
        (0.0, 5.0, 0.9, 0.03, Target::EgSustain, -0.8, None, 1_200),
    ];
    for (attack, decay, sustain, release, to, amount, note_off, at) in rows {
        let region = looped(1000, |r| {
            r.eg.dynamic = true;
            let s = &mut r.eg.stages;
            (s.attack, s.decay, s.sustain, s.release) = (attack, decay, sustain, release);
            r.routes = vec![Route::new(1, to, amount)];
        });
        let mut e = engine(vec![region], flat(1.0));
        on(&mut e, 0, 60, 1);
        if let Some(frame) = note_off {
            off(&mut e, frame, 60, 1);
        }
        let (number, value) = (1, 1.0);
        e.event(at, Event::Controller { number, value });
        let out = render(&mut e, at + 100).0;
        let (before, after) = (out[at - 1], out[at + 40]);
        assert!((after - before).abs() < 0.02, "{to:?}: {before} to {after}");
    }
}

#[test]
fn a_routes_second_source_multiplies_and_step_and_gain_are_bounded() {
    let at_1000 = |route: Route, moved_to: f32| {
        let mut e = engine(vec![looped(1000, |r| r.routes = vec![route])], flat(1.0));
        let control = |number, value| Event::Controller { number, value };
        e.event(0, control(1, 1.0));
        on(&mut e, 0, 60, 1);
        e.event(500, control(2, moved_to));
        render(&mut e, 1_000).0[999] / std::f32::consts::FRAC_PI_4.cos()
    };
    // The first source's glide, a long one, holds nothing of the second back.
    let also = |curve: Option<u32>| Route {
        smooth: 10.0,
        also: Some((Source::Cc(2), curve.map(|c| Arc::new(builtin_curve(c))))),
        ..Route::new(1, Target::Amplitude, 1.0)
    };
    assert!((at_1000(also(None), 0.25) - 0.25).abs() < 1e-3);
    assert!((at_1000(also(Some(2)), 0.25) - 0.75).abs() < 1e-3);
    // 60 % in steps of 4 % is on a step.
    let stepped = Route {
        step: 0.04,
        ..Route::new(1, Target::Amplitude, 0.6)
    };
    assert!((at_1000(stepped, 0.0) - 0.6).abs() < 1e-3);
    let loud = Route::new(1, Target::Gain, 200.0);
    assert!((at_1000(loud, 0.0) - 251.2).abs() < 0.1);
}

#[test]
fn the_first_note_and_the_first_after_a_reset_hear_alternate_1() {
    let region = looped(1000, |r| {
        r.routes = vec![Route::new(137, Target::Gain, -6.0)];
    });
    let mut e = engine(vec![region], flat(1.0));
    let level = |e: &mut Rig| {
        e.event(0, Event::AllSoundOff);
        render(e, 1_000);
        on(e, 0, 60, 1);
        render(e, 100).0[99]
    };
    let [first, second] = [level(&mut e), level(&mut e)];
    assert!((first / second - decibel::db_to_gain(-6.0)).abs() < 1e-3);
    e.event(0, Event::Reset);
    assert_eq!(level(&mut e), first);
}

#[test]
fn what_is_said_at_a_notes_start_is_read_at_its_birth() {
    let first = |routes: Vec<Route>, events: &[(usize, u16, f32)]| {
        let data = mono((0..10_000).map(|i| i as f32 * 1e-4).collect());
        let mut e = engine(vec![looped(10_000, |r| r.routes = routes)], data);
        for &(at, number, value) in events {
            e.event(at, Event::Controller { number, value });
        }
        on(&mut e, 0, 60, 1);
        render(&mut e, 2_000).0
    };
    let full = [(0, 1, 1.0)];
    let plain = first(vec![], &[]);
    let offset = first(vec![Route::new(1, Target::Offset, 1000.0)], &full);
    assert!((offset[100] - plain[1100]).abs() < 1e-5);
    let delayed = first(vec![Route::new(1, Target::Delay, 0.01)], &full);
    assert!(delayed[..480].iter().all(|x| *x == 0.0));
    assert!((delayed[580] - plain[100]).abs() < 1e-5);
    let attack = first(vec![Route::new(1, Target::EgAttack, 0.1)], &full);
    assert!(attack[500] < plain[500] * 0.2);
    // A velocity of 1 through the note's own controller.
    let velocity = first(vec![Route::new(131, Target::Gain, -6.0)], &[]);
    assert!((velocity[500] - plain[500] * decibel::db_to_gain(-6.0)).abs() < 1e-5);
}

#[test]
fn a_random_value_is_the_notes_own_and_repeats_with_the_seed() {
    let notes = |seed| {
        let region = looped(1000, |r| {
            r.routes = vec![Route::new(135, Target::Gain, -24.0)]
        });
        let bank = Bank::new(vec![region], &[]).unwrap();
        let mut e = Engine::new(bank, vec![flat(1.0)], RATE, seed);
        let velocity = 1.0;
        // Two notes, then the same two after a reset.
        [false, true].map(|reset| {
            if reset {
                e.event(Event::Reset);
            }
            [(60, 1), (61, 2)].map(|(key, id)| {
                e.event(Event::AllSoundOff);
                e.render(&mut [0.0; 1024], &mut [0.0; 1024]);
                e.event(Event::NoteOn { key, velocity, id });
                let (mut left, mut right) = ([0.0; 64], [0.0; 64]);
                e.render(&mut left, &mut right);
                left[32]
            })
        })
    };
    let [first, after_reset] = notes(7);
    let [a, b] = first;
    assert!(a != b, "{a} {b}");
    assert_eq!(after_reset, first, "a reset starts the series again");
    assert_eq!(notes(7)[0], first);
    assert!(notes(8)[0] != first);
}

/// The level in dB of a sine of `hz` through a note of `set`, against the same
/// note of `plain`.
fn response(set: impl Fn(&mut Rig), filter: Option<Filter>, hz: f32) -> f32 {
    let rms = |filter: Option<Filter>, set: &dyn Fn(&mut Rig)| {
        let wave = (0..4_800).map(|i| (std::f32::consts::TAU * hz * i as f32 / RATE).sin());
        let region = looped(4_800, |r| r.filters[0] = filter);
        let mut e = engine(vec![region], mono(wave.collect()));
        set(&mut e);
        on(&mut e, 0, 60, 1);
        let left = render(&mut e, 14_400).0;
        left[9_600..].iter().map(|x| x * x).sum::<f32>().sqrt()
    };
    20.0 * (rms(filter, &set) / rms(None, &|_| {})).log10()
}

#[test]
fn each_filter_type_answers_as_sfizz_at_three_frequencies() {
    use FilterKind::{BandPass, HighPass, HighShelf, LowPass, LowShelf, Notch, Peaking};
    // (type, poles, resonance, gain, dB at 100, 1000 and 8000 Hz of a 1 kHz filter)
    let table = [
        (LowPass, 1, 0.0, 0.0, [-0.1, -5.3, -21.4]),
        (LowPass, 2, 0.0, 0.0, [0.0, 0.4, -37.7]),
        (LowPass, 2, 6.0, 0.0, [0.1, 6.1, -37.7]),
        (LowPass, 2, 20.0, 0.0, [0.1, 20.2, -37.7]),
        (LowPass, 4, 0.0, 0.0, [0.0, 0.7, -75.4]),
        // The sine's own noise floor.
        (LowPass, 6, 0.0, 0.0, [0.1, 1.0, -88.0]),
        (HighPass, 1, 0.0, 0.0, [-16.7, -1.9, -0.4]),
        (HighPass, 2, 0.0, 0.0, [-40.0, 0.4, 0.0]),
        (BandPass, 2, 0.0, 0.0, [-20.3, 0.0, -19.2]),
        (Notch, 2, 0.0, 0.0, [-0.1, -60.0, -0.2]),
        (Peaking, 2, 1.0, 12.0, [0.2, 12.0, 0.3]),
        (LowShelf, 2, 1.0, 12.0, [12.0, 6.0, 0.0]),
        (HighShelf, 2, 1.0, 12.0, [0.0, 6.0, 12.0]),
    ];
    for (kind, poles, resonance, gain, expected) in table {
        let filter = Filter {
            kind,
            poles,
            cutoff: 1_000.0,
            resonance,
            gain,
            ..Filter::default()
        };
        for (hz, want) in [100.0, 1_000.0, 8_000.0].into_iter().zip(expected) {
            let got = response(|_| {}, Some(filter), hz);
            // Deep in a stop band only the depth counts.
            let near = (got - want).abs() < 0.6 || (want <= -60.0 && got < want + 3.0);
            assert!(
                near,
                "{kind:?} {poles} {resonance} at {hz}: {got}, not {want}"
            );
        }
    }
}

#[test]
fn key_and_velocity_tracking_and_routes_move_the_cutoff_by_their_cents() {
    let heard = |key, velocity, set: fn(&mut Filter), route: Option<Route>| {
        let region = looped(3_000, |r| {
            let mut filter = Filter {
                cutoff: 500.0,
                ..Filter::default()
            };
            set(&mut filter);
            r.filters[0] = Some(filter);
            r.routes.extend(route);
        });
        let mut e = engine(vec![region], noise(3_000));
        let value = 1.0;
        e.event(0, Event::Controller { number: 1, value });
        e.event(
            0,
            Event::NoteOn {
                key,
                velocity,
                id: 1,
            },
        );
        render(&mut e, 2_000).0
    };
    let octave_up = |f: &mut Filter| f.cutoff = 1_000.0;
    let want = heard(72, 0.5, octave_up, None);
    assert!(heard(72, 0.5, |f| f.key_track = 100.0, None) == want);
    assert!(heard(72, 0.5, |f| f.vel_track = 2_400.0, None) == want);
    let cutoff = Route::new(1, Target::Cutoff(0), 1_200.0);
    assert!(heard(72, 0.5, |_| {}, Some(cutoff)) == want);
    let resonance = Route::new(1, Target::Resonance(0), 6.0);
    let want = heard(72, 0.5, |f| f.resonance = 6.0, None);
    assert!(heard(72, 0.5, |_| {}, Some(resonance)) == want);
}

#[test]
fn a_fast_sweep_of_the_cutoff_makes_no_step() {
    // A resonant low pass swept four octaves 40 times a second over a sine.
    let wave = (0..4_800).map(|i| 0.1 * (std::f32::consts::TAU * i as f32 / 480.0).sin());
    let region = looped(4_800, |r| {
        r.filters[0] = Some(Filter {
            cutoff: 1_600.0,
            resonance: 18.0,
            ..Filter::default()
        });
        r.lfos = vec![Lfo {
            freq: 20.0,
            ..Lfo::default()
        }];
        r.routes = vec![lfo_route(Target::Cutoff(0), 2_400.0)];
    });
    let mut e = engine(vec![region], mono(wave.collect()));
    on(&mut e, 0, 60, 1);
    let out = render(&mut e, 9_600).0;
    // A coefficient jump once a cell makes steps of 1.2 times the sine's.
    let peak = out.iter().fold(0.0f32, |a, x| a.max(x.abs()));
    let slope = peak * std::f32::consts::TAU / 480.0;
    assert!(largest_step(&out[4_000..]) <= slope * 1.05, "{peak}");
}

#[test]
fn an_lfos_waves_are_sfizzs() {
    let table = [
        (Wave::Sine, [0.75, 0.75, -0.75, -0.75]),
        (Wave::Triangle, [0.5, 0.5, -0.5, -0.5]),
        (Wave::Square, [1.0, 1.0, 0.0, 0.0]),
        (Wave::Saw, [0.75, 0.25, -0.25, -0.75]),
        (Wave::Ramp, [-0.75, -0.25, 0.25, 0.75]),
        (Wave::Pulse75, [1.0, 1.0, 1.0, 0.0]),
        (Wave::Pulse25, [1.0, 0.0, 0.0, 0.0]),
    ];
    for (wave, want) in table {
        let lfo = Lfo {
            wave,
            freq: 1.0,
            ..Lfo::default()
        };
        let mut state = LfoState::default();
        state.advance(&lfo, 0.0, 6_000, RATE);
        for want in want {
            assert_eq!(state.value(&lfo, 1), want, "{wave:?}");
            state.advance(&lfo, 0.0, 12_000, RATE);
        }
    }
    let held = Lfo {
        wave: Wave::SampleHold,
        freq: 1.0,
        ..Lfo::default()
    };
    let mut state = LfoState::default();
    let mut values = Vec::new();
    for _ in 0..8 {
        state.advance(&held, 0.0, 6_000, RATE);
        values.push(state.value(&held, 1));
    }
    // 0 until half a period, then a new value every half.
    assert_eq!(&values[..3], [0.0; 3]);
    assert!(values[3] != 0.0 && values[3] == values[6] && values[7] != values[6]);
}

#[test]
fn an_lfo_is_heard_after_its_delay_faded_in_at_its_rate_and_depth() {
    // `wait` is `ampeg_delay`, which the LFO runs through.
    let heard = |delay, fade, routes: Vec<Route>, wait| {
        let region = looped(1000, |r| {
            r.eg.stages.delay = wait;
            r.lfos = vec![Lfo {
                delay,
                fade,
                freq: 2.0,
                ..Lfo::default()
            }];
            r.routes = routes;
        });
        let mut e = engine(vec![region], flat(1.0));
        let value = 0.5;
        e.event(0, Event::Controller { number: 1, value });
        on(&mut e, 0, 60, 1);
        let out = render(&mut e, 48_000).0;
        let rest = std::f32::consts::FRAC_PI_4.cos();
        move |at: usize| decibel::gain_to_db(out[at] / rest)
    };
    let gain = lfo_route(Target::Gain, -6.0);
    let db = heard(0.0, 0.0, vec![gain.clone()], 0.0);
    for (at, want) in [(6_000, -6.0), (12_000, 0.0), (18_000, 6.0), (30_000, -6.0)] {
        assert!((db(at) - want).abs() < 0.1, "{at}: {}", db(at));
    }
    let db = heard(0.0, 0.0, vec![gain.clone()], 0.25);
    assert!((db(18_000) - 6.0).abs() < 0.1, "{}", db(18_000));
    // A quarter period on: half the fade is over.
    let db = heard(0.25, 0.25, vec![gain.clone()], 0.0);
    assert!(
        db(11_999) == 0.0 && (db(18_000) + 3.0).abs() < 0.1,
        "{}",
        db(18_000)
    );
    // The controller at half: 2 Hz more is twice the rate, and a depth by
    // controller adds to the one without.
    let rate = Route::new(1, Target::LfoRate(0), 4.0);
    let db = heard(0.0, 0.0, vec![gain.clone(), rate], 0.0);
    assert!((db(3_000) + 6.0).abs() < 0.1, "{}", db(3_000));
    let depth = Route {
        also: Some((Source::Cc(1), None)),
        ..lfo_route(Target::Gain, -12.0)
    };
    let db = heard(0.0, 0.0, vec![gain, depth], 0.0);
    assert!((db(6_000) + 12.0).abs() < 0.1, "{}", db(6_000));
}

#[test]
fn the_players_knobs_left_alone_change_no_bit_and_turned_do_what_they_say() {
    let region = || {
        looped(4_800, |r| {
            r.eg.stages.attack = 0.1;
            r.eg.stages.release = 0.2;
            r.filters[0] = Some(Filter::default());
        })
    };
    let run = |set: fn(&mut Rig)| {
        let mut e = engine(vec![region()], noise(4_800));
        set(&mut e);
        on(&mut e, 0, 60, 1);
        off(&mut e, 9_600, 60, 1);
        render(&mut e, 24_000)
    };
    let plain = run(|_| {});
    let neutral = run(|e| {
        e.set_part(0, Part::default());
        e.set_tone(20_000.0);
        e.set_level(1.0);
    });
    assert!(neutral == plain);

    // The level over a sound of ones: the attack is linear, the release falls
    // 90 dB over its time.
    for factor in [0.5, 2.0] {
        let mut e = engine(vec![region()], flat(1.0));
        let knobs = |attack, release| Part {
            attack,
            release,
            ..Part::default()
        };
        e.set_part(0, knobs(factor, 1.0));
        on(&mut e, 0, 60, 1);
        let out = render(&mut e, 12_000).0;
        let full = std::f32::consts::FRAC_PI_4.cos();
        let part = (0.05 / (0.1 * factor)).min(1.0);
        assert!((out[2_399] / full - part).abs() < 0.02, "{factor}");
        // Release is read at the note-off too.
        e.set_part(0, knobs(factor, factor));
        off(&mut e, 0, 60, 1);
        let out = render(&mut e, 2_400).0;
        let fallen = decibel::gain_to_db(out[2_399] / full);
        assert!(
            (fallen + 90.0 * 0.05 / (0.2 * factor)).abs() < 0.5,
            "{factor}: {fallen}"
        );
    }

    // Tone is a Butterworth low pass.
    let tone = |hz| response(|e| e.set_tone(1_000.0), None, hz);
    assert!((tone(1_000.0) + 3.0).abs() < 0.2, "{}", tone(1_000.0));
    assert!((tone(8_000.0) + 37.6).abs() < 0.6, "{}", tone(8_000.0));
    assert!((response(|e| e.set_level(0.5), None, 1_000.0) + 6.02).abs() < 0.05);

    // Tune, turned under a sounding note, ramps there.
    let step = 1e-5;
    let data = mono((0..100_000).map(|i| 0.1 + i as f32 * step).collect());
    let mut e = engine(vec![looped(100_000, |_| {})], data);
    on(&mut e, 0, 60, 1);
    render(&mut e, 1_000);
    let tuned = Part {
        tune: 1_200.0,
        ..Part::default()
    };
    e.set_part(0, tuned);
    let out = render(&mut e, 2_000).0;
    let per_frame =
        |at: usize| (out[at + 1] - out[at]) / (step * std::f32::consts::FRAC_PI_4.cos());
    assert!((per_frame(64) - 1.5).abs() < 0.2, "{}", per_frame(64));
    assert!((per_frame(1_000) - 2.0).abs() < 0.05);
}

#[test]
fn all_sound_off_fades_at_once_whatever_off_shape_says() {
    // Shape 10 would hold the level nearly to the end.
    let region = looped(1_000, |r| r.off_shape = 10.0);
    let mut e = engine(vec![region], flat(0.5));
    on(&mut e, 0, 60, 1);
    let full = render(&mut e, 500).0[499];
    e.event(0, Event::AllSoundOff);
    let out = render(&mut e, 600).0;
    assert!(out[144] < 0.05 * full, "{} of {full}", out[144]);
    assert_eq!(out[599], 0.0);
}

#[test]
fn tone_starts_moves_and_opens_without_a_step() {
    for (from, to) in [(20_000.0, 19_999.0), (1_000.0, 20_000.0), (20.0, 1_000.0)] {
        let wave = (0..4_800).map(|i| (std::f32::consts::TAU * i as f32 / 480.0).sin());
        let mut e = engine(vec![looped(4_800, |_| {})], mono(wave.collect()));
        e.set_tone(from);
        on(&mut e, 0, 60, 1);
        // To a peak of the 100 Hz sine, where a step is loudest.
        let mut out = render(&mut e, 4_920).0;
        e.set_tone(to);
        out.extend(render(&mut e, 2_000).0);
        // The sine's own largest is 0.0093.
        let step = largest_step(&out[4_000..]);
        assert!(step < 0.012, "{from} to {to}: {step}");
    }
    // From silence the first frame of a note is filtered too.
    let first = |tone| {
        let mut e = engine(vec![looped(1_000, |_| {})], flat(0.5));
        e.set_tone(tone);
        on(&mut e, 0, 60, 1);
        render(&mut e, 1).0[0]
    };
    let (open, closed) = (first(20_000.0), first(1_000.0));
    assert!(closed < 0.9 * open, "{closed} of {open}");
    // Level ramps with Tone open.
    let mut e = engine(vec![looped(1_000, |_| {})], flat(0.5));
    on(&mut e, 0, 60, 1);
    let full = render(&mut e, 500).0[499];
    e.set_level(0.25);
    let out = render(&mut e, 600).0;
    assert!(out[0] > 0.9 * full, "{} of {full}", out[0]);
    assert!((out[599] - 0.25 * full).abs() < 1e-3);
}

#[test]
fn filters_lfos_and_knobs_render_the_same_however_the_blocks_are_cut() {
    let make = || {
        let regions = vec![looped(997, |r| {
            set_lfo(r, 30.0);
            r.lfos[0].wave = Wave::SampleHold;
            r.lfos[0].delay = 0.003;
            r.lfos[0].fade = 0.01;
            r.routes.iter_mut().for_each(|r| r.amount = 6.0);
            r.routes.push(Route::new(1, Target::Cutoff(0), 2_400.0));
            set_eg_and_eq(r, 1_000.0);
        })];
        let mut e = engine(regions, noise(997));
        e.set_tone(3_000.0);
        e.set_level(0.5);
        on(&mut e, 101, 60, 1);
        for (at, value) in [(1_005, 1.0), (1_100, 0.2)] {
            e.event(at, Event::Controller { number: 1, value });
        }
        off(&mut e, 2_003, 60, 1);
        e
    };
    let whole = render(&mut make(), 4_000);
    let mut rng = XorShift64Star::new(5);
    for _ in 0..20 {
        let mut split = make();
        let (mut l, mut r) = (Vec::new(), Vec::new());
        while l.len() < 4_000 {
            let n = (1 + rng.next_below(90) as usize).min(4_000 - l.len());
            let (a, b) = render(&mut split, n);
            l.extend(a);
            r.extend(b);
        }
        assert!((l, r) == whole);
    }
}

#[test]
fn a_sound_that_runs_out_above_zero_holds_its_last_frame_and_fades() {
    let region = looped(100, |r| r.sound.loop_mode = LoopMode::NoLoop);
    let mut e = engine(vec![region], mono(vec![0.5; 100]));
    on(&mut e, 0, 60, 1);
    let out = render(&mut e, 100).0;
    assert!(out[50] > 0.3);
    let after = render(&mut e, 600).0;
    // The fade of 6 ms is 288 frames.
    assert!(after[0] > 0.3 && after[72] > 0.01, "{}", after[72]);
    assert!(largest_step(&after) < 0.02);
    assert_eq!(after[400], 0.0);
    assert!(e.silent());
}

#[test]
fn a_voice_whose_sound_ran_out_before_it_was_heard_stays_silent() {
    let late: [fn(&mut Region); 2] = [
        |r| r.offset_random = 1_000_000,
        |r| r.eg.stages.delay = 0.01,
    ];
    for (i, set) in late.into_iter().enumerate() {
        let region = looped(100, |r| {
            r.sound.loop_mode = LoopMode::NoLoop;
            set(r);
        });
        let mut e = engine(vec![region], mono(vec![0.5; 100]));
        on(&mut e, 0, 60, 1);
        assert!(render(&mut e, 1_000).0.iter().all(|x| *x == 0.0), "{i}");
        assert!(e.silent(), "{i}");
    }
}

#[test]
fn a_swapped_out_instrument_releases_everything() {
    let region = looped(48_000, |r| {
        r.sound.loop_mode = LoopMode::OneShot;
        r.eg.stages.release = 0.1;
    });
    let mut e = engine(vec![region], mono(vec![0.5; 48_000]));
    on(&mut e, 0, 60, 1);
    render(&mut e, 100);
    // A note-off and all notes off leave a one-shot playing.
    off(&mut e, 0, 60, 1);
    e.event(0, Event::AllNotesOff);
    render(&mut e, 9_600);
    assert!(!e.silent());
    e.release_all();
    render(&mut e, 4_900);
    assert!(e.silent());
}

/// One looped region per part, the part's own key from 60 on.
fn parts(count: u8, sound: SoundData, set: impl Fn(&mut Region)) -> Rig {
    let regions = (0..count).map(|part| {
        looped(sound.len() as u64, |r| {
            r.part = part;
            r.keys = 60 + part..=60 + part;
            set(r);
        })
    });
    let regions = regions.collect();
    engine(regions, sound)
}

#[test]
fn a_parts_values_change_what_its_own_regions_play_and_nothing_else() {
    let play = |part: u8, values: Part, key: u8| {
        let data = mono((0..48_000).map(|i| 0.1 + i as f32 * 1e-5).collect());
        let mut e = parts(2, data, |r| {
            r.eg.stages.attack = 0.1;
            r.eg.stages.release = 0.2;
        });
        e.set_part(part, values);
        on(&mut e, 0, key, 1);
        off(&mut e, 4_800, key, 1);
        render(&mut e, 9_600)
    };
    let plain = play(1, Part::default(), 61);
    let set = |set: fn(&mut Part)| {
        let mut part = Part::default();
        set(&mut part);
        part
    };
    // Against the neutral part: left and right in the attack, left in the release.
    let cases = [
        ("gain", set(|p| p.gain = 0.5), [0.5, 0.5, 0.5]),
        ("pan right", set(|p| p.pan = 1.0), [0.0, 1.0, 0.0]),
        ("pan left", set(|p| p.pan = -0.5), [1.0, 0.5, 1.0]),
        (
            "tune",
            set(|p| (p.tune, p.glide) = (1_200.0, false)),
            [1.193, 1.193, 1.375],
        ),
        ("attack", set(|p| p.attack = 2.0), [0.5, 0.5, 0.5]),
        ("release", set(|p| p.release = 0.5), [1.0, 1.0, 0.274]),
        // An envelope of its own with no attack still waits out its delay.
        (
            "delay",
            set(|p| {
                p.envelope = Some(AdsrParams {
                    delay_secs: 0.075,
                    attack_secs: 0.0,
                    ..AdsrParams::DEFAULT
                })
            }),
            [0.0, 0.0, 1.826],
        ),
        (
            "no numbers",
            set(|p| (p.gain, p.pan, p.tune, p.attack) = (f32::NAN, f32::NAN, f32::NAN, f32::NAN)),
            [1.0, 1.0, 1.0],
        ),
    ];
    for (name, values, want) in cases {
        let got = play(1, values, 61);
        let ratios = [
            got.0[2_399] / plain.0[2_399],
            got.1[2_399] / plain.1[2_399],
            got.0[6_000] / plain.0[6_000],
        ];
        for (ratio, want) in ratios.into_iter().zip(want) {
            assert!((ratio - want).abs() < 0.01, "{name}: {ratios:?}");
        }
        assert!(
            play(1, values, 60) == play(1, Part::default(), 60),
            "{name}"
        );
    }
}

#[test]
fn a_sounding_voice_ramps_to_new_gains_and_glides_to_a_new_tune_only_where_the_part_says() {
    let step = 1e-5;
    // What a frame of the sound adds to the output, centred.
    let unit = step * std::f32::consts::FRAC_PI_4.cos();
    for (glide, ratio) in [(true, 2.0), (false, 1.0)] {
        let data = mono((0..48_000).map(|i| 0.1 + i as f32 * step).collect());
        let mut e = parts(1, data, |_| {});
        on(&mut e, 0, 60, 1);
        let before = render(&mut e, 1_000).0[999];
        let values = Part {
            gain: 0.5,
            tune: 1_200.0,
            glide,
            ..Part::default()
        };
        e.set_part(0, values);
        let out = render(&mut e, 2_000).0;
        assert!(out[0] > 0.98 * before, "{} after {before}", out[0]);
        let slope = (out[1_501] - out[1_500]) / unit;
        assert!((slope - 0.5 * ratio).abs() < 0.03, "{glide}: {slope}");
    }
}

#[test]
fn a_parts_run_and_envelope_say_what_a_note_off_and_a_loop_do() {
    let own = Part {
        envelope: Some(AdsrParams {
            attack_secs: 0.0,
            release_secs: 0.01,
            ..AdsrParams::DEFAULT
        }),
        ..Part::default()
    };
    let run = Part {
        run: true,
        ..Part::default()
    };
    let plain = Part::default();
    // Sounding after a note-off; held, after the sound's length; full at once.
    let (looping, one_shot) = (LoopMode::Continuous, LoopMode::OneShot);
    let cases = [
        (looping, plain, [false, true, false]),
        (one_shot, plain, [true, false, false]),
        (looping, own, [false, true, true]),
        (one_shot, own, [false, false, true]),
        (looping, run, [true, false, false]),
        (one_shot, run, [true, false, false]),
    ];
    for (case, (mode, values, want)) in cases.into_iter().enumerate() {
        let make = || {
            let mut e = parts(1, mono(vec![0.5; 4_800]), |r| {
                r.sound.loop_mode = mode;
                r.eg.stages.attack = 0.1;
            });
            e.set_part(0, values);
            on(&mut e, 0, 60, 1);
            e
        };
        let mut released = make();
        off(&mut released, 1_000, 60, 1);
        render(&mut released, 3_000);
        let mut held = make();
        let early = render(&mut held, 100).0[99];
        render(&mut held, 20_000);
        let got = [!released.silent(), !held.silent(), early > 0.3];
        assert_eq!(got, want, "case {case}");
    }
    // Release regions start under Run too.
    let attack = looped(4_800, |_| {});
    let release = looped(4_800, |r| r.trigger = Trigger::Release);
    let mut e = engine(vec![attack, release], flat(0.5));
    e.set_part(0, run);
    on(&mut e, 0, 60, 1);
    off(&mut e, 100, 60, 1);
    render(&mut e, 200);
    assert_eq!(live(&e).len(), 2);
    // The note-off goes by what the part says then: a hit born in Run stops, one born with an
    // envelope rings to the end of its sound.
    for (born, then, rings) in [(run, own, false), (own, run, true)] {
        let mut e = parts(1, mono(vec![0.5; 4_800]), |r| {
            r.sound.loop_mode = LoopMode::Continuous;
        });
        e.set_part(0, born);
        on(&mut e, 0, 60, 1);
        render(&mut e, 100);
        e.set_part(0, then);
        off(&mut e, 900, 60, 1);
        render(&mut e, 1_000);
        // What the part says later, and a controller, leave a hit let go in Run alone.
        e.set_part(0, own);
        let (number, value) = (1, 1.0);
        e.event(0, Event::Controller { number, value });
        render(&mut e, 3_000);
        assert_eq!(!e.silent(), rings, "born in Run: {}", born.run);
        render(&mut e, 20_000);
        assert!(e.silent(), "no loop goes on for ever");
    }
}

#[test]
fn a_poly_pressure_condition_reads_the_hits_own_key() {
    // A cymbal's choke copy on each of two pads.
    let mut e = parts(2, flat(0.5), |r| {
        r.conditions = vec![(POLY_PRESSURE, 0.5..=1.0)];
    });
    let (key, value) = (Some(60), 1.0);
    e.event(0, Event::PolyPressure { key, value });
    on(&mut e, 0, 61, 1);
    on(&mut e, 0, 60, 2);
    render(&mut e, 100);
    assert_eq!(live(&e).iter().map(|v| v.key).collect::<Vec<_>>(), [60]);
    // Forgotten with the controllers.
    e.event(0, Event::AllSoundOff);
    e.event(0, Event::ResetControllers);
    on(&mut e, 0, 60, 3);
    render(&mut e, 600);
    assert!(e.voices.is_empty());
    // A note's pressure is no swell where a region reads the poly pressure.
    for (conditions, swells) in [
        (vec![(POLY_PRESSURE, 0.0..=1.0)], false),
        (Vec::new(), true),
    ] {
        let mut e = parts(1, flat(0.5), |r| r.conditions = conditions.clone());
        on(&mut e, 0, 60, 1);
        let before = render(&mut e, 100).0[99];
        e.express(0, Some(60), -1, Kind::Pressure, 1.0);
        let after = render(&mut e, 1_000).0[999];
        assert_eq!(after > 1.5 * before, swells, "{after} after {before}");
    }
}

#[test]
fn a_hit_in_a_choke_group_fades_its_other_parts_and_cut_part_one_part() {
    let mut e = parts(4, flat(0.5), |_| {});
    for (part, choke) in [(0, 1), (1, 1), (2, 0), (3, 2)] {
        let values = Part {
            choke,
            ..Part::default()
        };
        e.set_part(part, values);
    }
    for key in [60, 62, 63, 61] {
        e.choke(key - 60);
        on(&mut e, 0, key, i64::from(key));
        render(&mut e, 100);
    }
    // Part 1's second hit leaves its first.
    e.choke(1);
    on(&mut e, 0, 61, 1);
    render(&mut e, 100);
    let sounding = |e: &Engine| live(e).iter().map(|v| v.key).collect::<Vec<_>>();
    assert_eq!(sounding(&e).len(), 4, "{:?}", sounding(&e));
    assert!(!sounding(&e).contains(&60));
    // Still on its way out, then gone.
    assert_eq!(e.voices.len(), 5);
    render(&mut e, 200);
    assert_eq!(e.voices.len(), 4);
    assert!(e.cut_part(1));
    render(&mut e, 400);
    assert_eq!(e.voices.len(), 2);
    assert!(!e.cut_part(1));
}

#[test]
fn a_hit_limit_fades_the_oldest_note_on_of_its_part_alone() {
    let limited = Part {
        hit_limit: 2,
        ..Part::default()
    };
    // Two layers of part 0 and one region of part 1; three hits of part 0 after one of part 1.
    type Case = (&'static str, fn(&mut Region), usize);
    let cases: [Case; 4] = [
        ("two hits of two layers", |_| {}, 5),
        (
            "a slow off_mode",
            |r| {
                r.off_mode = OffMode::Normal;
                r.eg.stages.release = 5.0;
            },
            5,
        ),
        ("a polyphony of its own", |r| r.polyphony = 32, 7),
        // A fourth note-on that starts nothing fades nothing.
        ("no sound for the velocity", |r| r.velocity = 0.9..=1.0, 5),
    ];
    for (name, set, want) in cases {
        let layer = looped(1_000, |r| {
            r.keys = 60..=60;
            set(r);
        });
        let other = looped(1_000, |r| {
            r.part = 1;
            r.keys = 62..=62;
        });
        let mut e = engine(vec![layer.clone(), layer, other], flat(0.1));
        e.set_part(0, limited);
        e.set_part(1, limited);
        on(&mut e, 0, 62, 1);
        for id in 0..3 {
            on(&mut e, 0, 60, id);
            render(&mut e, 100);
        }
        if name == "no sound for the velocity" {
            let (key, velocity, id) = (60, 0.5, 9);
            e.event(0, Event::NoteOn { key, velocity, id });
        }
        render(&mut e, 400);
        assert_eq!(e.voices.len(), want, "{name}");
    }
    // A release voice is no hit.
    let attack = looped(48_000, |_| {});
    let release = looped(48_000, |r| r.trigger = Trigger::Release);
    let mut e = engine(vec![attack, release], flat(0.1));
    e.set_part(0, limited);
    on(&mut e, 0, 60, 1);
    off(&mut e, 100, 60, 1);
    render(&mut e, 500);
    on(&mut e, 0, 62, 2);
    on(&mut e, 0, 64, 3);
    render(&mut e, 400);
    assert_eq!(e.voices.len(), 3);
}

#[test]
fn parts_moved_under_sounding_notes_render_the_same_however_the_blocks_are_cut() {
    const FRAMES: usize = 4_000;
    let moved = |gain, pan, tune| Part {
        gain,
        pan,
        tune,
        choke: 1,
        hit_limit: 2,
        ..Part::default()
    };
    let moves = [
        (500, 0, Some(moved(0.3, 0.6, 700.0))),
        (1_234, 1, Some(moved(1.5, -1.0, -300.0))),
        (2_000, 0, None),
    ];
    let cut = |mut block: Box<dyn FnMut() -> usize>| {
        let mut e = parts(2, noise(997), |_| {});
        for (at, key) in [(10, 60), (700, 61), (1_500, 60), (1_600, 60), (3_000, 61)] {
            on(&mut e, at, key, at as i64);
        }
        let (mut l, mut r) = (Vec::new(), Vec::new());
        while l.len() < FRAMES {
            for (at, part, values) in moves {
                if at == l.len() {
                    match values {
                        Some(values) => e.set_part(part, values),
                        None => assert!(e.cut_part(part)),
                    }
                }
            }
            let next = moves.iter().map(|m| m.0).find(|&at| at > l.len());
            let n = block().min(next.unwrap_or(FRAMES) - l.len());
            let (a, b) = render(&mut e, n);
            l.extend(a);
            r.extend(b);
        }
        (l, r)
    };
    let whole = cut(Box::new(|| FRAMES));
    for seed in 1..20 {
        let mut rng = XorShift64Star::new(seed);
        assert!(cut(Box::new(move || 1 + rng.next_below(90) as usize)) == whole);
    }
}
