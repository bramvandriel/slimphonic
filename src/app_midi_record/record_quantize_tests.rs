//! Test-only: the record quantize (the Play helpers' Strength) through the recorder: the clips
//! made on Stop as played, then moved in a second undo step, and the running take heard moved.

use crate::live_events::{CapturedEvent, LiveEvent};
use crate::loop_range::LoopRange;
use crate::midi_clip::{MidiNote, NoteExpressionKind};
use crate::SlimphonicApp;

use super::midi_record_tests::{at_frame, feed_with_turns};

fn event(lane: u64, event: LiveEvent, song_beat: f64) -> CapturedEvent {
    CapturedEvent {
        event,
        lane,
        device: 1,
        channel: 0,
        song_beat,
        frame_clock: 0,
        playing: true,
    }
}

fn on(note: u8) -> LiveEvent {
    LiveEvent::NoteOn {
        note,
        velocity: 90,
        channel: 0,
    }
}

fn off(note: u8) -> LiveEvent {
    LiveEvent::NoteOff { note, channel: 0 }
}

/// Runs `test` on an app with one focused Instrument track, Record on and playing, the Top
/// menu's grid at `division`, the meter `num/den`, Grid assist `assist` and `strength`. In a
/// temporary settings home: the Play helpers save.
fn with_rig(
    division: u32,
    (num, den): (u32, u32),
    assist: bool,
    strength: f32,
    test: impl FnOnce(&mut SlimphonicApp, u64),
) {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_empty_instrument_track();
        app.tracks[idx].name = "Keys".to_string();
        let lane = app.tracks[idx].id;
        app.grid_division = division;
        app.time_sig_num = num;
        app.time_sig_den = den;
        app.play_helpers.set_grid_assist(assist).unwrap();
        app.play_helpers.set_strength(strength, false).unwrap();
        app.recording = true;
        app.playing = true;
        app.update_midi_recording();
        test(&mut app, lane);
    });
}

fn feed(app: &mut SlimphonicApp, events: &[CapturedEvent]) {
    // Played in the single pass of a loop that never turned.
    for e in events {
        app.record_captured(*e, &Default::default());
    }
}

fn stop(app: &mut SlimphonicApp) {
    app.playing = false;
    app.update_midi_recording();
}

/// The notes of the clip on track `idx`'s first placement: key, song start, length.
fn song_notes(app: &SlimphonicApp, idx: usize) -> Vec<(u8, f64, f32)> {
    let inst = &app.tracks[idx].midi_instances[0];
    let clip = app
        .midi_library
        .iter()
        .find(|c| c.id == inst.midi_id)
        .unwrap();
    let origin = f64::from(inst.start_beat);
    let mut notes: Vec<_> = clip
        .notes
        .iter()
        .map(|n| (n.note, origin + f64::from(n.start_beat), n.length_beats))
        .collect();
    notes.sort_by_key(|n| n.0);
    notes
}

fn clip_notes(app: &SlimphonicApp) -> Vec<MidiNote> {
    app.midi_library[0].notes.to_vec()
}

/// Where a key lands in its step, as a share of the step, and its target as a share: the four
/// zones of the plan's table (late for the step, early and late for the centre, early for the
/// next step).
const ZONES: [(f64, f64); 4] = [(0.25, 0.0), (0.4375, 0.5), (0.5625, 0.5), (0.875, 1.0)];

const LENGTH: f32 = 0.375;

/// A grid, a meter and four steps of one bar, one key per zone: the 7/8 bar at a 1-beat grid
/// ends in its short step (10..10.5).
struct GridCase {
    division: u32,
    meter: (u32, u32),
    steps: [(f64, f64); 4],
}

const CASES: [GridCase; 4] = [
    GridCase {
        division: 1,
        meter: (4, 4),
        steps: [(8.0, 9.0), (9.0, 10.0), (10.0, 11.0), (11.0, 12.0)],
    },
    GridCase {
        division: 4,
        meter: (4, 4),
        steps: [(8.0, 8.25), (8.25, 8.5), (8.5, 8.75), (8.75, 9.0)],
    },
    GridCase {
        division: 1,
        meter: (7, 8),
        steps: [(7.0, 8.0), (8.0, 9.0), (9.0, 10.0), (10.0, 10.5)],
    },
    GridCase {
        division: 4,
        meter: (7, 8),
        steps: [(7.0, 7.25), (7.25, 7.5), (7.5, 7.75), (7.75, 8.0)],
    },
];

