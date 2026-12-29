//! A preset's zones as the engine's regions, playing them as FluidSynth does.

use crate::{generator as gen, Modulator, Preset, Sf2, Zone};
use region_engine::{self as engine, Curve, Route, Source, Target};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// What [`regions`] made of a preset, in the shape of the SFZ crate's set.
pub struct RegionSet {
    pub regions: Vec<engine::Region>,
    /// The sounds `Sound::index` counts, each once, as [`Sf2::read`] takes them.
    pub sounds: Vec<usize>,
    /// The controllers' values at load, 0 to 1, for `Bank::new`.
    pub controls: Vec<(u16, f32)>,
    /// What the file asks for and does not play, with the zones that ask.
    pub unsupported: BTreeMap<String, usize>,
}

/// The controllers a note's velocity and key are heard under.
const VELOCITY: u16 = 131;
const KEY: u16 = 133;
/// 100 dB as the envelope counts its fall, `exp(-depth)`.
const DEPTH: f32 = 11.512_925;
/// The modulation envelope's attack: the shape nearest FluidSynth's convex
/// one, within 0.19 of full (a twentieth of the way in).
const ATTACK_SHAPE: f32 = -6.5;
/// An exclusive class ends the others over -2000 timecents, by 96 dB.
const CHOKE_SECS: f32 = 0.315;
const CHOKE_SHAPE: f32 = -11.05;
/// The pitch wheel's range in semitones, which no file sets.
const WHEEL_SEMITONES: f32 = 2.0;
/// The LFOs' places.
const MOD_LFO: u8 = 0;
const VIB_LFO: u8 = 1;

/// Curves by their bits: most zones share theirs.
#[derive(Default)]
struct Curves(HashMap<[u32; 128], Arc<Curve>>);

impl Curves {
    fn make(&mut self, at: impl Fn(f32) -> f32) -> Arc<Curve> {
        let curve: Curve = std::array::from_fn(|i| at(i as f32));
        let made = self.0.entry(curve.map(f32::to_bits));
        made.or_insert_with(|| Arc::new(curve)).clone()
    }
}

/// FluidSynth's concave curve over 0 to 127, linear between whole steps.
fn concave(v: f32) -> f32 {
    let node = |i: f32| match i {
        i if i <= 0.0 => 0.0,
        i if i >= 127.0 => 1.0,
        i => -400.0 / 960.0 * ((127.0 - i) / 127.0).log10(),
    };
    let low = v.floor();
    node(low) + (node(low + 1.0) - node(low)) * (v - low)
}

/// What the source `bits` (section 8.2) make of a controller at `x` of 0 to 1.
fn transform(bits: u16, x: f32) -> f32 {
    let (negative, bipolar) = (bits & 0x100 != 0, bits & 0x200 != 0);
    if bits >> 10 == 3 {
        let up = (x >= 0.5) != negative;
        return match (up, bipolar) {
            (true, _) => 1.0,
            (false, true) => -1.0,
            (false, false) => 0.0,
        };
    }
    let x = if negative { 1.0 - x } else { x };
    let curve = |x: f32| match bits >> 10 {
        1 => concave(127.0 * x),
        2 => 1.0 - concave(127.0 - 127.0 * x),
        _ => x,
    };
    match bipolar {
        false => curve(x),
        true if x > 0.5 => curve(2.0 * x - 1.0),
        true => -curve(1.0 - 2.0 * x),
    }
}

/// One side of a modulator.
#[derive(Clone, Copy)]
enum Input {
    Fixed(f32),
    /// The engine's controller and the source's bits.
    Moving(u16, u16),
}

