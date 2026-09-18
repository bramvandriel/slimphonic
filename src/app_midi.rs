//! MIDI clip/instance lifecycle: create, import, rename, clone, delete,
//! place, move and remove `piano_roll::MidiClip`/`MidiClipInstance`.

use std::path::Path;

#[cfg(test)]
use crate::{audio, InstrumentKind};
use crate::{
    midi_file, piano_roll, snap_beat, DragPayload, MidiClipInstance, SlimphonicApp, Track,
    VIEWPORT_FOCUS_RETRY_SECS,
};
#[cfg(test)]
use eframe::egui;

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

impl SlimphonicApp {
    /// Creates an empty library clip, opens its piano roll and returns its
    /// id. `source_track` names it after that track (see
    /// `default_midi_clip_name`). The clip discards itself if its piano
    /// roll closes while still empty.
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

    /// Imports a `.mid` file as a new library clip and opens its piano
    /// roll; named after the file (deduped). Never discarded on close, since
    /// it has content.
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

    /// Opens `id`'s piano roll (the Clips browser's "activate"), closing
    /// every other one via `close_piano_roll`.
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

    /// Closes a clip's piano roll. Every path must use this, not
    /// `show_piano_roll = false`, so a never-touched empty clip is discarded.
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
            self.app_undo_stack.pop();
        }
        result
    }

    /// Live-commits the piano roll's name field on a keystroke, without
    /// an undo entry and without touching `name_edit`: the user is still
    /// typing, and writing the trimmed/deduped name back mid-word
    /// dropped the space they had just typed.
    pub(crate) fn live_rename_midi_clip(&mut self, midi_id: u64, desired: &str) {
        let _ = self.set_midi_clip_name(midi_id, desired);
    }

    /// The name field lost focus: commit for good and show the user what
    /// the clip is actually called now (trimmed, deduped, or the old
    /// name if what they typed was blank).
    pub(crate) fn finalize_midi_clip_rename(&mut self, midi_id: u64, desired: &str) {
        let _ = self.set_midi_clip_name(midi_id, desired);
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.name_edit = clip.name.clone();
        }
    }

    /// Duplicates a clip's notes under a new name (`clone_midi_name`); the
    /// clone starts unplaced.
    pub(crate) fn clone_midi_clip(&mut self, midi_id: u64) {
        let Some(source) = self.midi_library.iter().find(|c| c.id == midi_id) else {
            return;
        };
        let base_name = source.name.clone();
        let notes = source.notes.clone();
        let default_length = source.default_length;
        let default_velocity = source.default_velocity;
        let grid_division = source.grid_division;
        // Copied notes keep their ids, so the counter must start past them.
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

    /// Deletes a library clip and every instance of it.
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

    /// Display name for a dragged MIDI clip; "MIDI clip" if gone. Panics on
    /// any other payload variant (callers are guarded).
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

    /// Places a new instance of `midi_id` on `track_idx` at `start_beat`
    /// (already snapped; clamped non-negative), length unpinned so it
    /// tracks the clip. No-op if `midi_id` is gone.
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

    /// Repositions an instance (snapped unless `snap` is false), moving it
    /// to another track's list if dropped there.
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

    /// Removes one placement; the clip and other placements are untouched.
    pub(crate) fn remove_midi_instance(&mut self, track_idx: usize, instance_id: u64) {
        self.push_app_undo();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.midi_instances.retain(|inst| inst.id != instance_id);
        }
    }

    /// Finishes a Ctrl+drag duplicate: `dup` is a clone with `new_id`
    /// predicted before the row loop borrowed `self.tracks`; this bumps the
    /// counter past it and inserts it.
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
        let mut app = SlimphonicApp::new(ctx, None, None);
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
    pub(crate) fn live_rename_does_not_push_an_app_undo_entry() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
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

    /// `song_length_bars` must grow past the old fixed `TIMELINE_BARS`
    /// cap.
    #[test]
    pub(crate) fn song_length_bars_grows_past_the_old_fixed_span_when_content_needs_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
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
        let mut app = SlimphonicApp::new(ctx, None, None);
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
