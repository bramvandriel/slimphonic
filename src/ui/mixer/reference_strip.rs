//! The Mixer's rows of one `track_layout::Segment`, and the Reference tracks' part of it: the
//! strip pinned directly above the Master pane, row for row level with the Tracks pane's strip
//! (Tracks pads its strip's floor by `MASTER_PANE_LINE_OFFSET`, the amount Master's pane sticks
//! out above the effects pane), and the always-drawn rope from a reference's OUT to Master.

use super::{draw_mixer_row, MixerFrame};
use crate::track_layout::{Segment, TrackLayout};
use crate::{DragPayload, Track};
use eframe::egui;

/// Where a drawn row went, for the carried-effect drop and the tests.
#[derive(Default)]
pub(super) struct MixerRows {
    /// `(track id, kind, rect)` of every drawn strip, on screen or not.
    pub effect_rows: Vec<(u64, crate::TrackKind, egui::Rect)>,
    /// `(track id, drawn row rect)`, for the row-alignment tests.
    #[cfg(test)]
    pub probe: Vec<(u64, egui::Rect)>,
}

/// Draws every visible row of `segment` at its place from the one layout pass, whether it is
/// on screen or not (a rope to an off-screen track still needs its endpoint).
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_mixer_segment(
    ui: &mut egui::Ui,
    tracks: &mut [Track],
    layout: &TrackLayout,
    segment: Segment,
    (origin, width): (egui::Pos2, f32),
    standard_height: f32,
    dragging: &mut Option<DragPayload>,
    frame: &mut MixerFrame,
    out: &mut MixerRows,
) {
    for (i, track) in tracks.iter_mut().enumerate() {
        let Some(layout) = layout.row(i).copied() else {
            continue;
        };
        if layout.segment != segment || !layout.visible() {
            continue;
        }
        let rect = layout.rect(origin, width);
        out.effect_rows.push((track.id, track.kind, rect));
        let already_selected = frame.selected_source_id == Some(track.id);
        let builder = egui::UiBuilder::new()
            .id_salt(("mixer_row", track.id))
            .max_rect(rect);
        let _row_rect = ui
            .scope_builder(builder, |ui| {
                draw_mixer_row(
                    ui,
                    i,
                    track,
                    (rect, layout.state, standard_height),
                    already_selected,
                    dragging,
                    frame,
                )
            })
            .inner;
        #[cfg(test)]
        out.probe.push((track.id, _row_rect));
    }
}

/// The cable from each reference's OUT jack to Master's IN, always drawn: it is computed (a
/// reference has no other), so it has no pluck handle, no eraser and no gain disc.
pub(super) fn draw_reference_ropes(
    painter: &egui::Painter,
    tracks: &[Track],
    frame: &MixerFrame,
    right_limit: f32,
) {
    let Some(to) = frame.master_endpoint_pos.map(|p| p.input) else {
        return;
    };
    for track in tracks.iter().filter(|t| t.kind.is_outside_mix()) {
        let Some(from) = frame
            .track_endpoint_positions
            .get(&track.id)
            .and_then(|p| p.output)
        else {
            continue;
        };
        // Dimmed like every cable that carries signal nobody hears (gain 0).
        super::draw_rope(
            painter,
            from,
            to,
            super::track_color(track).gamma_multiply(0.3),
            0.0,
            1.0,
            super::RopeTaper::STANDARD,
            right_limit,
        );
    }
}
