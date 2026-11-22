//! `#[ignore]`d: renders the bank's phrases of a real set for the ear (16-bit stereo, in
//! `~/.cache/slimphonic/live/piano-listen/E5/`) and prints the bank's level against the dry sum
//! and its CPU share. Not part of CI.
//!
//! `SLIMPHONIC_PIANO_SET=<set>[:<set>] cargo test --release listen_resonance -- --ignored --nocapture`
//! (a set named `electric` renders only the pedalled passage).

use crate::{Caps, Engine, SoundSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy)]
enum Ev {
    On(u8, f64),
    Off(u8),
    Hold(u8),
    Pedal(f64),
    Sost(f64),
    Soft(f64),
}

type Phrase = Vec<(f64, Ev)>;

fn out_dir() -> PathBuf {
    let dir = PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(".cache/slimphonic/live/piano-listen/E5");
    std::fs::create_dir_all(&dir).expect("create the listening folder");
    dir
}

/// Plays `events` for `secs` in 256-frame blocks at `resonance`: interleaved stereo and the
/// seconds the render took.
fn render_phrase(
    set: &Arc<SoundSet>,
    resonance: f64,
    secs: f64,
    events: &Phrase,
) -> (Vec<f32>, f64) {
    let rate = f64::from(set.sample_rate);
    let mut e = Engine::new(set.clone(), Caps::default(), rate);
    e.set_resonance(resonance);
    let at = |t: f64| (t * rate) as usize;
    for &(t, ev) in events {
        match ev {
            Ev::On(k, v) => e.note_on(k, v, at(t)),
            Ev::Off(k) => e.note_off(k, 0.0, at(t)),
            Ev::Hold(k) => e.hold_silently(k, at(t)),
            Ev::Pedal(p) => e.set_pedal(p, at(t)),
            Ev::Sost(p) => e.set_sostenuto(p, at(t)),
            Ev::Soft(p) => e.set_soft(p, at(t)),
        }
    }
    let frames = at(secs);
    let mut out = Vec::with_capacity(frames * 2);
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    let mut spent = 0.0;
    for _ in 0..frames / 256 {
        let start = Instant::now();
        e.render(&mut l, &mut r);
        spent += start.elapsed().as_secs_f64();
        out.extend(l.iter().zip(&r).flat_map(|(l, r)| [*l, *r]));
    }
    (out, spent)
}

fn rms_db(x: &[f32]) -> f64 {
    10.0 * (x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len() as f64)
        .max(1e-30)
        .log10()
}

fn write(set: &Arc<SoundSet>, case: &str, mix: &[f32]) {
    let pcm: Vec<i32> = mix
        .iter()
        .map(|&s| (s * 32767.0).clamp(-32767.0, 32767.0) as i32)
        .collect();
    let path = out_dir().join(format!("{}-{case}.wav", set.name));
    wav_writer::write_wav_pcm(&path, 2, set.sample_rate, 16, &pcm, &Default::default())
        .expect("write a WAV");
}

/// Renders the case at `resonance` and at 0, writes the first, prints the bank's level.
fn case(set: &Arc<SoundSet>, name: &str, resonance: f64, secs: f64, events: &Phrase) {
    let (wet, _) = render_phrase(set, resonance, secs, events);
    let (dry, _) = render_phrase(set, 0.0, secs, events);
    let bank: Vec<f32> = wet.iter().zip(&dry).map(|(w, d)| w - d).collect();
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    println!(
        "{}-{name}: bank {:+.1} dB re the dry sum (rms), peak {:+.1} dB; dry peak {:.2}",
        set.name,
        rms_db(&bank) - rms_db(&dry),
        20.0 * (peak(&bank) / peak(&dry)).log10(),
        peak(&dry)
    );
    write(set, name, &wet);
}

/// A broken-chord nocturne figure: a left hand of eighths over one chord a bar, a melody above,
/// the pedal changed on every bar line. 8 bars of 1.5 s.
fn chopin() -> Phrase {
    let bars: [[u8; 3]; 8] = [
        [39, 46, 55],
        [39, 46, 55],
        [44, 51, 60],
        [46, 53, 58],
        [39, 46, 55],
        [44, 51, 56],
        [46, 53, 62],
        [39, 46, 55],
    ];
    let melody = [70u8, 72, 74, 72, 70, 68, 70, 67];
    let mut events = Vec::new();
    for (b, chord) in bars.iter().enumerate() {
        let t0 = 1.5 * b as f64;
        events.push((t0 + 0.02, Ev::Pedal(1.0)));
        if b > 0 {
            events.push((t0 - 0.06, Ev::Pedal(0.0)));
        }
        let [root, fifth, third] = *chord;
        for (i, k) in [root, fifth, third + 12, fifth + 12, third + 12, fifth]
            .into_iter()
            .enumerate()
        {
            let t = t0 + 0.25 * i as f64;
            events.push((t, Ev::On(k, if i == 0 { 62.0 } else { 48.0 })));
            events.push((t + 0.3, Ev::Off(k)));
        }
        events.push((t0 + 0.05, Ev::On(melody[b], 78.0)));
        events.push((t0 + 1.3, Ev::Off(melody[b])));
    }
    events
}

