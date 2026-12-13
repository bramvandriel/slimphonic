//! `PluginHost` through both of its owners, against the fake CLAP plugin; and the helpers the
//! timing tests share to host a committed bundled `.clap` as an effect slot.

use crate::audio::TrackHandle;
use crate::clap_host::fake_plugin::{fake_effect_sized, fake_instrument, FakeState};
use crate::clap_host::{plugins_in_file, ClapPluginInfo};
use crate::effects::EffectSlot;
use crate::plugin_gui::RestartReport;
use crate::plugin_source::{PluginSource, SavedPluginState};
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub(crate) const RATE: u32 = 48_000;
pub(crate) const BLOCK: usize = 256;

/// The committed bundled plugin `plugins/<dir>/<file>`, loaded by path.
pub(crate) fn bundled(dir: &str, file: &str) -> ClapPluginInfo {
    let path = crate::plugin_library::bundled_clap(dir, file);
    plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{} must load (it is committed)", path.display()))
}

/// A bundled effect as the app builds a slot: instantiated with `state` restored on the
/// main-thread half, then the slot, which caches the latency delay compensation reads.
pub(crate) fn bundled_slot(
    dir: &str,
    file: &str,
    state: Option<&SavedPluginState>,
) -> Arc<EffectSlot> {
    let info = bundled(dir, file);
    let source = PluginSource::Clap {
        path: info.path.clone(),
        plugin_id: info.plugin_id.clone(),
    };
    let loaded = source
        .instantiate_effect(&info.name, RATE, state, crate::effects::EffectRole::Audio)
        .expect("a bundled plugin loads");
    assert!(!loaded.state_refused);
    EffectSlot::from_parts(
        info.name,
        source,
        loaded.controls,
        loaded.plugin,
        loaded.native_gui,
        loaded.facts,
        None,
    )
}

pub(crate) fn set_control(slot: &EffectSlot, name: &str, value: f32) {
    crate::effects::find_control(&slot.controls, name)
        .unwrap_or_else(|| panic!("no control {name}"))
        .value
        .set(value);
}

/// `input` (mono, sent to both channels) through the slot in a one-slot chain, block by block;
/// the left channel out.
pub(crate) fn through(slot: &Arc<EffectSlot>, input: &[f32]) -> Vec<f32> {
    let chain = crate::effects::EffectChain::new();
    chain.edit(|slots| slots.push(slot.clone()));
    let transport = crate::instrument::TransportInfo::default();
    let mut out = Vec::with_capacity(input.len());
    crate::audio_role::run_as_audio_role(|| {
        for chunk in input.chunks(BLOCK) {
            let mut buffer: Vec<f32> = chunk.iter().flat_map(|&s| [s, s]).collect();
            chain.process(
                &mut buffer,
                2,
                RATE,
                &transport,
                0,
                crate::effects::InputLateness::NONE,
                &mut Vec::new(),
                &mut |_: u64, _: &mut Vec<f32>| None,
            );
            out.extend(buffer.chunks(2).map(|f| f[0]));
        }
    });
    out
}

/// Where a signal starts, the one definition every timing test uses: the first frame whose
/// 2 ms running peak reaches half the signal's steady peak.
pub(crate) fn half_rise(x: &[f32]) -> usize {
    let peak_at = |n: usize| {
        x[n.saturating_sub(95)..=n]
            .iter()
            .fold(0.0f32, |m, s| m.max(s.abs()))
    };
    let steady = (0..x.len()).map(peak_at).fold(0.0f32, f32::max);
    (0..x.len())
        .find(|&n| peak_at(n) >= steady / 2.0)
        .expect("a rise")
}

/// The bundled Zuiver in Precise, chosen by the Mode parameter after load, and the restart it
/// asks for run.
pub(crate) fn precise_zuiver() -> Arc<EffectSlot> {
    let slot = bundled_slot("slimphonic_zuiver", "zuiver.clap", None);
    set_control(&slot, "Mode", 1.0);
    through(&slot, &[0.0; BLOCK]);
    assert!(
        slot.service_restart(None).is_some(),
        "Mode asks for a restart"
    );
    slot
}

#[test]
fn an_effect_and_an_instrument_save_restart_and_close_through_one_host() {
    let fx = Arc::new(FakeState::default());
    let (processor, controls) = fake_effect_sized(fx.clone(), "Fake FX", BLOCK);
    let slot = EffectSlot::new(
        "Fake FX".to_string(),
        PluginSource::Clap {
            path: "/nowhere/fake.clap".into(),
            plugin_id: "com.slimphonic.fake".to_string(),
        },
        controls,
        processor,
        None,
    );
    let synth = Arc::new(FakeState::default());
    let track = TrackHandle::new(0);
    track.set_instrument(Some(fake_instrument(synth.clone(), "Fake Synth", BLOCK).0));

    // Both reach their main-thread half and report the same state the same way.
    assert!(slot.host.with_clap_main_thread(|_| ()).is_some());
    assert!(track.with_clap_main_thread(|_| ()).is_some());
    assert_eq!(
        slot.save_state(None).map(|s| s.encode()),
        track.save_instrument_state(None).map(|s| s.encode())
    );

    // A restart is serviced and its latency lands in each owner's own atomic.
    let restarted = Some(RestartReport::Restarted {
        latency: 0,
        has_sidechain: false,
    });
    fx.request_restart();
    synth.request_restart();
    assert_eq!(slot.service_restart(None), restarted);
    assert_eq!(track.service_instrument_restart(None), restarted);
    assert_eq!(slot.latency.load(Ordering::Relaxed), 0);
    assert_eq!(track.instrument_latency(), 0);

    // Closing the effect's editor destroys its GUI and clears its flag; swapping the
    // instrument out forgets the GUI answer and the host's main-thread half.
    slot.show_editor.store(true, Ordering::Relaxed);
    slot.close_editor();
    assert!(!slot.show_editor.load(Ordering::Relaxed));
    track.set_instrument(None);
    assert!(track.with_native_gui_mut(|_| ()).is_none());
}
