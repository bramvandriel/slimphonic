use std::ops::RangeInclusive;

use super::*;

/// `key=-1`.
const NO_KEYS: RangeInclusive<u8> = RangeInclusive::new(1, 0);

fn region(set: impl FnOnce(&mut Region)) -> Region {
    let mut region = Region::default();
    set(&mut region);
    region
}

fn triggered(trigger: Trigger) -> Region {
    region(|r| r.trigger = trigger)
}

struct Rig {
    chooser: Chooser,
    out: Starts,
}

impl Rig {
    fn new(regions: Vec<Region>) -> Rig {
        Rig::seeded(regions, 7)
    }

    fn seeded(regions: Vec<Region>, seed: u64) -> Rig {
        Rig {
            chooser: Chooser::new(Bank::new(regions, &[]).unwrap(), seed),
            out: Starts::with_capacity(1024),
        }
    }

    fn starts(&self) -> Vec<Start> {
        self.out.list().to_vec()
    }

    fn started(&self) -> Vec<u32> {
        self.starts().iter().map(|s| s.region).collect()
    }

    fn on(&mut self, key: u8, velocity: u8) -> Vec<u32> {
        self.chooser.note_on(key, v(velocity), 0.0, &mut self.out);
        self.started()
    }

    fn off(&mut self, key: u8) -> Vec<u32> {
        self.chooser.note_off(key, 2.0, &mut self.out);
        self.started()
    }

    fn cc(&mut self, number: u16, value: u8) -> Vec<u32> {
        self.chooser
            .controller(number, v(value), None, 3.0, &mut self.out);
        self.started()
    }
}

fn v(value: u8) -> f32 {
    f32::from(value) / 127.0
}

#[test]
fn every_range_condition_includes_its_edges() {
    let mut rig = Rig::new(vec![
        region(|r| r.keys = 60..=62),
        region(|r| r.velocity = v(10)..=v(20)),
        region(|r| r.conditions = vec![(1, v(10)..=v(20))]),
    ]);
    for (key, velocity, cc1, want) in [
        (59, 9, 9, vec![]),
        (60, 10, 10, vec![0, 1, 2]),
        (62, 20, 20, vec![0, 1, 2]),
        (63, 21, 21, vec![]),
    ] {
        rig.cc(1, cc1);
        assert_eq!(rig.on(key, velocity), want, "{key} {velocity} {cc1}");
        rig.off(key);
    }

    let mut rig = Rig::new(vec![
        region(|r| r.conditions = vec![(BEND, 0.5..=1.0)]),
        region(|r| r.conditions = vec![(PRESSURE, 0.5..=1.0)]),
        region(|r| r.program = 3..=4),
    ]);
    assert_eq!(rig.on(60, 100), [] as [u32; 0]);
    rig.cc(BEND, 127);
    rig.cc(PRESSURE, 64);
    rig.chooser.program(3);
    assert_eq!(rig.on(60, 100), [0, 1, 2]);
}

#[test]
fn key_switches_pick_the_regions_and_the_last_kind_are_silent() {
    let mut rig = Rig::new(vec![
        region(|r| {
            r.switches.last = Some(24..=24);
            r.switches.default = Some(24);
        }),
        region(|r| r.switches.last = Some(25..=26)),
        region(|r| r.switches.down = Some(30)),
        region(|r| r.trigger = Trigger::Release),
        region(|r| r.switches.previous = Some(62)),
    ]);
    assert_eq!(rig.on(60, 100), [0], "the default");
    assert_eq!(rig.on(26, 100), [] as [u32; 0], "a switch is silent");
    assert_eq!(rig.chooser.switch(), Some(26));
    assert_eq!(rig.off(26), [] as [u32; 0], "at its release too");
    assert_eq!(rig.on(62, 100), [1], "it stays after its release");
    assert_eq!(rig.on(30, 100), [1, 2, 4], "a sw_down key plays");
    assert_eq!(rig.on(60, 100), [1, 2]);
    rig.off(30);
    assert_eq!(rig.on(60, 100), [1]);
}

