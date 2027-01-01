//! The Listen tool in the Tracks pane through real frames: a held press on a lane plays from
//! its snapped beat and the release puts everything back, and no primary gesture edits.

use super::central_panel_smoke_tests::{clips_on_three_tracks, layout_at, view_of};
use super::cut_tool_tests::{frame, point, press_at, press_drag, sorted_starts, LEFT};
use super::*;
use crate::app_listen::ListenPress;
use crate::audio_backend::fake::FakeBackend;
use crate::ui::widgets::EditTool;

const RIGHT: egui::PointerButton = egui::PointerButton::Secondary;
const NONE: egui::Modifiers = egui::Modifiers::NONE;

/// Three tracks with a 2-beat clip at each `(track, start)`, `tool` selected, laid out.
fn rig(tool: EditTool, placements: &[(usize, f32)]) -> (SlimphonicApp, egui::Context) {
    let (mut app, ctx, _) = clips_on_three_tracks(placements);
    app.loaded_clip = None;
    app.tracks_view.tool = tool;
    layout_at(&mut app, &ctx, 1200.0);
    (app, ctx)
}

#[test]
fn a_held_press_on_a_lane_plays_from_its_snapped_beat_and_the_release_puts_everything_back() {
    let (mut app, ctx) = rig(EditTool::Listen, &[(0, 0.0)]);
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    app.audio = Some(crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap());
    app.playhead_beats = 5.0;
    let start = app.transport_start;
    let at = point(view_of(&app), &ctx, 1, 4.1);
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: LEFT,
        pressed,
        modifiers: NONE,
    };
    let t = ctx.input(|i| i.time) + 1.0;
    frame(
        &mut app,
        &ctx,
        t,
        NONE,
        vec![egui::Event::PointerMoved(at), button(true)],
    );
    driver.pump(256);
    frame(&mut app, &ctx, t + 0.1, NONE, Vec::new());
    assert!(app.playing, "a held press plays");
    let beat = app.audio.as_ref().unwrap().playhead_beats();
    assert!(
        (4.0..4.1).contains(&beat),
        "from the grid line left of 4.1, at {beat}"
    );
    frame(&mut app, &ctx, t + 0.2, NONE, vec![button(false)]);
    frame(&mut app, &ctx, t + 0.3, NONE, Vec::new());
    assert!(!app.playing);
    assert_eq!((app.playhead_beats, app.transport_start), (5.0, start));
    assert_eq!(app.selection, crate::Selection::None);
}

#[test]
fn under_listen_no_primary_press_selects_moves_or_stamps() {
    let (mut app, ctx) = rig(EditTool::Listen, &[(0, 0.0)]);
    app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(
        app.midi_library[0].id,
    )));
    let view = view_of(&app);
    let at = |row, beat| point(view, &ctx, row, beat);
    press_drag(&mut app, &ctx, (at(0, 1.0), at(0, 5.0)), LEFT, NONE);
    press_drag(&mut app, &ctx, (at(1, 0.5), at(2, 6.0)), LEFT, NONE);
    press_at(&mut app, &ctx, at(2, 3.0), LEFT);
    assert_eq!(sorted_starts(&app, 0), [0.0], "the clip stayed");
    assert!(app.clip_selection.is_empty() && app.selection == crate::Selection::None);
    assert_eq!(super::central_panel_smoke_tests::placement_count(&app), 1);
}

