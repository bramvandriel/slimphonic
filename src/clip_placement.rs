//! The one shape every placed clip shares. A MIDI, Sample or Automation
//! instance is its own struct (it references its own kind of library
//! entry), but each embeds a [`Placement`] by value and implements
//! [`PlacedClip`], so moving, trimming, extending, hit-testing and
//! persisting are written once, generically, and every kind keeps the
//! same feel as those behaviours grow. Rust has no inheritance; this
//! composition plus `Deref` to the embedded `Placement` (so `inst.
//! start_beat` reads as before) is the idiomatic "base clip".
//!
//! Session-model only: no egui here. The lane's pixel-space hit tests
//! live in `ui/tracks.rs`, generic over [`PlacedClip`].

/// Where a placed clip sits on its lane and which window of its library
/// content it shows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Placement {
    /// Where this instance starts in the song's absolute beats.
    pub start_beat: f32,
    /// Offset into the library clip's own beat-0-relative content where
    /// this instance's window begins.
    pub trim_start: f32,
    pub length: PlacementLength,
}

/// A placement's length: the library clip's own until an edge is
/// dragged, pinned from then on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum PlacementLength {
    /// The library clip's natural length minus the trim; grows and
    /// shrinks with the clip.
    FollowsClip,
    /// Pinned once the user dragged an edge (or, for a sample, from the
    /// moment it was dropped).
    Pinned(f32),
}

/// What a placement that follows a clip that is not there spans: one 4/4 bar, so its stub
/// can be seen, picked and moved (a MIDI placement uses the song's bar instead).
pub(crate) const MISSING_CLIP_BEATS: f32 = 4.0;

impl Placement {
    /// Feeds every field into `hasher`: a key over the placement for per-frame change checks.
    pub(crate) fn hash_into(&self, hasher: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        (self.start_beat.to_bits(), self.trim_start.to_bits()).hash(hasher);
        match self.length {
            PlacementLength::Pinned(v) => (1u8, v.to_bits()).hash(hasher),
            PlacementLength::FollowsClip => 0u8.hash(hasher),
        }
    }

    /// A fresh placement at `start_beat`, untrimmed, following its clip.
    pub(crate) fn at(start_beat: f32) -> Self {
        Self {
            start_beat,
            trim_start: 0.0,
            length: PlacementLength::FollowsClip,
        }
    }

    /// The length on the lane, given the library clip's own
    /// `natural_length` (ignored once pinned).
    pub(crate) fn effective_length(&self, natural_length: f32) -> f32 {
        match self.length {
            PlacementLength::Pinned(v) => v,
            PlacementLength::FollowsClip => (natural_length - self.trim_start).max(0.0),
        }
    }

    /// `effective_length` of a clip that may be missing: a stand-in spans `missing` beats after
    /// the trim, so a trimmed waiting stub never shrinks to nothing.
    pub(crate) fn effective_length_of(&self, natural_length: Option<f32>, missing: f32) -> f32 {
        self.effective_length(natural_length.unwrap_or(self.trim_start + missing))
    }

    /// A sample clip's start moved to `new_start`: its trim and pinned length are beats at the
    /// tempo of its start, so they are rescaled to keep their seconds at the new tempo (not for
    /// a clip stretched to the song tempo: its beats never move, `ClipStretch::ToTempo`).
    pub(crate) fn move_start_on_map(&mut self, new_start: f32, map: &crate::tempo_map::TempoMap) {
        let keep =
            (map.bpm_at(f64::from(new_start)) / map.bpm_at(f64::from(self.start_beat))) as f32;
        self.trim_start *= keep;
        if let PlacementLength::Pinned(v) = &mut self.length {
            *v *= keep;
        }
        self.start_beat = new_start;
    }

    pub(crate) fn end_beat(&self, natural_length: f32) -> f32 {
        self.start_beat + self.effective_length(natural_length)
    }
}

/// What every instance kind exposes so the generic clip operations can
/// work on any `&mut [T]`.
pub(crate) trait PlacedClip {
    /// Stable identity of this placement.
    fn id(&self) -> u64;
    fn set_id(&mut self, id: u64);
    fn placement(&self) -> &Placement;
    fn placement_mut(&mut self) -> &mut Placement;

    /// Whether this placement shows a window of library content, which
    /// bounds its edges: the left edge can't uncover anything before the
    /// content's start (the trim stays >= 0) and the right edge honours the
    /// caller's `max_length`. False for a span with no content behind it
    /// (the song's loop range), whose edges go anywhere from beat 0 on and
    /// whose trim stays 0.
    fn has_content_bounds(&self) -> bool {
        true
    }

    /// Puts the placement at `start`. A clip whose trim and length follow the tempo where it
    /// starts (a sample clip) keeps what it plays, so it takes the map.
    fn set_start(&mut self, start: f32, _map: &crate::tempo_map::TempoMap) {
        self.placement_mut().start_beat = start;
    }
}

