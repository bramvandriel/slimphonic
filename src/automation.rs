//! Automation data model and evaluation. Three layers, mirroring MIDI:
//! `AutomationLibraryClip` (a reusable curve in the project library, no
//! parameter reference), `crate::AutomationClipInstance` (one placement
//! on an Automation track's lane) and `PlacedAutomationClip`/
//! `PlacedAutomationTrack` (the audio thread's flattened, absolute-time
//! view, rebuilt every frame). A clip's curve is one continuous shape
//! (per-segment `tension`); between instances the target holds its last
//! value. Values are a plain 0..100 percentage of the target knob's
//! travel, mapped through its taper (`effects::ControlRange::taper`) at
//! write time.

use crate::parameters::ParameterId;

/// One curve point — a beats-flavored wrapper over `curve::CurvePoint`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AutomationPoint {
    /// Stable identity within its clip.
    pub id: u64,
    /// Clip-relative: `0.0` is this clip's own start.
    pub time_beats: f32,
    /// 0..100 percent of the knob's travel (see the module doc).
    pub value: f32,
    /// This segment's tension, to the next point.
    pub tension: f32,
}

impl AutomationPoint {
    fn to_curve(self) -> curve::CurvePoint {
        // No corner points in automation yet.
        curve::CurvePoint {
            id: self.id,
            time: self.time_beats,
            value: self.value,
            tension: self.tension,
            kind: curve::PointKind::Smooth,
        }
    }
}

/// The curve's value at `time_beats` (clip-relative), clamped outside
/// its span; `None` only with no points.
/// `curve::evaluate_curve`'s lookup, converting only the segment's two
/// points: this runs on the audio thread every block, where collecting a
/// converted copy of the whole curve allocated.
pub(crate) fn evaluate_curve(points: &[AutomationPoint], time_beats: f32) -> Option<f32> {
    let (first, last) = (points.first()?, points.last()?);
    if time_beats <= first.time_beats {
        return Some(first.value);
    }
    if time_beats >= last.time_beats {
        return Some(last.value);
    }
    points
        .windows(2)
        .find(|w| time_beats >= w[0].time_beats && time_beats < w[1].time_beats)
        .map(|w| curve::interpolate(&w[0].to_curve(), &w[1].to_curve(), time_beats))
}

/// A reusable automation curve in the project library.
#[derive(Clone)]
pub(crate) struct AutomationLibraryClip {
    pub id: u64,
    pub name: String,
    /// Sorted by `time_beats`, at least two entries spanning
    /// `[0, length_beats]`.
    pub points: Vec<AutomationPoint>,
    pub length_beats: f32,
    pub show_editor: bool,
    pub next_point_id: u64,
    /// Start the editor scrolled to 0 (mirrors
    /// `MidiClip::needs_scroll_reset`).
    pub needs_scroll_reset: bool,
    pub visible_bars: f32,
    pub scroll_beats: f32,
    /// The editor's snap grid (divisions per beat) and whether it was
    /// seeded from the main window's grid on the first open, as
    /// `MidiClip::grid_division`/`grid_seeded`.
    pub grid_division: u32,
    pub grid_seeded: bool,
    /// The editor's own undo/redo over the point list.
    pub history: crate::edit_history::EditHistory<Vec<AutomationPoint>>,
    /// While `Some(deadline)`, `draw_automation_editor_windows` re-sends
    /// `ViewportCommand::Focus` every frame, exactly as
    /// `MidiClip::focus_until`: a window that is already open but behind
    /// the main one otherwise stays there when its clip is double-clicked
    /// again, which read as "the editor doesn't open". Set by `open_editor`.
    pub focus_until: Option<f64>,
    /// The user's "Change color" pick; `None` = derived from the name.
    /// Every placement follows it.
    pub color_override: Option<eframe::egui::Color32>,
    /// A clip just made by double-clicking an Automation track's lane, as
    /// it was made: closing its first editor with the curve and name still
    /// like this discards it, as an empty new MIDI clip is
    /// (`close_automation_editor`). `None` for every other clip.
    pub discard_if_closed_untouched: Option<UntouchedClip>,
}

