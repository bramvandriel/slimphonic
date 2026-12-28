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
//! The time-only `Stretcher` has no pitch shift, formant handling or split computation;
//! `pitch::PitchShifter` is the separate pitch and formant entry point (time ratio 1).
//! The block is rounded to the nearest power of two (on a log scale) and the interval is a
//! quarter of it, for the radix-2 `fft` crate. The window is Kaiser, normalised numerically
//! so the squared windows sum to one at the interval.

pub mod pitch;

use fft::{fft_in_place_with_twiddles, precompute_twiddles};
use std::sync::Arc;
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

/// The block for `block_secs`: the power of two nearest (on a log scale) to
/// `sample_rate * block_secs`, at least 64.
pub(crate) fn block_frames(sample_rate: u32, block_secs: f64) -> usize {
    let want = (sample_rate as f64 * block_secs).max(64.0);
    (2f64.powf(want.log2().round()) as usize).max(64)
}

/// The Kaiser window of a block, normalised so the squared windows sum to one at the
/// interval (a quarter block).
fn block_window(n: usize) -> Vec<f32> {
    let interval = n / 4;
    let mut window: Vec<f32> = (0..n)
        .map(|j| {
            let r = (j as f64 - n as f64 / 2.0) / (n as f64 / 2.0);
            (bessel_i0(KAISER_BETA * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(KAISER_BETA)) as f32
        })
        .collect();
    for i in 0..interval {
        let s: f32 = (0..4).map(|k| window[i + k * interval].powi(2)).sum();
        let g = 1.0 / s.sqrt();
        for k in 0..4 {
            window[i + k * interval] *= g;
        }
    }
    window
}

/// A streaming time stretcher. See the crate doc for the design.
pub struct Stretcher {
    channels: usize,
    n: usize,
    interval: usize,
    bands: usize,
    // Shared by the stretchers made through `sibling`: they depend on the block size only.
    window: Arc<[f32]>,
    twiddles: Arc<[(f32, f32)]>,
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
    /// The anchored time map of `process_anchored`: input position `anchor_x + (t - anchor_t) *
    /// rate` at output frame `t`, so where a block lands never depends on how calls are cut.
    rate: f64,
    anchor_x: i64,
    anchor_t: usize,
}

impl Stretcher {
    /// Allocates everything; `process` and `flush` never allocate.
    pub fn new(channels: usize, sample_rate: u32) -> Self {
        let n = ((sample_rate as f64 * 0.12) as usize)
            .max(64)
            .next_power_of_two();
        Self::with_block(channels, n)
    }

    /// A stretcher whose block is about `block_secs` long: the power of two
    /// nearest (on a log scale) to `sample_rate * block_secs`, so 0.046 s is
    /// 2048 frames at both 44.1 and 48 kHz. A shorter block trades low-end
    /// precision for latency (`input_latency + output_latency` is one block).
    pub fn with_block_secs(channels: usize, sample_rate: u32, block_secs: f64) -> Self {
        Self::with_block(channels, block_frames(sample_rate, block_secs))
    }

    fn with_block(channels: usize, n: usize) -> Self {
        Self::with_tables(
            channels,
            n,
            block_window(n).into(),
            precompute_twiddles(n).into(),
        )
    }

    fn with_tables(
        channels: usize,
        n: usize,
        window: Arc<[f32]>,
        twiddles: Arc<[(f32, f32)]>,
    ) -> Self {
        let channels = channels.max(1);
        let interval = n / 4;
        let bands = n / 2 + 1;
        let ring = (2 * n).next_power_of_two();
        Self {
            channels,
            n,
            interval,
            bands,
            window,
            twiddles,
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
            rate: 1.0,
            anchor_x: 0,
            anchor_t: 0,
        }
    }

    /// A fresh stretcher of the same shape that shares this one's window and twiddles
    /// (read only), so a bank of them holds those once.
    pub fn sibling(&self) -> Self {
        Self::with_tables(
            self.channels,
            self.n,
            self.window.clone(),
            self.twiddles.clone(),
        )
    }

    /// Writes every page of the working memory, so the first `process` on the audio thread
    /// takes no page fault (zeroed allocations are mapped on first touch). Allocates nothing.
    pub fn prefault(&mut self) {
        fn touch<T: Default>(v: &mut [T]) {
            // Half a page apart, so a buffer not aligned to a page misses none.
            let step = (2048 / std::mem::size_of::<T>().max(1)).max(1);
            for x in v.iter_mut().step_by(step) {
                *x = std::hint::black_box(T::default());
            }
            if let Some(x) = v.last_mut() {
                *x = std::hint::black_box(T::default());
            }
        }
        for r in self.in_ring.iter_mut().chain(self.out_ring.iter_mut()) {
            touch(r);
        }
        touch(&mut self.re);
        touch(&mut self.im);
        touch(&mut self.input);
        touch(&mut self.prev);
        touch(&mut self.output);
        touch(&mut self.energy);
        touch(&mut self.pred_energy);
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
        self.rate = 1.0;
        self.anchor_x = 0;
        self.anchor_t = 0;
    }

    /// Consumes `input` (one slice per channel, equal lengths) and fills
    /// `output` (one slice per channel, equal lengths); the stretch factor is
    /// `output_len / input_len` for this call. No allocation.
    pub fn process(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        self.process_inner(Some(input), input[0].len(), output, false);
    }

    /// Sets the input frames consumed per output frame for `process_anchored` (through
    /// `bounded_ratio`). A new anchor only when the value differs: re-anchoring at the same
    /// rate would change the last float bits. No allocation.
    pub fn set_rate(&mut self, rate: f64) {
        let rate = bounded_ratio(rate);
        if rate != self.rate {
            self.anchor_x = self.in_base;
            self.anchor_t = self.out_abs;
            self.rate = rate;
        }
    }

    /// The input position the anchored map has reached at output frame `t`.
    fn mapped(&self, t: usize) -> i64 {
        self.anchor_x + ((t - self.anchor_t) as f64 * self.rate).round() as i64
    }

    /// Input frames the next `out_len` output frames of `process_anchored` consume.
    pub fn input_needed(&self, out_len: usize) -> usize {
        // The map never runs behind the frames consumed: `in_base` is `mapped(out_abs)`.
        (self.mapped(self.out_abs + out_len) - self.in_base) as usize
    }

    /// Like `process`, but at the `set_rate` rate: `input` holds `input_needed(out_len)` frames,
    /// and each block's position follows from its output frame alone, so any cut of a render
    /// into calls gives the same samples. Not to be mixed with `process` on one stretcher, nor
    /// followed by `flush`, which feeds silence at the last `process` call's rate.
    pub fn process_anchored(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        self.process_inner(Some(input), input[0].len(), output, true);
    }

    /// Drains what is left in the pipeline into `output`, feeding silence at
    /// the rate of the latest `process` call, then resets.
    pub fn flush(&mut self, output: &mut [&mut [f32]]) {
        let out_len = output[0].len();
        let in_len = (out_len as f64 * self.last_rate).round() as usize;
        self.process_inner(None, in_len, output, false);
        self.reset();
    }

    fn process_inner(
        &mut self,
        input: Option<&[&[f32]]>,
        in_len: usize,
        output: &mut [&mut [f32]],
        anchored: bool,
    ) {
        assert_eq!(output.len(), self.channels, "one output slice per channel");
        if let Some(input) = input {
            assert_eq!(input.len(), self.channels, "one input slice per channel");
            assert!(input.iter().all(|c| c.len() == in_len), "equal lengths");
        }
        let out_len = output[0].len();
        assert!(output.iter().all(|c| c.len() == out_len), "equal lengths");
        if anchored {
            assert_eq!(in_len, self.input_needed(out_len), "input_needed frames");
        } else if out_len > 0 {
            self.last_rate = in_len as f64 / out_len as f64;
        }
        let mut copied = 0usize;
        for i in 0..out_len {
            if self.since_block >= self.interval {
                self.since_block = 0;
                let (p_rel, est) = if anchored {
                    let p = (self.mapped(self.out_abs) - self.in_base).clamp(0, in_len as i64);
                    (
                        p as usize,
                        (self.interval as f64 * self.rate).round() as i64,
                    )
                } else {
                    let p = (((i as f64) * in_len as f64 / out_len as f64).round() as usize)
                        .min(in_len);
                    let est =
                        (self.interval as f64 * in_len as f64 / out_len.max(1) as f64).round();
                    (p, est as i64)
                };
                self.copy_input(input, copied, p_rel);
                copied = p_rel;
                self.run_block(self.in_base + p_rel as i64, est);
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

    /// `est` is the input distance one block interval covers, the guess for the first block.
    fn run_block(&mut self, p: i64, est: i64) {
        let (n, interval) = (self.n, self.interval);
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
        predict_phases(
            &mut PhaseState {
                input: &self.input,
                prev: &self.prev,
                energy: &self.energy,
                output: &mut self.output,
                pred_energy: &mut self.pred_energy,
            },
            self.channels,
            Step {
                long,
                time_factor,
                random,
            },
            &mut self.rng,
        );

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
            let b = two.then(|| &self.output[(c + 1) * bands..(c + 2) * bands]);
            fill_inverse(
                &self.output[c * bands..(c + 1) * bands],
                b,
                &mut re,
                &mut im,
            );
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

/// Fills `re`/`im` (length n) with the spectrum whose inverse FFT carries two real signals,
/// `a` in the real part and `b` (when given) in the imaginary part.
fn fill_inverse(a: &[C], b: Option<&[C]>, re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    for k in 0..a.len() {
        let mut a = a[k];
        let mut b = b.map_or(C::default(), |b| b[k]);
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
}

/// The spectra one phase prediction reads and writes, channels back to back, `bands` each.
struct PhaseState<'a> {
    input: &'a [C],
    prev: &'a [C],
    energy: &'a [f32],
    output: &'a mut [C],
    pred_energy: &'a mut [f32],
}

/// How far one interval moves the input against the output.
struct Step {
    /// Intervals in a block.
    long: usize,
    /// Output interval over input interval, at least 1/`MAX_CLEAN_STRETCH`.
    time_factor: f32,
    /// Beyond a clean stretch the vertical step is drawn at random.
    random: bool,
}

/// One block's output phases: the horizontal prediction (the previous output advanced by
/// the input's phase change), then the vertical one from neighbouring bins, the loudest
/// channel first and the others locked to it. Writes `output` and `pred_energy`.
fn predict_phases(s: &mut PhaseState, channels: usize, step: Step, rng: &mut XorShift64Star) {
    let bands = s.input.len() / channels;
    predict_horizontal(s, 0..channels * bands);
    predict_vertical(s, channels, step, 0..bands, rng);
}

/// The horizontal prediction of the entries `range` (channel `c`, bin `b` is `c * bands + b`):
/// independent of one another, so any split into ranges gives the same bits.
fn predict_horizontal(s: &mut PhaseState, range: std::ops::Range<usize>) {
    for i in range {
        let twist = s.input[i].mul_conj(s.prev[i]);
        let phase = s.output[i].mul(twist);
        let prev_energy = s.pred_energy[i];
        let e = s.energy[i];
        s.pred_energy[i] = e;
        s.output[i] = phase.scale(1.0 / (prev_energy.max(e) + NOISE_FLOOR));
    }
}

/// The vertical prediction of the bins `bins`, in order, after every bin's horizontal one:
/// a bin reads the finished bins below it, so ranges must run in ascending order.
fn predict_vertical(
    s: &mut PhaseState,
    channels: usize,
    step: Step,
    bins: std::ops::Range<usize>,
    rng: &mut XorShift64Star,
) {
    let Step {
        long,
        time_factor,
        random,
    } = step;
    let bands = s.input.len() / channels;
    for b in bins {
        let mut mc = 0;
        let mut max_e = s.pred_energy[b];
        for c in 1..channels {
            let e = s.pred_energy[c * bands + b];
            if e > max_e {
                mc = c;
                max_e = e;
            }
        }
        let base = mc * bands;
        let inp = &s.input[base..base + bands];
        let out = &s.output[base..base + bands];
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
            let tf = draw(rng);
            let down = fractional(inp, b as f32 - tf);
            phase = phase.add(out[b - 1].mul(inp[b].mul_conj(down)));
            if b >= long {
                let ld = fractional(inp, b as f32 - long as f32 * tf);
                phase = phase.add(out[b - long].mul(inp[b].mul_conj(ld)));
            }
        }
        if b < bands - 1 {
            let tf = draw(rng);
            let down = fractional(inp, (b + 1) as f32 - tf);
            phase = phase.add(out[b + 1].mul_conj(inp[b + 1].mul_conj(down)));
            if b < bands - long {
                let ld = fractional(inp, (b + long) as f32 - long as f32 * tf);
                phase = phase.add(out[b + long].mul_conj(inp[b + long].mul_conj(ld)));
            }
        }
        let max_in = inp[b];
        let max_out = make_output(phase, max_in, s.pred_energy[base + b]);
        s.output[base + b] = max_out;
        // Other channels keep the input's inter-channel phase.
        for c in 0..channels {
            if c != mc {
                let i = c * bands + b;
                let twist = s.input[i].mul_conj(max_in);
                s.output[i] = make_output(max_out.mul(twist), s.input[i], s.pred_energy[i]);
            }
        }
    }
}

/// The one bound of a stretch ratio (output length over input length): the same for
/// every entry point, the Sampler and the app's clip stretch.
pub const RATIO_RANGE: std::ops::RangeInclusive<f64> = (1.0 / 8.0)..=8.0;

/// `ratio` held to `RATIO_RANGE`; a non-finite or non-positive one is 1.0 (no stretch).
pub fn bounded_ratio(ratio: f64) -> f64 {
    if ratio.is_finite() && ratio > 0.0 {
        ratio.clamp(*RATIO_RANGE.start(), *RATIO_RANGE.end())
    } else {
        1.0
    }
}

/// Stretches a whole interleaved buffer to exactly `round(frames * ratio)`
/// frames, aligned to the input (the latencies are compensated by
/// discarding the first output samples and feeding silence at the end).
/// `ratio` goes through `bounded_ratio`; 1.0 returns the input unchanged.
pub fn stretch_buffer(
    interleaved: &[f32],
    channels: usize,
    sample_rate: u32,
    ratio: f64,
) -> Vec<f32> {
    let ratio = bounded_ratio(ratio);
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

/// Where input frames land in the output: piecewise linear through knots
/// `(input frame, output frame)`, strictly increasing in both, first
/// `(0, 0)`, last `(n_in, n_out)`. Clamped outside.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeMap {
    knots: Vec<(f64, f64)>,
}

impl TimeMap {
    /// One straight line from `(0, 0)` to `(n_in, n_out)`.
    pub fn identity(n_in: usize, n_out: usize) -> Self {
        Self {
            knots: vec![(0.0, 0.0), (n_in as f64, n_out as f64)],
        }
    }

    pub fn knots(&self) -> &[(f64, f64)] {
        &self.knots
    }

    /// The same map for an output resampled to `n_out` frames: the output side scales, so
    /// every fraction maps to the same fraction.
    pub fn scaled_to(&self, n_out: usize) -> Self {
        let last = self.knots.last().map_or(0.0, |k| k.1);
        if last <= 0.0 || n_out == 0 {
            return self.clone();
        }
        let scale = n_out as f64 / last;
        let mut knots: Vec<_> = self.knots.iter().map(|&(i, o)| (i, o * scale)).collect();
        knots.last_mut().unwrap().1 = n_out as f64;
        Self { knots }
    }

    fn interpolate(&self, x: f64, from: usize, to: usize) -> f64 {
        let k = &self.knots;
        let last = k.len() - 1;
        let key = |i: usize| if from == 0 { k[i].0 } else { k[i].1 };
        let val = |i: usize| if to == 0 { k[i].0 } else { k[i].1 };
        if x <= key(0) {
            return val(0);
        }
        if x >= key(last) {
            return val(last);
        }
        let hi = (1..=last).find(|&i| key(i) > x).unwrap_or(last);
        let lo = hi - 1;
        let t = (x - key(lo)) / (key(hi) - key(lo));
        val(lo) + (val(hi) - val(lo)) * t
    }

    /// Output frame of an input frame.
    pub fn map_frame(&self, input: f64) -> f64 {
        self.interpolate(input, 0, 1)
    }

    /// Input frame of an output frame.
    pub fn unmap_frame(&self, output: f64) -> f64 {
        self.interpolate(output, 1, 0)
    }

    /// Fraction of the output length where a fraction of the input lands.
    pub fn map_fraction(&self, p: f64) -> f64 {
        let (n_in, n_out) = *self.knots.last().unwrap();
        if n_in <= 0.0 || n_out <= 0.0 {
            return p;
        }
        self.map_frame(p * n_in) / n_out
    }

    /// Fraction of the input length that a fraction of the output came from.
    pub fn unmap_fraction(&self, q: f64) -> f64 {
        let (n_in, n_out) = *self.knots.last().unwrap();
        if n_in <= 0.0 || n_out <= 0.0 {
            return q;
        }
        self.unmap_frame(q * n_out) / n_in
    }
}

/// A buffer to stretch, interleaved.
pub struct StretchInput<'a> {
    pub interleaved: &'a [f32],
    pub channels: usize,
    pub sample_rate: u32,
}

/// The result of `stretch_offline`.
pub struct Stretched {
    pub samples: Vec<f32>,
    pub map: TimeMap,
    /// The onsets whose attacks were kept, in input frames.
    pub onsets: Vec<usize>,
    /// Why the result differs from what was asked for, if it does.
    pub notes: Vec<&'static str>,
}

/// Shortest gap worth stretching between two guards; closer guards merge.
const MIN_GAP_FRAMES: usize = 16;

/// The input `[start, end)` around an onset that plays at ratio 1, or around a run of onsets
/// too close for a gap between them; `onset` is the first.
struct Guard {
    start: usize,
    end: usize,
    onset: usize,
}

/// Guards around onsets, clipped and merged.
fn onset_guards(onsets: &[usize], n_in: usize, rate: u32) -> Vec<Guard> {
    let before = (rate as usize / 100).max(1);
    let after = (rate as usize / 20).max(1);
    let mut guards: Vec<Guard> = Vec::new();
    for &onset in onsets.iter().filter(|&&o| o < n_in) {
        let start = onset.saturating_sub(before);
        // Near the sample's end half of what is left stays a gap, to take up the stretch.
        let end = onset + after.min((n_in - onset).div_ceil(2));
        match guards.last_mut() {
            Some(last) if start < last.end + MIN_GAP_FRAMES => last.end = last.end.max(end),
            _ => guards.push(Guard { start, end, onset }),
        }
    }
    if let Some(first) = guards.first_mut().filter(|g| g.start < MIN_GAP_FRAMES) {
        first.start = 0;
    }
    guards
}

/// The map that plays each guard at ratio 1 with its onset where an even stretch puts it, each
/// gap between them at its own ratio. A guard that leaves the gap before it (the last one: after
/// it) a ratio outside `RATIO_RANGE` is taken out of `guards`. A guard from the sample's first
/// frame stays there, its onset at most 10 ms * |ratio - 1| off: a first beat keeps its attack.
fn guarded_map(guards: &mut Vec<Guard>, n_in: usize, n_out: usize) -> TimeMap {
    let end = (n_in as f64, n_out as f64);
    let fits = |from: (f64, f64), to: (f64, f64)| {
        from == to || RATIO_RANGE.contains(&((to.1 - from.1) / (to.0 - from.0)))
    };
    let mut knots = vec![(0.0, 0.0)];
    guards.retain(|g| {
        let mut start = (0.0, 0.0);
        if g.start > 0 {
            let onset_out = (g.onset as f64 * end.1 / end.0).round();
            start = (g.start as f64, onset_out - (g.onset - g.start) as f64);
        }
        let kept = fits(knots[knots.len() - 1], start);
        if kept {
            if g.start > 0 {
                knots.push(start);
            }
            let len = (g.end - g.start) as f64;
            knots.push((start.0 + len, start.1 + len));
        }
        kept
    });
    while !fits(knots[knots.len() - 1], end) {
        let Some(g) = guards.pop() else { break };
        knots.truncate(knots.len() - if g.start > 0 { 2 } else { 1 });
    }
    if knots[knots.len() - 1] != end {
        knots.push(end);
    }
    TimeMap { knots }
}

/// A quick, rough stretch to the same length `stretch_offline` gives (`round(frames *
/// ratio)`, ratio through `bounded_ratio`): WSOLA, 20 ms grains at 50 % overlap, each placed
/// within ±5 ms of its nominal spot where it best continues the previous one (a dot
/// product on a decimated mono mix). Tens of times faster than the phase vocoder, clean on
/// drums and speech, it can warble on held chords: a stand-in until the full render lands.
/// `abort` is polled once per grain; true returns `None`.
pub fn stretch_quick(
    input: &StretchInput<'_>,
    ratio: f64,
    abort: &dyn Fn() -> bool,
) -> Option<Stretched> {
    let ch = input.channels;
    let ratio = bounded_ratio(ratio);
    let frames = input.interleaved.len().checked_div(ch).unwrap_or(0);
    let n_out = (frames as f64 * ratio).round() as usize;
    if ratio == 1.0 || ch == 0 || frames == 0 || n_out == 0 {
        return Some(Stretched {
            samples: if ratio == 1.0 {
                input.interleaved.to_vec()
            } else {
                vec![0.0; n_out * ch]
            },
            map: TimeMap::identity(frames, n_out),
            onsets: Vec::new(),
            notes: Vec::new(),
        });
    }
    let rate = input.sample_rate.max(1) as f64;
    let grain = (((0.02 * rate) as usize) & !1).max(64);
    const DECIMATE: usize = 4;
    let grain = grain.next_multiple_of(2 * DECIMATE);
    let hop = grain / 2;
    let search = ((0.005 * rate) as isize).max(DECIMATE as isize);
    // sin² with a half-sample offset: never zero, and two at half a grain apart sum to 1.
    let window: Vec<f32> = (0..grain)
        .map(|i| {
            let s = (std::f64::consts::PI * (i as f64 + 0.5) / grain as f64).sin();
            (s * s) as f32
        })
        .collect();
    // The mono mix at every DECIMATE-th frame; grains start on those frames, so every
    // score is a dot product of two contiguous slices.
    let mono: Vec<f32> = input
        .interleaved
        .chunks_exact(ch)
        .step_by(DECIMATE)
        .map(|f| f.iter().sum::<f32>())
        .collect();
    let span = hop / DECIMATE;
    let reach = search as usize / DECIMATE;
    let mut out = vec![0.0f32; n_out * ch];
    let mut weight = vec![0.0f32; n_out];
    let mut prev = 0usize; // the previous grain's start, in decimated frames
    let mut out_pos = 0usize;
    while out_pos < n_out {
        if abort() {
            return None;
        }
        let nominal = (out_pos as f64 / ratio) as usize / DECIMATE;
        let src = if out_pos == 0 {
            0
        } else {
            // The previous grain's natural continuation, matched over half a grain.
            let target = prev + span;
            let mut best = nominal.min(mono.len().saturating_sub(1));
            if target + span <= mono.len() {
                let want = &mono[target..target + span];
                let mut best_score = f32::MIN;
                let lo = nominal.saturating_sub(reach);
                let hi = (nominal + reach).min(mono.len().saturating_sub(span));
                for cand in lo..=hi.max(lo) {
                    if cand + span > mono.len() {
                        break;
                    }
                    let score: f32 = mono[cand..cand + span]
                        .iter()
                        .zip(want)
                        .map(|(a, b)| a * b)
                        .sum();
                    if score > best_score {
                        best_score = score;
                        best = cand;
                    }
                }
            }
            best
        };
        prev = src;
        let src = src * DECIMATE;
        for (i, w) in window.iter().enumerate() {
            let o = out_pos + i;
            if o >= n_out {
                break;
            }
            weight[o] += w;
            let s = src + i;
            if s < frames {
                for c in 0..ch {
                    out[o * ch + c] += input.interleaved[s * ch + c] * w;
                }
            }
        }
        out_pos += hop;
    }
    for (frame, w) in out.chunks_exact_mut(ch).zip(&weight) {
        if *w > 1e-6 {
            frame.iter_mut().for_each(|v| *v /= w);
        }
    }
    Some(Stretched {
        samples: out,
        map: TimeMap::identity(frames, n_out),
        onsets: Vec::new(),
        notes: Vec::new(),
    })
}

/// Stretches a whole buffer by `ratio` (through `bounded_ratio`) to exactly
/// `round(frames * ratio)` frames, keeping each onset's attack unstretched:
/// every onset owns a guard from 10 ms before to 50 ms after, played at ratio
/// 1 from the original samples, the onset landing where an even stretch puts
/// it; the gaps between the guards take up the stretch (`guarded_map`).
/// `onsets` are input frames, ascending; empty stretches plainly. `abort` is
/// polled once per STFT interval; true returns `None`.
pub fn stretch_offline(
    input: &StretchInput<'_>,
    ratio: f64,
    onsets: &[usize],
    abort: &dyn Fn() -> bool,
) -> Option<Stretched> {
    let ch = input.channels;
    let ratio = bounded_ratio(ratio);
    let frames = input.interleaved.len().checked_div(ch).unwrap_or(0);
    let n_out = (frames as f64 * ratio).round() as usize;
    if ratio == 1.0 || ch == 0 || frames == 0 || n_out == 0 {
        return Some(Stretched {
            samples: if ratio == 1.0 {
                input.interleaved.to_vec()
            } else {
                vec![0.0; n_out * ch]
            },
            map: TimeMap::identity(frames, n_out),
            onsets: onsets.to_vec(),
            notes: Vec::new(),
        });
    }
    let mut guards = onset_guards(onsets, frames, input.sample_rate);
    let asked = !guards.is_empty();
    let map = guarded_map(&mut guards, frames, n_out);
    let mut onsets = onsets.to_vec();
    onsets.retain(|o| guards.iter().any(|g| (g.start..g.end).contains(o)));
    let mut notes = Vec::new();
    if asked && guards.is_empty() {
        notes.push("too many onsets: stretched plainly");
    }
    let gain = guard_gain(&onsets, frames, input.sample_rate);
    let mut rendered = render(input, frames, n_out, &map, &gain, abort)?;
    for g in &guards {
        let (a, b) = (g.start, g.end);
        let at = map.map_frame(a as f64).round() as usize;
        restore_guard(input, &mut rendered, a, b, at, a > 0, b < frames);
    }
    Some(Stretched {
        samples: rendered,
        map,
        onsets,
        notes,
    })
}

/// Per-frame gain on what the stretcher hears: silent over each onset's
/// attack (10 ms before to 15 ms after; the original plays there, and a
/// stretched copy would smear around it), easing back in over 5 ms outside.
/// The rest of a guard stays audible so a pad or bass under a hit keeps its
/// level. Empty without onsets, the kept ones.
fn guard_gain(onsets: &[usize], frames: usize, rate: u32) -> Vec<f32> {
    if onsets.is_empty() {
        return Vec::new();
    }
    let ramp = (rate as usize * 5 / 1000).max(1);
    let mut gain = vec![1.0f32; frames];
    for &o in onsets {
        let (a, b) = (
            o.saturating_sub(rate as usize / 100),
            (o + rate as usize * 3 / 200).min(frames),
        );
        gain[a..b].fill(0.0);
        for i in 0..ramp {
            let w = 0.5 - 0.5 * (std::f32::consts::PI * (i as f32 + 0.5) / ramp as f32).cos();
            if a > i {
                gain[a - 1 - i] = gain[a - 1 - i].min(w);
            }
            if b + i < frames {
                gain[b + i] = gain[b + i].min(w);
            }
        }
    }
    gain
}

/// Sample of the input at a possibly out-of-range frame: mirrored before the
/// start (so the first blocks analyse real audio), silent after the end.
fn padded(input: &StretchInput<'_>, frames: usize, gain: &[f32], q: i64, c: usize) -> f32 {
    let q = if q < 0 {
        if frames < 2 {
            0
        } else {
            let period = 2 * (frames as i64 - 1);
            let m = (-q) % period;
            if m < frames as i64 {
                m
            } else {
                period - m
            }
        }
    } else {
        q
    };
    if q as usize >= frames {
        0.0
    } else {
        input.interleaved[q as usize * input.channels + c] * gain.get(q as usize).unwrap_or(&1.0)
    }
}

/// One continuous `Stretcher` run over the input, segment by segment, each
/// segment's output length set by the map.
///
/// The stretcher puts the content of stream position `x` at
/// `S(x + h) + h` where `S` is its own input-to-output running map and `h`
/// half a block. Wanting that at the map's `D(x)`, the stretcher's map must
/// be `S(y) = D(y - pre - h) - D(-pre - h)`: its segment boundaries lag the
/// map's knots by `h`, and a lead-in of `pre` mirrored frames (output
/// discarded) gives the first blocks real audio.
fn render(
    input: &StretchInput<'_>,
    frames: usize,
    n_out: usize,
    map: &TimeMap,
    gain: &[f32],
    abort: &dyn Fn() -> bool,
) -> Option<Vec<f32>> {
    let ch = input.channels;
    let mut s = Stretcher::new(ch, input.sample_rate);
    let (h, interval) = (s.input_latency(), s.interval);
    let pre = 5 * h;
    let knots = map.knots();
    let slope = |i: usize| (knots[i + 1].1 - knots[i].1) / (knots[i + 1].0 - knots[i].0);
    let lead_out = ((pre + h) as f64 * slope(0)).round() as usize;
    let mut segments = vec![(pre + h, lead_out)];
    for w in knots.windows(2) {
        segments.push((
            (w[1].0 - w[0].0) as usize,
            (w[1].1 - w[0].1).round() as usize,
        ));
    }
    let tail_in = (h as f64 / slope(knots.len() - 2)).round() as usize;
    segments.push((tail_in, h));

    let skip = lead_out + h;
    let mut outs: Vec<Vec<f32>> = vec![Vec::with_capacity(skip + n_out); ch];
    let mut y = 0usize;
    for &(in_len, out_len) in &segments {
        let pieces = out_len.div_ceil(interval).max(1);
        for j in 0..pieces {
            if abort() {
                return None;
            }
            let cut =
                |len: usize, k: usize| (len as f64 * k as f64 / pieces as f64).round() as usize;
            let (ia, ib) = (cut(in_len, j), cut(in_len, j + 1));
            let (oa, ob) = (cut(out_len, j), cut(out_len, j + 1));
            let chunk: Vec<Vec<f32>> = (0..ch)
                .map(|c| {
                    (y + ia..y + ib)
                        .map(|t| padded(input, frames, gain, t as i64 - pre as i64, c))
                        .collect()
                })
                .collect();
            let mut produced = vec![vec![0.0f32; ob - oa]; ch];
            {
                let ins: Vec<&[f32]> = chunk.iter().map(|v| v.as_slice()).collect();
                let mut o: Vec<&mut [f32]> =
                    produced.iter_mut().map(|v| v.as_mut_slice()).collect();
                s.process(&ins, &mut o);
            }
            for (dst, src) in outs.iter_mut().zip(&produced) {
                dst.extend_from_slice(src);
            }
        }
        y += in_len;
    }
    let mut result = Vec::with_capacity(n_out * ch);
    for i in 0..n_out {
        for o in &outs {
            result.push(o[skip + i]);
        }
    }
    Some(result)
}

/// Overwrites the guard's output with the original samples, crossfading over
/// 5 ms at an edge that has stretched audio beyond it.
fn restore_guard(
    input: &StretchInput<'_>,
    rendered: &mut [f32],
    a: usize,
    b: usize,
    at: usize,
    fade_in: bool,
    fade_out: bool,
) {
    let ch = input.channels;
    let len = b - a;
    let out_frames = rendered.len() / ch;
    let fade = ((input.sample_rate as usize * 5 / 1000).max(1)).min(len / 2);
    for i in 0..len {
        let o = at + i;
        if o >= out_frames {
            break;
        }
        let edge =
            |d: usize| 0.5 - 0.5 * (std::f32::consts::PI * (d as f32 + 0.5) / fade as f32).cos();
        let mut w = 1.0f32;
        if fade_in && i < fade {
            w = w.min(edge(i));
        }
        if fade_out && len - 1 - i < fade {
            w = w.min(edge(len - 1 - i));
        }
        for c in 0..ch {
            let orig = input.interleaved[(a + i) * ch + c];
            let slot = &mut rendered[o * ch + c];
            *slot += (orig - *slot) * w;
        }
    }
}

#[cfg(test)]
mod tests;
