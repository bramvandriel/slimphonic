//! The scrolling note grid: its notes, rows, ghost notes, playhead and every pointer gesture
//! on them, with the drag state those gestures carry.

use super::*;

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
        controllers: None,
    };
    if cut_notes(notes, selected_notes, cuts, drop_shorter, next_note_id) {
        history.push(before);
    }
}

/// The key-column key the mouse holds: while the primary button, pressed
/// on the visible key column, stays down, the key under the pointer. Off
/// the column it is `None`, so sliding along the keys glides from key to
/// key and sliding away releases.
pub(super) fn held_key_pitch(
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
    /// `originals` are the notes as they were at the press: each frame crops them anew.
    Resize {
        originals: Vec<MidiNote>,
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

/// Whether a note's name fits inside its rect: at least 2 px taller and 4 px
/// wider than the text.
pub(super) fn note_label_fits(rect: egui::Vec2, text: egui::Vec2) -> bool {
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
pub(super) fn note_flash(playhead: Option<f32>, start: f32, bar_beats: f32) -> f32 {
    let Some(playhead) = playhead.filter(|p| *p >= start) else {
        return 0.0;
    };
    1.0 - ((playhead - start) / (bar_beats / 16.0)).clamp(0.0, 1.0)
}

/// A note's Tuning, Pressure and Brightness curves as lines across `fill` (where it plays, at
/// `velocity`; `written` is its outline, which sets the beats' width): a value holds to the
/// next point and the last to the fill's end.
fn expression_lines<'a>(
    n: &'a MidiNote,
    written: egui::Rect,
    fill: egui::Rect,
    velocity: u8,
) -> impl Iterator<Item = egui::Shape> + 'a {
    let inset = (written.height() * 0.2).min(2.0);
    let per_beat = written.width() / n.length_beats;
    let x = move |beats: f32| fill.left() + beats * per_beat;
    // White reads on the dark fills, black on the ones lightened past velocity 100.
    let bright = if velocity <= 100 {
        egui::Color32::WHITE
    } else {
        crate::theme::palette().clip_name
    };
    NoteExpressionKind::CURVED
        .into_iter()
        .filter_map(move |kind| {
            let e = n
                .expressions
                .iter()
                .find(|e| e.kind == kind && e.is_curve())?;
            let (lo, hi) = lane_range(LowerLane::Expression(kind));
            let y = |v: f32| {
                let t = (v.clamp(lo, hi) - lo) / (hi - lo);
                egui::lerp((fill.bottom() - inset)..=(fill.top() + inset), t)
            };
            let mut line = crate::ui::automation_ui::ColumnFold::default();
            let mut held = y(e.points[0].value);
            for p in e
                .points
                .iter()
                .take_while(|p| x(p.offset_beats) < fill.right())
            {
                line.push(egui::pos2(x(p.offset_beats), held));
                held = y(p.value);
                line.push(egui::pos2(x(p.offset_beats), held));
            }
            line.push(egui::pos2(fill.right(), held));
            let color = match kind {
                NoteExpressionKind::Pressure => bright,
                _ => bright.gamma_multiply(0.7),
            };
            let stroke = egui::Stroke::new(1.0_f32, color); // line, not a border: a note's curve
            Some(egui::Shape::line(line.finish(), stroke))
        })
}

/// How strong a ghost note's outline is, of the palette's ghost colour.
const GHOST_OUTLINE_ALPHA: f32 = 0.35;
/// How much of that an Expand octave copy keeps.
const GHOST_OCTAVE_DIM: f32 = 0.5;

/// The rows one ghost note outlines in `state`: its own pitch, and in `Expand` the octave
/// below and above (`true` = the dimmer outline), left out where they leave the keyboard.
pub(super) fn ghost_rows(pitch: u8, state: GhostNotes) -> impl Iterator<Item = (u8, bool)> {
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
pub(super) struct NoteGridCtx<'a> {
    /// The pitch axis of the clip's tab, built once per frame.
    pub(super) axis: PitchAxis,
    pub(super) notes: &'a mut crate::versioned::Versioned<Vec<MidiNote>>,
    pub(super) selected_notes: &'a mut HashSet<u64>,
    pub(super) tight_box: &'a mut Option<HashSet<u64>>,
    pub(super) history: &'a mut crate::edit_history::EditHistory<UndoSnapshot>,
    pub(super) default_length: &'a mut f32,
    pub(super) default_velocity: &'a mut u8,
    pub(super) grid_division: &'a mut u32,
    pub(super) next_note_id: &'a mut u64,
    pub(super) ghost_notes: &'a mut GhostNotes,
    /// Each note as it plays, while the played view is on and the panel changes notes.
    pub(super) played: Option<&'a crate::midi_performance::PlayedNotes>,
    pub(super) loop_start: f32,
    pub(super) loop_end: f32,
    pub(super) snap_enabled: &'a mut bool,
    pub(super) mode: EditTool,
    /// A value drag switches it to the lane of the value it changes.
    pub(super) lower_lane: &'a mut LowerLane,
    pub(super) content_width: f32,
    pub(super) view: TimelineView,
    pub(super) grid_bars: u32,
    pub(super) meter: TimeSignature,
    pub(super) loop_color: egui::Color32,
    pub(super) ghost_clips: &'a [GhostClip],
    pub(super) playhead_beat: Option<f32>,
    /// Drawn when no audition or song playhead applies.
    pub(super) editor_playhead: f32,
    /// Clip beats the editor's placement plays; the rest is dimmed.
    pub(super) audible: Option<(f32, f32)>,
    pub(super) note_name_overrides: &'a [crate::clap_host::ClapNoteNameEntry],
    /// The key the key column spells its names in.
    pub(super) note_key: Option<crate::midi_clip::NoteKey>,
    /// The project's key, whatever the spelling: a note outside it is drawn duller.
    pub(super) project_key: crate::midi_clip::NoteKey,
    pub(super) is_note_active: &'a dyn Fn(u8) -> bool,
    pub(super) now: f64,
    pub(super) ringing: &'a mut Ringing,
    pub(super) transport_playing: bool,
    /// The piano keys at the left; without them the grid is bare and takes the whole width.
    pub(super) key_column: bool,
}

/// The scrolling note grid: key column, row backgrounds, beat grid, loop
/// bar, ghost notes, the notes themselves, the playhead, and every mouse
/// gesture on them (add, select, box-select, move, resize, delete).
/// Returns the key-column key the mouse holds (`held_key_pitch`) and what a Listen press
/// sounds (`listen::wanted`).
pub(super) fn draw_note_grid(
    ui: &mut egui::Ui,
    ctx: NoteGridCtx<'_>,
) -> (Option<u8>, Vec<(u8, u8)>) {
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
        now,
        ringing,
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
        let skipped = played.is_some_and(|p| p.is_skipped(&n.id));
        if !skipped {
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
        if !skipped {
            grid_painter.extend(expression_lines(n, r, fill, velocity));
        }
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
                    // reads every note: it finds the notes of a drag group by id
                    let originals: Vec<MidiNote> = notes
                        .iter()
                        .filter(|nn| resize_ids.contains(&nn.id))
                        .cloned()
                        .collect();
                    // The same capped, proportional edge zones as a
                    // placed clip, so a short note is mostly body.
                    let grab = edge_grab_inside(left_edge_x, right_edge_x, pos.x);
                    let state = if value_drag {
                        DragState::Value {
                            originals,
                            anchor_id: n.id,
                            axis: None,
                            raw: 0.0,
                        }
                    } else if let Some(side @ (EdgeGrab::Left | EdgeGrab::Right)) = grab {
                        DragState::Resize {
                            originals,
                            anchor_id: n.id,
                            edge: if side == EdgeGrab::Left {
                                ResizeEdge::Left
                            } else {
                                ResizeEdge::Right
                            },
                        }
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
                        ringing.ring(&[row], now);
                        let state = DragState::Resize {
                            originals: notes.iter().filter(|n| n.id == id).cloned().collect(),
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
                            ringing.ring(&[row], now);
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
                        originals,
                        anchor_id,
                        edge,
                    } => {
                        let delta_beats = delta.x / grid_rect.width() * view.visible_beats();
                        let spans: Vec<(u64, f32, f32)> = originals
                            .iter()
                            .map(|n| (n.id, n.start_beat, n.length_beats))
                            .collect();
                        let resolved = resize_selection_result(
                            &spans,
                            anchor_id,
                            edge,
                            delta_beats,
                            SnapGrid::new(*grid_division, meter),
                            effective_snap,
                        );
                        edit_notes_if_changed(
                            notes,
                            originals
                                .iter()
                                .zip(resolved)
                                .map(|(orig, (id, start, length))| {
                                    (id, move |n: &mut MidiNote| {
                                        *n = orig.clone();
                                        n.crop(start, length);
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
                            ringing.ring(&[row], now);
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
                                    ringing.ring(&[anchor_pitch], now);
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
                    controllers: None,
                });
            }
        }
        // No later drag replays this one (a Cut drag writes no state of its own).
        ui.memory_mut(|m| m.data.insert_temp::<Option<DragState>>(drag_id, None));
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
        ringing.pitches.clear();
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
        ringing.ring(&[note], now);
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
