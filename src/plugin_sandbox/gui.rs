//! The app's main-thread half of a sandboxed plugin: `SandboxedGui` is the slot's `NativeGui`,
//! so the parameter poll, saving and undo find it like any other (`docs/plugin-hosting.md`,
//! sandbox). It owns the host child. The plugin's own edits arrive through the shared block's
//! edit ring and are adopted by the in-process rules; a save asks the child over the socket and
//! falls back to the last good state when the child does not answer. Each frame's `tick`
//! looks at the child (`Host::check`, once a second); a dead one is reported once, with what
//! the slot lost, through `take_child_news`.
//!
//! The child runs the plugin's main-thread chores and restarts itself; what the app reads every
//! frame (the latency, the ports, a restart's report) it publishes in the block
//! (`Block::facts`), so no per-frame row here waits on the child's main thread. The track's
//! name and colour go to it without a reply. The plugin's window, text and the rest keep the
//! trait's defaults until the units that bring them.

use super::link::TrackInfo;
use super::link::{Reply, Request};
use super::proxy::{ParamLink, Shared};
use super::wire::{EDIT_CONTROLS, EDIT_GESTURE_BEGIN, EDIT_GESTURE_END, EDIT_VALUE, OUT_EDITS};
use super::{Host, SYNC_TIMEOUT};
use crate::audio::DropsSeen;
use crate::effects::EffectControl;
use crate::param_mirror::{adopt_plugin_edit, adopt_plugin_param_value};
use crate::plugin_gui::{
    ChildNews, NativeGui, OwnedTrackInfo, PluginFailure, PluginTrackInfo, RenderSwitch,
    RestartContext, RestartReport,
};
use crate::plugin_readouts::ATTENTION_RESTART;
use crate::plugin_source::{PluginSource, SavedPluginState};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct SandboxedGui {
    /// Dropped (with the slot, before its audio half) it kills and reaps the child.
    host: Host,
    /// To read a saved state back (`PluginSource::decode_state`).
    source: PluginSource,
    params: ParamLink,
    /// The pipeline delay `D`, which the audio half grows: the slot's latency is the plugin's
    /// own (`ChildFacts::latency`) plus it, so delay compensation lines the plugin up as any
    /// latent one. Also the audio half's losses and the slot's readouts.
    shared: Arc<Shared>,
    /// What of those losses `take_child_news` has handed over.
    late_seen: DropsSeen,
    skipped_seen: DropsSeen,
    /// Why the child stopped, once `tick` has seen it; and whether that has been reported.
    failure: Option<PluginFailure>,
    failure_reported: bool,
    /// The latency last reported (`latency_if_due` reports a change).
    reported: u32,
    /// The child's restart count whose report `service_restart` has handed over.
    restarts_seen: u32,
    /// What the child was last told of the track (`set_track_info` sends a change).
    track_info: Option<OwnedTrackInfo>,
    /// Per control, the value the plugin moved it to and the seq it was tagged with, waiting
    /// for the poll's `adopt_param_value`.
    waiting: Vec<Option<(f32, u64)>>,
    /// The controls with a value waiting, oldest first (`next_dirty_param`).
    queue: VecDeque<usize>,
    /// The last state the plugin gave or was loaded with: what a save answers when the child
    /// does not.
    last_state: Option<SavedPluginState>,
}

impl SandboxedGui {
    pub(super) fn new(
        host: Host,
        source: PluginSource,
        params: ParamLink,
        shared: Arc<Shared>,
        last_state: Option<SavedPluginState>,
    ) -> Self {
        let restarts_seen = host.wire.facts().restarts;
        let mut gui = Self {
            host,
            source,
            waiting: vec![None; params.sent_seq.len()],
            params,
            reported: 0,
            restarts_seen,
            track_info: None,
            shared,
            late_seen: DropsSeen::default(),
            skipped_seen: DropsSeen::default(),
            failure: None,
            failure_reported: false,
            queue: VecDeque::new(),
            last_state,
        };
        gui.reported = gui.latency();
        gui
    }

    /// The slot's latency: the plugin's own as the child last published it, plus `D`.
    fn latency(&self) -> u32 {
        let delay = self.shared.delay.load(Ordering::Relaxed);
        self.host.wire.facts().latency.saturating_add(delay)
    }

    /// Whether the app sent control `index` a value in a job after `seq`: a plugin edit
    /// tagged `seq` is then older than what the app holds, and is not adopted.
    fn sent_since(&self, index: usize, seq: u64) -> bool {
        self.params
            .sent_seq
            .get(index)
            .is_some_and(|sent| sent.load(Ordering::Acquire) > seq)
    }

