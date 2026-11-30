//! The writer: [`write`] turns an [`SfzInstrument`] back into SFZ text, one
//! flat `<region>` per region and an opcode only where it differs from the
//! parser's default, so `parse(&write(x)) == x` (but for `unsupported`).

use crate::{
    CcRange, OffMode, SfzEq, SfzFilter, SfzInstrument, SfzRegion, Trigger, AMPEG_STAGES, CC_TARGETS,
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
/// paths and keys), opcode aliases, `first`/`legato` and `release_key`
/// triggers, `unsupported` opcodes, whitespace runs in a label.
pub fn write(instrument: &SfzInstrument) -> String {
    let mut out = String::new();
    if !instrument.cc_defaults.is_empty() {
        let mut control = Opcodes::default();
        for (cc, value) in &instrument.cc_defaults {
            control.put(format_args!("set_cc{cc}"), value);
        }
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
        amp_veltrack
    );
    diff!(delay, delay_random, offset, offset_random);
    if r.trigger == Trigger::Release {
        o.put("trigger", "release");
    }
    match r.off_mode {
        OffMode::Fast => {}
        OffMode::Normal => o.put("off_mode", "normal"),
        OffMode::Time => o.put("off_mode", "time"),
    }
    o.put_some("sw_last", r.sw_last);
    o.put_some("sw_default", r.sw_default);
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
    for CcRange { cc, lo, hi } in &r.cc_ranges {
        o.put(format_args!("locc{cc}"), lo);
        o.put_if(format_args!("hicc{cc}"), *hi, 127);
    }
    for (stage, value) in AMPEG_STAGES.iter().zip(r.ampeg) {
        o.put_some(format_args!("ampeg_{stage}"), value);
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
    for m in &r.cc_mods {
        let name = CC_TARGETS
            .iter()
            .find(|(_, t)| *t == m.target)
            .map(|(n, _)| n);
        let name = name.expect("every target has a name");
        o.put_some(format_args!("{name}_oncc{}", m.cc), m.amount);
        if m.amount.is_none() || m.curve != 0 {
            o.put(format_args!("{name}_curvecc{}", m.cc), m.curve);
        }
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
