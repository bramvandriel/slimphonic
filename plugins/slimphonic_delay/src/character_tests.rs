//! The Character section's ranges (Mod Depth, Drive), Diffusion's timing
//! and the wet-only ducking, through the whole plugin.

use super::*;

const SR: f64 = 48_000.0;

fn ms(ms: f64) -> usize {
    (ms * 0.001 * SR) as usize
}

fn noise(len: usize, amp: f32, seed: u32) -> Vec<f32> {
    let mut x = seed;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((x >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * amp
        })
        .collect()
}

/// `input` on both channels through a fresh instance with `params`, in
/// 256-frame blocks; the left output.
fn render(params: &[(u32, f64)], input: &[f32]) -> Vec<f32> {
    let mut inst = PluginInstance::new();
    inst.set_value(PARAM_SYNC, 0.0);
    inst.set_value(PARAM_MIX, 100.0);
    for &(id, value) in params {
        inst.set_value(id, value);
    }
    inst.activate(SR);
    let (mut l, mut r) = (vec![0.0f32; input.len()], vec![0.0f32; input.len()]);
    for ((x, l), r) in input
        .chunks(256)
        .zip(l.chunks_mut(256))
        .zip(r.chunks_mut(256))
    {
        inst.process_block(x, x, l, r);
    }
    l
}

fn rms_db(x: &[f32]) -> f32 {
    let mean = x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32;
    10.0 * mean.max(1e-30).log10()
}

/// At Mod Depth 100 % every repeat of a train of impulses lands within
/// +-3 ms of the Time, and the spread uses most of that.
#[test]
fn mod_depth_tops_out_at_three_ms() {
    assert_eq!(MAX_MOD_DEPTH_MS, 3.0);
    let (time, gap, count) = (ms(20.0), 4801, 40);
    let mut input = vec![0.0f32; gap * count + 4000];
    for k in 0..count {
        input[k * gap] = 1.0;
    }
    let out = render(
        &[
            (PARAM_TIME_L_MS, 20.0),
            (PARAM_TIME_R_MS, 20.0),
            (PARAM_FEEDBACK_L, 0.0),
            (PARAM_FEEDBACK_R, 0.0),
            (PARAM_MOD_RATE_HZ, 8.0),
            (PARAM_MOD_DEPTH, 100.0),
        ],
        &input,
    );
    let offsets: Vec<f64> = (0..count - 1)
        .map(|k| {
            let at = k * gap;
            let window = &out[at + time - ms(5.0)..at + time + ms(5.0)];
            let peak = window
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .unwrap()
                .0;
            (peak as f64 - ms(5.0) as f64) * 1000.0 / SR
        })
        .collect();
    let (lo, hi) = offsets
        .iter()
        .fold((f64::MAX, f64::MIN), |(lo, hi), &o| (lo.min(o), hi.max(o)));
    assert!(lo > -3.2 && hi < 3.2, "offsets {lo}..{hi} ms");
    assert!(hi - lo > 4.0, "offsets {lo}..{hi} ms use the range");
}