/// What a new automation clip looked like when it was made (see
/// `AutomationLibraryClip::discard_if_closed_untouched`).
#[derive(Clone)]
pub(crate) struct UntouchedClip {
    name: String,
    points: Vec<AutomationPoint>,
    length_beats: f32,
}

impl UntouchedClip {
    pub fn of(clip: &AutomationLibraryClip) -> Self {
        Self {
            name: clip.name.clone(),
            points: clip.points.clone(),
            length_beats: clip.length_beats,
        }
    }

    /// Whether `clip`'s curve and name are still exactly as made.
    pub fn matches(&self, clip: &AutomationLibraryClip) -> bool {
        self.name == clip.name
            && self.points == clip.points
            && self.length_beats == clip.length_beats
    }
}

impl AutomationLibraryClip {
    /// Opens (or re-foregrounds) this clip's editor; `now` is the UI time
    /// the focus retries run from.
    pub fn open_editor(&mut self, now: f64) {
        self.show_editor = true;
        self.needs_scroll_reset = true;
        self.focus_until = Some(now + crate::VIEWPORT_FOCUS_RETRY_SECS);
    }

    /// See `MidiClip::seed_grid_on_first_open`.
    pub fn seed_grid_on_first_open(&mut self, daw_grid_division: u32) {
        if !self.grid_seeded {
            self.grid_division = daw_grid_division;
            self.grid_seeded = true;
        }
    }

    /// A fresh clip: a flat line at 0% from 0 to `length_beats`.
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
            grid_division: 4,
            grid_seeded: false,
            history: crate::edit_history::EditHistory::new(),
            focus_until: None,
            color_override: None,
            discard_if_closed_untouched: None,
        }
    }
}

/// A recorded stretch of knob or controller moves as a library curve:
/// `samples` are `(song beat, percent)` in time order, `clip_start_beat` the
/// song beat the clip's beat 0 sits on. The curve opens with
/// `pre_take_percent` at 0 and closes at `clip_len_beats`; an exact repeat
/// of the previous value adds nothing, and each change is preceded by a
/// hold point carrying the old value (`HOLD_BEATS` earlier, tension 0), so
/// the curve steps the way the hand moved instead of ramping from the last
/// sample.
pub(crate) fn record_points(
    clip_start_beat: f64,
    clip_len_beats: f64,
    pre_take_percent: f32,
    samples: &[(f64, f32)],
) -> Vec<AutomationPoint> {
    let len = clip_len_beats.max(f64::from(HOLD_BEATS)) as f32;
    let mut points: Vec<AutomationPoint> = Vec::new();
    let push = |points: &mut Vec<AutomationPoint>, time_beats: f32, value: f32| {
        points.push(AutomationPoint {
            id: points.len() as u64 + 1,
            time_beats,
            value,
            tension: 0.0,
        });
    };
    push(&mut points, 0.0, pre_take_percent);
    let mut last = pre_take_percent;
    for &(beat, value) in samples {
        if value == last {
            continue;
        }
        let t = ((beat - clip_start_beat) as f32).clamp(0.0, len);
        let prev_t = points.last().map_or(0.0, |p| p.time_beats);
        if t <= prev_t {
            // Two changes on one instant: the later one wins.
            if let Some(p) = points.last_mut() {
                p.value = value;
            }
        } else {
            if t - HOLD_BEATS > prev_t {
                push(&mut points, t - HOLD_BEATS, last);
            }
            push(&mut points, t, value);
        }
        last = value;
    }
    if points.last().is_some_and(|p| p.time_beats < len) {
        push(&mut points, len, last);
    }
    points
}

/// How far before a recorded change its hold point sits: one 960th of a beat.
const HOLD_BEATS: f32 = 1.0 / 960.0;

/// One placed automation clip, resolved to absolute time; rebuilt every
/// frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacedAutomationClip {
    pub start_beats: f32,
    pub length_beats: f32,
    /// Absolute positions, sorted.
    pub points: Vec<AutomationPoint>,
}

impl PlacedAutomationClip {
    fn end_beats(&self) -> f32 {
        self.start_beats + self.length_beats
    }
}

