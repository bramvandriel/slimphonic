//! The envelope line and its vertical tension drag, shared by the LFO-macher editor's
//! fades and the Tracks lane's clip fades: both draw a fade as a polyline, find the one
//! under the pointer, and bend its tension by dragging up or down.

use eframe::egui;

use crate::midi_generator::GestureEdge;

/// How near the pointer must be to a fade's envelope to grab it, in points.
pub(crate) const ENVELOPE_GRAB: f32 = 7.0;
/// Tension per point of vertical drag: a hundred points sweep the whole range.
pub(crate) const TENSION_PER_POINT: f32 = 0.01;

/// A screen polyline of `steps + 1` points; `point_at` maps 0..=1 along the envelope to
/// its screen position.
pub(crate) fn envelope_polyline(
    steps: usize,
    point_at: impl Fn(f32) -> egui::Pos2,
) -> Vec<egui::Pos2> {
    (0..=steps)
        .map(|i| point_at(i as f32 / steps as f32))
        .collect()
}

/// The envelope whose line passes within `grab` of `pos`, the nearer one.
pub(crate) fn nearest_envelope<K: Copy>(
    lines: &[(K, Vec<egui::Pos2>)],
    pos: egui::Pos2,
    grab: f32,
) -> Option<K> {
    lines
        .iter()
        .filter_map(|(key, line)| {
            let distance = line
                .windows(2)
                .map(|w| distance_to_segment(pos, w[0], w[1]))
                .fold(f32::INFINITY, f32::min);
            (distance <= grab).then_some((*key, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(key, _)| key)
}

pub(crate) fn distance_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return (p - a).length();
    }
    let t = (((p - a).dot(ab)) / len2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// The tension after a vertical drag of `drag_dy` points (screen y grows downward): up
/// raises the curve, so a positive tension swells early.
pub(crate) fn tension_after_drag(current: f32, drag_dy: f32) -> f32 {
    (current - drag_dy * TENSION_PER_POINT).clamp(-1.0, 1.0)
}

/// The `GestureEdge` a change this frame would carry. Called every frame of a widget, changed
/// or not, so the remembered "a drag's undo step is open" flag ends with the drag: a change
/// outside a drag is one `Instant` step, the first changing frame of a drag opens a step
/// (`Begin`) and the rest fold into it (`Continue`).
pub(crate) fn track_gesture(
    ui: &egui::Ui,
    id: egui::Id,
    dragging: bool,
    changed: bool,
) -> GestureEdge {
    let open_id = id.with("open");
    let was_open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
    ui.memory_mut(|m| {
        m.data
            .insert_temp(open_id, dragging && (was_open || changed))
    });
    match (dragging, was_open) {
        (false, _) => GestureEdge::Instant,
        (true, false) => GestureEdge::Begin,
        (true, true) => GestureEdge::Continue,
    }
}
