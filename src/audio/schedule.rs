//! Placed notes as the audio thread sees them, and the per-block note
//! scheduling `mix_callback` runs over them.

use super::*;
use crate::tempo_map::SongClock;

mod placed_notes;
pub use placed_notes::*;

/// A piano-roll note as the audio thread sees it (absolute song beats).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedMidiNote {
    pub note: u8,
    pub start_beat: f32,
    pub length_beats: f32,
    pub velocity: u8,
    /// The note-off's velocity, 0..=127.
    pub release_velocity: u8,
    /// The note's expressions, as plain `Copy` values so the audio thread
    /// reads them without allocating.
    pub expressions: crate::midi_clip::ExpressionValues,
    /// Plays around the track's MIDI effects, straight to the instrument (its clip's
    /// "MIDI effects" box is off): its note-on, expressions and note-off are flagged
    /// `TapEvent::BYPASS`.
    pub bypass: bool,
}

/// A placed note or clip's span in song beats, for `SortedNotes`.
pub trait NoteSpan {
    fn start_beat(&self) -> f32;
    fn length_beats(&self) -> f32;
    /// In `f64`, as `schedule_segment` computes the note-off sample.
    fn end_beat(&self) -> f64 {
        self.start_beat() as f64 + self.length_beats() as f64
    }
}

impl NoteSpan for PlacedMidiNote {
    fn start_beat(&self) -> f32 {
        self.start_beat
    }
    fn length_beats(&self) -> f32 {
        self.length_beats
    }
}

/// A track's placed notes as published to the audio thread: sorted by
/// start (stable, so notes starting together keep the GUI's order), plus
/// each prefix's latest end, so a block binary-searches the few notes that
/// can start or still sound in it (`in_segment`) instead of scanning the
/// whole song. Built on the GUI thread.
#[derive(Clone, Debug, PartialEq)]
pub struct SortedNotes<N> {
    pub(super) notes: Vec<N>,
    /// `max_end_beats[i]`: the latest `end_beat` among `notes[..=i]`.
    pub(super) max_end_beats: Vec<f64>,
    /// Each note's end second under the last non-flat map a chase read it with.
    end_secs: EndSecsCache,
}

/// A note's end second through the tempo map, remembered per note: a loop wrap re-chases every
/// held note, and a map lookup costs far more than the read. Filled by the audio thread as it
/// computes (the slots are preallocated by the GUI, so nothing allocates there), keyed by
/// `TempoMap::cache_key` so a new map or publish misses and recomputes. One thread at a time
/// renders a track, so a slot is never written twice at once. Not part of a `SortedNotes`'
/// identity: a clone starts empty and every cache is equal.
#[derive(Debug, Default)]
struct EndSecsCache(Vec<[AtomicU64; 2]>);

impl EndSecsCache {
    fn with_len(len: usize) -> Self {
        Self(
            (0..len)
                .map(|_| [AtomicU64::new(0), AtomicU64::new(0)])
                .collect(),
        )
    }
}

impl Clone for EndSecsCache {
    fn clone(&self) -> Self {
        Self::with_len(self.0.len())
    }
}

impl PartialEq for EndSecsCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl<N: NoteSpan> SortedNotes<N> {
    pub fn new(mut notes: Vec<N>) -> Self {
        notes.sort_by(|a, b| a.start_beat().total_cmp(&b.start_beat()));
        let mut latest = f64::NEG_INFINITY;
        let max_end_beats = notes
            .iter()
            .map(|n| {
                latest = latest.max(n.end_beat());
                latest
            })
            .collect();
        let end_secs = EndSecsCache::with_len(notes.len());
        Self {
            notes,
            max_end_beats,
            end_secs,
        }
    }

    /// The song second of note `idx`'s end beat `end_beat`, the map's own answer bit for bit:
    /// from the cache when this map filled it, else computed (and kept, on a non-flat map).
    #[inline]
    pub(super) fn end_secs_of(&self, idx: usize, end_beat: f64, song: &SongClock) -> f64 {
        let key = song.map().cache_key();
        let Some(slot) = self.end_secs.0.get(idx).filter(|_| key != 0) else {
            return song.seconds_at(end_beat);
        };
        if slot[0].load(Ordering::Acquire) == key {
            return f64::from_bits(slot[1].load(Ordering::Relaxed));
        }
        let secs = song.seconds_at(end_beat);
        slot[0].store(0, Ordering::Relaxed);
        slot[1].store(secs.to_bits(), Ordering::Relaxed);
        slot[0].store(key, Ordering::Release);
        secs
    }

