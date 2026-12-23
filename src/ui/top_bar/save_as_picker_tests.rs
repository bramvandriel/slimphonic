//! Test-only: Save As as a file-like dialog: a song name and a place, the app makes
//! `<name>.slimphonic` there. Driven through the real picker window and `save_project_as`.

use super::*;
use crate::project::pieces::is_project_dir;
use crate::settings::with_temp_config_home;
use test_tmp::TestDir;

type Texts = Vec<(String, egui::Rect)>;

/// A Save As picker browsing a scratch place, removed on drop, set to save a folder.
struct Rig {
    app: SlimphonicApp,
    ctx: egui::Context,
    place: TestDir,
}

impl Rig {
    fn new(song_name: &str) -> Self {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let place = TestDir::new("slimphonic_save_as_picker");
        app.project_name = song_name.to_string();
        app.file_save_as();
        let picker = app.folder_picker.as_mut().unwrap();
        picker.current_dir = place.to_path_buf();
        picker.format = crate::app_state::SaveFormat::Folder;
        let mut rig = Self { app, ctx, place };
        // An embedded window draws nothing on its first (sizing) frame.
        rig.frame(Vec::new());
        rig
    }

    fn picker(&mut self) -> &mut FolderPicker {
        self.app.folder_picker.as_mut().expect("the picker is open")
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> Texts {
        self.frame_after(0.05, events)
    }

    /// A frame `secs` later; past the listing's sweep it shows folders made outside the dialog.
    fn frame_after(&mut self, secs: f64, events: Vec<egui::Event>) -> Texts {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 1000.0),
            )),
            time: Some(self.ctx.input(|i| i.time) + secs),
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let output = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.computer_keys.note_text_field(ctx);
            app.run_busy_jobs(ctx);
            crate::ui::forget_unread_listings(ctx);
            app.draw_folder_picker_window(ctx);
        });
        let mut texts = Vec::new();
        fn walk(shape: &egui::Shape, out: &mut Texts) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        output
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut texts));
        texts
    }

    fn center_of(&mut self, label: &str) -> egui::Pos2 {
        let drawn = self.frame(Vec::new());
        drawn
            .iter()
            .find(|(text, _)| text.starts_with(label))
            .unwrap_or_else(|| panic!("{label} is drawn: {drawn:?}"))
            .1
            .center()
    }

    fn click_at(&mut self, pos: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        self.frame(vec![button(pos, true)]);
        self.frame(vec![button(pos, false)]);
        // The busy job a click queued runs at the start of the frame after it.
        self.frame(Vec::new());
        self.frame(Vec::new());
    }

    fn click(&mut self, label: &str) {
        let at = self.center_of(label);
        self.click_at(at);
    }

    /// Clicks the last `label` drawn exactly (the top one of two stacked dialogs' buttons).
    fn click_last(&mut self, label: &str) {
        let drawn = self.frame(Vec::new());
        let button = drawn.iter().rfind(|(text, _)| text == label);
        let at = button
            .unwrap_or_else(|| panic!("a {label} button"))
            .1
            .center();
        self.click_at(at);
    }

    fn save(&mut self) {
        self.click_last("Save");
    }

    fn saved_as(&self, folder: &str) -> bool {
        let home = &self.app.save.home;
        home.package().or(home.saved()) == Some(self.place.join(folder).as_path())
    }
}

fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn key(key: egui::Key) -> Vec<egui::Event> {
    vec![egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]
}

#[test]
fn save_as_makes_a_slimphonic_folder_from_a_name_and_a_place() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Night Drive");
        // The dialog offers the name and a Save button; the folder is not there.
        assert!(!rig.place.join("Night Drive.slimphonic").exists());
        rig.save();
        assert!(rig.saved_as("Night Drive.slimphonic"));
        assert!(is_project_dir(&rig.place.join("Night Drive.slimphonic")));
        assert_eq!(rig.app.project_name, "Night Drive");
        assert!(rig.app.folder_picker.is_none(), "the dialog closed");
    });
}

