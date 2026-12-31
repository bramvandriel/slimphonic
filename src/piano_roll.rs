use crate::actions::{pressed, Action};
use crate::span_edit::SnapGrid;
use crate::texts;
use crate::time_signature::TimeSignature;
use crate::ui::widgets::EditTool;
use std::collections::HashSet;

mod edit_ops;
mod key_rows;
mod listen;
mod lock;
mod performance_pane;
mod pitch_axis;
mod pitch_tabs;
mod played_view;
mod quantize_dialog;
mod selection_box;
mod tools_menu;

use crate::midi_clip::{
    note_name_override, pitch_class_name_in_key, GhostNotes, LowerLane, MidiAutomationLane,
    MidiAutomationTarget, MidiClip, MidiNote, NoteExpression, NoteExpressionKind, PitchView,
    UndoSnapshot,
};
use edit_ops::*;
use key_rows::{draw_held_key, draw_key_row, KeyRowLook, SoundingTint};
use lock::{editable_notes, on_locked_note, retain_editable, EditableNotes};
use pitch_axis::PitchAxis;
#[cfg(test)]
use pitch_axis::ROW_H;
use tools_menu::{draw_tools_menu, pressed_tool, Tool};

use eframe::egui;
use egui::emath::GuiRounding as _;

use crate::ui::tracks::{edge_grab_inside, EdgeGrab};
use crate::ui::widgets::undo_redo_request;
use crate::ui::widgets::{pick_drag_axis, DragAxis, PIXELS_PER_PAN_STEP};
use crate::ui::window_placement::modal_dialog_showing;
use crate::ui::{
    apply_timeline_pan, apply_timeline_zoom, draw_beat_grid, draw_horizontal_scrollbar,
    draw_playhead, grid_snap_controls, key_zoom_factor, middle_drag, preserve_zoom_across_resize,
    zoom_area, zoom_span_around_centre, TimelineView, OVERSCROLL_BARS,
};

/// The notes one placement of another clip plays (song beats, as
/// playback expands them) and the shift into the edited clip's local
/// beats, drawn as "ghost notes". See `app_midi::ghost_clips_for`.
#[derive(Clone)]
pub struct GhostClip {
    pub notes: Vec<MidiNote>,
    pub transpose_beats: f32,
}

/// The piano-roll F1 rows no action covers, after each group's actions (`actions::ROLL`), for the
/// F1 help window and `help/PianoRollShortcuts.md` (a test compares them). A key in braces
/// follows the control scheme (`shortcut_keys`): the Control scheme dialog's
/// words, not a fixed binding.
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
        "Modes",
        &[
            ("1", "Edit: a drag on empty space box-selects"),
            ("2", "Paint: a drag on empty space lays notes back to back, each with the length and velocity of the last clicked or edited note, on the row the drag began on; a note of that pitch in the way is skipped, never removed"),
            ("{paint_long}", "In Paint: a drag draws one note whose length follows the pointer"),
            ("3", "Cut: a click on a note splits it at the pointer; a right-click also deletes the shorter part; a drag up or down draws a line that splits every note it crosses (the right button drops each shorter part)"),
            ("{cut_repeat}", "In Cut: split the note on every grid line from the click to its end"),
            ("4", "Listen: press a note to hear it; press empty space and move to scrub"),
        ],
    ),
    (
        "Selecting notes",
        &[
            ("Click", "Select a note, clearing any other selection"),
            ("{select}", "Toggle one note into/out of the selection"),
            ("Click empty space", "In Edit and Paint: clear the selection; with nothing selected, place a note (the last clicked or edited note's length and velocity); with the selection modifier held it always places one"),
            ("Drag empty space", "In Edit: box-select every note whose start falls inside"),
            ("Drag a box edge", "Stretch the selected notes"),
            ("{grid} while selecting with a box", "The box fits the notes instead of whole bars"),
        ],
    ),
    (
        "Copy & paste",
        &[
            ("Ctrl + C", "Copy the selected notes"),
            ("Ctrl + X", "Cut the selected notes"),
            ("Ctrl + V", "Paste one grid position to the right of the copied notes, selecting the pasted notes"),
        ],
    ),
    (
        "Editing",
        &[
            ("Up / Down", "Move the selection one row: a semitone on the Piano tab, a scale step on the Scale tab"),
            ("Left / Right", "Move the selection one grid step"),
            ("{fine_nudge}", "Move the selection a fine step (1/48 beat)"),
            ("Ctrl + Up / Down", "Move the selection one octave (on the Scale tab the scale's own notes: 5 to 8 rows)"),
            ("{copy}", "Drag the selected notes as a copy"),
            ("{value_drag}", "Drag a note up / down to set its velocity, left / right its pan (the whole selection by the same amount); Esc cancels"),
            ("{velocity_wheel} over a note", "Its velocity, 5 per notch (1 with Shift too, with Alt as the key); the whole selection when the note is in it. In the lower lane the plain wheel does the same on that lane's value"),
            ("Right-drag in the lower lane", "Draw a straight line; on release it sets the selected notes it spans (every note when none is selected) to the line's value at their start; Esc cancels"),
            ("{snap}", "Ignore the grid while dragging"),
            ("Alt + S", "Toggle snap to grid; the same Snap as the Tracks pane"),
            ("{delete}", "Delete whatever note(s) it touches, and clears the selection"),
            ("{menu}", "A note's menu (Delete note)"),
            ("{note_double_click}", "Delete the note (a Controls setting, on in the Ableton preset)"),
        ],
    ),
    (
        "Tabs",
        &[
            ("Piano tab", "Every semitone is a row"),
            ("Scale tab", "Only the song's scale notes are rows; a dragged chord keeps its distance in scale rows, a note outside the scale is a locked thin line between two rows: it plays, but cannot be selected or edited here (use the Piano tab). Not for an instrument that names its notes (a Drum Kit)"),
        ],
    ),
    ("Undo & history", &[]),
    (
        "Playback",
        &[
            ("Space", "Play the selected range, or the clip, from the editor playhead in a loop (the song where the clip is placed, the clip's notes alone elsewhere); stops like the Stop button"),
            ("Ctrl + Space", "Play/stop just this clip, through its own instrument"),
            ("Click a piano key", "Play that note (or drum pad); drag along the keys to glide"),
        ],
    ),
    ("Help", &[("Esc", "Close this shortcut list")]),
];

/// The F1 shortcut help, the window every editor shares (`widgets::shortcuts_window`).
fn draw_shortcuts_help(ctx: &egui::Context, open: &mut bool) {
    let groups = if *open {
        crate::actions::help_groups(ctx, SHORTCUTS, crate::actions::Window::Roll)
    } else {
        Vec::new()
    };
    crate::ui::shortcuts_window(ctx, "piano_roll", "Piano Roll Shortcuts", open, &groups);
}

/// The piano roll window's inner size, whether or not the performance pane shows (it lies over
/// the grid): 800 px (760 for the grid and its key column, Bram, 2026-11-14, and 40 for the
/// Listen pill), which the toolbar fits with its glyph mode pills; 664 px high so the
/// performance pane's rows, foot and checkbox show without scrolling (a 1366 x 768 screen still
/// holds it with its title bar).
pub(crate) const WINDOW_SIZE: egui::Vec2 = egui::vec2(800.0, 664.0);

/// The narrowest the window may be dragged: toolbar row 2 (the tabs, the modes, Grid and Snap,
/// Ghost notes, Tools) still leaves Performance at the right edge its own place.
pub(crate) const MIN_WINDOW_WIDTH: f32 = 787.0;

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
/// Visible pitch range: C0 up to MIDI's ceiling (127, G9).
pub(crate) const LOW_NOTE: u8 = 12; // C0
pub(crate) const HIGH_NOTE: u8 = 127; // G9, the actual top of standard MIDI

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

/// Which notes a note-lane wheel notch at `beat` should adjust, given whether a selection is
/// active (`bar_beats`: see `reached_notes`):
/// - A selection active, hovering the column of a *selected* note: every selected note (the
///   whole selection moves together, by the same amount, so a chord's relative balance
///   survives).
/// - A selection active, hovering anything else: nothing -- silently nudging an unselected
///   note while editing a selection would be a surprising side effect, not a shortcut.
/// - No selection: the note(s) whose column the pointer is at, as a sweep or a double-click.
///
/// Empty means "the scroll shouldn't do anything this frame."
fn velocity_scroll_targets(
    notes: EditableNotes<'_>,
    selected_notes: &HashSet<u64>,
    beat: f32,
    bar_beats: f32,
) -> Vec<u64> {
    let owners = reached_notes(notes, selected_notes, beat, bar_beats);
    if selected_notes.is_empty() || owners.is_empty() {
        owners
    } else {
        selected_notes.iter().copied().collect()
    }
}

/// The notes a drag that grabbed `id` carries: the whole selection when `id` is one of several
/// selected notes, else just `id`.
fn drag_group(notes: &[MidiNote], selected: &HashSet<u64>, id: u64) -> Vec<u64> {
    if selected.contains(&id) && selected.len() > 1 {
        notes
            .iter()
            .filter(|n| selected.contains(&n.id))
            .map(|n| n.id)
            .collect()
    } else {
        vec![id]
    }
}

/// Puts each of `originals` back over the note with its id.
fn restore_notes(notes: &mut [MidiNote], originals: &[MidiNote]) {
    for orig in originals {
        if let Some(n) = notes.iter_mut().find(|n| n.id == orig.id) {
            *n = orig.clone();
        }
    }
}

/// Applies each edit to the note with its id, taking the `&mut` access (which bumps the
/// generation `publish_midi_notes` keys on) only when some note ends up different. A drag
/// held still, or moved less than a snap step, then rebuilds nothing. Returns whether it wrote.
fn edit_notes_if_changed<F: FnOnce(&mut MidiNote)>(
    notes: &mut crate::versioned::Versioned<Vec<MidiNote>>,
    edits: impl IntoIterator<Item = (u64, F)>,
) -> bool {
    let changed: Vec<(usize, MidiNote)> = edits
        .into_iter()
        .filter_map(|(id, edit)| {
            let index = notes.iter().position(|n| n.id == id)?;
            let mut new = notes[index].clone();
            edit(&mut new);
            (new != notes[index]).then_some((index, new))
        })
        .collect();
    if changed.is_empty() {
        return false;
    }
    for (index, new) in changed {
        notes[index] = new;
    }
    true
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
        loop_markers: None,
        performance: None,
    });
}

/// The first change of a gesture opens its one undo step; `pushed` remembers it was taken.
fn push_undo_once(
    pushed: &mut bool,
    notes: &[MidiNote],
    selected_notes: &HashSet<u64>,
    history: &mut crate::edit_history::EditHistory<UndoSnapshot>,
) {
    if !std::mem::replace(pushed, true) {
        push_undo(notes, selected_notes, history);
    }
}

/// Applies a Cut gesture's `cuts` (`edit_ops::cut_notes`) as one undo step, taken only when a
/// note was cut.
fn cut_with_undo(
    notes: &mut Vec<MidiNote>,
    selected_notes: &mut HashSet<u64>,
    history: &mut crate::edit_history::EditHistory<UndoSnapshot>,
    cuts: &[(u64, Vec<f32>)],
    drop_shorter: bool,
    next_note_id: &mut u64,
) {
    let before = UndoSnapshot {
        notes: notes.to_vec(),
        selected: selected_notes.clone(),
        loop_markers: None,
        performance: None,
    };
    if cut_notes(notes, selected_notes, cuts, drop_shorter, next_note_id) {
        history.push(before);
    }
}

/// What the panel's `ui` remembers of the note grid's vertical scroll area, from its last
/// frame. The area lives in a child `Ui` of its own, so no id built from the panel's `ui` (a
/// bare salt, or `make_persistent_id` of it) is the area's: only the area itself knows its id.
/// The visible height is the area's own: the ruler, the scroll indicator and the lower lane
/// take their room before it.
#[derive(Clone, Copy)]
struct GridScroll {
    id: egui::Id,
    visible_h: f32,
}

fn grid_scroll_key(ui: &egui::Ui) -> egui::Id {
    ui.id().with("piano_roll_scroll_area_id")
}

/// The scroll area as of the last frame, `None` before its first.
fn grid_scroll(ui: &egui::Ui) -> Option<GridScroll> {
    let key = grid_scroll_key(ui);
    ui.data(|d| d.get_temp(key))
}

