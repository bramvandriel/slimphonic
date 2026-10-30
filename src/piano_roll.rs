use crate::span_edit::SnapGrid;
use crate::time_signature::TimeSignature;
use crate::ui::icons;
use std::collections::HashSet;

mod edit_ops;

use crate::midi_clip::{
    note_name_in_key, note_name_override, pitch_class_name_in_key, LowerLane, MidiAutomationLane,
    MidiAutomationTarget, MidiClip, MidiNote, NoteExpressionKind, UndoSnapshot,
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
}

fn lane_range(lane: LowerLane) -> (f32, f32) {
    match lane {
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
        _ => format!("Vel {}", value.round() as i32),
    }
}

/// The Release, Pan, Tuning and Pressure lanes: one value per note, drawn as a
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
        let color = if selected_notes.contains(&n.id) {
            palette.selection_fill
        } else {
            palette.clip_fill
        };
        let (base_y, y) = if bipolar {
            (centre_y, centre_y - value / hi * lane_height * 0.5)
        } else {
            (
                grid_rect.bottom(),
                grid_rect.bottom() - (value - lo) / (hi - lo) * lane_height,
            )
        };
        if value == default && matches!(lane, LowerLane::Expression(_)) {
            // No bar to draw: a tick keeps the note's x visible.
            painter.rect_filled(
                egui::Rect::from_center_size(egui::pos2(x, base_y), egui::vec2(8.0, 2.0)),
                0.0,
                palette.ghost_note,
            );
            continue;
        }
        let bar = egui::Rect::from_x_y_ranges((x - 2.0)..=(x + 2.0), y.min(base_y)..=y.max(base_y));
        painter.rect_filled(bar, 1.0, color);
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
                let drag = NoteLaneDrag {
                    dragged: id,
                    dragged_start,
                    starts,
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
            set_lane_value(lane, n, v);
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
mod tests {
    use super::edit_ops::tests::note;
    use super::*;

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
                loop_markers: None,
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
                        TimeSignature::COMMON,
                        &[],
                        None,
                        EditorTime::default(),
                        &[],
                        &[],
                        4,
                        None,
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
    fn a_note_clicked_in_at_sixty_percent_of_a_cell_takes_the_left_line_and_at_eighty_the_right() {
        let grid = SnapGrid::new(4, TimeSignature::COMMON);
        assert_eq!(snap_place(3.0 + 0.6 * 0.25, grid), 3.0);
        assert_eq!(snap_place(3.0 + 0.8 * 0.25, grid), 3.25);
        assert_eq!(
            snap(3.0 + 0.6 * 0.25, grid),
            3.25,
            "a move still rounds to nearest"
        );
    }

    #[test]
    fn hover_click_and_drag_sweep_survives_both_lower_lane_modes() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        for target in [
            LowerLane::Velocity,
            LowerLane::Automation(MidiAutomationTarget::ModWheel),
            LowerLane::Release,
            LowerLane::Expression(NoteExpressionKind::Pan),
            LowerLane::Expression(NoteExpressionKind::Tuning),
            LowerLane::Expression(NoteExpressionKind::Pressure),
        ] {
            let ctx = egui::Context::default();
            let mut clip = MidiClip::new(1, "Sweep".to_string());
            clip.notes = vec![note(90, 60, 0.0, 1.0), note(91, 64, 1.0, 2.0)];
            clip.lower_lane = target;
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
                            TimeSignature::COMMON,
                            &[],
                            Some(1.5),
                            EditorTime::default(),
                            &[],
                            &[],
                            4,
                            None,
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
            for y in (10..690).step_by(40) {
                for x in (10..890).step_by(80) {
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
                    TimeSignature::COMMON,
                    &[],
                    None,
                    EditorTime::default(),
                    &[],
                    &[],
                    4,
                    None,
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
mod pointer_and_key_tests {
    use super::edit_ops::tests::note;
    use super::*;
    use std::cell::RefCell;

    /// Drives `draw_panel` through real `ctx.run` frames, recording every
    /// preview note-on it sends.
    struct Harness {
        ctx: egui::Context,
        time: f64,
        snap_enabled: bool,
        modifiers: egui::Modifiers,
        ons: RefCell<Vec<u8>>,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                ctx: egui::Context::default(),
                time: 0.0,
                snap_enabled: true,
                modifiers: egui::Modifiers::NONE,
                ons: RefCell::new(Vec::new()),
            }
        }

        fn frame(&mut self, clip: &mut MidiClip, events: Vec<egui::Event>) -> PanelResult {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                time: Some(self.time),
                events,
                modifiers: self.modifiers,
                ..Default::default()
            };
            let mut result = PanelResult::default();
            let ons = &self.ons;
            let snap_enabled = &mut self.snap_enabled;
            let _ = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    result = draw_panel(
                        ui,
                        clip,
                        TimeSignature::COMMON,
                        &[],
                        None,
                        EditorTime::default(),
                        &[],
                        &[],
                        4,
                        None,
                        snap_enabled,
                        |_note: u8| false,
                        |pitch: u8, _vel: u8| ons.borrow_mut().push(pitch),
                        |_pitch: u8| {},
                    );
                });
            });
            result
        }
    }

    #[test]
    fn an_empty_clip_opens_on_the_c_of_the_named_notes_lowest_octave() {
        assert_eq!(
            initial_bottom_note(true, &(36..=51).collect::<Vec<u8>>(), 4),
            Some(36)
        );
        assert_eq!(initial_bottom_note(true, &[38, 40, 45], 4), Some(36));
    }

    #[test]
    fn an_empty_clip_without_named_notes_opens_on_the_keyboards_root_octave() {
        assert_eq!(initial_bottom_note(true, &[], 4), Some(60));
        assert_eq!(initial_bottom_note(true, &[], 2), Some(36));
    }

    #[test]
    fn a_clip_with_notes_keeps_the_centred_view() {
        assert_eq!(initial_bottom_note(false, &[36, 37], 4), None);
    }

    #[test]
    fn the_bottom_row_offset_puts_the_c_on_the_viewport_floor() {
        let viewport_h = 10.0 * ROW_H;
        let offset = bottom_row_offset(36, viewport_h);
        let row_bottom = (HIGH_NOTE - 36 + 1) as f32 * ROW_H;
        assert_eq!(row_bottom - offset, viewport_h);
        assert_eq!(bottom_row_offset(HIGH_NOTE, 1000.0), 0.0, "never negative");
    }

    #[test]
    fn the_key_column_labels_its_c_rows_by_the_key() {
        use crate::computer_keyboard::KeyboardScale;
        let ctx = crate::fonts::context();
        let mut clip = MidiClip::new(1, "Keys".to_string());
        let mut label_in = |key: Option<crate::midi_clip::NoteKey>| -> (bool, bool) {
            let mut snap_enabled = true;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                ..Default::default()
            };
            // The first pass lays out; the labels are the last pass's.
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_panel(
                        ui,
                        &mut clip,
                        TimeSignature::COMMON,
                        &[],
                        None,
                        EditorTime::default(),
                        &[],
                        &[],
                        4,
                        key,
                        &mut snap_enabled,
                        |_note: u8| false,
                        |_pitch: u8, _vel: u8| {},
                        |_pitch: u8| {},
                    );
                });
            });
            fn painted(shape: &egui::Shape, text: &str) -> bool {
                match shape {
                    egui::Shape::Vec(v) => v.iter().any(|s| painted(s, text)),
                    egui::Shape::Text(t) => t.galley.text() == text,
                    _ => false,
                }
            }
            let has = |text| out.shapes.iter().any(|c| painted(&c.shape, text));
            (has("B#3"), has("C4"))
        };
        // The column labels only the C rows (and `clap.note-name` rows): in C#
        // harmonic minor MIDI 60 is B#, in no key it is C.
        assert_eq!(
            label_in(Some((1, KeyboardScale::HarmonicMinor))),
            (true, false)
        );
        assert_eq!(label_in(None), (false, true));
    }

    #[test]
    fn a_note_shows_its_name_inside_its_rect_and_a_pad_its_pad_name() {
        use crate::computer_keyboard::KeyboardScale;
        fn texts(shape: &egui::Shape, out: &mut Vec<(egui::Pos2, String)>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                egui::Shape::Text(t) => out.push((t.pos, t.galley.text().to_string())),
                _ => {}
            }
        }
        let ctx = crate::fonts::context();
        let grid_labels =
            |key: Option<crate::midi_clip::NoteKey>,
             names: &[crate::clap_host::ClapNoteNameEntry]| {
                let mut clip = MidiClip::new(1, "Keys".to_string());
                clip.notes.push(note(1, 61, 0.0, 2.0));
                clip.selected_notes.clear();
                let mut snap_enabled = true;
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 700.0),
                    )),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        draw_panel(
                            ui,
                            &mut clip,
                            TimeSignature::COMMON,
                            &[],
                            None,
                            EditorTime::default(),
                            &[],
                            names,
                            4,
                            key,
                            &mut snap_enabled,
                            |_note: u8| false,
                            |_pitch: u8, _vel: u8| {},
                            |_pitch: u8| {},
                        );
                    });
                });
                let mut all = Vec::new();
                out.shapes.iter().for_each(|c| texts(&c.shape, &mut all));
                // Right of the key column: the note area, not the key labels.
                all.into_iter()
                    .filter(|(p, _)| p.x > 8.0 + KEY_COL_WIDTH)
                    .map(|(_, t)| t)
                    .collect::<Vec<_>>()
            };
        assert!(grid_labels(None, &[]).contains(&"C#".to_string()));
        assert!(grid_labels(Some((1, KeyboardScale::Major)), &[]).contains(&"Db".to_string()));
        let kick = [crate::clap_host::ClapNoteNameEntry {
            name: "Kick".to_string(),
            port: -1,
            key: 61,
            channel: -1,
        }];
        assert!(grid_labels(None, &kick).contains(&"Kick".to_string()));
    }

    #[test]
    fn a_note_name_needs_room_in_its_rect() {
        let text = egui::vec2(10.0, 11.0);
        assert!(note_label_fits(egui::vec2(40.0, 14.0), text));
        assert!(!note_label_fits(egui::vec2(40.0, 6.0), text));
        assert!(!note_label_fits(egui::vec2(12.0, 14.0), text));
    }

    fn button(pressed: bool, pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn holding(m: crate::controls::Modifier) -> egui::Modifiers {
        use crate::controls::Modifier;
        egui::Modifiers {
            shift: m == Modifier::Shift,
            alt: m == Modifier::Alt,
            ctrl: m == Modifier::Ctrl,
            command: m == Modifier::Ctrl,
            ..Default::default()
        }
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// The clip-local ruler above the loop strip, driven through real
    /// pointer events.
    mod editor_ruler {
        use super::*;

        /// Eight bars long, so a range has room to the right of the click.
        fn long_clip() -> MidiClip {
            let mut clip = MidiClip::new(1, "R".to_string());
            clip.notes.push(note(1, 60, 0.0, 32.0));
            clip
        }

        fn drag(h: &mut Harness, clip: &mut MidiClip, from: egui::Pos2, to: egui::Pos2) {
            h.frame(
                clip,
                vec![egui::Event::PointerMoved(from), button(true, from)],
            );
            h.frame(
                clip,
                vec![egui::Event::PointerMoved(from + egui::vec2(12.0, 0.0))],
            );
            h.frame(clip, vec![egui::Event::PointerMoved(to)]);
            h.frame(clip, vec![button(false, to)]);
        }

        fn click(h: &mut Harness, clip: &mut MidiClip, at: egui::Pos2, primary: bool) {
            let ev = |pressed| egui::Event::PointerButton {
                pos: at,
                button: if primary {
                    egui::PointerButton::Primary
                } else {
                    egui::PointerButton::Secondary
                },
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            h.frame(clip, vec![egui::Event::PointerMoved(at), ev(true)]);
            h.frame(clip, vec![ev(false)]);
        }

        /// The new ruler's row: the first height where a drag makes a range.
        fn ruler_y() -> f32 {
            (0..200)
                .step_by(2)
                .map(|y| y as f32)
                .find(|&y| {
                    let mut h = Harness::new();
                    let mut clip = long_clip();
                    h.frame(&mut clip, Vec::new());
                    drag(
                        &mut h,
                        &mut clip,
                        egui::pos2(300.0, y),
                        egui::pos2(500.0, y),
                    );
                    clip.play_range.is_some()
                })
                .expect("a drag on the ruler creates a range")
        }

        #[test]
        fn a_drag_on_the_ruler_creates_a_snapped_range_and_places_the_playhead_at_its_start() {
            let y = ruler_y();
            let mut h = Harness::new();
            let mut clip = long_clip();
            clip.editor_playhead = 5.0;
            h.frame(&mut clip, Vec::new());
            drag(
                &mut h,
                &mut clip,
                egui::pos2(300.0, y),
                egui::pos2(500.0, y),
            );
            let (start, end) = clip.play_range.expect("a range");
            assert!(end - start >= 1.0, "{start}..{end}");
            assert_eq!((start * 4.0).fract(), 0.0, "snapped: {start}");
            assert_eq!(clip.editor_playhead, start, "stopped: the playhead follows");
        }

        #[test]
        fn a_click_on_the_ruler_places_the_playhead_snapped() {
            let y = ruler_y();
            let mut h = Harness::new();
            let mut clip = long_clip();
            h.frame(&mut clip, Vec::new());
            click(&mut h, &mut clip, egui::pos2(437.0, y), true);
            assert!(clip.editor_playhead > 0.0);
            assert_eq!((clip.editor_playhead * 4.0).fract(), 0.0);
            assert_eq!(clip.play_range, None, "a click makes no range");
        }

        #[test]
        fn a_right_click_on_the_band_removes_the_range_and_beside_it_does_not() {
            let y = ruler_y();
            let mut h = Harness::new();
            let mut clip = long_clip();
            h.frame(&mut clip, Vec::new());
            drag(
                &mut h,
                &mut clip,
                egui::pos2(300.0, y),
                egui::pos2(500.0, y),
            );
            click(&mut h, &mut clip, egui::pos2(850.0, y), false);
            assert!(clip.play_range.is_some(), "off the band nothing happens");
            click(&mut h, &mut clip, egui::pos2(400.0, y), false);
            assert_eq!(clip.play_range, None);
        }

        #[test]
        fn a_range_dragged_past_the_clip_end_stops_there() {
            let y = ruler_y();
            let mut h = Harness::new();
            let mut clip = MidiClip::new(1, "R".to_string());
            h.frame(&mut clip, Vec::new());
            let natural = clip.length_beats(TimeSignature::COMMON.bar_beats());
            drag(
                &mut h,
                &mut clip,
                egui::pos2(100.0, y),
                egui::pos2(890.0, y),
            );
            let (_, end) = clip.play_range.expect("a range");
            assert!(end <= natural, "{end} > {natural}");
        }

        #[test]
        fn the_loop_strip_below_still_sets_the_clip_loop_not_the_play_range() {
            let strip = ruler_y() + crate::RULER_HEIGHT + 7.0;
            let mut h = Harness::new();
            let mut clip = long_clip();
            h.frame(&mut clip, Vec::new());
            drag(
                &mut h,
                &mut clip,
                egui::pos2(8.0 + KEY_COL_WIDTH + 6.0, strip),
                egui::pos2(600.0, strip),
            );
            assert!(clip.loop_end > 0.0);
            assert_eq!(clip.play_range, None);
        }

        #[test]
        fn a_new_range_leaves_the_playhead_while_the_transport_plays() {
            let mut range = None;
            let mut playhead = 3.0;
            let out = crate::ui::RulerOutput {
                range: Some(crate::ui::RangeGesture {
                    begin: false,
                    range: crate::loop_range::LoopRange::new(1.0, 2.0),
                    end: true,
                }),
                ..Default::default()
            };
            let grid = SnapGrid::new(4, TimeSignature::COMMON);
            apply_editor_ruler(out, &mut range, &mut playhead, None, grid, true, 8.0, true);
            assert_eq!(range, Some((1.0, 2.0)));
            assert_eq!(playhead, 3.0);
        }
    }

    /// The loop ruler's two handles, driven through real pointer drags.
    mod loop_ruler {
        use super::*;

        /// The left margin, where an unset marker's handle waits: the
        /// panel margin, the key column, then the handle's radius.
        const MARGIN_X: f32 = 8.0 + KEY_COL_WIDTH + 6.0;

        fn drag(h: &mut Harness, clip: &mut MidiClip, from: egui::Pos2, to: egui::Pos2) {
            h.frame(
                clip,
                vec![egui::Event::PointerMoved(from), button(true, from)],
            );
            h.frame(
                clip,
                vec![egui::Event::PointerMoved(from + egui::vec2(12.0, 0.0))],
            );
            h.frame(clip, vec![egui::Event::PointerMoved(to)]);
            h.frame(clip, vec![button(false, to)]);
        }

        /// The ruler's row, found by dragging from the left margin at
        /// each height until one sets a loop end.
        fn ruler_y() -> f32 {
            (0..200)
                .step_by(2)
                .map(|y| y as f32)
                .find(|&y| {
                    let mut h = Harness::new();
                    let mut clip = MidiClip::new(1, "Loop".to_string());
                    h.frame(&mut clip, Vec::new());
                    drag(
                        &mut h,
                        &mut clip,
                        egui::pos2(MARGIN_X, y),
                        egui::pos2(600.0, y),
                    );
                    clip.loop_end > 0.0
                })
                .expect("a drag from the left margin of the ruler sets a loop end")
        }

        /// What the toolbar's undo does (`draw_toolbar`); the harness
        /// can't hold Ctrl.
        fn undo(clip: &mut MidiClip) {
            let current = UndoSnapshot {
                notes: clip.notes.clone(),
                selected: clip.selected_notes.clone(),
                loop_markers: Some(clip.loop_markers()),
            };
            let prev = clip.history.undo(current).expect("an undo step");
            clip.notes = prev.notes;
            if let Some((start, end)) = prev.loop_markers {
                clip.loop_start = start;
                clip.loop_end = end;
            }
        }

        #[test]
        fn loop_end_then_loop_start_from_the_left_margin_snapped_and_undoable() {
            let y = ruler_y();
            let mut h = Harness::new();
            let mut clip = MidiClip::new(1, "Loop".to_string());
            h.frame(&mut clip, Vec::new());
            drag(
                &mut h,
                &mut clip,
                egui::pos2(MARGIN_X, y),
                egui::pos2(600.0, y),
            );
            let end = clip.loop_end;
            assert!(end >= 1.0, "at least one beat: {end}");
            let step = 1.0 / clip.grid_division as f32;
            assert_eq!((end / step).fract(), 0.0, "snapped to the grid: {end}");
            assert_eq!(clip.loop_start, 0.0);

            // The darker start handle now waits on the same margin; drag
            // it far past the end: it stops a beat before it.
            drag(
                &mut h,
                &mut clip,
                egui::pos2(MARGIN_X, y),
                egui::pos2(880.0, y),
            );
            assert_eq!(clip.loop_end, end, "the end handle stays put");
            assert_eq!(clip.loop_start, end - 1.0, "one beat before the loop end");

            // One undo per marker drag, newest first.
            undo(&mut clip);
            assert_eq!(clip.loop_markers(), (0.0, end));
            undo(&mut clip);
            assert_eq!(clip.loop_markers(), (0.0, 0.0));
            assert!(!clip.history.can_undo(), "exactly one entry per drag");
        }
    }

    /// A clip with two notes placed by real clicks, one above the other
    /// at x = 500 (rows at y = 200 and y = 260).
    fn two_clicked_notes(h: &mut Harness) -> MidiClip {
        let mut clip = MidiClip::new(1, "Drag".to_string());
        h.frame(&mut clip, Vec::new());
        for y in [200.0, 260.0] {
            let pos = egui::pos2(500.0, y);
            h.frame(
                &mut clip,
                vec![egui::Event::PointerMoved(pos), button(true, pos)],
            );
            h.frame(&mut clip, vec![button(false, pos)]);
        }
        assert_eq!(clip.notes.len(), 2, "both clicks must place a note");
        h.ons.borrow_mut().clear();
        clip
    }

    /// Grabs the note at (540, 200) and drags it three rows down.
    fn drag_down_from_upper_note(h: &mut Harness, clip: &mut MidiClip) {
        let from = egui::pos2(540.0, 200.0);
        h.frame(
            clip,
            vec![egui::Event::PointerMoved(from), button(true, from)],
        );
        let mut to = from;
        for _ in 0..6 {
            to += egui::vec2(0.0, 7.0);
            h.frame(clip, vec![egui::Event::PointerMoved(to)]);
        }
        h.frame(clip, vec![button(false, to)]);
    }

    fn pitches(clip: &MidiClip) -> Vec<u8> {
        clip.notes.iter().map(|n| n.note).collect()
    }

    /// Presses at `from`, moves to `to` over a few frames, releases.
    fn press_move_release(h: &mut Harness, clip: &mut MidiClip, from: egui::Pos2, to: egui::Pos2) {
        h.frame(
            clip,
            vec![egui::Event::PointerMoved(from), button(true, from)],
        );
        for t in [0.5, 1.0] {
            h.frame(
                clip,
                vec![egui::Event::PointerMoved(from + (to - from) * t)],
            );
        }
        h.frame(clip, vec![button(false, to)]);
    }

    #[test]
    fn a_short_drag_on_empty_space_is_still_a_click() {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
        // Past egui's own 6 px click distance, short of the box threshold.
        let from = egui::pos2(300.0, 320.0);
        press_move_release(&mut h, &mut clip, from, from + egui::vec2(7.0, 0.0));
        assert_eq!(clip.notes.len(), 3, "the sloppy click places a note");
        assert_eq!(clip.selected_notes.len(), 0, "and clears the selection");
    }

    #[test]
    fn a_long_drag_on_empty_space_box_selects() {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        press_move_release(
            &mut h,
            &mut clip,
            egui::pos2(450.0, 180.0),
            egui::pos2(600.0, 280.0),
        );
        assert_eq!(clip.notes.len(), 2, "a box-select places nothing");
        assert_eq!(clip.selected_notes.len(), 2, "both notes caught");
    }

    #[test]
    fn dragging_one_note_auditions_it() {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        let before = pitches(&clip);
        drag_down_from_upper_note(&mut h, &mut clip);
        let after = pitches(&clip);
        assert_ne!(before[0], after[0], "the grabbed note must move");
        assert_eq!(before[1], after[1], "the other note stays put");
        assert!(!h.ons.borrow().is_empty(), "a lone moved note rings");
    }

    #[test]
    fn arrow_up_rings_a_lone_selected_note_but_not_a_group() {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
        let before = pitches(&clip);
        h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
        assert_eq!(pitches(&clip)[0], before[0] + 1, "the group moved");
        assert!(h.ons.borrow().is_empty(), "a transposed group stays silent");

        clip.selected_notes = [clip.notes[0].id].into_iter().collect();
        h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
        assert_eq!(h.ons.borrow().len(), 1, "a lone transposed note rings");
    }

    #[test]
    fn the_precision_modifier_nudges_notes_by_a_fine_step_and_plain_by_the_grid() {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        clip.selected_notes = [clip.notes[0].id].into_iter().collect();
        let start = clip.notes[0].start_beat;
        h.frame(&mut clip, vec![key(egui::Key::ArrowRight)]);
        let grid = 1.0 / clip.grid_division as f32;
        assert!((clip.notes[0].start_beat - (start + grid)).abs() < 1e-5);

        let start = clip.notes[0].start_beat;
        h.modifiers = holding(crate::controls::current().precision());
        h.frame(&mut clip, vec![key(egui::Key::ArrowRight)]);
        let fine = crate::span_edit::FINE_NUDGE_BEATS as f32;
        assert!((clip.notes[0].start_beat - (start + fine)).abs() < 1e-5);
    }

    #[test]
    fn dragging_a_selection_of_several_notes_stays_silent() {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
        let before = pitches(&clip);
        drag_down_from_upper_note(&mut h, &mut clip);
        let after = pitches(&clip);
        assert!(
            before.iter().zip(&after).all(|(b, a)| b != a),
            "both selected notes must move"
        );
        assert!(h.ons.borrow().is_empty(), "a moved group must not ring");
    }

    #[test]
    fn held_key_pitch_follows_the_pointer_only_on_the_visible_keys() {
        let keys = egui::Rect::from_min_max(egui::pos2(0.0, 100.0), egui::pos2(44.0, 300.0));
        // The column's own top (scrolled away above) is at y = 0.
        let at = |x: f32, y: f32| held_key_pitch(true, Some(egui::pos2(x, y)), keys, 0.0);
        assert_eq!(at(10.0, 100.0), Some(HIGH_NOTE - 7));
        assert_eq!(at(10.0, 100.0 + ROW_H), Some(HIGH_NOTE - 8));
        assert_eq!(at(60.0, 150.0), None, "right of the keys: released");
        assert_eq!(at(10.0, 50.0), None, "scrolled out of view");
        assert_eq!(
            held_key_pitch(false, Some(egui::pos2(10.0, 150.0)), keys, 0.0),
            None,
            "not pressed on the keys"
        );
        assert_eq!(held_key_pitch(true, None, keys, 0.0), None);
    }

    /// Press, glide down two keys, slide off, release: each frame reports
    /// the key under the pointer, and no note is added or moved -- even
    /// right after a note drag, whose state must not replay here.
    #[test]
    fn clicking_and_gliding_on_the_key_column_holds_the_key_under_the_pointer() {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        drag_down_from_upper_note(&mut h, &mut clip);
        let notes_before = clip.notes.clone();

        let press = egui::pos2(20.0, 200.0);
        let first = h
            .frame(
                &mut clip,
                vec![egui::Event::PointerMoved(press), button(true, press)],
            )
            .held_piano_key
            .expect("a pressed key is held");
        let lower = press + egui::vec2(0.0, ROW_H);
        let r = h.frame(&mut clip, vec![egui::Event::PointerMoved(lower)]);
        assert_eq!(r.held_piano_key, Some(first - 1), "gliding down a row");
        let lower2 = lower + egui::vec2(0.0, ROW_H);
        let r = h.frame(&mut clip, vec![egui::Event::PointerMoved(lower2)]);
        assert_eq!(r.held_piano_key, Some(first - 2));
        let off = egui::pos2(600.0, lower2.y);
        let r = h.frame(&mut clip, vec![egui::Event::PointerMoved(off)]);
        assert_eq!(r.held_piano_key, None, "sliding off the keys releases");
        let r = h.frame(&mut clip, vec![button(false, off)]);
        assert_eq!(r.held_piano_key, None);

        let back = egui::pos2(20.0, 300.0);
        let r = h.frame(
            &mut clip,
            vec![egui::Event::PointerMoved(back), button(true, back)],
        );
        assert!(r.held_piano_key.is_some());
        let r = h.frame(&mut clip, vec![button(false, back)]);
        assert_eq!(r.held_piano_key, None, "releasing on the key releases it");

        assert_eq!(clip.notes.len(), notes_before.len(), "keys add no notes");
        for (a, b) in clip.notes.iter().zip(&notes_before) {
            assert_eq!(
                (a.note, a.start_beat),
                (b.note, b.start_beat),
                "nor move them"
            );
        }
    }

    #[test]
    fn delete_and_backspace_each_remove_the_selection_in_one_undo_step() {
        for k in [egui::Key::Delete, egui::Key::Backspace] {
            let mut h = Harness::new();
            let mut clip = MidiClip::new(1, "Del".to_string());
            clip.notes = vec![
                note(1, 60, 0.0, 1.0),
                note(2, 64, 0.0, 1.0),
                note(3, 67, 1.0, 1.0),
            ];
            clip.selected_notes = [1u64, 2].into_iter().collect();
            h.frame(&mut clip, Vec::new());
            h.frame(&mut clip, vec![key(k)]);
            let left: Vec<u64> = clip.notes.iter().map(|n| n.id).collect();
            assert_eq!(left, vec![3], "{k:?} deletes the selected notes");
            let current = UndoSnapshot {
                notes: clip.notes.clone(),
                selected: clip.selected_notes.clone(),
                loop_markers: Some(clip.loop_markers()),
            };
            let restored = clip.history.undo(current).expect("one undo step");
            assert_eq!(restored.notes.len(), 3, "{k:?}: one undo restores both");
            assert!(!clip.history.can_undo());
        }
    }

    #[test]
    fn alt_s_toggles_snap_but_not_ctrl_shift_s_nor_while_typing() {
        let mut h = Harness::new();
        let mut clip = MidiClip::new(1, "Snap".to_string());
        // A press then its release: egui reads a second press of a key
        // it still thinks is held as a repeat.
        let chord = |modifiers: egui::Modifiers| {
            let press = |pressed| egui::Event::Key {
                key: egui::Key::S,
                physical_key: Some(egui::Key::S),
                pressed,
                repeat: false,
                modifiers,
            };
            vec![press(true), press(false)]
        };
        h.frame(&mut clip, Vec::new());
        assert!(h.snap_enabled);
        h.frame(
            &mut clip,
            chord(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT),
        );
        assert!(h.snap_enabled, "Ctrl+Shift+S is Save As, not snap");
        h.frame(&mut clip, chord(egui::Modifiers::ALT));
        assert!(!h.snap_enabled, "Alt+S turns snap off");
        h.frame(&mut clip, chord(egui::Modifiers::ALT));
        assert!(h.snap_enabled, "and back on");
        clip.name_needs_focus = true;
        h.frame(&mut clip, Vec::new());
        h.frame(&mut clip, chord(egui::Modifiers::ALT));
        assert!(h.snap_enabled, "not while the name field has the keyboard");
    }

    #[test]
    fn backspace_while_typing_the_name_leaves_the_notes_alone() {
        let mut h = Harness::new();
        let mut clip = MidiClip::new(1, "Typing".to_string());
        clip.notes = vec![note(1, 60, 0.0, 1.0)];
        clip.selected_notes = [1u64].into_iter().collect();
        clip.name_needs_focus = true;
        h.frame(&mut clip, Vec::new());
        h.frame(&mut clip, vec![key(egui::Key::Backspace)]);
        h.frame(&mut clip, vec![key(egui::Key::Delete)]);
        assert_eq!(clip.notes.len(), 1, "the keys edit the name, not the notes");
    }

    /// A generator clip's notes are its renderer's: handing one to the piano
    /// roll is a bug the debug build refuses.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "the piano roll got a generator clip")]
    fn the_piano_roll_refuses_a_generator_clip() {
        let mut clip = MidiClip::new(1, "Gen".to_string());
        clip.generator = Some(crate::midi_generator::GeneratorKind::Schrittmacher.init());
        Harness::new().frame(&mut clip, Vec::new());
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

#[cfg(test)]
mod note_value_lane_tests {
    use super::edit_ops::tests::note;
    use super::*;

    struct Lane {
        ctx: egui::Context,
        notes: Vec<MidiNote>,
        selected: HashSet<u64>,
        history: crate::edit_history::EditHistory<UndoSnapshot>,
        lane: LowerLane,
        mods: egui::Modifiers,
    }

    /// The lane's grid: 100 px per beat from x = 100, 64 px tall from y = 100.
    fn grid() -> egui::Rect {
        egui::Rect::from_min_max(egui::pos2(100.0, 100.0), egui::pos2(900.0, 164.0))
    }

    impl Lane {
        fn new(lane: LowerLane) -> Self {
            Lane {
                ctx: egui::Context::default(),
                notes: vec![note(1, 60, 0.0, 1.0), note(2, 64, 1.0, 1.0)],
                selected: HashSet::new(),
                history: crate::edit_history::EditHistory::new(),
                lane,
                mods: egui::Modifiers::NONE,
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 300.0),
                )),
                modifiers: self.mods,
                events,
                ..Default::default()
            };
            let (notes, selected, history, lane) = (
                &mut self.notes,
                &self.selected,
                &mut self.history,
                self.lane,
            );
            let _ = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = ui.interact(
                        grid(),
                        ui.id().with("test_lane"),
                        egui::Sense::click_and_drag(),
                    );
                    let painter = ui.painter().clone();
                    draw_note_value_lane(
                        ui,
                        lane,
                        &response,
                        grid(),
                        &painter,
                        notes,
                        selected,
                        history,
                        TimelineView::new(2.0, 0.0, 4.0),
                        64.0,
                    );
                });
            });
        }

        fn button(&self, pos: egui::Pos2, pressed: bool) -> egui::Event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: self.mods,
            }
        }

        /// Presses at (x, y_from), drags to y_to and releases.
        fn drag(&mut self, x: f32, y_from: f32, y_to: f32) {
            let from = egui::pos2(x, y_from);
            let to = egui::pos2(x, y_to);
            self.frame(Vec::new());
            self.frame(vec![
                egui::Event::PointerMoved(from),
                self.button(from, true),
            ]);
            self.frame(vec![egui::Event::PointerMoved(to)]);
            self.frame(vec![self.button(to, false)]);
        }

        fn undo_steps(&mut self) -> usize {
            let mut n = 0;
            while self
                .history
                .undo(UndoSnapshot {
                    notes: Vec::new(),
                    selected: HashSet::new(),
                    loop_markers: None,
                })
                .is_some()
            {
                n += 1;
            }
            n
        }
    }

    /// Whichever modifier the control scheme gives the precision role.
    fn precision_mods() -> egui::Modifiers {
        use crate::controls::Modifier;
        let held = crate::controls::current().precision();
        egui::Modifiers {
            shift: held == Modifier::Shift,
            command: held == Modifier::Ctrl,
            ctrl: held == Modifier::Ctrl,
            alt: held == Modifier::Alt,
            ..Default::default()
        }
    }

    const PAN: LowerLane = LowerLane::Expression(NoteExpressionKind::Pan);
    const TUNING: LowerLane = LowerLane::Expression(NoteExpressionKind::Tuning);
    const PRESSURE: LowerLane = LowerLane::Expression(NoteExpressionKind::Pressure);

    #[test]
    fn a_pan_drag_snaps_to_twentieths_in_one_undo_step() {
        let mut l = Lane::new(PAN);
        // 14 px above the centre (132): 14 / 32 = 0.4375, snapped to 0.45.
        l.drag(150.0, 150.0, 118.0);
        assert_eq!(l.notes[0].expression(NoteExpressionKind::Pan), 0.45);
        assert!(!l.notes[1].has_expression(NoteExpressionKind::Pan));
        assert_eq!(l.undo_steps(), 1);
    }

    #[test]
    fn the_precision_modifier_frees_the_pan_drag() {
        let mut l = Lane::new(PAN);
        l.mods = precision_mods();
        l.drag(150.0, 150.0, 118.0);
        assert_eq!(l.notes[0].expression(NoteExpressionKind::Pan), 0.4375);
    }

    #[test]
    fn a_drag_on_a_selected_note_moves_every_selected_note_by_the_same_delta() {
        let mut l = Lane::new(PAN);
        l.selected = [1, 2].into_iter().collect();
        l.notes[1].set_expression(NoteExpressionKind::Pan, -0.5);
        // Note 1 goes from 0 to 0.5; note 2 follows by +0.5.
        l.drag(150.0, 132.0, 116.0);
        assert_eq!(l.notes[0].expression(NoteExpressionKind::Pan), 0.5);
        assert_eq!(l.notes[1].expression(NoteExpressionKind::Pan), 0.0);
        assert!(!l.notes[1].has_expression(NoteExpressionKind::Pan));
    }

    #[test]
    fn tuning_snaps_to_whole_semitones_and_cents_with_the_precision_modifier() {
        let mut l = Lane::new(TUNING);
        // 4 px above the centre: 4 / 32 * 12 = 1.5 st, rounds to 2.
        l.drag(150.0, 150.0, 128.0);
        assert_eq!(l.notes[0].expression(NoteExpressionKind::Tuning), 2.0);
        l.mods = precision_mods();
        l.drag(150.0, 150.0, 129.0);
        let cents = l.notes[0].expression(NoteExpressionKind::Tuning);
        assert!((cents - 1.125).abs() < 0.0051, "{cents}");
        assert_ne!(cents, cents.round());
    }

    #[test]
    fn a_double_click_resets_a_bar_and_drops_the_entry() {
        let mut l = Lane::new(PAN);
        l.notes[0].set_expression(NoteExpressionKind::Pan, 0.5);
        let pos = egui::pos2(150.0, 120.0);
        l.frame(Vec::new());
        l.frame(vec![egui::Event::PointerMoved(pos)]);
        for _ in 0..2 {
            l.frame(vec![l.button(pos, true)]);
            l.frame(vec![l.button(pos, false)]);
        }
        assert!(!l.notes[0].has_expression(NoteExpressionKind::Pan));
    }

    #[test]
    fn the_piano_roll_opens_at_one_size() {
        let tracks = include_str!("ui/tracks.rs");
        assert!(!tracks.contains("vec2(700.0, 560.0)"));
        assert_eq!(tracks.matches("piano_roll::WINDOW_SIZE").count(), 2);
    }

    #[test]
    fn a_double_click_on_a_value_bar_is_one_undo_step() {
        let mut l = Lane::new(PAN);
        l.notes[0].set_expression(NoteExpressionKind::Pan, 0.5);
        let pos = egui::pos2(150.0, 120.0);
        l.frame(Vec::new());
        l.frame(vec![egui::Event::PointerMoved(pos)]);
        for _ in 0..2 {
            l.frame(vec![l.button(pos, true)]);
            l.frame(vec![l.button(pos, false)]);
        }
        assert!(!l.notes[0].has_expression(NoteExpressionKind::Pan));
        assert_eq!(l.undo_steps(), 1);
    }

    #[test]
    fn release_velocity_and_pressure_drags_set_their_values() {
        let mut l = Lane::new(LowerLane::Release);
        // 16 px of 64 up from the floor is a quarter of 127.
        l.drag(150.0, 150.0, 148.0);
        assert_eq!(l.notes[0].release_velocity, 32);
        let mut l = Lane::new(PRESSURE);
        l.drag(150.0, 150.0, 132.0);
        let v = l.notes[0].expression(NoteExpressionKind::Pressure);
        assert!((v - 0.5).abs() < 0.005, "{v}");
        l.drag(150.0, 150.0, 170.0);
        assert!(!l.notes[0].has_expression(NoteExpressionKind::Pressure));
    }

    #[test]
    fn readouts_name_the_value_the_way_the_lane_shows_it() {
        assert_eq!(lane_readout(LowerLane::Velocity, 100.0), "Vel 100");
        assert_eq!(lane_readout(LowerLane::Release, 64.0), "Rel 64");
        assert_eq!(lane_readout(PAN, -0.3), "L 30 %");
        assert_eq!(lane_readout(PAN, 0.3), "R 30 %");
        assert_eq!(lane_readout(PAN, 0.0), "C");
        assert_eq!(lane_readout(TUNING, 2.0), "+2.00 st");
        assert_eq!(lane_readout(PRESSURE, 0.45), "Press 45 %");
    }
}
