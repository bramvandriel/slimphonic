//! `#[ignore]`d: the P3 listening files, the real electric set through its three effects (16-bit
//! stereo, `~/.cache/slimphonic/live/piano-listen/P3/`), each with its level against the dry.
//! Not part of CI.
//!
//! `cargo test --release listen_p3 -- --ignored --nocapture`
//! (`SLIMPHONIC_PIANO_SET=<electric set folder>`, by default the cached build).

use crate::decay_listen_tests::Ev;
use crate::e6_listen_tests::{rms_db, write_in};
use crate::manifest::SetKind;
use crate::{Caps, Engine, SoundSet};
use std::path::PathBuf;
use std::sync::Arc;

const RATE: u32 = 48_000;
const BLOCK: usize = 256;

pub(crate) type Phrase = Vec<(f64, Ev)>;

/// The knobs of one render; Tone, Resonance as the plugin's knobs (0..1).
#[derive(Clone, Copy)]
pub(crate) struct Knobs {
    pub(crate) tone: f64,
    pub(crate) resonance: f64,
    pub(crate) drive: f64,
    pub(crate) chorus: f64,
    pub(crate) tremolo: f64,
}

pub(crate) const DRY: Knobs = Knobs {
    tone: 0.5,
    resonance: 0.5,
    drive: 0.0,
    chorus: 0.0,
    tremolo: 0.0,
};

/// The plan's *Electric* preset: Tone 0.55, Resonance 0.15, Tremolo 0.35, Chorus 0.25, Drive 0.25.
pub(crate) const ELECTRIC_PRESET: Knobs = Knobs {
    tone: 0.55,
    resonance: 0.15,
    drive: 0.25,
    chorus: 0.25,
    tremolo: 0.35,
};

fn out_dir() -> PathBuf {
    let dir = PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(".cache/slimphonic/live/piano-listen/P3");
    std::fs::create_dir_all(&dir).expect("create the listening folder");
    dir
}

pub(crate) fn load() -> Arc<SoundSet> {
    let dir = std::env::var_os("SLIMPHONIC_PIANO_SET").map_or_else(
        || {
            PathBuf::from(std::env::var_os("HOME").expect("HOME"))
                .join(".cache/slimphonic/live/piano-sets/electric")
        },
        PathBuf::from,
    );
    let set = Arc::new(SoundSet::load(&dir).expect("the electric set loads"));
    assert_eq!(
        set.kind,
        SetKind::Electric,
        "{} is not the electric set",
        dir.display()
    );
    set
}

pub(crate) fn render(
    set: &Arc<SoundSet>,
    knobs: Knobs,
    secs: f64,
    events: &Phrase,
) -> (Vec<f32>, Vec<f32>) {
    let mut e = Engine::new(set.clone(), Caps::default(), f64::from(RATE));
    e.set_tone(knobs.tone * 2.0 - 1.0);
    e.set_resonance(knobs.resonance);
    e.set_mechanics(0.3);
    e.set_drive(knobs.drive);
    e.set_chorus(knobs.chorus);
    e.set_tremolo(knobs.tremolo);
    let mut sorted = events.clone();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let frames = (secs * f64::from(RATE)) as usize / BLOCK * BLOCK;
    let (mut left, mut right) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
    let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
    let mut next = 0;
    for start in (0..frames).step_by(BLOCK) {
        while let Some(&(t, ev)) = sorted
            .get(next)
            .filter(|(t, _)| ((*t * f64::from(RATE)) as usize) < start + BLOCK)
        {
            let at = (t * f64::from(RATE)) as usize;
            let f = at.saturating_sub(start);
            match ev {
                Ev::On(k, v) => e.note_on(k, v, f),
                Ev::Off(k) => e.note_off(k, 0.0, f),
                Ev::Pedal(p) => e.set_pedal(p, f),
            }
            next += 1;
        }
        e.render(&mut l, &mut r);
        left.extend_from_slice(&l);
        right.extend_from_slice(&r);
    }
    (left, right)
}

/// A slow Rhodes-like progression (Dm9, G13, Cmaj9, Am9) with a melody over it, 12 s.
pub(crate) fn progression() -> (f64, Phrase) {
    let chords: [(&[u8], u8); 4] = [
        (&[50, 57, 60, 64, 67], 74),
        (&[43, 53, 59, 64, 69], 72),
        (&[48, 55, 59, 62, 64], 71),
        (&[45, 52, 55, 59, 62], 69),
    ];
    let mut e = Vec::new();
    for (i, (chord, top)) in chords.into_iter().enumerate() {
        let t = 3.0 * i as f64;
        for (j, &k) in chord.iter().enumerate() {
            e.push((t + 0.02 * j as f64, Ev::On(k, 62.0 + 4.0 * j as f64)));
            e.push((t + 2.7, Ev::Off(k)));
        }
        for (j, k) in [top, top - 2, top - 4].into_iter().enumerate() {
            let s = t + 0.75 * (j + 1) as f64;
            e.push((s, Ev::On(k, 84.0)));
            e.push((s + 0.7, Ev::Off(k)));
        }
    }
    (12.0, e)
}

