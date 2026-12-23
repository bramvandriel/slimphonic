//! The "Top view" pane's gestures (plan 29 section 3): the palette row
//! (+ Rattle, + Mic 2, the 1 mic / 2 mics pills), the canvas's clicks,
//! drags, scrolls, context menu and keys, and the info line under it.
//!
//! Every move is a parameter write through `parameters::apply_user_edit`,
//! with `set_user_controlled` held from a drag's start to its stop (the
//! Material pad's pattern): automation yields for the gesture, and the
//! editor window's undo (`param_undo`) records one entry per gesture. An
//! add or a remove writes all of its values in one frame, so it is one
//! entry too. The pure parts (where a drag lands, what an add writes,
//! what the info line says) are functions of the model, tested directly;
//! the gestures are tested frame by frame through the real widget.

use crate::ui::widgets::MenuUntilClosedExt;
use eframe::egui;
use physmod_core::canvas::{self as geo, Outline, Zone};
use physmod_core::params as lp;

use super::canvas::{self, Inspected, Layout, Model, Target, View, CANVAS_SIZE};
use crate::effects::{find_control, EffectControl};
use crate::ui::widgets::{
    button_pill, pill_row, pill_width_padded, widget_state_scope, WidgetState, PILL_SPACING,
};

/// A mic snaps to the other mic's mirror image and to the centre line
/// within this many points (Shift drags free).
pub(super) const SNAP_PX: f32 = 6.0;
/// Degrees of aim per point of scroll over a mic (a wheel notch is ~50
/// points: about 10 degrees).
const AIM_PER_SCROLL: f64 = 0.2;
/// The info line's height (pt) and the palette row's.
pub(super) const INFO_HEIGHT: f32 = 16.0;
/// Rattles stay this far inside the outline (Size units).
const RATTLE_MARGIN: f64 = 0.02;

/// A palette chip being dragged onto the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Chip {
    Rattle,
    Mic,
}

/// A drag in progress: what it moves and the offset from the pointer to
/// the object's own point (so the object never jumps to the pointer).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Drag {
    pub target: Target,
    pub grab: egui::Vec2,
}

/// The pane's state per instance (egui memory, keyed by the panel's
/// salt).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct State {
    /// The canvas was pressed last (Delete and Esc act on it).
    pub focused: bool,
    pub drag: Option<Drag>,
    /// Where the last right-click landed (its context menu's subject).
    pub menu: Option<(Target, egui::Pos2)>,
    pub chip: Option<Chip>,
    /// The canvas's rect last frame (a chip dropped from the palette row,
    /// drawn before it, lands by it).
    pub canvas: Option<egui::Rect>,
}

fn state_id(salt: usize) -> egui::Id {
    egui::Id::new(("luthier_top_view", salt))
}

/// Param `id`'s control among `controls`.
pub(super) fn control(controls: &[EffectControl], id: u32) -> Option<&EffectControl> {
    lp::spec(id).and_then(|s| find_control(controls, s.name))
}

/// Writes each (id, value) as a user edit.
pub(super) fn write(controls: &[EffectControl], writes: &[(u32, f64)]) {
    for &(id, v) in writes {
        if let Some(c) = control(controls, id) {
            crate::parameters::apply_user_edit(c, v as f32);
        }
    }
}

/// Holds (or lets go of) the params a drag moves, so automation leaves
/// them alone mid-gesture.
fn hold(controls: &[EffectControl], ids: &[u32], held: bool) {
    for &id in ids {
        if let Some(c) = control(controls, id) {
            c.set_user_controlled(held);
        }
    }
}

/// The params dragging `target` moves.
pub(super) fn drag_ids(target: Target, model: &Model) -> Vec<u32> {
    match target {
        Target::Mic(m) => vec![
            lp::mic_param(m, lp::mic::ANGLE),
            lp::mic_param(m, lp::mic::DISTANCE),
        ],
        Target::AimHandle(m) => vec![lp::mic_param(m, lp::mic::AIM)],
        Target::Rattle(s) => vec![
            lp::rattle_param(s, lp::rattle::X),
            lp::rattle_param(s, lp::rattle::Y),
        ],
        Target::Sym(s) => vec![lp::sym_param(s, lp::sym::PLACE)],
        Target::Exciter => vec![lp::POSITION + 2 * model.exciter as u32],
        Target::Damper => vec![lp::DAMPER_POSITION],
        Target::String(_) | Target::Board | Target::Outside => Vec::new(),
    }
}

/// Where `target` is drawn (the point a drag carries).
fn anchor(l: &Layout, target: Target) -> Option<egui::Pos2> {
    match target {
        Target::Mic(m) => l.mics.iter().find(|g| g.slot == m).map(|g| g.pos),
        Target::AimHandle(m) => l.mics.iter().find(|g| g.slot == m).and_then(|g| g.handle),
        Target::Rattle(s) => l.rattles.iter().find(|r| r.0 == s).map(|r| r.1),
        Target::Exciter => l.exciter,
        Target::Damper => l.damper,
        _ => None,
    }
}

/// Where a mic dragged to `p` lands: its (angle, travel), snapped to the
/// other mic's mirror image (a symmetric pair) and to the centre line
/// within `SNAP_PX` unless `free` (Shift).
pub(super) fn mic_drop(
    view: &View,
    outline: &Outline,
    model: &Model,
    m: usize,
    p: egui::Pos2,
    free: bool,
) -> (f64, f64) {
    let (angle, travel) = view.mic_placement(outline, p);
    if free {
        return (angle, travel);
    }
    if model.two_mics {
        let other = &model.mics[1 - m];
        let mirror = (-other.angle, other.travel);
        if view.mic_at(outline, mirror.0, mirror.1).distance(p) <= SNAP_PX {
            return mirror;
        }
    }
    if (p.x - view.centre.x).abs() <= SNAP_PX {
        let angle = if p.y >= view.centre.y { 0.0 } else { 180.0 };
        let r = (p - view.centre).length();
        return (angle, view.travel_at(outline.ray_extent(angle), r));
    }
    (angle, travel)
}

