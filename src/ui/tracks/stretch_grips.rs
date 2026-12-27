//! The stretch grips of a sample clip: a slanted pair of lines in each lower corner. A drag
//! on one stretches the clip (the ratio follows the new length), the plain edge still crops.
//! Pure geometry and gesture-to-data functions; `fade_handles.rs` hit-tests and paints the
//! grips with the other handles, `row.rs` wires the drag.

use eframe::egui;

use crate::clip_mix::ClipStretch;
use crate::clip_placement::PlacementLength;
use crate::span_edit::{resize_left, resize_right, SnapGrid};
use crate::{SampleClipInstance, SampleLibraryClip};

/// The grip's square, in points, in the clip's lower corner.
pub(crate) const GRIP: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GripSide {
    Left,
    Right,
}

/// The grip squares of a clip on screen: the left one only where the clip's left edge is
/// on the lane, the right one likewise, and neither on a clip too narrow for two grips and
/// the gain dot (`min_width`).
pub(crate) fn grip_rects(
    clip_rect: egui::Rect,
    lane_rect: egui::Rect,
    min_width: f32,
) -> [Option<egui::Rect>; 2] {
    if clip_rect.width() < min_width {
        return [None, None];
    }
    let square = |left: f32| {
        egui::Rect::from_min_size(
            egui::pos2(left, clip_rect.bottom() - GRIP),
            egui::vec2(GRIP, GRIP),
        )
    };
    [
        (clip_rect.left() >= lane_rect.left()).then(|| square(clip_rect.left())),
        (clip_rect.right() <= lane_rect.right()).then(|| square(clip_rect.right() - GRIP)),
    ]
}

/// Paints one grip: two short slanted lines, mirrored for the left corner; `near` (hovered
/// or being dragged) draws them 2 px in the crop edge's light colour.
pub(crate) fn paint_grip(
    painter: &egui::Painter,
    rect: egui::Rect,
    side: GripSide,
    near: bool,
    color: egui::Color32,
) {
    let stroke = if near {
        egui::Stroke::new(2.0_f32, crate::theme::palette().selection_stroke) // line, not a border: the grip handle
    } else {
        egui::Stroke::new(1.0_f32, color) // line, not a border: the grip handle
    };
    let (x_edge, dir) = match side {
        GripSide::Right => (rect.right() - 1.0, -1.0),
        GripSide::Left => (rect.left() + 1.0, 1.0),
    };
    let y_edge = rect.bottom() - 1.0;
    for reach in [3.0, 6.0] {
        painter.line_segment(
            [
                egui::pos2(x_edge + dir * reach, y_edge),
                egui::pos2(x_edge, y_edge - reach),
            ],
            stroke,
        );
    }
}

/// A stretch gesture in progress, remembered from the press to the release: the clip as
/// it was, so every frame works from the press and not from the last frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StretchDrag {
    pub instance_id: u64,
    pub side: GripSide,
    pub start_beat: f32,
    /// The clip's length in beats at the press.
    pub length: f32,
    pub trim_start: f32,
    /// The stretch at the press; a tape-like tune's share of the length is not in it.
    pub ratio: f64,
    /// `ClipEdits::stretch_limits`.
    pub limits: (f64, f64),
    /// Whether the length was pinned (else it follows the clip, and still does).
    pub pinned: bool,
    /// The library tempo, for the readout.
    pub sample_bpm: Option<f32>,
}

impl StretchDrag {
    pub(crate) fn begin(
        inst: &SampleClipInstance,
        lib: &SampleLibraryClip,
        map: &crate::tempo_map::TempoMap,
        side: GripSide,
    ) -> Self {
        let song_bpm = map.bpm_at(f64::from(inst.placement.start_beat)) as f32;
        Self {
            instance_id: inst.id,
            side,
            start_beat: inst.placement.start_beat,
            length: inst.placement.effective_length(
                lib.natural_length_beats(inst.played_ratio(lib.tempo_bpm, map), song_bpm),
            ),
            trim_start: inst.placement.trim_start,
            ratio: inst.stretch.ratio(lib.tempo_bpm, song_bpm),
            limits: inst.edits.stretch_limits(),
            pinned: matches!(inst.placement.length, PlacementLength::Pinned(_)),
            sample_bpm: lib.tempo_bpm,
        }
    }
}

