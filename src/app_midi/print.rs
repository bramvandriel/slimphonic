//! Print: what a clip's performance panel plays, written into a new library clip that the
//! editor's placement then plays instead, as one undo step. The sound stays as it was.

use super::clone_midi_name;
use crate::clip_placement::PlacementLength;
use crate::editor_window::EditorWindow;
use crate::midi_clip::{self, ExpandedNote, ExpressionPoint, NoteExpression, NoteExpressionKind};
use crate::midi_performance::{self, Performance, PrintKind};
use crate::SlimphonicApp;

/// The most notes a Print writes: past it the clip would be unwieldy to edit and to save.
pub(crate) const PRINT_NOTE_LIMIT: usize = 200_000;

/// What a Print puts in the new clip, and whether the placement's trim goes to 0.
struct Printed {
    notes: Vec<midi_clip::MidiNote>,
    loop_markers: (f32, f32),
    performance: Performance,
    trim_to_zero: bool,
}

impl SlimphonicApp {
    /// Prints clip `midi_id` as `kind` (the piano roll's Print entries): a new library clip
    /// "<name> printed" that the editor's placement (the one `ClipTime::resolve` maps the
    /// editor through) switches to, keeping its start and length; the editor moves to it.
    /// Other placements keep the original. One undo step. A Print that would write more than
    /// [`PRINT_NOTE_LIMIT`] notes changes nothing and says so in the Status bar.
    ///
    /// Known edges: exact duplicate notes (same pitch and tick) may draw anew after Print
    /// without Arp, as a skipped one changes the survivor's rank in the content key. A flat
    /// Print leaves clip-bound automation lanes as they are, although the trim and the loop
    /// change.
    pub(crate) fn print_midi_clip(&mut self, midi_id: u64, kind: PrintKind) {
        let beats_per_bar = self.time_sig().bar_beats();
        let Some(clip) = self.midi_library.iter().find(|c| c.id == midi_id) else {
            return;
        };
        let offered = match kind {
            PrintKind::Flat => clip.performance.offers_print(),
            PrintKind::WithoutArp => clip.performance.offers_print_without_arp(),
        };
        if !offered || clip.generator.is_some() || clip.notes.is_empty() {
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
        let printed = match kind {
            PrintKind::Flat => {
                let played =
                    crate::performed_expanded(clip, trim, length, clip.loop_region(), 0, self.key);
                if played.len() > PRINT_NOTE_LIMIT {
                    self.status.warn(format!(
                        "Print would write {} notes; the limit is {}",
                        thousands(played.len()),
                        thousands(PRINT_NOTE_LIMIT)
                    ));
                    return;
                }
                Printed {
                    notes: played
                        .iter()
                        .enumerate()
                        .map(|(i, n)| written_note(i as u64 + 1, n))
                        .collect(),
                    loop_markers: (0.0, 0.0),
                    // Neutral, the seed kept: switching a section on draws as the original.
                    performance: Performance {
                        seed: clip.performance.seed,
                        ..Performance::new(midi_id)
                    },
                    trim_to_zero: true,
                }
            }
            PrintKind::WithoutArp => {
                let roots = clip
                    .performance
                    .reads_key()
                    .then(|| clip.root_flags(self.key));
                let skips = midi_performance::chance_skips(
                    &clip.notes,
                    clip.loop_region(),
                    &clip.performance,
                    roots.as_deref(),
                );
                let mut performance = clip.performance.clone();
                // Applied: the notes it skipped are gone.
                performance.chance.chance = midi_performance::CHANCE_DEFAULT;
                // The removed notes would move the average Velocity works around.
                performance.velocity.centre = Some(performance.velocity.centre(&clip.notes));
                Printed {
                    notes: clip
                        .notes
                        .iter()
                        .zip(skips)
                        .filter(|(_, skipped)| !skipped)
                        .map(|(n, _)| n.clone())
                        .collect(),
                    loop_markers: clip.loop_markers(),
                    performance,
                    trim_to_zero: false,
                }
            }
        };
        let name = clone_midi_name(&format!("{} printed", clip.name), |n| {
            self.midi_library.iter().any(|c| c.name == n)
        });

        // As every path that creates a clip: the old editor closes before the checkpoint.
        self.close_piano_roll(midi_id);
        self.push_app_undo();
        let Some(new_id) =
            self.clone_midi_clip_with(midi_id, printed.notes, printed.loop_markers, name)
        else {
            return;
        };
        if let Some(c) = self.midi_library.iter_mut().find(|c| c.id == new_id) {
            c.performance = printed.performance;
        }
        if let Some((track_id, instance_id)) = placement {
            self.switch_placement(track_id, instance_id, new_id, printed.trim_to_zero, length);
        }
        self.window_placements.hand_over(
            EditorWindow::PianoRoll(midi_id),
            EditorWindow::PianoRoll(new_id),
        );
        self.open_midi_clip_piano_roll(new_id, placement);
    }

    /// Points placement `instance_id` on `track_id` at clip `new_id`, its trim at 0 when
    /// `trim_to_zero`, its length kept at `length` (pinned when the new clip's natural
    /// length would change it).
    fn switch_placement(
        &mut self,
        track_id: u64,
        instance_id: u64,
        new_id: u64,
        trim_to_zero: bool,
        length: f32,
    ) {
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
        if trim_to_zero {
            instance.placement.trim_start = 0.0;
        }
        if instance.effective_length(library, beats_per_bar) != length {
            instance.placement.length = PlacementLength::Pinned(length);
        }
    }
}

/// A performed note as a written one numbered `id`: its start in beats from the placement's
/// start, its values and its start expressions and curves as it plays.
fn written_note(id: u64, n: &ExpandedNote) -> midi_clip::MidiNote {
    use NoteExpressionKind as K;
    let at_start = |value: f32| {
        vec![ExpressionPoint {
            offset_beats: 0.0,
            value,
        }]
    };
    let mut expressions = Vec::new();
    if let Some(pan) = n.expressions.pan {
        expressions.push(NoteExpression {
            kind: K::Pan,
            points: at_start(pan),
        });
    }
    // `curves` are Tuning, Pressure and Brightness, each from the note's start.
    let curved = [
        (K::Tuning, n.expressions.tuning),
        (K::Pressure, n.expressions.pressure),
        (K::Brightness, n.expressions.brightness),
    ];
    for ((kind, start), curve) in curved.into_iter().zip(&n.curves) {
        let points = if curve.is_empty() {
            match start {
                Some(value) => at_start(value),
                None => continue,
            }
        } else {
            curve.clone()
        };
        expressions.push(NoteExpression { kind, points });
    }
    midi_clip::MidiNote {
        id,
        note: n.note,
        start_beat: n.offset,
        length_beats: n.length_beats,
        velocity: n.velocity,
        release_velocity: n.release_velocity,
        expressions,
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
