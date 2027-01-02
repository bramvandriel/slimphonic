//! Track automation and clip controller curves, evaluated once per block.

use super::*;
use crate::atomic_value::HeardSlot;
use crate::automation::ClipMode;

/// Track-bound automation, evaluated once per block while playing (a
/// stopped transport shouldn't fight a manual knob edit).
///
/// Per target: `heard = clamp(base x product(Multiply) + sum(Add), 0..100 %)`, where `base`
/// is the Absolute lanes' value where one has a value (several tracks targeting one
/// parameter *sum*, then clamp, in track-list order for determinism), else the knob's own
/// value. Absolute lanes write the knob as they always did (skipped while the user holds
/// it); an Add or Multiply lane never writes `value`: it stamps the heard value for this
/// block (`HeardSlot::stamp`), which every reader of the control takes through
/// `delivered_value`. Neutral (no Add or Multiply effect) stamps nothing. All of it in
/// knob-travel percent, before the taper maps it to a value: two tracks at 30 % each turn
/// a frequency knob to 60 % of its travel, never to the sum of two frequencies.
pub(super) fn apply_track_automation(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    routing_scratch: &mut RoutingScratch,
    clock: &BlockClock,
    master_path_latency: u32,
) {
    let BlockClock {
        is_playing,
        stop_offset,
        ..
    } = *clock;
    if !is_playing {
        return;
    }
    let serial = routing_scratch.block_serial;
    let Some(automation_tracks) = shared.automation_tracks.current() else {
        return;
    };
    // Past a render's stop beat every value holds where it was, a heard one too: the
    // tail must not step back to the base.
    if stop_offset == Some(0) {
        for auto_track in automation_tracks.iter() {
            let Some(target) = auto_track.target else {
                continue;
            };
            with_target(shared, tracks, target, |cell| {
                if let Some(heard) = cell.heard.at(serial.wrapping_sub(1)) {
                    cell.heard.stamp(cell.value, serial, heard);
                }
            });
        }
        return;
    }
    let RoutingScratch {
        automation_writes: writes,
        incoming_max_latency,
        sidechain_wait,
        ..
    } = routing_scratch;
    writes.clear();
    // A target's lanes (one per mode) are published side by side: try the last entry first.
    let mut last = 0;
    for auto_track in automation_tracks.iter() {
        let Some(target) = auto_track.target else {
            continue;
        };
        let found = if writes.get(last).is_some_and(|w| w.target == target) {
            Some(last)
        } else {
            writes.iter().position(|w| w.target == target)
        };
        let at = if let Some(at) = found {
            at
        } else {
            // A slot's parameter is read where its audio is in the song,
            // so a ramp lands with the sound it shapes.
            let late = slot_input_latency(
                shared,
                tracks,
                incoming_max_latency,
                sidechain_wait,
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
            writes.push(AutomationWrite::new(target, song_pos_beats as f32));
            writes.len() - 1
        };
        last = at;
        let write = &mut writes[at];
        match auto_track.mode {
            ClipMode::Absolute => {
                if let Some(value_percent) =
                    crate::automation::evaluate_lane(auto_track, write.beat)
                {
                    write.absolute += value_percent;
                    write.has_absolute = true;
                }
            }
            ClipMode::Add => {
                write.add += crate::automation::modes::evaluate_add(auto_track, write.beat)
            }
            ClipMode::Multiply => {
                write.product *= crate::automation::modes::evaluate_multiply(auto_track, write.beat)
            }
        }
    }
    for write in writes.iter() {
        with_target(shared, tracks, write.target, |cell| {
            deliver(&cell, write, serial)
        });
    }
}

/// Applies one target's accumulated lanes to its control: the Absolute part moves the knob
/// (unless the user holds it), the adjustments stamp the heard value.
#[inline(always)]
fn deliver(cell: &TargetCell, write: &AutomationWrite, serial: u64) {
    let TargetCell {
        value,
        range,
        user_controlled,
        override_epoch,
        ..
    } = *cell;
    let absolute = (write.has_absolute
        && !crate::effects::automation_overridden(user_controlled, override_epoch))
    .then(|| write.absolute.clamp(0.0, 100.0));
    if let Some(percent) = absolute {
        value.set(range.value_at_percent(percent));
    }
    // Neutral (the common case) is one compare; the heard-value work stays out of the
    // Absolute-only path's code.
    let product = crate::automation::modes::snap_factor(write.product);
    if product != 1.0 || write.add != 0.0 {
        stamp_adjusted(cell, absolute, product, write.add, serial);
    }
}

/// Stamps the heard value of a target an Add or Multiply lane moves this block.
#[inline(never)]
fn stamp_adjusted(cell: &TargetCell, absolute: Option<f32>, product: f32, add: f32, serial: u64) {
    let TargetCell {
        value,
        heard,
        range,
        ..
    } = *cell;
    // While the user holds the knob (the latch), the base is where it sits.
    let base = absolute.unwrap_or_else(|| range.percent_of_value(value.get()));
    let percent =
        crate::automation::modes::combine(f64::from(base), product, f64::from(add)) as f32;
    heard.stamp(
        value,
        serial,
        range.value_at_percent(percent.clamp(0.0, 100.0)),
    );
}

/// A target control's cells, borrowed for one write.
#[derive(Clone, Copy)]
struct TargetCell<'a> {
    value: &'a AtomicF32,
    heard: &'a HeardSlot,
    range: &'a crate::effects::ControlRange,
    /// The user's hold on the control (a drag, or a touch earlier in this pass), read only
    /// when an Absolute lane wants to write: `effects::automation_overridden`.
    user_controlled: &'a AtomicBool,
    override_epoch: &'a AtomicU64,
}

