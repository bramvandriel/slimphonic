use super::*;
use crate::project::pieces::is_project_dir;
use crate::InstrumentKind;
use eframe::egui;

fn empty_dir(name: &str) -> PathBuf {
    // A counter too: two tests may share a name, and they now run side by side.
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slimphonic_save_as_{name}_{}_{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The reported bug: saving a never-saved project emptied it. Save As
/// must keep everything open and write it all to the new folder.
#[test]
fn save_as_keeps_the_open_project_and_reloads_it_intact() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let clip = app.create_midi_clip(Some(synth));
        app.create_midi_instance(synth, clip, 0.0);
        app.add_track(InstrumentKind::Bus);
        let track_count = app.tracks.len();

        let dir = empty_dir("keeps");
        app.save_project_as(dir.clone()).expect("save as");
        assert_eq!(app.tracks.len(), track_count, "nothing may be cleared");
        assert_eq!(app.midi_library.len(), 1);
        assert_eq!(app.save.home.saved(), Some(dir.as_path()));
        assert!(is_project_dir(&dir));

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        assert_eq!(reopened.tracks.len(), track_count);
        assert_eq!(reopened.midi_library.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// "Change color" picks on a track, a sample clip and an automation
/// clip come back after a reload, as do picks on the normally neutral
/// Bus, Automation and Samples tracks; an unpicked track stays
/// name-derived.
#[test]
fn colour_picks_survive_save_and_reload() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let samples = app.add_track(InstrumentKind::Sample);
        let wav =
            crate::app_samples::sample_clip_instance_tests::temp_wav("colour_picks", 44100, 4410);
        app.create_sample_instance(samples, &wav, 0.0);
        let automation = app.add_automation_track();
        let clip_id = app.create_automation_clip(4.0);
        app.create_automation_instance(automation, clip_id, 0.0);
        let (a, b) = (
            name_color::swatch_color(0, 1),
            name_color::swatch_color(3, 4),
        );
        app.set_track_color(synth, Some(a));
        let sample_id = app.sample_library[0].id;
        app.set_clip_color(crate::ClipRef::Sample(sample_id), Some(b));
        let neutral = [
            app.add_track(InstrumentKind::Bus),
            automation,
            app.add_track(InstrumentKind::Sample),
        ];
        let neutral_pick = |n: usize| name_color::swatch_color(n + 1, 2 * n);
        for (n, &idx) in neutral.iter().enumerate() {
            app.set_track_color(idx, Some(neutral_pick(n)));
        }

        let dir = empty_dir("colour_picks");
        app.save_project_as(dir.clone()).expect("save as");
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        assert_eq!(reopened.tracks[synth].color_override, Some(a));
        assert_eq!(reopened.tracks[samples].color_override, None);
        assert_eq!(reopened.sample_library[0].color_override, Some(b));
        for (n, &idx) in neutral.iter().enumerate() {
            assert_eq!(reopened.tracks[idx].kind, app.tracks[idx].kind);
            assert_eq!(
                crate::ui::tracks::track_color(&reopened.tracks[idx]),
                neutral_pick(n)
            );
        }
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::remove_file(wav);
    });
}

