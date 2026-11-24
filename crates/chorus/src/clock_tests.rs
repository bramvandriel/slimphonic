//! The segment clock: the main phase follows a tempo line, chases a difference, never steps.

use super::tests::{bits_equal, chorus_with, noise, sine, SR};
use super::voicing_tests::largest_step;
use super::*;

const SEG: usize = 256;

/// The difference between two phases the shortest way round: -0.5 to 0.5.
fn wrap(x: f64) -> f64 {
    (x + 0.5).rem_euclid(1.0) - 0.5
}

fn clock(cycles: f64, hz: f64) -> Option<Clock> {
    Some(Clock {
        cycles,
        cycles_per_frame: hz / SR as f64,
    })
}

/// What a rendered stretch left: both wets and, after every segment, the phase the next cell
/// reads and the clock's value for it.
struct Run {
    wet: (Vec<f32>, Vec<f32>),
    state: Vec<(f64, f64)>,
}

impl Run {
    fn errors(&self) -> Vec<f64> {
        self.state.iter().map(|&(p, l)| wrap(l - p)).collect()
    }
}

/// Renders `x` through `c` in segments of `seg` frames, the clock set before each from
/// `clock_at(first frame of the segment)`.
fn run_clocked(
    c: &mut Chorus,
    x: &[f32],
    seg: usize,
    clock_at: impl Fn(usize) -> Option<Clock>,
) -> Run {
    let (mut wl, mut wr) = (vec![0.0; x.len()], vec![0.0; x.len()]);
    let mut state = Vec::new();
    for (i, ((xb, lb), rb)) in x
        .chunks(seg)
        .zip(wl.chunks_mut(seg))
        .zip(wr.chunks_mut(seg))
        .enumerate()
    {
        c.set_clock(clock_at(i * seg));
        c.render_wet(xb, xb, lb, rb);
        if let Some(s) = c.sweep.clock_state() {
            state.push(s);
        }
    }
    Run {
        wet: (wl, wr),
        state,
    }
}

/// A clock at `hz` whose phase is `offset(frame)` cycles off the straight line from `c0`.
fn line_with(c0: f64, hz: f64, offset: impl Fn(usize) -> f64) -> impl Fn(usize) -> Option<Clock> {
    move |f| clock(c0 + hz / SR as f64 * f as f64 + offset(f), hz)
}

fn steps(r: &Run) -> f32 {
    largest_step(&r.wet.0, 4800).max(largest_step(&r.wet.1, 4800))
}

#[test]
fn a_locked_clock_sets_the_phase() {
    let (c0, hz) = (0.3, 0.9);
    let x = sine(1000.0, 60_000, 0.5, SR);
    let mut c = chorus_with(SR, &ChorusSettings::classic());
    let run = run_clocked(&mut c, &x, SEG, line_with(c0, hz, |_| 0.0));
    // The next cell to read stands at the segment's end plus the two cells read ahead.
    for (i, &(phase, line)) in run.state.iter().enumerate() {
        let frames = ((i + 1) * SEG).min(x.len());
        let expect = c0 + hz / SR as f64 * (frames + 2 * 16) as f64;
        assert!(wrap(phase - expect).abs() < 1e-6, "segment {i}");
        assert!(wrap(line - expect).abs() < 1e-6, "segment {i}");
    }
}

/// Clock jumps of 0.5, 0.25 and 0.01 cycles at 1 Hz.
#[test]
fn a_clock_jump_is_chased_not_stepped() {
    let hz = 1.0;
    let x = sine(1000.0, 11 * 48_000, 0.5, SR);
    let jumps = [(96_000, 0.5), (288_000, 0.25), (430_080, 0.01)];
    let moved = |f: usize| jumps.iter().filter(|j| f >= j.0).map(|j| j.1).sum::<f64>();
    let mut c = chorus_with(SR, &ChorusSettings::classic());
    let jumped = run_clocked(&mut c, &x, SEG, line_with(0.0, hz, moved));
    let mut c = chorus_with(SR, &ChorusSettings::classic());
    let steady = run_clocked(&mut c, &x, SEG, line_with(0.0, hz, |_| 0.0));
    let ratio = steps(&jumped) / steps(&steady);
    println!("largest step ratio {ratio}");
    assert!(ratio < 1.5, "step ratio {ratio}");
    let err = jumped.errors();
    for (at, jump) in jumps {
        let first = at / SEG;
        assert!(err[first - 1].abs() < 1e-6, "locked before the jump");
        // A velocity 25 % off the clock's closes the gap in jump / 0.25 cycles.
        let bound = (jump / 0.25 * SR as f64 / hz) as usize / SEG + 2;
        let mut last = f64::MAX;
        let mut locked_after = None;
        for (k, e) in err[first..].iter().enumerate() {
            assert!(e.abs() <= last + 1e-9, "error grew at +{k}");
            last = e.abs();
            if last < 1e-6 {
                locked_after = Some(k);
                break;
            }
        }
        let k = locked_after.expect("never locked");
        println!("jump {jump}: locked after {k} segments (bound {bound})");
        assert!(k <= bound, "jump {jump} took {k} segments, bound {bound}");
    }
}

