//! `SlimphonyApp`'s track and instrument/plugin lifecycle: adding,
//! removing, and reordering tracks, loading a CLAP/VST3 instrument or
//! effect onto one, changing an existing track's instrument, and the
//! instrument-editor GUI lifecycle (exclusive-open, long-hidden-editor
//! teardown, latency-cache refresh). Split out of `main.rs` (`plans/
//! S.MainRsRefactor.md`) -- purely a file move, no behavior changed.

use crate::lock::LockIgnorePoison;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::app_midi::make_unique_name;
use crate::{
    audio, clap_host, effects, ladspa, parameters, project, vst3_host, AnyPluginInfo,
    ClapInstrumentHandle, InstrumentKind, InstrumentSlot, RouteTarget, SlimphonyApp, Track,
    TrackKind, Vst3InstrumentHandle, BUNDLED_COMPRESSOR_ID, BUNDLED_GATE_ID, BUNDLED_LIMITER_ID,
    BUNDLED_PARAMETRIC_EQ_ID, BUNDLED_SAMPLER_ID, BUNDLED_SATURATION_ID, BUNDLED_WUMMSGEBER_ID,
};
#[cfg(test)]
use crate::{ui, ClipRef, RouteEdge};
#[cfg(test)]
use eframe::egui;

impl SlimphonyApp {
    /// Selects a real track, deselecting Master if it was selected.
    pub(crate) fn select_track(&mut self, idx: usize) {
        self.selected_track = Some(idx);
        self.master_selected = false;
    }

    /// Picks a name unique among current tracks: the instrument's plain
    /// type name if free, else postfixed "N 1", "N 2", ... "N 9", "N A",
    /// "N B", ... "N Z" — same scheme (and same `make_unique_name` helper)
    /// as MIDI clip naming, so loading the same plugin twice reads the
    /// same way as placing the same clip twice.
    pub(crate) fn unique_instrument_name(&self, base: &str) -> String {
        self.unique_name_excluding(base, None)
    }

    /// Trims a leading "Slimphony " off a plugin's own declared name
    /// before it becomes a track name or effect-chain slot label — every
    /// bundled plugin's own descriptor name is "Slimphony <Thing>" (see
    /// e.g. `plugins/slimphony_parametric_eq/src/lib.rs`'s own name
    /// constant), and in the width available for a track name or an
    /// effect row's label that reads as a truncated "Slimphony…"
    /// everywhere, which is never more informative than the plugin's own
    /// actual name. Left untouched for a third-party plugin, whose name
    /// never carries this prefix to begin with — and left untouched
    /// wherever a plugin's *raw* name is still wanted verbatim (the
    /// plugin browser's own listing, an error message naming which
    /// plugin failed to load), so this is applied only at the specific
    /// call sites that turn a plugin name into a track/effect label, not
    /// inside `AnyPluginInfo::name` itself.
    pub(crate) fn strip_slimphony_prefix(name: &str) -> &str {
        name.strip_prefix("Slimphony ").unwrap_or(name)
    }

    /// Same as `unique_instrument_name`, but a specific track's own
    /// current name is never treated as a collision — for renaming a
    /// track in place (e.g. after loading a new sample into it),
    /// where checking against every OTHER track is what's wanted, not
    /// including the one about to receive this exact name itself.
    pub(crate) fn unique_name_excluding(&self, base: &str, exclude_idx: Option<usize>) -> String {
        let taken = |candidate: &str| {
            self.tracks
                .iter()
                .enumerate()
                .any(|(j, c)| Some(j) != exclude_idx && c.name == candidate)
        };
        make_unique_name(base, taken).unwrap_or_else(|| format!("{base} {}", self.tracks.len()))
    }

