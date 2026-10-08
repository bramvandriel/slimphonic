//! The residual dense body FIR (plan 19.17, test 36). Above ~1 kHz a
//! real soundboard's modes overlap into a dense response that 32 explicit
//! modes render audibly sparse; this FIR is that response: the template's
//! dense plate law past its explicit set (`body::residual_modes`), as the
//! same bank would ring it, so its level continues the explicit modes'
//! by construction instead of by a tuned gain.
//!
//! Design (`design`, main thread, allocates): the dense modes' summed
//! impulse response (bridge force in N to the bank's weighted modal
//! velocity in m/s, exactly what `ModalBank::tick` sums) through a
//! minimum-phase high-pass at 1 kHz times the plate factor (so it keeps
//! sitting above the explicit modes as Size, Thickness and Material move
//! them), cut to `taps_at(fs)` taps (1024 at 48 kHz, 21.3 ms, scaled with
//! the rate) with a short half-Hann tail. Plan 19.17 asks for a
//! minimum-phase table; only the high-pass is: the modes keep their own
//! phase, so the residual sums with the explicit modes as the rest of one
//! modal sum would.
//! The taps are normalised to a 0 dB peak response (so the table's gain is
//! <= 0 dB everywhere, test 36) and the physical scale is kept apart as
//! `level`. The modes' Q is capped so each decays 60 dB within 14 ms,
//! which is what lets a 21 ms table hold them: authored, not measured
//! (plan 16, decision 1a).
//!
//! Run (`ResidualFir`, audio thread, allocation-free): a direct
//! convolution with zero latency, split in two. Taps 32.. only see inputs
//! from before the current 32-sample block, so they are summed once per
//! block for all 32 outputs (contiguous multiply-adds that vectorise);
//! taps 0..32 run per sample. A new table (a Size, Thickness, Material or
//! Shape move, redesigned on the main thread and handed over through a
//! `Mailbox` by the plugin) crossfades in over 20 ms with both tables
//! running. It is one-way and linear: a fixed FIR fed the bridge force,
//! never fed back, so it cannot add energy to the strings (passivity is
//! the body's own argument, `body.rs`).

use std::f64::consts::PI;

use crate::body::{self, Shape};
use crate::bridge::Template;
use crate::modal_bank::MAX_MODE_FRACTION;

/// Taps at 48 kHz (plan 19.17: <= 1024 taps, 12-20 ms; 21.3 ms here).
pub const TAPS_AT_48K: usize = 1024;
/// Taps summed per sample; the rest once per block of this many samples.
pub const HEAD: usize = 32;
/// The residual's high-pass corner at the default plate (plan 19.17).
pub const CORNER_HZ: f64 = 1_000.0;
/// The high-pass's raised-cosine transition, as a frequency ratio above
/// the corner: nothing below the corner, all of it from 2 x up (at 1.5 x
/// the cut table leaked -57 dB under the corner on Upright, test 36).
const TRANSITION: f64 = 2.0;
/// The mask starts this far above the corner: cutting the response to
/// the 21 ms table smears the mask's foot down by tens of Hz. With the
/// Upright's dense set at a constant radiation weight its peak sits at
/// the transition's top (~2 kHz), and the smear read -56.5 dB re it
/// under 1 kHz with the mask starting at the corner (test 36); 1.03 gave
/// -59.6, 1.05 gives -61.2.
const GUARD: f64 = 1.05;
/// Longest 60 dB decay a residual mode may have (s): the table is 21 ms
/// and its last 1/8 is the taper.
pub const T60_MAX_S: f64 = 0.014;
/// The highest the residual reaches (Hz), under the bank's 0.45 f_s.
pub const TOP_HZ: f64 = 20_000.0;
/// At most this many dense modes (a large Upright at 192 kHz would
/// otherwise ask for ~10^4; above this the dense set is complete to well
/// past audibility at the default Size).
const MAX_RESIDUAL_MODES: usize = 3_000;
/// The high-pass's stopband floor (-160 dB): its min-phase design takes
/// the magnitude's log.
const FLOOR: f64 = 1e-8;
/// A new table crossfades in over this long (s).
const SWAP_FADE_S: f64 = 0.02;
/// History beyond the taps: how many samples run between two moves of
/// the history to the buffer's front.
const HISTORY_SLACK: usize = 8_192;

