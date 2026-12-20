//! The overtone work on a sustained note: where its fundamental is and how it wobbles, the
//! warp that holds it at one exact pitch, and each overtone's slow level and phase steadied.

use std::f64::consts::{PI, TAU};

/// The analysis window; narrower overtones than 12 Hz apart do not occur above the lowest note.
const WINDOW_SECS: f64 = 0.08;
/// Overtones the pitch tracking reads (phase advances stay under half a turn per hop).
const TRACKED: usize = 8;
/// The pitch tracking's hop and the window of its coarse search.
const TRACK_HOP_SECS: f64 = 0.005;
const COARSE_SECS: f64 = 1.0;
/// The coarse search's reach and step, in cents, and the overtones it adds up.
const COARSE_CENTS: i32 = 80;
const COARSE_OVERTONES: usize = 4;
/// Smoothing of the tracked pitch over five hops.
const SMOOTH: [f64; 5] = [1.0, 3.0, 4.0, 3.0, 1.0];
const SINC_HALF_WIDTH: usize = 16;

pub type Complex = (f64, f64);

/// Complex amplitudes of overtones 1..=`overtones`, one row per frame: a Hann window of `win`
/// frames every `hop`, the phase counted from the file's first frame, so `a cos(w n + p)` reads
/// `a e^{jp}`.
pub struct Overtones {
    pub hop: usize,
    pub win: usize,
    pub overtones: usize,
    pub a: Vec<Complex>,
}

impl Overtones {
    pub fn frames(&self) -> usize {
        self.a.len() / self.overtones
    }

    pub fn row(&self, k: usize) -> &[Complex] {
        &self.a[k * self.overtones..(k + 1) * self.overtones]
    }

    /// The file frame frame `k`'s window is centred on.
    pub fn centre(&self, k: usize) -> usize {
        k * self.hop + self.win / 2
    }
}

pub fn analyse(x: &[f32], f: f64, rate: f64, overtones: usize, hop: usize) -> Overtones {
    let win = (WINDOW_SECS * rate) as usize;
    let hann: Vec<f64> = (0..win)
        .map(|i| 0.5 - 0.5 * (TAU * i as f64 / win as f64).cos())
        .collect();
    let scale = 2.0 / hann.iter().sum::<f64>();
    let mut a = Vec::new();
    for s in (0..).step_by(hop).take_while(|s| s + win <= x.len()) {
        let xw: Vec<f64> = x[s..s + win]
            .iter()
            .zip(&hann)
            .map(|(v, w)| f64::from(*v) * w)
            .collect();
        for h in 1..=overtones {
            let w = TAU * h as f64 * f / rate;
            let (mut cr, mut ci) = ((w * s as f64).cos(), -(w * s as f64).sin());
            let (step_r, step_i) = (w.cos(), -w.sin());
            let (mut re, mut im) = (0.0, 0.0);
            for v in &xw {
                re += v * cr;
                im += v * ci;
                (cr, ci) = (cr * step_r - ci * step_i, cr * step_i + ci * step_r);
            }
            a.push((re * scale, im * scale));
        }
    }
    Overtones {
        hop,
        win,
        overtones,
        a,
    }
}

fn norm((re, im): Complex) -> f64 {
    re * re + im * im
}

/// How far the fundamental is from the analysis frequency, in Hz, between each frame and the
/// next: the strong overtones' phase advances, each divided by its number, weighted by power
/// times number squared.
fn deviation(o: &Overtones, rate: f64) -> Vec<f64> {
    let per_hz = TAU * o.hop as f64 / rate;
    (1..o.frames())
        .map(|k| {
            let (prev, next) = (o.row(k - 1), o.row(k));
            let power: Vec<f64> = (0..o.overtones)
                .map(|h| norm(prev[h]).min(norm(next[h])))
                .collect();
            let top = power.iter().fold(0.0, |m: f64, p| m.max(*p));
            let (mut num, mut den) = (0.0, 0.0);
            for (h, p) in power.iter().enumerate().filter(|(_, p)| **p > top * 1e-3) {
                let ((pr, pi), (nr, ni)) = (prev[h], next[h]);
                let advance = (ni * pr - nr * pi).atan2(nr * pr + ni * pi);
                let n = (h + 1) as f64;
                num += p * n * advance / per_hz;
                den += p * n * n;
            }
            num / den.max(1e-30)
        })
        .collect()
}

