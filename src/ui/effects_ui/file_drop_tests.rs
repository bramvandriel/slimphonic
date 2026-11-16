//! Test-only: files dropped from the file manager on a plugin's window, through real frames:
//! handed to the plugin through `clap.preset-load` (instrument, audio effect, MIDI effect),
//! never decoded as audio unless the instrument takes samples, one window-undo step per load;
//! a kit file on the Drum Kit's window imports the kit.

use super::effect_window_tests::wrapper_one_bar::{
    draw_effects, draw_instruments, effect_app_with, instrument_app_with, midi_effect_app_with,
    run_frames,
};
use super::*;
use crate::app_state::Severity;
use crate::clap_host::fake_plugin::FakeState;
use std::path::{Path, PathBuf};

/// The fake plugin with a state; with `clap.preset-load` when `loads_files`, taking `.fxp`.
fn fake(loads_files: bool) -> Arc<FakeState> {
    let state = Arc::new(FakeState::default());
    let mut answers = state.answers.lock_ignore_poison();
    answers.push(c"clap.state");
    if loads_files {
        answers.push(c"clap.preset-load/2");
        *state.preset_extension.lock_ignore_poison() = Some("fxp");
    }
    drop(answers);
    state
}

/// A frame whose input drops `files` from the file manager.
fn drop_event(files: &[&Path]) -> egui::RawInput {
    egui::RawInput {
        time: Some(1.0),
        dropped_files: files
            .iter()
            .map(|p| egui::DroppedFile {
                path: Some(p.to_path_buf()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

/// Drops `files` on the open windows `draw` draws, then runs a quiet frame (the window's
/// undo commits its gesture once the pointer is up).
fn drop_on(
    ctx: &egui::Context,
    app: &mut SlimphonicApp,
    files: &[&Path],
    draw: fn(&mut SlimphonicApp, &egui::Context),
) {
    crate::headless_frame::run_frame(ctx, drop_event(files), |ui| draw(app, &ui.ctx().clone()));
    run_frames(ctx, app, &[vec![]], draw);
}

fn notice(app: &SlimphonicApp) -> (Severity, String) {
    let notice = app.status.notice().expect("a Status line");
    (notice.severity, notice.text.clone())
}

fn window_ctx() -> egui::Context {
    let ctx = crate::fonts::context();
    crate::headless_frame::draw_viewports_in_the_frame(&ctx);
    ctx
}

fn instrument_name(app: &SlimphonicApp) -> String {
    match &app.tracks[0].slot {
        InstrumentSlot::Plugin(handle) => handle.display_name.clone(),
        _ => "no plugin".to_string(),
    }
}

/// Bram's case: an `.sfz` on a third-party instrument without `clap.preset-load`. It never
/// reaches the audio decoder (no "Failed to load" error), the instrument stays, and the line
/// names the kind with its extensions.
#[test]
fn an_sfz_dropped_on_a_third_party_instrument_is_never_decoded_as_audio() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let state = fake(false);
        let mut app = instrument_app_with(state.clone(), crate::WrapperTab::Generic);
        drop_on(
            &ctx,
            &mut app,
            &[Path::new("/samples/UprightPianoKW-20220221.sfz")],
            draw_instruments,
        );
        let (severity, text) = notice(&app);
        assert_eq!(severity, Severity::Warn, "{text}");
        assert!(
            text.starts_with(
                "Fake did not take UprightPianoKW-20220221.sfz, a kit file (.sfz, .idf). \
                 Its window cannot receive files dropped from the file manager"
            ),
            "{text}"
        );
        assert_eq!(instrument_name(&app), "Fake");
        assert_eq!(
            state.state_loads.load(Ordering::Relaxed),
            0,
            "no sample sent"
        );
    });
}

/// A file the plugin accepts goes through `from_location` with the FILE kind, the absolute
/// path and no load key; it is one step of the window's undo, which puts back the plugin's
/// state from before the drop.
#[test]
fn a_file_the_instrument_accepts_loads_through_preset_load_as_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let state = fake(true);
        let mut app = instrument_app_with(state.clone(), crate::WrapperTab::Generic);
        let pushed = app.tracks[0].view.param_undo.pushed();
        drop_on(
            &ctx,
            &mut app,
            &[Path::new("/presets/Bright.fxp")],
            draw_instruments,
        );
        assert_eq!(
            *state.preset_calls.lock_ignore_poison(),
            [(
                clap_abi::CLAP_PRESET_DISCOVERY_LOCATION_FILE,
                "/presets/Bright.fxp".to_string(),
                true
            )]
        );
        assert_eq!(state.preset.load(Ordering::Relaxed), 7);
        assert_eq!(
            notice(&app),
            (Severity::Info, "Loaded Bright.fxp into Fake.".to_string())
        );
        let track = &mut app.tracks[0];
        assert_eq!(track.view.param_undo.pushed(), pushed + 1, "one undo step");
        let controls = track.slot.handle().unwrap().controls.clone();
        let host = InstrumentPresetHost::new(&track.track, None, &ctx);
        assert!(track.view.param_undo.undo(&controls, Some(&host)));
        assert_eq!(state.preset.load(Ordering::Relaxed), 0, "the state before");
    });
}

