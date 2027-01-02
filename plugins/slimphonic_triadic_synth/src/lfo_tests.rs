//! The LFO -> Osc as the synth plays it (`lfo.rs`): independent of the
//! buffer size, replayed after a reset, a zero depth bit-identical to no
//! row, and each destination heard, moved up from its setting by a
//! positive depth and down by a negative one. And vibrato and the Filter
//! LFO: each at its own rate, both untouched by the rows' start.

use super::plugin_tests::{new_synth, param};
use super::*;
use crate::lfo::OscTarget;
use clap_test_host::{EventList, StereoBlock, TestPlugin, TimedEvent};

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

/// Every row busy: Osc 1 Chaos, Osc 2 Level, Osc 3 Fine (a unison stack), a chord.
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
        param(osc_lfo_target(0), target_value(OscTarget::Chaos)),
        param(osc_lfo_depth(0), 70.0),
        param(osc_lfo_target(1), target_value(OscTarget::Level)),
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
    for (retrig, shape) in [(true, 0.0), (false, 0.0), (false, 2.0), (true, 3.0)] {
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
/// the five voices are one wave (Width 0, so mono) until a positive row
/// moves them apart. A negative depth would push the Detune below 0,
/// which the range keeps at 0: bit for bit the plain stack throughout.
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
    assert!(render(-100.0) == plain, "kept at Detune 0");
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

/// The lowest and highest of `x`.
fn span_of(x: &[f64]) -> (f64, f64) {
    x.iter()
        .fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)))
}

/// Osc 1's sine (Level 1) alone, the left channel's RMS per 10 ms.
fn plain_rms() -> Vec<f64> {
    let (l, _) = new_synth().render(&one_row(OscTarget::None, 0.0, true), 48_000, 256);
    window_rms(&l[9600..])
}

/// A Level row is a tremolo: from Level 1 a negative depth swings the
/// level down from the setting, never above it.
#[test]
fn a_level_row_swings_the_level() {
    let (l, _) = new_synth().render(&one_row(OscTarget::Level, -100.0, true), 48_000, 256);
    let rms = window_rms(&l[9600..]);
    let (lo, hi) = span_of(&rms);
    assert!(hi > 4.0 * lo, "level swing {lo:.4}..{hi:.4}");
    let (_, plain) = span_of(&plain_rms());
    assert!(
        hi <= plain * 1.001,
        "{hi:.4} above the setting's {plain:.4}"
    );
}

/// At Level 1 (its top) a positive depth has nowhere to go: bit for bit
/// the oscillator without the row.
#[test]
fn a_level_at_its_maximum_ignores_a_positive_depth() {
    let plain = new_synth().render(&one_row(OscTarget::None, 0.0, true), 48_000, 256);
    let row = new_synth().render(&one_row(OscTarget::Level, 100.0, true), 48_000, 256);
    assert!(row == plain);
}

/// A positive Level row lifts a silent oscillator (Level 0) into hearing
/// and back; a negative one leaves it silent.
#[test]
fn a_level_row_raises_a_silent_oscillator() {
    let render = |depth: f64| {
        let mut patch = one_row(OscTarget::Level, depth, true);
        patch.insert(0, param(osc_level(0), 0.0));
        let (l, _) = new_synth().render(&patch, 48_000, 256);
        window_rms(&l[9600..])
    };
    let (lo, hi) = span_of(&render(100.0));
    assert!(hi > 0.05 && lo < 0.2 * hi, "raised {lo:.4}..{hi:.4}");
    assert!(render(-100.0).iter().all(|&v| v == 0.0));
}

/// From Level 0.5 a negative row only ever plays under the setting and a
/// positive one only over it.
#[test]
fn a_negative_depth_plays_under_the_setting_and_a_positive_one_over_it() {
    let render = |depth: f64| {
        let mut patch = one_row(OscTarget::Level, depth, true);
        patch.insert(0, param(osc_level(0), 0.5));
        let (l, _) = new_synth().render(&patch, 48_000, 256);
        window_rms(&l[9600..])
    };
    // The setting's own windows wobble a little (10 ms is not a whole
    // number of periods): compare against its lowest and highest.
    let (set_lo, setting) = span_of(&render(0.0));
    let (down_lo, down_hi) = span_of(&render(-100.0));
    let (up_lo, up_hi) = span_of(&render(100.0));
    assert!(
        down_hi <= setting * 1.001 && down_lo < 0.5 * setting,
        "down {down_lo:.4}..{down_hi:.4} from {setting:.4}"
    );
    assert!(
        up_lo >= set_lo * 0.999 && up_hi > 1.5 * setting,
        "up {up_lo:.4}..{up_hi:.4} from {set_lo:.4}..{setting:.4}"
    );
}

