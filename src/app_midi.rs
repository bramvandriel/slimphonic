//! MIDI clip/instance lifecycle: create, import, rename, clone, delete,
//! place, move and remove `midi_clip::MidiClip`/`MidiClipInstance`.

use crate::lane_owner::LaneOwner;
use crate::time_signature::TimeSignature;
use std::path::Path;
use std::sync::Arc;

use crate::editor_window::EditorWindow;

use crate::edit_history::GestureEdge;
use crate::midi_generator::{Generator, GeneratorEdit, GeneratorInit, GeneratorKind};
#[cfg(test)]
use crate::{audio, InstrumentKind};
use crate::{midi_clip, midi_file, DragPayload, MidiClipInstance, SlimphonicApp, Track};
#[cfg(test)]
use eframe::egui;

/// What "To MIDI clip" reads from a Sampler in Slicer mode (`ui/sampler_ui/slice_pane.rs`):
/// the slices it plays, ascending, and what places them in time. Positions are fractions of
/// the sample, as the slice table's.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SliceClipSource {
    pub slices: Vec<sample_asset::Slice>,
    pub play_start: f32,
    pub play_end: f32,
    pub sample_secs: f32,
    pub sample_bpm: f32,
}

impl SliceClipSource {
    /// Beats of the Sample Tempo from Play Start to whole-sample fraction `at`.
    fn beat_of(&self, at: f32) -> f32 {
        crate::time::beat_at_seconds_f32((at - self.play_start) * self.sample_secs, self.sample_bpm)
    }

    /// The play region in beats of the Sample Tempo: one pass of the clip.
    pub(crate) fn region_beats(&self) -> f32 {
        self.beat_of(self.play_end)
    }
}

/// One note per slice that has a key: its key, its start in beats of the Sample Tempo from
/// Play Start (so the first slice is at beat 0), its length up to the next slice (the last
/// up to Play End), velocity 100, not quantised. A reversed slice gets its ordinary note: the
/// Sampler reverses it. Also how many slices were left out for having no key.
pub(crate) fn slice_clip_notes(source: &SliceClipSource) -> (Vec<midi_clip::MidiNote>, usize) {
    let mut keyless = 0;
    let notes = source
        .slices
        .iter()
        .filter_map(|slice| {
            let Some(note) = slice.key else {
                keyless += 1;
                return None;
            };
            let start_beat = source.beat_of(slice.start);
            let end_beat = source.beat_of(slice.end.min(source.play_end));
            Some(midi_clip::MidiNote {
                id: 0,
                note,
                start_beat,
                length_beats: (end_beat - start_beat).max(0.0),
                velocity: SLICE_NOTE_VELOCITY,
                release_velocity: midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            })
        })
        .collect();
    (notes, keyless)
}

/// A slice clip's notes all play at this velocity (plan 4.6).
const SLICE_NOTE_VELOCITY: u8 = 100;

/// Suffixes tried, in order, when a MIDI clip name collides ("Bass 2").
const NAME_SUFFIXES: &str = "123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// The counter alphabet for a new MIDI clip's default name, continued
/// recursively past 35 (see `midi_default_suffix`).
const MIDI_DEFAULT_SUFFIXES: &str = "123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// The Nth (1-based) default suffix: "1".."9", "A".."Z", then "Z1",
/// "Z2", ... "ZZ", "ZZ1" (a stable "Z" prefix reads as "past Z").
fn midi_default_suffix(n: u64) -> String {
    let chars: Vec<char> = MIDI_DEFAULT_SUFFIXES.chars().collect();
    let base = chars.len() as u64;
    if n <= base {
        chars[(n - 1) as usize].to_string()
    } else {
        format!("Z{}", midi_default_suffix(n - base))
    }
}

/// The first whitespace-separated word containing a letter, trimmed of
/// punctuation; skips a numeric leading token ("3. Vital").
fn first_alphanumeric_word(name: &str) -> Option<String> {
    name.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .find(|w| w.chars().any(|c| c.is_alphabetic()))
        .map(|w| w.to_string())
}

/// A new MIDI clip's default name: `<word>_<suffix>` from the source
/// track's first word ("Vital_1"), else plain "MIDI" naming.
fn default_midi_clip_name(
    tracks: &[Track],
    midi_library: &[midi_clip::MidiClip],
    source_track: Option<usize>,
) -> String {
    let Some(word) = source_track
        .and_then(|idx| tracks.get(idx))
        .and_then(|c| first_alphanumeric_word(&c.name))
    else {
        return make_unique_name("MIDI", |n| midi_library.iter().any(|c| c.name == n))
            .unwrap_or_else(|| "MIDI".to_string());
    };
    for n in 1u64.. {
        let candidate = format!("{word}_{}", midi_default_suffix(n));
        if !midi_library.iter().any(|c| c.name == candidate) {
            return candidate;
        }
    }
    unreachable!("midi_default_suffix never repeats, so a free candidate always exists")
}