    #[cfg(test)]
    pub fn notes(&self) -> &[N] {
        &self.notes
    }

    /// A slice holding every note that can start in `[seg_start, seg_end)`
    /// or still sound at `seg_start` (samples, by `song`), plus some
    /// that do neither, which the caller's own checks skip. The bounds are
    /// a superset of the rounded positions the caller tests with
    /// (`time.rs`): a note before the slice ends before `seg_start` (it neither
    /// starts in the segment nor spans it), and one after it starts at or past
    /// `seg_end`.
    #[cfg(test)]
    pub(super) fn in_segment(&self, seg_start: i64, seg_end: i64, song: &SongClock) -> &[N] {
        let range = self.segment_range(seg_start, seg_end, song);
        self.notes.get(range).unwrap_or(&[])
    }

    /// `in_segment` as indices into the sorted notes (empty when inverted). The bounds are
    /// searched in beats, from the two frames a margin outside the segment: two lookups of the
    /// map, not one per probe.
    pub(super) fn segment_range(
        &self,
        seg_start: i64,
        seg_end: i64,
        song: &SongClock,
    ) -> std::ops::Range<usize> {
        let (before, after) = segment_beats(seg_start, seg_end, song);
        let lo = self.max_end_beats.partition_point(|&end| end < before);
        // A NaN start is not past the segment: the caller's exact test decides.
        let hi = self.notes.partition_point(|n| {
            let past = n.start_beat() as f64 >= after;
            !past
        });
        lo..hi
    }
}

/// The beats a segment `[seg_start, seg_end)` reaches, two frames wider each way: a note that
/// ends before the first or starts at or after the second does not sound in the segment
/// (a rounded frame is within half a frame of the exact one).
fn segment_beats(seg_start: i64, seg_end: i64, song: &SongClock) -> (f64, f64) {
    (
        song.beat_at_frame((seg_start - 2) as f64),
        song.beat_at_frame((seg_end + 2) as f64),
    )
}

/// Where an absolute sample index lands inside the current block, for
/// `Instrument::note_on_at`/`note_off_at` — an overdue event (a note-off
/// whose deadline a tempo change moved behind this block) lands on
/// frame 0, one past the end on the last frame.
pub(super) fn block_offset(sample: i64, block_start: i64, frame_count: usize) -> u32 {
    (sample - block_start).clamp(0, frame_count as i64 - 1) as u32
}

/// A note-off `schedule_segment` delivers before its onsets: pitch,
/// release velocity, block offset and the ending note's own bypass bit.
pub(super) type QueuedOff = (u8, u8, u32, bool);

/// Queues an onset for `mix_callback`'s deferred note emission and
/// books its note-off deadline. If an earlier note on the same pitch is
/// still sounding, its own note-off is queued first, no later than this
/// onset's offset, so the plugin sees off-then-on (a re-attack); it takes
/// the earlier note's bypass bit, read before this onset books its own.
/// The key's deadline is this note's own end: the newest note owns the key.
///
/// With either list at its reserved capacity the onset is refused, `false`, for the caller to
/// count: nothing is booked for it, so no note-on goes out without its note-off and a still
/// sounding earlier note keeps its own deadline. A clip note refused here may still be chased in
/// a later block, a block late, and is then counted again.
///
/// Offs are queued only with an onset and both lists have the same reserve, so `note_offs` never
/// fills before `note_ons` does: the onset list's capacity is the only check.
#[allow(clippy::too_many_arguments)]
pub(super) fn queue_onset(
    track: &TrackHandle,
    note_offs: &mut Vec<QueuedOff>,
    note_ons: &mut Vec<Onset>,
    onset: Onset,
    release_velocity: u8,
    end_sample: i64,
    end_beat: f64,
    segment: &Segment,
) -> bool {
    let pitch = onset.pitch;
    let prior_due = track.scheduled_note_off_sample(pitch);
    let needs_off = prior_due < i64::MAX;
    if note_ons.len() == note_ons.capacity() {
        return false;
    }
    if needs_off {
        note_offs.push((
            pitch,
            track.scheduled_release_velocity(pitch),
            segment.offset_of(prior_due).min(onset.offset),
            track.scheduled_bypass(pitch),
        ));
    }
    track.mark_note_on(pitch);
    track.schedule_note_off(pitch, end_sample, end_beat, release_velocity, onset.bypass);
    note_ons.push(onset);
    true
}

