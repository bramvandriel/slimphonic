//! A minimal iterative radix-2 Cooley-Tukey FFT, used only by
//! `ui::parametric_eq_ui`'s spectrum analyzer (`plans/F.ParametricEq.md`
//! phase 4). Hand-rolled rather than pulling in a dependency (e.g.
//! `rustfft`) for the same "minimal dependency" reason the CLAP/LADSPA
//! hosts and the `biquad` DSP core are hand-rolled — a power-of-two,
//! bounded-size (2048–4096 samples per the plan) real-signal FFT is a
//! small, well-understood, self-contained piece of math, not something
//! worth a new dependency for. Runs on the GUI thread only (once per
//! redraw), never the audio thread, so its allocations are fine.

/// In-place iterative radix-2 FFT (decimation in time), classic
/// Cooley-Tukey with a bit-reversal permutation up front. `re`/`im` must
/// have equal, power-of-two length; on return they hold the complex
/// spectrum (bin 0 = DC).
pub fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    assert_eq!(n, im.len(), "fft_in_place: re/im length mismatch");
    assert!(n.is_power_of_two(), "fft_in_place: length must be a power of two");
    if n <= 1 {
        return;
    }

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
        let angle_step = -std::f32::consts::TAU / size as f32;
        for start in (0..n).step_by(size) {
            for k in 0..half {
                let angle = angle_step * k as f32;
                let (wr, wi) = (angle.cos(), angle.sin());
                let i_even = start + k;
                let i_odd = start + k + half;
                let (odd_re, odd_im) = (re[i_odd] * wr - im[i_odd] * wi, re[i_odd] * wi + im[i_odd] * wr);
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
    (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect()
}

/// Windows `samples` (must be the same length as `window`), runs an
/// in-place FFT, and returns the amplitude-normalized magnitude in dB of
/// each of the `n / 2 + 1` non-redundant bins (DC through Nyquist) of a
/// real input signal. Normalized so a full-scale (amplitude 1.0)
/// sinusoid lands at its bin at ~0 dB regardless of window choice — the
/// window's own "coherent gain" (its mean value) otherwise attenuates
/// every bin by a window-dependent, musically meaningless amount.
pub fn magnitude_spectrum_db(samples: &[f32], window: &[f32]) -> Vec<f32> {
    assert_eq!(samples.len(), window.len(), "magnitude_spectrum_db: samples/window length mismatch");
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
        let mut re: Vec<f32> = (0..n).map(|i| ((i as f32 * 12.9898).sin() * 43_758.547).fract()).collect();
        let mut im = vec![0.0; n];
        let (expected_re, expected_im) = dft_naive(&re, &im);
        fft_in_place(&mut re, &mut im);
        for i in 0..n {
            assert!((re[i] - expected_re[i]).abs() < 1e-2, "re[{i}]: {} vs {}", re[i], expected_re[i]);
            assert!((im[i] - expected_im[i]).abs() < 1e-2, "im[{i}]: {} vs {}", im[i], expected_im[i]);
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
            assert!(re[i].abs() < 1e-3 && im[i].abs() < 1e-3, "bin {i} should be ~0, got ({}, {})", re[i], im[i]);
        }
    }

    #[test]
    fn a_pure_tone_peaks_at_its_own_bin() {
        let n = 1024;
        let bin = 40; // an exact bin frequency, so no spectral leakage to worry about
        let samples: Vec<f32> = (0..n).map(|i| (std::f32::consts::TAU * bin as f32 * i as f32 / n as f32).sin()).collect();
        let window = hann_window(n);
        let spectrum_db = magnitude_spectrum_db(&samples, &window);

        let peak_bin = spectrum_db.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).map(|(i, _)| i).unwrap();
        assert_eq!(peak_bin, bin);
        // Every bin outside the Hann window's own main lobe (which
        // spreads energy into the immediate neighbors on either side of
        // an exact-bin tone — expected leakage, not a bug) is well down
        // from the peak.
        for (i, &db) in spectrum_db.iter().enumerate() {
            if i.abs_diff(bin) > 2 {
                assert!(db < spectrum_db[bin] - 20.0, "bin {i} ({db:.1}dB) too close to the peak ({:.1}dB)", spectrum_db[bin]);
            }
        }
    }

    #[test]
    fn a_full_scale_tone_reads_close_to_zero_db_at_its_bin() {
        let n = 2048;
        let bin = 100;
        let samples: Vec<f32> = (0..n).map(|i| (std::f32::consts::TAU * bin as f32 * i as f32 / n as f32).sin()).collect();
        let window = hann_window(n);
        let spectrum_db = magnitude_spectrum_db(&samples, &window);
        assert!((spectrum_db[bin]).abs() < 1.0, "expected ~0dB at the tone's own bin, got {:.2}dB", spectrum_db[bin]);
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
}
