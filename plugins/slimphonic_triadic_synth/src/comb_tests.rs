//! The comb on its own: tuning, the odd comb's even harmonics, the decay,
//! the limits and a NaN, through the real `CombVoice` on real lines.

use super::*;

const RATES: [f64; 3] = [44_100.0, 48_000.0, 96_000.0];
/// C1 to C7.
const NOTES: [i32; 7] = [24, 36, 48, 60, 72, 84, 96];

fn note_hz(note: i32) -> f64 {
    440.0 * 2f64.powf((note - 69) as f64 / 12.0)
}

/// A comb at `f0`, settled at its gains (one voice's lines).
struct Rig {
    lines: CombLines,
    voice: CombVoice,
    settings: CombSettings,
    f0: f64,
}

impl Rig {
    fn new(kind: CombKind, twice: bool, resonance: f64, sample_rate: f64, f0: f64) -> Self {
        let mut lines = CombLines::new(1, sample_rate);
        let settings = CombSettings::new(kind, twice, resonance, sample_rate);
        let mut voice = CombVoice::default();
        let mut l = lines.voice_mut(0);
        voice.reset(&mut l, &settings);
        voice.begin_block(&settings, f0, l.max_loop());
        let mut rig = Self {
            lines,
            voice,
            settings,
            f0,
        };
        // Past the input's fade-in after a cold start, in silence (which
        // leaves the lines empty).
        for _ in 0..(ONSET_SECS * sample_rate).ceil() as usize {
            rig.tick(0.0);
        }
        rig
    }

    fn tick(&mut self, x: f32) -> f32 {
        let mut l = self.lines.voice_mut(0);
        self.voice.process(&mut l, &self.settings, self.f0, [x, x])[0]
    }

    fn impulse_response(&mut self, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| self.tick(if i == 0 { 1.0 } else { 0.0 }))
            .collect()
    }
}

/// The spectrum of `x`, zero-padded to `n` (a power of two): (re, im).
fn spectrum(x: &[f32], n: usize) -> (Vec<f32>, Vec<f32>) {
    let mut re = vec![0.0f32; n];
    let mut im = vec![0.0f32; n];
    re[..x.len().min(n)].copy_from_slice(&x[..x.len().min(n)]);
    fft::fft_in_place(&mut re, &mut im);
    (re, im)
}

const FFT_LEN: usize = 1 << 18;

/// Where, within ±20 cents of `hz`, the response `h` (divided by `dc`, the
/// DC block's own response, which isn't part of the loop) peaks and its
/// phase crosses zero: the frequency the comb rings at there, in cents
/// from `hz`.
fn ringing_cents(h: &(Vec<f32>, Vec<f32>), dc: &(Vec<f32>, Vec<f32>), hz: f64, sr: f64) -> f64 {
    let bin_hz = sr / FFT_LEN as f64;
    let at = |k: usize| {
        let (hr, hi) = (h.0[k] as f64, h.1[k] as f64);
        let (dr, di) = (dc.0[k] as f64, dc.1[k] as f64);
        // h / dc
        let d2 = dr * dr + di * di;
        ((hr * dr + hi * di) / d2, (hi * dr - hr * di) / d2)
    };
    let lo = (hz * 2f64.powf(-20.0 / 1200.0) / bin_hz).floor() as usize;
    let hi = (hz * 2f64.powf(20.0 / 1200.0) / bin_hz).ceil() as usize;
    let mag = |k: usize| {
        let (r, i) = at(k);
        r * r + i * i
    };
    let peak = (lo..=hi)
        .max_by(|&a, &b| mag(a).total_cmp(&mag(b)))
        .unwrap();
    // The phase's zero crossing next to the peak, interpolated.
    let phase = |k: usize| {
        let (r, i) = at(k);
        i.atan2(r)
    };
    let crossing = |k: usize| phase(k) >= 0.0 && phase(k + 1) < 0.0;
    let k0 = (0..peak - lo)
        .flat_map(|d| [peak + d, peak - d - 1])
        .find(|&k| crossing(k))
        .unwrap_or_else(|| panic!("no zero crossing at {hz:.1} Hz"));
    let (p0, p1) = (phase(k0), phase(k0 + 1));
    let k = k0 as f64 + p0 / (p0 - p1);
    1200.0 * (k * bin_hz / hz).log2()
}

/// The DC block's own response at `sample_rate`.
fn dc_response(sample_rate: f64) -> (Vec<f32>, Vec<f32>) {
    let pole = 1.0 - 2.0 * PI * DC_BLOCK_HZ / sample_rate;
    let mut dc = DcBlock::default();
    let ir: Vec<f32> = (0..FFT_LEN)
        .map(|i| dc.process(if i == 0 { 1.0 } else { 0.0 }, pole))
        .collect();
    spectrum(&ir, FFT_LEN)
}

