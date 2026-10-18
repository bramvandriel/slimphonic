//! Signals, renders and measures shared by the Compressor's tests.

use super::*;
use clap_test_host::TestPlugin;
use std::cell::Cell;

pub(crate) const SR: usize = 48_000;
pub(crate) const BLOCK: usize = 256;
pub(crate) const MS: usize = SR / 1000;

thread_local! {
    /// Replaces `fast_start_for`'s law on this thread (`start_tests::
    /// fast_start_sweep`); `TestPlugin` processes on the calling thread.
    pub(crate) static FAST_START_OVERRIDE: Cell<Option<(f32, f32)>> = const { Cell::new(None) };
}

pub(crate) fn plugin(params: &[(u32, f64)]) -> TestPlugin {
    let p = TestPlugin::new(&clap_entry, PLUGIN_ID);
    p.flush_values(params);
    p
}

/// `input` (mono, on both channels) through `p` in 256-frame blocks.
pub(crate) fn render(p: &TestPlugin, input: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0f32; input.len()];
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    for (chunk, dst) in input.chunks(BLOCK).zip(out.chunks_mut(BLOCK)) {
        let n = chunk.len();
        p.process(Some((chunk, chunk)), &mut l[..n], &mut r[..n], &[]);
        dst.copy_from_slice(&l[..n]);
    }
    out
}

/// The latency in frames `p` reports.
pub(crate) fn latency(p: &TestPlugin) -> usize {
    p.latency().expect("clap.latency") as usize
}

/// The audio state on its own, activated at 48 kHz with `params`, for
/// tests that feed a sidechain or read the makeup.
pub(crate) fn direct(params: &[(u32, f64)]) -> (Shared, AudioState) {
    let shared = Shared {
        params: std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32)),
        last_gain_reduction_db: AtomicF32::new(0.0),
        last_input_level_db: AtomicF32::new(f32::NEG_INFINITY),
        last_makeup_db: AtomicF32::new(0.0),
        latency: AtomicU32::new(0),
        curve: clap_plugin_support::MiniCurveHost::new(),
    };
    for &(id, v) in params {
        shared.set_value(id, v);
    }
    let mut state = AudioState::new(SR as f32);
    state.applied_high_pass = None;
    state.apply_derived_state(&shared);
    state.reset();
    (shared, state)
}

/// `main` (mono, both channels) through `state`, the detector reading
/// `detector` (or `main`); each frame's output (left) and makeup (dB).
pub(crate) fn run_direct(
    shared: &Shared,
    state: &mut AudioState,
    main: &[f32],
    detector: Option<&[f32]>,
) -> (Vec<f32>, Vec<f32>) {
    let mix = shared.params[PARAM_MIX as usize].get() / 100.0;
    let external = detector.is_some();
    main.iter()
        .enumerate()
        .map(|(i, &x)| {
            let d = detector.map_or(x, |d| d[i]);
            let f = state.frame((x, x), (d, d), mix, external);
            (f.out.0, dynamics_core::linear_to_db(f.makeup))
        })
        .unzip()
}

pub(crate) fn sine(amp: f32, hz: f32, secs: f32) -> Vec<f32> {
    (0..(secs * SR as f32) as usize)
        .map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / SR as f32).sin())
        .collect()
}

