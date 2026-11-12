//! Monophonic pitch estimate of a sample (YIN, de Cheveigne & Kawahara
//! 2002), used to set a Sampler's root key. Offline and allocation-happy:
//! never call it from the audio thread.

/// Integration window of one YIN frame, in samples.
const WINDOW: usize = 2048;
/// Distance between analysed frames.
const HOP: usize = 512;
/// Absolute threshold on the normalised difference function.
const THRESHOLD: f32 = 0.15;
const MIN_HZ: f32 = 30.0;
const MAX_HZ: f32 = 2000.0;
/// Frames quieter than this below the loudest frame are not where the
/// pitch is; the analysis starts at the first frame above it.
const START_DB: f32 = -30.0;
const ANALYSED_SECONDS: f32 = 2.0;
const MIN_VOICED_FRAMES: usize = 8;

/// The detected pitch: the nearest MIDI note and how far above it (in
/// cents, -50..50) the sample sits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detected {
    pub note: u8,
    pub cents: f32,
    /// Share of the analysed frames that were voiced, 0..1.
    pub confidence: f32,
    /// Share of the voiced frames within 50 cents of the median pitch, 0..1:
    /// low for a melody, a chord or an unstable sound.
    pub agreement: f32,
}

/// [`Detected::is_certain`]'s bars: nearly every frame voiced, and nearly
/// every voiced frame on the one pitch.
pub const CERTAIN_CONFIDENCE: f32 = 0.8;
pub const CERTAIN_AGREEMENT: f32 = 0.9;

impl Detected {
    /// Sure enough to set a root without asking: one steady pitch through
    /// the analysed part.
    pub fn is_certain(&self) -> bool {
        self.confidence >= CERTAIN_CONFIDENCE && self.agreement >= CERTAIN_AGREEMENT
    }
}

/// Estimate the pitch of `mono`; `None` when no clear pitch was found.
pub fn detect_root(mono: &[f32], sample_rate: u32) -> Option<Detected> {
    let sr = sample_rate as f32;
    let tau_max = (sr / MIN_HZ) as usize;
    let tau_min = ((sr / MAX_HZ) as usize).max(2);
    let need = WINDOW + tau_max + 1;
    if mono.len() < need || tau_max <= tau_min + 2 {
        return None;
    }
    let last_start = mono.len() - need;
    // A short sound has few frames at the normal hop; overlap them more.
    let hop = if last_start / HOP + 1 >= 2 * MIN_VOICED_FRAMES {
        HOP
    } else {
        HOP / 4
    };

    let rms: Vec<f32> = (0..=last_start)
        .step_by(hop)
        .map(|s| {
            let sum: f32 = mono[s..s + WINDOW].iter().map(|x| x * x).sum();
            (sum / WINDOW as f32).sqrt()
        })
        .collect();
    let peak = rms.iter().cloned().fold(0.0f32, f32::max);
    if peak < 1e-6 {
        return None;
    }
    let floor = peak * decibel::db_to_gain(START_DB);
    let first = rms.iter().position(|&r| r >= floor)?;
    let count = (((ANALYSED_SECONDS * sr) as usize).saturating_sub(WINDOW) / hop + 1)
        .min(rms.len() - first);

    let mut scratch = Scratch::new(WINDOW + tau_max + 1);
    let mut freqs = Vec::new();
    for k in first..first + count {
        let start = k * hop;
        if let Some(tau) = scratch.yin_period(&mono[start..start + need], tau_min, tau_max) {
            freqs.push(sr / tau);
        }
    }
    if freqs.len() < MIN_VOICED_FRAMES {
        return None;
    }
    let confidence = freqs.len() as f32 / count as f32;
    freqs.sort_by(|a, b| a.total_cmp(b));
    let hz = freqs[freqs.len() / 2];
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let near = freqs
        .iter()
        .filter(|&&f| (1200.0 * (f / hz).log2()).abs() <= 50.0)
        .count();
    let agreement = near as f32 / freqs.len() as f32;
    let note = midi.round();
    if !(0.0..=127.0).contains(&note) {
        return None;
    }
    Some(Detected {
        note: note as u8,
        cents: (midi - note) * 100.0,
        confidence,
        agreement,
    })
}

struct Scratch {
    size: usize,
    a_re: Vec<f32>,
    a_im: Vec<f32>,
    b_re: Vec<f32>,
    b_im: Vec<f32>,
    d: Vec<f32>,
}

impl Scratch {
    fn new(len: usize) -> Self {
        let size = fft::next_pow2(len);
        Scratch {
            size,
            a_re: vec![0.0; size],
            a_im: vec![0.0; size],
            b_re: vec![0.0; size],
            b_im: vec![0.0; size],
            d: Vec::new(),
        }
    }

