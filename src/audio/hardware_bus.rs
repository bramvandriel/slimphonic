//! Hardware Buses in the callback: where an Audio Output Bus's sum leaves the mix (the
//! backend's extra-output buffers instead of Master) and how a MIDI Output Bus forwards the
//! notes of the tracks roped into it. Loops over preallocated buffers and `try_lock` reads only.

use super::*;
use crate::audio_backend::{frames_to_ns, ExtraOutputs};
use crate::midi::note_sender::NoteMessage;
use crate::note_log::{TapEvent, TapKind};

/// What one callback hands the hardware Buses beyond the stereo mix.
pub(super) struct HardwareBlock<'b> {
    /// The backend's zeroed buffers for the extra outputs.
    pub(super) extra_outputs: ExtraOutputs<'b>,
    /// When the callback's first frame is heard (`live_events::now_ns`'s clock): the base of
    /// every forwarded note's due time, so none is sent early.
    pub(super) heard_ns: u64,
    /// The block's first output frame on the frame clock a ping is planned in.
    pub(super) first_frame: u64,
}

impl HardwareBlock<'static> {
    /// No extra outputs, for the tests that do not read any.
    #[cfg(test)]
    pub(super) fn none() -> Self {
        Self {
            extra_outputs: ExtraOutputs::empty(),
            heard_ns: 0,
            first_frame: 0,
        }
    }
}

/// Adds the Bus output `out` (interleaved, post-fader) to the extra-output buffers of `hw`'s
/// slots. Stereo: left and right to their own slots; one slot: the mean of both. A slot the
/// backend does not carry, or a buffer of another length, hears nothing (the latter counted in
/// `lost`, `hardware_out_lost`).
pub(super) fn write_extra_outputs(
    hw: HardwareOut,
    out: &[f32],
    out_channels: usize,
    extra: &mut ExtraOutputs<'_>,
    lost: &AtomicU64,
) {
    let stereo_source = out_channels >= 2;
    let (left_weights, right_weights, mono_weights) = if stereo_source {
        ((1.0, 0.0), (0.0, 1.0), (0.5, 0.5))
    } else {
        ((1.0, 0.0), (1.0, 0.0), (1.0, 0.0))
    };
    let mut add = |slot: u32, (wl, wr): (f32, f32)| {
        let Some(samples) = extra.slot_mut(slot) else {
            return;
        };
        if samples.len() * out_channels != out.len() {
            DropoutCounters::add(lost, 1);
            return;
        }
        for (frame, sample) in out.chunks_exact(out_channels).zip(samples.iter_mut()) {
            let right = if stereo_source { frame[1] } else { 0.0 };
            *sample += frame[0] * wl + right * wr;
        }
    };
    match hw.slots {
        [Some(l), Some(r)] => {
            add(l, left_weights);
            add(r, right_weights);
        }
        [Some(only), None] | [None, Some(only)] => add(only, mono_weights),
        [None, None] => {}
    }
}

