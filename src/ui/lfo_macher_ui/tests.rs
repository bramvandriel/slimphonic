//! The LFO editor through real pointer input: pills, knobs and the custom curve edit the
//! generator, a drag is one undo step, and the editor's own undo steps it back.

use super::*;
use crate::automation::lfo::{LfoRate, MAX_STEPS};
use crate::SlimphonicApp;

/// An LFO editor window driven through real `ctx.run` frames, applied to the app the way
/// `draw_automation_editor_windows` applies it.
struct Window {
    ctx: egui::Context,
    time: f64,
    app: SlimphonicApp,
    clip_id: u64,
    last: WindowOutput,
    /// Where the last frame painted each text, with its size.
    text_at: Vec<(String, egui::Rect)>,
}

impl Window {
    fn new() -> Self {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let clip_id = app.create_generated_automation_clip(LfoGenerator::default());
        let mut window = Window {
            ctx: crate::fonts::context(),
            time: 0.0,
            app,
            clip_id,
            last: WindowOutput::default(),
            text_at: Vec::new(),
        };
        window.frame(Vec::new());
        window
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let clip = self
            .app
            .automation_library
            .iter_mut()
            .find(|c| c.id == self.clip_id)
            .unwrap();
        let mut output = WindowOutput::default();
        let full = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                output = window_body(ui, clip);
            });
        });
        self.text_at = full
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_string(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                )),
                _ => None,
            })
            .collect();
        self.last = WindowOutput {
            edits: output.edits.clone(),
            from_history: output.from_history.clone(),
        };
        self.app.apply_lfo_window_output(self.clip_id, output);
    }

    fn rect_of(&self, text: &str) -> egui::Rect {
        self.text_at
            .iter()
            .find(|(t, _)| t == text)
            .unwrap_or_else(|| panic!("no {text:?} drawn: {:?}", self.text_at))
            .1
    }

    fn click_at(&mut self, pos: egui::Pos2) {
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(pos), press(true)]);
        self.frame(vec![press(false)]);
        self.frame(Vec::new());
    }

    /// A click on the pill or button whose label is `text`.
    fn click(&mut self, text: &str) {
        let at = self.rect_of(text).center();
        self.click_at(at);
    }

    /// Presses at `from`, moves to `to` in `steps` frames, releases.
    fn drag(&mut self, from: egui::Pos2, to: egui::Pos2, steps: usize) {
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(from), press(from, true)]);
        for step in 1..=steps {
            let pos = from + (to - from) * (step as f32 / steps as f32);
            self.frame(vec![egui::Event::PointerMoved(pos)]);
        }
        self.frame(vec![press(to, false)]);
        self.frame(Vec::new());
    }

    /// The centre of the knob labelled `text`.
    fn knob(&self, text: &str) -> egui::Pos2 {
        super::test_geometry::find(&self.ctx, text)
            .unwrap_or_else(|| panic!("no knob {text:?}"))
            .center()
    }

    fn lfo(&self) -> LfoGenerator {
        self.clip().generator.clone().unwrap()
    }

    fn clip(&self) -> &AutomationLibraryClip {
        self.app
            .automation_library
            .iter()
            .find(|c| c.id == self.clip_id)
            .unwrap()
    }

    fn history_depth(&self) -> usize {
        let mut history = self.clip().generator_history.clone();
        let mut current = self.lfo();
        let mut depth = 0;
        while let Some(previous) = history.undo(current) {
            current = previous;
            depth += 1;
        }
        depth
    }
}

#[test]
fn a_shape_pill_picks_the_shape_as_one_undo_step() {
    let mut w = Window::new();
    assert_eq!(w.lfo().shape, LfoShape::Sine);
    w.click("Square");
    assert_eq!(w.lfo().shape, LfoShape::Square);
    w.click("Perlin");
    assert_eq!(w.lfo().shape, LfoShape::Perlin);
    assert_eq!(w.history_depth(), 2);
}

#[test]
fn a_click_on_the_lit_pill_changes_nothing() {
    let mut w = Window::new();
    w.click("Sine");
    assert_eq!(w.history_depth(), 0);
    assert!(w.app.app_undo_stack.is_empty());
}