/// Where a placement whose start was dragged or dropped at `beat` lands:
/// snapped, never before the song start. The one rule for a clip move, a
/// clip drop and its landing preview, and the loop range's move.
pub(crate) fn snapped_start(beat: f32, grid: crate::span_edit::SnapGrid, snap: bool) -> f32 {
    crate::span_edit::snap(beat.max(0.0), grid, snap)
}

/// Where a placed clip `len` beats long, dragged to start at `beat`, lands: whichever of
/// its two edges is nearer a grid line snaps to it, the left one on a tie, never before the
/// song start (Bram, 2026-10-30: a stretched or trimmed clip off the grid's length still
/// ends on the grid). The one rule for every track clip's move and its landing preview;
/// notes and the loop range snap their start alone (`snapped_start`).
pub(crate) fn snapped_move(
    beat: f32,
    len: f32,
    grid: crate::span_edit::SnapGrid,
    snap: bool,
) -> f32 {
    snapped_move_with(beat, len, grid, snap, |line| line - len)
}

/// `snapped_move` for a sample clip: its end snaps to a line and the start is the beat that
/// many seconds before, so the end lands on the line across a tempo change too. `len` is the
/// length at `beat`; when the start itself crosses the change (a clip stretched to the song
/// tempo keeps its beats, so its length jumps) the end can still miss the line.
pub(crate) fn snapped_move_in_secs(
    beat: f32,
    len: f32,
    map: &crate::tempo_map::TempoMap,
    grid: crate::span_edit::SnapGrid,
    snap: bool,
) -> f32 {
    let secs = map.secs_between(f64::from(beat), f64::from(beat) + f64::from(len));
    snapped_move_with(beat, len, grid, snap, |line| {
        map.beat_before(f64::from(line), secs) as f32
    })
}

/// The nearer edge's snap (`snapped_move`); `start_of_end(line)` is where a clip whose end
/// sits on `line` starts.
fn snapped_move_with(
    beat: f32,
    len: f32,
    grid: crate::span_edit::SnapGrid,
    snap: bool,
    start_of_end: impl Fn(f32) -> f32,
) -> f32 {
    let by_start = snapped_start(beat, grid, snap);
    if !snap || len <= 0.0 {
        return by_start;
    }
    let by_end = start_of_end(crate::span_edit::snap(beat + len, grid, true));
    if by_end >= 0.0 && (by_end - beat).abs() < (by_start - beat).abs() {
        by_end
    } else {
        by_start
    }
}

/// Where a clip newly placed (stamped or dropped) at `beat` lands: the
/// left-biased `snap_place`, never before the song start.
pub(crate) fn snapped_place(beat: f32, grid: crate::span_edit::SnapGrid, snap: bool) -> f32 {
    crate::span_edit::snap_place(beat.max(0.0), grid, snap)
}

/// Where a stamped copy of a clip that starts at `source_start` lands when the pointer is at
/// `pointer_beat`: the pointer's `snapped_place`, plus the source's signed offset from its
/// nearest grid line under the grid now (a clip a sixteenth off the grid stamps a sixteenth
/// off, early or late). Snap off: the pointer's own beat.
pub(crate) fn stamped_start(
    pointer_beat: f32,
    source_start: f32,
    grid: crate::span_edit::SnapGrid,
    snap: bool,
) -> f32 {
    let place = snapped_place(pointer_beat, grid, snap);
    if !snap {
        return place;
    }
    let offset = source_start - crate::span_edit::snap(source_start, grid, true);
    // Float noise on an on-grid source (a third of a beat, three times) is no offset.
    if offset.abs() < 1e-4 {
        place
    } else {
        place + offset
    }
}

/// The distance between a Paint drag's slots for a clip `length` long whose first copy sits on
/// the grid at `first` (the snapped pointer, without the source's offset from the grid): to the
/// next grid or bar line at or after that copy's end, so copies of a clip that fills a bar sit
/// on the bars and every copy keeps the offset; the exact length with snap off.
pub(crate) fn stamp_step(
    first: f32,
    length: f32,
    grid: crate::span_edit::SnapGrid,
    snap: bool,
) -> f32 {
    if !snap {
        return length;
    }
    let (_, after) = crate::span_edit::lines_around(
        f64::from(first + length - 1e-4),
        f64::from(grid.step()),
        grid.meter.quarters_per_bar(),
    );
    (after as f32 - first).max(grid.step())
}

/// Which edge a resize drag grabbed.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum InstanceDragKind {
    ResizeLeft,
    ResizeRight,
}

