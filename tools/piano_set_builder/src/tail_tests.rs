use crate::tail::*;

const RATE: u32 = 16_000;

/// A mono note: a 200 Hz tone decaying at `tone_rate` per second from frame 800, plus a steady
/// triangle-ish rumble of amplitude `floor`.
fn note(tone_rate: f32, floor: f32, seconds: f32) -> Vec<f32> {
    (0..(seconds * RATE as f32) as usize)
        .map(|i| {
            if i < 800 {
                return 0.0;
            }
            let t = (i - 800) as f32 / RATE as f32;
            let tone = 0.5 * (-tone_rate * t).exp() * (std::f32::consts::TAU * 200.0 * t).sin();
            let rumble = floor * (std::f32::consts::TAU * 9.0 * t).sin();
            tone + rumble
        })
        .collect()
}

fn rms(x: &[f32], from_secs: f32, to_secs: f32) -> f32 {
    let w = &x[(from_secs * RATE as f32) as usize..(to_secs * RATE as f32) as usize];
    (w.iter().map(|v| v * v).sum::<f32>() / w.len() as f32).sqrt()
}

#[test]
fn the_tail_level_is_read_one_to_one_and_a_half_seconds_after_the_onset_against_the_strike() {
    // Amplitude falls e^-3 per second: the power 1.0-1.5 s is about 29 dB under the first 200 ms.
    let tail = tail_db(&note(3.0, 0.0, 3.0), 1, RATE).unwrap();
    assert!((-30.0..-27.0).contains(&tail), "{tail}");
}

#[test]
fn a_file_that_ends_before_the_tail_window_has_no_tail_level() {
    assert_eq!(tail_db(&note(3.0, 0.0, 1.2), 1, RATE), None);
}

#[test]
fn a_noisy_tail_is_replaced_by_the_next_recordings_from_the_fade_on_and_the_strike_is_kept() {
    let (soft_original, next) = (note(3.0, 0.05, 3.0), note(3.0, 0.0, 3.5));
    let mut soft = soft_original.clone();
    assert!(splice_tail(&mut soft, 800, &next, 800, 1, RATE));
    // The strike and the first decay are untouched.
    assert!(soft[..7200] == soft_original[..7200]);
    // The tail is the clean one, as loud as the clean one is, which the rumble no longer holds.
    let tail_before = rms(&soft_original, 1.0, 1.5);
    let tail_after = rms(&soft, 1.0, 1.5);
    assert!(tail_after < 0.5 * tail_before, "{tail_before} {tail_after}");
    assert!(
        (tail_after / rms(&next, 1.0, 1.5) - 1.0).abs() < 0.25,
        "{tail_after} {}",
        rms(&next, 1.0, 1.5)
    );
    assert_eq!(soft.len(), soft_original.len());
}

#[test]
fn the_next_recording_is_aligned_on_its_onset_and_scaled_to_the_softest_ones_level() {
    // The same tone, the next layer's strike one 20 ms later in its file and twice as loud.
    let soft_original = note(3.0, 0.0, 3.0);
    let mut next = vec![0.0; 320];
    next.extend(note(3.0, 0.0, 3.5).iter().map(|v| 2.0 * v));
    let mut soft = soft_original.clone();
    assert!(splice_tail(&mut soft, 800, &next, 1120, 1, RATE));
    let ratio = rms(&soft, 1.0, 1.5) / rms(&soft_original, 1.0, 1.5);
    assert!((ratio - 1.0).abs() < 0.05, "{ratio}");
}

#[test]
fn a_next_recording_too_short_for_the_fade_leaves_the_note_untouched() {
    let original = note(3.0, 0.2, 3.0);
    let mut soft = original.clone();
    assert!(!splice_tail(
        &mut soft,
        800,
        &note(3.0, 0.0, 0.6),
        800,
        1,
        RATE
    ));
    assert_eq!(soft, original);
}
