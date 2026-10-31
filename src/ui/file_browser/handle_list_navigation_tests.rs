use super::*;

/// `active: false` must be a genuine no-op, so a stray Enter (e.g.
/// confirming a rename) never activates a stale selection.
#[test]
fn inactive_ignores_enter_and_arrows_and_leaves_selection_untouched() {
    let ctx = crate::fonts::context();
    let order = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
    let mut selected = Some(PathBuf::from("a"));
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    raw.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let mut result = (false, false);
    let _ = ctx.run(raw, |ctx| {
        result = handle_list_navigation(ctx, &order, &mut selected, false);
    });
    assert_eq!(result, (false, false), "an inactive Browser must report neither Enter nor a move, regardless of what was actually pressed");
    assert_eq!(
        selected,
        Some(PathBuf::from("a")),
        "the selection itself must stay exactly where it was"
    );
}

/// The same key event with `active: true` behaves normally.
#[test]
fn active_still_reports_enter_and_moves_the_selection() {
    let ctx = crate::fonts::context();
    let order = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
    let mut selected = Some(PathBuf::from("a"));
    let mut raw = egui::RawInput::default();
    raw.events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    raw.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let mut result = (false, false);
    let _ = ctx.run(raw, |ctx| {
        result = handle_list_navigation(ctx, &order, &mut selected, true);
    });
    assert_eq!(result, (true, true));
    assert_eq!(selected, Some(PathBuf::from("b")));
}