/// Where a dark key whose clip note started before `segment` restarts in it, as a block
/// offset; `None` for no restart in this segment. A key a clip note books went dark by the
/// producer's hand when a live key was released: the restart waits for that off to reach the
/// instrument (`TrackHandle::live_off_frame`, this block's drain) and lands on its frame, after
/// it. An unbooked dark key (a clip note chased after a seek or a wrap) restarts at the
/// segment's first frame, or at the later frame of a live off recorded in this block.
fn restart_frame(track: &TrackHandle, pitch: u8, segment: &Segment) -> Option<u32> {
    let end = segment.offset_base + segment.len as u32;
    match (track.own_note_holds(pitch), track.live_off_frame(pitch)) {
        (true, None) => None,
        (_, Some(off)) if off >= end => None,
        (_, off) => Some(off.map_or(segment.offset_base, |o| o.max(segment.offset_base))),
    }
}

/// One note-on found by a block's scan, with the expressions that follow
/// it. Plain `Copy` data, so queueing it never allocates.
#[derive(Clone, Copy)]
pub(super) struct Onset {
    pub(super) pitch: u8,
    pub(super) velocity: u8,
    pub(super) offset: u32,
    pub(super) expressions: crate::midi_clip::ExpressionValues,
    /// `PlacedMidiNote::bypass`.
    pub(super) bypass: bool,
}

/// One block's clip-note scheduling for one track, sample-accurate.
///
/// Without a wrap it is one segment, `[base, base + frames)`. With a loop
/// wrap at offset `w` (`wrap_at`, see `loop_wrap_offset`) it is:
/// 1. the segment up to the loop end, `[base, base + w)`, skipped when
///    `w == 0`;
/// 2. every note still sounding from clip playback (a scheduled deadline)
///    cut at `w`. Live keys have no deadline, so a held key keeps sounding
///    across the wrap;
/// 3. the segment from the loop start, `[loop_start, loop_start + frames -
///    w)`, delivered at offsets `w..`, with catch-up onsets: a note or
///    sample clip that started before the range start and still sounds at
///    it is chased on every pass (from its offset, for a sample clip).
///
/// With `rechase` (a seek, or a new sample under the track's Sampler),
/// every clip note still sounding ends at frame 0 first, so the catch-up
/// onset restarts whatever the playhead is now inside: from the new
/// position, on the new sample.
///
/// With `stop_offset` (a render's stop beat in or before this block,
/// `render::stop_offset`; a render never wraps) only `[base, base + s)` is
/// scheduled and every clip note still sounding ends at `s`, so a note held
/// across the range end gets its note-off on the end frame.
#[allow(clippy::too_many_arguments)]
pub(super) fn schedule_block(
    track: &TrackHandle,
    instrument: &mut dyn Instrument,
    note_offs: &mut Vec<QueuedOff>,
    note_ons: &mut Vec<Onset>,
    base: i64,
    frames: usize,
    wrap_at: Option<u32>,
    loop_start: i64,
    rechase: bool,
    stop_offset: Option<u32>,
    song: &SongClock,
) -> u32 {
    let mut dropped = 0;
    if rechase {
        end_scheduled_notes(track, instrument, 0);
    }
    if let Some(s) = stop_offset {
        let s_frames = (s as usize).min(frames);
        if s_frames > 0 {
            dropped += schedule_segment(
                track, instrument, note_offs, note_ons, base, s_frames, 0, true, song,
            );
            sweep_note_offs(track, instrument, base, s_frames, 0);
        }
        end_scheduled_notes(track, instrument, s);
        track.clear_live_offs();
        return dropped;
    }
    let Some(w) = wrap_at else {
        dropped += schedule_segment(
            track, instrument, note_offs, note_ons, base, frames, 0, true, song,
        );
        sweep_note_offs(track, instrument, base, frames, 0);
        track.clear_live_offs();
        return dropped;
    };
    let w_frames = w as usize;
    if w_frames > 0 {
        dropped += schedule_segment(
            track, instrument, note_offs, note_ons, base, w_frames, 0, true, song,
        );
        sweep_note_offs(track, instrument, base, w_frames, 0);
    }
    end_scheduled_notes(track, instrument, w);
    let rest = frames - w_frames;
    if rest > 0 {
        dropped += schedule_segment(
            track, instrument, note_offs, note_ons, loop_start, rest, w, true, song,
        );
        sweep_note_offs(track, instrument, loop_start, rest, w);
    }
    track.clear_live_offs();
    dropped
}

