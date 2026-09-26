//! A MIDI clip's data model: `MidiClip` (a library clip's notes, its
//! clip-bound automation lanes and the piano roll's per-clip view state),
//! `MidiNote`, and note naming. The audio engine, automation, MIDI I/O and
//! the project file build on it; the editor itself is `piano_roll.rs`.

use std::collections::HashSet;

/// One note within a `MidiClip`, in beats relative to the clip's start.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MidiNote {
    /// Stable identity independent of position in `notes`, so a selection
    /// survives edits elsewhere in the list.
    pub id: u64,
    pub note: u8,
    pub start_beat: f32,
    pub length_beats: f32,
    /// Attack velocity, 0..=127.
    pub velocity: u8,
}

/// A named, reusable region of MIDI notes in the project's library,
/// independent of any track. Placing it creates a `MidiClipInstance`
/// referencing it by id, so editing once updates every instance. Carries
/// its own piano-roll view state and its own undo/redo history.
#[derive(Clone)]
pub struct MidiClip {
    /// Stable identity; the editor window and every instance key off it.
    pub id: u64,
    pub name: String,
    pub notes: Vec<MidiNote>,
    pub show_piano_roll: bool,
    pub default_length: f32,
    /// Velocity for a freshly placed note, carried over from the last one.
    pub default_velocity: u8,
    pub grid_division: u32,
    /// Whether `grid_division` was seeded from the main window's grid on
    /// the first open (`seed_grid_on_first_open`); after that the clip's
    /// own setting stands.
    pub grid_seeded: bool,
    pub needs_scroll_reset: bool,
    pub visible_bars: f32,
    /// The note grid's own pixel width the last time `visible_bars` was
    /// measured against it (`0.0`: not measured yet) — lets `draw_panel`
    /// detect a real resize and rescale `visible_bars` to hold the same
    /// beats-per-pixel zoom rather than restretching the same bar count
    /// across the new width (`ui::preserve_zoom_across_resize`). Not
    /// persisted: a freshly opened/reloaded clip just measures fresh on
    /// its first frame.
    pub last_grid_width_px: f32,
    pub scroll_beats: f32,
    pub history: crate::edit_history::EditHistory<UndoSnapshot>,
    /// Next note id, never reused.
    pub next_note_id: u64,
    /// Selected note ids; transient, stale ids are harmless.
    pub selected_notes: HashSet<u64>,
    /// Whether other tracks' parallel clips show as ghost outlines.
    pub show_ghost_notes: bool,
    /// The loop marker in beats from the clip's start; `0.0` means no
    /// loop. Dragged right, a stretched instance repeats `[0, loop_point)`.
    /// See `instance_notes`/`MidiClipInstance::effective_length`.
    pub loop_point: f32,
    /// Set only by `create_midi_clip`: a still-empty clip is discarded the
    /// first time its piano roll closes (an accidental click). `false` for
    /// every other clip, which must never vanish.
    pub discard_if_closed_empty: bool,
    /// Which track's instrument the editor previews through; `None` means
    /// the first track placing this clip. Not persisted.
    pub preview_track_id: Option<u64>,
    /// F1 toggles this; Esc or F1 again closes it. See `SHORTCUTS`.
    pub show_shortcuts_help: bool,
    /// Backing store for the toolbar's name field, separate from `name` so
    /// clearing it can fall back to the last real name. Resynced whenever
    /// the piano roll (re)opens.
    pub name_edit: String,
    /// Focus (and select-all) the name field on its first frame for a new
    /// or imported clip.
    pub name_needs_focus: bool,
    /// While `Some(deadline)`, `draw_piano_roll_windows` re-sends
    /// `ViewportCommand::Focus` every frame: a single request can lose the
    /// race against the window manager mapping the window. Set whenever
    /// `show_piano_roll` turns true.
    pub focus_until: Option<f64>,
    /// Clip-bound automation lanes: CC/pitch-bend/mod-wheel curves that
    /// travel with the clip and re-route with whatever instrument plays
    /// it. Each lane places instances from the shared
    /// `automation_library`, the same curve data a track-bound Automation
    /// track uses.
    pub automation_lanes: Vec<MidiAutomationLane>,
    /// Which lane the bottom pane shows instead of Velocity (`None`).
    /// Selecting an absent target creates an empty lane on demand.
    pub active_automation_target: Option<MidiAutomationTarget>,
}

/// Which MIDI concept a clip-bound lane drives; deliberately not a
/// `ParameterId`, so a clip never points at a specific track/plugin.
/// `ModWheel` is its own variant only so the picker can offer it by name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MidiAutomationTarget {
    Cc(u8),
    PitchBend,
    ModWheel,
}

impl MidiAutomationTarget {
    pub fn label(&self) -> String {
        match self {
            MidiAutomationTarget::Cc(n) => format!("CC {n}"),
            MidiAutomationTarget::PitchBend => "Pitch Bend".to_string(),
            MidiAutomationTarget::ModWheel => "Mod Wheel".to_string(),
        }
    }
}