/// A chain switched off, a track's and Master's, is still off after a
/// reload; a project without the fields loads with both on.
#[test]
fn a_chain_switched_off_stays_off_across_save_and_reload() {
    crate::settings::with_temp_config_home(|| {
        let on_fake = || {
            let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            SlimphonicApp::new(egui::Context::default(), Some(engine), None)
        };
        let mut app = on_fake();
        let off = app.add_track(InstrumentKind::Bus);
        let on = app.add_track(InstrumentKind::Bus);
        app.tracks[off].track.effects.set_enabled(false);
        app.audio
            .as_ref()
            .unwrap()
            .master_effects
            .set_enabled(false);

        let dir = empty_dir("chain_off");
        app.save_project_as(dir.clone()).expect("save as");
        let mut reopened = on_fake();
        reopened.open_project(dir.clone()).expect("open");
        assert!(!reopened.tracks[off].track.effects.is_enabled());
        assert!(reopened.tracks[on].track.effects.is_enabled());
        assert!(!reopened.audio.as_ref().unwrap().master_effects.is_enabled());

        crate::project::edit_json(&dir, |json| {
            json.as_object_mut().unwrap().remove("master_effects_off");
            for track in json["tracks"].as_array_mut().unwrap() {
                track.as_object_mut().unwrap().remove("effects_off");
            }
        });
        let mut old = on_fake();
        old.open_project(dir.clone())
            .expect("open without the fields");
        assert!(old.tracks.iter().all(|t| t.track.effects.is_enabled()));
        assert!(old.audio.as_ref().unwrap().master_effects.is_enabled());
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// A Master-chain effect's sidechain source track survives save and
/// reload (the id is remapped onto the reloaded track).
#[test]
fn a_master_effects_sidechain_source_survives_save_and_reload() {
    crate::settings::with_temp_config_home(|| {
        let on_fake = || {
            let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            SlimphonicApp::new(egui::Context::default(), Some(engine), None)
        };
        let mut app = on_fake();
        app.add_track(InstrumentKind::Bus);
        let source = app.add_track(InstrumentKind::Bus);
        let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled gate scans")
            .remove(0);
        let master = app.audio.as_ref().unwrap().master_effects.clone();
        app.add_effect_to_chain(&master, &crate::AnyPluginInfo::from_arc(Arc::new(info)));
        master.snapshot()[0].set_live(
            crate::effects::SlotInput::Sidechain,
            Some(app.tracks[source].id),
        );

        let dir = empty_dir("master_sidechain");
        app.save_project_as(dir.clone()).expect("save as");
        let mut reopened = on_fake();
        reopened.open_project(dir.clone()).expect("open");
        let back = reopened.audio.as_ref().unwrap().master_effects.snapshot();
        assert_eq!(back[0].sidechain_source(), Some(reopened.tracks[source].id));
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// The MIDI source rides beside the sidechain source, the same remap.
#[test]
fn a_master_effects_midi_source_survives_save_and_reload() {
    crate::settings::with_temp_config_home(|| {
        let on_fake = || {
            let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            SlimphonicApp::new(egui::Context::default(), Some(engine), None)
        };
        let mut app = on_fake();
        app.add_track(InstrumentKind::Bus);
        let source = app.add_track(InstrumentKind::Bus);
        let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled gate scans")
            .remove(0);
        let master = app.audio.as_ref().unwrap().master_effects.clone();
        app.add_effect_to_chain(&master, &crate::AnyPluginInfo::from_arc(Arc::new(info)));
        master.snapshot()[0].set_live(crate::effects::SlotInput::Midi, Some(app.tracks[source].id));

        let dir = empty_dir("master_midi_source");
        app.save_project_as(dir.clone()).expect("save as");
        let mut reopened = on_fake();
        reopened.open_project(dir.clone()).expect("open");
        let back = reopened.audio.as_ref().unwrap().master_effects.snapshot();
        assert_eq!(back[0].midi_source(), Some(reopened.tracks[source].id));
        assert_eq!(back[0].sidechain_source(), None);
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// "This track" (an effect's MIDI source is its own track) survives save and reload, its id
/// pointing at the reloaded track, which then has a listener. An earlier track is deleted
/// first, so the track's id is not its position.
#[test]
fn an_effects_own_track_midi_pick_survives_save_and_reload() {
    crate::settings::with_temp_config_home(|| {
        let on_fake = || {
            let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            SlimphonicApp::new(egui::Context::default(), Some(engine), None)
        };
        let mut app = on_fake();
        app.add_track(InstrumentKind::Bus);
        app.add_track(InstrumentKind::Bus);
        app.remove_track(0);
        let track = 0;
        app.tracks[track].kind = crate::TrackKind::Instrument;
        let saved_id = app.tracks[track].id;
        assert_ne!(saved_id, track as u64, "the id is not the position");
        let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled gate scans")
            .remove(0);
        let chain = app.tracks[track].track.clone();
        app.add_effect_to_chain(
            &chain.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(info)),
        );
        chain.effects.snapshot()[0]
            .set_live(crate::effects::SlotInput::Midi, Some(app.tracks[track].id));

        let dir = empty_dir("own_track_midi_source");
        app.save_project_as(dir.clone()).expect("save as");
        let mut reopened = on_fake();
        reopened.open_project(dir.clone()).expect("open");
        let back = reopened.tracks[0].track.effects.snapshot();
        assert_eq!(reopened.tracks.len(), 1);
        assert_eq!(reopened.tracks[0].id, saved_id);
        assert_eq!(back[0].midi_source(), Some(reopened.tracks[0].id));
        assert_eq!(reopened.tracks[0].track.note_listeners(), 1);
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// Opening a project replaces the Master chain instead of stacking the
/// loaded slots under the old ones.
#[test]
fn opening_a_project_clears_the_master_effect_chain_first() {
    crate::settings::with_temp_config_home(|| {
        let on_fake = || {
            let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            SlimphonicApp::new(egui::Context::default(), Some(engine), None)
        };
        let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = Arc::new(
            crate::clap_host::plugins_in_file(&path)
                .expect("the bundled gate scans")
                .remove(0),
        );
        let add_master_effect = |app: &mut SlimphonicApp| {
            let master = app.audio.as_ref().unwrap().master_effects.clone();
            app.add_effect_to_chain(&master, &crate::AnyPluginInfo::from_arc(info.clone()));
        };
        let master_len =
            |app: &SlimphonicApp| app.audio.as_ref().unwrap().master_effects.snapshot().len();

        let mut empty = on_fake();
        let empty_dir_path = empty_dir("master_chain_empty");
        empty
            .save_project_as(empty_dir_path.clone())
            .expect("save empty");
        let mut with_one = on_fake();
        add_master_effect(&mut with_one);
        let one_dir = empty_dir("master_chain_one");
        with_one.save_project_as(one_dir.clone()).expect("save one");

        let mut app = on_fake();
        add_master_effect(&mut app);
        assert_eq!(master_len(&app), 1);
        app.open_project(empty_dir_path.clone())
            .expect("open empty");
        assert_eq!(master_len(&app), 0);

        add_master_effect(&mut app);
        app.open_project(one_dir.clone()).expect("open one");
        assert_eq!(master_len(&app), 1);

        std::fs::remove_dir_all(&empty_dir_path).ok();
        std::fs::remove_dir_all(&one_dir).ok();
    });
}

/// A Compressor whose saved params say "Sidechain" on (an older build's
/// visible switch, loaded by name when the state is refused or missing)
/// but which has no sidechain source opens with its hidden Sidechain
/// param off: on, it would detect the silent sidechain and never compress.
#[test]
fn a_compressor_without_a_source_opens_with_its_sidechain_param_off() {
    crate::settings::with_temp_config_home(|| {
        let on_fake = || {
            let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            SlimphonicApp::new(egui::Context::default(), Some(engine), None)
        };
        let mut app = on_fake();
        let idx = app.add_track(InstrumentKind::Bus);
        let path = crate::plugin_library::bundled_clap("slimphonic_compressor", "compressor.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled compressor scans")
            .remove(0);
        let handle = app.tracks[idx].track.clone();
        app.add_effect_to_chain(
            &handle.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(info)),
        );

        let dir = empty_dir("compressor_sidechain_param");
        app.save_project_as(dir.clone()).expect("save as");
        // As an older Compressor's project reads: its state refused
        // (here: gone), its params saying Sidechain on.
        crate::project::edit_json(&dir, |json| {
            fn edit(v: &mut serde_json::Value, edited: &mut usize) {
                if let Some(plugin) = v.get_mut("plugin").filter(|p| p.get("params").is_some()) {
                    plugin["state_path"] = serde_json::Value::Null;
                    let params = plugin["params"].as_array_mut().unwrap();
                    for p in params.iter_mut() {
                        if p[0] == "Sidechain" {
                            p[1] = serde_json::json!(1.0);
                            *edited += 1;
                        }
                    }
                }
                match v {
                    serde_json::Value::Object(map) => {
                        map.values_mut().for_each(|c| edit(c, edited))
                    }
                    serde_json::Value::Array(items) => {
                        items.iter_mut().for_each(|c| edit(c, edited))
                    }
                    _ => {}
                }
            }
            let mut edited = 0;
            edit(json, &mut edited);
            assert_eq!(edited, 1, "the Compressor's saved Sidechain param");
        });

        let mut reopened = on_fake();
        reopened.open_project(dir.clone()).expect("open");
        let slot = reopened.tracks[idx].track.effects.snapshot()[0].clone();
        let control = crate::effects::find_control(
            &slot.controls,
            crate::effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM,
        )
        .expect("the Compressor's hidden Sidechain param");
        assert_eq!(slot.sidechain_source(), None);
        assert_eq!(control.value.get(), 0.0, "no source, so no sidechain");
        reopened.graceful_shutdown_plugins();
        app.graceful_shutdown_plugins();
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// A MIDI clip's loop travels in the clip's own .mid, as loopStart/
/// loopEnd markers.
/// The loop range survives a save and an open, and the opened project
/// starts from its range start, stopped. A New project has none.
#[test]
fn the_loop_range_survives_save_and_reload() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.song_loop.range = crate::loop_range::LoopRange::new(4.0, 10.5);
        let dir = empty_dir("loop_range");
        app.save_project_as(dir.clone()).expect("save as");

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.click_ruler_at(7.0);
        reopened.open_project(dir.clone()).expect("open");
        let range = reopened.song_loop.range.expect("a range");
        assert_eq!((range.start(), range.end()), (4.0, 10.5));
        assert!(reopened.song_loop.enabled);
        assert_eq!(reopened.transport_start.start_beat, 4.0);
        assert!(reopened.transport_start.at_start_position);
        assert!(!reopened.playing);

        reopened.reset_to_blank_project();
        assert_eq!(reopened.song_loop.range, None);
        assert_eq!(reopened.transport_start.start_beat, 0.0);
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// A hand-edited range that can't be one is dropped and reported; the
/// rest of the project loads.
#[test]
fn a_corrupt_loop_range_is_dropped_with_a_warning() {
    crate::settings::with_temp_config_home(|| {
        for (start, end) in [(8.0, 4.0), (-2.0, 4.0), (4.0, 4.0)] {
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let dir = empty_dir("corrupt_loop_range");
            app.save_project_as(dir.clone()).expect("save as");
            let mut file = project::read(&dir).unwrap();
            file.loop_range = Some(project::LoopRangeData { start, end });
            project::write(&dir, &file, crate::platform::fs::Durability::Synced).unwrap();

            let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
            reopened.open_project(dir.clone()).expect("open");
            assert_eq!(reopened.song_loop.range, None);
            assert_eq!(reopened.transport_start.start_beat, 0.0);
            let msg = reopened.status.text().unwrap_or_default().to_string();
            assert!(msg.contains("loop range"), "{start}..{end}: {msg:?}");
            std::fs::remove_dir_all(&dir).ok();
        }
    });
}

#[test]
fn a_midi_clips_loop_markers_survive_save_and_reload() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let clip = app.create_midi_clip(Some(synth));
        app.midi_library[0].loop_start = 4.0;
        app.midi_library[0].loop_end = 12.0;
        app.create_midi_instance(synth, clip, 0.0);

        let dir = empty_dir("loop_point");
        app.save_project_as(dir.clone()).expect("save as");
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        assert_eq!(reopened.midi_library[0].loop_markers(), (4.0, 12.0));
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// Notes saved out of start order come back numbered in the `.mid`'s
/// order, so the expressions are matched through the id the note will
/// have after the reload.
fn clip_with_expression_notes(app: &mut SlimphonicApp, track: usize) -> u64 {
    use crate::midi_clip::{MidiNote, NoteExpressionKind as K};
    let clip = app.create_midi_clip(Some(track));
    let note = |id, pitch, start| MidiNote {
        id,
        note: pitch,
        start_beat: start,
        length_beats: 1.0,
        velocity: 90,
        release_velocity: 64,
        expressions: Vec::new(),
    };
    let mut late = note(7, 67, 2.0);
    late.set_expression(K::Pan, -0.5);
    late.set_expression(K::Tuning, 2.0);
    late.set_expression(K::Pressure, 0.3);
    late.release_velocity = 100;
    let mut early = note(3, 60, 0.0);
    early.set_expression(K::Tuning, -1.5);
    let plain = note(9, 64, 1.0);
    *app.midi_library[0].notes = vec![late, early, plain];
    clip
}

#[test]
fn note_expressions_and_release_velocity_survive_save_and_reload_by_note() {
    use crate::midi_clip::NoteExpressionKind as K;
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let clip = clip_with_expression_notes(&mut app, synth);
        app.create_midi_instance(synth, clip, 0.0);

        let dir = empty_dir("note_expressions");
        app.save_project_as(dir.clone()).expect("save as");
        let file = project::read(&dir).unwrap();
        let entries = &file.midi_library[0].note_expressions;
        assert_eq!(
            entries.len(),
            1,
            "only the pan: tuning and pressure ride in the .mid as MPE: {entries:?}"
        );
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        let msg = reopened.status.text().unwrap_or_default().to_string();
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        let notes = &reopened.midi_library[0].notes;
        let by_pitch = |p: u8| notes.iter().find(|n| n.note == p).unwrap();
        let late = by_pitch(67);
        assert_eq!(late.expression(K::Pan), -0.5);
        assert_eq!(late.expression(K::Tuning), 2.0);
        assert_eq!(
            late.expression(K::Pressure),
            38.0 / 127.0,
            "pressure on the MIDI 1/127 grid"
        );
        assert_eq!(late.release_velocity, 100);
        assert_eq!(by_pitch(60).expression(K::Tuning), -1.5);
        assert!(!by_pitch(60).has_expression(K::Pan));
        let plain = by_pitch(64);
        assert!(
            plain.expressions.is_empty(),
            "a note at the defaults stores nothing"
        );
        assert_eq!(plain.release_velocity, 64);
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn a_bad_note_expression_entry_is_reported_once_and_skipped() {
    use crate::midi_clip::NoteExpressionKind as K;
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let clip = clip_with_expression_notes(&mut app, synth);
        app.create_midi_instance(synth, clip, 0.0);
        let dir = empty_dir("note_expressions_bad");
        app.save_project_as(dir.clone()).expect("save as");
        let mut file = project::read(&dir).unwrap();
        let point = |value| project::ExpressionPointData {
            offset_beats: 0.0,
            value,
        };
        let entry = |note_id, kind: &str, points| project::NoteExpressionData {
            note_id,
            kind: kind.to_string(),
            points,
        };
        // Note 1 is the earliest note (pitch 60), which already has a tuning.
        file.midi_library[0].note_expressions = vec![
            entry(1, "vibrato", vec![point(0.5)]),
            entry(1, "pan", vec![point(4.0)]),
            entry(1, "pan", vec![]),
            // Only the .mid holds a tuning: an entry here is invalid.
            entry(1, "tuning", vec![point(5.0)]),
            entry(99, "pan", vec![point(0.5)]),
            entry(1, "pan", vec![point(0.25)]),
        ];
        project::write(&dir, &file, crate::platform::fs::Durability::Synced).unwrap();

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        let msg = reopened.status.text().unwrap_or_default().to_string();
        for needle in [
            "\"tuning\" is not",
            "vibrato",
            "out of range",
            "no usable points",
            "doesn't exist",
        ] {
            assert_eq!(msg.matches(needle).count(), 1, "{needle}: {msg:?}");
        }
        let first = reopened.midi_library[0]
            .notes
            .iter()
            .find(|n| n.note == 60)
            .unwrap();
        assert_eq!(first.expression(K::Pan), 0.25, "the one good entry applies");
        assert_eq!(
            first.expression(K::Tuning),
            -1.5,
            "the .mid's own, not the entry's"
        );
        assert!(!first.has_expression(K::Pressure));
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn a_midi_clips_editor_range_and_playhead_are_not_saved() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let clip = app.create_midi_clip(Some(synth));
        app.create_midi_instance(synth, clip, 0.0);
        let track_id = app.tracks[synth].id;
        let instance_id = app.tracks[synth].midi_instances[0].id;
        app.open_midi_clip_piano_roll(clip, Some((track_id, instance_id)));
        app.midi_library[0].play_range = Some((1.0, 3.0));
        app.midi_library[0].editor_playhead = 2.0;

        let dir = empty_dir("editor_range");
        app.save_project_as(dir.clone()).expect("save as");
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        let c = &reopened.midi_library[0];
        assert_eq!(c.editor_instance, None);
        assert_eq!(c.play_range, None);
        assert_eq!(c.editor_playhead, 0.0);
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn save_as_refuses_a_folder_holding_another_project_but_resaves_its_own() {
    crate::settings::with_temp_config_home(|| {
        let other = empty_dir("other");
        let mut first = SlimphonicApp::new(egui::Context::default(), None, None);
        first.save_project_as(other.clone()).expect("first save");

        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track(InstrumentKind::Bus);
        assert!(app.save_project_as(other.clone()).is_err());
        assert!(
            app.save.home.is_unsaved(),
            "a refused Save As changes nothing"
        );

        let own = empty_dir("own");
        app.save_project_as(own.clone()).expect("save as");
        app.save_project_as(own.clone())
            .expect("re-saving its own folder");
        std::fs::remove_dir_all(&other).ok();
        std::fs::remove_dir_all(&own).ok();
    });
}

/// Saves the project into its hidden folder as the continuous save will: the home is the
/// user's for the write, then the hidden one again.
fn write_into_hidden_folder(app: &mut SlimphonicApp) -> PathBuf {
    let hidden = app.save.home.dir().to_path_buf();
    app.save.home = crate::app_state::ProjectHome::Saved(hidden.clone());
    app.save_project(crate::app_state::SaveTier::Manual)
        .expect("write");
    app.save.home = crate::app_state::ProjectHome::Unsaved(hidden.clone());
    hidden
}

#[test]
fn save_as_moves_the_unsaved_folder_and_leaves_none_behind() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let samples = app.add_track(InstrumentKind::Sample);
        let hidden = app.save.home.dir().to_path_buf();
        std::fs::create_dir_all(hidden.join("samples")).unwrap();
        let take = hidden.join("samples").join("take.wav");
        std::fs::copy(
            crate::app_samples::sample_clip_instance_tests::temp_wav("hidden_take", 44100, 4410),
            &take,
        )
        .unwrap();
        app.create_sample_instance(samples, &take, 0.0);

        let dir = empty_dir("hidden_moves");
        app.save_project_as(dir.clone()).expect("save as");
        assert!(!hidden.exists(), "the hidden folder is deleted");
        let moved = &app.sample_library[0].path;
        assert!(moved.is_file() && moved.starts_with(dir.join("samples")));
        assert!(app.sample_library.iter().all(|c| c.path.starts_with(&dir)));
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn a_failed_save_as_keeps_the_hidden_folder() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track(InstrumentKind::Bus);
        let hidden = write_into_hidden_folder(&mut app);
        let dir = empty_dir("hidden_fails");
        std::fs::write(dir.join("occupied"), "x").unwrap();
        assert!(app.save_project_as(dir.clone()).is_err());
        assert!(app.save.home.is_unsaved() && hidden.is_dir());
        std::fs::remove_dir_all(&dir).ok();
        app.discard_unsaved_home();
    });
}

#[test]
fn an_unsaved_folder_opens_as_a_project() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track(InstrumentKind::Bus);
        let hidden = write_into_hidden_folder(&mut app);

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(hidden.clone()).expect("open");
        assert_eq!(reopened.tracks.len(), 1);
        app.discard_unsaved_home();
    });
}

#[test]
fn discard_deletes_the_unsaved_folder() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track(InstrumentKind::Bus);
        let hidden = write_into_hidden_folder(&mut app);
        app.discard_unsaved_home();
        assert!(!hidden.exists());

        let own = empty_dir("discard_saved");
        app.save_project_as(own.clone()).expect("save as");
        app.discard_unsaved_home();
        assert!(is_project_dir(&own), "a saved project is never discarded");
        std::fs::remove_dir_all(&own).ok();
    });
}

#[test]
fn orphaned_unsaved_folders_are_listed_in_recent_and_old_ones_pruned() {
    crate::settings::with_temp_config_home(|| {
        // First: starting the app prunes.
        let app = SlimphonicApp::new(egui::Context::default(), None, None);
        let root = crate::settings::unsaved_root().unwrap();
        let make = |name: &str, age_days: u64| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let file = std::fs::File::create(dir.join("song.json")).unwrap();
            let age = std::time::Duration::from_secs(age_days * 86_400);
            file.set_modified(std::time::SystemTime::now() - age)
                .unwrap();
            dir
        };
        let fresh = make("20261108-140309-111", 1);
        let old = make("20261001-090000-222", 31);
        let empty_old = root.join("20260901-090000-333");
        std::fs::create_dir_all(&empty_old).unwrap();
        let age = std::time::SystemTime::now() - std::time::Duration::from_secs(31 * 86_400);
        std::fs::File::open(&empty_old)
            .unwrap()
            .set_modified(age)
            .unwrap();
        let own = app.save.home.dir().to_path_buf();
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("song.json"), "{}").unwrap();

        let listed = crate::settings::load_recent_projects(Some(&own));
        let names: Vec<_> = listed.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["Unsaved 2026-11-08 14:03", "Unsaved 2026-10-01 09:00"],
            "own folder left out, newest first"
        );
        assert_eq!(listed[0].path, fresh);

        assert_eq!(crate::settings::prune_old_unsaved_projects(), 2);
        assert!(fresh.is_dir() && !old.exists() && !empty_old.exists());
        app.discard_unsaved_home();
    });
}

#[test]
fn a_blank_session_creates_no_folder() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track(InstrumentKind::Bus);
        app.reset_to_blank_project();
        assert!(!app.save.home.dir().exists());
        assert!(!crate::settings::unsaved_root().unwrap().exists());
    });
}

