use super::*;
use crate::automation::tempo::{percent_of_bpm, percent_of_factor};
use crate::automation::{AutomationPoint, ClipDomain, ClipMode, ADJUSTMENT_CLIP, TEMPO_CLIP};
use crate::DragPayload;
use eframe::egui;
use test_tmp::TestDir;

fn scratch_dir(name: &str) -> TestDir {
    TestDir::new(&format!("slimphonic_tempo_row_{name}"))
}

/// A library clip of `kind` with a straight line through `(beat, percent)` pairs.
fn library_clip(app: &mut SlimphonicApp, kind: (ClipDomain, ClipMode), line: &[(f32, f32)]) -> u64 {
    let points = line
        .iter()
        .enumerate()
        .map(|(i, &(time_beats, value))| AutomationPoint {
            id: i as u64 + 1,
            time_beats,
            value,
            tension: 0.0,
        })
        .collect();
    let id = app.push_library_automation_clip(points, line.last().unwrap().0);
    app.automation_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap()
        .domain = kind.0;
    app.automation_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap()
        .mode = kind.1;
    id
}

fn tempo_ramp(app: &mut SlimphonicApp, from: f32, to: f32, beats: f32) -> u64 {
    library_clip(
        app,
        TEMPO_CLIP,
        &[(0.0, percent_of_bpm(from)), (beats, percent_of_bpm(to))],
    )
}

fn adjustment(app: &mut SlimphonicApp, factor: f32, beats: f32) -> u64 {
    let v = percent_of_factor(factor);
    library_clip(app, ADJUSTMENT_CLIP, &[(0.0, v), (beats, v)])
}

fn on_row(app: &mut SlimphonicApp, clip: u64, start: f32) {
    assert!(app.place_automation_instance(&LaneOwner::TempoRow, clip, start));
}

#[test]
fn the_song_map_is_flat_without_clips_and_follows_the_row_with_them() {
    let mut app = SlimphonicApp::for_test();
    app.tempo_bpm = 120.0;
    assert!(app.played_map().is_flat());
    let ramp = tempo_ramp(&mut app, 120.0, 180.0, 4.0);
    on_row(&mut app, ramp, 4.0);
    let map = app.played_map();
    assert!(!map.is_flat());
    assert_eq!(map.seconds_at(4.0), 2.0);
    assert!((map.bpm_at(50.0) - 180.0).abs() < 1e-3);
    // A neutral adjustment and a clip sitting on the start tempo keep the flat map.
    let mut calm = SlimphonicApp::for_test();
    calm.tempo_bpm = 120.0;
    let level = tempo_ramp(&mut calm, 120.0, 120.0, 4.0);
    let neutral = adjustment(&mut calm, 1.0, 2.0);
    on_row(&mut calm, level, 0.0);
    on_row(&mut calm, neutral, 1.0);
    assert!(calm.played_map().is_flat());
    assert_eq!(calm.played_map(), crate::tempo_map::TempoMap::flat(120.0));
}

#[test]
fn a_clock_drives_the_tempo_and_the_row_is_not_played() {
    let mut app = SlimphonicApp::for_test();
    app.tempo_bpm = 100.0;
    let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    on_row(&mut app, ramp, 0.0);
    assert!(!app.played_map().is_flat());
    app.tempo_row.from_outside = true;
    app.tempo_bpm = 133.0;
    assert_eq!(app.played_map(), crate::tempo_map::TempoMap::flat(133.0));
}

#[test]
fn an_edit_to_the_row_or_a_clip_in_it_recompiles_the_map() {
    let mut app = SlimphonicApp::for_test();
    let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    on_row(&mut app, ramp, 0.0);
    let before = app.played_map();
    app.automation_library
        .iter_mut()
        .find(|c| c.id == ramp)
        .unwrap()
        .points[1]
        .value = percent_of_bpm(150.0);
    let after = app.played_map();
    assert_ne!(before, after);
    assert!((after.bpm_at(10.0) - 150.0).abs() < 1e-3);
    app.tempo_row.instances[0].placement.start_beat = 8.0;
    assert_ne!(after, app.played_map());
}

