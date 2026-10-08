//! The Luthier's factory presets: each one's parameter set, written as a
//! `.luthier` preset file (the app's `presets::PresetFile` JSON: the
//! plugin's whole state, written by its own writer `physmod_core::state`,
//! with the params beside it), plus renders and a few numbers to compare
//! with the real instrument. A Key/Vel slider a preset names is detached
//! from its macro (its own value plays, 0 included). With a WAV dir it also
//! renders each preset's listening set (`listening_set`).
//!
//! `SLIMPHONIC_PRESETS_OUT=<dir> SLIMPHONIC_PRESETS_WAV=<dir> cargo test
//! --release --test factory_presets -- --ignored --nocapture`

#[path = "common/preset.rs"]
mod preset;

use std::collections::HashMap;
use std::fmt::Write as _;

use physmod_core::analysis::{band_envelope_db, fit_t60};
use physmod_core::instrument::Instrument;
use physmod_core::params;
use preset::Ev;

const FS: f64 = 48_000.0;
const BLOCK: usize = 256;

struct Preset {
    name: &'static str,
    category: &'static str,
    comment: &'static str,
    set: &'static [(&'static str, f64)],
    /// Seconds a note is held, and rendered in all.
    hold: f64,
    length: f64,
    /// Mod wheel (vibrato) during notes.
    wheel: f64,
}

