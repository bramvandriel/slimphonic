//! The mid/side engine: a band's Channel, Mid Gain and Side Gain, and the
//! click-free Channel change. Every test runs the real plugin through
//! `clap_test_host`; none writes a file.

use super::param_tests::{channel_id, render_hash, OLD_EQ_HASH};
use super::*;
use clap_test_host::{TestPlugin, TimedEvent};

const SR: f64 = 48_000.0;
const STEREO: f64 = 0.0;
const MID: f64 = 1.0;
const SIDE: f64 = 2.0;

type Stereo = (Vec<f32>, Vec<f32>);

fn plugin() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

fn tone(frames: usize, hz: f64, amp: f64, phase: f64) -> Vec<f32> {
    (0..frames)
        .map(|i| (amp * (2.0 * std::f64::consts::PI * hz * i as f64 / SR + phase).sin()) as f32)
        .collect()
}

fn noise(frames: usize, seed: u32, amp: f32) -> Vec<f32> {
    let mut state = seed;
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((state >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * amp
        })
        .collect()
}

/// A stereo signal with different content in the two channels, so mid and
/// side both carry energy.
fn stereo_signal(frames: usize) -> Stereo {
    let n = noise(frames, 0x1234_5678, 0.2);
    let l: Vec<f32> = tone(frames, 1_000.0, 0.3, 0.0)
        .iter()
        .zip(&n)
        .map(|(a, b)| a + b)
        .collect();
    let r: Vec<f32> = tone(frames, 1_300.0, 0.15, 1.0)
        .iter()
        .zip(&n)
        .map(|(a, b)| a - 0.5 * b)
        .collect();
    (l, r)
}

/// Every band's type set to Off, then `bands` as peaking/shelf/filter bands.
fn only(bands: &[(usize, FilterKind, f64, f64, f64, f64)]) -> Vec<(u32, f64)> {
    let mut values: Vec<(u32, f64)> = (0..BAND_COUNT)
        .map(|b| (band_param_id(b, SLOT_TYPE), 0.0))
        .collect();
    for &(band, kind, freq, gain, q, channel) in bands {
        values.extend([
            (
                band_param_id(band, SLOT_TYPE),
                BandType::Filter(kind).to_param_value(),
            ),
            (band_param_id(band, SLOT_FREQ), freq),
            (band_param_id(band, SLOT_GAIN), gain),
            (band_param_id(band, SLOT_Q), q),
            (channel_id(band), channel),
        ]);
    }
    values
}

/// `input` through `plugin` in blocks of `block` frames, with `events`
/// (absolute frame, id, value, sorted) on their own frames.
fn run(plugin: &TestPlugin, input: &Stereo, events: &[(usize, u32, f64)], block: usize) -> Stereo {
    let frames = input.0.len();
    let (mut out_l, mut out_r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
    let mut start = 0;
    while start < frames {
        let end = (start + block).min(frames);
        let timed: Vec<TimedEvent> = events
            .iter()
            .filter(|e| (start..end).contains(&e.0))
            .map(|&(frame, id, value)| TimedEvent::Param((frame - start) as u32, id, value))
            .collect();
        plugin.process_timed(
            Some((&input.0[start..end], &input.1[start..end])),
            &mut out_l[start..end],
            &mut out_r[start..end],
            &timed,
        );
        start = end;
    }
    (out_l, out_r)
}

fn peak(a: &[f32]) -> f32 {
    a.iter().fold(0.0, |m, &x| m.max(x.abs()))
}

fn max_diff(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).fold(0.0, |m, (x, y)| m.max((x - y).abs()))
}