#[test]
fn open_lists_a_song_saved_a_moment_ago() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Night Drive");
        rig.save();
        rig.app.file_open();
        rig.picker().current_dir = rig.place.to_path_buf();
        rig.center_of("Night Drive  (project)");
    });
}

#[test]
fn a_typed_suffix_is_not_doubled() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("x");
        rig.picker().song_name = "Night Drive.slimphonic".to_string();
        rig.save();
        assert!(rig.saved_as("Night Drive.slimphonic"));
        assert!(!rig.place.join("Night Drive.slimphonic.slimphonic").exists());
        assert_eq!(rig.app.project_name, "Night Drive");
    });
}

#[test]
fn the_song_keeps_the_typed_name_while_the_folder_name_is_made_safe() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("x");
        rig.picker().song_name = "AC/DC".to_string();
        rig.save();
        assert!(rig.saved_as("AC_DC.slimphonic"));
        assert_eq!(rig.app.project_name, "AC/DC");
        let song = std::fs::read_to_string(rig.place.join("AC_DC.slimphonic/song.json")).unwrap();
        assert!(song.contains("AC/DC"), "song.json holds the typed name");
        // A folder reopens under the name its song.json holds (a package, under its file's name).
        let mut again = SlimphonicApp::new(rig.ctx.clone(), None, None);
        again
            .open_project(rig.place.join("AC_DC.slimphonic"))
            .unwrap();
        assert_eq!(again.project_name, "AC/DC");
    });
}

#[test]
fn save_as_inside_a_song_is_refused() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Song");
        let outer = rig.place.join("Outer.slimphonic");
        let inner = outer.join("deeper");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(outer.join("song.json"), b"{}").unwrap();
        rig.picker().current_dir = inner;
        rig.frame(Vec::new());
        let texts = rig.frame(Vec::new());
        assert!(texts
            .iter()
            .any(|(t, _)| t.contains("inside the project \"Outer\"")));
    });
}

#[test]
fn an_unsafe_name_is_made_safe() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("x");
        rig.picker().song_name = "AC/DC: live?".to_string();
        rig.save();
        assert!(rig.saved_as("AC_DC_ live_.slimphonic"));
    });
}

#[test]
fn save_as_refuses_when_a_file_of_that_name_exists() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Song");
        let file = rig.place.join("Song.slimphonic");
        std::fs::write(&file, b"not a folder").unwrap();
        // The dialog says so and the button does nothing.
        let drawn = rig.frame(Vec::new());
        assert!(
            drawn.iter().any(|(t, _)| t.contains("A file named")),
            "{drawn:?}"
        );
        rig.save();
        assert!(rig.app.save.home.is_unsaved());
        assert!(rig.app.folder_picker.is_some(), "the dialog stays open");
        assert_eq!(std::fs::read(&file).unwrap(), b"not a folder");
        // The same refusal holds under the dialog.
        let refused = rig.app.save_project_as(file.clone()).unwrap_err();
        assert!(refused.contains("A file named"), "{refused}");
        assert_eq!(std::fs::read(&file).unwrap(), b"not a folder");
    });
}

#[test]
fn save_as_refuses_a_non_empty_folder_of_that_name_and_uses_an_empty_one() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Song");
        let folder = rig.place.join("Song.slimphonic");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("photo.jpg"), b"x").unwrap();
        let drawn = rig.frame(Vec::new());
        assert!(drawn.iter().any(|(t, _)| t.contains("is not empty")));
        rig.save();
        assert!(rig.app.save.home.is_unsaved());
        assert!(!is_project_dir(&folder));
        assert!(folder.join("photo.jpg").is_file(), "nothing was touched");

        std::fs::remove_file(folder.join("photo.jpg")).unwrap();
        rig.save();
        assert!(rig.saved_as("Song.slimphonic"));
        assert!(is_project_dir(&folder));
    });
}