/// A project folder that is removed even when an assert fails.
struct ScratchDir(PathBuf);

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A saved project with one placed plain clip, its settings set by `edit`; the app and
/// the folder.
fn saved_with_performance(
    name: &str,
    edit: impl FnOnce(&mut crate::midi_clip::MidiClip),
) -> (SlimphonicApp, ScratchDir) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let clip = app.create_midi_clip(Some(synth));
    app.create_midi_instance(synth, clip, 0.0);
    edit(app.midi_library.iter_mut().find(|c| c.id == clip).unwrap());
    let dir = ScratchDir(empty_dir(name));
    app.save_project_as(dir.0.clone()).expect("save as");
    (app, dir)
}

fn reopened(dir: &ScratchDir) -> (SlimphonicApp, String) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.open_project(dir.0.clone()).expect("open");
    let msg = app.status.text().unwrap_or_default().to_string();
    (app, msg)
}

#[test]
fn a_performance_switched_off_comes_back_with_its_values_and_seed() {
    crate::settings::with_temp_config_home(|| {
        let (app, dir) = saved_with_performance("performance_off", |clip| {
            let p = &mut clip.performance;
            p.enabled = false;
            p.seed = 12345;
            p.vary_per_pass = true;
            p.velocity.range = 0.5;
            p.velocity.offset = -12;
        });
        let saved = app.midi_library[0].performance.clone();
        assert!(!saved.enabled, "the master switch stays off");
        let (back, msg) = reopened(&dir);
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        assert_eq!(back.midi_library[0].performance, saved);
    });
}

