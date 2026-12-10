//! The song's loop range: a span on the common timeline that the song
//! repeats, and where Play starts from.
//!
//! The range is a placed clip with no content behind it: a
//! [`Placement`] (start, pinned length, trim unused) inside a [`LoopRange`]
//! that implements [`PlacedClip`], so the ruler hit-tests, classifies
//! presses, trims and moves it with the lanes' own code
//! (`ui::tracks::classify_press`, `InstanceDragState`, `apply_resize`,
//! `snapped_start`). `has_content_bounds` is false, so its left edge goes
//! down to beat 0 and its right edge has no cap. Only creation (a drag on
//! an empty ruler spot, [`RangeCreate`]) is the range's own.
//!
//! The minimum length is the clips' own (`span_edit::min_span`, or the
//! shorter step to a bar line between grid lines): one rule for every
//! placed span. The engine guards a range shorter than a block in samples,
//! so it needs no musical minimum such as a quarter.
//!
//! Also the transport's start position ([`TransportStart`]): where Play
//! starts and where Stop returns, as pure rules the app calls.

use crate::clip_placement::{PlacedClip, Placement, PlacementLength};
use crate::span_edit::{self, SnapGrid};

/// The one id the range answers to as a `PlacedClip`.
pub(crate) const LOOP_RANGE_ID: u64 = 1;

/// A loop range `[start, end)` in song beats; always at least
/// `span_edit::MIN_UNSNAPPED_SPAN` long, from beat 0 on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct LoopRange {
    placement: Placement,
}

impl LoopRange {
    /// The range `[start, end)`, or `None` for a span that can't be one:
    /// not finite, before beat 0, or shorter than `MIN_UNSNAPPED_SPAN`
    /// (the shortest span anything may get). Also what a loaded project's
    /// range is validated with.
    pub(crate) fn new(start: f32, end: f32) -> Option<Self> {
        if !start.is_finite() || !end.is_finite() || start < 0.0 {
            return None;
        }
        if end - start < span_edit::MIN_UNSNAPPED_SPAN {
            return None;
        }
        Some(Self {
            placement: Placement {
                start_beat: start,
                trim_start: 0.0,
                length: PlacementLength::Pinned(end - start),
            },
        })
    }

    pub(crate) fn start(&self) -> f32 {
        self.placement.start_beat
    }

    /// The length; also the natural length the generic clip code asks for
    /// (there is no library content to follow).
    pub(crate) fn length(&self) -> f32 {
        self.placement.effective_length(0.0)
    }

    pub(crate) fn end(&self) -> f32 {
        self.start() + self.length()
    }

    /// The range moved so its start lands where a clip's would
    /// (`clip_placement::snapped_start`), length kept.
    pub(crate) fn moved_to(&self, raw_start: f32, grid: SnapGrid, snap: bool) -> Self {
        let mut moved = *self;
        moved.placement.start_beat = crate::clip_placement::snapped_start(raw_start, grid, snap);
        moved
    }
}

impl PlacedClip for LoopRange {
    fn id(&self) -> u64 {
        LOOP_RANGE_ID
    }
    /// There is one range; it is never duplicated, so its id is fixed.
    fn set_id(&mut self, _id: u64) {}
    fn placement(&self) -> &Placement {
        &self.placement
    }
    fn placement_mut(&mut self) -> &mut Placement {
        &mut self.placement
    }
    fn has_content_bounds(&self) -> bool {
        false
    }
}

/// The song's loop: an optional range and whether it is on. Nothing in
/// the UI turns it off yet, so `enabled` stays true.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct SongLoop {
    pub range: Option<LoopRange>,
    pub enabled: bool,
    /// The range as it was when the current range gesture began
    /// (`begin_loop_range_edit`), `None` outside one.
    pub edit_before: Option<Option<LoopRange>>,
}

impl Default for SongLoop {
    fn default() -> Self {
        Self {
            range: None,
            enabled: true,
            edit_before: None,
        }
    }
}

