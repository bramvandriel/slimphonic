//! The busy job slot through real app frames: the frame that queues a slow operation shows the
//! busy cursor and changes nothing, the next one runs it.

use crate::app_state::{AfterSave, BusyJob, SaveTier};
use crate::{InstrumentKind, SlimphonicApp};
use eframe::egui;
use std::path::PathBuf;

/// A temp folder removed when the test ends.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_busy_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One whole app frame (`eframe::App::ui`) on `ctx` for viewport `viewport`; `then` runs inside
/// it after the app's own pass, as a click's handler does.
fn frame_on(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    viewport: egui::ViewportId,
    then: impl FnOnce(&mut SlimphonicApp),
) -> egui::FullOutput {
    let mut host_frame = eframe::Frame::_new_kittest();
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        ..Default::default()
    };
    input.viewport_id = viewport;
    input.viewports.entry(viewport).or_default();
    let mut then = Some(then);
    crate::headless_frame::run_frame(ctx, input, |ui| {
        if viewport == egui::ViewportId::ROOT {
            eframe::App::ui(app, ui, &mut host_frame);
        }
        if let Some(then) = then.take() {
            then(app);
        }
    })
}

fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    then: impl FnOnce(&mut SlimphonicApp),
) -> egui::FullOutput {
    frame_on(app, ctx, egui::ViewportId::ROOT, then)
}

fn cursor(output: &egui::FullOutput) -> egui::CursorIcon {
    output.platform_output.cursor_icon
}

fn app_on(ctx: &egui::Context) -> SlimphonicApp {
    SlimphonicApp::new(ctx.clone(), None, None)
}

/// A saved project holding one track named `name`.
fn saved_project(dir: &Dir, name: &str) {
    let mut saver = SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = saver.add_empty_instrument_track();
    saver.tracks[idx].name = name.to_string();
    saver.save_project_as(dir.0.clone()).expect("saves");
    saver.remove_session_marker();
}

fn track_names(app: &SlimphonicApp) -> Vec<String> {
    app.tracks.iter().map(|t| t.name.clone()).collect()
}

#[test]
fn an_open_waits_one_frame_behind_the_busy_cursor() {
    crate::settings::with_temp_config_home(|| {
        let project = Dir::new("open");
        saved_project(&project, "Marker");
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        let queued = frame(&mut app, &ctx, |app| {
            app.request_open_project(project.0.clone())
        });
        assert_eq!(cursor(&queued), egui::CursorIcon::Wait);
        assert!(
            track_names(&app).is_empty(),
            "nothing opens in the frame that queued it"
        );
        let ran = frame(&mut app, &ctx, |_| {});
        assert_eq!(track_names(&app), ["Marker"]);
        assert_eq!(cursor(&ran), egui::CursorIcon::Default);
        let after = frame(&mut app, &ctx, |_| {});
        assert_eq!(cursor(&after), egui::CursorIcon::Default);
        app.remove_session_marker();
    });
}

#[test]
fn a_manual_save_waits_one_frame_behind_the_busy_cursor() {
    crate::settings::with_temp_config_home(|| {
        let project = Dir::new("save");
        saved_project(&project, "Marker");
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        app.open_project(project.0.clone()).expect("opens");
        let before = std::fs::read(project.0.join("project.json")).unwrap();
        app.add_empty_instrument_track();
        let queued = frame(&mut app, &ctx, |app| app.file_save());
        assert_eq!(cursor(&queued), egui::CursorIcon::Wait);
        assert_eq!(
            std::fs::read(project.0.join("project.json")).unwrap(),
            before,
            "nothing is written in the frame that queued the save"
        );
        let ran = frame(&mut app, &ctx, |_| {});
        assert_ne!(
            std::fs::read(project.0.join("project.json")).unwrap(),
            before
        );
        assert_eq!(cursor(&ran), egui::CursorIcon::Default);
        assert!(!app
            .status
            .text()
            .is_some_and(|t| t.starts_with("Save failed")));
        app.remove_session_marker();
    });
}

#[test]
fn a_revert_waits_one_frame_behind_the_busy_cursor() {
    crate::settings::with_temp_config_home(|| {
        let project = Dir::new("revert");
        saved_project(&project, "Marker");
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        app.open_project(project.0.clone()).expect("opens");
        app.add_empty_instrument_track();
        app.save_project(SaveTier::Manual).expect("saves");
        let version = app.list_versions().pop().expect("a version exists");
        let queued = frame(&mut app, &ctx, |app| {
            app.queue_busy_job(BusyJob::Revert(version))
        });
        assert_eq!(cursor(&queued), egui::CursorIcon::Wait);
        assert_eq!(app.tracks.len(), 2, "not reverted yet");
        frame(&mut app, &ctx, |_| {});
        assert_eq!(app.tracks.len(), 1, "the revert ran in the next frame");
        app.remove_session_marker();
    });
}

