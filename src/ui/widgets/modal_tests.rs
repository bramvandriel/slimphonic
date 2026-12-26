//! Test-only: a modal (`modal_window`, `confirm_modal`) cannot be disabled by a click beside it,
//! and shows the shared rig every dialog's own test uses (`Screen`).

use super::*;

/// A headless screen: runs frames of a drawing closure and clicks on what it painted.
pub(crate) struct Screen {
    pub(crate) ctx: egui::Context,
    pub(crate) size: egui::Vec2,
}

/// Beside every centred dialog, on the backdrop.
pub(crate) const OUTSIDE: egui::Pos2 = egui::pos2(6.0, 6.0);

pub(crate) fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

pub(crate) fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

impl Screen {
    pub(crate) fn new() -> Self {
        Self::sized(egui::vec2(900.0, 700.0))
    }

    pub(crate) fn sized(size: egui::Vec2) -> Self {
        Self {
            ctx: crate::fonts::context(),
            size,
        }
    }

    pub(crate) fn frame(
        &self,
        events: Vec<egui::Event>,
        draw: &mut dyn FnMut(&mut egui::Ui),
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(&self.ctx, input, |ui| draw(ui))
    }

    /// A window sizes itself on its first frame.
    pub(crate) fn settle(&self, draw: &mut dyn FnMut(&mut egui::Ui)) {
        for _ in 0..3 {
            self.frame(Vec::new(), draw);
        }
    }

    pub(crate) fn click(&self, at: egui::Pos2, draw: &mut dyn FnMut(&mut egui::Ui)) {
        self.frame(vec![egui::Event::PointerMoved(at)], draw);
        self.frame(vec![button(at, true)], draw);
        self.frame(vec![button(at, false)], draw);
        self.frame(Vec::new(), draw);
    }

    /// Where each painted text that reads exactly `text` is centred, in paint order.
    pub(crate) fn centres_of(
        &self,
        text: &str,
        draw: &mut dyn FnMut(&mut egui::Ui),
    ) -> Vec<egui::Pos2> {
        let out = self.frame(Vec::new(), draw);
        let mut found = Vec::new();
        for clipped in &out.shapes {
            crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == text {
                        found.push(t.pos + t.galley.rect.center().to_vec2());
                    }
                }
            });
        }
        found
    }

    /// Where the last painted text that reads exactly `text` is centred.
    pub(crate) fn centre_of(&self, text: &str, draw: &mut dyn FnMut(&mut egui::Ui)) -> egui::Pos2 {
        let found = self.centres_of(text, draw).pop();
        found.unwrap_or_else(|| panic!("no text {text:?} painted"))
    }

    /// A click on the lowest text that reads `text`: a button named as its dialog's title.
    pub(crate) fn click_lowest_text(&self, text: &str, draw: &mut dyn FnMut(&mut egui::Ui)) {
        let lowest = (self.centres_of(text, draw).into_iter()).max_by(|a, b| a.y.total_cmp(&b.y));
        self.click(lowest.unwrap_or_else(|| panic!("no text {text:?}")), draw);
    }

    pub(crate) fn click_text(&self, text: &str, draw: &mut dyn FnMut(&mut egui::Ui)) {
        let at = self.centre_of(text, draw);
        self.click(at, draw);
    }

    /// The layers in paint order, bottom to top.
    fn layers(&self) -> Vec<egui::LayerId> {
        self.ctx.memory(|m| m.layer_ids().collect())
    }

    fn position(&self, id: egui::Id) -> usize {
        let layer = egui::LayerId::new(DIALOG_ORDER, id);
        self.layers()
            .iter()
            .position(|l| *l == layer)
            .unwrap_or_else(|| panic!("layer {id:?} not drawn"))
    }
}

/// What a test draws: a button and a scroll area behind a question.
#[derive(Default)]
struct Scene {
    behind_clicks: u32,
    scrolled_to: f32,
    typed: String,
    answer: Option<usize>,
}

impl Scene {
    fn draw(&mut self, ui: &mut egui::Ui, ask: bool) {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            if pill_button(ui, "Behind").clicked() {
                self.behind_clicks += 1;
            }
            ui.add(egui::TextEdit::singleline(&mut self.typed).id(egui::Id::new("behind_field")));
            let area = egui::ScrollArea::vertical()
                .id_salt("behind_scroll")
                .max_height(120.0)
                .show(ui, |ui| ui.allocate_space(egui::vec2(50.0, 1000.0)));
            self.scrolled_to = area.state.offset.y;
        });
        if ask {
            let ctx = ui.ctx().clone();
            let given = confirm_modal(&ctx, "Question", "Sure?", &["Yes", "No"], 1);
            self.answer = self.answer.or(given);
        }
    }
}

fn asking(scene: &mut Scene) -> impl FnMut(&mut egui::Ui) + '_ {
    move |ui| scene.draw(ui, true)
}

