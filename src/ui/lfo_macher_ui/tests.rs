//! The LFO editor through real pointer input: pills, knobs and the custom curve edit the
//! generator, a drag is one undo step, and the editor's own undo steps it back.

use super::*;
use crate::automation::lfo::LfoRate;
use crate::automation::ClipMode;
use crate::ui::widgets::{PANE_LEFT_MARGIN, PANE_RIGHT_MARGIN};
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
    /// Every straight line the last frame painted, with its stroke width and colour.
    segments: Vec<(egui::Pos2, egui::Pos2, f32, egui::Color32)>,
    panel: PanelCtx,
    /// Held during every frame, for the precision key.
    modifiers: egui::Modifiers,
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
            modifiers: egui::Modifiers::NONE,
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
            modifiers: self.modifiers,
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
        let panel = self.panel.clone();
        let full = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                output = window_body(ui, clip, &panel);
            });
        });
        self.segments = full
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::LineSegment { points, stroke } => {
                    let color = stroke.color;
                    Some((points[0], points[1], stroke.width, color))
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
            renamed: output.renamed.clone(),
            mode: output.mode,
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
        super::GEOMETRY
            .try_get(&self.ctx, text)
            .unwrap_or_else(|| panic!("no knob {text:?}"))
            .center()
    }

    fn lfo(&self) -> LfoGenerator {
        self.clip().generator().cloned().unwrap()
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
        let mut current = (self.lfo(), self.clip().mode);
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
    assert!(w.app.undo.undo_stack.is_empty());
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

/// Invert, New seed, Pulse width, Smooth and Steps are off the panel.
#[test]
fn the_removed_controls_are_not_drawn() {
    let mut w = Window::new();
    w.click("Square");
    for gone in ["Invert", "New seed", "Pulse width", "Smooth", "Steps"] {
        assert!(
            w.text_at.iter().all(|(text, _)| text != gone),
            "{gone} is still drawn"
        );
    }
}

/// Every click on Random hold or Perlin draws a new sequence, as one step each; another
/// shape keeps the seed.
#[test]
fn a_random_shape_draws_a_new_seed_on_every_click() {
    let mut w = Window::new();
    let seed = w.lfo().seed;
    w.click("Square");
    assert_eq!(w.lfo().seed, seed);
    w.click("Random hold");
    let first = w.lfo().seed;
    assert_ne!(first, seed);
    w.click("Random hold");
    assert_ne!(w.lfo().seed, first, "a click on the lit pill too");
    w.click("Perlin");
    assert_ne!(w.lfo().seed, first);
    assert_eq!(w.history_depth(), 4);
}

#[test]
fn a_knob_drag_is_one_undo_step_and_the_editors_undo_steps_it_back() {
    let mut w = Window::new();
    let knob = w.knob("Depth");
    w.drag(knob, knob - egui::vec2(0.0, 24.0), 8);
    assert!(w.lfo().depth > 50.0, "{}", w.lfo().depth);
    assert_eq!(w.history_depth(), 1, "the whole drag is one entry");
    assert_eq!(w.app.undo.undo_stack.len(), 1, "and one app step");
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
    assert_eq!(undone.0.depth, 50.0);
    clip_lfo.depth = 50.0;
    assert_eq!(undone.0, clip_lfo);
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
    assert_ne!(w.clip().points_for(16.0)[..], before[..]);
    w.app.undo();
    assert_eq!(w.lfo().shape, LfoShape::Sine);
    w.app.refresh_generated_automation();
    assert_eq!(w.clip().points_for(16.0)[..], before[..]);
}

#[test]
fn the_custom_curve_shows_only_for_the_custom_shape_and_is_edited_in_place() {
    let mut w = Window::new();
    assert!(
        super::GEOMETRY.try_get(&w.ctx, "curve").is_none(),
        "hidden for a sine"
    );
    // The second frame: the canvas reaches down to where the Level pane ended last frame.
    w.frame(Vec::new());
    let outline = super::GEOMETRY
        .try_get(&w.ctx, "curve outline")
        .expect("its outline");
    w.click("Custom");
    assert_eq!(w.lfo().shape, LfoShape::Custom);
    assert_eq!(
        super::GEOMETRY.try_get(&w.ctx, "curve"),
        Some(outline),
        "the curve fills the outline's place"
    );
    // Drag the first interior point (the default curve's peak at a quarter) upward.
    let plot = super::GEOMETRY
        .try_get(&w.ctx, "curve")
        .expect("the curve box");
    let peak = egui::pos2(
        plot.left() + 4.0 + 0.25 * (plot.width() - 8.0),
        plot.top() + 4.0,
    );
    w.drag(peak, peak + egui::vec2(10.0, 12.0), 5);
    let moved = w.lfo().custom[1];
    assert!(moved.time_beats > 0.25 && moved.value < 1.0, "{moved:?}");
    assert_eq!(w.history_depth(), 2, "the shape pick and the drag");
    // The curve is as wide as the four shape pills above it.
    let pills = w.rect_of("Sine").left()..=w.rect_of("Square").right();
    assert!(plot.left() <= *pills.start() && plot.right() >= *pills.end());
}

/// The four panes stand as tall as the tallest, and the Shape pane keeps the Custom curve's
/// room for every shape, so picking Custom changes no height.
#[test]
fn every_pane_is_as_tall_as_the_tallest_whatever_the_shape() {
    let heights = |w: &Window| {
        ["Shape", "Rate", "Level", "Fade"].map(|title| {
            super::GEOMETRY
                .try_get(&w.ctx, &format!("pane:{title}"))
                .unwrap_or_else(|| panic!("no {title} pane"))
                .height()
        })
    };
    let mut w = Window::new();
    w.frame(Vec::new());
    let plain = heights(&w);
    assert!(
        plain.iter().all(|h| (h - plain[0]).abs() < 0.5),
        "{plain:?}"
    );
    w.click("Custom");
    w.frame(Vec::new());
    let custom = heights(&w);
    assert!(
        custom.iter().all(|h| (h - custom[0]).abs() < 0.5),
        "{custom:?}"
    );
    assert_eq!(custom, plain, "Custom changes no height");
}

/// The Custom canvas (or its outline) ends on the line the Level pane's Down pill ends on.
#[test]
fn the_custom_canvas_ends_level_with_the_down_pill() {
    let mut w = Window::new();
    w.frame(Vec::new());
    let find = |w: &Window, name: &str| super::GEOMETRY.try_get(&w.ctx, name).unwrap();
    let down = find(&w, "pill:Down").bottom();
    assert!((find(&w, "curve outline").bottom() - down).abs() < 0.5);
    w.click("Custom");
    assert!((find(&w, "curve").bottom() - down).abs() < 0.5);
    assert!(
        find(&w, "curve").height() > CURVE_HEIGHT,
        "the taller Level pane gives it more room"
    );
}

/// The pane row runs exactly as wide as the example run: the Fade pane takes the rest and
/// still fits its knobs, and Level is as wide as Rate.
#[test]
fn the_pane_row_ends_where_the_example_run_does() {
    let w = Window::new();
    let find = |name: &str| super::GEOMETRY.try_get(&w.ctx, name).unwrap();
    let view = find("view");
    let pane = |title: &str| find(&format!("pane:{title}"));
    assert!((pane("Shape").left() - view.left()).abs() < 0.5);
    assert!(
        (pane("Fade").right() - view.right()).abs() < 0.5,
        "{:?} {view:?}",
        pane("Fade")
    );
    assert!((pane("Level").width() - pane("Rate").width()).abs() < 0.5);
    // Nothing spills: each fade knob is clear of its label and inside the pane.
    for label in ["Fade in", "Fade out"] {
        assert!(w.rect_of(label).right() < find(label).left(), "{label}");
        assert!(find(label).right() <= pane("Fade").right() - PANE_RIGHT_MARGIN + 0.5);
    }
}

/// The thumbnails stretch to the example run's width, edge to edge.
#[test]
fn the_presets_row_is_as_wide_as_the_view() {
    let w = Window::new();
    let find = |name: &str| super::GEOMETRY.try_get(&w.ctx, name).unwrap();
    let view = find("view");
    let first = find(&format!("preset:{}", FACTORY_NAMES[0]));
    let last = find(&format!("preset:{}", FACTORY_NAMES[6]));
    assert!((first.left() - view.left()).abs() < 0.5);
    assert!(
        (last.right() - view.right()).abs() < 0.5,
        "{last:?} {view:?}"
    );
}

/// The Rate knob stands centred under Sync, Phase under Free; the polarity pills stack under
/// Centre and Depth, centred in the pane.
#[test]
fn the_rate_and_level_panes_line_up() {
    let w = Window::new();
    let centre_x = |r: egui::Rect| r.center().x;
    assert!((w.knob("Rate").x - centre_x(w.rect_of("Sync"))).abs() < 1.0);
    assert!((w.knob("Phase").x - centre_x(w.rect_of("Free"))).abs() < 1.0);
    let (bipolar, up, down) = (w.rect_of("Bipolar"), w.rect_of("Up"), w.rect_of("Down"));
    assert!(bipolar.bottom() <= up.top() && up.bottom() <= down.top());
    assert!((centre_x(bipolar) - centre_x(down)).abs() < 1.0);
    let knobs_bottom = super::GEOMETRY.try_get(&w.ctx, "Centre").unwrap().bottom();
    assert!(bipolar.top() > knobs_bottom, "under the knobs");
    let level = super::GEOMETRY.try_get(&w.ctx, "pane:Level").unwrap();
    let inner_middle = level.left() + (PANE_LEFT_MARGIN + level.width() - PANE_RIGHT_MARGIN) / 2.0;
    assert!(
        (centre_x(bipolar) - inner_middle).abs() < 1.0,
        "centred in the pane"
    );
    // Centre and Depth stand exactly as Rate and Phase do, each in its own pane.
    let pane = |title: &str| {
        super::GEOMETRY
            .try_get(&w.ctx, &format!("pane:{title}"))
            .unwrap()
            .left()
    };
    let rate = (
        w.knob("Rate").x - pane("Rate"),
        w.knob("Phase").x - pane("Rate"),
    );
    let level = (
        w.knob("Centre").x - pane("Level"),
        w.knob("Depth").x - pane("Level"),
    );
    assert!(
        (rate.0 - level.0).abs() < 0.5 && (rate.1 - level.1).abs() < 0.5,
        "{rate:?} {level:?}"
    );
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
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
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
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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
    let _ = crate::headless_frame::run_frame(&w.ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            output = window_body(ui, clip, &PanelCtx::default());
        });
    });
    assert_eq!(output.from_history.map(|l| l.0.shape), Some(LfoShape::Sine));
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
fn a_fade_length_steps_by_an_eighth_of_a_bar_up_to_eight_bars() {
    assert_eq!(fade_bars(2.4), 2.375);
    assert_eq!(fade_bars(2.44), 2.5);
    assert_eq!(fade_bars(40.0), 8.0);
    assert_eq!(fade_bars(-1.0), 0.0);
    assert_eq!(fade_text(1.0), "1 bar");
    assert_eq!(fade_text(2.4), "2.375 bars");
    assert_eq!(fade_text(1.5), "1.5 bars");
    assert_eq!(fade_text(0.0), "0 bars");
}

