use crate::span_edit::SnapGrid;
use crate::time_signature::TimeSignature;
use crate::ui::icons;
use std::collections::HashSet;

mod edit_ops;

use crate::midi_clip::{
    note_name_in_key, note_name_override, pitch_class_name_in_key, LowerLane, MidiAutomationLane,
    MidiAutomationTarget, MidiClip, MidiNote, NoteExpression, NoteExpressionKind, UndoSnapshot,
};
use edit_ops::*;

use eframe::egui;

use crate::ui::tracks::{edge_grab_inside, EdgeGrab};
use crate::ui::undo_redo_controls;
use crate::ui::{
    apply_timeline_pan, apply_timeline_zoom, draw_beat_grid, draw_horizontal_scrollbar,
    draw_playhead, grid_snap_controls, preserve_zoom_across_resize, TimelineView, OVERSCROLL_BARS,
};

/// The notes one placement of another clip plays (song beats, as
/// playback expands them) and the shift into the edited clip's local
/// beats, drawn as "ghost notes". See `app_midi::ghost_clips_for`.
#[derive(Clone)]
pub struct GhostClip {
    pub notes: Vec<MidiNote>,
    pub transpose_beats: f32,
}

/// Every piano-roll shortcut, for the F1 help window and
/// `help/PianoRollShortcuts.md` (kept in sync by hand). A key in braces
/// follows the control scheme (`shortcut_keys`): the Controls dialog's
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
        "Selecting notes",
        &[
            ("Click", "Select a note, clearing any other selection"),
            ("{select}", "Toggle one note into/out of the selection"),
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
            ("{fine_nudge}", "Move the selection a fine step (1/48 beat)"),
            ("Ctrl + Up / Down", "Move the selection one octave"),
            ("Alt + Q", "Quantize selected notes' start to the grid"),
            ("Ctrl + G", "Glue touching/overlapping selected notes"),
            ("Ctrl + L", "Quick legato: stretch to meet the next selected note"),
            ("Ctrl + U", "Quick chop: split by the grid"),
            ("{copy}", "Drag the selected notes as a copy"),
            ("{snap}", "Ignore the grid while dragging"),
            ("Alt + V", "Toggle ghost notes"),
            ("Alt + S", "Toggle snap to grid (Option + S on a Mac); the same Snap as the Tracks pane"),
            ("{delete}", "Delete whatever note(s) it touches, and clears the selection"),
            ("{menu}", "A note's menu (Delete note)"),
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
            ("Space", "Play the selected range, or the clip, from the editor playhead in a loop (the song where the clip is placed, the clip's notes alone elsewhere); stops like the Stop button"),
            ("Ctrl + Space", "Play/stop just this clip, through its own instrument"),
            ("Click a piano key", "Play that note (or drum pad); drag along the keys to glide"),
        ],
    ),
    ("Help", &[("F1", "Show/hide this shortcut list"), ("Esc", "Close this shortcut list")]),
];

/// The F1 shortcut help from `SHORTCUTS`, the window every editor shares
/// (`widgets::shortcuts_window`).
fn draw_shortcuts_help(ctx: &egui::Context, open: &mut bool) {
    crate::ui::shortcuts_window(ctx, "piano_roll", "Piano Roll Shortcuts", open, SHORTCUTS);
}

/// The piano roll window's inner size, when it opens and when a generator bakes into it.
pub(crate) const WINDOW_SIZE: egui::Vec2 = egui::vec2(700.0, 560.0);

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
/// Visible pitch range: C0 up to MIDI's ceiling (127, G9).
const LOW_NOTE: u8 = 12; // C0
const HIGH_NOTE: u8 = 127; // G9, the actual top of standard MIDI

use crate::ui::{is_black_key, BLACK_KEY, WHITE_KEY};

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
        loop_markers: None,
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