/// Where a rattle dragged to `p` lands, on the plate (kept on the board).
pub(super) fn rattle_drop(view: &View, outline: &Outline, p: egui::Pos2) -> (f64, f64) {
    let inside = outline.clamp_inside(view.canvas_of(p), RATTLE_MARGIN);
    let (u, v) = geo::canvas_to_plate(outline.template, inside);
    (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0))
}

/// The place a sympathetic string dragged sideways to `p` takes.
pub(super) fn sym_drop(view: &View, outline: &Outline, p: egui::Pos2) -> f64 {
    let t = outline.template;
    let (w, _) = geo::board_size(t);
    let u = geo::canvas_to_plate(t, view.canvas_of(p)).0;
    let room = outline.sym_room() / w;
    ((u - geo::bridge_point(t).0) / room.max(1e-6)).clamp(0.0, 1.0)
}

/// The position (cm on the A4 string) a glyph dragged to `p` along the
/// selected string takes, clamped to `id`'s range. Scaled by the whole
/// string's drawn length (the canvas may cut it at its top).
pub(super) fn glyph_drop(view: &View, model: &Model, l: &Layout, id: u32, p: egui::Pos2) -> f64 {
    let (foot, _) = l.strings[l.selected_string];
    let length = canvas::string_px(view, model.size_m).max(1.0);
    let cm = (foot.y - p.y) as f64 / length as f64 * physmod_core::defaults::LENGTH_A4_M * 100.0;
    lp::spec(id).map_or(cm, |spec| cm.clamp(spec.min, spec.max))
}

/// The values a drag of `drag` to pointer `pointer` writes.
pub(super) fn drag_writes(
    view: &View,
    model: &Model,
    l: &Layout,
    drag: Drag,
    pointer: egui::Pos2,
    free: bool,
) -> Vec<(u32, f64)> {
    let outline = Outline::new(model.template);
    let p = pointer + drag.grab;
    match drag.target {
        Target::Mic(m) => {
            let (angle, travel) = mic_drop(view, &outline, model, m, p, free);
            vec![
                (lp::mic_param(m, lp::mic::ANGLE), angle),
                (lp::mic_param(m, lp::mic::DISTANCE), travel),
            ]
        }
        Target::AimHandle(m) => {
            let mic = l.mics.iter().find(|g| g.slot == m).map(|g| g.pos);
            match mic {
                Some(at) => vec![(
                    lp::mic_param(m, lp::mic::AIM),
                    view.aim_toward(at, model.mics[m].angle, p),
                )],
                None => Vec::new(),
            }
        }
        Target::Rattle(s) => {
            let (u, v) = rattle_drop(view, &outline, p);
            vec![
                (lp::rattle_param(s, lp::rattle::X), u),
                (lp::rattle_param(s, lp::rattle::Y), v),
            ]
        }
        Target::Sym(s) => vec![(
            lp::sym_param(s, lp::sym::PLACE),
            sym_drop(view, &outline, p),
        )],
        Target::Exciter | Target::Damper => {
            let id = drag_ids(drag.target, model)[0];
            vec![(id, glyph_drop(view, model, l, id, p))]
        }
        Target::String(_) | Target::Board | Target::Outside => Vec::new(),
    }
}

/// What an added rattle writes: the first free slot on, at `at` (plate
/// coordinates) or its home spot, its knobs back to their defaults; the
/// slot, or `None` when all eight are in.
pub(super) fn add_rattle(
    model: &Model,
    at: Option<(f64, f64)>,
) -> Option<(usize, Vec<(u32, f64)>)> {
    let slot = model.rattle_on.iter().position(|on| !on)?;
    let default = |o: u32| lp::spec(lp::rattle_param(slot, o)).map_or(0.0, |s| s.default);
    let (x, y) = at.unwrap_or((default(lp::rattle::X), default(lp::rattle::Y)));
    let mut writes: Vec<(u32, f64)> = [
        lp::rattle::WEIGHT,
        lp::rattle::GAP,
        lp::rattle::STIFFNESS,
        lp::rattle::TONE,
        lp::rattle::EDGINESS,
    ]
    .into_iter()
    .map(|o| (lp::rattle_param(slot, o), default(o)))
    .collect();
    writes.push((lp::rattle_param(slot, lp::rattle::X), x));
    writes.push((lp::rattle_param(slot, lp::rattle::Y), y));
    writes.push((lp::rattle_param(slot, lp::rattle::ON), 1.0));
    Some((slot, writes))
}

/// What adding mic 2 writes: Mics to 2, and its place if dropped at one
/// (otherwise it keeps its own, so 1 mic / 2 mics is an A/B).
pub(super) fn add_mic(at: Option<(f64, f64)>) -> Vec<(u32, f64)> {
    let mut writes = vec![(lp::MICS, 1.0)];
    if let Some((angle, travel)) = at {
        writes.push((lp::mic_param(1, lp::mic::ANGLE), angle));
        writes.push((lp::mic_param(1, lp::mic::DISTANCE), travel));
    }
    writes
}

/// What removing `target` writes, if it can be removed here: a rattle,
/// or mic 2. Mic 1 and the strings can't (their counts live in the
/// panes).
pub(super) fn remove(target: Target) -> Option<Vec<(u32, f64)>> {
    match target {
        Target::Rattle(s) => Some(vec![(lp::rattle_param(s, lp::rattle::ON), 0.0)]),
        Target::Mic(1) | Target::AimHandle(1) => Some(vec![(lp::MICS, 0.0)]),
        _ => None,
    }
}

