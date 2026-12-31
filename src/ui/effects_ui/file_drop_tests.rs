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
use crate::clap_host::fake_plugin::{FakeDiscovery, FakeState, FAKE_PRESET, OTHER_PRESET};
use std::path::{Path, PathBuf};
use test_tmp::TestDir;

/// The fake plugin with a state; with `clap.preset-load` when `loads_files`, taking `.fxp`, and
/// a preset-discovery factory declaring `fxp` (`fake_without_factory` has none).
fn fake(loads_files: bool) -> Arc<FakeState> {
    let state = Arc::new(FakeState::default());
    let mut answers = state.answers.lock_ignore_poison();
    answers.push(c"clap.state");
    if loads_files {
        answers.push(c"clap.preset-load/2");
        *state.preset_extension.lock_ignore_poison() = Some("fxp");
        *state.discovery.lock_ignore_poison() = Some(FakeDiscovery {
            types: vec![(Some("Fake preset".to_string()), Some("fxp".to_string()))],
        });
    }
    drop(answers);
    state
}

/// `fake(true)` without the preset-discovery factory: it loads files but does not say which.
fn fake_without_factory() -> Arc<FakeState> {
    let state = fake(true);
    *state.discovery.lock_ignore_poison() = None;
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
                "Fake did not take UprightPianoKW-20220221.sfz, a kit file (.sfz, .idf): \
                 it has no way to load a dropped file"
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
        let dir = TestDir::new("accepts");
        let bright = dir.file("Bright.fxp", FAKE_PRESET);
        drop_on(&ctx, &mut app, &[&bright], draw_instruments);
        assert_eq!(
            *state.preset_calls.lock_ignore_poison(),
            [(
                clap_abi::CLAP_PRESET_DISCOVERY_LOCATION_FILE,
                bright.to_string_lossy().into_owned(),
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
        let host = InstrumentPresetHost::new(&track.track, None, None);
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
        let dir = TestDir::new("refused");
        let bad = dir.file("Bad.fxp", FAKE_PRESET);
        // The provider names the file, the plugin itself declines it.
        *state.preset_extension.lock_ignore_poison() = Some("zzz");
        drop_on(&ctx, &mut app, &[&bad], draw_instruments);
        assert_eq!(
            notice(&app),
            (Severity::Warn, "Fake did not load Bad.fxp.".to_string())
        );
        *state.preset_error.lock_ignore_poison() = Some(c"unknown opcode <foo> at line 3");
        drop_on(&ctx, &mut app, &[&bad], draw_instruments);
        assert_eq!(
            notice(&app),
            (
                Severity::Warn,
                "Fake did not load Bad.fxp: unknown opcode <foo> at line 3".to_string()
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

/// A file of a kind the plugin does not open is never offered to it: its `from_location` is
/// not called, and the line says what the plugin does open. An `.fxp` that is for another
/// plugin is refused too; a plugin without a factory is not offered anything.
#[test]
fn a_file_the_plugin_does_not_open_is_not_offered_to_it() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let dir = TestDir::new("not_offered");
        let state = fake(true);
        let mut app = instrument_app_with(state.clone(), crate::WrapperTab::Generic);
        let pushed = app.tracks[0].view.param_undo.pushed();
        let sfz = dir.file("Kit.sfz", FAKE_PRESET);
        drop_on(&ctx, &mut app, &[&sfz], draw_instruments);
        assert_eq!(
            notice(&app),
            (
                Severity::Warn,
                "Kit.sfz was not offered to Fake: it lists only .fxp files.".to_string()
            )
        );
        let theirs = dir.file("Theirs.fxp", OTHER_PRESET);
        drop_on(&ctx, &mut app, &[&theirs], draw_instruments);
        assert_eq!(
            notice(&app),
            (
                Severity::Warn,
                "Theirs.fxp was not offered to Fake: it holds no preset for this plugin."
                    .to_string()
            )
        );
        assert!(state.preset_calls.lock_ignore_poison().is_empty());
        assert_eq!(
            app.tracks[0].view.param_undo.pushed(),
            pushed,
            "no undo step"
        );

        let state = fake_without_factory();
        let mut app = instrument_app_with(state.clone(), crate::WrapperTab::Generic);
        let mine = dir.file("Mine.fxp", FAKE_PRESET);
        drop_on(&ctx, &mut app, &[&mine], draw_instruments);
        assert_eq!(
            notice(&app),
            (
                Severity::Warn,
                "Mine.fxp was not offered to Fake: it does not say which files it opens; use its own \
                 browser."
                    .to_string()
            )
        );
        assert!(state.preset_calls.lock_ignore_poison().is_empty());
    });
}

/// Audio on a third-party instrument is not one of the plugin's files, so it gets the "did not
/// take" line: it neither replaces the instrument nor loads a Sampler, nor sends the plugin PCM.
#[test]
fn audio_dropped_on_a_third_party_instrument_loads_no_sampler() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let state = fake(true);
        let mut app = instrument_app_with(state.clone(), crate::WrapperTab::Generic);
        let wav = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test_fixtures/tone.wav");
        drop_on(&ctx, &mut app, &[&wav], draw_instruments);
        assert!(
            state.preset_calls.lock_ignore_poison().is_empty(),
            "not offered"
        );
        let (severity, text) = notice(&app);
        assert_eq!(severity, Severity::Warn);
        assert_eq!(
            text,
            "tone.wav was not offered to Fake: it lists only .fxp files."
        );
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
            let dir = TestDir::new("effect");
            let wide = dir.file("Wide.fxp", FAKE_PRESET);
            drop_on(&ctx, &mut app, &[&wide], draw_effects);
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
            text.starts_with("Fake did not take Piano.sfz, a kit file (.sfz, .idf):"),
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
        let dir = TestDir::new("several");
        let (a, b, c) = (
            dir.file("A.fxp", FAKE_PRESET),
            dir.file("B.sfz", FAKE_PRESET),
            dir.file("C.fxp", FAKE_PRESET),
        );
        drop_on(&ctx, &mut app, &[&a, &b, &c], draw_instruments);
        let calls: Vec<String> = state
            .preset_calls
            .lock_ignore_poison()
            .iter()
            .map(|(_, path, _)| path.clone())
            .collect();
        assert_eq!(
            calls,
            [a.to_string_lossy(), c.to_string_lossy()],
            "the .sfz is not offered"
        );
        assert_eq!(
            notice(&app),
            (
                Severity::Warn,
                "Loaded A.fxp into Fake. B.sfz was not offered to Fake: it lists only .fxp files. \
                 Loaded C.fxp into Fake."
                    .to_string()
            )
        );
    });
}

