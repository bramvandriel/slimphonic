//! Track and instrument/plugin lifecycle: add/remove/reorder tracks,
//! load a CLAP/VST3 instrument or effect, change an instrument, and the
//! instrument-editor GUI lifecycle.

use crate::lock::LockIgnorePoison;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use crate::app_midi::make_unique_name;
use crate::editor_window::EditorWindow;
use crate::missing_plugin::MissingPlugin;
use crate::plugin_source::{PluginSource, SavedPluginState};
use crate::{
    audio, clap_host, effects, parameters, project, vst3_host, AnyPluginInfo, InstrumentHandle,
    InstrumentKind, InstrumentSlot, RouteTarget, SlimphonicApp, Track, TrackKind,
};
#[cfg(test)]
mod editor_policy_tests;
#[cfg(test)]
mod hidden_editor_tests;
#[cfg(test)]
mod param_rescan_tests;
#[cfg(test)]
use crate::{ui, ArmState, AudioInputBinding, ClipRef, RouteEdge};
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
    Master(Arc<effects::EffectChain>),
}

impl std::ops::Deref for EffectChainRef {
    type Target = effects::EffectChain;

    fn deref(&self) -> &effects::EffectChain {
        match self {
            EffectChainRef::Track(track) => &track.effects,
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
    pub(crate) fn report_if_pressed(ctx: &egui::Context) {
        if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.data_mut(|d| d.insert_temp(Self::id(), true));
        }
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
            .effects
            .snapshot()
            .iter()
            .any(|slot| is_kept_on_one_core(&slot.source, kept, prefs))
}

/// Why `try_load_effect` gave no slot.
enum EffectLoadFailure {
    ChainFull,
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
        if cap > 0 && self.ui_time - self.cpu_pressure_read_at.get() >= 1.0 {
            self.cpu_pressure_read_at.set(self.ui_time);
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
    /// cap from the cores, the live capture threads and PipeWire's data loop.
    /// Auto builds the pool here, on the GUI thread, if no plugin did yet.
    fn graph_cap_now(&self) -> usize {
        if self.threads != crate::settings::Threads::Auto {
            return 0;
        }
        let pool = crate::clap_host::global_thread_pool();
        let (cores, captures, loops) = self.graph_inputs();
        audio::graph_cap(
            true,
            crate::thread_pool::pool_size_for(cores),
            cores,
            captures,
            loops,
            pool.real_time_workers(),
        )
    }

    /// The cores, the live capture threads and PipeWire's data loops the cap is made of.
    fn graph_inputs(&self) -> (usize, usize, usize) {
        let rt = crate::rt_priority::rt_status();
        (
            crate::platform::cpu::performance_cores(),
            rt.input_captures_total as usize,
            usize::from(rt.backend_thread.is_some()),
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
            let (cores, captures, loops) = self.graph_inputs();
            let need = audio::graph_need(
                self.threads == crate::settings::Threads::Auto,
                crate::thread_pool::pool_size_for(cores),
                cores,
                captures,
                loops,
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

    /// Walks the plugin directories again (CLAP and VST3; LADSPA stays as
    /// scanned) and refreshes what the Browser lists, so a plugin copied
    /// in while the app runs shows up without a restart. Tracks already
    /// holding a plugin keep their loaded instance. The Web tab's view of what is installed
    /// follows every rescan.
    pub(crate) fn rescan_plugins(&mut self) {
        clap_host::invalidate_scan_cache();
        vst3_host::invalidate_scan_cache();
        let scan = self.web_catalog.scan_plugins();
        self.available_plugins = scan.plugins;
        self.unloadable_plugins = scan.unloadable;
        self.web_catalog.set_scanned(&self.available_plugins);
        self.retry_missing_found_by_scan();
    }

    /// The library path of every plugin a track or an effect chain (Master's too) has loaded,
    /// so the Web tab can refuse to remove a file that is in use.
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
            paths.extend(chain_paths(&track.track.effects));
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
        self.clip_selection.clear();
        if let Some(track) = self.tracks.get(idx) {
            let order = self.track_order();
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
    /// the Filters & Effects pane and live MIDI input follow.
    pub(crate) fn focus_track_idx(&self) -> Option<usize> {
        let id = self.selection.focus()?;
        self.tracks.iter().position(|t| t.id == id)
    }

    /// The live-event handles of track `id`'s MIDI destination
    /// (`track_hierarchy::midi_destination`): itself for an Instrument
    /// track, every instrument below a Group (at most 16), none otherwise.
    pub(crate) fn midi_destination_handles(&self, id: u64) -> Vec<Arc<crate::audio::TrackHandle>> {
        crate::app_midi::destination_handles(&self.tracks, id)
    }

    /// The table live notes are routed by (a MIDI keyboard, the computer
    /// keyboard), built once a frame. The pool is the focus track's MIDI
    /// destination (so only a track that takes MIDI clips gets live notes,
    /// and a Group plays as its clips do) plus every "Record now" track's;
    /// a track with a claim is never in the pool and hears its claims only.
    pub(crate) fn live_routes(&self) -> crate::midi::routing::LiveRoutes {
        use crate::midi::routing::{Destination, LiveRoutes};
        let claiming = |id: u64| {
            self.tracks
                .iter()
                .any(|t| t.id == id && !t.midi_claims.is_empty())
        };
        let lanes = self.selection.focus().into_iter().chain(
            self.tracks
                .iter()
                .map(|t| t.id)
                .filter(|id| self.midi_record_now.contains(id)),
        );
        let mut pool: Vec<Destination> = Vec::new();
        for lane in lanes {
            let is_group = self
                .tracks
                .iter()
                .any(|t| t.id == lane && t.kind == TrackKind::Group);
            let ids: Vec<u64> = crate::track_hierarchy::midi_destination(&self.tracks, lane)
                .into_iter()
                .filter(|&id| !claiming(id))
                .collect();
            let handle_of = |id: u64| self.tracks.iter().find(|t| t.id == id).map(|t| &t.track);
            // One copy of a Group's fan-out is recorded, on the Group's lane;
            // the others only play, or the clip would get each note per child.
            let carrier = ids
                .iter()
                .copied()
                .find(|&id| handle_of(id).is_some_and(|h| !h.is_muted()));
            for id in ids {
                let Some(handle) = handle_of(id) else {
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
        // Only an instrument track claims a device (its wrapper's Claim MIDI picker).
        for track in self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Instrument)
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
        LiveRoutes {
            pool,
            claims,
            links,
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
        self.midi.forget_device(from);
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
        self.tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| self.selection.contains(t.id))
            .map(|(i, _)| i)
            .collect()
    }

    /// A track name unique among current tracks ("N", "N 1", "N 2", ...
    /// — the same scheme as MIDI clip naming).
    pub(crate) fn unique_instrument_name(&self, base: &str) -> String {
        self.unique_name_excluding(base, None)
    }

    /// Trims a leading "Slim " off a bundled plugin's declared name
    /// before it becomes a track or slot label (it only ever truncated to
    /// "Slim…"). Applied at those call sites only; the raw name is
    /// kept everywhere else.
    pub(crate) fn strip_slim_prefix(name: &str) -> &str {
        name.strip_prefix("Slim ").unwrap_or(name)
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
    /// into (non-finite samples played as silence). The track becomes an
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
                self.status_message = Some(format!("Failed to load {display_name}: {e}"));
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
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let sample_path = sample.as_ref().map(|(path, _)| path.to_path_buf());
        let buffer = sample.and_then(|(path, warnings)| {
            audio::load_audio_file_resampled_reporting(path, sample_rate, warnings).ok()
        });
        let loaded = source.instantiate_instrument(
            display_name,
            sample_rate,
            saved_state,
            buffer.as_deref(),
        )?;
        crate::ui::seed_control_tapers(source.plugin_id(), true, &loaded.controls);
        if saved_state.is_none() || loaded.state_refused {
            apply_saved_params(&loaded.controls, params);
        }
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
            track.track.set_instrument(Some(loaded.plugin));
            track.track.instrument_readouts().set_may_sleep(may_sleep);
            track.slot = InstrumentSlot::Plugin(handle);
            crate::app_groovebox::sync_groovebox(track, meter);
            track.kind = TrackKind::Instrument;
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

    /// Every effect slot, on any track's chain or Master's.
    fn all_effect_slots(&self) -> Vec<Arc<crate::effects::EffectSlot>> {
        let mut slots: Vec<_> = self
            .tracks
            .iter()
            .flat_map(|t| t.track.effects.snapshot())
            .collect();
        if let Some(audio) = &self.audio {
            slots.extend(audio.master_effects.snapshot());
        }
        slots
    }

    /// The editor window currently open, of any kind. The policy keeps it at
    /// one or none; it is derived from the windows' own flags, so nothing can
    /// drift from them.
    #[cfg(test)]
    pub(crate) fn open_editor_window(&self) -> Option<EditorWindow> {
        self.open_editor_windows().into_iter().next()
    }

    /// Every editor window whose flag is set (more than one only between a
    /// stray flag write and the next `open_editor`).
    #[cfg(test)]
    fn open_editor_windows(&self) -> Vec<EditorWindow> {
        let instruments = self
            .tracks
            .iter()
            .filter(|t| t.show_editor)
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
        instruments
            .chain(effects)
            .chain(piano_rolls)
            .chain(automation)
            .collect()
    }

    /// The one way an editor window opens (Browser pick, track name button,
    /// Filters & Effects slot, clip menu, double-click on a lane, ...): every
    /// other editor of any kind is closed first, and the one open stays open
    /// until another opens, Escape, or the user closes it. A plugin editor is
    /// only hidden, so it reopens as it was until `destroy_long_hidden_editors`
    /// frees it. (`WebInspector` is a placement key only: nothing to open.)
    pub(crate) fn open_editor(&mut self, which: EditorWindow) {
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
                    track.show_editor = true;
                }
                // Opening a synth leaves the Tracks pane: drop the clip cursor.
                self.loaded_clip = None;
            }
            EditorWindow::Effect(id) => {
                if let Some(slot) = self.all_effect_slots().iter().find(|s| s.id == id) {
                    slot.show_editor.store(true, Ordering::Relaxed);
                    // Bring it to the foreground even if already open.
                    *slot.focus_until.lock_ignore_poison() =
                        Some(self.ui_time + crate::VIEWPORT_FOCUS_RETRY_SECS);
                }
            }
            EditorWindow::PianoRoll(id) => {
                self.loaded_clip = None;
                let now = self.ui_time;
                if let Some(c) = self.midi_library.iter_mut().find(|c| c.id == id) {
                    c.show_piano_roll = true;
                    c.needs_scroll_reset = true;
                    c.name_edit = c.name.clone();
                    c.focus_until = Some(now + crate::VIEWPORT_FOCUS_RETRY_SECS);
                }
            }
            EditorWindow::Automation(id) => {
                self.loaded_clip = None;
                let now = self.ui_time;
                if let Some(c) = self.automation_library.iter_mut().find(|c| c.id == id) {
                    c.open_editor(now);
                }
            }
            EditorWindow::WebInspector(_) => {}
        }
    }

    /// Closes whatever editor is open, of any kind (a plugin editor is hidden,
    /// not destroyed; a piano roll closes through `close_piano_roll`, which
    /// also stops its clip play and discards a still-empty new clip).
    pub(crate) fn close_editor(&mut self) {
        self.close_editors_except(None);
    }

    fn close_editors_except(&mut self, keep: Option<EditorWindow>) {
        self.freeze.notice = None;
        let now = self.ui_time;
        for track in &mut self.tracks {
            if track.show_editor && keep != Some(EditorWindow::Instrument(track.id)) {
                track.hide_editor(now);
            }
        }
        for slot in self.all_effect_slots() {
            if slot.show_editor.load(Ordering::Relaxed)
                && keep != Some(EditorWindow::Effect(slot.id))
            {
                slot.hide_editor(now);
            }
        }
        let rolls: Vec<u64> = self
            .midi_library
            .iter()
            .filter(|c| c.show_piano_roll && keep != Some(EditorWindow::PianoRoll(c.id)))
            .map(|c| c.id)
            .collect();
        for id in rolls {
            self.close_piano_roll(id);
        }
        let automation: Vec<u64> = self
            .automation_library
            .iter()
            .filter(|c| c.show_editor && keep != Some(EditorWindow::Automation(c.id)))
            .map(|c| c.id)
            .collect();
        for id in automation {
            self.close_automation_editor(id);
        }
    }

    /// Whether this frame's root-window input asks the open editor to close:
    /// Escape, unless a text field has the keyboard, where it cancels the
    /// edit. (Escape in an editor window is reported by the window itself,
    /// `EditorEscape`. No click and no focus change ever closes an editor.)
    pub(crate) fn editor_close_requests(&self, ctx: &egui::Context) -> bool {
        !ctx.wants_keyboard_input() && ctx.input(|i| i.focused && i.key_pressed(egui::Key::Escape))
    }

    /// Run once per frame after every window drew: applies
    /// `editor_close_requests` and an Escape an editor window reported.
    pub(crate) fn apply_editor_close_policy(&mut self, ctx: &egui::Context, close: bool) {
        let escaped_in_editor = ctx.data_mut(|d| d.remove_temp::<bool>(EditorEscape::id()));
        if close || escaped_in_editor.unwrap_or(false) {
            self.close_editor();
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
            if track.show_editor || !overdue(track.gui_hidden_since) {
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
        let checkpoint = self.snapshot_tracks();
        let (slot, _) = self.load_effect(chain, &plugin.source(), plugin.name(), None, at)?;
        self.push_app_undo_snapshot(checkpoint);
        Some(slot.id)
    }

    /// `add_effect_to_chain_at` by source, restoring `saved_state` if given
    /// (`instantiate_effect`): the new slot and whether that state was
    /// refused, or `None` if the chain is full or the plugin failed to load
    /// (both a status message).
    fn load_effect(
        &mut self,
        chain: &effects::EffectChain,
        source: &PluginSource,
        display_name: &str,
        saved_state: Option<&SavedPluginState>,
        at: Option<usize>,
    ) -> Option<(Arc<effects::EffectSlot>, bool)> {
        match self.try_load_effect(chain, source, display_name, saved_state, at) {
            Ok(loaded) => Some(loaded),
            Err(EffectLoadFailure::ChainFull) => None,
            Err(EffectLoadFailure::Failed(e)) => {
                self.status_message = Some(format!("Failed to load {display_name}: {e}"));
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
        if chain.snapshot().len() >= effects::MAX_CHAIN_LEN {
            self.status_message = Some(format!(
                "Effect chain is full (max {}).",
                effects::MAX_CHAIN_LEN
            ));
            return Err(EffectLoadFailure::ChainFull);
        }
        let (slot, state_refused) = self
            .instantiate_effect_slot(source, display_name, saved_state)
            .map_err(EffectLoadFailure::Failed)?;
        if let Some(track) = self
            .tracks
            .iter()
            .find(|t| std::ptr::eq(&t.track.effects, chain))
        {
            Self::keep_for_incoming(&track.track, source, &self.web_catalog.prefs);
        }
        chain.edit(|slots| {
            let at = at.map_or(slots.len(), |at| at.min(slots.len()));
            slots.insert(at, slot.clone());
        });
        Ok((slot, state_refused))
    }

    /// A new slot for `source`, in no chain yet, restoring `saved_state` if
    /// given: the slot and whether that state was refused, or why the
    /// plugin failed to load.
    pub(crate) fn instantiate_effect_slot(
        &mut self,
        source: &PluginSource,
        display_name: &str,
        saved_state: Option<&SavedPluginState>,
    ) -> Result<(Arc<effects::EffectSlot>, bool), String> {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let loaded = source.instantiate_effect(display_name, sample_rate, saved_state)?;
        crate::ui::seed_control_tapers(source.plugin_id(), false, &loaded.controls);
        let kind = source.bundled_kind();
        let spectrum_tap = if kind.is_some_and(effects::BundledEffectKind::wants_sidechain_tap) {
            Some(effects::SpectrumTap::with_sidechain())
        } else if kind.is_some_and(effects::BundledEffectKind::wants_spectrum_tap) {
            Some(effects::SpectrumTap::new())
        } else {
            None
        };
        // Instantiated here, outside any lock; a chain's `edit` only swaps.
        let slot = effects::EffectSlot::new(
            Self::strip_slim_prefix(display_name).to_string(),
            source.clone(),
            loaded.controls,
            loaded.plugin,
            spectrum_tap,
        );
        // Before the slot can be published, so the audio half never sleeps a plugin the
        // user keeps awake.
        let may_sleep = source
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
            sidechain_source: old.sidechain_source(),
            midi_source: old.midi_source(),
            params: saved.params,
            state: saved.state,
            missing: None,
        };
        let editor_was_open = old.show_editor.load(Ordering::Relaxed);
        let tab = *old.wrapper_tab.lock_ignore_poison();
        // The plugin's GUI goes before its companion window and before the instance.
        if old.embedded_gui.lock_ignore_poison().is_some() {
            self.any_gui_destroyed_at = Some(self.ui_time);
        }
        old.close_editor();
        let new = match self.rebuild_effect_slot(&restored) {
            Ok(new) => new,
            Err(e) => {
                // The old instance stays; its editor comes back as it was.
                self.status_message =
                    Some(format!("Failed to load {}: {e}", restored.display_name));
                old.show_editor.store(editor_was_open, Ordering::Relaxed);
                return;
            }
        };
        *new.wrapper_tab.lock_ignore_poison() = tab;
        new.show_editor.store(editor_was_open, Ordering::Relaxed);
        if let EffectChainRef::Track(track) = &chain {
            Self::keep_for_incoming(track, &new.source, &self.web_catalog.prefs);
        }
        chain.edit(|slots| {
            if let Some(at) = slots.iter().position(|s| s.id == slot_id) {
                slots[at] = new.clone();
            }
        });
        self.status_message = Some(format!("Reloaded {}", old.display_name));
        drop(old);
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
        let (editor_was_open, tab) = (track.show_editor, track.wrapper_tab);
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
        track.wrapper_tab = tab;
        track.show_editor = editor_was_open;
        self.status_message = Some(if refused {
            format!("{display_name} refused its saved state; loaded its saved parameter values.")
        } else {
            format!("Reloaded {display_name}")
        });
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
        }
    }

    /// Removes slot `slot_id` from chain `chain` as one app undo step: its
    /// whole plugin state goes on that step (`stash_outgoing_effect`), so
    /// undo brings the same slot back as it was. Its editor closes first,
    /// and the Automation tracks' targets on it go (`plugin_removed`).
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
        let owner = match chain_id {
            crate::EffectChainId::Master => parameters::ParameterOwner::MasterEffect(slot_id),
            crate::EffectChainId::Track(track) => {
                parameters::ParameterOwner::TrackEffect(track, slot_id)
            }
        };
        self.plugin_removed(owner);
    }

    /// Brings back an effect slot an undo or redo restores: the same
    /// plugin under the same `EffectSlot::id` (so automation targets,
    /// editor windows and their placements find it), with its whole saved
    /// state (else its saved parameter values), bypass and sidechain
    /// source. Why, if the plugin no longer loads.
    pub(crate) fn rebuild_effect_slot(
        &mut self,
        restored: &crate::app_undo::RestoredEffect,
    ) -> Result<Arc<effects::EffectSlot>, String> {
        let state = restored.state.as_ref();
        let (mut slot, state_refused) =
            self.instantiate_effect_slot(&restored.source, &restored.display_name, state)?;
        effects::EffectSlot::reuse_id(&mut slot, restored.id);
        if state.is_none() || state_refused {
            apply_saved_params(&slot.controls, &restored.params);
        }
        if state_refused {
            self.status_message = Some(format!(
                "{} refused its saved state; loaded its saved parameter values.",
                restored.display_name
            ));
        }
        // After the state, which may hold the plugin's own bypass param:
        // both were saved together, so they agree.
        slot.set_bypassed(restored.bypassed);
        slot.set_sidechain_source(restored.sidechain_source);
        slot.set_midi_source(restored.midi_source);
        Ok(slot)
    }

    /// `rebuild_effect_slot` for an undo or redo, which must not lose the
    /// slot: a plugin that no longer loads comes back as a placeholder.
    pub(crate) fn restore_effect_slot(
        &mut self,
        restored: crate::app_undo::RestoredEffect,
    ) -> Arc<effects::EffectSlot> {
        if let Some(missing) = restored.missing.clone() {
            let mut slot = Self::missing_effect_slot(missing);
            Self::carry_over_slot_settings(&mut slot, &restored);
            return slot;
        }
        match self.rebuild_effect_slot(&restored) {
            Ok(slot) => slot,
            Err(e) => {
                self.status_message =
                    Some(format!("Failed to load {}: {e}", restored.display_name));
                let mut slot = Self::missing_effect_slot(Arc::new(MissingPlugin::failed(
                    &restored.source,
                    &restored.display_name,
                    crate::app_undo::RemovedEffect {
                        params: restored.params.clone(),
                        state: restored.state.clone(),
                    },
                    e,
                )));
                Self::carry_over_slot_settings(&mut slot, &restored);
                slot
            }
        }
    }

    /// `restored`'s id, bypass and sidechain and MIDI sources on a new slot.
    fn carry_over_slot_settings(
        slot: &mut Arc<effects::EffectSlot>,
        restored: &crate::app_undo::RestoredEffect,
    ) {
        effects::EffectSlot::reuse_id(slot, restored.id);
        slot.set_bypassed(restored.bypassed);
        slot.set_sidechain_source(restored.sidechain_source);
        slot.set_midi_source(restored.midi_source);
    }

    /// A pass-through slot standing in for `plugin`.
    pub(crate) fn missing_effect_slot(plugin: Arc<MissingPlugin>) -> Arc<effects::EffectSlot> {
        effects::EffectSlot::new_missing(plugin)
    }

    /// `add_effect_to_chain` on the current selection (Master or the
    /// selected track).
    pub(crate) fn add_effect_to_current_chain(&mut self, plugin: &AnyPluginInfo) {
        if self.selection.is_master() {
            match self.audio.as_ref().map(|a| a.master_effects.clone()) {
                Some(chain) => self.add_effect_to_chain(&chain, plugin),
                None => {
                    self.status_message = Some("No audio device — effects unavailable.".to_string())
                }
            }
        } else if let Some(track) = self
            .focus_track_idx()
            .and_then(|i| self.tracks.get(i))
            .map(|c| c.track.clone())
        {
            self.add_effect_to_chain(&track.effects, plugin);
        } else {
            self.status_message = Some("Select a track or Master first.".to_string());
        }
    }

    /// Reconstructs one saved effect slot through `load_effect`, so both
    /// paths share the chain-length guard, tap opt-in and source tagging. A
    /// missing plugin is a status message, not a failed project load.
    /// `project_dir` resolves the slot's own `state_path`, if any; a saved
    /// state the plugin refuses is one of the load's `warnings`.
    pub(crate) fn load_effect_onto_chain(
        &mut self,
        chain: &effects::EffectChain,
        data: &project::EffectSlotData,
        project_dir: &Path,
        warnings: &mut crate::load_safety::LoadWarnings,
    ) -> Option<Arc<effects::EffectSlot>> {
        let plugin = &data.plugin;
        let source = crate::app_project_io::source_from_data(&plugin.source);
        let saved_state = crate::app_project_io::read_saved_state(
            project_dir,
            &source,
            plugin.state_path.as_deref(),
        );
        let (slot, state_refused) = match self.try_load_effect(
            chain,
            &source,
            &plugin.display_name,
            saved_state.as_ref(),
            None,
        ) {
            Ok(loaded) => loaded,
            Err(EffectLoadFailure::ChainFull) => return None,
            Err(EffectLoadFailure::Failed(e)) => {
                // Kept in its place, so the project saves it back and the
                // automation and links aimed at it find it.
                let missing = MissingPlugin::failed(
                    &source,
                    Self::strip_slim_prefix(&plugin.display_name),
                    crate::app_undo::RemovedEffect {
                        params: plugin.params.clone(),
                        state: saved_state,
                    },
                    e,
                );
                warnings.push(format!(
                    "effect {} is missing ({}); kept in its slot",
                    plugin.display_name,
                    missing.reason.describe()
                ));
                let slot = Self::missing_effect_slot(Arc::new(missing));
                slot.set_bypassed(data.bypassed);
                chain.edit(|slots| slots.push(slot.clone()));
                return Some(slot);
            }
        };
        if saved_state.is_none() || state_refused {
            apply_saved_params(&slot.controls, &plugin.params);
        }
        if state_refused {
            warnings.push(format!(
                "effect {}: refused its saved state; loaded its saved parameter values",
                plugin.display_name
            ));
        }
        slot.set_bypassed(data.bypassed);
        // No source until the project load links one: saved params or a
        // state could say otherwise, leaving a plugin that follows the
        // choice (the Compressor) detecting a silent sidechain.
        slot.set_sidechain_source(None);
        slot.set_midi_source(None);
        Some(slot)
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
        } else if kind == InstrumentKind::Sample || kind == InstrumentKind::Recording {
            if let Some(track) = self.tracks.get_mut(idx) {
                track.kind = if kind == InstrumentKind::Recording {
                    TrackKind::Recording
                } else {
                    TrackKind::Sample
                };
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
        let id = self.next_track_id;
        self.add_track_with_id(name, id)
    }

    /// `add_track_with_name` with a given id (a project's saved one); the
    /// allocator stays above it.
    pub(crate) fn add_track_with_id(&mut self, name: String, id: u64) -> usize {
        let idx = self.tracks.len();
        self.next_track_id = self.next_track_id.max(id.saturating_add(1));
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
        self.next_track_id = self.next_track_id.max(id.saturating_add(1));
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

    /// Swaps a track's instrument kind and renames it to match. No menu offers it any
    /// more (Change Instrument lists plugins only); the kind-change tests drive it.
    #[cfg(test)]
    pub(crate) fn change_instrument(&mut self, idx: usize, kind: InstrumentKind) {
        // Leaving Recording for anything else: a Samples track (or any
        // other kind) structurally has no bound input, so tear down a
        // live one first, finishing any take in progress rather than
        // silently orphaning its writer thread -- same shape as
        // `finish_remove_track`'s own teardown, inlined (not
        // `disconnect_track_input`) so this doesn't push a second undo
        // snapshot for one user action.
        if kind != InstrumentKind::Recording {
            if let Some(track) = self.tracks.get(idx) {
                if track.kind == TrackKind::Recording {
                    let track_id = track.id;
                    if self.active_takes.contains_key(&track_id) {
                        self.finish_take(track_id);
                    }
                    if let Some(track) = self.tracks.get_mut(idx) {
                        track.audio_input = None;
                        track.track.set_input(None);
                    }
                }
            }
        }
        self.push_app_undo();
        self.stash_outgoing_instrument_state(idx);
        let name = self.unique_instrument_name(kind.track_name());
        if matches!(
            kind,
            InstrumentKind::Bus | InstrumentKind::Sample | InstrumentKind::Recording
        ) {
            // These hold no instrument (a bus holds no generator either);
            // the clip player plays a Sample or Recording track's clips.
            if let Some(track) = self.tracks.get_mut(idx) {
                if track.reset_editor_for_new_instrument() {
                    self.any_gui_destroyed_at = Some(self.ui_time);
                }
                // Nothing left to edit.
                track.show_editor = false;
                track.track.set_instrument(None);
                track.slot = InstrumentSlot::Empty;
                track.groovebox = None;
                track.kind = match kind {
                    InstrumentKind::Bus => TrackKind::Bus,
                    InstrumentKind::Recording => TrackKind::Recording,
                    _ => TrackKind::Sample,
                };
                track.name = name;
            }
            self.instrument_changed(idx);
            return;
        }
        let source = kind.bundled_source();
        if self
            .load_instrument_onto_track(idx, &source, kind.label(), &[], None, None)
            .is_some()
        {
            self.open_editor_after_pick(idx);
        }
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = name;
        }
        self.instrument_changed(idx);
    }

    /// `add_track` for a discovered instrument plugin.
    pub(crate) fn add_track_with_plugin(
        &mut self,
        source: &PluginSource,
        display_name: &str,
    ) -> usize {
        self.push_app_undo();
        let display_name = Self::strip_slim_prefix(display_name);
        let name = self.unique_instrument_name(display_name);
        let idx = self.add_track_with_name(name);
        if self
            .load_instrument_onto_track(idx, source, display_name, &[], None, None)
            .is_some()
        {
            self.open_editor_after_pick(idx);
        }
        self.select_track(idx);
        idx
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

    /// `change_instrument` for a discovered instrument plugin.
    pub(crate) fn change_instrument_to_plugin(
        &mut self,
        idx: usize,
        source: &PluginSource,
        display_name: &str,
    ) {
        // A Bus or Group has no instrument: loading one would turn it into
        // an Instrument track still holding its members.
        if let Some(track) = self.tracks.get(idx).filter(|t| t.kind.is_bus_like()) {
            self.status_message = Some(format!(
                "{} is a {:?}: drop an instrument on an Instrument track.",
                track.name, track.kind
            ));
            return;
        }
        self.push_app_undo();
        self.stash_outgoing_instrument_state(idx);
        let display_name = Self::strip_slim_prefix(display_name);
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
        self.instrument_changed(idx);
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
        // Its effects too: undoing the removal brings its chain back whole.
        let id = self.tracks[idx].id;
        for slot in self.tracks[idx].track.effects.snapshot() {
            self.stash_outgoing_effect(crate::EffectChainId::Track(id), &slot);
        }
        // Once one removal of this frame waits, every later one waits behind
        // it in order: a group delete removes children before their parent,
        // and the parent going now with a child still pending would leave
        // that child pointing at a missing parent.
        if self.tracks[idx].show_editor || !self.pending_track_removal.is_empty() {
            if self.tracks[idx].show_editor {
                self.tracks[idx].close_editor();
                self.any_gui_destroyed_at = Some(self.ui_time);
            }
            self.pending_track_removal.push(self.tracks[idx].id);
            self.status_message = Some("Removing instrument…".to_string());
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
        if self.active_takes.contains_key(&removed_id) {
            self.finish_take(removed_id);
        }
        let mut track = self.tracks.remove(idx);
        self.track_rename.finish_if(&removed_id);
        // A merely hidden editor still has a live `embedded_gui`; dropping
        // that before the plugin's `gui_destroy` is the `BadWindow`
        // ordering. `close_editor` is a no-op without one.
        track.close_editor();
        // Its effect editors too: a native GUI docked in an effect wrapper
        // would otherwise lose its window when that viewport closes, before
        // the slot (kept alive by the audio side for a while) destroys it.
        for slot in track.track.effects.snapshot().iter() {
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
        self.stage_routes();
        if let Some(audio) = &self.audio {
            audio.remove_track(&track.track);
        }
        // Sidechain taps on the deleted track are cleared the same way, but
        // flagged: there's no cable to notice this by.
        let cleared_sidechain_names = self.disconnect_slot_sources_from(track.id);
        for name in cleared_sidechain_names {
            self.status_message = Some(format!(
                "Sidechain source for '{name}' was disconnected (its track was deleted)."
            ));
        }
        // Automation bound to this track's parameters goes back to unbound
        // (and marks what was lost); placements are kept.
        self.drop_targets_matching(|owner, _| owner.track_id() == Some(track.id));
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
        for (i, name) in targets.into_iter().zip(names) {
            self.tracks[i].name = name;
        }
    }

    /// Clears (and flags) every effect slot's sidechain tap and MIDI source
    /// on `track_id`, Master's chain included, for a track about to go
    /// away; returns the sidechain slots' names (the Status bar tells the
    /// sidechain; a MIDI pick goes with its rope). Undo links a flagged
    /// slot again (`restore_chain`).
    pub(crate) fn disconnect_slot_sources_from(&self, track_id: u64) -> Vec<String> {
        let master = self.audio.as_ref().map(|a| a.master_effects.snapshot());
        let chains = self
            .tracks
            .iter()
            .map(|t| t.track.effects.snapshot())
            .chain(master);
        let mut cleared_sidechain_names: Vec<String> = Vec::new();
        for slots in chains {
            for slot in &slots {
                if slot.sidechain.get() == Some(track_id) {
                    // Through the setter: the plugin follows the choice
                    // (the hidden param); then the badge.
                    slot.set_sidechain_source(None);
                    slot.sidechain
                        .cleared
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    cleared_sidechain_names.push(slot.display_name.clone());
                }
                slot.midi.disconnect_from(track_id);
            }
        }
        cleared_sidechain_names
    }

    /// A Bus's "Clear incoming connections": unroutes every track feeding
    /// `track_id`, never rerouting them to Master.
    pub(crate) fn clear_incoming_connections(&mut self, track_id: u64) {
        self.push_app_undo();
        for other in &mut self.tracks {
            other
                .route_targets
                .retain(|e| e.target != RouteTarget::Track(track_id));
        }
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
            for slot in track.track.effects.snapshot().iter() {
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
            for slot in track.track.effects.snapshot().iter() {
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
            self.drop_targets_matching(|o, i| cleared.contains(&(o, i)));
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
            for slot in track.track.effects.snapshot() {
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
        let epsilon = |controls: &[effects::EffectControl]| {
            let ctl = &controls[index];
            ((ctl.max() - ctl.min()).abs() * 1e-4).max(1e-6)
        };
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
        let eps = epsilon(controls);
        let control = &controls[index];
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

    /// Copies every track's `route_targets` onto its handle's staged
    /// routes, without publishing them.
    pub(crate) fn stage_routes(&self) {
        for track in &self.tracks {
            let master_edge = track
                .route_targets
                .iter()
                .find(|e| e.target == RouteTarget::Master);
            let to_tracks: Vec<(Arc<audio::TrackHandle>, f32)> = track
                .route_targets
                .iter()
                .filter_map(|e| match e.target {
                    RouteTarget::Master => None,
                    RouteTarget::Track(id) => self
                        .tracks
                        .iter()
                        .find(|t| t.id == id)
                        .map(|t| (t.track.clone(), e.gain)),
                })
                .collect();
            track.track.set_routes_to_master(master_edge.is_some());
            track
                .track
                .set_master_gain(master_edge.map(|e| e.gain).unwrap_or(100.0));
            track.track.set_route_targets(to_tracks);
        }
        self.sync_midi_inputs();
    }

    /// The rope is the route for MIDI: clears every slot's MIDI source whose
    /// track no longer routes to the slot's owner (flagged, so undo of the
    /// route's removal brings the pick back with it), and tells each source
    /// track how many slots listen to it. Runs with every route commit.
    pub(crate) fn sync_midi_inputs(&self) {
        let routes_to = |source: u64, owner: RouteTarget| {
            self.tracks
                .iter()
                .find(|t| t.id == source)
                .is_some_and(|t| t.route_targets.iter().any(|e| e.target == owner))
        };
        let mut listeners: Vec<(u64, u32)> = Vec::new();
        let mut visit = |owner: RouteTarget, slots: &[Arc<effects::EffectSlot>]| {
            for slot in slots {
                let Some(source) = slot.midi_source() else {
                    continue;
                };
                if !routes_to(source, owner) {
                    slot.midi.disconnect_from(source);
                } else if let Some(entry) = listeners.iter_mut().find(|(id, _)| *id == source) {
                    entry.1 += 1;
                } else {
                    listeners.push((source, 1));
                }
            }
        };
        for track in &self.tracks {
            track
                .track
                .effects
                .with_slots(|slots| visit(RouteTarget::Track(track.id), slots));
        }
        if let Some(audio) = &self.audio {
            audio
                .master_effects
                .with_slots(|slots| visit(RouteTarget::Master, slots));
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
mod app_instrument_flow_tests {
    use super::*;

    /// Slim Luthier through the app's own path: found by the plugin scan
    /// under its bundled id and name, loaded onto a track, a note played
    /// through the live-event ring, and its readouts published for the
    /// panel.
    #[test]
    fn luthier_is_listed_loads_and_plays_a_note() {
        let listed = clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.plugin_id == crate::BUNDLED_LUTHIER_ID)
            .expect("the scan lists the bundled Luthier");
        assert!(listed.is_instrument());
        assert_eq!(listed.name, "Slim Luthier");

        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let path = std::path::Path::new(crate::BUNDLED_LUTHIER_PATH);
        let idx = app.add_track_with_clap_plugin(path, crate::BUNDLED_LUTHIER_ID, &listed.name);
        assert_eq!(app.tracks[idx].name, "Luthier");
        app.tracks[idx].track.note_on(57, 100);
        let mut peak = 0.0f32;
        for _ in 0..40 {
            let mut block = vec![0.0f32; 512 * 2];
            app.tracks[idx]
                .track
                .render_for_test(&mut block, 2, 48_000, 1.0, 1.0);
            peak = block.iter().fold(peak, |m, v| m.max(v.abs()));
        }
        // The Init A3 at v100 peaks about -21 dBFS (0.09; the Luthier's
        // output headroom, `physmod_core::instrument::OUTPUT_HEADROOM_DB`).
        assert!(peak > 0.05, "the Init patch plays: peak {peak}");
        let readout = app.tracks[idx]
            .track
            .luthier_readouts()
            .expect("readouts published after process");
        assert_eq!(readout.voices, 1);
        assert!((8..=16).contains(&readout.voice_cap), "{readout:?}");
        assert_eq!(readout.hard_cuts, 0);
        assert!(readout.budget_used_ns > 0.0 && readout.budget_used_ns < readout.budget_ns);
    }

    /// A callback is serviced through the main-thread half, even while
    /// the audio thread holds the effect's processor, and only once.
    #[test]
    fn a_callback_is_serviced_while_the_processor_is_busy() {
        let gate_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_gate/gate.clap");
        let info = clap_host::plugins_in_file(&gate_path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the bundled Gate");
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let chain_owner = app.tracks[idx].track.clone();
        app.add_effect_to_chain(
            &chain_owner.effects,
            &AnyPluginInfo::from_arc(Arc::new(info)),
        );
        let slot = chain_owner.effects.snapshot()[0].clone();

        slot.with_clap_effect_mut(|e| e.simulate_callback_request());
        assert_eq!(
            slot.readouts.attention_pending(),
            crate::plugin_readouts::ATTENTION_CALLBACK
        );
        let _rendering = slot.processor.lock_for_test();
        app.service_plugin_callbacks();
        assert_eq!(
            slot.readouts.attention_pending(),
            0,
            "serviced without the processor"
        );
    }

    /// Loading any CLAP plugin creates the shared `clap.thread-pool`
    /// eagerly; it must stay within the rtkit-friendly worker cap. Read
    /// from the pool itself rather than `rt_status()`, whose counts are
    /// process-wide and shared with the `thread_pool` tests' own pools.
    #[test]
    fn loading_a_clap_plugin_creates_a_capped_thread_pool() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        app.add_track(InstrumentKind::TriadicSynth);
        assert_eq!(
            crate::clap_host::global_thread_pool_worker_count(),
            crate::thread_pool::pool_size_for(crate::platform::cpu::performance_cores())
        );
        assert!(crate::clap_host::global_thread_pool_worker_count() <= 6);
    }

    /// Width was reported as doing nothing. Unison voices come in
    /// symmetric L/R pairs, so per-channel energy never changes; the side
    /// signal (L-R) is what reveals spread: zero at Width=0, clearly
    /// nonzero at 100 (with Voices raised to 4 first).
    #[test]
    pub(crate) fn triadic_synth_unison_width_spreads_voices_across_the_stereo_field() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected Clap slot")
        };
        let set = |name: &str, v: f32| {
            handle
                .controls
                .iter()
                .find(|c| c.has_name(name))
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Osc 1 Level", 0.0);
        set("Osc 3 Level", 1.0);
        set("Osc 3 Unison Voices", 4.0);
        app.tracks[idx].track.note_on(60, 127);

        let side_channel_energy = |width: f32| -> f32 {
            set("Osc 3 Unison Width", width);
            let mut side_energy = 0.0f32;
            let mut block = vec![0.0f32; 512 * 2];
            // Block-sized calls, matching real callback usage.
            for _ in 0..(48000 * 2 / 512) {
                block.iter_mut().for_each(|s| *s = 0.0);
                app.tracks[idx]
                    .track
                    .render_for_test(&mut block, 2, 48000, 1.0, 1.0);
                for frame in 0..block.len() / 2 {
                    let side = block[frame * 2] - block[frame * 2 + 1];
                    side_energy += side * side;
                }
            }
            side_energy
        };
        let side_at_zero = side_channel_energy(0.0);
        let side_at_max = side_channel_energy(100.0);
        assert_eq!(side_at_zero, 0.0, "Width=0 should leave every voice dead center (L==R every sample), got side energy {side_at_zero}");
        assert!(side_at_max > 1.0, "Width=100 should clearly spread the 4 unison voices across the stereo field, got side energy {side_at_max}");
    }

    /// `plans/20260924.PitchBendModWheel.md`: pitch bend folds into the
    /// existing vibrato-ratio calculation, always on, no toggle. Proxy
    /// for "the fundamental actually rose": a sine's own zero-crossing
    /// count over a fixed window is monotonic in frequency.
    #[test]
    pub(crate) fn triadic_synth_pitch_bend_raises_pitch_when_bent_up() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let set = |app: &SlimphonicApp, name: &str, v: f32| {
            let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
                panic!("expected Clap slot")
            };
            handle
                .controls
                .iter()
                .find(|c| c.has_name(name))
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v);
        };
        set(&app, "Osc 1 Waveform", 0.0); // Sine, for a clean crossing count
        set(&app, "Attack", 0.0);
        set(&app, "Sustain", 1.0);
        app.tracks[idx].track.note_on(60, 127);

        let zero_crossings = |app: &SlimphonicApp, bend_14bit: u16| -> u32 {
            app.tracks[idx].track.pitch_bend(bend_14bit);
            let mut block = vec![0.0f32; 8192 * 2];
            app.tracks[idx]
                .track
                .render_for_test(&mut block, 2, 48000, 1.0, 1.0);
            let mut crossings = 0u32;
            let mut prev = block[0];
            for frame in 1..block.len() / 2 {
                let s = block[frame * 2];
                if (s >= 0.0) != (prev >= 0.0) {
                    crossings += 1;
                }
                prev = s;
            }
            crossings
        };

        let centered = zero_crossings(&app, 8192); // dead center, 14-bit
        let bent_up = zero_crossings(&app, 16383); // max, 14-bit
        assert!(
            bent_up > centered,
            "Bending pitch fully up should raise the fundamental (more zero crossings in the same window): centered={centered}, bent_up={bent_up}"
        );
    }

    /// `plans/20260924.PitchBendModWheel.md`'s mod-wheel toggle: when on,
    /// a cross-mod slot's Amount is scaled live by the mod wheel (CC1),
    /// 0 at wheel-down (the default) muting it regardless of the knob.
    /// Two separate track instances, not two sequential renders on one:
    /// a single voice's own phase/envelope keeps evolving between
    /// `render_for_test` calls, which would make two sequential blocks
    /// differ anyway even with no mod-wheel effect at all, telling
    /// nothing. Configuring two identical fresh notes and moving the CC
    /// differently *before* either one's first render isolates the one
    /// real variable under test.
    #[test]
    pub(crate) fn triadic_synth_mod_wheel_toggle_scales_modulation_by_the_wheel() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx_muted = app.add_track(InstrumentKind::TriadicSynth);
        let idx_open = app.add_track(InstrumentKind::TriadicSynth);

        let configure = |app: &mut SlimphonicApp, idx: usize, cc_value: u8| {
            {
                let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
                    panic!("expected Clap slot")
                };
                for (name, v) in [
                    ("Osc 1 Waveform", 0.0), // Sine
                    ("Attack", 0.0),
                    ("Sustain", 1.0),
                    ("Osc 2 Level", 1.0),
                    ("Mod Osc 1 -> Osc 2 Type", 1.0), // MOD_FM
                    ("Mod Osc 1 -> Osc 2 Amount", 1.0),
                    ("Mod Osc 1 -> Osc 2 Mod Wheel", 1.0), // toggle on
                ] {
                    handle
                        .controls
                        .iter()
                        .find(|c| c.has_name(name))
                        .unwrap_or_else(|| panic!("no control {name}"))
                        .value
                        .set(v);
                }
            }
            app.tracks[idx].track.note_on(60, 127);
            app.tracks[idx].track.control_change(1, cc_value);
        };
        configure(&mut app, idx_muted, 0);
        configure(&mut app, idx_open, 127);

        let render = |app: &SlimphonicApp, idx: usize| -> Vec<f32> {
            let mut block = vec![0.0f32; 1024 * 2];
            app.tracks[idx]
                .track
                .render_for_test(&mut block, 2, 48000, 1.0, 1.0);
            block
        };
        let muted = render(&app, idx_muted);
        let opened = render(&app, idx_open);
        let diff_energy: f32 = muted
            .iter()
            .zip(opened.iter())
            .map(|(a, b)| (a - b) * (a - b))
            .sum();
        assert!(diff_energy > 0.01, "With the mod-wheel toggle on, a wheel at 0 vs a wheel at max should audibly differ (FM muted vs FM at full Amount): diff energy {diff_energy}");
    }

    /// The other half of the mod-wheel toggle's own branch (`s->osc_mod_
    /// wheel_enabled[slot] >= 0.5 ? amount * wheel : amount` in the C
    /// plugin): only the ON case was covered above until an adversarial
    /// review flagged the OFF branch as unverified -- a regression that
    /// applied wheel-scaling unconditionally, ignoring the toggle,
    /// would have silently muted every patch with the wheel untouched
    /// and Amount set, and nothing would have caught it.
    #[test]
    pub(crate) fn triadic_synth_mod_wheel_toggle_off_ignores_the_wheel() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::TriadicSynth);
        let idx_b = app.add_track(InstrumentKind::TriadicSynth);

        let configure = |app: &mut SlimphonicApp, idx: usize, cc_value: u8| {
            {
                let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
                    panic!("expected Clap slot")
                };
                for (name, v) in [
                    ("Osc 1 Waveform", 0.0), // Sine
                    ("Attack", 0.0),
                    ("Sustain", 1.0),
                    ("Osc 2 Level", 1.0),
                    ("Mod Osc 1 -> Osc 2 Type", 1.0), // MOD_FM
                    ("Mod Osc 1 -> Osc 2 Amount", 1.0),
                    // Mod Wheel left at its default (off) -- the point
                    // of this test.
                ] {
                    handle
                        .controls
                        .iter()
                        .find(|c| c.has_name(name))
                        .unwrap_or_else(|| panic!("no control {name}"))
                        .value
                        .set(v);
                }
            }
            app.tracks[idx].track.note_on(60, 127);
            app.tracks[idx].track.control_change(1, cc_value);
        };
        configure(&mut app, idx_a, 0);
        configure(&mut app, idx_b, 127);

        let render = |app: &SlimphonicApp, idx: usize| -> Vec<f32> {
            let mut block = vec![0.0f32; 1024 * 2];
            app.tracks[idx]
                .track
                .render_for_test(&mut block, 2, 48000, 1.0, 1.0);
            block
        };
        let a = render(&app, idx_a);
        let b = render(&app, idx_b);
        assert_eq!(a, b, "With the mod-wheel toggle off, CC1 must be ignored entirely -- FM Amount should apply at full strength regardless of the wheel's own position");
    }

    #[test]
    pub(crate) fn add_track_loads_bundled_sampler_and_produces_audio() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(
            matches!(app.tracks[idx].slot, InstrumentSlot::Plugin(_)),
            "expected the Sampler to load into a Clap slot"
        );

        // A synthesized one-cycle sine in place of a dropped .wav.
        let frames = 480;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (2.0 * std::f32::consts::PI * i as f32 / frames as f32).sin();
            samples.push(s);
            samples.push(s);
        }
        let buffer = std::sync::Arc::new(audio::AudioBuffer { samples, frames });
        assert!(
            app.tracks[idx].track.instrument_load_sample(buffer),
            "expected the bundled Sampler to accept clap.state"
        );

        if let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot {
            let attack = handle
                .controls
                .iter()
                .find(|c| c.has_name("Attack"))
                .expect("Attack param");
            attack.value.set(0.0);
            let decay = handle
                .controls
                .iter()
                .find(|c| c.has_name("Decay"))
                .expect("Decay param");
            decay.value.set(0.0);
            let sustain = handle
                .controls
                .iter()
                .find(|c| c.has_name("Sustain"))
                .expect("Sustain param");
            sustain.value.set(1.0);
        } else {
            panic!("expected a Clap slot");
        }

        app.tracks[idx].track.note_on(60, 127);
        let mut out = vec![0.0f32; 256 * 2];
        app.tracks[idx]
            .track
            .render_for_test(&mut out, 2, 48000, 1.0, 1.0);
        let energy: f32 = out.iter().map(|s| s.abs()).sum();
        eprintln!("energy through the real app plumbing: {energy}");
        assert!(
            energy > 0.01,
            "expected audible output through add_track's own code path, got energy {energy}"
        );

        let idx2 = app.add_track(InstrumentKind::TriadicSynth);
        assert!(
            matches!(app.tracks[idx2].slot, InstrumentSlot::Plugin(_)),
            "expected the TriadicSynth to load into a Clap slot too"
        );
    }

    /// Loading a real instrument opens its editor right away.
    #[test]
    pub(crate) fn loading_a_real_instrument_opens_its_editor() {
        // Not Sampler: see `sampler_never_auto_opens_its_editor`.
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        assert!(
            app.tracks[idx].show_editor,
            "expected add_track to open the new instrument's editor"
        );
    }

    /// A second instrument closes the first one's editor (the one-open
    /// rule).
    #[test]
    pub(crate) fn loading_a_second_instrument_closes_the_first_editor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::TriadicSynth);
        assert!(app.tracks[idx_a].show_editor);

        let idx_b = app.add_track(InstrumentKind::TriadicSynth);
        assert!(
            app.tracks[idx_b].show_editor,
            "the new instrument's editor should be open"
        );
        assert!(
            !app.tracks[idx_a].show_editor,
            "the previous one's editor should have been closed"
        );
    }

    /// The Sampler never auto-opens its editor: there's nothing to dial in
    /// after a fresh load.
    #[test]
    pub(crate) fn sampler_never_auto_opens_its_editor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(
            !app.tracks[idx].show_editor,
            "the Sampler must not auto-open its editor on load"
        );
    }

    /// Opening a synth unloads the clip cursor.
    #[test]
    pub(crate) fn opening_an_instrument_editor_unloads_the_clip_cursor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        app.tracks[idx].show_editor = false; // add_track itself already opened it — start clean

        app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(1)));
        app.open_editor_exclusively(idx);
        assert!(app.tracks[idx].show_editor);
        assert!(app.loaded_clip.is_none());
    }

    /// Opening a piano roll hides an open instrument editor.
    #[test]
    pub(crate) fn opening_a_piano_roll_hides_an_open_instrument_editor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        assert!(
            app.tracks[idx].show_editor,
            "add_track should have opened it"
        );

        app.create_midi_clip(None);
        assert!(
            !app.tracks[idx].show_editor,
            "opening the piano roll should hide the instrument editor"
        );
    }

