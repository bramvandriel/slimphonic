//! Where a MIDI clip's own beats sit in the song, through one placement:
//! the piano roll's ruler greys the content that placement does not play
//! and the clip-play mapping (song beat <-> clip beat) is built on it.
//!
//! Pure: no app state, only the tracks and the library it is handed.
//! A loop-extended placement is audible in its first pass only (the first
//! occurrence of the content after the placement start); later passes are
//! repeats, not windows of their own.
//!
//! A placement that repeats its content by nature (a generator clip, whose
//! natural length is one cycle, or a looped clip whose placement reads past
//! its loop end) is instead the whole placement: the content axis is the
//! placement itself, from 0 to its length, so clip play spans it and the
//! engine's own wrap loops it, and a range selects a part of it.

use crate::app_midi::first_instance_of;
use crate::midi_clip::MidiClip;
use crate::Track;

/// The placement a clip is mapped through, with what the mapping reads.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ClipPlacement {
    pub track_id: u64,
    pub instance_id: u64,
    /// Song beat the placement starts at.
    pub start_beat: f32,
    /// The clip beat the placement starts reading at (`playing_trim`).
    pub playing_trim: f32,
    /// How many song beats the placement spans.
    pub effective_length: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ClipTime {
    pub placement: Option<ClipPlacement>,
    pub natural_length: f32,
    /// Where the first pass must end at the latest: the clip's loop end
    /// when the placement reads up to it (the content after it is never
    /// played), else the natural length.
    first_pass_limit: f32,
    /// The placement repeats its content by nature: the axis is the placement itself.
    repeats: bool,
}

impl ClipTime {
    /// The editor instance if its track and instance still exist and still
    /// place this clip, else the earliest placement, else none.
    pub(crate) fn resolve(
        tracks: &[Track],
        library: &[MidiClip],
        clip_id: u64,
        editor_instance: Option<(u64, u64)>,
        beats_per_bar: f32,
    ) -> Self {
        let Some(clip) = library.iter().find(|c| c.id == clip_id) else {
            return Self {
                placement: None,
                natural_length: 0.0,
                first_pass_limit: 0.0,
                repeats: false,
            };
        };
        let natural = clip.length_beats(beats_per_bar);
        let chosen = editor_instance
            .and_then(|(track_id, instance_id)| {
                let track = tracks.iter().find(|t| t.id == track_id)?;
                let inst = track
                    .midi_instances
                    .iter()
                    .find(|i| i.id == instance_id && i.midi_id == clip_id)?;
                Some((track_id, inst))
            })
            .or_else(|| {
                let inst = first_instance_of(tracks, clip_id)?;
                let track = tracks
                    .iter()
                    .find(|t| t.midi_instances.iter().any(|i| std::ptr::eq(i, inst)))?;
                Some((track.id, inst))
            });
        let placement = chosen.map(|(track_id, inst)| ClipPlacement {
            track_id,
            instance_id: inst.id,
            start_beat: inst.start_beat,
            playing_trim: crate::playing_trim(inst, clip),
            effective_length: inst.effective_length(library, beats_per_bar),
        });
        // A looped clip repeats once the placement reads past its loop end (Bram,
        // 2026-10-31: a clip looping its first half, placed a bar long, played the half and
        // then silence in clip play), as the engine plays it (`midi_clip::expand_notes`).
        let repeats = clip.generator.is_some()
            || match (clip.loop_region(), placement) {
                (Some(r), Some(p)) => {
                    p.effective_length > natural || p.playing_trim + p.effective_length > r.end
                }
                _ => false,
            };
        if let (true, Some(p)) = (repeats, placement) {
            return Self {
                placement: Some(ClipPlacement {
                    playing_trim: 0.0,
                    ..p
                }),
                natural_length: p.effective_length,
                first_pass_limit: p.effective_length,
                repeats: true,
            };
        }
        let limit = match (placement, clip.loop_region()) {
            (Some(p), Some(r)) if p.playing_trim < r.end => natural.min(r.end),
            _ => natural,
        };
        Self {
            placement,
            natural_length: natural,
            first_pass_limit: limit,
            repeats: false,
        }
    }

    /// Whether the content axis is the unrolled placement (a generator, or a looped clip
    /// read past its loop end) rather than the clip's own beats.
    pub(crate) fn repeats(&self) -> bool {
        self.repeats
    }

    /// The clip beats the placement plays in its first pass, `None` for an
    /// unplaced clip or a placement that reads nothing.
    pub(crate) fn audible(&self) -> Option<(f32, f32)> {
        let p = self.placement?;
        let end = self
            .first_pass_limit
            .min(p.playing_trim + p.effective_length);
        (end > p.playing_trim).then_some((p.playing_trim, end))
    }