/// A `.vstpreset` dropped on a VST3 effect's window loads into it when it names the plugin's
/// class (any case), as one step of the window's undo, which puts the state from before the
/// drop back; one for another class is not offered and changes nothing.
#[test]
fn a_vstpreset_dropped_on_a_vst3_effect_loads_with_one_undo_step() {
    use crate::vst3_host::fake_plugin::{fake_effect_with_view, COMPONENT_CID};
    use crate::vst3_host::preset_file_tests::vstpreset;
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let (processor, controls, log) = fake_effect_with_view((200, 100));
        let source = crate::plugin_source::PluginSource::Vst3 {
            so_path: "/nowhere/fake.vst3".into(),
            class_id: COMPONENT_CID,
        };
        let slot = effects::EffectSlot::new("Fake".to_string(), source, controls, processor, None);
        let mut app = SlimphonicApp::for_test();
        let bus = app.add_track(crate::InstrumentKind::Bus);
        app.tracks[bus]
            .track
            .effects
            .edit(|chain| chain.push(slot.clone()));
        slot.show_editor.store(true, Ordering::Relaxed);
        *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
        // A state of the plugin's own to go back to.
        let first =
            crate::plugin_source::SavedPluginState::Vst3(crate::vst3_host::Vst3SavedState {
                component: vec![5, 6],
                controller: None,
            });
        assert_eq!(
            slot.with_native_gui_mut(|g| g.load_state(&first)),
            Some(true)
        );

        let dir = TestDir::new("vstpreset");
        let class = crate::plugin_key::vst3_class_id_hex(&COMPONENT_CID);
        let mine = dir.file(
            "Mine.vstpreset",
            vstpreset(&class, &[(b"Comp", &[51, 204])]),
        );
        let theirs = dir.file(
            "Theirs.vstpreset",
            vstpreset(&"AB".repeat(16), &[(b"Comp", &[1])]),
        );

        drop_on(&ctx, &mut app, &[&mine], draw_effects);
        assert_eq!(
            notice(&app),
            (
                Severity::Info,
                "Loaded Mine.vstpreset into Fake.".to_string()
            )
        );
        assert_eq!(log.component_state(), [51, 204]);

        drop_on(&ctx, &mut app, &[&theirs], draw_effects);
        assert_eq!(
            notice(&app),
            (
                Severity::Warn,
                "Theirs.vstpreset was not offered to Fake: it is a preset for another plugin."
                    .to_string()
            )
        );
        assert_eq!(
            log.component_state(),
            [51, 204],
            "the refused file changed nothing"
        );
        let mut undo = slot.param_undo.lock_ignore_poison();
        assert_eq!(undo.pushed(), 1, "one undo step, for the load alone");
        assert!(undo.undo(&slot.controls, Some(&EffectStateAccess(&slot))));
        assert_eq!(log.component_state(), [5, 6], "the state before the drop");
    });
}

