//! `NativeGui`: the format-agnostic native-GUI surface `TrackHandle::
//! native_gui`/`effects::EffectSlot::native_gui` hold, and
//! `ui/effects_ui.rs`'s `PluginGuiAccess` drives. `clap_host::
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
    /// Creates the GUI (idempotent; `pixels_per_point` only informs the plugin
    /// of the display scale, the size stays physical) and returns its size in physical
    /// pixels; must precede `embed`.
    fn create(&mut self, pixels_per_point: f32) -> Option<(u32, u32)>;
    /// Reparents into the given X11 window and shows.
    fn embed(&mut self, x11_window: u64) -> bool;
    /// Re-shows a hidden GUI; idempotent, no-op if never created.
    fn show(&mut self);
    /// Hides without releasing resources; a cheap `show` reopens it.
    fn hide(&mut self);
    /// Tells the plugin its container size changed; returns the size
    /// actually applied (which may differ from the request).
    fn set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)>;
    /// Services whatever this GUI needs now (CLAP timers; a VST3 view's
    /// run-loop fds/timers) and returns how soon it next needs servicing,
    /// `None` if nothing is scheduled. The wrapper schedules its next
    /// frame from this, so an open GUI costs frames at its timers' rate.
    fn pump(&mut self) -> Option<std::time::Duration>;
    /// A size the plugin itself requested, once.
    fn take_pending_resize(&mut self) -> Option<(u32, u32)>;
    /// Whether the plugin reported its own GUI closed.
    fn was_closed(&mut self) -> bool;
    /// Frees the GUI's resources; safe if never created.
    fn destroy(&mut self);

    /// The plugin's latency in samples, asked now (CLAP `latency.get`,
    /// VST3 `getLatencySamples`, both main-thread calls). The audio thread
    /// reads the answer from an atomic the caller stores it in.
    fn query_latency(&mut self) -> u32;
    /// `query_latency`, if the plugin announced a change or a poll is due
    /// (about 4 times a second); `None` otherwise. Once per GUI frame.
    fn latency_if_due(&mut self) -> Option<u32>;

    /// Tells the plugin which track it sits on (CLAP `clap.track-info`,
    /// VST3 `ChannelContext::IInfoListener`). Called every frame; an
    /// implementation notifies the plugin only when `info` differs from
    /// what it last passed on. A plugin without the extension ignores it.
    fn set_track_info(&mut self, _info: &PluginTrackInfo) {}

    /// Downcast to the CLAP main-thread half, for what this trait
    /// deliberately doesn't generalize: CLAP's `clap.undo`/
    /// `clap.preset-load` queues and state saves. VST3 has no equivalent
    /// of the first two, so only `ClapMainThread` overrides this.
    fn as_clap_main_mut(&mut self) -> Option<&mut crate::clap_host::ClapMainThread> {
        None
    }

    /// The mirror image of `as_clap_main_mut`: `poll_plugin_params`'
    /// catch-all needs `Vst3Gui::live_param_value` (a read straight off
    /// the controller, independent of whether a view is even open --
    /// CLAP's own catch-all reaches this through `ClapInstrument`/
    /// `ClapEffect` directly instead, since it has no separate GUI
    /// object at all). Only `Vst3Gui` overrides it.
    fn as_vst3_gui_mut(&mut self) -> Option<&mut crate::vst3_host::Vst3Gui> {
        None
    }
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

/// What kind of channel a plugin is on, for `NativeGui::set_track_info`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
