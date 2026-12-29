//! What moves by itself, read, written and made the engine's: the pitch and
//! filter envelopes (`pitcheg_*`, `fileg_*`), the numbered LFOs (`lfoN_*`)
//! and the EQ bands (`eqN_*`).

use crate::{
    add_cc_mod, number, numbered, whole, ModTarget, SfzRegion, Source, AMPEG_STAGES, CONTROLLERS,
};
use region_engine::{self as engine, Target, Wave};
use std::sync::Arc;

/// The envelopes' names, in the order of [`SfzRegion::mod_egs`].
pub(crate) const EGS: [&str; 2] = ["pitcheg", "fileg"];
/// What each of them moves.
const EG_TARGETS: [Target; 2] = [Target::Pitch, Target::Cutoff(0)];

/// One of `pitcheg_*` and `fileg_*`: seconds, the sustain in percent, the
/// depths in cents. `None` where the file says nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SfzEg {
    pub stages: [Option<f32>; 6],
    pub vel2: [f32; 6],
    pub depth: f32,
    pub vel2depth: f32,
}

/// The LFO `lfoN_*` of number `n`: its own values, and what it moves by a
/// depth no controller is in.
#[derive(Debug, Clone, PartialEq)]
pub struct SfzLfoN {
    pub n: u16,
    pub lfo: engine::Lfo,
    pub depths: Vec<(LfoDest, f32)>,
}

impl SfzLfoN {
    fn new(n: u16) -> Self {
        SfzLfoN {
            n,
            // sfizz's wave for a numbered one.
            lfo: engine::Lfo {
                wave: Wave::Triangle,
                ..engine::Lfo::default()
            },
            depths: Vec::new(),
        }
    }
}

/// What a numbered LFO moves, in the units of the opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LfoDest {
    Pitch,
    Volume,
    Pan,
    Width,
    Cutoff(u8),
    Resonance(u8),
    EqGain(u8),
    EqFreq(u8),
    EqBw(u8),
    /// `lfoN_freq_lfoM`: the rate of LFO `M`, Hz.
    Rate(u16),
}

/// What a controller's amount of a numbered LFO is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LfoParam {
    Freq,
    Delay,
    Fade,
    Phase,
    Depth(LfoDest),
}

const PERCENT: f32 = 0.01;

/// Every destination but the other LFO's rate: its name, what the engine
/// moves and what one unit is there.
const DESTS: [(&str, LfoDest, Target, f32); 17] = [
    ("pitch", LfoDest::Pitch, Target::Pitch, 1.0),
    ("volume", LfoDest::Volume, Target::Gain, 1.0),
    ("pan", LfoDest::Pan, Target::Pan, PERCENT),
    ("width", LfoDest::Width, Target::Width, PERCENT),
    ("cutoff", LfoDest::Cutoff(0), Target::Cutoff(0), 1.0),
    ("cutoff2", LfoDest::Cutoff(1), Target::Cutoff(1), 1.0),
    (
        "resonance",
        LfoDest::Resonance(0),
        Target::Resonance(0),
        1.0,
    ),
    (
        "resonance2",
        LfoDest::Resonance(1),
        Target::Resonance(1),
        1.0,
    ),
    ("eq1gain", LfoDest::EqGain(0), Target::EqGain(0), 1.0),
    ("eq2gain", LfoDest::EqGain(1), Target::EqGain(1), 1.0),
    ("eq3gain", LfoDest::EqGain(2), Target::EqGain(2), 1.0),
    ("eq1freq", LfoDest::EqFreq(0), Target::EqFreq(0), 1.0),
    ("eq2freq", LfoDest::EqFreq(1), Target::EqFreq(1), 1.0),
    ("eq3freq", LfoDest::EqFreq(2), Target::EqFreq(2), 1.0),
    ("eq1bw", LfoDest::EqBw(0), Target::EqBw(0), 1.0),
    ("eq2bw", LfoDest::EqBw(1), Target::EqBw(1), 1.0),
    ("eq3bw", LfoDest::EqBw(2), Target::EqBw(2), 1.0),
];

/// `lfoN_wave`'s numbers.
const WAVES: [(u8, Wave); 9] = [
    (0, Wave::Triangle),
    (1, Wave::Sine),
    (2, Wave::Pulse75),
    (3, Wave::Square),
    (4, Wave::Pulse25),
    (5, Wave::Pulse12),
    (6, Wave::Ramp),
    (7, Wave::Saw),
    (12, Wave::SampleHold),
];

/// `rest` of an `lfoN_` name as a destination.
fn dest_of(rest: &str) -> Option<LfoDest> {
    if let Some(m) = numbered(rest, "freq_lfo") {
        return u16::try_from(m).ok().map(LfoDest::Rate);
    }
    DESTS.iter().find(|d| d.0 == rest).map(|d| d.1)
}

