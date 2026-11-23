//! The Limiter's ceiling, latency, block-size independence and robustness, through
//! `clap_test_host` and the real `clap_entry`.

use super::*;
use clap_test_host::{param_event, TestPlugin};
use loudness::TruePeak;
use std::collections::BTreeMap;

pub(super) const CEILING_DB: f64 = -1.0;
/// Linear tolerance on the sample peak (the plan's 1e-5).
pub(super) const TOLERANCE: f32 = 1e-5;

pub(super) fn ceiling_linear(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

/// A plugin at `rate` with `settings` (id, value) latched by its restart.
pub(super) struct Rig {
    pub(super) plugin: TestPlugin,
    rate: f64,
}

impl Rig {
    pub(super) fn new(rate: f64, settings: &[(u32, f64)]) -> Self {
        let rig = Self {
            plugin: TestPlugin::new(&clap_entry, PLUGIN_ID),
            rate,
        };
        rig.plugin.flush_values(settings);
        rig.restart();
        rig
    }

    /// What a host does on `request_restart`.
    pub(super) fn restart(&self) {
        unsafe {
            let p = self.plugin.ptr();
            ((*p).stop_processing)(p);
            ((*p).deactivate)(p);
            assert!(((*p).activate)(p, self.rate, 1, 8192));
            assert!(((*p).start_processing)(p));
        }
    }

    /// `input` in blocks of `block`; `events` are `(absolute frame, id, value)`.
    pub(super) fn run(
        &self,
        input: &(Vec<f32>, Vec<f32>),
        block: usize,
        events: &[(usize, u32, f64)],
    ) -> (Vec<f32>, Vec<f32>) {
        let frames = input.0.len();
        let (mut out_l, mut out_r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        let mut from = 0;
        while from < frames {
            let to = (from + block).min(frames);
            let in_block: Vec<_> = events
                .iter()
                .filter(|e| (from..to).contains(&e.0))
                .map(|&(t, id, v)| param_event((t - from) as u32, id, v))
                .collect();
            self.plugin.process_params(
                Some((&input.0[from..to], &input.1[from..to])),
                &mut out_l[from..to],
                &mut out_r[from..to],
                &in_block,
            );
            from = to;
        }
        (out_l, out_r)
    }
}

pub(super) fn sample_peak(block: &(Vec<f32>, Vec<f32>)) -> f32 {
    block
        .0
        .iter()
        .chain(&block.1)
        .fold(0.0, |m, x| m.max(x.abs()))
}

/// `input` followed by silence longer than the longest delay (10 ms at 192 kHz plus 8
/// frames), so the output holds every input frame and ends in silence, not mid-wave
/// (a cut-off wave reads as a step, whose ringing a meter would count).
pub(super) fn with_tail(input: Stereo) -> Stereo {
    let tail = [0.0f32; 2048];
    (
        [input.0.as_slice(), &tail].concat(),
        [input.1.as_slice(), &tail].concat(),
    )
}

/// The output's true peak by the production detector, flushed with zeros so the last
/// frames are read too.
fn true_peak(block: &(Vec<f32>, Vec<f32>)) -> f32 {
    [&block.0, &block.1]
        .into_iter()
        .map(|c| {
            let mut detector = TruePeak::new();
            let flushed = [c.as_slice(), &[0.0; TruePeak::GROUP_DELAY_FRAMES]].concat();
            detector.process(&flushed)
        })
        .fold(0.0, f32::max)
}

/// Taps per side of the long interpolator's sinc: 128 per phase.
const LONG_HALF_TAPS: i64 = 64;

/// The true peak by an 8x Blackman-windowed sinc interpolator of 128 taps per phase, a
/// meter independent of the 8x24 one the limiter's detector uses.
fn long_true_peak(block: &(Vec<f32>, Vec<f32>)) -> f32 {
    let sinc = |u: f64| {
        if u == 0.0 {
            1.0
        } else {
            (std::f64::consts::PI * u).sin() / (std::f64::consts::PI * u)
        }
    };
    let window = |u: f64| {
        let t = (u / LONG_HALF_TAPS as f64 + 1.0) * 0.5;
        0.42 - 0.5 * (std::f64::consts::TAU * t).cos()
            + 0.08 * (2.0 * std::f64::consts::TAU * t).cos()
    };
    let phases: Vec<Vec<f64>> = (1..8)
        .map(|p| {
            (1 - LONG_HALF_TAPS..=LONG_HALF_TAPS)
                .map(|k| {
                    let u = k as f64 - p as f64 / 8.0;
                    sinc(u) * window(u)
                })
                .collect()
        })
        .collect();
    let mut peak = 0.0f64;
    for channel in [&block.0, &block.1] {
        let at = |i: i64| {
            if (0..channel.len() as i64).contains(&i) {
                f64::from(channel[i as usize])
            } else {
                0.0
            }
        };
        for i in 0..channel.len() as i64 {
            peak = peak.max(at(i).abs());
            // A sample with nothing near it cannot hold an inter-sample peak.
            if (i - LONG_HALF_TAPS..=i + LONG_HALF_TAPS).all(|j| at(j) == 0.0) {
                continue;
            }
            for taps in &phases {
                let y: f64 = (1 - LONG_HALF_TAPS..=LONG_HALF_TAPS)
                    .zip(taps)
                    .map(|(k, h)| at(i + k) * h)
                    .sum();
                peak = peak.max(y.abs());
            }
        }
    }
    peak as f32
}

pub(super) fn db(linear: f32) -> f64 {
    20.0 * (linear.max(1e-9) as f64).log10()
}

// Signals. Each is made louder than the ceiling so the limiter always works; the right
// channel is the left one 37 frames later and 0.8 times as loud, so Link has something to link.

struct Lcg(u32);
impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }
}