#[test]
fn the_chase_takes_the_short_way_round() {
    let x = sine(1000.0, 48_000, 0.5, SR);
    let mut c = chorus_with(SR, &ChorusSettings::classic());
    let hz = 1.0;
    let jump = |f: usize| if f >= 9728 { 0.9 } else { 0.0 };
    let run = run_clocked(&mut c, &x, SEG, line_with(0.0, hz, jump));
    let err = run.errors();
    // 0.9 ahead is 0.1 behind: gone in 0.4 cycles; going forward it would take 3.6.
    let first = 9728 / SEG;
    assert!(err[first - 1].abs() < 1e-6);
    assert!(err[first] < 0.0 && err[first] > -0.1, "{}", err[first]);
    assert!(
        err[first + 24000 / SEG].abs() < 1e-6,
        "not locked after 0.5 s"
    );
    // The phase ran slower than the clock while it went back.
    let nominal = hz / SR as f64 * SEG as f64;
    let moved = (run.state[first].0 - run.state[first - 1].0).rem_euclid(1.0);
    assert!((moved / nominal - 0.75).abs() < 1e-6, "{}", moved / nominal);
}

#[test]
fn a_stopped_clock_free_runs() {
    let x = sine(1000.0, 3 * 48_000, 0.5, SR);
    let mut s = ChorusSettings::classic();
    s.rate_hz = 0.5;
    let mut c = chorus_with(SR, &s);
    let run_a = run_clocked(&mut c, &x[..96_000], SEG, line_with(0.2, 1.0, |_| 0.0));
    let before = c.sweep.main_phase();
    let run_b = run_clocked(&mut c, &x[96_000..], SEG, |_| None);
    // The phase continued at the knob's rate from where it was: 1 s at 0.5 Hz.
    let moved = (c.sweep.main_phase() - before).rem_euclid(1.0);
    assert!((moved - 0.5).abs() < 1e-3, "moved {moved}");
    // No step through the change of slope: against the larger steady maximum of the two.
    let mut whole = run_a.wet.0;
    whole.extend(run_b.wet.0);
    let step = largest_step(&whole[..], 4800);
    let mut c = chorus_with(SR, &s);
    let free = run_clocked(&mut c, &x, SEG, |_| None);
    let mut c = chorus_with(SR, &s);
    let locked = run_clocked(&mut c, &x, SEG, line_with(0.2, 1.0, |_| 0.0));
    let steady = steps(&free).max(steps(&locked));
    assert!(step < 1.5 * steady, "step {step}, steady {steady}");
}

#[test]
fn the_fastest_division_locks_at_200_bpm() {
    // 1/16T at 200 BPM: a quarter is 0.3 s, a sixteenth triplet a sixth of it, 20 Hz.
    for hz in [20.0, 40.0] {
        let x = noise(5, 4 * 48_000, 0.5);
        let mut c = chorus_with(SR, &ChorusSettings::classic());
        // Free for 1 s, then a clock 0.3 cycles away: chased in 0.3 / 0.25 = 1.2 cycles.
        let from = 48_000;
        let run = run_clocked(&mut c, &x, SEG, |f| {
            if f < from {
                None
            } else {
                clock(0.3 + hz / SR as f64 * f as f64, hz)
            }
        });
        let err = run
            .state
            .iter()
            .map(|&(p, l)| wrap(l - p))
            .collect::<Vec<_>>();
        // The states start with the clock, at segment `first`.
        let lock = (1.2 / hz * SR as f64) as usize / SEG + 2;
        assert!(err[0].abs() > 1e-3, "{hz} Hz: no jump to chase");
        assert!(err[lock..].iter().all(|e| e.abs() < 1e-6), "{hz} Hz");
    }
}