/// An automation track with a three-point clip, its middle point's menu opened by a
/// shift+right-click and "Delete" clicked: how many points the clip has left.
fn points_left_after_a_menu_delete(app: &mut SlimphonicApp, ctx: &egui::Context) -> usize {
    let track = app.add_automation_track();
    let clip_id = app.create_automation_clip(4.0);
    app.create_automation_instance(track, clip_id, 0.0);
    let new_point = |id, time_beats, value| crate::automation::AutomationPoint {
        id,
        time_beats,
        value,
        tension: 0.0,
    };
    let clip = app
        .automation_library
        .iter_mut()
        .find(|c| c.id == clip_id)
        .unwrap();
    clip.points = vec![
        new_point(1, 0.0, 40.0),
        new_point(2, 2.0, 60.0),
        new_point(3, 4.0, 40.0),
    ];
    clip.next_point_id = 4;
    layout_at(app, ctx, 1200.0);
    let view = view_of(app);
    let lane = crate::ui::tracks::TracksLayoutProbe::last(ctx).rows[track].1;
    let mut time = ctx.input(|i| i.time) + 1.0;
    let mut step = |app: &mut SlimphonicApp, mods, events| {
        time += 0.05;
        frame(app, ctx, time, mods, events)
    };
    let shift = egui::Modifiers::SHIFT;
    let button = |pos, button, pressed, modifiers| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    };
    // On the point itself: a press above it opens the clip's menu, which then covers the point.
    let map = AutomationLaneMap::new(clip_box(lane, lane.left(), lane.right()), 0.0, 4.0);
    let at = egui::pos2(point(view, ctx, track, 2.0).x, map.value_to_y(60.0));
    step(app, shift, vec![egui::Event::PointerMoved(at)]);
    step(app, shift, vec![button(at, RIGHT, true, shift)]);
    step(app, shift, vec![button(at, RIGHT, false, shift)]);
    let out = step(app, NONE, Vec::new());
    let delete = crate::ui::panel_probe::find_text(&out.shapes, "Delete")
        .expect("the point menu opened")
        .center();
    step(app, NONE, vec![egui::Event::PointerMoved(delete)]);
    step(app, NONE, vec![button(delete, LEFT, true, NONE)]);
    step(app, NONE, vec![button(delete, LEFT, false, NONE)]);
    step(app, NONE, Vec::new());
    app.automation_library
        .iter()
        .find(|c| c.id == clip_id)
        .unwrap()
        .points
        .len()
}

#[test]
fn a_right_click_on_a_clip_or_a_point_menu_pick_does_the_same_under_listen_as_under_edit() {
    let outcome = |tool| {
        let (mut app, ctx) = rig(tool, &[(0, 0.0)]);
        let at = point(view_of(&app), &ctx, 0, 1.0);
        press_at(&mut app, &ctx, at, RIGHT);
        let clip = (sorted_starts(&app, 0), app.dialogs.clip_menu.is_some());
        (clip, points_left_after_a_menu_delete(&mut app, &ctx))
    };
    let edit = outcome(EditTool::Edit);
    assert_ne!(
        edit.0,
        (vec![0.0], false),
        "the right button does something"
    );
    assert_eq!(edit.1, 2, "the menu's Delete removed the middle point");
    assert_eq!(outcome(EditTool::Listen), edit);
}

#[test]
fn a_press_on_a_frozen_lane_plays_only_under_listen() {
    for (tool, plays) in [(EditTool::Edit, false), (EditTool::Listen, true)] {
        let (mut app, ctx) = rig(tool, &[(0, 0.0), (1, 0.0)]);
        app.tracks[1].frozen = Some(crate::Frozen::stub());
        let (backend, driver) = FakeBackend::new((48_000, 48_000));
        app.audio = Some(crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap());
        let at = point(view_of(&app), &ctx, 1, 1.0);
        let t = ctx.input(|i| i.time) + 1.0;
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: LEFT,
            pressed,
            modifiers: NONE,
        };
        frame(
            &mut app,
            &ctx,
            t,
            NONE,
            vec![egui::Event::PointerMoved(at), button(true)],
        );
        assert_eq!(app.tracks_view.listening.is_some(), plays, "{tool:?}");
        driver.pump(256);
        frame(&mut app, &ctx, t + 0.1, NONE, Vec::new());
        assert_eq!(app.playing, plays, "{tool:?}");
    }
}