pub fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// The fundamental of `x` within `COARSE_CENTS` of `nominal`: where the first overtones' spectrum
/// stands highest (a weak fundamental does not matter), then two steps of phase tracking.
pub fn fundamental(x: &[f32], nominal: f64, rate: f64) -> f64 {
    let n = x.len().min((COARSE_SECS * rate) as usize);
    let hann: Vec<f64> = (0..n)
        .map(|i| 0.5 - 0.5 * (TAU * i as f64 / n as f64).cos())
        .collect();
    let at = |f: f64| -> f64 {
        let (mut re, mut im, mut ph) = (0.0f64, 0.0f64, 0.0f64);
        let w = TAU * f / rate;
        for (v, h) in x.iter().zip(&hann) {
            re += f64::from(*v) * h * ph.cos();
            im += f64::from(*v) * h * ph.sin();
            ph += w;
        }
        (re * re + im * im).sqrt().sqrt()
    };
    let score = |c: i32| -> f64 {
        let f = nominal * (f64::from(c) / 1200.0).exp2();
        (1..=COARSE_OVERTONES).map(|h| at(f * h as f64)).sum()
    };
    let best = (-COARSE_CENTS..=COARSE_CENTS)
        .max_by(|a, b| score(*a).total_cmp(&score(*b)))
        .unwrap_or(0);
    let mut f = nominal * (f64::from(best) / 1200.0).exp2();
    for _ in 0..2 {
        let o = analyse(x, f, rate, TRACKED, (TRACK_HOP_SECS * rate) as usize);
        f += median(deviation(&o, rate));
    }
    f
}

/// The power of the odd multiples of `f / 2` over that of the even ones (up to the sixth): large
/// when `x` is a note an octave below `f`, whose overtones fall between the ones of `f`.
pub fn half_multiples(x: &[f32], f: f64, rate: f64) -> f64 {
    let o = analyse(x, f / 2.0, rate, 6, (TRACK_HOP_SECS * rate) as usize);
    let (level, _) = means(&o, 0, usize::MAX);
    let power = |parity: usize| {
        level
            .iter()
            .skip(parity)
            .step_by(2)
            .map(|l| l * l)
            .sum::<f64>()
    };
    power(0) / power(1).max(1e-30)
}

/// The fundamental over time: Hz and the overtones' level in dB at each hop, from `start` frames.
pub struct Track {
    pub start: f64,
    pub hop: f64,
    pub hz: Vec<f64>,
    pub db: Vec<f64>,
}

impl Track {
    pub fn new(x: &[f32], f: f64, rate: f64) -> Self {
        let o = analyse(x, f, rate, TRACKED, (TRACK_HOP_SECS * rate) as usize);
        let dev = deviation(&o, rate);
        let hz = (0..dev.len())
            .map(|k| {
                let near =
                    |i: isize| dev[(k as isize + i).clamp(0, dev.len() as isize - 1) as usize];
                let sum: f64 = SMOOTH
                    .iter()
                    .enumerate()
                    .map(|(i, w)| w * near(i as isize - 2))
                    .sum();
                f + sum / SMOOTH.iter().sum::<f64>()
            })
            .collect();
        let power = |k: usize| o.row(k).iter().map(|c| norm(*c)).sum::<f64>();
        let db = (0..dev.len())
            .map(|k| 10.0 * (0.5 * (power(k) + power(k + 1))).max(1e-30).log10())
            .collect();
        Self {
            start: (o.centre(0) + o.hop / 2) as f64,
            hop: o.hop as f64,
            hz,
            db,
        }
    }

    /// The frame hop `k` stands at.
    pub fn frame(&self, k: usize) -> f64 {
        self.start + k as f64 * self.hop
    }

    /// The fundamental in Hz at source frame `pos`, held beyond the ends.
    pub fn at(&self, pos: f64) -> f64 {
        let k = ((pos - self.start) / self.hop).clamp(0.0, (self.hz.len() - 1) as f64);
        let (i, t) = (k.floor() as usize, k.fract());
        self.hz[i] * (1.0 - t) + self.hz[(i + 1).min(self.hz.len() - 1)] * t
    }
}

