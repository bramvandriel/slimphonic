//! A generic, format-agnostic insert-effect chain: up to `MAX_CHAIN_LEN`
//! plugins in series, audio flowing left (first) to right (last). Each
//! channel and the master bus owns one. The chain itself doesn't know or
//! care whether a slot is backed by LADSPA, CLAP, or anything else — it
//! only calls `Effect::process` — so a future CLAP host (`clap_host.rs`)
//! plugs into the exact same `EffectSlot`/`EffectChain` shape LADSPA uses
//! today, no rework needed here.

use crate::lock::LockIgnorePoison;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Sentinel `EffectSlot::sidechain_source` value for "no sidechain
/// track connected" — a plain `AtomicU64`, not a `Mutex<Option<u64>>`,
/// because (unlike `wrapper_tab`/`embedded_gui` below) this one *is*
/// read every block by the audio thread (`audio::mix_callback`, to
/// build the sidechain dependency edge and resolve the tap), so
/// CLAUDE.md's own "every value the audio thread reads live is a plain
/// atomic" rule applies here — real track ids are assigned from a
/// monotonic counter starting at 0, so `u64::MAX` is safe as "none".
pub const NO_SIDECHAIN_SOURCE: u64 = u64::MAX;

use crate::atomic_value::AtomicF32;

/// Where a loaded effect slot's plugin actually came from — enough to
/// both dispatch a bundled plugin to its own dedicated editor panel
/// (the `Clap` variant's `plugin_id`, the same role a bare
/// `plugin_id: Option<String>` field used to play here) and to
/// reconstruct the exact same plugin on a project reload
/// (`project::EffectSlotData`). Neither LADSPA's per-file `index` nor
/// a third-party CLAP plugin's own file path were retained anywhere
/// before this existed, so there was nothing for a project save to
/// persist even once the schema gained a field for it.
#[derive(Clone)]
pub enum EffectSource {
    Ladspa {
        path: PathBuf,
        index: u64,
    },
    Clap {
        path: PathBuf,
        plugin_id: String,
    },
    /// `vst3_host`'s own first pass — see that module's own doc
    /// comment for scope. `class_id` is the plugin's own raw 16-byte
    /// VST3 `TUID`, the same identity `createInstance` itself needs.
    Vst3 {
        so_path: PathBuf,
        class_id: [u8; 16],
    },
}

impl EffectSource {
    /// The CLAP plugin id, if this is a CLAP effect — `None` for
    /// LADSPA/VST3, neither of which have an equivalent "bundled
    /// plugin gets its own dedicated editor panel" dispatch concept
    /// yet (VST3 currently only ever renders through the generic
    /// slider fallback panel — see `vst3_host.rs`'s own doc comment).
    /// Same role the old bare `Option<String>` field played for UI
    /// dispatch.
    pub fn plugin_id(&self) -> Option<&str> {
        match self {
            EffectSource::Ladspa { .. } => None,
            EffectSource::Clap { plugin_id, .. } => Some(plugin_id),
            EffectSource::Vst3 { .. } => None,
        }
    }
}

/// Capped at 12, not unbounded — a long chain of real plugins in series
/// adds up in per-block CPU/latency, and 12 is generous headroom over
/// what a track realistically needs while keeping that bounded.
pub const MAX_CHAIN_LEN: usize = 12;

/// Upper bound on how many frames a single audio-callback block can ever
/// contain — plugin scratch buffers are allocated once at this size (their
/// addresses must never move once connected), so this needs to comfortably
/// exceed whatever block size the audio backend actually settles on.
pub const MAX_BLOCK_FRAMES: usize = 8192;

