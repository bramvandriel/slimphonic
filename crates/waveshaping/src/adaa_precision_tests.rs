//! How far each first-order ADAA output sits from the exact divided difference, computed in
//! f64 from the same curve: the rounding noise a difference quotient adds on a driven peak.

use super::*;
use std::f64::consts::{LN_2, TAU};

/// A shaper's curve and antiderivative in f64: the exact intended output of [`Adaa`].
#[derive(Clone)]
enum Exact {
    HardClip,
    SoftClip,
    Tanh,
    Tube,
    Diode,
    Driven(f64),
    /// The curve's table values; F is summed from them cell by cell, independent of the
    /// shaper's own quadratic formula.
    Custom(Vec<f64>),
}

fn ln_cosh_exact(v: f64) -> f64 {
    let a = v.abs();
    if a < 4.0 {
        let s = (0.5 * a).sinh();
        (2.0 * s * s).ln_1p()
    } else {
        a + (-2.0 * a).exp().ln_1p() - LN_2
    }
}

fn lookup_exact(table: &[f64], x: f64) -> f64 {
    let pos = x.clamp(-1.0, 1.0) * CENTRE as f64 + CENTRE as f64;
    let i0 = (pos.floor() as usize).min(CUSTOM_CURVE_TABLE_LEN - 2);
    table[i0] + (table[i0 + 1] - table[i0]) * (pos - i0 as f64)
}

/// ∫₀ˣ of the linear interpolation of `table`, whole cells summed from the centre outward.
fn custom_integral_exact(table: &[f64], x: f64) -> f64 {
    let sign = x.signum();
    let a = x.abs();
    let h = CELL_WIDTH;
    let mut sum = 0.0;
    let mut lo = 0.0f64;
    while lo + h <= a {
        let i = CENTRE + (lo / h).round() as usize;
        let (f0, f1) = if sign > 0.0 {
            (table[i], table[i + 1])
        } else {
            (table[2 * CENTRE - i], table[2 * CENTRE - i - 1])
        };
        sum += 0.5 * (f0 + f1) * h;
        lo += h;
    }
    sum += 0.5 * (lookup_exact(table, sign * lo) + lookup_exact(table, x)) * (a - lo);
    sign * sum
}

impl Exact {
    fn eval(&self, x: f64) -> f64 {
        match self {
            Exact::HardClip => x.clamp(-1.0, 1.0),
            Exact::SoftClip => x.clamp(-1.0, 1.0) * (1.0 - x.clamp(-1.0, 1.0).powi(2) / 3.0),
            Exact::Tanh => x.tanh(),
            Exact::Tube => (x + 0.3).tanh() - 0.3f64.tanh(),
            Exact::Diode => x.clamp(-1.0, 0.7),
            Exact::Driven(g) => (g * x).tanh() / g,
            Exact::Custom(eval) => lookup_exact(eval, x),
        }
    }

    fn antiderivative(&self, x: f64) -> f64 {
        match self {
            Exact::HardClip => {
                if x.abs() > 1.0 {
                    x.abs() - 0.5
                } else {
                    0.5 * x * x
                }
            }
            Exact::SoftClip => {
                let c = x.clamp(-1.0, 1.0);
                0.5 * c * c - c.powi(4) / 12.0 + (x - c) * (2.0 / 3.0) * c.signum()
            }
            Exact::Tanh => ln_cosh_exact(x),
            Exact::Tube => ln_cosh_exact(x + 0.3) - ln_cosh_exact(0.3) - 0.3f64.tanh() * x,
            Exact::Driven(g) => ln_cosh_exact(g * x) / (g * g),
            Exact::Diode => {
                if x > 0.7 {
                    0.7 * x - 0.245
                } else if x < -1.0 {
                    -x - 0.5
                } else {
                    0.5 * x * x
                }
            }
            Exact::Custom(eval) => {
                let last = CUSTOM_CURVE_TABLE_LEN - 1;
                if x > 1.0 {
                    custom_integral_exact(eval, 1.0) + eval[last] * (x - 1.0)
                } else if x < -1.0 {
                    custom_integral_exact(eval, -1.0) + eval[0] * (x + 1.0)
                } else {
                    custom_integral_exact(eval, x)
                }
            }
        }
    }

