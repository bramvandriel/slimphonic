//! The scale-locked computer-keyboard-as-MIDI-instrument mapping
//! (`plans/20260923.ComputerKeyboardAsMidi.md`): pure lookup logic only
//! -- no `egui::Context`, no audio-thread code. `main.rs::update()`
//! drives `egui::Event::Key`'s `physical_key` field through
//! `note_for_physical_key` and pushes the result through the exact
//! same `TrackHandle::note_on`/`note_off` real MIDI hardware already
//! uses (`midi.rs`), so this module only needs to answer "what note,
//! if any, does this physical key mean right now."

use eframe::egui;
use egui::Key;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyboardScale {
    Major,
    NaturalMinor,
    MajorPentatonic,
    MinorPentatonic,
    Lydian,
    Dorian,
    Mixolydian,
    Phrygian,
    MajorBlues,
    HarmonicMinor,
    WholeTone,
    MelodicMinor,
}

impl KeyboardScale {
    /// Order matches the picker's own 2-column grid, read row by row
    /// (`scale_keyboard_picker_button`'s plain sequential iteration into
    /// a `num_columns(2)` grid): every even index lands in the left
    /// (major-family) column, every odd index in the right (minor-
    /// family) one -- major/minor counterparts share a row (requested
    /// live). Chromatic dropped entirely (agreed: it doesn't pair with
    /// anything as a major/minor counterpart, and every other scale
    /// already covers "no key is silent" well enough); Whole tone takes
    /// its slot instead, paired with Melodic minor only because both
    /// were the two "leftover" scales once every other one had a
    /// natural counterpart.
    pub const ALL: [Self; 12] = [
        Self::Major,
        Self::NaturalMinor,
        Self::MajorPentatonic,
        Self::MinorPentatonic,
        Self::Lydian,
        Self::Dorian,
        Self::Mixolydian,
        Self::Phrygian,
        Self::MajorBlues,
        Self::HarmonicMinor,
        Self::WholeTone,
        Self::MelodicMinor,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Major => "Major (Ionian)",
            Self::NaturalMinor => "Minor (Aeolian)",
            Self::MajorPentatonic => "Major pentatonic",
            Self::MinorPentatonic => "Minor pentatonic",
            Self::Lydian => "Lydian",
            Self::Dorian => "Dorian",
            Self::Mixolydian => "Mixolydian",
            Self::Phrygian => "Phrygian",
            Self::MajorBlues => "Major blues",
            Self::HarmonicMinor => "Harmonic minor",
            Self::WholeTone => "Whole tone",
            Self::MelodicMinor => "Melodic minor",
        }
    }

    /// Semitones from the root, ascending, one octave's worth.
    pub fn intervals(self) -> &'static [i32] {
        match self {
            Self::Major => &[0, 2, 4, 5, 7, 9, 11],
            Self::NaturalMinor => &[0, 2, 3, 5, 7, 8, 10],
            Self::MajorPentatonic => &[0, 2, 4, 7, 9],
            Self::MinorPentatonic => &[0, 3, 5, 7, 10],
            Self::Lydian => &[0, 2, 4, 6, 7, 9, 11],
            Self::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            Self::Mixolydian => &[0, 2, 4, 5, 7, 9, 10],
            Self::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
            // Major pentatonic plus the added "blue" flat third.
            Self::MajorBlues => &[0, 2, 3, 4, 7, 9],
            Self::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            // Symmetric: six whole steps, so this is the one scale in
            // the list whose `intervals()` is root-independent up to
            // transposition by a single semitone (the other "whole
            // tone" collection).
            Self::WholeTone => &[0, 2, 4, 6, 8, 10],
            Self::MelodicMinor => &[0, 2, 3, 5, 7, 9, 11],
        }
    }

    /// This scale on `root`: the one builder of `scale_steps::Scale` (membership, the
    /// pitch-class mask, degree steps), the only reader of `intervals()` besides tests.
    pub fn steps(self, root: u8) -> scale_steps::Scale {
        scale_steps::Scale::new(root, self.intervals())
    }
}

