//! The LFO -> Osc as the synth plays it (`lfo.rs`): independent of the
//! buffer size, replayed after a reset, a zero depth bit-identical to no
//! row, and each destination heard.

use super::plugin_tests::{new_synth, param};
use super::*;
use crate::lfo::OscTarget;
use clap_test_host::{EventList, TestPlugin, TimedEvent};

/// `t`'s Target value on oscillator `o`'s row.
fn target_value_on(t: OscTarget, o: usize) -> f64 {
    OscTarget::row(o).iter().position(|&x| x == t).unwrap() as f64
}

fn target_value(t: OscTarget) -> f64 {
    target_value_on(t, 0)
}

/// Osc 1 a sine alone, its row at `target` and `depth`, a 4 Hz sine LFO,
/// Retrig or Free, one held A3.
fn one_row(target: OscTarget, depth: f64, retrig: bool) -> Vec<TimedEvent> {
    vec![
        param(osc_wave(0), SINE_WAVE),
        param(PARAM_OSC_LFO_RATE, 4.0),
        param(PARAM_OSC_LFO_RETRIG, if retrig { 1.0 } else { 0.0 }),
        param(osc_lfo_target(0), target_value(target)),
        param(osc_lfo_depth(0), depth),
        TimedEvent::On(0, 57, 1.0),
    ]
}

/// Every row busy: Osc 1 Level, Osc 2 Pan, Osc 3 Fine (a unison stack),
/// a phase-in, a chord.
fn every_row(retrig: bool, shape: f64) -> Vec<TimedEvent> {
    vec![
        param(PARAM_OSC_LFO_JITTER, if retrig { 0.0 } else { 0.9 }),
        param(osc_level(1), 0.6),
        param(osc_level(2), 0.5),
        param(PARAM_UNISON_VOICES, 3.0),
        param(osc_freedom(0), 0.7),
        param(PARAM_OSC_LFO_SHAPE, shape),
        param(PARAM_OSC_LFO_RATE, 7.3),
        param(PARAM_OSC_LFO_RETRIG, if retrig { 1.0 } else { 0.0 }),
        param(PARAM_OSC_LFO_PHASE_IN, 150.0),
        param(osc_lfo_target(0), target_value(OscTarget::Chaos)),
        param(osc_lfo_depth(0), 70.0),
        param(osc_lfo_target(1), target_value(OscTarget::Pan)),
        param(osc_lfo_depth(1), -100.0),
        param(osc_lfo_target(2), target_value_on(OscTarget::Fine, 2)),
        param(osc_lfo_depth(2), 60.0),
        TimedEvent::On(0, 48, 0.9),
        TimedEvent::On(0, 55, 0.9),
        TimedEvent::On(0, 64, 0.9),
    ]
}

/// The LFO runs on the voice's own grid and the Free cursor is read from
/// its last rate change: the same notes render the same at any buffer
/// size, Retrig and Free, smooth and stepped shapes.
#[test]
fn the_lfo_does_not_depend_on_the_buffer_size() {
    for (retrig, shape) in [(true, 0.0), (false, 0.0), (false, 4.0), (true, 5.0)] {
        let patch = every_row(retrig, shape);
        let reference = new_synth().render(&patch, 24_000, 256);
        for block in [64, 1000] {
            assert!(
                new_synth().render(&patch, 24_000, block) == reference,
                "retrig {retrig}, shape {shape}, block {block}"
            );
        }
    }
}

/// After a reset (the host's Stop) the shared Free cursor starts over:
/// the same notes play the same.
#[test]
fn reset_replays_the_lfo_exactly() {
    let patch = every_row(false, 4.0);
    let synth = new_synth();
    let first = synth.render(&patch, 12_000, 256);
    synth.reset();
    assert!(synth.render(&patch, 12_000, 256) == first);
}

/// A row at depth 0 runs no modulation: bit for bit the patch without it.
#[test]
fn a_zero_depth_row_is_no_row() {
    let plain = new_synth().render(&one_row(OscTarget::None, 0.0, true), 12_000, 256);
    for target in OscTarget::MOD_ROW {
        let row = new_synth().render(&one_row(target, 0.0, true), 12_000, 256);
        assert!(row == plain, "{target:?} at depth 0");
    }
}

