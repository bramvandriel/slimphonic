//! One stack of track rows, drawn the same way wherever it sits: the song's rows in the
//! scrolling list, a Reference track's rows in the pinned strip below it
//! (`track_layout::Segment`). The row painters are the shared ones (`row.rs`, `header.rs`);
//! this file only walks a segment's rows and places them from the one layout pass.

use super::{header, row, RowCtx};
use crate::track_layout::{HeightState, Segment, TrackLayout};
use crate::Track;
use eframe::egui;

/// What drawing a segment leaves for the rest of the pane.
#[derive(Default)]
pub(super) struct SegmentRows {
    /// Every row in its drawn state, on screen or not: the drop indicator finds its slots
    /// among them and the rubber band the rows it spans.
    pub row_rects: Vec<(u64, egui::Rect)>,
    /// The same rows without their take rows: what the Cut tool and the selection box hit.
    pub lane_rects: Vec<(u64, egui::Rect)>,
    /// Collapsed rows' click bands, `(track index, band)`, handled after every row.
    pub collapsed_bands: Vec<(usize, egui::Rect)>,
    /// `(row_rect, lane_rect)` per drawn row, for tests.
    #[cfg(test)]
    pub drawn: Vec<(egui::Rect, egui::Rect)>,
}

/// Draws every visible row of `segment`, the rows stacked from `origin` as the layout says.
pub(super) fn draw_segment_rows(
    ui: &mut egui::Ui,
    tracks: &mut [Track],
    layout: &TrackLayout,
    segment: Segment,
    origin: egui::Pos2,
    width: f32,
    row: &mut RowCtx<'_>,
) -> SegmentRows {
    let on_screen = ui.clip_rect();
    let mut out = SegmentRows::default();
    for (i, track) in tracks.iter_mut().enumerate() {
        let Some(layout) = layout.row(i).copied() else {
            continue;
        };
        if layout.segment != segment || !layout.visible() {
            continue;
        }
        let rect = layout.rect(origin, width);
        out.row_rects.push((track.id, rect));
        out.lane_rects.push((
            track.id,
            rect.with_max_y(rect.bottom() - layout.takes_height),
        ));
        // A row being renamed stays drawn, so its text field keeps the focus while scrolled
        // away.
        if !on_screen.intersects(rect) && !row.track_rename.is(&track.id) {
            continue;
        }
        // The lane part of the row: the take rows under it are drawn by the lane.
        row.row_height = rect.height() - layout.takes_height;
        let builder = egui::UiBuilder::new()
            .id_salt(("track_row", track.id))
            .max_rect(rect);
        ui.scope_builder(builder, |ui| {
            let click = layout.click_rect(origin, width);
            if layout.state == HeightState::Collapsed {
                // The ordinary row at 3 px: no header, and a lane that only paints. A click
                // on it selects, a second one expands.
                row::draw_row_background(ui, i, track, rect, rect, row);
                let _lane_rect = row::draw_collapsed_lane(ui, track, rect, row);
                out.collapsed_bands.push((i, click));
                #[cfg(test)]
                out.drawn.push((rect, _lane_rect));
            } else {
                row::draw_row_background(ui, i, track, rect, click, row);
                if layout.takes_height > 0.0 {
                    // The take rows take the press the background would turn into a track drag.
                    let band = rect.with_min_y(rect.bottom() - layout.takes_height);
                    let id = ui.id().with(("take_band", i));
                    if ui
                        .interact(band, id, egui::Sense::click_and_drag())
                        .clicked()
                    {
                        row::selection_click(ui, i, row);
                    }
                }
                let lane_rect = row::draw_row_content(ui, i, track, rect, row);
                #[cfg(test)]
                out.drawn.push((rect, lane_rect));
                // The take rows take no drop: the targets see the row without them.
                let drop_rect = rect.with_max_y(rect.bottom() - layout.takes_height);
                row::draw_row_drop_targets(ui, i, track.kind, track.id, drop_rect, lane_rect, row);
                // Last, over the lane and its clips, so a hovered button wins its gestures.
                if row.selection.contains(track.id) {
                    // A reference row has the collapsed and the normal height only.
                    if let Some(step) = header::draw_height_buttons(
                        ui,
                        header::RowId::Track(track.id),
                        rect,
                        layout.state,
                        row.layout_config.standard_height,
                        !track.kind.is_outside_mix(),
                    ) {
                        row.actions.height_step = Some((track.id, step));
                    }
                }
            }
        });
    }
    out
}

/// The clicks on Collapsed rows' bands, registered after every row of the pane so a band wins
/// over its neighbours' edges.
pub(super) fn collapsed_band_clicks(
    ui: &mut egui::Ui,
    tracks: &[Track],
    bands: Vec<(usize, egui::Rect)>,
    row: &mut RowCtx<'_>,
) {
    for (i, band) in bands {
        let Some(track) = tracks.get(i) else {
            continue;
        };
        let selected = row.selection.contains(track.id);
        match row::collapsed_row_clicks(
            ui,
            header::RowId::Track(track.id),
            track.name.as_str(),
            band,
            selected,
        ) {
            Some(row::CollapsedClick::Expand) => row.actions.expand_collapsed = Some(track.id),
            Some(row::CollapsedClick::Select(mods)) => {
                row.actions.click_track_idx = Some((i, mods))
            }
            None => {}
        }
    }
}
