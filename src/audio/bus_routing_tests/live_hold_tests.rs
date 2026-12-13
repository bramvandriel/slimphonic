//! The live hold (`midi_stage::LiveHold`) in `TrackHandle::drain_live_events_filtered`: a live
//! note-on the block's rule holds back comes out later, its off and its per-note expressions
//! by as much, so the note keeps its length; controllers and pitch bend are never delayed; with
//! no rule and nothing held every event goes out at once, as before. The rule is first the
//! test's (`live_events::set_test_hold`, `HoldRule::test`), then Grid assist's own
//! (`live_events::GridHold`), published as `EngineShared::grid_assist`.
//! 120 BPM at 48 kHz.

use super::midi_stage_tests::group_chain_tests::group_of;
use super::midi_stage_tests::{note_delay_slot, playing, tone_track, transposer, NOTE_DELAY};
use super::note_timing_tests::{CallRecorder, Calls};
use super::*;
use crate::live_events::{
    set_test_hold, BlockCapture, GridHold, HoldRule, LiveEvent, LiveSource, LiveTiming,
};
use crate::midi_clip::NoteExpressionKind;
use crate::note_log::TapKind;

/// The harness's block.
const BLOCK: u64 = 256;
/// A direct drain's block.
const FRAMES: u64 = 512;
/// When the block before a direct drain started: an event `ms` milliseconds after it lands
/// `ms * 48` frames into the drained block.
const PREV: u64 = 5_000_000_000;
const MS: u64 = 1_000_000;

/// A key on a hardware device: what the hold may hold.
const KEYS: LiveSource = LiveSource {
    device: 1,
    ..LiveSource::NONE
};

/// What an instrument heard: the kind, the key (the controller of a CC), the output frame.
type Heard = (TapKind, u8, u64);

fn recording(id: u64) -> (Arc<TrackHandle>, Calls) {
    let calls = Calls::default();
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(CallRecorder {
        calls: calls.clone(),
        flags: 0,
    })));
    (track, calls)
}

fn on(note: u8) -> LiveEvent {
    LiveEvent::NoteOn {
        note,
        velocity: 100,
        channel: 0,
    }
}

fn off(note: u8) -> LiveEvent {
    LiveEvent::NoteOff { note, channel: 0 }
}

fn expression(note: u8, kind: NoteExpressionKind) -> LiveEvent {
    LiveEvent::NoteExpression {
        note,
        channel: 0,
        kind,
        value: 0.5,
    }
}

/// The calls since the last take, at output frames from `start`, the first frame of the block
/// they came in; empties `calls`.
fn take(calls: &Calls, start: u64) -> Vec<Heard> {
    calls
        .lock_ignore_poison()
        .drain(..)
        .map(|(e, _)| (e.kind, e.key, start + u64::from(e.offset_frames)))
        .collect()
}

/// `take`, the notes only.
fn take_notes(calls: &Calls, start: u64) -> Vec<Heard> {
    take(calls, start)
        .into_iter()
        .filter(|(kind, _, _)| matches!(kind, TapKind::NoteOn | TapKind::NoteOff))
        .collect()
}

// ---- Direct drains: block `n` is `FRAMES` frames from output frame `n * FRAMES` ----

/// Pushes `event` from `source`, `ms` milliseconds into the previous block.
fn press(track: &TrackHandle, event: LiveEvent, ms: u64, source: LiveSource) {
    track.live_events.push_at(event, PREV + ms * MS, source);
}

/// Drains `track`'s ring as block `n` by `rule` into its instrument; what it heard.
fn drain(
    track: &TrackHandle,
    calls: &Calls,
    n: u64,
    rule: HoldRule,
    dropouts: &DropoutCounters,
) -> Vec<Heard> {
    let timing = LiveTiming {
        prev_block_start_ns: PREV,
        sample_rate: 48_000,
        frames: FRAMES as usize,
    };
    let capture = BlockCapture {
        frame_clock: n * FRAMES,
        hold: rule,
        ..BlockCapture::NONE
    };
    {
        let mut slot = track.instrument.lock_for_test();
        track.drain_live_events(slot.as_mut().unwrap().as_mut(), &timing, &capture, dropouts);
    }
    take(calls, n * FRAMES)
}

// ---- The harness: the rule set for every block the callback builds on this thread ----

/// Holds by `rule` until dropped.
struct Rule;

impl Rule {
    fn set(rule: fn(u32) -> u32) -> Self {
        set_test_hold(Some(rule));
        Rule
    }
}

impl Drop for Rule {
    fn drop(&mut self) {
        set_test_hold(None);
    }
}

/// Pushes `event` to land on the first frame of the next harness block.
fn press_first(track: &TrackHandle, event: LiveEvent, source: LiveSource) {
    track.live_events.push_at(event, 1, source);
}

/// Pushes `event` to land on the last frame of the next harness block (not the first one the
/// harness renders, which has no block before it to time against).
fn press_last(track: &TrackHandle, event: LiveEvent, source: LiveSource) {
    track.live_events.push_at(event, u64::MAX, source);
}

/// A playing harness counting its blocks.
struct Rig {
    harness: MixHarness,
    blocks: std::cell::Cell<u64>,
}

impl Rig {
    fn new(tracks: Vec<Arc<TrackHandle>>) -> Self {
        Self {
            harness: playing(tracks),
            blocks: Default::default(),
        }
    }

    /// Renders one block; its first output frame.
    fn render(&self) -> u64 {
        let start = self.blocks.get() * BLOCK;
        self.harness.render_block();
        self.blocks.set(self.blocks.get() + 1);
        start
    }

    /// Renders one block; the notes `calls` got in it.
    fn notes(&self, calls: &Calls) -> Vec<Heard> {
        let start = self.render();
        take_notes(calls, start)
    }
}

