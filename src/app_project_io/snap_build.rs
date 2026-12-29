//! A song's pieces turned into the snapshot an open installs (`install_snapshot`): ids,
//! remaps, clamps and kind rules, every problem said once as a load warning. No plugin is
//! loaded and the session is not touched; the folder is read only for a plugin's state file.
//! A single piece (an arrival) will need a `SnapCx` that knows every id but its own (`track_ids`,
//! `taken_ids`) and the piece's real position (`idx`), for its warnings and references.

use super::{
    adopt_id, audio_input_from_data, clip_sound_from_data, color_from_data, height_from_data,
    level_from_data, placement_from_data, read_saved_state, sample_clip_fields_from_data,
    source_from_data, stretch_from_data, PlacementAudit,
};
use crate::app_state::{new_id, StateOwner};
use crate::app_undo::{ChainSnap, EffectSnap, RemovedEffect, SlotSnap, TrackSnap};
use crate::effects::{BundledEffectKind, EffectRole};
use crate::load_safety::LoadWarnings;
use crate::plugin_source::{PluginSource, SavedPluginState};
use crate::project::pieces::{Lane, Sound, TrackMachine, TrackPieces};
use crate::time_signature::TimeSignature;
use crate::ui::preset_ui::BarSnapshot;
use crate::{
    automation, midi_clip, project, AutomationClipInstance, InputOrigin, MidiClipInstance,
    RouteEdge, RouteTarget, SampleClipInstance, SampleLibraryClip, TrackKind, DEFAULT_PAN,
    DEFAULT_VOLUME, VOLUME_MAX,
};
use std::collections::HashSet;
use std::path::Path;

/// What building reads besides the piece, and what it leaves for the open to finish.
pub(super) struct SnapCx<'a> {
    pub dir: &'a Path,
    pub meter: TimeSignature,
    /// The libraries, finished: a placement's warning names its clip.
    pub midi: &'a [midi_clip::MidiClip],
    pub samples: &'a [SampleLibraryClip],
    pub automation: &'a [automation::AutomationLibraryClip],
    pub warnings: &'a mut LoadWarnings,
    pub audit: &'a mut PlacementAudit,
    pub taken_ids: &'a mut HashSet<u64>,
    /// The saved track ids the file has: another track that claims one gets a new id, and
    /// every reference goes to the first.
    pub track_ids: HashSet<u64>,
    /// Track index, saved id and freeze of each frozen track: read from disk after the install.
    pub frozen: Vec<(usize, u64, project::FrozenData)>,
    /// Sample and Recording tracks saved with a hidden Sampler (track numbers).
    pub ignored_samplers: Vec<usize>,
    /// The state files that were read, kept so a Model autosave still names them.
    pub state_paths: Vec<(StateOwner, PluginSource, String)>,
    /// Effects that carried a Meter Bridge follow flag without being one.
    pub stray_follows: usize,
}

