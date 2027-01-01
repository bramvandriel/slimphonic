//! `NativeGui`: the format-agnostic native-GUI surface that
//! `plugin_host::PluginHost` (shared by `TrackHandle` and `EffectSlot`) holds,
//! and `ui/effects_ui.rs`'s `PluginGuiAccess` drives. `clap_host::
//! ClapMainThread` and `vst3_host::Vst3Gui` are the two implementations;
//! everything above this trait (the companion X11 window, the wrapper's
//! Native/Generic tab, the recreate cooldown, the focus dance, the Space
//! grab) needs no format knowledge and only calls these methods.

/// `[main-thread]` throughout (never called from the audio callback): the
/// lifecycle `clap.gui`/`clap.timer-support` gives a CLAP plugin, named
/// without the format, plus the latency query.
pub(crate) trait NativeGui: Send {
    /// Whether this plugin can embed a native GUI at all. Checked once
    /// and cached by the caller (`TrackHandle::gui_supported_cache`/
    /// `EffectSlot::gui_supported_cache`) — an implementation is free to
    /// do real, possibly expensive work here since it only ever runs
    /// once. `&mut self`, not `&self`: unlike CLAP's `clap.gui::
    /// is_api_supported` (answerable on the plugin itself), VST3's
    /// `IPlugView::isPlatformTypeSupported` is a *view* method, so
    /// `Vst3Gui`'s own impl has to create the view as a lazy, cached
    /// side effect the first time this is asked.
    fn supported(&mut self) -> bool;
    /// Creates the GUI (idempotent; `pixels_per_point` informs the plugin
    /// of the display scale: CLAP `set_scale`, VST3 `setContentScaleFactor`;
    /// sizes stay physical) and returns its current size in physical
    /// pixels; must precede `embed`.
    fn create(&mut self, pixels_per_point: f32) -> Option<(u32, u32)>;
    /// Whether `create` has already run (and so is idempotent from here): the first one is
    /// the call that runs the plugin's GUI code for the first time.
    fn gui_created(&mut self) -> bool;
    /// `create`, then, when the reported size exceeds `max` (physical
    /// pixels) and the plugin lets the host resize it, asks for the
    /// scaled-down size and returns what the plugin applied. A fixed-size
    /// GUI keeps what it reported: cropping it would be worse than a big
    /// window.
    fn create_fitted(
        &mut self,
        pixels_per_point: f32,
        max: Option<(u32, u32)>,
    ) -> Option<(u32, u32)> {
        let size = self.create(pixels_per_point)?;
        let Some(max) = max else {
            return Some(size);
        };
        let capped = cap_native_size(size, max);
        if capped == size || !self.can_resize() {
            return Some(size);
        }
        Some(self.set_size(capped.0, capped.1).unwrap_or(size))
    }
    /// Reparents into the given X11 window and shows.
    fn embed(&mut self, x11_window: u64) -> bool;
    /// Re-shows a hidden GUI; idempotent, no-op if never created.
    fn show(&mut self);
    /// Hides without releasing resources; a cheap `show` reopens it.
    fn hide(&mut self);
    /// Tells the plugin its container size changed; returns the size
    /// actually applied (which may differ from the request).
    fn set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)>;
    /// Whether the host may resize the GUI at all (CLAP `can_resize`, VST3
    /// `canResize`); a fixed-size one is left at what it reported.
    fn can_resize(&mut self) -> bool {
        false
    }
    /// Whether `create` sized the GUI by the scale (natural size times the
    /// scale) because the plugin declines the host's scale but can resize.
    fn scale_fallback_applied(&mut self) -> bool {
        false
    }
    /// Whether the embedded GUI's wrapper window has the keyboard focus
    /// (the wrapper itself or the plugin's window inside it). Called every
    /// frame the GUI shows; VST3 tells the view on a change (`onFocus`),
    /// CLAP has no such call. `hide` counts as losing it.
    fn set_focus(&mut self, _focused: bool) {}
    /// A key the wrapper grabbed from this GUI, offered to the plugin
    /// before the DAW acts on it; whether the plugin consumed it. VST3
    /// passes it to the view's `onKeyDown`/`onKeyUp`; CLAP has no key API.
    fn key_event(&mut self, _key: crate::embedded_gui::GrabbedKey) -> bool {
        false
    }
    /// Services whatever this GUI needs now (the plugin's run loop:
    /// timers and ready fds, `plugin_run_loop.rs`) and returns how soon it
    /// next needs servicing, `None` if no timer is scheduled. The wrapper
    /// schedules its next frame from this, so an open GUI costs frames at
    /// its timers' rate; ready fds bring their own frame (the fd waker).
    fn pump(&mut self) -> Option<std::time::Duration>;
    /// Acts on the `plugin_readouts::ATTENTION_*` bits the GUI's per-frame
    /// pass took from this instance (`SlimphonicApp::
    /// service_plugin_callbacks`): CLAP's `on_main_thread`, and the run
    /// loop's ready fds for both formats. Runs whether or not a GUI is open.
    fn service_attention(&mut self, _bits: u32) {}
    /// Runs the deactivate/activate cycle the plugin asked for
    /// (`plugin_readouts::ATTENTION_RESTART`: CLAP `request_restart` or a
    /// port rescan, VST3 `restartComponent`), suspending the audio half
    /// without taking its lock (`plugin_restart`). `None` when no cycle ran:
    /// none was needed (a VST3 flag handled on the main thread), or the
    /// audio lock was busy and the request stays pending.
    fn service_restart(&mut self, _ctx: &RestartContext) -> Option<RestartReport> {
        None
    }
    /// Once per GUI frame, before the attention bits are taken: raises
    /// `ATTENTION_RESTART` when a restart the host refused is owed
    /// (`RestartLimiter::owed`).
    fn raise_owed_restart(&mut self) {}
    /// Export: switches the plugin to its offline render mode (`offline`) or
    /// back to real time (CLAP `clap.render.set`; VST3 `kOffline` through the
    /// restart cycle, which needs `ctx`). A call that changes nothing does
    /// nothing. Main thread.
    fn set_render_offline(&mut self, _offline: bool, _ctx: &RestartContext) -> RenderSwitch {
        RenderSwitch::default()
    }
    /// The next param to read back ahead of the round-robin poll, because
    /// the plugin reported changing it itself (CLAP's `PARAM_VALUE` output
    /// events, VST3's output parameter changes), or `None` once nothing is
    /// left (`plugin_readouts::DirtyParamCursor`). The poll then adopts it
    /// the format's own way.
    fn next_dirty_param(&mut self) -> Option<usize> {
        None
    }
    /// A size the plugin itself requested, once.
    fn take_pending_resize(&mut self) -> Option<(u32, u32)>;
    /// Whether the plugin reported its own GUI closed.
    fn was_closed(&mut self) -> bool;

    /// Whether the plugin's GUI is a window of its own that can't be
    /// embedded (CLAP `clap.gui` floating-only on X11; an LV2 external UI
    /// next). The wrapper then offers a button that opens and closes it
    /// (`set_external_window_visible`) instead of a Native tab. Asked every
    /// frame the wrapper shows; an implementation caches the answer.
    fn external_window(&mut self) -> bool {
        false
    }
    /// Opens (creating it the first time, titled `title`, at the display's
    /// `pixels_per_point`) or closes the plugin's own window; returns whether
    /// it is open now. Closing hides it, like an embedded GUI's `hide`.
    fn set_external_window_visible(
        &mut self,
        _visible: bool,
        _title: &str,
        _pixels_per_point: f32,
    ) -> bool {
        false
    }
    /// Whether the plugin's own window is open, as far as the user is
    /// concerned: opened through `set_external_window_visible` and not
    /// closed by the plugin since (CLAP's `clap_host_gui.closed`; a format
    /// without such a callback polls). `hide` (the wrapper closing) hides
    /// the window but leaves this `true`, so the wrapper reopens it with
    /// itself.
    fn external_window_visible(&mut self) -> bool {
        false
    }
    /// The user opened the wrapper: a host child's own window comes with it, closed before or
    /// not, in front of it. Whether there is such a window.
    fn bring_external_window(&mut self) -> bool {
        false
    }
    /// The keys pressed in the plugin's own window that are the DAW's, the plugin asked first,
    /// under the grab `grab_for` picks once it is told whether that window has the focus. `None`
    /// with no such window shown, or one whose keys the DAW never sees (CLAP floating).
    fn external_window_keys(
        &mut self,
        _grab_for: &mut dyn FnMut(bool) -> crate::embedded_gui::KeyGrab,
    ) -> Option<crate::embedded_gui::RoutedKeys> {
        None
    }
    /// Frees the GUI's resources; safe if never created.
    fn destroy(&mut self);

    /// The plugin's latency in samples, asked now (CLAP `latency.get`,
    /// VST3 `getLatencySamples`, both main-thread calls). The audio thread
    /// reads the answer from an atomic the caller stores it in.
    fn query_latency(&mut self) -> u32;
    /// Whether the plugin has a note input now (CLAP `note-ports`, VST3 an
    /// active event input bus): what a MIDI source can be routed to.
    /// Main thread; asked at load and after a restart.
    fn has_note_input(&mut self) -> bool {
        false
    }
    /// Whether the plugin has a note output now (CLAP `note-ports`, VST3 an
    /// active event output bus): what a MIDI effects chain takes notes from
    /// (`Effect::has_note_output`, the audio half's own answer). Main thread;
    /// a sandbox child asks it at load and after a restart.
    fn has_note_output(&mut self) -> bool {
        false
    }
    /// `query_latency`, if the plugin announced a change or a poll is due
    /// (about 4 times a second); `None` otherwise. Once per GUI frame.
    fn latency_if_due(&mut self) -> Option<u32>;
    /// The main-thread chores a plugin needs once per GUI frame whether or not its editor is
    /// open (VST3: drain host-handler edits, free a replaced MIDI table). Runs before
    /// `latency_if_due`.
    fn tick(&mut self) {}

    /// The plugin's own text for `value` of the control at `index` ("Saw",
    /// "440 Hz": CLAP `value_to_text`, VST3 `getParamStringByValue`), or
    /// `None` if it gives none. Cached per control and value
    /// (`ParamTextCache`), so an unchanged value costs no plugin call.
    fn param_text(&mut self, _index: usize, _value: f32) -> Option<String> {
        None
    }
    /// The value the plugin reads `text` as for the control at `index`
    /// (CLAP `text_to_value`, VST3 `getParamValueByString`), in the
    /// control's own range; `None` if it can't.
    fn param_value_from_text(&mut self, _index: usize, _text: &str) -> Option<f32> {
        None
    }

    /// Tells the plugin which track it sits on (CLAP `clap.track-info`,
    /// VST3 `ChannelContext::IInfoListener`). Called every frame; an
    /// implementation notifies the plugin only when `info` differs from
    /// what it last passed on. A plugin without the extension ignores it.
    fn set_track_info(&mut self, _info: &PluginTrackInfo) {}

    /// Reads the control at `index` back from the plugin and adopts a
    /// change the plugin made itself (its own GUI) into `control`, the
    /// format's own way (`clap_host::adopt_plugin_param_value`, `vst3_host::
    /// reconcile_with_controller`): `Some(value)` when it adopted one.
    /// `epsilon` is the smallest difference that counts as a change.
    fn adopt_param_value(
        &mut self,
        _index: usize,
        _epsilon: f32,
        _control: &crate::effects::EffectControl,
    ) -> Option<f32> {
        None
    }

    /// The edits the plugin's own GUI made to controls an automation adjusts, where the
    /// `adopt_param_value` poll never adopts (`param_mirror::adopt_plugin_edit`): the
    /// plugin's own edit signal is the only source. Returns the controls adopted, by
    /// index. VST3's `performEdit` is handled where the handler's queue is drained.
    fn adopt_plugin_edits(&mut self, _controls: &[crate::effects::EffectControl]) -> Vec<usize> {
        Vec::new()
    }

    /// Asks the audio half to deliver every host-side param change made so
    /// far and waits until a block did (at most the delivery timeout, and
    /// only while `heartbeat`, the callback's, advances), so `save_state`
    /// holds what the host's controls show. `false` if it gave up.
    fn await_param_delivery(&mut self, _heartbeat: &std::sync::atomic::AtomicU64) -> bool {
        true
    }

    /// The plugin's whole state (CLAP `clap.state`, VST3 component and
    /// controller `getState`), for a project save or an undo step; `None`
    /// if it keeps none or declined.
    fn save_state(&mut self) -> Option<crate::plugin_source::SavedPluginState> {
        None
    }

    /// Puts a `save_state` blob back into the live plugin (an undo step that keeps the
    /// instance); whether it took. A state of the other format is refused. A plugin being
    /// built loads its saved state inside its bring-up instead
    /// (`plugin_source::PluginSource::instantiate_effect`).
    fn load_state(&mut self, _state: &crate::plugin_source::SavedPluginState) -> bool {
        false
    }

    /// The plugin's state as it was right after instantiation (a preset bar's Init), kept
    /// only for a plugin whose presets carry a state (`presets::preset_carries_state`).
    fn init_state(&mut self) -> Option<Vec<u8>> {
        None
    }

    /// Counts a `load_state` the user asked for (a preset, the editor's undo) as an unsaved
    /// change: the load itself is silent, being also how a project opens.
    fn note_user_state_load(&mut self) {}

    /// Whether the plugin can be handed a file the user drops on its window (CLAP
    /// `clap.preset-load`); whether it is offered a given file is `load_file`'s check.
    fn loads_files(&mut self) -> bool {
        false
    }

    /// A `SavedPluginState::encode` blob's state back in this plugin's format (`None` when it
    /// is not one, or the plugin keeps no state): how an undo entry made of encoded bytes
    /// reaches `load_state` whatever the format.
    fn decode_state(&mut self, _bytes: Vec<u8>) -> Option<crate::plugin_source::SavedPluginState> {
        None
    }

    /// Hands the plugin the file at `path` to load as it sees fit (a preset, an instrument
    /// definition), as the user's own edit; what it made of it.
    fn load_file(&mut self, _path: &std::path::Path) -> FileLoad {
        FileLoad::Unsupported
    }

    /// The plugin's names for its keys (CLAP `clap.note-name`: a drum kit's "Kick"), empty
    /// without any; cached until the plugin says they changed or a state loads.
    fn note_names(&mut self) -> Vec<crate::clap_host::ClapNoteNameEntry> {
        Vec::new()
    }

    /// The keys the plugin sounds, bit `k` for key `k` (`com.slimphonic.key-range`); every key
    /// for any other plugin, which only the Generic tab's keyboard reads.
    fn playable_keys(&mut self) -> u128 {
        u128::MAX
    }

    /// Whether `note_names` would read the plugin again: its list changed since the last read
    /// (a sandboxed plugin's host child sends the new one to the app then).
    fn note_names_changed(&mut self) -> bool {
        false
    }

    /// The stream's rate changed, for a plugin the audio half's `reactivate` does not reach
    /// (a sandboxed one); `false` if it refused. No stream runs.
    fn follow_sample_rate(&mut self, _rate: u32) -> bool {
        true
    }

    /// Whether the plugin runs in a host child (`plugin_sandbox::SandboxedGui`).
    fn sandboxed(&self) -> bool {
        false
    }

    /// Whether the plugin's main thread left a request unanswered and has not answered since
    /// (a sandboxed plugin's host child, `plugin_sandbox::Host`): its audio plays on, what it
    /// is asked gets its fallback at once, and the wrapper bar says so.
    fn not_responding(&mut self) -> bool {
        false
    }

    /// Why the plugin's process stopped, once its main-thread half has seen it (a sandboxed
    /// plugin's host child, checked in `tick`); `None` while it runs and for a plugin in the
    /// app's own process. The slot then plays its input until the user restarts it.
    fn failure(&mut self) -> Option<PluginFailure> {
        None
    }

    /// What a plugin in a process of its own lost since the last call, for the dropout
    /// counters, and its failure the first time it is seen. Once per GUI frame.
    fn take_child_news(&mut self) -> ChildNews {
        ChildNews::default()
    }

    /// Downcast to the CLAP main-thread half, for what this trait deliberately doesn't
    /// generalize: the bundled plugins' own extensions (pads, samples) and the CLAP features a
    /// sandboxed plugin goes without (indications, the context menu, voice info, the mini
    /// curve, `clap.undo`). `source_audit::clap_downcasts_stay_where_they_are_allowed`
    /// keeps new callers out; a feature every plugin needs is a method above.
    fn as_clap_main_mut(&mut self) -> Option<&mut crate::clap_host::ClapMainThread> {
        None
    }

    /// Tests only: the mirror image of `as_clap_main_mut`, for checking a
    /// VST3 controller directly.
    #[cfg(test)]
    fn as_vst3_gui_mut(&mut self) -> Option<&mut crate::vst3_host::Vst3Gui> {
        None
    }

    /// Tests only: the same for a sandboxed plugin's half.
    #[cfg(test)]
    fn as_sandboxed_mut(&mut self) -> Option<&mut crate::plugin_sandbox::SandboxedGui> {
        None
    }
}

