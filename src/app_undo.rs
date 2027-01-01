//! Undo/redo: the snapshot types and the snapshot/push/restore
//! machinery.

use crate::lock::LockIgnorePoison;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(test)]
mod clip_history_tests;
#[cfg(test)]
mod drum_pad_state_tests;
#[cfg(test)]
mod effect_chain_undo_tests;
#[cfg(test)]
mod slice_table_undo_tests;

use crate::plugin_source::{PluginSource, SavedPluginState};
use crate::ui::preset_ui::BarSnapshot;
use crate::{
    audio, automation, midi_clip, parameters, AudioInputBinding, AutomationClipInstance, ClipRef,
    InstrumentSlot, MidiClipInstance, RouteEdge, SampleClipInstance, SampleLibraryClip,
    SlimphonicApp, Track, TrackKind,
};

/// A placement's saved shape: referenced clip id, start, trim and pinned
/// length.
type PlacementKey = (u64, f32, f32, Option<f32>);

pub(crate) fn placement_key(
    clip_id: u64,
    placement: &crate::clip_placement::Placement,
) -> PlacementKey {
    let pinned = match placement.length {
        crate::clip_placement::PlacementLength::Pinned(v) => Some(v),
        crate::clip_placement::PlacementLength::FollowsClip => None,
    };
    (clip_id, placement.start_beat, placement.trim_start, pinned)
}

#[derive(Serialize, PartialEq)]
struct MidiClipSnapshot {
    id: u64,
    name: String,
    /// (note, start, length, velocity, release velocity, expressions as
    /// (kind, [(offset, value)]))
    notes: Vec<NoteSnapshot>,
    loop_markers: (f32, f32),
    /// The clip-bound lanes: label and placements (clip id, start, trim,
    /// pinned length).
    lanes: Vec<(String, Vec<PlacementKey>)>,
    /// A parameter edit that changes no note (a muted row's Note) is still an edit.
    generator: Option<crate::project::GeneratorData>,
    /// How the notes are played: a change is an edit, and moves a freeze's digest.
    performance: crate::project::PerformanceData,
    skips_midi_effects: bool,
}

type NoteSnapshot = (u8, f32, f32, u8, u8, Vec<(String, Vec<(f32, f32)>)>);

/// One library MIDI clip as the dirty fingerprint sees it.
fn midi_clip_snapshot(c: &midi_clip::MidiClip) -> MidiClipSnapshot {
    MidiClipSnapshot {
        id: c.id,
        name: c.name.clone(),
        notes: c
            .notes
            .iter()
            .map(|n| {
                let expressions = n
                    .expressions
                    .iter()
                    .map(|e| {
                        let points = e.points.iter().map(|p| (p.offset_beats, p.value));
                        (format!("{:?}", e.kind), points.collect())
                    })
                    .collect();
                let (note, start, length) = (n.note, n.start_beat, n.length_beats);
                (
                    note,
                    start,
                    length,
                    n.velocity,
                    n.release_velocity,
                    expressions,
                )
            })
            .collect(),
        loop_markers: c.loop_markers(),
        lanes: c
            .automation_lanes
            .iter()
            .map(|lane| {
                (
                    lane.target.label(),
                    lane.instances
                        .iter()
                        .map(|i| placement_key(i.clip_id, &i.placement))
                        .collect(),
                )
            })
            .collect(),
        generator: c.generator.as_ref().map(crate::project::generator_to_data),
        performance: crate::project::performance_to_data(&c.performance),
        skips_midi_effects: c.skips_midi_effects,
    }
}

/// Streams `clip`'s snapshot (notes, loop markers, lanes, generator, performance) into
/// `hasher`, for a freeze's digest.
pub(crate) fn hash_midi_clip(hasher: &mut impl std::hash::Hasher, clip: &midi_clip::MidiClip) {
    struct Sink<'a, H: std::hash::Hasher>(&'a mut H);
    impl<H: std::hash::Hasher> std::io::Write for Sink<'_, H> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.write(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let _ = serde_json::to_writer(Sink(hasher), &midi_clip_snapshot(clip));
}

// App-level undo/redo, coarser than the piano roll's: the whole track
// list, every effect chain's slots included, is checkpointed before any
// structural action (add/remove a track, change an instrument, add, remove
// or reorder an effect, create or move a clip), never per-frame knob or
// bypass changes. Restoring matches tracks and effect slots by their
// stable ids and keeps every live plugin whose identity is unchanged
// (`restore_snapshot`); only an added, removed or swapped plugin is built
// or torn down.
pub(crate) struct AppSnapshot {
    /// The edit revision before this checkpoint's own bump, so a cancelled step can put
    /// it back (`cancel_pending_undo`); set when it is pushed.
    revision: u64,
    /// The step's number in the order steps were made (`UndoState::serial`); set when it is
    /// pushed onto the undo stack.
    serial: u64,
    /// The track whose plugin window made this step (`record_window_step`); `None` for a step
    /// from anywhere else. A window's Ctrl+Z takes only its own.
    origin: Option<u64>,
    pub(crate) tracks: Vec<TrackSnap>,
    pub(crate) midi_library: Vec<midi_clip::MidiClip>,
    pub(crate) sample_library: Vec<SampleLibraryClip>,
    pub(crate) automation_library: Vec<automation::AutomationLibraryClip>,
    /// The tempo row's placements and height; restored always, even under MIDI clock follow
    /// (only `song.tempo_bpm` is left alone there).
    tempo_row: (
        Vec<crate::AutomationClipInstance>,
        crate::track_layout::TrackHeight,
    ),
    /// Restored with the tracks, so undoing a multi-track edit brings
    /// back what was selected too.
    selection: crate::Selection,
    /// The song's loop range. Restoring it leaves the start position
    /// where it is (transport state).
    loop_range: Option<crate::loop_range::LoopRange>,
    /// The song's sections; a selection of one the checkpoint lacks is dropped on restore.
    sections: Vec<crate::sections::Section>,
    /// Master's effect chain, in order; empty with no stream.
    pub(crate) master_effects: Vec<EffectSnap>,
    /// Master's chain power switch (not an undo step itself, restored by others).
    pub(crate) master_effects_on: bool,
    pub(crate) links: Vec<crate::midi_links::ControllerLink>,
    song: SongSettings,
    /// The files a removal (Clean Up, a Project row's Delete) moved, as (from, to) of the
    /// way back: into or out of the wastebasket (`cross_removed_files`).
    removed_files: Vec<(PathBuf, PathBuf)>,
    /// Plugin parameters a main-window gesture changed, with the value the step
    /// restores (empty in every other checkpoint): written as user edits, and the
    /// values they replaced go to the reverse step (`restore_params`).
    params: Vec<(crate::parameters::ParameterId, f32)>,
    /// What crossing this checkpoint, in either direction, first does on disk
    /// (`move_on_disk`). The other checkpoints name files as they stand, so none is rewritten.
    disk_step: Option<DiskStep>,
}

/// One undoable change to the Browser's files and folders, as the step that reverses it.
enum DiskStep {
    Move(PathBuf, PathBuf),
    MakeFolder(PathBuf),
    /// Only while it is still empty.
    RemoveFolder(PathBuf),
}

/// How a file that would not move is named in the Status line (`say_unmoved`).
const TO_WASTEBASKET: &str = "to the wastebasket";
const BACK: &str = "back (a file is in the way or it is gone)";

/// Puts `file`, or a SoundFont's folder, into the wastebasket; where it lies now.
fn put_in_wastebasket(file: &Path) -> Option<PathBuf> {
    crate::platform::trash::put(file, &crate::settings::trash_home()?).ok()
}

/// The project-wide values that have no track to live on. Master volume and pan travel
/// here so a later step can restore them; the tempo is left alone on restore while a MIDI
/// clock drives it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SongSettings {
    pub tempo_bpm: f32,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
    pub master_volume: f32,
    pub master_pan: f32,
    pub declick_clip_edges: bool,
    pub swing: crate::swing::Swing,
    pub key: crate::midi_clip::NoteKey,
}

/// Which value a knob gesture changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum KnobTarget {
    StripPan(u64),
    StripVolume(u64),
    InputPan(u64),
    InputGain(u64),
    MasterPan,
    MasterVolume,
    /// A cable's send gain: source track id and target.
    EdgeGain(u64, crate::RouteTarget),
}

/// One knob's gesture frame: the value read before the widget ran and the gesture edge.
#[derive(Clone, Copy, Debug)]
pub(crate) struct KnobStep {
    pub target: KnobTarget,
    pub before: f32,
    pub edge: crate::edit_history::GestureEdge,
}

/// An effect-chain switch the user flipped, with the value it had before (already
/// written when the step is taken, see `push_effect_step`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum EffectStep {
    /// A chain's on/off.
    ChainPower(crate::EffectChainId, bool),
    /// A slot's Bypass: slot id and whether it was bypassed.
    Bypass(u64, bool),
    /// A slot's sidechain or MIDI source: slot id, which, and the source it had.
    Source(u64, crate::effects::SlotInput, Option<u64>),
    /// A Meter Bridge's pick changed with its follow flag: slot id, the sidechain source and
    /// the flag it had.
    BridgePick(u64, Option<u64>, bool),
}

pub(crate) struct TrackSnap {
    pub(crate) id: u64,
    pub(crate) parent_id: Option<u64>,
    pub(crate) linked_to: Option<u64>,
    pub(crate) midi_claims: Vec<crate::midi::DeviceId>,
    pub(crate) height: crate::track_layout::TrackHeight,
    pub(crate) folded: bool,
    pub(crate) height_before_fold: Option<crate::track_layout::TrackHeight>,
    pub(crate) name: String,
    pub(crate) color_override: Option<eframe::egui::Color32>,
    pub(crate) input_volume: f32,
    pub(crate) input_pan: f32,
    pub(crate) output_volume: f32,
    pub(crate) pan: f32,
    pub(crate) muted: bool,
    pub(crate) solo: bool,
    pub(crate) kind: TrackKind,
    pub(crate) route_targets: Vec<RouteEdge>,
    pub(crate) slot: SlotSnap,
    pub(crate) midi_instances: Vec<MidiClipInstance>,
    pub(crate) sample_instances: Vec<SampleClipInstance>,
    pub(crate) automation_targets: Vec<crate::AutomationTarget>,
    pub(crate) automation_instances: Vec<AutomationClipInstance>,
    pub(crate) audio_input: Option<AudioInputBinding>,
    pub(crate) hardware: Option<crate::app_bus_hardware::BusHardware>,
    pub(crate) returns_from: Option<u64>,
    pub(crate) latency_base_frames: u32,
    pub(crate) latency_trim: f32,
    pub(crate) latency_measured_for: Option<u64>,
    /// The instrument's full plugin state, captured only when that
    /// instrument is about to be replaced or removed, or an edit is about to
    /// change its state in place (`stash_outgoing_instrument_state`,
    /// `restore_snapshot`), never on every checkpoint: a synth's state can be
    /// large. A kept instrument loads it back too.
    pub(crate) instrument_state: Option<SavedPluginState>,
    /// Its effect chains, in `TrackHandle::effect_chains`' order (audio, MIDI).
    pub(crate) chains: [ChainSnap; 2],
    /// The Groovebox's pattern (a few KB, cloned every checkpoint).
    pub(crate) groovebox: Option<crate::midi_generator::groovebox::Groovebox>,
    /// The freeze; its decoded buffer stays in the app's cache while this
    /// names it (`app_freeze.rs`).
    pub(crate) frozen: Option<crate::Frozen>,
}

impl AppSnapshot {
    /// The `(track id, render)` of every frozen file this checkpoint names.
    pub(crate) fn frozen_renders(&self) -> impl Iterator<Item = (u64, u32)> + '_ {
        self.tracks
            .iter()
            .filter_map(|t| t.frozen.as_ref().map(|f| (t.id, f.render)))
    }

    /// The library sample of every clip this checkpoint places on a track.
    pub(crate) fn placed_sample_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.tracks
            .iter()
            .flat_map(|t| t.sample_instances.iter().map(|i| i.sample_id))
    }
}

/// One effect slot at a checkpoint: which plugin, and the settings that
/// ride on the slot. A slot whose id survives a restore is kept as it is
/// (only its position follows the checkpoint, its Bypass and sources are set
/// from here); the rest of these fields only rebuild one that is gone.
pub(crate) struct EffectSnap {
    pub(crate) id: u64,
    pub(crate) source: PluginSource,
    pub(crate) display_name: String,
    pub(crate) bypassed: bool,
    pub(crate) sidechain_source: Option<u64>,
    pub(crate) midi_source: Option<u64>,
    /// A Meter Bridge's follow flag (`EffectSlot::follows_reference`).
    pub(crate) follows: Option<bool>,
    /// The placeholder this slot was at the checkpoint (kept as it was, so
    /// undoing a Retry, Locate or Replace brings it back unchanged).
    pub(crate) missing: Option<Arc<crate::missing_plugin::MissingPlugin>>,
    /// Captured only when the slot leaves its chain (`stash_outgoing_effect`,
    /// `restore_chain`), never on every checkpoint: a plugin's state can be
    /// large. A song being opened carries its saved values and state here.
    pub(crate) removed: Option<RemovedEffect>,
}

/// What brings a removed slot's plugin back as it was.
#[derive(Clone, Default)]
pub(crate) struct RemovedEffect {
    /// Its parameter values, for a plugin without a state (LADSPA) or one
    /// that refuses it.
    pub params: Vec<(String, f32)>,
    pub state: Option<SavedPluginState>,
    /// The state file a placeholder could not read, still named so the next save keeps it.
    pub state_path: Option<String>,
    /// An instrument's loaded preset or kit.
    pub bar: BarSnapshot,
}

/// What `install_snapshot` leaves for `finish_restore`.
pub(crate) struct RestoreRest {
    selection: crate::Selection,
    /// Track ids: the open's repairs may move a track before `finish_restore` reconnects it.
    input_reconnects: Vec<u64>,
}

/// What an install could not do as the snapshot said, in the order it happened. An undo says
/// what it always said (`say_install_problems`), an open writes its load warnings
/// (`warn_install_problems`).
pub(crate) enum InstallProblem {
    /// The plugin refused its saved state and took its saved values: the instrument of track
    /// `instrument`, or an effect when `None`.
    StateRefused {
        instrument: Option<u64>,
        name: String,
    },
    /// The plugin did not load: a placeholder stands in its slot.
    Missing {
        instrument: Option<u64>,
        name: String,
        error: String,
        reason: crate::missing_plugin::MissingReason,
    },
    /// What a track's sample said while it loaded, worded: an open adds the lines to its
    /// warnings, an undo's first load said them already.
    Said(Vec<String>),
}

/// A slot to bring back (`SlimphonicApp::rebuild_effect_slot`).
pub(crate) struct RestoredEffect {
    pub id: u64,
    pub source: PluginSource,
    pub display_name: String,
    pub bypassed: bool,
    pub sidechain_source: Option<u64>,
    pub midi_source: Option<u64>,
    pub follows: Option<bool>,
    pub params: Vec<(String, f32)>,
    pub state: Option<SavedPluginState>,
    pub state_path: Option<String>,
    /// Set for a slot that was a placeholder: it comes back as that one.
    pub missing: Option<Arc<crate::missing_plugin::MissingPlugin>>,
}

