//! A dry-bypassed slot keeps its latency (`LatencyLine`): switching a slot, or its whole chain,
//! off and on during playback moves no audio. The plugin here is a pure delay, so its wet is the
//! delayed dry and every output must equal the one of a slot that is never switched, to the bit.

use super::*;
use crate::effects::EffectSlot;
use std::sync::atomic::AtomicUsize;

const LATENCY: u32 = 300;

/// A signal that differs on every frame, counted across blocks (the same on both channels,
/// inverted on the right), added scaled by the render's gains as the plugin hosts do.
struct Counted {
    next: usize,
    signal: fn(usize) -> f32,
}
impl Instrument for Counted {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        for frame in output.chunks_mut(out_channels) {
            let value = (self.signal)(self.next);
            self.next += 1;
            frame[0] += value * gain_l;
            frame[1] -= value * gain_r;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn ramp(n: usize) -> f32 {
    0.1 + (n % 997) as f32 * 0.0007
}

/// A burst of 100 frames, silence around it: a marker that must be heard once.
fn marker(n: usize) -> f32 {
    if (1000..1100).contains(&n) {
        0.5
    } else {
        0.0
    }
}

fn signal_track(id: u64, signal: fn(usize) -> f32) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(Counted { next: 0, signal })));
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    track
}

/// A harness and the switch under test: `toggle(true)` switches the latent slot (or its chain) off.
struct Rig {
    harness: MixHarness,
    toggle: Box<dyn Fn(bool)>,
    slot: Arc<EffectSlot>,
}

impl Rig {
    /// Plays `script` (block length, switched off): the output of all blocks.
    fn play(&self, script: &[(usize, bool)]) -> Vec<f32> {
        let mut out = Vec::new();
        for &(frames, off) in script {
            (self.toggle)(off);
            out.extend(self.harness.render_frames(frames));
        }
        out
    }
}

/// Where the latent slot sits.
#[derive(Clone, Copy)]
enum Where {
    /// A track's chain, with a track without latency beside it (compensated against it).
    Track,
    /// The Master's chain.
    Master,
    /// A member of a Group, with a sibling and a direct track beside it.
    Member,
    /// A track's chain, switched as a whole (`set_enabled`).
    WholeChain,
}

fn rig(at: Where, signal: fn(usize) -> f32) -> Rig {
    let slot = latency_slot(LATENCY);
    let latent = signal_track(1, signal);
    let plain = signal_track(2, signal);
    let mut tracks = vec![latent.clone(), plain.clone()];
    let mut toggle: Box<dyn Fn(bool)> = {
        let slot = slot.clone();
        Box::new(move |off| slot.set_bypassed(off))
    };
    match at {
        Where::Track | Where::WholeChain => {
            latent.effects.edit(|slots| slots.push(slot.clone()));
        }
        Where::Master => {}
        Where::Member => {
            latent.effects.edit(|slots| slots.push(slot.clone()));
            let group = TrackHandle::new(3);
            group.set_output_gain(100.0);
            group.set_pan(50.0);
            for member in [&latent, &plain] {
                member.set_route_targets(vec![(group.clone(), 100.0)]);
                member.set_routes_to_master(false);
            }
            tracks = vec![
                latent.clone(),
                plain.clone(),
                group,
                signal_track(4, signal),
            ];
        }
    }
    if let Where::WholeChain = at {
        let chain = latent.clone();
        toggle = Box::new(move |off| chain.effects.set_enabled(!off));
    }
    let harness = MixHarness::new(tracks);
    if let Where::Master = at {
        let slot = slot.clone();
        harness.master_effects.edit(|slots| slots.push(slot));
    }
    Rig {
        harness,
        toggle,
        slot,
    }
}

/// `script`'s block lengths, never switched.
fn untouched(script: &[(usize, bool)]) -> Vec<(usize, bool)> {
    script.iter().map(|&(frames, _)| (frames, false)).collect()
}

/// Block lengths and switches from a fixed generator: many short blocks (shorter than the
/// latency and than the fade), toggling about every other one.
fn shuffled_script(blocks: usize) -> Vec<(usize, bool)> {
    let mut state = 0x2545_f491_u32;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    (0..blocks)
        .map(|_| (16 + next() as usize % 500, next() % 2 == 0))
        .collect()
}

fn assert_same(what: &str, wanted: &[f32], got: &[f32]) {
    assert_eq!(wanted.len(), got.len(), "{what}: length");
    if let Some(i) = wanted.iter().zip(got).position(|(a, b)| a != b) {
        panic!(
            "{what}: first difference at frame {} ({} against {})",
            i / 2,
            wanted[i],
            got[i]
        );
    }
}

fn assert_never_moves(at: Where, script: &[(usize, bool)]) {
    let wanted = rig(at, ramp).play(&untouched(script));
    assert_same(
        "switched against never",
        &wanted,
        &rig(at, ramp).play(script),
    );
}

#[test]
fn switching_a_latent_slot_during_playback_moves_nothing_on_a_track() {
    assert_never_moves(Where::Track, &shuffled_script(300));
}

#[test]
fn switching_a_latent_slot_on_the_master_never_skips_the_output() {
    assert_never_moves(Where::Master, &shuffled_script(300));
}

#[test]
fn switching_a_latent_group_member_moves_nothing() {
    assert_never_moves(Where::Member, &shuffled_script(300));
}

