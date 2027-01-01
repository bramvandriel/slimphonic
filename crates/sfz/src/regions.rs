//! The engine's regions of a parsed instrument, every condition filled in.

use crate::modulators;
use crate::opcodes::{KEY_CC, VELOCITY_CC};
use crate::{curve_at, normalized, CcRange, LoopMode, ModTarget, OffMode, SfzInstrument};
use crate::{FilterType, Modulation, SfzFilter, SfzRegion, Source, Trigger};
use crate::{CC_TARGETS, DEFAULT_FALL_SHAPE};
use region_engine::{self as engine, Target};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;

/// What [`regions`] made of an instrument.
pub struct RegionSet<'a> {
    /// The source: region `i` below is made from `instrument.regions[i]`,
    /// which holds what the engine does not take (EQ, envelope shapes). Its
    /// `cc_labels` and `key_labels` name controllers and keys.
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
    /// The instrument's `unsupported`, and what is read but does not play.
    pub unsupported: BTreeMap<String, usize>,
}

/// The player's own volume (CC 7, on sfizz's squared curve) and pan
/// (CC 10) on every region, each where the file does not claim the
/// controller; before `Bank::new`, whose controls give their start.
pub fn add_player_mix(regions: &mut [engine::Region], volume: bool, pan: bool) {
    let route = |wanted: bool, cc, curve, to| {
        wanted.then(|| engine::Route {
            curve: Some(Arc::new(engine::builtin_curve(curve))),
            smooth: 0.03,
            ..engine::Route::new(cc, to, 1.0)
        })
    };
    let routes = [
        route(volume, 7, 4, Target::Amplitude),
        route(pan, 10, 1, Target::Pan),
    ];
    for region in regions {
        region.routes.extend(routes.iter().flatten().cloned());
    }
}

impl RegionSet<'_> {
    /// Region `i`'s sound file has been read and has `file_loop` (end
    /// outside): the loader calls it for each region with loop points in its
    /// file, before `Bank::new`. What the SFZ says wins; loop points without
    /// a `loop_mode` mean a continuous loop. Not for a release region or one a
    /// controller can start (even when a key starts it), since no note-off would
    /// end a release or controller start.
    pub fn sound_read(&mut self, i: usize, file_loop: Range<u64>) {
        let said = &self.instrument.regions[i];
        let sound = &mut self.regions[i].sound;
        if said.loop_start.is_none() {
            sound.loop_frames.start = file_loop.start;
        }
        if said.loop_end.is_none() {
            sound.loop_frames.end = file_loop.end;
        }
        let released = matches!(said.trigger, Trigger::Release | Trigger::ReleaseKey);
        if said.loop_mode.is_none() && !released && said.on_cc.is_empty() {
            sound.loop_mode = engine::LoopMode::Continuous;
        }
    }
}