/// The FIR's length at `sample_rate`: 1024 taps at 48 kHz, the same
/// duration at any rate, in whole blocks of `HEAD`.
pub fn taps_at(sample_rate: f64) -> usize {
    let n = (TAPS_AT_48K as f64 * sample_rate / 48_000.0).round() as usize;
    n.div_ceil(HEAD).max(2) * HEAD
}

/// What a table was designed for, quantised so a knob sweep asks for a
/// new one per 1 % of Size or Thickness (a sixth of a semitone in the
/// plate modes) or 0.02 of the Material pad or Age, not per sub-block. The holes
/// are not in it: the residual has no air mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidualKey {
    pub template: Template,
    /// round(100 ln Size/m), round(100 ln Thickness/mm).
    size: i32,
    thickness: i32,
    /// round(50 x) and round(50 y) on the pad.
    material: [i32; 2],
    /// round(50 Age).
    age: i32,
}

impl ResidualKey {
    pub fn new(template: Template, shape: &Shape) -> Self {
        Self {
            template,
            size: (100.0 * shape.size_m.ln()).round() as i32,
            thickness: (100.0 * (shape.thickness_m * 1e3).ln()).round() as i32,
            material: shape.material.map(|m| (50.0 * m).round() as i32),
            age: (50.0 * shape.age).round() as i32,
        }
    }

    /// The shape the key stands for (holes at their default: unused).
    pub fn shape(&self) -> Shape {
        Shape {
            size_m: (self.size as f64 / 100.0).exp(),
            thickness_m: (self.thickness as f64 / 100.0).exp() * 1e-3,
            material: self.material.map(|m| m as f64 / 50.0),
            age: self.age as f64 / 50.0,
            ..Shape::default()
        }
    }
}

/// A designed table: taps normalised to a 0 dB peak response, and the
/// physical scale that turns its output back into the bank's units (the
/// template's level trim folded in).
pub struct ResidualTable {
    pub key: ResidualKey,
    pub sample_rate: f64,
    pub level: f32,
    pub taps: Box<[f32]>,
    /// The spectra of the taps' partitions past the first (`HEAD` taps
    /// each, zero-padded to `FFT_LEN`): per partition `BINS` real parts,
    /// then `BINS` imaginary ones. The running FIR multiplies them by the
    /// input's spectra; worked out here, on the main thread.
    spectra: Box<[f32]>,
}

/// The convolution's block (the head's taps), its transform and the bins
/// of a real signal's half spectrum.
const FFT_LEN: usize = 2 * HEAD;
const BINS: usize = HEAD + 1;

/// Partitions 1.. of `taps` as spectra (see [`ResidualTable::spectra`]).
fn tail_spectra(taps: &[f32]) -> Box<[f32]> {
    let partitions = taps.len().div_ceil(HEAD);
    let transform = RealFft::new();
    let mut out = Vec::with_capacity(partitions.saturating_sub(1) * 2 * BINS);
    for part in 1..partitions {
        let mut x = [0.0f32; FFT_LEN];
        let (from, to) = (part * HEAD, ((part + 1) * HEAD).min(taps.len()));
        x[..to - from].copy_from_slice(&taps[from..to]);
        let (mut re, mut im) = ([0.0f32; BINS], [0.0f32; BINS]);
        transform.forward(&x, &mut re, &mut im);
        out.extend_from_slice(&re);
        out.extend_from_slice(&im);
    }
    out.into_boxed_slice()
}

/// The transforms of a real block of `FFT_LEN` through a complex one of
/// half the length (even samples as the real part, odd as the imaginary),
/// half the work of a complex transform with a zero imaginary part.
struct RealFft {
    half: Vec<(f32, f32)>,
    /// e^(-j 2 pi k / FFT_LEN), k < FFT_LEN / 2.
    rotate: Vec<(f32, f32)>,
}

const HALF: usize = FFT_LEN / 2;

impl RealFft {
    fn new() -> Self {
        Self {
            half: fft::precompute_twiddles(HALF),
            rotate: fft::precompute_twiddles(FFT_LEN),
        }
    }