    #[test]
    pub(crate) fn recompute_daw_mutes_silences_every_other_track_while_one_is_soloed() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::Sampler);
        let b = app.add_track(InstrumentKind::Sampler);
        let c = app.add_track(InstrumentKind::Sampler);

        app.tracks[b].solo = true;
        app.recompute_daw_mutes();
        assert!(
            app.tracks[a].daw_muted && app.tracks[a].effective_muted(),
            "not soloed -> silenced"
        );
        assert!(
            !app.tracks[b].daw_muted && !app.tracks[b].effective_muted(),
            "the soloed track itself must stay audible"
        );
        assert!(app.tracks[c].daw_muted && app.tracks[c].effective_muted());

        // Unsoloing must un-silence everyone.
        app.tracks[b].solo = false;
        app.recompute_daw_mutes();
        assert!(!app.tracks[a].daw_muted);
        assert!(!app.tracks[c].daw_muted);
    }

    #[test]
    pub(crate) fn recompute_daw_mutes_is_not_exclusive_two_soloed_tracks_both_stay_audible() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::Sampler);
        let b = app.add_track(InstrumentKind::Sampler);
        let c = app.add_track(InstrumentKind::Sampler);

        app.tracks[a].solo = true;
        app.tracks[c].solo = true;
        app.recompute_daw_mutes();
        assert!(!app.tracks[a].daw_muted);
        assert!(
            app.tracks[b].daw_muted,
            "the only non-soloed track of the three"
        );
        assert!(!app.tracks[c].daw_muted);
    }

    #[test]
    pub(crate) fn toggle_solo_exclusive_replaces_the_previously_soloed_track() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::Sampler);
        let b = app.add_track(InstrumentKind::Sampler);

        app.toggle_solo_exclusive(a);
        assert!(app.tracks[a].solo);
        assert!(!app.tracks[b].solo);

        app.toggle_solo_exclusive(b);
        assert!(
            !app.tracks[a].solo,
            "soloing b should have replaced a's solo, not added to it"
        );
        assert!(app.tracks[b].solo);
        assert!(
            app.tracks[a].daw_muted,
            "daw_muted recomputed after the switch"
        );
        assert!(!app.tracks[b].daw_muted);
    }

    #[test]
    pub(crate) fn toggle_solo_exclusive_on_the_sole_soloed_track_turns_solo_off() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::Sampler);
        let b = app.add_track(InstrumentKind::Sampler);

        app.toggle_solo_exclusive(a);
        app.toggle_solo_exclusive(a);
        assert!(!app.tracks[a].solo);
        assert!(!app.tracks[b].solo);
        assert!(
            !app.tracks[a].daw_muted && !app.tracks[b].daw_muted,
            "nothing soloed -> nothing daw-muted"
        );
    }

    #[test]
    pub(crate) fn toggle_solo_exclusive_on_a_preexisting_multi_solo_set_collapses_to_one() {
        // A multi-solo set built some other way than the button (solo
        // itself stays additive at the model level, per
        // `recompute_daw_mutes`'s own doc comment) still collapses to
        // just the clicked track on the next button click.
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::Sampler);
        let b = app.add_track(InstrumentKind::Sampler);
        let c = app.add_track(InstrumentKind::Sampler);
        app.tracks[a].solo = true;
        app.tracks[b].solo = true;

        app.toggle_solo_exclusive(c);
        assert!(!app.tracks[a].solo);
        assert!(!app.tracks[b].solo);
        assert!(app.tracks[c].solo);
    }

    #[test]
    pub(crate) fn a_users_own_mute_survives_soloing_a_different_track_and_unsoloing_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::Sampler);
        let b = app.add_track(InstrumentKind::Sampler);

        app.tracks[a].muted = true; // user-muted, independent of any solo
        app.tracks[b].solo = true;
        app.recompute_daw_mutes();
        assert!(
            app.tracks[a].muted,
            "the user's own mute must never be touched by solo logic"
        );

        app.tracks[b].solo = false;
        app.recompute_daw_mutes();
        assert!(
            app.tracks[a].muted,
            "still muted by the user after solo is toggled off again"
        );
        assert!(app.tracks[a].effective_muted());
    }
}

