use crate::cut::*;

const RATE: u32 = 48_000;

/// Stereo burst that starts at full amplitude on `onset` after silence, decaying.
fn note(onset: usize, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0; frames * 2];
    for i in onset..frames {
        let t = (i - onset) as f32 / RATE as f32;
        let v = 0.8 * (-t * 3.0).exp() * (2.0 * std::f32::consts::PI * 440.0 * t).cos();
        out[i * 2] = v;
        out[i * 2 + 1] = v;
    }
    out
}

fn first_loud_frame(stereo: &[f32]) -> usize {
    stereo.chunks(2).position(|f| f[0].abs() > 0.05).unwrap()
}

#[test]
fn a_note_with_a_known_onset_lands_on_the_two_millisecond_pre_roll() {
    let src = note(4_800, 48_000 * 2);
    let out = cut(&src, 2, RATE, Length::Long, 60, None).unwrap();
    let pre = pre_roll_frames(RATE);
    assert_eq!(pre, 96);
    let got = first_loud_frame(&out);
    assert!(got.abs_diff(pre) <= 1, "onset at {got}, pre-roll {pre}");
}

#[test]
fn a_note_that_starts_inside_the_pre_roll_is_padded_with_silence() {
    let src = note(10, 48_000);
    let out = cut(&src, 2, RATE, Length::Long, 60, None).unwrap();
    let got = first_loud_frame(&out);
    assert!(got.abs_diff(96) <= 1, "onset at {got}");
    assert!(out[..80].iter().all(|s| *s == 0.0));
}

#[test]
fn a_source_with_an_onset_share_starts_a_note_at_its_first_sample_over_that_share_of_the_peak() {
    // A soft swell rising to 0.15 over frames 2 000 to 20 000, the pluck's full 0.8 at 20 000.
    let mut src = note(20_000, 48_000);
    for i in 2_000..20_000 {
        let v = 0.15 * (i - 2_000) as f32 / 18_000.0;
        src[i * 2] = v;
        src[i * 2 + 1] = v;
    }
    // 10 % of 0.8 is reached on the swell at frame 11 600.
    let got = onset_frame(&src, 2, RATE, Some(0.1)).unwrap();
    assert!(got.abs_diff(11_600) <= 2, "{got}");
    assert!(
        onset_frame(&src, 2, RATE, None) >= Some(18_000),
        "the piano's rule waits for the pluck"
    );
}

#[test]
fn a_silent_file_has_no_onset_and_says_so() {
    let err = cut(&vec![0.0; 9_600], 2, RATE, Length::Long, 60, None).unwrap_err();
    assert!(err.contains("onset"), "{err}");
}

#[test]
fn the_kept_seconds_follow_the_register_table() {
    // (midi, short, medium, long): the first and last root of the table's columns.
    for (midi, short, medium, long) in [
        (21, 4.0, 8.0, 12.0),
        (30, 4.0, 8.0, 12.0),
        (33, 3.0, 6.0, 10.0),
        (45, 2.5, 5.0, 8.0),
        (57, 2.0, 4.0, 6.0),
        (69, 1.5, 3.0, 4.0),
        (81, 1.2, 2.0, 3.0),
        (93, 0.8, 1.2, 2.0),
        (108, 0.8, 1.2, 2.0),
    ] {
        assert_eq!(kept_seconds(Length::Short, midi), short, "short {midi}");
        assert_eq!(kept_seconds(Length::Medium, midi), medium, "medium {midi}");
        assert_eq!(kept_seconds(Length::Long, midi), long, "long {midi}");
    }
}

#[test]
fn a_cut_is_the_pre_roll_plus_the_kept_seconds_or_what_the_source_has() {
    let src = note(4_800, 48_000 * 6);
    let c4 = cut(&src, 2, RATE, Length::Short, 60, None).unwrap();
    assert_eq!(c4.len() / 2, 96 + 2 * 48_000);
    let short_source = note(4_800, 48_000);
    let all = cut(&short_source, 2, RATE, Length::Long, 60, None).unwrap();
    assert_eq!(all.len() / 2, 96 + (48_000 - 4_800));
}

#[test]
fn the_level_is_the_rms_of_the_first_200_ms_after_the_onset() {
    let mut src = vec![0.0f32; 48_000 * 2];
    for i in 4_800..48_000 {
        let v = 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / RATE as f32).cos();
        src[i * 2] = v;
        src[i * 2 + 1] = v;
    }
    let db = level_db(&src, 2, RATE, None).unwrap();
    assert!((db - (-9.03)).abs() < 0.1, "{db}");
}
