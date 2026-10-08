//! Offline measurement helpers for the tests and the spike: pitch by
//! windowed-DTFT peak search, per-partial decay envelopes and T60 fits,
//! periodicity. Not for the audio thread (these allocate and loop over
//! whole renders).

use std::f64::consts::PI;

fn hann(i: usize, n: usize) -> f64 {
    0.5 - 0.5 * (2.0 * PI * i as f64 / (n - 1).max(1) as f64).cos()
}

/// |DTFT| of the Hann-windowed signal at `f` Hz.
pub fn dtft_magnitude(x: &[f32], f: f64, fs: f64) -> f64 {
    let n = x.len();
    let w = 2.0 * PI * f / fs;
    // Rotating phasor instead of per-sample sin/cos.
    let (sw, cw) = w.sin_cos();
    let (mut c, mut s) = (1.0f64, 0.0f64);
    let (mut re, mut im) = (0.0, 0.0);
    for (i, &v) in x.iter().enumerate() {
        let v = v as f64 * hann(i, n);
        re += v * c;
        im -= v * s;
        let nc = c * cw - s * sw;
        s = s * cw + c * sw;
        c = nc;
    }
    (re * re + im * im).sqrt() * 2.0 / n as f64
}

/// Frequency of the strongest peak within `guess * (1 +- rel)`: a
/// zero-padded FFT of the Hann-windowed signal finds the strongest bin
/// (a quarter-bin grid, like the scan it replaced), then golden-section
/// refinement of the windowed DTFT.
pub fn peak_frequency(x: &[f32], fs: f64, guess: f64, rel: f64) -> f64 {
    let lo = guess * (1.0 - rel);
    let hi = guess * (1.0 + rel);
    let n = x.len();
    // Four times the length (twice past a million samples, to bound the
    // memory); at least 8 bins in the range, as the scan's floor was.
    let mut size = (n * if n > 1 << 20 { 2 } else { 4 }).next_power_of_two();
    while (hi - lo) / (fs / size as f64) < 8.0 && size < 1 << 24 {
        size *= 2;
    }
    let mut re = vec![0.0f32; size];
    let mut im = vec![0.0f32; size];
    for (i, (r, &v)) in re.iter_mut().zip(x).enumerate() {
        *r = v * hann(i, n) as f32;
    }
    fft::fft_in_place(&mut re, &mut im);
    let spacing = fs / size as f64;
    let first = (lo / spacing).ceil() as usize;
    let last = ((hi / spacing).floor() as usize).min(size / 2);
    let mut best = (first, 0.0f32);
    for k in first..=last.max(first) {
        let m = re[k] * re[k] + im[k] * im[k];
        if m > best.1 {
            best = (k, m);
        }
    }
    let centre = best.0 as f64 * spacing;
    let step = spacing;
    let (mut a, mut b) = (centre - step, centre + step);
    refine(x, fs, &mut a, &mut b);
    0.5 * (a + b)
}

/// Golden-section search for the DTFT magnitude's maximum inside `[a, b]`.
fn refine(x: &[f32], fs: f64, a: &mut f64, b: &mut f64) {
    let g = (5f64.sqrt() - 1.0) / 2.0;
    for _ in 0..40 {
        let c = *b - g * (*b - *a);
        let d = *a + g * (*b - *a);
        if dtft_magnitude(x, c, fs) > dtft_magnitude(x, d, fs) {
            *b = d;
        } else {
            *a = c;
        }
    }
}

/// Level (dB) of the component at `f` in consecutive windows.
pub fn band_envelope_db(x: &[f32], fs: f64, f: f64, window_s: f64, hop_s: f64) -> Vec<(f64, f64)> {
    let win = (window_s * fs) as usize;
    let hop = (hop_s * fs) as usize;
    let mut out = Vec::new();
    let mut start = 0;
    while start + win <= x.len() {
        let m = dtft_magnitude(&x[start..start + win], f, fs);
        let t = (start + win / 2) as f64 / fs;
        out.push((t, 20.0 * m.max(1e-30).log10()));
        start += hop;
    }
    out
}

/// T60 (s) from a least-squares line through an envelope between
/// `t0` and `t1`.
pub fn fit_t60(env: &[(f64, f64)], t0: f64, t1: f64) -> f64 {
    let pts: Vec<_> = env.iter().filter(|(t, _)| *t >= t0 && *t <= t1).collect();
    let n = pts.len() as f64;
    let mt = pts.iter().map(|p| p.0).sum::<f64>() / n;
    let md = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let num: f64 = pts.iter().map(|p| (p.0 - mt) * (p.1 - md)).sum();
    let den: f64 = pts.iter().map(|p| (p.0 - mt).powi(2)).sum();
    let slope = num / den;
    -60.0 / slope
}

