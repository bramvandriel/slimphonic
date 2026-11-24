use super::*;
use std::f32::consts::TAU;
use xorshift::XorShift64Star;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

const SR: f32 = 48_000.0;
/// Where the (first) hit starts in the synthetic scenes, in samples.
const HIT_AT: usize = 24_000;

fn ms(m: f32) -> usize {
    (m * 0.001 * SR) as usize
}

fn noise(rng: &mut XorShift64Star) -> f32 {
    rng.next_f32() * 2.0 - 1.0
}

/// A stationary noise pad of amplitude `pad` with hits of the given (start, amplitude):
/// noise under a 5 ms exponential decay. Mono (left = right).
fn scene(seconds: f32, pad: f32, hits: &[(usize, f32)]) -> Vec<f32> {
    let mut rng = XorShift64Star::new(0x5eed);
    let n = (seconds * SR) as usize;
    let mut x: Vec<f32> = (0..n).map(|_| pad * noise(&mut rng)).collect();
    for &(start, amp) in hits {
        for k in 0..ms(60.0) {
            if let Some(v) = x.get_mut(start + k) {
                *v += amp * noise(&mut rng) * (-(k as f32) / (0.005 * SR)).exp();
            }
        }
    }
    x
}

/// The standard scene: a hit at amplitude 1.0 over a pad 30 dB below it, scaled whole.
fn standard_scene(scale_db: f32) -> Vec<f32> {
    let g = 10f32.powf(scale_db / 20.0);
    scene(1.5, 0.0316, &[(HIT_AT, 1.0)])
        .into_iter()
        .map(|v| v * g)
        .collect()
}

struct Run {
    out: Vec<f32>,
    /// `last_gain_db` after every hop.
    gain: Vec<f32>,
}

fn run_with(params: ShaperParams, input: &[f32]) -> Run {
    let mut s = TransientShaper::new(SR);
    s.set_params(&params);
    let mut l = input.to_vec();
    let mut r = input.to_vec();
    let mut gain = Vec::new();
    for (cl, cr) in l.chunks_mut(HOP).zip(r.chunks_mut(HOP)) {
        s.process_stereo(cl, cr);
        gain.push(s.last_gain_db());
    }
    Run { out: l, gain }
}
/// The setting the plan's §2 behavioural tests were specified at (Medium, Release 300 ms,
/// Split 250 Hz, Low 50 %), kept apart from `ShaperParams::default()` so the plugin's
/// shipped defaults can change without moving these measurements.
fn reference_params() -> ShaperParams {
    ShaperParams {
        transient_ms: 8.0,
        release_ms: 300.0,
        split_hz: 250.0,
        low_pct: 50.0,
        ..ShaperParams::default()
    }
}

fn p(f: impl FnOnce(&mut ShaperParams)) -> ShaperParams {
    let mut q = reference_params();
    f(&mut q);
    q
}

fn rms_db(x: &[f32]) -> f32 {
    let ms = x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64;
    (10.0 * (ms + 1e-30).log10()) as f32
}

/// Output level change in dB over `[from, from + len)` of the input, the output read one
/// lookahead later.
fn change_db(run: &Run, input: &[f32], from: usize, len: usize) -> f32 {
    let d = TransientShaper::new(SR).latency_samples() as usize;
    rms_db(&run.out[from + d..from + d + len]) - rms_db(&input[from..from + len])
}

#[test]
fn latency_is_the_lookahead_in_samples() {
    assert_eq!(TransientShaper::new(48_000.0).latency_samples(), 72);
    assert_eq!(TransientShaper::new(96_000.0).latency_samples(), 144);
}

/// Largest gain difference between the 0 dB scene and the same scene scaled by `scale_db`,
/// over the hops after start-up where the scaled scene sits above the floor's fade (the
/// floor, by design, is the one level dependence). Link is off: it averages the gain, which
/// the missing floor-faded hops would shift.
fn level_dependence_db(scale_db: f32, attack: f32, sustain: f32) -> (f32, usize) {
    let params = p(|q| {
        q.attack_pct = attack;
        q.sustain_pct = sustain;
        q.link = false;
    });
    let reference = standard_scene(0.0);
    let scaled = standard_scene(scale_db);
    let (a, b) = (run_with(params, &reference), run_with(params, &scaled));
    let mut meter = LevelHop::new(2.0, SR);
    let mut worst = 0.0f32;
    let mut compared = 0;
    for (hop, chunk) in scaled.chunks(HOP).enumerate() {
        let level = chunk
            .iter()
            .filter_map(|&v| meter.push(v))
            .last()
            .unwrap_or(-120.0);
        if hop * HOP < ms(250.0) || level < -69.5 {
            continue;
        }
        compared += 1;
        worst = worst.max((a.gain[hop] - b.gain[hop]).abs());
    }
    (worst, compared)
}

#[test]
fn the_same_scene_at_0_and_minus_40_db_gets_the_same_gain_curve_within_0_2_db() {
    let (worst, compared) = level_dependence_db(-40.0, 100.0, 100.0);
    assert!(compared > 50, "{compared}");
    assert!(worst < 0.2, "{worst}");
}

#[test]
fn the_same_scene_at_0_and_minus_50_db_gets_the_same_gain_curve_within_0_2_db() {
    // At -60 dB the pad sits under the floor, where the followers hold instead of tracking
    // it, so a hit there is read from the held value: not level independent by design.
    let (worst, compared) = level_dependence_db(-50.0, 100.0, 100.0);
    assert!(compared > 10, "{compared}");
    assert!(worst < 0.2, "{worst}");
}