/// `instrument`'s regions for the engine.
pub fn regions(instrument: &SfzInstrument) -> RegionSet<'_> {
    // A `polyphony` beside a `group` limits that group; the last one said wins.
    // On a header without one sfizz limits the header's regions together; here
    // each region on its own (one known file, Dim Cabasa): not built.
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
    let mut curves = HashMap::new();
    let mut fades = HashMap::new();
    let mut unsupported = instrument.unsupported.clone();
    for r in &instrument.regions {
        let name = r.sample.as_str();
        let sound = *index.entry(name).or_insert_with(|| {
            sounds.push(name);
            sounds.len() as u32 - 1
        });
        let mut region = region_of(r);
        region.sound.index = sound;
        let mut unplayed = unplayed(r);
        let lfos = add_lfos(r, &mut region);
        add_fades(r, &mut region, &mut fades);
        modulators::add_eq(r, &mut region);
        modulators::add_egs(r, &mut region);
        let curve = |index| curve_of(instrument, index, &mut curves);
        modulators::add_lfos(r, &mut region, curve, &mut unplayed);
        for m in &r.mods {
            let Some(amount) = m.amount else { continue };
            let Source::Cc(cc) = m.source;
            let found = match m.target {
                // A depth by controller is the LFO times the controller.
                ModTarget::LfoDepth(i) => {
                    if let Some(k) = lfos[i] {
                        let curve = curve_of(instrument, m.curve, &mut curves);
                        let source = engine::Source::Lfo(k);
                        let what = (LFO_TARGETS[i], amount);
                        depth_by_cc(&mut region, &mut unplayed, m, source, what, curve);
                    }
                    continue;
                }
                ModTarget::EgDepth(i) => {
                    if region.mod_egs[i].is_some() {
                        let curve = curve_of(instrument, m.curve, &mut curves);
                        let source = engine::Source::Eg(i as u8);
                        let what = (modulators::EG_TARGETS[i], amount);
                        depth_by_cc(&mut region, &mut unplayed, m, source, what, curve);
                    }
                    continue;
                }
                // As for the amplitude's, the sustain in percent.
                ModTarget::EgStage(i, stage) => match region.mod_egs[i] {
                    Some(_) => {
                        let unit = if stage == 4 { 0.01 } else { 1.0 };
                        Some((Target::ModEg(i as u8, stage as u8), unit))
                    }
                    None => continue,
                },
                // Made with their LFOs.
                ModTarget::Lfo(..) => continue,
                // The rate of an LFO with no depth is nothing's.
                ModTarget::LfoFreq(i) => match lfos[i] {
                    Some(k) => Some((Target::LfoRate(k), 1.0)),
                    None => continue,
                },
                target => destination(target),
            };
            let Some((to, unit)) = found else {
                let name = target_name(m.target);
                unplayed.insert(normalized(&format!("{name}_oncc{cc}")));
                continue;
            };
            // Read once, as the voice is born, without a step.
            if matches!(to, Target::ModEg(..) | Target::Veltrack) {
                unshaped(&mut unplayed, m, None, m.step);
            }
            // As sfizz, a start's offset and delay follow the controller
            // itself.
            let curve = (!matches!(to, Target::Offset | Target::Delay))
                .then(|| curve_of(instrument, m.curve, &mut curves))
                .flatten();
            region.routes.push(engine::Route {
                curve,
                step: m.step.unwrap_or(0.0).max(0.0) * unit,
                smooth: m.smooth.unwrap_or(0.0).max(0.0) * SMOOTH_SECS,
                ..engine::Route::new(cc, to, amount * unit)
            });
        }
        for name in unplayed {
            *unsupported.entry(name).or_insert(0) += 1;
        }
        region.group_polyphony = *group_polyphony.get(&r.group).unwrap_or(&engine::NO_LIMIT);
        if let (Some(last), Some(label)) = (&region.switches.last, &r.sw_label) {
            switch_labels.extend(last.clone().map(|key| (key, label.as_str())));
        }
        made.push(region);
    }
    // sfizz's volume and pan, under the file's own values. A file that names
    // the controller owns it, and it starts at 0 without a `set_cc`.
    let owns = [
        (7, instrument.owns_cc7, 100.0 / 127.0),
        (10, instrument.owns_cc10, 0.5),
    ];
    let mut controls: Vec<(u16, f32)> = owns
        .into_iter()
        .filter_map(|(cc, owned, value)| (!owned).then_some((cc, value)))
        .collect();
    let defaults = instrument.cc_defaults.iter();
    controls.extend(defaults.map(|&(cc, value)| (cc, value / 127.0)));
    RegionSet {
        instrument,
        regions: made,
        sounds,
        controls,
        switch_labels,
        unsupported,
    }
}

/// sfizz's `smooth` opcodes count 3 ms of time constant each.
pub(crate) const SMOOTH_SECS: f32 = 0.003;

/// The name a controller's amounts of `target` are written under.
pub(crate) fn target_name(target: ModTarget) -> String {
    match target {
        ModTarget::Lfo(n, param) => modulators::lfo_target_name(n, param),
        target => {
            let found = CC_TARGETS.iter().find(|(_, t)| *t == target);
            found.map_or_else(String::new, |(name, _)| name.to_string())
        }
    }
}