/// What a stretch drag leaves on the clip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stretched {
    pub start_beat: f32,
    pub trim_start: f32,
    pub length: f32,
    pub ratio: f64,
}

/// The clip after the pointer moved the dragged corner by `delta_beats`: that end snaps to
/// the grid when `snap` is on, the other end stays, the ratio follows the length and stops
/// at its range (the end stops with it). Trim and length live in the stretched timeline, so
/// they scale with the ratio and the same audio stays in the clip.
pub(crate) fn stretched(
    d: &StretchDrag,
    delta_beats: f32,
    grid: SnapGrid,
    snap: bool,
) -> Stretched {
    if d.length <= 0.0 || d.ratio <= 0.0 {
        return Stretched {
            start_beat: d.start_beat,
            trim_start: d.trim_start,
            length: d.length,
            ratio: d.ratio,
        };
    }
    let end = d.start_beat + d.length;
    let wanted = match d.side {
        GripSide::Right => resize_right(d.start_beat, d.length, delta_beats, grid, snap, f32::MAX),
        GripSide::Left => end - resize_left(d.start_beat, d.length, delta_beats, grid, snap).0,
    };
    let ratio = (d.ratio * f64::from(wanted) / f64::from(d.length)).clamp(d.limits.0, d.limits.1);
    let k = ratio / d.ratio;
    let length = (f64::from(d.length) * k) as f32;
    Stretched {
        start_beat: match d.side {
            GripSide::Right => d.start_beat,
            GripSide::Left => end - length,
        },
        trim_start: (f64::from(d.trim_start) * k) as f32,
        length,
        ratio,
    }
}

/// [`stretched`] through the tempo map. A sample clip's length and trim are seconds at the
/// tempo of its start (position-only), so the dragged corner sets the new length in seconds
/// between the pointer's beat and the fixed end, and the stored beats are read at the tempo
/// where the clip then starts. A flat map is `stretched` unchanged.
pub(crate) fn stretched_on_map(
    map: &crate::tempo_map::TempoMap,
    d: &StretchDrag,
    delta_beats: f32,
    grid: SnapGrid,
    snap: bool,
) -> Stretched {
    if map.is_flat() || d.length <= 0.0 || d.ratio <= 0.0 {
        return stretched(d, delta_beats, grid, snap);
    }
    let start = f64::from(d.start_beat);
    let bpm = map.bpm_at(start);
    let len_secs = crate::time::seconds_at_beat(f64::from(d.length), bpm);
    let trim_secs = crate::time::seconds_at_beat(f64::from(d.trim_start), bpm);
    let drawn = map.drawn_len_beats(start, f64::from(d.length)) as f32;
    let end = d.start_beat + drawn;
    let wanted_secs = match d.side {
        GripSide::Right => {
            let len = resize_right(d.start_beat, drawn, delta_beats, grid, snap, f32::MAX);
            map.secs_between(start, f64::from(d.start_beat + len))
        }
        GripSide::Left => {
            let new_start = resize_left(d.start_beat, drawn, delta_beats, grid, snap).0;
            map.secs_between(f64::from(new_start), f64::from(end))
        }
    };
    let ratio = (d.ratio * wanted_secs / len_secs).clamp(d.limits.0, d.limits.1);
    let k = ratio / d.ratio;
    let new_start = match d.side {
        GripSide::Right => start,
        GripSide::Left => map.beat_at(map.seconds_at(f64::from(end)) - len_secs * k),
    };
    let new_bpm = map.bpm_at(new_start);
    Stretched {
        start_beat: new_start as f32,
        trim_start: crate::time::beat_at_seconds(trim_secs * k, new_bpm) as f32,
        length: crate::time::beat_at_seconds(len_secs * k, new_bpm) as f32,
        ratio,
    }
}