/// A refusal without a word, and one through the host's `on_error`: the line carries the
/// plugin's message when it gives one, and nothing else changes.
#[test]
fn a_refused_file_says_so_in_the_plugin_s_words_and_changes_nothing() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let state = fake(true);
        let mut app = instrument_app_with(state.clone(), crate::WrapperTab::Generic);
        let pushed = app.tracks[0].view.param_undo.pushed();
        drop_on(
            &ctx,
            &mut app,
            &[Path::new("/presets/notes.txt")],
            draw_instruments,
        );
        assert_eq!(
            notice(&app),
            (Severity::Warn, "Fake did not load notes.txt.".to_string())
        );
        *state.preset_error.lock_ignore_poison() = Some(c"unknown opcode <foo> at line 3");
        drop_on(
            &ctx,
            &mut app,
            &[Path::new("/kits/Piano.sfz")],
            draw_instruments,
        );
        assert_eq!(
            notice(&app),
            (
                Severity::Warn,
                "Fake did not load Piano.sfz: unknown opcode <foo> at line 3".to_string()
            )
        );
        assert_eq!(state.preset.load(Ordering::Relaxed), 0);
        assert_eq!(
            app.tracks[0].view.param_undo.pushed(),
            pushed,
            "no undo step"
        );
        assert_eq!(instrument_name(&app), "Fake");
    });
}

/// Audio on a third-party instrument is offered to the plugin first, then the "did not take"
/// line: it neither replaces the instrument nor loads a Sampler, nor sends the plugin PCM.
#[test]
fn audio_dropped_on_a_third_party_instrument_is_offered_to_it_and_loads_no_sampler() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let state = fake(true);
        let mut app = instrument_app_with(state.clone(), crate::WrapperTab::Generic);
        let wav = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test_fixtures/tone.wav");
        drop_on(&ctx, &mut app, &[&wav], draw_instruments);
        assert_eq!(state.preset_calls.lock_ignore_poison().len(), 1, "offered");
        let (severity, text) = notice(&app);
        assert_eq!(severity, Severity::Warn);
        assert_eq!(text, "Fake did not load tone.wav.");
        assert_eq!(instrument_name(&app), "Fake");
        assert_eq!(state.state_loads.load(Ordering::Relaxed), 0, "no PCM state");
        let state = fake(false);
        let mut app = instrument_app_with(state.clone(), crate::WrapperTab::Generic);
        drop_on(&ctx, &mut app, &[&wav], draw_instruments);
        let (_, text) = notice(&app);
        assert!(
            text.starts_with("Fake did not take tone.wav, an audio file (.wav, "),
            "{text}"
        );
        assert_eq!(instrument_name(&app), "Fake");
    });
}