#[cfg(test)]
mod instrument_naming_tests {
    use super::*;

    #[test]
    pub(crate) fn loading_the_same_instrument_twice_postfixes_rather_than_prefixes() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::Sampler);
        let idx_b = app.add_track(InstrumentKind::Sampler);
        assert_ne!(app.tracks[idx_a].name, app.tracks[idx_b].name);
        assert!(
            !app.tracks[idx_b].name.starts_with("0. "),
            "expected postfixed naming like MIDI clips, not the old '0. Name' prefix scheme"
        );
        assert!(
            app.tracks[idx_b].name.starts_with(&app.tracks[idx_a].name),
            "expected the second instance's name to extend the first's, e.g. 'Sampler 2'"
        );
    }
}

#[cfg(test)]
mod track_kind_tests {
    use super::*;

    #[test]
    pub(crate) fn adding_a_bus_track_sets_bus_kind_and_no_instrument() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        assert!(app.tracks[idx].kind == TrackKind::Bus);
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
    }

    #[test]
    pub(crate) fn selecting_any_track_never_changes_the_browser_tab() {
        // Track selection used to jump the Browser to a "relevant" tab;
        // nothing in the Tracks pane may change the Browser tab.
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let instrument_idx = app.add_track(InstrumentKind::Sampler);
        let sample_idx = app.add_track(InstrumentKind::Sample);

        app.left_tab = ui::LeftTab::Clips;
        app.select_track(sample_idx);
        assert_eq!(
            app.left_tab,
            ui::LeftTab::Clips,
            "selecting a Sample track must not disturb an unrelated tab choice"
        );

        app.left_tab = ui::LeftTab::Clips;
        app.select_track(instrument_idx);
        assert_eq!(
            app.left_tab,
            ui::LeftTab::Clips,
            "selecting an Instrument track must not disturb an unrelated tab choice"
        );
    }

    #[test]
    pub(crate) fn only_an_empty_click_steers_the_browser_tab() {
        // Selection never moves the tab (above); the empty-space clicks that
        // do are tested through the real panes in `ui/tracks.rs` (lanes and
        // the headers below the last track) and `ui/effect_drop_tests.rs`
        // (the Filters & Effects background).
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        app.left_tab = ui::LeftTab::Web;
        app.click_track(idx, crate::track_selection::ClickMods::Plain);
        assert_eq!(app.left_tab, ui::LeftTab::Web);
    }

    #[test]
    pub(crate) fn loading_a_real_instrument_resets_kind_to_instrument() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        assert!(app.tracks[idx].kind == TrackKind::Bus);

        app.change_instrument(idx, InstrumentKind::Sampler);

        assert!(
            app.tracks[idx].kind == TrackKind::Instrument,
            "loading a real instrument onto a former bus track must clear its Bus kind"
        );
    }

    #[test]
    pub(crate) fn changing_an_instrument_track_to_bus_clears_its_instrument() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(app.tracks[idx].kind == TrackKind::Instrument);

        app.change_instrument(idx, InstrumentKind::Bus);

        assert!(app.tracks[idx].kind == TrackKind::Bus);
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
    }

    #[test]
    pub(crate) fn undo_after_adding_a_bus_track_restores_its_kind_through_the_snapshot_roundtrip() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        app.add_track(InstrumentKind::Sampler);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        assert!(app.tracks[bus_idx].kind == TrackKind::Bus);

        app.remove_track(bus_idx);
        assert!(
            app.tracks.iter().all(|t| t.kind != TrackKind::Bus),
            "expected the bus track to be gone after removal"
        );

        app.undo();
        assert!(
            app.tracks.iter().any(|t| t.kind == TrackKind::Bus),
            "expected undo to restore the removed bus track, kind included"
        );
    }

    #[test]
    pub(crate) fn clear_incoming_connections_never_reroutes_the_freed_tracks_to_master() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let synth_idx = app.add_track(InstrumentKind::Sampler);
        let bus_id = app.tracks[bus_idx].id;
        app.tracks[synth_idx].route_targets = vec![RouteEdge {
            target: RouteTarget::Track(bus_id),
            gain: 100.0,
        }];

        app.clear_incoming_connections(bus_id);

        assert!(app.tracks[synth_idx].route_targets.is_empty(), "clearing incoming connections must leave the freed track with no route at all, not silently fall back to Master");
    }

    #[test]
    pub(crate) fn deleting_a_bus_leaves_tracks_that_only_routed_into_it_with_no_route() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let synth_idx = app.add_track(InstrumentKind::Sampler);
        let bus_id = app.tracks[bus_idx].id;
        app.tracks[synth_idx].route_targets = vec![RouteEdge {
            target: RouteTarget::Track(bus_id),
            gain: 100.0,
        }];

        app.remove_track(bus_idx);

        let synth = app
            .tracks
            .iter()
            .find(|t| t.id != bus_id)
            .expect("the synth track should still be there");
        assert!(synth.route_targets.is_empty(), "deleting a bus must leave tracks that only routed into it with no route at all, not silently fall back to Master");
    }

    #[test]
    pub(crate) fn a_sample_track_has_no_instrument() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        assert!(app.tracks[idx].kind == TrackKind::Sample);
        // The clip player is its only sound source.
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
        assert!(!app.tracks[idx].show_editor, "nothing to open an editor on");
        assert_eq!(app.tracks[idx].name, "Samples");
    }

    #[test]
    pub(crate) fn adding_a_recording_track_sets_recording_kind_with_no_instrument() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Recording);
        assert!(app.tracks[idx].kind == TrackKind::Recording);
        // Recording is a Samples track plus the recording workflow: its
        // slot is empty like a plain Samples track's.
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
        assert_eq!(app.tracks[idx].name, "Record");
        assert!(
            app.tracks[idx].audio_input.is_none(),
            "a fresh Recording track starts unconnected"
        );
    }

    #[test]
    pub(crate) fn recording_track_supports_sample_clips_the_same_as_a_samples_track() {
        // The structural guarantee behind the two-kind split: anything
        // gated on `supports_sample_clips` must treat Sample and
        // Recording identically.
        assert!(TrackKind::Sample.supports_sample_clips());
        assert!(TrackKind::Recording.supports_sample_clips());
        assert!(!TrackKind::Instrument.supports_sample_clips());
        assert!(!TrackKind::Bus.supports_sample_clips());
        assert!(!TrackKind::Automation.supports_sample_clips());
    }

    #[test]
    pub(crate) fn loading_a_real_instrument_resets_a_sample_track_to_instrument_kind() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        assert!(app.tracks[idx].kind == TrackKind::Sample);

        app.change_instrument(idx, InstrumentKind::Sampler);

        assert!(
            app.tracks[idx].kind == TrackKind::Instrument,
            "loading a real instrument onto a former sample track must clear its Sample kind"
        );
    }

    #[test]
    pub(crate) fn changing_a_recording_track_away_disconnects_its_input() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Recording);
        app.tracks[idx].audio_input = Some(AudioInputBinding {
            source_id: "s".to_string(),
            source_channels: 2,
            channels: crate::audio_input::InputChannels::Stereo(0, 1),
            display_name: "Test".to_string(),
            arm: ArmState::Off,
        });

        app.change_instrument(idx, InstrumentKind::Sampler);

        assert!(app.tracks[idx].kind == TrackKind::Instrument);
        assert!(
            app.tracks[idx].audio_input.is_none(),
            "a Samples/Instrument/Bus track must never carry a stale input binding from a former Recording track"
        );
    }

    #[test]
    pub(crate) fn changing_an_instrument_track_to_sample_empties_its_slot() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(app.tracks[idx].kind == TrackKind::Instrument);

        app.change_instrument(idx, InstrumentKind::Sample);

        assert!(app.tracks[idx].kind == TrackKind::Sample);
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
        assert!(app.tracks[idx].groovebox.is_none());
    }

    #[test]
    pub(crate) fn bus_and_sample_tracks_get_distinct_names_from_each_other() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let sample_idx = app.add_track(InstrumentKind::Sample);
        assert_eq!(app.tracks[bus_idx].name, "Bus");
        assert_eq!(app.tracks[sample_idx].name, "Samples");
    }

    #[test]
    pub(crate) fn strip_slim_prefix_trims_only_a_leading_slimphonic() {
        assert_eq!(
            SlimphonicApp::strip_slim_prefix("Slim Parametric EQ"),
            "Parametric EQ"
        );
        assert_eq!(SlimphonicApp::strip_slim_prefix("Slim Delay"), "Delay");
        // Third-party names are untouched.
        assert_eq!(SlimphonicApp::strip_slim_prefix("Surge XT"), "Surge XT");
        // Only with the separating space.
        assert_eq!(
            SlimphonicApp::strip_slim_prefix("SlimSomething"),
            "SlimSomething"
        );
    }

    #[test]
    pub(crate) fn adding_a_bundled_effect_names_its_chain_slot_without_the_slimphonic_prefix() {
        let Some(eq_info) = clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Parametric EQ")
        else {
            eprintln!("skipping: Slim Parametric EQ not found by scan_plugins (build plugins/slimphonic_parametric_eq first)");
            return;
        };
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let handle = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(eq_info)));
        let slots = handle.effects.snapshot();
        let slot = slots
            .first()
            .expect("the EQ should have loaded into a slot");
        assert_eq!(
            slot.display_name, "Parametric EQ",
            "the chain slot's own label should have the redundant 'Slim' prefix trimmed off"
        );
    }

    fn app_with_eq_on_a_synth_track() -> Option<(SlimphonicApp, usize, Arc<effects::EffectSlot>)> {
        let Some(eq_info) = clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Parametric EQ")
        else {
            eprintln!("skipping: Slim Parametric EQ not found by scan_plugins (build plugins/slimphonic_parametric_eq first)");
            return None;
        };
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let handle = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(eq_info)));
        let slot = handle.effects.snapshot()[0].clone();
        // Drain the load's own touch so the poll's is the first one seen.
        let _ = parameters::take_pending_touch();
        Some((app, idx, slot))
    }

    #[test]
    pub(crate) fn polling_adopts_a_parameter_the_plugin_changed_itself_and_records_a_touch() {
        let Some((mut app, idx, slot)) = app_with_eq_on_a_synth_track() else {
            return;
        };
        let before = slot.controls[1].value.get();
        assert!(!slot.controls[1].is_automation_overridden());
        let target = if before > 1000.0 { 440.0 } else { 2000.0 };
        slot.with_clap_effect_mut(|e| e.inject_param_value_for_test(1, target));
        // Our own EQ doesn't echo the change back as an output event, so
        // this exercises the plain round-robin path.
        slot.readouts.take_params_dirty();
        for _ in 0..64 {
            app.ui_time += PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS;
            app.poll_plugin_params();
            if (slot.controls[1].value.get() - target).abs() < 1.0 {
                break;
            }
        }
        assert!(
            (slot.controls[1].value.get() - target).abs() < 1.0,
            "the DAW-side control should follow the plugin's own value {target}, got {}",
            slot.controls[1].value.get()
        );
        assert!(
            slot.controls[1].is_automation_overridden(),
            "a change in the plugin's own GUI takes the parameter over from automation"
        );
        let track_id = app.tracks[idx].id;
        match parameters::take_pending_touch() {
            Some(parameters::PendingTouch::Resolved(id, name)) => {
                assert_eq!(
                    id,
                    parameters::ParameterId::PluginParam(
                        parameters::ParameterOwner::TrackEffect(track_id, slot.id),
                        1
                    )
                );
                assert!(
                    name.ends_with("— Parametric EQ — Band 1 Freq"),
                    "unexpected touch name {name:?}"
                );
            }
            _ => panic!("expected a resolved touch"),
        }
    }

    #[test]
    pub(crate) fn polling_follows_an_instrument_parameter_too() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let _ = parameters::take_pending_touch();
        let track = app.tracks[idx].track.clone();
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected Clap slot")
        };
        let handle = handle.clone();
        let (index, ctl) = handle
            .controls
            .iter()
            .enumerate()
            .find(|(_, c)| c.has_name("Osc 3 Unison Voices"))
            .expect("the synth exposes its unison voice count");
        let target = if ctl.value.get() > 2.5 { 1.0 } else { 4.0 };
        track.with_clap_instrument_mut(|i| i.inject_param_value_for_test(index, target));
        track.instrument_readouts().mark_params_dirty();
        assert!(!ctl.is_automation_overridden());
        app.poll_plugin_params();
        assert!(
            (ctl.value.get() - target).abs() < 1e-3,
            "instrument control should follow the plugin's own value {target}, got {}",
            ctl.value.get()
        );
        assert!(
            ctl.is_automation_overridden(),
            "adoption latches the override"
        );
        let track_id = app.tracks[idx].id;
        match parameters::take_pending_touch() {
            Some(parameters::PendingTouch::Resolved(id, name)) => {
                assert_eq!(
                    id,
                    parameters::ParameterId::PluginParam(
                        parameters::ParameterOwner::Instrument(track_id),
                        index
                    )
                );
                assert!(
                    name.ends_with("— Osc 3 Unison Voices"),
                    "unexpected touch name {name:?}"
                );
            }
            _ => panic!("expected a resolved touch"),
        }
    }

    #[test]
    pub(crate) fn a_dirty_instance_is_polled_in_full_within_one_frame() {
        let Some((mut app, _idx, slot)) = app_with_eq_on_a_synth_track() else {
            return;
        };
        let last = slot.controls.len() - 1;
        let before = slot.controls[last].value.get();
        let target = if before > 0.5 { 0.0 } else { 1.0 };
        slot.with_clap_effect_mut(|e| e.inject_param_value_for_test(last, target));
        slot.readouts.mark_params_dirty();
        let polled = app.poll_plugin_params();
        assert!(
            polled >= slot.controls.len(),
            "a dirty instance should have every control read, polled {polled}"
        );
        assert!(
            (slot.controls[last].value.get() - target).abs() < 1e-3,
            "the last control should be adopted in the same frame, got {}",
            slot.controls[last].value.get()
        );
    }

    #[test]
    pub(crate) fn an_idle_poll_stays_within_its_budget_and_wraps() {
        let Some((mut app, _idx, _slot)) = app_with_eq_on_a_synth_track() else {
            return;
        };
        app.playing = false;
        for _ in 0..20 {
            app.ui_time += PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS;
            assert!(app.poll_plugin_params() <= PARAM_POLL_BUDGET_IDLE);
        }
        app.playing = true;
        app.ui_time += PARAM_POLL_ROUND_ROBIN_INTERVAL_SECS;
        assert!(app.poll_plugin_params() <= PARAM_POLL_BUDGET_PLAYING);
    }

    /// Frames faster than the round-robin clock read nothing from a plugin
    /// that reported no change of its own, however many frames there are.
    #[test]
    pub(crate) fn the_round_robin_share_runs_on_a_clock_not_per_frame() {
        let Some((mut app, idx, slot)) = app_with_eq_on_a_synth_track() else {
            return;
        };
        slot.readouts.take_params_dirty();
        app.tracks[idx]
            .track
            .instrument_readouts()
            .take_params_dirty();
        app.playing = false;
        app.ui_time = 10.0;
        assert_eq!(app.poll_plugin_params(), PARAM_POLL_BUDGET_IDLE);
        // A 240 Hz display's frames within one interval.
        for _ in 0..10 {
            app.ui_time += 1.0 / 240.0;
            assert_eq!(app.poll_plugin_params(), 0, "an idle plugin isn't asked");
        }
        app.ui_time = 11.0;
        assert_eq!(app.poll_plugin_params(), PARAM_POLL_BUDGET_IDLE);
    }

    /// The round-robin sweep passes hidden controls over (VST3 MIDI
    /// proxies) without spending its budget on them.
    #[test]
    pub(crate) fn the_round_robin_sweep_skips_hidden_controls() {
        let Some((mut app, idx, slot)) = app_with_eq_on_a_synth_track() else {
            return;
        };
        slot.readouts.take_params_dirty();
        let track = &app.tracks[idx];
        track.track.instrument_readouts().take_params_dirty();
        let instrument_controls = match &track.slot {
            InstrumentSlot::Plugin(handle) => handle.controls.clone(),
            _ => panic!("a CLAP synth"),
        };
        for control in instrument_controls.iter().chain(&slot.controls[1..]) {
            let meta = control.meta();
            control.set_meta(effects::ControlMeta {
                flags: meta.flags.with_hidden(),
                ..meta
            });
        }
        app.playing = false;
        app.ui_time = 10.0;
        assert_eq!(app.poll_plugin_params(), 1, "the one visible control");
    }

    #[test]
    pub(crate) fn a_pending_host_write_is_not_clobbered_by_the_poll() {
        let Some((mut app, _idx, slot)) = app_with_eq_on_a_synth_track() else {
            return;
        };
        // A knob drag the audio thread hasn't processed yet.
        slot.controls[1].value.set(3000.0);
        slot.readouts.mark_params_dirty();
        app.poll_plugin_params();
        assert_eq!(slot.controls[1].value.get(), 3000.0);
    }

    #[test]
    pub(crate) fn adding_a_bundled_instrument_track_by_discovery_names_it_without_the_slimphonic_prefix(
    ) {
        let Some(info) = clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.is_instrument() && p.name == "Slim Drum Kit")
        else {
            eprintln!("skipping: Slim Drum Kit not found by scan_plugins (build plugins/slimphonic_drumkit first)");
            return;
        };
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
        assert_eq!(app.tracks[idx].name, "Drum Kit", "a track named after a discovered bundled instrument should have the redundant 'Slim' prefix trimmed off");
    }

    /// An open rename stays on its own track when an earlier track is
    /// removed (the deferred `pending_track_removal` path), and closes
    /// when its own track goes.
    #[test]
    fn an_open_track_rename_follows_its_track_across_a_removal() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let first = app.add_track(InstrumentKind::TriadicSynth);
        let second = app.add_track(InstrumentKind::TriadicSynth);
        let second_id = app.tracks[second].id;
        app.track_rename.start(second_id, "x".to_string());
        app.finish_remove_track(first);
        assert_eq!(app.track_rename.target(), Some(&second_id));
        app.finish_remove_track(0);
        assert_eq!(app.track_rename.target(), None);
    }

    /// Renaming a track into another track's name used to leave two
    /// identical names (reported as "renaming spawned an extra track").
    /// Drives the real UI across two frames, since a `TextEdit` surrenders
    /// focus the frame after it's requested.
    #[test]
    pub(crate) fn renaming_a_track_to_a_colliding_name_is_uniquified_not_left_duplicated() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx_a = app.add_track(InstrumentKind::TriadicSynth);
        let idx_b = app.add_track(InstrumentKind::TriadicSynth);
        assert_eq!(app.tracks[idx_a].name, "Triadic Synth");
        assert_eq!(app.tracks[idx_b].name, "Triadic Synth 1");

        // Frame 1: start renaming; focus lands next frame.
        app.track_rename
            .start(app.tracks[idx_a].id, "Triadic Synth".to_string());
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_central_panel(ctx);
        });

        // Frame 2: set a colliding name and press Enter for real.
        *app.track_rename.buffer_mut() = "Triadic Synth 1".to_string();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| {
            app.draw_central_panel(ctx);
        });

        assert_eq!(
            app.tracks.len(),
            2,
            "renaming a track must never change the track count"
        );
        assert_eq!(
            app.tracks[idx_b].name, "Triadic Synth 1",
            "the other track's own name must stay untouched"
        );
        assert_ne!(app.tracks[idx_a].name, "Triadic Synth 1", "renaming into a name that collides with another track must not leave two tracks reading the same name");
        assert!(
            app.track_rename.target().is_none(),
            "committing the rename should exit rename mode"
        );
    }

    /// A track name with spaces and digits used to fail the (letters and
    /// digits only) validator and the rename was silently dropped.
    #[test]
    pub(crate) fn renaming_a_track_accepts_spaces_and_digits() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);

        app.track_rename
            .start(app.tracks[idx].id, "Triadic Synth".to_string());
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_central_panel(ctx);
        });

        *app.track_rename.buffer_mut() = "  Lead Synth 2 (DI)  ".to_string();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| {
            app.draw_central_panel(ctx);
        });

        assert_eq!(app.tracks[idx].name, "Lead Synth 2 (DI)");
        assert!(app.track_rename.target().is_none());
    }

    /// Confirming a rename with Enter also activated the Browser's stale
    /// sample selection ("pressing Enter sometimes generates a new
    /// track"); `browser_active` gates that now.
    #[test]
    pub(crate) fn confirming_a_track_rename_does_not_also_add_a_track_from_a_stale_browser_selection(
    ) {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx_a = app.add_track(InstrumentKind::TriadicSynth);
        assert_eq!(app.tracks.len(), 1);

        // A stale sample selection with the Browser inactive.
        app.sample_libraries.push(ui::SampleLibrary::new(
            "Test".to_string(),
            std::path::PathBuf::from("/nonexistent-test-library"),
        ));
        app.browser_selection.sample = Some(std::path::PathBuf::from(
            "/nonexistent-test-library/kick.wav",
        ));
        app.browser_active = false;

        // Frame 1: start renaming.
        app.track_rename
            .start(app.tracks[idx_a].id, "Triadic Synth".to_string());
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_file_browser(ctx);
            app.draw_central_panel(ctx);
        });

        // Frame 2: confirm with Enter, drawing the Browser too.
        *app.track_rename.buffer_mut() = "Lead".to_string();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| {
            app.draw_file_browser(ctx);
            app.draw_central_panel(ctx);
        });

        assert_eq!(
            app.tracks.len(),
            1,
            "confirming a rename must never also add a track from a stale Browser selection"
        );
        assert_eq!(
            app.tracks[idx_a].name, "Lead",
            "the rename itself must still go through normally"
        );
        assert_eq!(
            app.browser_selection.sample,
            Some(std::path::PathBuf::from("/nonexistent-test-library/kick.wav")),
            "the Browser's own selection must be left exactly where it was, ready to resume once the user clicks back into it"
        );
    }

    /// The collision test for a Bus track (suspected of still spawning an
    /// extra track).
    #[test]
    pub(crate) fn renaming_a_bus_track_to_a_colliding_name_is_uniquified_not_duplicated() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx_a = app.add_track(InstrumentKind::Bus);
        let idx_b = app.add_track(InstrumentKind::Bus);
        assert_eq!(app.tracks[idx_a].name, "Bus");
        assert_eq!(app.tracks[idx_b].name, "Bus 1");
        let total_before = app.tracks.len();

        app.track_rename
            .start(app.tracks[idx_a].id, "Bus".to_string());
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_central_panel(ctx);
        });

        *app.track_rename.buffer_mut() = "Bus 1".to_string();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| {
            app.draw_central_panel(ctx);
        });

        assert_eq!(
            app.tracks.len(),
            total_before,
            "renaming a Bus track must never change the track count"
        );
        assert!(
            app.tracks.iter().all(|t| t.kind != TrackKind::Instrument),
            "renaming a Bus track must never create a new Instrument track"
        );
        assert_eq!(
            app.tracks[idx_b].name, "Bus 1",
            "the other track's own name must stay untouched"
        );
        assert_ne!(app.tracks[idx_a].name, "Bus 1", "renaming into a name that collides with another track must not leave two tracks reading the same name");
        assert!(
            app.track_rename.target().is_none(),
            "committing the rename should exit rename mode"
        );
    }

    /// Same as the Bus test above, for an Automation track.
    #[test]
    pub(crate) fn renaming_an_automation_track_to_a_colliding_name_is_uniquified_not_duplicated() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx_a = app.add_automation_track();
        let idx_b = app.add_automation_track();
        assert_eq!(app.tracks[idx_a].name, "Automation");
        assert_eq!(app.tracks[idx_b].name, "Automation 1");
        let total_before = app.tracks.len();

        app.track_rename
            .start(app.tracks[idx_a].id, "Automation".to_string());
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_central_panel(ctx);
        });

        *app.track_rename.buffer_mut() = "Automation 1".to_string();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| {
            app.draw_central_panel(ctx);
        });

        assert_eq!(
            app.tracks.len(),
            total_before,
            "renaming an Automation track must never change the track count"
        );
        assert!(
            app.tracks.iter().all(|t| t.kind != TrackKind::Instrument),
            "renaming an Automation track must never create a new Instrument track"
        );
        assert_eq!(
            app.tracks[idx_b].name, "Automation 1",
            "the other track's own name must stay untouched"
        );
        assert_ne!(app.tracks[idx_a].name, "Automation 1", "renaming into a name that collides with another track must not leave two tracks reading the same name");
        assert!(
            app.track_rename.target().is_none(),
            "committing the rename should exit rename mode"
        );
    }
}