/// The pitch per 50 ms window of `x` at 48 kHz, in Hz, from its rising
/// zero crossings placed between samples.
fn pitch_per_window(x: &[f32]) -> Vec<f64> {
    x.chunks(2400)
        .map(|w| {
            let crossings: Vec<f64> = w
                .windows(2)
                .enumerate()
                .filter(|(_, p)| p[0] <= 0.0 && p[1] > 0.0)
                .map(|(i, p)| i as f64 + (p[0] / (p[0] - p[1])) as f64)
                .collect();
            let n = crossings.len() - 1;
            n as f64 * 48_000.0 / (crossings[n] - crossings[0])
        })
        .collect()
}

/// A Fine row bends the pitch above the note for a positive depth and
/// below it for a negative one, by up to 100 cents (6 %).
#[test]
fn a_fine_row_bends_the_pitch() {
    let pitch = |depth: f64| {
        let (l, _) = new_synth().render(&one_row(OscTarget::Fine, depth, true), 96_000, 256);
        span_of(&pitch_per_window(&l[9600..]))
    };
    let a3 = 220.0;
    let (lo, hi) = pitch(100.0);
    assert!(lo > a3 * 0.999 && hi > a3 * 1.03, "up {lo:.1}..{hi:.1} Hz");
    let (lo, hi) = pitch(-100.0);
    assert!(
        hi < a3 * 1.001 && lo < a3 / 1.03,
        "down {lo:.1}..{hi:.1} Hz"
    );
}

/// Osc 2 heard alone, FM'd by Osc 1 at `amount`, Osc 1's row on Mod
/// amount at `depth`, one held A3, the left channel.
fn mod_amount_row(amount: f64, depth: f64) -> Vec<f32> {
    let patch = vec![
        param(osc_level(0), 0.0),
        param(osc_level(1), 1.0),
        param(mod_type(0), MOD_FM as f64),
        param(mod_amount(0), amount),
        param(osc_lfo_target(0), target_value(OscTarget::ModAmount)),
        param(osc_lfo_depth(0), depth),
        TimedEvent::On(0, 57, 1.0),
    ];
    new_synth().render(&patch, 24_000, 256).0
}

/// A Mod amount row moves the cross-mod: the FM'd Osc 2 sounds different
/// with it than without, raised from 0.6 or lowered from it.
#[test]
fn a_mod_amount_row_moves_the_cross_mod() {
    let plain = mod_amount_row(0.6, 0.0);
    for depth in [100.0, -100.0] {
        let db = difference_db(&plain, &mod_amount_row(0.6, depth));
        assert!(db > -20.0, "depth {depth}: {db:.1} dB");
    }
}

/// A route at Amount 0 runs no modulation, but a positive Mod amount row
/// brings it in as the knob would; a negative one leaves it at 0.
#[test]
fn a_mod_amount_row_raises_a_route_at_0() {
    let plain = mod_amount_row(0.0, 0.0);
    assert!(difference_db(&plain, &mod_amount_row(0.0, 100.0)) > -20.0);
    assert!(mod_amount_row(0.0, -100.0) == plain);
}

