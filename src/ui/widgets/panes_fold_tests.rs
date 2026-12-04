//! Test-only: the foldable pane (`PaneFold`, `titled_pane_with`).

use super::*;

fn input(events: Vec<egui::Event>) -> egui::RawInput {
    egui::RawInput {
        events,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(600.0, 600.0),
        )),
        ..Default::default()
    }
}

struct Rig {
    ctx: egui::Context,
}

struct Frame {
    rect: egui::Rect,
    open: bool,
    ran: bool,
}

impl Rig {
    fn new() -> Self {
        Self {
            ctx: crate::fonts::context(),
        }
    }

    /// One frame with a single pane `fold`-able, inside the id scope `scope`.
    fn frame(
        &self,
        scope: u32,
        fold: PaneFold,
        fixed_width: Option<f32>,
        events: Vec<egui::Event>,
    ) -> Frame {
        let mut out = None;
        let _ = crate::headless_frame::run_frame(&self.ctx, input(events), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.push_id(scope, |ui| {
                    let mut ran = false;
                    let options = PaneOptions {
                        fixed_width,
                        fold,
                        ..Default::default()
                    };
                    let (rect, _, ret) = titled_pane_with(ui, "Env", options, |ui| {
                        ran = true;
                        ui.allocate_exact_size(egui::vec2(120.0, 60.0), egui::Sense::hover());
                    });
                    out = Some(Frame {
                        rect,
                        open: ret.is_some(),
                        ran,
                    });
                });
            });
        });
        out.unwrap()
    }

    /// Clicks the heading of the pane at `rect`, then runs a settling frame.
    fn click_heading(&self, scope: u32, fold: PaneFold, rect: egui::Rect) -> Frame {
        let at = rect.min + egui::vec2(40.0, PANE_MARGIN + 6.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.frame(
            scope,
            fold,
            Some(200.0),
            vec![egui::Event::PointerMoved(at)],
        );
        self.frame(scope, fold, Some(200.0), vec![button(true), button(false)]);
        self.frame(scope, fold, Some(200.0), vec![])
    }
}

#[test]
fn a_pane_that_never_folds_draws_as_before() {
    let rig = Rig::new();
    let mut plain = None;
    let _ = crate::headless_frame::run_frame(&rig.ctx, input(vec![]), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.push_id(1u32, |ui| {
                plain = Some(
                    titled_pane(ui, "Env", 0.0, None, |ui| {
                        ui.allocate_exact_size(egui::vec2(120.0, 60.0), egui::Sense::hover());
                    })
                    .0,
                );
            });
        });
    });
    let never = rig.frame(1, PaneFold::Never, None, vec![]);
    assert_eq!(never.rect, plain.unwrap());
    assert!(never.open && never.ran);
}

#[test]
fn a_click_on_the_heading_folds_and_unfolds() {
    let rig = Rig::new();
    let open = rig.frame(1, PaneFold::StartsOpen, Some(200.0), vec![]);
    let folded = rig.click_heading(1, PaneFold::StartsOpen, open.rect);
    assert!(!folded.open, "the click folded it");
    let again = rig.click_heading(1, PaneFold::StartsOpen, open.rect);
    assert!(again.open, "the second click opened it");
}

#[test]
fn a_folded_pane_is_its_heading_only() {
    let rig = Rig::new();
    let open = rig.frame(1, PaneFold::StartsOpen, Some(200.0), vec![]);
    let folded = rig.frame(2, PaneFold::StartsFolded, Some(200.0), vec![]);
    assert!(!folded.ran && !folded.open, "the contents did not run");
    assert_eq!(folded.rect.width(), open.rect.width());
    assert!(folded.rect.height() < open.rect.height() - 60.0 + 1.0);
}

#[test]
fn starts_open_and_starts_folded_are_honoured() {
    let rig = Rig::new();
    assert!(rig.frame(1, PaneFold::StartsOpen, None, vec![]).open);
    assert!(!rig.frame(2, PaneFold::StartsFolded, None, vec![]).open);
}

#[test]
fn fold_state_is_per_instance() {
    let rig = Rig::new();
    let first = rig.frame(1, PaneFold::StartsOpen, Some(200.0), vec![]);
    rig.frame(2, PaneFold::StartsOpen, Some(200.0), vec![]);
    assert!(!rig.click_heading(1, PaneFold::StartsOpen, first.rect).open);
    assert!(
        rig.frame(2, PaneFold::StartsOpen, Some(200.0), vec![]).open,
        "the other instance stays open"
    );
}
