//! The first moments out of silence, through the real C ABI: how far
//! the output's peaks stand above the same moment of a settled run.

use super::*;
use clap_test_host::TestPlugin;

const SR: usize = 48_000;
const BLOCK: usize = 256;
const MS: usize = SR / 1000;

fn plugin(params: &[(u32, f64)]) -> TestPlugin {
    let p = TestPlugin::new(&clap_entry, PLUGIN_ID);
    p.flush_values(params);
    p
}

/// `input` (mono, on both channels) through `p` in 256-frame blocks.
fn render(p: &TestPlugin, input: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0f32; input.len()];
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    for (chunk, dst) in input.chunks(BLOCK).zip(out.chunks_mut(BLOCK)) {
        let n = chunk.len();
        p.process(Some((chunk, chunk)), &mut l[..n], &mut r[..n], &[]);
        dst.copy_from_slice(&l[..n]);
    }
    out
}

fn sine(amp: f32, hz: f32, secs: f32) -> Vec<f32> {
    (0..(secs * SR as f32) as usize)
        .map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / SR as f32).sin())
        .collect()
}

/// A two-second bar at 120 BPM, repeated `bars` times: a kick with a
/// falling pitch on every beat, a noise snare on 2 and 4, closed hats
/// on the sixteenths. Each bar is the same samples, so bar 2 onwards shows
/// the settled compressor on the very hits bar 1 starts with.
fn drum_loop(bars: usize) -> Vec<f32> {
    let bar = 2 * SR;
    let mut x = vec![0.0f32; bar];
    let mut seed = 0x2545_f491u32;
    let mut noise = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    let beat = SR / 2;
    for b in 0..4 {
        let mut phase = 0.0f32;
        for i in 0..(SR * 3 / 10) {
            let t = i as f32 / SR as f32;
            let hz = 50.0 + 100.0 * (-t / 0.03).exp();
            phase += std::f32::consts::TAU * hz / SR as f32;
            x[b * beat + i] += 0.8 * phase.sin() * (-t / 0.2).exp();
        }
        if b % 2 == 1 {
            for i in 0..(SR / 5) {
                let t = i as f32 / SR as f32;
                x[b * beat + i] += 0.45 * noise() * (-t / 0.05).exp();
            }
        }
    }
    for e in 0..16 {
        for i in 0..(SR / 20) {
            let t = i as f32 / SR as f32;
            x[e * beat / 4 + i] += 0.3 * noise() * (-t / 0.015).exp();
        }
    }
    x.repeat(bars)
}

/// [`drum_loop`] over a held bass note (55 Hz, -12 dBFS) that runs
/// through the whole bar: material that keeps the compressor working
/// between hits.
fn drums_and_bass(bars: usize) -> Vec<f32> {
    let mut x = drum_loop(bars);
    for (i, s) in x.iter_mut().enumerate() {
        *s += 0.25 * (std::f32::consts::TAU * 55.0 * i as f32 / SR as f32).sin();
    }
    x
}

fn rms_db(x: &[f32]) -> f32 {
    let ms = x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32;
    10.0 * ms.max(1e-18).log10()
}

fn rms_excess(out: &[f32], latency: usize, period: usize, ms: usize) -> Vec<f32> {
    (0..ms / 10)
        .map(|w| {
            let a = latency + w * 10 * MS;
            rms_db(&out[a..a + 10 * MS]) - rms_db(&out[a + period..a + period + 10 * MS])
        })
        .collect()
}

fn peak_db(x: &[f32]) -> f32 {
    20.0 * x
        .iter()
        .fold(0.0f32, |m, s| m.max(s.abs()))
        .max(1e-9)
        .log10()
}

/// The peak (dB) of each 10 ms window from `start`, `count` of them.
fn window_peaks(out: &[f32], start: usize, count: usize) -> Vec<f32> {
    (0..count)
        .map(|w| peak_db(&out[start + w * 10 * MS..start + (w + 1) * 10 * MS]))
        .collect()
}

/// Each 10 ms window's peak over the first `ms` after the onset, minus
/// the same window `period` frames later (a settled run of the same
/// samples); `latency` shifts both to where the output carries them.
fn excess_over_steady(out: &[f32], latency: usize, period: usize, ms: usize) -> Vec<f32> {
    let first = window_peaks(out, latency, ms / 10);
    let steady = window_peaks(out, latency + period, ms / 10);
    first.iter().zip(&steady).map(|(a, b)| a - b).collect()
}

