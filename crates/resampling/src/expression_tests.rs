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
    render_at_pitch(source, keep_tempo, 1.0, events, cuts)
}

/// [`render`] for a key at `pitch` times the root's (a keep-tempo voice stretches unless it is 1).
fn render_at_pitch(
    source: &[f32],
    keep_tempo: bool,
    pitch: f32,
    events: &[(usize, ExpressionKind, f64)],
    cuts: &[usize],
) -> (Vec<f32>, Vec<f32>) {
    let mut pool = VoicePool::new(4, RATE);
    if keep_tempo {
        pool.enable_keep_tempo(RATE as u32, 4);
        pool.note_on_keep_tempo(60, 0, pitch, held(), 0.0, 0.8, 1.0);
    } else {
        pool.note_on_at(60, 0, pitch, held(), 0.0, 0.8);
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
        // A keep-tempo voice's pan lands when the audio it acts on sounds.
        let lands = AT
            + if keep_tempo {
                keep_tempo_latency(RATE as u32)
            } else {
                0
            };
        assert!(
            hard_left.1[lands + 400..].iter().all(|&x| x == 0.0),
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

/// Source frames in which `sine` repeats, so a render is the same one period later.
const PERIOD: usize = 64;

fn sine(len: usize) -> Vec<f32> {
    (0..len)
        .map(|i| 0.5 * (std::f32::consts::TAU * (i % PERIOD) as f32 / PERIOD as f32).sin())
        .collect()
}

#[test]
fn a_keep_tempo_voice_lands_its_changes_a_lead_after_their_frame_in_order() {
    let lead = keep_tempo_latency(RATE as u32);
    let source = noise(11, 40_000);
    // Dense points (exact in f32) of every delayed kind, 93 in flight at once, the first with the note-on.
    let events: Vec<_> = (0..90)
        .flat_map(|k| {
            let at = k * 100;
            let t = (k % 9) as f64 / 8.0;
            [
                (at, ExpressionKind::Pan, t),
                (at + 3, ExpressionKind::Pressure, 1.0 - t),
                (at + 5, ExpressionKind::Brightness, t),
            ]
        })
        .collect();
    let plain = render(&source, false, &events, &[]);
    let kept = render(&source, true, &events, &[]);
    // At pitch 1 the voice is the plain one `lead` frames late, expressions included.
    assert!(kept.0[lead..] == plain.0[..FRAMES - lead], "left");
    assert!(kept.1[lead..] == plain.1[..FRAMES - lead], "right");
}

#[test]
fn a_keep_tempo_pan_step_changes_the_output_from_a_lead_after_its_frame() {
    let lead = keep_tempo_latency(RATE as u32);
    let ones = vec![1.0f32; 40_000];
    let plain = render(&ones, true, &[], &[]);
    let (_, right) = render(&ones, true, &[(AT, ExpressionKind::Pan, 0.0)], &[]);
    assert!(right[..AT + lead] == plain.1[..AT + lead], "not early");
    assert!(right[AT + lead] < plain.1[AT + lead], "starts at the lead");
    assert_eq!(right[AT + lead + 240], 0.0);
}

#[test]
fn more_changes_in_flight_than_the_ring_holds_still_land_the_last_value() {
    let ones = vec![1.0f32; 40_000];
    let events: Vec<_> = (0..300)
        .map(|k| (AT + k * 10, ExpressionKind::Pan, (k % 2) as f64))
        .chain([(AT + 3000, ExpressionKind::Pan, 0.0)])
        .collect();
    let (_, right) = render(&ones, true, &events, &[]);
    assert_eq!(right[FRAMES - 1], 0.0);
}

#[test]
fn a_tilt_that_starts_again_after_neutral_starts_from_a_clear_filter() {
    let source = sine(20_000);
    // Brightness up at 1024, back to neutral, up again a whole number of periods later.
    let (up, down, again) = (1024, 2048, 1024 + 64 * 40);
    let events = [
        (up, ExpressionKind::Brightness, 1.0),
        (down, ExpressionKind::Brightness, 0.5),
        (again, ExpressionKind::Brightness, 1.0),
    ];
    let (l, r) = render(&source, false, &events, &[]);
    let span = 0..400;
    assert!(l[up..][span.clone()] == l[again..][span.clone()], "left");
    assert!(r[up..][span.clone()] == r[again..][span], "right");
}

/// The first frame at which `a` departs from `b` by more than `bound`.
fn onset(a: &[f32], b: &[f32], bound: f32) -> Option<usize> {
    a.iter().zip(b).position(|(x, y)| (x - y).abs() > bound)
}

#[test]
fn a_keep_tempo_tuning_and_pan_sent_together_both_sound_a_lead_later() {
    let lead = keep_tempo_latency(RATE as u32);
    let source = sine(40_000);
    let plain = render(&source, true, &[], &[]);
    let tuned = render(&source, true, &[(AT, ExpressionKind::Tuning, 12.0)], &[]);
    let panned = render(&source, true, &[(AT, ExpressionKind::Pan, 0.0)], &[]);
    // Frames `AT + lead` and the next: the retuned read starts at the lead, its first
    // frame's own sample is still the old ratio's.
    let tune_at = onset(&tuned.0, &plain.0, 1e-6).unwrap();
    let pan_at = onset(&panned.1, &plain.1, 1e-6).unwrap();
    assert_eq!(pan_at, AT + lead, "pan");
    assert!(
        (AT + lead..=AT + lead + 1).contains(&tune_at),
        "tuning at {tune_at}"
    );
}

#[test]
fn a_keep_tempo_voice_with_tuning_and_pan_is_the_plain_voice_a_lead_late() {
    let lead = keep_tempo_latency(RATE as u32);
    let source = noise(13, 40_000);
    // Not at frame 0: a tuning with the note-on is its starting pitch, which picks the mode.
    let events: Vec<_> = (1..60)
        .flat_map(|k| {
            let at = k * 150;
            let t = (k % 9) as f64 / 8.0;
            [
                (at, ExpressionKind::Tuning, t * 3.0 - 1.0),
                (at + 7, ExpressionKind::Pan, t),
            ]
        })
        .collect();
    let plain = render(&source, false, &events, &[]);
    let kept = render(&source, true, &events, &[]);
    assert!(kept.0[lead..] == plain.0[..FRAMES - lead], "left");
    assert!(kept.1[lead..] == plain.1[..FRAMES - lead], "right");
    let cuts: Vec<usize> = (1..FRAMES).step_by(53).collect();
    assert_eq!(render(&source, true, &events, &cuts), kept, "block cuts");
}

/// The first frame at which the 256-frame RMS of `a - b` reaches half of what it settles at (its
/// RMS over the last 2000 frames): where a change is half arrived, which a stretcher's windows
/// smear far less than its first departure.
fn half_arrived(a: &[f32], b: &[f32]) -> usize {
    let rms = |r: std::ops::Range<usize>| {
        let sum: f32 = r.clone().map(|i| (a[i] - b[i]).powi(2)).sum();
        (sum / r.len() as f32).sqrt()
    };
    let settled = rms(a.len() - 2000..a.len());
    (0..a.len() - 256)
        .find(|&i| rms(i..i + 256) >= settled / 2.0)
        .unwrap()
}

#[test]
fn a_stretched_keep_tempo_tuning_is_half_arrived_near_when_a_pan_sent_with_it_is() {
    // Below the maximum pitch the read is ahead of the output by less than the lead, so a
    // tuning landing at once would be early by 1536 (pitch 0.5) or 1280 (0.75) frames. A
    // semitone keeps the stretcher's own latency (which follows the pitch) from moving much;
    // the rest of the gap is the stretcher's windows smearing the noise's decorrelation.
    const TOLERANCE: usize = 400;
    let source = noise(17, 40_000);
    for pitch in [0.5, 0.75] {
        let plain = render_at_pitch(&source, true, pitch, &[], &[]);
        let up = [(AT, ExpressionKind::Tuning, 1.0)];
        let tuned = render_at_pitch(&source, true, pitch, &up, &[]);
        let down = [(AT, ExpressionKind::Pan, 0.0)];
        let panned = render_at_pitch(&source, true, pitch, &down, &[]);
        let (tune_at, pan_at) = (
            half_arrived(&tuned.0, &plain.0),
            half_arrived(&panned.1, &plain.1),
        );
        assert!(
            tune_at.abs_diff(pan_at) <= TOLERANCE,
            "pitch {pitch}: tuning {tune_at}, pan {pan_at}"
        );
    }
}

#[test]
fn a_full_ring_of_one_kind_still_lands_the_last_value_of_every_other() {
    use crate::keep_tempo::DelayedExpressions;
    let kinds = [
        ExpressionKind::Pan,
        ExpressionKind::Tuning,
        ExpressionKind::Pressure,
        ExpressionKind::Brightness,
    ];
    for flooded in kinds {
        let mut ring = DelayedExpressions::new();
        for k in 0..500 {
            ring.push(100, flooded, f64::from(k % 7));
        }
        for (i, kind) in kinds.into_iter().enumerate() {
            ring.push(100, kind, 0.25 * (i + 1) as f64);
        }
        for _ in 0..100 {
            ring.next_frame();
        }
        for (i, kind) in kinds.into_iter().enumerate() {
            let mut last = None;
            while let Some(value) = ring.pop_due(kind) {
                last = Some(value);
            }
            assert_eq!(
                last,
                Some(0.25 * (i + 1) as f64),
                "{kind:?} after {flooded:?}"
            );
        }
    }
}
