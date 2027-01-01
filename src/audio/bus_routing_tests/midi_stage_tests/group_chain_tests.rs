//! A Group's MIDI effects chain: the pre-pass runs the Group's notes through it once per
//! block, before any track renders, and each member instrument plays the output as its own
//! notes, before its own chain.

use super::*;
use crate::live_events::{LiveEvent, LiveSource};

const GROUP: u64 = 100;

/// A Group (no instrument, to Master) whose notes `members` play: each member's audio routed
/// into it, each linked as the GUI's `stage_routes` links a Group's first instruments.
pub(in crate::audio::bus_routing_tests) fn group_of(
    members: &[&Arc<TrackHandle>],
) -> Arc<TrackHandle> {
    let group = TrackHandle::new(GROUP);
    group.set_input_gain(100.0);
    group.set_output_gain(100.0);
    group.set_routes_to_master(true);
    group.set_is_group(true);
    for member in members {
        member.set_routes_to_master(false);
        member.set_route_targets(vec![(group.clone(), 100.0)]);
        member.set_note_group(Some(&group));
    }
    group
}

fn recorded_on(lane: u64) -> LiveSource {
    LiveSource {
        device: 1,
        channel: 0,
        record_lane: Some(lane),
        bypass_midi_effects: false,
        latch_release: false,
    }
}

#[test]
fn a_group_with_an_empty_or_a_switched_off_midi_chain_renders_bit_identically_to_members_given_its_notes(
) {
    let notes = || vec![placed(60, 100, 300), placed(67, 500, 200)];
    // Today's path: the Group's notes published to each member, which plays them itself.
    let render = |linked: bool, chain: &[Arc<EffectSlot>], off: bool| {
        let a = tone_track(1, notes(), &[]);
        let b = tone_track(2, notes(), &[transposer(5)]);
        let group = group_of(&[&a, &b]);
        if !linked {
            a.set_note_group(None);
            b.set_note_group(None);
        }
        group.midi_effects.edit(|s| s.extend(chain.iter().cloned()));
        group.midi_effects.set_enabled(!off);
        a.note_on(64, 90);
        let harness = playing(vec![a.clone(), b.clone(), group]);
        (0..4)
            .map(|_| (harness.render_block(), logged(&a), logged(&b)))
            .collect::<Vec<_>>()
    };
    let today = render(false, &[], false);
    assert!(today
        .iter()
        .any(|(out, _, _)| out.iter().any(|s| *s != 0.0)));
    assert_eq!(render(true, &[], false), today, "an empty chain");
    assert_eq!(
        render(true, &[transposer(12)], true),
        today,
        "a chain switched off"
    );
}