pub fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

pub fn peak(x: &[f32]) -> f64 {
    x.iter().fold(0.0f64, |m, v| m.max((*v as f64).abs()))
}

/// Normalised autocorrelation of `x` at `lag`.
pub fn autocorrelation(x: &[f64], lag: usize) -> f64 {
    if lag >= x.len() {
        return 0.0;
    }
    let a = &x[..x.len() - lag];
    let b = &x[lag..];
    let num: f64 = a.iter().zip(b).map(|(p, q)| p * q).sum();
    let ea: f64 = a.iter().map(|p| p * p).sum();
    let eb: f64 = b.iter().map(|q| q * q).sum();
    num / (ea * eb).sqrt().max(1e-300)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_sine_to_a_hundredth_of_a_cent() {
        let fs = 48_000.0;
        let f = 261.7;
        let x: Vec<f32> = (0..48_000)
            .map(|i| (2.0 * PI * f * i as f64 / fs).sin() as f32)
            .collect();
        let est = peak_frequency(&x, fs, 262.0, 0.03);
        assert!((1200.0 * (est / f).log2()).abs() < 0.01, "{est}");
    }

    /// The scan peak_frequency replaced: frequency of the strongest peak within `guess * (1 +- rel)`: a coarse
    /// grid, then golden-section refinement of the windowed DTFT.
    fn peak_frequency_scan(x: &[f32], fs: f64, guess: f64, rel: f64) -> f64 {
        let lo = guess * (1.0 - rel);
        let hi = guess * (1.0 + rel);
        let bin = fs / x.len() as f64;
        let steps = (((hi - lo) / (bin / 4.0)).ceil() as usize).clamp(8, 4000);
        let mut best = (lo, 0.0);
        for i in 0..=steps {
            let f = lo + (hi - lo) * i as f64 / steps as f64;
            let m = dtft_magnitude(x, f, fs);
            if m > best.1 {
                best = (f, m);
            }
        }
        let step = (hi - lo) / steps as f64;
        let (mut a, mut b) = (best.0 - step, best.0 + step);
        let g = (5f64.sqrt() - 1.0) / 2.0;
        for _ in 0..40 {
            let c = b - g * (b - a);
            let d = a + g * (b - a);
            if dtft_magnitude(x, c, fs) > dtft_magnitude(x, d, fs) {
                b = d;
            } else {
                a = c;
            }
        }
        0.5 * (a + b)
    }

    #[test]
    fn the_fft_search_agrees_with_the_scan_it_replaced() {
        let fs = 48_000.0;
        for (f, guess, rel, len) in [
            (261.7, 262.0, 0.03, 48_000),
            (82.4, 80.0, 0.06, 30_000),
            (1046.5, 1040.0, 0.02, 20_000),
            (3951.0, 3900.0, 0.03, 9_000),
        ] {
            // A fundamental, a weaker partial and a weaker neighbour.
            let x: Vec<f32> = (0..len)
                .map(|i| {
                    let t = i as f64 / fs;
                    let s = (2.0 * PI * f * t).sin()
                        + 0.3 * (2.0 * PI * 2.01 * f * t).sin()
                        + 0.2 * (2.0 * PI * f * 1.013 * t).sin();
                    (s * (-t).exp()) as f32
                })
                .collect();
            let new = peak_frequency(&x, fs, guess, rel);
            let old = peak_frequency_scan(&x, fs, guess, rel);
            assert!(
                (1200.0 * (new / old).log2()).abs() < 0.1,
                "{f}: {new} vs {old}"
            );
        }
    }

    #[test]
    fn t60_of_an_exponential_decay() {
        let fs = 48_000.0;
        let t60 = 1.5;
        let x: Vec<f32> = (0..96_000)
            .map(|i| {
                let t = i as f64 / fs;
                ((2.0 * PI * 440.0 * t).sin() * (-6.907755 * t / t60).exp()) as f32
            })
            .collect();
        let env = band_envelope_db(&x, fs, 440.0, 0.05, 0.025);
        let est = fit_t60(&env, 0.2, 1.8);
        assert!((est - t60).abs() / t60 < 0.01, "{est}");
    }
}
