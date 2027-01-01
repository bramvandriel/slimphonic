//! One envelope per oscillator: it scales what the oscillator sends as cross-modulation and
//! what is heard of it, and a voice ends when the last of the three does.

use super::plugin_tests::{chaos_under_fm, env_all, hold_c3, new_synth, param};
use super::*;
use crate::lfo::{LfoShape, OscTarget};
use chaos_osc::basic::BasicWave;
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
    // The envelope applies once: a sender at Sustain 0.5 sends half (a squared one, a quarter).
    let half = peak(&modulated(MOD_RM, 0.5)) / peak(&rm1);
    assert!(
        (half - 0.5).abs() < 0.01,
        "RM at 0.5 is half of RM at 1: {half}"
    );
    // Heard: Osc 2 alone at Sustain 0.5 peaks at half of Sustain 1.
    let heard = |sustain: f64| {
        let mut patch = vec![
            param(osc_wave(1), SINE_WAVE),
            param(osc_level(0), 0.0),
            param(osc_level(1), 1.0),
        ];
        patch.extend(level_of(1, sustain));
        peak(&hold_c3(&new_synth(), &patch, 20).0[FRAMES..])
    };
    let level = heard(0.5) / heard(1.0);
    assert!(
        (level - 0.5).abs() < 0.01,
        "heard at Sustain 0.5 is half: {level}"
    );
}

/// FM into a chaos target stays on the note while the sender's envelope is small (a slow Attack,
/// a Release): the pitch correction divides by the mean of the modulation actually sent.
/// Measured: Amount 0.5 Attack -0.8 cents, Release +0.7; Amount 1 Attack -1.0, Release +3.2
/// (-51.7 in the Attack at 0.5 with the correction held at full depth).
#[test]
fn fm_into_a_chaos_target_stays_on_the_note_while_the_sender_fades() {
    // The pitch of the mid over frames `from..from + 4096` of C3 held for 100 blocks, then
    // released for 40.
    let cents = |patch: &[TimedEvent], from: usize| {
        let synth = new_synth();
        let (mut l, mut r) = hold_c3(&synth, patch, 100);
        let (mut bl, mut br) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        let off = [TimedEvent::Off(0, 48)];
        for b in 0..40 {
            let events = EventList::new(if b == 0 { &off[..] } else { &[] });
            synth.process_events(None, &mut bl, &mut br, &events);
            l.extend_from_slice(&bl);
            r.extend_from_slice(&br);
        }
        let mid: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
        let (period, _) =
            chaos_osc::analysis::measure_period(&mid[from..from + 4096], SR / C3_HZ, 8);
        chaos_osc::analysis::cents(SR / period, C3_HZ)
    };
    let mut report = String::new();
    for amount in [0.5, 1.0] {
        let mut patch = chaos_under_fm(0, amount, BasicWave::Sine, 0.0);
        patch.push(param(osc_env(1, ENV_RELEASE), 2000.0));
        // A 500 ms Attack: the first 100 ms of it, the sender near 0.
        let slow = [param(osc_env(0, ENV_ATTACK), 500.0)];
        let attack = cents(&[&patch[..], &slow].concat(), 600);
        // A 100 ms Release, from the key up at 100 blocks: from about 20 ms after it, the sender
        // fading through the window.
        let fast = [param(osc_env(0, ENV_RELEASE), 100.0)];
        let release = cents(&[&patch[..], &fast].concat(), 100 * FRAMES + 1000);
        report += &format!("Amount {amount}: Attack {attack:+.1} cents, Release {release:+.1}\n");
        assert!(attack.abs() < 5.0 && release.abs() < 5.0, "{report}");
    }
}

