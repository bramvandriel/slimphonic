//! Track-bound and clip-bound automation, evaluated once per block.

use super::*;

/// Track-bound automation, evaluated once per block while playing (a
/// stopped transport shouldn't fight a manual knob edit). Several
/// tracks targeting one parameter *sum*, then clamp to 0..100%, in
/// track-list order for determinism; the percent is scaled into the
/// target's range.
pub(super) fn apply_track_automation(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    routing_scratch: &mut RoutingScratch,
    clock: &BlockClock,
    master_path_latency: u32,
) {
    let EngineShared {
        automation_tracks,
        master_effects,
        ..
    } = shared;
    let BlockClock {
        is_playing,
        stop_offset,
        ..
    } = *clock;
    if let Some(automation_tracks) = automation_tracks.current() {
        // Past a render's stop beat every value holds where it was.
        if is_playing && stop_offset != Some(0) {
            let writes = &mut routing_scratch.automation_writes;
            writes.clear();
            for auto_track in automation_tracks.iter() {
                let Some(target) = auto_track.target else {
                    continue;
                };
                // A slot's parameter is read where its audio is in the song,
                // so a ramp lands with the sound it shapes.
                let late = slot_input_latency(
                    shared,
                    tracks,
                    &routing_scratch.incoming_max_latency,
                    &routing_scratch.sidechain_wait,
                    master_path_latency,
                    target,
                );
                let song_pos_beats = clock
                    .transport
                    .delayed(
                        clock.song.map(),
                        late,
                        clock.sr64 as u32,
                        clock.frames_since_wrap,
                    )
                    .song_pos_beats;
                let Some(value_percent) =
                    crate::automation::evaluate_lane(auto_track, song_pos_beats as f32)
                else {
                    continue;
                };
                match writes.iter_mut().find(|(id, _)| *id == target) {
                    Some((_, sum)) => *sum += value_percent,
                    None => writes.push((target, value_percent)),
                }
            }
            // Summed in knob-travel percent, then clipped, before the
            // taper maps it to a value: two tracks at 30 % each turn a
            // frequency knob to 60 % of its travel, never to the sum of
            // two frequencies.
            for &(target, value_percent) in routing_scratch.automation_writes.iter() {
                let value_percent = value_percent.clamp(0.0, 100.0);
                // `ParameterId` has one variant, so this destructure is
                // irrefutable; `apply_automated_percent` honours the
                // user's override itself.
                let crate::parameters::ParameterId::PluginParam(owner, index) = target;
                match owner {
                    // The track's own knobs (`parameters::strip`).
                    crate::parameters::ParameterOwner::TrackStrip(track_id) => {
                        if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                            match index {
                                crate::parameters::strip::VOLUME => {
                                    handle.volume_control.apply_automated_percent(value_percent)
                                }
                                crate::parameters::strip::PAN => {
                                    handle.pan_control.apply_automated_percent(value_percent)
                                }
                                crate::parameters::strip::INPUT_GAIN => handle
                                    .input_gain_control
                                    .apply_automated_percent(value_percent),
                                crate::parameters::strip::INPUT_PAN => handle
                                    .input_pan_control
                                    .apply_automated_percent(value_percent),
                                _ => {}
                            }
                        }
                    }
                    // The instrument slot is behind `dyn Instrument`,
                    // hence `param_cells()`.
                    crate::parameters::ParameterOwner::Instrument(track_id) => {
                        if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                            if let Ok(guard) = handle.instrument.try_lock_audio() {
                                if let Some(cell) = guard
                                    .as_ref()
                                    .and_then(|inst| inst.param_cells().get(index))
                                {
                                    cell.apply_automated_percent(value_percent);
                                }
                            }
                        }
                    }
                    // A track's insert slot.
                    crate::parameters::ParameterOwner::TrackEffect(track_id, slot_id) => {
                        if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                            if let Ok(slots) = handle.effects.try_audio_slots() {
                                if let Some(ctl) = slots
                                    .iter()
                                    .find(|s| s.id == slot_id)
                                    .and_then(|slot| slot.controls.get(index))
                                {
                                    ctl.apply_automated_percent(value_percent);
                                }
                            }
                        }
                    }
                    // A Master insert slot.
                    crate::parameters::ParameterOwner::MasterEffect(slot_id) => {
                        if let Ok(slots) = master_effects.try_audio_slots() {
                            if let Some(ctl) = slots
                                .iter()
                                .find(|s| s.id == slot_id)
                                .and_then(|slot| slot.controls.get(index))
                            {
                                ctl.apply_automated_percent(value_percent);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// How late the audio is at the input of the effect slot a parameter
/// belongs to (0 for anything that is not a slot): the track's instrument
/// and incoming paths, its sidechain wait, and the slots before it.
pub(super) fn slot_input_latency(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    incoming_max_latency: &[u32],
    sidechain_wait: &[u32],
    master_path_latency: u32,
    target: crate::parameters::ParameterId,
) -> u32 {
    let crate::parameters::ParameterId::PluginParam(owner, _) = target;
    match owner {
        crate::parameters::ParameterOwner::TrackEffect(track_id, slot_id) => {
            let Some(i) = tracks.iter().position(|t| t.id() == track_id) else {
                return 0;
            };
            let base = tracks[i]
                .instrument_latency_in_use()
                .saturating_add(incoming_max_latency.get(i).copied().unwrap_or(0))
                .saturating_add(sidechain_wait.get(i).copied().unwrap_or(0));
            tracks[i]
                .effects
                .latency_before_slot(slot_id, base)
                .unwrap_or(0)
        }
        crate::parameters::ParameterOwner::MasterEffect(slot_id) => shared
            .master_effects
            .latency_before_slot(slot_id, master_path_latency)
            .unwrap_or(0),
        _ => 0,
    }
}

/// Clip-bound automation, sent to each track's instrument.
pub(super) fn send_clip_automation(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    routing_scratch: &mut RoutingScratch,
    clock: &BlockClock,
) {
    let midi_automation = &shared.midi_automation;
    let BlockClock {
        seeked,
        is_playing,
        wrap_at,
        song_pos_beats,
        override_epoch,
        stop_offset,
        ..
    } = *clock;
    // Clip-bound automation: resolved to MIDI CC/pitch bend on the named
    // track's instrument, never through `ParameterId`, and sent only when
    // the wire value changed (`sent_controllers`), plus once on the first
    // block after a seek or a loop wrap.
    let after_wrap = wrap_at == Some(0) || routing_scratch.wrapped_mid_block;
    routing_scratch.wrapped_mid_block = matches!(wrap_at, Some(w) if w > 0);
    if seeked || after_wrap {
        for track in tracks.iter() {
            track.forget_sent_controllers();
        }
    }
    if let Some(midi_automation) = midi_automation.current() {
        if is_playing && stop_offset != Some(0) {
            for entry in midi_automation.iter() {
                let Some(value_percent) =
                    crate::automation::evaluate_track(&entry.track, song_pos_beats as f32)
                else {
                    continue;
                };
                let (slot, value) = controller_slot(entry.target, value_percent.clamp(0.0, 100.0));
                let Some(handle) = tracks.iter().find(|t| t.id() == entry.track_id) else {
                    continue;
                };
                // A live controller took this one over for the pass.
                if handle.controller_override[slot].load(Ordering::Relaxed) == override_epoch
                    || handle.sent_controllers[slot].load(Ordering::Relaxed) == value
                {
                    continue;
                }
                if let Ok(mut instrument) = handle.instrument.try_lock_audio() {
                    if let Some(instrument) = instrument.as_mut() {
                        if slot == CONTROLLER_SLOTS - 1 {
                            instrument.pitch_bend(value);
                        } else {
                            instrument.control_change(slot as u8, value as u8);
                        }
                        handle.sent_controllers[slot].store(value, Ordering::Relaxed);
                    }
                }
            }
        }
    }
}
