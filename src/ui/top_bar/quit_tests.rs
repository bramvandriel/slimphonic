use crate::app_state::AfterSave;
use crate::SlimphonicApp;
use eframe::egui;

fn frame(app: &mut SlimphonicApp, ctx: &egui::Context, close: bool) -> egui::FullOutput {
    let mut input = egui::RawInput::default();
    if close {
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
    }
    crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.handle_quit_request(ctx)
    })
}

fn cancels_close(output: &egui::FullOutput) -> bool {
    output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .is_some_and(|v| v.commands.contains(&egui::ViewportCommand::CancelClose))
}

#[test]
fn quit_is_refused_while_recording_on_every_quit_path() {
    let ctx = egui::Context::default();
    for work in [false, true] {
        let mut app = SlimphonicApp::for_test();
        if work {
            app.add_empty_instrument_track();
        }
        app.takes.start_midi_take();
        // The window's close button, with and without unsaved work to ask about.
        let output = frame(&mut app, &ctx, true);
        assert!(cancels_close(&output), "work {work}");
        assert!(app.dialogs.question.is_none() && !app.save.quit_allowed);
        assert_eq!(app.status.text(), Some("Stop recording first."));
        // The question's answers and the save that quits after it.
        app.status.clear();
        app.answer_leave(&ctx, AfterSave::Quit, 0);
        assert!(
            !app.save.quit_allowed && app.status.text().is_some(),
            "answer"
        );
        app.status.clear();
        app.quit_now(&ctx);
        assert!(
            !app.save.quit_allowed && app.status.text().is_some(),
            "quit_now"
        );
        // Stopped: the same request goes through.
        app.takes.midi_takes.clear();
        app.status.clear();
        app.quit_now(&ctx);
        assert!(app.save.quit_allowed);
    }
}

#[test]
fn an_empty_untitled_session_quits_unasked() {
    let mut app = SlimphonicApp::for_test();
    let ctx = egui::Context::default();
    assert!(!app.has_unsaved_work());
    assert!(!cancels_close(&frame(&mut app, &ctx, true)));
    assert!(app.dialogs.question.is_none());
}

#[test]
fn unsaved_work_asks_and_cancel_returns_to_the_app() {
    let mut app = SlimphonicApp::for_test();
    app.add_empty_instrument_track();
    assert!(app.has_unsaved_work());
    let ctx = egui::Context::default();
    let output = frame(&mut app, &ctx, true);
    assert!(cancels_close(&output));
    assert!(app.dialogs.asking_to_leave().is_some());
    let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(
        commands.contains(&egui::ViewportCommand::Focus)
            && !commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::WindowLevel(_))),
        "the main window is focused and no window level is touched: {commands:?}"
    );
    // Escape is the dialog's Cancel: back to the app, still unsaved.
    let mut input = egui::RawInput::default();
    input.events.push(egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    });
    let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.draw_question(ctx)
    });
    assert!(app.dialogs.question.is_none() && !app.save.quit_allowed);
    assert!(cancels_close(&frame(&mut app, &ctx, true)), "asks again");
}

fn quit_frame(app: &mut SlimphonicApp) -> impl FnMut(&mut egui::Ui) + '_ {
    move |ui| {
        let ctx = ui.ctx().clone();
        app.draw_question(&ctx)
    }
}

#[test]
fn a_click_outside_the_quit_dialog_changes_nothing_and_its_buttons_still_answer() {
    use crate::ui::widgets::modal_tests::{Screen, OUTSIDE};
    let mut app = SlimphonicApp::for_test();
    app.add_empty_instrument_track();
    app.ask_leave(AfterSave::Quit);
    let screen = Screen::new();
    screen.settle(&mut quit_frame(&mut app));
    screen.click(OUTSIDE, &mut quit_frame(&mut app));
    assert!(
        app.dialogs.question.is_some(),
        "a click beside it closed it"
    );
    screen.click_text("Cancel", &mut quit_frame(&mut app));
    assert!(app.dialogs.question.is_none() && !app.save.quit_allowed);
}

fn ask_frame(app: &mut SlimphonicApp, ctx: &egui::Context, key: Option<egui::Key>) {
    let mut input = egui::RawInput::default();
    if let Some(key) = key {
        input.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        });
    }
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.draw_question(ctx)
    });
}