/// A Sample track (row 3) with a 4-beat clip from beat 2 trimmed by a beat at +6 dB, and its
/// rendered audio cached; with `top`, a second clip over it from beat 3 at 0 dB.
fn sample_rig(
    top: bool,
) -> (
    SlimphonicApp,
    egui::Context,
    crate::audio_backend::fake::FakeDriver,
) {
    let (mut app, ctx) = rig(EditTool::Listen, &[(0, 0.0)]);
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    app.audio = Some(crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap());
    let idx = app.add_track(crate::InstrumentKind::Sample);
    let wav =
        crate::app_samples::sample_clip_instance_tests::temp_wav("listen_clip", 48_000, 480_000);
    let sample_id = app.create_sample_instance(idx, &wav, 2.0).unwrap();
    if top {
        app.create_sample_instance(idx, &wav, 3.0);
    }
    let _ = std::fs::remove_file(&wav);
    let laid = [(4.0, 6.0), (3.0, 0.0)];
    for (inst, (length, gain_db)) in app.tracks[idx].sample_instances.iter_mut().zip(laid) {
        inst.placement.length = crate::clip_placement::PlacementLength::Pinned(length);
        inst.gain_db = gain_db;
    }
    app.tracks[idx].sample_instances[0].placement.trim_start = 1.0;
    let key = crate::decoded_audio::ClipAudioKey::plain(sample_id);
    let buffer = std::sync::Arc::new(crate::audio::AudioBuffer {
        // A ramp: frame `f` holds f * 1e-6, so what plays says where in the file it came from.
        samples: (0..960_000).map(|i| (i / 2) as f32 * 1e-6).collect(),
        frames: 480_000,
    });
    app.clip_audio.cache.insert(key, 48_000, buffer);
    layout_at(&mut app, &ctx, 1200.0);
    (app, ctx, driver)
}

/// Presses on `row` at `beat` (`false` releases it) and returns the next 64k-frame output block,
/// interleaved stereo: the first 1.4 s of what the press plays.
fn listen_heard(
    (app, ctx, driver): (
        &mut SlimphonicApp,
        &egui::Context,
        &crate::audio_backend::fake::FakeDriver,
    ),
    row: usize,
    beat: f32,
    down: bool,
) -> Vec<f32> {
    // A block before, so the master's own gain ramp has settled.
    driver.pump(256);
    let at = point(view_of(app), ctx, row, beat);
    let t = ctx.input(|i| i.time) + 1.0;
    let button = egui::Event::PointerButton {
        pos: at,
        button: LEFT,
        pressed: down,
        modifiers: NONE,
    };
    let moved = egui::Event::PointerMoved(at);
    frame(
        app,
        ctx,
        t,
        NONE,
        if down {
            vec![moved, button]
        } else {
            vec![button]
        },
    );
    driver.pump(65_536);
    driver.output()
}

/// The ramp fixture's value `frame` frames after `source_frame`, times `gain`.
fn ramp_at(source_frame: usize, frame: usize, gain: f32) -> f32 {
    (source_frame + frame) as f32 * 1e-6 * gain
}

#[test]
fn a_held_press_on_a_trimmed_sample_clip_plays_its_span_alone_from_the_press_and_the_release_stops_it(
) {
    let (mut app, ctx, driver) = sample_rig(false);
    // The fader at half and the pan hard left: heard as the track, not as the Preview knob.
    app.tracks[3].track.set_output_gain(50.0);
    app.tracks[3].track.set_pan(0.0);
    // 4.1 snaps to 4.0: two beats (48_000 frames at 120 bpm) into a clip trimmed by 24_000.
    let out = listen_heard((&mut app, &ctx, &driver), 3, 4.1, true);
    let want = ramp_at(72_000, 1_000, crate::clip_mix::gain_linear(6.0) * 0.5);
    assert!(
        (out[2_000] - want).abs() < 1e-4,
        "{} for {want}",
        out[2_000]
    );
    assert!(out[2_001].abs() < 1e-9, "hard left: {}", out[2_001]);
    assert!(
        // The master stage adds a few frames of delay.
        out[2 * 48_100..].iter().all(|&s| s == 0.0),
        "ends with the clip"
    );
    assert!(!app.playing && app.audio.as_ref().unwrap().playhead_beats() == 0.0);
    assert!(app.tracks_view.listening.is_some());
    let released = listen_heard((&mut app, &ctx, &driver), 3, 4.1, false);
    assert!(released.iter().all(|&s| s == 0.0));
}

#[test]
fn listen_plays_a_silent_clip_alone() {
    let (mut app, _ctx, driver) = sample_rig(false);
    app.tracks[3].sample_instances[0].plays = false;
    let id = app.tracks[3].sample_instances[0].id;
    let clip = Some((3, crate::ClipKind::Sample, id));
    app.start_listening(crate::app_listen::ListenPress { beat: 4.0, clip });
    driver.pump(4_096);
    assert!(driver.output().iter().any(|&s| s > 0.01));
}

