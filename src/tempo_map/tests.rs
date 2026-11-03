use super::*;

fn seg(start_beat: f64, end_beat: f64, from_bpm: f64, to_bpm: f64) -> Segment {
    Segment {
        start_beat,
        end_beat,
        from_bpm,
        to_bpm,
        start_secs: 0.0,
    }
}

/// 4 flat bars at 100, a ramp to 160 over 16 beats, a drop to 80 over 8 beats.
fn ramp_map() -> TempoMap {
    TempoMap::new(
        100.0,
        vec![
            seg(0.0, 16.0, 100.0, 100.0),
            seg(16.0, 32.0, 100.0, 160.0),
            seg(32.0, 40.0, 160.0, 80.0),
        ],
    )
}

fn maps() -> Vec<TempoMap> {
    vec![
        TempoMap::flat(117.3),
        ramp_map(),
        TempoMap::new(
            90.0,
            vec![
                seg(0.0, 0.001, 90.0, 90.000001),
                seg(0.001, 3.0, 90.000001, 90.000001),
                seg(3.0, 3.002, 90.0, 400.0),
                seg(3.002, 1000.0, 400.0, 12.0),
            ],
        ),
    ]
}

#[test]
fn a_ramp_matches_a_numeric_sum_in_steps_of_a_tenth_of_a_millisecond() {
    let map = ramp_map();
    let dt = 1e-4;
    let steps = (map.seconds_at(40.0) / dt) as usize;
    let mut beat = 0.0;
    for _ in 0..steps {
        let half = beat + 0.5 * dt * map.bpm_at(beat) / SECONDS_PER_MINUTE;
        beat += dt * map.bpm_at(half) / SECONDS_PER_MINUTE;
    }
    let exact = map.seconds_at(beat);
    assert!(
        (exact - steps as f64 * dt).abs() < 1e-6,
        "{exact} vs {}",
        steps as f64 * dt
    );
}

#[test]
fn seconds_to_beats_and_back_round_trips_including_tiny_ramps() {
    for map in maps() {
        for i in -50..40_000 {
            let beat = i as f64 * 0.025;
            let back = map.beat_at(map.seconds_at(beat));
            assert!((back - beat).abs() < 1e-9, "{beat}: {back}");
        }
    }
}

#[test]
fn time_is_strictly_increasing_across_every_boundary() {
    for map in maps() {
        let mut last = map.seconds_at(-1.0);
        for i in 0..40_000 {
            let now = map.seconds_at(i as f64 * 0.025);
            assert!(now > last, "{i}");
            last = now;
        }
    }
}

#[test]
fn hinted_lookups_return_the_same_bits_as_unhinted_ones() {
    for map in maps() {
        let mut beats = vec![-3.0, 0.0, 1e6];
        for s in &map.segments {
            for b in [s.start_beat, s.end_beat] {
                beats.extend([
                    b,
                    b + b.abs() * 1e-15 + 1e-300,
                    b - b.abs() * 1e-15 - 1e-300,
                ]);
            }
        }
        beats.extend((0..2000).map(|i| i as f64 * 0.37));
        let hints = [
            0..0,
            0..map.segments.len(),
            map.segments.len()..map.segments.len() + 3,
            map.hint_for(4.0, 20.0),
        ];
        for &b in &beats {
            let own = map.hint_for(b, b + 2.0);
            for hint in hints.iter().chain([&own]) {
                let h = Some(hint);
                assert_eq!(
                    map.seconds_at_hinted(b, h).to_bits(),
                    map.seconds_at(b).to_bits()
                );
                assert_eq!(map.bpm_at_hinted(b, h).to_bits(), map.bpm_at(b).to_bits());
                let t = map.seconds_at(b);
                assert_eq!(map.beat_at_hinted(t, h).to_bits(), map.beat_at(t).to_bits());
            }
        }
        // A segment's own start second is also a boundary for beat_at.
        for s in &map.segments {
            let h = map.hint_for(s.start_beat, s.end_beat);
            assert_eq!(
                map.beat_at_hinted(s.start_secs, Some(&h)).to_bits(),
                map.beat_at(s.start_secs).to_bits()
            );
        }
    }
}

#[test]
fn a_flat_map_is_time_rs_bit_for_bit() {
    let map = TempoMap::flat(117.3);
    for i in -100..5000 {
        let x = i as f64 * 0.0731;
        assert_eq!(
            map.seconds_at(x).to_bits(),
            time::seconds_at_beat(x, 117.3).to_bits()
        );
        assert_eq!(
            map.beat_at(x).to_bits(),
            time::beat_at_seconds(x, 117.3).to_bits()
        );
        assert_eq!(map.bpm_at(x), 117.3);
    }
    // A leading constant segment is the same bits too.
    let seg_map = TempoMap::new(117.3, vec![seg(0.0, 64.0, 117.3, 117.3)]);
    for i in 0..800 {
        let x = i as f64 * 0.0731;
        assert_eq!(seg_map.seconds_at(x).to_bits(), map.seconds_at(x).to_bits());
    }
}

#[test]
fn a_tempo_change_at_bar_33_leaves_bars_1_to_32_bit_identical() {
    let flat = TempoMap::flat(120.0);
    let a = TempoMap::new(
        120.0,
        vec![
            seg(0.0, 128.0, 120.0, 120.0),
            seg(128.0, 136.0, 120.0, 140.0),
        ],
    );
    let b = TempoMap::new(
        120.0,
        vec![
            seg(0.0, 128.0, 120.0, 120.0),
            seg(128.0, 144.0, 120.0, 90.0),
        ],
    );
    for i in 0..4096 {
        let x = i as f64 * 0.03125;
        assert_eq!(a.seconds_at(x).to_bits(), flat.seconds_at(x).to_bits());
        assert_eq!(a.seconds_at(x).to_bits(), b.seconds_at(x).to_bits());
        let t = flat.seconds_at(x);
        assert_eq!(a.beat_at(t).to_bits(), b.beat_at(t).to_bits());
    }
}

