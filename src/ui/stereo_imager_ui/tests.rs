//! Test-only: the Slim Stereo Imager panel headless, drawn as the editor window draws it inside
//! a `ParamUndo`: every parameter's control and its one undo step, a reset, two panes in one
//! row at one height, one centre per line, borderless pills that fit, the value texts, Solo,
//! one size whatever the controls hold, the reserved readout places, the tapers and the probe
//! against the bundled plugin.

use super::*;
use crate::param_undo::{GestureInput, ParamUndo};
use crate::ui::panel_probe::walk;

const SCREEN: egui::Vec2 = egui::vec2(1200.0, 700.0);
const SAMPLE_RATE: u32 = 48_000;

struct Rig {
    ctx: egui::Context,
    time: f64,
    controls: Vec<effects::EffectControl>,
    undo: ParamUndo,
    shapes: Vec<egui::epaint::ClippedShape>,
    panes: Option<Panes>,
    size: egui::Vec2,
}

impl Rig {
    fn new() -> Self {
        let controls = probe_controls();
        let mut undo = ParamUndo::default();
        undo.bind(&controls);
        let mut rig = Self {
            ctx: crate::fonts::context(),
            time: 0.0,
            controls,
            undo,
            shapes: Vec::new(),
            panes: None,
            size: egui::Vec2::ZERO,
        };
        rig.frame(vec![]);
        rig
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let (controls, undo) = (&self.controls, &mut self.undo);
        let mut drawn = None;
        let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let gesture = GestureInput::from_ctx(ui.ctx());
                undo.frame(controls, gesture, || {
                    drawn = Some(draw_panel_contents(ui, controls, 1, SAMPLE_RATE));
                });
            });
        });
        let (size, panes) = drawn.unwrap();
        self.size = size;
        self.panes = Some(panes);
        self.shapes = out.shapes;
    }

    fn panes(&self) -> Panes {
        self.panes.unwrap()
    }

    fn control(&self, name: &str) -> &effects::EffectControl {
        find(&self.controls, name).unwrap_or_else(|| panic!("no control {name}"))
    }

    fn value(&self, name: &str) -> f32 {
        self.control(name).value.get()
    }

    fn text(&self, text: &str) -> egui::Rect {
        let mut found = None;
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| {
                // A centred label's galley rect is centred on the shape's position.
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == text {
                        found = Some(t.galley.rect.translate(t.pos.to_vec2()));
                    }
                }
            });
        }
        found.unwrap_or_else(|| panic!("{text:?} was not drawn"))
    }

    /// The knob face (the black disc) under the label `label`.
    fn knob_under(&self, label: &str) -> egui::Rect {
        let label = self.text(label);
        let mut best: Option<egui::Rect> = None;
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Circle(c) = shape {
                    let near = |at: egui::Pos2| (at.x - label.center().x).abs();
                    if c.fill == egui::Color32::BLACK
                        && c.center.y > label.bottom()
                        && best.is_none_or(|b| near(c.center) < near(b.center()))
                    {
                        best = Some(egui::Rect::from_center_size(
                            c.center,
                            egui::Vec2::splat(2.0 * c.radius),
                        ));
                    }
                }
            });
        }
        best.unwrap_or_else(|| panic!("no knob under {label:?}"))
    }

    fn pointer(&mut self, at: egui::Pos2, pressed: Option<bool>) {
        let mut events = vec![egui::Event::PointerMoved(at)];
        if let Some(pressed) = pressed {
            events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        self.frame(events);
    }

    fn click(&mut self, at: egui::Pos2, times: usize) {
        self.pointer(at, None);
        for _ in 0..times {
            self.pointer(at, Some(true));
            self.pointer(at, Some(false));
        }
        self.frame(vec![]);
    }

    /// A drag of the knob under `label` by `dy` points (up is negative), then two idle frames.
    fn drag(&mut self, label: &str, dy: f32) {
        let knob = self.knob_under(label).center();
        self.pointer(knob, None);
        self.pointer(knob, Some(true));
        for step in 1..=4 {
            self.pointer(knob + egui::vec2(0.0, dy * step as f32 / 4.0), None);
        }
        self.pointer(knob + egui::vec2(0.0, dy), Some(false));
        self.frame(vec![]);
        self.frame(vec![]);
    }

    fn undo_once(&mut self) -> bool {
        self.undo.undo(&self.controls, None)
    }

    /// The fill of the pill whose label is `label`.
    fn pill_fill(&self, label: &str) -> egui::Color32 {
        let at = self.text(label).center();
        let mut fill = None;
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if r.rect.height() == crate::ui::widgets::PILL_HEIGHT
                        && r.rect.contains(at)
                        && r.fill != egui::Color32::TRANSPARENT
                    {
                        fill = Some(r.fill);
                    }
                }
            });
        }
        fill.unwrap_or_else(|| panic!("no pill under {label:?}"))
    }
}