/// Scrolls vertically by the minimum needed to reveal `note`'s row.
fn scroll_to_reveal(ui: &egui::Ui, axis: PitchAxis, note: u8) {
    let Some(GridScroll { id, visible_h }) = grid_scroll(ui) else {
        return;
    };
    if let Some(mut state) = egui::scroll_area::State::load(ui.ctx(), id) {
        let (top, bottom) = axis.span(note);
        if top < state.offset.y {
            state.offset.y = top;
            state.store(ui.ctx(), id);
        } else if bottom > state.offset.y + visible_h {
            state.offset.y = bottom - visible_h;
            state.store(ui.ctx(), id);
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

/// The key-column key the mouse holds: while the primary button, pressed
/// on the visible key column, stays down, the key under the pointer. Off
/// the column it is `None`, so sliding along the keys glides from key to
/// key and sliding away releases.
fn held_key_pitch(
    axis: PitchAxis,
    pressed_on_keys: bool,
    pointer: Option<egui::Pos2>,
    keys_visible: egui::Rect,
    keys_top: f32,
) -> Option<u8> {
    let pos = pointer.filter(|p| pressed_on_keys && keys_visible.contains(*p))?;
    axis.pitch_at_y_on_grid(pos.y - keys_top)
}

#[derive(Clone)]
enum DragState {
    /// Moving one or more notes; each carries its original position.
    /// `anchor_id` (the grabbed note) rings while dragging, only when it
    /// is the one note moving.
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
    /// Setting velocity (up / down) or pan (left / right) on the grabbed note and its
    /// selection. `originals` restore on Escape and make the undo step on release; `raw` is
    /// the pointer travel in the axis's own unit, accumulated per frame so a change of rate
    /// mid-drag never jumps the value.
    Value {
        originals: Vec<MidiNote>,
        /// The grabbed note: its velocity becomes the default when the drag set velocity.
        anchor_id: u64,
        axis: Option<DragAxis>,
        raw: f32,
    },
    /// Dragging one border of the selection box: `originals` (the selected notes) are scaled
    /// from the box `span` about the other border, each frame, by `stretch`. `handle` is the
    /// dragged border's beat, `limits` the (lowest, highest) it may take, fixed at the press.
    /// `originals` restore on Escape and make the undo step on release.
    Stretch {
        originals: Vec<MidiNote>,
        span: (f32, f32),
        edge: ResizeEdge,
        handle: f32,
        limits: (f32, f32),
    },
    /// Paint mode's drag from empty space, laying notes back to back.
    Paint(PaintDrag),
}

/// A paint drag: notes laid back to back slot by slot as the pointer reaches them
/// (`span_edit::PaintRun`); its one undo step is taken at the press.
#[derive(Clone)]
struct PaintDrag {
    run: crate::span_edit::PaintRun,
    /// Each note's own length; the run's step may be longer (rounded up to the grid).
    length: f32,
    velocity: u8,
    /// The row the drag began on, where every note lands.
    row: u8,
}

impl PaintDrag {
    /// Paints the slots reached with the pointer at `pointer_beat` onto `row`, each free of
    /// that row's notes (`range`: the clip's beats). Whether any note was painted.
    fn paint_to(
        &mut self,
        pointer_beat: f32,
        row: u8,
        range: (f32, f32),
        notes: &mut crate::versioned::Versioned<Vec<MidiNote>>,
        next_note_id: &mut u64,
    ) -> bool {
        // reads every note: paint lays notes on a row, and a row is always an editable pitch
        let row_notes: Vec<(f32, f32)> = notes
            .iter()
            .filter(|n| n.note == row)
            .map(|n| (n.start_beat, n.length_beats))
            .collect();
        let slots = self.run.reach(pointer_beat, range, &row_notes);
        let mut painted = false;
        for slot in slots.into_iter().filter(|s| s.paint) {
            place_note(
                notes,
                next_note_id,
                row,
                slot.start,
                self.length,
                self.velocity,
            );
            painted = true;
        }
        painted
    }
}

/// Velocity moves one step per this many pixels, fine ones slower by `FINE_DIVISOR`.
const PIXELS_PER_VELOCITY: f32 = 2.0;
const PAN_STEP: f32 = 0.05;
/// What the fine key divides a value drag's rate by.
const FINE_DIVISOR: f32 = 4.0;

/// Everything `draw_panel` can't apply itself (it only borrows the
/// `MidiClip`) and hands back to its caller.
#[derive(Default)]
pub struct PanelResult {
    /// What the clip-bound automation lane's gestures asked for (the Tracks lane's own
    /// `LaneAction`s, owned by this clip's lane); the caller applies them after its window
    /// loop through `apply_lane_actions`.
    pub automation_actions: Vec<crate::ui::tracks::LaneAction>,
    /// The Vel pane just switched to this target: if it has no instances
    /// yet, the caller defaults one in at `0.0` spanning the clip (rounded
    /// up to bars). No-op if one exists.
    pub newly_selected_automation_target: Option<MidiAutomationTarget>,
    /// The key-column key the mouse holds down this frame, if any. The
    /// caller sounds it and releases whatever it held before, so a closed
    /// window or a changed instrument can't strand a note.
    pub held_piano_key: Option<u8>,
    /// The `(pitch, velocity)` pairs a Listen press holds sounding (a held note, or the notes
    /// under the scrub line); empty otherwise. The caller sends the difference to the
    /// previous frame's set (`app_clip_preview::step_held_set`) and releases all when it ends.
    pub listened: Vec<(u8, u8)>,
    /// The performance pane's Print was clicked: the caller writes the printed clip after its
    /// window loop (`print_midi_clip`), as it touches the library.
    pub print: bool,
    /// The ruler was clicked while something plays: the clip beat (snapped) the playing
    /// position should move to. The caller seeks (`seek_editor_to`).
    pub seek_to: Option<f32>,
}

/// How long an edit's note preview rings before being released; a new
/// edit retriggers it only when the set of pitches changes.
const PREVIEW_HOLD_SECS: f64 = 0.35;

/// The Name field's width: in the `WINDOW_SIZE` window it leaves the Instrument dropdown
/// 417 px (measured, `the_first_row_fits_the_window_with_a_long_track_name`); a longer
/// track name is cut short.
const NAME_FIELD_WIDTH: f32 = 200.0;

/// The editor window's first row: the clip's Name field, once the clip is placed the
/// Instrument dropdown picking which of `placements` (track id, name) it plays through
/// (`resolved`: the one it plays through now), then undo/redo (also Ctrl+Z / Ctrl+Y for this
/// window), whose room the dropdown leaves. Returns a name the field let go of.
pub fn draw_name_row(
    ui: &mut egui::Ui,
    clip: &mut MidiClip,
    placements: &[(u64, String)],
    resolved: Option<u64>,
) -> Option<String> {
    let mut renamed = None;
    let mut history_step = None;
    ui.horizontal(|ui| {
        ui.label(crate::ui::automation_ui::CLIP_NAME_LABEL);
        let owner = crate::editor_window::EditorWindow::PianoRoll(clip.id);
        renamed = crate::ui::widgets::name_field(ui, owner, &clip.name, NAME_FIELD_WIDTH);
        #[cfg(test)]
        if let Some(field) = ui
            .ctx()
            .read_response(crate::ui::widgets::name_field_id(owner))
        {
            performance_pane::GEOMETRY.note(ui.ctx(), "name_field", field.rect);
        }
        if !placements.is_empty() {
            ui.label("Instrument:");
            let current_label = resolved
                .and_then(|id| placements.iter().find(|(pid, _)| *pid == id))
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| "—".to_string());
            let room = ui.available_width()
                - crate::ui::widgets::undo_redo_width()
                - ui.spacing().item_spacing.x;
            let width =
                crate::ui::widgets::dropdown_width_for(ui, [current_label.as_str()]).min(room);
            #[cfg_attr(not(test), allow(unused_variables))] // its rect is for the tests
            // A truncating dropdown fills what is left of the row; the scope leaves undo/redo
            // their room.
            let picker = ui
                .scope(|ui| {
                    ui.set_max_width(room);
                    crate::ui::widgets::dropdown(
                        ui,
                        ("piano_roll_instrument_picker", clip.id),
                        crate::ui::widgets::DropdownOpts::new(current_label)
                            .width(width)
                            .truncate(),
                        |ui| {
                            if ui
                                .selectable_label(
                                    clip.preview_track_id.is_none(),
                                    "Auto (first placement)",
                                )
                                .clicked()
                            {
                                clip.preview_track_id = None;
                            }
                            for (id, name) in placements {
                                if ui
                                    .selectable_label(clip.preview_track_id == Some(*id), name)
                                    .clicked()
                                {
                                    clip.preview_track_id = Some(*id);
                                }
                            }
                        },
                    )
                })
                .inner;
            #[cfg(test)]
            performance_pane::GEOMETRY.note(ui.ctx(), "instrument", picker.response.rect);
        }
        // The same undo/redo controls as the automation editor (`undo_redo_request`); the step
        // is taken once the row lets go of the clip (`MidiClip::step_history`).
        let undo_redo =
            ui.scope(|ui| undo_redo_request(ui, clip.history.can_undo(), clip.history.can_redo()));
        #[cfg(test)]
        performance_pane::GEOMETRY.note(ui.ctx(), "undo_redo", undo_redo.response.rect);
        // A modal dialog takes the undo keys too.
        history_step = undo_redo.inner.filter(|_| !modal_dialog_showing(ui.ctx()));
    });
    ui.separator();
    if let Some(step) = history_step {
        clip.step_history(step);
    }
    renamed
}

/// Whether the clip can show the Scale tab: not where its rows are named notes (a Drum Kit's
/// pads, any `clap.note-name` list), which no scale subset makes sense for.
/// A song scale holding all twelve pitch classes would also have to answer false here (it
/// has no rows to leave out); none of the twelve `KeyboardScale`s does, so no rule is built.
fn scale_tab_available(note_name_overrides: &[crate::clap_host::ClapNoteNameEntry]) -> bool {
    note_name_overrides.is_empty()
}

/// The tab the clip shows: its saved one, Piano wherever the Scale tab is unavailable (the
/// saved value stays).
fn shown_pitch_view(
    clip: &MidiClip,
    note_name_overrides: &[crate::clap_host::ClapNoteNameEntry],
) -> PitchView {
    if scale_tab_available(note_name_overrides) {
        clip.pitch_view
    } else {
        PitchView::Piano
    }
}

/// The second toolbar row: the Piano / Scale tabs | the mode pills | Grid/Snap | the Ghost
/// notes toggle | the Tools menu, and at the window's right edge the Performance toggle (undo/redo sit in the
/// first row, `draw_name_row`). F1 shows the shortcut list.
fn draw_toolbar(
    ui: &mut egui::Ui,
    clip: &mut MidiClip,
    snap_enabled: &mut bool,
    mode: &mut EditTool,
    note_name_overrides: &[crate::clap_host::ClapNoteNameEntry],
) -> Option<Tool> {
    let shown = shown_pitch_view(clip, note_name_overrides);
    let MidiClip {
        pitch_view,
        grid_division,
        ghost_notes,
        show_shortcuts_help,
        show_performance_pane,
        notes,
        selected_notes,
        ..
    } = clip;
    let mut tabs = None;
    let mut tool = None;
    ui.horizontal(|ui| {
        let (clicked, strip) =
            pitch_tabs::draw_pitch_tabs(ui, shown, scale_tab_available(note_name_overrides));
        tabs = Some(strip);
        if let Some(view) = clicked.filter(|&view| view != shown) {
            *pitch_view = view;
            // The tab is saved with the clip but is no undo step and no part of a freeze's
            // digest or change key: it only marks the project as changed.
            crate::edit_history::note_view_change();
        }
        ui.separator();
        let pills = crate::ui::widgets::tool_pills(
            ui,
            mode,
            [
                texts::text("piano_roll.tool.edit"),
                texts::text("piano_roll.tool.paint"),
                texts::text("piano_roll.tool.cut"),
                texts::text("piano_roll.tool.listen"),
            ],
        );
        #[cfg(test)]
        for (t, rect) in EditTool::ALL.into_iter().zip(pills) {
            performance_pane::GEOMETRY.note(ui.ctx(), format!("mode_{t:?}"), rect);
        }
        #[cfg(not(test))]
        let _ = pills;
        ui.separator();
        // The same Grid/Snap controls as the automation editor (`grid_snap_controls`).
        #[cfg_attr(not(test), allow(unused_variables))] // its rect is for the tests
        let grid =
            ui.scope(|ui| grid_snap_controls(ui, "piano_roll_grid", grid_division, snap_enabled));
        #[cfg(test)]
        performance_pane::GEOMETRY.note(ui.ctx(), "grid_snap", grid.response.rect);
        ui.separator();
        let lit = match *ghost_notes {
            GhostNotes::Off => crate::ui::widgets::PillLit::Off,
            GhostNotes::On => crate::ui::widgets::PillLit::Selected,
            GhostNotes::Expand => crate::ui::widgets::PillLit::Bright,
        };
        let ghost = crate::ui::pill_cycle(ui, "Ghost notes", lit);
        #[cfg(test)]
        performance_pane::GEOMETRY.note(ui.ctx(), "ghost_notes", ghost.rect);
        if ghost.clicked() {
            *ghost_notes = ghost_notes.next();
        }
        ghost.on_hover_text(texts::text("piano_roll.ghost_notes"));
        tool = draw_tools_menu(ui, notes, selected_notes);
        // At the window's right edge, above the pane it shows.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let toggle = crate::ui::pill_toggle(ui, "Performance", *show_performance_pane)
                .on_hover_text(texts::text("piano_roll.performance_toggle"));
            #[cfg(test)]
            performance_pane::GEOMETRY.note(ui.ctx(), "performance_toggle", toggle.rect);
            if toggle.clicked() {
                *show_performance_pane = !*show_performance_pane;
            }
        });
    });
    // Continues the tabs' baseline, broken under the open tab.
    #[cfg_attr(not(test), allow(unused_variables))] // its rect is for the tests
    let rule = tabs.expect("the row drew its tabs").separator_below(ui);
    #[cfg(test)]
    performance_pane::GEOMETRY.note(ui.ctx(), "tab_rule", rule);

    if pressed(ui.ctx(), Action::Help) {
        *show_shortcuts_help = !*show_shortcuts_help;
    }
    draw_shortcuts_help(ui.ctx(), show_shortcuts_help);
    tool
}

/// The editing shortcuts that act on the selection without the mouse:
/// select all, delete, copy/cut/paste, duplicate, quantize, glue,
/// legato, chop, ghost toggle, and arrow-key pitch/time nudges (which
/// ring the moved pitches).
#[allow(clippy::too_many_arguments)]
fn handle_edit_shortcuts(
    ui: &mut egui::Ui,
    axis: PitchAxis,
    clip: &mut MidiClip,
    mode: &mut EditTool,
    meter: TimeSignature,
    now: f64,
    sounding: &mut Vec<u8>,
    release_at: &mut f64,
    preview_note_on: &mut impl FnMut(u8, u8),
    preview_note_off: &mut impl FnMut(u8),
) {
    // Typing in the name field must not edit notes: Backspace there would
    // otherwise delete the selection, the arrows would nudge it.
    if ui.ctx().egui_wants_keyboard_input() || modal_dialog_showing(ui.ctx()) {
        return;
    }
    if let Some(tool) = pressed_tool(ui) {
        tool.apply(clip, meter, quantize_dialog::saved(ui.ctx()));
    }
    let MidiClip {
        notes,
        selected_notes,
        history,
        ghost_notes,
        grid_division,
        next_note_id,
        default_velocity,
        ..
    } = clip;
    // The number row picks the mode; the computer keyboard plays only the letter rows.
    let picked = EditTool::pressed(ui.ctx());
    if let Some(m) = picked {
        *mode = m;
    }
    // Ctrl+C/X/V are events, not key presses (`clipboard_events`).
    let (copy_pressed, cut_pressed, paste_pressed) = ui.input(crate::ui::clipboard_events);
    let (select_all, ghost_toggle, delete_pressed) = (
        pressed(ui.ctx(), Action::SelectAll),
        pressed(ui.ctx(), Action::GhostNotes),
        pressed(ui.ctx(), Action::DeleteClips),
    );
    let (up_pressed, down_pressed, left_pressed, right_pressed, octave_up, octave_down, fine) = ui
        .input(|i| {
            let ctrl = i.modifiers.command;
            (
                !ctrl && i.key_pressed(egui::Key::ArrowUp),
                !ctrl && i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                ctrl && i.key_pressed(egui::Key::ArrowUp),
                ctrl && i.key_pressed(egui::Key::ArrowDown),
                crate::controls::current().grid_held(&i.modifiers),
            )
        });

    if ghost_toggle {
        *ghost_notes = ghost_notes.next();
    }
    if select_all {
        selected_notes.clear();
        selected_notes.extend(editable_notes(notes, axis).into_iter().map(|n| n.id));
    }
    if delete_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, history);
        let doomed = selected_notes.clone();
        // reads every note: it removes the selection's, which holds no locked note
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
            // egui-winit sends Paste only when the OS clipboard holds text.
            ui.ctx().copy_text("Slimphonic notes".to_owned());
        }
        if cut_pressed && !selected_notes.is_empty() {
            push_undo(notes, selected_notes, history);
            let doomed = selected_notes.clone();
            // reads every note: it removes the selection's, which holds no locked note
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

    // Arrow-key nudges: whole selection, ringing the moved
    // pitches; afterwards scroll just enough to keep the leading edge
    // visible.
    // Up/Down move a row (a semitone, on Scale a scale step), Ctrl+Up/Down an octave; the two groups are
    // mutually exclusive by their Ctrl check, and Up wins over Down.
    let pitch_delta = if up_pressed {
        Some(1)
    } else if down_pressed {
        Some(-1)
    } else if octave_up {
        Some(axis.octave_rows())
    } else if octave_down {
        Some(-axis.octave_rows())
    } else {
        None
    };
    // The whole selection moves by the part of the delta it can all take (D5): at the edge a
    // move is cut short, never a note on its own.
    if let Some(delta) = pitch_delta
        .map(|d| cut_pitch_shift(notes, selected_notes, axis, d))
        .filter(|&d| d != 0)
    {
        push_undo(notes, selected_notes, history);
        let pitches = shift_selected_pitches(notes, selected_notes, axis, delta);
        let edge = if delta > 0 {
            pitches.last()
        } else {
            pitches.first()
        };
        if let Some(&edge) = edge {
            scroll_to_reveal(ui, axis, edge);
        }
        // Only a lone moved note sounds, the rule the mouse drag follows.
        if pitches.len() == 1 {
            apply_preview(
                &pitches,
                *default_velocity,
                sounding,
                preview_note_on,
                preview_note_off,
            );
            *release_at = now + PREVIEW_HOLD_SECS;
        }
    }
    if (left_pressed || right_pressed) && !selected_notes.is_empty() {
        // The grid modifier swaps the grid step for a fine one, unsnapped.
        let step = if fine {
            crate::span_edit::FINE_NUDGE_BEATS as f32
        } else {
            1.0 / *grid_division as f32
        };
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

/// The loop-start marker's color: a darker, still opaque, loop color, so
/// the two markers read as a pair but never get confused.
pub(crate) fn loop_start_color(loop_color: egui::Color32) -> egui::Color32 {
    let dim = |c: u8| (c as f32 * 0.55) as u8;
    egui::Color32::from_rgb(
        dim(loop_color.r()),
        dim(loop_color.g()),
        dim(loop_color.b()),
    )
}

/// The loop markers the ruler edits, plus what it needs to snap and
/// constrain them.
struct LoopRulerCtx<'a> {
    loop_start: &'a mut f32,
    loop_end: &'a mut f32,
    grid_division: u32,
    meter: TimeSignature,
    snap_enabled: bool,
}

/// One round handle on the loop ruler at `beat`, pinned to the ruler's
/// visible edge (with a small arrow pointing at the real spot) when
/// scrolled out of view. Returns its response, the pointer's beat while
/// it's dragged with the primary button (the ruler sits inside the
/// middle-drag pan area), and whether it's pinned off-screen.
fn loop_handle(
    ui: &mut egui::Ui,
    ruler_rect: egui::Rect,
    ruler_grid_rect: egui::Rect,
    view: TimelineView,
    beat: f32,
    id: &str,
    color: egui::Color32,
) -> (egui::Response, Option<f32>, bool) {
    let handle_radius = 6.0_f32;
    let x = view.beat_to_x(ruler_grid_rect, beat);
    let (center, off) =
        crate::ui::pinned_handle(ruler_grid_rect, x, ruler_rect.center().y, handle_radius);
    let hit_rect =
        egui::Rect::from_center_size(center, egui::vec2(handle_radius * 2.5, ruler_rect.height()));
    let response = ui.interact(hit_rect, ui.id().with(id), egui::Sense::click_and_drag());
    let dragged = response.dragged_by(egui::PointerButton::Primary);
    let pointer_beat = dragged
        .then(|| response.interact_pointer_pos())
        .flatten()
        .map(|pos| view.x_to_beat(ruler_grid_rect, pos.x));
    let fill = if dragged || response.hovered() {
        color
    } else {
        color.gamma_multiply(0.75)
    };
    crate::ui::paint_pinned_handle(ui.painter(), center, handle_radius, fill, off);
    (response, pointer_beat, off.is_some())
}

/// The strip above the note grid holding the loop handles: fixed, so
/// they're reachable at any vertical scroll. The loop-end handle waits on
/// the left margin until dragged out; once a loop end exists, a darker
/// loop-start handle waits there too. Both snap to the grid (Alt: free)
/// and keep the loop at least `MIN_LOOP_BEATS` long. Returns the ruler's
/// rect past the key column (where the zoom/pan area starts) and, on the
/// frame a handle drag starts, the markers from before it for the undo
/// history.
fn draw_loop_ruler(
    ui: &mut egui::Ui,
    content_width: f32,
    view: TimelineView,
    ctx: LoopRulerCtx<'_>,
) -> (egui::Rect, Option<(f32, f32)>) {
    let LoopRulerCtx {
        loop_start,
        loop_end,
        grid_division,
        meter,
        snap_enabled,
    } = ctx;
    let ruler_height = 14.0_f32;
    let (ruler_rect, _) = ui.allocate_exact_size(
        egui::vec2(content_width, ruler_height),
        egui::Sense::hover(),
    );
    let ruler_grid_rect = egui::Rect::from_min_max(
        egui::pos2(ruler_rect.left() + KEY_COL_WIDTH, ruler_rect.top()),
        ruler_rect.max,
    );
    ui.painter()
        .rect_filled(ruler_rect, 0.0, ui.visuals().faint_bg_color);
    let loop_color = crate::theme::palette().loop_point;
    let start_color = loop_start_color(loop_color);
    let effective_snap = ui.input(|i| crate::controls::current().snap(snap_enabled, &i.modifiers));
    let grid = SnapGrid::new(grid_division, meter);
    let snapped = |beat: f32| crate::span_edit::snap(beat, grid, effective_snap).max(0.0);
    let before = (*loop_start, *loop_end);
    let mut drag_started = false;

    // Drawn first so the loop-end handle wins where the two overlap
    // (both pinned to the left edge when scrolled past them).
    if *loop_end > 0.0 {
        let (response, pointer_beat, pinned) = loop_handle(
            ui,
            ruler_rect,
            ruler_grid_rect,
            view,
            *loop_start,
            "piano_roll_loop_start_handle",
            start_color,
        );
        drag_started |= response.drag_started_by(egui::PointerButton::Primary);
        if let Some(beat) = pointer_beat {
            *loop_start = crate::midi_clip::constrain_loop_start(snapped(beat), *loop_end);
        }
        if *loop_start > 0.0 && !pinned {
            ui.painter().text(
                egui::pos2(
                    view.beat_to_x(ruler_grid_rect, *loop_start) + 9.0,
                    ruler_rect.center().y,
                ),
                egui::Align2::LEFT_CENTER,
                "loop start",
                crate::fonts::small_font(),
                start_color,
            );
        }
        let beats = format!("{loop_start:.2}");
        response.on_hover_text(texts::fill("piano_roll.loop_start", &[("beats", &beats)]));
    }

    let (response, pointer_beat, pinned) = loop_handle(
        ui,
        ruler_rect,
        ruler_grid_rect,
        view,
        *loop_end,
        "piano_roll_loop_handle",
        loop_color,
    );
    drag_started |= response.drag_started_by(egui::PointerButton::Primary);
    if let Some(beat) = pointer_beat {
        *loop_end = crate::midi_clip::constrain_loop_end(snapped(beat), *loop_start);
        if *loop_end == 0.0 {
            *loop_start = 0.0;
        }
    }
    if *loop_end > 0.0 && !pinned {
        ui.painter().text(
            egui::pos2(
                view.beat_to_x(ruler_grid_rect, *loop_end) + 9.0,
                ruler_rect.center().y,
            ),
            egui::Align2::LEFT_CENTER,
            "loop end",
            crate::fonts::small_font(),
            loop_color,
        );
    }
    response.on_hover_text(if *loop_end > 0.0 {
        let beats = format!("{loop_end:.2}");
        texts::fill("piano_roll.loop_end", &[("beats", &beats)])
    } else {
        texts::text("piano_roll.loop_end_unset").to_string()
    });
    (ruler_grid_rect, drag_started.then_some(before))
}

/// Whether a note's name fits inside its rect: at least 2 px taller and 4 px
/// wider than the text.
fn note_label_fits(rect: egui::Vec2, text: egui::Vec2) -> bool {
    rect.y >= text.y + 2.0 && rect.x >= text.x + 4.0
}

/// The colour a note's fill shades from: `clip_fill` in `key`, `clip_fill_off_key` outside it,
/// so the odd note out shows at a glance.
fn key_fill(pitch: u8, key: crate::midi_clip::NoteKey) -> egui::Color32 {
    let palette = crate::theme::palette();
    if crate::midi_clip::pitch_in_key(pitch, key) {
        palette.clip_fill
    } else {
        palette.clip_fill_off_key
    }
}

/// How white a note starting at `start` flashes with the playhead at `playhead` (content
/// beats): 1 as the playhead reaches the start, fading linearly to 0 over a sixteenth of a
/// bar (`bar_beats / 16`) of playhead travel, "as if touched"; 0 before the start and with no
/// playhead. A looped clip's playhead wraps in content beats, so a note flashes every pass.
fn note_flash(playhead: Option<f32>, start: f32, bar_beats: f32) -> f32 {
    let Some(playhead) = playhead.filter(|p| *p >= start) else {
        return 0.0;
    };
    1.0 - ((playhead - start) / (bar_beats / 16.0)).clamp(0.0, 1.0)
}

/// How strong a ghost note's outline is, of the palette's ghost colour.
const GHOST_OUTLINE_ALPHA: f32 = 0.35;
/// How much of that an Expand octave copy keeps.
const GHOST_OCTAVE_DIM: f32 = 0.5;

/// The rows one ghost note outlines in `state`: its own pitch, and in `Expand` the octave
/// below and above (`true` = the dimmer outline), left out where they leave the keyboard.
fn ghost_rows(pitch: u8, state: GhostNotes) -> impl Iterator<Item = (u8, bool)> {
    let copies = (state == GhostNotes::Expand)
        .then_some([-12i32, 12])
        .into_iter()
        .flatten();
    let own = state.shown().then_some((pitch, false));
    own.into_iter().chain(copies.filter_map(move |d| {
        let p = pitch as i32 + d;
        (0..=127).contains(&p).then_some((p as u8, true))
    }))
}

/// Everything the note grid reads or writes, gathered so `draw_note_grid`
/// can be a plain function; it unpacks back into the same names
/// `draw_panel` itself uses.
struct NoteGridCtx<'a> {
    /// The pitch axis of the clip's tab, built once per frame.
    axis: PitchAxis,
    notes: &'a mut crate::versioned::Versioned<Vec<MidiNote>>,
    selected_notes: &'a mut HashSet<u64>,
    tight_box: &'a mut Option<HashSet<u64>>,
    history: &'a mut crate::edit_history::EditHistory<UndoSnapshot>,
    default_length: &'a mut f32,
    default_velocity: &'a mut u8,
    grid_division: &'a mut u32,
    next_note_id: &'a mut u64,
    ghost_notes: &'a mut GhostNotes,
    /// Each note as it plays, while the played view is on and the panel changes notes.
    played: Option<&'a crate::midi_performance::PlayedNotes>,
    loop_start: f32,
    loop_end: f32,
    snap_enabled: &'a mut bool,
    mode: EditTool,
    /// A value drag switches it to the lane of the value it changes.
    lower_lane: &'a mut LowerLane,
    content_width: f32,
    view: TimelineView,
    grid_bars: u32,
    meter: TimeSignature,
    loop_color: egui::Color32,
    ghost_clips: &'a [GhostClip],
    playhead_beat: Option<f32>,
    /// Drawn when no audition or song playhead applies.
    editor_playhead: f32,
    /// Clip beats the editor's placement plays; the rest is dimmed.
    audible: Option<(f32, f32)>,
    note_name_overrides: &'a [crate::clap_host::ClapNoteNameEntry],
    /// The key the key column spells its names in.
    note_key: Option<crate::midi_clip::NoteKey>,
    /// The project's key, whatever the spelling: a note outside it is drawn duller.
    project_key: crate::midi_clip::NoteKey,
    is_note_active: &'a dyn Fn(u8) -> bool,
    preview_note_on: &'a mut dyn FnMut(u8, u8),
    preview_note_off: &'a mut dyn FnMut(u8),
    now: f64,
    sounding: &'a mut Vec<u8>,
    release_at: &'a mut f64,
    transport_playing: bool,
    /// The piano keys at the left; without them the grid is bare and takes the whole width.
    key_column: bool,
}