/// `desired` if free, else the first free " 1".." 9", " A".." Z"
/// variant; `None` if all collide.
pub(crate) fn make_unique_name(desired: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    if !taken(desired) {
        return Some(desired.to_string());
    }
    for ch in NAME_SUFFIXES.chars() {
        let candidate = format!("{desired} {ch}");
        if !taken(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Splits a trailing " N"/"-N" token (digits or one letter) off `name`
/// as `(prefix, separator, token)`.
fn split_trailing_token(name: &str) -> Option<(&str, char, &str)> {
    let last_sep = name.rfind([' ', '-'])?;
    let sep = name.as_bytes()[last_sep] as char;
    let (prefix, rest) = name.split_at(last_sep);
    let token = &rest[1..];
    if !token.is_empty()
        && (token.chars().all(|c| c.is_ascii_digit())
            || (token.chars().count() == 1 && token.chars().next().unwrap().is_ascii_alphabetic()))
    {
        Some((prefix, sep, token))
    } else {
        None
    }
}

/// Clone naming: increments a trailing token ("Vital A" -> "Vital B",
/// "Bass-3" -> "Bass-4"), else `make_unique_name`.
fn clone_midi_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if let Some((prefix, sep, token)) = split_trailing_token(base) {
        let incremented = if let Ok(n) = token.parse::<u64>() {
            Some((n + 1).to_string())
        } else {
            let ch = token.chars().next().unwrap();
            if (ch.is_ascii_uppercase() && ch != 'Z') || (ch.is_ascii_lowercase() && ch != 'z') {
                Some((((ch as u8) + 1) as char).to_string())
            } else {
                None
            }
        };
        if let Some(inc) = incremented {
            let candidate = format!("{prefix}{sep}{inc}");
            if !taken(&candidate) {
                return candidate;
            }
            if let Some(unique) = make_unique_name(&candidate, &taken) {
                return unique;
            }
        }
    }
    make_unique_name(base, &taken).unwrap_or_else(|| format!("{base} (copy)"))
}

/// The first instance of `clip_id` scanning tracks top to bottom
/// (earliest `start_beat` within a track).
pub(crate) fn first_instance_of(tracks: &[Track], clip_id: u64) -> Option<&MidiClipInstance> {
    for track in tracks {
        let best = track
            .midi_instances
            .iter()
            .filter(|i| i.midi_id == clip_id)
            .min_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
        if best.is_some() {
            return best;
        }
    }
    None
}

/// The clip's own beat `song_beat` plays through `instance`, `None` outside
/// the placement: the content as playback walks it (`instance_notes`), from
/// the placement's playing trim (a song-bars generator's phase) and around
/// the clip's loop (`midi_clip::content_beat_at`).
fn placement_content_beat(
    instance: &MidiClipInstance,
    clip: &midi_clip::MidiClip,
    length: f32,
    song_beat: f32,
) -> Option<f32> {
    let offset = song_beat - instance.start_beat;
    if !(0.0..length).contains(&offset) {
        return None;
    }
    let trim = crate::playing_trim(instance, clip);
    Some(midi_clip::content_beat_at(trim, clip.loop_region(), offset))
}

/// Where the song at `song_beat` is in clip `clip_id`'s own content, for an
/// editor's playhead (the piano roll, a generator's step marker); `None`
/// while no placement holds it. A placement on `prefer_track` (the clip's
/// resolved track, a Group included) wins over the other tracks', which are
/// searched top to bottom.
pub(crate) fn song_to_content_beat(
    tracks: &[Track],
    midi_library: &[midi_clip::MidiClip],
    clip_id: u64,
    song_beat: f32,
    beats_per_bar: f32,
    prefer_track: Option<u64>,
) -> Option<f32> {
    let clip = midi_library.iter().find(|c| c.id == clip_id)?;
    let preferred = tracks.iter().filter(|t| Some(t.id) == prefer_track);
    let others = tracks.iter().filter(|t| Some(t.id) != prefer_track);
    preferred
        .chain(others)
        .flat_map(|t| t.midi_instances.iter())
        .filter(|i| i.midi_id == clip_id)
        .find_map(|i| {
            let length = i.effective_length(midi_library, beats_per_bar);
            placement_content_beat(i, clip, length, song_beat)
        })
}

/// The live-event handles of `id`'s MIDI destination
/// (`track_hierarchy::midi_destination`), top to bottom. Each handle has
/// its own event ring, so a note goes to all of them with no shared
/// audio-thread state.
pub(crate) fn destination_handles(
    tracks: &[Track],
    id: u64,
) -> Vec<Arc<crate::audio::TrackHandle>> {
    crate::track_hierarchy::midi_destination(tracks, id)
        .into_iter()
        .filter_map(|d| tracks.iter().find(|t| t.id == d))
        .map(|t| t.track.clone())
        .collect()
}

/// Where notes aimed at track `id` are sent (clips, takes, patterns, live keys, clip play,
/// the audition): a Group whose MIDI effects chain runs (`TrackHandle::midi_effects_run`, the
/// audio thread's own rule) takes them itself, and the engine plays its chain's output on its
/// instruments; otherwise its MIDI destination. `midi_destination` keeps naming the
/// instruments, for what lights keys, names notes or carries a clip's CC lanes.
pub(crate) fn note_sink(tracks: &[Track], id: u64) -> Vec<u64> {
    let destination = crate::track_hierarchy::midi_destination(tracks, id);
    let group_takes_them = tracks
        .iter()
        .any(|t| t.id == id && t.kind == crate::TrackKind::Group && t.track.midi_effects_run());
    if group_takes_them && !destination.is_empty() {
        vec![id]
    } else {
        destination
    }
}

/// The live-event handles of `id`'s note sink (`note_sink`), top to bottom.
pub(crate) fn sink_handles(tracks: &[Track], id: u64) -> Vec<Arc<crate::audio::TrackHandle>> {
    note_sink(tracks, id)
        .into_iter()
        .filter_map(|d| tracks.iter().find(|t| t.id == d))
        .map(|t| t.track.clone())
        .collect()
}

/// The handles whose sounding notes light `clip_id`'s piano-roll keys:
/// the MIDI destinations of every track placing it, each handle once.
/// A Group's own handle never sounds, so its instruments are what light.
pub(crate) fn lit_handles_for_clip(
    tracks: &[Track],
    clip_id: u64,
) -> Vec<Arc<crate::audio::TrackHandle>> {
    let mut lit: Vec<Arc<crate::audio::TrackHandle>> = Vec::new();
    for (id, _) in tracks_placing(tracks, clip_id) {
        for handle in destination_handles(tracks, id) {
            if !lit.iter().any(|h| Arc::ptr_eq(h, &handle)) {
                lit.push(handle);
            }
        }
    }
    lit
}

/// The ghost notes the piano roll of `clip_id` shows: every placement of
/// another clip whose window overlaps the edited clip's first placement
/// (`first_instance_of`, the reference), expanded exactly as playback
/// expands it (`instance_notes`: trim, loop, stretched window) and shifted
/// into the edited clip's own content beats. A track whose instrument names
/// its notes (a Drum Kit) casts none: its pads are not pitches to line up with.
pub(crate) fn ghost_clips_for(
    tracks: &[Track],
    midi_library: &[midi_clip::MidiClip],
    clip_id: u64,
    beats_per_bar: f32,
) -> Vec<crate::piano_roll::GhostClip> {
    ghost_clips_unless(tracks, midi_library, clip_id, beats_per_bar, |t| {
        !t.track.note_names_cached().is_empty()
    })
}

fn ghost_clips_unless(
    tracks: &[Track],
    midi_library: &[midi_clip::MidiClip],
    clip_id: u64,
    beats_per_bar: f32,
    names_its_notes: impl Fn(&Track) -> bool,
) -> Vec<crate::piano_roll::GhostClip> {
    let Some(our) = first_instance_of(tracks, clip_id) else {
        return Vec::new();
    };
    let our_anchor = our.start_beat - our.trim_start;
    let our_end = our.start_beat + our.effective_length(midi_library, beats_per_bar);
    tracks
        .iter()
        .filter(|t| !names_its_notes(t))
        .flat_map(|t| &t.midi_instances)
        .filter(|inst| inst.midi_id != clip_id)
        .filter(|inst| {
            let end = inst.start_beat + inst.effective_length(midi_library, beats_per_bar);
            inst.start_beat < our_end && our.start_beat < end
        })
        .map(|inst| crate::piano_roll::GhostClip {
            notes: crate::instance_notes(inst, midi_library, beats_per_bar)
                .into_iter()
                .map(|n| midi_clip::MidiNote {
                    id: 0,
                    note: n.note,
                    start_beat: n.start_beat,
                    length_beats: n.length_beats,
                    velocity: n.velocity,
                    release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                    expressions: Vec::new(),
                })
                .collect(),
            transpose_beats: -our_anchor,
        })
        .filter(|g| !g.notes.is_empty())
        .collect()
}

/// Every track (id, name, display order, deduped) placing `clip_id`.
pub(crate) fn tracks_placing(tracks: &[Track], clip_id: u64) -> Vec<(u64, String)> {
    let mut seen = std::collections::HashSet::new();
    tracks
        .iter()
        .filter(|c| c.midi_instances.iter().any(|i| i.midi_id == clip_id))
        .filter(|c| seen.insert(c.id))
        .map(|c| (c.id, c.name.clone()))
        .collect()
}

// Tests: how many times this thread built the destinations' notes (the cost a key skips).
#[cfg(test)]
thread_local! {
    static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl SlimphonicApp {
    /// Hands every instrument track its placed notes: each track's
    /// placements go to its note sink (`note_sink`: itself, every instrument
    /// below a Group, or a Group whose MIDI chain runs), in track order, so a
    /// frame with nothing changed compares equal and publishes nothing. A
    /// track that is no sink (a Group's own handle, its chain off) gets none.
    ///
    /// While only placed clips sound, each destination's `placed_notes_key` names everything
    /// its notes are built from, and an unchanged key skips the expansion, the swing and the
    /// comparison. Takes, a Groovebox Play and song patterns change without an edit, so a frame
    /// with any of them builds and compares as before.
    pub(crate) fn publish_midi_notes(&self, beats_per_bar: f32) {
        // The swing the notes get below, for a bundled note effect that swings its own.
        crate::song_swing::publish_song_swing(*self.swing);
        // Grid assist holds early live keys to the Top menu's grid (`live_events::GridHold`).
        if let Some(audio) = &self.audio {
            let division = if self.play_helpers.grid_assist() {
                self.grid_division
            } else {
                0
            };
            audio.set_grid_assist(division);
        }
        // The instruments a Groovebox Play has taken play none of their Group's MIDI chain
        // output either: the Group's clips are in it (`clip_destinations_left`).
        let taken = self.pattern_taken_instruments();
        for track in &self.tracks {
            track
                .track
                .set_group_notes_withheld(taken.contains(&track.id));
        }
        let mut play = self.groovebox_play_notes();
        let live = !self.takes.midi_takes.is_empty()
            || self.groovebox_play.is_some()
            || self.tracks.iter().any(|t| self.plays_song_pattern(t));
        let (meter, map) = (self.time_sig(), self.song_map());
        let keys = (!live).then(|| self.placed_notes_keys(beats_per_bar, meter, &map));
        let mut by_destination = None;
        for (i, track) in self.tracks.iter().enumerate() {
            let key = keys.as_ref().map_or(0, |keys| keys[i]);
            track.track.publish_curved_notes(key, || {
                // One build serves every destination that missed this frame.
                let built = by_destination.get_or_insert_with(|| {
                    self.collect_destination_notes(beats_per_bar, play.take())
                });
                let mut notes = built.remove(&track.id).unwrap_or_default();
                // Swing moves the notes only here, where they are handed over: every view
                // shows them as written (Bram, 2026-10-31).
                self.swing.apply(&mut notes, meter, &map);
                notes
            });
        }
    }

    /// Every track's key (never 0), in track order: the placements that feed it, the clip
    /// content they play and everything else the notes are built from (meter, tempo map,
    /// swing). Equal keys mean equal notes while no live source is sounding.
    fn placed_notes_keys(
        &self,
        beats_per_bar: f32,
        meter: TimeSignature,
        map: &crate::tempo_map::TempoMap,
    ) -> Vec<u64> {
        use std::hash::{Hash, Hasher};
        let mut shared = std::collections::hash_map::DefaultHasher::new();
        (beats_per_bar.to_bits(), meter).hash(&mut shared);
        (map.start_bpm.to_bits(), map.cache_key()).hash(&mut shared);
        (self.swing.amount.to_bits(), self.swing.feel_ms.to_bits()).hash(&mut shared);
        let mut hashers = vec![shared; self.tracks.len()];
        for track in self.tracks.iter().filter(|t| !t.midi_instances.is_empty()) {
            let mut source = std::collections::hash_map::DefaultHasher::new();
            for inst in &track.midi_instances {
                (inst.id, inst.midi_id).hash(&mut source);
                inst.placement.hash_into(&mut source);
                match self.midi_library.iter().find(|c| c.id == inst.midi_id) {
                    Some(clip) => clip.expansion_key(self.key, &mut source),
                    None => u8::MAX.hash(&mut source),
                }
            }
            let source = (track.id, source.finish());
            // No pattern has taken an instrument here (that is a live source).
            for id in note_sink(&self.tracks, track.id) {
                if let Some(i) = self.tracks.iter().position(|t| t.id == id) {
                    source.hash(&mut hashers[i]);
                }
            }
        }
        hashers.into_iter().map(|h| h.finish() | 1).collect()
    }

    /// Each destination's unswung notes: its placed clips, then the running takes, song
    /// patterns and a Groovebox Play (`play`) in that order.
    fn collect_destination_notes(
        &self,
        beats_per_bar: f32,
        play: Option<(u64, Vec<crate::audio::CurvedNote>)>,
    ) -> std::collections::HashMap<u64, Vec<crate::audio::CurvedNote>> {
        #[cfg(test)]
        BUILDS.with(|b| b.set(b.get() + 1));
        let mut by_destination: std::collections::HashMap<u64, Vec<crate::audio::CurvedNote>> =
            std::collections::HashMap::new();
        // While a Groovebox Play runs its pattern is the only MIDI its instrument plays:
        // placed clips (its own or a Group's) are silent there; takes still sound.
        let pattern_wins = self.pattern_taken_instruments();
        // Each placement performs only when it or its clip changed (`PerformedNotes`).
        let mut placements = self.performed.placement_build();
        for track in self.tracks.iter().filter(|t| !t.midi_instances.is_empty()) {
            let destination = self.clip_destinations_left(track.id, &pattern_wins);
            if destination.is_empty() {
                continue;
            }
            let mut notes = Vec::new();
            for inst in &track.midi_instances {
                notes.extend_from_slice(placements.notes(
                    inst,
                    &self.midi_library,
                    beats_per_bar,
                    self.key,
                ));
            }
            for id in destination {
                by_destination
                    .entry(id)
                    .or_default()
                    .extend(notes.iter().cloned());
            }
        }
        placements.finish();
        // A running take sounds like a placed clip, so pass one is heard in
        // pass two. Track order keeps the published list stable.
        let quantize = self.record_quantize();
        for track in &self.tracks {
            let notes: Vec<_> = self
                .takes
                .running_take_notes(track.id, quantize)
                .into_iter()
                .map(crate::audio::CurvedNote::plain)
                .collect();
            if notes.is_empty() {
                continue;
            }
            for id in note_sink(&self.tracks, track.id) {
                by_destination
                    .entry(id)
                    .or_default()
                    .extend(notes.iter().cloned());
            }
        }
        // A Groovebox with no MIDI plays its pattern through the song, unless a Play has
        // taken its instrument.
        for (track_id, notes) in self.song_pattern_notes() {
            for id in self.clip_destinations_left(track_id, &pattern_wins) {
                by_destination
                    .entry(id)
                    .or_default()
                    .extend(notes.iter().cloned());
            }
        }
        if let Some((track_id, notes)) = play {
            for id in note_sink(&self.tracks, track_id) {
                by_destination
                    .entry(id)
                    .or_default()
                    .extend(notes.iter().cloned());
            }
        }
        by_destination
    }

    /// Creates an empty library clip, opens its piano roll and returns its
    /// id. `source_track` names it after that track (see
    /// `default_midi_clip_name`). The clip discards itself if its piano
    /// roll closes while still empty.
    pub(crate) fn create_midi_clip(&mut self, source_track: Option<usize>) -> u64 {
        // Before the checkpoint: closing an empty new clip rewrites the undo history.
        self.close_editor();
        self.push_app_undo();
        let name = default_midi_clip_name(&self.tracks, &self.midi_library, source_track);
        let id = self.ids.fresh_midi_clip();
        let mut clip = midi_clip::MidiClip::new(id, name);
        clip.discard_if_closed_empty = true;
        clip.name_needs_focus = true;
        self.midi_library.push(clip);
        self.open_editor(EditorWindow::PianoRoll(id));
        id
    }

    /// `create_midi_clip` for a test that makes several clips and keeps them
    /// all: an empty new clip is otherwise discarded when the next editor opens.
    #[cfg(test)]
    pub(crate) fn create_kept_midi_clip(&mut self, source_track: Option<usize>) -> u64 {
        let id = self.create_midi_clip(source_track);
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == id) {
            clip.discard_if_closed_empty = false;
        }
        id
    }

    /// Double-clicking empty Instrument-lane space: a new clip placed at
    /// the start of the bar under `beat`, as one undo step. Returns its
    /// id, for opening its piano roll; closing that still empty discards
    /// it again (`close_piano_roll`).
    pub(crate) fn add_midi_clip_at(&mut self, track_idx: usize, beat: f32) -> u64 {
        self.as_one_undo_step(|app| {
            let id = app.create_midi_clip(Some(track_idx));
            let bar_start = app.floor_to_bar(beat.max(0.0));
            app.create_midi_instance(track_idx, id, bar_start);
            id
        })
    }

    /// Imports a `.mid` file as a new library clip and opens its piano
    /// roll; named after the file (deduped). Never discarded on close, since
    /// it has content. `load_guarded`-wrapped: a genuinely unexpected panic
    /// during import becomes a clean error instead of taking the process
    /// down (the validation in `read_smf` below is still the primary
    /// defense against a malformed file specifically).
    pub(crate) fn import_midi_file(&mut self, path: &Path) -> Result<u64, String> {
        crate::load_safety::load_guarded(|| self.import_midi_file_impl(path))
    }

    fn import_midi_file_impl(&mut self, path: &Path) -> Result<u64, String> {
        let (contents, warnings) = read_midi_file(path)?;
        self.close_editor();
        self.push_app_undo();
        let id = self.add_imported_midi_clip(path, contents);
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == id) {
            clip.name_needs_focus = true;
        }
        self.open_editor(EditorWindow::PianoRoll(id));
        if let Some(msg) = warnings.into_status_message(&format!("Imported {}", path.display())) {
            self.status.warn(msg);
        }
        Ok(id)
    }

    /// A `.mid` file dropped from the Browser on track `track_idx`'s lane:
    /// imported as a new library clip (as `import_midi_file`, its piano roll
    /// left closed, as for any drop) and placed at `start_beat`, both one
    /// undo step. A file that can't be read changes nothing and returns
    /// the reason; one read with problems is placed and they are reported.
    pub(crate) fn drop_midi_file(
        &mut self,
        track_idx: usize,
        path: &Path,
        start_beat: f32,
    ) -> Result<u64, String> {
        crate::load_safety::load_guarded(|| {
            let (contents, warnings) = read_midi_file(path)?;
            let id = self.as_one_undo_step(|app| {
                let id = app.add_imported_midi_clip(path, contents);
                app.create_midi_instance(track_idx, id, start_beat);
                id
            });
            if let Some(msg) = warnings.into_status_message(&format!("Imported {}", path.display()))
            {
                self.status.warn(msg);
            }
            Ok(id)
        })
    }

    /// A new library clip holding `contents`, named after `path` (deduped);
    /// no undo step of its own. Returns its id.
    fn add_imported_midi_clip(&mut self, path: &Path, contents: midi_file::SmfContents) -> u64 {
        let desired = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "MIDI".to_string());
        let notes = contents.notes.into_iter().map(|n| n.into_note(0)).collect();
        let id = self.push_library_midi_clip(desired, notes, Vec::new());
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == id) {
            clip.set_loop_markers(
                contents.loop_start_beat.unwrap_or(0.0),
                contents.loop_end_beat.unwrap_or(0.0),
            );
        }
        id
    }

    /// A new library clip (closed, no undo step of its own) holding `notes`
    /// (their ids are reassigned) and the clip-bound `lanes`, named `name`
    /// made unique. Returns its id.
    pub(crate) fn push_library_midi_clip(
        &mut self,
        name: String,
        mut notes: Vec<midi_clip::MidiNote>,
        lanes: Vec<midi_clip::MidiAutomationLane>,
    ) -> u64 {
        let name = make_unique_name(&name, |n| self.midi_library.iter().any(|c| c.name == n))
            .unwrap_or(name);
        let id = self.ids.fresh_midi_clip();
        let mut clip = midi_clip::MidiClip::new(id, name);
        for (i, n) in notes.iter_mut().enumerate() {
            n.id = i as u64 + 1;
        }
        clip.next_note_id = notes.len() as u64 + 1;
        *clip.notes_mut() = notes;
        clip.automation_lanes = lanes;
        // Closed until the caller opens it (the Browser's click does).
        clip.show_piano_roll = false;
        self.midi_library.push(clip);
        id
    }

    /// A new library clip of `notes` named `name` (made unique), placed on track `idx` at
    /// `anchor` for exactly one pass of `pass_beats` (its loop), as one undo step; its piano
    /// roll stays closed. Returns the placement's id.
    pub(crate) fn place_new_midi_clip(
        &mut self,
        idx: usize,
        name: String,
        notes: Vec<midi_clip::MidiNote>,
        anchor: f32,
        pass_beats: f32,
    ) -> Option<u64> {
        self.as_one_undo_step(|app| {
            let id = app.push_library_midi_clip(name, notes, Vec::new());
            if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == id) {
                clip.set_loop_markers(0.0, pass_beats);
            }
            app.create_midi_instance(idx, id, anchor);
            // Exactly one pass, whatever the clip's bar-rounded length.
            let instance = app.tracks.get_mut(idx)?.midi_instances.last_mut()?;
            instance.length = crate::clip_placement::PlacementLength::Pinned(pass_beats);
            Some(instance.id)
        })
    }

    /// "To MIDI clip" from track `track_id`'s Sampler in Slicer mode (plan 4.6): one note per
    /// slice (`slice_clip_notes`) in a clip "<sample stem> slices" on the Sampler's own track
    /// at the bar under the playhead, one pass of the play region, selected, one undo step; the
    /// Sampler window stays open. Slices with no key are left out and the Status bar says how
    /// many. A clip already there stays: the new one lies over it, as a dropped clip does.
    pub(crate) fn slices_to_midi_clip(&mut self, track_id: u64, source: &SliceClipSource) {
        use crate::lock::LockIgnorePoison;
        let Some(idx) = self.tracks.iter().position(|t| t.id == track_id) else {
            return;
        };
        let (notes, keyless) = slice_clip_notes(source);
        if notes.is_empty() {
            self.status
                .warn("To MIDI clip: no slice has a key: lower the base key".to_string());
            return;
        }
        let stem = self.tracks[idx]
            .slot
            .handle()
            .and_then(|h| h.sample_path.lock_ignore_poison().clone())
            .and_then(|path| Some(path.file_stem()?.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "Sampler".to_string());
        let anchor = self.floor_to_bar(self.playhead_beats.max(0.0));
        let name = format!("{stem} slices");
        let Some(instance) =
            self.place_new_midi_clip(idx, name, notes, anchor, source.region_beats())
        else {
            return;
        };
        self.clip_selection
            .single(crate::app_clips::SelectedClipInstance::on_track(
                track_id,
                crate::ClipKind::Midi,
                instance,
            ));
        if keyless > 0 {
            self.status.warn(format!(
                "To MIDI clip: {keyless} slices above key 127 have no key and were left out"
            ));
        } else if let Some(clip) = self.midi_library.last() {
            self.status
                .info(format!("Placed {} on the track.", clip.name));
        }
    }

    /// Opens `id`'s piano roll (the Clips browser's "activate") through
    /// `open_editor`, which closes every other editor.
    /// `from` is the placement (track id, instance id) the editor was
    /// opened from; the editor's ruler maps through it.
    pub(crate) fn open_midi_clip_piano_roll(&mut self, id: u64, from: Option<(u64, u64)>) {
        self.open_editor(EditorWindow::PianoRoll(id));
        if let Some(c) = self.midi_library.iter_mut().find(|c| c.id == id) {
            c.editor_instance = from;
        }
    }

    /// Closes a clip's piano roll. Every path must use this, not
    /// `show_piano_roll = false`, so a new clip still empty when its first
    /// piano roll closes is discarded, with every placement of it and the
    /// undo step that made it (`forget_discarded_clip`).
    pub(crate) fn close_piano_roll(&mut self, midi_id: u64) {
        if self
            .clip_play
            .as_ref()
            .is_some_and(|p| p.clip_id == midi_id)
        {
            self.stop_all();
        }
        // A closed window can't keep auditioning through it — see
        // `ClipPreview`.
        if self
            .clip_preview
            .as_ref()
            .is_some_and(|p| p.clip_id == midi_id)
        {
            self.stop_clip_preview();
        }
        let discard = if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.show_piano_roll = false;
            clip.editor_instance = None;
            clip.play_range = None;
            clip.editor_playhead = 0.0;
            std::mem::take(&mut clip.discard_if_closed_empty)
                && clip.notes.is_empty()
                && clip.automation_lanes.is_empty()
        } else {
            false
        };
        if discard {
            self.remove_midi_clip_everywhere(midi_id);
            self.forget_discarded_clip(crate::ClipRef::Midi(midi_id));
        }
    }

    /// The rename logic without an undo entry; see `rename_midi_clip`
    /// (one undo entry) vs `live_rename_midi_clip` (per keystroke).
    /// Auto-suffixes on collision; empty input falls back to the current
    /// name. `Err` only if every suffixed variant is taken.
    pub(crate) fn set_midi_clip_name(&mut self, midi_id: u64, desired: &str) -> Result<(), ()> {
        let desired = desired.trim();
        let desired = if desired.is_empty() {
            match self.midi_library.iter().find(|c| c.id == midi_id) {
                Some(clip) => clip.name.clone(),
                None => return Err(()),
            }
        } else {
            desired.to_string()
        };
        if !crate::is_reasonable_name(&desired) {
            return Err(());
        }
        let unique = make_unique_name(&desired, |n| {
            self.midi_library
                .iter()
                .any(|c| c.id != midi_id && c.name == n)
        })
        .ok_or(())?;
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.name = unique;
        }
        Ok(())
    }

    /// Renames a library clip as one undo-able action (the Clips tab's
    /// rename gesture).
    pub(crate) fn rename_midi_clip(&mut self, midi_id: u64, desired: &str) -> Result<(), ()> {
        self.push_app_undo();
        let result = self.set_midi_clip_name(midi_id, desired);
        if result.is_err() {
            // Nothing actually changed — drop the snapshot we just
            // pushed rather than leaving a no-op step on the undo stack.
            self.cancel_pending_undo();
        }
        result
    }

    /// Live-commits the piano roll's name field on a keystroke (the first
    /// one that changes the name makes the session's undo step), without touching `name_edit`: the user is still
    /// typing, and writing the trimmed/deduped name back mid-word
    /// dropped the space they had just typed.
    pub(crate) fn live_rename_midi_clip(&mut self, midi_id: u64, desired: &str) {
        let Some(old) = self
            .midi_library
            .iter()
            .find(|c| c.id == midi_id)
            .map(|c| (c.name.clone(), c.rename_step_from.is_some()))
        else {
            return;
        };
        let (old_name, open) = old;
        // One undo step per typing session: the first keystroke that
        // changes the name pushes it, `finalize_midi_clip_rename` closes it.
        if open {
            let _ = self.set_midi_clip_name(midi_id, desired);
            return;
        }
        self.push_app_undo();
        let _ = self.set_midi_clip_name(midi_id, desired);
        let changed = self
            .midi_library
            .iter()
            .find(|c| c.id == midi_id)
            .is_some_and(|c| c.name != old_name);
        if changed {
            if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
                clip.rename_step_from = Some(old_name);
            }
        } else {
            self.cancel_pending_undo();
        }
    }

    /// The name field lost focus: commit for good and show the user what
    /// the clip is actually called now (trimmed, deduped, or the old
    /// name if what they typed was blank).
    pub(crate) fn finalize_midi_clip_rename(&mut self, midi_id: u64, desired: &str) {
        let _ = self.set_midi_clip_name(midi_id, desired);
        let mut unchanged = false;
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.name_edit = clip.name.clone();
            unchanged = clip
                .rename_step_from
                .take()
                .is_some_and(|from| from == clip.name);
        }
        // Typed and then typed back: the session's step changed nothing.
        if unchanged {
            self.cancel_pending_undo();
        }
    }

    /// Duplicates a clip under a new name (`clone_midi_name`) as one undo
    /// step; the clone starts unplaced.
    pub(crate) fn clone_midi_clip(&mut self, midi_id: u64) {
        let Some(source) = self.midi_library.iter().find(|c| c.id == midi_id) else {
            return;
        };
        let notes = Vec::clone(&source.notes);
        let loop_markers = source.loop_markers();
        let new_name = clone_midi_name(&source.name, |n| {
            self.midi_library.iter().any(|c| c.name == n)
        });
        self.push_app_undo();
        self.clone_midi_clip_with(midi_id, notes, loop_markers, new_name);
    }

    /// A new unplaced library clip named `name` holding `notes` and `loop_markers`, with
    /// everything else of clip `midi_id` (generator, lanes, performance settings and seed,
    /// MIDI effects choice, note defaults); pushes no undo step. Its id, or `None` without
    /// the source.
    pub(crate) fn clone_midi_clip_with(
        &mut self,
        midi_id: u64,
        notes: Vec<midi_clip::MidiNote>,
        (loop_start, loop_end): (f32, f32),
        name: String,
    ) -> Option<u64> {
        let source = self.midi_library.iter().find(|c| c.id == midi_id)?;
        let id = self.ids.fresh_midi_clip();
        let mut clip = midi_clip::MidiClip::new(id, name);
        // Before `generator` is set: the guard on a generator clip's notes
        // would refuse the copy, which is right for every later writer.
        // Copied notes keep their ids, so the counter starts past them.
        clip.next_note_id = notes
            .iter()
            .map(|n| n.id + 1)
            .max()
            .unwrap_or(1)
            .max(source.next_note_id);
        *clip.notes_mut() = notes;
        clip.set_loop_markers(loop_start, loop_end);
        clip.generator = source.generator.clone();
        // Its notes and loop are that meter's render; a stale meter gives the wrong length.
        clip.generator_meter = source.generator_meter;
        clip.automation_lanes = source.automation_lanes.clone();
        clip.default_length = source.default_length;
        clip.default_velocity = source.default_velocity;
        clip.grid_division = source.grid_division;
        clip.performance = source.performance.clone();
        clip.midi_effects = source.midi_effects;
        self.midi_library.push(clip);
        Some(id)
    }

    /// What a new generator is tuned to: the root and scale the top bar's keyboard
    /// selector shows now.
    pub(crate) fn generator_init(&self) -> GeneratorInit {
        GeneratorInit::from_keyboard(self.keyboard_layout())
    }

    /// A new library generator clip of `kind` with its Init parameters for `init`,
    /// rendered at the current time signature; returns its id. The editor stays closed (a
    /// drop just places). Does not checkpoint: the caller wraps it with the
    /// placement in one undo step.
    pub(crate) fn create_generator_clip(
        &mut self,
        kind: GeneratorKind,
        init: GeneratorInit,
    ) -> u64 {
        self.create_generator_clip_from(kind, kind.init_for(init))
    }

    /// [`Self::create_generator_clip`] with the generator given (the smoke run's
    /// context-free Init).
    pub(crate) fn create_generator_clip_from(
        &mut self,
        kind: GeneratorKind,
        generator: Generator,
    ) -> u64 {
        // Numbered from 1 ("Schrittmacher 1"), unlike a rename's bare-name-first rule.
        let name = (1u32..)
            .map(|n| format!("{} {n}", kind.default_name()))
            .find(|candidate| self.midi_library.iter().all(|c| &c.name != candidate))
            .expect("an unbounded counter always finds a free name");
        let id = self.ids.fresh_midi_clip();
        let mut clip = midi_clip::MidiClip::new(id, name);
        clip.show_piano_roll = false;
        clip.generator = Some(generator);
        clip.rerender_generator(self.time_sig());
        self.midi_library.push(clip);
        id
    }

    /// Applies the edits a generator editor collected while its clip was
    /// borrowed. `Instant` and `Begin` checkpoint the app undo and the clip's
    /// generator history; `Continue` folds into the checkpoint a `Begin` made.
    pub(crate) fn apply_generator_edits(&mut self, edits: Vec<GeneratorEdit>) {
        let meter = self.time_sig();
        for edit in edits {
            let Some(index) = self
                .midi_library
                .iter()
                .position(|c| c.id == edit.clip_id && c.generator.is_some())
            else {
                continue;
            };
            if edit.bake {
                self.bake_generator(edit.clip_id);
                continue;
            }
            if edit.gesture == GestureEdge::Continue {
                self.within_last_undo_step(|app| {
                    app.midi_library[index].generator = Some(edit.generator);
                    app.midi_library[index].rerender_generator(meter);
                });
                continue;
            }
            self.push_app_undo();
            let clip = &mut self.midi_library[index];
            if let Some(before) = clip.generator.clone() {
                clip.generator_history
                    .push(crate::midi_generator::GeneratorEntry {
                        generator: before,
                        bar: edit.bar_before,
                    });
            }
            clip.generator = Some(edit.generator);
            clip.rerender_generator(meter);
        }
    }

    /// "Bake MIDI": the clip keeps its rendered notes and loop as plain content and
    /// loses the generator and its history, in one app undo step. Its open editor then
    /// draws the piano roll. The name stays as it is.
    pub(crate) fn bake_generator(&mut self, clip_id: u64) {
        let Some(index) = self
            .midi_library
            .iter()
            .position(|c| c.id == clip_id && c.generator.is_some())
        else {
            return;
        };
        self.as_one_undo_step(|app| {
            let clip = &mut app.midi_library[index];
            clip.generator = None;
            clip.generator_history = crate::edit_history::EditHistory::new();
        });
    }

    /// Applies one frame of a generator editor window: its edits, then the generator its
    /// own undo or redo yielded, a message for the status bar, and a rename of the clip
    /// (the Clips tab's path: made unique, one undo step).
    pub(crate) fn apply_generator_window_output(
        &mut self,
        clip_id: u64,
        output: crate::ui::generator_ui::WindowOutput,
    ) {
        self.apply_generator_edits(output.edits);
        if let Some(generator) = output.from_history {
            self.set_generator(clip_id, generator);
        }
        if output.status.is_some() {
            self.status
                .set(crate::app_state::Severity::Warn, output.status);
        }
        if let Some(name) = output.renamed {
            if self.rename_midi_clip(clip_id, &name).is_err() {
                self.status
                    .warn(format!("\"{name}\" cannot be a clip name."));
            }
        }
    }

    /// Applies a generator the editor's own undo or redo yielded: sets and
    /// re-renders with an app checkpoint, but leaves the clip's history alone
    /// (`EditHistory::undo`/`redo` already did its bookkeeping).
    pub(crate) fn set_generator(&mut self, clip_id: u64, generator: Generator) {
        let meter = self.time_sig();
        let Some(index) = self
            .midi_library
            .iter()
            .position(|c| c.id == clip_id && c.generator.is_some())
        else {
            return;
        };
        self.push_app_undo();
        let clip = &mut self.midi_library[index];
        clip.generator = Some(generator);
        clip.rerender_generator(meter);
    }

    /// Re-renders every generator clip at the current time signature: a bar is
    /// baked into `Rate::Bar` rows, the cycle and the natural length.
    pub(crate) fn rerender_generators(&mut self) {
        let meter = self.time_sig();
        for clip in &mut self.midi_library {
            clip.rerender_generator(meter);
        }
    }

    /// Deletes a library clip and every instance of it.
    pub(crate) fn delete_midi_clip(&mut self, midi_id: u64) {
        self.push_app_undo();
        self.remove_midi_clip_everywhere(midi_id);
    }

    /// Removes a library clip, every instance of it, and every reference
    /// to it: its rename, the Browser selection and the clip cursor.
    fn remove_midi_clip_everywhere(&mut self, midi_id: u64) {
        self.midi_library.retain(|c| c.id != midi_id);
        for track in &mut self.tracks {
            track.midi_instances.retain(|inst| inst.midi_id != midi_id);
        }
        self.renames.midi_rename.finish_if(&midi_id);
        if self.browser_selection.midi_clip == Some(midi_id) {
            self.browser_selection.midi_clip = None;
        }
        if self.loaded_clip.as_ref().map(|l| l.clip) == Some(crate::ClipRef::Midi(midi_id)) {
            self.loaded_clip = None;
        }
    }

    /// Display name for a dragged MIDI clip; "MIDI clip" if gone. Panics on
    /// any other payload variant (callers are guarded).
    pub(crate) fn dragged_midi_name(&self, payload: &DragPayload) -> String {
        let midi_id = match payload {
            DragPayload::NewGenerator(kind) => return kind.label().to_string(),
            DragPayload::MidiFile(path) => {
                return path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            }
            DragPayload::Instance {
                kind: crate::ClipKind::Midi,
                source,
                instance_id,
                ..
            } => self
                .tracks
                .get(source.track_idx().unwrap_or(usize::MAX))
                .and_then(|c| c.midi_instances.iter().find(|inst| inst.id == *instance_id))
                .map(|inst| inst.midi_id),
            DragPayload::MidiFromLibrary(id) => Some(*id),
            _ => None,
        };
        midi_id
            .and_then(|id| self.midi_library.iter().find(|c| c.id == id))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "MIDI clip".to_string())
    }

    /// Places a new instance of `midi_id` on `track_idx` at `start_beat`
    /// (already snapped; clamped non-negative), length unpinned so it
    /// tracks the clip. No-op if `midi_id` is gone.
    pub(crate) fn create_midi_instance(&mut self, track_idx: usize, midi_id: u64, start_beat: f32) {
        if !self.midi_library.iter().any(|c| c.id == midi_id) {
            return;
        }
        let start_beat = start_beat.max(0.0);
        self.push_app_undo();
        let id = self.ids.fresh_midi_instance();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.midi_instances.push(MidiClipInstance {
                id,
                midi_id,
                placement: crate::clip_placement::Placement::at(start_beat),
            });
        }
    }

    /// Repositions an instance (snapped unless `snap` is false), moving it
    /// to another track's list if dropped there.
    /// `move_placed_clip` for a MIDI instance.
    pub(crate) fn move_midi_instance(
        &mut self,
        source_idx: usize,
        instance_id: u64,
        target_idx: usize,
        new_start_beat: f32,
        snap: bool,
    ) {
        self.move_placed_clip(
            Self::midi_instances_mut,
            crate::ClipKind::Midi,
            &LaneOwner::Track(source_idx),
            instance_id,
            &LaneOwner::Track(target_idx),
            new_start_beat,
            snap,
        );
    }

    /// Removes one placement; the clip and other placements are untouched.
    pub(crate) fn remove_midi_instance(&mut self, track_idx: usize, instance_id: u64) {
        self.remove_placed_clip(
            Self::midi_instances_mut,
            &LaneOwner::Track(track_idx),
            instance_id,
        );
    }

    /// Finishes a Ctrl+drag duplicate: `dup` is a clone with `new_id`
    /// predicted before the row loop borrowed `self.tracks`; this bumps the
    /// counter past it and inserts it.
    pub(crate) fn finish_duplicate_midi_instance(
        &mut self,
        track_idx: usize,
        new_id: u64,
        dup: MidiClipInstance,
    ) {
        self.finish_duplicate_placed_clip(
            Self::midi_instances_mut,
            |app| &mut app.ids.next_midi_instance_id,
            &LaneOwner::Track(track_idx),
            new_id,
            dup,
        );
    }
}

