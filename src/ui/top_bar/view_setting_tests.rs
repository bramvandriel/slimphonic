//! Test-only: the song settings the Top menu changes without an undo step (snap, grid, count-in,
//! follow mode) are saved with the song, so each one marks it changed.

use super::*;
use crate::ui::panel_probe::find_text;

struct Rig {
    app: SlimphonicApp,
    ctx: egui::Context,
}

impl Rig {
    fn new() -> Self {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.mark_saved();
        Self { app, ctx }
    }

    fn frame(
        &mut self,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
        mut draw: impl FnMut(&mut SlimphonicApp, &mut egui::Ui),
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 800.0),
            )),
            modifiers,
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        crate::headless_frame::run_frame(&self.ctx, input, |ui| draw(app, ui))
    }

    /// Clicks the text `label` that `draw` paints.
    fn click(&mut self, label: &str, draw: impl FnMut(&mut SlimphonicApp, &mut egui::Ui) + Copy) {
        self.frame(Vec::new(), egui::Modifiers::NONE, draw);
        let out = self.frame(Vec::new(), egui::Modifiers::NONE, draw);
        let at = find_text(&out.shapes, label)
            .unwrap_or_else(|| panic!("{label:?} is drawn"))
            .center();
        let button = egui::PointerButton::Primary;
        for event in [
            egui::Event::PointerMoved(at),
            egui::Event::PointerButton {
                pos: at,
                button,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: at,
                button,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ] {
            self.frame(vec![event], egui::Modifiers::NONE, draw);
        }
    }

    fn changed(&self) -> bool {
        self.app.differs_from_saved()
    }
}

#[test]
fn the_key_selector_sits_with_the_meter_before_grid() {
    let mut rig = Rig::new();
    let top_bar = |app: &mut SlimphonicApp, ui: &mut egui::Ui| app.draw_top_bar(ui);
    rig.frame(Vec::new(), egui::Modifiers::NONE, top_bar);
    let out = rig.frame(Vec::new(), egui::Modifiers::NONE, top_bar);
    let at = |text: &str| find_text(&out.shapes, text).expect("drawn").center().x;
    // The selector's painted keys: small circles, the root's one white.
    let root = out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Circle(c) if c.fill == egui::Color32::WHITE && c.radius < 4.0 => {
            Some(c.center.x)
        }
        _ => None,
    });
    let root = root.expect("the key selector");
    assert!(
        at("4/4") < root && root < at("Grid"),
        "key selector at {root}"
    );
}

#[test]
fn changing_snap_grid_count_in_or_follow_marks_the_song_changed() {
    let top_bar = |app: &mut SlimphonicApp, ui: &mut egui::Ui| app.draw_top_bar(ui);
    let play_menu = |app: &mut SlimphonicApp, ui: &mut egui::Ui| app.draw_play_menu(ui);

    let mut rig = Rig::new();
    assert!(!rig.changed());
    rig.click("Snap", top_bar);
    assert!(!rig.app.snap_enabled, "the click reached the toggle");
    assert!(rig.changed(), "snap");

    let mut rig = Rig::new();
    rig.click("On Play", play_menu);
    assert!(rig.app.count_in.on_play, "the click reached the checkbox");
    assert!(rig.changed(), "count-in");

    let mut rig = Rig::new();
    rig.click("Follow playhead: Page jump", play_menu);
    assert!(rig.changed(), "follow mode");

    // Ctrl+1: a finer grid.
    let mut rig = Rig::new();
    let ctrl = egui::Modifiers::COMMAND;
    let grid_before = rig.app.grid_division;
    let key = |pressed| egui::Event::Key {
        key: egui::Key::Num1,
        physical_key: Some(egui::Key::Num1),
        pressed,
        repeat: false,
        modifiers: ctrl,
    };
    for pressed in [true, false] {
        rig.frame(vec![key(pressed)], ctrl, |app, ui| {
            app.handle_fixed_keys(&ui.ctx().clone())
        });
    }
    assert_ne!(
        rig.app.grid_division, grid_before,
        "the key reached the grid"
    );
    assert!(rig.changed(), "grid");

    // Alt+S, as the Tracks pane reads it.
    let mut rig = Rig::new();
    let alt = egui::Modifiers::ALT;
    let key = |pressed| egui::Event::Key {
        key: egui::Key::S,
        physical_key: Some(egui::Key::S),
        pressed,
        repeat: false,
        modifiers: alt,
    };
    let snap_before = rig.app.snap_enabled;
    rig.frame(vec![key(true), key(false)], alt, |app, ui| {
        crate::ui::timeline::apply_snap_shortcut(ui.ctx(), &mut app.snap_enabled)
    });
    assert_ne!(rig.app.snap_enabled, snap_before, "the key reached Snap");
    assert!(rig.changed(), "Alt+S");
}