#[test]
fn a_project_row_is_not_a_place_to_save_into() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Other");
        let mut first = SlimphonicApp::new(rig.ctx.clone(), None, None);
        let existing = rig.place.join("First.slimphonic");
        first.save_project_as(existing.clone()).expect("save");
        rig.frame_after(5.0, Vec::new());
        // The row shows the name without the extension, with the project mark.
        let at = rig.center_of("First  (project)");
        rig.click_at(at);
        rig.click_at(at);
        let place = rig.place.to_path_buf();
        assert_eq!(rig.picker().current_dir, place);
        assert!(rig.picker().selected.is_none());
        assert!(
            rig.app.folder_picker.is_some(),
            "a double-click saved nothing"
        );
        assert!(rig.app.save.home.is_unsaved());
    });
}

#[test]
fn enter_in_the_name_field_saves() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Typed");
        let label = rig.center_of("Song name:");
        rig.click_at(egui::pos2(label.x + 100.0, label.y));
        assert!(rig.app.computer_keys.text_field_at_frame_start.is_some());
        rig.frame(key(egui::Key::Enter));
        rig.frame(Vec::new());
        rig.frame(Vec::new());
        assert!(rig.saved_as("Typed.slimphonic"));
    });
}

/// The drive list (an empty current folder) is no place: a save there would land in the
/// working directory.
#[cfg(windows)]
#[test]
fn the_drive_list_confirms_nothing() {
    use crate::ui::panel_probe::{accent_frame, find_text, hover_and_click};
    with_temp_config_home(|| {
        let mut rig = Rig::new("Typed");
        rig.picker().current_dir = PathBuf::new();
        let label = rig.center_of("Song name:");
        rig.click_at(egui::pos2(label.x + 100.0, label.y));
        assert!(rig.app.computer_keys.text_field_at_frame_start.is_some());
        rig.frame(key(egui::Key::Enter));
        // Asked before the next frame, which would run a queued save.
        assert!(rig.app.folder_picker.is_some(), "Enter saves nothing");
    });
    let (ctx, mut confirmed) = (crate::fonts::context(), false);
    let mut draw = |ui: &mut egui::Ui| {
        let (dir, name) = (std::path::Path::new(""), |_: &_, name| name);
        let pick = draw_folder_browser(ui, dir, "d", name, |_| false, None, "Use", true, "No");
        confirmed |= matches!(pick, FolderPick::Confirmed(_));
    };
    let drawn = accent_frame(&ctx, Vec::new(), &mut draw);
    let at = find_text(&drawn.shapes, "Use").unwrap().center();
    hover_and_click(&ctx, at, &mut draw);
    assert!(!confirmed);
}

/// Bram's order, 2026-12-22 (the name, the folder browser, the options, the buttons), and the
/// list keeping one height however full the place is.
#[test]
fn the_save_as_dialog_reads_name_folder_format_samples_buttons() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Song");
        let place = rig.place.display().to_string();
        let top_of = |drawn: &Texts, label: &str| {
            let found = drawn.iter().find(|(text, _)| text == label);
            found
                .unwrap_or_else(|| panic!("{label}: {drawn:?}"))
                .1
                .min
                .y
        };
        let empty = rig.frame(Vec::new());
        let rows = ["Song name:", place.as_str(), "Save as:", "Samples:", "Save"];
        let left_of = |label: &str| empty.iter().rfind(|(t, _)| t == label).unwrap().1.min.x;
        assert!(left_of("Package") < left_of("Folder"));
        let tops = rows.map(|label| top_of(&empty, label));
        assert!(tops.windows(2).all(|w| w[0] < w[1]), "{tops:?}");
        for n in 0..40 {
            std::fs::create_dir_all(rig.place.join(format!("Album {n}"))).unwrap();
        }
        rig.frame_after(5.0, Vec::new());
        let full = rig.frame(Vec::new());
        assert!(full.iter().any(|(text, _)| text.contains("Album 0")));
        assert_eq!(rows.map(|label| top_of(&full, label)), tops);
    });
}