const ALL_KNOBS: [&str; 16] = [
    "Width",
    "Pan",
    "Mid gain",
    "Side gain",
    "Rotation",
    "Output",
    "Pan L",
    "Pan R",
    "Delay L",
    "Delay R",
    "Low width",
    "Mid width",
    "High width",
    "Low split",
    "High split",
    "Stereoize",
];

#[test]
fn every_parameter_has_a_control_and_a_drag_or_click_is_one_undo_step() {
    let mut rig = Rig::new();
    assert_eq!(rig.controls.len(), 20);
    let mut seen = 0;
    for name in ALL_KNOBS.into_iter() {
        let before = rig.value(name);
        let mid = (rig.control(name).min() + rig.control(name).max()) / 2.0;
        rig.drag(name, if before > mid { 30.0 } else { -30.0 });
        assert_ne!(rig.value(name), before, "{name}");
        assert!(rig.undo_once(), "{name}: one undo step");
        assert_eq!(rig.value(name), before, "{name}: undone");
        assert!(!rig.undo_once(), "{name}: only one step");
        seen += 1;
    }
    for (param, label) in [
        ("Swap L/R", "Swap L/R"),
        ("\u{d8} L", "\u{d8} L"),
        ("\u{d8} R", "\u{d8} R"),
    ] {
        rig.click(rig.text(label).center(), 1);
        assert_eq!(rig.value(param), 1.0, "{param}");
        assert!(rig.undo_once() && !rig.undo_once(), "{param}: one step");
        seen += 1;
    }
    rig.click(rig.text("Side").center(), 1);
    assert_eq!(rig.value("Solo"), 2.0);
    assert!(rig.undo_once() && !rig.undo_once());
    seen += 1;
    assert_eq!(seen, 20, "one control per parameter");
}

#[test]
fn a_double_click_on_a_knob_resets_it_to_the_default() {
    // A fresh rig per knob: egui counts clicks across knobs pressed in quick succession.
    for (name, away) in [("Width", 150.0), ("Output", 6.0), ("Pan R", 40.0)] {
        let mut rig = Rig::new();
        let default = rig.control(name).default();
        rig.control(name).value.set(away);
        rig.frame(vec![]);
        rig.click(rig.knob_under(name).center(), 2);
        assert_eq!(rig.value(name), default, "{name}");
    }
}

#[test]
fn the_two_panes_sit_in_one_row_at_one_height() {
    let rig = Rig::new();
    let p = rig.panes();
    assert_eq!(p.basic.top(), p.advanced.top());
    assert!(
        (p.basic.height() - p.advanced.height()).abs() < 0.5,
        "{p:?}"
    );
    let gap = p.advanced.left() - p.basic.right();
    assert!((0.0..=PANEL_ROW_GAP + 0.5).contains(&gap), "{gap}");
    rig.text("BASIC");
    rig.text("ADVANCED");
}

#[test]
fn each_rows_elements_share_one_vertical_centre() {
    let rig = Rig::new();
    let centres = |names: &[&str]| -> Vec<f32> {
        names
            .iter()
            .flat_map(|n| [rig.text(n).center().y, rig.knob_under(n).center().y])
            .collect()
    };
    let same = |values: Vec<f32>, what: &str| {
        let first = values[0];
        assert!(
            values.iter().step_by(2).all(|v| (v - first).abs() < 0.5),
            "{what}: {values:?}"
        );
    };
    same(centres(&["Width", "Pan"]), "large knobs");
    same(
        centres(&["Mid gain", "Side gain", "Rotation", "Output"]),
        "row 1",
    );
    same(centres(&["Pan L", "Pan R", "Delay L", "Delay R"]), "row 2");
    same(
        centres(&[
            "Low width",
            "Mid width",
            "High width",
            "Low split",
            "High split",
            "Stereoize",
        ]),
        "row 3",
    );
    for pills in [
        vec!["Swap L/R", "\u{d8} L", "\u{d8} R"],
        vec!["Off", "Mid", "Side", "Left", "Right"],
    ] {
        let ys: Vec<f32> = pills.iter().map(|p| rig.text(p).center().y).collect();
        assert!(
            ys.iter().all(|y| (y - ys[0]).abs() < 0.5),
            "{pills:?} {ys:?}"
        );
    }
}

#[test]
fn the_pills_are_borderless_and_fit_their_labels() {
    let controls = probe_controls();
    crate::ui::panel_probe::assert_pills_are_borderless(8, |ui| {
        draw_panel_contents(ui, &controls, 1, SAMPLE_RATE);
    });
    let rig = Rig::new();
    let mut pills = Vec::new();
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if r.rect.height() == crate::ui::widgets::PILL_HEIGHT {
                    pills.push(r.rect);
                }
            }
        });
    }
    for label in [
        "Swap L/R", "\u{d8} L", "\u{d8} R", "Off", "Mid", "Side", "Left", "Right",
    ] {
        let text = rig.text(label);
        assert!(
            pills.iter().any(|p| p.contains_rect(text)),
            "{label} {text:?} fits no pill"
        );
    }
}

