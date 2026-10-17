use crate::k_weighting::*;

/// BS.1770-4's published 48kHz K-weighting coefficients (Table 1 and
/// Table 2), (b, a) per stage.
const BS1770_48K: [([f64; 3], [f64; 3]); 2] = [
    (
        [1.53512485958697, -2.69169618940638, 1.19839281085285],
        [1.0, -1.69065929318241, 0.73248077421585],
    ),
    ([1.0, -2.0, 1.0], [1.0, -1.99004745483398, 0.99007225036621]),
];

/// Magnitude in dB at `freq` of biquad stages (b, a) at `fs`.
fn magnitude_db<'a>(
    stages: impl IntoIterator<Item = (&'a [f64], &'a [f64])>,
    fs: f64,
    freq: f64,
) -> f64 {
    let w = -2.0 * std::f64::consts::PI * freq / fs;
    let eval = |c: &[f64]| {
        c.iter().enumerate().fold((0.0, 0.0), |(re, im), (n, &x)| {
            (re + x * (w * n as f64).cos(), im + x * (w * n as f64).sin())
        })
    };
    let mut db = 0.0;
    for (b, a) in stages {
        let (br, bi) = eval(b);
        let (ar, ai) = eval(a);
        db += 10.0 * ((br * br + bi * bi) / (ar * ar + ai * ai)).log10();
    }
    db
}

fn k_weighting_db(w: &KWeighting, fs: f64, freq: f64) -> f64 {
    magnitude_db([w.stage1.coefficients(), w.stage2.coefficients()], fs, freq)
}

/// At 48kHz the design reproduces BS.1770's published coefficients.
#[test]
fn k_weighting_at_48k_matches_the_published_coefficients() {
    let w = KWeighting::new(48_000.0);
    for (stage, (b, a)) in [&w.stage1, &w.stage2].into_iter().zip(BS1770_48K) {
        let (sb, sa) = stage.coefficients();
        for (got, want) in sb.iter().zip(b).chain(sa.iter().zip(a)) {
            assert!((got - want).abs() < 1e-9, "{got} vs published {want}");
        }
    }
}

/// At other rates the response matches the published 48kHz filter's
/// at the same frequencies, across the high-pass, the shelf's
/// transition and its plateau (a filter reusing the 48kHz
/// coefficients is off by 0.17dB at 44.1kHz and 2.8dB at 96kHz, at
/// 100Hz).
#[test]
fn k_weighting_response_follows_the_sample_rate() {
    let published = BS1770_48K.map(|(b, a)| (b.to_vec(), a.to_vec()));
    let reference = |freq: f64| {
        magnitude_db(
            published.iter().map(|(b, a)| (&b[..], &a[..])),
            48_000.0,
            freq,
        )
    };
    // Sanity-check the reference curve itself: -13.3dB at 20Hz (the
    // RLB high-pass), +0.7dB at 1kHz (why BS.1770 subtracts 0.691),
    // +4dB above the shelf.
    assert!((reference(20.0) + 13.28).abs() < 0.01);
    assert!((reference(1_000.0) - 0.698).abs() < 0.01);
    assert!((reference(10_000.0) - 4.04).abs() < 0.01);
    for fs in [44_100.0, 96_000.0] {
        let w = KWeighting::new(fs as f32);
        for freq in [
            20.0, 30.0, 50.0, 100.0, 500.0, 1_000.0, 2_000.0, 3_000.0, 5_000.0, 10_000.0,
        ] {
            let (got, want) = (k_weighting_db(&w, fs, freq), reference(freq));
            assert!(
                (got - want).abs() < 0.05,
                "{fs}Hz, {freq}Hz: {got:.3}dB, reference {want:.3}dB"
            );
        }
    }
}
