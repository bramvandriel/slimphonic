//! The engine's regions of a parsed instrument, every condition filled in.

use crate::{curve_at, CcRange, LoopMode, OffMode, SfzInstrument, SfzRegion, Trigger};
use region_engine as engine;
use std::collections::{BTreeMap, HashMap};
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;

/// What [`regions`] made of an instrument.
pub struct RegionSet<'a> {
    /// The source: region `i` below is made from `instrument.regions[i]`,
    /// which holds what the engine does not take (filter, EQ, LFOs). Its
    /// `cc_labels` and `key_labels` name controllers and keys, its
    /// `unsupported` what is not played.
    pub instrument: &'a SfzInstrument,
    /// A region without a sample or with `end=-1` has no key and no
    /// controller, so nothing starts it. A `Sound`'s end of `u64::MAX` is
    /// the sound's own; [`RegionSet::sound_read`] fills in its loop.
    pub regions: Vec<engine::Region>,
    /// The sample names `Sound::index` counts, each once.
    pub sounds: Vec<&'a str>,
    /// The controllers' values at load, 0 to 1, for `Bank::new`.
    pub controls: Vec<(u16, f32)>,
    /// The `sw_label` of a key switch.
    pub switch_labels: BTreeMap<u8, &'a str>,
}

impl RegionSet<'_> {
    /// Region `i`'s sound file has been read and has `file_loop` (end
    /// outside): the loader calls it for each region with loop points in its
    /// file, before `Bank::new`. What the SFZ says wins; loop points without
    /// a `loop_mode` mean a continuous loop.
    pub fn sound_read(&mut self, i: usize, file_loop: Range<u64>) {
        let said = &self.instrument.regions[i];
        let sound = &mut self.regions[i].sound;
        if said.loop_start.is_none() {
            sound.loop_frames.start = file_loop.start;
        }
        if said.loop_end.is_none() {
            sound.loop_frames.end = file_loop.end;
        }
        if said.loop_mode.is_none() {
            sound.loop_mode = engine::LoopMode::Continuous;
        }
    }
}

/// `instrument`'s regions for the engine.
pub fn regions(instrument: &SfzInstrument) -> RegionSet<'_> {
    // A `polyphony` beside a `group` limits that group; the last one said wins.
    let group_polyphony: HashMap<u32, u32> = instrument
        .regions
        .iter()
        .filter(|r| r.group != 0)
        .filter_map(|r| Some((r.group, r.polyphony?)))
        .collect();
    let mut sounds = Vec::new();
    let mut index = HashMap::new();
    let mut switch_labels = BTreeMap::new();
    let mut made = Vec::with_capacity(instrument.regions.len());
    for r in &instrument.regions {
        let name = r.sample.as_str();
        let sound = *index.entry(name).or_insert_with(|| {
            sounds.push(name);
            sounds.len() as u32 - 1
        });
        let mut region = region_of(r);
        region.sound.index = sound;
        region.group_polyphony = *group_polyphony.get(&r.group).unwrap_or(&engine::NO_LIMIT);
        if let (Some(last), Some(label)) = (&region.switches.last, &r.sw_label) {
            switch_labels.insert(*last.start(), label.as_str());
        }
        made.push(region);
    }
    // sfizz's volume and pan, under the file's own values.
    let mut controls = vec![(7, 100.0 / 127.0), (10, 0.5)];
    let defaults = instrument.cc_defaults.iter();
    controls.extend(defaults.map(|&(cc, value)| (cc, value / 127.0)));
    RegionSet {
        instrument,
        regions: made,
        sounds,
        controls,
        switch_labels,
    }
}

/// A value of MIDI's steps as an upper edge: just under the next step, see
/// `engine::Region`.
fn upper(value: f32, top: f32) -> f32 {
    if value < top && value.fract() == 0.0 {
        ((value + 1.0) / top).next_down()
    } else {
        value / top
    }
}

/// `lo..=hi` in 0..127 as the engine's 0..1.
fn span(lo: f32, hi: f32) -> RangeInclusive<f32> {
    lo / 127.0..=upper(hi, 127.0)
}

fn key(k: Option<i32>) -> Option<u8> {
    k.and_then(|k| u8::try_from(k).ok()).filter(|&k| k < 128)
}

