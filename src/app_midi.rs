//! `SlimphonyApp`'s MIDI clip/instance lifecycle: the library/instance
//! split for MIDI clips specifically (`piano_roll::MidiClip`/
//! `MidiClipInstance`) -- create, import, rename, clone, delete, place,
//! move, and remove. Split out of `main.rs` (`plans/S.MainRsRefactor.md`)
//! -- purely a file move, no behavior changed.

use std::path::Path;

#[cfg(test)]
use crate::{audio, InstrumentKind};
use crate::{
    midi_file, piano_roll, snap_beat, DragPayload, MidiClipInstance, SlimphonyApp, Track,
    VIEWPORT_FOCUS_RETRY_SECS,
};
#[cfg(test)]
use eframe::egui;

/// Suffix characters tried, in order, when a MIDI clip name collides —
/// "1".."9" then "A".."Z", appended (not prepended, unlike track
/// naming) since that's what reads naturally for something like "Bass 2".
const NAME_SUFFIXES: &str = "123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// The counter alphabet for a freshly-created MIDI clip's default name
/// (see `default_midi_clip_name`) — "1".."9" then "A".."Z", same
/// characters as `NAME_SUFFIXES` but with its own recursive continuation
/// once all 35 are taken (see `midi_default_suffix`) instead of ever
/// giving up.
const MIDI_DEFAULT_SUFFIXES: &str = "123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// The Nth (1-based) suffix in the default-MIDI-name counting scheme:
/// "1", "2", ... "9", "A", ... "Z" for `n` in `1..=35`; past that it
/// prepends "Z" and recurses — "Z1", "Z2", ... "ZZ", "ZZ1", ... — rather
/// than a standard bijective-base-35 counter (which would move on to
/// "A1" after "Z"), since a stable "Z" prefix reads more clearly as
/// "still counting past Z" than a leading letter that looks like it
/// could be a fresh first letter.
fn midi_default_suffix(n: u64) -> String {
    let chars: Vec<char> = MIDI_DEFAULT_SUFFIXES.chars().collect();
    let base = chars.len() as u64;
    if n <= base {
        chars[(n - 1) as usize].to_string()
    } else {
        format!("Z{}", midi_default_suffix(n - base))
    }
}

/// The first whitespace-separated word in `name` that contains a letter
/// — trimmed of any leading/trailing punctuation — or `None` if there
/// isn't one. Skips a purely-numeric leading token (like the "3" in a
/// disambiguated track name "3. Vital") so it lands on the actually
/// meaningful word instead.
fn first_alphanumeric_word(name: &str) -> Option<String> {
    name.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .find(|w| w.chars().any(|c| c.is_alphabetic()))
        .map(|w| w.to_string())
}