pub(super) fn stereo(left: Vec<f32>) -> (Vec<f32>, Vec<f32>) {
    let right = (0..left.len())
        .map(|i| if i >= 37 { left[i - 37] * 0.8 } else { 0.0 })
        .collect();
    (left, right)
}

pub(super) fn tone(rate: f64, hz: f64, amp: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| amp * (std::f64::consts::TAU * hz * i as f64 / rate).sin() as f32)
        .collect()
}

pub(super) type Stereo = (Vec<f32>, Vec<f32>);

pub(super) fn signals(rate: f64) -> Vec<(&'static str, Stereo)> {
    let frames = (rate * 0.25) as usize;
    let mut noise = Lcg(1);
    let drums: Vec<f32> = (0..frames)
        .map(|i| {
            let since = i % (rate as usize / 8);
            let envelope = (-(since as f64) / (rate * 0.03)).exp() as f32;
            2.0 * envelope * noise.next()
        })
        .collect();
    let mut clicks = vec![0.0f32; frames];
    for at in (500..frames).step_by(rate as usize / 10) {
        clicks[at] = 2.0;
    }
    let mut white = Lcg(7);
    let steps: Vec<f32> = tone(rate, 440.0, 1.0, frames)
        .iter()
        .enumerate()
        .map(|(i, x)| x * [0.2, 1.8, 0.5, 2.0][i * 4 / frames])
        .collect();
    vec![
        ("60 Hz tone", stereo(tone(rate, 60.0, 1.6, frames))),
        ("1 kHz tone", stereo(tone(rate, 1000.0, 1.6, frames))),
        (
            "fs/4 at 45 deg",
            stereo(
                (0..frames)
                    .map(|i| {
                        1.5 * (std::f64::consts::FRAC_PI_2 * i as f64 + std::f64::consts::FRAC_PI_4)
                            .sin() as f32
                    })
                    .collect(),
            ),
        ),
        (
            "Nyquist burst",
            stereo(
                (0..frames)
                    .map(|i| {
                        if (1000..1200).contains(&i) {
                            1.5 * (1 - 2 * (i as i32 % 2)) as f32
                        } else {
                            0.0
                        }
                    })
                    .collect(),
            ),
        ),
        ("drums", stereo(drums)),
        ("clicks", stereo(clicks)),
        (
            "white noise",
            stereo((0..frames).map(|_| 1.2 * white.next()).collect()),
        ),
        ("level steps", stereo(steps)),
    ]
}