/// Reads a Standard MIDI File for import; the error is the status-bar line.
fn read_midi_file(
    path: &Path,
) -> Result<(midi_file::SmfContents, crate::load_safety::LoadWarnings), String> {
    midi_file::read_smf(path).map_err(|e| format!("Failed to load {}: {e}", path.display()))
}

mod print;

#[cfg(test)]
mod generator_tests;

#[cfg(test)]
mod print_tests;

#[cfg(test)]
mod destination_tests;
#[cfg(test)]
mod group_chain_tests;
#[cfg(test)]
mod publish_notes_tests;

#[cfg(test)]
mod claim_tests;

#[cfg(test)]
mod slice_clip_tests;

#[cfg(test)]
mod midi_clip_naming_tests {
    use super::*;

    #[test]
    pub(crate) fn live_rename_dedupes_against_the_library() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let id_a = app.create_kept_midi_clip(None);
        let id_b = app.create_kept_midi_clip(None);
        let name_a = app
            .midi_library
            .iter()
            .find(|c| c.id == id_a)
            .unwrap()
            .name
            .clone();

        app.live_rename_midi_clip(id_b, &name_a);

        let name_b = app
            .midi_library
            .iter()
            .find(|c| c.id == id_b)
            .unwrap()
            .name
            .clone();
        assert_ne!(
            name_b, name_a,
            "expected a collision with clip A's name to get auto-suffixed"
        );
        assert!(
            name_b.starts_with(&name_a),
            "expected the suffixed name to extend clip A's own name"
        );
    }

    /// Typing "My Clip" one keystroke at a time: the live commits trim
    /// the trailing space off the clip's *name* but must leave the field
    /// alone, or the space the user just typed vanishes under them; the
    /// final commit is what resyncs the field.
    #[test]
    pub(crate) fn live_rename_never_writes_back_into_the_field_until_finalized() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let id = app.create_midi_clip(None);
        let set_field = |app: &mut SlimphonicApp, text: &str| {
            app.midi_library
                .iter_mut()
                .find(|c| c.id == id)
                .unwrap()
                .name_edit = text.to_string();
        };
        for typed in ["M", "My", "My ", "My C", "My Cl", "My Cli", "My Clip"] {
            set_field(&mut app, typed);
            app.live_rename_midi_clip(id, typed);
            let clip = app.midi_library.iter().find(|c| c.id == id).unwrap();
            assert_eq!(
                clip.name_edit, typed,
                "the field must keep exactly what was typed"
            );
            assert_eq!(
                clip.name,
                typed.trim(),
                "the clip follows the typing, trimmed"
            );
        }
        set_field(&mut app, "  My Clip 2  ");
        app.finalize_midi_clip_rename(id, "  My Clip 2  ");
        let clip = app.midi_library.iter().find(|c| c.id == id).unwrap();
        assert_eq!(clip.name, "My Clip 2");
        assert_eq!(
            clip.name_edit, "My Clip 2",
            "the final commit resyncs the field"
        );
    }

    #[test]
    pub(crate) fn live_rename_falls_back_to_the_previous_name_on_empty_input() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let id = app.create_midi_clip(None);
        let original = app
            .midi_library
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .name
            .clone();

        app.live_rename_midi_clip(id, "   ");

        let clip = app.midi_library.iter().find(|c| c.id == id).unwrap();
        assert_eq!(
            clip.name, original,
            "expected empty/whitespace input to fall back to the clip's last real name"
        );
        assert_eq!(
            clip.name_edit, original,
            "expected the toolbar buffer to resync to the restored name"
        );
    }

    #[test]
    pub(crate) fn live_renames_push_one_app_undo_entry_per_session() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let id = app.create_midi_clip(None);
        let stack_len_before = app.undo.undo_stack.len();

        for typed in ["R", "Re", "Ren", "Renamed Live"] {
            app.live_rename_midi_clip(id, typed);
        }

        assert_eq!(
            app.undo.undo_stack.len(),
            stack_len_before + 1,
            "per-keystroke live renames must not flood the app-level undo stack"
        );
    }
}

