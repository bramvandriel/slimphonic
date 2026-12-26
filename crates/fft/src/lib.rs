//! A minimal iterative radix-2 Cooley-Tukey FFT, hand-rolled for the
//! same minimal-dependency reason as the plugin hosts. Used by the EQ's
//! Linear Phase block-convolution engine (audio thread: pre-size every
//! buffer) and, through [`BandAnalysis`] (it allocates per call: never on
//! the audio thread), by the EQ's spectrum analyzer and the Meter Bridge.

mod bands;
pub use bands::{BandAnalysis, BandPlan};

/// The twiddle table for an FFT of size `n`, `(cos, sin)` of
/// `-TAU*k/n` for `k in 0..n/2`; every smaller stage reads it at a
/// stride. Build once at a fixed size and reuse via the
/// `*_with_twiddles` variants, instead of recomputing `cos`/`sin` per
/// call as the plain variants do.
pub fn precompute_twiddles(n: usize) -> Vec<(f32, f32)> {
    (0..n / 2)
        .map(|k| {
            let angle = -std::f32::consts::TAU * k as f32 / n as f32;
            (angle.cos(), angle.sin())
        })
        .collect()
}

/// In-place iterative radix-2 FFT (decimation in time) with a
/// bit-reversal permutation. `re`/`im` must have equal power-of-two
/// length; on return they hold the spectrum (bin 0 = DC). Builds its
/// twiddles fresh; see `fft_in_place_with_twiddles`.
pub fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    assert_eq!(n, im.len(), "fft_in_place: re/im length mismatch");
    assert!(
        n.is_power_of_two(),
        "fft_in_place: length must be a power of two"
    );
    if n <= 1 {
        return;
    }
    let twiddles = precompute_twiddles(n);
    fft_butterflies(re, im, &twiddles);
}

/// [`fft_in_place`] reading twiddles precomputed by
/// [`precompute_twiddles`] for this exact length.
pub fn fft_in_place_with_twiddles(re: &mut [f32], im: &mut [f32], twiddles: &[(f32, f32)]) {
    let n = re.len();
    assert_eq!(
        n,
        im.len(),
        "fft_in_place_with_twiddles: re/im length mismatch"
    );
    assert!(
        n.is_power_of_two(),
        "fft_in_place_with_twiddles: length must be a power of two"
    );
    if n <= 1 {
        return;
    }
    assert!(
        twiddles.len() >= n / 2,
        "fft_in_place_with_twiddles: twiddle table too small for this FFT size"
    );
    fft_butterflies(re, im, twiddles);
}