/// `fixed`: the zone's `keynum` and `velocity`, below 0 for none.
fn input(bits: u16, fixed: [f32; 2]) -> Result<Input, &'static str> {
    let index = bits & 0x7f;
    if bits >> 10 > 3 {
        return Err("modulator source");
    }
    let of = |controller, value: f32| match value >= 0.0 {
        true => Input::Fixed(transform(bits, value / 128.0)),
        false => Input::Moving(controller, bits),
    };
    if bits & 0x80 != 0 {
        return match index {
            0 | 6 | 32..=63 | 98..=101 | 120.. => Err("modulator source"),
            cc => Ok(Input::Moving(cc, bits)),
        };
    }
    Ok(match index {
        0 => Input::Fixed(transform(bits, 1.0)),
        2 => of(VELOCITY, fixed[1]),
        3 => of(KEY, fixed[0]),
        10 => return Err("poly pressure"),
        // The engine hears the pressure as it is, and the wheel from -1 to 1.
        13 if bits & 0xf00 == 0 => Input::Moving(engine::PRESSURE, bits),
        14 if bits & 0xe00 == 0x200 => Input::Moving(engine::BEND, bits),
        13 | 14 => return Err("wheel or pressure curve"),
        16 => Input::Fixed(transform(bits, WHEEL_SEMITONES / 128.0)),
        127 => return Err("modulator link"),
        _ => return Err("modulator source"),
    })
}

/// Seconds, Hz or a sustain of 0 to 1, from the generator's own unit, with
/// FluidSynth's bounds: for the generators that are not linear in the engine.
fn engine_value(dest: usize, v: f32) -> f32 {
    let secs = |low: f32, high: f32| (v.clamp(low, high) / 1200.0).exp2();
    match dest {
        // A delay or hold at its default is none; so is an attack at the most
        // negative number.
        21 | 23 | 25 | 27 | 33 | 35 if v <= -12_000.0 => 0.0,
        26 | 34 if v <= -32_768.0 => 0.0,
        22 | 24 => 8.176 * secs(-16_000.0, 4500.0),
        21 | 23 | 25 | 27 | 33 | 35 => secs(-12_000.0, 5000.0),
        26 | 28 | 30 | 34 | 36 => secs(-12_000.0, 8000.0),
        38 => secs(-7200.0, 8000.0),
        29 => 1.0 - (v / 1000.0).clamp(0.0, 1.0),
        37 => 10.0f32.powf(-v.clamp(0.0, 1440.0) / 200.0),
        _ => v,
    }
}

/// Where a modulator on an [`engine_value`] generator goes.
fn timed_target(dest: usize) -> Option<Target> {
    let volume = [
        Target::EgDelay,
        Target::EgAttack,
        Target::EgHold,
        Target::EgDecay,
        Target::EgSustain,
        Target::EgRelease,
    ];
    Some(match dest {
        21 => Target::LfoDelay(MOD_LFO),
        22 => Target::LfoRate(MOD_LFO),
        23 => Target::LfoDelay(VIB_LFO),
        24 => Target::LfoRate(VIB_LFO),
        25..=30 => Target::ModEg(0, (dest - 25) as u8),
        33..=38 => volume[dest - 33],
        _ => return None,
    })
}

/// The LFO or envelope whose depth `dest` is, what it moves and the unit.
fn depth(dest: usize) -> Option<(Source, Target, f32)> {
    let (modulation, vibrato) = (Source::Lfo(MOD_LFO), Source::Lfo(VIB_LFO));
    Some(match dest {
        gen::MOD_LFO_TO_PITCH => (modulation, Target::Pitch, 1.0),
        gen::MOD_LFO_TO_CUTOFF => (modulation, Target::Cutoff(0), 1.0),
        gen::MOD_LFO_TO_VOLUME => (modulation, Target::Gain, 0.1),
        gen::VIB_LFO_TO_PITCH => (vibrato, Target::Pitch, 1.0),
        gen::MOD_ENV_TO_PITCH => (Source::Eg(0), Target::Pitch, 1.0),
        gen::MOD_ENV_TO_CUTOFF => (Source::Eg(0), Target::Cutoff(0), 1.0),
        _ => return None,
    })
}

/// A route from the controller `number`, gliding where a step would click.
fn route(number: u16, curve: Option<Arc<Curve>>, to: Target, amount: f32) -> Route {
    let stepped = number < 128 && matches!(to, Target::Gain | Target::Pan);
    Route {
        curve,
        smooth: if stepped { 0.03 } else { 0.0 },
        ..Route::new(number, to, amount)
    }
}