#[cfg(test)]
mod instrument_editor_lifecycle_tests {
    use super::*;

    #[test]
    pub(crate) fn hide_editor_is_a_no_op_when_there_was_never_a_native_gui_to_hide() {
        // The Sampler has no `clap.gui`: hiding must not panic or start the
        // destroy clock.
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        app.tracks[idx].hide_editor(42.0);
        assert!(app.tracks[idx].embedded_gui.is_none());
        assert!(!app.tracks[idx].show_editor);
        assert!(
            app.tracks[idx].gui_hidden_since.is_none(),
            "nothing hidden, no clock"
        );
    }
}

/// Undo/redo keeps every live instrument whose identity didn't change:
/// no reload, no editor popping up, plugin state beyond its parameters
/// intact (`restore_snapshot`).
#[cfg(test)]
mod undo_reuse_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;

    fn triadic_path() -> &'static Path {
        Path::new(crate::BUNDLED_TRIADIC_SYNTH_PATH)
    }

    fn add_triadic(app: &mut SlimphonicApp) -> usize {
        app.add_track_with_clap_plugin(
            triadic_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            "Slim Triadic Synth",
        )
    }

    fn clap_handle(app: &SlimphonicApp, idx: usize) -> Arc<InstrumentHandle> {
        match &app.tracks[idx].slot {
            InstrumentSlot::Plugin(handle) => handle.clone(),
            _ => panic!("track {idx} has no CLAP instrument"),
        }
    }

    #[test]
    fn undoing_a_clip_move_keeps_every_instrument_and_its_editor_state() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let clip = app.create_kept_midi_clip(None);
        let a = add_triadic(&mut app);
        let b = add_triadic(&mut app);
        // Picking B opened its editor and hid A's.
        assert!(!app.tracks[a].show_editor && app.tracks[b].show_editor);
        app.create_midi_instance(a, clip, 0.0);
        let inst = app.tracks[a].midi_instances[0].id;
        let control = clap_handle(&app, a).controls[0].clone();
        control.value.set(0.25);
        let handles: Vec<_> = app.tracks.iter().map(|t| t.track.clone()).collect();
        let slots: Vec<_> = (0..2).map(|i| clap_handle(&app, i)).collect();

        app.move_midi_instance(a, inst, a, 8.0, false);
        control.value.set(0.75);
        app.undo();

        assert_eq!(app.tracks[a].midi_instances[0].start_beat, 0.0);
        for i in 0..2 {
            assert!(
                Arc::ptr_eq(&app.tracks[i].track, &handles[i]),
                "track {i} kept"
            );
            assert!(
                Arc::ptr_eq(&clap_handle(&app, i), &slots[i]),
                "instrument {i} kept"
            );
        }
        assert!(!app.tracks[a].show_editor, "a hidden editor stays hidden");
        assert!(app.tracks[b].show_editor, "an open editor stays open");
        assert_eq!(
            control.value.get(),
            0.75,
            "a knob changed since belongs to its editor's undo, not the app's"
        );

        app.redo();
        assert_eq!(app.tracks[a].midi_instances[0].start_beat, 8.0);
        for i in 0..2 {
            assert!(Arc::ptr_eq(&app.tracks[i].track, &handles[i]));
            assert!(Arc::ptr_eq(&clap_handle(&app, i), &slots[i]));
        }
        assert!(!app.tracks[a].show_editor && app.tracks[b].show_editor);
        assert_eq!(control.value.get(), 0.75);
    }

    /// Each instrument editor window has its own parameter undo: undoing
    /// in one synth's window leaves another synth, and the app's own
    /// undo stack, alone; and an app undo leaves the knob alone.
    #[test]
    fn a_synth_windows_undo_touches_only_its_own_instrument() {
        use crate::param_undo::{GestureInput, ParamUndo};
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let a = add_triadic(&mut app);
        let b = add_triadic(&mut app);
        let (ha, hb) = (clap_handle(&app, a), clap_handle(&app, b));
        let app_undo_depth = app.app_undo_stack.len();
        let up = GestureInput::default();
        for (idx, handle, value) in [(a, &ha, 0.3), (b, &hb, 0.6)] {
            let track = &mut app.tracks[idx];
            track.param_undo.bind(&handle.controls);
            let before = ParamUndo::snapshot(&handle.controls);
            crate::parameters::apply_user_edit(&handle.controls[0], value);
            track.param_undo.observe(&before, &handle.controls, up);
        }
        let start_b = ParamUndo::snapshot(&hb.controls);

        assert!(app.tracks[a].param_undo.undo(&ha.controls, None));
        assert_ne!(ha.controls[0].value.get(), 0.3, "A's knob went back");
        assert_eq!(ParamUndo::snapshot(&hb.controls), start_b, "B untouched");
        assert_eq!(app.app_undo_stack.len(), app_undo_depth);

        // A structural edit and its app undo leave both knobs as they are.
        let a_now = ha.controls[0].value.get();
        app.add_track(InstrumentKind::Sampler);
        app.undo();
        assert_eq!(ha.controls[0].value.get(), a_now);
        assert_eq!(hb.controls[0].value.get(), 0.6);
        assert!(app.tracks[b].param_undo.can_undo(), "B's history kept");
    }

    /// An editor-window undo and redo reach the plugin itself, the way a
    /// knob turn does.
    #[test]
    fn a_synth_window_undo_and_redo_reach_the_plugin() {
        use crate::param_undo::{GestureInput, ParamUndo};
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = add_triadic(&mut app);
        let handle = clap_handle(&app, idx);
        let control = &handle.controls[0];
        let original = control.value.get();
        let edited = control.min() + (control.max() - control.min()) * 0.37;
        assert!((edited - original).abs() > 1e-3, "a real change");
        let plugin_value = |app: &SlimphonicApp| {
            let track = &app.tracks[idx].track;
            track
                .save_instrument_state(None)
                .and_then(crate::plugin_source::SavedPluginState::into_clap);
            track
                .with_clap_main_thread(|m| m.live_param_value(0))
                .flatten()
                .expect("the plugin reads its param")
        };

        let undo = &mut app.tracks[idx].param_undo;
        undo.bind(&handle.controls);
        let before = ParamUndo::snapshot(&handle.controls);
        crate::parameters::apply_user_edit(control, edited);
        undo.observe(&before, &handle.controls, GestureInput::default());
        assert!((plugin_value(&app) - edited).abs() < 1e-4);

        assert!(app.tracks[idx].param_undo.undo(&handle.controls, None));
        assert!(
            (plugin_value(&app) - original).abs() < 1e-4,
            "undo reached it"
        );
        assert!(app.tracks[idx].param_undo.redo(&handle.controls, None));
        assert!(
            (plugin_value(&app) - edited).abs() < 1e-4,
            "redo reached it"
        );
    }

    /// Replacing the instrument starts its window's undo history afresh.
    #[test]
    fn a_replaced_instrument_starts_an_empty_param_history() {
        use crate::param_undo::{GestureInput, ParamUndo};
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = add_triadic(&mut app);
        let handle = clap_handle(&app, idx);
        let undo = &mut app.tracks[idx].param_undo;
        undo.bind(&handle.controls);
        let before = ParamUndo::snapshot(&handle.controls);
        crate::parameters::apply_user_edit(&handle.controls[0], 0.4);
        undo.observe(&before, &handle.controls, GestureInput::default());
        assert!(undo.can_undo());

        app.change_instrument_to_clap_plugin(
            idx,
            triadic_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            "Slim Triadic Synth",
        );
        let fresh = clap_handle(&app, idx);
        let undo = &mut app.tracks[idx].param_undo;
        undo.bind(&fresh.controls);
        assert!(!undo.can_undo());
    }

    #[test]
    fn undoing_an_added_track_removes_only_it_and_redo_never_opens_its_editor() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let a = add_triadic(&mut app);
        let kept = app.tracks[a].track.clone();
        let kept_slot = clap_handle(&app, a);
        add_triadic(&mut app);
        assert_eq!(app.tracks.len(), 2);

        app.undo();
        assert_eq!(app.tracks.len(), 1);
        assert!(Arc::ptr_eq(&app.tracks[0].track, &kept));
        assert!(Arc::ptr_eq(&clap_handle(&app, 0), &kept_slot));
        assert_eq!(app.retired_tracks.len(), 1, "dropped a frame later");
        assert!(
            !app.retired_tracks[0].show_editor,
            "its editor closed first"
        );

        app.redo();
        assert_eq!(app.tracks.len(), 2);
        assert!(Arc::ptr_eq(&app.tracks[0].track, &kept));
        assert!(Arc::ptr_eq(&clap_handle(&app, 0), &kept_slot));
        assert_eq!(
            clap_handle(&app, 1).plugin_id(),
            crate::BUNDLED_TRIADIC_SYNTH_ID
        );
        assert!(
            app.tracks.iter().all(|t| !t.show_editor),
            "redo must not open an editor"
        );
    }

    /// The committed `drumkit.clap` also plays as the Groovebox, under its own id, with its
    /// own panel, and the Browser lists both.
    #[test]
    fn the_drum_kit_clap_loads_as_the_groovebox_and_both_are_listed() {
        let drumkit = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_drumkit/drumkit.clap");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx =
            app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Groovebox");
        assert_eq!(
            clap_handle(&app, idx).plugin_id(),
            crate::BUNDLED_GROOVEBOX_ID
        );
        let view = crate::ui::instrument_editor_view(&app.tracks[idx]);
        assert_eq!(
            view.bundled_kind,
            Some(crate::ui::effects_ui::BundledInstrumentKind::Groovebox)
        );

        let scanned = crate::clap_host::plugins_in_file(&drumkit).expect("scan");
        let ids: Vec<&str> = scanned.iter().map(|p| p.plugin_id.as_str()).collect();
        assert_eq!(
            ids,
            [crate::BUNDLED_DRUMKIT_ID, crate::BUNDLED_GROOVEBOX_ID]
        );
        let available: Vec<crate::AnyPluginInfo> =
            scanned.into_iter().map(crate::AnyPluginInfo::new).collect();
        let mut warnings = crate::load_safety::LoadWarnings::default();
        let prefs = crate::plugin_prefs::PluginPrefs::from_catalog(
            &crate::web_catalog::manifest::Catalog::embedded(&mut warnings),
        );
        let shown: Vec<String> = prefs
            .displayed_plugins(&available)
            .iter()
            .map(|p| p.key_id().to_string())
            .collect();
        assert!(
            shown.iter().any(|id| id == crate::BUNDLED_DRUMKIT_ID),
            "{shown:?}"
        );
        assert!(
            shown.iter().any(|id| id == crate::BUNDLED_GROOVEBOX_ID),
            "{shown:?}"
        );
    }

    #[test]
    fn undoing_an_instrument_swap_brings_back_the_old_plugin_with_its_state() {
        let drumkit = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_drumkit/drumkit.clap");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        let track_handle = app.tracks[idx].track.clone();
        let wav = temp_wav("undo_swap_drum_pad", 48_000, 4800);
        let stem = wav.file_stem().unwrap().to_string_lossy().to_string();
        let loaded = app.tracks[idx]
            .track
            .with_clap_main_thread(|main| main.load_drum_pad(2, &wav.display().to_string()));
        assert_eq!(loaded, Some(true));
        app.close_editor();

        app.change_instrument_to_clap_plugin(
            idx,
            triadic_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            "Slim Triadic Synth",
        );
        assert_eq!(
            clap_handle(&app, idx).plugin_id(),
            crate::BUNDLED_TRIADIC_SYNTH_ID
        );

        for round in 0..2 {
            app.undo();
            assert_eq!(
                clap_handle(&app, idx).plugin_id(),
                crate::BUNDLED_DRUMKIT_ID
            );
            assert!(Arc::ptr_eq(&app.tracks[idx].track, &track_handle));
            let names = app.tracks[idx].track.note_names_cached();
            assert_eq!(
                crate::midi_clip::note_name_override(38, &names),
                Some(stem.as_str()),
                "round {round}: pad 3 keeps its sample"
            );
            assert!(!app.tracks[idx].show_editor, "undo never opens an editor");

            app.redo();
            assert_eq!(
                clap_handle(&app, idx).plugin_id(),
                crate::BUNDLED_TRIADIC_SYNTH_ID
            );
            assert!(Arc::ptr_eq(&app.tracks[idx].track, &track_handle));
            assert!(!app.tracks[idx].show_editor, "redo never opens an editor");
        }
        std::fs::remove_file(&wav).ok();
    }
}