    fn quotient(&self, x: f64, p: f64) -> f64 {
        if x == p {
            self.eval(x)
        } else {
            (self.antiderivative(x) - self.antiderivative(p)) / (x - p)
        }
    }
}

fn custom() -> CustomCurveWaveshaper {
    let mut points = [curve::CurvePoint {
        id: 0,
        time: 0.0,
        value: 0.0,
        tension: 0.0,
        kind: curve::PointKind::Smooth,
    }; CUSTOM_CURVE_MAX_POINTS];
    let n = sanitize_custom_curve(DEFAULT_CUSTOM_CURVE, &mut points);
    let mut shaper = CustomCurveWaveshaper::new();
    shaper.rebuild(&points[..n]);
    shaper
}

fn exact_custom(shaper: &CustomCurveWaveshaper) -> Exact {
    let widen = |t: &[f32]| t.iter().map(|&v| f64::from(v)).collect();
    Exact::Custom(widen(&shaper.eval_table))
}

/// An error in dB re `peak`, floored so a bit-exact run prints a number.
fn db(error: f64, peak: f64) -> f64 {
    20.0 * (error.max(1e-30) / peak).log10()
}

#[derive(Debug)]
struct Stats {
    rms_db: f64,
    max_db: f64,
    /// Share of samples within the old fallback gap (1e-5) of their predecessor.
    near_equal_share: f64,
}

fn measure<W: Waveshaper>(shaper: W, exact: &Exact, signal: &[f32]) -> Stats {
    let mut adaa = Adaa::new(shaper);
    let peak = signal
        .iter()
        .fold(0.0f64, |m, &x| m.max(f64::from(x).abs()));
    let (mut sum_sq, mut max, mut near, mut p) = (0.0f64, 0.0f64, 0usize, None);
    for &x in signal {
        let y = f64::from(adaa.process(x));
        let want = match p {
            Some(p) => exact.quotient(f64::from(x), p),
            None => exact.eval(f64::from(x)),
        };
        if p.is_some_and(|p| (f64::from(x) - p).abs() <= 1e-5) {
            near += 1;
        }
        let e = (y - want).abs();
        sum_sq += e * e;
        max = max.max(e);
        p = Some(f64::from(x));
    }
    Stats {
        rms_db: db((sum_sq / signal.len() as f64).sqrt(), peak),
        max_db: db(max, peak),
        near_equal_share: near as f64 / signal.len() as f64,
    }
}

fn sine(hz: f64, rate: f64, amplitude: f64, seconds: f64) -> Vec<f32> {
    (0..(rate * seconds) as usize)
        .map(|n| (amplitude * (TAU * hz * n as f64 / rate).sin()) as f32)
        .collect()
}

/// Uniform white noise with the RMS of `dbfs`, from a fixed xorshift stream.
fn noise(dbfs: f64, len: usize) -> Vec<f32> {
    let amplitude = 10f64.powf(dbfs / 20.0) * 3f64.sqrt();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) as f32 * amplitude as f32
        })
        .collect()
}

/// The loud cases (worst for the quotient: slow peaks near full scale), then the quiet one.
fn cases() -> Vec<(&'static str, Vec<f32>, bool)> {
    vec![
        (
            "sine 50 Hz full scale, 48 kHz",
            sine(50.0, 48e3, 1.0, 1.0),
            true,
        ),
        (
            "sine 50 Hz full scale, 192 kHz",
            sine(50.0, 192e3, 1.0, 1.0),
            true,
        ),
        (
            "sine 50 Hz x3 driven, 48 kHz",
            sine(50.0, 48e3, 3.0, 1.0),
            true,
        ),
        (
            "sine 50 Hz x3 driven, 192 kHz",
            sine(50.0, 192e3, 3.0, 1.0),
            true,
        ),
        ("noise -12 dBFS", noise(-12.0, 96_000), true),
        (
            "sine 1 kHz at -40 dBFS",
            sine(1000.0, 48e3, 0.01, 1.0),
            false,
        ),
        (
            "sine 1 kHz at -40 dBFS, 192 kHz",
            sine(1000.0, 192e3, 0.01, 1.0),
            false,
        ),
    ]
}