/// Ends, at block offset `offset`, every note sounding from clip playback
/// (a scheduled deadline). Live keys have none, so a held key keeps
/// sounding.
fn end_scheduled_notes(track: &TrackHandle, instrument: &mut dyn Instrument, offset: u32) {
    for pitch in 0u8..128 {
        if track.scheduled_note_off_sample(pitch) < i64::MAX {
            let release = track.scheduled_release_velocity(pitch);
            note_log::send_bypassing(instrument, track.scheduled_bypass(pitch), |i| {
                i.note_off_at(pitch, release, 0, offset, false)
            });
            track.mark_note_off(pitch);
            track.clear_scheduled_note_off(pitch);
        }
    }
}

/// Onsets of the track's clip notes (MIDI and sample clips) that fall in
/// the song-time segment `[seg_start, seg_start + seg_len)`, delivered at
/// `offset_base + (onset - seg_start)` in the block. With `allow_catch_up`,
/// a note whose start already passed without firing (playback started or
/// jumped past it, or a tempo change moved it) fires at the segment's
/// first frame. `seg_len` must be at least 1. Returns the onsets refused for a full scratch
/// (`queue_onset`), for `midi_events_dropped`.
///
/// Onsets and their paired note-offs are collected first, then delivered
/// offs before ons: a pitch still sounding from an earlier note gets that
/// note's own note-off no later than the new onset. `sweep_note_offs` runs
/// *after* this, so a note ending in this segment isn't first marked
/// inactive and then re-fired as a catch-up onset.
#[allow(clippy::too_many_arguments)]
pub(super) fn schedule_segment(
    track: &TrackHandle,
    instrument: &mut dyn Instrument,
    note_offs: &mut Vec<QueuedOff>,
    note_ons: &mut Vec<Onset>,
    seg_start: i64,
    seg_len: usize,
    offset_base: u32,
    allow_catch_up: bool,
    song: &SongClock,
) -> u32 {
    let mut dropped = 0;
    let seg_end = seg_start + seg_len as i64;
    let segment = Segment {
        start: seg_start,
        len: seg_len,
        offset_base,
    };
    note_offs.clear();
    note_ons.clear();

    let placed = track.midi_notes.current();
    if let Some(placed) = placed.as_deref() {
        let notes = &placed.notes;
        let (before, _) = segment_beats(seg_start, seg_end, song);
        for idx in notes.segment_range(seg_start, seg_end, song) {
            let note = &notes.notes[idx];
            // Frames are worked out only for what needs them. A start two frames before the
            // segment is before it whatever the rounding (a NaN start is not: the exact test
            // decides), and a note already sounding is not chased.
            let start_beat = f64::from(note.start_beat);
            let well_before = start_beat < before;
            let start_sample = (!well_before).then(|| song.frame_at_beat(start_beat));
            let ordinary_onset = start_sample.is_some_and(|s| s >= seg_start && s < seg_end);
            // A chase needs a dark key, which a live off may have darkened while a clip note
            // still books it: the note restarts behind that off, on the off's own frame.
            let before_segment = allow_catch_up && start_sample.is_none_or(|s| s < seg_start);
            let restart = if before_segment && !track.is_note_active(note.note) {
                restart_frame(track, note.note, &segment)
            } else {
                None
            };
            let chase = restart.is_some();
            if !ordinary_onset && !chase {
                continue;
            }
            let end_beat = start_beat + note.length_beats as f64;
            let end_sample = song.frame_at_secs(notes.end_secs_of(idx, end_beat, song));
            // A note that ends at or before its restart (the live off in the block of its own
            // end) is not restarted: its sweep off would come first and the on would stick.
            let catch_up_onset = restart.is_some_and(|at| {
                end_sample >= seg_end
                    || (end_sample > seg_start && segment.offset_of(end_sample) > at)
            });
            if ordinary_onset || catch_up_onset {
                let mut expressions = note.expressions;
                if !ordinary_onset {
                    // Chase: a note joined mid-slide starts at the curve's value
                    // here, not at its first point.
                    let here = seg_start + i64::from(restart.unwrap_or(offset_base) - offset_base);
                    let kinds = crate::midi_clip::NoteExpressionKind::CURVED;
                    for (slot, kind) in kinds.iter().enumerate() {
                        if let Some(v) = placed.value_at_sample(idx, slot, here, song) {
                            set_start_value(&mut expressions, *kind, v);
                        }
                    }
                }
                let offset = if let (true, Some(start_sample)) = (ordinary_onset, start_sample) {
                    // A live key released after this onset in the block would end the note
                    // (one voice per key): it starts behind that off, if it outlasts it.
                    let at = segment.offset_of(start_sample);
                    match track.live_off_frame(note.note) {
                        Some(off)
                            if off > at
                                && off < offset_base + seg_len as u32
                                && (end_sample >= seg_end
                                    || segment.offset_of(end_sample) > off) =>
                        {
                            off
                        }
                        _ => at,
                    }
                } else {
                    restart.unwrap_or(offset_base)
                };
                dropped += u32::from(!queue_onset(
                    track,
                    note_offs,
                    note_ons,
                    Onset {
                        pitch: note.note,
                        velocity: note.velocity,
                        offset,
                        expressions,
                        bypass: note.bypass,
                    },
                    note.release_velocity,
                    end_sample,
                    end_beat,
                    &segment,
                ));
            }
        }
    }
    for &(pitch, release, offset, bypass) in note_offs.iter() {
        note_log::send_bypassing(instrument, bypass, |i| {
            i.note_off_at(pitch, release, 0, offset, false)
        });
    }
    let mut points = PointStream {
        placed: placed.as_deref().map(|p| &**p),
        next: 0,
        order: placed
            .as_deref()
            .map_or(&[][..], |p| p.points_in(seg_start, seg_end, song)),
        segment: &segment,
        song,
    };
    for on in note_ons.iter() {
        points.send_before(track, instrument, Some(on.offset));
        note_log::send_bypassing(instrument, on.bypass, |i| {
            i.note_on_at(on.pitch, on.velocity, 0, on.offset, false);
            // Right behind the note-on, at its frame: the plugin applies them
            // to the voice that note-on starts.
            on.expressions.for_each(|kind, value| {
                i.note_expression_at(on.pitch, 0, -1, kind, value, on.offset, false)
            });
        });
    }
    points.send_before(track, instrument, None);
    dropped
}