impl EffectSnap {
    fn of(slot: &crate::effects::EffectSlot) -> Self {
        EffectSnap {
            id: slot.id,
            source: slot.source.clone(),
            display_name: slot.display_name.clone(),
            bypassed: slot.is_bypassed(),
            sidechain_source: slot.chosen(crate::effects::SlotInput::Sidechain),
            midi_source: slot.chosen(crate::effects::SlotInput::Midi),
            follows: slot.follows_reference(),
            missing: slot.missing.clone(),
            removed: None,
        }
    }

    fn into_restored(self) -> RestoredEffect {
        let (params, state, state_path) = match self.removed {
            Some(removed) => (removed.params, removed.state, removed.state_path),
            None => (Vec::new(), None, None),
        };
        RestoredEffect {
            id: self.id,
            source: self.source,
            display_name: self.display_name,
            bypassed: self.bypassed,
            sidechain_source: self.sidechain_source,
            midi_source: self.midi_source,
            follows: self.follows,
            params,
            state,
            state_path,
            missing: self.missing,
        }
    }
}

fn snapshot_chain(chain: &crate::effects::EffectChain) -> Vec<EffectSnap> {
    chain.with_slots(|slots| slots.iter().map(|slot| EffectSnap::of(slot)).collect())
}

/// One of a track's effect chains at a checkpoint: its slots in order and
/// its power switch.
pub(crate) struct ChainSnap {
    pub(crate) role: crate::effects::EffectRole,
    pub(crate) slots: Vec<EffectSnap>,
    pub(crate) on: bool,
}

impl ChainSnap {
    fn of(chain: &crate::effects::EffectChain) -> Self {
        ChainSnap {
            role: chain.role(),
            slots: snapshot_chain(chain),
            on: chain.is_enabled(),
        }
    }
}

pub(crate) enum SlotSnap {
    Empty,
    Plugin {
        source: PluginSource,
        display_name: String,
        params: Vec<(String, f32)>,
        sample_path: Option<PathBuf>,
        /// The state file a placeholder keeps if the plugin does not load.
        state_path: Option<String>,
        bar: BarSnapshot,
    },
    /// A placeholder comes back as it was: nothing to load, so nothing to fail.
    Missing {
        plugin: Arc<crate::missing_plugin::MissingPlugin>,
        sample_path: Option<PathBuf>,
    },
}

impl AppSnapshot {
    /// Track chain `id` as this checkpoint has it; `None` for Master's.
    fn track_chain_mut(&mut self, id: crate::EffectChainId) -> Option<&mut ChainSnap> {
        let track = id.track_id()?;
        self.tracks
            .iter_mut()
            .find(|t| t.id == track)?
            .chains
            .iter_mut()
            .find(|c| c.role == id.role())
    }

    /// Chain `id` as this checkpoint has it.
    fn chain_mut(&mut self, id: crate::EffectChainId) -> Option<&mut Vec<EffectSnap>> {
        match id {
            crate::EffectChainId::Master => Some(&mut self.master_effects),
            _ => self.track_chain_mut(id).map(|c| &mut c.slots),
        }
    }

    /// The entry for effect slot `id`, in whichever chain holds it.
    fn effect_entry_mut(&mut self, id: u64) -> Option<&mut EffectSnap> {
        self.master_effects
            .iter_mut()
            .chain(
                self.tracks
                    .iter_mut()
                    .flat_map(|t| t.chains.iter_mut().flat_map(|c| c.slots.iter_mut())),
            )
            .find(|e| e.id == id)
    }

    /// Whether the library clip `clip` existed at this checkpoint.
    fn has_clip(&self, clip: ClipRef) -> bool {
        match clip {
            ClipRef::Midi(id) => self.midi_library.iter().any(|c| c.id == id),
            ClipRef::Sample(id) => self.sample_library.iter().any(|c| c.id == id),
            ClipRef::Automation(id) => self.automation_library.iter().any(|c| c.id == id),
        }
    }

    /// Removes the library clip `clip` and every placement of it.
    fn forget_clip(&mut self, clip: ClipRef) {
        match clip {
            ClipRef::Midi(id) => {
                self.midi_library.retain(|c| c.id != id);
                for track in &mut self.tracks {
                    track.midi_instances.retain(|i| i.midi_id != id);
                }
            }
            ClipRef::Sample(id) => {
                self.sample_library.retain(|c| c.id != id);
                for track in &mut self.tracks {
                    track.sample_instances.retain(|i| i.sample_id != id);
                }
            }
            ClipRef::Automation(id) => {
                self.automation_library.retain(|c| c.id != id);
                for track in &mut self.tracks {
                    track.automation_instances.retain(|i| i.clip_id != id);
                }
                self.tempo_row.0.retain(|i| i.clip_id != id);
                for midi in &mut self.midi_library {
                    for lane in &mut midi.automation_lanes {
                        lane.instances.retain(|i| i.clip_id != id);
                    }
                }
            }
        }
    }
}

impl SlimphonicApp {
    /// Every track's structural state, restorable.
    pub(crate) fn snapshot_tracks(&self) -> AppSnapshot {
        AppSnapshot {
            revision: 0,
            serial: 0,
            origin: None,
            tracks: self
                .tracks
                .iter()
                .map(|c| TrackSnap {
                    id: c.id,
                    parent_id: c.parent_id,
                    linked_to: c.linked_to,
                    midi_claims: c.midi_claims.clone(),
                    height: c.height,
                    folded: c.folded,
                    height_before_fold: c.height_before_fold,
                    name: c.name.clone(),
                    color_override: c.color_override,
                    input_volume: c.track.input_gain(),
                    input_pan: c.track.input_pan(),
                    output_volume: c.track.output_gain(),
                    pan: c.track.pan(),
                    muted: c.muted,
                    solo: c.solo,
                    kind: c.kind,
                    route_targets: c.route_targets.clone(),
                    slot: match &c.slot {
                        InstrumentSlot::Empty => SlotSnap::Empty,
                        InstrumentSlot::Plugin(handle) => SlotSnap::Plugin {
                            source: handle.source.clone(),
                            display_name: handle.display_name.clone(),
                            params: crate::soundfont::saved_params(&c.track, &handle.controls),
                            sample_path: handle.sample_path.lock_ignore_poison().clone(),
                            state_path: None,
                            bar: handle.bar.lock_ignore_poison().clone(),
                        },
                        InstrumentSlot::Missing {
                            plugin,
                            sample_path,
                        } => SlotSnap::Missing {
                            plugin: plugin.clone(),
                            sample_path: sample_path.clone(),
                        },
                    },
                    midi_instances: c.midi_instances.clone(),
                    sample_instances: c.sample_instances.clone(),
                    automation_targets: c.automation_targets.clone(),
                    automation_instances: c.automation_instances.clone(),
                    audio_input: c.audio_input.clone(),
                    hardware: c.hardware.clone(),
                    returns_from: c.returns_from,
                    latency_base_frames: c.latency_base_frames,
                    latency_trim: c.latency_trim,
                    latency_measured_for: c.latency_measured_for,
                    instrument_state: None,
                    chains: c.track.effect_chains().map(ChainSnap::of),
                    groovebox: c.groovebox.clone(),
                    frozen: c.frozen.clone(),
                })
                .collect(),
            midi_library: self
                .midi_library
                .iter()
                .map(midi_clip::MidiClip::snapshot_clone)
                .collect(),
            sample_library: self.sample_library.clone(),
            automation_library: self
                .automation_library
                .iter()
                .map(automation::AutomationLibraryClip::snapshot_clone)
                .collect(),
            tempo_row: (self.tempo_row.instances.clone(), self.tempo_row.height),
            selection: self.selection.clone(),
            loop_range: self.song_loop.range,
            sections: self.sections.list.clone(),
            master_effects: self
                .audio
                .as_ref()
                .map(|a| snapshot_chain(&a.master_effects))
                .unwrap_or_default(),
            master_effects_on: self
                .audio
                .as_ref()
                .is_none_or(|a| a.master_effects.is_enabled()),
            links: self.links.clone(),
            song: self.song_settings(),
            removed_files: Vec::new(),
            params: Vec::new(),
            disk_step: None,
        }
    }

    /// Runs `draw`, the main window's panels, so that every plugin parameter the user edits in
    /// them is one app undo step per gesture (`param_undo`'s scope and gesture rule), next
    /// to the Mixer knobs' steps. An editor window draws inside its own scope instead.
    pub(crate) fn with_main_window_edits(
        &mut self,
        ctx: &egui::Context,
        draw: impl FnOnce(&mut Self),
    ) {
        let scope = crate::param_undo::EditScope::enter();
        draw(self);
        let input = crate::param_undo::GestureInput::from_ctx(ctx);
        self.undo.param_gesture.fold(scope.finish(), input);
        match self.undo.param_gesture.phase(input) {
            crate::param_undo::Phase::Over => self.commit_param_gesture(),
            crate::param_undo::Phase::Settling => ctx.request_repaint_after(
                std::time::Duration::from_secs_f64(crate::param_undo::SCROLL_SETTLE_SECS),
            ),
            crate::param_undo::Phase::Held => {}
        }
    }

    /// Ends the main window's parameter gesture as one undo step: a checkpoint of the current
    /// state carrying the values the gesture started from.
    pub(crate) fn commit_param_gesture(&mut self) {
        let gesture = std::mem::take(&mut self.undo.param_gesture);
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        let params: Vec<_> = gesture
            .into_changed()
            .filter_map(|edit| {
                let (id, _) = crate::parameters::resolve_control_touch(
                    &self.tracks,
                    master,
                    &Arc::downgrade(edit.cell()),
                    "",
                );
                Some((id?, edit.before()))
            })
            .collect();
        if !params.is_empty() {
            let mut snapshot = self.snapshot_tracks();
            snapshot.params = params;
            self.push_app_undo_snapshot(snapshot);
        }
    }

    /// Puts the checkpoint's parameters back as user edits (automation leaves them alone), and
    /// keeps the values they replace for the reverse step.
    fn restore_params(
        &self,
        params: &[(crate::parameters::ParameterId, f32)],
        outgoing: &mut AppSnapshot,
    ) {
        // Dropped unread: a restore is no new edit.
        let _undo_is_no_edit = crate::param_undo::EditScope::enter();
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        for &(id, value) in params {
            if let Some(control) = crate::parameters::control_of(&self.tracks, master, id) {
                outgoing.params.push((id, control.value.get()));
                crate::parameters::apply_user_edit(&control, value);
            }
        }
    }

    pub(crate) fn song_settings(&self) -> SongSettings {
        SongSettings {
            tempo_bpm: self.tempo_bpm,
            time_sig_num: self.time_sig_num,
            time_sig_den: self.time_sig_den,
            master_volume: self.master_volume,
            master_pan: self.master_pan,
            declick_clip_edges: self.declick_clip_edges,
            swing: self.swing,
            key: self.key,
        }
    }

    /// The undo step for a song-setting gesture whose value `before` is about to change (or
    /// just changed, for a widget that writes in place); a `Continue` folds into the open step
    /// (`gesture_step`).
    pub(crate) fn push_song_step(
        &mut self,
        edge: crate::edit_history::GestureEdge,
        before: SongSettings,
    ) {
        let checkpoint = |app: &mut Self| {
            let mut snapshot = app.snapshot_tracks();
            snapshot.song = before;
            app.push_app_undo_snapshot(snapshot);
        };
        self.gesture_step(edge, checkpoint, |_| {});
    }

    /// The undo step for a knob gesture whose new value is already written: a checkpoint
    /// of the current state with that one value put back to `step.before`; a `Continue` folds
    /// into the open step (`gesture_step`).
    pub(crate) fn push_knob_step(&mut self, step: KnobStep) {
        self.gesture_step(step.edge, |app| app.push_knob_checkpoint(step), |_| {});
    }

    fn push_knob_checkpoint(&mut self, step: KnobStep) {
        let mut snap = self.snapshot_tracks();
        let before = step.before;
        let track =
            |snap: &mut AppSnapshot, id: u64| snap.tracks.iter_mut().position(|t| t.id == id);
        match step.target {
            KnobTarget::MasterPan => snap.song.master_pan = before,
            KnobTarget::MasterVolume => snap.song.master_volume = before,
            KnobTarget::StripPan(id) => {
                if let Some(i) = track(&mut snap, id) {
                    snap.tracks[i].pan = before;
                }
            }
            KnobTarget::StripVolume(id) => {
                if let Some(i) = track(&mut snap, id) {
                    snap.tracks[i].output_volume = before;
                }
            }
            KnobTarget::InputPan(id) => {
                if let Some(i) = track(&mut snap, id) {
                    snap.tracks[i].input_pan = before;
                }
            }
            KnobTarget::InputGain(id) => {
                if let Some(i) = track(&mut snap, id) {
                    snap.tracks[i].input_volume = before;
                }
            }
            KnobTarget::EdgeGain(id, target) => {
                if let Some(i) = track(&mut snap, id) {
                    if let Some(edge) = snap.tracks[i]
                        .route_targets
                        .iter_mut()
                        .find(|e| e.target == target)
                    {
                        edge.gain = before;
                    }
                }
            }
        }
        self.push_app_undo_snapshot(snap);
    }

    /// The undo step for an effect switch whose new value is already written: a checkpoint
    /// of the current state with that one value put back to its before-value.
    pub(crate) fn push_effect_step(&mut self, step: EffectStep) {
        let mut snap = self.snapshot_tracks();
        match step {
            EffectStep::ChainPower(crate::EffectChainId::Master, before) => {
                snap.master_effects_on = before
            }
            EffectStep::ChainPower(id, before) => {
                if let Some(chain) = snap.track_chain_mut(id) {
                    chain.on = before;
                }
            }
            EffectStep::Bypass(slot, before) => {
                if let Some(entry) = snap.effect_entry_mut(slot) {
                    entry.bypassed = before;
                }
            }
            EffectStep::Source(slot, kind, before) => {
                if let Some(entry) = snap.effect_entry_mut(slot) {
                    match kind {
                        crate::effects::SlotInput::Sidechain => entry.sidechain_source = before,
                        crate::effects::SlotInput::Midi => entry.midi_source = before,
                    }
                }
            }
            EffectStep::BridgePick(slot, source, follows) => {
                if let Some(entry) = snap.effect_entry_mut(slot) {
                    entry.sidechain_source = source;
                    entry.follows = Some(follows);
                }
            }
        }
        self.push_app_undo_snapshot(snap);
    }

    /// Pushes the current state (capped) and clears the redo stack; call
    /// right before a structural mutation.
    pub(crate) fn push_app_undo(&mut self) {
        let snapshot = self.snapshot_tracks();
        self.push_app_undo_snapshot(snapshot);
    }

    /// `push_app_undo` with a checkpoint already taken.
    pub(crate) fn push_app_undo_snapshot(&mut self, snapshot: AppSnapshot) {
        // A parameter gesture still settling came first: its step goes under this one.
        self.commit_param_gesture();
        // Inside `as_one_undo_step`, its own checkpoint already covers it.
        if self.undo.group_depth > 0 {
            return;
        }
        let mut snapshot = snapshot;
        snapshot.revision = crate::edit_history::edit_revision();
        crate::edit_history::note_edit();
        self.push_numbered(snapshot);
        self.undo.redo_stack.clear();
    }