#[test]
fn one_transposing_slot_on_the_group_plays_its_clip_transposed_on_both_members_at_the_written_offsets_and_not_as_written(
) {
    let (a, heard_a) = tracked_track(1);
    let (b, heard_b) = tracked_track(2);
    let group = group_of(&[&a, &b]);
    group.set_midi_notes(vec![placed(60, 100, 80)]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    playing(vec![a, b, group]).render_block();
    for notes in [&heard_a, &heard_b] {
        assert_eq!(heard(notes), [(72, true, 100), (72, false, 180)]);
    }
}

#[test]
fn the_groups_chain_runs_once_per_block_whatever_the_number_of_members() {
    for count in [1u64, 5] {
        let (state, slot) = fake_midi_fx(12, true);
        let members: Vec<_> = (1..=count).map(|id| tracked_track(id).0).collect();
        let group = group_of(&members.iter().collect::<Vec<_>>());
        group.set_midi_notes(vec![placed(60, 100, 80)]);
        group.midi_effects.edit(|s| s.push(slot));
        let mut tracks = members.clone();
        tracks.push(group);
        let harness = playing(tracks);
        harness.render_block();
        let before = state.processes.load(Ordering::SeqCst);
        for _ in 0..6 {
            harness.render_block();
        }
        assert_eq!(
            state.processes.load(Ordering::SeqCst) - before,
            6,
            "{count} members"
        );
    }
}

#[test]
fn a_members_own_midi_chain_applies_after_the_groups() {
    let (group_state, group_slot) = fake_midi_fx(12, true);
    let (member_state, member_slot) = fake_midi_fx(7, true);
    group_state.record_events.store(true, Ordering::Relaxed);
    member_state.record_events.store(true, Ordering::Relaxed);
    let (a, notes) = tracked_track(1);
    a.midi_effects.edit(|s| s.push(member_slot));
    let group = group_of(&[&a]);
    group.set_midi_notes(vec![placed(60, 100, 80)]);
    group.midi_effects.edit(|s| s.push(group_slot));
    playing(vec![a, group]).render_block();
    let keys = |state: &FakeState| {
        state
            .events_seen
            .lock_ignore_poison()
            .iter()
            .map(|e| e.key)
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(&group_state), [60, 60]);
    assert_eq!(keys(&member_state), [72, 72], "the Group's output");
    assert_eq!(heard(&notes), [(79, true, 100), (79, false, 180)]);
}

#[test]
fn a_members_own_clip_is_not_touched_by_the_groups_chain_and_merges_in_time_order() {
    let (a, notes) = tracked_track(1);
    a.set_midi_notes(vec![placed(50, 40, 160)]);
    let group = group_of(&[&a]);
    group.set_midi_notes(vec![placed(60, 100, 80)]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    playing(vec![a, group]).render_block();
    assert_eq!(
        heard(&notes),
        [
            (50, true, 40),
            (72, true, 100),
            (72, false, 180),
            (50, false, 200)
        ]
    );
}

#[test]
fn live_keys_on_the_focused_group_go_through_its_chain_to_every_member_and_are_recorded_once_as_played(
) {
    let (a, heard_a) = tracked_track(1);
    let (b, heard_b) = tracked_track(2);
    let group = group_of(&[&a, &b]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    // What `live_routes` builds for a Group whose chain runs: the Group itself, recordable on
    // its own lane.
    group.push_live(LiveEvent::note_on(64, 90, 0), recorded_on(GROUP));
    let harness = playing(vec![a, b, group]);
    harness.render_block();
    for notes in [&heard_a, &heard_b] {
        let live: Vec<_> = notes
            .lock_ignore_poison()
            .iter()
            .map(|&(key, on, _, live)| (key, on, live))
            .collect();
        assert_eq!(live, [(76, true, true)]);
    }
    let captured: Vec<_> = std::iter::from_fn(|| harness.captured.pop()).collect();
    assert_eq!(captured.len(), 1, "recorded once");
    assert_eq!(captured[0].lane, GROUP);
    assert_eq!(
        captured[0].event,
        LiveEvent::note_on(64, 90, 0),
        "as played, before the chain"
    );
}

#[test]
fn a_clip_played_alone_or_auditioned_on_the_group_goes_through_its_chain() {
    // Clip play and the audition send their notes as live events to the note sink's handles.
    let (a, notes) = tracked_track(1);
    let group = group_of(&[&a]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    group.note_on(60, 100);
    let harness = playing(vec![a, group.clone()]);
    harness.render_block();
    group.note_off(60);
    harness.render_block();
    let keys: Vec<_> = heard(&notes).iter().map(|&(k, on, _)| (k, on)).collect();
    assert_eq!(keys, [(72, true), (72, false)]);
}

/// One note per block, `BLOCK` frames apart: pitch `60 + 2 * block`, 50 frames long.
fn one_per_block(blocks: u32) -> Vec<PlacedMidiNote> {
    (0..blocks)
        .map(|b| placed(60 + 2 * b as u8, b * BLOCK as u32 + 10, 50))
        .collect()
}

#[test]
fn switching_the_groups_chain_on_or_off_moves_the_notes_between_the_paths_without_a_doubled_or_lost_note(
) {
    // `race`: the chain switches one block before the GUI republishes the notes, as a frame
    // that lands between the two would.
    for (on, race) in [(true, false), (true, true), (false, false), (false, true)] {
        let (a, notes) = tracked_track(1);
        let group = group_of(&[&a]);
        group.midi_effects.edit(|s| s.push(transposer(12)));
        group.midi_effects.set_enabled(!on);
        let publish = |chain_runs: bool| {
            let (to, from) = if chain_runs {
                (&group, &a)
            } else {
                (&a, &group)
            };
            from.set_midi_notes(Vec::new());
            to.set_midi_notes(one_per_block(6));
        };
        publish(!on);
        let harness = playing(vec![a.clone(), group.clone()]);
        harness.render_block();
        harness.render_block();
        group.midi_effects.set_enabled(on);
        if race {
            harness.render_block();
        }
        publish(on);
        while harness.last_serial() < 6 {
            harness.render_block();
        }
        let ons: Vec<u8> = heard(&notes)
            .iter()
            .filter(|&&(_, on, _)| on)
            .map(|&(k, _, _)| k)
            .collect();
        let plain = |b: u8| 60 + 2 * b;
        let switched_at = if race { 3 } else { 2 };
        let expected: Vec<u8> = (0..6u8)
            .map(|b| {
                let through_chain = if b < 2 {
                    !on
                } else if b < switched_at {
                    // The chain has switched, the notes are still where they were: the old
                    // path, unchanged, or the Group passing them through.
                    false
                } else {
                    on
                };
                plain(b) + if through_chain { 12 } else { 0 }
            })
            .collect();
        assert_eq!(ons, expected, "on {on} race {race}");
    }
}

#[test]
fn a_muted_member_and_a_frozen_member_play_none_of_the_groups_notes() {
    let (muted, heard_muted) = tracked_track(1);
    let (frozen, heard_frozen) = tracked_track(2);
    let (open, heard_open) = tracked_track(3);
    let group = group_of(&[&muted, &frozen, &open]);
    group.set_midi_notes(vec![placed(60, 100, 80)]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    muted.set_muted(true);
    let frames = 4 * BLOCK;
    let buffer = Arc::new(AudioBuffer {
        samples: vec![0.25; frames * 2],
        frames,
    });
    frozen.set_frozen(Some(FrozenAudio::new(buffer, 0, TapPoint::Dry)));
    playing(vec![muted, frozen, open, group]).render_block();
    assert!(heard(&heard_muted).is_empty());
    assert!(heard(&heard_frozen).is_empty());
    assert_eq!(heard(&heard_open), [(72, true, 100), (72, false, 180)]);
}

#[test]
fn a_muted_groups_chain_keeps_running_and_its_members_mute_decides_as_before() {
    // The GUI mutes a muted Group's members too; a member a freeze render forces unmuted
    // still hears the chain, as it heard the Group's notes before.
    let (state, slot) = fake_midi_fx(12, true);
    let (a, notes) = tracked_track(1);
    let group = group_of(&[&a]);
    group.set_midi_notes(vec![placed(60, 100, 80)]);
    group.midi_effects.edit(|s| s.push(slot));
    group.set_muted(true);
    let harness = playing(vec![a.clone(), group]);
    harness.render_block();
    assert_eq!(heard(&notes), [(72, true, 100), (72, false, 180)]);
    let before = state.processes.load(Ordering::SeqCst);
    a.set_muted(true);
    harness.render_block();
    assert_eq!(
        state.processes.load(Ordering::SeqCst),
        before + 1,
        "no reset, no skip"
    );
    assert_eq!(heard(&notes).len(), 2, "a muted member takes nothing");
}

#[test]
fn a_missed_lock_on_the_groups_slot_skips_its_block_and_keeps_its_live_keys_queued() {
    let (a, notes) = tracked_track(1);
    let group = group_of(&[&a]);
    group.set_midi_notes(vec![placed(60, 100, 80)]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    group.note_on(64, 90);
    let harness = playing(vec![a, group.clone()]);
    {
        let _busy = group.instrument_mutex_for_test().lock_for_test();
        harness.render_block();
    }
    assert!(heard(&notes).is_empty(), "nothing of the Group this block");
    assert!(
        harness
            .dropouts
            .lost_instrument_lock
            .load(Ordering::Relaxed)
            >= 1
    );
    harness.render_block();
    assert_eq!(heard(&notes), [(76, true, 0)], "the queued key, next block");
}

#[test]
fn a_missed_lock_on_a_slot_of_the_groups_chain_passes_the_notes_through_and_counts_one_lost_effect_lock(
) {
    let slot = transposer(12);
    let (a, notes) = tracked_track(1);
    let group = group_of(&[&a]);
    group.set_midi_notes(vec![placed(60, 100, 80)]);
    group.midi_effects.edit(|s| s.push(slot.clone()));
    let harness = playing(vec![a, group]);
    {
        let _busy = slot.processor.lock_for_test();
        harness.render_block();
    }
    assert_eq!(heard(&notes), [(60, true, 100), (60, false, 180)]);
    assert_eq!(harness.dropouts.lost_effect_lock.load(Ordering::Relaxed), 1);
}

#[test]
fn the_group_pre_pass_allocates_nothing_over_many_blocks_with_notes() {
    let members: Vec<_> = (1..=3)
        .map(|id| tone_track(id, Vec::new(), &[transposer(-5)]))
        .collect();
    let group = group_of(&members.iter().collect::<Vec<_>>());
    group.set_midi_notes(
        (0..300usize)
            .map(|b| placed(40 + (b % 40) as u8, (b * BLOCK + 10) as u32, 100))
            .collect(),
    );
    group
        .midi_effects
        .edit(|s| s.extend([transposer(12), transposer(1)]));
    let mut tracks = members.clone();
    tracks.push(group);
    let harness = playing(tracks);
    let mut scratch = BlockScratch::new(BLOCK);
    for _ in 0..8 {
        harness.render_into(&mut scratch);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for block in 0..200 {
        if block % 50 == 0 {
            harness.panic_generation.fetch_add(1, Ordering::Release);
        }
        harness.render_into(&mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees) over 200 blocks");
    assert!(
        logged(&members[0]).iter().any(|&(key, _, _)| key >= 48),
        "the notes did go through both chains"
    );
}

#[test]
fn the_parallel_graph_matches_the_serial_mix_bit_for_bit_with_a_group_chain_feeding_several_members(
) {
    let build = |seed: u64| {
        let members: Vec<_> = (0..4u64)
            .map(|i| {
                let own = (0..3)
                    .map(|n| {
                        placed(
                            30 + ((seed + i + n) % 20) as u8,
                            (n * 151 + i * 17) as u32 % 600,
                            70,
                        )
                    })
                    .collect();
                let chain: Vec<_> = (0..(seed + i) % 2)
                    .map(|s| transposer((seed + i + s) as i32 % 5 - 2))
                    .collect();
                let track = tone_track(i + 1, own, &chain);
                track.set_output_gain(40.0 + 10.0 * i as f32);
                track
            })
            .collect();
        let group = group_of(&members.iter().collect::<Vec<_>>());
        group.set_midi_notes(
            (0..12)
                .map(|n| {
                    let pitch = 50 + ((seed * 7 + n * 3) % 30) as u8;
                    // Long enough that the switch-off below force-ends held keys.
                    placed(pitch, (n * 97) as u32 % 600, 200 + (n * 37) as u32 % 400)
                })
                .collect(),
        );
        group
            .midi_effects
            .edit(|s| s.extend((0..1 + seed % 2).map(|k| transposer((seed + k) as i32 % 7 - 3))));
        let mut tracks = members;
        tracks.push(group.clone());
        (playing(tracks), group)
    };
    let digest = |(harness, group): &(MixHarness, Arc<TrackHandle>)| {
        let mut out = Vec::new();
        for block in 0..10 {
            if block == 5 {
                group.midi_effects.set_enabled(false);
            }
            out.extend(harness.render_frames(64));
        }
        out.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
    };
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    for seed in 0..8 {
        let serial = digest(&build(seed));
        assert!(serial.iter().any(|&s| s != 0), "seed {seed} plays");
        for k in 0..=3 {
            let rig = build(seed);
            rig.0.enable_graph_for_test(pool.clone(), 3, Some(k));
            assert_eq!(digest(&rig), serial, "seed {seed} k {k}");
        }
    }
}

// ---- Held notes: a Group's force-ends reach every member, once ----

/// Two members (`a` with `a_chain` of its own) holding the Group's written 60 as 72 through
/// its transposer (the second slot a pass-through, so removing the first leaves a running
/// chain), one block in.
struct Holding {
    a: Arc<TrackHandle>,
    heard_a: Heard,
    b: Arc<TrackHandle>,
    heard_b: Heard,
    group: Arc<TrackHandle>,
    harness: MixHarness,
    slot: Arc<EffectSlot>,
    state: Arc<FakeState>,
}

fn group_holding_72(a_chain: &[Arc<EffectSlot>]) -> Holding {
    let (state, slot) = fake_midi_fx(12, true);
    let (a, heard_a) = tracked_track(1);
    let (b, heard_b) = tracked_track(2);
    a.midi_effects.edit(|s| s.extend(a_chain.iter().cloned()));
    let group = group_of(&[&a, &b]);
    group.set_midi_notes(vec![placed(60, 100, 24_000)]);
    let missing = slot_of("Missing", Box::new(NoopEffect), Vec::new());
    group
        .midi_effects
        .edit(|s| s.extend([slot.clone(), missing]));
    let harness = playing(vec![a.clone(), b.clone(), group.clone()]);
    harness.render_block();
    assert_eq!(heard(&heard_b), [(72, true, 100)]);
    Holding {
        a,
        heard_a,
        b,
        heard_b,
        group,
        harness,
        slot,
        state,
    }
}

/// The note-offs `heard` got for `key`.
fn offs_of(heard_by: &Heard, key: u8) -> Vec<(u8, bool, u32)> {
    heard(heard_by)
        .into_iter()
        .filter(|&(k, on, _)| k == key && !on)
        .collect()
}

#[test]
fn a_transposed_group_note_held_on_two_members_gets_its_off_on_the_transposed_key_on_both_exactly_once(
) {
    type Action = fn(&Holding);
    let actions: [(&str, Action); 6] = [
        ("chain switched off", |h| {
            h.group.midi_effects.set_enabled(false)
        }),
        ("slot bypassed", |h| h.slot.set_bypassed(true)),
        ("slot removed", |h| {
            h.group
                .midi_effects
                .edit(|s| s.retain(|x| x.id != h.slot.id))
        }),
        ("plugin restarted", |h| {
            h.state.request_restart();
            assert!(h.slot.service_restart(None).is_some());
        }),
        ("Stop", |h| {
            h.harness.playing.store(false, Ordering::Relaxed);
            h.harness.reset_generation.fetch_add(1, Ordering::Release);
        }),
        ("panic", |h| {
            h.harness.panic_generation.fetch_add(1, Ordering::Release);
        }),
    ];
    for (what, action) in actions {
        let h = group_holding_72(&[]);
        action(&h);
        h.harness.render_block();
        h.harness.render_block();
        // A panic leaves the transport playing: the Group chases its written note again.
        let chased = what == "panic";
        let expected: &[u8] = if chased { &[72] } else { &[] };
        for (member, notes) in [(&h.a, &h.heard_a), (&h.b, &h.heard_b)] {
            assert_eq!(
                offs_of(notes, 72),
                [(72, false, 0)],
                "{what}: one off at frame 0"
            );
            assert_eq!(sounding(notes), expected, "{what}: nothing hangs");
            assert_eq!(member.midi_held.group_holds(0, 72), chased, "{what}");
        }
        assert_eq!(h.group.midi_held.chain_holds(0, 72), chased, "{what}");
    }
}

#[test]
fn a_member_with_its_own_chain_sees_the_groups_forced_off_through_it_and_its_held_keys_end_clean() {
    let h = group_holding_72(&[transposer(7)]);
    assert_eq!(heard(&h.heard_a), [(79, true, 100)]);
    assert!(h.a.midi_held.chain_holds(0, 79));
    h.group.midi_effects.set_enabled(false);
    h.harness.render_block();
    h.harness.render_block();
    assert_eq!(
        offs_of(&h.heard_a, 79),
        [(79, false, 0)],
        "through its own chain"
    );
    assert!(sounding(&h.heard_a).is_empty());
    assert!(!h.a.midi_held.chain_holds(0, 79));
    assert!(!h.a.midi_held.group_holds(0, 72));
    assert_eq!(offs_of(&h.heard_b, 72), [(72, false, 0)]);
}

#[test]
fn a_force_end_due_while_the_group_pre_pass_cannot_run_is_sent_in_the_next_block_that_can() {
    let h = group_holding_72(&[]);
    h.group.midi_effects.set_enabled(false);
    {
        let _busy = h.group.instrument_mutex_for_test().lock_for_test();
        h.harness.render_block();
    }
    for notes in [&h.heard_a, &h.heard_b] {
        assert_eq!(
            heard(notes),
            [(72, true, 100)],
            "nothing while the pass cannot run"
        );
    }
    assert!(
        h.group.midi_held.chain_holds(0, 72),
        "the bit stays meanwhile"
    );
    h.harness.render_block();
    for notes in [&h.heard_a, &h.heard_b] {
        assert_eq!(heard(notes), [(72, true, 100), (72, false, 0)]);
    }
}

#[test]
fn a_member_moved_out_of_the_group_while_a_group_note_sounds_on_it_gets_that_notes_off_once() {
    let h = group_holding_72(&[]);
    h.a.set_note_group(None);
    h.harness
        .publish_tracks(vec![h.a.clone(), h.b.clone(), h.group.clone()]);
    h.harness.render_block();
    assert_eq!(heard(&h.heard_a), [(72, true, 100), (72, false, 0)]);
    assert_eq!(
        heard(&h.heard_b),
        [(72, true, 100)],
        "still held on the member"
    );
    h.group.midi_effects.set_enabled(false);
    h.harness.render_block();
    h.harness.render_block();
    assert_eq!(offs_of(&h.heard_a, 72).len(), 1, "no second off");
    assert_eq!(offs_of(&h.heard_b, 72), [(72, false, 0)]);
}

#[test]
fn a_member_whose_instrument_is_swapped_gets_no_stale_off_from_the_group_later() {
    let h = group_holding_72(&[]);
    let new = Heard::default();
    h.a.set_instrument(Some(Box::new(LiveTrackingInstrument {
        heard: new.clone(),
    })));
    h.harness.render_block();
    assert!(!h.a.midi_held.group_holds(0, 72), "forgotten");
    h.group.midi_effects.set_enabled(false);
    h.harness.render_block();
    h.harness.render_block();
    assert!(
        heard(&new).is_empty(),
        "the new instrument never had the note"
    );
    assert_eq!(offs_of(&h.heard_b, 72), [(72, false, 0)]);
}

#[test]
fn a_muted_member_ends_the_groups_keys_it_holds_and_takes_no_later_off() {
    let h = group_holding_72(&[]);
    h.a.set_muted(true);
    h.harness.render_block();
    assert_eq!(heard(&h.heard_a), [(72, true, 100), (72, false, 0)]);
    h.group.midi_effects.set_enabled(false);
    h.a.set_muted(false);
    h.harness.render_block();
    h.harness.render_block();
    assert_eq!(offs_of(&h.heard_a, 72).len(), 1);
    assert_eq!(offs_of(&h.heard_b, 72), [(72, false, 0)]);
}

#[test]
fn nothing_is_forced_on_the_members_at_a_loop_wrap_or_a_seek_while_a_group_key_is_held() {
    let (a, notes) = tracked_track(1);
    let group = group_of(&[&a]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    let harness = playing(vec![a.clone(), group.clone()]);
    harness.song_end_beats.set(16.0);
    harness.loop_range.store(0.0, 0.05);
    group.note_on(64, 90);
    let mut wrapped = false;
    for _ in 0..12 {
        let before = harness.playhead_samples.load(Ordering::Relaxed);
        harness.render_block();
        wrapped |= harness.playhead_samples.load(Ordering::Relaxed) < before + BLOCK as u64;
    }
    assert!(wrapped, "the loop wrapped");
    harness.post_seek(0.02);
    for _ in 0..3 {
        harness.render_block();
    }
    assert_eq!(sounding(&notes), [76], "the key sounds on");
    assert!(heard(&notes).iter().all(|&(_, on, _)| on), "no off at all");
    assert!(a.midi_held.group_holds(0, 76));
}

// ---- Latency: the Group's chain counts as each member's ----

#[test]
fn the_groups_chain_of_64_samples_raises_each_members_own_latency_by_64_the_groups_by_none_and_a_frozen_members_by_none(
) {
    let (a, _) = tracked_track(1);
    let (b, _) = tracked_track(2);
    let (frozen, _) = tracked_track(3);
    a.instrument_latency.store(10, Ordering::Relaxed);
    let group = group_of(&[&a, &b, &frozen]);
    let frames = 4 * BLOCK;
    let buffer = Arc::new(AudioBuffer {
        samples: vec![0.0; frames * 2],
        frames,
    });
    frozen.set_frozen(Some(FrozenAudio::new(buffer, 0, TapPoint::Dry)));
    let harness = playing(vec![a.clone(), b.clone(), frozen.clone(), group.clone()]);
    harness.render_block();
    assert_eq!((a.own_latency(), b.own_latency()), (10, 0));
    group.midi_effects.edit(|s| s.push(note_delay_slot()));
    harness.render_block();
    assert_eq!(a.own_latency(), 10 + 64);
    assert_eq!(b.own_latency(), 64);
    assert_eq!(b.group_midi_latency(), 64, "what the member's cache shows");
    assert_eq!(
        group.own_latency(),
        0,
        "the Group's own audio is not delayed"
    );
    assert_eq!(frozen.own_latency(), 0, "the file holds it");
}

/// The Group's clip at frame 100 through a MIDI effect that delays it 64 frames and says so,
/// and a track outside the Group with the same note: each, heard alone, starts at frame 164.
#[test]
fn two_members_behind_a_latent_group_chain_stay_sample_aligned_with_a_track_outside_the_group() {
    let arrival = |audible: u64| {
        let a = tone_track(1, Vec::new(), &[]);
        let b = tone_track(2, Vec::new(), &[]);
        let outside = tone_track(3, vec![placed(60, 100, 2000)], &[]);
        let group = group_of(&[&a, &b]);
        group.set_midi_notes(vec![placed(60, 100, 2000)]);
        group.midi_effects.edit(|s| s.push(note_delay_slot()));
        for track in [&a, &b, &outside] {
            track.set_muted(track.id() != audible);
        }
        let harness = playing(vec![a, b, outside, group]);
        onset(&harness.render_block())
    };
    assert_eq!(arrival(1), Some(100 + 64), "the first member");
    assert_eq!(arrival(2), Some(100 + 64), "the second member");
    assert_eq!(arrival(3), Some(100 + 64), "compensated to match");
}

// ---- A Group clip whose "MIDI effects" box is off ----

#[test]
fn a_group_clip_with_its_midi_effects_off_reaches_the_members_as_written_and_the_next_clip_goes_through_both_chains(
) {
    let (a, heard_a) = tracked_track(1);
    let (b, heard_b) = tracked_track(2);
    a.midi_effects.edit(|s| s.push(transposer(7)));
    let group = group_of(&[&a, &b]);
    group.set_midi_notes(vec![bypassing(60, 100, 80), placed(62, 200, 40)]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    playing(vec![a, b, group]).render_block();
    assert_eq!(
        heard(&heard_a),
        [
            (60, true, 100),
            (60, false, 180),
            (81, true, 200),
            (81, false, 240)
        ]
    );
    assert_eq!(
        heard(&heard_b),
        [
            (60, true, 100),
            (60, false, 180),
            (74, true, 200),
            (74, false, 240)
        ]
    );
}

// ---- Lit keys and a Groovebox Play ----

#[test]
fn a_groups_clip_lights_the_keys_its_members_play() {
    let (a, _) = tracked_track(1);
    let (b, _) = tracked_track(2);
    let group = group_of(&[&a, &b]);
    group.set_midi_notes(vec![placed(60, 100, 300)]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    let harness = playing(vec![a.clone(), b.clone(), group]);
    harness.render_block();
    for member in [&a, &b] {
        assert!(member.is_note_active(72), "lit while it sounds");
        assert!(!member.is_note_active(60));
    }
    harness.render_block();
    for member in [&a, &b] {
        assert!(!member.is_note_active(72), "dark after its off");
    }
}

#[test]
fn a_member_a_groovebox_play_has_taken_plays_none_of_the_groups_chain_output_and_the_other_does() {
    let (a, heard_a) = tracked_track(1);
    let (b, heard_b) = tracked_track(2);
    let group = group_of(&[&a, &b]);
    group.set_midi_notes(vec![placed(60, 100, 80)]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    a.set_group_notes_withheld(true);
    playing(vec![a, b, group]).render_block();
    assert!(heard(&heard_a).is_empty(), "taken by the Play");
    assert_eq!(heard(&heard_b), [(72, true, 100), (72, false, 180)]);
}

#[test]
fn the_group_pre_pass_allocates_nothing_while_it_force_ends_notes_on_its_members() {
    // Long notes held through bypass toggles, chain switch-offs and a member's mute.
    let notes = (0..40)
        .map(|b| placed(40 + b as u8, (b * 5 * BLOCK + 10) as u32, 4 * BLOCK as u32))
        .collect();
    let slot = transposer(12);
    let members: Vec<_> = (1..=2)
        .map(|id| tone_track(id, Vec::new(), &[transposer(-5)]))
        .collect();
    let group = group_of(&members.iter().collect::<Vec<_>>());
    group.set_midi_notes(notes);
    group
        .midi_effects
        .edit(|s| s.extend([slot.clone(), transposer(1)]));
    let mut tracks = members.clone();
    tracks.push(group.clone());
    let harness = playing(tracks);
    let mut scratch = BlockScratch::new(BLOCK);
    for _ in 0..8 {
        harness.render_into(&mut scratch);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for block in 0..150 {
        match block % 30 {
            3 => slot.set_bypassed(true),
            9 => slot.set_bypassed(false),
            15 => members[0].set_muted(true),
            18 => members[0].set_muted(false),
            21 => group.midi_effects.set_enabled(false),
            27 => group.midi_effects.set_enabled(true),
            _ => {}
        }
        harness.render_into(&mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees) over 150 blocks");
}

// ---- Notes around a latent Group chain wait as long as its output ----

#[test]
fn a_members_own_clip_behind_a_group_chain_of_64_frames_is_aligned_with_the_groups_clip_on_it_and_with_a_track_outside(
) {
    let arrival = |audible: u64, on_the_group: bool| {
        let own = if on_the_group {
            Vec::new()
        } else {
            vec![placed(60, 100, 2000)]
        };
        let a = tone_track(1, own, &[]);
        let outside = tone_track(3, vec![placed(60, 100, 2000)], &[]);
        let group = group_of(&[&a]);
        if on_the_group {
            group.set_midi_notes(vec![placed(60, 100, 2000)]);
        }
        group.midi_effects.edit(|s| s.push(note_delay_slot()));
        for track in [&a, &outside] {
            track.set_muted(track.id() != audible);
        }
        let harness = playing(vec![a, outside, group]);
        onset(&harness.render_block())
    };
    assert_eq!(arrival(1, false), Some(100 + 64), "the member's own clip");
    assert_eq!(arrival(1, true), Some(100 + 64), "the Group's clip on it");
    assert_eq!(arrival(3, false), Some(100 + 64), "compensated to match");
}

#[test]
fn a_bypassing_group_clip_waits_for_the_group_chain_and_the_members_own_and_is_aligned_with_the_rest(
) {
    // 0: a bypassing Group clip; 1: a Group clip through both chains; 2: the member's own clip;
    // 3: a track outside the Group.
    let arrival = |case: u32| {
        let note = || placed(60, 100, 2000);
        let a = tone_track(
            1,
            if case == 2 { vec![note()] } else { Vec::new() },
            &[note_delay_slot()],
        );
        let outside = tone_track(3, vec![note()], &[]);
        let group = group_of(&[&a]);
        match case {
            0 => group.set_midi_notes(vec![bypassing(60, 100, 2000)]),
            1 => group.set_midi_notes(vec![note()]),
            _ => {}
        }
        group.midi_effects.edit(|s| s.push(note_delay_slot()));
        a.set_muted(case == 3);
        outside.set_muted(case != 3);
        let harness = playing(vec![a, outside, group]);
        onset(&harness.render_block())
    };
    for case in 0..4 {
        assert_eq!(arrival(case), Some(100 + 64 + 64), "case {case}");
    }
}

#[test]
fn a_link_gone_while_a_group_note_on_is_held_back_on_a_member_never_lets_it_sound() {
    let (a, heard_a) = tracked_track(1);
    a.midi_effects.edit(|s| s.push(note_delay_slot()));
    let group = group_of(&[&a]);
    // Around the member's chain: its on at 240 is held back to 304.
    group.set_midi_notes(vec![bypassing(60, 240, 100)]);
    let harness = playing(vec![a.clone(), group.clone()]);
    harness.render_block();
    assert!(heard(&heard_a).is_empty());
    assert!(a.midi_held.delays.bypass.is_queued());
    a.set_note_group(None);
    harness.publish_tracks(vec![a.clone(), group.clone()]);
    for _ in 0..3 {
        harness.render_block();
    }
    assert!(
        !heard(&heard_a).iter().any(|&(_, on, _)| on),
        "{:?}",
        heard(&heard_a)
    );
    assert!(sounding(&heard_a).is_empty());
    assert!(!a.midi_held.delays.is_queued());
}

/// A member's log is one lateness throughout: the Group chain's 64 (its output and the member's
/// own notes held back as long), plus the member's own chain's 64 when it has one; a member a
/// Groovebox Play has taken plays none of the Group's output and logs its own chain's only.
/// Every logged note less that lateness is on its written frame.
#[test]
fn a_group_members_log_is_late_by_the_groups_chain_plus_its_own_and_every_note_in_it_alike() {
    let (a, _) = tracked_track(1);
    let (b, _) = tracked_track(2);
    let (c, _) = tracked_track(3);
    b.midi_effects.edit(|s| s.push(note_delay_slot()));
    c.midi_effects.edit(|s| s.push(note_delay_slot()));
    c.set_group_notes_withheld(true);
    for member in [&a, &b, &c] {
        member.set_note_listeners(1);
        member.set_midi_notes(vec![placed(60, 60, 30)]);
    }
    let group = group_of(&[&a, &b, &c]);
    group.set_midi_notes(vec![placed(67, 20, 30)]);
    group.midi_effects.edit(|s| s.push(note_delay_slot()));
    let harness = playing(vec![a.clone(), b.clone(), c.clone(), group]);
    harness.render_block();
    let mut copy = Vec::with_capacity(crate::note_log::NOTE_LOG_ROOM);
    let mut log = |track: &TrackHandle| {
        let late = track
            .copy_note_log(
                harness.last_serial(),
                &mut copy,
                &DropoutCounters::default(),
            )
            .expect("the member logged this block");
        let on_song: Vec<_> = copy
            .iter()
            .map(|e| (e.key, e.kind == TapKind::NoteOn, e.offset_frames - late))
            .collect();
        (late, on_song)
    };
    let written = vec![
        (67, true, 20),
        (67, false, 50),
        (60, true, 60),
        (60, false, 90),
    ];
    assert_eq!(log(&a), (64, written.clone()), "the Group's chain");
    assert_eq!(log(&b), (128, written), "the Group's chain and its own");
    assert_eq!(
        log(&c),
        (64, vec![(60, true, 60), (60, false, 90)]),
        "its own chain only"
    );
}

#[test]
fn a_group_with_a_midi_chain_and_no_members_reports_none_of_that_chains_latency() {
    let group = group_of(&[]);
    group.midi_effects.edit(|s| s.push(note_delay_slot()));
    let harness = playing(vec![group.clone()]);
    harness.render_block();
    assert_eq!(group.own_latency(), 0);
}

#[test]
fn a_groups_forced_off_at_frame_0_does_not_cut_a_members_own_note_starting_on_that_key_there() {
    let h = group_holding_72(&[]);
    // The member's own 72 from the second block's first frame.
    h.a.set_midi_notes(vec![placed(72, BLOCK as u32, 100)]);
    h.group.midi_effects.set_enabled(false);
    h.harness.render_block();
    assert_eq!(
        heard(&h.heard_a),
        [
            (72, true, 100),
            (72, false, 0),
            (72, true, 0),
            (72, false, 100)
        ]
    );
}

/// Members with latent chains of their own under a latent Group chain, bypassing notes on
/// both, and a track outside with a latent chain: each slot reports a latency and delays
/// nothing, so no plugin allocates.
fn latent_group_rig(seed: u64) -> (MixHarness, Vec<Arc<EffectSlot>>) {
    let mut slots = Vec::new();
    let mut latent = |semitones: i32, latency: u32| {
        let slot = latent_transposer(semitones, latency);
        slots.push(slot.clone());
        slot
    };
    let notes = |base: u8, i: u64| {
        (0..6)
            .map(|n| PlacedMidiNote {
                bypass: (seed + i + n).is_multiple_of(2),
                ..placed(
                    base + ((seed + i * 5 + n * 3) % 24) as u8,
                    (n * 113 + i * 29) as u32 % 700,
                    50 + (n * 41) as u32 % 300,
                )
            })
            .collect::<Vec<_>>()
    };
    let members: Vec<_> = (0..3u64)
        .map(|i| {
            let chain = [latent(i as i32 - 1, 40 + 70 * ((seed + i) % 3) as u32)];
            let chain = if i == 2 { &chain[..0] } else { &chain[..] };
            let track = tone_track(i + 1, notes(40, i), chain);
            track.set_output_gain(40.0 + 10.0 * i as f32);
            track
        })
        .collect();
    let group = group_of(&members.iter().collect::<Vec<_>>());
    group.set_midi_notes(notes(55, 7));
    group
        .midi_effects
        .edit(|s| s.push(latent(12, 100 + 50 * (seed % 3) as u32)));
    let outside = tone_track(9, notes(48, 9), &[latent(5, 64)]);
    let mut tracks = members;
    tracks.extend([group, outside]);
    (playing(tracks), slots)
}

#[test]
fn the_stage_with_its_delay_lines_allocates_nothing_over_many_blocks_with_bypassing_notes_and_group_members(
) {
    let (harness, slots) = latent_group_rig(1);
    let mut scratch = BlockScratch::new(BLOCK);
    for _ in 0..8 {
        harness.render_into(&mut scratch);
    }
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for block in 0..200usize {
        if block % 50 == 0 {
            harness.panic_generation.fetch_add(1, Ordering::Release);
        }
        if block % 7 == 0 {
            for (i, slot) in slots.iter().enumerate() {
                slot.latency
                    .store(((block + 31 * i) % 300) as u32, Ordering::Relaxed);
            }
        }
        harness.render_into(&mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees) over 200 blocks");
}

#[test]
fn the_parallel_graph_matches_the_serial_mix_bit_for_bit_with_latent_chains_bypassing_notes_and_group_members(
) {
    let digest = |(harness, slots): &(MixHarness, Vec<Arc<EffectSlot>>)| {
        let mut out = Vec::new();
        for block in 0..16 {
            if block == 6 {
                // The latency falls with notes held back, then rises again.
                slots[0].latency.store(0, Ordering::Relaxed);
                slots[2].latency.store(280, Ordering::Relaxed);
            }
            out.extend(harness.render_frames(64));
        }
        out.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
    };
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    for seed in 0..8 {
        let serial = digest(&latent_group_rig(seed));
        assert!(serial.iter().any(|&s| s != 0), "seed {seed} plays");
        for k in 0..=3 {
            let rig = latent_group_rig(seed);
            rig.0.enable_graph_for_test(pool.clone(), 3, Some(k));
            assert_eq!(digest(&rig), serial, "seed {seed} k {k}");
        }
    }
}

// ---- A member back from a mute or a freeze chases the Group's sounding notes ----

/// Members `a` and `b` of a Group transposing by 12 whose clip holds `note`; `a` logs its notes.
fn chase_rig(note: PlacedMidiNote) -> (MixHarness, Arc<TrackHandle>, Heard, Heard) {
    let (a, heard_a) = tracked_track(1);
    let (b, heard_b) = tracked_track(2);
    a.set_note_listeners(1);
    let group = group_of(&[&a, &b]);
    group.set_midi_notes(vec![note]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    let harness = playing(vec![a.clone(), b, group]);
    (harness, a, heard_a, heard_b)
}

/// The velocity of each note-on in `track`'s log of the last block, by key.
fn logged_velocities(track: &TrackHandle) -> Vec<(u8, u8)> {
    track
        .note_out
        .contents()
        .iter()
        .filter(|e| e.kind == TapKind::NoteOn)
        .map(|e| (e.key, e.a as u8))
        .collect()
}

#[test]
fn a_member_unmuted_while_a_group_clip_note_sounds_gets_it_at_frame_0_transposed_with_its_velocity_and_its_off_once_at_its_end(
) {
    let note = PlacedMidiNote {
        velocity: 77,
        ..placed(60, 100, 4 * BLOCK as u32)
    };
    let (harness, a, heard_a, heard_b) = chase_rig(note);
    harness.render_block();
    a.set_muted(true);
    harness.render_block();
    a.set_muted(false);
    harness.render_block();
    assert_eq!(
        heard(&heard_a),
        [(72, true, 100), (72, false, 0), (72, true, 0)]
    );
    assert_eq!(logged_velocities(&a), [(72, 77)], "the note's velocity");
    assert!(a.midi_held.group_holds(0, 72));
    for _ in 0..3 {
        harness.render_block();
    }
    assert_eq!(
        heard(&heard_a)[3..],
        [(72, false, 100)],
        "its off once, at the note's end"
    );
    assert_eq!(
        heard(&heard_b),
        [(72, true, 100), (72, false, 100)],
        "the member never muted hears nothing extra"
    );
}

#[test]
fn a_group_note_that_began_during_the_mute_is_chased_too() {
    let (harness, a, heard_a, _) = chase_rig(placed(60, BLOCK as u32 + 50, 2 * BLOCK as u32));
    a.set_muted(true);
    harness.render_block();
    harness.render_block();
    a.set_muted(false);
    harness.render_block();
    assert_eq!(heard(&heard_a), [(72, true, 0)]);
    harness.render_block();
    assert_eq!(heard(&heard_a), [(72, true, 0), (72, false, 50)]);
}

#[test]
fn a_group_note_that_ended_during_the_mute_is_not_chased() {
    let (harness, a, heard_a, heard_b) = chase_rig(placed(60, 100, BLOCK as u32));
    harness.render_block();
    a.set_muted(true);
    harness.render_block();
    a.set_muted(false);
    harness.render_block();
    harness.render_block();
    assert_eq!(heard(&heard_a), [(72, true, 100), (72, false, 0)]);
    assert_eq!(heard(&heard_b), [(72, true, 100), (72, false, 100)]);
}

#[test]
fn a_member_soloed_away_and_back_chases_the_sounding_group_note_as_after_a_mute() {
    let (harness, a, heard_a, heard_b) = chase_rig(placed(60, 100, 4 * BLOCK as u32));
    harness.render_block();
    // A solo on the other member reaches the engine as this one's mute flag, and ending it
    // clears the flag again.
    a.set_muted(true);
    harness.render_block();
    harness.render_block();
    a.set_muted(false);
    harness.render_block();
    assert_eq!(
        heard(&heard_a),
        [(72, true, 100), (72, false, 0), (72, true, 0)]
    );
    harness.render_block();
    assert_eq!(heard(&heard_a)[3..], [(72, false, 100)]);
    assert_eq!(heard(&heard_b), [(72, true, 100), (72, false, 100)]);
}

#[test]
fn an_unfrozen_member_chases_the_sounding_group_note_after_its_reset() {
    let (harness, a, heard_a, _) = chase_rig(placed(60, 100, 4 * BLOCK as u32));
    harness.render_block();
    let frames = 8 * BLOCK;
    let buffer = Arc::new(AudioBuffer {
        samples: vec![0.0; frames * 2],
        frames,
    });
    a.set_frozen(Some(FrozenAudio::new(buffer, 0, TapPoint::Dry)));
    harness.render_block();
    assert_eq!(heard(&heard_a), [(72, true, 100)], "nothing while frozen");
    a.set_frozen(None);
    harness.render_block();
    assert_eq!(
        heard(&heard_a),
        [(72, true, 100), (72, false, 0), (72, true, 0)],
        "the reset's off, then the chase"
    );
    harness.render_block();
    harness.render_block();
    assert_eq!(heard(&heard_a)[3..], [(72, false, 100)]);
}

#[test]
fn a_group_note_from_a_live_key_is_not_chased_on_unmute() {
    let (a, heard_a) = tracked_track(1);
    let group = group_of(&[&a]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    let harness = playing(vec![a.clone(), group.clone()]);
    group.note_on(64, 90);
    harness.render_block();
    assert_eq!(sounding(&heard_a), [76]);
    a.set_muted(true);
    harness.render_block();
    a.set_muted(false);
    harness.render_block();
    harness.render_block();
    assert!(sounding(&heard_a).is_empty(), "{:?}", heard(&heard_a));
    assert_eq!(heard(&heard_a).len(), 2, "its on and the mute's off");
}

#[test]
fn a_group_note_whose_on_falls_in_the_first_unmuted_block_is_heard_once_not_twice() {
    let (harness, a, heard_a, _) = chase_rig(placed(60, BLOCK as u32 + 50, 80));
    a.set_muted(true);
    harness.render_block();
    a.set_muted(false);
    harness.render_block();
    assert_eq!(heard(&heard_a), [(72, true, 50), (72, false, 130)]);
}

/// A member with a transposing chain of its own (+7) in a Group transposing by 12 whose clip
/// holds `note`, rendered one block: the harness, the member, what it heard, the Group.
fn member_with_a_chain(
    note: PlacedMidiNote,
) -> (MixHarness, Arc<TrackHandle>, Heard, Arc<TrackHandle>) {
    let (a, heard_a) = tracked_track(1);
    a.midi_effects.edit(|s| s.push(transposer(7)));
    let group = group_of(&[&a]);
    group.set_midi_notes(vec![note]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    let harness = playing(vec![a.clone(), group.clone()]);
    harness.render_block();
    (harness, a, heard_a, group)
}

#[test]
fn a_bypassing_group_note_is_chased_with_its_bypass_flag_around_the_members_chain() {
    let (harness, a, heard_a, _) = member_with_a_chain(bypassing(60, 100, 4 * BLOCK as u32));
    assert_eq!(heard(&heard_a), [(60, true, 100)], "as written");
    a.set_muted(true);
    harness.render_block();
    assert_eq!(
        heard(&heard_a),
        [(60, true, 100), (60, false, 0)],
        "the mute's off, around the member's chain"
    );
    a.set_muted(false);
    harness.render_block();
    harness.render_block();
    harness.render_block();
    assert_eq!(
        heard(&heard_a),
        [
            (60, true, 100),
            (60, false, 0),
            (60, true, 0),
            (60, false, 100)
        ],
        "chased as written, around both chains, and ended once"
    );
}

#[test]
fn a_member_with_its_own_chain_muted_while_a_bypassing_group_note_sounds_hears_one_off_at_frame_0_and_nothing_more(
) {
    let (harness, a, heard_a, _) = member_with_a_chain(bypassing(60, 100, 4 * BLOCK as u32));
    a.set_muted(true);
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(heard(&heard_a), [(60, true, 100), (60, false, 0)]);
    assert!(!a.midi_held.group_holds(0, 60));
}

#[test]
fn a_member_with_its_own_chain_muted_while_a_group_note_through_it_sounds_hears_one_off_on_the_key_its_chain_made(
) {
    let (harness, a, heard_a, _) = member_with_a_chain(placed(60, 100, 4 * BLOCK as u32));
    assert_eq!(heard(&heard_a), [(79, true, 100)], "through both chains");
    a.set_muted(true);
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(heard(&heard_a), [(79, true, 100), (79, false, 0)]);
    assert!(!a.midi_held.chain_holds(0, 79));
    assert!(!a.midi_held.group_holds(0, 72));
}

#[test]
fn a_member_without_a_chain_muted_while_a_bypassing_group_note_sounds_hears_one_off_as_before() {
    let (a, heard_a) = tracked_track(1);
    let group = group_of(&[&a]);
    group.set_midi_notes(vec![bypassing(60, 100, 4 * BLOCK as u32)]);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    let harness = playing(vec![a.clone(), group]);
    harness.render_block();
    a.set_muted(true);
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(heard(&heard_a), [(60, true, 100), (60, false, 0)]);
}

#[test]
fn a_members_own_bypassing_note_behind_a_latent_group_chain_muted_mid_note_ends_and_nothing_hangs()
{
    // Muted in block 1 only. Each own note is held back 64 frames by the Group's chain, then
    // goes around the member's own.
    let cases: [(&str, PlacedMidiNote, &[SongNote]); 3] = [
        (
            "on delivered, off after the unmute",
            bypassing(60, 100, 4 * BLOCK as u32),
            &[
                (60, true, 164),
                (60, false, 2 * BLOCK),
                (60, true, 2 * BLOCK + 64),
                (60, false, 1188),
            ],
        ),
        (
            "on delivered, off held back at the mute",
            bypassing(60, 100, 150),
            &[(60, true, 164), (60, false, BLOCK)],
        ),
        (
            "on held back at the mute",
            bypassing(60, 240, 4 * BLOCK as u32),
            &[
                (60, false, 2 * BLOCK),
                (60, true, 2 * BLOCK + 64),
                (60, false, 1328),
            ],
        ),
    ];
    for (what, note, expected) in cases {
        let (a, heard_a) = tracked_track(1);
        a.set_midi_notes(vec![note]);
        a.midi_effects.edit(|s| s.push(transposer(7)));
        let group = group_of(&[&a]);
        group.midi_effects.edit(|s| s.push(note_delay_slot()));
        let harness = playing(vec![a.clone(), group]);
        assert_eq!(
            timeline_muting(&harness, &a, &heard_a, 0..8, 1..2),
            expected,
            "{what}"
        );
        assert!(sounding(&heard_a).is_empty(), "{what}");
        assert!(!a.midi_held.delays.is_queued(), "{what}");
    }
}

/// A note of the Group and one of its member's own overlap on key 60: between the two sources
/// there is no rule, each one's on and off reach the instrument as written. Over a member
/// without a chain and with one, and the paths the notes take, every on is followed by an off
/// for the key and nothing is held after Stop.
#[test]
fn a_group_note_and_a_members_own_note_on_one_key_each_send_their_own_on_and_off() {
    // (what, member has a chain, Group's note around it, member's note around it)
    let paths = [
        ("no member chain", false, false, false),
        ("both through the chain", true, false, false),
        ("both around the chain", true, true, true),
        ("Group's through, own around", true, false, true),
        ("Group's around, own through", true, true, false),
    ];
    let mut failures = Vec::new();
    for (what, chain, group_around, own_around) in paths {
        for group_shorter in [true, false] {
            let note = |start: u32, length: u32, around: bool| {
                if around {
                    bypassing(60, start, length)
                } else {
                    placed(60, start, length)
                }
            };
            let (own, grp) = if group_shorter {
                (note(0, 1000, own_around), note(300, 300, group_around))
            } else {
                (note(300, 300, own_around), note(0, 1000, group_around))
            };
            let (a, heard_a) = tracked_track(1);
            a.set_midi_notes(vec![own]);
            if chain {
                a.midi_effects.edit(|s| s.push(transposer(0)));
            }
            let group = group_of(&[&a]);
            group.set_midi_notes(vec![grp]);
            group.midi_effects.edit(|s| s.push(transposer(0)));
            let harness = playing(vec![a.clone(), group]);
            let timeline = timeline_muting(&harness, &a, &heard_a, 0..6, 0..0);
            harness.playing.store(false, Ordering::Relaxed);
            harness.render_block();
            let ended = timeline
                .iter()
                .enumerate()
                .all(|(i, e)| !e.1 || timeline[i + 1..].iter().any(|o| !o.1 && o.0 == e.0));
            if !ended || !sounding(&heard_a).is_empty() {
                failures.push(format!(
                    "{what}, {} note shorter: {timeline:?}",
                    if group_shorter { "Group's" } else { "member's" }
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "a note was left on:\n{}",
        failures.join("\n")
    );
}

/// A member whose own chain delays 64 frames holds, at the end of block 0, a bypassing Group
/// note's on (264) and off (304) back on that chain's bypass line; the mute in block 1 drops
/// the on and sends the off, an off for a note it never started. The key it cuts is ended by
/// that same mute (the chain's output, by its force-end), or, around the chain, would have been
/// cut by that same off unmuted, one latency later.
#[test]
fn a_bypassing_group_note_whose_on_a_muted_members_chain_held_back_ends_only_keys_the_mute_or_its_own_off_would(
) {
    let rig = |own: PlacedMidiNote| {
        let (a, heard_a) = tracked_track(1);
        a.set_midi_notes(vec![own]);
        a.midi_effects.edit(|s| s.push(note_delay_slot()));
        let group = group_of(&[&a]);
        group.set_midi_notes(vec![bypassing(60, 200, 40)]);
        group.midi_effects.edit(|s| s.push(transposer(0)));
        (playing(vec![a.clone(), group]), a, heard_a)
    };
    let long = 8 * BLOCK as u32;
    // The member's own note through its chain: unmuted, the Group's off is swallowed while the
    // chain holds the key (the off and on at 320 are the member's own note restarted on its
    // key, as after any Group note on it); muted, the stray off and the chain's force-end both
    // end it at the mute, and it is restarted at the unmute.
    let (harness, a, heard_a) = rig(placed(60, 0, long));
    assert_eq!(
        timeline_muting(&harness, &a, &heard_a, 0..12, 0..0),
        [
            (60, true, 64),
            (60, true, 264),
            (60, false, 320),
            (60, true, 320),
            (60, false, 2112)
        ],
        "through the chain, unmuted"
    );
    let (harness, a, heard_a) = rig(placed(60, 0, long));
    assert_eq!(
        timeline_muting(&harness, &a, &heard_a, 0..12, 1..2),
        [
            (60, true, 64),
            (60, false, BLOCK),
            (60, false, BLOCK),
            (60, true, 2 * BLOCK + 64),
            (60, false, 2112)
        ],
        "through the chain, muted in block 1"
    );
    assert!(sounding(&heard_a).is_empty());
    // The member's own note around its chain: unmuted, the Group's off cuts it at 304, as two
    // notes on one key on one path do, and it is restarted at the next block; muted, the stray
    // off cuts it at the mute instead, and it is restarted at the unmute.
    let (harness, a, heard_a) = rig(bypassing(60, 0, long));
    assert_eq!(
        timeline_muting(&harness, &a, &heard_a, 0..12, 0..0),
        [
            (60, true, 64),
            (60, true, 264),
            (60, false, 304),
            (60, false, 320),
            (60, true, 320),
            (60, false, 2112)
        ],
        "around the chain, unmuted"
    );
    let (harness, a, heard_a) = rig(bypassing(60, 0, long));
    assert_eq!(
        timeline_muting(&harness, &a, &heard_a, 0..12, 1..2),
        [
            (60, true, 64),
            (60, false, BLOCK),
            (60, true, 2 * BLOCK + 64),
            (60, false, 2112)
        ],
        "around the chain, muted in block 1"
    );
    assert!(sounding(&heard_a).is_empty());
}

#[test]
fn a_member_with_its_own_chain_unlinked_or_taken_by_a_groovebox_play_ends_a_bypassing_group_note_once_around_its_chain(
) {
    type Action = fn(&MixHarness, &Arc<TrackHandle>, &Arc<TrackHandle>);
    let actions: [(&str, Action); 2] = [
        ("unlinked", |harness, a, group| {
            a.set_note_group(None);
            harness.publish_tracks(vec![a.clone(), group.clone()]);
        }),
        ("taken by a Play", |_, a, _| {
            a.set_group_notes_withheld(true)
        }),
    ];
    for (what, action) in actions {
        let (harness, a, heard_a, group) =
            member_with_a_chain(bypassing(60, 100, 4 * BLOCK as u32));
        action(&harness, &a, &group);
        for _ in 0..5 {
            harness.render_block();
        }
        assert_eq!(
            heard(&heard_a),
            [(60, true, 100), (60, false, 0)],
            "{what}: one off, on the key as written, not the chain's 67"
        );
        assert!(!a.midi_held.group_holds(0, 60), "{what}");
    }
}

#[test]
fn the_chase_allocates_nothing_over_many_mutes_unmutes_freezes_and_thaws() {
    // Every other note goes around the chains, so a mute ends some keys straight and leaves
    // the rest to the members' chains' force-ends.
    let notes = (0..40)
        .map(|b| {
            let note = placed(40 + b as u8, (b * 3 * BLOCK + 10) as u32, 4 * BLOCK as u32);
            PlacedMidiNote {
                bypass: b % 2 == 1,
                ..note
            }
        })
        .collect();
    let members: Vec<_> = (1..=2)
        .map(|id| tone_track(id, Vec::new(), &[transposer(-5)]))
        .collect();
    let group = group_of(&members.iter().collect::<Vec<_>>());
    group.set_midi_notes(notes);
    group.midi_effects.edit(|s| s.push(transposer(12)));
    let mut tracks = members.clone();
    tracks.push(group);
    let harness = playing(tracks);
    let frames = 4 * BLOCK;
    let buffer = Arc::new(AudioBuffer {
        samples: vec![0.0; frames * 2],
        frames,
    });
    let mut scratch = BlockScratch::new(BLOCK);
    for _ in 0..8 {
        harness.render_into(&mut scratch);
    }
    // Only the blocks are counted: publishing a freeze is the GUI's allocation.
    let mut counted = (0, 0);
    for block in 0..120 {
        match block % 12 {
            2 => members[0].set_muted(true),
            5 => members[0].set_muted(false),
            7 => members[1].set_frozen(Some(FrozenAudio::new(buffer.clone(), 0, TapPoint::Dry))),
            10 => members[1].set_frozen(None),
            _ => {}
        }
        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        harness.render_into(&mut scratch);
        counted.0 += alloc_counter::thread_alloc_count() - before.0;
        counted.1 += alloc_counter::thread_free_count() - before.1;
    }
    assert_eq!(counted, (0, 0), "(allocations, frees) over 120 blocks");
}

#[test]
fn the_parallel_graph_matches_the_serial_mix_bit_for_bit_with_members_chasing_after_mutes() {
    let build = |seed: u64| {
        let members: Vec<_> = (0..4u64)
            .map(|i| {
                let track = tone_track(i + 1, Vec::new(), &[]);
                track.set_output_gain(40.0 + 10.0 * i as f32);
                track
            })
            .collect();
        let group = group_of(&members.iter().collect::<Vec<_>>());
        group.set_midi_notes(
            (0..12)
                .map(|n| {
                    let pitch = 50 + ((seed * 7 + n * 3) % 30) as u8;
                    placed(pitch, (n * 97) as u32 % 600, 300 + (n * 37) as u32 % 400)
                })
                .collect(),
        );
        group
            .midi_effects
            .edit(|s| s.push(transposer((seed % 7) as i32 - 3)));
        let mut tracks = members.clone();
        tracks.push(group);
        (playing(tracks), members)
    };
    let digest = |(harness, members): &(MixHarness, Vec<Arc<TrackHandle>>)| {
        let mut out = Vec::new();
        for block in 0..14usize {
            for (i, member) in members.iter().enumerate() {
                member.set_muted((block + i) % 4 == 1);
            }
            out.extend(harness.render_frames(64));
        }
        out.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
    };
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    for seed in 0..8 {
        let serial = digest(&build(seed));
        assert!(serial.iter().any(|&s| s != 0), "seed {seed} plays");
        for k in 0..=3 {
            let rig = build(seed);
            rig.0.enable_graph_for_test(pool.clone(), 3, Some(k));
            assert_eq!(digest(&rig), serial, "seed {seed} k {k}");
        }
    }
}

/// A member's own long note on 60, a Group note on the same key admitted to it: the Group's
/// off by key, from an unlink or a mute, ends the member's voice too, and the own note sounds
/// again behind it.
#[test]
fn a_members_own_note_sounds_again_after_the_ending_of_a_group_note_on_its_key() {
    let long = 8 * BLOCK as u32;
    let rig = || {
        let (a, heard_a) = tracked_track(1);
        a.set_midi_notes(vec![placed(60, 0, long)]);
        let group = group_of(&[&a]);
        group.set_midi_notes(vec![placed(60, 100, long)]);
        group.midi_effects.edit(|s| s.push(transposer(0)));
        (playing(vec![a.clone(), group.clone()]), a, group, heard_a)
    };
    let (harness, a, group, heard_a) = rig();
    harness.render_block();
    harness.render_block();
    a.set_note_group(None);
    harness.publish_tracks(vec![a.clone(), group]);
    for _ in 0..3 {
        harness.render_block();
    }
    assert_eq!(sounding(&heard_a), [60], "unlinked: {:?}", heard(&heard_a));

    let (harness, a, _group, heard_a) = rig();
    let timeline = timeline_muting(&harness, &a, &heard_a, 0..6, 2..3);
    assert!(
        timeline.last().is_some_and(|e| e.1),
        "muted in block 2, the own note's last event is an on: {timeline:?}"
    );
}
