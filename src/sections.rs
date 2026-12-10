//! Named song sections: spans on the common timeline, never overlapping, gaps allowed; a
//! [`Placement`] with a pinned length, kept off its neighbours by [`clamp_edit`].
// Nothing but the tests calls these until the lane (unit S1b) does; that unit deletes this line.
#![cfg_attr(not(test), expect(dead_code))]

use crate::clip_placement::{InstanceDragKind, PlacedClip, Placement, PlacementLength};
use crate::span_edit::MIN_UNSNAPPED_SPAN;
use eframe::egui::Color32;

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

/// The first free run inside `[start, end)` at least `min_len` long, trimmed at the sections it
/// meets; `None` when there is none.
pub(crate) fn create_span(
    list: &[Section],
    start: f32,
    end: f32,
    min_len: f32,
) -> Option<(f32, f32)> {
    let mut from = start;
    let free = |from: f32, to: f32| (to - from >= min_len).then_some((from, to));
    for s in list.iter().filter(|s| s.end() > start) {
        if s.start() >= end {
            break;
        }
        if let Some(run) = free(from, s.start()) {
            return Some(run);
        }
        from = from.max(s.end());
    }
    free(from, end)
}

/// Section `id` as the lane's edit wants it (`wanted`: the result of a move or a resize
/// applied to the section as it stands), kept between its neighbours and beat 0, and at
/// least `min_len` long when resized (a neighbour wins over the minimum). `grab` is the edge
/// dragged, `None` for a move, which keeps the length.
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
    let length = end - start;
    let (start, end) = match grab {
        None => {
            let start = start.min(ceiling - length).max(floor);
            (start, start + length)
        }
        Some(InstanceDragKind::ResizeLeft) => (start.min(end - min_len).max(floor), end),
        Some(InstanceDragKind::ResizeRight) => (start, end.max(start + min_len).min(ceiling)),
    };
    Placement {
        start_beat: start,
        trim_start: 0.0,
        length: if grab.is_none() {
            wanted.length
        } else {
            PlacementLength::Pinned(end - start)
        },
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
