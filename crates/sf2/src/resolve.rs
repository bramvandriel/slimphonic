//! One preset as zones: every pair of a preset zone and an instrument zone,
//! their generators and modulators combined as sections 8 and 9 of the
//! specification say.

use crate::Sf2;
use std::collections::hash_map::{Entry, HashMap};

/// The most zones one preset may expand to.
pub const MAX_ZONES: usize = 64_000;
/// The most records and zone pairs one preset may make us visit: a crafted
/// file can point thousands of zones at the same long lists.
const MAX_WORK: usize = 4_000_000;

/// The generators a player reads, as indices of [`Zone::values`], in SF2
/// units (timecents, centibels, cents, 0.1 %).
pub mod generator {
    pub const MOD_LFO_TO_PITCH: usize = 5;
    pub const VIB_LFO_TO_PITCH: usize = 6;
    pub const MOD_ENV_TO_PITCH: usize = 7;
    pub const FILTER_CUTOFF: usize = 8;
    pub const FILTER_Q: usize = 9;
    pub const MOD_LFO_TO_CUTOFF: usize = 10;
    pub const MOD_ENV_TO_CUTOFF: usize = 11;
    pub const MOD_LFO_TO_VOLUME: usize = 13;
    pub const CHORUS_SEND: usize = 15;
    pub const REVERB_SEND: usize = 16;
    pub const PAN: usize = 17;
    pub const MOD_LFO_DELAY: usize = 21;
    pub const MOD_LFO_RATE: usize = 22;
    pub const VIB_LFO_DELAY: usize = 23;
    pub const VIB_LFO_RATE: usize = 24;
    /// Delay, attack, hold, decay, sustain, release, key to hold, key to decay.
    pub const MOD_ENV: usize = 25;
    /// The same eight.
    pub const VOLUME_ENV: usize = 33;
    pub const KEY: usize = 46;
    pub const VELOCITY: usize = 47;
    pub const ATTENUATION: usize = 48;
    pub const COARSE_TUNE: usize = 51;
    pub const FINE_TUNE: usize = 52;
    pub const SAMPLE_MODES: usize = 54;
    pub const SCALE_TUNING: usize = 56;
    pub const EXCLUSIVE_CLASS: usize = 57;
    pub const ROOT_KEY: usize = 58;
}

const GENS: usize = 59;
const INSTRUMENT: u16 = 41;
const KEY_RANGE: u16 = 43;
const VEL_RANGE: u16 = 44;
const SAMPLE_ID: u16 = 53;

fn default_value(gen: usize) -> i32 {
    match gen {
        8 => 13_500,
        21 | 23 | 25..=28 | 30 | 33..=36 | 38 => -12_000,
        46 | 47 | 58 => -1,
        56 => 100,
        _ => 0,
    }
}

/// Says something about the sound or the note: a preset may not set it.
fn instrument_only(gen: usize) -> bool {
    matches!(gen, 0..=4 | 12 | 45..=47 | 50 | 54 | 57 | 58)
}

/// A modulator as the file has it, section 8.2 for the sources' bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modulator {
    pub source: u16,
    pub dest: u16,
    pub amount: i32,
    pub amount_source: u16,
    pub transform: u16,
}

impl Modulator {
    pub(crate) const fn new(fields: [u16; 5]) -> Modulator {
        let [source, dest, amount, amount_source, transform] = fields;
        Modulator {
            source,
            dest,
            amount: amount as i16 as i32,
            amount_source,
            transform,
        }
    }
}

