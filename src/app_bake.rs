//! Bake audio (`plans/20261027.SmoothPlayback.md` S2d): a track's sound
//! becomes a sample clip for good: an Instrument track is replaced by a new
//! Sample track (a track's kind never changes), and one undo step brings
//! everything back. The render is the freeze run
//! (`app_freeze.rs`); this file is the menu entry, the connections a bake
//! would cut, and the swap.
//!
//! A bake that would cut a connection (a MIDI route into another track's
//! effect, a device claim, a controller link, ...) asks first in a confirm
//! dialog that lists them, then cleans them up in the bake's undo step;
//! `bake_casualties_of` is the one list, for the dialog and the clean-up.

use std::path::PathBuf;

use crate::app_freeze::RunPurpose;
use crate::audio::{self, TapPoint};
use crate::effects::{EffectChain, EffectRole};
use crate::lane_owner::LaneOwner;
use crate::lock::LockIgnorePoison;
use crate::parameters::ParameterOwner;
use crate::{ClipRef, SlimphonicApp, TrackKind};
use eframe::egui;

/// One connection a bake would cut. Holds ids, not names, so the line reads
/// the names as they are when it is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BakeCasualty {
    /// An effect slot (on `track`, `None` for Master) takes its MIDI from
    /// the baked track.
    MidiRoute {
        track: Option<u64>,
        slot_name: String,
    },
    /// The baked track hears this many MIDI devices.
    DeviceClaims { count: usize },
    /// A Group's MIDI clips play through the baked track.
    GroupFanOut { group: u64 },
    /// Active controller links on parameters of the plugins that go.
    ControllerLinks { count: usize },
    /// An Automation track loses some of its targets and keeps others.
    AutomationTargets { track: u64, count: usize },
    /// A Linked Automation Track loses all of its targets.
    AutomationTrackEmptied { track: u64, count: usize },
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

impl BakeCasualty {
    /// The kind in plain words, for the Status bar and (next unit) the
    /// confirm dialog.
    pub(crate) fn line(&self, app: &SlimphonicApp) -> String {
        let name = |id: u64| {
            app.tracks
                .iter()
                .find(|t| t.id == id)
                .map_or_else(|| "a removed track".to_string(), |t| t.name.clone())
        };
        match self {
            BakeCasualty::MidiRoute { track, slot_name } => {
                let on = track.map_or_else(|| "Master".to_string(), name);
                format!("{slot_name} on {on} loses its MIDI input")
            }
            BakeCasualty::DeviceClaims { count } => {
                format!(
                    "It stops hearing {}",
                    plural(*count, "claimed MIDI device", "claimed MIDI devices")
                )
            }
            BakeCasualty::GroupFanOut { group } => {
                format!("{} no longer plays its MIDI clips through it", name(*group))
            }
            BakeCasualty::ControllerLinks { count } => format!(
                "{} lose their parameter",
                plural(*count, "controller link", "controller links")
            ),
            BakeCasualty::AutomationTargets { track, count } => format!(
                "{} loses {}",
                name(*track),
                plural(*count, "target", "targets")
            ),
            BakeCasualty::AutomationTrackEmptied { track, count } => format!(
                "{} loses {} and is removed",
                name(*track),
                plural(*count, "target", "targets")
            ),
        }
    }
}

/// `<track name> baked <n>.wav`, the track name made a safe file stem.
fn baked_file_name(track_name: &str, n: u32) -> String {
    format!("{} baked {n}.wav", crate::names::file_stem(track_name))
}

/// A bake's file, cropped and ready to swap in.
#[derive(Clone, Debug)]
pub(crate) struct BakedTrack {
    id: u64,
    name: String,
    tap: TapPoint,
    file: PathBuf,
    /// This bake wrote the file; a bake of the same bytes as one already there reuses it.
    fresh: bool,
    start_beat: f32,
}

impl BakedTrack {
    /// Takes back a file this bake made, never one it only found.
    fn discard(&self) {
        if self.fresh {
            let _ = std::fs::remove_file(&self.file);
        }
    }
}

/// A bake waiting for the user's answer in the confirm dialog.
pub(crate) struct PendingBake {
    /// The tracks to bake, with their taps, in track order.
    targets: Vec<(u64, String, TapPoint)>,
    /// The list the dialog shows.
    shown: Vec<BakeCasualty>,
    /// `None`: asked before the render. `Some`: the render is done and its
    /// files are cropped, waiting here because the list grew meanwhile.
    ready: Option<Vec<BakedTrack>>,
    /// What the finished render said about the tracks it did not bake.
    notes: Vec<String>,
}

/// The bake state the app carries between frames.
#[derive(Default)]
pub(crate) struct BakeState {
    pending: Option<PendingBake>,
    /// The list the user has seen (or that was empty) for the bake in flight:
    /// a longer one at apply time asks again.
    confirmed: Vec<BakeCasualty>,
    /// Targets the menu action skipped, named in the finished bake's line.
    skipped: Vec<String>,
}

fn joined(names: &[String]) -> String {
    names.join(", ")
}

/// The chains a bake of `track` at `tap` empties: the audio effects when wet,
/// and the MIDI effects whenever the instrument they play into goes.
fn baked_chains(track: &crate::Track, tap: TapPoint) -> Vec<&EffectChain> {
    track
        .track
        .effect_chains()
        .into_iter()
        .filter(|chain| match chain.role() {
            EffectRole::Audio => tap == TapPoint::Wet,
            EffectRole::Midi => track.kind == TrackKind::Instrument,
        })
        .collect()
}

impl SlimphonicApp {
    /// Where a bake's file goes: where takes go (`app_inputs.rs`), the
    /// project's `samples/`, in the hidden folder of an unsaved project (Save As
    /// copies it in whatever the sample choice: that folder goes).
    fn bake_dir(&self) -> PathBuf {
        crate::project::samples_dir(self.save.home.dir())
    }

    /// The owners of the plugins a bake of track `id` at `tap` unloads.
    fn bake_removed_owners(&self, id: u64, tap: TapPoint) -> Vec<ParameterOwner> {
        let Some(track) = self.tracks.iter().find(|t| t.id == id) else {
            return Vec::new();
        };
        let mut owners = Vec::new();
        if track.kind == TrackKind::Instrument {
            owners.push(ParameterOwner::Instrument(id));
        }
        for chain in baked_chains(track, tap) {
            owners.extend(
                chain
                    .snapshot()
                    .iter()
                    .map(|slot| ParameterOwner::TrackEffect(id, slot.id)),
            );
        }
        owners
    }