#[test]
fn the_save_as_samples_row_shows_and_sets_the_choice() {
    use super::draw_samples_row;
    use crate::project::SamplesChoice;
    use crate::ui::widgets::modal_tests::Screen;
    let screen = Screen::new();
    let mut choice = SamplesChoice::Reference;
    screen.settle(&mut |ui| draw_samples_row(ui, &mut choice));
    screen.click_text("Collect into project", &mut |ui| {
        draw_samples_row(ui, &mut choice)
    });
    assert_eq!(choice, SamplesChoice::Collect);
    screen.click_text("Keep references", &mut |ui| {
        draw_samples_row(ui, &mut choice)
    });
    assert_eq!(choice, SamplesChoice::Reference);
}

#[test]
fn collect_samples_is_inactive_until_the_project_is_saved() {
    use crate::ui::widgets::modal_tests::Screen;
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        let screen = Screen::new();
        screen.settle(&mut |ui| app.file_menu_entries(ui));
        screen.click_text("Collect samples", &mut |ui| app.file_menu_entries(ui));
        assert!(
            app.dialogs.busy.take_due().is_empty(),
            "never saved: no job"
        );
        app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
        screen.click_text("Collect samples", &mut |ui| app.file_menu_entries(ui));
        assert_eq!(app.dialogs.busy.take_due().len(), 1);
    });
}

#[test]
fn new_on_a_fresh_app_resets_at_once() {
    let mut app = SlimphonicApp::for_test();
    app.add_empty_instrument_track();
    app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
    app.mark_saved();
    app.file_new();
    assert!(app.tracks.is_empty() && app.save.home.is_unsaved());
    assert!(app.undo.undo_stack.is_empty() && app.dialogs.question.is_none());
    assert!(!app.has_unsaved_work());
    assert_eq!(app.status.text(), Some("New project."));
}

#[test]
fn new_with_unsaved_work_asks_and_cancel_keeps_everything() {
    let mut app = SlimphonicApp::for_test();
    let ctx = egui::Context::default();
    app.add_empty_instrument_track();
    app.file_new();
    assert!(app.dialogs.asking_to_leave().is_some() && app.tracks.len() == 1);
    ask_frame(&mut app, &ctx, None);
    ask_frame(&mut app, &ctx, Some(egui::Key::Escape));
    assert!(app.dialogs.question.is_none());
    assert_eq!(app.tracks.len(), 1);
    assert!(app.has_unsaved_work());
}

#[test]
fn new_after_close_resets_and_the_title_is_untitled() {
    let mut app = SlimphonicApp::for_test();
    app.add_empty_instrument_track();
    app.project_name = "Song".to_string();
    app.file_new();
    app.answer_leave(&Default::default(), AfterSave::NewProject, 1);
    assert!(app.tracks.is_empty() && !app.has_unsaved_work());
    assert_eq!(app.project_name, "Untitled Project");
    assert!(app.save.home.is_unsaved());
}

#[test]
fn new_with_save_on_a_never_saved_project_opens_save_as_then_starts_it() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        app.add_empty_instrument_track();
        app.file_new();
        app.answer_leave(&Default::default(), AfterSave::NewProject, 0);
        assert!(app.folder_picker.is_some() && app.save.after_save_as.is_some());
        assert_eq!(app.tracks.len(), 1);
    });
}