/// What a plugin made of a file handed to it (`NativeGui::load_file`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum FileLoad {
    Loaded,
    /// It declined or reported an error, in its own words when it gave any.
    Refused(Option<String>),
    /// It has no way to load a file.
    Unsupported,
    /// The file was not offered to it: it does not open files of this kind, or says nothing
    /// about which it does. The reason is for the user, finishing "<file> was not offered to <plugin>: ".
    NotOffered(String),
}

/// What `NativeGui::service_restart` needs from whoever holds the plugin's
/// audio lock (an effect slot, a track's instrument).
pub(crate) struct RestartContext<'a> {
    /// The running stream's heartbeat (`AudioEngine::heartbeat_counter`);
    /// `None` with no stream, when nothing visits the plugin and the main
    /// thread does the audio half's part of the restart itself.
    pub heartbeat: Option<&'a std::sync::atomic::AtomicU64>,
    /// Runs the closure holding the plugin's audio lock as the audio
    /// thread's stand-in (`lock::as_audio_thread` + `try_lock_audio`), for
    /// that closure only; `false`, without running it, if the lock is busy.
    pub with_audio_lock: &'a dyn Fn(&mut dyn FnMut()) -> bool,
}

/// Why a plugin's own process stopped (`NativeGui::failure`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PluginFailure {
    /// It died: a crash, or an exit nobody asked for.
    Crashed,
    /// It had work pending and finished none for two checks in a row, and was killed.
    StoppedResponding,
}