#[test]
fn the_project_file_has_no_velocity_centre() {
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("performance_no_centre", |clip| {
            clip.performance.velocity.range = 0.5;
        });
        let text = crate::project::read_text(&dir.0);
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            json["midi_library"][0]["performance"]["velocity"],
            serde_json::json!({ "range": 0.5, "offset": 0 })
        );
    });
}

#[test]
fn a_new_clips_performance_writes_no_block() {
    crate::settings::with_temp_config_home(|| {
        let (app, dir) = saved_with_performance("performance_default", |_| {});
        let file = project::read(&dir.0).unwrap();
        assert!(file.midi_library[0].performance.is_none());
        assert!(!file.midi_library[0].skips_midi_effects);
        let json = crate::project::read_text(&dir.0);
        assert!(!json.contains("\"performance\"") && !json.contains("skips_midi_effects"));
        let (back, _) = reopened(&dir);
        assert_eq!(
            back.midi_library[0].performance,
            app.midi_library[0].performance
        );
    });
}

#[test]
fn out_of_range_performance_values_are_clamped_with_one_warning_each() {
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("performance_bad", |clip| {
            clip.performance.velocity.offset = 5;
        });
        let mut file = project::read(&dir.0).unwrap();
        let velocity = &mut file.midi_library[0].performance.as_mut().unwrap().velocity;
        velocity.range = 7.0;
        velocity.offset = -300;
        project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).unwrap();

        let (back, msg) = reopened(&dir);
        for needle in ["range 7 clamped", "offset -300 clamped"] {
            assert_eq!(msg.matches(needle).count(), 1, "{needle}: {msg:?}");
        }
        let v = back.midi_library[0].performance.velocity;
        assert_eq!((v.range, v.offset), (2.0, -64));
        assert!(back.midi_library[0].performance.enabled);
    });
}

#[test]
fn a_performance_block_on_a_generator_clip_warns_and_is_dropped() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let kind = crate::midi_generator::GeneratorKind::Schrittmacher;
        let id = app.create_generator_clip(kind, app.generator_init());
        let dir = ScratchDir(empty_dir("performance_generator"));
        app.save_project_as(dir.0.clone()).expect("save as");
        let mut file = project::read(&dir.0).unwrap();
        assert!(file.midi_library[0].performance.is_none());
        let performance = crate::midi_performance::Performance::new(id);
        file.midi_library[0].performance = Some(project::performance_to_data(&performance));
        project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).unwrap();

        let (back, msg) = reopened(&dir);
        assert_eq!(msg.matches("no performance settings").count(), 1, "{msg:?}");
        assert_eq!(
            back.midi_library[0].performance,
            crate::midi_performance::Performance::new(id)
        );
    });
}

