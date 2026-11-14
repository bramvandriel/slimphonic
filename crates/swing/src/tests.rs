use super::*;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// One pinned row: amount, feel ms, meter (num, den), bpm, beat, warp bits, unwarp bits.
type Row = (f32, f32, (u32, u32), f64, f64, u64, u64);
const PINNED: &[Row] = include!("pinned_table.in");

fn quarters(num: u32, den: u32) -> f64 {
    f64::from(num) * 4.0 / f64::from(den)
}

fn flat(bpm: f64) -> impl Fn(f64) -> f64 {
    move |_| bpm
}

fn swing(amount: f32) -> Swing {
    Swing::STRAIGHT.with_amount(amount).unwrap()
}

#[test]
fn straight_swing_returns_its_input_exactly() {
    for beat in [-1.0, 0.0, 0.1, 0.25, 0.3, 1.75, 17.13] {
        assert_eq!(Swing::STRAIGHT.warp(beat, 4.0, flat(120.0)), beat);
        assert_eq!(Swing::STRAIGHT.unwarp(beat, 4.0, flat(120.0)), beat);
    }
}

#[test]
fn warp_then_unwarp_is_the_identity_over_beats_amounts_feels_and_meters() {
    for amount in [50.0, 55.0, 62.0, 66.666_67, 75.0] {
        for feel in [-30.0, -7.5, 0.0, 10.0, 30.0] {
            let s = Swing::STRAIGHT
                .with_amount(amount)
                .and_then(|s| s.with_feel(feel))
                .unwrap();
            for (num, den) in [(4, 4), (3, 4), (6, 8), (7, 8), (7, 16), (5, 4)] {
                let bar = quarters(num, den);
                let bpm_at = |beat: f64| 70.0 + beat * 3.0;
                let mut last = f64::NEG_INFINITY;
                for i in 0..=1600 {
                    let beat = f64::from(i) / 100.0;
                    let played = s.warp(beat, bar, bpm_at);
                    assert!(played > last, "rises at {beat}");
                    last = played;
                    let back = s.unwarp(played, bar, bpm_at);
                    assert!(
                        (back - beat).abs() < 1e-9,
                        "{amount} {feel} {num}/{den} {beat}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_note_before_beat_zero_is_untouched() {
    let s = swing(75.0).with_feel(20.0).unwrap();
    for beat in [-0.001, -0.25, -0.75, -3.6] {
        assert_eq!(s.warp(beat, 4.0, flat(120.0)), beat);
        assert_eq!(s.unwarp(beat, 4.0, flat(120.0)), beat);
    }
}

#[test]
fn the_pinned_table_equals_the_apps_old_output_bit_for_bit() {
    for &(amount, feel_ms, (num, den), bpm, beat, warp, unwarp) in PINNED {
        let s = Swing { amount, feel_ms };
        let bar = quarters(num, den);
        assert_eq!(s.warp(beat, bar, flat(bpm)).to_bits(), warp, "warp {beat}");
        assert_eq!(
            s.unwarp(beat, bar, flat(bpm)).to_bits(),
            unwarp,
            "unwarp {beat}"
        );
    }
}

/// 3/4, 6/8 and 7/8 restart their pairs at each bar line; 7/16's odd last sixteenth plays
/// straight.
#[test]
fn three_four_six_eight_and_seven_eight_pair_their_steps_from_the_bar_line() {
    let s = swing(75.0);
    // 3/4: bars of 3 beats; the bar at 3 starts a pair, its second sixteenth at 3.25.
    assert!((s.warp(3.25, 3.0, flat(120.0)) - 3.375).abs() < 1e-12);
    assert!((s.warp(5.75, 3.0, flat(120.0)) - 5.875).abs() < 1e-12);
    // 6/8: bars of 3 quarters, the same pairing.
    assert!((s.warp(6.25, quarters(6, 8), flat(120.0)) - 6.375).abs() < 1e-12);
    // 7/8: bars of 3.5 beats, fourteen sixteenths in seven pairs at 0, 0.5, ..., 3.0;
    // the next bar starts at 3.5, so 3.75 is its pair's second sixteenth.
    let seven = quarters(7, 8);
    assert!((s.warp(3.25, seven, flat(120.0)) - 3.375).abs() < 1e-12);
    assert!((s.warp(3.75, seven, flat(120.0)) - 3.875).abs() < 1e-12);
    // 7/16: bars of 1.75 beats; the odd seventh sixteenth at 1.5 plays straight.
    assert_eq!(s.warp(1.6, quarters(7, 16), flat(120.0)), 1.6);
    assert!((s.warp(1.75 + 0.25, quarters(7, 16), flat(120.0)) - 2.125).abs() < 1e-12);
}

#[test]
fn an_amount_or_feel_is_kept_in_range_and_a_non_number_refused() {
    assert_eq!(Swing::STRAIGHT.with_amount(90.0), Some(swing(75.0)));
    assert_eq!(Swing::STRAIGHT.with_amount(10.0), Some(Swing::STRAIGHT));
    assert_eq!(Swing::STRAIGHT.with_amount(f32::NAN), None);
    assert_eq!(
        Swing::STRAIGHT.with_feel(99.0).unwrap().feel_ms,
        FEEL_MAX_MS
    );
    assert_eq!(Swing::STRAIGHT.with_feel(f32::INFINITY), None);
    assert!(!Swing::STRAIGHT.with_feel(1.0).unwrap().is_straight());
}

#[test]
fn nothing_allocates() {
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let s = swing(66.0).with_feel(-12.0).unwrap();
    let before = events();
    let mut sum = 0.0;
    for i in 0..2000 {
        let beat = f64::from(i) * 0.013;
        sum += s.warp(beat, 3.5, |b| 90.0 + b);
        sum += s.unwarp(beat, 3.5, |b| 90.0 + b);
    }
    assert_eq!(events(), before);
    assert!(sum.is_finite());
}