/// A resize in progress, remembered from the press so the drag's delta
/// applies to the original geometry rather than compounding per frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct InstanceDragState {
    pub instance_id: u64,
    pub kind: InstanceDragKind,
    pub orig_start_beat: f32,
    pub orig_trim_start: f32,
    pub orig_length: f32,
    /// `PlacedClip::has_content_bounds` of the instance at the press.
    pub content_bounded: bool,
    /// The shortest this clip may be dragged to, in beats (0 for none): a
    /// generator whose fades fill that much, so no edge shortens it below
    /// what it needs. A clip already shorter keeps its length at most.
    pub min_length: f32,
    /// The longest the right edge may stretch this clip, in the drawn beats of the drag
    /// (`f32::MAX` for none): a sample clip's audio end. Ignored without content bounds.
    pub max_length: f32,
}

impl InstanceDragState {
    /// Captures `inst`'s geometry at the press; `length` is its resolved
    /// length (a sample clip's local one, not the drawn) and `min_length` the shortest it may be
    /// dragged to (the library clip's call: the instance cannot know it).
    pub(crate) fn begin<T: PlacedClip>(
        inst: &T,
        kind: InstanceDragKind,
        length: f32,
        min_length: Option<f32>,
    ) -> Self {
        Self {
            content_bounded: inst.has_content_bounds(),
            min_length: min_length.unwrap_or(0.0).max(0.0),
            ..Self::of_placement(inst.id(), inst.placement(), kind, length)
        }
    }

    /// A drag of a clip that shows library content, from its placement and its resolved
    /// `length` (a clip that follows another clip's trim).
    pub(crate) fn of_placement(
        instance_id: u64,
        p: &Placement,
        kind: InstanceDragKind,
        length: f32,
    ) -> Self {
        Self {
            instance_id,
            kind,
            orig_start_beat: p.start_beat,
            orig_trim_start: p.trim_start,
            orig_length: length,
            content_bounded: true,
            min_length: 0.0,
            max_length: f32::MAX,
        }
    }

    /// How far the grabbed edge travels with the pointer `delta_beats` from the press, snapped
    /// and before any limit: the travel every clip of a selection follows. `map` is the tempo
    /// map a sample clip is drawn under (its length is local beats, the edge is drawn beats).
    pub(crate) fn snapped_travel(
        &self,
        delta_beats: f32,
        grid: crate::span_edit::SnapGrid,
        snap_enabled: bool,
        map: Option<&crate::tempo_map::TempoMap>,
    ) -> f32 {
        let start = f64::from(self.orig_start_beat);
        let length = match map {
            Some(map) => map.drawn_len_beats(start, f64::from(self.orig_length)) as f32,
            None => self.orig_length,
        };
        let edge = match self.kind {
            InstanceDragKind::ResizeLeft => self.orig_start_beat,
            InstanceDragKind::ResizeRight => self.orig_start_beat + length,
        };
        crate::span_edit::snap(edge + delta_beats, grid, snap_enabled) - edge
    }

    /// This drag as a follower of a snapped travel: no snapping of its own, but never
    /// shorter than the grid's minimum span at its own edge.
    pub(crate) fn following(self, grid: crate::span_edit::SnapGrid, snap_enabled: bool) -> Self {
        let end = self.orig_start_beat + self.orig_length;
        let floor = match self.kind {
            InstanceDragKind::ResizeLeft => {
                crate::span_edit::min_length_to(end, grid, snap_enabled)
            }
            InstanceDragKind::ResizeRight => {
                crate::span_edit::min_length_from(self.orig_start_beat, grid, snap_enabled)
            }
        };
        Self {
            min_length: self.min_length.max(floor),
            ..self
        }
    }

    /// The same drag for a placement with no content behind its edges (a
    /// generated clip): the left edge moves the placement, the trim stays.
    pub(crate) fn without_content_bounds(mut self) -> Self {
        self.content_bounded = false;
        self
    }

    /// The shortest length this drag may leave: the clip's minimum, or its
    /// own length if that is already shorter (a drag never forces growth).
    fn length_floor(&self) -> f32 {
        self.min_length.min(self.orig_length)
    }
}

/// Pure resize math for trimming an instance's left edge: offset and
/// start move together, the end stays put. Returns
/// `(start_beat, trim_start, length)`. Extracted so it's testable
/// without a live egui pointer. Without content bounds the start may go
/// down to beat 0 whatever the trim, and the trim doesn't move.
pub(crate) fn resize_left_result(
    state: &InstanceDragState,
    delta_beats: f32,
    grid: crate::span_edit::SnapGrid,
    snap_enabled: bool,
) -> (f32, f32, f32) {
    let (new_start, _) = crate::span_edit::resize_left(
        state.orig_start_beat,
        state.orig_length,
        delta_beats,
        grid,
        snap_enabled,
    );
    let end = state.orig_start_beat + state.orig_length;
    let new_start = new_start.min(end - state.length_floor());
    if !state.content_bounded {
        return (
            new_start,
            state.orig_trim_start,
            state.orig_start_beat + state.orig_length - new_start,
        );
    }
    // The trim can't go below zero: a clip can't uncover audio before its
    // content's start.
    let applied_delta = (new_start - state.orig_start_beat).max(-state.orig_trim_start);
    (
        state.orig_start_beat + applied_delta,
        state.orig_trim_start + applied_delta,
        state.orig_length - applied_delta,
    )
}