#[test]
fn round_robin_counts_every_note_in_the_regions_own_range() {
    let turn = |position, keys| {
        region(move |r: &mut Region| {
            r.keys = keys;
            r.sequence_length = 2;
            r.sequence_position = position;
            r.velocity = 0.5..=1.0;
        })
    };
    let mut rig = Rig::new(vec![turn(1, 60..=61), turn(2, 60..=61), turn(2, 61..=61)]);
    // A note too soft to sound still counts; key 60 does not count for region 2.
    for (key, velocity, want) in [
        (60, 100, vec![0]),
        (61, 100, vec![1]),
        (61, 10, vec![]),
        (61, 100, vec![1]),
        (61, 100, vec![0, 2]),
    ] {
        assert_eq!(rig.on(key, velocity), want, "{key} {velocity}");
    }
}

#[test]
fn one_random_draw_serves_all_regions_of_a_note_and_follows_the_seed() {
    let part = |range: std::ops::Range<f32>| region(move |r: &mut Region| r.random = range);
    let series = |seed| {
        let regions = vec![part(0.0..0.5), part(0.5..1.0), part(0.0..0.5)];
        let mut rig = Rig::seeded(regions, seed);
        let draw = |_| {
            let started = rig.on(60, 100);
            assert!(started == [0, 2] || started == [1], "{started:?}");
            let starts = rig.starts();
            assert!(starts.iter().all(|s| s.random == starts[0].random));
            assert!(starts.iter().all(|s| s.event == starts[0].event));
            (starts[0].random, starts[0].event)
        };
        let all: Vec<_> = (0..16).map(draw).collect();
        assert!(
            all.windows(2).all(|w| w[0].1 < w[1].1),
            "an event of its own"
        );
        all
    };
    assert_eq!(series(7), series(7));
    assert_ne!(series(8), series(7));
}

#[test]
fn first_legato_and_releases_follow_the_held_keys_and_the_pedal() {
    let mut rig = Rig::new(vec![
        triggered(Trigger::First),
        triggered(Trigger::Legato),
        triggered(Trigger::Release),
        triggered(Trigger::ReleaseKey),
    ]);
    assert_eq!(rig.on(60, 100), [0]);
    assert_eq!(rig.on(62, 50), [1]);
    assert_eq!(rig.off(60), [2, 3]);
    let start = rig.starts()[0];
    assert_eq!((start.velocity, start.held), (v(100), 2.0));
    assert!(start.chokes);
    assert_eq!(rig.off(60), [] as [u32; 0], "not held any more");
    rig.cc(64, 127);
    assert_eq!(rig.off(62), [3], "release_key does not wait");
    assert_eq!(rig.cc(64, 127), [] as [u32; 0]);
    assert_eq!(rig.cc(64, 0), [2]);
    let start = rig.starts()[0];
    assert_eq!(
        (start.key, start.velocity, start.held),
        (Some(62), v(50), 3.0)
    );
    assert!(!start.chokes, "it waited for the pedal");
    assert_eq!(rig.cc(64, 0), [] as [u32; 0], "owed once");
    assert_eq!(rig.on(64, 100), [0]);
}

#[test]
fn a_region_says_which_pedal_holds_its_release_and_from_where() {
    let mut rig = Rig::new(vec![
        region(|r| {
            r.trigger = Trigger::Release;
            r.sustain = false;
        }),
        region(|r| {
            r.trigger = Trigger::Release;
            r.sustain_controller = 4;
            r.sustain_lo = v(64);
        }),
    ]);
    for (pedal, at_release, at_lift) in [(63, vec![0, 1], vec![]), (64, vec![0], vec![1])] {
        rig.cc(4, pedal);
        // The usual pedal: switched off for one region, not the other's.
        rig.cc(64, 127);
        rig.on(60, 100);
        assert_eq!(rig.off(60), at_release, "{pedal}");
        assert_eq!(rig.cc(64, 0), [] as [u32; 0], "not its pedal");
        assert_eq!(rig.cc(4, 0), at_lift, "{pedal}");
    }
}