impl PluginFailure {
    /// What follows the plugin's name: "Reverb crashed".
    pub(crate) fn describe(self) -> &'static str {
        match self {
            PluginFailure::Crashed => "crashed",
            PluginFailure::StoppedResponding => "stopped responding",
        }
    }
}

/// `NativeGui::take_child_news`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChildNews {
    /// Frames that played as input because the live child was late
    /// (`DropoutCounters::sandbox_late_frames`); a dead child's are not counted.
    pub late_frames: u64,
    /// Calls not posted because the child was a whole ring behind
    /// (`DropoutCounters::sandbox_skipped_calls`).
    pub skipped_calls: u64,
    /// The failure, the first time it is reported.
    pub failed: Option<PluginFailure>,
}

/// What `NativeGui::set_render_offline` did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RenderSwitch {
    /// Going offline: the plugin can only run in real time, so the render
    /// must be paced at 1x (and the plugin was left in real-time mode).
    pub hard_realtime: bool,
    /// The restart cycle the switch needed, if it ran one (VST3).
    pub restart: Option<RestartReport>,
}

/// How a restart went (`NativeGui::service_restart`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RestartReport {
    /// Active and processing again with `latency` samples of latency;
    /// `has_sidechain`: its ports now include a sidechain input.
    Restarted { latency: u32, has_sidechain: bool },
    /// As `Restarted`, after a VST3 `kReloadComponent`: the same cycle
    /// with the plugin's own state handed back to it while inactive.
    Reloaded { latency: u32, has_sidechain: bool },
    /// It refused to activate or start, so it stays inactive: silent (an
    /// instrument) or dry (an effect) until reloaded or restarted again.
    Refused { has_sidechain: bool },
    /// It asked too often (`plugin_restart::MAX_RESTARTS` in
    /// `RESTART_WINDOW`): this and every later request is ignored until
    /// it goes `QUIET_TO_RECOVER` without asking. Reported once per such
    /// episode.
    GaveUp,
}