/// Why `target` can't be removed here (the hover and the menu say it).
pub(super) fn why_not_removable(target: Target) -> Option<&'static str> {
    match target {
        Target::Mic(0) | Target::AimHandle(0) => {
            Some("Mic 1 always plays; switch to 1 mic to hear it alone")
        }
        Target::Sym(_) => Some("Set how many sympathetic strings in Global"),
        Target::String(_) | Target::Exciter | Target::Damper => {
            Some("Set how many strings in the String pane")
        }
        _ => None,
    }
}

/// The selection a click on `target` makes (`None`: it leaves the
/// inspector as it is).
pub(super) fn selection_for(target: Target) -> Option<Inspected> {
    match target {
        Target::Mic(m) | Target::AimHandle(m) => Some(Inspected::Mic(m)),
        Target::Rattle(s) => Some(Inspected::Rattle(s)),
        Target::Sym(s) => Some(Inspected::Sym(s)),
        Target::Board | Target::Outside => Some(Inspected::Cabinet),
        Target::String(_) | Target::Exciter | Target::Damper => None,
    }
}

const EXCITER_NAMES: [&str; 4] = ["Pick", "Finger", "Hammer", "Bow"];

fn zone_name(travel: f64) -> &'static str {
    match geo::zone_of_travel(travel) {
        Zone::Inside => "inside",
        Zone::Close => "close",
        Zone::Far => "far",
    }
}

fn mic_name(model: &Model, m: usize) -> String {
    match (model.two_mics, m) {
        (false, _) => "Mic 1".to_string(),
        (true, 0) => "Mic 1 (L)".to_string(),
        (true, _) => "Mic 2 (R)".to_string(),
    }
}

fn aim_text(aim: f64) -> String {
    if aim.abs() < 0.5 {
        "aimed at the box".to_string()
    } else {
        format!("aim {aim:+.0}°")
    }
}

/// The info line (plan 29: Ableton's Info View): live values while
/// dragging, what the hovered object is and does, a hint otherwise.
pub(super) fn info_line(
    model: &Model,
    hovered: Option<Target>,
    dragging: Option<Target>,
) -> String {
    if let Some(t) = dragging {
        return match t {
            Target::Mic(m) | Target::AimHandle(m) => {
                let mic = &model.mics[m];
                let distance = geo::describe_distance(mic.travel, Some(model.size_m));
                let place = match geo::zone_of_travel(mic.travel) {
                    Zone::Inside => distance,
                    _ => format!("{} {distance} from the board", zone_name(mic.travel)),
                };
                format!(
                    "{} · {place} · {} · {}",
                    mic_name(model, m),
                    geo::describe_angle(mic.angle),
                    aim_text(mic.aim)
                )
            }
            Target::Rattle(s) => {
                let (x, y) = model.rattle_at[s];
                format!(
                    "Rattle {} · across {:.0} % · along {:.0} %",
                    s + 1,
                    x * 100.0,
                    y * 100.0
                )
            }
            Target::Sym(s) => {
                let outline = Outline::new(model.template);
                let m = geo::sym_offset_m(&outline, model.sym_place[s], model.size_m);
                format!(
                    "Sym {} · {:.0} cm from the main string's bridge",
                    s + 1,
                    m * 100.0
                )
            }
            Target::Exciter => format!(
                "{} position · {:.1} cm from the bridge",
                EXCITER_NAMES[model.exciter], model.position_cm
            ),
            Target::Damper => format!(
                "Damper · {:.1} cm from the bridge",
                model.damper_cm.unwrap_or(0.0)
            ),
            _ => String::new(),
        };
    }
    match hovered {
        Some(Target::Mic(m)) => {
            let pattern = if model.mics[m].cardioid {
                "Cardioid · drag to move, drag the dot to aim, scroll to turn"
            } else {
                "Omni · drag to move"
            };
            let remove = if m == 0 {
                ""
            } else {
                ", right-click to remove"
            };
            format!("{} · {pattern}{remove}", mic_name(model, m))
        }
        Some(Target::AimHandle(m)) => format!(
            "{} aim · drag to turn it, double-click to face the box",
            mic_name(model, m)
        ),
        Some(Target::Rattle(s)) => format!(
            "Rattle {} · drag it over the board, right-click or Delete to remove",
            s + 1
        ),
        Some(Target::Sym(s)) => format!(
            "Sym {} · {} · drag across the board: nearer the bridge couples sooner and stronger",
            s + 1,
            model.sym_label[s]
        ),
        Some(Target::String(s)) => format!("String {} · click to select it", s + 1),
        Some(Target::Exciter) => format!(
            "{} position · drag along the string",
            EXCITER_NAMES[model.exciter]
        ),
        Some(Target::Damper) => "Damper · drag along the string".to_string(),
        Some(Target::Board) => {
            "Cabinet · click to edit it, right-click to add a rattle here".into()
        }
        Some(Target::Outside) if !model.two_mics => {
            "Right-click to add mic 2 here, or + Mic 2".to_string()
        }
        _ => "Drag the mic · + adds rattles and a second mic".to_string(),
    }
}

/// What a click on the 1 mic / 2 mics pills shows.
const MICS_LABELS: [&str; 2] = ["1 mic", "2 mics"];
pub(super) const RATTLE_CHIP: &str = "+ Rattle 4/4";
pub(super) const MIC_CHIP: &str = "+ Mic 2";