const PRESETS: &[Preset] = &[
    Preset {
        name: "Concert Grand",
        category: "Keys",
        comment: "Open lid on the full stick, three new strings a note, a spaced pair 1 m out \
                  on the bentside. Slim Reverb: Hall, decay 2.2 s, pre-delay 25 ms, mix 18 %.",
        set: &[
            ("Shape", 3.0),
            ("Size", 2.7),
            ("Thickness", 9.0),
            ("Lid", 1.0),
            ("Age", 0.0),
            ("Exciter", 2.0),
            ("Rest", 0.0),
            ("Hardness", 250.0),
            ("Hammer mass", 8.0),
            ("Felt", 0.15),
            ("Strings", 2.0),
            ("Unison detune", 0.6),
            ("Bridge mobility", 0.35),
            ("Damping", 25.0),
            ("Brightness", 0.95),
            // The real strike speed (v100 1.5 m/s) brightens the treble
            // head: C6 at v127 read 5.3 kHz; the strings give back 0.65.
            ("Brightness key", -1.0),
            // Voicing pass 2026-10-08: the set sits at a chord RMS of about
            // -28 dBFS; the Grand gets as near as every v127 note under the
            // -6 dBFS knee allows (B5 peaks -6.3 dBFS at 1.5; 4.1 would put
            // it at -3.7), about 3 dB under the others.
            ("Output", 1.5),
            ("Key follow", 0.6),
            // Every v127 note under the -6 dBFS knee: at 0.6, once the
            // treble's head was held light (round 4), G5 peaked about -5 dBFS
            // (the bentside mic, the lid's lift, its strings, board and
            // directs in phase); at 0.7 the bass's G#2-B2 -5.0.
            ("Dynamics", 0.7),
            ("Mics", 1.0),
            ("Mic 1 angle", -50.0),
            ("Mic 2 angle", 50.0),
            ("Mic 1 distance", 0.767),
            ("Mic 2 distance", 0.767),
            ("Mic 1 pattern", 0.0),
            ("Mic 2 pattern", 0.0),
            ("Mic 1 level", 0.0),
            ("Mic 2 level", 0.0),
            ("Background range", 2.0),
            ("Quality", 1.0),
        ],
        hold: 3.0,
        length: 5.0,
        wheel: 0.0,
    },
    Preset {
        name: "Old Upright",
        category: "Keys",
        comment: "A tired cafe upright: aged strings drifting in unison, mics in close, a loose \
                  part buzzing. Slim Reverb: Room, decay 0.8 s, pre-delay 8 ms, mix 12 %.",
        set: &[
            ("Shape", 0.0),
            ("Size", 1.2),
            ("Thickness", 6.0),
            ("Age", 0.3),
            ("Exciter", 2.0),
            ("Rest", 0.0),
            ("Hardness", 100.0),
            ("Hammer mass", 7.0),
            ("Felt", 0.55),
            // Harder up the keys: the treble's loudness was its board
            // knock (gone since round 3), its tone sat 4-11 LU under; 0.35
            // took C8 at v127 over the -6 dBFS knee.
            ("Hardness key", 0.25),
            ("Strings", 2.0),
            ("Unison detune", 2.5),
            ("Bridge mobility", 0.35),
            ("Damping", 11.0),
            ("Brightness", 0.45),
            // Voicing pass 2026-10-08: as near the set's -28 dBFS chord RMS
            // as the knee allows (F#7 at v127 peaks -6.2 dBFS here, the
            // treble's harder hammers); a slammed v127 chord still sits a
            // few percent in the ceiling, in character.
            ("Output", -0.2),
            // Every v127 note under the -6 dBFS knee: at 0.6 the tenor's
            // D#3 peaked -4.9 dBFS.
            ("Dynamics", 0.5),
            ("Mechanics", 0.45),
            ("Mics", 1.0),
            ("Mic 1 angle", -60.0),
            ("Mic 2 angle", 60.0),
            ("Mic 1 distance", 0.43),
            ("Mic 2 distance", 0.43),
            ("Mic 1 pattern", 0.0),
            ("Mic 2 pattern", 0.0),
            ("Mic 1 level", 0.0),
            ("Mic 2 level", 0.0),
            ("Rattle 1 on", 1.0),
            ("Rattle 1 weight", 6.0),
            // At 0.02 mm a hard bass note slapped it to -4.2 dBFS; at 0.035
            // the A0 at v127 still slapped it to 0.54, twice the knee, and
            // held the whole preset's Output down.
            ("Rattle 1 gap", 0.05),
            ("Rattle 1 tone", 1800.0),
            ("Background range", 1.0),
        ],
        hold: 2.5,
        length: 4.0,
        wheel: 0.0,
    },
    Preset {
        name: "Resonant Cello",
        category: "Strings",
        comment: "A violin body scaled to a cello's, bowed full and slow, delayed vibrato, \
                  sympathetic strings ringing, mic 80 cm off the f-holes. Mod wheel adds \
                  vibrato. Slim Reverb: Hall, decay 1.8 s, pre-delay 20 ms, mix 20 %.",
        set: &[
            // Level-matched to the Old Upright (chord RMS about -27 dBFS).
            ("Output", -3.4),
            ("Shape", 2.0),
            ("Size", 1.8),
            ("Thickness", 4.5),
            ("Material y", 0.2),
            ("Exciter", 3.0),
            ("Bow force", 0.8),
            ("Bow speed", 0.25),
            ("Bow attack", 40.0),
            // Velocity bows: a harder note faster (Bow speed's decades),
            // nearer the bridge and a little lighter for its speed (the
            // table bow's window top), a soft one slow and over the
            // fingerboard. v40 to v127 ~10-19 dB apart. (Position vel
            // -1 sent B2 at v64 up an octave.)
            // 0.75 left v40 bass notes 20 LU under v100 (C2 at -61 LU, near
            // inaudible); 0.7 brings them up a few LU, v100 unchanged, and
            // keeps the v45-v127 span over 17 dB on every key.
            ("Bow speed vel", 0.7),
            ("Position vel", -0.8),
            ("Bow force vel", -0.2),
            ("Stroke", 1.0),
            ("Termination", 1.0),
            ("Damping", 6.0),
            ("Brightness", 0.9),
            ("Vib rate", 5.2),
            ("Vib depth", 18.0),
            ("Vib delay", 0.25),
            ("Vib attack", 0.5),
            ("Vib mod wheel", 0.5),
            ("Vib error", 0.3),
            ("Sympathetic strings", 4.0),
            ("Root", 36.0),
            ("Tuned to", 0.0),
            ("Resonance", 1.5),
            ("Mics", 0.0),
            ("Mic 1 angle", 0.0),
            ("Mic 1 distance", 0.735),
            ("Mic 1 pattern", 1.0),
            ("Mic 1 level", 0.0),
        ],
        hold: 2.0,
        length: 3.0,
        wheel: 0.0,
    },
    Preset {
        name: "Tango 12-string",
        category: "Pluck",
        comment: "Rounded body, picked courses: an octave and a slightly sharp unison per note, \
                  bright, velocity and key follow up. Slim Reverb: Room, decay 1.2 s, \
                  pre-delay 12 ms, mix 15 %.",
        set: &[
            // Chord RMS -28 dBFS with the others; at -9 the v127 strum sat
            // 2 dB deep in the ceiling (clipped), at -14 with Dynamics 0.5
            // it is -13 dB in it.
            ("Output", -14.0),
            ("Shape", 1.0),
            ("Size", 0.5),
            ("Thickness", 2.6),
            ("Exciter", 0.0),
            ("Protrusion", 2.5),
            ("Pick stiffness", 2500.0),
            // A stiffer pick up the keys: the top octave read 5-8 LU under
            // the mean at v100 (sd 4.0, range 16 dB), 2-4 with it (sd 3.0).
            ("Pick stiffness key", 0.6),
            ("Pick position", 5.0),
            ("Strings", 2.0),
            ("String 2 step", 12.0),
            ("String 2 fine", 1.5),
            ("String 3 fine", 3.0),
            ("Termination", 2.0),
            // The fret clear of the strings: at the default 0.3 mm this
            // hot pick slapped it on every note from v90 up, which Bram
            // heard as "broken" at full velocity (tests/bughunt.rs).
            ("Buzz gap", 2.0),
            ("Damping", 6.0),
            ("Brightness", 0.95),
            // 0.8 put every v127 strum into the ceiling whatever the Output.
            ("Dynamics", 0.5),
            ("Key follow", 0.6),
            ("Mechanics", 0.35),
            ("Mics", 1.0),
            ("Background range", 1.0),
        ],
        hold: 2.0,
        length: 3.0,
        wheel: 0.0,
    },
    Preset {
        name: "Three-String Violin",
        category: "Strings",
        comment: "Three bowed strings a note, a few cents apart: a small violin section. Slim \
                  Reverb: Hall, decay 2.0 s, pre-delay 20 ms, mix 22 %.",
        set: &[
            // Level-matched to the Old Upright (chord RMS about -27 dBFS).
            ("Output", -8.2),
            ("Shape", 2.0),
            ("Size", 0.9),
            ("Thickness", 2.8),
            ("Exciter", 3.0),
            ("Bow force", 0.55),
            ("Bow speed", 0.2),
            // Off the quarter point: bowed at 1 / 4 the strings could
            // lock onto their 4th mode (Bram's play test #6/#7).
            ("Bow position", 7.7),
            // Velocity bows as the Cello's; its D4 stopped sounding at
            // v127 with Bow speed vel 0.75.
            ("Bow speed vel", 0.6),
            ("Position vel", -1.0),
            ("Bow force vel", -0.2),
            ("Stroke", 1.0),
            ("Termination", 1.0),
            ("Strings", 2.0),
            ("String 2 fine", 6.0),
            ("String 3 fine", -5.0),
            ("Damping", 4.0),
            ("Brightness", 0.85),
            ("Vib rate", 5.8),
            ("Vib depth", 15.0),
            ("Vib delay", 0.2),
            ("Vib error", 0.5),
            ("Mics", 1.0),
        ],
        hold: 2.0,
        length: 3.0,
        wheel: 0.0,
    },
    Preset {
        name: "Concert Harp",
        category: "Pluck",
        comment: "Gut strings plucked by the fingertip, a palm damping each as the finger \
                  lets go: the bass rings 10 s, the treble about a second, and the background \
                  strings around it answer. A long narrow soundboard strung along its \
                  centre line, a column of holes at the back; two omnis a metre out. Slim \
                  Reverb: Hall, decay 2.5 s, pre-delay 25 ms, mix 25 %.",
        set: &[
            // Chord RMS -28 dBFS with the others.
            ("Output", -5.7),
            ("Shape", 4.0),
            ("Size", 1.0),
            ("Thickness", 3.0),
            ("Holes", 2.0),
            ("Exciter", 1.0),
            ("Finger position", 12.0),
            ("Bridge mobility", 0.4),
            ("Finger pin", 0.0),
            ("Finger depth", 6.0),
            ("Finger stiffness", 1000.0),
            ("Stroke", 1.0),
            ("Termination", 0.0),
            ("Sustain", 0.0),
            ("Release", 0.2),
            ("Damping", 7.5),
            ("Brightness", 1.0),
            ("Key follow", 1.0),
            ("Dynamics", 0.6),
            ("Mechanics", 0.3),
            ("Sympathetic strings", 0.0),
            ("Background amount", 0.7),
            ("Background range", 2.0),
            ("Mics", 1.0),
            ("Mic 1 angle", -30.0),
            ("Mic 2 angle", 30.0),
            ("Mic 1 distance", 0.74),
            ("Mic 2 distance", 0.74),
            ("Mic 1 pattern", 0.0),
            ("Mic 2 pattern", 0.0),
        ],
        hold: 3.0,
        length: 4.0,
        wheel: 0.0,
    },
];