#[test]
fn a_click_outside_a_modal_changes_nothing_and_its_buttons_still_answer() {
    let screen = Screen::new();
    let mut scene = Scene::default();
    screen.settle(&mut asking(&mut scene));
    screen.click(OUTSIDE, &mut asking(&mut scene));
    assert_eq!(
        scene.answer, None,
        "a click beside the dialog answers nothing"
    );
    screen.click_text("Yes", &mut asking(&mut scene));
    assert_eq!(scene.answer, Some(0), "the dialog's button answers");
}

#[test]
fn the_backdrop_is_never_above_its_dialog_after_any_click() {
    let screen = Screen::new();
    let mut scene = Scene::default();
    screen.settle(&mut asking(&mut scene));
    let window = egui::Id::new(("confirm_modal", "Question"));
    let backdrop = window.with("backdrop");
    for at in [OUTSIDE, egui::pos2(850.0, 650.0), OUTSIDE] {
        screen.click(at, &mut asking(&mut scene));
        assert!(
            screen.position(backdrop) < screen.position(window),
            "the backdrop lies over the dialog after a click at {at:?}"
        );
    }
}

#[test]
fn escape_still_answers_after_a_click_outside() {
    let screen = Screen::new();
    let mut scene = Scene::default();
    screen.settle(&mut asking(&mut scene));
    screen.click(OUTSIDE, &mut asking(&mut scene));
    screen.frame(vec![key(egui::Key::Escape)], &mut asking(&mut scene));
    assert_eq!(scene.answer, Some(1), "Escape is the cancel button");
}

#[test]
fn the_app_behind_a_modal_takes_no_click_scroll_or_key() {
    let screen = Screen::new();
    let mut scene = Scene::default();
    // The field has the keyboard before the question comes up.
    let mut plain = |ui: &mut egui::Ui| scene.draw(ui, false);
    screen.settle(&mut plain);
    screen
        .ctx
        .memory_mut(|m| m.request_focus(egui::Id::new("behind_field")));
    screen.settle(&mut plain);
    screen.settle(&mut asking(&mut scene));
    assert!(
        crate::ui::window_placement::modal_dialog_showing(&screen.ctx),
        "the app's shortcuts read this to stand down"
    );

    let behind = egui::pos2(60.0, 20.0);
    screen.click(behind, &mut asking(&mut scene));
    assert_eq!(
        scene.behind_clicks, 0,
        "a button behind the modal was clicked"
    );

    screen.frame(
        vec![
            egui::Event::PointerMoved(behind),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -80.0),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
            },
        ],
        &mut asking(&mut scene),
    );
    screen.frame(Vec::new(), &mut asking(&mut scene));
    assert_eq!(
        scene.scrolled_to, 0.0,
        "a scroll area behind the modal moved"
    );

    screen.frame(vec![egui::Event::Text("x".into())], &mut asking(&mut scene));
    assert_eq!(scene.typed, "", "a field behind the modal took a key");
    assert_eq!(scene.answer, None);
}

#[test]
fn a_modal_that_is_not_shown_leaves_the_app_clickable() {
    let screen = Screen::new();
    let mut scene = Scene::default();
    let mut plain = |ui: &mut egui::Ui| scene.draw(ui, false);
    screen.settle(&mut plain);
    screen.click_text("Behind", &mut plain);
    assert_eq!(scene.behind_clicks, 1);
}

#[test]
fn a_dropdown_inside_a_modal_opens_above_it_and_takes_a_pick() {
    let screen = Screen::new();
    let mut picked = 0;
    let combo = std::cell::Cell::new(egui::Rect::NOTHING);
    let mut draw = |ui: &mut egui::Ui| {
        let ctx = ui.ctx().clone();
        modal_window(&ctx, egui::Id::new("with_dropdown"), "Pick").show(&ctx, |ui| {
            let shown = dropdown(
                ui,
                "combo",
                DropdownOpts::new(format!("item {picked}")),
                |ui| {
                    if ui.selectable_label(false, "second").clicked() {
                        picked = 1;
                    }
                },
            );
            combo.set(shown.response.rect);
        });
    };
    screen.settle(&mut draw);
    // Clicking beside the dialog first must not have disabled it.
    screen.click(OUTSIDE, &mut draw);
    let combo_at = combo.get().center();
    screen.click(combo_at, &mut draw);
    screen.click_text("second", &mut draw);
    assert_eq!(picked, 1);
}

/// One frame of the `name` question; the answer is kept in `into` once given.
fn ask(ui: &egui::Ui, name: &str, into: &std::cell::Cell<Option<usize>>) {
    let (yes, no) = (format!("{name} yes"), format!("{name} no"));
    let given = confirm_modal(ui.ctx(), name, "?", &[&yes, &no], 1);
    into.set(into.get().or(given));
}