/// A funky staccato figure, 6 s: short stabs on the off-beats over a bass.
pub(crate) fn funk() -> (f64, Phrase) {
    let mut e = Vec::new();
    let step = 0.25;
    for bar in 0..4 {
        let t0 = 1.5 * bar as f64;
        for (i, (key, v)) in [
            (40u8, 100.0),
            (0, 0.0),
            (47, 90.0),
            (0, 0.0),
            (40, 100.0),
            (43, 85.0),
        ]
        .into_iter()
        .enumerate()
        {
            if key != 0 {
                let t = t0 + step * i as f64;
                e.push((t, Ev::On(key, v)));
                e.push((t + 0.12, Ev::Off(key)));
            }
        }
        for (t, chord) in [
            (0.375, [64u8, 67, 71]),
            (0.875, [64, 67, 71]),
            (1.125, [66, 69, 72]),
        ] {
            for k in chord {
                e.push((t0 + t, Ev::On(k, 96.0)));
                e.push((t0 + t + 0.1, Ev::Off(k)));
            }
        }
    }
    (6.0, e)
}

/// Hard-played single notes (velocity 88..95, under the top layer's centre so Tone has a
/// layer to move towards), to hear the bark.
fn bark() -> (f64, Phrase) {
    let mut e = Vec::new();
    for (i, k) in [48u8, 52, 55, 60, 64, 67, 72, 76].into_iter().enumerate() {
        let t = 0.7 * i as f64;
        e.push((t, Ev::On(k, 88.0 + i as f64)));
        e.push((t + 0.55, Ev::Off(k)));
    }
    (6.0, e)
}

const README: &str = "\
Slim Piano, P3: the electric piano and its three effects (Drive, Chorus, Tremolo).
All files are 16-bit, 48 kHz stereo; the real electric set; Tone 0.5, Resonance 0.5, Mechanics 0.3
unless the name says otherwise. Levels are not matched: every file of a phrase is the plugin's
output times one common gain (printed by the test) that keeps the loudest under full scale.

Phrases:
  slow    a slow chord progression (Dm9, G13, Cmaj9, Am9) with a melody over it, 12 seconds.
  funk    a funky staccato figure over a bass note, 6 seconds.
  bark    hard-played single notes (velocity 88 to 95), 6 seconds: for the bark of the top layer.
          (Above the top layer's centre, velocity 104, Tone has nothing further to bring in.)

Files for slow and funk:
  <phrase>-dry.wav              all three effects at 0 (the piano as it was).
  <phrase>-drive-0.35 / -1      Drive alone.
  <phrase>-chorus-0.35 / -1     Chorus alone. At 1 it is the classic chorus (dry and wet in equal
                                parts), never the pure vibrato.
  <phrase>-tremolo-0.35 / -1    Tremolo alone, 4.5 Hz: the notes pan left and right. 1 sweeps
                                from the left alone to the right alone.
  <phrase>-electric-preset.wav  the three together: Tone 0.55, Resonance 0.15, Tremolo 0.35,
                                Chorus 0.25, Drive 0.25.
Files for bark: bark-tone-0.5.wav and bark-tone-1.wav, dry: the harder layer coming through.

Listen for: Drive adding grit without getting louder (it is level-matched); Chorus widening
without a seasick wobble; Tremolo moving without a click when it starts; the three together
not being too much; the bark at Tone 1 being more than at 0.5, not harsh.
";

#[test]
#[ignore]
fn listen_p3() {
    let set = load();
    let dir = out_dir();
    std::fs::write(dir.join("README.txt"), README).expect("write the README");
    for (name, (secs, events)) in [("slow", progression()), ("funk", funk())] {
        let (dl, dr) = render(&set, DRY, secs, &events);
        let dry_db = rms_db(&[dl.as_slice(), dr.as_slice()].concat());
        let mut files: Vec<(String, Knobs)> = vec![(format!("{name}-dry"), DRY)];
        for v in [0.35, 1.0] {
            files.push((format!("{name}-drive-{v}"), Knobs { drive: v, ..DRY }));
            files.push((format!("{name}-chorus-{v}"), Knobs { chorus: v, ..DRY }));
            files.push((format!("{name}-tremolo-{v}"), Knobs { tremolo: v, ..DRY }));
        }
        files.push((format!("{name}-electric-preset"), ELECTRIC_PRESET));
        // One gain for the whole phrase keeps every file under full scale and the levels between
        // them as printed.
        let renders: Vec<_> = files
            .iter()
            .map(|(_, knobs)| render(&set, *knobs, secs, &events))
            .collect();
        let peak =
            |(l, r): &(Vec<f32>, Vec<f32>)| l.iter().chain(r).fold(0.0f32, |m, s| m.max(s.abs()));
        let gain = (0.95 / renders.iter().map(peak).fold(0.0f32, f32::max)).min(1.0);
        for ((file, _), (l, r)) in files.iter().zip(&renders) {
            let scale = |x: &[f32]| x.iter().map(|s| s * gain).collect::<Vec<f32>>();
            write_in(&dir, &format!("{file}.wav"), &scale(l), &scale(r), false);
            let db = rms_db(&[l.as_slice(), r.as_slice()].concat());
            println!(
                "{file}: {:+.2} dB re the dry rms (peak {:.2}, files written at x{gain:.2})",
                db - dry_db,
                peak(&(l.clone(), r.clone()))
            );
        }
    }
    let (secs, events) = bark();
    for tone in [0.5, 1.0] {
        let (l, r) = render(&set, Knobs { tone, ..DRY }, secs, &events);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, s| m.max(s.abs()));
        write_in(&dir, &format!("bark-tone-{tone}.wav"), &l, &r, false);
        println!(
            "bark-tone-{tone}: rms {:.1} dB, peak {peak:.2}",
            rms_db(&[l.as_slice(), r.as_slice()].concat())
        );
    }
}
