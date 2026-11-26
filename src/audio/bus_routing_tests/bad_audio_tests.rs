//! A NaN or an infinity from a plugin never travels on: the block is silenced, counted and
//! the plugin reset (`plugin_readouts::AudioGuard`).

use super::sync_latency_tests::slot_of;
use super::*;
use crate::effects::Effect;
use std::sync::atomic::AtomicUsize;

/// Shared switches and observations of one fault-injecting plugin.
#[derive(Default)]
struct Fault {
    /// What the plugin writes into its block's last sample while set.
    bad: Mutex<Option<f32>>,
    resets: AtomicUsize,
}

impl Fault {
    fn set(&self, value: Option<f32>) {
        *self.bad.lock_ignore_poison() = value;
    }
    fn resets(&self) -> usize {
        self.resets.load(Ordering::Relaxed)
    }
}

/// A constant instrument that writes `Fault::bad` into its block's last sample.
struct FaultyInstrument(Arc<Fault>);
impl Instrument for FaultyInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        output.fill(gain_l);
        if let (Some(bad), Some(last)) = (*self.0.bad.lock_ignore_poison(), output.last_mut()) {
            *last = bad;
        }
    }
    fn reset(&mut self) {
        self.0.resets.fetch_add(1, Ordering::Relaxed);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// An effect that passes its input and writes `Fault::bad` into the last sample.
struct FaultyEffect(Arc<Fault>);
impl Effect for FaultyEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        if let (Some(bad), Some(last)) = (*self.0.bad.lock_ignore_poison(), buffer.last_mut()) {
            *last = bad;
        }
    }
    fn reset(&mut self) {
        self.0.resets.fetch_add(1, Ordering::Relaxed);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A feedback tank: one NaN in goes round for ever, until a reset.
struct TankEffect(Arc<AtomicU32>);
impl Effect for TankEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        let mut tank = f32::from_bits(self.0.load(Ordering::Relaxed));
        for x in buffer.iter_mut() {
            tank = tank * 0.5 + *x;
            *x = tank;
        }
        self.0.store(tank.to_bits(), Ordering::Relaxed);
    }
    fn reset(&mut self) {
        self.0.store(0.0f32.to_bits(), Ordering::Relaxed);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn plain_track(id: u64) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_output_gain(100.0);
    track.set_routes_to_master(true);
    track
}

fn faulty_track(id: u64) -> (Arc<TrackHandle>, Arc<Fault>) {
    let fault = Arc::new(Fault::default());
    let track = plain_track(id);
    track.set_instrument(Some(Box::new(FaultyInstrument(fault.clone()))));
    (track, fault)
}

fn bad_audio(harness: &MixHarness) -> u64 {
    harness.dropouts.plugin_bad_audio.load(Ordering::Relaxed)
}

#[test]
fn a_nan_from_an_effect_is_silenced_counted_and_never_reaches_the_next_effect() {
    let track = plain_track(1);
    let fault = Arc::new(Fault::default());
    let tank = Arc::new(AtomicU32::new(0.0f32.to_bits()));
    let (broken, tank_slot) = (
        slot_of(Box::new(FaultyEffect(fault.clone())), 0, Vec::new()),
        slot_of(Box::new(TankEffect(tank.clone())), 0, Vec::new()),
    );
    track.effects.edit(|slots| {
        slots.push(broken.clone());
        slots.push(tank_slot);
    });
    let harness = MixHarness::new(vec![track]);
    assert!(harness.render_block().iter().all(|x| x.is_finite()));
    fault.set(Some(f32::NAN));
    let bad = harness.render_block();
    assert!(
        bad.iter().all(|x| x.is_finite()),
        "the NaN reached the master"
    );
    assert!(f32::from_bits(tank.load(Ordering::Relaxed)).is_finite());
    assert_eq!(bad_audio(&harness), 1);
    // The broken effect is silent for the block (not dry): the tank only decays.
    fault.set(None);
    let later = harness.render_block();
    assert!(later.iter().all(|x| x.is_finite()));
    assert!(
        later.iter().any(|x| x.abs() > 0.01),
        "the sound did not return"
    );
    assert_eq!(bad_audio(&harness), 1);
}