/// The scrolling note grid: key column, row backgrounds, beat grid, loop
/// bar, ghost notes, the notes themselves, the playhead, and every mouse
/// gesture on them (add, select, box-select, move, resize, delete).
/// Returns the key-column key the mouse holds (`held_key_pitch`) and what a Listen press
/// sounds (`listen::wanted`).
fn draw_note_grid(ui: &mut egui::Ui, ctx: NoteGridCtx<'_>) -> (Option<u8>, Vec<(u8, u8)>) {
    let NoteGridCtx {
        axis,
        notes,
        selected_notes,
        tight_box,
        history,
        default_length,
        default_velocity,
        grid_division,
        next_note_id,
        ghost_notes,
        played,
        loop_start,
        loop_end,
        snap_enabled,
        mode,
        lower_lane,
        content_width,
        view,
        grid_bars,
        meter,
        loop_color,
        ghost_clips,
        playhead_beat,
        editor_playhead,
        audible,
        note_name_overrides,
        note_key,
        project_key,
        is_note_active,
        mut preview_note_on,
        mut preview_note_off,
        now,
        sounding,
        release_at,
        transport_playing,
        key_column,
    } = ctx;
    let content_height = axis.content_height();
    let (full_rect, _) = ui.allocate_exact_size(
        egui::vec2(content_width, content_height),
        egui::Sense::hover(),
    );
    let keys_width = if key_column { KEY_COL_WIDTH } else { 0.0 };
    let keys_rect =
        egui::Rect::from_min_size(full_rect.min, egui::vec2(keys_width, content_height));
    let grid_rect = egui::Rect::from_min_max(
        egui::pos2(keys_rect.right(), full_rect.top()),
        full_rect.max,
    );
    #[cfg(test)]
    performance_pane::GEOMETRY.note(ui.ctx(), "note_grid", grid_rect);
    // The y extent (top, bottom) on screen of a note of `note`.
    let note_y = |note: u8| {
        let (top, bottom) = axis.span(note);
        let y = full_rect.top() + top;
        (y, y + (bottom - top))
    };

    let visuals = ui.visuals().clone();

    let painter = ui.painter();

    // Row backgrounds: real piano-key coloring in the keys column.
    let look = KeyRowLook {
        axis,
        visuals: &visuals,
        tint: SoundingTint::of(crate::theme::palette().clip_fill),
        note_key,
    };
    for row in 0..axis.rows() {
        let note = axis.pitch_at_row(row as i32);
        let (top, bottom) = note_y(note);
        let key_rect = egui::Rect::from_min_max(
            egui::pos2(full_rect.left(), top),
            egui::pos2(keys_rect.right(), bottom),
        );
        let grid_row_rect = egui::Rect::from_min_max(
            egui::pos2(keys_rect.right(), top),
            egui::pos2(full_rect.right(), bottom),
        );
        if !key_column {
            let fill = crate::ui::widgets::row_background(note, &visuals);
            painter.rect_filled(grid_row_rect, 0.0, fill);
            continue;
        }
        let name = note_name_override(note, note_name_overrides);
        draw_key_row(
            painter,
            key_rect,
            grid_row_rect,
            note,
            &look,
            is_note_active(note),
            name,
        );
    }
    if key_column {
        painter.line_segment(
            [
                egui::pos2(keys_rect.right(), full_rect.top()),
                egui::pos2(keys_rect.right(), full_rect.bottom()),
            ],
            egui::Stroke::new(1.5_f32, egui::Color32::from_gray(90)), // line, not a border: the key edge divider
        );
    }

    // Everything from here is confined to the note area.
    let grid_painter = painter.with_clip_rect(grid_rect);

    // Snap-grid subdivisions first and fainter, beat/bar lines on top
    // (shared with the automation editor).
    draw_beat_grid(
        &grid_painter,
        grid_rect,
        &view,
        grid_bars,
        meter,
        *grid_division,
        &visuals,
    );

    // The beats this placement doesn't play, lightly dimmed under the notes.
    if let Some((from, to)) = audible {
        let right_of_end = view.beat_to_x(grid_rect, to);
        let left_of_start = view.beat_to_x(grid_rect, from);
        let dim = egui::Color32::from_black_alpha(50);
        if left_of_start > grid_rect.left() {
            grid_painter.rect_filled(
                egui::Rect::from_x_y_ranges(grid_rect.left()..=left_of_start, grid_rect.y_range()),
                0.0,
                dim,
            );
        }
        if right_of_end < grid_rect.right() {
            grid_painter.rect_filled(
                egui::Rect::from_x_y_ranges(right_of_end..=grid_rect.right(), grid_rect.y_range()),
                0.0,
                dim,
            );
        }
    }

    let drag_id = ui.id().with("piano_roll_drag_state");
    // While a stretch drag runs the box follows the handle instead of re-rounding each frame.
    let stretching = match ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id)) {
        Some(Some(DragState::Stretch {
            span, edge, handle, ..
        })) => Some((edge, selection_box::moved(span, edge, handle))),
        _ => None,
    };
    let box_span = stretching.map(|(_, span)| span).or_else(|| {
        let tight = tight_box.as_ref() == Some(&*selected_notes);
        selection_box::span(notes, selected_notes, tight, meter.bar_beats())
    });
    let box_rect = box_span.map(|span| {
        let x_of = |beat| view.beat_to_x(grid_rect, beat);
        selection_box::rect(span, notes, selected_notes, axis, x_of, full_rect.top())
    });
    if let Some(rect) = box_rect {
        selection_box::draw(&grid_painter, rect);
    }

    let y_to_note = |y: f32| axis.pitch_at_y(y - full_rect.top());
    // A note's rect: from `start` for `length` beats, on the rows of `pitch`.
    let beats_rect = |start: f32, length: f32, pitch: u8| {
        let (top, bottom) = note_y(pitch);
        egui::Rect::from_min_max(
            egui::pos2(view.beat_to_x(grid_rect, start), top),
            egui::pos2(view.beat_to_x(grid_rect, start + length), bottom),
        )
    };
    let note_rect = |n: &MidiNote| beats_rect(n.start_beat, n.length_beats, n.note);
    // Only editable notes are hit: a locked one cannot be grabbed, hovered or erased.
    let hit_test = |pos: egui::Pos2, notes: &[MidiNote]| {
        editable_notes(notes, axis).position(|n| note_rect(n).contains(pos))
    };
    // A press on a locked line that hit no editable note does nothing at all.
    let swallowed = |pos: egui::Pos2, notes: &[MidiNote]| {
        hit_test(pos, notes).is_none() && on_locked_note(notes, axis, pos, note_rect)
    };
    // Where a paint drag may lay a note: the grid's whole span, as a click may place one.
    let clip_range = (0.0, grid_bars as f32 * meter.bar_beats());
    let snap_grid = SnapGrid::new(*grid_division, meter);
    let snap_setting = *snap_enabled;
    // Where a Cut at `x` falls: the pointer's beat, on the nearest grid line unless the
    // grid modifier is held or Snap is off (`Controls::cut_snap`).
    let cut_beat_at = |x: f32, mods: &egui::Modifiers| {
        let snap_on = crate::controls::current().cut_snap(snap_setting, mods);
        crate::ui::CutLine::cut_beat(view, grid_rect, x, snap_on, snap_grid)
    };

    // Ghost notes: drawn first, outline-only, never hit-tested.
    if ghost_notes.shown() {
        let ghost_color = crate::theme::palette()
            .ghost_note
            .gamma_multiply(GHOST_OUTLINE_ALPHA);
        for ghost in ghost_clips {
            for gn in &ghost.notes {
                let shifted_start = gn.start_beat + ghost.transpose_beats;
                for (pitch, dim) in ghost_rows(gn.note, *ghost_notes) {
                    let r = beats_rect(shifted_start, gn.length_beats, pitch);
                    if r.right() <= grid_rect.left() || r.left() >= grid_rect.right() {
                        continue;
                    }
                    let color = if dim {
                        ghost_color.gamma_multiply(GHOST_OCTAVE_DIM)
                    } else {
                        ghost_color
                    };
                    grid_painter.rect_stroke(
                        r,
                        2.0,
                        egui::Stroke::new(crate::theme::BORDER_WIDTH, color),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
    }

    let accent = crate::theme::palette().clip_fill;
    let visible = grid_rect.intersect(ui.clip_rect());
    // A note flashes white as the playhead passes its (played) start; a sounding pitch only
    // tints its row, above.
    let bar_beats = meter.bar_beats();
    let note_fill = |pitch: u8, velocity: u8, start: f32| {
        let off = crate::ui::widgets::row_background(pitch, &visuals);
        let fill = crate::ui::widgets::level_fill(velocity, 100, off, key_fill(pitch, project_key));
        let flash = note_flash(playhead_beat, start, bar_beats);
        crate::blend_color(fill, egui::Color32::WHITE, flash)
    };
    // A locked note's thin line sits on whole pixels, or anti-aliasing smears its outline and
    // fill into one blurred line (the scroll offset is rarely a whole number).
    let pixels_per_point = ui.pixels_per_point();
    let on_pixels = |r: egui::Rect, pitch: u8| {
        if axis.editable(pitch) {
            r
        } else {
            r.round_to_pixels(pixels_per_point)
        }
    };
    // The notes the panel added, under the written ones; never hit-tested.
    for a in played.map_or(&[][..], |p| p.added.as_slice()) {
        let r = on_pixels(beats_rect(a.start, a.length, a.pitch), a.pitch);
        if r.intersects(visible) {
            grid_painter.add(played_view::added_note_shape(
                r,
                note_fill(a.pitch, a.velocity, a.start),
            ));
        }
    }
    for n in notes_selected_last(notes, selected_notes) {
        let r = on_pixels(note_rect(n), n.note);
        // The outline stays where the note is written, the fill goes where it plays.
        let played_note = played.and_then(|p| p.get(&n.id));
        let fill = played_view::played_fill(
            r,
            played_note.map(|p| {
                (
                    view.beat_to_x(grid_rect, p.start),
                    view.beat_to_x(grid_rect, p.start + p.length),
                )
            }),
        );
        if !r.union(fill).intersects(visible) {
            continue; // fully outside the visible window
        }
        let velocity = played_note.map_or(n.velocity, |p| p.velocity);
        let selected = selected_notes.contains(&n.id);
        // A note Chance skipped is its outline alone: it does not play.
        if !played.is_some_and(|p| p.is_skipped(&n.id)) {
            let start = played_note.map_or(n.start_beat, |p| p.start);
            grid_painter.rect_filled(fill, 2.0, note_fill(n.note, velocity, start));
        }
        // A locked note reads as out of the scale: the off-key colour, as on the Piano tab.
        let stroke_color = if selected {
            crate::theme::palette().selection_stroke
        } else if !axis.editable(n.note) {
            crate::theme::palette().clip_fill_off_key
        } else {
            accent
        };
        grid_painter.rect_stroke(
            r,
            2.0,
            egui::Stroke::new(crate::theme::BORDER_WIDTH, stroke_color),
            egui::StrokeKind::Inside,
        );
        let label = note_name_override(n.note, note_name_overrides)
            .map(str::to_string)
            .unwrap_or_else(|| pitch_class_name_in_key(n.note, note_key));
        let galley = grid_painter.layout_no_wrap(
            label,
            crate::fonts::small_font(),
            crate::theme::palette().clip_text.gamma_multiply(0.7),
        );
        if note_label_fits(r.size(), galley.size()) {
            grid_painter.with_clip_rect(r.intersect(grid_rect)).galley(
                r.left_top() + egui::vec2(2.0, 1.0),
                galley,
                egui::Color32::WHITE,
            );
        }
    }

    let response = ui.interact(
        full_rect,
        ui.id().with("piano_roll_grid"),
        egui::Sense::click_and_drag(),
    );
    // A moved note's played pan and tuning, on hover over its written outline.
    if let (Some(played), Some(pos)) = (played, response.hover_pos()) {
        let text = hit_test(pos, notes).and_then(|i| {
            let n = &notes[i];
            played_view::hover_text(n, played.get(&n.id)?)
        });
        if let Some(text) = text {
            response.clone().on_hover_text_at_pointer(text);
        }
    }
    let select_box = crate::ui::SelectBox::new(ui.id().with("piano_roll_select_box"));
    let cut_line = crate::ui::CutLine::new(ui.id().with("piano_roll_cut_line"));
    // The selection modifier (`controls`): a click toggles a note, a box
    // toggles what it catches.
    let toggle_held = ui.input(|i| crate::controls::current().box_adds(&i.modifiers));

    // The key column plays its keys. Only its on-screen part counts: the
    // scroll area clips the rest.
    let keys_visible = keys_rect.intersect(ui.clip_rect());
    let pressed_on_keys = response.is_pointer_button_down_on()
        && ui.input(|i| {
            i.focused
                && i.pointer.button_down(egui::PointerButton::Primary)
                && i.pointer
                    .press_origin()
                    .is_some_and(|p| keys_visible.contains(p))
        });
    let held_key = held_key_pitch(
        axis,
        pressed_on_keys,
        ui.input(|i| i.pointer.interact_pos()),
        keys_visible,
        full_rect.top(),
    );
    if let Some(note) = held_key {
        let (top, bottom) = note_y(note);
        let key_rect = egui::Rect::from_min_max(
            egui::pos2(full_rect.left(), top),
            egui::pos2(keys_rect.right(), bottom),
        );
        draw_held_key(ui.painter(), key_rect, note, &look.tint);
    }

    // The loop bars across the grid; their handles are in the ruler. The
    // start bar only once a loop exists and it has left the clip start.
    let start_bar =
        (loop_end > 0.0 && loop_start > 0.0).then(|| (loop_start, loop_start_color(loop_color)));
    for (beat, color) in start_bar.into_iter().chain([(loop_end, loop_color)]) {
        let x = view.beat_to_x(grid_rect, beat);
        if x >= grid_rect.left() && x <= grid_rect.right() {
            grid_painter.line_segment(
                [
                    egui::pos2(x, grid_rect.top()),
                    egui::pos2(x, grid_rect.bottom()),
                ],
                egui::Stroke::new(1.5_f32, color), // line, not a border: a grid line
            );
        }
    }

    // The clip audition's cursor, else the playing song's playhead mapped
    // into this clip (`app_midi::song_to_content_beat`), in content beats.
    // With neither, the editor's own playhead.
    match playhead_beat {
        Some(beat) => draw_playhead(&grid_painter, grid_rect, beat, view, true),
        None => draw_playhead(&grid_painter, grid_rect, editor_playhead, view, false),
    }

    let listened = if mode == EditTool::Listen && !transport_playing {
        listen::wanted(
            ui,
            &response,
            &grid_painter,
            grid_rect,
            view,
            notes,
            note_rect,
        )
    } else {
        Vec::new()
    };

    // The note edge a press would resize, hovering or mid-resize (a group resize: the grabbed
    // note's): its box and whether it is the left edge. It gets the resize cursor and a light line.
    let resizing = match ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id)) {
        Some(Some(DragState::Resize {
            anchor_id, edge, ..
        })) if response.dragged() => Some((anchor_id, edge == ResizeEdge::Left)),
        _ => None,
    };
    let resize_edge = if !mode.edits() || mode == EditTool::Cut {
        None
    } else if let Some((anchor_id, left)) = resizing {
        notes
            .iter()
            .find(|n| n.id == anchor_id)
            .map(|n| (note_rect(n), left))
    } else if let Some(pos) = response
        .hover_pos()
        .filter(|_| !ui.input(|i| crate::controls::current().value_drag(&i.modifiers)))
    {
        hit_test(pos, notes).and_then(|idx| {
            let rect = note_rect(&notes[idx]);
            match edge_grab_inside(rect.left(), rect.right(), pos.x) {
                Some(EdgeGrab::Left) => Some((rect, true)),
                Some(EdgeGrab::Right) => Some((rect, false)),
                _ => None,
            }
        })
    } else {
        None
    };
    if let Some((rect, left)) = resize_edge {
        crate::ui::widgets::paint_crop_edge(&grid_painter, rect, left);
    }
    // The box's border handle under `pos`: not in Listen, and a note under the pointer wins.
    let strip_at = |pos: egui::Pos2, notes: &[MidiNote]| {
        let rect = box_rect.filter(|_| mode.edits() && pos.x >= grid_rect.left())?;
        if hit_test(pos, notes).is_some() || swallowed(pos, notes) {
            return None;
        }
        selection_box::handle_at(rect, view.beat_to_x(grid_rect, 0.0), pos)
    };
    let handle_edge = match stretching {
        Some((edge, ..)) => Some(edge),
        None if !response.dragged() => response.hover_pos().and_then(|p| strip_at(p, notes)),
        None => None,
    };
    if let (Some(edge), Some(rect)) = (handle_edge, box_rect) {
        selection_box::draw_border(&grid_painter, rect, edge);
        if stretching.is_none() {
            response
                .clone()
                .on_hover_text(texts::text("piano_roll.stretch_handle"));
        }
    }
    if resize_edge.is_some() || handle_edge.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }

    // Cut's lines: the cut a hovered note would take, and a dragged cut line, from the top of
    // `high`'s row to the bottom of `low`'s.
    let paint_cut_line = |beat: f32, high: u8, low: u8| {
        let x = view.beat_to_x(grid_rect, beat);
        crate::ui::CutLine::paint(&grid_painter, x, note_y(high).0, note_y(low).1);
    };
    let mods = ui.input(|i| i.modifiers);
    if mode == EditTool::Cut && !response.dragged() {
        let hovered = response
            .hover_pos()
            .filter(|p| p.x >= grid_rect.left())
            .and_then(|pos| Some((pos, hit_test(pos, notes)?)));
        if let Some((pos, idx)) = hovered {
            let beat = cut_beat_at(pos.x, &mods);
            if cuts_inside(&notes[idx], beat) {
                paint_cut_line(beat, notes[idx].note, notes[idx].note);
            }
        }
    }

    // The background: the grid off every note, locked ones included, and off the box's handles
    // (in Listen too, where they are drawn but inert).
    let on_background = |pos: egui::Pos2, notes: &[MidiNote]| {
        pos.x >= grid_rect.left()
            && hit_test(pos, notes).is_none()
            && !swallowed(pos, notes)
            && box_rect.is_none_or(|r| {
                selection_box::handle_at(r, view.beat_to_x(grid_rect, 0.0), pos).is_none()
            })
    };
    // A click there drops the selection, either button, in every mode; the selection modifier
    // keeps it. Like any pure selection change it takes no undo step.
    let mut dropped = HashSet::new();
    if (response.clicked() || response.secondary_clicked())
        && !toggle_held
        && response
            .interact_pointer_pos()
            .is_some_and(|p| on_background(p, notes))
    {
        dropped = std::mem::take(selected_notes);
    }

    // Only the primary button starts a move/resize/box-select (not under Listen), and in Cut, off
    // the box's handles, a cut line (as the right button does anywhere there); a middle-button
    // drag is reserved for panning.
    let primary_drag =
        mode.edits() && ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary));
    let secondary_cut_drag =
        mode == EditTool::Cut && response.drag_started_by(egui::PointerButton::Secondary);
    if response.drag_started() && (primary_drag || secondary_cut_drag) {
        if let Some(pos) = ui.input(|i| i.pointer.press_origin()) {
            // A press on the key column or on a locked line starts no gesture.
            let in_grid = pos.x >= grid_rect.left() && !swallowed(pos, notes);
            let on_handle = !secondary_cut_drag && strip_at(pos, notes).is_some();
            if in_grid && mode == EditTool::Cut && !on_handle {
                // On a note or on empty space alike: nothing moves, the line is cut on release.
                select_box.cancel(ui.ctx());
                cut_line.press(ui.ctx(), pos, secondary_cut_drag);
            } else if in_grid {
                if let Some(idx) = hit_test(pos, notes) {
                    let n = notes[idx].clone();
                    let left_edge_x = view.beat_to_x(grid_rect, n.start_beat);
                    let right_edge_x = view.beat_to_x(grid_rect, n.start_beat + n.length_beats);
                    // Read once, here: a value drag wins anywhere on the note, its edges
                    // included, and takes its undo step on release.
                    let value_drag =
                        ui.input(|i| crate::controls::current().value_drag(&i.modifiers));
                    if !value_drag {
                        push_undo(notes, selected_notes, history);
                    }
                    let resize_ids = drag_group(notes, selected_notes, n.id);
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
                    // The same capped, proportional edge zones as a
                    // placed clip, so a short note is mostly body.
                    let grab = edge_grab_inside(left_edge_x, right_edge_x, pos.x);
                    let state = if value_drag {
                        DragState::Value {
                            // reads every note: it finds the notes of a drag group by id
                            originals: notes
                                .iter()
                                .filter(|nn| resize_ids.contains(&nn.id))
                                .cloned()
                                .collect(),
                            anchor_id: n.id,
                            axis: None,
                            raw: 0.0,
                        }
                    } else if grab == Some(EdgeGrab::Right) {
                        resize_set(ResizeEdge::Right)
                    } else if grab == Some(EdgeGrab::Left) {
                        resize_set(ResizeEdge::Left)
                    } else {
                        let mut move_ids = resize_ids.clone();
                        // Ctrl+drag: leave the originals and drag fresh
                        // copies, which become the selection.
                        let mut anchor_id = n.id;
                        if ui.input(|i| crate::controls::current().copy_drag(&i.modifiers)) {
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
                    ui.memory_mut(|m| m.data.insert_temp(drag_id, Some(state)));
                    select_box.cancel(ui.ctx());
                } else if let Some((edge, span)) = strip_at(pos, notes).zip(box_span) {
                    select_box.cancel(ui.ctx());
                    let originals: Vec<MidiNote> = notes
                        .iter()
                        .filter(|n| selected_notes.contains(&n.id))
                        .cloned()
                        .collect();
                    // Shrinking stops where the shortest note reaches the smallest length; a
                    // note already shorter than that keeps its length (ratio 1) at the press.
                    let shortest = originals
                        .iter()
                        .map(|n| n.length_beats)
                        .fold(f32::MAX, f32::min);
                    let ratio_min =
                        (crate::span_edit::min_span(snap_grid, snap_setting) / shortest).min(1.0);
                    let near = (span.1 - span.0) * ratio_min;
                    let (handle, limits) = match edge {
                        ResizeEdge::Left => (span.0, (0.0, span.1 - near)),
                        ResizeEdge::Right => (span.1, (span.0 + near, clip_range.1)),
                    };
                    let state = DragState::Stretch {
                        originals,
                        span,
                        edge,
                        handle,
                        limits,
                    };
                    ui.memory_mut(|m| m.data.insert_temp(drag_id, Some(state)));
                } else if mode == EditTool::Paint {
                    // Empty space in Paint: the first note where a click would place it, on the
                    // pressed row, the whole drag one undo step that also drops the selection.
                    // A drag paints at once even with a selection: unlike a click it is a
                    // deliberate paint gesture.
                    select_box.cancel(ui.ctx());
                    push_undo(notes, selected_notes, history);
                    selected_notes.clear();
                    // Placed exactly as a click places a note, so a click and a drag agree.
                    let first_start = snap_place(view.x_to_beat(grid_rect, pos.x), snap_grid);
                    let row = y_to_note(pos.y);
                    // The paint-long modifier, read here only: one note at the smallest length,
                    // whose right edge the drag then resizes like any note's.
                    let (long, snaps) = ui.input(|i| {
                        let scheme = crate::controls::current();
                        (
                            scheme.paint_longs(&i.modifiers),
                            scheme.snap(*snap_enabled, &i.modifiers),
                        )
                    });
                    if long {
                        let length =
                            crate::span_edit::min_length_from(first_start, snap_grid, snaps);
                        let id = place_note(
                            notes,
                            next_note_id,
                            row,
                            first_start,
                            length,
                            *default_velocity,
                        );
                        apply_preview(
                            &[row],
                            *default_velocity,
                            sounding,
                            &mut preview_note_on,
                            &mut preview_note_off,
                        );
                        *release_at = now + PREVIEW_HOLD_SECS;
                        let state = DragState::Resize {
                            notes: vec![(id, first_start, length)],
                            anchor_id: id,
                            edge: ResizeEdge::Right,
                        };
                        ui.memory_mut(|m| m.data.insert_temp(drag_id, Some(state)));
                    } else {
                        let mut paint = PaintDrag {
                            run: crate::span_edit::PaintRun::new(
                                first_start,
                                crate::clip_placement::stamp_step(
                                    first_start,
                                    *default_length,
                                    snap_grid,
                                    snaps,
                                ),
                            ),
                            length: *default_length,
                            velocity: *default_velocity,
                            row,
                        };
                        if paint.paint_to(first_start, row, clip_range, notes, next_note_id) {
                            apply_preview(
                                &[row],
                                paint.velocity,
                                sounding,
                                &mut preview_note_on,
                                &mut preview_note_off,
                            );
                            *release_at = now + PREVIEW_HOLD_SECS;
                        }
                        ui.memory_mut(|m| {
                            m.data.insert_temp(drag_id, Some(DragState::Paint(paint)))
                        });
                    }
                } else {
                    // Empty space: start a box-select instead of
                    // moving/resizing anything.
                    ui.memory_mut(|m| m.data.insert_temp::<Option<DragState>>(drag_id, None));
                    select_box.press(ui.ctx(), pos);
                }
            } else {
                // A drag on the key column plays keys; it must not replay
                // the previous note drag's state against the new delta.
                ui.memory_mut(|m| m.data.insert_temp::<Option<DragState>>(drag_id, None));
                select_box.cancel(ui.ctx());
            }
        }
    }

    // egui ends the drag itself on Escape (`response.dragged()` turns false), so the cancel is
    // read here, outside that branch. The key is consumed so the editor window, which closes
    // on an Escape it still sees, stays open.
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        match ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id)) {
            Some(Some(
                DragState::Value { originals, .. } | DragState::Stretch { originals, .. },
            )) => {
                ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                restore_notes(notes, &originals);
                ui.memory_mut(|m| m.data.insert_temp::<Option<DragState>>(drag_id, None));
            }
            // A cut line cut nothing yet: Escape drops it.
            _ if cut_line.pressed(ui.ctx()).is_some() => {
                ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                cut_line.cancel(ui.ctx());
            }
            _ => {}
        }
    }

    // The velocity wheel over a note sets its velocity (or its selection's), in every scheme.
    // The wheel is claimed on every such frame so the scroll area never scrolls under it.
    let (wheel_key, scroll, precise) = ui.input(|i| {
        let scheme = crate::controls::current();
        (
            scheme.velocity_wheel(&i.modifiers),
            crate::ui::widgets::wheel_delta(i),
            scheme.velocity_wheel_fine(&i.modifiers),
        )
    });
    if let (true, Some(idx)) = (
        wheel_key,
        response
            .hover_pos()
            .filter(|p| p.x >= grid_rect.left())
            .and_then(|pos| hit_test(pos, notes)),
    ) {
        crate::ui::widgets::claim_wheel(ui);
        if scroll != 0.0 {
            let hovered = notes[idx].id;
            let targets = if selected_notes.contains(&hovered) {
                selected_notes.iter().copied().collect()
            } else {
                vec![hovered]
            };
            let scrolled_id = ui.id().with("note_grid_wheel_at");
            let mut scrolled = ui
                .memory(|m| m.data.get_temp::<Option<f64>>(scrolled_id))
                .flatten();
            nudge_by_wheel(
                LowerLane::Velocity,
                &targets,
                wheel_step(LowerLane::Velocity, precise, scroll),
                notes,
                selected_notes,
                history,
                &mut scrolled,
                now,
            );
            ui.memory_mut(|m| m.data.insert_temp(scrolled_id, scrolled));
            // The note just edited sets the velocity the next placed note gets.
            if let Some(n) = notes.iter().find(|n| n.id == hovered) {
                *default_velocity = n.velocity;
            }
        }
    }

    if response.dragged() && primary_drag {
        if let Some(Some(mut state)) = ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id))
        {
            if let (Some(press), Some(cur)) = (
                ui.input(|i| i.pointer.press_origin()),
                ui.input(|i| i.pointer.interact_pos()),
            ) {
                let delta = cur - press;
                // The grid modifier bypasses snapping for the drag, read
                // every frame so it works mid-drag.
                let effective_snap =
                    ui.input(|i| crate::controls::current().snap(*snap_enabled, &i.modifiers));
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
                            SnapGrid::new(*grid_division, meter),
                            effective_snap,
                        );
                        edit_notes_if_changed(
                            notes,
                            resolved.into_iter().map(|(id, new_start, new_length)| {
                                (id, move |n: &mut MidiNote| {
                                    n.start_beat = new_start;
                                    n.set_length(new_length);
                                })
                            }),
                        );
                    }
                    DragState::Stretch {
                        ref originals,
                        span,
                        edge,
                        ref mut handle,
                        limits,
                    } => {
                        // The pointer's beat on the grid unless its modifier is held; the border's
                        // own start also counts as a grid line, to return to it.
                        let beat = view.x_to_beat(grid_rect, cur.x);
                        let start = if edge == ResizeEdge::Left {
                            span.0
                        } else {
                            span.1
                        };
                        let snapped = crate::span_edit::snap(beat, snap_grid, effective_snap);
                        let near_start = (start - beat).abs() < (snapped - beat).abs();
                        let to = if near_start { start } else { snapped };
                        *handle = to.max(limits.0).min(limits.1);
                        edit_notes_if_changed(
                            notes,
                            stretch(originals, span, selection_box::moved(span, edge, *handle))
                                .into_iter()
                                .map(|n| (n.id, move |m: &mut MidiNote| *m = n)),
                        );
                        ui.memory_mut(|m| m.data.insert_temp(drag_id, Some(state)));
                    }
                    DragState::Value {
                        originals,
                        anchor_id,
                        axis,
                        raw,
                    } => {
                        let (pointer_delta, mods) = ui.input(|i| (i.pointer.delta(), i.modifiers));
                        if let Some(picked) = axis.or_else(|| pick_drag_axis(delta)) {
                            // The pick frame carries the whole travel since the press.
                            let travel = if axis.is_none() { delta } else { pointer_delta };
                            let fine = crate::controls::current().value_drag_fine(&mods);
                            let rate = if fine { 1.0 / FINE_DIVISOR } else { 1.0 };
                            // One axis each, not a knob's drag: left / right is the pan.
                            let raw = raw
                                + match picked {
                                    DragAxis::Vertical => -travel.y / PIXELS_PER_VELOCITY * rate,
                                    DragAxis::Horizontal => {
                                        travel.x / PIXELS_PER_PAN_STEP * PAN_STEP * rate
                                    }
                                };
                            let (lane, change) = match picked {
                                DragAxis::Vertical => (LowerLane::Velocity, raw.round()),
                                DragAxis::Horizontal if fine => {
                                    (LowerLane::Expression(NoteExpressionKind::Pan), raw)
                                }
                                DragAxis::Horizontal => (
                                    LowerLane::Expression(NoteExpressionKind::Pan),
                                    (raw / PAN_STEP).round() * PAN_STEP,
                                ),
                            };
                            *lower_lane = lane;
                            edit_notes_if_changed(
                                notes,
                                originals.iter().map(|orig| {
                                    (orig.id, move |n: &mut MidiNote| {
                                        *n = painted(lane, orig, lane_value(lane, orig) + change)
                                    })
                                }),
                            );
                            ui.memory_mut(|m| {
                                m.data.insert_temp(
                                    drag_id,
                                    Some(DragState::Value {
                                        originals,
                                        anchor_id,
                                        axis: Some(picked),
                                        raw,
                                    }),
                                )
                            });
                        }
                    }
                    // Every slot the pointer reaches, on the row the drag began on.
                    DragState::Paint(mut paint) => {
                        let row = paint.row;
                        let beat = view.x_to_beat(grid_rect, cur.x);
                        if paint.paint_to(beat, row, clip_range, notes, next_note_id) {
                            apply_preview(
                                &[row],
                                paint.velocity,
                                sounding,
                                &mut preview_note_on,
                                &mut preview_note_off,
                            );
                            *release_at = now + PREVIEW_HOLD_SECS;
                        }
                        ui.memory_mut(|m| {
                            m.data.insert_temp(drag_id, Some(DragState::Paint(paint)))
                        });
                    }
                    // Time and pitch both follow the pointer, each on its own grid; every
                    // note in the set moves alike.
                    DragState::Move {
                        notes: move_set,
                        anchor_id,
                    } => {
                        if delta.length() > 4.0 {
                            let delta_beats = delta.x / grid_rect.width() * view.visible_beats();
                            let pitch_delta = axis.cut_shift(
                                move_set.iter().map(|(_, _, orig_note)| *orig_note),
                                -axis.rows_in(delta.y),
                            );
                            let originals: Vec<(u64, f32)> =
                                move_set.iter().map(|(id, s, _)| (*id, *s)).collect();
                            let starts = move_starts(
                                &originals,
                                delta_beats,
                                SnapGrid::new(*grid_division, meter),
                                effective_snap,
                            );
                            edit_notes_if_changed(
                                notes,
                                move_set.iter().map(|(id, orig_start, orig_note)| {
                                    let start = starts
                                        .iter()
                                        .find(|(sid, _)| sid == id)
                                        .map_or(*orig_start, |(_, s)| *s);
                                    let pitch =
                                        axis.shift(*orig_note, pitch_delta).unwrap_or(*orig_note);
                                    (*id, move |n: &mut MidiNote| {
                                        n.start_beat = start;
                                        n.note = pitch;
                                    })
                                }),
                            );
                            // Ring the grabbed note while its pitch changes, but
                            // only when it moves alone: a group sweeping over the
                            // grid stays silent.
                            if pitch_delta != 0 && move_set.len() == 1 {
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
        if let Some(box_rect) = ui
            .input(|i| i.pointer.interact_pos())
            .and_then(|cur| select_box.drag_rect(ui.ctx(), cur))
        {
            crate::ui::SelectBox::paint(&grid_painter, box_rect);
        }
    }

    if response.dragged() {
        if let (Some(press), Some(cur)) = (
            cut_line.pressed(ui.ctx()),
            ui.input(|i| i.pointer.interact_pos()),
        ) {
            let (row, at) = (y_to_note(press.anchor.y), y_to_note(cur.y));
            paint_cut_line(cut_beat_at(cur.x, &mods), row.max(at), row.min(at));
        }
    }

    // A press on empty grid space that ends as a click, by egui's rules or
    // by not travelling far enough for a box-select.
    let mut empty_space_click: Option<egui::Pos2> = None;
    if response.drag_stopped() {
        // The notes a value or stretch drag started from: one undo step if they changed.
        let undo_from = match ui
            .memory(|m| m.data.get_temp::<Option<DragState>>(drag_id))
            .flatten()
        {
            Some(DragState::Resize { anchor_id, .. }) => {
                if let Some(n) = notes.iter().find(|n| n.id == anchor_id) {
                    *default_length = n.length_beats;
                }
                None
            }
            Some(DragState::Value {
                originals,
                anchor_id,
                axis,
                ..
            }) => {
                // A velocity drag's grabbed note sets the velocity the next placed note gets.
                if matches!(axis, Some(DragAxis::Vertical)) {
                    if let Some(n) = notes.iter().find(|n| n.id == anchor_id) {
                        *default_velocity = n.velocity;
                    }
                }
                Some(originals)
            }
            Some(DragState::Stretch { originals, .. }) => Some(originals),
            _ => None,
        };
        if let Some(originals) = undo_from {
            let mut before = Vec::clone(notes);
            restore_notes(&mut before, &originals);
            if before != **notes {
                history.push(UndoSnapshot {
                    notes: before,
                    selected: selected_notes.clone(),
                    loop_markers: None,
                    performance: None,
                });
            }
            ui.memory_mut(|m| m.data.insert_temp::<Option<DragState>>(drag_id, None));
        }
        // Every note the cut line crosses is cut at its beat, one undo step.
        let cur = ui.input(|i| i.pointer.interact_pos());
        if let Some(end) = cur.and_then(|cur| cut_line.release(ui.ctx(), cur)) {
            let (row, at) = (y_to_note(end.anchor.y), y_to_note(end.at.y));
            let beat = cut_beat_at(end.at.x, &mods);
            let cuts: Vec<(u64, Vec<f32>)> =
                line_cut_targets(editable_notes(notes, axis), beat, row.min(at)..=row.max(at))
                    .into_iter()
                    .map(|id| (id, vec![beat]))
                    .collect();
            if !cuts.is_empty() {
                cut_with_undo(
                    notes,
                    selected_notes,
                    history,
                    &cuts,
                    end.drop_shorter,
                    next_note_id,
                );
            } else if !toggle_held {
                // A dragged or long click on the background is no click to egui.
                selected_notes.clear();
            }
        } else {
            cut_line.cancel(ui.ctx());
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
        if let Some(anchor) = select_box.anchor(ui.ctx()) {
            let cur = ui.input(|i| i.pointer.interact_pos());
            let released = cur.map(|cur| select_box.release(ui.ctx(), cur));
            match released {
                // Too short for a box: it was a click on empty space.
                Some(None) => {
                    empty_space_click = Some(anchor);
                    if !toggle_held {
                        dropped = std::mem::take(selected_notes);
                    }
                }
                Some(Some(box_rect)) => {
                    // Any overlap with a note's rect selects it, not just its
                    // start point.
                    let hit_ids: Vec<u64> = editable_notes(notes, axis)
                        .into_iter()
                        .filter(|n| box_rect.intersects(note_rect(n)))
                        .map(|n| n.id)
                        .collect();
                    if toggle_held {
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
                    // The one writer: the box is tight while the selection stays these ids.
                    let tight = crate::controls::current().grid_held(&mods);
                    *tight_box = tight.then(|| selected_notes.clone());
                }
                None => select_box.cancel(ui.ctx()),
            }
        }
    }

    // In Cut a click on a note cuts it alone, on every grid line to its end with the cut-repeat
    // modifier; a right-click also drops each shorter part, unless repeating. A click on empty
    // space does nothing.
    let cut_click = (mode == EditTool::Cut)
        .then(|| {
            let secondary = response.secondary_clicked();
            (response.clicked() || secondary).then_some(secondary)
        })
        .flatten();
    if let Some(secondary) = cut_click {
        let hit = response
            .interact_pointer_pos()
            .filter(|p| p.x >= grid_rect.left())
            .and_then(|pos| Some((pos, hit_test(pos, notes)?)));
        if let Some((pos, idx)) = hit {
            let beat = cut_beat_at(pos.x, &mods);
            let repeat = crate::controls::current().cut_repeats(&mods);
            let cuts: Vec<(u64, Vec<f32>)> = Some(&notes[idx])
                .filter(|n| cuts_inside(n, beat))
                .map(|n| {
                    let beats = if repeat {
                        crate::span_edit::repeat_cut_beats(
                            n.start_beat + n.length_beats,
                            beat,
                            snap_grid,
                        )
                    } else {
                        vec![beat]
                    };
                    (n.id, beats)
                })
                .into_iter()
                .collect();
            if !cuts.is_empty() {
                cut_with_undo(
                    notes,
                    selected_notes,
                    history,
                    &cuts,
                    secondary && !repeat,
                    next_note_id,
                );
            }
        }
    } else if response.clicked() && mode.edits() {
        if let Some(pos) = response.interact_pointer_pos() {
            // A click on a box handle does nothing: it would drop the selection.
            if pos.x >= grid_rect.left() && !swallowed(pos, notes) && strip_at(pos, notes).is_none()
            {
                let hit = hit_test(pos, notes);
                // Per target, so the second click of a pair must land on the same note; a
                // click on empty space is its own target and ends a pair.
                let target = match hit {
                    Some(idx) => ui.id().with(("note_double_click", notes[idx].id)),
                    None => ui.id().with("note_double_click_empty"),
                };
                let double = crate::ui::list_click::list_click(ui, target, &response).is_double();
                if let Some(idx) = hit {
                    // The last clicked note sets what the next placed or painted note gets.
                    *default_length = notes[idx].length_beats;
                    *default_velocity = notes[idx].velocity;
                    let id = notes[idx].id;
                    if double
                        && !toggle_held
                        && crate::controls::current().note_double_click()
                            == crate::controls::NoteDoubleClick::Delete
                    {
                        push_undo(notes, selected_notes, history);
                        notes.remove(idx);
                        selected_notes.remove(&id);
                    } else if toggle_held {
                        if !selected_notes.remove(&id) {
                            selected_notes.insert(id);
                        }
                    } else {
                        selected_notes.clear();
                        selected_notes.insert(id);
                    }
                } else {
                    empty_space_click = Some(pos);
                }
            }
        }
    }
    // A click on empty space that dropped several notes only does that: someone with notes
    // selected clicks away to deselect, not to draw, so the note takes a second click.
    // Otherwise it places a note (with the last-used length and velocity), the undo snapshot
    // holding the selection the click dropped, so one Undo restores it.
    if let Some(pos) = empty_space_click.filter(|_| dropped.len() <= 1) {
        let beat = snap_place(
            view.x_to_beat(grid_rect, pos.x),
            SnapGrid::new(*grid_division, meter),
        );
        let note = y_to_note(pos.y);
        selected_notes.extend(dropped);
        push_undo(notes, selected_notes, history);
        // A placing click drops the selection with the selection modifier held too.
        selected_notes.clear();
        place_note(
            notes,
            next_note_id,
            note,
            beat,
            *default_length,
            *default_velocity,
        );
        apply_preview(
            &[note],
            *default_velocity,
            sounding,
            &mut preview_note_on,
            &mut preview_note_off,
        );
        *release_at = now + PREVIEW_HOLD_SECS;
    }

    // Right button where right-click deletes (plain, or Shift where it
    // opens the menu): an eraser that deletes every note it drags over;
    // pressing it always clears the selection. Where it opens the menu,
    // a press on a note opens a one-item menu for it.
    let (secondary_pressed_now, eraser, pointer_pos) = ui.input(|i| {
        let down = i.pointer.button_down(egui::PointerButton::Secondary);
        (
            i.pointer.button_pressed(egui::PointerButton::Secondary),
            crate::controls::current().eraser(down, &i.modifiers),
            i.pointer.interact_pos(),
        )
    });
    let menu_id = ui.id().with("note_menu");
    let mut menu_opened_now = false;
    // A press opens a new gesture even where the grid swallows it; the gesture's undo step is
    // taken by its first change, wherever the drag starts.
    let erase_id = ui.id().with("eraser_undo_pushed");
    let mut erase_pushed =
        !secondary_pressed_now && ui.data(|d| d.get_temp::<bool>(erase_id)).unwrap_or(false);
    // In Cut the right button is Cut's own; Listen edits nothing.
    let pointer_pos = pointer_pos.filter(|_| mode.edits() && mode != EditTool::Cut);
    // Not through a layer above the grid (the performance pane, a popup).
    if let Some(pos) =
        pointer_pos.filter(|p| ui.rect_contains_pointer(full_rect) && !swallowed(*p, notes))
    {
        let hit_idx = hit_test(pos, notes);
        if eraser {
            if let Some(idx) = hit_idx {
                push_undo_once(&mut erase_pushed, notes, selected_notes, history);
                let id = notes[idx].id;
                notes.remove(idx);
                selected_notes.remove(&id);
            }
            // The press drops the selection, with no step of its own: a press on a note has
            // it in that note's step, taken just above.
            if secondary_pressed_now {
                selected_notes.clear();
            }
        } else if secondary_pressed_now {
            if let Some(idx) = hit_idx {
                ui.data_mut(|d| d.insert_temp(menu_id, (notes[idx].id, pos)));
                menu_opened_now = true;
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(erase_id, erase_pushed));
    if let Some((note_id, pos)) = ui.data(|d| d.get_temp::<(u64, egui::Pos2)>(menu_id)) {
        // reads every note: the menu's note was picked by id when it opened
        let mut close = notes.iter().all(|n| n.id != note_id);
        let area = egui::Area::new(menu_id.with("area"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ui.ctx(), |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    crate::ui::apply_menu_style(ui.style_mut());
                    // not a pill: menu entry
                    if ui.button("Delete note").clicked() {
                        if let Some(idx) = notes.iter().position(|n| n.id == note_id) {
                            push_undo(notes, selected_notes, history);
                            notes.remove(idx);
                            selected_notes.remove(&note_id);
                        }
                        close = true;
                    }
                });
            });
        let dismissed = crate::ui::widgets::menu_dismissed(ui.ctx(), area.response.rect);
        if close || (dismissed && !menu_opened_now) {
            ui.data_mut(|d| d.remove::<(u64, egui::Pos2)>(menu_id));
        }
    }
    (held_key, listened)
}

/// Everything the lower lane reads or writes; unpacks into the same names
/// `draw_panel` uses (see `NoteGridCtx`).
struct LowerLaneCtx<'a> {
    /// The lane's interaction id, made from the panel's own `Ui` (the layout below nests it).
    lane_id: egui::Id,
    /// The pitch axis of the clip's tab: the lane reaches only the notes it lets edit.
    axis: PitchAxis,
    notes: &'a mut crate::versioned::Versioned<Vec<MidiNote>>,
    selected_notes: &'a mut HashSet<u64>,
    history: &'a mut crate::edit_history::EditHistory<UndoSnapshot>,
    default_velocity: &'a mut u8,
    grid_division: &'a mut u32,
    snap_enabled: &'a mut bool,
    midi_clip_id: u64,
    automation_lanes: &'a mut Vec<MidiAutomationLane>,
    lower_lane: &'a mut LowerLane,
    automation_library: &'a [crate::automation::AutomationLibraryClip],
    result: &'a mut PanelResult,
    content_width: f32,
    lane_height: f32,
    view: TimelineView,
    grid_bars: u32,
    meter: TimeSignature,
    /// How the notes play, for each bar's value mark; `None` marks the written value.
    played: Option<&'a crate::midi_performance::PlayedNotes>,
    /// The pointer tool lets the lane edit; under Listen only the wheel and the right button do.
    edits: bool,
}

/// The change one wheel frame makes to `lane`'s value: `VELOCITY_SCROLL_STEP` notches of the
/// lane's 1/127th (one with the fine key), up for a positive `scroll`.
fn wheel_step(lane: LowerLane, precise: bool, scroll: f32) -> f32 {
    let (lo, hi) = lane_range(lane);
    let notches = if precise { 1 } else { VELOCITY_SCROLL_STEP };
    (hi - lo) / 127.0 * notches as f32 * scroll.signum()
}

/// Moves `lane`'s value of each of `targets` by `step`. A burst of notches is one undo step,
/// as a knob's is: `scrolled` holds when the last one changed a value.
#[allow(clippy::too_many_arguments)]
fn nudge_by_wheel(
    lane: LowerLane,
    targets: &[u64],
    step: f32,
    notes: &mut [MidiNote],
    selected_notes: &HashSet<u64>,
    history: &mut crate::edit_history::EditHistory<UndoSnapshot>,
    scrolled: &mut Option<f64>,
    now: f64,
) {
    // reads every note: it nudges the targets, picked by id
    let nudged: Vec<MidiNote> = notes
        .iter()
        .filter(|n| targets.contains(&n.id))
        .map(|n| painted(lane, n, lane_value(lane, n) + step))
        .collect();
    if !nudged
        .iter()
        .any(|new| notes.iter().any(|n| n.id == new.id && n != new))
    {
        return;
    }
    let in_burst = scrolled.is_some_and(|t| now - t < crate::param_undo::SCROLL_SETTLE_SECS);
    if !in_burst {
        push_undo(notes, selected_notes, history);
    }
    *scrolled = Some(now);
    for new in nudged {
        if let Some(n) = notes.iter_mut().find(|n| n.id == new.id) {
            *n = new;
        }
    }
}

/// The lane gesture under way and the one before it, kept between frames.
#[derive(Clone, Default)]
struct NoteLaneGesture {
    /// The primary button went down in the lane and is still held: every frame paints.
    sweeping: bool,
    /// Where the right button went down in the lane and is still held: the ramp's start.
    ramp_from: Option<egui::Pos2>,
    /// The gesture's undo step is on the history.
    pushed: bool,
    /// When the last press began, to tell a double-click's second press from a new gesture.
    time: f64,
    /// When the wheel last moved a value, so a burst of notches is one undo step.
    scrolled: Option<f64>,
}

/// A ramp shorter than this (pixels along x) is a click and does nothing.
const RAMP_MIN_SPAN: f32 = 4.0;

/// egui's default `max_double_click_delay`.
const DOUBLE_CLICK_WINDOW_SECS: f64 = 0.3;

/// Notes whose starts differ by less than this many beats start together (a chord).
const CHORD_EPSILON_BEATS: f32 = 1e-4;

/// Half the width of a lane bar in pixels: the bar is drawn from its note's start `x` to
/// `x + 2 * this`, and the pointer reaches the note over exactly that span.
const LANE_BAR_HALF_WIDTH: f32 = 2.0;

/// The notes a sweep, a double-click or a wheel notch at `beat` reaches: the ones whose column
/// the pointer is in. A note owns the lane from its start up to the next later-starting note,
/// only the selected ones counting when a selection exists, and is reached only while its own
/// length, or its bar (`bar_beats` wide) when that is longer, still covers `beat`: in the gap
/// after a short note nothing is reached, not the long note underneath.
fn reached_notes(
    notes: EditableNotes<'_>,
    selected: &HashSet<u64>,
    beat: f32,
    bar_beats: f32,
) -> Vec<u64> {
    let counts = |n: &&MidiNote| selected.is_empty() || selected.contains(&n.id);
    let latest = notes
        .into_iter()
        .filter(counts)
        .filter(|n| n.start_beat <= beat)
        .map(|n| n.start_beat)
        .fold(f32::NEG_INFINITY, f32::max);
    notes
        .into_iter()
        .filter(counts)
        .filter(|n| (n.start_beat - latest).abs() < CHORD_EPSILON_BEATS)
        .filter(|n| beat < n.start_beat + n.length_beats.max(bar_beats))
        .map(|n| n.id)
        .collect()
}

/// The notes a ramp from `from` to `to` sets: those starting within its x-span, only the
/// selected ones among them when a selection exists, each with the line's value at its start.
fn ramp_targets(
    lane: LowerLane,
    notes: EditableNotes<'_>,
    selected: &HashSet<u64>,
    (from, to): (egui::Pos2, egui::Pos2),
    grid_rect: egui::Rect,
    view: TimelineView,
    precise: bool,
) -> Vec<MidiNote> {
    let (left, right) = (from.x.min(to.x), from.x.max(to.x));
    notes
        .into_iter()
        .filter(|n| selected.is_empty() || selected.contains(&n.id))
        .filter_map(|n| {
            let x = view.beat_to_x(grid_rect, n.start_beat);
            let t = (x - from.x) / (to.x - from.x);
            let y = from.y + t * (to.y - from.y);
            let value = lane_value_at(lane, y, grid_rect, precise);
            ((left..=right).contains(&x)).then(|| painted(lane, n, value))
        })
        .filter(|new| notes.into_iter().any(|n| n.id == new.id && n != new))
        .collect()
}

/// `n` with the lane's value set to `value`. A curved note keeps its shape and moves its
/// start to `value` (`shift_expression`); setting it flat would throw the curve away.
fn painted(lane: LowerLane, n: &MidiNote, value: f32) -> MidiNote {
    let mut n = n.clone();
    match lane {
        LowerLane::Expression(k)
            if n.expressions
                .iter()
                .any(|e| e.kind == k && e.points.len() > 1) =>
        {
            let (lo, hi) = lane_range(lane);
            n.shift_expression(k, value.clamp(lo, hi) - n.expression(k));
        }
        _ => set_lane_value(lane, &mut n, value),
    }
    n
}

fn lane_range(lane: LowerLane) -> (f32, f32) {
    match lane {
        // The lane's scale stays ±12; a stored value beyond it draws at the edge.
        LowerLane::Expression(NoteExpressionKind::Tuning) => (-12.0, 12.0),
        LowerLane::Expression(k) => k.range(),
        _ => (0.0, 127.0),
    }
}

fn lane_default(lane: LowerLane) -> f32 {
    match lane {
        LowerLane::Velocity => 100.0,
        LowerLane::Release => 64.0,
        LowerLane::Expression(k) => k.default_value(),
        _ => 0.0,
    }
}

/// Pan and tuning draw from a centre line; the rest grow from the floor.
fn lane_is_bipolar(lane: LowerLane) -> bool {
    matches!(
        lane,
        LowerLane::Expression(NoteExpressionKind::Pan | NoteExpressionKind::Tuning)
    )
}

fn lane_curve(lane: LowerLane, n: &MidiNote) -> Option<&NoteExpression> {
    match lane {
        LowerLane::Expression(k) => n.expressions.iter().find(|e| e.kind == k),
        _ => None,
    }
}

fn lane_value(lane: LowerLane, n: &MidiNote) -> f32 {
    match lane {
        LowerLane::Release => n.release_velocity as f32,
        LowerLane::Expression(k) => n.expression(k),
        _ => n.velocity as f32,
    }
}

/// How long the value mark runs right of a bar's left edge, in points.
const VALUE_MARK_LEN: f32 = 6.0;

/// The value `n` plays with in `lane`: the played pan or tuning where the played view has one,
/// else the written value (Velocity is played too; Release and Pressure have no played value).
fn played_lane_value(
    lane: LowerLane,
    played: Option<&crate::midi_performance::PlayedNotes>,
    n: &MidiNote,
) -> f32 {
    let Some(p) = played.and_then(|p| p.get(&n.id)) else {
        return lane_value(lane, n);
    };
    match lane {
        LowerLane::Velocity => Some(p.velocity as f32),
        LowerLane::Expression(NoteExpressionKind::Pan) => p.pan,
        LowerLane::Expression(NoteExpressionKind::Tuning) => p.tuning,
        _ => None,
    }
    .unwrap_or_else(|| lane_value(lane, n))
}

fn set_lane_value(lane: LowerLane, n: &mut MidiNote, value: f32) {
    let (lo, hi) = lane_range(lane);
    let value = value.clamp(lo, hi);
    match lane {
        LowerLane::Release => n.release_velocity = value.round() as u8,
        LowerLane::Expression(k) => n.set_expression(k, value),
        _ => n.velocity = value.round() as u8,
    }
}

/// The lane's value for a pointer height, snapped: 1/127 for the unipolar
/// lanes, 0.05 for pan and whole semitones for tuning; `precise` frees pan and
/// steps tuning in cents.
fn lane_value_at(lane: LowerLane, y: f32, rect: egui::Rect, precise: bool) -> f32 {
    let (lo, hi) = lane_range(lane);
    let raw = if lane_is_bipolar(lane) {
        ((rect.center().y - y) / (rect.height() * 0.5)).clamp(-1.0, 1.0) * hi
    } else {
        lo + ((rect.bottom() - y) / rect.height()).clamp(0.0, 1.0) * (hi - lo)
    };
    match lane {
        LowerLane::Expression(NoteExpressionKind::Pan) if !precise => (raw * 20.0).round() / 20.0,
        LowerLane::Expression(NoteExpressionKind::Pan) => raw,
        LowerLane::Expression(NoteExpressionKind::Tuning) if precise => {
            (raw * 100.0).round() / 100.0
        }
        LowerLane::Expression(NoteExpressionKind::Tuning) => raw.round(),
        LowerLane::Expression(NoteExpressionKind::Pressure) => (raw * 127.0).round() / 127.0,
        LowerLane::Expression(NoteExpressionKind::Brightness) => {
            crate::midi_clip::brightness_from_cc74(crate::midi_clip::cc74_from_brightness(raw))
        }
        _ => raw.round(),
    }
}

fn lane_readout(lane: LowerLane, value: f32) -> String {
    match lane {
        LowerLane::Release => format!("Rel {}", value.round() as i32),
        LowerLane::Expression(NoteExpressionKind::Pan) => {
            let percent = (value.abs() * 100.0).round() as i32;
            match percent {
                0 => "C".to_string(),
                _ if value < 0.0 => format!("L {percent} %"),
                _ => format!("R {percent} %"),
            }
        }
        LowerLane::Expression(NoteExpressionKind::Tuning) => format!("{value:+.2} st"),
        LowerLane::Expression(NoteExpressionKind::Pressure) => {
            format!("Press {} %", (value * 100.0).round() as i32)
        }
        LowerLane::Expression(NoteExpressionKind::Brightness) => {
            format!("Bright {}", crate::midi_clip::cc74_from_brightness(value))
        }
        _ => format!("Vel {}", value.round() as i32),
    }
}

/// The six note lanes (Velocity, Release, Pan, Tuning, Pressure, Brightness): one value per
/// note, drawn as a bar. A drag sweeps the pointer's absolute value onto every note it
/// is in the column of (`reached_notes`), the wheel nudges, a double-click resets to the lane's default.
/// A right-drag draws a line that sets the notes it spans on release (`ramp_targets`).
/// Only the Velocity lane writes `default_velocity`.
#[allow(clippy::too_many_arguments)]
fn draw_note_value_lane(
    ui: &mut egui::Ui,
    lane: LowerLane,
    lane_response: &egui::Response,
    grid_rect: egui::Rect,
    painter: &egui::Painter,
    axis: PitchAxis,
    notes: &mut crate::versioned::Versioned<Vec<MidiNote>>,
    selected_notes: &HashSet<u64>,
    history: &mut crate::edit_history::EditHistory<UndoSnapshot>,
    default_velocity: &mut u8,
    view: TimelineView,
    lane_height: f32,
    played: Option<&crate::midi_performance::PlayedNotes>,
    edits: bool,
) {
    let palette = crate::theme::palette();
    let (lo, hi) = lane_range(lane);
    let default = lane_default(lane);
    let bipolar = lane_is_bipolar(lane);
    let centre_y = grid_rect.center().y;
    if bipolar {
        painter.line_segment(
            [
                egui::pos2(grid_rect.left(), centre_y),
                egui::pos2(grid_rect.right(), centre_y),
            ],
            egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()),
        );
    }
    let y_of = |v: f32| {
        let v = v.clamp(lo, hi);
        if bipolar {
            centre_y - v / hi * lane_height * 0.5
        } else {
            grid_rect.bottom() - (v - lo) / (hi - lo) * lane_height
        }
    };
    // Selected notes last so they draw over their neighbours.
    for n in notes_selected_last(notes, selected_notes) {
        let x = view.beat_to_x(grid_rect, n.start_beat);
        if x < grid_rect.left() - 4.0 || x > grid_rect.right() + 4.0 {
            continue;
        }
        let value = lane_value(lane, n);
        let drawn = value.clamp(lo, hi);
        // A locked note is no more reachable here than in the grid: its bar is dull as its line is.
        let color = if selected_notes.contains(&n.id) {
            palette.selection_fill
        } else if axis.editable(n.note) {
            palette.clip_fill
        } else {
            palette.clip_fill_off_key
        };
        let base_y = if bipolar {
            centre_y
        } else {
            grid_rect.bottom()
        };
        let y = y_of(drawn);
        // The value mark: where the note plays, which only the grid's played view may move.
        // It starts at the bar's left edge (the note's start) and draws after the bar, over its
        // top edge. VALUE_MARK_LEN is the bar's 4 px plus the 2 px that must stick out, so
        // even a very short note gets the full length.
        let mark_y = y_of(played_lane_value(lane, played, n));
        let tick = value == default && matches!(lane, LowerLane::Expression(_));
        if tick {
            // No bar to draw: a tick keeps the note's x visible.
            painter.rect_filled(
                egui::Rect::from_min_size(egui::pos2(x, y - 1.0), egui::vec2(8.0, 2.0)),
                0.0,
                palette.ghost_note,
            );
        } else {
            let bar = egui::Rect::from_x_y_ranges(
                x..=(x + 2.0 * LANE_BAR_HALF_WIDTH),
                y.min(base_y)..=y.max(base_y),
            );
            painter.rect_filled(bar, 0.0, color);
        }
        painter.line_segment(
            [
                egui::pos2(x, mark_y),
                egui::pos2(x + VALUE_MARK_LEN, mark_y),
            ],
            egui::Stroke::new(1.0_f32, color), // line, not a border: the note's value mark
        );
        if tick {
            continue;
        }
        if let Some(curve) = lane_curve(lane, n).filter(|c| c.points.len() > 1) {
            // The step curve as playback sends it: each value holds to the next point.
            let end_x = view.beat_to_x(grid_rect, n.start_beat + n.length_beats);
            let stroke = egui::Stroke::new(1.0_f32, color);
            for (i, p) in curve.points.iter().enumerate() {
                let x0 = view.beat_to_x(grid_rect, n.start_beat + p.offset_beats);
                let x1 = curve
                    .points
                    .get(i + 1)
                    .map_or(end_x, |q| {
                        view.beat_to_x(grid_rect, n.start_beat + q.offset_beats)
                    })
                    .min(end_x);
                let py = y_of(p.value);
                painter.line_segment([egui::pos2(x0, py), egui::pos2(x1, py)], stroke);
                if let Some(q) = curve.points.get(i + 1).filter(|_| x1 > x0) {
                    painter
                        .line_segment([egui::pos2(x1, py), egui::pos2(x1, y_of(q.value))], stroke);
                }
            }
        }
    }

    let gesture_id = ui.id().with("note_value_lane_gesture");
    let (pos, pressed, held, precise, precise_wheel, scroll, now) = ui.input(|i| {
        let scheme = crate::controls::current();
        (
            i.pointer.interact_pos(),
            i.pointer.button_pressed(egui::PointerButton::Primary),
            i.pointer.button_down(egui::PointerButton::Primary),
            scheme.fine(&i.modifiers),
            // Alt + wheel is the coarse velocity step, here as over a note.
            scheme.fine_key().held(&i.modifiers),
            crate::ui::widgets::wheel_delta(i),
            i.time,
        )
    });
    let mut gesture = ui
        .memory(|m| m.data.get_temp::<NoteLaneGesture>(gesture_id))
        .unwrap_or_default();
    let in_grid = |p: egui::Pos2| p.x >= grid_rect.left();
    let beat_at = |x: f32| view.x_to_beat(grid_rect, x);
    let bar_beats =
        || beat_at(grid_rect.left() + 2.0 * LANE_BAR_HALF_WIDTH) - beat_at(grid_rect.left());
    let mut open_undo = |pushed: &mut bool, notes: &[MidiNote]| {
        push_undo_once(pushed, notes, selected_notes, history);
    };

    if let Some(pos) = pos.filter(|p| edits && in_grid(*p)) {
        if lane_response.double_clicked() {
            let reset = reached_notes(
                editable_notes(notes, axis),
                selected_notes,
                beat_at(pos.x),
                bar_beats(),
            );
            if !reset.is_empty() {
                open_undo(&mut gesture.pushed, notes);
                // reads every note: it resets the notes the lane reached, by id
                for n in notes.iter_mut().filter(|n| reset.contains(&n.id)) {
                    set_lane_value(lane, n, default);
                }
            }
            gesture.sweeping = false;
        } else if pressed && lane_response.is_pointer_button_down_on() {
            // The second press of a double-click joins the step the first opened.
            let folds = now - gesture.time < DOUBLE_CLICK_WINDOW_SECS;
            gesture = NoteLaneGesture {
                sweeping: true,
                pushed: gesture.pushed && folds,
                time: now,
                ..gesture
            };
        }
    }
    if !held {
        gesture.sweeping = false;
    }
    if gesture.sweeping {
        if let Some(pos) = pos {
            let target = lane_value_at(lane, pos.y, grid_rect, precise);
            let reached = reached_notes(
                editable_notes(notes, axis),
                selected_notes,
                beat_at(pos.x),
                bar_beats(),
            );
            // reads every note: it checks the notes the lane reached, by id
            let changes = notes
                .iter()
                .filter(|n| reached.contains(&n.id))
                .any(|n| painted(lane, n, target) != *n);
            if changes {
                open_undo(&mut gesture.pushed, notes);
                // reads every note: it sets the notes the lane reached, by id
                for n in notes.iter_mut().filter(|n| reached.contains(&n.id)) {
                    *n = painted(lane, n, target);
                }
            }
            if lane == LowerLane::Velocity && !reached.is_empty() {
                *default_velocity = target as u8;
            }
            ui.painter().text(
                pos + egui::vec2(14.0, -16.0),
                egui::Align2::LEFT_BOTTOM,
                lane_readout(lane, target),
                egui::FontId::proportional(11.0),
                ui.visuals().strong_text_color(),
            );
        }
    }

    // A right-drag draws a ramp; the notes change on release, Escape cancels.
    let (secondary_pressed, secondary_held, latest, escape) = ui.input(|i| {
        (
            i.pointer.button_pressed(egui::PointerButton::Secondary),
            i.pointer.button_down(egui::PointerButton::Secondary),
            i.pointer.latest_pos(),
            i.key_pressed(egui::Key::Escape),
        )
    });
    if secondary_pressed && lane_response.is_pointer_button_down_on() {
        gesture.ramp_from = pos.filter(|p| in_grid(*p));
    }
    if let (Some(from), Some(to)) = (gesture.ramp_from, latest) {
        if escape {
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            gesture.ramp_from = None;
        } else if secondary_held {
            ui.painter().with_clip_rect(grid_rect).line_segment(
                [from, to],
                egui::Stroke::new(1.5_f32, ui.visuals().strong_text_color()), // line, not a border: the ramp line
            );
            let end = lane_value_at(lane, to.y, grid_rect, precise);
            ui.painter().text(
                to + egui::vec2(14.0, -16.0),
                egui::Align2::LEFT_BOTTOM,
                lane_readout(lane, end),
                egui::FontId::proportional(11.0),
                ui.visuals().strong_text_color(),
            );
        } else {
            gesture.ramp_from = None;
            if (to.x - from.x).abs() >= RAMP_MIN_SPAN {
                let ramped = ramp_targets(
                    lane,
                    editable_notes(notes, axis),
                    selected_notes,
                    (from, to),
                    grid_rect,
                    view,
                    precise,
                );
                if !ramped.is_empty() {
                    push_undo(notes, selected_notes, history);
                    for new in ramped {
                        if let Some(n) = notes.iter_mut().find(|n| n.id == new.id) {
                            *n = new;
                        }
                    }
                }
            }
        }
    }

    // The wheel nudges the notes under the pointer (`velocity_scroll_targets`).
    if scroll != 0.0 && lane_response.hovered() {
        if let Some(pos) = ui.input(|i| i.pointer.hover_pos()).filter(|p| in_grid(*p)) {
            let targets = velocity_scroll_targets(
                editable_notes(notes, axis),
                selected_notes,
                beat_at(pos.x),
                bar_beats(),
            );
            let step = wheel_step(lane, precise_wheel, scroll);
            nudge_by_wheel(
                lane,
                &targets,
                step,
                notes,
                selected_notes,
                history,
                &mut gesture.scrolled,
                now,
            );
        }
    }
    ui.memory_mut(|m| m.data.insert_temp(gesture_id, gesture));
}

/// The fixed strip under the note grid: its Vel/automation mode picker,
/// then either the note-value lanes (`draw_note_value_lane`) or
/// the clip-bound automation lane (the Tracks pane's own lane drawing and
/// point editing, reused).
fn draw_lower_lane(ui: &mut egui::Ui, ctx: LowerLaneCtx<'_>) {
    let LowerLaneCtx {
        lane_id,
        axis,
        notes,
        selected_notes,
        history,
        default_velocity,
        grid_division,
        snap_enabled,
        midi_clip_id,
        automation_lanes,
        lower_lane,
        automation_library,
        result,
        content_width,
        lane_height,
        view,
        grid_bars,
        meter,
        played,
        edits,
    } = ctx;
    // The lower lane: same horizontal mapping, a fixed strip outside the vertical scroll area.
    let (lane_rect, _) =
        ui.allocate_exact_size(egui::vec2(content_width, lane_height), egui::Sense::hover());
    let lane_response = ui.interact(lane_rect, lane_id, egui::Sense::click_and_drag());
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
    let mode_label = lower_lane.short_label();
    let mode_button = ui.interact(
        lane_keys_rect,
        mode_popup_id.with("button"),
        egui::Sense::click(),
    );
    // Same left edge as the key names above, to leave the label the width.
    ui.painter()
        .rect_filled(lane_keys_rect, 0.0, visuals.faint_bg_color);
    ui.painter().text(
        egui::pos2(lane_keys_rect.left() + 4.0, lane_keys_rect.center().y),
        egui::Align2::LEFT_CENTER,
        mode_label,
        egui::FontId::proportional(10.0),
        visuals.text_color(),
    );
    if mode_button.clicked() {
        egui::Popup::toggle_id(ui.ctx(), mode_popup_id);
    }
    crate::ui::picker_popup(mode_popup_id, &mode_button, 120.0, |ui| {
        let note_lanes = [
            (LowerLane::Velocity, "Velocity"),
            (LowerLane::Release, "Release velocity"),
            (LowerLane::Expression(NoteExpressionKind::Pan), "Pan"),
            (LowerLane::Expression(NoteExpressionKind::Tuning), "Tuning"),
            (
                LowerLane::Expression(NoteExpressionKind::Pressure),
                "Pressure",
            ),
            (
                LowerLane::Expression(NoteExpressionKind::Brightness),
                "Bright",
            ),
        ];
        for (lane, name) in note_lanes {
            if ui.selectable_label(*lower_lane == lane, name).clicked() {
                *lower_lane = lane;
            }
        }
        ui.separator();
        for (target, name) in [
            (MidiAutomationTarget::PitchBend, "Pitch Bend"),
            (MidiAutomationTarget::ModWheel, "Mod Wheel"),
        ] {
            if ui
                .selectable_label(*lower_lane == LowerLane::Automation(target), name)
                .clicked()
            {
                *lower_lane = LowerLane::Automation(target);
                result.newly_selected_automation_target = Some(target);
            }
        }
        ui.separator();
        // The last selected CC, or 11 (Expression) by default. Mod Wheel (1) is its own
        // entry above, so the list skips it.
        let current_cc = match lower_lane {
            LowerLane::Automation(MidiAutomationTarget::Cc(n)) => Some(*n),
            _ => None,
        };
        let mut picked = None;
        for (n, name) in crate::midi_clip::NAMED_CCS.iter().filter(|(n, _)| *n != 1) {
            if ui
                .selectable_label(current_cc == Some(*n), format!("CC {n}  {name}"))
                .clicked()
            {
                picked = Some(*n);
            }
        }
        ui.horizontal(|ui| {
            let other = current_cc.filter(|n| crate::midi_clip::cc_name(*n).is_none());
            let mut number = other.unwrap_or(3);
            if ui
                .selectable_label(other.is_some(), "Other CC\u{2026}")
                .on_hover_text(texts::text("piano_roll.other_cc.hidden"))
                .clicked()
                && other.is_none()
            {
                picked = Some(number);
            }
            if crate::ui::flat_field(ui, |ui| {
                ui.add(crate::ui::widgets::DragField::new(&mut number).range(0..=127))
            })
            .changed()
            {
                // Skip over the numbers that are hidden or already named.
                let up = other.is_none_or(|o| number >= o);
                while !crate::midi_clip::cc_is_automatable(number)
                    || crate::midi_clip::cc_name(number).is_some()
                {
                    number = if up {
                        number.saturating_add(1)
                    } else {
                        number.saturating_sub(1)
                    };
                    if number == 0 || number >= 127 {
                        break;
                    }
                }
                if crate::midi_clip::cc_is_automatable(number)
                    && crate::midi_clip::cc_name(number).is_none()
                {
                    picked = Some(number);
                }
            }
        });
        if let Some(n) = picked {
            *lower_lane = LowerLane::Automation(MidiAutomationTarget::Cc(n));
            result.newly_selected_automation_target = Some(MidiAutomationTarget::Cc(n));
        }
    });

    #[cfg(test)]
    performance_pane::GEOMETRY.note(ui.ctx(), "lane_grid", lane_grid_rect);
    let lane_painter = ui.painter().with_clip_rect(lane_grid_rect);
    lane_painter.rect_filled(lane_grid_rect, 0.0, visuals.extreme_bg_color);
    for bar in 0..=grid_bars {
        let x = view.beat_to_x(
            lane_grid_rect,
            (bar as f64 * meter.quarters_per_bar()) as f32,
        );
        lane_painter.line_segment(
            [
                egui::pos2(x, lane_grid_rect.top()),
                egui::pos2(x, lane_grid_rect.bottom()),
            ],
            egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
        );
    }
    ui.painter().line_segment(
        [
            egui::pos2(lane_keys_rect.right(), lane_rect.top()),
            egui::pos2(lane_keys_rect.right(), lane_rect.bottom()),
        ],
        egui::Stroke::new(1.5_f32, egui::Color32::from_gray(90)), // line, not a border: the key edge divider
    );

    match *lower_lane {
        LowerLane::Velocity | LowerLane::Release | LowerLane::Expression(_) => {
            draw_note_value_lane(
                ui,
                *lower_lane,
                &lane_response,
                lane_grid_rect,
                &lane_painter,
                axis,
                notes,
                selected_notes,
                history,
                default_velocity,
                view,
                lane_height,
                played,
                edits,
            )
        }
        LowerLane::Automation(target) => {
            // The clip-bound automation mini-timeline: clip-relative instances drawn and
            // edited with the Tracks pane's own lane code.
            let lane = automation_lanes.iter().find(|l| l.target == target);
            let empty_instances = Vec::new();
            let instances = lane.map(|l| &l.instances).unwrap_or(&empty_instances);
            let effective_snap =
                ui.input(|i| crate::controls::current().snap(*snap_enabled, &i.modifiers));
            // Points snap in clip content beats, bars from content 0.
            let lane_grid = SnapGrid::new(*grid_division, meter);

            crate::ui::tracks::draw_automation_instances(
                &lane_painter,
                view,
                lane_grid_rect,
                instances,
                automation_library,
                ui.input(|i| i.pointer.hover_pos()),
                crate::theme::palette().clip_fill,
                crate::theme::palette().waveform_selected,
                true,
                None,
            );

            // The lane's clicks, drags and eraser are the Tracks lane's own gestures; the app
            // applies the actions after the window loop.
            let geo = crate::ui::tracks::LaneGeometry {
                view,
                rect: lane_grid_rect,
                library: automation_library,
                grid: lane_grid,
                snap: effective_snap,
            };
            let eraser = (lane_response.secondary_clicked()
                && ui.input(|i| crate::controls::current().rmb_deletes(&i.modifiers)))
            .then(|| ui.input(|i| i.pointer.interact_pos()))
            .flatten()
            .map(|pos| crate::ui::tracks::EraserStroke {
                stroke: (pos, pos),
                click: true,
            });
            result.automation_actions = crate::ui::tracks::automation_lane_gestures(
                ui,
                &lane_response,
                &crate::lane_owner::LaneOwner::MidiLane {
                    midi_clip_id,
                    target,
                },
                instances,
                &geo,
                eraser,
            );
            result.automation_actions.retain(|a| a.stands(edits));
        }
    }
}

/// What the editor's ruler and grid need from the app beyond the clip.
#[derive(Clone, Copy, Default)]
pub struct EditorTime {
    /// The clip beats the editor's placement plays (`ClipTime::audible`);
    /// the rest is greyed. `None`: nothing is greyed.
    pub audible: Option<(f32, f32)>,
    /// The ruler's length: the clip's, or the whole placement of a clip that
    /// repeats (`ClipTime::natural_length`); `None` before it is placed.
    pub ruler_length: Option<f32>,
    /// The song or the clip audition is playing.
    pub transport_playing: bool,
}

/// The shared ruler (`timeline::draw_ruler`) on the clip's own beats: bar
/// 1 at clip beat 0. Its range and playhead are the clip's runtime fields.
struct EditorRulerCtx<'a> {
    content_width: f32,
    view: TimelineView,
    total_bars: f32,
    meter: TimeSignature,
    grid_division: u32,
    snap_enabled: bool,
    natural_length: f32,
    time: EditorTime,
    playhead_beat: Option<f32>,
    play_range: &'a mut Option<(f32, f32)>,
    editor_playhead: &'a mut f32,
}