/// One plugin instance's audio-thread side: processes an interleaved
/// buffer in place. Implementations own whatever native handle/library
/// they need; the chain only ever calls `set_transport` then `process`,
/// once each per block.
pub trait Effect: Send {
    fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32);
    /// Same as `process`, plus a second, independently-sourced signal —
    /// another track's own output, resolved by `audio::mix_callback`
    /// from `EffectSlot::sidechain_source` (`plans/P.Sidechain.md`) —
    /// for a plugin whose own detector wants to key off something other
    /// than the buffer it's actually processing (the bundled Gate/
    /// Compressor's own "External Sidechain" param). `sidechain` is
    /// `None` whenever no source is connected, the connected track was
    /// deleted, or this is the very first block before ordering
    /// settles — a plugin that declares no sidechain input of its own
    /// just never looks at it. Default: ignore it, call the existing
    /// single-buffer `process` — only a format capable of a real second
    /// input (`ClapEffect`, today; a sidechain-aware `Vst3Effect` once
    /// that lands) overrides this, so LADSPA and any CLAP/VST3 plugin
    /// with no declared second port keep paying nothing for this
    /// existing, same reasoning as `set_transport`'s own default.
    fn process_with_sidechain(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        channels: usize,
        sample_rate: u32,
    ) {
        let _ = sidechain;
        self.process(buffer, channels, sample_rate);
    }
    /// Called once per audio-callback block, immediately before
    /// `process`, with the engine's own transport state for that block
    /// and the absolute sample position `buffer` starts at. Default is a
    /// no-op — only an effect that genuinely needs transport sync (the
    /// bundled Recorder, arming itself to start capturing exactly when
    /// playback starts) overrides it; an ordinary LADSPA/CLAP effect
    /// with no notion of transport pays nothing for this existing.
    /// `ClapEffect` (`src/clap_host.rs`) is the one implementation that
    /// forwards this on as a real CLAP transport event, so any hosted
    /// CLAP effect — not just first-party ones — can use the standard
    /// `clap.process`'s own `transport` field for this, the same way
    /// `ClapInstrument::render` already does.
    fn set_transport(
        &mut self,
        _transport: &crate::instrument::TransportInfo,
        _playhead_samples: u64,
    ) {
    }
    /// Lets a caller downcast back to the concrete type behind this
    /// trait object — same pattern `instrument::Instrument::as_any_mut`
    /// already establishes, for the same reason: the bundled Recorder
    /// (`ClapEffect`) exposes custom, Recorder-specific extension calls
    /// (arm status, output directory) that have no meaning for the
    /// generic `Effect` interface every other slot (LADSPA, a
    /// third-party CLAP effect) also implements.
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
    /// This effect's own currently-reported `clap.latency`, in samples —
    /// `0` (the default) for LADSPA (no such concept in that spec) and
    /// any CLAP effect that doesn't implement the extension. Feeds
    /// `EffectChain::total_latency_samples`, which in turn feeds `audio::
    /// mix_callback`'s own plugin-delay-compensation pass — see that
    /// function's own doc comment. `clap_host::ClapEffect` is the one
    /// real implementor that overrides this, and it's a *cached* read
    /// (a plain atomic) — never calls into the plugin directly, since
    /// this is called from the audio thread every block. See
    /// `refresh_latency_cache` for the only place the real value is
    /// ever fetched.
    fn latency_samples(&self) -> u32 {
        0
    }
    /// Refreshes whatever `latency_samples` reads, by actually calling
    /// the plugin's own `clap.latency.get()` — default no-op (LADSPA has
    /// no such concept). **Main-thread-only**: `clap.latency.get()` is
    /// spec'd `[main-thread]`, unlike almost every other CLAP call this
    /// host makes from the audio thread — calling it there was a real,
    /// observed bug (some hosts, and at least one real plugin, assert on
    /// this and print/abort). `SlimphonyApp` calls this once per GUI
    /// frame (main thread) for every loaded effect slot; the audio
    /// thread only ever reads the cache `latency_samples` exposes,
    /// never triggers a fresh query itself.
    fn refresh_latency_cache(&self) {}
}

/// One editable parameter on a loaded effect, shared lock-free between the
/// GUI (which writes new values from a knob) and the plugin's own
/// processor (which reads the latest one every block) — same pattern as
/// every instrument module's params. `Clone` is cheap and meaningful
/// (the same live `value`/`user_controlled` cells, not a detached copy)
/// — every field here is either a plain `f32`/`String` or an `Arc`.
#[derive(Clone)]
pub struct EffectControl {
    pub name: String,
    pub value: Arc<AtomicF32>,
    pub min: f32,
    pub max: f32,
    /// The plugin's own declared default for this param — what a knob
    /// bound to it resets to on double-click.
    pub default: f32,
    /// Set for as long as the user is actively dragging a widget bound
    /// to this control (drag-start to drag-release — see `ui/widgets.rs`'s
    /// shared knob widgets, `ui/effects_ui.rs`'s generic-panel sliders,
    /// and `ui/mixer.rs`'s own Volume/Pan knobs, all three of which end
    /// up writing here). Checked by `audio::mix_callback`'s automation-
    /// evaluation pass, once a `parameters::ParameterId::PluginParam`
    /// automation target resolves to this control, so a manual edit wins
    /// for the duration of the drag instead of automation overwriting it
    /// on the very next block (`plans/D.Automation.md` section 2) — the
    /// one gate every `PluginParam` target uses uniformly now, including
    /// this DAW's own built-in Volume/Pan (`audio::TrackHandle::volume_
    /// control`/`pan_control`, themselves plain `EffectControl`s — see
    /// `plans/Y.DawNativeControlsAsClapPlugins.md`), which used to carry
    /// a pair of dedicated flags directly on `TrackHandle` instead.
    pub user_controlled: Arc<AtomicBool>,
}