#[test]
fn the_flag_is_saved_only_when_true() {
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("flag_true", |clip| {
            clip.skips_midi_effects = true;
        });
        let file = project::read(&dir.0).unwrap();
        assert!(file.midi_library[0].performance.is_none());
        assert!(file.midi_library[0].skips_midi_effects);
        let json = crate::project::read_text(&dir.0);
        assert!(json.contains("\"skips_midi_effects\": true"), "{json}");
        let (back, msg) = reopened(&dir);
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        assert!(back.midi_library[0].skips_midi_effects);
    });
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("flag_false", |_| {});
        let json = crate::project::read_text(&dir.0);
        assert!(!json.contains("skips_midi_effects"), "false is not written");
        let (back, _) = reopened(&dir);
        assert!(!back.midi_library[0].skips_midi_effects);
    });
}

#[test]
fn the_pianos_scale_tab_is_saved_only_when_it_is_the_scale_tab() {
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("pitch_view_scale", |clip| {
            clip.pitch_view = crate::midi_clip::PitchView::Scale;
        });
        let json = crate::project::read_text(&dir.0);
        assert!(json.contains("\"pitch_view\": \"scale\""), "{json}");
        let (back, msg) = reopened(&dir);
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        assert_eq!(
            back.midi_library[0].pitch_view,
            crate::midi_clip::PitchView::Scale
        );
    });
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("pitch_view_piano", |_| {});
        let json = crate::project::read_text(&dir.0);
        assert!(!json.contains("\"pitch_view\""), "Piano is not written");
        let (back, _) = reopened(&dir);
        assert_eq!(
            back.midi_library[0].pitch_view,
            crate::midi_clip::PitchView::Piano
        );
    });
}

#[test]
fn an_unknown_pitch_view_loads_as_piano_with_one_warning() {
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("pitch_view_bad", |_| {});
        let mut file = project::read(&dir.0).unwrap();
        file.midi_library[0].pitch_view = Some("circle of fifths".to_string());
        project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).unwrap();
        let (back, msg) = reopened(&dir);
        assert_eq!(msg.matches("unknown pitch view").count(), 1, "{msg:?}");
        assert_eq!(
            back.midi_library[0].pitch_view,
            crate::midi_clip::PitchView::Piano
        );
    });
}

#[test]
fn enabled_is_saved_only_when_false() {
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("enabled_true", |clip| {
            clip.performance.velocity.offset = 5;
        });
        let json = crate::project::read_text(&dir.0);
        assert!(
            json.contains("\"performance\"") && !json.contains("\"enabled\""),
            "{json}"
        );
        let (back, msg) = reopened(&dir);
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        assert!(back.midi_library[0].performance.enabled);
    });
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("enabled_false", |clip| {
            clip.performance.enabled = false;
        });
        let json = crate::project::read_text(&dir.0);
        assert!(json.contains("\"enabled\": false"), "{json}");
        let (back, _) = reopened(&dir);
        assert!(!back.midi_library[0].performance.enabled);
    });
}

#[test]
fn the_project_file_has_no_midi_effects_string() {
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("no_midi_effects_string", |clip| {
            clip.skips_midi_effects = true;
        });
        let json = crate::project::read_text(&dir.0);
        assert!(
            !json.contains("\"midi_effects\": \"") && !json.contains("bypass"),
            "{json}"
        );
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(value["midi_library"][0].get("midi_effects").is_none());
    });
}

/// Notes drawn out of order (ids against the file's order), two of them alike in pitch and
/// start, every Humanize amount at its maximum: the reopened clip, whose notes the loader
/// renumbers, plays exactly the same notes.
#[test]
fn a_clip_whose_notes_were_drawn_out_of_order_performs_bit_identically_after_save_and_reopen() {
    use crate::midi_clip::{MidiNote, DEFAULT_RELEASE_VELOCITY};
    use crate::midi_performance as mp;
    crate::settings::with_temp_config_home(|| {
        let drawn = [
            (67, 3.0, 90),
            (60, 0.5, 100),
            (64, 1.25, 70),
            (60, 0.5, 40),
            (55, 0.0, 110),
        ];
        let (app, dir) = saved_with_performance("performance_out_of_order", |clip| {
            clip.notes = drawn
                .iter()
                .enumerate()
                .map(|(i, &(note, start_beat, velocity))| MidiNote {
                    id: i as u64 + 1,
                    note,
                    start_beat,
                    length_beats: 0.5,
                    velocity,
                    release_velocity: DEFAULT_RELEASE_VELOCITY,
                    expressions: Vec::new(),
                })
                .collect::<Vec<_>>()
                .into();
            let p = &mut clip.performance;
            p.enabled = true;
            p.vary_per_pass = true;
            p.humanize = mp::Humanize {
                timing: *mp::HUMANIZE_TIMING.end(),
                length: *mp::HUMANIZE_LENGTH.end(),
                velocity: *mp::HUMANIZE_VELOCITY.end(),
                release_velocity: *mp::HUMANIZE_RELEASE_VELOCITY.end(),
                pan: *mp::HUMANIZE_PAN.end(),
                tuning: *mp::HUMANIZE_TUNING.end(),
            };
        });
        let played = |app: &SlimphonicApp| {
            let track = app.tracks.iter().find(|t| !t.midi_instances.is_empty());
            let instance = &track.unwrap().midi_instances[0];
            let mut notes = crate::instance_performed_notes(
                instance,
                &app.midi_library,
                app.bar_beats(),
                app.key,
            );
            // The loader stores the notes in the file's order; the set is what plays.
            notes.sort_by(|a, b| a.note.start_beat.total_cmp(&b.note.start_beat));
            notes
        };
        let before = played(&app);
        assert_eq!(before.len(), drawn.len());
        let (back, msg) = reopened(&dir);
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        let first = &back.midi_library[0].notes[0];
        assert_eq!(
            (first.id, first.note),
            (1, 55),
            "the loader renumbered the notes in the file's order"
        );
        assert_eq!(played(&back), before);
    });
}

#[test]
fn humanize_values_survive_save_and_reopen_and_out_of_range_ones_are_clamped_with_a_warning() {
    crate::settings::with_temp_config_home(|| {
        let (app, dir) = saved_with_performance("performance_humanize", |clip| {
            let h = &mut clip.performance.humanize;
            (h.timing, h.length, h.velocity) = (10, 20, 30);
            (h.release_velocity, h.pan, h.tuning) = (5, 40, 15);
        });
        let (back, msg) = reopened(&dir);
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        assert_eq!(
            back.midi_library[0].performance,
            app.midi_library[0].performance
        );

        let mut file = project::read(&dir.0).unwrap();
        let humanize = &mut file.midi_library[0].performance.as_mut().unwrap().humanize;
        humanize.timing = 99;
        humanize.pan = -3;
        humanize.tuning = 21;
        project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).unwrap();
        let (back, msg) = reopened(&dir);
        for needle in [
            "Humanize timing 99 clamped",
            "Humanize pan -3 clamped",
            "Humanize tuning 21 clamped",
        ] {
            assert_eq!(msg.matches(needle).count(), 1, "{needle}: {msg:?}");
        }
        let h = back.midi_library[0].performance.humanize;
        assert_eq!((h.timing, h.pan, h.tuning, h.length), (25, 0, 20, 20));
    });
}