    /// Every connection baking `targets` together would cut, in the order
    /// the spec lists them, each once. A route between two baked tracks
    /// whose own slot goes too is not listed. Pure: nothing is changed.
    pub(crate) fn bake_casualties_of(&self, targets: &[(u64, TapPoint)]) -> Vec<BakeCasualty> {
        let targets: Vec<(u64, TapPoint)> = targets
            .iter()
            .copied()
            .filter(|(id, _)| self.tracks.iter().any(|t| t.id == *id))
            .collect();
        let ids: Vec<u64> = targets.iter().map(|(id, _)| *id).collect();
        // Only an Instrument track takes MIDI; the others keep their kind.
        let audio_only: Vec<u64> = self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Instrument && ids.contains(&t.id))
            .map(|t| t.id)
            .collect();
        let wet: Vec<u64> = targets
            .iter()
            .filter(|(_, tap)| *tap == TapPoint::Wet)
            .map(|(id, _)| *id)
            .collect();
        let mut out = Vec::new();
        if !audio_only.is_empty() {
            let master = self
                .audio
                .as_ref()
                .map(|a| (None, a.master_effects.snapshot()));
            let chains = self
                .tracks
                .iter()
                .filter(|t| !wet.contains(&t.id))
                .map(|t| (Some(t.id), t.track.effects.snapshot()))
                .chain(master);
            for (owner, slots) in chains {
                for slot in slots
                    .iter()
                    .filter(|s| s.midi.get().is_some_and(|src| audio_only.contains(&src)))
                {
                    out.push(BakeCasualty::MidiRoute {
                        track: owner,
                        slot_name: slot.display_name.clone(),
                    });
                }
            }
            let claims: usize = self
                .tracks
                .iter()
                .filter(|t| audio_only.contains(&t.id))
                .map(|t| t.midi_claims.len())
                .sum();
            if claims > 0 {
                out.push(BakeCasualty::DeviceClaims { count: claims });
            }
            let mut groups: Vec<u64> = Vec::new();
            for id in &audio_only {
                for group in crate::track_hierarchy::ancestors(&self.tracks, *id) {
                    let plays_clips = self.tracks.iter().any(|t| {
                        t.id == group && t.kind == TrackKind::Group && !t.midi_instances.is_empty()
                    });
                    if plays_clips && !groups.contains(&group) {
                        groups.push(group);
                        out.push(BakeCasualty::GroupFanOut { group });
                    }
                }
            }
        }
        let owners: Vec<ParameterOwner> = targets
            .iter()
            .flat_map(|(id, tap)| self.bake_removed_owners(*id, *tap))
            .collect();
        // The new Sample track has no input knobs, so those of a baked Instrument track go too
        // (their effect is in the baked sound); its fader and pan follow.
        let cut = |target: &crate::project::AutomationTargetData| {
            use crate::parameters::StripControl::{InputGain, InputPan};
            matches!(
                target,
                crate::project::AutomationTargetData::TrackStrip {
                    track_id,
                    control: InputGain | InputPan,
                } if audio_only.contains(track_id)
            ) || owners.contains(&target.owner())
        };
        let links = self.links.iter().filter(|l| cut(&l.saved.target)).count();
        if links > 0 {
            out.push(BakeCasualty::ControllerLinks { count: links });
        }
        for t in self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Automation)
        {
            let lost = t
                .automation_targets
                .iter()
                .filter(|t| cut(&t.saved.target))
                .count();
            if lost == 0 {
                continue;
            }
            if t.linked_to.is_some_and(|l| ids.contains(&l)) && lost == t.automation_targets.len() {
                out.push(BakeCasualty::AutomationTrackEmptied {
                    track: t.id,
                    count: lost,
                });
            } else {
                out.push(BakeCasualty::AutomationTargets {
                    track: t.id,
                    count: lost,
                });
            }
        }
        out
    }

    /// Starts the bake of the tracks in `track_ids` that `tap` allows (`tap`
    /// Dry keeps the effects and takes Instrument tracks, Wet removes them
    /// and also takes Sample and Recording tracks), as one render and one
    /// undo step. A track it leaves out is named in the finished line. When
    /// the bake would cut connections it asks first (`draw_bake_dialog`).
    pub(crate) fn begin_bake(&mut self, track_ids: &[u64], tap: TapPoint) {
        if self.freeze.is_running() || self.bake.pending.is_some() {
            return;
        }
        let mut targets = Vec::new();
        let mut skipped = Vec::new();
        for track in self.tracks.iter().filter(|t| track_ids.contains(&t.id)) {
            let may_bake = match track.kind {
                TrackKind::Instrument => true,
                TrackKind::Sample | TrackKind::Recording => tap == TapPoint::Wet,
                _ => false,
            };
            if may_bake {
                targets.push((track.id, track.name.clone(), tap));
            } else {
                skipped.push(track.name.clone());
            }
        }
        if targets.is_empty() {
            if !skipped.is_empty() {
                self.status.warn(format!(
                    "Nothing to bake: {} can't be baked this way.",
                    joined(&skipped)
                ));
            }
            return;
        }
        let ids: Vec<u64> = targets.iter().map(|(id, _, _)| *id).collect();
        if self.refuse_for_missing_plugin(&ids) {
            return;
        }
        let taps: Vec<(u64, TapPoint)> = targets.iter().map(|(id, _, tap)| (*id, *tap)).collect();
        let casualties = self.bake_casualties_of(&taps);
        self.bake.skipped = skipped;
        self.bake.confirmed = casualties.clone();
        if casualties.is_empty() {
            self.begin_freeze_run(targets, RunPurpose::Bake);
        } else {
            self.bake.pending = Some(PendingBake {
                targets,
                shown: casualties,
                ready: None,
                notes: Vec::new(),
            });
        }
    }

    /// The finished render of a bake: crops each stem into the takes folder
    /// and swaps the tracks' sound for them, in one undo step. The
    /// Status-bar line. A stem belongs to the track at `number - 1` of the
    /// run (`begin_track_render` numbers them in order).
    pub(crate) fn finish_bake(
        &mut self,
        run: &crate::app_freeze::FreezeRun,
        stems: &[audio::RenderedStem],
    ) -> String {
        let dir = self.bake_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return format!("Bake failed: could not create {}: {e}", dir.display());
        }
        let mut baked: Vec<BakedTrack> = Vec::new();
        let mut silent: Vec<String> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        for (index, ((id, name), tap)) in run.tracks.iter().zip(&run.taps).enumerate() {
            if !self.tracks.iter().any(|t| t.id == *id) {
                notes.push(format!("Bake of {name} failed: the track is gone."));
                continue;
            }
            let Some(stem) = stems.iter().find(|s| s.number == index + 1) else {
                notes.push(format!("Bake of {name} failed: the render made no file."));
                continue;
            };
            let dest = (1..)
                .map(|n| dir.join(baked_file_name(name, n)))
                .find(|p| !p.exists())
                .expect("an unbounded range");
            match audio::crop_track_render(&stem.path, &dest, &run.map, run.meter_denominator, 0.0)
            {
                Ok(Some(out)) => {
                    // Named by what it holds, like every sample the project keeps.
                    let stem = dest.file_stem().map(|s| s.to_string_lossy().into_owned());
                    match crate::project::store_sample(
                        &dir,
                        stem.as_deref().unwrap_or("baked"),
                        &dest,
                        crate::project::Place::Move,
                        crate::platform::fs::Durability::Synced,
                    ) {
                        Ok(stored) => baked.push(BakedTrack {
                            id: *id,
                            name: name.clone(),
                            tap: *tap,
                            file: stored.path,
                            fresh: stored.written > 0,
                            start_beat: out.start_beat as f32,
                        }),
                        Err(e) => notes.push(format!("Bake of {name} failed: {e}")),
                    }
                }
                Ok(None) => silent.push(name.clone()),
                Err(e) => notes.push(format!("Bake of {name} failed: {e}")),
            }
        }
        if !silent.is_empty() {
            let verb = if silent.len() == 1 { "is" } else { "are" };
            notes.push(format!(
                "Nothing to bake: {} {verb} silent.",
                joined(&silent)
            ));
        }
        let skipped = std::mem::take(&mut self.bake.skipped);
        if !skipped.is_empty() {
            notes.push(format!(
                "Skipped {}: not bakeable this way.",
                joined(&skipped)
            ));
        }
        if baked.is_empty() {
            return notes.join(" ");
        }
        // The list can have grown while the render ran.
        let taps: Vec<(u64, TapPoint)> = baked.iter().map(|b| (b.id, b.tap)).collect();
        let casualties = self.bake_casualties_of(&taps);
        if casualties.iter().any(|c| !self.bake.confirmed.contains(c)) {
            self.bake.confirmed = casualties.clone();
            self.bake.pending = Some(PendingBake {
                targets: baked
                    .iter()
                    .map(|b| (b.id, b.name.clone(), b.tap))
                    .collect(),
                shown: casualties,
                ready: Some(baked),
                notes,
            });
            return "The bake is ready; it needs your answer first.".to_string();
        }
        self.finish_bake_with(baked, notes)
    }

    /// Swaps the sound in and returns the Status-bar line, `notes` after it.
    fn finish_bake_with(&mut self, baked: Vec<BakedTrack>, notes: Vec<String>) -> String {
        let head = match self.apply_bake(&baked) {
            Ok(()) => match baked.as_slice() {
                [one] => format!("Baked {}.", one.name),
                many => format!("Baked {} tracks.", many.len()),
            },
            Err(e) => {
                baked.iter().for_each(BakedTrack::discard);
                format!("Bake failed: {e}")
            }
        };
        std::iter::once(head)
            .chain(notes)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Swaps each track's sound for its sample clip, placed at its start
    /// beat, and cleans up the connections that went with it: one undo step,
    /// taken after the outgoing plugins' states are stashed on it.
    fn apply_bake(&mut self, baked: &[BakedTrack]) -> Result<(), String> {
        if let Some(gone) = baked
            .iter()
            .find(|b| !self.tracks.iter().any(|t| t.id == b.id))
        {
            return Err(format!("{} is gone", gone.name));
        }
        let taps: Vec<(u64, TapPoint)> = baked.iter().map(|b| (b.id, b.tap)).collect();
        let casualties = self.bake_casualties_of(&taps);
        let removed_owners: Vec<ParameterOwner> = baked
            .iter()
            .flat_map(|b| self.bake_removed_owners(b.id, b.tap))
            .collect();
        type BakedChain = (EffectRole, Vec<std::sync::Arc<crate::effects::EffectSlot>>);
        let chains: Vec<Vec<BakedChain>> = baked
            .iter()
            .map(|b| {
                let track = self.tracks.iter().find(|t| t.id == b.id).expect("checked");
                baked_chains(track, b.tap)
                    .into_iter()
                    .map(|chain| (chain.role(), chain.snapshot()))
                    .collect()
            })
            .collect();
        let library_len = self.sample_library.len();
        self.push_app_undo();
        for (b, emptied) in baked.iter().zip(&chains) {
            let idx = self
                .tracks
                .iter()
                .position(|t| t.id == b.id)
                .expect("checked");
            let leaving = self.tracks[idx].kind == TrackKind::Instrument;
            if leaving {
                self.stash_outgoing_instrument_state(idx);
            }
            // The track that goes takes its kept effects along too (they move to the new
            // track), so undo needs them all.
            let handle = self.tracks[idx].track.clone();
            for chain in handle.effect_chains() {
                let slots = if leaving {
                    chain.snapshot()
                } else {
                    emptied
                        .iter()
                        .filter(|(role, _)| *role == chain.role())
                        .flat_map(|(_, slots)| slots.clone())
                        .collect()
                };
                for slot in slots {
                    self.stash_outgoing_effect(
                        crate::EffectChainId::track(b.id, chain.role()),
                        &slot,
                    );
                }
            }
        }
        // Before any change, so a file that cannot be opened leaves the
        // project as it was.
        let mut sample_ids = Vec::new();
        for b in baked {
            match self.find_or_create_sample_clip(&b.file) {
                Ok(sample_id) => sample_ids.push(sample_id),
                Err(e) => {
                    self.sample_library.truncate(library_len);
                    self.cancel_pending_undo();
                    return Err(e);
                }
            }
        }

        for ((b, emptied), sample_id) in baked.iter().zip(&chains).zip(sample_ids) {
            let mut idx = self
                .tracks
                .iter()
                .position(|t| t.id == b.id)
                .expect("checked");
            let leaving = self.tracks[idx].kind == TrackKind::Instrument;
            if leaving {
                // The outgoing instrument was stashed for undo above; the removal drops it.
                if self.tracks[idx].reset_editor_for_new_instrument() {
                    self.any_gui_destroyed_at = Some(self.ui_time);
                }
            } else {
                // They would play twice beside the baked clip.
                self.tracks[idx].sample_instances.clear();
            }
            if self.tracks[idx].frozen.take().is_some() {
                self.freeze.forget_published(b.id);
            }
            for (role, slots) in emptied {
                for slot in slots {
                    if slot.embedded_gui.lock_ignore_poison().is_some() {
                        self.any_gui_destroyed_at = Some(self.ui_time);
                    }
                    slot.close_editor();
                }
                // The old list drops here, outside the chain's locks.
                drop(
                    self.tracks[idx]
                        .track
                        .effect_chain(*role)
                        .edit(std::mem::take),
                );
            }
            if leaving {
                idx = self.replace_with_sample_track(idx);
            }
            self.place_clip(
                &LaneOwner::Track(idx),
                ClipRef::Sample(sample_id),
                b.start_beat,
            );
        }
        self.clean_up_after_bake(&casualties, &removed_owners);
        self.refresh_frozen_audio();
        self.prune_decoded_caches(None);
        Ok(())
    }

    /// Puts a new Sample track where the Instrument track at `idx` is and removes that one,
    /// inside the bake's undo step: same name, colour, place in its group, routes, fader,
    /// pan, mute, solo and effects; a fresh id. What pointed at the old track now points at
    /// the new one (routes into it, sidechain taps, tracks linked to it, the selection);
    /// automation targets and links aimed at its instrument go, as with a deleted track; those on its
    /// fader, pan and kept effects follow.
    fn replace_with_sample_track(&mut self, idx: usize) -> usize {
        let old_id = self.tracks[idx].id;
        let was_selected = self.selection.contains(old_id);
        let id = crate::app_state::new_id();
        let name = self.tracks[idx].name.clone();
        self.add_track_unpublished(name, id);
        let mut fresh = self.tracks.pop().expect("just added");
        fresh.kind = TrackKind::Sample;
        let old = &mut self.tracks[idx];
        fresh.parent_id = old.parent_id;
        fresh.height = old.height;
        fresh.folded = old.folded;
        fresh.height_before_fold = old.height_before_fold;
        // A Sample track has no name colour of its own: pin the one the old track showed.
        fresh.color_override = old.color();
        fresh.muted = old.muted;
        fresh.solo = old.solo;
        fresh.route_targets = old.route_targets.clone();
        fresh.track.set_output_gain(old.track.output_gain());
        fresh.track.set_pan(old.track.pan());
        let mut kept = Vec::new();
        for chain in old.track.effect_chains() {
            let target = fresh.track.effect_chain(chain.role());
            target.set_enabled(chain.is_enabled());
            let slots = chain.edit(std::mem::take);
            kept.extend(slots.iter().map(|s| s.id));
            target.edit(|list| *list = slots);
        }
        self.tracks.insert(idx + 1, fresh);
        for other in &mut self.tracks {
            for edge in &mut other.route_targets {
                if edge.target == crate::RouteTarget::Track(old_id) {
                    edge.target = crate::RouteTarget::Track(id);
                }
            }
            if other.parent_id == Some(old_id) {
                other.parent_id = Some(id);
            }
            if other.linked_to == Some(old_id) {
                other.linked_to = Some(id);
            }
            for target in &mut other.automation_targets {
                target.saved.target.follow_track(old_id, id, &kept);
            }
        }
        for link in &mut self.links {
            link.saved.target.follow_track(old_id, id, &kept);
        }
        self.disconnect_slot_sources_from(old_id, Some(id));
        self.resolve_targets();
        self.finish_remove_track(idx);
        self.publish_track_list();
        if was_selected {
            let order: Vec<u64> = self.tracks.iter().map(|t| t.id).collect();
            self.selection =
                self.selection
                    .click(id, crate::track_selection::ClickMods::Toggle, &order);
        }
        idx
    }

    /// Cuts the links and automation targets `casualties` listed on the effects a wet bake
    /// unloads, inside the bake's undo step (the checkpoint taken first restores them). The
    /// replaced track's own MIDI routes, claims and targets went with it
    /// (`replace_with_sample_track`).
    fn clean_up_after_bake(
        &mut self,
        casualties: &[BakeCasualty],
        removed_owners: &[ParameterOwner],
    ) {
        if casualties.iter().any(|c| {
            matches!(
                c,
                BakeCasualty::ControllerLinks { .. }
                    | BakeCasualty::AutomationTargets { .. }
                    | BakeCasualty::AutomationTrackEmptied { .. }
            )
        }) {
            self.drop_targets_aimed_at(|o| removed_owners.contains(&o));
        }
        // A Linked Automation Track left with nothing goes, as a deleted
        // track's inner part (`remove_track` takes no checkpoint inside the
        // step).
        let emptied: Vec<u64> = casualties
            .iter()
            .filter_map(|c| match c {
                BakeCasualty::AutomationTrackEmptied { track, .. } => Some(*track),
                _ => None,
            })
            .collect();
        self.within_last_undo_step(|app| {
            for id in emptied {
                if let Some(idx) = app.tracks.iter().position(|t| t.id == id) {
                    app.remove_track(idx);
                }
            }
        });
    }
}

