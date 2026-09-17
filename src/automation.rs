//! Automation data model + real-time evaluation — `plans/D.Automation.md`,
//! reworked after phase 4's first attempt turned out to have the wrong
//! shape (see the user's own correction: automation needed to work like
//! MIDI — a reusable *library* clip, placed onto a track as an instance,
//! not a parameter-specific curve baked straight into the track).
//!
//! Three layers, mirroring the MIDI clip/instance split exactly
//! (`piano_roll::MidiClip` / `main.rs`'s `MidiClipInstance` /
//! `audio::PlacedMidiNote`):
//! - `AutomationLibraryClip` — a reusable curve living in the project's
//!   shared library (`SlimphonyApp::automation_library`), independent of
//!   any specific parameter or track. Its own points are clip-relative
//!   (`time_beats`: `0.0` = the clip's own start), same convention
//!   `piano_roll::MidiNote` already uses.
//! - `crate::AutomationClipInstance` (`main.rs`) — one placement of a
//!   library clip on an `crate::AutomationTrack`'s lane, absolute
//!   `start_beat`, referencing the library clip by id (several
//!   instances, on several tracks, can share one clip — placing the same
//!   clip on a different track changes what it automates, since the clip
//!   itself carries no parameter reference at all).
//! - `PlacedAutomationClip`/`PlacedAutomationTrack` — the audio-engine-
//!   facing, fully resolved shape: absolute-position points, mirrored
//!   fresh from the GUI's own library+instances every frame
//!   (`SlimphonyApp::resolve_automation_tracks`), same "flatten once on
//!   the GUI side, audio thread never touches library/instance state
//!   directly" pattern `audio::PlacedMidiNote` already established.
//!
//! A single `AutomationLibraryClip`'s own curve is always one continuous
//! shape — no per-segment "Hold" step/break the way the first attempt at
//! this had; every segment interpolates continuously via its left
//! point's own `tension` (`-1.0..=1.0`, `0.0` = straight line — see
//! `interpolate`). Between separate clip *instances* on a track's lane
//! (a gap where nothing is placed), the target still holds its last
//! automated value rather than snapping — that's a gap between distinct
//! placements, not a break within one curve, so it's a different case.
//!
//! Deliberate deviation from the plan's own pseudocode: `time`/`start`/
//! `length` are plain `f32` beats, not a wrapped `Beats` type — this app
//! has no such type; every existing beat position (`MidiNote::start_beat`
//! and friends) is already a bare `f32`, so this matches that convention
//! instead of introducing a new one. Point values are a plain
//! `0.0..=100.0` percentage, not the target parameter's own native
//! range — a library clip isn't tied to any specific parameter (that's
//! the whole point of this rework), so it has no native range of its own
//! to store in; `resolve_automation_tracks` scales a `0..100` value into
//! whichever parameter a track's `target` actually resolves to.

/// Uniquely identifies one automatable parameter — re-exported here at
/// crate-module scope via `parameters::ParameterId` directly, no
/// separate alias.
use crate::parameters::ParameterId;

/// One point on an `AutomationLibraryClip`'s curve — a thin, beats-
/// flavored wrapper around the shared, unit-agnostic `curve::
/// CurvePoint` (`crates/curve`, extracted from this exact struct — see
/// that crate's own doc comment). Kept as its own type (not a bare
/// type alias) so every existing `.time_beats` field access across
/// `main.rs`/`ui/automation_ui.rs` keeps working unchanged; `to_curve`/
/// `from_curve` below are the only two places that ever convert
/// between the two shapes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AutomationPoint {
    /// Stable identity within its clip, independent of position in the
    /// `points` `Vec` — same reason `piano_roll::MidiNote` has one.
    pub id: u64,
    /// Clip-relative: `0.0` is this clip's own start.
    pub time_beats: f32,
    /// `0.0..=100.0` — a plain percentage of this clip's own curve, not
    /// any specific parameter's native range (see this module's own doc
    /// comment).
    pub value: f32,
    /// This segment's own curve, from this point to the *next* one —
    /// see `curve::CurvePoint::tension`'s own doc comment.
    pub tension: f32,
}

