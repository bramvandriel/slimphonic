//! The point menu on a free-drawn curve through real pointer and key input: the shared
//! `edit_curve_points` gesture, with the control scheme choosing between delete and menu.

use super::*;
use crate::automation::AutomationPoint;
use crate::controls::{Controls, RmbAction};
use crate::ui::automation_ui::{
    automation_value_axis, edit_curve_points, CurveEdit, CurveEditRules, CurveMapping,
    EndPointTimes,
};

const SHIFT: egui::Modifiers = egui::Modifiers {
    shift: true,
    ..egui::Modifiers::NONE
};

fn point(id: u64, time_beats: f32, value: f32) -> AutomationPoint {
    AutomationPoint {
        id,
        time_beats,
        value,
        tension: 0.0,
    }
}

/// A curve of three points (20 %, 80 %, 40 %) over eight beats, driven frame by frame.
struct Rig {
    ctx: egui::Context,
    time: f64,
    rect: egui::Rect,
    points: Vec<AutomationPoint>,
    history: Vec<Vec<AutomationPoint>>,
    edit: Option<CurveEdit>,
}

impl Rig {
    fn new() -> Self {
        let mut rig = Rig {
            ctx: crate::fonts::context(),
            time: 0.0,
            rect: egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(400.0, 200.0)),
            points: vec![
                point(1, 0.0, 20.0),
                point(2, 4.0, 80.0),
                point(3, 8.0, 40.0),
            ],
            history: Vec::new(),
            edit: None,
        };
        rig.frame(Vec::new(), egui::Modifiers::NONE);
        rig
    }

    fn id() -> egui::Id {
        egui::Id::new("curve")
    }

    fn frame(&mut self, events: Vec<egui::Event>, modifiers: egui::Modifiers) {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            time: Some(self.time),
            events,
            modifiers,
            ..Default::default()
        };
        let rect = self.rect;
        let (points, history, edit) = (&mut self.points, &mut self.history, &mut self.edit);
        let _ = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let time_to_x = |t: f32| rect.left() + t / 8.0 * rect.width();
                let x_to_time = |x: f32| (x - rect.left()) / rect.width() * 8.0;
                let value_to_y = |v: f32| rect.bottom() - v / 100.0 * rect.height();
                let y_to_value = |y: f32| (rect.bottom() - y) / rect.height() * 100.0;
                let mapping = CurveMapping {
                    time_to_x: &time_to_x,
                    x_to_time: &x_to_time,
                    value_to_y: &value_to_y,
                    y_to_value: &y_to_value,
                };
                let rules = CurveEditRules {
                    time_range: (0.0, 8.0),
                    end_times: EndPointTimes::LastFree,
                    max_points: None,
                    snap: None,
                    min_time_gap: 0.01,
                    linked_end_values: false,
                    wrap_period: None,
                    new_point_id: 10,
                    value_axis: automation_value_axis(),
                };
                let result = edit_curve_points(
                    ui,
                    Rig::id(),
                    rect,
                    points,
                    &mapping,
                    &rules,
                    &mut |before| history.push(before.to_vec()),
                );
                if result.edit.is_some() {
                    *edit = result.edit;
                }
            });
        });
    }

    /// Where point `index` is drawn.
    fn at(&self, index: usize) -> egui::Pos2 {
        let p = &self.points[index];
        egui::pos2(
            self.rect.left() + p.time_beats / 8.0 * self.rect.width(),
            self.rect.bottom() - p.value / 100.0 * self.rect.height(),
        )
    }

    fn right_click(&mut self, pos: egui::Pos2, modifiers: egui::Modifiers) {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers,
        };
        self.frame(vec![egui::Event::PointerMoved(pos)], modifiers);
        self.frame(vec![button(true)], modifiers);
        self.frame(vec![button(false)], modifiers);
        self.frame(Vec::new(), modifiers);
    }

    fn left_click(&mut self, pos: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(pos)], egui::Modifiers::NONE);
        self.frame(vec![button(true)], egui::Modifiers::NONE);
        self.frame(vec![button(false)], egui::Modifiers::NONE);
        self.frame(Vec::new(), egui::Modifiers::NONE);
    }

    fn menu_rect(&self) -> Option<egui::Rect> {
        let id = Rig::id().with("point_menu").with("menu");
        self.ctx.memory(|m| m.area_rect(id))
    }

    fn menu_open(&self) -> bool {
        self.ctx
            .memory(|m| m.data.get_temp::<PointMenu>(Rig::id().with("point_menu")))
            .is_some()
    }

    /// Opens point `index`'s menu with Shift (the default scheme deletes on a plain click).
    fn open_menu(&mut self, index: usize) -> egui::Rect {
        let pos = self.at(index);
        self.right_click(pos, SHIFT);
        // The Area is laid out in a sizing pass first.
        self.frame(Vec::new(), egui::Modifiers::NONE);
        self.menu_rect().expect("the menu is open")
    }

    /// Picks "Set value…", the menu's first entry.
    fn pick_set_value(&mut self, menu: egui::Rect) {
        self.left_click(menu.min + egui::vec2(12.0, 12.0));
        self.frame(Vec::new(), egui::Modifiers::NONE);
    }

    /// Replaces the box's text (the cursor starts at its end) and presses `key`.
    fn type_and_press(&mut self, erase: usize, text: &str, key: egui::Key) {
        for _ in 0..erase {
            self.key(egui::Key::Backspace);
        }
        self.frame(
            vec![egui::Event::Text(text.to_string())],
            egui::Modifiers::NONE,
        );
        self.key(key);
        self.frame(Vec::new(), egui::Modifiers::NONE);
    }

    fn key(&mut self, key: egui::Key) {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![event(true)], egui::Modifiers::NONE);
        self.frame(vec![event(false)], egui::Modifiers::NONE);
    }

    fn values(&self) -> Vec<f32> {
        self.points.iter().map(|p| p.value).collect()
    }
}