/// One Automation track as the audio thread sees it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacedAutomationTrack {
    pub target: Option<ParameterId>,
    pub clips: Vec<PlacedAutomationClip>,
}

/// One clip-bound automation lane, resolved to absolute time: which
/// track's instrument gets the MIDI message and which MIDI target.
/// `track.target` is unused here.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacedMidiAutomation {
    pub track_id: u64,
    pub target: crate::midi_clip::MidiAutomationTarget,
    pub track: PlacedAutomationTrack,
}

/// The track's value at `time_beats`, or `None` if no clip has covered
/// any earlier position. Inside a clip its curve wins; between clips the
/// last automated value holds.
pub(crate) fn evaluate_track(track: &PlacedAutomationTrack, time_beats: f32) -> Option<f32> {
    if let Some(clip) = track
        .clips
        .iter()
        .find(|c| time_beats >= c.start_beats && time_beats < c.end_beats())
    {
        return evaluate_curve(&clip.points, time_beats);
    }
    // The value the most recently ended clip held at its own end; a
    // trimmed placement ends before its last point, so evaluate there
    // rather than reading the last point.
    track
        .clips
        .iter()
        .filter(|c| c.end_beats() <= time_beats)
        .max_by(|a, b| a.end_beats().total_cmp(&b.end_beats()))
        .and_then(|c| evaluate_curve(&c.points, c.end_beats()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_points_thins_repeats_and_adds_hold_points() {
        // Clip starts on song beat 4; the value is 10 before the take.
        let samples = [(5.0, 10.0), (6.0, 20.0), (6.5, 20.0), (7.0, 30.0)];
        let points = record_points(4.0, 8.0, 10.0, &samples);
        let got: Vec<(f32, f32)> = points.iter().map(|p| (p.time_beats, p.value)).collect();
        let hold = 1.0 / 960.0;
        assert_eq!(
            got,
            vec![
                (0.0, 10.0),
                (2.0 - hold, 10.0),
                (2.0, 20.0),
                (3.0 - hold, 20.0),
                (3.0, 30.0),
                (8.0, 30.0),
            ]
        );
        assert!(points.iter().all(|p| p.tension == 0.0));
    }

    #[test]
    fn record_points_keeps_the_library_invariant() {
        // No samples at all, a sample at the very start and one past the end.
        for samples in [
            vec![],
            vec![(0.0, 50.0)],
            vec![(0.0, 40.0), (0.0, 60.0), (99.0, 80.0)],
        ] {
            let points = record_points(0.0, 4.0, 50.0, &samples);
            assert!(points.len() >= 2);
            assert_eq!(points[0].time_beats, 0.0);
            assert_eq!(points.last().unwrap().time_beats, 4.0);
            assert!(points.windows(2).all(|w| w[0].time_beats < w[1].time_beats));
            let ids: std::collections::HashSet<u64> = points.iter().map(|p| p.id).collect();
            assert_eq!(ids.len(), points.len());
        }
    }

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

    /// A placement trimmed short of its last point holds the curve's
    /// value at its own end, not the last point's.
    #[test]
    fn hold_after_a_trimmed_clip_is_the_value_at_its_end() {
        let track = PlacedAutomationTrack {
            target: None,
            // Points 0 % at beat 0, 100 % at beat 8; the window ends at 4.
            clips: vec![placed(
                0.0,
                4.0,
                vec![point(1, 0.0, 0.0, 0.0), point(2, 8.0, 100.0, 0.0)],
            )],
        };
        let held = evaluate_track(&track, 6.0).unwrap();
        assert!((held - 50.0).abs() < 0.01, "held {held}");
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
        // Positive tension warps below linear mid-span.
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
            assert_eq!(evaluate_track(&track, 4.0), Some(90.0), "tension {tension}");
            // Just shy of the endpoint, how close the value gets varies by
            // tension (the new formula is steeper at the extremes than the
            // old quadratic warp) -- boundedness is the real invariant.
            let near_end = evaluate_track(&track, 3.999).unwrap();
            assert!(
                (10.0..=90.0).contains(&near_end),
                "tension {tension}: {near_end} outside [10, 90]"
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
        // A 3-point curve must have no discontinuity at the shared point.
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
