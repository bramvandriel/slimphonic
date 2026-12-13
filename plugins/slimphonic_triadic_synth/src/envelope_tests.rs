//! One envelope per oscillator: it scales what the oscillator sends as cross-modulation and
//! what is heard of it, and a voice ends when the last of the three does.

use super::plugin_tests::{env_all, hold_c3, new_synth, param};
use super::*;
use clap_test_host::{EventList, TestPlugin, TimedEvent};

const FRAMES: usize = 256;
const SR: f64 = 48_000.0;
/// C3, the note `hold_c3` plays.
const C3_HZ: f64 = 130.81;

fn audio(synth: &TestPlugin) -> &AudioState {
    // SAFETY: nothing else processes this instance while it's read here.
    unsafe { Plugin::audio_of(synth.ptr()) }
}

/// One block of `frames` frames with `events`; the left channel and the process status.
fn run(synth: &TestPlugin, events: &[TimedEvent], frames: usize) -> (Vec<f32>, i32) {
    let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
    let status = synth.process_events(None, &mut l, &mut r, &EventList::new(events));
    (l, status)
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

/// An envelope jumping straight to `sustain`.
fn level_of(o: usize, sustain: f64) -> [TimedEvent; 3] {
    [
        param(osc_env(o, ENV_ATTACK), 0.0),
        param(osc_env(o, ENV_DECAY), 0.0),
        param(osc_env(o, ENV_SUSTAIN), sustain),
    ]
}

/// Osc 1 (silent) modulating Osc 2 (a sine at full level) by `kind` at Amount 0.5, Osc 1's
/// envelope held at `sender`: Osc 2's left channel once both have settled.
fn modulated(kind: i32, sender: f64) -> Vec<f32> {
    let mut patch = vec![
        param(osc_wave(0), SINE_WAVE),
        param(osc_wave(1), SINE_WAVE),
        param(osc_level(0), 0.0),
        param(osc_level(1), 1.0),
        param(mod_type(0), kind as f64),
        param(mod_amount(0), 0.5),
    ];
    patch.extend(level_of(0, sender));
    patch.extend(level_of(1, 1.0));
    hold_c3(&new_synth(), &patch, 20).0[FRAMES..].to_vec()
}

/// A sender's envelope scales the modulation it sends: at 0 an FM target plays unmodulated, an
/// AM target at full level, an RM target is silent; at 1 each is modulated.
#[test]
fn a_sender_s_envelope_scales_the_modulation_it_sends() {
    let off = modulated(0, 1.0);
    let (fm0, fm1) = (modulated(MOD_FM, 0.0), modulated(MOD_FM, 1.0));
    assert_eq!(fm0, off, "FM at envelope 0 is unmodulated");
    let diff: f32 = fm1.iter().zip(&off).map(|(a, b)| (a - b).abs()).sum();
    assert!(
        diff > 0.2 * fm1.len() as f32 * peak(&off) / 4.0,
        "FM at 1: {diff}"
    );
    let (am0, am1) = (modulated(MOD_AM, 0.0), modulated(MOD_AM, 1.0));
    assert_eq!(am0, off, "AM at envelope 0 plays at full level");
    assert!(peak(&am1) > 1.3 * peak(&off), "AM at 1 swells to 1.5x");
    let (rm0, rm1) = (modulated(MOD_RM, 0.0), modulated(MOD_RM, 1.0));
    assert_eq!(peak(&rm0), 0.0, "RM at envelope 0 is silent");
    let share = peak(&rm1) / peak(&off);
    assert!(
        (0.3..0.7).contains(&share),
        "RM at 1 is Amount times the target: {share}"
    );
}

/// The share of `x`'s energy within two bins of `f0`.
fn carrier_share(x: &[f32], f0: f64) -> f64 {
    let n = x.len();
    let window = fft::hann_window(n);
    let p = fft::power_spectrum_with_twiddles(x, &window, &fft::precompute_twiddles(n));
    let bin = (f0 / (SR / n as f64)).round() as usize;
    let carrier: f64 = p[bin - 2..=bin + 2].iter().map(|&v| v as f64).sum();
    carrier / p.iter().map(|&v| v as f64).sum::<f64>()
}

/// A short Osc 1 envelope takes the FM off the carrier while the carrier still sounds: its
/// spectrum falls to the pure sine.
#[test]
fn a_short_modulator_envelope_makes_the_carrier_s_spectrum_fall() {
    let mut patch = vec![
        param(osc_wave(0), SINE_WAVE),
        param(osc_wave(1), SINE_WAVE),
        param(osc_level(0), 0.0),
        param(osc_level(1), 1.0),
        param(mod_type(0), MOD_FM as f64),
        param(mod_amount(0), 1.0),
        param(osc_env(0, ENV_DECAY), 40.0),
        param(osc_env(0, ENV_SUSTAIN), 0.0),
    ];
    patch.extend(level_of(1, 1.0));
    let l = hold_c3(&new_synth(), &patch, 40).0;
    let (early, late) = (&l[..1024], &l[l.len() - 1024..]);
    assert!(peak(late) > 0.05, "the carrier still sounds");
    let (before, after) = (carrier_share(early, C3_HZ), carrier_share(late, C3_HZ));
    assert!(before < 0.7 && after > 0.98, "{before} falls to {after}");
}

/// A voice whose oscillators release at 5 ms, 4 s and 5 ms: Osc 1 is long idle, the voice is
/// released and alive.
fn one_long_release() -> Vec<TimedEvent> {
    let mut patch = env_all(ENV_RELEASE, 5.0).to_vec();
    patch.push(param(osc_env(1, ENV_RELEASE), 4000.0));
    patch
}

/// The key is up for the whole voice, whichever envelope still runs: stealing takes it as a
/// released voice, Legato starts a fresh note, a repeated key leaves it ringing.
#[test]
fn a_voice_with_one_short_and_one_long_release_counts_as_released() {
    let on_off = |first: &[TimedEvent], mode: f64| {
        let synth = new_synth();
        let mut events = one_long_release();
        events.push(param(PARAM_VOICE_MODE, mode));
        events.extend_from_slice(first);
        run(&synth, &events, FRAMES);
        run(&synth, &[], FRAMES);
        synth
    };
    // Poly, Voices 2, the older key held and the newer released: a new note takes the released.
    let synth = on_off(
        &[
            param(PARAM_VOICES, 2.0),
            TimedEvent::On(0, 60, 1.0),
            TimedEvent::On(0, 64, 1.0),
            TimedEvent::Off(100, 64),
        ],
        0.0,
    );
    let released = audio(&synth).voices.iter().find(|v| v.note == 64).unwrap();
    assert!(released.released && released.alive && released.env[0].is_idle());
    run(&synth, &[TimedEvent::On(0, 67, 1.0)], FRAMES);
    let kept: Vec<u8> = audio(&synth)
        .voices
        .iter()
        .filter(|v| v.is_sounding())
        .map(|v| v.note)
        .collect();
    assert!(
        kept.contains(&60) && kept.contains(&67) && !kept.contains(&64),
        "{kept:?}"
    );
    // The same key again: the released voice rings on beside the new one.
    let synth = on_off(&[TimedEvent::On(0, 60, 1.0), TimedEvent::Off(100, 60)], 0.0);
    run(&synth, &[TimedEvent::On(0, 60, 1.0)], FRAMES);
    let voices = &audio(&synth).voices;
    assert_eq!(voices.iter().filter(|v| v.alive).count(), 2);
    assert!(voices.iter().all(|v| v.steal_left == 0));
    // Legato: a note after the release starts fresh, on its pitch, every envelope again.
    let synth = on_off(
        &[
            param(PARAM_GLIDE, 50.0),
            TimedEvent::On(0, 60, 1.0),
            TimedEvent::Off(100, 60),
        ],
        2.0,
    );
    run(&synth, &[TimedEvent::On(0, 64, 1.0)], 1);
    let a = audio(&synth);
    let v = &a.voices[a.mono_voice.unwrap()];
    assert_eq!((v.pitch, v.glide_frames, v.released), (64.0, 0, false));
}

/// An envelope at Sustain 0 stays alive until the key is up, so a comb rings on while it is
/// held; the voice ends within the finish fade after the note-off.
#[test]
fn a_comb_rings_while_the_key_is_held_at_sustain_0() {
    let synth = new_synth();
    let mut patch = vec![
        param(PARAM_FILTER_TYPE, FILTER_C1 as f64),
        param(PARAM_FILTER_RESONANCE, 90.0),
        param(osc_env(0, ENV_ATTACK), 0.0),
        param(osc_env(0, ENV_DECAY), 5.0),
        param(osc_env(0, ENV_SUSTAIN), 0.0),
        TimedEvent::On(0, 48, 1.0),
    ];
    patch.extend(env_all(ENV_RELEASE, 5.0));
    run(&synth, &patch, FRAMES);
    for _ in 0..40 {
        run(&synth, &[], FRAMES);
    }
    assert!(audio(&synth).voices[0].alive, "a held note never finishes");
    assert!(peak(&run(&synth, &[], FRAMES).0) > 1e-3, "the comb rings");
    run(&synth, &[TimedEvent::Off(0, 48)], FRAMES);
    run(&synth, &[], FRAMES);
    assert!(
        !audio(&synth).voices[0].alive,
        "released, it ends within the fade"
    );
}

/// The finish starts the 3 ms fade; its slot is not handed out meanwhile and the plugin does
/// not sleep until it is over.
#[test]
fn a_finish_fade_slot_is_not_reused_and_the_plugin_does_not_sleep_mid_fade() {
    let start = |synth: &TestPlugin| {
        let mut events = env_all(ENV_RELEASE, 0.0).to_vec();
        events.extend([TimedEvent::On(0, 60, 1.0), TimedEvent::Off(200, 60)]);
        run(synth, &events, FRAMES);
    };
    let synth = new_synth();
    start(&synth);
    let fading = audio(&synth).voices[0];
    assert!(
        fading.alive && fading.steal_left > 0 && fading.released,
        "the fade runs"
    );
    // A note struck mid-fade takes the next slot; the fade carries on, not restarted.
    run(&synth, &[TimedEvent::On(0, 64, 1.0)], 10);
    let a = audio(&synth);
    assert_eq!(a.voices[1].note, 64);
    assert_eq!(a.voices[0].steal_left, fading.steal_left - 10);
    // Alone, the fading voice keeps the plugin awake until it is over, then it sleeps.
    let synth = new_synth();
    start(&synth);
    assert_eq!(run(&synth, &[], 40).1, CLAP_PROCESS_CONTINUE);
    assert!(audio(&synth).voices[0].alive);
    assert_eq!(run(&synth, &[], FRAMES).1, CLAP_PROCESS_SLEEP);
}