/// The zone's modulators: what is fixed goes into `values`, the rest into
/// routes.
fn modulate(
    zone: &Zone,
    values: &mut [f32],
    curves: &mut Curves,
    unplayed: &mut BTreeSet<&'static str>,
) -> Vec<Route> {
    let fixed = [gen::KEY, gen::VELOCITY].map(|g| zone.values[g] as f32);
    let mut moving = Vec::new();
    for &m in &zone.modulators {
        let Modulator {
            source,
            dest,
            amount,
            amount_source,
            transform: shape,
        } = m;
        // Nothing comes of velocity to cutoff as 2.01 wrote it (FluidSynth),
        // nor is the default CC 91 or 93 a send the file asks for.
        if amount == 0
            || (source, amount_source, dest) == (0x0102, 0x0C02, 8)
            || matches!(
                (source, dest, amount, amount_source),
                (0x00DB, 16, 200, 0) | (0x00DD, 15, 200, 0)
            )
        {
            continue;
        }
        let dest = usize::from(dest);
        let inputs = input(source, fixed).and_then(|a| Ok((a, input(amount_source, fixed)?)));
        let (a, b) = match inputs {
            _ if dest & 0x8000 != 0 => {
                unplayed.insert("modulator link");
                continue;
            }
            _ if !matches!(shape, 0 | 2) => {
                unplayed.insert("modulator transform");
                continue;
            }
            Ok(inputs) => inputs,
            Err(name) => {
                unplayed.insert(name);
                continue;
            }
        };
        // Transform 2 is the absolute value of the product.
        let abs = |v: f32| if shape == 2 { v.abs() } else { v };
        let mut amount = abs(amount as f32);
        // Fixed sides go into the amount; up to two move.
        let mut sides = [None; 2];
        let mut n = 0;
        for side in [a, b] {
            match side {
                Input::Fixed(v) => amount *= abs(v),
                Input::Moving(cc, bits) => {
                    sides[n] = Some((cc, bits));
                    n += 1;
                }
            }
        }
        match sides {
            [None, _] => {
                if let Some(v) = values.get_mut(dest) {
                    *v += amount;
                }
            }
            [Some(first), also] => moving.push((dest, amount, first, also, shape)),
        }
    }

    let mut routes = Vec::new();
    for (dest, amount, (cc, bits), also, shape) in moving {
        let abs = move |v: f32| if shape == 2 { v.abs() } else { v };
        let mut curve = |cc: u16, bits: u16| {
            let as_it_is = matches!(cc, engine::BEND | engine::PRESSURE);
            (!as_it_is).then(|| curves.make(|i| abs(transform(bits, i / 128.0))))
        };
        // The wheel's direction has no curve to live in.
        let wheel = |cc, bits: u16| cc == engine::BEND && bits & 0x100 != 0 && shape != 2;
        let amount = if wheel(cc, bits) != also.is_some_and(|a| wheel(a.0, a.1)) {
            -amount
        } else {
            amount
        };
        let linear = match dest {
            gen::ATTENUATION => Some((Target::Gain, -0.1)),
            gen::PAN => Some((Target::Pan, 1.0 / 500.0)),
            gen::COARSE_TUNE => Some((Target::Pitch, 100.0)),
            gen::FINE_TUNE => Some((Target::Pitch, 1.0)),
            gen::FILTER_CUTOFF => Some((Target::Cutoff(0), 1.0)),
            gen::FILTER_Q => Some((Target::Resonance(0), 0.1)),
            0 => Some((Target::Offset, 1.0)),
            4 => Some((Target::Offset, 32_768.0)),
            _ => None,
        };
        if let Some((to, unit)) = linear {
            let mut made = route(cc, curve(cc, bits), to, amount * unit);
            made.also = also.map(|(cc, bits)| (cc.into(), curve(cc, bits)));
            routes.push(made);
        } else if let (Some((from, to, unit)), None) = (depth(dest), also) {
            routes.push(Route {
                source: from,
                also: Some((cc.into(), curve(cc, bits))),
                ..Route::new(cc, to, amount * unit)
            });
        } else if let (Some(to), None, false) = (
            timed_target(dest),
            also,
            matches!(cc, engine::BEND | engine::PRESSURE),
        ) {
            let base = values[dest];
            let table = curves.make(|i| {
                let by = amount * abs(transform(bits, i / 128.0));
                engine_value(dest, base + by) - engine_value(dest, base)
            });
            routes.push(route(cc, Some(table), to, 1.0));
        } else {
            unplayed.insert(match dest {
                gen::CHORUS_SEND => "chorus send",
                gen::REVERB_SEND => "reverb send",
                _ => "modulator destination",
            });
        }
    }
    routes
}

