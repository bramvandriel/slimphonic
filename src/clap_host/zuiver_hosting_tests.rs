//! Zuiver's readout through the real host: the extension is fetched at load and polled after
//! each block into `PluginReadouts::zuiver`.

use super::*;
use crate::note_log::{TapEvent, TapKind};

const BLOCK: usize = 256;
const RATE: u32 = 48_000;
/// Only A (pitch class 9) as Zuiver's Notes.
const ONLY_A: f32 = (1 << 9) as f32;
const KEY_E4: u8 = 64;

fn effect() -> (Box<dyn Effect>, Vec<crate::effects::EffectControl>) {
    let path = crate::plugin_library::bundled_clap("slimphonic_zuiver", "zuiver.clap");
    let info = plugins_in_file(&path)
        .expect("the bundled Zuiver scans")
        .remove(0);
    instantiate(&info, RATE, BLOCK).expect("Zuiver loads")
}

/// A voice-like tone: eight harmonics of `f0`, falling off, peak about 0.5.
fn voice(f0: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|n| {
            let t = n as f32 / RATE as f32;
            (1..=8)
                .map(|h| (std::f32::consts::TAU * f0 * h as f32 * t).sin() / h as f32)
                .sum::<f32>()
                * 0.3
        })
        .collect()
}

/// `seconds` of `tone` (mono, sent to both channels) through `effect`, one note event
/// at the first block when `note` is given.
fn play(effect: &mut Box<dyn Effect>, tone: &[f32], note: Option<TapEvent>) {
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    };
    crate::audio_role::run_as_audio_role(|| {
        for (n, chunk) in tone.as_chunks::<BLOCK>().0.iter().enumerate() {
            let mut buffer: Vec<f32> = chunk.iter().flat_map(|&s| [s, s]).collect();
            let notes: Vec<TapEvent> = note.filter(|_| n == 0).into_iter().collect();
            effect.set_notes(&notes);
            effect.set_transport(&transport, 0);
            effect.process(&mut buffer, 2, RATE);
        }
    });
}

fn readouts(effect: &mut Box<dyn Effect>) -> Arc<crate::plugin_readouts::PluginReadouts> {
    effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .expect("a real ClapEffect")
        .readouts()
}

#[test]
fn a_tone_through_zuiver_shows_the_pitch_heard_and_the_one_it_is_moved_to() {
    let (mut effect, controls) = effect();
    assert_eq!(
        readouts(&mut effect).zuiver(),
        None,
        "nothing before a block"
    );
    crate::effects::find_control(&controls, "Notes")
        .unwrap()
        .value
        .set(ONLY_A);
    crate::effects::find_control(&controls, "MIDI")
        .unwrap()
        .value
        .set(0.0);
    play(&mut effect, &voice(225.0, RATE as usize * 2), None);
    let r = readouts(&mut effect)
        .zuiver()
        .expect("the readout is polled");
    assert!(r.voiced, "{r:?}");
    assert!((r.heard_hz - 225.0).abs() < 3.0, "heard {}", r.heard_hz);
    assert!((r.output_hz - 220.0).abs() < 1.0, "output {}", r.output_hz);
}

#[test]
fn from_midi_with_nothing_played_moves_the_voice_to_no_note() {
    let (mut effect, controls) = effect();
    crate::effects::find_control(&controls, "Notes")
        .unwrap()
        .value
        .set(ONLY_A);
    crate::effects::find_control(&controls, "MIDI")
        .unwrap()
        .value
        .set(1.0);
    play(&mut effect, &voice(225.0, RATE as usize * 2), None);
    let r = readouts(&mut effect)
        .zuiver()
        .expect("the readout is polled");
    assert!(r.voiced, "{r:?}");
    assert_eq!(r.output_hz, 0.0, "no target, so no correction: {r:?}");
}

#[test]
fn a_played_note_sets_the_held_mask() {
    let (mut effect, controls) = effect();
    crate::effects::find_control(&controls, "MIDI")
        .unwrap()
        .value
        .set(1.0);
    let note = TapEvent::new(TapKind::NoteOn, KEY_E4, 0, 100.0, 0);
    play(&mut effect, &voice(225.0, RATE as usize / 2), Some(note));
    let r = readouts(&mut effect)
        .zuiver()
        .expect("the readout is polled");
    assert_eq!(r.held, 1 << (KEY_E4 % 12), "{r:?}");
}