/// Pure resize math for an instance's right edge. `max_length` is
/// `f32::MAX` for a looped clip, else the content length minus the
/// trim offset (the caller's lookup), ignored without content bounds.
/// Returns the new `length`.
pub(crate) fn resize_right_result(
    state: &InstanceDragState,
    delta_beats: f32,
    grid: crate::span_edit::SnapGrid,
    snap_enabled: bool,
    max_length: f32,
) -> f32 {
    let max_length = if state.content_bounded {
        max_length
    } else {
        f32::MAX
    };
    crate::span_edit::resize_right(
        state.orig_start_beat,
        state.orig_length,
        delta_beats,
        grid,
        snap_enabled,
        max_length,
    )
    .max(state.length_floor())
}

/// Applies one frame of a resize drag to the instance `state` names:
/// left trims start and offset together, right extends or shrinks; both
/// pin the length. A clip stretches past its content (the extra plays silence / holds the
/// last value) unless its `state.max_length` says otherwise (a sample clip's audio end).
pub(crate) fn apply_resize<T: PlacedClip>(
    instances: &mut [T],
    state: &InstanceDragState,
    delta_beats: f32,
    grid: crate::span_edit::SnapGrid,
    snap_enabled: bool,
) {
    if let Some(inst) = instances.iter_mut().find(|c| c.id() == state.instance_id) {
        resize_placement(inst.placement_mut(), state, delta_beats, grid, snap_enabled);
    }
}

/// [`apply_resize`] on the placement itself.
pub(crate) fn resize_placement(
    p: &mut Placement,
    state: &InstanceDragState,
    delta_beats: f32,
    grid: crate::span_edit::SnapGrid,
    snap_enabled: bool,
) {
    match state.kind {
        InstanceDragKind::ResizeLeft => {
            let (start, trim, length) = resize_left_result(state, delta_beats, grid, snap_enabled);
            p.start_beat = start;
            p.trim_start = trim;
            p.length = PlacementLength::Pinned(length);
        }
        InstanceDragKind::ResizeRight => {
            let length =
                resize_right_result(state, delta_beats, grid, snap_enabled, state.max_length);
            p.length = PlacementLength::Pinned(length);
        }
    }
}

/// [`resize_placement`] for a sample clip under a tempo map. Its length and trim are seconds at
/// the tempo of its start (position-only), so on a ramp the edge follows the pointer in the
/// drawn beats and the stored values are rebuilt from seconds, read at the tempo where the
/// clip then starts. A flat map is `resize_placement` unchanged.
pub(crate) fn resize_placement_on_map(
    p: &mut Placement,
    state: &InstanceDragState,
    delta_beats: f32,
    grid: crate::span_edit::SnapGrid,
    snap_enabled: bool,
    map: &crate::tempo_map::TempoMap,
) {
    if map.is_flat() {
        return resize_placement(p, state, delta_beats, grid, snap_enabled);
    }
    let start = f64::from(state.orig_start_beat);
    let bpm = map.bpm_at(start);
    let drawn = map.drawn_len_beats(start, f64::from(state.orig_length)) as f32;
    match state.kind {
        InstanceDragKind::ResizeRight => {
            let drawn_state = InstanceDragState {
                orig_length: drawn,
                ..*state
            };
            let wanted = resize_right_result(
                &drawn_state,
                delta_beats,
                grid,
                snap_enabled,
                state.max_length,
            );
            let end = f64::from(state.orig_start_beat + wanted);
            p.length = PlacementLength::Pinned(map.local_len_beats(start, end) as f32);
        }
        InstanceDragKind::ResizeLeft => {
            let drawn_state = InstanceDragState {
                orig_length: drawn,
                ..*state
            };
            let (new_start, _, _) =
                resize_left_result(&drawn_state, delta_beats, grid, snap_enabled);
            let trim_secs = crate::time::seconds_at_beat(f64::from(state.orig_trim_start), bpm);
            let len_secs = crate::time::seconds_at_beat(f64::from(state.orig_length), bpm);
            let mut moved = map.secs_between(start, f64::from(new_start));
            if state.content_bounded {
                // The trim can't go below zero: no audio before the content's start.
                moved = moved.max(-trim_secs);
            }
            let new_start = map.beat_at(map.seconds_at(start) + moved);
            let new_bpm = map.bpm_at(new_start);
            let trim = if state.content_bounded {
                trim_secs + moved
            } else {
                trim_secs
            };
            p.start_beat = new_start as f32;
            p.trim_start = crate::time::beat_at_seconds(trim, new_bpm) as f32;
            p.length = PlacementLength::Pinned(crate::time::beat_at_seconds(
                len_secs - moved,
                new_bpm,
            ) as f32);
        }
    }
}

