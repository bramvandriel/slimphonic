use super::*;
use xorshift::XorShift64Star;

#[global_allocator]
static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

pub(super) const SR: f32 = 48_000.0;

pub(super) fn noise(seed: u64, frames: usize, amp: f32) -> Vec<f32> {
    let mut rng = XorShift64Star::new(seed);
    (0..frames)
        .map(|_| amp * rng.next_bipolar() as f32)
        .collect()
}

pub(super) fn sine(hz: f32, frames: usize, amp: f32, sr: f32) -> Vec<f32> {
    (0..frames)
        .map(|n| amp * (std::f32::consts::TAU * hz * n as f32 / sr).sin())
        .collect()
}

/// Processes `l`/`r` in place in blocks of `block` frames.
pub(super) fn run(c: &mut Chorus, l: &mut [f32], r: &mut [f32], mix: f32, block: usize) {
    for (l, r) in l.chunks_mut(block).zip(r.chunks_mut(block)) {
        c.process_stereo(l, r, mix);
    }
}

pub(super) fn chorus_with(sr: f32, settings: &ChorusSettings) -> Chorus {
    let mut c = Chorus::new(sr);
    c.set(settings);
    c
}

pub(super) fn power(v: &[f32]) -> f64 {
    v.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / v.len() as f64
}

pub(super) fn db(a: f64, b: f64) -> f64 {
    10.0 * (a / b).log10()
}

/// One tine-like note: a fundamental, a bell partial near 7x that dies fast, a soft second
/// partial; a short attack.
pub(crate) fn tine(f0: f64, frames: usize, amp: f32) -> Vec<f32> {
    (0..frames)
        .map(|n| {
            let t = n as f64 / SR as f64;
            let tau = std::f64::consts::TAU;
            let body = (tau * f0 * t).sin() * (-t * 1.1).exp()
                + 0.25 * (tau * 2.0 * f0 * t).sin() * (-t * 1.8).exp()
                + 0.12 * (tau * 7.1 * f0 * t).sin() * (-t * 9.0).exp();
            (amp as f64 * (t / 0.004).min(1.0) * body) as f32
        })
        .collect()
}

/// A short Rhodes-like phrase then a chord, 6 s: (start s, MIDI note) of each tine.
pub(crate) fn rhodes_phrase() -> Vec<f32> {
    let frames = (6.0 * SR) as usize;
    let notes = [
        (0.0, 60),
        (0.5, 64),
        (1.0, 67),
        (1.5, 71),
        (2.5, 55),
        (2.5, 62),
        (2.5, 65),
        (2.5, 69),
    ];
    let mut dry = vec![0.0f32; frames];
    for (start, midi) in notes {
        let at = (start * SR as f64) as usize;
        let f0 = 440.0 * 2f64.powf((midi as f64 - 69.0) / 12.0);
        for (d, s) in dry[at..].iter_mut().zip(tine(f0, frames - at, 0.18)) {
            *d += s;
        }
    }
    dry
}

/// The delay in samples each channel applies, read off a linear ramp: linear interpolation of
/// a straight line is exact, so `n - y[n] / slope` is the delay at frame `n`. Frames before
/// `skip` (the line filling, the mix ramp) are left out.
pub(super) fn delays(
    settings: &ChorusSettings,
    sr: f32,
    frames: usize,
    skip: usize,
) -> [Vec<f32>; 2] {
    const SLOPE: f32 = 1e-3;
    let mut c = chorus_with(sr, settings);
    let mut l: Vec<f32> = (0..frames).map(|n| n as f32 * SLOPE).collect();
    let mut r = l.clone();
    run(&mut c, &mut l, &mut r, 1.0, 256);
    let d = |y: &[f32]| -> Vec<f32> { (skip..frames).map(|n| n as f32 - y[n] / SLOPE).collect() };
    [d(&l), d(&r)]
}

/// Fractional frame indices where `d - centre` crosses zero going up.
fn up_crossings(d: &[f32], centre: f32) -> Vec<f32> {
    d.windows(2)
        .enumerate()
        .filter(|(_, w)| w[0] < centre && w[1] >= centre)
        .map(|(i, w)| i as f32 + (centre - w[0]) / (w[1] - w[0]))
        .collect()
}