/// The level-safety case: a fortissimo ten-note chord every 0.6 s with the pedal down.
fn ff_chords() -> Phrase {
    let mut events = vec![(0.0, Ev::Pedal(1.0))];
    for rep in 0..8 {
        for (i, k) in [28u8, 35, 40, 47, 52, 56, 59, 64, 67, 71]
            .into_iter()
            .enumerate()
        {
            let t = 0.6 * f64::from(rep) + 0.01 * i as f64;
            events.push((t, Ev::On(k, 127.0)));
            events.push((t + 0.5, Ev::Off(k)));
        }
    }
    events
}

fn silent_keys() -> Phrase {
    let mut events: Phrase = [48u8, 52, 55]
        .into_iter()
        .map(|k| (0.2, Ev::Hold(k)))
        .collect();
    for i in 0..4 {
        let t = 1.0 + 2.0 * f64::from(i);
        events.push((t, Ev::On(36, 120.0)));
        events.push((t + 0.15, Ev::Off(36)));
    }
    events.extend([48u8, 52, 55].into_iter().map(|k| (9.0, Ev::Off(k))));
    events
}

fn repedal() -> Phrase {
    let mut events = vec![(0.0, Ev::Pedal(0.0))];
    for k in [48u8, 55, 64, 72] {
        events.push((0.0, Ev::On(k, 90.0)));
        events.push((1.0, Ev::Off(k)));
    }
    events.extend([
        (0.5, Ev::Pedal(1.0)),
        (2.5, Ev::Pedal(0.0)),
        (2.6, Ev::Pedal(1.0)),
    ]);
    events.extend([(4.5, Ev::Pedal(0.5)), (5.5, Ev::Pedal(0.0))]);
    events
}

fn sostenuto() -> Phrase {
    let mut events: Phrase = [48u8, 52, 55]
        .into_iter()
        .flat_map(|k| [(0.5, Ev::On(k, 90.0)), (1.5, Ev::Off(k))])
        .collect();
    events.push((1.0, Ev::Sost(1.0)));
    for i in 0..4 {
        let t = 3.0 + f64::from(i);
        events.push((t, Ev::On(36, 110.0)));
        events.push((t + 0.15, Ev::Off(36)));
    }
    events.push((7.0, Ev::Sost(0.0)));
    events
}

fn una_corda(soft: bool) -> Phrase {
    let mut events = vec![(0.0, Ev::Soft(if soft { 1.0 } else { 0.0 }))];
    for (i, k) in [64u8, 67, 71, 72, 71, 67, 64, 60].into_iter().enumerate() {
        let t = 0.5 + 0.6 * i as f64;
        events.push((t, Ev::On(k, 85.0)));
        events.push((t + 0.5, Ev::Off(k)));
    }
    events
}

#[test]
#[ignore]
fn listen_resonance() {
    let Some(dirs) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to render");
        return;
    };
    for dir in dirs.to_string_lossy().split(':') {
        let set = Arc::new(SoundSet::load(dir.as_ref()).expect("the real set loads"));
        let electric = set.name.contains("lectric");
        let nocturne = chopin();
        for (name, resonance) in [("chopin-res0.5", 0.5), ("chopin-res1", 1.0)] {
            case(&set, name, resonance, 12.5, &nocturne);
        }
        write(
            &set,
            "chopin-res0",
            &render_phrase(&set, 0.0, 12.5, &nocturne).0,
        );
        // The bank's CPU: 256-frame blocks of the pedalled passage, 3 interleaved runs each.
        let (mut with, mut without) = (0.0, 0.0);
        for _ in 0..3 {
            with += render_phrase(&set, 0.5, 12.5, &nocturne).1;
            without += render_phrase(&set, 0.0, 12.5, &nocturne).1;
        }
        let blocks = 3.0 * (12.5 * f64::from(set.sample_rate) / 256.0).floor();
        println!(
            "{}: per 256-frame block, with the bank {:.1} us, without {:.1} us, bank {:.1} us",
            set.name,
            with / blocks * 1e6,
            without / blocks * 1e6,
            (with - without) / blocks * 1e6
        );
        if electric {
            continue;
        }
        case(&set, "ff-chords", 1.0, 6.0, &ff_chords());
        case(&set, "silent-keys", 0.5, 10.0, &silent_keys());
        case(&set, "repedal", 0.5, 7.0, &repedal());
        case(&set, "sostenuto", 0.5, 9.0, &sostenuto());
        case(&set, "una-corda-off", 0.5, 6.0, &una_corda(false));
        case(&set, "una-corda-on", 0.5, 6.0, &una_corda(true));
    }
}