/// Writes `s` onto the dragged clip: an explicit ratio replaces ToTempo or Off.
pub(crate) fn apply(inst: &mut SampleClipInstance, drag: &StretchDrag, s: &Stretched) {
    // Quantised, so the stored value is the one every reader resolves (exact in `f32`).
    inst.stretch = ClipStretch::Ratio(
        (f64::from(crate::clip_mix::ratio_q(s.ratio)) / f64::from(crate::clip_mix::RATIO_Q_ONE))
            as f32,
    );
    inst.placement.start_beat = s.start_beat;
    inst.placement.trim_start = s.trim_start;
    if drag.pinned {
        inst.placement.length = PlacementLength::Pinned(s.length);
    }
}

/// The readout beside the pointer: "×1.20 · 100.0 → 83.3 BPM · 2.5 bars", the tempo part
/// only for a sample with a tempo: the one it plays at, by the clip's `played_ratio`. Bars are
/// the played length at the song's tempo and meter.
pub(crate) fn readout(
    ratio: f64,
    played_ratio: f64,
    sample_bpm: Option<f32>,
    length_beats: f32,
    song_bpm: f32,
    beats_per_bar: f32,
) -> String {
    let bars = crate::tempo_estimate::bars_at(
        crate::time::seconds_at_beat(f64::from(length_beats), f64::from(song_bpm.max(1.0))),
        f64::from(song_bpm),
        f64::from(beats_per_bar.max(1.0)),
    );
    match sample_bpm {
        Some(bpm) => format!(
            "×{ratio:.2} · {bpm:.1} {} {:.1} BPM · {bars:.1} bars",
            crate::ui::icons::LEADS_TO,
            f64::from(bpm) / played_ratio
        ),
        None => format!("×{ratio:.2} · {bars:.1} bars"),
    }
}