/// Names `_smoothccN` and `_stepccN` of `m`, as given, as not played.
pub(crate) fn unshaped(
    unplayed: &mut BTreeSet<String>,
    m: &Modulation,
    smooth: Option<f32>,
    step: Option<f32>,
) {
    let Source::Cc(cc) = m.source;
    for (by, how) in [(smooth, "smooth"), (step, "step")] {
        if by.is_some_and(|by| by > 0.0) {
            let name = target_name(m.target);
            unplayed.insert(normalized(&format!("{name}_{how}cc{cc}")));
        }
    }
}

/// A depth a controller is in: `source`, an LFO or envelope, times the
/// controller of `m` through `curve`, onto `to`. It is not glided or stepped.
pub(crate) fn depth_by_cc(
    region: &mut engine::Region,
    unplayed: &mut BTreeSet<String>,
    m: &Modulation,
    source: engine::Source,
    (to, amount): (Target, f32),
    curve: Option<Arc<engine::Curve>>,
) {
    let Source::Cc(cc) = m.source;
    region.routes.push(engine::Route {
        source,
        also: Some((cc.into(), curve)),
        ..engine::Route::new(cc, to, amount)
    });
    unshaped(unplayed, m, m.smooth, m.step);
}

/// The engine's destination of `target` and what one of the opcode's units is
/// in it; `None` where the engine has none.
pub(crate) fn destination(target: ModTarget) -> Option<(Target, f32)> {
    const PERCENT: f32 = 0.01;
    Some(match target {
        ModTarget::Volume => (Target::Gain, 1.0),
        ModTarget::Amplitude => (Target::Amplitude, PERCENT),
        ModTarget::Pan => (Target::Pan, PERCENT),
        ModTarget::Width => (Target::Width, PERCENT),
        ModTarget::Position => (Target::Position, PERCENT),
        ModTarget::Tune => (Target::Pitch, 1.0),
        ModTarget::Offset => (Target::Offset, 1.0),
        ModTarget::Delay => (Target::Delay, 1.0),
        // `AMPEG_STAGES`' order.
        ModTarget::Ampeg(0) => (Target::EgDelay, 1.0),
        ModTarget::Ampeg(1) => (Target::EgAttack, 1.0),
        ModTarget::Ampeg(2) => (Target::EgHold, 1.0),
        ModTarget::Ampeg(3) => (Target::EgDecay, 1.0),
        ModTarget::Ampeg(4) => (Target::EgSustain, PERCENT),
        ModTarget::Ampeg(_) => (Target::EgRelease, 1.0),
        ModTarget::Cutoff(i) => (Target::Cutoff(i as u8), 1.0),
        ModTarget::Resonance(i) => (Target::Resonance(i as u8), 1.0),
        ModTarget::Veltrack => (Target::Veltrack, PERCENT),
        ModTarget::EqGain(i) => (Target::EqGain(i as u8), 1.0),
        ModTarget::EqFreq(i) => (Target::EqFreq(i as u8), 1.0),
        ModTarget::EqBw(i) => (Target::EqBw(i as u8), 1.0),
        // The LFOs' and envelopes' are made where those are known.
        ModTarget::LfoDepth(_)
        | ModTarget::LfoFreq(_)
        | ModTarget::EgStage(..)
        | ModTarget::EgDepth(_)
        | ModTarget::Lfo(..) => return None,
    })
}

/// The curves of the crossfades, by what each was made of.
type Fades = HashMap<(bool, u32, u32, bool), Arc<engine::Curve>>;

/// sfizz's crossfade over a controller's 128 steps: nothing below `lo`
/// (rising) or above `hi` (falling), and a square root, or a line, between.
fn fade_curve(out: bool, lo: f32, hi: f32, gain: bool) -> engine::Curve {
    let shape = |x: f32| if gain { x } else { x.sqrt() };
    std::array::from_fn(|i| {
        let x = i as f32;
        let along = (x - lo) / (hi - lo);
        match out {
            false if x < lo => 0.0,
            false if x < hi => shape(along),
            true if hi > lo && x > lo => shape((1.0 - along).max(0.0)),
            _ => 1.0,
        }
    })
}

