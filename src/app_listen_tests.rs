//! The Listen tool's transport: what a press starts and refuses, what ends it, and what the
//! transport gets back, on the fake audio backend.

use crate::app_inputs::take_tests::{app_with_armed_track, FakeCapture};
use crate::app_listen::ListenPress;
use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::loop_range::TransportStart;
use crate::midi_sync::{MidiSync, MidiSyncSettings, SyncMode};
use crate::ui::widgets::EditTool;
use crate::{ArmState, SlimphonicApp};
use eframe::egui;

const BEFORE: TransportStart = TransportStart {
    start_beat: 2.0,
    at_start_position: false,
};

/// A stopped app in the Listen tool with an unarmed Recording track, its playhead at 5 and a
/// start position that is not the song start.
fn rig() -> (SlimphonicApp, FakeDriver, egui::Context) {
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let (mut app, idx) = app_with_armed_track("listen");
    app.audio = Some(crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap());
    app.set_track_arm(idx, ArmState::Off);
    app.tracks[idx].track.set_input(Some(FakeCapture::new()));
    app.tracks_view.tool = EditTool::Listen;
    app.playhead_beats = 5.0;
    app.transport_start = BEFORE;
    (app, driver, egui::Context::default())
}

/// One frame of the per-frame pass with `events`.
fn frame(app: &mut SlimphonicApp, ctx: &egui::Context, events: Vec<egui::Event>) {
    frame_with(
        app,
        ctx,
        egui::RawInput {
            events,
            ..Default::default()
        },
    );
}

fn frame_with(app: &mut SlimphonicApp, ctx: &egui::Context, input: egui::RawInput) {
    let _ =
        crate::headless_frame::run_frame(ctx, input, |ui| app.update_listening(&ui.ctx().clone()));
}