fn values(p: &Preset) -> Vec<(&'static str, u32, f64)> {
    let mut over: HashMap<_, _> = p.set.iter().copied().collect();
    let default_of = |name: &str| {
        params::PARAMS
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("no param {name:?}"))
            .default
    };
    let main = |over: &HashMap<&'static str, f64>, name: &'static str| {
        over.get(name).copied().unwrap_or_else(|| default_of(name))
    };
    // Strings 2 and 3 hold offsets from string 1's row (0 = the same). A
    // preset lists them as the values the strings play with: the
    // generator turns those into offsets, and a string left unlisted
    // follows string 1's.
    let mut converted: Vec<(&'static str, f64)> = Vec::new();
    for (base, rows) in [
        ("Damping", ["String 2 damping", "String 3 damping"]),
        ("Brightness", ["String 2 brightness", "String 3 brightness"]),
        ("Stiffness", ["String 2 stiffness", "String 3 stiffness"]),
    ] {
        let m = main(&over, base);
        for row in rows {
            let played = over.get(row).copied().unwrap_or(m);
            converted.push((row, played - m));
        }
    }
    // Tuning: a string's Step and Fine were its own pitch against the key;
    // now they are added to string 1's.
    let tuning = |over: &HashMap<&'static str, f64>, step: &'static str, fine: &'static str| {
        main(over, step).round() + main(over, fine) / 100.0
    };
    let t0 = tuning(&over, "Step", "Fine");
    for (step, fine) in [
        ("String 2 step", "String 2 fine"),
        ("String 3 step", "String 3 fine"),
    ] {
        let offset = tuning(&over, step, fine) - t0;
        let whole = offset.round();
        converted.push((step, whole));
        converted.push((fine, (offset - whole) * 100.0));
    }
    for (name, v) in converted {
        over.insert(name, v);
    }
    for name in over.keys() {
        assert!(
            params::PARAMS.iter().any(|s| s.name == *name),
            "{}: no param {name:?}",
            p.name
        );
    }
    params::PARAMS
        .iter()
        .filter(|s| !s.name.is_empty())
        .map(|s| {
            let v = over.get(s.name).copied().unwrap_or(s.default);
            assert!(
                v >= s.min && v <= s.max,
                "{}: {} = {v} out of range",
                p.name,
                s.name
            );
            // f32-exact: the app holds a param as f32 and applies the
            // file's params after its state, so the state it saves after a
            // load is this one, bit for bit.
            (s.name, s.id, v as f32 as f64)
        })
        .collect()
}