    /// Puts `snapshot` on top of the undo stack as the newest step, the oldest dropped past
    /// 50: every push, a redo's included, keeps the cap.
    fn push_numbered(&mut self, mut snapshot: AppSnapshot) {
        self.undo.serial += 1;
        snapshot.serial = self.undo.serial;
        self.undo.undo_stack.push(snapshot);
        if self.undo.undo_stack.len() > 50 {
            self.undo.undo_stack.remove(0);
        }
    }

    /// Where the history stands now, to ask later whether a step was made since
    /// (`made_step_since`) or to take those steps back (`retract_to`).
    pub(crate) fn undo_mark(&self) -> crate::app_state::UndoMark {
        crate::app_state::UndoMark {
            serial: self.undo.serial,
            revision: crate::edit_history::edit_revision(),
        }
    }

    /// Whether the step on top was made after `mark` (one undone again says no).
    pub(crate) fn made_step_since(&self, mark: crate::app_state::UndoMark) -> bool {
        self.undo
            .undo_stack
            .last()
            .is_some_and(|step| step.serial > mark.serial)
    }

    /// Takes the steps made since `mark` back as if they were never made: the state before
    /// them restored, nothing to redo, the edit revision back at the mark's. For an action
    /// that turned out to do nothing (a drop that placed nothing, a Ctrl+drag's copy let go
    /// where nothing takes it). A write since the mark holds the retracted state: the
    /// retraction is then an edit of its own, as winding back would let a later edit reach the
    /// written number.
    pub(crate) fn retract_to(&mut self, mark: crate::app_state::UndoMark) {
        let mut oldest = None;
        while self.made_step_since(mark) {
            oldest = self.undo.undo_stack.pop();
        }
        let Some(snapshot) = oldest else {
            return;
        };
        let mut current = self.snapshot_tracks();
        self.restore_snapshot(snapshot, &mut current);
        self.refresh_bus_children();
        self.retract_revision(mark.revision);
    }

    /// Takes the edit revision back to `revision` after a retracted step, unless a write
    /// since holds the retracted state: the retraction is then an edit of its own, as winding
    /// back would let a later edit reach the written number. A look of the piece watch past
    /// `revision` has the same problem, but a retraction that changed nothing must not read as
    /// an edit: the next look is forced instead.
    fn retract_revision(&mut self, revision: u64) {
        if self.save.autosave.written_past(revision) {
            crate::edit_history::note_edit();
        } else {
            crate::edit_history::wind_back(revision);
            self.save.pieces.force_next |= self.save.pieces.looked_past(revision);
        }
    }

    /// A reorder drag on chain `chain` ended with the slots in a new order:
    /// one undo step back to `before` (their ids as the drag started). The
    /// drag reorders live, frame by frame, so the checkpoint is the
    /// current state with that chain's order put back.
    pub(crate) fn effect_chain_reordered(&mut self, chain: crate::EffectChainId, before: &[u64]) {
        if self.undo.group_depth > 0 {
            return;
        }
        let mut snapshot = self.snapshot_tracks();
        if let Some(slots) = snapshot.chain_mut(chain) {
            slots.sort_by_key(|e| before.iter().position(|id| *id == e.id));
        }
        self.push_app_undo_snapshot(snapshot);
    }

    /// What brings `slot` back once it has left its chain: its whole plugin
    /// state, with pending parameter changes delivered first like a
    /// project save, and its parameter values.
    pub(crate) fn capture_effect(&self, slot: &crate::effects::EffectSlot) -> RemovedEffect {
        if let Some(missing) = &slot.missing {
            return missing.saved.clone();
        }
        let heartbeat = self.audio.as_ref().map(|a| a.heartbeat_counter());
        RemovedEffect {
            params: slot
                .controls
                .iter()
                .map(|ctl| (ctl.name().to_string(), ctl.value.get()))
                .collect(),
            state: slot.save_state(heartbeat),
            state_path: None,
            bar: Default::default(),
        }
    }

    /// Call right after `push_app_undo` when `slot` is about to leave chain
    /// `chain`: stores what brings it back on that checkpoint, so undoing
    /// restores the plugin as it was, not just its parameter values.
    pub(crate) fn stash_outgoing_effect(
        &mut self,
        chain: crate::EffectChainId,
        slot: &crate::effects::EffectSlot,
    ) {
        let has_entry = self
            .undo
            .undo_stack
            .last_mut()
            .and_then(|s| s.chain_mut(chain))
            .is_some_and(|slots| slots.iter().any(|e| e.id == slot.id));
        if !has_entry {
            return;
        }
        let removed = self.capture_effect(slot);
        if let Some(entry) = self
            .undo
            .undo_stack
            .last_mut()
            .and_then(|s| s.chain_mut(chain))
            .and_then(|slots| slots.iter_mut().find(|e| e.id == slot.id))
        {
            entry.removed = Some(removed);
        }
    }

    /// Makes `chain` match `target`: a slot whose id is in both stays
    /// itself (its parameters, bypass and editor untouched); a slot
    /// `target` lacks leaves, what brings it back stashed on its `outgoing`
    /// entry; a slot only `target` has is rebuilt with the same id; then
    /// the order follows `target`, in one swap.
    fn restore_chain(
        &mut self,
        chain: &crate::effects::EffectChain,
        target: Vec<EffectSnap>,
        mut outgoing: Option<&mut Vec<EffectSnap>>,
        how: crate::app_tracks::LoadHow,
        problems: &mut Vec<InstallProblem>,
    ) {
        let live = chain.snapshot();
        // A slot that is a different plugin than the checkpoint's (a placeholder
        // that was retried, or the reverse) leaves like one the checkpoint lacks.
        for slot in live
            .iter()
            .filter(|s| !target.iter().any(|e| survives(s, e)))
        {
            let removed = self.capture_effect(slot);
            if let Some(entry) = outgoing
                .as_deref_mut()
                .and_then(|o| o.iter_mut().find(|e| e.id == slot.id))
            {
                entry.removed = Some(removed);
            }
            if slot.embedded_gui.lock_ignore_poison().is_some() {
                self.any_gui_destroyed_at = Some(self.ui_time);
            }
            slot.close_editor();
        }
        let mut slots = Vec::with_capacity(target.len());
        for entry in target {
            match live.iter().find(|s| survives(s, &entry)) {
                Some(slot) => {
                    // Bypass and sources are switches the user flips on a slot that
                    // stays, each its own step, so the checkpoint's value is the one
                    // to have. A plugin with its own bypass parameter is thereby
                    // restored by the app undo, the one exception to
                    // `param_undo.rs`'s rule. A removed track's source cleared by
                    // `disconnect_slot_sources_from` comes back the same way.
                    if slot.is_bypassed() != entry.bypassed {
                        slot.set_bypassed(entry.bypassed);
                    }
                    slot.set_source(crate::effects::SlotInput::Sidechain, entry.sidechain_source);
                    slot.set_source(crate::effects::SlotInput::Midi, entry.midi_source);
                    slot.set_follows_reference(entry.follows);
                    slots.push(slot.clone());
                }
                None => {
                    let mut restored = entry.into_restored();
                    restored.source = self.installed_source(restored.source);
                    let (slot, load) = self.load_restored_effect(chain, &restored, how);
                    problems.extend(crate::app_tracks::effect_problem(
                        &restored.display_name,
                        load,
                        &slot,
                    ));
                    slots.push(slot)
                }
            }
        }
        let unchanged =
            slots.len() == live.len() && slots.iter().zip(&live).all(|(a, b)| Arc::ptr_eq(a, b));
        if !unchanged {
            // The old list drops here, outside the chain's locks.
            drop(chain.edit(|current| std::mem::replace(current, slots)));
        }
    }

    /// Pops the most recent `push_app_undo`, for a plugin's `begin_change`
    /// followed by `cancel_change`.
    /// Every "nothing changed after all" retraction goes through this, so
    /// one inside `as_one_undo_step` can't pop the group's checkpoint.
    pub(crate) fn cancel_pending_undo(&mut self) {
        if self.undo.group_depth > 0 {
            return;
        }
        if let Some(popped) = self.undo.undo_stack.pop() {
            self.retract_revision(popped.revision);
        }
    }