    /// The plugin re-declared its controls (a rescan, a restart): each takes its new name,
    /// range and metadata, as in-process. The list itself never changes, in-process either: a
    /// plugin whose count moved keeps the controls it was loaded with.
    fn redeclare(&mut self, controls: &[EffectControl]) {
        if let Ok(Reply::Controls(specs)) = self.host.request(&Request::Controls, SYNC_TIMEOUT) {
            for (spec, control) in specs.iter().zip(controls) {
                spec.apply_to(control);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn host(&self) -> &Host {
        &self.host
    }

    #[cfg(test)]
    pub(crate) fn host_mut(&mut self) -> &mut Host {
        &mut self.host
    }
}

impl NativeGui for SandboxedGui {
    fn supported(&mut self) -> bool {
        false
    }
    fn create(&mut self, _pixels_per_point: f32) -> Option<(u32, u32)> {
        None
    }
    fn gui_created(&mut self) -> bool {
        false
    }
    fn embed(&mut self, _x11_window: u64) -> bool {
        false
    }
    fn show(&mut self) {}
    fn hide(&mut self) {}
    fn set_size(&mut self, _width: u32, _height: u32) -> Option<(u32, u32)> {
        None
    }
    fn pump(&mut self) -> Option<Duration> {
        None
    }
    fn take_pending_resize(&mut self) -> Option<(u32, u32)> {
        None
    }
    fn was_closed(&mut self) -> bool {
        false
    }
    fn destroy(&mut self) {}
    fn query_latency(&mut self) -> u32 {
        self.reported = self.latency();
        self.reported
    }
    fn latency_if_due(&mut self) -> Option<u32> {
        (self.latency() != self.reported).then(|| self.query_latency())
    }
    fn has_note_input(&mut self) -> bool {
        self.host.wire.facts().has_note_input
    }

    /// The plugin's own chores run in the child; here the child is watched, and a restart it
    /// ran is owed to the per-frame pass, which then asks `service_restart`.
    fn tick(&mut self) {
        if self.failure.is_none() {
            self.failure = self.host.check();
        }
        if self.host.wire.facts().restarts != self.restarts_seen {
            self.shared.readouts.request_attention(ATTENTION_RESTART);
        }
    }

    /// The restart the child ran (it holds the plugin's audio half), reported once, with the
    /// latency the slot keeps: the plugin's plus `D`.
    fn service_restart(&mut self, _ctx: &RestartContext) -> Option<RestartReport> {
        let facts = self.host.wire.facts();
        if facts.restarts == self.restarts_seen {
            return None;
        }
        self.restarts_seen = facts.restarts;
        let delay = self.shared.delay.load(Ordering::Relaxed);
        let report = facts.restart_report(delay)?;
        // What the slot stores (`settled`): a refusal reads as no latency, but the pipeline
        // still delays by `D`, which the next `latency_if_due` puts back.
        if let Some((latency, _)) = crate::plugin_host::settled(report) {
            self.reported = latency;
        }
        Some(report)
    }

    /// Sent to the child, without a reply, when it changed; the child's own half tells the
    /// plugin. A child too busy to read it yet is told on a later frame, the newest info only.
    fn set_track_info(&mut self, info: &PluginTrackInfo) {
        if self
            .track_info
            .as_ref()
            .is_some_and(|told| told.matches(info))
        {
            return;
        }
        match self.host.tell(&Request::TrackInfo(TrackInfo::of(info))) {
            Ok(false) => {}
            // Told, or a dead child, which needs nothing.
            Ok(true) | Err(_) => self.track_info = Some(info.into()),
        }
    }

    fn failure(&mut self) -> Option<PluginFailure> {
        self.failure
    }

    fn take_child_news(&mut self) -> ChildNews {
        let failed = self.failure.filter(|_| !self.failure_reported);
        self.failure_reported |= failed.is_some();
        let (late, skipped) = (&self.shared.late_frames, &self.shared.skipped_calls);
        ChildNews {
            late_frames: self.late_seen.new_drops(late.load(Ordering::Relaxed)),
            skipped_calls: self.skipped_seen.new_drops(skipped.load(Ordering::Relaxed)),
            failed,
        }
    }

    /// Forwarded to the child, which switches the plugin and runs the restart a new mode asks
    /// for before it answers, so the render has the plugin's offline latency (L + D) from its
    /// start. A child that does not answer leaves the switch undone.
    fn set_render_offline(&mut self, offline: bool, ctx: &RestartContext) -> RenderSwitch {
        match self
            .host
            .request(&Request::RenderOffline(offline), SYNC_TIMEOUT)
        {
            // A restart the switch needed ran in the child before it answered.
            Ok(Reply::RenderSwitched { hard_realtime }) => RenderSwitch {
                hard_realtime,
                restart: self.service_restart(ctx),
            },
            _ => RenderSwitch::default(),
        }
    }

    fn next_dirty_param(&mut self) -> Option<usize> {
        self.queue.pop_front()
    }

    /// A value the plugin moved control `index` to, by the in-process rule
    /// (`adopt_plugin_param_value`, against what was last posted), unless the app sent the
    /// control a value since the plugin's edit.
    fn adopt_param_value(
        &mut self,
        index: usize,
        epsilon: f32,
        control: &EffectControl,
    ) -> Option<f32> {
        let (value, seq) = self.waiting.get_mut(index)?.take()?;
        if self.sent_since(index, seq) {
            return None;
        }
        adopt_plugin_param_value(|| Some(value), control, &self.params.mirror, index, epsilon)
    }

    /// Drains the edits the child reported: a gesture edge moves the control's, a value on a
    /// control an automation adjusts becomes its base (`adopt_plugin_edit`, as in-process),
    /// any other value waits for the poll's `adopt_param_value`, and re-declared controls are
    /// asked for. Returns the controls adopted here.
    fn adopt_plugin_edits(&mut self, controls: &[EffectControl]) -> Vec<usize> {
        let mut adopted = Vec::new();
        let mut redeclared = false;
        // Bounded: a child pushing as fast as this drains cannot hold the GUI thread here.
        for _ in 0..OUT_EDITS {
            let Some(edit) = self.host.wire.take_edit() else {
                break;
            };
            if edit.kind == EDIT_CONTROLS {
                redeclared = true;
                continue;
            }
            let index = edit.index as usize;
            let Some(control) = controls.get(index) else {
                continue;
            };
            match edit.kind {
                EDIT_GESTURE_BEGIN | EDIT_GESTURE_END => {
                    control.set_user_controlled(edit.kind == EDIT_GESTURE_BEGIN);
                }
                // A value the app's control could not hold, or one the app has overwritten.
                EDIT_VALUE if !edit.value.is_finite() || self.sent_since(index, edit.seq) => {}
                EDIT_VALUE => {
                    // Adopted or not, the child's control holds it.
                    if let Some(held) = self.params.child_values.get(index) {
                        held.set(edit.value);
                    }
                    if self.params.mirror.is_adjusted(index) {
                        if adopt_plugin_edit(control, edit.value) {
                            self.params.mirror.set_delivered(index, edit.value);
                            adopted.push(index);
                        }
                    } else if let Some(waiting) = self.waiting.get_mut(index) {
                        if waiting.replace((edit.value, edit.seq)).is_none() {
                            self.queue.push_back(index);
                        }
                    }
                }
                _ => {}
            }
        }
        if redeclared {
            self.redeclare(controls);
        }
        adopted
    }

    /// Waits, while the callback runs, until a job walked after this call has been posted: it
    /// carries every value written before (a refused post leaves them pending for the next).
    fn await_param_delivery(&mut self, heartbeat: &AtomicU64) -> bool {
        if !self.params.mirror.any_pending() {
            return true;
        }
        // A dead child's proxy posts nothing.
        if self.failure.is_some() {
            return false;
        }
        // The job after the next one: the next may have walked before this call.
        let carried = self.host.wire.posted() + 2;
        crate::audio::wait_while_callback_runs(
            heartbeat,
            SYNC_TIMEOUT,
            Duration::from_millis(1),
            || self.host.wire.posted() >= carried,
        )
    }

    /// The plugin's state once every job posted so far is done, so it holds every value sent;
    /// the last good state when the child does not answer in time or declines.
    fn save_state(&mut self) -> Option<SavedPluginState> {
        if self.failure.is_some() {
            return self.last_state.clone();
        }
        let after = self.host.wire.posted();
        if let Ok(Reply::State(Some(bytes))) = self
            .host
            .request(&Request::SaveState { after }, SYNC_TIMEOUT)
        {
            if let Some(state) = self.source.decode_state(bytes) {
                self.last_state = Some(state);
            }
        }
        self.last_state.clone()
    }

    #[cfg(test)]
    fn as_sandboxed_mut(&mut self) -> Option<&mut SandboxedGui> {
        Some(self)
    }
}
