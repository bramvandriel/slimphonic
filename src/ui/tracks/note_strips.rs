//! The notes and chords under a lane's sample clips, in the note strip of an Expanded row
//! (`RowLayout::strip_height`): which names each clip has, where on the lane, and what stays
//! empty where two clips overlap. Painted by the sample display's `paint_note_strip`.

use super::clip_shape::instance_box;
use super::lane_draw::{dark, ClipBeats, SampleClips};
use super::TimelineView;
use crate::midi_clip::NoteKey;
use crate::sample_analysis::{Analysis, NamedArea, SampleAnalyses};
use crate::ui::widgets::{paint_note_strip, NoteStrip, NARROWEST};

/// Where the lanes' names come from.
#[derive(Clone, Copy)]
pub(super) struct NoteNames<'a> {
    pub analyses: &'a SampleAnalyses,
    pub key: NoteKey,
}

/// One heard clip on the lane, all in x: its box, where it is heard, and its names there.
struct Named {
    clip_rect: egui::Rect,
    heard: egui::Rangef,
    names: Vec<NamedArea>,
}

/// Draws the names of `clips` in `strip`, the band under their lane `rect`.
pub(super) fn draw_note_strips(
    painter: &egui::Painter,
    rect: egui::Rect,
    strip: egui::Rect,
    view: TimelineView,
    clips: &SampleClips,
    names: NoteNames,
) {
    let tone = dark(clips.track_bg_color);
    let named = named_clips(rect, view, clips, names);
    for (i, clip) in named.iter().enumerate() {
        // Where two clips overlap neither writes, unless both read one name all along: then the
        // lower one, whose area runs on through the overlap, writes it for both.
        let others = named.iter().enumerate().filter(|&(j, _)| j != i);
        let empty = others.filter_map(|(j, other)| {
            let both = clip.heard.intersection(other.heard);
            let name = name_along(&clip.names, both);
            let writes = i < j && name.is_some() && name == name_along(&other.names, both);
            (both.span() > 0.0 && !writes).then_some(both)
        });
        let end = egui::Rangef::point(clip.clip_rect.right());
        let mut gaps: Vec<_> = empty.chain([end]).collect();
        gaps.sort_by(|a, b| a.min.total_cmp(&b.min));
        let ys = clip.clip_rect.bottom()..=strip.bottom();
        let under = egui::Rect::from_x_y_ranges(clip.clip_rect.x_range(), ys);
        let names = clip.names.clone();
        let names = NoteStrip { names, tone };
        let mut from = under.left();
        for gap in gaps {
            let part = strip.with_min_x(from).with_max_x(gap.min);
            let part = part.intersect(painter.clip_rect());
            if part.width() > 0.0 {
                paint_note_strip(&painter.with_clip_rect(part), under, &names, |x| x as f32);
            }
            from = from.max(gap.max);
        }
    }
}

/// The heard clips in view, lowest first; one still waiting for its analysis has no names.
fn named_clips(
    rect: egui::Rect,
    view: TimelineView,
    clips: &SampleClips,
    NoteNames { analyses, key }: NoteNames,
) -> Vec<Named> {
    let heard = clips.resolved.iter().filter_map(|r| {
        let inst = clips.instances.iter().find(|c| c.id == r.id)?;
        let sample = clips.library.iter().find(|c| c.id == inst.sample_id)?;
        let clip_rect = instance_box(inst, clips.library, clips.map, view, rect);
        if !clip_rect.x_range().intersects(rect.x_range()) {
            return None;
        }
        let x = |beat: f32| view.beat_to_x(rect, beat);
        let heard = egui::Rangef::new(x(r.start_beat as f32), x(r.end_beat as f32));
        let mut names = analyses.names(&sample.path, inst.edits.tune_cents, key);
        if analyses.of(&sample.path) == Analysis::Waiting {
            names.clear();
        }
        let ratio = inst.played_ratio(sample.tempo_bpm, clips.map);
        let mirrored = inst.reversed && sample.reversible();
        let mirrored_in = mirrored.then(|| sample.source_secs(ratio) as f32);
        let beats = ClipBeats::new(clips.map, inst.start_beat, inst.trim_start);
        let x_at = |secs: f64| {
            let beat = crate::time::beat_at_seconds(secs, beats.bpm) as f32;
            f64::from(x(beats.song_beat(beat)))
        };
        for area in &mut names {
            let placed = area.clone().placed((1.0 / ratio) as f32, mirrored_in);
            (area.from, area.to) = (x_at(placed.from), x_at(placed.to));
        }
        names.retain(|a| a.from < f64::from(heard.max) && a.to > f64::from(heard.min));
        names.sort_by(|a, b| a.from.total_cmp(&b.from));
        Some(Named {
            clip_rect,
            heard,
            names,
        })
    });
    heard.collect()
}

/// The one name read all along `span`, if there is one; areas stop a little before the next
/// onset, so a gap the painter would bridge counts as none.
fn name_along(names: &[NamedArea], span: egui::Rangef) -> Option<&str> {
    let (mut at, mut name) = (span.min, None);
    for area in names {
        let (from, to) = (area.from as f32, area.to as f32);
        if to <= span.min || from >= span.max {
            continue;
        }
        if from - at > NARROWEST || name.is_some_and(|name| name != area.name) {
            return None;
        }
        (at, name) = (to, Some(area.name.as_str()));
    }
    name.filter(|_| span.max - at <= NARROWEST)
}