/// Gives `region` a route on the amplitude for each crossfade that fades.
fn add_fades(r: &SfzRegion, region: &mut engine::Region, made: &mut Fades) {
    for f in r.fades.iter().filter(|f| f.moves()) {
        let gain = r.fade_gain[match f.cc {
            VELOCITY_CC => 1,
            KEY_CC => 2,
            _ => 0,
        }];
        let key = (f.out, f.lo.to_bits(), f.hi.to_bits(), gain);
        let curve = made
            .entry(key)
            .or_insert_with(|| Arc::new(fade_curve(f.out, f.lo, f.hi, gain)));
        // A note's own velocity and key stand still and take no glide.
        let by_note = matches!(f.cc, VELOCITY_CC | KEY_CC);
        region.routes.push(engine::Route {
            curve: Some(curve.clone()),
            smooth: if by_note { 0.0 } else { XFADE_SMOOTH_SECS },
            ..engine::Route::new(f.cc, Target::Amplitude, 1.0)
        });
    }
}

/// The time constant of a crossfade's glide by controller, on top of the ramp
/// to a step, without which it zips: tuned by measurement to sfizz.
const XFADE_SMOOTH_SECS: f32 = 0.01;

/// What `amplfo`, `pitchlfo` and `fillfo` move.
const LFO_TARGETS: [Target; 3] = [Target::Gain, Target::Pitch, Target::Cutoff(0)];

/// Gives `region` the LFOs of `r` that move something, and their depths;
/// returns the place each got.
fn add_lfos(r: &SfzRegion, region: &mut engine::Region) -> [Option<u8>; 3] {
    std::array::from_fn(|i| {
        let lfo = r.lfos[i];
        let by_controller = r.mods.iter().any(|m| {
            m.target == ModTarget::LfoDepth(i) && m.amount.is_some_and(|amount| amount != 0.0)
        });
        if lfo.depth == 0.0 && !by_controller {
            return None;
        }
        let k = region.lfos.len() as u8;
        // sfizz's wave for these is the sine.
        region.lfos.push(engine::Lfo {
            wave: engine::Wave::Sine,
            delay: lfo.delay,
            fade: lfo.fade,
            freq: lfo.freq,
            ..engine::Lfo::default()
        });
        if lfo.depth != 0.0 {
            region.routes.push(engine::Route {
                source: engine::Source::Lfo(k),
                ..engine::Route::new(0, LFO_TARGETS[i], lfo.depth)
            });
        }
        Some(k)
    })
}

/// The names of what `r` asks for that is read and not played.
fn unplayed(r: &SfzRegion) -> BTreeSet<String> {
    let mut names = Vec::new();
    let unbuilt = |f: &SfzFilter| f.cutoff.is_some() && f.kind == FilterType::Unsupported;
    if r.filters.iter().any(unbuilt) {
        names.push("fil_type");
    }
    names.into_iter().map(String::from).collect()
}

fn filter_of(f: &SfzFilter) -> Option<engine::Filter> {
    use engine::FilterKind as Kind;
    let (kind, poles) = match f.kind {
        FilterType::LowPass1 => (Kind::LowPass, 1),
        FilterType::LowPass2 => (Kind::LowPass, 2),
        FilterType::LowPass4 => (Kind::LowPass, 4),
        FilterType::LowPass6 => (Kind::LowPass, 6),
        FilterType::HighPass1 => (Kind::HighPass, 1),
        FilterType::HighPass2 => (Kind::HighPass, 2),
        FilterType::HighPass4 => (Kind::HighPass, 4),
        FilterType::HighPass6 => (Kind::HighPass, 6),
        FilterType::BandPass2 => (Kind::BandPass, 2),
        FilterType::BandReject2 => (Kind::Notch, 2),
        FilterType::Peaking => (Kind::Peaking, 2),
        FilterType::LowShelf => (Kind::LowShelf, 2),
        FilterType::HighShelf => (Kind::HighShelf, 2),
        FilterType::Unsupported => return None,
    };
    Some(engine::Filter {
        kind,
        poles,
        cutoff: f.cutoff?,
        resonance: f.resonance,
        gain: f.gain,
        key_track: f.keytrack,
        key_center: f.keycenter.clamp(0, 127) as u8,
        vel_track: f.veltrack,
        sf2: false,
    })
}

