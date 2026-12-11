//! A take row's header: the take's name in the track name pill and the "hear this take" speaker
//! (`TracksView::heard_take`), in the header column at the row's height.

use super::header::{draw_track_name_button, track_color};
use super::lane_draw::SampleClips;
use super::row::{selection_click, RowCtx};
use crate::app_state::HeardTake;
use crate::ui::icons::{paint_icon, PaintedIcon};
use crate::{
    texts, SampleClipInstance, Track, HEADER_GUTTER_WIDTH, INPUT_KNOB_COL_WIDTH, KNOB_SIZE,
    MUTE_COL_WIDTH,
};
use eframe::egui;

/// What a take's name shows: the last token of a name we generated (`<anything> take <6 digits>
/// <2 digits><optional lowercase letter>`), any other name in full.
fn shown_name(name: &str) -> &str {
    let tokens: Vec<&str> = name.split_whitespace().collect();
    let [.., _, "take", date, last] = tokens[..] else {
        return name;
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let (number, letter) = last.split_at(last.len().min(2));
    let generated = date.len() == 6
        && digits(date)
        && number.len() == 2
        && digits(number)
        && (letter.is_empty()
            || letter.bytes().all(|b| b.is_ascii_lowercase()) && letter.len() == 1);
    if generated {
        last
    } else {
        name
    }
}

/// The row's name: the shown name of its clips (`(library name, start beat, end beat)`) when
/// they all give one, else that of the clip under `playhead_beat`, or the nearest to it.
pub(super) fn take_row_name(clips: &[(&str, f64, f64)], playhead_beat: f64) -> String {
    let Some(first) = clips.first() else {
        return String::new();
    };
    if clips.iter().all(|c| shown_name(c.0) == shown_name(first.0)) {
        return shown_name(first.0).to_string();
    }
    let distance = |c: &&(&str, f64, f64)| (c.1 - playhead_beat).max(playhead_beat - c.2).max(0.0);
    let nearest = clips
        .iter()
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        .unwrap_or(first);
    shown_name(nearest.0).to_string()
}

/// The headers of the first `shown` take rows under the lane `lane_rect`, in the header column
/// (from the row's left edge to the lanes'), and the heard take's upkeep: the lit row's ids
/// follow its clips, and the state clears when no row holds them any more.
/// A click on the name selects the track; nothing else of a track's header is here.
pub(super) fn draw_take_row_headers(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    (takes, shown): (&crate::clip_mix::TakeRows, usize),
    clips: &SampleClips,
    row: &mut RowCtx<'_>,
) {
    let first_row = egui::Rect::from_min_size(
        egui::pos2(row.row_left, lane_rect.bottom()),
        egui::vec2(
            lane_rect.left() - row.row_left,
            row.layout_config.standard_height,
        ),
    );
    let heard = row.heard_take.filter(|h| h.track_id == track.id);
    let mut lit_found = false;
    for (k, members) in takes.rows.iter().enumerate().take(shown) {
        let held: Vec<&SampleClipInstance> = members
            .iter()
            .filter_map(|&(at, _)| clips.instances.get(at))
            .collect();
        let ids: Vec<u64> = held.iter().map(|c| c.id).collect();
        let spans: Vec<(&str, f64, f64)> = held
            .iter()
            .filter_map(|inst| {
                let r = clips.resolved.iter().find(|r| r.id == inst.id)?;
                let lib = clips.library.iter().find(|c| c.id == inst.sample_id)?;
                Some((lib.name.as_str(), r.start_beat, r.end_beat))
            })
            .collect();
        let name = take_row_name(&spans, f64::from(row.playhead_beats));
        let lit = heard.is_some_and(|h| ids.iter().any(|id| h.instance_ids.contains(id)));
        lit_found |= lit;
        if lit && heard.is_some_and(|h| h.instance_ids != ids) {
            row.actions.hear_take = Some(Some(HeardTake {
                track_id: track.id,
                instance_ids: ids.clone(),
            }));
        }
        let rect = first_row.translate(egui::vec2(0.0, k as f32 * first_row.height()));
        let builder = egui::UiBuilder::new().max_rect(rect);
        ui.scope_builder(builder, |ui| {
            crate::row_frame(ui, rect.height(), |ui| {
                ui.allocate_exact_size(
                    egui::vec2(HEADER_GUTTER_WIDTH + INPUT_KNOB_COL_WIDTH, KNOB_SIZE),
                    egui::Sense::hover(),
                );
                if draw_track_name_button(ui, false, track_color(track), &name, None, None)
                    .clicked()
                {
                    selection_click(ui, i, row);
                }
                let speaker = crate::ui::widgets::daw_toggle_button_painted(
                    ui,
                    egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE),
                    lit,
                    crate::theme::palette().selection_stroke,
                    |painter, rect, color| {
                        paint_icon(
                            painter,
                            egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(16.0)),
                            PaintedIcon::Speaker,
                            color,
                        )
                    },
                )
                .on_hover_text(texts::text("tracks.hear_take"));
                if speaker.clicked() {
                    row.actions.hear_take = Some((!lit).then_some(HeardTake {
                        track_id: track.id,
                        instance_ids: ids,
                    }));
                }
            });
        });
    }
    // Rows folded away (`shown` 0) still exist; only a track with no rows at all clears.
    if heard.is_some() && !lit_found && (shown > 0 || track.view.take_rows == 0) {
        row.actions.hear_take = Some(None);
    }
}