    /// The song beat clip beat `beat` plays at, if the placement plays it.
    pub(crate) fn content_to_song(&self, beat: f32) -> Option<f32> {
        let p = self.placement?;
        let (start, end) = self.audible()?;
        (start..end)
            .contains(&beat)
            .then_some(p.start_beat + (beat - p.playing_trim))
    }

    /// The clip beat this placement plays at `song_beat`, if it does.
    pub(crate) fn song_to_content(&self, song_beat: f32) -> Option<f32> {
        let p = self.placement?;
        let (start, end) = self.audible()?;
        let content = p.playing_trim + (song_beat - p.start_beat);
        (start..end).contains(&content).then_some(content)
    }
}

impl ClipTime {
    /// The song beats the placement plays of the clip-local `range`: the
    /// part of it inside `audible`, `None` when they do not overlap.
    pub(crate) fn song_span(&self, range: (f32, f32)) -> Option<(f32, f32)> {
        let p = self.placement?;
        let (start, end) = self.audible()?;
        let (lo, hi) = (range.0.max(start), range.1.min(end));
        (hi > lo).then_some((
            p.start_beat + (lo - p.playing_trim),
            p.start_beat + (hi - p.playing_trim),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip_placement::{Placement, PlacementLength};
    use crate::MidiClipInstance;

    /// A one-bar (4/4) Schrittmacher cycle.
    fn generator_clip(id: u64) -> MidiClip {
        let mut clip = MidiClip::new(id, "G".to_string());
        clip.generator = Some(crate::midi_generator::GeneratorKind::Schrittmacher.init());
        clip.loop_end = 4.0;
        clip
    }

    /// A clip whose last note ends at beat 8: two 4/4 bars natural.
    fn clip_8_beats(id: u64) -> MidiClip {
        let mut clip = MidiClip::new(id, "C".to_string());
        clip.notes.push(crate::midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 7.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        clip
    }

    fn track_with(id: u64, instances: &[(u64, u64, f32, f32, PlacementLength)]) -> Track {
        let mut track = Track::new("T", crate::audio::TrackHandle::new(id), id);
        for &(instance_id, midi_id, start_beat, trim_start, length) in instances {
            track.midi_instances.push(MidiClipInstance {
                id: instance_id,
                midi_id,
                placement: Placement {
                    start_beat,
                    trim_start,
                    length,
                },
            });
        }
        track
    }

    fn resolve(tracks: &[Track], clip: MidiClip, from: Option<(u64, u64)>) -> ClipTime {
        let id = clip.id;
        ClipTime::resolve(tracks, &[clip], id, from, 4.0)
    }

    #[test]
    fn a_plain_placement_plays_the_whole_clip_at_its_start() {
        let tracks = [track_with(
            1,
            &[(1, 5, 10.0, 0.0, PlacementLength::FollowsClip)],
        )];
        let t = resolve(&tracks, clip_8_beats(5), None);
        assert_eq!(t.natural_length, 8.0);
        assert_eq!(t.audible(), Some((0.0, 8.0)));
        assert_eq!(t.content_to_song(3.0), Some(13.0));
        assert_eq!(t.song_to_content(13.0), Some(3.0));
        assert_eq!(t.song_to_content(9.0), None, "before the placement");
        assert_eq!(t.song_to_content(18.0), None, "at its end");
    }

    #[test]
    fn a_trimmed_placement_hides_the_front_of_the_clip() {
        let tracks = [track_with(
            1,
            &[(1, 5, 10.0, 2.0, PlacementLength::FollowsClip)],
        )];
        let t = resolve(&tracks, clip_8_beats(5), None);
        assert_eq!(t.audible(), Some((2.0, 8.0)));
        assert_eq!(t.content_to_song(2.0), Some(10.0));
        assert_eq!(t.content_to_song(1.0), None);
        assert_eq!(t.song_to_content(10.0), Some(2.0));
    }

    #[test]
    fn a_cropped_placement_hides_the_end_of_the_clip() {
        let tracks = [track_with(
            1,
            &[(1, 5, 0.0, 0.0, PlacementLength::Pinned(4.0))],
        )];
        let t = resolve(&tracks, clip_8_beats(5), None);
        assert_eq!(t.audible(), Some((0.0, 4.0)));
        assert_eq!(t.content_to_song(3.9), Some(3.9));
        assert_eq!(t.content_to_song(4.0), None);
        assert_eq!(t.song_to_content(5.0), None);
    }

    #[test]
    fn a_loop_extended_placement_is_audible_in_its_first_pass_only() {
        let tracks = [track_with(
            1,
            &[(1, 5, 4.0, 0.0, PlacementLength::Pinned(20.0))],
        )];
        let t = resolve(&tracks, clip_8_beats(5), None);
        assert_eq!(t.audible(), Some((0.0, 8.0)));
        assert_eq!(t.content_to_song(7.5), Some(11.5));
        assert_eq!(t.song_to_content(12.5), None, "the second pass is a repeat");
    }

    /// A placement reading past the clip's loop end repeats the loop, so the whole
    /// placement is played, as the engine plays it.
    #[test]
    fn a_placement_past_the_loop_end_plays_whole() {
        let mut clip = clip_8_beats(5);
        clip.loop_end = 4.0;
        let tracks = [track_with(
            1,
            &[(1, 5, 0.0, 0.0, PlacementLength::Pinned(6.0))],
        )];
        let t = resolve(&tracks, clip, None);
        assert_eq!(t.audible(), Some((0.0, 6.0)));
    }

    /// A placement that stops at or before the loop end keeps the first-pass rule.
    #[test]
    fn a_placement_inside_the_loop_keeps_the_first_pass_rule() {
        let mut clip = clip_8_beats(5);
        clip.loop_end = 4.0;
        let tracks = [track_with(
            1,
            &[(1, 5, 0.0, 0.0, PlacementLength::Pinned(3.0))],
        )];
        let t = resolve(&tracks, clip, None);
        assert_eq!(t.audible(), Some((0.0, 3.0)));
    }

    #[test]
    fn an_unplaced_clip_has_no_audible_part_and_no_mapping() {
        let t = resolve(&[], clip_8_beats(5), None);
        assert_eq!(t.placement, None);
        assert_eq!(t.natural_length, 8.0);
        assert_eq!(t.audible(), None);
        assert_eq!(t.content_to_song(1.0), None);
        assert_eq!(t.song_to_content(1.0), None);
    }

    #[test]
    fn the_editor_instance_wins_over_an_earlier_placement() {
        let tracks = [
            track_with(1, &[(1, 5, 0.0, 0.0, PlacementLength::FollowsClip)]),
            track_with(2, &[(7, 5, 40.0, 2.0, PlacementLength::FollowsClip)]),
        ];
        let t = resolve(&tracks, clip_8_beats(5), Some((2, 7)));
        let p = t.placement.expect("placed");
        assert_eq!((p.track_id, p.instance_id), (2, 7));
        assert_eq!(t.content_to_song(2.0), Some(40.0));
        let earliest = resolve(&tracks, clip_8_beats(5), None);
        assert_eq!(earliest.placement.map(|p| p.track_id), Some(1));
    }

    #[test]
    fn a_stale_editor_instance_falls_back_to_the_earliest_placement() {
        let tracks = [
            track_with(1, &[(1, 5, 8.0, 0.0, PlacementLength::FollowsClip)]),
            track_with(2, &[(7, 6, 0.0, 0.0, PlacementLength::FollowsClip)]),
        ];
        // Instance 7 exists but now places another clip; track 9 is gone.
        for stale in [Some((2, 7)), Some((9, 7)), Some((1, 99))] {
            let t = resolve(&tracks, clip_8_beats(5), stale);
            let p = t.placement.expect("falls back");
            assert_eq!((p.track_id, p.instance_id), (1, 1), "{stale:?}");
        }
    }

    #[test]
    fn a_generator_placement_is_audible_over_its_whole_length() {
        let tracks = [track_with(
            1,
            &[(1, 5, 16.0, 0.0, PlacementLength::Pinned(32.0))],
        )];
        let t = resolve(&tracks, generator_clip(5), None);
        assert_eq!(t.natural_length, 32.0);
        assert_eq!(t.audible(), Some((0.0, 32.0)));
        assert_eq!(t.content_to_song(20.0), Some(36.0));
        assert_eq!(t.song_to_content(36.0), Some(20.0));
        assert_eq!(t.song_to_content(48.0), None, "past the placement");
    }

    #[test]
    fn a_looped_clip_placed_longer_than_its_length_is_audible_over_the_placement() {
        let mut clip = clip_8_beats(5);
        clip.loop_end = 4.0;
        let tracks = [track_with(
            1,
            &[(1, 5, 4.0, 0.0, PlacementLength::Pinned(32.0))],
        )];
        let t = resolve(&tracks, clip, None);
        assert_eq!(t.natural_length, 32.0);
        assert_eq!(t.audible(), Some((0.0, 32.0)));
        assert_eq!(t.content_to_song(20.0), Some(24.0));
    }

    /// Bram's case (2026-10-31): a clip looping its first half, placed as long as the
    /// clip, plays its loop twice in clip play, not the half and then silence.
    #[test]
    fn a_looped_clip_as_long_as_its_placement_loops_over_the_rest() {
        let mut clip = clip_8_beats(5);
        clip.loop_end = 4.0;
        let tracks = [track_with(
            1,
            &[(1, 5, 0.0, 0.0, PlacementLength::FollowsClip)],
        )];
        let t = resolve(&tracks, clip, None);
        assert_eq!(t.natural_length, 8.0);
        assert_eq!(t.audible(), Some((0.0, 8.0)));
    }
}
