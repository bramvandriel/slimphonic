//! `#[ignore]`d: the E7 listening files (16-bit stereo, in `~/.cache/slimphonic/live/piano-listen/E7/`):
//! each phrase at Mechanics 0, the plugin's default and 1, with the noise level against the notes.
//! Not part of CI.
//!
//! `SLIMPHONIC_PIANO_SET=<grand>:<electric> cargo test --release listen_e7 -- --ignored --nocapture`

use crate::decay_listen_tests::{phrases, Ev};
use crate::e6_listen_tests::{play, rms_db, write_in, Setup, DEFAULT};
use crate::s1_score_tests::candidates;
use crate::SoundSet;
use std::path::PathBuf;
use std::sync::Arc;

/// The plugin's Mechanics default (the plan's B3 table).
const MECHANICS_DEFAULT: f64 = 0.3;

type Phrase = Vec<(f64, Ev)>;

fn out_dir() -> PathBuf {
    let dir = PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(".cache/slimphonic/live/piano-listen/E7");
    std::fs::create_dir_all(&dir).expect("create the listening folder");
    dir
}

/// Eight notes of a slow line, each let go well before the next so every release is heard.
fn slow_phrase() -> (f64, Phrase) {
    let mut events = Vec::new();
    for (i, key) in [60u8, 64, 67, 72, 71, 67, 64, 60].into_iter().enumerate() {
        let t = 1.2 * i as f64;
        events.push((t, Ev::On(key, 70.0)));
        events.push((t + 0.8, Ev::Off(key)));
    }
    (10.5, events)
}

/// Chords under a pedal that goes down, up, down, up, then a half pedal that stays under the
/// noise thresholds and a last lift.
fn pedalled_phrase() -> (f64, Phrase) {
    let mut e = vec![(0.0, Ev::Pedal(1.0))];
    for key in [48u8, 55, 64] {
        e.push((0.2, Ev::On(key, 75.0)));
        e.push((2.0, Ev::Off(key)));
    }
    e.push((3.0, Ev::Pedal(0.0)));
    e.push((3.4, Ev::Pedal(1.0)));
    for key in [53u8, 60, 69] {
        e.push((3.6, Ev::On(key, 75.0)));
        e.push((5.2, Ev::Off(key)));
    }
    e.push((6.0, Ev::Pedal(0.0)));
    e.push((6.4, Ev::Pedal(1.0)));
    e.push((7.2, Ev::On(60, 80.0)));
    e.push((8.0, Ev::Pedal(0.5)));
    e.push((8.2, Ev::Off(60)));
    e.push((9.5, Ev::Pedal(0.0)));
    (11.0, e)
}

fn staccato() -> (f64, Phrase) {
    let (_, secs, events) = phrases()
        .into_iter()
        .find(|(name, _, _)| *name == "staccato-chords")
        .expect("S1's staccato chords");
    (secs, events)
}

fn peak(x: &[f32]) -> f64 {
    x.iter().fold(0.0f32, |m, s| m.max(s.abs())) as f64
}

/// Renders `events` at Mechanics 0, the default and 1, writes the three files and prints the
/// noise (the render minus the Mechanics 0 one) against the notes.
fn case(set: &Arc<SoundSet>, label: &str, name: &str, secs: f64, events: &Phrase) {
    let dir = out_dir();
    let setup = |mechanics| Setup {
        mechanics,
        ..DEFAULT
    };
    let (nl, nr, _) = play(set, setup(0.0), secs, events);
    for (tag, m) in [
        ("mechanics0", 0.0),
        ("mechanics-default", MECHANICS_DEFAULT),
        ("mechanics1", 1.0),
    ] {
        let (l, r, _) = play(set, setup(m), secs, events);
        write_in(&dir, &format!("{label}-{name}-{tag}.wav"), &l, &r, false);
        if m == 0.0 {
            continue;
        }
        let dl: Vec<f32> = l.iter().zip(&nl).map(|(a, b)| a - b).collect();
        let dr: Vec<f32> = r.iter().zip(&nr).map(|(a, b)| a - b).collect();
        let (notes, noise) = (
            [nl.as_slice(), nr.as_slice()].concat(),
            [dl.as_slice(), dr.as_slice()].concat(),
        );
        println!(
            "{label} {name} Mechanics {m}: noise rms {:+.1} dB re the notes' rms, peak {:+.1} dB re the notes' peak",
            rms_db(&noise) - rms_db(&notes),
            20.0 * (peak(&noise) / peak(&notes)).log10()
        );
    }
}

const README: &str = "\
Slim Piano, E7: the mechanical noises (Mechanics).
All files are 16-bit, 48 kHz stereo, with the string resonance at the plugin's default (0.5).

<set>-<phrase>-mechanics0.wav        no mechanical noise at all (the piano as before).
<set>-<phrase>-mechanics-default.wav Mechanics 0.3, the plugin's default.
<set>-<phrase>-mechanics1.wav        Mechanics 1, the level the source's own SFZ plays them at.

Phrases:
  staccato   four-note chords, short: a soft tick of a damper falling after each.
  slow       a slow line, every note let go with the pedal up: one damper noise per note,
             softer on the low keys, nothing above F6 (the keys with no damper).
  pedalled   chords under the pedal: the keys coming up under the pedal make no noise of their
             own; the pedal clunks down at 0.0, 3.4 and 6.4 s and up at 3.0, 6.0 and 9.5 s;
             the half pedal at 8.0 s stays quiet (no noise between 0.4 and 0.6).
  Listen for: the noises being felt more than heard at the default, plain at 1; no click at
  the end of any noise; the left-to-right place of the damper noise following the key
  (modestly); the electric piano's staccato having the same noises 6 dB lower.
Live keyboards send a release velocity of 0, which plays as 64: these files are that.
";

#[test]
#[ignore]
fn listen_e7() {
    let dir = out_dir();
    std::fs::write(dir.join("README.txt"), README).expect("write the README");
    let loaded = candidates();
    for (label, set) in &loaded {
        let noise_bytes: usize = set.noises.as_ref().map_or(0, |n| {
            n.samples.iter().map(|s| s.audio.samples.len() * 2).sum()
        });
        println!(
            "{label}: {:.1} MB of 16-bit audio in RAM, {:.2} MB of it the noises",
            set.bytes as f64 / 1e6,
            noise_bytes as f64 / 1e6
        );
    }
    if let Some(list) = std::env::var_os("SLIMPHONIC_PIANO_SET") {
        for dir in std::env::split_paths(&list) {
            let begin = std::time::Instant::now();
            SoundSet::load(&dir).expect("the set loads");
            println!(
                "{}: loads in {:.2} s",
                dir.display(),
                begin.elapsed().as_secs_f64()
            );
        }
    }
    for (label, set) in &loaded {
        let electric = set.channels == 1;
        let mut phrases: Vec<(&str, (f64, Phrase))> = vec![("staccato", staccato())];
        if !electric {
            phrases.push(("slow", slow_phrase()));
            phrases.push(("pedalled", pedalled_phrase()));
        }
        for (name, (secs, events)) in &phrases {
            case(set, label, name, *secs, events);
        }
    }
}