/// Swapping an instrument gives the new plugin its own editor view: its
/// native GUI if it has one, our panel if bundled, Generic otherwise --
/// never what the outgoing plugin's editor had settled on. Driven through
/// the same `change_instrument_to_clap_plugin` a plugin drop onto a track
/// uses (`ui/tracks/actions.rs`).
#[cfg(test)]
mod instrument_swap_editor_tests {
    use super::*;
    use crate::ui::{instrument_editor_view, BundledInstrumentKind};
    use crate::WrapperTab;

    fn add_triadic(app: &mut SlimphonicApp) -> usize {
        app.add_track_with_clap_plugin(
            Path::new(crate::BUNDLED_TRIADIC_SYNTH_PATH),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            "Slim Triadic Synth",
        )
    }

    fn swap_to_clap(app: &mut SlimphonicApp, idx: usize, path: &Path) {
        let info = crate::clap_host::plugins_in_file(path)
            .unwrap_or_default()
            .into_iter()
            .find(|i| i.is_instrument())
            .expect("an instrument in the file");
        app.change_instrument_to_clap_plugin(idx, &info.path, &info.plugin_id, &info.name);
    }

    fn installed(path: PathBuf) -> Option<PathBuf> {
        if path.exists() {
            Some(path)
        } else {
            eprintln!("skipping: {} not installed", path.display());
            None
        }
    }

