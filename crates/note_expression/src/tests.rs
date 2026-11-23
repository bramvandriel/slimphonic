use super::*;

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

const RATE: f32 = 48_000.0;
/// 5 ms at 48 kHz.
const RAMP: usize = 240;

/// An expression that has already played a frame, so a new value ramps instead of starting.
fn started() -> NoteExpressions {
    let mut e = NoteExpressions::new(RATE);
    e.begin_playing();
    e
}

fn db(gain: f32) -> f32 {
    20.0 * gain.log10()
}

#[test]
fn neutral_is_identity_and_does_no_work() {
    let mut e = NoteExpressions::new(RATE);
    e.begin_playing();
    assert!(e.is_neutral());
    assert_eq!(e.tune_ratio(), 1.0);
    for _ in 0..1000 {
        assert_eq!(e.next_gains(), (1.0, 1.0));
        assert_eq!(e.next_brightness(), 0.0);
        assert_eq!(e.tilt_gain(), 1.0);
    }
    // The host's neutral values, sent explicitly, change nothing.
    for (kind, value) in [
        (Kind::Pan, 0.5),
        (Kind::Tuning, 0.0),
        (Kind::Pressure, 0.0),
        (Kind::Brightness, 0.5),
    ] {
        e.set(kind, value);
        assert!(e.is_neutral(), "{kind:?}");
        assert_eq!(e.next_gains(), (1.0, 1.0));
        assert_eq!(e.next_brightness(), 0.0);
    }
    assert_eq!(balance_gains(0.0), (1.0, 1.0));
}

#[test]
fn a_ramp_takes_about_five_milliseconds_from_the_event() {
    let mut e = started();
    e.set(Kind::Pan, 0.0);
    assert!(!e.gains_are_unity());
    let mut right = vec![];
    for _ in 0..RAMP + 2 {
        right.push(e.next_gains().1);
    }
    assert!(
        right[0] < 1.0 && right[0] > 0.98,
        "starts to move at once: {}",
        right[0]
    );
    assert!(right[RAMP - 2] > 0.0, "not there one frame early");
    assert_eq!(right[RAMP - 1], 0.0);
    assert_eq!(right[RAMP + 1], 0.0);
    assert!(right.windows(2).all(|w| w[1] <= w[0]), "monotone");
}

#[test]
fn a_value_set_before_the_first_frame_is_the_starting_value() {
    let mut e = NoteExpressions::new(RATE);
    e.set(Kind::Pan, 0.0);
    e.set(Kind::Brightness, 1.0);
    e.begin_playing();
    assert_eq!(e.next_gains(), (1.0, 0.0));
    assert_eq!(e.next_brightness(), 1.0);
    assert!((e.tilt_gain() - 10f32.powf(0.6)).abs() < 1e-5);
}

#[test]
fn the_laws_at_their_ends() {
    let mut e = started();
    e.set(Kind::Pan, 0.0);
    let settled = (0..RAMP).map(|_| e.next_gains()).last().unwrap();
    assert_eq!(settled, (1.0, 0.0), "hard left silences the right");
    e.set(Kind::Pan, 1.0);
    let settled = (0..RAMP).map(|_| e.next_gains()).last().unwrap();
    assert_eq!(settled, (0.0, 1.0));

    let mut e = started();
    e.set(Kind::Pressure, 1.0);
    let (l, r) = (0..RAMP).map(|_| e.next_gains()).last().unwrap();
    assert!((db(l) - 6.0).abs() < 0.01 && l == r, "{} dB", db(l));

    let mut e = NoteExpressions::new(RATE);
    e.set(Kind::Tuning, 12.0);
    assert_eq!(e.tune_ratio(), 2.0);
    e.set(Kind::Tuning, -12.0);
    assert_eq!(e.tune_ratio(), 0.5);
    e.set(Kind::Tuning, 1000.0);
    assert_eq!(e.tune_ratio(), 16.0, "clamped to four octaves");
    e.set(Kind::Tuning, f64::NAN);
    assert_eq!(e.tune_ratio(), 16.0, "a NaN is ignored");
    assert_eq!(e.tune_semitones(), 48.0, "the clamped semitones");
    e.set(Kind::Tuning, -7.0);
    assert_eq!(e.tune_semitones(), -7.0);
    e.reset();
    assert_eq!(e.tune_semitones(), 0.0);
}