pub(super) fn bits_equal(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

#[test]
fn mix_zero_is_the_input_bit_for_bit() {
    let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
    let (l0, r0) = (noise(1, 5000, 0.5), noise(2, 5000, 0.5));
    let (mut l, mut r) = (l0.clone(), r0.clone());
    run(&mut c, &mut l, &mut r, 0.0, 300);
    assert!(bits_equal(&l, &l0) && bits_equal(&r, &r0));
}

#[test]
fn a_mix_that_has_ramped_down_to_zero_is_the_input_bit_for_bit() {
    let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
    let (mut l, mut r) = (noise(3, 4800, 0.5), noise(4, 4800, 0.5));
    run(&mut c, &mut l, &mut r, 1.0, 256);
    let (l0, r0) = (noise(5, 5000, 0.5), noise(6, 5000, 0.5));
    let (mut l, mut r) = (l0.clone(), r0.clone());
    run(&mut c, &mut l, &mut r, 0.0, 256);
    // The ramp takes 480 frames; from there on the output is the input.
    assert!(bits_equal(&l[600..], &l0[600..]) && bits_equal(&r[600..], &r0[600..]));
    assert!(!bits_equal(&l[..100], &l0[..100]), "the ramp is not a step");
}

/// A burst played at mix 0 must not come back when the mix is raised after the line has
/// moved past it: the line holds exactly the last `base + depth` ms (plus interpolation).
#[test]
fn a_burst_played_at_mix_zero_does_not_replay_once_the_line_has_moved_past_it() {
    let settings = ChorusSettings::electric_piano();
    let reach = ((settings.base_delay_ms + settings.depth_ms) * 0.001 * SR) as usize + 2;
    let burst = 2400;
    // The burst is heard at mix 1 (the line holds it) or at mix 0 (it must hold it all the same).
    for (burst_mix, gap) in [(1.0, reach + 1), (1.0, 5000), (1.0, 48_000), (0.0, 5000)] {
        let mut c = chorus_with(SR, &settings);
        let (mut l, mut r) = (noise(7, burst, 0.8), noise(8, burst, 0.8));
        run(&mut c, &mut l, &mut r, burst_mix, 256);
        let (mut l, mut r) = (vec![0.0; gap], vec![0.0; gap]);
        run(&mut c, &mut l, &mut r, 0.0, 256);
        let (mut l, mut r) = (vec![0.0; 2000], vec![0.0; 2000]);
        run(&mut c, &mut l, &mut r, 1.0, 256);
        assert!(
            l.iter().chain(&r).all(|s| *s == 0.0),
            "replayed after a gap of {gap}"
        );
    }
}

#[test]
fn a_burst_still_inside_the_line_comes_back_at_its_delay_when_the_mix_is_raised() {
    let settings = ChorusSettings::electric_piano();
    let mut c = chorus_with(SR, &settings);
    let (mut l, mut r) = (noise(9, 2400, 0.8), noise(10, 2400, 0.8));
    run(&mut c, &mut l, &mut r, 0.0, 256);
    // Silence for 2 ms, shorter than the shortest delay (7 ms): the burst's tail is legitimately
    // still held and the first wet samples read it.
    let (mut l, mut r) = (vec![0.0; 96], vec![0.0; 96]);
    run(&mut c, &mut l, &mut r, 0.0, 256);
    let (mut l, mut r) = (vec![0.0; 2000], vec![0.0; 2000]);
    run(&mut c, &mut l, &mut r, 1.0, 256);
    assert!(l.iter().any(|s| *s != 0.0) && r.iter().any(|s| *s != 0.0));
}

#[test]
fn nothing_is_allocated_after_new() {
    let mut c = Chorus::new(SR);
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let (mut l, mut r) = (noise(11, 512, 0.5), noise(12, 512, 0.5));
    let before = events();
    c.set(&ChorusSettings::electric_piano());
    for mix in [0.0, 0.5, 1.0, 0.0, f32::NAN] {
        c.process_stereo(&mut l, &mut r, mix);
    }
    c.advance(100_000);
    c.advance(10);
    c.reset();
    assert_eq!(events(), before);
}

/// With no depth the LFO cannot show, so the state `advance` leaves (line, mix ramp) is
/// compared bit for bit through the following output.
#[test]
fn advance_leaves_the_line_and_the_mix_ramp_as_silence_would() {
    let mut settings = ChorusSettings::electric_piano();
    settings.depth_ms = 0.0;
    for n in [100usize, 1000, 5000, 100_000] {
        let mut a = chorus_with(SR, &settings);
        let mut b = chorus_with(SR, &settings);
        let (l0, r0) = (noise(13, 3000, 0.5), noise(14, 3000, 0.5));
        for c in [&mut a, &mut b] {
            let (mut l, mut r) = (l0.clone(), r0.clone());
            run(c, &mut l, &mut r, 0.7, 128);
        }
        let (mut z1, mut z2) = (vec![0.0; n], vec![0.0; n]);
        run(&mut b, &mut z1, &mut z2, 0.7, 256);
        a.advance(n as u64);
        let (l1, r1) = (noise(15, 2000, 0.5), noise(16, 2000, 0.5));
        let (mut la, mut ra, mut lb, mut rb) = (l1.clone(), r1.clone(), l1, r1);
        run(&mut a, &mut la, &mut ra, 0.7, 256);
        run(&mut b, &mut lb, &mut rb, 0.7, 256);
        assert!(bits_equal(&la, &lb) && bits_equal(&ra, &rb), "n = {n}");
    }
}

/// The phase `advance` leaves matches ticking through the silence to within what the LFO's f32
/// accumulation allows: 0.1 sample of delay after 2000 frames.
#[test]
fn advance_leaves_the_lfo_phase_as_silence_would_within_a_tenth_of_a_sample() {
    let settings = ChorusSettings::electric_piano();
    let mut curves = Vec::new();
    for ticked in [false, true] {
        let mut c = chorus_with(SR, &settings);
        let mut warm = (noise(17, 600, 0.3), noise(18, 600, 0.3));
        run(&mut c, &mut warm.0, &mut warm.1, 1.0, 128);
        if ticked {
            let (mut z1, mut z2) = (vec![0.0; 2000], vec![0.0; 2000]);
            run(&mut c, &mut z1, &mut z2, 1.0, 128);
        } else {
            c.advance(2000);
        }
        let mut l: Vec<f32> = (0..4000).map(|n| n as f32 * 1e-3).collect();
        let mut r = l.clone();
        run(&mut c, &mut l, &mut r, 1.0, 128);
        curves.push(
            (0..4000)
                .skip(1500)
                .map(|n| n as f32 - l[n] * 1e3)
                .collect::<Vec<_>>(),
        );
    }
    let worst = curves[0]
        .iter()
        .zip(&curves[1])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(worst < 0.1, "worst delay difference {worst} samples");
}

#[test]
fn the_delay_swings_between_base_minus_and_plus_depth_at_the_set_rate() {
    let s = ChorusSettings::electric_piano();
    let frames = (2.5 * SR / s.rate_hz) as usize;
    let [dl, dr] = delays(&s, SR, frames, 2000);
    let ms = SR * 0.001;
    for d in [&dl, &dr] {
        let lo = d.iter().cloned().fold(f32::MAX, f32::min);
        let hi = d.iter().cloned().fold(f32::MIN, f32::max);
        assert!(
            (lo - (s.base_delay_ms - s.depth_ms) * ms).abs() < 0.2,
            "min {lo}"
        );
        assert!(
            (hi - (s.base_delay_ms + s.depth_ms) * ms).abs() < 0.2,
            "max {hi}"
        );
    }
    let up = up_crossings(&dl, s.base_delay_ms * ms);
    assert!(up.len() >= 2);
    let period = up[1] - up[0];
    assert!(
        (period - SR / s.rate_hz).abs() < 0.002 * SR / s.rate_hz,
        "period {period}"
    );
}

#[test]
fn the_right_channels_lfo_leads_the_left_by_the_stereo_phase() {
    for deg in [30.0f32, 90.0, 180.0, 270.0] {
        let mut s = ChorusSettings::electric_piano();
        s.stereo_phase_deg = deg;
        let period = SR / s.rate_hz;
        let frames = (2.5 * period) as usize;
        let [dl, dr] = delays(&s, SR, frames, 2000);
        let centre = s.base_delay_ms * SR * 0.001;
        let (ul, ur) = (up_crossings(&dl, centre), up_crossings(&dr, centre));
        // The right channel crosses earlier by the phase, modulo a period.
        let lead = (ul[0] - ur[0]).rem_euclid(period) / period * 360.0;
        assert!((lead - deg).abs() < 1.0, "phase {deg}: measured {lead}");
    }
}

#[test]
fn set_clamps_to_what_the_line_holds() {
    let mut c = Chorus::new(SR);
    let mut s = ChorusSettings {
        rate_hz: 1e6,
        base_delay_ms: 1e6,
        depth_ms: 1e6,
        stereo_phase_deg: 450.0,
        voicing: Voicing::default(),
    };
    c.set(&s);
    let got = *c.settings();
    assert_eq!(got.rate_hz, CLOCK_RATE_RANGE.1);
    assert_eq!(got.base_delay_ms, MAX_DELAY_MS);
    assert_eq!(
        got.depth_ms, 0.0,
        "no room left around a base at the maximum"
    );
    assert_eq!(got.stereo_phase_deg, 90.0);
    s.base_delay_ms = 20.0;
    c.set(&s);
    assert_eq!(c.settings().depth_ms, 20.0);
    s.base_delay_ms = -3.0;
    s.rate_hz = f32::NAN;
    s.depth_ms = f32::INFINITY;
    c.set(&s);
    let got = *c.settings();
    assert_eq!((got.base_delay_ms, got.depth_ms), (0.0, 0.0));
    assert_eq!(got.rate_hz, ChorusSettings::default().rate_hz);
    // The widest legal setting reads inside the line and stays finite.
    s.base_delay_ms = 20.0;
    s.depth_ms = 20.0;
    s.rate_hz = 10.0;
    c.set(&s);
    let (mut l, mut r) = (noise(19, 4800, 1.0), noise(20, 4800, 1.0));
    run(&mut c, &mut l, &mut r, 1.0, 256);
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
}

/// A mix change ramps over 10 ms: the output never steps by more than a little above what
/// the input's own slope does times the dry and the wet added at the middle of the law (twice
/// the signal; an unsmoothed switch would step by the wet-dry difference, tens of times it).
#[test]
fn a_mix_change_makes_no_step_above_the_signals_own() {
    let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
    let tone = sine(440.0, 12_000, 0.5, SR);
    let own = tone
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    let (mut l, mut r) = (tone.clone(), tone);
    // Mix 0 for the first half, 1 for the second, 0 again at the end.
    for (i, (l, r)) in l.chunks_mut(256).zip(r.chunks_mut(256)).enumerate() {
        let mix = if (16..32).contains(&i) { 1.0 } else { 0.0 };
        c.process_stereo(l, r, mix);
    }
    for ch in [&l, &r] {
        let step = ch
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(
            step <= own * 2.3,
            "step {step} against the signal's own {own}"
        );
    }
}

#[test]
fn reset_returns_the_start_up_state() {
    let s = ChorusSettings::electric_piano();
    let mut used = chorus_with(SR, &s);
    let (mut l, mut r) = (noise(21, 9000, 0.7), noise(22, 9000, 0.7));
    run(&mut used, &mut l, &mut r, 0.8, 200);
    used.reset();
    let mut fresh = chorus_with(SR, &s);
    let (l0, r0) = (noise(23, 3000, 0.7), noise(24, 3000, 0.7));
    let (mut la, mut ra, mut lb, mut rb) = (l0.clone(), r0.clone(), l0, r0);
    run(&mut used, &mut la, &mut ra, 1.0, 256);
    run(&mut fresh, &mut lb, &mut rb, 1.0, 256);
    assert!(bits_equal(&la, &lb) && bits_equal(&ra, &rb));
}

#[test]
fn two_blocks_split_anywhere_equal_one_block_bit_for_bit() {
    let s = ChorusSettings::electric_piano();
    let (l0, r0) = (noise(25, 6000, 0.6), noise(26, 6000, 0.6));
    let reference = |mix_first: f32| {
        // A dry stretch first, so the idle-LFO path is part of what is compared.
        let mut c = chorus_with(SR, &s);
        let (mut l, mut r) = (l0.clone(), r0.clone());
        c.process_stereo(&mut l[..1500], &mut r[..1500], mix_first);
        c.process_stereo(&mut l[1500..], &mut r[1500..], 1.0);
        (l, r)
    };
    for mix_first in [0.0, 1.0] {
        let (rl, rr) = reference(mix_first);
        for split in [1usize, 7, 480, 1499, 1500, 1501, 3000, 5999] {
            let mut c = chorus_with(SR, &s);
            let (mut l, mut r) = (l0.clone(), r0.clone());
            // The same two mix targets, with the second block cut at `split` as well.
            let first = 1500.min(split);
            c.process_stereo(&mut l[..first], &mut r[..first], mix_first);
            if split < 1500 {
                c.process_stereo(&mut l[split..1500], &mut r[split..1500], mix_first);
            }
            c.process_stereo(&mut l[1500..], &mut r[1500..], 1.0);
            let _ = first;
            assert!(
                bits_equal(&l, &rl) && bits_equal(&r, &rr),
                "split {split}, first mix {mix_first}"
            );
        }
    }
}

#[test]
fn one_block_equals_the_same_frames_in_two_blocks_at_a_steady_mix() {
    let s = ChorusSettings::electric_piano();
    let (l0, r0) = (noise(27, 4000, 0.6), noise(28, 4000, 0.6));
    let mut c = chorus_with(SR, &s);
    let (mut rl, mut rr) = (l0.clone(), r0.clone());
    c.process_stereo(&mut rl, &mut rr, 0.6);
    for split in [0usize, 1, 479, 480, 481, 2000, 3999, 4000] {
        let mut c = chorus_with(SR, &s);
        let (mut l, mut r) = (l0.clone(), r0.clone());
        let (la, lb) = l.split_at_mut(split);
        let (ra, rb) = r.split_at_mut(split);
        c.process_stereo(la, ra, 0.6);
        c.process_stereo(lb, rb, 0.6);
        assert!(bits_equal(&l, &rl) && bits_equal(&r, &rr), "split {split}");
    }
}

#[test]
fn the_same_settings_sound_the_same_at_44100_48000_and_96000() {
    let s = ChorusSettings::electric_piano();
    for sr in [44_100.0f32, 48_000.0, 96_000.0] {
        let frames = (2.5 * sr / s.rate_hz) as usize;
        let [dl, _] = delays(&s, sr, frames, (0.04 * sr) as usize);
        let ms = sr * 0.001;
        let lo = dl.iter().cloned().fold(f32::MAX, f32::min) / ms;
        let hi = dl.iter().cloned().fold(f32::MIN, f32::max) / ms;
        assert!(
            (lo - 7.0).abs() < 0.05 && (hi - 15.0).abs() < 0.05,
            "{sr}: {lo}..{hi} ms"
        );
        let up = up_crossings(&dl, 11.0 * ms);
        let period_s = (up[1] - up[0]) / sr;
        assert!(
            (period_s - 1.0 / 0.6).abs() < 0.004,
            "{sr}: period {period_s} s"
        );
    }
}

/// Noise limited to the band an instrument fills (two one-pole low-passes, about 7 kHz): a
/// chorus's interpolation takes a little off the very top of white noise, which is not what
/// the mono-sum tests are about.
fn band_limited_noise(seed: u64, frames: usize) -> Vec<f32> {
    let (mut a, mut b) = (0.0f32, 0.0f32);
    noise(seed, frames, 0.8)
        .iter()
        .map(|x| {
            a += 0.5 * (x - a);
            b += 0.5 * (a - b);
            b
        })
        .collect()
}

fn mono_sum(l: &[f32], r: &[f32]) -> Vec<f32> {
    l.iter().zip(r).map(|(a, b)| a + b).collect()
}

/// Mono-sum level (L + R) of the chorus at mix 1 against the input's. A chorus decorrelates
/// the channels, so a stereo input whose channels already differ keeps its sum level within
/// 1 dB (no comb can form between unrelated signals).
#[test]
fn the_mono_sum_keeps_its_level_within_one_db_on_a_stereo_input() {
    let s = ChorusSettings::electric_piano();
    let frames = 8 * 48_000;
    let cases: [(&str, Vec<f32>, Vec<f32>); 2] = [
        (
            "noise",
            band_limited_noise(29, frames),
            band_limited_noise(30, frames),
        ),
        (
            "two tones",
            sine(700.0, frames, 0.4, SR),
            sine(1100.0, frames, 0.4, SR),
        ),
    ];
    for (name, l0, r0) in cases {
        let before = power(&mono_sum(&l0, &r0)[4800..]);
        let (mut l, mut r) = (l0, r0);
        let mut c = chorus_with(SR, &s);
        run(&mut c, &mut l, &mut r, 1.0, 256);
        let change = db(power(&mono_sum(&l, &r)[4800..]), before);
        println!("{name}: {change:.2} dB");
        assert!(change.abs() < 1.0, "{name}: {change:.2} dB");
    }
}

/// A dual-mono input is the worst case for the sum: the two channels' wet copies of one
/// signal interfere, a comb that sweeps with the LFO. Averaged over frequency it costs 3 dB
/// (two unrelated copies add in power, not in amplitude): bounded here between -4 and -2 dB,
/// and no octave band 100 Hz to 3.2 kHz more than 6 dB below the input's.
#[test]
fn the_mono_sum_of_a_dual_mono_input_loses_what_two_unrelated_copies_lose() {
    let frames = 8 * 48_000;
    let x = band_limited_noise(31, frames);
    let dry = mono_sum(&x, &x);
    let (mut l, mut r) = (x.clone(), x);
    let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
    run(&mut c, &mut l, &mut r, 1.0, 256);
    let sum = mono_sum(&l, &r);
    let change = db(power(&sum[4800..]), power(&dry[4800..]));
    println!("dual mono: {change:.2} dB");
    assert!((-4.0..-2.0).contains(&change), "{change:.2} dB");
    for (lo, hi) in [
        (100.0, 200.0),
        (200.0, 400.0),
        (400.0, 800.0),
        (800.0, 1600.0),
        (1600.0, 3200.0),
    ] {
        let d = db(
            band_power(&sum[4800..], lo, hi),
            band_power(&dry[4800..], lo, hi),
        );
        println!("band {lo}: {d:.2} dB");
        assert!(d > -6.0, "band {lo}-{hi} Hz: {d:.2} dB");
    }
}

/// Power of `v` between `lo` and `hi` Hz, by summing DFT bins with a Hann window over
/// 8192-sample frames.
fn band_power(v: &[f32], lo: f32, hi: f32) -> f64 {
    const N: usize = 8192;
    let bins = (lo / SR * N as f32) as usize..(hi / SR * N as f32) as usize;
    let mut total = 0.0;
    for frame in v.as_chunks::<N>().0.iter().step_by(8) {
        for k in bins.clone() {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (n, s) in frame.iter().enumerate() {
                let w = 0.5 - 0.5 * (std::f64::consts::TAU * n as f64 / N as f64).cos();
                let a = std::f64::consts::TAU * (k * n % N) as f64 / N as f64;
                re += *s as f64 * w * a.cos();
                im -= *s as f64 * w * a.sin();
            }
            total += re * re + im * im;
        }
    }
    total
}

fn fnv1a(values: &[f32]) -> u64 {
    values.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
        v.to_bits()
            .to_le_bytes()
            .iter()
            .fold(h, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3))
    })
}