/// What the ruler's gestures do to the clip's runtime fields; no undo.
/// A click places the playhead (snapped, inside the clip); a range that
/// moved its start also places it there while nothing plays; a create
/// drag shrunk under the minimum puts the range back as it was before
/// the gesture (`before`). Returns the clicked beat while the transport plays, for the caller
/// to seek to.
#[allow(clippy::too_many_arguments)]
fn apply_editor_ruler(
    out: crate::ui::RulerOutput,
    play_range: &mut Option<(f32, f32)>,
    editor_playhead: &mut f32,
    before: Option<(f32, f32)>,
    grid: SnapGrid,
    snap: bool,
    natural_length: f32,
    transport_playing: bool,
) -> Option<f32> {
    // Only a click asks for a seek: a seek on every playing frame would pin the playhead.
    let mut seek = None;
    if let Some(gesture) = out.range {
        let new = gesture.range.map(|r| (r.start(), r.end())).or(before);
        if new != *play_range {
            let start_changed = new.map(|r| r.0) != play_range.map(|r| r.0);
            if let (true, Some((start, _)), false) = (start_changed, new, transport_playing) {
                *editor_playhead = start;
            }
            *play_range = new;
        }
    }
    if let Some(beat) = out.click_at {
        *editor_playhead = crate::span_edit::snap(beat, grid, snap).clamp(0.0, natural_length);
        seek = transport_playing.then_some(*editor_playhead);
    }
    if out.remove_range {
        *play_range = None;
    }
    seek
}