use super::bundled_plugin_tests::{bundled_slot, set_control as set, through};

fn slot(state: Option<&crate::plugin_source::SavedPluginState>) -> Arc<crate::effects::EffectSlot> {
    bundled_slot("slimphonic_zuiver", "zuiver.clap", state)
}

/// The first frame whose 2 ms running peak reaches half the signal's steady peak.
fn half_rise(x: &[f32]) -> usize {
    let peak_at = |n: usize| {
        x[n.saturating_sub(95)..=n]
            .iter()
            .fold(0.0f32, |m, s| m.max(s.abs()))
    };
    let steady = (0..x.len()).map(peak_at).fold(0.0f32, f32::max);
    (0..x.len())
        .find(|&n| peak_at(n) >= steady / 2.0)
        .expect("a rise")
}

/// Precise chosen by the Mode parameter after load, and the restart it asks for run.
pub(crate) fn precise_by_parameter() -> Arc<crate::effects::EffectSlot> {
    let slot = slot(None);
    set(&slot, "Mode", 1.0);
    through(&slot, &[0.0; BLOCK]);
    assert!(
        slot.service_restart(None).is_some(),
        "Mode asks for a restart"
    );
    slot
}

/// Precise arriving as a reopened song brings it: saved state restored at load.
fn precise_from_saved_state() -> Arc<crate::effects::EffectSlot> {
    let saved = precise_by_parameter()
        .save_state(None)
        .expect("Zuiver saves state");
    slot(Some(&saved))
}

const GATE_ON: usize = 12_000;

/// What the host holds as the slot's latency, and where the output's rise falls against the
/// input's (a quarter-tone-sharp voice gated on at `GATE_ON`), with Zuiver correcting at `amount`.
fn cached_and_measured(slot: &Arc<crate::effects::EffectSlot>, amount: f32) -> (usize, usize) {
    set(slot, "Notes", ONLY_A);
    set(slot, "MIDI", 0.0);
    set(slot, "Amount", amount);
    // The app's per-frame pass once the plugin has run a while: a restart it asked for, and
    // the latency poll (due every 250 ms).
    through(slot, &[0.0; 4096]);
    std::thread::sleep(std::time::Duration::from_millis(300));
    if slot.readouts.take_attention() & crate::plugin_readouts::ATTENTION_RESTART != 0 {
        slot.service_restart(None);
    }
    slot.refresh_latency();
    let mut input = voice(220.0 * 2f32.powf(0.5 / 12.0), RATE as usize * 2);
    input[..GATE_ON].fill(0.0);
    let output = through(slot, &input);
    let cached = slot.latency.load(Ordering::Relaxed) as usize;
    (cached, half_rise(&output) - half_rise(&input))
}

/// The delay the engine compensates is the delay the audio has, in each Mode, however Precise
/// came about, with the voice untouched and corrected.
#[test]
fn zuiver_delays_the_audio_by_the_latency_the_slot_holds() {
    type Make = fn() -> Arc<crate::effects::EffectSlot>;
    let cases: [(&str, Make, f32); 6] = [
        ("Fast, Amount 0", || slot(None), 0.0),
        ("Fast, correcting", || slot(None), 100.0),
        ("Precise by parameter, Amount 0", precise_by_parameter, 0.0),
        (
            "Precise by parameter, correcting",
            precise_by_parameter,
            100.0,
        ),
        (
            "Precise from state, Amount 0",
            precise_from_saved_state,
            0.0,
        ),
        (
            "Precise from state, correcting",
            precise_from_saved_state,
            100.0,
        ),
    ];
    for (label, make, amount) in cases {
        let (cached, measured) = cached_and_measured(&make(), amount);
        eprintln!("{label}: held {cached}, measured {measured}");
        assert!(
            cached.abs_diff(measured) <= 48,
            "{label}: the slot holds {cached} frames, the audio is {measured} late"
        );
    }
}
