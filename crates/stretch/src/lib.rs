//! A phase-vocoder time stretcher (tempo change, pitch kept), a Rust port of
//! the design of Signalsmith Stretch (MIT, Geraint Luff / Signalsmith Audio;
//! the upstream licence text is `LICENSE-SIGNALSMITH`). Followed from that
//! design: the 0.12 s block with a quarter-block interval, the Kaiser window,
//! output phase predicted per bin from the previous output advanced by the
//! input's measured phase change (horizontal) and from the neighbouring
//! output bins through the input's inter-bin phase (vertical, short and long
//! steps, up and down), the energy-weighted complex blend of those
//! predictions, the loudest channel's phases taken first with every other
//! channel locked to it by the input's inter-channel phase, and randomised
//! vertical steps beyond a 2x stretch.
//!
//! Not built: pitch shift (so no peak finding or frequency map: with the map
//! the identity they have no effect), formant handling, the split-computation
//! mode. Block and interval are rounded up to powers of two for the radix-2
//! `fft` crate. The window is Kaiser, normalised numerically so the squared
//! windows sum to one at the interval.

use fft::{fft_in_place_with_twiddles, precompute_twiddles};
use xorshift::XorShift64Star;

/// Stretch beyond this randomises the vertical step, as upstream does.
const MAX_CLEAN_STRETCH: f32 = 2.0;
const NOISE_FLOOR: f32 = 1e-15;
const KAISER_BETA: f64 = 5.0;
/// Fixed seed: a stretch is deterministic.
const SEED: u64 = 0x5EED_57E7_C4ED_0001;

#[derive(Clone, Copy, Default)]
struct C {
    re: f32,
    im: f32,
}

