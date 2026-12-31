//! The Browser's "Open Folder" entry through real frames: which rows offer it, the folder it
//! hands to the file manager (`tools::show_folder`, which records instead of opening in a
//! test) and a folder that is gone.

use super::*;
use crate::web_catalog::tools::take_shown_folders;

/// A sample library or MIDI folder on disk: `root/Drums/kick.wav`, `root/Grooves/beat.mid`.
/// Removed on drop, also when an assert fails.
struct Rig {
    root: PathBuf,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "slimphonic open folder {tag} {}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Drums")).unwrap();
        std::fs::create_dir_all(root.join("Grooves")).unwrap();
        std::fs::write(root.join("Drums").join("kick.wav"), b"").unwrap();
        std::fs::write(root.join("Grooves").join("beat.mid"), b"").unwrap();
        Rig { root }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub(super) fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Rect)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_string(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let mut input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    // Where the window sits, for a drag judged against the other windows.
    input
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .inner_rect = Some(screen);
    let output = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_file_browser(ui));
    let mut out = Vec::new();
    output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

pub(super) fn rect_of(drawn: &[(String, egui::Rect)], label: &str) -> egui::Rect {
    drawn
        .iter()
        .find(|(t, _)| t.trim() == label || t.ends_with(&format!(" {label}")))
        .unwrap_or_else(|| panic!("{label} is drawn: {drawn:?}"))
        .1
}

pub(super) fn click(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    pos: egui::Pos2,
    button: egui::PointerButton,
) -> Vec<(String, egui::Rect)> {
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
    frame(app, ctx, vec![press(false)]);
    frame(app, ctx, Vec::new())
}

/// Right-clicks the row labelled `row`; the next frame's texts, the menu among them.
pub(super) fn menu_of(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    row: &str,
) -> Vec<(String, egui::Rect)> {
    let drawn = frame(app, ctx, Vec::new());
    let pos = rect_of(&drawn, row).center();
    click(app, ctx, pos, egui::PointerButton::Secondary)
}

fn has_entry(drawn: &[(String, egui::Rect)]) -> bool {
    drawn.iter().any(|(t, _)| t == OPEN_FOLDER_ENTRY)
}

/// Right-clicks `row`, then picks "Open Folder" in its menu.
fn open_folder_of(app: &mut SlimphonicApp, ctx: &egui::Context, row: &str) {
    let menu = menu_of(app, ctx, row);
    let pos = rect_of(&menu, OPEN_FOLDER_ENTRY).center();
    click(app, ctx, pos, egui::PointerButton::Primary);
}

fn samples_app(rig: &Rig) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.left_tab = LeftTab::Samples;
    app.sample_libraries = vec![SampleLibrary::new("Lib".into(), rig.root.clone())];
    app
}

#[test]
fn a_sample_librarys_heading_and_folders_open_in_the_file_manager_and_a_file_row_does_not_offer_it()
{
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("samples");
        let ctx = crate::fonts::context();
        let mut app = samples_app(&rig);
        take_shown_folders();

        open_folder_of(&mut app, &ctx, "Lib");
        assert_eq!(take_shown_folders(), vec![rig.root.clone()]);
        open_folder_of(&mut app, &ctx, "Drums");
        assert_eq!(take_shown_folders(), [rig.root.join("Drums")]);

        // Open Drums, then the file row's menu has no Open Folder.
        let drawn = frame(&mut app, &ctx, Vec::new());
        let drums = rect_of(&drawn, "Drums").center();
        click(&mut app, &ctx, drums, egui::PointerButton::Primary);
        let menu = menu_of(&mut app, &ctx, "kick.wav");
        assert!(
            menu.iter().any(|(t, _)| t == "Rename"),
            "the file menu opened"
        );
        assert!(!has_entry(&menu), "{menu:?}");
        assert!(take_shown_folders().is_empty());
    });
}

#[test]
fn a_folder_in_the_clips_tabs_midi_browser_opens_in_the_file_manager_and_a_midi_file_does_not_offer_it(
) {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("midi");
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Clips;
        app.midi_browser.current_dir = rig.root.clone();
        take_shown_folders();

        open_folder_of(&mut app, &ctx, "Grooves");
        assert_eq!(take_shown_folders(), [rig.root.join("Grooves")]);

        app.midi_browser.current_dir = rig.root.join("Grooves");
        let menu = menu_of(&mut app, &ctx, "beat.mid");
        assert!(!has_entry(&menu), "{menu:?}");
    });
}

#[test]
fn a_folder_that_is_gone_offers_open_folder_inactive_and_opens_nothing() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("gone");
        let ctx = crate::fonts::context();
        let mut app = samples_app(&rig);
        // Listed once, then removed behind the cached listing's back.
        frame(&mut app, &ctx, Vec::new());
        std::fs::remove_dir_all(rig.root.join("Drums")).unwrap();
        take_shown_folders();

        let menu = menu_of(&mut app, &ctx, "Drums");
        let entry = rect_of(&menu, OPEN_FOLDER_ENTRY).center();
        click(&mut app, &ctx, entry, egui::PointerButton::Primary);
        assert!(take_shown_folders().is_empty());
    });
}