/// A segment's mid-note expression points, in offset order, merged with its
/// note-ons: a point at a note-on's frame goes right after that note-on.
struct PointStream<'a> {
    placed: Option<&'a PlacedNotes>,
    /// `PlacedNotes::order` entries inside the segment.
    order: &'a [u32],
    next: usize,
    segment: &'a Segment,
    song: &'a SongClock<'a>,
}

impl PointStream<'_> {
    /// Sends the points before frame `before` (all left, for `None`). A point is sent only
    /// while a clip note holds its pitch: published notes never overlap on a key
    /// (`cut_same_key_overlaps`), so that note is the point's own (a live key that suppressed a
    /// catch-up, a wrap or a stop took it otherwise).
    fn send_before(
        &mut self,
        track: &TrackHandle,
        instrument: &mut dyn Instrument,
        before: Option<u32>,
    ) {
        let Some(placed) = self.placed else {
            return;
        };
        while let Some(&i) = self.order.get(self.next) {
            let point = &placed.points[i as usize];
            let offset = self.segment.offset_of(self.song.frame_at_beat(point.beat));
            if before.is_some_and(|b| offset >= b) {
                break;
            }
            self.next += 1;
            let Some(note) = placed.notes.notes.get(point.note_idx as usize) else {
                continue;
            };
            if track.own_note_holds(note.note) {
                // The voice is this note's, so the pitch's bypass bit is too.
                note_log::send_bypassing(instrument, track.scheduled_bypass(note.note), |i| {
                    i.note_expression_at(note.note, 0, -1, point.kind, point.value, offset, false)
                });
            }
        }
    }
}