    /// The half spectrum (bins 0..=HALF) of the real block `x`.
    fn forward(&self, x: &[f32], re: &mut [f32; BINS], im: &mut [f32; BINS]) {
        let mut zr = [0.0f32; HALF];
        let mut zi = [0.0f32; HALF];
        for n in 0..HALF {
            zr[n] = x[2 * n];
            zi[n] = x[2 * n + 1];
        }
        fft::fft_in_place_with_twiddles(&mut zr, &mut zi, &self.half);
        for k in 0..=HALF {
            let (a, b) = (k % HALF, (HALF - k) % HALF);
            // E = (Z[k] + conj Z[-k]) / 2, O = (Z[k] - conj Z[-k]) / 2j.
            let (er, ei) = (0.5 * (zr[a] + zr[b]), 0.5 * (zi[a] - zi[b]));
            let (or, oi) = (0.5 * (zi[a] + zi[b]), -0.5 * (zr[a] - zr[b]));
            let (wr, wi) = if k < HALF {
                self.rotate[k]
            } else {
                (-1.0, 0.0)
            };
            re[k] = er + or * wr - oi * wi;
            im[k] = ei + or * wi + oi * wr;
        }
    }

    /// The real block whose half spectrum is (`re`, `im`) (bins 0..=HALF).
    fn inverse(&self, re: &[f32; BINS], im: &[f32; BINS], out: &mut [f32; FFT_LEN]) {
        let mut zr = [0.0f32; HALF];
        let mut zi = [0.0f32; HALF];
        for k in 0..HALF {
            let m = HALF - k;
            // E = (Y[k] + conj Y[HALF-k]) / 2, O = (Y[k] - conj Y[HALF-k])
            // / 2 times e^(+j 2 pi k / FFT_LEN); Z = E + jO.
            let (er, ei) = (0.5 * (re[k] + re[m]), 0.5 * (im[k] - im[m]));
            let (dr, di) = (0.5 * (re[k] - re[m]), 0.5 * (im[k] + im[m]));
            let (wr, wi) = self.rotate[k];
            let (or, oi) = (dr * wr + di * wi, di * wr - dr * wi);
            // Conjugated for the inverse (ifft = conj fft conj / HALF).
            zr[k] = er - oi;
            zi[k] = -(ei + or);
        }
        fft::fft_in_place_with_twiddles(&mut zr, &mut zi, &self.half);
        let s = 1.0 / HALF as f32;
        for n in 0..HALF {
            out[2 * n] = zr[n] * s;
            out[2 * n + 1] = -zi[n] * s;
        }
    }
}

impl ResidualTable {
    /// A table of `taps` at `level`.
    pub fn from_taps(key: ResidualKey, sample_rate: f64, level: f32, taps: Box<[f32]>) -> Self {
        let spectra = tail_spectra(&taps);
        Self {
            key,
            sample_rate,
            level,
            taps,
            spectra,
        }
    }

    /// A table that adds nothing (measurements of the body without it).
    pub fn silent(key: ResidualKey, sample_rate: f64) -> Self {
        Self::from_taps(
            key,
            sample_rate,
            0.0,
            vec![0.0; taps_at(sample_rate)].into_boxed_slice(),
        )
    }

    /// The table's response magnitude at `f` Hz (tests, measurements).
    pub fn magnitude(&self, f: f64) -> f64 {
        let w = 2.0 * PI * f / self.sample_rate;
        let (mut re, mut im) = (0.0, 0.0);
        for (n, h) in self.taps.iter().enumerate() {
            re += *h as f64 * (w * n as f64).cos();
            im -= *h as f64 * (w * n as f64).sin();
        }
        re.hypot(im)
    }
}

/// Designs the table for `key` at `sample_rate` (main thread: allocates,
/// a few ms).
pub fn design(key: ResidualKey, sample_rate: f64) -> ResidualTable {
    design_with(key, sample_rate, taps_at(sample_rate), T60_MAX_S, TOP_HZ)
}