/// The played beat and the target of zone `k` in `step`.
fn zone_key((start, end): (f64, f64), k: usize) -> (f64, f64) {
    let (position, target) = ZONES[k];
    (
        start + (end - start) * position,
        start + (end - start) * target,
    )
}

/// One key per zone, key `60 + k` in zone `k`, each `LENGTH` long; Stop.
fn record_the_four_zones(app: &mut SlimphonicApp, lane: u64, case: &GridCase) {
    for (k, step) in case.steps.iter().enumerate() {
        let (played, _) = zone_key(*step, k);
        let key = 60 + k as u8;
        feed(
            app,
            &[
                event(lane, on(key), played),
                event(lane, off(key), played + f64::from(LENGTH)),
            ],
        );
    }
    stop(app);
}

#[test]
fn every_zone_moves_the_recorded_note_by_the_strength_on_both_grids_and_meters() {
    for case in &CASES {
        for strength in [1.0, 0.5, 0.0] {
            with_rig(case.division, case.meter, true, strength, |app, lane| {
                let before = app.undo.undo_stack.len();
                record_the_four_zones(app, lane, case);
                let label = format!("1/{} {:?} at {strength}", case.division, case.meter);
                let steps = if strength > 0.0 { 2 } else { 1 };
                assert_eq!(app.undo.undo_stack.len(), before + steps, "{label}");
                let origin = f64::from(app.tracks[0].midi_instances[0].start_beat);
                for (k, (key, start, length)) in song_notes(app, 0).into_iter().enumerate() {
                    let (played, target) = zone_key(case.steps[k], k);
                    let expected = played + (target - played) * f64::from(strength);
                    assert_eq!(key, 60 + k as u8);
                    assert!((start - expected).abs() < 1e-6, "{label} zone {k}: {start}");
                    assert_eq!(length, LENGTH, "{label} zone {k}: the length stands");
                    if strength == 0.0 {
                        let as_played = clip_notes(app)[k].start_beat;
                        assert_eq!(as_played, (played - origin) as f32, "{label}: bit for bit");
                    }
                }
            });
        }
    }
}

#[test]
fn at_full_strength_a_held_key_is_recorded_where_it_was_heard_and_a_late_one_on_its_target() {
    use crate::grid_assist;
    use crate::time_signature::TimeSignature;
    for case in &CASES {
        with_rig(case.division, case.meter, true, 1.0, |app, lane| {
            record_the_four_zones(app, lane, case);
            let meter = TimeSignature::new(case.meter.0, case.meter.1);
            for (k, (_, start, _)) in song_notes(app, 0).into_iter().enumerate() {
                let (played, target) = zone_key(case.steps[k], k);
                let position = grid_assist::position_in_step(played, case.division, meter);
                let held = grid_assist::held(position);
                assert_eq!(held, k == 1 || k == 3, "zone {k}: held only when early");
                // The live hold sounds a held key on its target, a late one at once.
                let heard = if held {
                    grid_assist::target_beat(played, case.division, meter)
                } else {
                    played
                };
                if held {
                    assert_eq!(start, heard, "zone {k}: recorded where it was heard");
                } else {
                    assert_ne!(heard, target);
                }
                assert_eq!(start, target, "zone {k}: on its target");
            }
        });
    }
}

/// Played at 75 % swing a quarter-grid key just after the swung offbeat sixteenth (4.375) is
/// judged as written (4.30, late for 4.25), recorded on 4.25 un-swung, and played back swung on
/// 4.375 again.
#[test]
fn in_a_swung_project_the_recorded_note_is_the_unswung_target_and_plays_swung() {
    with_rig(4, (4, 4), true, 1.0, |app, lane| {
        app.swing = crate::swing::Swing::STRAIGHT.with_amount(75.0).unwrap();
        feed(
            app,
            &[event(lane, on(60), 4.40), event(lane, off(60), 4.45)],
        );
        stop(app);
        let notes = song_notes(app, 0);
        assert!((notes[0].1 - 4.25).abs() < 1e-6, "{notes:?}");
        app.publish_midi_notes(4.0);
        let published: Vec<f32> = app.tracks[0]
            .track
            .midi_notes
            .with_published(|s| s.notes().iter().map(|n| n.start_beat).collect());
        assert!((published[0] - 4.375).abs() < 1e-5, "{published:?}");
    });
}

