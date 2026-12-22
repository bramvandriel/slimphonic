//! Test-only: files dropped on a window of its own that takes none (the piano roll, the
//! automation editor, the Bus window, the plugin manager, the plugin inspector and the
//! library dialog) are told so on the Status bar once, through real viewport frames, and
//! change nothing.

use crate::{InstrumentKind, SlimphonicApp};
use std::path::PathBuf;

type Draw = fn(&mut SlimphonicApp, &egui::Context);

fn frame(ctx: &egui::Context, app: &mut SlimphonicApp, files: &[PathBuf], draw: Draw) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 900.0),
        )),
        dropped_files: files
            .iter()
            .map(|path| egui::DroppedFile {
                path: Some(path.clone()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| draw(app, &ui.ctx().clone()));
}

/// Drops a file on the window `draw` shows, then runs a quiet frame: the drop is noted once
/// and nothing in the session changed.
fn assert_told_once(name: &str, mut app: SlimphonicApp, draw: Draw) {
    let ctx = crate::fonts::context();
    crate::headless_frame::draw_viewports_in_the_frame(&ctx);
    frame(&ctx, &mut app, &[], draw);
    assert!(
        !crate::ui::widgets::take_misdrop(&ctx),
        "{name}: no drop yet"
    );
    let (tracks, clips, mark) = (
        app.tracks.len(),
        app.midi_library.len() + app.sample_library.len(),
        app.undo_mark(),
    );
    frame(&ctx, &mut app, &[PathBuf::from("/tmp/some.wav")], draw);
    assert!(
        crate::ui::widgets::take_misdrop(&ctx),
        "{name}: the drop is noted"
    );
    assert!(!crate::ui::widgets::take_misdrop(&ctx), "{name}: and once");
    frame(&ctx, &mut app, &[], draw);
    assert!(!crate::ui::widgets::take_misdrop(&ctx), "{name}: not again");
    assert_eq!(app.tracks.len(), tracks, "{name}");
    assert_eq!(
        app.midi_library.len() + app.sample_library.len(),
        clips,
        "{name}"
    );
    assert!(!app.made_step_since(mark), "{name}");
}

#[test]
fn the_piano_roll_says_files_are_not_dropped_there() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let track = app.add_track(InstrumentKind::TriadicSynth);
    let id = app.create_kept_midi_clip(Some(track));
    app.create_midi_instance(track, id, 0.0);
    app.midi_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap()
        .show_piano_roll = true;
    assert_told_once("piano roll", app, |app, ctx| {
        app.draw_piano_roll_windows(ctx)
    });
}

#[test]
fn the_automation_editor_says_files_are_not_dropped_there() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let lane = app.add_automation_track();
    let clip = app.create_automation_clip(4.0);
    app.create_automation_instance(lane, clip, 0.0);
    for c in app.automation_library.iter_mut() {
        c.show_editor = c.id == clip;
    }
    assert_told_once("automation editor", app, |app, ctx| {
        app.draw_automation_editor_windows(ctx)
    });
}

#[test]
fn the_bus_window_says_files_are_not_dropped_there() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let bus = app.add_track(InstrumentKind::Bus);
    app.tracks[bus].view.show_bus_window = true;
    assert_told_once("bus window", app, |app, ctx| app.draw_bus_window(ctx));
}

#[test]
fn the_plugin_manager_says_files_are_not_dropped_there() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.web_tab.manager = Some(crate::ui::plugin_manager::PluginManager::default());
    assert_told_once("plugin manager", app, |app, ctx| {
        app.draw_plugin_manager(ctx)
    });
}

#[cfg(target_os = "linux")]
// Needs the plugin catalogue: Linux only (docs/windows-port.md, decision 5).
#[test]
fn the_plugin_inspector_says_files_are_not_dropped_there() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let id = app.web_catalog.catalog.plugins[0].catalog_id.clone();
    app.web_tab.inspector = Some(id);
    assert_told_once("inspector", app, |app, ctx| app.draw_web_inspector(ctx));
}

#[test]
fn the_library_dialog_says_files_are_not_dropped_there() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.sample_library_manager = Some(crate::ui::LibraryDialog::new_adding(PathBuf::from("/tmp")));
    assert_told_once("library dialog", app, |app, ctx| {
        app.draw_sample_library_manager_window(ctx)
    });
}

#[test]
fn the_note_of_a_misdrop_is_taken_once_and_the_line_is_the_agreed_one() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    ctx.data_mut(|d| {
        d.insert_temp(
            egui::Id::new("files_dropped_on_a_window_that_takes_none"),
            true,
        )
    });
    assert!(crate::ui::widgets::take_misdrop(&ctx));
    assert_eq!(
        crate::ui::widgets::NO_FILES_HERE,
        "Files can be dropped on the main window, a track's plugin window or a pad"
    );
    assert!(app.status.text().is_none());
    app.status.info(crate::ui::widgets::NO_FILES_HERE);
    assert_eq!(app.status.text(), Some(crate::ui::widgets::NO_FILES_HERE));
}
