//! The string ruler under the canvas (plan 29 section 3, after Logic's
//! Sculpture): the selected excited string as a one-dimensional strip,
//! bridge left, nut right, centimetre ticks on the A4 string (the drawn
//! one, `defaults::LENGTH_A4_M`). The active exciter's glyph slides along
//! it (its Position; the other exciters keep theirs, hidden); a press
//! anywhere on the strip puts it there. With Workshop on the damper's
//! glyph joins, each glyph wears its *Fix. Pos* pin (a click on the pin
//! toggles it) and the Position and Damper Key/Vel pairs sit under the
//! strip's right end. This replaces the Play pane's position row.

use eframe::egui;
use physmod_core::defaults;
use physmod_core::params as lp;

use super::canvas::{self, COPPER};
use super::top_view::{control, write};
use super::{kv, Ctx, COLUMN_PADDING};

/// The strip's height (pt), and its ends' margins.
pub(super) const RULER_HEIGHT: f32 = 30.0;
const END_MARGIN: f32 = 10.0;
/// A glyph's hit radius and its pin badge's (pt).
const GLYPH_HIT: f32 = 7.0;
const PIN_RADIUS: f32 = 3.0;
/// The Key/Vel columns under the strip (Workshop): their width (pt).
const KV_COLUMN_WIDTH: f32 = 72.0;

/// The Key/Vel pairs the ruler carries (Workshop): its glyphs'.
pub(super) const RULER_KV: [(&str, usize); 2] = [
    ("Position", kv::POSITION),
    ("Damper at", kv::DAMPER_POSITION),
];

/// The A4 string's length in cm (the ruler's span).
fn span_cm() -> f64 {
    defaults::LENGTH_A4_M * 100.0
}

/// The strip's x for `cm` from the bridge.
pub(super) fn x_of(rect: egui::Rect, cm: f64) -> f32 {
    let (left, right) = (rect.left() + END_MARGIN, rect.right() - END_MARGIN);
    left + (cm / span_cm()) as f32 * (right - left)
}

/// The cm from the bridge at strip x `x` (clamped to the string).
pub(super) fn cm_at(rect: egui::Rect, x: f32) -> f64 {
    let (left, right) = (rect.left() + END_MARGIN, rect.right() - END_MARGIN);
    (((x - left) / (right - left)) as f64 * span_cm()).clamp(0.0, span_cm())
}

/// What a ruler glyph moves: its cm param and its pin param.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Glyph {
    Exciter,
    Damper,
}

impl Glyph {
    pub(super) fn param(self, exciter: usize) -> u32 {
        match self {
            Glyph::Exciter => lp::POSITION + 2 * exciter as u32,
            Glyph::Damper => lp::DAMPER_POSITION,
        }
    }

    fn pin(self, exciter: usize) -> u32 {
        self.param(exciter) + 1
    }
}

/// The glyph a press at x `x` moves: the damper's when it is shown and
/// nearer than the exciter's, the exciter's otherwise (a press on the
/// bare strip places the exciter there).
pub(super) fn glyph_at(rect: egui::Rect, x: f32, exciter_cm: f64, damper_cm: Option<f64>) -> Glyph {
    match damper_cm {
        Some(d) => {
            let to_damper = (x_of(rect, d) - x).abs();
            let to_exciter = (x_of(rect, exciter_cm) - x).abs();
            if to_damper <= GLYPH_HIT && to_damper < to_exciter {
                Glyph::Damper
            } else {
                Glyph::Exciter
            }
        }
        None => Glyph::Exciter,
    }
}

/// The value a glyph dragged to x `x` takes, inside its param's range.
pub(super) fn drop_cm(rect: egui::Rect, x: f32, id: u32) -> f64 {
    let cm = cm_at(rect, x);
    lp::spec(id).map_or(cm, |s| cm.clamp(s.min, s.max))
}