#[test]
fn a_sampler_load_waits_one_frame_behind_the_busy_cursor() {
    crate::settings::with_temp_config_home(|| {
        let wav =
            crate::app_samples::sample_clip_instance_tests::temp_wav("busy_load", 44100, 4410);
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        let idx = app.add_track(InstrumentKind::Sampler);
        let id = app.tracks[idx].id;
        let loaded = |app: &SlimphonicApp| match &app.tracks[idx].slot {
            crate::InstrumentSlot::Plugin(handle) => {
                crate::lock::LockIgnorePoison::lock_ignore_poison(&handle.sample_path).is_some()
            }
            _ => false,
        };
        let queued = frame(&mut app, &ctx, |app| {
            let path = wav.clone();
            app.run_busy(move |app, _| {
                if let Some(idx) = app.tracks.iter().position(|t| t.id == id) {
                    app.load_wav_as_sampler(idx, &path);
                }
            })
        });
        assert_eq!(cursor(&queued), egui::CursorIcon::Wait);
        assert!(!loaded(&app));
        frame(&mut app, &ctx, |_| {});
        assert!(loaded(&app), "{:?}", app.status.text());
        app.remove_session_marker();
        std::fs::remove_file(&wav).ok();
    });
}

#[test]
fn an_ordinary_autosave_shows_no_busy_cursor_and_writes_in_its_own_frame() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        // The first frame takes the blank session as the baseline the edit is measured from.
        frame(&mut app, &ctx, |_| {});
        app.add_empty_instrument_track();
        let out = frame(&mut app, &ctx, |app| {
            let pair = app.change_pair();
            app.ui_time = 1000.0;
            app.autosave_tick(pair);
            // Quiet for the autosave's wait: it writes.
            app.ui_time = 1010.0;
            app.autosave_tick(pair);
        });
        assert_eq!(cursor(&out), egui::CursorIcon::Default);
        assert!(
            app.save.home.dir().join("project.json").is_file(),
            "the autosave wrote at once"
        );
        app.remove_session_marker();
    });
}

#[test]
fn a_second_window_shows_the_busy_cursor_while_a_job_waits() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        frame(&mut app, &ctx, |app| {
            app.run_busy(|app, _| app.clean_up_reporting())
        });
        let other = egui::ViewportId::from_hash_of("a second window");
        let out = frame_on(&mut app, &ctx, other, |_| {});
        assert_eq!(cursor(&out), egui::CursorIcon::Wait);
        app.remove_session_marker();
    });
}

#[test]
fn two_queued_jobs_run_in_order() {
    crate::settings::with_temp_config_home(|| {
        let first = Dir::new("first");
        let second = Dir::new("second");
        saved_project(&first, "First");
        saved_project(&second, "Second");
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        frame(&mut app, &ctx, |app| {
            app.queue_busy_job(BusyJob::OpenProject(first.0.clone()));
            app.queue_busy_job(BusyJob::OpenProject(second.0.clone()));
        });
        frame(&mut app, &ctx, |_| {});
        assert_eq!(track_names(&app), ["Second"]);
        app.remove_session_marker();
    });
}

#[test]
fn save_then_quit_saves_and_closes_the_window_in_the_frame_after() {
    crate::settings::with_temp_config_home(|| {
        let project = Dir::new("quit");
        saved_project(&project, "Marker");
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        app.open_project(project.0.clone()).expect("opens");
        app.add_empty_instrument_track();
        frame(&mut app, &ctx, |app| {
            app.queue_busy_job(BusyJob::Save(AfterSave::Quit))
        });
        assert!(!app.save.quit_allowed);
        let ran = frame(&mut app, &ctx, |_| {});
        assert!(app.save.quit_allowed);
        assert!(ran.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close));
        let saved = crate::project::read(&project.0).expect("reads");
        assert_eq!(saved.tracks.len(), 2, "the save came first");
    });
}