/// Osc 3 alone, a five-voice saw stack at Detune `detune` and Width
/// `width`, its row at `target` and `depth`, a 3 Hz sine LFO, one held A3.
fn unison_row(target: OscTarget, depth: f64, detune: f64, width: f64) -> Vec<TimedEvent> {
    vec![
        param(osc_level(0), 0.0),
        param(osc_level(2), 0.8),
        param(osc_wave(2), SAW_WAVE),
        param(PARAM_UNISON_VOICES, 5.0),
        param(PARAM_UNISON_DETUNE, detune),
        param(PARAM_UNISON_WIDTH, width),
        param(PARAM_OSC_LFO_RATE, 3.0),
        param(osc_lfo_target(2), target_value_on(target, 2)),
        param(osc_lfo_depth(2), depth),
        TimedEvent::On(0, 57, 1.0),
    ]
}

/// Osc 3's own rows at depth 0 are no rows either, Detune and Width too.
#[test]
fn a_zero_depth_unison_row_is_no_row() {
    let plain = new_synth().render(&unison_row(OscTarget::None, 0.0, 30.0, 60.0), 12_000, 256);
    for target in OscTarget::UNISON_ROW {
        let row = new_synth().render(&unison_row(target, 0.0, 30.0, 60.0), 12_000, 256);
        assert!(row == plain, "{target:?} at depth 0");
    }
}

/// A Detune row spreads a stack the knob leaves in unison: at Detune 0
/// the five voices are one wave (Width 0, so mono) until the row moves
/// them apart. A negative depth pushes the Detune below 0 for the sine's
/// first half cycle (1/6 s at 3 Hz), which the range keeps at 0: bit for
/// bit the plain stack there, and spread in the second half.
#[test]
fn a_detune_row_spreads_the_unison() {
    let render = |depth: f64| {
        let (l, _) =
            new_synth().render(&unison_row(OscTarget::Detune, depth, 0.0, 0.0), 48_000, 256);
        l
    };
    let plain = render(0.0);
    let up = difference_db(&plain[4800..], &render(100.0)[4800..]);
    assert!(
        up > -6.0,
        "the detuned stack is {up:.1} dB from the unison one"
    );
    let down = render(-100.0);
    assert!(down[..7900] == plain[..7900], "kept at Detune 0");
    let second_half = difference_db(&plain[8200..15_800], &down[8200..15_800]);
    assert!(
        second_half > -6.0,
        "the second half only {second_half:.1} dB apart"
    );
}

/// A Width row opens a stack the knob keeps mono: at Width 0 left and
/// right are one signal; the row makes them differ.
#[test]
fn a_width_row_opens_the_stereo() {
    let (l, r) = new_synth().render(&unison_row(OscTarget::None, 0.0, 30.0, 0.0), 24_000, 256);
    assert!(l == r, "Width 0 is mono");
    let (l, r) = new_synth().render(&unison_row(OscTarget::Width, 100.0, 30.0, 0.0), 24_000, 256);
    let side = difference_db(&l[4800..], &r[4800..]);
    assert!(side > -20.0, "left and right differ by only {side:.1} dB");
}

/// A Detune or Width row renders the same at any buffer size.
#[test]
fn a_unison_row_does_not_depend_on_the_buffer_size() {
    for target in [OscTarget::Detune, OscTarget::Width] {
        let patch = unison_row(target, 70.0, 30.0, 60.0);
        let reference = new_synth().render(&patch, 24_000, 256);
        for block in [64, 1000] {
            assert!(
                new_synth().render(&patch, 24_000, block) == reference,
                "{target:?}, block {block}"
            );
        }
    }
}

/// A Chaos row on Noise moves its slope as the slider would: the white
/// noise (slope 0) turns darker where the LFO is up, its first
/// difference falling against its level.
#[test]
fn a_chaos_row_moves_the_noise_slope() {
    let noise = wave_value(chaos_osc::waveform::OscWave::Basic(
        chaos_osc::basic::BasicWave::Noise,
    ));
    let render = |depth: f64| {
        let mut patch = one_row(OscTarget::Chaos, depth, true);
        patch[0] = param(osc_wave(0), noise);
        new_synth().render(&patch, 24_000, 256).0
    };
    // Brightness: the first difference's RMS over the RMS, per 20 ms.
    let brightness = |x: &[f32]| -> Vec<f64> {
        x.chunks(960)
            .map(|w| {
                let rms = |v: &mut dyn Iterator<Item = f64>| {
                    let (sum, n) = v.fold((0.0, 0), |(s, n), y| (s + y * y, n + 1));
                    (sum / n as f64).sqrt()
                };
                let diff = rms(&mut w.windows(2).map(|p| (p[1] - p[0]) as f64));
                diff / rms(&mut w.iter().map(|&y| y as f64))
            })
            .collect()
    };
    let white = brightness(&render(0.0)[4800..]);
    let swept = brightness(&render(100.0)[4800..]);
    let min = |v: &[f64]| v.iter().cloned().fold(f64::MAX, f64::min);
    assert!(
        min(&swept) < 0.5 * min(&white),
        "darkest {:.3} against white {:.3}",
        min(&swept),
        min(&white)
    );
}