/// An audio effect's and a MIDI effect's windows take a file the same way: loaded through
/// `clap.preset-load` as one step of the window's undo, which its state access puts back; a
/// plugin without the extension gives the "did not take" line.
#[test]
fn an_effect_window_hands_a_dropped_file_to_its_plugin_with_undo() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        for midi in [false, true] {
            let state = fake(true);
            let mut app = if midi {
                midi_effect_app_with(state.clone())
            } else {
                effect_app_with(state.clone(), crate::WrapperTab::Generic)
            };
            let slot = open_effect(&app);
            drop_on(
                &ctx,
                &mut app,
                &[Path::new("/presets/Wide.fxp")],
                draw_effects,
            );
            assert_eq!(
                state.preset.load(Ordering::Relaxed),
                7,
                "MIDI effect: {midi}"
            );
            assert_eq!(
                notice(&app),
                (Severity::Info, "Loaded Wide.fxp into Fake.".to_string())
            );
            let mut undo = slot.param_undo.lock_ignore_poison();
            assert!(undo.undo(&slot.controls, Some(&EffectStateAccess(&slot))));
            assert_eq!(
                state.preset.load(Ordering::Relaxed),
                0,
                "MIDI effect: {midi}"
            );
        }
        let mut app = effect_app_with(fake(false), crate::WrapperTab::Generic);
        drop_on(
            &ctx,
            &mut app,
            &[Path::new("/kits/Piano.sfz")],
            draw_effects,
        );
        let (severity, text) = notice(&app);
        assert_eq!(severity, Severity::Warn);
        assert!(
            text.starts_with("Fake did not take Piano.sfz, a kit file (.sfz, .idf)."),
            "{text}"
        );
    });
}

/// The one effect slot whose editor is open, on any track's chain.
fn open_effect(app: &SlimphonicApp) -> Arc<effects::EffectSlot> {
    app.tracks
        .iter()
        .flat_map(|t| t.track.effect_chains())
        .flat_map(|chain| chain.snapshot())
        .find(|slot| slot.show_editor.load(Ordering::Relaxed))
        .expect("an open effect window")
}

/// Several files at once: each in order by the same rule, one notice naming every one.
#[test]
fn several_files_dropped_at_once_are_each_handled_in_order() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let state = fake(true);
        let mut app = instrument_app_with(state.clone(), crate::WrapperTab::Generic);
        drop_on(
            &ctx,
            &mut app,
            &[
                Path::new("/presets/A.fxp"),
                Path::new("/kits/B.sfz"),
                Path::new("/presets/C.fxp"),
            ],
            draw_instruments,
        );
        let calls: Vec<String> = state
            .preset_calls
            .lock_ignore_poison()
            .iter()
            .map(|(_, path, _)| path.clone())
            .collect();
        assert_eq!(calls, ["/presets/A.fxp", "/kits/B.sfz", "/presets/C.fxp"]);
        assert_eq!(
            notice(&app),
            (
                Severity::Warn,
                "Loaded A.fxp into Fake. Fake did not load B.sfz. Loaded C.fxp into Fake."
                    .to_string()
            )
        );
    });
}

/// A folder of the test's own, removed when it ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_file_drop_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A kit file dropped on the Drum Kit's window imports the kit as Browse for a Drum Kit does
/// (the real plugin), instead of loading onto a pad as a sample.
#[test]
fn a_kit_file_dropped_on_the_drum_kit_imports_the_kit() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let dir = TempDir::new("drum_kit");
        let tone: Vec<f32> = (0..480).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        wav_writer::write_wav_f32(&dir.0.join("k.wav"), 1, 48_000, &tone).unwrap();
        std::fs::write(
            dir.0.join("Kit.sfz"),
            "<region> group_label=Thud sample=k.wav key=40\n",
        )
        .unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track_with_clap_plugin(
            &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
            crate::BUNDLED_DRUMKIT_ID,
            "Kit",
        );
        app.tracks[idx].view.show_editor = true;
        run_frames(&ctx, &mut app, &[vec![]], draw_instruments);
        drop_on(&ctx, &mut app, &[&dir.0.join("Kit.sfz")], draw_instruments);
        let names = app.tracks[idx].track.note_names_cached();
        assert_eq!(
            names
                .iter()
                .map(|e| (e.key, e.name.as_str()))
                .collect::<Vec<_>>(),
            [(40, "Thud")]
        );
    });
}
