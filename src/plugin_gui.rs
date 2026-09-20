//! `NativeGui`: the format-agnostic native-GUI surface `TrackHandle::
//! native_gui`/`effects::EffectSlot::native_gui` hold, and
//! `ui/effects_ui.rs`'s `PluginGuiAccess` drives. `clap_host::
//! ClapGuiState` and `vst3_host::Vst3Gui` are the two implementations —
//! everything above this trait (the companion X11 window, the wrapper's
//! Native/Generic tab, the recreate cooldown, the focus dance, the Space
//! grab) was written against `ClapGuiState` alone and needs no format
//! knowledge at all; it already only ever called these ten methods.
//! See `plans/20260920.Vst3Gui.md` for the design this generalizes.

/// Ten methods, `[main-thread]` throughout (never called from the audio
/// callback): the same lifecycle `clap.gui`/`clap.timer-support` already
/// gave a CLAP plugin, now named without the format.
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
    /// Creates the GUI (idempotent) and returns its size in physical
    /// pixels; must precede `embed`.
    fn create(&mut self) -> Option<(u32, u32)>;
    /// Reparents into the given X11 window and shows.
    fn embed(&mut self, x11_window: u64) -> bool;
    /// Re-shows a hidden GUI; idempotent, no-op if never created.
    fn show(&mut self);
    /// Hides without releasing resources; a cheap `show` reopens it.
    fn hide(&mut self);
    /// Tells the plugin its container size changed; returns the size
    /// actually applied (which may differ from the request).
    fn set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)>;
    /// Services whatever this GUI needs once per GUI frame while open
    /// (CLAP timers; a VST3 view's run-loop fds/timers).
    fn pump(&mut self);
    /// A size the plugin itself requested, once.
    fn take_pending_resize(&mut self) -> Option<(u32, u32)>;
    /// Whether the plugin reported its own GUI closed.
    fn was_closed(&mut self) -> bool;
    /// Frees the GUI's resources; safe if never created.
    fn destroy(&mut self);

    /// Downcast escape hatch for the one format-specific extra surface
    /// this trait deliberately doesn't generalize: CLAP's `clap.undo`/
    /// `clap.preset-load`/`clap.context-menu`, reached today through
    /// `ClapGuiState`'s own inherent methods. VST3 has no equivalent of
    /// any of these (`plans/20260920.Vst3Gui.md`'s "Out of scope"), so
    /// the default -- and `Vst3Gui`'s own impl -- is `None`; only
    /// `ClapGuiState` overrides it.
    fn as_clap_gui_mut(&mut self) -> Option<&mut crate::clap_host::ClapGuiState> {
        None
    }

    /// The mirror image of `as_clap_gui_mut`: `poll_plugin_params`'
    /// catch-all needs `Vst3Gui::live_param_value` (a read straight off
    /// the controller, independent of whether a view is even open --
    /// CLAP's own catch-all reaches this through `ClapInstrument`/
    /// `ClapEffect` directly instead, since it has no separate GUI
    /// object at all). Only `Vst3Gui` overrides it.
    fn as_vst3_gui_mut(&mut self) -> Option<&mut crate::vst3_host::Vst3Gui> {
        None
    }
}