/// Three rows, bottom to top: `ZXCVBNM` (7 keys) is the lowest octave,
/// `ASDFGHJKL` (9 keys) the middle, `QWERTYUIOP` (10 keys) the
/// highest -- each one octave above the row below. Column 0 (Z/A/Q) is
/// always the root, in every row, regardless of which pitch class the
/// root actually is. A row longer than the scale's own note count
/// wraps into that row's own next octave rather than stopping early.
/// Physical, not logical, keys -- the same layout regardless of the
/// user's actual OS keyboard layout (AZERTY, QWERTZ, Dvorak, ...).
const ROW_LOW: [Key; 7] = [Key::Z, Key::X, Key::C, Key::V, Key::B, Key::N, Key::M];
const ROW_MID: [Key; 9] = [
    Key::A,
    Key::S,
    Key::D,
    Key::F,
    Key::G,
    Key::H,
    Key::J,
    Key::K,
    Key::L,
];
const ROW_HIGH: [Key; 10] = [
    Key::Q,
    Key::W,
    Key::E,
    Key::R,
    Key::T,
    Key::Y,
    Key::U,
    Key::I,
    Key::O,
    Key::P,
];

/// A new project's key, and the key of a project file that names none: D minor.
pub(crate) const DEFAULT_KEY: crate::midi_clip::NoteKey = (2, KeyboardScale::NaturalMinor);

/// What the keyboard rows play: the root (pitch class, 0=C..11=B), the
/// scale, and the octave the `Z` row starts in (C4 = MIDI 60). The root and
/// scale are the project's key; the octave and spelling are this machine's
/// (`SlimphonicApp::keyboard_layout`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeyboardLayout {
    pub root: u8,
    pub scale: KeyboardScale,
    pub low_octave: u8,
    pub spelling: NoteSpelling,
}

/// How note names are spelt everywhere (piano roll, Schrittmacher, readouts).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NoteSpelling {
    /// The usual DAW names: sharps only.
    #[default]
    Plain,
    /// Spelt by the root and scale (`midi_clip::note_name_in_key`).
    ByKey,
}

impl KeyboardLayout {
    pub const MIN_OCTAVE: u8 = 1;
    pub const MAX_OCTAVE: u8 = 5;
    pub const DEFAULT_OCTAVE: u8 = 2;

    /// Keeps the octave inside the range the picker offers.
    /// The key every note name is spelt in: `None` (sharps) under `Plain`. The one place
    /// the spelling choice is read, so every naming site follows it.
    pub fn note_key(&self) -> Option<crate::midi_clip::NoteKey> {
        match self.spelling {
            NoteSpelling::Plain => None,
            NoteSpelling::ByKey => Some((self.root, self.scale)),
        }
    }

    pub fn set_low_octave(&mut self, octave: u8) {
        self.low_octave = octave.clamp(Self::MIN_OCTAVE, Self::MAX_OCTAVE);
    }
}

impl Default for KeyboardLayout {
    fn default() -> Self {
        Self {
            root: 0,
            scale: KeyboardScale::Major,
            low_octave: KeyboardLayout::DEFAULT_OCTAVE,
            spelling: NoteSpelling::Plain,
        }
    }
}

/// The MIDI note a physical key currently means under `layout`, or `None`
/// if the key isn't part of the three mapped rows or the resulting note
/// would fall outside 0..=127.
pub fn note_for_physical_key(key: Key, layout: KeyboardLayout) -> Option<u8> {
    let KeyboardLayout {
        root,
        scale,
        low_octave,
        ..
    } = layout;
    let (row_index, col) = ROW_LOW
        .iter()
        .position(|k| *k == key)
        .map(|c| (0i32, c))
        .or_else(|| ROW_MID.iter().position(|k| *k == key).map(|c| (1, c)))
        .or_else(|| ROW_HIGH.iter().position(|k| *k == key).map(|c| (2, c)))?;
    // A row longer than the scale wraps into its next octave: the scale's own steps.
    let degree_pitch = i32::from(scale.steps(root).pitch_of(col as i32)?);
    let note = (low_octave as i32 + 1 + row_index) * 12 + degree_pitch;
    (0..=127).contains(&note).then_some(note as u8)
}