/// The key-column key the mouse holds: while the primary button, pressed
/// on the visible key column, stays down, the key under the pointer. Off
/// the column it is `None`, so sliding along the keys glides from key to
/// key and sliding away releases.
fn held_key_pitch(
    pressed_on_keys: bool,
    pointer: Option<egui::Pos2>,
    keys_visible: egui::Rect,
    keys_top: f32,
) -> Option<u8> {
    let pos = pointer.filter(|p| pressed_on_keys && keys_visible.contains(*p))?;
    let row = ((pos.y - keys_top) / ROW_H).floor() as i32;
    let note = HIGH_NOTE as i32 - row;
    (LOW_NOTE as i32..=HIGH_NOTE as i32)
        .contains(&note)
        .then_some(note as u8)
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
    /// The key-column key the mouse holds down this frame, if any. The
    /// caller sounds it and releases whatever it held before, so a closed
    /// window or a changed instrument can't strand a note.
    pub held_piano_key: Option<u8>,
}

/// How long an edit's note preview rings before being released; a new
/// edit retriggers it only when the set of pitches changes.
const PREVIEW_HOLD_SECS: f64 = 0.35;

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
        loop_start,
        loop_end,
        ..
    } = clip;
    ui.horizontal(|ui| {
        ui.label("Name");
        let mut output = None;
        crate::ui::flat_field(ui, |ui| {
            let shown = egui::TextEdit::singleline(&mut *name_edit)
                .desired_width(160.0)
                .show(ui);
            let response = shown.response.clone();
            output = Some(shown);
            response
        });
        let output = output.expect("the field was drawn");
        if *name_needs_focus {
            output.response.request_focus();
            let char_count = name_edit.chars().count();
            crate::ui::select_all_text(ui.ctx(), output.response.id, char_count);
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
        if crate::ui::pill_button(ui, icons::KEYBOARD)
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
            loop_markers: Some((*loop_start, *loop_end)),
        }) {
            *notes = prev.notes;
            *selected_notes = prev.selected;
            if let Some((start, end)) = prev.loop_markers {
                *loop_start = start;
                *loop_end = end;
            }
        }
        ui.separator();
        let ghost = crate::ui::pill_toggle(
            ui,
            &format!("{} Ghost notes", icons::GHOST_NOTES),
            *show_ghost_notes,
        );
        if ghost.clicked() {
            *show_ghost_notes = !*show_ghost_notes;
        }
        ghost.on_hover_text(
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
    meter: TimeSignature,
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
    // Typing in the name field must not edit notes: Backspace there would
    // otherwise delete the selection, the arrows would nudge it.
    if ui.ctx().wants_keyboard_input() {
        return;
    }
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
                crate::controls::current().precision().held(&i.modifiers),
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
        duplicate_notes(notes, selected_notes, next_note_id, meter.bar_beats());
    }
    if quantize_pressed && !selected_notes.is_empty() {
        push_undo(notes, selected_notes, history);
        quantize_notes(notes, selected_notes, SnapGrid::new(*grid_division, meter));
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
        let pitches = shift_selected_pitches(notes, selected_notes, delta);
        let edge = if delta > 0 {
            pitches.last()
        } else {
            pitches.first()
        };
        if let Some(&edge) = edge {
            scroll_to_reveal(ui, edge, viewport_h);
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
        // The precision modifier swaps the grid step for a fine one, unsnapped.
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
                egui::FontId::proportional(9.0),
                start_color,
            );
        }
        response.on_hover_text(format!(
            "Loop start: {:.2} beats. Drag right to play the part before it once, then loop \
             from here to the loop end (at least {} beat)",
            loop_start,
            crate::midi_clip::MIN_LOOP_BEATS
        ));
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
            egui::FontId::proportional(9.0),
            loop_color,
        );
    }
    response.on_hover_text(if *loop_end > 0.0 {
        format!(
            "Loop end: {:.2} beats. Stretching this clip in the Tracks view plays it up to \
             here once, then repeats [{:.2}, {:.2}). Drag back to the left margin to remove \
             the loop",
            loop_end, loop_start, loop_end
        )
    } else {
        "Drag right to mark a loop end: stretching this clip in the Tracks view will then \
         repeat it to fill the block"
            .to_string()
    });
    (ruler_grid_rect, drag_started.then_some(before))
}

