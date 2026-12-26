//! The Limiter's input Gain, Match, parameter order, state, restart debounce and readout,
//! through `clap_test_host` and the real `clap_entry`.

use super::ceiling_tests::*;
use super::*;
use clap_test_host::param_event;

const RATE: f64 = 48_000.0;
/// Lookahead 3 ms at 48 kHz: the audio is this many frames late.
const DELAY: usize = 3 * 48 - 1 + 12;

fn base() -> Vec<(u32, f64)> {
    settings(CEILING_DB, 3.0, 100.0, 1.0, 100.0, false, true)
}

fn with(mut values: Vec<(u32, f64)>, more: &[(u32, f64)]) -> Vec<(u32, f64)> {
    values.extend_from_slice(more);
    values
}

fn scaled(input: &Stereo, factor: f32) -> Stereo {
    (
        input.0.iter().map(|x| x * factor).collect(),
        input.1.iter().map(|x| x * factor).collect(),
    )
}

fn bits(block: &Stereo) -> Vec<u32> {
    block
        .0
        .iter()
        .chain(&block.1)
        .map(|x| x.to_bits())
        .collect()
}

fn fnv1a(block: &Stereo, mut hash: u64) -> u64 {
    for x in block.0.iter().chain(&block.1) {
        for byte in x.to_bits().to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// The factor Match takes off at a steady Gain, as the plugin computes it.
fn match_factor(gain: f32) -> f32 {
    1.0 - 1.0 * (1.0 - 1.0 / gain)
}

/// Gain `g` on an input is the same bits as Gain 0 on that input times `g` (steady state:
/// both smoothers rest at their values from `activate`).
#[test]
fn gain_x_equals_x_of_input_gain() {
    for gain_db in [3.0, 12.0, 24.0] {
        let factor = decibel::db_to_gain(gain_db as f32);
        for (name, input) in signals(RATE) {
            let input = with_tail(input);
            let pushed =
                Rig::new(RATE, &with(base(), &[(PARAM_GAIN, gain_db)])).run(&input, 480, &[]);
            let times = Rig::new(RATE, &base()).run(&scaled(&input, factor), 480, &[]);
            assert_eq!(bits(&pushed), bits(&times), "{name} at +{gain_db} dB");
        }
    }
}

/// The sample peak stays at or below the ceiling at Gain 24 and with Gain stepped mid-block,
/// and with Match on it stays below the ceiling over the Gain the audio was pushed with.
#[test]
fn the_ceiling_holds_at_gain_24_and_with_gain_stepped_mid_block() {
    let ceiling = ceiling_linear(CEILING_DB);
    for (rate, la) in [(44_100.0, 0.0), (48_000.0, 3.0), (192_000.0, 10.0)] {
        let rows = settings(CEILING_DB, la, 100.0, 1.0, 100.0, true, true);
        for (name, input) in signals(rate) {
            let input = with_tail(input);
            let context = format!("{name} at {rate} Hz, lookahead {la}");
            let rig = Rig::new(rate, &with(rows.clone(), &[(PARAM_GAIN, 24.0)]));
            let peak = sample_peak(&rig.run(&input, 480, &[]));
            assert!(peak <= ceiling + TOLERANCE, "Gain 24: {peak}, {context}");
            for (from, to) in [(0.0, 24.0), (24.0, 0.0), (6.0, 18.0)] {
                let rig = Rig::new(rate, &with(rows.clone(), &[(PARAM_GAIN, from)]));
                let out = rig.run(
                    &input,
                    1000,
                    &[(3333, PARAM_GAIN, to), (7777, PARAM_GAIN, from)],
                );
                let peak = sample_peak(&out);
                assert!(
                    peak <= ceiling + TOLERANCE,
                    "Gain {from} -> {to}: {peak}, {context}"
                );
            }
            let matched = with(rows.clone(), &[(PARAM_GAIN, 24.0), (PARAM_MATCH, 1.0)]);
            let peak = sample_peak(&Rig::new(rate, &matched).run(&input, 480, &[]));
            let bound = ceiling * match_factor(decibel::db_to_gain(24.0)) + TOLERANCE;
            assert!(
                peak <= bound,
                "Gain 24, Match: {peak} over {bound}, {context}"
            );
        }
    }
}

/// Where the limiter is not reducing, Match undoes Gain: the output is the input, delayed,
/// within 1e-5, even while an automated Gain sweeps (the amount taken off is delayed with the
/// audio, so nothing dips).
#[test]
fn match_at_no_reduction_is_unity_within_1e_5() {
    let input = stereo(tone(RATE, 330.0, 0.02, 24_000));
    let sweep: Vec<(usize, u32, f64)> = (0..400)
        .map(|k| {
            let t = (k as f64 / 100.0).min(1.0);
            let up = if k < 200 {
                t.min(1.0)
            } else {
                (4.0 - k as f64 / 100.0).clamp(0.0, 1.0)
            };
            (k * 48, PARAM_GAIN, 24.0 * up)
        })
        .collect();
    let rig = Rig::new(RATE, &with(base(), &[(PARAM_MATCH, 1.0)]));
    let out = rig.run(&input, 256, &sweep);
    let mut worst = 0.0f32;
    for i in DELAY..input.0.len() {
        worst = worst.max((out.0[i] - input.0[i - DELAY]).abs());
        worst = worst.max((out.1[i] - input.1[i - DELAY]).abs());
    }
    println!("[match] worst deviation under a Gain sweep: {worst:e}");
    assert!(worst <= 1e-5, "{worst}");
}

/// Toggling Match at Gain 24 ramps the output over about 10 ms: no frame-to-frame step
/// anywhere near the 0.3 jump of an unramped toggle.
#[test]
fn a_match_toggle_at_gain_24_has_no_step() {
    let input = (vec![0.02f32; 30_000], vec![0.02f32; 30_000]);
    for (from, to) in [(0.0, 1.0), (1.0, 0.0)] {
        let rig = Rig::new(
            RATE,
            &with(base(), &[(PARAM_GAIN, 24.0), (PARAM_MATCH, from)]),
        );
        let out = rig.run(&input, 256, &[(12_000, PARAM_MATCH, to)]).0;
        let step = (11_000..16_000)
            .map(|i| (out[i + 1] - out[i]).abs())
            .fold(0.0, f32::max);
        println!("[match] largest step across the toggle {from} -> {to}: {step:e}");
        assert!(step < 0.002, "{step}");
        let rested = out[20_000];
        let want = if to > 0.5 {
            0.02
        } else {
            0.02 * decibel::db_to_gain(24.0)
        };
        assert!((rested - want).abs() < 1e-5, "{rested} vs {want}");
    }
}

fn render_offline(rig: &Rig, input: &Stereo) -> Stereo {
    let render =
        unsafe { rig.plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }.expect("clap.render");
    assert!(unsafe { (render.set)(rig.plugin.ptr(), CLAP_RENDER_OFFLINE) });
    rig.run(input, 256, &[])
}

/// Match is an ordinary saved parameter that also applies in an export, so what is heard is
/// what is written; Delta Monitor is still ignored there.
#[test]
fn live_equals_offline_with_match_on() {
    let input = loud();
    let on = with(base(), &[(PARAM_GAIN, 12.0), (PARAM_MATCH, 1.0)]);
    let live = Rig::new(RATE, &on).run(&input, 256, &[]);
    assert_eq!(
        bits(&render_offline(&Rig::new(RATE, &on), &input)),
        bits(&live)
    );
    let off = with(base(), &[(PARAM_GAIN, 12.0)]);
    assert_ne!(
        bits(&Rig::new(RATE, &off).run(&input, 256, &[])),
        bits(&live),
        "Match changes the output"
    );
    let delta = with(on.clone(), &[(PARAM_DELTA_MONITOR, 1.0)]);
    assert_ne!(
        bits(&Rig::new(RATE, &delta).run(&input, 256, &[])),
        bits(&live)
    );
    assert_eq!(
        bits(&render_offline(&Rig::new(RATE, &delta), &input)),
        bits(&live),
        "offline ignores Delta Monitor"
    );
}

/// Delta is the gained, delayed dry minus the limited signal, then Match.
#[test]
fn delta_is_the_gained_delayed_dry_minus_the_limited_signal_then_match() {
    let input = loud();
    let gain_db = 9.0;
    let gain = decibel::db_to_gain(gain_db as f32);
    let plain = with(base(), &[(PARAM_GAIN, gain_db)]);
    let limited = Rig::new(RATE, &plain).run(&input, 256, &[]);
    let delta =
        Rig::new(RATE, &with(plain.clone(), &[(PARAM_DELTA_MONITOR, 1.0)])).run(&input, 256, &[]);
    let matched = Rig::new(
        RATE,
        &with(plain, &[(PARAM_DELTA_MONITOR, 1.0), (PARAM_MATCH, 1.0)]),
    )
    .run(&input, 256, &[]);
    let factor = match_factor(gain);
    for i in DELAY..input.0.len() {
        let dry = input.0[i - DELAY] * gain;
        assert_eq!(delta.0[i], dry - limited.0[i], "frame {i}");
        assert_eq!(matched.0[i], delta.0[i] * factor, "frame {i}, matched");
        let dry = input.1[i - DELAY] * gain;
        assert_eq!(delta.1[i], dry - limited.1[i], "frame {i}, right");
        assert_eq!(
            matched.1[i],
            delta.1[i] * factor,
            "frame {i}, matched right"
        );
    }
    assert!(delta.0.iter().any(|x| x.abs() > 0.01), "the limiter worked");
}

/// At Gain 0 the output is the bits the limiter produced before Gain existed: the hash was
/// recorded on the same body before the change (Dither off in both).
#[test]
fn gain_zero_is_bit_for_bit_the_limiter_without_gain() {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for (_, input) in signals(RATE) {
        let rig = Rig::new(RATE, &settings(-1.0, 3.0, 100.0, 1.0, 100.0, true, true));
        hash = fnv1a(&rig.run(&with_tail(input), 480, &[]), hash);
    }
    // Per system: the platform's C maths library rounds the last bit differently.
    let pinned = if cfg!(windows) {
        "e2c08555efe480f1"
    } else {
        "55c1d7ac295f34e8"
    };
    assert_eq!(format!("{hash:016x}"), pinned);
    // Match at Gain 0 changes nothing either.
    let mut matched = 0xcbf2_9ce4_8422_2325u64;
    for (_, input) in signals(RATE) {
        let rows = with(
            settings(-1.0, 3.0, 100.0, 1.0, 100.0, true, true),
            &[(PARAM_MATCH, 1.0)],
        );
        matched = fnv1a(
            &Rig::new(RATE, &rows).run(&with_tail(input), 480, &[]),
            matched,
        );
    }
    assert_eq!(matched, hash);
}

/// 200 Lookahead values over one second, then stable: one restart request, after the last
/// change, and the host's restart latches the final value. A value that returns to the
/// running latency asks nothing.
#[test]
fn a_lookahead_drag_asks_for_one_restart_and_the_final_value_latches() {
    let silence = |frames: usize| (vec![0.0f32; frames], vec![0.0f32; frames]);
    let rig = Rig::new(RATE, &base());
    let start = rig.plugin.restart_requests();
    let events: Vec<(usize, u32, f64)> = (0..200)
        .map(|i| {
            (
                i * 240,
                PARAM_LOOKAHEAD,
                0.5 + ((i * 7) % 190) as f64 * 0.05,
            )
        })
        .chain([(199 * 240 + 1, PARAM_LOOKAHEAD, 7.0)])
        .collect();
    rig.run(&silence(48_000), 240, &events);
    assert_eq!(
        rig.plugin.restart_requests(),
        start,
        "nothing while it moves"
    );
    rig.run(&silence(9_000), 240, &[]);
    assert_eq!(rig.plugin.restart_requests(), start, "still resting");
    rig.run(&silence(9_000), 240, &[]);
    assert_eq!(
        rig.plugin.restart_requests(),
        start + 1,
        "one, after the last change"
    );
    rig.run(&silence(48_000), 240, &[]);
    assert_eq!(
        rig.plugin.restart_requests(),
        start + 1,
        "once per settled value"
    );
    rig.restart();
    assert_eq!(
        rig.plugin.latency(),
        Some((frames_for(7.0, RATE) - 1 + 12) as u32)
    );
    // A drag that ends back on the running latency asks for nothing.
    let wander = [
        (0, PARAM_LOOKAHEAD, 2.0),
        (4800, PARAM_LOOKAHEAD, 5.0),
        (9600, PARAM_LOOKAHEAD, 7.0),
    ];
    rig.run(&silence(60_000), 240, &wander);
    assert_eq!(rig.plugin.restart_requests(), start + 1);
}

fn meter(rig: &Rig) -> ClapDynamicsMeter {
    let ext = unsafe {
        rig.plugin
            .extension::<ClapPluginDynamicsMeter>(CLAP_EXT_DYNAMICS_METER)
    }
    .expect("the dynamics meter");
    let mut reading = ClapDynamicsMeter::default();
    assert!(unsafe { (ext.get)(rig.plugin.ptr(), &mut reading) });
    reading
}

/// One click in the middle of a 512-frame block: the published reduction is the click's
/// (about -7 dB), not the little left of it by the block's last frame.
#[test]
fn the_readout_is_the_deepest_reduction_of_the_block() {
    let mut quiet = tone(RATE, 330.0, 0.1, 5 * 512);
    quiet[4 * 512 + 100] = 2.0;
    let rig = Rig::new(RATE, &with(base(), &[(PARAM_RELEASE, 1.0)]));
    rig.run(&stereo(quiet), 512, &[]);
    let reduction = meter(&rig).gain_reduction_db;
    println!("[readout] deepest reduction of the block: {reduction:.3} dB");
    assert!((-7.6..=-6.5).contains(&reduction), "{reduction}");
}

/// The meter's level is the detector's: a -6 dBFS sine reads -6 dB, silence reads nothing.
#[test]
fn the_meter_reports_the_detector_level() {
    let rig = Rig::new(RATE, &base());
    rig.run(&stereo(tone(RATE, 330.0, 0.5012, 4096)), 512, &[]);
    let level = meter(&rig).input_level_db;
    assert!((level + 6.0).abs() < 0.5, "{level}");
    rig.run(&stereo(vec![0.0; 4096]), 512, &[]);
    assert_eq!(meter(&rig).input_level_db, f32::NEG_INFINITY);
}

/// The readout is the limiter's own reduction: neither Gain nor Match shows in it.
#[test]
fn the_readout_is_the_limiters_reduction_only() {
    let input = stereo(tone(RATE, 330.0, 0.05, 4096));
    let rig = Rig::new(
        RATE,
        &with(base(), &[(PARAM_GAIN, 12.0), (PARAM_MATCH, 1.0)]),
    );
    rig.run(&input, 512, &[]);
    assert_eq!(meter(&rig).gain_reduction_db, 0.0);
}

/// Ids, names, ranges, defaults and stepped flags, in signal order.
#[test]
fn the_parameters_are_in_signal_order() {
    let table: [(u32, &str, f64, f64, f64, bool); 10] = [
        (PARAM_GAIN, "Gain", 0.0, 24.0, 0.0, false),
        (PARAM_CEILING, "Ceiling", -3.0, 0.0, -1.0, false),
        (PARAM_KNEE, "Knee", 0.0, 12.0, 1.0, false),
        (PARAM_LOOKAHEAD, "Lookahead", 0.0, 10.0, 3.0, false),
        (PARAM_RELEASE, "Release", 1.0, 2000.0, 100.0, false),
        (PARAM_AUTO_RELEASE, "Auto Release", 0.0, 1.0, 0.0, true),
        (PARAM_STEREO_LINK, "Stereo Link", 0.0, 100.0, 100.0, false),
        (PARAM_TRUE_PEAK, "True Peak", 0.0, 1.0, 1.0, true),
        (PARAM_MATCH, "Match", 0.0, 1.0, 0.0, true),
        (PARAM_DELTA_MONITOR, "Delta Monitor", 0.0, 1.0, 0.0, true),
    ];
    for (position, (id, name, min, max, default, stepped)) in table.into_iter().enumerate() {
        assert_eq!(id as usize, position, "{name}");
        let spec = Shared::spec(id).expect("a spec");
        assert_eq!(
            (spec.name, spec.min, spec.max, spec.default),
            (name, min, max, default)
        );
        assert_eq!(spec.flags & CLAP_PARAM_IS_STEPPED != 0, stepped, "{name}");
    }
    assert!(Shared::spec(PARAM_COUNT).is_none());
    let rig = Rig::new(RATE, &[]);
    assert_eq!(rig.plugin.params().len(), PARAM_COUNT as usize);
}

fn state_blob(version: u32, values: &[f64]) -> Vec<u8> {
    let mut blob = STATE_MAGIC.to_le_bytes().to_vec();
    blob.extend(version.to_le_bytes());
    for v in values {
        blob.extend(v.to_le_bytes());
    }
    blob
}

#[test]
fn state_round_trips() {
    let saved: Vec<(u32, f64)> = vec![
        (PARAM_GAIN, 17.5),
        (PARAM_CEILING, -2.0),
        (PARAM_KNEE, 4.0),
        (PARAM_LOOKAHEAD, 6.0),
        (PARAM_RELEASE, 333.0),
        (PARAM_AUTO_RELEASE, 1.0),
        (PARAM_STEREO_LINK, 40.0),
        (PARAM_TRUE_PEAK, 0.0),
        (PARAM_MATCH, 1.0),
        (PARAM_DELTA_MONITOR, 1.0),
    ];
    let from = Rig::new(RATE, &saved);
    let blob = from.plugin.save().expect("a state");
    assert_eq!(blob[4..8], STATE_VERSION.to_le_bytes());
    let to = Rig::new(RATE, &[]);
    assert!(to.plugin.load(&blob));
    for (id, value) in saved {
        assert_eq!(to.plugin.get_value(id), Some(value), "param {id}");
    }
}

/// A version 1 blob (the order before Gain) is refused and leaves the values alone.
#[test]
fn an_older_state_is_refused() {
    let rig = Rig::new(RATE, &[(PARAM_GAIN, 5.0)]);
    let old = state_blob(1, &[-1.0, 100.0, 0.0, 3.0, 1.0, 100.0, 1.0, 0.0, 0.0, 0.0]);
    assert!(!rig.plugin.load(&old));
    assert_eq!(rig.plugin.get_value(PARAM_GAIN), Some(5.0));
}

/// A Gain below its range, set through a raw parameter event, reads as the range's floor:
/// Match's factor never exceeds 1, so the ceiling holds and the output is the Gain 0 one.
#[test]
fn a_negative_gain_is_read_as_the_floor_of_its_range() {
    let ceiling = ceiling_linear(CEILING_DB);
    let rows = with(base(), &[(PARAM_MATCH, 1.0)]);
    for (name, input) in signals(RATE) {
        let input = with_tail(input);
        let below = Rig::new(RATE, &rows).run(&input, 480, &[(0, PARAM_GAIN, -12.0)]);
        let peak = sample_peak(&below);
        assert!(peak <= ceiling + TOLERANCE, "{name}: {peak}");
        let zero = Rig::new(RATE, &rows).run(&input, 480, &[]);
        assert_eq!(bits(&below), bits(&zero), "{name}");
    }
}

/// DC below the ceiling, Match on, Gain 0 -> 18 dB at the frame the input steps: the output
/// is the input delayed by exactly the latency, unchanged by the Gain pushed and taken off.
#[test]
fn match_takes_the_gain_off_the_audio_it_was_pushed_with_to_the_frame() {
    const STEP: usize = 12_000;
    let (low, high) = (0.05f32, 0.1f32);
    let input = |value: f32| vec![value; 24_000];
    let mut left = input(low);
    left[STEP..].fill(high);
    let input = (left.clone(), left);
    let rows = with(base(), &[(PARAM_MATCH, 1.0)]);
    let out = Rig::new(RATE, &rows).run(&input, 480, &[(STEP, PARAM_GAIN, 18.0)]);
    let first_changed = (DELAY..out.0.len())
        .find(|&i| (out.0[i] - low).abs() > 1e-6)
        .expect("the output follows the input");
    let worst = (DELAY..out.0.len())
        .map(|i| (out.0[i] - input.0[i - DELAY]).abs())
        .fold(0.0, f32::max);
    println!(
        "[match] first changed frame {first_changed} (want {}), worst {worst:e}",
        STEP + DELAY
    );
    assert_eq!(first_changed, STEP + DELAY);
    assert!(worst <= 1e-6, "{worst}");
}

/// The host sleeps a plugin that answered `CONTINUE_IF_NOT_QUIET` on a silent block while
/// no event is pending: a Lookahead change made then still gets its restart asked for.
#[test]
fn a_lookahead_change_while_the_plugin_sleeps_asks_for_a_restart_without_audio() {
    const BLOCK: usize = 240;
    let silence = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let process = |rig: &Rig, events: &[ClapEventParamValue]| {
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        rig.plugin
            .process_params(Some((&silence.0, &silence.1)), &mut l, &mut r, events)
    };
    let rig = Rig::new(RATE, &base());
    let start = rig.plugin.restart_requests();
    assert_eq!(
        process(&rig, &[]),
        CLAP_PROCESS_CONTINUE_IF_NOT_QUIET,
        "nothing pending: the plugin goes to sleep"
    );
    // The change arrives as an event (which wakes the host's call); after it, the host calls
    // again only while the plugin asked to be called.
    let mut status = process(&rig, &[param_event(0, PARAM_LOOKAHEAD, 7.0)]);
    let mut frames = BLOCK;
    while status == CLAP_PROCESS_CONTINUE && frames < 2 * 12_000 {
        status = process(&rig, &[]);
        frames += BLOCK;
    }
    println!("[restart] asked after {frames} frames, status {status}");
    assert_eq!(rig.plugin.restart_requests(), start + 1);
    assert!(frames <= 12_000 + 2 * BLOCK, "{frames}");
    assert_eq!(
        status, CLAP_PROCESS_CONTINUE_IF_NOT_QUIET,
        "once asked, it may sleep again"
    );
}

#[test]
fn the_release_knob_scales_auto_release_by_one_at_its_default_and_four_at_its_ends() {
    assert_eq!(auto_release_scale(RELEASE_DEFAULT_MS as f32), 1.0);
    assert!((auto_release_scale(1.0) - 0.25).abs() < 1e-12);
    assert!((auto_release_scale(2000.0) - 4.0).abs() < 1e-12);
    assert!(auto_release_scale(30.0) < auto_release_scale(300.0));
}

/// Milliseconds after a loud tone ends until a quiet one is back above 90 % of its level.
fn auto_recovery_ms(release_ms: f64) -> f64 {
    let loud = tone(RATE, 1000.0, 2.0, RATE as usize / 2);
    let quiet = tone(RATE, 1000.0, 0.05, 6 * RATE as usize);
    let input = stereo([loud.clone(), quiet].concat());
    let settings = settings(CEILING_DB, 3.0, release_ms, 1.0, 100.0, true, true);
    let out = Rig::new(RATE, &settings).run(&input, 480, &[]);
    let (start, window) = (loud.len() + DELAY, 48);
    let recovered = (start..out.0.len() - window)
        .step_by(window)
        .find(|&i| {
            out.0[i..i + window]
                .iter()
                .fold(0.0f32, |m, v| m.max(v.abs()))
                > 0.045
        })
        .expect("the quiet tone comes back");
    (recovered - start) as f64 / RATE * 1000.0
}

#[test]
fn with_auto_on_a_fast_release_recovers_sooner_and_a_slow_one_later() {
    let [fast, default, slow] = [1.0, 100.0, 2000.0].map(auto_recovery_ms);
    println!("[auto release] to 90 %: {fast:.0} / {default:.0} / {slow:.0} ms at 1 / 100 / 2000");
    assert!(
        fast < default * 0.6 && slow > default * 1.8,
        "{fast} {default} {slow}"
    );
}