pub(super) fn settings(
    ceiling: f64,
    lookahead_ms: f64,
    release_ms: f64,
    knee: f64,
    link: f64,
    auto: bool,
    true_peak_on: bool,
) -> Vec<(u32, f64)> {
    vec![
        (PARAM_CEILING, ceiling),
        (PARAM_LOOKAHEAD, lookahead_ms),
        (PARAM_RELEASE, release_ms),
        (PARAM_KNEE, knee),
        (PARAM_STEREO_LINK, link),
        (PARAM_AUTO_RELEASE, auto as u8 as f64),
        (PARAM_TRUE_PEAK, true_peak_on as u8 as f64),
    ]
}

/// The frames the lookahead is at a rate.
pub(super) fn frames_for(ms: f64, rate: f64) -> usize {
    ((ms / 1000.0 * rate).round() as usize).max(1)
}

/// A subset of the cross product that covers every value of every setting at least once
/// (rates 44.1/48/96/192 kHz, Lookahead 0/1/3/10 ms, Release 1/20/100/2000 ms, Knee 0/12 dB,
/// Link 0/100 %, Auto Release on/off, True Peak on/off); every signal runs at every row, so
/// the extremes of each setting meet every signal.
const SUBSET: [(f64, f64, f64, f64, f64, bool, bool); 10] = [
    (44_100.0, 0.0, 1.0, 0.0, 0.0, false, true),
    (48_000.0, 1.0, 20.0, 12.0, 100.0, true, true),
    (96_000.0, 3.0, 100.0, 0.0, 100.0, false, true),
    (192_000.0, 10.0, 2000.0, 12.0, 0.0, true, true),
    (48_000.0, 3.0, 100.0, 12.0, 100.0, false, false),
    (48_000.0, 10.0, 20.0, 0.0, 0.0, false, true),
    (44_100.0, 3.0, 1.0, 12.0, 100.0, true, true),
    (48_000.0, 1.0, 2000.0, 0.0, 100.0, false, true),
    (96_000.0, 0.0, 100.0, 12.0, 0.0, true, true),
    (48_000.0, 3.0, 100.0, 1.0, 100.0, false, true),
];

/// With the output's sample peak at or below the ceiling always, and (True Peak on) its
/// true peak within 0.1 dB of it from 3 ms of lookahead, 0.3 dB at 1 ms and 1.05 dB at 0 ms
/// (one frame: nothing smooths the gain between neighbours; the worst measured is 1.00 dB, by
/// the 8x detector that also reads the finest of the jumps).
#[test]
fn the_ceiling_holds_at_every_setting() {
    let ceiling = ceiling_linear(CEILING_DB);
    let mut worst: BTreeMap<&str, (f64, f64)> = BTreeMap::new();
    for (rate, la, rel, knee, link, auto, tp) in SUBSET {
        for (name, input) in signals(rate) {
            let input = with_tail(input);
            let rig = Rig::new(rate, &settings(CEILING_DB, la, rel, knee, link, auto, tp));
            let out = rig.run(&input, 480, &[]);
            let (sample, true_) = (sample_peak(&out), true_peak(&out));
            let entry = worst.entry(name).or_insert((-99.0, -99.0));
            entry.0 = entry.0.max(db(sample));
            if tp {
                entry.1 = entry.1.max(db(true_));
            }
            let context = format!("{name} at {rate} Hz, lookahead {la}, release {rel}, knee {knee}, link {link}, auto {auto}, tp {tp}");
            assert!(
                sample <= ceiling + TOLERANCE,
                "sample peak {} dB: {context}",
                db(sample)
            );
            if tp {
                let margin = if la >= 3.0 {
                    0.1
                } else if la >= 1.0 {
                    0.3
                } else {
                    1.05
                };
                assert!(
                    db(true_) <= CEILING_DB + margin,
                    "true peak {} dB: {context}",
                    db(true_)
                );
            }
        }
    }
    for (name, (sample, true_)) in worst {
        println!("[ceiling] {name:16} worst sample peak {sample:+.4} dB, worst true peak {true_:+.4} dB (ceiling {CEILING_DB} dB)");
    }
}