struct Folder(std::path::PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn folder(name: &str) -> Folder {
    let dir = std::env::temp_dir().join(format!("slim-leave-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Folder(dir)
}

fn saved_app_with_a_change(dir: &std::path::Path) -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    app.add_empty_instrument_track();
    app.save_project_as(dir.to_path_buf()).expect("save");
    app.add_empty_instrument_track();
    assert!(app.has_unsaved_work());
    app
}

#[test]
fn a_saved_project_with_changes_saves_and_quits_unasked() {
    crate::settings::with_temp_config_home(|| {
        let dir = folder("saved");
        let mut app = saved_app_with_a_change(&dir.0);
        let manual = |app: &SlimphonicApp| {
            let saves = app.list_versions().into_iter();
            saves
                .filter(|v| matches!(v.why, crate::app_versions::VersionWhy::Manual))
                .count()
        };
        let before = manual(&app);
        let ctx = egui::Context::default();
        assert!(cancels_close(&frame(&mut app, &ctx, true)));
        assert!(app.dialogs.question.is_none());
        app.run_busy_jobs(&ctx);
        assert!(app.save.quit_allowed && !app.has_unsaved_work());
        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.0.clone()).expect("open");
        assert_eq!(reopened.tracks.len(), 2);
        assert_eq!(
            manual(&app),
            before + 1,
            "leaving ran the same save as Ctrl+S"
        );
    });
}

#[test]
fn closing_asks_while_a_save_left_a_piece_unwritten_also_after_an_autosave_and_a_cancel() {
    use crate::ui::widgets::modal_tests::Screen;
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("quit_diverged");
        let mut app = crate::app_locks_tests::unwritten_song(&rig);
        // The autosave's save moves the baseline: nothing differs from it, a piece is unwritten.
        app.save_project(crate::app_state::SaveTier::Full).unwrap();
        assert!(!app.differs_from_saved() && !app.save.locks.diverged.is_empty());
        let ctx = egui::Context::default();
        let screen = Screen::new();
        for _ in 0..2 {
            assert!(cancels_close(&frame(&mut app, &ctx, true)));
            app.run_busy_jobs(&ctx);
            assert!(app.dialogs.question.is_some() && !app.save.quit_allowed);
            let mut draw = |ui: &mut egui::Ui| app.draw_question(ui.ctx());
            screen.settle(&mut draw);
            screen.click_text("Cancel", &mut draw);
            assert!(!app.save.quit_allowed);
        }
    });
}

#[test]
fn a_read_only_saved_project_leaves_unasked_and_writes_nothing() {
    crate::settings::with_temp_config_home(|| {
        let dir = folder("read-only");
        let mut app = saved_app_with_a_change(&dir.0);
        app.save.read_only = Some(crate::project::presence::Seen::Open(
            "in another window".into(),
        ));
        let before = test_tmp::snapshot(&dir.0);
        let ctx = egui::Context::default();
        let _ = frame(&mut app, &ctx, true);
        app.run_busy_jobs(&ctx);
        assert!(app.save.quit_allowed && app.dialogs.question.is_none());
        assert_eq!(test_tmp::snapshot(&dir.0), before);
    });
}

#[test]
fn a_failed_final_write_keeps_the_app_open() {
    crate::settings::with_temp_config_home(|| {
        let dir = folder("failed");
        let mut app = saved_app_with_a_change(&dir.0);
        // The project folder becomes a file: the write cannot succeed.
        std::fs::remove_dir_all(&dir.0).expect("remove");
        std::fs::write(&dir.0, b"x").expect("block");
        let ctx = egui::Context::default();
        let _ = frame(&mut app, &ctx, true);
        app.run_busy_jobs(&ctx);
        let _ = std::fs::remove_file(&dir.0);
        assert!(!app.save.quit_allowed);
        assert!(app
            .status
            .text()
            .is_some_and(|m| m.starts_with("Save failed")));
    });
}

#[test]
fn an_unsaved_project_asks_quit_save_as_or_cancel() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        app.add_empty_instrument_track();
        app.ask_leave(AfterSave::Quit);
        let message = app.dialogs.question.take().map(|q| q.message);
        assert_eq!(message.as_deref(), Some("There are still unsaved changes."));
        let home = app.save.home.dir().to_path_buf();
        std::fs::create_dir_all(&home).expect("home");
        let ctx = egui::Context::default();
        app.answer_leave(&ctx, AfterSave::Quit, 1);
        assert!(
            app.save.quit_allowed && !home.exists(),
            "Quit drops the folder"
        );
        let mut app = SlimphonicApp::for_test();
        app.add_empty_instrument_track();
        app.answer_leave(&ctx, AfterSave::Quit, 0);
        assert!(app.folder_picker.is_some() && !app.save.quit_allowed);
    });
}

#[test]
fn new_on_an_unsaved_project_with_close_drops_the_folder() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        app.add_empty_instrument_track();
        let home = app.save.home.dir().to_path_buf();
        std::fs::create_dir_all(&home).expect("home");
        app.file_new();
        app.answer_leave(&Default::default(), AfterSave::NewProject, 1);
        assert!(app.tracks.is_empty() && !home.exists());
    });
}

