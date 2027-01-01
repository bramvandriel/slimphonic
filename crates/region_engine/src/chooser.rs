use xorshift::XorShift64Star;

use crate::bank::Bank;
use crate::region::{Region, Trigger, CONTROLLERS, PEDAL_DOWN, POLY_PRESSURE, SOSTENUTO};
use crate::routes::Live;

/// The releases that can wait for a pedal at once, and the starts the engine
/// takes from one event; more are counted as dropped. It bounds what one event
/// can cost: a file may hold thousands of regions on one key.
pub const MAX_OWED_RELEASES: usize = 1_024;

/// A region that starts. What it silences (`off_by` its group,
/// `note_polyphony`, the polyphonies) is read from its region, and holds for
/// the voices there are by then, the earlier starts of the same call included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Start {
    pub region: u32,
    /// `None` when a controller started it.
    pub key: Option<u8>,
    /// The note's velocity, or the controller's value.
    pub velocity: f32,
    /// The event's draw in 0 to 1, one for all the regions it starts.
    pub random: f32,
    /// Seconds since the key's note-on, for release regions.
    pub held: f64,
    /// The same for every start of one call.
    pub event: u64,
    /// Whether it silences the voices that are `off_by` its group. A release
    /// that waited for the pedal does not.
    pub chokes: bool,
}

/// The caller's buffer. It never grows.
pub struct Starts {
    list: Vec<Start>,
    dropped: usize,
}

impl Starts {
    pub fn with_capacity(capacity: usize) -> Self {
        Starts {
            list: Vec::with_capacity(capacity),
            dropped: 0,
        }
    }

    /// What the last call asked for.
    pub fn list(&self) -> &[Start] {
        &self.list
    }

    /// How many starts or owed releases of the last call found no room.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    fn clear(&mut self) {
        self.list.clear();
        self.dropped = 0;
    }

    fn push(&mut self, start: Start) {
        if self.list.len() < self.list.capacity() {
            self.list.push(start);
        } else {
            self.dropped += 1;
        }
    }
}

/// A release region that waits for a pedal.
#[derive(Clone, Copy)]
struct Owed {
    region: u32,
    key: u8,
    velocity: f32,
    random: f32,
}

/// The playing state of one instrument, sized at load. Velocities and
/// controller values are 0 to 1, `now` is in seconds. Every call that takes
/// [`Starts`] clears it first.
pub struct Chooser {
    bank: Bank,
    controllers: [f32; CONTROLLERS],
    /// When each last changed, for the voices' routes.
    moved: [u64; CONTROLLERS],
    stamp: u64,
    /// Each key's own poly pressure, for the conditions of its hits.
    poly: [f32; 128],
    /// Note-ons not yet released, per key, key switches included.
    held: [u32; 128],
    /// The keys that were down when the sostenuto pedal went down.
    caught: [bool; 128],
    velocity: [f32; 128],
    note_on_at: [f64; 128],
    last_note: Option<u8>,
    velocity_before: f32,
    previous_key: Option<u8>,
    switch: Option<u8>,
    program: u8,
    /// Round robin: the notes or triggers each region has seen.
    counters: Vec<u32>,
    owed: Vec<Owed>,
    /// What `random` starts from, and starts from again at a reset.
    seed: u64,
    random: XorShift64Star,
    event: u64,
}

impl Chooser {
    pub fn new(bank: Bank, seed: u64) -> Self {
        Chooser {
            counters: vec![0; bank.regions.len()],
            owed: Vec::with_capacity(MAX_OWED_RELEASES),
            controllers: bank.initial,
            moved: [0; CONTROLLERS],
            poly: [0.0; 128],
            stamp: 0,
            switch: bank.default_switch,
            bank,
            held: [0; 128],
            caught: [false; 128],
            velocity: [0.0; 128],
            note_on_at: [0.0; 128],
            last_note: None,
            velocity_before: 0.0,
            previous_key: None,
            program: 0,
            seed,
            random: XorShift64Star::new(seed),
            event: 0,
        }
    }

    pub fn bank(&self) -> &Bank {
        &self.bank
    }

