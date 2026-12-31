//! Opcode spellings, and the opcodes that decide when and how a voice plays:
//! loops, bend, key switches, controller and bend conditions, pedals, LFOs.

use crate::{number, numbered, parse_key, whole, CcRange, LoopMode, SfzFade, SfzRegion};
use region_engine::CONTROLLERS;

/// Whole names sfizz reads as another.
const ALIASES: [(&str, &str); 13] = [
    ("loopmode", "loop_mode"),
    ("loopstart", "loop_start"),
    ("loopend", "loop_end"),
    ("offby", "off_by"),
    ("offmode", "off_mode"),
    ("bendup", "bend_up"),
    ("benddown", "bend_down"),
    ("bendstep", "bend_step"),
    ("filtype", "fil_type"),
    ("polyphony_group", "group"),
    ("gain_random", "amp_random"),
    ("gain", "volume"),
    ("tune", "pitch"),
];

/// Beginnings of names sfizz reads as another, the first filter's index among
/// them.
const PREFIXES: [(&str, &str); 12] = [
    ("gain_", "volume_"),
    ("tune_", "pitch_"),
    ("cutoff1", "cutoff"),
    ("resonance1", "resonance"),
    ("fil1_", "fil_"),
    ("start_locc", "on_locc"),
    ("start_hicc", "on_hicc"),
    ("start_lohdcc", "on_lohdcc"),
    ("start_hihdcc", "on_hihdcc"),
    ("lorealcc", "lohdcc"),
    ("hirealcc", "hihdcc"),
    ("on_lorealcc", "on_lohdcc"),
];

/// The families whose SFZ 1 names leave out `_on`: `ampeg_attackcc4`.
const V1_FAMILIES: [&str; 7] = [
    "ampeg_",
    "fileg_",
    "pitcheg_",
    "amplfo_",
    "fillfo_",
    "pitchlfo_",
    "eq",
];

/// A region opcode's name in the one spelling the parser matches.
pub(crate) fn canonicalize(k: &mut String) {
    if let Some((_, name)) = ALIASES.iter().find(|(alias, _)| *alias == k.as_str()) {
        *k = name.to_string();
    } else if let Some((alias, name)) = PREFIXES.iter().find(|(a, _)| k.starts_with(a)) {
        k.replace_range(..alias.len(), name);
    }
    let stem = k.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if stem == k.len() || !k[..stem].ends_with("cc") {
        return;
    }
    let before = &k[..stem - 2];
    if before.ends_with('_') {
        k.insert_str(stem - 2, "on");
    } else if V1_FAMILIES.iter().any(|f| before.starts_with(f))
        && !["_on", "_curve", "_smooth", "_step"]
            .iter()
            .any(|end| before.ends_with(end))
    {
        k.insert_str(stem - 2, "_on");
    }
}

/// The LFOs' names, in the order of [`SfzRegion::lfos`].
pub(crate) const LFOS: [&str; 3] = ["amplfo", "pitchlfo", "fillfo"];

/// `loop_mode`'s values.
pub(crate) const LOOP_MODES: [(&str, LoopMode); 4] = [
    ("no_loop", LoopMode::NoLoop),
    ("one_shot", LoopMode::OneShot),
    ("loop_continuous", LoopMode::Continuous),
    ("loop_sustain", LoopMode::Sustain),
];

/// Applies one of this file's opcodes; `false` for any other.
pub(crate) fn apply(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    let f = || number(v);
    let on = |v: &str| v != "off" && v != "0";
    match k {
        "loop_mode" => r.loop_mode = LOOP_MODES.iter().find(|(n, _)| *n == v).map(|m| m.1),
        "loop_start" => r.loop_start = whole(v),
        "loop_end" => r.loop_end = whole(v),
        "loop_crossfade" => r.loop_crossfade = f().unwrap_or(0.0).max(0.0),
        "bend_up" => r.bend_up = f().unwrap_or(200.0),
        "bend_down" => r.bend_down = f().unwrap_or(-200.0),
        "bend_smooth" => r.bend_smooth = f().unwrap_or(0.0).max(0.0),
        "lobend" => r.lobend = f(),
        "hibend" => r.hibend = f(),
        "lochanaft" => r.lochanaft = f(),
        "hichanaft" => r.hichanaft = f(),
        "lopolyaft" => r.lopolyaft = f(),
        "hipolyaft" => r.hipolyaft = f(),
        "loprog" => r.loprog = whole(v).unwrap_or(0),
        "hiprog" => r.hiprog = whole(v).unwrap_or(127),
        "sw_lolast" => r.sw_lolast = parse_key(v),
        "sw_hilast" => r.sw_hilast = parse_key(v),
        "sw_lokey" => r.sw_lokey = parse_key(v),
        "sw_hikey" => r.sw_hikey = parse_key(v),
        "sw_down" => r.sw_down = parse_key(v),
        "sw_previous" => r.sw_previous = parse_key(v),
        "sw_vel" => r.sw_vel_previous = v == "previous",
        "sw_label" => r.sw_label = Some(v.to_string()),
        "sustain_cc" => {
            let cc = whole::<u16>(v).filter(|&cc| usize::from(cc) < CONTROLLERS);
            r.sustain_cc = cc.unwrap_or(64);
        }
        "sustain_lo" => r.sustain_lo = f().unwrap_or(1.0),
        "sustain_sw" => r.sustain_sw = on(v),
        "sostenuto_sw" => r.sostenuto_sw = on(v),
        "note_selfmask" => r.note_selfmask = on(v),
        "off_shape" => r.off_shape = f(),
        "ampeg_dynamic" => r.ampeg_dynamic = on(v),
        "rt_decay" => r.rt_decay = f().unwrap_or(0.0).max(0.0),
        _ => return apply_lfo(r, k, v) || apply_cc_range(r, k, v) || apply_fade(r, k, v),
    }
    true
}