#[test]
fn the_rows_clips_never_reach_the_engines_automation() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_automation_track();
    let knob = app.create_automation_clip(4.0);
    app.create_automation_instance(track, knob, 0.0);
    let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    let adj = adjustment(&mut app, 0.5, 4.0);
    on_row(&mut app, ramp, 0.0);
    on_row(&mut app, adj, 4.0);
    // The track has no target, so each resolves to nothing; the row adds no lane of its own.
    assert!(app.resolve_automation_tracks().is_empty());
    app.aim_lane(
        track,
        vec![crate::parameters::ParameterId::PluginParam(
            crate::parameters::ParameterOwner::TrackStrip(app.tracks[track].id),
            0,
        )],
    );
    let resolved = app.resolve_automation_tracks();
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].clips.len(), 1, "only the knob clip");
    assert!(app.resolve_midi_automation().is_empty());
}

#[test]
fn a_knob_clip_is_refused_on_the_row_and_a_tempo_clip_on_a_track_lane() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_automation_track();
    let knob = app.create_automation_clip(4.0);
    let tempo = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    assert!(!app.place_automation_instance(&LaneOwner::TempoRow, knob, 0.0));
    assert!(app.tempo_row.instances.is_empty());
    assert!(app
        .status
        .text()
        .unwrap()
        .contains("tempo clips and adjustment clips only"));
    app.status.clear();
    assert!(!app.place_automation_instance(&LaneOwner::Track(track), tempo, 0.0));
    assert!(app.tracks[track].automation_instances.is_empty());
    assert!(app
        .status
        .text()
        .unwrap()
        .contains("tempo clip goes on the tempo row"));
    // An LFO-macher is a knob clip.
    let lfo = app.create_generated_automation_clip(Default::default());
    assert!(!app.place_automation_instance(&LaneOwner::TempoRow, lfo, 0.0));
}

#[test]
fn a_tempo_clip_dropped_on_a_lane_or_loaded_on_the_cursor_places_nothing() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_automation_track();
    let tempo = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    app.drop_on_track(track, DragPayload::AutomationFromLibrary(tempo), 0.0, true);
    assert!(app.tracks[track].automation_instances.is_empty());
    assert!(app.loaded_clip.is_none(), "the cursor does not carry it");
    // The click-to-place of a loaded tempo clip is refused too.
    app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Automation(
        tempo,
    )));
    let loaded = app.loaded_clip.clone().unwrap();
    app.stamp_clips(
        track,
        &loaded,
        &[0.0],
        crate::edit_history::GestureEdge::Instant,
    );
    assert!(app.tracks[track].automation_instances.is_empty());
}

#[test]
fn paste_follows_fits() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_automation_track();
    let knob = app.create_automation_clip(4.0);
    let tempo = library_clip(&mut app, TEMPO_CLIP, &[(0.0, 50.0), (4.0, 50.0)]);
    assert!(!app.clip_fits(crate::ClipRef::Automation(knob), &LaneOwner::TempoRow));
    assert!(app.clip_fits(crate::ClipRef::Automation(knob), &LaneOwner::Track(track)));
    assert!(!app.clip_fits(crate::ClipRef::Automation(tempo), &LaneOwner::Track(track)));
    assert!(app.clip_fits(crate::ClipRef::Automation(tempo), &LaneOwner::TempoRow));

    // A tempo clip on the clipboard never lands on the track, whatever row is focused.
    app.create_automation_instance(track, knob, 0.0);
    app.clip_selection
        .single(crate::app_clips::SelectedClipInstance::on_track(
            app.tracks[track].id,
            crate::ClipKind::Automation,
            app.tracks[track].automation_instances[0].id,
        ));
    app.automation_library
        .iter_mut()
        .find(|c| c.id == knob)
        .unwrap()
        .domain = crate::automation::ClipDomain::Tempo;
    assert_eq!(app.copy_selected_clips(), 1);
    assert_eq!(app.paste_clips_at_playhead(), (0, 1));
    assert_eq!(app.tracks[track].automation_instances.len(), 1);
}