impl SongLoop {
    /// The range the song loops on, if any.
    pub(crate) fn active(&self) -> Option<LoopRange> {
        self.range.filter(|_| self.enabled)
    }

    /// `(start, end)` in beats for the engine: the active range, else the
    /// whole song `(0, song_end)`, which loops as it always did.
    pub(crate) fn engine_range(&self, song_end: f32) -> (f32, f32) {
        match self.active() {
            Some(r) => (r.start(), r.end()),
            None => (0.0, song_end),
        }
    }
}

/// A range being created by a drag on an empty ruler spot: `anchor` is
/// the beat the press landed on (unsnapped).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct RangeCreate {
    pub anchor: f32,
}

impl RangeCreate {
    /// The range from the anchor to `pointer_beat`, either way round, both
    /// ends snapped and clamped to beat 0. `None` while it is shorter than
    /// a clip may get from its start (`span_edit::min_length_from`), so a
    /// drag that ends there counts as a click.
    pub(crate) fn apply(
        &self,
        pointer_beat: f32,
        grid: SnapGrid,
        snap_enabled: bool,
    ) -> Option<LoopRange> {
        let a = span_edit::snap(self.anchor, grid, snap_enabled).max(0.0);
        let b = span_edit::snap(pointer_beat, grid, snap_enabled).max(0.0);
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        if end - start < span_edit::min_length_from(start, grid, snap_enabled) {
            return None;
        }
        LoopRange::new(start, end)
    }
}

/// Where Play starts and Stop returns. `at_start_position` says the
/// transport is stopped with the playhead on `start_beat`, so a Stop
/// then is the second one (no float comparison of the playhead).
///
/// Play always plays from the playhead (there is no paused state), and
/// every Stop leaves the playhead at the start position, so Play after a
/// Stop starts there.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct TransportStart {
    pub start_beat: f32,
    pub at_start_position: bool,
}

impl Default for TransportStart {
    fn default() -> Self {
        Self::for_project(None)
    }
}

impl TransportStart {
    /// After New or Open (transport stopped): the loaded range's start,
    /// else the song start. The start position isn't saved.
    pub(crate) fn for_project(range: Option<LoopRange>) -> Self {
        Self {
            start_beat: range.map_or(0.0, |r| r.start()),
            at_start_position: true,
        }
    }

    /// A click on the ruler at `beat` (unsnapped): the start position and
    /// the playhead go there. Returns the seek target. While playing the
    /// playhead moves on from there, so it isn't "at" the start position.
    pub(crate) fn click(&mut self, beat: f32, playing: bool) -> f32 {
        self.start_beat = beat;
        self.at_start_position = !playing;
        beat
    }

    /// A range was created, resized or moved; `prev_start` is the range's
    /// start before the edit (`None` when there was none). The start
    /// position goes to the range start; while not playing the playhead
    /// does too. Returns the seek target, only when one is needed: the
    /// start changed, or the playhead isn't on the start position (paused
    /// elsewhere), so a drag of the right edge doesn't seek every frame.
    pub(crate) fn range_changed(
        &mut self,
        prev_start: Option<f32>,
        range: LoopRange,
        playing: bool,
    ) -> Option<f32> {
        let start = range.start();
        let moved = prev_start != Some(start) || self.start_beat != start;
        self.start_beat = start;
        if playing {
            return None;
        }
        let seek = (moved || !self.at_start_position).then_some(start);
        self.at_start_position = true;
        seek
    }

    /// Play, or Pause: the playhead stays (Play continues from it), the
    /// start position too.
    pub(crate) fn play_or_pause(&mut self) {
        self.at_start_position = false;
    }