#[cfg(test)]
mod midi_instance_placement_tests {
    use super::*;

    #[test]
    pub(crate) fn removing_one_instance_leaves_the_library_clip_and_other_placements_alone() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 0.0);
        app.create_midi_instance(idx, midi_id, 4.0);
        assert_eq!(app.tracks[idx].midi_instances.len(), 2);

        let doomed_id = app.tracks[idx].midi_instances[0].id;
        let survivor_id = app.tracks[idx].midi_instances[1].id;
        app.remove_midi_instance(idx, doomed_id);

        assert_eq!(
            app.tracks[idx].midi_instances.len(),
            1,
            "expected only the targeted placement to be removed"
        );
        assert_eq!(app.tracks[idx].midi_instances[0].id, survivor_id);
        assert!(
            app.midi_library.iter().any(|c| c.id == midi_id),
            "the library clip itself must survive removing one of its placements"
        );
    }

    #[test]
    pub(crate) fn removing_an_instance_on_one_track_does_not_touch_another_tracks_placement() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::Sampler);
        let idx_b = app.add_track(InstrumentKind::TriadicSynth);
        let midi_id = app.create_midi_clip(Some(idx_a));
        app.create_midi_instance(idx_a, midi_id, 0.0);
        app.create_midi_instance(idx_b, midi_id, 0.0);

        let id_on_a = app.tracks[idx_a].midi_instances[0].id;
        app.remove_midi_instance(idx_a, id_on_a);

        assert!(app.tracks[idx_a].midi_instances.is_empty());
        assert_eq!(
            app.tracks[idx_b].midi_instances.len(),
            1,
            "the other track's own placement of the same clip must be untouched"
        );
    }

    #[test]
    pub(crate) fn duplicating_an_instance_copies_its_position_and_trim_without_removing_the_original(
    ) {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 2.0);
        let original = app.tracks[idx].midi_instances[0].clone();

        let mut dup = original.clone();
        dup.trim_start = 0.5; // as if the user had trimmed it before Ctrl+dragging a copy
        let new_id = app.ids.next_midi_instance_id;
        app.finish_duplicate_midi_instance(idx, new_id, dup);

        assert_eq!(
            app.tracks[idx].midi_instances.len(),
            2,
            "expected the original to stay in place alongside the new copy"
        );
        assert!(
            app.tracks[idx]
                .midi_instances
                .iter()
                .any(|i| i.id == original.id),
            "the original instance must be untouched"
        );
        let copy = app.tracks[idx]
            .midi_instances
            .iter()
            .find(|i| i.id == new_id)
            .expect("expected the duplicate at the predicted id");
        assert_eq!(copy.midi_id, original.midi_id);
        assert_eq!(copy.start_beat, original.start_beat);
        assert_eq!(copy.trim_start, 0.5);
        assert!(
            app.ids.next_midi_instance_id > new_id,
            "the id counter must have moved past the predicted id"
        );
    }

    /// `song_length_bars` falls back to `TIMELINE_BARS` for an empty song
    /// and grows past it when content needs it.
    #[test]
    pub(crate) fn song_length_bars_grows_past_the_default_span_when_content_needs_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert_eq!(
            app.song_length_bars(),
            audio::TIMELINE_BARS as f32,
            "an empty song should fall back to the default span"
        );

        let midi_id = app.create_midi_clip(Some(idx));
        // A note starting at beat 100 — well past the old fixed 8-bar
        // (32-beat, at this project's default 4/4) span.
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.notes.push(midi_clip::MidiNote {
                id: 1,
                note: 60,
                start_beat: 100.0,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            });
        }
        app.create_midi_instance(idx, midi_id, 0.0);

        assert!(app.song_length_bars() > audio::TIMELINE_BARS as f32, "expected the song's length to grow past the old fixed span to fit the placed note, got {} bars", app.song_length_bars());
    }

    /// `loop_length_bars` tracks the last content, not the `TIMELINE_BARS`
    /// floor: a short project looked like it never looped.
    #[test]
    pub(crate) fn loop_length_bars_tracks_real_content_not_the_timeline_bars_floor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert_eq!(
            app.loop_length_bars(),
            1.0,
            "an empty song should still loop something, not a literal zero-length span"
        );

        let midi_id = app.create_midi_clip(Some(idx));
        // A one-beat note at bar 2; its bar ends at beat 8, short of the
        // 32-beat floor.
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.notes.push(midi_clip::MidiNote {
                id: 1,
                note: 60,
                start_beat: 4.0,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            });
        }
        app.create_midi_instance(idx, midi_id, 0.0);

        assert_eq!(app.loop_length_bars(), 2.0, "expected the loop point to end at the note's own bar, not wait out the TIMELINE_BARS floor");
        assert_eq!(
            app.song_length_bars(),
            audio::TIMELINE_BARS as f32,
            "the Tracks pane's own displayed span should still keep its minimum floor"
        );
    }
}