/// Runs `f` on the target's cells. Does nothing when the target is gone or its lock is busy
/// (the block skips it).
#[inline(always)]
fn with_target(
    shared: &EngineShared,
    tracks: &[Arc<TrackHandle>],
    target: crate::parameters::ParameterId,
    f: impl FnOnce(TargetCell),
) {
    // `ParameterId` has one variant, so this destructure is irrefutable.
    let crate::parameters::ParameterId::PluginParam(owner, index) = target;
    match owner {
        // The track's own knobs (`parameters::strip`).
        crate::parameters::ParameterOwner::TrackStrip(track_id) => {
            if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                let control = match index {
                    crate::parameters::strip::VOLUME => &handle.volume_control,
                    crate::parameters::strip::PAN => &handle.pan_control,
                    crate::parameters::strip::INPUT_GAIN => &handle.input_gain_control,
                    crate::parameters::strip::INPUT_PAN => &handle.input_pan_control,
                    _ => return,
                };
                f(TargetCell {
                    value: &control.value,
                    heard: &control.heard,
                    range: &control.range,
                    user_controlled: &control.user_controlled,
                    override_epoch: &control.override_epoch,
                });
            }
        }
        // The instrument slot is behind `dyn Instrument`, hence `param_cells()`.
        crate::parameters::ParameterOwner::Instrument(track_id) => {
            if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                if let Ok(guard) = handle.instrument.try_lock_audio() {
                    if let Some(cell) = guard
                        .as_ref()
                        .and_then(|inst| inst.param_cells().get(index))
                    {
                        f(TargetCell {
                            value: &cell.value,
                            heard: &cell.heard,
                            range: &cell.range,
                            user_controlled: &cell.user_controlled,
                            override_epoch: &cell.override_epoch,
                        });
                    }
                }
            }
        }
        // A track's insert slot.
        crate::parameters::ParameterOwner::TrackEffect(track_id, slot_id) => {
            if let Some(handle) = tracks.iter().find(|t| t.id() == track_id) {
                handle.with_audio_effect_slot(slot_id, |slot| {
                    if let Some(ctl) = slot.controls.get(index) {
                        f(TargetCell {
                            value: &ctl.value,
                            heard: &ctl.heard,
                            range: &ctl.range,
                            user_controlled: &ctl.user_controlled,
                            override_epoch: &ctl.override_epoch,
                        });
                    }
                });
            }
        }
        // A Master insert slot.
        crate::parameters::ParameterOwner::MasterEffect(slot_id) => {
            if let Ok(slots) = shared.master_effects.try_audio_slots() {
                if let Some(ctl) = slots
                    .iter()
                    .find(|s| s.id == slot_id)
                    .and_then(|slot| slot.controls.get(index))
                {
                    f(TargetCell {
                        value: &ctl.value,
                        heard: &ctl.heard,
                        range: &ctl.range,
                        user_controlled: &ctl.user_controlled,
                        override_epoch: &ctl.override_epoch,
                    });
                }
            }
        }
    }
}

/// How late the audio is at the input of the effect slot a parameter
/// belongs to (0 for anything that is not a slot): the track's instrument
/// and incoming paths, its sidechain wait, and the slots before it; on the
/// MIDI chain, the MIDI slots before it.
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
                // A MIDI-chain slot's notes are late by the slots before it only, as the
                // transport the stage hands it is.
                .or_else(|| tracks[i].midi_effects.latency_before_slot(slot_id, 0))
                .unwrap_or(0)
        }
        crate::parameters::ParameterOwner::MasterEffect(slot_id) => shared
            .master_effects
            .latency_before_slot(slot_id, master_path_latency)
            .unwrap_or(0),
        _ => 0,
    }
}

/// The clips' controller curves, sent to each track's instrument.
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
    // Controller curves: resolved to MIDI CC/pitch bend on the named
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
