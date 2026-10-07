//! Shared note builders and renders for the integration tests.
#![allow(dead_code)]

use physmod_core::bridge::Template;
use physmod_core::defaults;
use physmod_core::engine::{Engine, EngineConfig, ExciterSpec, NoteSpec, StringModel};
use physmod_core::exciters::bow::FrictionParams;
use physmod_core::fdtd_string::StringParams;
use physmod_core::units;

pub const FS: f64 = 48_000.0;

pub fn single(
    model: StringModel,
    string: StringParams,
    exciter: ExciterSpec,
    position: f64,
) -> NoteSpec {
    NoteSpec {
        model,
        string,
        strings: 1,
        detune_cents: [0.0; 3],
        strength: [1.0; 3],
        overrides: [None; 3],
        exciter,
        position,
        secondary_share: 0.0,
        secondary: true,
        damper: None,
        termination: None,
        buzz: None,
        secondary_stiffness: 1.0,
        heard: 1.0,
    }
}

pub fn hammer_note(model: StringModel, string: StringParams, velocity: u8) -> NoteSpec {
    single(
        model,
        string,
        ExciterSpec::Hammer(defaults::hammer(string.f0, velocity)),
        defaults::HAMMER_POSITION,
    )
}

pub fn bow_note(
    model: StringModel,
    string: StringParams,
    force: f64,
    speed: f64,
    beta: f64,
) -> NoteSpec {
    single(
        model,
        string,
        ExciterSpec::Bow {
            force,
            speed,
            friction: FrictionParams::default(),
            attack: physmod_core::exciters::bow::BOW_ATTACK_S,
        },
        beta,
    )
}

/// Engine config at `FS`. (No oversampling since plan 21.3; a note the
/// FDTD grid cannot resolve plays on the waveguide.)
pub fn config_for(template: Template, _string: &StringParams) -> EngineConfig {
    EngineConfig::new(FS, template)
}

/// Whether the Init-like string `s` stays on FDTD at `FS`.
pub fn stays_fdtd(s: &StringParams) -> bool {
    units::fdtd_fits(s.f0, s.stiffness, s.bend_range, s.loss().sigma1, FS)
}

pub fn render(config: EngineConfig, note: &NoteSpec, seconds: f64) -> (Vec<f32>, Engine) {
    let mut e = Engine::new(config);
    e.note_on(note).expect("a free voice");
    let mut out = vec![0.0f32; (seconds * FS) as usize];
    for chunk in out.chunks_mut(64) {
        e.process(chunk);
    }
    (out, e)
}