/// A point on a fade knob's outer ring, clear of the curve knob on top of it.
fn fade_ring(w: &Window, label: &str) -> egui::Pos2 {
    let knob = super::GEOMETRY
        .try_get(&w.ctx, label)
        .unwrap_or_else(|| panic!("no {label}"));
    egui::pos2(knob.left() + 3.0, knob.center().y)
}

#[test]
fn the_fade_knobs_set_eighth_bar_fades_in_one_step_per_drag() {
    let mut w = Window::new();
    let ring = fade_ring(&w, "Fade in");
    w.drag(ring, ring - egui::vec2(0.0, 25.0), 8);
    let fade_in = w.lfo().fade_in_beats;
    // An eighth of a 4/4 bar is half a beat.
    assert!(fade_in > 0.0 && (fade_in / 0.5).fract() == 0.0, "{fade_in}");
    let ring = fade_ring(&w, "Fade out");
    w.drag(ring, ring - egui::vec2(0.0, 25.0), 8);
    let fade_out = w.lfo().fade_out_beats;
    assert!(
        fade_out > 0.0 && (fade_out / 0.5).fract() == 0.0,
        "{fade_out}"
    );
    assert_eq!(w.history_depth(), 2);
    assert_eq!(w.lfo().fade_in_tension, 0.0, "the ring is not the curve");
    let raw: f32 = w
        .ctx
        .memory(|m| {
            m.data
                .get_temp(egui::Id::new(("lfo_editor", "fade_out", w.clip_id)).with("raw"))
        })
        .expect("the knob keeps its raw position");
    assert_eq!(fade_bars(raw) * 4.0, fade_out);
}