#[test]
fn attack_plus_100_raises_the_first_10_ms_rms_by_at_least_6_db_and_leaves_the_pad_after_200_ms_within_0_4_db(
) {
    let x = standard_scene(0.0);
    let run = run_with(p(|q| q.attack_pct = 100.0), &x);
    let rise = change_db(&run, &x, HIT_AT, ms(10.0));
    assert!(rise >= 6.0, "{rise}");
    let pad = change_db(&run, &x, HIT_AT + ms(200.0), ms(100.0));
    // The low band shares the hit's boost, so Link's compensation after it is a little deeper.
    assert!(pad.abs() <= 0.4, "{pad}");
}

#[test]
fn attack_minus_100_lowers_the_first_10_ms_rms_by_at_least_6_db() {
    let x = standard_scene(0.0);
    let run = run_with(p(|q| q.attack_pct = -100.0), &x);
    let fall = change_db(&run, &x, HIT_AT, ms(10.0));
    assert!(fall <= -6.0, "{fall}");
}

#[test]
fn a_boost_lands_on_the_peak_sample() {
    let x = standard_scene(0.0);
    let d = TransientShaper::new(SR).latency_samples() as usize;
    let peak = (HIT_AT..HIT_AT + ms(20.0))
        .max_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs()))
        .unwrap();
    let at_peak = |run: &Run| 20.0 * (run.out[peak + d].abs() / x[peak].abs()).log10();
    let up = at_peak(&run_with(p(|q| q.attack_pct = 100.0), &x));
    assert!(up >= 3.0, "boost on the peak sample: {up} dB");
    let down = at_peak(&run_with(p(|q| q.attack_pct = -100.0), &x));
    assert!(down <= -6.0, "cut on the peak sample: {down} dB");
}

#[test]
fn sustain_plus_100_raises_100_to_300_ms_after_the_hit_and_minus_100_lowers_it_with_the_first_5_ms_within_0_5_db(
) {
    let x = standard_scene(0.0);
    let up = run_with(p(|q| q.sustain_pct = 100.0), &x);
    let down = run_with(p(|q| q.sustain_pct = -100.0), &x);
    let (from, len) = (HIT_AT + ms(100.0), ms(200.0));
    let raised = change_db(&up, &x, from, len);
    let lowered = change_db(&down, &x, from, len);
    assert!(raised >= 3.0, "{raised}");
    assert!(lowered <= -3.0, "{lowered}");
    for run in [&up, &down] {
        let head = change_db(run, &x, HIT_AT, ms(5.0));
        assert!(head.abs() <= 0.5, "{head}");
    }
}

#[test]
fn detail_100_brings_a_minus_20_db_hits_gain_closer_to_the_0_db_hits() {
    // The small hit is 20 dB under the big one; the pad sits between them.
    let x = scene(2.5, 0.1, &[(HIT_AT, 1.0), (HIT_AT + ms(1000.0), 0.1 * 3.0)]);
    let peak = |gain: &[f32], from: usize| {
        gain[from / HOP..(from + ms(30.0)) / HOP]
            .iter()
            .fold(0.0f32, |m, g| m.max(g.abs()))
    };
    let gap = |detail: f32| {
        let run = run_with(
            p(|q| {
                q.attack_pct = 100.0;
                q.detail_pct = detail;
                q.link = false;
            }),
            &x,
        );
        (peak(&run.gain, HIT_AT) - peak(&run.gain, HIT_AT + ms(1000.0))).abs()
    };
    let (flat, detailed) = (gap(0.0), gap(100.0));
    assert!(flat > 1.0, "the control must differ: {flat}");
    assert!(detailed < flat, "{detailed} !< {flat}");
}

#[test]
fn curves_are_monotone_and_zero_is_identity() {
    let x = standard_scene(0.0);
    for which in 0..2 {
        let peaks: Vec<f32> = [-100.0f32, -50.0, 0.0, 50.0, 100.0]
            .iter()
            .map(|&c| {
                let run = run_with(
                    p(|q| {
                        q.link = false;
                        if which == 0 {
                            q.attack_pct = 30.0;
                            q.attack_curve = c;
                        } else {
                            q.sustain_pct = 30.0;
                            q.release_curve = c;
                        }
                    }),
                    &x,
                );
                run.gain.iter().map(|g| g.abs()).sum::<f32>()
            })
            .collect();
        assert!(
            peaks.windows(2).all(|w| w[1] <= w[0] + 1e-3),
            "{which}: {peaks:?}"
        );
        assert!(
            peaks[0] > peaks[4],
            "{which}: the curve must act: {peaks:?}"
        );
    }
    // Zero is the unbent mapping: the curve value written as 0 changes nothing.
    let a = run_with(p(|q| q.attack_pct = 30.0), &x);
    let b = run_with(
        p(|q| {
            q.attack_pct = 30.0;
            q.attack_curve = 0.0;
            q.release_curve = 0.0;
        }),
        &x,
    );
    assert_eq!(a.out, b.out);
}

#[test]
fn silence_gives_unity_gain() {
    let run = run_with(
        p(|q| {
            q.attack_pct = 100.0;
            q.sustain_pct = 100.0;
        }),
        &vec![0.0; 24_000],
    );
    assert!(run.out.iter().all(|v| *v == 0.0));
    assert!(run.gain.iter().all(|g| *g == 0.0));
}

fn tone(freq: f32, seconds: f32) -> Vec<f32> {
    (0..(seconds * SR) as usize)
        .map(|i| 0.5 * (TAU * freq * i as f32 / SR).sin())
        .collect()
}

#[test]
fn steady_tones_give_unity_gain() {
    for (freq, tolerance) in [(1000.0f32, 0.02f32), (40.0, 0.1), (60.0, 0.1), (100.0, 0.1)] {
        let x = tone(freq, 4.0);
        for (attack, sustain) in [(100.0, 100.0), (-100.0, -100.0)] {
            let run = run_with(
                p(|q| {
                    q.attack_pct = attack;
                    q.sustain_pct = sustain;
                    q.low_pct = 100.0;
                }),
                &x,
            );
            let from = x.len() - 48_000;
            let change = change_db(&run, &x, from - 100, 48_000);
            assert!(
                change.abs() <= tolerance,
                "{freq} Hz at {attack}/{sustain}: {change} dB"
            );
        }
    }
}