/// A freshly-created MIDI clip's default name: `<word>_<suffix>` where
/// `word` is `source_track`'s own first alphanumeric word (its
/// instrument's name, typically — "Vital" for a track named "Vital" or
/// "3. Vital") and `suffix` is the first free `midi_default_suffix`
/// value — "Vital_1", "Vital_2", and so on. Falls back to plain "MIDI"
/// naming (see `make_unique_name`) with no source track to draw a word
/// from.
fn default_midi_clip_name(
    tracks: &[Track],
    midi_library: &[piano_roll::MidiClip],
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

/// If `desired` doesn't collide (per `taken`), returns it unchanged.
/// Otherwise tries appending " 1", " 2", ... " 9", " A", ... " Z" and
/// returns the first that's free. `None` if all 36 of those still
/// collide too — the caller should then ask the user to pick a different
/// name outright rather than silently failing.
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

/// Splits a trailing " N" or "-N" token off `name` — `N` being either a
/// run of digits or a single letter — returning `(prefix, separator,
/// token)`. `None` if the name doesn't end that way.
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

/// Clone naming: if `base` ends with a recognizable "N" or single-letter
/// token (space- or dash-separated), increments it — "Vital A" clones to
/// "Vital B", "Bass-3" clones to "Bass-4" — so a family of clips reads as
/// a sequence. Falls back to the general uniqueness scheme (`make_unique_
/// name`) if there's no such token, the increment is somehow still taken,
/// or the token can't be incremented further (a letter already at 'Z').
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

/// The first instance of `clip_id` found scanning tracks top to bottom
/// (matching their displayed order) — within a track, the earliest one
/// by `start_beat` if it's placed there more than once. `None` if the
/// clip isn't placed on any track at all.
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

/// Every track (by id, display order, deduped) that currently places
/// `clip_id` somewhere on its lane — feeds the piano roll's own
/// instrument-picker dropdown (`draw_piano_roll_windows`).
pub(crate) fn tracks_placing(tracks: &[Track], clip_id: u64) -> Vec<(u64, String)> {
    let mut seen = std::collections::HashSet::new();
    tracks
        .iter()
        .filter(|c| c.midi_instances.iter().any(|i| i.midi_id == clip_id))
        .filter(|c| seen.insert(c.id))
        .map(|c| (c.id, c.name.clone()))
        .collect()
}

impl SlimphonyApp {
    /// Creates a fresh, empty library clip, opens its piano roll
    /// immediately, and returns its id — the only way a MIDI clip comes
    /// into being. `source_track`, when given (the track whose lane
    /// was clicked to start this), names it after that track's own
    /// instrument — see `default_midi_clip_name`; `None` (the "+ New
    /// MIDI" button, not tied to any one track) falls back to plain
    /// "MIDI"/"MIDI N" naming. Either way the clip discards itself if its
    /// piano roll closes while it's still empty — see
    /// `close_piano_roll`.
    pub(crate) fn create_midi_clip(&mut self, source_track: Option<usize>) -> u64 {
        self.push_app_undo();
        self.hide_all_instrument_editors();
        let name = default_midi_clip_name(&self.tracks, &self.midi_library, source_track);
        let id = self.next_midi_clip_id;
        self.next_midi_clip_id += 1;
        let mut clip = piano_roll::MidiClip::new(id, name);
        clip.show_piano_roll = true;
        clip.discard_if_closed_empty = true;
        clip.name_needs_focus = true;
        clip.focus_until = Some(self.ui_time + VIEWPORT_FOCUS_RETRY_SECS);
        self.midi_library.push(clip);
        id
    }

    /// Imports a `.mid`/`.midi` file from disk (the Midi tab's "Browse
    /// for more") as a new library clip — same shape as `create_midi_clip`
    /// (opens its piano roll immediately), except the name comes from the
    /// file itself (deduped against the library the same way a rename
    /// is) and the notes come from `midi_file::read_smf` instead of
    /// starting empty. Unlike a freshly created empty clip, an imported
    /// one already has real content, so it's never discarded just for
    /// having its piano roll closed unread.
    pub(crate) fn import_midi_file(&mut self, path: &Path) -> Result<u64, String> {
        let (notes, _tempo) = midi_file::read_smf(path)
            .map_err(|e| format!("Failed to load {}: {e}", path.display()))?;
        self.push_app_undo();
        self.hide_all_instrument_editors();
        let desired = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "MIDI".to_string());
        let name = make_unique_name(&desired, |n| self.midi_library.iter().any(|c| c.name == n))
            .unwrap_or(desired);
        let id = self.next_midi_clip_id;
        self.next_midi_clip_id += 1;
        let mut clip = piano_roll::MidiClip::new(id, name);
        clip.notes = notes
            .into_iter()
            .enumerate()
            .map(|(i, n)| piano_roll::MidiNote {
                id: i as u64 + 1,
                note: n.note,
                start_beat: n.start_beat,
                length_beats: n.length_beats,
                velocity: n.velocity,
            })
            .collect();
        clip.next_note_id = clip.notes.len() as u64 + 1;
        clip.show_piano_roll = true;
        clip.name_needs_focus = true;
        clip.focus_until = Some(self.ui_time + VIEWPORT_FOCUS_RETRY_SECS);
        self.midi_library.push(clip);
        Ok(id)
    }

    /// Opens `id`'s piano roll — the Clips browser's own "activate" for
    /// a MIDI library row (double-click, or Enter once keyboard-
    /// selected). Only one piano roll open at a time, so every other one
    /// gets closed first via `close_piano_roll` (not just `show_piano_
    /// roll = false`), which also discards a still-empty, never-touched
    /// freshly-created clip rather than leaving it stray in the library.
    pub(crate) fn open_midi_clip_piano_roll(&mut self, id: u64) {
        self.hide_all_instrument_editors();
        let to_close: Vec<u64> = self
            .midi_library
            .iter()
            .filter(|c| c.show_piano_roll && c.id != id)
            .map(|c| c.id)
            .collect();
        for close_id in to_close {
            self.close_piano_roll(close_id);
        }
        if let Some(c) = self.midi_library.iter_mut().find(|c| c.id == id) {
            c.show_piano_roll = true;
            c.needs_scroll_reset = true;
            c.name_edit = c.name.clone();
            c.focus_until = Some(self.ui_time + VIEWPORT_FOCUS_RETRY_SECS);
        }
    }

    /// Closes a library clip's piano roll — every path that stops
    /// showing it (its own window's close button, opening a different
    /// clip's piano roll instead, clicking back on the main window) must
    /// go through this rather than setting `show_piano_roll = false`
    /// directly, so a freshly-created clip nobody ever added a note to
    /// (see `create_midi_clip`) gets discarded instead of lingering as a
    /// stray, empty, never-used clip in the library.
    pub(crate) fn close_piano_roll(&mut self, midi_id: u64) {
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
            clip.discard_if_closed_empty && clip.notes.is_empty()
        } else {
            false
        };
        if discard {
            self.midi_library.retain(|c| c.id != midi_id);
            for track in &mut self.tracks {
                track.midi_instances.retain(|inst| inst.midi_id != midi_id);
            }
            if self.renaming_midi == Some(midi_id) {
                self.renaming_midi = None;
            }
        }
    }

    /// The actual rename logic, without pushing an app-undo entry — see
    /// `rename_midi_clip` (one undo-able action, for gestures that commit
    /// once) vs. `live_rename_midi_clip` (no undo entry, for the piano
    /// roll toolbar's name field, which commits on every keystroke and
    /// would otherwise flood the undo stack one entry per character
    /// typed). Auto-suffixes on a collision (see `make_unique_name`).
    /// Empty/whitespace-only input falls back to the clip's own current
    /// name (a no-op) rather than failing. Returns `Err` (leaving the name
    /// unchanged) only if even the auto-suffixed variants of a genuinely
    /// different desired name are all taken.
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

    /// Renames a library clip as one undo-able action — used by the MIDI
    /// tab's own rename gesture (click/long-press, type, Enter: one
    /// keystroke sequence really is one action). See `set_midi_clip_name`
    /// for the rename logic itself and `live_rename_midi_clip` for the
    /// piano roll toolbar's per-keystroke path.
    pub(crate) fn rename_midi_clip(&mut self, midi_id: u64, desired: &str) -> Result<(), ()> {
        self.push_app_undo();
        let result = self.set_midi_clip_name(midi_id, desired);
        if result.is_err() {
            // Nothing actually changed — drop the snapshot we just
            // pushed rather than leaving a no-op step on the undo stack.
            self.app_undo_stack.pop();
        }
        result
    }

    /// Live-commits the piano roll toolbar's name field on every edit,
    /// without an app-undo entry (see `set_midi_clip_name`'s doc comment).
    /// On success, also resyncs the clip's `name_edit` buffer so the field
    /// visibly reflects whatever actually got committed — relevant when a
    /// collision got auto-suffixed, or an empty field fell back to the
    /// clip's last real name.
    pub(crate) fn live_rename_midi_clip(&mut self, midi_id: u64, desired: &str) {
        if self.set_midi_clip_name(midi_id, desired).is_ok() {
            if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
                clip.name_edit = clip.name.clone();
            }
        }
    }

    /// Duplicates a library clip's notes under a new, unique name —
    /// incrementing a trailing "N"/letter token if the source's name ends
    /// with one (see `clone_midi_name`). The clone starts out placed
    /// nowhere; drag it from the MIDI tab like any other clip.
    pub(crate) fn clone_midi_clip(&mut self, midi_id: u64) {
        let Some(source) = self.midi_library.iter().find(|c| c.id == midi_id) else {
            return;
        };
        let base_name = source.name.clone();
        let notes = source.notes.clone();
        let default_length = source.default_length;
        let default_velocity = source.default_velocity;
        let grid_division = source.grid_division;
        // Copied notes keep their original ids, so the new clip's own
        // counter must start past them — otherwise the first fresh note
        // added to the clone could collide with one it was copied with.
        let next_note_id = source.next_note_id;

        let new_name = clone_midi_name(&base_name, |n| {
            self.midi_library.iter().any(|c| c.name == n)
        });

        self.push_app_undo();
        let id = self.next_midi_clip_id;
        self.next_midi_clip_id += 1;
        let mut clip = piano_roll::MidiClip::new(id, new_name);
        clip.notes = notes;
        clip.default_length = default_length;
        clip.default_velocity = default_velocity;
        clip.grid_division = grid_division;
        clip.next_note_id = next_note_id;
        self.midi_library.push(clip);
    }

    /// Deletes a library clip and every instance of it on every track —
    /// an instance with no backing clip left would be meaningless, so
    /// this cascades rather than leaving orphans.
    pub(crate) fn delete_midi_clip(&mut self, midi_id: u64) {
        self.push_app_undo();
        self.midi_library.retain(|c| c.id != midi_id);
        for track in &mut self.tracks {
            track.midi_instances.retain(|inst| inst.midi_id != midi_id);
        }
        if self.renaming_midi == Some(midi_id) {
            self.renaming_midi = None;
        }
    }

    /// Display name for whatever MIDI clip a `DragPayload::MidiInstance`
    /// or `DragPayload::MidiFromLibrary` refers to, for the drag ghost and
    /// feedback row — "MIDI clip" if it's somehow already gone. Panics if
    /// called with any other payload variant; callers only do so from a
    /// match arm already guarded to one of the two MIDI variants.
    pub(crate) fn dragged_midi_name(&self, payload: &DragPayload) -> String {
        let midi_id = match payload {
            DragPayload::MidiInstance {
                source_track_idx,
                instance_id,
                ..
            } => self
                .tracks
                .get(*source_track_idx)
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

    /// Places a new instance of library clip `midi_id` on `track_idx`'s
    /// lane at `start_beat` — already whatever snap the caller wants
    /// (fine grid for an existing clip being dropped, a bar floor for a
    /// brand-new one — see `create_midi_clip`'s callers), just clamped to
    /// non-negative here. Its length is left unpinned (`None`) so it
    /// tracks the clip's own current length — see
    /// `MidiClipInstance::effective_length`. Does nothing if `midi_id` no
    /// longer exists.
    pub(crate) fn create_midi_instance(&mut self, track_idx: usize, midi_id: u64, start_beat: f32) {
        if !self.midi_library.iter().any(|c| c.id == midi_id) {
            return;
        }
        let start_beat = start_beat.max(0.0);
        self.push_app_undo();
        let id = self.next_midi_instance_id;
        self.next_midi_instance_id += 1;
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.midi_instances.push(MidiClipInstance {
                id,
                midi_id,
                start_beat,
                trim_start: 0.0,
                length: None,
            });
        }
    }

    /// Repositions an instance (snapped to the grid unless `snap` is
    /// `false` — Alt held down), moving it to a different track's
    /// `midi_instances` list if dropped there — an instance isn't bound
    /// to any particular track by identity, so moving it to another
    /// track simply means that track's instrument plays the referenced
    /// clip from now on.
    pub(crate) fn move_midi_instance(
        &mut self,
        source_idx: usize,
        instance_id: u64,
        target_idx: usize,
        new_start_beat: f32,
        snap: bool,
    ) {
        self.push_app_undo();
        let new_start_beat = snap_beat(new_start_beat.max(0.0), self.grid_division, snap);
        if source_idx == target_idx {
            if let Some(track) = self.tracks.get_mut(source_idx) {
                if let Some(inst) = track
                    .midi_instances
                    .iter_mut()
                    .find(|c| c.id == instance_id)
                {
                    inst.start_beat = new_start_beat;
                }
            }
            return;
        }
        let Some(source) = self.tracks.get_mut(source_idx) else {
            return;
        };
        let Some(pos) = source
            .midi_instances
            .iter()
            .position(|c| c.id == instance_id)
        else {
            return;
        };
        let mut inst = source.midi_instances.remove(pos);
        inst.start_beat = new_start_beat;
        if let Some(target) = self.tracks.get_mut(target_idx) {
            target.midi_instances.push(inst);
        } else if let Some(source) = self.tracks.get_mut(source_idx) {
            // Target vanished somehow (shouldn't happen) — put it back
            // rather than silently discarding it.
            source.midi_instances.push(inst);
        }
    }

    /// Removes one *placement* of a library clip from a track's lane —
    /// the clip itself (and any other placement of it, on this track or
    /// any other) is completely untouched. The right-click counterpart to
    /// `create_midi_instance`: adding one is a single click, so removing
    /// one should be too.
    pub(crate) fn remove_midi_instance(&mut self, track_idx: usize, instance_id: u64) {
        self.push_app_undo();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.midi_instances.retain(|inst| inst.id != instance_id);
        }
    }

    /// Finishes a Ctrl+drag duplicate started in `tracks.rs`'s row
    /// loop: `dup` is a full clone of the original instance (same clip,
    /// position, trim, length) with `new_id` already predicted — via a
    /// plain read of `next_midi_instance_id` — *before* the loop that
    /// borrows `self.tracks` even started, so `self.dragging` could
    /// reference it from the very first frame of the drag. This just
    /// makes that id real: bumps the counter past it and actually inserts
    /// the clone.
    pub(crate) fn finish_duplicate_midi_instance(
        &mut self,
        track_idx: usize,
        new_id: u64,
        mut dup: MidiClipInstance,
    ) {
        self.push_app_undo();
        dup.id = new_id;
        self.next_midi_instance_id = self.next_midi_instance_id.max(new_id + 1);
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.midi_instances.push(dup);
        }
    }
}

