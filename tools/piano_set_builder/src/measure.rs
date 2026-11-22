//! What is measured on a note: the two-stage decay, the make-up gain, the tuning.

use piano_core::manifest::Decay;

/// RMS window and hop of the envelope the decay is fitted to.
const ENVELOPE_WINDOW_SECS: f32 = 0.04;
const ENVELOPE_HOP_SECS: f32 = 0.01;
/// The fit stops where the envelope is this far under its peak: below it a source's noise
/// floor and fade-out, not the instrument, set the level.
const FIT_FLOOR_DB: f32 = -60.0;
/// At most this many envelope points enter the fit.
const FIT_POINTS: usize = 300;
const MIN_FIT_POINTS: usize = 12;
const TAU_RANGE_SECS: (f32, f32) = (0.03, 30.0);
/// Every file is peak-normalised to this level.
const NORMALISED_PEAK_DB: f32 = -1.0;
/// Below A2 YIN can lock on a partial of an inharmonic note: the reading is logged, not stored.
const LOWEST_MEASURED_MIDI: u8 = 45;
/// Above this frequency YIN (`pitch_detect`, 2 kHz at most) cannot read a note: the spectrum does.
const YIN_MAX_HZ: f32 = 2000.0;
/// The spectral reader looks at the first second of the note, for a peak within this many cents
/// of the equal-tempered frequency, and trusts it when it stands this far over the median of the
/// search band. A note whose fundamental dies inside that second (C8) is read again on its first
/// 0.1 s.
const SPECTRAL_SECS: [f32; 2] = [1.0, 0.1];
const SPECTRAL_SEARCH_CENTS: f32 = 60.0;
const SPECTRAL_MIN_PROMINENCE: f32 = 10.0;

fn equal_tempered_hz(midi: u8) -> f32 {
    440.0 * 2f32.powf((f32::from(midi) - 69.0) / 12.0)
}

/// The decay's level at `t` seconds after the strike, 1 at the strike.
pub fn decay_level(d: &Decay, t: f32) -> f32 {
    d.a * (-t / d.tau1_secs).exp() + (1.0 - d.a) * (-t / d.tau2_secs).exp()
}

/// The 40 ms RMS of `mono` every 10 ms as (seconds of the window's centre, RMS).
fn envelope(mono: &[f32], rate: u32) -> Vec<(f32, f32)> {
    let window = (ENVELOPE_WINDOW_SECS * rate as f32) as usize;
    let hop = (ENVELOPE_HOP_SECS * rate as f32) as usize;
    (0..mono.len().saturating_sub(window))
        .step_by(hop.max(1))
        .map(|s| {
            let sum: f64 = mono[s..s + window]
                .iter()
                .map(|x| f64::from(*x).powi(2))
                .sum();
            let centre = (s + window / 2) as f32 / rate as f32;
            (centre, (sum / window as f64).sqrt() as f32)
        })
        .collect()
}

/// The squared error, in the log domain, of a·e^(−t/τ1)+(1−a)·e^(−t/τ2) against the points
/// up to a free overall scale (the strike's level), which the mean log error removes.
fn log_error(points: &[(f32, f32)], a: f32, tau1: f32, tau2: f32) -> f64 {
    let diffs: Vec<f64> = points
        .iter()
        .map(|&(t, level)| {
            let model = a * (-t / tau1).exp() + (1.0 - a) * (-t / tau2).exp();
            f64::from(level.ln()) - f64::from(model.max(1e-30).ln())
        })
        .collect();
    let mean = diffs.iter().sum::<f64>() / diffs.len() as f64;
    diffs.iter().map(|d| (d - mean).powi(2)).sum()
}

/// Fits the two-stage decay to the RMS envelope of a whole upstream note (`mono`, the strike at
/// frame `onset`), from the envelope's peak down to 60 dB under it.
pub fn fit_decay(mono: &[f32], rate: u32, onset: usize) -> Result<Decay, String> {
    let env = envelope(&mono[onset.min(mono.len())..], rate);
    let (peak_at, peak) =
        env.iter().enumerate().fold(
            (0, 0.0f32),
            |m, (i, p)| if p.1 > m.1 { (i, p.1) } else { m },
        );
    if peak <= 1e-9 {
        return Err("the note is silent: no decay to fit".into());
    }
    let floor = peak * decibel::db_to_gain(FIT_FLOOR_DB);
    let stride = (env.len() / FIT_POINTS).max(1);
    let points: Vec<(f32, f32)> = env[peak_at..]
        .iter()
        .take_while(|p| p.1 >= floor)
        .step_by(stride)
        .copied()
        .collect();
    if points.len() < MIN_FIT_POINTS {
        return Err(format!(
            "only {} envelope points above the floor",
            points.len()
        ));
    }
    // The strike is time zero, the peak a few windows later: shift to the model's origin.
    let (a, tau1, tau2) = search(&points);
    Ok(if tau1 <= tau2 {
        Decay {
            a,
            tau1_secs: tau1,
            tau2_secs: tau2,
            from_strike: false,
        }
    } else {
        Decay {
            a: 1.0 - a,
            tau1_secs: tau2,
            tau2_secs: tau1,
            from_strike: false,
        }
    })
}