/// `NativeGui::supported`, asked once per plugin and remembered. Resettable
/// (unlike a `OnceLock`) because a track's instrument slot outlives its
/// plugin: `TrackHandle::set_instrument` forgets the answer, so a swap from
/// a GUI-less instrument to one with a GUI (or back) is asked afresh.
/// GUI-thread only in practice; atomic so it can sit in a shared handle.
#[derive(Default)]
pub(crate) struct GuiSupportedCache(std::sync::atomic::AtomicU8);

impl GuiSupportedCache {
    const UNKNOWN: u8 = 0;
    const NO: u8 = 1;
    const YES: u8 = 2;

    /// The remembered answer, else `ask()`'s, remembered.
    pub(crate) fn get_or_init(&self, ask: impl FnOnce() -> bool) -> bool {
        use std::sync::atomic::Ordering;
        match self.0.load(Ordering::Relaxed) {
            Self::NO => false,
            Self::YES => true,
            _ => {
                let supported = ask();
                let v = if supported { Self::YES } else { Self::NO };
                self.0.store(v, Ordering::Relaxed);
                supported
            }
        }
    }

    /// Forgets the answer; the next `get_or_init` asks again.
    pub(crate) fn reset(&self) {
        self.0
            .store(Self::UNKNOWN, std::sync::atomic::Ordering::Relaxed);
    }
}

