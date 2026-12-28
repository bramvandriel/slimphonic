//! One stack of track rows, drawn the same way wherever it sits: the song's rows in the
//! scrolling list, a Reference track's rows in the pinned strip below it
//! (`track_layout::Segment`). The row painters are the shared ones (`row.rs`, `header.rs`);
//! this file only walks a segment's rows and places them from the one layout pass.

use super::lane_gestures::LaneClips;
use super::{header, row, RowCtx};
use crate::track_layout::{HeightState, Segment, TrackLayout};
use crate::Track;
use eframe::egui;

/// A row the Cut tool sees, with its track's id: `Heard` is the whole track, silent clips too,
/// `Layer` one layer row, `Empty` an unfolded track's lane, where there is nothing to cut.
pub(super) type CutRow = (u64, LaneClips, egui::Rect);

/// What drawing a segment leaves for the rest of the pane.
#[derive(Default)]
pub(super) struct SegmentRows {
    /// Every row in its drawn state, on screen or not: the drop indicator finds its slots
    /// among them and the rubber band the rows it spans.
    pub row_rects: Vec<(u64, egui::Rect)>,
    /// What the Cut tool's line crosses, per drawn row.
    pub cut_rows: Vec<CutRow>,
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
        // A row being renamed stays drawn, so its text field keeps the focus while scrolled
        // away.
        if !on_screen.intersects(rect) && !row.track_rename.is(&track.id) {
            continue;
        }
        // The lane part: the row less its layer rows, which the lane, the header's band, the
        // drop highlight and the landing preview leave alone (the background keeps the whole
        // row, and the whole row takes a drop).
        let lane_part = egui::Rect::from_min_max(
            rect.min,
            egui::pos2(rect.right(), rect.bottom() - layout.layers_height),
        );
        row.row_height = lane_part.height();
        row.strip_height = layout.strip_height;
        // Unfolded layers: the lane above the rows is empty, every clip is on its row.
        row.lane_clips = if layout.state != HeightState::Collapsed && track.view.layers_unfolded() {
            LaneClips::Empty
        } else {
            LaneClips::Heard
        };
        let mut cut_row = |lane, rect| out.cut_rows.push((track.id, lane, rect));
        if row.lane_clips == LaneClips::Empty {
            cut_row(LaneClips::Empty, lane_part);
            // Within the track's row, as they are drawn while the layers' height eases.
            for (k, layer) in row::open_layer_rows(track, lane_part, row) {
                let layer = layer.intersect(rect);
                if layer.is_positive() {
                    cut_row(LaneClips::Layer(k), layer);
                }
            }
        } else {
            cut_row(row.lane_clips, rect);
        }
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
                // While the layers' height eases the layer rows are taller than the row: they
                // never paint or take a press outside it.
                ui.set_clip_rect(ui.clip_rect().intersect(rect));
                row::draw_row_background(ui, i, track, rect, click, row);
                let lane_rect = row::draw_row_content(ui, i, track, lane_part, row);
                row::draw_layer_rows(ui, i, track, lane_part, row);
                #[cfg(test)]
                out.drawn.push((rect, lane_rect));
                row::draw_row_drop_targets(ui, i, track, rect, lane_rect, row);
                // Last, over the lane and its clips, so a hovered button wins its gestures.
                if row.selection.contains(track.id) {
                    if let Some(step) = header::draw_height_buttons(
                        ui,
                        header::RowId::Track(track.id),
                        rect,
                        layout.state,
                        row.layout_config.standard_height,
                        true,
                        segment,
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
