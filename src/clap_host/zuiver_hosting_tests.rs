//! Zuiver's readout through the real host: the extension is fetched at load and polled after
//! each block into `PluginReadouts::zuiver`.

use super::*;
use crate::note_log::{TapEvent, TapKind};

use crate::plugin_host_tests::{
    bundled_slot, half_rise, precise_zuiver, set_control as set, through, BLOCK, RATE,
};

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

type Slot = Arc<crate::effects::EffectSlot>;

fn fast() -> Slot {
    bundled_slot("slimphonic_zuiver", "zuiver.clap", None)
}

/// Precise arriving as a reopened song brings it: saved state restored at load.
fn precise_from_saved_state() -> Slot {
    let saved = precise_zuiver()
        .save_state(None)
        .expect("Zuiver saves state");
    bundled_slot("slimphonic_zuiver", "zuiver.clap", Some(&saved))
}

/// A slot set to correct a voice a quarter tone sharp toward A at `amount`, with the restart
/// and the latency poll the app's per-frame pass would have made (no sleep: the plugin
/// announces its latency through the host's `latency_changed`).
fn ready(slot: &Slot, amount: f32) {
    set(slot, "Notes", ONLY_A);
    set(slot, "MIDI", 0.0);
    set(slot, "Amount", amount);
    through(slot, &[0.0; 4096]);
    if slot.readouts.take_attention() & crate::plugin_readouts::ATTENTION_RESTART != 0 {
        slot.service_restart(None);
    }
    slot.refresh_latency();
}

/// The off-pitch voice, 50 cents above A 220, at peak about 0.5.
fn sharp_voice(frames: usize) -> Vec<f32> {
    voice(220.0 * 2f32.powf(0.5 / 12.0), frames)
}

/// Where the voice's level steps from 0.1 to 0.5, after the shifter has run on it a second.
const STEP: usize = RATE as usize;

/// What the host holds as the slot's latency, and how much later the output's level step falls
/// than the input's.
fn cached_and_measured(slot: &Slot) -> (usize, usize) {
    let mut input = sharp_voice(STEP + 24_000);
    input[..STEP].iter_mut().for_each(|s| *s *= 0.2);
    let output = through(slot, &input);
    let cached = slot.latency.load(Ordering::Relaxed) as usize;
    (cached, half_rise(&output) - half_rise(&input))
}

/// The delay the engine compensates is the delay the audio has, in each Mode, however Precise
/// came about, untouched (Amount 0), corrected while the shifter is shifting, and after the
/// host slept the quiet plugin (it does after a second of silence). Each row's tolerance is
/// what its DSP allows: Fast resynthesises voiced audio from grains that can sit up to half
/// a period (of the 226 Hz test voice) off their source (`crates/psola`); Precise correcting
/// smears a level step over a 4096-frame window at a 1024-frame interval (`crates/stretch`);
/// Precise at Amount 0 maps with ratio 1, which skips the mapping: exact.
#[test]
fn zuiver_delays_the_audio_by_the_latency_the_slot_holds() {
    type Make = fn() -> Slot;
    const FAST: usize = RATE as usize / 226 / 2;
    // Measured +65; a margin to 128, half a 256-frame block.
    const SMEARED: usize = 128;
    let cases: [(&str, Make, f32, usize, usize); 7] = [
        ("Fast, Amount 0", fast, 0.0, 0, FAST),
        ("Fast, correcting", fast, 100.0, 0, FAST),
        ("Precise by parameter, Amount 0", precise_zuiver, 0.0, 0, 0),
        (
            "Precise by parameter, correcting",
            precise_zuiver,
            100.0,
            0,
            SMEARED,
        ),
        (
            "Precise from state, Amount 0",
            precise_from_saved_state,
            0.0,
            0,
            0,
        ),
        (
            "Precise from state, correcting",
            precise_from_saved_state,
            100.0,
            0,
            SMEARED,
        ),
        (
            "Precise after 2 s of silence",
            precise_zuiver,
            100.0,
            2 * RATE as usize,
            SMEARED,
        ),
    ];
    let mut off = Vec::new();
    for (label, make, amount, quiet, tolerance) in cases {
        let slot = make();
        ready(&slot, amount);
        if quiet > 0 {
            through(&slot, &vec![0.0; quiet]);
            assert_eq!(
                slot.with_clap_effect_mut(|e| e.is_asleep_for_test()),
                Some(true)
            );
        }
        let (cached, measured) = cached_and_measured(&slot);
        if cached.abs_diff(measured) > tolerance {
            off.push(format!("{label}: holds {cached}, audio {measured} late"));
        }
    }
    assert!(off.is_empty(), "{off:?}");
}

/// The pitch in cents against A 220 over `x` by autocorrelation (period 150..300 frames,
/// refined by a parabola), `f32::NAN` for silence.
fn cents_from_a(x: &[f32]) -> f32 {
    let n = x.len() - 301;
    let corr = |lag: usize| (0..n).map(|i| x[i] * x[i + lag]).sum::<f32>();
    let scores: Vec<f32> = (149..=301).map(corr).collect();
    let best = (1..scores.len() - 1)
        .max_by(|&a, &b| scores[a].total_cmp(&scores[b]))
        .unwrap();
    if scores[best] <= 1e-6 {
        return f32::NAN;
    }
    let (a, b, c) = (scores[best - 1], scores[best], scores[best + 1]);
    let lag = (best + 149) as f32 + 0.5 * (a - c) / (a - 2.0 * b + c);
    1200.0 * (RATE as f32 / lag / 220.0).log2()
}

/// How long after its held latency the corrected voice's pitch settles within 10 cents of A,
/// for good (each analysis window labelled by its centre): Fast corrects at once (40 ms),
/// Precise limits the correction to 1200 cents a second, so the 40 cents down to the 10-cent
/// threshold take 33 ms of slew plus Glide's lead-in; the bound is 60 ms.
#[test]
fn the_corrected_pitch_lands_within_40_ms_for_fast_and_60_for_precise_of_the_held_latency() {
    const WINDOW: usize = 1536;
    let landing_ms = |slot: Slot| {
        ready(&slot, 100.0);
        let gate = 12_000;
        let mut input = sharp_voice(gate + 72_000);
        input[..gate].fill(0.0);
        let output = through(&slot, &input);
        let held = slot.latency.load(Ordering::Relaxed) as usize;
        let settled: Vec<bool> = (gate..output.len() - WINDOW)
            .step_by(256)
            .map(|s| cents_from_a(&output[s..s + WINDOW]).abs() <= 10.0)
            .collect();
        assert!(settled.last() == Some(&true), "never settles");
        let first = settled.iter().rposition(|ok| !ok).map_or(0, |i| i + 1);
        ((gate + first * 256 + WINDOW / 2).saturating_sub(gate + held)) as f32 * 1000.0
            / RATE as f32
    };
    let (fast, precise) = (landing_ms(fast()), landing_ms(precise_zuiver()));
    assert!(
        fast <= 40.0 && precise <= 60.0,
        "Fast {fast} ms, Precise {precise} ms"
    );
}