#[test]
fn open_with_unsaved_work_saves_a_saved_song_and_asks_for_the_rest() {
    crate::settings::with_temp_config_home(|| {
        let dir = folder("open");
        let mut other = SlimphonicApp::for_test();
        other.add_empty_instrument_track();
        other.add_empty_instrument_track();
        other.save_project_as(dir.0.clone()).expect("save");
        let ctx = egui::Context::default();
        // A saved song is written and left without a question.
        let current = folder("open-current");
        let mut saved = saved_app_with_a_change(&current.0);
        saved.request_open_project(dir.0.clone());
        assert!(saved.dialogs.question.is_none());
        saved.run_busy_jobs(&ctx);
        assert_eq!(saved.tracks.len(), 2);
        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(current.0.clone()).expect("open");
        assert_eq!(reopened.tracks.len(), 2, "the saved song was written first");
        let mut app = SlimphonicApp::for_test();
        app.add_empty_instrument_track();
        let home = app.save.home.dir().to_path_buf();
        std::fs::create_dir_all(&home).expect("home");
        app.request_open_project(dir.0.clone());
        assert!(app.dialogs.asking_to_leave().is_some() && app.tracks.len() == 1);
        // Cancel keeps the project and its folder.
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        });
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_question(ctx)
        });
        let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_question(ctx)
        });
        assert!(app.dialogs.question.is_none() && app.tracks.len() == 1);
        assert!(home.exists());
        // Continue without saving, its first button, drops the unsaved folder and opens.
        app.request_open_project(dir.0.clone());
        app.answer(0);
        app.run_busy_jobs(&ctx);
        assert_eq!(app.tracks.len(), 2);
        assert!(!home.exists());
    });
}

#[test]
fn a_failed_open_after_continue_without_saving_keeps_the_never_saved_songs_takes() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        let home = app.save.home.dir().to_path_buf();
        let machine = crate::project::pieces::machine_folder_or_temp(&home, app.save.project_id);
        let files = [home.join("take.wav"), machine.join("take.wav")];
        for file in &files {
            std::fs::create_dir_all(file.parent().unwrap()).expect("folder");
            std::fs::write(file, b"take").expect("take");
        }
        let then = AfterSave::Open("no such project".into());
        app.answer_leave(&Default::default(), then, 1);
        app.run_busy_jobs(&egui::Context::default());
        assert!(files.iter().all(|f| f.is_file()));
        app.discard_unsaved_home();
    });
}

#[test]
fn a_reset_leaves_no_open_editor_and_no_clip_selection() {
    let mut app = SlimphonicApp::for_test();
    app.add_empty_instrument_track();
    let id = app.tracks[0].id;
    app.open_editor(crate::editor_window::EditorWindow::Instrument(id));
    let lib = app.create_kept_midi_clip(Some(0));
    app.create_midi_instance(0, lib, 0.0);
    app.select_all_clips();
    assert!(!app.clip_selection.is_empty());
    app.reset_to_blank_project();
    assert!(app.clip_selection.is_empty() && app.tracks.is_empty());
    assert!(app.clip_clipboard.is_empty() && app.loaded_clip.is_none());
}

#[test]
fn a_saved_project_without_changes_quits_unasked() {
    let mut app = SlimphonicApp::for_test();
    app.add_empty_instrument_track();
    app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
    app.mark_saved();
    assert!(!app.has_unsaved_work());
    app.add_empty_instrument_track();
    assert!(app.has_unsaved_work());
}

#[test]
fn every_leave_question_lists_save_first_and_cancel_last() {
    use crate::app_state::ProjectHome;
    crate::settings::with_temp_config_home(|| {
        let package = ProjectHome::Package {
            package: "/x.slimphonic".into(),
            working: "/y".into(),
        };
        let unsaved = SlimphonicApp::for_test().save.home.clone();
        let quit = &["Save and Quit", "Quit without saving", "Cancel"][..];
        let go = &["Save and continue", "Continue without saving", "Cancel"][..];
        for (home, then, expected) in [
            (package.clone(), AfterSave::Quit, quit),
            (package.clone(), AfterSave::NewProject, go),
            (package, AfterSave::Open("/o".into()), go),
            (unsaved.clone(), AfterSave::Quit, quit),
            (unsaved.clone(), AfterSave::NewProject, go),
            // Open does not offer Save As: Cancel keeps the project.
            (unsaved, AfterSave::Open("/o".into()), &go[1..]),
        ] {
            let mut app = SlimphonicApp::for_test();
            app.save.home = home;
            app.ask_leave(then);
            let buttons = app.dialogs.question.map(|q| q.buttons);
            assert_eq!(buttons.as_deref(), Some(expected));
        }
    });
}