    /// Stop: the first returns the playhead to the start position, a second
    /// (the playhead already there) resets both to the song start. Returns
    /// where the playhead stops.
    pub(crate) fn stop(&mut self) -> f32 {
        if self.at_start_position {
            self.start_beat = 0.0;
        }
        self.at_start_position = true;
        self.start_beat
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip_placement::{apply_resize, InstanceDragKind, InstanceDragState};
    use crate::time_signature::TimeSignature;

    fn grid(division: u32, num: u32, den: u32) -> SnapGrid {
        SnapGrid::new(division, TimeSignature::new(num, den))
    }

    fn range(start: f32, end: f32) -> LoopRange {
        LoopRange::new(start, end).unwrap()
    }

    #[test]
    fn new_rejects_what_cant_be_a_range() {
        assert!(LoopRange::new(f32::NAN, 4.0).is_none());
        assert!(LoopRange::new(0.0, f32::INFINITY).is_none());
        assert!(LoopRange::new(-1.0, 4.0).is_none());
        assert!(LoopRange::new(4.0, 4.0).is_none());
        assert!(LoopRange::new(4.0, 2.0).is_none());
        let r = range(2.0, 6.0);
        assert_eq!((r.start(), r.end(), r.length()), (2.0, 6.0, 4.0));
        assert_eq!(r.id(), LOOP_RANGE_ID);
    }

    #[test]
    fn create_drags_either_way_and_snaps() {
        let g = grid(1, 4, 4);
        let c = RangeCreate { anchor: 4.2 };
        assert_eq!(c.apply(7.8, g, true), Some(range(4.0, 8.0)));
        assert_eq!(c.apply(1.4, g, true), Some(range(1.0, 4.0)), "leftward");
        // Below beat 0 clamps.
        assert_eq!(c.apply(-3.0, g, true), Some(range(0.0, 4.0)));
        // Unsnapped (Alt): exactly where the pointer was.
        assert_eq!(c.apply(5.5, g, false), Some(range(4.2, 5.5)));
    }

    #[test]
    fn create_reaches_a_seven_eight_bar_line() {
        // 7/8 on a quarter grid: the 3.5 bar line catches, and the half
        // quarter to it is long enough (the next snap point).
        let g = grid(1, 7, 8);
        let c = RangeCreate { anchor: 0.2 };
        assert_eq!(c.apply(3.6, g, true), Some(range(0.0, 3.5)));
        let c = RangeCreate { anchor: 3.1 };
        assert_eq!(c.apply(3.45, g, true), Some(range(3.0, 3.5)));
    }

    #[test]
    fn create_under_the_minimum_is_a_click() {
        let g = grid(4, 4, 4);
        // Both ends snap onto the same line.
        assert_eq!(RangeCreate { anchor: 2.0 }.apply(2.1, g, true), None);
        assert_eq!(RangeCreate { anchor: 2.0 }.apply(1.9, g, true), None);
        // One grid division is enough.
        assert_eq!(
            RangeCreate { anchor: 2.0 }.apply(2.2, g, true),
            Some(range(2.0, 2.25))
        );
        // Unsnapped, only a pointer that didn't move.
        assert_eq!(RangeCreate { anchor: 2.0 }.apply(2.0, g, false), None);
    }

    /// A clip that trims and extends like the range does, but has content.
    struct Clip {
        placement: Placement,
    }
    impl PlacedClip for Clip {
        fn id(&self) -> u64 {
            7
        }
        fn set_id(&mut self, _id: u64) {}
        fn placement(&self) -> &Placement {
            &self.placement
        }
        fn placement_mut(&mut self) -> &mut Placement {
            &mut self.placement
        }
    }

    #[test]
    fn the_range_resizes_past_where_a_clips_content_stops_it() {
        let g = grid(1, 4, 4);
        // Left edge 3 beats out: a clip untrimmed at 4 can't move left.
        let mut r = range(4.0, 8.0);
        let s = InstanceDragState::begin(&r, InstanceDragKind::ResizeLeft, r.length(), None);
        apply_resize(std::slice::from_mut(&mut r), &s, -3.0, g, true);
        assert_eq!(
            (r.start(), r.end(), r.placement().trim_start),
            (1.0, 8.0, 0.0)
        );
        // ... and never before beat 0.
        let s = InstanceDragState::begin(&r, InstanceDragKind::ResizeLeft, r.length(), None);
        apply_resize(std::slice::from_mut(&mut r), &s, -5.0, g, true);
        assert_eq!((r.start(), r.end()), (0.0, 8.0));

        let mut clip = Clip {
            placement: Placement::at(4.0),
        };
        let s = InstanceDragState::begin(&clip, InstanceDragKind::ResizeLeft, 4.0, None);
        apply_resize(std::slice::from_mut(&mut clip), &s, -3.0, g, true);
        assert_eq!(clip.placement.start_beat, 4.0, "a clip stops at trim 0");
        assert_eq!(clip.placement.trim_start, 0.0);

        // Right edge: the cap a clip's caller passes doesn't hold the range.
        let r = range(0.0, 4.0);
        let s = InstanceDragState::begin(&r, InstanceDragKind::ResizeRight, r.length(), None);
        assert_eq!(
            crate::clip_placement::resize_right_result(&s, 100.0, g, true, 4.0),
            104.0
        );
        let s = InstanceDragState::begin(&clip, InstanceDragKind::ResizeRight, 4.0, None);
        assert_eq!(
            crate::clip_placement::resize_right_result(&s, 100.0, g, true, 4.0),
            4.0,
            "a clip stays capped"
        );
    }

    #[test]
    fn the_range_keeps_the_clips_minimum() {
        let g = grid(4, 4, 4);
        let mut r = range(4.0, 8.0);
        let s = InstanceDragState::begin(&r, InstanceDragKind::ResizeLeft, r.length(), None);
        apply_resize(std::slice::from_mut(&mut r), &s, 10.0, g, true);
        assert_eq!((r.start(), r.end()), (7.75, 8.0));
        let mut r = range(4.0, 8.0);
        let s = InstanceDragState::begin(&r, InstanceDragKind::ResizeRight, r.length(), None);
        apply_resize(std::slice::from_mut(&mut r), &s, -10.0, g, true);
        assert_eq!((r.start(), r.end()), (4.0, 4.25));
    }

    #[test]
    fn a_move_keeps_the_length_and_stays_from_beat_0() {
        let g = grid(1, 4, 4);
        let r = range(4.0, 7.5);
        let m = r.moved_to(9.3, g, true);
        assert_eq!((m.start(), m.length()), (9.0, 3.5));
        let m = r.moved_to(-2.0, g, true);
        assert_eq!((m.start(), m.length()), (0.0, 3.5));
        let m = r.moved_to(9.3, g, false);
        assert_eq!((m.start(), m.length()), (9.3, 3.5));
    }

    #[test]
    fn the_ruler_classifies_presses_with_the_lanes_code() {
        use crate::ui::tracks::{classify_press, PressAction};
        use crate::ui::TimelineView;
        use eframe::egui;
        // 16 beats over 160 px: 10 px per beat.
        let view = TimelineView::new(4.0, 0.0, 4.0);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(160.0, 20.0));
        let ranges = [range(4.0, 8.0)];
        let press = |x: f32| {
            classify_press(
                &ranges,
                |r| r.length(),
                |_| None,
                view,
                rect,
                Some(egui::pos2(x, 10.0)),
            )
        };
        assert!(matches!(
            press(41.0),
            Some(PressAction::Resize(InstanceDragState {
                kind: InstanceDragKind::ResizeLeft,
                content_bounded: false,
                ..
            }))
        ));
        assert!(matches!(
            press(79.0),
            Some(PressAction::Resize(InstanceDragState {
                kind: InstanceDragKind::ResizeRight,
                ..
            }))
        ));
        match press(60.0) {
            Some(PressAction::Body {
                id,
                grab_offset_beats,
            }) => {
                assert_eq!(id, LOOP_RANGE_ID);
                assert!((grab_offset_beats - 2.0).abs() < 1e-4);
            }
            other => panic!("{other:?}"),
        }
        assert!(press(20.0).is_none(), "an empty ruler spot");
    }

