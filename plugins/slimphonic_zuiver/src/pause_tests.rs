//! A pause in the host's `process` calls (the host's sleep) against a plugin that kept
//! processing silence through it. The pause moves the stream position, so what the Precise
//! shifter's overlapping blocks (one every `INTERVAL` frames) cut from the voice moves with it:
//! a shifted voice is bit-identical only when the pause is a whole number of intervals, and
//! otherwise differs in phase alone, never in level.

/// Precise's block interval in frames (`stretch::pitch`), a multiple of the tracker's hop.
const INTERVAL: usize = 1024;

use super::tests::{plugin, restart, set, SRF};
use super::*;
use clap_test_host::{TestPlugin, TimedEvent};

const BLOCK: usize = 256;
const KEY: i16 = 64;

struct Rig {
    p: TestPlugin,
    block: usize,
    playing: bool,
}

impl Rig {
    fn new(precise: bool, latched: bool, playing: bool) -> Self {
        let p = plugin();
        set(&p, &[(PARAM_MODE, f64::from(precise))]);
        if latched {
            set(&p, &[(PARAM_MIDI, 1.0), (PARAM_LINGER, 2000.0)]);
        }
        restart(&p, SRF);
        Self {
            p,
            block: 0,
            playing,
        }
    }

    /// One block of `x` (silence when `None`), with `events`; the song position follows the
    /// block when it plays. Returns the output and the status.
    fn block(&mut self, x: Option<&[f32]>, events: &[TimedEvent]) -> (Vec<f32>, i32) {
        let silence = [0.0f32; BLOCK];
        let x = x.unwrap_or(&silence);
        if self.playing {
            self.p
                .set_transport((self.block * BLOCK) as f64 / SRF * 2.0, 120.0, 0.0);
        }
        let mut out = vec![0.0; BLOCK];
        let mut right = vec![0.0; BLOCK];
        let status = self
            .p
            .process_timed(Some((x, x)), &mut out, &mut right, events);
        self.block += 1;
        (out, status)
    }

    /// The host sleeps: `process` is not called for `blocks` blocks, and the song moves on.
    fn pause(&mut self, blocks: usize) {
        self.block += blocks;
    }
}

/// A bright 220 Hz tone, the same at any block index.
fn voice(block: usize) -> Vec<f32> {
    (0..BLOCK)
        .map(|i| {
            let t = (block * BLOCK + i) as f64 / SRF;
            ((1..=8)
                .map(|h| (std::f64::consts::TAU * 220.0 * f64::from(h) * t).sin() / f64::from(h))
                .sum::<f64>()
                * 0.25) as f32
        })
        .collect()
}

/// The sleeper and the never-sleeping reference through a voice (a chord played and released
/// when `latched`), 200 silent blocks (a bit over the host's second), then `pause` blocks the
/// sleeper is not called for, then the voice again: the outputs after the wake.
fn drive(precise: bool, latched: bool, playing: bool, pause: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut sleeper, mut reference) = (
        Rig::new(precise, latched, playing),
        Rig::new(precise, latched, playing),
    );
    for b in 0..200 {
        let x = voice(b);
        let events: Vec<TimedEvent> = match b {
            0 if latched => vec![TimedEvent::On(0, KEY, 1.0)],
            100 if latched => vec![TimedEvent::Off(0, KEY)],
            _ => vec![],
        };
        assert_eq!(
            sleeper.block(Some(&x), &events).0,
            reference.block(Some(&x), &events).0
        );
    }
    for _ in 0..200 {
        sleeper.block(None, &[]);
        reference.block(None, &[]);
    }
    sleeper.pause(pause);
    for _ in 0..pause {
        reference.block(None, &[]);
    }
    let (mut woken, mut kept) = (vec![], vec![]);
    for _ in 0..300 {
        let x = voice(sleeper.block);
        woken.extend(sleeper.block(Some(&x), &[]).0);
        kept.extend(reference.block(Some(&x), &[]).0);
    }
    (woken, kept)
}

fn largest_difference(a: &[f32], b: &[f32]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max)
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&s| f64::from(s) * f64::from(s)).sum()
}

#[test]
fn a_pause_of_whole_shifter_intervals_matches_a_plugin_that_processed_silence_throughout() {
    let whole = INTERVAL / BLOCK;
    for precise in [false, true] {
        for latched in [false, true] {
            for playing in [false, true] {
                // A latched chord keeps the host from sleeping through a song.
                if latched && playing {
                    continue;
                }
                for pause in [0, whole, 2 * whole, 1200] {
                    let (woken, kept) = drive(precise, latched, playing, pause);
                    let diff = largest_difference(&woken, &kept);
                    assert!(
                        diff < 1.0e-6,
                        "precise {precise} latched {latched} playing {playing} pause {pause}: {diff}"
                    );
                }
            }
        }
    }
}

#[test]
fn fast_is_the_same_after_a_pause_of_any_length() {
    for latched in [false, true] {
        for pause in [1, 3, 50] {
            let (woken, kept) = drive(false, latched, false, pause);
            let diff = largest_difference(&woken, &kept);
            assert!(diff < 1.0e-6, "latched {latched} pause {pause}: {diff}");
        }
    }
}

#[test]
fn precise_after_a_pause_off_its_block_grid_differs_in_phase_but_not_in_level() {
    for pause in [1, 3, 50] {
        let (woken, kept) = drive(true, true, false, pause);
        let db = 10.0 * (energy(&woken) / energy(&kept)).log10();
        assert!(db.abs() < 0.05, "pause {pause}: level off by {db} dB");
        // The proof the case is not the whole-interval one: the shifted voice is cut from the
        // grid at another offset.
        assert!(
            largest_difference(&woken, &kept) > 0.05,
            "pause {pause}: identical"
        );
    }
}
