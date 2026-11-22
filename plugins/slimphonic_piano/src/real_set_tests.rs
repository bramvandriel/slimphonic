//! `#[ignore]`d: the plugin made through the test host as the app makes it, playing the real
//! sound set from `sounds/` (only when `sounds/grand/manifest.json` exists). Run in release:
//! `cargo test --release real_set_end_to_end -- --ignored --nocapture`.

use super::*;
use crate::test_set::REAL_SOUNDS;
use clap_test_host::{EventList, TestPlugin, TimedEvent};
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