/// Prints the table the investigation measured (`plans/20261017.
/// CompressorStart.md`): `cargo test --release start_numbers --
/// --ignored --nocapture`.
#[test]
#[ignore]
fn start_numbers() {
    let cases: &[(&str, &[(u32, f64)])] = &[
        ("lookahead on", &[]),
        ("lookahead off", &[(PARAM_LOOKAHEAD, 0.0)]),
        ("on, makeup +9", &[(PARAM_MAKEUP, 9.0)]),
        (
            "off, makeup +9",
            &[(PARAM_MAKEUP, 9.0), (PARAM_LOOKAHEAD, 0.0)],
        ),
    ];
    for (name, params) in cases {
        let p = plugin(params);
        let out = render(&p, &sine(1.0, 1000.0, 2.0));
        let lat = p.latency().unwrap_or(0) as usize;
        let ex = excess_over_steady(&out, lat, SR, 30);
        println!("[start] {name} sine 0-30 ms over steady: {ex:+.2?} dB");
        for (loop_name, x) in [("drums", drum_loop(3)), ("drums+bass", drums_and_bass(3))] {
            let p = plugin(params);
            let out = render(&p, &x);
            let lat = p.latency().unwrap_or(0) as usize;
            let ex = excess_over_steady(&out, lat, 2 * SR, 30);
            println!("[start] {name} {loop_name} 0-30 ms over steady: {ex:+.2?} dB");
            let ex = rms_excess(&out, lat, 2 * SR, 50);
            println!("[start] {name} {loop_name} RMS 0-50 ms over steady: {ex:+.2?} dB");
            let first = peak_db(&out[lat..lat + 200 * MS]);
            let steady = peak_db(&out[lat + 2 * SR..lat + 2 * SR + 200 * MS]);
            println!(
                "[start] {name} {loop_name} peak first 200 ms {first:+.2} dBFS, steady {steady:+.2} dBFS"
            );
        }
    }
}

/// The latency in frames `p` reports.
fn latency(p: &TestPlugin) -> usize {
    p.latency().expect("clap.latency") as usize
}

#[test]
fn a_sine_out_of_silence_is_never_more_than_1_db_over_steady() {
    let p = plugin(&[]);
    let out = render(&p, &sine(1.0, 1000.0, 2.0));
    let excess = excess_over_steady(&out, latency(&p), SR, 50);
    assert!(excess.iter().all(|&e| e <= 1.0), "{excess:?}");
}

/// Drums are never louder at the start than settled. The first hit can
/// be softer: the fast start attacks it as if it were held, where a
/// settled run meets each hit with the normal attack.
#[test]
fn drums_out_of_silence_are_never_more_than_1_db_over_steady() {
    for x in [drum_loop(2), drums_and_bass(2)] {
        let p = plugin(&[]);
        let out = render(&p, &x);
        let excess = excess_over_steady(&out, latency(&p), 2 * SR, 50);
        assert!(excess.iter().all(|&e| e <= 1.0), "{excess:?}");
        let excess = rms_excess(&out, latency(&p), 2 * SR, 50);
        assert!(excess.iter().all(|&e| e <= 1.0), "{excess:?}");
    }
}

/// The investigation's clipping case: drums with makeup +9 peaked 4.4 dB
/// over settled in their first 200 ms. (A held sine is the 1 dB test
/// above: the fast start is tuned to that, +0.85 dB in its first 10 ms.)
#[test]
fn drums_with_makeup_never_peak_above_steady_in_the_first_200_ms() {
    for x in [drum_loop(2), drums_and_bass(2)] {
        let p = plugin(&[(PARAM_MAKEUP, 9.0)]);
        let out = render(&p, &x);
        let lat = latency(&p);
        let first = peak_db(&out[lat..lat + 200 * MS]);
        let steady = peak_db(&out[lat + 2 * SR..lat + 2 * SR + 200 * MS]);
        assert!(
            first <= steady + 0.5,
            "first {first} dB, steady {steady} dB"
        );
    }
}

#[test]
fn a_reset_sounds_like_a_fresh_activate() {
    let x = drums_and_bass(1);
    let fresh = render(&plugin(&[]), &x);
    let used = plugin(&[]);
    render(&used, &sine(0.9, 220.0, 0.5));
    used.reset();
    assert!(render(&used, &x) == fresh);
}

/// A run reset into `x` and a run that played something else straight
/// into `x` agree bit for bit once a second has passed: the start
/// handling leaves no trace in the settled sound.
#[test]
fn after_a_second_a_reset_run_matches_a_continuous_one_bit_for_bit() {
    let x = drums_and_bass(2);
    let reset_run = plugin(&[]);
    render(&reset_run, &sine(0.9, 220.0, 0.5));
    reset_run.reset();
    let a = render(&reset_run, &x);
    let continuous = plugin(&[]);
    let mut lead_in = sine(0.9, 220.0, 0.5);
    lead_in.extend_from_slice(&x);
    let b = render(&continuous, &lead_in);
    let b = &b[b.len() - x.len()..];
    assert!(a[SR..] == b[SR..]);
}