/// The new ruler row above the loop-marker strip. Returns the row's rect
/// past the key column, and the beat a click asks the playing position to move to.
fn draw_editor_ruler(ui: &mut egui::Ui, ctx: EditorRulerCtx<'_>) -> (egui::Rect, Option<f32>) {
    let EditorRulerCtx {
        content_width,
        view,
        total_bars,
        meter,
        grid_division,
        snap_enabled,
        natural_length,
        time,
        playhead_beat,
        play_range,
        editor_playhead,
    } = ctx;
    let natural_length = time.ruler_length.unwrap_or(natural_length);
    let (row, _) = ui.allocate_exact_size(
        egui::vec2(content_width, crate::RULER_HEIGHT),
        egui::Sense::hover(),
    );
    let rect = egui::Rect::from_min_max(egui::pos2(row.left() + KEY_COL_WIDTH, row.top()), row.max);
    ui.painter()
        .rect_filled(row, 0.0, ui.visuals().faint_bg_color);
    let snap = ui.input(|i| crate::controls::current().snap(snap_enabled, &i.modifiers));
    let grid = SnapGrid::new(grid_division, meter);
    let total_beats = total_bars * meter.bar_beats();
    let greyed: Vec<(f32, f32)> = match time.audible {
        Some((a, b)) => [(0.0, a), (b, total_beats)]
            .into_iter()
            .filter(|(from, to)| to > from)
            .collect(),
        None => Vec::new(),
    };
    let visuals = ui.visuals().clone();
    let out = crate::ui::draw_ruler(
        ui,
        rect,
        crate::ui::RulerCtx {
            meter,
            total_bars: total_bars.ceil() as u32,
            view,
            visuals: &visuals,
            loop_range: (*play_range)
                .and_then(|(start, end)| crate::loop_range::LoopRange::new(start, end)),
            grid,
            snap,
            greyed: &greyed,
            beat_ticks: true,
            max_beat: Some(natural_length),
            secondary_band: None,
            sections: &[],
        },
    );
    // The ruler's piece of the editor's playhead; the grid draws its own.
    draw_playhead(
        &ui.painter().with_clip_rect(rect),
        rect,
        playhead_beat.unwrap_or(*editor_playhead),
        view,
        playhead_beat.is_some(),
    );
    // The range as it was before a gesture, for a create drag that falls
    // back under the minimum.
    let before_id = ui.id().with("editor_range_before");
    if out.range.is_some_and(|g| g.begin) {
        ui.memory_mut(|m| m.data.insert_temp(before_id, *play_range));
    }
    let before = ui
        .memory(|m| m.data.get_temp::<Option<(f32, f32)>>(before_id))
        .flatten();
    let seek = apply_editor_ruler(
        out,
        play_range,
        editor_playhead,
        before,
        grid,
        snap,
        natural_length,
        time.transport_playing,
    );
    let key_seek = step_editor_start(
        ui.ctx(),
        (meter.bar_beats(), grid_division),
        natural_length,
        playhead_beat.filter(|_| time.transport_playing),
        editor_playhead,
    );
    (rect, key_seek.or(seek))
}