    /// Loads the CLAP plugin at `plugin_path`/`plugin_id` into track
    /// `idx`'s instrument slot, applies `params` by name, and (if
    /// `sample_path` is set) loads that `.wav` into it via `clap.state` —
    /// the one place that actually instantiates a plugin and installs it
    /// on a track, shared by the "+Add"/"Change Instrument" menus
    /// (empty `params`, no `sample_path`), project-open, and undo/redo
    /// restore (both of which have real `params`/`sample_path` to
    /// reapply). A failure surfaces as the usual status message and
    /// leaves the track's previous slot untouched.
    /// `force_instrument_kind`: whether loading this plugin should also
    /// stamp the track as `TrackKind::Instrument` — true for every
    /// ordinary case (dropping/picking a real instrument plugin onto a
    /// track, repurposing a Bus/Sample track along the way), but `false`
    /// for the one case that isn't repurposing anything: a `TrackKind::
    /// Sample` track's own hidden Sampler instance (see
    /// `SlimphonyApp::add_track`'s Sample branch and `change_instrument`'s),
    /// which must stay a Sample track despite genuinely hosting a Clap
    /// instrument under the hood.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn load_clap_instrument_onto_track(
        &mut self,
        idx: usize,
        plugin_path: &Path,
        plugin_id: &str,
        display_name: &str,
        params: &[(String, f32)],
        sample_path: &Option<PathBuf>,
        force_instrument_kind: bool,
    ) {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let info = clap_host::ClapPluginInfo {
            path: plugin_path.to_path_buf(),
            plugin_id: plugin_id.to_string(),
            name: display_name.to_string(),
            vendor: "Slimphony".to_string(),
            is_instrument: true,
        };
        match clap_host::instantiate_instrument(
            &info,
            sample_rate,
            effects::MAX_BLOCK_FRAMES,
            Some(self.egui_ctx.clone()),
        ) {
            Ok((mut instrument, controls)) => {
                for (name, value) in params {
                    if let Some(control) = controls.iter().find(|c| &c.name == name) {
                        control.value.set(*value);
                    }
                }
                if let Some(path) = sample_path {
                    if let Ok(buffer) = audio::load_audio_file_resampled(path, sample_rate) {
                        if let Some(clap_instrument) = instrument
                            .as_any_mut()
                            .downcast_mut::<clap_host::ClapInstrument>()
                        {
                            clap_instrument.load_sample(&buffer);
                        }
                    }
                }
                let handle = Arc::new(ClapInstrumentHandle {
                    plugin_path: plugin_path.to_path_buf(),
                    plugin_id: plugin_id.to_string(),
                    display_name: display_name.to_string(),
                    controls,
                    sample_path: Mutex::new(sample_path.clone()),
                });
                if let Some(track) = self.tracks.get_mut(idx) {
                    // Whatever instrument used to live here (if any) is
                    // about to be dropped by `set_instrument` below.
                    // Left to its own `Drop` safety net, that tears the
                    // plugin's own GUI down (`gui_destroy`, if it had
                    // one open) *after* `embedded_gui` (our own
                    // companion window wrapping it) below — backwards:
                    // a plugin with a real embedded native GUI (Vital,
                    // say) reparents its own window as a *child* of our
                    // companion window (`gui_embed`/`set_parent`), and
                    // X11 destroys a window's children right along with
                    // it. Destroying our companion window first quietly
                    // invalidates the plugin's own child window out from
                    // under it *before* it ever gets a chance to clean
                    // up after itself the normal way — the plugin's own
                    // subsequent X11 calls on that now-dead window then
                    // draw a `BadWindow` protocol error, which crashed
                    // the whole process outright (Vital swapped for
                    // TriadicSynth/Sampler, `winit`'s own next window-title
                    // update the one to actually trip over it). Calling
                    // `gui_destroy` explicitly here — before touching
                    // `embedded_gui` at all — lets the *plugin* unparent/
                    // tear down its own window on its own terms first;
                    // the Drop safety net below still fires afterward,
                    // now just a guaranteed no-op (`gui_destroy` itself
                    // already guards `!gui_created`).
                    track.track.with_clap_gui_mut(|gui| gui.gui_destroy());
                    // ...*then* our own companion window (wrapping the
                    // GUI just destroyed above) — nothing above ever
                    // clears it when the instrument being replaced is
                    // the reason it's going away, only when the editor
                    // itself is closed first. Left stale, the new
                    // instrument's own first-ever embed would wrongly
                    // skip straight to reusing it instead of creating
                    // its own from scratch.
                    if track.embedded_gui.is_some() {
                        self.any_gui_destroyed_at = Some(self.ui_time);
                    }
                    track.embedded_gui = None;
                    track.gui_hidden_since = None;
                    track.track.set_instrument(Some(instrument));
                    track.slot = InstrumentSlot::Clap(handle);
                    // Loading a real instrument here means this track
                    // is no longer deliberately empty, wherever the call
                    // came from (add, "Change Instrument", a WAV/plugin
                    // drop) — same rule uniformly instead of every
                    // caller having to remember to clear it themselves.
                    // Skipped for a Sample track's own hidden Sampler —
                    // see `force_instrument_kind`'s own doc comment; that
                    // one is internal plumbing the user never asked to
                    // see, so it also shouldn't pop its editor open.
                    if force_instrument_kind {
                        track.kind = TrackKind::Instrument;
                    }
                }
                // Opening the editor right away — rather than requiring
                // a separate click after the drop — is the user's own
                // explicit call: they just picked this instrument, so
                // its editor is almost certainly what they want to see
                // next. Skipped for the same `force_instrument_kind ==
                // false` case as the `TrackKind::Instrument` line above
                // (a Sample track's own hidden Sampler, internal
                // plumbing the user never asked to see) — and for the
                // bundled Sampler specifically, even when it *is* the
                // track's own real instrument: dropping a sample (onto
                // an empty track, a fresh + slot, or an already-loaded
                // Sampler) is about placing a sound, not tweaking the
                // Sampler's own knobs, so there's nothing there the
                // user needs to see right away.
                if force_instrument_kind && plugin_id != BUNDLED_SAMPLER_ID {
                    self.open_editor_exclusively(idx);
                }
            }
            Err(e) => self.status_message = Some(format!("Failed to load {display_name}: {e}")),
        }
    }

    /// Same role as `load_clap_instrument_onto_track`, for a discovered
    /// VST3 instrument class (`vst3_host::instantiate_instrument`) — no
    /// `sample_path`/`clap.state` counterpart (see `Vst3InstrumentHandle`
    /// 's own doc comment), so this is a shorter, VST3-only parallel
    /// rather than a generalization of the CLAP version: same "two
    /// separate implementations" shape `vst3_host.rs`'s own `instantiate`
    /// /`instantiate_instrument` split already uses, for the same reason.
    /// Still tears down any *previous* CLAP instrument's own embedded GUI
    /// first (`with_clap_gui_mut`/`embedded_gui`) — see that block's own
    /// comment in `load_clap_instrument_onto_track` for why the ordering
    /// matters; a harmless no-op when there wasn't one.
    pub(crate) fn load_vst3_instrument_onto_track(
        &mut self,
        idx: usize,
        so_path: &Path,
        class_id: [u8; 16],
        display_name: &str,
        params: &[(String, f32)],
    ) {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let info = vst3_host::Vst3PluginInfo {
            so_path: so_path.to_path_buf(),
            class_id,
            name: display_name.to_string(),
            is_instrument: true,
        };
        match vst3_host::instantiate_instrument(&info, sample_rate, effects::MAX_BLOCK_FRAMES) {
            Ok((instrument, controls)) => {
                for (name, value) in params {
                    if let Some(control) = controls.iter().find(|c| &c.name == name) {
                        control.value.set(*value);
                    }
                }
                let handle = Arc::new(Vst3InstrumentHandle {
                    so_path: so_path.to_path_buf(),
                    class_id,
                    display_name: display_name.to_string(),
                    controls,
                });
                if let Some(track) = self.tracks.get_mut(idx) {
                    track.track.with_clap_gui_mut(|gui| gui.gui_destroy());
                    if track.embedded_gui.is_some() {
                        self.any_gui_destroyed_at = Some(self.ui_time);
                    }
                    track.embedded_gui = None;
                    track.gui_hidden_since = None;
                    track.track.set_instrument(Some(instrument));
                    track.slot = InstrumentSlot::Vst3(handle);
                    track.kind = TrackKind::Instrument;
                }
                self.open_editor_exclusively(idx);
            }
            Err(e) => self.status_message = Some(format!("Failed to load {display_name}: {e}")),
        }
    }

    /// Opens `idx`'s instrument editor and closes every other track's
    /// own (soft-closed via `hide_editor`, not destroyed — see its own
    /// doc comment) — this app's "only one instrument editor open at a
    /// time" rule, pulled out so a freshly loaded instrument opening
    /// its own editor (see `load_clap_instrument_onto_track`) follows
    /// the exact same rule as a manual click already does (see
    /// `ui/tracks.rs`'s `open_and_focus` handling).
    pub(crate) fn open_editor_exclusively(&mut self, idx: usize) {
        let now = self.ui_time;
        for (j, track) in self.tracks.iter_mut().enumerate() {
            if j == idx {
                track.show_editor = true;
            } else if track.show_editor {
                track.hide_editor(now);
            }
        }
        // Opening an instrument editor ("opens a synth") is one of the
        // user's own explicit examples of leaving the Tracks pane —
        // unload whatever clip was in the cursor. See `loaded_clip`.
        self.loaded_clip = None;
    }

    /// Hides every currently-open instrument editor (soft-close via
    /// `Track::hide_editor`, not destroy) without opening a replacement.
    /// Per the user's own spec, an instrument editor must stay open
    /// across an ordinary click back to the main window — it should only
    /// ever get hidden by opening a *different* instrument's editor
    /// (`open_editor_exclusively`, above) or by leaving the Tracks pane
    /// for an edit screen (the piano roll or an automation clip editor),
    /// which is what this is for: called from every place that opens one
    /// of those two screens.
    pub(crate) fn hide_all_instrument_editors(&mut self) {
        let now = self.ui_time;
        for track in &mut self.tracks {
            if track.show_editor {
                track.hide_editor(now);
            }
        }
    }

    /// Loads `plugin` for real and appends it to `chain` (a track's or
    /// Master's effect chain — the chain itself doesn't care which),
    /// up to `effects::MAX_CHAIN_LEN` slots. A plugin that fails to
    /// instantiate (a broken third-party `.so`, say) surfaces as the
    /// usual status message instead of taking the app down.
    pub(crate) fn add_effect_to_chain(
        &mut self,
        chain: &effects::EffectChain,
        plugin: &AnyPluginInfo,
    ) {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let mut slots = chain.slots.lock_ignore_poison();
        if slots.len() >= effects::MAX_CHAIN_LEN {
            drop(slots);
            self.status_message = Some(format!(
                "Effect chain is full (max {}).",
                effects::MAX_CHAIN_LEN
            ));
            return;
        }
        let result = match plugin {
            AnyPluginInfo::Ladspa(info) => {
                ladspa::instantiate(info, sample_rate, effects::MAX_BLOCK_FRAMES)
            }
            AnyPluginInfo::Clap(info) => clap_host::instantiate(
                info,
                sample_rate,
                effects::MAX_BLOCK_FRAMES,
                Some(self.egui_ctx.clone()),
            ),
            AnyPluginInfo::Vst3(info) => {
                vst3_host::instantiate(info, sample_rate, effects::MAX_BLOCK_FRAMES)
            }
        };
        match result {
            Ok((processor, controls)) => {
                let source = match plugin {
                    AnyPluginInfo::Ladspa(info) => effects::EffectSource::Ladspa {
                        path: info.path.clone(),
                        index: info.index,
                    },
                    AnyPluginInfo::Clap(info) => effects::EffectSource::Clap {
                        path: info.path.clone(),
                        plugin_id: info.plugin_id.clone(),
                    },
                    AnyPluginInfo::Vst3(info) => effects::EffectSource::Vst3 {
                        so_path: info.so_path.clone(),
                        class_id: info.class_id,
                    },
                };
                // The Parametric EQ's own dedicated panel overlays a
                // spectrum analyzer on its response graph, and each
                // Dynamics plugin's own dedicated panel overlays a dim
                // "original" + accent-color "gain-reduced" waveform pair
                // (`plans/O.Dynamics.md` section 2's own "waveform-with-
                // processing overlay") plus, for the Limiter, a LUFS
                // reading computed from the tapped *post* audio (see that
                // section's own reuse note on `metering::KWeighting`) —
                // every other slot (LADSPA, third-party CLAP, no
                // dedicated panel) has nothing to draw one on, so skip
                // the (cheap but non-zero) tap for those.
                let wants_spectrum_tap = matches!(
                    source.plugin_id(),
                    Some(
                        BUNDLED_PARAMETRIC_EQ_ID
                            | BUNDLED_GATE_ID
                            | BUNDLED_COMPRESSOR_ID
                            | BUNDLED_LIMITER_ID
                            | BUNDLED_WUMMSGEBER_ID
                            | BUNDLED_SATURATION_ID
                    )
                );
                let spectrum_tap = if wants_spectrum_tap {
                    Some(effects::SpectrumTap::new())
                } else {
                    None
                };
                slots.push(effects::EffectSlot::new(
                    Self::strip_slimphony_prefix(plugin.name()).to_string(),
                    source,
                    controls,
                    processor,
                    spectrum_tap,
                ));
            }
            Err(e) => {
                drop(slots);
                self.status_message = Some(format!("Failed to load {}: {e}", plugin.name()));
            }
        }
    }

    /// Same as `add_effect_to_chain`, but resolves "the chain" itself from
    /// current selection (Master if selected, else the selected track)
    /// — used by a plain click on an Effects-tab row, where (unlike a
    /// drag-and-drop onto a specific chain widget) there's no chain
    /// already at hand.
    pub(crate) fn add_effect_to_current_chain(&mut self, plugin: &AnyPluginInfo) {
        if self.master_selected {
            match self.audio.as_ref().map(|a| a.master_effects.clone()) {
                Some(chain) => self.add_effect_to_chain(&chain, plugin),
                None => {
                    self.status_message = Some("No audio device — effects unavailable.".to_string())
                }
            }
        } else if let Some(track) = self
            .selected_track
            .and_then(|i| self.tracks.get(i))
            .map(|c| c.track.clone())
        {
            self.add_effect_to_chain(&track.effects, plugin);
        } else {
            self.status_message = Some("Select a track or Master first.".to_string());
        }
    }

    /// Reconstructs one effect-chain slot from a saved project
    /// (`project::EffectSlotData`) — same "construct a synthetic info
    /// struct with only the fields `instantiate` actually reads,
    /// matching exactly what was saved" approach `load_clap_instrument_
    /// onto_track` already uses for instruments, reused here via
    /// `add_effect_to_chain` so both paths share the same MAX_CHAIN_LEN
    /// guard, EQ spectrum-tap opt-in, and `EffectSource` tagging rather
    /// than a second, parallel loading path. A plugin that's since been
    /// moved/uninstalled fails the same way it would from the Effects
    /// tab (a status message, chain left as-is) rather than aborting
    /// the whole project load.
    pub(crate) fn load_effect_onto_chain(
        &mut self,
        chain: &effects::EffectChain,
        data: &project::EffectSlotData,
    ) -> Option<Arc<effects::EffectSlot>> {
        let plugin = match data {
            project::EffectSlotData::Ladspa {
                plugin_path,
                index,
                display_name,
                ..
            } => AnyPluginInfo::Ladspa(Arc::new(ladspa::LadspaPluginInfo {
                path: PathBuf::from(plugin_path),
                index: *index,
                name: display_name.clone(),
                maker: String::new(),
                audio_in_count: 0,
                audio_out_count: 0,
                control_count: 0,
            })),
            project::EffectSlotData::Clap {
                plugin_path,
                plugin_id,
                display_name,
                ..
            } => AnyPluginInfo::Clap(Arc::new(clap_host::ClapPluginInfo {
                path: PathBuf::from(plugin_path),
                plugin_id: plugin_id.clone(),
                name: display_name.clone(),
                vendor: "Slimphony".to_string(),
                is_instrument: false,
            })),
            project::EffectSlotData::Vst3 {
                so_path,
                class_id,
                display_name,
                ..
            } => AnyPluginInfo::Vst3(Arc::new(vst3_host::Vst3PluginInfo {
                so_path: PathBuf::from(so_path),
                class_id: *class_id,
                name: display_name.clone(),
                is_instrument: false,
            })),
        };
        self.add_effect_to_chain(chain, &plugin);
        let (params, bypassed) = match data {
            project::EffectSlotData::Ladspa {
                params, bypassed, ..
            }
            | project::EffectSlotData::Clap {
                params, bypassed, ..
            }
            | project::EffectSlotData::Vst3 {
                params, bypassed, ..
            } => (params, *bypassed),
        };
        let slot = chain.slots.lock_ignore_poison().last().cloned();
        if let Some(slot) = &slot {
            for (name, value) in params {
                if let Some(control) = slot.controls.iter().find(|c| &c.name == name) {
                    control.value.set(*value);
                }
            }
            slot.bypassed
                .store(bypassed, std::sync::atomic::Ordering::Relaxed);
        }
        slot
    }

    /// Creates a new track with `kind`'s bundled instrument loaded,
    /// named after it (see `unique_instrument_name`), and selects it.
    /// This is the only way tracks come into being from the UI.
    pub(crate) fn add_track(&mut self, kind: InstrumentKind) -> usize {
        self.push_app_undo();
        let name = self.unique_instrument_name(kind.track_name());
        let idx = self.add_track_with_name(name);
        if kind == InstrumentKind::Bus {
            if let Some(track) = self.tracks.get_mut(idx) {
                track.kind = TrackKind::Bus;
            }
        } else if kind == InstrumentKind::Sample {
            if let Some(track) = self.tracks.get_mut(idx) {
                track.kind = TrackKind::Sample;
            }
            // A Sample track's own hidden Sampler — see `SampleClipInstance`'s
            // own doc comment and `force_instrument_kind`'s. Loaded up
            // front (not lazily on first clip drop) so a freshly-created
            // Sample track is always immediately ready to play whatever
            // gets placed on it.
            let (sampler_path, sampler_id) = InstrumentKind::Sampler.bundled_path_and_id();
            self.load_clap_instrument_onto_track(
                idx,
                Path::new(sampler_path),
                sampler_id,
                InstrumentKind::Sampler.label(),
                &[],
                &None,
                false,
            );
        } else {
            let (path, id) = kind.bundled_path_and_id();
            self.load_clap_instrument_onto_track(
                idx,
                Path::new(path),
                id,
                kind.label(),
                &[],
                &None,
                true,
            );
        }
        self.select_track(idx);
        idx
    }

    /// Creates a bare Instrument track with no plugin loaded, named
    /// literally "(empty)" — not run through `unique_instrument_name`,
    /// since it isn't standing in for any real instrument's identity the
    /// way an auto-generated "Vital 2" would be. Used by the add-track
    /// slot's "Add instrument track" option; the user then picks a
    /// specific plugin from the new track's own name button, which opens
    /// the instrument list one level deeper (see the name-click handling
    /// in `ui/tracks.rs`).
    pub(crate) fn add_empty_instrument_track(&mut self) -> usize {
        self.push_app_undo();
        let idx = self.add_track_with_name("(empty)".to_string());
        self.select_track(idx);
        idx
    }

    /// Creates a new `TrackKind::Automation` track — the "+ Add" slot's
    /// "Automation" option. Built on the same `add_track_with_name` every
    /// other kind uses, just switching `kind` afterward and skipping any
    /// instrument load, the same shape `add_track`'s own `Bus`/`Sample`
    /// branches already use.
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

    /// Creates a new, empty track named exactly `name` (no auto-
    /// uniquifying) and returns its index — the low-level piece
    /// `add_track`, project-open, and undo/redo restore all build on,
    /// loading a real instrument into it (or not) as a separate step.
    pub(crate) fn add_track_with_name(&mut self, name: String) -> usize {
        let idx = self.tracks.len();
        let id = self.next_track_id;
        self.next_track_id += 1;
        let track = match &self.audio {
            Some(engine) => engine.add_track(id),
            None => audio::TrackHandle::new(id),
        };
        self.tracks.push(Track::new(&name, track, id));
        idx
    }

    /// Swaps a track's instrument and renames it to match the new one
    /// (an old custom name likely doesn't make sense for a different
    /// module) — used by the right-click "Change Instrument" menu.
    pub(crate) fn change_instrument(&mut self, idx: usize, kind: InstrumentKind) {
        self.push_app_undo();
        let name = self.unique_instrument_name(kind.track_name());
        if kind == InstrumentKind::Bus {
            // A bus holds no generator at all — clear whatever instrument
            // was there rather than leaving it running silently underneath
            // the new label.
            if let Some(track) = self.tracks.get_mut(idx) {
                track.track.set_instrument(None);
                track.slot = InstrumentSlot::Empty;
                track.kind = TrackKind::Bus;
                track.name = name;
            }
            return;
        }
        if kind == InstrumentKind::Sample {
            if let Some(track) = self.tracks.get_mut(idx) {
                track.kind = TrackKind::Sample;
            }
            // See `add_track`'s own Sample branch — every Sample track
            // gets its own hidden Sampler, whatever instrument (if any)
            // used to be here. Clearing first isn't needed: `load_clap_
            // instrument_onto_track` already replaces `track.slot`
            // wholesale, dropping the old instrument along with it.
            let (sampler_path, sampler_id) = InstrumentKind::Sampler.bundled_path_and_id();
            self.load_clap_instrument_onto_track(
                idx,
                Path::new(sampler_path),
                sampler_id,
                InstrumentKind::Sampler.label(),
                &[],
                &None,
                false,
            );
            if let Some(track) = self.tracks.get_mut(idx) {
                track.name = name;
            }
            return;
        }
        let (path, id) = kind.bundled_path_and_id();
        self.load_clap_instrument_onto_track(
            idx,
            Path::new(path),
            id,
            kind.label(),
            &[],
            &None,
            true,
        );
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = name;
        }
    }

    /// Same as `add_track`, but for a CLAP instrument plugin discovered
    /// on disk (the Insts tab) rather than one of the two bundled kinds —
    /// used by drag-onto-the-+-slot and click-to-add for those rows.
    pub(crate) fn add_track_with_clap_plugin(
        &mut self,
        plugin_path: &Path,
        plugin_id: &str,
        display_name: &str,
    ) -> usize {
        self.push_app_undo();
        let display_name = Self::strip_slimphony_prefix(display_name);
        let name = self.unique_instrument_name(display_name);
        let idx = self.add_track_with_name(name);
        self.load_clap_instrument_onto_track(
            idx,
            plugin_path,
            plugin_id,
            display_name,
            &[],
            &None,
            true,
        );
        self.select_track(idx);
        idx
    }

    /// Same as `change_instrument`, but for a discovered CLAP instrument
    /// plugin rather than one of the two bundled kinds.
    pub(crate) fn change_instrument_to_clap_plugin(
        &mut self,
        idx: usize,
        plugin_path: &Path,
        plugin_id: &str,
        display_name: &str,
    ) {
        self.push_app_undo();
        let display_name = Self::strip_slimphony_prefix(display_name);
        let name = self.unique_instrument_name(display_name);
        self.load_clap_instrument_onto_track(
            idx,
            plugin_path,
            plugin_id,
            display_name,
            &[],
            &None,
            true,
        );
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = name;
        }
    }

    /// Same as `add_track_with_clap_plugin`, for a discovered VST3
    /// instrument class.
    pub(crate) fn add_track_with_vst3_plugin(
        &mut self,
        so_path: &Path,
        class_id: [u8; 16],
        display_name: &str,
    ) -> usize {
        self.push_app_undo();
        let display_name = Self::strip_slimphony_prefix(display_name);
        let name = self.unique_instrument_name(display_name);
        let idx = self.add_track_with_name(name);
        self.load_vst3_instrument_onto_track(idx, so_path, class_id, display_name, &[]);
        self.select_track(idx);
        idx
    }

    /// Same as `change_instrument_to_clap_plugin`, for a discovered VST3
    /// instrument class.
    pub(crate) fn change_instrument_to_vst3_plugin(
        &mut self,
        idx: usize,
        so_path: &Path,
        class_id: [u8; 16],
        display_name: &str,
    ) {
        self.push_app_undo();
        let display_name = Self::strip_slimphony_prefix(display_name);
        let name = self.unique_instrument_name(display_name);
        self.load_vst3_instrument_onto_track(idx, so_path, class_id, display_name, &[]);
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = name;
        }
    }

    /// Removes a track entirely — both its instrument and its audio
    /// track — used by the right-click "Remove Instrument and Track" menu.
    ///
    /// If that track's own instrument editor window is currently open,
    /// the removal is deferred by one frame (see `pending_track_removal`,
    /// processed at the top of `update`): this frame just closes the
    /// editor (`Track::close_editor`), which lets its OS viewport tear
    /// down on its own, uneventful "no longer requested" pass while the
    /// `Track` — and the live `track.name` its window title is
    /// rebuilt from every frame in `draw_instrument_windows` — is still
    /// intact. Only once that's resolved does the track struct itself,
    /// and the viewport id tied to it, actually disappear. Removing both
    /// in the same tick was observed to trigger a `BadWindow` panic deep
    /// in `winit`'s X11 backend (a viewport command queued against that
    /// window replayed after it was already destroyed) — see
    /// `ClaudeMakesMusic.md`, "Session 2" for the original repro.
    pub(crate) fn remove_track(&mut self, idx: usize) {
        if idx >= self.tracks.len() {
            return;
        }
        self.push_app_undo();
        if self.tracks[idx].show_editor {
            self.tracks[idx].close_editor();
            self.any_gui_destroyed_at = Some(self.ui_time);
            self.pending_track_removal = Some(self.tracks[idx].id);
            self.status_message = Some("Removing instrument…".to_string());
            return;
        }
        self.finish_remove_track(idx);
    }

    /// The actual track/track teardown — see `remove_track` for why
    /// this can run either immediately or one frame later.
    pub(crate) fn finish_remove_track(&mut self, idx: usize) {
        if idx >= self.tracks.len() {
            return;
        }
        let mut track = self.tracks.remove(idx);
        // `remove_track` only routes through `close_editor` (which tears
        // down the plugin's native GUI via `gui_destroy` before dropping
        // our own companion window) when the editor is *open*
        // (`show_editor`) at the moment of removal. A track whose editor
        // was merely hidden (`hide_editor` — the common case: closing
        // the wrapper window, or just switching focus away, leaves
        // `embedded_gui` alive on purpose, see `hide_editor`'s own doc
        // comment) skipped that path entirely and reached here with a
        // live, un-torn-down `embedded_gui` still attached — dropping
        // `track` below would then destroy our companion window
        // directly (`EmbeddedPluginGui::drop`) with the plugin never
        // told its GUI was going away, the exact ordering mismatch that
        // produces a `BadWindow` X11 crash. `close_editor` is a no-op if
        // there's nothing embedded, so calling it unconditionally here
        // is always safe.
        track.close_editor();
        if let Some(audio) = &self.audio {
            audio.remove_track(&track.track);
        }
        // Anything routed into the deleted track drops that one entry
        // (any other destinations it also had stay untouched) rather than
        // pointing at a track that no longer exists — the per-frame
        // sync below would otherwise just never find it and silently
        // drop that audio instead. Deliberately does *not* fall back to
        // Master when that leaves a track with nowhere at all to go: a
        // track routed only into a Bus that just got deleted (or into
        // any other track that just got deleted) ends up silent, same
        // as `clear_incoming_connections`'s own "removing a connection
        // must never create a different one" rule — the user has to
        // deliberately route it somewhere again, not have this deletion
        // guess Master on their behalf.
        for other in &mut self.tracks {
            other
                .route_targets
                .retain(|e| e.target != RouteTarget::Track(track.id));
        }
        // Any effect slot's own sidechain tap (`plans/P.Sidechain.md`)
        // pointed at the deleted track also gets cleared — same "leave
        // it disconnected, don't silently reroute" rule as the route-
        // targets cleanup just above. Unlike a route, there's no
        // visible cable in the main window to notice this by, so each
        // cleared slot also flags itself (`sidechain_source_cleared`)
        // for the Routing tab's own ⚠ badge and gets a status-bar
        // message, rather than clearing silently.
        let mut cleared_sidechain_names: Vec<String> = Vec::new();
        for other in &self.tracks {
            for slot in other.track.effects.slots.lock_ignore_poison().iter() {
                if slot.sidechain_source() == Some(track.id) {
                    slot.sidechain_source.store(
                        effects::NO_SIDECHAIN_SOURCE,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    slot.sidechain_source_cleared
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    cleared_sidechain_names.push(slot.display_name.clone());
                }
            }
        }
        if let Some(audio) = &self.audio {
            for slot in audio.master_effects.slots.lock_ignore_poison().iter() {
                if slot.sidechain_source() == Some(track.id) {
                    slot.sidechain_source.store(
                        effects::NO_SIDECHAIN_SOURCE,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    slot.sidechain_source_cleared
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    cleared_sidechain_names.push(slot.display_name.clone());
                }
            }
        }
        for name in cleared_sidechain_names {
            self.status_message = Some(format!(
                "Sidechain source for '{name}' was disconnected (its track was deleted)."
            ));
        }
        // Any automation track bound to this one's volume/pan/plugin
        // params goes back to "unbound" rather than pointing at a track
        // that no longer exists — per the plan's own explicit edge case
        // ("Plugin swapped out on a track that has automation pointing
        // at one of its parameters") — the clip placements themselves
        // are left untouched so re-connecting later doesn't lose them.
        for auto_track in self
            .tracks
            .iter_mut()
            .filter(|t| t.kind == TrackKind::Automation)
        {
            let bound_to_this_track = match auto_track.automation_target {
                Some(parameters::ParameterId::PluginParam(owner, _)) => {
                    owner.track_id() == Some(track.id)
                }
                None => false,
            };
            if bound_to_this_track {
                auto_track.automation_target = None;
            }
        }
        match self.selected_track {
            Some(sel) if sel == idx => self.selected_track = None,
            Some(sel) if sel > idx => self.selected_track = Some(sel - 1),
            _ => {}
        }
    }

    /// A Bus track's own "Clear incoming connections" context-menu
    /// action: unbinds every *other* track currently routed into
    /// `track_id`, full stop — deliberately does *not* fall back to
    /// routing those tracks to Master the way `finish_remove_track` does
    /// when a track disappears entirely. Removing a connection here must
    /// never create a different one in the same action: a track left
    /// with nowhere to go afterward is just silent until the user
    /// deliberately routes it somewhere else, which is the whole point
    /// of asking to clear connections in the first place.
    pub(crate) fn clear_incoming_connections(&mut self, track_id: u64) {
        self.push_app_undo();
        for other in &mut self.tracks {
            other
                .route_targets
                .retain(|e| e.target != RouteTarget::Track(track_id));
        }
    }

    /// Winds down every loaded instrument in three distinct, paced
    /// phases — stop making sound, stop running, terminate — rather than
    /// letting every plugin instance tear itself down back-to-back in
    /// the very same instant, which is what ordinary `Drop` (dropping
    /// `self.tracks` all at once, as part of the app itself going
    /// away) would otherwise do. Called from `on_exit`, before that
    /// happens.
    ///
    /// Prompted by a hard system freeze (GPU driver wedged, needed a
    /// reboot) traced to a segfault inside a "Render Thread" — almost
    /// certainly Vital's own internal GUI-rendering thread, not
    /// anything in this crate — at the moment ten-ish open Vital
    /// instances were all closed by exiting the app at once. Auditing
    /// the actual shutdown *ordering* (`ClapInstrument`'s `Drop`, the
    /// `tracks`/`audio` field-drop order, `cpal::Stream::drop`'s own
    /// join-before-return behavior) didn't turn up an actual thread-
    /// safety bug — every `[main-thread]`-only CLAP call already lands
    /// on the main thread, and the audio callback thread is always
    /// fully joined before any instance's real teardown runs. What
    /// ordinary `Drop` *doesn't* do is pace multiple instances' teardown
    /// apart from each other at all — if a plugin's own GUI/audio
    /// teardown isn't quite as synchronous as CLAP's spec asks for (very
    /// plausible for a JUCE-based synth with its own internal render
    /// thread and likely-shared static state across instances of the
    /// same loaded library), tearing down ten of them in the same
    /// instant is exactly the kind of thing that would stress that. This
    /// is a cheap, safe hedge against that specific possibility — not a
    /// confirmed fix, since Vital is closed-source and the crash itself
    /// couldn't be pinned to an exact line.
    pub(crate) fn graceful_shutdown_plugins(&mut self) {
        // Phase 1 — stop making sound: release every voice on every
        // track at once. Near-instant and low-risk regardless of
        // ordering (no GUI/thread/library teardown involved), so there's
        // no need to pace this part.
        for track in &self.tracks {
            track.track.reset_instrument();
        }
        // Phases 2 and 3 — stop running, then terminate: one instance at
        // a time, with a short pause between each. `close_editor` first
        // (own companion window + CLAP's own `gui.destroy()` — see its
        // doc comment for why skipping it leaves a native GUI window
        // running with nothing left to close it) so "stop running" (GUI
        // teardown) is a clearly separate step from "terminate" (pulling
        // the track out of the live audio graph and dropping it, which
        // is what actually triggers `ClapInstrument`'s own
        // stop_processing/deactivate/destroy/dlclose sequence, right
        // then, on this — the main — thread).
        while let Some(mut track) = self.tracks.pop() {
            track.close_editor();
            // This track's own effect-chain editors too, before
            // `audio.remove_track` below drops the `TrackHandle` (and
            // its `EffectChain`) out from under them — same "explicit
            // destroy, not just an implicit one from something else's
            // drop" reasoning as `close_editor` right above. A hosted
            // effect's own native GUI is exactly as real a `clap.gui`
            // to close cleanly here as the track's own instrument.
            for slot in track.track.effects.slots.lock_ignore_poison().iter() {
                slot.close_editor();
            }
            if let Some(audio) = &self.audio {
                audio.remove_track(&track.track);
            }
            drop(track);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Master's own effect chain isn't tied to any one track, so it
        // needs its own explicit pass — same one-at-a-time pacing as
        // the loop above, for the same reason (several native-GUI
        // teardowns landing in the very same instant is exactly the
        // race `any_gui_destroyed_at`'s own doc comment describes).
        if let Some(audio) = &self.audio {
            let slots: Vec<Arc<effects::EffectSlot>> =
                audio.master_effects.slots.lock_ignore_poison().clone();
            for slot in slots {
                slot.close_editor();
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }

    /// Checked once a frame from `update`: actually destroys any
    /// track's instrument GUI that's been merely *hidden* (via
    /// `Track::hide_editor`, not destroyed) for at least
    /// `GUI_DESTROY_AFTER_HIDDEN_SECS` — reclaiming its resources once
    /// it's been long enough that the user probably isn't coming right
    /// back to it, without paying the destroy-then-recreate crash risk
    /// `hide_editor` exists to avoid on every single close.
    ///
    /// Set to 5 minutes — long enough that a user briefly closing an
    /// editor to glance at another track almost never pays the
    /// destroy-then-recreate cost, while a genuinely long-abandoned
    /// editor still eventually gives its resources back.
    ///
    /// Destroys at most *one* track's editor per call — with several
    /// instruments closed around the same time (opening/closing a
    /// handful of Vital instances in a row, say), their hidden-since
    /// timers can easily all cross the threshold within the same frame;
    /// destroying every one of them right then, back to back with no
    /// gap at all, is exactly the "closing several plugins in one go"
    /// pattern `graceful_shutdown_plugins` (used at actual app exit)
    /// already paces deliberately for the same reason. This path can't
    /// use a blocking sleep the way that one does — it runs on every
    /// ordinary frame, not just on the way out — so it self-paces
    /// instead: doing one and letting the rest wait for a later frame
    /// costs at most a handful of milliseconds per instrument, which is
    /// imperceptible next to a multi-second hidden timer anyway.
    pub(crate) fn destroy_long_hidden_editors(&mut self, now: f64) {
        const GUI_DESTROY_AFTER_HIDDEN_SECS: f64 = 5.0 * 60.0;
        if let Some(track) = self.tracks.iter_mut().find(|c| {
            c.gui_hidden_since
                .is_some_and(|hidden_at| now - hidden_at >= GUI_DESTROY_AFTER_HIDDEN_SECS)
        }) {
            track.close_editor();
            self.any_gui_destroyed_at = Some(now);
            return;
        }
        // Same reclaim timer, extended to effect slots — a hosted
        // effect's own `clap.gui` (Surge XT's filters, say) is exactly
        // as real a native GUI to eventually reclaim as an
        // instrument's. Still at most one per call, same self-pacing
        // reasoning as above, now spanning both instrument and effect
        // editors combined rather than just the former.
        let is_overdue = |slot: &Arc<effects::EffectSlot>| {
            slot.gui_hidden_since
                .lock_ignore_poison()
                .is_some_and(|hidden_at| now - hidden_at >= GUI_DESTROY_AFTER_HIDDEN_SECS)
        };
        // `try_lock`, not `effects.slots.lock().unwrap()` — this runs
        // every frame, for every track, on the same `Mutex` `EffectChain::
        // process` itself `try_lock()`s every audio block. A reclaim
        // timer measured in minutes doesn't care about a one-frame-late
        // check on contention, so there's no reason to risk blocking the
        // audio thread out of its own read here.
        for track in &self.tracks {
            let Ok(slots) = track.track.effects.slots.try_lock_ignore_poison() else {
                continue;
            };
            if let Some(slot) = slots.iter().find(|s| is_overdue(s)) {
                slot.close_editor();
                self.any_gui_destroyed_at = Some(now);
                return;
            }
        }
        if let Some(audio) = &self.audio {
            if let Ok(slots) = audio.master_effects.slots.try_lock_ignore_poison() {
                if let Some(slot) = slots.iter().find(|s| is_overdue(s)) {
                    slot.close_editor();
                    self.any_gui_destroyed_at = Some(now);
                }
            }
        }
    }

    /// Refreshes every loaded plugin's cached `clap.latency` value —
    /// every track's instrument, every track's effect chain, and
    /// Master's — once per frame, from the main thread. This is the
    /// *only* place the real `clap.latency.get()` ever gets called; see
    /// `effects::Effect::refresh_latency_cache`'s own doc comment for
    /// why it can't be the audio thread's own PDC pass doing this
    /// instead (that's `latency_samples`, a plain cached read).
    ///
    /// `try_lock`, not a blocking `.lock()`, on every mutex here
    /// (instrument, each chain's own slot list, each slot's own
    /// processor) — this used to block, on the reasoning that "a brief
    /// hold here just means one block, at worst, skips that one slot."
    /// That reasoning held for this codebase's own fast Rust code, but
    /// not once a loaded plugin's own native `clap.gui`/`clap.timer-
    /// support` calls (driven from the very same main thread, in the
    /// very same frame — `ui/effects_ui.rs`'s `PluginGuiAccess`) can run
    /// for a real, third-party-controlled, unbounded duration: a
    /// blocking `.lock()` here, across *every* track and slot, widened
    /// the odds of colliding with the audio thread's own `try_lock()`
    /// on any of them — confirmed, not assumed, as a real source of
    /// audible stutter that got worse the more a hosted plugin's native
    /// GUI (Vital, say) had to do in response to mouse movement. A
    /// skipped refresh here is inaudible and self-heals next frame,
    /// same staleness this codebase already accepts everywhere else a
    /// GUI-side value is rebuilt from a `try_lock`'d read.
    pub(crate) fn refresh_latency_caches(&self) {
        for track in &self.tracks {
            track.track.refresh_instrument_latency_cache();
            if let Ok(slots) = track.track.effects.slots.try_lock_ignore_poison() {
                for slot in slots.iter() {
                    if let Ok(processor) = slot.processor.try_lock_ignore_poison() {
                        processor.refresh_latency_cache();
                    }
                }
            }
        }
        if let Some(audio) = &self.audio {
            if let Ok(slots) = audio.master_effects.slots.try_lock_ignore_poison() {
                for slot in slots.iter() {
                    if let Ok(processor) = slot.processor.try_lock_ignore_poison() {
                        processor.refresh_latency_cache();
                    }
                }
            }
        }
    }

    /// Moves the track at `from` to sit at `to` (dragged via the
    /// reorder handle) — a no-op for an out-of-range index or a drop back
    /// onto itself. Remaps `selected_track`/`renaming_track` through
    /// the move so either keeps pointing at the same track, not
    /// whatever now occupies its old index.
    ///
    /// Doesn't push an undo snapshot itself: the drag that calls this
    /// applies it live, once per row crossed, so undo-ing the *whole*
    /// drag as one step means the snapshot has to be taken once, up
    /// front, by the caller (see the reorder handle's `drag_started`) —
    /// not on every intermediate hop.
    pub(crate) fn move_track(&mut self, from: usize, to: usize) {
        if from >= self.tracks.len() || to >= self.tracks.len() || from == to {
            return;
        }
        let track = self.tracks.remove(from);
        self.tracks.insert(to, track);

        let remap = |idx: usize| -> usize {
            if idx == from {
                to
            } else if from < to && idx > from && idx <= to {
                idx - 1
            } else if to < from && idx >= to && idx < from {
                idx + 1
            } else {
                idx
            }
        };
        if let Some(sel) = self.selected_track {
            self.selected_track = Some(remap(sel));
        }
        if let Some(r) = self.renaming_track {
            self.renaming_track = Some(remap(r));
        }
    }
}

// Exercises the actual app-level plumbing (add_track ->
// load_clap_instrument_onto_track -> note_on -> render), not just the
// isolated plugin host — a regression test for the CLAP instrument
// conversion, kept permanently since (unlike the LADSPA/CLAP effect host
// tests) it only depends on the bundled plugins already committed to the
// repo, not an external file supplied via an env var.
#[cfg(test)]
mod app_instrument_flow_tests {
    use super::*;

    /// Regression coverage for a user-reported "the Width knob doesn't
    /// seem to do anything" investigation: it turned out to work
    /// correctly at the DSP level all along, and the reason it's easy to
    /// wrongly conclude otherwise (by ear, or with a naive per-channel-
    /// energy measurement) is worth pinning down so it isn't
    /// "re-discovered" as a bug later. TriadicSynth's unison voices always
    /// come in symmetric L/R pairs (equal detune magnitude, mirrored
    /// pan), so *aggregate* L energy equals aggregate R energy
    /// regardless of Width — that's an inherent property of the
    /// symmetry, not evidence Width does nothing. The side/difference
    /// signal (L-R) is what actually reveals stereo spread: exactly zero
    /// at Width=0 (every voice centered, so L==R every single sample),
    /// clearly nonzero at Width=100 if panning is genuinely happening.
    /// (Width also has no audible effect at all while Unison Voices is
    /// at its default of 1 — a single voice always plays at the
    /// oscillator's own Pan, by design, per `osc_unison_width`'s own doc
    /// comment in `triadic_synth_clap.c` — this test raises Voices to 4 first
    /// so Width has something to actually spread.)
    #[test]
    pub(crate) fn triadic_synth_unison_width_spreads_voices_across_the_stereo_field() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else {
            panic!("expected Clap slot")
        };
        let set = |name: &str, v: f32| {
            handle
                .controls
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Osc 1 Unison Voices", 4.0);
        app.tracks[idx].track.note_on(60, 127);

        let side_channel_energy = |width: f32| -> f32 {
            set("Osc 1 Unison Width", width);
            let mut side_energy = 0.0f32;
            let mut block = vec![0.0f32; 512 * 2];
            // 2 real seconds, proper block-sized calls (matches real
            // cpal-callback usage — a single giant call would exceed the
            // plugin's own declared max_block).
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

    #[test]
    pub(crate) fn add_track_loads_bundled_sampler_and_produces_audio() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(
            matches!(app.tracks[idx].slot, InstrumentSlot::Clap(_)),
            "expected the Sampler to load into a Clap slot"
        );

        // Feed it a one-cycle sine "sample" the same way a dropped .wav
        // would, via load_wav_as_sampler's own downcast path — but since
        // we have no real file here, call the lower-level track method
        // directly with a synthesized buffer instead.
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

        if let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot {
            let attack = handle
                .controls
                .iter()
                .find(|c| c.name == "Attack")
                .expect("Attack param");
            attack.value.set(0.0);
            let decay = handle
                .controls
                .iter()
                .find(|c| c.name == "Decay")
                .expect("Decay param");
            decay.value.set(0.0);
            let sustain = handle
                .controls
                .iter()
                .find(|c| c.name == "Sustain")
                .expect("Sustain param");
            sustain.value.set(1.0);
        } else {
            panic!("expected a Clap slot");
        }

        app.tracks[idx].track.note_on(72, 127);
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
            matches!(app.tracks[idx2].slot, InstrumentSlot::Clap(_)),
            "expected the TriadicSynth to load into a Clap slot too"
        );
    }

    /// The user's own explicit call: loading a real instrument onto a
    /// track (a fresh drop, "Change Instrument", the Basic quick-add
    /// buttons — anything that reaches `load_clap_instrument_onto_
    /// track` with `force_instrument_kind: true`) should open its
    /// editor right away rather than leaving the user to find and click
    /// it separately.
    #[test]
    pub(crate) fn loading_a_real_instrument_opens_its_editor() {
        // TriadicSynth, not Sampler — see `sampler_never_auto_opens_its_
        // editor` below for why Sampler is its own exception.
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        assert!(
            app.tracks[idx].show_editor,
            "expected add_track to open the new instrument's editor"
        );
    }

    /// Loading a second real instrument must close the first one's
    /// editor (soft, via `hide_editor` — not destroy it), preserving
    /// the app's "only one instrument editor open at a time" rule the
    /// same way a manual click already does (see `ui/tracks.rs`'s
    /// `open_and_focus` handling).
    #[test]
    pub(crate) fn loading_a_second_instrument_closes_the_first_editor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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

    /// The user's own explicit call: the Sampler holds a sample, not a
    /// synthesized sound to dial in from scratch, so there's nothing
    /// its editor offers right after a fresh load that the user
    /// actually needs to see — unlike every other instrument, loading
    /// it (a quick-add, a WAV dropped on an empty track or the + slot,
    /// "Change Instrument") must never auto-open its editor.
    #[test]
    pub(crate) fn sampler_never_auto_opens_its_editor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(
            !app.tracks[idx].show_editor,
            "the Sampler must not auto-open its editor on load"
        );
    }

    /// A Sample track's own hidden Sampler (`force_instrument_kind:
    /// false` — see `load_clap_instrument_onto_track`'s own doc
    /// comment) is internal plumbing the user never asked to see, so
    /// creating a Sample track must not pop its editor open.
    #[test]
    pub(crate) fn creating_a_sample_track_does_not_open_its_hidden_samplers_editor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        assert!(
            !app.tracks[idx].show_editor,
            "the Sample track's own hidden Sampler shouldn't open an editor"
        );
    }

    /// "Opens a synth" is one of the user's own explicit examples of
    /// leaving the Tracks pane for something else — a clip "loaded into
    /// the mouse cursor" (`loaded_clip`) should be unloaded the instant
    /// that happens, not sit there stale (see `open_editor_exclusively`).
    #[test]
    pub(crate) fn opening_an_instrument_editor_unloads_the_clip_cursor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        app.tracks[idx].show_editor = false; // add_track itself already opened it — start clean

        app.loaded_clip = Some(ClipRef::Midi(1));
        app.open_editor_exclusively(idx);
        assert!(app.tracks[idx].show_editor);
        assert_eq!(app.loaded_clip, None);
    }

    /// Per the user's own spec: an instrument editor should stay open
    /// across an ordinary click back to the main window (that logic now
    /// lives entirely in `main.rs`'s `update`), but leaving the Tracks
    /// pane for an edit screen — the piano roll — must still hide it.
    /// `create_midi_clip` is one of the several sites that open a piano
    /// roll; they all funnel through `hide_all_instrument_editors`.
    #[test]
    pub(crate) fn opening_a_piano_roll_hides_an_open_instrument_editor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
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

        // Toggling the same track's Solo back off must un-silence
        // everyone else again — the reported spec's own example.
        app.tracks[b].solo = false;
        app.recompute_daw_mutes();
        assert!(!app.tracks[a].daw_muted);
        assert!(!app.tracks[c].daw_muted);
    }

    #[test]
    pub(crate) fn recompute_daw_mutes_is_not_exclusive_two_soloed_tracks_both_stay_audible() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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
    pub(crate) fn a_users_own_mute_survives_soloing_a_different_track_and_unsoloing_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        assert!(app.tracks[idx].kind == TrackKind::Bus);
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
    }

    #[test]
    pub(crate) fn selecting_any_track_never_changes_the_browser_tab() {
        // Regression test for a removed behavior: track selection (of
        // any kind) used to jump the Browser to a "relevant" tab (Sample
        // -> Samples, an Instrument track's empty-lane click -> Clips).
        // The user's own correction: nothing done in the Tracks pane
        // should ever change which Browser tab is showing.
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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
    pub(crate) fn loading_a_real_instrument_resets_kind_to_instrument() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(app.tracks[idx].kind == TrackKind::Instrument);

        app.change_instrument(idx, InstrumentKind::Bus);

        assert!(app.tracks[idx].kind == TrackKind::Bus);
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
    }

    #[test]
    pub(crate) fn undo_after_adding_a_bus_track_restores_its_kind_through_the_snapshot_roundtrip() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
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
    pub(crate) fn adding_a_sample_track_sets_sample_kind_with_a_hidden_sampler() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        assert!(app.tracks[idx].kind == TrackKind::Sample);
        // Sample-clip playback goes through a real Sampler CLAP instance
        // under the hood (see `add_track`'s Sample branch) — same
        // `InstrumentSlot::Clap` shape an Instrument track's own plugin
        // uses, just not user-swappable through the instrument picker.
        assert!(
            matches!(app.tracks[idx].slot, InstrumentSlot::Clap(_)),
            "expected a Sample track to have its own hidden Sampler loaded"
        );
        assert_eq!(app.tracks[idx].name, "Sample", "the track's own name must stay independent of the hidden Sampler's plugin display name");
    }

    #[test]
    pub(crate) fn loading_a_real_instrument_resets_a_sample_track_to_instrument_kind() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        assert!(app.tracks[idx].kind == TrackKind::Sample);

        app.change_instrument(idx, InstrumentKind::Sampler);

        assert!(
            app.tracks[idx].kind == TrackKind::Instrument,
            "loading a real instrument onto a former sample track must clear its Sample kind"
        );
    }

    #[test]
    pub(crate) fn changing_an_instrument_track_to_sample_swaps_in_a_hidden_sampler() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(app.tracks[idx].kind == TrackKind::Instrument);

        app.change_instrument(idx, InstrumentKind::Sample);

        assert!(app.tracks[idx].kind == TrackKind::Sample);
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Clap(_)), "expected the old instrument to be replaced by the Sample track's own hidden Sampler, not cleared to Empty");
    }

    #[test]
    pub(crate) fn bus_and_sample_tracks_get_distinct_names_from_each_other() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let sample_idx = app.add_track(InstrumentKind::Sample);
        assert_eq!(app.tracks[bus_idx].name, "Bus");
        assert_eq!(app.tracks[sample_idx].name, "Sample");
    }

    #[test]
    pub(crate) fn strip_slimphony_prefix_trims_only_a_leading_slimphony() {
        assert_eq!(
            SlimphonyApp::strip_slimphony_prefix("Slimphony Parametric EQ"),
            "Parametric EQ"
        );
        assert_eq!(
            SlimphonyApp::strip_slimphony_prefix("Slimphony Delay"),
            "Delay"
        );
        // A third-party plugin's own name never carries the prefix —
        // left completely untouched.
        assert_eq!(SlimphonyApp::strip_slimphony_prefix("Surge XT"), "Surge XT");
        // Not a prefix *match* unless followed by the separating space —
        // a hypothetical "SlimphonySomething" (no space) is left alone
        // rather than mangled.
        assert_eq!(
            SlimphonyApp::strip_slimphony_prefix("SlimphonySomething"),
            "SlimphonySomething"
        );
    }

    #[test]
    pub(crate) fn adding_a_bundled_effect_names_its_chain_slot_without_the_slimphony_prefix() {
        let Some(eq_info) = clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slimphony Parametric EQ")
        else {
            eprintln!("skipping: Slimphony Parametric EQ not found by scan_plugins (build plugins/slimphony_parametric_eq first)");
            return;
        };
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let handle = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::Clap(Arc::new(eq_info)));
        let slots = handle.effects.slots.lock_ignore_poison();
        let slot = slots
            .first()
            .expect("the EQ should have loaded into a slot");
        assert_eq!(
            slot.display_name, "Parametric EQ",
            "the chain slot's own label should have the redundant 'Slimphony' prefix trimmed off"
        );
    }

    #[test]
    pub(crate) fn adding_a_bundled_instrument_track_by_discovery_names_it_without_the_slimphony_prefix(
    ) {
        let Some(info) = clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.is_instrument && p.name == "Slimphony Drum Kit")
        else {
            eprintln!("skipping: Slimphony Drum Kit not found by scan_plugins (build plugins/slimphony_drumkit first)");
            return;
        };
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
        assert_eq!(app.tracks[idx].name, "Drum Kit", "a track named after a discovered bundled instrument should have the redundant 'Slimphony' prefix trimmed off");
    }

    /// Regression guard for a real, reported bug: manually renaming a
    /// track (shift-click/right-click Rename/long-press, type, Enter)
    /// used to assign `candidate` straight to `track.name` with no
    /// uniqueness check at all — renaming a track into a name that
    /// collides with another track's own left two rows reading the same
    /// name, which at a glance reads exactly like "renaming a track
    /// spawned an extra track" (reported verbatim). Drives the real
    /// `draw_central_panel` UI across two real frames (egui's own
    /// singleline `TextEdit` only surrenders focus, and hence fires
    /// `lost_focus()`, on the frame *after* it was requested) rather
    /// than calling the rename-commit logic directly, so this exercises
    /// the exact code path a real click-type-Enter gesture does.
    #[test]
    pub(crate) fn renaming_a_track_to_a_colliding_name_is_uniquified_not_left_duplicated() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx.clone(), None, None);
        let idx_a = app.add_track(InstrumentKind::TriadicSynth);
        let idx_b = app.add_track(InstrumentKind::TriadicSynth);
        assert_eq!(app.tracks[idx_a].name, "Triadic Synth");
        assert_eq!(app.tracks[idx_b].name, "Triadic Synth 1");

        // Frame 1: start renaming track A — the same state a shift-
        // click/right-click Rename/long-press gesture leaves behind.
        // `request_focus()` (called inside `draw_central_panel` because
        // `rename_needs_focus` is set) only takes effect for the *next*
        // frame's own interaction, not this one.
        app.renaming_track = Some(idx_a);
        app.rename_buffer = "Triadic Synth".to_string();
        app.rename_needs_focus = true;
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_central_panel(ctx);
        });

        // Frame 2: the rename `TextEdit` now genuinely has focus. Set
        // the buffer to a name that collides with track B's own — same
        // end state real typing would leave — then feed a real Enter
        // keypress so the `TextEdit` itself surrenders focus and
        // `response.lost_focus() && enter` actually fires.
        app.rename_buffer = "Triadic Synth 1".to_string();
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
            app.renaming_track.is_none(),
            "committing the rename should exit rename mode"
        );
    }

    /// Regression guard for the real, reported bug that actually led to
    /// `browser_active` existing: renaming a track (or a MIDI clip) and
    /// pressing Enter to confirm it *also* activated whatever the
    /// Browser's Samples tab still had selected from earlier browsing
    /// — since that Enter press reaches `ctx.input()` everywhere, not
    /// just the rename `TextEdit`. Read verbatim as "pressing Enter
    /// sometimes generates a new track," with no obvious connection to
    /// the Browser at all until the user worked out the actual trigger
    /// themselves. `browser_active` is set `false` here directly (the
    /// same end state a prior frame's click outside the Browser leaves
    /// — that click-detection itself is a two-line, low-risk check in
    /// `draw_file_browser`, not worth re-deriving via a simulated
    /// pointer click here) rather than left at its `true` default,
    /// which is what actually exercises the fix.
    #[test]
    pub(crate) fn confirming_a_track_rename_does_not_also_add_a_track_from_a_stale_browser_selection(
    ) {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx.clone(), None, None);
        let idx_a = app.add_track(InstrumentKind::TriadicSynth);
        assert_eq!(app.tracks.len(), 1);

        // The Browser's own precondition for the bug: a sample selected
        // (from earlier browsing) while the Browser is no longer active.
        app.sample_libraries.push(ui::SampleLibrary::new(
            "Test".to_string(),
            std::path::PathBuf::from("/nonexistent-test-library"),
        ));
        app.browser_selected_sample = Some(std::path::PathBuf::from(
            "/nonexistent-test-library/kick.wav",
        ));
        app.browser_active = false;

        // Frame 1: start renaming track A, same as the collision test
        // above.
        app.renaming_track = Some(idx_a);
        app.rename_buffer = "Triadic Synth".to_string();
        app.rename_needs_focus = true;
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_file_browser(ctx);
            app.draw_central_panel(ctx);
        });

        // Frame 2: confirm the rename with a real Enter keypress —
        // drawing the Browser too, same as a real frame does, so its
        // own (now correctly gated) Enter handling actually runs.
        app.rename_buffer = "Lead".to_string();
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
            app.browser_selected_sample,
            Some(std::path::PathBuf::from("/nonexistent-test-library/kick.wav")),
            "the Browser's own selection must be left exactly where it was, ready to resume once the user clicks back into it"
        );
    }

    /// Same regression guard as `renaming_a_track_to_a_colliding_name_is_
    /// uniquified_not_left_duplicated`, for a Bus track — reported
    /// directly: the earlier fix was thought to only cover Instrument
    /// tracks, with Bus/Automation suspected of still spawning an extra
    /// track on rename. `rename_commit`'s own handling in `ui/tracks.rs`
    /// is index-based and kind-agnostic (every `TrackKind` funnels
    /// through the identical deferred `rename_commit`/`unique_name_
    /// excluding` path — confirmed by reading it, not assumed), so this
    /// exercises that claim directly rather than just trusting the code
    /// reading.
    #[test]
    pub(crate) fn renaming_a_bus_track_to_a_colliding_name_is_uniquified_not_duplicated() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx.clone(), None, None);
        let idx_a = app.add_track(InstrumentKind::Bus);
        let idx_b = app.add_track(InstrumentKind::Bus);
        assert_eq!(app.tracks[idx_a].name, "Bus");
        assert_eq!(app.tracks[idx_b].name, "Bus 1");
        let total_before = app.tracks.len();

        app.renaming_track = Some(idx_a);
        app.rename_buffer = "Bus".to_string();
        app.rename_needs_focus = true;
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_central_panel(ctx);
        });

        app.rename_buffer = "Bus 1".to_string();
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
            app.renaming_track.is_none(),
            "committing the rename should exit rename mode"
        );
    }

    /// Same as the Bus test above, for an Automation track.
    #[test]
    pub(crate) fn renaming_an_automation_track_to_a_colliding_name_is_uniquified_not_duplicated() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx.clone(), None, None);
        let idx_a = app.add_automation_track();
        let idx_b = app.add_automation_track();
        assert_eq!(app.tracks[idx_a].name, "Automation");
        assert_eq!(app.tracks[idx_b].name, "Automation 1");
        let total_before = app.tracks.len();

        app.renaming_track = Some(idx_a);
        app.rename_buffer = "Automation".to_string();
        app.rename_needs_focus = true;
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_central_panel(ctx);
        });

        app.rename_buffer = "Automation 1".to_string();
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
            app.renaming_track.is_none(),
            "committing the rename should exit rename mode"
        );
    }
}

