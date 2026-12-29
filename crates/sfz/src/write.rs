//! The writer: [`write`] turns an [`SfzInstrument`] back into SFZ text, one
//! flat `<region>` per region and an opcode only where it differs from the
//! parser's default, so `parse(&write(x)) == x` (but for `unsupported`).

use crate::opcodes::{FADE_CURVES, KEY_CC, LFOS, LOOP_MODES, VELOCITY_CC};
use crate::{
    modulators, CcRange, ModTarget, OffMode, SfzEq, SfzFilter, SfzInstrument, SfzRegion, Source,
    AMPEG_STAGES, CC_TARGETS, TRIGGERS,
};
use std::fmt::{Display, Write};

/// The opcodes of one header, space separated; `{}` of an `f32` is the
/// shortest text that reads back as the same number.
#[derive(Default)]
struct Opcodes(String);

impl Opcodes {
    fn put(&mut self, name: impl Display, value: impl Display) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        let _ = write!(self.0, "{name}={value}");
    }

    fn put_if<T: PartialEq + Display>(&mut self, name: impl Display, value: T, default: T) {
        if value != default {
            self.put(name, value);
        }
    }

    fn put_some<T: Display>(&mut self, name: impl Display, value: Option<T>) {
        if let Some(value) = value {
            self.put(name, value);
        }
    }
}

/// SFZ text for `instrument`: a `<control>` with the starting controller
/// values, its `<curve>`s, then every region. Lost on the way, as the
/// parser folds them: header inheritance (each region is flat), `#define`
/// and `#include`, `default_path` and the note offsets (already in the
/// paths and keys), opcode aliases, `unsupported` opcodes, whitespace runs
/// in a label.
pub fn write(instrument: &SfzInstrument) -> String {
    let mut out = String::new();
    let mut control = Opcodes::default();
    for (cc, value) in &instrument.cc_defaults {
        control.put(format_args!("set_cc{cc}"), value);
    }
    for (cc, label) in &instrument.cc_labels {
        control.put(format_args!("label_cc{cc}"), label);
    }
    for (key, label) in &instrument.key_labels {
        control.put(format_args!("label_key{key}"), label);
    }
    if !control.0.is_empty() {
        let _ = writeln!(out, "<control>\n{}", control.0);
    }
    for (index, values) in &instrument.curves {
        let mut curve = Opcodes::default();
        curve.put("curve_index", index);
        for (n, v) in values.iter().enumerate() {
            curve.put(format_args!("v{n}"), v);
        }
        let _ = writeln!(out, "<curve>\n{}", curve.0);
    }
    for region in &instrument.regions {
        let _ = writeln!(out, "<region>\n{}", region_opcodes(region).0);
    }
    out
}