#[test]
fn a_held_note_on_comes_out_shifted_and_its_off_and_expressions_follow_by_as_much_while_controllers_are_not_delayed(
) {
    let (track, calls) = recording(1);
    let dropouts = DropoutCounters::default();
    let rule = HoldRule::test(|_| 300);
    press(&track, on(60), 2, KEYS);
    press(
        &track,
        expression(60, NoteExpressionKind::Pressure),
        3,
        KEYS,
    );
    press(
        &track,
        LiveEvent::ControlChange { cc: 1, value: 5 },
        4,
        KEYS,
    );
    press(&track, LiveEvent::PitchBend(9000), 5, KEYS);
    assert_eq!(
        drain(&track, &calls, 0, rule, &dropouts),
        [
            (TapKind::ControlChange, 1, 192),
            (TapKind::PitchBend, 0, 240),
            (TapKind::NoteOn, 60, 96 + 300),
            (
                TapKind::Expression(NoteExpressionKind::Pressure),
                60,
                144 + 300
            ),
        ]
    );
    press(
        &track,
        expression(60, NoteExpressionKind::Brightness),
        1,
        KEYS,
    );
    press(&track, off(60), 2, KEYS);
    assert_eq!(
        drain(&track, &calls, 1, rule, &dropouts),
        [
            (
                TapKind::Expression(NoteExpressionKind::Brightness),
                60,
                560 + 300
            ),
            (TapKind::NoteOff, 60, 608 + 300),
        ],
        "the note keeps its length, 608 - 96"
    );
    assert_eq!(dropouts.midi_events_dropped.load(Ordering::Relaxed), 0);
}

#[test]
fn a_note_the_rule_sends_at_once_is_not_delayed_and_a_source_without_a_device_is_never_held() {
    let (track, calls) = recording(1);
    let dropouts = DropoutCounters::default();
    // Offsets below 200 sound at once, the rest 300 frames later.
    let rule = HoldRule::test(|offset| if offset < 200 { 0 } else { 300 });
    press(&track, on(60), 2, KEYS);
    press(&track, on(61), 5, LiveSource::NONE);
    press(&track, on(62), 5, LiveSource::clip_alone(true));
    press(&track, on(63), 5, KEYS);
    assert_eq!(
        drain(&track, &calls, 0, rule, &dropouts),
        [
            (TapKind::NoteOn, 60, 96),
            (TapKind::NoteOn, 61, 240),
            (TapKind::NoteOn, 62, 240),
        ]
    );
    for (note, source) in [
        (60, KEYS),
        (61, LiveSource::NONE),
        (62, LiveSource::clip_alone(true)),
        (63, KEYS),
    ] {
        press(&track, off(note), 1, source);
    }
    assert_eq!(
        drain(&track, &calls, 1, rule, &dropouts),
        [
            (TapKind::NoteOn, 63, 540),
            (TapKind::NoteOff, 60, 560),
            (TapKind::NoteOff, 61, 560),
            (TapKind::NoteOff, 62, 560),
            (TapKind::NoteOff, 63, 560 + 300),
        ]
    );
}

#[test]
fn a_rule_that_holds_nothing_sends_every_event_as_no_rule_does() {
    let heard = |rule: HoldRule| {
        let (track, calls) = recording(1);
        for (ms, event) in [
            (1, on(60)),
            (2, expression(60, NoteExpressionKind::Tuning)),
            (3, LiveEvent::ControlChange { cc: 7, value: 9 }),
            (4, LiveEvent::PitchBend(100)),
            (5, off(60)),
            (6, on(61)),
        ] {
            press(&track, event, ms, KEYS);
        }
        // Every call with its flags and `live`, so not through `drain`'s `take`.
        let timing = LiveTiming {
            prev_block_start_ns: PREV,
            sample_rate: 48_000,
            frames: FRAMES as usize,
        };
        let capture = BlockCapture {
            hold: rule,
            ..BlockCapture::NONE
        };
        let mut slot = track.instrument.lock_for_test();
        let dropouts = DropoutCounters::default();
        track.drain_live_events(
            slot.as_mut().unwrap().as_mut(),
            &timing,
            &capture,
            &dropouts,
        );
        drop(slot);
        let calls = calls.lock_ignore_poison().clone();
        calls
    };
    assert_eq!(heard(HoldRule::test(|_| 0)), heard(HoldRule::NONE));
}

#[test]
fn a_key_sent_at_once_is_not_delayed_at_its_off_by_a_shift_an_earlier_note_of_it_left() {
    let (track, calls) = recording(1);
    let dropouts = DropoutCounters::default();
    let held = HoldRule::test(|_| 300);
    press(&track, on(60), 1, KEYS);
    press(&track, on(61), 1, KEYS);
    assert_eq!(
        drain(&track, &calls, 0, held, &dropouts),
        [(TapKind::NoteOn, 60, 348), (TapKind::NoteOn, 61, 348)]
    );
    // Their offs in a block with no rule and nothing held go out at once, and read no shift.
    press(&track, off(60), 1, KEYS);
    press(&track, off(61), 1, KEYS);
    assert_eq!(
        drain(&track, &calls, 1, HoldRule::NONE, &dropouts),
        [(TapKind::NoteOff, 60, 560), (TapKind::NoteOff, 61, 560)]
    );
    // Keys down while stopped: no rule, so they sound at once.
    press(&track, on(60), 1, KEYS);
    press(&track, on(61), 1, KEYS);
    assert_eq!(
        drain(&track, &calls, 2, HoldRule::NONE, &dropouts),
        [(TapKind::NoteOn, 60, 1072), (TapKind::NoteOn, 61, 1072)]
    );
    // A rule appears and holds another key: the first key's off comes at once.
    press(&track, on(62), 1, KEYS);
    press(&track, off(60), 2, KEYS);
    assert_eq!(
        drain(&track, &calls, 3, held, &dropouts),
        [(TapKind::NoteOff, 60, 1632), (TapKind::NoteOn, 62, 1884)]
    );
    // Play: the other key's off comes at once under the rule; the held key's is shifted.
    press(&track, off(61), 2, KEYS);
    press(&track, off(62), 2, KEYS);
    assert_eq!(
        drain(&track, &calls, 4, held, &dropouts),
        [
            (TapKind::NoteOff, 61, 2144),
            (TapKind::NoteOff, 62, 2144 + 300)
        ]
    );
}

#[test]
fn a_held_note_with_no_further_input_sounds_in_a_later_block_on_its_due_frame() {
    let (track, calls) = recording(1);
    let dropouts = DropoutCounters::default();
    press(&track, on(60), 2, KEYS);
    assert!(drain(&track, &calls, 0, HoldRule::test(|_| 1000), &dropouts).is_empty());
    // No rule from here on: what is still held keeps the line going.
    assert!(drain(&track, &calls, 1, HoldRule::NONE, &dropouts).is_empty());
    assert_eq!(
        drain(&track, &calls, 2, HoldRule::NONE, &dropouts),
        [(TapKind::NoteOn, 60, 96 + 1000)]
    );
    assert!(!track.midi_held.delays.hold.line.is_queued());
}