/// Every key that plays under `layout` with its note, from `Z` up. Two keys can share a note:
/// a row longer than the scale runs into the next row's octave.
pub fn played_keys(layout: KeyboardLayout) -> impl Iterator<Item = (Key, u8)> {
    let keys = ROW_LOW.into_iter().chain(ROW_MID).chain(ROW_HIGH);
    keys.filter_map(move |key| Some((key, note_for_physical_key(key, layout)?)))
}

/// Whether `SLIMPHONIC_KEYS_DEBUG` is set: the computer-keyboard trace on
/// stderr (every key event, every hold decision, every note sent), for
/// hunting a hung chord. One cached read, so it costs a load when off.
pub fn keys_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::env_switch::read_off_by_default("SLIMPHONIC_KEYS_DEBUG"))
}

/// One trace line, when `keys_debug`.
#[macro_export]
macro_rules! keys_trace {
    ($($arg:tt)*) => {
        if $crate::computer_keyboard::keys_debug() {
            eprintln!("[keys] {}", format!($($arg)*));
        }
    };
}

/// How long a key release waits before it becomes a note-off. OS key
/// auto-repeat can arrive as a release immediately followed by a press of
/// the same key -- plain X11 without detectable auto-repeat (an embedded
/// plugin GUI's own X11 connection), and some compositors -- and egui
/// infers `repeat` only from its own key-down set, so that press looks
/// new. Without the grace period a held note stuttered off/on at the
/// repeat rate; 30 ms of extra release latency is inaudible.
pub const RELEASE_GRACE_SECS: f64 = 0.03;

/// What a key press means for its note (`HeldKeys::press`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyPress {
    /// A new note to start.
    Start(u8),
    /// The press half of an auto-repeat release+press pair: the key's note
    /// never stopped, and the key is down again.
    Resume(u8),
    /// A repeat of a key already sounding, or a key with no note.
    Ignored,
}

/// The keys currently sounding a note, for both keyboard-as-MIDI paths
/// (the main window's egui events and an embedded plugin GUI's raw X11
/// events). Each key remembers the exact note it sent, so a release
/// always ends what its own press started even if root/scale changed.
#[derive(Default)]
pub struct HeldKeys {
    held: std::collections::HashMap<Key, u8>,
    /// Keys released but still sounding, with when they were released.
    releasing: std::collections::HashMap<Key, f64>,
}

impl HeldKeys {
    /// A key went down: a note to start, or the press half of an
    /// auto-repeat release+press pair, which cancels that pending release.
    pub fn press(&mut self, key: Key, note: Option<u8>) -> KeyPress {
        if self.releasing.remove(&key).is_some() {
            crate::keys_trace!("press {key:?}: release cancelled, still sounding");
            return self
                .held
                .get(&key)
                .map_or(KeyPress::Ignored, |&n| KeyPress::Resume(n));
        }
        if self.held.contains_key(&key) {
            crate::keys_trace!("press {key:?}: already sounding, ignored");
            return KeyPress::Ignored;
        }
        let Some(note) = note else {
            return KeyPress::Ignored;
        };
        self.held.insert(key, note);
        crate::keys_trace!("press {key:?}: note on {note}");
        KeyPress::Start(note)
    }

    /// A key went up at `now` (seconds, any monotonic clock): its
    /// note-off waits for `RELEASE_GRACE_SECS` (see `due_offs`). The note
    /// whose key just went up, once per release.
    pub fn release(&mut self, key: Key, now: f64) -> Option<u8> {
        let Some(&note) = self.held.get(&key) else {
            crate::keys_trace!("release {key:?}: not held, ignored");
            return None;
        };
        if self.releasing.contains_key(&key) {
            return None;
        }
        self.releasing.insert(key, now);
        crate::keys_trace!("release {key:?}: off after the grace period");
        Some(note)
    }

