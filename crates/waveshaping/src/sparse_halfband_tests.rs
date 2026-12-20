use super::*;

/// Where an impulse at frame `at` comes out of one up and down pass, past `at`.
fn impulse_peak<const N: usize>(at: usize) -> usize {
    let mut stage = HalfbandStage::<N>::new();
    let (mut input, mut doubled, mut out) = (vec![0.0; 512], vec![0.0; 1024], vec![0.0; 512]);
    input[at] = 1.0;
    stage.upsample(&input, &mut doubled);
    stage.downsample(&doubled, &mut out);
    (0..out.len())
        .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
        .unwrap()
}

#[test]
fn a_stage_delays_an_impulse_by_its_latency_frames() {
    assert_eq!(
        impulse_peak::<15>(100),
        100 + HalfbandStage::<15>::LATENCY_FRAMES as usize
    );
    assert_eq!(
        impulse_peak::<63>(100),
        100 + HalfbandStage::<63>::LATENCY_FRAMES as usize
    );
    assert_eq!(HalfbandStage::<15>::LATENCY_FRAMES, 7);
    assert_eq!(HalfbandStage::<63>::LATENCY_FRAMES, 31);
}