impl SlimphonicApp {
    /// Once a frame: the confirm dialog of a bake that would cut connections.
    /// Continue starts the render (or, when the render is done, swaps the
    /// sound in); Cancel and Escape change nothing.
    pub(crate) fn draw_bake_dialog(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.bake.pending else {
            return;
        };
        let title = match pending.targets.as_slice() {
            [(_, name, _)] => format!("Bake {name}?"),
            many => format!("Bake {} tracks?", many.len()),
        };
        let lines: Vec<String> = pending.shown.iter().map(|c| c.line(self)).collect();
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let (mut go, mut cancel) = (false, escape);
        crate::ui::widgets::modal_window(ctx, egui::Id::new("bake_dialog"), title).show(
            ctx,
            |ui| {
                ui.label("Baking cuts these connections:");
                for line in &lines {
                    ui.label(format!("\u{2022} {line}"));
                }
                ui.weak("One undo brings everything back.");
                ui.horizontal(|ui| {
                    go = crate::ui::pill_button(ui, "Continue").clicked();
                    cancel |= crate::ui::pill_button(ui, "Cancel").clicked();
                });
            },
        );
        if cancel {
            self.answer_bake(false);
        } else if go {
            self.answer_bake(true);
        }
    }

    /// The user's answer to the bake dialog.
    pub(crate) fn answer_bake(&mut self, go: bool) {
        let Some(pending) = self.bake.pending.take() else {
            return;
        };
        match (go, pending.ready) {
            (true, None) => self.begin_freeze_run(pending.targets, RunPurpose::Bake),
            (true, Some(baked)) => {
                let line = self.finish_bake_with(baked, pending.notes);
                self.status.info(line);
            }
            (false, ready) => {
                ready.iter().flatten().for_each(BakedTrack::discard);
                self.bake.skipped.clear();
                if ready.is_some() {
                    self.status.info("Bake cancelled.");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_state::new_id;
    use crate::audio_backend::fake::{FakeBackend, FakeDriver};
    use crate::instrument::Instrument;
    use crate::midi::DeviceId;
    use crate::{InstrumentKind, InstrumentSlot, MidiClipInstance, RouteTarget, Selection};
    use eframe::egui;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    /// Silent for the first beat at 120 bpm, then a constant until the end of
    /// the bar: a sound that starts late, so the crop has a start beat to
    /// keep, and stops, so a render's tail ends after half a second instead
    /// of running to the 30 s cap.
    struct LateDc {
        level: f32,
    }

    impl Instrument for LateDc {
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn reset(&mut self) {}
        fn render(
            &mut self,
            output: &mut [f32],
            out_channels: usize,
            sample_rate: u32,
            _gain_l: f32,
            _gain_r: f32,
            transport: &crate::instrument::TransportInfo,
        ) {
            for (i, frame) in output.chunks_mut(out_channels).enumerate() {
                let at = transport.playhead_samples + i as u64;
                if (sample_rate as u64 / 2..sample_rate as u64 * 2).contains(&at) {
                    frame.iter_mut().for_each(|s| *s += self.level);
                }
            }
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    struct Halve;

    impl crate::effects::Effect for Halve {
        fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
            buffer.iter_mut().for_each(|s| *s *= 0.5);
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// A slot whose plugin cannot be loaded again: its source points nowhere.
    fn unloadable_slot() -> Arc<crate::effects::EffectSlot> {
        crate::effects::EffectSlot::new(
            "Halve".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(Halve),
            None,
        )
    }

    struct Rig {
        app: SlimphonicApp,
        /// Kept alive: the fake device ends with it.
        _driver: FakeDriver,
        idx: usize,
        id: u64,
        dir: PathBuf,
    }

    /// Each rig's project folder holds its baked files (megabytes per test).
    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        /// The file names in `samples/`, without the content hash in each.
        fn samples(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(self.dir.join("samples"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| {
                    let path = e.path();
                    let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
                    let plain = crate::project::sample_stem_without_hash(&stem);
                    format!("{plain}.{}", path.extension().unwrap().to_string_lossy())
                })
                .collect();
            names.sort();
            names
        }

        fn bake(&mut self, tap: TapPoint) {
            // What the per-frame pass does.
            self.app.publish_midi_notes(4.0);
            self.app.begin_bake(&[self.id], tap);
            assert!(self.app.freeze.is_running(), "{:?}", self.app.status.text());
            finish(&mut self.app);
        }

        fn track(&self) -> &crate::Track {
            &self.app.tracks[self.idx]
        }
    }

    fn finish(app: &mut SlimphonicApp) {
        let started = std::time::Instant::now();
        while app.freeze.is_running() {
            app.poll_freeze();
            assert!(started.elapsed().as_secs() < 60, "the render never ended");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic-bake-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A saved-looking project on the fake backend with one Instrument track
    /// named `name` that plays a late constant through a halving effect, and
    /// a one-bar MIDI clip so the song has a length. Nothing is selected.
    fn rig(name: &str) -> Rig {
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        let engine = audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let dir = temp_dir();
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        let idx = app.add_empty_instrument_track();
        app.tracks[idx].name = name.to_string();
        let id = app.tracks[idx].id;
        // A real plugin in the slot, so targets and links can name its parameters; the engine
        // then plays the test instrument in its place.
        let sampler = crate::InstrumentKind::Sampler.bundled_source();
        app.load_instrument_onto_track(idx, &sampler, "Sampler", &[], None, None);
        let handle = app.tracks[idx].track.clone();
        handle.set_instrument(Some(Box::new(LateDc { level: 0.5 })));
        handle.set_input_gain(100.0);
        handle.set_output_gain(80.0);
        handle.set_pan(30.0);
        handle.set_routes_to_master(true);
        let slot = crate::effects::EffectSlot::new(
            "Halve".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            vec![crate::effects::EffectControl::new(
                "Amount".to_string(),
                std::sync::Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
                0.0,
                1.0,
                0.5,
            )
            .with_stable_id(Some(0))],
            Box::new(Halve),
            None,
        );
        handle.effects.edit(|slots| slots.push(slot));
        app.audio.as_ref().unwrap().commit_routes();
        app.add_midi_clip_at(idx, 0.0);
        for clip in &mut app.midi_library {
            clip.discard_if_closed_empty = false;
        }
        assert!(app.song_length_beats() > 0.0);
        app.selection = Selection::Master;
        app.undo.undo_stack.clear();
        Rig {
            app,
            _driver: driver,
            idx,
            id,
            dir,
        }
    }

    fn samples_of(path: &Path) -> Vec<f32> {
        audio::load_audio_file_resampled(path, 48_000)
            .unwrap()
            .samples
            .clone()
    }

    /// The one file a bake left in the samples folder.
    fn only_file(r: &Rig) -> PathBuf {
        let files: Vec<PathBuf> = std::fs::read_dir(r.dir.join("samples"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        files[0].clone()
    }

    #[test]
    fn a_click_outside_the_bake_dialog_changes_nothing_and_its_buttons_still_answer() {
        use crate::ui::widgets::modal_tests::{Screen, OUTSIDE};
        fn bake_frame(app: &mut SlimphonicApp) -> impl FnMut(&mut egui::Ui) + '_ {
            move |ui| {
                let ctx = ui.ctx().clone();
                app.draw_bake_dialog(&ctx)
            }
        }
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.bake.pending = Some(PendingBake {
            targets: vec![(1, "Lead".to_string(), TapPoint::Wet)],
            shown: Vec::new(),
            ready: None,
            notes: Vec::new(),
        });
        let screen = Screen::new();
        screen.settle(&mut bake_frame(&mut app));
        screen.click(OUTSIDE, &mut bake_frame(&mut app));
        assert!(app.bake.pending.is_some(), "a click beside it answered");
        screen.click_text("Cancel", &mut bake_frame(&mut app));
        assert!(app.bake.pending.is_none(), "its Cancel button answers");
    }

    #[test]
    fn a_dry_bake_turns_an_instrument_track_into_a_sample_track_with_its_clip_at_the_crop_beat_and_keeps_its_effects(
    ) {
        let mut r = rig("Lead dry");
        r.bake(TapPoint::Dry);
        assert_eq!(r.track().kind, TrackKind::Sample);
        assert!(r.track().midi_instances.is_empty(), "the lane has no MIDI");
        assert_eq!(r.app.midi_library.len(), 1, "the library keeps the clip");
        assert_eq!(
            r.track().track.effects.snapshot().len(),
            1,
            "the effect stays"
        );
        assert!(matches!(r.track().slot, InstrumentSlot::Empty));
        assert_eq!(r.track().sample_instances.len(), 1);
        let tempo = r.app.tempo_bpm as f64;
        let expected = (0.5 * tempo / 60.0).floor() as f32;
        assert_eq!(r.track().sample_instances[0].start_beat, expected);
        assert_eq!(r.samples(), vec!["Lead dry baked 1.wav".to_string()]);
        assert_eq!(r.app.undo.undo_stack.len(), 1, "one undo step");
        assert_eq!(r.app.status.text(), Some("Baked Lead dry."));
    }

    #[test]
    fn a_wet_bake_removes_the_effects_and_keeps_the_routes_and_fader() {
        let mut r = rig("Lead wet");
        let other = r.app.add_empty_instrument_track();
        r.app.tracks[r.idx].route_targets = vec![crate::RouteEdge {
            target: RouteTarget::Track(r.app.tracks[other].id),
            gain: 0.4,
        }];
        r.app.tracks[r.idx].color_override = Some(egui::Color32::RED);
        r.app.selection = Selection::Master;
        r.bake(TapPoint::Wet);
        let track = r.track();
        assert_eq!(track.kind, TrackKind::Sample);
        assert!(track.track.effects.snapshot().is_empty());
        assert_ne!(track.id, r.id, "a new track, a new id");
        assert_eq!(track.name, "Lead wet");
        assert_eq!(track.color_override, Some(egui::Color32::RED));
        assert_eq!(track.track.output_gain(), 80.0);
        assert_eq!(track.track.pan(), 30.0);
        assert_eq!(track.route_targets.len(), 1);
        assert_eq!(track.route_targets[0].gain, 0.4);
        assert!(
            !r.app.tracks.iter().any(|t| t.id == r.id),
            "the Instrument track is gone"
        );
    }

    #[test]
    fn bake_keeps_a_stored_cable_that_is_not_in_effect_and_follows_the_ones_in_effect() {
        let (mut r, first_id) = rig_with_a_route_into_the_baked_track();
        // r -> first and first -> r form a loop: the cable leaving the higher id (first's, made
        // later) is cut, so it is stored but not in effect.
        r.app.tracks[1].route_targets = vec![crate::RouteEdge {
            target: RouteTarget::Track(first_id),
            gain: 0.4,
        }];
        assert!(r.app.routing_view().routes_of(first_id).is_empty());
        r.bake(TapPoint::Dry);
        let new_id = r.track().id;
        assert_ne!(new_id, r.id);
        assert_eq!(r.track().route_targets.len(), 1, "the baked track's cable");
        let first = r.app.tracks.iter().find(|t| t.id == first_id).unwrap();
        assert_eq!(
            first.route_targets[0].target,
            RouteTarget::Track(new_id),
            "the cable that was cut still points at the new track"
        );
        let view = r.app.routing_view();
        assert_eq!(
            view.routes_of(first_id).len() + view.routes_of(new_id).len(),
            1,
            "the ring is still cut once"
        );
    }

    #[test]
    fn a_name_coloured_instrument_track_bakes_into_a_sample_track_of_the_same_colour() {
        let mut r = rig("Lead tint");
        let shown = r
            .track()
            .color()
            .expect("an instrument track has a name colour");
        assert_eq!(r.track().color_override, None);
        r.bake(TapPoint::Dry);
        assert_eq!(r.track().kind, TrackKind::Sample);
        assert_eq!(r.track().color(), Some(shown));
        let clip_colour = r.track().display_color();
        assert_eq!(clip_colour, Some(shown), "its clip draws in it");
    }

    /// A rig whose track sits second in the list, behind `first`, with a route from `first`
    /// into it and a look to carry over.
    fn rig_with_a_route_into_the_baked_track() -> (Rig, u64) {
        let mut r = rig("Lead");
        let first = r.app.add_empty_instrument_track();
        let first_id = r.app.tracks[first].id;
        let track = r.app.tracks.remove(first);
        r.app.tracks.insert(0, track);
        r.idx = 1;
        r.app.tracks[0].route_targets = vec![crate::RouteEdge {
            target: RouteTarget::Track(r.id),
            gain: 0.7,
        }];
        let baked = &mut r.app.tracks[1];
        baked.color_override = Some(egui::Color32::RED);
        baked.muted = true;
        baked.solo = true;
        baked.route_targets = vec![crate::RouteEdge {
            target: RouteTarget::Master,
            gain: 0.4,
        }];
        (r, first_id)
    }

    #[test]
    fn baking_an_instrument_track_makes_a_new_sample_track_in_its_place_and_deletes_it() {
        let (mut r, _) = rig_with_a_route_into_the_baked_track();
        let count = r.app.tracks.len();
        let effect_ids: Vec<u64> = r
            .track()
            .track
            .effects
            .snapshot()
            .iter()
            .map(|s| s.id)
            .collect();
        assert!(!effect_ids.is_empty());
        r.bake(TapPoint::Dry);
        assert_eq!(r.app.tracks.len(), count);
        let track = r.track();
        assert_eq!(track.kind, TrackKind::Sample);
        assert_ne!(track.id, r.id, "a new id");
        assert!(!r.app.tracks.iter().any(|t| t.id == r.id));
        assert_eq!(track.name, "Lead");
        assert_eq!(track.color_override, Some(egui::Color32::RED));
        assert!(track.muted && track.solo);
        assert_eq!(track.track.output_gain(), 80.0);
        assert_eq!(track.track.pan(), 30.0);
        assert_eq!(track.route_targets.len(), 1);
        assert_eq!(track.route_targets[0].target, RouteTarget::Master);
        assert_eq!(track.route_targets[0].gain, 0.4);
        let kept: Vec<u64> = track
            .track
            .effects
            .snapshot()
            .iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(kept, effect_ids, "a dry bake keeps its effects");
        assert_eq!(track.sample_instances.len(), 1);
    }

    #[test]
    fn undo_brings_the_instrument_track_back_with_its_id_and_redo_bakes_again() {
        let (mut r, _) = rig_with_a_route_into_the_baked_track();
        r.bake(TapPoint::Dry);
        let baked_id = r.track().id;
        r.app.undo();
        let track = r.track();
        assert_eq!(track.id, r.id, "the original id");
        assert_eq!(track.kind, TrackKind::Instrument);
        assert_eq!(track.midi_instances.len(), 1);
        assert!(track.slot.handle().is_some(), "its plugin");
        assert!(!r.app.tracks.iter().any(|t| t.id == baked_id));
        r.app.redo();
        assert_eq!(r.track().id, baked_id);
        assert_eq!(r.track().kind, TrackKind::Sample);
        assert_eq!(r.track().sample_instances.len(), 1);
        assert!(!r.app.tracks.iter().any(|t| t.id == r.id));
    }

    #[test]
    fn a_route_into_the_baked_track_arrives_at_its_replacement_and_at_the_original_after_undo() {
        let (mut r, first) = rig_with_a_route_into_the_baked_track();
        let into = |r: &Rig| {
            let edge = &r
                .app
                .tracks
                .iter()
                .find(|t| t.id == first)
                .unwrap()
                .route_targets;
            assert_eq!(edge.len(), 1);
            assert_eq!(edge[0].gain, 0.7);
            edge[0].target
        };
        r.bake(TapPoint::Dry);
        let baked_id = r.track().id;
        assert_eq!(into(&r), RouteTarget::Track(baked_id));
        r.app.undo();
        assert_eq!(into(&r), RouteTarget::Track(r.id));
        r.app.redo();
        assert_eq!(into(&r), RouteTarget::Track(baked_id));
    }

    #[test]
    fn a_saved_and_reopened_bake_keeps_the_new_tracks_id() {
        let (mut r, _) = rig_with_a_route_into_the_baked_track();
        r.bake(TapPoint::Dry);
        let baked_id = r.track().id;
        let saved = r.dir.join("saved");
        r.app.save_project_as(saved.clone()).unwrap();
        r.app.open_project(saved).unwrap();
        let track = &r.app.tracks[r.idx];
        assert_eq!(track.id, baked_id);
        assert_eq!(track.kind, TrackKind::Sample);
        assert_eq!(track.sample_instances.len(), 1);
    }

    #[test]
    fn a_baked_track_stays_in_its_group() {
        let mut r = rig("Grouped");
        let group = r.app.group_tracks(&[r.id]).unwrap();
        r.idx = r.app.tracks.iter().position(|t| t.id == r.id).unwrap();
        r.bake(TapPoint::Dry);
        let track = r.track();
        assert_ne!(track.id, r.id);
        assert_eq!(track.parent_id, Some(group));
        assert_eq!(
            crate::track_hierarchy::check_invariants(&r.app.tracks),
            Ok(())
        );
        r.app.undo();
        assert_eq!(r.track().id, r.id);
        assert_eq!(r.track().parent_id, Some(group));
    }

    #[test]
    fn a_target_on_a_kept_effect_and_on_volume_follows_while_an_input_gain_target_goes() {
        use crate::parameters::{strip, ParameterId};
        let mut r = rig("Followed");
        let slot_id = r.track().track.effects.snapshot()[0].id;
        let auto = r.app.add_automation_track();
        r.app.aim_lane(
            auto,
            vec![
                ParameterId::PluginParam(ParameterOwner::TrackEffect(r.id, slot_id), 0),
                ParameterId::PluginParam(ParameterOwner::TrackStrip(r.id), strip::VOLUME),
                ParameterId::PluginParam(ParameterOwner::TrackStrip(r.id), strip::INPUT_GAIN),
            ],
        );
        r.app.publish_midi_notes(4.0);
        r.app.begin_bake(&[r.id], TapPoint::Dry);
        r.app.answer_bake(true);
        run_to_the_end(&mut r);
        let new_id = r.track().id;
        let auto = r
            .app
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Automation)
            .unwrap();
        let owners: Vec<ParameterOwner> = auto
            .automation_targets
            .iter()
            .map(|t| t.saved.target.owner())
            .collect();
        assert_eq!(
            owners,
            vec![
                ParameterOwner::TrackEffect(new_id, slot_id),
                ParameterOwner::TrackStrip(new_id)
            ],
            "the input gain target went with the old track"
        );
        assert_eq!(
            auto.live_targets().count(),
            2,
            "both resolve on the new track"
        );
    }

    #[test]
    fn a_sidechain_tap_follows_the_new_track_without_a_warning_through_undo_and_redo() {
        let mut r = rig("Keyed");
        let other = r.app.add_empty_instrument_track();
        let tap = unloadable_slot();
        tap.set_source(crate::effects::SlotInput::Sidechain, Some(r.id));
        r.app.tracks[other]
            .track
            .effects
            .edit(|slots| slots.push(tap.clone()));
        r.app.stage_routes();
        assert_eq!(
            tap.sidechain.get(),
            Some(r.id),
            "the publish put it in effect"
        );
        r.bake(TapPoint::Dry);
        let new_id = r.track().id;
        let chosen = || tap.chosen(crate::effects::SlotInput::Sidechain);
        assert_eq!(chosen(), Some(new_id));
        r.app.status.take();
        r.app.undo();
        assert_eq!(chosen(), Some(r.id));
        r.app.redo();
        assert_eq!(chosen(), Some(new_id));
        let said = r.app.status.take().map(|n| n.text).unwrap_or_default();
        assert!(!said.contains("Sidechain"), "{said}");
    }

    #[test]
    fn the_selection_moves_to_the_new_track() {
        let mut r = rig("Selected");
        r.app.selection = Selection::single(r.id);
        r.bake(TapPoint::Dry);
        let new_id = r.track().id;
        assert!(r.app.selection.is_sole(new_id));
        assert!(!r.app.selection.contains(r.id));
    }

    #[test]
    fn a_linked_automation_track_follows_its_parent_to_the_new_track() {
        use crate::parameters::{strip, ParameterId};
        let mut r = rig("Parent");
        let auto = r.app.add_automation_track();
        r.app.tracks[auto].parent_id = Some(r.id);
        r.app.tracks[auto].linked_to = Some(r.id);
        r.app.aim_lane(
            auto,
            vec![ParameterId::PluginParam(
                ParameterOwner::TrackStrip(r.id),
                strip::VOLUME,
            )],
        );
        r.app.publish_midi_notes(4.0);
        r.app.begin_bake(&[r.id], TapPoint::Dry);
        r.app.answer_bake(true);
        run_to_the_end(&mut r);
        let new_id = r.track().id;
        let auto = r
            .app
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Automation)
            .unwrap();
        assert_eq!(auto.parent_id, Some(new_id));
        assert_eq!(auto.linked_to, Some(new_id));
        assert_eq!(
            crate::track_hierarchy::check_invariants(&r.app.tracks),
            Ok(())
        );
    }

    #[test]
    fn a_folded_groups_baked_member_unfolds_to_its_old_height() {
        let mut r = rig("Folded");
        let group = r.app.group_tracks(&[r.id]).unwrap();
        r.idx = r.app.tracks.iter().position(|t| t.id == r.id).unwrap();
        let before = r.track().height;
        assert!(r.app.toggle_fold(group));
        assert_ne!(r.track().height, before, "folded away");
        r.bake(TapPoint::Dry);
        assert!(r.track().height_before_fold.is_some());
        assert!(r.app.toggle_fold(group));
        assert_eq!(r.track().height, before);
        assert_eq!(r.track().height_before_fold, None);
    }

    /// Makes track `idx` a Sample-like track of `kind` that has one old
    /// sample clip on its lane.
    fn with_old_clip(r: &mut Rig, kind: TrackKind) -> u64 {
        r.app.tracks[r.idx].kind = kind;
        r.app.tracks[r.idx].midi_instances.clear();
        let old = r.dir.join("old.wav");
        std::fs::write(&old, b"").unwrap();
        let sample_id = new_id();
        r.app.sample_library.push(crate::SampleLibraryClip {
            id: sample_id,
            name: "old".to_string(),
            path: old,
            natural_length_secs: 1.0,
            tempo_bpm: None,
            overview: None,
            color_override: None,
            original_frames: None,
        });
        r.app.place_sample_instance(r.idx, sample_id, 0.0);
        sample_id
    }

    #[test]
    fn a_wet_bake_on_a_sample_track_takes_its_old_clips_off_the_lane_so_nothing_plays_twice() {
        let mut r = rig("Samples wet");
        let old = with_old_clip(&mut r, TrackKind::Sample);
        r.bake(TapPoint::Wet);
        let track = r.track();
        assert_eq!(track.kind, TrackKind::Sample);
        assert_eq!(track.sample_instances.len(), 1, "only the baked clip plays");
        assert_ne!(track.sample_instances[0].sample_id, old);
        assert!(
            r.app.sample_library.iter().any(|c| c.id == old),
            "the library keeps it"
        );
        assert!(track.track.effects.snapshot().is_empty());
        r.app.undo();
        assert_eq!(r.track().sample_instances.len(), 1);
        assert_eq!(r.track().sample_instances[0].sample_id, old);
    }

    #[test]
    fn a_wet_bake_on_a_recording_track_keeps_its_kind() {
        let mut r = rig("Take wet");
        with_old_clip(&mut r, TrackKind::Recording);
        r.bake(TapPoint::Wet);
        assert_eq!(r.track().kind, TrackKind::Recording);
        assert_eq!(r.track().sample_instances.len(), 1);
        assert!(r.track().track.effects.snapshot().is_empty());
    }

    /// A real Triadic Synth playing one note through a real Gate, on the fake
    /// backend, with the Gate turned to a recognisable value.
    fn real_plugin_rig(name: &str) -> (Rig, u64) {
        let mut r = rig(name);
        let idx = r.app.add_track(InstrumentKind::TriadicSynth);
        r.app.tracks[idx].name = name.to_string();
        r.app.tracks.remove(r.idx);
        r.idx = 0;
        let id = r.app.tracks[0].id;
        r.id = id;
        let gate = crate::clap_host::plugins_in_file(&crate::plugin_library::bundled_clap(
            "slimphonic_gate",
            "gate.clap",
        ))
        .expect("the bundled Gate scans")
        .remove(0);
        let chain = r.app.tracks[0].track.clone();
        r.app.add_effect_to_chain(
            &chain.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(gate)),
        );
        let slot = chain.effects.snapshot()[0].clone();
        // Open for the synth's note, and a value to recognise.
        slot.controls[0].value.set(-70.0);
        let synth = r.app.tracks[0].slot.handle().expect("the synth").clone();
        let knob = &synth.controls[0];
        knob.value.set(knob.min() + (knob.max() - knob.min()) * 0.3);
        let clip = r.app.add_midi_clip_at(0, 0.0);
        let clip = r
            .app
            .midi_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap();
        clip.discard_if_closed_empty = false;
        clip.notes.push(crate::midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 3.0,
            velocity: 110,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        r.app.selection = Selection::Master;
        r.app.undo.undo_stack.clear();
        (r, slot.id)
    }

    /// The synth's parameter values.
    fn instrument_params(r: &Rig) -> Vec<f32> {
        let handle = r.track().slot.handle().expect("the synth");
        handle.controls.iter().map(|c| c.value.get()).collect()
    }

    #[test]
    fn a_baked_track_has_no_instrument() {
        crate::settings::with_temp_config_home(|| {
            let (mut r, _) = real_plugin_rig("Lead gone");
            assert!(r.track().slot.handle().is_some(), "an instrument before");
            r.bake(TapPoint::Dry);
            assert!(matches!(r.track().slot, InstrumentSlot::Empty));
            assert!(!r.track().view.show_editor);
            r.app.undo();
            assert!(
                r.track().slot.handle().is_some(),
                "undo brings the instrument back"
            );
        });
    }

    #[test]
    fn undo_restores_kind_instrument_chain_and_clips_with_plugin_state_exactly() {
        crate::settings::with_temp_config_home(|| {
            let (mut r, gate_id) = real_plugin_rig("Real lead");
            let synth_before = instrument_params(&r);
            let gate_before = r.track().track.effects.snapshot()[0]
                .save_state(None)
                .expect("the Gate saves a state")
                .encode();
            r.bake(TapPoint::Wet);
            assert_eq!(
                r.track().kind,
                TrackKind::Sample,
                "{:?}",
                r.app.status.text()
            );
            let file = only_file(&r);
            let stamp = std::fs::metadata(&file).unwrap().modified().unwrap();

            r.app.undo();
            assert_eq!(r.track().kind, TrackKind::Instrument);
            assert_eq!(r.track().midi_instances.len(), 1);
            assert!(r.track().sample_instances.is_empty());
            assert!(r.app.sample_library.is_empty());
            let slots = r.track().track.effects.snapshot();
            assert_eq!(slots.len(), 1);
            assert_eq!(slots[0].id, gate_id, "the same slot id");
            assert_eq!(slots[0].controls[0].value.get(), -70.0);
            assert_eq!(slots[0].save_state(None).unwrap().encode(), gate_before);
            assert_eq!(instrument_params(&r), synth_before);

            r.app.redo();
            assert!(!r.app.freeze.is_running(), "redo renders nothing");
            assert_eq!(r.track().kind, TrackKind::Sample);
            assert!(r.track().track.effects.snapshot().is_empty());
            assert_eq!(r.track().sample_instances.len(), 1);
            assert_eq!(only_file(&r), file, "the same file");
            assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), stamp);
        });
    }

    /// A plugin that cannot load again on undo comes back as a placeholder, and the
    /// rest comes back as it was.
    #[test]
    fn a_plugin_that_fails_to_load_on_undo_comes_back_missing_and_the_rest_restored() {
        crate::settings::with_temp_config_home(|| {
            let (mut r, gate_id) = real_plugin_rig("Real lead broken");
            let broken = unloadable_slot();
            let broken_id = broken.id;
            r.track().track.effects.edit(|slots| slots.push(broken));
            r.bake(TapPoint::Wet);
            assert_eq!(r.track().kind, TrackKind::Sample);
            r.app.undo();
            assert_eq!(r.track().kind, TrackKind::Instrument);
            assert_eq!(r.track().midi_instances.len(), 1);
            assert!(r.track().slot.handle().is_some(), "the synth is back");
            let slots = r.track().track.effects.snapshot();
            let ids: Vec<u64> = slots.iter().map(|s| s.id).collect();
            assert_eq!(ids, vec![gate_id, broken_id], "both are back");
            assert!(slots[0].missing.is_none());
            assert!(slots[1].missing.is_some(), "the other as a placeholder");
        });
    }

    #[test]
    fn the_baked_track_plays_what_the_unbaked_one_did() {
        let mut r = rig("Same sound");
        r.app.begin_freeze(&[r.id], TapPoint::Wet);
        finish(&mut r.app);
        let before = samples_of(&r.app.frozen_path(r.id, 1));
        assert!(before.iter().any(|s| *s != 0.0));
        r.app.unfreeze_tracks(&[r.id]);
        r.bake(TapPoint::Wet);
        let baked_id = r.track().id;
        // The clip player gets the sample from its decode worker.
        r.app.settle_clip_audio();
        r.app.begin_freeze(&[baked_id], TapPoint::Wet);
        assert!(r.app.freeze.is_running(), "{:?}", r.app.status.text());
        finish(&mut r.app);
        let after = samples_of(&r.app.frozen_path(baked_id, 1));
        let baked = samples_of(&only_file(&r));
        assert_eq!(
            before, baked,
            "the file is what the track played, bit for bit"
        );
        assert_eq!(after.len(), baked.len());
        // The clip player ramps the clip's two edges over 3 ms (the declick), and
        // the crop starts on a beat, so the start may be loud: exact in between,
        // only ever quieter inside the edges.
        const EDGE: usize = 144 * 2;
        let end = after.len() - EDGE;
        for edge in [0..EDGE, end..after.len()] {
            assert!(
                after[edge.clone()]
                    .iter()
                    .zip(&baked[edge])
                    .all(|(a, b)| a.abs() <= b.abs()),
                "the declick only lowers the edges"
            );
        }
        assert_eq!(after[EDGE..end], baked[EDGE..end]);
    }

    type Scenario = (&'static str, Box<dyn Fn(&mut Rig)>, TapPoint);

    /// Sets up one casualty of each kind on a rig whose track is `r.id`.
    fn casualty_scenarios() -> Vec<Scenario> {
        let on_a_second_track = |r: &mut Rig| {
            let other = r.app.add_empty_instrument_track();
            r.app.selection = Selection::Master;
            other
        };
        vec![
            (
                "midi route",
                Box::new(move |r: &mut Rig| {
                    let other = on_a_second_track(r);
                    // The rope is the route for MIDI: without it the pick is
                    // cleared at the next route commit.
                    r.app.tracks[r.idx].route_targets = vec![crate::RouteEdge {
                        target: RouteTarget::Track(r.app.tracks[other].id),
                        gain: 1.0,
                    }];
                    let slot = unloadable_slot();
                    slot.set_source(crate::effects::SlotInput::Midi, Some(r.id));
                    r.app.tracks[other].track.effects.edit(|s| s.push(slot));
                    r.app.stage_routes();
                }),
                TapPoint::Dry,
            ),
            (
                "device claims",
                Box::new(|r: &mut Rig| {
                    r.app.tracks[r.idx].midi_claims = vec![crate::midi::routing::MidiClaim {
                        device: DeviceId::new("test:device"),
                    }];
                }),
                TapPoint::Dry,
            ),
            (
                "group fan-out",
                Box::new(|r: &mut Rig| {
                    let group = r.app.add_empty_instrument_track();
                    r.app.tracks[group].kind = TrackKind::Group;
                    let gid = r.app.tracks[group].id;
                    r.app.tracks[group].midi_instances.push(MidiClipInstance {
                        id: 99,
                        midi_id: r.app.midi_library[0].id,
                        placement: crate::clip_placement::Placement {
                            start_beat: 0.0,
                            trim_start: 0.0,
                            length: crate::clip_placement::PlacementLength::FollowsClip,
                        },
                    });
                    // A parent stands above its children.
                    let group_track = r.app.tracks.remove(group);
                    r.app.tracks.insert(0, group_track);
                    r.idx = 1;
                    r.app.tracks[r.idx].parent_id = Some(gid);
                    r.app.selection = Selection::Master;
                }),
                TapPoint::Dry,
            ),
            (
                "controller link",
                Box::new(|r: &mut Rig| {
                    let target = crate::parameters::ParameterId::PluginParam(
                        ParameterOwner::Instrument(r.id),
                        0,
                    );
                    let link = r.app.link_on("test:device", target, 1);
                    r.app.add_link(link);
                }),
                TapPoint::Dry,
            ),
            (
                "input gain automation",
                Box::new(|r: &mut Rig| {
                    let auto = r.app.add_automation_track();
                    r.app.aim_lane(
                        auto,
                        vec![crate::parameters::ParameterId::PluginParam(
                            ParameterOwner::TrackStrip(r.id),
                            crate::parameters::strip::INPUT_GAIN,
                        )],
                    );
                    r.app.selection = Selection::Master;
                }),
                TapPoint::Dry,
            ),
            (
                "input pan link",
                Box::new(|r: &mut Rig| {
                    let target = crate::parameters::ParameterId::PluginParam(
                        ParameterOwner::TrackStrip(r.id),
                        crate::parameters::strip::INPUT_PAN,
                    );
                    let link = r.app.link_on("test:device", target, 1);
                    r.app.add_link(link);
                }),
                TapPoint::Dry,
            ),
            (
                "automation targets",
                Box::new(|r: &mut Rig| {
                    let auto = r.app.add_automation_track();
                    r.app.aim_lane(
                        auto,
                        vec![
                            crate::parameters::ParameterId::PluginParam(
                                ParameterOwner::Instrument(r.id),
                                0,
                            ),
                            crate::parameters::ParameterId::PluginParam(
                                ParameterOwner::TrackStrip(r.id),
                                0,
                            ),
                        ],
                    );
                    r.app.selection = Selection::Master;
                }),
                TapPoint::Dry,
            ),
            (
                "linked automation track left empty",
                Box::new(|r: &mut Rig| {
                    let auto = r.app.add_automation_track();
                    r.app.tracks[auto].parent_id = Some(r.id);
                    r.app.tracks[auto].linked_to = Some(r.id);
                    r.app.aim_lane(
                        auto,
                        vec![crate::parameters::ParameterId::PluginParam(
                            ParameterOwner::Instrument(r.id),
                            0,
                        )],
                    );
                    r.app.selection = Selection::Master;
                }),
                TapPoint::Dry,
            ),
            (
                "effect target on a wet bake",
                Box::new(|r: &mut Rig| {
                    let slot_id = r.track().track.effects.snapshot()[0].id;
                    let auto = r.app.add_automation_track();
                    r.app.aim_lane(
                        auto,
                        vec![crate::parameters::ParameterId::PluginParam(
                            ParameterOwner::TrackEffect(r.id, slot_id),
                            0,
                        )],
                    );
                    r.app.selection = Selection::Master;
                }),
                TapPoint::Wet,
            ),
        ]
    }

    /// What the per-frame pass does between a Continue and the end of the
    /// render.
    fn run_to_the_end(r: &mut Rig) {
        r.app.publish_midi_notes(4.0);
        assert!(r.app.freeze.is_running(), "{:?}", r.app.status.text());
        finish(&mut r.app);
    }

    fn casualties_of(r: &Rig, tap: TapPoint) -> Vec<BakeCasualty> {
        r.app.bake_casualties_of(&[(r.id, tap)])
    }

    #[test]
    fn each_casualty_is_cleaned_after_continue_and_undo_restores_it() {
        for (what, build, tap) in casualty_scenarios() {
            let mut r = rig(&format!("Casualty {what}"));
            build(&mut r);
            r.app.undo.undo_stack.clear();
            let casualties = casualties_of(&r, tap);
            assert!(!casualties.is_empty(), "{what}: no casualty found");
            let lines: Vec<String> = casualties.iter().map(|c| c.line(&r.app)).collect();
            assert!(lines.iter().all(|l| !l.is_empty()), "{what}");
            r.app.begin_bake(&[r.id], tap);
            assert!(!r.app.freeze.is_running(), "{what}: it rendered unasked");
            let pending = r.app.bake.pending.as_ref().expect("the dialog is up");
            assert_eq!(pending.shown, casualties, "{what}");
            assert!(r.app.undo.undo_stack.is_empty(), "{what}");
            r.app.answer_bake(true);
            run_to_the_end(&mut r);
            assert_eq!(r.track().kind, TrackKind::Sample, "{what}");
            assert_eq!(r.app.undo.undo_stack.len(), 1, "{what}: one undo step");
            assert!(
                r.app.bake_casualties_of(&[(r.id, tap)]).is_empty(),
                "{what}: still a casualty after the clean-up"
            );
            let other_midi_source = |r: &Rig| {
                r.app
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != r.idx)
                    .flat_map(|(_, t)| t.track.effects.snapshot())
                    .map(|s| s.midi.get())
                    .collect::<Vec<_>>()
            };
            // Waiting targets count: a bake leaves none behind.
            let auto_targets = |r: &Rig| -> Vec<usize> {
                r.app
                    .tracks
                    .iter()
                    .filter(|t| t.kind == TrackKind::Automation)
                    .map(|t| t.automation_targets.len())
                    .collect()
            };
            let (links, claims, sources, autos) = (
                r.app.links.len(),
                r.track().midi_claims.len(),
                other_midi_source(&r),
                auto_targets(&r),
            );
            match what {
                "midi route" => assert_eq!(sources, vec![None], "{what}"),
                "device claims" => assert_eq!(claims, 0, "{what}"),
                "controller link" | "input pan link" => assert_eq!(links, 0, "{what}"),
                "input gain automation" => assert_eq!(autos, vec![0], "{what}"),
                "automation targets" => assert_eq!(autos, vec![1], "{what}"),
                "linked automation track left empty" => assert!(autos.is_empty(), "{what}"),
                "effect target on a wet bake" => assert_eq!(autos, vec![0], "{what}"),
                _ => {}
            }
            r.app.undo();
            assert_eq!(r.track().kind, TrackKind::Instrument, "{what}");
            match what {
                "midi route" => assert_eq!(other_midi_source(&r), vec![Some(r.id)], "{what}"),
                "device claims" => assert_eq!(r.track().midi_claims.len(), 1, "{what}"),
                "controller link" | "input pan link" => {
                    assert_eq!(r.app.links.len(), 1, "{what}");
                    assert!(r.app.links[0].active, "{what}");
                }
                "input gain automation" => assert_eq!(auto_targets(&r), vec![1], "{what}"),
                "automation targets" => assert_eq!(auto_targets(&r), vec![2], "{what}"),
                "linked automation track left empty" => {
                    assert_eq!(auto_targets(&r), vec![1], "{what}")
                }
                // Its plugin cannot load again: the target waits for it.
                "effect target on a wet bake" => {
                    assert_eq!(auto_targets(&r), vec![1], "{what}");
                    assert_eq!(
                        r.app.tracks.iter().flat_map(|t| t.live_targets()).count(),
                        0
                    );
                }
                _ => {}
            }
            // The rig's wet chain holds a plugin that cannot load again, so
            // its slot does not come back; the other lists must.
            if tap == TapPoint::Dry {
                assert_eq!(
                    casualties_of(&r, tap),
                    casualties,
                    "{what}: undo brings the same list back"
                );
            }
        }
    }

    #[test]
    fn cancel_in_the_dialog_changes_nothing_and_renders_nothing() {
        let mut r = rig("Cancelled");
        r.app.tracks[r.idx].midi_claims = vec![crate::midi::routing::MidiClaim {
            device: DeviceId::new("test:device"),
        }];
        r.app.undo.undo_stack.clear();
        r.app.begin_bake(&[r.id], TapPoint::Wet);
        assert!(r.app.bake.pending.is_some());
        r.app.answer_bake(false);
        assert!(r.app.bake.pending.is_none());
        assert!(!r.app.freeze.is_running());
        assert_eq!(r.track().kind, TrackKind::Instrument);
        assert_eq!(r.track().midi_claims.len(), 1);
        assert_eq!(r.track().track.effects.snapshot().len(), 1);
        assert!(r.app.undo.undo_stack.is_empty());
        assert!(r.samples().is_empty());
    }

    #[test]
    fn no_dialog_when_nothing_would_be_lost() {
        let mut r = rig("Plain");
        r.app.begin_bake(&[r.id], TapPoint::Wet);
        assert!(r.app.bake.pending.is_none());
        assert!(r.app.freeze.is_running());
        finish(&mut r.app);
        assert_eq!(r.track().kind, TrackKind::Sample);
    }

    #[test]
    fn a_list_that_grew_during_the_render_asks_again() {
        let mut r = rig("Grew");
        r.app.begin_bake(&[r.id], TapPoint::Dry);
        assert!(r.app.freeze.is_running());
        r.app.tracks[r.idx].midi_claims = vec![crate::midi::routing::MidiClaim {
            device: DeviceId::new("test:device"),
        }];
        r.app.accept_edits_in_render();
        finish(&mut r.app);
        assert_eq!(r.track().kind, TrackKind::Instrument, "nothing swapped yet");
        let pending = r.app.bake.pending.as_ref().expect("asked again");
        assert_eq!(pending.shown, vec![BakeCasualty::DeviceClaims { count: 1 }]);
        assert_eq!(
            r.samples().len(),
            1,
            "the rendered file waits for the answer"
        );
        assert!(r.app.undo.undo_stack.is_empty());
        r.app.status.tick(10.0); // the user took a while to answer
        r.app.answer_bake(true);
        assert_eq!(r.track().kind, TrackKind::Sample);
        assert!(r.track().midi_claims.is_empty());
        assert_eq!(r.app.status.text(), Some("Baked Grew."));
        assert_eq!(r.app.undo.undo_stack.len(), 1);
    }

    #[test]
    fn cancelling_the_second_question_removes_the_rendered_file() {
        let mut r = rig("Grew and cancelled");
        r.app.begin_bake(&[r.id], TapPoint::Dry);
        r.app.tracks[r.idx].midi_claims = vec![crate::midi::routing::MidiClaim {
            device: DeviceId::new("test:device"),
        }];
        r.app.accept_edits_in_render();
        finish(&mut r.app);
        r.app.answer_bake(false);
        assert_eq!(r.track().kind, TrackKind::Instrument);
        assert!(r.samples().is_empty());
        assert_eq!(r.track().midi_claims.len(), 1);
    }

    #[test]
    fn a_group_whose_only_instrument_is_baked_plays_its_clips_nowhere() {
        let mut r = rig("Under a group");
        let group = r.app.add_empty_instrument_track();
        r.app.tracks[group].kind = TrackKind::Group;
        let gid = r.app.tracks[group].id;
        r.app.tracks[group].midi_instances.push(MidiClipInstance {
            id: 99,
            midi_id: r.app.midi_library[0].id,
            placement: crate::clip_placement::Placement {
                start_beat: 0.0,
                trim_start: 0.0,
                length: crate::clip_placement::PlacementLength::FollowsClip,
            },
        });
        // A parent stands above its children.
        let group_track = r.app.tracks.remove(group);
        r.app.tracks.insert(0, group_track);
        r.idx = 1;
        r.app.tracks[r.idx].parent_id = Some(gid);
        r.app.selection = Selection::Master;
        assert_eq!(
            crate::track_hierarchy::midi_destination(&r.app.tracks, gid),
            vec![r.id]
        );
        r.app.begin_bake(&[r.id], TapPoint::Dry);
        r.app.answer_bake(true);
        run_to_the_end(&mut r);
        assert_eq!(r.track().kind, TrackKind::Sample);
        assert!(
            crate::track_hierarchy::midi_destination(&r.app.tracks, gid).is_empty(),
            "no data change was needed: a Sample track is no MIDI destination"
        );
        assert_eq!(
            r.app
                .tracks
                .iter()
                .find(|t| t.id == gid)
                .unwrap()
                .midi_instances
                .len(),
            1
        );
    }

    /// A second Instrument track that plays the same late constant.
    fn add_late_track(r: &mut Rig, name: &str) -> (usize, u64) {
        let idx = r.app.add_empty_instrument_track();
        r.app.tracks[idx].name = name.to_string();
        let handle = r.app.tracks[idx].track.clone();
        handle.set_instrument(Some(Box::new(LateDc { level: 0.25 })));
        handle.set_routes_to_master(true);
        r.app.audio.as_ref().unwrap().commit_routes();
        r.app.selection = Selection::Master;
        (idx, r.app.tracks[idx].id)
    }

    #[test]
    fn baking_two_selected_tracks_is_one_render_and_one_undo_step() {
        let mut r = rig("First");
        let (idx2, id2) = add_late_track(&mut r, "Second");
        r.app.undo.undo_stack.clear();
        r.app.apply_freeze_action(
            &[r.id, id2],
            crate::app_freeze::FreezeAction::BakeWithEffects,
        );
        run_to_the_end(&mut r);
        assert_eq!(r.track().kind, TrackKind::Sample);
        assert_eq!(r.app.tracks[idx2].kind, TrackKind::Sample);
        assert_eq!(r.app.undo.undo_stack.len(), 1, "one undo step");
        // Two renders of the same sound are one file, named by its content.
        assert_eq!(r.samples(), vec!["First baked 1.wav".to_string()]);
        assert_eq!(r.app.status.text(), Some("Baked 2 tracks."));
        r.app.undo();
        assert_eq!(r.track().kind, TrackKind::Instrument);
        assert_eq!(r.app.tracks[idx2].kind, TrackKind::Instrument);
        assert!(r.app.undo.undo_stack.is_empty());
    }

    #[test]
    fn a_dry_bake_of_a_mixed_selection_skips_sample_tracks_and_says_so() {
        let mut r = rig("Synth");
        let (idx2, id2) = add_late_track(&mut r, "Loop");
        r.app.tracks[idx2].kind = TrackKind::Sample;
        r.app.begin_bake(&[r.id, id2], TapPoint::Dry);
        run_to_the_end(&mut r);
        assert_eq!(r.track().kind, TrackKind::Sample);
        assert_eq!(r.app.tracks[idx2].kind, TrackKind::Sample);
        assert_eq!(r.samples(), vec!["Synth baked 1.wav".to_string()]);
        let message = r.app.status.text().unwrap_or_default().to_string();
        assert!(message.starts_with("Baked Synth."), "{message}");
        assert!(message.contains("Skipped Loop"), "{message}");
    }

    #[test]
    fn a_midi_route_between_two_baked_tracks_is_listed_once() {
        let mut r = rig("Source");
        let (idx2, id2) = add_late_track(&mut r, "Host");
        let slot = unloadable_slot();
        slot.set_source(crate::effects::SlotInput::Midi, Some(r.id));
        r.app.tracks[idx2].track.effects.edit(|s| s.push(slot));
        // The rope is the route for MIDI: the pick is in effect only with it.
        r.app.tracks[r.idx].route_targets = vec![crate::RouteEdge {
            target: RouteTarget::Track(id2),
            gain: 1.0,
        }];
        r.app.stage_routes();
        let both = [(r.id, TapPoint::Dry), (id2, TapPoint::Dry)];
        let routes = |list: Vec<BakeCasualty>| {
            list.into_iter()
                .filter(|c| matches!(c, BakeCasualty::MidiRoute { .. }))
                .count()
        };
        assert_eq!(routes(r.app.bake_casualties_of(&both)), 1);
        // Its own slot goes with a wet bake of the host: nothing is cut.
        let wet = [(r.id, TapPoint::Dry), (id2, TapPoint::Wet)];
        assert_eq!(routes(r.app.bake_casualties_of(&wet)), 0);
    }

    #[test]
    fn each_casualty_reads_in_plain_words() {
        let mut r = rig("Lead");
        let other = r.app.add_empty_instrument_track();
        r.app.tracks[other].name = "Vocoder host".to_string();
        let host = r.app.tracks[other].id;
        let line = BakeCasualty::MidiRoute {
            track: Some(host),
            slot_name: "Vocoder".to_string(),
        }
        .line(&r.app);
        assert_eq!(line, "Vocoder on Vocoder host loses its MIDI input");
        assert_eq!(
            BakeCasualty::AutomationTrackEmptied {
                track: host,
                count: 3
            }
            .line(&r.app),
            "Vocoder host loses 3 targets and is removed"
        );
        r.app.selection = Selection::Master;
    }

    #[test]
    fn a_frozen_track_bakes_from_its_plugins_and_ends_unfrozen() {
        let mut r = rig("Frozen lead");
        r.app.begin_freeze(&[r.id], TapPoint::Wet);
        finish(&mut r.app);
        assert!(r.track().is_frozen());
        r.app.undo.undo_stack.clear();
        r.bake(TapPoint::Wet);
        assert!(!r.track().is_frozen(), "{:?}", r.app.status.text());
        assert_eq!(r.track().kind, TrackKind::Sample);
        assert!(
            peak(&only_file(&r)) > 0.0,
            "baked from the plugins, not silence"
        );
        r.app.undo();
        assert!(r.track().is_frozen(), "undo brings the freeze back");
        assert_eq!(r.track().kind, TrackKind::Instrument);
    }

    fn peak(path: &Path) -> f32 {
        samples_of(path).iter().fold(0.0, |m, s| m.max(s.abs()))
    }

    #[test]
    fn a_silent_track_bakes_nothing() {
        let mut r = rig("Silent");
        r.app.tracks[r.idx].track.set_instrument(None);
        r.bake(TapPoint::Wet);
        assert_eq!(
            r.app.status.text(),
            Some("Nothing to bake: Silent is silent.")
        );
        assert_eq!(r.track().kind, TrackKind::Instrument);
        assert_eq!(r.track().track.effects.snapshot().len(), 1);
        assert!(r.app.undo.undo_stack.is_empty());
        assert!(r.samples().is_empty());
        assert!(r.app.sample_library.is_empty());
    }

    #[test]
    fn the_selected_track_bakes_though_the_keyboard_plays_it() {
        let mut r = rig("Keys");
        r.app.selection = Selection::single(r.id);
        r.bake(TapPoint::Dry);
        assert_eq!(r.track().kind, TrackKind::Sample);
    }

    #[test]
    fn a_track_name_with_a_slash_bakes_to_a_safe_file_name() {
        let mut r = rig("AC/DC");
        r.bake(TapPoint::Dry);
        assert_eq!(r.samples(), vec!["AC_DC baked 1.wav".to_string()]);
        // The one stem rule's fallback for a name with nothing usable left (`names::file_stem`).
        assert_eq!(baked_file_name("..", 2), "Untitled baked 2.wav");
        assert_eq!(baked_file_name("../../x", 1), "_.._x baked 1.wav");
        assert_eq!(baked_file_name("a\\b", 1), "a_b baked 1.wav");
    }

    #[test]
    fn a_second_bake_of_the_same_sound_is_the_same_file() {
        crate::settings::with_temp_config_home(|| {
            let (mut r, _) = real_plugin_rig("Twice");
            r.bake(TapPoint::Dry);
            r.app.undo();
            r.bake(TapPoint::Dry);
            assert_eq!(r.samples(), vec!["Twice baked 1.wav".to_string()]);
        });
    }
}
