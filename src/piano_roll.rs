use std::collections::HashSet;

use eframe::egui;

use crate::ui::{
    apply_timeline_pan, apply_timeline_zoom, draw_horizontal_scrollbar, draw_playhead,
    grid_division_combo, TimelineView, OVERSCROLL_BARS,
};

/// One note within a `MidiClip`, in beats *relative to the clip's own
/// start* — so moving the clip is just changing one number rather than
/// rewriting every note.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MidiNote {
    /// Stable identity within its clip, independent of position in the
    /// `notes` `Vec` — needed so multi-select survives notes elsewhere in
    /// the list being added/removed/reordered.
    pub id: u64,
    pub note: u8,
    pub start_beat: f32,
    pub length_beats: f32,
    /// Attack velocity, 0..=127 (standard MIDI range) — edited via the
    /// velocity lane below the note grid, played back as the note-on
    /// velocity handed to the instrument.
    pub velocity: u8,
}

/// One other library clip's notes, time-shifted into the clip currently
/// being edited's own local-beat coordinate space, so they can be drawn
/// as "ghost notes" in perfect alignment with what's actually playing at
/// the same moment on another track. See
/// `SlimphonyApp::compute_ghost_clips`.
#[derive(Clone)]
pub struct GhostClip {
    pub notes: Vec<MidiNote>,
    pub transpose_beats: f32,
}

/// A named, reusable region of MIDI notes living in the project's shared
/// MIDI library — independent of any particular track or instrument.
/// Placing it on a track's lane creates a `MidiClipInstance` (see
/// `main.rs`) that references this clip by id rather than copying its
/// notes, so the same clip can be dropped on several tracks (or several
/// times on one) and editing its notes once updates every instance.
/// Carries its own piano-roll window state (grid, zoom/pan, selection,
/// ...) so its editor remembers its own view independent of every other
/// clip's, plus its own undo/redo history — note edits in one clip never
/// interact with another clip's or with the rest of the app's undo stack.
#[derive(Clone)]
pub struct MidiClip {
    /// Stable identity independent of position in the library list — the
    /// piano-roll editor's OS window, and every instance that references
    /// this clip, are keyed off this.
    pub id: u64,
    pub name: String,
    pub notes: Vec<MidiNote>,
    pub show_piano_roll: bool,
    pub default_length: f32,
    /// Velocity given to a freshly placed note — carries over from
    /// whichever note was placed or edited last, same idea as
    /// `default_length`.
    pub default_velocity: u8,
    pub grid_division: u32,
    pub needs_scroll_reset: bool,
    pub visible_bars: f32,
    pub scroll_beats: f32,
    pub undo_stack: Vec<UndoSnapshot>,
    pub redo_stack: Vec<UndoSnapshot>,
    /// Next id to hand out to a new note — monotonically increasing, never
    /// reused even after notes are deleted, so an id is always unique for
    /// the lifetime of the clip.
    pub next_note_id: u64,
    /// Notes currently selected via box-drag or shift-click, by id — not
    /// persisted (purely transient editing state), and safe to contain
    /// stale ids (a deleted note's id just never matches anything).
    pub selected_notes: HashSet<u64>,
    /// Whether other tracks' parallel-playing clips are shown as faint
    /// reference outlines. Defaults on; the menu bar's own toggle is for
    /// users who'd rather not see them.
    pub show_ghost_notes: bool,
    /// Where the loop marker sits, in beats from the clip's own start —
    /// `0.0` (its default, leftmost position) means "no loop": a placed
    /// instance can't be stretched past the clip's own note content.
    /// Dragged right, it marks off a `[0, loop_point)` motif that a
    /// stretched instance repeats to fill however long it's been resized
    /// to on the track's lane — see
    /// `SlimphonyApp::instance_notes`/`MidiClipInstance::effective_length`.
    pub loop_point: f32,
    /// Set only by `SlimphonyApp::create_midi_clip` — if this clip is
    /// still empty the first time its piano roll closes, it's discarded
    /// outright (see `SlimphonyApp::close_piano_roll`) rather than left
    /// behind as a stray, never-used clip from what may just have been an
    /// accidental click. `false` for every other clip (loaded from a
    /// project file, cloned, etc.) — an *existing* empty clip a user
    /// opens and closes without editing should never vanish on them.
    pub discard_if_closed_empty: bool,
    /// Explicit override for which track's instrument this clip's
    /// editor plays through (note-entry "ring", Space/Ctrl+Space preview)
    /// — set via the piano roll's own instrument dropdown. `None` means
    /// "auto": whichever track places this clip first, scanning top to
    /// bottom (see `SlimphonyApp::resolved_preview_track_id`). Purely
    /// an editing convenience, not persisted with the project.
    pub preview_track_id: Option<u64>,
    /// F1 toggles this; Esc or F1 again closes it. See `SHORTCUTS`.
    pub show_shortcuts_help: bool,
    /// Backing store for the name field in the piano roll's own toolbar
    /// (`draw_panel`) — deliberately a separate copy of `name` rather than
    /// editing `name` in place, so that clearing the field to empty/
    /// whitespace can still fall back to the last real name (`name` itself
    /// stays untouched until `SlimphonyApp::rename_midi_clip` commits a
    /// new value into it, which also resyncs this field). Reset to
    /// `name`'s current value whenever the piano roll (re)opens, so a
    /// rename made elsewhere (the MIDI tab) while it was closed is picked
    /// up fresh.
    pub name_edit: String,
    /// Requests focus (and select-all) on the first frame the toolbar name
    /// field exists for a freshly created or imported clip — see
    /// `SlimphonyApp::create_midi_clip`/`import_midi_file`.
    pub name_needs_focus: bool,
    /// While `Some(deadline)`, `SlimphonyApp::draw_piano_roll_windows`
    /// keeps re-sending `ViewportCommand::Focus` to this clip's OS window
    /// every frame until `deadline` passes, instead of just once on the
    /// frame it (re)opens. A single request can silently lose the race
    /// against the window manager actually mapping the freshly created
    /// window (or, for a window that already exists, against it
    /// registering as a distinct, focusable top-level again) — sending it
    /// isn't enough by itself, so it's retried for a short window
    /// instead. Set whenever `show_piano_roll` transitions to true,
    /// whichever call site does that.
    pub focus_until: Option<f64>,
    /// Clip-bound automation lanes (plans/D.Automation.md section 4.2) —
    /// MIDI CC/pitch-bend/mod-wheel curves that travel with this clip
    /// (clip-relative, re-routed automatically with whatever instrument
    /// the clip's current track plays through) rather than being bound
    /// to a specific track/plugin parameter the way a track-bound
    /// Automation track's clips are. Each lane places instances of a
    /// clip from the *same* shared `SlimphonyApp::automation_library` a
    /// track-bound Automation track places — same curve data, same
    /// editor window, only the binding mechanism differs.
    pub automation_lanes: Vec<MidiAutomationLane>,
    /// Which lane the bottom pane currently shows in place of Velocity —
    /// `None` is Velocity, the pane's original/default mode. Selecting a
    /// target not yet present in `automation_lanes` creates an empty one
    /// on demand (see `SlimphonyApp::midi_automation_lane_mut`).
    pub active_automation_target: Option<MidiAutomationTarget>,
}

/// Which MIDI-protocol concept a clip-bound automation lane drives —
/// deliberately *not* a `ParameterId`: a MIDI clip must never point at a
/// specific track/plugin, only a MIDI concept every instrument
/// understands the same way (or harmlessly ignores, if it doesn't map
/// it) — see plans/D.Automation.md section 4.2. `ModWheel` is its own
/// variant rather than folded into `Cc(1)` purely so the picker can
/// offer it as a named, one-click option the way a synth's own mod
/// wheel is universally CC1 in practice, while `Cc` still reaches any
/// other CC number explicitly.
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