impl EffectControl {
    pub fn new(name: String, value: Arc<AtomicF32>, min: f32, max: f32, default: f32) -> Self {
        Self {
            name,
            value,
            min,
            max,
            default,
            user_controlled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_user_controlled(&self) -> bool {
        self.user_controlled.load(Ordering::Relaxed)
    }

    pub fn set_user_controlled(&self, controlled: bool) {
        self.user_controlled.store(controlled, Ordering::Relaxed);
    }

    /// Writes `value_percent` (`0.0..=100.0`, automation's own always-
    /// percent unit — see `automation.rs`'s own doc comment) scaled into
    /// this control's own native `min..=max` range, unless a manual edit
    /// is currently in progress (`is_user_controlled`) — `audio::
    /// mix_callback`'s own automation-evaluation pass is the one caller,
    /// for a `ParameterId::PluginParam` target resolved to an effect-
    /// chain slot's control directly. See `ParamCell::apply_automated_
    /// percent` for the identical operation on a track's own *instrument*
    /// parameters, which the audio thread can't reach as a plain
    /// `&EffectControl` (see that type's own doc comment).
    pub fn apply_automated_percent(&self, value_percent: f32) {
        if !self.is_user_controlled() {
            self.value
                .set(self.min + value_percent / 100.0 * (self.max - self.min));
        }
    }

    /// This control's own live value + manual-override-gate cells, paired
    /// with its native range — everything `audio::mix_callback`'s
    /// automation pass needs to write an automated value in, without
    /// needing a full `&EffectControl` reference. Exists specifically for
    /// `instrument::Instrument::param_cells` — a track's own *instrument*
    /// slot sits behind that trait's type erasure on the audio thread
    /// (unlike an effect-chain slot, which the audio thread already
    /// reaches directly via `EffectSlot::controls`), so this is the one
    /// place `EffectControl` itself isn't reachable and a plain `Arc`-cell
    /// bundle has to cross that boundary instead.
    pub fn cell(&self) -> ParamCell {
        ParamCell {
            value: self.value.clone(),
            user_controlled: self.user_controlled.clone(),
            min: self.min,
            max: self.max,
        }
    }
}

/// See `EffectControl::cell`'s own doc comment for why this exists
/// alongside `EffectControl` rather than instead of it.
pub struct ParamCell {
    pub value: Arc<AtomicF32>,
    pub user_controlled: Arc<AtomicBool>,
    pub min: f32,
    pub max: f32,
}

impl ParamCell {
    /// See `EffectControl::apply_automated_percent`'s own doc comment —
    /// identical operation, just on this type's own bare `Arc` cells
    /// instead of a full `&EffectControl`.
    pub fn apply_automated_percent(&self, value_percent: f32) {
        if !self.user_controlled.load(Ordering::Relaxed) {
            self.value
                .set(self.min + value_percent / 100.0 * (self.max - self.min));
        }
    }
}

/// A single loaded plugin sitting in a chain slot. Shared via `Arc`
/// between the GUI (which reads `display_name`/`controls` to draw the
/// chain and the parameter editor, and flips `bypassed`/`show_editor`) and
/// the audio thread (which `try_lock`s `processor` to run it) — never both
/// touching the same field in a way that could block either side.
pub struct EffectSlot {
    pub id: u64,
    pub display_name: String,
    /// Which plugin file (and, for LADSPA, which one inside it) this
    /// slot was loaded from — see `EffectSource`'s own doc comment.
    pub source: EffectSource,
    pub bypassed: AtomicBool,
    /// Whether this slot's parameter-editor OS window is currently open.
    pub show_editor: AtomicBool,
    /// GUI-thread-only (the audio thread never touches this, hence a
    /// plain `Mutex` rather than an atomic): while `Some(deadline)`,
    /// `ui/effects_ui.rs`'s `draw_effect_windows` keeps re-sending
    /// `ViewportCommand::Focus` to this slot's editor window every
    /// frame until `deadline` passes, instead of just once on the
    /// frame it (re)opens — same "a single request can silently lose
    /// the race against the window manager" reasoning as
    /// `piano_roll::MidiClip::focus_until`, which this mirrors. Without
    /// it, clicking an already-open effect's row (most easily
    /// reproduced with the Parametric EQ, the heaviest of these
    /// windows to render) could re-request the same window without
    /// ever raising it to the foreground — indistinguishable, to the
    /// user, from it not reopening at all.
    pub focus_until: Mutex<Option<f64>>,
    pub controls: Vec<EffectControl>,
    pub processor: Mutex<Box<dyn Effect>>,
    /// `Some` for a slot whose dedicated GUI panel wants a pre/post
    /// spectrum analyzer (only the Parametric EQ, today) — see
    /// `SpectrumTap`.
    pub spectrum_tap: Option<Arc<SpectrumTap>>,
    /// This slot's own Native/Generic tab selection (`crate::
    /// WrapperTab`) — `None` means "whatever the default for this
    /// plugin is" (Native if it has one, Generic otherwise), same
    /// convention the instrument-editor wrapper's own `Track::
    /// wrapper_tab` already uses. GUI-thread-only (the audio thread
    /// never touches this), hence a plain `Mutex` rather than an
    /// atomic — same reasoning as `focus_until` above.
    pub wrapper_tab: Mutex<Option<crate::WrapperTab>>,
    /// The Native tab's own embedded companion window, if one is
    /// currently open — see `ui/effects_ui.rs`'s `draw_native_gui_or_
    /// fallback`, shared with the instrument-editor wrapper's own
    /// identical field (`Track::embedded_gui`). GUI-thread-only, same
    /// reasoning as `wrapper_tab`.
    pub embedded_gui: Mutex<Option<crate::embedded_gui::EmbeddedPluginGui>>,
    /// When this slot's native GUI was last hidden (not destroyed),
    /// per `ctx.input(|i| i.time)` — drives the same "reclaim it after
    /// a while unused" timer `Track::gui_hidden_since` does on the
    /// instrument side. GUI-thread-only.
    pub gui_hidden_since: Mutex<Option<f64>>,
    /// The wrapper window's own screen position as of the last frame —
    /// see `ui/effects_ui.rs::draw_native_gui_or_fallback`'s own doc
    /// comment on its `last_wrapper_pos` parameter for why (detects an
    /// active window drag so it isn't mistaken for "switched away from
    /// the app entirely"). GUI-thread-only, same reasoning as
    /// `wrapper_tab`.
    pub last_wrapper_pos: Mutex<Option<(f32, f32)>>,
    /// This slot's own most recent block's CPU load — the same "wall-
    /// clock time this call actually took, against the block's own
    /// real-time budget" percentage `audio::AudioEngine::cpu_load_
    /// percent` computes for the *whole* callback, just scoped to this
    /// one plugin's own `Effect::process` call (see `EffectChain::
    /// process`'s own write site). Read by the CPU dropdown
    /// (`ui/top_bar.rs::draw_cpu_button`), never smoothed here — that's
    /// display-side, same as the existing single CPU light's own
    /// `PeakHold`.
    pub cpu_load: AtomicF32,
    /// Which other track's output this slot reads as its sidechain
    /// detector input, if any (`plans/P.Sidechain.md`) — a track id, or
    /// `NO_SIDECHAIN_SOURCE`. Written from the Routing tab
    /// (`ui/effects_ui.rs`) and cleared when that track is deleted
    /// (`SlimphonyApp::finish_remove_track`); read every block by
    /// `audio::mix_callback` to resolve the actual tap and by
    /// `EffectChain::process` to know which slot even wants one.
    pub sidechain_source: AtomicU64,
    /// Flips to `true` the moment `sidechain_source` above gets cleared
    /// because its connected track was deleted, rather than by the user
    /// picking a new source themselves — drives the Routing tab's ⚠
    /// badge (`ui/effects_ui.rs`). Cleared the moment the user opens
    /// the Routing tab or picks a new source; GUI-thread-only (the
    /// audio thread never reads this), but a plain `AtomicBool` rather
    /// than requiring a lock anyway, same as `bypassed`.
    pub sidechain_source_cleared: AtomicBool,
    /// Whether this plugin implements `clap.gui`'s `x11` embedding API
    /// — computed once, the first time it's asked for, and cached here
    /// forever after (a plugin's own declared API support never
    /// changes for the life of the instance, so there's nothing to
    /// ever invalidate). Read every single GUI frame (it decides the
    /// wrapper's own tab strip and, critically, whether the Native tab
    /// stays showing at all — see `ui/effects_ui.rs`'s `PluginGuiAccess::
    /// gui_supported`), which is exactly why this needs to be a cheap,
    /// lock-free read rather than a fresh `try_lock` into `processor`
    /// every frame: a *transient* `try_lock` failure used to read as a
    /// false "no, doesn't support a GUI" for that one frame, which fed
    /// straight into hiding (and Vital's own JUCE toolkit then
    /// rebuilding) an already-open, genuinely-supported native GUI —
    /// reported directly as "Vital now oftentimes reverts to only the
    /// wrapper and then rebuilds its interface." `OnceLock` rather than
    /// a plain `Mutex`-guarded bool specifically so every read *after*
    /// the first is lock-free.
    pub gui_supported_cache: std::sync::OnceLock<bool>,
    /// Meter/recorder values the audio thread publishes after each
    /// `process()` — the GUI reads these instead of locking `processor`
    /// every frame (see `plugin_readouts`).
    pub readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    /// Fixed capabilities of the hosted plugin, read once at
    /// construction so per-frame GUI code never locks `processor` for
    /// them. All `false` for a non-CLAP processor.
    pub has_sidechain_port: bool,
    pub preset_load_supported: bool,
    pub context_menu_supported: bool,
}

static NEXT_EFFECT_ID: AtomicU64 = AtomicU64::new(0);

impl EffectSlot {
    pub fn new(
        display_name: String,
        source: EffectSource,
        controls: Vec<EffectControl>,
        mut processor: Box<dyn Effect>,
        spectrum_tap: Option<Arc<SpectrumTap>>,
    ) -> Arc<Self> {
        let (readouts, has_sidechain_port, preset_load_supported, context_menu_supported) =
            match processor
                .as_any_mut()
                .downcast_mut::<crate::clap_host::ClapEffect>()
            {
                Some(clap) => (
                    clap.readouts(),
                    clap.has_sidechain_port(),
                    clap.preset_load_supported(),
                    clap.context_menu_supported(),
                ),
                None => (Arc::new(Default::default()), false, false, false),
            };
        Arc::new(Self {
            id: NEXT_EFFECT_ID.fetch_add(1, Ordering::Relaxed),
            display_name,
            source,
            bypassed: AtomicBool::new(false),
            show_editor: AtomicBool::new(false),
            focus_until: Mutex::new(None),
            controls,
            processor: Mutex::new(processor),
            spectrum_tap,
            wrapper_tab: Mutex::new(None),
            embedded_gui: Mutex::new(None),
            gui_hidden_since: Mutex::new(None),
            last_wrapper_pos: Mutex::new(None),
            cpu_load: AtomicF32::new(0.0),
            sidechain_source: AtomicU64::new(NO_SIDECHAIN_SOURCE),
            sidechain_source_cleared: AtomicBool::new(false),
            gui_supported_cache: std::sync::OnceLock::new(),
            readouts,
            has_sidechain_port,
            preset_load_supported,
            context_menu_supported,
        })
    }

    pub fn sidechain_source(&self) -> Option<u64> {
        let id = self.sidechain_source.load(Ordering::Relaxed);
        (id != NO_SIDECHAIN_SOURCE).then_some(id)
    }

    pub fn set_sidechain_source(&self, id: Option<u64>) {
        self.sidechain_source
            .store(id.unwrap_or(NO_SIDECHAIN_SOURCE), Ordering::Relaxed);
        self.sidechain_source_cleared
            .store(false, Ordering::Relaxed);
    }

    /// Runs `f` against this slot's own processor if (and only if) it's
    /// a real hosted CLAP effect — `Effect::as_any_mut`'s downcast, same
    /// pattern `audio::TrackHandle::with_clap_instrument_mut` already
    /// establishes on the instrument side. `[main-thread]` only (a
    /// blocking `.lock()`, never the audio thread's own `try_lock()`) —
    /// used by the GUI to reach the bundled Recorder's own custom
    /// extensions (arm status, output directory), which have no meaning
    /// for the generic `Effect` trait every other slot also implements.
    pub fn with_clap_effect_mut<R>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapEffect) -> R,
    ) -> Option<R> {
        let mut guard = self.processor.lock_ignore_poison();
        let clap_effect = guard
            .as_any_mut()
            .downcast_mut::<crate::clap_host::ClapEffect>()?;
        Some(f(clap_effect))
    }