#[cfg(test)]
mod placement_tests {
    use super::*;

    fn quarter_grid(division: u32) -> crate::span_edit::SnapGrid {
        crate::span_edit::SnapGrid::new(division, crate::time_signature::TimeSignature::COMMON)
    }

    #[test]
    fn stamped_start_of_an_on_grid_source_is_the_snapped_pointer() {
        let grid = quarter_grid(4);
        assert_eq!(stamped_start(3.1, 2.0, grid, true), 3.0);
    }

    #[test]
    fn stamped_start_keeps_the_signed_offset_from_the_nearest_line() {
        let grid = quarter_grid(1);
        // After the line, before the next line, and past a line the pointer is aimed at.
        assert_eq!(stamped_start(3.1, 2.25, grid, true), 3.25);
        assert_eq!(stamped_start(5.0, 2.75, grid, true), 4.75);
        assert_eq!(stamped_start(5.0, 3.25, grid, true), 5.25);
    }

    #[test]
    fn a_source_on_a_beat_stamps_exactly_on_the_clicked_line_on_triplet_grids() {
        for division in [3, 6, 12] {
            let grid = quarter_grid(division);
            for source in [1.0, 2.0, 3.0, 5.0, 6.0, 7.0] {
                for line in [1.0, 2.0, 3.0, 5.0, 6.0, 7.0] {
                    let got = stamped_start(line, source, grid, true);
                    assert!(
                        (got - line).abs() < 1e-5,
                        "grid {division}, source {source}, line {line}: {got}"
                    );
                }
            }
        }
    }

    #[test]
    fn stamped_start_counts_offsets_from_the_bar_lines_of_seven_eight() {
        let grid =
            crate::span_edit::SnapGrid::new(1, crate::time_signature::TimeSignature::new(7, 8));
        // 3.6 is a tenth past the 3.5 bar line; the copy lands a tenth past the next bar.
        let got = stamped_start(7.0, 3.6, grid, true);
        assert!((got - 7.1).abs() < 1e-5, "{got}");
    }

    #[test]
    fn stamped_start_without_snap_is_the_pointer_beat() {
        assert_eq!(stamped_start(3.1, 2.25, quarter_grid(4), false), 3.1);
    }

    #[test]
    fn stamped_start_reads_the_grid_now_not_the_one_the_clip_was_cut_on() {
        // 2.25 is on a division-4 line but a quarter off a whole-beat grid.
        assert_eq!(stamped_start(3.0, 2.25, quarter_grid(4), true), 3.0);
        assert_eq!(stamped_start(3.0, 2.25, quarter_grid(1), true), 3.25);
    }

    #[test]
    fn the_stamp_step_runs_to_the_next_grid_or_bar_line() {
        let seven_eight =
            crate::span_edit::SnapGrid::new(1, crate::time_signature::TimeSignature::new(7, 8));
        // A one-bar clip in 7/8 steps a bar, not a rounded-up beat count.
        assert_eq!(stamp_step(0.0, 3.5, seven_eight, true), 3.5);
        assert_eq!(stamp_step(0.0, 2.0, quarter_grid(4), true), 2.0);
        assert_eq!(stamp_step(0.0, 2.1, quarter_grid(4), true), 2.25);
        // Snap off: the exact length.
        assert_eq!(stamp_step(0.1, 2.1, quarter_grid(4), false), 2.1);
    }

    #[test]
    fn the_stamp_step_of_an_off_grid_clip_is_measured_from_the_grid() {
        let seven_eight =
            crate::span_edit::SnapGrid::new(1, crate::time_signature::TimeSignature::new(7, 8));
        // The offset is not part of the step: a beat-long clip steps a beat, a bar a bar.
        assert_eq!(stamp_step(4.0, 1.0, quarter_grid(4), true), 1.0);
        assert_eq!(stamp_step(0.0, 3.5, seven_eight, true), 3.5);
    }

    fn ramp_sample(start: f32, trim: f32, length: f32) -> crate::SampleClipInstance {
        let mut inst = crate::SampleClipInstance {
            id: 1,
            sample_id: 1,
            placement: Placement::at(start),
            fade_in: Default::default(),
            fade_out: Default::default(),
            gain_db: 0.0,
            stretch: crate::clip_mix::ClipStretch::Off,
            plays: true,
            reversed: false,
            edits: Default::default(),
            normalize: None,
        };
        inst.placement.trim_start = trim;
        inst.placement.length = PlacementLength::Pinned(length);
        inst
    }