#[test]
fn strum_values_survive_save_and_reopen_and_out_of_range_or_unknown_ones_warn_and_clamp() {
    use crate::midi_performance::StrumDirection;
    crate::settings::with_temp_config_home(|| {
        let (app, dir) = saved_with_performance("performance_strum", |clip| {
            let s = &mut clip.performance.strum;
            (s.direction, s.speed) = (Some(StrumDirection::Alternate), 37);
        });
        let (back, msg) = reopened(&dir);
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        assert_eq!(
            back.midi_library[0].performance,
            app.midi_library[0].performance
        );
        let json = crate::project::read_text(&dir.0);
        assert!(json.contains("\"alternate\""), "saved by its id");

        let mut file = project::read(&dir.0).unwrap();
        let strum = &mut file.midi_library[0].performance.as_mut().unwrap().strum;
        strum.direction = Some("sideways".to_string());
        strum.speed = 80;
        project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).unwrap();
        let (back, msg) = reopened(&dir);
        for needle in [
            "Strum has an unknown direction \"sideways\", using Off",
            "Strum speed 80 clamped",
        ] {
            assert_eq!(msg.matches(needle).count(), 1, "{needle}: {msg:?}");
        }
        let s = back.midi_library[0].performance.strum;
        assert_eq!((s.direction, s.speed), (None, 50));

        let mut file = project::read(&dir.0).unwrap();
        file.midi_library[0]
            .performance
            .as_mut()
            .unwrap()
            .strum
            .speed = 0;
        project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).unwrap();
        let (back, msg) = reopened(&dir);
        assert_eq!(msg.matches("Strum speed 0 clamped").count(), 1, "{msg:?}");
        assert_eq!(back.midi_library[0].performance.strum.speed, 1);
    });
}

#[test]
fn arp_values_survive_save_and_reopen_and_an_unknown_pattern_or_a_rate_off_the_grid_warns_and_falls_back(
) {
    use arp_patterns::Pattern;
    crate::settings::with_temp_config_home(|| {
        let (app, dir) = saved_with_performance("performance_arp", |clip| {
            let a = &mut clip.performance.arp;
            (a.pattern, a.rate, a.range) = (Some(Pattern::OctaveBass), 12, 3);
        });
        let (back, msg) = reopened(&dir);
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        assert_eq!(
            back.midi_library[0].performance,
            app.midi_library[0].performance
        );
        let json = crate::project::read_text(&dir.0);
        assert!(json.contains("\"octave_bass\""), "saved by its id");

        let mut file = project::read(&dir.0).unwrap();
        let arp = &mut file.midi_library[0].performance.as_mut().unwrap().arp;
        arp.pattern = Some("sideways".to_string());
        arp.rate = 5;
        arp.range = 7;
        project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).unwrap();
        let (back, msg) = reopened(&dir);
        for needle in [
            "Arp has an unknown pattern \"sideways\", using Off",
            "Arp rate 5 is not a grid division, using 1/4",
            "Arp range 7 clamped",
        ] {
            assert_eq!(msg.matches(needle).count(), 1, "{needle}: {msg:?}");
        }
        let a = back.midi_library[0].performance.arp;
        assert_eq!((a.pattern, a.rate, a.range), (None, 4, 3));
    });
}

#[test]
fn flam_values_survive_save_and_reopen_and_out_of_range_ones_warn_and_clamp() {
    crate::settings::with_temp_config_home(|| {
        let (app, dir) = saved_with_performance("performance_flam", |clip| {
            let f = &mut clip.performance.flam;
            (f.time, f.level, f.above) = (21, 35, 90);
        });
        let (back, msg) = reopened(&dir);
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        assert_eq!(
            back.midi_library[0].performance,
            app.midi_library[0].performance
        );

        let mut file = project::read(&dir.0).unwrap();
        let flam = &mut file.midi_library[0].performance.as_mut().unwrap().flam;
        (flam.time, flam.level, flam.above) = (40, 95, 200);
        project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).unwrap();
        let (back, msg) = reopened(&dir);
        for needle in [
            "Flam time 40 clamped to 32",
            "Flam level 95 clamped to 90",
            "Flam above 200 clamped to 127",
        ] {
            assert_eq!(msg.matches(needle).count(), 1, "{needle}: {msg:?}");
        }
        let f = back.midi_library[0].performance.flam;
        assert_eq!((f.time, f.level, f.above), (32, 90, 127));
    });
}

#[test]
fn chance_values_survive_save_and_reopen_and_out_of_range_ones_warn_and_clamp() {
    crate::settings::with_temp_config_home(|| {
        let (app, dir) = saved_with_performance("performance_chance", |clip| {
            let c = &mut clip.performance.chance;
            (c.chance, c.skew, c.protect_root) = (35, -40, true);
        });
        let (back, msg) = reopened(&dir);
        assert!(!msg.contains("issues"), "a clean load: {msg:?}");
        assert_eq!(
            back.midi_library[0].performance,
            app.midi_library[0].performance
        );

        let mut file = project::read(&dir.0).unwrap();
        let chance = &mut file.midi_library[0].performance.as_mut().unwrap().chance;
        (chance.chance, chance.skew) = (150, -300);
        project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).unwrap();
        let (back, msg) = reopened(&dir);
        for needle in [
            "Chance chance 150 clamped to 100",
            "Chance skew -300 clamped to -100",
        ] {
            assert_eq!(msg.matches(needle).count(), 1, "{needle}: {msg:?}");
        }
        let c = back.midi_library[0].performance.chance;
        assert_eq!((c.chance, c.skew, c.protect_root), (100, -100, true));
    });
}

#[test]
fn an_absent_pattern_round_trips() {
    use crate::midi_performance::StrumDirection;
    crate::settings::with_temp_config_home(|| {
        for (name, pattern, direction) in [
            ("performance_off", None, None),
            (
                "performance_set",
                Some(arp_patterns::Pattern::Up),
                Some(StrumDirection::Down),
            ),
        ] {
            let (app, dir) = saved_with_performance(name, |clip| {
                clip.performance.arp.pattern = pattern;
                clip.performance.strum.direction = direction;
                clip.performance.velocity.offset = 5;
            });
            let (back, msg) = reopened(&dir);
            assert!(!msg.contains("issues"), "a clean load: {msg:?}");
            let back = &back.midi_library[0].performance;
            assert_eq!(back, &app.midi_library[0].performance);
            assert_eq!(
                (back.arp.pattern, back.strum.direction),
                (pattern, direction)
            );
            let json = crate::project::read_text(&dir.0);
            assert_eq!(json.contains("\"pattern\""), pattern.is_some(), "{name}");
            assert_eq!(
                json.contains("\"direction\""),
                direction.is_some(),
                "{name}"
            );
        }
    });
}

#[test]
fn the_project_file_has_no_section_enabled_keys() {
    crate::settings::with_temp_config_home(|| {
        let (_app, dir) = saved_with_performance("performance_keys", |clip| {
            let p = &mut clip.performance;
            p.enabled = true;
            p.arp.pattern = Some(arp_patterns::Pattern::Up);
            p.strum.direction = Some(crate::midi_performance::StrumDirection::Up);
            p.flam.time = 12;
            p.humanize.timing = 5;
            p.velocity.offset = 5;
            p.chance.chance = 50;
        });
        let json = crate::project::read_text(&dir.0);
        let file: serde_json::Value = serde_json::from_str(&json).unwrap();
        let performance = &file["midi_library"][0]["performance"];
        assert!(
            performance.get("enabled").is_none(),
            "the master switch is on"
        );
        for section in ["chance", "arp", "strum", "flam", "humanize", "velocity"] {
            let keys = performance[section].as_object().expect(section);
            assert!(!keys.contains_key("enabled"), "{section}: {keys:?}");
        }
    });
}