    #[test]
    fn engine_range_is_the_range_or_the_whole_song() {
        let mut l = SongLoop::default();
        assert!(l.enabled);
        assert_eq!(l.engine_range(16.0), (0.0, 16.0));
        l.range = Some(range(4.0, 8.0));
        assert_eq!(l.engine_range(16.0), (4.0, 8.0));
        // A range past the song end stays as it is: the engine plays into it.
        l.range = Some(range(12.0, 20.0));
        assert_eq!(l.engine_range(16.0), (12.0, 20.0));
        l.enabled = false;
        assert_eq!(l.active(), None);
        assert_eq!(l.engine_range(16.0), (0.0, 16.0));
    }

    #[test]
    fn stop_returns_to_the_start_then_to_the_song_start() {
        let mut t = TransportStart::default();
        assert_eq!(t.click(8.0, false), 8.0);
        t.play_or_pause(); // Play
        t.play_or_pause(); // Pause: the playhead stays where it is
        assert_eq!(t.start_beat, 8.0, "Pause keeps the start position");
        assert_eq!(t.stop(), 8.0, "first Stop: to the start position");
        assert_eq!(t.stop(), 0.0, "second Stop: to the song start");
        assert_eq!(t.start_beat, 0.0);
        assert_eq!(t.stop(), 0.0);
    }