fn dest_name(dest: LfoDest) -> String {
    match dest {
        LfoDest::Rate(m) => format!("freq_lfo{m}"),
        dest => {
            let found = DESTS.iter().find(|d| d.1 == dest);
            found.map_or_else(String::new, |d| d.0.to_string())
        }
    }
}

/// The name a controller's amount of LFO `n` is written under.
pub(crate) fn lfo_target_name(n: u16, param: LfoParam) -> String {
    let rest = match param {
        LfoParam::Freq => "freq".to_string(),
        LfoParam::Delay => "delay".to_string(),
        LfoParam::Fade => "fade".to_string(),
        LfoParam::Phase => "phase".to_string(),
        LfoParam::Depth(dest) => dest_name(dest),
    };
    format!("lfo{n}_{rest}")
}

/// Applies an envelope or numbered LFO opcode; `false` for any other.
pub(crate) fn apply(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    apply_eg(r, k, v) || apply_lfo(r, k, v)
}

fn apply_eg(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    let Some((name, rest)) = k.split_once('_') else {
        return false;
    };
    let Some(i) = EGS.iter().position(|e| *e == name) else {
        return false;
    };
    let eg = &mut r.mod_egs[i];
    let stage = |name: &str| AMPEG_STAGES.iter().position(|s| *s == name);
    let value = number(v);
    if let Some(s) = stage(rest) {
        eg.stages[s] = value;
    } else if let Some(s) = rest.strip_prefix("vel2").and_then(stage) {
        eg.vel2[s] = value.unwrap_or(0.0);
    } else if rest == "depth" {
        eg.depth = value.unwrap_or(0.0).clamp(-12_000.0, 12_000.0);
    } else if rest == "vel2depth" || rest == "veltodepth" {
        eg.vel2depth = value.unwrap_or(0.0).clamp(-12_000.0, 12_000.0);
    } else {
        return false;
    }
    true
}

/// `lfo01_freq_oncc112` is 1, `freq_oncc112`.
fn split_lfo(k: &str) -> Option<(u16, &str)> {
    let (head, rest) = k.split_once('_')?;
    Some((u16::try_from(numbered(head, "lfo")?).ok()?, rest))
}

fn apply_lfo(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    let Some((n, rest)) = split_lfo(k) else {
        return false;
    };
    // `lfo1_cutoff1` is the first filter's.
    let rest = rest.replacen("cutoff1", "cutoff", 1);
    let rest = rest.replacen("resonance1", "resonance", 1);
    let shaped = ["_oncc", "_curvecc", "_smoothcc", "_stepcc", "cc"]
        .iter()
        .find_map(|mark| {
            let (param, cc) = rest.rsplit_once(mark)?;
            let cc: u32 = cc.parse().ok()?;
            let kind = if *mark == "cc" { "oncc" } else { &mark[1..] };
            Some((param, kind, cc))
        });
    if let Some((name, kind, cc)) = shaped {
        let param = match name {
            "freq" => LfoParam::Freq,
            "delay" => LfoParam::Delay,
            "fade" => LfoParam::Fade,
            "phase" => LfoParam::Phase,
            _ => match dest_of(name) {
                Some(dest) => LfoParam::Depth(dest),
                None => return false,
            },
        };
        if cc < CONTROLLERS {
            add_cc_mod(r, ModTarget::Lfo(n, param), kind, cc as u16, v);
        }
        return true;
    }
    let dest = dest_of(&rest);
    let wave = WAVES.iter().find(|w| Some(w.0) == whole::<u8>(v));
    let plain = [
        "freq", "delay", "fade", "phase", "ratio", "scale", "offset", "wave",
    ];
    // A wave of another number is named, not guessed.
    if (dest.is_none() && !plain.contains(&rest.as_str())) || (rest == "wave" && wave.is_none()) {
        return false;
    }
    let found = r.lfo_n.iter().position(|l| l.n == n);
    let i = found.unwrap_or_else(|| {
        r.lfo_n.push(SfzLfoN::new(n));
        r.lfo_n.len() - 1
    });
    let entry = &mut r.lfo_n[i];
    let value = number(v).unwrap_or(0.0);
    match (rest.as_str(), dest) {
        (_, Some(dest)) => {
            entry.depths.retain(|d| d.0 != dest);
            entry.depths.push((dest, value));
        }
        ("freq", _) => entry.lfo.freq = value,
        ("delay", _) => entry.lfo.delay = value.max(0.0),
        ("fade", _) => entry.lfo.fade = value.max(0.0),
        ("phase", _) => entry.lfo.phase = value,
        ("ratio", _) => entry.lfo.ratio = value,
        ("scale", _) => entry.lfo.scale = value,
        ("offset", _) => entry.lfo.offset = value,
        _ => entry.lfo.wave = wave.map_or(Wave::Triangle, |w| w.1),
    }
    true
}