    /// Runs `f` as a single undo step: one checkpoint first, and every
    /// `push_app_undo` (or `cancel_pending_undo`) inside it does nothing.
    /// For a gesture built from several actions that each checkpoint on
    /// their own, like creating a track and placing a clip on it.
    pub(crate) fn as_one_undo_step<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.push_app_undo();
        self.grouped(f)
    }

    /// One frame of a gesture as an undo step: `Instant` and `Begin` run `checkpoint`, which
    /// pushes the step, then `edit`; `Continue` runs `edit` inside the step its gesture opened,
    /// as an edit of its own, so a project never reads as saved while a drag still moves it. A
    /// `Continue` whose gesture has no step on top (its `Begin` changed nothing, or another
    /// step or an undo came since) opens one, never joining an unrelated step.
    pub(crate) fn gesture_step<R>(
        &mut self,
        edge: crate::edit_history::GestureEdge,
        checkpoint: impl FnOnce(&mut Self),
        edit: impl FnOnce(&mut Self) -> R,
    ) -> R {
        use crate::edit_history::{edit_revision, GestureEdge};
        let folds = edge == GestureEdge::Continue && self.undo.gesture == Some(edit_revision());
        let result = if folds {
            self.within_last_undo_step(edit)
        } else {
            checkpoint(self);
            edit(self)
        };
        self.undo.gesture = (edge != GestureEdge::Instant).then(edit_revision);
        result
    }

    /// Runs `f` as part of the undo step already on top: every
    /// `push_app_undo` inside it does nothing. For the rest of a gesture
    /// whose first action already checkpointed (a Ctrl+drag's copy, then
    /// its drop).
    pub(crate) fn within_last_undo_step<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        crate::edit_history::note_edit();
        self.grouped(f)
    }

    /// Runs `f` with every checkpoint inside it folded into the step on top; the edit it is
    /// was noted by the caller (the step's push, or `within_last_undo_step`).
    fn grouped<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.undo.group_depth += 1;
        let result = f(self);
        self.undo.group_depth -= 1;
        result
    }

    /// Takes a clip that was made and discarded in one go (an empty new
    /// MIDI clip, an untouched new automation clip) out of the undo
    /// history too, as if it had never existed: the checkpoint its
    /// creation pushed goes, and every later one (and every redo entry)
    /// forgets the clip and its placements, so no undo or redo brings it
    /// back or does nothing visible.
    pub(crate) fn forget_discarded_clip(&mut self, clip: ClipRef) {
        // Clip ids are never reused, so the last checkpoint without it is
        // the one taken right before it was made.
        if let Some(made_at) = self.undo.undo_stack.iter().rposition(|s| !s.has_clip(clip)) {
            let removed = self.undo.undo_stack.remove(made_at);
            if made_at == self.undo.undo_stack.len() {
                self.retract_revision(removed.revision);
            }
        }
        for snapshot in self
            .undo
            .undo_stack
            .iter_mut()
            .chain(self.undo.redo_stack.iter_mut())
        {
            snapshot.forget_clip(clip);
        }
    }

    /// The instrument's whole plugin state, for bringing it back after a
    /// replacement or removal is undone. Waits for pending parameter
    /// changes to reach the plugin first, like a project save.
    fn capture_instrument_state(&self, track: &Track) -> Option<SavedPluginState> {
        if matches!(
            track.slot,
            InstrumentSlot::Empty | InstrumentSlot::Missing { .. }
        ) {
            return None;
        }
        let heartbeat = self.audio.as_ref().map(|a| a.heartbeat_counter());
        track.track.save_instrument_state(heartbeat)
    }

    /// Call right after `push_app_undo` when track `idx`'s instrument is
    /// about to be replaced or removed, or to have its state changed by the
    /// host (the Groovebox emptying a removed row's pad): stores its whole
    /// plugin state on that checkpoint, so undoing brings back the patch,
    /// not just the parameter values.
    pub(crate) fn stash_outgoing_instrument_state(&mut self, idx: usize) {
        let Some(track) = self.tracks.get(idx) else {
            return;
        };
        let id = track.id;
        let Some(state) = self.capture_instrument_state(track) else {
            return;
        };
        if let Some(entry) = self
            .undo
            .undo_stack
            .last_mut()
            .and_then(|snapshot| snapshot.tracks.iter_mut().find(|t| t.id == id))
        {
            entry.instrument_state = Some(state);
        }
    }

    /// Edits track `track_id`'s Sampler slice table: `edit` changes the plugin's current
    /// table, which is then set. One undo step whose checkpoint holds the plugin's whole state
    /// before it, so undo and redo bring back the settings and the points; the Sampler loads a
    /// state naming the sample it plays without cutting a voice. A drag sends `Begin` on its
    /// first change and `Continue` after, folded into that step (`gesture_step`). An edit
    /// that changes nothing pushes nothing. A new step goes in the window's undo order too.
    /// Whether the table changed.
    pub(crate) fn edit_slice_table(
        &mut self,
        track_id: u64,
        gesture: crate::edit_history::GestureEdge,
        edit: impl FnOnce(&mut sample_asset::SliceTable),
    ) -> bool {
        let Some(idx) = self.tracks.iter().position(|t| t.id == track_id) else {
            return false;
        };
        let Some(before) = self.tracks[idx].track.sampler_slice_table() else {
            return false;
        };
        let mut table = before.clone();
        edit(&mut table);
        if table == before {
            self.undo.frame_changed_nothing(gesture);
            return false;
        }
        let checkpoint = |app: &mut Self| {
            app.push_app_undo();
            app.stash_outgoing_instrument_state(idx);
            app.record_window_step(idx);
        };
        // A Sampler takes every table `SliceTable` writes.
        self.gesture_step(gesture, checkpoint, |app| {
            app.tracks[idx].track.set_sampler_slice_table(&table)
        })
    }

    /// One Slicer edit from track `track_id`'s Sampler panel, as `edit_slice_table` makes it
    /// (with its place in the window's undo order, so the window's Ctrl+Z finds it). The first
    /// point placed, moved or deleted in Manual makes the slices the Sampler plays now manual (B21).
    pub(crate) fn apply_slice_action(
        &mut self,
        track_id: u64,
        action: crate::ui::sampler_ui::SliceAction,
    ) {
        use crate::ui::sampler_ui::SliceEdit;
        let Some(idx) = self.tracks.iter().position(|t| t.id == track_id) else {
            return;
        };
        let shown: Vec<sample_asset::Slice> = match action.edit {
            SliceEdit::Move { .. } | SliceEdit::Delete(_) | SliceEdit::Add(_) => self.tracks[idx]
                .track
                .sampler_slices()
                .map(|s| s.slices.into_iter().map(|s| s.slice).collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let remembered = matches!(action.edit, SliceEdit::Method(_) | SliceEdit::Knobs(_));
        let changed = self.edit_slice_table(track_id, action.gesture, |table| {
            action.edit.apply(table, &shown)
        });
        // The method and the knobs are what a new Sampler starts from (B16).
        if changed && remembered {
            if let Some(table) = self.tracks[idx].track.sampler_slice_table() {
                self.web_catalog.prefs.remember_slicing(
                    table.method(),
                    table.knobs(),
                    self.ui_time,
                );
            }
        }
    }

    /// Makes the track list and the effect chains match `snapshot`. A
    /// track whose id survives keeps its live `TrackHandle`, editor window
    /// and, if its instrument's identity is unchanged, that instrument
    /// instance with its current parameters: only the snapshot's own
    /// fields are re-applied (parameter values are only used to rebuild a
    /// replaced or removed instrument). Effect slots likewise: one whose id
    /// survives stays as it is and only moves into the snapshot's order
    /// (`restore_chain`). Rebuilding every plugin instead lost whatever
    /// state isn't a parameter, reopened the last one's editor and was
    /// slow. Plugins replaced or removed here leave their whole state on
    /// `outgoing` (the entry for the other stack), so the reverse step
    /// restores them fully. Two halves, so an open can repair the hierarchy between them.
    pub(crate) fn restore_snapshot(&mut self, snapshot: AppSnapshot, outgoing: &mut AppSnapshot) {
        // An undo holds plugins back in safe mode and leaves the values to a state that loads.
        let how = crate::app_tracks::LoadHow {
            hold_in_safe_mode: true,
            ..Default::default()
        };
        let (later, problems) = self.install_snapshot(snapshot, outgoing, how);
        for problem in problems {
            self.say_install_problem(problem);
        }
        self.finish_restore(later);
    }

    /// The Status line an undo, redo or Retry gives for what a load came to.
    pub(crate) fn say_install_problem(&mut self, problem: InstallProblem) {
        match problem {
            InstallProblem::StateRefused { name, .. } => self.warn_state_refused(&name),
            // A deliberate hold of an effect is said as the open says it.
            InstallProblem::Missing {
                instrument: None,
                name,
                reason: reason @ crate::missing_plugin::MissingReason::SafeMode,
                ..
            } => self.status.warn(format!(
                "{name} is missing ({}); kept in its slot",
                reason.describe()
            )),
            InstallProblem::Missing { name, error, .. } => {
                self.status.error(format!("Failed to load {name}: {error}"))
            }
            InstallProblem::Said(_) => {}
        }
    }

    /// The first half of `restore_snapshot`: the song values, tracks, plugins, chains and
    /// libraries, built the way `how` says. What `finish_restore` still needs comes back, and
    /// what could not be installed as the snapshot says.
    pub(crate) fn install_snapshot(
        &mut self,
        snapshot: AppSnapshot,
        outgoing: &mut AppSnapshot,
        how: crate::app_tracks::LoadHow,
    ) -> (RestoreRest, Vec<InstallProblem>) {
        let mut problems = Vec::new();
        self.restore_params(&snapshot.params, outgoing);
        self.song_loop.range = snapshot.loop_range;
        self.sections.restore(snapshot.sections);
        let song = snapshot.song;
        let meter_changed =
            (song.time_sig_num, song.time_sig_den) != (self.time_sig_num, self.time_sig_den);
        let follows_clock = !crate::midi_sync::bpm_field_view(
            self.midi_sync.settings(),
            self.midi_sync.is_connected(),
            self.midi_clock_receiving(),
        )
        .editable;
        // Only a changed tempo goes to Link: undoing another song step must not move the session.
        if !follows_clock && song.tempo_bpm != self.tempo_bpm {
            self.write_own_tempo(song.tempo_bpm);
        }
        self.time_sig_num = song.time_sig_num;
        self.time_sig_den = song.time_sig_den;
        self.master_volume = song.master_volume;
        self.master_pan = song.master_pan;
        self.declick_clip_edges = song.declick_clip_edges;
        self.swing = song.swing;
        self.key = song.key;
        if meter_changed {
            self.rerender_generators();
        }
        self.links = snapshot.links;
        self.links_dirty = true;
        let mut old_tracks: HashMap<u64, Track> =
            self.tracks.drain(..).map(|t| (t.id, t)).collect();
        let mut stash_outgoing = |id: u64, state: Option<SavedPluginState>| {
            if let Some(entry) = outgoing.tracks.iter_mut().find(|t| t.id == id) {
                entry.instrument_state = state;
            }
        };

        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let mut pending_input_reconnects: Vec<u64> = Vec::new();
        // (track index, slot to instantiate, its saved state), loaded once
        // `self.tracks` is back in place.
        let mut pending_loads: Vec<(usize, SlotSnap, Option<SavedPluginState>)> = Vec::new();
        // (track index, its chains), restored once the instruments are.
        let mut pending_chains: Vec<(usize, [ChainSnap; 2])> = Vec::new();
        let mut tracks: Vec<Track> = Vec::with_capacity(snapshot.tracks.len());
        for cs in snapshot.tracks {
            let idx = tracks.len();
            let mut track = match old_tracks.remove(&cs.id) {
                Some(mut track) => {
                    if keeps_instrument(&track, &cs.slot) {
                        reload_changed_sample(&mut track, &cs.slot, sample_rate);
                        // A checkpoint that carries the state goes back to it, the current
                        // one kept for the other direction.
                        if let Some(state) = cs.instrument_state {
                            stash_outgoing(cs.id, self.capture_instrument_state(&track));
                            if !track.track.load_instrument_state(&state) {
                                self.status
                                    .warn(format!("{} refused its earlier state.", cs.name));
                            }
                            // The name goes back with the state.
                            if let SlotSnap::Plugin { bar, .. } = &cs.slot {
                                track.slot.keep_bar(bar);
                            }
                        }
                    } else {
                        stash_outgoing(cs.id, self.capture_instrument_state(&track));
                        // Plugin GUI first, then its companion window
                        // (`Track::reset_editor_for_new_instrument`); the swap never leaves an
                        // editor open on a plugin nobody picked.
                        if track.reset_editor_for_new_instrument() {
                            self.any_gui_destroyed_at = Some(self.ui_time);
                        }
                        track.view.show_editor = false;
                        track.track.set_instrument(None);
                        track.slot = InstrumentSlot::Empty;
                        if !matches!(cs.slot, SlotSnap::Empty) {
                            pending_loads.push((idx, cs.slot, cs.instrument_state));
                        }
                    }
                    let same_input = match (&track.audio_input, &cs.audio_input) {
                        (Some(a), Some(b)) => a.origin == b.origin && a.channels == b.channels,
                        (None, None) => true,
                        _ => false,
                    };
                    if !same_input {
                        self.release_detached_track_input(&mut track);
                    }
                    if cs.audio_input.is_some() && track.track.input_capture().is_none() {
                        pending_input_reconnects.push(cs.id);
                    }
                    track
                }
                None => {
                    let handle = match &self.audio {
                        Some(engine) => engine.add_track(cs.id),
                        None => audio::TrackHandle::new(cs.id),
                    };
                    if !matches!(cs.slot, SlotSnap::Empty) {
                        pending_loads.push((idx, cs.slot, cs.instrument_state));
                    }
                    // A bound track's `Simple::new` reconnect must never
                    // happen on this (GUI) thread -- queued, kicked off once
                    // every track exists (`app_inputs::reconnect_track_input`).
                    if cs.audio_input.is_some() {
                        pending_input_reconnects.push(cs.id);
                    }
                    let mut track = Track::new(&cs.name, handle, cs.id);
                    track.kind = cs.kind;
                    track
                }
            };
            track.name = cs.name;
            track.parent_id = cs.parent_id;
            track.linked_to = cs.linked_to;
            track.midi_claims = cs.midi_claims;
            track.height = cs.height;
            track.folded = cs.folded;
            track.height_before_fold = cs.height_before_fold;
            track.color_override = cs.color_override;
            track.track.set_input_gain(cs.input_volume);
            track.track.set_input_pan(cs.input_pan);
            track.track.set_output_gain(cs.output_volume);
            track.track.set_pan(cs.pan);
            track.muted = cs.muted;
            track.solo = cs.solo;
            track.route_targets = cs.route_targets;
            track.midi_instances = cs.midi_instances;
            track.sample_instances = cs.sample_instances;
            track.automation_targets = cs.automation_targets;
            track.automation_instances = cs.automation_instances;
            track.audio_input = cs.audio_input;
            track.hardware = cs.hardware;
            track.returns_from = cs.returns_from;
            track.latency_base_frames = cs.latency_base_frames;
            track.latency_trim = cs.latency_trim;
            track.latency_measured_for = cs.latency_measured_for;
            track.groovebox = cs.groovebox;
            track.frozen = cs.frozen;
            pending_chains.push((idx, cs.chains));
            tracks.push(track);
        }
        self.tracks = tracks;

        // Tracks the snapshot doesn't have: their editor closes now (plugin
        // GUI before companion window) and the `Track` itself is dropped a
        // frame later, as `remove_track` does for an open editor.
        let mut removed: Vec<Track> = old_tracks.into_values().collect();
        removed.sort_by_key(|t| t.id);
        // (track id, slot id, what brings it back) for the removed tracks'
        // effects, stashed on `outgoing` too.
        let mut removed_effects = Vec::new();
        for mut track in removed {
            stash_outgoing(track.id, self.capture_instrument_state(&track));
            if track.view.embedded_gui.is_some() {
                self.any_gui_destroyed_at = Some(self.ui_time);
            }
            track.close_editor();
            for chain in track.track.effect_chains() {
                let chain_id = crate::EffectChainId::track(track.id, chain.role());
                for slot in chain.snapshot().iter() {
                    removed_effects.push((chain_id, slot.id, self.capture_effect(slot)));
                    if slot.embedded_gui.lock_ignore_poison().is_some() {
                        self.any_gui_destroyed_at = Some(self.ui_time);
                    }
                    slot.close_editor();
                }
            }
            self.release_detached_track_input(&mut track);
            // `restore_chain` below re-points every tap to what the snapshot had: no warning.
            self.disconnect_slot_sources_from(track.id, None);
            self.retired_tracks.push(track);
        }
        for (chain, slot, removed) in removed_effects {
            if let Some(entry) = outgoing
                .chain_mut(chain)
                .and_then(|slots| slots.iter_mut().find(|e| e.id == slot))
            {
                entry.removed = Some(removed);
            }
        }

        for (idx, slot, state) in pending_loads {
            let (source, display_name, params, sample_path, state_path, bar) = match slot {
                SlotSnap::Empty => continue,
                SlotSnap::Missing {
                    plugin,
                    sample_path,
                } => {
                    self.tracks[idx].slot = InstrumentSlot::Missing {
                        plugin,
                        sample_path,
                    };
                    continue;
                }
                SlotSnap::Plugin {
                    source,
                    display_name,
                    params,
                    sample_path,
                    state_path,
                    bar,
                } => (source, display_name, params, sample_path, state_path, bar),
            };
            let track = self.tracks[idx].id;
            let source = self.installed_source(source);
            let mut sample_warnings = crate::load_safety::LoadWarnings::default();
            let loaded = self.try_load_instrument_onto_track(
                idx,
                &source,
                &display_name,
                &params,
                sample_path.as_deref().map(|p| (p, &mut sample_warnings)),
                state.as_ref(),
            );
            let shown = sample_path.as_ref().map(|p| p.display().to_string());
            let lines: Vec<String> = (sample_warnings.into_list().into_iter())
                .map(|line| {
                    format!(
                        "track {}: {}: {line}",
                        idx + 1,
                        shown.as_deref().unwrap_or("")
                    )
                })
                .collect();
            if !lines.is_empty() {
                problems.push(InstallProblem::Said(lines));
            }
            if loaded.is_ok() {
                self.tracks[idx].slot.keep_bar(&bar);
            }
            match loaded {
                Ok(true) => problems.push(InstallProblem::StateRefused {
                    instrument: Some(track),
                    name: display_name,
                }),
                Ok(false) => {}
                Err(error) => {
                    let saved = RemovedEffect {
                        params,
                        state,
                        state_path,
                        bar,
                    };
                    let plugin = crate::missing_plugin::MissingPlugin::failed(
                        &source,
                        &display_name,
                        saved,
                        error.clone(),
                    );
                    problems.push(InstallProblem::Missing {
                        instrument: Some(track),
                        name: display_name,
                        error,
                        reason: plugin.reason.clone(),
                    });
                    self.tracks[idx].slot = InstrumentSlot::Missing {
                        plugin: Arc::new(plugin),
                        sample_path,
                    };
                }
            }
        }

        for (idx, chains) in pending_chains {
            let (id, handle) = (self.tracks[idx].id, self.tracks[idx].track.clone());
            for snap in chains {
                let chain = handle.effect_chain(snap.role);
                chain.set_enabled(snap.on);
                let outgoing = outgoing.chain_mut(crate::EffectChainId::track(id, snap.role));
                self.restore_chain(chain, snap.slots, outgoing, how, &mut problems);
            }
        }
        if let Some(master) = self.audio.as_ref().map(|a| a.master_effects.clone()) {
            master.set_enabled(snapshot.master_effects_on);
            self.restore_chain(
                &master,
                snapshot.master_effects,
                Some(&mut outgoing.master_effects),
                how,
                &mut problems,
            );
        }

        // Before the libraries are replaced: it reads the old sample library.
        self.prune_decoded_caches(Some(&*outgoing));
        let mut midi_library = snapshot.midi_library;
        keep_histories_of_unchanged(
            &mut self.midi_library,
            &mut midi_library,
            |a, b| a.id == b.id && midi_clip_snapshot(a) == midi_clip_snapshot(b),
            |live, restored| {
                std::mem::swap(&mut live.history, &mut restored.history);
                std::mem::swap(&mut live.generator_history, &mut restored.generator_history);
            },
        );
        carry_view_state_over(&self.midi_library, &mut midi_library);
        self.midi_library = midi_library;

        self.sample_library = snapshot.sample_library;

        let mut automation_library = snapshot.automation_library;
        keep_histories_of_unchanged(
            &mut self.automation_library,
            &mut automation_library,
            |a, b| a.id == b.id && a.same_content(b),
            |live, restored| {
                std::mem::swap(&mut live.history, &mut restored.history);
                std::mem::swap(&mut live.generator_history, &mut restored.generator_history);
            },
        );
        self.automation_library = automation_library;
        (self.tempo_row.instances, self.tempo_row.height) = snapshot.tempo_row;
        let rest = RestoreRest {
            selection: snapshot.selection,
            input_reconnects: pending_input_reconnects,
        };
        (rest, problems)
    }

    /// The second half of `restore_snapshot`: targets, routes, frozen audio, the track order,
    /// the selection, mutes, the hierarchy check and the input reconnects.
    pub(crate) fn finish_restore(&mut self, rest: RestoreRest) {
        // Targets and links come back by identity: they drive again where their plugin did.
        self.resolve_targets();
        // Same list, same order as building every track afresh would give,
        // published together with the restored routes.
        self.stage_routes();
        self.refresh_frozen_audio();
        if let Some(engine) = &self.audio {
            let handles: Vec<_> = self.tracks.iter().map(|t| t.track.clone()).collect();
            engine.set_track_order(&handles);
        }
        self.selection = rest.selection;
        let ids: Vec<u64> = self.tracks.iter().map(|t| t.id).collect();
        self.selection.retain(|id| ids.contains(&id));
        self.renames.track_rename.finish();

        // A take track records its Bus's device: a Bus opened anew takes it along.
        let mut reconnects = rest.input_reconnects;
        let takes: Vec<u64> = (self.tracks.iter())
            .filter(|t| t.is_take_track())
            .filter(|t| t.linked_to.is_some_and(|bus| reconnects.contains(&bus)))
            .map(|t| t.id)
            .collect();
        for id in takes {
            self.release_track_input(id);
            if !reconnects.contains(&id) {
                reconnects.push(id);
            }
        }

        for id in reconnects {
            if let Some(idx) = self.tracks.iter().position(|t| t.id == id) {
                self.reconnect_track_input(idx);
            }
        }

        // `daw_muted` isn't in the snapshot; recompute from the restored
        // `solo` flags.
        self.recompute_daw_mutes();
        self.debug_check_hierarchy();
    }

    /// A plugin window's undo or redo of an app step (a Groovebox's pattern, a Sampler's slice
    /// table): taken only while the newest app step is one of this track's window, so it never
    /// reaches an edit made elsewhere since.
    pub(crate) fn step_window_app_undo(
        &mut self,
        track_id: u64,
        step: crate::edit_history::UndoStep,
    ) {
        if !self.top_step_is_the_windows(track_id, step) {
            self.status.warn(
                "The newest change was made outside this window: undo it in the main window."
                    .to_string(),
            );
            return;
        }
        match step {
            crate::edit_history::UndoStep::Undo => self.undo_step(),
            crate::edit_history::UndoStep::Redo => self.redo_step(),
        };
    }

    /// Whether the step `step` would take was made by track `track_id`'s plugin window.
    fn top_step_is_the_windows(&self, track_id: u64, step: crate::edit_history::UndoStep) -> bool {
        let stack = match step {
            crate::edit_history::UndoStep::Undo => &self.undo.undo_stack,
            crate::edit_history::UndoStep::Redo => &self.undo.redo_stack,
        };
        stack.last().is_some_and(|top| top.origin == Some(track_id))
    }

    /// Marks the step just pushed as made by track `idx`'s plugin window and gives it its place
    /// in the window's undo order, so the window's Ctrl+Z finds it and no other window's does.
    pub(crate) fn record_window_step(&mut self, idx: usize) {
        let id = self.tracks[idx].id;
        if let Some(top) = self.undo.undo_stack.last_mut() {
            top.origin = Some(id);
        }
        self.tracks[idx]
            .window_lanes
            .record(crate::edit_history::UndoLane::App);
    }

    /// The window lanes follow a main-window undo or redo of a window's step, so the window's
    /// next Ctrl+Z goes to what is really its newest edit.
    fn window_step_taken_elsewhere(
        &mut self,
        origin: Option<u64>,
        step: crate::edit_history::UndoStep,
    ) {
        if let Some(track) = origin.and_then(|id| self.tracks.iter_mut().find(|t| t.id == id)) {
            track.window_lanes.follow_app_step(step);
        }
    }

    /// Crosses `snapshot`'s disk move, if it has one, and gives `current` the way back. On a
    /// failure (the name taken, the file moved or deleted outside the app) the status bar says
    /// so and `Err(true)` is returned with nothing touched, the history to be cleared; a file
    /// emptied from the wastebasket, or one the song uses by now, gives `Err(false)`. A move into
    /// the wastebasket goes through `trash::put` again: its name may differ the second time.
    fn move_on_disk(
        &mut self,
        snapshot: &AppSnapshot,
        current: &mut AppSnapshot,
    ) -> Result<(), bool> {
        use crate::platform::trash;
        let (from, to) = match &snapshot.disk_step {
            None => return Ok(()),
            Some(DiskStep::Move(from, to)) => (from, to),
            Some(DiskStep::MakeFolder(dir)) => {
                if let Err(e) = std::fs::create_dir(dir) {
                    let dir = dir.display();
                    self.status.error(format!(
                        "Can't make {dir} again: {e}. Undo history cleared."
                    ));
                    return Err(true);
                }
                current.disk_step = Some(DiskStep::RemoveFolder(dir.clone()));
                self.sample_dir_cache.clear();
                return Ok(());
            }
            Some(DiskStep::RemoveFolder(dir)) => {
                if let Err(e) = std::fs::remove_dir(dir) {
                    let name = dir.file_name().unwrap_or_default().to_string_lossy();
                    self.status.warn(format!("{name} is not removed: {e}"));
                    return Err(false);
                }
                current.disk_step = Some(DiskStep::MakeFolder(dir.clone()));
                self.sample_dir_cache.clear();
                return Ok(());
            }
        };
        if trash::is_in_wastebasket(from) && from.symlink_metadata().is_err() {
            let name = to.file_name().unwrap_or_default().to_string_lossy();
            let bin = trash::bin_name();
            self.status
                .warn(format!("{name} is no longer in the {bin}"));
            return Err(false);
        }
        // The song may use the file by now (a pad load is no undo step), as a delete asks.
        if trash::is_in_wastebasket(to) {
            if let Err(why) = self.refuse_sample_delete(from) {
                self.status.warn(why);
                return Err(false);
            }
        }
        // A kit or a player may have loaded from the place this move leaves (no step says so).
        let binned = trash::is_in_wastebasket(from) || trash::is_in_wastebasket(to);
        if !binned && self.named_by_a_plugin(from) {
            let name = from.file_name().unwrap_or_default().to_string_lossy();
            self.status.error(format!(
                "{name} is used in this song: not moved. Undo history cleared."
            ));
            return Err(true);
        }
        // Or a version was saved by name since the move.
        if let Some(Err(refusal)) = (!binned).then(|| self.refuse_version_named(from)) {
            self.status
                .error(format!("{refusal}. Undo history cleared."));
            return Err(true);
        }
        // A file going into the wastebasket (redo of a delete) leaves the selection on its
        // neighbour, as the delete did; read before the file leaves its folder.
        let neighbour = (trash::is_in_wastebasket(to)
            && self.browser_selection.sample.as_deref() == Some(from.as_path()))
        .then(|| self.sample_neighbour(from));
        let moved = if trash::is_in_wastebasket(to) {
            crate::settings::trash_home()
                .ok_or_else(|| format!("no {} folder", trash::bin_name()))
                .and_then(|home| trash::put(from, &home).map_err(|e| e.to_string()))
        } else if to.exists() {
            // `rename` would silently replace a file on Linux.
            Err(format!("{} already exists", to.display()))
        } else {
            std::fs::rename(from, to)
                .map(|()| to.clone())
                .map_err(|e| e.to_string())
        };
        let to = match moved {
            Ok(to) => to,
            Err(why) => {
                let failed = if trash::is_in_wastebasket(to) {
                    let name = from.file_name().unwrap_or_default().to_string_lossy();
                    format!("Can't delete {name} again")
                } else {
                    format!("Can't rename {} to {}", from.display(), to.display())
                };
                self.status
                    .error(format!("{failed}: {why}. Undo history cleared."));
                return Err(true);
            }
        };
        current.disk_step = Some(DiskStep::Move(to.clone(), from.clone()));
        trash::release(from);
        self.follow_sample_move(from, &to);
        if let Some(next) = neighbour {
            self.browser_selection.sample = next;
        }
        self.sample_dir_cache.clear();
        self.preview_decoder.clear();
        Ok(())
    }

    /// Moves the `files` a removal leaves unused into the wastebasket, the way back on the
    /// newest undo step; how many went. One that cannot go stays and is named.
    pub(crate) fn bin_removed_files(&mut self, files: Vec<PathBuf>) -> usize {
        let (mut moved, mut failed) = (Vec::new(), Vec::new());
        for file in files {
            match put_in_wastebasket(&file) {
                Some(binned) => moved.push((binned, file)),
                None => failed.push(file),
            }
        }
        self.say_unmoved(&failed, TO_WASTEBASKET);
        let count = moved.len();
        if let Some(step) = self.undo.undo_stack.last_mut() {
            step.removed_files = moved;
        }
        count
    }

    /// Carries a removal's files across an undo or redo, after the restore, so one going into
    /// the wastebasket again is judged by the song that results: one used by now stays. A move
    /// that fails is named; one an undo could not bring back is kept for the next undo.
    fn cross_removed_files(
        &mut self,
        files: Vec<(PathBuf, PathBuf)>,
        undo: bool,
    ) -> Vec<(PathBuf, PathBuf)> {
        use crate::platform::trash;
        if files.is_empty() {
            return files;
        }
        let (mut back, mut failed) = (Vec::new(), Vec::new());
        if undo {
            for (binned, original) in files {
                if crate::project::move_without_overwriting(&binned, &original).is_ok() {
                    trash::release(&binned);
                    back.push((original, binned));
                } else {
                    failed.push(original.clone());
                    back.push((binned, original));
                }
            }
        } else {
            // What an undo could not bring back still lies in the wastebasket.
            let (kept, going): (Vec<_>, Vec<_>) =
                (files.into_iter()).partition(|(from, _)| trash::is_in_wastebasket(from));
            back = kept;
            let originals = (going.into_iter())
                .map(|(original, _)| original)
                .filter(|file| self.refuse_inside_a_read_only_song(file).is_ok())
                .collect();
            for original in self.free_to_go(self.save.home.dir(), originals) {
                match put_in_wastebasket(&original) {
                    Some(binned) => back.push((binned, original)),
                    None => failed.push(original),
                }
            }
        }
        self.sample_dir_cache.clear();
        self.preview_decoder.clear();
        self.say_unmoved(&failed, if undo { BACK } else { TO_WASTEBASKET });
        back
    }

    /// Names the files of a removal, or of its way back, that stayed where they were.
    fn say_unmoved(&mut self, failed: &[PathBuf], way: &str) {
        if failed.is_empty() {
            return;
        }
        let names: Vec<_> = (failed.iter().take(3))
            .map(|p| p.file_name().unwrap_or_default().to_string_lossy())
            .collect();
        let mut names = names.join(", ");
        if failed.len() > 3 {
            names = format!("{names} and {} more", failed.len() - 3);
        }
        self.status.error(format!("Couldn't move {names} {way}."));
    }

    /// Makes the folder `dir` as an undo step of its own: undo removes it while it is empty.
    pub(crate) fn make_folder_with_undo(&mut self, dir: &Path) -> Result<(), String> {
        let mut snapshot = self.snapshot_tracks();
        std::fs::create_dir(dir).map_err(|e| e.to_string())?;
        snapshot.disk_step = Some(DiskStep::RemoveFolder(dir.to_path_buf()));
        self.push_app_undo_snapshot(snapshot);
        self.sample_dir_cache.clear();
        Ok(())
    }

    /// Renames or moves `old` to `new` on disk as an undo step of its own: undo moves it back,
    /// redo forward (`move_on_disk`). The caller has checked `new` is free; the links are its
    /// to update afterwards.
    pub(crate) fn rename_on_disk_with_undo(
        &mut self,
        old: &Path,
        new: &Path,
    ) -> Result<(), String> {
        self.move_on_disk_with_undo(old, || {
            let name = old.file_name().unwrap_or_default().to_string_lossy();
            // Asked again here: `rename` would silently replace a file on Linux.
            if new.symlink_metadata().is_ok() {
                return Err(format!("{name} already exists."));
            }
            std::fs::rename(old, new).map_err(|e| match e.kind() {
                std::io::ErrorKind::CrossesDevices => {
                    format!("{name} lies on another disk: move it in your file manager")
                }
                _ => e.to_string(),
            })?;
            Ok(new.to_path_buf())
        })
    }

    /// `old` is moved by `mv`, which returns where the file went, as an undo step of its own.
    pub(crate) fn move_on_disk_with_undo<E>(
        &mut self,
        old: &Path,
        mv: impl FnOnce() -> Result<PathBuf, E>,
    ) -> Result<(), E> {
        let mut snapshot = self.snapshot_tracks();
        snapshot.disk_step = Some(DiskStep::Move(mv()?, old.to_path_buf()));
        self.push_app_undo_snapshot(snapshot);
        self.sample_dir_cache.clear();
        self.preview_decoder.clear();
        Ok(())
    }

    pub(crate) fn undo(&mut self) {
        let origin = self.undo_step();
        self.window_step_taken_elsewhere(origin, crate::edit_history::UndoStep::Undo);
    }

    pub(crate) fn redo(&mut self) {
        let origin = self.redo_step();
        self.window_step_taken_elsewhere(origin, crate::edit_history::UndoStep::Redo);
    }

    /// Undoes the newest step; the track whose window made it, if one did.
    fn undo_step(&mut self) -> Option<u64> {
        self.commit_param_gesture();
        if let Some(mut snapshot) = self.undo.undo_stack.pop() {
            let mut current = self.snapshot_tracks();
            current.origin = snapshot.origin;
            let origin = snapshot.origin;
            if let Err(clear) = self.move_on_disk(&snapshot, &mut current) {
                // The state stays as it is, and every older step names files that
                // stand differently now.
                if clear {
                    self.undo.undo_stack.clear();
                }
                return None;
            }
            // Before the restore, which may report a problem of its own.
            self.status.info("Undo");
            let removed = std::mem::take(&mut snapshot.removed_files);
            self.restore_snapshot(snapshot, &mut current);
            current.removed_files = self.cross_removed_files(removed, true);
            // The restored links are read by this frame's gates, before the per-frame pass.
            self.refresh_bus_children();
            crate::edit_history::note_edit();
            self.undo.redo_stack.push(current);
            self.pending_track_removal.clear();
            return origin;
        }
        None
    }

    /// Redoes the newest undone step; the track whose window made it, if one did.
    fn redo_step(&mut self) -> Option<u64> {
        self.commit_param_gesture();
        if let Some(mut snapshot) = self.undo.redo_stack.pop() {
            let mut current = self.snapshot_tracks();
            current.origin = snapshot.origin;
            let origin = snapshot.origin;
            if self.move_on_disk(&snapshot, &mut current).is_err() {
                self.undo.redo_stack.clear();
                return None;
            }
            self.status.info("Redo");
            let removed = std::mem::take(&mut snapshot.removed_files);
            self.restore_snapshot(snapshot, &mut current);
            current.removed_files = self.cross_removed_files(removed, false);
            // The restored links are read by this frame's gates, before the per-frame pass.
            self.refresh_bus_children();
            crate::edit_history::note_edit();
            self.push_numbered(current);
            self.pending_track_removal.clear();
            return origin;
        }
        None
    }

    /// Marks the current state as the last saved one (after a save, or a
    /// fresh New/Open).
    pub(crate) fn mark_saved(&mut self) {
        let pair = self.change_pair();
        self.mark_written();
        self.save.mark_packed(pair);
    }

    /// A Manual or Full write of the working folder: the autosave's own baseline moves, a
    /// package's does not (only a pack moves that).
    pub(crate) fn mark_written(&mut self) {
        let pair = self.change_pair();
        self.save.autosave.mark_full(self.ui_time, pair);
        self.save.last_dirty_check = f64::NEG_INFINITY;
    }

    /// A 64-bit hash of every plugin's state: params, dirty epoch and effect chain, hashed
    /// straight in (no names, no copies: a Surge FX alone has hundreds of params). Controls
    /// an automation lane drives are left out (`automated_cells`). Polled every
    /// `DIRTY_CHECK_INTERVAL_SECS` while a project is open, and on a close request.
    pub(crate) fn plugin_hash(&self) -> u64 {
        use std::hash::Hasher;
        let skip = self.automated_cells();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let hasher = &mut hasher;
        for track in &self.tracks {
            let controls: &[crate::effects::EffectControl] = match &track.slot {
                InstrumentSlot::Empty => &[],
                InstrumentSlot::Plugin(handle) => {
                    std::hash::Hash::hash(&handle.source, hasher);
                    &handle.controls
                }
                InstrumentSlot::Missing { plugin, .. } => {
                    std::hash::Hash::hash(&plugin.source, hasher);
                    &[]
                }
            };
            hash_plugin_state(
                hasher,
                controls,
                track.track.instrument_state_dirty_epoch(),
                &skip,
            );
            for chain in track.track.effect_chains() {
                chain_fingerprint(hasher, chain, true, &skip);
            }
        }
        if let Some(audio) = &self.audio {
            chain_fingerprint(hasher, &audio.master_effects, true, &skip);
        }
        hasher.finish()
    }

    /// The value cells of every control some Automation track targets: automation writes
    /// them while the song plays, which is not the user's edit.
    pub(crate) fn automated_cells(&self) -> AutomatedCells {
        let master = self.audio.as_ref().map(|a| &*a.master_effects);
        self.tracks
            .iter()
            .flat_map(|t| t.live_targets())
            .filter_map(|id| parameters::control_of(&self.tracks, master, id))
            .map(|c| Arc::as_ptr(&c.value))
            .collect()
    }

    /// Whether the session differs from its last save: an undo step made, undone or redone
    /// since (`edit_history::edit_revision`), or a plugin's own state changed, or the song
    /// still uses a sound in project staging (only a user Save collects it into the song).
    pub(crate) fn differs_from_saved(&self) -> bool {
        self.differs_from(self.change_pair())
    }

    /// `differs_from_saved` for a `change_pair` already computed this pass. The staging test is
    /// a path-prefix check over the used samples; a staged file that is gone does not count
    /// (a save keeps its path and could never collect it).
    pub(crate) fn differs_from(&self, pair: crate::app_state::ChangePair) -> bool {
        let staging = self.online().project_staging.clone();
        self.save.kept_baseline() != Some(pair)
            || self.save.states_in_staging
            || self
                .own_sample_paths()
                .any(|p| p.starts_with(&staging) && p.is_file())
    }

    /// What the session looks like to the saves: the edit revision and the plugins' hash.
    pub(crate) fn change_pair(&self) -> crate::app_state::ChangePair {
        (crate::edit_history::edit_revision(), self.plugin_hash())
    }

    /// One number for "an input of a frozen track may have changed": the edit revision (a view
    /// setting such as a piano roll's tab left out), the plugins' state, tempo, meter and sample rate.
    pub(crate) fn change_key(&self) -> u64 {
        self.change_key_with(self.plugin_hash())
    }

    /// `change_key` for a `plugin_hash` already computed this pass.
    pub(crate) fn change_key_with(&self, plugin_hash: u64) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        crate::edit_history::edit_revision_of_content().hash(&mut h);
        plugin_hash.hash(&mut h);
        self.tempo_bpm.to_bits().hash(&mut h);
        (self.time_sig_num, self.time_sig_den).hash(&mut h);
        self.audio.as_ref().map(|a| a.sample_rate).hash(&mut h);
        h.finish()
    }
}