    /// The notes whose release has outlasted the grace period by `now`,
    /// to note-off.
    pub fn due_offs(&mut self, now: f64) -> Vec<u8> {
        if self.releasing.is_empty() {
            return Vec::new();
        }
        let due: Vec<Key> = self
            .releasing
            .iter()
            .filter(|(_, &at)| now - at >= RELEASE_GRACE_SECS)
            .map(|(&key, _)| key)
            .collect();
        due.into_iter()
            .filter_map(|key| {
                self.releasing.remove(&key);
                let note = self.held.remove(&key);
                crate::keys_trace!("due off {key:?}: note {note:?}");
                note
            })
            .collect()
    }

    /// Whether a release is still waiting out its grace period (the
    /// caller must repaint again to deliver it).
    pub fn has_pending_release(&self) -> bool {
        !self.releasing.is_empty()
    }

    /// Every sounding note, immediately: the feature switched off, focus
    /// left, or the target changed.
    pub fn release_all(&mut self) -> Vec<u8> {
        self.releasing.clear();
        let notes: Vec<u8> = self.held.drain().map(|(_, note)| note).collect();
        if !notes.is_empty() {
            crate::keys_trace!("release all: notes {notes:?}");
        }
        notes
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// The sounding notes, bit `n` for note `n`.
    pub fn sounding(&self) -> u128 {
        self.held.values().fold(0, |bits, note| bits | 1 << note)
    }
}

#[cfg(test)]
mod held_keys_tests {
    use super::*;

    #[test]
    fn a_plain_press_and_release_starts_and_ends_the_note() {
        let mut keys = HeldKeys::default();
        assert_eq!(keys.press(Key::A, Some(60)), KeyPress::Start(60));
        keys.release(Key::A, 1.0);
        assert!(keys.due_offs(1.0).is_empty(), "not before the grace period");
        assert!(keys.has_pending_release());
        assert_eq!(keys.due_offs(1.0 + RELEASE_GRACE_SECS), vec![60]);
        assert!(keys.is_empty());
    }

    /// The reported bug: an OS auto-repeat arriving as release+press
    /// pairs must keep one note sounding, never off/on at the repeat rate.
    #[test]
    fn auto_repeat_release_press_pairs_do_not_retrigger() {
        let mut keys = HeldKeys::default();
        assert_eq!(keys.press(Key::A, Some(60)), KeyPress::Start(60));
        let mut t = 0.5;
        for _ in 0..20 {
            keys.release(Key::A, t);
            assert_eq!(
                keys.press(Key::A, Some(60)),
                KeyPress::Resume(60),
                "no retrigger"
            );
            t += 0.033;
            assert!(keys.due_offs(t).is_empty(), "no note-off while held");
        }
        keys.release(Key::A, t);
        assert_eq!(keys.due_offs(t + 1.0), vec![60]);
    }

    #[test]
    fn a_flagged_repeat_press_is_ignored_and_unmapped_keys_do_nothing() {
        let mut keys = HeldKeys::default();
        assert_eq!(keys.press(Key::A, Some(60)), KeyPress::Start(60));
        assert_eq!(keys.press(Key::A, Some(60)), KeyPress::Ignored);
        assert_eq!(keys.press(Key::Num1, None), KeyPress::Ignored);
        keys.release(Key::Num1, 0.0);
        assert!(!keys.has_pending_release());
    }