/// One shaper's results: case name, whether it is a loud case, the stats.
type Rows = Vec<(&'static str, bool, Stats)>;

fn run_case<W: Waveshaper>(make: impl Fn() -> W, exact: &Exact) -> Rows {
    cases()
        .into_iter()
        .map(|(name, signal, loud)| (name, loud, measure(make(), exact, &signal)))
        .collect()
}

/// Every [`Waveshaper`] the crate offers, with its exact twin.
fn every_shaper() -> Vec<(&'static str, Rows)> {
    let c = custom();
    let exact_c = exact_custom(&c);
    vec![
        ("HardClip", run_case(|| HardClip, &Exact::HardClip)),
        (
            "SoftClipCubic",
            run_case(|| SoftClipCubic, &Exact::SoftClip),
        ),
        (
            "TanhSaturate",
            run_case(TanhSaturate::default, &Exact::Tanh),
        ),
        (
            "AsymmetricTube",
            run_case(AsymmetricTube::default, &Exact::Tube),
        ),
        ("DiodeClip", run_case(DiodeClip::default, &Exact::Diode)),
        (
            "DrivenTanh x2",
            run_case(|| DrivenTanh::new(2.0), &Exact::Driven(2.0)),
        ),
        (
            "DrivenTanh x3",
            run_case(|| DrivenTanh::new(3.0), &Exact::Driven(3.0)),
        ),
        ("CustomCurve", run_case(custom, &exact_c)),
    ]
}

/// The loud cases must sit at or below -110 dB re the signal's peak, the quiet one at or
/// below -100 dB (measured: about -145 dB everywhere, the f32 output's own rounding).
#[test]
fn every_shaper_matches_the_exact_quotient_on_loud_and_quiet_signals() {
    for (shaper, rows) in every_shaper() {
        for (case, loud, s) in rows {
            println!(
                "{shaper:15} {case:34} rms {:7.1} dB  max {:7.1} dB  near-equal {:5.2}%",
                s.rms_db,
                s.max_db,
                s.near_equal_share * 100.0
            );
            let bound = if loud { -110.0 } else { -100.0 };
            assert!(s.max_db <= bound, "{shaper}, {case}: {s:?}");
        }
    }
}

/// Runs `signal` through `adaa`, calling `change` on the shaper at sample `at`, and checks
/// each sample after it against the hull of both curves over the segment it differenced.
fn assert_no_spike_when_the_curve_changes<W: Waveshaper>(
    mut adaa: Adaa<W>,
    change: impl FnOnce(&mut W),
    old_eval: impl Fn(f32) -> f32,
    new_eval: impl Fn(f32) -> f32,
) {
    let signal = sine(50.0, 48e3, 0.9, 0.05);
    let at = signal.len() / 2;
    let mut change = Some(change);
    for (n, &x) in signal.iter().enumerate() {
        if n == at {
            change.take().expect("changed once")(adaa.shaper_mut());
        }
        let y = adaa.process(x);
        if n >= at {
            let p = signal[n - 1];
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for k in 0..=16 {
                let t = p + (x - p) * k as f32 / 16.0;
                for v in [old_eval(t), new_eval(t)] {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
            assert!(
                y >= lo - 1e-4 && y <= hi + 1e-4,
                "sample {n}: {y} outside {lo}..{hi}"
            );
        }
    }
}

/// A curve unlike [`custom`]'s: a gentle line from -0.2 to 0.9.
fn tilted_custom() -> CustomCurveWaveshaper {
    let point = |id, time, value| curve::CurvePoint {
        id,
        time,
        value,
        tension: 0.0,
        kind: curve::PointKind::Smooth,
    };
    let mut shaper = CustomCurveWaveshaper::new();
    shaper.rebuild(&[point(0, -1.0, -0.2), point(1, 1.0, 0.9)]);
    shaper
}

#[test]
fn a_changed_curve_mid_stream_makes_no_spike() {
    let (old, new) = (custom(), tilted_custom());
    assert_no_spike_when_the_curve_changes(
        Adaa::new(custom()),
        |s| *s = tilted_custom(),
        |x| old.eval(x),
        |x| new.eval(x),
    );
    assert_no_spike_when_the_curve_changes(
        Adaa::new(DrivenTanh::new(1.0)),
        |s| s.set_gain(3.0),
        |x| DrivenTanh::new(1.0).eval(x),
        |x| DrivenTanh::new(3.0).eval(x),
    );
}

/// The quotient the crate used before its antiderivative moved to f64.
struct F32Quotient {
    prev: f32,
}

impl F32Quotient {
    fn process(&mut self, x: f32) -> f32 {
        let f = |x: f32| {
            if x >= 1.0 {
                5.0 / 12.0 + (2.0 / 3.0) * (x - 1.0)
            } else if x <= -1.0 {
                5.0 / 12.0 - (2.0 / 3.0) * (x + 1.0)
            } else {
                x * x * 0.5 - x * x * x * x / 12.0
            }
        };
        let delta = x - self.prev;
        let y = if delta.abs() > 1e-5 {
            (f(x) - f(self.prev)) / delta
        } else {
            SoftClipCubic.eval((x + self.prev) * 0.5)
        };
        self.prev = x;
        y
    }
}

/// Power in dB over the bins the odd harmonics past Nyquist of a tone on bin `tone_bin` (of an
/// 8192-point FFT at 48 kHz, so it sits exactly on a bin) fold onto, a measure of the aliasing
/// the clip leaves.
fn alias_db(tone_bin: usize, amplitude: f64, mut process: impl FnMut(f32) -> f32) -> f64 {
    const LEN: usize = 8192;
    const RATE: f64 = 48_000.0;
    let hz = tone_bin as f64 * RATE / LEN as f64;
    let out: Vec<f32> = (0..LEN)
        .map(|n| process((amplitude * (TAU * hz * n as f64 / RATE).sin()) as f32))
        .collect();
    let spectrum = fft::magnitude_spectrum_db(&out, &fft::hann_window(LEN));
    let mut power = 0.0;
    for k in (3..=41).step_by(2).filter(|k| k * tone_bin > LEN / 2) {
        let folded = (k * tone_bin) % LEN;
        let bin = folded.min(LEN - folded);
        power += 10f64.powf(f64::from(spectrum[bin]) / 10.0);
    }
    10.0 * power.log10()
}

/// The aliasing is the old quotient's, within half a dB, at three tones and levels (5 kHz at
/// 1.5, 3.5 kHz at 2.5, 6.4 kHz at 1.2: measured identical to 0.01 dB).
#[test]
fn the_f64_quotient_aliases_no_more_than_the_f32_one_through_the_cubic_clip() {
    for (bin, amplitude) in [(864, 1.5), (600, 2.5), (1100, 1.2)] {
        let mut old = F32Quotient { prev: 0.0 };
        let mut new = Adaa::new(SoftClipCubic);
        let old_db = alias_db(bin, amplitude, |x| old.process(x));
        let new_db = alias_db(bin, amplitude, |x| new.process(x));
        println!("bin {bin}: alias power f32 quotient {old_db:.2} dB, f64 quotient {new_db:.2} dB");
        assert!(
            (old_db - new_db).abs() < 0.5,
            "bin {bin}: old {old_db} dB, new {new_db} dB"
        );
    }
}

/// A custom curve with sharp corners, through the origin.
fn cornered_custom() -> CustomCurveWaveshaper {
    let point = |id, time, value, kind| curve::CurvePoint {
        id,
        time,
        value,
        tension: 0.0,
        kind,
    };
    use curve::PointKind::Corner;
    let mut shaper = CustomCurveWaveshaper::new();
    shaper.rebuild(&[
        point(0, -1.0, -1.0, Corner),
        point(1, -0.4, 0.5, Corner),
        point(2, 0.0, 0.0, Corner),
        point(3, 0.3, -0.7, Corner),
        point(4, 1.0, 1.0, Corner),
    ]);
    shaper
}

/// One shaper under test: a fresh [`Adaa`] as a closure, its f64 curve, the places its curve
/// changes piece, and whether its curve is zero at zero (so a tail through it must stay
/// quiet).
struct Subject {
    name: &'static str,
    make: Box<dyn Fn() -> Box<dyn FnMut(f32) -> f32>>,
    exact: Exact,
    breaks: Vec<f64>,
}

fn boxed<W: Waveshaper + Clone + 'static>(
    shaper: W,
) -> Box<dyn Fn() -> Box<dyn FnMut(f32) -> f32>> {
    Box::new(move || {
        let mut adaa = Adaa::new(shaper.clone());
        Box::new(move |x| adaa.process(x))
    })
}

fn subjects() -> Vec<Subject> {
    let nodes: Vec<f64> = (0..CUSTOM_CURVE_TABLE_LEN)
        .map(|i| (i as f64 - CENTRE as f64) / CENTRE as f64)
        .collect();
    let mut all = vec![
        (
            "HardClip",
            boxed(HardClip),
            Exact::HardClip,
            vec![-1.0, 1.0],
        ),
        (
            "SoftClipCubic",
            boxed(SoftClipCubic),
            Exact::SoftClip,
            vec![-1.0, 1.0],
        ),
        (
            "TanhSaturate",
            boxed(TanhSaturate::default()),
            Exact::Tanh,
            vec![],
        ),
        (
            "AsymmetricTube",
            boxed(AsymmetricTube::default()),
            Exact::Tube,
            vec![],
        ),
        (
            "DiodeClip",
            boxed(DiodeClip::default()),
            Exact::Diode,
            vec![-1.0, 0.7],
        ),
        (
            "DrivenTanh x3",
            boxed(DrivenTanh::new(3.0)),
            Exact::Driven(3.0),
            vec![],
        ),
    ];
    for (name, shaper) in [
        ("CustomCurve", custom()),
        ("CustomCurve, corners", cornered_custom()),
    ] {
        let exact = exact_custom(&shaper);
        let make: Box<dyn Fn() -> Box<dyn FnMut(f32) -> f32>> = Box::new(move || {
            let mut adaa = Adaa::new(clone_custom(&shaper));
            Box::new(move |x| adaa.process(x))
        });
        all.push((name, make, exact, nodes.clone()));
    }
    all.into_iter()
        .map(|(name, make, exact, breaks)| Subject {
            name,
            make,
            exact,
            breaks,
        })
        .collect()
}

fn clone_custom(s: &CustomCurveWaveshaper) -> CustomCurveWaveshaper {
    CustomCurveWaveshaper {
        eval_table: s.eval_table.clone(),
        antideriv_table: s.antideriv_table.clone(),
    }
}

/// `(1 / (b - a))` times the integral of the curve from `a` to `b`, by Simpson's rule on the
/// curve alone (f64), split at `breaks` so no panel straddles a corner: the box filter ADAA
/// stands for, computed without any antiderivative.
fn box_filter(exact: &Exact, breaks: &[f64], p: f64, x: f64) -> f64 {
    if p == x {
        return exact.eval(x);
    }
    let (lo, hi) = (p.min(x), p.max(x));
    let mut edges = vec![lo];
    edges.extend(breaks.iter().copied().filter(|&c| c > lo && c < hi));
    edges.push(hi);
    let mut integral = 0.0;
    for w in edges.windows(2) {
        let n = 2 * (((w[1] - w[0]) / 0.02).ceil() as usize).max(4);
        let h = (w[1] - w[0]) / n as f64;
        let mut sum = exact.eval(w[0]) + exact.eval(w[1]);
        for i in 1..n {
            sum += exact.eval(w[0] + h * i as f64) * if i % 2 == 1 { 4.0 } else { 2.0 };
        }
        integral += sum * h / 3.0;
    }
    integral / (hi - lo)
}

/// Both samples of a pair through a fresh [`Adaa`] against the box filter between them.
/// Returns the error, in absolute terms.
fn pair_error(subject: &Subject, p: f32, x: f32) -> f64 {
    let mut process = (subject.make)();
    process(p);
    let y = f64::from(process(x));
    (y - box_filter(&subject.exact, &subject.breaks, f64::from(p), f64::from(x))).abs()
}

/// The bound for the output of one quotient, against Simpson's own error (2e-8 at the widest
/// gap) and the f32 rounding of the output (6e-8 of its size).
fn pair_bound(want: f64) -> f64 {
    2e-7 + 1e-7 * want.abs()
}

/// Every shaper's ADAA output is the mean of its curve between the two samples, computed by
/// numerical integration of the curve alone: the reference that shares nothing with the
/// antiderivative under test. Random pairs over -3..3 with gaps from 1e-7 to 6.
#[test]
fn adaa_equals_the_box_filtered_shaper() {
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f64 / (1u64 << 53) as f64
    };
    for subject in subjects() {
        let mut worst = 0.0f64;
        for _ in 0..4000 {
            let p = (next() * 6.0 - 3.0) as f32;
            let gap = 10f64.powf(-7.0 + 7.8 * next()) * if next() < 0.5 { 1.0 } else { -1.0 };
            let x = (f64::from(p) + gap) as f32;
            let err = pair_error(&subject, p, x);
            let want = box_filter(&subject.exact, &subject.breaks, f64::from(p), f64::from(x));
            worst = worst.max(err / pair_bound(want));
            assert!(
                err <= pair_bound(want),
                "{}: {p} -> {x}: error {err}",
                subject.name
            );
        }
        println!(
            "{:22} worst error as a share of its bound {worst:.3}",
            subject.name
        );
    }
}

/// A gap of one f32 ulp (and of ten) on each side of every place a curve changes piece, and
/// across it: the quotient must meet the box filter where the formulas join (the Custom
/// curve's table nodes, the clips' corners, the series switch at |x| = `SERIES_BELOW`).
#[test]
fn a_one_ulp_gap_at_every_piece_boundary_matches_the_box_filter() {
    // The tanh family's switch from series to exp form: at 0.3, and at 0.1 for the gain of 3.
    let extra = [
        SERIES_BELOW,
        -SERIES_BELOW,
        SERIES_BELOW / 3.0,
        -SERIES_BELOW / 3.0,
        0.0,
    ];
    for subject in subjects() {
        let mut places: Vec<f64> = subject.breaks.iter().copied().step_by(7).collect();
        places.extend(subject.breaks.iter().copied().take(3));
        places.extend(extra.iter().copied());
        for c in places {
            let c = c as f32;
            let (below, above) = (c.next_down(), c.next_up());
            for (p, x) in [
                (c, above),
                (below, c),
                (below, above),
                (c, (0..10).fold(above, |v, _| v.next_up())),
            ] {
                let err = pair_error(&subject, p, x);
                assert!(err <= 4e-7, "{}: {p} -> {x}: error {err}", subject.name);
            }
        }
    }
}

/// A sine falling from -100 dBFS to -320 dBFS through every shaper stays as quiet as its input:
/// at no sample does the output pass four times the larger of the two inputs it differenced
/// (plus 1e-30). A shaper whose antiderivative carries an offset reads that offset's rounding,
/// divided by a gap that keeps shrinking, as a burst. Returns the worst ratio per shaper.
fn worst_tail_ratio(subject: &Subject, rate: f64) -> f64 {
    let n = (2.0 * rate) as usize;
    let mut process = (subject.make)();
    let mut prev = 0.0f32;
    let mut worst = 0.0f64;
    for i in 0..n {
        let db = -100.0 - 220.0 * i as f64 / n as f64;
        let x = (10f64.powf(db / 20.0) * (TAU * 50.0 * i as f64 / rate).sin()) as f32;
        let y = f64::from(process(x)).abs();
        let allowed = 4.0 * f64::from(x.abs().max(prev.abs())) + 1e-30;
        worst = worst.max(y / allowed);
        prev = x;
    }
    worst
}

#[test]
fn a_decaying_tail_stays_as_quiet_as_its_input() {
    for subject in subjects() {
        for rate in [48e3, 192e3] {
            let worst = worst_tail_ratio(&subject, rate);
            println!(
                "{:22} {rate} Hz: worst output / allowed {worst:.3e}",
                subject.name
            );
            assert!(worst <= 1.0, "{} at {rate} Hz: {worst}", subject.name);
        }
    }
}

/// What `Adaa::process` computes without the remembered antiderivative.
fn uncached<W: Waveshaper>(shaper: &W, prev: Option<f32>, x: f32) -> f32 {
    match prev {
        None => shaper.eval(x),
        Some(p) => {
            let delta = f64::from(x) - f64::from(p);
            if delta != 0.0 {
                ((shaper.antiderivative(x) - shaper.antiderivative(p)) / delta) as f32
            } else {
                shaper.eval(x)
            }
        }
    }
}

#[test]
fn a_cached_antiderivative_is_bit_identical_and_dies_with_a_shaper_change() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut cached = Adaa::new(DrivenTanh::new(1.0));
    let mut plain = DrivenTanh::new(1.0);
    let mut custom_cached = Adaa::new(custom());
    let mut custom_plain = custom();
    let mut prev = None;
    for n in 0..20_000 {
        // Mostly repeated and slowly moving values, so the equal-sample branch runs too.
        let x = match n % 5 {
            0 => prev.unwrap_or(0.1),
            _ => (next() * 4.0 - 2.0) as f32,
        };
        if next() < 0.2 {
            let g = 0.5 + 3.0 * next() as f32;
            cached.shaper_mut().set_gain(g);
            plain.set_gain(g);
        }
        if next() < 0.05 {
            custom_cached.shaper_mut().rebuild(&[]);
            custom_plain.rebuild(&[]);
        } else if next() < 0.05 {
            *custom_cached.shaper_mut() = tilted_custom();
            custom_plain = tilted_custom();
        }
        if next() < 0.01 {
            cached.reset();
            custom_cached.reset();
            prev = None;
        }
        assert_eq!(
            cached.process(x).to_bits(),
            uncached(&plain, prev, x).to_bits(),
            "tanh {n}"
        );
        assert_eq!(
            custom_cached.process(x).to_bits(),
            uncached(&custom_plain, prev, x).to_bits(),
            "custom {n}"
        );
        prev = Some(x);
    }
}