/// Writes the pings of `ping` that fall in this block (`frames` long): the click into the
/// slots of an Audio Output Bus, a note-on and a later note-off onto the queue of a MIDI one.
/// Stamps each ping it starts. Reads preallocated data only.
pub(super) fn play_ping(
    track: &TrackHandle,
    ping: &Ping,
    frames: usize,
    sample_rate: u32,
    hw: &mut HardwareBlock<'_>,
) {
    use crate::hardware_latency::{PingKind, NOTE_KEY, NOTE_MS, NOTE_VELOCITY, PING_COUNT};
    let first = hw.first_frame;
    let end = first + frames as u64;
    match ping.plan.kind {
        PingKind::Audio => {
            let Some(out) = track.hardware_out.current().and_then(|g| **g) else {
                return;
            };
            for i in 0..PING_COUNT {
                let at = ping.plan.at_frames[i];
                let lo = at.max(first);
                let hi = (at + ping.click.len() as u64).min(end);
                if lo >= hi {
                    continue;
                }
                let mut written = false;
                for slot in out.slots.iter().flatten() {
                    let Some(samples) = hw.extra_outputs.slot_mut(*slot) else {
                        continue;
                    };
                    written = true;
                    for frame in lo..hi {
                        if let Some(sample) = samples.get_mut((frame - first) as usize) {
                            *sample += ping.click[(frame - at) as usize];
                        }
                    }
                }
                // A ping that began before this block was written in part, and one no slot
                // had a buffer for was never sent: neither is stamped.
                if lo == at && written {
                    stamp_ping(
                        ping,
                        i,
                        at,
                        hw.heard_ns + frames_to_ns(at - first, sample_rate).max(0) as u64,
                    );
                }
            }
        }
        PingKind::Midi => {
            let Some(current) = track.midi_out.current() else {
                return;
            };
            let Some(target) = current.as_ref() else {
                return;
            };
            for i in 0..PING_COUNT {
                let at = ping.plan.at_frames[i];
                if at < first || at >= end || ping.started[i].load(Ordering::Relaxed) != 0 {
                    continue;
                }
                let due = hw.heard_ns + frames_to_ns(at - first, sample_rate).max(0) as u64;
                target.queue.push(
                    due,
                    NoteMessage::NoteOn {
                        channel: target.channel,
                        key: NOTE_KEY,
                        velocity: NOTE_VELOCITY,
                    },
                );
                target.queue.push(
                    due + NOTE_MS * 1_000_000,
                    NoteMessage::NoteOff {
                        channel: target.channel,
                        key: NOTE_KEY,
                        velocity: 64,
                    },
                );
                stamp_ping(ping, i, at, due);
            }
        }
    }
}

fn stamp_ping(ping: &Ping, i: usize, frame: u64, ns: u64) {
    if ping.started[i].load(Ordering::Relaxed) == 0 {
        ping.sent_ns[i].store(ns, Ordering::Relaxed);
        ping.started[i].store(frame + 1, Ordering::Release);
    }
}

/// Copies the notes of every track roped into MIDI Output Bus `i` that rendered before it
/// this block into `target`'s queue, on the Bus's channel. Expression events have no 3-byte
/// form and are dropped.
///
/// A note is due when the block frame of its song frame is heard: its offset less the source's
/// note lateness (the MIDI chains it went through, `TrackHandle::copy_note_log`), so a latent
/// chain's notes leave when its source's audio for them does, as they would without it. One
/// whose time already passed (a lateness past the output latency) the sender sends at once.
pub(super) fn forward_roped_notes(
    i: usize,
    ctx: &GraphCtx,
    target: &MidiOutTarget,
    scratch: &mut Vec<TapEvent>,
) {
    for &(src, _) in ctx.in_edges[i].iter() {
        if !is_forward_edge(ctx.pos, src, i) {
            continue;
        }
        let Some(late) =
            ctx.tracks[src].copy_note_log(ctx.block_serial, scratch, &ctx.shared.dropouts)
        else {
            continue;
        };
        for event in scratch.iter() {
            let Some(message) = note_message(event, target.channel) else {
                continue;
            };
            let frames = i64::from(event.offset_frames) - i64::from(late);
            let due = if frames >= 0 {
                ctx.heard_ns
                    .saturating_add(frames_to_ns(frames as u64, ctx.sample_rate).max(0) as u64)
            } else {
                ctx.heard_ns.saturating_sub(
                    frames_to_ns(frames.unsigned_abs(), ctx.sample_rate).max(0) as u64,
                )
            };
            target.queue.push(due, message);
        }
    }
}

/// The wire message for one logged event on `channel`, if it has one.
fn note_message(event: &TapEvent, channel: u8) -> Option<NoteMessage> {
    let seven_bit = |v: f32| v.round().clamp(0.0, 127.0) as u8;
    Some(match event.kind {
        TapKind::NoteOn => NoteMessage::NoteOn {
            channel,
            key: event.key,
            velocity: seven_bit(event.a),
        },
        TapKind::NoteOff => NoteMessage::NoteOff {
            channel,
            key: event.key,
            velocity: seven_bit(event.a),
        },
        TapKind::ControlChange => NoteMessage::ControlChange {
            channel,
            controller: event.key,
            value: seven_bit(event.a),
        },
        TapKind::PitchBend => NoteMessage::PitchBend {
            channel,
            value: event.a.round().clamp(0.0, 16383.0) as u16,
        },
        TapKind::Expression(_) => return None,
    })
}