    /// Same as `with_clap_effect_mut`, but `try_lock()` — see `audio::
    /// TrackHandle::try_with_clap_instrument_mut`'s own doc comment for
    /// why: the per-frame native-GUI-driving path (`ui/effects_ui.rs`'s
    /// `PluginGuiAccess`) runs real, unbounded-duration third-party
    /// plugin code under this call, and this is the exact same `Mutex`
    /// the audio thread's own `try_lock()` needs every block to run
    /// this slot's DSP.
    pub fn try_with_clap_effect_mut<R>(
        &self,
        f: impl FnOnce(&mut crate::clap_host::ClapEffect) -> R,
    ) -> Option<R> {
        let mut guard = self.processor.try_lock_ignore_poison().ok()?;
        let clap_effect = guard
            .as_any_mut()
            .downcast_mut::<crate::clap_host::ClapEffect>()?;
        Some(f(clap_effect))
    }

    /// Tears down this slot's native GUI for real — own companion
    /// window plus CLAP's own `gui.destroy()` — for whenever it
    /// genuinely isn't coming back for this instance: the slot is being
    /// removed from the chain, or app exit. Mirrors `main.rs`'s own
    /// `Track::close_editor` exactly (see its own doc comment for the
    /// "close vs. hide" distinction this is the "close" half of); the
    /// caller is still responsible for updating the app-level `any_gui_
    /// destroyed_at` cooldown timestamp afterward, same as every
    /// instrument-side caller of `close_editor` already does — this
    /// method has no way to reach that (`EffectSlot` doesn't know about
    /// `SlimphonyApp`).
    pub fn close_editor(&self) {
        if self.embedded_gui.lock_ignore_poison().is_some() {
            self.with_clap_effect_mut(|e| e.gui_destroy());
        }
        *self.embedded_gui.lock_ignore_poison() = None;
        self.show_editor.store(false, Ordering::Relaxed);
        *self.gui_hidden_since.lock_ignore_poison() = None;
    }