/// The bit-reversal permutation plus every butterfly stage, shared by
/// both public entry points; `twiddles` needs at least `re.len() / 2`
/// entries.
fn fft_butterflies(re: &mut [f32], im: &mut [f32], twiddles: &[(f32, f32)]) {
    let n = re.len();
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = (i.reverse_bits()) >> (usize::BITS - bits);
        if j > i {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut size = 2;
    while size <= n {
        let half = size / 2;
        let stride = n / size;
        for start in (0..n).step_by(size) {
            for k in 0..half {
                let (wr, wi) = twiddles[k * stride];
                let i_even = start + k;
                let i_odd = start + k + half;
                let (odd_re, odd_im) = (
                    re[i_odd] * wr - im[i_odd] * wi,
                    re[i_odd] * wi + im[i_odd] * wr,
                );
                re[i_odd] = re[i_even] - odd_re;
                im[i_odd] = im[i_even] - odd_im;
                re[i_even] += odd_re;
                im[i_even] += odd_im;
            }
        }
        size *= 2;
    }
}

/// A periodic Hann window of length `n` (the STFT variant), so
/// overlapped windows sum to flat unity gain.
pub fn hann_window(n: usize) -> Vec<f32> {
    if n <= 1 {
        return vec![1.0; n];
    }
    (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect()
}

/// Windows `samples`, runs an FFT and returns the magnitude in dB of the
/// `n / 2 + 1` non-redundant bins, normalized so a full-scale sinusoid
/// lands at ~0 dB regardless of window (its coherent gain otherwise
/// attenuates every bin).
pub fn magnitude_spectrum_db(samples: &[f32], window: &[f32]) -> Vec<f32> {
    magnitude_spectrum_db_with_twiddles(samples, window, &precompute_twiddles(samples.len()))
}

/// [`magnitude_spectrum_db`] reading twiddles precomputed by
/// [`precompute_twiddles`] for `samples.len()`, for a caller running the
/// same length every frame (an analyzer).
pub fn magnitude_spectrum_db_with_twiddles(
    samples: &[f32],
    window: &[f32],
    twiddles: &[(f32, f32)],
) -> Vec<f32> {
    power_spectrum_with_twiddles(samples, window, twiddles)
        .into_iter()
        .map(|power| 10.0 * power.max(1e-18).log10())
        .collect()
}

/// [`magnitude_spectrum_db_with_twiddles`] as linear power (magnitude
/// squared, same normalization: a full-scale sinusoid's bin is ~1), for a
/// caller summing bins, which would otherwise convert each one back from
/// dB.
pub fn power_spectrum_with_twiddles(
    samples: &[f32],
    window: &[f32],
    twiddles: &[(f32, f32)],
) -> Vec<f32> {
    assert_eq!(
        samples.len(),
        window.len(),
        "power_spectrum: samples/window length mismatch"
    );
    let n = samples.len();
    let mut re: Vec<f32> = samples.iter().zip(window).map(|(s, w)| s * w).collect();
    let mut im = vec![0.0; n];
    fft_in_place_with_twiddles(&mut re, &mut im, twiddles);

    let coherent_gain = window.iter().sum::<f32>() / n as f32;
    // A single-bin sinusoid peaks at `amplitude * n * coherent_gain / 2`.
    let normalization = (n as f32 * coherent_gain / 2.0).max(f32::EPSILON);
    let scale = 1.0 / (normalization * normalization);

    (0..=n / 2)
        .map(|i| (re[i] * re[i] + im[i] * im[i]) * scale)
        .collect()
}

/// A window's equivalent noise bandwidth in bins (1.5 for Hann): the
/// number of bins one sinusoid's power spreads over, so a band's summed
/// power spectrum divided by this is the band's actual power, for a tone
/// and for noise alike.
pub fn equivalent_noise_bandwidth_bins(window: &[f32]) -> f32 {
    let sum: f32 = window.iter().sum();
    let sum_sq: f32 = window.iter().map(|w| w * w).sum();
    window.len() as f32 * sum_sq / (sum * sum).max(f32::EPSILON)
}

/// The real part of the inverse FFT of `(re, im)`, written into `re`
/// (`im` is left meaningless); for spectra of real signals only. For a
/// real signal `ifft(X) = conj(fft(conj(X))) / N`, so this negates the
/// imaginary part, runs the forward FFT and divides the real part by N.
pub fn ifft_real_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    assert_eq!(n, im.len(), "ifft_real_in_place: re/im length mismatch");
    for x in im.iter_mut() {
        *x = -*x;
    }
    fft_in_place(re, im);
    let scale = 1.0 / n.max(1) as f32;
    for x in re.iter_mut() {
        *x *= scale;
    }
}

/// Same as [`ifft_real_in_place`], but via [`fft_in_place_with_twiddles`]
/// — see that function's own doc comment for when to prefer it.
pub fn ifft_real_in_place_with_twiddles(re: &mut [f32], im: &mut [f32], twiddles: &[(f32, f32)]) {
    let n = re.len();
    assert_eq!(
        n,
        im.len(),
        "ifft_real_in_place_with_twiddles: re/im length mismatch"
    );
    for x in im.iter_mut() {
        *x = -*x;
    }
    fft_in_place_with_twiddles(re, im, twiddles);
    let scale = 1.0 / n.max(1) as f32;
    for x in re.iter_mut() {
        *x *= scale;
    }
}

/// The smallest power of two `>= n` (`0` maps to `1`), for sizing a
/// block-convolution buffer.
pub fn next_pow2(n: usize) -> usize {
    if n <= 1 {
        1
    } else {
        1usize << (usize::BITS - (n - 1).leading_zeros())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dft_naive(re: &[f32], im: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let n = re.len();
        let mut out_re = vec![0.0; n];
        let mut out_im = vec![0.0; n];
        for (k, (out_re_k, out_im_k)) in out_re.iter_mut().zip(out_im.iter_mut()).enumerate() {
            let mut sum_re = 0.0;
            let mut sum_im = 0.0;
            for (t, (&r, &i)) in re.iter().zip(im).enumerate() {
                let angle = -std::f32::consts::TAU * (k * t) as f32 / n as f32;
                let (c, s) = (angle.cos(), angle.sin());
                sum_re += r * c - i * s;
                sum_im += r * s + i * c;
            }
            *out_re_k = sum_re;
            *out_im_k = sum_im;
        }
        (out_re, out_im)
    }

    #[test]
    fn matches_a_naive_dft_on_random_input() {
        let n = 64;
        let mut re: Vec<f32> = (0..n)
            .map(|i| ((i as f32 * 12.9898).sin() * 43_758.547).fract())
            .collect();
        let mut im = vec![0.0; n];
        let (expected_re, expected_im) = dft_naive(&re, &im);
        fft_in_place(&mut re, &mut im);
        for i in 0..n {
            assert!(
                (re[i] - expected_re[i]).abs() < 1e-2,
                "re[{i}]: {} vs {}",
                re[i],
                expected_re[i]
            );
            assert!(
                (im[i] - expected_im[i]).abs() < 1e-2,
                "im[{i}]: {} vs {}",
                im[i],
                expected_im[i]
            );
        }
    }

    #[test]
    fn dc_input_produces_energy_only_in_bin_zero() {
        let n = 128;
        let mut re = vec![1.0; n];
        let mut im = vec![0.0; n];
        fft_in_place(&mut re, &mut im);
        assert!((re[0] - n as f32).abs() < 1e-3);
        for i in 1..n {
            assert!(
                re[i].abs() < 1e-3 && im[i].abs() < 1e-3,
                "bin {i} should be ~0, got ({}, {})",
                re[i],
                im[i]
            );
        }
    }

    #[test]
    fn a_pure_tone_peaks_at_its_own_bin() {
        let n = 1024;
        let bin = 40; // an exact bin frequency, so no spectral leakage to worry about
        let samples: Vec<f32> = (0..n)
            .map(|i| (std::f32::consts::TAU * bin as f32 * i as f32 / n as f32).sin())
            .collect();
        let window = hann_window(n);
        let spectrum_db = magnitude_spectrum_db(&samples, &window);

        let peak_bin = spectrum_db
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .map(|(i, _)| i)
            .unwrap();
        assert_eq!(peak_bin, bin);
        // Every bin outside the Hann main lobe (expected leakage into the
        // immediate neighbors) is well down from the peak.
        for (i, &db) in spectrum_db.iter().enumerate() {
            if i.abs_diff(bin) > 2 {
                assert!(
                    db < spectrum_db[bin] - 20.0,
                    "bin {i} ({db:.1}dB) too close to the peak ({:.1}dB)",
                    spectrum_db[bin]
                );
            }
        }
    }

    #[test]
    fn a_full_scale_tone_reads_close_to_zero_db_at_its_bin() {
        let n = 2048;
        let bin = 100;
        let samples: Vec<f32> = (0..n)
            .map(|i| (std::f32::consts::TAU * bin as f32 * i as f32 / n as f32).sin())
            .collect();
        let window = hann_window(n);
        let spectrum_db = magnitude_spectrum_db(&samples, &window);
        assert!(
            (spectrum_db[bin]).abs() < 1.0,
            "expected ~0dB at the tone's own bin, got {:.2}dB",
            spectrum_db[bin]
        );
    }

    /// Hann spreads a tone over 1.5 bins of power, so the summed power
    /// spectrum over ENBW is the tone's power (1 for full scale) whether
    /// it sits on a bin or between two.
    #[test]
    fn summed_power_over_enbw_is_a_tones_power_wherever_it_falls() {
        let n = 2048;
        let window = hann_window(n);
        let enbw = equivalent_noise_bandwidth_bins(&window);
        assert!((enbw - 1.5).abs() < 1e-3, "Hann ENBW {enbw}");
        let twiddles = precompute_twiddles(n);
        for cycles in [100.0, 100.25, 100.5] {
            let samples: Vec<f32> = (0..n)
                .map(|i| (std::f32::consts::TAU * cycles * i as f32 / n as f32).sin())
                .collect();
            let power = power_spectrum_with_twiddles(&samples, &window, &twiddles);
            let total: f32 = power.iter().sum::<f32>() / enbw;
            assert!((total - 1.0).abs() < 0.01, "{cycles} cycles: {total}");
        }
    }

    #[test]
    fn silence_reads_far_below_zero_db_everywhere() {
        let n = 512;
        let samples = vec![0.0; n];
        let window = hann_window(n);
        let spectrum_db = magnitude_spectrum_db(&samples, &window);
        assert!(spectrum_db.iter().all(|&db| db < -100.0));
    }

    #[test]
    fn hann_window_endpoints_are_zero_and_it_stays_in_range() {
        let window = hann_window(16);
        assert_eq!(window.len(), 16);
        assert!((window[0] - 0.0).abs() < 1e-6);
        for &w in &window {
            assert!((0.0..=1.0).contains(&w));
        }
    }

    #[test]
    fn ifft_of_fft_recovers_the_original_real_signal() {
        let n = 64;
        let original: Vec<f32> = (0..n)
            .map(|i| ((i as f32 * 12.9898).sin() * 43_758.547).fract())
            .collect();
        let mut re = original.clone();
        let mut im = vec![0.0; n];
        fft_in_place(&mut re, &mut im);
        ifft_real_in_place(&mut re, &mut im);
        for i in 0..n {
            assert!(
                (re[i] - original[i]).abs() < 1e-3,
                "sample {i}: got {}, expected {}",
                re[i],
                original[i]
            );
        }
    }

    #[test]
    fn precomputed_twiddles_give_the_same_result_as_the_plain_fft() {
        let n = 256;
        let samples: Vec<f32> = (0..n)
            .map(|i| ((i as f32 * 12.9898).sin() * 43_758.547).fract())
            .collect();

        let mut re_plain = samples.clone();
        let mut im_plain = vec![0.0; n];
        fft_in_place(&mut re_plain, &mut im_plain);

        let twiddles = precompute_twiddles(n);
        let mut re_table = samples.clone();
        let mut im_table = vec![0.0; n];
        fft_in_place_with_twiddles(&mut re_table, &mut im_table, &twiddles);

        for i in 0..n {
            assert!(
                (re_plain[i] - re_table[i]).abs() < 1e-3,
                "re[{i}]: {} vs {}",
                re_plain[i],
                re_table[i]
            );
            assert!(
                (im_plain[i] - im_table[i]).abs() < 1e-3,
                "im[{i}]: {} vs {}",
                im_plain[i],
                im_table[i]
            );
        }
    }

    #[test]
    fn ifft_with_precomputed_twiddles_recovers_the_original_real_signal() {
        let n = 64;
        let original: Vec<f32> = (0..n)
            .map(|i| ((i as f32 * 12.9898).sin() * 43_758.547).fract())
            .collect();
        let twiddles = precompute_twiddles(n);
        let mut re = original.clone();
        let mut im = vec![0.0; n];
        fft_in_place_with_twiddles(&mut re, &mut im, &twiddles);
        ifft_real_in_place_with_twiddles(&mut re, &mut im, &twiddles);
        for i in 0..n {
            assert!(
                (re[i] - original[i]).abs() < 1e-3,
                "sample {i}: got {}, expected {}",
                re[i],
                original[i]
            );
        }
    }

    #[test]
    fn ifft_of_a_real_even_symmetric_spectrum_is_real_and_even() {
        // A magnitude-only (zero-phase) spectrum, real and mirrored around
        // Nyquist, as the EQ's Linear Phase mode builds.
        let n = 16;
        let mut re = vec![0.0_f32; n];
        for k in 0..=n / 2 {
            let mag = 1.0 + k as f32 * 0.1;
            re[k] = mag;
            if k > 0 && k < n / 2 {
                re[n - k] = mag;
            }
        }
        let mut im = vec![0.0; n];
        ifft_real_in_place(&mut re, &mut im);
        // Even-symmetric around 0 (equivalently, around n/2 after a
        // circular shift): sample i and sample (n - i) must match.
        for i in 1..n / 2 {
            assert!(
                (re[i] - re[n - i]).abs() < 1e-4,
                "expected an even-symmetric time-domain result at {i} vs {}",
                n - i
            );
        }
    }

    #[test]
    fn next_pow2_rounds_up_to_the_nearest_power_of_two() {
        assert_eq!(next_pow2(0), 1);
        assert_eq!(next_pow2(1), 1);
        assert_eq!(next_pow2(2), 2);
        assert_eq!(next_pow2(3), 4);
        assert_eq!(next_pow2(1024), 1024);
        assert_eq!(next_pow2(1025), 2048);
    }
}