#[test]
fn a_hit_below_the_floor_is_not_shaped() {
    // The whole scene at -95 dBFS.
    let x = standard_scene(-95.0);
    let run = run_with(
        p(|q| {
            q.attack_pct = 100.0;
            q.sustain_pct = 100.0;
        }),
        &x,
    );
    assert!(
        run.gain.iter().all(|g| g.abs() < 0.05),
        "{:?}",
        run.gain.iter().cloned().fold(0.0, f32::max)
    );
}

#[test]
fn low_0_leaves_a_60_hz_thump_within_0_05_db_while_an_8_khz_tick_is_shaped() {
    let n = 48_000;
    let mut thump = vec![0.0f32; n];
    let mut tick = vec![0.0f32; n];
    for k in 0..ms(300.0) {
        let t = k as f32 / SR;
        let fade = (0.5 - 0.5 * (TAU * 0.5 * (k as f32 / ms(20.0) as f32).min(1.0)).cos()).min(1.0);
        thump[HIT_AT / 2 + k] = 0.8 * fade * (TAU * 60.0 * t).sin() * (-t / 0.08).exp();
    }
    for k in 0..ms(20.0) {
        let t = k as f32 / SR;
        tick[HIT_AT / 2 + k] = 0.5 * (TAU * 8000.0 * t).sin() * (-t / 0.002).exp();
    }
    let params = p(|q| {
        q.attack_pct = 100.0;
        q.sustain_pct = 100.0;
        q.low_pct = 0.0;
        q.link = false;
    });
    let thump_change = change_db(
        &run_with(params, &thump),
        &thump,
        HIT_AT / 2 - 200,
        ms(500.0),
    );
    assert!(thump_change.abs() <= 0.05, "{thump_change}");
    let tick_change = change_db(&run_with(params, &tick), &tick, HIT_AT / 2 - 200, ms(500.0));
    assert!(tick_change.abs() >= 1.0, "{tick_change}");
}

#[test]
fn link_holds_a_burst_loop_within_1_5_db_over_its_last_2_s() {
    // Link holds the *mean applied gain in dB* near 0 (not the energy, which a sparse
    // loop's boosted hits dominate): the mean of the high band's gain over the last 2 s.
    let hits: Vec<(usize, f32)> = (0..24).map(|i| (i * ms(250.0) + 2000, 1.0)).collect();
    let x = scene(6.0, 0.02, &hits);
    let mean_gain = |link: bool| {
        let run = run_with(
            p(|q| {
                q.attack_pct = 100.0;
                q.link = link;
            }),
            &x,
        );
        let tail = &run.gain[run.gain.len() - 2 * 48_000 / HOP..];
        tail.iter().sum::<f32>() / tail.len() as f32
    };
    let linked = mean_gain(true);
    assert!(linked.abs() <= 1.5, "{linked}");
    let free = mean_gain(false);
    assert!(
        free > linked.abs() + 0.5,
        "link must act: {free} vs {linked}"
    );
}

#[test]
fn segments_of_any_length_match_one_long_block() {
    let x = standard_scene(0.0);
    let params = p(|q| {
        q.attack_pct = 80.0;
        q.sustain_pct = 40.0;
        q.detail_pct = 50.0;
    });
    let whole = run_with(params, &x).out;
    for seg in [1usize, 3, 7, 8, 9, 100, 257] {
        let mut s = TransientShaper::new(SR);
        s.set_params(&params);
        let mut l = x.clone();
        let mut r = x.clone();
        for (cl, cr) in l.chunks_mut(seg).zip(r.chunks_mut(seg)) {
            s.process_stereo(cl, cr);
        }
        assert_eq!(l, whole, "segments of {seg}");
    }
}

#[test]
fn reset_returns_to_the_start_up_state() {
    let x = standard_scene(0.0);
    let params = p(|q| {
        q.attack_pct = 100.0;
        q.sustain_pct = 100.0;
    });
    let first = run_with(params, &x).out;
    let mut s = TransientShaper::new(SR);
    s.set_params(&params);
    let (mut a, mut b) = (x.clone(), x.clone());
    s.process_stereo(&mut a, &mut b);
    s.reset();
    let (mut a, mut b) = (x.clone(), x.clone());
    s.process_stereo(&mut a, &mut b);
    assert_eq!(a, first);
}

/// What the dry path carries: the input through the crossover's low + high sum (an all-pass).
fn dry_through_the_crossover(x: &[f32]) -> Vec<f32> {
    let mut c = crossover::Lr4Crossover::new(reference_params().split_hz, SR);
    x.iter()
        .map(|&v| {
            let (lo, hi) = c.split(v);
            lo + hi
        })
        .collect()
}

#[test]
fn mix_0_is_the_all_passed_delayed_input_and_clip_stays_under_0_dbfs() {
    let x = standard_scene(0.0);
    let run = run_with(
        p(|q| {
            q.attack_pct = 100.0;
            q.mix_pct = 0.0;
        }),
        &x,
    );
    let d = TransientShaper::new(SR).latency_samples() as usize;
    // The mix gain ramps in from its start-up value, which already is mix 0.
    assert_eq!(&run.out[d..], &dry_through_the_crossover(&x)[..x.len() - d]);
    let loud: Vec<f32> = x.iter().map(|v| v * 8.0).collect();
    let run = run_with(p(|q| q.clip = true), &loud);
    let peak = run.out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(peak <= 1.0 && peak > 0.95, "{peak}");
}

