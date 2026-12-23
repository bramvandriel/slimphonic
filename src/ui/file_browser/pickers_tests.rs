use super::pickers::{cached_listing, up_from};
use super::*;
use crate::platform::fs::drives;
use crate::polled_cache::DirEntries;

#[test]
fn up_leads_to_the_parent_then_from_a_root_to_the_drives() {
    let root = std::env::temp_dir().ancestors().last().unwrap().to_owned();
    let nested = root.join("a").join("b");
    let (none, two) = (Vec::new(), vec![root.clone(), PathBuf::from("other")]);
    let list = PathBuf::new();
    for (dir, drives, up) in [
        (&nested, &two, nested.parent()),
        (&nested, &none, nested.parent()),
        (&root, &none, None),
        (&root, &two, Some(list.as_path())),
        (&list, &two, None),
    ] {
        assert_eq!(up_from(dir, drives).as_deref(), up, "{dir:?} {drives:?}");
    }
}

#[test]
fn only_windows_has_drives_and_each_is_a_root() {
    let drives = drives();
    let temp = std::env::temp_dir();
    let has_temp = drives.iter().any(|d| temp.starts_with(d));
    assert_eq!(has_temp, cfg!(windows), "{drives:?}");
    assert_eq!(drives.is_empty(), !cfg!(windows));
    assert!(drives.iter().all(|d| d.has_root() && d.parent().is_none()));
}

/// The drive list by keys, in both pickers: its first row is a drive, and Enter goes there.
#[cfg(windows)]
#[test]
fn the_drive_list_shows_every_drive_and_enter_opens_one() {
    let ctx = crate::fonts::context();
    let (mut file_dir, mut pick) = (PathBuf::new(), FolderPick::None);
    for key in [None, Some(egui::Key::ArrowDown), Some(egui::Key::Enter)] {
        let events = key.map(crate::ui::panel_probe::key_press);
        let input = || egui::RawInput {
            events: events.clone().into_iter().collect(),
            ..Default::default()
        };
        let folders = crate::headless_frame::run_frame(&ctx, input(), |ui| {
            pick = draw_folder_list(ui, Path::new(""), "f", |_, name| name, |_| true, None);
        });
        let files = crate::headless_frame::run_frame(&ctx, input(), |ui| {
            let (icon, none) = (icons::SAMPLE, &mut None);
            let any = |_: &Path| true;
            draw_file_picker(
                ui,
                &mut file_dir,
                "p",
                &[],
                any,
                icon,
                "",
                false,
                false,
                none,
            );
        });
        for drive in drives() {
            let name = drive.display().to_string();
            for out in [&folders, &files] {
                assert!(crate::ui::panel_probe::find_text(&out.shapes, &name).is_some());
            }
        }
    }
    let first = drives().remove(0);
    assert_eq!(file_dir, first);
    assert!(matches!(pick, FolderPick::BrowseInto(d) if d == first));
}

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
    std::fs::write(project.join("song.json"), "{}").unwrap();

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
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                pick = draw_folder_browser(
                    ui,
                    &root,
                    "pick_test",
                    |_, name| name,
                    |d| d.join("song.json").is_file(),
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

/// A folder of `count` files, removed on drop.
struct PresetFolder(PathBuf);

impl PresetFolder {
    fn new(name: &str, count: usize) -> Self {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_listing_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..count {
            std::fs::write(dir.join(format!("preset {i}.json")), "{}").unwrap();
        }
        Self(dir)
    }
}

impl Drop for PresetFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The picker's listing of `dir` in a frame at `time`.
fn listing_at(ctx: &egui::Context, time: f64, dir: &Path) -> std::sync::Arc<DirEntries> {
    let input = egui::RawInput {
        time: Some(time),
        ..Default::default()
    };
    let mut listing = None;
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        listing = Some(cached_listing(ui, dir));
    });
    listing.unwrap()
}

#[test]
fn an_open_preset_load_dialog_lists_its_folder_once() {
    let folder = PresetFolder::new("once", 2000);
    let ctx = crate::fonts::context();
    let first = listing_at(&ctx, 1.0, &folder.0);
    assert_eq!(first.len(), 2000);
    // Frames while the dialog is open: the very same list, no folder read.
    for frame in 1..40 {
        let again = listing_at(&ctx, 1.0 + f64::from(frame) * 0.05, &folder.0);
        assert!(std::sync::Arc::ptr_eq(&first, &again));
    }
}

#[test]
fn a_saved_preset_appears_in_the_open_dialog() {
    let folder = PresetFolder::new("saved", 3);
    let ctx = crate::fonts::context();
    assert_eq!(listing_at(&ctx, 1.0, &folder.0).len(), 3);
    std::fs::write(folder.0.join("saved.json"), "{}").unwrap();
    assert_eq!(
        listing_at(&ctx, 1.1, &folder.0).len(),
        3,
        "not read again yet"
    );
    let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        forget_dir_entries(ui, &folder.0);
    });
    assert_eq!(
        listing_at(&ctx, 1.2, &folder.0).len(),
        4,
        "the save made it read again"
    );
}

#[test]
fn the_arrows_walk_the_folder_list_and_enter_opens_or_confirms() {
    let root = test_tmp::TestDir::new("folder_list_keys");
    let project = root.join("a_project");
    let plain = root.join("b_plain");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(project.join("song.json"), "{}").unwrap();
    let ctx = crate::fonts::context();
    let frame = |key: Option<egui::Key>| {
        let input = egui::RawInput {
            events: key
                .map(crate::ui::panel_probe::key_press)
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let mut pick = FolderPick::None;
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let pickable = |d: &Path| d.join("song.json").is_file();
            pick = draw_folder_list(ui, root.path(), "keys", |_, name| name, pickable, None);
        });
        pick
    };
    frame(None);
    let key = egui::Key::ArrowDown;
    assert!(matches!(frame(Some(key)), FolderPick::Select(d) if d == project));
    assert!(matches!(frame(Some(egui::Key::Enter)), FolderPick::Confirmed(d) if d == project));
    assert!(matches!(frame(Some(key)), FolderPick::None));
    assert!(matches!(frame(Some(egui::Key::Enter)), FolderPick::BrowseInto(d) if d == plain));
}

#[test]
fn an_edit_outside_the_app_shows_at_the_next_sweep() {
    let folder = PresetFolder::new("outside", 3);
    let ctx = crate::fonts::context();
    assert_eq!(listing_at(&ctx, 1.0, &folder.0).len(), 3);
    std::fs::write(folder.0.join("dropped_in.json"), "{}").unwrap();
    assert_eq!(listing_at(&ctx, 5.1, &folder.0).len(), 4);
}
