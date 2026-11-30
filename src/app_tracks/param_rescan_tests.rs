//! `clap_host_params` (`rescan`, `clear`, `request_flush`) from the test
//! probe, through the real host extension and the app's per-frame poll.

use super::*;
use crate::clap_host::test_probe_tests::{decode_probe_log, probe_info};
use crate::clap_host::ALL_RESCANS_LOGGED;
use crate::effects::Effect;
use crate::parameters::{ParameterId, ParameterOwner};
use clap_abi::*;
use std::sync::atomic::Ordering;

const SHAPE: usize = 6;
const RENAME_TRIGGER: usize = 7;
const RECORD_FLUSH: u16 = 0xF002;

struct Probe {
    app: SlimphonicApp,
    slot: Arc<effects::EffectSlot>,
    track_id: u64,
}

fn probe_on_a_track() -> Probe {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let chain_owner = app.tracks[idx].track.clone();
    app.add_effect_to_chain(
        &chain_owner.effects,
        &AnyPluginInfo::from_arc(Arc::new(probe_info())),
    );
    let slot = chain_owner.effects.snapshot()[0].clone();
    Probe {
        track_id: app.tracks[idx].id,
        app,
        slot,
    }
}

impl Probe {
    fn host_params(&self) -> (&'static ClapHostParams, *const ClapHost) {
        self.slot
            .with_clap_main_thread(|m| m.host_params_for_test())
            .expect("a CLAP slot")
    }

    fn rescan(&self, flags: u32) {
        let (ext, host) = self.host_params();
        unsafe { (ext.rescan)(host, flags) };
    }

    /// Turns the probe's Rename Trigger on and lets it call `rescan(INFO)`
    /// the way it does: the trigger reaches it in a flush, it asks for a
    /// main-thread callback, the callback renames and rescans.
    fn trigger_rename(&mut self) {
        self.slot.controls[RENAME_TRIGGER].value.set(1.0);
        self.slot
            .with_clap_effect_mut(|e| e.flush_pending_params_offline());
        self.app.service_plugin_callbacks();
    }

    fn flush_records(&self) -> usize {
        let state = self
            .slot
            .with_clap_main_thread(|m| m.save_state())
            .flatten()
            .expect("clap.state");
        decode_probe_log(&state)
            .1
            .iter()
            .filter(|r| r.event_type == RECORD_FLUSH)
            .count()
    }
}

#[test]
fn a_rename_reaches_every_clone_and_refreshes_the_text_cache() {
    let mut probe = probe_on_a_track();
    let clone = probe.slot.controls.clone();
    assert!(clone[SHAPE].has_name("Shape"));
    let queries = |p: &Probe| {
        p.slot
            .with_clap_main_thread(|m| {
                m.param_text(SHAPE, 0.0);
                m.text_queries
            })
            .unwrap()
    };
    assert_eq!(queries(&probe), 1);
    assert_eq!(
        queries(&probe),
        1,
        "an unchanged value is served from cache"
    );

    probe.trigger_rename();
    probe.app.poll_plugin_params();

    assert!(
        clone[SHAPE].has_name("Shape (renamed)"),
        "{}",
        clone[SHAPE].name()
    );
    assert!(probe.slot.controls[SHAPE].has_name("Shape (renamed)"));
    assert_eq!(queries(&probe), 2, "the rescan dropped the cached text");
    assert!(clone[SHAPE].flags().is_enum(), "metadata re-read intact");
}

#[test]
fn rescan_all_logs_and_behaves_as_info_plus_values() {
    let mut probe = probe_on_a_track();
    probe.trigger_rename();
    // Discard the probe's own INFO request: ALL alone must do the work.
    probe.slot.readouts.take_param_rescan();
    probe
        .slot
        .with_clap_effect_mut(|e| e.inject_param_value_for_test(0, 0.7));
    let logged_before = ALL_RESCANS_LOGGED.load(Ordering::Relaxed);
    probe.rescan(CLAP_PARAM_RESCAN_ALL);
    probe.app.poll_plugin_params();

    assert!(probe.slot.controls[SHAPE].has_name("Shape (renamed)"));
    assert!((probe.slot.controls[0].value.get() - 0.7).abs() < 1e-6);
    assert!(
        ALL_RESCANS_LOGGED.load(Ordering::Relaxed) > logged_before,
        "the ALL request is logged"
    );
}

#[test]
fn rescan_values_adopts_a_plugin_side_change_without_latching() {
    let mut probe = probe_on_a_track();
    probe
        .slot
        .with_clap_effect_mut(|e| e.inject_param_value_for_test(0, 0.7));
    assert_eq!(probe.slot.controls[0].value.get(), 0.5, "not read back yet");
    probe.rescan(CLAP_PARAM_RESCAN_VALUES);
    probe.app.poll_plugin_params();

    assert!((probe.slot.controls[0].value.get() - 0.7).abs() < 1e-6);
    assert!(!probe.slot.controls[0].is_automation_overridden());
}

#[test]
fn clear_drops_the_automation_target_and_the_override_latch() {
    let mut probe = probe_on_a_track();
    let owner = ParameterOwner::TrackEffect(probe.track_id, probe.slot.id);
    let cleared = ParameterId::PluginParam(owner, 0);
    let kept = ParameterId::PluginParam(owner, 5);
    let auto = probe.app.add_automation_track();
    probe.app.tracks[auto].add_automation_target(cleared);
    probe.app.tracks[auto].add_automation_target(kept);
    // What the app does after a target pick: the targets get their identity.
    probe.app.resolve_targets();
    probe.slot.controls[0].latch_automation_override();
    assert!(probe.slot.controls[0].is_automation_overridden());

    let (ext, host) = probe.host_params();
    unsafe { (ext.clear)(host, 0, CLAP_PARAM_CLEAR_ALL) };
    probe.app.poll_plugin_params();

    // The frames that follow must not bring the target back: its plugin and parameter still exist.
    probe.app.resolve_targets();
    assert_eq!(probe.app.tracks[auto].automation_targets, vec![kept]);
    assert!(!probe.slot.controls[0].is_automation_overridden());
}

#[test]
fn request_flush_with_nothing_pending_still_reaches_the_plugin() {
    let probe = probe_on_a_track();
    let deliver = |p: &Probe| p.slot.with_clap_effect_mut(|e| e.deliver_pending_params());
    deliver(&probe);
    assert_eq!(probe.flush_records(), 0, "no request: nothing is flushed");

    let (ext, host) = probe.host_params();
    unsafe { (ext.request_flush)(host) };
    deliver(&probe);
    assert_eq!(probe.flush_records(), 1, "the request forces one flush");
    deliver(&probe);
    assert_eq!(probe.flush_records(), 1, "and only one");
}
