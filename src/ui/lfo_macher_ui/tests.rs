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
    /// Every straight line the last frame painted, with its stroke width.
    segments: Vec<(egui::Pos2, egui::Pos2, f32)>,
    panel: PanelCtx,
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
            segments: Vec::new(),
            panel: PanelCtx::default(),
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
        let panel = self.panel;
        let full = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                output = window_body(ui, clip, &panel);
            });
        });
        self.segments = full
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::LineSegment { points, stroke } => {
                    Some((points[0], points[1], stroke.width))
                }
                _ => None,
            })
            .collect();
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
            panel = draw_panel(ui, &clip, &PanelCtx::default()).size;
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
                *out = draw_panel(ui, &clip, &PanelCtx::default()).size;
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
        draw_panel(ui, &clip, &PanelCtx::default());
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
            output = window_body(ui, clip, &PanelCtx::default());
        });
    });
    assert_eq!(output.from_history.map(|l| l.shape), Some(LfoShape::Sine));
}

// The Rate, Fade and presets.

use crate::automation::lfo::Division;

#[test]
fn the_sync_and_free_pills_switch_the_rate_and_remember_the_other_value() {
    let mut w = Window::new();
    assert_eq!(w.lfo().rate, LfoRate::Synced(Division::BAR));
    w.click("Free");
    assert_eq!(w.lfo().rate, LfoRate::Hz(1.0));
    // Turn the Hz up, go back and forth: each mode finds its own value again.
    let knob = w.knob("Rate");
    w.drag(knob, knob - egui::vec2(0.0, 30.0), 6);
    let LfoRate::Hz(hz) = w.lfo().rate else {
        panic!("free");
    };
    assert!(hz > 1.0 && hz <= 20.0, "{hz}");
    w.click("Sync");
    assert_eq!(w.lfo().rate, LfoRate::Synced(Division::BAR));
    w.click("Free");
    assert_eq!(w.lfo().rate, LfoRate::Hz(hz));
}

#[test]
fn the_rate_knob_steps_whole_divisions_and_is_faster_clockwise() {
    let mut w = Window::new();
    let knob = w.knob("Rate");
    w.drag(knob, knob - egui::vec2(0.0, 30.0), 6);
    let LfoRate::Synced(division) = w.lfo().rate else {
        panic!("synced");
    };
    assert!(
        division.0 > Division::BAR.0,
        "{division:?}: a higher index is a shorter cycle"
    );
    assert!(w.lfo().cycle_beats(120.0, 4.0) < 4.0);
    let raw: f32 = w
        .ctx
        .memory(|m| {
            m.data
                .get_temp(egui::Id::new(("lfo_editor", "rate", w.clip_id)).with("stepped_raw"))
        })
        .expect("the knob keeps its raw position");
    assert_eq!(raw.floor() as usize, division.0);
    assert_eq!(w.history_depth(), 1, "one drag, one step");
}

#[test]
fn phase_is_inert_for_the_random_shapes() {
    let mut w = Window::new();
    let knob = w.knob("Phase");
    w.drag(knob, knob - egui::vec2(0.0, 30.0), 6);
    assert!(w.lfo().phase_deg > 0.0);
    w.click("Perlin");
    let before = w.lfo().phase_deg;
    let knob = w.knob("Phase");
    w.drag(knob, knob - egui::vec2(0.0, 30.0), 6);
    assert_eq!(w.lfo().phase_deg, before);
}

#[test]
fn a_fade_length_is_snapped_to_whole_bars_unless_the_precision_modifier_frees_it() {
    assert_eq!(fade_beats_for(2.4, true, 4.0), 8.0);
    assert_eq!(fade_beats_for(2.6, true, 4.0), 12.0);
    assert!((fade_beats_for(2.4, false, 4.0) - 9.6).abs() < 1e-5);
    assert_eq!(fade_beats_for(40.0, true, 4.0), 64.0, "at most 16 bars");
    assert_eq!(fade_beats_for(-1.0, false, 3.0), 0.0);
}