#[test]
fn the_polarity_pills_pick_the_side() {
    let mut w = Window::new();
    w.click("Up");
    assert_eq!(w.lfo().polarity, Polarity::UnipolarUp);
    w.click("Down");
    assert_eq!(w.lfo().polarity, Polarity::UnipolarDown);
    w.click("Bipolar");
    assert_eq!(w.lfo().polarity, Polarity::Bipolar);
}

#[test]
fn invert_toggles() {
    let mut w = Window::new();
    w.click("Invert");
    assert!(w.lfo().invert);
    w.click("Invert");
    assert!(!w.lfo().invert);
}

#[test]
fn new_seed_only_acts_on_the_random_shapes() {
    let mut w = Window::new();
    let seed = w.lfo().seed;
    w.click("New seed");
    assert_eq!(w.lfo().seed, seed, "inert for a sine");
    w.click("Random hold");
    w.click("New seed");
    assert_ne!(w.lfo().seed, seed);
    let second = w.lfo().seed;
    w.click("New seed");
    assert_ne!(w.lfo().seed, second);
}

#[test]
fn pulse_width_and_smooth_are_inert_unless_they_mean_something() {
    let mut w = Window::new();
    let before = w.lfo();
    let knob = w.knob("Pulse width");
    w.drag(knob, knob - egui::vec2(0.0, 30.0), 6);
    assert_eq!(
        w.lfo().pulse_width,
        before.pulse_width,
        "a sine has no pulse width"
    );
    w.click("Square");
    let knob = w.knob("Pulse width");
    w.drag(knob, knob - egui::vec2(0.0, 30.0), 6);
    assert!(w.lfo().pulse_width > 50.0, "{}", w.lfo().pulse_width);
    let smooth = w.knob("Smooth");
    w.drag(smooth, smooth - egui::vec2(0.0, 30.0), 6);
    assert!(w.lfo().smooth > 0.0);
}

#[test]
fn a_knob_drag_is_one_undo_step_and_the_editors_undo_steps_it_back() {
    let mut w = Window::new();
    let knob = w.knob("Depth");
    w.drag(knob, knob - egui::vec2(0.0, 24.0), 8);
    assert!(w.lfo().depth > 50.0, "{}", w.lfo().depth);
    assert_eq!(w.history_depth(), 1, "the whole drag is one entry");
    assert_eq!(w.app.app_undo_stack.len(), 1, "and one app step");
    // The editor's own undo.
    let mut clip_lfo = w.lfo();
    let undone = step_history(
        w.app
            .automation_library
            .iter_mut()
            .find(|c| c.id == w.clip_id)
            .unwrap(),
        UndoStep::Undo,
    )
    .unwrap();
    assert_eq!(undone.depth, 50.0);
    clip_lfo.depth = 50.0;
    assert_eq!(undone, clip_lfo);
}

#[test]
fn the_steps_knob_keeps_its_raw_position_and_writes_whole_numbers() {
    let mut w = Window::new();
    let knob = w.knob("Steps");
    w.drag(knob, knob - egui::vec2(0.0, 40.0), 10);
    let steps = w.lfo().steps;
    assert!(steps > 0 && steps <= MAX_STEPS, "{steps}");
    let raw: f32 = w
        .ctx
        .memory(|m| {
            m.data
                .get_temp(egui::Id::new(("lfo_editor", "steps", w.clip_id)).with("raw"))
        })
        .expect("the knob keeps its raw position");
    assert_eq!(raw.round() as u32, steps);
}

#[test]
fn centre_and_depth_edit_the_level() {
    let mut w = Window::new();
    let centre = w.knob("Centre");
    w.drag(centre, centre - egui::vec2(0.0, 24.0), 8);
    assert!(w.lfo().centre > 50.0);
    let depth = w.knob("Depth");
    w.drag(depth, depth + egui::vec2(0.0, 24.0), 8);
    assert!(w.lfo().depth < 50.0);
}

#[test]
fn an_edit_re_renders_and_an_undo_of_the_app_restores_the_generator() {
    let mut w = Window::new();
    w.app.refresh_generated_automation();
    let before = w.clip().points_for(16.0).to_vec();
    w.click("Triangle");
    w.app.refresh_generated_automation();
    assert_ne!(w.clip().points_for(16.0), &before[..]);
    w.app.undo();
    assert_eq!(w.lfo().shape, LfoShape::Sine);
    w.app.refresh_generated_automation();
    assert_eq!(w.clip().points_for(16.0), &before[..]);
}