/// Both combs, once and twice, ring within 2 cents of harmonics 1-8 (C2:
/// the odd ones) from C1 to C7 at 44.1, 48 and 96 kHz, below a third of
/// the rate; above it, near Nyquist, within 3.5 (the interpolator's phase
/// error: C7's 8th harmonic at 44.1 kHz is 16.7 kHz).
#[test]
fn both_combs_ring_in_tune_from_c1_to_c7() {
    let mut report = String::new();
    let mut worst = (0.0f64, 0.0f64);
    for sr in RATES {
        let dc = dc_response(sr);
        for kind in [CombKind::All, CombKind::Odd] {
            for twice in [false, true] {
                for note in NOTES {
                    let f0 = note_hz(note);
                    let ir = Rig::new(kind, twice, 50.0, sr, f0).impulse_response(FFT_LEN);
                    let h = spectrum(&ir, FFT_LEN);
                    for k in 1..=8 {
                        if kind == CombKind::Odd && k % 2 == 0 {
                            continue;
                        }
                        let hz = k as f64 * f0;
                        let cents = ringing_cents(&h, &dc, hz, sr);
                        let (limit, slot) = if hz <= sr / 3.0 {
                            (2.0, &mut worst.0)
                        } else {
                            (3.5, &mut worst.1)
                        };
                        *slot = slot.max(cents.abs());
                        if cents.abs() > limit {
                            report += &format!(
                                "{sr} Hz {kind:?} twice {twice} note {note} harmonic {k}: \
                                 {cents:+.2} cents\n"
                            );
                        }
                    }
                }
            }
        }
    }
    println!(
        "worst {:.2} cents below a third of the rate, {:.2} above",
        worst.0, worst.1
    );
    assert!(report.is_empty(), "{report}");
}

/// The magnitude of `h` at `hz` (nearest bin, the peak being wide there).
fn level_db(h: &(Vec<f32>, Vec<f32>), hz: f64, sr: f64) -> f64 {
    let k = (hz / (sr / FFT_LEN as f64)).round() as usize;
    10.0 * ((h.0[k] as f64).powi(2) + (h.1[k] as f64).powi(2)).log10()
}

/// C2 passes the odd harmonics and holds the even ones at least 20 dB
/// under them (twice: 40), from Resonance 50 up, below a quarter of the
/// rate. Above it the damping and a high note's short loop thin the
/// troughs: C7's 6th harmonic (12.5 kHz) is 15 dB down at R 50, once.
#[test]
fn the_odd_comb_holds_the_even_harmonics_down() {
    let sr = 48_000.0;
    let mut report = String::new();
    let (mut worst, mut worst_high) = (f64::MAX, f64::MAX);
    for resonance in [50.0, 60.0, 75.0, 100.0] {
        for twice in [false, true] {
            for note in NOTES {
                let f0 = note_hz(note);
                let ir =
                    Rig::new(CombKind::Odd, twice, resonance, sr, f0).impulse_response(FFT_LEN);
                let h = spectrum(&ir, FFT_LEN);
                for k in [2, 4, 6, 8] {
                    let hz = k as f64 * f0;
                    if hz + f0 > sr / 3.0 {
                        continue;
                    }
                    let odd = 0.5 * (level_db(&h, hz - f0, sr) + level_db(&h, hz + f0, sr));
                    let drop = odd - level_db(&h, hz, sr);
                    if hz > sr / 4.0 {
                        if !twice {
                            worst_high = worst_high.min(drop);
                        }
                        continue;
                    }
                    if !twice {
                        worst = worst.min(drop);
                    }
                    if drop < if twice { 40.0 } else { 20.0 } {
                        report += &format!(
                            "R {resonance} twice {twice} note {note} harmonic {k}: {drop:.1} dB\n"
                        );
                    }
                }
            }
        }
    }
    println!(
        "even harmonics, once: at least {worst:.1} dB under the odd below a quarter of the \
         rate, {worst_high:.1} above"
    );
    assert!(report.is_empty(), "{report}");
}

