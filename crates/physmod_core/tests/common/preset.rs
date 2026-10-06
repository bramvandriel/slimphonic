//! Loads a factory preset (`assets/presets/luthier/*.luthier`) the way
//! the app does: its state (the Key/Vel sliders it detaches), then every
//! param the file names; and renders timed MIDI-like events through
//! `Instrument` at a host block size.

#![allow(dead_code)]

use physmod_core::instrument::Instrument;
use physmod_core::params;

pub const FS: f64 = 48_000.0;

fn preset_text(name: &str) -> String {
    let path = format!(
        "{}/../../assets/presets/luthier/{name}.luthier",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Standard padded base64 (the preset's `state` field).
pub fn base64_decode(text: &str) -> Vec<u8> {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes().filter(|&c| c != b'=') {
        let v = ABC.iter().position(|&a| a == c).expect("base64") as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// The preset's state (decoded JSON text), if it carries one.
pub fn preset_state(name: &str) -> Option<String> {
    let text = preset_text(name);
    let at = text.find("\"state\"")?;
    let rest = &text[at + 7..];
    let start = rest.find('"')? + 1;
    let end = start + rest[start..].find('"')?;
    Some(String::from_utf8(base64_decode(&rest[start..end])).expect("utf-8 state"))
}

/// The Key/Vel sliders the preset's state detaches from their macro.
pub fn preset_detached(name: &str) -> Vec<u32> {
    let Some(state) = preset_state(name) else {
        return Vec::new();
    };
    let at = state.find("\"detached\":[").expect("detached") + 12;
    let end = at + state[at..].find(']').unwrap();
    state[at..end]
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap())
        .collect()
}

/// The preset's `(id, value)` pairs, read from its file.
pub fn preset_values(name: &str) -> Vec<(u32, f64)> {
    let text = preset_text(name);
    let body = &text[text.find("\"params\"").expect("params")..];
    let mut out = Vec::new();
    for line in body.lines().skip(1) {
        let line = line.trim().trim_end_matches(',');
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let k = k.trim().trim_matches('"');
        let Ok(v) = v.trim().parse::<f64>() else {
            continue;
        };
        let spec = params::PARAMS
            .iter()
            .find(|s| s.name == k)
            .unwrap_or_else(|| panic!("{name}: no param {k:?}"));
        out.push((spec.id, v));
    }
    assert!(out.len() > 50, "{name}: only {} params", out.len());
    out
}

pub fn param_id(name: &str) -> u32 {
    params::PARAMS
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no param {name:?}"))
        .id
}

/// An instrument on `preset` (with `changes` on top), activated.
pub fn preset_instrument(preset: &str, changes: &[(&str, f64)], block: usize) -> Instrument {
    let mut inst = Instrument::new();
    for (id, v) in preset_values(preset) {
        inst.set_param_now(id, v);
    }
    let detached = preset_detached(preset);
    for &(name, v) in changes {
        inst.set_param_now(param_id(name), v);
    }
    inst.activate(FS, block);
    if let Ok(db) = std::env::var("SLIMPHONIC_DIRECT_DB") {
        inst.set_direct_gain_db(db.parse().unwrap());
    }
    // The state's detached sliders, and a Key/Vel slider named here, play
    // their own value (`activate` starts every slider attached).
    for id in detached {
        inst.set_key_vel_detached(id, true);
    }
    for &(name, _) in changes {
        inst.set_key_vel_detached(param_id(name), true);
    }
    inst
}

#[derive(Clone, Copy, Debug)]
pub enum Ev {
    /// Key, MIDI velocity.
    On(u8, u8),
    Off(u8),
    Pedal(bool),
}

/// Renders `events` (seconds, event) for `length` s in `block`-sized
/// calls; each event lands on its own frame.
pub fn render_events(
    inst: &mut Instrument,
    events: &[(f64, Ev)],
    length: f64,
    block: usize,
) -> (Vec<f32>, Vec<f32>) {
    let n = (length * FS) as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    let mut start = 0;
    while start < n {
        let len = block.min(n - start);
        for &(t, e) in events {
            let f = (t * FS).round() as usize;
            if f >= start && f < start + len {
                let off = (f - start) as u32;
                match e {
                    Ev::On(k, v) => inst.note_on(k, f64::from(v) / 127.0, off),
                    Ev::Off(k) => inst.note_off(k, off),
                    Ev::Pedal(d) => inst.sustain_pedal(d, off),
                }
            }
        }
        inst.process(&mut l[start..start + len], &mut r[start..start + len]);
        start += len;
    }
    (l, r)
}

pub fn mono(l: &[f32], r: &[f32]) -> Vec<f32> {
    l.iter().zip(r).map(|(a, b)| 0.5 * (a + b)).collect()
}

pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

pub fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

pub fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}

/// Share (dB) of `x`'s power below `hz` (zero-padded to 8192).
pub fn lf_share_db(x: &[f32], hz: f64) -> f64 {
    let n = 8192;
    let mut re: Vec<f32> = (0..n).map(|i| x.get(i).copied().unwrap_or(0.0)).collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut lo, mut all) = (0.0f64, 1e-30f64);
    for k in 1..n / 2 {
        let p = f64::from(re[k] * re[k] + im[k] * im[k]);
        all += p;
        if (k as f64 * FS / n as f64) < hz {
            lo += p;
        }
    }
    10.0 * (lo.max(1e-30) / all).log10()
}

/// Share (dB) of `x[from..from + 8192]`'s power above `hz`.
pub fn hf_share_db(x: &[f32], from: usize, hz: f64) -> f64 {
    let n = 8192;
    let w = fft::hann_window(n);
    let mut re: Vec<f32> = (0..n)
        .map(|i| x.get(from + i).copied().unwrap_or(0.0) * w[i])
        .collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut hi, mut all) = (0.0f64, 1e-30f64);
    for k in 1..n / 2 {
        let p = f64::from(re[k] * re[k] + im[k] * im[k]);
        all += p;
        if k as f64 * FS / n as f64 >= hz {
            hi += p;
        }
    }
    10.0 * (hi.max(1e-30) / all).log10()
}

/// Writes a float stereo WAV under the main checkout's
/// `target/live/bughunt/` (Bram listens there), if that exists or can be
/// made.
pub fn write_wav(name: &str, l: &[f32], r: &[f32]) {
    let dir = std::env::var("SLIMPHONIC_BUGHUNT_WAV")
        .unwrap_or_else(|_| "/home/bramvandriel/Projects/Slimphonic/target/live/bughunt".into());
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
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
    let _ = std::fs::write(format!("{dir}/{name}.wav"), b);
}