/// One track's snapshot entry from its three pieces. `idx` is its place in the song, for the
/// track numbers in warnings; references to other tracks are saved ids until
/// `settle_references`.
pub(super) fn track_snap(cx: &mut SnapCx, idx: usize, pieces: TrackPieces) -> TrackSnap {
    let TrackPieces {
        sound,
        lane,
        machine,
    } = pieces;
    let Sound {
        id: saved_id,
        deleted: _,
        kind,
        instrument,
        effects,
        effects_off,
        midi_effects,
        midi_effects_off,
        input_volume,
        input_pan,
        output_volume,
        pan,
        muted,
        route_targets,
        audio_input,
        hardware,
        returns_from,
        groovebox,
    } = sound;
    let Lane {
        id: _,
        deleted: _,
        name,
        color,
        parent_id,
        linked_to,
        order: _,
        midi_instances,
        sample_instances,
        automation_targets,
        automation_instances,
    } = lane;
    let TrackMachine {
        id: _,
        midi_claims,
        height,
        folded,
        height_before_fold,
        solo,
        latency_base_frames,
        latency_trim,
        latency_measured_for,
        frozen,
        // Merged into the Sound's hardware and input by `pieces::tracks`.
        hardware_port: _,
        audio_input_bound: _,
    } = machine;
    let at = idx + 1;
    let id = if cx.track_ids.contains(&saved_id) {
        cx.warnings.push(format!(
            "track {at}: its id {saved_id} was already taken by another track; references to it go to the first"
        ));
        new_id()
    } else {
        saved_id
    };
    cx.track_ids.insert(saved_id);
    let known = TrackKind::from_project_str(&kind);
    let kind = known.unwrap_or_else(|| {
        cx.warnings.push(format!(
            "track {at}: unknown kind \"{kind}\", treated as an instrument"
        ));
        TrackKind::Instrument
    });
    // A claim on a device that isn't plugged in loads as is, inactive. Only a track that plays
    // notes claims a device.
    let claims_allowed = known.is_some_and(TrackKind::plays_notes);
    if !claims_allowed && !midi_claims.is_empty() {
        cx.warnings.push(format!(
            "Track \"{name}\": its MIDI device claim was dropped (only a track that plays \
             notes claims a device)."
        ));
    }
    let mut claims: Vec<crate::midi::routing::MidiClaim> = Vec::new();
    for claim in midi_claims.into_iter().filter(|_| claims_allowed) {
        let device = crate::midi::DeviceId::new(claim.device);
        if !claims.iter().any(|c| c.device == device) {
            claims.push(crate::midi::routing::MidiClaim { device });
        }
    }
    let (mut instrument_state, mut on_groovebox) = (None, false);
    let slot = match instrument {
        // The clip player is a Sample or Recording track's only sound source.
        project::InstrumentData::Plugin { .. } if kind.supports_sample_clips() => {
            cx.ignored_samplers.push(at);
            SlotSnap::Empty
        }
        project::InstrumentData::Plugin {
            plugin,
            sample_path,
        } => {
            let source = source_from_data(&plugin.source);
            let sample_path = sample_path.and_then(|rel| {
                crate::load_safety::project_file_path(
                    cx.dir,
                    &rel,
                    true,
                    &format!("track {at}"),
                    cx.warnings,
                )
            });
            let label = format!("track {at}: {}", plugin.display_name);
            let owner = StateOwner::Instrument(id);
            instrument_state = read_state(cx, owner, &plugin, &source, &label);
            // Whatever becomes of the plugin, its pattern is the user's work.
            on_groovebox = source.plugin_id() == Some(crate::BUNDLED_GROOVEBOX_ID);
            let bar = BarSnapshot::from_stored(
                plugin.preset.as_deref(),
                cx.dir,
                source.plugin_id().unwrap_or_default(),
                &format!("track {at}"),
                cx.warnings,
            );
            SlotSnap::Plugin {
                bar,
                source,
                display_name: plugin.display_name,
                params: plugin.params,
                sample_path,
                state_path: plugin.state_path,
            }
        }
        project::InstrumentData::Empty => SlotSnap::Empty,
    };
    let mut input_volume = level_from_data(
        input_volume,
        DEFAULT_VOLUME,
        VOLUME_MAX,
        (at, "input gain"),
        cx.warnings,
    );
    let mut input_pan = level_from_data(
        input_pan,
        DEFAULT_PAN,
        100.0,
        (at, "input pan"),
        cx.warnings,
    );
    // A Samples track has no input knobs, so its stored ones must not act: neutral, whatever
    // the file says. The input stage also colours the track's own clips, so a stored
    // non-neutral value changes how it sounds: say so.
    if kind == TrackKind::Sample {
        let mut reset = Vec::new();
        if input_volume != DEFAULT_VOLUME {
            reset.push(format!("Input gain {input_volume:.0} %"));
        }
        if input_pan != DEFAULT_PAN {
            reset.push(format!("Input pan {input_pan:.0} %"));
        }
        if !reset.is_empty() {
            cx.warnings.push(format!(
                "track \"{name}\": {} is hidden on this kind of track and was reset to neutral, so it sounds different from when it was saved",
                reset.join(" and ")
            ));
        }
        (input_volume, input_pan) = (DEFAULT_VOLUME, DEFAULT_PAN);
    }
    let output_volume = level_from_data(
        output_volume,
        DEFAULT_VOLUME,
        VOLUME_MAX,
        (at, "volume"),
        cx.warnings,
    );
    let pan = level_from_data(pan, DEFAULT_PAN, 100.0, (at, "pan"), cx.warnings);
    let audio_input = project::audio_input_checked(audio_input, &name, cx.warnings);
    let hardware = match hardware {
        Some(data) if kind == TrackKind::Bus => {
            crate::app_bus_hardware::hardware_from_data(data, &name, cx.warnings)
        }
        Some(_) => {
            cx.warnings.push(format!(
                "track \"{name}\": hardware on something that is not a Bus, dropped"
            ));
            None
        }
        None => None,
    };

    // References to tracks wait for `settle_references`. A placement of a clip that is not in
    // the library stays: it is drawn as a stub (`collab::resolve`).
    let mut midi_placed = Vec::new();
    for mid in midi_instances {
        let name = (cx.midi.iter().find(|c| c.id == mid.midi_id)).map_or("", |c| c.name.as_str());
        let what = format!("track {at}, MIDI clip {name:?}");
        let Some((id, placement)) = place(cx, mid.placement, mid.id, &what) else {
            continue;
        };
        midi_placed.push(MidiClipInstance {
            id,
            midi_id: mid.midi_id,
            placement,
        });
    }
    let mut invalid_clip_fields = 0;
    let mut invalid_sounds = 0;
    let mut invalid_tunes = 0;
    let mut invalid_stretches = 0;
    let mut samples_placed = Vec::new();
    for sd in sample_instances {
        let name =
            (cx.samples.iter().find(|c| c.id == sd.sample_id)).map_or("", |c| c.name.as_str());
        let what = format!("track {at}, sample {name:?}");
        let Some((id, placement)) = place(cx, sd.placement, sd.id, &what) else {
            continue;
        };
        let (fade_in, fade_out, gain_db, invalid) = sample_clip_fields_from_data(&sd);
        invalid_clip_fields += usize::from(invalid);
        let (edits, normalize, invalid, bad_tune) = clip_sound_from_data(&sd);
        invalid_sounds += usize::from(invalid);
        invalid_tunes += usize::from(bad_tune);
        let (stretch, repaired) = stretch_from_data(sd.stretch);
        invalid_stretches += usize::from(repaired);
        samples_placed.push(SampleClipInstance {
            id,
            sample_id: sd.sample_id,
            placement,
            fade_in,
            fade_out,
            gain_db,
            stretch,
            plays: sd.plays,
            reversed: sd.reversed,
            edits,
            normalize,
        });
    }
    if invalid_stretches > 0 {
        cx.warnings.push(format!(
            "track {at}: {invalid_stretches} sample clip(s) had a stretch ratio outside \
             {}..={}, which was clamped or reset",
            crate::clip_mix::STRETCH_RATIO_RANGE.start(),
            crate::clip_mix::STRETCH_RATIO_RANGE.end(),
        ));
    }
    if invalid_clip_fields > 0 {
        cx.warnings.push(format!(
            "track {at}: {invalid_clip_fields} sample clip(s) had an invalid fade or gain, \
             which was replaced by the default"
        ));
    }
    if invalid_sounds > 0 {
        cx.warnings.push(format!(
            "track {at}: {invalid_sounds} sample clip(s) had an invalid Normalize, Swap L/R, \
             Remove DC, Keep length or Keep onsets, which was replaced by the default"
        ));
    }
    if invalid_tunes > 0 {
        let range = crate::clip_mix::ClipEdits::TUNE_RANGE;
        cx.warnings.push(format!(
            "track {at}: {invalid_tunes} sample clip(s) had a Tune outside {range:?} cents, \
             which was clamped or reset"
        ));
    }
    let mut automation_placed = Vec::new();
    for ad in automation_instances {
        let name =
            (cx.automation.iter().find(|c| c.id == ad.clip_id)).map_or("", |c| c.name.as_str());
        let what = format!("track {at}, automation clip {name:?}");
        let Some((id, placement)) = place(cx, ad.placement, ad.id, &what) else {
            continue;
        };
        automation_placed.push(AutomationClipInstance {
            id,
            clip_id: ad.clip_id,
            placement,
        });
    }
    // An id that names no track in the file stays as stored: the resolver shows the cable as
    // not in effect and a save writes it back (`collab::resolve`).
    let mut route_targets: Vec<RouteEdge> = route_targets
        .into_iter()
        .map(|edge| RouteEdge {
            target: match edge.target {
                project::RouteTargetData::Master => RouteTarget::Master,
                project::RouteTargetData::Track { track_id } => RouteTarget::Track(track_id),
            },
            gain: level_from_data(
                edge.gain,
                DEFAULT_VOLUME,
                VOLUME_MAX,
                (at, "route gain"),
                cx.warnings,
            ),
        })
        .collect();
    // A Reference's one cable is computed (`Track::reference_edge`) and it has no Mute or Solo
    // button: stored ones are not read, one warning per track.
    let (mut muted, mut solo) = (muted, solo);
    if kind.is_outside_mix() {
        let dropped: Vec<&str> = [
            ("cables", !route_targets.is_empty()),
            ("Mute", muted),
            ("Solo", solo),
        ]
        .into_iter()
        .filter_map(|(what, stored)| stored.then_some(what))
        .collect();
        if !dropped.is_empty() {
            cx.warnings.push(format!(
                "track \"{name}\": a reference track has no stored {}, dropped",
                dropped.join(" or ")
            ));
            route_targets.clear();
            (muted, solo) = (false, false);
        }
    }

    // An Output Bus sends straight to its port: effects are dropped before anything loads.
    let to_hardware = hardware
        .as_ref()
        .is_some_and(|hw| hw.kind == crate::app_bus_hardware::HardwareKind::Output);
    let reference_effects =
        kind == TrackKind::Reference && !(effects.is_empty() && midi_effects.is_empty());
    let audio_slots = if to_hardware && !effects.is_empty() {
        cx.warnings.push(format!(
            "Bus \"{name}\": {}, its effects were dropped",
            crate::app_bus_hardware::OUTPUT_BUS_TAKES_NO_EFFECTS
        ));
        &[]
    } else if reference_effects {
        cx.warnings.push(format!(
            "track \"{name}\": {}, its effects were dropped",
            crate::app_bus_hardware::REFERENCE_TAKES_NO_EFFECTS
        ));
        &[]
    } else {
        &effects[..]
    };
    let midi_slots = if reference_effects {
        &[]
    } else {
        &midi_effects[..]
    };
    let chains = [
        chain_snap(cx, EffectRole::Audio, audio_slots, !effects_off),
        chain_snap(cx, EffectRole::Midi, midi_slots, !midi_effects_off),
    ];
    if let Some(data) = frozen {
        cx.frozen.push((idx, saved_id, data));
    }
    let groovebox = groovebox.and_then(|data| {
        if on_groovebox {
            return Some(project::groovebox_from_data(data, cx.meter, cx.warnings));
        }
        cx.warnings.push(format!(
            "track \"{name}\": a Groovebox pattern on a track without the Groovebox; dropped"
        ));
        None
    });
    TrackSnap {
        id,
        parent_id,
        linked_to,
        midi_claims: claims,
        height: height_from_data(height),
        folded,
        height_before_fold: height_before_fold.map(height_from_data),
        color_override: color_from_data(color, &name, cx.warnings),
        name,
        input_volume,
        input_pan,
        output_volume,
        pan,
        muted,
        solo,
        kind,
        route_targets,
        slot,
        midi_instances: midi_placed,
        sample_instances: samples_placed,
        automation_targets: automation_targets
            .into_iter()
            .map(|saved| crate::AutomationTarget { saved, id: None })
            .collect(),
        automation_instances: automation_placed,
        audio_input: audio_input_from_data(audio_input),
        hardware,
        returns_from,
        latency_base_frames: latency_base_frames.min(crate::audio::MAX_COMPENSATION_SAMPLES as u32),
        latency_trim: if latency_trim.is_finite() {
            latency_trim.clamp(-1.0, 1.0)
        } else {
            0.0
        },
        latency_measured_for,
        instrument_state,
        chains,
        groovebox,
        frozen: None,
    }
}