#[test]
fn the_depth_in_and_out_knobs_set_whole_bar_fades_in_one_step_per_drag() {
    let mut w = Window::new();
    let knob = w.knob("Depth in");
    w.drag(knob, knob - egui::vec2(0.0, 25.0), 8);
    let fade_in = w.lfo().fade_in_beats;
    assert!(fade_in > 0.0 && (fade_in / 4.0).fract() == 0.0, "{fade_in}");
    let knob = w.knob("Depth out");
    w.drag(knob, knob - egui::vec2(0.0, 25.0), 8);
    let fade_out = w.lfo().fade_out_beats;
    assert!(
        fade_out > 0.0 && (fade_out / 4.0).fract() == 0.0,
        "{fade_out}"
    );
    assert_eq!(w.history_depth(), 2);
    // The window's growth rule reads these: the clip's minimum is both, in bars.
    assert_eq!(w.lfo().minimal_length_beats(4.0), fade_in + fade_out);
}

#[test]
fn the_curve_knobs_shape_each_fade() {
    let mut w = Window::new();
    let knob = w.knob("In curve");
    w.drag(knob, knob - egui::vec2(0.0, 25.0), 8);
    assert!(w.lfo().fade_in_tension > 0.0);
    let knob = w.knob("Out curve");
    w.drag(knob, knob + egui::vec2(0.0, 25.0), 8);
    assert!(w.lfo().fade_out_tension < 0.0);
}

#[test]
fn a_thumbnail_loads_its_sound_as_one_edit_and_init_resets() {
    let mut w = Window::new();
    let center = |w: &Window, name: &str| {
        super::test_geometry::find(&w.ctx, &format!("preset:{name}"))
            .unwrap_or_else(|| panic!("no thumbnail {name}"))
            .center()
    };
    let at = center(&w, "Square gate 1/8");
    w.click_at(at);
    let lfo = w.lfo();
    assert_eq!(lfo.shape, LfoShape::Square);
    assert_eq!(lfo.polarity, Polarity::UnipolarUp);
    assert_eq!(lfo, factory_preset(6));
    assert_eq!(w.history_depth(), 1);
    let at = center(&w, "Init");
    w.click_at(at);
    assert_eq!(w.lfo(), LfoGenerator::default());
    assert_eq!(w.history_depth(), 2);
    // Clicking the sound that is already loaded changes nothing.
    let at = center(&w, "Init");
    w.click_at(at);
    assert_eq!(w.history_depth(), 2);
}

#[test]
fn there_are_seven_thumbnails_each_a_different_valid_render() {
    assert_eq!(FACTORY_NAMES.len(), 7);
    let mut seen: Vec<Vec<AutomationPoint>> = Vec::new();
    for (i, name) in FACTORY_NAMES.iter().enumerate() {
        let points = thumbnail_points(i);
        assert!(
            points.len() >= 2 && points.iter().all(|p| (0.0..=100.0).contains(&p.value)),
            "{i}"
        );
        assert!(
            !seen.iter().any(|s| s == points),
            "{name} repeats an earlier thumbnail"
        );
        seen.push(points.to_vec());
    }
    // The sounds are what their names say.
    assert_eq!(
        factory_preset(2).cycle_beats(120.0, 4.0),
        0.5,
        "Tremolo 1/8"
    );
    assert_eq!(factory_preset(3).shape, LfoShape::SawDown);
    assert_eq!(factory_preset(4).shape, LfoShape::RandomHold);
    assert!(factory_preset(5).fade_in_beats > 0.0);
    assert_eq!(factory_preset(0), LfoGenerator::default());
}

// The example run.

fn lfo_with(f: impl FnOnce(&mut LfoGenerator)) -> LfoGenerator {
    let mut lfo = LfoGenerator::default();
    f(&mut lfo);
    lfo
}

#[test]
fn the_run_is_the_fades_rounded_up_to_bars_around_at_least_two_cycles() {
    let layout = |lfo: &LfoGenerator, bpm| RunLayout::of(lfo, bpm, 4.0);
    let plain = layout(&LfoGenerator::default(), 120.0);
    assert_eq!(
        plain,
        RunLayout {
            fade_in: 0.0,
            steady: 8.0,
            fade_out: 0.0
        },
        "two bar-long cycles"
    );
    let faded = layout(
        &lfo_with(|l| {
            l.fade_in_beats = 6.0;
            l.fade_out_beats = 8.0;
        }),
        120.0,
    );
    assert_eq!(
        (faded.fade_in, faded.steady, faded.fade_out),
        (8.0, 8.0, 8.0)
    );
    assert_eq!(faded.total(), 24.0);
    let fast = layout(&lfo_with(|l| l.rate = LfoRate::Synced(Division(12))), 120.0);
    assert_eq!(fast.steady, 4.0, "two eighths still show a whole bar");
    let slow = layout(&lfo_with(|l| l.rate = LfoRate::Synced(Division(1))), 120.0);
    assert_eq!(slow.steady, 64.0, "two 8-bar cycles");
    // A free rate depends on the tempo.
    let hz = lfo_with(|l| l.rate = LfoRate::Hz(0.5));
    assert_eq!(layout(&hz, 120.0).steady, 8.0, "4-beat cycles at 120 bpm");
    assert_eq!(layout(&hz, 60.0).steady, 4.0, "2-beat cycles at 60 bpm");
    assert_eq!(layout(&hz, 240.0).steady, 16.0, "8-beat cycles at 240 bpm");
}