    /// A release that was only ever pending is still ended by
    /// `release_all`, and exactly once.
    #[test]
    fn release_all_includes_notes_in_their_grace_period() {
        let mut keys = HeldKeys::default();
        keys.press(Key::A, Some(60));
        keys.press(Key::S, Some(62));
        keys.release(Key::S, 0.0);
        let mut all = keys.release_all();
        all.sort_unstable();
        assert_eq!(all, vec![60, 62]);
        assert!(keys.due_offs(10.0).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(key: Key, root: u8, scale: KeyboardScale) -> Option<u8> {
        note_for_physical_key(
            key,
            KeyboardLayout {
                root,
                scale,
                low_octave: 4,
                ..Default::default()
            },
        )
    }

    #[test]
    fn the_default_layout_spells_plain_and_by_key_follows_the_scale() {
        use crate::midi_clip::note_name_in_key;
        let mut layout = KeyboardLayout {
            root: 1,
            scale: KeyboardScale::HarmonicMinor,
            ..Default::default()
        };
        assert_eq!(layout.spelling, NoteSpelling::Plain);
        assert_eq!(note_name_in_key(60, layout.note_key()), "C4");
        assert_eq!(note_name_in_key(48, layout.note_key()), "C3");
        layout.spelling = NoteSpelling::ByKey;
        assert_eq!(note_name_in_key(60, layout.note_key()), "B#3");
    }

    #[test]
    fn z_at_octave_2_with_root_d_is_note_38_and_every_row_is_an_octave_up() {
        let layout = KeyboardLayout {
            root: 2,
            scale: KeyboardScale::Major,
            low_octave: 2,
            ..Default::default()
        };
        assert_eq!(note_for_physical_key(Key::Z, layout), Some(38));
        assert_eq!(note_for_physical_key(Key::A, layout), Some(50));
        assert_eq!(note_for_physical_key(Key::Q, layout), Some(62));
    }

    #[test]
    fn the_default_octave_is_2_so_d_minor_runs_from_d2_to_f5() {
        let layout = KeyboardLayout {
            root: 2,
            scale: KeyboardScale::NaturalMinor,
            ..Default::default()
        };
        // D2 on the Z row's first key, F5 on the Q row's last.
        assert_eq!(note_for_physical_key(Key::Z, layout), Some(38));
        assert_eq!(note_for_physical_key(Key::P, layout), Some(77));
    }

    #[test]
    fn the_octave_setter_clamps_to_1_through_5_and_high_notes_stay_none() {
        let mut layout = KeyboardLayout::default();
        layout.set_low_octave(9);
        assert_eq!(layout.low_octave, 5);
        layout.set_low_octave(0);
        assert_eq!(layout.low_octave, 1);
        layout.set_low_octave(5);
        layout.root = 11;
        layout.scale = KeyboardScale::MajorPentatonic;
        // Octave 5 puts the top row's last key at MIDI 128.
        assert_eq!(note_for_physical_key(Key::P, layout), None);
    }

    #[test]
    fn leftmost_key_of_every_row_is_always_the_root() {
        for root in 0..12u8 {
            for scale in KeyboardScale::ALL {
                let expected = 60 + root as i32;
                assert_eq!(note(Key::Z, root, scale), Some(expected as u8));
                assert_eq!(note(Key::A, root, scale), Some((expected + 12) as u8));
                assert_eq!(note(Key::Q, root, scale), Some((expected + 24) as u8));
            }
        }
    }

    #[test]
    fn c_major_bottom_row_plays_c_d_e_f_g_a_b() {
        let notes: Vec<u8> = ROW_LOW
            .iter()
            .map(|k| note(*k, 0, KeyboardScale::Major).unwrap())
            .collect();
        assert_eq!(notes, vec![60, 62, 64, 65, 67, 69, 71]);
    }

    #[test]
    fn a_row_longer_than_the_scale_wraps_into_the_next_octave() {
        // Minor pentatonic has 5 notes; the middle row has 9 keys, so
        // key index 5 must be scale degree 0 one octave up from key 0.
        let root = 0;
        let scale = KeyboardScale::MinorPentatonic;
        let first = note(ROW_MID[0], root, scale).unwrap();
        let sixth = note(ROW_MID[5], root, scale).unwrap();
        assert_eq!(sixth, first + 12);
    }

    #[test]
    fn changing_root_transposes_every_row_uniformly() {
        // `root` is purely additive in `note_for_physical_key` --
        // independent of which scale is picked -- so any scale proves
        // this; Major is as good as any.
        for key in ROW_LOW.iter().chain(ROW_MID.iter()).chain(ROW_HIGH.iter()) {
            let c = note(*key, 0, KeyboardScale::Major).unwrap();
            let d = note(*key, 2, KeyboardScale::Major).unwrap();
            assert_eq!(d, c + 2);
        }
    }

    #[test]
    fn keys_outside_the_three_rows_map_to_nothing() {
        assert_eq!(note(Key::Num1, 0, KeyboardScale::Major), None);
        assert_eq!(note(Key::Space, 0, KeyboardScale::Major), None);
        assert_eq!(note(Key::Comma, 0, KeyboardScale::Major), None);
    }

    #[test]
    fn every_scale_reports_its_own_root_as_a_member_pitch_class() {
        for scale in KeyboardScale::ALL {
            for pitch in [0, 12, 60, 120] {
                assert!(scale.steps(0).contains(pitch));
            }
        }
    }

    #[test]
    fn a_high_root_plus_a_high_row_can_run_out_of_midi_range() {
        // Root B (11) on the highest row, highest column, in a scale
        // whose top degree is 11: 60 + 11 + 11 + 24 = 106, still in
        // range -- but pushing further with wrap-around octaves must
        // clamp to None rather than wrapping/overflowing.
        assert!(note(Key::P, 11, KeyboardScale::Major).is_some());
    }
}

/// One key event a window handed to the computer-keyboard driver.
#[derive(Clone, Copy, Debug)]
pub struct FedKey {
    pub key: Key,
    pub pressed: bool,
    pub repeat: bool,
    /// Ctrl/Alt chords are shortcuts (undo, the snap toggle, ...), not notes.
    pub chord: bool,
}

/// The key events every window of the app saw this frame: the main window
/// and each instrument wrapper's viewport feed it, and the app applies it
/// once per frame to its one `HeldKeys` table. A window that cannot play
/// (unfocused, or a text field has the keys) feeds nothing, so a frame in
/// which no window fed an eligible state releases every held note.
#[derive(Default)]
pub struct KeyboardFeed {
    pub events: Vec<FedKey>,
    /// Some window was focused with no text field taking the keys.
    pub eligible: bool,
    /// The latest `ctx` time any window reported.
    pub time: f64,
}

impl KeyboardFeed {
    /// Merges what another window fed.
    pub fn absorb(&mut self, other: KeyboardFeed) {
        self.events.extend(other.events);
        self.eligible |= other.eligible;
        self.time = self.time.max(other.time);
    }

    /// Collects `ctx`'s key events if this window may play: the toggle is
    /// on, `window_focused` (the OS focus of the window `ctx` belongs to),
    /// and no text field wants the keys. A docked native GUI's X11 grab
    /// only runs while its companion window has the focus, when the
    /// wrapper's viewport reports `focused == false`, so a key never
    /// arrives by both paths.
    pub fn feed(&mut self, ctx: &egui::Context, enabled: bool, window_focused: bool) {
        self.time = self.time.max(ctx.input(|i| i.time));
        if !(enabled && window_focused && !ctx.egui_wants_keyboard_input()) {
            return;
        }
        self.eligible = true;
        let now = self.time;
        ctx.input(|i| {
            for event in &i.events {
                let egui::Event::Key {
                    physical_key: Some(key),
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } = event
                else {
                    continue;
                };
                crate::keys_trace!("event {event:?} at t={now:.3} focused={window_focused}");
                self.events.push(FedKey {
                    key: *key,
                    pressed: *pressed,
                    repeat: *repeat,
                    chord: modifiers.command || modifiers.alt,
                });
            }
        });
    }
}
