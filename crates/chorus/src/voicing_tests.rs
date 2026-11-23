//! The split into begin / wet / mix, the voicings with N taps, the depth glide.

use super::tests::{bits_equal, chorus_with, db, noise, power, sine, SR};
use super::*;

const CUTS: [usize; 6] = [1, 15, 16, 17, 64, 700];

/// The wet alone of `l`/`r`, rendered in blocks of 256.
fn wet_of(c: &mut Chorus, l: &[f32], r: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let (mut wl, mut wr) = (vec![0.0; l.len()], vec![0.0; l.len()]);
    for (((l, r), wl), wr) in l
        .chunks(256)
        .zip(r.chunks(256))
        .zip(wl.chunks_mut(256))
        .zip(wr.chunks_mut(256))
    {
        c.render_wet(l, r, wl, wr);
    }
    (wl, wr)
}

/// Mix 0.5 for 2000 frames, 0 for 1500 (the ramp, then well over 20 ms at rest), 0.8 for 3000.
const SCHEDULE: [(f32, usize); 3] = [(0.5, 2000), (0.0, 1500), (0.8, 3000)];

/// Runs the schedule over noise through `process_stereo` in blocks of `cut` frames, or, with
/// no cut, through the four steps called once per segment.
fn run_schedule(settings: &ChorusSettings, cut: Option<usize>) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (noise(41, 6500, 0.5), noise(42, 6500, 0.5));
    let mut c = chorus_with(SR, settings);
    let mut at = 0;
    for (mix, len) in SCHEDULE {
        let (sl, sr) = (&mut l[at..at + len], &mut r[at..at + len]);
        match cut {
            Some(cut) => {
                for (bl, br) in sl.chunks_mut(cut).zip(sr.chunks_mut(cut)) {
                    c.process_stereo(bl, br, mix);
                }
            }
            None => {
                let (mut wl, mut wr) = (vec![0.0; len], vec![0.0; len]);
                if c.begin(mix) {
                    c.skip_wet(sl, sr);
                } else {
                    c.render_wet(sl, sr, &mut wl, &mut wr);
                    c.mix(sl, sr, &wl, &wr);
                }
            }
        }
        at += len;
    }
    (l, r)
}

fn every_voicing() -> [ChorusSettings; 4] {
    [
        ChorusSettings::electric_piano(),
        ChorusSettings::classic(),
        ChorusSettings::wide(),
        ChorusSettings::ensemble(),
    ]
}

#[test]
fn process_stereo_equals_begin_render_mix() {
    for s in every_voicing() {
        let (rl, rr) = run_schedule(&s, None);
        for cut in CUTS {
            let (l, r) = run_schedule(&s, Some(cut));
            assert!(
                bits_equal(&l, &rl) && bits_equal(&r, &rr),
                "cut {cut}, {s:?}"
            );
        }
    }
}

#[test]
fn every_new_voicing_gives_the_same_bits_under_any_block_cut() {
    for s in every_voicing() {
        let whole = run_schedule(&s, Some(6500));
        for cut in CUTS {
            let (l, r) = run_schedule(&s, Some(cut));
            assert!(
                bits_equal(&l, &whole.0) && bits_equal(&r, &whole.1),
                "cut {cut}"
            );
        }
    }
}

#[test]
fn every_voicing_allocates_nothing_after_new() {
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    for s in every_voicing() {
        let mut c = Chorus::new(SR);
        let (mut l, mut r) = (noise(11, 512, 0.5), noise(12, 512, 0.5));
        let (mut wl, mut wr) = (vec![0.0; 512], vec![0.0; 512]);
        let before = events();
        c.set(&s);
        for mix in [0.0, 0.5, 1.0, 0.0, f32::NAN] {
            c.process_stereo(&mut l, &mut r, mix);
        }
        let mut deeper = s;
        deeper.depth_ms = 3.0;
        c.set(&deeper);
        c.render_wet(&l, &r, &mut wl, &mut wr);
        c.skip_wet(&l, &r);
        c.mix(&mut l, &mut r, &wl, &wr);
        c.advance(100_000);
        c.reset();
        assert_eq!(events(), before);
    }
}

/// Zero crossings (going up) of a sine's wet, as the pitch in cents over each stretch of
/// `SPAN` periods (one period alone is too coarse for a fraction of a cent).
const SPAN: usize = 4;

pub(super) fn cents(y: &[f32], from: usize, hz: f32) -> Vec<f32> {
    let crossings: Vec<f32> = (from..y.len() - 1)
        .filter(|&n| y[n] < 0.0 && y[n + 1] >= 0.0)
        .map(|n| n as f32 + -y[n] / (y[n + 1] - y[n]))
        .collect();
    crossings
        .windows(SPAN + 1)
        .map(|w| 1200.0 * (SR * SPAN as f32 / (w[SPAN] - w[0]) / hz).log2())
        .collect()
}

pub(super) fn peak(v: &[f32]) -> f32 {
    v.iter().fold(0.0, |m, x| m.max(x.abs()))
}

#[test]
fn classic_peaks_at_5_2_cents_at_its_default() {
    let x = sine(1000.0, 144_000, 0.5, SR);
    let mut c = chorus_with(SR, &ChorusSettings::classic());
    let (wl, wr) = wet_of(&mut c, &x, &x);
    for y in [wl, wr] {
        let p = peak(&cents(&y, 4800, 1000.0));
        assert!((p - 5.2).abs() < 0.3, "peak {p} cents");
    }
}

