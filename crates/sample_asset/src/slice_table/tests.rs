use super::*;

/// Ten seconds at 120 BPM: a quarter is 0.05 of the sample, a sixteenth 0.0125.
const SECS: f32 = 10.0;
const BPM: f32 = 120.0;

fn table(method: SliceMethod) -> SliceTable {
    let mut t = SliceTable::default();
    t.set_method(method);
    // A table that is Manual from the start has no proposals to show.
    t.claim_shown(&[]);
    t
}

fn starts(r: &Resolved) -> Vec<f32> {
    r.slices.iter().map(|s| s.start).collect()
}

fn whole(t: &SliceTable, onsets: &[OnsetPoint]) -> Resolved {
    t.resolve(onsets, SECS, BPM, 0.0, 1.0)
}

fn onset(position: f32, strength: f32) -> OnsetPoint {
    OnsetPoint { position, strength }
}

fn close(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
}

fn with_knobs(t: &mut SliceTable, change: impl FnOnce(&mut SliceKnobs)) {
    let mut knobs = t.knobs();
    change(&mut knobs);
    t.set_knobs(knobs);
}

#[test]
fn divisions_cut_the_play_region_into_count_equal_slices_ending_at_the_next_start() {
    let mut t = table(SliceMethod::Divisions);
    with_knobs(&mut t, |k| k.count = 4);
    let r = whole(&t, &[]);
    assert!(close(&starts(&r), &[0.0, 0.25, 0.5, 0.75]), "{r:?}");
    let ends: Vec<f32> = r.slices.iter().map(|s| s.end).collect();
    assert!(close(&ends, &[0.25, 0.5, 0.75, 1.0]));
    assert!(r.slices.iter().all(|s| !s.manual));
    assert_eq!(SliceKnobs::DEFAULT.count, 16);
    assert_eq!(whole(&table(SliceMethod::Divisions), &[]).slices.len(), 16);
}

#[test]
fn beats_put_a_point_on_every_grid_line_of_the_sample_tempo() {
    let mut t = table(SliceMethod::Beats);
    assert_eq!(t.knobs().grid, BeatGrid::Sixteenth);
    with_knobs(&mut t, |k| k.grid = BeatGrid::Bar);
    // A 4/4 bar at 120 BPM is 2 s, a fifth of the sample.
    assert!(close(&starts(&whole(&t, &[])), &[0.0, 0.2, 0.4, 0.6, 0.8]));
    with_knobs(&mut t, |k| k.grid = BeatGrid::Quarter);
    assert_eq!(whole(&t, &[]).slices.len(), 20);
}

#[test]
fn divisions_and_beats_count_from_play_start_over_the_play_region() {
    let mut t = table(SliceMethod::Divisions);
    with_knobs(&mut t, |k| k.count = 2);
    let r = t.resolve(&[], SECS, BPM, 0.2, 0.6);
    assert!(close(&starts(&r), &[0.2, 0.4]));
    assert!(
        (r.slices[1].end - 0.6).abs() < 1e-6,
        "the last ends at Play End"
    );
    let mut t = table(SliceMethod::Beats);
    with_knobs(&mut t, |k| k.grid = BeatGrid::Bar);
    // From 0.1 to 0.5 at a bar of 0.2: two bars from Play Start.
    assert!(close(
        &starts(&t.resolve(&[], SECS, BPM, 0.1, 0.5)),
        &[0.1, 0.3]
    ));
}

#[test]
fn onsets_keep_play_start_and_those_passing_sensitivity_the_stronger_of_two_close_ones() {
    let mut t = table(SliceMethod::Onsets);
    assert_eq!(t.method(), SliceMethod::Onsets, "the default method");
    // Min length 50 ms is 0.005 of the sample.
    let onsets = [
        onset(0.1, 0.9),
        onset(0.103, 0.95),
        onset(0.3, 0.1),
        onset(0.5, 0.6),
    ];
    // Sensitivity 0.5 keeps the square root of four, the two strongest: 0.103 and its
    // weaker neighbour, which Min length drops.
    assert!(close(&starts(&whole(&t, &onsets)), &[0.0, 0.103]));
    with_knobs(&mut t, |k| k.sensitivity = 1.0);
    assert!(close(&starts(&whole(&t, &onsets)), &[0.0, 0.103, 0.3, 0.5]));
    with_knobs(&mut t, |k| k.min_length_ms = 5.0);
    assert!(close(
        &starts(&whole(&t, &onsets)),
        &[0.0, 0.1, 0.103, 0.3, 0.5]
    ));
}