#[test]
fn a_pasted_tempo_clip_goes_to_the_row_and_never_to_the_track_it_was_selected_on() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_automation_track();
    let knob = app.create_automation_clip(4.0);
    app.create_automation_instance(track, knob, 0.0);
    app.clip_selection
        .single(crate::app_clips::SelectedClipInstance::on_track(
            app.tracks[track].id,
            crate::ClipKind::Automation,
            app.tracks[track].automation_instances[0].id,
        ));
    // The clipboard holds a tempo clip (made one by changing the copied clip's kind).
    app.automation_library
        .iter_mut()
        .find(|c| c.id == knob)
        .unwrap()
        .domain = crate::automation::ClipDomain::Tempo;
    assert_eq!(app.copy_selected_clips(), 1);
    assert_eq!(
        app.paste_clips_at_playhead(),
        (0, 1),
        "a hidden row takes no paste"
    );
    app.set_tempo_row_shown(true);
    let (pasted, skipped) = app.paste_clips_at_playhead();
    assert_eq!((pasted, skipped), (1, 0));
    assert_eq!(app.tracks[track].automation_instances.len(), 1);
    assert_eq!(app.tempo_row.instances.len(), 1);
}

#[test]
fn undo_and_redo_bring_the_row_back_and_leave_the_clock_tempo_alone() {
    let mut app = SlimphonicApp::for_test();
    let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    app.push_app_undo();
    on_row(&mut app, ramp, 0.0);
    app.tempo_row.height = crate::track_layout::TrackHeight {
        state: crate::track_layout::HeightState::Collapsed,
        expanded_multiple: None,
    };
    assert_eq!(app.tempo_row.instances.len(), 1);
    app.undo();
    assert!(app.tempo_row.instances.is_empty());
    assert_eq!(
        app.tempo_row.height,
        crate::track_layout::TrackHeight::STANDARD
    );
    assert!(app.played_map().is_flat());
    app.redo();
    assert_eq!(app.tempo_row.instances.len(), 1);
    assert_eq!(
        app.tempo_row.height.state,
        crate::track_layout::HeightState::Collapsed
    );
    assert!(!app.played_map().is_flat());
}

#[test]
fn undo_does_not_bring_back_a_tempo_row_placement_of_a_forgotten_clip() {
    let mut app = SlimphonicApp::for_test();
    let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    on_row(&mut app, ramp, 0.0);
    app.push_app_undo();
    app.forget_discarded_clip(crate::ClipRef::Automation(ramp));
    app.undo();
    assert!(app.tempo_row.instances.is_empty());
}

#[test]
fn a_tempo_row_round_trips_through_the_project_file() {
    crate::settings::with_temp_config_home(|| {
        let dir = scratch_dir("round_trip");
        let mut app = SlimphonicApp::for_test();
        app.tempo_bpm = 110.0;
        let ramp = tempo_ramp(&mut app, 110.0, 160.0, 8.0);
        let slow = adjustment(&mut app, 0.7, 4.0);
        on_row(&mut app, ramp, 4.0);
        on_row(&mut app, slow, 20.0);
        app.tempo_row.shown = true;
        app.tempo_row.instances[1].placement.length =
            crate::clip_placement::PlacementLength::Pinned(2.0);
        app.tempo_row.height = crate::track_layout::TrackHeight {
            state: crate::track_layout::HeightState::Collapsed,
            expanded_multiple: None,
        };
        let map = app.played_map();
        app.save_project_as(dir.to_path_buf()).expect("save");

        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.to_path_buf()).expect("open");
        assert_eq!(
            reopened.status.text(),
            Some("Project ready."),
            "no warnings"
        );
        assert_eq!(reopened.tempo_row.instances.len(), 2);
        assert!(reopened.tempo_row.shown, "shown is saved");
        let kinds: Vec<(ClipDomain, ClipMode)> = reopened
            .tempo_row
            .instances
            .iter()
            .map(|i| {
                let c = reopened
                    .automation_library
                    .iter()
                    .find(|c| c.id == i.clip_id)
                    .unwrap();
                (c.domain, c.mode)
            })
            .collect();
        assert_eq!(kinds, [TEMPO_CLIP, ADJUSTMENT_CLIP]);
        assert_eq!(
            reopened.tempo_row.instances[1].placement,
            app.tempo_row.instances[1].placement
        );
        assert_eq!(
            reopened.tempo_row.height.state,
            crate::track_layout::HeightState::Collapsed
        );
        assert_eq!(reopened.played_map(), map);
    });
}

