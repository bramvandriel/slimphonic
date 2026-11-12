//! Tests: Which finished build is installed, and the cutoff grid.

use super::*;
use crate::derive::*;
use sample_asset::NormalizeMode;

fn derived(request: DeriveRequest) -> Box<Derived> {
    Box::new(Derived {
        request,
        asset: build_default_tone_asset(),
        band: None,
        map: None,
    })
}

fn request(generation: u64, normalize: bool) -> DeriveRequest {
    DeriveRequest {
        generation,
        toggles: EditToggles {
            reverse: false,
            swap_stereo: false,
            remove_dc_offset: false,
            normalize: normalize.then_some(NormalizeMode::Peak { target_dbfs: -0.1 }),
        },
        cutoff_hz: None,
        ratio_q: RATIO_ONE,
        keep_onsets: false,
    }
}

#[test]
fn only_the_build_last_asked_for_the_installed_asset_is_installed() {
    let mut instance = new_instance(std::ptr::null());
    let (inst, audio) = instance.parts_mut();
    audio.asset_generation = 3;

    // Built for an older asset: handed back, not installed.
    audio.requested = Some(request(3, true));
    inst.derive.results.offer(derived(request(2, true)));
    inst.install_derived(audio);
    assert!(
        audio.derived.is_none(),
        "a stale generation is not installed"
    );
    inst.derive.results.collect_retired();

    // For this asset, but no longer what was asked for: handed back.
    inst.derive.results.offer(derived(request(3, false)));
    inst.install_derived(audio);
    assert!(
        audio.derived.is_none(),
        "a superseded request is not installed"
    );
    inst.derive.results.collect_retired();

    // The one asked for: installed, and the request is satisfied.
    inst.derive.results.offer(derived(request(3, true)));
    inst.install_derived(audio);
    assert_eq!(
        audio.derived.as_ref().map(|d| d.request),
        Some(request(3, true))
    );
    assert_eq!(audio.requested, None);
}

#[test]
fn cutoffs_round_down_to_sixth_octave_steps() {
    for exact in [20.0f32, 150.0, 1_000.0, 12_000.0, 23_999.0] {
        let q = quantize_cutoff_down(exact);
        assert!(q <= exact, "{exact} rounded up to {q}");
        assert!(
            q > exact / 2f32.powf(1.0 / 6.0) * 0.9999,
            "{exact} fell a whole step: {q}"
        );
    }
    // Two cutoffs within one step share the quantized value; a step
    // apart they don't.
    let step = 2f32.powf(1.0 / 6.0);
    let base = quantize_cutoff_down(1_000.0);
    assert_eq!(quantize_cutoff_down(base * 1.001), base);
    assert!(quantize_cutoff_down(base * step * 1.001) > base);
}
