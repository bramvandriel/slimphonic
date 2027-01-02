//! The note-value lanes under the grid (Velocity, Release, Pan, Tuning) and the
//! controller lane: their gestures, the wheel, the drawing and the readouts.

use super::*;
use crate::automation::AutomationPoint;
use crate::ui::automation_ui::{
    automation_value_axis, curve_polyline, edit_curve_points, CurveEditRules, CurveMapping,
    EndPointTimes,
};

/// Velocity units per wheel notch (`velocity_scroll_targets`'s own
/// callers). `1` read as sluggish against a 0-127 range -- reported
/// live, asking for "5 times more responsive" against that original
/// per-notch step of `1`.
pub(super) const VELOCITY_SCROLL_STEP: i32 = 5;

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
pub(super) fn velocity_scroll_targets(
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

/// Everything the lower lane reads or writes; unpacks into the same names
/// `draw_panel` uses (see `NoteGridCtx`).
pub(super) struct LowerLaneCtx<'a> {
    /// The lane's interaction id, made from the panel's own `Ui` (the layout below nests it).
    pub(super) lane_id: egui::Id,
    /// The pitch axis of the clip's tab: the lane reaches only the notes it lets edit.
    pub(super) axis: PitchAxis,
    pub(super) notes: &'a mut crate::versioned::Versioned<Vec<MidiNote>>,
    pub(super) selected_notes: &'a mut HashSet<u64>,
    pub(super) history: &'a mut crate::edit_history::EditHistory<UndoSnapshot>,
    pub(super) default_velocity: &'a mut u8,
    pub(super) grid_division: &'a mut u32,
    pub(super) snap_enabled: &'a mut bool,
    pub(super) controllers: &'a mut Vec<ControllerCurve>,
    pub(super) lower_lane: &'a mut LowerLane,
    pub(super) content_width: f32,
    pub(super) lane_height: f32,
    pub(super) view: TimelineView,
    pub(super) grid_bars: u32,
    pub(super) meter: TimeSignature,
    /// How the notes play, for each bar's value mark; `None` marks the written value.
    pub(super) played: Option<&'a crate::midi_performance::PlayedNotes>,
    /// The pointer tool lets the lane edit; under Listen only the wheel and the right button do.
    pub(super) edits: bool,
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
pub(super) const LANE_BAR_HALF_WIDTH: f32 = 2.0;

/// The notes a sweep, a double-click or a wheel notch at `beat` reaches: the ones whose column
/// the pointer is in. A note owns the lane from its start up to the next later-starting note,
/// only the selected ones counting when a selection exists, and is reached only while its own
/// length, or its bar (`bar_beats` wide) when that is longer, still covers `beat`: in the gap
/// after a short note nothing is reached, not the long note underneath.
pub(super) fn reached_notes(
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

pub(super) fn lane_range(lane: LowerLane) -> (f32, f32) {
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

/// How long the value mark runs right of a bar's left edge, in points.
pub(super) const VALUE_MARK_LEN: f32 = 6.0;

/// The value `n` plays with in `lane`: the played pan or tuning where the played view has one,
/// else the written value (Velocity is played too; Release has no played value).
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

pub(super) fn set_lane_value(lane: LowerLane, n: &mut MidiNote, value: f32) {
    let (lo, hi) = lane_range(lane);
    let value = value.clamp(lo, hi);
    match lane {
        LowerLane::Release => n.release_velocity = value.round() as u8,
        // A curve inside a note is recorded, not edited: no gesture sets it.
        LowerLane::Expression(k) => {
            if !n.expressions.iter().any(|e| e.kind == k && e.is_curve()) {
                n.set_expression(k, value);
            }
        }
        _ => n.velocity = value.round() as u8,
    }
}

/// The lane's value for a pointer height, snapped: whole numbers for velocity and
/// release, 0.05 for pan and whole semitones for tuning; `precise` frees pan and
/// steps tuning in cents.
pub(super) fn lane_value_at(lane: LowerLane, y: f32, rect: egui::Rect, precise: bool) -> f32 {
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
        _ => raw.round(),
    }
}

pub(super) fn lane_readout(lane: LowerLane, value: f32) -> String {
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
        _ => format!("Vel {}", value.round() as i32),
    }
}

/// The four note lanes (Velocity, Release, Pan, Tuning): one value per
/// note, drawn as a bar. A drag sweeps the pointer's absolute value onto every note it
/// is in the column of (`reached_notes`), the wheel nudges, a double-click resets to the lane's default.
/// A right-drag draws a line that sets the notes it spans on release (`ramp_targets`).
/// Only the Velocity lane writes `default_velocity`.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_note_value_lane(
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

/// The fixed strip under the note grid: its mode picker, then either the note-value lanes
/// (`draw_note_value_lane`) or a controller's curve (`draw_controller_lane`).
pub(super) fn draw_lower_lane(ui: &mut egui::Ui, ctx: LowerLaneCtx<'_>) {
    let LowerLaneCtx {
        lane_id,
        axis,
        notes,
        selected_notes,
        history,
        default_velocity,
        grid_division,
        snap_enabled,
        controllers,
        lower_lane,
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

    // The pane's mode button, switching between Velocity and a controller.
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
            // Points snap in clip content beats, bars from content 0.
            let snap = ui
                .input(|i| crate::controls::current().snap(*snap_enabled, &i.modifiers))
                .then(|| SnapGrid::new(*grid_division, meter));
            draw_controller_lane(
                ui,
                lane_id.with("curve"),
                lane_grid_rect,
                view,
                target,
                controllers,
                history,
                notes,
                selected_notes,
                snap,
                edits,
            );
        }
    }
}