fn region_opcodes(r: &SfzRegion) -> Opcodes {
    let d = SfzRegion::default();
    let mut o = Opcodes::default();
    if !r.sample.is_empty() {
        o.put("sample", &r.sample);
    }
    if r.lokey.is_some() && r.lokey == r.hikey && r.lokey == r.pitch_keycenter {
        o.put_some("key", r.lokey);
    } else {
        o.put_some("lokey", r.lokey);
        o.put_some("hikey", r.hikey);
        o.put_some("pitch_keycenter", r.pitch_keycenter);
    }
    // Opcodes named like their field.
    macro_rules! diff {
        ($($field:ident),*) => {$(o.put_if(stringify!($field), r.$field, d.$field);)*};
    }
    diff!(
        lovel,
        hivel,
        lorand,
        hirand,
        seq_length,
        seq_position,
        group,
        off_by,
        off_time
    );
    diff!(
        tune,
        transpose,
        pitch_keytrack,
        amplitude,
        pan,
        width,
        position,
        amp_veltrack
    );
    diff!(delay, delay_random, offset, offset_random);
    diff!(amp_random, pitch_random);
    for fade in &r.fades {
        let side = if fade.out { "xfout" } else { "xfin" };
        let by = match fade.cc {
            VELOCITY_CC => "vel".to_string(),
            KEY_CC => "key".to_string(),
            cc => format!("cc{cc}"),
        };
        o.put(format_args!("{side}_lo{by}"), fade.lo);
        o.put(format_args!("{side}_hi{by}"), fade.hi);
    }
    for (name, gain) in FADE_CURVES.iter().zip(r.fade_gain) {
        if gain {
            o.put(name, "gain");
        }
    }
    if r.trigger != d.trigger {
        let name = TRIGGERS.iter().find(|(_, t)| *t == r.trigger);
        o.put_some("trigger", name.map(|n| n.0));
    }
    match r.off_mode {
        OffMode::Fast => {}
        OffMode::Normal => o.put("off_mode", "normal"),
        OffMode::Time => o.put("off_mode", "time"),
    }
    o.put_some("sw_last", r.sw_last);
    o.put_some("sw_default", r.sw_default);
    o.put_some("sw_lolast", r.sw_lolast);
    o.put_some("sw_hilast", r.sw_hilast);
    o.put_some("sw_lokey", r.sw_lokey);
    o.put_some("sw_hikey", r.sw_hikey);
    o.put_some("sw_down", r.sw_down);
    o.put_some("sw_previous", r.sw_previous);
    if r.sw_vel_previous {
        o.put("sw_vel", "previous");
    }
    o.put_some("sw_label", r.sw_label.as_deref());
    o.put_some("lobend", r.lobend);
    o.put_some("hibend", r.hibend);
    o.put_some("lochanaft", r.lochanaft);
    o.put_some("hichanaft", r.hichanaft);
    diff!(loprog, hiprog, sustain_cc, sustain_lo, rt_decay);
    diff!(loop_crossfade, bend_up, bend_down, bend_smooth);
    for (name, on, default) in [
        ("sustain_sw", r.sustain_sw, d.sustain_sw),
        ("sostenuto_sw", r.sostenuto_sw, d.sostenuto_sw),
        ("note_selfmask", r.note_selfmask, d.note_selfmask),
        ("ampeg_dynamic", r.ampeg_dynamic, d.ampeg_dynamic),
    ] {
        if on != default {
            o.put(name, if on { "on" } else { "off" });
        }
    }
    o.put_some("off_shape", r.off_shape);
    let mode = LOOP_MODES.iter().find(|(_, m)| Some(*m) == r.loop_mode);
    o.put_some("loop_mode", mode.map(|m| m.0));
    o.put_some("loop_start", r.loop_start);
    o.put_some("loop_end", r.loop_end);
    for (name, lfo) in LFOS.iter().zip(r.lfos) {
        o.put_if(format_args!("{name}_delay"), lfo.delay, 0.0);
        o.put_if(format_args!("{name}_fade"), lfo.fade, 0.0);
        o.put_if(format_args!("{name}_freq"), lfo.freq, 0.0);
        o.put_if(format_args!("{name}_depth"), lfo.depth, 0.0);
    }
    o.put_some("note_polyphony", r.note_polyphony);
    o.put_some("polyphony", r.polyphony);
    o.put_if("volume", r.volume_db, d.volume_db);
    for (i, level) in ["global", "master", "group"].into_iter().enumerate() {
        o.put_if(format_args!("{level}_volume"), r.header_volume_db[i], 0.0);
        o.put_if(
            format_args!("{level}_amplitude"),
            r.header_amplitude[i],
            100.0,
        );
    }
    for (vel, gain) in &r.amp_velcurve {
        o.put(format_args!("amp_velcurve_{vel}"), gain);
    }
    o.put_some("end", r.end);
    if r.disabled {
        o.put("end", -1);
    }
    o.put_some("region_label", r.region_label.as_deref());
    o.put_some("group_label", r.group_label.as_deref());
    for (prefix, ranges) in [("", &r.cc_ranges), ("on_", &r.on_cc)] {
        for CcRange { cc, lo, hi } in ranges {
            o.put(format_args!("{prefix}locc{cc}"), lo);
            o.put_if(format_args!("{prefix}hicc{cc}"), *hi, 127.0);
        }
    }
    for (stage, value) in AMPEG_STAGES.iter().zip(r.ampeg) {
        o.put_some(format_args!("ampeg_{stage}"), value);
    }
    for (stage, value) in AMPEG_STAGES.iter().zip(r.ampeg_vel2) {
        o.put_if(format_args!("ampeg_vel2{stage}"), value, 0.0);
    }
    for (stage, value) in ["attack", "decay", "release"].iter().zip(r.ampeg_shape) {
        o.put_some(format_args!("ampeg_{stage}_shape"), value);
    }
    for (i, (f, df)) in r.filters.iter().zip(d.filters).enumerate() {
        filter_opcodes(&mut o, i + 1, f, &df);
    }
    for (i, (e, de)) in r.eq.iter().zip(d.eq).enumerate() {
        eq_opcodes(&mut o, i + 1, e, &de);
    }
    for (name, value) in modulators::opcodes(r) {
        o.put(name, value);
    }
    for m in &r.mods {
        let name = match m.target {
            ModTarget::Lfo(n, param) => modulators::lfo_target_name(n, param),
            target => {
                let found = CC_TARGETS.iter().find(|(_, t)| *t == target);
                found.expect("every target has a name").0.to_string()
            }
        };
        let Source::Cc(cc) = m.source;
        o.put_some(format_args!("{name}_oncc{cc}"), m.amount);
        if m.amount.is_none() || m.curve != 0 {
            o.put(format_args!("{name}_curvecc{cc}"), m.curve);
        }
        o.put_some(format_args!("{name}_smoothcc{cc}"), m.smooth);
        o.put_some(format_args!("{name}_stepcc{cc}"), m.step);
    }
    o
}

fn filter_opcodes(o: &mut Opcodes, n: usize, f: &SfzFilter, d: &SfzFilter) {
    if f.kind != d.kind {
        o.put(format_args!("fil{n}_type"), f.kind.name());
    }
    o.put_some(format_args!("fil{n}_cutoff"), f.cutoff);
    o.put_if(format_args!("fil{n}_resonance"), f.resonance, d.resonance);
    o.put_if(format_args!("fil{n}_keytrack"), f.keytrack, d.keytrack);
    o.put_if(format_args!("fil{n}_keycenter"), f.keycenter, d.keycenter);
    o.put_if(format_args!("fil{n}_veltrack"), f.veltrack, d.veltrack);
    o.put_if(format_args!("fil{n}_gain"), f.gain, d.gain);
}

fn eq_opcodes(o: &mut Opcodes, n: usize, e: &SfzEq, d: &SfzEq) {
    o.put_if(format_args!("eq{n}_freq"), e.freq, d.freq);
    o.put_if(format_args!("eq{n}_bw"), e.bw, d.bw);
    o.put_if(format_args!("eq{n}_gain"), e.gain, d.gain);
    o.put_if(format_args!("eq{n}_vel2gain"), e.vel2gain, d.vel2gain);
    o.put_if(format_args!("eq{n}_vel2freq"), e.vel2freq, d.vel2freq);
}
