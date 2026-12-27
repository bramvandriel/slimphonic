//! The clip player: a Sample or Recording track's clips played by the engine itself.
//! `render_track` calls `play_block` before the track's live input. The GUI builds a
//! `ClipSchedule` from `clip_mix::resolve_track` and publishes it; this file only plays it.
//!
//! - A clip keeps its start beat and its length in beats at that beat's tempo beside the frames. When the
//!   installed tempo map is not the one the schedule was resolved with, the frames come from
//!   the installed map (`clip_mix::clip_frames`), so a tempo change is heard in the very
//!   next block. The source offset (the trim) and the fade lengths are fixed in frames until
//!   the republish.
//! - Per frame, the active clips are walked top-down: `w = g * R; R *= complement(g, r)`
//!   (`ResolvedClip::envelope_in`, `clip_mix::complement`). A block is split into runs in which no
//!   clip is in a fade, declick or the discontinuity ramp; such a run is a copy times a
//!   constant per clip, and a clip that sits in its body ends the walk (nothing below is
//!   heard). Only fade runs evaluate the curves.
//! - After a start, seek, loop wrap or tempo rescale the output ramps in over 3 ms: the
//!   state is two atomics on the `TrackHandle`, counted in frames, so a render and a
//!   playback give the same samples whatever the block size.
//! - A reversed clip reads its buffer's mirrored half (`AudioBuffer::played`), forward.
//! - A clip whose buffer or direction changed (`ScheduledClip::swap`) fades in over the same 3 ms, from
//!   silence or from the old buffer read at the same clip position, without touching the
//!   other clips: the progress is one packed atomic per schedule index in `PlayerState`.
//! - Nothing here allocates or locks: the active clips sit in a fixed array (the topmost
//!   `MAX_ACTIVE` win if a block somehow has more).

use super::wrap_split::for_each_run;
use super::AudioBuffer;
use crate::clip_mix::{clip_frames, ResolvedClip, MAX_CLIP_FRAMES};
use crate::tempo_map::SongClock;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

/// Length of the ramp after a discontinuity.
const RAMP_SECS: f64 = 0.003;
/// Clips that can sound in one block, topmost first.
const MAX_ACTIVE: usize = 64;
/// `PlayerState::next_song` when nothing was played just before.
const NONE: i64 = i64::MIN;

/// One clip of a schedule: what `clip_mix` resolved, and its decoded audio (`None` until
/// the decode lands, when the clip is silent).
#[derive(Clone)]
pub struct ScheduledClip {
    pub clip: ResolvedClip,
    pub buffer: Option<Arc<AudioBuffer>>,
    /// Plays the buffer's mirror; `clip`'s source offset then counts from the sample's end.
    pub reversed: bool,
    /// Set while the buffer, the direction or Normalize has just changed under a playing clip.
    pub swap: Option<Swap>,
}

impl ScheduledClip {
    /// Whether both read the same audio in the same direction: no swap between them.
    pub fn same_source(&self, other: &Self) -> bool {
        same_buffer(&self.buffer, &other.buffer) && self.reversed == other.reversed
    }
}

/// A buffer, direction or Normalize change: the clip fades from `from` (`None` is silence) to its buffer
/// when the player first meets this `serial`. Serials are never 0 and never reused.
#[derive(Clone)]
pub struct Swap {
    pub from: Option<Arc<AudioBuffer>>,
    pub from_reversed: bool,
    /// The old side's clip gain: Normalize may have changed it with the buffer or alone.
    pub from_gain: f32,
    /// Added to the clip's source offset where `from` is read: a change of direction also
    /// moves the trim, and the old side goes on where it was.
    pub from_shift: i64,
    pub serial: u32,
}