    /// Closes this slot's editor *window* without destroying the
    /// plugin's native GUI resources — reopening is then just a
    /// re-show, not a rebuild. Mirrors `Track::hide_editor` exactly;
    /// see its own doc comment for why this distinction matters (a
    /// real, observed GPU-driver-teardown crash class, not just an
    /// optimization).
    pub fn hide_editor(&self, now: f64) {
        if let Some(win) = self.embedded_gui.lock_ignore_poison().as_mut() {
            win.hide();
        }
        self.with_clap_effect_mut(|e| e.gui_hide());
        self.show_editor.store(false, Ordering::Relaxed);
        if self.embedded_gui.lock_ignore_poison().is_some() {
            *self.gui_hidden_since.lock_ignore_poison() = Some(now);
        }
    }
}

/// How many mono samples of history `SpectrumRing` keeps — generous
/// next to `ui::parametric_eq_ui`'s STFT window (2048–4096 samples per
/// `plans/F.ParametricEq.md`), so the GUI thread always finds a full,
/// fresh window available no matter how the audio backend's own block
/// size happens to land.
pub const SPECTRUM_RING_CAPACITY: usize = 1 << 15;

/// A fixed-capacity ring buffer of mono audio samples. Written from the
/// audio thread (`try_lock`, appending one audio-callback block's worth
/// at a time) and read from the GUI thread (`lock`, once per redraw) —
/// see `SpectrumTap`.
pub struct SpectrumRing {
    data: Vec<f32>,
    write_pos: usize,
    filled: usize,
}