/// The start-position keys in an editor window: the editor playhead (the start marker) moves a
/// bar or a grid step within the clip, as a ruler click would. While the transport plays
/// (`playing_at` is where the clip plays now) the playhead jumps from there and the beat to
/// seek to is returned.
fn step_editor_start(
    ctx: &egui::Context,
    (bar_beats, grid_division): (f32, u32),
    natural_length: f32,
    playing_at: Option<f32>,
    editor_playhead: &mut f32,
) -> Option<f32> {
    if ctx.egui_wants_keyboard_input() || modal_dialog_showing(ctx) {
        return None;
    }
    let step = crate::actions::start_step(ctx, playing_at.is_none(), bar_beats, grid_division)?;
    let from = playing_at.unwrap_or(*editor_playhead);
    *editor_playhead = (from + step).clamp(0.0, natural_length);
    playing_at.map(|_| *editor_playhead)
}

/// Draws the piano roll: pitch on rows, time on columns, its own snap
/// grid, a velocity lane, and ghost notes from parallel clips.
///
/// - Click empty space: add a note (last length/velocity), selecting it.
/// - Click a note: select just it; its length becomes the default.
/// - Shift-click: toggle a note in/out of the selection.
/// - Drag empty space: box-select (added with Shift).
/// - Drag a body: move in time and pitch; a selection moves together.
/// - Drag an edge: resize (snapped); that becomes the default length.
/// - Right-click: delete the note, or the whole selection.
/// - Velocity lane: click/drag sets velocity by height; with a selection
///   only selected notes are affected.
///
/// `preview_note_on`/`off` ring edits through the resolved instrument;
/// this module never touches audio state. Returns `Some(name)` when the
/// name field wants a commit via `rename_midi_clip`.
/// The scroll offset that puts `bottom`'s row at the viewport's bottom edge
/// (0 when the viewport is taller than the rows above it).
fn bottom_row_offset(axis: PitchAxis, bottom: u8, viewport_h: f32) -> f32 {
    (axis.span(bottom).1 - viewport_h).max(0.0)
}