impl AutomationPoint {
    fn to_curve(self) -> curve::CurvePoint {
        // Automation has no corner-point concept of its own (yet) — every
        // point stays `Smooth`, preserving the exact curve shape this
        // always produced before `curve::PointKind` existed.
        curve::CurvePoint {
            id: self.id,
            time: self.time_beats,
            value: self.value,
            tension: self.tension,
            kind: curve::PointKind::Smooth,
        }
    }
}

/// This curve's own value at `time_beats` (clip-relative), clamped to
/// its first/last point outside `[0, length_beats]`. `points` must have
/// at least one entry — every `AutomationLibraryClip` is constructed
/// with two and the editor never lets it drop below that (see
/// `ui/automation_ui.rs`), but this degrades gracefully (holds the one
/// point's own value) if it somehow ends up with just one anyway.
pub(crate) fn evaluate_curve(points: &[AutomationPoint], time_beats: f32) -> Option<f32> {
    // `curve::evaluate_curve` needs a contiguous `&[CurvePoint]`, not a
    // `&[AutomationPoint]` — a small stack-allocated conversion (never
    // more than a handful of points for a real automation clip) rather
    // than changing `AutomationPoint`'s own storage shape everywhere
    // it's used.
    let converted: Vec<curve::CurvePoint> = points.iter().map(|p| p.to_curve()).collect();
    curve::evaluate_curve(&converted, time_beats)
}

/// A reusable automation curve in the project's shared library
/// (`SlimphonyApp::automation_library`) — see this module's own doc
/// comment for how it relates to `crate::AutomationClipInstance` (a
/// placement of one of these on a `TrackKind::Automation` track's lane).
/// `Clone` so the whole library can be captured into `AppSnapshot` for
/// undo/redo, same as `piano_roll::MidiClip`.
#[derive(Clone)]
pub(crate) struct AutomationLibraryClip {
    pub id: u64,
    pub name: String,
    /// Sorted by `time_beats`, always at least two entries (the editor
    /// never lets the last two points be deleted) spanning `[0.0,
    /// length_beats]`.
    pub points: Vec<AutomationPoint>,
    pub length_beats: f32,
    pub show_editor: bool,
    pub next_point_id: u64,
    /// Mirrors `piano_roll::MidiClip::needs_scroll_reset` — set on
    /// creation so the editor's first frame starts scrolled to `0.0`
    /// rather than wherever an unrelated previous clip's view happened
    /// to leave the shared default.
    pub needs_scroll_reset: bool,
    pub visible_bars: f32,
    pub scroll_beats: f32,
}

impl AutomationLibraryClip {
    /// A freshly created clip: two points at `(0, 0%)` and
    /// `(length_beats, 0%)` — a flat line at zero, per the user's own
    /// spec, ready to be dragged into shape.
    pub fn new(id: u64, name: impl Into<String>, length_beats: f32) -> Self {
        Self {
            id,
            name: name.into(),
            points: vec![
                AutomationPoint {
                    id: 1,
                    time_beats: 0.0,
                    value: 0.0,
                    tension: 0.0,
                },
                AutomationPoint {
                    id: 2,
                    time_beats: length_beats,
                    value: 0.0,
                    tension: 0.0,
                },
            ],
            length_beats,
            show_editor: false,
            next_point_id: 3,
            needs_scroll_reset: true,
            visible_bars: 4.0,
            scroll_beats: 0.0,
        }
    }
}

/// The audio-engine-facing, fully resolved shape of one placed
/// automation clip instance — absolute session-time position, its
/// library clip's own points already shifted from clip-relative into
/// that same absolute space. Rebuilt fresh every frame
/// (`SlimphonyApp::resolve_automation_tracks`), mirroring
/// `audio::PlacedMidiNote`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacedAutomationClip {
    pub start_beats: f32,
    pub length_beats: f32,
    /// Absolute session-time positions (already shifted by this
    /// instance's own `start_beat`), sorted.
    pub points: Vec<AutomationPoint>,
}

impl PlacedAutomationClip {
    fn end_beats(&self) -> f32 {
        self.start_beats + self.length_beats
    }
}

