//! Track and instrument/plugin lifecycle: add/remove/reorder tracks,
//! load a CLAP/VST3 instrument or effect, change an instrument, and the
//! instrument-editor GUI lifecycle.

use crate::app_state::new_id;
use crate::app_state::{EditorFocus, StateOwner};
use crate::lock::LockIgnorePoison;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use crate::editor_window::EditorWindow;
use crate::missing_plugin::MissingPlugin;
use crate::names::make_unique_name;
use crate::plugin_source::{PluginSource, SavedPluginState};
use crate::project::pieces::PieceName;
use crate::{
    audio, clap_host, effects, parameters, project, AnyPluginInfo, InstrumentHandle,
    InstrumentKind, InstrumentSlot, RouteTarget, SlimphonicApp, Track, TrackKind,
};
#[cfg(test)]
mod editor_policy_tests;
#[cfg(test)]
mod hidden_editor_tests;
#[cfg(test)]
mod param_rescan_tests;
#[cfg(test)]
use crate::{ui, ClipRef, RouteEdge};
#[cfg(test)]
use eframe::egui;

/// Round-robin parameter polls per share (`poll_plugin_params`), one
/// share per `PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS`: the idle budget keeps
/// a 39-parameter EQ fully refreshed in about a quarter second; the
/// playing one keeps the GUI thread's time in third-party `get_value`
/// small, and a VST3 plugin's adoption still `try_lock`s its processor.
pub(crate) const PARAM_POLL_BUDGET_IDLE: usize = 8;
const PARAM_POLL_BUDGET_PLAYING: usize = 2;
/// The round-robin share runs on a clock, not per frame: the frame rate
/// follows the display (240 Hz on some laptops) and whatever repaints, so
/// per frame it asked an idle plugin for thousands of values a second.
pub(crate) const PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS: f64 = 0.05;
/// Reads per frame, across every instance, for plugins that reported
/// their own param changes: `get_value` is third-party code and Vital has
/// about 700 params. See `plugin_readouts::DirtyParamCursor`.
const PARAM_POLL_DIRTY_BUDGET: usize = 256;

/// One hosted CLAP instance as `poll_plugin_params` sees it.
struct ParamPollTarget {
    owner: ParamPollOwner,
    control_count: usize,
}

enum ParamPollOwner {
    Instrument {
        track_index: usize,
    },
    TrackEffect {
        track_index: usize,
        slot: Arc<effects::EffectSlot>,
    },
    MasterEffect {
        slot: Arc<effects::EffectSlot>,
    },
}

/// An effect chain, held through its owner's `Arc` (`effect_chain`), so
/// it can be edited while `self` is borrowed mutably.
pub(crate) enum EffectChainRef {
    Track(Arc<audio::TrackHandle>),
    TrackMidi(Arc<audio::TrackHandle>),
    Master(Arc<effects::EffectChain>),
}

impl EffectChainRef {
    /// The track that owns the chain; `None` for Master.
    pub(crate) fn track(&self) -> Option<&Arc<audio::TrackHandle>> {
        match self {
            EffectChainRef::Track(track) | EffectChainRef::TrackMidi(track) => Some(track),
            EffectChainRef::Master(_) => None,
        }
    }
}

impl std::ops::Deref for EffectChainRef {
    type Target = effects::EffectChain;

    fn deref(&self) -> &effects::EffectChain {
        match self {
            EffectChainRef::Track(track) => &track.effects,
            EffectChainRef::TrackMidi(track) => &track.midi_effects,
            EffectChainRef::Master(chain) => chain,
        }
    }
}

/// Saved parameter values back onto a loaded plugin's controls, by name:
/// what a plugin gets when no saved state restored it.
fn apply_saved_params(controls: &[effects::EffectControl], params: &[(String, f32)]) {
    for (name, value) in params {
        if let Some(control) = controls.iter().find(|c| c.has_name(name)) {
            control.value.set(*value);
        }
    }
}

/// After a project load, a control an Add or Multiply lane covers goes back to its saved
/// value: the plugin's state blob may hold a heard sample, and the saved parameter values
/// are the bases (`ParamMirror::resync` keeps the host value for such a control, but the
/// lanes were not known yet when the state loaded).
pub(crate) fn restore_adjusted_bases(
    controls: &[effects::EffectControl],
    params: &[(String, f32)],
) {
    for (name, value) in params {
        if let Some(control) = controls.iter().find(|c| c.has_name(name)) {
            if control.heard.lanes() & crate::atomic_value::LANE_ADJUST != 0 {
                control.value.set(*value);
            }
        }
    }
}

/// An editor window's own report that Escape was pressed in it. The window
/// is its own viewport with its own input, which the root window's
/// `update()` never sees, so it leaves the news in egui's shared memory
/// for `apply_editor_close_policy`.
pub(crate) struct EditorEscape;

impl EditorEscape {
    fn id() -> egui::Id {
        egui::Id::new("editor_escape_pressed")
    }

    /// Called from inside an editor window's viewport, last in its
    /// frame, so a widget that wants Escape (a text field, the Luthier
    /// canvas) has already taken it.
    /// Whether it reported one.
    pub(crate) fn report_if_pressed(ctx: &egui::Context) -> bool {
        let pressed =
            !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if pressed {
            ctx.data_mut(|d| d.insert_temp(Self::id(), true));
        }
        pressed
    }
}

/// How long a plugin GUI stays alive hidden (its editor closed) before
/// `SlimphonicApp::destroy_long_hidden_editors` destroys it: reopening
/// within this is an instant re-show, later a fresh GUI (0.2-1 s for Vital
/// and Surge XT, `destroyed_editor_live_recreates`).
pub(crate) const GUI_DESTROY_AFTER_HIDDEN_SECS: f64 = 60.0;

/// Plugins whose hidden GUI is never destroyed, as `PluginKey` strings
/// (`clap:<id>`, `vst3:<class id hex>`). Add one only for a plugin whose
/// GUI comes back broken after `destroy` and a fresh `create` (dead, black,
/// a crash), checked with `destroyed_editor_live_recreates`
/// (`SLIMPHONIC_LIVE_CLAP=<path>` for a CLAP), and say why beside it.
const KEEP_HIDDEN_EDITORS_ALIVE: &[&str] = &[];

/// Whether `source` is on the `keep_alive` list.
fn keeps_hidden_editor_alive(source: Option<&PluginSource>, keep_alive: &[&str]) -> bool {
    let Some(key) = source.and_then(|s| s.key()) else {
        return false;
    };
    let key = key.to_string();
    keep_alive.contains(&key.as_str())
}

/// Plugins that must render on the audio callback's own thread, never on a
/// graph worker, as `PluginKey` strings (`clap:<id>`, `vst3:<class id hex>`):
/// one that assumes a single audio thread or keeps thread-locals. Add one
/// only with a note on what breaks.
pub(crate) const KEEP_ON_ONE_CORE: &[&str] = &[];

/// Whether a plugin renders on the callback thread alone, as the Generic tab's
/// "Keep on one core" shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OneCore {
    /// The effective value: the built-in list's verdict or the user's check.
    pub kept: bool,
    /// On the built-in list, so unchecking cannot release it.
    pub listed: bool,
}

/// `source`'s "Keep on one core": on the `kept` list, or checked by the user in
/// `prefs`. `None` for a plugin with no key to save a choice under.
pub(crate) fn one_core_of(
    source: &PluginSource,
    kept: &[&str],
    prefs: &crate::plugin_prefs::PluginPrefs,
) -> Option<OneCore> {
    let key = source.key()?;
    let listed = kept.contains(&key.to_string().as_str());
    Some(OneCore {
        kept: listed || prefs.keeps_on_one_core(&key),
        listed,
    })
}

/// `source`'s "Crash protection (sandbox)" row: whether this instance `running` sandboxed.
/// `None` for a bundled plugin (never sandboxed) and for LADSPA, which has no key to store
/// the pref under.
pub(crate) fn sandbox_row_of(source: &PluginSource, running: bool) -> Option<bool> {
    source.key()?;
    (!crate::clap_host::is_bundled_plugin_path(source.path())).then_some(running)
}

/// Whether `source`'s Generic tab offers "Load preset file...": a plugin that takes a file
/// handed to it (`loads_files`) and is not bundled, whose own panel has a preset bar.
pub(crate) fn file_loading_row_of(source: &PluginSource, loads_files: bool) -> bool {
    loads_files && !crate::clap_host::is_bundled_plugin_path(source.path())
}

/// Whether `source` must stay on the callback thread.
fn is_kept_on_one_core(
    source: &PluginSource,
    kept: &[&str],
    prefs: &crate::plugin_prefs::PluginPrefs,
) -> bool {
    one_core_of(source, kept, prefs).is_some_and(|c| c.kept)
}

/// Whether the instrument or any insert of `track` must stay on the callback thread.
fn holds_kept_plugin(
    track: &Track,
    kept: &[&str],
    prefs: &crate::plugin_prefs::PluginPrefs,
) -> bool {
    track
        .slot
        .handle()
        .is_some_and(|h| is_kept_on_one_core(&h.source, kept, prefs))
        || track
            .track
            .effect_slots()
            .iter()
            .any(|slot| is_kept_on_one_core(&slot.source, kept, prefs))
}

/// Why `try_load_effect` gave no slot.
enum EffectLoadFailure {
    ChainFull,
    Failed(String),
}

/// What a caller of `load_restored_effect` wants: the open says both; an undo only values
/// without a usable state; a user's Retry neither.
#[derive(Clone, Copy, Default)]
pub(crate) struct LoadHow {
    pub values_over_state: bool,
    pub hold_in_safe_mode: bool,
}

/// What `load_restored_effect` met besides success.
pub(crate) enum EffectLoad {
    Loaded,
    StateRefused,
    /// A placeholder was made; why the plugin did not load.
    Failed(String),
}

/// The workers that ask for real-time: the mixer's need, and at least one
/// while a loaded plugin has a pool of its own (Threads Off included), so
/// its `exec` tasks never wait on a normal-priority thread.
fn wanted_realtime_for(need: usize, plugin_pool_users: usize) -> usize {
    if plugin_pool_users > 0 {
        need.max(1)
    } else {
        need
    }
}

impl SlimphonicApp {
    /// Once a frame: how many workers the mixer may use, and which tracks
    /// stay on the callback thread. The swap sites raise a track's flag
    /// before a kept plugin goes in (`keep_for_incoming`); this lowers it
    /// after the plugin is gone, and follows a "Keep on one core" check.
    pub(crate) fn push_graph_settings(&self, audio: &audio::AudioEngine) {
        let cap = self.graph_cap_now();
        audio.set_graph_cap(cap);
        self.push_wanted_realtime();
        self.push_keep_on_one_core();
        // Once a second while the graph may run: a file read, so not every frame.
        if cap > 0 && self.ui_time - self.perf.cpu_pressure_read_at.get() >= 1.0 {
            self.perf.cpu_pressure_read_at.set(self.ui_time);
            if let Some(percent) = crate::platform::pressure::cpu_some_avg10() {
                audio.set_cpu_pressure(percent);
            }
        }
    }

    /// Each track's callback-thread flag, from the built-in list and the user's checks.
    fn push_keep_on_one_core(&self) {
        for track in &self.tracks {
            let keep = holds_kept_plugin(track, KEEP_ON_ONE_CORE, &self.web_catalog.prefs);
            if track.track.process_on_caller() != keep {
                track.track.set_process_on_caller(keep);
            }
        }
    }

    /// The Threads setting as a worker cap: 0 when Off, else decision 8's
    /// cap from the cores, the live capture threads and the backend's busy threads.
    /// Auto builds the pool here, on the GUI thread, if no plugin did yet.
    fn graph_cap_now(&self) -> usize {
        if self.threads != crate::settings::Threads::Auto {
            return 0;
        }
        // A callback whose priority is not settled, or not real-time, would meet workers below
        // it: the graph stays serial until the workers can match it.
        if let Some(audio) = &self.audio {
            let (priority, _) = audio.follow_worker_priority(&self.perf.worker_priority_seen);
            if !priority.allows_graph() {
                return 0;
            }
        }
        let pool = crate::clap_host::global_thread_pool();
        let (cores, captures, backend_threads) = self.graph_inputs();
        audio::graph_cap(
            true,
            crate::thread_pool::pool_size_for(cores),
            cores,
            captures,
            backend_threads,
            pool.real_time_workers(),
        )
    }

    /// The cores, the live capture threads and the backend's busy threads the cap is made of.
    fn graph_inputs(&self) -> (usize, usize, usize) {
        let rt = crate::rt_priority::rt_status();
        (
            crate::platform::cpu::performance_cores(),
            rt.input_captures_total as usize,
            self.audio.as_ref().map_or(0, |a| a.backend_threads()),
        )
    }

    /// Tells the pool how many workers may ask for real-time: only the ones
    /// the mixer can use, so RealtimeKit's per-user allowance is not spent
    /// on the rest, and one while a loaded plugin has a pool of its own. A
    /// pool nobody built yet has nobody to tell, unless a plugin needs it.
    fn push_wanted_realtime(&self) {
        let plugin_pool_users = crate::clap_host::plugin_pool_users();
        let pool = if plugin_pool_users > 0 {
            Some(crate::clap_host::global_thread_pool())
        } else {
            crate::clap_host::global_thread_pool_if_built()
        };
        if let Some(pool) = pool {
            let (cores, captures, backend_threads) = self.graph_inputs();
            let need = audio::graph_need(
                self.threads == crate::settings::Threads::Auto,
                crate::thread_pool::pool_size_for(cores),
                cores,
                captures,
                backend_threads,
            );
            pool.set_wanted_realtime(wanted_realtime_for(need, plugin_pool_users));
        }
    }

