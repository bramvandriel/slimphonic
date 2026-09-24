use std::collections::HashSet;

use eframe::egui;

use crate::ui::undo_redo_controls;
use crate::ui::{
    apply_timeline_pan, apply_timeline_zoom, draw_beat_grid, draw_horizontal_scrollbar,
    draw_playhead, grid_snap_controls, preserve_zoom_across_resize, TimelineView, OVERSCROLL_BARS,
};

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

/// Another library clip's notes, time-shifted into the edited clip's
/// local beats, drawn as "ghost notes". See `compute_ghost_clips`.
#[derive(Clone)]
pub struct GhostClip {
    pub notes: Vec<MidiNote>,
    pub transpose_beats: f32,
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

/// Every piano-roll shortcut, for the F1 help window and
/// `help/PianoRollShortcuts.md` (kept in sync by hand).
pub const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Navigation",
        &[
            ("Ctrl + Scroll", "Zoom the timeline around the cursor"),
            ("Middle-drag", "Pan the timeline (both directions)"),
            ("Up / Down / Ctrl + Up / Down", "Scrolls the view just enough to keep a moved note visible"),
        ],
    ),
    (
        "Selecting notes",
        &[
            ("Click", "Select a note, clearing any other selection"),
            ("Shift + Click", "Toggle one note into/out of the selection"),
            ("Drag empty space", "Box-select every note whose start falls inside"),
            ("Ctrl + A", "Select all notes"),
        ],
    ),
    (
        "Copy & paste",
        &[
            ("Ctrl + C", "Copy the selected notes"),
            ("Ctrl + X", "Cut the selected notes"),
            ("Ctrl + V", "Paste one grid position to the right of the copied notes, selecting the pasted notes"),
            ("Ctrl + D", "Duplicate the selection into the bar right after it"),
        ],
    ),
    (
        "Editing",
        &[
            ("Up / Down", "Move the selection one semitone"),
            ("Left / Right", "Move the selection one grid step"),
            ("Ctrl + Up / Down", "Move the selection one octave"),
            ("Alt + Q", "Quantize selected notes' start to the grid"),
            ("Ctrl + G", "Glue touching/overlapping selected notes"),
            ("Ctrl + L", "Quick legato: stretch to meet the next selected note"),
            ("Ctrl + U", "Quick chop: split by the grid"),
            ("Alt + V", "Toggle ghost notes"),
            ("Right-click / Right-drag", "Delete whatever note(s) it touches, and clears the selection"),
            ("Delete / Backspace", "Delete the whole selection"),
        ],
    ),
    (
        "Undo & history",
        &[("Ctrl + Z", "Undo"), ("Ctrl + Shift + Z / Ctrl + Y", "Redo")],
    ),
    (
        "Playback",
        &[
            ("Space", "Play/stop just this clip, through its own instrument"),
            ("Ctrl + Space", "Play the song from this clip's first placement on its instrument"),
        ],
    ),
    ("Help", &[("F1", "Show/hide this shortcut list"), ("Esc", "Close this shortcut list")]),
];

/// Draws the F1 shortcut-help overlay from `SHORTCUTS` — closes itself on
/// Esc as well as the window's own close button/F1-again.
fn draw_shortcuts_help(ctx: &egui::Context, open: &mut bool) {
    // Whether the dialog was already open last frame; gates the
    // click-outside check so the click that just opened it doesn't also
    // close it.
    let state_id = egui::Id::new("piano_roll_shortcuts_open_last_frame");
    let was_open_last_frame: bool = ctx.data(|d| d.get_temp(state_id)).unwrap_or(false);
    ctx.data_mut(|d| d.insert_temp(state_id, *open));

    if !*open {
        return;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
        return;
    }
    let response = egui::Window::new("Piano Roll Shortcuts")
        .open(open)
        .collapsible(false)
        .resizable(true)
        .default_width(420.0)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (group, rows) in SHORTCUTS {
                    ui.label(egui::RichText::new(*group).strong());
                    egui::Grid::new(("piano_roll_shortcut_group", *group))
                        .num_columns(2)
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            for (keys, desc) in *rows {
                                ui.label(egui::RichText::new(*keys).monospace());
                                ui.label(*desc);
                                ui.end_row();
                            }
                        });
                    ui.add_space(8.0);
                }
            });
        });
    // Dismiss on a click outside, once open for at least one frame.
    if was_open_last_frame {
        if let Some(response) = response {
            let clicked_outside = ctx.input(|i| i.pointer.any_click())
                && ctx
                    .input(|i| i.pointer.interact_pos())
                    .is_some_and(|pos| !response.response.rect.contains(pos));
            if clicked_outside {
                *open = false;
            }
        }
    }
}

const ROW_H: f32 = 14.0;
const KEY_COL_WIDTH: f32 = 44.0;
const VELOCITY_LANE_HEIGHT: f32 = 64.0;
/// Velocity units per wheel notch (`velocity_scroll_targets`'s own
/// callers). `1` read as sluggish against a 0-127 range -- reported
/// live, asking for "5 times more responsive" against that original
/// per-notch step of `1`.
const VELOCITY_SCROLL_STEP: i32 = 5;
/// The bottom pane's height while it shows a clip-bound automation curve
/// instead of Velocity -- deliberately taller than `VELOCITY_LANE_HEIGHT`
/// (itself a plain Tracks-pane-row-scale strip that's plenty for a bar
/// chart) so the reused Tracks-pane point/segment-editing hit zones
/// (`ui/automation_ui.rs`'s `LANE_POINT_HIT_RADIUS`/`LANE_LINE_HIT_
/// DISTANCE`, both a fixed 3px) have real room to work with, using the
/// extra vertical space a piano roll window actually has to spare below
/// its note grid. `AutomationLaneMap` (`ui/tracks.rs`) is verified
/// height-agnostic (`automation_lane_tests`'s own tall-rect round-trip
/// tests) rather than assumed to scale correctly to this.
const AUTOMATION_LANE_HEIGHT: f32 = 200.0;
const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];
/// Visible pitch range: C0 up to MIDI's ceiling (127, G9).
const LOW_NOTE: u8 = 12; // C0
const HIGH_NOTE: u8 = 127; // G9, the actual top of standard MIDI

fn is_black_key(note: u8) -> bool {
    matches!(note % 12, 1 | 3 | 6 | 8 | 10)
}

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

fn snap(beat: f32, grid_division: u32) -> f32 {
    let step = 1.0 / grid_division as f32;
    (beat / step).round().max(0.0) * step
}

/// The shortest a note may shrink to with snapping disabled (Alt);
/// snapped mode floors at one grid division.
const MIN_NOTE_LENGTH_BEATS_UNSNAPPED: f32 = 1.0 / 128.0;

/// Pure resize math for a note's left edge: the start moves, the end
/// stays fixed. Floored at one grid division while snapped, else at
/// `MIN_NOTE_LENGTH_BEATS_UNSNAPPED` ("Alt should let me drag without
/// grid lock"). Returns `(start_beat, length_beats)`; testable without
/// a pointer.
fn resize_note_left_result(
    orig_start_beat: f32,
    orig_length_beats: f32,
    delta_beats: f32,
    grid_division: u32,
    snap_enabled: bool,
) -> (f32, f32) {
    // Capped at `orig_length_beats`: a note already shorter than a grid
    // division would hand `clamp` a max below its min, which panics.
    let grid_floor = if snap_enabled {
        1.0 / grid_division.max(1) as f32
    } else {
        MIN_NOTE_LENGTH_BEATS_UNSNAPPED
    };
    let min_len = grid_floor.min(orig_length_beats.max(0.0));
    let end = orig_start_beat + orig_length_beats;
    let raw_start = orig_start_beat + delta_beats;
    let snapped_start = if snap_enabled {
        snap(raw_start, grid_division)
    } else {
        raw_start
    };
    let clamped_start = snapped_start.clamp(0.0, (end - min_len).max(0.0));
    (clamped_start, end - clamped_start)
}

/// Multi-note resize: the anchor's own snapped delta is applied to every
/// note in `notes`, globally clamped so the shortest one never shrinks
/// below the active floor. Returns `(id, start_beat, length_beats)` per
/// note, in order.
fn resize_selection_result(
    notes: &[(u64, f32, f32)],
    anchor_id: u64,
    edge: ResizeEdge,
    delta_beats: f32,
    grid_division: u32,
    snap_enabled: bool,
) -> Vec<(u64, f32, f32)> {
    let Some(&(_, anchor_start, anchor_length)) = notes.iter().find(|&&(id, _, _)| id == anchor_id)
    else {
        return notes.to_vec();
    };
    let floor = if snap_enabled {
        1.0 / grid_division.max(1) as f32
    } else {
        MIN_NOTE_LENGTH_BEATS_UNSNAPPED
    };
    let min_orig_length = notes
        .iter()
        .map(|&(_, _, len)| len)
        .fold(f32::INFINITY, f32::min)
        .max(0.0);

    match edge {
        ResizeEdge::Right => {
            // Growing has no floor; shrinking is clamped by the shortest note.
            let anchor_desired_length = if snap_enabled {
                snap(anchor_length + delta_beats, grid_division)
            } else {
                anchor_length + delta_beats
            };
            let resolved_delta =
                (anchor_desired_length - anchor_length).max(floor - min_orig_length);
            notes
                .iter()
                .map(|&(id, start, length)| (id, start, (length + resolved_delta).max(floor)))
                .collect()
        }
        ResizeEdge::Left => {
            // `resize_note_left_result`'s convention: positive delta shrinks.
            let (anchor_new_start, _) = resize_note_left_result(
                anchor_start,
                anchor_length,
                delta_beats,
                grid_division,
                snap_enabled,
            );
            let resolved_delta = (anchor_new_start - anchor_start).min(min_orig_length - floor);
            notes
                .iter()
                .map(|&(id, start, length)| {
                    let end = start + length;
                    let new_start = (start + resolved_delta).clamp(0.0, (end - floor).max(0.0));
                    (id, new_start, end - new_start)
                })
                .collect()
        }
    }
}

/// One undo entry: the notes and the selection. Restoring only the notes
/// left a stale selection after undoing a Paste.
#[derive(Clone)]
pub(crate) struct UndoSnapshot {
    notes: Vec<MidiNote>,
    selected: HashSet<u64>,
}

/// `notes` reordered so every selected note is drawn last -- an
/// overlapping selected note's own fill/outline/velocity bar must never
/// end up hidden under a later, unselected one that happens to land on
/// the same screen position (two notes in a chord share an x in the
/// velocity lane even though they're on different pitches, for
/// instance). A stable sort keyed on "is selected" is enough: it keeps
/// every other visual ordering -- draw order within the unselected
/// group, and within the selected group -- exactly as `notes` already
/// had it, so this never reshuffles anything beyond the one thing that
/// actually needs fixing.
fn notes_selected_last<'a>(
    notes: &'a [MidiNote],
    selected_notes: &HashSet<u64>,
) -> Vec<&'a MidiNote> {
    let mut ordered: Vec<&MidiNote> = notes.iter().collect();
    ordered.sort_by_key(|n| selected_notes.contains(&n.id));
    ordered
}

/// Which notes a velocity-lane scroll at `beat` should adjust, given
/// whether a selection is active:
/// - A selection active, hovering a *selected* note's own bar: every
///   selected note (the whole selection moves together, by the same
///   amount, so a chord's relative balance survives).
/// - A selection active, hovering a bar that isn't part of it: nothing
///   -- silently nudging an unselected note while editing a selection
///   would be a surprising side effect, not a shortcut.
/// - No selection: whichever note(s) sit at that beat (mirrors the
///   click/drag velocity-lane behavior, which uses the same "beat falls
///   within the note's own span" test for a chord).
///
/// Empty means "the scroll shouldn't do anything this frame."
fn velocity_scroll_targets(
    notes: &[MidiNote],
    selected_notes: &HashSet<u64>,
    beat: f32,
) -> Vec<u64> {
    let hovering_note = |n: &MidiNote| beat >= n.start_beat && beat < n.start_beat + n.length_beats;
    if selected_notes.is_empty() {
        notes
            .iter()
            .filter(|n| hovering_note(n))
            .map(|n| n.id)
            .collect()
    } else if notes
        .iter()
        .any(|n| hovering_note(n) && selected_notes.contains(&n.id))
    {
        selected_notes.iter().copied().collect()
    } else {
        Vec::new()
    }
}

/// Snapshots the state before an edit onto the clip's own history.
fn push_undo(
    notes: &[MidiNote],
    selected_notes: &HashSet<u64>,
    history: &mut crate::edit_history::EditHistory<UndoSnapshot>,
) {
    history.push(UndoSnapshot {
        notes: notes.to_vec(),
        selected: selected_notes.clone(),
    });
}

/// Scrolls vertically by the minimum needed to reveal `note`'s row;
/// `viewport_h` approximates the scroll area's visible height.
fn scroll_to_reveal(ui: &egui::Ui, note: u8, viewport_h: f32) {
    let scroll_id = ui.make_persistent_id("piano_roll_scroll");
    if let Some(mut state) = egui::scroll_area::State::load(ui.ctx(), scroll_id) {
        let row_top = (HIGH_NOTE as i32 - note as i32) as f32 * ROW_H;
        if row_top < state.offset.y {
            state.offset.y = row_top;
            state.store(ui.ctx(), scroll_id);
        } else if row_top + ROW_H > state.offset.y + viewport_h {
            state.offset.y = row_top + ROW_H - viewport_h;
            state.store(ui.ctx(), scroll_id);
        }
    }
}

/// Replaces the auditioning set with `pitches`, only when it changed so
/// a steady drag doesn't retrigger. A free function so each call site
/// borrows `on`/`off` briefly.
fn apply_preview(
    pitches: &[u8],
    velocity: u8,
    sounding: &mut Vec<u8>,
    on: &mut impl FnMut(u8, u8),
    off: &mut impl FnMut(u8),
) {
    if pitches == sounding.as_slice() {
        return;
    }
    for &p in sounding.iter() {
        off(p);
    }
    sounding.clear();
    for &p in pitches {
        on(p, velocity);
        sounding.push(p);
    }
}

/// Alt+Q: snaps every selected note's start to the nearest grid line,
/// leaving its length and pitch alone.
fn quantize_notes(notes: &mut [MidiNote], selected: &HashSet<u64>, grid_division: u32) {
    for n in notes.iter_mut() {
        if selected.contains(&n.id) {
            n.start_beat = snap(n.start_beat, grid_division);
        }
    }
}

/// Ctrl+G: merges chains of touching/overlapping same-pitch notes within
/// the selection; chords are untouched. Keeps the earliest note's id.
fn glue_notes(notes: &mut Vec<MidiNote>, selected: &mut HashSet<u64>) {
    let mut by_pitch: std::collections::BTreeMap<u8, Vec<MidiNote>> =
        std::collections::BTreeMap::new();
    let mut kept: Vec<MidiNote> = Vec::new();
    for n in notes.drain(..) {
        if selected.contains(&n.id) {
            by_pitch.entry(n.note).or_default().push(n);
        } else {
            kept.push(n);
        }
    }
    let mut new_selected = HashSet::new();
    for (_, mut group) in by_pitch {
        group.sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
        let mut merged: Vec<MidiNote> = Vec::new();
        for n in group.drain(..) {
            if let Some(last) = merged.last_mut() {
                if n.start_beat <= last.start_beat + last.length_beats + 1e-4 {
                    let new_end =
                        (last.start_beat + last.length_beats).max(n.start_beat + n.length_beats);
                    last.length_beats = new_end - last.start_beat;
                    continue;
                }
            }
            merged.push(n);
        }
        new_selected.extend(merged.iter().map(|n| n.id));
        kept.extend(merged);
    }
    *notes = kept;
    *selected = new_selected;
}