/// [`design`] with its length (`taps`), the modes' longest T60 (s) and
/// the highest mode (Hz) chosen: the measurements of what each costs and
/// what it is heard to change.
pub fn design_with(
    key: ResidualKey,
    sample_rate: f64,
    taps: usize,
    t60_max_s: f64,
    top_hz: f64,
) -> ResidualTable {
    let shape = key.shape();
    let spec = body::template_spec(key.template);
    let plate = body::plate_factor(&shape);
    let top = top_hz.min(MAX_MODE_FRACTION * sample_rate);
    let modes = body::residual_modes(key.template, &shape, top, t60_max_s, MAX_RESIDUAL_MODES);
    let empty =
        || ResidualTable::from_taps(key, sample_rate, 0.0, vec![0.0; taps].into_boxed_slice());
    if modes.is_empty() {
        return empty();
    }
    // Long enough that the min-phase reconstruction's cepstrum does not
    // wrap (16 x the table).
    let m = (16 * taps).next_power_of_two();
    // The modes' impulse response, as `ModalBank::tick` rings them: a unit
    // force for one sample adds k drive to the velocity phasor, read out
    // times listen before it rotates.
    let k = 1.0 / sample_rate;
    let mut re = vec![0.0f64; m];
    for mode in &modes {
        let w = 2.0 * PI * mode.freq_hz / sample_rate;
        let r = (-PI * mode.freq_hz / mode.q.max(0.5) / sample_rate).exp();
        let (c, s) = (r * w.cos(), r * w.sin());
        let (mut zr, mut zi) = (mode.listen * mode.drive * k, 0.0);
        for y in re.iter_mut() {
            *y += zr;
            (zr, zi) = (c * zr - s * zi, s * zr + c * zi);
            if zr.abs() + zi.abs() < 1e-12 * (mode.listen * mode.drive * k).abs() {
                break;
            }
        }
    }
    let mut im = vec![0.0f64; m];
    fft(&mut re, &mut im, false);
    // The high-pass, minimum phase (from its magnitude's real cepstrum,
    // folded onto positive quefrencies and exponentiated back), so it adds
    // no latency and its ringing stays short.
    let corner = CORNER_HZ * plate;
    let mut c_re: Vec<f64> = (0..m)
        .map(|i| {
            let f = i.min(m - i) as f64 * sample_rate / m as f64;
            high_pass(f, GUARD * corner).max(FLOOR).ln()
        })
        .collect();
    let mut c_im = vec![0.0f64; m];
    fft(&mut c_re, &mut c_im, true);
    for i in 1..m / 2 {
        c_re[i] *= 2.0;
        c_re[m - i] = 0.0;
    }
    c_im.fill(0.0);
    fft(&mut c_re, &mut c_im, false);
    // The dense modes through it. They keep their own phase: the residual
    // is the rest of the bank's modal sum, not a re-phased copy (a fully
    // minimum-phase table cancelled the explicit modes' skirts, -1.8 dB
    // above 4 kHz on Upright).
    for i in 0..m {
        let (a, b) = (c_re[i].exp(), c_im[i]);
        let (hr, hi) = (a * b.cos(), a * b.sin());
        (re[i], im[i]) = (re[i] * hr - im[i] * hi, re[i] * hi + im[i] * hr);
    }
    fft(&mut re, &mut im, true);
    if !re[..taps].iter().any(|v| *v != 0.0 && v.is_finite()) {
        return empty();
    }
    // Cut to the table with a half-Hann over its last eighth.
    let fade = taps / 8;
    let mut h: Vec<f64> = re[..taps].to_vec();
    for (j, v) in h[taps - fade..].iter_mut().enumerate() {
        *v *= 0.5 + 0.5 * (PI * (j as f64 + 1.0) / fade as f64).cos();
    }
    // Normalise to a 0 dB peak response of the table as cut.
    let (mut hr, mut hi) = (vec![0.0f64; m], vec![0.0f64; m]);
    hr[..taps].copy_from_slice(&h);
    fft(&mut hr, &mut hi, false);
    let gain = (0..m / 2).map(|i| hr[i].hypot(hi[i])).fold(0.0, f64::max);
    ResidualTable::from_taps(
        key,
        sample_rate,
        (gain * 10f64.powf(spec.trim_db / 20.0)) as f32,
        h.iter().map(|v| (v / gain) as f32).collect(),
    )
}