/// The value cells of the automated controls, by address.
pub(crate) type AutomatedCells = std::collections::HashSet<*const crate::atomic_value::AtomicF32>;

/// One plugin's share of the plugin hash: its param values in index
/// order (the index is a control's identity) and its dirty epoch. A
/// read-only param (CLAP `IS_READONLY`, VST3 `kIsReadOnly`) is left out:
/// it is the plugin's output, often a meter such as gain reduction, which
/// would otherwise read as unsaved work for as long as it moves.
pub(crate) fn hash_plugin_state(
    hasher: &mut impl std::hash::Hasher,
    controls: &[crate::effects::EffectControl],
    dirty_epoch: u64,
    automated: &AutomatedCells,
) {
    hasher.write_usize(controls.len());
    for control in controls {
        if is_users_value(control, automated) {
            hasher.write_u32(control.value.get().to_bits());
        }
    }
    hasher.write_u64(dirty_epoch);
}

/// Whether a control's value is the user's work: not a plugin's output (a meter) and not
/// driven by an automation lane. The one rule of the plugin hash and of the piece watch.
pub(crate) fn is_users_value(
    control: &crate::effects::EffectControl,
    automated: &AutomatedCells,
) -> bool {
    !control.flags().read_only() && !automated.contains(&Arc::as_ptr(&control.value))
}

