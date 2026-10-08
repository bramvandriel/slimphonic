//! The Harp body template (review C6): a long narrow soundboard, strung
//! along its centre line.

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::body::{dense_law, template_spec};
use physmod_core::bridge::Template;
use physmod_core::canvas::{self, Outline};
use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;

/// Its first mode sits near 100 Hz, the explicit set reaches 1 kHz (the
/// residual carries the rest).
#[test]
fn the_harp_board_has_a_dense_low_mode_set() {
    let spec = template_spec(Template::Harp);
    let modes = spec.modes();
    let lowest = modes.iter().map(|m| m.freq_hz).fold(f64::MAX, f64::min);
    let highest = modes.iter().map(|m| m.freq_hz).fold(0.0, f64::max);
    assert!((90.0..=120.0).contains(&lowest), "first mode {lowest} Hz");
    assert!(highest >= 1_000.0, "the explicit set ends at {highest} Hz");
    // The strings drive the board along its centre line, so the modes odd
    // across its width: a dozen below 500 Hz, 7 to 60 Hz apart.
    let below = dense_law(Template::Harp, 500.0).len();
    assert!(below >= 10, "{below} modes below 500 Hz");
    assert!(spec.air.is_none(), "no air mode");
}

/// Every exciter plays every register on Shape 4 without blowing up, and
/// the bridge line, the Harp's Key spread, stays on the board.
#[test]
fn the_harp_plays_every_exciter_across_the_compass() {
    for exciter in 0..4 {
        for key in [24u8, 40, 57, 72, 90, 105] {
            let mut inst = Instrument::new();
            inst.set_param_now(params::SHAPE, 4.0);
            inst.set_param_now(params::EXCITER, f64::from(exciter));
            inst.activate(FS, 256);
            let (l, r) =
                preset::render_events(&mut inst, &[(0.0, preset::Ev::On(key, 127))], 0.5, 256);
            let peak = preset::peak(&l).max(preset::peak(&r));
            assert!(
                peak.is_finite() && peak > 1e-4 && peak < 1.0,
                "exciter {exciter} key {key}: peak {peak}"
            );
        }
    }
    let outline = Outline::new(Template::Harp);
    let bridge = canvas::plate_to_canvas(Template::Harp, canvas::bridge_point(Template::Harp));
    for offset in [-0.45, 0.0, 0.4] {
        assert!(
            outline.contains((bridge.0 + offset, bridge.1)),
            "bridge at {offset}"
        );
    }
}