#[cfg(test)]
mod instrument_editor_lifecycle_tests {
    use super::*;

    #[test]
    pub(crate) fn destroy_long_hidden_editors_waits_out_the_cooldown() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        app.tracks[idx].gui_hidden_since = Some(100.0);

        app.destroy_long_hidden_editors(200.0); // 100s elapsed — below the 5-minute threshold
        assert!(
            app.tracks[idx].gui_hidden_since.is_some(),
            "shouldn't be destroyed yet"
        );
        assert!(app.any_gui_destroyed_at.is_none());

        app.destroy_long_hidden_editors(401.0); // 301s elapsed — past it
        assert!(
            app.tracks[idx].gui_hidden_since.is_none(),
            "close_editor clears this"
        );
        assert_eq!(
            app.any_gui_destroyed_at,
            Some(401.0),
            "so the recreate-cooldown guard has something to check"
        );
    }

    #[test]
    pub(crate) fn destroy_long_hidden_editors_only_destroys_one_per_call() {
        // Several instruments crossing the hidden-timer threshold in the
        // very same frame (closing a handful of editors around the same
        // time) must not all get torn down back to back in one go — see
        // the method's own doc for why.
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::Sampler);
        let idx_b = app.add_track(InstrumentKind::TriadicSynth);
        app.tracks[idx_a].gui_hidden_since = Some(100.0);
        app.tracks[idx_b].gui_hidden_since = Some(100.0);

        app.destroy_long_hidden_editors(401.0);
        let still_pending = [
            app.tracks[idx_a].gui_hidden_since.is_some(),
            app.tracks[idx_b].gui_hidden_since.is_some(),
        ];
        assert_eq!(still_pending.iter().filter(|&&pending| pending).count(), 1, "expected exactly one of the two still waiting its turn, not zero or both handled at once");
    }

    #[test]
    pub(crate) fn destroy_long_hidden_editors_leaves_a_never_hidden_editor_alone() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(app.tracks[idx].gui_hidden_since.is_none());

        app.destroy_long_hidden_editors(1000.0);
        assert!(
            app.any_gui_destroyed_at.is_none(),
            "nothing was ever hidden, so nothing should get destroyed"
        );
    }

    #[test]
    pub(crate) fn hide_editor_is_a_no_op_when_there_was_never_a_native_gui_to_hide() {
        // The bundled Sampler has no `clap.gui` extension at all — hiding
        // its (nonexistent) editor must not panic or otherwise misbehave,
        // and shouldn't start the destroy timer either (there being
        // nothing there to destroy).
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        app.tracks[idx].hide_editor(42.0);
        assert!(app.tracks[idx].gui_hidden_since.is_none());
    }
}