/// One effect chain's slots, in order: each takes its saved id (or a new one), reads its state
/// file, and carries what loading it needs. A chain past its maximum stops there, one warning
/// per slot.
pub(super) fn chain_snap(
    cx: &mut SnapCx,
    role: EffectRole,
    data: &[project::EffectSlotData],
    on: bool,
) -> ChainSnap {
    let mut slots = Vec::new();
    for effect in data {
        let id = adopt_id(effect.id, cx.taken_ids);
        if slots.len() >= crate::effects::MAX_CHAIN_LEN {
            cx.warnings.push(crate::app_tracks::chain_full_text());
            continue;
        }
        slots.push(effect_snap(cx, role, effect, id));
    }
    ChainSnap { role, slots, on }
}

fn effect_snap(
    cx: &mut SnapCx,
    role: EffectRole,
    data: &project::EffectSlotData,
    id: u64,
) -> EffectSnap {
    let plugin = &data.plugin;
    let source = source_from_data(&plugin.source);
    let label = format!("effect {}", plugin.display_name);
    let state = read_state(cx, StateOwner::Effect(id), plugin, &source, &label);
    let (mut sidechain_source, mut midi_source, mut follows) = (None, None, None);
    match role {
        EffectRole::Midi => {
            if data.midi_source_track_id.is_some() || data.sidechain_source_track_id.is_some() {
                cx.warnings.push(format!(
                    "MIDI effect {}: takes no sidechain or MIDI source, cleared",
                    plugin.display_name
                ));
            }
        }
        // A pick whose track is not in the song is kept (it may arrive); nothing listens to it
        // until it resolves. A Bridge saved as following has no pick of its own.
        EffectRole::Audio => {
            let bridge = source.bundled_kind() == Some(BundledEffectKind::MeterBridge);
            if data.follows_reference == Some(true)
                && bridge
                && data.sidechain_source_track_id.is_some()
            {
                cx.warnings.push(format!(
                    "{}: follows the reference and also names a sidechain track; the pick is cleared",
                    plugin.display_name
                ));
            } else {
                sidechain_source = data.sidechain_source_track_id;
            }
            midi_source = data.midi_source_track_id;
            match (bridge, data.follows_reference) {
                (true, flag) => follows = flag,
                (false, Some(_)) => cx.stray_follows += 1,
                (false, None) => {}
            }
        }
    }
    EffectSnap {
        id,
        source,
        display_name: plugin.display_name.clone(),
        bypassed: data.bypassed,
        sidechain_source,
        midi_source,
        follows,
        missing: None,
        removed: Some(RemovedEffect {
            params: plugin.params.clone(),
            state,
            state_path: plugin.state_path.clone(),
            bar: Default::default(),
        }),
    }
}

