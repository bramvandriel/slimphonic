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