/// The note whose row is the bottom of an empty clip's first view: the C of
/// the lowest named note's octave, else of the keyboard's root octave
/// (C4 = 60). `None` for a clip with notes, which centres on them instead.
fn initial_bottom_note(notes_empty: bool, named: &[u8], root_octave: u8) -> Option<u8> {
    if !notes_empty {
        return None;
    }
    let c = match named.iter().min() {
        Some(&low) => low / 12 * 12,
        None => 12 * (root_octave as u32 + 1).min(10) as u8,
    };
    Some(c.max(LOW_NOTE))
}

/// The practice grid's length: two bars of 4/4.
pub const PRACTICE_BEATS: f32 = 8.0;

/// The bare note grid over two bars of `clip`, silent and without the panel around it: the
/// welcome screen's practice area, with no key column. `size` holds the rows from `top_pitch`
/// down. The notes stay inside: the panel scrolls after one that leaves, this does not.
pub fn draw_practice_grid(
    ui: &mut egui::Ui,
    clip: &mut MidiClip,
    top_pitch: u8,
    size: egui::Vec2,
    playhead_beat: Option<f32>,
) {
    const BARS: u32 = 2;
    let meter = TimeSignature::COMMON;
    let beats = PRACTICE_BEATS;
    let project_key = crate::computer_keyboard::DEFAULT_KEY;
    let axis = PitchAxis::for_view(PitchView::Piano, project_key);
    let top = axis.span(top_pitch).0;
    let now = ui.input(|i| i.time);
    let revision = crate::edit_history::edit_revision();
    // reads every note: whichever a drag moves
    let starts: Vec<(u64, f32)> = clip.notes.iter().map(|n| (n.id, n.start_beat)).collect();
    egui::ScrollArea::vertical()
        .id_salt("practice_grid")
        .max_height(size.y)
        .min_scrolled_height(size.y)
        .vertical_scroll_offset(top)
        .scroll_source(egui::scroll_area::ScrollSource::NONE)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            draw_note_grid(
                ui,
                NoteGridCtx {
                    axis,
                    notes: &mut clip.notes,
                    selected_notes: &mut clip.selected_notes,
                    tight_box: &mut clip.tight_box,
                    history: &mut clip.history,
                    default_length: &mut clip.default_length,
                    default_velocity: &mut clip.default_velocity,
                    grid_division: &mut clip.grid_division,
                    next_note_id: &mut clip.next_note_id,
                    ghost_notes: &mut clip.ghost_notes,
                    played: None,
                    loop_start: 0.0,
                    loop_end: beats,
                    snap_enabled: &mut true,
                    mode: EditTool::Edit,
                    lower_lane: &mut clip.lower_lane,
                    content_width: size.x,
                    view: TimelineView::new(BARS as f32, 0.0, meter.bar_beats()),
                    grid_bars: BARS,
                    meter,
                    loop_color: crate::theme::palette().loop_point,
                    ghost_clips: &[],
                    playhead_beat,
                    editor_playhead: 0.0,
                    audible: None,
                    note_name_overrides: &[],
                    note_key: None,
                    project_key,
                    is_note_active: &|_| false,
                    preview_note_on: &mut |_, _| {},
                    preview_note_off: &mut |_| {},
                    now,
                    sounding: &mut Vec::new(),
                    release_at: &mut 0.0,
                    transport_playing: false,
                    key_column: false,
                },
            );
        });
    // The undo steps made here are no edits of the song.
    crate::edit_history::wind_back(revision);
    let lowest = axis.pitch_at_y(top + size.y - 1.0);
    let keep = |n: &mut MidiNote| {
        n.note = n.note.clamp(lowest, top_pitch);
        // A note stretched past the end is cut there; one moved past it is held back.
        let stayed = starts.contains(&(n.id, n.start_beat));
        let room = if stayed { beats - n.start_beat } else { beats };
        n.length_beats = n.length_beats.min(room);
        n.start_beat = n.start_beat.min(beats - n.length_beats);
    };
    // reads every note: whichever a drag moved
    let ids: Vec<u64> = clip.notes.iter().map(|n| n.id).collect();
    edit_notes_if_changed(&mut clip.notes, ids.into_iter().map(|id| (id, keep)));
}

