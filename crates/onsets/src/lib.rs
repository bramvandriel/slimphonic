//! Onset detection: where the hits are in a sample. Spectral flux on a
//! Hann-windowed STFT, an adaptive median threshold, local-maximum peak
//! picking, then each onset is moved back to the attack so a marker lands
//! on the start of the hit rather than after it.

/// How the detector looks and how much it reports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    /// STFT window length in frames (a power of two).
    pub frame: usize,
    /// Distance between windows in frames.
    pub hop: usize,
    /// `0.0..=1.0`: 1 finds the most onsets.
    pub sensitivity: f32,
    /// No two onsets closer than this.
    pub min_spacing_secs: f32,
}

impl Config {
    pub const DEFAULT: Config = Config {
        frame: 1024,
        hop: 256,
        sensitivity: 0.5,
        min_spacing_secs: 0.03,
    };
}

impl Default for Config {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Flux frames either side that the adaptive threshold's median spans.
const MEDIAN_RADIUS: usize = 8;
/// Flux frames either side that a peak must out-rank.
const PEAK_RADIUS: usize = 3;
/// The attack is the first sample at this share of the local peak.
const ATTACK_SHARE: f32 = 0.1;
/// Flux below this per spectrum bin is numerical noise, never an onset.
const MIN_FLUX_PER_BIN: f32 = 0.2;

/// Averages interleaved frames of `channels` to one channel.
pub fn mono_of(interleaved: &[f32], channels: usize) -> Vec<f32> {
    let channels = channels.max(1);
    interleaved
        .chunks_exact(channels)
        .map(|f| f.iter().sum::<f32>() / channels as f32)
        .collect()
}

/// Half-wave rectified change of the log magnitude spectrum, one value
/// per hop; the first is 0.
fn spectral_flux(mono: &[f32], config: &Config) -> Vec<f32> {
    let (frame, hop) = (config.frame, config.hop);
    let bins = frame / 2 + 1;
    let window = fft::hann_window(frame);
    let twiddles = fft::precompute_twiddles(frame);
    // Only whole windows: zero padding at the tail would read as a change.
    let count = if mono.len() >= frame {
        (mono.len() - frame) / hop + 1
    } else {
        0
    };
    let mut re = vec![0.0f32; frame];
    let mut im = vec![0.0f32; frame];
    let mut prev = vec![0.0f32; bins];
    let mut cur = vec![0.0f32; bins];
    let mut flux = Vec::with_capacity(count);
    for i in 0..count {
        let start = i * hop;
        for (k, (r, w)) in re.iter_mut().zip(&window).enumerate() {
            *r = mono[start + k] * w;
        }
        im.fill(0.0);
        fft::fft_in_place_with_twiddles(&mut re, &mut im, &twiddles);
        for (k, c) in cur.iter_mut().enumerate() {
            *c = (1.0 + 1000.0 * re[k].hypot(im[k])).ln();
        }
        flux.push(if i == 0 {
            0.0
        } else {
            cur.iter().zip(&prev).map(|(c, p)| (c - p).max(0.0)).sum()
        });
        std::mem::swap(&mut prev, &mut cur);
    }
    flux
}

fn median_around(flux: &[f32], i: usize) -> f32 {
    let lo = i.saturating_sub(MEDIAN_RADIUS);
    let hi = (i + MEDIAN_RADIUS + 1).min(flux.len());
    let mut buf = [0.0f32; 2 * MEDIAN_RADIUS + 1];
    let n = hi - lo;
    buf[..n].copy_from_slice(&flux[lo..hi]);
    buf[..n].sort_by(f32::total_cmp);
    buf[n / 2]
}

/// The first sample from `lo` that reaches a tenth of the loudest one in
/// `lo..hi`.
fn attack_of(mono: &[f32], lo: usize, hi: usize) -> usize {
    let peak = mono[lo..hi].iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let threshold = peak * ATTACK_SHARE;
    (lo..hi).find(|&j| mono[j].abs() >= threshold).unwrap_or(lo)
}

/// The onset frames of `mono`, ascending.
pub fn detect(mono: &[f32], sample_rate: u32, config: &Config) -> Vec<usize> {
    let (frame, hop) = (config.frame, config.hop);
    if mono.is_empty() || hop == 0 || !frame.is_power_of_two() {
        return Vec::new();
    }
    let flux = spectral_flux(mono, config);
    let max_flux = flux.iter().copied().fold(0.0f32, f32::max);
    let margin = (1.0 - config.sensitivity.clamp(0.0, 1.0)) * 0.5 * max_flux;
    let floor = MIN_FLUX_PER_BIN * (frame / 2 + 1) as f32;
    let spacing = (config.min_spacing_secs * sample_rate as f32).round() as usize;

    let mut onsets: Vec<usize> = Vec::new();
    for i in 1..flux.len() {
        let f = flux[i];
        if f < floor || f <= median_around(&flux, i) + margin {
            continue;
        }
        let lo = i.saturating_sub(PEAK_RADIUS);
        let hi = (i + PEAK_RADIUS + 1).min(flux.len());
        // Ties go to the earliest frame.
        let is_peak = (lo..hi).all(|j| if j < i { flux[j] < f } else { flux[j] <= f });
        if !is_peak {
            continue;
        }
        // The first window that holds the hit starts here; the attack is
        // in it, or just before it.
        let start = i * hop;
        let from = start
            .saturating_sub(hop)
            .max(onsets.last().map_or(0, |o| o + 1));
        let to = (start + frame).min(mono.len());
        if from >= to {
            continue;
        }
        let peak_at = (start.min(to - 1)..to)
            .max_by(|&a, &b| mono[a].abs().total_cmp(&mono[b].abs()))
            .unwrap_or(from)
            .max(from);
        let onset = attack_of(mono, from, peak_at + 1);
        if onsets
            .last()
            .is_none_or(|&last| onset >= last + spacing.max(1))
        {
            onsets.push(onset);
        }
    }
    onsets
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    struct Noise(u32);
    impl Noise {
        fn next(&mut self, amp: f32) -> f32 {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            ((self.0 >> 8) as f32 / (1u32 << 23) as f32 - 1.0) * amp
        }
    }

    fn noise_floor(len: usize) -> Vec<f32> {
        let mut n = Noise(1);
        (0..len).map(|_| n.next(0.001)).collect()
    }

    /// A 3 ms decaying noise click at `at`.
    fn add_click(buf: &mut [f32], at: usize) {
        let mut n = Noise(at as u32 + 5);
        for k in 0..144 {
            if let Some(s) = buf.get_mut(at + k) {
                *s += n.next(0.9) * (1.0 - k as f32 / 144.0);
            }
        }
    }

    #[test]
    fn a_click_train_finds_every_click_within_one_hop() {
        let mut buf = noise_floor(RATE as usize * 5);
        let clicks: Vec<usize> = (0..8).map(|i| 4800 + i * 24_000).collect();
        for &c in &clicks {
            add_click(&mut buf, c);
        }
        let found = detect(&buf, RATE, &Config::DEFAULT);
        assert_eq!(found.len(), 8, "{found:?}");
        for (f, c) in found.iter().zip(&clicks) {
            assert!(f.abs_diff(*c) <= 256, "{f} vs {c}");
        }
    }

    #[test]
    fn a_steady_sine_finds_no_onsets_after_its_start() {
        let buf: Vec<f32> = (0..RATE as usize * 2)
            .map(|i| (i as f32 / RATE as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.5)
            .collect();
        let found = detect(&buf, RATE, &Config::DEFAULT);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn silence_finds_none() {
        assert!(detect(&vec![0.0; 48_000], RATE, &Config::DEFAULT).is_empty());
        assert!(detect(&[], RATE, &Config::DEFAULT).is_empty());
    }

    #[test]
    fn sensitivity_one_finds_at_least_as_many_as_sensitivity_zero() {
        let mut buf = noise_floor(RATE as usize * 2);
        for (i, c) in [4800usize, 30_000, 60_000].into_iter().enumerate() {
            let mut loud = vec![0.0; 200];
            add_click(&mut loud, 0);
            for (k, s) in loud.iter().enumerate() {
                buf[c + k] += s * (0.1 + 0.4 * i as f32);
            }
        }
        let count = |sensitivity| {
            let config = Config {
                sensitivity,
                ..Config::DEFAULT
            };
            detect(&buf, RATE, &config).len()
        };
        assert!(count(1.0) >= count(0.0));
        assert!(count(1.0) >= 1);
    }

    #[test]
    fn onsets_respect_the_minimum_spacing() {
        let mut buf = noise_floor(RATE as usize);
        for i in 0..10 {
            add_click(&mut buf, 4800 + i * 1200);
        }
        let config = Config {
            sensitivity: 1.0,
            min_spacing_secs: 0.1,
            ..Config::DEFAULT
        };
        let found = detect(&buf, RATE, &config);
        assert!(!found.is_empty());
        for w in found.windows(2) {
            assert!(w[1] - w[0] >= 4800, "{found:?}");
        }
    }

    #[test]
    fn an_onset_lands_at_the_attack_not_after_it() {
        let mut buf = noise_floor(RATE as usize);
        add_click(&mut buf, 20_000);
        let found = detect(&buf, RATE, &Config::DEFAULT);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0] <= 20_000 && 20_000 - found[0] <= 64,
            "{}",
            found[0]
        );
    }

    #[test]
    fn a_drum_loop_shape_finds_kick_and_snare() {
        let mut buf = noise_floor(RATE as usize * 2);
        let mut n = Noise(9);
        // Kick, snare, kick, snare every quarter second.
        let hits = [4800usize, 16_800, 28_800, 40_800];
        for (h, &at) in hits.iter().enumerate() {
            for k in 0..9600 {
                let t = k as f32 / RATE as f32;
                let s = if h % 2 == 0 {
                    (t * 60.0 * std::f32::consts::TAU).cos() * (-t * 25.0).exp() * 0.8
                } else {
                    n.next(0.6) * (-t * 30.0).exp()
                };
                buf[at + k] += s;
            }
        }
        let found = detect(&buf, RATE, &Config::DEFAULT);
        assert_eq!(found.len(), 4, "{found:?}");
        for (f, h) in found.iter().zip(&hits) {
            assert!(f.abs_diff(*h) <= 512, "{f} vs {h}");
        }
    }

    #[test]
    fn mono_of_averages_the_channels() {
        assert_eq!(mono_of(&[1.0, 3.0, -2.0, 0.0], 2), vec![2.0, -1.0]);
        assert_eq!(mono_of(&[0.5, 0.25], 1), vec![0.5, 0.25]);
    }
}
