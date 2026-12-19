//! The two states every standard plugin-panel widget has: active (the
//! default) and inactive. Inactive looks exactly like a bypassed effect
//! slot in the MIDI and audio effects pane (`effects_ui::slot_look` builds its
//! bypassed colours from [`inactive_look`], so the two cannot drift), not
//! like egui's disabled fade, and takes no input.

use crate::project::pieces::PieceName;
use std::cell::Cell;

use eframe::egui;

/// Whether a widget, or a whole pane of them, is in use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WidgetState {
    #[default]
    Active,
    /// Greyed like a bypassed effect slot and inert.
    Inactive,
}

impl WidgetState {
    pub(crate) fn active_if(active: bool) -> Self {
        if active {
            Self::Active
        } else {
            Self::Inactive
        }
    }

    /// The state of whatever is drawn now: inactive inside a
    /// [`widget_state_scope`] that is.
    pub(crate) fn current() -> Self {
        Self::active_if(INACTIVE_DEPTH.with(Cell::get) == 0)
    }
}

/// The inactive colours, read off the theme the way a bypassed slot reads
/// them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InactiveLook {
    /// A heading's rule: as plain as a pane's border.
    pub(crate) underline: egui::Color32,
    /// What replaces the accent: knob arcs, curves.
    pub(crate) accent: egui::Color32,
    /// Every text, and through it the knobs' outline.
    pub(crate) text: egui::Color32,
    /// A pane's left edge, and a selected pill's fill: a grey a tad
    /// lighter than the pane, so neither calls for attention.
    pub(crate) edge: egui::Color32,
    /// An unselected pill's fill: the pane a little darker, still a pill
    /// but low-contrast.
    pub(crate) pill: egui::Color32,
    /// A selected pill's text: the plain text grey, lighter than the
    /// other inactive texts so the selection still reads.
    pub(crate) selected_pill_text: egui::Color32,
}

/// How far [`InactiveLook::edge`] is from the pane fill toward white.
const INACTIVE_EDGE_LIGHTEN: f32 = 0.1;
/// How far [`InactiveLook::pill`] is from the pane fill toward black.
const INACTIVE_PILL_DARKEN: f32 = 0.15;

/// The inactive look for `visuals`. `edge`, `pill` and
/// `selected_pill_text` read only what [`apply_inactive_visuals`] leaves
/// alone, so a widget inside an inactive scope gets the same ones.
pub(crate) fn inactive_look(visuals: &egui::Visuals) -> InactiveLook {
    let pane = visuals.widgets.noninteractive.bg_fill;
    InactiveLook {
        underline: visuals.widgets.noninteractive.bg_stroke.color,
        accent: visuals.text_color(),
        text: visuals.weak_text_color(),
        edge: pane.lerp_to_gamma(egui::Color32::WHITE, INACTIVE_EDGE_LIGHTEN),
        pill: pane.lerp_to_gamma(egui::Color32::BLACK, INACTIVE_PILL_DARKEN),
        selected_pill_text: visuals.widgets.noninteractive.fg_stroke.color,
    }
}

/// Puts [`inactive_look`] where the widgets read their colours: the
/// accent in `selection.bg_fill` (knob arcs, pills), the text in
/// `override_text_color` (labels, knob outlines).
pub(crate) fn apply_inactive_visuals(visuals: &mut egui::Visuals) {
    let look = inactive_look(visuals);
    visuals.selection.bg_fill = look.accent;
    visuals.override_text_color = Some(look.text);
}

thread_local! {
    /// How many inactive scopes the GUI thread is drawing inside, so a
    /// heading greys itself and a widget reading raw input stays out.
    static INACTIVE_DEPTH: Cell<u32> = const { Cell::new(0) };
}

