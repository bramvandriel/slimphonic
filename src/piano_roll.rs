use std::collections::HashSet;

use eframe::egui;

use crate::ui::{apply_timeline_pan, apply_timeline_zoom, TimelineView};
use crate::{grid_option_label, GRID_OPTIONS};

/// One note within a `MidiClip`, in beats *relative to the clip's own
/// start* — so moving the clip is just changing one number rather than
/// rewriting every note.
#[derive(Clone, Copy)]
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
/// the same moment on another channel. See
/// `MinimalDawApp::compute_ghost_clips`.
#[derive(Clone)]
pub struct GhostClip {
    pub notes: Vec<MidiNote>,
    pub transpose_beats: f32,
}

/// A named, reusable region of MIDI notes living in the project's shared
/// MIDI library — independent of any particular channel or instrument.
/// Placing it on a channel's lane creates a `MidiClipInstance` (see
/// `main.rs`) that references this clip by id rather than copying its
/// notes, so the same clip can be dropped on several channels (or several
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
    pub undo_stack: Vec<Vec<MidiNote>>,
    pub redo_stack: Vec<Vec<MidiNote>>,
    /// Next id to hand out to a new note — monotonically increasing, never
    /// reused even after notes are deleted, so an id is always unique for
    /// the lifetime of the clip.
    pub next_note_id: u64,
    /// Notes currently selected via box-drag or shift-click, by id — not
    /// persisted (purely transient editing state), and safe to contain
    /// stale ids (a deleted note's id just never matches anything).
    pub selected_notes: HashSet<u64>,
    /// Whether other channels' parallel-playing clips are shown as faint
    /// reference outlines. Defaults on; the menu bar's own toggle is for
    /// users who'd rather not see them.
    pub show_ghost_notes: bool,
    /// Where the loop marker sits, in beats from the clip's own start —
    /// `0.0` (its default, leftmost position) means "no loop": a placed
    /// instance can't be stretched past the clip's own note content.
    /// Dragged right, it marks off a `[0, loop_point)` motif that a
    /// stretched instance repeats to fill however long it's been resized
    /// to on the channel's lane — see
    /// `MinimalDawApp::instance_notes`/`MidiClipInstance::effective_length`.
    pub loop_point: f32,
    /// Set only by `MinimalDawApp::create_midi_clip` — if this clip is
    /// still empty the first time its piano roll closes, it's discarded
    /// outright (see `MinimalDawApp::close_piano_roll`) rather than left
    /// behind as a stray, never-used clip from what may just have been an
    /// accidental click. `false` for every other clip (loaded from a
    /// project file, cloned, etc.) — an *existing* empty clip a user
    /// opens and closes without editing should never vanish on them.
    pub discard_if_closed_empty: bool,
}

impl MidiClip {
    pub fn new(id: u64, name: String) -> Self {
        Self {
            id,
            name,
            notes: Vec::new(),
            show_piano_roll: true,
            default_length: 1.0,
            default_velocity: 100,
            grid_division: 2, // "1/2" — same default as the channel view's own grid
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
        }
    }

    /// The clip's length in beats: rounded up to the nearest whole bar
    /// containing the last note's end — the same rule its `.mid` file's
    /// own length follows — so the box on the lane always matches what
    /// got saved. At least one bar even when empty, so a freshly created
    /// clip is still visible and grabbable before any notes exist.
    pub fn length_beats(&self, beats_per_bar: f32) -> f32 {
        let beats_per_bar = beats_per_bar.max(1.0);
        let last_end = self.notes.iter().map(|n| n.start_beat + n.length_beats).fold(0.0f32, f32::max);
        (last_end / beats_per_bar).ceil().max(1.0) * beats_per_bar
    }
}

const ROW_H: f32 = 14.0;
const KEY_COL_WIDTH: f32 = 44.0;
const VELOCITY_LANE_HEIGHT: f32 = 64.0;
const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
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

fn snap(beat: f32, grid_division: u32) -> f32 {
    let step = 1.0 / grid_division as f32;
    (beat / step).round().max(0.0) * step
}