#[test]
fn a_choked_note_releases_while_its_key_stays_down() {
    let mut rig = Rig::new(vec![triggered(Trigger::Release)]);
    rig.on(60, 100);
    rig.chooser.released(60, v(100), 1.5, &mut rig.out);
    let start = rig.starts()[0];
    assert_eq!((start.key, start.velocity), (Some(60), v(100)));
    assert_eq!((start.held, start.chokes), (1.5, true));
    assert_eq!(rig.off(60), [0], "the key was still held");
    rig.cc(64, 127);
    rig.on(60, 100);
    rig.chooser.released(60, v(100), 1.5, &mut rig.out);
    assert_eq!(rig.started(), [] as [u32; 0], "the pedal holds it too");
    assert_eq!(rig.cc(64, 0), [0]);
}

#[test]
fn the_sostenuto_pedal_holds_the_releases_of_the_keys_it_caught() {
    let mut rig = Rig::new(vec![triggered(Trigger::Release)]);
    rig.on(60, 100);
    rig.on(61, 100);
    rig.cc(66, 127);
    rig.on(62, 100);
    assert_eq!(rig.off(60), [] as [u32; 0]);
    assert_eq!(rig.off(62), [0], "struck after the pedal");
    rig.cc(66, 0);
    let keys: Vec<_> = rig.starts().iter().map(|s| s.key).collect();
    assert_eq!(keys, [Some(60)]);
    rig.off(61);

    rig.on(60, 100);
    rig.cc(66, 127);
    rig.off(60);
    rig.cc(64, 127);
    assert_eq!(
        rig.cc(66, 0),
        [] as [u32; 0],
        "the sustain pedal takes over"
    );
    assert_eq!(rig.cc(64, 0), [0]);
}

#[test]
fn a_controller_starts_its_region_on_each_change_inside_the_range() {
    let mut rig = Rig::new(vec![region(|r| {
        r.keys = NO_KEYS;
        r.on_controllers = vec![(4, v(64)..=v(127))];
    })]);
    for (value, want) in [(10, 0), (64, 1), (64, 0), (100, 1), (10, 0), (127, 1)] {
        assert_eq!(rig.cc(4, value).len(), want, "{value}");
    }
    assert_eq!(rig.on(60, 100), [] as [u32; 0], "no key starts it");
    rig.cc(4, 70);
    let start = rig.starts()[0];
    assert_eq!((start.key, start.velocity), (None, v(70)));
    assert!(start.chokes);
}

#[test]
fn previous_velocity_plays_the_note_before() {
    let mut rig = Rig::new(vec![region(|r| {
        r.previous_velocity = true;
        r.velocity = v(80)..=1.0;
    })]);
    assert_eq!(rig.on(60, 100), [] as [u32; 0], "nothing before");
    assert_eq!(rig.on(62, 20), [0]);
    assert_eq!(rig.starts()[0].velocity, v(100));
}

#[test]
fn the_channel_mode_numbers_are_ordinary_controllers_and_the_two_messages_are_calls() {
    let mut rig = Rig::new(vec![
        region(|r| r.conditions = vec![(121, 0.0..=0.0)]),
        triggered(Trigger::Release),
    ]);
    assert_eq!(rig.on(60, 100), [0]);
    rig.cc(121, 127);
    rig.cc(120, 127);
    assert_eq!(rig.on(60, 100), [] as [u32; 0], "121 is stored");
    rig.chooser.reset_controllers();
    assert_eq!(rig.on(60, 100), [0]);
    rig.chooser.all_notes_off();
    assert_eq!(rig.off(60), [] as [u32; 0]);
}