/// Seconds of the original sample one beat of the stretched clip shows: what
/// `draw_clip_waveform` maps the overview with, so the drawn length is the resolved one.
pub(crate) fn source_secs_per_beat(song_bpm: f32, ratio: f64) -> f32 {
    (crate::time::seconds_at_beat(1.0, f64::from(song_bpm.max(1.0))) / ratio) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time_signature::TimeSignature;

    fn grid() -> SnapGrid {
        SnapGrid::new(1, TimeSignature::COMMON)
    }

    fn drag(side: GripSide) -> StretchDrag {
        StretchDrag {
            instance_id: 1,
            side,
            start_beat: 4.0,
            length: 8.0,
            trim_start: 2.0,
            ratio: 1.0,
            limits: crate::clip_mix::ClipEdits::PLAIN.stretch_limits(),
            pinned: true,
            sample_bpm: Some(100.0),
        }
    }

    fn library(secs: f32) -> SampleLibraryClip {
        SampleLibraryClip {
            id: 1,
            name: "loop".to_string(),
            path: std::path::PathBuf::new(),
            natural_length_secs: secs,
            tempo_bpm: Some(100.0),
            overview: None,
            original_frames: None,
        }
    }

    fn instance() -> SampleClipInstance {
        SampleClipInstance::new(1, 1, crate::clip_placement::Placement::at(0.0))
    }

    #[test]
    fn the_right_grip_sets_the_ratio_from_the_new_length() {
        let s = stretched(&drag(GripSide::Right), 4.0, grid(), true);
        assert_eq!(s.start_beat, 4.0);
        assert!((s.ratio - 1.5).abs() < 1e-9);
        assert!((s.length - 12.0).abs() < 1e-5);
        let mut d = drag(GripSide::Right);
        d.ratio = 0.8;
        let s = stretched(&d, -4.0, grid(), true);
        assert!((s.ratio - 0.4).abs() < 1e-9, "relative to the old ratio");
    }

    #[test]
    fn the_left_grip_keeps_the_end() {
        let s = stretched(&drag(GripSide::Left), -4.0, grid(), true);
        assert!((s.ratio - 1.5).abs() < 1e-9);
        assert!((s.start_beat + s.length - 12.0).abs() < 1e-5, "end stays");
        assert!((s.start_beat - 0.0).abs() < 1e-5);
    }

    #[test]
    fn trim_and_pinned_length_scale_with_the_ratio() {
        let d = drag(GripSide::Right);
        let s = stretched(&d, 8.0, grid(), true);
        assert!((s.ratio - 2.0).abs() < 1e-9);
        assert!((s.trim_start - 4.0).abs() < 1e-5);
        assert!((s.length - 16.0).abs() < 1e-5);
        let mut inst_like = instance();
        apply(&mut inst_like, &d, &s);
        assert_eq!(inst_like.stretch, ClipStretch::Ratio(2.0));
        assert_eq!(
            inst_like.placement.length,
            PlacementLength::Pinned(s.length)
        );
        assert_eq!(inst_like.placement.trim_start, s.trim_start);
    }

    #[test]
    fn the_ratio_is_clamped_and_the_end_stops_there() {
        let s = stretched(&drag(GripSide::Right), 100.0, grid(), true);
        assert_eq!(s.ratio, 8.0);
        assert!((s.length - 64.0).abs() < 1e-4, "the end stops at the clamp");
        let s = stretched(&drag(GripSide::Left), 100.0, grid(), true);
        assert!(s.ratio >= 0.125);
        let s = stretched(&drag(GripSide::Right), -7.5, grid(), false);
        assert_eq!(s.ratio, 0.125);
        assert!((s.length - 1.0).abs() < 1e-5);
        // Tuned an octave up as on tape: 10 of its 20 beats, an eighth of the sample at least.
        let mut inst = instance();
        (inst.edits.tune_cents, inst.edits.keep_length) = (1200, false);
        let map = crate::tempo_map::TempoMap::flat(120.0);
        let d = StretchDrag::begin(&inst, &library(10.0), &map, GripSide::Right);
        assert_eq!(d.length, 10.0);
        let s = stretched(&d, -9.9, grid(), false);
        assert_eq!((s.ratio, s.length), (0.25, 2.5));
    }

    #[test]
    fn the_end_snaps_to_the_grid_and_the_precision_modifier_frees_it() {
        let d = drag(GripSide::Right);
        let snapped = stretched(&d, 1.3, grid(), true);
        assert!((snapped.start_beat + snapped.length - 13.0).abs() < 1e-5);
        let free = stretched(&d, 1.3, grid(), false);
        assert!((free.start_beat + free.length - 13.3).abs() < 1e-4);
    }

    #[test]
    fn the_readout_names_ratio_tempo_and_bars() {
        // 10 beats at 120 bpm in 4/4: 2.5 bars.
        assert_eq!(
            readout(1.2, 1.2, Some(100.0), 10.0, 120.0, 4.0),
            "×1.20 · 100.0 → 83.3 BPM · 2.5 bars"
        );
        let untold = readout(1.2, 1.2, None, 10.0, 120.0, 4.0);
        assert_eq!(untold, "×1.20 · 2.5 bars");
        // Tuned an octave up as on tape.
        let taped = readout(1.2, 0.6, Some(100.0), 10.0, 120.0, 4.0);
        assert_eq!(taped, "×1.20 · 100.0 → 166.7 BPM · 2.5 bars");
    }

    #[test]
    fn a_snapped_stretch_end_stays_on_its_grid_line() {
        let song = 120.0_f32;
        let mut lib = library(10.0);
        lib.original_frames = Some((48_000, 480_000));
        let frame_beats = f64::from(song) / 60.0 / 48_000.0;
        for start in [ClipStretch::Ratio(1.0), ClipStretch::ToTempo] {
            for delta in [0.3_f32, 1.7, 5.2, -2.4, 9.1] {
                let mut inst = instance();
                inst.stretch = start;
                let d = StretchDrag::begin(
                    &inst,
                    &lib,
                    &crate::tempo_map::TempoMap::flat(f64::from(song)),
                    GripSide::Right,
                );
                let s = stretched(&d, delta, grid(), true);
                let mut moved = inst.clone();
                apply(&mut moved, &StretchDrag { pinned: false, ..d }, &s);
                let ratio = moved.stretch.ratio(lib.tempo_bpm, song);
                let q = f64::from(crate::clip_mix::ratio_q(ratio));
                assert_eq!(ratio, q / f64::from(crate::clip_mix::RATIO_Q_ONE));
                // The played end is the rule's length from the quantised ratio.
                let end = f64::from(moved.length_beats(
                    std::slice::from_ref(&lib),
                    &crate::tempo_map::TempoMap::flat(f64::from(song)),
                ));
                let frames = (480_000.0 * q / f64::from(crate::clip_mix::RATIO_Q_ONE)).round();
                assert!(
                    (end - frames * frame_beats).abs() <= frame_beats,
                    "delta {delta}"
                );
                // And that is the grid line the drag snapped to, to the rounding of the
                // ratio (a 1/65536 step is a few frames on a 10 s loop).
                let line = f64::from(s.start_beat + s.length);
                assert!(
                    (end - line).abs() <= 4.0 * frame_beats,
                    "delta {delta}: {end} vs {line}"
                );
            }
        }
    }

    #[test]
    fn the_drawn_length_equals_the_resolved_length() {
        for ratio in [0.25_f32, 0.5, 0.8333, 1.0, 1.2, 2.0, 4.0] {
            let lib = library(10.0);
            let mut inst = instance();
            inst.stretch = ClipStretch::Ratio(ratio);
            let resolved = crate::clip_mix::resolve_track_with(
                &[inst.clone()],
                std::slice::from_ref(&lib),
                &crate::tempo_map::TempoMap::flat(120.0),
                48_000,
                false,
                |c, r| Some(c.source_secs(r)),
            );
            let r = f64::from(ratio);
            let drawn_beats =
                lib.natural_length_beats(inst.stretch.ratio(lib.tempo_bpm, 120.0), 120.0);
            let spb = source_secs_per_beat(120.0, r);
            // The overview's whole source is shown across exactly the resolved clip.
            assert!(
                (drawn_beats * spb - lib.natural_length_secs).abs() < 1e-3,
                "ratio {ratio}"
            );
            assert!(
                (resolved[0].end_beat - resolved[0].start_beat - f64::from(drawn_beats)).abs()
                    < 1e-4,
                "ratio {ratio}"
            );
        }
    }

    #[test]
    fn a_stretch_drag_under_a_ramp_lands_where_the_pointer_is() {
        let map = crate::tempo_map::test_ramp_map();
        let no_snap = grid();
        let drawn_end = |start: f32, len: f32| {
            f64::from(start) + map.drawn_len_beats(f64::from(start), f64::from(len))
        };
        let mut d = drag(GripSide::Right);
        d.start_beat = 2.0;
        d.length = 5.0;
        d.trim_start = 1.0;
        let old_end = drawn_end(d.start_beat, d.length);
        let s = stretched_on_map(&map, &d, 3.0, no_snap, false);
        assert_eq!(s.start_beat, 2.0);
        let end = drawn_end(s.start_beat, s.length);
        assert!((end - (old_end + 3.0)).abs() < 1e-3, "{end} vs {old_end}");
        // The left grip moves the start to the pointer and keeps the drawn end.
        let mut d = drag(GripSide::Left);
        d.start_beat = 2.0;
        d.length = 5.0;
        d.trim_start = 1.0;
        let old_end = drawn_end(d.start_beat, d.length);
        let s = stretched_on_map(&map, &d, 4.0, no_snap, false);
        assert!(
            (f64::from(s.start_beat) - 6.0).abs() < 1e-3,
            "{}",
            s.start_beat
        );
        let end = drawn_end(s.start_beat, s.length);
        assert!((end - old_end).abs() < 1e-3, "{end} vs {old_end}");
        // Flat: unchanged.
        let flat = crate::tempo_map::TempoMap::flat(100.0);
        let d = drag(GripSide::Right);
        assert_eq!(
            stretched_on_map(&flat, &d, 4.0, no_snap, true),
            stretched(&d, 4.0, no_snap, true)
        );
    }
}