    pub(crate) fn live(&self) -> Live<'_> {
        Live {
            values: &self.controllers,
            moved: &self.moved,
            stamp: self.stamp,
        }
    }

    /// Whether any key is down.
    pub(crate) fn any_held(&self) -> bool {
        self.held.iter().any(|&n| n > 0)
    }

    fn set(&mut self, n: usize, value: f32) -> f32 {
        let old = std::mem::replace(&mut self.controllers[n], value);
        if old != value {
            self.stamp += 1;
            self.moved[n] = self.stamp;
        }
        old
    }

    /// The `sw_last` key in force.
    pub fn switch(&self) -> Option<u8> {
        self.switch
    }

    /// Back to as loaded: no key, pedal or round-robin history, and the random
    /// series from its start, so every Play and export sounds the same.
    pub fn reset(&mut self) {
        self.random = XorShift64Star::new(self.seed);
        self.all_notes_off();
        self.reset_controllers();
        self.switch = self.bank.default_switch;
        self.last_note = None;
        self.velocity_before = 0.0;
        self.previous_key = None;
        self.program = 0;
        self.counters.fill(0);
    }

    pub fn note_on(&mut self, key: u8, velocity: f32, now: f64, out: &mut Starts) {
        out.clear();
        let k = key as usize;
        if k >= 128 {
            return;
        }
        self.held[k] = self.held[k].saturating_add(1);
        if self.bank.switch_keys[k] {
            self.switch = Some(key);
            self.previous_key = Some(key);
            return;
        }
        if let Some(last) = self.last_note.replace(key) {
            self.velocity_before = self.velocity[last as usize];
        }
        self.velocity[k] = velocity;
        self.note_on_at[k] = now;
        let sounding = self.held.iter().zip(&self.bank.switch_keys);
        let first = sounding
            .filter(|(_, is_switch)| !**is_switch)
            .map(|(n, _)| u64::from(*n))
            .sum::<u64>()
            == 1;
        let random = self.draw();
        // Release regions take their place in the round robin now too.
        for &i in self.bank.attack[k].iter().chain(&self.bank.release[k]) {
            self.counters[i as usize] = self.counters[i as usize].wrapping_add(1);
        }
        for &i in &self.bank.attack[k] {
            let region = &self.bank.regions[i as usize];
            // `sw_vel=previous` tests the range with the earlier velocity too.
            let tested = if region.previous_velocity {
                self.velocity_before
            } else {
                velocity
            };
            let trigger = match region.trigger {
                Trigger::First => first,
                Trigger::Legato => !first,
                _ => true,
            };
            if trigger && self.note_fits(i, k, tested, random) {
                out.push(self.start(i, Some(key), velocity, random, 0.0));
            }
        }
        self.previous_key = Some(key);
    }

    pub fn note_off(&mut self, key: u8, now: f64, out: &mut Starts) {
        out.clear();
        let k = key as usize;
        if self.held.get(k).is_none_or(|n| *n == 0) {
            return;
        }
        self.held[k] = 0;
        if !self.bank.switch_keys[k] {
            self.released(key, self.velocity[k], now, out);
        }
    }

    /// The release regions of a note that ended: by its note-off, or because
    /// another note silenced it.
    pub fn released(&mut self, key: u8, velocity: f32, now: f64, out: &mut Starts) {
        out.clear();
        let k = key as usize;
        if k >= 128 {
            return;
        }
        let random = self.draw();
        for &i in &self.bank.release[k] {
            if !self.note_fits(i, k, velocity, random) {
                continue;
            }
            // `release_key` plays at the key's release, pedal or not.
            let trigger = self.bank.regions[i as usize].trigger;
            if trigger != Trigger::Release || !self.pedal_holds(i, k) {
                let held = now - self.note_on_at[k];
                out.push(self.start(i, Some(key), velocity, random, held));
            } else if self.owed.len() < MAX_OWED_RELEASES {
                self.owed.push(Owed {
                    region: i,
                    key,
                    velocity,
                    random,
                });
            } else {
                out.dropped += 1;
            }
        }
    }

    /// Forgets every held key and waiting release, as CC 120 and 123 ask. The
    /// voices are the caller's to end.
    pub fn all_notes_off(&mut self) {
        self.held = [0; 128];
        self.caught = [false; 128];
        self.owed.clear();
    }

    /// As CC 121 asks. A release a pedal held waits for that pedal's next
    /// message, as in sfizz.
    pub fn reset_controllers(&mut self) {
        self.poly = [0.0; 128];
        for n in 0..CONTROLLERS {
            self.set(n, self.bank.initial[n]);
        }
    }

    pub fn program(&mut self, program: u8) {
        self.program = program;
    }

    /// Any controller, stored as it is: 120 to 127 (some files use them as
    /// knobs), [`BEND`](crate::BEND) and [`PRESSURE`](crate::PRESSURE) too. `key` is the
    /// one whose [`POLY_PRESSURE`] it is: it starts that key's regions only.
    pub fn controller(
        &mut self,
        number: u16,
        value: f32,
        key: Option<u8>,
        now: f64,
        out: &mut Starts,
    ) {
        out.clear();
        let n = number as usize;
        if n >= CONTROLLERS {
            return;
        }
        let mut old = self.set(n, value);
        if let Some(key) = key {
            old = std::mem::replace(&mut self.poly[usize::from(key & 127)], value);
        } else if number == POLY_PRESSURE {
            self.poly = [value; 128];
        }
        self.event += 1;
        if number == SOSTENUTO && old < PEDAL_DOWN && value >= PEDAL_DOWN {
            self.caught = self.held.map(|n| n > 0);
        }
        self.start_owed(number, now, out);
        if self.bank.started[n].is_empty() {
            return;
        }
        let random = self.random.next_f32();
        for &i in &self.bank.started[n] {
            let region = &self.bank.regions[i as usize];
            let entered = region
                .on_controllers
                .iter()
                .any(|(c, range)| *c == number && range.contains(&value));
            let elsewhere = key.is_some_and(|k| !region.keys.contains(&k));
            if !entered || elsewhere || !region.random.contains(&random) {
                continue;
            }
            self.counters[i as usize] = self.counters[i as usize].wrapping_add(1);
            // Every change inside the range starts it again, a repeat does not.
            if value != old && self.switched(i, None) {
                out.push(self.start(i, None, value, random, 0.0));
            }
        }
    }

    /// The releases that waited for this pedal and that no other one holds.
    fn start_owed(&mut self, number: u16, now: f64, out: &mut Starts) {
        let mut kept = 0;
        for n in 0..self.owed.len() {
            let owed = self.owed[n];
            let k = owed.key as usize;
            let region = &self.bank.regions[owed.region as usize];
            let pedal = number == region.sustain_controller || number == SOSTENUTO;
            if !pedal || self.pedal_holds(owed.region, k) {
                self.owed[kept] = owed;
                kept += 1;
                continue;
            }
            let held = now - self.note_on_at[k];
            let key = Some(owed.key);
            out.push(Start {
                chokes: false,
                ..self.start(owed.region, key, owed.velocity, owed.random, held)
            });
        }
        self.owed.truncate(kept);
    }

    /// Whether a pedal keeps what region `i` does at the release of `key`:
    /// its release sample, and its voices' own release.
    pub(crate) fn pedal_holds(&self, i: u32, key: usize) -> bool {
        let region = &self.bank.regions[i as usize];
        let down = |n: u16, lo: f32| self.controllers[n as usize] >= lo;
        let sostenuto = region.sostenuto && self.caught[key] && down(SOSTENUTO, PEDAL_DOWN);
        let sustain = region.sustain && down(region.sustain_controller, region.sustain_lo);
        sostenuto || sustain
    }

    fn note_fits(&self, i: u32, key: usize, velocity: f32, random: f32) -> bool {
        let region = &self.bank.regions[i as usize];
        region.velocity.contains(&velocity)
            && region.random.contains(&random)
            && self.switched(i, Some(key))
    }

    /// The conditions every start shares, round robin included; `key`: the hit's, whose own
    /// poly pressure counts.
    fn switched(&self, i: u32, key: Option<usize>) -> bool {
        let region: &Region = &self.bank.regions[i as usize];
        let switches = &region.switches;
        let turn = self.counters[i as usize].wrapping_sub(1) % region.sequence_length.max(1);
        let last = switches.last.as_ref();
        last.is_none_or(|last| self.switch.is_some_and(|key| last.contains(&key)))
            && switches
                .down
                .is_none_or(|k| self.held.get(k as usize).is_some_and(|n| *n > 0))
            && switches
                .previous
                .is_none_or(|key| self.previous_key == Some(key))
            && turn == region.sequence_position.wrapping_sub(1)
            && region.program.contains(&self.program)
            && region.conditions.iter().all(|(c, range)| {
                let own = key.filter(|_| *c == POLY_PRESSURE).map(|k| &self.poly[k]);
                range.contains(own.unwrap_or(&self.controllers[*c as usize]))
            })
    }

    /// The next event and its random number.
    fn draw(&mut self) -> f32 {
        self.event += 1;
        self.random.next_f32()
    }

    /// A start of this event, with the velocity its region plays at.
    fn start(&self, region: u32, key: Option<u8>, velocity: f32, random: f32, held: f64) -> Start {
        let previous = self.bank.regions[region as usize].previous_velocity;
        Start {
            region,
            key,
            velocity: if previous {
                self.velocity_before
            } else {
                velocity
            },
            random,
            held,
            event: self.event,
            chokes: true,
        }
    }
}