/// The high-pass mask: 0 below `corner`, a raised cosine in log frequency
/// up to `TRANSITION` x it, 1 above.
fn high_pass(f: f64, corner: f64) -> f64 {
    if f <= corner {
        0.0
    } else if f >= TRANSITION * corner {
        1.0
    } else {
        0.5 - 0.5 * (PI * (f / corner).ln() / TRANSITION.ln()).cos()
    }
}

/// In-place radix-2 complex FFT (`inverse` scales by 1/n). The design's
/// own, in f64: the min-phase step takes logs of a -160 dB stopband.
fn fft(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2;
    while len <= n {
        let w = sign * 2.0 * PI / len as f64;
        let (wr, wi) = (w.cos(), w.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0, 0.0);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                (cr, ci) = (cr * wr - ci * wi, cr * wi + ci * wr);
            }
        }
        len <<= 1;
    }
    if inverse {
        let s = 1.0 / n as f64;
        re.iter_mut().for_each(|v| *v *= s);
        im.iter_mut().for_each(|v| *v *= s);
    }
}

/// The running FIR (see the module doc). Holds the table in use and the
/// one it replaced: the replaced one is handed back on the next install,
/// never freed here.
pub struct ResidualFir {
    len: usize,
    /// Input history; `hist[w - 1]` is the newest sample.
    hist: Box<[f32]>,
    w: usize,
    /// Position in the current block of `HEAD`.
    phase: usize,
    /// This block's long-tap sums, per table (current, previous).
    tail: [[f32; HEAD]; 2],
    /// The input's spectra, one per block back (a ring of the table
    /// length's partitions less one: `BINS` real parts and `BINS`
    /// imaginary ones each), the newest at `fdl_head`; `fdl_zero` while all
    /// of it is silence.
    fdl: Box<[f32]>,
    fdl_head: usize,
    fdl_zero: bool,
    transform: RealFft,
    current: Option<Box<ResidualTable>>,
    previous: Option<Box<ResidualTable>>,
    fade_left: u32,
    fade_len: u32,
    /// Samples since the last non-zero input (`len` and more: silent).
    quiet: usize,
}

impl ResidualFir {
    /// Allocates the history for `table`'s length and installs it.
    pub fn new(sample_rate: f64, table: ResidualTable) -> Self {
        let len = table.taps.len();
        Self {
            len,
            hist: vec![0.0; len + HISTORY_SLACK].into_boxed_slice(),
            w: len,
            phase: 0,
            tail: [[0.0; HEAD]; 2],
            fdl: vec![0.0; len.div_ceil(HEAD).saturating_sub(1).max(1) * 2 * BINS]
                .into_boxed_slice(),
            fdl_head: 0,
            fdl_zero: true,
            transform: RealFft::new(),
            current: Some(Box::new(table)),
            previous: None,
            fade_left: 0,
            fade_len: ((SWAP_FADE_S * sample_rate) as u32).max(1),
            quiet: usize::MAX / 2,
        }
    }

    /// The key of the table in use.
    pub fn key(&self) -> Option<ResidualKey> {
        self.current.as_ref().map(|t| t.key)
    }

    /// (Tables running, taps each) while it hears anything: two tables
    /// during a swap (what `cost.rs` prices).
    pub fn load(&self) -> (usize, usize) {
        (if self.fade_left > 0 { 2 } else { 1 }, self.len)
    }

    /// Whether a new table can go in now (not while a swap crossfades).
    pub fn can_install(&self) -> bool {
        self.fade_left == 0
    }

    /// Puts `table` in use, crossfading from the current one; returns the
    /// table before that (to be freed off the audio thread). A table of
    /// another length (a stale design for another rate) is refused and
    /// handed back.
    pub fn install(&mut self, table: Box<ResidualTable>) -> Option<Box<ResidualTable>> {
        if table.taps.len() != self.len {
            return Some(table);
        }
        let old = self.previous.take();
        self.previous = self.current.replace(table);
        // Silent: nothing to crossfade.
        self.fade_left = if self.quiet >= self.len {
            0
        } else {
            self.fade_len
        };
        self.tail[1] = self.tail[0];
        old
    }

    /// Zeroes the history (no sound left); a running swap ends.
    pub fn reset(&mut self) {
        self.hist.fill(0.0);
        self.w = self.len;
        self.phase = 0;
        self.tail = [[0.0; HEAD]; 2];
        self.fdl.fill(0.0);
        self.fdl_zero = true;
        self.fade_left = 0;
        self.quiet = usize::MAX / 2;
    }