/// The Key/Vel sliders `p` names: detached, they play their own value.
fn detached(p: &Preset) -> Vec<u32> {
    p.set
        .iter()
        .map(|(name, _)| preset::param_id(name))
        .filter(|&id| params::key_vel(id).is_some())
        .collect()
}

/// `p`'s whole state, as the plugin saves it.
fn state(p: &Preset) -> String {
    let vals = values(p);
    physmod_core::state::encode(|i| vals[i].2, detached(p))
}

/// Standard padded base64 (RFC 4648), as the app's preset `state` field.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.len();
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let w = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for k in 0..4 {
            out.push(if k <= n {
                ABC[(w >> (18 - 6 * k) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// An instrument playing `p` as the app loads it: its params, then its
/// detached sliders (`activate` attaches every slider).
fn instrument(p: &Preset) -> Instrument {
    let mut inst = Instrument::new();
    for (_, id, v) in values(p) {
        inst.set_param_now(id, v);
    }
    inst.activate(FS, BLOCK);
    for id in detached(p) {
        inst.set_key_vel_detached(id, true);
    }
    inst
}

fn preset_json(p: &Preset) -> String {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let mut vals = values(p);
    vals.sort_by(|a, b| a.0.cmp(b.0));
    let mut out = String::from("{\n  \"format_version\": 1,\n");
    out += "  \"plugin_id\": \"com.slimphonic.luthier\",\n";
    out += "  \"author\": \"Slimphonic\",\n";
    let _ = writeln!(out, "  \"category\": \"{}\",", esc(p.category));
    let comment = p.comment.split_whitespace().collect::<Vec<_>>().join(" ");
    let _ = writeln!(out, "  \"comment\": \"{}\",", esc(&comment));
    out += "  \"params\": {\n";
    let lines: Vec<_> = vals
        .iter()
        .map(|(n, _, v)| format!("    \"{}\": {}", esc(n), *v as f32))
        .collect();
    out += &lines.join(",\n");
    out += "\n  },\n";
    let _ = writeln!(out, "  \"state\": \"{}\"", base64(state(p).as_bytes()));
    out += "}\n";
    out
}

/// Renders `keys` struck together at v100, held `hold` s, `length` s in all.
fn render(p: &Preset, keys: &[u8]) -> (Vec<f32>, Vec<f32>) {
    let mut inst = instrument(p);
    inst.set_budget_ns_at_48k(1e9);
    let n = (p.length * FS) as usize;
    let off = (p.hold * FS) as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for (b, (bl, br)) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)).enumerate() {
        if b == 0 {
            inst.mod_wheel(p.wheel, 0);
            for &k in keys {
                inst.note_on(k, 100.0 / 127.0, 0);
            }
        }
        if (b * BLOCK..(b + 1) * BLOCK).contains(&off) {
            for &k in keys {
                inst.note_off(k, (off - b * BLOCK) as u32);
            }
        }
        inst.process(bl, br);
    }
    (l, r)
}

/// `keys` played one after another `step` s apart at v100, each held
/// until `p.hold` after the first (a glissando-like run).
fn render_run(p: &Preset, keys: &[u8], step: f64) -> (Vec<f32>, Vec<f32>) {
    let mut inst = instrument(p);
    inst.set_budget_ns_at_48k(1e9);
    let n = (p.length * FS) as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for (b, (bl, br)) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)).enumerate() {
        let span = b * BLOCK..(b + 1) * BLOCK;
        for (i, &k) in keys.iter().enumerate() {
            let on = (i as f64 * step * FS) as usize;
            if span.contains(&on) {
                inst.note_on(k, 100.0 / 127.0, (on - span.start) as u32);
            }
            let off = (p.hold * FS) as usize;
            if span.contains(&off) {
                inst.note_off(k, (off - span.start) as u32);
            }
        }
        inst.process(bl, br);
    }
    (l, r)
}

fn write_wav(path: &str, l: &[f32], r: &[f32]) {
    let data = (l.len() * 8) as u32;
    let mut b = Vec::with_capacity(44 + data as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&3u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&(FS as u32).to_le_bytes());
    b.extend_from_slice(&((FS as u32) * 8).to_le_bytes());
    b.extend_from_slice(&8u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for (a, c) in l.iter().zip(r) {
        b.extend_from_slice(&a.to_le_bytes());
        b.extend_from_slice(&c.to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}

/// Spectral centroid (Hz) of `x` from `t0` over 0.5 s (8192-point FFT).
fn centroid(x: &[f32], t0: f64) -> f64 {
    let n = 8192;
    let s = (t0 * FS) as usize;
    let w = fft::hann_window(n);
    let mut re: Vec<f32> = (0..n)
        .map(|i| x.get(s + i).copied().unwrap_or(0.0) * w[i])
        .collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut num, mut den) = (0.0, 0.0);
    // From 30 Hz: below it is inaudible plate drift, not timbre.
    for k in 6..n / 2 {
        let p = f64::from(re[k] * re[k] + im[k] * im[k]);
        let f = k as f64 * FS / n as f64;
        num += f * p;
        den += p;
    }
    num / den.max(1e-30)
}

/// `SLIMPHONIC_DIAG="Preset name|Param=v|Param=v"`: one preset's numbers
/// with some params changed, for tuning.
#[test]
#[ignore]
fn diag_preset_variant() {
    let Ok(specs) = std::env::var("SLIMPHONIC_DIAG") else {
        return;
    };
    for spec in specs.split(';') {
        println!("== {spec}");
        diag_one(spec);
    }
}

fn diag_one(spec: &str) {
    let mut parts = spec.split('|');
    let name = parts.next().unwrap();
    let base = PRESETS.iter().find(|p| p.name == name).expect("preset");
    let mut set: Vec<(&'static str, f64)> = base.set.to_vec();
    for kv in parts {
        let (k, v) = kv.split_once('=').unwrap();
        let k: &'static str = Box::leak(k.to_string().into_boxed_str());
        set.retain(|e| e.0 != k);
        set.push((k, v.parse().unwrap()));
    }
    let p = Preset {
        name: base.name,
        category: base.category,
        comment: base.comment,
        set: Box::leak(set.into_boxed_slice()),
        hold: base.hold,
        length: base.length,
        wheel: base.wheel,
    };
    for key in [48u8, 60] {
        let (l, r) = render(&p, &[key]);
        let mono: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
        let peak = mono.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let f0 = hz(key);
        let t = p.hold.min(2.5);
        // Where the low-frequency energy sits: the share below 60 Hz.
        let lp: f64 = {
            let n = 16384;
            let mut re: Vec<f32> = mono.iter().skip(FS as usize).take(n).copied().collect();
            re.resize(n, 0.0);
            let mut im = vec![0.0f32; n];
            fft::fft_in_place(&mut re, &mut im);
            let pw = |k: usize| f64::from(re[k] * re[k] + im[k] * im[k]);
            let low: f64 = (0..20).map(pw).sum();
            let all: f64 = (0..n / 2).map(pw).sum();
            low / all
        };
        println!("   share below 60 Hz {lp:.2}");
        println!(
            "{key}: peak {peak:.3} rms {:.4} centroid {:5.0}/{:5.0} Hz T60 f0 {:5.1} h3 {:5.1}",
            physmod_core::analysis::rms(&mono),
            centroid(&mono, 0.1),
            centroid(&mono, 1.0),
            fit_t60(&band_envelope_db(&mono, FS, f0, 0.1, 0.05), 0.3, t),
            fit_t60(&band_envelope_db(&mono, FS, 3.0 * f0, 0.1, 0.05), 0.3, t)
        );
    }
}

fn hz(key: u8) -> f64 {
    440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0)
}

#[test]
#[ignore]
fn write_factory_presets() {
    let json_dir = std::env::var("SLIMPHONIC_PRESETS_OUT").ok();
    let wav_dir = std::env::var("SLIMPHONIC_PRESETS_WAV").ok();
    for p in PRESETS {
        if let Some(dir) = &json_dir {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(format!("{dir}/{}.luthier", p.name), preset_json(p)).unwrap();
        }
        let slug = p.name.to_lowercase().replace([' ', '-'], "_");
        let notes: &[(&str, &[u8])] = &[("C3", &[48]), ("C4", &[60]), ("chord", &[48, 55, 60, 64])];
        for (label, keys) in notes {
            let (l, r) = render(p, keys);
            let mono: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
            let peak = mono.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let rms_db = 20.0 * physmod_core::analysis::rms(&mono).log10();
            let mut line = format!(
                "{:<20} {label:<5} peak {:.2} rms {rms_db:5.1} dBFS",
                p.name, peak
            );
            if keys.len() == 1 {
                let f0 = hz(keys[0]);
                let env = band_envelope_db(&mono, FS, f0, 0.1, 0.05);
                let t60 = fit_t60(&env, 0.3, p.hold.min(2.5));
                let t60_h3 = fit_t60(
                    &band_envelope_db(&mono, FS, 3.0 * f0, 0.1, 0.05),
                    0.3,
                    p.hold.min(2.5),
                );
                let _ = write!(
                    line,
                    " | centroid {:5.0} Hz at 0.1 s, {:5.0} Hz at 1 s | T60 f0 {:5.1} s, h3 {:5.1} s",
                    centroid(&mono, 0.1),
                    centroid(&mono, 1.0),
                    t60,
                    t60_h3
                );
            }
            println!("{line}");
            if let Some(dir) = &wav_dir {
                std::fs::create_dir_all(dir).unwrap();
                write_wav(&format!("{dir}/{slug}_{label}.wav"), &l, &r);
            }
        }
        if p.category == "Pluck" && p.name.contains("Harp") {
            // Up two octaves of C major, a glissando's pace.
            let run = [48u8, 50, 52, 53, 55, 57, 59, 60, 62, 64, 65, 67, 69, 71, 72];
            let (l, r) = render_run(p, &run, 0.06);
            let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
            println!("{:<20} run   peak {peak:.2}", p.name);
            if let Some(dir) = &wav_dir {
                write_wav(&format!("{dir}/{slug}_run.wav"), &l, &r);
            }
        }
        if let Some(dir) = &wav_dir {
            for (label, events, length) in listening_set(p) {
                let (l, r) = render_events(p, &events, length);
                let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
                let rms_db = 20.0 * physmod_core::analysis::rms(&l).log10();
                println!(
                    "{:<20} {label:<14} peak {peak:.2} rms {rms_db:5.1} dBFS",
                    p.name
                );
                write_wav(&format!("{dir}/{slug}_{label}.wav"), &l, &r);
            }
        }
    }
}

/// One render of a listening set: label, events (s, event), length (s).
type Take = (String, Vec<(f64, Ev)>, f64);

/// Events for one preset's listening set: a low, a middle and a high note
/// and a chord at v100, and a phrase as the instrument is played (the
/// pianos a pedalled passage, the bowed ones a slow and a fast phrase, the
/// harp a glissando and a rolled chord, the 12-string a tango strum and
/// tune).
fn listening_set(p: &Preset) -> Vec<Take> {
    let single = |key: u8| vec![(0.0, Ev::On(key, 100)), (p.hold, Ev::Off(key))];
    let (low, mid, high): (u8, u8, u8) = match p.name {
        "Resonant Cello" => (36, 55, 69),
        "Three-String Violin" => (55, 69, 88),
        "Tango 12-string" => (40, 52, 76),
        _ => (36, 60, 84),
    };
    let name = |k: u8| {
        const N: [&str; 12] = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ];
        format!("{}{}", N[k as usize % 12], k / 12 - 1)
    };
    let mut set = vec![
        (format!("low_{}", name(low)), single(low), p.length),
        (format!("mid_{}", name(mid)), single(mid), p.length),
        (format!("high_{}", name(high)), single(high), p.length),
    ];
    let chord: &[u8] = match p.name {
        "Resonant Cello" => &[36, 43, 52, 60],
        "Three-String Violin" => &[55, 62, 71, 79],
        "Tango 12-string" => &[45, 52, 57, 60, 64],
        _ => &[48, 55, 60, 64],
    };
    let mut ev: Vec<(f64, Ev)> = chord.iter().map(|&k| (0.0, Ev::On(k, 100))).collect();
    ev.extend(chord.iter().map(|&k| (p.hold, Ev::Off(k))));
    set.push(("chord".into(), ev, p.length));
    // (start s, key, velocity, length s)
    let notes = |list: &[(f64, u8, u8, f64)]| -> Vec<(f64, Ev)> {
        let mut ev = Vec::new();
        for &(t, k, v, d) in list {
            ev.push((t, Ev::On(k, v)));
            ev.push((t + d, Ev::Off(k)));
        }
        ev
    };
    match p.name {
        "Concert Grand" | "Old Upright" => {
            // Three bars at 90 bpm, the pedal changed on each new harmony,
            // and a held final chord.
            let b = 60.0 / 90.0;
            let mut list = Vec::new();
            for (bar, (lh, rh, tune)) in [
                (36u8, [64u8, 67, 72], [76u8, 74, 72, 67]),
                (41, [69, 72, 77], [81, 79, 77, 76]),
                (43, [71, 74, 79], [74, 71, 74, 79]),
            ]
            .into_iter()
            .enumerate()
            {
                let t0 = bar as f64 * 4.0 * b;
                list.push((t0, lh, 85, b));
                list.push((t0, lh + 12, 80, b));
                for k in rh {
                    list.push((t0, k, 70, 2.0 * b));
                }
                for (i, k) in tune.into_iter().enumerate() {
                    list.push((t0 + i as f64 * b, k + 12, 88 - 6 * i as u8, 0.9 * b));
                }
            }
            let end = 12.0 * b;
            for k in [36u8, 48, 55, 60, 64, 72] {
                list.push((end, k, 95, 3.5));
            }
            let mut ev = notes(&list);
            ev.push((0.0, Ev::Pedal(true)));
            for bar in 1..=3 {
                let t = bar as f64 * 4.0 * b;
                ev.push((t - 0.06, Ev::Pedal(false)));
                ev.push((t + 0.05, Ev::Pedal(true)));
            }
            ev.push((end + 4.0, Ev::Pedal(false)));
            set.push(("pedalled".into(), ev, end + 6.0));
        }
        "Resonant Cello" | "Three-String Violin" => {
            let up = if p.name == "Resonant Cello" { 0 } else { 19 };
            let slow: Vec<_> = [48u8, 52, 55, 60, 59, 55, 57, 48]
                .iter()
                .enumerate()
                .map(|(i, &k)| (i as f64 * 1.2, k + up, 90, 1.15))
                .collect();
            set.push(("slow".into(), notes(&slow), slow.len() as f64 * 1.2 + 1.5));
            let scale = [
                48u8, 50, 52, 53, 55, 57, 59, 60, 62, 60, 59, 57, 55, 53, 52, 50, 48,
            ];
            let fast: Vec<_> = scale
                .iter()
                .enumerate()
                .map(|(i, &k)| (i as f64 * 0.18, k + up, 100, 0.17))
                .collect();
            set.push(("fast".into(), notes(&fast), fast.len() as f64 * 0.18 + 1.5));
        }
        "Concert Harp" => {
            // C major, C3 to C6 in 40 ms steps, then a rolled chord.
            let diatonic = [0u8, 2, 4, 5, 7, 9, 11];
            let mut list = Vec::new();
            for i in 0..22 {
                let k = 48 + 12 * (i / 7) as u8 + diatonic[i % 7];
                list.push((i as f64 * 0.04, k, 90, 2.5));
            }
            for (i, k) in [36u8, 43, 48, 55, 60, 64, 67, 72].into_iter().enumerate() {
                list.push((3.0 + i as f64 * 0.035, k, 95, 3.0));
            }
            set.push(("glissando".into(), notes(&list), 7.5));
        }
        "Tango 12-string" => {
            // A minor and E7 strummed in a tango rhythm, a tune, a last chord.
            let strum = |t: f64, keys: &[u8], v: u8, d: f64, list: &mut Vec<_>| {
                for (i, &k) in keys.iter().enumerate() {
                    list.push((t + i as f64 * 0.012, k, v, d));
                }
            };
            let (am, e7): (&[u8], &[u8]) = (&[45, 52, 57, 60, 64], &[40, 47, 50, 56, 59, 64]);
            let mut list = Vec::new();
            for (bar, chord) in [am, e7].into_iter().enumerate() {
                let t0 = bar as f64 * 2.0;
                for (dt, v, d) in [
                    (0.0, 100, 0.7),
                    (0.75, 80, 0.2),
                    (1.0, 90, 0.45),
                    (1.5, 90, 0.45),
                ] {
                    strum(t0 + dt, chord, v, d, &mut list);
                }
            }
            for (i, k) in [69u8, 72, 76, 74, 72, 71, 69].into_iter().enumerate() {
                list.push((4.0 + i as f64 * 0.25, k, 95, 0.24));
            }
            strum(6.0, am, 105, 2.0, &mut list);
            set.push(("phrase".into(), notes(&list), 9.0));
        }
        _ => {}
    }
    set
}

/// Renders `events` (seconds, event) on `p` at the default voice budget.
fn render_events(p: &Preset, events: &[(f64, Ev)], length: f64) -> (Vec<f32>, Vec<f32>) {
    let mut inst = instrument(p);
    preset::render_events(&mut inst, events, length, BLOCK)
}