/// The zone's region but for its sound's place in the set.
fn region_of(
    zone: &Zone,
    sample: &crate::Sample,
    curves: &mut Curves,
    unplayed: &mut BTreeSet<&'static str>,
) -> engine::Region {
    let mut values = zone.values.map(|v| v as f32);
    // FluidSynth, as E-mu's hardware: the generator counts for 0.4 of it.
    values[gen::ATTENUATION] *= 0.4;
    // The default modulators' CC 91 and 93 are no send the file asks for.
    if zone.values[gen::CHORUS_SEND] > 0 {
        unplayed.insert("chorus send");
    }
    if zone.values[gen::REVERB_SEND] > 0 {
        unplayed.insert("reverb send");
    }
    let mut routes = modulate(zone, &mut values, curves, unplayed);
    let v = |g: usize| values[g];

    let keynum = (zone.values[gen::KEY] >= 0).then(|| v(gen::KEY));
    // Keys per timecent of hold and decay, from key 60.
    for (stage, track) in [(27, 31), (28, 32), (35, 39), (36, 40)] {
        let (base, per_key) = (v(stage), v(track));
        let at = |key: f32| engine_value(stage, base + per_key * (60.0 - key));
        let Some(to) = timed_target(stage).filter(|_| per_key != 0.0) else {
            continue;
        };
        let fixed = at(keynum.unwrap_or(60.0)) - engine_value(stage, base);
        let table = match keynum {
            Some(_) => curves.make(|_| fixed),
            None => curves.make(|key| at(key) - engine_value(stage, base)),
        };
        routes.push(route(KEY, Some(table), to, 1.0));
    }

    for g in 0..59 {
        if let Some((source, to, unit)) = depth(g).filter(|_| v(g) != 0.0) {
            routes.push(Route {
                source,
                ..Route::new(0, to, v(g).clamp(-12_000.0, 12_000.0) * unit)
            });
        }
    }
    let used = |wanted: fn(&Source) -> bool| routes.iter().any(|r| wanted(&r.source));
    let lfo = |delay: usize, rate: usize| engine::Lfo {
        wave: engine::Wave::Triangle,
        delay: engine_value(delay, v(delay)),
        freq: engine_value(rate, v(rate)),
        ..engine::Lfo::default()
    };
    let lfos = if used(|s| matches!(s, Source::Lfo(_))) {
        vec![
            lfo(gen::MOD_LFO_DELAY, gen::MOD_LFO_RATE),
            lfo(gen::VIB_LFO_DELAY, gen::VIB_LFO_RATE),
        ]
    } else {
        Vec::new()
    };
    let stages = |first: usize| {
        let at = |i: usize| engine_value(first + i, v(first + i));
        engine::Stages {
            delay: at(0),
            attack: at(1),
            hold: at(2),
            decay: at(3),
            sustain: at(4),
            release: at(5),
        }
    };
    let mod_eg = used(|s| matches!(s, Source::Eg(_))).then(|| engine::Eg {
        stages: stages(gen::MOD_ENV),
        shapes: Some([ATTACK_SHAPE, 0.0, 0.0]),
        ..engine::Eg::default()
    });

    let (cutoff, q) = (
        v(gen::FILTER_CUTOFF).clamp(1500.0, 13_500.0),
        v(gen::FILTER_Q),
    );
    let filtered = cutoff < 13_500.0
        || q > 0.0
        || (routes.iter()).any(|r| matches!(r.to, Target::Cutoff(_) | Target::Resonance(_)));
    let filter = filtered.then(|| engine::Filter {
        cutoff: 8.176 * (cutoff / 1200.0).exp2(),
        resonance: q.clamp(0.0, 960.0) / 10.0,
        sf2: true,
        ..engine::Filter::default()
    });

    let root = match zone.values[gen::ROOT_KEY] {
        r @ 0..=127 => r as u8,
        _ => sample.original_key,
    };
    let scale = v(gen::SCALE_TUNING).clamp(0.0, 1200.0);
    let tune = 100.0 * v(gen::COARSE_TUNE)
        + v(gen::FINE_TUNE)
        + f32::from(sample.correction) * scale / 100.0
        + keynum.map_or(0.0, |k| scale * (k - f32::from(root)));
    let loop_mode = match (zone.values[gen::SAMPLE_MODES] & 3, zone.loop_frames) {
        (1, Some(_)) => engine::LoopMode::Continuous,
        (3, Some(_)) => engine::LoopMode::Sustain,
        _ => engine::LoopMode::NoLoop,
    };
    let (from, to) = zone.loop_frames.unwrap_or_default();
    let (low, high) = zone.velocities;
    let top = match high {
        127.. => 1.0,
        h => (f32::from(h + 1) / 127.0).next_down(),
    };
    let class = i64::from(zone.values[gen::EXCLUSIVE_CLASS]);
    let choke = engine::Region {
        group: class,
        off_by: Some(class),
        off_mode: engine::OffMode::Time(CHOKE_SECS),
        off_shape: CHOKE_SHAPE,
        spares_own_note: true,
        ..engine::Region::default()
    };
    engine::Region {
        sound: engine::Sound {
            index: 0,
            frames: zone.start.into()..zone.end.into(),
            loop_mode,
            loop_frames: from.into()..to.into(),
            loop_crossfade: 0.0,
        },
        keys: zone.keys.0..=zone.keys.1,
        velocity: f32::from(low) / 127.0..=top,
        sustain_lo: 64.0 / 127.0,
        amp: engine::Amp {
            gain_db: -v(gen::ATTENUATION).clamp(0.0, 1440.0) / 10.0,
            pan: (v(gen::PAN) / 500.0).clamp(-1.0, 1.0),
            // The velocity is a modulator's, a route.
            velocity_tracking: 0.0,
            ..engine::Amp::default()
        },
        pitch: engine::Pitch {
            key_center: root,
            key_track: if keynum.is_some() { 0.0 } else { scale },
            tune,
            // The wheel is a modulator's too.
            bend_up: 0.0,
            bend_down: 0.0,
            bend_smooth: 0.0,
        },
        eg: engine::Eg {
            stages: stages(gen::VOLUME_ENV),
            depth: DEPTH,
            ..engine::Eg::default()
        },
        filters: [filter, None],
        lfos,
        mod_egs: [mod_eg, None],
        routes,
        ..if class > 0 {
            choke
        } else {
            engine::Region::default()
        }
    }
}

/// `preset`'s regions for the engine; `sf2` is the file it came from.
pub fn regions(preset: &Preset, sf2: &Sf2) -> RegionSet {
    let mut sounds = Vec::new();
    let mut index = HashMap::new();
    let mut curves = Curves::default();
    let mut unsupported = BTreeMap::new();
    let mut made = Vec::with_capacity(preset.zones.len());
    for zone in &preset.zones {
        let Some(sample) = sf2.samples().get(zone.sample) else {
            continue;
        };
        let mut unplayed = BTreeSet::new();
        let mut region = region_of(zone, sample, &mut curves, &mut unplayed);
        region.sound.index = *index.entry(zone.sample).or_insert_with(|| {
            sounds.push(zone.sample);
            sounds.len() as u32 - 1
        });
        for name in unplayed {
            *unsupported.entry(name.to_string()).or_insert(0) += 1;
        }
        made.push(region);
    }
    RegionSet {
        regions: made,
        sounds,
        // MIDI's: volume 100, expression full, pan in the middle.
        controls: vec![(7, 100.0 / 127.0), (10, 64.0 / 127.0), (11, 1.0)],
        unsupported,
    }
}
