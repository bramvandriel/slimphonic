//! `#[ignore]`d: the plugin made through the test host as the app makes it, playing the real
//! sound sets from `sounds/` (only when `sounds/grand/manifest.json` exists), and the real
//! upright's size, load time and noise levels. Run in release:
//! `cargo test --release real_set -- --ignored --nocapture --test-threads=1`.

use super::*;
use crate::test_set::REAL_SOUNDS;
use clap_test_host::{EventList, TestPlugin, TimedEvent};
use std::sync::Arc;
use std::time::Instant;

const RATE: u32 = 48_000;
const BLOCK: usize = 256;

/// S1's pedalled arpeggio: pedal down, six keys 0.25 s apart, pedal up at 9.5 s.
fn arpeggio() -> Vec<(f64, TimedEvent)> {
    let cc = |secs: f64, value: u8| (secs, TimedEvent::Midi(0, 0xB0, 64, value));
    let mut events = vec![cc(0.0, 127)];
    for (i, key) in [36i16, 43, 48, 52, 55, 60].into_iter().enumerate() {
        let t = 0.25 * i as f64;
        events.push((0.2 + t, TimedEvent::On(0, key, 80.0 / 127.0)));
        events.push((0.35 + t, TimedEvent::Off(0, key)));
    }
    events.push(cc(9.5, 0));
    events
}

#[test]
#[ignore]
fn real_set_end_to_end() {
    let plugin_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let sounds = plugin_dir.join("sounds");
    if !sounds.join("grand/manifest.json").exists() {
        eprintln!("no sounds/grand/manifest.json: nothing to play");
        return;
    }
    REAL_SOUNDS.set(Some(sounds));
    let started = Instant::now();
    let piano = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let load_ms = started.elapsed().as_millis();
    REAL_SOUNDS.set(None);

    let events = arpeggio();
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let (mut micros, mut asleep_at) = (Vec::new(), None);
    let mut block = 0usize;
    // Until the plugin sleeps after the pedal goes up, or 40 s.
    while block * BLOCK < 40 * RATE as usize {
        let from = (block * BLOCK) as f64 / f64::from(RATE);
        let to = ((block + 1) * BLOCK) as f64 / f64::from(RATE);
        let in_block: Vec<TimedEvent> = events
            .iter()
            .filter(|(t, _)| (from..to).contains(t))
            .map(|(t, e)| e.at(((t - from) * f64::from(RATE)) as u32))
            .collect();
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let t0 = Instant::now();
        let status = piano.process_events(None, &mut l, &mut r, &EventList::new(&in_block));
        micros.push(t0.elapsed().as_secs_f64() * 1e6);
        left.extend_from_slice(&l);
        right.extend_from_slice(&r);
        block += 1;
        if from > 9.5 && status == CLAP_PROCESS_CONTINUE_IF_NOT_QUIET {
            asleep_at = Some(to);
            break;
        }
    }
    let peak = left
        .iter()
        .chain(&right)
        .fold(0.0f32, |m, s| m.max(s.abs()));
    let pcm: Vec<i32> = left
        .iter()
        .zip(&right)
        .flat_map(|(l, r)| [l, r])
        .map(|s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i32)
        .collect();
    let out = std::path::PathBuf::from(std::env::var("HOME").expect("HOME"))
        .join(".cache/slimphonic/live/piano-listen/P2");
    std::fs::create_dir_all(&out).expect("output folder");
    wav_writer::write_wav_pcm(
        &out.join("plugin-arpeggio.wav"),
        2,
        RATE,
        16,
        &pcm,
        &Default::default(),
    )
    .expect("write the listening file");
    let mean = micros.iter().sum::<f64>() / micros.len() as f64;
    let worst = micros.iter().fold(0.0f64, |m, &x| m.max(x));
    eprintln!(
        "[P2 e2e] load {load_ms} ms, peak {peak:.3}, asleep at {asleep_at:?} s, \
         {mean:.1} us per {BLOCK}-frame block (worst {worst:.1})"
    );
    assert!(peak > 0.05, "the piano sounds");
    assert!(asleep_at.is_some(), "and sleeps after the pedal goes up");
}

