//! Chaos on the basic waveforms (`chaos_osc::analog`) as the synth plays
//! it: independent of the buffer size, replayed exactly after a reset,
//! clearly heard, and wider.

use super::test_support::{Ev, EventList, TestSynth};
use super::*;
use chaos_osc::basic::BasicWave;
use chaos_osc::waveform::OscWave;

/// A saw on Osc 1, a sine on Osc 2, a three-voice block stack on Osc 3,
/// each at `chaos`; a chord.
fn analog_patch(chaos: f64) -> Vec<Ev> {
    let wave = |w: BasicWave| params::wave_value(OscWave::Basic(w));
    vec![
        Ev::Param(osc_wave(0), wave(BasicWave::Saw)),
        Ev::Param(osc_wave(1), wave(BasicWave::Sine)),
        Ev::Param(osc_wave(2), wave(BasicWave::Block)),
        Ev::Param(osc_level(0), 0.5),
        Ev::Param(osc_level(1), 0.5),
        Ev::Param(osc_level(2), 0.5),
        Ev::Param(PARAM_UNISON_VOICES, 3.0),
        Ev::Param(osc_freedom(0), chaos),
        Ev::Param(osc_freedom(1), chaos),
        Ev::Param(osc_freedom(2), chaos),
        Ev::On(45, 0.9),
        Ev::On(52, 0.9),
        Ev::On(57, 0.9),
    ]
}

/// `frames` of the patch rendered in blocks of `block` frames.
fn play(synth: &TestSynth, patch: &[Ev], frames: usize, block: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
    let mut first = true;
    while out_l.len() < frames {
        let n = block.min(frames - out_l.len());
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        let events = if first {
            EventList::new(patch)
        } else {
            EventList::new(&[])
        };
        first = false;
        synth.process(&mut l, &mut r, &events);
        out_l.extend_from_slice(&l);
        out_r.extend_from_slice(&r);
    }
    (out_l, out_r)
}

/// Drift steps and jitter draws run on the voice's own clock, never per
/// host block: the same notes render the same at any buffer size.
#[test]
fn analog_chaos_does_not_depend_on_the_buffer_size() {
    let patch = analog_patch(0.9);
    let frames = 24_000;
    let reference = play(&TestSynth::new(), &patch, frames, 256);
    for block in [64, 1000] {
        assert!(
            play(&TestSynth::new(), &patch, frames, block) == reference,
            "block {block}"
        );
    }
}

/// After a reset (the host's Stop) the same notes draw the same analog
/// character: playback, export and freeze from one start match.
#[test]
fn reset_replays_the_analog_character_exactly() {
    let patch = analog_patch(1.0);
    let synth = TestSynth::new();
    let first = play(&synth, &patch, 12_000, 256);
    synth.plugin().reset();
    assert!(play(&synth, &patch, 12_000, 256) == first);
}

/// Chaos is heard: 80 % differs clearly from 0, and makes the patch wider
/// (more side against mid).
#[test]
fn chaos_is_heard_and_widens_the_sound() {
    let frames = 24_000;
    let (cl, cr) = play(&TestSynth::new(), &analog_patch(0.0), frames, 256);
    let (al, ar) = play(&TestSynth::new(), &analog_patch(0.8), frames, 256);
    let energy = |x: &[f32]| x.iter().map(|&v| v as f64 * v as f64).sum::<f64>();
    let diff: Vec<f32> = cl.iter().zip(&al).map(|(a, b)| a - b).collect();
    let change_db = 10.0 * (energy(&diff) / energy(&cl)).log10();
    assert!(
        change_db > -20.0,
        "Chaos 0.8 only {change_db:.1} dB from Chaos 0"
    );
    let side = |l: &[f32], r: &[f32]| {
        let s: Vec<f32> = l.iter().zip(r).map(|(a, b)| a - b).collect();
        let m: Vec<f32> = l.iter().zip(r).map(|(a, b)| a + b).collect();
        10.0 * (energy(&s) / energy(&m)).log10()
    };
    let (clean, analog) = (side(&cl, &cr), side(&al, &ar));
    assert!(
        analog > clean + 3.0,
        "side/mid {clean:.1} dB clean, {analog:.1} dB analog"
    );
}