#[test]
fn pressure_and_pan_multiply() {
    let mut e = NoteExpressions::new(RATE);
    e.set(Kind::Pan, 0.25);
    e.set(Kind::Pressure, 1.0);
    let (l, r) = e.next_gains();
    assert!((r - 0.5 * 10f32.powf(0.3)).abs() < 1e-6);
    assert!((l - 10f32.powf(0.3)).abs() < 1e-6);
}

/// The gain of `tilt` on a sine at `hz`, in dB, once settled.
fn tilt_db(brightness: f64, hz: f32) -> f32 {
    let mut e = NoteExpressions::new(RATE);
    e.set(Kind::Brightness, brightness);
    let mut tilt = Tilt::new(RATE);
    let (mut peak_in, mut peak_out) = (0f32, 0f32);
    for i in 0..9600 {
        e.next_brightness();
        let x = (std::f32::consts::TAU * hz * i as f32 / RATE).sin();
        let (y, _) = tilt.process(x, x, e.tilt_gain());
        if i > 4800 {
            peak_in = peak_in.max(x.abs());
            peak_out = peak_out.max(y.abs());
        }
    }
    db(peak_out / peak_in)
}

#[test]
fn the_tilt_lifts_and_cuts_above_its_corner_and_leaves_the_low_end() {
    // A first-order corner at 2 kHz reaches its full 12 dB only far above it, and a cut
    // falls shorter than a lift; the Slim Piano's tilt has the same shape.
    let (up, down) = (tilt_db(1.0, 8000.0), tilt_db(0.0, 8000.0));
    assert!((up - 12.0).abs() < 0.6, "{up}");
    assert!(
        (down + 8.4).abs() < 0.6,
        "{down}, short of -12 as the form x + (g - 1) hp(x) is"
    );
    assert!(tilt_db(0.0, 200.0).abs() < 1.0, "{}", tilt_db(0.0, 200.0));
    assert!(tilt_db(0.5, 8000.0).abs() < 1e-3, "neutral is no tilt");
}

#[test]
fn the_tilt_gain_follows_the_offset_geometrically_and_lands_on_the_target() {
    let mut e = started();
    e.set(Kind::Brightness, 1.0);
    let mut last = 1.0;
    for i in 0..RAMP {
        let o = e.next_brightness();
        assert!(o > 0.0 && e.tilt_gain() > last, "frame {i}");
        last = e.tilt_gain();
    }
    assert_eq!(e.next_brightness(), 1.0);
    assert!((e.tilt_gain() / 10f32.powf(0.6) - 1.0).abs() < 1e-6);
    e.set(Kind::Brightness, 0.5);
    for _ in 0..RAMP {
        e.next_brightness();
    }
    assert!(e.brightness_is_neutral());
    assert_eq!(e.tilt_gain(), 1.0);
}

#[test]
fn ramps_do_not_depend_on_how_a_host_cuts_its_blocks() {
    // Events at frames, applied between frames however the blocks are cut.
    let events = [
        (10usize, Kind::Pan, 0.1),
        (300, Kind::Pressure, 0.7),
        (305, Kind::Brightness, 0.9),
    ];
    let run = |block: usize| {
        let mut e = started();
        let mut out = vec![];
        let mut frame = 0;
        while frame < 800 {
            let end = (frame + block).min(800);
            for f in frame..end {
                for &(at, kind, value) in &events {
                    if at == f {
                        e.set(kind, value);
                    }
                }
                let (l, r) = e.next_gains();
                out.push((l, r, e.next_brightness(), e.tilt_gain()));
            }
            frame = end;
        }
        out
    };
    let whole = run(800);
    for block in [1, 7, 64, 333] {
        assert_eq!(run(block), whole, "block {block}");
    }
}

