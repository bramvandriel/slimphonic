//! Tests: Which finished build is installed, and the cutoff grid.

use super::*;
use crate::derive::*;
use crate::handoff_tests::{shaped_pcm, SERIAL};
use crate::slices::PlayedSlice;
use clap_test_host::TestPlugin;
use sample_asset::NormalizeMode;

fn derived(request: DeriveRequest) -> Box<Derived> {
    Box::new(Derived {
        request,
        sample_frames: build_default_tone_asset().frame_count(),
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
        tune_cents: None,
        slicer_mode: false,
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

/// A build of the installed raw sample whose asset is `asset_frames` long but whose sample is
/// the raw length, as a mirrored build's is.
fn padded_build(audio: &AudioState, params: &Params, asset_frames: usize) -> Box<Derived> {
    let raw = &audio.asset;
    let channels = usize::from(raw.channels);
    let mut data = raw.raw_data().to_vec();
    data.resize(asset_frames * channels, 0.0);
    Box::new(Derived {
        request: DeriveRequest {
            generation: audio.asset_generation,
            toggles: params.edit_toggles(),
            cutoff_hz: None,
            ratio_q: RATIO_ONE,
            keep_onsets: false,
            tune_cents: None,
            slicer_mode: false,
        },
        asset: SampleAsset::new(raw.channels, raw.sample_rate, data),
        sample_frames: raw.frame_count(),
        band: None,
        map: None,
    })
}

/// Every place a fraction of the sample becomes frames (the markers, the play region, a
/// slice's span, the playhead readout) and a retime count frames of the sample's own length,
/// never of an asset longer than it.
#[test]
fn fractions_become_frames_of_the_sample_however_long_the_asset() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&[(PARAM_PLAY_START, 0.25), (PARAM_PLAY_END, 0.75)]);
    assert!(plugin.load(&shaped_pcm(48_000, |_| 0.5)));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process(None, &mut l, &mut r, &[]);
    // SAFETY: nothing else processes this instance while the test runs.
    let (shared, audio) = unsafe {
        (
            Plugin::shared_of(plugin.ptr()),
            Plugin::audio_of(plugin.ptr()),
        )
    };
    let params = &shared.params;
    audio.derived = Some(padded_build(audio, params, 96_000));
    assert_eq!(audio.sample_frames(), 48_000);

    assert_eq!(audio.loop_settings(params).play_end, 36_000, "Play End");
    let slice = PlayedSlice {
        start: 0.25,
        end: 0.5,
        gain: 1.0,
        pitch: 0.0,
        reverse: false,
    };
    assert_eq!(audio.slice_span(params, &slice), (12_000.0, 24_000.0));

    // A note at the root from Play Start: the readout is a fraction of the sample.
    plugin.process(None, &mut l, &mut r, &[60]);
    let ext = unsafe { plugin.extension::<ClapPluginSamplerPlayhead>(CLAP_EXT_SAMPLER_PLAYHEAD) }
        .expect("playhead extension");
    let mut at = 0.0f32;
    assert!(unsafe { (ext.get)(plugin.ptr(), &mut at) });
    assert!(
        (at - (12_000.0 + 256.0) / 48_000.0).abs() < 1e-4,
        "playhead at {at}"
    );

    // A build of the same sample in a longer asset moves no voice: no retime, so no dip.
    let next = padded_build(audio, params, 144_000);
    audio.requested = Some(DeriveRequest {
        cutoff_hz: Some(20_000.0),
        ..next.request
    });
    let mut next = next;
    next.request.cutoff_hz = Some(20_000.0);
    shared.derive.results.offer(next);
    let before = l[255];
    plugin.process(None, &mut l, &mut r, &[]);
    assert_eq!(
        audio.derived.as_ref().unwrap().asset.frame_count(),
        144_000,
        "installed"
    );
    assert!(before > 0.1, "the note sounds");
    assert!(
        l.iter().all(|s| (s - before).abs() < 1e-4),
        "the voice went on where it was: {}",
        l[0]
    );
}