/// The tanh quotient as it was in f32, for the bench.
fn f32_tanh_quotient(x: f32, prev: f32) -> f32 {
    let ln_cosh = |x: f32| x.abs() + (-2.0 * x.abs()).exp().ln_1p() - std::f32::consts::LN_2;
    let delta = x - prev;
    if delta.abs() > 1e-5 {
        (ln_cosh(x) - ln_cosh(prev)) / delta
    } else {
        ((x + prev) * 0.5).tanh()
    }
}

/// `cargo test --release bench_ -- --ignored --nocapture`: ns per sample of the f32 quotients
/// against the f64 ones, interleaved over a driven 1 kHz sine.
#[test]
#[ignore]
fn bench_the_f64_quotient_against_the_f32_one() {
    use std::hint::black_box;
    use std::time::Instant;
    const N: usize = 4_000_000;
    let signal = sine(1000.0, 48e3, 1.5, N as f64 / 48e3);
    let time = |mut f: Box<dyn FnMut(f32) -> f32>| {
        let start = Instant::now();
        let mut acc = 0.0f32;
        for &x in &signal {
            acc += f(black_box(x));
        }
        black_box(acc);
        start.elapsed().as_nanos() as f64 / N as f64
    };
    for round in 0..3 {
        let mut old = F32Quotient { prev: 0.0 };
        let mut cubic = Adaa::new(SoftClipCubic);
        let mut prev = 0.0f32;
        let mut tanh = Adaa::new(TanhSaturate::default());
        let (a, b) = (
            time(Box::new(move |x| old.process(x))),
            time(Box::new(move |x| cubic.process(x))),
        );
        let (c, d) = (
            time(Box::new(move |x| {
                let y = f32_tanh_quotient(x, prev);
                prev = x;
                y
            })),
            time(Box::new(move |x| tanh.process(x))),
        );
        println!(
            "round {round}: cubic f32 {a:.1} ns, f64 {b:.1} ns; tanh f32 {c:.1} ns, f64 {d:.1} ns"
        );
    }
}