/// An effect chain's share of the plugin hash, the same for a
/// track's chain and Master's: each slot in order (so a reorder counts),
/// by its plugin's identity, bypass, sidechain and MIDI sources and plugin state.
///
/// `include_enabled` is off for a freeze's digest: a wet freeze plays its
/// file whatever the chain's switch says.
pub(crate) fn chain_fingerprint(
    hasher: &mut impl std::hash::Hasher,
    chain: &crate::effects::EffectChain,
    include_enabled: bool,
    automated: &AutomatedCells,
) {
    use std::hash::Hash;
    if include_enabled {
        hasher.write_u8(chain.is_enabled() as u8);
    }
    chain.with_slots(|slots| {
        hasher.write_usize(slots.len());
        for slot in slots {
            slot.source.hash(hasher);
            hasher.write_u8(slot.is_bypassed() as u8);
            hasher.write_u64(slot.sidechain.fingerprint());
            hasher.write_u64(slot.midi.fingerprint());
            hash_plugin_state(
                hasher,
                &slot.controls,
                slot.readouts.state_dirty_epoch(),
                automated,
            );
        }
    });
}

/// Whether `track` can keep its live instrument for a snapshot slot: the
/// same plugin (CLAP path + id, VST3 module + class, or none). A plain
/// instrument track's sample is part of that too, since a snapshot without
/// one can't be reached by loading a sample in place; it's reloaded in
/// place when it merely differs (`reload_changed_sample`). A Sample/Recording
/// track has no instrument, so its sample never counts.
/// Whether live `slot` is still the checkpoint's `entry`: the same id and, for a
/// placeholder, the same one (a Retry, Locate or Replace made a different slot).
/// A checkpoint's clips carry content only (`snapshot_clone`: no editor history). Each restored
/// clip the restore left unchanged gets its live clip's history back; one it changed starts
/// empty, as its old steps no longer fit the notes.
fn keep_histories_of_unchanged<C>(
    live: &mut [C],
    restored: &mut [C],
    unchanged: impl Fn(&C, &C) -> bool,
    swap_histories: impl Fn(&mut C, &mut C),
) {
    for clip in restored {
        if let Some(old) = live.iter_mut().find(|old| unchanged(old, clip)) {
            swap_histories(old, clip);
        }
    }
}

/// A restore leaves what the piano roll shows as the live clip has it: the tab (`pitch_view`,
/// saved with the clip) and the Ghost notes toggle (not saved), neither an edit to take back. A
/// clip the restore brings back keeps its snapshot's values.
fn carry_view_state_over(live: &[midi_clip::MidiClip], restored: &mut [midi_clip::MidiClip]) {
    for clip in restored {
        if let Some(old) = live.iter().find(|old| old.id == clip.id) {
            clip.pitch_view = old.pitch_view;
            clip.ghost_notes = old.ghost_notes;
        }
    }
}

fn survives(slot: &crate::effects::EffectSlot, entry: &EffectSnap) -> bool {
    slot.id == entry.id
        && match (&slot.missing, &entry.missing) {
            (None, None) => true,
            (Some(live), Some(then)) => Arc::ptr_eq(live, then),
            _ => false,
        }
}

fn keeps_instrument(track: &Track, slot: &SlotSnap) -> bool {
    match (slot, &track.slot) {
        (SlotSnap::Empty, InstrumentSlot::Empty) => true,
        (SlotSnap::Missing { plugin, .. }, InstrumentSlot::Missing { plugin: live, .. }) => {
            Arc::ptr_eq(plugin, live)
        }
        (
            SlotSnap::Plugin {
                source,
                sample_path,
                ..
            },
            InstrumentSlot::Plugin(handle),
        ) => {
            *source == handle.source
                && (sample_path.is_some() || handle.sample_path.lock_ignore_poison().is_none())
        }
        _ => false,
    }
}

/// On a plain instrument track, reloads the snapshot's sample into the
/// kept instrument if it differs from the loaded one. Its parameters are
/// left alone: they belong to its editor window's own undo
/// (`param_undo`), so an app undo never changes a knob the user can't
/// see. A missing instrument only takes the path back.
fn reload_changed_sample(track: &mut Track, slot: &SlotSnap, sample_rate: u32) {
    if let (
        SlotSnap::Missing {
            sample_path: then, ..
        },
        InstrumentSlot::Missing { sample_path, .. },
    ) = (slot, &mut track.slot)
    {
        sample_path.clone_from(then);
    } else if let (
        SlotSnap::Plugin {
            sample_path: Some(path),
            ..
        },
        InstrumentSlot::Plugin(handle),
    ) = (slot, &track.slot)
    {
        if handle.sample_path.lock_ignore_poison().as_deref() != Some(path.as_path()) {
            reload_sample(track, handle, path, sample_rate);
        }
    }
}

fn reload_sample(track: &Track, handle: &crate::InstrumentHandle, path: &Path, sample_rate: u32) {
    if let Ok(buffer) = audio::load_audio_file_resampled(path, sample_rate) {
        if track.track.instrument_load_sample(buffer) {
            *handle.sample_path.lock_ignore_poison() = Some(path.to_path_buf());
        }
    }
}

#[cfg(test)]
mod height_undo_tests {
    use crate::track_layout::{HeightState, TrackHeight};
    use crate::{InstrumentKind, SlimphonicApp};

    /// A height or fold change made after an undo checkpoint is one undo
    /// step: undo brings every track's height, multiple, fold state and
    /// height-before-fold back, redo reapplies them; and each one counts
    /// as an unsaved change.
    #[test]
    fn undo_restores_heights_and_fold_state() {
        let mut app = SlimphonicApp::for_test();
        let a = app.add_track(InstrumentKind::Bus);
        let b = app.add_track(InstrumentKind::Bus);
        let group = app.add_group_track();
        app.mark_saved();
        let heights = |app: &SlimphonicApp| -> Vec<(TrackHeight, bool, Option<TrackHeight>)> {
            app.tracks
                .iter()
                .map(|t| (t.height, t.folded, t.height_before_fold))
                .collect()
        };
        let before = heights(&app);

        app.push_app_undo();
        app.tracks[a].height = TrackHeight {
            state: HeightState::Expanded,
            expanded_multiple: Some(3.0),
        };
        app.tracks[b].height.state = HeightState::Collapsed;
        app.tracks[b].height_before_fold = Some(TrackHeight::STANDARD);
        app.tracks[group].folded = true;
        let after = heights(&app);
        assert!(app.differs_from_saved(), "a height change is unsaved");

        app.undo();
        assert_eq!(heights(&app), before);
        assert!(app.differs_from_saved(), "undo is a step of its own");
        app.redo();
        assert_eq!(heights(&app), after);
    }
}

#[cfg(test)]
mod loop_range_undo_tests {
    use crate::loop_range::LoopRange;
    use crate::SlimphonicApp;

    fn range(start: f32, end: f32) -> Option<LoopRange> {
        LoopRange::new(start, end)
    }

    /// One gesture: a checkpoint at its start, the range as it ends.
    fn gesture(app: &mut SlimphonicApp, to: Option<LoopRange>) -> bool {
        app.begin_loop_range_edit();
        if let Some(r) = to {
            app.apply_loop_range_edit(r);
        }
        app.end_loop_range_edit()
    }

    /// Create, resize, move and remove are one undo step each; undo and
    /// redo walk them both ways and never move the start position.
    #[test]
    fn range_edits_undo_and_redo_one_gesture_at_a_time() {
        let mut app = SlimphonicApp::for_test();
        assert!(gesture(&mut app, range(4.0, 8.0)), "create");
        assert!(gesture(&mut app, range(4.0, 10.0)), "resize");
        assert!(gesture(&mut app, range(6.0, 12.0)), "move");
        app.remove_loop_range();
        assert_eq!(app.undo.undo_stack.len(), 4);
        let start = app.transport_start.start_beat;
        assert_eq!(start, 6.0);

        let states = [range(6.0, 12.0), range(4.0, 10.0), range(4.0, 8.0), None];
        for expected in states {
            app.undo();
            assert_eq!(app.song_loop.range, expected);
            assert_eq!(app.transport_start.start_beat, start);
        }
        for expected in [range(4.0, 8.0), range(4.0, 10.0), range(6.0, 12.0), None] {
            app.redo();
            assert_eq!(app.song_loop.range, expected);
        }
        assert_eq!(app.transport_start.start_beat, start);
    }

    /// A gesture that changes nothing (a click) leaves no undo step, and a
    /// removal with no range neither.
    #[test]
    fn a_gesture_that_changes_nothing_leaves_no_undo_step() {
        let mut app = SlimphonicApp::for_test();
        assert!(!gesture(&mut app, None));
        app.remove_loop_range();
        assert!(app.undo.undo_stack.is_empty());
        assert!(gesture(&mut app, range(4.0, 8.0)));
        assert!(!gesture(&mut app, range(4.0, 8.0)), "dragged back");
        assert_eq!(app.undo.undo_stack.len(), 1);
    }

    /// The range is saved work: each gesture is an undo step, so it marks
    /// the project unsaved, even one that moves it back.
    #[test]
    fn moving_the_range_is_unsaved_work() {
        let mut app = SlimphonicApp::for_test();
        gesture(&mut app, range(4.0, 8.0));
        app.mark_saved();
        assert!(!app.differs_from_saved());
        gesture(&mut app, range(5.0, 9.0));
        assert!(app.differs_from_saved());
        app.mark_saved();
        gesture(&mut app, range(5.0, 9.0));
        assert!(!app.differs_from_saved(), "a click that changed nothing");
        app.remove_loop_range();
        assert!(app.differs_from_saved());
    }
}

#[cfg(test)]
mod chain_power_undo_tests {
    use crate::{InstrumentKind, SlimphonicApp};

    fn app_on_fake() -> SlimphonicApp {
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        SlimphonicApp::new(egui::Context::default(), Some(engine), None)
    }

    /// The switch is no undo step, but an unrelated step puts it back as it
    /// was at its checkpoint, for a track's chain and Master's.
    #[test]
    fn an_unrelated_undo_restores_each_chains_power_as_it_was_at_the_checkpoint() {
        let mut app = app_on_fake();
        let idx = app.add_track(InstrumentKind::Bus);
        let track = app.tracks[idx].track.clone();
        let master = app.audio.as_ref().unwrap().master_effects.clone();
        track.effects.set_enabled(false);
        master.set_enabled(false);
        let depth = app.undo.undo_stack.len();
        app.push_app_undo();
        track.effects.set_enabled(true);
        master.set_enabled(true);
        assert_eq!(
            app.undo.undo_stack.len(),
            depth + 1,
            "toggling pushed nothing"
        );

        app.undo();
        assert!(!track.effects.is_enabled());
        assert!(!master.is_enabled());
        app.redo();
        assert!(track.effects.is_enabled());
        assert!(master.is_enabled());
    }

    #[test]
    fn switching_a_chain_off_is_unsaved_work() {
        let mut app = app_on_fake();
        let idx = app.add_track(InstrumentKind::Bus);
        let before = app.plugin_hash();
        app.tracks[idx].track.effects.set_enabled(false);
        assert_ne!(app.plugin_hash(), before);
        app.tracks[idx].track.effects.set_enabled(true);
        assert_eq!(app.plugin_hash(), before);
    }
}

#[cfg(test)]
mod unsaved_plugin_state_tests {
    use crate::atomic_value::AtomicF32;
    use crate::clap_host::fake_plugin::{fake_effect, FakeState};
    use crate::effects::{EffectControl, EffectSlot, NoopEffect};
    use crate::lock::LockIgnorePoison;
    use crate::plugin_source::PluginSource;
    use crate::{AnyPluginInfo, InstrumentKind, SlimphonicApp};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    use test_tmp::TestDir;