/// The default modulators (section 8.4) as FluidSynth plays them: none from
/// velocity to the cutoff, pan's amount the whole pan range, the pitch wheel
/// to fine tune. Volume is CC 7 (0x0587), whatever the document's 0x0582 says.
const DEFAULTS: [Modulator; 9] = [
    Modulator::new([0x0502, 48, 960, 0, 0]),
    Modulator::new([0x000D, 6, 50, 0, 0]),
    Modulator::new([0x0081, 6, 50, 0, 0]),
    Modulator::new([0x0587, 48, 960, 0, 0]),
    Modulator::new([0x028A, 17, 500, 0, 0]),
    Modulator::new([0x058B, 48, 960, 0, 0]),
    Modulator::new([0x00DB, 16, 200, 0, 0]),
    Modulator::new([0x00DD, 15, 200, 0, 0]),
    Modulator::new([0x020E, 52, 12_700, 0x0010, 0]),
];

/// Puts `m` in place of the one that differs only in amount, or adds to it.
fn merge(list: &mut Vec<Modulator>, m: Modulator, add: bool) {
    let same = |o: &&mut Modulator| Modulator { amount: 0, ..**o } == Modulator { amount: 0, ..m };
    match list.iter_mut().find(same) {
        Some(o) if add => o.amount += m.amount,
        Some(o) => *o = m,
        None => list.push(m),
    }
}

/// A preset zone crossed with an instrument zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    /// Into [`Sf2::samples`].
    pub sample: usize,
    pub keys: (u8, u8),
    pub velocities: (u8, u8),
    /// The frames to play, from the sample's first, the address offsets
    /// applied and kept inside the sample.
    pub start: u32,
    pub end: u32,
    /// May begin before `start`; `None` when nothing is left of it. Whether it
    /// loops is [`generator::SAMPLE_MODES`].
    pub loop_frames: Option<(u32, u32)>,
    /// By [`generator`], the defaults among them; not yet clamped to the
    /// specification's ranges, which is done after modulation.
    pub values: [i32; GENS],
    pub modulators: Vec<Modulator>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preset {
    pub zones: Vec<Zone>,
    /// Zones left out because their sound is in ROM or outside the file.
    pub skipped: usize,
}

/// A zone as read, its global zone already applied.
#[derive(Clone)]
struct Raw {
    keys: (u8, u8),
    velocities: (u8, u8),
    values: [Option<i16>; GENS],
    modulators: Vec<Modulator>,
    /// The instrument or sample; `None` in a global zone.
    target: Option<usize>,
}

fn spend(work: &mut usize, cost: usize) -> Result<(), String> {
    let left = work.checked_sub(cost);
    *work = left.ok_or("is too large to read: too many zones")?;
    Ok(())
}

/// The records `a..b` a bag names, never the terminal one.
fn between<T>(list: &[T], a: u16, b: u16) -> Result<&[T], String> {
    list.get(usize::from(a)..usize::from(b))
        .filter(|_| usize::from(b) < list.len())
        .ok_or_else(|| "is damaged: an index points outside its table".into())
}

/// The bag, generator and modulator tables of one level.
#[derive(Debug)]
pub(crate) struct Level {
    pub bags: Vec<(u16, u16)>,
    pub gens: Vec<(u16, u16)>,
    pub mods: Vec<Modulator>,
}

/// The zones of one preset (`terminal` = instrument) or instrument (= sample).
fn zones(
    level: &Level,
    (first, last): (u16, u16),
    terminal: u16,
    work: &mut usize,
) -> Result<Vec<Raw>, String> {
    let bags = level
        .bags
        .get(usize::from(first)..=usize::from(last))
        .ok_or("is damaged: its zones are not in the file")?;
    let mut global = Raw {
        keys: (0, 127),
        velocities: (0, 127),
        values: [None; GENS],
        modulators: Vec::new(),
        target: None,
    };
    let mut out = Vec::new();
    for (i, pair) in bags.windows(2).enumerate() {
        let gens = between(&level.gens, pair[0].0, pair[1].0)?;
        let mods = between(&level.mods, pair[0].1, pair[1].1)?;
        let mut zone = global.clone();
        // Merging looks at every modulator for every other.
        let merged = (zone.modulators.len() + mods.len()) * (1 + mods.len());
        spend(work, 1 + gens.len() + merged)?;
        for m in mods {
            merge(&mut zone.modulators, *m, false);
        }
        for (at, &(oper, amount)) in gens.iter().enumerate() {
            let [lo, hi] = amount.to_le_bytes();
            match oper {
                KEY_RANGE if at == 0 => zone.keys = (lo, hi),
                VEL_RANGE if at == 0 || (at == 1 && gens[0].0 == KEY_RANGE) => {
                    zone.velocities = (lo, hi);
                }
                o if o == terminal => {
                    zone.target = Some(usize::from(amount));
                    break;
                }
                o => {
                    if let Some(v) = zone.values.get_mut(usize::from(o)) {
                        *v = Some(amount as i16);
                    }
                }
            }
        }
        if zone.target.is_some() {
            out.push(zone);
        } else if i == 0 {
            global = zone;
        }
    }
    Ok(out)
}