    /// Before a swap that brings `incoming` into `track`: a kept plugin
    /// must never render a block on a worker, so the flag goes up first.
    pub(crate) fn keep_for_incoming(
        track: &audio::TrackHandle,
        incoming: &PluginSource,
        prefs: &crate::plugin_prefs::PluginPrefs,
    ) {
        if is_kept_on_one_core(incoming, KEEP_ON_ONE_CORE, prefs) {
            track.set_process_on_caller(true);
        }
    }

    /// Walks the plugin directories again (every format) and refreshes what the Browser lists, so a plugin copied
    /// in while the app runs shows up without a restart. Tracks already
    /// holding a plugin keep their loaded instance. The web catalogue's view of what is installed
    /// follows every rescan.
    pub(crate) fn rescan_plugins(&mut self) {
        for format in crate::plugin_format::current_formats() {
            (format.invalidate_scan)();
        }
        self.web_catalog.release_user_quarantine();
        let scan = self.web_catalog.scan_plugins();
        self.available_plugins = scan.plugins;
        self.unloadable_plugins = scan.unloadable;
        if let Some(notice) = self.web_catalog.set_scanned(&self.available_plugins) {
            self.status.info(notice);
        }
        self.retry_missing_found_by_scan();
    }

    /// The library path of every plugin a track or an effect chain (Master's too) has loaded,
    /// so the web catalogue can refuse to remove a file that is in use.
    pub(crate) fn plugin_paths_in_use(&self) -> Vec<PathBuf> {
        let chain_paths = |chain: &effects::EffectChain| -> Vec<PathBuf> {
            chain
                .snapshot()
                .iter()
                // A format the catalogue does not install (LADSPA) comes from the system.
                .filter(|slot| slot.source.format().spec().catalogue.is_some())
                .map(|slot| slot.source.path().to_path_buf())
                .collect()
        };
        let mut paths = Vec::new();
        for track in &self.tracks {
            if let Some(handle) = track.slot.handle() {
                paths.push(handle.source.path().to_path_buf());
            }
            for chain in track.track.effect_chains() {
                paths.extend(chain_paths(chain));
            }
        }
        if let Some(audio) = &self.audio {
            paths.extend(chain_paths(&audio.master_effects));
        }
        paths
    }

    /// Selects just this track, deselecting Master and every other track.
    pub(crate) fn select_track(&mut self, idx: usize) {
        if let Some(track) = self.tracks.get(idx) {
            self.selection = crate::Selection::single(track.id);
        }
    }

    /// The Up / Down keys: selects the track `delta` rows from the focus track (the first or
    /// last with none selected; at an end it stays), skipping Hidden rows, and has the Tracks
    /// pane scroll it into view.
    pub(crate) fn select_adjacent_track(&mut self, delta: isize) {
        let len = self.tracks.len() as isize;
        let focus = self.focus_track_idx();
        let start = focus.map_or(if delta > 0 { -1 } else { len }, |f| f as isize);
        let next = (1..=len)
            .map(|k| start + k * delta)
            .take_while(|j| (0..len).contains(j))
            .map(|j| j as usize)
            .find(|&j| {
                self.tracks_view
                    .track_layout
                    .row(j)
                    .is_none_or(|r| r.visible())
            });
        if let Some(idx) = next {
            self.click_track(idx, crate::track_selection::ClickMods::Plain);
            self.tracks_view.scroll_to_track = Some(self.tracks[idx].id);
        }
    }

    /// The Right / Left keys: one height step on the focus track and what the selection
    /// implies (`step_track_heights`); Right on a track folded ancestors hold unfolds the
    /// outermost of them instead.
    pub(crate) fn step_focus_track_height(&mut self, step: crate::track_layout::HeightStep) {
        let Some(id) = self.selection.focus() else {
            return;
        };
        if step == crate::track_layout::HeightStep::Larger {
            let folded = crate::track_hierarchy::ancestors(&self.tracks, id)
                .into_iter()
                .rev()
                .find(|a| self.tracks.iter().any(|t| t.id == *a && t.folded));
            if let Some(parent) = folded {
                self.toggle_fold(parent);
                return;
            }
        }
        let selected = self.selection.track_ids().to_vec();
        self.step_track_heights(&selected, id, step);
    }

    /// Makes `idx` the focus track, keeping the rest of the selection when
    /// it already belongs to it (a click on a clip, a mute button or an
    /// editor of one of several selected tracks).
    pub(crate) fn focus_track(&mut self, idx: usize) {
        if let Some(track) = self.tracks.get(idx) {
            self.selection = self.selection.focus_on(track.id);
        }
    }