#[test]
fn the_value_texts_read_as_specified() {
    assert_eq!(PERCENT.display(100.0), "100 %");
    assert_eq!(PERCENT.display(200.0), "200 %");
    assert_eq!(PAN.display(-50.0), "L50");
    assert_eq!(PAN.display(0.0), "C");
    assert_eq!(PAN.display(100.0), "R100");
    assert_eq!(DB.display(3.0), "+3.0 dB");
    assert_eq!(DB.display(-6.0), "-6.0 dB");
    assert_eq!(MS.display(5.0), "5.0 ms");
    assert_eq!(KnobFormat::Frequency.display(3000.0), "3.00 kHz");
    assert_eq!(DEGREES.display(10.0), "+10\u{b0}");
}

#[test]
fn the_solo_pills_light_one_and_a_click_switches() {
    let mut rig = Rig::new();
    // The unlit pills share one fill; the lit one differs from it.
    let lit = |rig: &Rig| -> Vec<usize> {
        let fills: Vec<_> = SOLO_LABELS.iter().map(|l| rig.pill_fill(l)).collect();
        let unlit = fills[4];
        let unlit = if fills[0] == fills[1] {
            fills[0]
        } else {
            unlit
        };
        (0..5).filter(|i| fills[*i] != unlit).collect()
    };
    assert_eq!(lit(&rig), vec![0], "Off is lit at first");
    rig.click(rig.text("Left").center(), 1);
    assert_eq!(rig.value("Solo"), 3.0);
    assert_eq!(lit(&rig), vec![3]);
    rig.click(rig.text("Off").center(), 1);
    assert_eq!(lit(&rig), vec![0]);
}

#[test]
fn no_control_changes_the_panels_size() {
    let size = measure_panel_size();
    assert_eq!(size, measure_panel_size());
    assert!(size.x > 300.0 && size.y > 100.0, "{size:?}");
    let mut rig = Rig::new();
    let at_rest = (rig.size, rig.panes().basic, rig.panes().advanced);
    for control in &rig.controls {
        control.value.set(control.max());
    }
    rig.frame(vec![]);
    assert_eq!((rig.size, rig.panes().basic, rig.panes().advanced), at_rest);
    for control in &rig.controls {
        control.value.set(control.min());
    }
    rig.frame(vec![]);
    assert_eq!((rig.size, rig.panes().basic, rig.panes().advanced), at_rest);
    assert!(
        size.x >= rig.size.x && size.y >= rig.size.y,
        "{size:?} {:?}",
        rig.size
    );
}

#[test]
fn the_readouts_places_are_reserved_at_their_named_sizes() {
    let rig = Rig::new();
    let p = rig.panes();
    assert!(
        (p.scope.width() - p.scope.height()).abs() < 0.5,
        "a square: {:?}",
        p.scope
    );
    assert!(p.advanced.contains_rect(p.scope));
    assert_eq!(p.correlation.height(), CORRELATION_STRIP_HEIGHT);
    assert!(p.basic.contains_rect(p.correlation));
    assert!(
        (p.scope.height() - p.controls.height()).abs() < 0.5 && p.scope.top() == p.controls.top(),
        "the square is as tall as the controls: {:?} vs {:?}",
        p.scope,
        p.controls
    );
    let solo = rig.text("Right");
    assert!(
        (p.controls.bottom() - (solo.center().y + crate::ui::widgets::PILL_HEIGHT / 2.0)).abs()
            < 0.5,
        "the Solo pills close the controls"
    );
}

#[test]
fn the_two_splits_use_a_log_taper() {
    let controls = probe_controls();
    crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
        crate::BUNDLED_STEREO_IMAGER_ID,
        false,
        &controls,
        |ui| {
            draw_panel_contents(ui, &controls, 1, SAMPLE_RATE);
        },
    );
    for (name, min, max) in [
        ("Low split", 40.0_f32, 800.0_f32),
        ("High split", 1000.0, 12000.0),
    ] {
        let taper = tapered_knob_format(name).expect(name).taper();
        let half = taper.value_at(0.5, min, max);
        let geometric = (min * max).sqrt();
        assert!(
            (half - geometric).abs() / geometric < 0.02,
            "{name}: {half} vs {geometric}"
        );
    }
    assert!(tapered_knob_format("Width").is_none());
}

#[test]
fn the_probe_matches_the_bundled_plugin_and_names_all_20_parameters() {
    let probe = probe_controls();
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin("Slim Stereo Imager", &probe);
    let Some(info) = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.name == "Slim Stereo Imager")
    else {
        return;
    };
    let (_effect, real) = crate::clap_host::instantiate(&info, 48_000, 512).unwrap();
    assert_eq!(real.len(), 20);
    for r in &real {
        assert!(
            find(&probe, &r.name()).is_some(),
            "{} has no probe control",
            r.name()
        );
    }
}