#[test]
fn above_40_hz_the_phase_never_locks_and_runs_within_the_chase_limits() {
    let hz = 60.0;
    let x = noise(6, 187 * SEG, 0.5);
    let mut c = chorus_with(SR, &ChorusSettings::classic());
    let run = run_clocked(&mut c, &x, SEG, line_with(0.0, hz, |_| 0.0));
    let nominal = 40.0 / SR as f64 * SEG as f64;
    let mut unlocked = 0;
    for (w, e) in run.state.windows(2).zip(run.errors().iter().skip(1)) {
        let moved = (w[1].0 - w[0].0).rem_euclid(1.0) / nominal;
        assert!(
            (0.75 - 1e-6..=1.25 + 1e-6).contains(&moved),
            "moved {moved}"
        );
        unlocked += (e.abs() > 1e-3) as usize;
    }
    assert!(unlocked > run.state.len() / 2, "{unlocked} unlocked");
}

#[test]
fn clocked_splits_agree_within_minus_100_db() {
    for s in [ChorusSettings::classic(), ChorusSettings::ensemble()] {
        let (c0, hz) = (0.123_456_789, 3.7);
        let x = noise(21, 7000, 0.5);
        let render = |cut: usize| {
            let mut c = chorus_with(SR, &s);
            run_clocked(&mut c, &x, cut, line_with(c0, hz, |_| 0.0)).wet
        };
        let whole = render(7000);
        let peak = whole.0.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        for cut in [1, 15, 16, 17, 64, 700] {
            let split = render(cut);
            let diff = whole
                .0
                .iter()
                .zip(&split.0)
                .chain(whole.1.iter().zip(&split.1))
                .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
            let rel = 20.0 * (diff.max(1e-30) / peak).log10();
            println!(
                "cut {cut}: {rel:.1} dB, bit-exact {}",
                bits_equal(&whole.0, &split.0)
            );
            assert!(rel < -100.0, "cut {cut}: {rel} dB");
        }
    }
}

#[test]
fn a_clock_moves_the_piano_voicing_like_any_other() {
    let x = noise(3, 5000, 0.5);
    let s = ChorusSettings::electric_piano();
    let mut free = chorus_with(SR, &s);
    let a = run_clocked(&mut free, &x, SEG, |_| None);
    let mut c = chorus_with(SR, &s);
    let b = run_clocked(&mut c, &x, SEG, |f| clock(0.77 * f as f64, 25.0));
    assert!(!bits_equal(&a.wet.0, &b.wet.0) && !bits_equal(&a.wet.1, &b.wet.1));
}

#[test]
fn the_shimmer_ignores_the_clock() {
    // At depth 0 only the shimmer moves the delay.
    let mut s = ChorusSettings::ensemble();
    s.depth_ms = 0.0;
    let x = noise(4, 9000, 0.5);
    let mut free = chorus_with(SR, &s);
    let a = run_clocked(&mut free, &x, SEG, |_| None);
    let mut c = chorus_with(SR, &s);
    let b = run_clocked(&mut c, &x, SEG, |f| clock(0.31 * f as f64 % 1.0, 7.0));
    assert!(bits_equal(&a.wet.0, &b.wet.0) && bits_equal(&a.wet.1, &b.wet.1));
}

#[test]
fn a_clock_changing_every_block_allocates_nothing() {
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let mut c = chorus_with(SR, &ChorusSettings::ensemble());
    let x = noise(8, 256, 0.5);
    let (mut wl, mut wr) = (vec![0.0; 256], vec![0.0; 256]);
    let before = events();
    for n in 0..200 {
        c.set_clock(clock(0.37 * n as f64, 0.5 + n as f64 * 0.3));
        c.render_wet(&x, &x, &mut wl, &mut wr);
    }
    c.set_clock(None);
    c.advance(100_000);
    assert_eq!(events(), before);
}

/// The distance to the next cell read counts down by frame, restarts at a full cell and holds
/// across calls, so a caller can cut where the cells start.
#[test]
fn the_cell_boundary_accessor_counts_down_and_wraps() {
    let mut c = chorus_with(SR, &ChorusSettings::classic());
    assert_eq!(c.frames_to_next_cell(), CELL);
    let (mut l, mut r) = (vec![0.0f32; 1], vec![0.0f32; 1]);
    for n in 1..=3 * CELL {
        c.process_stereo(&mut l, &mut r, 1.0);
        assert_eq!(c.frames_to_next_cell(), CELL - n % CELL, "after {n} frames");
    }
    let (mut l, mut r) = (vec![0.0f32; 5], vec![0.0f32; 5]);
    c.process_stereo(&mut l, &mut r, 1.0);
    assert_eq!(c.frames_to_next_cell(), CELL - 5);
}