thread_local! {
    /// How many [`held_scope`]s that hold are being drawn inside: the cover there is another
    /// installation's hold, not a state of this one (see [`under_hold`]).
    static HOLD_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Leaves one scope of a depth counter on drop, so a panic can't leave the thread greyed.
struct DepthGuard(&'static std::thread::LocalKey<Cell<u32>>);

impl DepthGuard {
    fn enter(depth: &'static std::thread::LocalKey<Cell<u32>>) -> Self {
        depth.with(|d| d.set(d.get() + 1));
        Self(depth)
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        self.0.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// Whether what is drawn now sits under a cover that is another installation's hold: the few
/// actions that only concern this machine (a knob's controller link) still reach through it.
pub(crate) fn under_hold() -> bool {
    HOLD_DEPTH.with(Cell::get) > 0
}

/// Draws `add_contents` in `state`. Active draws it straight into `ui`.
/// Inactive draws it in a child `Ui` with [`apply_inactive_visuals`] and
/// then covers it with one click-and-drag area, the topmost widget there,
/// so nothing under it is clicked, dragged or hovered. Not
/// `add_enabled_ui`: that fades every colour toward the background.
pub(crate) fn widget_state_scope<R>(
    ui: &mut egui::Ui,
    state: WidgetState,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    scope_with_why(ui, state, None, None, add_contents)
}

/// [`widget_state_scope`] whose inactive cover says `why` on hover (the
/// cover swallows the content's own hover text).
pub(crate) fn widget_state_scope_why<R>(
    ui: &mut egui::Ui,
    state: WidgetState,
    why: &str,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    scope_with_why(ui, state, Some(why), None, add_contents)
}

/// [`widget_state_scope_why`] for `piece`, which another installation holds: inactive with the
/// holder's text on hover while `held` is a reason, active otherwise. A click on the cover is
/// left for the app (`take_held_click`), which posts the refusal with its "Take over…".
pub(crate) fn held_scope<R>(
    ui: &mut egui::Ui,
    held: Option<&str>,
    piece: PieceName,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let state = WidgetState::active_if(held.is_none());
    let _hold = held.map(|_| DepthGuard::enter(&HOLD_DEPTH));
    let why = held.unwrap_or_default();
    scope_with_why(ui, state, Some(why), Some(piece), add_contents)
}

/// The piece whose held cover was clicked since the last call.
pub(crate) fn take_held_click(ctx: &egui::Context) -> Option<PieceName> {
    let id = egui::Id::new(HELD_CLICK_ID);
    ctx.data_mut(|d| {
        let piece = d.get_temp::<PieceName>(id);
        d.remove::<PieceName>(id);
        piece
    })
}

const HELD_CLICK_ID: &str = "held_cover_click";

/// `why`: the hover text of the inactive cover, if any; `held`: the piece whose hold the
/// cover shows, noted when the cover is clicked.
fn scope_with_why<R>(
    ui: &mut egui::Ui,
    state: WidgetState,
    why: Option<&str>,
    held: Option<PieceName>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    match state {
        WidgetState::Active => add_contents(ui),
        WidgetState::Inactive => {
            ui.scope(|ui| {
                // Once: the look is read off the active theme.
                if WidgetState::current() == WidgetState::Active {
                    apply_inactive_visuals(ui.visuals_mut());
                }
                let ret = {
                    let _inactive = DepthGuard::enter(&INACTIVE_DEPTH);
                    add_contents(ui)
                };
                // `ui.id()` is the same for every scope in one parent; two
                // covers sharing it would clash and let clicks through.
                let id = ui.unique_id().with("inactive_cover");
                let cover = ui.interact(ui.min_rect(), id, egui::Sense::click_and_drag());
                if let Some(piece) = held.filter(|_| cover.clicked()) {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(egui::Id::new(HELD_CLICK_ID), piece));
                }
                // An empty reason would show an empty tooltip.
                if let Some(why) = why.filter(|why| !why.is_empty()) {
                    cover.on_hover_text(why);
                }
                ret
            })
            .inner
        }
    }
}

/// Whether a widget may act on raw input (`ui.input`), which the
/// inactive cover can't stop: the `Ui` is enabled and not inside an
/// inactive [`widget_state_scope`].
pub(crate) fn takes_raw_input(ui: &egui::Ui) -> bool {
    ui.is_enabled() && WidgetState::current() == WidgetState::Active
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::panel_probe::shape_colours;

    #[test]
    fn the_inactive_visuals_are_the_inactive_look() {
        let mut visuals = egui::Visuals::dark();
        let look = inactive_look(&visuals);
        apply_inactive_visuals(&mut visuals);
        assert_eq!(visuals.selection.bg_fill, look.accent);
        assert_eq!(visuals.override_text_color, Some(look.text));
        assert_eq!(visuals.text_color(), look.text);
    }

    #[test]
    fn the_state_is_inactive_only_inside_an_inactive_scope() {
        crate::ui::panel_probe::probe_frame(|ui| {
            assert_eq!(WidgetState::current(), WidgetState::Active);
            widget_state_scope(ui, WidgetState::Inactive, |ui| {
                assert_eq!(WidgetState::current(), WidgetState::Inactive);
                assert!(!takes_raw_input(ui));
                widget_state_scope(ui, WidgetState::Active, |_| {
                    assert_eq!(WidgetState::current(), WidgetState::Inactive, "nested");
                });
            });
            assert_eq!(WidgetState::current(), WidgetState::Active);
            assert!(takes_raw_input(ui));
        });
    }

    const ACCENT: egui::Color32 = egui::Color32::from_rgb(250, 10, 200);

    /// One frame of `draw` with `events`, the accent in `selection.bg_fill`
    /// as a plugin panel has it.
    fn frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        draw: &mut impl FnMut(&mut egui::Ui),
    ) -> egui::FullOutput {
        crate::headless_frame::run_frame(
            ctx,
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.visuals_mut().selection.bg_fill = ACCENT;
                    draw(ui);
                });
            },
        )
    }

    fn shapes(out: &egui::FullOutput) -> Vec<egui::Shape> {
        let mut flat = Vec::new();
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| flat.push(shape.clone()));
        }
        flat
    }

    /// The heading's title colour and its rule's colour.
    fn heading_colours(out: &egui::FullOutput) -> (egui::Color32, egui::Color32) {
        let mut title = None;
        let mut rule = None;
        for shape in shapes(out) {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == "LEVELS" => {
                    title = Some(t.galley.job.sections[0].format.color);
                }
                egui::Shape::LineSegment { stroke, .. } => {
                    rule = Some(stroke.color);
                }
                _ => {}
            }
        }
        (title.expect("the title"), rule.expect("the rule"))
    }

    #[test]
    fn a_heading_drawn_inactive_paints_its_title_and_rule_in_the_inactive_greys() {
        let ctx = crate::fonts::context();
        for state in [WidgetState::Active, WidgetState::Inactive] {
            let mut visuals = None;
            let out = frame(&ctx, Vec::new(), &mut |ui| {
                visuals = Some(ui.visuals().clone());
                super::super::titled_pane_in_state(ui, "Levels", state, 0.0, None, |ui| {
                    ui.label("content");
                });
            });
            let visuals = visuals.unwrap();
            let (title, rule) = heading_colours(&out);
            let look = inactive_look(&visuals);
            match state {
                WidgetState::Active => {
                    assert_eq!(title, crate::theme::palette().selection_stroke);
                    assert_eq!(rule, ACCENT);
                }
                WidgetState::Inactive => {
                    assert_eq!(title, look.text);
                    assert_eq!(rule, look.underline);
                }
            }
        }
    }

    fn level_control() -> crate::effects::EffectControl {
        crate::ui::panel_probe::probe_controls_from([("Level", 0.0, 1.0, 0.5)])
            .pop()
            .unwrap()
    }

    fn draw_knob(ui: &mut egui::Ui, control: &crate::effects::EffectControl) -> egui::Rect {
        super::super::knob_control_ui(
            ui,
            egui::Id::new("state_test_knob"),
            control,
            super::super::KnobSize::M,
            super::super::KnobFormat::Raw {
                decimals: 2,
                suffix: "",
            },
        )
        .rect
    }

    #[test]
    fn a_knob_drawn_inactive_paints_nothing_in_the_accent() {
        let ctx = crate::fonts::context();
        let control = level_control();
        for state in [WidgetState::Active, WidgetState::Inactive] {
            let out = frame(&ctx, Vec::new(), &mut |ui| {
                widget_state_scope(ui, state, |ui| draw_knob(ui, &control));
            });
            let accented = shapes(&out)
                .iter()
                .any(|shape| shape_colours(shape).contains(&ACCENT));
            assert_eq!(accented, state == WidgetState::Active, "{state:?}");
        }
    }

    /// Presses at `from`, moves to `to` and releases, one event a frame.
    fn gesture(from: egui::Pos2, to: egui::Pos2) -> Vec<Vec<egui::Event>> {
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        vec![
            vec![egui::Event::PointerMoved(from)],
            vec![button(from, true)],
            vec![egui::Event::PointerMoved(to)],
            vec![button(to, false)],
        ]
    }

    #[test]
    fn a_click_on_a_held_cover_leaves_its_piece_to_the_app_and_a_hover_does_not() {
        let ctx = crate::fonts::context();
        let rect = Cell::new(egui::Rect::NOTHING);
        let mut draw = |ui: &mut egui::Ui| {
            let held = Some("Bob holds the Master");
            held_scope(ui, held, PieceName::Master, |ui| {
                rect.set(draw_knob(ui, &level_control()));
            });
        };
        frame(&ctx, Vec::new(), &mut draw);
        let at = rect.get().center();
        frame(&ctx, vec![egui::Event::PointerMoved(at)], &mut draw);
        assert_eq!(take_held_click(&ctx), None, "a hover");
        for events in gesture(at, at) {
            frame(&ctx, events, &mut draw);
        }
        assert_eq!(take_held_click(&ctx), Some(PieceName::Master));
        assert_eq!(take_held_click(&ctx), None, "taken once");
    }

    #[test]
    fn inactive_content_ignores_a_drag_and_a_click() {
        for state in [WidgetState::Active, WidgetState::Inactive] {
            let ctx = crate::fonts::context();
            let knob = level_control();
            let pill = level_control();
            pill.value.set(0.0);
            let rects = Cell::new((egui::Rect::NOTHING, egui::Rect::NOTHING));
            let mut draw = |ui: &mut egui::Ui| {
                widget_state_scope(ui, state, |ui| {
                    let knob_rect = draw_knob(ui, &knob);
                    let pill_rect = super::super::toggle_pill(ui, &pill, "Ignore", 60.0).rect;
                    rects.set((knob_rect, pill_rect));
                });
            };
            frame(&ctx, Vec::new(), &mut draw);
            let (knob_rect, pill_rect) = rects.get();
            let up = knob_rect.center() - egui::vec2(0.0, 40.0);
            for events in gesture(knob_rect.center(), up) {
                frame(&ctx, events, &mut draw);
            }
            let at = pill_rect.center();
            for events in gesture(at, at) {
                frame(&ctx, events, &mut draw);
            }
            let active = state == WidgetState::Active;
            assert_eq!(knob.value.get() != 0.5, active, "{state:?}: the drag");
            assert_eq!(pill.value.get() == 1.0, active, "{state:?}: the click");
        }
    }

    /// Two inactive scopes side by side each keep their own cover: no
    /// id clash (egui marks one with red rects) and neither takes a click.
    #[test]
    fn two_inactive_scopes_in_one_row_both_ignore_a_click() {
        let ctx = crate::fonts::context();
        let pills = [level_control(), level_control()];
        for p in &pills {
            p.value.set(0.0);
        }
        let rects = Cell::new([egui::Rect::NOTHING; 2]);
        let mut draw = |ui: &mut egui::Ui| {
            ui.horizontal(|ui| {
                let mut r = [egui::Rect::NOTHING; 2];
                for (i, pill) in pills.iter().enumerate() {
                    r[i] = widget_state_scope(ui, WidgetState::Inactive, |ui| {
                        super::super::toggle_pill(ui, pill, "Ignore", 60.0).rect
                    });
                }
                rects.set(r);
            });
        };
        let out = frame(&ctx, Vec::new(), &mut draw);
        let clash = shapes(&out)
            .iter()
            .any(|s| matches!(s, egui::Shape::Rect(r) if r.stroke.color == egui::Color32::RED));
        assert!(!clash, "an id clash");
        for rect in rects.get() {
            for events in gesture(rect.center(), rect.center()) {
                frame(&ctx, events, &mut draw);
            }
        }
        assert!(pills.iter().all(|p| p.value.get() == 0.0));
    }

    /// The pill's background rect, the only rect it paints.
    fn pill_rect_shape(out: &egui::FullOutput) -> egui::epaint::RectShape {
        let rects: Vec<_> = shapes(out)
            .into_iter()
            .filter_map(|shape| match shape {
                egui::Shape::Rect(r) if r.rect.height() == super::super::PILL_HEIGHT => Some(r),
                _ => None,
            })
            .collect();
        assert_eq!(rects.len(), 1, "{rects:?}");
        rects[0].clone()
    }

    /// The pill's label colour.
    fn pill_text_colour(out: &egui::FullOutput) -> egui::Color32 {
        shapes(out)
            .into_iter()
            .find_map(|shape| match shape {
                egui::Shape::Text(t) if t.galley.text() == "Ignore" => {
                    Some(t.galley.job.sections[0].format.color)
                }
                _ => None,
            })
            .expect("the pill's label")
    }

    /// One frame of a `button_pill` in `state`; the visuals it was drawn
    /// in and the output.
    fn pill_frame(state: WidgetState, selected: bool) -> (egui::Visuals, egui::FullOutput) {
        let ctx = crate::fonts::context();
        let mut visuals = None;
        let out = frame(&ctx, Vec::new(), &mut |ui| {
            visuals = Some(ui.visuals().clone());
            widget_state_scope(ui, state, |ui| {
                super::super::button_pill(ui, "Ignore", selected, 60.0);
            });
        });
        (visuals.unwrap(), out)
    }

    fn luminance(c: egui::Color32) -> f32 {
        (c.r() as f32 + c.g() as f32 + c.b() as f32) / 3.0
    }

    /// Active, the standard pill is as it always was: borderless,
    /// `extreme_bg_color` off, the accent with white text selected.
    #[test]
    fn the_standard_pill_is_borderless_and_lit_in_the_accent_when_active() {
        for selected in [false, true] {
            let (visuals, out) = pill_frame(WidgetState::Active, selected);
            let rect = pill_rect_shape(&out);
            assert_eq!(rect.stroke.width, 0.0, "borderless");
            let (fill, text) = if selected {
                (ACCENT, egui::Color32::WHITE)
            } else {
                (visuals.extreme_bg_color, visuals.text_color())
            };
            assert_eq!(rect.fill, fill, "selected {selected}");
            assert_eq!(pill_text_colour(&out), text, "selected {selected}");
        }
    }

    /// Inactive and off, the pill sits close to the pane: not the black
    /// `extreme_bg_color`, within a few levels of the pane's fill.
    #[test]
    fn an_inactive_unselected_pill_is_filled_close_to_the_pane() {
        let (visuals, out) = pill_frame(WidgetState::Inactive, false);
        let rect = pill_rect_shape(&out);
        assert_eq!(rect.stroke.width, 0.0, "borderless");
        assert_eq!(rect.fill, inactive_look(&visuals).pill);
        assert_ne!(rect.fill, visuals.extreme_bg_color);
        assert_ne!(rect.fill, egui::Color32::BLACK);
        let pane = visuals.widgets.noninteractive.bg_fill;
        let distance = (luminance(rect.fill) - luminance(pane)).abs();
        assert!(distance > 0.0 && distance <= 16.0, "{distance}");
        assert!(!shapes(&out)
            .iter()
            .any(|s| shape_colours(s).contains(&ACCENT)));
    }

    /// Inactive and selected, the pill is the pane's edge grey with a
    /// light grey label: never white, never the accent.
    #[test]
    fn an_inactive_selected_pill_is_the_edge_grey_with_a_grey_label() {
        let (visuals, out) = pill_frame(WidgetState::Inactive, true);
        let look = inactive_look(&visuals);
        assert_eq!(pill_rect_shape(&out).fill, look.edge);
        let text = pill_text_colour(&out);
        assert_eq!(text, look.selected_pill_text);
        assert_ne!(text, egui::Color32::WHITE);
        assert_ne!(text, ACCENT);
        assert!(!shapes(&out)
            .iter()
            .any(|s| shape_colours(s).contains(&ACCENT)));
    }

    /// The pane's plate, the rect behind its fill showing down the left
    /// edge: the one tall rect in neither the pane's nor the panel's fill.
    fn plate_fill(out: &egui::FullOutput, visuals: &egui::Visuals) -> egui::Color32 {
        let pane = visuals.widgets.noninteractive.bg_fill;
        let plates: Vec<_> = shapes(out)
            .into_iter()
            .filter_map(|shape| match shape {
                egui::Shape::Rect(r)
                    if r.rect.height() > 40.0 && r.fill != pane && r.fill != visuals.panel_fill =>
                {
                    Some(r.fill)
                }
                _ => None,
            })
            .collect();
        assert_eq!(plates.len(), 1, "{plates:?}");
        plates[0]
    }

    /// A pane's left edge is the accent active and the edge grey, a tad
    /// lighter than the pane, inactive, with no accent anywhere.
    #[test]
    fn an_inactive_pane_paints_its_left_edge_in_the_edge_grey() {
        let ctx = crate::fonts::context();
        for state in [WidgetState::Active, WidgetState::Inactive] {
            let mut visuals = None;
            let out = frame(&ctx, Vec::new(), &mut |ui| {
                visuals = Some(ui.visuals().clone());
                super::super::titled_pane_in_state(ui, "Levels", state, 80.0, None, |ui| {
                    ui.label("content");
                });
            });
            let visuals = visuals.unwrap();
            let edge = plate_fill(&out, &visuals);
            match state {
                WidgetState::Active => assert_eq!(edge, ACCENT),
                WidgetState::Inactive => {
                    let look = inactive_look(&visuals);
                    assert_eq!(edge, look.edge);
                    let pane = visuals.widgets.noninteractive.bg_fill;
                    let lighter = luminance(edge) - luminance(pane);
                    assert!(lighter > 0.0 && lighter <= 32.0, "{lighter}");
                    assert!(!shapes(&out)
                        .iter()
                        .any(|s| shape_colours(s).contains(&ACCENT)));
                }
            }
        }
    }
}
