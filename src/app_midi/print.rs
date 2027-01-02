//! Print: what a clip's performance panel plays, written into a new library clip that the
//! editor's placement then plays instead, as one undo step. The sound stays as it was.

use crate::clip_placement::PlacementLength;
use crate::editor_window::EditorWindow;
use crate::SlimphonicApp;

/// The most notes a Print writes: past it the clip would be unwieldy to edit and to save.
pub(crate) const PRINT_NOTE_LIMIT: usize = 200_000;

impl SlimphonicApp {
    /// Prints clip `midi_id` (the piano roll's Print): every note it plays, as performed, into
    /// plain notes of a new library clip "<name> printed" that the editor's placement (the one `ClipTime::resolve` maps the
    /// editor through) switches to, keeping its start and length; the editor moves to it.
    /// Other placements keep the original. One undo step. A Print that would write more than
    /// [`PRINT_NOTE_LIMIT`] notes changes nothing and says so in the Status bar.
    pub(crate) fn print_midi_clip(&mut self, midi_id: u64) {
        let beats_per_bar = self.time_sig().bar_beats();
        let Some(clip) = self.midi_library.iter().find(|c| c.id == midi_id) else {
            return;
        };
        if !clip.performance.offers_print() || clip.generator.is_some() || clip.notes.is_empty() {
            return;
        }
        let placement = crate::clip_time::ClipTime::resolve(
            &self.tracks,
            &self.midi_library,
            midi_id,
            clip.editor_instance,
            beats_per_bar,
        )
        .placement
        .map(|p| (p.track_id, p.instance_id));
        let instance = placement.and_then(|(track_id, instance_id)| {
            let track = self.tracks.iter().find(|t| t.id == track_id)?;
            track.midi_instances.iter().find(|i| i.id == instance_id)
        });
        // An unplaced clip prints as a placement of trim 0 over its natural length would play.
        let (trim, length) = instance.map_or((0.0, clip.length_beats(beats_per_bar)), |i| {
            (
                crate::playing_trim(i, clip),
                i.effective_length(&self.midi_library, beats_per_bar),
            )
        });
        let played = crate::performed_expanded(clip, trim, length, clip.loop_region(), 0, self.key);
        if played.len() > PRINT_NOTE_LIMIT {
            self.status.warn(format!(
                "Print would write {} notes; the limit is {}",
                thousands(played.len()),
                thousands(PRINT_NOTE_LIMIT)
            ));
            return;
        }
        let segments = crate::midi_clip::content_segments(trim, length, clip.loop_region());
        let controllers =
            crate::midi_clip::controllers_over(&[(0.0, clip.controllers.clone(), segments)]);
        // The placement it switches is a clip of that track's Lane.
        let lane = |(track, _): (u64, u64)| crate::project::pieces::PieceName::Lane(track);
        if placement.is_some_and(|p| self.refuse_if_held(lane(p))) {
            return;
        }

        // As every path that creates a clip: the old editor closes before the checkpoint.
        self.close_piano_roll(midi_id);
        self.push_app_undo();
        let Some(new_id) = self.new_plain_clip(midi_id, &played, controllers, "printed") else {
            return;
        };
        if let Some((track_id, instance_id)) = placement {
            self.switch_placement(track_id, instance_id, new_id, length);
        }
        self.window_placements.hand_over(
            EditorWindow::PianoRoll(midi_id),
            EditorWindow::PianoRoll(new_id),
        );
        self.open_midi_clip_piano_roll(new_id, placement);
    }

    /// Points placement `instance_id` on `track_id` at clip `new_id`, its trim at 0, its length
    /// kept at `length` (pinned when the new clip's natural length would change it).
    fn switch_placement(&mut self, track_id: u64, instance_id: u64, new_id: u64, length: f32) {
        let beats_per_bar = self.time_sig().bar_beats();
        let library = &self.midi_library;
        let Some(instance) = self
            .tracks
            .iter_mut()
            .find(|t| t.id == track_id)
            .and_then(|t| t.midi_instances.iter_mut().find(|i| i.id == instance_id))
        else {
            return;
        };
        instance.midi_id = new_id;
        instance.placement.trim_start = 0.0;
        if instance.effective_length(library, beats_per_bar) != length {
            instance.placement.length = PlacementLength::Pinned(length);
        }
    }
}

/// `n` with a comma between each group of three digits, as the Status bar writes a count.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