    fn vital() -> Option<PathBuf> {
        installed(PathBuf::from(std::env::var_os("HOME")?).join(".clap/Vital.clap"))
    }

    fn surge() -> Option<PathBuf> {
        installed(PathBuf::from("/usr/lib/clap/Surge XT.clap"))
    }

    fn drumkit() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins/slimphonic_drumkit/drumkit.clap")
    }

    /// The editor's per-plugin state all starts over, whatever the old
    /// plugin's editor had: tab choice, undo, and the
    /// viewport itself.
    #[test]
    fn a_swap_resets_every_piece_of_editor_state() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = add_triadic(&mut app);
        let view = instrument_editor_view(&app.tracks[idx]);
        assert_eq!(view.bundled_kind, Some(BundledInstrumentKind::TriadicSynth));
        assert_eq!(view.effective_tab, WrapperTab::Native, "our panel");
        let track = &mut app.tracks[idx];
        track.wrapper_tab = Some(WrapperTab::Generic);
        track.test_note_held = true;
        track.gui_hidden_since = Some(1.0);
        let old_viewport = track.editor_viewport_id();

        swap_to_clap(&mut app, idx, &drumkit());
        let track = &app.tracks[idx];
        assert_eq!(track.wrapper_tab, None);
        assert_eq!(track.gui_hidden_since, None);
        assert!(!track.test_note_held);
        assert!(track.embedded_gui.is_none());
        assert!(!track.param_undo.can_undo());
        assert_ne!(track.editor_viewport_id(), old_viewport, "a fresh window");
        assert!(track.show_editor, "a picked instrument opens its editor");
        let view = instrument_editor_view(track);
        assert_eq!(view.bundled_kind, Some(BundledInstrumentKind::DrumKit));
        assert_eq!(view.effective_tab, WrapperTab::Native, "the Drum Kit panel");
    }

    /// Turning an instrument track into a Bus closes its editor: nothing
    /// is left to edit.
    #[test]
    fn a_swap_to_bus_closes_the_editor() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = add_triadic(&mut app);
        assert!(app.tracks[idx].show_editor);
        let old_viewport = app.tracks[idx].editor_viewport_id();
        app.change_instrument(idx, InstrumentKind::Bus);
        assert!(!app.tracks[idx].show_editor);
        assert_ne!(app.tracks[idx].editor_viewport_id(), old_viewport);
    }

    /// Undoing a swap restores the old plugin with its own default view,
    /// not the tab picked for the one being undone.
    #[test]
    fn undoing_a_swap_gives_the_restored_plugin_its_own_view() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = add_triadic(&mut app);
        swap_to_clap(&mut app, idx, &drumkit());
        app.tracks[idx].wrapper_tab = Some(WrapperTab::Generic);
        app.undo();
        let view = instrument_editor_view(&app.tracks[idx]);
        assert_eq!(view.bundled_kind, Some(BundledInstrumentKind::TriadicSynth));
        assert_eq!(view.effective_tab, WrapperTab::Native);
    }

    /// The reported bug: the Triadic Synth's editor had asked "native
    /// GUI?" (no) and the answer was cached on the track, so Vital dropped
    /// on top of it was shown as its parameter list. Also with the tab
    /// explicitly set to Generic for the Triadic Synth. Heavy (loads
    /// Vital): `cargo test instrument_swap_editor -- --ignored`.
    #[test]
    #[ignore]
    fn triadic_then_swap_to_vital_shows_vitals_own_gui() {
        let Some(vital) = vital() else { return };
        for pick_generic_first in [false, true] {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let idx = add_triadic(&mut app);
            // What the open editor's first frame asks.
            let before = instrument_editor_view(&app.tracks[idx]);
            assert!(!before.gui_supported);
            if pick_generic_first {
                app.tracks[idx].wrapper_tab = Some(WrapperTab::Generic);
            }
            swap_to_clap(&mut app, idx, &vital);
            let view = instrument_editor_view(&app.tracks[idx]);
            assert!(view.gui_supported, "Vital has a native GUI");
            assert_eq!(view.bundled_kind, None);
            assert_eq!(view.effective_tab, WrapperTab::Native);
            assert!(app.tracks[idx].show_editor);

            // And back: our own panel, not an attempt to embed Vital's.
            app.change_instrument_to_clap_plugin(
                idx,
                Path::new(crate::BUNDLED_TRIADIC_SYNTH_PATH),
                crate::BUNDLED_TRIADIC_SYNTH_ID,
                "Slim Triadic Synth",
            );
            let view = instrument_editor_view(&app.tracks[idx]);
            assert!(!view.gui_supported);
            assert_eq!(view.bundled_kind, Some(BundledInstrumentKind::TriadicSynth));
            assert_eq!(view.effective_tab, WrapperTab::Native);
            app.graceful_shutdown_plugins();
        }
    }

    /// Third-party to third-party: Vital to Surge XT stays on a native GUI,
    /// even after the user had picked Generic for Vital.
    #[test]
    #[ignore]
    fn swap_from_vital_to_surge_stays_native() {
        let (Some(vital), Some(surge)) = (vital(), surge()) else {
            return;
        };
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = add_triadic(&mut app);
        swap_to_clap(&mut app, idx, &vital);
        assert!(instrument_editor_view(&app.tracks[idx]).gui_supported);
        app.tracks[idx].wrapper_tab = Some(WrapperTab::Generic);
        swap_to_clap(&mut app, idx, &surge);
        let view = instrument_editor_view(&app.tracks[idx]);
        assert!(view.gui_supported, "Surge XT has a native GUI");
        assert_eq!(view.effective_tab, WrapperTab::Native);
        app.graceful_shutdown_plugins();
    }
}