#[cfg(test)]
mod midi_clip_naming_tests {
    use super::*;

    #[test]
    pub(crate) fn live_rename_dedupes_against_the_library() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let id_a = app.create_midi_clip(None);
        let id_b = app.create_midi_clip(None);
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

    #[test]
    pub(crate) fn live_rename_falls_back_to_the_previous_name_on_empty_input() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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
    pub(crate) fn live_rename_does_not_push_an_app_undo_entry() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let id = app.create_midi_clip(None);
        let stack_len_before = app.app_undo_stack.len();

        app.live_rename_midi_clip(id, "Renamed Live");

        assert_eq!(
            app.app_undo_stack.len(),
            stack_len_before,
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
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 2.0);
        let original = app.tracks[idx].midi_instances[0].clone();

        let mut dup = original.clone();
        dup.trim_start = 0.5; // as if the user had trimmed it before Ctrl+dragging a copy
        let new_id = app.next_midi_instance_id;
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
            app.next_midi_instance_id > new_id,
            "the id counter must have moved past the predicted id"
        );
    }

    /// Regression guard for the fixed `TIMELINE_BARS` cap this
    /// replaced: a track's real length is no longer capped there —
    /// `song_length_bars` must grow to fit content placed well past
    /// it, rather than silently truncating the song.
    #[test]
    pub(crate) fn song_length_bars_grows_past_the_old_fixed_span_when_content_needs_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert_eq!(
            app.song_length_bars(),
            audio::TIMELINE_BARS as f32,
            "an empty song should fall back to the old default span"
        );

        let midi_id = app.create_midi_clip(Some(idx));
        // A note starting at beat 100 — well past the old fixed 8-bar
        // (32-beat, at this project's default 4/4) span.
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.notes.push(piano_roll::MidiNote {
                id: 1,
                note: 60,
                start_beat: 100.0,
                length_beats: 1.0,
                velocity: 100,
            });
        }
        app.create_midi_instance(idx, midi_id, 0.0);

        assert!(app.song_length_bars() > audio::TIMELINE_BARS as f32, "expected the song's length to grow past the old fixed span to fit the placed note, got {} bars", app.song_length_bars());
    }

    /// `loop_length_bars` must track the actual last-placed content, not
    /// `song_length_bars`'s `TIMELINE_BARS` floor — a short clip should
    /// loop right back to `0` after its own last bar, not sit through
    /// several bars of silence first (reported live: the transport
    /// "rarely" looked like it looped at all on a short project, because
    /// it was actually waiting out the rest of an 8-bar floor each time).
    #[test]
    pub(crate) fn loop_length_bars_tracks_real_content_not_the_timeline_bars_floor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert_eq!(
            app.loop_length_bars(),
            1.0,
            "an empty song should still loop something, not a literal zero-length span"
        );

        let midi_id = app.create_midi_clip(Some(idx));
        // A single one-beat note at the very start of bar 2 (4/4: beat
        // 4.0) — its own bar ends at beat 8.0, well short of the 8-bar
        // (32-beat) `TIMELINE_BARS` floor `song_length_bars` would
        // otherwise impose.
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.notes.push(piano_roll::MidiNote {
                id: 1,
                note: 60,
                start_beat: 4.0,
                length_beats: 1.0,
                velocity: 100,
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
        // The whole point of this scheme (per the user's own request) is
        // that a plain lexicographic sort already puts these in the
        // right order — no natural/numeric-aware comparator needed.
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
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let base_word = first_alphanumeric_word(&app.tracks[idx].name).unwrap();

        let id1 = app.create_midi_clip(Some(idx));
        let id2 = app.create_midi_clip(Some(idx));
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
        let mut app = SlimphonyApp::new(ctx, None, None);
        let id = app.create_midi_clip(None);
        assert_eq!(
            app.midi_library.iter().find(|c| c.id == id).unwrap().name,
            "MIDI"
        );
    }

    #[test]
    pub(crate) fn closing_a_freshly_created_empty_clip_discards_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let id = app.create_midi_clip(Some(idx));
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == id) {
            clip.notes.push(piano_roll::MidiNote {
                id: 1,
                note: 60,
                start_beat: 0.0,
                length_beats: 1.0,
                velocity: 100,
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
        let mut app = SlimphonyApp::new(ctx, None, None);
        app.time_sig_num = 4;
        assert_eq!(app.floor_to_bar(0.0), 0.0);
        assert_eq!(app.floor_to_bar(3.9), 0.0);
        assert_eq!(app.floor_to_bar(4.0), 4.0);
        assert_eq!(app.floor_to_bar(5.7), 4.0);
        assert_eq!(app.floor_to_bar(11.99), 8.0);
    }
}

#[cfg(test)]
mod midi_orphan_cleanup_tests {
    use super::*;

    pub(crate) fn temp_project_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphony_midi_orphan_{name}_{}",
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

    /// Regression test for the "rename-orphan bug" named in
    /// `plans/E.Collaboration.md`: `save_project` names each `.mid` file
    /// after the clip's *current* name, so renaming a clip used to leave
    /// its previous save's file behind forever. `save_project` now
    /// sweeps `midi/` (via `project::cleanup_unused_midi`) against the
    /// filenames it just wrote, so the stale one should be gone after
    /// the very next save.
    #[test]
    pub(crate) fn renaming_a_midi_clip_removes_its_old_mid_file_on_next_save() {
        // `save_project` calls `settings::remember_recent_project` on
        // success, which writes the *real* settings file unless
        // sandboxed — see `with_temp_config_home`'s own doc comment.
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonyApp::new(ctx, None, None);
            let idx = app.add_track(InstrumentKind::Sampler);
            let midi_id = app.create_midi_clip(Some(idx));

            let dir = temp_project_dir("rename");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("first save should succeed");
            assert_eq!(
                midi_file_count(&dir),
                1,
                "expected exactly one .mid file after the first save"
            );

            app.rename_midi_clip(midi_id, "Renamed Clip")
                .expect("rename should succeed");
            app.save_project().expect("second save should succeed");

            assert_eq!(midi_file_count(&dir), 1, "renaming and re-saving must leave exactly one .mid file, not an old one plus a new one");

            std::fs::remove_dir_all(&dir).ok();
        });
    }

    /// Companion regression: `delete_midi_clip` never touched the
    /// filesystem at all, so a deleted clip's `.mid` file lingered
    /// forever even though nothing in the project referenced it any
    /// more — the same `cleanup_unused_midi` sweep in `save_project`
    /// fixes this half of the bug too, since a deleted clip's filename
    /// is simply never in the "just wrote this" keep set.
    #[test]
    pub(crate) fn deleting_a_midi_clip_removes_its_mid_file_on_next_save() {
        crate::settings::with_temp_config_home(|| {
            let ctx = egui::Context::default();
            let mut app = SlimphonyApp::new(ctx, None, None);
            let idx = app.add_track(InstrumentKind::Sampler);
            let midi_id = app.create_midi_clip(Some(idx));

            let dir = temp_project_dir("delete");
            app.project_dir = Some(dir.clone());
            app.save_project().expect("first save should succeed");
            assert_eq!(
                midi_file_count(&dir),
                1,
                "expected exactly one .mid file after the first save"
            );

            app.delete_midi_clip(midi_id);
            app.save_project().expect("second save should succeed");

            assert_eq!(
                midi_file_count(&dir),
                0,
                "deleting the clip and re-saving must remove its now-orphaned .mid file"
            );

            std::fs::remove_dir_all(&dir).ok();
        });
    }
}