/// Note-off sweep over one segment (see `schedule_segment`): every pitch
/// whose scheduled deadline falls inside (or, after a tempo change,
/// before) it. Deadlines are frozen at onset time
/// (`TrackHandle::scheduled_off_sample`), so a tempo change can't move one
/// behind the playhead and leave the note stuck on.
pub(super) fn sweep_note_offs(
    track: &TrackHandle,
    instrument: &mut dyn Instrument,
    seg_start: i64,
    seg_len: usize,
    offset_base: u32,
) {
    let segment = Segment {
        start: seg_start,
        len: seg_len,
        offset_base,
    };
    let seg_end = seg_start + seg_len as i64;
    for pitch in 0u8..128 {
        let due_at = track.scheduled_note_off_sample(pitch);
        if due_at < i64::MAX && due_at < seg_end {
            let release = track.scheduled_release_velocity(pitch);
            let bypass = track.scheduled_bypass(pitch);
            track.mark_note_off(pitch);
            track.clear_scheduled_note_off(pitch);
            note_log::send_bypassing(instrument, bypass, |i| {
                i.note_off_at(pitch, release, 0, segment.offset_of(due_at), false)
            });
        }
    }
}

/// A stretch of song time `[start, start + len)` delivered at block offsets
/// `offset_base..offset_base + len`.
pub(super) struct Segment {
    pub(super) start: i64,
    pub(super) len: usize,
    pub(super) offset_base: u32,
}

impl Segment {
    /// Where a song-time sample lands in the block (see `block_offset`).
    pub(super) fn offset_of(&self, sample: i64) -> u32 {
        self.offset_base + block_offset(sample, self.start, self.len)
    }
}

/// Where this block wraps back to the loop start, if it does, as a frame
/// offset: `Some(0)` when the block starts at or past the loop end (the
/// loop was shortened live, or the previous block ended exactly on it),
/// `Some(w)` with `0 < w < frames` when the loop end falls strictly inside
/// the block, else `None`. `total == 0` means no loop.
pub(super) fn loop_wrap_offset(base: u64, frames: usize, total: u64) -> Option<u32> {
    if total == 0 {
        None
    } else if base >= total {
        Some(0)
    } else if base + frames as u64 > total {
        Some((total - base) as u32)
    } else {
        None
    }
}

/// The loop range `[start, end)` in beats, as the GUI pushes it: both ends
/// packed in one `AtomicU64` (start's `f32` bits low, end's high), so the
/// audio thread never reads one end of an old range with the other of a
/// new one. No range is `(0, 0)`, which loops the whole song and is not a drawn range
/// (`LoopSamples::valid`); an unusable pair (NaN, negative, empty, shorter than a
/// block) is ignored by `LoopSamples::resolve`.
pub(crate) struct AtomicLoopRange(AtomicU64);

impl AtomicLoopRange {
    /// `(0, 0)`: no usable range until the GUI pushes one, so the engine
    /// loops over the song's end.
    pub(crate) fn new() -> Self {
        Self(AtomicU64::new(Self::pack(0.0, 0.0)))
    }

    pub(crate) fn pack(start: f32, end: f32) -> u64 {
        start.to_bits() as u64 | (end.to_bits() as u64) << 32
    }

    pub(crate) fn unpack(bits: u64) -> (f32, f32) {
        (
            f32::from_bits(bits as u32),
            f32::from_bits((bits >> 32) as u32),
        )
    }

    pub(crate) fn store(&self, start: f32, end: f32) {
        self.0.store(Self::pack(start, end), Ordering::Relaxed);
    }