    /// The period in samples of one frame (`frame` is `WINDOW + tau_max + 1`
    /// long), or `None` when no lag passes the threshold.
    fn yin_period(&mut self, frame: &[f32], tau_min: usize, tau_max: usize) -> Option<f32> {
        // r(tau) = sum_j x[j] x[j + tau], by FFT cross-correlation.
        self.a_re.fill(0.0);
        self.a_im.fill(0.0);
        self.b_re.fill(0.0);
        self.b_im.fill(0.0);
        self.a_re[..WINDOW].copy_from_slice(&frame[..WINDOW]);
        self.b_re[..frame.len()].copy_from_slice(frame);
        fft::fft_in_place(&mut self.a_re, &mut self.a_im);
        fft::fft_in_place(&mut self.b_re, &mut self.b_im);
        for i in 0..self.size {
            // conj(A) * B
            let (ar, ai) = (self.a_re[i], -self.a_im[i]);
            let (br, bi) = (self.b_re[i], self.b_im[i]);
            self.a_re[i] = ar * br - ai * bi;
            self.a_im[i] = ar * bi + ai * br;
        }
        fft::ifft_real_in_place(&mut self.a_re, &mut self.a_im);

        // d(tau) = E(0..W) + E(tau..tau+W) - 2 r(tau), energies by running sum.
        let sq: Vec<f64> = frame.iter().map(|&x| x as f64 * x as f64).collect();
        let mut e_tau: f64 = sq[..WINDOW].iter().sum();
        let e0 = e_tau;
        self.d.clear();
        self.d.push(0.0);
        for tau in 1..=tau_max {
            e_tau += sq[WINDOW + tau - 1] - sq[tau - 1];
            let v = (e0 + e_tau - 2.0 * self.a_re[tau] as f64).max(0.0);
            self.d.push(v as f32);
        }

        // Cumulative mean normalised difference.
        let mut running = 0.0f32;
        let mut dn = vec![1.0f32; tau_max + 1];
        for (tau, (out, &d)) in dn.iter_mut().zip(&self.d).enumerate().skip(1) {
            running += d;
            *out = if running > 0.0 {
                d * tau as f32 / running
            } else {
                1.0
            };
        }

        let mut tau = tau_min;
        while tau < tau_max {
            if dn[tau] < THRESHOLD {
                while tau + 1 < tau_max && dn[tau + 1] < dn[tau] {
                    tau += 1;
                }
                return Some(parabolic(&dn, tau));
            }
            tau += 1;
        }
        None
    }
}

/// The vertex of the parabola through the minimum and its neighbours.
fn parabolic(dn: &[f32], tau: usize) -> f32 {
    if tau == 0 || tau + 1 >= dn.len() {
        return tau as f32;
    }
    let (a, b, c) = (dn[tau - 1], dn[tau], dn[tau + 1]);
    let denom = a - 2.0 * b + c;
    if denom.abs() < 1e-12 {
        tau as f32
    } else {
        tau as f32 + 0.5 * (a - c) / denom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn tone(hz: f32, partials: &[f32], seconds: f32) -> Vec<f32> {
        (0..(SR as f32 * seconds) as usize)
            .map(|i| {
                let t = i as f32 / SR as f32;
                partials
                    .iter()
                    .enumerate()
                    .map(|(h, a)| a * (std::f32::consts::TAU * hz * (h + 1) as f32 * t).sin())
                    .sum::<f32>()
                    * 0.2
            })
            .collect()
    }

    #[test]
    fn an_a2_sine_reads_a2_within_5_cents() {
        let d = detect_root(&tone(110.0, &[1.0], 1.0), SR).unwrap();
        assert_eq!(d.note, 45);
        assert!(d.cents.abs() < 5.0, "{}", d.cents);
    }

    #[test]
    fn c5_with_strong_2nd_and_3rd_harmonics_reads_c5_not_an_octave_up() {
        let d = detect_root(&tone(523.25, &[0.3, 1.0, 0.8], 1.0), SR).unwrap();
        assert_eq!(d.note, 72);
        assert!(d.cents.abs() < 10.0, "{}", d.cents);
    }

    #[test]
    fn a_tone_44_cents_sharp_reports_the_cents() {
        let hz = 220.0 * 2f32.powf(0.44 / 12.0);
        let d = detect_root(&tone(hz, &[1.0], 1.0), SR).unwrap();
        assert_eq!(d.note, 57);
        assert!((d.cents - 44.0).abs() < 5.0, "{}", d.cents);
    }

    /// A steady tone is certain; a melody (two notes, half the time each)
    /// is found but not certain.
    #[test]
    fn a_steady_tone_is_certain_and_a_melody_is_not() {
        assert!(detect_root(&tone(220.0, &[1.0, 0.4], 1.0), SR)
            .unwrap()
            .is_certain());
        let mut melody = tone(220.0, &[1.0], 0.5);
        melody.extend(tone(330.0, &[1.0], 0.5));
        melody.extend(tone(220.0, &[1.0], 0.5));
        melody.extend(tone(330.0, &[1.0], 0.5));
        let found = detect_root(&melody, SR).unwrap();
        assert!(!found.is_certain(), "{found:?}");
    }

    #[test]
    fn noise_reads_none() {
        let mut s = 12345u32;
        let noise: Vec<f32> = (0..SR as usize)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                (s >> 8) as f32 / (1u32 << 23) as f32 - 1.0
            })
            .collect();
        assert_eq!(detect_root(&noise, SR), None);
    }

    #[test]
    fn silence_reads_none() {
        assert_eq!(detect_root(&vec![0.0; SR as usize], SR), None);
    }

    #[test]
    fn a_short_sound_still_reads() {
        let d = detect_root(&tone(440.0, &[1.0], 0.15), SR).unwrap();
        assert_eq!(d.note, 69);
    }

    #[test]
    #[cfg(not(debug_assertions))]
    fn detection_is_fast() {
        let x = tone(110.0, &[1.0, 0.5], 2.0);
        let t = std::time::Instant::now();
        detect_root(&x, SR).unwrap();
        assert!(t.elapsed().as_millis() < 200, "{:?}", t.elapsed());
    }
}