impl SpectrumRing {
    fn new() -> Self {
        Self {
            data: vec![0.0; SPECTRUM_RING_CAPACITY],
            write_pos: 0,
            filled: 0,
        }
    }

    fn push(&mut self, sample: f32) {
        self.data[self.write_pos] = sample;
        self.write_pos = (self.write_pos + 1) % SPECTRUM_RING_CAPACITY;
        self.filled = (self.filled + 1).min(SPECTRUM_RING_CAPACITY);
    }

    /// Copies the most recently pushed `out.len()` samples into `out`,
    /// oldest first, returning how many were actually available (fewer
    /// than `out.len()` only in the first fraction of a second after
    /// the tap is created, before the ring has ever filled that far).
    pub fn copy_latest(&self, out: &mut [f32]) -> usize {
        let n = out.len().min(self.filled);
        let start = (self.write_pos + SPECTRUM_RING_CAPACITY - n) % SPECTRUM_RING_CAPACITY;
        for (i, out_i) in out.iter_mut().enumerate().take(n) {
            *out_i = self.data[(start + i) % SPECTRUM_RING_CAPACITY];
        }
        n
    }
}

/// Mono-downmixed pre- and post-processing audio history for one effect
/// slot's spectrum analyzer (`plans/F.ParametricEq.md` phase 4) —
/// captured by `EffectChain::process`, around whichever single slot
/// opted in, and consumed by that slot's own dedicated GUI panel
/// (`ui::parametric_eq_ui::draw_panel`). Optional per slot: only the
/// bundled Parametric EQ enables one today (any future first-party
/// plugin's own dedicated panel could reuse the same mechanism), so an
/// ordinary LADSPA/CLAP slot with no dedicated GUI pays nothing for it.
pub struct SpectrumTap {
    pub pre: Mutex<SpectrumRing>,
    pub post: Mutex<SpectrumRing>,
}

impl SpectrumTap {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            pre: Mutex::new(SpectrumRing::new()),
            post: Mutex::new(SpectrumRing::new()),
        })
    }
}

fn push_mono_downmix(ring: &Mutex<SpectrumRing>, buffer: &[f32], channels: usize) {
    if channels == 0 {
        return;
    }
    if let Ok(mut ring) = ring.try_lock_ignore_poison() {
        for frame in buffer.chunks_exact(channels) {
            ring.push(frame.iter().sum::<f32>() / channels as f32);
        }
    }
}

/// An ordered list of up to `MAX_CHAIN_LEN` effect slots. `process` runs
/// every non-bypassed slot in order via `try_lock` — never blocks the
/// audio thread, same convention as everything else it touches.
pub struct EffectChain {
    pub slots: Mutex<Vec<Arc<EffectSlot>>>,
}

impl EffectChain {
    pub fn new() -> Self {
        Self {
            slots: Mutex::new(Vec::new()),
        }
    }

    /// This chain's own total reported latency, in samples — the sum of
    /// every non-bypassed slot's own `Effect::latency_samples` (a
    /// bypassed slot contributes nothing, matching `process`'s own
    /// skip-bypassed behavior: it genuinely isn't in the signal path
    /// right now). `try_lock`s the same two levels `process` itself
    /// does (the slot list, then each slot's own processor), so a
    /// contended lock just reports whatever this chain's own latency
    /// last resolved to rather than blocking the audio thread — called
    /// from `audio::mix_callback`'s own pre-pass, which already accepts
    /// that same staleness for the routing graph it rebuilds every
    /// block.
    pub fn total_latency_samples(&self) -> u32 {
        let Ok(slots) = self.slots.try_lock_ignore_poison() else {
            return 0;
        };
        slots
            .iter()
            .filter(|slot| !slot.bypassed.load(Ordering::Relaxed))
            .filter_map(|slot| {
                slot.processor
                    .try_lock_ignore_poison()
                    .ok()
                    .map(|p| p.latency_samples())
            })
            .sum()
    }