/// RMS per 10 ms window of the left channel.
fn window_rms(x: &[f32]) -> Vec<f64> {
    x.chunks(480)
        .map(|w| (w.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / w.len() as f64).sqrt())
        .collect()
}

/// A Level row is a tremolo: the level swings down from the setting.
#[test]
fn a_level_row_swings_the_level() {
    let (l, _) = new_synth().render(&one_row(OscTarget::Level, 100.0, true), 48_000, 256);
    let rms = window_rms(&l[9600..]);
    let (lo, hi) = rms
        .iter()
        .fold((f64::MAX, 0.0f64), |(a, b), &v| (a.min(v), b.max(v)));
    assert!(hi > 4.0 * lo, "level swing {lo:.4}..{hi:.4}");
}

/// A Pan row moves the sound between the channels.
#[test]
fn a_pan_row_moves_the_balance() {
    let (l, r) = new_synth().render(&one_row(OscTarget::Pan, 100.0, true), 48_000, 256);
    let (rl, rr) = (window_rms(&l[9600..]), window_rms(&r[9600..]));
    let balance: Vec<f64> = rl.iter().zip(&rr).map(|(a, b)| a - b).collect();
    let (lo, hi) = balance
        .iter()
        .fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
    assert!(lo < -0.1 && hi > 0.1, "balance {lo:.3}..{hi:.3}");
}

/// A Fine row bends the pitch: the period measured per 50 ms window
/// moves by several per cent at depth 100 (±100 cents is ±6 %).
#[test]
fn a_fine_row_bends_the_pitch() {
    let (l, _) = new_synth().render(&one_row(OscTarget::Fine, 100.0, true), 96_000, 256);
    let rates: Vec<f64> = l[9600..]
        .chunks(2400)
        .map(|w| w.windows(2).filter(|p| p[0] <= 0.0 && p[1] > 0.0).count() as f64)
        .collect();
    let (lo, hi) = rates
        .iter()
        .fold((f64::MAX, 0.0f64), |(a, b), &v| (a.min(v), b.max(v)));
    assert!(
        hi / lo > 1.05,
        "rising crossings per window {lo}..{hi} (A3 is 11 per 50 ms)"
    );
}

/// A Mod amount row moves the cross-mod: the FM'd Osc 2 sounds different
/// with it than without.
#[test]
fn a_mod_amount_row_moves_the_cross_mod() {
    let patch = |depth: f64| {
        vec![
            param(osc_level(0), 0.0),
            param(osc_level(1), 1.0),
            param(mod_type(0), MOD_FM as f64),
            param(mod_amount(0), 0.6),
            param(osc_lfo_target(0), target_value(OscTarget::ModAmount)),
            param(osc_lfo_depth(0), depth),
            TimedEvent::On(0, 57, 1.0),
        ]
    };
    let (a, _) = new_synth().render(&patch(0.0), 24_000, 256);
    let (b, _) = new_synth().render(&patch(100.0), 24_000, 256);
    let diff: f64 = a
        .iter()
        .zip(&b)
        .map(|(x, y)| ((x - y) as f64).powi(2))
        .sum();
    let power: f64 = a.iter().map(|&x| (x as f64).powi(2)).sum();
    assert!(10.0 * (diff / power).log10() > -20.0);
}

/// Osc 1 a sine with a Level row (a tremolo), Free or Retrig, synced at
/// 1/4 or free at 2 Hz (the same speed at 120 BPM), a held A3.
fn tremolo(sync: bool, retrig: bool) -> Vec<TimedEvent> {
    let mut patch = one_row(OscTarget::Level, 100.0, retrig);
    // After the row's own Rate (4 Hz), so these win.
    patch.extend([
        param(PARAM_OSC_LFO_RATE, 2.0),
        param(PARAM_OSC_LFO_SYNC, if sync { 1.0 } else { 0.0 }),
        param(PARAM_OSC_LFO_DIVISION, 7.0),
    ]);
    patch
}

/// The difference between two renders against the first's level, dB.
fn difference_db(a: &[f32], b: &[f32]) -> f64 {
    let diff: f64 = a.iter().zip(b).map(|(x, y)| ((x - y) as f64).powi(2)).sum();
    let power: f64 = a.iter().map(|&x| (x as f64).powi(2)).sum();
    10.0 * (diff / power).log10()
}