    fn noop_slot(name: &str) -> Arc<EffectSlot> {
        let control = EffectControl::new(
            "Amount".to_string(),
            Arc::new(AtomicF32::new(0.5)),
            0.0,
            1.0,
            0.5,
        );
        EffectSlot::new(
            name.to_string(),
            PluginSource::Clap {
                path: format!("/nowhere/{name}.clap").into(),
                plugin_id: format!("com.example.{name}"),
            },
            vec![control],
            Box::new(NoopEffect),
            None,
        )
    }

    fn fake_slot(state: Arc<FakeState>) -> Arc<EffectSlot> {
        let (processor, controls) = fake_effect(state, "Fake");
        EffectSlot::new(
            "Fake".to_string(),
            PluginSource::Clap {
                path: "/nowhere/fake.clap".into(),
                plugin_id: "com.slimphonic.fake".to_string(),
            },
            controls,
            processor,
            None,
        )
    }

    /// A saved project with one Bus track holding `slots`.
    fn saved_project_with(slots: Vec<Arc<EffectSlot>>) -> SlimphonicApp {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(InstrumentKind::Bus);
        app.tracks[idx]
            .track
            .effects
            .edit(|chain| chain.extend(slots));
        app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
        app.mark_saved();
        assert!(!app.has_unsaved_work());
        app
    }

    /// Effect slots are part of the unsaved-work check: a param, a bypass
    /// and a reorder each count, and undoing the change by hand reads as
    /// saved again (the fingerprint is of values, not of edits).
    #[test]
    fn effect_params_bypass_and_order_are_unsaved_work() {
        let (a, b) = (noop_slot("a"), noop_slot("b"));
        let app = saved_project_with(vec![a.clone(), b.clone()]);
        let chain = &app.tracks[0].track.effects;

        a.controls[0].value.set(0.75);
        assert!(app.has_unsaved_work(), "a param");
        a.controls[0].value.set(0.5);
        assert!(!app.has_unsaved_work());

        b.set_bypassed(true);
        assert!(app.has_unsaved_work(), "a bypass");
        b.set_bypassed(false);
        assert!(!app.has_unsaved_work());

        chain.edit(|slots| slots.swap(0, 1));
        assert!(app.has_unsaved_work(), "a reorder");
        chain.edit(|slots| slots.swap(0, 1));
        assert!(!app.has_unsaved_work());

        chain.edit(|slots| slots.pop());
        assert!(app.has_unsaved_work(), "a removal");
    }

    /// A read-only param (a meter a plugin publishes as a param, in either
    /// format's flag) moving is not unsaved work; a writable one still is.
    #[test]
    fn a_read_only_param_moving_is_not_unsaved_work() {
        let (clap, vst3) = (noop_slot("clap meter"), noop_slot("vst3 meter"));
        let mut app = saved_project_with(vec![clap.clone(), vst3.clone()]);
        for (slot, flags) in [
            (
                &clap,
                crate::effects::ControlFlags::from_clap(clap_abi::CLAP_PARAM_IS_READONLY),
            ),
            (&vst3, crate::effects::ControlFlags::from_vst3(2, 0)),
        ] {
            assert!(flags.read_only());
            slot.controls[0].set_meta(crate::effects::ControlMeta {
                module: Arc::from(""),
                flags,
                step_count: 0,
            });
        }
        app.mark_saved();
        for slot in [&clap, &vst3] {
            slot.controls[0].value.set(0.9);
            assert!(!app.has_unsaved_work(), "{}", slot.display_name);
        }
        clap.controls[0].set_meta(crate::effects::ControlMeta {
            module: Arc::from(""),
            flags: crate::effects::ControlFlags::from_clap(0),
            step_count: 0,
        });
        assert!(app.has_unsaved_work(), "writable again: its value counts");
    }

    /// An instrument's dirty epoch counts like an effect's.
    #[test]
    fn an_instrument_state_change_is_unsaved_work() {
        let app = saved_project_with(Vec::new());
        app.tracks[0].track.instrument_readouts().mark_state_dirty();
        assert!(app.has_unsaved_work());
    }

    /// A plugin's `mark_dirty` (a change in its own window that no param
    /// shows) is unsaved work, and a save takes it in.
    #[test]
    fn a_plugin_marking_its_state_dirty_is_unsaved_until_saved() {
        crate::settings::with_temp_config_home(|| {
            let state = Arc::new(FakeState::default());
            state.answers.lock_ignore_poison().push(c"clap.state");
            let mut app = saved_project_with(vec![fake_slot(state.clone())]);
            let dir = TestDir::new("mark_dirty");
            app.save.home = crate::app_state::ProjectHome::Saved(dir.to_path_buf());
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save should succeed");
            assert!(!app.has_unsaved_work());

            state.mark_dirty();
            assert!(app.has_unsaved_work(), "the plugin's own change");
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save should succeed");
            assert!(!app.has_unsaved_work(), "the save saw it");
        });
    }

    /// A plugin that calls `mark_dirty` while the host loads its state (a
    /// project open, an undo restore) leaves the project saved; the same
    /// load as the user's preset pick counts once.
    #[test]
    fn mark_dirty_during_a_host_state_load_keeps_the_project_saved() {
        let state = Arc::new(FakeState::default());
        state.answers.lock_ignore_poison().push(c"clap.state");
        state.mark_dirty_in_load.store(true, Ordering::Relaxed);
        let slot = fake_slot(state.clone());
        let app = saved_project_with(vec![slot.clone()]);
        let saved = slot
            .with_native_gui_mut(|gui| gui.save_state())
            .flatten()
            .expect("the fake saves");
        assert_eq!(
            slot.with_native_gui_mut(|gui| gui.load_state(&saved)),
            Some(true)
        );
        assert_eq!(state.state_loads.load(Ordering::Relaxed), 1);
        assert!(!app.has_unsaved_work(), "the host's own load");

        slot.with_native_gui_mut(|gui| gui.note_user_state_load());
        assert!(app.has_unsaved_work(), "a load the user asked for");
    }

    /// End to end with real bundled plugins (a Sampler instrument and a
    /// Gate effect, both with `clap.state`): an opened project reads as
    /// saved.
    #[test]
    fn an_opened_project_with_plugins_reads_as_saved() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::for_test();
            let idx = app.add_track(InstrumentKind::Sampler);
            let gate = crate::clap_host::plugins_in_file(&crate::plugin_library::bundled_clap(
                "slimphonic_gate",
                "gate.clap",
            ))
            .expect("the bundled Gate scans")
            .remove(0);
            let chain = app.tracks[idx].track.clone();
            app.add_effect_to_chain(&chain.effects, &AnyPluginInfo::from_arc(Arc::new(gate)));
            assert_eq!(chain.effects.snapshot().len(), 1, "the Gate loaded");
            chain.effects.snapshot()[0].controls[0].value.set(0.3);

            let dir = TestDir::new("open");
            app.save.home = crate::app_state::ProjectHome::Saved(dir.to_path_buf());
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save should succeed");
            assert!(!app.has_unsaved_work());

            let mut reopened = SlimphonicApp::for_test();
            reopened.open_project(dir.to_path_buf()).expect("opens");
            assert_eq!(reopened.tracks[0].track.effects.snapshot().len(), 1);
            assert!(!reopened.has_unsaved_work(), "an opened project is saved");
        });
    }
}

#[cfg(test)]
mod plugin_hash_bench {
    use crate::atomic_value::AtomicF32;
    use crate::effects::{EffectControl, EffectSlot, NoopEffect};
    use crate::plugin_source::PluginSource;
    use crate::{InstrumentHandle, InstrumentKind, InstrumentSlot, SlimphonicApp};
    use std::sync::{Arc, Mutex};

    fn controls(n: usize) -> Vec<EffectControl> {
        (0..n)
            .map(|i| {
                EffectControl::new(
                    format!("Parameter {i}"),
                    Arc::new(AtomicF32::new(0.5)),
                    0.0,
                    1.0,
                    0.0,
                )
            })
            .collect()
    }

    /// A heavy session: 32 instrument tracks of 300 params, each with
    /// four effects of 200 params.
    fn heavy_session() -> SlimphonicApp {
        let mut app = SlimphonicApp::for_test();
        for t in 0..32 {
            let idx = app.add_track(InstrumentKind::Bus);
            app.tracks[idx].slot = InstrumentSlot::Plugin(Arc::new(InstrumentHandle {
                source: crate::plugin_source::PluginSource::Clap {
                    path: format!("/usr/lib/clap/synth{t}.clap").into(),
                    plugin_id: format!("com.example.synth{t}"),
                },
                display_name: "Synth".to_string(),
                controls: controls(300),
                sample_path: Mutex::new(None),
                bar: Default::default(),
            }));
            for e in 0..4 {
                let slot = EffectSlot::new(
                    format!("Effect {e}"),
                    PluginSource::Clap {
                        path: format!("/usr/lib/clap/fx{e}.clap").into(),
                        plugin_id: format!("com.example.fx{e}"),
                    },
                    controls(200),
                    Box::new(NoopEffect),
                    None,
                );
                app.tracks[idx].track.effects.edit(|slots| slots.push(slot));
            }
        }
        app
    }

    /// The unsaved-changes check's cost on a heavy session; it runs every
    /// `DIRTY_CHECK_INTERVAL_SECS` while a project is open, and on a close
    /// request.
    #[test]
    #[ignore]
    fn bench_plugin_hash() {
        let app = heavy_session();
        let runs = 200;
        let _ = app.plugin_hash();
        let start = std::time::Instant::now();
        for _ in 0..runs {
            std::hint::black_box(app.plugin_hash());
        }
        let per = start.elapsed() / runs;
        println!("bench_plugin_hash: {per:?} per hash");
    }
}

#[cfg(test)]
mod unsaved_rule_tests {
    use crate::atomic_value::AtomicF32;
    use crate::edit_history::EditHistory;
    use crate::effects::{EffectControl, EffectSlot, NoopEffect};
    use crate::parameters::{ParameterId, ParameterOwner};
    use crate::plugin_source::PluginSource;
    use crate::{InstrumentKind, SlimphonicApp};
    use std::sync::Arc;

    fn app() -> SlimphonicApp {
        let mut app = SlimphonicApp::for_test();
        app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
        app.mark_saved();
        app
    }

    fn noop_slot() -> Arc<EffectSlot> {
        let control = EffectControl::new(
            "Amount".to_string(),
            Arc::new(AtomicF32::new(0.5)),
            0.0,
            1.0,
            0.5,
        )
        .with_stable_id(Some(0));
        EffectSlot::new(
            "Noop".to_string(),
            PluginSource::Clap {
                path: "/nowhere/noop.clap".into(),
                plugin_id: "com.example.noop".to_string(),
            },
            vec![control],
            Box::new(NoopEffect),
            None,
        )
    }

    /// Saves, runs `f`, and says whether the project then reads as unsaved.
    fn unsaved_after(app: &mut SlimphonicApp, f: impl FnOnce(&mut SlimphonicApp)) -> bool {
        app.mark_saved();
        f(app);
        app.has_unsaved_work()
    }

    #[test]
    fn every_history_push_marks_unsaved() {
        let mut a = app();
        assert!(unsaved_after(&mut a, |a| a.push_app_undo()), "app step");
        assert!(unsaved_after(&mut a, |a| a.undo()), "app undo");
        assert!(unsaved_after(&mut a, |a| a.redo()), "app redo");

        let mut history: EditHistory<i32> = EditHistory::new();
        assert!(unsaved_after(&mut a, |_| history.push(1)), "history push");
        assert!(unsaved_after(&mut a, |_| _ = history.undo(2)), "undo");
        assert!(unsaved_after(&mut a, |_| _ = history.redo(1)), "redo");

        let mut param = crate::param_undo::ParamUndo::default();
        let up = crate::param_undo::GestureInput::default();
        assert!(
            unsaved_after(&mut a, |_| {
                param.record_state_before(vec![1], 0.0);
                param.absorb(Vec::new(), &[], up);
            }),
            "param_undo push"
        );
        assert!(unsaved_after(&mut a, |_| _ = param.undo(&[], None)), "undo");
        assert!(unsaved_after(&mut a, |_| _ = param.redo(&[], None)), "redo");
    }

    #[test]
    fn a_step_with_nothing_to_undo_changes_nothing() {
        let mut a = app();
        assert!(!unsaved_after(&mut a, |a| a.undo()));
        assert!(!unsaved_after(&mut a, |a| a.redo()));
        let mut history: EditHistory<i32> = EditHistory::new();
        assert!(!unsaved_after(&mut a, |_| _ = history.undo(0)));
    }

    #[test]
    fn a_drag_that_changes_nothing_stays_saved() {
        let mut a = app();
        assert!(!unsaved_after(&mut a, |a| {
            a.push_app_undo();
            a.cancel_pending_undo();
        }));
    }

    #[test]
    fn folding_a_track_marks_unsaved() {
        let mut a = app();
        let group = a.add_group_track();
        let child = a.add_track(InstrumentKind::Bus);
        a.tracks[child].parent_id = Some(a.tracks[group].id);
        let id = a.tracks[group].id;
        assert!(unsaved_after(&mut a, |a| assert!(a.toggle_fold(id))));
    }

    #[test]
    fn changing_the_grid_does_not_mark_unsaved() {
        let mut a = app();
        assert!(!unsaved_after(&mut a, |a| {
            a.grid_division = 8;
            a.snap_enabled = !a.snap_enabled;
        }));
    }

    /// A track with one effect slot, and an Automation track aiming at its control.
    fn automated_effect(a: &mut SlimphonicApp) -> Arc<EffectSlot> {
        let idx = a.add_track(InstrumentKind::Bus);
        let slot = noop_slot();
        a.tracks[idx]
            .track
            .effects
            .edit(|chain| chain.push(slot.clone()));
        let lane = a.add_automation_track();
        let target =
            ParameterId::PluginParam(ParameterOwner::TrackEffect(a.tracks[idx].id, slot.id), 0);
        a.add_automation_target(lane, target);
        slot
    }

    #[test]
    fn playing_with_plugin_automation_does_not_mark_unsaved() {
        let mut a = app();
        let slot = automated_effect(&mut a);
        assert!(!unsaved_after(&mut a, |_| {
            slot.controls[0].apply_automated_percent(80.0);
        }));
        assert_eq!(slot.controls[0].value.get(), 0.8, "automation did write it");
    }

    #[test]
    fn a_plugin_window_edit_marks_unsaved() {
        let mut a = app();
        let slot = noop_slot();
        let idx = a.add_track(InstrumentKind::Bus);
        a.tracks[idx]
            .track
            .effects
            .edit(|chain| chain.push(slot.clone()));
        assert!(unsaved_after(&mut a, |_| slot.controls[0].value.set(0.9)));
    }

    #[test]
    fn a_reopened_project_starts_clean() {
        crate::settings::with_temp_config_home(|| {
            let dir = test_tmp::TestDir::new("reopen_clean");
            let mut a = app();
            a.add_track(InstrumentKind::Bus);
            a.push_app_undo();
            a.save.home = crate::app_state::ProjectHome::Saved(dir.to_path_buf());
            a.save_project(crate::app_state::SaveTier::Manual)
                .expect("save should succeed");
            assert!(!a.has_unsaved_work());

            let mut reopened = SlimphonicApp::for_test();
            reopened.open_project(dir.to_path_buf()).expect("opens");
            assert!(!reopened.has_unsaved_work());
        });
    }