#[test]
fn one_undo_gives_the_take_as_played_and_a_second_removes_it() {
    with_rig(1, (4, 4), true, 1.0, |app, lane| {
        let before = app.undo.undo_stack.len();
        feed(
            app,
            &[
                event(lane, on(60), 5.25),
                event(lane, off(60), 5.75),
                event(lane, on(62), 6.875),
                event(lane, off(62), 7.0),
            ],
        );
        stop(app);
        assert_eq!(app.undo.undo_stack.len(), before + 2);
        assert_eq!(
            app.status.text(),
            Some("Keys take 1 on the grid at 100 % (Undo: as played)"),
            "one line for both steps"
        );
        let quantized = clip_notes(app);
        let starts: Vec<f32> = quantized.iter().map(|n| n.start_beat).collect();
        assert_eq!(starts, [1.0, 3.0]);
        app.undo();
        let as_played = clip_notes(app);
        assert_eq!(as_played.len(), 2);
        assert_eq!(
            (as_played[0].start_beat, as_played[0].length_beats),
            (1.25, 0.5)
        );
        assert_eq!(
            (as_played[1].start_beat, as_played[1].length_beats),
            (2.875, 0.125)
        );
        for (q, p) in quantized.iter().zip(&as_played) {
            assert_eq!(
                MidiNote {
                    start_beat: p.start_beat,
                    ..q.clone()
                },
                *p,
                "only the start differs"
            );
        }
        app.undo();
        assert!(app.midi_library.is_empty());
        assert!(app.tracks[0].midi_instances.is_empty());
        app.redo();
        assert_eq!(clip_notes(app), as_played);
        app.redo();
        assert_eq!(clip_notes(app), quantized);
    });
}

#[test]
fn notes_on_target_assist_off_or_strength_zero_push_exactly_one_step() {
    let played_off_grid = [(60, 5.25), (62, 6.875)];
    let cases = [
        ("on target", true, 1.0, [(60, 5.0), (62, 6.5)]),
        ("assist off", false, 1.0, played_off_grid),
        ("strength 0", true, 0.0, played_off_grid),
    ];
    for (label, assist, strength, keys) in cases {
        with_rig(1, (4, 4), assist, strength, |app, lane| {
            let before = app.undo.undo_stack.len();
            for (key, beat) in keys {
                feed(
                    app,
                    &[
                        event(lane, on(key), beat),
                        event(lane, off(key), beat + 0.25),
                    ],
                );
            }
            stop(app);
            assert_eq!(app.undo.undo_stack.len(), before + 1, "{label}");
            assert_eq!(app.status.text(), Some("Keys take 1"), "{label}");
            let starts: Vec<f64> = song_notes(app, 0).iter().map(|n| n.1).collect();
            assert_eq!(starts, keys.map(|k| k.1), "{label}: as played");
        });
    }
}

#[test]
fn the_running_take_is_heard_moved_and_the_clip_made_on_stop_agrees() {
    with_rig(1, (4, 4), true, 0.5, |app, lane| {
        feed(
            app,
            &[
                event(lane, on(60), 9.25),
                event(lane, off(60), 9.5),
                event(lane, on(62), 10.875),
                event(lane, off(62), 11.0),
            ],
        );
        let quantize = app.record_quantize();
        let heard: Vec<(u8, f32, f32)> = app
            .takes
            .running_take_notes(lane, quantize)
            .iter()
            .map(|n| (n.note, n.start_beat, n.length_beats))
            .collect();
        assert_eq!(heard, [(60, 9.125, 0.25), (62, 10.9375, 0.125)]);
        let as_played: Vec<f32> = app
            .takes
            .running_take_notes(lane, None)
            .iter()
            .map(|n| n.start_beat)
            .collect();
        assert_eq!(as_played, [9.25, 10.875], "the take keeps them as played");
        stop(app);
        let made: Vec<(u8, f32, f32)> = song_notes(app, 0)
            .into_iter()
            .map(|(key, start, length)| (key, start as f32, length))
            .collect();
        assert_eq!(made, heard);
    });
}