#[test]
fn a_project_without_a_row_saves_none_and_a_hidden_empty_row_is_not_saved() {
    crate::settings::with_temp_config_home(|| {
        let dir = scratch_dir("absent");
        let mut app = SlimphonicApp::for_test();
        app.tempo_row.shown = false;
        app.save_project_as(dir.to_path_buf()).expect("save");
        assert!(saved_machine(dir.path()).tempo_row.is_none());
        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.to_path_buf()).expect("open");
        assert!(reopened.tempo_row.instances.is_empty());
    });
}

#[test]
fn a_bad_file_loads_with_warnings_and_the_offending_instances_dropped() {
    crate::settings::with_temp_config_home(|| {
        let dir = scratch_dir("bad");
        let mut app = SlimphonicApp::for_test();
        let track = app.add_automation_track();
        let knob = app.create_automation_clip(4.0);
        app.create_automation_instance(track, knob, 0.0);
        let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
        let adj = adjustment(&mut app, 0.5, 4.0);
        on_row(&mut app, ramp, 0.0);
        on_row(&mut app, adj, 8.0);
        app.save_project_as(dir.to_path_buf()).expect("save");

        let mut placement = serde_json::Value::Null;
        edit_song(dir.path(), |json| {
            placement = json["tempo_instances"][0]["placement"].clone();
            json["tempo_instances"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"clip_id": knob, "placement": placement}));
            let clips = json["tempo_clips"].as_array_mut().unwrap();
            let adj_json = clips.iter_mut().find(|c| c["body"]["id"] == adj).unwrap();
            // JSON has no NaN, and a 1e999 fails the whole parse; a point off the axis is clamped.
            adj_json["body"]["points"][0]["value"] = serde_json::json!(5000.0);
        });
        // A tempo clip on a track lane, a knob clip on the row, a point far off its axis.
        let lane = crate::project::pieces::lane_file;
        crate::project::edit_track(dir.path(), 0, lane, |json: &mut serde_json::Value| {
            json["automation_instances"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"clip_id": ramp, "placement": placement}));
        });

        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.to_path_buf()).expect("open");
        let message = reopened.status.text().expect("warnings").to_string();
        assert!(
            message.contains("tempo or adjustment clip placement"),
            "{message}"
        );
        assert!(message.contains("knob clip"), "{message}");
        assert!(message.contains("point(s) dropped or clamped"), "{message}");
        assert_eq!(
            reopened.tempo_row.instances.len(),
            2,
            "the two good ones stay"
        );
        let track = reopened
            .tracks
            .iter()
            .find(|t| t.kind == crate::TrackKind::Automation)
            .unwrap();
        assert_eq!(track.automation_instances.len(), 1, "only the knob clip");
        let adj_loaded = reopened
            .automation_library
            .iter()
            .find(|c| c.id == adj)
            .unwrap();
        assert!(adj_loaded
            .points
            .iter()
            .all(|p| (0.0..=100.0).contains(&p.value)));
    });
}

#[test]
fn a_tempo_clip_of_an_unknown_mode_is_dropped_and_its_placement_waits() {
    crate::settings::with_temp_config_home(|| {
        let dir = scratch_dir("kind");
        let mut app = SlimphonicApp::for_test();
        let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
        on_row(&mut app, ramp, 0.0);
        app.save_project_as(dir.to_path_buf()).expect("save");
        edit_song(dir.path(), |json| {
            json["tempo_clips"][0]["body"]["mode"] = serde_json::json!("swing");
        });
        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.to_path_buf()).expect("open");
        assert!(reopened.automation_library.is_empty());
        assert_eq!(reopened.tempo_row.instances.len(), 1, "the placement waits");
        assert!(reopened.status.text().unwrap().contains("no clip mode"));
    });
}