#[cfg(test)]
mod midi_default_naming_tests {
    use super::*;

    #[test]
    pub(crate) fn suffix_counts_one_through_z_then_recurses_with_a_z_prefix() {
        assert_eq!(midi_default_suffix(1), "1");
        assert_eq!(midi_default_suffix(9), "9");
        assert_eq!(midi_default_suffix(10), "A");
        assert_eq!(midi_default_suffix(35), "Z");
        assert_eq!(midi_default_suffix(36), "Z1");
        assert_eq!(midi_default_suffix(37), "Z2");
        assert_eq!(midi_default_suffix(70), "ZZ");
        assert_eq!(midi_default_suffix(71), "ZZ1");
    }

    #[test]
    pub(crate) fn suffix_ordering_sorts_digits_before_letters_as_plain_strings() {
        // A plain lexicographic sort must already order these.
        let mut names: Vec<String> = (1..=40).map(midi_default_suffix).collect();
        let sorted = {
            let mut s = names.clone();
            s.sort();
            s
        };
        names.sort();
        assert_eq!(names, sorted);
        assert!(
            names.iter().position(|n| n == "9").unwrap()
                < names.iter().position(|n| n == "A").unwrap()
        );
        assert!(
            names.iter().position(|n| n == "Z").unwrap()
                < names.iter().position(|n| n == "Z1").unwrap()
        );
    }

    #[test]
    pub(crate) fn first_alphanumeric_word_skips_a_leading_pure_number() {
        assert_eq!(first_alphanumeric_word("Vital"), Some("Vital".to_string()));
        assert_eq!(
            first_alphanumeric_word("3. Vital"),
            Some("Vital".to_string())
        );
        assert_eq!(
            first_alphanumeric_word("12 Vital"),
            Some("Vital".to_string())
        );
        assert_eq!(first_alphanumeric_word("123"), None);
        assert_eq!(first_alphanumeric_word(""), None);
    }

    #[test]
    pub(crate) fn default_clip_names_increment_from_the_source_tracks_word() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let base_word = first_alphanumeric_word(&app.tracks[idx].name).unwrap();

