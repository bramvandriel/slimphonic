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
//! name and colour and the "May be put to sleep" choice go to it without a reply; its note
//! names come unasked. A state load and the value texts are asked for: a request unanswered
//! for 2 s gives its fallback and leaves the child not responding, and every request after
//! answers at once until a ping comes back (`Host::poll`).
//!
//! The plugin's window is the child's too: the wrapper keeps its companion window as for any
//! plugin and `embed` hands its X11 id to the child, whose own half parents the plugin's window
//! into it and runs its timers and fds. What the wrapper asks every frame is answered here
//! (`ChildWindow`): `create` and `set_size` wait for the child only for a new scale or size,
//! `show`, `hide`, the focus and `destroy` are sent on a change without a reply, and a size the
//! plugin asks for and its closing come unasked. Keys reach the plugin's window only while it
//! has the X focus (`key_event` stays the trait's `false`), and a floating-only window is not
//! offered (the Generic tab).
//!
//! On Windows the plugin's window sits in one of the child's own (`own_window`): parented across
//! processes, a plugin stuck in its window would freeze the app. The wrapper treats it as any
//! plugin's own window (`external_window`), open from the start; the keys pressed there that
//! are the DAW's come unasked (`external_window_keys`).

use super::link::{GuiCall, GuiCreated, Reply, Request, TrackInfo};
use super::proxy::{ParamLink, Shared};
use super::wire::{EDIT_CONTROLS, EDIT_GESTURE_BEGIN, EDIT_GESTURE_END, EDIT_VALUE, OUT_EDITS};
use super::{Host, SYNC_TIMEOUT};
use crate::audio::DropsSeen;
use crate::clap_host::ClapNoteNameEntry;
use crate::effects::EffectControl;
use crate::embedded_gui::{KeyGrab, RoutedKeys};
use crate::param_mirror::{adopt_plugin_edit, adopt_plugin_param_value};
use crate::platform::gui_thread;
use crate::plugin_gui::{
    ChildNews, FileLoad, NativeGui, OwnedTrackInfo, ParamTextCache, PluginFailure, PluginTrackInfo,
    RenderSwitch, RestartContext, RestartReport,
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
    /// A stream rate the child has not confirmed, sent again once it answers.
    rate_owed: Option<u32>,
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
    /// The plugin's state right after instantiation (`NativeGui::init_state`).
    init_state: Option<Vec<u8>>,
    /// The plugin's note names, as loaded and as the child last sent them.
    note_names: Vec<ClapNoteNameEntry>,
    /// The value texts the child gave, asked once per value.
    text: ParamTextCache,
    /// The plugin re-declared its controls and the app has not had them yet (the child did not
    /// answer).
    redeclare_owed: bool,
    /// The edits queued before the last state load, still to be taken: their values are no
    /// longer the plugin's.
    stale_edits: u64,
    /// The "keep awake" the child was last told (it starts out letting the plugin sleep).
    told_keep_awake: bool,
    window: ChildWindow,
    /// The plugin's window is in one of the child's own, not docked in the wrapper.
    pub(super) own_window: bool,
    /// The plugin loads a file it is handed (`PluginFacts::loads_files`).
    pub(super) loads_files: bool,
}

/// A window's width and height in physical pixels.
type Size = (u32, u32);

/// What the app knows of the plugin's window in the child: the answers the wrapper's every-frame
/// rows reuse, and what the child was last told.
#[derive(Default)]
struct ChildWindow {
    /// The child's answer; asked once, as in-process (a VST3 view is made by the question).
    supported: Option<bool>,
    /// `create`'s answer and the scale it was asked at, while the window exists.
    created: Option<(f32, GuiCreated)>,
    /// The last `set_size` asked and its answer: the wrapper asks every frame.
    sized: Option<(Size, Option<Size>)>,
    /// Told `show` (and not `hide` since); `embed` shows.
    shown: bool,
    /// The focus last told.
    focused: Option<bool>,
    /// A `destroy` the full socket refused: sent before anything else.
    destroy_owed: bool,
    /// The user closed the child's own window and has not opened the wrapper since.
    closed: bool,
    /// The child was asked for its own window and has not answered: it may still show one.
    unanswered: bool,
    /// The key grab last told for the child's own window.
    grab: Option<KeyGrab>,
}