    /// A height step on track `pressed` (a +/- button, or the second click
    /// on a Collapsed line with `selected` just that track): every track
    /// `track_layout::height_press` names takes its new state, one undo
    /// step. Returns whether anything changed.
    pub(crate) fn step_track_heights(
        &mut self,
        selected: &[u64],
        pressed: u64,
        step: crate::track_layout::HeightStep,
    ) -> bool {
        let changes = crate::track_layout::height_press(&self.tracks, selected, pressed, step);
        if changes.is_empty() {
            return false;
        }
        self.push_app_undo();
        for (id, state) in changes {
            if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
                track.height.state = state;
            }
        }
        self.refresh_track_layout();
        true
    }

    /// Brings every track's own height in line with the folds
    /// (`track_layout::fold_changes`): after a fold or unfold, and after
    /// any edit that moves tracks into or out of a Group or adds or removes
    /// a Linked Automation Track. No undo step of its own.
    pub(crate) fn sync_fold_heights(&mut self) {
        // A track left holding nothing has nothing to fold: unfold it, or
        // the next track dropped in (or linked) would vanish into it.
        let emptied: Vec<u64> = self
            .tracks
            .iter()
            .filter(|t| t.folded)
            .map(|t| t.id)
            .filter(|&id| crate::track_layout::fold_member_count(&self.tracks, id) == 0)
            .collect();
        for track in self.tracks.iter_mut().filter(|t| emptied.contains(&t.id)) {
            track.folded = false;
        }
        for change in crate::track_layout::fold_changes(&self.tracks) {
            if let Some(track) = self.tracks.iter_mut().find(|t| t.id == change.id) {
                track.height = change.height;
                track.height_before_fold = change.height_before_fold;
            }
        }
    }

    /// Track `id`'s disclosure triangle (plan 2.1, default 7): folds or
    /// unfolds it, one undo step. A Group folds its members, any other
    /// track its Linked Automation Tracks. A track with nothing to fold
    /// away doesn't change. Returns whether it did.
    pub(crate) fn toggle_fold(&mut self, id: u64) -> bool {
        let Some(idx) = self.tracks.iter().position(|t| t.id == id) else {
            return false;
        };
        if crate::track_layout::fold_member_count(&self.tracks, id) == 0 {
            return false;
        }
        self.push_app_undo();
        self.tracks[idx].folded = !self.tracks[idx].folded;
        self.sync_fold_heights();
        self.refresh_track_layout();
        true
    }

    /// Track `id`'s layer rows unfold or fold: view state, no undo step, never saved.
    pub(crate) fn toggle_layers(&mut self, id: u64) {
        if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
            track.view.layers_open = !track.view.layers_open;
            self.refresh_track_layout();
        }
    }

    /// Holds the layer rows while a button is down or a clip drag runs (`layers_held`).
    pub(crate) fn hold_layer_rows(&mut self, ctx: &egui::Context) {
        self.tracks_view.layers_held =
            ctx.input(|i| i.pointer.any_down()) || self.dragging.is_some();
    }

    /// Ctrl+0 (plan 2.5): every folded track unfolds and every track goes to
    /// Standard, one undo step; nothing (no undo step) when that is
    /// already so. Returns whether anything changed.
    pub(crate) fn reset_track_heights(&mut self) -> bool {
        if !crate::track_layout::differs_from_all_standard(&self.tracks) {
            return false;
        }
        self.push_app_undo();
        for track in &mut self.tracks {
            track.folded = false;
            track.height_before_fold = None;
            track.height.state = crate::track_layout::HeightState::Standard;
        }
        self.refresh_track_layout();
        true
    }

    /// A selecting click on track `idx` (its row, name, handle or empty
    /// lane), with Shift/Ctrl/Cmd applied. The tracks become what F2 /
    /// Ctrl+R and Delete act on, not a placement clicked before.
    pub(crate) fn click_track(&mut self, idx: usize, mods: crate::track_selection::ClickMods) {
        self.deselect_clips_and_section();
        if let Some(track) = self.tracks.get(idx) {
            // A Shift range runs through one stack: the song's rows or the reference strip.
            let order: Vec<u64> = self
                .tracks
                .iter()
                .filter(|t| t.kind.is_outside_mix() == track.kind.is_outside_mix())
                .map(|t| t.id)
                .collect();
            self.selection = self.selection.click(track.id, mods, &order);
        }
    }

    /// A right-click on track `idx`: see `Selection::right_click`.
    pub(crate) fn right_click_track(&mut self, idx: usize) {
        if let Some(track) = self.tracks.get(idx) {
            self.selection = self.selection.right_click(track.id);
        }
    }

    /// Every track's id, top to bottom.
    pub(crate) fn track_order(&self) -> Vec<u64> {
        self.tracks.iter().map(|t| t.id).collect()
    }

    /// The focus track's index: the last-clicked selected track, the one
    /// the MIDI and audio effects pane and live MIDI input follow.
    pub(crate) fn focus_track_idx(&self) -> Option<usize> {
        let id = self.selection.focus()?;
        self.tracks.iter().position(|t| t.id == id)
    }

    /// The live-event handles notes aimed at track `id` go to (`app_midi::note_sink`): itself
    /// for an Instrument track, every instrument below a Group (at most 16), the Group itself
    /// while its MIDI chain runs, none otherwise.
    pub(crate) fn note_sink_handles(&self, id: u64) -> Vec<Arc<crate::audio::TrackHandle>> {
        crate::app_midi::sink_handles(&self.tracks, id)
    }

    /// The table live notes are routed by (a MIDI keyboard, the computer
    /// keyboard), built once a frame. The pool is the focus track's MIDI
    /// destination (so only a track that takes MIDI clips gets live notes,
    /// and a Group plays as its clips do); a track with a claim is never in the pool and hears
    /// its claims only.
    pub(crate) fn live_routes(&self) -> crate::midi::routing::LiveRoutes {
        use crate::midi::routing::{Destination, LiveRoutes};
        let claiming = |id: u64| {
            self.tracks
                .iter()
                .any(|t| t.id == id && !t.midi_claims.is_empty())
        };
        let mut pool: Vec<Destination> = Vec::new();
        for lane in self.selection.focus().into_iter() {
            let is_group = self
                .tracks
                .iter()
                .any(|t| t.id == lane && t.kind == TrackKind::Group);
            let ids: Vec<u64> = crate::app_midi::note_sink(&self.tracks, lane)
                .into_iter()
                .filter(|&id| !claiming(id))
                .collect();
            let track_of = |id: u64| self.tracks.iter().find(|t| t.id == id);
            // One copy of a Group's fan-out is recorded, on the Group's lane;
            // the others only play, or the clip would get each note per child.
            // Never a frozen member's: it drops its live keys uncaptured.
            let carrier = ids
                .iter()
                .copied()
                .find(|&id| track_of(id).is_some_and(|t| !t.track.is_muted() && !t.is_frozen()));
            for id in ids {
                let Some(handle) = track_of(id).map(|t| &t.track) else {
                    continue;
                };
                if pool.iter().any(|d| Arc::ptr_eq(&d.handle, handle)) {
                    continue;
                }
                pool.push(match (is_group, Some(id) == carrier) {
                    (false, _) => Destination::recordable(handle.clone(), None),
                    (true, true) => Destination::recordable(handle.clone(), Some(lane)),
                    (true, false) => Destination::unrecorded(handle.clone()),
                });
            }
        }
        let mut claims = Vec::new();
        // Only a track that plays notes claims a device (an instrument's wrapper has the Claim
        // MIDI picker; a MIDI take track is claimed by its Bus).
        for track in self
            .tracks
            .iter()
            .filter(|t| t.kind.plays_notes() && t.hears_its_claims())
        {
            for claim in &track.midi_claims {
                if let Some(index) = self.midi.devices().present_index_of(&claim.device) {
                    claims.push((index, Destination::recordable(track.track.clone(), None)));
                }
            }
        }
        let mut links: Vec<(u16, u8, u8)> = self
            .links
            .iter()
            .filter(|l| l.active)
            .filter_map(|l| {
                let index = self.midi.devices().present_index_of(&l.device)?;
                Some((index, l.channel, l.cc))
            })
            .collect();
        links.sort_unstable();
        links.dedup();
        let mpe_devices = self
            .midi
            .devices()
            .inputs()
            .filter(|e| e.mpe && e.present)
            .map(|e| e.index)
            .collect();
        LiveRoutes {
            pool,
            claims,
            links,
            mpe_devices,
        }
    }

    /// The handles of the pool, for tests that only ask where the focus goes.
    #[cfg(test)]
    pub(crate) fn live_input_targets(&self) -> Vec<Arc<crate::audio::TrackHandle>> {
        self.live_routes()
            .pool
            .into_iter()
            .map(|d| d.handle)
            .collect()
    }

    /// A "Claim MIDI" check or uncheck, one undo step.
    pub(crate) fn apply_claim_action(&mut self, action: crate::midi::routing::ClaimAction) {
        let Some(idx) = self.tracks.iter().position(|t| t.id == action.track_id) else {
            return;
        };
        if action.on && self.refuse_if_frozen(idx) {
            return;
        }
        let mut claims = self.tracks[idx].midi_claims.clone();
        if !crate::midi::routing::set_claim(&mut claims, &action.device, action.on) {
            return;
        }
        self.as_one_undo_step(|app| app.tracks[idx].midi_claims = claims);
    }

    /// Reassign: every claim on the absent `from` moves to the present `to`,
    /// and the absent device is forgotten. One undo step.
    pub(crate) fn reassign_midi_device(
        &mut self,
        from: &crate::midi::DeviceId,
        to: &crate::midi::DeviceId,
    ) {
        self.as_one_undo_step(|app| {
            for track in &mut app.tracks {
                crate::midi::routing::rewrite_device(&mut track.midi_claims, from, to);
            }
        });
        if let Err(e) = self.midi.forget_device(from) {
            self.status
                .error(format!("Couldn't save the MIDI devices: {e}"));
        }
    }

    /// What a track-menu action on track `idx` applies to: the whole
    /// selection when `idx` is part of it, otherwise just `idx`. Indices,
    /// top to bottom.
    pub(crate) fn menu_targets(&self, idx: usize) -> Vec<usize> {
        let Some(track) = self.tracks.get(idx) else {
            return Vec::new();
        };
        if !self.selection.contains(track.id) {
            return vec![idx];
        }
        self.selected_track_indices()
    }

    /// The selected tracks' indices, top to bottom.
    pub(crate) fn selected_track_indices(&self) -> Vec<usize> {
        (0..self.tracks.len())
            .filter(|&i| self.selection.contains(self.tracks[i].id))
            .collect()
    }

    /// A track name unique among current tracks ("N", "N 1", "N 2", ...
    /// — the same scheme as MIDI clip naming).
    pub(crate) fn unique_instrument_name(&self, base: &str) -> String {
        self.unique_name_excluding(base, None)
    }

    /// `unique_instrument_name`, but track `exclude_idx`'s current name
    /// never counts as a collision (renaming in place).
    pub(crate) fn unique_name_excluding(&self, base: &str, exclude_idx: Option<usize>) -> String {
        let taken = |candidate: &str| {
            self.tracks
                .iter()
                .enumerate()
                .any(|(j, c)| Some(j) != exclude_idx && c.name == candidate)
        };
        make_unique_name(base, taken).unwrap_or_else(|| format!("{base} {}", self.tracks.len()))
    }

    /// Loads `source` as track `idx`'s instrument, replacing whatever it
    /// had (its editor and GUI torn down first). `saved_state` (a project
    /// open, an undone swap) restores the whole plugin in place of
    /// `params` when the plugin takes it; `params` are the fallback.
    /// `sample` is a sample to load after it (the project's own copy wins
    /// over any path inside the state) and the warnings its decode reports
    /// into (invalid samples played as silence). The track becomes an
    /// Instrument track.
    /// Never opens the editor (project open and undo must not pop one up);
    /// a user pick follows it with `open_editor_after_pick`. `None` if it
    /// failed to load (the status bar says why), else whether a given
    /// saved state was refused.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn load_instrument_onto_track(
        &mut self,
        idx: usize,
        source: &PluginSource,
        display_name: &str,
        params: &[(String, f32)],
        sample: Option<(&Path, &mut crate::load_safety::LoadWarnings)>,
        saved_state: Option<&SavedPluginState>,
    ) -> Option<bool> {
        let display_name = source.shown_name(display_name);
        match self.try_load_instrument_onto_track(
            idx,
            source,
            display_name,
            params,
            sample,
            saved_state,
        ) {
            Ok(refused) => Some(refused),
            Err(e) => {
                self.status
                    .error(format!("Failed to load {display_name}: {e}"));
                None
            }
        }
    }

    /// `load_instrument_onto_track`, the failure returned instead of said:
    /// a caller that must keep the slot (a project load, an undo) makes a
    /// `MissingPlugin` from it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_load_instrument_onto_track(
        &mut self,
        idx: usize,
        source: &PluginSource,
        display_name: &str,
        params: &[(String, f32)],
        sample: Option<(&Path, &mut crate::load_safety::LoadWarnings)>,
        saved_state: Option<&SavedPluginState>,
    ) -> Result<bool, String> {
        let display_name = source.shown_name(display_name);
        if self.save.safe_mode {
            self.save.safe_mode_kept += 1;
            return Err(crate::missing_plugin::SAFE_MODE_ERROR.to_string());
        }
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let sample_path = sample.as_ref().map(|(path, _)| path.to_path_buf());
        let buffer = sample.and_then(|(path, warnings)| {
            audio::load_audio_file_resampled_reporting(path, sample_rate, warnings).ok()
        });
        let (hosting, stream_block) = self.hosting_of(source);
        let loaded = crate::plugin_sandbox::instantiate_instrument(
            source,
            display_name,
            sample_rate,
            saved_state,
            buffer.as_deref(),
            hosting,
            stream_block,
        )?;
        crate::ui::seed_control_tapers(source.plugin_id(), true, &loaded.controls);
        // Over the blob too: an autosave while playing pairs fresh values with an older blob.
        apply_saved_params(&loaded.controls, params);
        let may_sleep = source
            .key()
            .is_none_or(|key| self.web_catalog.prefs.may_sleep(&key));
        let handle = Arc::new(InstrumentHandle {
            source: source.clone(),
            display_name: display_name.to_string(),
            controls: loaded.controls,
            sample_path: Mutex::new(sample_path),
        });
        let meter = self.time_sig();
        if let Some(track) = self.tracks.get_mut(idx) {
            if track.reset_editor_for_new_instrument() {
                self.any_gui_destroyed_at = Some(self.ui_time);
            }
            Self::keep_for_incoming(&track.track, source, &self.web_catalog.prefs);
            track
                .track
                .install_instrument(Some(loaded.plugin), loaded.native_gui, loaded.facts);
            track.track.instrument_readouts().set_may_sleep(may_sleep);
            track.slot = InstrumentSlot::Plugin(handle);
            crate::app_groovebox::sync_groovebox(track, meter);
        }
        // The new instance lists its own controls: lanes and links find their parameters by
        // identity again (an effect's twin is `swap_effect_slot`).
        self.resolve_targets();
        // Nothing saved to restore: a plugin the user just picked.
        if params.is_empty() && saved_state.is_none() {
            self.start_from_remembered_slicing(idx);
        }
        Ok(loaded.state_refused)
    }

    /// Opens the editor of an instrument the user just picked from a menu.
    /// Not for a Sample/Recording track, and not for the
    /// bundled Sampler at all: dropping a sample is about placing a sound,
    /// not tweaking knobs.
    pub(crate) fn open_editor_after_pick(&mut self, idx: usize) {
        let Some(track) = self.tracks.get(idx) else {
            return;
        };
        let is_sampler = track.slot.handle().is_some_and(|h| {
            crate::ui::BundledInstrumentKind::from_plugin_id(h.plugin_id())
                == Some(crate::ui::BundledInstrumentKind::Sampler)
        });
        if is_sampler
            || track.kind.supports_sample_clips()
            || matches!(track.slot, InstrumentSlot::Empty)
        {
            return;
        }
        self.open_editor_exclusively(idx);
    }

    /// Opens `idx`'s instrument editor (the one-open rule: `open_editor`).
    pub(crate) fn open_editor_exclusively(&mut self, idx: usize) {
        if let Some(track) = self.tracks.get(idx) {
            self.open_editor(EditorWindow::Instrument(track.id));
        }
    }

    /// Every effect slot, on any track's chains or Master's.
    pub(crate) fn all_effect_slots(&self) -> Vec<Arc<crate::effects::EffectSlot>> {
        let mut slots: Vec<_> = self
            .tracks
            .iter()
            .flat_map(|t| t.track.effect_slots())
            .collect();
        if let Some(audio) = &self.audio {
            slots.extend(audio.master_effects.snapshot());
        }
        slots
    }

    /// Whether slot `slot_id` sits on a track's MIDI effects chain, whose
    /// slots take no sidechain and no MIDI source.
    pub(crate) fn on_midi_effects_chain(&self, slot_id: u64) -> bool {
        self.tracks
            .iter()
            .any(|t| t.track.midi_effects.find(slot_id).is_some())
    }

    /// Frees the EQ panels' egui memory (heatmap texture included) for slots that left every
    /// chain by any path.
    pub(crate) fn forget_removed_eq_memory(&self, ctx: &egui::Context) {
        crate::ui::parametric_eq_ui::forget_removed_slots(ctx, || {
            self.all_effect_slots().iter().map(|s| s.id).collect()
        });
    }

    /// The editor window currently open, of any kind. The policy keeps it at
    /// one or none; it is derived from the windows' own flags, so nothing can
    /// drift from them.
    #[cfg(test)]
    pub(crate) fn open_editor_window(&self) -> Option<EditorWindow> {
        self.open_editor_windows().into_iter().next()
    }

    /// Every editor window whose flag is set (more than one only between a
    /// stray flag write and the next `open_editor`, or with pins).
    pub(crate) fn open_editor_windows(&self) -> Vec<EditorWindow> {
        let instruments = self
            .tracks
            .iter()
            .filter(|t| t.view.show_editor)
            .map(|t| EditorWindow::Instrument(t.id));
        let effects = self
            .all_effect_slots()
            .into_iter()
            .filter(|s| s.show_editor.load(Ordering::Relaxed))
            .map(|s| EditorWindow::Effect(s.id));
        let piano_rolls = self
            .midi_library
            .iter()
            .filter(|c| c.show_piano_roll)
            .map(|c| EditorWindow::PianoRoll(c.id));
        let automation = self
            .automation_library
            .iter()
            .filter(|c| c.show_editor)
            .map(|c| EditorWindow::Automation(c.id));
        let online = self.online().show.then_some(EditorWindow::OnlineLibraries);
        let buses = self
            .tracks
            .iter()
            .filter(|t| t.view.show_bus_window)
            .map(|t| EditorWindow::Bus(t.id));
        instruments
            .chain(buses)
            .chain(effects)
            .chain(piano_rolls)
            .chain(automation)
            .chain(online)
            .collect()
    }

    /// The one way an editor window opens (Browser pick, track name button,
    /// MIDI and audio effects slot, clip menu, double-click on a lane, ...): every
    /// other editor of any kind is closed first, and the one open stays open
    /// until another opens, Escape, or the user closes it. A plugin editor is
    /// only hidden, so it reopens as it was until `destroy_long_hidden_editors`
    /// frees it. (`WebInspector` is a placement key only: nothing to open.)
    pub(crate) fn open_editor(&mut self, which: EditorWindow) {
        // A held piece's window does not open, and the open one stays as it is.
        let piece = self.editor_piece(which);
        if piece.is_some_and(|piece| self.refuse_if_held(piece)) {
            return;
        }
        if let Some(notice) = self.frozen_editor_notice(which) {
            // A frozen track's plugin is not edited: a notice takes its place.
            self.close_editors_except(None);
            self.freeze.notice = Some(notice);
            return;
        }
        self.close_editors_except(Some(which));
        match which {
            EditorWindow::Instrument(id) => {
                if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
                    track.view.show_editor = true;
                }
                // Opening a synth leaves the Tracks pane: drop the clip cursor.
                self.loaded_clip = None;
            }
            EditorWindow::Effect(id) => {
                if let Some(slot) = self.all_effect_slots().iter().find(|s| s.id == id) {
                    slot.show_editor.store(true, Ordering::Relaxed);
                }
            }
            EditorWindow::PianoRoll(id) => {
                self.loaded_clip = None;
                if let Some(c) = self.midi_library.iter_mut().find(|c| c.id == id) {
                    c.show_piano_roll = true;
                    c.needs_scroll_reset = true;
                }
            }
            EditorWindow::Automation(id) => {
                self.loaded_clip = None;
                if let Some(c) = self.automation_library.iter_mut().find(|c| c.id == id) {
                    c.open_editor();
                }
            }
            EditorWindow::Bus(id) => {
                if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
                    track.view.show_bus_window = true;
                }
                self.loaded_clip = None;
            }
            EditorWindow::WebInspector(_) => {}
            EditorWindow::OnlineLibraries => self.online().shown(),
        }
        // Brought to the front even if already open (and behind the main window).
        if !matches!(which, EditorWindow::WebInspector(_)) {
            self.editor_focus = Some(EditorFocus::retry(which, self.ui_time));
        }
    }

    /// The piece whose holder decides whether `which` may be open: a Sound (an instrument's or
    /// a track effect's window), the Master, or a piano roll's or automation editor's clip. A
    /// tempo clip is Song data and its editor opens, greyed.
    pub(crate) fn editor_piece(&self, which: EditorWindow) -> Option<PieceName> {
        let clip = match which {
            EditorWindow::Instrument(id) => return Some(PieceName::Sound(id)),
            EditorWindow::Effect(id) => {
                let track = (self.tracks.iter()).find(|t| t.track.find_effect_slot(id).is_some());
                return Some(track.map_or(PieceName::Master, |t| PieceName::Sound(t.id)));
            }
            EditorWindow::PianoRoll(id) => crate::ClipRef::Midi(id),
            EditorWindow::Automation(id) => crate::ClipRef::Automation(id),
            _ => return None,
        };
        Some(self.clip_piece(clip)).filter(|piece| *piece != PieceName::Song)
    }

    /// Closes every open editor, pinned ones too, whose piece another installation now holds.
    /// Called right after the table of holders is rebuilt.
    pub(crate) fn close_held_editors(&mut self) {
        for window in self.open_editor_windows() {
            let held = self
                .editor_piece(window)
                .is_some_and(|piece| self.refuse_if_held(piece));
            if held {
                self.close_window(window);
            }
        }
    }

    /// The viewport of an open editor window; `None` once it is closed (or, for the
    /// `WebInspector` placement key, never).
    fn editor_viewport(&self, which: EditorWindow) -> Option<egui::ViewportId> {
        match which {
            EditorWindow::Instrument(id) => {
                let t = self
                    .tracks
                    .iter()
                    .find(|t| t.id == id && t.view.show_editor)?;
                Some(t.editor_viewport_id())
            }
            EditorWindow::Effect(id) => {
                let open = self
                    .all_effect_slots()
                    .iter()
                    .any(|s| s.id == id && s.show_editor.load(Ordering::Relaxed));
                open.then(|| crate::ui::effects_ui::effect_viewport_id(id))
            }
            EditorWindow::PianoRoll(id) => {
                let open = self
                    .midi_library
                    .iter()
                    .any(|c| c.id == id && c.show_piano_roll);
                open.then(|| crate::piano_roll_viewport_id(id))
            }
            EditorWindow::Automation(id) => {
                let open = self
                    .automation_library
                    .iter()
                    .any(|c| c.id == id && c.show_editor);
                open.then(|| crate::ui::automation_ui::automation_viewport_id(id))
            }
            EditorWindow::Bus(id) => {
                let open = self
                    .tracks
                    .iter()
                    .any(|t| t.id == id && t.view.show_bus_window);
                open.then(|| crate::ui::bus_window::bus_viewport(id))
            }
            EditorWindow::OnlineLibraries => self
                .online()
                .show
                .then(crate::ui::online_libraries_ui::window_viewport),
            EditorWindow::WebInspector(_) => None,
        }
    }

    /// Re-sends Focus to the window `open_editor` last opened until its retry window ends
    /// (one request can lose the race against the window manager mapping the window).
    /// Runs after every editor window has been drawn, so its viewport exists this frame.
    pub(crate) fn send_editor_focus(&mut self, ctx: &egui::Context) {
        let Some(focus) = self.editor_focus else {
            return;
        };
        match self.editor_viewport(focus.window) {
            Some(viewport) if self.ui_time < focus.until => {
                ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
            }
            _ => self.editor_focus = None,
        }
    }

    /// The one question every close path asks: may the app close `window` now? Not while the
    /// user pinned it, and not when it is the editor being opened (`keep`).
    fn editor_may_close(&self, window: EditorWindow, keep: Option<EditorWindow>) -> bool {
        keep != Some(window) && !self.editor_pins.is_pinned(window)
    }

    /// Closes whatever editor is open, of any kind, except pinned ones (a plugin editor is
    /// hidden, not destroyed; a piano roll closes through `close_piano_roll`, which also
    /// stops its clip play and discards a still-empty new clip). Escape, the clip editors,
    /// the tempo row and the Bus window all come through here and leave pinned windows open.
    pub(crate) fn close_editor(&mut self) {
        self.close_editors_except(None);
    }

    /// Closes every editor, pinned ones too, and forgets the pins: a project ends.
    pub(crate) fn close_all_editors(&mut self) {
        self.editor_pins.clear();
        self.close_editor();
    }

    /// Export, Freeze and Bake: every editor closes, pinned ones are parked and shown again,
    /// still pinned, once the run ends (`reopen_parked_editors`).
    pub(crate) fn close_editors_for_render(&mut self) {
        self.editor_pins.park();
        self.close_editor();
        // A render is the song's; the engine skips A/B in it and the button must not stay lit.
        self.set_ab(None);
    }

    /// Once a frame: shows again the pinned windows a render hid, when none runs and the
    /// Export dialog (still showing its result) is closed. A window of a track that is now
    /// frozen stays closed: its pin is dropped, and opening it would pop the freeze notice.
    fn reopen_parked_editors(&mut self) {
        let waiting = self.freeze.is_running() || self.export_dialog.is_some();
        if waiting {
            return;
        }
        for window in self.editor_pins.take_parked() {
            if let EditorWindow::Instrument(id) = window {
                if self.tracks.iter().any(|t| t.id == id && t.frozen.is_some()) {
                    continue;
                }
            }
            self.editor_pins.set(window, true);
            self.open_editor(window);
        }
    }

    fn close_editors_except(&mut self, keep: Option<EditorWindow>) {
        self.freeze.notice = None;
        for window in self.open_editor_windows() {
            if self.editor_may_close(window, keep) {
                self.close_window(window);
            }
        }
    }

    /// Closes the one open window `window`: a plugin editor is hidden, not destroyed, and a
    /// typed name is committed first; a piano roll closes through `close_piano_roll`.
    fn close_window(&mut self, window: EditorWindow) {
        let now = self.ui_time;
        match window {
            EditorWindow::Instrument(id) => {
                self.commit_typed_name(window);
                if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
                    track.hide_editor(now);
                }
            }
            EditorWindow::Bus(id) => {
                if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
                    track.view.show_bus_window = false;
                }
            }
            EditorWindow::Effect(id) => {
                if let Some(slot) = self.all_effect_slots().iter().find(|s| s.id == id) {
                    slot.hide_editor(now);
                }
            }
            EditorWindow::PianoRoll(id) => self.close_piano_roll(id),
            EditorWindow::Automation(id) => self.close_automation_editor(id),
            EditorWindow::OnlineLibraries => self.online().hide(now),
            EditorWindow::WebInspector(_) => {}
        }
    }

    /// Renames what `window` edits to `typed`, a name its Name field let go of (Enter, a
    /// click elsewhere, the window closing), as one undo step through that kind's rename: a
    /// MIDI clip (piano roll, Schrittmacher), an automation clip (its editor, the
    /// LFO-macher) or a Groovebox's baked-clip name. Blank or unchanged renames nothing.
    pub(crate) fn commit_editor_name(&mut self, window: EditorWindow, typed: &str) {
        let typed = typed.trim();
        let current = match window {
            EditorWindow::PianoRoll(id) => self
                .midi_library
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.as_str()),
            EditorWindow::Automation(id) => self
                .automation_library
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.as_str()),
            EditorWindow::Instrument(id) => self
                .tracks
                .iter()
                .find(|t| t.id == id)
                .and_then(|t| Some(t.groovebox.as_ref()?.shown_name(&t.name))),
            _ => None,
        };
        if current.is_none_or(|name| typed.is_empty() || typed == name) {
            return;
        }
        let renamed = match window {
            EditorWindow::PianoRoll(id) => self.rename_midi_clip(id, typed),
            EditorWindow::Automation(id) => self.rename_automation_clip(id, typed),
            EditorWindow::Instrument(id) => {
                self.rename_groovebox(id, typed);
                Ok(())
            }
            _ => Ok(()),
        };
        if renamed.is_err() {
            self.status
                .warn(format!("\"{typed}\" cannot be a clip name."));
        }
    }

    /// Commits what `window`'s Name field still holds typed: every editor close goes
    /// through here before the window is gone (`close_piano_roll`, `close_automation_editor`,
    /// the one-editor policy, an instrument window's close button).
    pub(crate) fn commit_typed_name(&mut self, window: EditorWindow) {
        if let Some(typed) = self.renames.typed_names.take(window) {
            self.commit_editor_name(window, &typed);
        }
    }

    /// Whether this frame's root-window input asks the open editor to close:
    /// Escape, unless a text field has the keyboard, where it cancels the
    /// edit. (Escape in an editor window is reported by the window itself,
    /// `EditorEscape`. No click and no focus change ever closes an editor.)
    pub(crate) fn editor_close_requests(&self, ctx: &egui::Context) -> bool {
        !ctx.egui_wants_keyboard_input()
            && ctx.input(|i| i.focused && i.key_pressed(egui::Key::Escape))
    }

    /// Run once per frame after every window drew: applies
    /// `editor_close_requests` and an Escape an editor window reported.
    pub(crate) fn apply_editor_close_policy(&mut self, ctx: &egui::Context, close: bool) {
        let escaped_in_editor = ctx.data_mut(|d| d.remove_temp::<bool>(EditorEscape::id()));
        if close || escaped_in_editor.unwrap_or(false) {
            self.close_editor();
        }
        self.reopen_parked_editors();
        // A pin ends with its window, whoever closed it (a deleted slot, a window's own X).
        if self.editor_pins.any() {
            let open = self.open_editor_windows();
            self.editor_pins.retain_open(|w| open.contains(&w));
        }
    }

    /// Once a frame: destroys one plugin GUI that has been hidden, its
    /// window closed, for `GUI_DESTROY_AFTER_HIDDEN_SECS`, so a plugin
    /// nobody looks at stops drawing (Vital keeps about a fifth of a core
    /// busy behind a hidden editor). Through the real teardown
    /// (`Track::close_editor`, `EffectSlot::close_editor`); the next open
    /// rebuilds it through the fresh embed, after the recreate cooldown
    /// this starts (`any_gui_destroyed_at`). At most one per call, so
    /// several clocks running out together don't tear down back to back.
    /// Main thread only, so a playing instrument plays on. Waits (does not
    /// destroy) while an app drag is in flight, while the plugin's own
    /// window is open, and for a plugin in `KEEP_HIDDEN_EDITORS_ALIVE`.
    pub(crate) fn destroy_long_hidden_editors(&mut self, now: f64) {
        self.destroy_long_hidden_editors_except(now, KEEP_HIDDEN_EDITORS_ALIVE);
    }

    /// `destroy_long_hidden_editors` with the opt-out list as an argument.
    fn destroy_long_hidden_editors_except(&mut self, now: f64, keep_alive: &[&str]) {
        // A drag may end on an editor (a sample onto a Drum Kit pad, any
        // instrument's window): leave every window as it is meanwhile.
        if self.dragging.is_some() {
            return;
        }
        let overdue = |since: Option<f64>| {
            since.is_some_and(|hidden_at| now - hidden_at >= GUI_DESTROY_AFTER_HIDDEN_SECS)
        };
        let may_destroy = |source: Option<&PluginSource>,
                           gui: &mut dyn crate::plugin_gui::NativeGui| {
            !gui.external_window_visible() && !keeps_hidden_editor_alive(source, keep_alive)
        };
        for track in &mut self.tracks {
            // The Generic tab hides the GUI too, but the open wrapper still
            // asks it for its size every frame, which would recreate it.
            if track.view.show_editor || !overdue(track.view.gui_hidden_since) {
                continue;
            }
            let source = track.slot.handle().map(|h| &h.source);
            let allowed = track
                .track
                .with_native_gui_mut(|gui| may_destroy(source, gui))
                .unwrap_or(true);
            if allowed {
                track.close_editor();
                self.any_gui_destroyed_at = Some(now);
                return;
            }
        }
        for slot in self.all_effect_slots() {
            if slot.show_editor.load(Ordering::Relaxed)
                || !overdue(*slot.gui_hidden_since.lock_ignore_poison())
            {
                continue;
            }
            let allowed = slot
                .with_native_gui_mut(|gui| may_destroy(Some(&slot.source), gui))
                .unwrap_or(true);
            if allowed {
                slot.close_editor();
                self.any_gui_destroyed_at = Some(now);
                return;
            }
        }
    }

    /// Instantiates `plugin` and appends it to `chain` (a track's or
    /// Master's), up to `MAX_CHAIN_LEN`. A failure becomes a status
    /// message.
    pub(crate) fn add_effect_to_chain(
        &mut self,
        chain: &effects::EffectChain,
        plugin: &AnyPluginInfo,
    ) {
        self.add_effect_to_chain_at(chain, plugin, None);
    }

    /// `add_effect_to_chain`, inserting the new slot before position `at`
    /// (clamped to the chain's length; `None` appends), as one app undo
    /// step: the checkpoint is pushed only once it loaded, so a plugin that
    /// fails leaves the undo and redo stacks alone. Every reference to a slot (automation
    /// targets, the selection, editor windows, sidechain sources) names it
    /// by its stable `EffectSlot::id`, so the slots after it moving up one
    /// position retargets nothing; only the project file stores positions,
    /// and it computes them at save time.
    pub(crate) fn add_effect_to_chain_at(
        &mut self,
        chain: &effects::EffectChain,
        plugin: &AnyPluginInfo,
        at: Option<usize>,
    ) -> Option<u64> {
        if let Some(reason) = self
            .track_of_chain(chain)
            .and_then(|t| t.no_effects_reason())
        {
            self.status.warn(reason.to_string());
            return None;
        }
        let checkpoint = self.snapshot_tracks();
        let (slot, _) = self.load_effect(chain, &plugin.source(), plugin.name(), None, at)?;
        // Only a fresh insert starts from the song's key: paste, duplicate, undo and a project
        // load restore a slot's own notes through `load_effect`. Written before the checkpoint
        // is pushed, so it belongs to the insert's own step and the redo restores it.
        if slot.source.plugin_id() == Some(crate::BUNDLED_ZUIVER_ID) {
            if let Some(notes) = crate::effects::find_control(&slot.controls, "Notes") {
                let mask = self.key.1.steps(self.key.0).pitch_class_mask();
                notes.value.set(f32::from(mask));
            }
        }
        self.push_app_undo_snapshot(checkpoint);
        Some(slot.id)
    }

    /// `add_effect_to_chain_at` by source, restoring `saved_state` if given
    /// (`instantiate_effect`): the new slot and whether that state was
    /// refused, or `None` if the chain is full or the plugin failed to load
    /// (both a status message).
    pub(crate) fn load_effect(
        &mut self,
        chain: &effects::EffectChain,
        source: &PluginSource,
        display_name: &str,
        saved_state: Option<&SavedPluginState>,
        at: Option<usize>,
    ) -> Option<(Arc<effects::EffectSlot>, bool)> {
        let display_name = source.shown_name(display_name);
        match self.try_load_effect(chain, source, display_name, saved_state, at) {
            Ok(loaded) => Some(loaded),
            Err(EffectLoadFailure::ChainFull) => None,
            Err(EffectLoadFailure::Failed(e)) => {
                self.status
                    .error(format!("Failed to load {display_name}: {e}"));
                None
            }
        }
    }

    /// `load_effect`, a plugin that fails to load returned instead of said
    /// (a full chain is still a status message).
    fn try_load_effect(
        &mut self,
        chain: &effects::EffectChain,
        source: &PluginSource,
        display_name: &str,
        saved_state: Option<&SavedPluginState>,
        at: Option<usize>,
    ) -> Result<(Arc<effects::EffectSlot>, bool), EffectLoadFailure> {
        let display_name = source.shown_name(display_name);
        if chain.snapshot().len() >= effects::MAX_CHAIN_LEN {
            self.status.warn(format!(
                "Effect chain is full (max {}).",
                effects::MAX_CHAIN_LEN
            ));
            return Err(EffectLoadFailure::ChainFull);
        }
        let (slot, state_refused) = self
            .instantiate_effect_slot(source, display_name, saved_state, chain.role())
            .map_err(EffectLoadFailure::Failed)?;
        if let Some(track) = self.track_of_chain(chain) {
            Self::keep_for_incoming(&track.track, source, &self.web_catalog.prefs);
        }
        chain.edit(|slots| {
            let at = at.map_or(slots.len(), |at| at.min(slots.len()));
            slots.insert(at, slot.clone());
        });
        Ok((slot, state_refused))
    }

    /// The track one of whose chains `chain` is; `None` for Master's.
    fn track_of_chain(&self, chain: &effects::EffectChain) -> Option<&Track> {
        self.tracks.iter().find(|t| {
            t.track
                .effect_chains()
                .into_iter()
                .any(|c| std::ptr::eq(c, chain))
        })
    }

    /// Where `source` runs (`plugin_sandbox::hosting_for`, by the user's pref), and the
    /// stream's block size, which a sandboxed plugin's pipeline delay starts at.
    fn hosting_of(&self, source: &PluginSource) -> (crate::plugin_sandbox::Hosting, Option<u32>) {
        let hosting = crate::plugin_sandbox::hosting_for(
            source,
            &self.web_catalog.prefs,
            crate::plugin_sandbox::Policy::Normal,
        );
        let stream_block = self
            .audio
            .as_ref()
            .and_then(|a| a.buffer_size_frames.or(a.observed_buffer_frames()));
        (hosting, stream_block)
    }

    /// A new slot for `source`, in no chain yet, loaded as `role` (that of
    /// the chain it is for), restoring `saved_state` if given: the slot and
    /// whether that state was refused, or why the plugin failed to load.
    pub(crate) fn instantiate_effect_slot(
        &mut self,
        source: &PluginSource,
        display_name: &str,
        saved_state: Option<&SavedPluginState>,
        role: effects::EffectRole,
    ) -> Result<(Arc<effects::EffectSlot>, bool), String> {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let (hosting, stream_block) = self.hosting_of(source);
        let loaded = crate::plugin_sandbox::instantiate_effect(
            source,
            display_name,
            sample_rate,
            saved_state,
            role,
            hosting,
            stream_block,
        )?;
        crate::ui::seed_control_tapers(source.plugin_id(), false, &loaded.controls);
        let kind = source.bundled_kind();
        let spectrum_tap = kind
            .and_then(effects::BundledEffectKind::spectrum_tap_layout)
            .map(effects::SpectrumTap::new);
        // Instantiated here, outside any lock; a chain's `edit` only swaps.
        let slot = effects::EffectSlot::from_parts(
            source.shown_name(display_name).to_string(),
            source.clone(),
            loaded.controls,
            loaded.plugin,
            loaded.native_gui,
            loaded.facts,
            spectrum_tap,
        );
        // Before the slot can be published, so the audio half never sleeps a plugin the
        // user keeps awake. A MIDI effect's audio is always quiet and the notes it sends are
        // not counted, so it is never put to sleep: an arpeggiator keeps stepping.
        let may_sleep = role == effects::EffectRole::Audio
            && source
                .key()
                .is_none_or(|key| self.web_catalog.prefs.may_sleep(&key));
        slot.readouts.set_may_sleep(may_sleep);
        Ok((slot, loaded.state_refused))
    }

    /// The wrapper's "Reload plugin" for effect slot `slot_id` of chain `chain_id`: its state
    /// is saved, a new instance made with it under the same slot id (automation, links and
    /// the editor window find it as before) and swapped in; the old instance goes after the
    /// swap. Not an undo step.
    pub(crate) fn reload_effect(&mut self, chain_id: crate::EffectChainId, slot_id: u64) {
        let Some(chain) = self.effect_chain(chain_id) else {
            return;
        };
        let Some(old) = chain.snapshot().into_iter().find(|s| s.id == slot_id) else {
            return;
        };
        let saved = self.capture_effect(&old);
        let restored = crate::app_undo::RestoredEffect {
            id: old.id,
            source: old.source.clone(),
            display_name: old.display_name.clone(),
            bypassed: old.is_bypassed(),
            sidechain_source: old.chosen(effects::SlotInput::Sidechain),
            midi_source: old.chosen(effects::SlotInput::Midi),
            follows: old.follows_reference(),
            params: saved.params,
            state: saved.state,
            missing: None,
        };
        let editor_was_open = old.show_editor.load(Ordering::Relaxed);
        // The plugin's GUI goes before its companion window and before the instance.
        if old.embedded_gui.lock_ignore_poison().is_some() {
            self.any_gui_destroyed_at = Some(self.ui_time);
        }
        old.close_editor();
        let new = match self.rebuild_effect_slot(&restored, chain.role(), false) {
            Ok((new, refused)) => {
                if refused {
                    self.warn_state_refused(&restored.display_name);
                }
                new
            }
            Err(e) => {
                // The old instance stays; its editor comes back as it was.
                self.status
                    .error(format!("Failed to load {}: {e}", restored.display_name));
                old.show_editor.store(editor_was_open, Ordering::Relaxed);
                return;
            }
        };
        self.swap_effect_slot(chain_id, &old, new.clone());
        new.show_editor.store(editor_was_open, Ordering::Relaxed);
        self.status.info(format!("Reloaded {}", old.display_name));
    }

    /// The wrapper's "Reload plugin" for the instrument of track `track_id`: its state is
    /// saved and loaded into a new instance on the same track; the editor stays open.
    pub(crate) fn reload_instrument(&mut self, track_id: u64) {
        let Some(idx) = self.tracks.iter().position(|t| t.id == track_id) else {
            return;
        };
        let track = &self.tracks[idx];
        let InstrumentSlot::Plugin(handle) = &track.slot else {
            return;
        };
        let heartbeat = self.audio.as_ref().map(|a| a.heartbeat_counter());
        let state = track.track.save_instrument_state(heartbeat);
        let params: Vec<(String, f32)> = handle
            .controls
            .iter()
            .map(|ctl| (ctl.name().to_string(), ctl.value.get()))
            .collect();
        let source = handle.source.clone();
        let display_name = handle.display_name.clone();
        let sample_path = handle.sample_path.lock_ignore_poison().clone();
        let (editor_was_open, tab) = (track.view.show_editor, track.view.wrapper_tab);
        // Its first load already reported the sample's warnings.
        let mut ignored = crate::load_safety::LoadWarnings::default();
        let refused = self.load_instrument_onto_track(
            idx,
            &source,
            &display_name,
            &params,
            sample_path.as_deref().map(|p| (p, &mut ignored)),
            state.as_ref(),
        );
        let Some(refused) = refused else {
            return;
        };
        let track = &mut self.tracks[idx];
        track.view.wrapper_tab = tab;
        track.view.show_editor = editor_was_open;
        if refused {
            self.status.warn(format!(
                "{display_name} refused its saved state; loaded its saved parameter values."
            ));
        } else {
            self.status.info(format!("Reloaded {display_name}"));
        }
    }

    /// The effect chain `id` names, if that track (or, for Master, a
    /// stream) exists.
    pub(crate) fn effect_chain(&self, id: crate::EffectChainId) -> Option<EffectChainRef> {
        match id {
            crate::EffectChainId::Master => self
                .audio
                .as_ref()
                .map(|a| EffectChainRef::Master(a.master_effects.clone())),
            crate::EffectChainId::Track(track) => self
                .tracks
                .iter()
                .find(|t| t.id == track)
                .map(|t| EffectChainRef::Track(t.track.clone())),
            crate::EffectChainId::TrackMidi(track) => self
                .tracks
                .iter()
                .find(|t| t.id == track)
                .map(|t| EffectChainRef::TrackMidi(t.track.clone())),
        }
    }

    /// Removes slot `slot_id` from chain `chain` as one app undo step: its
    /// whole plugin state goes on that step (`stash_outgoing_effect`), so
    /// undo brings the same slot back as it was. Its editor closes first,
    /// and the controller links on it go; lane targets on it stay and read "removed".
    pub(crate) fn remove_effect(&mut self, chain_id: crate::EffectChainId, slot_id: u64) {
        let Some(chain) = self.effect_chain(chain_id) else {
            return;
        };
        let Some(slot) = chain.snapshot().into_iter().find(|s| s.id == slot_id) else {
            return;
        };
        self.push_app_undo();
        self.stash_outgoing_effect(chain_id, &slot);
        // Torn down explicitly before the last `Arc` drops, so the drop and
        // the viewport loop's teardown don't land in the same tick.
        if slot.embedded_gui.lock_ignore_poison().is_some() {
            self.any_gui_destroyed_at = Some(self.ui_time);
        }
        slot.close_editor();
        // Dropped here, after `edit` released every lock: the plugin's
        // teardown never runs under the audio thread's.
        let removed = chain.edit(|slots| {
            let at = slots.iter().position(|s| s.id == slot_id)?;
            Some(slots.remove(at))
        });
        drop(removed);
        drop(slot);
        let owner = chain_id.slot_owner(slot_id);
        self.drop_links_aimed_at(|o| o == owner);
    }

    /// Brings back an effect slot an undo or redo restores: the same
    /// plugin under the same `EffectSlot::id` (so automation targets,
    /// editor windows and their placements find it), with its whole saved
    /// state (else its saved parameter values; `values_over_state` writes them over it too),
    /// bypass and sources; whether the plugin refused the state, or why it does not load.
    pub(crate) fn rebuild_effect_slot(
        &mut self,
        restored: &crate::app_undo::RestoredEffect,
        role: effects::EffectRole,
        values_over_state: bool,
    ) -> Result<(Arc<effects::EffectSlot>, bool), String> {
        let (mut slot, state_refused) = self.instantiate_effect_slot(
            &restored.source,
            &restored.display_name,
            restored.state.as_ref(),
            role,
        )?;
        // A crashed sandboxed plugin's values are newer than its last good state: an undo
        // leaves them out when the state loads.
        if values_over_state || restored.state.is_none() || state_refused {
            apply_saved_params(&slot.controls, &restored.params);
        }
        // Captured params may say "follow the sidechain"; the publish sets it when a source
        // comes into effect.
        slot.follow_sidechain(false);
        // After the state, which may hold the plugin's own bypass param:
        // both were saved together, so they agree.
        Self::carry_over_slot_settings(&mut slot, restored);
        Ok((slot, state_refused))
    }

    /// The one loader of a saved effect slot, for an open and an undo: always a slot (a
    /// placeholder if the plugin does not load or `how` holds it back in safe mode) and what
    /// happened, for the caller to say.
    pub(crate) fn load_restored_effect(
        &mut self,
        chain: &effects::EffectChain,
        restored: &crate::app_undo::RestoredEffect,
        how: LoadHow,
    ) -> (Arc<effects::EffectSlot>, EffectLoad) {
        if let Some(missing) = restored.missing.clone() {
            let mut slot = Self::missing_effect_slot(missing);
            Self::carry_over_slot_settings(&mut slot, restored);
            return (slot, EffectLoad::Loaded);
        }
        let attempt = if how.hold_in_safe_mode && self.save.safe_mode {
            self.save.safe_mode_kept += 1;
            Err(crate::missing_plugin::SAFE_MODE_ERROR.to_string())
        } else {
            self.rebuild_effect_slot(restored, chain.role(), how.values_over_state)
        };
        match attempt {
            Ok((slot, refused)) => {
                let (source, prefs) = (&restored.source, &self.web_catalog.prefs);
                if let Some(track) = self.track_of_chain(chain) {
                    Self::keep_for_incoming(&track.track, source, prefs);
                }
                let load = if refused {
                    EffectLoad::StateRefused
                } else {
                    EffectLoad::Loaded
                };
                (slot, load)
            }
            Err(e) => {
                let missing = MissingPlugin::failed(
                    &restored.source,
                    restored.source.shown_name(&restored.display_name),
                    crate::app_undo::RemovedEffect {
                        params: restored.params.clone(),
                        state: restored.state.clone(),
                    },
                    e.clone(),
                );
                let mut slot = Self::missing_effect_slot(Arc::new(missing));
                Self::carry_over_slot_settings(&mut slot, restored);
                (slot, EffectLoad::Failed(e))
            }
        }
    }

    /// `load_restored_effect` for an undo, redo or Retry: a Status line says what happened.
    pub(crate) fn restore_effect_slot(
        &mut self,
        chain: &effects::EffectChain,
        restored: &crate::app_undo::RestoredEffect,
        how: LoadHow,
    ) -> Arc<effects::EffectSlot> {
        let (slot, load) = self.load_restored_effect(chain, restored, how);
        match load {
            EffectLoad::Loaded => {}
            EffectLoad::StateRefused => self.warn_state_refused(&restored.display_name),
            EffectLoad::Failed(e) => self
                .status
                .error(format!("Failed to load {}: {e}", restored.display_name)),
        }
        slot
    }

    pub(crate) fn warn_state_refused(&mut self, name: &str) {
        self.status.warn(format!(
            "{name} refused its saved state; loaded its saved parameter values."
        ));
    }

    /// `restored`'s id, bypass and sidechain and MIDI sources on a new slot.
    fn carry_over_slot_settings(
        slot: &mut Arc<effects::EffectSlot>,
        restored: &crate::app_undo::RestoredEffect,
    ) {
        effects::EffectSlot::reuse_id(slot, restored.id);
        slot.set_bypassed(restored.bypassed);
        slot.set_source(effects::SlotInput::Sidechain, restored.sidechain_source);
        slot.set_source(effects::SlotInput::Midi, restored.midi_source);
        slot.set_follows_reference(restored.follows);
    }

    /// A pass-through slot standing in for `plugin`.
    pub(crate) fn missing_effect_slot(plugin: Arc<MissingPlugin>) -> Arc<effects::EffectSlot> {
        effects::EffectSlot::new_missing(plugin)
    }

    /// `add_effect_to_chain` on the current selection (Master or the
    /// selected track), on its chain of `plugin`'s kind: a MIDI effect joins the track's
    /// MIDI effects (Master has none), an audio effect its audio chain; an instrument
    /// nothing.
    pub(crate) fn add_effect_to_current_chain(&mut self, plugin: &AnyPluginInfo) {
        let Some(role) =
            crate::app_effect_move::effect_role_of(self.web_catalog.prefs.kind_of(plugin))
        else {
            return;
        };
        if self.selection.is_master() {
            if self.refuse_wrong_block(crate::EffectChainId::Master, role)
                || self.refuse_if_held(crate::EffectChainId::Master.piece())
            {
                return;
            }
            match self.audio.as_ref().map(|a| a.master_effects.clone()) {
                Some(chain) => self.add_effect_to_chain(&chain, plugin),
                None => self.status.warn("No audio device — effects unavailable."),
            }
        } else if let Some((id, track)) = self
            .focus_track_idx()
            .and_then(|i| self.tracks.get(i))
            .map(|c| (c.id, c.track.clone()))
        {
            let chain_id = crate::EffectChainId::track(id, role);
            if !self.refuse_wrong_block(chain_id, role) && !self.refuse_if_held(chain_id.piece()) {
                self.add_effect_to_chain(track.effect_chain(role), plugin);
            }
        } else {
            self.status.warn("Select a track or Master first.");
        }
    }

    /// Reconstructs one saved effect slot through `load_effect`, so both
    /// paths share the chain-length guard, tap opt-in and source tagging. A
    /// missing plugin is a status message, not a failed project load.
    /// `project_dir` resolves the slot's own `state_path`, if any; a saved
    /// state the plugin refuses is one of the load's `warnings`. The slot takes `id`, its saved one.
    pub(crate) fn load_effect_onto_chain(
        &mut self,
        chain: &effects::EffectChain,
        data: &project::EffectSlotData,
        id: u64,
        project_dir: &Path,
        warnings: &mut crate::load_safety::LoadWarnings,
    ) -> Option<Arc<effects::EffectSlot>> {
        let plugin = &data.plugin;
        let source = crate::app_project_io::source_from_data(&plugin.source);
        let saved_state = crate::app_project_io::read_saved_state(
            project_dir,
            &source,
            plugin.state_path.as_deref(),
            &format!("effect {}", plugin.display_name),
            warnings,
        );
        // A state path that was refused or unread is not kept for a Model autosave, unless
        // the plugin is missing: its saved state is all of it.
        let had_state = saved_state.is_some();
        if chain.snapshot().len() >= effects::MAX_CHAIN_LEN {
            self.status.warn(format!(
                "Effect chain is full (max {}).",
                effects::MAX_CHAIN_LEN
            ));
            return None;
        }
        // No source until the project load links one: saved params or a state could say
        // otherwise, leaving a plugin that follows the choice (the Compressor) detecting a
        // silent sidechain.
        let restored = crate::app_undo::RestoredEffect {
            id,
            source: source.clone(),
            display_name: plugin.display_name.clone(),
            bypassed: data.bypassed,
            sidechain_source: None,
            midi_source: None,
            follows: None,
            params: plugin.params.clone(),
            state: saved_state,
            missing: None,
        };
        let (slot, load) = self.load_restored_effect(
            chain,
            &restored,
            LoadHow {
                values_over_state: true,
                hold_in_safe_mode: true,
            },
        );
        // A placeholder is kept in its place, so the project saves it back and the
        // automation and links aimed at it find it.
        chain.edit(|slots| slots.push(slot.clone()));
        match load {
            EffectLoad::Loaded => {}
            EffectLoad::StateRefused => warnings.push(format!(
                "effect {}: refused its saved state; loaded its saved parameter values",
                plugin.display_name
            )),
            EffectLoad::Failed(_) => warnings.push(format!(
                "effect {} is missing ({}); kept in its slot",
                plugin.display_name,
                slot.missing
                    .as_ref()
                    .map_or_else(String::new, |m| m.reason.describe())
            )),
        }
        if had_state || matches!(load, EffectLoad::Failed(_)) {
            self.remember_loaded_state_path(StateOwner::Effect(slot.id), &source, plugin);
        }
        Some(slot)
    }

    /// A plugin loaded from the project keeps the state file it came with, so a Model write
    /// before the first Full one still names it.
    pub(crate) fn remember_loaded_state_path(
        &mut self,
        owner: StateOwner,
        source: &PluginSource,
        plugin: &project::PluginData,
    ) {
        if let Some(path) = &plugin.state_path {
            self.save
                .autosave
                .state_paths
                .insert(owner, (source.clone(), path.clone()));
        }
    }

    /// Creates a track with `kind`'s bundled instrument loaded and selects
    /// it; the only way the UI creates tracks.
    pub(crate) fn add_track(&mut self, kind: InstrumentKind) -> usize {
        self.push_app_undo();
        let name = self.unique_instrument_name(kind.track_name());
        let idx = self.add_track_with_name(name);
        if kind == InstrumentKind::Bus {
            if let Some(track) = self.tracks.get_mut(idx) {
                track.kind = TrackKind::Bus;
            }
        } else if matches!(
            kind,
            InstrumentKind::Sample | InstrumentKind::Recording | InstrumentKind::Reference
        ) {
            if let Some(track) = self.tracks.get_mut(idx) {
                track.kind = match kind {
                    InstrumentKind::Recording => TrackKind::Recording,
                    InstrumentKind::Reference => TrackKind::Reference,
                    _ => TrackKind::Sample,
                };
                // Its one cable is computed (`Track::reference_edge`), never stored.
                if track.kind.is_outside_mix() {
                    track.route_targets.clear();
                }
            }
            // The clip player plays what gets placed; the slot stays empty.
        } else {
            let source = kind.bundled_source();
            if self
                .load_instrument_onto_track(idx, &source, kind.label(), &[], None, None)
                .is_some()
            {
                self.open_editor_after_pick(idx);
            }
        }
        self.select_track(idx);
        idx
    }

    /// A bare Instrument track named "(empty)"; the user picks a plugin
    /// from its name button.
    pub(crate) fn add_empty_instrument_track(&mut self) -> usize {
        self.push_app_undo();
        let idx = self.add_track_with_name("(empty)".to_string());
        self.select_track(idx);
        idx
    }

    /// A new `TrackKind::Automation` track.
    pub(crate) fn add_automation_track(&mut self) -> usize {
        self.push_app_undo();
        let name = self.unique_instrument_name("Automation");
        let idx = self.add_track_with_name(name);
        if let Some(track) = self.tracks.get_mut(idx) {
            track.kind = TrackKind::Automation;
        }
        self.select_track(idx);
        idx
    }

    /// A new empty track named exactly `name`; the primitive `add_track`,
    /// project-open and undo restore build on.
    pub(crate) fn add_track_with_name(&mut self, name: String) -> usize {
        let id = new_id();
        self.add_track_with_id(name, id)
    }

    /// `add_track_with_name` with a given id (a project's saved one, or one made for it).
    pub(crate) fn add_track_with_id(&mut self, name: String, id: u64) -> usize {
        let idx = self.tracks.len();
        let track = match &self.audio {
            Some(engine) => engine.add_track(id),
            None => audio::TrackHandle::new(id),
        };
        self.tracks.push(Track::new(&name, track, id));
        idx
    }

    /// `add_track_with_id` without publishing the track list, for an edit
    /// that adds a track and changes routes together and then publishes
    /// both at once (`publish_track_list`).
    pub(crate) fn add_track_unpublished(&mut self, name: String, id: u64) -> usize {
        let idx = self.tracks.len();
        let track = match &self.audio {
            Some(engine) => engine.new_track_handle(id),
            None => audio::TrackHandle::new(id),
        };
        self.tracks.push(Track::new(&name, track, id));
        idx
    }

    /// Stages every track's routes and publishes them with the whole track
    /// list, in this order, as one graph.
    pub(crate) fn publish_track_list(&self) {
        self.stage_routes();
        if let Some(engine) = &self.audio {
            let handles: Vec<Arc<audio::TrackHandle>> =
                self.tracks.iter().map(|t| t.track.clone()).collect();
            engine.set_track_order(&handles);
        }
    }

    /// `add_track` for a discovered instrument plugin.
    pub(crate) fn add_track_with_plugin(
        &mut self,
        source: &PluginSource,
        display_name: &str,
    ) -> usize {
        let (idx, loaded) = self.add_plugin_track(source, display_name);
        if loaded {
            self.open_editor_after_pick(idx);
        }
        self.select_track(idx);
        idx
    }

    /// A new track at the end playing `source`, in an undo step of its own unless one is
    /// open; no editor opens and the selection stays, so a window that asked for it stays in
    /// front (Send to Drum Kit). Its index and whether the plugin loaded.
    pub(crate) fn add_plugin_track(
        &mut self,
        source: &PluginSource,
        display_name: &str,
    ) -> (usize, bool) {
        self.push_app_undo();
        let display_name = source.shown_name(display_name);
        let name = self.unique_instrument_name(display_name);
        let idx = self.add_track_with_name(name);
        let loaded = self
            .load_instrument_onto_track(idx, source, display_name, &[], None, None)
            .is_some();
        (idx, loaded)
    }

    /// Tests only: `add_track_with_plugin` for a CLAP plugin by path and id.
    #[cfg(test)]
    pub(crate) fn add_track_with_clap_plugin(
        &mut self,
        plugin_path: &Path,
        plugin_id: &str,
        display_name: &str,
    ) -> usize {
        self.add_track_with_plugin(&PluginSource::clap(plugin_path, plugin_id), display_name)
    }

    /// Loads a discovered instrument plugin onto track `idx`, as one undo step.
    pub(crate) fn change_instrument_to_plugin(
        &mut self,
        idx: usize,
        source: &PluginSource,
        display_name: &str,
    ) {
        // A track's kind is fixed at creation: only an Instrument track takes a plugin.
        if let Some(track) = self
            .tracks
            .get(idx)
            .filter(|t| t.kind != TrackKind::Instrument)
        {
            self.status.warn(format!(
                "{} is a {:?} track: drop an instrument on an Instrument track.",
                track.name, track.kind
            ));
            return;
        }
        self.push_app_undo();
        self.stash_outgoing_instrument_state(idx);
        let display_name = source.shown_name(display_name);
        let name = self.unique_instrument_name(display_name);
        if self
            .load_instrument_onto_track(idx, source, display_name, &[], None, None)
            .is_some()
        {
            self.open_editor_after_pick(idx);
        }
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = name;
        }
        self.resolve_targets();
    }

    /// Tests only: `change_instrument_to_plugin` for a CLAP plugin by path
    /// and id.
    #[cfg(test)]
    pub(crate) fn change_instrument_to_clap_plugin(
        &mut self,
        idx: usize,
        plugin_path: &Path,
        plugin_id: &str,
        display_name: &str,
    ) {
        self.change_instrument_to_plugin(
            idx,
            &PluginSource::clap(plugin_path, plugin_id),
            display_name,
        );
    }

    /// Removes a track. With its editor open the removal is deferred one
    /// frame (`pending_track_removal`): closing the viewport and removing
    /// the `Track` in the same tick replayed a queued viewport command
    /// against a destroyed window, a `BadWindow` panic inside winit.
    pub(crate) fn remove_track(&mut self, idx: usize) {
        if idx >= self.tracks.len() {
            return;
        }
        self.push_app_undo();
        self.stash_outgoing_instrument_state(idx);
        // Its effects too: undoing the removal brings its chains back whole.
        let (id, handle) = (self.tracks[idx].id, self.tracks[idx].track.clone());
        for chain in handle.effect_chains() {
            for slot in chain.snapshot() {
                self.stash_outgoing_effect(crate::EffectChainId::track(id, chain.role()), &slot);
            }
        }
        // Once one removal of this frame waits, every later one waits behind
        // it in order: a group delete removes children before their parent,
        // and the parent going now with a child still pending would leave
        // that child pointing at a missing parent.
        if self.tracks[idx].view.show_editor || !self.pending_track_removal.is_empty() {
            if self.tracks[idx].view.show_editor {
                self.tracks[idx].close_editor();
                self.any_gui_destroyed_at = Some(self.ui_time);
            }
            self.pending_track_removal.push(self.tracks[idx].id);
            self.status.info("Removing instrument…");
            return;
        }
        self.finish_remove_track(idx);
    }

    /// The actual teardown; see `remove_track` for why it may run a frame
    /// late.
    pub(crate) fn finish_remove_track(&mut self, idx: usize) {
        if idx >= self.tracks.len() {
            return;
        }
        // A running take's writer thread outlives the track otherwise --
        // nothing else would ever stop it (`update_recording` only checks
        // whether the capture itself died).
        let removed_id = self.tracks[idx].id;
        if self.takes.active_takes.contains_key(&removed_id) {
            self.finish_take(removed_id);
        }
        self.end_latency_measurement_of(removed_id);
        let mut track = self.tracks.remove(idx);
        self.renames.track_rename.finish_if(&removed_id);
        // A merely hidden editor still has a live `embedded_gui`; dropping
        // that before the plugin's `gui_destroy` is the `BadWindow`
        // ordering. `close_editor` is a no-op without one.
        track.close_editor();
        // Its effect editors too: a native GUI docked in an effect wrapper
        // would otherwise lose its window when that viewport closes, before
        // the slot (kept alive by the audio side for a while) destroys it.
        for slot in track.track.effect_slots().iter() {
            if slot.embedded_gui.lock_ignore_poison().is_some() {
                self.any_gui_destroyed_at = Some(self.ui_time);
            }
            slot.close_editor();
        }
        // Routes into the deleted track are dropped, never rerouted to
        // Master (same rule as `clear_incoming_connections`); staged
        // before the engine removal so both reach the audio thread in one
        // publish.
        for other in &mut self.tracks {
            other
                .route_targets
                .retain(|e| e.target != RouteTarget::Track(track.id));
        }
        // Sidechain taps on the deleted track are cleared the same way, but
        // announced: there's no cable to notice this by. Before the publish below, which
        // takes the clearing to the audio thread with the routes.
        let cleared_sidechain_names = self.disconnect_slot_sources_from(track.id, None);
        for name in cleared_sidechain_names {
            self.status.warn(format!(
                "Sidechain source for '{name}' was disconnected (its track was deleted)."
            ));
        }
        self.stage_routes();
        if let Some(audio) = &self.audio {
            audio.remove_track(&track.track);
        }
        // Links aimed at this track's parameters go with it; lane targets and placements stay.
        self.routing.borrow_mut().mark_removed(removed_id);
        self.drop_links_aimed_at(|o| o.track_id() == Some(removed_id));
        self.selection.retain(|id| id != removed_id);
        self.debug_check_hierarchy();
    }

    /// Debug builds: every hierarchy edit keeps the invariants
    /// (`track_hierarchy::check_invariants`). A parent goes only with its
    /// children (`delete_tracks`, children first), so the check holds
    /// after each single removal of a group delete too.
    pub(crate) fn debug_check_hierarchy(&self) {
        debug_assert_eq!(
            crate::track_hierarchy::check_invariants(&self.tracks),
            Ok(()),
            "track hierarchy broken"
        );
    }

    /// Renames every track in `indices` to `base`, top to bottom, each
    /// made unique the usual way; one undo step. Nothing happens (and no
    /// undo step is taken) when no name would change.
    pub(crate) fn rename_tracks(&mut self, indices: &[usize], base: &str) {
        let mut targets: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| i < self.tracks.len())
            .collect();
        targets.sort_unstable();
        targets.dedup();
        let targets = self.editable_tracks(targets);
        let names = crate::track_selection::multi_rename_names(base, targets.len(), |candidate| {
            self.tracks
                .iter()
                .enumerate()
                .any(|(j, t)| !targets.contains(&j) && t.name == candidate)
        });
        if targets
            .iter()
            .zip(&names)
            .all(|(&i, name)| self.tracks[i].name == *name)
        {
            return;
        }
        self.push_app_undo();
        let mut renamed_hardware = false;
        for (i, name) in targets.into_iter().zip(names) {
            renamed_hardware |= self.tracks[i].hardware().is_some();
            self.tracks[i].name = name;
        }
        // A hardware Bus's port names follow its own.
        if renamed_hardware {
            self.publish_hardware();
        }
    }

    /// Clears every effect slot's chosen sidechain tap and MIDI source
    /// on `track_id`, Master's chain included, for a track about to go
    /// away; returns the sidechain slots' names (the Status bar tells the
    /// sidechain; a MIDI pick goes with its rope). Undo picks them again
    /// (`restore_chain`). With a `replacement` the sidechain taps
    /// follow it instead (a bake's new track), unnamed.
    pub(crate) fn disconnect_slot_sources_from(
        &self,
        track_id: u64,
        replacement: Option<u64>,
    ) -> Vec<String> {
        let master = self.audio.as_ref().map(|a| a.master_effects.snapshot());
        let chains = self
            .tracks
            .iter()
            .map(|t| t.track.effects.snapshot())
            .chain(master);
        // A MIDI-chain slot has no sources, so only the audio chains are walked.
        let mut cleared_sidechain_names: Vec<String> = Vec::new();
        for slots in chains {
            for slot in &slots {
                if slot.sidechain.chosen() == Some(track_id) && replacement.is_some() {
                    slot.set_source(effects::SlotInput::Sidechain, replacement);
                } else if slot.sidechain.clear_chosen_if(track_id) {
                    cleared_sidechain_names.push(slot.display_name.clone());
                }
                slot.midi.clear_chosen_if(track_id);
            }
        }
        cleared_sidechain_names
    }

    /// The Buses' "Clear incoming connections", one undo step: unroutes every track feeding
    /// one of `bus_ids`, never rerouting them to Master. It rewrites the feeders' Sounds, so
    /// it is refused whole when any of them is held.
    pub(crate) fn clear_incoming_connections(&mut self, bus_ids: &[u64]) {
        let feeds = |e: &crate::RouteEdge| matches!(e.target, RouteTarget::Track(b) if bus_ids.contains(&b));
        let feeders: Vec<u64> = (self.tracks.iter())
            .filter(|t| t.route_targets.iter().any(feeds))
            .map(|t| t.id)
            .collect();
        for id in feeders {
            if self.refuse_if_held(crate::project::pieces::PieceName::Sound(id)) {
                return;
            }
        }
        self.as_one_undo_step(|app| {
            for other in &mut app.tracks {
                other.route_targets.retain(|e| !feeds(e));
            }
        });
    }

    /// Winds every plugin down in paced phases (silence, close GUIs,
    /// terminate one at a time) instead of dropping everything at once. A
    /// hedge against a hard system freeze seen when ~10 Vital instances
    /// closed in the same instant; no ordering bug was found in this host,
    /// but a JUCE synth's teardown may not be as synchronous as the spec
    /// asks.
    pub(crate) fn graceful_shutdown_plugins(&mut self) {
        // Phase 1: release every voice, on the audio thread where it's
        // still running; the only place that waits for it.
        match &self.audio {
            Some(audio) => audio.reset_all_and_wait(std::time::Duration::from_millis(200)),
            // No stream: the rate only matters to the one render that
            // delivers the note-offs.
            None => {
                for track in &self.tracks {
                    track.track.reset_offline(48_000);
                }
            }
        }
        // Phases 2 and 3: close each GUI, then pull the track out of the
        // graph and drop it, one at a time.
        while let Some(mut track) = self.tracks.pop() {
            track.close_editor();
            // Effect editors too, before `remove_track` drops the chain.
            for slot in track.track.effect_slots().iter() {
                slot.close_editor();
            }
            if let Some(audio) = &self.audio {
                audio.remove_track(&track.track);
            }
            drop(track);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Master's chain, same pacing.
        if let Some(audio) = &self.audio {
            let slots: Vec<Arc<effects::EffectSlot>> = audio.master_effects.snapshot();
            for slot in slots {
                slot.close_editor();
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }

    /// Re-queries plugin latency through each plugin's main-thread half,
    /// right away after a plugin announced a change and otherwise about 4
    /// times a second (`NativeGui::latency_if_due`), into the atomics the
    /// audio thread reads. Never touches an audio mutex.
    pub(crate) fn refresh_latency_caches(&self) {
        for track in &self.tracks {
            track.track.refresh_instrument_latency();
            for slot in track.track.effect_slots().iter() {
                slot.refresh_latency();
            }
        }
        if let Some(audio) = &self.audio {
            for slot in audio.master_effects.snapshot().iter() {
                slot.refresh_latency();
            }
        }
    }

    /// Reads back parameters a hosted plugin changed on its own (a knob
    /// dragged in its native GUI) so the DAW's own controls, automation and
    /// the last-touched-parameter readout follow. The params an instance
    /// reported changing itself (CLAP output events, VST3 output parameter
    /// changes; `NativeGui::next_dirty_param`) are read first,
    /// `PARAM_POLL_DIRTY_BUDGET` reads per frame in total; the rest share a
    /// small round-robin budget 20 times a second, smaller while playing.
    /// Every read goes through the plugin's main-thread half, never an audio
    /// lock. Returns how many parameters were read.
    pub(crate) fn poll_plugin_params(&mut self) -> usize {
        let targets = self.param_poll_targets();
        self.drain_param_rescans(&targets);
        let mut polled = 0;
        let mut dirty_budget = PARAM_POLL_DIRTY_BUDGET;
        for target in &targets {
            for index in self.adopt_target_edits(target) {
                polled += 1;
                self.record_plugin_param_touch(target, index);
            }
            while dirty_budget > 0 {
                let Some(index) = self
                    .with_poll_target_native_gui(target, |gui| gui.next_dirty_param())
                    .flatten()
                else {
                    break;
                };
                dirty_budget -= 1;
                if let Some(adopted) = self.poll_plugin_param(target, index) {
                    polled += 1;
                    if adopted.is_some() {
                        self.record_plugin_param_touch(target, index);
                    }
                }
            }
        }
        let total: usize = targets.iter().map(|t| t.control_count).sum();
        if total == 0 {
            self.param_poll_cursor = 0;
            return polled;
        }
        if self.ui_time - self.param_poll_last_round_robin < PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS {
            return polled;
        }
        self.param_poll_last_round_robin = self.ui_time;
        let budget = if self.playing {
            PARAM_POLL_BUDGET_PLAYING
        } else {
            PARAM_POLL_BUDGET_IDLE
        };
        // Hidden controls (VST3 MIDI proxies: thousands on a JUCE synth)
        // are passed over without spending the budget; a CLAP plugin's own
        // dirty signal above still reaches its hidden ones.
        let (mut swept, mut visited) = (0, 0);
        while swept < budget && visited < total {
            visited += 1;
            let cursor = self.param_poll_cursor % total;
            let mut offset = cursor;
            let (target, index) = targets
                .iter()
                .find_map(|t| {
                    if offset < t.control_count {
                        Some((t, offset))
                    } else {
                        offset -= t.control_count;
                        None
                    }
                })
                .expect("cursor is below the summed control count");
            self.param_poll_cursor = (cursor + 1) % total;
            if self.poll_target_control_flags(target, index).hidden() {
                continue;
            }
            swept += 1;
            if let Some(adopted) = self.poll_plugin_param(target, index) {
                polled += 1;
                if adopted.is_some() {
                    self.record_plugin_param_touch(target, index);
                }
            }
        }
        polled
    }

    /// The edits `target`'s plugin GUI made to adjusted controls (`NativeGui::adopt_plugin_edits`),
    /// by control index.
    fn adopt_target_edits(&self, target: &ParamPollTarget) -> Vec<usize> {
        let controls: &[effects::EffectControl] = match &target.owner {
            ParamPollOwner::Instrument { track_index } => {
                match self.tracks[*track_index].slot.handle() {
                    Some(handle) => &handle.controls,
                    None => return Vec::new(),
                }
            }
            ParamPollOwner::TrackEffect { slot, .. } | ParamPollOwner::MasterEffect { slot } => {
                &slot.controls
            }
        };
        self.with_poll_target_native_gui(target, |gui| gui.adopt_plugin_edits(controls))
            .unwrap_or_default()
    }

    /// `target`'s control `index`'s flags (default when it has none).
    fn poll_target_control_flags(
        &self,
        target: &ParamPollTarget,
        index: usize,
    ) -> effects::ControlFlags {
        let controls = match &target.owner {
            ParamPollOwner::Instrument { track_index } => match &self.tracks[*track_index].slot {
                InstrumentSlot::Plugin(handle) => &handle.controls,
                InstrumentSlot::Empty | InstrumentSlot::Missing { .. } => {
                    return Default::default()
                }
            },
            ParamPollOwner::TrackEffect { slot, .. } | ParamPollOwner::MasterEffect { slot } => {
                &slot.controls
            }
        };
        controls.get(index).map(|c| c.flags()).unwrap_or_default()
    }

    /// Acts on each CLAP instance's `clap_host_params` requests
    /// (`ClapMainThread::apply_param_rescan`); a plugin that cleared a
    /// param's automation loses the Automation-track targets on it.
    /// Checked lock-free per instance, so an idle frame takes no lock.
    fn drain_param_rescans(&mut self, targets: &[ParamPollTarget]) {
        let mut cleared: Vec<(parameters::ParameterOwner, usize)> = Vec::new();
        for target in targets {
            let (owner, readouts, controls) = match &target.owner {
                ParamPollOwner::Instrument { track_index } => {
                    let track = &self.tracks[*track_index];
                    let InstrumentSlot::Plugin(handle) = &track.slot else {
                        continue;
                    };
                    (
                        parameters::ParameterOwner::Instrument(track.id),
                        track.track.instrument_readouts(),
                        &handle.controls,
                    )
                }
                ParamPollOwner::TrackEffect { track_index, slot } => (
                    parameters::ParameterOwner::TrackEffect(self.tracks[*track_index].id, slot.id),
                    slot.readouts.clone(),
                    &slot.controls,
                ),
                ParamPollOwner::MasterEffect { slot } => (
                    parameters::ParameterOwner::MasterEffect(slot.id),
                    slot.readouts.clone(),
                    &slot.controls,
                ),
            };
            if !readouts.param_rescan_pending() {
                continue;
            }
            let indices = self
                .with_poll_target_clap_main(target, |main| main.apply_param_rescan(controls))
                .unwrap_or_default();
            if let ParamPollOwner::TrackEffect { slot, .. }
            | ParamPollOwner::MasterEffect { slot } = &target.owner
            {
                slot.refresh_own_bypass();
            }
            for index in indices {
                controls[index].clear_automation_override();
                cleared.push((owner, index));
            }
        }
        if !cleared.is_empty() {
            self.drop_cleared_targets(&cleared);
        }
    }

    /// Every hosted instance but LADSPA ones, in a stable order. LADSPA is
    /// never included: it has no native GUI or plugin-side self-changing
    /// capability at all, so there's nothing for a catch-all poll to
    /// ever catch (`docs/plugin-hosting.md`: "LADSPA has no GUI at all").
    fn param_poll_targets(&self) -> Vec<ParamPollTarget> {
        let mut targets = Vec::new();
        for (track_index, track) in self.tracks.iter().enumerate() {
            let control_count = match &track.slot {
                InstrumentSlot::Plugin(handle) => Some(handle.controls.len()),
                InstrumentSlot::Empty | InstrumentSlot::Missing { .. } => None,
            };
            if let Some(control_count) = control_count {
                targets.push(ParamPollTarget {
                    owner: ParamPollOwner::Instrument { track_index },
                    control_count,
                });
            }
            for slot in track.track.effect_slots() {
                if slot.source.format().spec().has_own_gui {
                    targets.push(ParamPollTarget {
                        control_count: slot.controls.len(),
                        owner: ParamPollOwner::TrackEffect { track_index, slot },
                    });
                }
            }
        }
        if let Some(audio) = &self.audio {
            for slot in audio.master_effects.snapshot() {
                if slot.source.format().spec().has_own_gui {
                    targets.push(ParamPollTarget {
                        control_count: slot.controls.len(),
                        owner: ParamPollOwner::MasterEffect { slot },
                    });
                }
            }
        }
        targets
    }

    /// One `adopt_plugin_param_value` call, through the plugin's
    /// main-thread half (`ClapMainThread` or `Vst3Gui`, behind
    /// `native_gui`); no audio lock is taken. Outer `None` means there was
    /// no main-thread half to ask, inner `Some` the value adopted.
    fn poll_plugin_param(&self, target: &ParamPollTarget, index: usize) -> Option<Option<f32>> {
        let controls: &[effects::EffectControl] = match &target.owner {
            ParamPollOwner::Instrument { track_index } => {
                match self.tracks[*track_index].slot.handle() {
                    Some(handle) => &handle.controls,
                    None => return Some(None),
                }
            }
            ParamPollOwner::TrackEffect { slot, .. } | ParamPollOwner::MasterEffect { slot } => {
                &slot.controls
            }
        };
        let control = &controls[index];
        let eps = control.change_epsilon();
        self.with_poll_target_native_gui(target, |gui| gui.adopt_param_value(index, eps, control))
    }

    /// Runs `f` on a poll target's CLAP main-thread half; `None` for VST3.
    fn with_poll_target_clap_main<R>(
        &self,
        target: &ParamPollTarget,
        f: impl FnOnce(&mut clap_host::ClapMainThread) -> R,
    ) -> Option<R> {
        match &target.owner {
            ParamPollOwner::Instrument { track_index } => {
                self.tracks[*track_index].track.with_clap_main_thread(f)
            }
            ParamPollOwner::TrackEffect { slot, .. } | ParamPollOwner::MasterEffect { slot } => {
                slot.with_clap_main_thread(f)
            }
        }
    }

    /// Runs `f` on a poll target's main-thread half, either format.
    fn with_poll_target_native_gui<R>(
        &self,
        target: &ParamPollTarget,
        f: impl FnOnce(&mut dyn crate::plugin_gui::NativeGui) -> R,
    ) -> Option<R> {
        match &target.owner {
            ParamPollOwner::Instrument { track_index } => {
                self.tracks[*track_index].track.with_native_gui_mut(f)
            }
            ParamPollOwner::TrackEffect { slot, .. } | ParamPollOwner::MasterEffect { slot } => {
                slot.with_native_gui_mut(f)
            }
        }
    }

    /// The plugin moved a control itself (its own GUI): surface it like a
    /// knob drag. The adoption already latched the automation override. A
    /// read-only one (a meter the plugin publishes as a param, moving every
    /// block) is its output, not a touch.
    fn record_plugin_param_touch(&self, target: &ParamPollTarget, index: usize) {
        if self.poll_target_control_flags(target, index).read_only() {
            return;
        }
        let (id, name) = match &target.owner {
            ParamPollOwner::Instrument { track_index } => {
                let track = &self.tracks[*track_index];
                let control = match &track.slot {
                    InstrumentSlot::Plugin(handle) => &handle.controls[index],
                    InstrumentSlot::Empty | InstrumentSlot::Missing { .. } => return,
                };
                let control_name = &control.name();
                (
                    parameters::ParameterId::PluginParam(
                        parameters::ParameterOwner::Instrument(track.id),
                        index,
                    ),
                    format!("{} — {}", track.name, control_name),
                )
            }
            ParamPollOwner::TrackEffect { track_index, slot } => {
                let track = &self.tracks[*track_index];
                (
                    parameters::ParameterId::PluginParam(
                        parameters::ParameterOwner::TrackEffect(track.id, slot.id),
                        index,
                    ),
                    format!(
                        "{} — {} — {}",
                        track.name,
                        slot.display_name,
                        slot.controls[index].name()
                    ),
                )
            }
            ParamPollOwner::MasterEffect { slot } => (
                parameters::ParameterId::PluginParam(
                    parameters::ParameterOwner::MasterEffect(slot.id),
                    index,
                ),
                format!(
                    "Master — {} — {}",
                    slot.display_name,
                    slot.controls[index].name()
                ),
            ),
        };
        parameters::record_resolved_touch(id, name);
    }

    /// Stages every track's connections on its audio handle and publishes
    /// them, with the track list, as one graph: the audio thread sees a
    /// routing edit whole or not at all. Once per frame, and right inside
    /// any edit that changes routes and the track list together.
    pub(crate) fn sync_routes_to_engine(&self) {
        self.stage_routes();
        if let Some(audio) = &self.audio {
            audio.commit_routes();
        }
    }

    /// Copies every track's resolved routes (`RoutingView`, refreshed here) onto its
    /// handle's staged routes, without publishing them.
    pub(crate) fn stage_routes(&self) {
        self.routing.borrow_mut().refresh(self);
        let view = self.routing.borrow();
        // Test builds only: a fresh resolve every frame is too dear for a debug app.
        #[cfg(test)]
        assert!(
            *view.resolved() == crate::app_state::RoutingView::fresh(self),
            "the cached routing view is stale"
        );
        view.publish_picks(self);
        // Each Group's first instruments (`midi_destination`) play its MIDI chain's output,
        // whether or not the chain runs now.
        let note_groups: Vec<(u64, &Arc<audio::TrackHandle>)> = self
            .tracks
            .iter()
            .filter(|g| g.kind == TrackKind::Group)
            .flat_map(|g| {
                crate::track_hierarchy::midi_destination(&self.tracks, g.id)
                    .into_iter()
                    .filter(move |&id| id != g.id)
                    .map(move |id| (id, &g.track))
            })
            .collect();
        // The view has one entry per track, in track order.
        for (track, resolved) in self.tracks.iter().zip(&view.resolved().tracks) {
            debug_assert_eq!(track.id, resolved.id);
            // An Output Bus sends to its hardware ports and nowhere else (`hardware_bus.rs`).
            let sends_to_hardware = track.sends_to_hardware();
            let master_edge = resolved
                .routes
                .iter()
                .find(|e| e.target == RouteTarget::Master)
                .copied()
                .or_else(|| track.reference_edge())
                .filter(|_| !sends_to_hardware);
            let to_tracks: Vec<(Arc<audio::TrackHandle>, f32)> = resolved
                .routes
                .iter()
                .copied()
                .chain(track.take_feed_edge())
                .filter(|_| !sends_to_hardware)
                .filter_map(|e| match e.target {
                    RouteTarget::Master => None,
                    RouteTarget::Track(id) => self
                        .tracks
                        .iter()
                        .find(|t| t.id == id)
                        .map(|t| (t.track.clone(), e.gain)),
                })
                .collect();
            track.track.set_outside_mix(track.kind.is_outside_mix());
            track.track.set_routes_to_master(master_edge.is_some());
            track
                .track
                .set_master_gain(master_edge.map(|e| e.gain).unwrap_or(100.0));
            track.track.set_route_targets(to_tracks);
            let note_group = note_groups.iter().find(|(id, _)| *id == track.id);
            track
                .track
                .set_note_group(note_group.map(|(_, group)| *group));
            track.track.set_is_group(track.kind == TrackKind::Group);
        }
        self.sync_midi_inputs();
    }

    /// Tells each source track how many slots listen to it: the picks in effect (a pick whose
    /// cable is gone stays stored and listens again when the cable returns) and the tracks
    /// roped into a MIDI Output Bus. Runs with every route commit.
    pub(crate) fn sync_midi_inputs(&self) {
        // `stage_routes` has just refreshed the view and published the picks in effect.
        let view = self.routing.borrow();
        let mut listeners: Vec<(u64, u32)> = Vec::new();
        let mut visit = |slots: &[Arc<effects::EffectSlot>]| {
            for slot in slots {
                let Some(source) = slot.midi.get() else {
                    continue;
                };
                if let Some(entry) = listeners.iter_mut().find(|(id, _)| *id == source) {
                    entry.1 += 1;
                } else {
                    listeners.push((source, 1));
                }
            }
        };
        for track in &self.tracks {
            track.track.effects.with_slots(&mut visit);
        }
        if let Some(audio) = &self.audio {
            audio.master_effects.with_slots(&mut visit);
        }
        // A MIDI Output Bus forwards the notes of every track roped into it.
        for bus in self.tracks.iter().filter(|t| t.forwards_notes()) {
            for source in self.tracks.iter().filter(|t| {
                view.routes_of(t.id)
                    .iter()
                    .any(|e| e.target == RouteTarget::Track(bus.id))
            }) {
                match listeners.iter_mut().find(|(id, _)| *id == source.id) {
                    Some(entry) => entry.1 += 1,
                    None => listeners.push((source.id, 1)),
                }
            }
        }
        for track in &self.tracks {
            let n = listeners
                .iter()
                .find(|(id, _)| *id == track.id)
                .map_or(0, |(_, n)| *n);
            track.track.set_note_listeners(n);
        }
    }

    /// Puts the tracks in `order` (every track's id, top to bottom); ids
    /// it misses keep their relative order at the end. Selection, rename
    /// and every other per-track reference are by id, so nothing needs
    /// remapping. No undo snapshot here: the caller takes one.
    pub(crate) fn reorder_tracks(&mut self, order: &[u64]) {
        let rank = |id: u64| order.iter().position(|x| *x == id).unwrap_or(usize::MAX);
        self.tracks.sort_by_key(|t| rank(t.id));
    }
}

// Exercises the real app plumbing (add_track -> load -> note_on ->
// render) against the bundled plugins only.
#[cfg(test)]
mod app_instrument_flow_tests;

#[cfg(test)]
mod track_kind_tests;

/// Undo/redo keeps every live instrument whose identity didn't change:
/// no reload, no editor popping up, plugin state beyond its parameters
/// intact (`restore_snapshot`).
#[cfg(test)]
mod undo_reuse_tests;

/// Swapping an instrument gives the new plugin its own editor view: its
/// native GUI if it has one, our panel if bundled, Generic otherwise --
/// never what the outgoing plugin's editor had settled on. Driven through
/// the same `change_instrument_to_clap_plugin` a plugin drop onto a track
/// uses (`ui/tracks/actions.rs`).
#[cfg(test)]
mod instrument_swap_editor_tests;

#[cfg(test)]
pub(crate) mod multi_track_tests;

#[cfg(test)]
mod threads_setting_tests;

#[cfg(test)]
mod midi_effects_chain_tests;

#[cfg(test)]
mod zuiver_insert_tests;
