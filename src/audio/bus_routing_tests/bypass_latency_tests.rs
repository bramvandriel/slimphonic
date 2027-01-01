//! A dry-bypassed slot keeps its latency (`LatencyLine`): switching a slot, or its whole chain,
//! off and on during playback moves no audio. The plugin here is a pure delay, so its wet is the
//! delayed dry and every output must equal the one of a slot that is never switched, to the bit.

use super::*;
use crate::effects::{EffectControl, EffectSlot};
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
fn a_missed_line_lock_on_a_bypassed_slot_is_counted_and_passes_that_blocks_input_through() {
    let blocks = [250usize; 16];
    let plain = left_of(&single(None, ramp), &blocks, |_| ());
    let slot = latency_slot(LATENCY);
    slot.set_bypassed(true);
    let harness = single(Some(&slot), ramp);
    let mut got = Vec::new();
    let mut counts = Vec::new();
    for (i, frames) in blocks.iter().enumerate() {
        let held = (i == 8).then(|| slot.hold_latency_line_for_test());
        got.extend(harness.render_frames(*frames).chunks(2).map(|f| f[0]));
        drop(held);
        counts.push(counter(&harness, "lost_effect_lock"));
    }
    assert_eq!(counts[7], 0, "no miss before");
    assert_eq!(counts[8], 1, "the missed line is counted once");
    assert_eq!(counts[15], 1, "and only once");
    let missed = 8 * 250..9 * 250;
    for n in missed {
        assert!(
            (got[n] - plain[n]).abs() < 1e-5,
            "frame {n} passes undelayed"
        );
    }
}

#[test]
fn the_sums_count_a_bypassed_slot_as_they_count_an_active_one() {
    let chain = EffectChain::new();
    let (first, second) = (latency_slot(100), latency_slot(40));
    second.set_live(crate::effects::SlotInput::Sidechain, Some(9));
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
    // The latency changes between blocks, on this (the GUI) thread, outside the counted window;
    // the counter is per thread, and the harness mixes on the calling thread (no graph workers),
    // so what it counts is the callback's.
    for block in 0..40 {
        (rig.toggle)(block % 5 < 2);
        rig.slot
            .store_latency(if block % 2 == 0 { 300 } else { 420 });
        let before = count();
        rig.harness.render_into(&mut scratch);
        assert_eq!(count(), before, "(allocations, frees) of block {block}");
    }
}

