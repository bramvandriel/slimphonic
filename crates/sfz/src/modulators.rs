//! What moves by itself, read, written and made the engine's: the pitch and
//! filter envelopes (`pitcheg_*`, `fileg_*`), the numbered LFOs (`lfoN_*`)
//! and the EQ bands (`eqN_*`).

use crate::opcodes::VELOCITY_CC;
use crate::regions::{depth_by_cc, destination, unshaped, SMOOTH_SECS};
use crate::{
    add_cc_mod, number, numbered, whole, ModTarget, SfzRegion, Source, AMPEG_STAGES, CC_TARGETS,
    CONTROLLERS,
};
use region_engine::{self as engine, Target, Wave};
use std::collections::BTreeSet;
use std::sync::Arc;

/// The envelopes' names, in the order of [`SfzRegion::mod_egs`].
pub(crate) const EGS: [&str; 2] = ["pitcheg", "fileg"];
/// What each of them moves.
pub(crate) const EG_TARGETS: [Target; 2] = [Target::Pitch, Target::Cutoff(0)];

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
    pub depths: Vec<(LfoParam, f32)>,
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

/// What of a numbered LFO an amount is, in the units of the opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LfoParam {
    Freq,
    Delay,
    Fade,
    Phase,
    /// `lfoN_freq_lfoM`: how far it moves the rate of LFO `M`, Hz.
    Rate(u16),
    /// How far it moves what this row of the modulations' table names.
    Depth(usize),
}

/// A plain value of a numbered LFO: its name, what a controller's amount of it
/// is where one may move it, and its place.
type Field = (
    &'static str,
    Option<LfoParam>,
    fn(&mut engine::Lfo) -> &mut f32,
);

const FIELDS: [Field; 7] = [
    ("freq", Some(LfoParam::Freq), |l| &mut l.freq),
    ("delay", Some(LfoParam::Delay), |l| &mut l.delay),
    ("fade", Some(LfoParam::Fade), |l| &mut l.fade),
    ("phase", Some(LfoParam::Phase), |l| &mut l.phase),
    ("ratio", None, |l| &mut l.ratio),
    ("scale", None, |l| &mut l.scale),
    ("offset", None, |l| &mut l.offset),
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

/// Whether an LFO may move `target`: not what is read at a voice's birth.
fn lfo_moves(target: ModTarget) -> bool {
    use ModTarget as T;
    let at_birth = matches!(target, T::Offset | T::Delay | T::Ampeg(_) | T::Veltrack);
    destination(target).is_some() && !at_birth
}

/// `rest` of an `lfoN_` name as what its depth moves.
fn dest_of(rest: &str) -> Option<LfoParam> {
    if let Some(m) = numbered(rest, "freq_lfo") {
        return u16::try_from(m).ok().map(LfoParam::Rate);
    }
    // `eq1gain` is the table's `eq1_gain`.
    let spelled = match rest.split_at_checked(3) {
        Some((band, what)) if band.starts_with("eq") => format!("{band}_{what}"),
        _ => rest.to_string(),
    };
    let row = CC_TARGETS
        .iter()
        .position(|(name, target)| *name == spelled && lfo_moves(*target));
    row.map(LfoParam::Depth)
}

fn param_name(param: LfoParam) -> String {
    match param {
        LfoParam::Rate(m) => format!("freq_lfo{m}"),
        LfoParam::Depth(row) => CC_TARGETS[row].0.replace('_', ""),
        field => {
            let found = FIELDS.iter().find(|f| f.1 == Some(field));
            found.map_or_else(String::new, |f| f.0.to_string())
        }
    }
}

/// The name a controller's amount of LFO `n` is written under.
pub(crate) fn lfo_target_name(n: u16, param: LfoParam) -> String {
    format!("lfo{n}_{}", param_name(param))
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
        let field = FIELDS.iter().find(|f| f.0 == name).and_then(|f| f.1);
        let Some(param) = field.or_else(|| dest_of(name)) else {
            return false;
        };
        if cc < CONTROLLERS {
            add_cc_mod(r, ModTarget::Lfo(n, param), kind, cc as u16, v);
        }
        return true;
    }
    let field = FIELDS.iter().find(|f| f.0 == rest);
    let dest = dest_of(&rest);
    // A wave of another number is named, not guessed.
    let wave = WAVES.iter().find(|w| Some(w.0) == whole::<u8>(v));
    let wave = wave.filter(|_| rest == "wave");
    if field.is_none() && dest.is_none() && wave.is_none() {
        return false;
    }
    let found = r.lfo_n.iter().position(|l| l.n == n);
    let i = found.unwrap_or_else(|| {
        r.lfo_n.push(SfzLfoN::new(n));
        r.lfo_n.len() - 1
    });
    let entry = &mut r.lfo_n[i];
    let value = number(v).unwrap_or(0.0);
    if let Some(dest) = dest {
        entry.depths.retain(|d| d.0 != dest);
        entry.depths.push((dest, value));
    } else if let Some(field) = field {
        *field.2(&mut entry.lfo) = value;
    } else if let Some(wave) = wave {
        entry.lfo.wave = wave.1;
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
        let (n, mut l) = (entry.n, entry.lfo);
        let mut d = SfzLfoN::new(n).lfo;
        // Always, so that an LFO of defaults only is read back.
        let wave = WAVES.iter().find(|w| w.1 == l.wave).map_or(0, |w| w.0);
        out.push((format!("lfo{n}_wave"), f32::from(wave)));
        for (what, _, place) in FIELDS {
            let value = *place(&mut l);
            out.extend((value != *place(&mut d)).then(|| (format!("lfo{n}_{what}"), value)));
        }
        for &(dest, value) in &entry.depths {
            out.push((lfo_target_name(n, dest), value));
        }
    }
    out
}

