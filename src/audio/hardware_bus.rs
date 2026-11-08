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
}

impl HardwareBlock<'static> {
    /// No extra outputs, for the tests that do not read any.
    #[cfg(test)]
    pub(super) fn none() -> Self {
        Self {
            extra_outputs: ExtraOutputs::empty(),
            heard_ns: 0,
        }
    }
}

/// Adds the Bus output `out` (interleaved, post-fader) to the extra-output buffers of `hw`'s
/// slots. Stereo: left and right to their own slots; one slot: the mean of both. A slot the
/// backend does not carry, or a buffer of another length, hears nothing (the latter counted).
pub(super) fn write_extra_outputs(
    hw: HardwareOut,
    out: &[f32],
    out_channels: usize,
    extra: &mut ExtraOutputs<'_>,
    misses: &AtomicU64,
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
            DropoutCounters::add(misses, 1);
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

/// Copies the notes of every track roped into MIDI Output Bus `i` that rendered before it
/// this block into `target`'s queue, on the Bus's channel. Expression events have no 3-byte
/// form and are dropped.
pub(super) fn forward_roped_notes(
    i: usize,
    ctx: &GraphCtx,
    target: &MidiOutTarget,
    scratch: &mut Vec<TapEvent>,
) {
    for &(src, _) in ctx.in_edges[i].iter() {
        if ctx.pos[src] >= ctx.pos[i]
            || !ctx.tracks[src].copy_note_log(
                ctx.block_serial,
                scratch,
                &ctx.shared.dropouts.graph_buffer_miss,
            )
        {
            continue;
        }
        for event in scratch.iter() {
            let Some(message) = note_message(event, target.channel) else {
                continue;
            };
            let due = ctx.heard_ns.saturating_add(
                frames_to_ns(u64::from(event.offset_frames), ctx.sample_rate).max(0) as u64,
            );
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