    /// One sample: the bridge force (N) in, the residual radiation out (the
    /// bank's units, weighted modal velocity).
    #[inline]
    pub fn tick(&mut self, x: f64) -> f64 {
        if self.phase == 0 {
            self.block_tails();
        }
        if self.w == self.hist.len() {
            // Keep the newest `len` samples at the front.
            let from = self.w - self.len;
            self.hist.copy_within(from.., 0);
            self.w = self.len;
        }
        let x = x as f32;
        self.hist[self.w] = x;
        self.w += 1;
        self.quiet = if x == 0.0 {
            self.quiet.saturating_add(1)
        } else {
            0
        };
        let j = self.phase;
        self.phase = (self.phase + 1) % HEAD;
        if self.quiet >= self.len {
            return 0.0;
        }
        let Some(cur) = self.current.as_deref() else {
            return 0.0;
        };
        let recent = &self.hist[self.w - HEAD..self.w];
        let y = cur.level * (self.tail[0][j] + head(&cur.taps, recent));
        if self.fade_left == 0 {
            return y as f64;
        }
        let old = self
            .previous
            .as_deref()
            .map_or(0.0, |p| p.level * (self.tail[1][j] + head(&p.taps, recent)));
        // Raised cosine from the old table to the new.
        let t = self.fade_left as f64 / self.fade_len as f64;
        let w_old = (0.5 - 0.5 * (PI * t).cos()) as f32;
        self.fade_left -= 1;
        (y * (1.0 - w_old) + old * w_old) as f64
    }

    /// The long taps' sums for the block starting now (before its first
    /// input is written): `tail[j] = sum_{k >= HEAD} h[k] x[n0 + j - k]`,
    /// by uniform partitioned convolution: the last two blocks' spectrum
    /// joins the ring, and each table's partitions past the first multiply
    /// the spectra of the blocks they reach back to; one inverse transform
    /// gives the block.
    fn block_tails(&mut self) {
        let slots = self.fdl.len() / (2 * BINS);
        if self.quiet >= self.len {
            self.tail = [[0.0; HEAD]; 2];
            // Silent for the whole table: nothing the ring holds reaches
            // the next block.
            if !self.fdl_zero {
                self.fdl.fill(0.0);
                self.fdl_zero = true;
            }
            return;
        }
        let (mut re, mut im) = ([0.0f32; BINS], [0.0f32; BINS]);
        self.transform
            .forward(&self.hist[self.w - FFT_LEN..self.w], &mut re, &mut im);
        self.fdl_head = (self.fdl_head + 1) % slots;
        let at = self.fdl_head * 2 * BINS;
        self.fdl[at..at + BINS].copy_from_slice(&re);
        self.fdl[at + BINS..at + 2 * BINS].copy_from_slice(&im);
        self.fdl_zero = false;
        let tables = [self.current.as_deref(), self.previous.as_deref()];
        let runs = if self.fade_left > 0 { 2 } else { 1 };
        for (slot, table) in tables.iter().enumerate().take(runs) {
            let mut out = [0.0f32; HEAD];
            if let Some(t) = table {
                let (mut acc_re, mut acc_im) = ([0.0f32; BINS], [0.0f32; BINS]);
                for (part, h) in t.spectra.as_chunks::<{ 2 * BINS }>().0.iter().enumerate() {
                    // Partition `part + 1` reaches back `part` blocks past
                    // the newest spectrum.
                    let ring = (self.fdl_head + slots - part % slots) % slots * 2 * BINS;
                    let (xr, xi) = self.fdl[ring..ring + 2 * BINS].split_at(BINS);
                    let (hr, hi) = h.split_at(BINS);
                    // Fixed lengths, so the loop vectorises.
                    let (xr, xi): (&[f32; BINS], &[f32; BINS]) =
                        (xr.try_into().unwrap(), xi.try_into().unwrap());
                    let (hr, hi): (&[f32; BINS], &[f32; BINS]) =
                        (hr.try_into().unwrap(), hi.try_into().unwrap());
                    for k in 0..BINS {
                        acc_re[k] += hr[k] * xr[k] - hi[k] * xi[k];
                        acc_im[k] += hr[k] * xi[k] + hi[k] * xr[k];
                    }
                }
                let mut block = [0.0f32; FFT_LEN];
                self.transform.inverse(&acc_re, &acc_im, &mut block);
                out.copy_from_slice(&block[HEAD..]);
            }
            self.tail[slot] = out;
        }
    }
}