/// The audio-engine-facing counterpart to `crate::AutomationTrack` — its
/// own `target` plus every currently placed instance, already resolved
/// to absolute time. `AudioEngine::set_automation_tracks` takes a
/// `Vec` of these; `mix_callback` never sees the GUI's own library/
/// instance model at all.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacedAutomationTrack {
    pub target: Option<ParameterId>,
    pub clips: Vec<PlacedAutomationClip>,
}

/// One clip-bound automation lane (plans/D.Automation.md section 4.2),
/// fully resolved to absolute session time — the audio thread's own
/// eyes-only view, built fresh every frame by
/// `SlimphonyApp::resolve_midi_automation` the same way
/// `PlacedAutomationTrack` is for track-bound automation. Addressed by
/// which track's *instrument* receives the resulting MIDI message
/// (`track_id`) and which MIDI concept it drives (`target`) rather than
/// a `ParameterId` — a clip-bound lane is deliberately never resolved
/// through the `ParameterId`/`Parameter` machinery at all (see that
/// section's own reasoning). `track`'s own `target` field is always
/// `None` and ignored here: it's reused purely as the vehicle for
/// `evaluate_track`'s curve/hold-last-value logic, which never actually
/// reads that field itself.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacedMidiAutomation {
    pub track_id: u64,
    pub target: crate::piano_roll::MidiAutomationTarget,
    pub track: PlacedAutomationTrack,
}

