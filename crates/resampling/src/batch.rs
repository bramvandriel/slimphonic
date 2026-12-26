//! A high-quality sample-rate converter for offline rendering (Export) and,
//! after [`reserve`](SampleRateConverter::reserve), a live capture:
//! any rate pair, interleaved frames fed in chunks, output frame `k` sitting
//! exactly at input position `k * in_rate / out_rate`, so the signal does
//! not shift and the length is `round(n * out_rate / in_rate)`.
//!
//! The filter is [`SincKernel`] with a Kaiser window for about -120 dB
//! stopband. The pass band ends at [`PASS_FRACTION`] of the lower of the two
//! Nyquists and the stopband begins at that Nyquist, so content that would
//! alias is gone before it can fold; going down in rate the kernel widens
//! in input frames by the ratio to keep that transition band.

use crate::sinc_kernel::SincKernel;

/// Stopband attenuation the Kaiser window is designed for.
const STOPBAND_DB: f64 = 120.0;
/// Where the pass band ends, as a fraction of the lower Nyquist (20 kHz
/// of 22.05 kHz).
pub const PASS_FRACTION: f64 = 0.91;
/// Kaiser's formula for `beta` from the stopband attenuation.
const BETA: f64 = 0.1102 * (STOPBAND_DB - 8.7);
/// Kernel half-width in input frames at ratio 1: the Kaiser length
/// estimate for the transition band above, plus margin.
const HALF_TAPS_AT_UNITY: f64 = 96.0;
/// Table rows per input frame; linear interpolation between rows keeps
/// the kernel error well under the stopband.
const PHASES: usize = 4096;

/// Output length in frames for `in_frames` converted from `in_rate` to
/// `out_rate`.
pub fn output_len(in_frames: u64, in_rate: u32, out_rate: u32) -> u64 {
    let (i, o) = (in_rate as u128, out_rate as u128);
    ((in_frames as u128 * o + i / 2) / i) as u64
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// One stream's converter. Feed it with [`push`](Self::push), end it with
/// [`finish`](Self::finish).
pub struct SampleRateConverter {
    channels: usize,
    /// The rates divided by their gcd: the fraction of an output position
    /// is `rem / out_rate` exactly.
    in_rate: u64,
    out_rate: u64,
    /// `None` when the rates are equal: frames pass through.
    kernel: Option<SincKernel>,
    weights: Vec<f32>,
    /// Interleaved input from frame `buf_first` on.
    buf: Vec<f32>,
    buf_first: i64,
    total_in: u64,
    next_out: u64,
    in_rate_hz: u32,
    out_rate_hz: u32,
}

impl SampleRateConverter {
    pub fn new(channels: usize, in_rate: u32, out_rate: u32) -> Self {
        assert!(channels > 0 && in_rate > 0 && out_rate > 0);
        let g = gcd(in_rate as u64, out_rate as u64);
        let kernel = (in_rate != out_rate).then(|| {
            // Relative to the input's Nyquist; upsampling is limited by
            // the input's own.
            let scale = (out_rate as f64 / in_rate as f64).min(1.0);
            let half_taps = (HALF_TAPS_AT_UNITY / scale).ceil() as usize;
            let transition = 1.0 - PASS_FRACTION;
            SincKernel::new(scale * (1.0 - transition / 2.0), half_taps, BETA, PHASES)
        });
        let taps = kernel.as_ref().map_or(0, |k| 2 * k.half_taps());
        Self {
            channels,
            in_rate: in_rate as u64 / g,
            out_rate: out_rate as u64 / g,
            kernel,
            weights: vec![0.0; taps],
            buf: Vec::new(),
            buf_first: 0,
            total_in: 0,
            next_out: 0,
            in_rate_hz: in_rate,
            out_rate_hz: out_rate,
        }
    }

    /// Makes room for pushes of up to `max_input_frames` each: they then never
    /// allocate, as long as `out` has room for what they append.
    pub fn reserve(&mut self, max_input_frames: usize) {
        // Between pushes it keeps less than one kernel length.
        self.buf
            .reserve((self.weights.len() + max_input_frames) * self.channels);
    }

    /// How many input frames the output runs behind the input: what the
    /// kernel must see past an output frame's position.
    pub fn lookahead(&self) -> usize {
        self.weights.len() / 2
    }

    /// Appends `input` (interleaved frames) and the output frames that are
    /// now complete to `out`.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        debug_assert_eq!(input.len() % self.channels, 0);
        self.buf.extend_from_slice(input);
        self.total_in += (input.len() / self.channels) as u64;
        self.run(out, false);
    }

    /// Ends the stream: the remaining output frames, reading silence past
    /// the last input frame.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        self.run(out, true);
    }

    fn run(&mut self, out: &mut Vec<f32>, flush: bool) {
        let total_out = output_len(self.total_in, self.in_rate_hz, self.out_rate_hz);
        let channels = self.channels;
        let frames = |buf: &Vec<f32>| (buf.len() / channels) as i64;
        let Some(kernel) = &self.kernel else {
            out.extend_from_slice(&self.buf);
            self.next_out += (self.buf.len() / channels) as u64;
            self.buf_first += (self.buf.len() / channels) as i64;
            self.buf.clear();
            return;
        };
        let half = kernel.half_taps() as i64;
        let taps = 2 * half as usize;
        loop {
            if flush && self.next_out >= total_out {
                break;
            }
            let num = self.next_out * self.in_rate;
            let whole = (num / self.out_rate) as i64;
            let frac = (num % self.out_rate) as f64 / self.out_rate as f64;
            let first_tap = whole - half + 1;
            if !flush && whole + half >= self.buf_first + frames(&self.buf) {
                break;
            }
            kernel.weights(frac, &mut self.weights);
            let inside = first_tap >= self.buf_first
                && first_tap + taps as i64 <= self.buf_first + frames(&self.buf);
            for c in 0..channels {
                let mut acc = 0.0f64;
                if inside {
                    let from = (first_tap - self.buf_first) as usize * channels + c;
                    for (s, w) in self.buf[from..].iter().step_by(channels).zip(&self.weights) {
                        acc += *s as f64 * *w as f64;
                    }
                } else {
                    for (t, w) in self.weights.iter().enumerate() {
                        let at = first_tap + t as i64 - self.buf_first;
                        if at >= 0 && at < frames(&self.buf) {
                            acc += self.buf[at as usize * channels + c] as f64 * *w as f64;
                        }
                    }
                }
                out.push(acc as f32);
            }
            self.next_out += 1;
        }
        // Drop what no later output frame reads.
        let num = self.next_out * self.in_rate;
        let keep_from = (num / self.out_rate) as i64 - half + 1;
        let drop = (keep_from - self.buf_first).clamp(0, frames(&self.buf));
        self.buf.drain(..drop as usize * channels);
        self.buf_first += drop;
    }
}