/// Osc 1 a sine with a Level row (a tremolo down from Level 1), Free or
/// Retrig, synced at 1/4 or free at 2 Hz (the same speed at 120 BPM), a
/// held A3.
fn tremolo(sync: bool, retrig: bool) -> Vec<TimedEvent> {
    let mut patch = one_row(OscTarget::Level, -100.0, retrig);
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

/// Vibrato and a swept low-pass alone over a held A3, with the LFO -> Osc's
/// Shape at `shape` but no row heard.
fn global_lfos_only(shape: f64) -> StereoBlock {
    let patch = vec![
        param(PARAM_OSC_LFO_SHAPE, shape),
        param(PARAM_FILTER_TYPE, 1.0),
        param(PARAM_FILTER_CUTOFF, 1200.0),
        param(PARAM_VIBRATO_DEPTH, 20.0),
        param(PARAM_FILTER_LFO_RATE, 5.0),
        param(PARAM_FILTER_LFO_DEPTH, 60.0),
        TimedEvent::On(0, 57, 1.0),
    ];
    new_synth().render(&patch, 24_000, 256)
}

/// The LFO -> Osc's start is its own: vibrato and the Filter LFO render bit
/// for bit the same whatever its Shape.
#[test]
fn the_global_lfos_ignore_the_osc_lfo_s_start() {
    let reference = global_lfos_only(0.0);
    for shape in [1.0, 2.0, 3.0] {
        assert!(global_lfos_only(shape) == reference, "shape {shape}");
    }
}

/// At 8 Hz and 2 Hz their first peaks are 1500 and 6000 frames in: 50 cents
/// of pitch, 2 octaves of cutoff.
#[test]
fn vibrato_and_the_filter_lfo_each_run_at_their_own_rate() {
    let synth = new_synth();
    let patch = [
        param(PARAM_FILTER_TYPE, 1.0),
        param(PARAM_VIBRATO_RATE, 8.0),
        param(PARAM_VIBRATO_DEPTH, 50.0),
        param(PARAM_FILTER_LFO_RATE, 2.0),
        param(PARAM_FILTER_LFO_DEPTH, 100.0),
        TimedEvent::On(0, 57, 1.0),
    ];
    synth.render(&patch, 8192, 8192);
    // SAFETY: no `process` runs while the test looks.
    let audio = unsafe { Plugin::audio_of(synth.ptr()) };
    let peak = pow2(50.0 / 1200.0);
    assert!((audio.vibrato.ratios[1500] - peak).abs() < 1e-4);
    assert!((audio.filter_lfo.ratios[6000] - 4.0).abs() < 1e-4);
}

/// One block, then `com.slimphonic.param.motion` as the host reads it: (param id, value).
fn motion_after(synth: &TestPlugin, events: &[TimedEvent]) -> Vec<(usize, f64)> {
    synth.render(events, 256, 256);
    let mut m = [ClapParamMotionEntry::default(); PARAM_MOTION_MAX];
    let count = unsafe {
        let ext = synth.extension::<ClapPluginParamMotion>(CLAP_EXT_PARAM_MOTION);
        (ext.expect("the extension").get)(synth.ptr(), &mut m)
    };
    let entries = m.iter().take(count as usize);
    entries
        .map(|e| (e.param_id as usize, f64::from(e.value)))
        .collect()
}

/// A Level row, a Fine row and the Filter LFO report where they have their knobs, for the
/// newest voice, until the last release ends.
#[test]
fn the_motion_readout_follows_the_rows_of_the_newest_sounding_voice() {
    let synth = new_synth();
    let patch = [
        // A release that outlasts the note-off's block.
        param(osc_env(0, ENV_RELEASE), 100.0),
        param(osc_level(0), 0.4),
        param(osc_level(1), 0.3),
        param(osc_fine(1), 10.0),
        param(PARAM_FILTER_TYPE, 1.0),
        param(PARAM_FILTER_CUTOFF, 1000.0),
        param(PARAM_FILTER_LFO_RATE, 11.0),
        param(PARAM_FILTER_LFO_DEPTH, 50.0),
        param(PARAM_OSC_LFO_RATE, 9.0),
        param(PARAM_OSC_LFO_RETRIG, 1.0),
        param(osc_lfo_target(0), target_value(OscTarget::Level)),
        param(osc_lfo_depth(0), 50.0),
        param(osc_lfo_target(1), target_value(OscTarget::Fine)),
        param(osc_lfo_depth(1), 50.0),
        TimedEvent::On(0, 57, 1.0),
    ];
    let first = motion_after(&synth, &patch);
    let second = motion_after(&synth, &[]);
    assert!(
        first.iter().zip(&second).all(|(a, b)| a.1 != b.1),
        "{first:?}"
    );

    let m = motion_after(&synth, &[TimedEvent::On(0, 64, 1.0)]);
    let ids: Vec<usize> = m.iter().map(|e| e.0).collect();
    assert_eq!(ids, [osc_level(0), osc_fine(1), PARAM_FILTER_CUTOFF]);
    // SAFETY: no `process` runs while the test looks.
    let audio = unsafe { Plugin::audio_of(synth.ptr()) };
    let cutoff = 1000.0 * audio.filter_lfo.ratios[255];
    assert_eq!(m[2].1, f64::from(cutoff as f32));
    let played = |note: u8| {
        let voice = audio.voices.iter().find(|v| v.alive && v.note == note);
        let voice = voice.unwrap();
        let mods = voice.lfo.mods();
        (
            0.4 + mods.level_offset[0],
            10.0 + 1200.0 * mods.ratio[1].log2(),
        )
    };
    let (newer, older) = (played(64), played(57));
    assert!((m[0].1 - newer.0).abs() < 1e-6 && (m[1].1 - newer.1).abs() < 1e-4);
    assert!((m[0].1 - older.0).abs() > 1e-3, "{m:?} {older:?}");

    let off_filter = motion_after(&synth, &[param(PARAM_FILTER_TYPE, 0.0)]);
    assert_eq!(off_filter.len(), 2, "no Cutoff with the filter off");
    let off = [TimedEvent::Off(0, 57), TimedEvent::Off(0, 64)];
    assert!(!motion_after(&synth, &off).is_empty(), "the release sounds");
    synth.render(&[], 24_000, 256);
    assert_eq!(motion_after(&synth, &[]), []);
}