    /// Every distinct track id currently configured as some slot's own
    /// `sidechain_source` in this chain — used by `audio::mix_callback`
    /// to add a "render before me" dependency edge into the topological
    /// sort ahead of time, before this chain's own `process` ever runs
    /// this block. `try_lock`s the same slot list `process` itself
    /// does; a contended lock just contributes no edges for this block
    /// rather than blocking the audio thread, same staleness the
    /// routing graph itself already accepts.
    pub fn for_each_sidechain_source(&self, mut f: impl FnMut(u64)) {
        let Ok(slots) = self.slots.try_lock_ignore_poison() else {
            return;
        };
        for id in slots.iter().filter_map(|slot| slot.sidechain_source()) {
            f(id);
        }
    }

    /// `sidechain_lookup(source_track_id, scratch)` resolves a slot's
    /// own `sidechain_source` to that track's most recent block of
    /// audio, written into caller-owned `scratch` (resized in place,
    /// never freshly allocated here) rather than returned as a new
    /// `Vec` — see `audio::mix_callback`'s own closure for what
    /// actually backs it, and its own doc comment for why a per-call
    /// heap allocation on the audio thread was worth eliminating.
    /// Returns `false` for a slot with no source connected, an
    /// unresolvable one (deleted track, or the very first block before
    /// ordering settles), or when the lookup itself declines (Master's
    /// own effect chain currently has none wired up — see that call
    /// site's own doc comment) — `scratch`'s own contents are left
    /// untouched in that case, but the caller only ever reads it when
    /// this returns `true`, so a stale leftover from a previous slot's
    /// own lookup is never mistaken for real data.
    #[allow(clippy::too_many_arguments)]
    pub fn process(
        &self,
        buffer: &mut [f32],
        channels: usize,
        sample_rate: u32,
        transport: &crate::instrument::TransportInfo,
        playhead_samples: u64,
        sidechain_scratch: &mut Vec<f32>,
        sidechain_lookup: &mut dyn FnMut(u64, &mut Vec<f32>) -> bool,
    ) {
        if let Ok(slots) = self.slots.try_lock_ignore_poison() {
            // This block's own real-time budget, shared by every slot's
            // own CPU-load reading below — same "wall-clock used against
            // wall-clock available" metric `audio::mix_callback`'s own
            // whole-callback CPU meter computes, just measured per plugin
            // instead of for the whole block.
            let budget_secs = buffer
                .len()
                .checked_div(channels)
                .map(|frames| frames as f64 / sample_rate.max(1) as f64)
                .unwrap_or(0.0);
            for slot in slots.iter() {
                if slot.bypassed.load(Ordering::Relaxed) {
                    // Not actually in the signal path right now — 0%,
                    // not a stale reading from before it was bypassed.
                    slot.cpu_load.set(0.0);
                    continue;
                }
                if let Some(tap) = &slot.spectrum_tap {
                    push_mono_downmix(&tap.pre, buffer, channels);
                }
                if let Ok(mut processor) = slot.processor.try_lock_ignore_poison() {
                    processor.set_transport(transport, playhead_samples);
                    let has_sidechain = slot
                        .sidechain_source()
                        .is_some_and(|id| sidechain_lookup(id, sidechain_scratch));
                    let sidechain = has_sidechain.then_some(sidechain_scratch.as_slice());
                    let call_start = std::time::Instant::now();
                    processor.process_with_sidechain(buffer, sidechain, channels, sample_rate);
                    if budget_secs > 0.0 {
                        slot.cpu_load
                            .set((call_start.elapsed().as_secs_f64() / budget_secs * 100.0) as f32);
                    }
                }
                if let Some(tap) = &slot.spectrum_tap {
                    push_mono_downmix(&tap.post, buffer, channels);
                }
            }
        }
    }
}

