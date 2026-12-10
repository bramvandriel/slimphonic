//! Named song sections: spans on the common timeline (intro, verse ...), never overlapping,
//! gaps allowed.
//!
//! A section is a placed clip with no content behind it, as the loop range is: a [`Placement`]
//! with a pinned length inside a [`Section`] that implements [`PlacedClip`], so the lane
//! moves and trims it with the clips' own code (`InstanceDragState`, `resize_placement`,
//! `snapped_start`) and hands the result to [`clamp_edit`], which keeps it off its neighbours.
//! The list is kept sorted by start. Pure rules, no app types.
// Nothing but the tests calls these until the lane (unit S1b) does; that unit deletes this line.
#![cfg_attr(not(test), expect(dead_code))]

use crate::clip_placement::{InstanceDragKind, PlacedClip, Placement, PlacementLength};
use crate::span_edit::MIN_UNSNAPPED_SPAN;
use eframe::egui::Color32;

/// How long a new section is at most, in bars.
const DEFAULT_BARS: f32 = 8.0;

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Section {
    pub id: u64,
    /// Pinned length, no trim.
    pub placement: Placement,
    pub name: String,
    /// The user's colour; `None` takes the name's (`name_color::color_for_name`).
    pub color: Option<Color32>,
}

impl Section {
    pub(crate) fn new(id: u64, start: f32, length: f32, name: String) -> Self {
        Self {
            id,
            placement: Placement {
                start_beat: start,
                trim_start: 0.0,
                length: PlacementLength::Pinned(length),
            },
            name,
            color: None,
        }
    }

    pub(crate) fn start(&self) -> f32 {
        self.placement.start_beat
    }

    pub(crate) fn end(&self) -> f32 {
        self.placement.end_beat(0.0)
    }
}

impl PlacedClip for Section {
    fn id(&self) -> u64 {
        self.id
    }
    fn set_id(&mut self, id: u64) {
        self.id = id;
    }
    fn placement(&self) -> &Placement {
        &self.placement
    }
    fn placement_mut(&mut self) -> &mut Placement {
        &mut self.placement
    }
    fn has_content_bounds(&self) -> bool {
        false
    }
}

/// The section holding `beat` (`[start, end)`).
pub(crate) fn section_at(list: &[Section], beat: f32) -> Option<&Section> {
    list.iter().find(|s| s.placement.contains(beat, 0.0))
}

/// The length of a new section starting at `start`: up to the next section's start or
/// eight bars, whichever is shorter. `None` inside a section or with less room than `min_len`.
pub(crate) fn create_span(
    list: &[Section],
    start: f32,
    bar_beats: f32,
    min_len: f32,
) -> Option<f32> {
    if section_at(list, start).is_some() {
        return None;
    }
    let next = list.iter().map(Section::start).filter(|&s| s > start);
    let length = (next.fold(f32::MAX, f32::min) - start).min(DEFAULT_BARS * bar_beats);
    (length >= min_len).then_some(length)
}

/// Section `id` as the lane's edit wants it (`wanted`: the result of a move or a resize
/// applied to the section as it stands), kept between its neighbours and beat 0, at least
/// `min_len` long. `grab` is the edge dragged, `None` for a move, which keeps the length.
pub(crate) fn clamp_edit(
    list: &[Section],
    id: u64,
    wanted: Placement,
    grab: Option<InstanceDragKind>,
    min_len: f32,
) -> Placement {
    let own = list
        .iter()
        .find(|s| s.id == id)
        .map_or(wanted.start_beat, Section::start);
    let others = || list.iter().filter(|s| s.id != id);
    let floor = others()
        .filter(|s| s.start() < own)
        .map(Section::end)
        .fold(0.0, f32::max);
    let ceiling = others()
        .filter(|s| s.start() > own)
        .map(Section::start)
        .fold(f32::MAX, f32::min);
    let (start, end) = (wanted.start_beat, wanted.end_beat(0.0));
    let length = (end - start).max(min_len);
    let (start, end) = match grab {
        None => {
            let start = start.min(ceiling - length).max(floor);
            (start, start + length)
        }
        Some(InstanceDragKind::ResizeLeft) => (start.max(floor).min(end - min_len), end),
        Some(InstanceDragKind::ResizeRight) => (start, end.min(ceiling).max(start + min_len)),
    };
    Placement {
        start_beat: start,
        trim_start: 0.0,
        length: PlacementLength::Pinned(end - start),
    }
}

/// Puts `section` into the list at its place by start.
pub(crate) fn insert_sorted(list: &mut Vec<Section>, section: Section) {
    let at = list.partition_point(|s| s.start() < section.start());
    list.insert(at, section);
}

/// Sorts a loaded list by start and drops each section that overlaps an earlier one or is
/// shorter than any span may be.
pub(crate) fn keep_usable(list: &mut Vec<Section>) {
    list.sort_by(|a, b| a.start().total_cmp(&b.start()));
    let mut end = 0.0;
    list.retain(|s| {
        let usable = s.end() - s.start() >= MIN_UNSNAPPED_SPAN && s.start() >= end;
        if usable {
            end = s.end();
        }
        usable
    });
}

#[cfg(test)]
mod tests;