    #[test]
    fn a_click_while_playing_is_not_yet_at_the_start_position() {
        let mut t = TransportStart::default();
        t.play_or_pause();
        assert_eq!(t.click(6.0, true), 6.0);
        assert_eq!(t.stop(), 6.0, "the first Stop returns to the click");
        assert_eq!(t.stop(), 0.0);
    }

    #[test]
    fn a_range_edit_sets_the_start_and_seeks_only_when_needed() {
        let mut t = TransportStart::default();
        // Created while stopped: start and playhead to its start.
        assert_eq!(t.range_changed(None, range(4.0, 8.0), false), Some(4.0));
        assert_eq!(t.start_beat, 4.0);
        // The right edge dragged: no seek (frame after frame).
        assert_eq!(t.range_changed(Some(4.0), range(4.0, 9.0), false), None);
        // The left edge or a move: seek.
        assert_eq!(
            t.range_changed(Some(4.0), range(2.0, 9.0), false),
            Some(2.0)
        );
        // Clicked elsewhere, then the right edge: back to the range start.
        t.click(12.0, false);
        assert_eq!(
            t.range_changed(Some(2.0), range(2.0, 10.0), false),
            Some(2.0)
        );
        // Paused elsewhere with the start already there: seek too.
        t.play_or_pause();
        t.play_or_pause();
        assert_eq!(
            t.range_changed(Some(2.0), range(2.0, 11.0), false),
            Some(2.0)
        );
        assert_eq!(t.stop(), 0.0, "the playhead is on the start: second Stop");
        // While playing: the start position follows, the playhead doesn't.
        t.play_or_pause();
        assert_eq!(t.range_changed(Some(2.0), range(5.0, 11.0), true), None);
        assert_eq!(t.start_beat, 5.0);
        assert_eq!(t.stop(), 5.0, "the first Stop goes to the new range start");
        // Removing the range leaves both (nothing to call), so Stop resets.
        assert_eq!(t.stop(), 0.0);
    }

    #[test]
    fn a_project_starts_at_its_range() {
        assert_eq!(TransportStart::for_project(None).start_beat, 0.0);
        let t = TransportStart::for_project(Some(range(4.0, 8.0)));
        assert_eq!((t.start_beat, t.at_start_position), (4.0, true));
    }
}