#[test]
fn the_same_key_pressed_again_within_the_hold_waits_behind_the_earlier_note_and_both_keep_their_length(
) {
    let (track, calls) = recording(1);
    let dropouts = DropoutCounters::default();
    // The first press is held 300 frames, the second would sound at once.
    let rule = HoldRule::test(|offset| if offset < 100 { 300 } else { 0 });
    press(&track, on(60), 1, KEYS);
    press(&track, off(60), 2, KEYS);
    press(&track, on(60), 3, KEYS);
    assert_eq!(
        drain(&track, &calls, 0, rule, &dropouts),
        [
            (TapKind::NoteOn, 60, 48 + 300),
            (TapKind::NoteOff, 60, 96 + 300),
            (TapKind::NoteOn, 60, 96 + 300),
        ],
        "the second on not before the first off"
    );
    press(&track, off(60), 2, KEYS);
    assert_eq!(
        drain(&track, &calls, 1, rule, &dropouts),
        [(TapKind::NoteOff, 60, 396 + (608 - 144))],
        "the second note keeps its length"
    );
}

#[test]
fn a_missed_instrument_lock_drops_nothing_and_the_overdue_note_lands_on_the_next_blocks_first_frame(
) {
    let (track, calls) = recording(1);
    let rig = Rig::new(vec![track.clone()]);
    let _rule = Rule::set(|_| 300);
    press_first(&track, on(60), KEYS);
    assert!(rig.notes(&calls).is_empty(), "due at 300");
    {
        let _busy = track.instrument_mutex_for_test().lock_for_test();
        rig.render();
    }
    assert!(take(&calls, 0).is_empty());
    press_first(&track, off(60), KEYS);
    assert_eq!(rig.notes(&calls), [(TapKind::NoteOn, 60, 2 * BLOCK)]);
    assert_eq!(rig.notes(&calls), [(TapKind::NoteOff, 60, 2 * BLOCK + 300)]);
    let dropouts = &rig.harness.dropouts;
    assert_eq!(dropouts.lost_instrument_lock.load(Ordering::Relaxed), 1);
    assert_eq!(dropouts.midi_events_dropped.load(Ordering::Relaxed), 0);
}

/// A playing track whose hold holds the off of a sounding 60 and the on of 62, four blocks in:
/// a key on a block's first frame is held 300 frames, on its last 1000.
fn holding_an_off_and_an_on() -> (Arc<TrackHandle>, Calls, Rig, Rule) {
    let (track, calls) = recording(1);
    let rig = Rig::new(vec![track.clone()]);
    let rule = Rule::set(|offset| if offset == 0 { 300 } else { 1000 });
    rig.render();
    press_first(&track, on(60), KEYS);
    assert!(rig.notes(&calls).is_empty());
    assert_eq!(rig.notes(&calls), [(TapKind::NoteOn, 60, 556)]);
    press_first(&track, off(60), KEYS);
    press_last(&track, on(62), KEYS);
    assert!(rig.notes(&calls).is_empty());
    assert!(track.midi_held.delays.hold.line.is_queued());
    (track, calls, rig, rule)
}

/// Renders `blocks` blocks: every note `calls` got.
fn notes_over(rig: &Rig, calls: &Calls, blocks: usize) -> Vec<Heard> {
    (0..blocks).flat_map(|_| rig.notes(calls)).collect()
}

#[test]
fn stop_a_panic_and_a_reset_drop_the_held_on_end_the_sounding_note_at_frame_0_and_leave_no_shift() {
    type Action = fn(&Rig, &TrackHandle);
    let actions: [(&str, Action); 3] = [
        ("Stop", |rig, _| {
            rig.harness.playing.store(false, Ordering::Relaxed);
            rig.harness.reset_generation.fetch_add(1, Ordering::Release);
        }),
        ("panic", |rig, _| {
            rig.harness.panic_generation.fetch_add(1, Ordering::Release);
        }),
        ("reset", |_, track| track.reset_offline(48_000)),
    ];
    for (what, action) in actions {
        let (track, calls, rig, rule) = holding_an_off_and_an_on();
        action(&rig, &track);
        assert_eq!(
            rig.notes(&calls),
            [(TapKind::NoteOff, 60, 4 * BLOCK)],
            "{what}"
        );
        assert!(notes_over(&rig, &calls, 8).is_empty(), "{what}: no 62");
        assert!(!track.midi_held.delays.hold.line.is_queued(), "{what}");
        // Pressed again while stopped, then let go under a rule: 62 left no shift behind.
        drop(rule);
        press_first(&track, on(62), KEYS);
        let start = 13 * BLOCK;
        assert_eq!(rig.notes(&calls), [(TapKind::NoteOn, 62, start)], "{what}");
        let _rule = Rule::set(|_| 300);
        press_first(&track, off(62), KEYS);
        assert_eq!(
            rig.notes(&calls),
            [(TapKind::NoteOff, 62, start + BLOCK)],
            "{what}"
        );
    }
}

#[test]
fn a_seek_and_a_loop_wrap_flush_nothing_and_the_held_note_sounds_on_its_due_frame() {
    for seek in [true, false] {
        let (track, calls) = recording(1);
        let rig = Rig::new(vec![track.clone()]);
        if !seek {
            // Frames 0..480: the playhead wraps twice while the note is held.
            rig.harness.song_end_beats.set(16.0);
            rig.harness.loop_range.store(0.0, 0.02);
        }
        let _rule = Rule::set(|_| 1000);
        press_first(&track, on(60), KEYS);
        assert!(rig.notes(&calls).is_empty());
        if seek {
            rig.harness.post_seek(2.0);
        }
        assert!(notes_over(&rig, &calls, 2).is_empty());
        assert_eq!(rig.notes(&calls), [(TapKind::NoteOn, 60, 1000)], "{seek}");
        press_first(&track, off(60), KEYS);
        assert_eq!(
            notes_over(&rig, &calls, 4),
            [(TapKind::NoteOff, 60, 4 * BLOCK + 1000)],
            "{seek}"
        );
    }
}

#[test]
fn a_mute_mid_hold_ends_the_sounding_note_at_frame_0_and_the_held_on_never_sounds() {
    let (track, calls, rig, _rule) = holding_an_off_and_an_on();
    track.set_muted(true);
    assert_eq!(rig.notes(&calls), [(TapKind::NoteOff, 60, 4 * BLOCK)]);
    assert!(!track.midi_held.delays.hold.line.is_queued());
    track.set_muted(false);
    assert!(notes_over(&rig, &calls, 6).is_empty());
}