fn same_buffer(a: &Option<Arc<AudioBuffer>>, b: &Option<Arc<AudioBuffer>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

impl PartialEq for Swap {
    fn eq(&self, other: &Self) -> bool {
        self.serial == other.serial
            && same_buffer(&self.from, &other.from)
            && (self.from_reversed, self.from_shift) == (other.from_reversed, other.from_shift)
            && self.from_gain == other.from_gain
    }
}

impl PartialEq for ScheduledClip {
    fn eq(&self, other: &Self) -> bool {
        self.clip == other.clip && self.same_source(other) && self.swap == other.swap
    }
}

/// A track's clips in stacking order (later is on top), resolved by the tempo map of
/// `map_generation` for a device at `rate`. A schedule for another rate than the engine's
/// plays silence; one for another map than the installed one is resolved again from the clips'
/// beats on the audio thread, until the GUI republishes.
#[derive(Clone, PartialEq, Default)]
pub struct ClipSchedule {
    pub rate: u32,
    pub map_generation: u64,
    pub clips: Vec<ScheduledClip>,
}

/// The player's audio-thread-only memory between blocks.
pub(super) struct PlayerState {
    /// The song frame the next run is expected to start at, or `NONE`.
    next_song: AtomicI64,
    /// Frames played since the last discontinuity, saturating at the ramp length.
    ramp_done: AtomicU32,
    /// Per schedule index: the swap serial last met (high half) and the frames faded so far
    /// (low half). A clip at an index past `MAX_ACTIVE` takes its new buffer without a fade.
    swaps: [AtomicU64; MAX_ACTIVE],
}

impl PlayerState {
    pub(super) fn new() -> Self {
        Self {
            next_song: AtomicI64::new(NONE),
            ramp_done: AtomicU32::new(0),
            swaps: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    /// The player did not run this block (stopped, frozen, muted, no schedule): the next
    /// block it does is a start.
    pub(super) fn stand_down(&self) {
        self.next_song.store(NONE, Ordering::Relaxed);
    }
}

/// Where and when a block sits (the parts of `BlockClock` the player reads).
pub(super) struct BlockTiming<'a> {
    pub base: u64,
    pub loop_start: u64,
    pub wrap_at: Option<u32>,
    /// A render's stop falls this many frames into the block: silence from there on.
    pub stop_offset: Option<u32>,
    pub song: SongClock<'a>,
    /// Which publish of the GUI's the installed map is (`ClipSchedule::map_generation`).
    pub map_generation: u64,
    /// The playhead was moved by a map install: a discontinuity wherever it lands.
    pub rescaled: bool,
}

/// One clip sounding in the current run, at this block's tempo.
#[derive(Clone, Copy, Default)]
struct Active {
    index: usize,
    start: i64,
    len: i64,
    /// The clip's `source_offset_frames`, bounded like `start` and `len`.
    offset: i64,
    /// Frames of this clip's swap fade already played; `ramp_len` or more when it has none.
    fade_done: u32,
}

fn ramp_gain(done: u32, ramp_len: u32) -> f32 {
    0.5 - 0.5 * (std::f32::consts::PI * done as f32 / ramp_len as f32).cos()
}

/// Adds the schedule's clips for this block into `out` (`channels` interleaved; a mono
/// `out` gets the mid, channels past the second stay silent).
pub(super) fn play_block(
    schedule: &ClipSchedule,
    sample_rate: u32,
    state: &PlayerState,
    timing: &BlockTiming<'_>,
    out: &mut [f32],
    channels: usize,
) {
    if channels == 0 || schedule.rate != sample_rate || schedule.clips.is_empty() {
        state.stand_down();
        return;
    }
    let frames = out.len() / channels;
    let play_frames = timing
        .stop_offset
        .map_or(frames, |s| (s as usize).min(frames));
    let ramp_len = ((RAMP_SECS * timing.song.sample_rate()).round() as u32).max(1);
    let mut next_song = state.next_song.load(Ordering::Relaxed);
    let mut ramp_done = state.ramp_done.load(Ordering::Relaxed);
    let mut first = true;
    for_each_run(
        timing.base,
        timing.loop_start,
        timing.wrap_at,
        play_frames,
        |from, offset, n| {
            if next_song != from as i64 || (first && timing.rescaled) {
                ramp_done = 0;
            }
            first = false;
            play_run(
                schedule,
                timing,
                from as i64,
                &mut out[offset * channels..(offset + n) * channels],
                channels,
                &mut ramp_done,
                ramp_len,
                state,
            );
            next_song = from as i64 + n as i64;
        },
    );
    // A render's stop ends the song for this track.
    if play_frames < frames || play_frames == 0 {
        next_song = NONE;
    }
    state.next_song.store(next_song, Ordering::Relaxed);
    state.ramp_done.store(ramp_done, Ordering::Relaxed);
}

/// Frames per block of an offline render.
const RENDER_BLOCK: usize = 512;

/// How `render_clips` begins its span.
#[derive(Clone, Copy)]
pub(crate) enum Start {
    Ramped,
    Steady,
}

/// The schedule's clips as the lane plays them over `frames` song frames from `from_frame`
/// (interleaved stereo, `frames * 2` samples), through `play_block` itself. The fresh player
/// ramps in over 3 ms: `Start::Ramped` begins the span with that ramp (a start in the middle of
/// a clip, as Listen does); `Start::Steady` starts the pass one ramp length before the span and
/// drops those frames, so the span is the steady lane (a span starting within a ramp of the song's
/// start begins at frame 0, where playback from the start ramps the same way). No loop wrap, no
/// stop. A held `swap` would play its crossfade, so callers pass a schedule without any.
pub(crate) fn render_clips(
    schedule: &ClipSchedule,
    map: &crate::tempo_map::TempoMap,
    rate: u32,
    from_frame: i64,
    frames: usize,
    start_as: Start,
) -> Vec<f32> {
    debug_assert_eq!(schedule.rate, rate);
    let song = SongClock::new(map, f64::from(rate));
    let ramp_len = ((RAMP_SECS * f64::from(rate)).round() as i64).max(1);
    let from = from_frame.max(0);
    let start = match start_as {
        Start::Ramped => from,
        Start::Steady => (from - ramp_len).max(0),
    };
    let skip = (from - start) as usize * 2;
    let total = (from - start) as usize + frames;
    let state = PlayerState::new();
    let mut out = vec![0.0f32; total * 2];
    for (k, block) in out.chunks_mut(RENDER_BLOCK * 2).enumerate() {
        let timing = BlockTiming {
            base: (start as usize + k * RENDER_BLOCK) as u64,
            loop_start: 0,
            wrap_at: None,
            stop_offset: None,
            song,
            map_generation: schedule.map_generation,
            rescaled: false,
        };
        play_block(schedule, rate, &state, &timing, block, 2);
    }
    out.drain(..skip);
    out
}

#[allow(clippy::too_many_arguments)]
/// One run of consecutive song frames from `from`, `out.len() / channels` of them.
fn play_run(
    schedule: &ClipSchedule,
    timing: &BlockTiming<'_>,
    from: i64,
    out: &mut [f32],
    channels: usize,
    ramp_done: &mut u32,
    ramp_len: u32,
    state: &PlayerState,
) {
    let frames = (out.len() / channels) as i64;
    let to = from + frames;
    let at_resolved_map = timing.map_generation == schedule.map_generation;
    // Resolved again from the clips' start beats and seconds lengths (`clip_frames`, as the
    // GUI resolves), the beat window only a prefilter: a superset of the clips that start
    // before the run ends, by two frames. The overlap test stays in frames.
    let window_to = timing.song.beat_at_frame((to + 2) as f64);

    // The topmost clips that overlap the run, top-down.
    let mut active = [Active::default(); MAX_ACTIVE];
    let mut count = 0;
    for (index, scheduled) in schedule.clips.iter().enumerate().rev() {
        if count == MAX_ACTIVE {
            break;
        }
        let clip = &scheduled.clip;
        // Bounded once here, so no sum below can reach i64's edge (a hand-edited project
        // can put any frame count into a schedule); in-range values pass untouched.
        let (start, len) = if at_resolved_map {
            (clip.start_frame, clip.len_frames)
        } else {
            // A clip's end is not known in this map's beats (its length is fixed in seconds),
            // so only a start past the run rules a clip out here.
            if clip.anchor_beat >= window_to {
                continue;
            }
            clip_frames(&timing.song, clip.anchor_beat, clip.span_beats)
        };
        let start = start.clamp(-MAX_CLIP_FRAMES, MAX_CLIP_FRAMES);
        let len = len.clamp(0, MAX_CLIP_FRAMES);
        let offset = clip.source_offset_frames.clamp(0, MAX_CLIP_FRAMES);
        // A clip still decoding is silent but covers, as it will once it plays.
        if start < to && start + len > from && len > 0 {
            let fade_done = match (&scheduled.swap, state.swaps.get(index)) {
                (Some(swap), Some(slot)) => {
                    let stored = slot.load(Ordering::Relaxed);
                    if (stored >> 32) as u32 == swap.serial {
                        stored as u32
                    } else {
                        slot.store(u64::from(swap.serial) << 32, Ordering::Relaxed);
                        0
                    }
                }
                _ => ramp_len,
            };
            active[count] = Active {
                index,
                start,
                len,
                offset,
                fade_done,
            };
            count += 1;
        }
    }
    let active = &mut active[..count];

    let mut pos = from;
    while pos < to {
        // The next frame at which something changes, and whether any clip is in a fade
        // or the discontinuity ramp over [pos, next).
        let mut next = to;
        let mut shaped = false;
        if *ramp_done < ramp_len {
            shaped = true;
            next = next.min(pos + i64::from(ramp_len - *ramp_done));
        }
        for a in active.iter() {
            let clip = &schedule.clips[a.index].clip;
            let rel = pos - a.start;
            if rel < 0 {
                next = next.min(a.start);
            } else if rel < a.len {
                if a.fade_done < ramp_len {
                    shaped = true;
                    next = next.min(pos + i64::from(ramp_len - a.fade_done));
                }
                let edge_in = clip.fade_in_frames.max(clip.declick_frames);
                let edge_out = clip.fade_out_frames.max(clip.declick_frames);
                let tail = a.len - edge_out + 1;
                if rel < edge_in {
                    shaped = true;
                    next = next.min(a.start + edge_in);
                } else if rel >= tail {
                    shaped = true;
                    next = next.min(a.start + a.len);
                } else {
                    next = next.min(a.start + tail.min(a.len));
                }
            }
        }
        let run = (next - pos) as usize;
        let dst = ((pos - from) as usize) * channels;
        let dst_end = dst + run * channels;
        if shaped {
            for f in 0..run {
                let song = pos + f as i64;
                let ramp = if *ramp_done < ramp_len {
                    let r = ramp_gain(*ramp_done, ramp_len);
                    *ramp_done += 1;
                    r
                } else {
                    1.0
                };
                let mut remaining = ramp;
                for a in active.iter() {
                    let scheduled = &schedule.clips[a.index];
                    let rel = song - a.start;
                    if rel < 0 || rel >= a.len {
                        continue;
                    }
                    let g = scheduled.clip.envelope_in(rel, a.len);
                    let weight = g * remaining * scheduled.clip.gain;
                    let frame_out = &mut out[dst + f * channels..dst + (f + 1) * channels];
                    let new = (&scheduled.buffer, scheduled.reversed);
                    let src = a.offset + rel;
                    match &scheduled.swap {
                        Some(swap) if a.fade_done < ramp_len => {
                            let fade = ramp_gain(a.fade_done, ramp_len);
                            let old = (&swap.from, swap.from_reversed);
                            add_frame(new, src, weight * fade, frame_out);
                            let was = g * remaining * swap.from_gain;
                            add_frame(old, src + swap.from_shift, was * (1.0 - fade), frame_out);
                        }
                        _ => add_frame(new, src, weight, frame_out),
                    }
                    remaining *= scheduled.clip.complement_in(g, rel);
                    if remaining <= 0.0 {
                        break;
                    }
                }
                // Every swapping clip in its span advances, heard or buried under another.
                for a in active.iter_mut() {
                    let rel = song - a.start;
                    if rel >= 0 && rel < a.len && a.fade_done < ramp_len {
                        a.fade_done += 1;
                    }
                }
            }
        } else {
            let mut remaining = 1.0f32;
            for a in active.iter() {
                let scheduled = &schedule.clips[a.index];
                let rel = pos - a.start;
                if rel < 0 || rel >= a.len {
                    continue;
                }
                let g = scheduled.clip.envelope_in(rel, a.len);
                add_run(
                    scheduled,
                    a.offset + rel,
                    g * remaining * scheduled.clip.gain,
                    &mut out[dst..dst_end],
                    channels,
                );
                remaining *= scheduled.clip.complement_in(g, rel);
                if remaining <= 0.0 {
                    break;
                }
            }
        }
        pos = next;
    }
    for a in active.iter() {
        let scheduled = &schedule.clips[a.index];
        if let (Some(swap), Some(slot)) = (&scheduled.swap, state.swaps.get(a.index)) {
            slot.store(
                u64::from(swap.serial) << 32 | u64::from(a.fade_done),
                Ordering::Relaxed,
            );
        }
    }
}

/// Adds frame `src` of the clip's source (its buffer, reversed or not), times `weight`, to one
/// output frame.
#[inline]
fn add_frame(
    (buffer, reversed): (&Option<Arc<AudioBuffer>>, bool),
    src: i64,
    weight: f32,
    out: &mut [f32],
) {
    let Some(buffer) = buffer else {
        return;
    };
    let samples = buffer.played(reversed);
    if src < 0 || src as usize >= samples.len() / 2 {
        return;
    }
    let (l, r) = (samples[src as usize * 2], samples[src as usize * 2 + 1]);
    if out.len() == 1 {
        out[0] += (l + r) * 0.5 * weight;
    } else {
        out[0] += l * weight;
        out[1] += r * weight;
    }
}

/// Adds the clip's source from frame `first` on, times a constant `weight`, over `out`.
fn add_run(scheduled: &ScheduledClip, first: i64, weight: f32, out: &mut [f32], channels: usize) {
    if weight == 0.0 {
        return;
    }
    let Some(buffer) = &scheduled.buffer else {
        return;
    };
    let samples = buffer.played(scheduled.reversed);
    let available = (samples.len() / 2) as i64;
    let frames = (out.len() / channels) as i64;
    // The part of the run the source covers.
    let lo = (-first).clamp(0, frames);
    let hi = (available - first).clamp(lo, frames);
    for f in lo..hi {
        let src = ((first + f) * 2) as usize;
        let dst = f as usize * channels;
        let (l, r) = (samples[src], samples[src + 1]);
        if channels == 1 {
            out[dst] += (l + r) * 0.5 * weight;
        } else {
            out[dst] += l * weight;
            out[dst + 1] += r * weight;
        }
    }
}