/// Ctrl+L: stretches each selected note to the next distinct start time
/// within the selection; the last ones are left alone.
fn legato_notes(notes: &mut [MidiNote], selected: &HashSet<u64>) {
    let mut starts: Vec<f32> = notes
        .iter()
        .filter(|n| selected.contains(&n.id))
        .map(|n| n.start_beat)
        .collect();
    starts.sort_by(f32::total_cmp);
    starts.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    for n in notes.iter_mut() {
        if !selected.contains(&n.id) {
            continue;
        }
        if let Some(&next_start) = starts.iter().find(|&&s| s > n.start_beat + 1e-4) {
            n.length_beats = (next_start - n.start_beat).max(1e-3);
        }
    }
}

/// Ctrl+U: splits each selected note into grid-length pieces, the last
/// absorbing the remainder. New pieces become the selection.
fn chop_notes(
    notes: &mut Vec<MidiNote>,
    selected: &mut HashSet<u64>,
    grid_division: u32,
    next_note_id: &mut u64,
) {
    let step = 1.0 / grid_division as f32;
    let mut kept: Vec<MidiNote> = Vec::new();
    let mut new_selected = HashSet::new();
    for n in notes.drain(..) {
        if !selected.contains(&n.id) {
            kept.push(n);
            continue;
        }
        let pieces = ((n.length_beats / step).round() as i32).max(1);
        if pieces <= 1 {
            new_selected.insert(n.id);
            kept.push(n);
            continue;
        }
        let end = n.start_beat + n.length_beats;
        let mut start = n.start_beat;
        for i in 0..pieces {
            let length = if i == pieces - 1 { end - start } else { step };
            let id = *next_note_id;
            *next_note_id += 1;
            new_selected.insert(id);
            kept.push(MidiNote {
                id,
                note: n.note,
                start_beat: start,
                length_beats: length.max(1e-3),
                velocity: n.velocity,
            });
            start += step;
        }
    }
    *notes = kept;
    *selected = new_selected;
}

/// Ctrl+V: appends `clipboard` one grid step right of where it was
/// copied (pasting on top of the originals looked like nothing
/// happened) and selects only the pasted notes. No-op when empty.
fn paste_notes(
    notes: &mut Vec<MidiNote>,
    selected: &mut HashSet<u64>,
    clipboard: &[MidiNote],
    next_note_id: &mut u64,
    grid_division: u32,
) {
    if clipboard.is_empty() {
        return;
    }
    selected.clear();
    let offset = 1.0 / grid_division.max(1) as f32;
    for n in clipboard {
        let id = *next_note_id;
        *next_note_id += 1;
        selected.insert(id);
        notes.push(MidiNote {
            id,
            note: n.note,
            start_beat: n.start_beat + offset,
            length_beats: n.length_beats,
            velocity: n.velocity,
        });
    }
}

/// Ctrl+D: copies the selection to the next bar boundary after its end
/// and selects the copies.
/// Whether shifting every selected note by `delta` semitones keeps all of
/// them inside the keyboard. An empty selection never fits (nothing to do).
fn selection_fits_pitch_shift(notes: &[MidiNote], selected: &HashSet<u64>, delta: i32) -> bool {
    let mut any = false;
    let fits = notes.iter().filter(|n| selected.contains(&n.id)).all(|n| {
        any = true;
        let moved = n.note as i32 + delta;
        moved >= LOW_NOTE as i32 && moved <= HIGH_NOTE as i32
    });
    any && fits
}

/// Shifts every selected note by `delta` semitones (the caller checked
/// `selection_fits_pitch_shift`); returns the moved pitches, sorted and
/// deduplicated, for previewing and scrolling to the leading edge.
fn shift_selected_pitches(notes: &mut [MidiNote], selected: &HashSet<u64>, delta: i32) -> Vec<u8> {
    let mut pitches: Vec<u8> = notes
        .iter_mut()
        .filter(|n| selected.contains(&n.id))
        .map(|n| {
            n.note = (n.note as i32 + delta) as u8;
            n.note
        })
        .collect();
    pitches.sort_unstable();
    pitches.dedup();
    pitches
}

fn duplicate_notes(
    notes: &mut Vec<MidiNote>,
    selected: &mut HashSet<u64>,
    next_note_id: &mut u64,
    beats_per_bar: f32,
) {
    let sel: Vec<MidiNote> = notes
        .iter()
        .filter(|n| selected.contains(&n.id))
        .cloned()
        .collect();
    if sel.is_empty() {
        return;
    }
    let sel_start = sel
        .iter()
        .map(|n| n.start_beat)
        .fold(f32::INFINITY, f32::min);
    let sel_end = sel
        .iter()
        .map(|n| n.start_beat + n.length_beats)
        .fold(0.0f32, f32::max);
    let beats_per_bar = beats_per_bar.max(1.0);
    let target = ((sel_end - 1e-4) / beats_per_bar).ceil() * beats_per_bar;
    let offset = target - sel_start;
    let mut new_selected = HashSet::new();
    for n in sel {
        let id = *next_note_id;
        *next_note_id += 1;
        new_selected.insert(id);
        notes.push(MidiNote {
            id,
            note: n.note,
            start_beat: n.start_beat + offset,
            length_beats: n.length_beats,
            velocity: n.velocity,
        });
    }
    *selected = new_selected;
}

#[derive(Clone)]
enum DragState {
    /// Moving one or more notes; each carries its original position.
    /// Only `anchor_id` (the grabbed note) rings while dragging.
    Move {
        notes: Vec<(u64, f32, u8)>,
        anchor_id: u64,
    },
    /// Resizing one edge of the grabbed note and, if it was part of a
    /// selection, every selected note by the same clamped delta
    /// (`resize_selection_result`).
    Resize {
        notes: Vec<(u64, f32, f32)>,
        anchor_id: u64,
        edge: ResizeEdge,
    },
}

/// Which edge a `Resize` trims: the right edge changes only the length;
/// the left edge moves the start with the end fixed.
#[derive(Clone, Copy, PartialEq)]
enum ResizeEdge {
    Left,
    Right,
}

/// Everything `draw_panel` can't apply itself (it only borrows the
/// `MidiClip`) and hands back to its caller.
#[derive(Default)]
pub struct PanelResult {
    /// The name field's text after a keystroke; the caller applies it
    /// live but must not write anything back into the field.
    pub name_committed: Option<String>,
    /// The name field's text as the field lost focus; the caller trims,
    /// dedupes and resyncs the field to the result.
    pub name_finalized: Option<String>,
    /// Clip-relative beat of a click on empty automation-lane space; the
    /// caller creates and places the library clip.
    pub place_new_automation_at: Option<f32>,
    /// A placed instance's own library clip id — double-clicked, so its
    /// editor should open.
    pub open_automation_editor_for: Option<u64>,
    /// A placed instance's own id — right-clicked, so it should be
    /// removed from whichever lane it's on.
    pub remove_automation_instance: Option<u64>,
    /// A point-level edit (insert/move/bend/delete) on the curve of
    /// whichever library clip is currently placed in the automation
    /// lane, collected the same way a Tracks-pane row collects its own
    /// (`ui/tracks.rs`'s `AutomationPointEdit`) — applied by the caller
    /// through the identical `SlimphonicApp` methods, since every
    /// variant only ever names a library `clip_id`, never a track.
    pub automation_point_edit: Option<crate::ui::tracks::AutomationPointEdit>,
    /// The Vel pane just switched to this target: if it has no instances
    /// yet, the caller defaults one in at `0.0` spanning the clip (rounded
    /// up to bars). No-op if one exists.
    pub newly_selected_automation_target: Option<MidiAutomationTarget>,
}

/// How long an edit's note preview rings before being released; a new
/// edit retriggers it only when the set of pitches changes.
const PREVIEW_HOLD_SECS: f64 = 0.35;

/// A keyboard move has no grabbed note; cap its preview so a chord still
/// reads as one without becoming a wall of sound.
const MAX_KEYBOARD_PREVIEW_NOTES: usize = 4;

/// The top toolbar: the clip's name field, the shortcuts help (button and
/// F1), Grid/Snap, undo/redo and the ghost-notes toggle.
fn draw_toolbar(
    ui: &mut egui::Ui,
    clip: &mut MidiClip,
    snap_enabled: &mut bool,
    result: &mut PanelResult,
) {
    let MidiClip {
        notes,
        grid_division,
        history,
        selected_notes,
        show_ghost_notes,
        show_shortcuts_help,
        name_edit,
        name_needs_focus,
        ..
    } = clip;
    ui.horizontal(|ui| {
        ui.label("Name");
        let mut output = egui::TextEdit::singleline(name_edit)
            .desired_width(160.0)
            .show(ui);
        if *name_needs_focus {
            output.response.request_focus();
            let end = name_edit.chars().count();
            output
                .state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(end),
                )));
            output.state.store(ui.ctx(), output.response.id);
            *name_needs_focus = false;
        }
        // Live on every edit, final on focus loss. Only the final commit
        // may resync the field: resyncing the trimmed, deduped name after
        // every keystroke ate the space the user had just typed.
        if output.response.changed() {
            result.name_committed = Some(name_edit.clone());
        }
        if output.response.lost_focus() {
            result.name_finalized = Some(name_edit.clone());
        }
        ui.separator();
        if ui
            .button("⌨")
            .on_hover_text("Keyboard shortcuts (F1)")
            .clicked()
        {
            *show_shortcuts_help = !*show_shortcuts_help;
        }
        ui.separator();
        // The same Grid/Snap and undo/redo controls as the automation
        // editor (`grid_snap_controls`, `undo_redo_controls`); the latter
        // also handles Ctrl+Z / Ctrl+Y for this window.
        grid_snap_controls(ui, "piano_roll_grid", grid_division, snap_enabled);
        if let Some(prev) = undo_redo_controls(ui, history, || UndoSnapshot {
            notes: notes.clone(),
            selected: selected_notes.clone(),
        }) {
            *notes = prev.notes;
            *selected_notes = prev.selected;
        }
        ui.separator();
        ui.toggle_value(show_ghost_notes, "👻 Ghost notes")
            .on_hover_text(
                "Show other tracks' MIDI clips that play at the same time, for reference",
            );
    });
    ui.separator();

    if ui.input(|i| i.key_pressed(egui::Key::F1)) {
        *show_shortcuts_help = !*show_shortcuts_help;
    }
    draw_shortcuts_help(ui.ctx(), show_shortcuts_help);
}

/// The editing shortcuts that act on the selection without the mouse:
/// select all, delete, copy/cut/paste, duplicate, quantize, glue,
/// legato, chop, ghost toggle, and arrow-key pitch/time nudges (which
/// ring the moved pitches).
#[allow(clippy::too_many_arguments)]
fn handle_edit_shortcuts(
    ui: &mut egui::Ui,
    clip: &mut MidiClip,
    beats_per_bar_f: f32,
    now: f64,
    sounding: &mut Vec<u8>,
    release_at: &mut f64,
    preview_note_on: &mut impl FnMut(u8, u8),
    preview_note_off: &mut impl FnMut(u8),
) {
    let MidiClip {
        notes,
        selected_notes,
        history,
        show_ghost_notes,
        grid_division,
        next_note_id,
        default_velocity,
        ..
    } = clip;
    // The rest of the shortcut table; no text field here to guard.
    let (
        select_all,
        copy_pressed,
        cut_pressed,
        paste_pressed,
        duplicate_pressed,
        quantize_pressed,
        glue_pressed,
        legato_pressed,
        chop_pressed,
        ghost_toggle,
        delete_pressed,
    ) = ui.input(|i| {
        let ctrl = i.modifiers.command;
        let alt = i.modifiers.alt;
        // Ctrl+C/X/V never reach here as a plain `Key::C`/`X`/`V` press:
        // egui-winit's own keyboard handler (`on_keyboard_input`)
        // intercepts them at the OS-event layer and pushes `Event::
        // Copy`/`Cut`/`Paste` instead, consuming the key event entirely
        // -- so `ctrl && i.key_pressed(egui::Key::C)`-style checks can
        // never fire, on any platform, regardless of focus. `Event::
        // Paste`'s own payload is the OS text clipboard's contents,
        // irrelevant here: this editor's clipboard is its own `Vec<
        // MidiNote>` in `ui.ctx()` memory (below), so only the event's
        // presence -- a paste was requested -- matters.
        let copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
        let cut = i.events.iter().any(|e| matches!(e, egui::Event::Cut));
        let paste = i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)));
        (
            ctrl && i.key_pressed(egui::Key::A),
            copy,
            cut,
            paste,
            ctrl && i.key_pressed(egui::Key::D),
            alt && i.key_pressed(egui::Key::Q),
            ctrl && i.key_pressed(egui::Key::G),
            ctrl && i.key_pressed(egui::Key::L),
            ctrl && i.key_pressed(egui::Key::U),
            alt && i.key_pressed(egui::Key::V),
            i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace),
        )
    });
    let (up_pressed, down_pressed, left_pressed, right_pressed, octave_up, octave_down) =
        ui.input(|i| {
            let ctrl = i.modifiers.command;
            (
                !ctrl && i.key_pressed(egui::Key::ArrowUp),
                !ctrl && i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                ctrl && i.key_pressed(egui::Key::ArrowUp),
                ctrl && i.key_pressed(egui::Key::ArrowDown),
            )
        });

    if ghost_toggle {
        *show_ghost_notes = !*show_ghost_notes;
    }
    if select_all {
        selected_notes.clear();
        selected_notes.extend(notes.iter().map(|n| n.id));
    }
    if delete_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, history);
        let doomed = selected_notes.clone();
        notes.retain(|n| !doomed.contains(&n.id));
        selected_notes.clear();
    }
    if copy_pressed || cut_pressed {
        let copied: Vec<MidiNote> = notes
            .iter()
            .filter(|n| selected_notes.contains(&n.id))
            .cloned()
            .collect();
        if !copied.is_empty() {
            ui.ctx().memory_mut(|m| {
                m.data
                    .insert_temp(egui::Id::new("piano_roll_clipboard"), copied)
            });
        }
        if cut_pressed && !selected_notes.is_empty() {
            push_undo(notes, selected_notes, history);
            let doomed = selected_notes.clone();
            notes.retain(|n| !doomed.contains(&n.id));
            selected_notes.clear();
        }
    }
    if paste_pressed {
        let clipboard: Vec<MidiNote> = ui
            .ctx()
            .memory(|m| m.data.get_temp(egui::Id::new("piano_roll_clipboard")))
            .unwrap_or_default();
        if !clipboard.is_empty() {
            push_undo(notes, selected_notes, history);
            paste_notes(
                notes,
                selected_notes,
                &clipboard,
                next_note_id,
                *grid_division,
            );
        }
    }
    if duplicate_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, history);
        duplicate_notes(notes, selected_notes, next_note_id, beats_per_bar_f);
    }
    if quantize_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, history);
        quantize_notes(notes, selected_notes, *grid_division);
    }
    if glue_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, history);
        glue_notes(notes, selected_notes);
    }
    if legato_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, history);
        legato_notes(notes, selected_notes);
    }
    if chop_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, history);
        chop_notes(notes, selected_notes, *grid_division, next_note_id);
    }

    // Arrow-key nudges: whole selection, all-or-nothing, ringing the moved
    // pitches; afterwards scroll just enough to keep the leading edge
    // visible. `available_height()` approximates the viewport.
    let viewport_h = ui.available_height();
    // Up/Down move a semitone, Ctrl+Up/Down an octave; the two groups are
    // mutually exclusive by their Ctrl check, and Up wins over Down.
    let pitch_delta = if up_pressed {
        Some(1)
    } else if down_pressed {
        Some(-1)
    } else if octave_up {
        Some(12)
    } else if octave_down {
        Some(-12)
    } else {
        None
    };
    if let Some(delta) =
        pitch_delta.filter(|&d| selection_fits_pitch_shift(notes, selected_notes, d))
    {
        push_undo(notes, selected_notes, history);
        let mut pitches = shift_selected_pitches(notes, selected_notes, delta);
        let edge = if delta > 0 {
            pitches.last()
        } else {
            pitches.first()
        };
        if let Some(&edge) = edge {
            scroll_to_reveal(ui, edge, viewport_h);
        }
        pitches.truncate(MAX_KEYBOARD_PREVIEW_NOTES);
        apply_preview(
            &pitches,
            *default_velocity,
            sounding,
            preview_note_on,
            preview_note_off,
        );
        *release_at = now + PREVIEW_HOLD_SECS;
    }
    if (left_pressed || right_pressed) && !selected_notes.is_empty() {
        let step = 1.0 / *grid_division as f32;
        let delta_beats = if right_pressed { step } else { -step };
        let fits = if left_pressed {
            notes
                .iter()
                .filter(|n| selected_notes.contains(&n.id))
                .all(|n| n.start_beat + delta_beats >= -1e-4)
        } else {
            true
        };
        if fits {
            push_undo(notes, selected_notes, history);
            for n in notes.iter_mut() {
                if selected_notes.contains(&n.id) {
                    n.start_beat = (n.start_beat + delta_beats).max(0.0);
                }
            }
        }
    }
}