/// `frames` of `patch` in blocks of `block` frames, each with a playing
/// transport whose song position and tempo follow a tempo ramp from `bpm`
/// by `inc` BPM per frame, from beat 0.
fn play_synced(
    synth: &TestPlugin,
    patch: &[TimedEvent],
    frames: usize,
    block: usize,
    bpm: f64,
    inc: f64,
) -> Vec<f32> {
    let mut out = Vec::new();
    while out.len() < frames {
        let start = out.len() as f64;
        let n = block.min(frames - out.len());
        let beats = (bpm * start + inc * start * (start - 1.0).max(0.0) * 0.5) / (60.0 * 48_000.0);
        synth.set_transport(beats, bpm + inc * start, inc);
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        let events = EventList::new(if out.is_empty() { patch } else { &[] });
        synth.process_events(None, &mut l, &mut r, &events);
        out.extend_from_slice(&l);
    }
    out
}

/// Synced at 1/4 and 120 BPM the LFO runs at 2 Hz: Free reads the song
/// position (from beat 0, so phase 0 at the start, as the free cursor),
/// Retrig runs at the synced rate from note-on; each matches the free LFO
/// at 2 Hz within rounding.
#[test]
fn sync_follows_the_song_tempo() {
    for retrig in [false, true] {
        let (free, _) = new_synth().render(&tremolo(false, retrig), 48_000, 256);
        let synced = play_synced(
            &new_synth(),
            &tremolo(true, retrig),
            48_000,
            256,
            120.0,
            0.0,
        );
        let db = difference_db(&free, &synced);
        assert!(db < -80.0, "retrig {retrig}: synced {db:.1} dB from free");
    }
}

/// Under a tempo ramp the host's per-block positions differ in their last
/// bits with the buffer size, so a synced LFO renders the same within
/// -100 dB at any buffer size (bit for bit is the unsynced rule).
#[test]
fn a_synced_lfo_under_a_ramp_is_the_same_at_any_buffer_size() {
    for retrig in [false, true] {
        let patch = tremolo(true, retrig);
        let reference = play_synced(&new_synth(), &patch, 48_000, 256, 100.0, 0.0005);
        for block in [64, 1000] {
            let other = play_synced(&new_synth(), &patch, 48_000, block, 100.0, 0.0005);
            let db = difference_db(&reference, &other);
            assert!(db < -100.0, "retrig {retrig}, block {block}: {db:.1} dB");
        }
    }
}

/// A stopped song: Sync runs at the division's rate from the tempo the
/// host last gave (here none: 120 BPM), as Free at 2 Hz.
#[test]
fn a_stopped_song_runs_the_synced_lfo_at_the_division_s_rate() {
    let (free, _) = new_synth().render(&tremolo(false, false), 48_000, 256);
    let (synced, _) = new_synth().render(&tremolo(true, false), 48_000, 256);
    assert!(difference_db(&free, &synced) < -80.0);
}

/// Phase +50 % reads the LFO half a cycle on: a Level row's tremolo
/// runs opposite to the one at 0 (where one is loud the other is quiet).
#[test]
fn the_phase_knob_moves_the_lfo_half_a_cycle() {
    let render = |phase: f64| {
        let mut patch = one_row(OscTarget::Level, 100.0, true);
        patch.insert(0, param(PARAM_OSC_LFO_PHASE, phase));
        let (l, _) = new_synth().render(&patch, 48_000, 256);
        window_rms(&l[4800..])
    };
    let (a, b) = (render(0.0), render(50.0));
    let mean = |x: &[f64]| x.iter().sum::<f64>() / x.len() as f64;
    let (ma, mb) = (mean(&a), mean(&b));
    let covariance: f64 = a.iter().zip(&b).map(|(x, y)| (x - ma) * (y - mb)).sum();
    assert!(
        covariance < 0.0,
        "the two tremolos move together: {covariance}"
    );
}

/// The Division param indexes `LFO_DIVISIONS`: 1/4 is one beat, the
/// default, and out-of-range values clamp to the ends.
#[test]
fn the_division_param_indexes_the_division_table() {
    assert_eq!(LFO_DIVISIONS[7].0, "1/4");
    assert_eq!(
        lfo_division_beats(PARAM_SPECS[PARAM_OSC_LFO_DIVISION].default),
        1.0
    );
    assert_eq!(lfo_division_beats(-3.0), 16.0);
    assert_eq!(lfo_division_beats(99.0), 1.0 / 12.0);
    assert_eq!(
        PARAM_SPECS[PARAM_OSC_LFO_DIVISION].max as usize,
        LFO_DIVISIONS.len() - 1
    );
}