/// Loud drums for the step tests, 48 kHz.
pub(super) fn loud() -> (Vec<f32>, Vec<f32>) {
    let all = signals(48_000.0);
    all.into_iter()
        .find(|(n, _)| *n == "drums")
        .map(|(_, s)| s)
        .expect("drums")
}

/// A non-finite level is the lowest gain; a huge one is clamped to it.
#[test]
fn a_non_finite_level_is_the_lowest_gain_and_a_huge_one_is_clamped() {
    for knee in [0.0, 12.0] {
        let curve = gain_path::Curve::new(-1.0, knee);
        for level in [f32::INFINITY, f32::NAN, 1e30] {
            assert_eq!(
                curve.required_db(level),
                dynamics_core::MIN_GAIN_DB,
                "{level}"
            );
        }
        assert_eq!(curve.required_db(0.0), 0.0);
    }
}

/// Noise with a prescribed power spectrum: a sum of sinusoids at random phases and
/// frequencies (one per 20 Hz band), scaled to a peak of 1.5 so the limiter always works.
/// Exact in its spectrum, with no filter's own roll-off or ringing.
fn shaped_noise(rate: f64, frames: usize, power: impl Fn(f64) -> f64, seed: u32) -> Vec<f32> {
    let mut random = Lcg(seed);
    let unit = |r: &mut Lcg| (r.next() as f64 + 1.0) * 0.5;
    let mut tones = Vec::new();
    for band in 1.. {
        let f = (band as f64 + unit(&mut random)) * 20.0;
        if f >= rate / 2.0 {
            break;
        }
        let phase = unit(&mut random) * std::f64::consts::TAU;
        if power(f) > 0.0 {
            tones.push((f, power(f).sqrt(), phase));
        }
    }
    let signal: Vec<f64> = (0..frames)
        .map(|i| {
            tones
                .iter()
                .map(|&(f, a, phase)| {
                    a * (std::f64::consts::TAU * f * i as f64 / rate + phase).sin()
                })
                .sum()
        })
        .collect();
    let peak = signal.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    signal.iter().map(|x| (1.5 * x / peak) as f32).collect()
}

/// White noise limited to 20 kHz, and "music-like" noise: pink below 2 kHz, falling 6 dB per
/// octave above.
fn realistic_noises(rate: f64) -> Vec<(&'static str, Stereo)> {
    let frames = (rate * 0.25) as usize;
    let limited = shaped_noise(rate, frames, |f| if f < 20_000.0 { 1.0 } else { 0.0 }, 11);
    let music = shaped_noise(
        rate,
        frames,
        |f| {
            if f < 2000.0 {
                1.0 / f
            } else {
                2000.0 / (f * f)
            }
        },
        12,
    );
    vec![
        ("white to 20 kHz", stereo(limited)),
        ("music-like", stereo(music)),
    ]
}