/// Once every track has its id: the saved ids a track names (parent, link, ropes, the source of
/// a rope-fed input) become the ids the tracks carry. A parent that is not in the song stays
/// stored (the track shows at the top level until it arrives); a link to a missing track is
/// dropped.
pub(super) fn settle_references(
    snaps: &mut [TrackSnap],
    track_ids: &HashSet<u64>,
    warnings: &mut LoadWarnings,
) {
    let carried = |saved: u64| track_ids.contains(&saved).then_some(saved);
    // A track that is not in the song keeps its saved id: it may arrive, and it reads "waiting".
    let keep_or_map = |saved: u64| carried(saved).unwrap_or(saved);
    for (idx, snap) in snaps.iter_mut().enumerate() {
        if snap.parent_id.is_some_and(|saved| carried(saved).is_none()) {
            warnings.push(format!(
                "track {}: its parent track isn't in the song; it shows at the top level until it arrives",
                idx + 1
            ));
        }
        if snap.linked_to.is_some_and(|saved| carried(saved).is_none()) {
            warnings.push(format!(
                "track {}: the track it was linked to doesn't exist; now a free automation track",
                idx + 1
            ));
        }
        snap.parent_id = snap.parent_id.map(keep_or_map);
        snap.linked_to = snap.linked_to.and_then(carried);
        snap.returns_from = snap.returns_from.map(keep_or_map);
        snap.latency_measured_for = snap.latency_measured_for.map(keep_or_map);
        if let Some(InputOrigin::Track { source_track_id }) =
            snap.audio_input.as_mut().map(|binding| &mut binding.origin)
        {
            *source_track_id = keep_or_map(*source_track_id);
        }
    }
}

/// A plugin's saved state, read from the folder; the file it came from is kept so a Model
/// autosave still names it.
fn read_state(
    cx: &mut SnapCx,
    owner: StateOwner,
    plugin: &project::PluginData,
    source: &PluginSource,
    label: &str,
) -> Option<SavedPluginState> {
    let state = read_saved_state(
        cx.dir,
        source,
        plugin.state_path.as_deref(),
        label,
        cx.warnings,
    );
    if let (Some(_), Some(path)) = (&state, &plugin.state_path) {
        cx.state_paths.push((owner, source.clone(), path.clone()));
    }
    state
}

/// One saved placement: its id adopted and its numbers checked; `None` when it is dropped.
fn place(
    cx: &mut SnapCx,
    placement: project::PlacementData,
    id: Option<u64>,
    what: &str,
) -> Option<(u64, crate::clip_placement::Placement)> {
    let placement = placement_from_data(placement, cx.warnings, cx.audit, what)?;
    Some((adopt_id(id, cx.taken_ids), placement))
}