#[test]
fn save_then_open_saves_this_project_and_opens_the_other() {
    crate::settings::with_temp_config_home(|| {
        let current = Dir::new("current");
        let other = Dir::new("other");
        saved_project(&current, "Current");
        saved_project(&other, "Other");
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        app.open_project(current.0.clone()).expect("opens");
        app.add_empty_instrument_track();
        frame(&mut app, &ctx, |app| {
            app.queue_busy_job(BusyJob::Save(AfterSave::Open(other.0.clone())))
        });
        frame(&mut app, &ctx, |_| {});
        assert_eq!(track_names(&app), ["Other"]);
        let saved = crate::project::read(&current.0).expect("reads");
        assert_eq!(saved.tracks.len(), 2, "the open project was saved first");
        app.remove_session_marker();
    });
}

fn synth() -> (crate::plugin_source::PluginSource, String) {
    (
        crate::plugin_source::PluginSource::clap(
            &crate::bundled_triadic_synth_path(),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
        ),
        "Synth".to_string(),
    )
}

#[test]
fn an_instrument_double_click_loads_one_frame_later_as_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        let steps = app.undo.undo_stack.len();
        let (source, name) = synth();
        let queued = frame(&mut app, &ctx, |app| {
            app.add_track_with_plugin_busy(source, name)
        });
        assert_eq!(cursor(&queued), egui::CursorIcon::Wait);
        assert!(app.tracks.is_empty(), "nothing loads in the click's frame");
        frame(&mut app, &ctx, |_| {});
        assert_eq!(app.tracks.len(), 1);
        assert!(
            app.tracks[0].slot.handle().is_some(),
            "{:?}",
            app.status.text()
        );
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        app.undo();
        assert!(app.tracks.is_empty(), "one undo removes it");
        app.remove_session_marker();
    });
}

#[test]
fn an_effect_added_behind_the_cursor_opens_its_editor_after_the_load() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        let idx = app.add_empty_instrument_track();
        let chain_id =
            crate::EffectChainId::track(app.tracks[idx].id, crate::effects::EffectRole::Audio);
        let path = crate::plugin_library::bundled_clap("slimphonic_reverb", "reverb.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("scans")
            .remove(0);
        let plugin = crate::AnyPluginInfo::from_arc(std::sync::Arc::new(info));
        let steps = app.undo.undo_stack.len();
        let queued = frame(&mut app, &ctx, |app| {
            app.run_busy(move |app, _| {
                let chain = app.effect_chain(chain_id).expect("the chain");
                let id = app.add_effect_to_chain_at(&chain, &plugin, Some(0));
                app.open_editor(crate::editor_window::EditorWindow::Effect(
                    id.expect("loads"),
                ));
            })
        });
        assert_eq!(cursor(&queued), egui::CursorIcon::Wait);
        assert_eq!(
            app.undo.undo_stack.len(),
            steps,
            "no checkpoint before the job"
        );
        // Not a drawn frame: the opened editor window is the headless harness's problem.
        app.run_busy_jobs(&ctx);
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        let slots = app.effect_chain(chain_id).map(|c| c.snapshot()).unwrap();
        assert_eq!(slots.len(), 1);
        assert!(slots[0]
            .show_editor
            .load(std::sync::atomic::Ordering::Relaxed));
        app.remove_session_marker();
    });
}

#[test]
fn an_instrument_dropped_on_a_track_lands_on_it_one_frame_later() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        let idx = app.add_empty_instrument_track();
        let id = app.tracks[idx].id;
        let (source, name) = synth();
        let queued = frame(&mut app, &ctx, |app| {
            app.change_instrument_busy(id, source, name)
        });
        assert_eq!(cursor(&queued), egui::CursorIcon::Wait);
        assert!(app.tracks[idx].slot.handle().is_none());
        frame(&mut app, &ctx, |_| {});
        assert!(
            app.tracks[idx].slot.handle().is_some(),
            "{:?}",
            app.status.text()
        );
        app.remove_session_marker();
    });
}

#[test]
fn a_track_deleted_before_its_instrument_job_runs_leaves_everything_alone() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = app_on(&ctx);
        let idx = app.add_empty_instrument_track();
        let id = app.tracks[idx].id;
        let (source, name) = synth();
        frame(&mut app, &ctx, |app| {
            app.change_instrument_busy(id, source, name)
        });
        app.tracks.clear();
        let steps = app.undo.undo_stack.len();
        frame(&mut app, &ctx, |_| {});
        assert!(app.tracks.is_empty());
        assert_eq!(app.undo.undo_stack.len(), steps, "no undo step");
        app.remove_session_marker();
    });
}