/// Drums, clicks and noise, measured by a 128-tap 8x interpolator written here, not the
/// detector the limiter itself reads with, at Lookahead 3 and 10 ms. Raw white noise has most
/// of its energy near Nyquist, where no detector this short reads exactly: it gets a loose
/// regression bound only. The figures printed are the overshoot over the ceiling.
#[test]
fn the_true_peak_agrees_with_a_long_interpolator() {
    // The meter itself: a full-scale fs/4 sine at 45 degrees has samples at 0.707 and a peak of 1.
    let quarter = with_tail(stereo(
        (0..400)
            .map(|i| {
                (std::f64::consts::FRAC_PI_2 * i as f64 + std::f64::consts::FRAC_PI_4).sin() as f32
            })
            .collect(),
    ));
    assert!(
        (long_true_peak(&quarter) - 1.0).abs() < 0.02,
        "{}",
        long_true_peak(&quarter)
    );
    let mut cases: Vec<(&str, f64, Stereo, f64)> = Vec::new();
    for (name, input) in signals(48_000.0) {
        let bound = match name {
            "drums" => DRUMS_BOUND_DB,
            "clicks" => CLICKS_BOUND_DB,
            "white noise" => WHITE_NOISE_BOUND_DB,
            _ => continue,
        };
        cases.push((name, 48_000.0, input, bound));
    }
    for rate in [44_100.0, 48_000.0] {
        for (name, input) in realistic_noises(rate) {
            cases.push((name, rate, input, 0.15));
        }
    }
    for (name, rate, input, bound) in cases {
        for la in [3.0, 10.0] {
            let rig = Rig::new(
                rate,
                &settings(CEILING_DB, la, 100.0, 0.0, 100.0, false, true),
            );
            let out = rig.run(&with_tail(input.clone()), 480, &[]);
            let over = db(long_true_peak(&out)) - CEILING_DB;
            println!("[long] {name:16} {rate} Hz, lookahead {la:4}: {over:+.4} dB over by the long meter");
            assert!(
                over <= bound,
                "{name} at {rate} Hz, lookahead {la}: {over} dB over by the long interpolator"
            );
        }
    }
}

const DRUMS_BOUND_DB: f64 = 0.65;
const CLICKS_BOUND_DB: f64 = 0.05;
const WHITE_NOISE_BOUND_DB: f64 = 1.55;

/// A new Ceiling takes effect from N - 1 frames after its event (the frame the average's
/// window first holds it); before that the old one still holds.
#[test]
fn a_ceiling_knee_link_or_true_peak_step_mid_block_still_holds() {
    let (rate, la) = (48_000.0, 3.0);
    let n = frames_for(la, rate);
    let input = loud();
    let base = settings(-1.0, la, 100.0, 0.0, 100.0, false, true);
    let at = 3333;
    for (old, new) in [(-1.0, -3.0), (-3.0, -1.0)] {
        let mut start = base.clone();
        start[0].1 = old;
        let rig = Rig::new(rate, &start);
        let out = rig.run(&input, 1000, &[(at, PARAM_CEILING, new)]);
        let before = (
            sample_peak(&(out.0[..at + n - 1].to_vec(), out.1[..at + n - 1].to_vec())),
            ceiling_linear(old),
        );
        let after = (
            sample_peak(&(out.0[at + n - 1..].to_vec(), out.1[at + n - 1..].to_vec())),
            ceiling_linear(new),
        );
        assert!(
            before.0 <= before.1 + TOLERANCE,
            "before the step: {} > {}",
            before.0,
            before.1
        );
        assert!(
            after.0 <= after.1 + TOLERANCE,
            "after the step: {} > {}",
            after.0,
            after.1
        );
    }
    let ceiling = ceiling_linear(-1.0);
    for (id, value) in [
        (PARAM_KNEE, 12.0),
        (PARAM_STEREO_LINK, 0.0),
        (PARAM_TRUE_PEAK, 0.0),
    ] {
        let rig = Rig::new(rate, &base);
        let out = rig.run(&input, 1000, &[(at, id, value)]);
        assert!(
            sample_peak(&out) <= ceiling + TOLERANCE,
            "param {id} stepped to {value}"
        );
    }
}

/// A Lookahead change only asks for a restart: until it, the old window runs and holds.
#[test]
fn a_lookahead_step_keeps_holding_until_the_restart() {
    let rate = 48_000.0;
    let ceiling = ceiling_linear(-1.0);
    let rig = Rig::new(rate, &settings(-1.0, 3.0, 100.0, 0.0, 100.0, false, true));
    let before = rig.plugin.restart_requests();
    // Long enough after the step for the request to settle (`RESTART_SETTLE_MS`).
    let one = loud();
    let input = (
        [one.0.clone(), one.0].concat(),
        [one.1.clone(), one.1].concat(),
    );
    let out = rig.run(&input, 1000, &[(3333, PARAM_LOOKAHEAD, 10.0)]);
    assert!(sample_peak(&out) <= ceiling + TOLERANCE);
    assert!(
        rig.plugin.restart_requests() > before,
        "the host was not asked to restart"
    );
    let wanted = (frames_for(10.0, rate) - 1 + 12) as u32;
    rig.restart();
    assert_eq!(rig.plugin.latency(), Some(wanted));
    let out = rig.run(&loud(), 1000, &[]);
    assert!(sample_peak(&out) <= ceiling + TOLERANCE);
}