/// The palette row: + Rattle (n/4), + Mic 2, and the 1 mic / 2 mics
/// pills. A chip clicked adds at its default spot; dragged onto the
/// canvas, at the drop point (resolved by the canvas: `State::chip`).
fn palette_row(
    ui: &mut egui::Ui,
    controls: &[EffectControl],
    model: &Model,
    state: &mut State,
    inspected: &mut Inspected,
) {
    let rattles = model.rattle_on.iter().filter(|on| **on).count();
    let pad = 10.0;
    let body = egui::TextStyle::Body.resolve(ui.style());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PILL_SPACING;
        let rattle_label = format!("+ Rattle {rattles}/{}", lp::MAX_RATTLES);
        let room = rattles < lp::MAX_RATTLES;
        let resp = widget_state_scope(ui, WidgetState::active_if(room), |ui| {
            button_pill(
                ui,
                &rattle_label,
                false,
                pill_width_padded(ui, &[RATTLE_CHIP], &body, pad, 0.0),
            )
        })
        .on_hover_text(if room {
            "Add a rattle (click), or drag it onto the board"
        } else {
            "All four rattles are in: remove one first"
        });
        chip_gesture(
            ui,
            controls,
            model,
            state,
            inspected,
            &resp,
            Chip::Rattle,
            room,
        );
        let can_add_mic = !model.two_mics;
        let resp = widget_state_scope(ui, WidgetState::active_if(can_add_mic), |ui| {
            button_pill(
                ui,
                MIC_CHIP,
                false,
                pill_width_padded(ui, &[MIC_CHIP], &body, pad, 0.0),
            )
        })
        .on_hover_text(if can_add_mic {
            "Add the second mic (click: where it last stood), or drag it into place"
        } else {
            "Both mics are in: right-click mic 2 to remove it"
        });
        chip_gesture(
            ui,
            controls,
            model,
            state,
            inspected,
            &resp,
            Chip::Mic,
            can_add_mic,
        );
        ui.add_space(8.0);
        let width = pill_width_padded(ui, &MICS_LABELS, &body, pad, 0.0);
        let lit = usize::from(model.two_mics);
        let tips = [MICS_TIP; 2];
        if let Some(i) = pill_row(ui, &MICS_LABELS, Some(lit), width, &tips) {
            if i != lit {
                write(controls, &[(lp::MICS, i as f64)]);
                if i == 0 && *inspected == Inspected::Mic(1) {
                    *inspected = Inspected::Mic(0);
                }
            }
        }
    });
}

/// The 1 mic / 2 mics tooltip (plan 28.2).
pub(super) const MICS_TIP: &str = "One mic is mono: mic 1 on both sides, the strings placed a \
     little toward where they sit across from it. Two mics: mic 1 left, mic 2 right. Mic 2 keeps \
     its place while off, so this is an instant A/B.";

/// A palette chip's click (add at the default spot) and drag (carried to
/// the canvas, dropped there).
#[allow(clippy::too_many_arguments)]
fn chip_gesture(
    ui: &egui::Ui,
    controls: &[EffectControl],
    model: &Model,
    state: &mut State,
    inspected: &mut Inspected,
    resp: &egui::Response,
    chip: Chip,
    enabled: bool,
) {
    if !enabled {
        return;
    }
    if resp.clicked() {
        add(controls, model, chip, None, inspected);
    }
    if resp.drag_started_by(egui::PointerButton::Primary) {
        state.chip = Some(chip);
    }
    if state.chip == Some(chip) && resp.dragged_by(egui::PointerButton::Primary) {
        if let Some(p) = ui.ctx().pointer_latest_pos() {
            let painter = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("luthier_chip_ghost"),
            ));
            let colour = match chip {
                Chip::Rattle => canvas::BRASS,
                Chip::Mic => canvas::mic_colour(1),
            };
            painter.circle_filled(p, canvas::MIC_RADIUS, colour.gamma_multiply(0.7));
        }
    }
    if state.chip == Some(chip) && resp.drag_stopped() {
        state.chip = None;
        let pointer = ui.ctx().pointer_latest_pos();
        if let (Some(p), Some(rect)) = (pointer, state.canvas) {
            if rect.contains(p) {
                let view = View::new(rect);
                let outline = Outline::new(model.template);
                let at = match chip {
                    Chip::Rattle => {
                        let (u, v) = rattle_drop(&view, &outline, p);
                        Some((u, v))
                    }
                    Chip::Mic => Some(view.mic_placement(&outline, p)),
                };
                add(controls, model, chip, at, inspected);
            }
        }
    }
}

/// Adds `chip`'s object (at `at`: a rattle's plate point, a mic's angle
/// and travel) and selects it.
fn add(
    controls: &[EffectControl],
    model: &Model,
    chip: Chip,
    at: Option<(f64, f64)>,
    inspected: &mut Inspected,
) {
    match chip {
        Chip::Rattle => {
            if let Some((slot, writes)) = add_rattle(model, at) {
                write(controls, &writes);
                *inspected = Inspected::Rattle(slot);
            }
        }
        Chip::Mic => {
            if !model.two_mics {
                write(controls, &add_mic(at));
                *inspected = Inspected::Mic(1);
            }
        }
    }
}

/// The whole pane's content: palette row, canvas, info line. `string`
/// is the String pane's selected excited string (a click on a string
/// selects it), `inspected` the inspector's subject; both change with
/// the gestures.
pub(super) fn top_view(
    ui: &mut egui::Ui,
    controls: &[EffectControl],
    string: &mut usize,
    inspected: &mut Inspected,
    workshop: bool,
    salt: usize,
) {
    let id = state_id(salt);
    let mut state: State = ui.memory(|m| m.data.get_temp(id)).unwrap_or_default();
    let model = canvas::model_of(controls, *string, workshop);
    ui.vertical(|ui| {
        palette_row(ui, controls, &model, &mut state, inspected);
        let info = canvas_gestures(ui, controls, string, inspected, workshop, &mut state, id);
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(CANVAS_SIZE.x, INFO_HEIGHT), egui::Sense::hover());
        ui.painter().with_clip_rect(rect).text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            info,
            egui::TextStyle::Small.resolve(ui.style()),
            ui.visuals().text_color(),
        );
    });
    ui.memory_mut(|m| m.data.insert_temp(id, state));
}