    /// A trim drag of a sample clip under a ramp puts the edge on the pointer's beat: the drawn
    /// end moves by the dragged beats, and a left drag keeps the drawn end and the audio in place.
    #[test]
    fn a_trim_drag_under_a_ramp_lands_where_the_pointer_is() {
        let map = crate::tempo_map::test_ramp_map();
        let grid = crate::span_edit::SnapGrid::new(1, crate::time_signature::TimeSignature::COMMON);
        let drawn_end = |i: &crate::SampleClipInstance| {
            let (s, l) = (
                f64::from(i.placement.start_beat),
                i.placement.effective_length(0.0),
            );
            s + map.drawn_len_beats(s, f64::from(l))
        };
        let mut list = [ramp_sample(2.0, 1.0, 5.0)];
        let old_end = drawn_end(&list[0]);
        let s = InstanceDragState::begin(&list[0], InstanceDragKind::ResizeRight, 5.0, None);
        resize_placement_on_map(&mut list[0].placement, &s, 3.0, grid, false, &map);
        assert!((drawn_end(&list[0]) - (old_end + 3.0)).abs() < 1e-3);
        assert_eq!(list[0].placement.start_beat, 2.0);

        let mut list = [ramp_sample(2.0, 1.0, 5.0)];
        let (old_end, old_audio) = (drawn_end(&list[0]), {
            let p = &list[0].placement;
            map.seconds_at(2.0)
                - crate::time::seconds_at_beat(f64::from(p.trim_start), map.bpm_at(2.0))
        });
        let s = InstanceDragState::begin(&list[0], InstanceDragKind::ResizeLeft, 5.0, None);
        resize_placement_on_map(&mut list[0].placement, &s, 1.5, grid, false, &map);
        let p = &list[0].placement;
        assert!(
            (f64::from(p.start_beat) - 3.5).abs() < 1e-3,
            "{}",
            p.start_beat
        );
        assert!((drawn_end(&list[0]) - old_end).abs() < 1e-3);
        let audio = map.seconds_at(f64::from(p.start_beat))
            - crate::time::seconds_at_beat(
                f64::from(p.trim_start),
                map.bpm_at(f64::from(p.start_beat)),
            );
        assert!(
            (audio - old_audio).abs() < 1e-4,
            "the audio stays where it was"
        );
    }

    /// A clip whose length is off the grid snaps by whichever edge is nearer a line; on
    /// the grid's length, or with Snap off, it is the start alone.
    #[test]
    fn a_moved_clip_snaps_by_its_nearer_edge() {
        let grid = crate::span_edit::SnapGrid::new(1, crate::time_signature::TimeSignature::COMMON);
        assert_eq!(snapped_move(4.4, 2.5, grid, true), 4.5, "the end at 7");
        assert_eq!(snapped_move(4.2, 2.5, grid, true), 4.0, "the start at 4");
        assert_eq!(
            snapped_move(4.25, 2.5, grid, true),
            4.0,
            "a tie keeps the start"
        );
        assert_eq!(
            snapped_move(4.4, 2.0, grid, true),
            4.0,
            "a whole length: one answer"
        );
        assert_eq!(snapped_move(4.4, 2.5, grid, false), 4.4);
        assert_eq!(
            snapped_move(-0.3, 0.4, grid, true),
            0.0,
            "never before the start"
        );
    }

    /// A sample clip whose length is whole beats at a flat tempo lands on the grid exactly, as
    /// `snapped_move` does, whatever the start (no rounding step off the line).
    #[test]
    fn a_whole_beat_sample_clip_snaps_exactly_at_a_flat_tempo() {
        let grid = crate::span_edit::SnapGrid::new(1, crate::time_signature::TimeSignature::COMMON);
        let map = crate::tempo_map::TempoMap::flat(120.0);
        for len in [1.0, 2.0, 4.0] {
            for beat in [0.3, 1.7, 12.7, 100.1, 333.3, 1000.3] {
                assert_eq!(
                    snapped_move_in_secs(beat, len, &map, grid, true),
                    snapped_move(beat, len, grid, true),
                    "{len} beats from {beat}"
                );
            }
        }
    }

    #[test]
    fn effective_length_follows_the_clip_until_pinned() {
        let mut p = Placement::at(4.0);
        assert_eq!(p.effective_length(8.0), 8.0);
        p.trim_start = 2.0;
        assert_eq!(
            p.effective_length(8.0),
            6.0,
            "following: natural minus trim"
        );
        assert_eq!(p.end_beat(8.0), 10.0);
        p.length = PlacementLength::Pinned(3.0);
        assert_eq!(
            p.effective_length(8.0),
            3.0,
            "pinned: the natural length is ignored"
        );
        assert_eq!(p.effective_length(100.0), 3.0);
    }