/// Whether anything gives band `i` of `r` a gain.
fn band_sounds(r: &SfzRegion, i: usize) -> bool {
    let gain = |target: ModTarget| matches!(target, ModTarget::EqGain(b) if b == i);
    let by_lfo = |param: LfoParam| matches!(param, LfoParam::Depth(row) if gain(CC_TARGETS[row].1));
    let moves = |m: &crate::Modulation| {
        let lfo = matches!(m.target, ModTarget::Lfo(_, param) if by_lfo(param));
        m.amount.is_some_and(|a| a != 0.0) && (gain(m.target) || lfo)
    };
    r.eq[i].gain != 0.0
        || r.eq[i].vel2gain != 0.0
        || r.mods.iter().any(moves)
        || r.lfo_n.iter().any(|l| l.depths.iter().any(|d| by_lfo(d.0)))
}

/// Gives `region` the EQ bands of `r` that do something.
pub(crate) fn add_eq(r: &SfzRegion, region: &mut engine::Region) {
    for (i, eq) in r.eq.iter().enumerate() {
        if !band_sounds(r, i) {
            continue;
        }
        region.eq[i] = Some(engine::Filter {
            kind: engine::FilterKind::Peaking,
            cutoff: eq.freq,
            resonance: eq.bw,
            gain: eq.gain,
            ..engine::Filter::default()
        });
        let band = i as u8;
        for (to, amount) in [
            (Target::EqGain(band), eq.vel2gain),
            (Target::EqFreq(band), eq.vel2freq),
        ] {
            if amount != 0.0 {
                let route = engine::Route::new(VELOCITY_CC, to, amount);
                region.routes.push(route);
            }
        }
    }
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
            sustain: stages[4] * 0.01,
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

/// Gives `region` the numbered LFOs of `r` that move something, after those
/// it has, with every route of theirs. `curve_of` gives a curve by its index;
/// what is not played is put into `unplayed`.
pub(crate) fn add_lfos(
    r: &SfzRegion,
    region: &mut engine::Region,
    mut curve_of: impl FnMut(u32) -> Option<Arc<engine::Curve>>,
    unplayed: &mut BTreeSet<String>,
) {
    let by_cc = || {
        r.mods.iter().filter_map(|m| match (m.target, m.amount) {
            (ModTarget::Lfo(n, param), Some(amount)) => Some((n, param, amount, m)),
            _ => None,
        })
    };
    let depth = |param| matches!(param, LfoParam::Depth(_) | LfoParam::Rate(_));
    let mut moving: Vec<u16> = r
        .lfo_n
        .iter()
        .filter(|l| l.depths.iter().any(|d| d.1 != 0.0))
        .map(|l| l.n)
        .chain(
            by_cc()
                .filter_map(|(n, param, amount, _)| (depth(param) && amount != 0.0).then_some(n)),
        )
        .collect();
    moving.sort_unstable();
    moving.dedup();
    let first = region.lfos.len();
    if first + moving.len() > engine::MAX_LFOS {
        unplayed.insert("lfoN_freq".to_string());
        moving.truncate(engine::MAX_LFOS - first);
    }
    let place = |n: u16| moving.binary_search(&n).ok().map(|i| (first + i) as u8);
    let target = |dest: LfoParam| match dest {
        LfoParam::Rate(m) => place(m).map(|k| (Target::LfoRate(k), 1.0)),
        LfoParam::Depth(row) => destination(CC_TARGETS[row].1),
        _ => None,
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
            // These three are read at a voice's birth only: a phase, say,
            // moved under a note would jump.
            LfoParam::Delay => Target::LfoDelay(k),
            LfoParam::Fade => Target::LfoFade(k),
            LfoParam::Phase => Target::LfoPhase(k),
            dest => {
                if let Some((to, unit)) = target(dest) {
                    let what = (to, amount * unit);
                    let source = engine::Source::Lfo(k);
                    depth_by_cc(region, unplayed, m, source, what, curve);
                }
                continue;
            }
        };
        if param != LfoParam::Freq {
            unshaped(unplayed, m, None, m.step);
        }
        region.routes.push(engine::Route {
            curve,
            step: m.step.unwrap_or(0.0).max(0.0),
            smooth: m.smooth.unwrap_or(0.0).max(0.0) * SMOOTH_SECS,
            ..engine::Route::new(cc, to, amount)
        });
    }
}