fn apply_lfo(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    let Some((name, rest)) = k.split_once('_') else {
        return false;
    };
    let Some(i) = LFOS.iter().position(|l| *l == name) else {
        return false;
    };
    let lfo = &mut r.lfos[i];
    let value = number(v).unwrap_or(0.0);
    match rest {
        "freq" => lfo.freq = value,
        "depth" => lfo.depth = value,
        "delay" => lfo.delay = value.max(0.0),
        "fade" => lfo.fade = value.max(0.0),
        _ => return false,
    }
    true
}

pub(crate) use region_engine::{KEY_CC, VELOCITY_CC};
/// The curve opcodes, in the order of [`SfzRegion::fade_gain`].
pub(crate) const FADE_CURVES: [&str; 3] = ["xf_cccurve", "xf_velcurve", "xf_keycurve"];

/// `xfin_lovel` and the rest of the crossfades.
fn apply_fade(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    if let Some(i) = FADE_CURVES.iter().position(|c| *c == k) {
        r.fade_gain[i] = v == "gain";
        return true;
    }
    let (out, rest) = match (k.strip_prefix("xfin_"), k.strip_prefix("xfout_")) {
        (Some(rest), _) => (false, rest),
        (_, Some(rest)) => (true, rest),
        _ => return false,
    };
    let (low, by) = match (rest.strip_prefix("lo"), rest.strip_prefix("hi")) {
        (Some(by), _) => (true, by),
        (_, Some(by)) => (false, by),
        _ => return false,
    };
    let (cc, value) = match by {
        "vel" => (u32::from(VELOCITY_CC), number(v)),
        "key" => (u32::from(KEY_CC), parse_key(v).map(|k| k as f32)),
        _ => match numbered(by, "cc") {
            Some(cc) => (cc, number(v)),
            None => return false,
        },
    };
    let (true, Some(value)) = ((cc as usize) < CONTROLLERS, value) else {
        return true;
    };
    let cc = cc as u16;
    let found = r.fades.iter().position(|f| f.cc == cc && f.out == out);
    let i = found.unwrap_or_else(|| {
        let at = if out { 127.0 } else { 0.0 };
        r.fades.push(SfzFade {
            cc,
            out,
            lo: at,
            hi: at,
        });
        r.fades.len() - 1
    });
    let value = value.clamp(0.0, 127.0);
    if low {
        r.fades[i].lo = value;
    } else {
        r.fades[i].hi = value;
    }
    true
}

/// `loccN` and the rest of the controller ranges, `on_` ones included; an
/// `hd` value is 0 to 1.
fn apply_cc_range(r: &mut SfzRegion, k: &str, v: &str) -> bool {
    let (list, name) = match k.strip_prefix("on_") {
        Some(name) => (&mut r.on_cc, name),
        None => (&mut r.cc_ranges, k),
    };
    let prefixes = [
        ("locc", true, 1.0),
        ("hicc", false, 1.0),
        ("lohdcc", true, 127.0),
        ("hihdcc", false, 127.0),
    ];
    for (prefix, low, scale) in prefixes {
        let Some(cc) = numbered(name, prefix) else {
            continue;
        };
        let (true, Some(value)) = ((cc as usize) < CONTROLLERS, number(v)) else {
            return true;
        };
        let cc = cc as u16;
        let index = list.iter().position(|range| range.cc == cc);
        let index = index.unwrap_or_else(|| {
            list.push(CcRange {
                cc,
                lo: 0.0,
                hi: 127.0,
            });
            list.len() - 1
        });
        let value = (value * scale).clamp(0.0, 127.0);
        if low {
            list[index].lo = value;
        } else {
            list[index].hi = value;
        }
        return true;
    }
    false
}
