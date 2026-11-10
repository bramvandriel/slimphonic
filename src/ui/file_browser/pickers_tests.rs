use super::*;

/// A project folder is picked like a file (click highlights,
/// double-click opens), while a plain folder still browses in.
#[test]
fn a_pickable_folder_selects_on_click_and_confirms_on_double_click() {
    let root = std::env::temp_dir().join(format!("slimphonic_pick_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("a_project");
    let plain = root.join("b_plain");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(project.join("project.json"), "{}").unwrap();

    let ctx = crate::fonts::context();
    let mut time = 0.0;
    let mut frame = |events: Vec<egui::Event>| -> FolderPick {
        time += 0.05;
        let input = egui::RawInput {
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut pick = FolderPick::None;
        let mut name = String::new();
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                pick = draw_folder_browser(
                    ui,
                    &root,
                    "pick_test",
                    &mut name,
                    |_| None,
                    |d| d.join("project.json").is_file(),
                    None,
                    "Open",
                    true,
                    "Cancel",
                );
            });
        });
        pick
    };
    let button = |pressed, pos| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let click = |frame: &mut dyn FnMut(Vec<egui::Event>) -> FolderPick, pos| {
        frame(vec![egui::Event::PointerMoved(pos), button(true, pos)]);
        frame(vec![button(false, pos)])
    };

    frame(Vec::new());
    let mut project_row = None;
    let mut saw_browse_into_plain = false;
    for y in (20..200).step_by(4) {
        let pos = egui::pos2(60.0, y as f32);
        match click(&mut frame, pos) {
            FolderPick::Select(d) if d == project => project_row = Some(pos),
            FolderPick::BrowseInto(d) if d == plain => saw_browse_into_plain = true,
            _ => {}
        }
        // Let the double-click window lapse between probes.
        for _ in 0..7 {
            frame(Vec::new());
        }
    }
    let pos = project_row.expect("clicking the project row selects it");
    assert!(saw_browse_into_plain, "a plain folder still browses in");

    // Past egui's triple-click window (0.6 s), or the probes above
    // turn the double-click below into a triple.
    for _ in 0..20 {
        frame(Vec::new());
    }
    click(&mut frame, pos);
    let second = click(&mut frame, pos);
    assert!(
        matches!(&second, FolderPick::Confirmed(d) if *d == project),
        "a double-click on the project row opens it, got {second:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
