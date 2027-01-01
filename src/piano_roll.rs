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
mod lower_lane;
mod note_grid;
mod performance_pane;
mod pitch_axis;
mod pitch_tabs;
mod played_view;
mod quantize_dialog;
mod rulers;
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
use lower_lane::{draw_lower_lane, lane_range, set_lane_value, LowerLaneCtx, VELOCITY_SCROLL_STEP};
use note_grid::{draw_note_grid, NoteGridCtx};
use pitch_axis::PitchAxis;
#[cfg(test)]
use pitch_axis::ROW_H;
pub(crate) use rulers::loop_start_color;
use rulers::{draw_editor_ruler, draw_loop_ruler, EditorRulerCtx, LoopRulerCtx};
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

fn lane_value(lane: LowerLane, n: &MidiNote) -> f32 {
    match lane {
        LowerLane::Release => n.release_velocity as f32,
        LowerLane::Expression(k) => n.expression(k),
        _ => n.velocity as f32,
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