/// `sum_{k < HEAD} h[k] x[n - k]` with `recent` the last `HEAD` inputs,
/// oldest first (so `recent[HEAD - 1]` is x[n]).
#[inline]
fn head(taps: &[f32], recent: &[f32]) -> f32 {
    let mut acc = [0.0f32; 4];
    for (i, (h, x)) in taps[..HEAD].iter().zip(recent.iter().rev()).enumerate() {
        acc[i % 4] += h * x;
    }
    (acc[0] + acc[1]) + (acc[2] + acc[3])
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn key(template: Template) -> ResidualKey {
        ResidualKey::new(template, &Shape::default())
    }

    /// The FFT inverts itself and matches a direct DFT.
    #[test]
    fn fft_round_trips() {
        let n = 64;
        let x: Vec<f64> = (0..n).map(|i| ((i * 7 % 11) as f64 - 5.0) / 3.0).collect();
        let (mut re, mut im) = (x.clone(), vec![0.0; n]);
        fft(&mut re, &mut im, false);
        let k = 5;
        let (dr, di) = x.iter().enumerate().fold((0.0, 0.0), |(r, i), (j, v)| {
            let w = -2.0 * PI * (k * j) as f64 / n as f64;
            (r + v * w.cos(), i + v * w.sin())
        });
        assert!((re[k] - dr).abs() < 1e-9 && (im[k] - di).abs() < 1e-9);
        fft(&mut re, &mut im, true);
        for (a, b) in re.iter().zip(&x) {
            assert!((a - b).abs() < 1e-12);
        }
    }

    /// The running FIR is the direct convolution of its table, across
    /// blocks and history moves, and silent input stays silent.
    #[test]
    fn the_split_convolution_is_exact() {
        let table = design(key(Template::Upright), FS);
        let taps: Vec<f64> = table.taps.iter().map(|v| *v as f64).collect();
        let level = table.level as f64;
        let mut fir = ResidualFir::new(FS, table);
        let mut rng = 1u64;
        let n = 3 * (TAPS_AT_48K + HISTORY_SLACK) + 17;
        let x: Vec<f64> = (0..n)
            .map(|i| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                if i % 5_000 < 3_000 {
                    (rng % 2001) as f64 / 1000.0 - 1.0
                } else {
                    0.0
                }
            })
            .collect();
        let mut worst = 0.0f64;
        for i in 0..n {
            let y = fir.tick(x[i]);
            let direct: f64 = (0..taps.len().min(i + 1))
                .map(|k| taps[k] * (x[i - k] as f32) as f64)
                .sum::<f64>()
                * level;
            worst = worst.max((y - direct).abs());
        }
        let scale = level * taps.iter().map(|t| t.abs()).sum::<f64>();
        assert!(worst < 1e-5 * scale, "{worst} vs {scale}");
    }

    /// Test 36 (plan 11): on every template at the default shape the
    /// table's gain is <= 0 dB at every frequency, it decays more than
    /// 60 dB within its length (true by construction, `T60_MAX_S`: what
    /// the cap and the cut are heard to change is measured on the output
    /// by `tests/residual.rs`'s `the_residual_cut_is_inaudible`),
    /// contributes nothing below 1 kHz (< -60
    /// dB re its peak), and Size x2 moves its spectral centroid down
    /// (plan: ~4x; measured below). By more than 2x where the dense set
    /// radiates by the 1 / (p q) rule (its energy sits near the corner,
    /// which moves 4x); 1.75x on the Upright, whose dense set radiates at
    /// a constant weight out to the fixed 20 kHz top that Size doesn't
    /// move (measured x1.89; x2.31 by the rule).
    #[test]
    fn test_36_the_residual_body_fir() {
        for template in Template::ALL {
            let t = design(key(template), FS);
            assert_eq!(t.taps.len(), TAPS_AT_48K);
            assert!(t.level > 0.0, "{template:?}");
            // Response on a fine grid: gain and stopband.
            let mut peak = 0.0f64;
            let mut below = 0.0f64;
            let mut f = 20.0;
            while f < 0.5 * FS {
                let m = t.magnitude(f);
                peak = peak.max(m);
                if f < CORNER_HZ {
                    below = below.max(m);
                }
                f *= 1.002;
            }
            // Envelope: the peak of the table vs its last 2 ms.
            let max = t.taps.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let end = t.taps[TAPS_AT_48K - 96..]
                .iter()
                .fold(0.0f32, |m, v| m.max(v.abs()));
            let decay = 20.0 * (end / max).log10() as f64;
            let centroid = |t: &ResidualTable| {
                let (mut num, mut den) = (0.0, 0.0);
                let mut f = 20.0;
                while f < 0.5 * FS {
                    let m = t.magnitude(f).powi(2);
                    num += f * m * f;
                    den += m * f;
                    f *= 1.01;
                }
                num / den
            };
            let big = design(
                ResidualKey::new(
                    template,
                    &Shape {
                        size_m: 2.0,
                        ..Shape::default()
                    },
                ),
                FS,
            );
            let (c1, c2) = (centroid(&t), centroid(&big));
            println!(
                "{template:?}: level {:.3e}, peak {:+.3} dB, below 1 kHz {:+.1} dB, \
                 decay {decay:+.1} dB, centroid {c1:.0} Hz -> {c2:.0} Hz at Size x2 (x{:.2})",
                t.level,
                20.0 * peak.log10(),
                20.0 * (below / peak).log10(),
                c1 / c2
            );
            assert!(peak <= 1.0 + 1e-3, "{template:?}: {peak}");
            assert!(below < 1e-3 * peak, "{template:?}: {below}");
            assert!(decay < -60.0, "{template:?}: {decay}");
            // The Upright's and Grand's dense modes radiate at one flat
            // weight (`body::UPRIGHT_DENSE_LISTEN`), which moves the
            // centroid less than the 1 / (p q) rule.
            let moves = match template {
                Template::Upright => 1.75,
                Template::Grand | Template::Harp => 1.6,
                Template::Rounded | Template::Violin => 2.0,
            };
            assert!(c1 / c2 > moves, "{template:?}: {c1} -> {c2}");
        }
    }

    /// The table scales with the rate (same duration) and every rate's
    /// design holds test 36's stopband.
    #[test]
    fn the_table_follows_the_rate() {
        for (fs, taps) in [(44_100.0, 960), (96_000.0, 2048), (192_000.0, 4096)] {
            assert_eq!(taps_at(fs), taps);
            let t = design(key(Template::Rounded), fs);
            assert_eq!(t.taps.len(), taps);
            let peak = (1..400)
                .map(|i| t.magnitude(i as f64 * 50.0))
                .fold(0.0, f64::max);
            let below = (1..20)
                .map(|i| t.magnitude(i as f64 * 49.0))
                .fold(0.0, f64::max);
            assert!(below < 1e-3 * peak, "{fs}: {below} vs {peak}");
        }
    }

    /// A swap crossfades: no step larger than the signal's own motion.
    #[test]
    fn a_swap_crossfades() {
        let mut fir = ResidualFir::new(FS, design(key(Template::Rounded), FS));
        let other = Box::new(design(key(Template::Violin), FS));
        let mut out = Vec::new();
        let mut phase = 0.0f64;
        let mut spare = Some(other);
        for n in 0..9_600 {
            if n == 4_800 {
                assert!(fir.can_install());
                assert!(fir.install(spare.take().unwrap()).is_none());
                assert!(!fir.can_install());
            }
            phase += 2.0 * PI * 3_000.0 / FS;
            out.push(fir.tick(phase.sin()));
        }
        assert_eq!(fir.key().unwrap().template, Template::Violin);
        let steps: Vec<f64> = out.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
        let before = steps[2_400..4_790].iter().cloned().fold(0.0, f64::max);
        let after = steps[6_000..].iter().cloned().fold(0.0, f64::max);
        let during = steps[4_790..6_000].iter().cloned().fold(0.0, f64::max);
        assert!(
            during <= 1.05 * before.max(after),
            "{before} {during} {after}"
        );
    }
}