/// An app whose Save As fails half-way: a Drum Kit pad sample and a library clip are copied
/// into the new folder first, then a second clip cannot be read. Paths: the clip that copies, the
/// clip that fails, the Drum Kit's sample. Nothing is returned if the files are readable anyway
/// (running as root).
fn app_whose_save_as_fails(
    outside: &test_tmp::TestDir,
) -> Option<(SlimphonicApp, PathBuf, PathBuf, PathBuf)> {
    use std::os::unix::fs::PermissionsExt;
    let (good, bad, pad) = (
        outside.join("good.wav"),
        outside.join("bad.wav"),
        outside.join("pad.wav"),
    );
    for (path, frames) in [(&good, 4410), (&bad, 8820), (&pad, 2205)] {
        crate::app_samples::sample_clip_instance_tests::write_test_wav(path, 44100, frames);
    }
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    let kit = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Kit");
    if let InstrumentSlot::Plugin(handle) = &app.tracks[kit].slot {
        *handle.sample_path.lock_ignore_poison() = Some(pad.clone());
    }
    let idx = app.add_track(InstrumentKind::Recording);
    app.create_sample_instance(idx, &good, 0.0);
    app.create_sample_instance(idx, &bad, 2.0);
    app.save.samples = crate::project::SamplesChoice::Collect;
    std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::File::open(&bad)
        .is_err()
        .then_some((app, good, bad, pad))
}

fn make_readable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
}

fn kit_sample(app: &SlimphonicApp) -> Option<PathBuf> {
    app.tracks.iter().find_map(|t| match &t.slot {
        InstrumentSlot::Plugin(handle) => handle.sample_path.lock_ignore_poison().clone(),
        _ => None,
    })
}

/// A Save As that stops half-way is not taken back: the new folder is the home and says so.
#[test]
fn a_failed_save_as_keeps_the_new_folder_as_home_and_says_so() {
    crate::settings::with_temp_config_home(|| {
        let outside = test_tmp::TestDir::new("save_as_keeps_home");
        let Some((mut app, _, bad, _)) = app_whose_save_as_fails(&outside) else {
            return;
        };
        let dir = empty_dir("keeps_home");
        app.queue_busy_job(crate::app_state::BusyJob::SaveAs(
            dir.clone(),
            crate::project::SamplesChoice::Collect,
        ));
        app.run_busy_jobs(&egui::Context::default());
        assert_eq!(app.save.home.saved(), Some(dir.as_path()));
        assert!(app.differs_from_saved(), "the next save has work to do");
        let message = app.status.text().unwrap_or_default();
        assert!(
            message.contains("failed") && message.contains(&*dir.to_string_lossy()),
            "{message}"
        );
        make_readable(&bad);
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn saving_again_after_a_failed_save_as_completes_the_folder() {
    crate::settings::with_temp_config_home(|| {
        let outside = test_tmp::TestDir::new("save_as_completes");
        let Some((mut app, good, bad, _)) = app_whose_save_as_fails(&outside) else {
            return;
        };
        let dir = empty_dir("completes");
        assert!(app.save_project_as(dir.clone()).is_err());
        make_readable(&bad);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("the next save");
        assert!(is_project_dir(&dir));
        for (clip, source) in app.sample_library.iter().zip([&good, &bad]) {
            assert!(
                clip.path.starts_with(dir.join("samples")),
                "{:?}",
                clip.path
            );
            assert_eq!(
                std::fs::read(&clip.path).unwrap(),
                std::fs::read(source).unwrap()
            );
        }
        assert!(kit_sample(&app).unwrap().starts_with(dir.join("samples")));
        // The same song saved cleanly into another folder has the same pieces.
        let clean = empty_dir("completes_clean");
        app.save_project_as(clean.clone()).expect("a clean save as");
        let pieces = |folder: &Path| -> Vec<PathBuf> {
            test_tmp::snapshot(folder)
                .into_keys()
                .filter(|path| !path.starts_with("machine"))
                .collect()
        };
        assert_eq!(pieces(&dir), pieces(&clean));
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened
            .open_project(dir.clone())
            .expect("the folder opens");
        assert_eq!(reopened.sample_library.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&clean);
    });
}

#[test]
fn a_failed_save_as_of_an_unsaved_song_keeps_its_takes_until_a_save_succeeds() {
    crate::settings::with_temp_config_home(|| {
        let outside = test_tmp::TestDir::new("save_as_takes_kept");
        let Some((mut app, _, bad, _)) = app_whose_save_as_fails(&outside) else {
            return;
        };
        // A take that lives in the unsaved song's hidden folder: the only copy.
        let hidden = app.save.home.dir().to_path_buf();
        let hidden_samples = crate::project::samples_dir(&hidden);
        std::fs::create_dir_all(&hidden_samples).unwrap();
        let take = hidden_samples.join("Take 1-00000000.wav");
        crate::app_samples::sample_clip_instance_tests::write_test_wav(&take, 44100, 3000);
        let bytes = std::fs::read(&take).unwrap();
        let idx = app.tracks.len() - 1;
        app.create_sample_instance(idx, &take, 4.0);
        // The take goes first in the library, so the attempt has copied it when `bad` fails.
        app.sample_library.rotate_right(1);

        let dir = empty_dir("takes_new");
        assert!(app.save_project_as(dir.clone()).is_err());
        assert!(take.is_file(), "the hidden folder is still there");
        assert!(
            app.sample_library.iter().all(|c| c.path.is_file()),
            "every clip names a file that exists"
        );
        make_readable(&bad);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("the next save");
        let kept = app
            .sample_library
            .iter()
            .find(|c| c.name.starts_with("Take 1"))
            .unwrap();
        assert!(
            kept.path.starts_with(dir.join("samples")),
            "{:?}",
            kept.path
        );
        assert_eq!(std::fs::read(&kept.path).unwrap(), bytes);
        assert!(
            !hidden.exists(),
            "the hidden folder goes with the good save"
        );
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn a_failed_save_as_leaves_the_source_song_untouched() {
    crate::settings::with_temp_config_home(|| {
        let outside = test_tmp::TestDir::new("save_as_source_kept");
        let Some((mut app, _, bad, _)) = app_whose_save_as_fails(&outside) else {
            return;
        };
        let source = empty_dir("source_song");
        app.save.samples = crate::project::SamplesChoice::Reference;
        app.save_project_as(source.clone()).expect("the first save");
        app.save.samples = crate::project::SamplesChoice::Collect;
        let before = test_tmp::snapshot(&source);
        assert!(app.save_project_as(empty_dir("source_copy")).is_err());
        assert_eq!(test_tmp::snapshot(&source), before);
        make_readable(&bad);
        let _ = std::fs::remove_dir_all(&source);
    });
}

/// A take left in this song's machine `takes/` folder by a move that failed, named by a clip.
fn stranded_take(app: &mut SlimphonicApp, idx: usize, home: &Path) -> PathBuf {
    let takes = crate::project::pieces::machine_folder(home, app.save.project_id)
        .unwrap()
        .join("takes");
    std::fs::create_dir_all(&takes).unwrap();
    let take = takes.join("Take 1.wav");
    crate::app_samples::sample_clip_instance_tests::write_test_wav(&take, 44100, 3000);
    app.create_sample_instance(idx, &take, 1.0);
    take
}

#[test]
fn a_plain_save_moves_its_own_stranded_take_in() {
    crate::settings::with_temp_config_home(|| {
        let dir = empty_dir("stranded_move");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Recording);
        app.save_project_as(dir.clone()).expect("save");
        let take = stranded_take(&mut app, idx, &dir);
        let bytes = std::fs::read(&take).unwrap();
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save again");
        let kept = &app.sample_library[0].path;
        assert!(kept.starts_with(dir.join("samples")));
        assert_eq!(std::fs::read(kept).unwrap(), bytes);
        assert!(!take.exists(), "nothing is left in takes/");
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn a_save_as_copies_a_stranded_take_and_leaves_the_original() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (empty_dir("stranded_as_a"), empty_dir("stranded_as_b"));
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Recording);
        app.save_project_as(first.clone()).expect("save");
        let take = stranded_take(&mut app, idx, &first);
        app.save_project_as(second.clone()).expect("save as");
        assert!(app.sample_library[0]
            .path
            .starts_with(second.join("samples")));
        assert!(take.is_file(), "the original song keeps its copy");
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    });
}

#[test]
fn save_as_does_not_take_a_stranded_take_away_from_the_original_song() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (empty_dir("stranded_orig"), empty_dir("stranded_copy_as"));
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Recording);
        app.save_project_as(first.clone()).expect("save");
        let take = stranded_take(&mut app, idx, &first);
        // An autosave names the stranded file as it is; the original song still does.
        app.save_project(crate::app_state::SaveTier::Full)
            .expect("autosave");
        app.save_project_as(second.clone()).expect("save as");
        assert!(take.is_file(), "still there for the song that names it");
        let mut original = SlimphonicApp::new(egui::Context::default(), None, None);
        original.open_project(first.clone()).expect("open");
        assert_eq!(original.sample_library[0].path, take);
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    });
}

