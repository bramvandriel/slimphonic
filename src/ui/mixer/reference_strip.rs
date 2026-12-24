//! The Mixer's rows of one `track_layout::Segment`, and the Reference tracks' part of it: the
//! strip pinned directly above the Master pane, row for row level with the Tracks pane's strip
//! (the Mixer pads its strip's floor, `strip_floor`).

use super::{draw_mixer_row, MixerFrame};
use crate::track_layout::{Segment, TrackLayout};
use crate::{DragPayload, Track};
use eframe::egui;

/// Where a drawn row went, for the carried-effect drop and the tests.
#[derive(Default)]
pub(super) struct MixerRows {
    /// `(track id, rect)` of every drawn strip, on screen or not.
    pub effect_rows: Vec<(u64, egui::Rect)>,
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
        out.effect_rows.push((track.id, rect));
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
