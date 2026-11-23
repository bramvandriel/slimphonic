use crate::SubBlocks;

/// The frames at which each of `count` sub-blocks closed.
fn closing_frames(rate: u32, count: usize) -> Vec<u64> {
    let mut sub = SubBlocks::new(2, rate);
    let mut ends = Vec::new();
    let mut frame = 0u64;
    while ends.len() < count {
        frame += 1;
        if sub.push_frame(&[0.1, -0.1]).is_some() {
            ends.push(frame);
        }
    }
    ends
}

#[test]
fn sub_blocks_close_at_the_rounded_tenths_of_a_second_without_drifting() {
    // 44100 / 10 = 4410 exactly; 22050 gives 2205 and 11025 gives 1102.5,
    // which rounds at each boundary instead of accumulating.
    assert_eq!(closing_frames(44_100, 3), [4410, 8820, 13_230]);
    let ends = closing_frames(11_025, 20);
    for (j, &end) in ends.iter().enumerate() {
        assert_eq!(end, ((j as u64 + 1) * 11_025 + 5) / 10);
    }
    assert_eq!(ends[19], 22_050);
}

#[test]
fn a_sub_block_is_the_channels_mean_squares_summed() {
    // A constant 1.0 on two channels settles to the K filter's DC gain
    // squared on each; the sum is twice one channel's.
    let mut stereo = SubBlocks::new(2, 48_000);
    let mut mono = SubBlocks::new(1, 48_000);
    let (mut s, mut m) = (0.0, 0.0);
    for _ in 0..48_000 {
        s = stereo.push_frame(&[0.5, 0.5]).unwrap_or(s);
        m = mono.push_frame(&[0.5]).unwrap_or(m);
    }
    assert!(m > 0.0 && (s - 2.0 * m).abs() < 1e-12);
}

#[test]
fn reset_starts_the_boundaries_and_filters_afresh() {
    let mut sub = SubBlocks::new(1, 48_000);
    let first: Vec<_> = (0..9600).filter_map(|_| sub.push_frame(&[0.3])).collect();
    sub.reset();
    let again: Vec<_> = (0..9600).filter_map(|_| sub.push_frame(&[0.3])).collect();
    assert_eq!(first.len(), 2);
    assert_eq!(first, again);
}