/// An impulse's frame in the output, 100 frames in, over a quarter second and more of
/// silence so a restart request has time to settle.
fn impulse_out_at(rig: &Rig, events: &[(usize, u32, f64)]) -> usize {
    let mut impulse = vec![0.0f32; 14_000];
    impulse[100] = 0.01;
    let out = rig.run(&(impulse.clone(), impulse), 256, events);
    out.0
        .iter()
        .position(|&x| x != 0.0)
        .expect("the impulse comes out")
}

/// After a Lookahead change `latency.get` and the audio keep the running latency until the
/// host restarts; the host is asked once per settled wish, and not at all for one that is
/// already running.
#[test]
fn the_latency_reported_is_the_one_running_until_the_restart() {
    let rate = 48_000.0;
    let latency_for = |ms: f64| (frames_for(ms, rate) - 1 + 12) as u32;
    let rig = Rig::new(rate, &settings(-1.0, 3.0, 100.0, 0.0, 100.0, false, true));
    let asked = || rig.plugin.restart_requests();
    let start = asked();
    assert_eq!(
        impulse_out_at(&rig, &[(0, PARAM_LOOKAHEAD, 10.0)]),
        100 + latency_for(3.0) as usize
    );
    assert_eq!(rig.plugin.latency(), Some(latency_for(3.0)));
    assert_eq!(asked(), start + 1, "asked once, over many blocks");
    // The host ignored it and the wish changes again: asked again, for the new wish only.
    impulse_out_at(&rig, &[(0, PARAM_LOOKAHEAD, 1.0)]);
    assert_eq!(
        (asked(), rig.plugin.latency()),
        (start + 2, Some(latency_for(3.0)))
    );
    // Back to what runs: nothing to restart for.
    impulse_out_at(&rig, &[(0, PARAM_LOOKAHEAD, 3.0)]);
    assert_eq!(asked(), start + 2);
    impulse_out_at(&rig, &[(0, PARAM_LOOKAHEAD, 10.0)]);
    rig.restart();
    assert_eq!(rig.plugin.latency(), Some(latency_for(10.0)));
    assert_eq!(impulse_out_at(&rig, &[]), 100 + latency_for(10.0) as usize);
}

/// The release is a one-pole fall of the gain reduction in dB, whose time constant is the
/// Release value even at 2000 ms and 192 kHz, where the `f32` coefficient is 2 % off.
#[test]
fn a_two_second_release_at_192_khz_decays_to_one_over_e_in_two_seconds() {
    let (rate, release_ms) = (192_000.0, 2000.0);
    let (impulse_at, delay) = (1000, 12);
    let frames = impulse_at + delay + (rate * 2.2) as usize;
    let mut level = vec![0.01f32; frames];
    level[impulse_at] = 2.0;
    let rig = Rig::new(
        rate,
        &settings(-1.0, 0.0, release_ms, 0.0, 100.0, false, false),
    );
    let out = rig.run(&(level.clone(), level), 4096, &[]).0;
    let reduction_db = |j: usize| 20.0 * (out[j] as f64 / 0.01).log10();
    let first = reduction_db(impulse_at + delay + 1);
    let one_over_e = first / std::f64::consts::E;
    // Time zero is the first frame of the fall, where the reduction is `first`.
    let crossing = (impulse_at + delay + 1..frames)
        .find(|&j| reduction_db(j) >= one_over_e)
        .expect("the gain recovers");
    let seconds = (crossing - (impulse_at + delay + 1)) as f64 / rate;
    println!(
        "[release] 1/e after {seconds:.4} s (want {})",
        release_ms / 1000.0
    );
    assert!(
        (seconds / (release_ms / 1000.0) - 1.0).abs() < 1e-3,
        "{seconds} s"
    );
}

