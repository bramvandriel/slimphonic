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
    /// `KeyboardLayout::note_key`.
    pub key: Option<NoteKey>,
}

/// One heard clip on the lane, all in x: its box, where it is heard, and its names there.
struct Named {
    clip_rect: egui::Rect,
    heard: egui::Rangef,
    strip: NoteStrip,
}

/// Draws the names of `clips` in `strip`, the band under their lane `rect`, each clip's frame
/// opaque on `ground`, the lane's background: nothing of the lane shows through it.
pub(super) fn draw_note_strips(
    painter: &egui::Painter,
    rect: egui::Rect,
    strip: egui::Rect,
    view: TimelineView,
    clips: &SampleClips,
    names: NoteNames,
    ground: egui::Color32,
) {
    let named = named_clips(rect, view, clips, names, ground);
    for (i, clip) in named.iter().enumerate() {
        // Where two clips overlap neither writes, unless both read one name all along: then the
        // lower one, whose area runs on through the overlap, writes it for both.
        let others = named.iter().enumerate().filter(|&(j, _)| j != i);
        let empty = others.filter_map(|(j, other)| {
            let both = clip.heard.intersection(other.heard);
            let name = || name_along(&clip.strip.names, both);
            let same = || name().is_some() && name() == name_along(&other.strip.names, both);
            (both.span() > 0.0 && !(i < j && same())).then_some(both)
        });
        let end = egui::Rangef::point(clip.clip_rect.right());
        let mut gaps: Vec<_> = empty.chain([end]).collect();
        gaps.sort_by(|a, b| a.min.total_cmp(&b.min));
        let ys = clip.clip_rect.bottom()..=strip.bottom();
        let under = egui::Rect::from_x_y_ranges(clip.clip_rect.x_range(), ys);
        let mut from = under.left();
        for gap in gaps {
            let part = strip.with_min_x(from).with_max_x(gap.min);
            let part = part.intersect(painter.clip_rect());
            if part.width() > 0.0 {
                let painter = painter.with_clip_rect(part);
                paint_note_strip(&painter, under, &clip.strip, |x| x as f32);
            }
            from = from.max(gap.max);
        }
    }
}

/// The clips in view, lowest first, without those a clip above covers whole; one still waiting
/// for its analysis has no names.
fn named_clips(
    rect: egui::Rect,
    view: TimelineView,
    clips: &SampleClips,
    NoteNames { analyses, key }: NoteNames,
    ground: egui::Color32,
) -> Vec<Named> {
    let colour = clips.track_bg_color;
    // Of a whole file, so built once for all the pieces it was cut into.
    let mut built = std::collections::HashMap::new();
    let heard = clips.resolved.iter().filter_map(|r| {
        let inst = clips.instances.iter().find(|c| c.id == r.id)?;
        let sample = clips.library.iter().find(|c| c.id == inst.sample_id)?;
        let clip_rect = instance_box(inst, clips.library, clips.map, view, rect);
        if r.covered || !clip_rect.x_range().intersects(rect.x_range()) {
            return None;
        }
        let x = |beat: f32| view.beat_to_x(rect, beat);
        let heard = egui::Rangef::new(x(r.start_beat as f32), x(r.end_beat as f32));
        let tune = inst.edits.tune_cents;
        let areas =
            (built.entry((sample.id, tune))).or_insert_with(|| match analyses.of(&sample.path) {
                Analysis::Waiting => Vec::new(),
                _ => analyses.names(&sample.path, tune, key),
            });
        let ratio = inst.played_ratio(sample.tempo_bpm, clips.map);
        let mirrored = inst.reversed && sample.reversible();
        let mirrored_in = mirrored.then(|| sample.source_secs(ratio) as f32);
        let beats = ClipBeats::new(clips.map, inst.start_beat, inst.trim_start);
        let x_at = |secs: f64| {
            let beat = crate::time::beat_at_seconds(secs, beats.bpm) as f32;
            f64::from(x(beats.song_beat(beat)))
        };
        let names = areas.iter().filter_map(|area| {
            // The name itself is copied only where it is heard.
            let name = String::new();
            let placed = NamedArea { name, ..*area }.placed((1.0 / ratio) as f32, mirrored_in);
            let (from, to) = (x_at(placed.from), x_at(placed.to));
            let is_heard = from < heard.max.into() && to > heard.min.into();
            let name = is_heard.then(|| area.name.clone())?;
            Some(NamedArea { from, to, name })
        });
        let mut names: Vec<_> = names.collect();
        names.sort_by(|a, b| a.from.total_cmp(&b.from));
        Some(Named {
            clip_rect,
            heard,
            // As a clip's box where a fade cuts it: dark, outlined in the track's colour.
            strip: NoteStrip {
                names,
                tone: colour,
                fill: ground.blend(dark(colour)),
                text: colour,
            },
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