/// `NativeGui::param_text`'s cache, both formats: per control, the value
/// last asked about and the plugin's text for it (empty: it gave none).
/// Main thread.
#[derive(Default)]
pub(crate) struct ParamTextCache(Vec<Option<(f32, String)>>);

impl ParamTextCache {
    /// The text for `value` of control `index` (of `count`), asking the
    /// plugin (`query`) only when the cached value differs.
    pub(crate) fn get_or_query(
        &mut self,
        index: usize,
        count: usize,
        value: f32,
        query: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        if index >= count {
            return None;
        }
        if self.0.len() != count {
            self.0.resize(count, None);
        }
        if let Some((seen, text)) = &self.0[index] {
            if *seen == value {
                return (!text.is_empty()).then(|| text.clone());
            }
        }
        let text = query().unwrap_or_default();
        let shown = (!text.is_empty()).then(|| text.clone());
        self.0[index] = Some((value, text));
        shown
    }

    /// Forgets every text (the plugin renamed or re-described its params).
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

/// What kind of channel a plugin is on, for `NativeGui::set_track_info`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum TrackRole {
    /// An Instrument, Sample, Recording or Automation track.
    Track,
    Bus,
    Master,
}

/// The track a plugin sits on, as told to it through `NativeGui::
/// set_track_info`. Borrowed, so the per-frame sync allocates nothing
/// while nothing changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PluginTrackInfo<'a> {
    pub name: &'a str,
    /// The track's own color (`Track::color`); `None` when it has none.
    pub color: Option<egui::Color32>,
    pub role: TrackRole,
}