#[test]
fn switching_the_whole_chain_off_and_on_moves_nothing() {
    assert_never_moves(Where::WholeChain, &shuffled_script(300));
    let long = [(1500, false), (1500, true), (1500, false), (1500, true)];
    assert_never_moves(Where::WholeChain, &long);
}

#[test]
fn a_toggle_faster_than_the_latency_and_one_inside_the_fade_are_well_defined() {
    // 64-frame blocks against 300 frames of latency and a fade of 144.
    let quick: Vec<_> = (0..120).map(|i| (64, i % 2 == 0)).collect();
    assert_never_moves(Where::Track, &quick);
    let on_off_on_off: Vec<_> = (0..60).map(|i| (20, i % 3 != 0)).collect();
    assert_never_moves(Where::Track, &on_off_on_off);
}

#[test]
fn a_marker_burst_is_heard_once_and_not_replayed_after_the_slot_comes_back() {
    // The burst (frames 1000..1100) is in the plugin's history when the slot goes dry at 1100;
    // it must not come out of the plugin when the slot is back at 2000.
    let script: Vec<_> = (0..30).map(|i| (100, (11..20).contains(&i))).collect();
    let wanted = rig(Where::Track, marker).play(&untouched(&script));
    let got = rig(Where::Track, marker).play(&script);
    assert_same("marker", &wanted, &got);
    let heard = |out: &[f32]| out.chunks(2).filter(|f| f[0].abs() > 1e-4).count();
    assert_eq!(heard(&got), heard(&wanted));
    assert!(
        got.chunks(2).skip(2000).all(|f| f[0].abs() < 1e-6),
        "nothing replays after the burst"
    );
}

#[test]
fn a_bypassed_latent_slot_is_not_called_once_the_fade_is_over() {
    let calls = Arc::new(AtomicUsize::new(0));
    struct Counting(LatencyEffect, Arc<AtomicUsize>);
    impl crate::effects::Effect for Counting {
        fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32) {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.process(buffer, channels, sample_rate);
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    let slot = latency_slot(LATENCY);
    let counting = EffectSlot::new(
        "Counting".to_string(),
        slot.source.clone(),
        Vec::new(),
        Box::new(Counting(
            LatencyEffect {
                history: std::iter::repeat_n(0.0, 2 * LATENCY as usize).collect(),
            },
            calls.clone(),
        )),
        None,
    );
    counting.store_latency(LATENCY);
    let track = signal_track(1, ramp);
    track.effects.edit(|slots| slots.push(counting.clone()));
    let harness = MixHarness::new(vec![track]);
    harness.render_frames(256);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    counting.set_bypassed(true);
    harness.render_frames(256);
    harness.render_frames(256);
    let after_fade = calls.load(Ordering::Relaxed);
    assert!(after_fade <= 3, "the fade runs the plugin: {after_fade}");
    for _ in 0..5 {
        harness.render_frames(256);
    }
    assert_eq!(calls.load(Ordering::Relaxed), after_fade, "then it sleeps");
}

#[test]
fn a_missed_lock_for_one_block_plays_the_delayed_input_without_a_jump() {
    let script = vec![(256, false); 8];
    let wanted = rig(Where::Track, ramp).play(&script);
    let rig = rig(Where::Track, ramp);
    let mut got = Vec::new();
    for block in 0..8 {
        let held = (block == 3).then(|| rig.slot.processor.lock_for_test());
        got.extend(rig.harness.render_frames(256));
        drop(held);
    }
    assert_same("a missed lock", &wanted, &got);
}

#[test]
fn the_sums_count_a_bypassed_slot_as_they_count_an_active_one() {
    let chain = EffectChain::new();
    let (first, second) = (latency_slot(100), latency_slot(40));
    second.set_sidechain_source(Some(9));
    chain.edit(|slots| slots.extend([first.clone(), second.clone()]));
    let sums = |chain: &EffectChain| {
        (
            chain.total_latency_samples(),
            chain.latency_before_slot(second.id, 7),
            chain.sidechain_wait(0, |_| Some(500)),
        )
    };
    let active = sums(&chain);
    assert_eq!(active, (140, Some(107), 400));
    first.set_bypassed(true);
    assert_eq!(sums(&chain), active, "the first slot dry");
    chain.set_enabled(false);
    assert_eq!(sums(&chain), active, "the whole chain off");
}

#[test]
fn a_slot_without_latency_passes_its_input_untouched_when_bypassed() {
    let build = |bypassed: bool| {
        let track = signal_track(1, ramp);
        if bypassed {
            let slot = latency_slot(0);
            slot.set_bypassed(true);
            track.effects.edit(|slots| slots.push(slot));
        }
        MixHarness::new(vec![track]).render_frames(1000)
    };
    // A zero-latency pure delay passes its input; bypassed or absent it is the same signal.
    assert_same("no latency", &build(false), &build(true));
}

#[test]
fn toggling_a_latent_slot_allocates_and_frees_nothing_on_the_callback() {
    let rig = rig(Where::Track, ramp);
    let mut scratch = BlockScratch::new(256);
    for block in 0..6 {
        (rig.toggle)(block % 2 == 0);
        rig.harness.render_into(&mut scratch);
    }
    let count = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = count();
    for block in 0..40 {
        (rig.toggle)(block % 5 < 2);
        rig.harness.render_into(&mut scratch);
    }
    assert_eq!(count(), before, "(allocations, frees) of toggling blocks");
}
