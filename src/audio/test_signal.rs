//! A test signal whose every stretch names where in it it came from, and
//! the search that reads that position back out of rendered audio.

/// Frame `i` of the signal: three incommensurate sines, no two stretches
/// of a few hundred frames alike, slow enough that a fractional start
/// interpolates close to its nearest frame.
pub(crate) fn frame(i: usize) -> f32 {
    let t = i as f64;
    (0.2 * (t * 0.0131).sin() + 0.15 * (t * 0.0457).sin() + 0.1 * (t * 0.1003).sin()) as f32
}

/// `frames` frames of `frame`, interleaved stereo.
pub(crate) fn stereo(frames: usize) -> Vec<f32> {
    (0..frames).flat_map(|i| [frame(i), frame(i)]).collect()
}

/// Which signal frame `rendered` (one channel) starts at, searched within
/// `radius` of `near`, at whatever gain the mix applied: the start whose
/// best-fitting scaled copy of the signal leaves the least residual.
/// `None` for silence.
pub(crate) fn locate(rendered: &[f32], near: usize, radius: usize) -> Option<usize> {
    let energy: f64 = rendered.iter().map(|&s| (s as f64).powi(2)).sum();
    if energy < 1e-9 {
        return None;
    }
    let residual = |start: usize| {
        let (mut xy, mut xx) = (0.0, 0.0);
        for (k, &y) in rendered.iter().enumerate() {
            let x = frame(start + k) as f64;
            xy += x * y as f64;
            xx += x * x;
        }
        energy - xy * xy / xx.max(1e-12)
    };
    (near.saturating_sub(radius)..=near + radius)
        .min_by(|&a, &b| residual(a).total_cmp(&residual(b)))
}