#[test]
fn a_freeze_and_a_render_end_the_sounding_note_at_frame_0_and_the_held_on_never_sounds() {
    for freeze in [true, false] {
        let (track, calls, rig, _rule) = holding_an_off_and_an_on();
        if freeze {
            let frames = 4 * BLOCK as usize;
            let buffer = Arc::new(AudioBuffer {
                samples: vec![0.0; frames * 2],
                frames,
            });
            track.set_frozen(Some(FrozenAudio::new(buffer, 0, TapPoint::Dry)));
        } else {
            rig.harness.render.enter_with_taps(&[], 64);
        }
        assert_eq!(
            rig.notes(&calls),
            [(TapKind::NoteOff, 60, 4 * BLOCK)],
            "freeze {freeze}"
        );
        assert!(!track.midi_held.delays.hold.line.is_queued());
        if freeze {
            track.set_frozen(None);
        }
        // Past the held on's due frame (2023).
        assert!(notes_over(&rig, &calls, 8).is_empty(), "freeze {freeze}");
    }
}

#[test]
fn an_instrument_swap_mid_hold_keeps_the_held_on_from_the_new_instrument() {
    let (track, old, rig, _rule) = holding_an_off_and_an_on();
    let new = Calls::default();
    track.set_instrument(Some(Box::new(CallRecorder {
        calls: new.clone(),
        flags: 0,
    })));
    assert!(notes_over(&rig, &new, 6).is_empty());
    assert!(take(&old, 0).is_empty());
    assert!(!track.midi_held.delays.hold.line.is_queued());
}

#[test]
fn through_a_midi_chain_the_effect_gets_the_held_note_at_its_held_frame() {
    let (track, calls) = recording(1);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    let rig = Rig::new(vec![track.clone()]);
    let _rule = Rule::set(|_| 300);
    press_first(&track, on(60), KEYS);
    assert!(rig.notes(&calls).is_empty());
    assert_eq!(rig.notes(&calls), [(TapKind::NoteOn, 72, 300)]);
}

#[test]
fn a_key_on_a_group_whose_chain_runs_is_held_once_and_every_member_hears_it_at_the_held_frame() {
    let (a, heard_a) = recording(1);
    let (b, heard_b) = recording(2);
    let group = group_of(&[&a, &b]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    let rig = Rig::new(vec![a, b, group.clone()]);
    let _rule = Rule::set(|_| 300);
    press_first(&group, on(60), KEYS);
    rig.render();
    assert!(take(&heard_a, 0).is_empty() && take(&heard_b, 0).is_empty());
    let start = rig.render();
    for heard in [&heard_a, &heard_b] {
        assert_eq!(take_notes(heard, start), [(TapKind::NoteOn, 72, 300)]);
    }
}

#[test]
fn a_members_key_behind_a_latent_group_chain_waits_for_the_hold_and_the_chains_latency() {
    let (a, heard) = recording(1);
    let group = group_of(&[&a]);
    group.midi_effects.edit(|s| s.push(note_delay_slot()));
    let rig = Rig::new(vec![a.clone(), group]);
    let _rule = Rule::set(|_| 300);
    press_first(&a, on(60), KEYS);
    assert!(rig.notes(&heard).is_empty());
    assert_eq!(
        rig.notes(&heard),
        [(TapKind::NoteOn, 60, 300 + u64::from(NOTE_DELAY))]
    );
}

#[test]
fn a_muted_take_track_records_the_key_at_its_arrival_and_plays_nothing() {
    let (track, calls) = recording(1);
    track.set_drain_monitor(true);
    track.set_muted(true);
    let rig = Rig::new(vec![track.clone()]);
    let _rule = Rule::set(|_| 300);
    rig.render();
    press_first(&track, on(60), KEYS);
    notes_over(&rig, &calls, 3);
    assert!(take(&calls, 0).is_empty());
    let captured: Vec<_> = std::iter::from_fn(|| rig.harness.captured.pop()).collect();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].song_beat, BLOCK as f64 / 24_000.0);
}

#[test]
fn the_recorder_gets_a_held_key_at_its_arrival_not_where_it_sounds() {
    let (track, calls) = recording(1);
    let rig = Rig::new(vec![track.clone()]);
    let _rule = Rule::set(|_| 300);
    rig.render();
    press_first(&track, on(60), KEYS);
    assert!(rig.notes(&calls).is_empty());
    assert_eq!(rig.notes(&calls), [(TapKind::NoteOn, 60, BLOCK + 300)]);
    let captured: Vec<_> = std::iter::from_fn(|| rig.harness.captured.pop()).collect();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].frame_clock, BLOCK);
    assert_eq!(captured[0].song_beat, BLOCK as f64 / 24_000.0);
}

#[test]
fn a_full_hold_refuses_and_counts_the_note_ons_past_its_room_and_their_offs_still_go_out() {
    let (track, calls) = recording(1);
    let dropouts = DropoutCounters::default();
    let rule = HoldRule::test(|_| 300);
    let keys = (0..800u16).map(|i| ((i % 128) as u8, (i / 128) as u8));
    for (note, channel) in keys.clone() {
        let event = LiveEvent::NoteOn {
            note,
            velocity: 100,
            channel,
        };
        press(&track, event, 0, KEYS);
    }
    let ons = drain(&track, &calls, 0, rule, &dropouts);
    let room = midi_stage::DELAY_NOTE_ROOM;
    assert_eq!(ons.len(), room);
    assert!(ons
        .iter()
        .all(|&(kind, _, at)| kind == TapKind::NoteOn && at == 300));
    assert_eq!(
        dropouts.midi_events_dropped.load(Ordering::Relaxed),
        (800 - room) as u64
    );
    for (note, channel) in keys {
        press(&track, LiveEvent::NoteOff { note, channel }, 0, KEYS);
    }
    let offs = drain(&track, &calls, 1, rule, &dropouts);
    let at = |frame: u64| offs.iter().filter(|&&(_, _, at)| at == frame).count();
    assert_eq!(at(FRAMES), 800 - room, "the refused keys' offs at once");
    assert_eq!(at(FRAMES + 300), room, "the held keys' offs shifted");
    assert!(offs.iter().all(|&(kind, _, _)| kind == TapKind::NoteOff));
    assert!(!track.midi_held.delays.hold.line.is_queued());
}