#[test]
fn process_never_allocates() {
    let x = standard_scene(0.0);
    let mut s = TransientShaper::new(SR);
    let mut l = x.clone();
    let mut r = x.clone();
    s.process_stereo(&mut l[..1000], &mut r[..1000]);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    let mut at = 1000;
    for (i, seg) in [5usize, 300, 1, 8192, 77, 600]
        .iter()
        .cycle()
        .take(40)
        .enumerate()
    {
        let end = (at + seg).min(l.len());
        s.set_params(&p(|q| {
            q.attack_pct = (i as f32 * 7.0) % 100.0;
            q.drive_pct = 30.0;
            q.split_hz = 200.0 + i as f32 * 10.0;
            q.transient_ms = 20.0;
            q.clip = i % 2 == 0;
        }));
        s.process_stereo(&mut l[at..end], &mut r[at..end]);
        at = if end >= l.len() { 0 } else { end };
        s.last_gain_db();
    }
    s.reset();
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
}

#[test]
#[ignore]
fn bench_shaper_vs_compressor() {
    use dynamics_core::{DynamicsProcessor, GainMode};
    use std::hint::black_box;
    use std::time::Instant;

    let profile = std::process::Command::new("powerprofilesctl")
        .arg("get")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|_| "unknown".into());
    let frames = 1 << 20;
    let x = scene(
        frames as f32 / SR,
        0.05,
        &[(HIT_AT, 0.8), (HIT_AT * 5, 0.8)],
    );
    let mut shaper = TransientShaper::new(SR);
    shaper.set_params(&p(|q| {
        q.attack_pct = 60.0;
        q.sustain_pct = 40.0;
    }));
    let mut comp = DynamicsProcessor::new(GainMode::Compress, SR);
    let (mut best_s, mut best_c) = (f64::MAX, f64::MAX);
    for _ in 0..5 {
        let mut l = x.clone();
        let mut r = x.clone();
        let t = Instant::now();
        for (cl, cr) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
            shaper.process_stereo(cl, cr);
        }
        best_s = best_s.min(t.elapsed().as_secs_f64());
        black_box(&l);
        let t = Instant::now();
        let mut acc = 0.0f32;
        for v in &x {
            let (gl, gr) = comp.process_stereo(*v, *v);
            acc += gl.gain_linear * v + gr.gain_linear * v;
        }
        best_c = best_c.min(t.elapsed().as_secs_f64());
        black_box(acc);
    }
    let (ns_s, ns_c) = (best_s * 1e9 / frames as f64, best_c * 1e9 / frames as f64);
    println!(
        "power profile {profile}: shaper {ns_s:.1} ns/frame, compressor {ns_c:.1} ns/frame, ratio {:.2}x",
        ns_s / ns_c
    );
}

fn stick_clicks(seconds: f32) -> Vec<f32> {
    // Sharp clicks (0.5 ms decay) every 0.5 s over a quiet pad: the lookahead's test.
    let hits: Vec<(usize, f32)> = (0..(seconds * 2.0) as usize)
        .map(|i| (i * ms(500.0) + 3000, 0.9))
        .collect();
    let mut rng = XorShift64Star::new(7);
    let mut x = scene(seconds, 0.01, &[]);
    for (start, amp) in hits {
        for k in 0..ms(12.0) {
            x[start + k] += amp * noise(&mut rng) * (-(k as f32) / (0.0005 * SR)).exp();
        }
    }
    x
}

/// Writes the listening files into `target/live/` for Bram to judge by ear.
#[test]
#[ignore]
fn write_listening_file() {
    let dir = std::path::Path::new("target/live");
    std::fs::create_dir_all(dir).unwrap();
    // A small loop: kick-like thump, snare-like noise burst, hat ticks, over a soft pad.
    let n = (4.0 * SR) as usize;
    let mut rng = XorShift64Star::new(99);
    let mut song: Vec<f32> = (0..n).map(|_| 0.01 * noise(&mut rng)).collect();
    for beat in 0..8 {
        let at = beat * ms(500.0) + 2000;
        for k in 0..ms(250.0) {
            let t = k as f32 / SR;
            if beat % 2 == 0 {
                song[at + k] +=
                    0.7 * (TAU * (50.0 + 60.0 * (-t / 0.02).exp()) * t).sin() * (-t / 0.09).exp();
            } else {
                song[at + k] += 0.6 * noise(&mut rng) * (-t / 0.05).exp();
            }
            if k < ms(30.0) {
                song[at + ms(250.0) + k] += 0.25 * (TAU * 8000.0 * t).sin() * (-t / 0.004).exp();
            }
        }
    }
    let clicks = stick_clicks(4.0);
    let write = |name: &str, params: ShaperParams, input: &[f32]| {
        let run = run_with(params, input);
        let mut inter = Vec::with_capacity(run.out.len() * 2);
        for v in &run.out {
            inter.push(*v);
            inter.push(*v);
        }
        wav_writer::write_wav_f32(&dir.join(name), 2, SR as u32, &inter).unwrap();
    };
    write("transient_dry.wav", ShaperParams::default(), &song);
    write(
        "transient_attack_plus100.wav",
        p(|q| q.attack_pct = 100.0),
        &song,
    );
    write(
        "transient_attack_minus100.wav",
        p(|q| q.attack_pct = -100.0),
        &song,
    );
    write(
        "transient_sustain_plus100.wav",
        p(|q| q.sustain_pct = 100.0),
        &song,
    );
    write(
        "transient_sustain_minus100.wav",
        p(|q| q.sustain_pct = -100.0),
        &song,
    );
    write(
        "transient_detail100_attack_plus100.wav",
        p(|q| {
            q.attack_pct = 100.0;
            q.detail_pct = 100.0;
        }),
        &song,
    );
    for (name, ms) in [("sharp", 3.0), ("medium", 8.0), ("soft", 20.0)] {
        write(
            &format!("transient_speed_{name}_attack_plus100.wav"),
            p(|q| {
                q.attack_pct = 100.0;
                q.transient_ms = ms;
            }),
            &song,
        );
    }
    for (name, c) in [("sharp", -100.0), ("soft", 100.0)] {
        write(
            &format!("transient_attack_curve_{name}_attack_plus60.wav"),
            p(|q| {
                q.attack_pct = 60.0;
                q.attack_curve = c;
            }),
            &song,
        );
        write(
            &format!("transient_release_curve_{name}_sustain_plus60.wav"),
            p(|q| {
                q.sustain_pct = 60.0;
                q.release_curve = c;
            }),
            &song,
        );
    }
    write("transient_clicks_dry.wav", ShaperParams::default(), &clicks);
    write(
        "transient_clicks_attack_minus100_lookahead.wav",
        p(|q| q.attack_pct = -100.0),
        &clicks,
    );
    write(
        "transient_clicks_attack_plus100_lookahead.wav",
        p(|q| q.attack_pct = 100.0),
        &clicks,
    );
}