/// A delay that also scales, so the line and the plugin differ and a crossfade shows.
struct ScaledDelay {
    delay: LatencyEffect,
    gain: f32,
}
impl crate::effects::Effect for ScaledDelay {
    fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32) {
        self.delay.process(buffer, channels, sample_rate);
        buffer.iter_mut().for_each(|s| *s *= self.gain);
    }
    fn reset(&mut self) {
        self.delay.history.iter_mut().for_each(|s| *s = 0.0);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A one-pole smoother: a memory far longer than its declared latency.
struct Smoother([f32; 2]);
impl crate::effects::Effect for Smoother {
    fn process(&mut self, buffer: &mut [f32], channels: usize, _sample_rate: u32) {
        for frame in buffer.chunks_exact_mut(channels) {
            for (s, y) in frame.iter_mut().zip(self.0.iter_mut()) {
                *y = 0.999 * *y + 0.001 * *s;
                *s = *y;
            }
        }
    }
    fn reset(&mut self) {
        self.0 = [0.0; 2];
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn slot_with(effect: Box<dyn crate::effects::Effect>, latency: u32) -> Arc<EffectSlot> {
    let slot = EffectSlot::new(
        "Test".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        effect,
        None,
    );
    slot.store_latency(latency);
    slot
}

fn scaled_slot(latency: u32, gain: f32) -> Arc<EffectSlot> {
    let delay = LatencyEffect {
        history: std::iter::repeat_n(0.0, 2 * latency as usize).collect(),
    };
    slot_with(Box::new(ScaledDelay { delay, gain }), latency)
}

/// One track playing `signal` through `slot` (none: the plain signal), a harness around it.
fn single(slot: Option<&Arc<EffectSlot>>, signal: fn(usize) -> f32) -> MixHarness {
    let track = signal_track(1, signal);
    if let Some(slot) = slot {
        track.effects.edit(|slots| slots.push(slot.clone()));
    }
    MixHarness::new(vec![track])
}

/// The left channel of `blocks` rendered one after the other.
fn left_of(harness: &MixHarness, blocks: &[usize], each: impl Fn(usize)) -> Vec<f32> {
    let mut left = Vec::new();
    for (i, &frames) in blocks.iter().enumerate() {
        each(i);
        left.extend(harness.render_frames(frames).chunks(2).map(|f| f[0]));
    }
    left
}

#[test]
fn the_crossfade_moves_between_the_plugin_and_the_line_over_exactly_the_fade_time() {
    use crate::audio::latency_line::BYPASS_FADE_SECS;
    const GAIN: f32 = 0.5;
    let blocks = [250usize; 40];
    let bypass_from = 12; // block index: frame 3000 to 6000 bypassed
    let back_at = 24;
    let plain = left_of(&single(None, ramp), &blocks, |_| ());
    let slot = scaled_slot(LATENCY, GAIN);
    let got = left_of(&single(Some(&slot), ramp), &blocks, |i| {
        slot.set_bypassed((bypass_from..back_at).contains(&i))
    });
    let latency = LATENCY as usize;
    let step = 1.0 / (48_000.0 * BYPASS_FADE_SECS);
    // Where in the crossfade each frame is: 0 the plugin (scaled delayed input), 1 the line.
    let weight = |n: usize| {
        let line = plain[n - latency];
        (got[n] - GAIN * line) / (line * (1.0 - GAIN))
    };
    let (out_at, in_at) = (bypass_from * 250, back_at * 250);
    for n in 1000..got.len() {
        let w = weight(n);
        assert!((-1e-4..=1.0 + 1e-4).contains(&w), "frame {n}: weight {w}");
        let expected = if n < out_at {
            Some(0.0)
        } else if n >= out_at + 150 && n < in_at + latency {
            Some(1.0)
        } else if n >= in_at + latency + 150 {
            Some(0.0)
        } else {
            None
        };
        if let Some(expected) = expected {
            assert!(
                (w - expected).abs() < 1e-4,
                "frame {n}: {w}, not {expected}"
            );
        }
    }
    let fade = |from: usize, to: usize, rising: bool| {
        let w: Vec<f32> = (from..to).map(weight).collect();
        let inside: Vec<f32> = w
            .iter()
            .copied()
            .filter(|w| *w > 1e-3 && *w < 0.999)
            .collect();
        let fade_frames = 48_000.0 * BYPASS_FADE_SECS;
        assert!(
            (inside.len() as f32 - fade_frames).abs() <= 2.0,
            "{} frames inside the fade, wanted {fade_frames}",
            inside.len()
        );
        for pair in w.windows(2) {
            let delta = if rising {
                pair[1] - pair[0]
            } else {
                pair[0] - pair[1]
            };
            assert!(delta > -1e-4, "not monotonic: {pair:?}");
            assert!(
                delta < step + 1e-4,
                "a step of {delta} beyond the {step} increment"
            );
        }
    };
    fade(out_at, out_at + 200, true);
    fade(in_at + latency, in_at + latency + 200, false);
}

#[test]
fn a_missed_lock_plays_the_line_for_that_block_then_refills_and_fades_back() {
    const GAIN: f32 = 0.5;
    let blocks = [250usize; 24];
    let plain = left_of(&single(None, ramp), &blocks, |_| ());
    let slot = scaled_slot(LATENCY, GAIN);
    let harness = single(Some(&slot), ramp);
    let mut got = Vec::new();
    for (i, frames) in blocks.iter().enumerate() {
        let held = (i == 6).then(|| slot.processor.lock_for_test());
        got.extend(harness.render_frames(*frames).chunks(2).map(|f| f[0]));
        drop(held);
    }
    let latency = LATENCY as usize;
    let weight = |n: usize| {
        let line = plain[n - latency];
        (got[n] - GAIN * line) / (line * (1.0 - GAIN))
    };
    for n in 1000..got.len() {
        let w = weight(n);
        let (miss_start, miss_end) = (6 * 250, 7 * 250);
        if n < miss_start {
            assert!(w.abs() < 1e-4, "frame {n} before the miss: {w}");
        } else if n < miss_end + latency {
            assert!((w - 1.0).abs() < 1e-4, "frame {n} on the line: {w}");
        } else if n >= miss_end + latency + 150 {
            assert!(w.abs() < 1e-4, "frame {n} after the fade: {w}");
        }
    }
}

#[test]
fn a_latency_that_changes_while_the_slot_is_bypassed_never_goes_silent() {
    let blocks = [200usize; 40];
    let plain = left_of(&single(None, ramp), &blocks, |_| ());
    // (latency before, after, whether the output must follow the new delay at once)
    for (before, after, at_once) in [(300, 500, false), (300, 100, true), (300, 0, true)] {
        let slot = latency_slot(before.max(1));
        slot.store_latency(before);
        slot.set_bypassed(true);
        let harness = single(Some(&slot), ramp);
        let change_at = 20;
        let got = left_of(&harness, &blocks, |i| {
            if i == change_at {
                slot.store_latency(after);
            }
        });
        let from = 1000;
        assert!(
            got[from..].iter().all(|s| s.abs() > 1e-6),
            "{before} -> {after}: a zero in the output"
        );
        let settled = change_at * 200 + if at_once { 0 } else { 400 };
        for n in settled..got.len() {
            let wanted = if after == 0 {
                plain[n]
            } else {
                plain[n - after as usize]
            };
            assert!(
                (got[n] - wanted).abs() < 1e-6,
                "{before} -> {after}: frame {n}: {} against {wanted}",
                got[n]
            );
        }
    }
}

#[test]
fn a_latency_that_appears_on_a_bypassed_slot_and_goes_again_leaves_no_gap() {
    let blocks = [200usize; 40];
    let slot = slot_with(Box::new(NoopEffectForTest), 0);
    slot.set_bypassed(true);
    let harness = single(Some(&slot), ramp);
    let got = left_of(&harness, &blocks, |i| match i {
        10 => slot.store_latency(300),
        25 => slot.store_latency(0),
        _ => (),
    });
    assert!(got.iter().all(|s| s.abs() > 1e-6), "a zero in the output");
}

struct NoopEffectForTest;
impl crate::effects::Effect for NoopEffectForTest {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[test]
fn a_plugin_with_a_long_memory_is_reset_when_it_comes_back() {
    let slot = slot_with(Box::new(Smoother([0.0; 2])), LATENCY);
    let blocks = [250usize; 40];
    let got = left_of(&single(Some(&slot), marker), &blocks, |i| {
        slot.set_bypassed((6..20).contains(&i))
    });
    // The burst (1000..1100) and its delayed copy (1300..1400) are over by 2000; the smoother
    // would still ring from before the bypass when it returns at 5000.
    assert!(
        got[2000..].iter().all(|s| s.abs() < 1e-4),
        "the burst is heard again: {:?}",
        got[2000..].iter().fold(0.0f32, |m, s| m.max(s.abs()))
    );
}

#[test]
fn an_unfrozen_track_does_not_replay_what_its_bypassed_line_held_before_the_freeze() {
    for chain_off in [false, true] {
        let slot = latency_slot(LATENCY);
        slot.set_bypassed(!chain_off);
        let track = signal_track(1, ramp);
        track.effects.edit(|slots| slots.push(slot.clone()));
        track.effects.set_enabled(!chain_off);
        let harness = MixHarness::new(vec![track.clone()]);
        harness.render_frames(1500);
        // What a frozen or muted block does to the chain; the track's input does not reach
        // the line meanwhile.
        track.effects.sit_out_block();
        let after = harness.render_frames(LATENCY as usize);
        assert!(
            after.iter().all(|s| s.abs() < 1e-9),
            "audio from before came out, chain off: {chain_off}"
        );
    }
}

#[test]
fn clearing_before_a_render_empties_a_bypassed_line() {
    let slot = latency_slot(LATENCY);
    slot.set_bypassed(true);
    let track = signal_track(1, ramp);
    track.effects.edit(|slots| slots.push(slot.clone()));
    let harness = MixHarness::new(vec![track.clone()]);
    harness.render_frames(1500);
    track.clear_compensation_delays();
    let after = harness.render_frames(LATENCY as usize);
    assert!(
        after.iter().all(|s| s.abs() < 1e-9),
        "the line was not emptied"
    );
}

#[test]
fn a_slot_with_its_own_bypass_or_in_a_midi_chain_keeps_no_line() {
    let bypass = EffectControl::new(
        "Bypass".to_string(),
        Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
        0.0,
        1.0,
        0.0,
    );
    bypass.set_meta(crate::effects::ControlMeta {
        flags: crate::effects::ControlFlags::from_clap(clap_abi::CLAP_PARAM_IS_BYPASS),
        ..Default::default()
    });
    let own = EffectSlot::new(
        "Own".to_string(),
        slot_with(Box::new(NoopEffectForTest), 0).source.clone(),
        vec![bypass],
        Box::new(NoopEffectForTest),
        None,
    );
    own.store_latency(LATENCY);
    assert!(!own.has_latency_line());

    let midi = EffectChain::with_role(crate::effects::EffectRole::Midi);
    let latent = latency_slot(LATENCY);
    assert!(latent.has_latency_line());
    midi.edit(|slots| slots.push(latent.clone()));
    assert!(!latent.has_latency_line());
    latent.store_latency(LATENCY + 10);
    assert!(!latent.has_latency_line());
}