/// The ruler and (Workshop) its Key/Vel pairs, `width` wide.
pub(super) fn ruler(ui: &mut egui::Ui, cx: Ctx<'_>, width: f32) {
    let controls = cx.controls;
    let exciter = cx.sel.exciter;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, RULER_HEIGHT), egui::Sense::hover());
    let id = egui::Id::new(("luthier_ruler", cx.salt));
    let resp = ui.interact(rect, id, egui::Sense::click_and_drag());
    let exciter_cm = canvas::value_of(controls, Glyph::Exciter.param(exciter));
    let damper_cm = cx
        .workshop
        .then(|| canvas::value_of(controls, Glyph::Damper.param(exciter)));
    let primary = egui::PointerButton::Primary;
    let pin_at = |cm: f64| egui::pos2(x_of(rect, cm), rect.top() + PIN_RADIUS + 1.0);
    // A click on a pin toggles it; elsewhere a press places the glyph.
    let drag_id = id.with("glyph");
    let mut pin_clicked = false;
    if cx.workshop && resp.clicked_by(primary) {
        if let Some(p) = resp.interact_pointer_pos() {
            let glyphs = [(Glyph::Exciter, exciter_cm)]
                .into_iter()
                .chain(damper_cm.map(|d| (Glyph::Damper, d)));
            for (glyph, cm) in glyphs {
                if pin_at(cm).distance(p) <= PIN_RADIUS + 3.0 {
                    let pin = glyph.pin(exciter);
                    let on = canvas::value_of(controls, pin) >= 0.5;
                    write(controls, &[(pin, if on { 0.0 } else { 1.0 })]);
                    pin_clicked = true;
                }
            }
        }
    }
    if resp.drag_started_by(primary) || (resp.clicked_by(primary) && !pin_clicked) {
        if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
            let glyph = glyph_at(rect, p.x, exciter_cm, damper_cm);
            if resp.drag_started_by(primary) {
                if let Some(c) = control(controls, glyph.param(exciter)) {
                    c.set_user_controlled(true);
                }
                ui.memory_mut(|m| m.data.insert_temp(drag_id, glyph == Glyph::Damper));
            }
            let id = glyph.param(exciter);
            write(controls, &[(id, drop_cm(rect, p.x, id))]);
        }
    }
    if resp.dragged_by(primary) {
        let damper = ui
            .memory(|m| m.data.get_temp::<bool>(drag_id))
            .unwrap_or(false);
        let glyph = if damper {
            Glyph::Damper
        } else {
            Glyph::Exciter
        };
        if let Some(p) = resp.interact_pointer_pos() {
            let id = glyph.param(exciter);
            write(controls, &[(id, drop_cm(rect, p.x, id))]);
        }
    }
    if resp.drag_stopped() {
        for glyph in [Glyph::Exciter, Glyph::Damper] {
            if let Some(c) = control(controls, glyph.param(exciter)) {
                c.set_user_controlled(false);
            }
        }
    }
    let resp = resp.on_hover_text(if cx.workshop {
        "Where the exciter (and the damper) touches the string, cm from the bridge on the A4 \
         string: drag or click to place. The dot over each is its Fix. Pos pin: filled keeps \
         the distance in cm on every key, hollow keeps its share of the string."
    } else {
        "Where the exciter touches the string, cm from the bridge on the A4 string: drag or \
         click to place it"
    });
    draw(ui, rect, cx, &resp);
    if cx.workshop {
        ui.horizontal(|ui| {
            ui.add_space((width - 2.0 * KV_COLUMN_WIDTH - COLUMN_PADDING).max(0.0));
            for (label, pair) in RULER_KV {
                crate::ui::widgets::knob_column(ui, label, KV_COLUMN_WIDTH, |ui| {
                    super::key_vel_pair(ui, KV_COLUMN_WIDTH - COLUMN_PADDING, pair, cx);
                });
            }
        });
    }
}