fn drum_run(amount: f32, input: &[f32]) -> Vec<f32> {
    let mut d = DrumPunch::new(SR);
    d.set_amount(amount);
    let mut l = input.to_vec();
    let mut r = input.to_vec();
    for (cl, cr) in l.chunks_mut(HOP).zip(r.chunks_mut(HOP)) {
        d.process_stereo(cl, cr);
    }
    l
}

#[test]
fn neutral_is_the_fixed_base_with_every_stage_at_zero() {
    let q = drum_punch_params(0.5);
    let base = ShaperParams {
        transient_ms: 3.0,
        release_ms: 150.0,
        split_hz: 150.0,
        low_pct: 60.0,
        ..ShaperParams::default()
    };
    assert_eq!(q, base);
    assert_eq!(drum_punch_params(f32::NAN), base);
    for v in [
        q.attack_pct,
        q.sustain_pct,
        q.detail_pct,
        q.attack_curve,
        q.release_curve,
    ] {
        assert_eq!(v, 0.0);
    }
}

#[test]
fn the_endpoints_match_the_table() {
    let hi = drum_punch_params(1.0);
    assert_eq!(hi.attack_pct, 100.0);
    assert_eq!(hi.sustain_pct, -40.0);
    assert_eq!(hi.detail_pct, 60.0);
    assert_eq!(hi.attack_curve, -30.0);
    assert_eq!((hi.release_ms, hi.transient_ms), (150.0, 3.0));
    let lo = drum_punch_params(0.0);
    assert_eq!(lo.attack_pct, -100.0);
    assert_eq!(lo.sustain_pct, 25.0);
    assert_eq!(lo.detail_pct, 0.0);
    assert_eq!(lo.attack_curve, 40.0);
    assert_eq!((lo.release_ms, lo.transient_ms), (250.0, 8.0));
    assert_eq!(drum_punch_params(7.0), hi);
    assert_eq!(drum_punch_params(-3.0), lo);
    for q in [hi, lo] {
        assert_eq!(
            (q.split_hz, q.low_pct, q.mix_pct, q.drive_pct),
            (150.0, 60.0, 100.0, 0.0)
        );
        assert!(q.link && !q.clip && q.output_db == 0.0 && q.release_curve == 0.0);
    }
}

#[test]
fn attack_is_monotone_in_the_knob() {
    let mut prev = f32::NEG_INFINITY;
    for i in 0..=100 {
        let a = drum_punch_params(i as f32 / 100.0).attack_pct;
        assert!(a >= prev, "{i}: {a} < {prev}");
        prev = a;
    }
}

/// The LR4 split's low + high is an all-pass (flat magnitude, a phase turn around the split
/// frequency), so neutral equals the input through that crossover, delayed: every other stage
/// is exactly unity.
#[test]
fn half_is_bypass_up_to_the_lookahead_delay() {
    let x = standard_scene(0.0);
    let y = drum_run(0.5, &x);
    let d = DrumPunch::new(SR).latency_samples() as usize;
    let mut xo = crossover::Lr4Crossover::new(150.0, SR);
    let allpassed: Vec<f32> = x
        .iter()
        .map(|v| {
            let (lo, hi) = xo.split(*v);
            lo + hi
        })
        .collect();
    let worst = (ms(250.0)..x.len())
        .map(|i| (y[i] - allpassed[i - d]).abs())
        .fold(0.0f32, f32::max);
    assert!(worst < 1e-6, "{worst}");
    // And the level is untouched: the all-pass keeps the energy.
    let drift = (rms_db(&y[ms(250.0)..]) - rms_db(&x[ms(250.0) - d..x.len() - d])).abs();
    assert!(drift < 0.05, "{drift}");
}

#[test]
fn one_raises_a_hits_first_10_ms_by_at_least_6_db_and_zero_lowers_it() {
    let x = standard_scene(0.0);
    let d = DrumPunch::new(SR).latency_samples() as usize;
    let change = |amount: f32| {
        let y = drum_run(amount, &x);
        rms_db(&y[HIT_AT + d..HIT_AT + d + ms(10.0)]) - rms_db(&x[HIT_AT..HIT_AT + ms(10.0)])
    };
    let up = change(1.0);
    let down = change(0.0);
    assert!(up >= 6.0, "{up}");
    assert!(down < -1.0, "{down}");
}

#[test]
fn drum_punch_never_allocates() {
    let x = standard_scene(0.0);
    let mut d = DrumPunch::new(SR);
    let mut l = x.clone();
    let mut r = x.clone();
    d.process_stereo(&mut l[..1000], &mut r[..1000]);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    let mut at = 1000;
    for (i, seg) in [5usize, 300, 1, 8192, 77]
        .iter()
        .cycle()
        .take(30)
        .enumerate()
    {
        let end = (at + seg).min(l.len());
        d.set_amount((i % 11) as f32 / 10.0);
        d.process_stereo(&mut l[at..end], &mut r[at..end]);
        at = if end >= l.len() { 0 } else { end };
        d.last_gain_db();
    }
    d.reset();
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
}

