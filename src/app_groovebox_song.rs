//! The Groovebox song pattern: a Groovebox track with no MIDI plays its selected slot, looped,
//! from beat 0 to the end of the bar the song's last clip ends in. The pattern is a pseudo
//! clip (loop markers at every pass) in a pseudo instance, so playback tiles it and the lane
//! draws it exactly as it does a stretched, looped clip; neither is ever in the model.

use crate::audio::CurvedNote;
use crate::clip_placement::{Placement, PlacementLength};
use crate::midi_clip::MidiClip;
use crate::{MidiClipInstance, SlimphonicApp, Track};

/// A track's song pattern: the one-pass clip and the instance stretching it over the song.
pub(crate) struct SongPattern {
    pub(crate) clip: MidiClip,
    pub(crate) instance: MidiClipInstance,
}

impl SongPattern {
    /// Every note the pattern plays, in song beats.
    fn notes(&self, beats_per_bar: f32) -> Vec<CurvedNote> {
        crate::instance_curved_notes(
            &self.instance,
            std::slice::from_ref(&self.clip),
            beats_per_bar,
        )
    }
}

impl SlimphonicApp {
    /// Whether track `track_id` has MIDI clips on its own lane or on a Group above it.
    /// Running takes do not count.
    fn lane_has_midi(&self, track_id: u64) -> bool {
        std::iter::once(track_id)
            .chain(crate::track_hierarchy::ancestors(&self.tracks, track_id))
            .filter_map(|id| self.tracks.iter().find(|t| t.id == id))
            .any(|t| !t.midi_instances.is_empty())
    }

    /// Whether `track` plays its pattern through the song: a Groovebox that has an instrument
    /// to play it on and no MIDI of its own or from a Group above.
    pub(crate) fn plays_song_pattern(&self, track: &Track) -> bool {
        track.groovebox.is_some()
            && !self.lane_has_midi(track.id)
            && !crate::track_hierarchy::midi_destination(&self.tracks, track.id).is_empty()
    }

    /// The least song length a song pattern needs: one pass of the longest, rounded up to a
    /// bar, so a song of Groovebox tracks alone has a length.
    pub(crate) fn song_pattern_floor_beats(&self) -> f32 {
        let bar = self.bar_beats();
        self.tracks
            .iter()
            .filter(|t| self.plays_song_pattern(t))
            .filter_map(|t| t.groovebox.as_ref())
            .map(|g| (crate::app_groovebox_play::pattern_beats(g) / bar).ceil() * bar)
            .fold(0.0_f32, f32::max)
    }

    /// Track `track_id`'s song pattern, if it plays one: its selected slot, one pass as the
    /// clip's loop, the instance running to the end of the bar the song's last clip ends in.
    pub(crate) fn song_pattern(&self, track_id: u64) -> Option<SongPattern> {
        let idx = self.tracks.iter().position(|t| t.id == track_id)?;
        let groovebox = self.tracks[idx].groovebox.as_ref()?;
        if !self.plays_song_pattern(&self.tracks[idx]) {
            return None;
        }
        let mut clip = MidiClip::new(0, groovebox.name.clone());
        let notes = self.render_groovebox(idx, groovebox.selected).notes;
        clip.next_note_id = notes.len() as u64 + 1;
        *clip.notes_mut() = notes;
        clip.set_loop_markers(0.0, crate::app_groovebox_play::pattern_beats(groovebox));
        let mut placement = Placement::at(0.0);
        placement.length = PlacementLength::Pinned(self.content_bars() * self.bar_beats());
        let instance = MidiClipInstance {
            id: 0,
            midi_id: clip.id,
            placement,
        };
        Some(SongPattern { clip, instance })
    }

    /// Every song pattern's notes with the track that plays them, for `publish_midi_notes`.
    pub(crate) fn song_pattern_notes(&self) -> Vec<(u64, Vec<CurvedNote>)> {
        let bar = self.bar_beats();
        self.tracks
            .iter()
            .filter_map(|t| Some((t.id, self.song_pattern(t.id)?.notes(bar))))
            .collect()
    }
}
