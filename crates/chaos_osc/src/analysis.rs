//! Pitch measurement for the tuning tests and the CPU/pitch survey.

/// The period of `x` near `expected` samples, by normalized autocorrelation
/// at about `periods` periods' lag (parabolically interpolated; a long lag
/// gives the precision a cents check needs). Returns the period in samples
/// and the correlation at that lag (1 = exactly periodic).
pub fn measure_period(x: &[f32], expected: f64, periods: usize) -> (f64, f64) {
    let mean = x.iter().map(|&v| v as f64).sum::<f64>() / x.len() as f64;
    let v: Vec<f64> = x.iter().map(|&s| s as f64 - mean).collect();
    let centre = expected * periods as f64;
    let lo = (centre * 0.97).floor() as usize;
    let hi = (centre * 1.03).ceil() as usize;
    let corr = |lag: usize| -> f64 {
        let n = v.len() - lag;
        let (mut s, mut a, mut b) = (0.0, 0.0, 0.0);
        for i in 0..n {
            s += v[i] * v[i + lag];
            a += v[i] * v[i];
            b += v[i + lag] * v[i + lag];
        }
        s / (a * b).sqrt().max(1e-30)
    };
    let rs: Vec<f64> = (lo - 1..=hi + 1).map(corr).collect();
    let (mut best, mut best_r) = (1, f64::MIN);
    for (i, &r) in rs.iter().enumerate().take(rs.len() - 1).skip(1) {
        if r > best_r {
            best_r = r;
            best = i;
        }
    }
    let (a, b, c) = (rs[best - 1], rs[best], rs[best + 1]);
    let den = a - 2.0 * b + c;
    let shift = if den.abs() > 1e-12 {
        0.5 * (a - c) / den
    } else {
        0.0
    };
    let lag = (lo - 1 + best) as f64 + shift.clamp(-0.5, 0.5);
    (lag / periods as f64, best_r)
}

/// `measured` against `wanted`, in cents.
pub fn cents(measured: f64, wanted: f64) -> f64 {
    1200.0 * (measured / wanted).log2()
}