/// A synthetic kit in a two-bar pattern at 120 BPM (4 s): kick on 1 and 3, snare on 2 and 4,
/// a hat tick on every off-beat eighth. The Drum Kit's factory samples are not reachable from
/// this crate's tests (they live in the plugin project), so the kit is synthesized.
fn synthetic_kit_pattern() -> Vec<f32> {
    let mut rng = XorShift64Star::new(0xd111);
    let mut x = vec![0.0f32; (4.0 * SR) as usize];
    for beat in 0..8 {
        let at = beat * ms(500.0);
        for k in 0..ms(300.0) {
            let t = k as f32 / SR;
            if beat % 2 == 0 {
                x[at + k] += 0.8 * (TAU * 60.0 * t).sin() * (-t / 0.12).exp();
            } else {
                x[at + k] += 0.6 * noise(&mut rng) * (-t / 0.06).exp();
            }
        }
        for k in 0..ms(30.0) {
            let t = k as f32 / SR;
            x[at + ms(250.0) + k] += 0.25 * (TAU * 8000.0 * t).sin() * (-t / 0.004).exp();
        }
    }
    x
}

#[test]
#[ignore]
fn write_drum_punch_listening_files() {
    let dir = std::path::Path::new("target/live");
    std::fs::create_dir_all(dir).unwrap();
    let kit = synthetic_kit_pattern();
    for (name, amount) in [("0", 0.0), ("50", 0.5), ("100", 1.0)] {
        let y = drum_run(amount, &kit);
        let inter: Vec<f32> = y.iter().flat_map(|v| [*v, *v]).collect();
        let path = dir.join(format!("transient_drum_punch_{name}.wav"));
        wav_writer::write_wav_f32(&path, 2, SR as u32, &inter).unwrap();
    }
}

/// Partial recomputation (only the fields that moved) must equal recomputing everything.
#[test]
fn per_field_param_changes_match_full_recomputation() {
    let x = standard_scene(0.0);
    let mut rng = XorShift64Star::new(0xface);
    let mut next = |lo: f32, hi: f32| lo + (hi - lo) * rng.next_f32();
    let mut steps = Vec::new();
    let mut cur = ShaperParams::default();
    // Move one to three fields at a time, sometimes onto a curve of exactly 0.
    for k in 0..40 {
        for _ in 0..1 + k % 3 {
            match next(0.0, 12.0) as u32 {
                0 => cur.attack_pct = next(-100.0, 100.0),
                1 => cur.sustain_pct = next(-100.0, 100.0),
                2 => cur.detail_pct = next(0.0, 100.0),
                3 => cur.release_ms = next(50.0, 1500.0),
                4 => cur.attack_curve = if k % 4 == 0 { 0.0 } else { next(-100.0, 100.0) },
                5 => cur.release_curve = if k % 5 == 0 { 0.0 } else { next(-100.0, 100.0) },
                6 => cur.split_hz = next(60.0, 1000.0),
                7 => cur.low_pct = next(0.0, 100.0),
                8 => cur.drive_pct = next(0.0, 100.0),
                9 => cur.mix_pct = next(0.0, 100.0),
                10 => cur.output_db = next(-12.0, 12.0),
                _ => cur.transient_ms = [3.0, 8.0, 20.0][k % 3],
            }
        }
        steps.push(cur);
    }
    let seg = x.len() / steps.len();
    let (mut partial, mut full) = (TransientShaper::new(SR), TransientShaper::new(SR));
    for (i, params) in steps.iter().enumerate() {
        partial.set_params(params);
        full.set_params_full(params);
        let range = i * seg..(i + 1) * seg;
        let (mut pl, mut pr) = (x[range.clone()].to_vec(), x[range.clone()].to_vec());
        let (mut fl, mut fr) = (pl.clone(), pr.clone());
        partial.process_stereo(&mut pl, &mut pr);
        full.process_stereo(&mut fl, &mut fr);
        assert_eq!((pl, pr), (fl, fr), "step {i}");
    }
}

#[test]
fn the_plugins_defaults_are_the_drum_punch_base() {
    // Bram, 2026-10-11: a fresh Transient Shaper is drum-ready, so its defaults are the
    // one-knob base with every stage at zero; the two must never drift apart.
    assert_eq!(drum_punch_params(0.5), ShaperParams::default());
}

#[test]
fn the_meter_reports_shaping_gain_without_link() {
    let input = scene(2.5, 0.0316, &[(12_000, 1.0), (24_000, 1.0), (36_000, 1.0)]);
    let mut s = TransientShaper::new(SR);
    s.set_params(&p(|q| {
        q.attack_pct = 100.0;
        q.link = true;
    }));
    let (mut l, mut r) = (input.clone(), input);
    let (mut shaping, mut linked) = (Vec::new(), Vec::new());
    for (cl, cr) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
        s.process_stereo(cl, cr);
        shaping.push(s.take_shaping_peak_db());
        linked.push(s.last_gain_db());
    }
    let bump = shaping.iter().copied().fold(0.0f32, f32::max);
    assert!(bump > 3.0, "the hits are shaped: {bump}");
    // 0.5 s to 1.0 s after the last hit: nothing is being shaped, yet Link's slow term
    // still pulls the applied gain away from 0.
    let (from, to) = ((36_000 + 24_000) / 512, (36_000 + 48_000) / 512);
    let quiet_shaping = shaping[from..to].iter().fold(0.0f32, |m, g| m.max(g.abs()));
    let quiet_linked = linked[from..to].iter().fold(0.0f32, |m, g| m.max(g.abs()));
    assert!(quiet_shaping < 0.1, "shaping {quiet_shaping}");
    assert!(quiet_linked > quiet_shaping, "linked {quiet_linked}");
}