#[test]
fn a_pedal_lift_says_how_many_releases_did_not_fit() {
    let release = |_| triggered(Trigger::Release);
    for (room, dropped) in [(1024, 0), (100, 340)] {
        let mut rig = Rig::new((0..5).map(release).collect());
        rig.out = Starts::with_capacity(room);
        rig.cc(64, 127);
        for key in 21..109 {
            rig.on(key, 100);
        }
        for key in 21..109 {
            rig.off(key);
        }
        assert_eq!(rig.cc(64, 0).len(), 440 - dropped, "{room}");
        assert_eq!(rig.out.dropped(), dropped, "{room}");
    }
    // More than can be owed: the note-off that finds no room says so.
    let mut rig = Rig::new((0..1024).map(release).collect());
    rig.cc(64, 127);
    let mut dropped = 0;
    for key in 0..5 {
        rig.on(key, 100);
        rig.off(key);
        dropped += rig.out.dropped();
    }
    assert_eq!(dropped, 5 * 1024 - MAX_OWED_RELEASES);
}

#[test]
fn a_bank_refuses_what_is_past_its_caps() {
    let silent = region(|r| r.keys = NO_KEYS);
    let by_controller = region(|r| {
        r.keys = NO_KEYS;
        r.on_controllers = vec![(4, 0.0..=1.0)];
    });
    for (regions, error) in [
        (
            vec![silent; MAX_REGIONS + 1],
            BankError::TooManyRegions(MAX_REGIONS + 1),
        ),
        (
            vec![region(|r| r.keys = 7..=7); MAX_REGIONS_PER_KEY + 1],
            BankError::TooManyOnOneKey {
                key: 7,
                regions: MAX_REGIONS_PER_KEY + 1,
            },
        ),
        (
            vec![by_controller; MAX_REGIONS_PER_KEY + 1],
            BankError::TooManyOnOneController {
                controller: 4,
                regions: MAX_REGIONS_PER_KEY + 1,
            },
        ),
        (
            vec![region(|r| r.sustain_controller = 512)],
            BankError::NoSuchController(512),
        ),
    ] {
        assert_eq!(Bank::new(regions, &[]).err(), Some(error));
    }
    let bank = Bank::new(vec![region(|r| r.keys = 100..=200)], &[(1, 0.5)]).unwrap();
    assert_eq!(bank.regions()[0].keys, 100..=127);
}

#[test]
fn a_storm_of_events_neither_allocates_nor_leaves_a_note_held() {
    let mut regions = vec![
        triggered(Trigger::Attack),
        triggered(Trigger::First),
        triggered(Trigger::Release),
        region(|r| r.switches.last = Some(10..=12)),
        region(|r| r.on_controllers = vec![(64, 0.0..=1.0), (BEND, -1.0..=1.0)]),
    ];
    regions[2].keys = 0..=40;
    let mut rig = Rig::new(regions);
    let mut random = xorshift::XorShift64Star::new(3);
    let count = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = count();
    let Rig { chooser, out } = &mut rig;
    for step in 0..20_000 {
        let now = f64::from(step);
        let key = random.next_below(140) as u8;
        let value = random.next_f32();
        let number = [1, 64, 66, 120, BEND, 600][random.next_below(6) as usize];
        match random.next_below(10) {
            0..=2 => chooser.note_on(key, value, now, out),
            3 | 4 => chooser.note_off(key, now, out),
            5 => chooser.controller(number, value, None, now, out),
            6 => chooser.released(key, value, now, out),
            7 => chooser.program(key % 128),
            8 => chooser.reset_controllers(),
            _ => chooser.all_notes_off(),
        }
    }
    for key in 0..128 {
        chooser.note_off(key, 0.0, out);
    }
    chooser.note_on(50, 1.0, 0.0, out);
    // Nothing held: this is a first note again.
    assert!(out.list().iter().any(|s| s.region == 1));
    chooser.reset();
    assert_eq!(count(), before);
}