#[test]
fn wide_keeps_half_its_wet_in_mono() {
    let (l, r) = (noise(51, 48_000, 0.5), noise(52, 48_000, 0.5));
    let mono_wet = |g: f32| {
        let mut s = ChorusSettings::wide();
        s.voicing.cross_feed = g;
        let (wl, wr) = wet_of(&mut chorus_with(SR, &s), &l, &r);
        wl.iter().zip(&wr).map(|(a, b)| a + b).collect::<Vec<f32>>()
    };
    let half: Vec<f32> = mono_wet(0.0).iter().map(|v| v * 0.5).collect();
    let wide = mono_wet(WIDE_CROSS_FEED);
    let diff = db(power(&wide), power(&half));
    assert!(diff.abs() < 0.1, "{diff} dB");
    assert!(power(&wide) > 0.0);
}

#[test]
fn a_two_tap_voicing_sums_its_taps() {
    let mut s = ChorusSettings {
        depth_ms: 0.0,
        base_delay_ms: 7.0,
        ..ChorusSettings::default()
    };
    s.voicing.tap_count = 2;
    s.voicing.taps[1].offset_ms = 2.0;
    let mut x = vec![0.0; 3600];
    x[1000] = 1.0;
    let (wl, wr) = wet_of(&mut chorus_with(SR, &s), &x, &x);
    let w = 0.5f32.sqrt();
    for y in [wl, wr] {
        assert!((y[1000 + 336] - w).abs() < 1e-4 && (y[1000 + 432] - w).abs() < 1e-4);
        let others: f32 = y
            .iter()
            .enumerate()
            .filter(|(n, _)| *n != 1336 && *n != 1432)
            .map(|(_, v)| v.abs())
            .sum();
        assert!(others < 1e-3, "{others}");
    }
}

/// A 1 kHz sine through Classic, the depth set to `to` after `at` frames.
fn depth_run(from: f32, to: f32, at: usize) -> Vec<f32> {
    let x = sine(1000.0, 72_000, 0.5, SR);
    let mut s = ChorusSettings::classic();
    s.depth_ms = from;
    let mut c = chorus_with(SR, &s);
    let (mut wl, mut wr) = (vec![0.0; x.len()], vec![0.0; x.len()]);
    for (i, b) in (0..x.len()).step_by(480).enumerate() {
        if b == at {
            s.depth_ms = to;
            c.set(&s);
        }
        let e = b + 480;
        c.render_wet(&x[b..e], &x[b..e], &mut wl[b..e], &mut wr[b..e]);
        let _ = i;
    }
    wl
}

pub(super) fn largest_step(y: &[f32], from: usize) -> f32 {
    y[from..]
        .windows(2)
        .fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

#[test]
fn a_depth_jump_glides() {
    // The triangle peaks at 0.5 s (0.5 Hz): the worst moment for a jump to 3 ms.
    let steady = largest_step(&depth_run(3.0, 3.0, usize::MAX), 4800);
    let jumped = largest_step(&depth_run(0.0, 3.0, 24_000), 4800);
    assert!(jumped < steady * 1.5, "jumped {jumped}, steady {steady}");
}

#[test]
fn a_depth_set_before_audio_snaps() {
    let (l, r) = (noise(61, 8000, 0.5), noise(62, 8000, 0.5));
    let mut deep = ChorusSettings::classic();
    deep.depth_ms = 3.0;
    let mut shallow = deep;
    shallow.depth_ms = 0.0;
    let mut a = chorus_with(SR, &deep);
    let mut b = chorus_with(SR, &shallow);
    b.set(&deep);
    let mut c = chorus_with(SR, &shallow);
    let (wa, _) = wet_of(&mut a, &l, &r);
    let (wb, _) = wet_of(&mut b, &l, &r);
    assert!(bits_equal(&wa, &wb), "set before audio did not snap");
    // Set after audio began, the same depth glides and so differs.
    wet_of(&mut c, &l[..480], &r[..480]);
    c.set(&deep);
    let (wc, _) = wet_of(&mut c, &l[480..], &r[480..]);
    let (wa2, _) = wet_of(&mut chorus_with(SR, &deep), &l, &r);
    assert!(!bits_equal(&wc, &wa2[480..]));
}

#[test]
fn a_rate_jump_across_2_hz_does_not_swing_the_pitch() {
    let x = sine(1000.0, 288_000, 0.5, SR);
    let mut full = ChorusSettings::classic();
    full.depth_ms = 3.0;
    full.rate_hz = 2.0;
    let steady_wet = wet_of(&mut chorus_with(SR, &full), &x, &x).0;
    let (steady, steady_step) = (
        peak(&cents(&steady_wet, 4800, 1000.0)),
        largest_step(&steady_wet, 4800),
    );
    // 1 Hz, 2.25 to 3 turns in at the jump (a quarter turn apart); 8 Hz after it.
    for jump in [108_000, 120_000, 132_000, 144_000] {
        full.rate_hz = 1.0;
        let mut c = chorus_with(SR, &full);
        let mut wet = vec![0.0; jump + 48_000];
        let mut scratch = vec![0.0; wet.len()];
        for (i, at) in [0, jump].into_iter().enumerate() {
            let end = if i == 0 { jump } else { wet.len() };
            full.rate_hz = if i == 0 { 1.0 } else { 8.0 };
            c.set(&full);
            c.render_wet(
                &x[at..end],
                &x[at..end],
                &mut wet[at..end],
                &mut scratch[..end - at],
            );
        }
        let step = largest_step(&wet[jump - 100..], 0);
        assert!(
            step <= steady_step * 1.5,
            "jump {jump}: step {step}, steady {steady_step}"
        );
        let swung = peak(&cents(&wet[..jump + 48_000], jump + 1920, 1000.0));
        assert!(
            swung <= steady * 1.1,
            "jump {jump}: swung {swung} cents, steady 2 Hz {steady}"
        );
    }
}