    #[test]
    fn undoing_to_the_saved_state_stays_unsaved() {
        let mut a = app();
        a.push_app_undo();
        a.mark_saved();
        a.push_app_undo();
        a.undo();
        assert!(a.has_unsaved_work());
        a.redo();
        a.undo();
        a.undo();
        assert!(a.has_unsaved_work());
    }

    #[test]
    fn a_retracted_group_leaves_a_saved_project_saved() {
        let mut a = app();
        let mark = a.undo_mark();
        a.as_one_undo_step(|a| a.push_app_undo());
        assert!(a.made_step_since(mark));
        assert!(a.has_unsaved_work());
        a.retract_to(mark);
        assert!(!a.made_step_since(mark));
        assert!(!a.has_unsaved_work());
        assert!(a.undo.redo_stack.is_empty());
    }

    #[test]
    fn a_step_written_before_its_retraction_never_reads_as_saved_again() {
        let mut a = app();
        let mark = a.undo_mark();
        a.push_app_undo();
        a.mark_saved();
        a.retract_to(mark);
        assert!(a.has_unsaved_work(), "the disk holds the retracted step");
        a.push_app_undo();
        assert!(
            a.has_unsaved_work(),
            "the next edit does not reach the written number"
        );
    }

    #[test]
    fn a_cancelled_step_after_an_autosave_leaves_the_project_unsaved() {
        let mut a = app();
        a.push_app_undo();
        a.mark_saved();
        a.cancel_pending_undo();
        assert!(a.has_unsaved_work(), "the disk holds the cancelled step");
        a.push_app_undo();
        assert!(
            a.has_unsaved_work(),
            "the next edit does not reach the written number"
        );
    }

    #[test]
    fn a_discarded_clip_after_an_autosave_leaves_the_project_unsaved() {
        let mut a = app();
        a.push_app_undo();
        a.mark_saved();
        a.forget_discarded_clip(crate::ClipRef::Midi(u64::MAX));
        assert!(a.has_unsaved_work(), "the disk holds the discarded clip");
        a.push_app_undo();
        assert!(
            a.has_unsaved_work(),
            "the next edit does not reach the written number"
        );
    }

    #[test]
    fn redo_never_grows_the_history_past_fifty_steps() {
        let mut a = app();
        for _ in 0..50 {
            a.push_app_undo();
        }
        // Only a redo that arrives with the undo stack already full can overflow it.
        let extra = a.snapshot_tracks();
        a.undo.redo_stack.push(extra);
        a.redo();
        assert_eq!(a.undo.undo_stack.len(), 50);
    }

    #[test]
    fn a_save_mid_drag_then_more_drag_marks_unsaved() {
        let mut a = app();
        a.push_app_undo();
        a.mark_saved();
        assert!(!a.has_unsaved_work());
        a.within_last_undo_step(|_| {});
        assert!(a.has_unsaved_work());
    }
}

#[cfg(test)]
mod song_settings_tests {
    use crate::edit_history::GestureEdge;
    use crate::midi_sync::{MidiSync, MidiSyncSettings, SyncMode};
    use crate::SlimphonicApp;

    fn app() -> SlimphonicApp {
        let mut app = SlimphonicApp::for_test();
        app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
        app.mark_saved();
        app
    }

    /// One frame of the tempo field: the value changes, then the step is taken as the UI does.
    fn tempo_frame(app: &mut SlimphonicApp, bpm: f32, edge: GestureEdge) {
        let before = app.song_settings();
        app.tempo_bpm = bpm;
        app.push_song_step(edge, before);
    }

    #[test]
    fn a_tempo_drag_is_one_step() {
        let mut app = app();
        app.tempo_bpm = 120.0;
        app.mark_saved();
        tempo_frame(&mut app, 121.0, GestureEdge::Begin);
        for bpm in 122..140 {
            tempo_frame(&mut app, bpm as f32, GestureEdge::Continue);
        }
        assert_eq!(app.undo.undo_stack.len(), 1);
        assert!(app.has_unsaved_work());
        app.undo();
        assert_eq!(app.tempo_bpm, 120.0);
        app.redo();
        assert_eq!(app.tempo_bpm, 139.0);
    }

    #[test]
    fn a_typed_tempo_is_one_step() {
        let mut app = app();
        app.tempo_bpm = 120.0;
        app.mark_saved();
        tempo_frame(&mut app, 97.5, GestureEdge::Instant);
        assert_eq!(app.undo.undo_stack.len(), 1);
        assert!(app.has_unsaved_work());
        app.undo();
        assert_eq!(app.tempo_bpm, 120.0);
    }

    #[test]
    fn undo_restores_the_swing() {
        let mut app = app();
        let before = app.song_settings();
        app.push_song_step(GestureEdge::Instant, before);
        app.swing = crate::swing::Swing::STRAIGHT.with_amount(70.0).unwrap();
        app.undo();
        assert_eq!(app.swing, crate::swing::Swing::STRAIGHT);
        app.redo();
        assert_eq!(app.swing.amount, 70.0);
    }

    #[test]
    fn a_key_pick_is_one_undo_step_that_marks_unsaved_and_undo_restores_the_old_key() {
        use crate::computer_keyboard::{KeyboardScale, DEFAULT_KEY};
        crate::settings::with_temp_config_home(|| {
            let mut app = app();
            let mut layout = app.keyboard_layout();
            (layout.root, layout.scale) = (9, KeyboardScale::Dorian);
            app.set_keyboard_layout(layout);
            assert_eq!(app.undo.undo_stack.len(), 1);
            assert!(app.has_unsaved_work());
            app.undo();
            assert_eq!(app.key, DEFAULT_KEY);
            app.redo();
            assert_eq!(app.key, (9, KeyboardScale::Dorian));
        });
    }

    #[test]
    fn an_octave_or_spelling_change_writes_settings_and_takes_no_undo_step() {
        use crate::computer_keyboard::{NoteSpelling, DEFAULT_KEY};
        crate::settings::with_temp_config_home(|| {
            let mut app = app();
            let mut layout = app.keyboard_layout();
            (layout.low_octave, layout.spelling) = (2, NoteSpelling::ByKey);
            app.set_keyboard_layout(layout);
            assert!(app.undo.undo_stack.is_empty());
            assert!(!app.has_unsaved_work());
            assert_eq!(app.key, DEFAULT_KEY);
            assert_eq!(
                crate::settings::load_keyboard_layout(),
                (2, NoteSpelling::ByKey)
            );
            assert_eq!(app.keyboard_layout(), layout);
        });
    }

    #[test]
    fn undo_restores_declick() {
        let mut app = app();
        assert!(app.declick_clip_edges);
        let before = app.song_settings();
        app.push_song_step(GestureEdge::Instant, before);
        app.declick_clip_edges = false;
        assert!(app.has_unsaved_work());
        app.undo();
        assert!(app.declick_clip_edges);
    }

    #[test]
    fn a_followed_clock_tempo_survives_an_unrelated_undo() {
        let mut app = app();
        app.tempo_bpm = 100.0;
        app.push_app_undo();
        app.midi_sync = MidiSync::new(MidiSyncSettings {
            mode: SyncMode::FollowClock,
            ..Default::default()
        });
        app.tempo_bpm = 133.0;
        app.undo();
        assert_eq!(app.tempo_bpm, 133.0);
    }
}

#[cfg(test)]
mod name_lane_target_tests {
    use crate::midi::DeviceId;
    use crate::midi_clip::MidiAutomationTarget;
    use crate::midi_links::{ControllerLink, LinkMode};
    use crate::parameters::{ParameterId, ParameterOwner};
    use crate::ui::automation_targets_ui::AutomationTargetsAction;
    use crate::SlimphonicApp;

    fn app() -> SlimphonicApp {
        let mut app = SlimphonicApp::for_test();
        app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
        app.mark_saved();
        app
    }

    fn name_of(app: &SlimphonicApp, id: u64) -> String {
        app.midi_library
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .name
            .clone()
    }

    fn lane_instances(app: &SlimphonicApp, id: u64) -> usize {
        let clip = app.midi_library.iter().find(|c| c.id == id).unwrap();
        clip.automation_lanes
            .iter()
            .map(|l| l.instances.len())
            .sum()
    }

    /// A real parameter: a new track's Volume.
    fn target_on(app: &mut SlimphonicApp) -> ParameterId {
        let idx = app.add_empty_instrument_track();
        ParameterId::PluginParam(ParameterOwner::TrackStrip(app.tracks[idx].id), 0)
    }

    #[test]
    fn a_piano_roll_rename_is_one_step() {
        let mut app = app();
        let id = app.create_midi_clip(None);
        let old = name_of(&app, id);
        app.mark_saved();
        let steps = app.undo.undo_stack.len();
        app.commit_editor_name(crate::editor_window::EditorWindow::PianoRoll(id), "My Clip");
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert!(app.has_unsaved_work());
        app.undo();
        assert_eq!(name_of(&app, id), old);
    }

    #[test]
    fn a_rename_back_to_the_same_name_makes_no_step() {
        let mut app = app();
        let id = app.create_midi_clip(None);
        let old = name_of(&app, id);
        app.mark_saved();
        let steps = app.undo.undo_stack.len();
        app.commit_editor_name(crate::editor_window::EditorWindow::PianoRoll(id), &old);
        assert_eq!(app.undo.undo_stack.len(), steps);
        assert!(!app.has_unsaved_work());
    }

    #[test]
    fn adding_a_cc_lane_instance_is_one_step() {
        let mut app = app();
        let id = app.create_midi_clip(None);
        app.mark_saved();
        let steps = app.undo.undo_stack.len();
        app.add_midi_clip_automation_at(id, MidiAutomationTarget::Cc(74), 0.0, 4.0);
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert!(app.has_unsaved_work());
        app.undo();
        assert_eq!(lane_instances(&app, id), 0);
    }

    #[test]
    fn removing_a_cc_lane_instance_is_one_step() {
        let mut app = app();
        let id = app.create_midi_clip(None);
        app.add_midi_clip_automation_at(id, MidiAutomationTarget::Cc(74), 0.0, 4.0);
        let instance = app
            .midi_library
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .automation_lanes[0]
            .instances[0]
            .id;
        app.mark_saved();
        let steps = app.undo.undo_stack.len();
        app.remove_automation_instance(
            &crate::lane_owner::LaneOwner::MidiLane {
                midi_clip_id: id,
                target: MidiAutomationTarget::Cc(74),
            },
            instance,
        );
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert!(app.has_unsaved_work());
        app.undo();
        assert_eq!(lane_instances(&app, id), 1);
    }

    #[test]
    fn selecting_a_lane_target_makes_no_step() {
        let mut app = app();
        let id = app.create_midi_clip(None);
        app.mark_saved();
        let steps = app.undo.undo_stack.len();
        app.ensure_default_midi_clip_automation(id, MidiAutomationTarget::Cc(74));
        assert_eq!(lane_instances(&app, id), 1);
        assert_eq!(app.undo.undo_stack.len(), steps);
        assert!(!app.has_unsaved_work());
    }

    #[test]
    fn adding_an_automation_target_is_one_step() {
        let mut app = app();
        let target = target_on(&mut app);
        let idx = app.add_automation_track();
        let track = app.tracks[idx].id;
        app.mark_saved();
        let steps = app.undo.undo_stack.len();
        app.apply_automation_targets_edit(track, AutomationTargetsAction::Add(target));
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert!(app.has_unsaved_work());
        // Already present: no second step.
        app.apply_automation_targets_edit(track, AutomationTargetsAction::Add(target));
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        app.undo();
        assert!(app.tracks[idx].automation_targets.is_empty());
    }

    #[test]
    fn removing_an_automation_target_is_one_step() {
        let mut app = app();
        let target = target_on(&mut app);
        let idx = app.add_automation_track();
        let track = app.tracks[idx].id;
        app.apply_automation_targets_edit(track, AutomationTargetsAction::Add(target));
        app.mark_saved();
        let steps = app.undo.undo_stack.len();
        app.apply_automation_targets_edit(track, AutomationTargetsAction::Remove(0));
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert!(app.has_unsaved_work());
        app.undo();
        assert_eq!(app.tracks[idx].automation_targets, vec![target]);
    }

    #[test]
    fn detect_again_is_one_step() {
        let mut app = app();
        app.links.push(ControllerLink {
            device: DeviceId::new("pad"),
            channel: 0,
            cc: 1,
            target: ParameterId::PluginParam(ParameterOwner::TrackStrip(99), 0),
            mode: LinkMode::Absolute,
            mode_overridden: true,
            saved: crate::project::SavedTarget {
                target: crate::project::AutomationTargetData::TrackStrip {
                    track_id: 99,
                    control: crate::parameters::StripControl::Volume,
                },
                name: "Volume".to_string(),
            },
            redetect_after_ns: None,
            active: true,
        });
        app.mark_saved();
        let steps = app.undo.undo_stack.len();
        app.redetect_link_mode(0);
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert!(app.has_unsaved_work());
        app.undo();
        assert!(app.links[0].mode_overridden);
    }
}

#[cfg(test)]
mod track_view_undo_tests {
    use super::TrackSnap;
    use crate::{InstrumentKind, SlimphonicApp};

    /// Every field of a track's snapshot, named and none skipped: a new field
    /// fails to compile here until someone decides whether it belongs in the
    /// snapshot or in `TrackView` (per-frame GUI state, never undone).
    #[allow(dead_code)]
    fn every_snapshot_field_is_named(snap: TrackSnap) {
        let TrackSnap {
            id: _,
            parent_id: _,
            linked_to: _,
            midi_claims: _,
            height: _,
            folded: _,
            height_before_fold: _,
            name: _,
            color_override: _,
            input_volume: _,
            input_pan: _,
            output_volume: _,
            pan: _,
            muted: _,
            solo: _,
            kind: _,
            route_targets: _,
            slot: _,
            midi_instances: _,
            sample_instances: _,
            automation_targets: _,
            automation_instances: _,
            audio_input: _,
            hardware: _,
            returns_from: _,
            latency_base_frames: _,
            latency_trim: _,
            latency_measured_for: _,
            instrument_state: _,
            chains: _,
            groovebox: _,
            frozen: _,
        } = snap;
    }

    /// An undo that keeps the track's instrument leaves the track's view state
    /// (editor generation, hidden-since time, peak holds) as it was.
    #[test]
    fn track_view_state_is_neither_saved_nor_undone() {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(InstrumentKind::Bus);
        app.push_app_undo();
        app.tracks[idx].name = "renamed".into();
        let view = &mut app.tracks[idx].view;
        view.editor_generation = 7;
        view.gui_hidden_since = Some(12.5);
        view.vu_peak_hold_l.update(-6.0, 0.01);
        let held = view.vu_peak_hold_l.update(-60.0, 0.01);

        app.undo();
        assert_ne!(app.tracks[idx].name, "renamed", "the undo ran");
        let view = &mut app.tracks[idx].view;
        assert_eq!(view.editor_generation, 7);
        assert_eq!(view.gui_hidden_since, Some(12.5));
        assert_eq!(view.vu_peak_hold_l.update(-60.0, 0.0), held);
    }
}