/// Save As opens again right after a save, ready to save: on a package for a song never saved
/// as anything else, on a folder for a folder song. Another place gets a copy, the first stays.
#[test]
fn save_as_opens_ready_again_after_a_save_and_makes_a_copy_elsewhere() {
    use crate::app_state::SaveFormat;
    with_temp_config_home(|| {
        for format in [SaveFormat::Package, SaveFormat::Folder] {
            let mut rig = Rig::new("Song");
            rig.app.file_save_as();
            assert_eq!(rig.picker().format, SaveFormat::Package, "a new song");
            let place = rig.place.to_path_buf();
            rig.picker().current_dir = place.clone();
            if format == SaveFormat::Folder {
                let drawn = rig.frame(Vec::new());
                let pill = drawn.iter().rfind(|(text, _)| text == "Folder").unwrap().1;
                rig.click_at(pill.center());
            }
            rig.save();
            assert!(rig.app.folder_picker.is_none());
            let first = place.join("Song.slimphonic");
            assert!(first.exists());

            rig.app.file_save_as();
            assert_eq!(rig.picker().format, format);
            assert_eq!(rig.picker().current_dir, place);
            let drawn = rig.frame(Vec::new());
            assert!(
                !drawn.iter().any(|(t, _)| t.contains("already there")),
                "{drawn:?}"
            );
            // Read-only, it asks for another place instead of failing after the click.
            rig.app.save.read_only = Some(crate::project::presence::Seen::Open("pc".into()));
            rig.save();
            assert!(rig.app.folder_picker.is_some(), "the dialog stays");
            let elsewhere = place.join("Copies");
            std::fs::create_dir(&elsewhere).unwrap();
            rig.picker().current_dir = elsewhere.clone();
            rig.save();
            let home = &rig.app.save.home;
            let now = home.package().or(home.saved()).unwrap();
            assert_eq!(now, elsewhere.join("Song.slimphonic"));
            assert!(first.exists(), "the first song stays");
        }
    });
}

#[test]
fn the_open_dialog_lists_packages_and_opens_one() {
    with_temp_config_home(|| {
        let place = TestDir::new("slimphonic_open_picker");
        let package = place.join("Night Drive.slimphonic");
        let mut maker = SlimphonicApp::for_test();
        maker.add_track(crate::InstrumentKind::Sample);
        maker
            .save_project_as_package(package.clone(), None)
            .unwrap();
        std::fs::write(place.join("notes.txt"), b"x").unwrap();

        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.file_open();
        app.folder_picker.as_mut().unwrap().current_dir = place.to_path_buf();
        let mut rig = Rig {
            app,
            ctx,
            place: TestDir::new("slimphonic_open_picker_rig"),
        };
        rig.frame(Vec::new());
        let drawn = rig.frame(Vec::new());
        let shown: Vec<&str> = drawn.iter().map(|(t, _)| t.as_str()).collect();
        assert!(shown.contains(&"Night Drive  (package)"), "{shown:?}");
        assert!(
            shown
                .iter()
                .any(|t| t.contains("(working copy of Night Drive")),
            "the working folder is listed as what it is: {shown:?}"
        );
        assert!(!shown.iter().any(|t| t.contains("notes.txt")), "{shown:?}");

        maker.release_working_folder();
        rig.click("Night Drive  (package)");
        assert_eq!(rig.picker().selected, Some(package.clone()));
        rig.click("Open \"Night Drive\"");
        assert_eq!(rig.app.save.home.package(), Some(package.as_path()));
        assert!(rig.app.folder_picker.is_none());
        assert_eq!(rig.app.tracks.len(), 1);
    });
}

#[test]
fn the_save_as_dialog_does_not_list_a_package_file() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Song");
        let mut maker = SlimphonicApp::for_test();
        let package = rig.place.join("Other.slimphonic");
        maker.save_project_as_package(package, None).unwrap();
        maker.release_working_folder();
        let drawn = rig.frame_after(5.0, Vec::new());
        assert!(!drawn.iter().any(|(t, _)| t.contains("Other")), "{drawn:?}");
    });
}