/// Onset sets of three shapes, each onset 0.01 (100 ms) or more from the next: a break
/// (sixteen hits near 1 at eighths, noise peaks near 0 between them), strengths spread
/// evenly, and a long noisy take of 60 onsets, all under the 64-slice cap.
fn three_signals() -> [Vec<OnsetPoint>; 3] {
    let break_ = (0..32)
        .map(|i| {
            let hit = i % 2 == 0;
            let strength = if hit {
                0.4 + 0.6 * ((i * 7) % 16) as f32 / 16.0
            } else {
                0.001 + 0.03 * ((i * 5) % 16) as f32 / 16.0
            };
            onset(0.02 + i as f32 * 0.025, strength)
        })
        .collect();
    let even = (0..30)
        .map(|i| {
            onset(
                0.03 + i as f32 * 0.03,
                0.05 + 0.9 * ((i * 11) % 30) as f32 / 30.0,
            )
        })
        .collect();
    let mut seed = 7u32;
    let noisy = (0..60)
        .map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let strength = ((seed >> 8) as f32 / 16_777_216.0).powi(3);
            onset(0.01 + i as f32 * 0.011, strength)
        })
        .collect();
    [break_, even, noisy]
}

#[test]
fn raising_sensitivity_never_removes_a_slice_on_three_signals() {
    for onsets in three_signals() {
        let mut t = table(SliceMethod::Onsets);
        let mut before: Vec<f32> = Vec::new();
        for step in 0..=100 {
            with_knobs(&mut t, |k| k.sensitivity = step as f32 / 100.0);
            let now = starts(&whole(&t, &onsets));
            assert!(
                before.iter().all(|s| now.contains(s)),
                "at {step}%: {before:?} -> {now:?}"
            );
            before = now;
        }
    }
}

#[test]
fn sensitivity_zero_keeps_play_start_and_the_strongest_one_every_onset() {
    for onsets in three_signals() {
        let mut t = table(SliceMethod::Onsets);
        with_knobs(&mut t, |k| k.sensitivity = 0.0);
        // The strongest; of equals, the earliest.
        let strongest = onsets
            .iter()
            .min_by(|a, b| b.strength.total_cmp(&a.strength))
            .unwrap();
        assert!(close(
            &starts(&whole(&t, &onsets)),
            &[0.0, strongest.position]
        ));
        with_knobs(&mut t, |k| k.sensitivity = 1.0);
        let every: Vec<f32> = [0.0]
            .into_iter()
            .chain(onsets.iter().map(|o| o.position))
            .collect();
        assert!(close(&starts(&whole(&t, &onsets)), &every));
    }
}

#[test]
fn the_default_sensitivity_keeps_the_square_root_of_the_onsets_the_strongest() {
    let [break_, _, noisy] = three_signals();
    let t = table(SliceMethod::Onsets);
    assert_eq!(t.knobs().sensitivity, 0.5);
    // 32 onsets: round(5.66) = 6, all hits, no noise peak.
    let r = whole(&t, &break_);
    assert_eq!(r.slices.len(), 1 + 6, "{r:?}");
    assert!(r.slices[1..].iter().all(|s| {
        let o = break_.iter().find(|o| o.position == s.start).unwrap();
        o.strength >= 0.4
    }));
    // 60 onsets: round(7.75) = 8.
    assert_eq!(whole(&t, &noisy).slices.len(), 1 + 8);
}

#[test]
fn sensitivity_counts_the_onsets_inside_the_play_region_only() {
    let [break_, ..] = three_signals();
    let mut t = table(SliceMethod::Onsets);
    with_knobs(&mut t, |k| k.sensitivity = 0.5);
    let (start, end) = (0.2, 0.6);
    let inside: Vec<&OnsetPoint> = break_
        .iter()
        .filter(|o| (start..end).contains(&o.position))
        .collect();
    let passing = t.passing_onsets(&break_, SECS, start, end);
    let kept = (inside.len() as f32).sqrt().round() as usize;
    assert_eq!(passing.iter().filter(|&&p| p).count(), kept);
    for (o, passes) in break_.iter().zip(&passing) {
        assert!(
            !passes || (start..end).contains(&o.position),
            "{o:?} outside passes"
        );
    }
    // What passes is what resolve plays past Play Start.
    let r = t.resolve(&break_, SECS, BPM, start, end);
    let played: Vec<f32> = break_
        .iter()
        .zip(&passing)
        .filter(|(_, &p)| p)
        .map(|(o, _)| o.position)
        .collect();
    assert!(close(&starts(&r)[1..], &played), "{r:?} {played:?}");
}