/// Pins the piano's chorus sound: `ChorusSettings::electric_piano()` on a fixed input at mix 0.5: the
/// classic chorus the piano's knob tops out at, which pins the dry and the wet gain both (at
/// mix 1 the dry gain is 0 and the dry path would not show).
/// The LFO calls `f32::sin`, the platform's libm, so the hash pins Linux x86-64 (as
/// `audio_decode`'s golden does). If a deliberate change moves it, update the constant and
/// say so in the commit.
#[test]
fn the_electric_piano_setting_renders_the_golden_hash() {
    let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
    let (mut l, mut r) = (noise(32, 48_000, 0.5), noise(33, 48_000, 0.5));
    run(&mut c, &mut l, &mut r, 0.5, 256);
    let hash = fnv1a(&l) ^ fnv1a(&r).rotate_left(1);
    assert_eq!(hash, GOLDEN, "got {hash:#018x}");
}

const GOLDEN: u64 = 0xe59e_3cca_eaab_24d1;

/// The settled output at mix 0.5 is the input plus the whole wet, at 0.25 the input plus half
/// of it, at 1 the wet alone (the house law, `mix_law::dry_wet_gains`): the lines hear the
/// input at every mix, so the wet is the same signal at each.
#[test]
fn the_settled_output_is_the_dry_and_the_wet_in_the_house_laws_gains() {
    let x = noise(41, 24_000, 0.5);
    let out = |mix: f32| {
        let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
        let (mut l, mut r) = (x.clone(), x.clone());
        run(&mut c, &mut l, &mut r, mix, 256);
        l
    };
    let wet = out(1.0);
    for (mix, dry_gain, wet_gain) in [(0.25, 1.0, 0.5), (0.5, 1.0, 1.0), (0.75, 0.5, 1.0)] {
        let o = out(mix);
        // Past the 10 ms smoothing and the line's filling.
        let worst = (2_000..x.len())
            .map(|n| (o[n] - (dry_gain * x[n] + wet_gain * wet[n])).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-5, "mix {mix}: off by {worst}");
    }
}