#[test]
fn stacked_modals_answer_top_first() {
    let screen = Screen::new();
    let (lower, upper) = (std::cell::Cell::new(None), std::cell::Cell::new(None));
    let mut only_lower = |ui: &mut egui::Ui| ask(ui, "Lower", &lower);
    screen.settle(&mut only_lower);
    // The upper is shown first in the frame, as the Export dialog's Replace prompt is.
    let mut both = |ui: &mut egui::Ui| {
        ask(ui, "Upper", &upper);
        ask(ui, "Lower", &lower);
    };
    screen.settle(&mut both);
    screen.click_text("Lower yes", &mut both);
    assert_eq!(
        lower.get(),
        None,
        "the lower modal answered under the upper one"
    );
    screen.click_text("Upper yes", &mut both);
    assert_eq!(upper.get(), Some(0));
    // The upper is answered and gone: the lower answers again.
    screen.settle(&mut only_lower);
    screen.click_text("Lower yes", &mut only_lower);
    assert_eq!(lower.get(), Some(0));
}

/// One frame of `dialog_viewport` with `events`; whether it asked to close.
fn dialog_frame(screen: &Screen, events: Vec<egui::Event>, builder: egui::ViewportBuilder) -> bool {
    let mut close = false;
    screen.frame(events, &mut |ui| {
        let id = egui::ViewportId::from_hash_of("dialog_shell_test");
        let builder = builder.clone();
        close = dialog_viewport(ui.ctx(), id, builder, |_| ()).close;
    });
    close
}

#[test]
fn escape_closes_a_dialog_window() {
    let screen = Screen::new();
    crate::headless_frame::draw_viewports_in_the_frame(&screen.ctx);
    let builder = egui::ViewportBuilder::default().with_title("T");
    assert!(!dialog_frame(&screen, Vec::new(), builder.clone()));
    assert!(dialog_frame(&screen, vec![key(egui::Key::Escape)], builder));
}

#[test]
fn the_close_button_closes_a_dialog_window() {
    let screen = Screen::new();
    crate::headless_frame::draw_viewports_in_the_frame(&screen.ctx);
    let id = egui::ViewportId::from_hash_of("dialog_shell_test");
    let mut closes = Vec::new();
    // The headless renderer draws the dialog into the root's frame, so the root's events are its.
    for asked in [false, true] {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        if asked {
            let info = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            info.events.push(egui::ViewportEvent::Close);
        }
        crate::headless_frame::run_frame(&screen.ctx, input, |ui| {
            let builder = egui::ViewportBuilder::default().with_title("T");
            closes.push(dialog_viewport(ui.ctx(), id, builder, |_| ()).close);
        });
    }
    assert_eq!(closes, [false, true]);
}

/// One frame of a dialog holding a text field (focused on request); whether it asked to close.
fn field_dialog_frame(screen: &Screen, events: Vec<egui::Event>, focus: bool) -> bool {
    let mut close = false;
    screen.frame(events, &mut |ui| {
        let id = egui::ViewportId::from_hash_of("dialog_shell_test");
        let builder = egui::ViewportBuilder::default().with_title("T");
        let mut text = String::new();
        close = dialog_viewport(ui.ctx(), id, builder, |ui| {
            let field = ui.add(egui::TextEdit::singleline(&mut text).id(egui::Id::new("field")));
            if focus {
                field.request_focus();
            }
        })
        .close;
    });
    close
}

/// A dialog whose field has the keyboard, settled.
fn dialog_with_a_focused_field() -> Screen {
    let screen = Screen::new();
    crate::headless_frame::draw_viewports_in_the_frame(&screen.ctx);
    field_dialog_frame(&screen, Vec::new(), true);
    field_dialog_frame(&screen, Vec::new(), false);
    assert!(
        screen.ctx.egui_wants_keyboard_input(),
        "the field has the keyboard"
    );
    screen
}

#[test]
fn escape_in_a_focused_text_field_only_leaves_the_field() {
    let screen = dialog_with_a_focused_field();
    assert!(!field_dialog_frame(
        &screen,
        vec![key(egui::Key::Escape)],
        false
    ));
    assert!(
        !screen.ctx.egui_wants_keyboard_input(),
        "the field gave up the keyboard"
    );
}

#[test]
fn a_second_escape_closes_the_dialog() {
    let screen = dialog_with_a_focused_field();
    assert!(!field_dialog_frame(
        &screen,
        vec![key(egui::Key::Escape)],
        false
    ));
    assert!(field_dialog_frame(
        &screen,
        vec![key(egui::Key::Escape)],
        false
    ));
}

#[test]
fn escape_without_a_focused_field_closes_at_once() {
    let screen = Screen::new();
    crate::headless_frame::draw_viewports_in_the_frame(&screen.ctx);
    field_dialog_frame(&screen, Vec::new(), false);
    assert!(field_dialog_frame(
        &screen,
        vec![key(egui::Key::Escape)],
        false
    ));
}