/// The small knob on top of each fade knob bends that fade.
#[test]
fn the_curve_knobs_shape_each_fade() {
    let mut w = Window::new();
    let knob = w.knob("Fade in curve");
    w.drag(knob, knob - egui::vec2(0.0, 25.0), 8);
    assert!(w.lfo().fade_in_tension > 0.0);
    assert_eq!(w.lfo().fade_in_beats, 0.0, "the length stays");
    let knob = w.knob("Fade out curve");
    w.drag(knob, knob + egui::vec2(0.0, 25.0), 8);
    assert!(w.lfo().fade_out_tension < 0.0);
}

/// The fade knobs sit flush right of their labels, one under the other.
#[test]
fn the_fade_rows_put_the_label_left_and_the_knob_right() {
    let w = Window::new();
    let find = |name: &str| super::GEOMETRY.try_get(&w.ctx, name).unwrap();
    let (fade_in, fade_out) = (find("Fade in"), find("Fade out"));
    assert!(w.rect_of("Fade in").right() < fade_in.left());
    assert!(
        (fade_in.right() - fade_out.right()).abs() < 0.5,
        "{fade_in:?} {fade_out:?} {:?} {:?}",
        w.rect_of("Fade in"),
        w.rect_of("Fade out")
    );
    assert!(fade_in.bottom() <= fade_out.top());
    let pane = find("pane:Fade");
    assert!(pane.right() - fade_in.right() < PANE_LEFT_MARGIN + PANE_RIGHT_MARGIN);
}