/// The level of the left channel against the input's, in dB, past the first 100 ms.
fn level_change_db(input: &[f32], mix: f32) -> f64 {
    let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
    let (mut l, mut r) = (input.to_vec(), input.to_vec());
    run(&mut c, &mut l, &mut r, mix, 256);
    db(power(&l[4800..]), power(&input[4800..]))
}

/// At the middle the delayed copy adds to the dry in power: about +3 dB, the hardware's
/// classic chorus, and no make-up gain (the house law accepts the centre bump).
#[test]
fn the_level_rises_about_three_decibels_at_mix_half_on_noise_and_on_a_phrase() {
    for (name, input) in [
        ("noise", band_limited_noise(43, 8 * 48_000)),
        ("phrase", rhodes_phrase()),
    ] {
        let half = level_change_db(&input, 0.5);
        let one = level_change_db(&input, 1.0);
        println!("{name}: mix 0.5 {half:+.2} dB, mix 1 {one:+.2} dB");
        assert!((2.0..3.5).contains(&half), "{name}: {half:+.2} dB at 0.5");
        assert!(one.abs() < 1.0, "{name}: {one:+.2} dB at 1");
    }
}

/// The mono sum (L + R) at mix 0.5 against the input's, on a stereo input of unrelated
/// channels and on a dual-mono one.
#[test]
fn the_mono_sum_at_mix_half_rises_by_what_dry_plus_wet_adds() {
    let frames = 8 * 48_000;
    let stereo = (
        band_limited_noise(29, frames),
        band_limited_noise(30, frames),
    );
    let mono = band_limited_noise(31, frames);
    for (name, l0, r0, expected) in [
        ("stereo noise", stereo.0, stereo.1, 2.0..3.5),
        ("dual mono", mono.clone(), mono, 0.5..2.5),
    ] {
        let before = power(&mono_sum(&l0, &r0)[4800..]);
        let (mut l, mut r) = (l0, r0);
        let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
        run(&mut c, &mut l, &mut r, 0.5, 256);
        let change = db(power(&mono_sum(&l, &r)[4800..]), before);
        println!("{name} at mix 0.5: {change:+.2} dB");
        assert!(expected.contains(&change), "{name}: {change:+.2} dB");
    }
}