/// A log-spaced grid over both time constants and `a`, then a shrinking pattern search.
fn search(points: &[(f32, f32)]) -> (f32, f32, f32) {
    let (lo, hi) = (TAU_RANGE_SECS.0.ln(), TAU_RANGE_SECS.1.ln());
    let taus: Vec<f32> = (0..28)
        .map(|i| (lo + (hi - lo) * i as f32 / 27.0).exp())
        .collect();
    let mut best = (f64::MAX, 0.5f32, 1.0f32, 1.0f32);
    for (i, &t1) in taus.iter().enumerate() {
        for &t2 in &taus[i..] {
            for k in 0..=20 {
                let a = k as f32 / 20.0;
                let e = log_error(points, a, t1, t2);
                if e < best.0 {
                    best = (e, a, t1, t2);
                }
            }
        }
    }
    let (mut err, mut a, mut l1, mut l2) = (best.0, best.1, best.2.ln(), best.3.ln());
    let mut step = [0.05f32, 0.2, 0.2];
    for _ in 0..60 {
        let mut moved = false;
        for dim in 0..3 {
            for sign in [-1.0f32, 1.0] {
                let mut p = [a, l1, l2];
                p[dim] += sign * step[dim];
                p[0] = p[0].clamp(0.0, 1.0);
                p[1] = p[1].clamp(lo, hi);
                p[2] = p[2].clamp(lo, hi);
                let e = log_error(points, p[0], p[1].exp(), p[2].exp());
                if e < err {
                    (err, a, l1, l2, moved) = (e, p[0], p[1], p[2], true);
                }
            }
        }
        if !moved {
            step.iter_mut().for_each(|s| *s *= 0.6);
        }
    }
    (a, l1.exp(), l2.exp())
}

/// Scales `interleaved` so its peak is −1 dBFS; returns the linear gain that restores the
/// original level.
pub fn normalise_peak(interleaved: &mut [f32]) -> Result<f32, String> {
    let peak = interleaved.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak <= 1e-9 {
        return Err("the file is silent: nothing to normalise".into());
    }
    let scale = decibel::db_to_gain(NORMALISED_PEAK_DB) / peak;
    interleaved.iter_mut().for_each(|s| *s *= scale);
    Ok(1.0 / scale)
}

/// A root's tuning reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cents {
    /// The deviation from equal temperament, stored in the manifest.
    Measured(f32),
    /// Not stored (a low root, or no steady pitch): 0 ct goes in the manifest and the reading,
    /// if any, in the log.
    Unmeasured(Option<f32>),
}

/// The tuning of the note `midi` heard in `mono`, in cents from equal temperament (the sets
/// are retuned to a stretch curve, so this is the stretch, never a correction).
pub fn root_cents(mono: &[f32], rate: u32, midi: u8) -> Cents {
    if equal_tempered_hz(midi) > YIN_MAX_HZ {
        return spectral_cents(mono, rate, midi).map_or(Cents::Unmeasured(None), Cents::Measured);
    }
    let Some(d) = pitch_detect::detect_root(mono, rate) else {
        return Cents::Unmeasured(None);
    };
    let cents = (i32::from(d.note) - i32::from(midi)) as f32 * 100.0 + d.cents;
    if d.is_certain() && midi >= LOWEST_MEASURED_MIDI && cents.abs() <= 50.0 {
        Cents::Measured(cents)
    } else {
        Cents::Unmeasured(Some(cents))
    }
}

/// The fundamental of the note `midi` read from the spectrum of its first second, else of its
/// first 0.1 s (Hann window, parabolic interpolation on the log magnitude of the strongest bin
/// near the expected frequency), in cents from equal temperament; `None` when no peak stands
/// out of the band in either.
pub fn spectral_cents(mono: &[f32], rate: u32, midi: u8) -> Option<f32> {
    SPECTRAL_SECS
        .iter()
        .find_map(|&secs| spectral_cents_in(mono, rate, midi, secs))
}

fn spectral_cents_in(mono: &[f32], rate: u32, midi: u8, secs: f32) -> Option<f32> {
    let frames = ((secs * rate as f32) as usize).min(mono.len());
    let size = fft::next_pow2(frames);
    let window = fft::hann_window(frames);
    let mut re = vec![0.0f32; size];
    let mut im = vec![0.0f32; size];
    for ((r, x), w) in re.iter_mut().zip(mono).zip(&window) {
        *r = x * w;
    }
    fft::fft_in_place(&mut re, &mut im);
    let mag: Vec<f32> = (0..size / 2).map(|k| re[k].hypot(im[k])).collect();
    let expected = equal_tempered_hz(midi);
    let bin = |cents: f32| expected * 2f32.powf(cents / 1200.0) * size as f32 / rate as f32;
    let lo = (bin(-SPECTRAL_SEARCH_CENTS).floor() as usize).max(1);
    let hi = (bin(SPECTRAL_SEARCH_CENTS).ceil() as usize).min(mag.len() - 2);
    if lo >= hi {
        return None;
    }
    let peak = (lo..=hi).max_by(|&a, &b| mag[a].total_cmp(&mag[b]))?;
    let mut band: Vec<f32> = mag[lo..=hi].to_vec();
    band.sort_by(f32::total_cmp);
    if mag[peak] < band[band.len() / 2].max(1e-12) * SPECTRAL_MIN_PROMINENCE {
        return None;
    }
    let (a, b, c) = (
        mag[peak - 1].max(1e-12).ln(),
        mag[peak].ln(),
        mag[peak + 1].max(1e-12).ln(),
    );
    let shift = 0.5 * (a - c) / (a - 2.0 * b + c);
    let hz = (peak as f32 + shift) * rate as f32 / size as f32;
    let cents = 1200.0 * (hz / expected).log2();
    (cents.abs() <= 50.0).then_some(cents)
}