/// Every text drawn this frame, windows included (a headless viewport draws in the root's pass).
fn drawn_texts(out: &egui::FullOutput) -> Vec<String> {
    let mut texts = Vec::new();
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                texts.push(t.galley.text().to_string());
            }
        });
    }
    texts
}

fn load_preset_file_label() -> String {
    format!("Load preset file{}", crate::ui::icons::ELLIPSIS)
}

/// "Load preset file..." is on the Generic tab of a third-party plugin that loads files, and
/// of no other: not a plugin that loads none, not one of ours.
#[test]
fn the_generic_tab_offers_load_preset_file_only_to_a_third_party_plugin_that_loads_files() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let label = load_preset_file_label();
        for (loads, offered) in [(true, true), (false, false)] {
            let mut app = instrument_app_with(fake(loads), crate::WrapperTab::Generic);
            let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_instruments);
            assert_eq!(
                drawn_texts(&out).contains(&label),
                offered,
                "instrument {loads}"
            );
            let mut app = effect_app_with(fake(loads), crate::WrapperTab::Generic);
            let out = run_frames(&ctx, &mut app, &[vec![], vec![]], draw_effects);
            assert_eq!(
                drawn_texts(&out).contains(&label),
                offered,
                "effect {loads}"
            );
        }
        let bundled = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let source = crate::plugin_source::PluginSource::clap(&bundled, crate::BUNDLED_DRUMKIT_ID);
        assert!(
            !crate::app_tracks::file_loading_row_of(&source, true),
            "ours have a bar"
        );
        let third_party = crate::plugin_source::PluginSource::clap(
            Path::new("/nowhere/fake.clap"),
            "com.example.fake",
        );
        assert!(crate::app_tracks::file_loading_row_of(&third_party, true));
        assert!(!crate::app_tracks::file_loading_row_of(&third_party, false));
    });
}

/// A file chosen through "Load preset file..." (its outcome driven directly: no dialog opens)
/// is handed to the plugin the way a dropped one is: the same check, line and one undo step,
/// for an instrument's window and an effect's.
#[test]
fn a_file_chosen_in_load_preset_file_loads_through_the_drop_path_with_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let dir = TestDir::new("chosen");
        let bright = dir.file("Bright.fxp", FAKE_PRESET);
        let kit = dir.file("Kit.sfz", FAKE_PRESET);
        let chosen = |file: &Path| WrapperBarOutcome {
            head_actions: GenericHeadActions {
                preset_file: Some(file.to_path_buf()),
                ..Default::default()
            },
            ..Default::default()
        };

        let state = fake(true);
        let mut app = instrument_app_with(state.clone(), crate::WrapperTab::Generic);
        // The window's first frame binds its undo to the plugin's controls.
        run_frames(&ctx, &mut app, &[vec![]], draw_instruments);
        let target = WindowTarget::Instrument(app.tracks[0].id);
        let pushed = app.tracks[0].view.param_undo.pushed();
        app.apply_wrapper_bar(&ctx, &target, chosen(&bright));
        run_frames(&ctx, &mut app, &[vec![]], draw_instruments);
        assert_eq!(
            notice(&app),
            (Severity::Info, "Loaded Bright.fxp into Fake.".to_string())
        );
        assert_eq!(state.preset.load(Ordering::Relaxed), 7);
        app.apply_wrapper_bar(&ctx, &target, chosen(&kit));
        assert_eq!(
            notice(&app),
            (
                Severity::Warn,
                "Kit.sfz was not offered to Fake: it lists only .fxp files.".to_string()
            )
        );
        assert_eq!(state.preset.load(Ordering::Relaxed), 7, "not offered");
        let track = &mut app.tracks[0];
        assert_eq!(track.view.param_undo.pushed(), pushed + 1, "one undo step");
        let controls = track.slot.handle().unwrap().controls.clone();
        let host = InstrumentPresetHost::new(&track.track, None, None);
        assert!(track.view.param_undo.undo(&controls, Some(&host)));
        assert_eq!(state.preset.load(Ordering::Relaxed), 0, "the state before");

        let state = fake(true);
        let mut app = effect_app_with(state.clone(), crate::WrapperTab::Generic);
        run_frames(&ctx, &mut app, &[vec![]], draw_effects);
        let slot = open_effect(&app);
        let bus = app
            .tracks
            .iter()
            .find(|t| !t.track.effects.snapshot().is_empty());
        let chain = crate::EffectChainId::Track(bus.expect("the bus").id);
        let target = WindowTarget::Effect(chain, slot.clone());
        app.apply_wrapper_bar(&ctx, &target, chosen(&bright));
        run_frames(&ctx, &mut app, &[vec![]], draw_effects);
        assert_eq!(state.preset.load(Ordering::Relaxed), 7);
        let mut undo = slot.param_undo.lock_ignore_poison();
        assert_eq!(undo.pushed(), 1, "one undo step");
        assert!(undo.undo(&slot.controls, Some(&EffectStateAccess(&slot))));
        assert_eq!(state.preset.load(Ordering::Relaxed), 0);
    });
}

