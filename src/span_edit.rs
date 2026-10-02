//! The time-span editing every placed clip and every piano-roll note
//! shares: snapping a beat to the grid, the shortest a span may get, and
//! moving one edge with the other fixed. Clips add their trim offset on
//! top (`clip_placement`), notes their multi-selection fan-out
//! (`piano_roll::edit_ops`); identity, pitch, loops and the gesture state
//! machines stay with each kind.

/// The shortest a span may get with snapping off (Alt).
pub(crate) const MIN_UNSNAPPED_SPAN: f32 = 1.0 / 128.0;

/// `beat` rounded to the nearest of `grid_division` steps per beat when
/// `enabled`, else unchanged.
pub(crate) fn snap(beat: f32, grid_division: u32, enabled: bool) -> f32 {
    if !enabled {
        return beat;
    }
    let step = 1.0 / grid_division.max(1) as f32;
    (beat / step).round() * step
}

/// The shortest a span may get: one grid division while snapping, else
/// `MIN_UNSNAPPED_SPAN`.
pub(crate) fn min_span(grid_division: u32, snap_enabled: bool) -> f32 {
    if snap_enabled {
        1.0 / grid_division.max(1) as f32
    } else {
        MIN_UNSNAPPED_SPAN
    }
}

/// Moves a span's left edge by `delta` beats with its end fixed: the new
/// start snapped, never below beat 0, and never closer to the end than
/// `min_span` (or the span's own length, if already shorter). Returns
/// `(start, length)`.
pub(crate) fn resize_left(
    start: f32,
    length: f32,
    delta: f32,
    grid_division: u32,
    snap_enabled: bool,
) -> (f32, f32) {
    let end = start + length;
    let min_len = min_span(grid_division, snap_enabled).min(length.max(0.0));
    let new_start = snap(start + delta, grid_division, snap_enabled)
        .max(0.0)
        .min((end - min_len).max(0.0));
    (new_start, end - new_start)
}

/// Moves a span's right edge by `delta` beats with its start fixed: the
/// new end snapped, the length kept between `min_span` (or `max_length`,
/// if smaller) and `max_length`. Returns the new length.
pub(crate) fn resize_right(
    start: f32,
    length: f32,
    delta: f32,
    grid_division: u32,
    snap_enabled: bool,
    max_length: f32,
) -> f32 {
    let min_len = min_span(grid_division, snap_enabled).min(max_length.max(0.0));
    let end = snap(start + length + delta, grid_division, snap_enabled);
    (end - start).clamp(min_len, max_length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_rounds_to_the_grid_only_when_enabled() {
        assert_eq!(snap(1.13, 4, true), 1.25);
        assert_eq!(snap(1.13, 4, false), 1.13);
        assert_eq!(snap(1.13, 0, true), 1.0, "a zero division is one per beat");
    }

    #[test]
    fn the_left_edge_keeps_the_end_and_the_floor() {
        assert_eq!(resize_left(1.0, 2.0, 0.6, 4, true), (1.5, 1.5));
        // Never past the end minus one division, nor below beat 0.
        assert_eq!(resize_left(1.0, 2.0, 5.0, 4, true), (2.75, 0.25));
        assert_eq!(resize_left(1.0, 2.0, -5.0, 4, true), (0.0, 3.0));
        // A span already shorter than the floor can't grow negative.
        let (start, len) = resize_left(1.0, 0.1, 1.0, 4, true);
        assert!(start == 1.0 && (len - 0.1).abs() < 1e-6, "{start}, {len}");
    }

    #[test]
    fn the_right_edge_snaps_the_end() {
        let len = resize_right(0.1, 1.0, 0.5, 4, true, f32::MAX);
        assert!((0.1 + len - 1.5).abs() < 1e-6);
        assert_eq!(resize_right(0.0, 1.0, -5.0, 4, true, f32::MAX), 0.25);
        assert_eq!(resize_right(0.0, 1.0, 5.0, 4, true, 2.0), 2.0);
    }
}