/// The opcodes of the envelopes and numbered LFOs, for the writer.
pub(crate) fn opcodes(r: &SfzRegion) -> Vec<(String, f32)> {
    let mut out = Vec::new();
    for (name, eg) in EGS.iter().zip(&r.mod_egs) {
        for (stage, value) in AMPEG_STAGES.iter().zip(eg.stages) {
            out.extend(value.map(|v| (format!("{name}_{stage}"), v)));
        }
        for (stage, value) in AMPEG_STAGES.iter().zip(eg.vel2) {
            out.extend((value != 0.0).then(|| (format!("{name}_vel2{stage}"), value)));
        }
        for (what, value) in [("depth", eg.depth), ("vel2depth", eg.vel2depth)] {
            out.extend((value != 0.0).then(|| (format!("{name}_{what}"), value)));
        }
    }
    for entry in &r.lfo_n {
        let (n, l) = (entry.n, entry.lfo);
        let d = SfzLfoN::new(n).lfo;
        // Always, so that an LFO of defaults only is read back.
        let wave = WAVES.iter().find(|w| w.1 == l.wave).map_or(0, |w| w.0);
        out.push((format!("lfo{n}_wave"), f32::from(wave)));
        for (what, value, default) in [
            ("freq", l.freq, d.freq),
            ("delay", l.delay, d.delay),
            ("fade", l.fade, d.fade),
            ("phase", l.phase, d.phase),
            ("ratio", l.ratio, d.ratio),
            ("scale", l.scale, d.scale),
            ("offset", l.offset, d.offset),
        ] {
            out.extend((value != default).then(|| (format!("lfo{n}_{what}"), value)));
        }
        for &(dest, value) in &entry.depths {
            out.push((format!("lfo{n}_{}", dest_name(dest)), value));
        }
    }
    out
}

/// Whether anything gives band `i` of `r` a gain.
fn band_sounds(r: &SfzRegion, i: usize) -> bool {
    let dest = LfoDest::EqGain(i as u8);
    let moves = |m: &crate::Modulation| {
        m.amount.is_some_and(|a| a != 0.0) && matches!(m.target, ModTarget::EqGain(b) if b == i)
            || matches!(m.target, ModTarget::Lfo(_, LfoParam::Depth(d)) if d == dest)
    };
    r.eq[i].gain != 0.0
        || r.eq[i].vel2gain != 0.0
        || r.mods.iter().any(moves)
        || r.lfo_n.iter().any(|l| l.depths.iter().any(|d| d.0 == dest))
}

/// Gives `region` the EQ bands of `r` that do something.
pub(crate) fn add_eq(r: &SfzRegion, region: &mut engine::Region) {
    region.eq = std::array::from_fn(|i| {
        let eq = r.eq[i];
        band_sounds(r, i).then_some(engine::EqBand {
            freq: eq.freq,
            bw: eq.bw,
            gain: eq.gain,
            vel2freq: eq.vel2freq,
            vel2gain: eq.vel2gain,
        })
    });
}

/// Gives `region` the envelopes of `r` that move something, with their depths
/// (those by controller are the region's other routes').
pub(crate) fn add_egs(r: &SfzRegion, region: &mut engine::Region) {
    for (i, eg) in r.mod_egs.iter().enumerate() {
        let by_controller = r.mods.iter().any(|m| {
            m.target == ModTarget::EgDepth(i) && m.amount.is_some_and(|amount| amount != 0.0)
        });
        let idle = eg.depth == 0.0 && eg.vel2depth == 0.0 && !by_controller;
        // The filter envelope without a filter moves nothing.
        if idle || (i == 1 && region.filters[0].is_none()) {
            continue;
        }
        let at = |stages: [f32; 6]| engine::Stages {
            delay: stages[0],
            attack: stages[1],
            hold: stages[2],
            decay: stages[3],
            sustain: stages[4] * PERCENT,
            release: stages[5],
        };
        let unsaid = [0.0, 0.0, 0.0, 0.0, 100.0, 0.0];
        region.mod_egs[i] = Some(engine::Eg {
            stages: at(std::array::from_fn(|s| eg.stages[s].unwrap_or(unsaid[s]))),
            velocity: at(eg.vel2),
            depth: engine::SFZ_EG_DEPTH,
            dynamic: false,
            shapes: None,
        });
        let route = |amount| engine::Route {
            source: engine::Source::Eg(i as u8),
            ..engine::Route::new(0, EG_TARGETS[i], amount)
        };
        if eg.depth != 0.0 {
            region.routes.push(route(eg.depth));
        }
        if eg.vel2depth != 0.0 {
            region.routes.push(engine::Route {
                also: Some((engine::Source::Note(0), None)),
                ..route(eg.vel2depth)
            });
        }
    }
}