#[test]
fn save_and_quit_on_a_never_saved_song_quits_after_the_picker_saves_and_not_after_a_cancel() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Quitter");
        rig.app.add_empty_instrument_track();
        let ctx = rig.ctx.clone();
        let place = rig.place.to_path_buf();
        // Cancel: nothing quits, and the next ordinary Save As does not either.
        rig.app.answer_quit_question(&ctx, 0);
        rig.picker().current_dir = place.clone();
        rig.click("Cancel");
        assert!(rig.app.folder_picker.is_none() && !rig.app.save.quit_allowed);
        // Another picker in the Save As picker's place drops the wish to quit with it.
        rig.app.answer_quit_question(&ctx, 0);
        rig.app.file_open();
        assert!(rig.app.save.after_save_as.is_none());
        rig.app.file_save_as();
        rig.picker().current_dir = place.clone();
        rig.save();
        assert!(rig.saved_as("Quitter.slimphonic") && !rig.app.save.quit_allowed);
        // A never-saved song again: the saved Save As quits.
        let mut rig = Rig::new("Quitter2");
        rig.app.add_empty_instrument_track();
        let ctx = rig.ctx.clone();
        rig.app.answer_quit_question(&ctx, 0);
        let place = rig.place.to_path_buf();
        rig.picker().current_dir = place;
        rig.save();
        assert!(rig.saved_as("Quitter2.slimphonic") && rig.app.save.quit_allowed);
    });
}

/// The New folder button opens a dialog: OK (or Enter) makes the folder and browses into it;
/// Cancel, Escape and a name that is refused make nothing.
#[test]
fn the_new_folder_dialog_makes_a_folder_only_on_ok_or_enter() {
    with_temp_config_home(|| {
        let mut rig = Rig::new("Song");
        std::fs::create_dir(rig.place.join("taken")).unwrap();
        let place = rig.place.to_path_buf();
        let open = |rig: &mut Rig, name: &str| {
            rig.click("+");
            rig.frame(vec![egui::Event::Text(name.to_string())]);
        };
        let is_open = |rig: &mut Rig| {
            let drawn = rig.frame(Vec::new());
            drawn.iter().any(|(t, _)| t == "Create new folder")
        };
        // A taken name says so and leaves OK without effect.
        open(&mut rig, "taken");
        let drawn = rig.frame(Vec::new());
        assert!(drawn.iter().any(|(t, _)| t.contains("is already there")));
        rig.click_last("OK");
        assert!(is_open(&mut rig) && rig.picker().current_dir == place);
        rig.click_last("Cancel");
        assert!(!is_open(&mut rig));
        // Escape closes the dialog alone.
        open(&mut rig, "fresh");
        rig.frame(key(egui::Key::Escape));
        assert!(!is_open(&mut rig) && rig.app.folder_picker.is_some());
        assert!(!place.join("fresh").exists());
        // Enter makes the folder and browses into it.
        open(&mut rig, "fresh");
        rig.frame(key(egui::Key::Enter));
        assert!(!is_open(&mut rig));
        assert!(place.join("fresh").is_dir() && rig.picker().current_dir == place.join("fresh"));
    });
}

/// Save As and Open start in the folder that holds the last saved song, else in home.
#[test]
fn the_picker_starts_where_the_last_song_was_saved_else_in_home() {
    use crate::app_state::SaveFormat;
    with_temp_config_home(|| {
        // Documents on Windows, as `load_project_start_folder` says.
        let home = dirs::document_dir()
            .filter(|_| cfg!(windows))
            .or_else(dirs::home_dir)
            .unwrap();
        let mut rig = Rig::new("mysong");
        rig.app.file_save_as();
        assert_eq!(rig.picker().current_dir, home);
        let songs = rig.place.join("Songs");
        for format in [SaveFormat::Package, SaveFormat::Folder] {
            std::fs::create_dir_all(&songs).unwrap();
            rig.app.file_save_as();
            rig.picker().current_dir = songs.clone();
            rig.picker().format = format;
            rig.picker().song_name = format!("mysong {format:?}");
            rig.save();
            // The song's own folder or package is never the start.
            rig.app.file_save_as();
            assert_eq!(rig.picker().current_dir, songs);
        }
        rig.app.file_open();
        assert_eq!(rig.picker().current_dir, songs);
        std::fs::remove_dir_all(&songs).unwrap();
        rig.app.file_save_as();
        assert_eq!(rig.picker().current_dir, home);
    });
}