/// The sets' decoded size and load time, one by one and together (as `init` loads them), and the
/// upright's noises against the grand's: the key-release and pedal noises, as the peak of half a
/// second, in dB re a v100 middle C at Mechanics 0.3 and 1.0. The upright was voiced to the
/// grand's levels, so they must agree within 2 dB.
#[test]
#[ignore]
fn real_set_sizes_load_times_and_noise_levels() {
    let sounds = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("sounds");
    if !sounds.join("upright/manifest.json").exists() {
        eprintln!("no sounds/upright/manifest.json: nothing to measure");
        return;
    }
    let mut sets = Vec::new();
    for name in crate::loader::SET_DIRS {
        let started = Instant::now();
        let set = crate::loader::load(&sounds.join(name)).expect("the set loads");
        eprintln!(
            "[sets] {name}: {:.1} MB decoded, {} ms alone",
            set.bytes as f64 / 1e6,
            started.elapsed().as_millis()
        );
        sets.push(set);
    }
    drop(sets);
    let started = Instant::now();
    let all = crate::loader::load_sets_in(&sounds);
    let total: usize = all
        .results()
        .iter()
        .map(|r| r.as_ref().expect("loads").bytes)
        .sum();
    eprintln!(
        "[sets] all three: {:.1} MB, {} ms on three threads",
        total as f64 / 1e6,
        started.elapsed().as_millis()
    );

    // What an engine with nothing to play costs per 256-frame block (every engine renders every
    // block, to keep its clock and pedal lane in step), against the same engine holding a
    // v100 C major chord.
    let idle_engine = |set: &Arc<piano_core::SoundSet>| {
        piano_core::Engine::new(
            set.clone(),
            piano_core::Caps {
                polyphony: 64,
                ..Default::default()
            },
            48_000.0,
        )
    };
    let per_block = |e: &mut piano_core::Engine, blocks: usize| {
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let started = Instant::now();
        for _ in 0..blocks {
            e.render(&mut l, &mut r);
        }
        started.elapsed().as_secs_f64() * 1e6 / blocks as f64
    };
    for (name, set) in [
        ("grand", &all.grand),
        ("upright", &all.upright),
        ("electric", &all.electric),
    ] {
        let mut e = idle_engine(set.as_ref().expect("loads"));
        per_block(&mut e, 2_000);
        let idle = per_block(&mut e, 20_000);
        for key in [60, 64, 67] {
            e.note_on(key, 100.0, 0);
        }
        let chord = per_block(&mut e, 200);
        eprintln!(
            "[idle] {name}: {idle:.2} us per {BLOCK}-frame block idle, {chord:.1} us with a chord"
        );
    }

    let db = |x: f32| 20.0 * f64::from(x).max(1e-9).log10();
    let levels = |set: &Arc<piano_core::SoundSet>, mechanics: f64| {
        let engine = || {
            let caps = piano_core::Caps {
                polyphony: 64,
                variation: false,
                ..Default::default()
            };
            let mut e = piano_core::Engine::new(set.clone(), caps, 48_000.0);
            e.set_mechanics(mechanics);
            e
        };
        let peak = |e: &mut piano_core::Engine| {
            let (mut l, mut r) = (vec![0.0f32; 24_000], vec![0.0f32; 24_000]);
            e.render(&mut l, &mut r);
            l.iter().chain(&r).fold(0.0f32, |m, s| m.max(s.abs()))
        };
        let mut e = engine();
        e.note_on(60, 100.0, 0);
        let reference = peak(&mut e);
        let mut e = engine();
        e.hold_silently(60, 0);
        e.note_off(60, 100.0, 0);
        let release = peak(&mut e);
        let mut e = engine();
        e.set_pedal(1.0, 0);
        let pedal = peak(&mut e);
        (db(release) - db(reference), db(pedal) - db(reference))
    };
    let grand = all.grand.as_ref().expect("grand");
    let upright = all.upright.as_ref().expect("upright");
    for mechanics in [0.3, 1.0] {
        let (g, u) = (levels(grand, mechanics), levels(upright, mechanics));
        eprintln!(
            "[noises] Mechanics {mechanics}: release grand {:.1} upright {:.1} dB re v100 C4; \
             pedal grand {:.1} upright {:.1}",
            g.0, u.0, g.1, u.1
        );
        assert!(
            (g.0 - u.0).abs() < 2.0,
            "release noise at Mechanics {mechanics}"
        );
        assert!(
            (g.1 - u.1).abs() < 2.0,
            "pedal noise at Mechanics {mechanics}"
        );
    }
}
