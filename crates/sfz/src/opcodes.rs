//! Opcode spellings, and the opcodes that decide when and how a voice plays:
//! loops, bend, key switches, controller and bend conditions, pedals, LFOs.

use crate::{numbered, parse_key, CcRange, LoopMode, SfzRegion};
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
const PREFIXES: [(&str, &str); 13] = [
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
    ("set_realcc", "set_hdcc"),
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
    let f = || v.parse::<f32>().ok().filter(|x| x.is_finite());
    let on = |v: &str| v != "off" && v != "0";
    match k {
        "loop_mode" => r.loop_mode = LOOP_MODES.iter().find(|(n, _)| *n == v).map(|m| m.1),
        "loop_start" => r.loop_start = v.parse().ok(),
        "loop_end" => r.loop_end = v.parse().ok(),
        "loop_crossfade" => r.loop_crossfade = f().unwrap_or(0.0).max(0.0),
        "bend_up" => r.bend_up = f().unwrap_or(200.0),
        "bend_down" => r.bend_down = f().unwrap_or(-200.0),
        "bend_smooth" => r.bend_smooth = f().unwrap_or(0.0).max(0.0),
        "lobend" => r.lobend = f(),
        "hibend" => r.hibend = f(),
        "lochanaft" => r.lochanaft = f(),
        "hichanaft" => r.hichanaft = f(),
        "loprog" => r.loprog = v.parse().unwrap_or(0),
        "hiprog" => r.hiprog = v.parse().unwrap_or(127),
        "sw_lolast" => r.sw_lolast = parse_key(v),
        "sw_hilast" => r.sw_hilast = parse_key(v),
        "sw_lokey" => r.sw_lokey = parse_key(v),
        "sw_hikey" => r.sw_hikey = parse_key(v),
        "sw_down" => r.sw_down = parse_key(v),
        "sw_previous" => r.sw_previous = parse_key(v),
        "sw_vel" => r.sw_vel_previous = v == "previous",
        "sw_label" => r.sw_label = Some(v.to_string()),
        "sustain_cc" => {
            let cc = v.parse().ok().filter(|&cc| usize::from(cc) < CONTROLLERS);
            r.sustain_cc = cc.unwrap_or(64);
        }
        "sustain_lo" => r.sustain_lo = f().unwrap_or(1.0),
        "sustain_sw" => r.sustain_sw = on(v),
        "sostenuto_sw" => r.sostenuto_sw = on(v),
        "note_selfmask" => r.note_selfmask = on(v),
        "off_shape" => r.off_shape = f(),
        "ampeg_dynamic" => r.ampeg_dynamic = on(v),
        "rt_decay" => r.rt_decay = f().unwrap_or(0.0).max(0.0),
        _ => return apply_lfo(r, k, v) || apply_cc_range(r, k, v),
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
    let value = v.parse::<f32>().ok().filter(|x| x.is_finite());
    let value = value.unwrap_or(0.0);
    match rest {
        "freq" => lfo.freq = value,
        "depth" => lfo.depth = value,
        "delay" => lfo.delay = value.max(0.0),
        "fade" => lfo.fade = value.max(0.0),
        _ => return false,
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
        let value = v.parse::<f32>().ok().filter(|x| x.is_finite());
        let (true, Some(value)) = ((cc as usize) < CONTROLLERS, value) else {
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