/// `r`'s region, but for what takes the whole file.
fn region_of(r: &SfzRegion) -> engine::Region {
    let silent = r.disabled || r.sample.is_empty();
    let (lo, hi) = (r.lokey.unwrap_or(0), r.hikey.unwrap_or(127));
    let keys = if silent || hi < 0 || lo > 127 {
        RangeInclusive::new(1, 0)
    } else {
        lo.max(0) as u8..=hi.min(127) as u8
    };
    let ranges = |list: &[CcRange]| {
        list.iter()
            .map(|c| (c.cc, span(c.lo, c.hi)))
            .collect::<Vec<_>>()
    };
    let mut conditions = ranges(&r.cc_ranges);
    if r.lobend.is_some() || r.hibend.is_some() {
        let lo = (r.lobend.unwrap_or(-8192.0) / 8191.0).clamp(-1.0, 1.0);
        let hi = upper(r.hibend.unwrap_or(8191.0), 8191.0).clamp(-1.0, 1.0);
        conditions.push((engine::BEND, lo..=hi));
    }
    if r.lochanaft.is_some() || r.hichanaft.is_some() {
        let range = span(r.lochanaft.unwrap_or(0.0), r.hichanaft.unwrap_or(127.0));
        conditions.push((engine::PRESSURE, range));
    }
    // `sw_lolast` and `sw_hilast` replace `sw_last`, one alone meaning that key.
    let (low, high) = (key(r.sw_lolast), key(r.sw_hilast));
    let last = match low.or(high) {
        Some(one) => Some(low.unwrap_or(one)..=high.unwrap_or(one)),
        None => key(r.sw_last).map(|k| k..=k),
    };
    engine::Region {
        keys,
        velocity: span(r.lovel.into(), r.hivel.into()),
        conditions,
        random: r.lorand..r.hirand,
        sequence_length: r.seq_length,
        sequence_position: r.seq_position,
        program: r.loprog..=r.hiprog,
        switches: engine::Switches {
            last,
            down: key(r.sw_down),
            previous: key(r.sw_previous),
            default: key(r.sw_default),
        },
        previous_velocity: r.sw_vel_previous,
        trigger: r.trigger,
        on_controllers: if silent { Vec::new() } else { ranges(&r.on_cc) },
        group: r.group.into(),
        off_by: (r.off_by != 0).then_some(r.off_by.into()),
        off_mode: match r.off_mode {
            OffMode::Normal => engine::OffMode::Normal,
            // As sfizz, an `off_time` of its own asks for that fade.
            OffMode::Fast if r.off_time == SfzRegion::default().off_time => engine::OffMode::Fast,
            _ => engine::OffMode::Time(r.off_time),
        },
        polyphony: r.polyphony.unwrap_or(engine::NO_LIMIT),
        note_polyphony: r.note_polyphony.unwrap_or(engine::NO_LIMIT),
        self_mask: r.note_selfmask,
        sustain: r.sustain_sw,
        sustain_controller: r.sustain_cc,
        sustain_lo: r.sustain_lo / 127.0,
        sostenuto: r.sostenuto_sw,
        rt_decay: r.rt_decay,
        sound: sound_of(r),
        amp: amp_of(r),
        pitch: pitch_of(r),
        eg: eg_of(r),
        delay: r.delay,
        delay_random: r.delay_random,
        offset_random: r.offset_random,
        ..engine::Region::default()
    }
}

fn sound_of(r: &SfzRegion) -> engine::Sound {
    let release = matches!(r.trigger, Trigger::Release | Trigger::ReleaseKey);
    let unsaid = if release {
        engine::LoopMode::OneShot
    } else {
        engine::LoopMode::NoLoop
    };
    // The file names the last frame, the engine the one after it.
    let after = |frame: Option<u64>| frame.map_or(u64::MAX, |f| f.saturating_add(1));
    engine::Sound {
        index: 0,
        frames: r.offset..after(r.end),
        loop_mode: match r.loop_mode {
            None => unsaid,
            Some(LoopMode::NoLoop) => engine::LoopMode::NoLoop,
            Some(LoopMode::OneShot) => engine::LoopMode::OneShot,
            Some(LoopMode::Continuous) => engine::LoopMode::Continuous,
            Some(LoopMode::Sustain) => engine::LoopMode::Sustain,
        },
        loop_frames: r.loop_start.unwrap_or(0)..after(r.loop_end),
        loop_crossfade: r.loop_crossfade,
    }
}

fn amp_of(r: &SfzRegion) -> engine::Amp {
    let velocity_curve = (!r.amp_velcurve.is_empty())
        .then(|| std::array::from_fn(|v| curve_at(&r.amp_velcurve, v as u8)))
        .map(Arc::new);
    engine::Amp {
        gain_db: r.gain_db(),
        pan: r.pan / 100.0,
        width: r.width / 100.0,
        position: r.position / 100.0,
        velocity_tracking: (r.amp_veltrack / 100.0).clamp(-1.0, 1.0),
        velocity_curve,
    }
}

fn pitch_of(r: &SfzRegion) -> engine::Pitch {
    // SFZ's default centre is 60 whatever the key range.
    let said = r.pitch_keycenter.unwrap_or(60);
    let key_center = said.clamp(0, 127) as u8;
    // A centre the engine has no key for moves into the tune.
    let beyond = f64::from(key_center) - f64::from(said);
    engine::Pitch {
        key_center,
        key_track: r.pitch_keytrack,
        tune: r.tune + r.transpose * 100.0 + beyond as f32 * r.pitch_keytrack,
    }
}

fn eg_of(r: &SfzRegion) -> engine::Eg {
    let d = engine::Eg::default();
    let [delay, attack, hold, decay, sustain, release] = r.ampeg;
    let [vdelay, vattack, vhold, vdecay, vsustain, vrelease] = r.ampeg_vel2;
    engine::Eg {
        stages: engine::Stages {
            delay: delay.unwrap_or(d.stages.delay),
            attack: attack.unwrap_or(d.stages.attack),
            hold: hold.unwrap_or(d.stages.hold),
            decay: decay.unwrap_or(d.stages.decay),
            sustain: sustain.map_or(d.stages.sustain, |s| s / 100.0),
            release: release.unwrap_or(d.stages.release),
        },
        velocity: engine::Stages {
            delay: vdelay,
            attack: vattack,
            hold: vhold,
            decay: vdecay,
            sustain: vsustain / 100.0,
            release: vrelease,
        },
        depth: d.depth,
    }
}