#[test]
fn a_thumbnail_loads_its_sound_as_one_edit_and_init_resets() {
    let mut w = Window::new();
    let center = |w: &Window, name: &str| {
        super::GEOMETRY
            .try_get(&w.ctx, &format!("preset:{name}"))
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
    // Each thumbnail shows a handful of its own cycles, not a solid block: at most four
    // (sixteen steps for the random hold); the Fade-in swell its whole rise.
    for (i, name) in FACTORY_NAMES.iter().enumerate() {
        let preset = factory_preset(i);
        let cycles = THUMB_BEATS[i] / preset.cycle_beats(120.0, 4.0) as f32;
        let most = if preset.shape.is_random() {
            16.0
        } else if preset.fade_in_beats > 0.0 {
            f32::INFINITY
        } else {
            4.0
        };
        assert!((1.0..=most).contains(&cycles), "{name}: {cycles} cycles");
        let last = thumbnail_points(i).last().unwrap().time_beats;
        assert_eq!(last, THUMB_BEATS[i], "{name} fills its thumbnail");
    }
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
    let clip = AutomationLibraryClip::new_generated(1, "x", lfo.clone(), 4.0);
    assert_eq!(clip.points_for(total)[..], shown[..]);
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
    let tempo = PanelCtx {
        bpm: 90.0,
        ..panel.clone()
    };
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
    let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
    // 8 + 8 + 8 beats across the view: the lines sit a third and two thirds across.
    let at = |fraction: f32| view.left() + fraction * view.width();
    for fraction in [1.0 / 3.0, 2.0 / 3.0] {
        let found = w.segments.iter().any(|(a, b, width, _)| {
            *width == 1.5 && a.x == b.x && (a.x - at(fraction)).abs() < 0.6
        });
        assert!(
            found,
            "no divider at {fraction}: {:?}",
            w.segments.iter().filter(|s| s.2 == 1.5).collect::<Vec<_>>()
        );
    }
}

/// The horizontal lines across the view at `level` percent, with their widths and colours.
fn level_lines(w: &Window, level: f32) -> Vec<(f32, egui::Color32)> {
    let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
    let y = view.bottom() - level / 100.0 * view.height();
    w.segments
        .iter()
        .filter(|(a, b, _, _)| {
            a.y == b.y && (a.y - y).abs() < 0.01 && (b.x - a.x) > 0.9 * view.width()
        })
        .map(|(_, _, width, color)| (*width, *color))
        .collect()
}

/// The middle is a bright line; the baseline shows, fainter, only off its default place.
#[test]
fn the_view_marks_the_middle_and_a_moved_baseline() {
    let mut w = Window::new();
    let middle = level_lines(&w, 50.0);
    assert_eq!(middle.len(), 1, "{middle:?}");
    assert_eq!(middle[0].0, 1.0);
    assert!(
        level_lines(&w, 30.0).is_empty(),
        "Bipolar at 50: no baseline"
    );
    let set = |w: &mut Window, f: fn(&mut LfoGenerator)| {
        let lfo = lfo_with(f);
        w.app.set_lfo(w.clip_id, lfo, ClipMode::Absolute);
        w.frame(Vec::new());
    };
    set(&mut w, |l| l.centre = 30.0);
    let baseline = level_lines(&w, 30.0);
    assert_eq!(baseline.len(), 1, "{baseline:?}");
    assert_ne!(baseline[0].1, middle[0].1, "fainter than the middle");
    set(&mut w, |l| {
        l.polarity = Polarity::UnipolarUp;
        l.centre = 0.0;
    });
    assert!(
        level_lines(&w, 0.0).is_empty(),
        "Up on the floor is its default"
    );
    set(&mut w, |l| {
        l.polarity = Polarity::UnipolarDown;
        l.centre = 80.0;
    });
    assert_eq!(level_lines(&w, 80.0).len(), 1, "Down's ceiling moved");
}

/// The cycle lines are the beat grid's grey, not the accent.
#[test]
fn no_line_in_the_view_is_drawn_in_the_accent() {
    let mut w = Window::new();
    w.app.set_lfo(
        w.clip_id,
        lfo_with(|l| l.rate = LfoRate::Synced(Division(9))),
        ClipMode::Absolute,
    );
    w.frame(Vec::new());
    let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
    // Full-height vertical lines inside the view; the grid's are grey, the accent is not.
    let vertical: Vec<egui::Color32> = w
        .segments
        .iter()
        .filter(|(a, b, _, _)| {
            a.x == b.x && view.x_range().contains(a.x) && (b.y - a.y).abs() >= view.height() - 1.0
        })
        .map(|s| s.3)
        .collect();
    assert!(
        vertical.len() > 4,
        "the grid and the cycle lines: {vertical:?}"
    );
    let grey = |c: &egui::Color32| {
        let [r, g, b, _] = c.to_array();
        r.abs_diff(g) <= 6 && g.abs_diff(b) <= 6
    };
    assert!(vertical.iter().all(grey), "{vertical:?}");
}

/// With Down the fade envelope runs along the moving bottom, so a drag there bends it; the
/// flat top holds nothing to grab.
#[test]
fn a_down_wave_draws_its_fade_envelope_along_the_bottom() {
    let mut w = Window::new();
    w.app.set_lfo(
        w.clip_id,
        lfo_with(|l| {
            l.polarity = Polarity::UnipolarDown;
            l.centre = 100.0;
            l.fade_in_beats = 8.0;
        }),
        ClipMode::Absolute,
    );
    w.frame(Vec::new());
    let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
    // Half-way into the fade-in the depth is half of 50: the bottom is at 75.
    let x = view.left() + 4.0 / 16.0 * view.width();
    let at = |level: f32| egui::pos2(x, view.bottom() - level / 100.0 * view.height());
    w.drag(at(100.0), at(100.0) + egui::vec2(0.0, 30.0), 6);
    assert_eq!(
        w.lfo().fade_in_tension,
        0.0,
        "the flat top is not the envelope"
    );
    w.drag(at(75.0), at(75.0) + egui::vec2(0.0, 30.0), 6);
    assert_ne!(w.lfo().fade_in_tension, 0.0, "the bottom is");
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
    let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
    let total = 16.0; // 8 beats of fade-in, 8 steady
                      // The envelope at the middle of the fade-in: depth 50 at half gain, centre 50.
    let x = view.left() + 4.0 / total * view.width();
    let y = view.bottom() - 62.5 / 100.0 * view.height();
    let from = egui::pos2(x, y);
    w.drag(from, from - egui::vec2(0.0, 30.0), 6);
    let tension = w.lfo().fade_in_tension;
    assert!(tension > 0.1, "dragging the curve up raises it: {tension}");
    assert_eq!(w.lfo().fade_out_tension, 0.0);
    assert_eq!(w.history_depth(), depth_before + 1, "one gesture, one step");
}

#[test]
fn the_precision_key_bends_the_fade_in_curve_a_tenth_as_far() {
    let tension_after = |held: egui::Modifiers| {
        let mut w = Window::new();
        w.app.apply_lfo_edits(vec![LfoEdit {
            clip_id: w.clip_id,
            lfo: lfo_with(|l| l.fade_in_beats = 8.0),
            gesture: GestureEdge::Instant,
        }]);
        w.frame(Vec::new());
        w.modifiers = held;
        let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
        let x = view.left() + 4.0 / 16.0 * view.width();
        let y = view.bottom() - 62.5 / 100.0 * view.height();
        let from = egui::pos2(x, y);
        w.drag(from, from - egui::vec2(0.0, 30.0), 6);
        w.lfo().fade_in_tension
    };
    let plain = tension_after(egui::Modifiers::NONE);
    let fine = tension_after(egui::Modifiers::SHIFT);
    assert!(plain > 0.1, "{plain}");
    assert!(
        fine > 0.0 && (fine * 10.0 - plain).abs() < plain * 0.3,
        "{fine} vs {plain}"
    );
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
    let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
    // 8 steady beats, then 8 of fade-out: its middle is at 12 of 16.
    let from = egui::pos2(
        view.left() + 12.0 / 16.0 * view.width(),
        view.bottom() - 62.5 / 100.0 * view.height(),
    );
    w.drag(from, from + egui::vec2(0.0, 30.0), 6);
    assert!(
        w.lfo().fade_out_tension < -0.1,
        "dragging it down lowers it"
    );
    assert_eq!(w.lfo().fade_in_tension, 0.0);
    // The Fade pane's knob reads the same model value: a drag on the knob continues from it.
    let tension = w.lfo().fade_out_tension;
    let knob = w.knob("Fade out curve");
    w.drag(knob, knob - egui::vec2(0.0, 10.0), 4);
    assert!(w.lfo().fade_out_tension > tension - 0.5 && w.lfo().fade_out_tension != tension);
}

#[test]
fn the_wave_itself_is_not_draggable() {
    let mut w = Window::new();
    let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
    let before = (w.lfo(), w.history_depth());
    // No fades: there is no envelope to grab; drag across the wave.
    let from = view.center();
    w.drag(from, from + egui::vec2(60.0, -30.0), 6);
    assert_eq!((w.lfo(), w.history_depth()), before);
}

#[test]
fn ctrl_scroll_zooms_the_view_and_a_middle_drag_pans_it() {
    let mut w = Window::new();
    let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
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
                phase: egui::TouchPhase::Move,
                delta: egui::vec2(0.0, 120.0),
                modifiers: egui::Modifiers::CTRL,
            },
        ],
        ..Default::default()
    };
    let panel = w.panel.clone();
    let clip = w
        .app
        .automation_library
        .iter_mut()
        .find(|c| c.id == w.clip_id)
        .unwrap();
    let _ = crate::headless_frame::run_frame(&w.ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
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

// The header row and the modes.

impl Window {
    fn mode(&self) -> ClipMode {
        self.clip().mode
    }

    /// Picks `name` in the header's mode dropdown with real clicks.
    fn pick_mode(&mut self, name: &str) {
        let at = super::GEOMETRY
            .try_get(&self.ctx, "header:mode")
            .expect("the dropdown")
            .center();
        self.click_at(at);
        self.click(name);
    }
}

/// Name, the mode dropdown and the undo/redo buttons are one line: one vertical centre
/// (`src/ui/CLAUDE.md` lesson 26).
#[test]
fn the_header_row_has_name_dropdown_and_undo_redo_buttons_on_one_centre() {
    let w = Window::new();
    let name = super::GEOMETRY
        .try_get(&w.ctx, "header:name")
        .expect("the name field");
    let mode = super::GEOMETRY
        .try_get(&w.ctx, "header:mode")
        .expect("the dropdown");
    let centres = [
        w.rect_of(crate::ui::automation_ui::AUTOMATION_NAME_LABEL)
            .center()
            .y,
        name.center().y,
        mode.center().y,
        w.rect_of(crate::ui::icons::UNDO).center().y,
        w.rect_of(crate::ui::icons::REDO).center().y,
    ];
    assert!(name.is_positive() && mode.is_positive());
    for c in centres {
        // The texts' galleys sit on the pixel grid: up to a pixel off their widget's centre.
        assert!((c - centres[1]).abs() <= 1.0, "centres {centres:?}");
    }
    assert!(
        name.right() < mode.left() && mode.left() < w.rect_of(crate::ui::icons::UNDO).left(),
        "Name, then the mode, then the buttons"
    );
    // The longer "Automation name" label still leaves the row inside the run view's width.
    let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
    let redo = w.rect_of(crate::ui::icons::REDO);
    assert!(redo.right() <= view.right(), "{redo:?} within {view:?}");
    assert!(!w.text_at.iter().any(|(t, _)| t == "Name"), "no bare Name");
}

#[test]
fn the_mode_joins_the_lfo_history_and_editor_undo_brings_it_back() {
    let mut w = Window::new();
    w.pick_mode("Add");
    assert_eq!(w.mode(), ClipMode::Add);
    assert_eq!(w.history_depth(), 1, "the mode is one history entry");
    assert_eq!(w.app.undo.undo_stack.len(), 1, "and one app step");
    w.click("Square");
    assert_eq!(w.history_depth(), 2);
    w.click(crate::ui::icons::UNDO);
    assert_eq!(w.lfo().shape, LfoShape::Sine);
    assert_eq!(w.mode(), ClipMode::Add);
    w.click(crate::ui::icons::UNDO);
    assert_eq!(w.mode(), ClipMode::Absolute, "undo reverts the mode");
    w.click(crate::ui::icons::REDO);
    assert_eq!(w.mode(), ClipMode::Add, "and redo brings it back");
}

#[test]
fn the_undo_button_undoes_an_lfo_edit() {
    let mut w = Window::new();
    w.click("Square");
    assert_eq!(w.lfo().shape, LfoShape::Square);
    w.click(crate::ui::icons::UNDO);
    assert_eq!(w.lfo().shape, LfoShape::Sine);
    w.click(crate::ui::icons::REDO);
    assert_eq!(w.lfo().shape, LfoShape::Square);
}

#[test]
fn level_range_follows_the_mode() {
    let read = |format: KnobFormat, value: f32| match format {
        KnobFormat::Mapped { show, .. } => show(value),
        KnobFormat::Percent { .. } => format!("{value:.0}%"),
        _ => unreachable!("Level reads as a percent or a mapping"),
    };
    // Depth 100 swings a Bipolar wave over the whole axis.
    assert_eq!(read(depth_format(ClipMode::Absolute), 100.0), "100%");
    assert_eq!(read(depth_format(ClipMode::Add), 100.0), "±50 %");
    assert_eq!(read(depth_format(ClipMode::Add), 50.0), "±25 %");
    assert_eq!(read(depth_format(ClipMode::Multiply), 100.0), "x2.00");
    assert_eq!(read(depth_format(ClipMode::Multiply), 0.0), "x1.00");
    let KnobFormat::Mapped { from_number, .. } = depth_format(ClipMode::Add) else {
        panic!("Add reads through a mapping");
    };
    assert_eq!(from_number(50.0), 100.0);
    assert_eq!(from_number(80.0), 100.0, "clamped at +-50 %");
    let KnobFormat::Mapped { from_number, .. } = depth_format(ClipMode::Multiply) else {
        panic!("Multiply reads through a mapping");
    };
    assert_eq!(from_number(2.0), 100.0);
    assert_eq!(from_number(4.0), 100.0, "clamped at x0.5..x2");
    // The Centre knob stays free: its neutral line reads +0 and x1.
    assert_eq!(read(centre_format(ClipMode::Add), 50.0), "+0 %");
    assert_eq!(read(centre_format(ClipMode::Add), 75.0), "+25 %");
    assert_eq!(read(centre_format(ClipMode::Multiply), 50.0), "x1.00");
    assert_eq!(read(centre_format(ClipMode::Multiply), 100.0), "x2.00");
    // And a real drag moves the Depth knob in a mode.
    let mut w = Window::new();
    w.pick_mode("Add");
    let knob = w.knob("Depth");
    w.drag(knob, knob - egui::vec2(0.0, 24.0), 8);
    assert!(w.lfo().depth > 50.0, "{}", w.lfo().depth);
}

#[test]
fn centre_defaults_to_50_on_switching_an_untouched_lfo_to_add_or_multiply() {
    for mode in ["Add", "Multiply"] {
        let mut w = Window::new();
        w.pick_mode(mode);
        assert_eq!(w.lfo().centre, 50.0, "{mode}");
        assert!(w.text_at.iter().any(|(t, _)| t == "Centre"));
    }
    // A generator already set up keeps its Centre: it stays free in every mode.
    let mut w = Window::new();
    w.app
        .set_lfo(w.clip_id, lfo_with(|l| l.centre = 60.0), ClipMode::Absolute);
    w.frame(Vec::new());
    w.pick_mode("Add");
    assert_eq!(w.lfo().centre, 60.0);
    // And the Centre knob moves in the new mode.
    let knob = w.knob("Centre");
    w.drag(knob, knob - egui::vec2(0.0, 20.0), 6);
    assert!(w.lfo().centre > 60.0, "{}", w.lfo().centre);
}

#[test]
fn the_run_view_middle_line_reads_plus_zero_or_times_one() {
    let mut w = Window::new();
    let label = |w: &Window, text: &str| super::GEOMETRY.try_get(&w.ctx, &format!("middle:{text}"));
    assert!(
        label(&w, "+0").is_none() && label(&w, "x1").is_none(),
        "Absolute: no label"
    );
    w.pick_mode("Add");
    let view = super::GEOMETRY.try_get(&w.ctx, "view").expect("the view");
    let add = label(&w, "+0").expect("Add reads +0");
    assert!(view.contains_rect(add), "{add:?} in {view:?}");
    assert!(
        (add.bottom() - view.center().y).abs() <= 2.0,
        "on the middle line"
    );
    w.pick_mode("Multiply");
    assert!(label(&w, "x1").is_some(), "Multiply reads x1");
    assert!(label(&w, "+0").is_none());
}

#[test]
fn the_panel_accent_is_the_clips_first_track_colour() {
    let mut w = Window::new();
    let track = w.app.add_automation_track();
    w.app.create_automation_instance(track, w.clip_id, 0.0);
    let colour = crate::ui::tracks::track_color(&w.app.tracks[track]);
    let mut accent = egui::Color32::TRANSPARENT;
    let _ = crate::headless_frame::run_frame(&w.ctx, egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            accent = crate::ui::file_browser::automation_clip_color(
                ui,
                &w.app.tracks,
                &w.app.tempo_row.instances,
                w.clip_id,
            );
        });
    });
    assert_eq!(accent, colour);
    assert_ne!(accent, crate::theme::palette().daw_accent);
    w.panel.accent = accent;
    let clip = w.clip().clone();
    let full = crate::headless_frame::run_frame(&w.ctx, egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_panel(ui, &clip, &w.panel);
        });
    });
    let (r, g, b, _) = accent.to_tuple();
    let painted = format!("{:?}", full.shapes);
    assert!(
        painted.contains(&format!("#{r:02X}_{g:02X}_{b:02X}")),
        "the panel paints in the track's colour"
    );
}

#[test]
fn seed_after_keeps_its_pinned_values_so_a_click_makes_the_same_lattice_as_before() {
    let pinned: [(u64, u64, u64); 5] = [
        (0, 0, 0xe220_a839_7b1d_cdaf),
        (0, 1, 0x6e78_9e6a_a1b9_65f4),
        (1, 0, 0x910a_2dec_8902_5cc1),
        (42, 5, 0xde44_31fa_3c80_db06),
        (u64::MAX, u64::MAX - 1, 0xde0a_564c_bcd0_60c4),
    ];
    for (seed, n, want) in pinned {
        assert_eq!(seed_after(seed, n), want, "seed_after({seed}, {n})");
    }
}
