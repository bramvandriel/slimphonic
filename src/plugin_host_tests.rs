//! `PluginHost` through both of its owners, against the fake CLAP plugin.

use crate::audio::TrackHandle;
use crate::clap_host::fake_plugin::{fake_effect_sized, fake_instrument, FakeState};
use crate::effects::EffectSlot;
use crate::plugin_gui::RestartReport;
use crate::plugin_source::PluginSource;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const BLOCK: usize = 256;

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