/// Auto Release reads the applied gain on a fixed frame grid, so the host's block size
/// never changes a bit.
#[test]
fn any_block_size_gives_the_same_output() {
    let mix = signals(48_000.0)
        .into_iter()
        .find(|(n, _)| *n == "level steps")
        .map(|(_, s)| s)
        .unwrap_or_default();
    let drums = loud();
    let input = (
        drums
            .0
            .iter()
            .zip(&mix.0)
            .map(|(a, b)| a + b)
            .collect::<Vec<_>>(),
        drums
            .1
            .iter()
            .zip(&mix.1)
            .map(|(a, b)| a + b)
            .collect::<Vec<_>>(),
    );
    let render = |block: usize| {
        Rig::new(
            48_000.0,
            &settings(-1.0, 3.0, 100.0, 1.0, 100.0, true, true),
        )
        .run(&input, block, &[])
    };
    let whole = render(input.0.len());
    let bits = |b: &(Vec<f32>, Vec<f32>)| -> Vec<u32> {
        b.0.iter().chain(&b.1).map(|x| x.to_bits()).collect()
    };
    for block in [1, 53, 64, 700] {
        assert_eq!(bits(&render(block)), bits(&whole), "block {block}");
    }
}

/// Gain 1.0 exactly below the knee: the output is the input, `N - 1 + 12` frames later (above
/// the delay line's denormal floor, where `DelayLine::write` flushes to zero).
#[test]
fn below_the_knee_the_output_is_the_delayed_input_bit_for_bit() {
    let rate = 48_000.0;
    let input = stereo(tone(rate, 330.0, 0.3, 4800));
    for (la, tp) in [(3.0, true), (3.0, false), (0.0, true), (10.0, false)] {
        let d = frames_for(la, rate) - 1 + 12;
        let rig = Rig::new(rate, &settings(-1.0, la, 100.0, 12.0, 100.0, true, tp));
        let out = rig.run(&input, 256, &[]);
        for i in 0..input.0.len() {
            let want = if i >= d {
                (input.0[i - d], input.1[i - d])
            } else {
                (0.0, 0.0)
            };
            assert_eq!(
                (out.0[i].to_bits(), out.1[i].to_bits()),
                (want.0.to_bits(), want.1.to_bits()),
                "frame {i}, lookahead {la}, true peak {tp}"
            );
        }
    }
}

/// An impulse leaves `N - 1 + 12` frames later, with True Peak on and off.
#[test]
fn the_reported_latency_is_what_is_measured() {
    let rate = 48_000.0;
    let mut impulse = vec![0.0f32; 2000];
    impulse[100] = 0.01;
    let input = (impulse.clone(), impulse);
    for la in [0.0, 1.0, 3.0, 10.0] {
        for tp in [true, false] {
            let rig = Rig::new(rate, &settings(-1.0, la, 100.0, 0.0, 100.0, false, tp));
            let reported = frames_for(la, rate) - 1 + 12;
            assert_eq!(rig.plugin.latency(), Some(reported as u32));
            let out = rig.run(&input, 256, &[]);
            let at = out
                .0
                .iter()
                .position(|&x| x != 0.0)
                .expect("the impulse comes out");
            assert_eq!(at, 100 + reported, "lookahead {la}, true peak {tp}");
        }
    }
}

/// A loud block of the delayed-and-limited path allocates and frees nothing.
#[test]
fn process_allocates_nothing() {
    let rig = Rig::new(
        48_000.0,
        &settings(-1.0, 10.0, 100.0, 12.0, 100.0, true, true),
    );
    let input = loud();
    let block = (input.0[..256].to_vec(), input.1[..256].to_vec());
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    for _ in 0..4 {
        rig.plugin
            .process(Some((&block.0, &block.1)), &mut l, &mut r, &[]);
    }
    let (allocs, frees, reallocs) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
        alloc_counter::thread_realloc_count(),
    );
    for _ in 0..16 {
        rig.plugin
            .process(Some((&block.0, &block.1)), &mut l, &mut r, &[]);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
    assert_eq!(alloc_counter::thread_realloc_count(), reallocs);
}