/// The canvas: draws it and runs its gestures; returns the info line.
fn canvas_gestures(
    ui: &mut egui::Ui,
    controls: &[EffectControl],
    string: &mut usize,
    inspected: &mut Inspected,
    workshop: bool,
    state: &mut State,
    id: egui::Id,
) -> String {
    let (rect, _) = ui.allocate_exact_size(CANVAS_SIZE, egui::Sense::hover());
    let resp = ui.interact(rect, id.with("canvas"), egui::Sense::click_and_drag());
    state.canvas = Some(rect);
    let view = View::new(rect);
    let model = canvas::model_of(controls, *string, workshop);
    let l = canvas::layout(&view, &model);
    let primary = egui::PointerButton::Primary;
    // The precision modifier frees a drag from the canvas's snapping.
    let free = ui.input(|i| !crate::controls::current().snap(true, &i.modifiers));
    let pressed_here = ui.input(|i| i.pointer.any_pressed()) && resp.hovered();
    if ui.input(|i| i.pointer.any_pressed()) && !resp.hovered() {
        state.focused = false;
    }
    if pressed_here {
        state.focused = true;
    }
    let mut changed = false;
    // A drag: what was under the press, carried by the pointer.
    if resp.drag_started_by(primary) {
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .unwrap_or(rect.center());
        let target = canvas::hit(&l, origin, *inspected);
        let grab = anchor(&l, target).map_or(egui::Vec2::ZERO, |a| a - origin);
        if let Some(sel) = selection_for(target) {
            *inspected = sel;
        }
        if let Target::String(s) = target {
            *string = s;
        }
        hold(controls, &drag_ids(target, &model), true);
        state.drag = Some(Drag { target, grab });
    }
    if let (Some(drag), true) = (state.drag, resp.dragged_by(primary)) {
        if let Some(p) = resp.interact_pointer_pos() {
            write(controls, &drag_writes(&view, &model, &l, drag, p, free));
            changed = true;
        }
    }
    if resp.drag_stopped() {
        if let Some(drag) = state.drag.take() {
            hold(controls, &drag_ids(drag.target, &model), false);
        }
    }
    // A click selects; a double-click on an aim handle faces the box.
    if resp.clicked_by(primary) {
        if let Some(p) = resp.interact_pointer_pos() {
            let target = canvas::hit(&l, p, *inspected);
            if let Some(sel) = selection_for(target) {
                *inspected = sel;
            }
            if let Target::String(s) = target {
                *string = s;
            }
        }
    }
    if resp.double_clicked_by(primary) {
        if let Some(p) = resp.interact_pointer_pos() {
            if let Target::AimHandle(m) = canvas::hit(&l, p, *inspected) {
                write(controls, &[(lp::mic_param(m, lp::mic::AIM), 0.0)]);
                changed = true;
            }
        }
    }
    // Scrolling over a mic turns it.
    let hovered = resp.hover_pos().map(|p| canvas::hit(&l, p, *inspected));
    if let Some(Target::Mic(m) | Target::AimHandle(m)) = hovered {
        let natural = crate::platform::os::natural_scrolling();
        let scroll =
            ui.input(|i| crate::ui::widgets::up_is_more(i.smooth_scroll_delta, natural).y) as f64;
        if scroll != 0.0 && model.mics[m].cardioid {
            let aim = geo::wrap_degrees(model.mics[m].aim + AIM_PER_SCROLL * scroll);
            write(controls, &[(lp::mic_param(m, lp::mic::AIM), aim)]);
            changed = true;
        }
    }
    // The context menu: add here, remove this.
    if resp.secondary_clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            state.menu = Some((canvas::hit(&l, p, *inspected), p));
        }
    }
    resp.context_menu_until_closed(|ui| {
        if let Some((target, at)) = state.menu {
            if context_menu(ui, controls, &view, &model, target, at, inspected) {
                ui.close();
            }
        }
    });
    // Keys, while the canvas has the pointer or was pressed last and no
    // text field takes them.
    let keys = (state.focused || resp.hovered()) && !ui.ctx().egui_wants_keyboard_input();
    if keys {
        let delete = ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
        });
        if delete {
            if let Some(target) = inspected.target() {
                if let Some(writes) = remove(target) {
                    write(controls, &writes);
                    *inspected = Inspected::Cabinet;
                    changed = true;
                }
            }
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            *inspected = Inspected::Cabinet;
        }
    }
    // Draw what the gestures left (this frame's writes included).
    let model = if changed {
        canvas::model_of(controls, *string, workshop)
    } else {
        model
    };
    let l = if changed {
        canvas::layout(&view, &model)
    } else {
        l
    };
    let dragging = state.drag.map(|d| d.target);
    let marks = canvas::Marks {
        hovered: dragging.or(hovered),
        selected: *inspected,
    };
    canvas::draw(ui.painter(), &view, &model, &l, marks);
    let tip = hovered.and_then(why_not_removable);
    if let (Some(tip), true) = (tip, resp.hovered() && dragging.is_none()) {
        resp.clone().on_hover_text(tip);
    }
    info_line(&model, hovered, dragging)
}