/// One clip-bound automation lane: its MIDI target and its clip-relative
/// placements.
#[derive(Clone)]
pub(crate) struct MidiAutomationLane {
    pub target: MidiAutomationTarget,
    pub instances: Vec<crate::AutomationClipInstance>,
}

impl MidiClip {
    /// On the editor's first open, take the main window's grid so the two
    /// agree; a later change in either stays local to it.
    pub fn seed_grid_on_first_open(&mut self, daw_grid_division: u32) {
        if !self.grid_seeded {
            self.grid_division = daw_grid_division;
            self.grid_seeded = true;
        }
    }

    pub fn new(id: u64, name: String) -> Self {
        Self {
            id,
            name_edit: name.clone(),
            name,
            notes: Vec::new(),
            show_piano_roll: true,
            default_length: 1.0,
            default_velocity: 100,
            grid_division: 2, // until the first open seeds it from the main grid
            grid_seeded: false,
            needs_scroll_reset: true,
            // 3x more zoomed in than the full song: the full span read as
            // too many bars for one clip.
            visible_bars: crate::audio::TIMELINE_BARS as f32 / 3.0,
            last_grid_width_px: 0.0,
            scroll_beats: 0.0,
            history: crate::edit_history::EditHistory::new(),
            next_note_id: 1,
            selected_notes: HashSet::new(),
            show_ghost_notes: true,
            loop_point: 0.0,
            discard_if_closed_empty: false,
            preview_track_id: None,
            show_shortcuts_help: false,
            name_needs_focus: false,
            focus_until: None,
            automation_lanes: Vec::new(),
            active_automation_target: None,
        }
    }

    /// The clip's length: the last note's end rounded up to a whole bar
    /// (the same rule its `.mid` file follows), at least one bar.
    pub fn length_beats(&self, beats_per_bar: f32) -> f32 {
        let beats_per_bar = beats_per_bar.max(1.0);
        let last_end = self
            .notes
            .iter()
            .map(|n| n.start_beat + n.length_beats)
            .fold(0.0f32, f32::max);
        (last_end / beats_per_bar).ceil().max(1.0) * beats_per_bar
    }
}

/// One undo entry: the notes and the selection. Restoring only the notes
/// left a stale selection after undoing a Paste.
#[derive(Clone)]
pub(crate) struct UndoSnapshot {
    pub(crate) notes: Vec<MidiNote>,
    pub(crate) selected: HashSet<u64>,
}

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

pub(crate) fn note_name(note: u8) -> String {
    let octave = (note as i32 / 12) - 1;
    format!("{}{octave}", NOTE_NAMES[note as usize % 12])
}

/// The `clap.note-name` entry covering `note`, if any; `key == -1`
/// means every key, and the first match wins (so a specific key should
/// be listed before a wildcard). Shared by the key-column labels and the
/// MIDI activity readout.
pub(crate) fn note_name_override(
    note: u8,
    overrides: &[crate::clap_host::ClapNoteNameEntry],
) -> Option<&str> {
    overrides
        .iter()
        .find(|e| e.key == note as i16 || e.key == -1)
        .map(|e| e.name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_name_matches_established_app_conventions() {
        // "C4 = middle C = 60" (src/ui/effects_ui.rs), TEST_NOTE = 72 = "C5".
        assert_eq!(note_name(60), "C4");
        assert_eq!(note_name(72), "C5");
        assert_eq!(note_name(63), "D#4");
        assert_eq!(note_name(0), "C-1");
    }

    fn entry(name: &str, key: i16) -> crate::clap_host::ClapNoteNameEntry {
        crate::clap_host::ClapNoteNameEntry {
            name: name.to_string(),
            port: -1,
            key,
            channel: -1,
        }
    }

    #[test]
    fn note_name_override_matches_a_specific_key() {
        let overrides = vec![entry("Kick", 36), entry("Snare", 38)];
        assert_eq!(note_name_override(36, &overrides), Some("Kick"));
        assert_eq!(note_name_override(38, &overrides), Some("Snare"));
    }

    #[test]
    fn note_name_override_falls_back_to_none_with_no_match() {
        let overrides = vec![entry("Kick", 36)];
        assert_eq!(note_name_override(60, &overrides), None);
        assert_eq!(note_name_override(60, &[]), None);
    }

    #[test]
    fn note_name_override_key_minus_one_means_every_key() {
        let overrides = vec![entry("Anything", -1)];
        assert_eq!(note_name_override(0, &overrides), Some("Anything"));
        assert_eq!(note_name_override(127, &overrides), Some("Anything"));
    }

    #[test]
    fn note_name_override_first_match_in_order_wins() {
        // A specific key must be listed before a wildcard.
        let specific_first = vec![entry("Kick", 36), entry("Everything Else", -1)];
        assert_eq!(note_name_override(36, &specific_first), Some("Kick"));
        assert_eq!(
            note_name_override(50, &specific_first),
            Some("Everything Else")
        );

        let wildcard_first = vec![entry("Everything Else", -1), entry("Kick", 36)];
        assert_eq!(
            note_name_override(36, &wildcard_first),
            Some("Everything Else"),
            "the wildcard was listed first, so it wins even over an exact match later"
        );
    }
}