    // resize_left_result / resize_right_result: the pure arithmetic.

    /// A 4/4 grid of `division` steps per quarter.
    fn g(division: u32) -> crate::span_edit::SnapGrid {
        crate::span_edit::SnapGrid::new(division, crate::time_signature::TimeSignature::COMMON)
    }

    /// Trims snap in song beats to the meter's bars too: in 7/8 on a
    /// quarter grid both edges reach the 3.5 bar line, unclamped.
    #[test]
    fn clip_edges_reach_a_seven_eight_bar_line() {
        let grid =
            crate::span_edit::SnapGrid::new(1, crate::time_signature::TimeSignature::new(7, 8));
        let s = state(InstanceDragKind::ResizeRight, 3.0, 0.0, 2.0);
        assert_eq!(resize_right_result(&s, -1.4, grid, true, f32::MAX), 0.5);
        let s = state(InstanceDragKind::ResizeLeft, 2.0, 1.0, 2.0);
        assert_eq!(resize_left_result(&s, 1.6, grid, true), (3.5, 2.5, 0.5));
        let s = state(InstanceDragKind::ResizeLeft, 2.0, 1.0, 2.0);
        assert_eq!(resize_left_result(&s, 1.4, grid, true), (3.5, 2.5, 0.5));
    }

    fn state(kind: InstanceDragKind, start: f32, trim: f32, length: f32) -> InstanceDragState {
        InstanceDragState {
            instance_id: 1,
            kind,
            orig_start_beat: start,
            orig_trim_start: trim,
            orig_length: length,
            content_bounded: true,
            min_length: 0.0,
            max_length: f32::MAX,
        }
    }

    /// With snapping off (Alt), a clip may go below one grid division, as a
    /// note may: down to `span_edit::MIN_UNSNAPPED_SPAN`.
    #[test]
    fn alt_lets_a_clip_go_below_one_grid_division() {
        let s = state(InstanceDragKind::ResizeRight, 0.0, 0.0, 1.0);
        let len = resize_right_result(&s, -0.9, g(4), false, f32::MAX);
        assert!((len - 0.1).abs() < 1e-6, "right edge: {len}");
        let s = state(InstanceDragKind::ResizeLeft, 0.0, 0.0, 1.0);
        let (start, _, len) = resize_left_result(&s, 0.9, g(4), false);
        assert!(
            (start - 0.9).abs() < 1e-6 && (len - 0.1).abs() < 1e-6,
            "left edge: {start}, {len}"
        );
        // Snapping on, one grid division is still the floor.
        let s = state(InstanceDragKind::ResizeRight, 0.0, 0.0, 1.0);
        assert_eq!(resize_right_result(&s, -0.9, g(4), true, f32::MAX), 0.25);
    }

    #[test]
    fn resize_right_extends_length_by_the_dragged_delta() {
        let s = state(InstanceDragKind::ResizeRight, 0.0, 0.0, 4.0);
        assert_eq!(resize_right_result(&s, 3.0, g(2), true, f32::MAX), 7.0);
    }

    #[test]
    fn resize_right_extend_is_capped_at_max_length_without_a_loop() {
        let s = state(InstanceDragKind::ResizeRight, 0.0, 0.0, 4.0);
        assert_eq!(resize_right_result(&s, 100.0, g(2), true, 4.0), 4.0);
    }

    #[test]
    fn a_state_max_length_limits_the_right_edge_by_the_audio_that_is_left() {
        // (snap, delta, max_length, want) from length 2; max_length is the audio's length less
        // the trim (4; 4 - 1 trimmed = 3; 4 stretched by 2 = 8).
        let table = [
            (false, 1.0, 4.0, 3.0),
            (false, 5.0, 4.0, 4.0),
            (false, 5.0, 3.0, 3.0),
            (false, 7.0, 8.0, 8.0),
            // Snap on, the limit between grid lines: the limit wins.
            (true, 1.6, 3.7, 3.7),
        ];
        for (snap, delta, max_length, want) in table {
            let s = InstanceDragState {
                max_length,
                ..state(InstanceDragKind::ResizeRight, 0.0, 0.0, 2.0)
            };
            let mut p = Placement::at(0.0);
            resize_placement(&mut p, &s, delta, g(1), snap);
            assert_eq!(
                p.length,
                PlacementLength::Pinned(want),
                "{delta} {max_length}"
            );
        }
    }

    #[test]
    fn resize_right_shrink_is_not_capped_by_max_length() {
        let s = state(InstanceDragKind::ResizeRight, 0.0, 0.0, 4.0);
        assert_eq!(resize_right_result(&s, -2.0, g(2), true, 4.0), 2.0);
    }