#[test]
fn equally_strong_onsets_pass_earlier_first() {
    let onsets = [
        onset(0.3, 0.5),
        onset(0.1, 0.5),
        onset(0.2, 0.5),
        onset(0.4, 0.5),
    ];
    let t = table(SliceMethod::Onsets);
    assert_eq!(
        t.passing_onsets(&onsets, SECS, 0.0, 1.0),
        [false, true, true, false],
        "two of four, the earliest"
    );
}

#[test]
fn a_hit_on_play_start_takes_no_place_from_the_others_and_gives_no_second_slice() {
    // Min length 50 ms is 0.005 of the sample.
    let onsets = [onset(0.004, 1.0), onset(0.3, 0.4), onset(0.5, 0.6)];
    let mut t = table(SliceMethod::Onsets);
    with_knobs(&mut t, |k| k.sensitivity = 0.0);
    assert!(close(&starts(&whole(&t, &onsets)), &[0.0, 0.5]));
}

#[test]
fn manual_plays_play_start_and_the_placed_points_only() {
    let mut t = table(SliceMethod::Manual);
    let r = whole(&t, &[onset(0.5, 1.0)]);
    assert!(close(&starts(&r), &[0.0]), "one slice, the whole region");
    assert!((r.slices[0].end - 1.0).abs() < 1e-6);
    assert!(t.add_point(0.4));
    assert!(!t.add_point(0.4), "one point a position");
    assert!(!t.add_point(1.5) && !t.add_point(f32::NAN));
    let r = whole(&t, &[]);
    assert!(close(&starts(&r), &[0.0, 0.4]));
    assert!(r.slices[1].manual && !r.slices[0].manual);
}

/// A proposal dragged to a new place.
fn dragged(t: &mut SliceTable, onsets: &[OnsetPoint], from: f32, to: f32) {
    let r = whole(t, onsets);
    let slice = r
        .slices
        .iter()
        .find(|s| (s.start - from).abs() < 1e-6)
        .unwrap();
    assert!(t.move_slice(slice, to));
}

#[test]
fn a_dragged_proposal_survives_knob_turns_a_method_change_and_a_moved_play_start() {
    let onsets = [onset(0.2, 0.9), onset(0.6, 0.9)];
    let mut t = table(SliceMethod::Onsets);
    dragged(&mut t, &onsets, 0.2, 0.25);
    let has = |t: &SliceTable, ps: f32| {
        let r = t.resolve(&onsets, SECS, BPM, ps, 1.0);
        r.slices.iter().any(|s| s.manual && s.start == 0.25)
            && !r.slices.iter().any(|s| s.start == 0.2)
    };
    assert!(has(&t, 0.0));
    with_knobs(&mut t, |k| k.sensitivity = 0.9);
    assert!(has(&t, 0.0), "Sensitivity");
    with_knobs(&mut t, |k| k.count = 8);
    assert!(has(&t, 0.0), "Count");
    with_knobs(&mut t, |k| k.grid = BeatGrid::Eighth);
    assert!(has(&t, 0.0), "grid");
    assert!(has(&t, 0.1), "Play Start moved");
    t.set_method(SliceMethod::Divisions);
    assert!(
        whole(&t, &[])
            .slices
            .iter()
            .any(|s| s.manual && s.start == 0.25),
        "method"
    );
}

