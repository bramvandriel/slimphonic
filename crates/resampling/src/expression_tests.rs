//! A voice's note expressions: neutral costs nothing and changes nothing, each kind lands on
//! its own frame, a pan step ramps, and block cuts do not matter.

use super::*;

const RATE: f32 = 48_000.0;
/// Long enough for a keep-tempo voice's lead to be over.
const FRAMES: usize = 16_000;
const AT: usize = 9_000;

fn held() -> AdsrParams {
    AdsrParams {
        delay_secs: 0.0,
        fall: Fall::Linear,
        attack_secs: 0.0,
        decay_secs: 0.0,
        sustain_level: 1.0,
        release_secs: 0.0,
        ..Default::default()
    }
}

fn noise(seed: u32, len: usize) -> Vec<f32> {
    let mut seed = seed;
    (0..len)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

/// One note over `source` for [`FRAMES`] frames, the host's block cut at each of `cuts` (and
/// at every expression frame, as the plugins do); `events` are `(frame, kind, value)`.
/// Left and right.
fn render(
    source: &[f32],
    keep_tempo: bool,
    events: &[(usize, ExpressionKind, f64)],
    cuts: &[usize],
) -> (Vec<f32>, Vec<f32>) {
    let mut pool = VoicePool::new(4, RATE);
    if keep_tempo {
        pool.enable_keep_tempo(RATE as u32, 4);
        pool.note_on_keep_tempo(60, 0, 1.0, held(), 0.0, 0.8, 1.0);
    } else {
        pool.note_on_at(60, 0, 1.0, held(), 0.0, 0.8);
    }
    let mut points: Vec<usize> = cuts
        .iter()
        .copied()
        .chain(events.iter().map(|e| e.0))
        .collect();
    points.push(0);
    points.push(FRAMES);
    points.sort_unstable();
    points.dedup();
    let (mut l, mut r) = (vec![0.0; FRAMES], vec![0.0; FRAMES]);
    for w in points.windows(2) {
        for &(at, kind, value) in events {
            if at == w[0] {
                pool.express_newest(60, kind, value);
            }
        }
        pool.render_voices_stereo(
            source,
            source,
            InterpolationQuality::Cubic,
            &mut l[w[0]..w[1]],
            &mut r[w[0]..w[1]],
        );
    }
    (l, r)
}

const NEUTRAL: [(ExpressionKind, f64); 4] = [
    (ExpressionKind::Pan, 0.5),
    (ExpressionKind::Tuning, 0.0),
    (ExpressionKind::Pressure, 0.0),
    (ExpressionKind::Brightness, 0.5),
];

#[test]
fn neutral_values_sent_explicitly_render_bit_for_bit_as_none() {
    let source = noise(3, 20_000);
    for keep_tempo in [false, true] {
        let plain = render(&source, keep_tempo, &[], &[]);
        for at in [0, 700] {
            let events: Vec<_> = NEUTRAL.iter().map(|&(k, v)| (at, k, v)).collect();
            assert_eq!(render(&source, keep_tempo, &events, &[]), plain);
        }
    }
}

#[test]
fn each_expression_changes_the_output_from_its_frame_and_not_before() {
    let source = noise(5, 20_000);
    let kinds = [
        (ExpressionKind::Pan, 0.0),
        (ExpressionKind::Tuning, 5.0),
        (ExpressionKind::Pressure, 1.0),
        (ExpressionKind::Brightness, 1.0),
    ];
    for keep_tempo in [false, true] {
        let plain = render(&source, keep_tempo, &[], &[]);
        for (kind, value) in kinds {
            let got = render(&source, keep_tempo, &[(AT, kind, value)], &[]);
            assert_eq!(got.0[..AT], plain.0[..AT], "{kind:?} before");
            assert_eq!(got.1[..AT], plain.1[..AT], "{kind:?} before");
            let differs = |a: &[f32], b: &[f32]| a.iter().zip(b).any(|(x, y)| x != y);
            // Pan 0 silences only the right channel; the left stays as it was.
            let moved =
                differs(&got.0[AT..], &plain.0[AT..]) || differs(&got.1[AT..], &plain.1[AT..]);
            assert!(moved, "{kind:?} after, keep tempo {keep_tempo}");
        }
        let hard_left = render(&source, keep_tempo, &[(AT, ExpressionKind::Pan, 0.0)], &[]);
        assert!(
            hard_left.1[AT + 400..].iter().all(|&x| x == 0.0),
            "right silent after the ramp"
        );
        assert_eq!(hard_left.0[AT..], plain.0[AT..], "left untouched");
    }
}

#[test]
fn a_pan_set_with_the_note_is_its_starting_value_and_a_later_one_ramps() {
    let ones = vec![1.0f32; 40_000];
    let plain = render(&ones, false, &[], &[]);
    let start = render(&ones, false, &[(0, ExpressionKind::Pan, 0.0)], &[]);
    assert_eq!(
        (start.0[0], start.1[0]),
        (plain.0[0], 0.0),
        "no ramp from the note-on"
    );
    let (_, right) = render(&ones, false, &[(AT, ExpressionKind::Pan, 0.0)], &[]);
    // From 1000 on: the envelope's own attack is over.
    let jump = right[1000..]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        jump < 1.5 * 0.8 / 240.0,
        "a step would jump 0.8; the ramp's is {jump}"
    );
    assert_eq!(right[AT - 1], plain.1[AT - 1]);
    assert_eq!(right[AT + 240], 0.0);
}

#[test]
fn block_cuts_do_not_change_the_render() {
    let source = noise(9, 20_000);
    let events = [
        (AT - 600, ExpressionKind::Pan, 0.1),
        (AT - 100, ExpressionKind::Brightness, 0.9),
        (AT - 95, ExpressionKind::Pressure, 0.6),
    ];
    for keep_tempo in [false, true] {
        let whole = render(&source, keep_tempo, &events, &[]);
        let cuts: Vec<usize> = (1..FRAMES).step_by(37).collect();
        assert_eq!(render(&source, keep_tempo, &events, &cuts), whole);
    }
}

#[test]
fn tuning_goes_into_the_ratio_the_anti_aliasing_cutoff_reads() {
    let mut pool = VoicePool::new(2, RATE);
    pool.note_on(60, 0, 1.5, AdsrParams::default(), 1.0);
    pool.express_newest(60, ExpressionKind::Tuning, 12.0);
    assert_eq!(pool.max_active_playback_ratio(), Some(3.0));
}