/// A `.mid` in `dir` with two notes.
fn midi_in(dir: &TestDir, name: &str) -> PathBuf {
    let note = |note, start_beat| crate::midi_file::SmfNote {
        note,
        start_beat,
        length_beats: 1.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Vec::new(),
    };
    let path = dir.join(name);
    crate::midi_file::write_smf(&path, &[note(60, 0.0), note(64, 1.0)], None).expect("writes");
    path
}

/// A `.mid` on an instrument's window is a clip on that track at the playhead, one undo step,
/// whatever the plugin; an effect's window refuses it in the honest line.
#[test]
fn a_midi_file_on_an_instrument_window_makes_a_clip_at_the_playhead() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let dir = TestDir::new("midi_clip");
        let mid = midi_in(&dir, "Riff.mid");
        let mut app = instrument_app_with(fake(true), crate::WrapperTab::Generic);
        app.playhead_beats = 4.0;
        let steps = app.undo_mark();
        drop_on(&ctx, &mut app, &[&mid], draw_instruments);
        assert_eq!(app.tracks[0].midi_instances.len(), 1);
        assert_eq!(app.tracks[0].midi_instances[0].start_beat, 4.0);
        assert!(app.made_step_since(steps));
        app.undo();
        assert!(
            app.tracks[0].midi_instances.is_empty(),
            "one undo takes it away"
        );
        assert!(app.midi_library.is_empty());
    });
}

#[test]
fn a_midi_file_on_an_effect_window_is_refused_and_changes_nothing() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let dir = TestDir::new("midi_effect");
        let mid = midi_in(&dir, "Riff.mid");
        let mut app = effect_app_with(fake(false), crate::WrapperTab::Generic);
        let steps = app.undo_mark();
        drop_on(&ctx, &mut app, &[&mid], draw_effects);
        let (severity, text) = notice(&app);
        assert_eq!(severity, Severity::Warn, "{text}");
        assert!(
            text.starts_with(
                "Fake did not take Riff.mid, a MIDI file (.mid, .midi): it has no way"
            ),
            "{text}"
        );
        assert!(!app.made_step_since(steps));
        assert!(app.midi_library.is_empty());
    });
}

/// A Triadic Synth preset dropped on the Triadic Synth's window loads as picking it in the
/// preset bar does: its name shows in the bar, and the window's undo has one step for it.
#[test]
fn a_triadic_preset_dropped_on_the_triadic_synth_loads_through_the_preset_bar() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track_with_clap_plugin(
            &crate::plugin_library::bundled_clap("slimphonic_triadic_synth", "triadic_synth.clap"),
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            "Synth",
        );
        app.tracks[idx].view.show_editor = true;
        app.tracks[idx].view.wrapper_tab = Some(crate::WrapperTab::Native);
        run_frames(&ctx, &mut app, &[vec![], vec![]], draw_instruments);
        let handle = app.tracks[idx].slot.handle().unwrap().clone();
        let name = || handle.bar.lock_ignore_poison().name();
        assert_eq!(name(), "");

        let dir = TestDir::new("our_preset");
        let dropped = crate::presets::triadic_test_preset(&dir, "Dropped Pad");
        let controls = app.tracks[idx].slot.handle().unwrap().controls.clone();
        let values = |controls: &[effects::EffectControl]| {
            controls.iter().map(|c| c.value.get()).collect::<Vec<_>>()
        };
        let before = values(&controls);
        let pushed = app.tracks[idx].view.param_undo.pushed();
        drop_on(&ctx, &mut app, &[&dropped], draw_instruments);
        assert_eq!(name(), "Dropped Pad", "the bar shows it");
        assert_ne!(values(&controls), before, "the preset's values are in");
        assert_eq!(
            app.tracks[idx].view.param_undo.pushed(),
            pushed + 1,
            "one undo step"
        );
        assert!(app.tracks[idx].view.pending_preset_drops.is_empty());
        let track = &mut app.tracks[idx];
        let host = InstrumentPresetHost::new(&track.track, None, Some(&handle));
        assert!(track.view.param_undo.undo(&controls, Some(&host)));
        assert_eq!(values(&controls), before, "one undo restores the values");
        assert_eq!(name(), "", "and the bar's name");

        // Another plugin's preset is named, not tried.
        let drum = dir.file("Boom.drumkit", b"{}");
        drop_on(&ctx, &mut app, &[&drum], draw_instruments);
        let (severity, text) = notice(&app);
        assert_eq!(severity, Severity::Warn);
        assert!(
            text.ends_with("was not offered to Synth: it is a preset for Drum Kit."),
            "{text}"
        );
    });
}