#[test]
fn a_deleted_proposal_stays_deleted_until_the_method_changes() {
    let onsets = [onset(0.2, 0.9), onset(0.6, 0.9)];
    let mut t = table(SliceMethod::Onsets);
    let r = whole(&t, &onsets);
    assert!(t.delete_slice(&r.slices[1]));
    let gone =
        |t: &SliceTable, ps: f32| !starts(&t.resolve(&onsets, SECS, BPM, ps, 1.0)).contains(&0.2);
    assert!(gone(&t, 0.0));
    with_knobs(&mut t, |k| k.sensitivity = 1.0);
    assert!(gone(&t, 0.0), "Sensitivity");
    with_knobs(&mut t, |k| k.count = 4);
    assert!(gone(&t, 0.0), "Count");
    with_knobs(&mut t, |k| k.grid = BeatGrid::Half);
    assert!(gone(&t, 0.0), "grid");
    assert!(gone(&t, 0.1), "Play Start moved");
    // A Divisions proposal stays deleted through a Count change that keeps it.
    let mut d = table(SliceMethod::Divisions);
    with_knobs(&mut d, |k| k.count = 4);
    let r = whole(&d, &[]);
    assert!(d.delete_slice(&r.slices[2]));
    with_knobs(&mut d, |k| k.count = 8);
    assert!(!starts(&whole(&d, &[])).contains(&0.5));
    assert_eq!(whole(&d, &[]).slices.len(), 7);
    t.set_method(SliceMethod::Beats);
    assert!(
        t.suppressed().is_empty(),
        "a method change clears the deleted"
    );
    t.set_method(SliceMethod::Onsets);
    assert!(!gone(&t, 0.0));
}

#[test]
fn deleting_a_manual_point_removes_it() {
    let mut t = table(SliceMethod::Manual);
    t.add_point(0.5);
    let r = whole(&t, &[]);
    assert!(t.delete_slice(&r.slices[1]));
    assert!(t.manual_points().is_empty() && t.suppressed().is_empty());
}

#[test]
fn a_setting_on_a_proposal_makes_it_manual_in_place() {
    let mut t = table(SliceMethod::Divisions);
    with_knobs(&mut t, |k| k.count = 4);
    let r = whole(&t, &[]);
    assert!(t.set_slice_gain(&r.slices[1], -6.0));
    let r = whole(&t, &[]);
    assert!(close(&starts(&r), &[0.0, 0.25, 0.5, 0.75]), "nothing moved");
    assert!(r.slices[1].manual && r.slices[1].gain_db == -6.0);
    assert!(t.set_slice_pitch(&r.slices[1], 7.0));
    assert!(t.set_slice_reverse(&r.slices[2], true));
    let r = whole(&t, &[]);
    assert_eq!((r.slices[1].gain_db, r.slices[1].pitch), (-6.0, 7.0));
    assert!(r.slices[2].manual && r.slices[2].reverse);
    with_knobs(&mut t, |k| k.count = 2);
    let r = whole(&t, &[]);
    assert!(
        close(&starts(&r), &[0.0, 0.25, 0.5]),
        "edits outlast a Count change"
    );
    assert!(t.set_slice_gain(&r.slices[1], 99.0));
    assert_eq!(t.manual_points()[0].gain_db, *SLICE_GAIN_DB_RANGE.end());
}

fn keys(r: &Resolved) -> Vec<Option<u8>> {
    r.slices.iter().map(|s| s.key).collect()
}

/// Four Divisions from base key 48, slice 2 switched off.
fn second_of_four_off(white_keys: bool) -> (SliceTable, Resolved) {
    let mut t = table(SliceMethod::Divisions);
    with_knobs(&mut t, |k| k.count = 4);
    t.set_white_keys(white_keys);
    t.set_base_key(Some(48));
    let r = whole(&t, &[]);
    assert!(t.set_slice_active(&r.slices[1], false));
    let r = whole(&t, &[]);
    (t, r)
}

#[test]
fn a_slice_switched_off_has_no_key_and_the_keys_close_up_over_it() {
    let (_, r) = second_of_four_off(false);
    assert_eq!(keys(&r), [Some(48), None, Some(49), Some(50)]);
    assert!(
        close(&starts(&r), &[0.0, 0.25, 0.5, 0.75]),
        "it keeps its place"
    );
    let ends: Vec<f32> = r.slices.iter().map(|s| s.end).collect();
    assert!(close(&ends, &[0.25, 0.5, 0.75, 1.0]), "and stays a cut");
    assert!(!r.slices[1].active && r.slices[1].manual);
    let (_, r) = second_of_four_off(true);
    assert_eq!(
        keys(&r),
        [Some(48), None, Some(50), Some(52)],
        "C3, then D3 and E3"
    );
}

