//! Performed notes kept between frames, so a frame in which nothing changed performs nothing:
//! each open piano roll's played view, and the song build's placements (`publish_midi_notes`,
//! which also rebuilds while a take, a Groovebox Play or a song pattern runs).

use crate::audio::CurvedNote;
use crate::midi_clip::{MidiClip, NoteKey};
use crate::midi_performance::PlayedNotes;
use crate::MidiClipInstance;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

// Tests: how many times this thread performed a placement for the song, and built a played view.
#[cfg(test)]
thread_local! {
    pub(crate) static PLACEMENT_PERFORMS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    pub(crate) static PLAYED_VIEW_BUILDS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

#[derive(Default)]
pub(crate) struct PerformedNotes {
    /// The played view of each open piano roll whose panel changes its notes, by clip id.
    played_views: HashMap<u64, PlayedView>,
    /// The last song build's placements, each by instance id and [`placement_key`]. Behind a
    /// `RefCell` because the song build reads the app by shared reference.
    placements: RefCell<HashMap<(u64, u64), Vec<CurvedNote>>>,
}

struct PlayedView {
    /// The clip's `expansion_key` (the project's key in it while the clip reads it), the pass
    /// and the bar length it was built for.
    key: u64,
    notes: PlayedNotes,
}

impl PerformedNotes {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Keeps a played view for each `(clip, pass)` in `shown`, built only when the clip's
    /// content or performance, the pass or the bar length changed; every other view is
    /// dropped.
    pub(crate) fn refresh_played_views<'a>(
        &mut self,
        shown: impl Iterator<Item = (&'a MidiClip, u32)>,
        beats_per_bar: f32,
        key: NoteKey,
    ) {
        let mut kept = HashMap::new();
        for (clip, pass) in shown {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            clip.expansion_key(key, &mut hasher);
            (pass, beats_per_bar.to_bits()).hash(&mut hasher);
            let view_key = hasher.finish();
            let view = match self.played_views.remove(&clip.id) {
                Some(view) if view.key == view_key => view,
                _ => {
                    #[cfg(test)]
                    PLAYED_VIEW_BUILDS.with(|b| b.set(b.get() + 1));
                    PlayedView {
                        key: view_key,
                        notes: crate::played_notes(clip, beats_per_bar, pass, key),
                    }
                }
            };
            kept.insert(clip.id, view);
        }
        self.played_views = kept;
    }

    /// The played view [`Self::refresh_played_views`] keeps for `clip_id`.
    pub(crate) fn played_view(&self, clip_id: u64) -> Option<&PlayedNotes> {
        self.played_views.get(&clip_id).map(|v| &v.notes)
    }

    /// One song build's way to the placements' performed notes.
    pub(crate) fn placement_build(&self) -> PlacementBuild<'_> {
        PlacementBuild {
            memo: &self.placements,
            used: HashMap::new(),
        }
    }

    /// How many placements the memo holds.
    #[cfg(test)]
    pub(crate) fn placement_count(&self) -> usize {
        self.placements.borrow().len()
    }
}

/// The placements one song build asks for, each taken from the memo or performed; `finish`
/// makes them the memo, so it never holds a placement the song no longer has.
pub(crate) struct PlacementBuild<'a> {
    memo: &'a RefCell<HashMap<(u64, u64), Vec<CurvedNote>>>,
    used: HashMap<(u64, u64), Vec<CurvedNote>>,
}

impl PlacementBuild<'_> {
    /// The notes `instance` plays in the song (`instance_performed_notes`).
    pub(crate) fn notes(
        &mut self,
        instance: &MidiClipInstance,
        midi_library: &[MidiClip],
        beats_per_bar: f32,
        note_key: NoteKey,
    ) -> &[CurvedNote] {
        let key = (
            instance.id,
            placement_key(instance, midi_library, beats_per_bar, note_key),
        );
        let memo = self.memo;
        self.used.entry(key).or_insert_with(|| {
            memo.borrow_mut().remove(&key).unwrap_or_else(|| {
                #[cfg(test)]
                PLACEMENT_PERFORMS.with(|b| b.set(b.get() + 1));
                crate::instance_performed_notes(instance, midi_library, beats_per_bar, note_key)
            })
        })
    }

    pub(crate) fn finish(self) {
        *self.memo.borrow_mut() = self.used;
    }
}

/// Everything a placement's performed notes are built from besides its id: the clip it
/// places, its start, trim and length, the bar length, and the clip's `expansion_key` (with
/// the project's `key` while the clip reads it).
fn placement_key(
    instance: &MidiClipInstance,
    midi_library: &[MidiClip],
    beats_per_bar: f32,
    key: NoteKey,
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    instance.midi_id.hash(&mut hasher);
    instance.placement.hash_into(&mut hasher);
    beats_per_bar.to_bits().hash(&mut hasher);
    match midi_library.iter().find(|c| c.id == instance.midi_id) {
        Some(clip) => clip.expansion_key(key, &mut hasher),
        None => u8::MAX.hash(&mut hasher),
    }
    hasher.finish()
}