        let id1 = app.create_kept_midi_clip(Some(idx));
        let id2 = app.create_kept_midi_clip(Some(idx));
        let name1 = app
            .midi_library
            .iter()
            .find(|c| c.id == id1)
            .unwrap()
            .name
            .clone();
        let name2 = app
            .midi_library
            .iter()
            .find(|c| c.id == id2)
            .unwrap()
            .name
            .clone();
        assert_eq!(name1, format!("{base_word}_1"));
        assert_eq!(name2, format!("{base_word}_2"));
    }

    #[test]
    pub(crate) fn new_midi_button_falls_back_to_plain_midi_naming_with_no_source_track() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let id = app.create_midi_clip(None);
        assert_eq!(
            app.midi_library.iter().find(|c| c.id == id).unwrap().name,
            "MIDI"
        );
    }

    #[test]
    pub(crate) fn closing_a_freshly_created_empty_clip_discards_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let id = app.create_midi_clip(Some(idx));
        assert!(app.midi_library.iter().any(|c| c.id == id));

        app.close_piano_roll(id);
        assert!(
            !app.midi_library.iter().any(|c| c.id == id),
            "an empty, never-edited clip should be discarded on close"
        );
    }

    #[test]
    pub(crate) fn closing_a_freshly_created_clip_with_notes_keeps_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let id = app.create_midi_clip(Some(idx));
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == id) {
            clip.notes.push(midi_clip::MidiNote {
                id: 1,
                note: 60,
                start_beat: 0.0,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            });
        }

        app.close_piano_roll(id);
        assert!(
            app.midi_library.iter().any(|c| c.id == id),
            "a clip with notes should survive closing"
        );
    }

    #[test]
    pub(crate) fn floor_to_bar_rounds_down_to_the_containing_bars_start() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        app.time_sig_num = 4;
        assert_eq!(app.floor_to_bar(0.0), 0.0);
        assert_eq!(app.floor_to_bar(3.9), 0.0);
        assert_eq!(app.floor_to_bar(4.0), 4.0);
        assert_eq!(app.floor_to_bar(5.7), 4.0);
        assert_eq!(app.floor_to_bar(11.99), 8.0);
    }

    /// Bars are true bars: 6/8 is three quarters, 7/8 three and a half.
    #[test]
    pub(crate) fn floor_to_bar_counts_true_bars_in_eighth_meters() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        (app.time_sig_num, app.time_sig_den) = (6, 8);
        assert_eq!(app.bar_beats(), 3.0);
        assert_eq!(app.floor_to_bar(2.9), 0.0);
        assert_eq!(app.floor_to_bar(3.0), 3.0);
        assert_eq!(app.floor_to_bar(11.99), 9.0);
        (app.time_sig_num, app.time_sig_den) = (7, 8);
        assert_eq!(app.bar_beats(), 3.5);
        assert_eq!(app.floor_to_bar(3.4), 0.0);
        assert_eq!(app.floor_to_bar(3.5), 3.5);
        assert_eq!(app.floor_to_bar(7.2), 7.0);
        assert_eq!(app.floor_to_bar(11.99), 10.5);
    }

    /// The loop and the song's span round up to true bars in 6/8 and 7/8.
    #[test]
    pub(crate) fn loop_and_song_length_count_true_bars_in_eighth_meters() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        // A note ending at quarter 5.
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.notes.push(midi_clip::MidiNote {
                id: 1,
                note: 60,
                start_beat: 4.0,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            });
        }
        app.create_midi_instance(idx, midi_id, 0.0);
        // 4/4: the clip is two bars, the loop eight quarters.
        assert_eq!(app.song_length_beats(), 8.0);
        assert_eq!(
            (app.loop_length_bars(), app.loop_length_beats()),
            (2.0, 8.0)
        );
        // 6/8: the clip rounds up to two 3-quarter bars.
        (app.time_sig_num, app.time_sig_den) = (6, 8);
        assert_eq!(app.song_length_beats(), 6.0);
        assert_eq!(
            (app.loop_length_bars(), app.loop_length_beats()),
            (2.0, 6.0)
        );
        // 7/8: two bars of 3.5 quarters.
        (app.time_sig_num, app.time_sig_den) = (7, 8);
        assert_eq!(app.song_length_beats(), 7.0);
        assert_eq!(
            (app.loop_length_bars(), app.loop_length_beats()),
            (2.0, 7.0)
        );
        assert_eq!(app.song_length_bars(), audio::TIMELINE_BARS as f32);
    }
}

#[cfg(test)]
mod midi_orphan_cleanup_tests {
    use super::*;

    pub(crate) fn temp_project_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_midi_orphan_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(crate) fn midi_file_count(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir.join("midi"))
            .map(|entries| entries.flatten().filter(|e| e.path().is_file()).count())
            .unwrap_or(0)
    }

    /// The "rename-orphan bug": `.mid` files are named after the current
    /// clip name, so a rename left the old file behind until
    /// `cleanup_unused_midi` swept it on the next save.
    #[test]
    pub(crate) fn renaming_a_midi_clip_removes_its_old_mid_file_on_next_save() {
        // `save_project` writes the real settings file unless sandboxed.
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonicApp::new(ctx, None, None);
            let idx = app.add_track(InstrumentKind::Sampler);
            let midi_id = app.create_midi_clip(Some(idx));

            let dir = temp_project_dir("rename");
            app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("first save should succeed");
            assert_eq!(
                midi_file_count(&dir),
                1,
                "expected exactly one .mid file after the first save"
            );

            app.rename_midi_clip(midi_id, "Renamed Clip")
                .expect("rename should succeed");
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("second save should succeed");

            assert_eq!(midi_file_count(&dir), 1, "renaming and re-saving must leave exactly one .mid file, not an old one plus a new one");

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// A deleted clip's `.mid` file lingered forever; the same sweep
    /// fixes this half.
    #[test]
    pub(crate) fn deleting_a_midi_clip_removes_its_mid_file_on_next_save() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonicApp::new(ctx, None, None);
            let idx = app.add_track(InstrumentKind::Sampler);
            let midi_id = app.create_midi_clip(Some(idx));

            let dir = temp_project_dir("delete");
            app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("first save should succeed");
            assert_eq!(
                midi_file_count(&dir),
                1,
                "expected exactly one .mid file after the first save"
            );

            app.delete_midi_clip(midi_id);
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("second save should succeed");

            assert_eq!(
                midi_file_count(&dir),
                0,
                "deleting the clip and re-saving must remove its now-orphaned .mid file"
            );

            std::fs::remove_dir_all(&dir).ok();
        });
    }
}

#[cfg(test)]
mod ghost_note_tests {
    use super::*;
    use crate::clip_placement::{Placement, PlacementLength};

    fn clip_with_notes(id: u64, starts: &[f32]) -> midi_clip::MidiClip {
        let mut clip = midi_clip::MidiClip::new(id, format!("Clip {id}"));
        for (i, &start_beat) in starts.iter().enumerate() {
            clip.notes.push(midi_clip::MidiNote {
                id: i as u64 + 1,
                note: 60,
                start_beat,
                length_beats: 0.5,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            });
        }
        clip
    }

    fn track_placing(id: u64, midi_id: u64, start_beat: f32, length: PlacementLength) -> Track {
        let mut track = Track::new("T", audio::TrackHandle::new(id), id);
        track.midi_instances.push(MidiClipInstance {
            id,
            midi_id,
            placement: Placement {
                start_beat,
                trim_start: 0.0,
                length,
            },
        });
        track
    }

    fn ghost_starts(ghosts: &[crate::piano_roll::GhostClip]) -> Vec<f32> {
        ghosts
            .iter()
            .flat_map(|g| {
                g.notes
                    .iter()
                    .map(move |n| n.start_beat + g.transpose_beats)
            })
            .collect()
    }

    #[test]
    fn a_stretched_looped_clip_ghosts_its_repeats_where_playback_plays_them() {
        // The edited clip, 16 beats long, placed at beat 8 (its reference).
        let edited = clip_with_notes(1, &[0.0, 15.0]);
        // Under it: one bar with notes at 0 and 2, looping that bar,
        // stretched to four bars from beat 4.
        let mut looped = clip_with_notes(2, &[0.0, 2.0]);
        looped.loop_start = 0.0;
        looped.loop_end = 4.0;
        let library = vec![edited, looped];
        let tracks = vec![
            track_placing(1, 1, 8.0, PlacementLength::FollowsClip),
            track_placing(2, 2, 4.0, PlacementLength::Pinned(16.0)),
        ];

        let ghosts = ghost_clips_for(&tracks, &library, 1, 4.0);
        let playback: Vec<f32> = crate::instance_notes(&tracks[1].midi_instances[0], &library, 4.0)
            .iter()
            .map(|n| n.start_beat - 8.0)
            .collect();
        assert_eq!(
            ghost_starts(&ghosts),
            playback,
            "ghosts are the notes playback plays, in the edited clip's beats"
        );
        assert_eq!(
            ghost_starts(&ghosts),
            vec![-4.0, -2.0, 0.0, 2.0, 4.0, 6.0, 8.0, 10.0]
        );
    }

    #[test]
    fn a_plain_clip_ghosts_its_own_notes_unchanged() {
        let edited = clip_with_notes(1, &[0.0, 7.0]);
        let plain = clip_with_notes(2, &[1.0, 3.0]);
        let library = vec![edited, plain];
        let tracks = vec![
            track_placing(1, 1, 8.0, PlacementLength::FollowsClip),
            track_placing(2, 2, 10.0, PlacementLength::FollowsClip),
            // A later second placement of the edited clip: the first one
            // stays the reference.
            track_placing(3, 1, 40.0, PlacementLength::FollowsClip),
        ];
        let ghosts = ghost_clips_for(&tracks, &library, 1, 4.0);
        assert_eq!(ghost_starts(&ghosts), vec![3.0, 5.0]);
    }

    #[test]
    fn a_track_naming_its_notes_casts_no_ghosts_but_the_others_still_do() {
        let library = vec![
            clip_with_notes(1, &[0.0]),
            clip_with_notes(2, &[1.0]),
            clip_with_notes(3, &[2.0]),
        ];
        let tracks = vec![
            track_placing(1, 1, 0.0, PlacementLength::FollowsClip),
            track_placing(2, 2, 0.0, PlacementLength::FollowsClip),
            track_placing(3, 3, 0.0, PlacementLength::FollowsClip),
        ];
        // Track id 2 stands in for the Drum Kit.
        let ghosts = ghost_clips_unless(&tracks, &library, 1, 4.0, |t| {
            t.midi_instances[0].midi_id == 2
        });
        assert_eq!(ghost_starts(&ghosts), vec![2.0]);
    }

    #[test]
    fn a_clip_outside_the_reference_window_casts_no_ghosts() {
        let library = vec![clip_with_notes(1, &[0.0, 3.0]), clip_with_notes(2, &[0.0])];
        let tracks = vec![
            track_placing(1, 1, 0.0, PlacementLength::FollowsClip),
            track_placing(2, 2, 20.0, PlacementLength::FollowsClip),
        ];
        assert!(ghost_clips_for(&tracks, &library, 1, 4.0).is_empty());
    }
}

/// A new clip made and discarded in one go leaves the undo history as it
/// was (`forget_discarded_clip`).
#[cfg(test)]
mod discarded_new_clip_undo_tests {
    use super::*;

    /// An app with one empty Instrument track, and its undo depth.
    fn app() -> (SlimphonicApp, usize, usize) {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_empty_instrument_track();
        let depth = app.undo.undo_stack.len();
        (app, idx, depth)
    }