#[allow(clippy::too_many_arguments)]
pub fn draw_panel(
    ui: &mut egui::Ui,
    clip: &mut MidiClip,
    meter: TimeSignature,
    ghost_clips: &[GhostClip],
    playhead_beat: Option<f32>,
    editor_time: EditorTime,
    // How each note plays (`played_notes`), for the played view; `None` draws them as written.
    played: Option<&crate::midi_performance::PlayedNotes>,
    // The song's tempo, for the performance pane's times in milliseconds.
    tempo_bpm: f32,
    automation_library: &[crate::automation::AutomationLibraryClip],
    note_name_overrides: &[crate::clap_host::ClapNoteNameEntry],
    // The computer keyboard's lowest octave: where an empty clip's view opens.
    root_octave: u8,
    // How note names are spelt: `None` is sharps.
    note_key: Option<crate::midi_clip::NoteKey>,
    // The project's key, whatever the spelling: what the note fills are coloured by.
    project_key: crate::midi_clip::NoteKey,
    // The same persistent Snap toggle as the main timeline, by mutable
    // reference so the toolbar button flips the shared state.
    snap_enabled: &mut bool,
    // This window's mode (`EditTool`), kept by the caller per open window.
    mode: &mut EditTool,
    is_note_active: impl Fn(u8) -> bool,
    mut preview_note_on: impl FnMut(u8, u8),
    mut preview_note_off: impl FnMut(u8),
) -> PanelResult {
    // A generator clip's notes are its renderer's; its editor is not this one.
    debug_assert!(
        clip.generator.is_none(),
        "the piano roll got a generator clip"
    );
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
    let tool = draw_toolbar(ui, clip, snap_enabled, mode, note_name_overrides);
    // Built once per frame, after the toolbar: a tab clicked now shows now.
    let pitch_view = shown_pitch_view(clip, note_name_overrides);
    let axis = PitchAxis::for_view(pitch_view, project_key);
    // Undo, a tab switch or a key change can leave a locked note in the selection.
    retain_editable(&mut clip.selected_notes, &clip.notes, axis);
    let pane_view = performance_pane::PaneView {
        performance: &clip.performance,
        skips_midi_effects: clip.skips_midi_effects,
        tempo_bpm,
    };
    let pane_shown = clip.generator.is_none() && clip.show_performance_pane;
    let (mut body, pane_output) = performance_pane::overlay(ui, pane_view, pane_shown);
    let pane_edit = pane_output.and_then(|output| {
        result.print = output.print;
        output.edit
    });
    if let Some(edit) = pane_edit {
        // One undo step per gesture, opened at its start.
        if edit.edge != crate::edit_history::GestureEdge::Continue {
            let before = clip.history_entry();
            clip.history.push(before);
        }
        clip.performance = edit.performance;
        clip.skips_midi_effects = edit.skips_midi_effects;
    }
    // The played view only while it is on and the panel changes notes.
    let played = played.filter(|_| clip.show_played_view && !clip.performance.is_neutral());
    // The grid, its rulers and lanes take the whole width, under the pane.
    let ui = &mut body;
    let beats_per_bar_f = meter.bar_beats();
    let natural_length = clip.length_beats(beats_per_bar_f);
    tool.into_iter()
        .for_each(|t| t.apply(clip, meter, quantize_dialog::saved(ui.ctx())));
    handle_edit_shortcuts(
        ui,
        axis,
        clip,
        mode,
        meter,
        now,
        &mut sounding,
        &mut release_at,
        &mut preview_note_on,
        &mut preview_note_off,
    );
    quantize_dialog::show(ui.ctx(), clip, meter);
    // A paste or an undo in the shortcuts above may have brought one back.
    retain_editable(&mut clip.selected_notes, &clip.notes, axis);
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
        tight_box,
        ghost_notes,
        loop_start,
        loop_end,
        automation_lanes,
        lower_lane,
        play_range,
        editor_playhead,
        ..
    } = clip;

    // This clip's own extent, rounded up to a bar, plus overscroll room.
    // reads every note: the clip's extent counts locked notes too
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
    let lane_height = if matches!(lower_lane, LowerLane::Automation(_)) {
        AUTOMATION_LANE_HEIGHT
    } else {
        VELOCITY_LANE_HEIGHT
    };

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
    let grid_bars = total_bars.ceil() as u32;

    let (editor_ruler_rect, ruler_seek) = draw_editor_ruler(
        ui,
        EditorRulerCtx {
            content_width,
            view,
            total_bars,
            meter,
            grid_division: *grid_division,
            snap_enabled: *snap_enabled,
            natural_length,
            time: editor_time,
            playhead_beat,
            play_range,
            editor_playhead,
        },
    );
    result.seek_to = ruler_seek;
    let (ruler_grid_rect, loop_drag_started_from) = draw_loop_ruler(
        ui,
        content_width,
        view,
        LoopRulerCtx {
            loop_start,
            loop_end,
            grid_division: *grid_division,
            meter,
            snap_enabled: *snap_enabled,
        },
    );
    if let Some(markers) = loop_drag_started_from {
        history.push(UndoSnapshot {
            notes: Vec::clone(notes),
            selected: selected_notes.clone(),
            loop_markers: Some(markers),
            performance: None,
        });
    }
    let loop_color = crate::theme::palette().loop_point;

    // Ctrl+scroll zooms, middle-drag pans, as on the track lanes. Called
    // before `scroll_area.show`, which consumes scroll input for vertical
    // scrolling; from inside it a Ctrl+scroll silently panned instead.
    // The area spans the whole note-grid region.
    let note_area_rect = egui::Rect::from_min_max(
        egui::pos2(ruler_grid_rect.left(), editor_ruler_rect.top()),
        egui::pos2(ruler_grid_rect.right(), ui.max_rect().bottom()),
    );
    // Over the performance pane (a layer above) the wheel and the middle button are the pane's:
    // a middle-drag counts by where it was pressed.
    let press = ui.input(|i| i.pointer.press_origin());
    let pressed_on_roll = press.is_some_and(|p| ui.ctx().layer_id_at(p) == Some(ui.layer_id()));
    if let Some(factor) =
        key_zoom_factor(ui.ctx()).filter(|_| !ui.ctx().egui_wants_keyboard_input())
    {
        let (mut visible, min) = (*visible_bars * beats_per_bar_f, 0.5 * beats_per_bar_f);
        zoom_span_around_centre(total_beats_val, min, factor, &mut visible, scroll_beats);
        *visible_bars = visible / beats_per_bar_f;
    }
    if ui.rect_contains_pointer(zoom_area(note_area_rect)) {
        apply_timeline_zoom(
            ui.ctx(),
            note_area_rect,
            total_bars,
            beats_per_bar_f,
            0.5,
            visible_bars,
            scroll_beats,
        );
    }
    if pressed_on_roll {
        apply_timeline_pan(
            ui.ctx(),
            note_area_rect,
            total_bars,
            beats_per_bar_f,
            *visible_bars,
            scroll_beats,
        );
    }
    // `apply_timeline_pan` moves only the time axis; nudge the scroll
    // area's offset too so a middle-drag pans both axes.
    if let Some(delta_y) = middle_drag(ui.ctx(), note_area_rect)
        .map(|d| d.y)
        .filter(|_| pressed_on_roll)
    {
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
            if let Some(GridScroll { id, .. }) = grid_scroll(ui) {
                if let Some(mut state) = egui::scroll_area::State::load(ui.ctx(), id) {
                    state.offset.y = (state.offset.y - delta_y).max(0.0);
                    state.store(ui.ctx(), id);
                }
            }
        }
    }
    // Laid out bottom-up: the scrollbar row and the lower lane claim their height first and the
    // note grid takes exactly what is left, so no hand-typed reserve can fall out of step with
    // egui's spacing or fonts.
    let lane_id = ui.id().with("piano_roll_velocity_lane");
    let scroll_key = grid_scroll_key(ui);
    // The tab the grid last drew and where it was scrolled: a switch needs both.
    let tab_id = ui.id().with("piano_roll_pitch_view");
    let seen_tab = ui.memory(|m| m.data.get_temp::<(PitchView, f32)>(tab_id));
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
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

        draw_lower_lane(
            ui,
            LowerLaneCtx {
                lane_id,
                axis,
                notes: &mut *notes,
                selected_notes: &mut *selected_notes,
                history: &mut *history,
                default_velocity: &mut *default_velocity,
                grid_division: &mut *grid_division,
                snap_enabled: &mut *snap_enabled,
                midi_clip_id: clip.id,
                automation_lanes: &mut *automation_lanes,
                lower_lane: &mut *lower_lane,
                automation_library,
                result: &mut result,
                content_width,
                lane_height,
                view,
                grid_bars,
                meter,
                played,
                edits: mode.edits(),
            },
        );
        ui.separator();

        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            let mut scroll_area = egui::ScrollArea::vertical().id_salt("piano_roll_scroll");
            let viewport_h = ui.available_height();
            if *needs_scroll_reset {
                // Centre the initial view on the first notes. An empty clip opens with
                // the C of the keyboard's root octave (or of the lowest named note's
                // octave) as its bottom row.
                let named: Vec<u8> = note_name_overrides
                    .iter()
                    .filter(|e| (0..=127).contains(&e.key))
                    .map(|e| e.key as u8)
                    .collect();
                let default_offset = if let Some(bottom) =
                    initial_bottom_note(notes.is_empty(), &named, root_octave)
                {
                    bottom_row_offset(axis, bottom, viewport_h)
                } else {
                    // reads every note: the opening view centres on all of them
                    let center_note = notes
                        .iter()
                        .map(|n| n.start_beat)
                        .fold(None, |min: Option<f32>, s| {
                            Some(min.map_or(s, |m| m.min(s)))
                        })
                        .map(|min_start| {
                            // reads every note: as above
                            let first: Vec<u8> = notes
                                .iter()
                                .filter(|n| (n.start_beat - min_start).abs() < 1e-3)
                                .map(|n| n.note)
                                .collect();
                            (first.iter().map(|&n| n as u32).sum::<u32>()
                                / first.len().max(1) as u32) as u8
                        })
                        .unwrap_or(67);
                    (axis.span(center_note).0 - viewport_h / 2.0).max(0.0)
                };
                scroll_area = scroll_area.vertical_scroll_offset(default_offset);
                *needs_scroll_reset = false;
            } else if let Some((was, offset)) = seen_tab.filter(|(was, _)| *was != pitch_view) {
                // A tab switch keeps the pitch at the viewport's centre: read under the old
                // axis, placed under the new one.
                let centre =
                    PitchAxis::for_view(was, project_key).y_on(offset + viewport_h / 2.0, axis);
                scroll_area =
                    scroll_area.vertical_scroll_offset((centre - viewport_h / 2.0).max(0.0));
            }
            let grid = scroll_area.show(ui, |ui| {
                draw_note_grid(
                    ui,
                    NoteGridCtx {
                        axis,
                        notes: &mut *notes,
                        selected_notes: &mut *selected_notes,
                        tight_box: &mut *tight_box,
                        history: &mut *history,
                        default_length: &mut *default_length,
                        default_velocity: &mut *default_velocity,
                        grid_division: &mut *grid_division,
                        next_note_id: &mut *next_note_id,
                        ghost_notes: &mut *ghost_notes,
                        played,
                        loop_start: *loop_start,
                        loop_end: *loop_end,
                        snap_enabled: &mut *snap_enabled,
                        mode: *mode,
                        lower_lane: &mut *lower_lane,
                        content_width,
                        view,
                        grid_bars,
                        meter,
                        loop_color,
                        ghost_clips,
                        playhead_beat,
                        editor_playhead: *editor_playhead,
                        audible: editor_time.audible,
                        note_name_overrides,
                        note_key,
                        project_key,
                        is_note_active: &is_note_active,
                        preview_note_on: &mut preview_note_on,
                        preview_note_off: &mut preview_note_off,
                        now,
                        sounding: &mut sounding,
                        release_at: &mut release_at,
                        transport_playing: editor_time.transport_playing,
                        key_column: true,
                    },
                )
            });
            (result.held_piano_key, result.listened) = grid.inner;
            #[cfg(test)]
            performance_pane::GEOMETRY.note(ui.ctx(), "grid_viewport", grid.inner_rect);
            let offset = grid.state.offset.y;
            ui.memory_mut(|m| m.data.insert_temp(tab_id, (pitch_view, offset)));
            let scroll = GridScroll {
                id: grid.id,
                visible_h: grid.inner_rect.height(),
            };
            ui.memory_mut(|m| m.data.insert_temp(scroll_key, scroll));
        });
    });

    ui.memory_mut(|m| {
        m.data.insert_temp(preview_id, sounding);
        m.data.insert_temp(preview_id.with("release"), release_at);
    });

    result
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod pointer_and_key_tests;

#[cfg(test)]
mod scale_tab_tests;

#[cfg(test)]
mod selection_box_tests;

#[cfg(test)]
mod tools_menu_tests;

#[cfg(test)]
mod pitch_tabs_tests;

#[cfg(test)]
mod lock_tests;

#[cfg(test)]
mod paint_mode_tests;

#[cfg(test)]
mod cut_mode_tests;

#[cfg(test)]
mod vertical_middle_drag_scroll_id_tests;

#[cfg(test)]
mod note_value_lane_tests;

#[cfg(test)]
mod performance_pane_tests;