/// An owned `PluginTrackInfo`, what an implementation remembers to tell
/// a change from a repeat.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OwnedTrackInfo {
    pub name: String,
    pub color: Option<egui::Color32>,
    pub role: TrackRole,
}

impl OwnedTrackInfo {
    pub(crate) fn matches(&self, info: &PluginTrackInfo) -> bool {
        self.name == info.name && self.color == info.color && self.role == info.role
    }
}

impl From<&PluginTrackInfo<'_>> for OwnedTrackInfo {
    fn from(info: &PluginTrackInfo) -> Self {
        Self {
            name: info.name.to_string(),
            color: info.color,
            role: info.role,
        }
    }
}

/// `size` scaled down, keeping its aspect ratio, until it fits in `max`;
/// unchanged when it already does.
pub(crate) fn cap_native_size(size: (u32, u32), max: (u32, u32)) -> (u32, u32) {
    if size.0 <= max.0 && size.1 <= max.1 {
        return size;
    }
    let factor = (max.0 as f64 / size.0 as f64).min(max.1 as f64 / size.1 as f64);
    (
        ((size.0 as f64 * factor).floor() as u32).clamp(1, max.0.max(1)),
        ((size.1 as f64 * factor).floor() as u32).clamp(1, max.1.max(1)),
    )
}