/// One BS.1770 K-weighting biquad (48 kHz coefficients).
struct Biquad {
    b: [f64; 3],
    a: [f64; 3],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[1] * self.y[0]
            - self.a[2] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// Loudness (LUFS, mono) of `x`: K-weighting, then -0.691 + 10 log10 of
/// the mean square.
pub fn loudness(x: &[f32]) -> f64 {
    let mut shelf = Biquad {
        b: [
            1.535_124_859_586_97,
            -2.691_696_189_406_38,
            1.198_392_810_852_85,
        ],
        a: [1.0, -1.690_659_293_182_41, 0.732_480_774_215_85],
        x: [0.0; 2],
        y: [0.0; 2],
    };
    let mut high_pass = Biquad {
        b: [1.0, -2.0, 1.0],
        a: [1.0, -1.990_047_454_833_98, 0.990_072_250_366_21],
        x: [0.0; 2],
        y: [0.0; 2],
    };
    let ms = x
        .iter()
        .map(|&v| high_pass.tick(shelf.tick(v as f64)).powi(2))
        .sum::<f64>()
        / x.len() as f64;
    -0.691 + 10.0 * ms.log10()
}

/// IEC 61672 A-weighting gain (linear power) at `f` Hz, 0 dB at 1 kHz.
#[allow(dead_code)]
pub fn a_weight_power(f: f64) -> f64 {
    let f2 = f * f;
    let ra = 12194.0f64.powi(2) * f2 * f2
        / ((f2 + 20.6f64.powi(2))
            * ((f2 + 107.7f64.powi(2)) * (f2 + 737.9f64.powi(2))).sqrt()
            * (f2 + 12194.0f64.powi(2)));
    // +2.0 dB puts 1 kHz at 0 dB.
    (ra * 10f64.powf(2.0 / 20.0)).powi(2)
}

/// A-weighted energy of `x` per 2048-sample frame (43 ms at 48 kHz, Hann,
/// hop 1024): the frames a "dBA" comparison is made of.
#[allow(dead_code)]
pub fn a_weighted_frames(x: &[f32]) -> Vec<f64> {
    const N: usize = 2048;
    let window = fft::hann_window(N);
    let weights: Vec<f64> = (0..N / 2)
        .map(|b| a_weight_power(b as f64 * FS / N as f64))
        .collect();
    let mut frames = Vec::new();
    let mut start = 0;
    while start + N <= x.len() {
        let mut re: Vec<f32> = x[start..start + N]
            .iter()
            .zip(&window)
            .map(|(v, w)| v * w)
            .collect();
        let mut im = vec![0.0f32; N];
        fft::fft_in_place(&mut re, &mut im);
        let e: f64 = (1..N / 2)
            .map(|b| weights[b] * ((re[b] as f64).powi(2) + (im[b] as f64).powi(2)))
            .sum();
        frames.push(e);
        start += N / 2;
    }
    frames
}

/// How loud `variant - reference` is, A-weighted, in dB re the
/// reference: over the whole render (total energy ratio), and in its
/// worst frame (that frame's difference re the reference's mean frame).
#[allow(dead_code)]
pub fn difference_dba(reference: &[f32], variant: &[f32]) -> (f64, f64) {
    let diff: Vec<f32> = reference.iter().zip(variant).map(|(a, b)| b - a).collect();
    let (d, r) = (a_weighted_frames(&diff), a_weighted_frames(reference));
    let (sd, sr) = (d.iter().sum::<f64>(), r.iter().sum::<f64>());
    let mean = sr / r.len() as f64;
    let worst = d.iter().fold(0.0f64, |m, v| m.max(*v));
    (10.0 * (sd / sr).log10(), 10.0 * (worst / mean).log10())
}

/// When (s, the frame's start) `variant - reference` is loudest,
/// A-weighted (see [`difference_dba`]).
#[allow(dead_code)]
pub fn worst_difference_s(reference: &[f32], variant: &[f32]) -> f64 {
    let diff: Vec<f32> = reference.iter().zip(variant).map(|(a, b)| b - a).collect();
    let d = a_weighted_frames(&diff);
    let i = (0..d.len()).fold(0, |m, i| if d[i] > d[m] { i } else { m });
    (i * 1024) as f64 / FS
}

/// Largest sample-to-sample step inside `range`, relative to the largest
/// step in the +-10 ms around it (the local envelope of the signal's own
/// motion; a click stands out of it). Returns the worst ratio in dB.
pub fn worst_step_db(y: &[f32], range: std::ops::Range<usize>) -> f64 {
    let d: Vec<f64> = y.windows(2).map(|w| (w[1] - w[0]).abs() as f64).collect();
    let win = (0.01 * FS) as usize;
    let mut worst = f64::MIN;
    for n in range {
        if n >= d.len() {
            break;
        }
        let lo = n.saturating_sub(win);
        let hi = (n + win).min(d.len());
        let around = d[lo..n.saturating_sub(1)]
            .iter()
            .chain(d[(n + 2).min(hi)..hi].iter())
            .fold(0.0f64, |m, v| m.max(*v));
        if around < 1e-7 {
            continue; // silence: nothing to click against
        }
        worst = worst.max(20.0 * (d[n] / around).log10());
    }
    worst
}