fn intersect(a: (u8, u8), b: (u8, u8)) -> Option<(u8, u8)> {
    let (lo, hi) = (a.0.max(b.0), a.1.min(b.1).min(127));
    (lo <= hi).then_some((lo, hi))
}

impl Sf2 {
    /// The zones of the preset at `index` of [`Sf2::presets`].
    pub fn preset(&self, index: usize) -> Result<Preset, String> {
        let header = self.presets.get(index).ok_or("has no such preset")?;
        let mut work = MAX_WORK;
        let mut instruments: HashMap<usize, Vec<Raw>> = HashMap::new();
        let mut out = Preset::default();
        for p in zones(&self.preset_level, header.bags, INSTRUMENT, &mut work)? {
            let id = p.target.unwrap_or_default();
            if let Entry::Vacant(slot) = instruments.entry(id) {
                // The last record of `inst` only ends the one before it.
                let bags = self.inst.get(id..id + 2);
                let bags = bags.ok_or("is damaged: an instrument is not in the file")?;
                let level = &self.instrument_level;
                let read = zones(level, (bags[0], bags[1]), SAMPLE_ID, &mut work)?;
                slot.insert(read);
            }
            for i in &instruments[&id] {
                let mods = i.modulators.len() + p.modulators.len();
                spend(&mut work, 1 + mods * (mods + DEFAULTS.len()))?;
                let (Some(keys), Some(velocities)) = (
                    intersect(p.keys, i.keys),
                    intersect(p.velocities, i.velocities),
                ) else {
                    continue;
                };
                let sample = i.target.unwrap_or_default();
                let s = self.samples.get(sample);
                let s = s.ok_or("is damaged: a sound is not in the file")?;

                let values: [i32; GENS] = std::array::from_fn(|g| {
                    let added = p.values[g].filter(|_| !instrument_only(g));
                    i.values[g].map_or(default_value(g), i32::from) + added.map_or(0, i32::from)
                });
                let at = |base: i64, fine: usize, coarse: usize| {
                    let offset = values[fine] + 32_768 * values[coarse];
                    (base + i64::from(offset)).clamp(0, i64::from(s.frames)) as u32
                };
                let (start, end) = (at(0, 0, 4), at(i64::from(s.frames), 1, 12));
                if start >= end {
                    out.skipped += 1;
                    continue;
                }
                let (from, to) = s.loop_frames;
                let (from, to) = (at(from, 2, 45), at(to, 3, 50).min(end));

                let mut modulators = DEFAULTS.to_vec();
                for m in &i.modulators {
                    merge(&mut modulators, *m, false);
                }
                for m in &p.modulators {
                    merge(&mut modulators, *m, true);
                }
                if out.zones.len() == MAX_ZONES {
                    return Err("is too large to read: too many zones".into());
                }
                out.zones.push(Zone {
                    sample,
                    keys,
                    velocities,
                    start,
                    end,
                    loop_frames: (from < to).then_some((from, to)),
                    values,
                    modulators,
                });
            }
        }
        Ok(out)
    }
}