/// Whether a note's name fits inside its rect: at least 2 px taller and 4 px
/// wider than the text.
fn note_label_fits(rect: egui::Vec2, text: egui::Vec2) -> bool {
    rect.y >= text.y + 2.0 && rect.x >= text.x + 4.0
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
    loop_start: f32,
    loop_end: f32,
    snap_enabled: &'a mut bool,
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
/// Returns the key-column key the mouse holds (`held_key_pitch`).
fn draw_note_grid(ui: &mut egui::Ui, ctx: NoteGridCtx<'_>) -> Option<u8> {
    let NoteGridCtx {
        notes,
        selected_notes,
        history,
        default_length,
        default_velocity,
        grid_division,
        next_note_id,
        show_ghost_notes,
        loop_start,
        loop_end,
        snap_enabled,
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
    let white_key_color = WHITE_KEY;
    let black_key_color = BLACK_KEY;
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
                    .unwrap_or_else(|| note_name_in_key(note, note_key)),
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
    let selected_color = crate::theme::palette().selection_fill;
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
            crate::theme::palette().selection_stroke
        } else {
            visuals.extreme_bg_color
        };
        grid_painter.rect_stroke(r, 2.0, egui::Stroke::new(1.0_f32, stroke_color));
        let label = note_name_override(n.note, note_name_overrides)
            .map(str::to_string)
            .unwrap_or_else(|| pitch_class_name_in_key(n.note, note_key));
        let galley = grid_painter.layout_no_wrap(
            label,
            egui::FontId::proportional(9.0),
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
    let drag_id = ui.id().with("piano_roll_drag_state");
    let select_box = crate::ui::SelectBox::new(ui.id().with("piano_roll_select_box"));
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
        pressed_on_keys,
        ui.input(|i| i.pointer.interact_pos()),
        keys_visible,
        full_rect.top(),
    );
    if let Some(note) = held_key {
        let row_top = full_rect.top() + (HIGH_NOTE as i32 - note as i32) as f32 * ROW_H;
        ui.painter().rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(full_rect.left(), row_top),
                egui::vec2(KEY_COL_WIDTH, ROW_H),
            ),
            0.0,
            crate::theme::palette().selection_stroke.gamma_multiply(0.8),
        );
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
                egui::Stroke::new(1.5_f32, color),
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
                matches!(
                    edge_grab_inside(left_x, right_x, pos.x),
                    Some(EdgeGrab::Left | EdgeGrab::Right)
                )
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
                    let n = notes[idx].clone();
                    let left_edge_x = view.beat_to_x(grid_rect, n.start_beat);
                    let right_edge_x = view.beat_to_x(grid_rect, n.start_beat + n.length_beats);
                    push_undo(notes, selected_notes, history);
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
                    // The same capped, proportional edge zones as a
                    // placed clip, so a short note is mostly body.
                    let grab = edge_grab_inside(left_edge_x, right_edge_x, pos.x);
                    let state = if grab == Some(EdgeGrab::Right) {
                        resize_set(ResizeEdge::Right)
                    } else if grab == Some(EdgeGrab::Left) {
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

    if response.dragged() && primary_drag {
        if let Some(Some(state)) = ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id)) {
            if let (Some(press), Some(cur)) = (
                ui.input(|i| i.pointer.press_origin()),
                ui.input(|i| i.pointer.interact_pos()),
            ) {
                let delta = cur - press;
                // The precision modifier bypasses snapping for the drag, read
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
                        for (id, new_start, new_length) in resolved {
                            if let Some(n) = notes.iter_mut().find(|n| n.id == id) {
                                n.start_beat = new_start;
                                n.set_length(new_length);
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
                            let starts = if move_x {
                                let originals: Vec<(u64, f32)> =
                                    move_set.iter().map(|(id, s, _)| (*id, *s)).collect();
                                move_starts(
                                    &originals,
                                    delta_beats,
                                    SnapGrid::new(*grid_division, meter),
                                    effective_snap,
                                )
                            } else {
                                Vec::new()
                            };
                            for (id, orig_start, orig_note) in &move_set {
                                if let Some(n) = notes.iter_mut().find(|n| n.id == *id) {
                                    n.start_beat = starts
                                        .iter()
                                        .find(|(sid, _)| sid == id)
                                        .map_or(*orig_start, |(_, s)| *s);
                                    n.note = if move_y {
                                        (*orig_note as i32 - delta_rows)
                                            .clamp(LOW_NOTE as i32, HIGH_NOTE as i32)
                                            as u8
                                    } else {
                                        *orig_note
                                    };
                                }
                            }
                            // Ring the grabbed note while its pitch changes, but
                            // only when it moves alone: a group sweeping over the
                            // grid stays silent.
                            if move_y && move_set.len() == 1 {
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

    // A press on empty grid space that ends as a click, by egui's rules or
    // by not travelling far enough for a box-select.
    let mut empty_space_click: Option<egui::Pos2> = None;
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
        if let Some(anchor) = select_box.anchor(ui.ctx()) {
            let cur = ui.input(|i| i.pointer.interact_pos());
            let released = cur.map(|cur| select_box.release(ui.ctx(), cur));
            match released {
                // Too short for a box: it was a click on empty space.
                Some(None) => empty_space_click = Some(anchor),
                Some(Some(box_rect)) => {
                    // Any overlap with a note's rect selects it, not just its
                    // start point.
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
                }
                None => select_box.cancel(ui.ctx()),
            }
        }
    }

    if response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            if pos.x >= grid_rect.left() {
                if let Some(idx) = hit_test(pos, notes) {
                    *default_length = notes[idx].length_beats;
                    let id = notes[idx].id;
                    if toggle_held {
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
    // One click on empty space both drops any selection and places a note
    // (with the last-used length and velocity). The undo snapshot is taken
    // first, so one Undo restores the selection too.
    if let Some(pos) = empty_space_click {
        let beat = snap_place(
            view.x_to_beat(grid_rect, pos.x),
            SnapGrid::new(*grid_division, meter),
        );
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
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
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
    if let Some(pos) = pointer_pos.filter(|p| full_rect.contains(*p)) {
        let hit_idx = hit_test(pos, notes);
        if eraser {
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
        } else if secondary_pressed_now {
            if let Some(idx) = hit_idx {
                ui.data_mut(|d| d.insert_temp(menu_id, (notes[idx].id, pos)));
                menu_opened_now = true;
            }
        }
    }
    if let Some((note_id, pos)) = ui.data(|d| d.get_temp::<(u64, egui::Pos2)>(menu_id)) {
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
        let menu_rect = area.response.rect;
        let (pressed_outside, escape) = ui.input(|i| {
            let outside = i
                .pointer
                .interact_pos()
                .is_some_and(|p| !menu_rect.contains(p));
            (
                i.pointer.any_pressed() && outside,
                i.key_pressed(egui::Key::Escape),
            )
        });
        if close || escape || (pressed_outside && !menu_opened_now) {
            ui.data_mut(|d| d.remove::<(u64, egui::Pos2)>(menu_id));
        }
    }
    held_key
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
    lower_lane: &'a mut LowerLane,
    automation_library: &'a [crate::automation::AutomationLibraryClip],
    result: &'a mut PanelResult,
    content_width: f32,
    lane_height: f32,
    view: TimelineView,
    grid_bars: u32,
    meter: TimeSignature,
}

/// The last press on a value bar, to tell the second press of a double-click from a new gesture.
#[derive(Clone)]
struct NoteLaneLastPress {
    id: u64,
    time: f64,
}

/// egui's default `max_double_click_delay`.
const DOUBLE_CLICK_WINDOW_SECS: f64 = 0.3;

/// What one drag on a note-value lane started from: the note under the pointer
/// and the start value of every note that moves with it.
#[derive(Clone)]
struct NoteLaneDrag {
    dragged: u64,
    dragged_start: f32,
    starts: Vec<(u64, f32)>,
    /// Each moved note's curve of the lane's kind as the press found it; every
    /// frame shifts these, so a drag back restores them exactly.
    curves: Vec<(u64, Option<NoteExpression>)>,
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

/// The Release, Pan, Tuning, Pressure and Brightness lanes: one value per note, drawn as a
/// bar, dragged like the Velocity lane's. A drag on a selected note moves every
/// selected note by the same delta; a double-click resets to the default.
#[allow(clippy::too_many_arguments)]
fn draw_note_value_lane(
    ui: &mut egui::Ui,
    lane: LowerLane,
    lane_response: &egui::Response,
    grid_rect: egui::Rect,
    painter: &egui::Painter,
    notes: &mut [MidiNote],
    selected_notes: &HashSet<u64>,
    history: &mut crate::edit_history::EditHistory<UndoSnapshot>,
    view: TimelineView,
    lane_height: f32,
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
    // Selected notes last so they draw over their neighbours.
    let mut order: Vec<&MidiNote> = notes.iter().collect();
    order.sort_by_key(|n| selected_notes.contains(&n.id));
    for n in order {
        let x = view.beat_to_x(grid_rect, n.start_beat);
        if x < grid_rect.left() - 4.0 || x > grid_rect.right() + 4.0 {
            continue;
        }
        let value = lane_value(lane, n);
        let drawn = value.clamp(lo, hi);
        let color = if selected_notes.contains(&n.id) {
            palette.selection_fill
        } else {
            palette.clip_fill
        };
        let (base_y, y) = if bipolar {
            (centre_y, centre_y - drawn / hi * lane_height * 0.5)
        } else {
            (
                grid_rect.bottom(),
                grid_rect.bottom() - (drawn - lo) / (hi - lo) * lane_height,
            )
        };
        if value == default && matches!(lane, LowerLane::Expression(_)) {
            // No bar to draw: a tick keeps the note's x visible.
            painter.rect_filled(
                egui::Rect::from_center_size(egui::pos2(x, y), egui::vec2(8.0, 2.0)),
                0.0,
                palette.ghost_note,
            );
            continue;
        }
        let bar = egui::Rect::from_x_y_ranges((x - 2.0)..=(x + 2.0), y.min(base_y)..=y.max(base_y));
        painter.rect_filled(bar, 1.0, color);
        if let Some(curve) = lane_curve(lane, n).filter(|c| c.points.len() > 1) {
            // The step curve as playback sends it: each value holds to the next point.
            let y_of = |v: f32| {
                let v = v.clamp(lo, hi);
                if bipolar {
                    centre_y - v / hi * lane_height * 0.5
                } else {
                    grid_rect.bottom() - (v - lo) / (hi - lo) * lane_height
                }
            };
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

    let drag_id = ui.id().with("note_value_lane_drag");
    let (pos, pressed, held, precise) = ui.input(|i| {
        (
            i.pointer.interact_pos(),
            i.pointer.button_pressed(egui::PointerButton::Primary),
            i.pointer.button_down(egui::PointerButton::Primary),
            crate::controls::current().precision().held(&i.modifiers),
        )
    });
    let note_under = |notes: &[MidiNote], x: f32| {
        let beat = view.x_to_beat(grid_rect, x);
        notes
            .iter()
            .rev()
            .filter(|n| beat >= n.start_beat && beat < n.start_beat + n.length_beats)
            .max_by_key(|n| selected_notes.contains(&n.id))
            .map(|n| n.id)
    };
    // The notes a gesture on `id` reaches: the whole selection when `id` is in it.
    let group = |notes: &[MidiNote], id: u64| -> Vec<(u64, f32)> {
        let in_selection = selected_notes.contains(&id);
        notes
            .iter()
            .filter(|n| n.id == id || (in_selection && selected_notes.contains(&n.id)))
            .map(|n| (n.id, lane_value(lane, n)))
            .collect()
    };

    if let Some(pos) = pos.filter(|p| p.x >= grid_rect.left()) {
        if lane_response.double_clicked() {
            // The press before this click's release opened the undo step.
            if let Some(id) = note_under(notes, pos.x) {
                for (gid, _) in group(notes, id) {
                    if let Some(n) = notes.iter_mut().find(|n| n.id == gid) {
                        set_lane_value(lane, n, default);
                    }
                }
            }
            ui.memory_mut(|m| m.data.remove::<NoteLaneDrag>(drag_id));
            return;
        }
        if pressed && lane_response.is_pointer_button_down_on() {
            if let Some(id) = note_under(notes, pos.x) {
                let starts = group(notes, id);
                // The second press of a double-click joins the step the first
                // opened (the first press already set the value under the pointer).
                let now = ui.input(|i| i.time);
                let last = ui.memory(|m| m.data.get_temp::<NoteLaneLastPress>(drag_id));
                let folds =
                    last.is_some_and(|l| l.id == id && now - l.time < DOUBLE_CLICK_WINDOW_SECS);
                if !folds {
                    push_undo(notes, selected_notes, history);
                }
                let press = NoteLaneLastPress { id, time: now };
                ui.memory_mut(|m| m.data.insert_temp(drag_id, press));
                let dragged_start = starts
                    .iter()
                    .find(|(gid, _)| *gid == id)
                    .map_or(default, |(_, v)| *v);
                let curves = starts
                    .iter()
                    .filter_map(|(gid, _)| notes.iter().find(|n| n.id == *gid))
                    .map(|n| (n.id, lane_curve(lane, n).cloned()))
                    .collect();
                let drag = NoteLaneDrag {
                    dragged: id,
                    dragged_start,
                    starts,
                    curves,
                };
                ui.memory_mut(|m| m.data.insert_temp(drag_id, drag));
            }
        }
    }
    let Some(drag) = ui.memory(|m| m.data.get_temp::<NoteLaneDrag>(drag_id)) else {
        return;
    };
    if !held {
        ui.memory_mut(|m| m.data.remove::<NoteLaneDrag>(drag_id));
        return;
    }
    let Some(pos) = pos else { return };
    let target = lane_value_at(lane, pos.y, grid_rect, precise);
    let delta = target - drag.dragged_start;
    for (id, start) in &drag.starts {
        if let Some(n) = notes.iter_mut().find(|n| n.id == *id) {
            let v = if *id == drag.dragged {
                target
            } else {
                start + delta
            };
            let curve = drag.curves.iter().find(|(c, _)| c == id).map(|(_, c)| c);
            match (lane, curve) {
                (LowerLane::Expression(k), Some(curve)) => {
                    // Put the press-time curve back, then move all of it by the
                    // start's change.
                    n.expressions.retain(|e| e.kind != k);
                    n.expressions.extend(curve.clone());
                    let (lo, hi) = lane_range(lane);
                    n.shift_expression(k, v.clamp(lo, hi) - *start);
                }
                _ => set_lane_value(lane, n, v),
            }
        }
    }
    if let Some(n) = notes.iter().find(|n| n.id == drag.dragged) {
        ui.painter().text(
            pos + egui::vec2(14.0, -16.0),
            egui::Align2::LEFT_BOTTOM,
            lane_readout(lane, lane_value(lane, n)),
            egui::FontId::proportional(11.0),
            ui.visuals().strong_text_color(),
        );
    }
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
        lower_lane,
        automation_library,
        result,
        content_width,
        lane_height,
        view,
        grid_bars,
        meter,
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
        ui.memory_mut(|m| m.toggle_popup(mode_popup_id));
    }
    crate::ui::picker_popup(ui, mode_popup_id, &mode_button, 120.0, |ui| {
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
                .on_hover_text(
                    "Hidden: 0 and 32 Bank Select, 6 and 38 Data Entry, 96-101 RPN/NRPN \
                 selects and increments, 120-127 channel mode messages.",
                )
                .clicked()
                && other.is_none()
            {
                picked = Some(number);
            }
            if crate::ui::flat_field(ui, |ui| {
                ui.add(egui::DragValue::new(&mut number).range(0..=127))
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
        egui::Stroke::new(1.5_f32, egui::Color32::from_gray(90)),
    );

    match *lower_lane {
        LowerLane::Release | LowerLane::Expression(_) => draw_note_value_lane(
            ui,
            *lower_lane,
            &lane_response,
            lane_grid_rect,
            &lane_painter,
            notes,
            selected_notes,
            history,
            view,
            lane_height,
        ),
        LowerLane::Velocity => {
            let accent = crate::theme::palette().clip_fill;
            let selected_color = crate::theme::palette().selection_fill;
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
            // convention a knob uses (`ui/widgets/knob.rs`'s `knob_control_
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
        LowerLane::Automation(target) => {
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
                crate::theme::palette().waveform_selected,
                true,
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
                            clip.editable_points(),
                            map.window(),
                            &beat_to_x,
                            &value_to_y,
                            Some(*pos),
                        ) {
                            return Some((inst.id, hit.point_id, false));
                        }
                        crate::ui::automation_ui::end_point_near(
                            clip.editable_points(),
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
                                clip.editable_points(),
                                &beat_to_x,
                                &value_to_y,
                                *pos,
                            ) <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE;
                            near_curve
                                .then(|| {
                                    crate::ui::automation_ui::segment_at(
                                        clip.editable_points(),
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

            let click = crate::ui::tracks::lane_click(
                ui,
                lane_response.id,
                &lane_response,
                view,
                lane_grid_rect,
                *grid_division,
                |beat| {
                    crate::ui::tracks::hit_test_body(
                        instances,
                        beat,
                        |inst: &crate::AutomationClipInstance| {
                            inst.effective_length(automation_library)
                        },
                    )
                },
            );
            if click.is_double() {
                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                    if let Some((inst, clip, map)) = crate::ui::tracks::automation_instance_at(
                        view,
                        lane_grid_rect,
                        instances,
                        automation_library,
                        pos,
                    ) {
                        match crate::ui::tracks::classify_automation_double_click(
                            clip,
                            &map,
                            pos,
                            crate::ui::tracks::automation_point_snap(
                                lane_grid,
                                effective_snap,
                                inst,
                            ),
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
            } else if click.is_single() {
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
            if lane_response.secondary_clicked() && crate::ui::automation_ui::rmb_deletes(ui) {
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
                            clip.editable_points(),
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
                                    effective_snap,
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
                                        crate::ui::tracks::automation_point_snap(
                                            lane_grid,
                                            effective_snap,
                                            inst,
                                        ),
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
                        if let Some(l) = automation_lanes.iter_mut().find(|l| l.target == target) {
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
/// the gesture (`before`).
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
) {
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
    }
    if out.remove_range {
        *play_range = None;
    }
}

/// The new ruler row above the loop-marker strip. Returns the row's rect
/// past the key column.
fn draw_editor_ruler(ui: &mut egui::Ui, ctx: EditorRulerCtx<'_>) -> egui::Rect {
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
            playhead_beats: playhead_beat.unwrap_or(*editor_playhead),
            playing: playhead_beat.is_some(),
            visuals: &visuals,
            loop_range: (*play_range)
                .and_then(|(start, end)| crate::loop_range::LoopRange::new(start, end)),
            grid,
            snap,
            greyed: &greyed,
            beat_ticks: true,
            max_beat: Some(natural_length),
            secondary_band: None,
        },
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
    apply_editor_ruler(
        out,
        play_range,
        editor_playhead,
        before,
        grid,
        snap,
        natural_length,
        time.transport_playing,
    );
    rect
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
/// The scroll offset that puts `bottom`'s row at the viewport's bottom edge
/// (0 when the viewport is taller than the rows above it).
fn bottom_row_offset(bottom: u8, viewport_h: f32) -> f32 {
    ((HIGH_NOTE as i32 - bottom as i32 + 1) as f32 * ROW_H - viewport_h).max(0.0)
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

#[allow(clippy::too_many_arguments)]
pub fn draw_panel(
    ui: &mut egui::Ui,
    clip: &mut MidiClip,
    meter: TimeSignature,
    ghost_clips: &[GhostClip],
    playhead_beat: Option<f32>,
    editor_time: EditorTime,
    automation_library: &[crate::automation::AutomationLibraryClip],
    note_name_overrides: &[crate::clap_host::ClapNoteNameEntry],
    // The computer keyboard's lowest octave: where an empty clip's view opens.
    root_octave: u8,
    note_key: Option<crate::midi_clip::NoteKey>,
    // The same persistent Snap toggle as the main timeline, by mutable
    // reference so the toolbar button flips the shared state.
    snap_enabled: &mut bool,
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
    draw_toolbar(ui, clip, snap_enabled, &mut result);
    let beats_per_bar_f = meter.bar_beats();
    let natural_length = clip.length_beats(beats_per_bar_f);
    handle_edit_shortcuts(
        ui,
        clip,
        meter,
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
        loop_start,
        loop_end,
        automation_lanes,
        lower_lane,
        play_range,
        editor_playhead,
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
    let lane_height = if matches!(lower_lane, LowerLane::Automation(_)) {
        AUTOMATION_LANE_HEIGHT
    } else {
        VELOCITY_LANE_HEIGHT
    };
    let mut scroll_area = egui::ScrollArea::vertical()
        .id_salt("piano_roll_scroll")
        .max_height(ui.available_height() - lane_height - 34.0);
    if *needs_scroll_reset {
        // Centre the initial view on the first notes. An empty clip opens with
        // the C of the keyboard's root octave (or of the lowest named note's
        // octave) as its bottom row.
        let named: Vec<u8> = note_name_overrides
            .iter()
            .filter(|e| (0..=127).contains(&e.key))
            .map(|e| e.key as u8)
            .collect();
        let viewport_h = ui.available_height();
        let default_offset = if let Some(bottom) =
            initial_bottom_note(notes.is_empty(), &named, root_octave)
        {
            bottom_row_offset(bottom, viewport_h)
        } else {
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
            ((HIGH_NOTE as i32 - center_note as i32) as f32 * ROW_H - viewport_h / 2.0).max(0.0)
        };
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
    let grid_bars = total_bars.ceil() as u32;

    let editor_ruler_rect = draw_editor_ruler(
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
            notes: notes.clone(),
            selected: selected_notes.clone(),
            loop_markers: Some(markers),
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

    result.held_piano_key = scroll_area
        .show(ui, |ui| {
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
                    loop_start: *loop_start,
                    loop_end: *loop_end,
                    snap_enabled: &mut *snap_enabled,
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
                    is_note_active: &is_note_active,
                    preview_note_on: &mut preview_note_on,
                    preview_note_off: &mut preview_note_off,
                    now,
                    sounding: &mut sounding,
                    release_at: &mut release_at,
                },
            )
        })
        .inner;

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
            lower_lane: &mut *lower_lane,
            automation_library,
            result: &mut result,
            content_width,
            lane_height,
            view,
            grid_bars,
            meter,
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
mod tests;

#[cfg(test)]
mod pointer_and_key_tests;

#[cfg(test)]
mod vertical_middle_drag_scroll_id_tests;

#[cfg(test)]
mod note_value_lane_tests;