#[test]
fn the_automatic_base_key_counts_the_active_slices_only() {
    let mut t = table(SliceMethod::Divisions);
    with_knobs(&mut t, |k| k.count = 64);
    assert_eq!(whole(&t, &[]).base_key, 24, "64 slices do not fit from C3");
    let r = whole(&t, &[]);
    for slice in &r.slices[..20] {
        assert!(t.set_slice_active(slice, false));
    }
    let r = whole(&t, &[]);
    assert_eq!(r.base_key, 48, "44 slices fit from C3");
    assert_eq!(r.slices[20].key, Some(48));
}

#[test]
fn a_proposal_switched_off_becomes_manual_in_place_and_outlasts_a_resolve() {
    let (mut t, r) = second_of_four_off(false);
    assert_eq!(t.suppressed(), [0.25]);
    assert_eq!(t.manual_points().len(), 1);
    assert!(!t.manual_points()[0].active);
    with_knobs(&mut t, |k| k.count = 2);
    let after = whole(&t, &[]);
    assert!(close(&starts(&after), &[0.0, 0.25, 0.5]));
    assert_eq!(keys(&after), [Some(48), None, Some(49)]);
    assert!(
        !t.set_slice_active(&r.slices[1], false),
        "switching off again changes nothing"
    );
}

#[test]
fn switching_a_slice_on_again_gives_back_the_mapping() {
    let (mut t, r) = second_of_four_off(false);
    assert!(t.set_slice_active(&r.slices[1], true));
    let r = whole(&t, &[]);
    assert_eq!(keys(&r), [Some(48), Some(49), Some(50), Some(51)]);
    assert!(r.slices.iter().all(|s| s.active));
}

#[test]
fn the_switch_moves_with_its_point_and_goes_with_it_as_gain_does() {
    let (mut t, r) = second_of_four_off(false);
    assert!(t.set_slice_gain(&r.slices[1], -3.0));
    assert!(t.move_slice(&whole(&t, &[]).slices[1], 0.3));
    let moved = whole(&t, &[]);
    assert!(close(&starts(&moved), &[0.0, 0.3, 0.5, 0.75]));
    assert!(!moved.slices[1].active && moved.slices[1].gain_db == -3.0);
    assert!(t.set_method(SliceMethod::Manual));
    let manual = whole(&t, &[]);
    assert!(!manual.slices[1].active, "kept into Manual, as its gain is");
    assert_eq!(manual.slices[1].gain_db, -3.0);
    assert!(manual.slices.iter().filter(|s| s.active).count() == 3);
    assert!(t.delete_slice(&manual.slices[1]));
    assert!(
        whole(&t, &[]).slices.iter().all(|s| s.active),
        "gone with its point"
    );
}

#[test]
fn keys_above_127_count_only_active_slices() {
    let mut t = table(SliceMethod::Divisions);
    with_knobs(&mut t, |k| k.count = 64);
    t.set_base_key(Some(100));
    let r = whole(&t, &[]);
    for slice in &r.slices[..10] {
        t.set_slice_active(slice, false);
    }
    let r = whole(&t, &[]);
    assert_eq!(r.slices[10].key, Some(100));
    assert_eq!(r.keys_over_127, 54 - 28);
}

#[test]
fn manual_shows_the_previous_slices_until_the_first_point_is_placed_or_moved() {
    let mut t = table(SliceMethod::Divisions);
    with_knobs(&mut t, |k| k.count = 4);
    let started = t.clone();
    let shown = whole(&t, &[]);
    assert!(t.set_method(SliceMethod::Manual));
    assert_eq!(whole(&t, &[]).slices, shown.slices, "nothing converted");
    assert!(t.manual_points().is_empty());
    assert_eq!(t.knobs().count, 4, "the knobs stay");
    assert_eq!(
        SliceTable::from_bytes(&t.to_bytes()),
        (t.clone(), 0),
        "saved untouched"
    );

    assert!(t.set_method(SliceMethod::Divisions));
    assert_eq!(t, started, "back where it was");

    t.set_method(SliceMethod::Manual);
    assert!(t.set_slice_gain(&shown.slices[1], -3.0));
    assert_eq!(
        t.manual_points().len(),
        1,
        "a gain edit owns one slice only"
    );
    assert_eq!(starts(&whole(&t, &[])), starts(&shown));

    // Add, Move and Delete first make every shown slice the user's.
    for edit in 0..3 {
        let mut t = started.clone();
        t.set_method(SliceMethod::Manual);
        t.claim_shown(&shown.slices);
        match edit {
            0 => assert!(t.add_point(0.1)),
            1 => assert!(t.move_slice(&whole(&t, &[]).slices[1], 0.3)),
            _ => assert!(t.delete_slice(&whole(&t, &[]).slices[1])),
        }
        assert!(
            t.manual_points().len() >= 3,
            "{edit}: {:?}",
            t.manual_points()
        );
        assert!(t.set_method(SliceMethod::Divisions) && t.manual_points().len() >= 3);
        assert_eq!(t.proposal_method(), SliceMethod::Divisions);
    }
}