/// A small xorshift, uniform in -1..1.
fn noise_source(mut seed: u32) -> impl FnMut() -> f32 {
    move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// Pink noise (Paul Kellet's filter) at about `rms` RMS.
pub(crate) fn pink_noise(rms: f32, secs: f32) -> Vec<f32> {
    let mut white = noise_source(0x1234_5677);
    let mut b = [0.0f32; 7];
    let raw: Vec<f32> = (0..(secs * SR as f32) as usize)
        .map(|_| {
            let w = white();
            b[0] = 0.99886 * b[0] + w * 0.0555179;
            b[1] = 0.99332 * b[1] + w * 0.0750759;
            b[2] = 0.96900 * b[2] + w * 0.153_852;
            b[3] = 0.86650 * b[3] + w * 0.3104856;
            b[4] = 0.55000 * b[4] + w * 0.5329522;
            b[5] = -0.7616 * b[5] - w * 0.0168980;
            let y = b.iter().sum::<f32>() + w * 0.5362;
            b[6] = w * 0.115926;
            y
        })
        .collect();
    let now = (raw.iter().map(|s| s * s).sum::<f32>() / raw.len() as f32).sqrt();
    raw.iter().map(|s| s * rms / now).collect()
}

/// A two-second bar at 120 BPM, repeated `bars` times: a kick with a
/// falling pitch on every beat, a noise snare on 2 and 4, closed hats
/// on the sixteenths. Each bar is the same samples, so bar 2 onwards shows
/// the settled compressor on the very hits bar 1 starts with.
pub(crate) fn drum_loop(bars: usize) -> Vec<f32> {
    let bar = 2 * SR;
    let mut x = vec![0.0f32; bar];
    let mut noise = noise_source(0x2545_f491);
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
pub(crate) fn drums_and_bass(bars: usize) -> Vec<f32> {
    let mut x = drum_loop(bars);
    for (i, s) in x.iter_mut().enumerate() {
        *s += 0.25 * (std::f32::consts::TAU * 55.0 * i as f32 / SR as f32).sin();
    }
    x
}

pub(crate) fn rms_db(x: &[f32]) -> f32 {
    let ms = x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32;
    10.0 * ms.max(1e-18).log10()
}

/// The K-weighted level (dB) of `x[range]`, the filter run over all of
/// `x` up to it.
pub(crate) fn k_weighted_db(x: &[f32], range: std::ops::Range<usize>) -> f32 {
    let mut k = biquad::KWeighting::new(SR as f32);
    let weighted: Vec<f32> = x[..range.end].iter().map(|&s| k.process(s)).collect();
    rms_db(&weighted[range])
}

pub(crate) fn peak_db(x: &[f32]) -> f32 {
    20.0 * x
        .iter()
        .fold(0.0f32, |m, s| m.max(s.abs()))
        .max(1e-9)
        .log10()
}

/// The peak (dB) of each 10 ms window from `start`, `count` of them.
pub(crate) fn window_peaks(out: &[f32], start: usize, count: usize) -> Vec<f32> {
    (0..count)
        .map(|w| peak_db(&out[start + w * 10 * MS..start + (w + 1) * 10 * MS]))
        .collect()
}

/// Each 10 ms window's peak over the first `ms` after the onset, minus
/// the same window `period` frames later (a settled run of the same
/// samples); `latency` shifts both to where the output carries them.
pub(crate) fn excess_over_steady(
    out: &[f32],
    latency: usize,
    period: usize,
    ms: usize,
) -> Vec<f32> {
    let first = window_peaks(out, latency, ms / 10);
    let steady = window_peaks(out, latency + period, ms / 10);
    first.iter().zip(&steady).map(|(a, b)| a - b).collect()
}

/// [`excess_over_steady`] for each 10 ms window's RMS.
pub(crate) fn rms_excess(out: &[f32], latency: usize, period: usize, ms: usize) -> Vec<f32> {
    (0..ms / 10)
        .map(|w| {
            let a = latency + w * 10 * MS;
            rms_db(&out[a..a + 10 * MS]) - rms_db(&out[a + period..a + period + 10 * MS])
        })
        .collect()
}

pub(crate) fn max_of(v: &[f32]) -> f32 {
    v.iter().cloned().fold(f32::MIN, f32::max)
}

pub(crate) fn min_of(v: &[f32]) -> f32 {
    v.iter().cloned().fold(f32::MAX, f32::min)
}

/// Kick and snare at 120 BPM, alternating, with exact zeros between the
/// hits (each hit over by 300 ms, the beat 500 ms): material whose
/// silences restart the detector (and carry the makeup).
pub(crate) fn sparse_drums(secs: f32) -> Vec<f32> {
    let mut noise = noise_source(0xdead_beef);
    let beat = SR / 2;
    (0..(secs * SR as f32) as usize)
        .map(|i| {
            let t = (i % beat) as f32 / SR as f32;
            if (i / beat).is_multiple_of(2) {
                if t < 0.3 {
                    let hz = 50.0 + 100.0 * (-t * 30.0).exp();
                    0.7 * (std::f32::consts::TAU * hz * t).sin() * (-t * 12.0).exp()
                } else {
                    0.0
                }
            } else if t < 0.15 {
                0.4 * noise() * (-t * 25.0).exp()
            } else {
                0.0
            }
        })
        .collect()
}