/// Curve `index` as the engine reads it, each made once; `None` is linear.
fn curve_of(
    instrument: &SfzInstrument,
    index: u32,
    made: &mut HashMap<u32, Option<Arc<engine::Curve>>>,
) -> Option<Arc<engine::Curve>> {
    let build = || {
        let own = instrument.curves.get(&index);
        let own = own.and_then(|points| engine::Curve::try_from(points.as_slice()).ok());
        own.or_else(|| {
            (1..=6)
                .contains(&index)
                .then(|| engine::builtin_curve(index))
        })
        .map(Arc::new)
    };
    made.entry(index).or_insert_with(build).clone()
}

/// `lo..=hi` in 0..127 as the engine's 0..1.
fn span(lo: f32, hi: f32) -> RangeInclusive<f32> {
    lo / 127.0..=engine::upper_edge(hi, 127.0)
}

fn key(k: Option<i32>) -> Option<u8> {
    k.and_then(|k| u8::try_from(k).ok()).filter(|&k| k < 128)
}

impl SfzRegion {
    /// The keys of which one must be the last key switch: `sw_lolast` to
    /// `sw_hilast`, one alone meaning that key, else `sw_last`.
    pub(crate) fn switch_range(&self) -> Option<RangeInclusive<u8>> {
        let (low, high) = (key(self.sw_lolast), key(self.sw_hilast));
        match low.or(high) {
            Some(one) => Some(low.unwrap_or(one)..=high.unwrap_or(one)),
            None => key(self.sw_last).map(|k| k..=k),
        }
    }
}

/// `r`'s region, but for what takes the whole file.
fn region_of(r: &SfzRegion) -> engine::Region {
    // Without a sample a region is nothing, unless a controller starts it: to turn others off.
    let silent = r.disabled || r.sample.is_empty() && r.on_cc.is_empty();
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
        let hi = engine::upper_edge(r.hibend.unwrap_or(8191.0), 8191.0).clamp(-1.0, 1.0);
        conditions.push((engine::BEND, lo..=hi));
    }
    for (controller, lo, hi) in [
        (engine::PRESSURE, r.lochanaft, r.hichanaft),
        (engine::POLY_PRESSURE, r.lopolyaft, r.hipolyaft),
    ] {
        if lo.is_some() || hi.is_some() {
            conditions.push((controller, span(lo.unwrap_or(0.0), hi.unwrap_or(127.0))));
        }
    }
    engine::Region {
        keys,
        velocity: span(r.lovel.into(), r.hivel.into()),
        conditions,
        random: r.lorand..r.hirand,
        sequence_length: r.seq_length,
        sequence_position: r.seq_position,
        program: r.loprog..=r.hiprog,
        switches: engine::Switches {
            last: r.switch_range(),
            down: key(r.sw_down),
            previous: key(r.sw_previous),
            default: key(r.sw_default),
        },
        previous_velocity: r.sw_vel_previous,
        trigger: r.trigger,
        on_controllers: if silent { Vec::new() } else { ranges(&r.on_cc) },
        group: r.group.into(),
        off_by: (r.off_by != 0).then_some(r.off_by.into()),
        off_shape: r.off_shape.unwrap_or(engine::SFZ_OFF_SHAPE),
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
        filters: r.filters.each_ref().map(filter_of),
        delay: r.delay,
        delay_random: r.delay_random,
        offset_random: r.offset_random,
        amp_random: r.amp_random,
        pitch_random: r.pitch_random,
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
        ..engine::Amp::default()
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
        bend_up: r.bend_up,
        bend_down: r.bend_down,
        bend_smooth: r.bend_smooth * SMOOTH_SECS,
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
        dynamic: r.ampeg_dynamic,
        shapes: shapes_of(r.ampeg_shape),
    }
}

/// The three shapes where one differs from ARIA's defaults, which are the
/// curves the engine plays without them.
fn shapes_of(said: [Option<f32>; 3]) -> Option<[f32; 3]> {
    let defaults = [0.0, DEFAULT_FALL_SHAPE, DEFAULT_FALL_SHAPE];
    let shapes = std::array::from_fn(|i| said[i].unwrap_or(defaults[i]));
    (shapes != defaults).then_some(shapes)
}