#[cfg(test)]
pub(crate) mod multi_track_tests {
    use super::*;
    use crate::track_selection::ClickMods;

    /// `n` Bus tracks (no plugins to load), nothing selected, no undo.
    fn app_with_buses(n: usize) -> SlimphonicApp {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        for _ in 0..n {
            app.add_track(InstrumentKind::Bus);
        }
        app.selection = crate::Selection::None;
        app.app_undo_stack.clear();
        app
    }

    fn names(app: &SlimphonicApp) -> Vec<String> {
        app.tracks.iter().map(|t| t.name.clone()).collect()
    }

    /// Selects the tracks at `indices` with Ctrl/Cmd-clicks, in that order.
    fn ctrl_select(app: &mut SlimphonicApp, indices: &[usize]) {
        app.click_track(indices[0], ClickMods::Plain);
        for &i in &indices[1..] {
            app.click_track(i, ClickMods::Toggle);
        }
    }

    #[test]
    fn a_menu_acts_on_the_selection_only_from_a_selected_track() {
        let mut app = app_with_buses(5);
        ctrl_select(&mut app, &[3, 1]);
        assert_eq!(app.menu_targets(3), vec![1, 3], "top to bottom");
        assert_eq!(app.menu_targets(2), vec![2]);
        // A right-click on an unselected track makes it the selection.
        app.right_click_track(2);
        assert_eq!(app.selection, crate::Selection::single(app.tracks[2].id));
        // On a selected one it keeps the selection.
        ctrl_select(&mut app, &[3, 1]);
        let before = app.selection.clone();
        app.right_click_track(1);
        assert_eq!(app.selection, before);
    }