#[test]
fn a_listen_from_the_middle_of_a_clip_ramps_in_and_follows_its_fade_out() {
    let (mut app, ctx, driver) = sample_rig(false);
    app.tracks[3].sample_instances[0].fade_out.manual_secs = Some(1.0);
    // Two beats in: the last second of the clip is its fade-out, 72_000 frames into the file.
    let out = listen_heard((&mut app, &ctx, &driver), 3, 4.1, true);
    let gain = crate::clip_mix::gain_linear(6.0) * crate::audio::pan_law(0.5).0;
    let fade = |f: usize| out[2 * f] / ramp_at(72_000, f, gain);
    assert!(fade(60) < 0.6, "the start ramps in: {}", fade(60));
    assert!(fade(1_000) > 0.9, "{}", fade(1_000));
    assert!((0.3..0.8).contains(&fade(24_000)), "{}", fade(24_000));
    assert!(fade(47_999) < 0.01, "{}", fade(47_999));
}

#[test]
fn a_listen_on_a_long_clip_renders_a_second_at_the_press_and_the_rest_a_chunk_a_frame() {
    let (mut app, ctx, driver) = sample_rig(false);
    app.tracks[3].sample_instances[0].placement.length =
        crate::clip_placement::PlacementLength::Pinned(8.0);
    let out = listen_heard((&mut app, &ctx, &driver), 3, 4.1, true);
    assert!(
        out[2 * 47_990] != 0.0 && out[2 * 48_100] == 0.0,
        "one second, then a gap"
    );
    // The next frame renders the half second after it, the file's frame 120_000 on, unramped.
    let t = ctx.input(|i| i.time) + 0.1;
    frame(&mut app, &ctx, t, NONE, Vec::new());
    driver.pump(256);
    let gain = crate::clip_mix::gain_linear(6.0) * crate::audio::pan_law(0.5).0;
    let want = ramp_at(120_000, 200, gain);
    let got = driver.output()[400];
    assert!((got - want).abs() < 1e-4, "{got} for {want}");
}

#[test]
fn a_press_on_overlapping_sample_clips_plays_the_one_on_top_and_a_frozen_one_the_song() {
    let (mut app, ctx, driver) = sample_rig(true);
    let heard = listen_heard((&mut app, &ctx, &driver), 3, 4.1, true);
    // The clip drawn on top: one beat (24_000 frames) into it, at the centred track's level.
    let want = ramp_at(24_000, 1_000, crate::audio::pan_law(0.5).0);
    assert!(
        (heard[2_000] - want).abs() < 1e-4,
        "{} for {want}",
        heard[2_000]
    );
    listen_heard((&mut app, &ctx, &driver), 3, 4.1, false);
    // Listen is no edit: a Lane another holds still plays its clip.
    let held = crate::project::pieces::PieceName::Lane(app.tracks[3].id);
    app.save.locks.others.insert(held, "studio-pc".into());
    assert_eq!(listen_heard((&mut app, &ctx, &driver), 3, 4.1, true), heard);
    listen_heard((&mut app, &ctx, &driver), 3, 4.1, false);
    let frozen = app.tracks.len() - 1;
    app.tracks[frozen].frozen = Some(crate::Frozen::stub());
    for row in [3, 0] {
        listen_heard((&mut app, &ctx, &driver), row, 4.1, true);
        assert!(
            app.tracks_view.listen_feed.is_none() && app.playing,
            "row {row} plays the song"
        );
        listen_heard((&mut app, &ctx, &driver), row, 4.1, false);
    }
}

/// The note events track `row` was sent, as `(on, pitch)`.
fn heard(app: &SlimphonicApp, row: usize) -> Vec<(bool, u8)> {
    use crate::live_events::LiveEvent::{NoteOffVelocity, NoteOn};
    std::iter::from_fn(|| app.tracks[row].track.pop_live_event())
        .filter_map(|e| match e {
            NoteOn { note, .. } => Some((true, note)),
            NoteOffVelocity { note, .. } => Some((false, note)),
            _ => None,
        })
        .collect()
}

