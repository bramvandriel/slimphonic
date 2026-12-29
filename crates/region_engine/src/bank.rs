use std::fmt;

use crate::lfo::MAX_LFOS;
use crate::region::{Region, Trigger, BEND, CONTROLLERS};
use crate::routes::{NOTE_FIRST, NOTE_SOURCES};
use crate::{Route, Source, Target};

pub const MAX_REGIONS: usize = 64_000;
/// Also the most one controller may start.
pub const MAX_REGIONS_PER_KEY: usize = 16_384;

#[derive(Debug, PartialEq, Eq)]
pub enum BankError {
    TooManyRegions(usize),
    TooManyOnOneKey { key: u8, regions: usize },
    TooManyOnOneController { controller: u16, regions: usize },
    NoSuchController(u16),
}

impl fmt::Display for BankError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const MOST: usize = MAX_REGIONS_PER_KEY;
        match self {
            BankError::TooManyRegions(n) => write!(f, "{n} regions, at most {MAX_REGIONS}"),
            BankError::TooManyOnOneKey { key, regions } => {
                write!(f, "{regions} regions on key {key}, at most {MOST}")
            }
            BankError::TooManyOnOneController {
                controller,
                regions,
            } => write!(
                f,
                "{regions} regions on controller {controller}, at most {MOST}"
            ),
            BankError::NoSuchController(n) => write!(f, "there is no controller {n}"),
        }
    }
}

impl std::error::Error for BankError {}

/// The regions and the lists that keep a note from looking at all of them.
/// Built off the audio thread.
pub struct Bank {
    pub(crate) regions: Vec<Region>,
    /// Per key, the regions a note-on and those a note-off can start.
    pub(crate) attack: Vec<Vec<u32>>,
    pub(crate) release: Vec<Vec<u32>>,
    /// Per controller, the regions it starts.
    pub(crate) started: Vec<Vec<u32>>,
    pub(crate) switch_keys: [bool; 128],
    pub(crate) default_switch: Option<u8>,
    pub(crate) initial: [f32; CONTROLLERS],
}

impl Bank {
    /// `controls` are the values controllers have at load (`set_ccN`, and the
    /// player's own such as volume and pan).
    pub fn new(mut regions: Vec<Region>, controls: &[(u16, f32)]) -> Result<Bank, BankError> {
        if regions.len() > MAX_REGIONS {
            return Err(BankError::TooManyRegions(regions.len()));
        }
        let mut bank = Bank {
            regions: Vec::new(),
            attack: vec![Vec::new(); 128],
            release: vec![Vec::new(); 128],
            started: vec![Vec::new(); CONTROLLERS],
            switch_keys: [false; 128],
            default_switch: None,
            initial: [0.0; CONTROLLERS],
        };
        for &(controller, value) in controls {
            *bank
                .initial
                .get_mut(controller as usize)
                .ok_or(BankError::NoSuchController(controller))? = value;
        }
        for (i, region) in regions.iter_mut().enumerate() {
            let p = &region.pitch;
            if p.bend_up != 0.0 || p.bend_down != 0.0 {
                region.routes.push(Route {
                    smooth: p.bend_smooth,
                    ..Route::new(BEND, Target::Bend(p.bend_down), p.bend_up)
                });
            }
            bank.index(i as u32, region)?;
        }
        for key in 0..128 {
            let count = bank.attack[key].len() + bank.release[key].len();
            if count > MAX_REGIONS_PER_KEY {
                return Err(BankError::TooManyOnOneKey {
                    key: key as u8,
                    regions: count,
                });
            }
        }
        for (controller, list) in bank.started.iter().enumerate() {
            if list.len() > MAX_REGIONS_PER_KEY {
                return Err(BankError::TooManyOnOneController {
                    controller: controller as u16,
                    regions: list.len(),
                });
            }
        }
        bank.regions = regions;
        Ok(bank)
    }

    fn index(&mut self, i: u32, region: &mut Region) -> Result<(), BankError> {
        let used = region.conditions.iter().chain(&region.on_controllers);
        if let Some(n) = used
            .map(|(n, _)| *n)
            .chain([region.sustain_controller])
            .find(|&n| n as usize >= CONTROLLERS)
        {
            return Err(BankError::NoSuchController(n));
        }
        // A voice indexes its values, LFOs and filters by these on the audio
        // thread.
        region.lfos.truncate(MAX_LFOS);
        let lfos = region.lfos.len();
        let egs = region.mod_egs;
        let absent = |s: Source| matches!(s, Source::Eg(i) if egs.get(usize::from(i)).is_none_or(Option::is_none));
        region.routes.retain(|r| {
            let exists = match r.to {
                Target::Cutoff(i) | Target::Resonance(i) => i < 2,
                Target::LfoRate(i)
                | Target::LfoDelay(i)
                | Target::LfoFade(i)
                | Target::LfoPhase(i) => usize::from(i) < lfos,
                Target::EqGain(i) | Target::EqFreq(i) | Target::EqBw(i) => i < 3,
                Target::ModEg(eg, stage) => eg < 2 && stage < 6,
                _ => true,
            };
            exists && !absent(r.source) && !r.also.as_ref().is_some_and(|a| absent(a.0))
        });
        let sources = region.routes.iter().flat_map(|r| {
            let also = r.also.as_ref().map(|a| a.0);
            [Some(r.source), also].into_iter().flatten()
        });
        for source in sources {
            match source {
                Source::Cc(n) if usize::from(n) >= CONTROLLERS => {
                    return Err(BankError::NoSuchController(n));
                }
                Source::Note(i) if usize::from(i) >= NOTE_SOURCES => {
                    return Err(BankError::NoSuchController(NOTE_FIRST + u16::from(i)));
                }
                Source::Lfo(i) if usize::from(i) >= lfos => {
                    return Err(BankError::NoSuchController(u16::from(i)));
                }
                _ => {}
            }
        }
        // Read at a voice's birth only: a glide would take a place for nothing.
        for route in &mut region.routes {
            let birth_only = match route.to {
                Target::Offset
                | Target::Delay
                | Target::LfoDelay(_)
                | Target::LfoFade(_)
                | Target::LfoPhase(_)
                | Target::ModEg(..)
                | Target::Veltrack => true,
                Target::EgDelay
                | Target::EgAttack
                | Target::EgHold
                | Target::EgDecay
                | Target::EgSustain
                | Target::EgRelease => !region.eg.dynamic,
                _ => false,
            };
            if birth_only {
                route.smooth = 0.0;
            }
        }
        // Keys index 128-long arrays on the audio thread.
        let (low, high) = (*region.keys.start(), (*region.keys.end()).min(127));
        region.keys = low..=high;
        let is_release = matches!(region.trigger, Trigger::Release | Trigger::ReleaseKey);
        let lists = if is_release {
            &mut self.release
        } else {
            &mut self.attack
        };
        for key in region.keys.clone() {
            lists[key as usize].push(i);
        }
        for &(controller, _) in &region.on_controllers {
            let list = &mut self.started[controller as usize];
            if list.last() != Some(&i) {
                list.push(i);
            }
        }
        if let Some(last) = &region.switches.last {
            for key in last.clone().take_while(|&k| k < 128) {
                self.switch_keys[key as usize] = true;
            }
        }
        self.default_switch = region.switches.default.or(self.default_switch);
        Ok(())
    }

    pub fn regions(&self) -> &[Region] {
        &self.regions
    }

    /// The `sw_last` keys: they choose and are silent.
    pub fn is_switch_key(&self, key: u8) -> bool {
        self.switch_keys.get(key as usize) == Some(&true)
    }
}