#[test]
fn the_custom_curve_is_edited_in_place_and_only_for_the_custom_shape() {
    let mut w = Window::new();
    let points = w.lfo().custom.len();
    // Not the Custom shape: the curve is only drawn.
    let curve = super::test_geometry::find(&w.ctx, "curve").expect("the curve box");
    let peak = egui::pos2(
        curve.left() + 4.0 + 0.25 * (curve.width() - 8.0),
        curve.top() + 4.0,
    );
    w.drag(peak, peak + egui::vec2(10.0, 12.0), 5);
    assert_eq!(w.lfo().custom.len(), points);
    w.click("Custom");
    assert_eq!(w.lfo().shape, LfoShape::Custom);
    // Drag the first interior point (the default curve's peak at a quarter) upward.
    let plot = super::test_geometry::find(&w.ctx, "curve").expect("the curve box");
    let peak = egui::pos2(
        plot.left() + 4.0 + 0.25 * (plot.width() - 8.0),
        plot.top() + 4.0,
    );
    w.drag(peak, peak + egui::vec2(10.0, 12.0), 5);
    let moved = w.lfo().custom[1];
    assert!(moved.time_beats > 0.25 && moved.value < 1.0, "{moved:?}");
    assert_eq!(w.history_depth(), 2, "the shape pick and the drag");
}

#[test]
fn the_window_size_is_the_panels_own_measured_layout() {
    let size = measured_window_size();
    assert!(
        size.x > 200.0 && size.x < 1200.0 && size.y > 100.0 && size.y < 700.0,
        "{size:?}"
    );
    // A real frame of the panel fits inside it without the scroll bars.
    let ctx = crate::fonts::context();
    let clip = AutomationLibraryClip::new_generated(
        1,
        "x",
        LfoGenerator {
            shape: LfoShape::Square,
            rate: LfoRate::Hz(2.0),
            ..LfoGenerator::default()
        },
        4.0,
    );
    let mut panel = egui::Vec2::ZERO;
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            panel = draw_panel(ui, &clip).size;
        });
    });
    assert!(
        panel.x + 2.0 * crate::ui::effects_ui::CENTRAL_PANEL_MARGIN <= size.x
            && panel.y + 2.0 * crate::ui::effects_ui::CENTRAL_PANEL_MARGIN <= size.y,
        "{panel:?} does not fit {size:?}"
    );
}

#[test]
fn no_pane_balloons_in_an_ultra_wide_row() {
    let ctx = crate::fonts::context();
    let clip = AutomationLibraryClip::new_generated(1, "x", LfoGenerator::default(), 4.0);
    let mut narrow = egui::Vec2::ZERO;
    let mut wide = egui::Vec2::ZERO;
    for (width, out) in [(400.0_f32, &mut narrow), (3000.0, &mut wide)] {
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(width);
                *out = draw_panel(ui, &clip).size;
            });
        });
    }
    assert_eq!(narrow.y, wide.y);
    assert!(
        wide.x < 1200.0,
        "the panel grew to {} in a 3000 px row",
        wide.x
    );
}

#[test]
fn every_pill_is_borderless() {
    let clip = AutomationLibraryClip::new_generated(1, "x", LfoGenerator::default(), 4.0);
    crate::ui::panel_probe::assert_pills_are_borderless(3, |ui| {
        draw_panel(ui, &clip);
    });
}

#[test]
fn undo_and_redo_keys_ask_for_a_history_step() {
    let mut w = Window::new();
    w.click("Square");
    let ctrl = egui::Modifiers::COMMAND;
    let key = |pressed| egui::Event::Key {
        key: egui::Key::Z,
        physical_key: Some(egui::Key::Z),
        pressed,
        repeat: false,
        modifiers: ctrl,
    };
    w.time += 0.05;
    let input = egui::RawInput {
        modifiers: ctrl,
        events: vec![key(true), key(false)],
        time: Some(w.time),
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 900.0),
        )),
        ..Default::default()
    };
    let clip = w
        .app
        .automation_library
        .iter_mut()
        .find(|c| c.id == w.clip_id)
        .unwrap();
    let mut output = WindowOutput::default();
    let _ = w.ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            output = window_body(ui, clip);
        });
    });
    assert_eq!(output.from_history.map(|l| l.shape), Some(LfoShape::Sine));
}