/// This track's own value at `time_beats` (absolute session time), or
/// `None` if nothing has happened yet (no clip has ever covered a
/// position at or before `time_beats`) — in which case the caller should
/// leave the target parameter exactly as it already is (its default, or
/// whatever a manual edit last set it to), not force it to anything.
///
/// While `time_beats` falls inside one of `clips`, that clip's own
/// (single, continuous) curve wins. Between clips (or after the last
/// one), the parameter holds the most recently automated value rather
/// than snapping back to a default — the plan's own explicit requirement
/// (section 3: "Outside all clips on a lane, the parameter should hold
/// its last automated value... rather than snapping").
pub(crate) fn evaluate_track(track: &PlacedAutomationTrack, time_beats: f32) -> Option<f32> {
    if let Some(clip) = track
        .clips
        .iter()
        .find(|c| time_beats >= c.start_beats && time_beats < c.end_beats())
    {
        return evaluate_curve(&clip.points, time_beats);
    }
    track
        .clips
        .iter()
        .filter(|c| c.end_beats() <= time_beats)
        .max_by(|a, b| a.end_beats().total_cmp(&b.end_beats()))
        .and_then(|c| c.points.last())
        .map(|p| p.value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(id: u64, time_beats: f32, value: f32, tension: f32) -> AutomationPoint {
        AutomationPoint {
            id,
            time_beats,
            value,
            tension,
        }
    }

    fn placed(
        start_beats: f32,
        length_beats: f32,
        points: Vec<AutomationPoint>,
    ) -> PlacedAutomationClip {
        PlacedAutomationClip {
            start_beats,
            length_beats,
            points,
        }
    }

    #[test]
    fn before_any_clip_is_unevaluated() {
        let track = PlacedAutomationTrack {
            target: None,
            clips: vec![placed(4.0, 4.0, vec![point(1, 4.0, 50.0, 0.0)])],
        };
        assert_eq!(evaluate_track(&track, 0.0), None);
    }

    #[test]
    fn zero_tension_interpolates_linearly() {
        let clip = placed(
            0.0,
            4.0,
            vec![point(1, 0.0, 0.0, 0.0), point(2, 4.0, 100.0, 0.0)],
        );
        let track = PlacedAutomationTrack {
            target: None,
            clips: vec![clip],
        };
        assert_eq!(evaluate_track(&track, 0.0), Some(0.0));
        assert_eq!(evaluate_track(&track, 2.0), Some(50.0));
        assert!((evaluate_track(&track, 3.999).unwrap() - 99.975).abs() < 0.01);
    }

    #[test]
    fn positive_tension_holds_low_before_rising() {
        // tension > 0 warps t' = t - tension*t*(1-t), which is *below*
        // linear t in the middle of the span -- the value should sit
        // below the linear midpoint at t=0.5.
        let clip = placed(
            0.0,
            4.0,
            vec![point(1, 0.0, 0.0, 1.0), point(2, 4.0, 100.0, 0.0)],
        );
        let track = PlacedAutomationTrack {
            target: None,
            clips: vec![clip],
        };
        let mid = evaluate_track(&track, 2.0).unwrap();
        assert!(
            mid < 50.0,
            "expected positive tension to hold below the linear midpoint, got {mid}"
        );
    }

    #[test]
    fn negative_tension_rises_above_linear_early() {
        let clip = placed(
            0.0,
            4.0,
            vec![point(1, 0.0, 0.0, -1.0), point(2, 4.0, 100.0, 0.0)],
        );
        let track = PlacedAutomationTrack {
            target: None,
            clips: vec![clip],
        };
        let mid = evaluate_track(&track, 2.0).unwrap();
        assert!(
            mid > 50.0,
            "expected negative tension to rise above the linear midpoint, got {mid}"
        );
    }

    #[test]
    fn curve_endpoints_are_exact_regardless_of_tension() {
        for tension in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            let clip = placed(
                0.0,
                4.0,
                vec![point(1, 0.0, 10.0, tension), point(2, 4.0, 90.0, 0.0)],
            );
            let track = PlacedAutomationTrack {
                target: None,
                clips: vec![clip],
            };
            assert_eq!(evaluate_track(&track, 0.0), Some(10.0), "tension {tension}");
            assert!(
                (evaluate_track(&track, 3.999).unwrap() - 89.98).abs() < 0.05,
                "tension {tension}"
            );
        }
    }

    #[test]
    fn single_point_clip_holds_that_one_value_for_its_whole_duration() {
        let clip = placed(0.0, 4.0, vec![point(1, 0.0, 70.0, 0.0)]);
        let track = PlacedAutomationTrack {
            target: None,
            clips: vec![clip],
        };
        assert_eq!(evaluate_track(&track, 0.0), Some(70.0));
        assert_eq!(evaluate_track(&track, 2.0), Some(70.0));
    }

    #[test]
    fn hold_after_a_clip_ends_uses_its_last_point_rather_than_snapping() {
        let clip = placed(
            0.0,
            4.0,
            vec![point(1, 0.0, 0.0, 0.0), point(2, 4.0, 90.0, 0.0)],
        );
        let track = PlacedAutomationTrack {
            target: None,
            clips: vec![clip],
        };
        assert_eq!(evaluate_track(&track, 4.0), Some(90.0));
        assert_eq!(evaluate_track(&track, 100.0), Some(90.0));
    }

    #[test]
    fn a_later_clip_takes_over_from_the_earlier_ones_hold() {
        let early = placed(
            0.0,
            2.0,
            vec![point(1, 0.0, 10.0, 0.0), point(2, 2.0, 10.0, 0.0)],
        );
        let later = placed(
            8.0,
            2.0,
            vec![point(3, 8.0, 90.0, 0.0), point(4, 10.0, 90.0, 0.0)],
        );
        let track = PlacedAutomationTrack {
            target: None,
            clips: vec![early, later],
        };
        assert_eq!(evaluate_track(&track, 5.0), Some(10.0));
        assert_eq!(evaluate_track(&track, 8.5), Some(90.0));
    }

    #[test]
    fn a_multi_point_curve_never_jumps_between_segments() {
        // Sample densely across a 3-point clip and confirm the curve
        // never has a discontinuity at the shared point -- this is the
        // "always one curve, no breaks" requirement's own regression
        // test.
        let clip = placed(
            0.0,
            8.0,
            vec![
                point(1, 0.0, 0.0, 0.6),
                point(2, 4.0, 80.0, -0.4),
                point(3, 8.0, 20.0, 0.0),
            ],
        );
        let track = PlacedAutomationTrack {
            target: None,
            clips: vec![clip],
        };
        let mut prev = evaluate_track(&track, 0.0).unwrap();
        let mut max_step = 0.0_f32;
        let mut t = 0.01_f32;
        while t < 8.0 {
            let v = evaluate_track(&track, t).unwrap();
            max_step = max_step.max((v - prev).abs());
            prev = v;
            t += 0.01;
        }
        assert!(max_step < 2.0, "expected a smooth curve with no discontinuity, got a max per-sample step of {max_step}");
    }
}