#[test]
fn dense_events_and_frames_never_allocate() {
    let mut e = started();
    let mut tilt = Tilt::new(RATE);
    let before = alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let mut sink = 0.0f32;
    for i in 0..10_000 {
        if i % 3 == 0 {
            e.set(Kind::Pan, (i % 7) as f64 / 7.0);
            e.set(Kind::Brightness, (i % 5) as f64 / 5.0);
            e.set(Kind::Pressure, (i % 11) as f64 / 11.0);
            e.set(Kind::Tuning, (i % 13) as f64 - 6.0);
        }
        let (l, r) = e.next_gains();
        let o = e.next_brightness();
        sink += tilt.process(l, r, e.tilt_gain()).0 + o + e.tune_ratio();
    }
    let after = alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    assert!(sink.is_finite());
    assert_eq!(after, before);
}

#[test]
fn a_reset_makes_a_note_neutral_again() {
    let mut e = started();
    e.set(Kind::Pan, 0.0);
    e.set(Kind::Tuning, 5.0);
    e.set(Kind::Brightness, 1.0);
    e.reset();
    assert!(e.is_neutral());
    assert_eq!(e.next_gains(), (1.0, 1.0));
}

#[test]
fn the_cutoff_ratio_follows_two_to_the_three_o_and_lands_exactly() {
    let mut e = started();
    e.set(Kind::Brightness, 1.0);
    for i in 0..RAMP {
        let o = e.next_brightness();
        let exact = 2f64.powf(3.0 * f64::from(o));
        let got = f64::from(e.cutoff_ratio());
        assert!(
            (got / exact - 1.0).abs() < 1e-4,
            "frame {i}: {got} vs {exact}"
        );
    }
    assert_eq!(e.next_brightness(), 1.0);
    assert_eq!(e.cutoff_ratio(), 8.0);
    e.set(Kind::Brightness, 0.0);
    for _ in 0..=RAMP {
        e.next_brightness();
    }
    assert_eq!(e.cutoff_ratio(), 0.125);
    e.set(Kind::Brightness, 0.5);
    for _ in 0..=RAMP {
        e.next_brightness();
    }
    assert_eq!(e.cutoff_ratio(), 1.0);
}

#[test]
fn a_brightness_retarget_mid_ramp_is_continuous_and_lands_exactly() {
    let mut e = started();
    e.set(Kind::Brightness, 1.0);
    let mut last = (1.0f32, 1.0f32);
    for _ in 0..RAMP / 2 {
        e.next_brightness();
        last = (e.tilt_gain(), e.cutoff_ratio());
    }
    e.set(Kind::Brightness, 0.0);
    // The first frame after the retarget moves by about one step of the new ramp, not a jump.
    e.next_brightness();
    let step = 8.0f32.powf(2.0 / RAMP as f32);
    assert!(
        (e.cutoff_ratio() / last.1 - 1.0).abs() < step - 1.0 + 1e-3,
        "cutoff jumped: {} to {}",
        last.1,
        e.cutoff_ratio()
    );
    assert!((e.tilt_gain() / last.0 - 1.0).abs() < 0.01, "tilt jumped");
    // The rest of the new ramp stays on the law.
    for i in 0..RAMP {
        let o = e.next_brightness();
        let exact = 2f64.powf(3.0 * f64::from(o));
        assert!(
            (f64::from(e.cutoff_ratio()) / exact - 1.0).abs() < 1e-3,
            "frame {i}"
        );
    }
    assert!((e.tilt_gain() / 10f32.powf(-0.6) - 1.0).abs() < 1e-6);
    assert_eq!(e.cutoff_ratio(), 0.125);
}

#[test]
fn ramping_to_neutral_clears_the_tuning_at_once_and_the_rest_over_a_ramp() {
    let mut e = started();
    for (kind, value) in [
        (Kind::Pan, 0.0),
        (Kind::Tuning, 12.0),
        (Kind::Pressure, 1.0),
        (Kind::Brightness, 1.0),
    ] {
        e.set(kind, value);
    }
    for _ in 0..=RAMP {
        e.next_gains();
        e.next_brightness();
    }
    e.ramp_to_neutral();
    assert_eq!(e.tune_ratio(), 1.0);
    assert!(!e.is_neutral());
    for _ in 0..=RAMP {
        e.next_gains();
        e.next_brightness();
    }
    assert!(e.is_neutral());
    assert_eq!(e.next_gains(), (1.0, 1.0));
    assert_eq!(e.tilt_gain(), 1.0);
}