/// A preset of one of our plugins on the Sampler is refused with the plugin it belongs to,
/// while an audio file there is still its sample.
#[test]
fn a_triadic_preset_on_the_sampler_is_refused_and_audio_is_still_its_sample() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        app.tracks[idx].view.show_editor = true;
        run_frames(&ctx, &mut app, &[vec![]], draw_instruments);
        let dir = TestDir::new("sampler");
        let preset = dir.file("Lead.triadic", b"{}");
        drop_on(&ctx, &mut app, &[&preset], draw_instruments);
        let (severity, text) = notice(&app);
        assert_eq!(severity, Severity::Warn);
        assert!(
            text.ends_with("was not offered to Sampler: it is a preset for Triadic Synth."),
            "{text}"
        );

        let tone: Vec<f32> = (0..480).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let wav = dir.join("tone.wav");
        wav_writer::write_wav_f32(&wav, 1, 48_000, &tone).unwrap();
        drop_on(&ctx, &mut app, &[&wav], draw_instruments);
        let handle = app.tracks[idx].slot.handle().unwrap();
        assert_eq!(
            handle.sample_path.lock().unwrap().as_deref(),
            Some(wav.as_path()),
            "the sample is loaded"
        );
    });
}

/// A kit file dropped on the Drum Kit's window imports the kit as a pick in the preset picker does
/// (the real plugin), instead of loading onto a pad as a sample.
#[test]
fn a_kit_file_dropped_on_the_drum_kit_imports_the_kit() {
    crate::settings::with_temp_config_home(|| {
        let ctx = window_ctx();
        let dir = TestDir::new("drum_kit");
        let tone: Vec<f32> = (0..480).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        wav_writer::write_wav_f32(&dir.join("k.wav"), 1, 48_000, &tone).unwrap();
        std::fs::write(
            dir.join("Kit.sfz"),
            "<region> group_label=Thud sample=k.wav key=40\n",
        )
        .unwrap();
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track_with_clap_plugin(
            &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
            crate::BUNDLED_DRUMKIT_ID,
            "Kit",
        );
        app.tracks[idx].view.show_editor = true;
        run_frames(&ctx, &mut app, &[vec![]], draw_instruments);
        // Alone, then with a sample, which must not overwrite a pad of the kit.
        for files in [vec!["Kit.sfz"], vec!["k.wav", "Kit.sfz"]] {
            let paths: Vec<_> = files.iter().map(|f| dir.join(f)).collect();
            let paths: Vec<&std::path::Path> = paths.iter().map(|p| p.as_path()).collect();
            drop_on(&ctx, &mut app, &paths, draw_instruments);
            app.run_busy_jobs(&ctx);
            let names = app.tracks[idx].track.note_names_cached();
            assert_eq!(
                names
                    .iter()
                    .map(|e| (e.key, e.name.as_str()))
                    .collect::<Vec<_>>(),
                [(40, "Thud")],
                "{files:?}"
            );
        }
        let said = app.status.text().unwrap_or_default();
        assert!(said.contains("SoundFont: k.wav"), "{said}");
        // A refused SoundFont keeps its reason.
        std::fs::write(dir.join("Whole.sfz"), "#include \"Part.sfz\"\n").unwrap();
        std::fs::write(dir.join("Part.sfz"), "<region> sample=k.wav key=50\n").unwrap();
        let (part, wav) = (dir.join("Part.sfz"), dir.join("k.wav"));
        drop_on(&ctx, &mut app, &[&part, &wav], draw_instruments);
        app.run_busy_jobs(&ctx);
        let said = app.status.text().unwrap_or_default();
        assert!(
            said.contains("Whole.sfz") && said.contains("SoundFont: k.wav"),
            "{said}"
        );
    });
}