/// Energy, in dB, of the harmonics (of a sine on DFT bin `k0` of `n`) that sit above Nyquist
/// and fold back into the band: pure aliasing. Coherent sampling, so no window is needed.
fn alias_energy_db(signal: &[f32], k0: usize) -> f64 {
    let n = signal.len();
    let mut total = 0.0;
    for h in 1..=60usize {
        if h * k0 <= n / 2 {
            continue;
        }
        let m = (h * k0) % n;
        let k = if m > n / 2 { n - m } else { m };
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, &v) in signal.iter().enumerate() {
            let a = -TAU as f64 * ((k * i) % n) as f64 / n as f64;
            re += v as f64 * a.cos();
            im += v as f64 * a.sin();
        }
        total += re * re + im * im;
    }
    10.0 * (total + 1e-30).log10()
}

#[test]
fn clip_aliases_less_than_the_raw_cubic_and_off_is_untouched() {
    const N: usize = 2048;
    // Bins 227, 331, 479 and 613 of 2048 at 48 kHz: 5.3, 7.7, 11.2 and 14.4 kHz.
    for k0 in [227usize, 331, 479, 613] {
        // Two blocks of N samples; the second, past the filters' settling, is measured.
        let x: Vec<f32> = (0..2 * N)
            .map(|i| (TAU as f64 * ((k0 * i) % N) as f64 / N as f64).sin() as f32)
            .collect();
        let loud = |clip| {
            p(|q| {
                q.attack_pct = 0.0;
                q.output_db = 12.0;
                q.clip = clip;
            })
        };
        let pre = run_with(loud(false), &x).out;
        let adaa = run_with(loud(true), &x).out;
        let raw: Vec<f32> = pre[N..]
            .iter()
            .map(|&v| 1.5 * waveshaping::Waveshaper::eval(&waveshaping::SoftClipCubic, v / 1.5))
            .collect();
        let (r, a) = (alias_energy_db(&raw, k0), alias_energy_db(&adaa[N..], k0));
        println!(
            "shaper clip alias bin {k0}: raw {r:.1} dB, adaa {a:.1} dB, gain {:.1} dB",
            r - a
        );
        assert!(r - a >= 6.0, "bin {k0}: raw {r} dB vs adaa {a} dB");
        // Clip off is the same chain without the stage: nothing but the gains touches it.
        assert!(pre.iter().all(|v| v.is_finite()));
    }
}

#[test]
fn clip_adaa_stays_finite_for_huge_input() {
    let x: Vec<f32> = (0..4096)
        .map(|i| if i % 7 < 3 { 100.0 } else { -100.0 })
        .collect();
    let run = run_with(p(|q| q.clip = true), &x);
    assert!(run.out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
}

#[test]
fn the_playback_chain_is_bit_identical_to_the_one_before_oversampling_existed() {
    let run = run_with(
        p(|q| {
            q.attack_pct = 60.0;
            q.drive_pct = 70.0;
            q.output_db = 9.0;
            q.clip = true;
        }),
        &standard_scene(0.0),
    );
    let hash = run.out.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
        (h ^ v.to_bits() as u64).wrapping_mul(0x100_0000_01b3)
    });
    // Re-pinned twice: when the followers began to hold under the floor (the scene starts from
    // digital silence, and the low band's start-up ramp read a small attack), and when the
    // low band began to take Low band share of the high band's attack (Low 50 %); and a third
    // time: warmth's make-up moved to a 32-frame grid (Bram, 2026-11-22), which moved this
    // scene's output by at most 9e-4 (-61 dB re peak) and its level by -0.003 dB;
    // and a fourth time: the crossover's sections went to f64 state and coefficients, which
    // moved it by at most -83 dB re peak (-90 dB rms).
    assert_eq!(hash, 0x506a79acd71c4880);
}

fn run_oversampled(params: ShaperParams, input: &[f32]) -> Vec<f32> {
    let mut s = TransientShaper::new(SR);
    s.set_oversampled(true);
    s.set_params(&params);
    let mut l = input.to_vec();
    let mut r = input.to_vec();
    for (cl, cr) in l.chunks_mut(HOP).zip(r.chunks_mut(HOP)) {
        s.process_stereo(cl, cr);
    }
    l
}

#[test]
fn oversampled_latency_adds_one_oversampler_each_for_the_drive_and_the_clip() {
    let mut s = TransientShaper::new(SR);
    let plain = s.latency_samples();
    s.set_oversampled(true);
    assert_eq!(
        s.latency_samples(),
        plain + 2 * waveshaping::OfflineAdaaOversampler2x::latency_samples()
    );
    s.set_sample_rate(96_000.0);
    assert_eq!(
        s.latency_samples(),
        144 + 2 * waveshaping::OfflineAdaaOversampler2x::latency_samples(),
        "the option survives a new rate"
    );
    s.set_oversampled(false);
    assert_eq!(s.latency_samples(), 144);
}

#[test]
fn oversampled_mix_0_with_clip_off_is_the_all_passed_input_at_the_reported_latency() {
    let x = standard_scene(0.0);
    for drive in [0.0, 60.0] {
        let out = run_oversampled(
            p(|q| {
                q.mix_pct = 0.0;
                q.drive_pct = drive;
            }),
            &x,
        );
        let mut s = TransientShaper::new(SR);
        s.set_oversampled(true);
        let d = s.latency_samples() as usize;
        assert_eq!(
            &out[d..],
            &dry_through_the_crossover(&x)[..x.len() - d],
            "drive {drive}"
        );
    }
}

/// Every shaping control at zero: the wet path is the all-passed, delayed input.
fn all_neutral(mix_pct: f32) -> ShaperParams {
    p(|q| {
        q.attack_pct = 0.0;
        q.sustain_pct = 0.0;
        q.detail_pct = 0.0;
        q.attack_curve = 0.0;
        q.release_curve = 0.0;
        q.drive_pct = 0.0;
        q.clip = false;
        q.mix_pct = mix_pct;
    })
}