/// The right-click menu for `target` (pressed at `at`); `true` once an
/// entry was taken.
fn context_menu(
    ui: &mut egui::Ui,
    controls: &[EffectControl],
    view: &View,
    model: &Model,
    target: Target,
    at: egui::Pos2,
    inspected: &mut Inspected,
) -> bool {
    let outline = Outline::new(model.template);
    match target {
        Target::Rattle(s) => {
            if ui.button(format!("Remove rattle {}", s + 1)).clicked() {
                write(controls, &[(lp::rattle_param(s, lp::rattle::ON), 0.0)]);
                *inspected = Inspected::Cabinet;
                return true;
            }
        }
        Target::Mic(1) | Target::AimHandle(1) => {
            if ui.button("Remove mic 2").clicked() {
                write(controls, &[(lp::MICS, 0.0)]);
                *inspected = Inspected::Mic(0);
                return true;
            }
        }
        Target::Board => {
            let room = model.rattle_on.iter().any(|on| !on);
            let resp = ui.add_enabled(room, egui::Button::new("Add rattle here"));
            if resp.clicked() {
                let at = rattle_drop(view, &outline, at);
                add(controls, model, Chip::Rattle, Some(at), inspected);
                return true;
            }
        }
        Target::Outside => {
            let resp = ui.add_enabled(!model.two_mics, egui::Button::new("Add mic 2 here"));
            if resp.clicked() {
                let at = view.mic_placement(&outline, at);
                add(controls, model, Chip::Mic, Some(at), inspected);
                return true;
            }
        }
        other => {
            ui.label(why_not_removable(other).unwrap_or("Nothing to add or remove here"));
        }
    }
    false
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use physmod_core::bridge::Template;

    fn view() -> View {
        View::new(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), CANVAS_SIZE))
    }

    #[test]
    fn a_mic_snaps_to_its_mirror_and_the_centre_line_unless_free() {
        let v = view();
        let model = Model::default();
        let o = Outline::new(Template::Rounded);
        // Mic 1 dropped a few points off mic 2's mirror image.
        let mirror = v.mic_at(&o, -model.mics[1].angle, model.mics[1].travel);
        let near = mirror + egui::vec2(3.0, -2.0);
        let snapped = mic_drop(&v, &o, &model, 0, near, false);
        assert_eq!(snapped, (-model.mics[1].angle, model.mics[1].travel));
        let free = mic_drop(&v, &o, &model, 0, near, true);
        assert!(free != snapped);
        // On the centre line in front: angle 0.
        let below = v.centre + egui::vec2(4.0, 150.0);
        assert_eq!(mic_drop(&v, &o, &model, 0, below, false).0, 0.0);
        assert!(mic_drop(&v, &o, &model, 0, below, true).0 != 0.0);
    }

    #[test]
    fn adds_and_removes_write_whole_objects() {
        let mut model = Model::default();
        let (slot, writes) = add_rattle(&model, Some((0.3, 0.4))).unwrap();
        assert_eq!(slot, 0);
        assert!(writes.contains(&(lp::rattle_param(0, lp::rattle::ON), 1.0)));
        assert!(writes.contains(&(lp::rattle_param(0, lp::rattle::X), 0.3)));
        assert!(writes.contains(&(lp::rattle_param(0, lp::rattle::GAP), 0.03)));
        model.rattle_on = [true; lp::MAX_RATTLES];
        model.rattle_on[2] = false;
        assert_eq!(add_rattle(&model, None).unwrap().0, 2);
        model.rattle_on[2] = true;
        assert!(add_rattle(&model, None).is_none());
        assert_eq!(remove(Target::Mic(1)), Some(vec![(lp::MICS, 0.0)]));
        assert_eq!(remove(Target::Mic(0)), None);
        assert!(why_not_removable(Target::Mic(0)).is_some());
        assert_eq!(add_mic(None), vec![(lp::MICS, 1.0)]);
    }

    #[test]
    fn the_info_line_explains_and_reports() {
        let model = Model::default();
        assert_eq!(
            info_line(&model, None, None),
            "Drag the mic · + adds rattles and a second mic"
        );
        let hover = info_line(&model, Some(Target::Mic(0)), None);
        assert!(hover.starts_with("Mic 1 (L) · Cardioid"), "{hover}");
        assert!(!hover.contains("remove"));
        let drag = info_line(&model, None, Some(Target::Mic(1)));
        assert_eq!(
            drag,
            "Mic 2 (R) · close 15 cm from the board · +20° · aimed at the box"
        );
    }

    #[test]
    fn drops_land_where_dragged() {
        let v = view();
        let o = Outline::new(Template::Rounded);
        // A rattle dragged far off the board stays on it.
        let (u, w) = rattle_drop(&v, &o, v.rect.left_top());
        let c = geo::plate_to_canvas(Template::Rounded, (u, w));
        assert!(o.signed_distance(c) < 0.0);
        // A sympathetic string: on the bridge 0, at the room's end 1.
        let (bu, bv) = geo::bridge_point(Template::Rounded);
        let on_bridge = v.screen_of(geo::plate_to_canvas(Template::Rounded, (bu, bv)));
        assert!(sym_drop(&v, &o, on_bridge) < 1e-3);
        assert_eq!(sym_drop(&v, &o, v.rect.right_center()), 1.0);
    }

    /// A control for every Luthier param, at its default.
    pub(in crate::ui::luthier_ui) fn all_controls() -> Vec<EffectControl> {
        lp::PARAMS
            .iter()
            .map(|p| {
                EffectControl::new(
                    p.name.to_string(),
                    std::sync::Arc::new(crate::atomic_value::AtomicF32::new(p.default as f32)),
                    p.min as f32,
                    p.max as f32,
                    p.default as f32,
                )
            })
            .collect()
    }

    /// The top view in one `Context` across frames (StyleGuide 8: a press
    /// and its release on separate frames), with the editor window's undo
    /// wrapped around each frame as `effects_ui` does.
    struct Rig {
        ctx: egui::Context,
        controls: Vec<EffectControl>,
        string: usize,
        inspected: Inspected,
        undo: crate::param_undo::ParamUndo,
        time: f64,
        /// A text field holds the keyboard (Delete must not reach the
        /// canvas then).
        typing: bool,
    }

    const TEXT_ID: &str = "luthier_rig_text";

    impl Rig {
        fn new() -> Self {
            let mut rig = Self {
                ctx: crate::fonts::context(),
                controls: all_controls(),
                string: 0,
                inspected: Inspected::Cabinet,
                undo: Default::default(),
                time: 0.0,
                typing: false,
            };
            rig.undo.bind(&rig.controls);
            rig.frame(Vec::new());
            rig
        }

        fn frame_with(&mut self, events: Vec<egui::Event>, modifiers: egui::Modifiers) {
            self.time += 0.05;
            let input = egui::RawInput {
                events,
                modifiers,
                time: Some(self.time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let (controls, string, inspected, typing) = (
                &self.controls,
                &mut self.string,
                &mut self.inspected,
                self.typing,
            );
            let scope = crate::param_undo::EditScope::enter();
            let _ = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                egui::Area::new(egui::Id::new("rig"))
                    .fixed_pos(egui::pos2(10.0, 10.0))
                    .show(ctx, |ui| {
                        top_view(ui, controls, string, inspected, true, 1);
                        let mut text = String::from("12");
                        let field = ui
                            .add(egui::TextEdit::singleline(&mut text).id(egui::Id::new(TEXT_ID)));
                        if typing {
                            field.request_focus();
                        }
                    });
            });
            let input = crate::param_undo::GestureInput::from_ctx(&self.ctx);
            self.undo.absorb(scope.finish(), &self.controls, input);
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.frame_with(events, egui::Modifiers::NONE);
        }

        fn state(&self) -> State {
            self.ctx
                .memory(|m| m.data.get_temp::<State>(state_id(1)))
                .unwrap()
        }

        fn view(&self) -> View {
            View::new(self.state().canvas.unwrap())
        }

        fn model(&self) -> Model {
            canvas::model_of(&self.controls, self.string, true)
        }

        fn layout(&self) -> Layout {
            canvas::layout(&self.view(), &self.model())
        }

        fn value(&self, id: u32) -> f32 {
            control(&self.controls, id).unwrap().value.get()
        }

        fn button(pos: egui::Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }
        }

        fn press(&mut self, at: egui::Pos2) {
            self.frame(vec![egui::Event::PointerMoved(at)]);
            self.frame(vec![Self::button(at, egui::PointerButton::Primary, true)]);
        }

        fn release(&mut self, at: egui::Pos2) {
            self.frame(vec![Self::button(at, egui::PointerButton::Primary, false)]);
            self.frame(Vec::new());
        }

        fn click(&mut self, at: egui::Pos2) {
            self.press(at);
            self.release(at);
        }

        /// Press at `from`, move to `to` over a few frames, and (unless
        /// `hold`) release there; what the drag held is checked between.
        fn drag(&mut self, from: egui::Pos2, to: egui::Pos2, held: &[u32]) {
            self.press(from);
            for k in 1..=4 {
                let p = from + (to - from) * (k as f32 / 4.0);
                self.frame(vec![egui::Event::PointerMoved(p)]);
                for &id in held {
                    assert!(
                        control(&self.controls, id).unwrap().is_user_controlled(),
                        "{id} held mid-drag"
                    );
                }
            }
            self.release(to);
        }

        fn key(&mut self, key: egui::Key) {
            let event = |pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(vec![event(true)]);
            self.frame(vec![event(false)]);
        }

        fn undo_count(&mut self) -> usize {
            let mut n = 0;
            while self.undo.undo(&self.controls, None) {
                n += 1;
            }
            n
        }
    }

    /// Dragging mic 1 moves it where `mic_drop` says, holds its angle and
    /// distance from automation for the drag (and lets go after), latches
    /// them over automation, shows live values on the info line, and is
    /// one undo entry that puts both back.
    #[test]
    fn dragging_a_mic_moves_it_as_one_undoable_gesture() {
        let mut rig = Rig::new();
        let ids = [
            lp::mic_param(0, lp::mic::ANGLE),
            lp::mic_param(0, lp::mic::DISTANCE),
        ];
        let before = ids.map(|id| rig.value(id));
        let from = rig.layout().mics[0].pos;
        let to = from + egui::vec2(-60.0, 30.0);
        rig.drag(from, to, &ids);
        let o = Outline::new(Template::Rounded);
        let (angle, travel) = mic_drop(&rig.view(), &o, &Model::default(), 0, to, false);
        assert!((rig.value(ids[0]) as f64 - angle).abs() < 0.01, "{angle}");
        assert!((rig.value(ids[1]) as f64 - travel).abs() < 1e-4, "{travel}");
        assert_eq!(rig.inspected, Inspected::Mic(0));
        for id in ids {
            let c = control(&rig.controls, id).unwrap();
            assert!(!c.is_user_controlled(), "let go after the drag");
            assert!(c.is_automation_overridden());
        }
        assert_eq!(rig.undo_count(), 1, "one entry per drag");
        assert_eq!(ids.map(|id| rig.value(id)), before);
    }

    /// The aim handle turns the mic; a double-click on it faces the box
    /// again; scrolling over the mic turns it too.
    #[test]
    fn the_aim_handle_and_the_scroll_turn_a_mic() {
        let mut rig = Rig::new();
        let aim = lp::mic_param(1, lp::mic::AIM);
        let g = rig.layout().mics[1];
        let handle = g.handle.unwrap();
        rig.drag(handle, handle + egui::vec2(25.0, 0.0), &[aim]);
        assert!(rig.value(aim).abs() > 20.0, "{}", rig.value(aim));
        let handle = rig.layout().mics[1].handle.unwrap();
        rig.click(handle);
        rig.click(handle);
        assert_eq!(rig.value(aim), 0.0, "double-click faces the box");
        let at = rig.layout().mics[1].pos;
        rig.frame(vec![egui::Event::PointerMoved(at)]);
        for _ in 0..6 {
            rig.frame(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                phase: egui::TouchPhase::Move,
                delta: egui::vec2(0.0, 30.0),
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        for _ in 0..20 {
            rig.frame(Vec::new());
        }
        assert!(rig.value(aim) > 5.0, "{}", rig.value(aim));
    }

    /// The + Rattle chip adds the first free rattle, selected, as one undo
    /// entry; Delete removes the selected one (one entry); Delete does
    /// nothing while a text field has the keyboard; mic 1 can't be
    /// removed, mic 2 can.
    #[test]
    fn adding_and_removing_through_the_palette_and_delete() {
        let mut rig = Rig::new();
        let on = lp::rattle_param(0, lp::rattle::ON);
        // The chip is the first pill of the palette row, at the pane's top
        // left.
        let chip = rig.state().canvas.unwrap().left_top() - egui::vec2(-20.0, 12.0);
        rig.click(chip);
        assert_eq!(rig.value(on), 1.0, "added");
        assert_eq!(rig.inspected, Inspected::Rattle(0));
        rig.typing = true;
        rig.frame(Vec::new());
        rig.key(egui::Key::Delete);
        assert_eq!(rig.value(on), 1.0, "a text field had the keyboard");
        rig.typing = false;
        rig.frame(Vec::new());
        let at = rig.layout().rattles[0].1;
        rig.click(at);
        rig.ctx
            .memory_mut(|m| m.surrender_focus(egui::Id::new(TEXT_ID)));
        rig.key(egui::Key::Delete);
        assert_eq!(rig.value(on), 0.0, "removed");
        assert_eq!(rig.inspected, Inspected::Cabinet);
        // Mic 1 stays, mic 2 goes.
        let mic1 = rig.layout().mics[0].pos;
        rig.click(mic1);
        rig.key(egui::Key::Delete);
        assert_eq!(rig.value(lp::MICS), 1.0, "mic 1 can't be removed");
        let mic2 = rig.layout().mics[1].pos;
        rig.click(mic2);
        rig.key(egui::Key::Backspace);
        assert_eq!(rig.value(lp::MICS), 0.0, "mic 2 removed");
        // Three gestures changed values: add, remove, remove mic 2.
        assert_eq!(rig.undo_count(), 3);
        assert_eq!(rig.value(on), 0.0);
        assert_eq!(rig.value(lp::MICS), 1.0);
    }

    /// A rattle dragged off the board stays on it; a click on the empty
    /// board selects the cabinet, Esc too.
    #[test]
    fn a_dragged_rattle_stays_on_the_board_and_clicks_select() {
        let mut rig = Rig::new();
        write(&rig.controls, &[(lp::rattle_param(2, lp::rattle::ON), 1.0)]);
        rig.frame(Vec::new());
        let at = rig.layout().rattles[0].1;
        let off = rig.state().canvas.unwrap().right_top() + egui::vec2(-5.0, 5.0);
        rig.drag(at, off, &[lp::rattle_param(2, lp::rattle::X)]);
        let x = rig.value(lp::rattle_param(2, lp::rattle::X)) as f64;
        let y = rig.value(lp::rattle_param(2, lp::rattle::Y)) as f64;
        let o = Outline::new(Template::Rounded);
        assert!(o.signed_distance(geo::plate_to_canvas(Template::Rounded, (x, y))) < 0.0);
        assert_eq!(rig.inspected, Inspected::Rattle(2));
        let board = rig
            .view()
            .screen_of(geo::plate_to_canvas(Template::Rounded, (0.7, 0.8)));
        rig.click(board);
        assert_eq!(rig.inspected, Inspected::Cabinet);
        rig.click(at);
        rig.key(egui::Key::Escape);
        assert_eq!(rig.inspected, Inspected::Cabinet);
    }

    /// With all four rattles in, "+ Rattle 4/4" is inactive, and with
    /// both mics "+ Mic 2" is: no hover tint, and a click adds nothing;
    /// with room, the click adds one.
    #[test]
    fn the_chips_are_inactive_once_there_is_no_room() {
        use crate::ui::panel_probe::{accent_frame, find_text, hover_and_click, paints_accent_in};
        for full in [false, true] {
            let controls = all_controls();
            for i in 0..lp::MAX_RATTLES {
                let on = control(&controls, lp::rattle_param(i, lp::rattle::ON)).unwrap();
                on.value.set(if full || i > 0 { 1.0 } else { 0.0 });
            }
            let mics = control(&controls, lp::MICS).unwrap();
            mics.value.set(if full { 1.0 } else { 0.0 });
            let rattles = || {
                (0..lp::MAX_RATTLES)
                    .filter(|&i| {
                        let on = control(&controls, lp::rattle_param(i, lp::rattle::ON));
                        on.unwrap().value.get() >= 0.5
                    })
                    .count()
            };
            let before = rattles();
            let ctx = crate::fonts::context();
            let (mut string, mut inspected) = (0, Inspected::Cabinet);
            let mut draw =
                |ui: &mut egui::Ui| top_view(ui, &controls, &mut string, &mut inspected, true, 1);
            let rattle_label = format!("+ Rattle {before}/{}", lp::MAX_RATTLES);
            for label in [rattle_label.as_str(), MIC_CHIP] {
                let out = accent_frame(&ctx, Vec::new(), &mut draw);
                let chip = find_text(&out.shapes, label).expect("the chip");
                let shapes = hover_and_click(&ctx, chip.center(), &mut draw);
                assert_eq!(paints_accent_in(&shapes, chip), !full, "{label}");
            }
            assert_eq!(rattles(), if full { before } else { before + 1 });
            assert_eq!(mics.value.get(), 1.0, "two mics either way");
        }
    }
}
