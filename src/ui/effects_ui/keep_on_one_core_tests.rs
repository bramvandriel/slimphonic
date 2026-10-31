use super::*;
use crate::app_tracks::OneCore;

/// Clicks the row's checkbox (press and release on two frames) and returns what the
/// row reported on each frame.
fn click_row(one_core: OneCore) -> Vec<Option<bool>> {
    let ctx = crate::fonts::context();
    let mut at = egui::Pos2::ZERO;
    let mut picks = Vec::new();
    let frame = |events: Vec<egui::Event>, picks: &mut Vec<Option<bool>>, at: &mut egui::Pos2| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                *at = ui.cursor().min + egui::vec2(8.0, 8.0);
                picks.push(keep_on_one_core_row(ui, one_core));
            });
        });
    };
    frame(Vec::new(), &mut picks, &mut at);
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let pos = at;
    frame(
        vec![egui::Event::PointerMoved(pos), press(pos, true)],
        &mut picks,
        &mut at,
    );
    frame(vec![press(pos, false)], &mut picks, &mut at);
    picks
}

#[test]
fn the_checkbox_shows_the_effective_value_and_a_click_turns_it() {
    let kept = OneCore {
        kept: true,
        listed: false,
    };
    assert_eq!(
        click_row(kept).last(),
        Some(&Some(false)),
        "checked, so a click unchecks"
    );
    let shared = OneCore {
        kept: false,
        listed: false,
    };
    assert_eq!(click_row(shared).last(), Some(&Some(true)));
}

#[test]
fn a_listed_plugin_s_checkbox_ignores_clicks() {
    let listed = OneCore {
        kept: true,
        listed: true,
    };
    assert!(click_row(listed).iter().all(Option::is_none));
}