/// Delta Monitor is a saved parameter: an export must never write the delta.
#[test]
fn an_offline_render_ignores_delta_monitor() {
    let input = loud();
    let base = settings(-1.0, 3.0, 100.0, 1.0, 100.0, false, true);
    let limited = Rig::new(48_000.0, &base).run(&input, 256, &[]);

    let mut with_delta = base.clone();
    with_delta.push((PARAM_DELTA_MONITOR, 1.0));
    let realtime = Rig::new(48_000.0, &with_delta).run(&input, 256, &[]);
    assert_ne!(realtime, limited, "real time honours Delta Monitor");
    let d = frames_for(3.0, 48_000.0) - 1 + 12;
    for i in d..input.0.len() {
        assert_eq!(realtime.0[i], input.0[i - d] - limited.0[i], "frame {i}");
    }

    let rig = Rig::new(48_000.0, &with_delta);
    let render =
        unsafe { rig.plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }.expect("clap.render");
    assert!(unsafe { (render.set)(rig.plugin.ptr(), CLAP_RENDER_OFFLINE) });
    let restarts = rig.plugin.restart_requests();
    assert_eq!(
        rig.run(&input, 256, &[]),
        limited,
        "offline ignores Delta Monitor"
    );
    assert_eq!(
        rig.plugin.restart_requests(),
        restarts,
        "no restart for a render mode"
    );
}

/// An inf and a NaN count as silence: the output stays finite, and (below the knee) is the
/// clean input again once the two zeroed samples have left.
#[test]
fn one_inf_and_one_nan_sample_leave_finite_output_and_recover() {
    let rate = 48_000.0;
    let rig_settings = settings(-1.0, 3.0, 100.0, 12.0, 100.0, false, true);
    let d = frames_for(3.0, rate) - 1 + 12;
    let quiet = stereo(tone(rate, 330.0, 0.3, 4800));
    let mut poisoned = quiet.clone();
    poisoned.0[1000] = f32::INFINITY;
    poisoned.1[1001] = f32::NAN;
    let out = Rig::new(rate, &rig_settings).run(&poisoned, 256, &[]);
    assert!(out.0.iter().chain(&out.1).all(|x| x.is_finite()));
    let clean = Rig::new(rate, &rig_settings).run(&quiet, 256, &[]);
    let normal_again = 1002 + d;
    assert_eq!(out.0[normal_again..], clean.0[normal_again..]);
    assert_eq!(out.1[normal_again..], clean.1[normal_again..]);

    let loud_input = loud();
    let mut poisoned = loud_input.clone();
    poisoned.0[1000] = f32::INFINITY;
    poisoned.1[1001] = f32::NAN;
    let out = Rig::new(rate, &rig_settings).run(&poisoned, 256, &[]);
    assert!(out.0.iter().chain(&out.1).all(|x| x.is_finite()));
    assert!(sample_peak(&out) <= ceiling_linear(-1.0) + TOLERANCE);
}

/// Cost of one 256-frame block at Lookahead 3 ms, 48 kHz: the median of nine runs over noise.
/// `cargo test --release limiter_block_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn limiter_block_cost() {
    let rate = 48_000.0;
    let frames = 256 * 400;
    let mut noise = Lcg(5);
    let input = stereo((0..frames).map(|_| 1.2 * noise.next()).collect());
    let rig = Rig::new(
        rate,
        &settings(CEILING_DB, 3.0, 100.0, 0.0, 100.0, false, true),
    );
    let mut per_block: Vec<f64> = (0..9)
        .map(|_| {
            let start = std::time::Instant::now();
            std::hint::black_box(rig.run(&input, 256, &[]));
            start.elapsed().as_secs_f64() * 1e6 / (frames / 256) as f64
        })
        .collect();
    per_block.sort_by(f64::total_cmp);
    println!(
        "[limiter] {:.2} us per 256-frame block (median)",
        per_block[4]
    );
}