#[test]
fn the_view_draws_the_same_render_the_lane_plays() {
    let ctx = crate::fonts::context();
    let lfo = lfo_with(|l| {
        l.fade_in_beats = 4.0;
        l.shape = LfoShape::Triangle;
    });
    let panel = PanelCtx::default();
    let total = RunLayout::of(&lfo, panel.bpm, 4.0).total();
    let shown = run_points(&ctx, 1, &lfo, &panel, total);
    assert_eq!(
        &shown[..],
        &crate::automation::lfo::render(&lfo, 120.0, 4.0, total)[..]
    );
    // A clip of that length plays those points.
    let mut clip = AutomationLibraryClip::new_generated(1, "x", lfo.clone(), 4.0);
    clip.refresh_renders(120.0, 4.0, &[total]);
    assert_eq!(clip.points_for(total), &shown[..]);
}

#[test]
fn the_memo_re_renders_only_when_something_it_depends_on_changed() {
    let ctx = crate::fonts::context();
    let lfo = LfoGenerator::default();
    let panel = PanelCtx::default();
    let a = run_points(&ctx, 1, &lfo, &panel, 8.0);
    assert!(std::sync::Arc::ptr_eq(
        &a,
        &run_points(&ctx, 1, &lfo, &panel, 8.0)
    ));
    let moved = LfoGenerator {
        depth: 10.0,
        ..lfo.clone()
    };
    assert!(!std::sync::Arc::ptr_eq(
        &a,
        &run_points(&ctx, 1, &moved, &panel, 8.0)
    ));
    let fresh = run_points(&ctx, 1, &lfo, &panel, 8.0);
    let tempo = PanelCtx { bpm: 90.0, ..panel };
    assert!(!std::sync::Arc::ptr_eq(
        &fresh,
        &run_points(&ctx, 1, &lfo, &tempo, 8.0)
    ));
    let again = run_points(&ctx, 1, &lfo, &tempo, 8.0);
    assert!(!std::sync::Arc::ptr_eq(
        &again,
        &run_points(&ctx, 1, &lfo, &panel, 12.0)
    ));
}

#[test]
fn vertical_lines_divide_the_three_phases() {
    let mut w = Window::new();
    w.app.apply_lfo_edits(vec![LfoEdit {
        clip_id: w.clip_id,
        lfo: lfo_with(|l| {
            l.fade_in_beats = 8.0;
            l.fade_out_beats = 8.0;
        }),
        gesture: GestureEdge::Instant,
    }]);
    w.frame(Vec::new());
    let view = super::test_geometry::find(&w.ctx, "view").expect("the view");
    // 8 + 8 + 8 beats across the view: the lines sit a third and two thirds across.
    let at = |fraction: f32| view.left() + fraction * view.width();
    for fraction in [1.0 / 3.0, 2.0 / 3.0] {
        let found = w
            .segments
            .iter()
            .any(|(a, b, width)| *width == 1.5 && a.x == b.x && (a.x - at(fraction)).abs() < 0.6);
        assert!(
            found,
            "no divider at {fraction}: {:?}",
            w.segments.iter().filter(|s| s.2 == 1.5).collect::<Vec<_>>()
        );
    }
}