/// One clip-bound automation lane: which MIDI concept it drives, and
/// where its own placed clip(s) sit, clip-relative — see
/// `MidiClip::automation_lanes`'s own doc comment.
#[derive(Clone)]
pub(crate) struct MidiAutomationLane {
    pub target: MidiAutomationTarget,
    pub instances: Vec<crate::AutomationClipInstance>,
}

impl MidiClip {
    pub fn new(id: u64, name: String) -> Self {
        Self {
            id,
            name_edit: name.clone(),
            name,
            notes: Vec::new(),
            show_piano_roll: true,
            default_length: 1.0,
            default_velocity: 100,
            grid_division: 2, // "1/2" — same default as the track view's own grid
            needs_scroll_reset: true,
            // Opens 3x more zoomed in than the full song length — the
            // full `TIMELINE_BARS` span used to be the default, which
            // read as "too many bars" for editing a single clip's notes.
            visible_bars: crate::audio::TIMELINE_BARS as f32 / 3.0,
            scroll_beats: 0.0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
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

    /// The clip's length in beats: rounded up to the nearest whole bar
    /// containing the last note's end — the same rule its `.mid` file's
    /// own length follows — so the box on the lane always matches what
    /// got saved. At least one bar even when empty, so a freshly created
    /// clip is still visible and grabbable before any notes exist.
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

/// Every piano-roll keyboard shortcut, grouped for the F1 help window —
/// the single source of truth for both that in-app dialog and
/// `help/PianoRollShortcuts.md` (kept in sync by hand whenever this
/// changes; see that file's own header comment). Add a new shortcut here
/// *and* to that file together.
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
    // Whether this dialog was *already* open as of last frame — read
    // before this frame's own value is stored for next time. Gates the
    // click-outside check below: without it, the very click that just
    // toggled `open` true this frame (the toolbar's "⌨" button, sitting
    // well outside where the dialog is about to appear) would also read
    // as "clicked outside", closing it again in the same frame it opened
    // — every one of Esc/F1-again/click-outside must *close* the dialog,
    // never leave it in some in-between not-quite-open state.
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
    // Also dismiss (close, not just visually hide) on a click anywhere
    // outside the window itself — but only once it's actually been open
    // for at least one prior frame; see the comment above.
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
const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];
/// Visible pitch range: C0 up through the top of standard MIDI. A true B9
/// would be note 131, past MIDI's 0..127 ceiling, so this caps at 127 (G9)
/// instead — still trims the unused sub-C0 range and the top few notes
/// nobody was using.
const LOW_NOTE: u8 = 12; // C0
const HIGH_NOTE: u8 = 127; // G9, the actual top of standard MIDI

fn is_black_key(note: u8) -> bool {
    matches!(note % 12, 1 | 3 | 6 | 8 | 10)
}

pub(crate) fn note_name(note: u8) -> String {
    let octave = (note as i32 / 12) - 1;
    format!("{}{octave}", NOTE_NAMES[note as usize % 12])
}

/// The `clap.note-name` entry (if any) covering `note` — the spec's own
/// `-1` on `key` means "every key", so a plugin can name one specific
/// key or a whole range with a single entry; the *first* matching entry
/// in iteration order wins (matches `ClapInstrument::note_names`' own
/// order, which is the plugin's own `get(index, ...)` order — a plugin
/// wanting a specific key to win over a wildcard is expected to list
/// the specific one first, same convention `clap.note-ports`/most CLAP
/// extensions use for "first match wins" lookups). Shared by `draw_
/// panel`'s own key-column labels and `midi::MidiManager::last_event_
/// text`'s live-activity readout, so both surfaces agree on which name
/// wins for the same note.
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

/// The shortest a note is ever allowed to shrink to with grid snap
/// *disabled* (Alt held) — small enough to read as "no grid lock" (a
/// tiny fraction of a beat at any normal tempo), never zero. Grid-snap
/// mode instead floors at one grid division, same as it always has;
/// this constant only applies to the raw/unsnapped drag path — see
/// `resize_note_left_result`/`ResizeEdge::Right`'s own handling below.
const MIN_NOTE_LENGTH_BEATS_UNSNAPPED: f32 = 1.0 / 128.0;

/// Pure resize math for shortening/lengthening a note from its *left*
/// edge — the start moves (so the note starts later when dragged
/// right), the end stays fixed, mirroring how a placed clip instance's
/// own `resize_left_result` (`ui/tracks.rs`) behaves; simplified here
/// since a raw note has no library clip/`trim_start` to carry along,
/// just its own two endpoints. Clamped so the start can't go negative
/// and the note can't shrink below one grid division while snapped, or
/// `MIN_NOTE_LENGTH_BEATS_UNSNAPPED` while Alt-held/unsnapped — see
/// that constant's own doc comment for why unsnapped mode gets a much
/// smaller floor instead of still being grid-locked at the minimum
/// end, which is what "Alt should let me drag without grid lock"
/// turned out to actually mean in practice. Returns the new
/// `(start_beat, length_beats)`. Extracted out of the drag handler
/// specifically so it's unit-testable without a live egui context/
/// pointer — see `resize_left_tests` below.
fn resize_note_left_result(
    orig_start_beat: f32,
    orig_length_beats: f32,
    delta_beats: f32,
    grid_division: u32,
    snap_enabled: bool,
) -> (f32, f32) {
    // Capped at `orig_length_beats`, not just floored at 0 — a note
    // already shorter than one grid division would otherwise hand
    // `clamp` a max below its min (0.0), which panics rather than
    // clamping. Capping keeps the low/high pair correctly ordered
    // while still shrinking as far as the note actually allows.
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

/// Multi-note resize: dragging one selected note's edge (`anchor_id`)
/// applies that *same* length change to every other note passed in
/// `notes` too (every selected note, or just the anchor alone if it
/// wasn't part of a bigger selection — decided by the caller). The
/// shared delta is resolved once from the anchor's own drag (so the
/// anchor keeps snapping exactly the way a lone note's resize always
/// has), then globally clamped so the *shortest* note among `notes`
/// never shrinks below the active floor (`resize_note_left_result`'s
/// own grid-division/`MIN_NOTE_LENGTH_BEATS_UNSNAPPED` split) — a
/// longer note in the selection can never be shrunk past the point
/// the shortest one would hit that floor, even though its own length
/// alone would tolerate more. Returns every note's own new
/// `(id, start_beat, length_beats)`, in the same order as `notes`.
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
            // Positive delta lengthens (no floor concern); negative
            // shortens, clamped so the shortest note in the selection
            // never dips below `floor`.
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
            // `resize_note_left_result`'s own start/end convention:
            // dragging right (positive delta) shrinks (start moves
            // later, end fixed) — so a positive resolved_delta here is
            // the "shrinking" direction, clamped the same way.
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

const MAX_UNDO_DEPTH: usize = 50;

/// One entry on a clip's own undo/redo stack: the note list *and* which
/// ones were selected at that point. Restoring only the notes on an undo
/// left the selection exactly as it was the instant before the undo —
/// harmless for most edits (the selected ids usually still exist, just
/// with different content), but visibly wrong after Paste specifically:
/// undoing a paste made the pasted notes disappear while leaving their
/// (now nonexistent) ids selected, instead of bringing back whatever had
/// been selected right before the paste.
#[derive(Clone)]
pub(crate) struct UndoSnapshot {
    notes: Vec<MidiNote>,
    selected: HashSet<u64>,
}

/// Snapshots `notes`/`selected_notes` onto `undo_stack` (capped) before a
/// mutation and clears `redo_stack` — a fresh edit invalidates whatever
/// redo history existed, same as any standard undo stack.
fn push_undo(
    notes: &[MidiNote],
    selected_notes: &HashSet<u64>,
    undo_stack: &mut Vec<UndoSnapshot>,
    redo_stack: &mut Vec<UndoSnapshot>,
) {
    undo_stack.push(UndoSnapshot {
        notes: notes.to_vec(),
        selected: selected_notes.clone(),
    });
    if undo_stack.len() > MAX_UNDO_DEPTH {
        undo_stack.remove(0);
    }
    redo_stack.clear();
}

/// Scrolls the piano roll's vertical view by the minimum amount needed
/// to bring `note`'s row back into the visible window, if it isn't
/// already there — a no-op otherwise. `viewport_h` is (approximately)
/// the scroll area's own visible height — `ui.available_height()`,
/// captured before it's actually built. Used after an arrow-key move
/// (semitone or octave) carries the moved note(s) off-screen.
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

/// Replaces whatever's currently "auditioning" (`sounding`) with
/// `pitches` — releasing anything no longer in the new set and sounding
/// anything newly in it — but only when the set actually changed, so a
/// steady drag doesn't retrigger every single frame. Free function
/// rather than a closure so each of `draw_panel`'s several call sites
/// only borrows `on`/`off` for its own call, not for the rest of the
/// function's scope.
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

/// Ctrl+G: within the selection, merges chains of touching/overlapping
/// notes *of the same pitch* into one — chords (different pitches at the
/// same time) are untouched, since there's no single pitch to merge them
/// into. Each merged note keeps the id/velocity of the earliest note in
/// its chain; untouched notes keep their own id.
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

/// Ctrl+L: stretches each selected note so it ends exactly where the next
/// *distinct start time within the selection* begins — notes that share a
/// start (a chord) stretch together to the same target. The
/// latest-starting note(s) in the selection have nothing after them to
/// reach, so they're left alone.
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

/// Ctrl+U: splits each selected note into grid-length pieces (a note
/// spanning 3 grid steps becomes 3 notes); the last piece absorbs
/// whatever remainder doesn't divide evenly so the total length is
/// preserved exactly. A note already at or under one grid step is left
/// alone. New pieces get fresh ids and become the new selection.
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

/// Ctrl+V: appends `clipboard` (populated by the last Copy/Cut) onto
/// `notes`, offset one grid position to the right of wherever it was
/// copied from — pasting exactly on top of the originals just looked
/// like nothing had happened — and replaces the selection with only the
/// freshly pasted notes, deselecting whatever was selected before
/// (typically the originals, if the user hadn't clicked away). A no-op
/// on an empty clipboard, matching every other selection-scoped
/// operation here that skips `push_undo` when it wouldn't change
/// anything.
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

/// Ctrl+D: copies the selection into fresh notes starting at the next bar
/// boundary at or after the selection's own end, preserving each note's
/// offset from the selection's earliest start, and selects the copies.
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
    /// Moving one or more notes together (a multi-note drag when the
    /// grabbed note was already part of a bigger selection, otherwise
    /// just that one note) — each carries its own original position so
    /// the delta can be applied uniformly regardless of how many there
    /// are. `anchor_id` is whichever note was actually grabbed to start
    /// the drag — the *only* one that "rings" while dragging a big
    /// selection (see the preview call at its use site): previewing
    /// every note in a large chord/selection at once is just noise, not
    /// useful feedback.
    Move {
        notes: Vec<(u64, f32, u8)>,
        anchor_id: u64,
    },
    /// Resizing one edge of whichever note was actually grabbed
    /// (`anchor_id`) — and, if that note was already part of a bigger
    /// selection, every other selected note's own matching edge too,
    /// all shifted by the same amount (`resize_selection_result`),
    /// same "single note if it wasn't already part of a selection,
    /// the whole selection if it was" shape `Move`'s own `notes`/
    /// `anchor_id` pair above already uses. `notes` carries each
    /// note's own `(id, orig_start_beat, orig_length_beats)` — needed
    /// per-note (not just for the anchor) since the shared delta gets
    /// globally clamped against whichever selected note is shortest.
    Resize {
        notes: Vec<(u64, f32, f32)>,
        anchor_id: u64,
        edge: ResizeEdge,
    },
}

/// Which edge of a note a `DragState::Resize` is trimming — the right
/// edge only changes `length_beats` (the note keeps its own start); the
/// left edge moves `start_beat` itself (so the note starts later when
/// dragged right) while `length_beats` shrinks to keep the *end* fixed
/// — see `resize_note_left_result`.
#[derive(Clone, Copy, PartialEq)]
enum ResizeEdge {
    Left,
    Right,
}

/// Everything `draw_panel` can't apply itself (it only ever borrows
/// `clip: &mut MidiClip`, never the whole `SlimphonyApp`) and hands back
/// to its caller instead — `name_committed` is the pre-existing one of
/// these; the three `automation_*` fields are its clip-bound-automation
/// counterpart of `ui/tracks.rs`'s own deferred `place_new_automation_at`
/// / `open_automation_editor_for` / `remove_automation_instance`.
#[derive(Default)]
pub struct PanelResult {
    pub name_committed: Option<String>,
    /// Clip-relative beat a click on empty automation-lane space landed
    /// on, while `MidiClip::active_automation_target` was `Some` — the
    /// caller creates the library clip and places it (needs id counters
    /// `draw_panel` has no access to).
    pub place_new_automation_at: Option<f32>,
    /// A placed instance's own library clip id — double-clicked, so its
    /// editor should open.
    pub open_automation_editor_for: Option<u64>,
    /// A placed instance's own id — right-clicked, so it should be
    /// removed from whichever lane it's on.
    pub remove_automation_instance: Option<u64>,
    /// The Vel pane's mode popup just switched to this target — if it
    /// has no placed instances yet, the caller should default one in
    /// automatically (start at clip-relative `0.0`, spanning the whole
    /// clip's own length rounded up to bars), rather than leaving the
    /// user to click empty lane space themselves for what's almost
    /// always going to be their very first move anyway (per the user's
    /// own spec: "the Automation Clip will default to start at t=0 on
    /// creation, and having a length of the midi (rounded up in
    /// bars)"). A no-op if that target already has one.
    pub newly_selected_automation_target: Option<MidiAutomationTarget>,
}

/// Draws the piano roll: pitch on rows (one per MIDI note, high at top),
/// time on columns (beats over the song's usual bar count), with its own
/// snap-grid resolution independent of the main window's, a velocity lane
/// underneath, and reference "ghost notes" from other tracks' clips
/// playing at the same time.
///
/// - Click empty space: add a note at the snapped position (selecting it),
///   using whatever length/velocity was last used.
/// - Click an existing note: selects just that note (clearing any other
///   selection) and makes its length the new default for the *next* note
///   placed.
/// - Shift-click a note: toggles it into/out of the current selection
///   without disturbing the rest of it.
/// - Drag empty space: box-select — every note whose *start* falls inside
///   the box gets selected (added to the existing selection if Shift is
///   held, otherwise replacing it).
/// - Drag a note's body: moves it — locked to whichever axis (time or
///   pitch) the drag first commits to. If the grabbed note is part of a
///   multi-note selection, the whole selection moves together.
/// - Drag a note's right edge: resizes it (snapped), and that becomes the
///   new default length too.
/// - Right-click a note: deletes it — or, if it's part of a multi-note
///   selection, the whole selection.
/// - The velocity lane: click/drag to set attack velocity by vertical
///   position. With nothing selected, this affects every note under the
///   pointer's time position (there can be several, stacked at different
///   pitches); with a selection active, it only ever affects selected
///   notes, so overlapping notes can be edited independently.
///
/// `preview_note_on`/`preview_note_off` let a note-entry/edit action
/// "ring" through whatever instrument the caller has resolved for this
/// clip (see `SlimphonyApp::resolved_preview_track_id`) — this module
/// stays decoupled from `Track`/`TrackHandle` by only ever calling
/// these, never reaching for audio state itself.
///
/// Returns `Some(name)` on any frame the toolbar's name field wants that
/// text committed as the clip's real name — the caller (which alone has
/// the whole MIDI library to dedupe against) should run it through
/// `SlimphonyApp::rename_midi_clip`.
#[allow(clippy::too_many_arguments)]
pub fn draw_panel(
    ui: &mut egui::Ui,
    clip: &mut MidiClip,
    time_sig_num: u32,
    ghost_clips: &[GhostClip],
    playhead_beat: Option<f32>,
    automation_library: &[crate::automation::AutomationLibraryClip],
    note_name_overrides: &[crate::clap_host::ClapNoteNameEntry],
    // The *same* persistent Snap toggle the main Tracks-pane timeline's
    // own top bar has (`SlimphonyApp::snap_enabled`) — reported
    // directly: the piano roll had no equivalent of it at all, only
    // the per-drag Alt bypass. Threaded in by mutable reference (like
    // `clip` itself) so this panel's own toolbar toggle button can
    // flip the same shared state the main timeline reads, rather than
    // keeping a second, independent piano-roll-only copy of it.
    snap_enabled: &mut bool,
    is_note_active: impl Fn(u8) -> bool,
    mut preview_note_on: impl FnMut(u8, u8),
    mut preview_note_off: impl FnMut(u8),
) -> PanelResult {
    let MidiClip {
        notes,
        default_length,
        default_velocity,
        grid_division,
        needs_scroll_reset,
        visible_bars,
        scroll_beats,
        undo_stack,
        redo_stack,
        next_note_id,
        selected_notes,
        show_ghost_notes,
        loop_point,
        show_shortcuts_help,
        name_edit,
        name_needs_focus,
        automation_lanes,
        active_automation_target,
        ..
    } = clip;
    let mut result = PanelResult::default();

    // Ctrl+Z / Ctrl+Y (or Ctrl+Shift+Z) undo/redo note edits, scoped to
    // this clip's own history only — doesn't touch any other clip's
    // undo stack or the app-level one for track/instrument/clip moves.
    let (undo_pressed, redo_pressed) = ui.input(|i| {
        let ctrl = i.modifiers.command;
        (
            ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
            (ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z))
                || (ctrl && i.key_pressed(egui::Key::Y)),
        )
    });
    if undo_pressed {
        if let Some(prev) = undo_stack.pop() {
            redo_stack.push(UndoSnapshot {
                notes: notes.clone(),
                selected: selected_notes.clone(),
            });
            *notes = prev.notes;
            *selected_notes = prev.selected;
        }
    } else if redo_pressed {
        if let Some(next) = redo_stack.pop() {
            undo_stack.push(UndoSnapshot {
                notes: notes.clone(),
                selected: selected_notes.clone(),
            });
            *notes = next.notes;
            *selected_notes = next.selected;
        }
    }

    // A short, timed-release "audition" for whatever pitches an edit just
    // touched — retriggered (old pitches released, new ones sounded) only
    // when the set of pitches actually changes, so a steady drag doesn't
    // spam note-on every single frame. Cleared automatically after
    // `PREVIEW_HOLD_SECS`, or immediately once a move drag lets go.
    const PREVIEW_HOLD_SECS: f64 = 0.35;
    // A keyboard move has no single "grabbed" note the way a mouse drag
    // does (see `DragState::Move::anchor_id`), but previewing an entire
    // big selection at once is still just noise — cap it to a handful of
    // pitches so a chord still reads as a chord without turning "select
    // all, nudge" into a wall of sound.
    const MAX_KEYBOARD_PREVIEW_NOTES: usize = 4;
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
    ui.horizontal(|ui| {
        ui.label("Name");
        let mut output = egui::TextEdit::singleline(name_edit).desired_width(160.0).show(ui);
        if *name_needs_focus {
            output.response.request_focus();
            let end = name_edit.chars().count();
            output.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end))));
            output.state.store(ui.ctx(), output.response.id);
            *name_needs_focus = false;
        }
        // Live-commits on every edit, not just Enter/focus-loss — the
        // caller's `rename_midi_clip` dedupes (and, on empty/whitespace,
        // falls back to the clip's last real name) every time, so typing
        // a passing collision with another clip's name just gets silently
        // suffixed rather than blocked.
        if output.response.changed() {
            result.name_committed = Some(name_edit.clone());
        }
        ui.separator();
        if ui.button("⌨").on_hover_text("Keyboard shortcuts (F1)").clicked() {
            *show_shortcuts_help = !*show_shortcuts_help;
        }
        ui.separator();
        ui.label("Grid");
        grid_division_combo(ui, "piano_roll_grid", None, grid_division);
        ui.toggle_value(snap_enabled, "Snap").on_hover_text("Snap note edits to the grid (same toggle as the main timeline's own Snap button) — Alt bypasses it for the duration of a single drag either way");
        ui.add_enabled_ui(!undo_stack.is_empty(), |ui| {
            if ui.button("↶").on_hover_text("Undo (Ctrl+Z)").clicked() {
                if let Some(prev) = undo_stack.pop() {
                    redo_stack.push(UndoSnapshot { notes: notes.clone(), selected: selected_notes.clone() });
                    *notes = prev.notes;
                    *selected_notes = prev.selected;
                }
            }
        });
        ui.add_enabled_ui(!redo_stack.is_empty(), |ui| {
            if ui.button("↷").on_hover_text("Redo (Ctrl+Y)").clicked() {
                if let Some(next) = redo_stack.pop() {
                    undo_stack.push(UndoSnapshot { notes: notes.clone(), selected: selected_notes.clone() });
                    *notes = next.notes;
                    *selected_notes = next.selected;
                }
            }
        });
        ui.separator();
        ui.toggle_value(show_ghost_notes, "👻 Ghost notes")
            .on_hover_text("Show other tracks' MIDI clips that play at the same time, for reference");
    });
    ui.separator();

    if ui.input(|i| i.key_pressed(egui::Key::F1)) {
        *show_shortcuts_help = !*show_shortcuts_help;
    }
    draw_shortcuts_help(ui.ctx(), show_shortcuts_help);

    let beats_per_bar_f = time_sig_num.max(1) as f32;

    // The rest of the shortcut table (F1/Ctrl+Z/Y and Alt+V's toggle are
    // handled above/via the toolbar already). None of these touch text
    // input, and this window has no text field of its own to steal focus
    // from, so — same as the undo/redo check above — there's no
    // `wants_keyboard_input()` guard needed here.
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
        (
            ctrl && i.key_pressed(egui::Key::A),
            ctrl && i.key_pressed(egui::Key::C),
            ctrl && i.key_pressed(egui::Key::X),
            ctrl && i.key_pressed(egui::Key::V),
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
        push_undo(notes, selected_notes, undo_stack, redo_stack);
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
            push_undo(notes, selected_notes, undo_stack, redo_stack);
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
            push_undo(notes, selected_notes, undo_stack, redo_stack);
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
        push_undo(notes, selected_notes, undo_stack, redo_stack);
        duplicate_notes(notes, selected_notes, next_note_id, beats_per_bar_f);
    }
    if quantize_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, undo_stack, redo_stack);
        quantize_notes(notes, selected_notes, *grid_division);
    }
    if glue_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, undo_stack, redo_stack);
        glue_notes(notes, selected_notes);
    }
    if legato_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, undo_stack, redo_stack);
        legato_notes(notes, selected_notes);
    }
    if chop_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, undo_stack, redo_stack);
        chop_notes(notes, selected_notes, *grid_division, next_note_id);
    }

    // Arrow-key nudges: whole-selection, all-or-nothing (a move that
    // would push any single selected note out of range/off the left edge
    // is skipped entirely rather than partially applied) — see the
    // shortcut table's own wording. Each one also rings the moved
    // pitch(es) through the resolved instrument, same as a mouse drag.
    // Both blocks below, after moving, scroll the view by the minimum
    // amount needed to keep the moved selection's leading edge (in the
    // direction of the move) visible — not a fixed jump, just "follow it
    // if it would otherwise go off-screen". `ui.available_height()` here
    // approximates the scroll area's own eventual viewport height (it
    // isn't built yet at this point).
    let viewport_h = ui.available_height();
    if (up_pressed || down_pressed) && !selected_notes.is_empty() {
        let delta: i32 = if up_pressed { 1 } else { -1 };
        let fits = notes
            .iter()
            .filter(|n| selected_notes.contains(&n.id))
            .all(|n| {
                let moved = n.note as i32 + delta;
                moved >= LOW_NOTE as i32 && moved <= HIGH_NOTE as i32
            });
        if fits {
            push_undo(notes, selected_notes, undo_stack, redo_stack);
            let mut pitches = Vec::new();
            for n in notes.iter_mut() {
                if selected_notes.contains(&n.id) {
                    n.note = (n.note as i32 + delta) as u8;
                    pitches.push(n.note);
                }
            }
            pitches.sort_unstable();
            pitches.dedup();
            if let Some(&edge) = if up_pressed {
                pitches.last()
            } else {
                pitches.first()
            } {
                scroll_to_reveal(ui, edge, viewport_h);
            }
            pitches.truncate(MAX_KEYBOARD_PREVIEW_NOTES);
            apply_preview(
                &pitches,
                *default_velocity,
                &mut sounding,
                &mut preview_note_on,
                &mut preview_note_off,
            );
            release_at = now + PREVIEW_HOLD_SECS;
        }
    }
    if (octave_up || octave_down) && !selected_notes.is_empty() {
        let delta: i32 = if octave_up { 12 } else { -12 };
        let fits = notes
            .iter()
            .filter(|n| selected_notes.contains(&n.id))
            .all(|n| {
                let moved = n.note as i32 + delta;
                moved >= LOW_NOTE as i32 && moved <= HIGH_NOTE as i32
            });
        if fits {
            push_undo(notes, selected_notes, undo_stack, redo_stack);
            let mut pitches = Vec::new();
            for n in notes.iter_mut() {
                if selected_notes.contains(&n.id) {
                    n.note = (n.note as i32 + delta) as u8;
                    pitches.push(n.note);
                }
            }
            pitches.sort_unstable();
            pitches.dedup();
            if let Some(&edge) = if octave_up {
                pitches.last()
            } else {
                pitches.first()
            } {
                scroll_to_reveal(ui, edge, viewport_h);
            }
            pitches.truncate(MAX_KEYBOARD_PREVIEW_NOTES);
            apply_preview(
                &pitches,
                *default_velocity,
                &mut sounding,
                &mut preview_note_on,
                &mut preview_note_off,
            );
            release_at = now + PREVIEW_HOLD_SECS;
        }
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
            push_undo(notes, selected_notes, undo_stack, redo_stack);
            for n in notes.iter_mut() {
                if selected_notes.contains(&n.id) {
                    n.start_beat = (n.start_beat + delta_beats).max(0.0);
                }
            }
        }
    }

    // This clip's own notes, not the whole song — the furthest note
    // end, rounded up to a full bar, plus a bit of overscroll room to
    // place a note past the clip's current end (same idea as the
    // Tracks pane's own dynamic length; see `OVERSCROLL_BARS`'s doc
    // comment). No longer the old fixed `TIMELINE_BARS` span every
    // clip was capped at regardless of how long it actually was.
    let last_end = notes
        .iter()
        .map(|n| n.start_beat + n.length_beats)
        .fold(0.0f32, f32::max);
    let content_bars = (last_end / beats_per_bar_f).ceil().max(1.0);
    let total_bars = content_bars + OVERSCROLL_BARS;
    // Captured once so the note grid (inside the vertical scroll area) and
    // the velocity lane (outside it, below) always agree on exactly the
    // same horizontal span — a scrollbar appearing/disappearing between
    // the two would otherwise throw their beat-to-x mapping out of sync.
    let content_width = ui.available_width();

    let mut scroll_area = egui::ScrollArea::vertical()
        .id_salt("piano_roll_scroll")
        .max_height(ui.available_height() - VELOCITY_LANE_HEIGHT - 34.0);
    if *needs_scroll_reset {
        // Center the initial view around the clip's own first notes (the
        // earliest `start_beat`, averaged if there's a chord) so opening
        // an already-written clip immediately shows what's actually in
        // it — falling back to G4 (67 — "C4 = middle C = 60" per this
        // module's own `note_name` convention) only when there's nothing
        // to center on yet (a freshly created, empty clip).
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

    // Shared across both the note grid and the velocity lane so their
    // beat-to-x mapping is always identical.
    let total_beats_val = total_bars * beats_per_bar_f;
    let visible_beats_val = *visible_bars * beats_per_bar_f;
    *scroll_beats = (*scroll_beats).clamp(0.0, (total_beats_val - visible_beats_val).max(0.0));
    let view = TimelineView::new(*visible_bars, *scroll_beats, beats_per_bar_f);
    let beats_per_bar = time_sig_num.max(1);
    let total_lines = total_bars.ceil() as u32 * beats_per_bar;

    // The loop-point marker's draggable handle lives in its own small
    // fixed strip above the (vertically scrolling) note grid, not inside
    // it — anchoring it to the scroll content's own top edge would put it
    // off-screen the moment the view scrolls away from the very highest
    // pitch, which is not where this ever opens by default (it centers
    // on the clip's own first note, or G4 if empty — see the scroll-reset
    // block above). The vertical bar itself is still drawn the full
    // height of the note grid, further down, so it reads as one
    // continuous marker.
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
        // Pinned to the ruler's own visible edge once the loop point's
        // real position scrolls out of view, rather than just vanishing
        // — the user's own report: scrolling right hid the tool
        // entirely, with no way to see or grab it again short of
        // scrolling back. Dragging from the pinned position still
        // computes the new beat from wherever the pointer actually is
        // (below), so grabbing it here and dragging into view works
        // exactly like grabbing it in place already did.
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
        if loop_response.dragged() {
            if let Some(pos) = loop_response.interact_pointer_pos() {
                *loop_point = snap(view.x_to_beat(ruler_grid_rect, pos.x), *grid_division).max(0.0);
            }
        }
        let handle_color = if loop_response.dragged() || loop_response.hovered() {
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
        // A small triangle nudged onto the pinned circle, pointing back
        // toward where the loop point actually is — otherwise a pinned
        // handle reads the same whether it's one beat off-screen or a
        // hundred, with no hint which way (or how far) to scroll.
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
        // "loop point" label — only once it's actually been moved off
        // its default (t=0, meaning "no loop"); at 0 the hover text above
        // already explains it, and a permanent label there would just be
        // clutter for a clip that isn't using the feature. Skipped while
        // pinned off-screen too — with the handle clamped to the ruler's
        // edge, the label would sit right on top of the note grid rather
        // than trailing off past it.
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

    // Ctrl+scroll zooms the timeline (around the beat under the cursor),
    // middle-drag pans it — same behavior as the track view's lanes.
    // Deliberately called *before* `scroll_area.show` (which internally
    // consumes scroll-wheel input for its own vertical scrolling as part
    // of setting itself up) rather than inside its content closure —
    // from in there, a Ctrl+scroll could already have been claimed for a
    // plain vertical scroll before this ever got a chance to zero out
    // the raw delta (`apply_timeline_zoom`'s own doc comment), which is
    // exactly what made Ctrl+scroll silently just pan the view instead
    // of zooming until something else (unrelated) happened to change the
    // frame's timing. The area used here spans the whole note-grid
    // region (ruler down through wherever the scroll area/velocity lane
    // end up), not just the ruler strip itself.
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
    // `apply_timeline_pan` only ever moves `scroll_beats` (the time axis)
    // — right, for the track lanes it's shared with, which have no
    // vertical scroll at all, but the piano roll's note grid very much
    // does (pitch). Nudge that scroll area's own stored offset directly
    // (same technique as Ctrl+Up/Down's octave nudge below) so a
    // middle-drag pans both axes at once here, not just time.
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
            let scroll_id = ui.make_persistent_id("piano_roll_scroll");
            if let Some(mut state) = egui::scroll_area::State::load(ui.ctx(), scroll_id) {
                state.offset.y = (state.offset.y - delta_y).max(0.0);
                state.store(ui.ctx(), scroll_id);
            }
        }
    }

    scroll_area.show(ui, |ui| {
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

        // Row backgrounds. The keys column gets real piano-key coloring
        // (bright white keys, dark black keys) so it visually reads as a
        // keyboard distinct from the note-editing grid, which keeps the
        // app's own subtler dark-theme row shading.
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
            // A thin separator under every key — without it, adjacent
            // white keys (the common case) read as one solid unbroken
            // column with no visible boundary between them. A mid-gray,
            // not black, so it doesn't visually fuse with (and appear to
            // widen) a black key sitting right below it.
            painter.line_segment(
                [
                    egui::pos2(key_rect.left(), key_rect.bottom()),
                    egui::pos2(key_rect.right(), key_rect.bottom()),
                ],
                egui::Stroke::new(1.0_f32, egui::Color32::from_gray(140)),
            );
            // A `clap.note-name` entry (e.g. a drum kit's "Kick"/"Snare"
            // labels) takes over this row's own label — drawn on *every*
            // named row, not just octave boundaries, since that's the
            // whole point of a plugin providing one: skip the raw pitch
            // entirely for a key that means something more specific.
            // `key == -1` is the spec's own "every key" wildcard;
            // `port`/`channel` are ignored — this host has no multi-
            // port/multi-channel piano-roll concept for them to
            // distinguish between.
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
                // C-note labels always sit on a white key, but an
                // override name (e.g. a Drum Kit pad name) can land on
                // any row, including a black key — pick a color that
                // stays legible against whichever background this row
                // actually has instead of assuming white.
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

        // Everything from here on is confined to the note area (right of
        // the keys column) and can legitimately fall outside it once
        // zoomed/panned, so it's drawn through a clipped painter.
        let grid_painter = painter.with_clip_rect(grid_rect);

        // Beat/bar grid lines, plus the fine snap-grid subdivisions this
        // panel's own Grid setting controls — drawn first (and fainter)
        // so the beat/bar lines on top stay the visually dominant ones,
        // same as the track view's lanes.
        if *grid_division > 1 {
            let sub_color = visuals
                .widgets
                .noninteractive
                .bg_stroke
                .color
                .gamma_multiply(0.5);
            for beat in 0..total_lines {
                for sub in 1..*grid_division {
                    let beat_frac = beat as f32 + sub as f32 / *grid_division as f32;
                    let x = view.beat_to_x(grid_rect, beat_frac);
                    grid_painter.line_segment(
                        [
                            egui::pos2(x, grid_rect.top()),
                            egui::pos2(x, grid_rect.bottom()),
                        ],
                        egui::Stroke::new(0.5_f32, sub_color),
                    );
                }
            }
        }

        for beat in 0..=total_lines {
            let x = view.beat_to_x(grid_rect, beat as f32);
            let is_bar = beat % beats_per_bar == 0;
            let color = if is_bar {
                visuals.weak_text_color()
            } else {
                visuals.widgets.noninteractive.bg_stroke.color
            };
            let width = if is_bar { 1.0_f32 } else { 0.5_f32 };
            grid_painter.line_segment(
                [
                    egui::pos2(x, grid_rect.top()),
                    egui::pos2(x, grid_rect.bottom()),
                ],
                egui::Stroke::new(width, color),
            );
        }

        let note_to_y =
            |note: u8| full_rect.top() + (HIGH_NOTE as i32 - note as i32) as f32 * ROW_H;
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
        let hit_test = |pos: egui::Pos2, notes: &[MidiNote]| {
            notes.iter().position(|n| note_rect(n).contains(pos))
        };

        // Ghost notes: drawn first (so real notes always paint over them),
        // outline-only and never hit-tested, so they read as a reference
        // hint rather than something you could accidentally click/drag.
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
        for n in notes.iter() {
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

        // The loop-point marker's vertical bar, spanning the full note
        // grid height wherever it's currently scrolled to — its draggable
        // handle lives in the fixed ruler strip above the scroll area
        // (drawn further up), so it stays reachable regardless of
        // vertical scroll position rather than being anchored to the
        // scroll content's own (possibly off-screen) top edge.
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

        // The Space-bar "preview just this clip" playhead — same visual
        // as the track lanes' own moving line (`draw_playhead`), just
        // scoped to this clip's own local-beat coordinates rather than
        // the song's.
        if let Some(beat) = playhead_beat {
            draw_playhead(&grid_painter, grid_rect, beat, view, true);
        }

        // Resize-arrow cursor whenever the pointer is near a note's left
        // or right edge — while just hovering, or for the whole duration
        // of an active resize drag (hovering alone would flicker back to
        // the default cursor once the pointer drifts off the exact edge).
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

        // `Sense::click_and_drag()` doesn't itself distinguish which
        // pointer button started the drag, so a middle-button drag
        // (reserved for panning — `apply_timeline_pan`, driven off raw
        // pointer state, not this widget's own `Response`) would
        // otherwise also register here and start a box-select. Only the
        // primary button ever starts a note move/resize/box-select.
        let primary_drag = ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary));
        if response.drag_started() && primary_drag {
            if let Some(pos) = ui.input(|i| i.pointer.press_origin()) {
                if pos.x >= grid_rect.left() {
                    if let Some(idx) = hit_test(pos, notes) {
                        let n = notes[idx];
                        let left_edge_x = view.beat_to_x(grid_rect, n.start_beat);
                        let right_edge_x = view.beat_to_x(grid_rect, n.start_beat + n.length_beats);
                        push_undo(notes, selected_notes, undo_stack, redo_stack);
                        // Right edge checked first: for a note too short
                        // to fit both 6px tolerances without overlapping,
                        // this keeps the existing (longer-standing)
                        // right-edge behavior as the tie-breaker rather
                        // than silently flipping which edge wins.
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
                            // Ctrl+drag: leave the originals exactly where
                            // they are and drag fresh copies instead — same
                            // idea as a Track lane's Ctrl+drag-duplicate on
                            // a clip instance (`ui/tracks.rs`), just with
                            // real note structs to clone here instead of a
                            // separate library/instance split. The copies
                            // become the new selection (and what actually
                            // moves) so letting go leaves them selected in
                            // their dragged spot, originals untouched.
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
            if let Some(Some(state)) = ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id))
            {
                if let (Some(press), Some(cur)) = (
                    ui.input(|i| i.pointer.press_origin()),
                    ui.input(|i| i.pointer.interact_pos()),
                ) {
                    let delta = cur - press;
                    // Alt disables grid snapping for the duration of the
                    // drag regardless of the persistent Snap toggle's own
                    // state — read fresh every frame so pressing/
                    // releasing it mid-drag toggles snapping live (see
                    // the matching comment in `ui/tracks.rs`'s own drag
                    // handling, which also covers why this app doesn't
                    // try to suppress the Linux window manager's own
                    // Alt+LMB-drag-the-window gesture).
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
                        // Leans toward a clean horizontal (time) or
                        // vertical (pitch) move — re-decided every frame,
                        // not locked once, so drifting the mouse changes
                        // which axis is favored mid-drag — but only while
                        // the drag stays *close* to one of those two
                        // directions. Stray far enough off either axis
                        // (past AXIS_LOCK_RATIO) and the lock releases
                        // entirely: both dimensions move together, freely,
                        // rather than forcing a diagonal drag to commit to
                        // just one. Applied identically to every note in
                        // the set, so a multi-selection moves as one rigid
                        // block either way.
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

                                let delta_beats =
                                    delta.x / grid_rect.width() * view.visible_beats();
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
                                // Ring only the note actually grabbed to
                                // start this drag — only while the drag is
                                // actually changing pitch, not a pure
                                // time-axis move. Previewing *every* note
                                // in a big selection/chord at once is just
                                // noise, not useful feedback.
                                if move_y {
                                    if let Some(anchor_pitch) =
                                        notes.iter().find(|n| n.id == anchor_id).map(|n| n.note)
                                    {
                                        apply_preview(
                                            &[anchor_pitch],
                                            *default_velocity,
                                            &mut sounding,
                                            &mut preview_note_on,
                                            &mut preview_note_off,
                                        );
                                        release_at = now + PREVIEW_HOLD_SECS;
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
                &mut sounding,
                &mut preview_note_on,
                &mut preview_note_off,
            );
            if let Some(Some(anchor)) =
                ui.memory(|m| m.data.get_temp::<Option<egui::Pos2>>(select_box_id))
            {
                if let Some(cur) = ui.input(|i| i.pointer.interact_pos()) {
                    let box_rect = egui::Rect::from_two_pos(anchor, cur);
                    // Any overlap with the note's own drawn rect selects
                    // it — a box that only catches a note's tail (or
                    // just clips its edge) still selects it, the same
                    // way it visually looks like it should. Not just
                    // "does the box contain the note's start point",
                    // which used to miss a note whose head sat outside
                    // the box but whose body still crossed into it.
                    let hit_ids: Vec<u64> = notes
                        .iter()
                        .filter(|n| {
                            let note_rect = egui::Rect::from_two_pos(
                                egui::pos2(
                                    view.beat_to_x(grid_rect, n.start_beat),
                                    note_to_y(n.note),
                                ),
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
                        // Adds newly-caught notes, but a note the box
                        // caught that was *already* selected toggles
                        // back out — same as shift-clicking it directly.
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
                        let beat = snap(view.x_to_beat(grid_rect, pos.x), *grid_division);
                        let note = y_to_note(pos.y);
                        push_undo(notes, selected_notes, undo_stack, redo_stack);
                        let id = *next_note_id;
                        *next_note_id += 1;
                        // A newly placed note is *not* selected either —
                        // and clicking empty space to place it clears
                        // whatever selection there was, same as clicking
                        // any other unselected note does above.
                        selected_notes.clear();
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
                            &mut sounding,
                            &mut preview_note_on,
                            &mut preview_note_off,
                        );
                        release_at = now + PREVIEW_HOLD_SECS;
                    }
                }
            }
        }

        // Right button: an "eraser" — press-and-drag deletes every note
        // it touches along the way, not just whatever was under the
        // initial click. Pressing it also always clears the selection
        // (regardless of whether it's over a note at all), same as a
        // plain empty-space left-click.
        let secondary_pressed_now =
            ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary));
        let secondary_down = ui.input(|i| i.pointer.button_down(egui::PointerButton::Secondary));
        if secondary_down {
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                if full_rect.contains(pos) {
                    let hit_idx = hit_test(pos, notes);
                    if secondary_pressed_now {
                        // Only actually push an undo step if this press
                        // will change something — a right-click on truly
                        // empty space with nothing selected shouldn't
                        // burn an undo slot doing nothing.
                        if !selected_notes.is_empty() || hit_idx.is_some() {
                            push_undo(notes, selected_notes, undo_stack, redo_stack);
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
    });

    // The velocity lane: same horizontal mapping as the note grid above
    // (via the shared `view` and `content_width`), but its own fixed-
    // height strip outside the vertical scroll area, so it's always
    // visible regardless of how the note grid is scrolled.
    ui.separator();
    let (lane_rect, _) = ui.allocate_exact_size(
        egui::vec2(content_width, VELOCITY_LANE_HEIGHT),
        egui::Sense::hover(),
    );
    let lane_response = ui.interact(
        lane_rect,
        ui.id().with("piano_roll_velocity_lane"),
        egui::Sense::click_and_drag(),
    );
    let lane_keys_rect = egui::Rect::from_min_size(
        lane_rect.min,
        egui::vec2(KEY_COL_WIDTH, VELOCITY_LANE_HEIGHT),
    );
    let lane_grid_rect = egui::Rect::from_min_max(
        egui::pos2(lane_rect.left() + KEY_COL_WIDTH, lane_rect.top()),
        lane_rect.max,
    );
    let visuals = ui.visuals().clone();

    // The pane's own mode button — "Vel" used to be a plain, static
    // label here; it's now the button that switches this whole pane
    // between editing Velocity and a clip-bound automation lane
    // (plans/D.Automation.md section 4.2), same "the label is the
    // button" idea `ui/tracks.rs`'s track rows already use.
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
            // Whatever CC number was last selected (or 11 — "Expression",
            // a common general-purpose default), so reopening this menu
            // doesn't lose track of which CC the user was just on.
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
            for n in notes.iter() {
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

            // Covers a plain click (no motion at all), a real drag, and
            // every frame the button is simply held down on this widget
            // — belt and braces, since what matters is that *some*
            // velocity gets painted for every kind of press, not just
            // the ones that technically register as a "drag".
            let lane_interacting = lane_response.clicked()
                || lane_response.dragged()
                || lane_response.is_pointer_button_down_on();
            if lane_response.drag_started() || lane_response.clicked() {
                push_undo(notes, selected_notes, undo_stack, redo_stack);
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
        }
        Some(target) => {
            // The clip-bound automation mini-timeline: instances of a
            // library clip (the *same* shared library a track-bound
            // Automation track places clips from — see
            // `MidiClip::automation_lanes`'s own doc comment) placed
            // clip-relative on whichever lane `target` names. Shares the
            // Automation track lane's own drag-to-move (body drag,
            // primary button) — everything else (add/open/remove) is
            // the same click/double-click/right-click vocabulary a
            // track row's own lane uses too, just without edge-resize
            // or Ctrl-drag-duplicate yet, matching where that lane
            // itself currently stands (`ui/tracks.rs`'s own
            // `is_automation_track` branch).
            let lane = automation_lanes.iter().find(|l| l.target == *target);
            let empty_instances = Vec::new();
            let instances = lane.map(|l| &l.instances).unwrap_or(&empty_instances);
            for inst in instances {
                let Some(lib_clip) = automation_library.iter().find(|c| c.id == inst.clip_id)
                else {
                    continue;
                };
                let start_x = view.beat_to_x(lane_grid_rect, inst.start_beat);
                let end_x = view.beat_to_x(lane_grid_rect, inst.start_beat + lib_clip.length_beats);
                if end_x < lane_grid_rect.left() || start_x > lane_grid_rect.right() {
                    continue;
                }
                let box_rect = egui::Rect::from_min_max(
                    egui::pos2(start_x.max(lane_grid_rect.left()), lane_grid_rect.top()),
                    egui::pos2(end_x.min(lane_grid_rect.right()), lane_grid_rect.bottom()),
                );
                lane_painter.rect_filled(
                    box_rect,
                    2.0,
                    crate::name_color::color_for_name(&lib_clip.name),
                );
                const PREVIEW_SAMPLES: usize = 16;
                let preview_points: Vec<egui::Pos2> = (0..PREVIEW_SAMPLES)
                    .map(|i| {
                        let t = i as f32 / (PREVIEW_SAMPLES - 1) as f32;
                        let beat = t * lib_clip.length_beats;
                        let value = crate::automation::evaluate_curve(&lib_clip.points, beat)
                            .unwrap_or(0.0)
                            / 100.0;
                        egui::pos2(
                            start_x + t * (end_x - start_x),
                            box_rect.bottom() - value.clamp(0.0, 1.0) * box_rect.height(),
                        )
                    })
                    .collect();
                lane_painter.add(egui::Shape::line(
                    preview_points,
                    egui::Stroke::new(1.0_f32, egui::Color32::WHITE),
                ));
            }

            // Drag-to-move: press on an existing instance's body starts
            // it, tracked in `ui.memory` as (instance id, grab offset in
            // beats) the same "remember what the press first grabbed"
            // shape the note grid's own move drag uses. The primary-
            // button gate matches that same drag's own reasoning:
            // `Sense::click_and_drag()` doesn't itself distinguish which
            // button started the drag.
            let automation_drag_id = ui.id().with("piano_roll_automation_drag_state");
            let primary_drag = ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary));
            if lane_response.drag_started() && primary_drag {
                if let Some(pos) = ui.input(|i| i.pointer.press_origin()) {
                    let press_beat = view.x_to_beat(lane_grid_rect, pos.x);
                    if let Some(id) = crate::ui::tracks::hit_test_automation_instance(
                        instances,
                        press_beat,
                        automation_library,
                    ) {
                        if let Some(inst) = instances.iter().find(|c| c.id == id) {
                            ui.memory_mut(|m| {
                                m.data.insert_temp(
                                    automation_drag_id,
                                    (id, press_beat - inst.start_beat),
                                )
                            });
                        }
                    }
                }
            }

            if lane_response.double_clicked() {
                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                    let beat = view.x_to_beat(lane_grid_rect, pos.x);
                    if let Some(id) = crate::ui::tracks::hit_test_automation_instance(
                        instances,
                        beat,
                        automation_library,
                    ) {
                        result.open_automation_editor_for = Some(id);
                    }
                }
            } else if lane_response.clicked() {
                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                    let beat = view.x_to_beat(lane_grid_rect, pos.x).max(0.0);
                    if crate::ui::tracks::hit_test_automation_instance(
                        instances,
                        beat,
                        automation_library,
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
                    if let Some(id) = crate::ui::tracks::hit_test_automation_instance(
                        instances,
                        beat,
                        automation_library,
                    ) {
                        result.remove_automation_instance = Some(id);
                    }
                }
            }

            // Applies the in-progress drag (if any) directly to
            // `automation_lanes` — deliberately below every read of
            // `instances` above (itself borrowed from `automation_lanes`),
            // so this mutable borrow doesn't conflict with those. Real-
            // time, in-place, same as a dragged note: no need to round-
            // trip through `PanelResult` and wait a frame the way
            // creation does (which needs id counters this function has
            // no access to) — moving an *existing* instance needs none.
            if lane_response.dragged() {
                if let Some((id, grab_offset_beats)) =
                    ui.memory(|m| m.data.get_temp::<(u64, f32)>(automation_drag_id))
                {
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
                ui.memory_mut(|m| m.data.remove::<(u64, f32)>(automation_drag_id));
            }
        }
    }

    ui.memory_mut(|m| {
        m.data.insert_temp(preview_id, sounding);
        m.data.insert_temp(preview_id.with("release"), release_at);
    });

    // A visible, draggable indicator of where the current view sits
    // within this clip's own content span — before this, horizontal
    // scrolling here was entirely gesture-driven (Ctrl+scroll to zoom,
    // middle-drag to pan) with no visual trace of scroll position or
    // range at all. Same horizontal mapping as the note grid/velocity
    // lane above (offset past the shared `KEY_COL_WIDTH` key column so
    // its own thumb lines up with theirs, not the keys).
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
        // A plugin wanting a specific key to win over a wildcard is
        // expected to list the specific one first — see `note_name_
        // override`'s own doc comment.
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

    // --- resize_note_left_result: the pure arithmetic behind dragging a
    // note's left edge, extracted specifically so this suite doesn't
    // need a live egui pointer to exercise it — same idea as
    // `ui/tracks.rs`'s own `resize_left_result` tests for placed clip
    // instances.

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
        // Reproduces the same class of bug `ui/tracks.rs`'s own
        // `resize_left_does_not_panic_when_orig_length_is_below_a_grid_
        // division` guards against: `clamp` handed a max below its min
        // panics rather than clamping. Unlike that one (an instance's
        // `trim_start` can't exceed its own clip content), a plain note
        // has no such ceiling on the *grow* side — dragging left just
        // makes it longer — so this only needs to confirm it doesn't
        // panic and still keeps the end fixed.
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

    /// Reported directly: holding Alt while shortening a note should
    /// mean "no grid lock" all the way down, not just for the start
    /// position — before this, the minimum-length floor stayed pinned
    /// to the grid division even with Alt held, which still *felt*
    /// grid-locked right at the short end of the drag. Coarse 1/2-beat
    /// grid (division 2); dragging the start almost all the way to the
    /// note's own end should be able to shrink it far below that 0.5
    /// beat floor, down to `MIN_NOTE_LENGTH_BEATS_UNSNAPPED`.
    #[test]
    fn resize_left_can_shrink_well_below_one_grid_division_when_snapping_is_disabled() {
        let (_, new_length) = resize_note_left_result(0.0, 4.0, 3.99, 2, false);
        assert!(new_length < 0.02, "expected Alt-held resize to shrink far below the 0.5-beat grid floor, got length {new_length}");
        assert!(
            new_length >= MIN_NOTE_LENGTH_BEATS_UNSNAPPED,
            "must never shrink below the absolute floor, got {new_length}"
        );
    }

    // --- resize_selection_result: multi-note resize. Reported directly:
    // dragging one selected note's edge should apply the same length
    // change to every other selected note too, clamped so the shortest
    // note in the selection never shrinks below the active floor even
    // if a longer note's own length would otherwise tolerate more.

    #[test]
    fn resize_selection_right_edge_shortens_every_selected_note_by_the_same_amount() {
        // Anchor (id 1, length 4.0) shortened by -1.0 beats (snapped to
        // a whole beat, grid_division 1) should shorten every other
        // selected note (id 2, length 6.0) by the same 1.0 beat too.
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
        // Shortest selected note is only 0.5 beats long; even though
        // the anchor (4.0 beats) could tolerate a much bigger shrink,
        // the shared delta must stop once the 0.5-beat note would hit
        // the grid floor (0.5 beats at division 2) — i.e. it must not
        // shrink at all here, and neither should the anchor.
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
        // Growing has no floor concern — every selected note should
        // lengthen by the full dragged amount regardless of how short
        // any of them started.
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
        // Single-element `notes` (the "wasn't part of a selection" case
        // the caller already handles by passing just the one note) must
        // match plain single-note resize exactly.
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
        // Notes 1,2 touch at the same pitch (60): 0..1 then 1..2 -> one 0..2 note.
        // Note 3 is a different pitch (64) starting at the same time as 1 — a
        // chord, so it must NOT get folded into the merge.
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
        // Reproduces the reported bug: after Copy (notes 1,2 selected),
        // then Paste (which push_undo snapshots the pre-paste state, then
        // selects the two new pasted notes), Ctrl+Z should bring back not
        // just the pre-paste notes but also the pre-paste *selection* —
        // not leave the selection pointing at ids that no longer exist.
        let mut notes = vec![note(1, 60, 0.0, 1.0), note(2, 64, 0.0, 1.0)];
        let mut selected: HashSet<u64> = [1, 2].into_iter().collect();
        let mut undo_stack: Vec<UndoSnapshot> = Vec::new();
        let mut redo_stack: Vec<UndoSnapshot> = Vec::new();
        let mut next_id = 3;

        push_undo(&notes, &selected, &mut undo_stack, &mut redo_stack);
        let clipboard = notes.clone();
        paste_notes(&mut notes, &mut selected, &clipboard, &mut next_id, 2);
        assert_eq!(
            selected,
            [3, 4].into_iter().collect(),
            "paste selects only the fresh copies"
        );

        // What the undo button/shortcut actually does (see `draw_panel`):
        // push the current state onto redo, pop the snapshot, restore both fields from it.
        let prev = undo_stack.pop().expect("paste pushed one undo entry");
        redo_stack.push(UndoSnapshot {
            notes: notes.clone(),
            selected: selected.clone(),
        });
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
}