fn draw(ui: &egui::Ui, rect: egui::Rect, cx: Ctx<'_>, resp: &egui::Response) {
    let controls = cx.controls;
    let exciter = cx.sel.exciter;
    let painter = ui.painter().with_clip_rect(rect.expand(1.0));
    let ink = ui.visuals().text_color();
    let small = egui::FontId::proportional(9.0);
    let y = rect.center().y + 3.0;
    let (bridge, nut) = (x_of(rect, 0.0), x_of(rect, span_cm()));
    painter.line_segment(
        [egui::pos2(bridge, y), egui::pos2(nut, y)],
        egui::Stroke::new(1.5_f32, ink), // line, not a border: the instrument drawing
    );
    // The bridge's and the nut's blocks, and the cm ticks.
    for (x, label) in [(bridge, "bridge"), (nut, "nut")] {
        painter.line_segment(
            [egui::pos2(x, y - 6.0), egui::pos2(x, y + 6.0)],
            egui::Stroke::new(3.0_f32, ink), // line, not a border: the instrument drawing
        );
        let align = if x == bridge {
            egui::Align2::LEFT_BOTTOM
        } else {
            egui::Align2::RIGHT_BOTTOM
        };
        painter.text(
            egui::pos2(x, rect.bottom()),
            align,
            label,
            small.clone(),
            ink,
        );
    }
    let mut cm = 5.0;
    while cm < span_cm() {
        let x = x_of(rect, cm);
        let tall = (cm as i64) % 10 == 0;
        painter.line_segment(
            [
                egui::pos2(x, y),
                egui::pos2(x, y + if tall { 5.0 } else { 3.0 }),
            ],
            egui::Stroke::new(1.0_f32, ink.gamma_multiply(0.7)),
        );
        if tall {
            painter.text(
                egui::pos2(x, rect.bottom()),
                egui::Align2::CENTER_BOTTOM,
                format!("{cm:.0}"),
                small.clone(),
                ink.gamma_multiply(0.8),
            );
        }
        cm += 5.0;
    }
    let hover = resp.hover_pos();
    let glyphs = [Glyph::Exciter]
        .into_iter()
        .chain(cx.workshop.then_some(Glyph::Damper));
    for glyph in glyphs {
        let cm = canvas::value_of(controls, glyph.param(exciter));
        let at = egui::pos2(x_of(rect, cm), y);
        let hot = hover.is_some_and(|h| (h.x - at.x).abs() <= GLYPH_HIT);
        let fill = if hot { canvas::BRASS } else { COPPER };
        match glyph {
            Glyph::Exciter => {
                painter.circle(at, 4.5, fill, egui::Stroke::new(1.0_f32, ink));
            }
            Glyph::Damper => {
                painter.rect(
                    egui::Rect::from_center_size(at, egui::vec2(4.0, 12.0)),
                    1.0,
                    fill,
                    egui::Stroke::new(1.0_f32, ink),
                    egui::StrokeKind::Middle,
                );
            }
        }
        if cx.workshop {
            let pinned = canvas::value_of(controls, glyph.pin(exciter)) >= 0.5;
            let pin = egui::pos2(at.x, rect.top() + PIN_RADIUS + 1.0);
            painter.circle(
                pin,
                PIN_RADIUS,
                if pinned {
                    canvas::BRASS
                } else {
                    egui::Color32::TRANSPARENT
                },
                egui::Stroke::new(1.0_f32, canvas::BRASS),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(5.0, 7.0), egui::vec2(368.0, RULER_HEIGHT))
    }

    #[test]
    fn the_strip_maps_cm_both_ways_and_picks_the_nearer_glyph() {
        let r = strip();
        for cm in [0.0, 1.0, 6.0, 17.5, 35.0] {
            assert!((cm_at(r, x_of(r, cm)) - cm).abs() < 1e-4);
        }
        assert_eq!(x_of(r, 0.0), r.left() + END_MARGIN);
        // A press by the damper moves the damper; on the bare strip, the
        // exciter; with no damper shown, always the exciter.
        let d = x_of(r, 3.5);
        assert_eq!(glyph_at(r, d + 1.0, 6.0, Some(3.5)), Glyph::Damper);
        assert_eq!(glyph_at(r, x_of(r, 25.0), 6.0, Some(3.5)), Glyph::Exciter);
        assert_eq!(glyph_at(r, d, 6.0, None), Glyph::Exciter);
        // Clamped to the param's own range (the bow's starts at 1.75 cm).
        let bow = Glyph::Exciter.param(3);
        assert_eq!(drop_cm(r, r.left(), bow), 1.75);
        assert_eq!(drop_cm(r, r.right(), bow), 17.5);
        assert_eq!(Glyph::Damper.param(2), lp::DAMPER_POSITION);
    }

    /// The ruler in one `Context` across frames: a drag of the exciter's
    /// glyph moves its Position (held for the drag, let go after); with
    /// Workshop a drag by the damper moves the damper and a click on a
    /// glyph's pin toggles its Fix. Pos.
    #[test]
    fn dragging_on_the_ruler_moves_the_positions() {
        let controls = super::super::top_view::tests::all_controls();
        let ctx = crate::fonts::context();
        let origin = egui::pos2(10.0, 10.0);
        let rect = egui::Rect::from_min_size(origin, egui::vec2(368.0, RULER_HEIGHT));
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>, workshop: bool| {
            time += 0.05;
            let input = egui::RawInput {
                events,
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let cx = Ctx {
                controls: &controls,
                readout: None,
                workshop,
                sel: super::super::Selection::default(),
                salt: 1,
                live: true,
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                egui::Area::new(egui::Id::new("ruler_rig"))
                    .fixed_pos(origin)
                    .show(ctx, |ui| ruler(ui, cx, 368.0));
            });
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // The area fades in over its first frames: settle before input.
        for _ in 0..10 {
            frame(Vec::new(), false);
        }
        let y = rect.center().y + 3.0;
        let mut drag = |from_cm: f64, to_cm: f64, workshop: bool, held: u32| {
            let from = egui::pos2(x_of(rect, from_cm), y);
            let to = egui::pos2(x_of(rect, to_cm), y);
            frame(vec![egui::Event::PointerMoved(from)], workshop);
            frame(vec![button(from, true)], workshop);
            for k in 1..=4 {
                let p = from + (to - from) * (k as f32 / 4.0);
                frame(vec![egui::Event::PointerMoved(p)], workshop);
                assert!(control(&controls, held).unwrap().is_user_controlled());
            }
            frame(vec![button(to, false)], workshop);
            frame(Vec::new(), workshop);
            assert!(!control(&controls, held).unwrap().is_user_controlled());
        };
        let pick = Glyph::Exciter.param(0);
        drag(6.0, 10.0, false, pick);
        let v = control(&controls, pick).unwrap().value.get();
        assert!((v - 10.0).abs() < 0.2, "{v}");
        // Far enough that the first step passes the click distance.
        drag(3.5, 14.0, true, lp::DAMPER_POSITION);
        let d = control(&controls, lp::DAMPER_POSITION).unwrap().value.get();
        assert!((d - 14.0).abs() < 0.2, "{d}");
        assert!((control(&controls, pick).unwrap().value.get() - v).abs() < 1e-6);
        // The pick's pin (Absolute by default) over its glyph.
        let pin = egui::pos2(x_of(rect, v as f64), rect.top() + PIN_RADIUS + 1.0);
        frame(vec![egui::Event::PointerMoved(pin)], true);
        frame(vec![button(pin, true)], true);
        frame(vec![button(pin, false)], true);
        frame(Vec::new(), true);
        assert_eq!(control(&controls, pick + 1).unwrap().value.get(), 0.0);
    }
}