#[test]
fn lookahead_is_reported_and_at_1_to_1_the_output_is_the_input_delayed() {
    let p = plugin(&[(PARAM_RATIO, 1.0)]);
    let x = drums_and_bass(1);
    let out = render(&p, &x);
    assert_eq!(latency(&p), (LOOKAHEAD_SECS * SR as f32).round() as usize);
    assert_eq!(latency(&p), 480);
    assert!(out[..480].iter().all(|&s| s == 0.0));
    assert!(out[480..] == x[..x.len() - 480]);
}

#[test]
fn lookahead_off_reports_no_latency_and_passes_1_to_1_undelayed() {
    let p = plugin(&[(PARAM_RATIO, 1.0), (PARAM_LOOKAHEAD, 0.0)]);
    let x = drums_and_bass(1);
    let out = render(&p, &x);
    assert_eq!(latency(&p), 0);
    let bad = out.iter().zip(&x).position(|(a, b)| a != b);
    assert!(bad.is_none(), "{bad:?} {:?}", bad.map(|i| (out[i], x[i])));
}

/// Flipping Lookahead changes the latency, so the plugin asks the host
/// for the restart that re-reads it (the Limiter's way), once per flip.
#[test]
fn flipping_lookahead_asks_for_a_restart() {
    let p = plugin(&[]);
    let x = sine(0.5, 440.0, 0.1);
    render(&p, &x);
    assert_eq!((latency(&p), p.restart_requests()), (480, 0));
    p.flush_values(&[(PARAM_LOOKAHEAD, 0.0)]);
    render(&p, &x);
    assert_eq!((latency(&p), p.restart_requests()), (0, 1));
    p.flush_values(&[(PARAM_LOOKAHEAD, 1.0)]);
    render(&p, &x);
    assert_eq!((latency(&p), p.restart_requests()), (480, 2));
}

/// The plugin's default path (Lookahead on) with the fast start as given.
fn mimic(x: &[f32], secs: f32, divisor: f32) -> Vec<f32> {
    let sr = SR as f32;
    let mut d = DynamicsProcessor::new(GainMode::Compress, sr);
    d.set_detector_mode(
        DetectorMode::Rms {
            window_ms: RMS_WINDOW_MS,
        },
        sr,
    );
    d.computer = GainComputer::new(GainMode::Compress, -20.0, 4.0, 6.0);
    d.set_envelope_times(0.010, 0.150, sr);
    d.set_fast_start(secs, divisor, sr);
    let mut la = LookaheadBuffer::new(MAX_LOOKAHEAD_SAMPLES);
    la.set_delay_samples(480);
    x.iter()
        .map(|&s| {
            let (g, _) = d.process_stereo(s, s);
            la.process(s) * g.gain_linear
        })
        .collect()
}

/// How the fast start's length and speed trade a held sine's first
/// moments against a first drum hit's undershoot: `cargo test --release
/// fast_start_sweep -- --ignored --nocapture`. The shipped pair is the
/// gentlest with the sine's max at most +1 dB.
#[test]
#[ignore]
fn fast_start_sweep() {
    let sine_x = sine(1.0, 1000.0, 2.0);
    let (drums, dense) = (drum_loop(2), drums_and_bass(2));
    let shipped = mimic(&dense, FAST_START_SECS, FAST_START_ATTACK_DIVISOR);
    assert!(
        shipped == render(&plugin(&[]), &dense),
        "mimic drifted from the plugin"
    );
    for divisor in [1.0, 2.0, 2.5, 2.7, 3.0, 3.5, 4.0] {
        for ms in [6.0, 8.0, 9.0, 10.0, 12.0, 15.0] {
            let secs = ms / 1000.0;
            let s = excess_over_steady(&mimic(&sine_x, secs, divisor), 480, SR, 50);
            let a = excess_over_steady(&mimic(&drums, secs, divisor), 480, 2 * SR, 50);
            let b = excess_over_steady(&mimic(&dense, secs, divisor), 480, 2 * SR, 50);
            let max = |v: &[f32]| v.iter().cloned().fold(f32::MIN, f32::max);
            let min = |v: &[f32]| v.iter().cloned().fold(f32::MAX, f32::min);
            println!(
                "[sweep] /{divisor} {ms} ms: sine max {:+.2}, drums min {:+.2} max {:+.2}, \
                 dense min {:+.2} max {:+.2}",
                max(&s),
                min(&a),
                max(&a),
                min(&b),
                max(&b)
            );
        }
    }
}