/// A failed Save As of an unsaved song with a take that lives only in its hidden folder.
/// Returns the app, the hidden folder, the take, the unreadable clip and the new folder.
fn failed_save_as_with_a_take(
    outside: &test_tmp::TestDir,
    new_name: &str,
) -> Option<(SlimphonicApp, PathBuf, PathBuf, PathBuf, PathBuf)> {
    let (mut app, _, bad, _) = app_whose_save_as_fails(outside)?;
    let hidden = app.save.home.dir().to_path_buf();
    let hidden_samples = crate::project::samples_dir(&hidden);
    std::fs::create_dir_all(&hidden_samples).unwrap();
    let take = hidden_samples.join("Take 1-00000000.wav");
    crate::app_samples::sample_clip_instance_tests::write_test_wav(&take, 44100, 3000);
    let idx = app.tracks.len() - 1;
    app.create_sample_instance(idx, &take, 4.0);
    let dir = empty_dir(new_name);
    assert!(app.save_project_as(dir.clone()).is_err());
    make_readable(&bad);
    Some((app, hidden, take, bad, dir))
}

fn every_clip_is_inside(app: &SlimphonicApp, dir: &Path) -> bool {
    app.sample_library
        .iter()
        .all(|clip| clip.path.starts_with(dir.join("samples")) && clip.path.is_file())
}

#[test]
fn an_autosave_after_a_failed_save_as_gathers_the_takes_and_retires_the_hidden_folder() {
    crate::settings::with_temp_config_home(|| {
        let outside = test_tmp::TestDir::new("save_as_autosave_gathers");
        let Some((mut app, hidden, _, _, dir)) = failed_save_as_with_a_take(&outside, "as_gather")
        else {
            return;
        };
        assert!(app.save.left.len() == 1 && hidden.exists());
        crate::edit_history::note_edit();
        for secs in [100.0, 200.0] {
            app.ui_time = secs;
            let pair = app.change_pair();
            app.autosave_tick(pair);
        }
        assert!(every_clip_is_inside(&app, &dir));
        assert!(!hidden.exists(), "the hidden folder is retired");
        assert!(app.save.left.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn no_autosave_writes_the_new_folder_while_playing_after_a_failed_save_as() {
    crate::settings::with_temp_config_home(|| {
        let outside = test_tmp::TestDir::new("save_as_autosave_playing");
        let Some((mut app, hidden, take, _, dir)) = failed_save_as_with_a_take(&outside, "as_play")
        else {
            return;
        };
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        engine.set_playing(true);
        app.audio = Some(engine);
        let before = test_tmp::snapshot(&dir);
        crate::edit_history::note_edit();
        for secs in [100.0, 200.0] {
            app.ui_time = secs;
            let pair = app.change_pair();
            app.autosave_tick(pair);
        }
        assert_eq!(test_tmp::snapshot(&dir), before, "nothing written into B");
        assert!(!app.save.left.is_empty() && hidden.exists() && take.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn new_or_open_after_a_failed_save_as_leaves_the_takes_reachable() {
    crate::settings::with_temp_config_home(|| {
        let outside = test_tmp::TestDir::new("save_as_new_after_fail");
        let Some((mut app, hidden, take, _, dir)) = failed_save_as_with_a_take(&outside, "as_new")
        else {
            return;
        };
        std::fs::write(hidden.join("song.json"), "{}").unwrap();
        app.reset_to_blank_project();
        assert!(take.is_file(), "the take is untouched");
        assert!(
            crate::settings::load_recent_projects(None)
                .iter()
                .any(|found| found.path == hidden),
            "listed for reopening"
        );
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn a_second_save_as_gathers_what_only_the_failed_folder_held() {
    crate::settings::with_temp_config_home(|| {
        let outside = test_tmp::TestDir::new("save_as_second");
        let Some((mut app, hidden, _, _, failed)) = failed_save_as_with_a_take(&outside, "as_b")
        else {
            return;
        };
        // A take recorded after the failure lives in the new folder only.
        let later = crate::project::samples_dir(&failed).join("Take 2-00000000.wav");
        std::fs::create_dir_all(later.parent().unwrap()).unwrap();
        crate::app_samples::sample_clip_instance_tests::write_test_wav(&later, 44100, 2000);
        let idx = app.tracks.len() - 1;
        app.create_sample_instance(idx, &later, 8.0);
        let dir = empty_dir("as_c");
        app.save_project_as(dir.clone()).expect("a clean save as");
        assert!(every_clip_is_inside(&app, &dir));
        assert!(failed.exists(), "a folder the user chose is never deleted");
        assert!(!hidden.exists());
        assert!(app.save.left.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&failed);
    });
}

#[test]
fn a_save_as_with_a_copy_warning_keeps_the_hidden_folder() {
    crate::settings::with_temp_config_home(|| {
        let outside = test_tmp::TestDir::new("save_as_warning");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let kit = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Kit");
        let pad = outside.join("pad.wav");
        crate::app_samples::sample_clip_instance_tests::write_test_wav(&pad, 44100, 2205);
        if let InstrumentSlot::Plugin(handle) = &app.tracks[kit].slot {
            *handle.sample_path.lock_ignore_poison() = Some(pad.clone());
        }
        app.save.samples = crate::project::SamplesChoice::Collect;
        let hidden = app.save.home.dir().to_path_buf();
        let hidden_pad = crate::project::samples_dir(&hidden).join("pad.wav");
        std::fs::create_dir_all(hidden_pad.parent().unwrap()).unwrap();
        std::fs::copy(&pad, &hidden_pad).unwrap();
        if let InstrumentSlot::Plugin(handle) = &app.tracks[kit].slot {
            *handle.sample_path.lock_ignore_poison() = Some(hidden_pad.clone());
        }
        let dir = empty_dir("as_warn");
        // The pad's file goes missing between the gather and the state write: a soft failure.
        app.plugin_file_copies = Default::default();
        let message = {
            std::fs::remove_file(&pad).unwrap();
            app.save.left.push(crate::app_state::LeftHome {
                home: crate::app_state::ProjectHome::Unsaved(hidden.clone()),
                project_id: app.save.project_id,
            });
            app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
            std::fs::remove_file(&hidden_pad).unwrap();
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("saved")
        };
        let message = message.expect("with issues");
        assert!(message.contains(&*hidden.to_string_lossy()), "{message}");
        assert!(hidden.exists() && !app.save.left.is_empty());
        if let InstrumentSlot::Plugin(handle) = &app.tracks[kit].slot {
            *handle.sample_path.lock_ignore_poison() = None;
        }
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("clean");
        assert!(!hidden.exists() && app.save.left.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    });
}