/// The route of a controller's amount of envelope `i`'s depth.
pub(crate) fn eg_depth_route(
    i: usize,
    cc: u16,
    curve: Option<Arc<engine::Curve>>,
    amount: f32,
) -> engine::Route {
    engine::Route {
        source: engine::Source::Eg(i as u8),
        also: Some((cc.into(), curve)),
        ..engine::Route::new(cc, EG_TARGETS[i], amount)
    }
}

/// Gives `region` the numbered LFOs of `r` that move something, after those
/// it has, with every route of theirs. `curve_of` gives a curve by its index;
/// what is not played is put into `unplayed`.
pub(crate) fn add_lfos(
    r: &SfzRegion,
    region: &mut engine::Region,
    mut curve_of: impl FnMut(u32) -> Option<Arc<engine::Curve>>,
    unplayed: &mut std::collections::BTreeSet<String>,
) {
    let by_cc = || {
        r.mods.iter().filter_map(|m| match (m.target, m.amount) {
            (ModTarget::Lfo(n, param), Some(amount)) => Some((n, param, amount, m)),
            _ => None,
        })
    };
    let mut moving: Vec<u16> = r
        .lfo_n
        .iter()
        .filter(|l| l.depths.iter().any(|d| d.1 != 0.0))
        .map(|l| l.n)
        .chain(by_cc().filter_map(|(n, param, amount, _)| {
            (matches!(param, LfoParam::Depth(_)) && amount != 0.0).then_some(n)
        }))
        .collect();
    moving.sort_unstable();
    moving.dedup();
    let first = region.lfos.len();
    if first + moving.len() > engine::MAX_LFOS {
        unplayed.insert("lfoN_freq".to_string());
        moving.truncate(engine::MAX_LFOS - first);
    }
    let place = |n: u16| moving.binary_search(&n).ok().map(|i| (first + i) as u8);
    let target = |dest: LfoDest| match dest {
        LfoDest::Rate(m) => place(m).map(|k| (Target::LfoRate(k), 1.0)),
        dest => DESTS.iter().find(|d| d.1 == dest).map(|d| (d.2, d.3)),
    };
    for &n in &moving {
        let entry = r.lfo_n.iter().find(|l| l.n == n);
        let entry = entry.cloned().unwrap_or_else(|| SfzLfoN::new(n));
        region.lfos.push(entry.lfo);
        let k = (region.lfos.len() - 1) as u8;
        for (dest, amount) in entry.depths {
            if let Some((to, unit)) = target(dest).filter(|_| amount != 0.0) {
                region.routes.push(engine::Route {
                    source: engine::Source::Lfo(k),
                    ..engine::Route::new(0, to, amount * unit)
                });
            }
        }
    }
    for (n, param, amount, m) in by_cc() {
        let (Some(k), Source::Cc(cc)) = (place(n), m.source) else {
            continue;
        };
        let curve = curve_of(m.curve);
        let to = match param {
            LfoParam::Freq => Target::LfoRate(k),
            LfoParam::Delay => Target::LfoDelay(k),
            LfoParam::Fade => Target::LfoFade(k),
            LfoParam::Phase => Target::LfoPhase(k),
            LfoParam::Depth(dest) => {
                if let Some((to, unit)) = target(dest) {
                    region.routes.push(engine::Route {
                        source: engine::Source::Lfo(k),
                        also: Some((cc.into(), curve)),
                        ..engine::Route::new(cc, to, amount * unit)
                    });
                    // The LFO is not glided or stepped with it.
                    let name = lfo_target_name(n, param);
                    for (by, how) in [(m.smooth, "smooth"), (m.step, "step")] {
                        let said = by.is_some_and(|by| by > 0.0);
                        let said = said.then(|| format!("{name}_{how}cc{cc}"));
                        unplayed.extend(said.map(|name| crate::normalized(&name)));
                    }
                }
                continue;
            }
        };
        region.routes.push(engine::Route {
            curve,
            step: m.step.unwrap_or(0.0).max(0.0),
            smooth: m.smooth.unwrap_or(0.0).max(0.0) * crate::regions::SMOOTH_SECS,
            ..engine::Route::new(cc, to, amount)
        });
    }
}