/// The first two repeats of an impulse at full Diffusion are centred where
/// the undiffused ones are: the smear is read-ahead compensated.
#[test]
fn diffused_repeats_still_land_on_their_time() {
    let mut input = vec![0.0f32; ms(400.0)];
    input[0] = 1.0;
    let params = |diffusion: f64| {
        render(
            &[
                (PARAM_TIME_L_MS, 100.0),
                (PARAM_TIME_R_MS, 100.0),
                (PARAM_FEEDBACK_L, 50.0),
                (PARAM_FEEDBACK_R, 50.0),
                (PARAM_DIFFUSION, diffusion),
            ],
            &input,
        )
    };
    let centre = |out: &[f32], repeat: usize| {
        let from = ms(100.0) * repeat - 300;
        let window = &out[from..from + 1800];
        let energy: f64 = window.iter().map(|&v| (v as f64).powi(2)).sum();
        let first: f64 = window
            .iter()
            .enumerate()
            .map(|(n, &v)| (from + n) as f64 * (v as f64).powi(2))
            .sum();
        first / energy
    };
    let (plain, diffused) = (params(0.0), params(100.0));
    for repeat in [1, 2] {
        let (a, b) = (centre(&plain, repeat), centre(&diffused, repeat));
        assert!(
            (a - ms(100.0) as f64 * repeat as f64).abs() < 20.0,
            "undiffused repeat {repeat} centred at {a}"
        );
        assert!(
            (a - b).abs() < 25.0,
            "repeat {repeat}: diffused centre {b} vs {a}"
        );
    }
    // And it did smear: the diffused first repeat's peak is lower.
    let peak = |o: &[f32]| {
        o[ms(100.0) - 300..ms(100.0) + 1500]
            .iter()
            .fold(0.0f32, |m, v| m.max(v.abs()))
    };
    assert!(peak(&diffused) < 0.8 * peak(&plain));
}

const DUCK_BURST: [(u32, f64); 6] = [
    (PARAM_TIME_L_MS, 100.0),
    (PARAM_TIME_R_MS, 100.0),
    (PARAM_FEEDBACK_L, 70.0),
    (PARAM_FEEDBACK_R, 70.0),
    (PARAM_DUCK_ATTACK_MS, 5.0),
    (PARAM_DUCK_RELEASE_MS, 100.0),
];

fn burst_input() -> Vec<f32> {
    let mut input = noise(ms(300.0), 0.5, 5);
    input.resize(ms(2500.0), 0.0);
    input
}

/// While the input plays the wet sits Amount under the unducked wet;
/// once it has stopped for Release plus the detector's fall, the output is
/// exactly the unducked output again.
#[test]
fn a_loud_input_ducks_the_wet_and_release_brings_it_back() {
    let input = burst_input();
    let off = render(&DUCK_BURST, &input);
    let mut on = DUCK_BURST.to_vec();
    on.push((PARAM_DUCK_AMOUNT_DB, 24.0));
    let ducked = render(&on, &input);

    // The first repeat arrives at 100 ms; from 150 ms the duck is fully down.
    let during = ms(150.0)..ms(300.0);
    let drop = rms_db(&off[during.clone()]) - rms_db(&ducked[during]);
    assert!((drop - 24.0).abs() < 1.5, "ducked by {drop} dB");
    let back = ms(300.0 + 100.0 + 100.0);
    assert_eq!(off[back..], ducked[back..], "back at exactly 100 %");
}

/// The line and the feedback are never ducked: repeats of a ducked burst,
/// still ringing long after the release, are bit-identical to the
/// unducked ones, and they are not silent.
#[test]
fn ducking_never_touches_the_feedback_line() {
    let input = burst_input();
    let off = render(&DUCK_BURST, &input);
    let mut on = DUCK_BURST.to_vec();
    on.extend([(PARAM_DUCK_AMOUNT_DB, 40.0)]);
    let ducked = render(&on, &input);
    let later = ms(700.0)..ms(1500.0);
    assert!(rms_db(&off[later.clone()]) > -40.0, "repeats still ring");
    assert_eq!(off[later.clone()], ducked[later]);
}

/// Duck Amount 0 is off: Attack and Release change no sample.
#[test]
fn duck_amount_zero_leaves_the_output_bit_identical() {
    let input = burst_input();
    let plain = render(&DUCK_BURST, &input);
    let tweaked = render(
        &[
            (PARAM_TIME_L_MS, 100.0),
            (PARAM_TIME_R_MS, 100.0),
            (PARAM_FEEDBACK_L, 70.0),
            (PARAM_FEEDBACK_R, 70.0),
            (PARAM_DUCK_ATTACK_MS, 200.0),
            (PARAM_DUCK_RELEASE_MS, 3000.0),
        ],
        &input,
    );
    assert_eq!(plain, tweaked);
}