/// Notes 60..=63 on beats 0, 1, 2, 3.5 of the clip placed at `rows`' starts, each placement
/// trimmed to 3 beats; presses `row`'s at `beat`.
fn press_midi(rows: &[(usize, f32)], row: usize, beat: f32) -> (SlimphonicApp, egui::Context) {
    let (mut app, ctx) = rig(EditTool::Listen, rows);
    for (n, at) in [0.0, 1.0, 2.0, 3.5].into_iter().enumerate() {
        app.midi_library[0].notes.push(crate::midi_clip::MidiNote {
            id: n as u64 + 1,
            note: 60 + n as u8,
            start_beat: at,
            length_beats: 0.5,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
    }
    for t in &mut app.tracks {
        for inst in &mut t.midi_instances {
            inst.placement.length = crate::clip_placement::PlacementLength::Pinned(3.0);
        }
    }
    let id = app.tracks[row].midi_instances[0].id;
    app.start_listening(ListenPress {
        beat,
        clip: Some((row, crate::ClipKind::Midi, id)),
    });
    (app, ctx)
}

#[test]
fn a_press_on_a_midi_clip_plays_its_notes_from_the_press_to_its_end_alone_and_the_release_ends_them(
) {
    let (mut app, ctx) = press_midi(&[(0, 4.0)], 0, 5.0);
    let ctx_step = egui::Context::default();
    for dt in [0.1, 1.0, 1.0] {
        app.ui_time += dt;
        app.step_clip_preview(&ctx_step);
    }
    assert_eq!(
        heard(&app, 0),
        [(true, 61), (false, 61), (true, 62), (false, 62)],
        "from the press to the span's end, then silence while held"
    );
    assert!(!app.playing && app.playhead_beats == 0.0 && app.tracks_view.listening.is_some());
    let id = app.tracks[0].midi_instances[0].id;
    let clip = Some((0, crate::ClipKind::Midi, id));
    app.tracks_view.listening = None;
    app.start_listening(ListenPress { beat: 5.0, clip });
    app.ui_time += 0.1;
    app.step_clip_preview(&ctx_step);
    app.update_listening(&ctx);
    assert_eq!(
        heard(&app, 0),
        [(true, 61), (false, 61)],
        "the release ends what sounds"
    );
    assert!(app.tracks_view.listening.is_none() && app.clip_preview.is_none());
}

#[test]
fn a_midi_clip_pressed_on_its_second_track_sounds_there_and_not_on_the_first() {
    let (mut app, _) = press_midi(&[(0, 0.0), (1, 0.0)], 1, 0.0);
    app.ui_time += 0.1;
    app.step_clip_preview(&egui::Context::default());
    assert_eq!(heard(&app, 1), [(true, 60)]);
    assert!(heard(&app, 0).is_empty());
}

#[test]
fn a_midi_note_held_at_the_press_sounds_from_it_to_its_own_end_and_one_that_ended_does_not() {
    // The clip starts at beat `at`: note 60 spans at..+0.5, 61 +1..+2.5 (made longer), 62
    // +2..+2.5. Past beat 2048 a small fraction of a beat rounds away in `f32`.
    for at in [4.0, 4096.0] {
        let (mut app, _) = press_midi(&[(0, at)], 0, at);
        app.midi_library[0].notes[1].length_beats = 1.5;
        app.tracks_view.listening = None;
        let id = app.tracks[0].midi_instances[0].id;
        app.start_listening(ListenPress {
            beat: at + 1.25,
            clip: Some((0, crate::ClipKind::Midi, id)),
        });
        let held = app.clip_preview.as_ref().unwrap().player.notes.notes.iter();
        let held: Vec<_> = held
            .map(|n| (n.note.note, n.note.start_beat, n.note.length_beats))
            .collect();
        assert!(held.contains(&(61, at + 1.25, 1.25)), "{held:?}");
        let ctx = egui::Context::default();
        for dt in [0.1, 1.0, 1.0] {
            app.ui_time += dt;
            app.step_clip_preview(&ctx);
        }
        let mut heard = heard(&app, 0);
        heard.sort();
        assert_eq!(
            heard,
            [(false, 61), (false, 62), (true, 61), (true, 62)],
            "at {at}: 61 from the press and 60 never"
        );
    }
}