/// The strip above the note grid holding the loop-point handle: fixed, so
/// it's reachable at any vertical scroll. Returns the ruler's rect past
/// the key column, where the zoom/pan area starts.
fn draw_loop_ruler(
    ui: &mut egui::Ui,
    content_width: f32,
    view: TimelineView,
    loop_point: &mut f32,
    grid_division: u32,
) -> egui::Rect {
    let ruler_height = 14.0_f32;
    let (ruler_rect, _) = ui.allocate_exact_size(
        egui::vec2(content_width, ruler_height),
        egui::Sense::hover(),
    );
    let ruler_grid_rect = egui::Rect::from_min_max(
        egui::pos2(ruler_rect.left() + KEY_COL_WIDTH, ruler_rect.top()),
        ruler_rect.max,
    );
    let loop_color = crate::theme::palette().loop_point;
    {
        let painter = ui.painter();
        painter.rect_filled(ruler_rect, 0.0, ui.visuals().faint_bg_color);
        let loop_x = view.beat_to_x(ruler_grid_rect, *loop_point);
        let handle_radius = 6.0_f32;
        // Pinned to the ruler's visible edge once scrolled out of view, so it
        // never vanishes; dragging from the pinned position still uses the
        // pointer's real beat.
        let off_screen_left = loop_x < ruler_grid_rect.left();
        let off_screen_right = loop_x > ruler_grid_rect.right();
        let clamped_x = loop_x.clamp(
            ruler_grid_rect.left() + handle_radius,
            ruler_grid_rect.right() - handle_radius,
        );
        let handle_center = egui::pos2(clamped_x, ruler_rect.center().y);
        let handle_hit_rect = egui::Rect::from_center_size(
            handle_center,
            egui::vec2(handle_radius * 2.5, ruler_height),
        );
        let loop_response = ui.interact(
            handle_hit_rect,
            ui.id().with("piano_roll_loop_handle"),
            egui::Sense::click_and_drag(),
        );
        // Primary only: the ruler sits inside the middle-drag pan area.
        let loop_dragged = loop_response.dragged_by(egui::PointerButton::Primary);
        if loop_dragged {
            if let Some(pos) = loop_response.interact_pointer_pos() {
                *loop_point = snap(view.x_to_beat(ruler_grid_rect, pos.x), grid_division).max(0.0);
            }
        }
        let handle_color = if loop_dragged || loop_response.hovered() {
            loop_color
        } else {
            loop_color.gamma_multiply(0.75)
        };
        painter.circle_filled(handle_center, handle_radius, handle_color);
        painter.circle_stroke(
            handle_center,
            handle_radius,
            egui::Stroke::new(1.0_f32, egui::Color32::from_gray(20)),
        );
        // A small triangle pointing back toward the real loop point.
        if off_screen_left || off_screen_right {
            let dir = if off_screen_left { -1.0 } else { 1.0 };
            let tip = handle_center + egui::vec2(dir * (handle_radius + 3.0), 0.0);
            let base_x = handle_center.x + dir * (handle_radius - 1.0);
            painter.add(egui::Shape::convex_polygon(
                vec![
                    tip,
                    egui::pos2(base_x, handle_center.y - 3.0),
                    egui::pos2(base_x, handle_center.y + 3.0),
                ],
                handle_color,
                egui::Stroke::NONE,
            ));
        }
        loop_response.on_hover_text(if *loop_point > 0.0 {
            format!("Loop point: {:.2} beats — stretching this clip's block in the Tracks view repeats [0, {:.2}) to fill it", loop_point, loop_point)
        } else {
            "Drag right to mark a loop point — stretching this clip's block in the Tracks view will then repeat [0, loop point) to fill it".to_string()
        });
        // The label only once moved off 0 and not pinned off-screen.
        if *loop_point > 0.0 && !off_screen_left && !off_screen_right {
            painter.text(
                handle_center + egui::vec2(handle_radius + 3.0, 0.0),
                egui::Align2::LEFT_CENTER,
                "loop point",
                egui::FontId::proportional(9.0),
                loop_color,
            );
        }
    }
    ruler_grid_rect
}

/// Everything the note grid reads or writes, gathered so `draw_note_grid`
/// can be a plain function; it unpacks back into the same names
/// `draw_panel` itself uses.
struct NoteGridCtx<'a> {
    notes: &'a mut Vec<MidiNote>,
    selected_notes: &'a mut HashSet<u64>,
    history: &'a mut crate::edit_history::EditHistory<UndoSnapshot>,
    default_length: &'a mut f32,
    default_velocity: &'a mut u8,
    grid_division: &'a mut u32,
    next_note_id: &'a mut u64,
    show_ghost_notes: &'a mut bool,
    loop_point: &'a mut f32,
    snap_enabled: &'a mut bool,
    content_width: f32,
    view: TimelineView,
    total_lines: u32,
    beats_per_bar: u32,
    loop_color: egui::Color32,
    ghost_clips: &'a [GhostClip],
    playhead_beat: Option<f32>,
    note_name_overrides: &'a [crate::clap_host::ClapNoteNameEntry],
    is_note_active: &'a dyn Fn(u8) -> bool,
    preview_note_on: &'a mut dyn FnMut(u8, u8),
    preview_note_off: &'a mut dyn FnMut(u8),
    now: f64,
    sounding: &'a mut Vec<u8>,
    release_at: &'a mut f64,
}