    pub(crate) fn load_bits(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// One block's loop range and song end in samples at its tempo, plus the
/// same in beats for the plugins' transport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LoopSamples {
    pub(super) start: u64,
    pub(super) end: u64,
    pub(super) song_end: u64,
    pub(super) start_beats: f64,
    pub(super) end_beats: f64,
    pub(super) song_end_beats: f64,
    /// The packed range was usable; else `start`/`end` are `0`/`song_end`.
    pub(super) valid: bool,
}

impl LoopSamples {
    /// `bits` (an `AtomicLoopRange`) and `song_end_beats` by `song`.
    /// The range is ignored (no range: the whole song) when either end is
    /// not finite, the start is negative, the end isn't past the start, or
    /// it spans fewer samples than one block of `frames`: a wrap's second
    /// segment must fit inside the range, and the minimum range length is
    /// a grid division, which a tempo the MIDI clock follow doesn't clamp
    /// can shrink below a block.
    pub(super) fn resolve(bits: u64, song_end_beats: f64, song: &SongClock, frames: usize) -> Self {
        let song_end = song.frame_at_beat(song_end_beats).max(0) as u64;
        let whole_song = Self {
            start: 0,
            end: song_end,
            song_end,
            start_beats: 0.0,
            end_beats: song_end_beats,
            song_end_beats,
            valid: false,
        };
        let (rs, re) = AtomicLoopRange::unpack(bits);
        if !(rs.is_finite() && re.is_finite() && rs >= 0.0 && re > rs) {
            return whole_song;
        }
        let start = song.frame_at_beat(rs as f64).max(0) as u64;
        let end = song.frame_at_beat(re as f64).max(0) as u64;
        if end < start + frames as u64 {
            return whole_song;
        }
        Self {
            start,
            end,
            start_beats: rs as f64,
            end_beats: re as f64,
            valid: true,
            ..whole_song
        }
    }
}

/// What one playing block does at the loop (see `wrap_plan`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WrapPlan {
    /// See `loop_wrap_offset`.
    pub(crate) wrap_at: Option<u32>,
    /// Where song time continues after a wrap: the range start.
    pub(crate) loop_start: u64,
    /// The block's starting position (after a wrap at offset 0, the range
    /// start) plays toward the range end; else toward the song end.
    pub(crate) cycle_to_range: bool,
    /// The playhead the next block starts at.
    pub(crate) next_playhead: u64,
    /// `RoutingScratch::wrap_to_range` for the next block.
    pub(crate) latch: bool,
}

/// Where a playing block of `frames` from `base` wraps, with the loop range
/// `[rs, re)` and the song end (samples), and where the next block starts.
/// `latch` ("this pass ends at `re`") picks the end: `re`, else the song
/// end. Every wrap lands on `rs` and sets the latch, so the next pass ends
/// at `re`. The caller re-decides the latch from the position only on a
/// seek, a fresh Play, a range change and when `no_wrap` clears, never per
/// block: a block ending exactly on `re` (or a tempo rescale rounding onto
/// it) would otherwise read as "past the range" and play on to the song
/// end. With `no_wrap` (a render, or a take begun past the range or with none) the playhead runs on past
/// both.
pub(crate) fn wrap_plan(
    base: u64,
    frames: usize,
    rs: u64,
    re: u64,
    song_end: u64,
    no_wrap: bool,
    latch: bool,
) -> WrapPlan {
    let end = if latch { re } else { song_end };
    let wrap_at = if no_wrap {
        None
    } else {
        loop_wrap_offset(base, frames, end)
    };
    match wrap_at {
        None => WrapPlan {
            wrap_at,
            loop_start: rs,
            cycle_to_range: latch,
            next_playhead: base + frames as u64,
            latch,
        },
        Some(w) => WrapPlan {
            wrap_at,
            loop_start: rs,
            cycle_to_range: w == 0 || latch,
            next_playhead: rs + (frames - w as usize) as u64,
            latch: true,
        },
    }
}

/// Whether the engine runs on past the loop (`wrap_plan`'s `no_wrap`) for
/// the takes that run: a take of either kind does unless it began inside the
/// loop range, where it loops over it.
pub(crate) fn no_wrap(recording: bool, started_in_range: bool) -> bool {
    recording && !started_in_range
}
