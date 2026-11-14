//! A Group's MIDI effects chain: the pre-pass runs the Group's notes through it once per
//! block, before any track renders, and each member instrument plays the output as its own
//! notes, before its own chain.

use super::*;
use crate::live_events::{LiveEvent, LiveSource};

const GROUP: u64 = 100;

/// A Group (no instrument, to Master) whose notes `members` play: each member's audio routed
/// into it, each linked as the GUI's `stage_routes` links a Group's first instruments.
fn group_of(members: &[&Arc<TrackHandle>]) -> Arc<TrackHandle> {
    let group = TrackHandle::new(GROUP);
    group.set_input_gain(100.0);
    group.set_output_gain(100.0);
    group.set_routes_to_master(true);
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
    group.note_on_from(recorded_on(GROUP), 64, 90);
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
        LiveEvent::NoteOn {
            note: 64,
            velocity: 90,
            channel: 0
        },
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
                    placed(pitch, (n * 97) as u32 % 600, 60 + (n * 13) as u32)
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
