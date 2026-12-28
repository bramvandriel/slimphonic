//! `#[ignore]`d benchmark of the engine on a real set: 16 notes restruck in one block, 16
//! held with the breath moving, and a Solo line slurring every cycle with vibrato. Beside
//! `piano_core`'s `bench_piano_engine` (same block size and rate).
//! `SLIMPHONIC_WIND_SETS=<folder holding trumpet/ and tenor_sax/>` (default
//! `~/.cache/slimphonic/winds-out`):
//! `cargo test --release bench_wind_engine -- --ignored --nocapture`
//! Note `powerprofilesctl get` with the numbers.

use crate::{Engine, Family};
use piano_core::SoundSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const BLOCK: usize = 256;
const RATE: f64 = 48_000.0;
/// Blocks between two restrikes: shorter than the release, so let go notes are still falling.
const CYCLE: usize = 12;

fn sets_dir() -> PathBuf {
    std::env::var_os("SLIMPHONIC_WIND_SETS").map_or_else(
        || {
            PathBuf::from(std::env::var_os("HOME").expect("HOME"))
                .join(".cache/slimphonic/winds-out")
        },
        PathBuf::from,
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Play {
    Restruck,
    Held,
    /// Eight held notes, one player each or a section.
    Eight(bool),
    /// Solo with vibrato: one slur every cycle, on a key a whole tone up.
    Slurs,
    /// Solo: a drawn trill, 16 slurs in one block, every cycle.
    Trill,
    /// Solo, trumpet: a slur every cycle between G3 and G4, the partial between passing.
    Passing,
}

fn row(name: &str, set: &Arc<SoundSet>, family: Family, play: Play) {
    let mut e = Engine::new(set.clone(), RATE);
    e.set_family(family);
    let lowest = set.roots.iter().map(|r| r.midi).min().unwrap_or(0);
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let mut times = Vec::new();
    if matches!(play, Play::Slurs | Play::Trill | Play::Passing) {
        e.set_play(crate::Play::MonoGlide);
        e.set_vibrato(1.0, 5.5);
        e.set_glide_secs(0.06);
    }
    for block in 0..CYCLE * 100 {
        let start = Instant::now();
        match play {
            Play::Restruck if block % CYCLE == 0 => {
                (0..16).for_each(|k| e.note_on(lowest + 2 * k, 100.0, 0))
            }
            Play::Restruck if block % CYCLE == CYCLE / 2 => {
                (0..16).for_each(|k| e.note_off(lowest + 2 * k, 0))
            }
            Play::Held if block == 0 => (0..16).for_each(|k| e.note_on(lowest + 2 * k, 100.0, 0)),
            Play::Eight(section) if block == 0 => {
                e.set_section(section);
                (0..8).for_each(|k| e.note_on(lowest + 2 * k, 100.0, 0))
            }
            Play::Slurs if block % CYCLE == 0 => {
                e.note_on(lowest + 2 * ((block / CYCLE) % 8) as u8, 100.0, 0)
            }
            Play::Passing if block % CYCLE == 0 => {
                e.note_on(55 + 12 * ((block / CYCLE) % 2) as u8, 100.0, 0)
            }
            Play::Trill if block % CYCLE == 0 => (0..16)
                .for_each(|i| e.note_on(lowest + 4 + 2 * (i % 2) as u8, 100.0, i * BLOCK / 16)),
            _ => {}
        }
        e.set_breath(0.5 + 0.5 * (block as f64 * 0.01).sin(), 0);
        e.render(&mut l, &mut r);
        if block >= CYCLE * 10 {
            times.push(start.elapsed().as_secs_f64() * 1e6);
        }
    }
    times.sort_by(f64::total_cmp);
    let period = BLOCK as f64 / RATE * 1e6;
    let median = times[times.len() / 2];
    println!(
        "[bench] {name:<28} median {median:>7.1} us  p90 {:>7.1}  worst {:>7.1}  {:>5.2} % of the period",
        times[times.len() * 9 / 10],
        times[times.len() - 1],
        median / period * 100.0
    );
}

#[test]
#[ignore = "benchmark on the real sets: run by hand, see the module docs"]
fn bench_wind_engine() {
    for (name, family) in [
        ("trumpet", Family::Trumpet),
        ("tenor_sax", Family::Saxophone),
    ] {
        let set = Arc::new(SoundSet::load(&sets_dir().join(name)).expect("the real set loads"));
        row(&format!("{name} 16 restruck"), &set, family, Play::Restruck);
        row(
            &format!("{name} 16 held, breath moving"),
            &set,
            family,
            Play::Held,
        );
        for (what, section) in [("8 held", false), ("8 held, section", true)] {
            row(
                &format!("{name} {what}"),
                &set,
                family,
                Play::Eight(section),
            );
        }
        row(
            &format!("{name} Solo slurs, vibrato"),
            &set,
            family,
            Play::Slurs,
        );
        row(
            &format!("{name} Solo 16 slurs a block"),
            &set,
            family,
            Play::Trill,
        );
        if family == Family::Trumpet {
            row(
                &format!("{name} Solo passing partials"),
                &set,
                family,
                Play::Passing,
            );
        }
    }
}