/// The scrolling note grid: key column, row backgrounds, beat grid, loop
/// bar, ghost notes, the notes themselves, the playhead, and every mouse
/// gesture on them (add, select, box-select, move, resize, delete).
fn draw_note_grid(ui: &mut egui::Ui, ctx: NoteGridCtx<'_>) {
    let NoteGridCtx {
        notes,
        selected_notes,
        history,
        default_length,
        default_velocity,
        grid_division,
        next_note_id,
        show_ghost_notes,
        loop_point,
        snap_enabled,
        content_width,
        view,
        total_lines,
        beats_per_bar,
        loop_color,
        ghost_clips,
        playhead_beat,
        note_name_overrides,
        is_note_active,
        mut preview_note_on,
        mut preview_note_off,
        now,
        sounding,
        release_at,
    } = ctx;
    let content_height = (HIGH_NOTE - LOW_NOTE + 1) as f32 * ROW_H;
    let (full_rect, _) = ui.allocate_exact_size(
        egui::vec2(content_width, content_height),
        egui::Sense::hover(),
    );
    let keys_rect =
        egui::Rect::from_min_size(full_rect.min, egui::vec2(KEY_COL_WIDTH, content_height));
    let grid_rect = egui::Rect::from_min_max(
        egui::pos2(full_rect.left() + KEY_COL_WIDTH, full_rect.top()),
        full_rect.max,
    );

    let visuals = ui.visuals().clone();

    let painter = ui.painter();

    // Row backgrounds: real piano-key coloring in the keys column.
    let white_key_color = egui::Color32::from_gray(232);
    let black_key_color = egui::Color32::from_gray(28);
    let active_color = crate::theme::palette().active_note;
    for note in LOW_NOTE..=HIGH_NOTE {
        let row_top = full_rect.top() + (HIGH_NOTE as i32 - note as i32) as f32 * ROW_H;
        let key_rect = egui::Rect::from_min_size(
            egui::pos2(full_rect.left(), row_top),
            egui::vec2(KEY_COL_WIDTH, ROW_H),
        );
        let grid_row_rect = egui::Rect::from_min_size(
            egui::pos2(keys_rect.right(), row_top),
            egui::vec2(full_rect.right() - keys_rect.right(), ROW_H),
        );
        let black = is_black_key(note);

        painter.rect_filled(
            key_rect,
            0.0,
            if black {
                black_key_color
            } else {
                white_key_color
            },
        );
        painter.rect_filled(
            grid_row_rect,
            0.0,
            if black {
                visuals.extreme_bg_color
            } else {
                visuals.faint_bg_color
            },
        );

        if is_note_active(note) {
            painter.rect_filled(
                key_rect,
                0.0,
                active_color.gamma_multiply(if black { 0.65 } else { 0.45 }),
            );
            painter.rect_filled(grid_row_rect, 0.0, active_color.gamma_multiply(0.4));
        }
        // A mid-gray separator under every key, so adjacent white
        // keys don't fuse.
        painter.line_segment(
            [
                egui::pos2(key_rect.left(), key_rect.bottom()),
                egui::pos2(key_rect.right(), key_rect.bottom()),
            ],
            egui::Stroke::new(1.0_f32, egui::Color32::from_gray(140)),
        );
        // A `clap.note-name` label replaces the row's own label on
        // every named row; `key == -1` is the wildcard, port/channel
        // are ignored.
        let override_name = note_name_override(note, note_name_overrides);
        if note % 12 == 0 {
            painter.line_segment(
                [
                    egui::pos2(full_rect.left(), row_top),
                    egui::pos2(full_rect.right(), row_top),
                ],
                egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
            );
        }
        if note % 12 == 0 || override_name.is_some() {
            // An override can land on a black key; keep it legible.
            let label_color = if black {
                egui::Color32::from_gray(180)
            } else {
                egui::Color32::from_gray(25)
            };
            painter.text(
                egui::pos2(full_rect.left() + 4.0, row_top + 1.0),
                egui::Align2::LEFT_TOP,
                override_name
                    .map(str::to_string)
                    .unwrap_or_else(|| note_name(note)),
                egui::FontId::proportional(9.0),
                label_color,
            );
        }
    }
    painter.line_segment(
        [
            egui::pos2(keys_rect.right(), full_rect.top()),
            egui::pos2(keys_rect.right(), full_rect.bottom()),
        ],
        egui::Stroke::new(1.5_f32, egui::Color32::from_gray(90)),
    );

    // Everything from here is confined to the note area.
    let grid_painter = painter.with_clip_rect(grid_rect);

    // Snap-grid subdivisions first and fainter, beat/bar lines on top
    // (shared with the automation editor).
    draw_beat_grid(
        &grid_painter,
        grid_rect,
        &view,
        total_lines,
        beats_per_bar,
        *grid_division,
        &visuals,
    );

    let note_to_y = |note: u8| full_rect.top() + (HIGH_NOTE as i32 - note as i32) as f32 * ROW_H;
    let y_to_note = |y: f32| {
        (HIGH_NOTE as f32 - ((y - full_rect.top()) / ROW_H).floor())
            .clamp(LOW_NOTE as f32, HIGH_NOTE as f32) as u8
    };

    let note_rect = |n: &MidiNote| {
        egui::Rect::from_min_max(
            egui::pos2(view.beat_to_x(grid_rect, n.start_beat), note_to_y(n.note)),
            egui::pos2(
                view.beat_to_x(grid_rect, n.start_beat + n.length_beats),
                note_to_y(n.note) + ROW_H,
            ),
        )
    };
    let hit_test =
        |pos: egui::Pos2, notes: &[MidiNote]| notes.iter().position(|n| note_rect(n).contains(pos));

    // Ghost notes: drawn first, outline-only, never hit-tested.
    if *show_ghost_notes {
        let ghost_color = crate::theme::palette().ghost_note;
        for ghost in ghost_clips {
            for gn in &ghost.notes {
                let shifted_start = gn.start_beat + ghost.transpose_beats;
                let r = egui::Rect::from_min_max(
                    egui::pos2(view.beat_to_x(grid_rect, shifted_start), note_to_y(gn.note)),
                    egui::pos2(
                        view.beat_to_x(grid_rect, shifted_start + gn.length_beats),
                        note_to_y(gn.note) + ROW_H,
                    ),
                );
                if r.right() <= grid_rect.left() || r.left() >= grid_rect.right() {
                    continue;
                }
                grid_painter.rect_stroke(
                    r.shrink(1.0),
                    2.0,
                    egui::Stroke::new(1.0_f32, ghost_color.gamma_multiply(0.35)),
                );
            }
        }
    }

    let accent = crate::theme::palette().clip_fill;
    let selected_color = crate::theme::palette().selected_note;
    for n in notes_selected_last(notes, selected_notes) {
        let r = note_rect(n);
        if r.right() <= grid_rect.left() || r.left() >= grid_rect.right() {
            continue; // fully outside the visible window
        }
        let selected = selected_notes.contains(&n.id);
        let fill = if is_note_active(n.note) {
            active_color
        } else if selected {
            selected_color
        } else {
            accent
        };
        grid_painter.rect_filled(r, 2.0, fill);
        let stroke_color = if selected {
            egui::Color32::WHITE
        } else {
            visuals.extreme_bg_color
        };
        grid_painter.rect_stroke(r, 2.0, egui::Stroke::new(1.0_f32, stroke_color));
    }

    let response = ui.interact(
        full_rect,
        ui.id().with("piano_roll_grid"),
        egui::Sense::click_and_drag(),
    );
    let drag_id = ui.id().with("piano_roll_drag_state");
    let select_box_id = ui.id().with("piano_roll_select_box");
    let shift_held = ui.input(|i| i.modifiers.shift);

    // The loop-point bar across the grid; its handle is in the ruler.
    let loop_x = view.beat_to_x(grid_rect, *loop_point);
    if loop_x >= grid_rect.left() && loop_x <= grid_rect.right() {
        grid_painter.line_segment(
            [
                egui::pos2(loop_x, grid_rect.top()),
                egui::pos2(loop_x, grid_rect.bottom()),
            ],
            egui::Stroke::new(1.5_f32, loop_color),
        );
    }

    // The clip-preview playhead, in local beats.
    if let Some(beat) = playhead_beat {
        draw_playhead(&grid_painter, grid_rect, beat, view, true);
    }

    // Resize cursor near an edge, hovering or mid-resize.
    let active_kind_is_resize = matches!(
        ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id))
            .flatten(),
        Some(DragState::Resize { .. })
    );
    let near_resize_edge = if response.dragged() && active_kind_is_resize {
        true
    } else if let Some(pos) = response.hover_pos() {
        hit_test(pos, notes)
            .map(|idx| {
                let left_x = view.beat_to_x(grid_rect, notes[idx].start_beat);
                let right_x =
                    view.beat_to_x(grid_rect, notes[idx].start_beat + notes[idx].length_beats);
                (pos.x - left_x).abs() <= 6.0 || (pos.x - right_x).abs() <= 6.0
            })
            .unwrap_or(false)
    } else {
        false
    };
    if near_resize_edge {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }

    // Only the primary button starts a move/resize/box-select; a
    // middle-button drag is reserved for panning.
    let primary_drag = ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary));
    if response.drag_started() && primary_drag {
        if let Some(pos) = ui.input(|i| i.pointer.press_origin()) {
            if pos.x >= grid_rect.left() {
                if let Some(idx) = hit_test(pos, notes) {
                    let n = notes[idx];
                    let left_edge_x = view.beat_to_x(grid_rect, n.start_beat);
                    let right_edge_x = view.beat_to_x(grid_rect, n.start_beat + n.length_beats);
                    push_undo(notes, selected_notes, history);
                    // Right edge first, as the tie-breaker for a short note.
                    let resize_ids: Vec<u64> =
                        if selected_notes.contains(&n.id) && selected_notes.len() > 1 {
                            notes
                                .iter()
                                .filter(|nn| selected_notes.contains(&nn.id))
                                .map(|nn| nn.id)
                                .collect()
                        } else {
                            vec![n.id]
                        };
                    let resize_set = |edge: ResizeEdge| DragState::Resize {
                        notes: resize_ids
                            .iter()
                            .filter_map(|id| {
                                notes
                                    .iter()
                                    .find(|nn| nn.id == *id)
                                    .map(|nn| (nn.id, nn.start_beat, nn.length_beats))
                            })
                            .collect(),
                        anchor_id: n.id,
                        edge,
                    };
                    let state = if (pos.x - right_edge_x).abs() <= 6.0 {
                        resize_set(ResizeEdge::Right)
                    } else if (pos.x - left_edge_x).abs() <= 6.0 {
                        resize_set(ResizeEdge::Left)
                    } else {
                        let mut move_ids: Vec<u64> =
                            if selected_notes.contains(&n.id) && selected_notes.len() > 1 {
                                notes
                                    .iter()
                                    .filter(|nn| selected_notes.contains(&nn.id))
                                    .map(|nn| nn.id)
                                    .collect()
                            } else {
                                vec![n.id]
                            };
                        // Ctrl+drag: leave the originals and drag fresh
                        // copies, which become the selection.
                        let mut anchor_id = n.id;
                        if ui.input(|i| i.modifiers.command) {
                            let mut new_ids = Vec::with_capacity(move_ids.len());
                            for old_id in &move_ids {
                                if let Some(mut copy) =
                                    notes.iter().find(|nn| nn.id == *old_id).cloned()
                                {
                                    let new_id = *next_note_id;
                                    *next_note_id += 1;
                                    copy.id = new_id;
                                    notes.push(copy);
                                    new_ids.push(new_id);
                                    if *old_id == n.id {
                                        anchor_id = new_id;
                                    }
                                }
                            }
                            selected_notes.clear();
                            selected_notes.extend(&new_ids);
                            move_ids = new_ids;
                        }
                        let move_set: Vec<(u64, f32, u8)> = move_ids
                            .iter()
                            .filter_map(|id| {
                                notes
                                    .iter()
                                    .find(|nn| nn.id == *id)
                                    .map(|nn| (nn.id, nn.start_beat, nn.note))
                            })
                            .collect();
                        DragState::Move {
                            notes: move_set,
                            anchor_id,
                        }
                    };
                    ui.memory_mut(|m| {
                        m.data.insert_temp(drag_id, Some(state));
                        m.data
                            .insert_temp::<Option<egui::Pos2>>(select_box_id, None);
                    });
                } else {
                    // Empty space: start a box-select instead of
                    // moving/resizing anything.
                    ui.memory_mut(|m| {
                        m.data.insert_temp::<Option<DragState>>(drag_id, None);
                        m.data.insert_temp(select_box_id, Some(pos));
                    });
                }
            }
        }
    }

    if response.dragged() && primary_drag {
        if let Some(Some(state)) = ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id)) {
            if let (Some(press), Some(cur)) = (
                ui.input(|i| i.pointer.press_origin()),
                ui.input(|i| i.pointer.interact_pos()),
            ) {
                let delta = cur - press;
                // Alt disables snapping for the drag, read every frame.
                let effective_snap = *snap_enabled && !ui.input(|i| i.modifiers.alt);
                let snap_or_raw = |beat: f32| {
                    if effective_snap {
                        snap(beat, *grid_division)
                    } else {
                        beat
                    }
                };
                match state {
                    DragState::Resize {
                        notes: resize_notes,
                        anchor_id,
                        edge,
                    } => {
                        let delta_beats = delta.x / grid_rect.width() * view.visible_beats();
                        let resolved = resize_selection_result(
                            &resize_notes,
                            anchor_id,
                            edge,
                            delta_beats,
                            *grid_division,
                            effective_snap,
                        );
                        for (id, new_start, new_length) in resolved {
                            if let Some(n) = notes.iter_mut().find(|n| n.id == id) {
                                n.start_beat = new_start;
                                n.length_beats = new_length;
                            }
                        }
                    }
                    // Leans toward a clean time or pitch move, re-decided every
                    // frame while close to an axis; past `AXIS_LOCK_RATIO` both
                    // move freely. Applied to every note in the set.
                    DragState::Move {
                        notes: move_set,
                        anchor_id,
                    } => {
                        if delta.length() > 4.0 {
                            let ax = delta.x.abs();
                            let ay = delta.y.abs();
                            let larger = ax.max(ay);
                            let smaller = ax.min(ay);
                            const AXIS_LOCK_RATIO: f32 = 0.35; // within ~19° of an axis: snap to it
                            let axis_locked = smaller <= larger * AXIS_LOCK_RATIO;
                            let move_x = !axis_locked || ax >= ay;
                            let move_y = !axis_locked || ay > ax;

                            let delta_beats = delta.x / grid_rect.width() * view.visible_beats();
                            let delta_rows = (delta.y / ROW_H).round() as i32;
                            for (id, orig_start, orig_note) in &move_set {
                                if let Some(n) = notes.iter_mut().find(|n| n.id == *id) {
                                    n.start_beat = if move_x {
                                        snap_or_raw((*orig_start + delta_beats).max(0.0))
                                    } else {
                                        *orig_start
                                    };
                                    n.note = if move_y {
                                        (*orig_note as i32 - delta_rows)
                                            .clamp(LOW_NOTE as i32, HIGH_NOTE as i32)
                                            as u8
                                    } else {
                                        *orig_note
                                    };
                                }
                            }
                            // Ring only the grabbed note, and only while the pitch
                            // changes.
                            if move_y {
                                if let Some(anchor_pitch) =
                                    notes.iter().find(|n| n.id == anchor_id).map(|n| n.note)
                                {
                                    apply_preview(
                                        &[anchor_pitch],
                                        *default_velocity,
                                        sounding,
                                        &mut preview_note_on,
                                        &mut preview_note_off,
                                    );
                                    *release_at = now + PREVIEW_HOLD_SECS;
                                }
                            }
                        }
                    }
                }
            }
        }
        // Live box-select rectangle, drawn every frame while dragging
        // on empty space.
        if let Some(Some(anchor)) =
            ui.memory(|m| m.data.get_temp::<Option<egui::Pos2>>(select_box_id))
        {
            if let Some(cur) = ui.input(|i| i.pointer.interact_pos()) {
                let box_rect = egui::Rect::from_two_pos(anchor, cur);
                let highlight = crate::theme::palette().drag_drop_highlight;
                grid_painter.rect_filled(box_rect, 0.0, highlight.gamma_multiply(0.15));
                grid_painter.rect_stroke(box_rect, 0.0, egui::Stroke::new(1.0_f32, highlight));
            }
        }
    }

    if response.drag_stopped() {
        if let Some(Some(DragState::Resize { anchor_id, .. })) =
            ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id))
        {
            if let Some(n) = notes.iter().find(|n| n.id == anchor_id) {
                *default_length = n.length_beats;
            }
        }
        // Letting go always silences the preview immediately, rather
        // than waiting out the rest of `PREVIEW_HOLD_SECS`.
        apply_preview(
            &[],
            *default_velocity,
            sounding,
            &mut preview_note_on,
            &mut preview_note_off,
        );
        if let Some(Some(anchor)) =
            ui.memory(|m| m.data.get_temp::<Option<egui::Pos2>>(select_box_id))
        {
            if let Some(cur) = ui.input(|i| i.pointer.interact_pos()) {
                let box_rect = egui::Rect::from_two_pos(anchor, cur);
                // Any overlap with a note's rect selects it, not just its
                // start point.
                let hit_ids: Vec<u64> = notes
                    .iter()
                    .filter(|n| {
                        let note_rect = egui::Rect::from_two_pos(
                            egui::pos2(view.beat_to_x(grid_rect, n.start_beat), note_to_y(n.note)),
                            egui::pos2(
                                view.beat_to_x(grid_rect, n.start_beat + n.length_beats),
                                note_to_y(n.note) + ROW_H,
                            ),
                        );
                        box_rect.intersects(note_rect)
                    })
                    .map(|n| n.id)
                    .collect();
                if shift_held {
                    // A caught note that was already selected toggles out.
                    for id in hit_ids {
                        if !selected_notes.remove(&id) {
                            selected_notes.insert(id);
                        }
                    }
                } else {
                    selected_notes.clear();
                    selected_notes.extend(hit_ids);
                }
            }
            ui.memory_mut(|m| {
                m.data
                    .insert_temp::<Option<egui::Pos2>>(select_box_id, None)
            });
        }
    }

    if response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            if pos.x >= grid_rect.left() {
                if let Some(idx) = hit_test(pos, notes) {
                    *default_length = notes[idx].length_beats;
                    let id = notes[idx].id;
                    if shift_held {
                        if !selected_notes.remove(&id) {
                            selected_notes.insert(id);
                        }
                    } else {
                        selected_notes.clear();
                        selected_notes.insert(id);
                    }
                } else {
                    // One click on empty space both drops any selection
                    // and places a note (with the last-used length and
                    // velocity) -- requested live over the earlier
                    // "first click only deselects" behavior. The undo
                    // snapshot is taken first, so one Undo restores the
                    // selection too.
                    let beat = snap(view.x_to_beat(grid_rect, pos.x), *grid_division);
                    let note = y_to_note(pos.y);
                    push_undo(notes, selected_notes, history);
                    selected_notes.clear();
                    let id = *next_note_id;
                    *next_note_id += 1;
                    notes.push(MidiNote {
                        id,
                        note,
                        start_beat: beat,
                        length_beats: *default_length,
                        velocity: *default_velocity,
                    });
                    apply_preview(
                        &[note],
                        *default_velocity,
                        sounding,
                        &mut preview_note_on,
                        &mut preview_note_off,
                    );
                    *release_at = now + PREVIEW_HOLD_SECS;
                }
            }
        }
    }

    // Right button: an eraser that deletes every note it drags over;
    // pressing it always clears the selection.
    let secondary_pressed_now =
        ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary));
    let secondary_down = ui.input(|i| i.pointer.button_down(egui::PointerButton::Secondary));
    if secondary_down {
        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
            if full_rect.contains(pos) {
                let hit_idx = hit_test(pos, notes);
                if secondary_pressed_now {
                    // Only burn an undo slot if something will change.
                    if !selected_notes.is_empty() || hit_idx.is_some() {
                        push_undo(notes, selected_notes, history);
                    }
                    selected_notes.clear();
                }
                if let Some(idx) = hit_idx {
                    let id = notes[idx].id;
                    notes.remove(idx);
                    selected_notes.remove(&id);
                }
            }
        }
    }
}

/// Everything the lower lane reads or writes; unpacks into the same names
/// `draw_panel` uses (see `NoteGridCtx`).
struct LowerLaneCtx<'a> {
    notes: &'a mut Vec<MidiNote>,
    selected_notes: &'a mut HashSet<u64>,
    history: &'a mut crate::edit_history::EditHistory<UndoSnapshot>,
    default_velocity: &'a mut u8,
    grid_division: &'a mut u32,
    snap_enabled: &'a mut bool,
    automation_lanes: &'a mut Vec<MidiAutomationLane>,
    active_automation_target: &'a mut Option<MidiAutomationTarget>,
    automation_library: &'a [crate::automation::AutomationLibraryClip],
    result: &'a mut PanelResult,
    content_width: f32,
    lane_height: f32,
    view: TimelineView,
    total_lines: u32,
    beats_per_bar: u32,
}