fn max_step(a: &[f32]) -> f32 {
    a.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

fn db(ratio: f32) -> f32 {
    20.0 * ratio.max(1e-12).log10()
}

fn rms(a: &[f32]) -> f32 {
    (a.iter().map(|&x| x * x).sum::<f32>() / a.len() as f32).sqrt()
}

fn mid_of(s: &Stereo) -> Vec<f32> {
    s.0.iter().zip(&s.1).map(|(l, r)| (l + r) * 0.5).collect()
}

fn side_of(s: &Stereo) -> Vec<f32> {
    s.0.iter().zip(&s.1).map(|(l, r)| (l - r) * 0.5).collect()
}

fn bell(band: usize, channel: f64) -> (usize, FilterKind, f64, f64, f64, f64) {
    (band, FilterKind::Peaking, 1_000.0, 12.0, 1.0, channel)
}

#[test]
fn all_stereo_with_zero_gains_is_bit_for_bit_the_old_eq() {
    assert_eq!(render_hash(&[], &[]), OLD_EQ_HASH);
    // The same three event frames, now carrying values that change nothing.
    let events = [
        (channel_id(2), STEREO),
        (PARAM_MID_GAIN, 0.0),
        (PARAM_SIDE_GAIN, 0.0),
    ];
    assert_eq!(render_hash(&[], &events), OLD_EQ_HASH);
}

#[test]
fn a_mid_bell_leaves_an_anti_phase_signal_alone() {
    let plugin = plugin();
    plugin.flush_values(&only(&[bell(3, MID)]));
    let tone = tone(9_600, 1_000.0, 0.5, 0.0);
    let input = (tone.clone(), tone.iter().map(|x| -x).collect());
    let out = run(&plugin, &input, &[], 256);
    let diff = max_diff(&out.0[2_400..], &input.0[2_400..])
        .max(max_diff(&out.1[2_400..], &input.1[2_400..]));
    println!("mid bell on anti-phase: {:.1} dB", db(diff / 0.5));
    assert!(db(diff / 0.5) < -120.0);
}

#[test]
fn a_side_bell_leaves_a_mono_signal_alone() {
    let plugin = plugin();
    plugin.flush_values(&only(&[bell(3, SIDE)]));
    let tone = tone(9_600, 1_000.0, 0.5, 0.0);
    let input = (tone.clone(), tone);
    let out = run(&plugin, &input, &[], 256);
    let diff = max_diff(&out.0[2_400..], &input.0[2_400..])
        .max(max_diff(&out.1[2_400..], &input.1[2_400..]));
    println!("side bell on mono: {:.1} dB", db(diff / 0.5));
    assert!(db(diff / 0.5) < -120.0);
}

#[test]
fn a_side_high_pass_at_120_hz_makes_the_bass_mono() {
    let plugin = plugin();
    plugin.flush_values(&only(&[(0, FilterKind::HighPass, 120.0, 0.0, 0.707, SIDE)]));
    plugin.flush_values(&[(band_param_id(0, SLOT_SLOPE), 2.0)]);
    let frames = 24_000;
    let mut input = (tone(frames, 40.0, 0.4, 0.0), tone(frames, 40.0, 0.2, 1.0));
    for (l, r) in input.0.iter_mut().zip(input.1.iter_mut()) {
        let extra = *l * 0.5;
        *l += extra;
        *r -= extra;
    }
    let out = run(&plugin, &input, &[], 256);
    let tail = 9_600..frames;
    let side_in = rms(&side_of(&input)[tail.clone()]);
    let side_out = rms(&side_of(&out)[tail.clone()]);
    let mid_diff = max_diff(&mid_of(&out)[tail.clone()], &mid_of(&input)[tail.clone()]);
    println!(
        "side down {:.1} dB, mid off by {:.1} dB",
        db(side_out / side_in),
        db(mid_diff / 0.4)
    );
    assert!(db(side_out / side_in) < -24.0);
    assert!(db(mid_diff / 0.4) < -120.0);
}

/// The level of `got` over `want`, in dB, after the settle.
fn level_db(got: &[f32], want: &[f32]) -> f32 {
    db(rms(got) / rms(want))
}

#[test]
fn mid_gain_and_side_gain_change_only_their_lane() {
    let input = stereo_signal(24_000);
    let tail = 12_000..24_000;
    for (id, gain, mid_changes) in [
        (PARAM_MID_GAIN, 6.0, true),
        (PARAM_MID_GAIN, -9.0, true),
        (PARAM_SIDE_GAIN, 7.5, false),
        (PARAM_SIDE_GAIN, -16.0, false),
    ] {
        let plugin = plugin();
        plugin.flush_values(&only(&[]));
        plugin.flush_values(&[(id, gain)]);
        let out = run(&plugin, &input, &[], 256);
        let (changed_in, changed_out, other_in, other_out) = if mid_changes {
            (mid_of(&input), mid_of(&out), side_of(&input), side_of(&out))
        } else {
            (side_of(&input), side_of(&out), mid_of(&input), mid_of(&out))
        };
        let other = db(max_diff(&other_out[tail.clone()], &other_in[tail.clone()]) / 0.3);
        let level = level_db(&changed_out[tail.clone()], &changed_in[tail.clone()]);
        println!("gain {gain:+} dB: other lane {other:.1} dB, changed lane {level:+.3} dB");
        assert!(other < -120.0, "the other lane");
        assert!((level as f64 - gain).abs() < 0.05, "the changed lane");
    }
}

#[test]
fn a_mid_or_side_gain_step_has_no_step() {
    let input = stereo_signal(9_600);
    for (id, to) in [
        (PARAM_MID_GAIN, 16.0),
        (PARAM_MID_GAIN, -16.0),
        (PARAM_SIDE_GAIN, 16.0),
        (PARAM_SIDE_GAIN, -16.0),
    ] {
        let plugin = plugin();
        plugin.flush_values(&only(&[]));
        let out = run(&plugin, &input, &[(4_000, id, to)], 256);
        // The signal's own step at the louder of the two settings.
        let gain = decibel::db_to_gain(to as f32).max(1.0);
        let own = max_step(&input.0).max(max_step(&input.1)) * gain;
        let step = max_step(&out.0).max(max_step(&out.1));
        println!("{id} to {to:+}: step {step:.4}, own {own:.4}");
        assert!(step < 1.5 * own);
    }
}

#[test]
fn a_channel_event_lands_on_its_own_frame() {
    let input = stereo_signal(14_000);
    let setup = only(&[bell(3, STEREO)]);
    let (a, b) = (plugin(), plugin());
    for p in [&a, &b] {
        p.flush_values(&setup);
    }
    let frame = 12_500;
    let with = run(&a, &input, &[(frame, channel_id(3), MID)], 2_048);
    let without = run(&b, &input, &[], 2_048);
    assert_eq!(
        with.0[..frame],
        without.0[..frame],
        "left, before the frame"
    );
    assert_eq!(
        with.1[..frame],
        without.1[..frame],
        "right, before the frame"
    );
    let after = |s: &Stereo, from: usize, to: usize| {
        max_diff(&s.0[from..to], &without.0[from..to])
            .max(max_diff(&s.1[from..to], &without.1[from..to]))
    };
    let at = after(&with, frame, frame + 1);
    let later = after(&with, frame + 200, frame + 240);
    println!("difference at the frame {at:.2e}, 200 frames later {later:.3}");
    assert!(at < 1e-5, "the fade starts at full weight");
    assert!(later > 1e-3, "and moves away from the old render");
}

/// Renders the stereo signal with a Mid band, with `act` run between two
/// halves of it, so a load or a repeated value lands mid-stream.
fn reset_probe(act: impl Fn(&TestPlugin)) -> Stereo {
    let plugin = plugin();
    plugin.flush_values(&only(&[bell(3, MID)]));
    let input = stereo_signal(4_096);
    let first = run(
        &plugin,
        &(input.0[..2_048].to_vec(), input.1[..2_048].to_vec()),
        &[],
        256,
    );
    act(&plugin);
    let second = run(
        &plugin,
        &(input.0[2_048..].to_vec(), input.1[2_048..].to_vec()),
        &[],
        256,
    );
    ([first.0, second.0].concat(), [first.1, second.1].concat())
}

#[test]
fn a_preset_load_or_a_repeated_same_channel_resets_nothing() {
    let quiet = reset_probe(|_| {});
    let loaded = reset_probe(|p| {
        let saved = p.save().expect("save");
        assert!(p.load(&saved));
    });
    assert_eq!(loaded, quiet, "a preset load with the same Channel");
    let repeated =
        reset_probe(|p| p.flush_values(&[(channel_id(3), MID), (channel_id(2), STEREO)]));
    assert_eq!(repeated, quiet, "the same Channel again");
}

#[test]
fn a_channel_change_steps_no_more_than_the_fade() {
    let input = stereo_signal(12_288);
    let steps = |p: &TestPlugin, events: &[(usize, u32, f64)]| {
        let out = run(p, &input, events, 256);
        max_step(&out.0[6_000..]).max(max_step(&out.1[6_000..]))
    };
    // What a steady render, the input and a 2x switch alone step by.
    let steady = |channel: f64, switch: bool| {
        let p = plugin();
        p.flush_values(&only(&[
            bell(3, channel),
            (5, FilterKind::HighShelf, 3_000.0, 0.0, 0.7, STEREO),
        ]));
        let events = [(5_000, band_param_id(5, SLOT_FREQ), 14_000.0)];
        steps(&p, if switch { &events } else { &[] })
    };
    let own = max_step(&input.0).max(max_step(&input.1));
    let limit = 1.1
        * own
            .max(steady(STEREO, true))
            .max(steady(MID, true))
            .max(steady(SIDE, true))
            .max(steady(STEREO, false))
            .max(steady(MID, false))
            .max(steady(SIDE, false));
    println!("limit {limit:.4} (input steps {own:.4})");
    let freq5 = band_param_id(5, SLOT_FREQ);
    let mut worst = 0.0f32;
    let mut check = |label: &str, from: f64, events: &[(usize, u32, f64)]| {
        let p = plugin();
        p.flush_values(&only(&[
            bell(3, from),
            (5, FilterKind::HighShelf, 3_000.0, 0.0, 0.7, STEREO),
        ]));
        let step = steps(&p, events);
        println!("{label}: step {step:.4}");
        worst = worst.max(step);
        assert!(step < limit, "{label}: step {step} over {limit}");
    };
    let c = channel_id(3);
    for (a, b) in [
        (STEREO, MID),
        (STEREO, SIDE),
        (MID, STEREO),
        (MID, SIDE),
        (SIDE, STEREO),
        (SIDE, MID),
    ] {
        check(&format!("{a} -> {b}"), a, &[(8_000, c, b)]);
    }
    check(
        "Stereo -> Mid -> Side on adjacent frames",
        STEREO,
        &[(8_000, c, MID), (8_001, c, SIDE)],
    );
    check(
        "a Channel change back on the next frame",
        STEREO,
        &[(8_000, c, MID), (8_001, c, STEREO)],
    );
    check(
        "2x just before",
        STEREO,
        &[(7_900, freq5, 14_000.0), (8_000, c, MID)],
    );
    check(
        "2x just after",
        STEREO,
        &[(8_000, c, MID), (8_100, freq5, 14_000.0)],
    );
    check(
        "2x on the same frame",
        STEREO,
        &[(8_000, c, MID), (8_000, freq5, 14_000.0)],
    );
    check(
        "2x just before, back to 1x just after",
        MID,
        &[
            (7_900, freq5, 14_000.0),
            (8_000, c, SIDE),
            (8_100, freq5, 3_000.0),
        ],
    );
    println!("worst step {worst:.4}");
}

#[test]
fn a_band_automated_while_mid_then_set_to_stereo_filters_both_channels_alike() {
    let plugin = plugin();
    plugin.flush_values(&only(&[bell(3, MID)]));
    let mono = {
        let n = noise(24_000, 7, 0.6);
        (n.clone(), n)
    };
    let gain = band_param_id(3, SLOT_GAIN);
    let freq = band_param_id(3, SLOT_FREQ);
    let out = run(
        &plugin,
        &mono,
        &[
            (4_000, freq, 3_000.0),
            (4_000, gain, -9.0),
            (8_000, channel_id(3), STEREO),
        ],
        256,
    );
    let diff = max_diff(&out.0[10_000..], &out.1[10_000..]);
    println!("left against right after the switch: {diff:e}");
    assert_eq!(diff, 0.0, "the idle filter must follow the automation");
}

#[test]
fn an_off_band_automated_then_switched_on_uses_the_automated_values() {
    let input = stereo_signal(72_000);
    let automated = plugin();
    automated.flush_values(&only(&[(
        2,
        FilterKind::Peaking,
        1_000.0,
        0.0,
        1.0,
        STEREO,
    )]));
    let peaking = BandType::Filter(FilterKind::Peaking).to_param_value();
    let out = run(
        &automated,
        &input,
        &[
            (300, band_param_id(3, SLOT_FREQ), 2_000.0),
            (300, band_param_id(3, SLOT_GAIN), 9.0),
            (600, band_param_id(3, SLOT_TYPE), peaking),
        ],
        256,
    );
    let direct = plugin();
    direct.flush_values(&only(&[(
        3,
        FilterKind::Peaking,
        2_000.0,
        9.0,
        1.0,
        STEREO,
    )]));
    let want = run(&direct, &input, &[], 256);
    let tail = 60_000..72_000;
    let diff = max_diff(&out.0[tail.clone()], &want.0[tail.clone()])
        .max(max_diff(&out.1[tail.clone()], &want.1[tail]));
    println!(
        "switched-on band against a band set up directly: {:.1} dB",
        db(diff / 0.5)
    );
    assert!(db(diff / 0.5) < -120.0);
}

#[test]
fn process_allocates_nothing() {
    const BLOCK: usize = 256;
    let plugin = plugin();
    plugin.flush_values(&only(&[
        bell(3, STEREO),
        (5, FilterKind::HighShelf, 3_000.0, 3.0, 0.7, STEREO),
    ]));
    let input = stereo_signal(BLOCK);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut block = |n: usize| {
        let channel = [MID, SIDE, STEREO][n % 3];
        let freq = if n % 7 < 3 { 14_000.0 } else { 3_000.0 };
        let events = [
            TimedEvent::Param(10, channel_id(3), channel),
            TimedEvent::Param(11, channel_id(5), SIDE),
            TimedEvent::Param(100, channel_id(3), [SIDE, STEREO, MID][n % 3]),
            TimedEvent::Param(120, band_param_id(5, SLOT_FREQ), freq),
            TimedEvent::Param(130, PARAM_MID_GAIN, (n % 5) as f64 * 3.0),
            TimedEvent::Param(130, PARAM_SIDE_GAIN, -((n % 4) as f64) * 4.0),
        ];
        plugin.process_timed(Some((&input.0, &input.1)), &mut l, &mut r, &events);
    };
    for n in 0..30 {
        block(n);
    }
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for n in 30..300 {
        block(n);
    }
    assert_eq!(
        (
            alloc_counter::thread_alloc_count() - allocs,
            alloc_counter::thread_free_count() - frees
        ),
        (0, 0)
    );
}

/// Where the EQ's output depends on how its processing is cut (pre-existing,
/// all-Stereo): the same input whole, cut every 53 frames and every frame, at 1x
/// and with the 2x path active, settled and with a band gliding.
/// `cargo test --release block_cut -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, printed"]
fn block_cut_measurement() {
    let frames = 8_192;
    let input = stereo_signal(frames);
    let warm = (vec![0.0f32; 20_000], vec![0.0f32; 20_000]);
    for (label, high) in [("1x", 3_000.0), ("2x", 15_000.0)] {
        for (glide, events) in [
            ("settled", vec![]),
            (
                "gliding",
                vec![
                    (0, band_param_id(2, SLOT_GAIN), 6.0),
                    (0, band_param_id(3, SLOT_FREQ), 1_600.0),
                ],
            ),
        ] {
            let render = |cut: usize| {
                let plugin = plugin();
                plugin.flush_values(&super::param_tests::band_settings());
                plugin.flush_values(&[(band_param_id(6, SLOT_FREQ), high)]);
                run(&plugin, &warm, &[], 20_000);
                run(&plugin, &input, &events, cut)
            };
            let whole = render(frames);
            let level = peak(&whole.0).max(peak(&whole.1));
            for cut in [53, 1] {
                let cut_out = render(cut);
                let diff = max_diff(&whole.0, &cut_out.0).max(max_diff(&whole.1, &cut_out.1));
                println!(
                    "{label} {glide} cut {cut}: max diff {diff:.3e}, {:.1} dB under the output peak {level:.4}, {:.1} dB under the input peak {:.2}",
                    db(diff / level),
                    db(diff / peak(&input.0)),
                    peak(&input.0)
                );
            }
        }
    }
}

/// Seven bands all fading during a path crossfade against seven steady Stereo
/// bands, per 256-frame block. `cargo test --release worst_block -- --ignored --nocapture`
#[test]
#[ignore = "a benchmark, printed"]
fn worst_block_bench() {
    const BLOCK: usize = 256;
    let input = stereo_signal(BLOCK);
    let bands: Vec<_> = (0..BAND_COUNT)
        .map(|b| {
            (
                b,
                FilterKind::Peaking,
                100.0 * 1.9f64.powi(b as i32),
                6.0,
                1.0,
                STEREO,
            )
        })
        .collect();
    let run_case = |fading: bool| {
        let plugin = plugin();
        plugin.flush_values(&only(&bands));
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let mut times = Vec::new();
        for n in 0..4_000 {
            let mut events = Vec::new();
            if fading && n % 12 == 0 {
                // All seven change Channel, and the 2x path switches in or out.
                let channel = [MID, SIDE, STEREO][(n / 12) % 3];
                events
                    .extend((0..BAND_COUNT).map(|b| TimedEvent::Param(0, channel_id(b), channel)));
                let freq = if (n / 12) % 2 == 0 { 15_000.0 } else { 3_000.0 };
                events.push(TimedEvent::Param(0, band_param_id(6, SLOT_FREQ), freq));
            }
            let start = std::time::Instant::now();
            plugin.process_timed(Some((&input.0, &input.1)), &mut l, &mut r, &events);
            // Only the blocks in which a fade or the path crossfade runs (two out of
            // twelve), against every block of the steady case.
            if !fading || n % 12 < 3 {
                times.push(start.elapsed().as_nanos() as u64);
            }
        }
        times.sort_unstable();
        (times[times.len() / 2], times[times.len() - 1])
    };
    for label in ["steady Stereo", "fading + path crossfade"] {
        let (median, worst) = run_case(label != "steady Stereo");
        println!("{label}: median {median} ns, worst {worst} ns per {BLOCK}-frame block");
    }
}