/// Lookup cost is one binary search: a bench over 16 against 65536 segments shows the time
/// growing with log2 only. `cargo test --release bench_lookup -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_lookup_cost_does_not_grow_with_the_segment_count() {
    for n in [16usize, 1024, 65_536] {
        let segs: Vec<Segment> = (0..n)
            .map(|i| seg(i as f64, i as f64 + 1.0, 100.0 + (i % 7) as f64, 101.0))
            .collect();
        let map = TempoMap::new(100.0, segs);
        let start = std::time::Instant::now();
        let mut sum = 0.0;
        for i in 0..2_000_000u64 {
            sum += map.seconds_at((i * 7919 % (n as u64 * 100)) as f64 / 100.0);
        }
        println!(
            "{n} segments: {:.1} ns/lookup ({sum})",
            start.elapsed().as_nanos() as f64 / 2e6
        );
    }
}

#[test]
fn straight_pieces_are_cut_exactly() {
    let pieces = [
        CurvePiece {
            start_beat: 0.0,
            end_beat: 8.0,
            shape: Shape::Straight {
                from_bpm: 100.0,
                to_bpm: 100.0,
            },
        },
        CurvePiece {
            start_beat: 8.0,
            end_beat: 12.0,
            shape: Shape::Straight {
                from_bpm: 100.0,
                to_bpm: 160.0,
            },
        },
        CurvePiece {
            start_beat: 12.0,
            end_beat: 20.0,
            shape: Shape::Straight {
                from_bpm: 160.0,
                to_bpm: 80.0,
            },
        },
    ];
    let cut = cut(&pieces);
    assert!(!cut.widened);
    let got: Vec<_> = cut
        .segments
        .iter()
        .map(|s| (s.start_beat, s.end_beat, s.from_bpm, s.to_bpm))
        .collect();
    assert_eq!(
        got,
        [
            (0.0, 8.0, 100.0, 100.0),
            (8.0, 12.0, 100.0, 160.0),
            (12.0, 20.0, 160.0, 80.0)
        ]
    );
    let map = TempoMap::new(100.0, cut.segments);
    assert_eq!(map.bpm_at(10.0), 130.0);
}

#[test]
fn a_curved_piece_is_cut_within_the_tolerance_and_with_increasing_time() {
    let f = |b: f64| 120.0 + 30.0 * (b * 0.7).sin();
    let pieces = [
        CurvePiece {
            start_beat: 0.0,
            end_beat: 4.0,
            shape: Shape::Straight {
                from_bpm: 120.0,
                to_bpm: 120.0,
            },
        },
        CurvePiece {
            start_beat: 4.0,
            end_beat: 36.0,
            shape: Shape::Curved(&f),
        },
    ];
    let cut = cut(&pieces);
    assert!(!cut.widened && cut.segments.len() > 8 && cut.segments.len() <= MAX_SEGMENTS);
    assert_eq!(cut.segments[0].end_beat, 4.0);
    for w in cut.segments.windows(2) {
        assert_eq!(w[0].end_beat, w[1].start_beat);
        assert!(w[1].start_secs > w[0].start_secs);
    }
    let map = TempoMap::new(120.0, cut.segments);
    for i in 0..=14_000 {
        let b = 4.0 + i as f64 * 0.002285;
        assert!(
            (map.bpm_at(b) - f(b)).abs() <= CUT_TOLERANCE_BPM * 1.01,
            "{b}"
        );
    }
}

#[test]
fn a_curve_needing_more_than_1024_segments_widens_its_tolerance_until_it_fits() {
    let f = |b: f64| 150.0 + 100.0 * (b * 1.3).sin();
    let pieces = [CurvePiece {
        start_beat: 0.0,
        end_beat: 400.0,
        shape: Shape::Curved(&f),
    }];
    let cut = cut(&pieces);
    assert!(cut.widened && cut.tolerance_bpm > CUT_TOLERANCE_BPM);
    assert!(cut.segments.len() <= MAX_SEGMENTS);
    let map = TempoMap::new(150.0, cut.segments);
    for i in 0..40_000 {
        let b = i as f64 * 0.01;
        assert!(
            (map.bpm_at(b) - f(b)).abs() <= cut.tolerance_bpm * 1.1,
            "{b}"
        );
    }
}

#[test]
fn a_cut_keeps_the_played_tempo_between_the_floor_and_the_ceiling() {
    let f = |b: f64| if b < 4.0 { -50.0 } else { 5000.0 };
    let pieces = [CurvePiece {
        start_beat: 0.0,
        end_beat: 8.0,
        shape: Shape::Curved(&f),
    }];
    let cut = cut(&pieces);
    assert!(cut.segments.iter().all(|s| {
        (PLAYED_BPM_FLOOR..=PLAYED_BPM_CEILING).contains(&s.from_bpm)
            && (PLAYED_BPM_FLOOR..=PLAYED_BPM_CEILING).contains(&s.to_bpm)
    }));
}

#[test]
fn drawn_len_inverse_round_trips_on_a_ramp() {
    for map in maps() {
        for start in [0.0, 3.5, 14.0, 20.25, 33.0] {
            for local in [0.25, 2.0, 7.5, 12.0] {
                let end = start + map.drawn_len_beats(start, local);
                let back = map.local_len_beats(start, end);
                assert!((back - local).abs() < 1e-6, "{start} {local}: {back}");
            }
        }
    }
}