/// The fundamental's decay: 60 dB in Resonance's N = 2·350^(R/100)
/// periods, at most 4 s, within 10 %. Measured after a tone at the
/// fundamental stops, from its level a period at a time.
#[test]
fn the_fundamental_decays_as_resonance_says() {
    let sr = 48_000.0;
    let mut report = String::new();
    for (kind, note, resonance) in [
        (CombKind::All, 36, 100.0),
        (CombKind::All, 60, 75.0),
        (CombKind::Odd, 60, 75.0),
        (CombKind::All, 84, 50.0),
        (CombKind::All, 84, 100.0),
        (CombKind::Odd, 72, 100.0),
    ] {
        let f0 = note_hz(note);
        let spec_t60 = (2.0 * 350f64.powf(resonance / 100.0) / f0).min(4.0);
        let mut rig = Rig::new(kind, false, resonance, sr, f0);
        let tone = (2.0 * sr) as usize;
        for i in 0..tone {
            rig.tick((2.0 * PI * f0 * i as f64 / sr).sin() as f32);
        }
        // A period's RMS at 10 % and 50 % of the expected T60 past the stop.
        let period = (sr / f0).round() as usize;
        let ring: Vec<f32> = (0..(0.6 * spec_t60 * sr) as usize + period)
            .map(|_| rig.tick(0.0))
            .collect();
        let rms_db = |t: f64| {
            let start = (t * sr) as usize;
            let w = &ring[start..start + period];
            10.0 * (w.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / period as f64).log10()
        };
        let (t1, t2) = (0.1 * spec_t60, 0.5 * spec_t60);
        let t60 = 60.0 * (t2 - t1) / (rms_db(t1) - rms_db(t2));
        let err = t60 / spec_t60 - 1.0;
        report += &format!(
            "{kind:?} note {note} R {resonance}: T60 {t60:.3} s, spec {spec_t60:.3} s, {:+.1} %\n",
            100.0 * err
        );
        assert!(err.abs() < 0.1, "{report}");
    }
    println!("{report}");
}

/// At Resonance 100 with +12 dB in (four times a full-scale oscillator,
/// noise and a saw), the comb stays finite and under the clip's ceiling.
#[test]
fn hot_input_at_full_resonance_stays_bounded() {
    for kind in [CombKind::All, CombKind::Odd] {
        for twice in [false, true] {
            let mut rig = Rig::new(kind, twice, 100.0, 48_000.0, note_hz(36));
            let mut rng = xorshift::XorShift64Star::new(7);
            let mut peak = 0.0f32;
            for i in 0..96_000 {
                let saw = ((i as f64 * 65.4 / 48_000.0).fract() * 2.0 - 1.0) as f32;
                let noise = rng.next_f32() * 2.0 - 1.0;
                let y = rig.tick(4.0 * (0.5 * saw + 0.5 * noise));
                assert!(y.is_finite());
                peak = peak.max(y.abs());
            }
            assert!(peak <= CLIP_CEILING, "{kind:?} twice {twice}: peak {peak}");
        }
    }
}

/// A NaN (or an infinity) in drops that sample and the comb plays on.
#[test]
fn a_nan_in_leaves_the_comb_playing() {
    let sr = 48_000.0;
    let f0 = note_hz(48);
    let mut rig = Rig::new(CombKind::All, true, 50.0, sr, f0);
    let sine = |i: usize| (2.0 * PI * f0 * i as f64 / sr).sin() as f32;
    for i in 0..4800 {
        rig.tick(sine(i));
    }
    for (i, bad) in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN]
        .into_iter()
        .enumerate()
    {
        assert!(rig.tick(bad).is_finite(), "bad sample {i}");
    }
    let after: Vec<f32> = (4800..9600).map(|i| rig.tick(sine(i))).collect();
    assert!(after.iter().all(|s| s.is_finite()));
    assert!(after[2400..].iter().any(|s| s.abs() > 0.5), "it plays on");
}

#[test]
fn resonance_is_a_decay_in_periods() {
    assert!((decay_periods(0.0) - 2.0).abs() < 1e-12);
    assert!((decay_periods(100.0) - 700.0).abs() < 1e-9);
    // The plan's g at R 75: 0.958 (C1, per period).
    let g = |r: f64| 10f64.powf(-3.0 / decay_periods(r));
    assert!((g(75.0) - 0.958).abs() < 0.001, "{}", g(75.0));
    assert!((g(100.0) - 0.990).abs() < 0.001);
    // Never above the ceiling, whatever the loop.
    let gains = LoopGains::new(100.0, 8_000.0, 3.0, 48_000.0, damping_coef(48_000.0));
    assert!(gains.feedback <= MAX_LOOP_GAIN);
}

/// A loop shorter than three samples (a very high note) is a whole (C1)
/// or odd (C2) multiple of a period or half period: still on the
/// harmonics.
#[test]
fn a_short_loop_is_a_multiple_that_keeps_the_harmonics() {
    let sr = 48_000.0;
    let f0 = 20_000.0;
    let period = sr / f0;
    let all = loop_samples(CombKind::All, sr, f0, 1e9);
    assert!(all >= MIN_LOOP_SAMPLES && (all / period - (all / period).round()).abs() < 1e-9);
    let odd = loop_samples(CombKind::Odd, sr, f0, 1e9);
    let halves = odd / (0.5 * period);
    assert!(odd >= MIN_LOOP_SAMPLES && (halves - halves.round()).abs() < 1e-9);
    assert_eq!(
        halves.round() as i64 % 2,
        1,
        "an odd number of half periods"
    );
}
