//! The live hold (`midi_stage::LiveHold`) in `TrackHandle::drain_live_events_filtered`: a live
//! note-on the block's rule holds back comes out later, its off and its per-note expressions
//! by as much, so the note keeps its length; controllers and pitch bend are never delayed; with
//! no rule and nothing held every event goes out at once, as before. The rule is the test's
//! (`live_events::set_test_hold`, `HoldRule::test`): a normal build has none yet.
//! 120 BPM at 48 kHz.

use super::midi_stage_tests::group_chain_tests::group_of;
use super::midi_stage_tests::{note_delay_slot, playing, tone_track, transposer, NOTE_DELAY};
use super::note_timing_tests::{CallRecorder, Calls};
use super::*;
use crate::live_events::{
    set_test_hold, BlockCapture, HoldRule, LiveEvent, LiveSource, LiveTiming,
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
    let room = midi_stage::NOTE_DELAY_ROOM - 256;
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