#[test]
fn a_row_past_the_segment_limit_says_so_once_in_the_status_bar() {
    let mut app = SlimphonicApp::for_test();
    let zigzag: Vec<(f32, f32)> = (0..=300)
        .map(|i| (i as f32 * 0.25, if i % 2 == 0 { 0.0 } else { 100.0 }))
        .collect();
    let clip = library_clip(&mut app, TEMPO_CLIP, &zigzag);
    for p in &mut app
        .automation_library
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap()
        .points
    {
        p.tension = 0.9;
    }
    on_row(&mut app, clip, 0.0);
    app.refresh_tempo_row();
    assert!(app.status.text().unwrap().contains("too many changes"));
    app.status.clear();
    app.refresh_tempo_row();
    assert!(app.status.text().is_none(), "said once");
}

/// The side file of the song saved in `dir`.
fn saved_machine(dir: &std::path::Path) -> crate::project::pieces::Machine {
    crate::project::read_piece(&crate::project::machine_path(dir))
}

/// Edits the saved Song piece in place.
fn edit_song(dir: &std::path::Path, edit: impl FnOnce(&mut serde_json::Value)) {
    crate::project::edit_piece(&dir.join(crate::project::pieces::SONG_FILE), edit);
}

#[test]
fn an_empty_shown_row_is_saved_and_reopens_shown() {
    crate::settings::with_temp_config_home(|| {
        let dir = scratch_dir("empty_shown");
        let mut app = SlimphonicApp::for_test();
        app.tempo_row.shown = true;
        app.save_project_as(dir.to_path_buf()).expect("save");
        assert!(saved_machine(dir.path()).tempo_row.is_some());
        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.to_path_buf()).expect("open");
        assert!(reopened.tempo_row.shown);
    });
}

#[test]
fn hiding_the_row_keeps_its_clips_playing() {
    let mut app = SlimphonicApp::for_test();
    let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    on_row(&mut app, ramp, 0.0);
    app.set_tempo_row_shown(true);
    let map = app.played_map();
    app.set_tempo_row_shown(false);
    assert!(!app.tempo_row_shown());
    assert!(!app.played_map().is_flat());
    assert_eq!(app.played_map(), map);
}

#[test]
fn undo_does_not_flip_show_tempo_row() {
    let mut app = SlimphonicApp::for_test();
    app.add_tempo_clip_at(0.0);
    app.set_tempo_row_shown(true);
    app.undo();
    assert!(
        app.tempo_row.instances.is_empty(),
        "the placement was undone"
    );
    assert!(app.tempo_row.shown, "the toggle is not an undo step");
    app.redo();
    assert!(app.tempo_row.shown);
}

fn row_selected(app: &SlimphonicApp) -> usize {
    app.clip_selection
        .iter()
        .filter(|sel| sel.owner == crate::app_clips::SelectionOwner::TempoRow)
        .count()
}

#[test]
fn select_all_skips_a_hidden_row_and_hiding_drops_its_clips_from_the_selection() {
    let mut app = SlimphonicApp::for_test();
    let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    on_row(&mut app, ramp, 0.0);
    app.select_all_clips();
    assert_eq!(row_selected(&app), 0, "hidden: not selected");
    app.set_tempo_row_shown(true);
    app.select_all_clips();
    assert_eq!(row_selected(&app), 1);
    app.set_tempo_row_shown(false);
    assert_eq!(row_selected(&app), 0, "hiding prunes the selection");
}

#[test]
fn select_all_then_hide_then_delete_leaves_the_tempo_clips() {
    let mut app = SlimphonicApp::for_test();
    let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    on_row(&mut app, ramp, 0.0);
    app.set_tempo_row_shown(true);
    app.select_all_clips();
    app.set_tempo_row_shown(false);
    app.delete_selected_clips();
    assert_eq!(app.tempo_row.instances.len(), 1);
}

use crate::automation::lfo::{LfoGenerator, LfoRate};

/// A generated clip on the row, as the Browser template's drop makes it.
fn lfo_on_row(app: &mut SlimphonicApp, beat: f32) -> u64 {
    app.drop_on_tempo_row(DragPayload::NewLfoMacher, beat, false);
    app.tempo_row.instances.last().expect("placed").clip_id
}

fn library_of(app: &SlimphonicApp, id: u64) -> &crate::automation::AutomationLibraryClip {
    app.automation_library.iter().find(|c| c.id == id).unwrap()
}