/// 0 before `from`, 1 from `to`, a smooth step between.
pub fn ramp(n: usize, (from, to): (usize, usize)) -> f64 {
    let t = ((n as f64 - from as f64) / (to - from).max(1) as f64).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The source frame each of `len` output frames reads: the recording itself before `fade.0`,
/// from `fade.1` on a pitch of exactly `to` Hz where `track` follows the source's, a blend of the
/// two in between.
pub fn positions(track: &Track, to: f64, fade: (usize, usize), len: usize) -> Vec<f64> {
    let mut pos = Vec::with_capacity(len);
    let mut p = 0.0;
    for n in 0..len {
        pos.push(p);
        let w = ramp(n, fade);
        p += 1.0 - w + w * to / track.at(p);
    }
    pos
}

/// `x` read at `pos` (band-limited), the frames that read at their own index copied as they are.
pub fn read(x: &[f32], pos: &[f64]) -> Vec<f32> {
    pos.iter()
        .enumerate()
        .map(|(n, &p)| match p == n as f64 {
            true => x[n],
            false => resampling::sinc_interpolate(x, p, 1.0, SINC_HALF_WIDTH, None),
        })
        .collect()
}

/// Each overtone's mean level (rms) and mean phase over the frames centred in `from..to`.
pub fn means(o: &Overtones, from: usize, to: usize) -> (Vec<f64>, Vec<f64>) {
    let rows: Vec<&[Complex]> = (0..o.frames())
        .filter(|k| (from..to).contains(&o.centre(*k)))
        .map(|k| o.row(k))
        .collect();
    let n = rows.len().max(1) as f64;
    (0..o.overtones)
        .map(|h| {
            let level = (rows.iter().map(|r| norm(r[h])).sum::<f64>() / n).sqrt();
            let (re, im) = rows
                .iter()
                .fold((0.0, 0.0), |s, r| (s.0 + r[h].0, s.1 + r[h].1));
            (level, im.atan2(re))
        })
        .unzip()
}

/// Moves every overtone of `x` (analysed in `o` at `f`) to its mean `level` at `phase`, leaving
/// `keep` of its own level movement; what lies between the overtones stays. The correction fades
/// in over `fade`.
pub fn steady(
    x: &mut [f32],
    o: &Overtones,
    (f, rate): (f64, f64),
    (level, phase): (&[f64], &[f64]),
    keep: f64,
    fade: (usize, usize),
) {
    let frames = o.frames();
    for h in 0..o.overtones {
        let w = TAU * (h + 1) as f64 * f / rate;
        // Through the fade the phase is turned, never faded as a difference (opposed phases
        // would cancel halfway): the turn is unwrapped back from the settled end, the level
        // moves by the fade's weight.
        let (mut diff, mut turn) = (vec![(0.0, 0.0); frames], 0.0);
        for k in (0..frames).rev() {
            let c = ramp(o.centre(k), fade);
            if c == 0.0 {
                break;
            }
            let a = o.row(k)[h];
            let (amp, theta) = (norm(a).sqrt(), a.1.atan2(a.0));
            let mut d = (phase[h] - theta + PI).rem_euclid(TAU) - PI;
            d += TAU * ((turn - d) / TAU).round();
            turn = d;
            let moved = amp + c * (level[h] + keep * (amp - level[h]) - amp);
            let angle = theta + c * d;
            diff[k] = (moved * angle.cos() - a.0, moved * angle.sin() - a.1);
        }
        for (n, sample) in x.iter_mut().enumerate().skip(fade.0.saturating_sub(o.hop)) {
            let pos =
                ((n as f64 - o.win as f64 / 2.0) / o.hop as f64).clamp(0.0, (frames - 1) as f64);
            let k = (pos.floor() as usize).min(frames - 2);
            let t = pos - k as f64;
            let re = diff[k].0 * (1.0 - t) + diff[k + 1].0 * t;
            let im = diff[k].1 * (1.0 - t) + diff[k + 1].1 * t;
            let (c, s) = ((w * n as f64).cos(), (w * n as f64).sin());
            *sample += (re * c - im * s) as f32;
        }
    }
}