/// The fixed strip under the note grid: its Vel/automation mode picker,
/// then either the velocity bars (click/drag/scroll to set velocity) or
/// the clip-bound automation lane (the Tracks pane's own lane drawing and
/// point editing, reused).
fn draw_lower_lane(ui: &mut egui::Ui, ctx: LowerLaneCtx<'_>) {
    let LowerLaneCtx {
        notes,
        selected_notes,
        history,
        default_velocity,
        grid_division,
        snap_enabled,
        automation_lanes,
        active_automation_target,
        automation_library,
        result,
        content_width,
        lane_height,
        view,
        total_lines,
        beats_per_bar,
    } = ctx;
    // The velocity lane: same horizontal mapping, a fixed strip outside
    // the vertical scroll area.
    ui.separator();
    let (lane_rect, _) =
        ui.allocate_exact_size(egui::vec2(content_width, lane_height), egui::Sense::hover());
    let lane_response = ui.interact(
        lane_rect,
        ui.id().with("piano_roll_velocity_lane"),
        egui::Sense::click_and_drag(),
    );
    let lane_keys_rect =
        egui::Rect::from_min_size(lane_rect.min, egui::vec2(KEY_COL_WIDTH, lane_height));
    let lane_grid_rect = egui::Rect::from_min_max(
        egui::pos2(lane_rect.left() + KEY_COL_WIDTH, lane_rect.top()),
        lane_rect.max,
    );
    let visuals = ui.visuals().clone();

    // The pane's mode button, switching between Velocity and a
    // clip-bound automation lane.
    let mode_popup_id = ui.id().with("piano_roll_vel_mode_popup");
    let mode_label = match active_automation_target {
        None => "Vel".to_string(),
        Some(t) => t.label(),
    };
    let mode_button = ui.put(
        lane_keys_rect,
        egui::Button::new(egui::RichText::new(mode_label).size(10.0))
            .frame(false)
            .fill(visuals.faint_bg_color),
    );
    if mode_button.clicked() {
        ui.memory_mut(|m| m.toggle_popup(mode_popup_id));
    }
    egui::popup::popup_below_widget(
        ui,
        mode_popup_id,
        &mode_button,
        egui::popup::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(120.0);
            if ui
                .selectable_label(active_automation_target.is_none(), "Velocity")
                .clicked()
            {
                *active_automation_target = None;
            }
            if ui
                .selectable_label(
                    *active_automation_target == Some(MidiAutomationTarget::PitchBend),
                    "Pitch Bend",
                )
                .clicked()
            {
                *active_automation_target = Some(MidiAutomationTarget::PitchBend);
                result.newly_selected_automation_target = Some(MidiAutomationTarget::PitchBend);
            }
            if ui
                .selectable_label(
                    *active_automation_target == Some(MidiAutomationTarget::ModWheel),
                    "Mod Wheel",
                )
                .clicked()
            {
                *active_automation_target = Some(MidiAutomationTarget::ModWheel);
                result.newly_selected_automation_target = Some(MidiAutomationTarget::ModWheel);
            }
            ui.separator();
            // The last selected CC, or 11 (Expression) by default.
            let mut cc_number = match active_automation_target {
                Some(MidiAutomationTarget::Cc(n)) => *n,
                _ => 11,
            };
            ui.horizontal(|ui| {
                let is_cc = matches!(active_automation_target, Some(MidiAutomationTarget::Cc(_)));
                if ui.selectable_label(is_cc, "CC").clicked() {
                    *active_automation_target = Some(MidiAutomationTarget::Cc(cc_number));
                    result.newly_selected_automation_target =
                        Some(MidiAutomationTarget::Cc(cc_number));
                }
                if ui
                    .add(egui::DragValue::new(&mut cc_number).range(0..=127))
                    .changed()
                {
                    *active_automation_target = Some(MidiAutomationTarget::Cc(cc_number));
                    result.newly_selected_automation_target =
                        Some(MidiAutomationTarget::Cc(cc_number));
                }
            });
        },
    );

    let lane_painter = ui.painter().with_clip_rect(lane_grid_rect);
    lane_painter.rect_filled(lane_grid_rect, 0.0, visuals.extreme_bg_color);
    for beat in 0..=total_lines {
        let x = view.beat_to_x(lane_grid_rect, beat as f32);
        let is_bar = beat % beats_per_bar == 0;
        if is_bar {
            lane_painter.line_segment(
                [
                    egui::pos2(x, lane_grid_rect.top()),
                    egui::pos2(x, lane_grid_rect.bottom()),
                ],
                egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
            );
        }
    }
    ui.painter().line_segment(
        [
            egui::pos2(lane_keys_rect.right(), lane_rect.top()),
            egui::pos2(lane_keys_rect.right(), lane_rect.bottom()),
        ],
        egui::Stroke::new(1.5_f32, egui::Color32::from_gray(90)),
    );

    match active_automation_target {
        None => {
            let accent = crate::theme::palette().clip_fill;
            let selected_color = crate::theme::palette().selected_note;
            for n in notes_selected_last(notes, selected_notes) {
                let x = view.beat_to_x(lane_grid_rect, n.start_beat);
                if x < lane_grid_rect.left() - 4.0 || x > lane_grid_rect.right() + 4.0 {
                    continue;
                }
                let h = (n.velocity as f32 / 127.0).clamp(0.0, 1.0) * VELOCITY_LANE_HEIGHT;
                let selected = selected_notes.contains(&n.id);
                let color = if selected { selected_color } else { accent };
                let bar = egui::Rect::from_min_max(
                    egui::pos2(x - 2.0, lane_grid_rect.bottom() - h),
                    egui::pos2(x + 2.0, lane_grid_rect.bottom()),
                );
                lane_painter.rect_filled(bar, 1.0, color);
            }

            // A plain click, a drag, and every frame the button is held
            // must all paint velocity -- primary button only, since a
            // middle-drag over this lane is the timeline pan and
            // `is_pointer_button_down_on` has no per-button variant.
            let primary_held = ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary));
            let lane_interacting = lane_response.clicked()
                || lane_response.dragged_by(egui::PointerButton::Primary)
                || (primary_held && lane_response.is_pointer_button_down_on());
            if lane_response.drag_started_by(egui::PointerButton::Primary)
                || lane_response.clicked()
            {
                push_undo(notes, selected_notes, history);
            }
            if lane_interacting {
                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                    if pos.x >= lane_grid_rect.left() {
                        let beat = view.x_to_beat(lane_grid_rect, pos.x);
                        let t = ((lane_grid_rect.bottom() - pos.y) / VELOCITY_LANE_HEIGHT)
                            .clamp(0.0, 1.0);
                        let target_velocity = (t * 127.0).round().clamp(0.0, 127.0) as u8;
                        let has_selection = !selected_notes.is_empty();
                        for n in notes.iter_mut() {
                            let within =
                                beat >= n.start_beat && beat < n.start_beat + n.length_beats;
                            let applies = if has_selection {
                                selected_notes.contains(&n.id) && within
                            } else {
                                within
                            };
                            if applies {
                                n.velocity = target_velocity;
                                *default_velocity = target_velocity;
                            }
                        }
                    }
                }
            }

            // Scroll wheel over a velocity bar nudges velocity by one
            // step per notch, the same `raw_scroll_delta`-while-hovered
            // convention a knob uses (`ui/widgets.rs`'s `knob_control_
            // ui`) -- but which note(s) it reaches depends on whether a
            // selection is active (`velocity_scroll_targets`'s own doc
            // comment has the full three-way rule).
            if lane_response.hovered() {
                let scroll = ui.input(|i| i.raw_scroll_delta.y);
                let was_scrolling_id = ui.id().with("velocity_scroll_active");
                if scroll != 0.0 {
                    if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
                        if pos.x >= lane_grid_rect.left() {
                            let beat = view.x_to_beat(lane_grid_rect, pos.x);
                            let targets = velocity_scroll_targets(notes, selected_notes, beat);
                            if !targets.is_empty() {
                                let was_scrolling = ui
                                    .memory(|m| m.data.get_temp::<bool>(was_scrolling_id))
                                    .unwrap_or(false);
                                if !was_scrolling {
                                    push_undo(notes, selected_notes, history);
                                }
                                let delta = scroll.signum() as i32 * VELOCITY_SCROLL_STEP;
                                for n in notes.iter_mut() {
                                    if targets.contains(&n.id) {
                                        n.velocity =
                                            (n.velocity as i32 + delta).clamp(0, 127) as u8;
                                    }
                                }
                            }
                        }
                    }
                }
                ui.memory_mut(|m| m.data.insert_temp(was_scrolling_id, scroll != 0.0));
            }
        }
        Some(target) => {
            // The clip-bound automation mini-timeline: clip-relative
            // instances from the shared library, drawn and edited with
            // the same primitives a Tracks-pane row's own automation
            // lane uses (`ui/tracks.rs`) -- `draw_automation_instances`
            // for the exact box/curve rendering, and the same point-
            // grab/segment-bend/double-click/right-click gestures for
            // editing a curve in place, now that `AUTOMATION_LANE_
            // HEIGHT` gives them real room to work with. Only two
            // things stay lane-specific, since neither concept applies
            // to a single clip-bound lane: edge-resize (still not
            // built, as before) and the whole-instance move, which
            // stays this lane's own plain drag-within-the-lane rather
            // than reusing the Tracks-pane's cross-track/Ctrl-duplicate
            // body drag.
            let lane = automation_lanes.iter().find(|l| l.target == *target);
            let empty_instances = Vec::new();
            let instances = lane.map(|l| &l.instances).unwrap_or(&empty_instances);
            let effective_snap = *snap_enabled && !ui.input(|i| i.modifiers.alt);
            let snap_step = effective_snap.then(|| (*grid_division).max(1));

            crate::ui::tracks::draw_automation_instances(
                &lane_painter,
                view,
                lane_grid_rect,
                instances,
                automation_library,
                ui.input(|i| i.pointer.hover_pos()),
            );

            // Drag-to-move, tracked in `ui.memory` as (instance id, grab
            // offset); primary button only. `point_drag_id`/`segment_
            // drag_id` are checked first (priorities 1 and 3, mirroring
            // `ui/tracks.rs`'s own chain minus the edge-resize tier
            // this lane doesn't have); this one is priority 4, the
            // fallback when a press lands on neither a point nor the
            // curve itself.
            let automation_drag_id = ui.id().with("piano_roll_automation_drag_state");
            let point_drag_id = lane_response.id.with("piano_roll_automation_point_drag");
            let segment_drag_id = lane_response.id.with("piano_roll_automation_segment_drag");
            let primary_drag = ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary));
            if lane_response.drag_started() && primary_drag {
                // Classified from the press point, not `interact_pointer_
                // pos()`: by the time `drag_started` fires the pointer has
                // already moved past the drag threshold.
                let press_pos = ui.input(|i| i.pointer.press_origin());
                let press_hit = press_pos.and_then(|pos| {
                    crate::ui::tracks::automation_instance_at(
                        view,
                        lane_grid_rect,
                        instances,
                        automation_library,
                        pos,
                    )
                    .map(|(inst, clip, map)| (pos, inst, clip, map))
                });
                let point_press: Option<(u64, u64, bool)> =
                    press_hit.as_ref().and_then(|(pos, inst, clip, map)| {
                        let beat_to_x = |t: f32| map.beat_to_x(t);
                        let value_to_y = |v: f32| map.value_to_y(v);
                        if let Some(hit) = crate::ui::automation_ui::classify_automation_press(
                            &clip.points,
                            map.window(),
                            &beat_to_x,
                            &value_to_y,
                            Some(*pos),
                        ) {
                            return Some((inst.id, hit.point_id, false));
                        }
                        crate::ui::automation_ui::end_point_near(
                            &clip.points,
                            map.window(),
                            &beat_to_x,
                            &value_to_y,
                            Some(*pos),
                        )
                        .map(|point_id| (inst.id, point_id, true))
                    });
                ui.memory_mut(|m| m.data.insert_temp(point_drag_id, point_press));
                if point_press.is_none() {
                    let segment_press: Option<(u64, u64)> =
                        press_hit.as_ref().and_then(|(pos, inst, clip, map)| {
                            let beat_to_x = |t: f32| map.beat_to_x(t);
                            let value_to_y = |v: f32| map.value_to_y(v);
                            let near_curve = crate::ui::automation_ui::curve_distance(
                                clip,
                                &beat_to_x,
                                &value_to_y,
                                *pos,
                            ) <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE;
                            near_curve
                                .then(|| {
                                    crate::ui::automation_ui::segment_at(
                                        &clip.points,
                                        map.window(),
                                        map.x_to_beat(pos.x),
                                    )
                                })
                                .flatten()
                                .map(|left_point_id| (inst.id, left_point_id))
                        });
                    ui.memory_mut(|m| m.data.insert_temp(segment_drag_id, segment_press));
                    if segment_press.is_none() {
                        // Priority 4: the plain whole-instance body drag.
                        ui.memory_mut(|m| {
                            m.data.insert_temp(automation_drag_id, None::<(u64, f32)>)
                        });
                        if let Some(pos) = press_pos {
                            let press_beat = view.x_to_beat(lane_grid_rect, pos.x);
                            if let Some(id) = crate::ui::tracks::hit_test_body(
                                instances,
                                press_beat,
                                |inst: &crate::AutomationClipInstance| {
                                    inst.effective_length(automation_library)
                                },
                            ) {
                                if let Some(inst) = instances.iter().find(|c| c.id == id) {
                                    ui.memory_mut(|m| {
                                        m.data.insert_temp(
                                            automation_drag_id,
                                            Some((id, press_beat - inst.start_beat)),
                                        )
                                    });
                                }
                            }
                        }
                    } else {
                        ui.memory_mut(|m| {
                            m.data.insert_temp(automation_drag_id, None::<(u64, f32)>)
                        });
                    }
                } else {
                    ui.memory_mut(|m| m.data.insert_temp(segment_drag_id, None::<(u64, u64)>));
                    ui.memory_mut(|m| m.data.insert_temp(automation_drag_id, None::<(u64, f32)>));
                }
            }

            if lane_response.double_clicked() {
                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                    if let Some((inst, clip, map)) = crate::ui::tracks::automation_instance_at(
                        view,
                        lane_grid_rect,
                        instances,
                        automation_library,
                        pos,
                    ) {
                        match crate::ui::tracks::classify_automation_double_click(
                            clip, &map, pos, snap_step,
                        ) {
                            crate::ui::tracks::AutomationDoubleClickOutcome::AddPoint {
                                time_beats,
                                value,
                            } => {
                                result.automation_point_edit =
                                    Some(crate::ui::tracks::AutomationPointEdit::Insert {
                                        clip_id: inst.clip_id,
                                        time_beats,
                                        value,
                                    });
                            }
                            crate::ui::tracks::AutomationDoubleClickOutcome::OpenEditor => {
                                result.open_automation_editor_for = Some(inst.clip_id);
                            }
                        }
                    }
                }
            } else if lane_response.clicked() {
                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                    let beat = view.x_to_beat(lane_grid_rect, pos.x).max(0.0);
                    if crate::ui::tracks::hit_test_body(
                        instances,
                        beat,
                        |inst: &crate::AutomationClipInstance| {
                            inst.effective_length(automation_library)
                        },
                    )
                    .is_none()
                    {
                        result.place_new_automation_at = Some(beat);
                    }
                }
            }
            if lane_response.secondary_clicked() {
                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                    let beat = view.x_to_beat(lane_grid_rect, pos.x);
                    // An interior point under the click deletes just that
                    // point; otherwise the existing meaning (remove the
                    // whole placement).
                    let point_hit = crate::ui::tracks::automation_instance_at(
                        view,
                        lane_grid_rect,
                        instances,
                        automation_library,
                        pos,
                    )
                    .and_then(|(inst, clip, map)| {
                        let beat_to_x = |t: f32| map.beat_to_x(t);
                        let value_to_y = |v: f32| map.value_to_y(v);
                        crate::ui::automation_ui::interior_point_near(
                            &clip.points,
                            &beat_to_x,
                            &value_to_y,
                            pos,
                            crate::ui::automation_ui::LANE_POINT_HIT_RADIUS,
                        )
                        .map(|point_id| (inst.clip_id, point_id))
                    });
                    if let Some((clip_id, point_id)) = point_hit {
                        result.automation_point_edit =
                            Some(crate::ui::tracks::AutomationPointEdit::Delete {
                                clip_id,
                                point_id,
                            });
                    } else if let Some(id) = crate::ui::tracks::hit_test_body(
                        instances,
                        beat,
                        |inst: &crate::AutomationClipInstance| {
                            inst.effective_length(automation_library)
                        },
                    ) {
                        result.remove_automation_instance = Some(id);
                    }
                }
            }

            if lane_response.dragged_by(egui::PointerButton::Primary) {
                if let Some(Some((instance_id, point_id, value_only))) =
                    ui.memory(|m| m.data.get_temp::<Option<(u64, u64, bool)>>(point_drag_id))
                {
                    // Priority 1: an interior or end point drag in
                    // progress, recomputed fresh each frame from the
                    // grabbed instance's current geometry.
                    if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                        if let Some(inst) = instances.iter().find(|c| c.id == instance_id) {
                            if let Some(clip_rect) = crate::ui::tracks::automation_instance_rect(
                                view,
                                lane_grid_rect,
                                inst,
                                automation_library,
                            ) {
                                let map = crate::ui::tracks::AutomationLaneMap::new(
                                    clip_rect,
                                    inst.trim_start,
                                    inst.effective_length(automation_library),
                                );
                                let value = crate::ui::automation_ui::snap_value(
                                    map.y_to_value(pos.y),
                                    snap_step.is_some(),
                                );
                                result.automation_point_edit = Some(if value_only {
                                    crate::ui::tracks::AutomationPointEdit::MoveValueOnly {
                                        clip_id: inst.clip_id,
                                        point_id,
                                        value,
                                        first_frame: lane_response
                                            .drag_started_by(egui::PointerButton::Primary),
                                    }
                                } else {
                                    let time_beats = crate::ui::automation_ui::snap_time(
                                        map.x_to_beat(pos.x),
                                        snap_step,
                                    );
                                    crate::ui::tracks::AutomationPointEdit::Move {
                                        clip_id: inst.clip_id,
                                        point_id,
                                        time_beats,
                                        value,
                                        first_frame: lane_response
                                            .drag_started_by(egui::PointerButton::Primary),
                                    }
                                });
                            }
                        }
                    }
                } else if let Some(Some((instance_id, left_point_id))) =
                    ui.memory(|m| m.data.get_temp::<Option<(u64, u64)>>(segment_drag_id))
                {
                    // Priority 3: bending a segment's tension by dragging
                    // the curve itself, reusing the editor's own `bend_
                    // segment` so the mouse-follows-slope direction rule
                    // holds here too.
                    if let Some(inst) = instances.iter().find(|c| c.id == instance_id) {
                        if let Some(clip_rect) = crate::ui::tracks::automation_instance_rect(
                            view,
                            lane_grid_rect,
                            inst,
                            automation_library,
                        ) {
                            let map = crate::ui::tracks::AutomationLaneMap::new(
                                clip_rect,
                                inst.trim_start,
                                inst.effective_length(automation_library),
                            );
                            let delta_y_px = ui.input(|i| i.pointer.delta().y);
                            result.automation_point_edit =
                                Some(crate::ui::tracks::AutomationPointEdit::Bend {
                                    clip_id: inst.clip_id,
                                    left_point_id,
                                    delta_y_px,
                                    height_px: map.usable_height(),
                                    first_frame: lane_response
                                        .drag_started_by(egui::PointerButton::Primary),
                                });
                        }
                    }
                } else if let Some((id, grab_offset_beats)) = ui
                    .memory(|m| m.data.get_temp::<Option<(u64, f32)>>(automation_drag_id))
                    .flatten()
                {
                    // Priority 4: the plain whole-instance move.
                    if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                        let new_start =
                            (view.x_to_beat(lane_grid_rect, pos.x) - grab_offset_beats).max(0.0);
                        if let Some(l) = automation_lanes.iter_mut().find(|l| l.target == *target) {
                            if let Some(inst) = l.instances.iter_mut().find(|c| c.id == id) {
                                inst.start_beat = new_start;
                            }
                        }
                    }
                }
            }
            if lane_response.drag_stopped() {
                ui.memory_mut(|m| m.data.remove::<Option<(u64, u64, bool)>>(point_drag_id));
                ui.memory_mut(|m| m.data.remove::<Option<(u64, u64)>>(segment_drag_id));
                ui.memory_mut(|m| m.data.remove::<Option<(u64, f32)>>(automation_drag_id));
            }
        }
    }
}

