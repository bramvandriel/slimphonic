//! The YIN core both the offline `detect_root` and the streaming `PitchTracker` run:
//! the cumulative mean normalised difference, the first dip below a threshold and
//! the parabolic vertex. One YIN, two ways to feed it a difference function.

/// The cumulative mean normalised difference of `d` (`d[0]` is unused) into `dn`:
/// `dn[0] = 1`, `dn[t] = d[t] * t / sum(d[1..=t])`.
pub(crate) fn cmndf(d: &[f32], dn: &mut [f32]) {
    dn[0] = 1.0;
    let mut running = 0.0f32;
    for (tau, (out, &d)) in dn.iter_mut().zip(d).enumerate().skip(1) {
        running += d;
        *out = if running > 0.0 {
            d * tau as f32 / running
        } else {
            1.0
        };
    }
}

/// The first dip at or after `from`: the first lag below `threshold`, walked down to
/// its local minimum. A caller wanting the next dip steps over the rest of the run
/// (`dn[t] < threshold`) first.
pub(crate) fn next_dip(dn: &[f32], from: usize, tau_max: usize, threshold: f32) -> Option<usize> {
    let mut tau = from;
    while tau < tau_max {
        if dn[tau] < threshold {
            while tau + 1 < tau_max && dn[tau + 1] < dn[tau] {
                tau += 1;
            }
            return Some(tau);
        }
        tau += 1;
    }
    None
}

/// The vertex of the parabola through the minimum and its neighbours (of any curve:
/// the offline path fits the normalised difference, the tracker the plain one, which
/// is far truer for a sine near the ceiling).
pub(crate) fn parabolic(dn: &[f32], tau: usize) -> f32 {
    if tau == 0 || tau + 1 >= dn.len() {
        return tau as f32;
    }
    let (a, b, c) = (dn[tau - 1], dn[tau], dn[tau + 1]);
    let denom = a - 2.0 * b + c;
    // At a local minimum the offset is within 0.5, so the guards only act on a lag that is
    // not one (the tracker's range-limited picks), never on `detect_root`'s dips.
    if denom <= 1e-12 {
        tau as f32
    } else {
        tau as f32 + (0.5 * (a - c) / denom).clamp(-1.0, 1.0)
    }
}

/// `d[t] = sum_j (x[j] - x[j - t])^2` over the newest `w` samples of `hist`, for
/// `t` in `1..d.len()` (`d[0]` is 0). Needs `hist.len() >= w + d.len() - 1`. Eight
/// independent sums so the compiler vectorises it; the order is fixed, so the
/// result never depends on anything but the samples.
pub(crate) fn difference(hist: &[f32], w: usize, d: &mut [f32]) {
    let end = hist.len();
    let base = &hist[end - w..];
    d[0] = 0.0;
    for (tau, out) in d.iter_mut().enumerate().skip(1) {
        let lag = &hist[end - w - tau..end - tau];
        let mut acc = [0.0f32; 8];
        let ((bc, bt), (lc, lt)) = (base.as_chunks::<8>(), lag.as_chunks::<8>());
        let tail: f32 = bt.iter().zip(lt).map(|(a, b)| (a - b) * (a - b)).sum();
        for (a, b) in bc.iter().zip(lc) {
            for k in 0..8 {
                let e = a[k] - b[k];
                acc[k] += e * e;
            }
        }
        *out = acc.iter().sum::<f32>() + tail;
    }
}