#[test]
fn the_hold_allocates_nothing_while_it_holds_keys_on_several_tracks() {
    let tracks = [
        tone_track(1, Vec::new(), &[]),
        tone_track(2, Vec::new(), &[transposer(12)]),
    ];
    let harness = playing(tracks.to_vec());
    let _rule = Rule::set(|offset| if offset == 0 { 300 } else { 700 });
    let mut scratch = BlockScratch::new(BLOCK as usize);
    let block = |scratch: &mut BlockScratch, n: u64| {
        for track in &tracks {
            let key = 40 + (n % 40) as u8;
            if n.is_multiple_of(2) {
                press_first(track, on(key), KEYS);
            } else {
                press_last(track, off(key - 1), KEYS);
            }
        }
        harness.render_into(scratch);
    };
    for n in 0..8 {
        block(&mut scratch, n);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for n in 8..208 {
        block(&mut scratch, n);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees) over 200 blocks");
    assert!(tracks
        .iter()
        .any(|t| t.midi_held.delays.hold.line.is_queued()));
}

#[test]
fn the_parallel_graph_matches_the_serial_mix_bit_for_bit_with_held_keys_on_several_tracks() {
    let _rule = Rule::set(|offset| if offset == 0 { 100 } else { 300 });
    let build = |seed: u64| {
        let tracks: Vec<_> = (0..5u64)
            .map(|i| {
                let chain: Vec<_> = (0..(seed + i) % 2).map(|_| transposer(5)).collect();
                let track = tone_track(i + 1, Vec::new(), &chain);
                track.set_output_gain(50.0 + 10.0 * i as f32);
                track
            })
            .collect();
        tracks[0].set_route_targets(vec![(tracks[3].clone(), 70.0)]);
        (playing(tracks.clone()), tracks)
    };
    let digest = |(harness, tracks): &(MixHarness, Vec<Arc<TrackHandle>>), seed: u64| {
        let mut out = Vec::new();
        for block in 0..12u64 {
            for (i, track) in tracks.iter().enumerate() {
                let key = 40 + ((seed + block + i as u64) % 24) as u8;
                match (block + i as u64) % 3 {
                    0 => press_first(track, on(key), KEYS),
                    1 => press_last(track, on(key), KEYS),
                    _ => {
                        for key in 40..64 {
                            press_first(track, off(key), KEYS);
                        }
                    }
                }
            }
            out.extend(harness.render_frames(64));
        }
        out.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
    };
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    for seed in 0..6 {
        let serial = digest(&build(seed), seed);
        assert!(serial.iter().any(|&s| s != 0), "seed {seed} plays");
        for k in 0..=3 {
            let rig = build(seed);
            rig.0.enable_graph_for_test(pool.clone(), 3, Some(k));
            assert_eq!(digest(&rig, seed), serial, "seed {seed} k {k}");
        }
    }
}

// ---- Grid assist: the real rule (`GridHold`) ----

fn grid(division: u32, num: u32, den: u32, swing: ::swing::Swing) -> GridHold {
    GridHold {
        division,
        num,
        den,
        swing,
        cycle: None,
    }
}

/// A grid and its keys: (division, meter, [(a key's beat, what is expected of it)]).
type GridCase<T> = (u32, (u32, u32), &'static [(f64, T)]);

/// The song frame of `beat`, as the block's clock rounds it.
fn frame_of(beat: f64) -> u64 {
    BlockCapture::NONE.song.frame_at_beat(beat) as u64
}

/// The frames `grid` holds a key on song frame `at`, arriving 100 frames into its block.
fn waits_at(grid: GridHold, at: u64) -> u32 {
    BlockCapture {
        base_sample: at - 100,
        grid: Some(grid),
        ..BlockCapture::NONE
    }
    .hold_frames(100)
}

/// `waits_at` for a key on song beat `beat`.
fn waits(grid: GridHold, beat: f64) -> u32 {
    waits_at(grid, frame_of(beat))
}

/// The song's swing, published for this test thread until dropped.
struct Swung;

impl Swung {
    fn set(amount: f32) -> Self {
        crate::song_swing::publish_song_swing(
            ::swing::Swing::STRAIGHT.with_amount(amount).unwrap(),
        );
        Swung
    }
}

impl Drop for Swung {
    fn drop(&mut self) {
        crate::song_swing::reset_song_swing_for_test();
    }
}

#[test]
fn every_zone_holds_a_key_early_for_the_centre_or_the_next_step_until_it_and_sounds_a_late_one_at_once(
) {
    let straight = ::swing::Swing::STRAIGHT;
    // (division, meter, [(key's beat, frames held)]): a step of 6 000 frames at division 4,
    // 24 000 at division 1. On a line or on the centre a key is on its target.
    let cases: [GridCase<u32>; 4] = [
        (
            4,
            (4, 4),
            &[
                (1.0, 0),
                (1.05, 0),
                (1.1, 600),
                (1.125, 0),
                (1.15, 0),
                (1.2, 1200),
            ],
        ),
        (
            1,
            (4, 4),
            &[
                (2.0, 0),
                (2.2, 0),
                (2.4, 2400),
                (2.5, 0),
                (2.6, 0),
                (2.8, 4800),
            ],
        ),
        (
            4,
            (7, 8),
            &[
                (3.25, 0),
                (3.3, 0),
                (3.35, 600),
                (3.375, 0),
                (3.4, 0),
                (3.45, 1200),
            ],
        ),
        (
            1,
            (7, 8),
            &[
                (1.0, 0),
                (1.2, 0),
                (1.4, 2400),
                (1.5, 0),
                (1.6, 0),
                (1.8, 4800),
            ],
        ),
    ];
    for (division, (num, den), keys) in cases {
        let rule = grid(division, num, den, straight);
        for &(beat, held) in keys {
            assert_eq!(
                waits(rule, beat),
                held,
                "1/{division} in {num}/{den} at {beat}"
            );
        }
    }
}

#[test]
fn beside_a_7_8_bar_line_the_short_steps_have_their_own_centres_and_zones() {
    // At division 1 the bar line at 3.5 cuts [3, 4) into two half-beat steps.
    let rule = grid(1, 7, 8, ::swing::Swing::STRAIGHT);
    for (beat, held) in [
        (3.1, 0),
        (3.2, 1200),
        (3.25, 0),
        (3.3, 0),
        (3.4, 2400),
        (3.5, 0),
        (3.6, 0),
        (3.7, 1200),
        (3.8, 0),
        (3.9, 2400),
    ] {
        assert_eq!(waits(rule, beat), held, "at {beat}");
    }
}

#[test]
fn with_swing_the_zone_is_judged_on_the_beat_as_written_and_an_early_key_waits_for_the_swung_line()
{
    let swing = ::swing::Swing::STRAIGHT.with_amount(66.0).unwrap();
    let clock = BlockCapture::NONE.song;
    // (division, meter, [(the key's beat as written, the target it is held for)]).
    let cases: [GridCase<Option<f64>>; 4] = [
        (
            4,
            (4, 4),
            &[
                (1.05, None),
                (1.1, Some(1.125)),
                (1.15, None),
                (1.2, Some(1.25)),
                (1.3, None),
                (1.35, Some(1.375)),
                (1.4, None),
                (1.45, Some(1.5)),
            ],
        ),
        (
            1,
            (4, 4),
            &[(2.2, None), (2.4, Some(2.5)), (2.6, None), (2.8, Some(3.0))],
        ),
        (
            4,
            (7, 8),
            &[
                (3.35, Some(3.375)),
                (3.4, None),
                (3.45, Some(3.5)),
                (3.6, Some(3.625)),
                (3.7, Some(3.75)),
            ],
        ),
        (
            1,
            (7, 8),
            &[
                (3.2, Some(3.25)),
                (3.3, None),
                (3.4, Some(3.5)),
                (3.7, Some(3.75)),
            ],
        ),
    ];
    for (division, (num, den), keys) in cases {
        let rule = grid(division, num, den, swing);
        let bar = crate::time_signature::TimeSignature::new(num, den).quarters_per_bar();
        let warp = |beat: f64| swing.warp(beat, bar, |b| clock.bpm_at(b));
        for &(written, target) in keys {
            let at = frame_of(warp(written));
            let held = target.map_or(0, |t| (clock.frame_at_beat(warp(t)) - at as i64) as u32);
            assert_eq!(
                waits_at(rule, at),
                held,
                "1/{division} in {num}/{den} at {written}"
            );
        }
    }
    // Straight, 1.32 is late for the line at 1.25; swung, that line plays at 1.33, so the key
    // is early for it and waits 0.01 beat.
    assert_eq!(waits(grid(4, 4, 4, ::swing::Swing::STRAIGHT), 1.32), 0);
    assert_eq!(waits(grid(4, 4, 4, swing), 1.32), 240);
}

#[test]
fn a_key_after_the_wrap_inside_a_block_is_judged_in_the_new_pass_and_one_before_it_in_the_old() {
    let capture = BlockCapture {
        // The loop [0, 2) turns 100 frames into the block.
        base_sample: frame_of(2.0) - 100,
        wrap_at: Some(100),
        loop_start_sample: 0,
        grid: Some(GridHold {
            cycle: Some((0.0, 2.0)),
            ..grid(4, 4, 4, ::swing::Swing::STRAIGHT)
        }),
        ..BlockCapture::NONE
    };
    // 50 frames before the wrap: early for the downbeat, which is the wrap.
    assert_eq!(capture.hold_frames(50), 50);
    // At beat 0.2 of the new pass: early for 0.25.
    assert_eq!(capture.hold_frames(100 + 4800), 1200);
}

/// A playing rig with Grid assist at `division` and one recording track, one block in.
fn grid_rig(division: u32) -> (Arc<TrackHandle>, Calls, Rig) {
    let (track, calls) = recording(1);
    let rig = Rig::new(vec![track.clone()]);
    rig.harness.grid_assist.store(division, Ordering::Relaxed);
    rig.render();
    (track, calls, rig)
}

/// Puts the playhead on `beat` and plays key 60 on the first frame of the next block: that
/// block's first output frame and the notes heard over `blocks` blocks.
fn key_at(
    rig: &Rig,
    track: &TrackHandle,
    calls: &Calls,
    beat: f64,
    blocks: usize,
) -> (u64, Vec<Heard>) {
    rig.harness.post_seek(beat);
    press_first(track, on(60), KEYS);
    let start = rig.blocks.get() * BLOCK;
    (start, notes_over(rig, calls, blocks))
}

/// The song sample the next block starts on.
fn playhead(rig: &Rig) -> u64 {
    rig.harness.playhead_samples.load(Ordering::Relaxed)
}

#[test]
fn a_downbeat_played_just_before_the_loop_turns_sounds_on_the_loop_starts_frame() {
    let (track, calls, rig) = grid_rig(4);
    rig.harness.song_end_beats.set(16.0);
    rig.harness.loop_range.store(0.0, 2.0);
    // 1.95 is early for 2.0, the loop's end: the loop turns 1 200 frames on.
    let (start, heard) = key_at(&rig, &track, &calls, 1.95, 5);
    assert_eq!(heard, [(TapKind::NoteOn, 60, start + 1200)]);
    assert_eq!(
        playhead(&rig),
        5 * BLOCK - 1200,
        "the song turned to 0 on that frame"
    );
}

#[test]
fn with_no_loop_range_a_downbeat_played_before_the_song_end_sounds_on_the_wrap() {
    let (track, calls, rig) = grid_rig(4);
    rig.harness.song_end_beats.set(4.0);
    let (start, heard) = key_at(&rig, &track, &calls, 3.95, 5);
    assert_eq!(heard, [(TapKind::NoteOn, 60, start + 1200)]);
    assert_eq!(
        playhead(&rig),
        5 * BLOCK - 1200,
        "the song turned to 0 on that frame"
    );
}

#[test]
fn a_target_past_the_loop_end_sounds_on_the_wrap_and_with_an_audio_take_running_on_its_own_frame() {
    for take in [false, true] {
        let (track, calls, rig) = grid_rig(1);
        rig.harness.song_end_beats.set(16.0);
        // The range ends off the grid, at 1.9; 1.8 is early for the line at 2.0.
        rig.harness.loop_range.store(0.0, 1.9);
        rig.harness.audio_take.store(take, Ordering::Relaxed);
        if take {
            // Begun past the range, so the take runs on when the key's seek moves into it.
            rig.harness.post_seek(3.0);
            rig.render();
        }
        let (start, heard) = key_at(&rig, &track, &calls, 1.8, 20);
        let (held, playhead_after) = if take {
            // Nothing wraps: the target is simply 2.0's frame.
            (4800, frame_of(1.8) + 20 * BLOCK)
        } else {
            // On the wrap at 1.9, 2 400 frames on.
            (2400, 20 * BLOCK - 2400)
        };
        assert_eq!(heard, [(TapKind::NoteOn, 60, start + held)], "take {take}");
        assert_eq!(playhead(&rig), playhead_after, "take {take}");
    }
}

#[test]
fn a_key_held_by_the_grid_keeps_its_length_at_its_off() {
    let (track, calls, rig) = grid_rig(4);
    let (start, heard) = key_at(&rig, &track, &calls, 1.2, 6);
    assert_eq!(heard, [(TapKind::NoteOn, 60, start + 1200)]);
    press_first(&track, off(60), KEYS);
    let off_block = rig.blocks.get() * BLOCK;
    assert_eq!(
        notes_over(&rig, &calls, 6),
        [(TapKind::NoteOff, 60, off_block + 1200)]
    );
}

#[test]
fn a_key_early_for_the_grid_sounds_at_once_while_stopped_counting_in_or_with_grid_assist_off() {
    type Setup = fn(&MixHarness);
    let states: [(&str, Setup); 3] = [
        ("stopped", |h| h.playing.store(false, Ordering::Relaxed)),
        ("counting in", |h| {
            h.playing.store(false, Ordering::Relaxed);
            h.count_in_target_samples.store(96_000, Ordering::Relaxed);
        }),
        ("off", |h| h.grid_assist.store(0, Ordering::Relaxed)),
    ];
    for (state, setup) in states {
        let (track, calls, rig) = grid_rig(4);
        setup(&rig.harness);
        // 1.2 is early for 1.25.
        let (start, heard) = key_at(&rig, &track, &calls, 1.2, 3);
        assert_eq!(heard, [(TapKind::NoteOn, 60, start)], "{state}");
    }
}

// ---- Latch with Grid assist: a press's latch release is timed with the press ----

/// The offs of a latched chord a key press replaced (`LiveSource::latch_release`).
const RELEASE: LiveSource = LiveSource {
    latch_release: true,
    ..KEYS
};

/// Sounds C and E on beat 1.0, a line, so at once; then, with the playhead on `beat`, their
/// latch release and G on the first frame of the next block: that block's first output frame
/// and the notes heard over the next 6 blocks.
fn latch_release_at(rig: &Rig, track: &TrackHandle, calls: &Calls, beat: f64) -> (u64, Vec<Heard>) {
    rig.harness.post_seek(1.0);
    press_first(track, on(60), KEYS);
    press_first(track, on(64), KEYS);
    let start = rig.blocks.get() * BLOCK;
    let chord = notes_over(rig, calls, 2);
    assert!(
        chord.len() == 2
            && chord
                .iter()
                .all(|&(kind, _, at)| kind == TapKind::NoteOn && at == start),
        "the chord sounds at once: {chord:?}"
    );
    rig.harness.post_seek(beat);
    press_first(track, off(60), RELEASE);
    press_first(track, off(64), RELEASE);
    press_first(track, on(67), KEYS);
    let start = rig.blocks.get() * BLOCK;
    (start, notes_over(rig, calls, 6))
}

/// The chord's two offs, then G's on, all on `frame`, as `key + shift` (a MIDI chain's).
fn chord_replaced_on(frame: u64, shift: u8) -> [Heard; 3] {
    [
        (TapKind::NoteOff, 60 + shift, frame),
        (TapKind::NoteOff, 64 + shift, frame),
        (TapKind::NoteOn, 67 + shift, frame),
    ]
}

#[test]
fn a_latch_releases_offs_and_the_new_key_sound_together_offs_first_held_early_at_once_late_and_off()
{
    // 1.2 is early for 1.25, 1 200 frames on; 1.15 is late for 1.125.
    let (track, calls, rig) = grid_rig(4);
    let (start, heard) = latch_release_at(&rig, &track, &calls, 1.2);
    assert_eq!(heard, chord_replaced_on(start + 1200, 0), "early");
    let (track, calls, rig) = grid_rig(4);
    let (start, heard) = latch_release_at(&rig, &track, &calls, 1.15);
    assert_eq!(heard, chord_replaced_on(start, 0), "late");
    let (track, calls, rig) = grid_rig(4);
    rig.harness.grid_assist.store(0, Ordering::Relaxed);
    let (start, heard) = latch_release_at(&rig, &track, &calls, 1.2);
    assert_eq!(heard, chord_replaced_on(start, 0), "assist off");
}

/// An arpeggiator between the keys and the instrument never sees an empty chord: the old keys
/// end on the frame the new one starts, in the one call the effect gets for it.
#[test]
fn through_a_midi_chain_the_effect_gets_a_latch_releases_offs_and_the_new_key_on_one_frame() {
    let (track, calls, rig) = grid_rig(4);
    track.midi_effects.edit(|s| s.push(transposer(12)));
    rig.render();
    let (start, heard) = latch_release_at(&rig, &track, &calls, 1.2);
    assert_eq!(heard, chord_replaced_on(start + 1200, 12));
}

/// The release ends its key's shift as an ordinary off does: an off of that key later, with
/// no note-on between to rewrite it, is not delayed by the held note's shift.
#[test]
fn a_latch_releases_off_ends_its_keys_shift_so_a_later_off_of_that_key_is_not_delayed() {
    let (track, calls, rig) = grid_rig(4);
    let (start, heard) = key_at(&rig, &track, &calls, 1.2, 6);
    assert_eq!(heard, [(TapKind::NoteOn, 60, start + 1200)]);
    for source in [RELEASE, KEYS] {
        // Late for 1.125: the release goes at once rather than 1 200 frames on.
        rig.harness.post_seek(1.15);
        press_first(&track, off(60), source);
        let start = rig.blocks.get() * BLOCK;
        assert_eq!(
            notes_over(&rig, &calls, 6),
            [(TapKind::NoteOff, 60, start)],
            "{source:?}"
        );
    }
}

/// Switching Latch off, Stop, an unplug and a focus change send unflagged offs: the hold
/// times them by their key's shift, never as a press.
#[test]
fn an_off_not_from_a_latch_release_goes_out_at_once_even_early_for_the_grid() {
    let (track, calls, rig) = grid_rig(4);
    rig.harness.post_seek(1.0);
    press_first(&track, on(60), KEYS);
    let start = rig.blocks.get() * BLOCK;
    assert_eq!(notes_over(&rig, &calls, 2), [(TapKind::NoteOn, 60, start)]);
    rig.harness.post_seek(1.2);
    press_first(&track, off(60), KEYS);
    let start = rig.blocks.get() * BLOCK;
    assert_eq!(notes_over(&rig, &calls, 6), [(TapKind::NoteOff, 60, start)]);
}

/// The rule the next block of `shared` gets, as `render_tracks` builds it.
fn block_grid(shared: &EngineShared) -> Option<GridHold> {
    let mut routing = RoutingScratch::new();
    let clock = begin_block(shared, &mut routing, 48_000, 256, 0, &FLAT_120, false);
    crate::audio::track_mix::grid_hold(shared, &clock)
}

#[test]
fn a_block_has_a_grid_only_while_playing_not_rendering_and_with_grid_assist_on() {
    let _swing = Swung::set(60.0);
    let assisted = || {
        let shared = EngineShared::new(1);
        shared.playing.store(true, Ordering::Relaxed);
        shared.grid_assist.store(4, Ordering::Relaxed);
        shared.time_sig_num.store(7, Ordering::Relaxed);
        shared.time_sig_den.store(8, Ordering::Relaxed);
        shared.song_end_beats.set(14.0);
        shared
    };
    assert_eq!(
        block_grid(&assisted()),
        Some(GridHold {
            division: 4,
            num: 7,
            den: 8,
            swing: crate::song_swing::current(),
            cycle: Some((0.0, 14.0)),
        })
    );
    assert_eq!(crate::song_swing::current().amount, 60.0);
    type Setup = fn(&EngineShared);
    let states: [(&str, Setup); 4] = [
        ("stopped", |s| s.playing.store(false, Ordering::Relaxed)),
        ("counting in", |s| {
            s.playing.store(false, Ordering::Relaxed);
            s.count_in_target_samples.store(96_000, Ordering::Relaxed);
        }),
        ("rendering", |s| s.render.enter_with_taps(&[], 64)),
        ("off", |s| s.grid_assist.store(0, Ordering::Relaxed)),
    ];
    for (state, setup) in states {
        let shared = assisted();
        setup(&shared);
        assert_eq!(block_grid(&shared), None, "{state}");
    }
}

#[test]
fn the_block_clock_exports_the_cycle_exactly_when_the_transport_wraps() {
    type Setup = fn(&EngineShared);
    type Cycle = Option<(f64, f64)>;
    let cases: [(&str, Setup, Cycle); 6] = [
        ("a latched range", |s| s.post_seek(1.0), Some((0.0, 2.0))),
        ("past the range", |s| s.post_seek(3.0), Some((0.0, 16.0))),
        (
            "no range",
            |s| s.loop_range.store(f32::NAN, f32::NAN),
            Some((0.0, 16.0)),
        ),
        (
            "an audio take begun past the range",
            |s| {
                s.audio_take.store(true, Ordering::Relaxed);
                s.post_seek(3.0);
            },
            None,
        ),
        (
            "clip play parking at the end",
            |s| s.stop_at_loop_end.store(true, Ordering::Relaxed),
            None,
        ),
        (
            "stopped",
            |s| s.playing.store(false, Ordering::Relaxed),
            None,
        ),
    ];
    for (case, setup, cycle) in cases {
        let shared = EngineShared::new(1);
        shared.playing.store(true, Ordering::Relaxed);
        shared.song_end_beats.set(16.0);
        shared.loop_range.store(0.0, 2.0);
        setup(&shared);
        let mut routing = RoutingScratch::new();
        let clock = begin_block(&shared, &mut routing, 48_000, 256, 0, &FLAT_120, false);
        assert_eq!(clock.cycle, cycle, "{case}");
    }
}

#[test]
fn grid_assist_with_swing_allocates_nothing_while_it_holds_keys_on_several_tracks() {
    let _swing = Swung::set(66.0);
    let tracks = [
        tone_track(1, Vec::new(), &[]),
        tone_track(2, Vec::new(), &[transposer(12)]),
    ];
    let harness = playing(tracks.to_vec());
    harness.grid_assist.store(12, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(BLOCK as usize);
    let mut held = false;
    let mut block = |scratch: &mut BlockScratch, n: u64| {
        for track in &tracks {
            let key = 40 + (n % 40) as u8;
            if n.is_multiple_of(2) {
                press_first(track, on(key), KEYS);
            } else {
                // Every other off is a latch release, timed as a press.
                let source = if n % 4 == 1 { RELEASE } else { KEYS };
                press_last(track, off(key - 1), source);
            }
        }
        harness.render_into(scratch);
        held |= tracks
            .iter()
            .any(|t| t.midi_held.delays.hold.line.is_queued());
    };
    for n in 0..8 {
        block(&mut scratch, n);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for n in 8..208 {
        block(&mut scratch, n);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees) over 200 blocks");
    assert!(held, "the grid held keys");
}

#[test]
fn the_parallel_graph_matches_the_serial_mix_bit_for_bit_with_keys_held_by_the_swung_grid() {
    let _swing = Swung::set(62.0);
    let build = |seed: u64| {
        let tracks: Vec<_> = (0..5u64)
            .map(|i| {
                let chain: Vec<_> = (0..(seed + i) % 2).map(|_| transposer(5)).collect();
                let track = tone_track(i + 1, Vec::new(), &chain);
                track.set_output_gain(50.0 + 10.0 * i as f32);
                track
            })
            .collect();
        tracks[0].set_route_targets(vec![(tracks[3].clone(), 70.0)]);
        let harness = playing(tracks.clone());
        harness.grid_assist.store(12, Ordering::Relaxed);
        (harness, tracks)
    };
    let digest = |(harness, tracks): &(MixHarness, Vec<Arc<TrackHandle>>), seed: u64| {
        let mut out = Vec::new();
        let mut held = false;
        for block in 0..24u64 {
            for (i, track) in tracks.iter().enumerate() {
                let key = 40 + ((seed + block + i as u64) % 24) as u8;
                match (block + i as u64) % 3 {
                    0 => press_first(track, on(key), KEYS),
                    1 => press_last(track, on(key), KEYS),
                    _ => {
                        for key in 40..64 {
                            press_first(track, off(key), KEYS);
                        }
                    }
                }
            }
            out.extend(harness.render_frames(256));
            held |= tracks
                .iter()
                .any(|t| t.midi_held.delays.hold.line.is_queued());
        }
        assert!(held, "seed {seed}: the grid held keys");
        out.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
    };
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    for seed in 0..4 {
        let serial = digest(&build(seed), seed);
        assert!(serial.iter().any(|&s| s != 0), "seed {seed} plays");
        for k in 0..=3 {
            let rig = build(seed);
            rig.0.enable_graph_for_test(pool.clone(), 3, Some(k));
            assert_eq!(digest(&rig, seed), serial, "seed {seed} k {k}");
        }
    }
}