fn button(pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: egui::pos2(10.0, 10.0),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// The press is down and the song plays from beat 4.
fn listening() -> (SlimphonicApp, FakeDriver, egui::Context) {
    listening_from(BEFORE)
}

/// `listening` with the start position `before` in force when the press began.
fn listening_from(before: TransportStart) -> (SlimphonicApp, FakeDriver, egui::Context) {
    let (mut app, driver, ctx) = rig();
    app.transport_start = before;
    frame(&mut app, &ctx, vec![button(true)]);
    app.start_listening(ListenPress::song(4.0));
    assert!(app.playing && app.tracks_view.listening.is_some());
    driver.pump(256);
    frame(&mut app, &ctx, Vec::new());
    assert!(app.playing, "a held press keeps listening");
    (app, driver, ctx)
}

#[test]
fn a_listen_press_plays_from_its_beat_and_its_end_puts_back_the_playhead_and_start_position() {
    for at_start_position in [false, true] {
        let before = TransportStart {
            at_start_position,
            ..BEFORE
        };
        let (mut app, driver, ctx) = listening_from(before);
        let engine_beat = app.audio.as_ref().unwrap().playhead_beats();
        assert!(
            (4.0..4.1).contains(&engine_beat),
            "plays from 4, at {engine_beat}"
        );
        assert_eq!(app.transport_start.start_beat, 2.0, "{at_start_position}");
        frame(&mut app, &ctx, vec![button(false)]);
        driver.pump(256);
        assert!(!app.playing, "{at_start_position}");
        assert_eq!(app.playhead_beats, 5.0, "{at_start_position}");
        assert_eq!(app.transport_start, before);
        app.stop_all();
        app.stop_all();
        assert_eq!(
            app.playhead_beats, 0.0,
            "Stop twice still lands on the song start"
        );
    }
}

#[test]
fn space_during_a_listen_from_the_start_position_stops_once_like_a_stop_from_play() {
    let (mut app, _driver, ctx) = listening_from(TransportStart {
        at_start_position: true,
        ..BEFORE
    });
    app.toggle_playback_by_space();
    frame(&mut app, &ctx, Vec::new());
    assert!(!app.playing && app.tracks_view.listening.is_none());
    assert_eq!(app.playhead_beats, 2.0);
    assert_eq!(
        app.transport_start,
        TransportStart {
            start_beat: 2.0,
            at_start_position: true,
        }
    );
}

#[test]
fn a_listen_ending_leaves_a_parked_clip_play_alone() {
    let (mut app, _driver, ctx) = listening();
    app.clip_play_parked = Some(7);
    frame(&mut app, &ctx, vec![button(false)]);
    assert!(!app.playing);
    assert_eq!(app.clip_play_parked, Some(7));
}

#[test]
fn a_track_armed_with_the_daw_does_not_start_a_take_under_a_listen() {
    let (mut app, _driver, _ctx) = rig();
    app.set_track_arm(app.tracks.len() - 1, ArmState::WithDaw);
    app.start_listening(ListenPress::song(4.0));
    assert!(app.playing && app.tracks_view.listening.is_some());
    app.update_recording();
    assert!(!app.takes.take_running());
}

#[test]
fn a_press_while_the_song_plays_or_a_take_would_start_is_refused_with_a_status_line() {
    type Change = fn(&mut SlimphonicApp);
    let cases: [(&str, Change, &str); 3] = [
        (
            "playing",
            |a| a.begin_playing(),
            "Listen works while the song is stopped",
        ),
        (
            "recording",
            |a| a.recording = true,
            "Listen does not work while recording",
        ),
        (
            "an armed track",
            |a| a.set_track_arm(a.tracks.len() - 1, ArmState::ArmedForPlay),
            "Listen does not work while a track is armed to record",
        ),
    ];
    for (name, change, says) in cases {
        let (mut app, _driver, _ctx) = rig();
        change(&mut app);
        let was_playing = app.playing;
        app.start_listening(ListenPress::song(4.0));
        assert!(app.tracks_view.listening.is_none(), "{name}");
        assert_eq!(app.playing, was_playing, "{name}");
        assert_eq!(app.status.text(), Some(says), "{name}");
        assert!(!app.takes.take_running(), "{name}: no take");
    }
}

#[test]
fn an_armed_track_refuses_a_song_press_but_not_a_clip_press_which_starts_no_transport() {
    let (mut app, _driver, _ctx) = rig();
    app.set_track_arm(app.tracks.len() - 1, ArmState::ArmedForPlay);
    let clip = Some((0, crate::ClipKind::Sample, 0));
    app.start_listening(ListenPress { beat: 4.0, clip });
    assert!(app.tracks_view.listening.is_some() && app.status.text().is_none());
    app.tracks_view.listening = None;
    app.start_listening(ListenPress::song(4.0));
    assert!(app.tracks_view.listening.is_none() && !app.playing);
    assert!(app.status.text().unwrap().contains("armed"));
}

#[test]
fn every_end_trigger_stops_and_restores_and_a_transport_command_only_drops_the_state() {
    type Change = fn(&mut SlimphonicApp);
    let key = |pressed| egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    // (name, change to the app, events of the ending frame, whether Stop's own landing wins)
    let cases: [(&str, Change, Vec<egui::Event>, bool); 5] = [
        ("button up", |_| {}, vec![button(false)], false),
        (
            "focus lost",
            |_| {},
            vec![egui::Event::WindowFocused(false)],
            false,
        ),
        (
            "tool changed",
            |a| a.tracks_view.tool = EditTool::Edit,
            Vec::new(),
            false,
        ),
        ("escape", |_| {}, vec![key(true)], false),
        (
            "a transport command",
            |a| a.toggle_playback_by_space(),
            Vec::new(),
            true,
        ),
    ];
    for (name, change, events, command_won) in cases {
        let (mut app, _driver, ctx) = listening();
        change(&mut app);
        let input = egui::RawInput {
            events,
            focused: name != "focus lost",
            ..Default::default()
        };
        frame_with(&mut app, &ctx, input);
        assert!(!app.playing, "{name}");
        assert!(app.tracks_view.listening.is_none(), "{name}");
        // Stop's own landing: the start position 2, which it keeps as the new start position.
        let (playhead, start) = if command_won {
            (
                2.0,
                TransportStart {
                    start_beat: 2.0,
                    at_start_position: true,
                },
            )
        } else {
            (5.0, BEFORE)
        };
        assert_eq!(app.playhead_beats, playhead, "{name}");
        assert_eq!(app.transport_start, start, "{name}");
    }
}

#[test]
fn a_listen_sends_no_midi_clock() {
    let (mut app, driver, ctx) = rig();
    let audio = app.audio.as_ref().unwrap();
    audio.set_midi_clock_out_enabled(true);
    let queue = audio.midi_clock_out_queue();
    app.start_listening(ListenPress::song(4.0));
    driver.pump_blocks(4, 1024);
    frame(&mut app, &ctx, Vec::new());
    assert!(app.tracks_view.listening.is_none(), "the press is over");
    driver.pump_blocks(4, 1024);
    frame(&mut app, &ctx, Vec::new());
    driver.pump_blocks(4, 1024);
    let first = queue.pop();
    assert!(first.is_none(), "{first:?}");
    assert!(app.start_engine_playing());
    driver.pump_blocks(2, 1024);
    assert!(queue.pop().is_some(), "a normal Play sends its Start");
}

#[test]
fn a_listen_ignores_a_followed_clock() {
    let (mut app, _driver, _ctx) = rig();
    app.midi_sync = MidiSync::new(MidiSyncSettings {
        mode: SyncMode::FollowClock,
        ..Default::default()
    });
    app.start_listening(ListenPress::song(4.0));
    assert!(app.tracks_view.listening.is_some(), "no refusal");
    let shared = crate::midi_sync::FollowShared::default();
    shared.commands.lock().unwrap().extend([
        crate::midi_sync::FollowCommand::SongPosition(16),
        crate::midi_sync::FollowCommand::Stop,
    ]);
    app.follow_clock_frame(&shared);
    assert!(app.playing && app.tracks_view.listening.is_some());
    assert!(shared.take_commands().is_empty(), "dropped, not kept");
}