impl SandboxedGui {
    pub(super) fn new(
        host: Host,
        source: PluginSource,
        params: ParamLink,
        shared: Arc<Shared>,
        last_state: Option<SavedPluginState>,
        init_state: Option<Vec<u8>>,
        note_names: Vec<ClapNoteNameEntry>,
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
            rate_owed: None,
            failure: None,
            failure_reported: false,
            queue: VecDeque::new(),
            last_state,
            init_state,
            note_names,
            text: ParamTextCache::default(),
            redeclare_owed: false,
            stale_edits: 0,
            told_keep_awake: false,
            window: ChildWindow::default(),
            own_window: cfg!(windows),
            loads_files: false,
        };
        gui.reported = gui.latency();
        gui
    }

    /// Every control's value after a load in the child, which the app's controls take; the
    /// plugin's own edits from before it are dropped.
    fn take_loaded_values(&mut self, values: Vec<f32>) {
        for (index, value) in values.into_iter().enumerate().take(self.waiting.len()) {
            if value.is_finite() {
                self.params.mirror.resync(index, value);
                self.params.child_values[index].set(value);
            }
        }
        self.waiting.fill(None);
        self.queue.clear();
        self.stale_edits = self.host.wire.edits_waiting();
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
    /// plugin whose count moved keeps the controls it was loaded with. Whether the child
    /// answered.
    fn redeclare(&mut self, controls: &[EffectControl]) -> bool {
        let Ok(Reply::Controls(specs)) = self.host.request(&Request::Controls, SYNC_TIMEOUT) else {
            return false;
        };
        for (spec, control) in specs.iter().zip(controls) {
            spec.apply_to(control);
        }
        self.text.clear();
        true
    }

    /// The user's "May be put to sleep" (the slot's readouts, which the app sets) for the
    /// child's own readouts, which the plugin's sleep reads: sent on a change, without a reply.
    fn tell_may_sleep(&mut self) {
        let keep_awake = self.shared.readouts.keep_awake();
        // A full socket tries again next frame; a dead child needs nothing.
        if keep_awake != self.told_keep_awake
            && self
                .host
                .tell(&Request::MaySleep(!keep_awake))
                .unwrap_or(true)
        {
            self.told_keep_awake = keep_awake;
        }
    }

    /// Sends `call`, which the child does not answer: whether it went, or needs not (a dead
    /// child). A full socket (the child's main thread busy) says no; the caller tells it on a
    /// later frame.
    fn tell_gui(&mut self, call: GuiCall) -> bool {
        self.host.tell(&Request::Gui(call)).unwrap_or(true)
    }

    /// Asks `call` of the child; `None` when it does not answer in time (or is dead).
    fn ask_gui(&mut self, call: GuiCall) -> Option<Reply> {
        if self.failure.is_some() {
            return None;
        }
        self.host.request(&Request::Gui(call), SYNC_TIMEOUT).ok()
    }

    /// Whether the plugin has a window that can sit in another. Asked of the child once it
    /// answers; a child that does not answer gives `false`.
    fn embeddable(&mut self) -> bool {
        if self.window.supported.is_none() {
            if let Some(Reply::GuiSupported(supported)) = self.ask_gui(GuiCall::Supported) {
                self.window.supported = Some(supported);
            }
        }
        self.window.supported.unwrap_or(false)
    }

    /// A `destroy` the socket refused, sent now if it has room; whether none is owed.
    fn destroy_if_owed(&mut self) -> bool {
        if self.window.destroy_owed {
            self.window.destroy_owed = !self.tell_gui(GuiCall::Destroy);
        }
        !self.window.destroy_owed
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
        !self.own_window && self.embeddable()
    }

    fn external_window(&mut self) -> bool {
        self.own_window && self.embeddable()
    }

    /// Open until the user closes it. A child that does not answer in time is asked again once
    /// it does; one that cannot make the window leaves it closed.
    fn set_external_window_visible(&mut self, visible: bool, title: &str, scale: f32) -> bool {
        self.window.closed = !visible;
        if !visible {
            self.hide();
        } else if !self.window.shown {
            gui_thread::let_in_front(self.host.id());
            if self.window.created.is_some() {
                self.show();
            } else if self.destroy_if_owed() {
                let answer = self.ask_gui(GuiCall::OwnWindow(title.to_string(), scale));
                self.window.unanswered = answer.is_none();
                match answer {
                    Some(Reply::GuiCreated(Some(created))) => {
                        self.window.created = Some((scale, created));
                        self.window.shown = true;
                    }
                    Some(_) => self.window.closed = true,
                    None => {}
                }
            }
        }
        !self.window.closed
    }

    fn external_window_visible(&mut self) -> bool {
        if self.own_window && self.was_closed() {
            self.window.closed = true;
            self.hide();
        }
        self.external_window() && !self.window.closed
    }

    /// One not shown yet comes with the wrapper bar's next frame.
    fn bring_external_window(&mut self) -> bool {
        self.window.closed = false;
        if self.own_window && self.window.shown {
            gui_thread::let_in_front(self.host.id());
            self.tell_gui(GuiCall::Show(true));
        }
        self.external_window()
    }

    fn external_window_keys(
        &mut self,
        grab_for: &mut dyn FnMut(bool) -> KeyGrab,
    ) -> Option<RoutedKeys> {
        if !self.own_window || !self.window.shown {
            return None;
        }
        let grab = grab_for(gui_thread::in_front(self.host.id()));
        if self.window.grab != Some(grab) && self.tell_gui(GuiCall::KeyGrab(grab)) {
            self.window.grab = Some(grab);
        }
        Some(std::mem::take(&mut self.host.unasked.gui_keys))
    }

    /// Asked of the child for a new window or a new scale; the wrapper's every-frame call
    /// reads the answer kept.
    fn create(&mut self, pixels_per_point: f32) -> Option<(u32, u32)> {
        if let Some((scale, created)) = self.window.created {
            if scale == pixels_per_point {
                return Some(created.size);
            }
        }
        if !self.destroy_if_owed() {
            return None;
        }
        let Some(Reply::GuiCreated(Some(created))) =
            self.ask_gui(GuiCall::Create(pixels_per_point))
        else {
            return self.window.created.map(|(_, created)| created.size);
        };
        self.window.created = Some((pixels_per_point, created));
        Some(created.size)
    }

    fn gui_created(&mut self) -> bool {
        self.window.created.is_some()
    }

    fn embed(&mut self, x11_window: u64) -> bool {
        let embedded = matches!(
            self.ask_gui(GuiCall::Embed(x11_window)),
            Some(Reply::GuiEmbedded(true))
        );
        self.window.shown |= embedded;
        embedded
    }

    fn show(&mut self) {
        if self.window.created.is_some() && !self.window.shown {
            self.window.shown = self.tell_gui(GuiCall::Show(true));
        }
    }

    /// A hidden window has no focus, in the child too. One the child has yet to make goes as
    /// soon as it is there: nobody would see its [X].
    fn hide(&mut self) {
        self.window.destroy_owed |= std::mem::take(&mut self.window.unanswered);
        if self.window.created.is_some() && self.window.shown && self.tell_gui(GuiCall::Show(false))
        {
            self.window.shown = false;
            self.window.focused = Some(false);
        }
    }

    /// Asked of the child for a size not asked last; the wrapper asks every frame.
    fn set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.window.created?;
        if let Some((asked, answer)) = self.window.sized {
            if asked == (width, height) {
                return answer;
            }
        }
        let Some(Reply::GuiSize(answer)) = self.ask_gui(GuiCall::SetSize(width, height)) else {
            return None;
        };
        self.window.sized = Some(((width, height), answer));
        answer
    }

    fn can_resize(&mut self) -> bool {
        self.window
            .created
            .is_some_and(|(_, created)| created.can_resize)
    }

    fn scale_fallback_applied(&mut self) -> bool {
        self.window
            .created
            .is_some_and(|(_, created)| created.scale_fallback_applied)
    }

    fn set_focus(&mut self, focused: bool) {
        if self.window.created.is_some()
            && self.window.focused != Some(focused)
            && self.tell_gui(GuiCall::Focus(focused))
        {
            self.window.focused = Some(focused);
        }
    }

    /// The window's timers and fds run in the child. While the user works in the child's own
    /// window its keys are looked for often enough to play notes.
    fn pump(&mut self) -> Option<Duration> {
        (self.own_window && gui_thread::in_front(self.host.id()))
            .then_some(crate::plugin_run_loop::MIN_TIMER_PERIOD)
    }

    /// The size the plugin asked for, once; it is also the size `create` answers from now on,
    /// as an in-process window that resized itself reports.
    fn take_pending_resize(&mut self) -> Option<(u32, u32)> {
        let size = self.host.unasked.gui_resize.take()?;
        let (_, created) = self.window.created.as_mut()?;
        created.size = size;
        self.window.sized = None;
        Some(size)
    }

    fn was_closed(&mut self) -> bool {
        std::mem::take(&mut self.host.unasked.gui_closed) && self.window.created.is_some()
    }

    /// Sent without a reply (a full socket: on a later frame); the window is gone for the app
    /// at once.
    fn destroy(&mut self) {
        if self.window.created.is_none() {
            return self.hide();
        }
        self.window = ChildWindow {
            supported: self.window.supported,
            destroy_owed: true,
            ..ChildWindow::default()
        };
        self.host.unasked.gui_resize = None;
        self.host.unasked.gui_closed = false;
        self.host.unasked.gui_keys = RoutedKeys::default();
        self.destroy_if_owed();
    }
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
    fn has_note_output(&mut self) -> bool {
        self.host.wire.facts().has_note_output
    }

    /// The plugin's own chores run in the child; here the child is watched, what it sent
    /// unasked is taken, and a restart it ran is owed to the per-frame pass, which then asks
    /// `service_restart`.
    fn tick(&mut self) {
        if self.failure.is_none() {
            self.failure = self.host.check();
        }
        if self.failure.is_none() {
            self.host.poll();
            if let Some(names) = self.host.unasked.note_names.take() {
                self.note_names = names;
            }
            if std::mem::take(&mut self.host.unasked.state_dirty) {
                self.shared.readouts.mark_state_dirty();
            }
            self.tell_may_sleep();
            // Without waiting: the child's latency at it follows in its facts.
            if let Some(rate) = self.rate_owed {
                if !self.host.not_responding()
                    && self.host.tell(&Request::SampleRate(rate)).unwrap_or(true)
                {
                    self.rate_owed = None;
                }
            }
            self.destroy_if_owed();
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

    fn follow_sample_rate(&mut self, rate: u32) -> bool {
        // A child that does not answer counts as a refusal, and is told again by `tick`.
        let reply = self.host.request(&Request::SampleRate(rate), SYNC_TIMEOUT);
        let Ok(Reply::SampleRateFollowed(followed)) = reply else {
            self.rate_owed = Some(rate);
            return false;
        };
        self.rate_owed = None;
        followed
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
            let before_load = self.stale_edits > 0;
            self.stale_edits = self.stale_edits.saturating_sub(1);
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
                // A value the app's control could not hold, one the app has overwritten, or
                // one a state load has.
                EDIT_VALUE
                    if before_load
                        || !edit.value.is_finite()
                        || self.sent_since(index, edit.seq) => {}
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
        self.redeclare_owed |= redeclared;
        if self.redeclare_owed {
            self.redeclare_owed = !self.redeclare(controls);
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

    /// Loaded in the child once every job posted so far is done, so a save right after holds
    /// it. The app's controls take the values the plugin has after it, as an in-process load
    /// resyncs its mirror, and the plugin's own edits from before it are dropped.
    fn load_state(&mut self, state: &SavedPluginState) -> bool {
        if self.failure.is_some() {
            return false;
        }
        let request = Request::LoadState {
            after: self.host.wire.posted(),
            state: state.encode(),
        };
        let Ok(Reply::StateLoaded(Some(values))) = self.host.request(&request, SYNC_TIMEOUT) else {
            return false;
        };
        self.take_loaded_values(values);
        self.last_state = Some(state.clone());
        true
    }

    fn decode_state(&mut self, bytes: Vec<u8>) -> Option<SavedPluginState> {
        self.source.decode_state(bytes)
    }

    fn loads_files(&mut self) -> bool {
        self.loads_files && self.failure.is_none()
    }

    /// Loaded in the child once every job posted so far is done, as `load_state`; the app's
    /// controls take the values the plugin has after it.
    fn load_file(&mut self, path: &std::path::Path) -> FileLoad {
        if !NativeGui::loads_files(self) {
            return FileLoad::Unsupported;
        }
        let request = Request::LoadFile {
            after: self.host.wire.posted(),
            path: path.to_path_buf(),
        };
        match self.host.request(&request, SYNC_TIMEOUT) {
            Ok(Reply::FileLoaded(load, values)) => {
                if let Some(values) = values {
                    self.take_loaded_values(values);
                }
                load
            }
            _ => FileLoad::Refused(Some("the plugin did not answer".to_string())),
        }
    }

    fn init_state(&mut self) -> Option<Vec<u8>> {
        self.init_state.clone()
    }

    /// The unsaved-change count the app reads is the slot's, not the child's.
    fn note_user_state_load(&mut self) {
        self.shared.readouts.mark_state_dirty();
    }

    fn note_names(&mut self) -> Vec<ClapNoteNameEntry> {
        self.note_names.clone()
    }

    fn sandboxed(&self) -> bool {
        true
    }

    fn not_responding(&mut self) -> bool {
        self.host.not_responding()
    }

    /// Asked of the child once per value (`ParamTextCache`). A child that does not answer gives
    /// no text and leaves nothing cached, so the text comes back once it answers again.
    fn param_text(&mut self, index: usize, value: f32) -> Option<String> {
        let count = self.waiting.len();
        let mut unanswered = false;
        let text = self.text.get_or_query(index, count, value, || {
            if self.failure.is_some() {
                return None;
            }
            let request = Request::ParamText { index, value };
            match self.host.request(&request, SYNC_TIMEOUT) {
                Ok(Reply::Text(text)) => text,
                _ => {
                    unanswered = true;
                    None
                }
            }
        });
        if unanswered {
            self.text.clear();
        }
        text
    }

    fn param_value_from_text(&mut self, index: usize, text: &str) -> Option<f32> {
        if self.failure.is_some() {
            return None;
        }
        let text = text.to_string();
        match self
            .host
            .request(&Request::ValueFromText { index, text }, SYNC_TIMEOUT)
        {
            Ok(Reply::Value(value)) => value,
            _ => None,
        }
    }

    #[cfg(test)]
    fn as_sandboxed_mut(&mut self) -> Option<&mut SandboxedGui> {
        Some(self)
    }
}