const MAX_UNDO_DEPTH: usize = 50;

/// Snapshots `notes` onto `undo_stack` (capped) before a mutation and
/// clears `redo_stack` — a fresh edit invalidates whatever redo history
/// existed, same as any standard undo stack.
fn push_undo(notes: &[MidiNote], undo_stack: &mut Vec<Vec<MidiNote>>, redo_stack: &mut Vec<Vec<MidiNote>>) {
    undo_stack.push(notes.to_vec());
    if undo_stack.len() > MAX_UNDO_DEPTH {
        undo_stack.remove(0);
    }
    redo_stack.clear();
}

#[derive(Clone)]
enum DragState {
    /// Moving one or more notes together (a multi-note drag when the
    /// grabbed note was already part of a bigger selection, otherwise
    /// just that one note) — each carries its own original position so
    /// the delta can be applied uniformly regardless of how many there
    /// are.
    Move { notes: Vec<(u64, f32, u8)> },
    /// Resizing a single note's right edge. Never multi — resizing a
    /// whole selection at once isn't supported (same as most DAWs' basic
    /// piano rolls).
    Resize { id: u64, orig_length_beats: f32 },
}

/// Draws the piano roll: pitch on rows (one per MIDI note, high at top),
/// time on columns (beats over the song's usual bar count), with its own
/// snap-grid resolution independent of the main window's, a velocity lane
/// underneath, and reference "ghost notes" from other channels' clips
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
pub fn draw_panel(ui: &mut egui::Ui, clip: &mut MidiClip, time_sig_num: u32, ghost_clips: &[GhostClip], is_note_active: impl Fn(u8) -> bool) {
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
        ..
    } = clip;

    // Ctrl+Z / Ctrl+Y (or Ctrl+Shift+Z) undo/redo note edits, scoped to
    // this clip's own history only — doesn't touch any other clip's
    // undo stack or the app-level one for channel/instrument/clip moves.
    let (undo_pressed, redo_pressed) = ui.input(|i| {
        let ctrl = i.modifiers.command;
        (
            ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
            (ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z)) || (ctrl && i.key_pressed(egui::Key::Y)),
        )
    });
    if undo_pressed {
        if let Some(prev) = undo_stack.pop() {
            redo_stack.push(notes.clone());
            *notes = prev;
        }
    } else if redo_pressed {
        if let Some(next) = redo_stack.pop() {
            undo_stack.push(notes.clone());
            *notes = next;
        }
    }

    ui.horizontal(|ui| {
        ui.label("Grid");
        egui::ComboBox::from_id_salt("piano_roll_grid").selected_text(grid_option_label(*grid_division)).show_ui(ui, |ui| {
            for division in GRID_OPTIONS {
                ui.selectable_value(grid_division, division, grid_option_label(division));
            }
        });
        ui.add_enabled_ui(!undo_stack.is_empty(), |ui| {
            if ui.button("↶").on_hover_text("Undo (Ctrl+Z)").clicked() {
                if let Some(prev) = undo_stack.pop() {
                    redo_stack.push(notes.clone());
                    *notes = prev;
                }
            }
        });
        ui.add_enabled_ui(!redo_stack.is_empty(), |ui| {
            if ui.button("↷").on_hover_text("Redo (Ctrl+Y)").clicked() {
                if let Some(next) = redo_stack.pop() {
                    undo_stack.push(notes.clone());
                    *notes = next;
                }
            }
        });
        ui.separator();
        ui.toggle_value(show_ghost_notes, "👻 Ghost notes")
            .on_hover_text("Show other channels' MIDI clips that play at the same time, for reference");
        ui.separator();
        if selected_notes.is_empty() {
            ui.weak(format!("{} notes", notes.len()));
        } else {
            ui.weak(format!("{} notes ({} selected)", notes.len(), selected_notes.len()));
        }
    });
    ui.separator();

    let beats_per_bar_f = time_sig_num.max(1) as f32;
    let total_bars = crate::audio::TIMELINE_BARS as f32;
    // Captured once so the note grid (inside the vertical scroll area) and
    // the velocity lane (outside it, below) always agree on exactly the
    // same horizontal span — a scrollbar appearing/disappearing between
    // the two would otherwise throw their beat-to-x mapping out of sync.
    let content_width = ui.available_width();

    let mut scroll_area = egui::ScrollArea::vertical().id_salt("piano_roll_scroll").max_height(ui.available_height() - VELOCITY_LANE_HEIGHT - 34.0);
    if *needs_scroll_reset {
        // Center the initial view around the clip's own first notes (the
        // earliest `start_beat`, averaged if there's a chord) so opening
        // an already-written clip immediately shows what's actually in
        // it — falling back to C5 (our sampler's root note) only when
        // there's nothing to center on yet (a freshly created, empty
        // clip).
        let center_note = notes
            .iter()
            .map(|n| n.start_beat)
            .fold(None, |min: Option<f32>, s| Some(min.map_or(s, |m| m.min(s))))
            .map(|min_start| {
                let first: Vec<u8> = notes.iter().filter(|n| (n.start_beat - min_start).abs() < 1e-3).map(|n| n.note).collect();
                (first.iter().map(|&n| n as u32).sum::<u32>() / first.len().max(1) as u32) as u8
            })
            .unwrap_or(72);
        let viewport_h = ui.available_height();
        let default_offset = ((HIGH_NOTE as i32 - center_note as i32) as f32 * ROW_H - viewport_h / 2.0).max(0.0);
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
    let total_lines = crate::audio::TIMELINE_BARS * beats_per_bar;

    // The loop-point marker's draggable handle lives in its own small
    // fixed strip above the (vertically scrolling) note grid, not inside
    // it — anchoring it to the scroll content's own top edge would put it
    // off-screen the moment the view scrolls away from the very highest
    // pitch, which is not where this ever opens by default (it centers
    // on C5). The vertical bar itself is still drawn the full height of
    // the note grid, further down, so it reads as one continuous marker.
    let ruler_height = 14.0_f32;
    let (ruler_rect, _) = ui.allocate_exact_size(egui::vec2(content_width, ruler_height), egui::Sense::hover());
    let ruler_grid_rect = egui::Rect::from_min_max(egui::pos2(ruler_rect.left() + KEY_COL_WIDTH, ruler_rect.top()), ruler_rect.max);
    let loop_color = crate::theme::palette().loop_point;
    {
        let painter = ui.painter();
        painter.rect_filled(ruler_rect, 0.0, ui.visuals().faint_bg_color);
        let loop_x = view.beat_to_x(ruler_grid_rect, *loop_point);
        let handle_radius = 6.0_f32;
        let handle_center = egui::pos2(loop_x, ruler_rect.center().y);
        let handle_hit_rect = egui::Rect::from_center_size(handle_center, egui::vec2(handle_radius * 2.5, ruler_height));
        let loop_response = ui.interact(handle_hit_rect, ui.id().with("piano_roll_loop_handle"), egui::Sense::click_and_drag());
        if loop_response.dragged() {
            if let Some(pos) = loop_response.interact_pointer_pos() {
                *loop_point = snap(view.x_to_beat(ruler_grid_rect, pos.x), *grid_division).max(0.0);
            }
        }
        let handle_color = if loop_response.dragged() || loop_response.hovered() { loop_color } else { loop_color.gamma_multiply(0.75) };
        if loop_x >= ruler_grid_rect.left() - handle_radius && loop_x <= ruler_grid_rect.right() + handle_radius {
            painter.circle_filled(handle_center, handle_radius, handle_color);
            painter.circle_stroke(handle_center, handle_radius, egui::Stroke::new(1.0_f32, egui::Color32::from_gray(20)));
        }
        loop_response.on_hover_text(if *loop_point > 0.0 {
            format!("Loop point: {:.2} beats — stretching this clip's block in the Channels view repeats [0, {:.2}) to fill it", loop_point, loop_point)
        } else {
            "Drag right to mark a loop point — stretching this clip's block in the Channels view will then repeat [0, loop point) to fill it".to_string()
        });
        // "loop point" label — only once it's actually been moved off
        // its default (t=0, meaning "no loop"); at 0 the hover text above
        // already explains it, and a permanent label there would just be
        // clutter for a clip that isn't using the feature.
        if *loop_point > 0.0 {
            painter.text(handle_center + egui::vec2(handle_radius + 3.0, 0.0), egui::Align2::LEFT_CENTER, "loop point", egui::FontId::proportional(9.0), loop_color);
        }
    }

    // Ctrl+scroll zooms the timeline (around the beat under the cursor),
    // middle-drag pans it — same behavior as the channel view's lanes.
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
    let note_area_rect = egui::Rect::from_min_max(ruler_grid_rect.min, egui::pos2(ruler_grid_rect.right(), ui.max_rect().bottom()));
    apply_timeline_zoom(ui.ctx(), note_area_rect, total_bars, beats_per_bar_f, 0.5, visible_bars, scroll_beats);
    apply_timeline_pan(ui.ctx(), note_area_rect, total_bars, beats_per_bar_f, *visible_bars, scroll_beats);

    scroll_area.show(ui, |ui| {
        let content_height = (HIGH_NOTE - LOW_NOTE + 1) as f32 * ROW_H;
        let (full_rect, _) = ui.allocate_exact_size(egui::vec2(content_width, content_height), egui::Sense::hover());
        let keys_rect = egui::Rect::from_min_size(full_rect.min, egui::vec2(KEY_COL_WIDTH, content_height));
        let grid_rect = egui::Rect::from_min_max(egui::pos2(full_rect.left() + KEY_COL_WIDTH, full_rect.top()), full_rect.max);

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
            let key_rect = egui::Rect::from_min_size(egui::pos2(full_rect.left(), row_top), egui::vec2(KEY_COL_WIDTH, ROW_H));
            let grid_row_rect = egui::Rect::from_min_size(egui::pos2(keys_rect.right(), row_top), egui::vec2(full_rect.right() - keys_rect.right(), ROW_H));
            let black = is_black_key(note);

            painter.rect_filled(key_rect, 0.0, if black { black_key_color } else { white_key_color });
            painter.rect_filled(grid_row_rect, 0.0, if black { visuals.extreme_bg_color } else { visuals.faint_bg_color });

            if is_note_active(note) {
                painter.rect_filled(key_rect, 0.0, active_color.gamma_multiply(if black { 0.65 } else { 0.45 }));
                painter.rect_filled(grid_row_rect, 0.0, active_color.gamma_multiply(0.4));
            }
            // A thin separator under every key — without it, adjacent
            // white keys (the common case) read as one solid unbroken
            // column with no visible boundary between them. A mid-gray,
            // not black, so it doesn't visually fuse with (and appear to
            // widen) a black key sitting right below it.
            painter.line_segment([egui::pos2(key_rect.left(), key_rect.bottom()), egui::pos2(key_rect.right(), key_rect.bottom())], egui::Stroke::new(1.0_f32, egui::Color32::from_gray(140)));
            if note % 12 == 0 {
                painter.line_segment(
                    [egui::pos2(full_rect.left(), row_top), egui::pos2(full_rect.right(), row_top)],
                    egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
                );
                // Always sits on a white key (C is never black), so the
                // label needs a fixed dark color rather than the theme's
                // usual light-on-dark text.
                painter.text(
                    egui::pos2(full_rect.left() + 4.0, row_top + 1.0),
                    egui::Align2::LEFT_TOP,
                    note_name(note),
                    egui::FontId::proportional(9.0),
                    egui::Color32::from_gray(25),
                );
            }
        }
        painter.line_segment(
            [egui::pos2(keys_rect.right(), full_rect.top()), egui::pos2(keys_rect.right(), full_rect.bottom())],
            egui::Stroke::new(1.5_f32, egui::Color32::from_gray(90)),
        );

        // Everything from here on is confined to the note area (right of
        // the keys column) and can legitimately fall outside it once
        // zoomed/panned, so it's drawn through a clipped painter.
        let grid_painter = painter.with_clip_rect(grid_rect);

        // Beat/bar grid lines, plus the fine snap-grid subdivisions this
        // panel's own Grid setting controls — drawn first (and fainter)
        // so the beat/bar lines on top stay the visually dominant ones,
        // same as the channel view's lanes.
        if *grid_division > 1 {
            let sub_color = visuals.widgets.noninteractive.bg_stroke.color.gamma_multiply(0.5);
            for beat in 0..total_lines {
                for sub in 1..*grid_division {
                    let beat_frac = beat as f32 + sub as f32 / *grid_division as f32;
                    let x = view.beat_to_x(grid_rect, beat_frac);
                    grid_painter.line_segment([egui::pos2(x, grid_rect.top()), egui::pos2(x, grid_rect.bottom())], egui::Stroke::new(0.5_f32, sub_color));
                }
            }
        }

        for beat in 0..=total_lines {
            let x = view.beat_to_x(grid_rect, beat as f32);
            let is_bar = beat % beats_per_bar == 0;
            let color = if is_bar { visuals.weak_text_color() } else { visuals.widgets.noninteractive.bg_stroke.color };
            let width = if is_bar { 1.0_f32 } else { 0.5_f32 };
            grid_painter.line_segment([egui::pos2(x, grid_rect.top()), egui::pos2(x, grid_rect.bottom())], egui::Stroke::new(width, color));
        }

        let note_to_y = |note: u8| full_rect.top() + (HIGH_NOTE as i32 - note as i32) as f32 * ROW_H;
        let y_to_note = |y: f32| (HIGH_NOTE as f32 - ((y - full_rect.top()) / ROW_H).floor()).clamp(LOW_NOTE as f32, HIGH_NOTE as f32) as u8;

        let note_rect = |n: &MidiNote| {
            egui::Rect::from_min_max(
                egui::pos2(view.beat_to_x(grid_rect, n.start_beat), note_to_y(n.note)),
                egui::pos2(view.beat_to_x(grid_rect, n.start_beat + n.length_beats), note_to_y(n.note) + ROW_H),
            )
        };
        let hit_test = |pos: egui::Pos2, notes: &[MidiNote]| notes.iter().position(|n| note_rect(n).contains(pos));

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
                        egui::pos2(view.beat_to_x(grid_rect, shifted_start + gn.length_beats), note_to_y(gn.note) + ROW_H),
                    );
                    if r.right() <= grid_rect.left() || r.left() >= grid_rect.right() {
                        continue;
                    }
                    grid_painter.rect_stroke(r.shrink(1.0), 2.0, egui::Stroke::new(1.0_f32, ghost_color.gamma_multiply(0.35)));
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
            let (stroke_w, stroke_color) = if selected { (2.0_f32, egui::Color32::WHITE) } else { (1.0_f32, visuals.extreme_bg_color) };
            grid_painter.rect_stroke(r, 2.0, egui::Stroke::new(stroke_w, stroke_color));
        }

        let response = ui.interact(full_rect, ui.id().with("piano_roll_grid"), egui::Sense::click_and_drag());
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
            grid_painter.line_segment([egui::pos2(loop_x, grid_rect.top()), egui::pos2(loop_x, grid_rect.bottom())], egui::Stroke::new(1.5_f32, loop_color));
        }

        // Resize-arrow cursor whenever the pointer is near a note's right
        // edge — while just hovering, or for the whole duration of an
        // active resize drag (hovering alone would flicker back to the
        // default cursor once the pointer drifts off the exact edge).
        let active_kind_is_resize = matches!(ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id)).flatten(), Some(DragState::Resize { .. }));
        let near_resize_edge = if response.dragged() && active_kind_is_resize {
            true
        } else if let Some(pos) = response.hover_pos() {
            hit_test(pos, notes).map(|idx| (pos.x - view.beat_to_x(grid_rect, notes[idx].start_beat + notes[idx].length_beats)).abs() <= 6.0).unwrap_or(false)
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
                        let edge_x = view.beat_to_x(grid_rect, n.start_beat + n.length_beats);
                        push_undo(notes, undo_stack, redo_stack);
                        let state = if (pos.x - edge_x).abs() <= 6.0 {
                            DragState::Resize { id: n.id, orig_length_beats: n.length_beats }
                        } else {
                            let move_set: Vec<(u64, f32, u8)> = if selected_notes.contains(&n.id) && selected_notes.len() > 1 {
                                notes.iter().filter(|nn| selected_notes.contains(&nn.id)).map(|nn| (nn.id, nn.start_beat, nn.note)).collect()
                            } else {
                                vec![(n.id, n.start_beat, n.note)]
                            };
                            DragState::Move { notes: move_set }
                        };
                        ui.memory_mut(|m| {
                            m.data.insert_temp(drag_id, Some(state));
                            m.data.insert_temp::<Option<egui::Pos2>>(select_box_id, None);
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
                if let (Some(press), Some(cur)) = (ui.input(|i| i.pointer.press_origin()), ui.input(|i| i.pointer.interact_pos())) {
                    let delta = cur - press;
                    match state {
                        DragState::Resize { id, orig_length_beats } => {
                            if let Some(n) = notes.iter_mut().find(|n| n.id == id) {
                                let delta_beats = delta.x / grid_rect.width() * view.visible_beats();
                                let min_len = 1.0 / *grid_division as f32;
                                n.length_beats = snap(orig_length_beats + delta_beats, *grid_division).max(min_len);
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
                        DragState::Move { notes: move_set } => {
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
                                        n.start_beat = if move_x { snap((*orig_start + delta_beats).max(0.0), *grid_division) } else { *orig_start };
                                        n.note = if move_y { (*orig_note as i32 - delta_rows).clamp(LOW_NOTE as i32, HIGH_NOTE as i32) as u8 } else { *orig_note };
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // Live box-select rectangle, drawn every frame while dragging
            // on empty space.
            if let Some(Some(anchor)) = ui.memory(|m| m.data.get_temp::<Option<egui::Pos2>>(select_box_id)) {
                if let Some(cur) = ui.input(|i| i.pointer.interact_pos()) {
                    let box_rect = egui::Rect::from_two_pos(anchor, cur);
                    let highlight = crate::theme::palette().drag_drop_highlight;
                    grid_painter.rect_filled(box_rect, 0.0, highlight.gamma_multiply(0.15));
                    grid_painter.rect_stroke(box_rect, 0.0, egui::Stroke::new(1.0_f32, highlight));
                }
            }
        }

        if response.drag_stopped() {
            if let Some(Some(DragState::Resize { id, .. })) = ui.memory(|m| m.data.get_temp::<Option<DragState>>(drag_id)) {
                if let Some(n) = notes.iter().find(|n| n.id == id) {
                    *default_length = n.length_beats;
                }
            }
            if let Some(Some(anchor)) = ui.memory(|m| m.data.get_temp::<Option<egui::Pos2>>(select_box_id)) {
                if let Some(cur) = ui.input(|i| i.pointer.interact_pos()) {
                    let box_rect = egui::Rect::from_two_pos(anchor, cur);
                    // "Notes whose start falls in the selection box" —
                    // tested at the note's own row-center, so a box that
                    // merely grazes a row still catches notes starting in
                    // it exactly the way it visually looks like it should.
                    let hit_ids: Vec<u64> = notes
                        .iter()
                        .filter(|n| box_rect.contains(egui::pos2(view.beat_to_x(grid_rect, n.start_beat), note_to_y(n.note) + ROW_H / 2.0)))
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
                ui.memory_mut(|m| m.data.insert_temp::<Option<egui::Pos2>>(select_box_id, None));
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
                        push_undo(notes, undo_stack, redo_stack);
                        let id = *next_note_id;
                        *next_note_id += 1;
                        // A newly placed note is *not* selected — it just
                        // appears in its plain (unselected) color, and
                        // whatever was already selected stays selected.
                        notes.push(MidiNote { id, note, start_beat: beat, length_beats: *default_length, velocity: *default_velocity });
                    }
                }
            }
        }

        if response.secondary_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                if let Some(idx) = hit_test(pos, notes) {
                    let id = notes[idx].id;
                    push_undo(notes, undo_stack, redo_stack);
                    if selected_notes.contains(&id) && selected_notes.len() > 1 {
                        let doomed = selected_notes.clone();
                        notes.retain(|n| !doomed.contains(&n.id));
                        selected_notes.clear();
                    } else {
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
    let (lane_rect, _) = ui.allocate_exact_size(egui::vec2(content_width, VELOCITY_LANE_HEIGHT), egui::Sense::hover());
    let lane_response = ui.interact(lane_rect, ui.id().with("piano_roll_velocity_lane"), egui::Sense::click_and_drag());
    let lane_keys_rect = egui::Rect::from_min_size(lane_rect.min, egui::vec2(KEY_COL_WIDTH, VELOCITY_LANE_HEIGHT));
    let lane_grid_rect = egui::Rect::from_min_max(egui::pos2(lane_rect.left() + KEY_COL_WIDTH, lane_rect.top()), lane_rect.max);
    let visuals = ui.visuals().clone();

    let painter = ui.painter();
    painter.rect_filled(lane_keys_rect, 0.0, visuals.faint_bg_color);
    painter.text(
        lane_keys_rect.center(),
        egui::Align2::CENTER_CENTER,
        "Vel",
        egui::FontId::proportional(10.0),
        visuals.weak_text_color(),
    );
    let lane_painter = painter.with_clip_rect(lane_grid_rect);
    lane_painter.rect_filled(lane_grid_rect, 0.0, visuals.extreme_bg_color);
    for beat in 0..=total_lines {
        let x = view.beat_to_x(lane_grid_rect, beat as f32);
        let is_bar = beat % beats_per_bar == 0;
        if is_bar {
            lane_painter.line_segment([egui::pos2(x, lane_grid_rect.top()), egui::pos2(x, lane_grid_rect.bottom())], egui::Stroke::new(1.0_f32, visuals.weak_text_color()));
        }
    }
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
        let bar = egui::Rect::from_min_max(egui::pos2(x - 2.0, lane_grid_rect.bottom() - h), egui::pos2(x + 2.0, lane_grid_rect.bottom()));
        lane_painter.rect_filled(bar, 1.0, color);
    }
    painter.line_segment(
        [egui::pos2(lane_keys_rect.right(), lane_rect.top()), egui::pos2(lane_keys_rect.right(), lane_rect.bottom())],
        egui::Stroke::new(1.5_f32, egui::Color32::from_gray(90)),
    );

    // Covers a plain click (no motion at all), a real drag, and every
    // frame the button is simply held down on this widget — belt and
    // braces, since what matters is that *some* velocity gets painted
    // for every kind of press, not just the ones that technically
    // register as a "drag".
    let lane_interacting = lane_response.clicked() || lane_response.dragged() || lane_response.is_pointer_button_down_on();
    if lane_response.drag_started() || lane_response.clicked() {
        push_undo(notes, undo_stack, redo_stack);
    }
    if lane_interacting {
        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
            if pos.x >= lane_grid_rect.left() {
                let beat = view.x_to_beat(lane_grid_rect, pos.x);
                let t = ((lane_grid_rect.bottom() - pos.y) / VELOCITY_LANE_HEIGHT).clamp(0.0, 1.0);
                let target_velocity = (t * 127.0).round().clamp(0.0, 127.0) as u8;
                let has_selection = !selected_notes.is_empty();
                for n in notes.iter_mut() {
                    let within = beat >= n.start_beat && beat < n.start_beat + n.length_beats;
                    let applies = if has_selection { selected_notes.contains(&n.id) && within } else { within };
                    if applies {
                        n.velocity = target_velocity;
                        *default_velocity = target_velocity;
                    }
                }
            }
        }
    }
}