#[test]
fn clearing_for_a_new_sample_keeps_the_settings_only() {
    let mut t = table(SliceMethod::Beats);
    with_knobs(&mut t, |k| k.grid = BeatGrid::Eighth);
    t.set_white_keys(true);
    t.set_base_key(Some(36));
    t.add_point(0.3);
    let r = whole(&t, &[]);
    t.delete_slice(&r.slices[2]);
    t.clear_for_new_sample();
    assert!(t.manual_points().is_empty() && t.suppressed().is_empty());
    assert_eq!(t.base_key(), None);
    assert_eq!(
        (t.method(), t.knobs().grid, t.white_keys()),
        (SliceMethod::Beats, BeatGrid::Eighth, true)
    );
}

#[test]
fn over_64_keeps_the_manual_points_and_the_strongest_onsets_and_counts_the_rest() {
    let mut t = table(SliceMethod::Onsets);
    with_knobs(&mut t, |k| {
        k.sensitivity = 1.0;
        k.min_length_ms = 5.0;
    });
    t.add_point(0.995);
    // 100 onsets 0.009 apart (90 ms), the later the stronger.
    let onsets: Vec<OnsetPoint> = (1..=100)
        .map(|i| onset(i as f32 * 0.009, 0.3 + i as f32 * 0.005))
        .collect();
    let r = whole(&t, &onsets);
    assert_eq!(r.slices.len(), MAX_SLICES);
    // Play Start and 100 onsets for the 63 places the manual point leaves.
    assert_eq!(r.over_max, 101 - 63);
    assert!(r.slices.iter().any(|s| s.manual));
    assert_eq!(r.slices[0].start, 0.0, "Play Start stays");
    assert!(
        r.slices[1].start > 0.3,
        "the weaker, earlier onsets went: {}",
        r.slices[1].start
    );
}

#[test]
fn a_count_or_grid_past_64_slices_is_reported() {
    let mut t = table(SliceMethod::Beats);
    let knobs = |grid| SliceKnobs {
        grid,
        ..SliceKnobs::DEFAULT
    };
    // Ten seconds at 120 BPM: 80 sixteenths, 40 eighths.
    assert!(t.exceeds_max(knobs(BeatGrid::Sixteenth), SECS, BPM, 0.0, 1.0));
    assert!(!t.exceeds_max(knobs(BeatGrid::Eighth), SECS, BPM, 0.0, 1.0));
    assert!(!t.exceeds_max(knobs(BeatGrid::Sixteenth), SECS, BPM, 0.0, 0.5));
    let r = whole(&t, &[]);
    assert_eq!((r.slices.len(), r.over_max), (64, 16));
    // A fine grid on a long sample is counted, not built.
    // 4096 s at 240 BPM: 65536 sixteenths.
    let r = t.resolve(&[], 4096.0, 240.0, 0.0, 1.0);
    assert_eq!(r.over_max, 65_536 - 64);
    t.set_method(SliceMethod::Divisions);
    for i in 0..10 {
        t.add_point(0.01 + i as f32 * 0.003);
    }
    let count = |count| SliceKnobs {
        count,
        ..SliceKnobs::DEFAULT
    };
    assert!(!t.exceeds_max(count(54), SECS, BPM, 0.0, 1.0));
    assert!(
        t.exceeds_max(count(64), SECS, BPM, 0.0, 1.0),
        "with ten manual points"
    );
}