/// Draws the piano roll: pitch on rows, time on columns, its own snap
/// grid, a velocity lane, and ghost notes from parallel clips.
///
/// - Click empty space: add a note (last length/velocity), selecting it.
/// - Click a note: select just it; its length becomes the default.
/// - Shift-click: toggle a note in/out of the selection.
/// - Drag empty space: box-select (added with Shift).
/// - Drag a body: move, axis-locked; a selection moves together.
/// - Drag an edge: resize (snapped); that becomes the default length.
/// - Right-click: delete the note, or the whole selection.
/// - Velocity lane: click/drag sets velocity by height; with a selection
///   only selected notes are affected.
///
/// `preview_note_on`/`off` ring edits through the resolved instrument;
/// this module never touches audio state. Returns `Some(name)` when the
/// name field wants a commit via `rename_midi_clip`.
#[allow(clippy::too_many_arguments)]
pub fn draw_panel(
    ui: &mut egui::Ui,
    clip: &mut MidiClip,
    time_sig_num: u32,
    ghost_clips: &[GhostClip],
    playhead_beat: Option<f32>,
    automation_library: &[crate::automation::AutomationLibraryClip],
    note_name_overrides: &[crate::clap_host::ClapNoteNameEntry],
    // The same persistent Snap toggle as the main timeline, by mutable
    // reference so the toolbar button flips the shared state.
    snap_enabled: &mut bool,
    is_note_active: impl Fn(u8) -> bool,
    mut preview_note_on: impl FnMut(u8, u8),
    mut preview_note_off: impl FnMut(u8),
) -> PanelResult {
    let mut result = PanelResult::default();
    let preview_id = ui.id().with("piano_roll_note_preview");
    let now = ui.input(|i| i.time);
    let mut sounding: Vec<u8> = ui
        .memory(|m| m.data.get_temp::<Vec<u8>>(preview_id))
        .unwrap_or_default();
    let mut release_at: f64 = ui
        .memory(|m| m.data.get_temp::<f64>(preview_id.with("release")))
        .unwrap_or(0.0);
    if !sounding.is_empty() && now >= release_at {
        for p in sounding.drain(..) {
            preview_note_off(p);
        }
    }
    draw_toolbar(ui, clip, snap_enabled, &mut result);
    let beats_per_bar_f = time_sig_num.max(1) as f32;
    handle_edit_shortcuts(
        ui,
        clip,
        beats_per_bar_f,
        now,
        &mut sounding,
        &mut release_at,
        &mut preview_note_on,
        &mut preview_note_off,
    );
    let MidiClip {
        notes,
        default_length,
        default_velocity,
        grid_division,
        needs_scroll_reset,
        visible_bars,
        last_grid_width_px,
        scroll_beats,
        history,
        next_note_id,
        selected_notes,
        show_ghost_notes,
        loop_point,
        automation_lanes,
        active_automation_target,
        ..
    } = clip;

    // This clip's own extent, rounded up to a bar, plus overscroll room.
    let last_end = notes
        .iter()
        .map(|n| n.start_beat + n.length_beats)
        .fold(0.0f32, f32::max);
    let content_bars = (last_end / beats_per_bar_f).ceil().max(1.0);
    let total_bars = content_bars + OVERSCROLL_BARS;
    // Captured once so the note grid (inside the scroll area) and the
    // velocity lane (outside) agree on the horizontal span.
    let content_width = ui.available_width();

    // Velocity only ever needs a compact bar-chart strip; a clip-bound
    // automation curve gets the taller `AUTOMATION_LANE_HEIGHT` instead,
    // borrowing from the note grid's own share of the window (see that
    // constant's own doc comment).
    let lane_height = if active_automation_target.is_some() {
        AUTOMATION_LANE_HEIGHT
    } else {
        VELOCITY_LANE_HEIGHT
    };
    let mut scroll_area = egui::ScrollArea::vertical()
        .id_salt("piano_roll_scroll")
        .max_height(ui.available_height() - lane_height - 34.0);
    if *needs_scroll_reset {
        // Center the initial view on the first notes, or G4 for an empty clip.
        let center_note = notes
            .iter()
            .map(|n| n.start_beat)
            .fold(None, |min: Option<f32>, s| {
                Some(min.map_or(s, |m| m.min(s)))
            })
            .map(|min_start| {
                let first: Vec<u8> = notes
                    .iter()
                    .filter(|n| (n.start_beat - min_start).abs() < 1e-3)
                    .map(|n| n.note)
                    .collect();
                (first.iter().map(|&n| n as u32).sum::<u32>() / first.len().max(1) as u32) as u8
            })
            .unwrap_or(67);
        let viewport_h = ui.available_height();
        let default_offset =
            ((HIGH_NOTE as i32 - center_note as i32) as f32 * ROW_H - viewport_h / 2.0).max(0.0);
        scroll_area = scroll_area.vertical_scroll_offset(default_offset);
        *needs_scroll_reset = false;
    }

    // A window resize must reveal more/less of the timeline at the same
    // zoom, not restretch the current view across the new width — see
    // `preserve_zoom_across_resize`'s own doc comment.
    preserve_zoom_across_resize(visible_bars, last_grid_width_px, content_width);

    // Shared across both the note grid and the velocity lane so their
    // beat-to-x mapping is always identical.
    let total_beats_val = total_bars * beats_per_bar_f;
    let visible_beats_val = *visible_bars * beats_per_bar_f;
    *scroll_beats = (*scroll_beats).clamp(0.0, (total_beats_val - visible_beats_val).max(0.0));
    let view = TimelineView::new(*visible_bars, *scroll_beats, beats_per_bar_f);
    let beats_per_bar = time_sig_num.max(1);
    let total_lines = total_bars.ceil() as u32 * beats_per_bar;

    let ruler_grid_rect = draw_loop_ruler(ui, content_width, view, loop_point, *grid_division);
    let loop_color = crate::theme::palette().loop_point;

    // Ctrl+scroll zooms, middle-drag pans, as on the track lanes. Called
    // before `scroll_area.show`, which consumes scroll input for vertical
    // scrolling; from inside it a Ctrl+scroll silently panned instead.
    // The area spans the whole note-grid region.
    let note_area_rect = egui::Rect::from_min_max(
        ruler_grid_rect.min,
        egui::pos2(ruler_grid_rect.right(), ui.max_rect().bottom()),
    );
    apply_timeline_zoom(
        ui.ctx(),
        note_area_rect,
        total_bars,
        beats_per_bar_f,
        0.5,
        visible_bars,
        scroll_beats,
    );
    apply_timeline_pan(
        ui.ctx(),
        note_area_rect,
        total_bars,
        beats_per_bar_f,
        *visible_bars,
        scroll_beats,
    );
    // `apply_timeline_pan` moves only the time axis; nudge the scroll
    // area's offset too so a middle-drag pans both axes.
    let hovering_note_area = ui
        .ctx()
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|pos| note_area_rect.contains(pos));
    if hovering_note_area
        && ui
            .ctx()
            .input(|i| i.pointer.button_down(egui::PointerButton::Middle))
    {
        let delta_y = ui.ctx().input(|i| i.pointer.delta().y);
        if delta_y != 0.0 {
            // `ScrollArea::id_salt(salt)` stores `Id::new(salt)`, then
            // internally computes its persisted state's own id as
            // `ui.make_persistent_id(that_Id)` -- a *double* hash of the
            // original salt string. Passing the bare `&str` straight to
            // `make_persistent_id` here (as an earlier version of this
            // code did) hashes it only once, landing on a completely
            // different id that nothing else ever reads or writes: a
            // silent no-op that looked like "vertical middle-drag pan
            // isn't implemented" but was really this mismatch. `Id::new`
            // first replicates the exact same two-step hash.
            let scroll_id = ui.make_persistent_id(egui::Id::new("piano_roll_scroll"));
            if let Some(mut state) = egui::scroll_area::State::load(ui.ctx(), scroll_id) {
                state.offset.y = (state.offset.y - delta_y).max(0.0);
                state.store(ui.ctx(), scroll_id);
            }
        }
    }

    scroll_area.show(ui, |ui| {
        draw_note_grid(
            ui,
            NoteGridCtx {
                notes: &mut *notes,
                selected_notes: &mut *selected_notes,
                history: &mut *history,
                default_length: &mut *default_length,
                default_velocity: &mut *default_velocity,
                grid_division: &mut *grid_division,
                next_note_id: &mut *next_note_id,
                show_ghost_notes: &mut *show_ghost_notes,
                loop_point: &mut *loop_point,
                snap_enabled: &mut *snap_enabled,
                content_width,
                view,
                total_lines,
                beats_per_bar,
                loop_color,
                ghost_clips,
                playhead_beat,
                note_name_overrides,
                is_note_active: &is_note_active,
                preview_note_on: &mut preview_note_on,
                preview_note_off: &mut preview_note_off,
                now,
                sounding: &mut sounding,
                release_at: &mut release_at,
            },
        )
    });

    draw_lower_lane(
        ui,
        LowerLaneCtx {
            notes: &mut *notes,
            selected_notes: &mut *selected_notes,
            history: &mut *history,
            default_velocity: &mut *default_velocity,
            grid_division: &mut *grid_division,
            snap_enabled: &mut *snap_enabled,
            automation_lanes: &mut *automation_lanes,
            active_automation_target: &mut *active_automation_target,
            automation_library,
            result: &mut result,
            content_width,
            lane_height,
            view,
            total_lines,
            beats_per_bar,
        },
    );

    ui.memory_mut(|m| {
        m.data.insert_temp(preview_id, sounding);
        m.data.insert_temp(preview_id.with("release"), release_at);
    });

    // A draggable indicator of where the view sits in the clip, offset
    // past the key column.
    const PIANO_ROLL_SCROLLBAR_HEIGHT: f32 = 10.0;
    let (scrollbar_row_rect, _) = ui.allocate_exact_size(
        egui::vec2(content_width, PIANO_ROLL_SCROLLBAR_HEIGHT),
        egui::Sense::hover(),
    );
    let scrollbar_rect = egui::Rect::from_min_max(
        egui::pos2(
            scrollbar_row_rect.left() + KEY_COL_WIDTH,
            scrollbar_row_rect.top(),
        ),
        scrollbar_row_rect.max,
    );
    draw_horizontal_scrollbar(
        ui,
        scrollbar_rect,
        total_bars,
        beats_per_bar_f,
        *visible_bars,
        scroll_beats,
    );

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: u64, note: u8, start: f32, len: f32) -> MidiNote {
        MidiNote {
            id,
            note,
            start_beat: start,
            length_beats: len,
            velocity: 100,
        }
    }

    #[test]
    fn pitch_shift_moves_only_the_selection_and_reports_sorted_unique_pitches() {
        let mut notes = vec![
            note(1, 60, 0.0, 1.0),
            note(2, 64, 0.0, 1.0),
            note(3, 60, 1.0, 1.0),
        ];
        let selected: HashSet<u64> = [1, 3].into_iter().collect();
        assert!(selection_fits_pitch_shift(&notes, &selected, 12));
        let pitches = shift_selected_pitches(&mut notes, &selected, 12);
        assert_eq!(
            pitches,
            vec![72],
            "two notes landing on one pitch report it once"
        );
        assert_eq!(
            notes.iter().map(|n| n.note).collect::<Vec<_>>(),
            vec![72, 64, 72]
        );
    }

    #[test]
    fn pitch_shift_past_the_keyboard_or_with_nothing_selected_does_not_fit() {
        let notes = vec![note(1, HIGH_NOTE, 0.0, 1.0), note(2, 60, 0.0, 1.0)];
        let top: HashSet<u64> = [1].into_iter().collect();
        assert!(!selection_fits_pitch_shift(&notes, &top, 1));
        assert!(selection_fits_pitch_shift(&notes, &top, -12));
        assert!(!selection_fits_pitch_shift(&notes, &HashSet::new(), 1));
    }

    /// The actual bug: two overlapping notes (e.g. a chord, sharing
    /// close to the same x in the velocity lane) drew in plain list
    /// order, so a selected note's own bar/outline could land underneath
    /// a later, unselected one. Every selected note must sort after
    /// every unselected one, and a stable sort must never reorder within
    /// either group.
    #[test]
    fn notes_selected_last_moves_only_the_selected_ones_to_the_end() {
        let notes = vec![
            note(1, 60, 0.0, 1.0),
            note(2, 64, 0.0, 1.0),
            note(3, 67, 0.0, 1.0),
            note(4, 72, 0.0, 1.0),
        ];
        let selected: HashSet<u64> = [2, 4].into_iter().collect();
        let ordered = notes_selected_last(&notes, &selected);
        let ids: Vec<u64> = ordered.iter().map(|n| n.id).collect();
        assert_eq!(
            ids,
            vec![1, 3, 2, 4],
            "unselected notes (1, 3) keep their relative order, then selected notes (2, 4) keep theirs, drawn last"
        );
    }

    #[test]
    fn notes_selected_last_is_a_no_op_ordering_with_no_selection() {
        let notes = vec![note(1, 60, 0.0, 1.0), note(2, 64, 0.0, 1.0)];
        let ordered = notes_selected_last(&notes, &HashSet::new());
        let ids: Vec<u64> = ordered.iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![1, 2]);
    }

    /// Regression test for a real, reported bug and its fix: with no
    /// selection, hovering a bar just nudges whichever note(s) sit at
    /// that beat.
    #[test]
    fn scroll_with_no_selection_targets_only_the_hovered_notes() {
        let notes = vec![
            note(1, 60, 0.0, 1.0), // beats [0, 1)
            note(2, 64, 2.0, 1.0), // beats [2, 3)
        ];
        let targets = velocity_scroll_targets(&notes, &HashSet::new(), 0.5);
        assert_eq!(targets, vec![1]);
        let targets_empty_space = velocity_scroll_targets(&notes, &HashSet::new(), 1.5);
        assert!(targets_empty_space.is_empty());
    }

    /// With a selection active, hovering a *selected* note's own bar
    /// must move the whole selection together, not just the hovered one.
    #[test]
    fn scroll_over_a_selected_notes_bar_targets_the_whole_selection() {
        let notes = vec![
            note(1, 60, 0.0, 1.0),
            note(2, 64, 2.0, 1.0),
            note(3, 67, 4.0, 1.0),
        ];
        let selected: HashSet<u64> = [1, 3].into_iter().collect();
        // Hovering note 1's own bar (selected) -> the whole selection.
        let mut targets = velocity_scroll_targets(&notes, &selected, 0.5);
        targets.sort_unstable();
        assert_eq!(targets, vec![1, 3]);
    }

    /// With a selection active, hovering a bar that isn't part of it
    /// must do nothing at all -- not nudge the unselected note under the
    /// pointer, and not nudge the selection either.
    #[test]
    fn scroll_over_an_unselected_notes_bar_does_nothing_while_a_selection_is_active() {
        let notes = vec![
            note(1, 60, 0.0, 1.0),
            note(2, 64, 2.0, 1.0), // not selected
        ];
        let selected: HashSet<u64> = [1].into_iter().collect();
        let targets = velocity_scroll_targets(&notes, &selected, 2.5);
        assert!(
            targets.is_empty(),
            "hovering an unselected note's bar while a selection is active must be a no-op"
        );
    }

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

    // resize_note_left_result: the pure arithmetic.

    #[test]
    fn resize_left_moves_start_later_and_shrinks_length_keeping_the_end_fixed() {
        let (new_start, new_length) = resize_note_left_result(2.0, 4.0, 1.0, 2, true);
        assert_eq!(new_start, 3.0, "dragging right should move the start later");
        assert_eq!(
            new_length, 3.0,
            "the end (2.0 + 4.0 = 6.0) must stay put: length shrinks by exactly the start's delta"
        );
    }

    #[test]
    fn resize_left_dragging_left_extends_the_note_earlier() {
        let (new_start, new_length) = resize_note_left_result(2.0, 4.0, -1.0, 2, true);
        assert_eq!(new_start, 1.0);
        assert_eq!(new_length, 5.0);
    }

    #[test]
    fn resize_left_cannot_push_the_start_before_zero() {
        let (new_start, new_length) = resize_note_left_result(2.0, 4.0, -10.0, 2, true);
        assert_eq!(
            new_start, 0.0,
            "a note can't start before the clip's own beat 0"
        );
        assert_eq!(
            new_length, 6.0,
            "the end stays fixed even when the start clamps"
        );
    }

    #[test]
    fn resize_left_cannot_shrink_the_note_below_one_grid_division() {
        // 1/2-beat grid (division 2) -> minimum length 0.5 beats.
        let (new_start, new_length) = resize_note_left_result(0.0, 4.0, 100.0, 2, true);
        assert_eq!(new_length, 0.5);
        assert_eq!(new_start, 3.5);
    }

    #[test]
    fn resize_left_does_not_panic_when_orig_length_is_already_below_a_grid_division() {
        // `clamp` with max below min panics; a note has no ceiling on the
        // grow side, so just confirm no panic and a fixed end.
        let (new_start, new_length) = resize_note_left_result(2.0, 0.3, -5.0, 2, true);
        assert_eq!(
            new_start + new_length,
            2.3,
            "the end must stay fixed regardless"
        );
    }

    #[test]
    fn resize_left_ignores_snapping_when_disabled() {
        let (new_start, _) = resize_note_left_result(2.0, 4.0, 1.13, 2, false);
        assert_eq!(
            new_start, 3.13,
            "raw, unsnapped delta when snap_enabled is false (Alt held)"
        );
    }

    /// Alt while shortening must mean no grid lock all the way down: the
    /// floor used to stay at the grid division.
    #[test]
    fn resize_left_can_shrink_well_below_one_grid_division_when_snapping_is_disabled() {
        let (_, new_length) = resize_note_left_result(0.0, 4.0, 3.99, 2, false);
        assert!(new_length < 0.02, "expected Alt-held resize to shrink far below the 0.5-beat grid floor, got length {new_length}");
        assert!(
            new_length >= MIN_NOTE_LENGTH_BEATS_UNSNAPPED,
            "must never shrink below the absolute floor, got {new_length}"
        );
    }

    // resize_selection_result: one edge drag resizes every selected note,
    // clamped by the shortest.

    #[test]
    fn resize_selection_right_edge_shortens_every_selected_note_by_the_same_amount() {
        // The anchor shortened by 1.0 shortens the other note by 1.0.
        let notes = [(1u64, 0.0f32, 4.0f32), (2u64, 10.0, 6.0)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Right, -1.0, 1, true);
        let get = |id: u64| {
            result
                .iter()
                .find(|&&(i, _, _)| i == id)
                .map(|&(_, s, l)| (s, l))
                .unwrap()
        };
        assert_eq!(
            get(1),
            (0.0, 3.0),
            "the anchor itself shortens by the dragged amount"
        );
        assert_eq!(
            get(2),
            (10.0, 5.0),
            "the other selected note shortens by the same amount, start untouched"
        );
    }

    #[test]
    fn resize_selection_right_edge_clamps_the_shared_delta_to_the_shortest_notes_own_floor() {
        // The shortest note (0.5) already sits at the floor, so nothing
        // may shrink.
        let notes = [(1u64, 0.0f32, 4.0f32), (2u64, 10.0, 0.5)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Right, -3.9, 2, true);
        let get = |id: u64| {
            result
                .iter()
                .find(|&&(i, _, _)| i == id)
                .map(|&(_, _, l)| l)
                .unwrap()
        };
        assert!(
            (get(2) - 0.5).abs() < 1e-4,
            "the shortest note must not shrink below its own grid floor, got {}",
            get(2)
        );
        assert!((get(1) - 4.0).abs() < 1e-4, "the shared delta was fully clamped to zero by the shortest note, so the anchor shouldn't shrink either, got {}", get(1));
    }

    #[test]
    fn resize_selection_right_edge_lengthening_is_never_clamped() {
        // Growing has no floor.
        let notes = [(1u64, 0.0f32, 4.0f32), (2u64, 10.0, 0.5)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Right, 2.0, 1, true);
        let get = |id: u64| {
            result
                .iter()
                .find(|&&(i, _, _)| i == id)
                .map(|&(_, _, l)| l)
                .unwrap()
        };
        assert_eq!(get(1), 6.0);
        assert_eq!(get(2), 2.5);
    }

    #[test]
    fn resize_selection_left_edge_shifts_every_selected_notes_start_by_the_same_amount_keeping_each_ends_fixed(
    ) {
        let notes = [(1u64, 2.0f32, 4.0f32), (2u64, 10.0, 6.0)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Left, 1.0, 1, true);
        let get = |id: u64| {
            result
                .iter()
                .find(|&&(i, _, _)| i == id)
                .map(|&(_, s, l)| (s, l))
                .unwrap()
        };
        assert_eq!(
            get(1),
            (3.0, 3.0),
            "anchor: start moves later by 1, end (6.0) stays fixed"
        );
        assert_eq!(
            get(2),
            (11.0, 5.0),
            "other note: same 1-beat shift, its own end (16.0) stays fixed"
        );
    }

    #[test]
    fn resize_selection_left_edge_clamps_the_shared_delta_to_the_shortest_notes_own_floor() {
        let notes = [(1u64, 0.0f32, 4.0f32), (2u64, 10.0, 0.5)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Left, 3.9, 2, true);
        let get = |id: u64| {
            result
                .iter()
                .find(|&&(i, _, _)| i == id)
                .map(|&(_, _, l)| l)
                .unwrap()
        };
        assert!(
            (get(2) - 0.5).abs() < 1e-4,
            "the shortest note must not shrink below its own grid floor, got {}",
            get(2)
        );
    }

    #[test]
    fn resize_selection_a_lone_note_not_part_of_a_bigger_selection_behaves_exactly_as_before() {
        // A single note must match plain single-note resize.
        let notes = [(1u64, 0.0f32, 4.0f32)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Right, -1.0, 1, true);
        assert_eq!(result, vec![(1, 0.0, 3.0)]);
    }

    #[test]
    fn quantize_snaps_only_selected_notes() {
        let mut notes = vec![note(1, 60, 0.37, 1.0), note(2, 62, 1.4, 1.0)];
        let selected: HashSet<u64> = [1].into_iter().collect();
        quantize_notes(&mut notes, &selected, 2); // 1/2-beat grid
        assert_eq!(notes[0].start_beat, 0.5);
        assert_eq!(notes[1].start_beat, 1.4); // untouched — not selected
    }

    #[test]
    fn glue_merges_touching_same_pitch_notes_but_not_a_chord() {
        // Notes 1,2 touch at pitch 60 -> one note; note 3 is a chord
        // member at 64 and must not merge.
        let mut notes = vec![
            note(1, 60, 0.0, 1.0),
            note(2, 60, 1.0, 1.0),
            note(3, 64, 0.0, 1.0),
        ];
        let mut selected: HashSet<u64> = [1, 2, 3].into_iter().collect();
        glue_notes(&mut notes, &mut selected);
        assert_eq!(notes.len(), 2);
        let merged = notes.iter().find(|n| n.note == 60).unwrap();
        assert_eq!(merged.id, 1); // keeps the earliest note's id
        assert_eq!(merged.start_beat, 0.0);
        assert_eq!(merged.length_beats, 2.0);
        let chord = notes.iter().find(|n| n.note == 64).unwrap();
        assert_eq!(chord.length_beats, 1.0); // untouched
        assert_eq!(selected, notes.iter().map(|n| n.id).collect());
    }

    #[test]
    fn glue_leaves_non_touching_notes_of_the_same_pitch_separate() {
        let mut notes = vec![note(1, 60, 0.0, 1.0), note(2, 60, 5.0, 1.0)];
        let mut selected: HashSet<u64> = [1, 2].into_iter().collect();
        glue_notes(&mut notes, &mut selected);
        assert_eq!(notes.len(), 2);
    }

    #[test]
    fn legato_stretches_to_the_next_selected_start_and_leaves_the_last_alone() {
        let mut notes = vec![
            note(1, 60, 0.0, 0.25),
            note(2, 62, 2.0, 0.25),
            note(3, 64, 4.0, 0.25),
        ];
        let selected: HashSet<u64> = [1, 2, 3].into_iter().collect();
        legato_notes(&mut notes, &selected);
        assert_eq!(notes[0].length_beats, 2.0);
        assert_eq!(notes[1].length_beats, 2.0);
        assert_eq!(notes[2].length_beats, 0.25); // last note: nothing after it
    }

    #[test]
    fn legato_stretches_a_chord_together_to_the_same_target() {
        let mut notes = vec![
            note(1, 60, 0.0, 0.25),
            note(2, 64, 0.0, 0.25),
            note(3, 67, 2.0, 0.25),
        ];
        let selected: HashSet<u64> = [1, 2, 3].into_iter().collect();
        legato_notes(&mut notes, &selected);
        assert_eq!(notes[0].length_beats, 2.0);
        assert_eq!(notes[1].length_beats, 2.0);
    }

    #[test]
    fn chop_splits_into_exact_grid_pieces_preserving_total_length() {
        let mut notes = vec![note(1, 60, 1.0, 1.5)]; // 3 grid steps at 1/2 division
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        let mut next_id = 2;
        chop_notes(&mut notes, &mut selected, 2, &mut next_id);
        assert_eq!(notes.len(), 3);
        let mut starts: Vec<f32> = notes.iter().map(|n| n.start_beat).collect();
        starts.sort_by(f32::total_cmp);
        assert_eq!(starts, vec![1.0, 1.5, 2.0]);
        let total: f32 = notes.iter().map(|n| n.length_beats).sum();
        assert!((total - 1.5).abs() < 1e-4);
        assert_eq!(selected, notes.iter().map(|n| n.id).collect());
    }

    #[test]
    fn chop_leaves_a_note_at_or_under_one_grid_step_alone() {
        let mut notes = vec![note(1, 60, 0.0, 0.5)];
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        let mut next_id = 2;
        chop_notes(&mut notes, &mut selected, 2, &mut next_id);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, 1); // id preserved — nothing was actually split
    }

    #[test]
    fn duplicate_copies_selection_to_the_next_bar_after_it() {
        // 4/4-style bar of 4 beats; selection ends at beat 5 (a chord at
        // beats 4-5) -> next bar boundary at or after 5.0 is 8.0.
        let mut notes = vec![note(1, 60, 3.0, 1.0), note(2, 64, 4.0, 1.0)];
        let mut selected: HashSet<u64> = [1, 2].into_iter().collect();
        let mut next_id = 3;
        duplicate_notes(&mut notes, &mut selected, &mut next_id, 4.0);
        assert_eq!(notes.len(), 4);
        // offset = 8.0 (target) - 3.0 (selection start) = 5.0
        let mut new_starts: Vec<f32> = notes
            .iter()
            .filter(|n| n.id >= 3)
            .map(|n| n.start_beat)
            .collect();
        new_starts.sort_by(f32::total_cmp);
        assert_eq!(new_starts, vec![8.0, 9.0]);
        assert_eq!(selected, [3, 4].into_iter().collect());
    }

    #[test]
    fn duplicate_on_a_note_already_ending_exactly_on_a_bar_starts_right_there() {
        let mut notes = vec![note(1, 60, 0.0, 4.0)]; // ends exactly at beat 4
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        let mut next_id = 2;
        duplicate_notes(&mut notes, &mut selected, &mut next_id, 4.0);
        assert_eq!(notes[1].start_beat, 4.0);
    }

    #[test]
    fn paste_lands_one_grid_step_right_of_the_copied_notes_and_selects_only_the_pasted_copies() {
        // Originals still in `notes` (Copy doesn't remove anything) and
        // still selected, the way they'd be right after Ctrl+C.
        let mut notes = vec![note(1, 60, 2.0, 1.0), note(2, 64, 2.0, 1.0)];
        let mut selected: HashSet<u64> = [1, 2].into_iter().collect();
        let clipboard = vec![note(1, 60, 2.0, 1.0), note(2, 64, 2.0, 1.0)];
        let mut next_id = 3;
        paste_notes(&mut notes, &mut selected, &clipboard, &mut next_id, 2); // 1/2-beat grid -> 0.5-beat step
        assert_eq!(
            notes.len(),
            4,
            "the originals stay; two pasted copies are appended"
        );
        let mut pasted_starts: Vec<f32> = notes
            .iter()
            .filter(|n| n.id >= 3)
            .map(|n| n.start_beat)
            .collect();
        pasted_starts.sort_by(f32::total_cmp);
        assert_eq!(
            pasted_starts,
            vec![2.5, 2.5],
            "one grid step (0.5 beats) right of the originals' own 2.0, not on top of them"
        );
        assert_eq!(
            selected,
            [3, 4].into_iter().collect(),
            "only the pasted copies end up selected — the originals (1, 2) are deselected"
        );
    }

    #[test]
    fn paste_on_an_empty_clipboard_is_a_no_op() {
        let mut notes = vec![note(1, 60, 0.0, 1.0)];
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        let mut next_id = 2;
        paste_notes(&mut notes, &mut selected, &[], &mut next_id, 2);
        assert_eq!(notes.len(), 1);
        assert_eq!(
            selected,
            [1].into_iter().collect(),
            "an empty paste must not clear an existing selection"
        );
        assert_eq!(next_id, 2);
    }

    #[test]
    fn undo_after_paste_restores_the_selection_that_existed_before_the_paste() {
        // Undoing a Paste must restore the pre-paste selection, not leave
        // ids that no longer exist.
        let mut notes = vec![note(1, 60, 0.0, 1.0), note(2, 64, 0.0, 1.0)];
        let mut selected: HashSet<u64> = [1, 2].into_iter().collect();
        let mut history = crate::edit_history::EditHistory::new();
        let mut next_id = 3;

        push_undo(&notes, &selected, &mut history);
        let clipboard = notes.clone();
        paste_notes(&mut notes, &mut selected, &clipboard, &mut next_id, 2);
        assert_eq!(
            selected,
            [3, 4].into_iter().collect(),
            "paste selects only the fresh copies"
        );

        // What the undo button/shortcut actually does (see `draw_panel`):
        // push the current state onto redo, pop the snapshot, restore both fields from it.
        let prev = history
            .undo(UndoSnapshot {
                notes: notes.clone(),
                selected: selected.clone(),
            })
            .expect("paste pushed one undo entry");
        notes = prev.notes;
        selected = prev.selected;

        assert_eq!(
            notes,
            vec![note(1, 60, 0.0, 1.0), note(2, 64, 0.0, 1.0)],
            "the pasted notes are gone"
        );
        assert_eq!(
            selected,
            [1, 2].into_iter().collect(),
            "the original pre-paste selection is back, not the (now-vanished) pasted ids"
        );
    }

    #[test]
    fn apply_preview_only_retriggers_on_an_actual_pitch_change() {
        use std::cell::RefCell;
        let mut sounding = Vec::new();
        let on_calls = RefCell::new(Vec::new());
        let off_calls = RefCell::new(Vec::new());
        let mut on = |p: u8, _v: u8| on_calls.borrow_mut().push(p);
        let mut off = |p: u8| off_calls.borrow_mut().push(p);

        apply_preview(&[60], 100, &mut sounding, &mut on, &mut off);
        assert_eq!(*on_calls.borrow(), vec![60]);
        assert!(off_calls.borrow().is_empty());

        // Same pitch again — no retrigger.
        apply_preview(&[60], 100, &mut sounding, &mut on, &mut off);
        assert_eq!(*on_calls.borrow(), vec![60]);

        // Different pitch — releases the old one, sounds the new one.
        apply_preview(&[64], 100, &mut sounding, &mut on, &mut off);
        assert_eq!(*on_calls.borrow(), vec![60, 64]);
        assert_eq!(*off_calls.borrow(), vec![60]);

        // Empty set — releases everything, sounds nothing.
        apply_preview(&[], 100, &mut sounding, &mut on, &mut off);
        assert_eq!(*off_calls.borrow(), vec![60, 64]);
        assert!(sounding.is_empty());
    }

    /// Regression test for a real, reported bug: Ctrl+C/Ctrl+V did
    /// nothing in the piano roll. The old code checked `ctrl && i.key_
    /// pressed(egui::Key::C)` (and `X`/`V`), but egui-winit's own
    /// keyboard handler intercepts Ctrl+C/X/V at the OS-event layer and
    /// pushes `egui::Event::Copy`/`Cut`/`Paste` instead of a plain
    /// `Key::C`/`X`/`V` press, consuming the key event entirely -- so
    /// that check could never fire, on any platform. This drives
    /// `draw_panel` itself (not just the already-tested pure `paste_
    /// notes` function) through a real `ctx.run` frame with an injected
    /// `Event::Copy`, then a second frame with an injected `Event::
    /// Paste`, so a regression in the actual `ui.input()` event wiring
    /// would be caught here even if `paste_notes` itself stayed correct.
    /// The piano roll's safety net for splitting `draw_panel`: hover,
    /// click and drag across the whole window, in Velocity mode and in a
    /// clip-bound automation mode, must never panic, and must reach the
    /// note grid for real (a click on empty grid space adds a note).
    /// One click on empty grid space with a note selected both drops the
    /// selection and places a new note -- not a first click that only
    /// deselects.
    #[test]
    fn one_click_on_empty_space_deselects_and_places_a_note() {
        let ctx = egui::Context::default();
        let mut clip = MidiClip::new(1, "OneClick".to_string());
        clip.notes = vec![note(90, 60, 0.0, 1.0)];
        clip.selected_notes = [90u64].into_iter().collect();
        let mut snap_enabled = true;
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>, clip: &mut MidiClip| {
            time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_panel(
                        ui,
                        clip,
                        4,
                        &[],
                        None,
                        &[],
                        &[],
                        &mut snap_enabled,
                        |_note: u8| false,
                        |_pitch: u8, _vel: u8| {},
                        |_pitch: u8| {},
                    );
                });
            });
        };
        let button = |pressed, pos| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(Vec::new(), &mut clip);
        // Far right of the grid: well past the one short note at beat 0.
        let pos = egui::pos2(800.0, 200.0);
        frame(
            vec![egui::Event::PointerMoved(pos), button(true, pos)],
            &mut clip,
        );
        frame(vec![button(false, pos)], &mut clip);
        assert_eq!(clip.notes.len(), 2, "the click must place a note");
        assert!(clip.selected_notes.is_empty(), "and drop the old selection");
    }

    #[test]
    fn hover_click_and_drag_sweep_survives_both_lower_lane_modes() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        for target in [None, Some(MidiAutomationTarget::ModWheel)] {
            let ctx = egui::Context::default();
            let mut clip = MidiClip::new(1, "Sweep".to_string());
            clip.notes = vec![note(90, 60, 0.0, 1.0), note(91, 64, 1.0, 2.0)];
            clip.active_automation_target = target;
            let mut snap_enabled = true;
            let mut frame = |events: Vec<egui::Event>, clip: &mut MidiClip| {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        draw_panel(
                            ui,
                            clip,
                            4,
                            &[],
                            Some(1.5),
                            &[],
                            &[],
                            &mut snap_enabled,
                            |_note: u8| false,
                            |_pitch: u8, _vel: u8| {},
                            |_pitch: u8| {},
                        );
                    });
                });
            };
            let button = |button, pressed, pos| egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(Vec::new(), &mut clip);
            let start_notes = clip.notes.len();
            for y in (10..690).step_by(30) {
                for x in (10..890).step_by(60) {
                    let pos = egui::pos2(x as f32, y as f32);
                    let press = egui::PointerButton::Primary;
                    // A plain click, then a short drag from the same spot.
                    frame(
                        vec![egui::Event::PointerMoved(pos), button(press, true, pos)],
                        &mut clip,
                    );
                    frame(vec![button(press, false, pos)], &mut clip);
                    frame(vec![button(press, true, pos)], &mut clip);
                    let to = pos + egui::vec2(15.0, 8.0);
                    frame(vec![egui::Event::PointerMoved(to)], &mut clip);
                    frame(vec![button(press, false, to)], &mut clip);
                }
            }
            for y in (10..690).step_by(60) {
                let from = egui::pos2(400.0, y as f32);
                let middle = egui::PointerButton::Middle;
                frame(
                    vec![egui::Event::PointerMoved(from), button(middle, true, from)],
                    &mut clip,
                );
                frame(
                    vec![egui::Event::PointerMoved(from + egui::vec2(-60.0, 30.0))],
                    &mut clip,
                );
                frame(
                    vec![button(middle, false, from + egui::vec2(-60.0, 30.0))],
                    &mut clip,
                );
            }
            assert_ne!(
                clip.notes.len(),
                start_notes,
                "{target:?}: the sweep never reached the grid"
            );
        }
    }

    #[test]
    fn ctrl_c_then_ctrl_v_copies_and_pastes_a_selected_note_through_real_input_events() {
        let ctx = egui::Context::default();
        // id 99: deliberately distinct from `MidiClip::new`'s own fresh
        // `next_note_id` (1), so the pasted copy's freshly assigned id
        // can never accidentally collide with the original's.
        let mut clip = MidiClip::new(1, "Test".to_string());
        clip.notes = vec![note(99, 60, 0.0, 1.0)];
        clip.selected_notes = [99u64].into_iter().collect();
        let mut snap_enabled = true;

        let draw = |ctx: &egui::Context, clip: &mut MidiClip, snap_enabled: &mut bool| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_panel(
                    ui,
                    clip,
                    4,
                    &[],
                    None,
                    &[],
                    &[],
                    snap_enabled,
                    |_note: u8| false,
                    |_pitch: u8, _vel: u8| {},
                    |_pitch: u8| {},
                );
            });
        };

        // Ctrl+C: egui-winit would deliver this as a bare `Event::Copy`,
        // never a `Key::C` press -- exactly what's injected here.
        let copy_input = egui::RawInput {
            events: vec![egui::Event::Copy],
            ..Default::default()
        };
        let _ = ctx.run(copy_input, |ctx| draw(ctx, &mut clip, &mut snap_enabled));

        let clipboard: Vec<MidiNote> = ctx
            .memory(|m| m.data.get_temp(egui::Id::new("piano_roll_clipboard")))
            .unwrap_or_default();
        assert_eq!(
            clipboard.len(),
            1,
            "Ctrl+C must copy the selected note into the piano roll's own clipboard"
        );
        assert_eq!(clipboard[0].id, 99);

        // Deselect, so a successful paste's selection can only have come
        // from the pasted copy, not a leftover from Copy.
        clip.selected_notes.clear();

        // Ctrl+V: egui-winit delivers this as `Event::Paste(<clipboard
        // text>)`; the payload itself is irrelevant here since this
        // editor's own clipboard lives in `ctx` memory, not the OS text
        // clipboard.
        let paste_input = egui::RawInput {
            events: vec![egui::Event::Paste(String::new())],
            ..Default::default()
        };
        let _ = ctx.run(paste_input, |ctx| draw(ctx, &mut clip, &mut snap_enabled));

        assert_eq!(
            clip.notes.len(),
            2,
            "Ctrl+V must append a pasted copy alongside the original note"
        );
        assert_eq!(
            clip.selected_notes.len(),
            1,
            "the paste must select only the newly pasted copy"
        );
        assert!(
            !clip.selected_notes.contains(&99),
            "the original note (id 99) must not end up selected by the paste"
        );
    }
}