/// Loop 8..12 on a 1-beat grid: key 60, early for the range end (11.875), is closed at the
/// wrap and recorded on the range start, the clip's (8..12) first beat, where the live hold
/// sounded it after the wrap; key 62, late just after the range start (8.25), is pulled back to
/// 8 in its own pass. The running take after the wrap is heard the same.
#[test]
fn a_target_on_the_loop_end_lands_on_the_range_start_and_one_on_the_start_stays() {
    with_rig(1, (4, 4), true, 1.0, |app, lane| {
        app.song_loop.range = LoopRange::new(8.0, 12.0);
        feed_with_turns(
            app,
            &[
                at_frame(10, event(lane, on(60), 11.875)),
                at_frame(150, event(lane, off(60), 8.125)),
                at_frame(160, event(lane, on(62), 8.25)),
                at_frame(170, event(lane, off(62), 8.5)),
            ],
            &[100],
        );
        let heard: Vec<(u8, f32, f32)> = app
            .takes
            .running_take_notes(lane, app.record_quantize())
            .iter()
            .map(|n| (n.note, n.start_beat, n.length_beats))
            .collect();
        assert_eq!(heard, [(60, 8.0, 0.125), (62, 8.0, 0.25)]);
        stop(app);
        let inst = &app.tracks[0].midi_instances[0];
        assert_eq!(inst.start_beat, 8.0, "the clip is the range");
        assert_eq!(song_notes(app, 0), [(60, 8.0, 0.125), (62, 8.0, 0.25)]);
    });
}

/// Loop 8.25..12.25, off the 1-beat grid: a key at 8.3, late for 8, is pulled back across the
/// range start and lands as far before the range end, on 12.0, where the loop plays beat 8's
/// moment.
#[test]
fn a_note_pulled_back_across_an_off_grid_range_start_lands_that_far_before_its_end() {
    with_rig(1, (4, 4), true, 1.0, |app, lane| {
        app.song_loop.range = LoopRange::new(8.25, 12.25);
        feed_with_turns(
            app,
            &[
                at_frame(10, event(lane, on(64), 12.0)),
                at_frame(20, event(lane, off(64), 12.125)),
                at_frame(150, event(lane, on(60), 8.3125)),
                at_frame(160, event(lane, off(60), 8.5)),
            ],
            &[100],
        );
        stop(app);
        let notes = song_notes(app, 0);
        assert_eq!(notes[0], (60, 12.0, 0.1875), "{notes:?}");
    });
}

#[test]
fn a_moved_note_keeps_its_expression_points_offsets_from_its_start() {
    with_rig(1, (4, 4), true, 1.0, |app, lane| {
        let pressure = |value| LiveEvent::NoteExpression {
            note: 60,
            channel: 0,
            kind: NoteExpressionKind::Pressure,
            value,
        };
        feed(
            app,
            &[
                event(lane, on(60), 5.25),
                event(lane, pressure(0.5), 5.375),
                event(lane, pressure(0.875), 5.5),
                event(lane, off(60), 5.75),
            ],
        );
        stop(app);
        let quantized = clip_notes(app);
        app.undo();
        let as_played = clip_notes(app);
        assert_eq!(quantized[0].start_beat, 1.0);
        assert_eq!(as_played[0].start_beat, 1.25);
        assert!(!as_played[0].expressions.is_empty());
        assert_eq!(quantized[0].expressions, as_played[0].expressions);
        let offsets: Vec<f32> = quantized[0].expressions[0]
            .points
            .iter()
            .map(|p| p.offset_beats)
            .collect();
        assert_eq!(offsets.last(), Some(&0.25), "{offsets:?}");
    });
}

#[test]
fn every_lane_of_a_multi_device_take_is_moved_in_the_same_second_step() {
    with_rig(1, (4, 4), true, 1.0, |app, lane| {
        let other = app.add_empty_instrument_track();
        app.tracks[other].name = "Bass".to_string();
        let bass = app.tracks[other].id;
        app.selection = crate::Selection::single(lane);
        app.midi.plug_for_test(&["Pad:Pad MIDI 1 20:0"]);
        app.apply_claim_action(crate::midi::routing::ClaimAction {
            track_id: bass,
            device: crate::midi::DeviceId::new("Pad:Pad MIDI 1"),
            on: true,
        });
        let before = app.undo.undo_stack.len();
        let bass_event = |e, beat| CapturedEvent {
            device: 2,
            ..event(bass, e, beat)
        };
        let events = [
            event(lane, on(60), 5.25),
            bass_event(on(40), 5.875),
            event(lane, off(60), 5.5),
            bass_event(off(40), 6.5),
        ];
        feed(app, &events);
        stop(app);
        assert_eq!(app.undo.undo_stack.len(), before + 2);
        assert_eq!(song_notes(app, 0), [(60, 5.0, 0.25)]);
        assert_eq!(song_notes(app, other), [(40, 6.0, 0.625)]);
        app.undo();
        assert_eq!(song_notes(app, 0), [(60, 5.25, 0.25)]);
        assert_eq!(song_notes(app, other), [(40, 5.875, 0.625)]);
    });
}