    fn add_note(app: &mut SlimphonicApp, id: u64) {
        let clip = app.midi_library.iter_mut().find(|c| c.id == id).unwrap();
        clip.notes.push(midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
    }

    /// Double-click on the lane, close the piano roll empty: clip, its
    /// placement and its undo step all gone; the next undo is the one
    /// before (adding the track).
    #[test]
    fn an_empty_new_clip_closed_leaves_the_undo_stack_as_it_was() {
        let (mut app, idx, depth) = app();
        let id = app.add_midi_clip_at(idx, 5.0);
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "made as one step");
        assert_eq!(app.tracks[idx].midi_instances.len(), 1);
        assert_eq!(app.tracks[idx].midi_instances[0].start_beat, 4.0);

        app.close_piano_roll(id);
        assert!(app.midi_library.iter().all(|c| c.id != id));
        assert!(app.tracks[idx].midi_instances.is_empty());
        assert_eq!(app.undo.undo_stack.len(), depth, "no ghost step");
        app.undo();
        assert!(app.tracks.is_empty(), "undo goes straight to the track add");
        assert!(app.midi_library.is_empty());
    }

    /// A second double-click while the first new clip's piano roll is
    /// still open closes (and so discards) the first one: neither leaves
    /// a step, and no undo or redo ever brings the first one back.
    #[test]
    fn two_empty_new_clips_in_a_row_leave_no_steps() {
        let (mut app, idx, depth) = app();
        let first = app.add_midi_clip_at(idx, 0.0);
        let second = app.add_midi_clip_at(idx, 8.0);
        app.open_midi_clip_piano_roll(second, None);
        assert!(app.midi_library.iter().all(|c| c.id != first));
        assert_eq!(app.undo.undo_stack.len(), depth + 1);

        // Undo the second clip: the first must not reappear.
        app.undo();
        assert!(app.midi_library.is_empty());
        assert!(app.tracks[idx].midi_instances.is_empty());
        app.redo();
        assert_eq!(app.tracks[idx].midi_instances.len(), 1);

        app.close_piano_roll(second);
        assert!(app.midi_library.is_empty());
        assert_eq!(app.undo.undo_stack.len(), depth);
    }

    /// Steps taken while the new clip's piano roll was open stay, without
    /// the clip: undoing one never brings it back.
    #[test]
    fn a_step_taken_meanwhile_stays_but_forgets_the_clip() {
        let (mut app, idx, depth) = app();
        let id = app.add_midi_clip_at(idx, 0.0);
        let other = app.add_automation_track();
        app.close_piano_roll(id);
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "the track add stays");
        app.undo();
        assert_eq!(app.tracks.len(), other, "the automation track went");
        assert!(app.midi_library.is_empty(), "the clip stays gone");
        assert!(app.tracks[idx].midi_instances.is_empty());
    }

    #[test]
    fn a_new_clip_with_notes_keeps_its_step() {
        let (mut app, idx, depth) = app();
        let id = app.add_midi_clip_at(idx, 0.0);
        add_note(&mut app, id);
        app.close_piano_roll(id);
        assert!(app.midi_library.iter().any(|c| c.id == id));
        assert_eq!(app.undo.undo_stack.len(), depth + 1);
    }

    #[test]
    fn closing_the_piano_roll_clears_the_editors_runtime_range_state() {
        let (mut app, idx, _) = app();
        let id = app.add_midi_clip_at(idx, 0.0);
        add_note(&mut app, id);
        let from = (app.tracks[idx].id, app.tracks[idx].midi_instances[0].id);
        app.open_midi_clip_piano_roll(id, Some(from));
        let clip = app.midi_library.iter_mut().find(|c| c.id == id).unwrap();
        assert_eq!(clip.editor_instance, Some(from));
        clip.play_range = Some((1.0, 2.0));
        clip.editor_playhead = 1.5;
        app.close_piano_roll(id);
        let clip = app.midi_library.iter().find(|c| c.id == id).unwrap();
        assert_eq!(clip.editor_instance, None);
        assert_eq!(clip.play_range, None);
        assert_eq!(clip.editor_playhead, 0.0);
    }

    /// Only the first close can discard it: emptied later, it stays.
    #[test]
    fn a_kept_clip_emptied_later_is_never_discarded() {
        let (mut app, idx, _) = app();
        let id = app.add_midi_clip_at(idx, 0.0);
        add_note(&mut app, id);
        app.close_piano_roll(id);
        app.open_midi_clip_piano_roll(id, None);
        app.midi_library
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap()
            .notes
            .clear();
        app.close_piano_roll(id);
        assert!(app.midi_library.iter().any(|c| c.id == id));
        assert_eq!(app.tracks[idx].midi_instances.len(), 1);
    }

    /// The automation side shares the mechanism: opening a second untouched
    /// new clip closes (and so discards) the first, and neither leaves a step.
    #[test]
    fn untouched_new_automation_clips_opened_in_a_row_leave_no_steps() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_automation_track();
        let depth = app.undo.undo_stack.len();
        app.add_automation_clip_at(idx, 0.0);
        app.add_automation_clip_at(idx, 8.0);
        assert_eq!(
            app.automation_library.len(),
            1,
            "the first went with its editor"
        );
        assert_eq!(app.tracks[idx].automation_instances.len(), 1);
        let second = app.tracks[idx].automation_instances[0].clip_id;
        app.close_automation_editor(second);
        assert!(app.automation_library.is_empty());
        assert!(app.tracks[idx].automation_instances.is_empty());
        assert_eq!(app.undo.undo_stack.len(), depth);
        app.undo();
        assert!(app.tracks.is_empty(), "undo goes straight to the track add");
        assert!(app.automation_library.is_empty());
    }
}

#[cfg(test)]
mod delete_tests {
    use crate::{ClipRef, SlimphonicApp};
    use eframe::egui;

    /// Deleting a MIDI clip forgets it everywhere: the Browser selection
    /// and the clip cursor no longer name it, as for an automation clip.
    #[test]
    fn deleting_a_midi_clip_clears_its_selection_and_cursor() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let id = app.create_midi_clip(None);
        app.browser_selection.midi_clip = Some(id);
        app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(id)));
        app.delete_midi_clip(id);
        assert_eq!(app.browser_selection.midi_clip, None);
        assert!(app.loaded_clip.is_none());
    }
}

/// A Group holding an Instrument track takes MIDI clips, and they play on
/// every instrument below it (plan `20261009.VisualTweaks` V6).
#[cfg(test)]
mod group_midi_tests {
    use super::*;
    use crate::track_hierarchy::tests::{top, Node};
    use crate::track_hierarchy::{accepts_midi_clips, instruments_below};
    use crate::TrackKind;
    use eframe::egui;

    fn under(id: u64, kind: TrackKind, group: u64) -> Node {
        Node {
            parent: Some(group),
            ..top(id, kind)
        }
    }

    #[test]
    fn only_an_instrument_or_a_group_holding_one_accepts_midi_clips() {
        let nodes = vec![
            top(1, TrackKind::Instrument),
            top(2, TrackKind::Group), // empty
            top(3, TrackKind::Bus),
            top(4, TrackKind::Group),
            under(41, TrackKind::Instrument, 4),
            under(411, TrackKind::Automation, 41),
            top(5, TrackKind::Group), // holds only a Bus
            under(51, TrackKind::Bus, 5),
            top(6, TrackKind::Sample),
        ];
        let accepts = |id| accepts_midi_clips(&nodes, id);
        assert!(accepts(1) && accepts(4) && accepts(41));
        assert!(!accepts(2) && !accepts(3) && !accepts(5) && !accepts(51) && !accepts(6));
        assert!(!accepts(411) && !accepts(99));
        assert_eq!(instruments_below(&nodes, 4), vec![41]);
        assert_eq!(
            crate::track_hierarchy::midi_lane_ids(&nodes),
            [1, 4, 41].into_iter().collect()
        );
    }

    /// Two empty Instrument tracks grouped, one clip with a note at beat 1
    /// in the library. Returns the app, the group's and the children's
    /// indices and the clip id.
    pub(super) fn grouped_pair() -> (SlimphonicApp, usize, usize, usize, u64) {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let a = app.add_empty_instrument_track();
        let b = app.add_empty_instrument_track();
        let ids = [app.tracks[a].id, app.tracks[b].id];
        let group_id = app.group_tracks(&ids).expect("grouped");
        let group = app.tracks.iter().position(|t| t.id == group_id).unwrap();
        let a = app.tracks.iter().position(|t| t.id == ids[0]).unwrap();
        let b = app.tracks.iter().position(|t| t.id == ids[1]).unwrap();
        let mut clip = midi_clip::MidiClip::new(7, "Clip".to_string());
        clip.notes.push(midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 1.0,
            length_beats: 0.5,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        app.midi_library.push(clip);
        (app, group, a, b, 7)
    }

    fn published(app: &SlimphonicApp, idx: usize) -> Vec<(u8, f32)> {
        app.tracks[idx]
            .track
            .midi_notes
            .with_published(|s| s.notes().iter().map(|n| (n.note, n.start_beat)).collect())
    }

    #[test]
    fn a_group_clip_plays_on_every_instrument_below_and_follows_a_move() {
        let (mut app, group, a, b, clip) = grouped_pair();
        app.create_midi_instance(group, clip, 4.0);
        app.publish_midi_notes(4.0);
        assert_eq!(published(&app, a), vec![(60, 5.0)]);
        assert_eq!(published(&app, b), vec![(60, 5.0)]);
        assert!(
            published(&app, group).is_empty(),
            "the Group has no instrument"
        );

        let inst = app.tracks[group].midi_instances[0].id;
        app.move_midi_instance(group, inst, a, 8.0, false);
        app.publish_midi_notes(4.0);
        assert_eq!(published(&app, a), vec![(60, 9.0)]);
        assert!(published(&app, b).is_empty());
    }

    #[test]
    fn group_and_own_clips_add_up_and_an_unchanged_frame_republishes_nothing() {
        let (mut app, group, a, _b, clip) = grouped_pair();
        app.create_midi_instance(group, clip, 0.0);
        app.create_midi_instance(a, clip, 8.0);
        app.publish_midi_notes(4.0);
        assert_eq!(published(&app, a), vec![(60, 1.0), (60, 9.0)]);
        let offers = app.tracks[a].track.midi_notes.offer_count();
        app.publish_midi_notes(4.0);
        assert_eq!(app.tracks[a].track.midi_notes.offer_count(), offers);
    }

    #[test]
    fn a_groups_clips_are_kept_when_its_last_instrument_leaves() {
        let (mut app, group, a, b, clip) = grouped_pair();
        app.create_midi_instance(group, clip, 0.0);
        let group_id = app.tracks[group].id;
        for idx in [a, b] {
            app.tracks[idx].kind = TrackKind::Bus;
        }
        assert!(!accepts_midi_clips(&app.tracks, group_id));
        assert_eq!(app.tracks[group].midi_instances.len(), 1);
        app.tracks[a].kind = TrackKind::Instrument;
        assert!(accepts_midi_clips(&app.tracks, group_id));
        app.publish_midi_notes(4.0);
        assert_eq!(published(&app, a), vec![(60, 1.0)]);
    }

    #[test]
    fn hidden_group_clips_still_count_for_the_song_length() {
        let (mut app, group, a, b, clip) = grouped_pair();
        app.create_midi_instance(group, clip, 64.0);
        for idx in [a, b] {
            app.tracks[idx].kind = TrackKind::Bus;
        }
        assert!(!accepts_midi_clips(&app.tracks, app.tracks[group].id));
        assert!(app.song_length_beats() >= 64.0 + 4.0);
    }

    #[test]
    fn live_input_aimed_at_a_group_reaches_every_instrument_below() {
        let (mut app, group, a, b, _clip) = grouped_pair();
        let handles =
            |app: &SlimphonicApp, idx: &[usize]| -> Vec<*const crate::audio::TrackHandle> {
                idx.iter()
                    .map(|&i| std::sync::Arc::as_ptr(&app.tracks[i].track))
                    .collect()
            };
        let targets = |app: &SlimphonicApp| -> Vec<*const crate::audio::TrackHandle> {
            app.live_input_targets()
                .iter()
                .map(std::sync::Arc::as_ptr)
                .collect()
        };
        app.selection = crate::Selection::single(app.tracks[group].id);
        assert_eq!(targets(&app), handles(&app, &[a, b]));
        app.selection = crate::Selection::single(app.tracks[b].id);
        assert_eq!(targets(&app), handles(&app, &[b]));
        app.selection = crate::Selection::single(app.tracks[group].id);
        app.tracks[a].kind = TrackKind::Bus;
        assert_eq!(targets(&app), handles(&app, &[b]));
    }

    #[test]
    fn placing_a_clip_on_a_group_undoes() {
        let (mut app, group, _a, _b, clip) = grouped_pair();
        app.create_midi_instance(group, clip, 0.0);
        assert_eq!(app.tracks[group].midi_instances.len(), 1);
        app.undo();
        let group = app
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Group)
            .unwrap();
        assert!(app.tracks[group].midi_instances.is_empty());
    }

