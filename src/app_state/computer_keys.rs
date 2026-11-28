//! The computer keyboard played as a MIDI keyboard: its on/off switch, layout, the
//! held keys and the tracks they sounded on, plus the same for an effect wrapper's
//! grab, and the text field that had the keyboard when the frame began. Written by the
//! per-frame keyboard pass in `main.rs` and the wrapper paths.

use crate::{audio, computer_keyboard};
use eframe::egui;
use std::sync::Arc;

pub(crate) struct ComputerKeys {
    /// `plans/20260923.ComputerKeyboardAsMidi.md`: lets the computer
    /// keyboard play the selected track like a scale-locked MIDI
    /// keyboard. Defaults on at every launch (reversed from an earlier,
    /// more cautious default after live testing: "the default should be
    /// that the keyboard is used as MIDI... up to the user to turn it
    /// off") -- never persisted, so this is the value every session
    /// actually starts at, not just the first one.
    pub(crate) keyboard_as_midi_enabled: bool,
    /// The octave the `Z` row starts in and how notes are spelt: this machine's half of
    /// the layout, kept in `settings.json`. The root and scale are the project's key
    /// (`SlimphonicApp::keyboard_layout` joins the two).
    pub(crate) low_octave: u8,
    pub(crate) spelling: computer_keyboard::NoteSpelling,
    /// The keys sounding a note (`computer_keyboard::HeldKeys`). Never
    /// persisted.
    pub(crate) keyboard_held_notes: computer_keyboard::HeldKeys,
    /// This frame's key events from every window, applied once per frame.
    pub(crate) keyboard_feed: computer_keyboard::KeyboardFeed,
    /// The tracks `keyboard_held_notes` were actually sent to, tracked
    /// separately from `selection` so switching tracks mid-hold
    /// can release notes on the *old* tracks rather than stranding them.
    pub(crate) keyboard_target_tracks: Vec<Arc<audio::TrackHandle>>,
    /// The keys sounding a note from an effect wrapper's grab: the letters
    /// typed while an effect's own native GUI has the focus, with its keys
    /// going to the DAW. Apart from `keyboard_held_notes`, which ends its
    /// notes whenever the main window loses the focus.
    pub(crate) effect_wrapper_held_notes: computer_keyboard::HeldKeys,
    /// The tracks `effect_wrapper_held_notes` were sent to.
    pub(crate) effect_wrapper_note_targets: Vec<Arc<audio::TrackHandle>>,
    /// The text field that had the keyboard when this frame began (`note_text_field`). A
    /// single-line field lets go of the focus on the Enter that confirms it, so a pane
    /// drawn after it would read that Enter as its own; this stays set for the whole frame.
    pub(crate) text_field_at_frame_start: Option<egui::Id>,
}

impl ComputerKeys {
    pub(crate) fn new((low_octave, spelling): (u8, computer_keyboard::NoteSpelling)) -> Self {
        Self {
            keyboard_as_midi_enabled: true,
            low_octave,
            spelling,
            keyboard_held_notes: Default::default(),
            keyboard_feed: Default::default(),
            effect_wrapper_held_notes: Default::default(),
            effect_wrapper_note_targets: Vec::new(),
            keyboard_target_tracks: Vec::new(),
            text_field_at_frame_start: None,
        }
    }

    /// Notes which text field has the keyboard; called once per frame before any widget draws.
    pub(crate) fn note_text_field(&mut self, ctx: &egui::Context) {
        let focused = ctx.memory(|m| m.focused());
        self.text_field_at_frame_start =
            focused.filter(|&id| egui::text_edit::TextEditState::load(ctx, id).is_some());
    }
}
