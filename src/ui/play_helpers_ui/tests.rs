//! The Play helpers group through real frames of the Top menu with the MIDI dialog open.

use super::strength_knob_id;
use crate::settings::{load_play_helpers, save_play_helpers, settings_dir, with_temp_config_home};
use crate::SlimphonicApp;
use eframe::egui;

const DEVICES_HINT: &str =
    "Devices connect by themselves; claim one on a track from its instrument window";

struct Rig {
    ctx: egui::Context,
    app: SlimphonicApp,
    time: f64,
}

impl Rig {
    fn new() -> Self {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.dialogs.midi_devices_popup_open = true;
        let mut rig = Self {
            ctx,
            app,
            time: 0.0,
        };
        rig.frame(vec![]);
        rig
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 800.0),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        crate::headless_frame::run_frame(&self.ctx, input, |ui| app.draw_top_bar(ui))
    }

    fn press(&mut self, pos: egui::Pos2, pressed: bool) -> egui::FullOutput {
        self.frame(vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }])
    }

    fn click(&mut self, pos: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        self.press(pos, true);
        self.press(pos, false);
        self.frame(vec![]);
    }

    /// Clicks the pill or text labelled `text`.
    fn click_text(&mut self, text: &str) {
        let output = self.frame(vec![]);
        let pos = text_rect(&output, text)
            .unwrap_or_else(|| panic!("{text:?} is drawn"))
            .center();
        self.click(pos);
    }

    /// Drags the Strength knob `dy` points down, one frame per step; returns the saved
    /// Strength seen after each frame of the drag, the release excluded.
    fn drag_strength(&mut self, dy: f32) -> Vec<f32> {
        let knob = self.knob_rect();
        let from = knob.center();
        self.frame(vec![egui::Event::PointerMoved(from)]);
        self.press(from, true);
        let mut saved = Vec::new();
        for step in 1..=4 {
            let to = from + egui::vec2(0.0, dy * step as f32 / 4.0);
            self.frame(vec![egui::Event::PointerMoved(to)]);
            saved.push(load_play_helpers().1);
        }
        self.press(from + egui::vec2(0.0, dy), false);
        self.frame(vec![]);
        saved
    }

    /// The knob's rect as last drawn: `read_response` reads the previous pass, so two frames
    /// with nothing changing between them.
    fn knob_rect(&mut self) -> egui::Rect {
        self.frame(vec![]);
        self.frame(vec![]);
        self.ctx
            .read_response(strength_knob_id())
            .expect("the Strength knob is drawn")
            .rect
    }
}

/// The layout rect of the text `wanted` (a label's or a pill's galley), not its glyph bounds:
/// a pill centres that rect in its face.
fn text_rect(output: &egui::FullOutput, wanted: &str) -> Option<egui::Rect> {
    fn find(shape: &egui::Shape, wanted: &str) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == wanted => {
                Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, wanted)),
            _ => None,
        }
    }
    output.shapes.iter().find_map(|c| find(&c.shape, wanted))
}

fn settings_text() -> String {
    std::fs::read_to_string(settings_dir().unwrap().join("settings.json")).unwrap_or_default()
}

#[test]
fn the_three_play_helpers_sit_under_the_device_list() {
    with_temp_config_home(|| {
        let mut rig = Rig::new();
        let output = rig.frame(vec![]);
        let hint = text_rect(&output, DEVICES_HINT).expect("the device hint");
        let heading = text_rect(&output, "Play helpers").expect("the heading");
        let grid = text_rect(&output, "Grid assist").expect("Grid assist");
        let strength = text_rect(&output, "Strength").expect("Strength");
        let latch = text_rect(&output, "Latch").expect("Latch");
        assert!(hint.bottom() < heading.top(), "{hint:?} {heading:?}");
        assert!(heading.bottom() <= grid.top());
        assert!(grid.bottom() <= strength.top());
        assert!(strength.bottom() <= latch.top());
    });
}

#[test]
fn clicking_grid_assist_switches_it_and_saves_it() {
    with_temp_config_home(|| {
        let mut rig = Rig::new();
        assert!(!rig.app.play_helpers.grid_assist());
        rig.click_text("Grid assist");
        assert!(rig.app.play_helpers.grid_assist());
        assert_eq!(load_play_helpers(), (true, 1.0));
        rig.click_text("Grid assist");
        assert!(!rig.app.play_helpers.grid_assist());
        assert_eq!(load_play_helpers(), (false, 1.0));
    });
}

#[test]
fn the_grid_beside_grid_assist_follows_the_top_menus_grid() {
    with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.app.grid_division = 4;
        let output = rig.frame(vec![]);
        assert!(text_rect(&output, "Grid 1/4").is_some());
        rig.app.grid_division = 12;
        let output = rig.frame(vec![]);
        assert!(text_rect(&output, "Grid 1/12").is_some());
        assert!(text_rect(&output, "Grid 1/4").is_none());
    });
}

#[test]
fn strength_is_inert_while_grid_assist_is_off() {
    with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.drag_strength(40.0);
        assert_eq!(rig.app.play_helpers.strength(), 1.0);
        assert!(!settings_text().contains("play_strength"));
    });
}

#[test]
fn one_drag_of_strength_sets_it_and_saves_once_at_the_release() {
    with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.click_text("Grid assist");
        let during = rig.drag_strength(40.0);
        assert!(
            during.iter().all(|s| *s == 1.0),
            "saved mid-drag: {during:?}"
        );
        let strength = rig.app.play_helpers.strength();
        assert!((0.0..1.0).contains(&strength), "{strength}");
        assert_eq!(load_play_helpers(), (true, strength));
        let output = rig.frame(vec![]);
        let shown = crate::ui::widgets::KnobFormat::Percent {
            hundred_percent_at: 1.0,
        }
        .display(strength);
        assert!(text_rect(&output, &shown).is_some(), "{shown} shown");
    });
}

#[test]
fn latch_switches_and_is_never_saved() {
    with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.click_text("Latch");
        assert!(rig.app.play_helpers.latch());
        assert!(rig.app.midi.latch(), "the MIDI thread's copy");
        assert!(!settings_text().to_lowercase().contains("latch"));
        rig.click_text("Latch");
        assert!(!rig.app.play_helpers.latch());
        assert!(!rig.app.midi.latch(), "the MIDI thread's copy");
    });
}

#[test]
fn each_play_helpers_line_centres_its_elements_on_one_line() {
    with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.app.grid_division = 2;
        // Strength inactive (Grid assist off), then active.
        for _ in 0..2 {
            let knob = rig.knob_rect();
            let output = rig.frame(vec![]);
            let centre = |text: &str| text_rect(&output, text).expect(text).center().y;
            let grid_line = [centre("Grid assist"), centre("Grid 1/2")];
            let strength_line = [centre("Strength"), knob.center().y, centre("100%")];
            for line in [&grid_line[..], &strength_line[..]] {
                for y in line {
                    assert!((y - line[0]).abs() <= 0.5, "{line:?}");
                }
            }
            rig.click_text("Grid assist");
        }
    });
}

#[test]
fn the_app_starts_with_the_saved_helpers_and_latch_off() {
    with_temp_config_home(|| {
        let mut rig = Rig::new();
        rig.click_text("Latch");
        assert!(rig.app.play_helpers.latch());
        save_play_helpers(true, 0.3).unwrap();
        let app = SlimphonicApp::new(egui::Context::default(), None, None);
        assert!(app.play_helpers.grid_assist());
        assert_eq!(app.play_helpers.strength(), 0.3);
        assert!(!app.play_helpers.latch());
    });
}