    #[test]
    fn deleting_several_tracks_is_one_undo_step_restoring_order_and_selection() {
        let mut app = app_with_buses(5);
        let order_before = app.track_order();
        let names_before = names(&app);
        ctrl_select(&mut app, &[1, 3, 4]);
        let selection_before = app.selection.clone();
        let targets = app.menu_targets(3);
        app.request_delete_tracks(&targets);
        assert_eq!(app.tracks.len(), 2);
        assert_eq!(app.selection, crate::Selection::None);
        assert_eq!(app.app_undo_stack.len(), 1, "one undo step");

        app.undo();
        assert_eq!(app.track_order(), order_before);
        assert_eq!(names(&app), names_before);
        assert_eq!(app.selection, selection_before);
        assert_eq!(app.focus_track_idx(), Some(4), "the last-clicked track");

        app.redo();
        assert_eq!(app.tracks.len(), 2);
    }

    #[test]
    fn renaming_several_tracks_is_one_undo_step_with_unique_names() {
        let mut app = app_with_buses(4);
        let names_before = names(&app);
        ctrl_select(&mut app, &[2, 0]);
        let selection_before = app.selection.clone();
        let targets = app.menu_targets(0);
        app.rename_tracks(&targets, "Drums");
        assert_eq!(app.tracks[0].name, "Drums");
        assert_eq!(app.tracks[2].name, "Drums 1");
        assert_eq!(app.tracks[1].name, names_before[1], "unselected kept");
        assert_eq!(app.app_undo_stack.len(), 1, "one undo step");

        // Renaming again to the same names changes nothing.
        app.rename_tracks(&targets, "Drums");
        assert_eq!(app.app_undo_stack.len(), 1);

        app.select_track(3);
        app.undo();
        assert_eq!(names(&app), names_before);
        assert_eq!(app.selection, selection_before);
    }

    /// The top-level slot right above track `before` (`None`: the end).
    fn above(before: Option<u64>) -> crate::track_hierarchy::DropSlot {
        crate::track_hierarchy::DropSlot::At {
            parent: None,
            before,
        }
    }

    #[test]
    fn a_block_drag_gathers_the_selection_and_undoes_in_one_step() {
        let mut app = app_with_buses(10);
        let ids = app.track_order();
        // The plan's example: tracks 6, 2 and 7 (1-based), dropped
        // between 3 and 4.
        ctrl_select(&mut app, &[5, 1, 6]);
        let selection_before = app.selection.clone();
        assert!(app.drop_tracks(ids[5], above(Some(ids[3]))));
        let pos = |id: u64| ids.iter().position(|x| *x == id).unwrap() + 1;
        let order: Vec<usize> = app.track_order().into_iter().map(pos).collect();
        assert_eq!(order, vec![1, 3, 2, 6, 7, 4, 5, 8, 9, 10]);
        assert_eq!(app.selection, selection_before, "the selection moves along");
        assert_eq!(app.app_undo_stack.len(), 1, "one undo step");
        // Dropped where it already is: nothing moves, no undo step.
        assert!(!app.drop_tracks(ids[5], above(Some(ids[3]))));
        assert_eq!(app.app_undo_stack.len(), 1);
        // To the end: the block keeps together.
        assert!(app.drop_tracks(ids[5], above(None)));
        let order: Vec<usize> = app.track_order().into_iter().map(pos).collect();
        assert_eq!(order, vec![1, 3, 4, 5, 8, 9, 10, 2, 6, 7]);

        app.select_track(0);
        app.undo();
        app.undo();
        assert_eq!(app.track_order(), ids);
        assert_eq!(app.selection, selection_before);
    }

    #[test]
    fn dragging_an_unselected_track_moves_only_it() {
        let mut app = app_with_buses(4);
        let ids = app.track_order();
        ctrl_select(&mut app, &[0, 1]);
        assert!(app.drop_tracks(ids[3], above(Some(ids[0]))));
        assert_eq!(app.track_order(), vec![ids[3], ids[0], ids[1], ids[2]]);
    }

    #[test]
    fn the_focus_track_follows_its_id_through_reorders_and_deletes() {
        let mut app = app_with_buses(4);
        let ids = app.track_order();
        ctrl_select(&mut app, &[0, 2]);
        app.reorder_tracks(&[ids[2], ids[3], ids[0], ids[1]]);
        assert_eq!(app.focus_track_idx(), Some(0));
        app.finish_remove_track(0);
        assert_eq!(app.selection, crate::Selection::single(ids[0]));
        assert_eq!(app.focus_track_idx(), Some(1));
    }

    /// A Linked Automation Track on the volume of the track at
    /// `parent_idx`, placed directly below it (and its earlier children).
    pub(crate) fn add_linked_automation(app: &mut SlimphonicApp, parent_idx: usize) -> u64 {
        let parent = app.tracks[parent_idx].id;
        let idx = app.add_automation_track();
        let track = &mut app.tracks[idx];
        track.parent_id = Some(parent);
        track.linked_to = Some(parent);
        track.automation_targets = vec![parameters::ParameterId::PluginParam(
            parameters::ParameterOwner::TrackStrip(parent),
            0,
        )];
        let id = track.id;
        let order = crate::track_hierarchy::preorder(&app.tracks);
        app.reorder_tracks(&order);
        app.selection = crate::Selection::None;
        app.app_undo_stack.clear();
        id
    }

    #[test]
    fn deleting_a_parent_takes_its_linked_children_and_undo_brings_all_back() {
        let mut app = app_with_buses(3);
        let ids = app.track_order();
        let child = add_linked_automation(&mut app, 1);
        let before = app.track_order();
        assert_eq!(before, vec![ids[0], ids[1], child, ids[2]]);
        ctrl_select(&mut app, &[1]);
        let targets = app.menu_targets(1);
        app.request_delete_tracks(&targets);
        assert_eq!(app.track_order(), vec![ids[0], ids[2]]);
        assert_eq!(app.app_undo_stack.len(), 1, "one undo step");

        app.undo();
        assert_eq!(app.track_order(), before);
        let restored = &app.tracks[2];
        assert_eq!(restored.parent_id, Some(ids[1]));
        assert_eq!(restored.linked_to, Some(ids[1]));
        assert_eq!(app.selection, crate::Selection::single(ids[1]));
        assert_eq!(
            crate::track_hierarchy::check_invariants(&app.tracks),
            Ok(())
        );
    }

    #[test]
    fn a_parent_drags_with_its_children_and_a_linked_track_never_on_its_own() {
        let mut app = app_with_buses(4);
        let ids = app.track_order();
        let child = add_linked_automation(&mut app, 1);
        // The parent to the end: its child comes along.
        assert!(app.drop_tracks(ids[1], above(None)));
        assert_eq!(
            app.track_order(),
            vec![ids[0], ids[2], ids[3], ids[1], child]
        );
        // The linked track alone doesn't move.
        assert!(!app.drop_tracks(child, above(Some(ids[0]))));
        // The pointer between the parent and its child means below the
        // whole subtree, never between them.
        let between = crate::track_hierarchy::drop_slot_at(&app.tracks, &[ids[2]], child, 0.1);
        assert_eq!(between, above(None));
        let lower_half = crate::track_hierarchy::drop_slot_at(&app.tracks, &[ids[2]], ids[1], 0.7);
        assert_eq!(lower_half, above(None));
        assert!(app.drop_tracks(ids[2], between));
        assert_eq!(
            app.track_order(),
            vec![ids[0], ids[3], ids[1], child, ids[2]]
        );
        assert_eq!(
            crate::track_hierarchy::check_invariants(&app.tracks),
            Ok(())
        );
    }
}

#[cfg(test)]
mod threads_setting_tests {
    use super::*;

    #[test]
    fn a_keep_on_one_core_check_keeps_the_track_on_the_caller_and_unchecking_lets_it_go() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let idx = app.add_track(InstrumentKind::TriadicSynth);
            let source = app.tracks[idx].slot.handle().unwrap().source.clone();
            let key = source.key().unwrap();
            app.push_keep_on_one_core();
            assert!(
                !app.tracks[idx].track.process_on_caller(),
                "may share cores"
            );
            app.apply_keep_on_one_core_pick(Some(key.clone()), true);
            app.push_keep_on_one_core();
            assert!(
                app.tracks[idx].track.process_on_caller(),
                "the check keeps it"
            );
            assert_eq!(
                one_core_of(&source, KEEP_ON_ONE_CORE, &app.web_catalog.prefs),
                Some(OneCore {
                    kept: true,
                    listed: false
                })
            );
            app.apply_keep_on_one_core_pick(Some(key), false);
            app.push_keep_on_one_core();
            assert!(
                !app.tracks[idx].track.process_on_caller(),
                "unchecked: back to the list"
            );
        });
    }

    #[test]
    fn a_listed_plugin_stays_kept_when_the_user_unchecks_it() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let idx = app.add_track(InstrumentKind::TriadicSynth);
            let source = app.tracks[idx].slot.handle().unwrap().source.clone();
            let key = source.key().unwrap();
            let listed = key.to_string();
            let kept = [listed.as_str()];
            app.apply_keep_on_one_core_pick(Some(key), false);
            let one_core = one_core_of(&source, &kept, &app.web_catalog.prefs);
            assert_eq!(
                one_core,
                Some(OneCore {
                    kept: true,
                    listed: true
                })
            );
            assert!(holds_kept_plugin(
                &app.tracks[idx],
                &kept,
                &app.web_catalog.prefs
            ));
            assert!(!holds_kept_plugin(
                &app.tracks[idx],
                &[],
                &app.web_catalog.prefs
            ));
        });
    }

    #[test]
    fn a_plugin_pool_keeps_one_realtime_worker_with_threads_off() {
        assert_eq!(wanted_realtime_for(0, 0), 0, "no plugin pool, Threads Off");
        assert_eq!(wanted_realtime_for(0, 1), 1, "a plugin pool, Threads Off");
        assert_eq!(wanted_realtime_for(3, 2), 3, "the mixer's need is larger");
        assert_eq!(wanted_realtime_for(3, 0), 3);
    }

    #[test]
    fn auto_sets_the_cap_and_off_sets_zero() {
        crate::settings::with_temp_config_home(|| {
            let (backend, _driver) =
                crate::audio_backend::fake::FakeBackend::new((48_000, 48_000), 0);
            let engine = audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
            assert_eq!(app.threads, crate::settings::Threads::Auto, "the default");
            app.threads = crate::settings::Threads::Off;
            let audio = app.audio.as_ref().unwrap();
            audio.set_graph_cap(3);
            app.push_graph_settings(audio);
            assert_eq!(audio.graph_cap(), 0, "Off");
            app.threads = crate::settings::Threads::Auto;
            app.push_graph_settings(audio);
            assert!(
                crate::clap_host::global_thread_pool_if_built().is_some(),
                "Auto builds the pool"
            );
            let pool = crate::clap_host::global_thread_pool_if_built().unwrap();
            // The wanted count just changed, so the workers are rejoining.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while pool.real_time_workers() < pool.wanted_realtime()
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            app.push_graph_settings(audio);
            assert_eq!(audio.graph_cap(), app.graph_cap_now());
            let cores = crate::platform::cpu::performance_cores();
            assert!(audio.graph_cap() <= pool.real_time_workers().min(cores.saturating_sub(2)));
        });
    }
}