#[cfg(test)]
mod vertical_middle_drag_scroll_id_tests {
    use eframe::egui;

    /// The actual bug behind "middle-drag pan only moves horizontally":
    /// `ScrollArea::id_salt(salt)` stores `Id::new(salt)`, then computes
    /// its own persisted state's id as `ui.make_persistent_id(that_Id)`
    /// -- a *double* hash of the original salt string. Code that instead
    /// calls `ui.make_persistent_id(salt)` directly (a single hash, what
    /// an earlier version of the vertical-nudge code did) lands on a
    /// completely different id that the real `ScrollArea` never reads or
    /// writes -- a silent no-op, not a missing feature.
    ///
    /// Proven against egui's own live behavior, not a guess at its
    /// internals: an offset stored at the *fixed* (double-hashed) id
    /// must be the exact offset a real `ScrollArea` with that same
    /// `id_salt` reports back on its next render.
    #[test]
    fn double_hashed_id_matches_a_real_scroll_areas_own_persisted_state() {
        let ctx = egui::Context::default();

        // Sanity check: the two candidate computations must actually
        // differ, or this test would prove nothing either way.
        let mut buggy_single_hash_id = None;
        let mut fixed_double_hash_id = None;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                buggy_single_hash_id = Some(ui.make_persistent_id("piano_roll_scroll"));
                fixed_double_hash_id =
                    Some(ui.make_persistent_id(egui::Id::new("piano_roll_scroll")));
            });
        });
        assert_ne!(buggy_single_hash_id, fixed_double_hash_id);

        // Prime it: a real ScrollArea must render at least once before
        // anything exists under its id to load -- exactly the ordering
        // the real piano roll already guarantees (its ScrollArea has
        // rendered many times by the time a user middle-drags it), but
        // the injection frame below needs it spelled out, or `State::
        // load` returns `None` and silently skips the injection.
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("piano_roll_scroll")
                    .max_height(50.0)
                    .show(ui, |ui| {
                        ui.allocate_space(egui::vec2(10.0, 500.0));
                    });
            });
        });

        // Inject a known offset at the fixed id (exactly what the
        // vertical-nudge code does), on its own frame.
        let injected = 123.0_f32;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let id = ui.make_persistent_id(egui::Id::new("piano_roll_scroll"));
                if let Some(mut state) = egui::scroll_area::State::load(ui.ctx(), id) {
                    state.offset.y = injected;
                    state.store(ui.ctx(), id);
                }
            });
        });

        // A real ScrollArea with the same `id_salt`, rendered fresh,
        // must report exactly that offset back.
        let mut observed_offset = None;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let output = egui::ScrollArea::vertical()
                    .id_salt("piano_roll_scroll")
                    .max_height(50.0)
                    .show(ui, |ui| {
                        ui.allocate_space(egui::vec2(10.0, 500.0));
                    });
                observed_offset = Some(output.state.offset.y);
            });
        });
        assert_eq!(
            observed_offset,
            Some(injected),
            "an offset stored at the fixed (double-hashed) id must be the one the real ScrollArea actually reads"
        );
    }
}