#[cfg(test)]
mod param_text_cache_tests {
    use super::ParamTextCache;

    #[test]
    fn the_plugin_is_asked_once_per_value_and_again_after_a_clear() {
        let mut cache = ParamTextCache::default();
        let mut asked = 0;
        let mut ask = |cache: &mut ParamTextCache, value: f32, text: Option<&str>| {
            cache.get_or_query(1, 3, value, || {
                asked += 1;
                text.map(String::from)
            })
        };
        assert_eq!(ask(&mut cache, 0.5, Some("Saw")).as_deref(), Some("Saw"));
        assert_eq!(ask(&mut cache, 0.5, Some("other")).as_deref(), Some("Saw"));
        assert_eq!(ask(&mut cache, 0.7, None), None, "refused");
        assert_eq!(
            ask(&mut cache, 0.7, Some("late")),
            None,
            "the refusal is cached"
        );
        cache.clear();
        assert_eq!(
            ask(&mut cache, 0.7, Some("Square")).as_deref(),
            Some("Square")
        );
        assert_eq!(asked, 3);
        assert_eq!(
            cache.get_or_query(3, 3, 0.0, || unreachable!()),
            None,
            "out of range"
        );
    }
}

#[cfg(test)]
mod cap_tests {
    use super::cap_native_size;

    #[test]
    fn a_size_that_fits_is_unchanged() {
        assert_eq!(cap_native_size((800, 600), (1000, 700)), (800, 600));
        assert_eq!(cap_native_size((1000, 700), (1000, 700)), (1000, 700));
    }

    #[test]
    fn an_oversized_gui_shrinks_keeping_its_aspect_ratio() {
        // Surge's real report at 1.5x on a 2560x1440 monitor, 90 % budget.
        let capped = cap_native_size((2396, 1493), (2200, 1200));
        assert!(capped.0 <= 2200 && capped.1 <= 1200, "{capped:?}");
        let ratio = |s: (u32, u32)| s.0 as f64 / s.1 as f64;
        assert!(
            (ratio(capped) - ratio((2396, 1493))).abs() < 0.01,
            "{capped:?}"
        );
        // The binding axis is used fully.
        assert_eq!(capped.1, 1200);
    }

    #[test]
    fn a_degenerate_budget_never_yields_zero() {
        assert_eq!(cap_native_size((100, 100), (0, 0)), (1, 1));
    }
}