/// Converts a whole interleaved buffer in one call.
pub fn convert(channels: usize, in_rate: u32, out_rate: u32, input: &[f32]) -> Vec<f32> {
    let mut converter = SampleRateConverter::new(channels, in_rate, out_rate);
    let mut out = Vec::with_capacity(input.len() * out_rate as usize / in_rate as usize + channels);
    converter.push(input, &mut out);
    converter.finish(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn sine(freq: f64, rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| (2.0 * PI * freq * n as f64 / rate as f64).sin() as f32)
            .collect()
    }

    /// Amplitude of the component at `freq` in `x[skip..len - skip]`, by
    /// correlating with a 4-term Blackman-Harris window: far-off tones
    /// leak under -120 dB.
    fn level_db(x: &[f32], rate: u32, freq: f64, skip: usize) -> f64 {
        let x = &x[skip..x.len() - skip];
        let n = x.len();
        let (mut re, mut im, mut wsum) = (0.0, 0.0, 0.0);
        for (i, &s) in x.iter().enumerate() {
            let p = 2.0 * PI * i as f64 / (n - 1) as f64;
            let w =
                0.35875 - 0.48829 * p.cos() + 0.14128 * (2.0 * p).cos() - 0.01168 * (3.0 * p).cos();
            let a = 2.0 * PI * freq * (i + skip) as f64 / rate as f64;
            re += w * s as f64 * a.cos();
            im += w * s as f64 * a.sin();
            wsum += w;
        }
        20.0 * (2.0 * (re * re + im * im).sqrt() / wsum).log10()
    }

    const PAIRS: [(u32, u32); 2] = [(48_000, 44_100), (44_100, 48_000)];

    #[test]
    fn the_output_length_is_the_rounded_ratio() {
        for (i, o) in [
            (48_000, 44_100),
            (44_100, 48_000),
            (96_000, 44_100),
            (44_100, 44_100),
        ] {
            for n in [0usize, 1, 999, 48_000, 100_003] {
                let out = convert(2, i, o, &vec![0.1; n * 2]);
                let want = (n as f64 * o as f64 / i as f64).round() as usize;
                assert_eq!(out.len(), want * 2, "{n} frames {i} -> {o}");
                assert_eq!(output_len(n as u64, i, o) as usize, want);
            }
        }
    }

    #[test]
    fn chunked_input_gives_the_same_bits_as_one_call() {
        let input: Vec<f32> = (0..30_000u32)
            .map(|k| ((k.wrapping_mul(7919)) % 1000) as f32 / 500.0 - 1.0)
            .collect();
        for (i, o) in PAIRS {
            let whole = convert(2, i, o, &input);
            let mut c = SampleRateConverter::new(2, i, o);
            let mut out = Vec::new();
            for chunk in input.chunks(2 * 777) {
                c.push(chunk, &mut out);
            }
            c.finish(&mut out);
            assert_eq!(out, whole, "{i} -> {o}");
        }
    }

    #[test]
    fn a_reserved_converter_never_grows_and_gives_the_same_bits() {
        let input = sine(1000.0, 48_000, 48_000);
        for (i, o) in [(16_000, 48_000), (44_100, 48_000), (96_000, 44_100)] {
            let mut plain = SampleRateConverter::new(2, i, o);
            let mut reserved = SampleRateConverter::new(2, i, o);
            reserved.reserve(480);
            let room = reserved.buf.capacity();
            let (mut want, mut out) = (Vec::new(), Vec::with_capacity(input.len() * 4));
            let allocs = || alloc_counter::thread_alloc_count();
            for frames in [480, 1, 479, 480, 160].into_iter().cycle().take(50) {
                let block = &input[..2 * frames];
                plain.push(block, &mut want);
                let before = allocs();
                reserved.push(block, &mut out);
                assert_eq!(allocs(), before, "{i} -> {o}");
            }
            assert_eq!(reserved.buf.capacity(), room, "{i} -> {o}");
            assert_eq!(out, want, "{i} -> {o}");
            // The next output frame waits for exactly the lookahead.
            let next = (reserved.next_out * reserved.in_rate / reserved.out_rate) as usize;
            let behind = reserved.total_in as usize - next;
            assert!(behind <= reserved.lookahead(), "{i} -> {o}: {behind}");
            assert!(
                behind + (i / o) as usize + 1 >= reserved.lookahead(),
                "{i} -> {o}: {behind}"
            );
        }
    }

    #[test]
    fn equal_rates_pass_the_samples_through() {
        let input = sine(1000.0, 48_000, 5000);
        assert_eq!(convert(1, 48_000, 48_000, &input), input);
    }

    #[test]
    fn a_1_khz_sine_keeps_its_level_and_its_place() {
        for (i, o) in PAIRS {
            let out = convert(1, i, o, &sine(1000.0, i, i as usize * 2));
            let db = level_db(&out, o, 1000.0, 2000);
            assert!(db.abs() < 0.01, "{i} -> {o}: {db:.5} dB");
            // Zero delay: the output follows the ideal sine in phase.
            let worst = (2000..out.len() - 2000)
                .map(|n| (out[n] as f64 - (2.0 * PI * 1000.0 * n as f64 / o as f64).sin()).abs())
                .fold(0.0, f64::max);
            assert!(worst < 1e-5, "{i} -> {o}: worst error {worst}");
        }
    }

    #[test]
    fn the_pass_band_is_flat_to_20_khz() {
        for (i, o) in PAIRS {
            let mut worst = 0.0f64;
            let mut f = 100.0;
            while f <= 20_000.0 {
                let out = convert(1, i, o, &sine(f, i, i as usize));
                worst = worst.max(level_db(&out, o, f, 3000).abs());
                f += 997.0;
            }
            let out = convert(1, i, o, &sine(20_000.0, i, i as usize));
            worst = worst.max(level_db(&out, o, 20_000.0, 3000).abs());
            println!("{i} -> {o}: pass band ripple {worst:.5} dB");
            assert!(worst <= 0.01, "{i} -> {o}: {worst} dB");
        }
    }

    /// Down: tones in the stopband (above the output's Nyquist) fold to
    /// `out - f`; up: a tone's mirror image `in - f` folds into the
    /// output band. Either must stay under -120 dB.
    #[test]
    fn the_stopband_is_under_minus_120_db() {
        let mut worst = f64::NEG_INFINITY;
        for (i, o) in PAIRS {
            let nyq = i.min(o) as f64 / 2.0;
            let mut f = 1000.0;
            while f < i as f64 / 2.0 {
                let (tone, alias) = if i > o {
                    (f.max(nyq + 50.0), o as f64 - f.max(nyq + 50.0))
                } else {
                    (f.min(nyq - 150.0), (i as f64 - f.min(nyq - 150.0)))
                };
                let out = convert(1, i, o, &sine(tone, i, i as usize));
                // The mirror image beyond the output's Nyquist folds back.
                let at = if alias > o as f64 / 2.0 {
                    o as f64 - alias
                } else {
                    alias
                };
                let db = level_db(&out, o, at, 4000);
                worst = worst.max(db);
                f += 1250.0;
            }
        }
        println!("stopband worst {worst:.1} dB");
        assert!(worst < -120.0, "{worst} dB");
    }
}
