//! Param events carry the cookie the plugin handed out in `clap_param_info`. The spec lets a
//! host send null, but Charlatan 3 crashes on its first param event with a null cookie
//! (2026-11-04, an LFO-macher on its XMod), so the host always sends the plugin's own.

use super::fake_plugin::{fake_instrument, fake_param_cookie, FakeState};
use super::*;
use crate::instrument::TransportInfo;

#[test]
fn a_param_event_carries_the_cookie_the_plugin_handed_out() {
    let state = Arc::new(FakeState::default());
    let (mut synth, controls) = fake_instrument(state.clone(), "Fake Synth", 64);
    let transport = TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        ..Default::default()
    };
    controls[0].value.set(0.7);
    crate::audio_role::run_as_audio_role(|| {
        let mut out = vec![0.0f32; 64 * 2];
        synth.render(&mut out, 2, 48_000, 1.0, 1.0, &transport);
    });
    assert!(state.param_value_events.load(Ordering::Relaxed) >= 1);
    assert_eq!(
        state.last_param_cookie.load(Ordering::Relaxed),
        fake_param_cookie() as usize,
        "the event's cookie is the one from get_info, not null"
    );
}