#[test]
fn set_value_types_a_points_value_in_percent() {
    let mut rig = Rig::new();
    let menu = rig.open_menu(1);
    rig.pick_set_value(menu);
    rig.type_and_press(2, "25", egui::Key::Enter);
    assert_eq!(rig.values(), vec![20.0, 25.0, 40.0]);
    assert_eq!(rig.points[1].time_beats, 4.0, "only the value changes");
    assert_eq!(rig.history.len(), 1, "one undo step");
    assert_eq!(
        rig.history[0][1].value, 80.0,
        "the step holds the old curve"
    );
    assert!(!rig.menu_open());
}

#[test]
fn set_value_works_on_the_first_and_last_points_too() {
    let mut rig = Rig::new();
    let menu = rig.open_menu(0);
    rig.pick_set_value(menu);
    rig.type_and_press(2, "70%", egui::Key::Enter);
    let menu = rig.open_menu(2);
    rig.pick_set_value(menu);
    rig.type_and_press(2, "5", egui::Key::Enter);
    assert_eq!(rig.values(), vec![70.0, 80.0, 5.0]);
}

#[test]
fn a_value_past_the_range_is_clamped_to_the_axis() {
    let mut rig = Rig::new();
    let menu = rig.open_menu(1);
    rig.pick_set_value(menu);
    rig.type_and_press(2, "250", egui::Key::Enter);
    assert_eq!(rig.values()[1], 100.0);
}

#[test]
fn escape_cancels_the_type_in() {
    let mut rig = Rig::new();
    let menu = rig.open_menu(1);
    rig.pick_set_value(menu);
    rig.type_and_press(2, "25", egui::Key::Escape);
    assert_eq!(rig.values(), vec![20.0, 80.0, 40.0]);
    assert!(rig.history.is_empty());
    assert!(!rig.menu_open());
}

#[test]
fn a_bad_entry_leaves_the_point_unchanged() {
    let mut rig = Rig::new();
    let menu = rig.open_menu(1);
    rig.pick_set_value(menu);
    rig.type_and_press(2, "abc", egui::Key::Enter);
    assert_eq!(rig.values(), vec![20.0, 80.0, 40.0]);
    assert!(rig.history.is_empty());
    assert!(!rig.menu_open());
}

#[test]
fn the_point_menu_offers_delete_only_on_interior_points() {
    let mut rig = Rig::new();
    let interior = rig.open_menu(1).height();
    rig.key(egui::Key::Escape);
    rig.frame(Vec::new(), egui::Modifiers::NONE);
    let end = rig.open_menu(0).height();
    assert!(interior > end + 8.0, "interior {interior}, end {end}");
    rig.key(egui::Key::Escape);
    rig.frame(Vec::new(), egui::Modifiers::NONE);

    // Delete is the second entry of the interior menu.
    let menu = rig.open_menu(1);
    rig.left_click(egui::pos2(menu.min.x + 12.0, menu.max.y - 8.0));
    assert_eq!(rig.points.len(), 2);
    assert_eq!(rig.edit, Some(CurveEdit::Deleted { index: 1 }));
    assert_eq!(rig.history.len(), 1);
}

#[test]
fn under_a_delete_scheme_right_click_still_deletes_and_shift_opens_the_menu() {
    let mut rig = Rig::new();
    let pos = rig.at(1);
    rig.right_click(pos, egui::Modifiers::NONE);
    assert_eq!(rig.points.len(), 2, "a plain right-click deletes");
    assert!(!rig.menu_open());

    let mut rig = Rig::new();
    rig.open_menu(1);
    assert_eq!(rig.points.len(), 3, "Shift opens the menu instead");
    assert!(rig.menu_open());
}

#[test]
fn under_a_menu_scheme_right_click_opens_the_menu_and_shift_deletes() {
    let mut scheme = Controls::default();
    scheme.set_rmb(RmbAction::Menu);
    crate::controls::with_scheme(scheme, || {
        let mut rig = Rig::new();
        let pos = rig.at(1);
        rig.right_click(pos, egui::Modifiers::NONE);
        assert_eq!(rig.points.len(), 3);
        assert!(rig.menu_open());

        let mut rig = Rig::new();
        let pos = rig.at(1);
        rig.right_click(pos, SHIFT);
        assert_eq!(rig.points.len(), 2, "Shift deletes");
        assert!(!rig.menu_open());
    });
}

#[test]
fn the_percent_axis_reads_and_writes_the_same_text() {
    let axis = ValueAxis::percent(0.0, 100.0, 100.0);
    assert_eq!(axis.text(80.0), "80");
    assert_eq!(axis.text(33.333), "33.33");
    assert_eq!(axis.parse(" 12.5 % "), Some(12.5));
    assert_eq!(axis.parse("-4"), Some(0.0));
    assert_eq!(axis.parse("nan"), None);
    assert_eq!(axis.parse(""), None);
    let bipolar = ValueAxis::percent(-1.0, 1.0, 1.0);
    assert_eq!(bipolar.text(-0.5), "-50");
    assert_eq!(bipolar.parse("-100"), Some(-1.0));
}