    #[test]
    fn resize_left_moves_start_and_trim_together_and_shrinks_length() {
        let s = state(InstanceDragKind::ResizeLeft, 2.0, 0.0, 4.0);
        let (start, trim, length) = resize_left_result(&s, 1.0, g(2), true);
        assert_eq!((start, trim, length), (3.0, 1.0, 3.0));
    }

    #[test]
    fn resize_right_does_not_panic_when_max_length_is_below_a_grid_division() {
        // A sample shorter than one grid division: `min_len` must cap at
        // `max_length`, not sit above it.
        let s = state(InstanceDragKind::ResizeRight, 0.0, 0.0, 0.4);
        let len = resize_right_result(&s, 5.0, g(2), true, 0.4027_9168);
        assert!(len <= 0.41 && len > 0.0);
    }

    #[test]
    fn apply_resize_pins_the_length_on_any_placed_clip() {
        struct Fake {
            id: u64,
            placement: Placement,
        }
        impl PlacedClip for Fake {
            fn id(&self) -> u64 {
                self.id
            }
            fn set_id(&mut self, id: u64) {
                self.id = id;
            }
            fn placement(&self) -> &Placement {
                &self.placement
            }
            fn placement_mut(&mut self) -> &mut Placement {
                &mut self.placement
            }
        }
        let mut list = vec![Fake {
            id: 1,
            placement: Placement::at(2.0),
        }];
        let s = InstanceDragState::begin(&list[0], InstanceDragKind::ResizeRight, 4.0, None);
        apply_resize(&mut list, &s, 2.0, g(2), true);
        assert_eq!(list[0].placement.length, PlacementLength::Pinned(6.0));
        // `begin` takes the resolved length: the pinned 6 now.
        let s = InstanceDragState::begin(&list[0], InstanceDragKind::ResizeLeft, 6.0, None);
        apply_resize(&mut list, &s, 1.0, g(2), true);
        assert_eq!(list[0].placement.start_beat, 3.0);
        assert_eq!(list[0].placement.trim_start, 1.0);
        assert_eq!(list[0].placement.length, PlacementLength::Pinned(5.0));
    }

    // The minimum length (a generator's fades): no edge shortens a clip below it.

    fn state_with_min(
        kind: InstanceDragKind,
        start: f32,
        length: f32,
        min: f32,
    ) -> InstanceDragState {
        InstanceDragState {
            min_length: min,
            ..state(kind, start, 0.0, length)
        }
    }

    #[test]
    fn the_right_edge_stops_at_the_minimum_length() {
        let s = state_with_min(InstanceDragKind::ResizeRight, 4.0, 8.0, 6.0);
        assert_eq!(resize_right_result(&s, -7.0, g(2), true, f32::MAX), 6.0);
        assert_eq!(resize_right_result(&s, -1.0, g(2), true, f32::MAX), 7.0);
    }

    #[test]
    fn the_left_edge_stops_at_the_minimum_length_with_the_end_fixed() {
        let s = state_with_min(InstanceDragKind::ResizeLeft, 4.0, 8.0, 6.0);
        let (start, _, length) = resize_left_result(&s, 7.0, g(2), true);
        assert_eq!((start, length), (6.0, 6.0));
        let (start, _, length) = resize_left_result(&s, 1.0, g(2), true);
        assert_eq!((start, length), (5.0, 7.0));
    }

    #[test]
    fn a_clip_already_shorter_than_its_minimum_is_not_forced_to_grow() {
        let s = state_with_min(InstanceDragKind::ResizeRight, 0.0, 3.0, 6.0);
        assert_eq!(resize_right_result(&s, -2.0, g(2), true, f32::MAX), 3.0);
        let s = state_with_min(InstanceDragKind::ResizeLeft, 0.0, 3.0, 6.0);
        assert_eq!(resize_left_result(&s, 2.0, g(2), true), (0.0, 0.0, 3.0));
    }

    #[test]
    fn begin_carries_the_minimum_and_none_means_unbounded() {
        let inst = Placed(Placement::at(2.0));
        let s = InstanceDragState::begin(&inst, InstanceDragKind::ResizeRight, 4.0, Some(3.0));
        assert_eq!(s.min_length, 3.0);
        let s = InstanceDragState::begin(&inst, InstanceDragKind::ResizeRight, 4.0, None);
        assert_eq!(s.min_length, 0.0);
        assert_eq!(resize_right_result(&s, -3.9, g(4), true, f32::MAX), 0.25);
    }

    struct Placed(Placement);
    impl PlacedClip for Placed {
        fn id(&self) -> u64 {
            1
        }
        fn set_id(&mut self, _id: u64) {}
        fn placement(&self) -> &Placement {
            &self.0
        }
        fn placement_mut(&mut self) -> &mut Placement {
            &mut self.0
        }
    }
}