#[test]
fn dragging_the_fade_in_curve_bends_its_tension_in_one_undo_step() {
    let mut w = Window::new();
    w.app.apply_lfo_edits(vec![LfoEdit {
        clip_id: w.clip_id,
        lfo: lfo_with(|l| l.fade_in_beats = 8.0),
        gesture: GestureEdge::Instant,
    }]);
    w.frame(Vec::new());
    let depth_before = w.history_depth();
    let view = super::test_geometry::find(&w.ctx, "view").expect("the view");
    let total = 16.0; // 8 beats of fade-in, 8 steady
                      // The envelope at the middle of the fade-in: depth 50 at half gain, centre 50.
    let x = view.left() + 4.0 / total * view.width();
    let y = view.bottom() - 62.5 / 100.0 * view.height();
    let from = egui::pos2(x, y);
    w.drag(from, from - egui::vec2(0.0, 30.0), 6);
    let tension = w.lfo().fade_in_tension;
    assert!(tension < -0.1, "dragging the curve up raises it: {tension}");
    assert_eq!(w.lfo().fade_out_tension, 0.0);
    assert_eq!(w.history_depth(), depth_before + 1, "one gesture, one step");
}

#[test]
fn dragging_the_fade_out_curve_bends_the_fade_outs_tension_and_the_knob_follows() {
    let mut w = Window::new();
    w.app.apply_lfo_edits(vec![LfoEdit {
        clip_id: w.clip_id,
        lfo: lfo_with(|l| l.fade_out_beats = 8.0),
        gesture: GestureEdge::Instant,
    }]);
    w.frame(Vec::new());
    let view = super::test_geometry::find(&w.ctx, "view").expect("the view");
    // 8 steady beats, then 8 of fade-out: its middle is at 12 of 16.
    let from = egui::pos2(
        view.left() + 12.0 / 16.0 * view.width(),
        view.bottom() - 62.5 / 100.0 * view.height(),
    );
    w.drag(from, from + egui::vec2(0.0, 30.0), 6);
    assert!(w.lfo().fade_out_tension > 0.1, "dragging it down lowers it");
    assert_eq!(w.lfo().fade_in_tension, 0.0);
    // The Fade pane's knob reads the same model value: a drag on the knob continues from it.
    let tension = w.lfo().fade_out_tension;
    let knob = w.knob("Out curve");
    w.drag(knob, knob - egui::vec2(0.0, 10.0), 4);
    assert!(w.lfo().fade_out_tension > tension - 0.5 && w.lfo().fade_out_tension != tension);
}

#[test]
fn the_wave_itself_is_not_draggable() {
    let mut w = Window::new();
    let view = super::test_geometry::find(&w.ctx, "view").expect("the view");
    let before = (w.lfo(), w.history_depth());
    // No fades: there is no envelope to grab; drag across the wave.
    let from = view.center();
    w.drag(from, from + egui::vec2(60.0, -30.0), 6);
    assert_eq!((w.lfo(), w.history_depth()), before);
}

#[test]
fn ctrl_scroll_zooms_the_view_and_a_middle_drag_pans_it() {
    let mut w = Window::new();
    let view = super::test_geometry::find(&w.ctx, "view").expect("the view");
    let state = |w: &Window| {
        w.ctx
            .memory(|m| {
                m.data
                    .get_temp::<ViewState>(egui::Id::new(("lfo_editor", "view_state", w.clip_id)))
            })
            .expect("the view keeps its state")
    };
    let fit = state(&w);
    assert_eq!(fit.visible, fit.last_total, "fitted at first");
    // Ctrl+scroll over the view.
    let pos = view.center();
    w.time += 0.05;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 900.0),
        )),
        time: Some(w.time),
        modifiers: egui::Modifiers::CTRL,
        events: vec![
            egui::Event::PointerMoved(pos),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 120.0),
                modifiers: egui::Modifiers::CTRL,
            },
        ],
        ..Default::default()
    };
    let panel = w.panel;
    let clip = w
        .app
        .automation_library
        .iter_mut()
        .find(|c| c.id == w.clip_id)
        .unwrap();
    let _ = w.ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            window_body(ui, clip, &panel);
        });
    });
    w.frame(Vec::new());
    let zoomed = state(&w);
    assert!(zoomed.visible < fit.visible, "{zoomed:?}");
    // Pan with the middle button.
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Middle,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    w.frame(vec![egui::Event::PointerMoved(pos), press(pos, true)]);
    w.frame(vec![egui::Event::PointerMoved(pos - egui::vec2(80.0, 0.0))]);
    w.frame(vec![press(pos - egui::vec2(80.0, 0.0), false)]);
    assert!(
        state(&w).scroll > zoomed.scroll,
        "{:?} then {:?}",
        zoomed,
        state(&w)
    );
    assert_eq!(w.history_depth(), 0, "viewing is not editing");
}