#[test]
fn the_base_key_is_the_highest_c_from_c3_whose_slices_fit_the_strip() {
    for (slices, chromatic, white) in [(8, 48, 48), (16, 48, 48), (40, 48, 24), (64, 24, 12)] {
        assert_eq!(base_key_for(slices, false), chromatic, "{slices} chromatic");
        assert_eq!(base_key_for(slices, true), white, "{slices} white");
    }
    assert_eq!(
        key_of(48, 7, true),
        60,
        "eight white keys from C3 end on C4"
    );
    assert_eq!(base_key_for(0, false), 48);
}

#[test]
fn the_base_key_holds_once_chosen_when_the_count_changes() {
    let mut t = table(SliceMethod::Divisions);
    let r = whole(&t, &[]);
    assert_eq!(r.base_key, 48);
    t.set_base_key(Some(r.base_key));
    with_knobs(&mut t, |k| k.count = 64);
    let r = whole(&t, &[]);
    assert_eq!(
        r.base_key,
        48,
        "unchosen it would be {}",
        base_key_for(64, false)
    );
    assert_eq!(r.slices[0].key, Some(48));
    assert_eq!(r.slices[63].key, Some(111));
}

#[test]
fn keys_above_127_have_no_key_and_are_counted() {
    let mut t = table(SliceMethod::Divisions);
    with_knobs(&mut t, |k| k.count = 64);
    t.set_base_key(Some(100));
    let r = whole(&t, &[]);
    assert_eq!(r.slices[27].key, Some(127));
    assert_eq!(r.slices[28].key, None);
    assert_eq!(r.keys_over_127, 36);
    t.set_white_keys(true);
    let r = whole(&t, &[]);
    assert_eq!(r.slices[1].key, Some(101), "100 is E, 101 F");
}

#[test]
fn an_empty_play_region_or_a_zero_length_sample_resolves_to_nothing() {
    for method in SliceMethod::ALL {
        let mut t = table(method);
        t.add_point(0.5);
        for (secs, ps, pe) in [
            (SECS, 0.5, 0.5),
            (SECS, 0.7, 0.2),
            (0.0, 0.0, 1.0),
            (f32::NAN, 0.0, 1.0),
        ] {
            let r = t.resolve(&[onset(0.5, 1.0)], secs, BPM, ps, pe);
            assert!(r.slices.is_empty(), "{method:?} {secs} {ps} {pe}");
        }
        for bpm in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::MAX] {
            let r = t.resolve(&[], SECS, bpm, 0.0, 1.0);
            assert!(!r.slices.is_empty(), "{method:?} at {bpm} BPM still plays");
        }
    }
}

#[test]
fn a_table_round_trips_through_bytes() {
    let mut t = table(SliceMethod::Beats);
    with_knobs(&mut t, |k| {
        k.count = 9;
        k.grid = BeatGrid::ThirtySecond;
        k.sensitivity = 0.7;
        k.min_length_ms = 80.0;
    });
    t.set_base_key(Some(36));
    t.set_white_keys(true);
    t.add_point(0.31);
    let r = whole(&t, &[]);
    t.set_slice_pitch(&r.slices[1], -5.0);
    t.set_slice_reverse(&r.slices[3], true);
    t.set_slice_active(&r.slices[3], false);
    t.set_slice_active(&r.slices[4], false);
    t.delete_slice(&r.slices[5]);
    let (back, dropped) = SliceTable::from_bytes(&t.to_bytes());
    assert_eq!((back, dropped), (t, 0));
    assert_eq!(
        SliceTable::from_bytes(&SliceTable::default().to_bytes()).0,
        SliceTable::default()
    );
}

#[test]
fn a_version_1_table_loads_without_proposals() {
    let mut t = full_table();
    t.set_method(SliceMethod::Beats);
    let mut bytes = t.to_bytes();
    bytes.remove(5); // the proposals byte version 2 added
    bytes[3] = 1;
    assert_eq!(SliceTable::from_bytes(&bytes), (t, 0));
}

/// A table with three manual points and two suppressed positions.
fn full_table() -> SliceTable {
    let mut t = table(SliceMethod::Divisions);
    with_knobs(&mut t, |k| k.count = 8);
    for p in [0.1, 0.4, 0.6] {
        t.add_point(p);
    }
    let r = whole(&t, &[]);
    t.delete_slice(&r.slices[0]);
    t.delete_slice(&r.slices[r.slices.len() - 1]);
    assert_eq!(t.suppressed().len(), 2);
    t
}