#[cfg(test)]
mod sidechain_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Records whatever `sidechain` slice it was handed, for the
    /// functional-correctness test below — deliberately allocates on
    /// every call (`.to_vec()`), so this mock is *only* used where
    /// we're checking values, never in the allocation-counting test,
    /// which needs a mock that's itself alloc-free so any measured
    /// allocation is attributable to `EffectChain::process` alone.
    struct RecordingEffect {
        last_sidechain: Mutex<Option<Vec<f32>>>,
    }
    impl Effect for RecordingEffect {
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
        fn process_with_sidechain(
            &mut self,
            _buffer: &mut [f32],
            sidechain: Option<&[f32]>,
            _channels: usize,
            _sample_rate: u32,
        ) {
            *self.last_sidechain.lock_ignore_poison() = sidechain.map(|s| s.to_vec());
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// Alloc-free by construction: records only the *length* of
    /// whatever `sidechain` slice it was handed (a plain atomic, no
    /// heap touched), so it's safe to use inside the allocation-
    /// counting test without polluting the count it's measuring.
    struct LenRecordingEffect {
        last_sidechain_len: AtomicUsize,
    }
    impl Effect for LenRecordingEffect {
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
        fn process_with_sidechain(
            &mut self,
            _buffer: &mut [f32],
            sidechain: Option<&[f32]>,
            _channels: usize,
            _sample_rate: u32,
        ) {
            self.last_sidechain_len
                .store(sidechain.map(|s| s.len()).unwrap_or(0), Ordering::Relaxed);
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    fn chain_with_sidechain_slot(processor: Box<dyn Effect>, sidechain_source: u64) -> EffectChain {
        let chain = EffectChain::new();
        let slot = EffectSlot::new(
            "Test".to_string(),
            EffectSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            processor,
            None,
        );
        slot.set_sidechain_source(Some(sidechain_source));
        chain.slots.lock_ignore_poison().push(slot);
        chain
    }

    #[test]
    fn sidechain_slice_reaches_the_processor_with_the_right_values() {
        let effect = RecordingEffect {
            last_sidechain: Mutex::new(None),
        };
        let chain = chain_with_sidechain_slot(Box::new(effect), 42);
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };
        let mut buffer = vec![0.0f32; 8];
        let mut scratch = Vec::new();
        let source_signal = vec![0.5f32; 8];
        let mut lookup = |id: u64, scratch: &mut Vec<f32>| -> bool {
            if id != 42 {
                return false;
            }
            scratch.clear();
            scratch.extend_from_slice(&source_signal);
            true
        };
        chain.process(
            &mut buffer,
            2,
            48_000,
            &transport,
            0,
            &mut scratch,
            &mut lookup,
        );

        let slots = chain.slots.lock_ignore_poison();
        let captured = slots[0]
            .processor
            .lock_ignore_poison()
            .as_any_mut()
            .downcast_mut::<RecordingEffect>()
            .unwrap()
            .last_sidechain
            .lock_ignore_poison()
            .clone();
        assert_eq!(
            captured,
            Some(vec![0.5f32; 8]),
            "expected the exact sidechain samples the lookup provided to reach the processor"
        );
    }

    #[test]
    fn no_sidechain_source_means_the_processor_sees_none() {
        let effect = RecordingEffect {
            last_sidechain: Mutex::new(None),
        };
        let chain = EffectChain::new();
        let slot = EffectSlot::new(
            "Test".to_string(),
            EffectSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(effect),
            None,
        );
        // No `set_sidechain_source` call — this slot never asks for one.
        chain.slots.lock_ignore_poison().push(slot);
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };
        let mut buffer = vec![0.0f32; 8];
        let mut scratch = Vec::new();
        let mut lookup = |_id: u64, _scratch: &mut Vec<f32>| -> bool {
            panic!("the lookup must never be called for a slot with no sidechain_source")
        };
        chain.process(
            &mut buffer,
            2,
            48_000,
            &transport,
            0,
            &mut scratch,
            &mut lookup,
        );
    }

    /// The actual point of `plans/P.Sidechain.md`'s own follow-up fix:
    /// once `sidechain_scratch` has grown to the block's own size on a
    /// first call (a real, expected, one-time allocation, same as
    /// `track_scratch`'s own resize-once-then-reuse pattern), every
    /// *subsequent* call with the same block size must allocate
    /// nothing at all — proving `EffectChain::process`'s own sidechain
    /// resolution no longer `.clone()`s a fresh `Vec` per call, using a
    /// real allocation-counting global allocator (`super::super::
    /// alloc_tracking`, `#[cfg(test)]`-only) rather than trusting the
    /// code by inspection alone.
    #[test]
    fn sidechain_scratch_reuse_allocates_nothing_after_the_first_call() {
        let effect = LenRecordingEffect {
            last_sidechain_len: AtomicUsize::new(0),
        };
        let chain = chain_with_sidechain_slot(Box::new(effect), 7);
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };
        let source_signal = vec![0.25f32; 1024];
        let mut lookup = |id: u64, scratch: &mut Vec<f32>| -> bool {
            if id != 7 {
                return false;
            }
            if scratch.len() != source_signal.len() {
                scratch.resize(source_signal.len(), 0.0);
            }
            scratch.copy_from_slice(&source_signal);
            true
        };
        let mut scratch = Vec::new();

        // Warm-up call: `scratch` grows from empty to the real size —
        // allowed, expected, and deliberately excluded from the count
        // below (this is the exact one-time cost `track_scratch`'s own
        // resize-once pattern already accepts elsewhere).
        let mut buffer = vec![0.0f32; 1024];
        chain.process(
            &mut buffer,
            2,
            48_000,
            &transport,
            0,
            &mut scratch,
            &mut lookup,
        );

        let before = crate::alloc_tracking::thread_alloc_count();
        for _ in 0..50 {
            // Reused, not reallocated each iteration — same "the caller
            // owns a stable buffer across blocks" shape `track_scratch`
            // has in the real callback; reallocating `buffer` itself
            // here would contaminate the very count this test exists
            // to check.
            buffer.fill(0.0);
            chain.process(
                &mut buffer,
                2,
                48_000,
                &transport,
                0,
                &mut scratch,
                &mut lookup,
            );
        }
        let after = crate::alloc_tracking::thread_alloc_count();
        assert_eq!(before, after, "expected zero heap allocations across 50 repeated calls with a stable block size — the reused sidechain_scratch buffer should never need to grow again after the first call");
    }
}