/// The pitch correction reads the Mod amount the frame really uses, the LFO -> Osc row's offset
/// included, also from a knob at 0: a square row raises the Amount at half a cycle (0.5 s), and
/// the 80 ms after the jump stay near the note. Measured: +10.4 and +10.7 cents. The two 20 ms
/// one-poles see the bend's ripple at the sender's frequency grow at once and answer with a
/// decaying offset whose sign follows the sender's phase at the step (the same jump 92, 183 and
/// 275 frames later: +4.6, -5.6, -6.0 cents; +1.1 from 4,000 frames after it). With the knob's
/// amount in the I0 the pitch was off by 50 cents and more.
#[test]
fn fm_into_a_chaos_target_stays_on_the_note_while_an_lfo_row_moves_the_amount() {
    let mod_amount_row = OscTarget::MOD_ROW
        .iter()
        .position(|t| *t == OscTarget::ModAmount)
        .unwrap() as f64;
    let square = LfoShape::OSC_ROW
        .iter()
        .position(|s| *s == LfoShape::Square)
        .unwrap() as f64;
    let jump = (SR * 0.5) as usize;
    let (mut report, mut failed) = (String::new(), false);
    for (knob, depth) in [(0.2, 40.0), (0.0, 50.0)] {
        let mut patch = chaos_under_fm(0, knob, BasicWave::Sine, 0.0);
        patch.extend([
            param(PARAM_OSC_LFO_SHAPE, square),
            param(PARAM_OSC_LFO_RATE, 1.0),
            param(osc_lfo_target(0), mod_amount_row),
            param(osc_lfo_depth(0), depth),
        ]);
        let synth = new_synth();
        let (l, r) = hold_c3(&synth, &patch, (jump + 4096) / FRAMES + 1);
        let mid: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
        let window = &mid[jump + 100..jump + 100 + 3840];
        let (period, _) = chaos_osc::analysis::measure_period(window, SR / C3_HZ, 8);
        let cents = chaos_osc::analysis::cents(SR / period, C3_HZ);
        report += &format!("Knob {knob}, row {depth} %: {cents:+.1} cents\n");
        failed |= cents.abs() >= 15.0;
    }
    assert!(!failed, "{report}");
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
    patch.extend([
        param(osc_env(1, ENV_RELEASE), 4000.0),
        param(osc_level(1), 1.0),
    ]);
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
        param(osc_env(0, ENV_DECAY), 20.0),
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

/// Osc 1 and 3 release in 5 ms and Osc 2 in 1 s, every envelope at full Sustain; Osc 1 and 3 at
/// `levels` (Osc 2 silent), Osc 2 into Osc 3 by `fm` Amount (0: no route). Whether the voice is
/// still alive 100 ms after the key is up.
fn lives_on_after_note_off(levels: [f64; 2], fm: f64) -> bool {
    let synth = new_synth();
    let mut patch = env_all(ENV_RELEASE, 5.0).to_vec();
    patch.extend(env_all(ENV_ATTACK, 0.0));
    patch.extend(env_all(ENV_DECAY, 0.0));
    patch.extend(env_all(ENV_SUSTAIN, 1.0));
    patch.extend([
        param(osc_env(1, ENV_RELEASE), 1000.0),
        param(osc_level(0), levels[0]),
        param(osc_level(1), 0.0),
        param(osc_level(2), levels[1]),
        param(mod_type(1), MOD_FM as f64),
        param(mod_amount(1), fm),
    ]);
    patch.push(TimedEvent::On(0, 48, 1.0));
    run(&synth, &patch, FRAMES);
    run(&synth, &[TimedEvent::Off(0, 48)], FRAMES);
    (0..20).for_each(|_| _ = run(&synth, &[], FRAMES));
    audio(&synth).voices[0].alive
}

/// Only an oscillator that is heard, or modulates one that contributes, keeps a released voice
/// alive.
#[test]
fn only_contributing_oscillators_keep_a_released_voice_alive() {
    let cases = [
        ("a silent Osc 2 modulating nothing", [1.0, 1.0], 0.0, false),
        (
            "a silent Osc 2 modulating a heard Osc 3",
            [1.0, 1.0],
            0.5,
            true,
        ),
        (
            "a silent Osc 2 modulating a silent Osc 3",
            [1.0, 0.0],
            0.5,
            false,
        ),
    ];
    for (name, levels, fm, alive) in cases {
        assert_eq!(lives_on_after_note_off(levels, fm), alive, "{name}");
    }
}

/// With no oscillator heard, the voice finishes on the note-off frame: its fade is running.
#[test]
fn with_nothing_contributing_a_voice_finishes_at_the_note_off() {
    let synth = new_synth();
    let mut patch = env_all(ENV_RELEASE, 1000.0).to_vec();
    patch.extend(
        (0..NUM_OSC)
            .map(|o| param(osc_level(o), 0.0))
            .chain([TimedEvent::On(0, 48, 1.0)]),
    );
    run(&synth, &patch, FRAMES);
    let fade = |synth| audio(synth).voices[0].steal_left;
    assert_eq!(fade(&synth), 0, "a held note does not finish");
    run(&synth, &[TimedEvent::Off(0, 48)], 1);
    assert!(fade(&synth) > 0, "it finished at the note-off");
}

/// Halfway through a 100 ms Attack at tension 0.5, a heard oscillator's envelope is on its curve
/// and a non-contributing one's on the straight line.
#[test]
fn a_non_contributing_oscillator_gets_no_curve() {
    let synth = new_synth();
    let mut patch = env_all(ENV_ATTACK, 100.0).to_vec();
    patch.extend(env_all(ENV_ATTACK_TENSION, 0.5));
    patch.extend((0..NUM_OSC).map(|o| param(osc_level(o), (o == 0) as u8 as f64)));
    patch.push(TimedEvent::On(0, 48, 1.0));
    run(&synth, &patch, 50 * 48);
    let v = &audio(&synth).voices[0];
    assert_eq!(v.contributes, [true, false, false]);
    assert!(
        (v.env[1].level() - 0.5).abs() < 1e-3,
        "{}",
        v.env[1].level()
    );
    assert!(v.env[0].level() < 0.45, "{}", v.env[0].level());
}

/// With the default tensions a Decay drops fast first: a quarter of the way to Sustain 0 the
/// level is near 0.44, where a straight line would be at 0.75.
#[test]
fn a_default_decay_is_curved_not_straight() {
    let synth = new_synth();
    let mut patch = env_all(ENV_DECAY, 500.0).to_vec();
    patch.extend(env_all(ENV_SUSTAIN, 0.0));
    patch.push(TimedEvent::On(0, 48, 1.0));
    run(&synth, &patch, 125 * 48);
    let level = audio(&synth).voices[0].env[0].level();
    assert!(level < 0.55, "{level}");
}