fn set_rate(app: &mut SlimphonicApp, id: u64, rate: LfoRate) {
    let bar = app.bar_beats();
    let clip = app
        .automation_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap();
    let mut lfo = clip.generator().unwrap().clone();
    lfo.rate = rate;
    clip.set_generator(lfo, bar);
}

#[test]
fn a_generated_clip_dropped_on_the_tempo_row_lands_locked_to_multiply() {
    let mut app = SlimphonicApp::for_test();
    let id = lfo_on_row(&mut app, 4.0);
    let clip = library_of(&app, id);
    assert!(clip.is_generated());
    assert_eq!((clip.domain, clip.mode), ADJUSTMENT_CLIP);
    assert_eq!(app.tempo_row.instances[0].placement.start_beat, 4.0);
    let offers = crate::automation::mode_offers(clip.domain, true, &[LaneOwner::TempoRow]);
    assert_eq!(offers.modes, [ClipMode::Multiply]);
    // The same library clip dropped again is accepted; a knob-domain LFO-macher is refused.
    app.drop_on_tempo_row(DragPayload::AutomationFromLibrary(id), 20.0, false);
    assert_eq!(app.tempo_row.instances.len(), 2);
    let track = app.add_automation_track();
    let knob = app.create_generated_automation_clip(LfoGenerator::default());
    app.create_automation_instance(track, knob, 0.0);
    app.drop_on_tempo_row(DragPayload::AutomationFromLibrary(knob), 40.0, false);
    assert_eq!(
        app.tempo_row.instances.len(),
        2,
        "a knob-domain clip is refused"
    );
}

#[test]
fn the_tempo_lfo_renders_at_the_start_tempo_and_two_frames_publish_the_same_map_generation() {
    let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    app.tempo_bpm = 100.0;
    let id = lfo_on_row(&mut app, 0.0);
    set_rate(&mut app, id, LfoRate::Hz(2.0));
    let frame = |app: &mut SlimphonicApp| {
        app.refresh_generated_automation();
        app.refresh_tempo_row();
        let audio = app.audio.as_ref().unwrap();
        audio.publish_map(app.played_map());
        audio.map_generation()
    };
    let first = frame(&mut app);
    assert_eq!(frame(&mut app), first, "no render-map loop");
    // The row plays the render made at the start tempo.
    let clip = library_of(&app, id);
    let length = clip.length_beats;
    let at_start = clip.points_at(length, 100.0);
    assert_eq!(app.placed_tempo_row().adjustments[0].points, at_start);
}

#[test]
fn a_rate_change_recompiles_the_tempo_map() {
    let mut app = SlimphonicApp::for_test();
    app.tempo_bpm = 100.0;
    let id = lfo_on_row(&mut app, 0.0);
    set_rate(
        &mut app,
        id,
        LfoRate::Synced(crate::automation::lfo::Division::BAR),
    );
    let key = app.tempo_row_key(100.0);
    assert_eq!(key, app.tempo_row_key(100.0), "a frame without a change");
    let before = app.played_map();
    set_rate(&mut app, id, LfoRate::Hz(3.0));
    assert_ne!(key, app.tempo_row_key(100.0));
    assert_ne!(before, app.played_map());
}

#[test]
fn the_compile_key_does_not_render_the_lfo() {
    let mut app = SlimphonicApp::for_test();
    let id = lfo_on_row(&mut app, 0.0);
    // The drop's own render is dropped, then the key is asked for many times.
    app.automation_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap()
        .set_generator(LfoGenerator::default(), 4.0);
    assert_eq!(library_of(&app, id).rendered_count(), 0);
    for _ in 0..5 {
        app.tempo_row_key(120.0);
    }
    assert_eq!(
        library_of(&app, id).rendered_count(),
        0,
        "the key renders nothing"
    );
}

#[test]
fn past_1024_segments_the_status_bar_says_so() {
    let mut app = SlimphonicApp::for_test();
    let id = lfo_on_row(&mut app, 0.0);
    set_rate(&mut app, id, LfoRate::Hz(20.0));
    app.tempo_row.instances[0].placement.length =
        crate::clip_placement::PlacementLength::Pinned(400.0);
    app.refresh_tempo_row();
    let said = app.status.text().unwrap_or_default().to_string();
    assert!(said.contains("too many changes"), "{said}");
}

