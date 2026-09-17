//! A minimal iterative radix-2 Cooley-Tukey FFT. Hand-rolled rather than
//! pulling in a dependency (e.g. `rustfft`) for the same "minimal
//! dependency" reason the CLAP/LADSPA hosts and the `biquad` DSP core
//! are hand-rolled — a power-of-two, bounded-size real-signal FFT is a
//! small, well-understood, self-contained piece of math, not something
//! worth a new dependency for.
//!
//! A standalone crate (not just a module), same reasoning as `biquad`'s
//! own extraction: it's used both by `ui::parametric_eq_ui`'s spectrum
//! analyzer (`plans/F.ParametricEq.md` phase 4, GUI thread only, once
//! per redraw) and by `plugins/slimphony_parametric_eq`'s own Linear
//! Phase mode (phase 6, its block-convolution engine — real-time audio
//! thread, so callers there must pre-size every buffer and never call
//! this from inside an allocation).

/// One entry per `k` in `0..n/2`: `(cos(-TAU*k/n), sin(-TAU*k/n))` — the
/// full-resolution twiddle table for an FFT of size `n`. Every smaller
/// butterfly stage inside `fft_in_place_with_twiddles` reads this same
/// table at a stride (`n / size`), rather than each stage carrying its
/// own — the standard iterative-FFT twiddle layout.
///
/// Build once, at whatever fixed size a caller repeatedly transforms at
/// (`OverlapAddConvolver::new`, for `plugins/slimphony_parametric_eq`'s
/// Linear Phase mode, is the motivating case — see that struct's own
/// `twiddles` field), and reuse it across every subsequent call via
/// `fft_in_place_with_twiddles`/`ifft_real_in_place_with_twiddles`,
/// instead of recomputing `cos`/`sin` from scratch on every single call
/// the plain `fft_in_place`/`ifft_real_in_place` below do (fine for an
/// occasional caller like the GUI spectrum analyzer, a real, avoidable
/// per-call cost for a real-time caller running the same size every
/// block).
pub fn precompute_twiddles(n: usize) -> Vec<(f32, f32)> {
    (0..n / 2)
        .map(|k| {
            let angle = -std::f32::consts::TAU * k as f32 / n as f32;
            (angle.cos(), angle.sin())
        })
        .collect()
}

/// In-place iterative radix-2 FFT (decimation in time), classic
/// Cooley-Tukey with a bit-reversal permutation up front. `re`/`im` must
/// have equal, power-of-two length; on return they hold the complex
/// spectrum (bin 0 = DC). Builds its own twiddle table fresh every call
/// — fine for an occasional caller; see `fft_in_place_with_twiddles` for
/// a caller that runs the same size repeatedly.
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

/// Same transform as [`fft_in_place`], but reads twiddle factors from a
/// table the caller precomputed once via [`precompute_twiddles`] (for
/// this exact `re.len()`) instead of recomputing `cos`/`sin` every call.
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
/// `fft_in_place` (which builds `twiddles` fresh) and `fft_in_place_
/// with_twiddles` (which reuses a caller-owned one) — the one place
/// that actually implements the transform. `twiddles` must have at
/// least `re.len() / 2` entries, per [`precompute_twiddles`]'s own
/// layout; both public callers above already guarantee that.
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

/// A periodic Hann window of length `n` — the variant STFT analysis
/// conventionally uses (the sinusoid completes over `n` samples, not
/// `n - 1`), so consecutive overlapped windows sum back to a flat unity
/// gain rather than dipping slightly at the seams.
pub fn hann_window(n: usize) -> Vec<f32> {
    if n <= 1 {
        return vec![1.0; n];
    }
    (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect()
}

/// Windows `samples` (must be the same length as `window`), runs an
/// in-place FFT, and returns the amplitude-normalized magnitude in dB of
/// each of the `n / 2 + 1` non-redundant bins (DC through Nyquist) of a
/// real input signal. Normalized so a full-scale (amplitude 1.0)
/// sinusoid lands at its bin at ~0 dB regardless of window choice — the
/// window's own "coherent gain" (its mean value) otherwise attenuates
/// every bin by a window-dependent, musically meaningless amount.
pub fn magnitude_spectrum_db(samples: &[f32], window: &[f32]) -> Vec<f32> {
    assert_eq!(
        samples.len(),
        window.len(),
        "magnitude_spectrum_db: samples/window length mismatch"
    );
    let n = samples.len();
    let mut re: Vec<f32> = samples.iter().zip(window).map(|(s, w)| s * w).collect();
    let mut im = vec![0.0; n];
    fft_in_place(&mut re, &mut im);

    let coherent_gain = window.iter().sum::<f32>() / n as f32;
    // A single-bin sinusoid's FFT magnitude peaks at `amplitude * n *
    // coherent_gain / 2`; dividing by that turns "magnitude" back into
    // "amplitude relative to full scale".
    let normalization = (n as f32 * coherent_gain / 2.0).max(f32::EPSILON);

    (0..=n / 2)
        .map(|i| {
            let magnitude = (re[i] * re[i] + im[i] * im[i]).sqrt() / normalization;
            20.0 * magnitude.max(1e-9).log10()
        })
        .collect()
}

/// The real part of the inverse FFT of the complex spectrum `(re, im)`,
/// written into `re` in place (`im` is left in an unspecified,
/// meaningless state — only ever useful here for a spectrum that's
/// known to represent a real time-domain signal, which is the only
/// case any caller of this needs). Built on top of `fft_in_place`
/// rather than a second, separate transform: for a real signal,
/// `ifft(X)[n] = conj(DFT(conj(X))[n]) / N`, and since only the real
/// part is ever wanted here, that's just "negate the imaginary part,
/// run the ordinary forward FFT, divide the real part by N" — no
/// separate inverse-transform implementation needed.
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

/// The smallest power of two that is `>= n` (`n == 0` maps to `1`) —
/// used to size an FFT buffer large enough for a given block-
/// convolution's own combined length.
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
        // Every bin outside the Hann window's own main lobe (which
        // spreads energy into the immediate neighbors on either side of
        // an exact-bin tone — expected leakage, not a bug) is well down
        // from the peak.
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
        // A magnitude-only (zero-phase) spectrum design — exactly the
        // shape `plugins/slimphony_parametric_eq`'s own Linear Phase
        // mode builds an impulse response from: real, and mirrored
        // around the Nyquist bin.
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