#[test]
fn with_every_control_neutral_mix_0_and_100_match_and_50_is_exactly_their_sum() {
    let x = standard_scene(-12.0);
    let reference = run_with(all_neutral(100.0), &x).out;
    // The spillover law runs both paths at full gain at 50 %, so that output is twice the other two.
    for (mix, gain) in [(0.0, 1.0), (50.0, 2.0)] {
        let out = run_with(all_neutral(mix), &x).out;
        let worst = out
            .iter()
            .zip(&reference)
            .fold(0.0f32, |m, (a, b)| m.max((a * (1.0 / gain) - b).abs()));
        assert!(worst < 1e-5, "mix {mix}: differs by {worst}");
    }
}

#[test]
fn a_sine_at_the_split_keeps_its_level_at_a_half_mix() {
    let f = reference_params().split_hz;
    let x: Vec<f32> = (0..16_384)
        .map(|i| 0.25 * (TAU * f * i as f32 / SR).sin())
        .collect();
    let rms = |v: &[f32]| (v[8192..].iter().map(|a| a * a).sum::<f32>() / 8192.0).sqrt();
    let full = rms(&run_with(all_neutral(100.0), &x).out);
    let half = rms(&run_with(all_neutral(50.0), &x).out);
    // The spillover law adds the two equal paths (+6.02 dB); a dry out of phase with the
    // wet at the split would cancel instead.
    let db = 20.0 * (half / full).log10();
    assert!((db - 6.02).abs() < 0.1, "{db}");
}

#[test]
fn an_impulse_through_the_oversampled_clip_comes_out_at_the_reported_latency() {
    let mut x = vec![0.0f32; 2048];
    x[100] = 0.2;
    let mut s = TransientShaper::new(SR);
    s.set_oversampled(true);
    let d = s.latency_samples() as usize;
    for drive in [0.0, 60.0] {
        let out = run_oversampled(
            p(|q| {
                q.mix_pct = 0.0;
                q.drive_pct = drive;
                q.clip = true;
            }),
            &x,
        );
        let peak = (0..out.len())
            .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
            .unwrap();
        assert_eq!(peak, 100 + d, "drive {drive}");
    }
}

#[test]
fn oversampling_cuts_the_clip_s_aliasing_by_at_least_10_db() {
    const N: usize = 2048;
    for k0 in [227usize, 331, 479, 613] {
        let x: Vec<f32> = (0..2 * N)
            .map(|i| (TAU as f64 * ((k0 * i) % N) as f64 / N as f64).sin() as f32)
            .collect();
        let loud = p(|q| {
            q.attack_pct = 0.0;
            q.output_db = 12.0;
            q.clip = true;
        });
        let plain = run_with(loud, &x).out;
        let over = run_oversampled(loud, &x);
        let (a, b) = (
            alias_energy_db(&plain[N..], k0),
            alias_energy_db(&over[N..], k0),
        );
        println!(
            "shaper alias bin {k0}: playback {a:.1} dB, 2x {b:.1} dB, gain {:.1} dB",
            a - b
        );
        assert!(a - b >= 10.0, "bin {k0}: playback {a} dB vs 2x {b} dB");
    }
}

#[test]
fn the_oversampled_chain_never_allocates_and_stays_finite() {
    let x = standard_scene(0.0);
    let mut s = TransientShaper::new(SR);
    s.set_oversampled(true);
    let mut l = x.clone();
    let mut r = x.clone();
    s.process_stereo(&mut l[..1000], &mut r[..1000]);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for i in 0..20 {
        s.set_params(&p(|q| {
            q.drive_pct = 40.0;
            q.clip = i % 2 == 0;
        }));
        s.process_stereo(&mut l[1000..5000], &mut r[1000..5000]);
    }
    s.reset();
    assert_eq!(
        before,
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count()
        )
    );
    assert!(l.iter().all(|v| v.is_finite()));
}

/// `cargo test --release bench_ -- --ignored --nocapture`: plain against oversampled, interleaved
/// in one process, ns per stereo frame, Drive and Clip on.
#[test]
#[ignore]
fn bench_the_oversampled_shaper_against_the_plain_one() {
    let x = standard_scene(0.0);
    let params = p(|q| {
        q.drive_pct = 60.0;
        q.clip = true;
    });
    let time = |oversampled: bool| {
        let mut s = TransientShaper::new(SR);
        s.set_oversampled(oversampled);
        s.set_params(&params);
        let (mut l, mut r) = (x.clone(), x.clone());
        let t = std::time::Instant::now();
        for (cl, cr) in l.chunks_mut(HOP * 32).zip(r.chunks_mut(HOP * 32)) {
            s.process_stereo(cl, cr);
        }
        std::hint::black_box(&l);
        t.elapsed().as_nanos() as f64 / l.len() as f64
    };
    let (mut plain, mut over) = (f64::MAX, f64::MAX);
    for _ in 0..7 {
        plain = plain.min(time(false));
        over = over.min(time(true));
    }
    println!(
        "shaper: plain {plain:.1} ns/frame, 2x {over:.1} ns/frame ({:.1}x)",
        over / plain
    );
}

/// A high-band boost at the crossover frequency itself must raise the level: the bands
/// carry the crossover's phase, but the classic split sums them back in phase there.
#[test]
fn a_high_band_boost_raises_the_crossover_frequency() {
    let fc = reference_params().split_hz;
    let n = 24_000;
    let x: Vec<f32> = (0..n)
        .map(|i| 0.25 * (TAU * fc * i as f32 / SR).sin())
        .collect();
    let mut xo = crossover::Lr4Crossover::new(fc, SR);
    let (gl, gh) = (1.0f32, decibel::db_to_gain(6.0));
    let out: Vec<f32> = x
        .iter()
        .map(|&v| {
            let (lo, hi) = xo.split(v);
            lo * gl + hi * gh
        })
        .collect();
    assert!(rms_db(&out[n / 2..]) > rms_db(&x[n / 2..]) + 1.0);
}