#[test]
fn an_infinity_from_an_instrument_is_silenced_and_counted() {
    let (track, fault) = faulty_track(1);
    let harness = MixHarness::new(vec![track]);
    assert!(harness.render_block().iter().any(|x| *x != 0.0));
    fault.set(Some(f32::INFINITY));
    let out = harness.render_block();
    assert!(out.iter().all(|x| *x == 0.0), "the whole block is silence");
    assert_eq!(bad_audio(&harness), 1);
    fault.set(None);
    assert!(harness.render_block().iter().any(|x| *x != 0.0));
}

#[test]
fn one_bad_sample_silences_the_whole_block_of_that_plugin_only() {
    let (bad_track, fault) = faulty_track(1);
    let alone = MixHarness::new(vec![plain_track(2)]).render_block();
    let harness = MixHarness::new(vec![bad_track, plain_track(2)]);
    fault.set(Some(f32::NAN));
    let out = harness.render_block();
    assert_eq!(bad_audio(&harness), 1);
    assert_eq!(out, alone, "only the other track is heard, bit for bit");
}

#[test]
fn the_bad_plugin_is_reset() {
    let (track, instrument_fault) = faulty_track(1);
    let effect_fault = Arc::new(Fault::default());
    track.effects.edit(|slots| {
        slots.push(slot_of(
            Box::new(FaultyEffect(effect_fault.clone())),
            0,
            vec![],
        ))
    });
    let harness = MixHarness::new(vec![track]);
    harness.render_block();
    let (instrument_before, effect_before) = (instrument_fault.resets(), effect_fault.resets());
    effect_fault.set(Some(f32::NEG_INFINITY));
    harness.render_block();
    assert_eq!(effect_fault.resets(), effect_before + 1);
    assert_eq!(instrument_fault.resets(), instrument_before);
    effect_fault.set(None);
    instrument_fault.set(Some(f32::NAN));
    harness.render_block();
    assert_eq!(instrument_fault.resets(), instrument_before + 1);
    assert_eq!(effect_fault.resets(), effect_before + 1);
}

#[test]
fn a_bad_run_is_one_episode_for_the_status_line() {
    let (track, fault) = faulty_track(1);
    let harness = MixHarness::new(vec![track.clone()]);
    fault.set(Some(f32::NAN));
    for _ in 0..4 {
        harness.render_block();
    }
    assert_eq!(bad_audio(&harness), 4);
    assert!(track.audio_guard.take_report());
    assert!(!track.audio_guard.take_report());
}

#[test]
fn a_bad_block_neither_allocates_nor_frees_on_the_callback() {
    let (track, fault) = faulty_track(1);
    let slot_fault = Arc::new(Fault::default());
    track.effects.edit(|slots| {
        slots.push(slot_of(
            Box::new(FaultyEffect(slot_fault.clone())),
            0,
            vec![],
        ))
    });
    let harness = MixHarness::new(vec![track]);
    for _ in 0..8 {
        harness.render_block();
    }
    // `render_block` allocates its own output vector: the bad blocks must cost no more
    // than the same number of good ones.
    let count = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let (allocs, frees) = count();
    for _ in 0..4 {
        harness.render_block();
    }
    let (good_allocs, good_frees) = count();
    fault.set(Some(f32::NAN));
    slot_fault.set(Some(f32::INFINITY));
    for _ in 0..4 {
        harness.render_block();
    }
    let (bad_allocs, bad_frees) = count();
    assert_eq!(bad_allocs - good_allocs, good_allocs - allocs);
    assert_eq!(bad_frees - good_frees, good_frees - frees);
    assert!(bad_audio(&harness) >= 4);
}