#[test]
fn a_generated_tempo_clip_round_trips_through_the_project_file() {
    crate::settings::with_temp_config_home(|| {
        let dir = scratch_dir("lfo_round_trip");
        let mut app = SlimphonicApp::for_test();
        app.tempo_bpm = 110.0;
        let id = lfo_on_row(&mut app, 8.0);
        set_rate(&mut app, id, LfoRate::Hz(1.5));
        let map = app.played_map();
        app.save_project_as(dir.to_path_buf()).expect("save");

        let mut reopened = SlimphonicApp::for_test();
        reopened.open_project(dir.to_path_buf()).expect("open");
        assert_eq!(reopened.status.text(), Some("Project ready."));
        let clip = library_of(&reopened, id);
        assert_eq!((clip.domain, clip.mode), ADJUSTMENT_CLIP);
        assert_eq!(clip.generator().unwrap().rate, LfoRate::Hz(1.5));
        assert_eq!(reopened.tempo_row.instances.len(), 1);
        assert_eq!(reopened.played_map(), map);

        // A tempo generator in any other mode is still refused; its placement waits.
        edit_song(dir.path(), |json| {
            json["tempo_clips"][0]["body"]["mode"] = serde_json::json!("absolute");
        });
        let mut refused = SlimphonicApp::for_test();
        refused.open_project(dir.to_path_buf()).expect("open");
        assert!(refused.automation_library.is_empty());
        assert_eq!(refused.tempo_row.instances.len(), 1);
        assert!(refused
            .status
            .text()
            .unwrap()
            .contains("carried an LFO-macher"));
    });
}

/// A tempo clip selected on the shown row, as the Tracks pane would leave it.
fn selected_tempo_clip(app: &mut SlimphonicApp) {
    app.set_tempo_row_shown(true);
    let ramp = tempo_ramp(app, 100.0, 200.0, 4.0);
    on_row(app, ramp, 1.0);
    let instance = app.tempo_row.instances[0].id;
    app.clip_selection
        .single(crate::app_clips::SelectedClipInstance::on_tempo_row(
            instance,
        ));
}

#[test]
fn the_keys_leave_a_selected_tempo_clip_alone_while_the_tempo_comes_from_outside() {
    let mut app = SlimphonicApp::for_test();
    selected_tempo_clip(&mut app);
    assert_eq!(app.copy_selected_clips(), 1);
    app.tempo_row.from_outside = true;
    let mark = app.undo_mark();
    assert_eq!(app.paste_clips_at_playhead(), (0, 1));
    assert!(!app.delete_selected_clips());
    assert!(!app.duplicate_selected_clip());
    assert!(!app.nudge_selected_clips(0.25));
    assert_eq!(app.copy_selected_clips(), 0);
    assert!(!app.rename_selection());
    assert!(app.renames.clip_rename.target().is_none());
    assert_eq!(app.tempo_row.instances.len(), 1);
    assert_eq!(app.tempo_row.instances[0].start_beat, 1.0);
    assert!(!app.made_step_since(mark));
    assert_eq!(app.clip_selection.len(), 1, "it stays selected");
}

#[test]
fn a_selected_tempo_clip_is_edited_by_key_in_internal_mode() {
    let mut app = SlimphonicApp::for_test();
    selected_tempo_clip(&mut app);
    assert!(app.nudge_selected_clips(0.25));
    assert_eq!(app.tempo_row.instances[0].start_beat, 1.25);
    assert!(app.delete_selected_clips());
    assert!(app.tempo_row.instances.is_empty());
}