impl C {
    #[inline]
    fn mul(self, o: C) -> C {
        C {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }
    /// `self * conj(o)`.
    #[inline]
    fn mul_conj(self, o: C) -> C {
        C {
            re: self.re * o.re + self.im * o.im,
            im: self.im * o.re - self.re * o.im,
        }
    }
    #[inline]
    fn norm(self) -> f32 {
        self.re * self.re + self.im * self.im
    }
    #[inline]
    fn add(self, o: C) -> C {
        C {
            re: self.re + o.re,
            im: self.im + o.im,
        }
    }
    #[inline]
    fn scale(self, s: f32) -> C {
        C {
            re: self.re * s,
            im: self.im * s,
        }
    }
}

/// The input spectrum at a fractional bin, linear between neighbours, zero
/// outside.
#[inline]
fn fractional(bins: &[C], x: f32) -> C {
    let lo = x.floor();
    let f = x - lo;
    let i = lo as isize;
    let get = |k: isize| {
        if k < 0 || k as usize >= bins.len() {
            C::default()
        } else {
            bins[k as usize]
        }
    };
    let (a, b) = (get(i), get(i + 1));
    C {
        re: a.re + (b.re - a.re) * f,
        im: a.im + (b.im - a.im) * f,
    }
}

/// A prediction too weak to carry a phase falls back to the input's.
#[inline]
fn make_output(phase: C, input: C, energy: f32) -> C {
    let mut phase = phase;
    let mut norm = phase.norm();
    if norm <= NOISE_FLOOR {
        phase = input;
        norm = input.norm() + NOISE_FLOOR;
    }
    phase.scale((energy / norm).sqrt())
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..60 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

/// A streaming time stretcher. See the crate doc for the design.
pub struct Stretcher {
    channels: usize,
    n: usize,
    interval: usize,
    bands: usize,
    window: Vec<f32>,
    twiddles: Vec<(f32, f32)>,
    re: Vec<f32>,
    im: Vec<f32>,
    // Input history, one ring per channel, indexed by absolute input position.
    in_ring: Vec<Vec<f32>>,
    in_mask: usize,
    /// Input samples consumed by earlier calls.
    in_base: i64,
    // Overlap-add output ring, indexed by absolute output position.
    out_ring: Vec<Vec<f32>>,
    out_mask: usize,
    out_abs: usize,
    since_block: usize,
    prev_p: Option<i64>,
    have_prev: bool,
    // Per channel, `bands` entries each.
    input: Vec<C>,
    prev: Vec<C>,
    output: Vec<C>,
    energy: Vec<f32>,
    pred_energy: Vec<f32>,
    rng: XorShift64Star,
    /// Input per output sample of the latest call, for `flush`.
    last_rate: f64,
}

impl Stretcher {
    /// Allocates everything; `process` and `flush` never allocate.
    pub fn new(channels: usize, sample_rate: u32) -> Self {
        let channels = channels.max(1);
        let n = ((sample_rate as f64 * 0.12) as usize)
            .max(64)
            .next_power_of_two();
        let interval = n / 4;
        let bands = n / 2 + 1;
        let mut window: Vec<f32> = (0..n)
            .map(|j| {
                let r = (j as f64 - n as f64 / 2.0) / (n as f64 / 2.0);
                (bessel_i0(KAISER_BETA * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(KAISER_BETA))
                    as f32
            })
            .collect();
        for i in 0..interval {
            let s: f32 = (0..4).map(|k| window[i + k * interval].powi(2)).sum();
            let g = 1.0 / s.sqrt();
            for k in 0..4 {
                window[i + k * interval] *= g;
            }
        }
        let ring = (2 * n).next_power_of_two();
        Self {
            channels,
            n,
            interval,
            bands,
            window,
            twiddles: precompute_twiddles(n),
            re: vec![0.0; n],
            im: vec![0.0; n],
            in_ring: vec![vec![0.0; ring]; channels],
            in_mask: ring - 1,
            in_base: 0,
            out_ring: vec![vec![0.0; ring]; channels],
            out_mask: ring - 1,
            out_abs: 0,
            since_block: interval,
            prev_p: None,
            have_prev: false,
            input: vec![C::default(); channels * bands],
            prev: vec![C::default(); channels * bands],
            output: vec![C::default(); channels * bands],
            energy: vec![0.0; channels * bands],
            pred_energy: vec![0.0; channels * bands],
            rng: XorShift64Star::new(SEED),
            last_rate: 1.0,
        }
    }

    /// Samples between the newest input and the centre of the block that
    /// analyses it.
    pub fn input_latency(&self) -> usize {
        self.n / 2
    }

    /// Samples between a block's centre and the output position it is
    /// written at.
    pub fn output_latency(&self) -> usize {
        self.n / 2
    }

    /// Forgets all audio and phase state, as after `new`.
    pub fn reset(&mut self) {
        for r in self.in_ring.iter_mut().chain(self.out_ring.iter_mut()) {
            r.fill(0.0);
        }
        for v in [&mut self.input, &mut self.prev, &mut self.output] {
            v.fill(C::default());
        }
        self.energy.fill(0.0);
        self.pred_energy.fill(0.0);
        self.in_base = 0;
        self.out_abs = 0;
        self.since_block = self.interval;
        self.prev_p = None;
        self.have_prev = false;
        self.rng = XorShift64Star::new(SEED);
        self.last_rate = 1.0;
    }

    /// Consumes `input` (one slice per channel, equal lengths) and fills
    /// `output` (one slice per channel, equal lengths); the stretch factor is
    /// `output_len / input_len` for this call. No allocation.
    pub fn process(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        self.process_inner(Some(input), input[0].len(), output);
    }

    /// Drains what is left in the pipeline into `output`, feeding silence at
    /// the rate of the latest `process` call, then resets.
    pub fn flush(&mut self, output: &mut [&mut [f32]]) {
        let out_len = output[0].len();
        let in_len = (out_len as f64 * self.last_rate).round() as usize;
        self.process_inner(None, in_len, output);
        self.reset();
    }

    fn process_inner(
        &mut self,
        input: Option<&[&[f32]]>,
        in_len: usize,
        output: &mut [&mut [f32]],
    ) {
        assert_eq!(output.len(), self.channels, "one output slice per channel");
        if let Some(input) = input {
            assert_eq!(input.len(), self.channels, "one input slice per channel");
            assert!(input.iter().all(|c| c.len() == in_len), "equal lengths");
        }
        let out_len = output[0].len();
        assert!(output.iter().all(|c| c.len() == out_len), "equal lengths");
        if out_len > 0 {
            self.last_rate = in_len as f64 / out_len as f64;
        }
        let mut copied = 0usize;
        for i in 0..out_len {
            if self.since_block >= self.interval {
                self.since_block = 0;
                let p_rel =
                    (((i as f64) * in_len as f64 / out_len as f64).round() as usize).min(in_len);
                self.copy_input(input, copied, p_rel);
                copied = p_rel;
                self.run_block(self.in_base + p_rel as i64, in_len, out_len);
            }
            self.since_block += 1;
            let slot = self.out_abs & self.out_mask;
            for (c, out) in output.iter_mut().enumerate() {
                out[i] = self.out_ring[c][slot];
                self.out_ring[c][slot] = 0.0;
            }
            self.out_abs += 1;
        }
        self.copy_input(input, copied, in_len);
        self.in_base += in_len as i64;
    }

    fn copy_input(&mut self, input: Option<&[&[f32]]>, from: usize, to: usize) {
        // Only the newest ring-length of a long jump can matter.
        let from = from.max(to.saturating_sub(self.in_mask + 1));
        for c in 0..self.channels {
            for idx in from..to {
                let abs = (self.in_base + idx as i64) as usize;
                self.in_ring[c][abs & self.in_mask] = input.map_or(0.0, |inp| inp[c][idx]);
            }
        }
    }

    /// Windows the block ending at `end` (absolute input position) into
    /// `dst`, rotated so the block centre is index 0 (phases are relative to
    /// the centre).
    fn load_block(&self, c: usize, end: i64, dst: &mut [f32]) {
        let (n, h) = (self.n, self.n / 2);
        for (m, d) in dst.iter_mut().enumerate() {
            let j = (m + h) & (n - 1);
            let abs = end - n as i64 + j as i64;
            *d = if abs < 0 {
                0.0
            } else {
                self.in_ring[c][abs as usize & self.in_mask] * self.window[j]
            };
        }
    }

    /// Spectra of the blocks ending at `end_a` and (optionally) `end_b`,
    /// from one complex FFT carrying them as real and imaginary parts.
    fn analyse(&mut self, c: usize, end_a: i64, end_b: Option<i64>) {
        let mut re = std::mem::take(&mut self.re);
        let mut im = std::mem::take(&mut self.im);
        self.load_block(c, end_a, &mut re);
        match end_b {
            Some(e) => self.load_block(c, e, &mut im),
            None => im.fill(0.0),
        }
        fft_in_place_with_twiddles(&mut re, &mut im, &self.twiddles);
        let (n, bands) = (self.n, self.bands);
        let base = c * bands;
        for k in 0..bands {
            let m = (n - k) & (n - 1);
            let (zr, zi, mr, mi) = (re[k], im[k], re[m], im[m]);
            self.input[base + k] = C {
                re: 0.5 * (zr + mr),
                im: 0.5 * (zi - mi),
            };
            if end_b.is_some() {
                self.prev[base + k] = C {
                    re: 0.5 * (zi + mi),
                    im: -0.5 * (zr - mr),
                };
            }
        }
        self.re = re;
        self.im = im;
    }

    fn run_block(&mut self, p: i64, in_len: usize, out_len: usize) {
        let (n, bands, interval) = (self.n, self.bands, self.interval);
        let est = (interval as f64 * in_len as f64 / out_len.max(1) as f64).round() as i64;
        let prev_p = self.prev_p.unwrap_or(p - est);
        let input_interval = p - prev_p;
        self.prev_p = Some(p);
        if input_interval > 0 {
            let reuse = self.have_prev && (input_interval - interval as i64).abs() <= 1;
            if reuse {
                std::mem::swap(&mut self.input, &mut self.prev);
            }
            for c in 0..self.channels {
                if reuse {
                    self.analyse(c, p, None);
                } else {
                    self.analyse(c, p, Some(p - interval as i64));
                }
            }
            self.have_prev = true;
            for (e, x) in self.energy.iter_mut().zip(&self.input) {
                *e = x.norm();
            }
        }
        let time_factor =
            (interval as f32 / input_interval.max(1) as f32).max(1.0 / MAX_CLEAN_STRETCH);
        let random = time_factor > MAX_CLEAN_STRETCH;
        let long = (n as f32 / interval as f32).round() as usize;

        // Horizontal prediction: previous output advanced by the input's phase change.
        for i in 0..self.channels * bands {
            let twist = self.input[i].mul_conj(self.prev[i]);
            let phase = self.output[i].mul(twist);
            let prev_energy = self.pred_energy[i];
            let e = self.energy[i];
            self.pred_energy[i] = e;
            self.output[i] = phase.scale(1.0 / (prev_energy.max(e) + NOISE_FLOOR));
        }

        // Vertical prediction from neighbouring output bins, loudest channel first.
        for b in 0..bands {
            let mut mc = 0;
            let mut max_e = self.pred_energy[b];
            for c in 1..self.channels {
                let e = self.pred_energy[c * bands + b];
                if e > max_e {
                    mc = c;
                    max_e = e;
                }
            }
            let base = mc * bands;
            let inp = &self.input[base..base + bands];
            let out = &self.output[base..base + bands];
            let draw = |rng: &mut XorShift64Star| {
                if random {
                    let lo = 2.0 * MAX_CLEAN_STRETCH - time_factor;
                    lo + (time_factor - lo) * rng.next_f32()
                } else {
                    time_factor
                }
            };
            let mut phase = C::default();
            if b > 0 {
                let tf = draw(&mut self.rng);
                let down = fractional(inp, b as f32 - tf);
                phase = phase.add(out[b - 1].mul(inp[b].mul_conj(down)));
                if b >= long {
                    let ld = fractional(inp, b as f32 - long as f32 * tf);
                    phase = phase.add(out[b - long].mul(inp[b].mul_conj(ld)));
                }
            }
            if b < bands - 1 {
                let tf = draw(&mut self.rng);
                let down = fractional(inp, (b + 1) as f32 - tf);
                phase = phase.add(out[b + 1].mul_conj(inp[b + 1].mul_conj(down)));
                if b < bands - long {
                    let ld = fractional(inp, (b + long) as f32 - long as f32 * tf);
                    phase = phase.add(out[b + long].mul_conj(inp[b + long].mul_conj(ld)));
                }
            }
            let max_in = inp[b];
            let max_out = make_output(phase, max_in, self.pred_energy[base + b]);
            self.output[base + b] = max_out;
            // Other channels keep the input's inter-channel phase.
            for c in 0..self.channels {
                if c != mc {
                    let i = c * bands + b;
                    let twist = self.input[i].mul_conj(max_in);
                    self.output[i] =
                        make_output(max_out.mul(twist), self.input[i], self.pred_energy[i]);
                }
            }
        }

        self.synthesise();
    }

    /// Inverse FFT of the output spectra (two channels per complex FFT),
    /// windowed and overlap-added at the current output position.
    fn synthesise(&mut self) {
        let (n, h, bands) = (self.n, self.n / 2, self.bands);
        let t = self.out_abs;
        let mut c = 0;
        while c < self.channels {
            let two = c + 1 < self.channels;
            let mut re = std::mem::take(&mut self.re);
            let mut im = std::mem::take(&mut self.im);
            for k in 0..bands {
                let mut a = self.output[c * bands + k];
                let mut b = if two {
                    self.output[(c + 1) * bands + k]
                } else {
                    C::default()
                };
                if k == 0 || k == n / 2 {
                    a.im = 0.0;
                    b.im = 0.0;
                }
                // Z = A + iB over the full spectrum, built from two Hermitian halves;
                // the inverse is conj(fft(conj Z)) / n.
                re[k] = a.re - b.im;
                im[k] = -(a.im + b.re);
                if k != 0 && k != n / 2 {
                    re[n - k] = a.re + b.im;
                    im[n - k] = -(-a.im + b.re);
                }
            }
            fft_in_place_with_twiddles(&mut re, &mut im, &self.twiddles);
            let scale = 1.0 / n as f32;
            for m in 0..n {
                let j = (m + h) & (n - 1);
                let w = self.window[j] * scale;
                let slot = (t + j) & self.out_mask;
                self.out_ring[c][slot] += re[m] * w;
                if two {
                    self.out_ring[c + 1][slot] -= im[m] * w;
                }
            }
            self.re = re;
            self.im = im;
            c += 2;
        }
    }
}

/// Stretches a whole interleaved buffer to exactly `round(frames * ratio)`
/// frames, aligned to the input (the latencies are compensated by
/// discarding the first output samples and feeding silence at the end).
/// `ratio` is clamped to 0.25..=4; 1.0 returns the input unchanged.
pub fn stretch_buffer(
    interleaved: &[f32],
    channels: usize,
    sample_rate: u32,
    ratio: f64,
) -> Vec<f32> {
    let ratio = ratio.clamp(0.25, 4.0);
    if ratio == 1.0 || channels == 0 {
        return interleaved.to_vec();
    }
    let frames = interleaved.len() / channels;
    let n_out = (frames as f64 * ratio).round() as usize;
    if frames == 0 || n_out == 0 {
        return vec![0.0; n_out * channels];
    }
    let mut s = Stretcher::new(channels, sample_rate);
    // A block's centre sits `output_latency` after its write position and its
    // input is `input_latency` behind the input position.
    let skip = s.output_latency() + (s.input_latency() as f64 * ratio).round() as usize;
    let out_len = n_out + skip;
    let in_len = ((out_len as f64 / ratio).round() as usize).max(1);
    let input: Vec<Vec<f32>> = (0..channels)
        .map(|c| {
            (0..in_len)
                .map(|i| {
                    if i < frames {
                        interleaved[i * channels + c]
                    } else {
                        0.0
                    }
                })
                .collect()
        })
        .collect();
    let mut output = vec![vec![0.0f32; out_len]; channels];
    {
        let ins: Vec<&[f32]> = input.iter().map(|v| v.as_slice()).collect();
        let mut outs: Vec<&mut [f32]> = output.iter_mut().map(|v| v.as_mut_slice()).collect();
        s.process(&ins, &mut outs);
    }
    let mut result = Vec::with_capacity(n_out * channels);
    for i in 0..n_out {
        for ch in output.iter() {
            result.push(ch[skip + i]);
        }
    }
    result
}

#[cfg(test)]
mod tests;