/// One controller's curve over the whole clip, edited with the automation editor's gestures;
/// a curve left without points is removed.
#[allow(clippy::too_many_arguments)]
fn draw_controller_lane(
    ui: &mut egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    view: TimelineView,
    target: MidiAutomationTarget,
    controllers: &mut Vec<ControllerCurve>,
    history: &mut crate::edit_history::EditHistory<UndoSnapshot>,
    notes: &[MidiNote],
    selected_notes: &HashSet<u64>,
    snap: Option<SnapGrid>,
    edits: bool,
) {
    let index = controllers.iter().position(|c| c.target == target);
    let mut points = index.map_or_else(Vec::new, |i| controllers[i].points.to_vec());
    let beat_to_x = |t: f32| view.beat_to_x(rect, t);
    let (top, bottom) = (rect.top() + 4.0, rect.bottom() - 4.0);
    let value_to_y = |v: f32| bottom - v / 100.0 * (bottom - top);
    if edits {
        let mapping = CurveMapping {
            time_to_x: &beat_to_x,
            x_to_time: &|x| view.x_to_beat(rect, x),
            value_to_y: &value_to_y,
            y_to_value: &|y| ((bottom - y) / (bottom - top) * 100.0).clamp(0.0, 100.0),
        };
        let rules = CurveEditRules {
            time_range: (0.0, f32::INFINITY),
            end_times: EndPointTimes::Free,
            max_points: None,
            snap,
            min_time_gap: 0.01,
            linked_end_values: false,
            wrap_period: None,
            new_point_id: points.iter().map(|p| p.id).max().unwrap_or(0) + 1,
            value_axis: automation_value_axis(),
        };
        let mut before_edit = |_: &[AutomationPoint]| {
            history.push(UndoSnapshot {
                notes: notes.to_vec(),
                selected: selected_notes.clone(),
                loop_markers: None,
                performance: None,
                controllers: Some(controllers.clone()),
            });
        };
        let result = edit_curve_points(
            ui,
            id,
            rect,
            &mut points,
            &mapping,
            &rules,
            &mut before_edit,
        );
        if result.edit.is_some() {
            let curve = ControllerCurve {
                target,
                points: points.as_slice().into(),
            };
            match index {
                Some(i) if points.is_empty() => drop(controllers.remove(i)),
                Some(i) => controllers[i] = curve,
                None => controllers.push(curve),
            }
        }
    }

    let painter = ui.painter().with_clip_rect(rect);
    if target == MidiAutomationTarget::PitchBend {
        let y = value_to_y(50.0);
        let stroke = egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color());
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            stroke,
        );
    }
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return;
    };
    let color = crate::theme::palette().waveform_selected;
    let visible = (
        view.x_to_beat(rect, rect.left()),
        view.x_to_beat(rect, rect.right()),
    );
    let mut line = curve_polyline(&points, visible, &beat_to_x, &value_to_y);
    // The value is held beyond both ends.
    let held = |x: f32, p: &AutomationPoint| egui::pos2(x, value_to_y(p.value));
    let from = held(rect.left().min(beat_to_x(first.time_beats)), first);
    line.insert(0, from);
    line.push(held(rect.right().max(beat_to_x(last.time_beats)), last));
    painter.add(egui::Shape::line(line, egui::Stroke::new(2.0_f32, color))); // line, not a border: the controller curve
    let shown: Vec<egui::Pos2> = points
        .iter()
        .filter(|p| p.time_beats >= visible.0 && p.time_beats <= visible.1)
        .map(|p| held(beat_to_x(p.time_beats), p))
        .collect();
    // A dense recording would be one smear of circles.
    if shown.len() as f32 <= rect.width() / 8.0 {
        for center in shown {
            painter.circle_filled(center, 4.0, color);
            painter.circle_stroke(
                center,
                4.0,
                egui::Stroke::new(1.0_f32, egui::Color32::WHITE),
            );
        }
    }
}