#[test]
fn a_sample_clip_dragged_across_a_tempo_change_snaps_by_the_end_it_lands_with() {
    let mut app = SlimphonicApp::for_test();
    let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    on_row(&mut app, ramp, 1.0);
    let track = app.add_track(crate::InstrumentKind::Sample);
    let path = crate::app_samples::sample_clip_instance_tests::temp_wav("snap_tempo", 44100, 44100);
    app.create_sample_instance(track, &path, 0.0);
    let id = app.tracks[track].sample_instances[0].id;
    app.tracks[track].sample_instances[0].placement.length =
        crate::clip_placement::PlacementLength::Pinned(1.3);
    let probe = app.tracks[track]
        .clip_instance_copy(crate::ClipKind::Sample, id)
        .unwrap();
    let landed = probe.drawn_length_at(12.0, &app.clip_libraries());
    // Raw start a little past where the end would sit on the grid line at 12.
    let raw = 12.0 - landed + 0.02;
    app.move_sample_instance(track, id, track, raw, true);
    let i = &app.tracks[track].sample_instances[0];
    let end = i.start_beat + i.length_beats(&app.sample_library, &app.project_map());
    assert!(
        (end - 12.0).abs() < 1e-3,
        "the clip ends at {end}, not on the grid line"
    );
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_sample_clip_straddling_a_tempo_step_lands_with_its_end_on_the_line() {
    use crate::clip_mix::ClipStretch::{Off, ToTempo};
    for (case, factor, stretch) in [
        ("up", 1.4, Off),
        ("down", 0.8, Off),
        ("to tempo", 1.4, ToTempo),
    ] {
        let mut app = SlimphonicApp::for_test();
        let step = adjustment(&mut app, factor, 100.0);
        on_row(&mut app, step, 8.0);
        app.grid_division = 1;
        let track = app.add_track(crate::InstrumentKind::Sample);
        let path = crate::app_samples::sample_clip_instance_tests::temp_wav("step", 44100, 44100);
        app.create_sample_instance(track, &path, 0.0);
        let id = app.tracks[track].sample_instances[0].id;
        app.tracks[track].sample_instances[0].stretch = stretch;
        app.tracks[track].sample_instances[0].placement.length =
            crate::clip_placement::PlacementLength::Pinned(9.7);
        let map = app.project_map();
        let secs = crate::time::seconds_at_beat(9.7, map.bpm_at(0.0));
        // The end sits 0.3 beat past the line at 12, the start farther from its own: the end wins.
        let raw = map.beat_before(12.0, secs) as f32 + 0.3;
        app.move_sample_instance(track, id, track, raw, true);
        let i = &app.tracks[track].sample_instances[0];
        let end = i.start_beat + i.length_beats(&app.sample_library, &map);
        assert!(
            i.start_beat < 8.0 && end > 8.0,
            "{case}: straddles at {}",
            i.start_beat
        );
        assert!((end - 12.0).abs() < 1e-3, "{case}: ends at {end}");
        std::fs::remove_file(&path).ok();
    }
}

#[test]
fn a_sample_clip_nudged_across_a_tempo_change_keeps_its_trim_and_length_in_seconds() {
    let mut app = SlimphonicApp::for_test();
    let ramp = tempo_ramp(&mut app, 100.0, 200.0, 4.0);
    on_row(&mut app, ramp, 1.0);
    let track = app.add_track(crate::InstrumentKind::Sample);
    let path =
        crate::app_samples::sample_clip_instance_tests::temp_wav("nudge_tempo", 44100, 44100);
    app.create_sample_instance(track, &path, 0.0);
    let id = app.tracks[track].sample_instances[0].id;
    let placement = &mut app.tracks[track].sample_instances[0].placement;
    placement.trim_start = 0.5;
    placement.length = crate::clip_placement::PlacementLength::Pinned(1.0);
    app.clip_selection
        .replace(vec![crate::app_clips::SelectedClipInstance::on_track(
            app.tracks[track].id,
            crate::ClipKind::Sample,
            id,
        )]);
    let map = app.project_map();
    let secs = |app: &SlimphonicApp| {
        let p = &app.tracks[track].sample_instances[0].placement;
        let bpm = map.bpm_at(f64::from(p.start_beat));
        (
            crate::time::seconds_at_beat(f64::from(p.trim_start), bpm),
            crate::time::seconds_at_beat(f64::from(p.effective_length(0.0)), bpm),
        )
    };
    let before = secs(&app);
    assert!(app.nudge_selected_clips(10.0));
    let after = secs(&app);
    assert!((before.0 - after.0).abs() < 1e-6 && (before.1 - after.1).abs() < 1e-6);
    assert_ne!(
        app.tracks[track].sample_instances[0].placement.trim_start,
        0.5
    );
    std::fs::remove_file(&path).ok();
}