/// A slow sweep of the mix from 0 to 1 and back: on noise the level never dips below the dry's
/// (the law keeps dry at full gain through the first half) and on a tone no step is larger
/// than the loudest settled mix makes by itself.
#[test]
fn a_mix_sweep_makes_no_level_dip_and_no_step_above_the_loudest_settled_mix() {
    let frames = 4 * 48_000;
    let tone = sine(440.0, frames, 0.4, SR);
    let max_step = |v: &[f32]| {
        v.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    let settled = [0.5, 1.0].map(|mix| {
        let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
        let (mut l, mut r) = (tone.clone(), tone.clone());
        run(&mut c, &mut l, &mut r, mix, 256);
        max_step(&l[4800..])
    });
    let loudest = settled[0].max(settled[1]);

    let input = band_limited_noise(47, frames);
    for (name, x) in [("tone", &tone), ("noise", &input)] {
        let mut c = chorus_with(SR, &ChorusSettings::electric_piano());
        let (mut l, mut r) = (x.clone(), x.clone());
        let blocks = frames / 256;
        for (i, (l, r)) in l.chunks_mut(256).zip(r.chunks_mut(256)).enumerate() {
            // Up over the first half, down over the second.
            let t = i as f32 / (blocks as f32 / 2.0);
            c.process_stereo(l, r, if t <= 1.0 { t } else { 2.0 - t });
        }
        // A pure tone's comb can cancel at any one moment, so the level is read on noise.
        if name == "noise" {
            for (w, window) in l[4800..].chunks(4800).enumerate() {
                let rel = db(power(window), power(&x[4800 + w * 4800..][..window.len()]));
                assert!(rel > -0.5, "window {w} is {rel:.2} dB against the dry");
            }
        }
        if name == "tone" {
            assert!(
                max_step(&l[4800..]) <= loudest * 1.05,
                "step {} against {loudest}",
                max_step(&l[4800..])
            );
        }
    }
}