/// Where the first manual point's bytes start: after the 17-byte header and the count.
const POINTS_AT: usize = 20;
const POINT_LEN: usize = 13;

#[test]
fn truncated_bytes_keep_what_came_before_and_count_the_rest() {
    let t = full_table();
    let bytes = t.to_bytes();
    // Cut inside the second manual point.
    let (back, dropped) = SliceTable::from_bytes(&bytes[..POINTS_AT + POINT_LEN + 5]);
    assert_eq!(back.manual_points(), &t.manual_points()[..1]);
    assert_eq!(back.knobs(), t.knobs());
    assert!(back.suppressed().is_empty());
    assert_eq!(dropped, 2 + 1, "two points and the suppressed list");
    for cut in 0..bytes.len() {
        let _ = SliceTable::from_bytes(&bytes[..cut]);
    }
}

#[test]
fn garbage_bytes_give_the_default_table() {
    let mut seed = 1u32;
    for len in [0, 1, 4, 30, 500] {
        let garbage: Vec<u8> = (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
            .collect();
        let (back, dropped) = SliceTable::from_bytes(&garbage);
        assert_eq!((back, dropped), (SliceTable::default(), 1));
    }
    // A valid header over garbage: every value checked, nothing panics.
    let mut bytes = full_table().to_bytes();
    for b in &mut bytes[4..] {
        *b = b.wrapping_mul(97).wrapping_add(13);
    }
    let (back, _) = SliceTable::from_bytes(&bytes);
    assert!(back.manual_points().len() <= MAX_MANUAL_POINTS);
}

#[test]
fn a_huge_length_reads_only_what_is_there() {
    let mut bytes = full_table().to_bytes();
    bytes[POINTS_AT - 2..POINTS_AT].copy_from_slice(&u16::MAX.to_le_bytes());
    let (back, dropped) = SliceTable::from_bytes(&bytes);
    // The two suppressed positions' bytes read as points that do not fit: all go.
    assert_eq!(back.manual_points().len(), 3);
    assert!(back.manual.capacity() <= MAX_MANUAL_POINTS);
    assert_eq!(dropped, usize::from(u16::MAX) - 3 + 1);
}

#[test]
fn out_of_order_and_nan_points_are_dropped_and_counted() {
    let t = full_table();
    let mut bytes = t.to_bytes();
    // Second point before the first; the third's gain NaN.
    let second = POINTS_AT + POINT_LEN;
    bytes[second..second + 4].copy_from_slice(&0.05f32.to_le_bytes());
    let third_gain = POINTS_AT + 2 * POINT_LEN + 4;
    bytes[third_gain..third_gain + 4].copy_from_slice(&f32::NAN.to_le_bytes());
    // A setting out of range and a NaN Sensitivity fall back to their defaults.
    bytes[6] = 200;
    bytes[8..12].copy_from_slice(&f32::NAN.to_le_bytes());
    let (back, dropped) = SliceTable::from_bytes(&bytes);
    assert_eq!(back.manual_points(), &t.manual_points()[..1]);
    assert_eq!(back.suppressed(), t.suppressed());
    assert_eq!(back.knobs().count, SliceKnobs::DEFAULT.count);
    assert_eq!(back.knobs().sensitivity, SliceKnobs::DEFAULT.sensitivity);
    assert_eq!(dropped, 4);
}

#[test]
fn a_points_flags_byte_carries_reverse_and_the_switch_and_nothing_else() {
    let mut t = table(SliceMethod::Manual);
    t.add_point(0.5);
    let r = whole(&t, &[]);
    t.set_slice_reverse(&r.slices[1], true);
    t.set_slice_active(&r.slices[1], false);
    let mut bytes = t.to_bytes();
    let flags = POINTS_AT + POINT_LEN - 1;
    assert_eq!(bytes[flags], 3);
    bytes[flags] = 1;
    let (back, dropped) = SliceTable::from_bytes(&bytes);
    let point = back.manual_points()[0];
    assert_eq!((point.reverse, point.active, dropped), (true, true, 0));
    bytes[flags] = 4;
    let (back, dropped) = SliceTable::from_bytes(&bytes);
    assert_eq!((back.manual_points().len(), dropped), (0, 1));
}