    #[test]
    fn a_groups_midi_instances_survive_save_and_load() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, group, _a, _b, clip) = grouped_pair();
            app.create_midi_instance(group, clip, 4.0);
            let dir =
                std::env::temp_dir().join(format!("slimphonic_group_midi_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save");

            let mut loaded = SlimphonicApp::new(egui::Context::default(), None, None);
            loaded.open_project(dir.clone()).expect("open");
            let g = loaded
                .tracks
                .iter()
                .find(|t| t.kind == TrackKind::Group)
                .expect("the Group came back");
            assert_eq!(g.midi_instances.len(), 1);
            assert_eq!(g.midi_instances[0].start_beat, 4.0);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn a_groups_clip_previews_on_the_group_itself() {
        let (mut app, group, _a, _b, clip) = grouped_pair();
        app.create_midi_instance(group, clip, 0.0);
        assert_eq!(
            app.resolved_preview_track_id(clip),
            Some(app.tracks[group].id)
        );
    }

    fn drain(app: &SlimphonicApp, idx: usize) -> Vec<crate::live_events::LiveEvent> {
        std::iter::from_fn(|| app.tracks[idx].track.pop_live_event()).collect()
    }

    #[test]
    fn previewing_a_groups_clip_sounds_every_instrument_below_and_not_the_group() {
        use crate::live_events::LiveEvent::NoteOn;
        let (mut app, group, a, b, clip) = grouped_pair();
        app.create_midi_instance(group, clip, 0.0);
        app.start_clip_preview(clip);
        app.ui_time += 1.0; // 2 beats at 120 bpm: past the note at beat 1
        app.step_clip_preview(&egui::Context::default());
        let on = vec![NoteOn {
            note: 60,
            velocity: 100,
            channel: 0,
        }];
        assert_eq!(drain(&app, a), on);
        assert_eq!(drain(&app, b), on);
        assert!(drain(&app, group).is_empty());
    }

    #[test]
    fn an_instrument_target_previews_on_exactly_one_track() {
        let (mut app, _group, a, b, clip) = grouped_pair();
        app.create_midi_instance(a, clip, 0.0);
        let target = app.resolved_preview_track_id(clip).unwrap();
        assert_eq!(target, app.tracks[a].id);
        let handles = app.note_sink_handles(target);
        assert_eq!(handles.len(), 1);
        assert!(std::sync::Arc::ptr_eq(&handles[0], &app.tracks[a].track));
        assert!(!std::sync::Arc::ptr_eq(&handles[0], &app.tracks[b].track));
    }

    #[test]
    fn the_dropdown_names_a_group_with_its_instrument_count() {
        let (app, group, a, _b, _clip) = grouped_pair();
        let name = app.tracks[group].name.clone();
        assert_eq!(
            crate::app_clip_preview::preview_target_label(&app.tracks, app.tracks[group].id, &name),
            format!("{name} (2 instruments)")
        );
        assert_eq!(
            crate::app_clip_preview::preview_target_label(&app.tracks, app.tracks[a].id, "Piano"),
            "Piano"
        );
    }

    #[test]
    fn a_group_of_many_instruments_previews_the_first_sixteen_and_says_so() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let ids: Vec<u64> = (0..18)
            .map(|_| {
                let i = app.add_empty_instrument_track();
                app.tracks[i].id
            })
            .collect();
        let group = app.group_tracks(&ids).expect("grouped");
        let capped = crate::track_hierarchy::midi_destination(&app.tracks, group);
        let total = crate::track_hierarchy::midi_destination_uncapped(&app.tracks, group).len();
        assert_eq!((capped.len(), total), (16, 18));
        assert_eq!(capped, ids[..16].to_vec());
        app.midi_library
            .push(midi_clip::MidiClip::new(7, "Clip".to_string()));
        let group_idx = app.tracks.iter().position(|t| t.id == group).unwrap();
        app.create_midi_instance(group_idx, 7, 0.0);
        app.start_clip_preview(7);
        assert!(app.status.text().is_some_and(|m| m.contains("16 of 18")));
    }

    #[test]
    fn a_piano_roll_key_reaches_every_instrument_of_a_group() {
        use crate::live_events::LiveEvent::{NoteOff, NoteOn};
        let (app, group, a, b, _clip) = grouped_pair();
        let handles = app.note_sink_handles(app.tracks[group].id);
        let mut held = None;
        crate::app_clip_preview::step_held_piano_key(
            &mut held,
            Some((handles.clone(), 64)),
            |x, y| x.len() == y.len(),
            |ts, p| ts.iter().for_each(|t| t.note_on(p, 90)),
            |ts, p| ts.iter().for_each(|t| t.note_off(p)),
        );
        for idx in [a, b] {
            assert_eq!(
                drain(&app, idx),
                vec![NoteOn {
                    note: 64,
                    velocity: 90,
                    channel: 0
                }]
            );
        }
        crate::app_clip_preview::step_held_piano_key(
            &mut held,
            None,
            |x, y| x.len() == y.len(),
            |ts, p| ts.iter().for_each(|t| t.note_on(p, 90)),
            |ts, p| ts.iter().for_each(|t| t.note_off(p)),
        );
        for idx in [a, b] {
            assert_eq!(
                drain(&app, idx),
                vec![NoteOff {
                    note: 64,
                    channel: 0
                }]
            );
        }
    }
}

#[cfg(test)]
mod song_playhead_tests {
    use super::*;
    use crate::clip_placement::PlacementLength;

    const BAR: f32 = 4.0;

    fn app_with_clip() -> (SlimphonicApp, usize, u64) {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let clip = app.create_midi_clip(Some(idx));
        (app, idx, clip)
    }

    fn at(app: &SlimphonicApp, clip: u64, song_beat: f32, prefer: Option<u64>) -> Option<f32> {
        song_to_content_beat(&app.tracks, &app.midi_library, clip, song_beat, BAR, prefer)
    }

    /// A plain one-bar clip at beat 8: the song's beat less the start,
    /// nothing outside the placement.
    #[test]
    fn a_plain_clip_maps_the_song_beat_from_its_start() {
        let (mut app, idx, clip) = app_with_clip();
        app.create_midi_instance(idx, clip, 8.0);
        assert_eq!(at(&app, clip, 7.9, None), None);
        assert_eq!(at(&app, clip, 8.0, None), Some(0.0));
        assert_eq!(at(&app, clip, 10.5, None), Some(2.5));
        assert_eq!(at(&app, clip, 12.0, None), None, "the end is outside");
    }

    /// A left-trimmed placement enters its content at the trim.
    #[test]
    fn a_trimmed_clip_enters_its_content_at_the_trim() {
        let (mut app, idx, clip) = app_with_clip();
        app.create_midi_instance(idx, clip, 8.0);
        let inst = &mut app.tracks[idx].midi_instances[0];
        inst.placement.trim_start = 1.0;
        inst.placement.length = PlacementLength::Pinned(3.0);
        assert_eq!(at(&app, clip, 8.0, None), Some(1.0));
        assert_eq!(at(&app, clip, 10.5, None), Some(3.5));
        assert_eq!(at(&app, clip, 11.0, None), None);
    }

    /// A looped clip stretched to three bars plays its intro once, then
    /// goes round its loop (1..3), as playback does.
    #[test]
    fn a_looped_clip_goes_round_its_loop() {
        let (mut app, idx, clip) = app_with_clip();
        app.midi_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap()
            .set_loop_markers(1.0, 3.0);
        app.create_midi_instance(idx, clip, 0.0);
        app.tracks[idx].midi_instances[0].placement.length = PlacementLength::Pinned(12.0);
        assert_eq!(at(&app, clip, 2.5, None), Some(2.5), "the intro, once");
        assert_eq!(
            at(&app, clip, 3.0, None),
            Some(1.0),
            "back to the loop start"
        );
        assert_eq!(at(&app, clip, 6.5, None), Some(2.5));
        assert_eq!(at(&app, clip, 11.0, None), Some(1.0));
    }

    /// A clip placed on two tracks at overlapping times: the placement on
    /// the resolved track wins; without it, the first track's.
    #[test]
    fn the_resolved_tracks_placement_wins() {
        let (mut app, a, clip) = app_with_clip();
        let b = app.add_track(InstrumentKind::Sampler);
        app.create_midi_instance(a, clip, 0.0);
        app.create_midi_instance(b, clip, 2.0);
        let b_id = app.tracks[b].id;
        assert_eq!(at(&app, clip, 3.0, None), Some(3.0), "the first track's");
        assert_eq!(
            at(&app, clip, 3.0, Some(b_id)),
            Some(1.0),
            "the resolved one's"
        );
        // Outside the resolved track's placement, another track's still shows.
        assert_eq!(at(&app, clip, 1.0, Some(b_id)), Some(1.0));
    }

    /// A clip placed on a Group (its instruments play it) maps through the
    /// Group's placement, which is also what its preview resolves to.
    #[test]
    fn a_clip_on_a_group_maps_through_the_groups_placement() {
        let (mut app, idx, clip) = app_with_clip();
        let member = app.tracks[idx].id;
        let group = app.group_tracks(&[member]).unwrap();
        let group_idx = app.tracks.iter().position(|t| t.id == group).unwrap();
        app.create_midi_instance(group_idx, clip, 4.0);
        let resolved = app.resolved_preview_track_id(clip);
        assert_eq!(resolved, Some(group));
        assert_eq!(at(&app, clip, 5.5, resolved), Some(1.5));
        assert_eq!(at(&app, clip, 3.0, resolved), None);
    }
}
