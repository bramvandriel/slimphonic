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
